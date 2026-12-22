//! A client over a socket (ADR 0063), as an application's thread would run it.
//!
//! `cargo run -p duydas-net --example client -- https://example.com/` prints what a response begins
//! with.
//! `cargo run -p duydas-net --example client -- wss://example.com/ hello` sends a message over a
//! WebSocket and prints what comes, for five seconds. A server on this machine can be asked with
//! `http:` or `ws:`. With `https:` and `wss:`, its authority has to be one that the system trusts. If
//! the environment variable `DUYDAS_AUTHORITIES` names a file in PEM, only those in it count.

#![allow(clippy::print_stdout, reason = "it is there to print")]

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::Status;
use duydas_net::http::client::{self, Ask, Client};
use duydas_net::tls::{ClientConfig, Stream};
use duydas_net::websocket::{self, Offer};

type Failure = Box<dyn std::error::Error>;

const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// How long a server may take nothing of what is sent.
const WRITE_WITHIN: Duration = Duration::from_secs(30);

/// A connection to a server, with TLS or without.
struct Wire {
    socket: TcpStream,
    stream: Stream,
    /// What was written, as it goes to the server.
    out: Vec<u8>,
    /// The server sends nothing more.
    ended: bool,
    /// The connection failed: nothing more can be sent, and nobody said that this is the end.
    cut: bool,
}

impl Wire {
    /// Connects to the first of these addresses that answers, and shakes hands. An application
    /// would not wait for one before it tries the next (RFC 8305).
    fn open(
        host: &str,
        addresses: impl IntoIterator<Item = SocketAddr>,
        tls: Option<&Arc<ClientConfig>>,
    ) -> Result<Self, Failure> {
        let mut failure = Failure::from("the server has no address");
        let mut socket = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT_WITHIN) {
                Ok(connected) => {
                    socket = Some(connected);
                    break;
                }
                Err(error) => failure = error.into(),
            }
        }
        let socket = socket.ok_or(failure)?;
        socket.set_nodelay(true)?;
        socket.set_write_timeout(Some(WRITE_WITHIN))?;
        let mut out = Vec::new();
        let stream = match tls {
            None => Stream::plain(),
            Some(config) => {
                let (time, now) = (SystemTime::now(), Instant::now());
                Stream::client(config, host, time, now, CONNECT_WITHIN, &mut out)?
            }
        };
        let mut wire = Self {
            socket,
            stream,
            out,
            ended: false,
            cut: false,
        };
        while !wire.stream.is_open() {
            let until = wire.stream.deadline();
            if !wire.read(until)? {
                return Err("the server took too long to shake hands".into());
            }
            if wire.ended {
                return Err("the server closed the connection".into());
            }
        }
        Ok(wire)
    }

    /// Seals and sends this.
    fn send(&mut self, data: &[u8]) -> Result<(), Failure> {
        if !data.is_empty() {
            self.stream.send(data, &mut self.out)?;
        }
        self.flush();
        Ok(())
    }

    /// Sends what was written. If that fails, there may still be something to read, so it is the
    /// next [`read`](Self::read) that finds the end.
    fn flush(&mut self) {
        if !self.cut && self.socket.write_all(&self.out).is_err() {
            self.cut = true;
            let _ = self.socket.shutdown(Shutdown::Write);
        }
        self.out.clear();
    }

    /// Waits until something comes, but no longer than until then. Says whether something did.
    fn read(&mut self, until: Option<Instant>) -> Result<bool, Failure> {
        self.flush();
        let mut buffer = [0; 16 * 1024];
        let read = loop {
            if self.ended {
                return Ok(true);
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Ok(false);
            }
            // macOS refuses this once both directions have ended. Reading does not wait then.
            let _ = self.socket.set_read_timeout(left);
            match self.socket.read(&mut buffer) {
                Ok(read) => break read,
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut => {}
                    _ => {
                        self.cut = true;
                        break 0;
                    }
                },
            }
        };
        self.came(&buffer[..read])?;
        Ok(true)
    }

    /// Takes what is there already, without waiting for more.
    fn poll(&mut self) -> Result<(), Failure> {
        let mut buffer = [0; 16 * 1024];
        while !self.ended && self.stream.input().is_empty() {
            self.socket.set_nonblocking(true)?;
            let read = self.socket.read(&mut buffer);
            self.socket.set_nonblocking(false)?;
            let read = match read {
                Ok(read) => read,
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::WouldBlock => break,
                    _ => {
                        self.cut = true;
                        0
                    }
                },
            };
            self.came(&buffer[..read])?;
        }
        Ok(())
    }

    /// Opens what came. Nothing means the end.
    fn came(&mut self, data: &[u8]) -> Result<(), Failure> {
        self.stream.receive(data, &mut self.out);
        self.flush();
        self.ended = data.is_empty() || self.stream.has_ended();
        if let Some(failure) = self.stream.failure() {
            self.ended = true;
            // What came before still counts.
            if self.stream.input().is_empty() {
                return Err(failure.into());
            }
        }
        Ok(())
    }

    /// Whether the server itself said that this is the end, as far as anyone can tell.
    fn said_so(&self, secure: bool) -> bool {
        if secure {
            self.stream.has_ended()
        } else {
            !self.cut
        }
    }

    /// Says that nothing more is sent.
    fn close(mut self) {
        self.stream.close(&mut self.out);
        self.flush();
    }
}

/// `scheme://host:port/target`, as much of a URL as this example needs.
struct Address<'a> {
    secure: bool,
    websocket: bool,
    /// With the port, if there is one.
    host: &'a str,
    name: &'a str,
    port: u16,
    target: &'a str,
}

fn address(url: &str) -> Option<Address<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    let (secure, websocket) = match scheme {
        "http" => (false, false),
        "https" => (true, false),
        "ws" => (false, true),
        "wss" => (true, true),
        _ => return None,
    };
    let (host, target) = match rest.find('/') {
        Some(slash) => rest.split_at(slash),
        None => (rest, "/"),
    };
    let usual = if secure { 443 } else { 80 };
    // An IPv6 address has colons too, but it is in brackets.
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.ends_with(']') => (name, port.parse().ok()?),
        _ => (host, usual),
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    Some(Address {
        secure,
        websocket,
        host,
        name,
        port,
        target,
    })
}

/// Sends a request and gives the whole response. After [`client::Error::NoResponse`], a request that
/// does no harm if it is done twice can be sent on a new connection.
fn fetch(
    wire: &mut Wire,
    http: &mut Client,
    secure: bool,
    ask: &Ask<'_>,
    body: &[u8],
) -> Result<(Status, Vec<u8>), Failure> {
    // The server may have closed the connection since the last response, or sent something that
    // nobody asked for. Then this request does not even go out.
    wire.poll()?;
    let now = Instant::now();
    let unasked = http.receive(wire.stream.input(), now).is_err();
    if unasked || wire.ended || http.deadline().is_some_and(|until| until <= now) {
        let _ = http.end_of_input(false);
        return Err(client::Error::NoResponse.into());
    }
    let mut out = Vec::new();
    http.request(&mut out, now, ask, body)?;
    wire.send(&out)?;
    let mut status = Status(0);
    let mut whole = Vec::new();
    loop {
        let (used, event) = http.receive(wire.stream.input(), Instant::now())?;
        let mut done = false;
        let mut waits = false;
        match event {
            Some(client::Event::Response(response)) => status = response.status,
            Some(client::Event::Body(piece)) => whole.extend_from_slice(piece),
            Some(client::Event::End) => done = true,
            Some(client::Event::Switched(_)) => return Err("nothing was offered".into()),
            None => waits = true,
        }
        wire.stream.consume(used);
        if waits && wire.ended {
            // A response may end with the connection.
            done = http.end_of_input(wire.said_so(secure))?.is_some();
        } else if waits && !wire.read(http.deadline())? {
            http.time_out()?;
        }
        if done {
            return Ok((status, whole));
        }
    }
}

/// Turns a new connection into a WebSocket.
fn upgrade(
    wire: &mut Wire,
    ask: &Ask<'_>,
    limits: websocket::Limits,
) -> Result<websocket::Connection, Failure> {
    let offer = Offer::new()?;
    let mut http = Client::new(client::Limits::default());
    let mut out = Vec::new();
    offer.request(&mut http, &mut out, Instant::now(), ask)?;
    wire.send(&out)?;
    loop {
        let (used, event) = http.receive(wire.stream.input(), Instant::now())?;
        let (mut switched, mut waits) = (false, false);
        match event {
            Some(client::Event::Switched(response)) => {
                offer.check(&response)?;
                switched = true;
            }
            Some(client::Event::Response(response)) => {
                return Err(format!("the server answered {}", response.status.0).into());
            }
            Some(_) => {}
            None => waits = true,
        }
        wire.stream.consume(used);
        if switched {
            return Ok(websocket::Connection::client(limits, Instant::now()));
        }
        if waits && wire.ended {
            http.end_of_input(false)?;
        } else if waits && !wire.read(http.deadline())? {
            http.time_out()?;
        }
    }
}

/// The next thing that comes over a WebSocket. `None` when it is closed, or it is that time.
fn next(
    wire: &mut Wire,
    socket: &mut websocket::Connection,
    until: Option<Instant>,
) -> Result<Option<websocket::Event>, Failure> {
    loop {
        let mut out = Vec::new();
        let received = socket.receive(wire.stream.input(), Instant::now(), &mut out);
        let (used, event) = match received {
            Ok(received) => received,
            Err(error) => {
                wire.send(&out)?;
                return Err(error.into());
            }
        };
        wire.stream.consume(used);
        let sent = wire.send(&out);
        if event.is_some() || socket.closes() {
            return Ok(event);
        }
        sent?;
        if wire.ended {
            return Err("the connection ended without a close".into());
        }
        let deadline = socket.deadline();
        let first = [deadline, until].into_iter().flatten().min();
        if wire.read(first)? {
            continue;
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| deadline <= now) {
            let mut out = Vec::new();
            socket.time_out(&mut out, now);
            wire.send(&out)?;
        } else {
            return Ok(None);
        }
    }
}

fn trust() -> Result<Arc<ClientConfig>, Failure> {
    Ok(Arc::new(match std::env::var_os("DUYDAS_AUTHORITIES") {
        Some(file) => ClientConfig::new(&std::fs::read(file)?)?,
        None => ClientConfig::system()?,
    }))
}

fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args().skip(1);
    let url = arguments.next().ok_or("which address?")?;
    let address = address(&url).ok_or("an address begins with http, https, ws or wss")?;
    let config = if address.secure { Some(trust()?) } else { None };
    let addresses = (address.name, address.port).to_socket_addrs()?;
    let mut wire = Wire::open(address.name, addresses, config.as_ref())?;
    let ask = Ask {
        method: "GET",
        host: address.host,
        target: address.target,
        fields: &[],
    };
    if !address.websocket {
        let mut http = Client::new(client::Limits {
            body: 16 * 1024 * 1024,
            ..client::Limits::default()
        });
        let (status, body) = fetch(&mut wire, &mut http, address.secure, &ask, b"")?;
        println!("{}, {} bytes", status.0, body.len());
        println!("{}", String::from_utf8_lossy(&body[..body.len().min(500)]));
        wire.close();
        return Ok(());
    }
    let mut socket = upgrade(&mut wire, &ask, websocket::Limits::default())?;
    let mut out = Vec::new();
    for message in arguments {
        socket.send_text(&mut out, &message)?;
    }
    wire.send(&out)?;
    let until = Instant::now() + Duration::from_secs(5);
    while let Some(event) = next(&mut wire, &mut socket, Some(until))? {
        match event {
            websocket::Event::Text(text) => println!("{text}"),
            other => println!("{other:?}"),
        }
    }
    let mut out = Vec::new();
    socket.close(&mut out, websocket::Code::NORMAL, "", Instant::now());
    wire.send(&out)?;
    while !socket.closes() {
        next(&mut wire, &mut socket, None)?;
    }
    wire.close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::thread::{self, JoinHandle};

    use duydas_net::http::client::Error;
    use duydas_net::http::{Connection, Event, Limits};
    use duydas_net::tls::ServerConfig;
    use duydas_sys::crypto::issue::{Request, issue};

    use super::*;

    const ASK: Ask<'_> = Ask {
        method: "GET",
        host: "localhost",
        target: "/",
        fields: &[],
    };

    /// The client's and the server's part of TLS.
    type Secure = (Arc<ClientConfig>, Arc<ServerConfig>);

    fn secure() -> Secure {
        let own = issue(&Request::default(), None).expect("a certificate");
        let (certificate, key) = (own.certificate.as_bytes(), own.key.as_bytes());
        let client = ClientConfig::new(certificate).expect("an authority");
        let server = ServerConfig::new(certificate, key).expect("an identity");
        (Arc::new(client), Arc::new(server))
    }

    /// A server for one connection, which a thread runs as `serve` says.
    fn server(
        tls: Option<&Secure>,
        serve: impl FnOnce(&mut Wire) -> Result<(), Failure> + Send + 'static,
    ) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let config = tls.map(|(_, server)| Arc::clone(server));
        let thread = thread::spawn(move || {
            let (socket, _) = listener.accept().expect("a client");
            let stream = match config {
                None => Stream::plain(),
                Some(config) => {
                    Stream::server(&config, Instant::now(), CONNECT_WITHIN).expect("a session")
                }
            };
            let mut wire = Wire {
                socket,
                stream,
                out: Vec::new(),
                ended: false,
                cut: false,
            };
            while !wire.stream.is_open() {
                wire.read(None).expect("a handshake");
                assert!(!wire.ended);
            }
            serve(&mut wire).expect("a server");
        });
        (port, thread)
    }

    /// Takes a request, and gives its path and its body.
    fn take(wire: &mut Wire, http: &mut Connection) -> Result<(String, Vec<u8>), Failure> {
        let mut path = String::new();
        let mut body = Vec::new();
        loop {
            let (used, event) = http.receive(wire.stream.input(), Instant::now())?;
            let (mut done, mut waits) = (false, false);
            match event {
                Some(Event::Request(request)) => request.path.clone_into(&mut path),
                Some(Event::Body(piece)) => body.extend_from_slice(piece),
                Some(Event::End) => done = true,
                None => waits = true,
            }
            wire.stream.consume(used);
            if done {
                return Ok((path, body));
            }
            if waits {
                wire.read(None)?;
            }
        }
    }

    /// Takes a request for a WebSocket, and gives the answer.
    fn switch(wire: &mut Wire) -> Result<Vec<u8>, Failure> {
        let mut http = Connection::new(Limits::default());
        loop {
            let (used, event) = http.receive(wire.stream.input(), Instant::now())?;
            let accept = match event {
                Some(Event::Request(request)) => Some(websocket::accept(&request)?),
                _ => None,
            };
            wire.stream.consume(used);
            if let Some(accept) = accept {
                let mut out = Vec::new();
                accept.switch(&mut http, &mut out)?;
                return Ok(out);
            }
            wire.read(None)?;
        }
    }

    fn until_it_leaves(wire: &mut Wire) {
        while !wire.ended && wire.read(None).is_ok() {}
    }

    /// Runs this without TLS and with it.
    fn both(run: impl Fn(Option<&Secure>)) {
        run(None);
        run(Some(&secure()));
    }

    fn open(port: u16, tls: Option<&Secure>) -> Wire {
        let config = tls.map(|(client, _)| client);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        Wire::open("localhost", [address], config).expect("a connection")
    }

    #[test]
    fn requests_share_a_connection() {
        both(|tls| {
            let (port, thread) = server(tls, |wire| {
                let mut http = Connection::new(Limits::default());
                for _ in 0..3 {
                    let (path, body) = take(wire, &mut http)?;
                    let answer = [path.as_bytes(), &body].concat();
                    let mut out = Vec::new();
                    http.respond(&mut out, SystemTime::now(), Status::OK, &[], &answer)?;
                    wire.send(&out)?;
                }
                Ok(())
            });
            let mut wire = open(port, tls);
            let mut http = Client::new(client::Limits::default());
            for length in [0, 5, 300_000] {
                let body = vec![b'x'; length];
                let ask = Ask {
                    method: "POST",
                    target: "/echo",
                    ..ASK
                };
                let answer = fetch(&mut wire, &mut http, tls.is_some(), &ask, &body);
                let (status, answer) = answer.expect("a response");
                assert_eq!(status, Status::OK);
                assert!(answer == [&b"/echo"[..], &body].concat(), "{length}");
            }
            assert!(http.is_idle());
            thread.join().expect("the server");
        });
    }

    /// What ends with the connection is whole only if the server says so, where it can.
    #[test]
    fn a_response_that_was_cut_is_not_whole() {
        for (tls, says, whole) in [
            (None, false, true),
            (Some(secure()), true, true),
            (Some(secure()), false, false),
        ] {
            let (port, thread) = server(tls.as_ref(), move |wire| {
                take(wire, &mut Connection::new(Limits::default()))?;
                wire.send(b"HTTP/1.1 200 OK\r\n\r\nall of it")?;
                if says {
                    wire.stream.close(&mut wire.out);
                    wire.flush();
                }
                Ok(())
            });
            let mut wire = open(port, tls.as_ref());
            let mut http = Client::new(client::Limits::default());
            let answer = fetch(&mut wire, &mut http, tls.is_some(), &ASK, b"");
            thread.join().expect("the server");
            if whole {
                let (_, body) = answer.expect("a response");
                assert_eq!(body, b"all of it");
            } else {
                let error = answer.expect_err("an error");
                assert_eq!(error.downcast_ref(), Some(&Error::CutOff));
            }
        }
    }

    const ONE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none";

    /// Fetches twice over one connection. The first time has to work.
    fn twice(tls: Option<&Secure>, port: u16, pause: Duration, body: &[u8]) -> Failure {
        let mut wire = open(port, tls);
        let mut http = Client::new(client::Limits::default());
        let first = fetch(&mut wire, &mut http, tls.is_some(), &ASK, b"");
        assert_eq!(first.expect("a response").1, b"one");
        thread::sleep(pause);
        let second = fetch(&mut wire, &mut http, tls.is_some(), &ASK, body);
        assert!(!http.is_idle());
        second.expect_err("an error")
    }

    /// Whether it comes with the first response or later, it must not become the second.
    #[test]
    fn what_nobody_asked_for_is_no_answer() {
        for together in [true, false] {
            both(|tls| {
                let (port, thread) = server(tls, move |wire| {
                    take(wire, &mut Connection::new(Limits::default()))?;
                    if together {
                        wire.send(&ONE.repeat(2))?;
                    } else {
                        wire.send(ONE)?;
                        thread::sleep(Duration::from_millis(50));
                        wire.send(ONE)?;
                    }
                    until_it_leaves(wire);
                    Ok(())
                });
                let error = twice(tls, port, Duration::from_millis(300), b"");
                assert_eq!(error.downcast_ref(), Some(&Error::NoResponse));
                thread.join().expect("the server");
            });
        }
    }

    #[test]
    fn a_closed_connection_gives_no_response() {
        for body in [&b""[..], &[0; 1_000_000]] {
            both(|tls| {
                let (port, thread) = server(tls, |wire| {
                    take(wire, &mut Connection::new(Limits::default()))?;
                    wire.send(ONE)?;
                    wire.stream.close(&mut wire.out);
                    wire.flush();
                    Ok(())
                });
                let error = twice(tls, port, Duration::from_millis(200), body);
                assert_eq!(error.downcast_ref(), Some(&Error::NoResponse));
                thread.join().expect("the server");
            });
        }
    }

    /// The server leaves while the request is on its way, with it read or not.
    #[test]
    fn a_reset_gives_no_response() {
        for reads in [true, false] {
            for length in [0, 5_000_000] {
                both(|tls| {
                    let (port, thread) = server(tls, move |wire| {
                        // It may have come with the end of the handshake.
                        if !wire.stream.input().is_empty() {
                        } else if reads {
                            wire.read(None)?;
                        } else {
                            wire.socket.peek(&mut [0])?;
                        }
                        Ok(())
                    });
                    let mut wire = open(port, tls);
                    let mut http = Client::new(client::Limits::default());
                    let body = vec![0; length];
                    let answer = fetch(&mut wire, &mut http, tls.is_some(), &ASK, &body);
                    let error = answer.expect_err("an error");
                    assert_eq!(error.downcast_ref(), Some(&Error::NoResponse), "{error}");
                    thread.join().expect("the server");
                });
            }
        }
    }

    /// Without TLS, an end that is none of the server's making can still be told from a reset.
    #[test]
    fn a_reset_makes_no_response_whole() {
        let (port, thread) = server(None, |wire| {
            wire.socket.peek(&mut [0])?;
            wire.send(b"HTTP/1.1 200 OK\r\n\r\nsome of it")?;
            thread::sleep(Duration::from_millis(200));
            // Closing with the request unread resets the connection.
            Ok(())
        });
        let mut wire = open(port, None);
        let mut http = Client::new(client::Limits::default());
        let answer = fetch(&mut wire, &mut http, false, &ASK, &[0; 1000]);
        let error = answer.expect_err("an error");
        assert_eq!(error.downcast_ref(), Some(&Error::CutOff), "{error}");
        thread.join().expect("the server");
    }

    /// Hints before the switch, and the switch itself in pieces.
    #[test]
    fn a_websocket_may_begin_slowly() {
        let hints = format!("HTTP/1.1 103 \r\nLink: </{}>\r\n\r\n", "a".repeat(200));
        let (port, thread) = server(None, move |wire| {
            let all = [hints.as_bytes(), &switch(wire)?].concat();
            let (first, rest) = all.split_at(hints.len() + 20);
            wire.send(first)?;
            for piece in rest.chunks(5) {
                thread::sleep(Duration::from_millis(5));
                wire.send(piece)?;
            }
            until_it_leaves(wire);
            Ok(())
        });
        let mut wire = open(port, None);
        let socket = upgrade(&mut wire, &ASK, websocket::Limits::default());
        assert!(socket.expect("a WebSocket").is_open());
        drop(wire);
        thread.join().expect("the server");
    }

    /// The server is gone before its pings can be answered. What it said still arrives.
    #[test]
    fn messages_before_the_end_arrive() {
        let (port, thread) = server(None, |wire| {
            let mut out = switch(wire)?;
            for text in ["one", "two"] {
                out.extend_from_slice(b"\x89\x00");
                websocket::text(&mut out, text);
            }
            out.extend_from_slice(b"\x88\x05\x03\xE9bye");
            wire.send(&out)
        });
        let mut wire = open(port, None);
        let limits = websocket::Limits::default();
        let mut socket = upgrade(&mut wire, &ASK, limits).expect("a WebSocket");
        while wire.stream.input().len() < 21 {
            wire.read(None).expect("messages");
        }
        thread.join().expect("the server");
        let mut came = Vec::new();
        while !socket.closes() {
            let event = next(&mut wire, &mut socket, None).expect("an event");
            came.push(event.expect("an event"));
            thread::sleep(Duration::from_millis(50));
        }
        let expected = [
            websocket::Event::Text("one".to_owned()),
            websocket::Event::Text("two".to_owned()),
            websocket::Event::Close {
                code: Some(websocket::Code::GOING_AWAY),
                reason: "bye".to_owned(),
            },
        ];
        assert_eq!(came, expected);
    }

    #[test]
    fn a_silent_server_is_given_up() {
        both(|tls| {
            let (port, thread) = server(tls, |wire| {
                take(wire, &mut Connection::new(Limits::default()))?;
                until_it_leaves(wire);
                Ok(())
            });
            let mut wire = open(port, tls);
            let mut http = Client::new(client::Limits {
                answer_within: Duration::from_millis(100),
                ..client::Limits::default()
            });
            let started = Instant::now();
            let answer = fetch(&mut wire, &mut http, tls.is_some(), &ASK, b"");
            let error = answer.expect_err("an error");
            assert_eq!(error.downcast_ref(), Some(&Error::TooSlow));
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(100) && took < Duration::from_secs(5));
            drop(wire);
            thread.join().expect("the server");
        });
    }

    #[test]
    fn a_websocket_echoes() {
        both(|tls| {
            let (port, thread) = server(tls, |wire| {
                let mut out = switch(wire)?;
                // It comes together with the answer.
                websocket::text(&mut out, "first");
                wire.send(&out)?;
                let limits = websocket::Limits {
                    message: 400_000,
                    ..websocket::Limits::default()
                };
                let mut socket = websocket::Connection::new(limits, Instant::now());
                while let Some(event) = next(wire, &mut socket, None)? {
                    let mut out = Vec::new();
                    match event {
                        websocket::Event::Text(text) => socket.send_text(&mut out, &text)?,
                        websocket::Event::Binary(bytes) => socket.send_binary(&mut out, &bytes)?,
                        websocket::Event::Close { .. } => {}
                    }
                    wire.send(&out)?;
                }
                Ok(())
            });
            let mut wire = open(port, tls);
            // The client pings while the server says nothing.
            let limits = websocket::Limits {
                message: 400_000,
                ping_after: Duration::from_millis(50),
                ..websocket::Limits::default()
            };
            let mut socket = upgrade(&mut wire, &ASK, limits).expect("a WebSocket");
            let event = next(&mut wire, &mut socket, None).expect("a message");
            assert_eq!(event, Some(websocket::Event::Text("first".to_owned())));
            let until = Some(Instant::now() + Duration::from_millis(300));
            let event = next(&mut wire, &mut socket, until).expect("nothing");
            assert!(event.is_none() && socket.is_open());
            let messages = [
                websocket::Event::Text("Duyda\u{15F}".to_owned()),
                websocket::Event::Binary(vec![7; 300_000]),
            ];
            for message in messages {
                let mut out = Vec::new();
                match &message {
                    websocket::Event::Text(text) => socket.send_text(&mut out, text),
                    websocket::Event::Binary(bytes) => socket.send_binary(&mut out, bytes),
                    websocket::Event::Close { .. } => Ok(()),
                }
                .expect("an open WebSocket");
                wire.send(&out).expect("a server");
                let event = next(&mut wire, &mut socket, None).expect("a message");
                assert!(event.as_ref() == Some(&message), "{event:?}");
            }
            let mut out = Vec::new();
            let code = websocket::Code::NORMAL;
            socket.close(&mut out, code, "", Instant::now());
            wire.send(&out).expect("a server");
            let event = next(&mut wire, &mut socket, None).expect("a close");
            let end = websocket::Event::Close {
                code: Some(code),
                reason: String::new(),
            };
            assert_eq!(event, Some(end));
            assert!(socket.closes());
            thread.join().expect("the server");
        });
    }

    #[test]
    fn addresses_are_read() {
        let read = |url| {
            let address = address(url)?;
            Some((address.host, address.name, address.port, address.target))
        };
        for (url, expected) in [
            ("https://a.b", ("a.b", "a.b", 443, "/")),
            ("http://a.b/c?d", ("a.b", "a.b", 80, "/c?d")),
            ("ws://a.b:9001/", ("a.b:9001", "a.b", 9001, "/")),
            ("wss://[::1]/c:d", ("[::1]", "::1", 443, "/c:d")),
            ("wss://[::1]:8443", ("[::1]:8443", "::1", 8443, "/")),
        ] {
            assert_eq!(read(url), Some(expected));
        }
        for wrong in ["a.b", "ftp://a.b", "http://a:b"] {
            assert_eq!(read(wrong), None);
        }
    }
}
