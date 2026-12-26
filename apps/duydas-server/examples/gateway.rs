//! Measures the gateway: 1,000 clients that connect, 20 at a time, and messages to a channel that
//! all of them read, 5 a second, without TLS and with it.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example gateway -- \
//!     localhost 5432 duydas duydas
//! ```
//!
//! It makes a database `duydas_gateway_example`, after dropping one of that name, and drops it if
//! nothing fails. The clients run in the same program, one thread reads for all of them, and their
//! time is in the figures.

#![allow(clippy::print_stdout)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::client::{self, Ask, Client};
use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_net::websocket::{self, Event, Limits, Offer};
use duydas_postgres::{Config, Connection, Host, Options, Password, Pool, migrate};
use duydas_proto::Message;
use duydas_proto::v1::{
    ClientFrame, ClientFrameKind, Hello, SendMessage, ServerFrame, ServerFrameKind,
};
use duydas_server::password::{Passwords, Stored};
use duydas_server::serve::{GATEWAY, Rules, server};
use duydas_server::{account, store};
use duydas_sys::crypto::issue::{Request, issue};

const TEXT: &str = "Yarın akşam sekizde sesli kanalda buluşalım mı? Yeni sürümü birlikte deneriz.";
const CLIENTS: usize = 1000;
const MESSAGES: u128 = 100;
const PAUSE: Duration = Duration::from_millis(200);
const PATIENCE: Duration = Duration::from_secs(60);

type Failure = Box<dyn std::error::Error + Send + Sync>;

struct Peer {
    socket: TcpStream,
    stream: Stream,
    websocket: websocket::Connection,
}

impl Peer {
    fn receive(&mut self) -> Result<(), Failure> {
        let (mut buffer, mut out) = ([0; 4096], Vec::new());
        let read = self.socket.read(&mut buffer)?;
        if read == 0 {
            return Err("the server closed a connection".into());
        }
        self.stream.receive(&buffer[..read], &mut out);
        self.socket.write_all(&out)?;
        Ok(())
    }

    fn open(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        token: &str,
    ) -> Result<Self, Failure> {
        let now = Instant::now();
        let mut out = Vec::new();
        let stream = match tls {
            None => Stream::plain(),
            Some(tls) => {
                Stream::client(tls, "localhost", SystemTime::now(), now, PATIENCE, &mut out)?
            }
        };
        let socket = TcpStream::connect(address)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(PATIENCE))?;
        let mut peer = Self {
            socket,
            stream,
            websocket: websocket::Connection::client(Limits::default(), now),
        };
        peer.socket.write_all(&out)?;
        while !peer.stream.is_open() {
            peer.receive()?;
        }
        let mut http = Client::new(client::Limits::default());
        let ask = Ask {
            method: "GET",
            host: "localhost",
            target: GATEWAY,
            fields: &[("Authorization", token)],
        };
        let (mut request, mut out) = (Vec::new(), Vec::new());
        Offer::new()?.request(&mut http, &mut request, now, &ask)?;
        peer.stream.send(&request, &mut out)?;
        peer.socket.write_all(&out)?;
        loop {
            let (used, event) = http.receive(peer.stream.input(), now)?;
            let switched = matches!(event, Some(client::Event::Switched(_)));
            peer.stream.consume(used);
            if switched {
                break;
            }
            peer.receive()?;
        }
        peer.send(ClientFrameKind::Hello(Hello {
            newest_version: 1,
            oldest_version: 1,
            ..Hello::default()
        }))?;
        while !matches!(peer.next()?, ServerFrameKind::Resync(_)) {}
        Ok(peer)
    }

    fn send(&mut self, kind: ClientFrameKind) -> Result<(), Failure> {
        let frame = ClientFrame { kind: Some(kind) }.encode();
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket.send_binary(&mut message, &frame)?;
        self.stream.send(&message, &mut out)?;
        self.socket.write_all(&out)?;
        Ok(())
    }

    fn next(&mut self) -> Result<ServerFrameKind, Failure> {
        loop {
            let (mut message, mut out) = (Vec::new(), Vec::new());
            let input = self.stream.input();
            let (used, event) = self
                .websocket
                .receive(input, Instant::now(), &mut message)?;
            self.stream.consume(used);
            self.stream.send(&message, &mut out)?;
            self.socket.write_all(&out)?;
            match event {
                Some(Event::Binary(bytes)) => {
                    return ServerFrame::decode(&bytes)?.kind.ok_or("no kind".into());
                }
                Some(event) => return Err(format!("{event:?}").into()),
                None => self.receive()?,
            }
        }
    }
}

fn tell(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize].as_secs_f64() * 1e3;
    println!(
        "  {what}: p50 {:.1} ms, p99 {:.1} ms, longest {:.1} ms",
        at(0.5),
        at(0.99),
        at(1.0)
    );
}

fn measure(config: &Config, channel: i64, tokens: &[String], secure: bool) -> Result<(), Failure> {
    let own = issue(&Request::default(), None)?;
    let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes())?;
    let trust = Arc::new(ClientConfig::new(own.certificate.as_bytes())?);
    let trust = secure.then_some(&trust);
    let pool = Pool::new(config.clone(), Options::default(), |news| {
        println!("  {news:?}")
    })?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let log = store::log_id(&mut Connection::open(config)?)?;
    let server = server(
        vec![listener],
        pool,
        log,
        Passwords::new(1, 1)?,
        secure.then(|| Arc::new(tls)),
        Rules::default(),
        |notice| println!("  {notice:?}"),
    )?;
    let handle = server.handle();
    let running = thread::spawn(move || server.run().map(drop));

    println!("{}", if secure { "With TLS" } else { "Without TLS" });
    let start = Instant::now();
    let mut peers = thread::scope(|scope| {
        let threads: Vec<_> = tokens
            .chunks(CLIENTS / 20)
            .map(|tokens| {
                let open = move |token: &String| Peer::open(address, trust, token);
                scope.spawn(move || tokens.iter().map(open).collect::<Result<Vec<_>, _>>())
            })
            .collect();
        let peers = threads.into_iter().map(|t| t.join().expect("no panic"));
        peers.collect::<Result<Vec<_>, _>>()
    })?
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    println!(
        "  {CLIENTS} clients connected and had their channels after {:.0} ms, 20 at a time",
        start.elapsed().as_secs_f64() * 1e3
    );

    let (mut answers, mut last) = (Vec::new(), Vec::new());
    for n in 0..MESSAGES {
        let begin = Instant::now();
        peers[0].send(ClientFrameKind::SendMessage(SendMessage {
            channel_id: channel.cast_unsigned(),
            send_id: (n | u128::from(secure) << 64).to_be_bytes().to_vec(),
            content: TEXT.to_owned(),
        }))?;
        while !matches!(peers[0].next()?, ServerFrameKind::MessageSent(_)) {}
        answers.push(begin.elapsed());
        for peer in &mut peers {
            while !matches!(peer.next()?, ServerFrameKind::Event(_)) {}
        }
        last.push(begin.elapsed());
        thread::sleep(PAUSE.saturating_sub(begin.elapsed()));
    }
    tell("from sending a message to its answer", answers);
    tell("from sending a message to the last of its receipts", last);
    handle.stop();
    drop(peers);
    running.join().expect("no panic")?;
    Ok(())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, user, database] = &arguments[..] else {
        return Err("host, port, user and database are needed".into());
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    config.password = std::env::var("DUYDAS_POSTGRES_PASSWORD")
        .ok()
        .map(Password::new);
    let mut maker = Connection::open(&config)?;
    maker.batch("DROP DATABASE IF EXISTS duydas_gateway_example WITH (FORCE)")?;
    maker.batch("CREATE DATABASE duydas_gateway_example")?;
    config.database = "duydas_gateway_example".to_owned();
    let mut connection = Connection::open(&config)?;
    migrate(&mut connection, store::MIGRATIONS)?;
    let nobody = Stored::new("none".to_owned());
    let mut channel = None;
    let mut tokens = Vec::new();
    for n in 0..CLIENTS {
        let user = account::create(&mut connection, &format!("user-{n}"), &nobody)?;
        match channel {
            None => channel = Some(store::create_channel(&mut connection, user, "kanal")?),
            Some(channel) => {
                store::add_member(&mut connection, channel, user)?;
            }
        }
        let begun = account::sign_in(&mut connection, user, &nobody, None, "example")?;
        tokens.push(format!("Bearer {}", begun.tokens.access.text()));
    }
    let channel = channel.ok_or("no channel")?;
    for secure in [false, true] {
        measure(&config, channel, &tokens, secure)?;
    }
    drop(connection);
    maker.batch("DROP DATABASE duydas_gateway_example WITH (FORCE)")?;
    Ok(())
}
