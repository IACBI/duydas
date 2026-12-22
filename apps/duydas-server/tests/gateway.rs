//! The gateway over real sockets, against a real PostgreSQL (ADR 0070), as in `store.rs`.

mod common;

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use common::{PATIENCE, in_database, open, user, waiting};
use duydas_net::http::client::{self, Ask, Client};
use duydas_net::server::Handle;
use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_net::websocket::{self, Code, Limits, Offer};
use duydas_postgres::{Config, Connection, Isolation, Options, Pool};
use duydas_proto::v1::{
    ChannelPosition, ClientFrame, ClientFrameKind, Error, ErrorCode, EventKind, Hello, Renew,
    SendMessage, ServerFrame, ServerFrameKind,
};
use duydas_proto::{Message, close};
use duydas_server::account::{self, Attempt, Token, Tokens};
use duydas_server::password::Stored;
use duydas_server::serve::{GATEWAY, News, server};
use duydas_server::store;
use duydas_sys::crypto::issue::{Request, issue};

/// A server that runs until the test is over.
struct Running {
    address: SocketAddr,
    handle: Handle<News>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Running {
    fn new(config: &Config, tls: Option<Arc<ServerConfig>>) -> Self {
        let options = Options {
            connections: 6,
            ..Options::default()
        };
        let pool = Pool::new(config.clone(), options, |_| {}).expect("a pool");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let address = listener.local_addr().expect("an address");
        let server = server(vec![listener], pool, tls).expect("a server");
        let handle = server.handle();
        let thread = thread::spawn(move || drop(server.run().expect("it runs")));
        Self {
            address,
            handle,
            thread: Some(thread),
        }
    }

    fn tell(&self, news: News) {
        self.handle.send(news).expect("it runs");
    }

    /// Stops it, with these clients there. They answer and go away, and it does not wait
    /// any longer than that.
    fn stop(&mut self, clients: Vec<Wire>) {
        let start = Instant::now();
        self.handle.stop();
        for mut client in clients {
            assert_eq!(client.closed(), Some(Code::GOING_AWAY.0));
        }
        if let Some(thread) = self.thread.take() {
            thread.join().expect("no panic");
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.handle.stop();
    }
}

/// How a request ended that did not become a WebSocket.
#[derive(Debug, PartialEq, Eq)]
struct Status(u16);

/// A client that waits for what it reads.
struct Wire {
    socket: TcpStream,
    stream: Stream,
    websocket: websocket::Connection,
}

impl Wire {
    fn open(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        path: &str,
        token: Option<&str>,
    ) -> Result<Self, Status> {
        Self::open_and_say(address, tls, path, token, None)
    }

    /// The client says this without waiting for the answer to its request.
    fn open_and_say(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        path: &str,
        token: Option<&str>,
        early: Option<ClientFrameKind>,
    ) -> Result<Self, Status> {
        let now = Instant::now();
        let mut socket = TcpStream::connect(address).expect("a connection");
        socket.set_read_timeout(Some(PATIENCE)).expect("a timeout");
        let mut out = Vec::new();
        let mut stream = match tls {
            None => Stream::plain(),
            Some(config) => Stream::client(
                config,
                "localhost",
                SystemTime::now(),
                now,
                PATIENCE,
                &mut out,
            )
            .expect("a stream"),
        };
        while !stream.is_open() {
            socket.write_all(&out).expect("sent");
            out.clear();
            receive(&mut socket, &mut stream, &mut out).expect("a handshake");
        }
        let mut http = Client::new(client::Limits::default());
        let offer = Offer::new().expect("random bytes");
        let value = token.map(|token| format!("Bearer {token}"));
        let fields: Vec<(&str, &str)> = value.iter().map(|v| ("Authorization", &**v)).collect();
        let ask = Ask {
            method: "GET",
            host: "localhost",
            target: path,
            fields: &fields,
        };
        let mut request = Vec::new();
        offer
            .request(&mut http, &mut request, now, &ask)
            .expect("a request");
        let mut websocket = websocket::Connection::client(Limits::default(), now);
        if let Some(kind) = early {
            let frame = ClientFrame { kind: Some(kind) }.encode();
            websocket.send_binary(&mut request, &frame).expect("open");
        }
        stream.send(&request, &mut out).expect("open");
        loop {
            socket.write_all(&out).expect("sent");
            out.clear();
            let (used, event) = http.receive(stream.input(), now).expect("a response");
            let switched = match event {
                Some(client::Event::Switched(response)) => {
                    offer.check(&response).expect("a WebSocket");
                    true
                }
                Some(client::Event::Response(response)) => return Err(Status(response.status.0)),
                _ => false,
            };
            stream.consume(used);
            if switched {
                break;
            }
            receive(&mut socket, &mut stream, &mut out).expect("an answer");
        }
        Ok(Self {
            socket,
            stream,
            websocket,
        })
    }

    fn send(&mut self, kind: ClientFrameKind) -> std::io::Result<()> {
        let frame = ClientFrame { kind: Some(kind) }.encode();
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket
            .send_binary(&mut message, &frame)
            .expect("open");
        self.stream.send(&message, &mut out).expect("open");
        self.socket.write_all(&out)
    }

    /// The next frame, or how the WebSocket was closed. `None` if the connection broke.
    fn next(&mut self) -> Result<ServerFrameKind, Option<Code>> {
        loop {
            let (mut message, mut out) = (Vec::new(), Vec::new());
            let input = self.stream.input();
            let received = self.websocket.receive(input, Instant::now(), &mut message);
            let (used, event) = received.expect("the protocol");
            self.stream.consume(used);
            let _ = self.stream.send(&message, &mut out);
            let _ = self.socket.write_all(&out);
            match event {
                Some(websocket::Event::Binary(bytes)) => {
                    let frame = ServerFrame::decode(&bytes).expect("a frame");
                    return Ok(frame.kind.expect("a kind"));
                }
                Some(websocket::Event::Close { code, .. }) => return Err(code),
                Some(websocket::Event::Text(text)) => panic!("text: {text}"),
                None => {}
            }
            out.clear();
            if receive(&mut self.socket, &mut self.stream, &mut out).is_none() {
                return Err(None);
            }
        }
    }

    fn closed(&mut self) -> Option<u16> {
        loop {
            if let Err(code) = self.next() {
                return code.map(|code| code.0);
            }
        }
    }
}

fn receive(socket: &mut TcpStream, stream: &mut Stream, out: &mut Vec<u8>) -> Option<()> {
    let mut buffer = [0; 16 * 1024];
    match socket.read(&mut buffer) {
        Ok(0) => None,
        Ok(read) => {
            stream.receive(&buffer[..read], out);
            Some(())
        }
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            panic!("nothing came")
        }
        Err(_) => None,
    }
}

fn hello(positions: &[(i64, u64)]) -> ClientFrameKind {
    let positions = positions
        .iter()
        .map(|&(channel, sequence)| ChannelPosition {
            channel_id: channel.cast_unsigned(),
            sequence,
        });
    ClientFrameKind::Hello(Hello {
        newest_version: 1,
        oldest_version: 1,
        client_version: "test".to_owned(),
        positions: positions.collect(),
    })
}

fn message(channel: i64, send_id: u128, content: &str) -> ClientFrameKind {
    ClientFrameKind::SendMessage(SendMessage {
        channel_id: channel.cast_unsigned(),
        send_id: send_id.to_be_bytes().to_vec(),
        content: content.to_owned(),
    })
}

/// Writes that many messages past the gateway.
fn fill(connection: &mut Connection, channel: i64, author: i64, count: i64, content: &str) {
    let mut transaction = connection.begin(Isolation::ReadCommitted).expect("begun");
    let begin = "UPDATE channels SET last_sequence = last_sequence + $2 WHERE id = $1
         RETURNING last_sequence - $2";
    let row = transaction.query_optional(begin, &[channel.into(), count.into()], |row| row.get(0));
    let after: i64 = row.expect("changed").expect("a channel");
    let (first, last) = (after + 1, after + count);
    let events = "INSERT INTO events SELECT $1, n, 1 FROM generate_series($2::bigint, $3) AS n";
    let values = [channel.into(), first.into(), last.into()];
    transaction.execute(events, &values).expect("written");
    let messages = "INSERT INTO messages SELECT $1, n, $4, gen_random_uuid(), now(), $5
         FROM generate_series($2::bigint, $3) AS n";
    let values = [
        channel.into(),
        first.into(),
        last.into(),
        author.into(),
        content.into(),
    ];
    transaction.execute(messages, &values).expect("written");
    transaction.commit().expect("done");
}

fn sign_in(connection: &mut Connection, user: i64) -> Tokens {
    let none = Stored::new("none".to_owned());
    let begun = account::sign_in(connection, user, &none, None, "test").expect("signed in");
    begun.tokens
}

fn connect(server: &Running, token: &Token, positions: &[(i64, u64)]) -> Wire {
    let mut wire = Wire::open(server.address, None, GATEWAY, Some(&token.text())).expect("open");
    wire.send(hello(positions)).expect("sent");
    let ready = wire.next().expect("ready");
    assert!(matches!(ready, ServerFrameKind::Ready(_)), "{ready:?}");
    wire
}

fn resync(wire: &mut Wire) -> (i64, u64) {
    match wire.next() {
        Ok(ServerFrameKind::Resync(at)) => (at.channel_id.cast_signed(), at.sequence),
        other => panic!("{other:?}"),
    }
}

/// The sequence and the content of the next message.
fn event(wire: &mut Wire) -> (u64, String) {
    match wire.next() {
        Ok(ServerFrameKind::Event(event)) => match event.kind {
            Some(EventKind::MessageCreated(message)) => (event.sequence, message.content),
            None => panic!("an event without a kind"),
        },
        other => panic!("{other:?}"),
    }
}

fn error(wire: &mut Wire) -> Error {
    match wire.next() {
        Ok(ServerFrameKind::Error(error)) => error,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_message_goes_to_everyone_in_the_channel() {
    in_database!("duydas_g_message", |config| {
        let database = &mut open(config);
        let (ada, bora, cem) = (user(database), user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let tokens = [ada, bora, cem].map(|user| sign_in(database, user));
        let own = issue(&Request::default(), None).expect("a certificate");
        let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let tls = Arc::new(tls.expect("an identity"));
        let trust = Arc::new(ClientConfig::new(own.certificate.as_bytes()).expect("trust"));
        for secure in [false, true] {
            let tls = secure.then(|| Arc::clone(&tls));
            let mut running = Running::new(config, tls);
            let [mut first, mut second, mut stranger] = tokens.each_ref().map(|tokens| {
                let trust = secure.then_some(&trust);
                let token = tokens.access.text();
                Wire::open(running.address, trust, GATEWAY, Some(&token)).expect("open")
            });
            let at = u64::from(secure) * 2;
            for (wire, user) in [(&mut first, ada), (&mut second, bora), (&mut stranger, cem)] {
                wire.send(hello(&[])).expect("sent");
                match wire.next() {
                    Ok(ServerFrameKind::Ready(ready)) => {
                        assert_eq!(ready.user_id, user.cast_unsigned());
                    }
                    other => panic!("{other:?}"),
                }
                if user != cem {
                    assert_eq!(resync(wire), (channel, at));
                }
            }
            let id = u128::from(secure);
            first.send(message(channel, id, "selam 👋")).expect("sent");
            match first.next() {
                Ok(ServerFrameKind::MessageSent(sent)) => {
                    assert_eq!(sent.sequence, at + 1);
                    assert_eq!(sent.send_id, id.to_be_bytes());
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(event(&mut first), (at + 1, "selam 👋".to_owned()));
            assert_eq!(event(&mut second), (at + 1, "selam 👋".to_owned()));
            stranger.send(message(channel, 7, "ben de")).expect("sent");
            assert_eq!(error(&mut stranger).code, ErrorCode::NOT_ALLOWED);
            // Whoever was away gets what they missed.
            drop(second);
            first
                .send(message(channel, id + 10, "orada mısın?"))
                .expect("sent");
            assert!(matches!(first.next(), Ok(ServerFrameKind::MessageSent(_))));
            if !secure {
                let mut second =
                    connect(&running, &tokens[1].access, &[(channel, at + 1), (99, 1)]);
                assert!(matches!(second.next(), Ok(ServerFrameKind::ChannelGone(_))));
                assert_eq!(event(&mut second), (at + 2, "orada mısın?".to_owned()));
            }
            running.stop(vec![first, stranger]);
        }
    });
}

#[test]
fn what_cannot_be_a_message() {
    in_database!("duydas_g_wrong", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let mut wire = connect(&server, &tokens.access, &[]);
        resync(&mut wire);
        for (content, code) in [
            ("  ".to_owned(), ErrorCode::INVALID),
            ("a\0".to_owned(), ErrorCode::INVALID),
            ("x".repeat(16 * 1024 + 1), ErrorCode::TOO_LONG),
        ] {
            wire.send(message(channel, 1, &content)).expect("sent");
            let error = error(&mut wire);
            assert_eq!((error.code, error.send_id.is_some()), (code, true));
        }
        // The same message twice is one, and the longest there may be.
        let longest = "x".repeat(16 * 1024);
        for n in 0..2 {
            wire.send(message(channel, 2, &longest)).expect("sent");
            match wire.next() {
                Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 1),
                other => panic!("{other:?}"),
            }
            if n == 0 {
                assert_eq!(event(&mut wire), (1, longest.clone()));
            }
        }
        let mut out = Vec::new();
        wire.websocket.send_text(&mut out, "selam").expect("open");
        wire.socket.write_all(&out).expect("sent");
        assert_eq!(wire.closed(), Some(Code::UNSUPPORTED_DATA.0));
    });
}

#[test]
fn only_a_good_token_opens_a_connection() {
    in_database!("duydas_g_token", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let ask = |path: &str, token: Option<&str>| {
            Wire::open(server.address, None, path, token)
                .err()
                .map(|status| status.0)
        };
        let good = tokens.access.text();
        assert_eq!(ask(GATEWAY, None), Some(401));
        assert_eq!(ask(GATEWAY, Some("x")), Some(401));
        assert_eq!(ask(GATEWAY, Some(&tokens.refresh.text())), Some(401));
        assert_eq!(
            ask(GATEWAY, Some(&good.replace(&good[60..70], "0000000000"))),
            Some(401)
        );
        assert_eq!(ask("/v1/gateway/", Some(&good)), Some(404));
        assert_eq!(ask("/", Some(&good)), Some(404));
        assert_eq!(ask(GATEWAY, Some(&good)), None);
        let mut plain = TcpStream::connect(server.address).expect("a connection");
        let request = format!("GET {GATEWAY} HTTP/1.1\r\nHost: x\r\n\r\n");
        plain.write_all(request.as_bytes()).expect("sent");
        let mut answer = String::new();
        plain.read_to_string(&mut answer).expect("an answer");
        assert!(answer.starts_with("HTTP/1.1 426 "), "{answer}");
        // Refreshed, so the one from before does not open anything any more.
        account::refresh(database, &tokens.refresh, &Attempt::new([1; 16])).expect("new ones");
        assert_eq!(ask(GATEWAY, Some(&good)), Some(401));
    });
}

#[test]
fn a_connection_ends_with_its_token() {
    in_database!("duydas_g_ends", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        database
            .batch("UPDATE sessions SET access_until = now() + interval '2 seconds'")
            .expect("sooner");
        let server = Running::new(config, None);
        let start = Instant::now();
        let mut wire = connect(&server, &tokens.access, &[]);
        assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));
        let after = start.elapsed().as_secs_f64();
        assert!((1.0..6.0).contains(&after), "{after} s");
    });
}

#[test]
fn a_database_that_is_away_is_not_a_wrong_token() {
    in_database!("duydas_g_away", |config| {
        let tokens = {
            let database = &mut open(config);
            let ada = user(database);
            sign_in(database, ada)
        };
        let mut away = config.clone();
        away.database = "duydas_g_no_such_database".to_owned();
        let server = Running::new(&away, None);
        let token = tokens.access.text();
        let status = Wire::open(server.address, None, GATEWAY, Some(&token)).err();
        assert_eq!(status, Some(Status(503)));
    });
}

#[test]
fn who_may_read_can_change_while_they_are_connected() {
    in_database!("duydas_g_change", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let (first, second) = (sign_in(database, ada), sign_in(database, bora));
        let server = Running::new(config, None);
        let mut ada_here = connect(&server, &first.access, &[]);
        resync(&mut ada_here);
        let mut bora_here = connect(&server, &second.access, &[]);
        store::add_member(database, channel, bora).expect("added");
        server.tell(News::changed(bora));
        assert_eq!(resync(&mut bora_here), (channel, 0));
        ada_here
            .send(message(channel, 1, "hoş geldin"))
            .expect("sent");
        assert_eq!(event(&mut bora_here), (1, "hoş geldin".to_owned()));
        store::remove_member(database, channel, bora).expect("removed");
        server.tell(News::changed(bora));
        assert!(matches!(
            bora_here.next(),
            Ok(ServerFrameKind::ChannelGone(_))
        ));

        // A new token of the same session keeps the connection, one of another session ends it.
        let next = account::refresh(database, &second.refresh, &Attempt::new([1; 16]));
        let next = next.expect("new ones");
        let renew = |token: &Token| {
            let access_token = token.text();
            ClientFrameKind::Renew(Renew { access_token })
        };
        bora_here.send(renew(&next.access)).expect("sent");
        bora_here
            .send(message(channel, 2, "hâlâ burada mıyım?"))
            .expect("sent");
        assert_eq!(error(&mut bora_here).code, ErrorCode::NOT_ALLOWED);
        bora_here.send(renew(&first.access)).expect("sent");
        assert_eq!(bora_here.closed(), Some(close::UNAUTHORIZED));

        // One connection for each session.
        let mut again = connect(&server, &first.access, &[]);
        assert_eq!(ada_here.closed(), Some(close::REPLACED));
        resync(&mut again);
        let session = first.access.session();
        account::sign_out(database, session).expect("signed out");
        server.tell(News::ended(vec![session]));
        assert_eq!(again.closed(), Some(close::UNAUTHORIZED));
        // Nobody told that this one ended, only that something changed.
        let third = sign_in(database, ada);
        let mut here = connect(&server, &third.access, &[]);
        account::sign_out(database, third.access.session()).expect("signed out");
        server.tell(News::changed(ada));
        assert_eq!(here.closed(), Some(close::UNAUTHORIZED));
    });
}

/// It takes nothing while far more is written than waits for it, and then gets all of it.
#[test]
fn a_client_that_does_not_read_gets_everything_later() {
    in_database!("duydas_g_slow", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let tokens = sign_in(database, bora);
        let server = Running::new(config, None);
        let mut slow = connect(&server, &tokens.access, &[]);
        resync(&mut slow);
        let writer = sign_in(database, ada);
        let mut writer = connect(&server, &writer.access, &[]);
        resync(&mut writer);
        let content = "x".repeat(16 * 1024);
        fill(database, channel, ada, 900, &content);
        // The gateway finds them when the next one comes through it.
        writer.send(message(channel, 1, "son")).expect("sent");
        while event_or_sent(&mut writer) != Some(901) {}
        for n in 1..=900 {
            let (sequence, text) = event(&mut slow);
            assert_eq!((sequence, text.len()), (n, content.len()));
        }
        assert_eq!(event(&mut slow), (901, "son".to_owned()));
    });
}

/// What waits for a client is limited, so it gets little of a channel that it may not read any
/// more.
#[test]
fn a_client_that_does_not_read_loses_access_all_the_same() {
    in_database!("duydas_g_lost", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        fill(database, channel, ada, 990, &"x".repeat(16 * 1024));
        let tokens = sign_in(database, bora);
        let server = Running::new(config, None);
        for told in [true, false] {
            let mut slow = connect(&server, &tokens.access, &[(channel, 0)]);
            thread::sleep(Duration::from_secs(1));
            store::remove_member(database, channel, bora).expect("removed");
            if told {
                server.tell(News::changed(bora));
            }
            let mut got = 0;
            while let Ok(ServerFrameKind::Event(event)) = slow.next() {
                got += 1;
                assert_eq!(event.sequence, got);
            }
            assert!((1..990).contains(&got), "{got}");
            // It was sent away from the channel, not from the server.
            slow.send(message(channel, 1, "x")).expect("sent");
            assert_eq!(error(&mut slow).code, ErrorCode::NOT_ALLOWED);
            store::add_member(database, channel, bora).expect("added");
        }
    });
}

/// It takes a little now and then, so it is never idle. Its session is over, so it has to go.
#[test]
fn a_client_cannot_stay_by_reading_slowly() {
    in_database!("duydas_g_stay", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        fill(database, channel, ada, 990, &"x".repeat(16 * 1024));
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let mut wire = connect(&server, &tokens.access, &[(channel, 0)]);
        thread::sleep(Duration::from_secs(1));
        server.tell(News::ended(vec![tokens.access.session()]));
        let start = Instant::now();
        let renew = || {
            let access_token = tokens.access.text();
            ClientFrameKind::Renew(Renew { access_token })
        };
        // The system still has a lot for it to read, but does not take what it writes any more.
        while wire.send(renew()).is_ok() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it is still there"
            );
            let _ = wire.socket.read(&mut [0; 1024]);
            thread::sleep(Duration::from_millis(50));
        }
        assert!(start.elapsed() > Duration::from_secs(5));
    });
}

/// The rules of the protocol let nobody do this, but what came early must not get stuck.
#[test]
fn a_client_may_speak_before_it_has_the_answer() {
    in_database!("duydas_g_early", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let token = tokens.access.text();
        let early = Some(hello(&[]));
        let wire = Wire::open_and_say(server.address, None, GATEWAY, Some(&token), early);
        let ready = wire.expect("open").next();
        assert!(matches!(ready, Ok(ServerFrameKind::Ready(_))), "{ready:?}");
    });
}

/// Several channels, in which more is missing than is read at once.
#[test]
fn a_client_that_was_away_gets_what_it_missed() {
    in_database!("duydas_g_missed", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let mut channels = Vec::new();
        for name in ["bir", "iki", "üç"] {
            let channel = store::create_channel(database, ada, name).expect("a channel");
            fill(database, channel, ada, 40, name);
            channels.push(channel);
        }
        // One of a kind that this server does not know.
        let of_another_kind = "WITH next AS (
                 UPDATE channels SET last_sequence = last_sequence + 1 WHERE id = $1
                 RETURNING last_sequence
             ) INSERT INTO events SELECT $1, last_sequence, 99 FROM next";
        let server = Running::new(config, None);
        let at: Vec<(i64, u64)> = channels.iter().map(|channel| (*channel, 0)).collect();
        let mut wire = connect(&server, &tokens.access, &at);
        let mut has: BTreeMap<i64, u64> = at.into_iter().collect();
        while has.values().any(|at| *at < 40) {
            let Ok(ServerFrameKind::Event(event)) = wire.next() else {
                panic!("no event");
            };
            let at = has
                .get_mut(&event.channel_id.cast_signed())
                .expect("one of them");
            *at += 1;
            assert_eq!(event.sequence, *at);
        }
        // The same id again, with other words. What was written counts.
        store::send_message(database, ada, channels[0], [5; 16], "ilk", 100).expect("sent");
        let again = u128::from_be_bytes([5; 16]);
        wire.send(message(channels[0], again, "sonraki"))
            .expect("sent");
        match wire.next() {
            Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 41),
            other => panic!("{other:?}"),
        }
        assert_eq!(event(&mut wire), (41, "ilk".to_owned()));
        database
            .execute(of_another_kind, &[channels[0].into()])
            .expect("written");
        wire.send(message(channels[0], 6, "son")).expect("sent");
        match wire.next() {
            Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 43),
            other => panic!("{other:?}"),
        }
        match wire.next() {
            Ok(ServerFrameKind::Event(event)) => {
                assert_eq!((event.sequence, event.kind), (42, None));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(event(&mut wire), (43, "son".to_owned()));
    });
}

/// Its token is still being looked at. It is told to come back, not that the token is wrong.
#[test]
fn a_client_that_is_not_in_yet_is_told_that_the_server_stops() {
    in_database!("duydas_g_stops", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let token = sign_in(database, ada).access.text();
        let server = Running::new(config, None);
        let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
        locked
            .batch("LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE")
            .expect("locked");
        thread::scope(|scope| {
            let asks = || Wire::open(server.address, None, GATEWAY, Some(&token)).err();
            let client = scope.spawn(asks);
            let waits = "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            waiting(config, waits);
            server.handle.stop();
            assert_eq!(client.join().expect("no panic"), Some(Status(503)));
        });
        locked.commit().expect("done");
    });
}

/// A connection breaks while its commit is under way. Nobody waits for it any more, and later it
/// goes through.
#[test]
fn a_commit_that_comes_late_is_told() {
    in_database!("duydas_g_late", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let tokens = [ada, bora].map(|user| sign_in(database, user));
        let server = Running::new(config, None);
        let [mut writer, mut reader] = tokens.each_ref().map(|tokens| {
            let mut wire = connect(&server, &tokens.access, &[]);
            resync(&mut wire);
            wire
        });
        let mut other = open(config);
        let mut late = other.begin(Isolation::ReadCommitted).expect("begun");
        for (sql, values) in [
            (
                "UPDATE channels SET last_sequence = 1 WHERE id = $1",
                &[channel.into()][..],
            ),
            ("INSERT INTO events VALUES ($1, 1, 1)", &[channel.into()]),
            (
                "INSERT INTO messages VALUES ($1, 1, $2, gen_random_uuid(), now(), 'geç')",
                &[channel.into(), ada.into()],
            ),
        ] {
            late.execute(sql, values).expect("written");
        }
        writer.send(message(channel, 1, "x")).expect("sent");
        let waits = "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        waiting(config, waits);
        let cut = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        database.query(cut, &[]).expect("cut");
        assert_eq!(error(&mut writer).code, ErrorCode::INTERNAL);
        // The gateway looks at the log, and has to wait for it.
        waiting(config, waits);
        late.commit().expect("done");
        assert_eq!(event(&mut reader), (1, "geç".to_owned()));
        assert_eq!(event(&mut writer), (1, "geç".to_owned()));
    });
}

fn event_or_sent(wire: &mut Wire) -> Option<u64> {
    match wire.next() {
        Ok(ServerFrameKind::Event(event)) => Some(event.sequence),
        Ok(ServerFrameKind::MessageSent(_)) => None,
        other => panic!("{other:?}"),
    }
}

/// Clients that write, read and connect anew, while the connections to the database are cut. Each
/// message is there once, and everyone has all of them in the same order.
#[test]
fn nothing_is_lost_when_connections_break() {
    const WRITERS: usize = 6;
    const EACH: u128 = 25;
    in_database!("duydas_g_breaks", |config| {
        let database = &mut open(config);
        let users: Vec<i64> = (0..WRITERS).map(|_| user(database)).collect();
        let channel = store::create_channel(database, users[0], "genel").expect("a channel");
        for &user in &users[1..] {
            store::add_member(database, channel, user).expect("added");
        }
        let tokens: Vec<Tokens> = users.iter().map(|&user| sign_in(database, user)).collect();
        let server = &Running::new(config, None);
        let logs: Vec<BTreeMap<u64, String>> = thread::scope(|scope| {
            let clients: Vec<_> = tokens
                .iter()
                .zip(0_u128..)
                .map(|(tokens, who)| {
                    scope.spawn(move || write_and_read(server, &tokens.access, channel, who, EACH))
                })
                .collect();
            let cut = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                 WHERE datname = current_database() AND pid <> pg_backend_pid()";
            while clients.iter().any(|client| !client.is_finished()) {
                thread::sleep(Duration::from_millis(400));
                database.query(cut, &[]).expect("cut");
            }
            let logs = clients
                .into_iter()
                .map(|client| client.join().expect("no panic"));
            logs.collect()
        });
        let all = WRITERS * EACH as usize;
        assert_eq!(logs[0].len(), all);
        assert!(logs[0].keys().copied().eq(1..=all as u64));
        assert!(logs.iter().all(|log| *log == logs[0]));
    });
}

/// Writes `each` messages, each until it has the answer, and reads until it has everyone's.
fn write_and_read(
    server: &Running,
    token: &Token,
    channel: i64,
    who: u128,
    each: u128,
) -> BTreeMap<u64, String> {
    let all = 6 * each as usize;
    let mut log = BTreeMap::new();
    let mut written = 0;
    let start = Instant::now();
    'connect: while written < each || log.len() < all {
        assert!(
            start.elapsed() < PATIENCE,
            "{written} written, {} read",
            log.len()
        );
        let Ok(mut wire) = Wire::open(server.address, None, GATEWAY, Some(&token.text())) else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        let at = log.len() as u64;
        if wire.send(hello(&[(channel, at)])).is_err() {
            continue;
        }
        let id = |n: u128| (who + 1) << 64 | n;
        let mut asked = None;
        while written < each || log.len() < all {
            if written < each && asked != Some(written) {
                asked = Some(written);
                let content = format!("{who} {written}");
                if wire.send(message(channel, id(written), &content)).is_err() {
                    continue 'connect;
                }
            }
            match wire.next() {
                Ok(ServerFrameKind::Event(event)) => {
                    assert_eq!(event.sequence, log.len() as u64 + 1);
                    let Some(EventKind::MessageCreated(message)) = event.kind else {
                        panic!("an event without a kind");
                    };
                    log.insert(event.sequence, message.content);
                }
                Ok(ServerFrameKind::MessageSent(sent)) => {
                    assert_eq!(sent.send_id, id(written).to_be_bytes());
                    written += 1;
                }
                Ok(ServerFrameKind::Error(error)) => {
                    let wait = error.retry_after_ms.expect("a wait");
                    thread::sleep(Duration::from_millis(u64::from(wait).min(250)));
                    asked = None;
                }
                Ok(ServerFrameKind::Ready(_)) => {}
                Ok(other) => panic!("{other:?}"),
                Err(_) => continue 'connect,
            }
        }
    }
    log
}
