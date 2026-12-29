//! Measures a call on a server that runs elsewhere, such as on a small machine: so many people join
//! one channel's call, and some of them speak all the time. Tells how long their voice takes from
//! one client to another, and how much of it is lost.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example call -- \
//!     192.0.2.1:443 fullchain.pem udp 25 3 30 database.example 5432 duydas duydas
//! ```
//!
//! After the certificate, for which the same holds as in `load.rs`: `udp`, or `web` for a call in
//! which nobody has UDP (ADR 0120); the people, those of them who speak, and for how many seconds.
//! **This leaves its users and its channel in the database**, so it needs one for nothing else.
//!
//! For `udp`, the server's voice has to have an address of the same kind as the one given here.
//!
//! The time is from before a client encrypts a packet until another has decrypted it. Neither the
//! devices nor Opus nor the jitter buffer are in it. Everybody runs in this program, so that all go
//! by the same clock, and its own threads can hold up what it measures.

#![allow(clippy::print_stdout)]

mod peer;

use std::collections::BTreeSet;
use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::tls::ClientConfig;
use duydas_postgres::{Config, Connection, Host, Password};
use duydas_proto::v1::{CallJoined, ClientFrameKind, JoinCall, ServerFrameKind};
use duydas_server::authenticator::Given;
use duydas_server::password::Stored;
use duydas_server::serve::VOICE;
use duydas_server::{account, store};
use duydas_voice::dtls::Certificate;
use duydas_voice::ice::{
    self, Agent, Candidate, Credentials, Kind, Mode, TUNNEL_SERVER, tunnel_client,
};
use duydas_voice::media::PAYLOAD_TYPE;
use duydas_voice::rtcp;
use duydas_voice::rtp::{self, Form, Header, Packet};
use duydas_voice::transport::{Received, State, Transport};
use peer::{Failure, Peer, tell};

const FRAME: Duration = Duration::from_millis(20);
/// What 20 ms of voice have at 32 kbit/s.
const PAYLOAD: usize = 80;
/// So long after the last packet the clients still listen.
const LATE: Duration = Duration::from_secs(1);
/// So long until all are connected.
const SOON: Duration = Duration::from_secs(20);
/// As often as the client says what it hears.
const REPORT: Duration = Duration::from_secs(5);
/// Seconds in which voice took longer are told.
const SLOW: Duration = Duration::from_millis(50);
const LONGEST_WAIT: Duration = Duration::from_millis(100);

/// How a client's voice goes to the server and back.
enum Way {
    Udp(UdpSocket, SocketAddr),
    Web(Box<Peer>),
}

impl Way {
    fn send(&mut self, to: SocketAddr, data: &[u8]) -> Result<(), Failure> {
        match self {
            Self::Udp(socket, _) => {
                socket.send_to(data, to)?;
            }
            Self::Web(peer) => peer.send_binary(data)?,
        }
        Ok(())
    }

    /// What comes within this time, from where and to which address.
    fn receive(
        &mut self,
        within: Duration,
    ) -> Result<(SocketAddr, SocketAddr, Vec<Vec<u8>>), Failure> {
        match self {
            Self::Udp(socket, own) => {
                socket.set_read_timeout(Some(within.max(Duration::from_micros(1))))?;
                let mut buffer = [0; 2048];
                // A timeout has a different kind on each system, and an ICMP error is no reason
                // to stop. What is really wrong shows as loss.
                Ok(match socket.recv_from(&mut buffer) {
                    Ok((length, from)) => (*own, from, vec![buffer[..length].to_vec()]),
                    Err(_) => (*own, *own, Vec::new()),
                })
            }
            Self::Web(peer) => Ok((tunnel_client(0), TUNNEL_SERVER, peer.take_within(within)?)),
        }
    }
}

struct Person {
    gateway: Peer,
    way: Way,
    transport: Transport,
    ssrc: u32,
}

#[derive(Default)]
struct Heard {
    /// When it was sent, and how long it took.
    packets: Vec<(Duration, Duration)>,
    /// So many packets were its own.
    said: u16,
    /// By how much this program was late with one of its own packets.
    latest_send: Duration,
}

/// Clients are not in step, so some do things at nearly the same time, by chance.
fn chance(below: Duration) -> Duration {
    let chance = RandomState::new().build_hasher().finish();
    Duration::from_nanos(chance % below.as_nanos() as u64)
}

fn candidates(joined: &CallJoined) -> Result<Vec<Candidate>, Failure> {
    let mut candidates = Vec::new();
    for address in &joined.addresses {
        let ip: IpAddr = match address.ip.len() {
            4 => <[u8; 4]>::try_from(&address.ip[..])?.into(),
            _ => <[u8; 16]>::try_from(&address.ip[..])?.into(),
        };
        candidates.push(Candidate {
            kind: Kind::Host,
            address: SocketAddr::new(ip, address.port.try_into()?),
            priority: 1,
            foundation: "1".to_owned(),
        });
    }
    Ok(candidates)
}

impl Person {
    fn join(
        address: SocketAddr,
        trust: Option<&Arc<ClientConfig>>,
        token: &str,
        channel: i64,
        web: bool,
    ) -> Result<Self, Failure> {
        let mut gateway = Peer::open(address, trust, token)?;
        let any: IpAddr = match address {
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0))?;
        // Which of its addresses the system uses for this server. Nothing is sent for that.
        let probe = UdpSocket::bind((any, 0))?;
        probe.connect(address)?;
        let own = SocketAddr::new(probe.local_addr()?.ip(), socket.local_addr()?.port());
        let host = if web { tunnel_client(0) } else { own };
        let agent = Agent::new(
            Mode::Full,
            Credentials::generate()?,
            &[host],
            ice::Config::default(),
            Instant::now(),
        )?;
        let mut transport = Transport::new(agent, Arc::new(Certificate::generate()?));
        let credentials = transport.agent().credentials();
        gateway.send(ClientFrameKind::JoinCall(JoinCall {
            channel_id: channel.cast_unsigned(),
            join_id: 1,
            ice_username: credentials.ufrag().to_owned(),
            ice_password: credentials.password().to_owned(),
            fingerprint: transport.fingerprint().to_vec(),
            muted: false,
            since_ms: 0,
        }))?;
        let joined = loop {
            match gateway.next()? {
                ServerFrameKind::CallJoined(joined) => break joined,
                ServerFrameKind::CallEnded(ended) => return Err(format!("{ended:?}").into()),
                _ => {}
            }
        };
        let (way, candidates) = if web {
            let ticket = format!("Bearer {}", joined.ticket);
            let peer = Peer::connect(address, trust, VOICE, &ticket)?;
            let candidate = Candidate {
                kind: Kind::Relayed,
                address: TUNNEL_SERVER,
                priority: ice::priority(Kind::Relayed, 0),
                foundation: "2".to_owned(),
            };
            (Way::Web(Box::new(peer)), vec![candidate])
        } else {
            (Way::Udp(socket, own), candidates(&joined)?)
        };
        let server = Credentials::new(&joined.ice_username, &joined.ice_password)?;
        let fingerprint = joined.fingerprint[..].try_into()?;
        transport.set_remote(&server, &candidates, &fingerprint, Instant::now())?;
        let mut person = Self {
            gateway,
            way,
            transport,
            ssrc: joined.ssrc,
        };
        let start = Instant::now();
        while person.transport.state() != State::Connected {
            if start.elapsed() > SOON {
                return Err("no way to the server".into());
            }
            person.turn(Instant::now() + LONGEST_WAIT, None)?;
        }
        Ok(person)
    }

    /// Does what has to be done, and reads until this time at the latest.
    fn turn(
        &mut self,
        until: Instant,
        mut heard: Option<(Instant, &mut Heard)>,
    ) -> Result<(), Failure> {
        self.transport.handle_timeout(Instant::now());
        while let Some(it) = self.transport.poll_transmit() {
            self.way.send(it.remote, &it.data)?;
        }
        let until = self
            .transport
            .poll_timeout()
            .map_or(until, |at| at.min(until));
        let within = until.saturating_duration_since(Instant::now());
        let (to, from, came) = self.way.receive(within)?;
        for data in came {
            let now = Instant::now();
            let received = self.transport.receive(now, to, from, &data);
            let (Some(Received::Rtp(packet)), Some((start, heard))) = (received, heard.as_mut())
            else {
                continue;
            };
            let packet = Packet::parse(packet).map_err(|error| format!("{error:?}"))?;
            let sent = u64::from_be_bytes(packet.payload[..8].try_into()?);
            let sent = Duration::from_nanos(sent);
            let took = start.elapsed().saturating_sub(sent);
            heard.packets.push((sent, took));
        }
        Ok(())
    }

    /// Says so long after the start this was.
    fn say(&mut self, start: Instant, sequence: u16) -> Result<Duration, Failure> {
        let header = Header {
            marker: false,
            payload_type: PAYLOAD_TYPE,
            sequence,
            timestamp: u32::from(sequence) * 960,
            ssrc: self.ssrc,
        };
        let mut payload = [7; PAYLOAD];
        let now = start.elapsed();
        payload[..8].copy_from_slice(&u64::try_from(now.as_nanos())?.to_be_bytes());
        let (mut packet, mut out) = (Vec::new(), Vec::new());
        rtp::write(&header, &[], &[], Form::OneByte, &payload, &mut packet)
            .map_err(|error| format!("{error:?}"))?;
        let path = self
            .transport
            .send_rtp(Instant::now(), &packet, &mut out)
            .map_err(|error| format!("{error:?}"))?;
        self.way.send(path.remote, &out)?;
        Ok(now)
    }

    fn report(&mut self) -> Result<(), Failure> {
        let (mut report, mut out) = (Vec::new(), Vec::new());
        rtcp::write_receiver_report(&mut report, self.ssrc, &[])
            .map_err(|error| format!("{error:?}"))?;
        let path = self
            .transport
            .send_rtcp(Instant::now(), &report, &mut out)
            .map_err(|error| format!("{error:?}"))?;
        self.way.send(path.remote, &out)
    }

    /// Stays in the call until all are there, and says when they begin, if they do.
    fn wait(
        &mut self,
        start: &OnceLock<Instant>,
        given_up: &AtomicBool,
    ) -> Result<Option<Instant>, Failure> {
        let mut report = Instant::now();
        loop {
            if given_up.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if let Some(start) = start.get() {
                return Ok(Some(*start));
            }
            if Instant::now() >= report {
                self.report()?;
                self.gateway.stay()?;
                report = Instant::now() + REPORT;
            }
            self.turn(Instant::now() + LONGEST_WAIT, None)?;
        }
    }

    /// Hears the others for so many frames, and speaks if it has a time to begin at.
    fn talk(
        &mut self,
        start: Instant,
        speaks: Option<Duration>,
        frames: u16,
    ) -> Result<Heard, Failure> {
        let mut heard = Heard::default();
        let end = start + FRAME * u32::from(frames) + LATE;
        // Later than this the others may not hear it any more.
        let last = end - LATE / 2;
        let mut report = start + chance(REPORT);
        loop {
            let now = Instant::now();
            if now >= end {
                return Ok(heard);
            }
            if now >= report {
                self.report()?;
                self.gateway.stay()?;
                report = now + REPORT;
                // That may have taken a while.
                continue;
            }
            let mut until = end.min(report);
            if let Some(phase) = speaks.filter(|_| heard.said < frames && now < last) {
                let due = phase + FRAME * u32::from(heard.said);
                if now >= start + due {
                    heard.said += 1;
                    let sent = self.say(start, heard.said)?;
                    heard.latest_send = heard.latest_send.max(sent.saturating_sub(due));
                    continue;
                }
                until = until.min(start + due);
            }
            self.turn(until, Some((start, &mut heard)))?;
        }
    }
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [
        address,
        certificate,
        way,
        people,
        speaking,
        seconds,
        host,
        port,
        user,
        database,
    ] = &arguments[..]
    else {
        return Err(
            "address, certificate, udp or web, people, those who speak, seconds, and the \
                    database's host, port, user and name are needed"
                .into(),
        );
    };
    let web = match way.as_str() {
        "udp" => false,
        "web" => true,
        _ => return Err("the way is udp or web".into()),
    };
    let address: SocketAddr = address.parse()?;
    let (people, speaking): (usize, usize) = (people.parse()?, speaking.parse()?);
    if speaking == 0 || speaking > people || people < 2 {
        return Err("at least two people, of whom at least one speaks".into());
    }
    let frames: u16 = (seconds.parse::<u32>()? * 50).try_into()?;
    let trust = match certificate.as_str() {
        "-" => None,
        path => Some(Arc::new(ClientConfig::new(&std::fs::read(path)?)?)),
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    config.password = std::env::var("DUYDAS_POSTGRES_PASSWORD")
        .ok()
        .map(Password::new);
    let connection = &mut Connection::open(&config)?;
    let nobody = Stored::new("none".to_owned());
    // Names are taken once, and one may want to measure more than once.
    let run = std::time::SystemTime::UNIX_EPOCH.elapsed()?.as_secs();
    let (mut tokens, mut channel) = (Vec::new(), None);
    for n in 0..people {
        let user = account::create(connection, &format!("call-{run}-{n}"), &nobody)?;
        match channel {
            None => channel = Some(store::create_channel(connection, user, "kanal")?),
            Some(channel) => {
                store::add_member(connection, channel, user)?;
            }
        }
        let begun = account::sign_in(connection, user, &nobody, None, &Given::none(), "example")?;
        tokens.push(format!("Bearer {}", begun.tokens.access.text()));
    }
    let channel = channel.ok_or("no channel")?;

    let (start, given_up) = (OnceLock::new(), AtomicBool::new(false));
    let heard = thread::scope(|scope| {
        let (start, given_up) = (&start, &given_up);
        let mut threads = Vec::new();
        let mut joining = Vec::new();
        for (n, token) in tokens.iter().enumerate() {
            let begin = Instant::now();
            let mut person = match Person::join(address, trust.as_ref(), token, channel, web) {
                Ok(person) => person,
                Err(error) => {
                    given_up.store(true, Ordering::Relaxed);
                    return Err(error);
                }
            };
            joining.push(begin.elapsed());
            let speaks = (n < speaking).then(|| chance(FRAME));
            threads.push(scope.spawn(move || match person.wait(start, given_up)? {
                Some(start) => person.talk(start, speaks, frames),
                None => Ok(Heard::default()),
            }));
        }
        tell("from connecting to the server to having a voice", joining);
        println!("  speaking");
        // Later than anybody waits for something else.
        start.get_or_init(|| Instant::now() + 2 * LONGEST_WAIT);
        let heard = threads.into_iter().map(|it| it.join().expect("no panic"));
        heard.collect::<Result<Vec<_>, _>>()
    })?;
    let latest = heard.iter().map(|it| it.latest_send).max();
    let said: usize = heard.iter().map(|it| usize::from(it.said)).sum();
    let packets: Vec<_> = heard.into_iter().flat_map(|it| it.packets).collect();
    let slow = packets.iter().filter(|(_, took)| *took > SLOW);
    let slow: BTreeSet<String> = slow
        .map(|(sent, _)| format!("{:3}", sent.as_secs()))
        .collect();
    let times: Vec<Duration> = packets.into_iter().map(|(_, took)| took).collect();
    let unsaid = usize::from(frames) * speaking - said;
    if unsaid > 0 {
        println!("  this program was too slow to send {unsaid} packets, which count as nothing");
    }
    let expected = said * (people - 1);
    println!(
        "  {} of {expected} packets came, {} are missing",
        times.len(),
        expected.saturating_sub(times.len())
    );
    tell("from one client to another", times);
    let slow: Vec<_> = slow.iter().map(|it| it.trim()).collect();
    println!("  over {SLOW:?} in the seconds: {}", slow.join(", "));
    println!(
        "  this program sent a packet {:.1} ms late at most",
        latest.unwrap_or_default().as_secs_f64() * 1e3
    );
    Ok(())
}
