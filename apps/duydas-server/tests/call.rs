//! Calls from end to end (ADR 0115): joined over the gateway, against a real PostgreSQL as in
//! `store.rs`, and with voice over real sockets.

mod common;

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::wire::{Running, Status, Wire};
use common::{AT_FIRST, PATIENCE, in_database, name_of, open, user};
use duydas_core::permissions::Permissions;
use duydas_net::websocket::Code;
use duydas_postgres::Connection;
use duydas_proto::v1::{
    CallEnded, CallJoined, CallMember, CallState, ClientFrameKind, ErrorCode, Hello, JoinCall,
    LeaveCall, ServerFrameKind, SetMuted,
};
use duydas_server::account::{self, Token};
use duydas_server::authenticator::Given;
use duydas_server::password::Stored;
use duydas_server::serve::{GATEWAY, Rules, VOICE};
use duydas_server::{role, store};
use duydas_voice::dtls::Certificate;
use duydas_voice::ice::{
    self, Agent, Candidate, Config, Credentials, Kind, Mode, TUNNEL_SERVER, tunnel_client,
};
use duydas_voice::media::PAYLOAD_TYPE;
use duydas_voice::rtp::{self, Form, Header};
use duydas_voice::transport::{Received, State, Transport};

fn sign_in(connection: &mut Connection, user: i64) -> Token {
    let none = Stored::new("none".to_owned());
    let begun = account::sign_in(connection, user, &none, None, &Given::none(), "test");
    begun.expect("signed in").tokens.access
}

/// A client with its two ways to the server.
struct Client {
    wire: Wire,
    socket: UdpSocket,
    address: SocketAddr,
    transport: Transport,
    joined: Option<CallJoined>,
    heard: Vec<Vec<u8>>,
    last_join: u64,
    /// No UDP gets through, so its voice goes through this.
    is_blocked: bool,
    tunnel: Option<Wire>,
    server: SocketAddr,
}

impl Client {
    fn new(server: &Running, token: &Token) -> Self {
        let wire = Wire::open(server.address, None, GATEWAY, Some(&token.text()));
        let mut wire = wire.expect("open");
        let hello = Hello {
            newest_version: 1,
            oldest_version: 1,
            client_version: "test".to_owned(),
            positions: Vec::new(),
            log_id: server.log.to_vec(),
        };
        wire.send(ClientFrameKind::Hello(hello)).expect("sent");
        match wire.next() {
            Ok(ServerFrameKind::Ready(ready)) => assert!([0, 25].contains(&ready.max_in_call)),
            other => panic!("{other:?}"),
        }
        let (socket, address, transport) = voice();
        Self {
            wire,
            socket,
            address,
            transport,
            joined: None,
            heard: Vec::new(),
            last_join: 0,
            is_blocked: false,
            tunnel: None,
            server: server.address,
        }
    }

    /// Asks for a place, with a new voice.
    fn ask(&mut self, channel: i64, muted: bool) {
        (self.socket, self.address, self.transport) = voice();
        self.last_join += 1;
        let own = self.transport.agent().credentials();
        let join = JoinCall {
            channel_id: channel.cast_unsigned(),
            join_id: self.last_join,
            ice_username: own.ufrag().to_owned(),
            ice_password: own.password().to_owned(),
            fingerprint: self.transport.fingerprint().to_vec(),
            muted,
            since_ms: 0,
        };
        self.wire
            .send(ClientFrameKind::JoinCall(join))
            .expect("sent");
    }

    /// What the server says of calls next. Of everything else nothing is said here.
    fn next(&mut self) -> ServerFrameKind {
        loop {
            match self.wire.next().expect("a frame") {
                ServerFrameKind::Resync(_) => {}
                other => return other,
            }
        }
    }

    fn state(&mut self) -> CallState {
        match self.next() {
            ServerFrameKind::CallState(state) => state,
            other => panic!("{other:?}"),
        }
    }

    fn ended(&mut self) -> CallEnded {
        match self.next() {
            ServerFrameKind::CallEnded(ended) => {
                assert_eq!(ended.join_id, self.last_join);
                ended
            }
            other => panic!("{other:?}"),
        }
    }

    /// Joins, and goes on until its voice has a way to the server.
    fn join(&mut self, channel: i64, muted: bool) {
        self.ask(channel, muted);
        let joined = loop {
            match self.next() {
                ServerFrameKind::CallJoined(joined) => break joined,
                // Of what was before.
                ServerFrameKind::CallState(_) => {}
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(joined.join_id, self.last_join);
        let addresses = joined.addresses.iter().map(|address| {
            let ip: [u8; 4] = address.ip[..].try_into().expect("IPv4");
            SocketAddr::new(IpAddr::from(ip), address.port as u16)
        });
        let mut candidates: Vec<_> = addresses
            .map(|address| Candidate {
                kind: Kind::Host,
                address,
                priority: 1,
                foundation: "1".to_owned(),
            })
            .collect();
        candidates.push(Candidate {
            kind: Kind::Relayed,
            address: TUNNEL_SERVER,
            priority: ice::priority(Kind::Relayed, 0),
            foundation: "2".to_owned(),
        });
        if self.is_blocked {
            let ticket = Some(&*joined.ticket);
            self.tunnel = Some(Wire::open(self.server, None, VOICE, ticket).expect("open"));
        }
        let server = Credentials::new(&joined.ice_username, &joined.ice_password);
        let fingerprint = joined.fingerprint[..].try_into().expect("32 bytes");
        let given = self.transport.set_remote(
            &server.expect("credentials"),
            &candidates,
            &fingerprint,
            Instant::now(),
        );
        given.expect("a way");
        self.joined = Some(joined);
        self.wait("connected", |it| it.transport.state() == State::Connected);
    }

    fn wait(&mut self, what: &str, is_so: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        let mut buffer = [0; 2048];
        while !is_so(self) {
            assert!(start.elapsed() < PATIENCE, "still not {what}");
            while let Ok((length, from)) = self.socket.recv_from(&mut buffer) {
                let (now, data) = (Instant::now(), &buffer[..length]);
                let received = self.transport.receive(now, self.address, from, data);
                if let Some(Received::Rtp(packet)) = received {
                    self.heard.push(packet.to_vec());
                }
            }
            let tunnel = self.tunnel.as_mut();
            let came = tunnel.map_or_else(Vec::new, |it| it.datagrams().expect("open"));
            for data in came {
                let (now, to) = (Instant::now(), tunnel_client(0));
                let received = self.transport.receive(now, to, TUNNEL_SERVER, &data);
                if let Some(Received::Rtp(packet)) = received {
                    self.heard.push(packet.to_vec());
                }
            }
            self.transport.handle_timeout(Instant::now());
            while let Some(it) = self.transport.poll_transmit() {
                self.send(it.remote, &it.data);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn send(&mut self, to: SocketAddr, data: &[u8]) {
        if to != TUNNEL_SERVER {
            if !self.is_blocked {
                let _ = self.socket.send_to(data, to);
            }
        } else if let Some(tunnel) = &mut self.tunnel {
            tunnel.send_datagram(data).expect("sent");
        }
    }

    fn ssrc(&self) -> u32 {
        self.joined.as_ref().expect("in a call").ssrc
    }

    fn say(&mut self, sequence: u16) -> Vec<u8> {
        let header = Header {
            marker: false,
            payload_type: PAYLOAD_TYPE,
            sequence,
            timestamp: 960,
            ssrc: self.ssrc(),
        };
        let (mut packet, mut out) = (Vec::new(), Vec::new());
        rtp::write(&header, &[], &[], Form::OneByte, &[7; 80], &mut packet).expect("a packet");
        let sent = self.transport.send_rtp(Instant::now(), &packet, &mut out);
        let path = sent.expect("connected");
        self.send(path.remote, &out);
        packet
    }
}

fn voice() -> (UdpSocket, SocketAddr, Transport) {
    let socket = UdpSocket::bind("127.0.0.1:0").expect("a port");
    socket.set_nonblocking(true).expect("set");
    let address = socket.local_addr().expect("an address");
    let own = Credentials::generate().expect("credentials");
    let agent = Agent::new(
        Mode::Full,
        own,
        &[address, tunnel_client(0)],
        Config::default(),
        Instant::now(),
    );
    let certificate = Arc::new(Certificate::generate().expect("a certificate"));
    let transport = Transport::new(agent.expect("an agent"), certificate);
    (socket, address, transport)
}

fn member(of: &Client, user: i64, name: &str, muted: bool, may_speak: bool) -> CallMember {
    CallMember {
        user_id: user.cast_unsigned(),
        name: name.to_owned(),
        ssrc: of.ssrc(),
        muted,
        may_speak,
    }
}

#[test]
fn people_talk_in_a_channel() {
    in_database!("duydas_c_talk", |config| {
        let database = &mut open(config);
        let users = [(); 3].map(|()| user(database));
        let [ada, bob, cem] = users;
        let names = users.map(|it| name_of(database, it));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::create_channel(database, cem, "başka").expect("a channel");
        store::add_member(database, channel, bob).expect("in");
        let server = Running::with_voice(config, None, Rules::default());
        let mut clients = users.map(|it| Client::new(&server, &sign_in(database, it)));
        let [a, b, c] = &mut clients;

        a.join(channel, false);
        let alone = CallState {
            channel_id: channel.cast_unsigned(),
            members: vec![member(a, ada, &names[0], false, true)],
        };
        assert_eq!((a.state(), b.state()), (alone.clone(), alone));
        b.join(channel, true);
        let both = |muted| CallState {
            channel_id: channel.cast_unsigned(),
            members: vec![
                member(&*a, ada, &names[0], false, true),
                member(&*b, bob, &names[1], muted, true),
            ],
        };
        let (muted, open_again) = (both(true), both(false));
        assert_eq!((a.state(), b.state()), (muted.clone(), muted));
        b.wire
            .send(ClientFrameKind::SetMuted(SetMuted { muted: false }))
            .expect("sent");
        assert_eq!((a.state(), b.state()), (open_again.clone(), open_again));

        let said = a.say(1);
        b.wait("heard", |it| it.heard == [said.clone()]);
        let said = b.say(1);
        a.wait("heard", |it| it.heard == [said.clone()]);

        // Someone who does not read the channel cannot join, and one that is not there neither.
        for channel in [channel, 0, i64::MAX] {
            c.ask(channel, false);
            assert_eq!(c.ended().code, ErrorCode::NOT_ALLOWED);
        }

        // Whoever leaves is told nothing, and the others are.
        let leave = LeaveCall { join_id: 1 };
        a.wire
            .send(ClientFrameKind::LeaveCall(leave))
            .expect("sent");
        let left = b.state();
        assert_eq!(left.members, [member(b, bob, &names[1], false, true)]);
        assert_eq!(a.state(), left);

        // Whoever comes later is told who is there.
        let mut late = Client::new(&server, &sign_in(database, ada));
        assert_eq!(late.state(), left);

        // A connection that ends takes its place with it.
        let [a, b, _] = clients;
        drop(b);
        let mut a = a;
        assert_eq!(a.state().members, []);
    });
}

#[test]
fn a_place_lasts_as_long_as_the_user_may_be_there() {
    in_database!("duydas_c_may", |config| {
        let database = &mut open(config);
        let [ada, bob] = [(); 2].map(|()| user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bob).expect("in");
        let server = Running::with_voice(config, None, Rules::default());
        let mut a = Client::new(&server, &sign_in(database, ada));
        let mut b = Client::new(&server, &sign_in(database, bob));
        a.join(channel, false);
        b.join(channel, false);
        while a.state().members.len() < 2 {}
        while b.state().members.len() < 2 {}

        // Roles are looked at every few seconds.
        role::set(database, "everyone", AT_FIRST - Permissions::SPEAK).expect("set");
        let start = Instant::now();
        let state = a.state();
        assert!(state.members.iter().all(|it| !it.may_speak), "{state:?}");
        assert_eq!(b.state(), state);
        assert!(start.elapsed() < Duration::from_secs(20));
        a.say(1);
        role::set(database, "everyone", AT_FIRST).expect("set");
        assert!(a.state().members.iter().all(|it| it.may_speak));
        b.state();
        // The word before that is dropped, whenever this one comes.
        let said = a.say(2);
        b.wait("heard", |it| it.heard.contains(&said));
        assert_eq!(b.heard, [said]);

        // Taken out of the channel. That comes at once.
        store::remove_member(database, channel, bob).expect("out");
        loop {
            match b.next() {
                ServerFrameKind::CallEnded(ended) => {
                    assert_eq!(ended.code, ErrorCode::NOT_ALLOWED);
                    break;
                }
                ServerFrameKind::ChannelGone(_) | ServerFrameKind::CallState(_) => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(a.state().members.len(), 1);

        // On another device of the same user.
        let mut other = Client::new(&server, &sign_in(database, ada));
        other.join(channel, false);
        assert_eq!(a.ended().code, ErrorCode::CALL_ELSEWHERE);

        role::set(database, "everyone", AT_FIRST - Permissions::CONNECT).expect("set");
        while !matches!(other.next(), ServerFrameKind::CallEnded(it) if it.code == ErrorCode::NOT_ALLOWED)
        {
        }
        a.ask(channel, false);
        while !matches!(a.next(), ServerFrameKind::CallEnded(it) if it.code == ErrorCode::NOT_ALLOWED)
        {
        }
    });
}

#[test]
fn a_server_without_voice_says_so() {
    in_database!("duydas_c_none", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let server = Running::new(config, None);
        let mut a = Client::new(&server, &sign_in(database, ada));
        a.ask(channel, false);
        assert_eq!(a.ended().code, ErrorCode::CALL_NO_VOICE);
    });
}

#[test]
fn someone_without_udp_talks_too() {
    in_database!("duydas_c_tunnel", |config| {
        let database = &mut open(config);
        let [ada, bob] = [(); 2].map(|()| user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bob).expect("in");
        let mut server = Running::with_voice(config, None, Rules::default());
        let mut a = Client::new(&server, &sign_in(database, ada));
        let token = sign_in(database, bob);
        let mut b = Client::new(&server, &token);
        a.join(channel, false);
        b.is_blocked = true;
        b.join(channel, false);
        let said = a.say(1);
        b.wait("heard", |it| it.heard == [said.clone()]);
        let said = b.say(1);
        a.wait("heard", |it| it.heard == [said.clone()]);

        // The connection breaks, and another one goes on with the same call.
        let ticket = b.joined.as_ref().expect("in a call").ticket.clone();
        let address = server.address;
        let open = |ticket: &str| Wire::open(address, None, VOICE, Some(ticket));
        b.tunnel = Some(open(&ticket).expect("open"));
        let said = b.say(2);
        a.wait("heard", |it| it.heard.last() == Some(&said));
        let said = a.say(2);
        b.wait("heard", |it| it.heard.last() == Some(&said));

        // The user's own token is no ticket, and a ticket opens nothing else.
        let refused = Some(Status(401));
        assert_eq!(open(&token.text()).err(), refused);
        assert_eq!(Wire::open(server.address, None, VOICE, None).err(), refused);
        let wrong = Wire::open(server.address, None, GATEWAY, Some(&ticket));
        assert_eq!(wrong.err(), refused);

        // It ends with the place.
        let leave = LeaveCall {
            join_id: b.last_join,
        };
        b.wire
            .send(ClientFrameKind::LeaveCall(leave))
            .expect("sent");
        let closed = |tunnel: &mut Wire| {
            let start = Instant::now();
            loop {
                assert!(start.elapsed() < PATIENCE);
                if let Err(code) = tunnel.datagrams() {
                    break code;
                }
            }
        };
        assert_eq!(
            closed(b.tunnel.as_mut().expect("a tunnel")),
            Some(Code::NORMAL)
        );
        assert_eq!(open(&ticket).err(), refused);

        // What no datagram can be ends a tunnel, but not the call.
        b.join(channel, false);
        let ticket = b.joined.as_ref().expect("in a call").ticket.clone();
        let too_long = b.tunnel.as_mut().expect("a tunnel");
        too_long.send_datagram(&[0; 2049]).expect("sent");
        assert_eq!(closed(too_long), Some(Code::TOO_BIG));
        let mut text = open(&ticket).expect("open");
        text.send_text("hello");
        assert_eq!(closed(&mut text), Some(Code::UNSUPPORTED_DATA));
        let last = open(&ticket).expect("open");
        // The server says so to whoever is in one when it stops. It waits for the others to be gone.
        drop((text, b.tunnel));
        server.stop(vec![last, a.wire, b.wire]);
    });
}
