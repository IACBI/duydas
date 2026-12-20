//! What the server's event loop costs (ADR 0058):
//! `cargo run --release -p duydas-net --example server`.
//!
//! Opens idle connections to itself, 10,000 or as many as its argument says, each with a timer
//! set. Then it times echoes over one more connection, and messages that go to 1,000 of them.
//! On Linux it tells the memory the connections take too. On Linux and macOS the limit on open
//! files has to be above twice the number of connections.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::server::{Closed, Connections, Id, Link, Options, Server, Service};
use duydas_sys::poll::{Events, Interest, Poller};

type Failure = Box<dyn std::error::Error>;

const ECHOES: usize = 20_000;
/// The channel of the budget in `docs/performance.md`.
const MEMBERS: usize = 1000;
const MESSAGES: usize = 200;
const LENGTH: usize = 256;

/// Echoes, and passes messages on to the first so many connections.
struct Chat {
    everyone: Vec<Id>,
    connected: Sender<()>,
}

impl Service for Chat {
    type Connection = ();
    type Message = (usize, Vec<u8>);

    fn connected(&mut self, link: &mut Link<'_>, _peer: SocketAddr) -> Option<()> {
        link.set_timer(Some(link.now() + Duration::from_secs(3600)));
        self.everyone.push(link.id());
        let _ = self.connected.send(());
        Some(())
    }

    fn input(&mut self, (): &mut (), link: &mut Link<'_>, input: &[u8]) -> usize {
        // As a server does that drops connections which stay silent.
        link.set_timer(Some(link.now() + Duration::from_secs(3600)));
        if link.send(input).is_err() {
            link.abort();
        }
        input.len()
    }

    fn timer(&mut self, (): &mut (), link: &mut Link<'_>) {
        link.close();
    }

    fn message(&mut self, connections: &mut Connections<'_, ()>, (count, message): Self::Message) {
        for id in self.everyone.iter().take(count) {
            if let Some(((), mut link)) = connections.get(*id)
                && link.send(&message).is_err()
            {
                link.abort();
            }
        }
    }

    fn closed(&mut self, _id: Id, (): (), why: Closed) {
        if !matches!(why, Closed::Finished | Closed::Failed(_)) {
            println!("a connection closed: {why:?}");
        }
    }
}

fn main() -> Result<(), Failure> {
    let idle = match std::env::args().nth(1) {
        Some(count) => count.parse::<usize>()?,
        None => 10_000,
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let (tell, connected) = channel();
    let chat = Chat {
        everyone: Vec::new(),
        connected: tell,
    };
    let server = Server::new(vec![listener], chat, Options::default())?;
    let handle = server.handle();
    let running = thread::spawn(move || server.run().map(drop));

    let before = resident();
    let start = Instant::now();
    let mut peers = Vec::with_capacity(idle);
    for _ in 0..idle {
        peers.push(TcpStream::connect(address)?);
        connected.recv()?;
    }
    let took = start.elapsed();
    println!("{idle} idle connections, opened in {took:.1?}");
    if let (Some(before), Some(after)) = (before, resident())
        && idle > 0
    {
        let each = (after - before) as f64 / idle as f64;
        println!("  {after} KiB resident, {before} before: {each:.2} KiB each");
    }

    let mut peer = TcpStream::connect(address)?;
    peer.set_nodelay(true)?;
    let (sent, mut back) = ([7; 64], [0; 64]);
    let mut times = Vec::with_capacity(ECHOES);
    for _ in 0..ECHOES {
        let start = Instant::now();
        peer.write_all(&sent)?;
        peer.read_exact(&mut back)?;
        times.push(start.elapsed());
    }
    report("echo of 64 bytes", &mut times);

    let members = peers.len().min(MEMBERS);
    if members > 0 {
        let poller = Poller::new()?;
        for (key, peer) in peers[..members].iter().enumerate() {
            peer.set_nonblocking(true)?;
            poller.add(peer, key, Interest::READ)?;
        }
        let mut events = Events::with_capacity(members);
        let mut buffer = [0; 4096];
        let (mut firsts, mut lasts) = (Vec::new(), Vec::new());
        for _ in 0..MESSAGES {
            let start = Instant::now();
            handle
                .send((members, vec![1; LENGTH]))
                .map_err(|_| "the server is gone")?;
            let mut missing = members * LENGTH;
            while missing > 0 {
                poller.wait(&mut events, None)?;
                for event in events.iter() {
                    missing -= (&peers[event.key]).read(&mut buffer)?;
                }
                if firsts.len() == lasts.len() {
                    firsts.push(start.elapsed());
                }
            }
            lasts.push(start.elapsed());
        }
        println!("a message of {LENGTH} bytes to {members}:");
        report("first one there", &mut firsts);
        report("last one there", &mut lasts);
    }
    // A connection that is closed with something unread is reset, and leaves no port waiting.
    let _ = handle.send((usize::MAX, vec![0]));
    thread::sleep(Duration::from_millis(500));
    drop((peer, peers));
    handle.stop();
    running.join().map_err(|_| "the server panicked")??;
    Ok(())
}

fn report(what: &str, times: &mut [Duration]) {
    times.sort();
    let at = |percent: usize| times[(times.len() * percent / 100).min(times.len() - 1)];
    println!("  {what}: p50 {:.1?}, p99 {:.1?}", at(50), at(99));
}

/// This process's memory in KiB, where the system has a file that tells.
fn resident() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}
