//! WebSocket over the server's event loop (ADR 0060).
//!
//! `cargo run --release -p duydas-net --example websocket` times echoes, and messages to 1,000
//! peers, over connections to itself.
//! `cargo run --release -p duydas-net --example websocket -- 9001` echoes every message at that
//! port, for other programs to try. Messages may then be up to 32 MiB.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::hint::black_box;
use std::io::{Read, Write};
use std::mem;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::{self, Misuse};
use duydas_net::server::{self, Connections, Handle, Id, Link, Server, Service};
use duydas_net::websocket::{self, Code, Event, Limits};

type Failure = Box<dyn std::error::Error>;

const PIECE: usize = 16 * 1024;

/// Echoes what each peer says, and passes on what other threads say to everyone.
struct Echo {
    limits: Limits,
    peers: Vec<Id>,
}

struct Peer {
    talk: Talk,
    /// What was written, and how much of it the link took.
    out: Vec<u8>,
    taken: usize,
}

enum Talk {
    Http(http::Connection),
    WebSocket(websocket::Connection),
}

impl Peer {
    /// Reads and answers, each message once the link took the answer before. Otherwise a peer
    /// that speaks but does not listen would have its answers pile up. Says what was used.
    fn read(
        &mut self,
        link: &mut Link<'_>,
        limits: &Limits,
        input: &[u8],
    ) -> Result<usize, Misuse> {
        let mut used = 0;
        while self.write(link) {
            let (more, goes_on) = match &mut self.talk {
                Talk::Http(http) => {
                    let (more, accepted) = greet(http, &input[used..], link.now(), &mut self.out)?;
                    if accepted {
                        let websocket = websocket::Connection::new(limits.clone(), link.now());
                        self.talk = Talk::WebSocket(websocket);
                    }
                    (more, accepted)
                }
                Talk::WebSocket(websocket) => {
                    let received = websocket.receive(&input[used..], link.now(), &mut self.out);
                    // The peer was told what was wrong.
                    let (more, event) = received.unwrap_or_default();
                    match &event {
                        Some(Event::Text(text)) => websocket::text(&mut self.out, text),
                        Some(Event::Binary(bytes)) => websocket::binary(&mut self.out, bytes),
                        Some(Event::Close { .. }) | None => {}
                    }
                    (more, event.is_some())
                }
            };
            used += more;
            if !goes_on {
                self.write(link);
                break;
            }
        }
        self.settle(link);
        Ok(used)
    }

    /// Hands the link what was written, as far as there is room. Says whether that was all.
    fn write(&mut self, link: &mut Link<'_>) -> bool {
        while self.taken < self.out.len() {
            // In pieces, as a message may be longer than all that the link takes.
            let end = self.out.len().min(self.taken + PIECE);
            if link.send(&self.out[self.taken..end]).is_err() {
                return false;
            }
            self.taken = end;
        }
        self.out.clear();
        self.out.shrink_to(PIECE);
        self.taken = 0;
        true
    }

    /// What follows from how far the connection is.
    fn settle(&mut self, link: &mut Link<'_>) {
        if self.taken < self.out.len() {
            // The server itself gives up a peer that takes nothing.
            link.pause();
            link.set_timer(None);
            return;
        }
        let (closes, deadline) = match &mut self.talk {
            Talk::Http(http) => (http.closes(), http.deadline(link.now())),
            Talk::WebSocket(websocket) => (websocket.closes(), websocket.deadline()),
        };
        if closes {
            link.close();
        } else {
            link.resume();
        }
        link.set_timer(deadline);
    }
}

/// Answers HTTP requests until one asks for a WebSocket. Says how much input was used, and
/// whether there is one now.
fn greet(
    http: &mut http::Connection,
    input: &[u8],
    now: Instant,
    out: &mut Vec<u8>,
) -> Result<(usize, bool), Misuse> {
    match http.receive(input, now) {
        Ok((used, Some(http::Event::Request(request)))) => match websocket::accept(&request) {
            Ok(accept) => accept.switch(http, out).map(|()| (used, true)),
            Err(refusal) => {
                refusal.respond(http, out, SystemTime::now())?;
                Ok((used, false))
            }
        },
        Ok((used, _)) => Ok((used, false)),
        Err(error) => {
            http.refuse(out, SystemTime::now(), error.status());
            Ok((input.len(), false))
        }
    }
}

impl Service for Echo {
    type Connection = Peer;
    /// What everyone gets.
    type Message = Vec<u8>;

    fn connected(&mut self, link: &mut Link<'_>, _peer: SocketAddr) -> Option<Peer> {
        let mut peer = Peer {
            talk: Talk::Http(http::Connection::new(http::Limits::default())),
            out: Vec::new(),
            taken: 0,
        };
        peer.settle(link);
        self.peers.push(link.id());
        Some(peer)
    }

    fn input(&mut self, peer: &mut Peer, link: &mut Link<'_>, input: &[u8]) -> usize {
        peer.read(link, &self.limits, input).unwrap_or_else(|_| {
            link.abort();
            0
        })
    }

    fn timer(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        match &mut peer.talk {
            Talk::Http(http) => http.time_out(&mut peer.out, SystemTime::now()),
            // It may be on a slow line, and has to get this before it can answer.
            Talk::WebSocket(websocket) if websocket.is_open() && link.unsent() > 0 => {
                websocket.resumed(link.now());
            }
            Talk::WebSocket(websocket) => websocket.time_out(&mut peer.out, link.now()),
        }
        peer.write(link);
        peer.settle(link);
    }

    fn room(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        if peer.write(link)
            && let Talk::WebSocket(websocket) = &mut peer.talk
        {
            websocket.resumed(link.now());
        }
        peer.settle(link);
    }

    fn message(&mut self, connections: &mut Connections<'_, Peer>, message: Vec<u8>) {
        // Once for all of them.
        let mut frame = Vec::new();
        websocket::binary(&mut frame, &message);
        for id in &self.peers {
            if let Some((peer, mut link)) = connections.get(*id)
                && let Talk::WebSocket(websocket) = &peer.talk
                && websocket.is_open()
                // One that is this far behind has to ask for what it missed.
                && peer.out.is_empty()
            {
                let _ = link.send(&frame);
            }
        }
    }

    fn closed(&mut self, id: Id, _peer: Peer, _why: server::Closed) {
        self.peers.retain(|peer| *peer != id);
    }

    fn stopping(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        match &mut peer.talk {
            Talk::Http(http) => http.end_of_input(),
            Talk::WebSocket(websocket) => {
                websocket.close(&mut peer.out, Code::GOING_AWAY, "", link.now());
            }
        }
        peer.write(link);
        peer.settle(link);
    }
}

fn serve(
    port: u16,
    limits: Limits,
    options: server::Options,
) -> std::io::Result<(Server<Echo>, SocketAddr)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let peers = Vec::new();
    let server = Server::new(vec![listener], Echo { limits, peers }, options)?;
    Ok((server, address))
}

fn main() -> Result<(), Failure> {
    if let Some(port) = std::env::args().nth(1) {
        let limits = Limits {
            message: 32 << 20,
            ..Limits::default()
        };
        let (server, address) = serve(port.parse()?, limits, server::Options::default())?;
        println!("ws://{address}");
        server.run()?;
        return Ok(());
    }

    for length in [64, 256, 64 * 1024] {
        read(length)?;
    }
    let (server, address) = serve(0, Limits::default(), server::Options::default())?;
    let handle = server.handle();
    let running = thread::spawn(move || server.run().map(drop));
    echo(address)?;
    everyone(address, &handle)?;
    handle.stop();
    running.join().map_err(|_| "the server failed")??;
    Ok(())
}

/// A message as a client sends it. A client has to take a new key each time, but here it is
/// only about the time.
fn masked(message: &[u8]) -> Vec<u8> {
    const KEY: [u8; 4] = [0x37, 0xFA, 0x21, 0x3D];
    let mut frame = Vec::new();
    websocket::binary(&mut frame, message);
    let head = frame.len() - message.len();
    frame[1] |= 0x80;
    for (byte, key) in frame[head..].iter_mut().zip(KEY.iter().cycle()) {
        *byte ^= key;
    }
    frame.splice(head..head, KEY);
    frame
}

/// Reads a message and writes it back, without sockets.
fn read(length: usize) -> Result<(), Failure> {
    let times = u32::try_from((200 << 20) / (length + 200))?.min(500_000);
    let input = masked(&vec![7; length]);
    let now = Instant::now();
    let mut websocket = websocket::Connection::new(Limits::default(), now);
    let mut out = Vec::new();
    let start = Instant::now();
    for _ in 0..times {
        out.clear();
        let (_, event) = websocket.receive(black_box(&input), now, &mut out)?;
        let Some(Event::Binary(message)) = event else {
            return Err("no message".into());
        };
        websocket::binary(&mut out, &message);
        black_box(&out);
    }
    println!(
        "{length} bytes, without sockets: {:?}",
        start.elapsed() / times
    );
    Ok(())
}

const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
    Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
    Sec-WebSocket-Version: 13\r\n\r\n";

fn connect(address: SocketAddr) -> std::io::Result<TcpStream> {
    let mut socket = TcpStream::connect(address)?;
    socket.set_nodelay(true)?;
    socket.write_all(REQUEST)?;
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    if !head.starts_with(b"HTTP/1.1 101 ") {
        return Err(std::io::Error::other("no WebSocket"));
    }
    Ok(socket)
}

fn told(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |percent| times[times.len() * percent / 100];
    format!("p50 {:?}, p99 {:?}", at(50), at(99))
}

fn echo(address: SocketAddr) -> Result<(), Failure> {
    let mut socket = connect(address)?;
    let message = masked(&[7; 256]);
    let mut answer = [0; 260];
    let mut times = Vec::with_capacity(20_000);
    for _ in 0..20_000 {
        let start = Instant::now();
        socket.write_all(&message)?;
        socket.read_exact(&mut answer)?;
        times.push(start.elapsed());
    }
    println!("an echo of 256 bytes: {}", told(times));
    Ok(())
}

/// From one message's start until the last of 1,000 peers has it. One thread reads for all.
fn everyone(address: SocketAddr, handle: &Handle<Vec<u8>>) -> Result<(), Failure> {
    const PEERS: usize = 1000;
    let mut sockets = Vec::with_capacity(PEERS);
    for _ in 0..PEERS {
        sockets.push(connect(address)?);
    }
    let (arrived, arrivals) = channel();
    let reading = thread::spawn(move || -> std::io::Result<()> {
        let mut frame = [0; 260];
        for _ in 0..200 {
            for socket in &mut sockets {
                socket.read_exact(&mut frame)?;
            }
            let _ = arrived.send(Instant::now());
        }
        Ok(())
    });
    let mut times = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        handle
            .send(vec![7; 256])
            .map_err(|_| "the server is gone")?;
        times.push(arrivals.recv()? - start);
    }
    reading.join().map_err(|_| "reading failed")??;
    println!(
        "256 bytes to 1,000 peers, until the last: {}",
        told(mem::take(&mut times))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Longer than anything here takes, even on a busy machine.
    const LONG: Duration = Duration::from_secs(20);

    fn start(limits: Limits, options: server::Options) -> (SocketAddr, Handle<Vec<u8>>) {
        let (server, address) = serve(0, limits, options).expect("a server");
        let handle = server.handle();
        thread::spawn(move || server.run().map(drop));
        (address, handle)
    }

    fn client(address: SocketAddr) -> TcpStream {
        let socket = connect(address).expect("a WebSocket");
        socket.set_read_timeout(Some(LONG)).expect("a timeout");
        socket.set_write_timeout(Some(LONG)).expect("a timeout");
        socket
    }

    /// The next frame: its first byte, and what it carries.
    fn next(socket: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0; 2];
        socket.read_exact(&mut head).expect("a frame");
        let length = match head[1] {
            126 => {
                let mut length = [0; 2];
                socket.read_exact(&mut length).expect("a length");
                usize::from(u16::from_be_bytes(length))
            }
            127 => {
                let mut length = [0; 8];
                socket.read_exact(&mut length).expect("a length");
                usize::try_from(u64::from_be_bytes(length)).expect("a length")
            }
            length => usize::from(length),
        };
        let mut payload = vec![0; length];
        socket.read_exact(&mut payload).expect("the rest");
        (head[0], payload)
    }

    fn ends(mut socket: TcpStream) {
        assert_eq!(socket.read(&mut [0]).expect("the end"), 0);
    }

    #[test]
    fn messages_come_back() {
        let (address, _) = start(Limits::default(), server::Options::default());
        let mut socket = TcpStream::connect(address).expect("a connection");
        socket.set_read_timeout(Some(LONG)).expect("a timeout");
        // The first message comes along with the request.
        let first = [REQUEST, &masked(b"first")].concat();
        socket.write_all(&first).expect("sent");
        let mut answer = vec![0; 129 + 7];
        socket.read_exact(&mut answer).expect("an answer");
        let answer = String::from_utf8_lossy(&answer).into_owned();
        assert!(answer.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n"));
        assert!(answer.ends_with("\u{5}first"), "{answer:?}");

        for length in [0, 125, 126, 65536] {
            let message = vec![b'a'; length];
            socket.write_all(&masked(&message)).expect("sent");
            assert!(next(&mut socket) == (0x82, message), "{length}");
        }
        socket.write_all(&masked(&[0; 65537])).expect("sent");
        assert_eq!(next(&mut socket), (0x88, vec![0x03, 0xF1]));
        ends(socket);
    }

    #[test]
    fn a_peer_that_does_not_read_gets_every_answer_later() {
        const MESSAGES: usize = 200;
        let options = server::Options {
            // Less than one message.
            unsent: 50_000,
            ..server::Options::default()
        };
        let (address, _) = start(Limits::default(), options);
        let mut socket = client(address);
        let mut speaking = socket.try_clone().expect("the same socket");
        let speaks = thread::spawn(move || {
            for at in 0..MESSAGES {
                let message = vec![at as u8; 60_000];
                speaking.write_all(&masked(&message)).expect("sent");
            }
        });
        thread::sleep(Duration::from_millis(200));
        for at in 0..MESSAGES {
            assert!(next(&mut socket) == (0x82, vec![at as u8; 60_000]), "{at}");
        }
        speaks.join().expect("spoken");
    }

    #[test]
    fn a_silent_peer_is_pinged_and_dropped() {
        let limits = Limits {
            ping_after: Duration::from_millis(100),
            answer_within: Duration::from_secs(2),
            ..Limits::default()
        };
        let (address, _) = start(limits, server::Options::default());
        let mut socket = client(address);
        // One that answers stays.
        for _ in 0..5 {
            assert_eq!(next(&mut socket), (0x89, Vec::new()));
            let mut pong = masked(b"");
            pong[0] = 0x8A;
            socket.write_all(&pong).expect("sent");
        }
        assert_eq!(next(&mut socket), (0x89, Vec::new()));
        ends(socket);
    }

    #[test]
    fn a_peer_on_a_slow_line_is_not_taken_for_silent() {
        let limits = Limits {
            ping_after: Duration::from_millis(200),
            answer_within: Duration::from_secs(1),
            ..Limits::default()
        };
        let (address, handle) = start(limits, server::Options::default());
        let mut socket = client(address);
        // More than the system takes, all the while: the rest waits in the server.
        for _ in 0..200 {
            for _ in 0..20 {
                handle.send(vec![7; 60_000]).expect("sent");
            }
            thread::sleep(Duration::from_millis(10));
        }
        // It did not read for longer than a silent peer may stay, and is still there.
        socket.write_all(&masked(b"here")).expect("sent");
        while next(&mut socket) != (0x82, b"here".to_vec()) {}
    }

    #[test]
    fn everyone_hears_of_the_end() {
        let (address, handle) = start(Limits::default(), server::Options::default());
        let mut sockets = [client(address), client(address)];
        handle.send(b"for all".to_vec()).expect("sent");
        for socket in &mut sockets {
            assert_eq!(next(socket), (0x82, b"for all".to_vec()));
        }
        handle.stop();
        let mut close = masked(&[0x03, 0xE9]);
        close[0] = 0x88;
        for mut socket in sockets {
            assert_eq!(next(&mut socket), (0x88, vec![0x03, 0xE9]));
            socket.write_all(&close).expect("sent");
            ends(socket);
        }
    }

    #[test]
    fn others_are_told_what_is_here() {
        let (address, _) = start(Limits::default(), server::Options::default());
        let mut socket = TcpStream::connect(address).expect("a connection");
        socket.set_read_timeout(Some(LONG)).expect("a timeout");
        let request = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        socket.write_all(request).expect("sent");
        let mut answer = String::new();
        socket.read_to_string(&mut answer).expect("an answer");
        assert!(answer.starts_with("HTTP/1.1 426 Upgrade Required\r\n"));
        assert!(answer.contains("\r\nSec-WebSocket-Version: 13\r\n"));
    }
}
