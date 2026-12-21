//! HTTP/1.1 over the server's event loop (ADR 0059).
//!
//! `cargo run --release -p duydas-net --example http` times requests to itself.
//! `cargo run --release -p duydas-net --example http -- 8080` serves at that port of this
//! machine, for other programs to try: `/` greets, `/echo` gives a request's body back, and
//! `/stream/N` gives N bytes whose number is not told before.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::hint::black_box;
use std::io::{Read, Write};
use std::mem;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::{Connection, Event, Limits, Misuse, Status};
use duydas_net::server::{self, Connections, Link, Server, Service};

type Failure = Box<dyn std::error::Error>;

const PIECE: usize = 16 * 1024;
const BYTES: &str = "application/octet-stream";

struct Site {
    limits: Limits,
}

struct Peer {
    http: Connection,
    answer: Answer,
    /// So much of a stream is still to be written.
    stream: Option<u64>,
    /// What was written, and how much of it the link took.
    out: Vec<u8>,
    taken: usize,
}

/// What is done at the request's end.
#[derive(Default)]
enum Answer {
    /// It was answered at once.
    #[default]
    Missing,
    Greet,
    Echo(Vec<u8>),
    Stream(u64),
}

impl Peer {
    fn new(limits: Limits) -> Self {
        Self {
            http: Connection::new(limits),
            answer: Answer::Missing,
            stream: None,
            out: Vec::new(),
            taken: 0,
        }
    }

    /// Reads requests and answers them, each once the link took the answer before. Otherwise a
    /// peer that asks but does not read would have its answers pile up. Says what was used.
    fn read(&mut self, link: &mut Link<'_>, input: &[u8]) -> Result<usize, Misuse> {
        let mut used = 0;
        while self.write(link)? {
            match self.http.receive(&input[used..], link.now()) {
                Ok((more, event)) => {
                    used += more;
                    let Some(event) = event else { break };
                    self.handle(event)?;
                }
                Err(error) => {
                    let date = SystemTime::now();
                    self.http.refuse(&mut self.out, date, error.status());
                }
            }
        }
        self.settle(link);
        Ok(used)
    }

    fn handle(&mut self, event: Event<'_>) -> Result<(), Misuse> {
        match event {
            Event::Request(request) => {
                self.answer = match request.path {
                    "/" => Answer::Greet,
                    "/echo" => Answer::Echo(Vec::new()),
                    path => match path.strip_prefix("/stream/").map(str::parse) {
                        Some(Ok(length)) => Answer::Stream(length),
                        _ => Answer::Missing,
                    },
                };
                if matches!(self.answer, Answer::Missing) {
                    self.respond(Status::NOT_FOUND, "text/plain", b"")
                } else {
                    self.http.proceed(&mut self.out);
                    Ok(())
                }
            }
            Event::Body(piece) => {
                if let Answer::Echo(body) = &mut self.answer {
                    body.extend_from_slice(piece);
                }
                Ok(())
            }
            Event::End => match mem::take(&mut self.answer) {
                Answer::Missing => Ok(()),
                Answer::Greet => self.respond(Status::OK, "text/plain", b"Merhaba!\n"),
                Answer::Echo(body) => self.respond(Status::OK, BYTES, &body),
                Answer::Stream(length) => {
                    self.stream = Some(length);
                    let fields = [("Content-Type", BYTES)];
                    let date = SystemTime::now();
                    self.http
                        .begin(&mut self.out, date, Status::OK, &fields, None)
                }
            },
        }
    }

    fn respond(&mut self, status: Status, kind: &str, body: &[u8]) -> Result<(), Misuse> {
        let fields = [("Content-Type", kind)];
        self.http
            .respond(&mut self.out, SystemTime::now(), status, &fields, body)
    }

    /// Hands the link what was written, and goes on with a stream, as far as there is room. Says
    /// whether that was all.
    fn write(&mut self, link: &mut Link<'_>) -> Result<bool, Misuse> {
        loop {
            while self.taken < self.out.len() {
                // In pieces, as an answer may be longer than all that the link takes.
                let end = self.out.len().min(self.taken + PIECE);
                if link.send(&self.out[self.taken..end]).is_err() {
                    return Ok(false);
                }
                self.taken = end;
            }
            self.out.clear();
            self.taken = 0;
            match &mut self.stream {
                None => {
                    self.out.shrink_to(PIECE);
                    return Ok(true);
                }
                Some(left @ 1..) if self.http.wants_body() => {
                    let piece = [b'x'; PIECE];
                    let length = usize::try_from(*left).map_or(PIECE, |left| left.min(PIECE));
                    self.http.body(&mut self.out, &piece[..length])?;
                    *left -= length as u64;
                }
                Some(_) => {
                    self.stream = None;
                    self.http.finish(&mut self.out)?;
                }
            }
        }
    }

    /// What follows from how far the connection is.
    fn settle(&mut self, link: &mut Link<'_>) {
        if self.taken < self.out.len() {
            // The server itself gives up a peer that takes nothing.
            link.pause();
            link.set_timer(None);
            return;
        }
        if self.http.closes() {
            link.close();
        } else if self.http.waits() {
            link.pause();
        } else {
            link.resume();
        }
        link.set_timer(self.http.deadline(link.now()));
    }

    fn write_and_settle(&mut self, link: &mut Link<'_>) {
        match self.write(link) {
            Ok(_) => self.settle(link),
            Err(_) => link.abort(),
        }
    }
}

impl Service for Site {
    type Connection = Peer;
    type Message = ();

    fn connected(&mut self, link: &mut Link<'_>, _peer: SocketAddr) -> Option<Peer> {
        let mut peer = Peer::new(self.limits.clone());
        peer.settle(link);
        Some(peer)
    }

    fn input(&mut self, peer: &mut Peer, link: &mut Link<'_>, input: &[u8]) -> usize {
        peer.read(link, input).unwrap_or_else(|_| {
            link.abort();
            0
        })
    }

    fn ended(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        peer.http.end_of_input();
        peer.settle(link);
    }

    fn timer(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        peer.http.time_out(&mut peer.out, SystemTime::now());
        peer.write_and_settle(link);
    }

    fn room(&mut self, peer: &mut Peer, link: &mut Link<'_>) {
        peer.write_and_settle(link);
    }

    fn message(&mut self, _connections: &mut Connections<'_, Peer>, (): ()) {}
}

fn serve(
    port: u16,
    limits: Limits,
    options: server::Options,
) -> std::io::Result<(Server<Site>, SocketAddr)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let site = Site { limits };
    let server = Server::new(vec![listener], site, options)?;
    Ok((server, address))
}

fn main() -> Result<(), Failure> {
    if let Some(port) = std::env::args().nth(1) {
        let (server, address) =
            serve(port.parse()?, Limits::default(), server::Options::default())?;
        println!("http://{address}");
        server.run()?;
        return Ok(());
    }

    parse()?;
    let (server, address) = serve(0, Limits::default(), server::Options::default())?;
    let handle = server.handle();
    let running = thread::spawn(move || server.run().map(drop));
    one_by_one(address)?;
    all_at_once(address)?;
    handle.stop();
    running.join().map_err(|_| "the server failed")??;
    Ok(())
}

/// Like what a browser sends.
const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost:8080\r\n\
    User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
    Chrome/143.0.0.0 Safari/537.36\r\n\
    Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8\
    \r\nAccept-Encoding: gzip, deflate, br, zstd\r\nAccept-Language: tr-TR,tr;q=0.9,en;q=0.8\r\n\
    Sec-Fetch-Dest: document\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Site: none\r\n\
    Cookie: session=0123456789abcdef0123456789abcdef\r\nConnection: keep-alive\r\n\r\n";

/// Without sockets.
fn parse() -> Result<(), Failure> {
    const TIMES: u32 = 200_000;
    let mut http = Connection::new(Limits::default());
    let mut out = Vec::new();
    let now = Instant::now();
    let date = SystemTime::now();
    let start = Instant::now();
    for _ in 0..TIMES {
        let (used, _) = http.receive(black_box(REQUEST), now)?;
        http.receive(&REQUEST[used..], now)?;
        out.clear();
        http.respond(&mut out, date, Status::OK, &[], b"Merhaba!\n")?;
        black_box(&out);
    }
    let each = start.elapsed() / TIMES;
    println!(
        "a request of {} bytes and its answer: {each:?}",
        REQUEST.len()
    );
    Ok(())
}

/// Sends a request, and reads the answer, which is as long as the first was.
fn ask(socket: &mut TcpStream, answer: &mut [u8]) -> std::io::Result<()> {
    socket.write_all(REQUEST)?;
    socket.read_exact(answer)
}

fn connect(address: SocketAddr) -> std::io::Result<(TcpStream, Vec<u8>)> {
    let mut socket = TcpStream::connect(address)?;
    socket.set_nodelay(true)?;
    socket.write_all(REQUEST)?;
    let mut answer = vec![0; 4096];
    let length = socket.read(&mut answer)?;
    answer.truncate(length);
    Ok((socket, answer))
}

fn one_by_one(address: SocketAddr) -> Result<(), Failure> {
    let (mut socket, mut answer) = connect(address)?;
    let mut times = Vec::with_capacity(20_000);
    for _ in 0..20_000 {
        let start = Instant::now();
        ask(&mut socket, &mut answer)?;
        times.push(start.elapsed());
    }
    times.sort_unstable();
    println!(
        "one after the other: p50 {:?}, p99 {:?}",
        times[times.len() / 2],
        times[times.len() * 99 / 100]
    );
    Ok(())
}

fn all_at_once(address: SocketAddr) -> Result<(), Failure> {
    const PEERS: usize = 64;
    const TIME: Duration = Duration::from_secs(3);
    let stop = AtomicBool::new(false);
    let answers = thread::scope(|scope| {
        let peers: Vec<_> = (0..PEERS)
            .map(|_| {
                scope.spawn(|| -> std::io::Result<u32> {
                    let (mut socket, mut answer) = connect(address)?;
                    let mut count = 0;
                    while !stop.load(Ordering::Relaxed) {
                        ask(&mut socket, &mut answer)?;
                        count += 1;
                    }
                    Ok(count)
                })
            })
            .collect();
        thread::sleep(TIME);
        stop.store(true, Ordering::Relaxed);
        peers
            .into_iter()
            .map(|peer| {
                peer.join()
                    .map_err(|_| "a peer failed")?
                    .map_err(Failure::from)
            })
            .sum::<Result<u32, Failure>>()
    })?;
    println!(
        "from {PEERS} connections: {:.0} requests a second",
        f64::from(answers) / TIME.as_secs_f64()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    /// Longer than anything here takes, even on a busy machine.
    const LONG: Duration = Duration::from_secs(20);

    fn start(limits: Limits) -> TcpStream {
        start_with(limits, server::Options::default())
    }

    fn start_with(limits: Limits, options: server::Options) -> TcpStream {
        let (server, address) = serve(0, limits, options).expect("a server");
        thread::spawn(move || server.run().expect("it runs"));
        let socket = TcpStream::connect(address).expect("a connection");
        socket.set_read_timeout(Some(LONG)).expect("a timeout");
        socket.set_write_timeout(Some(LONG)).expect("a timeout");
        socket
    }

    fn rest(mut socket: TcpStream) -> String {
        let mut rest = String::new();
        socket.read_to_string(&mut rest).expect("the end");
        rest
    }

    #[test]
    fn requests_are_answered_in_order() {
        let mut socket = start(Limits::default());
        let asked = "GET / HTTP/1.1\r\nHost: a\r\n\r\n\
                     GET /none HTTP/1.1\r\nHost: a\r\n\r\n\
                     GET /stream/3000000 HTTP/1.1\r\nHost: a\r\n\r\n\
                     POST /echo HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\nhello\
                     GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n";
        socket.write_all(asked.as_bytes()).expect("asked");
        let answers = rest(socket);
        let mut answers = answers.split("HTTP/1.1 ").skip(1);
        let mut next = || answers.next().expect("an answer");
        assert!(next().starts_with("200 OK"));
        assert!(next().starts_with("404 Not Found"));
        let stream = next();
        assert_eq!(stream.matches('x').count(), 3_000_000);
        assert!(stream.ends_with("\r\n0\r\n\r\n"));
        assert!(next().ends_with("\r\n\r\nhello"));
        assert!(next().ends_with("Connection: close\r\n\r\nMerhaba!\n"));
        assert_eq!(answers.next(), None);
    }

    #[test]
    fn a_peer_that_does_not_read_gets_every_answer_later() {
        const GREETINGS: usize = 50_000;
        let mut socket = start(Limits::default());
        let mut asking = socket.try_clone().expect("the same socket");
        let asks = thread::spawn(move || {
            let mut asked = b"GET /stream/6000000 HTTP/1.1\r\nHost: a\r\n\r\n\
                POST /echo HTTP/1.1\r\nHost: a\r\nContent-Length: 1048576\r\n\r\n"
                .to_vec();
            asked.resize(asked.len() + 1_048_576, b'z');
            for _ in 0..GREETINGS {
                asked.extend_from_slice(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n");
            }
            asked.extend_from_slice(b"GET /last HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
            asking.write_all(&asked).expect("asked");
        });
        // The answers come to more than may wait, and more than the system takes.
        thread::sleep(Duration::from_millis(300));
        let mut answers = Vec::new();
        socket.read_to_end(&mut answers).expect("the end");
        asks.join().expect("asked");
        let count = |byte| answers.iter().filter(|b| **b == byte).count();
        assert_eq!(count(b'z'), 1_048_576);
        // One more in each "text/plain", and in the stream's and the echo's type none.
        assert_eq!(count(b'x'), 6_000_000 + GREETINGS + 1);
        assert_eq!(count(b'!'), GREETINGS);
        assert!(answers.ends_with(b"Content-Length: 0\r\nConnection: close\r\n\r\n"));
    }

    #[test]
    fn an_answer_longer_than_what_may_wait_arrives_before_the_end() {
        let mut socket = start_with(
            Limits::default(),
            server::Options {
                unsent: 64 * 1024,
                ..server::Options::default()
            },
        );
        let head = "POST /echo HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\
                    Content-Length: 1000000\r\n\r\n";
        socket.write_all(head.as_bytes()).expect("asked");
        socket.write_all(&[b'z'; 1_000_000]).expect("sent");
        assert_eq!(rest(socket).matches('z').count(), 1_000_000);
    }

    #[test]
    fn a_head_does_not_make_the_body() {
        let mut socket = start(Limits::default());
        let head = format!("HEAD /stream/{} HTTP/1.1\r\nHost: a\r\n\r\n", u64::MAX);
        socket.write_all(head.as_bytes()).expect("asked");
        // On the same thread as all others.
        let address = socket.peer_addr().expect("an address");
        let mut other = TcpStream::connect(address).expect("a connection");
        other.set_read_timeout(Some(LONG)).expect("a timeout");
        let get = b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n";
        other.write_all(get).expect("asked");
        assert!(rest(other).ends_with("Merhaba!\n"));
        socket.write_all(get).expect("asked");
        let answers = rest(socket);
        assert_eq!(answers.matches("HTTP/1.1 200 OK").count(), 2);
        assert!(!answers.contains("xx"));
    }

    #[test]
    fn a_body_is_sent_when_it_is_wanted() {
        let mut socket = start(Limits::default());
        let head = "POST /echo HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\
                    Content-Length: 1000000\r\nExpect: 100-continue\r\n\r\n";
        socket.write_all(head.as_bytes()).expect("asked");
        let mut go_on = [0; 25];
        socket.read_exact(&mut go_on).expect("an answer");
        assert_eq!(&go_on, b"HTTP/1.1 100 Continue\r\n\r\n");
        socket.write_all(&[b'z'; 1_000_000]).expect("sent");
        let answer = rest(socket);
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"));
        assert_eq!(answer.matches('z').count(), 1_000_000);
    }

    #[test]
    fn a_refusal_reaches_a_peer_that_goes_on_sending() {
        let mut socket = start(Limits::default());
        let head = "POST /echo HTTP/1.1\r\nHost: a\r\nContent-Length: 3000000\r\n\r\n";
        socket.write_all(head.as_bytes()).expect("asked");
        socket.write_all(&[b'y'; 3_000_000]).expect("sent");
        let answer = rest(socket);
        assert!(answer.starts_with("HTTP/1.1 413 Content Too Large\r\n"));
        assert!(answer.ends_with("\r\n\r\n"));
    }

    #[test]
    fn a_peer_that_ends_its_input_is_answered() {
        let mut socket = start(Limits::default());
        socket
            .write_all(b"GET /stream/3000000 HTTP/1.1\r\nHost: a\r\n\r\n")
            .expect("asked");
        socket.shutdown(Shutdown::Write).expect("shut down");
        let answer = rest(socket);
        assert_eq!(answer.matches('x').count(), 3_000_000);
        assert!(answer.ends_with("\r\n0\r\n\r\n"));
    }

    #[test]
    fn a_silent_peer_is_given_up_wherever_its_answers_had_to_wait() {
        let limits = Limits {
            idle: Duration::from_millis(300),
            ..Limits::default()
        };
        // Room for hardly more than one answer.
        let options = server::Options {
            unsent: 250,
            ..server::Options::default()
        };
        let first = start_with(limits, options);
        let address = first.peer_addr().expect("an address");
        let peers: Vec<_> = (1..=8)
            .map(|count| {
                let mut socket = TcpStream::connect(address).expect("a connection");
                socket.set_read_timeout(Some(LONG)).expect("a timeout");
                let asked = "GET /none HTTP/1.1\r\nHost: a\r\n\r\n".repeat(count);
                socket.write_all(asked.as_bytes()).expect("asked");
                (count, socket)
            })
            .collect();
        for (count, socket) in peers {
            assert_eq!(rest(socket).matches("HTTP/1.1 404").count(), count);
        }
    }

    #[test]
    fn a_slow_request_is_given_up() {
        // The server's time begins with the connection, which may be a while before it is seen here.
        let begun = Instant::now();
        let mut socket = start(Limits {
            head_within: Duration::from_secs(2),
            ..Limits::default()
        });
        // It sends something all the while.
        for _ in 0..20 {
            socket.write_all(b"G").expect("sent");
            thread::sleep(Duration::from_millis(50));
        }
        assert!(rest(socket).starts_with("HTTP/1.1 408 Request Timeout\r\n"));
        assert!(begun.elapsed() >= Duration::from_millis(1900));
    }
}
