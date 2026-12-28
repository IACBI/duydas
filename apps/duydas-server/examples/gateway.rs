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

mod peer;

use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::tls::{ClientConfig, ServerConfig};
use duydas_postgres::{Config, Connection, Host, Options, Password, Pool, migrate};
use duydas_proto::v1::{ClientFrameKind, SendMessage, ServerFrameKind};
use duydas_server::authenticator::Given;
use duydas_server::password::{Passwords, Stored};
use duydas_server::serve::{Database, Rules, server};
use duydas_server::{account, store};
use duydas_sys::crypto::issue::{Request, issue};
use peer::{Failure, Peer, TEXT, tell};

const CLIENTS: usize = 1000;
const MESSAGES: u128 = 100;
const PAUSE: Duration = Duration::from_millis(200);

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
        Database { pool, log },
        Passwords::new(1, 1)?,
        secure.then(|| Arc::new(tls)),
        Rules::default(),
        None,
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
            reply_to: 0,
            files: Vec::new(),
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
        let begun = account::sign_in(
            &mut connection,
            user,
            &nobody,
            None,
            &Given::none(),
            "example",
        )?;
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
