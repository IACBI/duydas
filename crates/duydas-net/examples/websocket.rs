//! WebSocket over the server's event loop (ADR 0060).
//!
//! `cargo run --release -p duydas-net --example websocket` times echoes, and messages to 1,000
//! peers, over connections to itself, without TLS and with it (ADR 0061).
//! `cargo run --release -p duydas-net --example websocket -- 9001` echoes every message at that
//! port, for other programs to try. Messages may then be up to 32 MiB. With the names of two
//! files in PEM, the certificates and the key, it does so over TLS.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::hint::black_box;
use std::io::{Read, Write};
use std::mem;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::{self, Misuse};
use duydas_net::server::{self, Connections, Handle, Id, Link, Server, Service};
use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_net::websocket::{self, Code, Event, Limits};
use duydas_sys::crypto::issue::{Request, issue};

type Failure = Box<dyn std::error::Error>;

const PIECE: usize = 16 * 1024;
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(10);
/// What may wait for a peer before it is left out of what everyone gets.
const FAR_BEHIND: usize = 512 * 1024;

/// Echoes what each peer says, and passes on what other threads say to everyone.
struct Echo {
    limits: Limits,
    tls: Option<Arc<ServerConfig>>,
    handshake_within: Duration,
    peers: Vec<Id>,
}

impl Echo {
    fn new(limits: Limits, tls: Option<Arc<ServerConfig>>) -> Self {
        Self {
            limits,
            tls,
            handshake_within: HANDSHAKE_WITHIN,
            peers: Vec::new(),
        }
    }
}

struct Peer {
    stream: Stream,
    talk: Talk,
    /// What was written, as it goes to the peer, and how much of it the link took.
    out: Vec<u8>,
    taken: usize,
    /// Nothing more is said or read. The connection closes once the link took the rest.
    ending: bool,
}

enum Talk {
    Http(http::Connection),
    WebSocket(websocket::Connection),
}

impl Peer {
    /// Reads and answers, each message once the link took the answer before. Otherwise a peer
    /// that speaks but does not listen would have its answers pile up.
    fn read(&mut self, link: &mut Link<'_>, limits: &Limits) -> Result<(), Misuse> {
        // What came before the stream failed still counts.
        while self.write(link)
            && !self.ending
            && (self.stream.is_open() || !self.stream.input().is_empty())
        {
            let mut out = Vec::new();
            let input = self.stream.input();
            let (more, goes_on) = match &mut self.talk {
                Talk::Http(http) => {
                    let (more, accepted) = greet(http, input, link.now(), &mut out)?;
                    if accepted {
                        let websocket = websocket::Connection::new(limits.clone(), link.now());
                        self.talk = Talk::WebSocket(websocket);
                    }
                    (more, accepted)
                }
                Talk::WebSocket(websocket) => {
                    let received = websocket.receive(input, link.now(), &mut out);
                    // The peer was told what was wrong.
                    let (more, event) = received.unwrap_or_default();
                    match &event {
                        Some(Event::Text(text)) => websocket::text(&mut out, text),
                        Some(Event::Binary(bytes)) => websocket::binary(&mut out, bytes),
                        Some(Event::Close { .. }) | None => {}
                    }
                    (more, event.is_some())
                }
            };
            self.stream.consume(more);
            self.say(&out);
            if !goes_on {
                self.write(link);
                break;
            }
        }
        self.settle(link);
        Ok(())
    }

    /// Writes for the peer. A stream that failed has nobody to write to.
    fn say(&mut self, output: &[u8]) {
        let _ = self.stream.send(output, &mut self.out);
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
        if self.ending {
            link.close();
            return;
        }
        let (closes, deadline) = match &mut self.talk {
            _ if self.stream.deadline().is_some() => (false, self.stream.deadline()),
            Talk::Http(http) => (http.closes(), http.deadline(link.now())),
            Talk::WebSocket(websocket) => (websocket.closes(), websocket.deadline()),
        };
        if closes || self.stream.has_ended() || self.stream.failure().is_some() {
            self.stream.close(&mut self.out);
            self.ending = true;
            self.write(link);
            self.settle(link);
        } else {
            link.resume();
            link.set_timer(deadline);
        }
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
        let stream = match &self.tls {
            None => Stream::plain(),
            Some(config) => Stream::server(config, link.now(), self.handshake_within).ok()?,
        };
        let mut peer = Peer {
            stream,
            talk: Talk::Http(http::Connection::new(http::Limits::default())),
            out: Vec::new(),
            taken: 0,
            ending: false,
        };
        peer.settle(link);
        self.peers.push(link.id());
        Some(peer)
    }

    fn input(&mut self, peer: &mut Peer, link: &mut Link<'_>, input: &[u8]) -> usize {
        peer.stream.receive(input, &mut peer.out);
        if peer.read(link, &self.limits).is_err() {
            link.abort();
        }
        input.len()
    }

    fn timer(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        if peer.stream.deadline().is_some() {
            link.abort();
            return;
        }
        let mut out = Vec::new();
        match &mut peer.talk {
            Talk::Http(http) => http.time_out(&mut out, SystemTime::now()),
            // It may be on a slow line, and has to get this before it can answer.
            Talk::WebSocket(websocket) if websocket.is_open() && link.unsent() > 0 => {
                websocket.resumed(link.now());
            }
            Talk::WebSocket(websocket) => websocket.time_out(&mut out, link.now()),
        }
        peer.say(&out);
        peer.write(link);
        peer.settle(link);
    }

    fn room(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        if peer.write(link)
            && let Talk::WebSocket(websocket) = &mut peer.talk
        {
            websocket.resumed(link.now());
        }
        // Input may wait that came before.
        if peer.read(link, &self.limits).is_err() {
            link.abort();
        }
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
                && link.unsent() < FAR_BEHIND
            {
                // What was sealed has to be sent, so what the link does not take waits here.
                peer.say(&frame);
                if !peer.write(&mut link) {
                    peer.settle(&mut link);
                }
            }
        }
    }

    fn closed(&mut self, id: Id, _peer: Peer, _why: server::Closed) {
        self.peers.retain(|peer| *peer != id);
    }

    fn stopping(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        if peer.ending {
            return;
        }
        if !peer.stream.is_open() {
            link.close();
            return;
        }
        let mut out = Vec::new();
        match &mut peer.talk {
            Talk::Http(http) => http.end_of_input(),
            Talk::WebSocket(websocket) => {
                websocket.close(&mut out, Code::GOING_AWAY, "", link.now());
            }
        }
        peer.say(&out);
        peer.write(link);
        peer.settle(link);
    }
}

fn serve(
    port: u16,
    echo: Echo,
    options: server::Options,
) -> std::io::Result<(Server<Echo>, SocketAddr)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let server = Server::new(vec![listener], echo, options)?;
    Ok((server, address))
}

/// A certificate for `localhost`, and what trusts it.
fn identity() -> Result<(Arc<ServerConfig>, Arc<ClientConfig>), Failure> {
    let own = issue(&Request::default(), None)?;
    let server = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes())?;
    let client = ClientConfig::new(own.certificate.as_bytes())?;
    Ok((Arc::new(server), Arc::new(client)))
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(port) = arguments.first() {
        let limits = Limits {
            message: 32 << 20,
            ..Limits::default()
        };
        let tls = match &arguments[1..] {
            [chain, key] => {
                let config = ServerConfig::new(&std::fs::read(chain)?, &std::fs::read(key)?)?;
                Some(Arc::new(config))
            }
            _ => None,
        };
        let scheme = if tls.is_some() { "wss" } else { "ws" };
        let (server, address) = serve(
            port.parse()?,
            Echo::new(limits, tls),
            server::Options::default(),
        )?;
        println!("{scheme}://{address}");
        server.run()?;
        return Ok(());
    }

    for length in [64, 256, 64 * 1024] {
        read(length)?;
    }
    let (server, client) = identity()?;
    shake(&server, &client)?;
    for length in [256, 64 * 1024] {
        seal(&server, &client, length)?;
    }
    for (kind, server, client) in [("plain", None, None), ("TLS", Some(server), Some(client))] {
        println!("{kind}:");
        let service = Echo::new(Limits::default(), server);
        let (server, address) = serve(0, service, server::Options::default())?;
        let handle = server.handle();
        let running = thread::spawn(move || server.run().map(drop));
        echo(address, client.as_ref())?;
        everyone(address, client.as_ref(), &handle)?;
        handle.stop();
        running.join().map_err(|_| "the server failed")??;
    }
    Ok(())
}

/// A handshake without sockets. Gives both ends, and the time that the server took.
fn connected(
    server: &Arc<ServerConfig>,
    client: &Arc<ClientConfig>,
) -> Result<(Stream, Stream, Duration), Failure> {
    let now = Instant::now();
    let (mut hello, mut answer, mut end) = (Vec::new(), Vec::new(), Vec::new());
    let mut client = Stream::client(
        client,
        "localhost",
        SystemTime::now(),
        now,
        HANDSHAKE_WITHIN,
        &mut hello,
    )?;
    let start = Instant::now();
    let mut server = Stream::server(server, now, HANDSHAKE_WITHIN)?;
    server.receive(&hello, &mut answer);
    let mut took = start.elapsed();
    client.receive(&answer, &mut end);
    let start = Instant::now();
    server.receive(&end, &mut answer);
    took += start.elapsed();
    if !client.is_open() || !server.is_open() {
        return Err("no handshake".into());
    }
    Ok((server, client, took))
}

fn shake(server: &Arc<ServerConfig>, client: &Arc<ClientConfig>) -> Result<(), Failure> {
    let mut times = Vec::new();
    let start = Instant::now();
    for _ in 0..500 {
        times.push(connected(server, client)?.2);
    }
    println!(
        "a handshake: both ends {:?}, the server's {}",
        start.elapsed() / 500,
        told(times)
    );
    Ok(())
}

/// Seals a message and opens it.
fn seal(
    server: &Arc<ServerConfig>,
    client: &Arc<ClientConfig>,
    length: usize,
) -> Result<(), Failure> {
    let times = u32::try_from((100 << 20) / (length + 1000))?;
    let (mut server, mut client, _) = connected(server, client)?;
    let message = vec![7; length];
    let mut out = Vec::new();
    let (mut sealing, mut opening) = (Duration::ZERO, Duration::ZERO);
    for _ in 0..times {
        out.clear();
        let start = Instant::now();
        server.send(black_box(&message), &mut out)?;
        let middle = Instant::now();
        client.receive(&out, &mut Vec::new());
        opening += middle.elapsed();
        sealing += middle - start;
        client.consume(length);
    }
    println!(
        "{length} bytes: sealed in {:?}, opened in {:?}",
        sealing / times,
        opening / times
    );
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

/// A client's end that blocks, with TLS or without.
struct Client {
    socket: TcpStream,
    stream: Arc<Mutex<Stream>>,
    tls: bool,
    buffer: Vec<u8>,
}

impl Client {
    fn new(socket: TcpStream, tls: Option<&Arc<ClientConfig>>) -> std::io::Result<Self> {
        let mut hello = Vec::new();
        let stream = match tls {
            None => Stream::plain(),
            Some(config) => Stream::client(
                config,
                "localhost",
                SystemTime::now(),
                Instant::now(),
                HANDSHAKE_WITHIN,
                &mut hello,
            )
            .map_err(std::io::Error::other)?,
        };
        let mut client = Self {
            socket,
            stream: Arc::new(Mutex::new(stream)),
            tls: tls.is_some(),
            buffer: vec![0; PIECE],
        };
        client.socket.write_all(&hello)?;
        while !client.stream().is_open() {
            client.fetch()?;
        }
        Ok(client)
    }

    fn stream(&self) -> std::sync::MutexGuard<'_, Stream> {
        self.stream.lock().expect("a stream")
    }

    /// Reads what comes next. Says how much that was.
    fn fetch(&mut self) -> std::io::Result<usize> {
        let length = self.socket.read(&mut self.buffer)?;
        let mut out = Vec::new();
        let failure = {
            let mut stream = self.stream.lock().expect("a stream");
            stream.receive(&self.buffer[..length], &mut out);
            stream.failure()
        };
        self.socket.write_all(&out)?;
        if let Some(failure) = failure {
            return Err(std::io::Error::other(failure));
        }
        if length == 0 && self.tls && !self.stream().has_ended() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(length)
    }

    /// The same connection, for another thread, of which one reads and one writes.
    #[cfg(test)]
    fn try_clone(&self) -> std::io::Result<Self> {
        Ok(Self {
            socket: self.socket.try_clone()?,
            stream: Arc::clone(&self.stream),
            tls: self.tls,
            buffer: vec![0; PIECE],
        })
    }
}

impl Read for Client {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        loop {
            {
                let mut stream = self.stream();
                let length = stream.input().len().min(buffer.len());
                if length > 0 {
                    buffer[..length].copy_from_slice(&stream.input()[..length]);
                    stream.consume(length);
                    return Ok(length);
                }
            }
            if self.fetch()? == 0 {
                return Ok(0);
            }
        }
    }
}

impl Write for Client {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut out = Vec::new();
        let sent = self.stream().send(data, &mut out);
        sent.map_err(std::io::Error::other)?;
        self.socket.write_all(&out)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn connect(address: SocketAddr, tls: Option<&Arc<ClientConfig>>) -> std::io::Result<Client> {
    let socket = TcpStream::connect(address)?;
    socket.set_nodelay(true)?;
    let mut client = Client::new(socket, tls)?;
    client.write_all(REQUEST)?;
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    if !head.starts_with(b"HTTP/1.1 101 ") {
        return Err(std::io::Error::other("no WebSocket"));
    }
    Ok(client)
}

fn told(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |percent| times[times.len() * percent / 100];
    format!("p50 {:?}, p99 {:?}", at(50), at(99))
}

fn echo(address: SocketAddr, tls: Option<&Arc<ClientConfig>>) -> Result<(), Failure> {
    let mut socket = connect(address, tls)?;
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
fn everyone(
    address: SocketAddr,
    tls: Option<&Arc<ClientConfig>>,
    handle: &Handle<Vec<u8>>,
) -> Result<(), Failure> {
    const PEERS: usize = 1000;
    let mut sockets = Vec::with_capacity(PEERS);
    for _ in 0..PEERS {
        sockets.push(connect(address, tls)?);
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

    struct Running {
        address: SocketAddr,
        handle: Handle<Vec<u8>>,
        trusts: Option<Arc<ClientConfig>>,
    }

    impl Running {
        fn new(tls: bool, limits: Limits, options: server::Options) -> Self {
            let (config, trusts) = tls.then(|| identity().expect("a certificate")).unzip();
            Self::with(Echo::new(limits, config), trusts, options)
        }

        /// Over TLS, with a time for the handshake.
        fn shaking_within(within: Duration) -> Self {
            let (config, trusts) = identity().expect("a certificate");
            let options = server::Options {
                // So that nothing but the service ends a connection in time for a test.
                close_within: 10 * LONG,
                ..server::Options::default()
            };
            let echo = Echo {
                handshake_within: within,
                ..Echo::new(Limits::default(), Some(config))
            };
            Self::with(echo, Some(trusts), options)
        }

        fn with(echo: Echo, trusts: Option<Arc<ClientConfig>>, options: server::Options) -> Self {
            let (server, address) = serve(0, echo, options).expect("a server");
            let handle = server.handle();
            thread::spawn(move || server.run().map(drop));
            Self {
                address,
                handle,
                trusts,
            }
        }

        fn socket(&self) -> TcpStream {
            let socket = TcpStream::connect(self.address).expect("a connection");
            socket.set_read_timeout(Some(LONG)).expect("a timeout");
            socket.set_write_timeout(Some(LONG)).expect("a timeout");
            socket
        }

        /// A connection on which nothing was asked yet.
        fn open(&self) -> Client {
            Client::new(self.socket(), self.trusts.as_ref()).expect("a client")
        }

        fn client(&self) -> Client {
            let client = connect(self.address, self.trusts.as_ref()).expect("a WebSocket");
            let socket = &client.socket;
            socket.set_read_timeout(Some(LONG)).expect("a timeout");
            socket.set_write_timeout(Some(LONG)).expect("a timeout");
            client
        }
    }

    /// Runs a test without TLS and with it.
    fn both(test: impl Fn(bool)) {
        test(false);
        test(true);
    }

    /// The next frame: its first byte, and what it carries.
    fn next(socket: &mut Client) -> (u8, Vec<u8>) {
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

    /// The connection ends, as TLS has it if there is any.
    fn ends(mut socket: Client) {
        assert_eq!(socket.read(&mut [0]).expect("the end"), 0);
    }

    fn defaults(tls: bool) -> Running {
        Running::new(tls, Limits::default(), server::Options::default())
    }

    #[test]
    fn messages_come_back() {
        both(|tls| {
            let mut socket = defaults(tls).open();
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
        });
    }

    #[test]
    fn a_peer_that_does_not_read_gets_every_answer_later() {
        const MESSAGES: usize = 200;
        both(|tls| {
            let options = server::Options {
                // Less than one message.
                unsent: 50_000,
                ..server::Options::default()
            };
            let mut socket = Running::new(tls, Limits::default(), options).client();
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
        });
    }

    /// Input that waited in the stream is read once the peer took what was in its way, also if
    /// nothing more comes.
    #[test]
    fn what_waited_is_answered_without_more_input() {
        both(|tls| {
            let options = server::Options {
                unsent: 20_000,
                ..server::Options::default()
            };
            let running = Running::new(tls, Limits::default(), options);
            let mut socket = running.client();
            // Far more than the system and the server take, so that the messages after it are
            // read before it is written.
            for _ in 0..100 {
                running.handle.send(vec![1; 60_000]).expect("sent");
            }
            let many: Vec<u8> = (0..3000).flat_map(|_| masked(b"one of many")).collect();
            socket.write_all(&many).expect("sent");
            thread::sleep(Duration::from_millis(200));
            let mut count = 0;
            while count < 3000 {
                if next(&mut socket) == (0x82, b"one of many".to_vec()) {
                    count += 1;
                }
            }
        });
    }

    #[test]
    fn a_silent_peer_is_pinged_and_dropped() {
        both(|tls| {
            let limits = Limits {
                ping_after: Duration::from_millis(100),
                answer_within: Duration::from_secs(2),
                ..Limits::default()
            };
            let mut socket = Running::new(tls, limits, server::Options::default()).client();
            // One that answers stays.
            for _ in 0..5 {
                assert_eq!(next(&mut socket), (0x89, Vec::new()));
                let mut pong = masked(b"");
                pong[0] = 0x8A;
                socket.write_all(&pong).expect("sent");
            }
            assert_eq!(next(&mut socket), (0x89, Vec::new()));
            ends(socket);
        });
    }

    #[test]
    fn a_peer_on_a_slow_line_is_not_taken_for_silent() {
        both(|tls| {
            let limits = Limits {
                ping_after: Duration::from_millis(200),
                answer_within: Duration::from_secs(1),
                ..Limits::default()
            };
            let running = Running::new(tls, limits, server::Options::default());
            let mut socket = running.client();
            // More than the system takes, all the while: the rest waits in the server.
            for _ in 0..200 {
                for _ in 0..20 {
                    running.handle.send(vec![7; 60_000]).expect("sent");
                }
                thread::sleep(Duration::from_millis(10));
            }
            // It did not read for longer than a silent peer may stay, and is still there.
            socket.write_all(&masked(b"here")).expect("sent");
            while next(&mut socket) != (0x82, b"here".to_vec()) {}
        });
    }

    #[test]
    fn everyone_hears_of_the_end() {
        both(|tls| {
            let running = defaults(tls);
            let mut sockets = [running.client(), running.client()];
            running.handle.send(b"for all".to_vec()).expect("sent");
            for socket in &mut sockets {
                assert_eq!(next(socket), (0x82, b"for all".to_vec()));
            }
            running.handle.stop();
            let mut close = masked(&[0x03, 0xE9]);
            close[0] = 0x88;
            for mut socket in sockets {
                assert_eq!(next(&mut socket), (0x88, vec![0x03, 0xE9]));
                socket.write_all(&close).expect("sent");
                ends(socket);
            }
        });
    }

    #[test]
    fn others_are_told_what_is_here() {
        both(|tls| {
            let mut socket = defaults(tls).open();
            let request = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
            socket.write_all(request).expect("sent");
            let mut answer = String::new();
            socket.read_to_string(&mut answer).expect("an answer");
            assert!(answer.starts_with("HTTP/1.1 426 Upgrade Required\r\n"));
            assert!(answer.contains("\r\nSec-WebSocket-Version: 13\r\n"));
        });
    }

    #[test]
    fn one_that_does_not_speak_tls_is_dropped() {
        let running = defaults(true);
        let mut socket = running.socket();
        socket.write_all(REQUEST).expect("sent");
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).expect("an answer");
        assert_eq!(answer, b"");
        // Others are served.
        running.client();
    }

    /// What the server sends until the connection ends, which has to be before the read times out.
    fn rest(mut socket: TcpStream) -> Vec<u8> {
        let mut answer = Vec::new();
        match socket.read_to_end(&mut answer) {
            Ok(_) => {}
            // Dropped while there was input that nobody read.
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(error) => panic!("{error}"),
        }
        answer
    }

    #[test]
    fn a_handshake_that_is_not_done_in_time_is_given_up() {
        let running = Running::shaking_within(Duration::from_millis(200));
        assert_eq!(rest(running.socket()), b"");
    }

    #[test]
    fn a_server_that_stops_does_not_wait_for_handshakes() {
        let running = Running::shaking_within(10 * LONG);
        let socket = running.socket();
        // The server knows of the first one by now.
        running.client();
        running.handle.stop();
        assert_eq!(rest(socket), b"");
    }

    /// The end that TLS has is sent, even if the link has no room for it at first.
    #[test]
    fn an_end_waits_for_room() {
        // Enough for the handshake and little more.
        const UNSENT: usize = 2000;
        let (server, client) = identity().expect("a certificate");
        let (mut sealing, ..) = connected(&server, &client).expect("a handshake");
        let mut sealed = |write: &dyn Fn(&mut Vec<u8>)| {
            let (mut frame, mut out) = (Vec::new(), Vec::new());
            write(&mut frame);
            sealing.send(&frame, &mut out).expect("an open stream");
            out.len()
        };
        // The answer to a close, and TLS's own end, are as long.
        let end = sealed(&|out| out.extend([0x88, 2, 3, 0xE8]));
        let length = (1000..UNSENT)
            .find(|&length| {
                let answer = sealed(&|out| websocket::binary(out, &vec![0; length]));
                answer + end <= UNSENT && answer + 2 * end > UNSENT
            })
            .expect("an answer that leaves room for one of them");
        let options = server::Options {
            unsent: UNSENT,
            ..server::Options::default()
        };
        let running = Running::new(true, Limits::default(), options);
        let mut close = masked(&[3, 0xE8]);
        close[0] = 0x88;
        // The link makes room once a turn, which the second answer uses up.
        let all = [masked(&vec![1; length]), masked(&vec![2; length]), close].concat();
        for _ in 0..10 {
            let mut socket = running.client();
            socket.write_all(&all).expect("sent");
            assert!(next(&mut socket) == (0x82, vec![1; length]));
            assert!(next(&mut socket) == (0x82, vec![2; length]));
            assert_eq!(next(&mut socket), (0x88, vec![3, 0xE8]));
            ends(socket);
        }
    }

    #[test]
    fn a_connection_whose_tls_fails_is_ended() {
        let running = defaults(true);
        let mut client = running.client();
        // A record that nobody sealed, long before a silent peer would be pinged.
        let mut record = vec![0x17, 3, 3, 0, 32];
        record.extend([7; 32]);
        client.socket.write_all(&record).expect("sent");
        let error = client.read(&mut [0]).expect_err("an alert");
        assert_eq!(
            error.to_string(),
            duydas_net::tls::Failure::Alert.to_string()
        );
        rest(client.socket);
        // Others are served.
        running.client();
    }
}
