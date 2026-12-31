//! Measures a server that runs elsewhere, such as on a small machine: clients that connect and
//! then only stay, and 1,000 more that read one channel, to which 5 messages a second go.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example load -- \
//!     192.0.2.1:443 fullchain.pem 10000 database.example 5432 duydas duydas
//! ```
//!
//! The certificate has to be for `localhost`; `-` in its place is for a server without TLS, which
//! takes that from elsewhere only with `DUYDAS_BEHIND_PROXY=yes`. The server has to be running, and
//! the last four arguments are its own database. **This leaves its users and its channels there**,
//! so each run needs a new database that is for nothing else.
//!
//! One address may have an eighth of the server's connections, unless it has
//! `DUYDAS_BEHIND_PROXY=yes`. So for more clients than that, it has to be set.
//!
//! One thread reads for all the clients of the channel, and their time is in the figures.

#![allow(clippy::print_stdout)]

mod peer;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc::{TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::tls::ClientConfig;
use duydas_postgres::{Config, Connection, Host, Password};
use duydas_proto::v1::{ClientFrameKind, SendMessage, ServerFrameKind};
use duydas_server::authenticator::Given;
use duydas_server::password::Stored;
use duydas_server::{account, store};
use duydas_sys::files;
use peer::{Failure, Peer, TEXT, tell};

const READERS: usize = 1000;
/// A user may have 100 sessions (ADR 0069).
const SESSIONS: usize = 100;
const MESSAGES: u128 = 200;
const PAUSE: Duration = Duration::from_millis(200);
/// The budget. When messages took longer is told, as that often says why.
const SLOW: Duration = Duration::from_millis(50);
/// So many connect at the same time.
const TOGETHER: usize = 20;
/// So many connect before the first of them are looked after.
const BATCH: usize = 1000;
/// Files that this program has open besides its clients.
const OWN_FILES: usize = 64;

fn connect(
    address: SocketAddr,
    trust: Option<&Arc<ClientConfig>>,
    tokens: &[String],
) -> Result<Vec<Peer>, Failure> {
    let peers = thread::scope(|scope| {
        let threads: Vec<_> = tokens
            .chunks(tokens.len().div_ceil(TOGETHER).max(1))
            .map(|tokens| {
                let open = move |token: &String| Peer::open(address, trust, token);
                scope.spawn(move || tokens.iter().map(open).collect::<Result<Vec<_>, _>>())
            })
            .collect();
        let peers = threads.into_iter().map(|t| t.join().expect("no panic"));
        peers.collect::<Result<Vec<_>, _>>()
    })?;
    Ok(peers.into_iter().flatten().collect())
}

fn tell_connected(count: usize, start: Instant) {
    let within = start.elapsed().as_secs_f64();
    println!("  {count} clients connected after {within:.1} s, {TOGETHER} at a time");
}

fn sign_in(connection: &mut Connection, user: i64) -> Result<String, Failure> {
    let nobody = Stored::new("none".to_owned());
    let begun = account::sign_in(connection, user, &nobody, None, &Given::none(), "example")?;
    Ok(format!("Bearer {}", begun.tokens.access.text()))
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [address, certificate, idle, host, port, user, database] = &arguments[..] else {
        return Err(
            "address, certificate, idle clients, and the database's host, port, user and \
                    name are needed"
                .into(),
        );
    };
    let (address, idle) = (address.parse()?, idle.parse::<usize>()?);
    let trust = match certificate.as_str() {
        "-" => None,
        path => Some(Arc::new(ClientConfig::new(&std::fs::read(path)?)?)),
    };
    let files = idle + READERS + OWN_FILES;
    if let Some(most) = files::allow_open(files as u64)?
        && most < files as u64
    {
        return Err(format!("this needs {files} open files, and the system allows {most}").into());
    }
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    config.password = std::env::var("DUYDAS_POSTGRES_PASSWORD")
        .ok()
        .map(Password::new);
    let connection = &mut Connection::open(&config)?;
    let nobody = Stored::new("none".to_owned());

    let (mut silent, mut reading) = (Vec::new(), Vec::new());
    for n in 0..idle.div_ceil(SESSIONS) {
        let user = account::create(connection, &format!("idle-{n}"), &nobody)?;
        store::create_channel(connection, user, "sessiz")?;
        for _ in 0..SESSIONS.min(idle - silent.len()) {
            silent.push(sign_in(connection, user)?);
        }
    }
    let mut room = None;
    for n in 0..READERS {
        let user = account::create(connection, &format!("reader-{n}"), &nobody)?;
        match room {
            None => room = Some(store::create_channel(connection, user, "kanal")?),
            Some(room) => {
                store::add_member(connection, room, user)?;
            }
        }
        reading.push(sign_in(connection, user)?);
    }
    let room = room.ok_or("no channel")?;

    let (connected, new) = channel::<Vec<Peer>>();
    // They answer the server's pings from the beginning, or it would take them for gone before the
    // last ones are there.
    let stay = thread::spawn(move || -> Result<usize, String> {
        let mut silent = Vec::new();
        loop {
            match new.try_recv() {
                Ok(peers) => silent.extend(peers),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_secs(1)),
                Err(TryRecvError::Disconnected) => return Ok(silent.len()),
            }
            for peer in &mut silent {
                peer.stay().map_err(|error| error.to_string())?;
            }
        }
    });
    let start = Instant::now();
    for tokens in silent.chunks(BATCH) {
        // If they are not taken any more, the thread says why at the end.
        let _ = connected.send(connect(address, trust.as_ref(), tokens)?);
    }
    tell_connected(silent.len(), start);
    let start = Instant::now();
    let mut peers = connect(address, trust.as_ref(), &reading)?;
    tell_connected(reading.len(), start);
    let written = write_and_read(&mut peers, room);
    drop(connected);
    let silent = stay.join().expect("no panic")?;
    println!("  {silent} clients were silent all the time");
    written
}

fn write_and_read(peers: &mut [Peer], channel: i64) -> Result<(), Failure> {
    let (mut answers, mut after, mut last) = (Vec::new(), Vec::new(), Vec::new());
    let mut slow = Vec::new();
    let start = Instant::now();
    for n in 0..MESSAGES {
        let begin = Instant::now();
        peers[0].send(ClientFrameKind::SendMessage(SendMessage {
            channel_id: channel.cast_unsigned(),
            send_id: n.to_be_bytes().to_vec(),
            content: TEXT.to_owned(),
            reply_to: 0,
            files: Vec::new(),
        }))?;
        while !matches!(peers[0].next()?, ServerFrameKind::MessageSent(_)) {}
        let answered = Instant::now();
        answers.push(answered - begin);
        for peer in &mut *peers {
            while !matches!(peer.next()?, ServerFrameKind::Event(_)) {}
        }
        after.push(answered.elapsed());
        last.push(begin.elapsed());
        if begin.elapsed() > SLOW {
            slow.push(format!("{:.0} s", (begin - start).as_secs_f64()));
        }
        thread::sleep(PAUSE.saturating_sub(begin.elapsed()));
    }
    tell("from sending a message to its answer", answers);
    // The database has committed it before the answer, so what the budget counts is between these.
    tell("from its answer to the last of its receipts", after);
    tell("from sending a message to the last of its receipts", last);
    println!("  over {SLOW:?}, after: {}", slow.join(", "));
    Ok(())
}
