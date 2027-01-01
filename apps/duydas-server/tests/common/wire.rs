//! A server that runs, and clients that wait for what they read.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::client::{self, Ask, Client};
use duydas_net::server::Handle;
use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_net::websocket::{self, Code, Limits, Offer};
use duydas_postgres::{Config, Options, Pool};
use duydas_proto::Message;
use duydas_proto::v1::{ClientFrame, ClientFrameKind, ServerFrame, ServerFrameKind};
use duydas_server::password::Passwords;
use duydas_server::serve::{Database, News, Notice, Rules, server};
use duydas_server::store::{self, LogId};
use duydas_server::voice::{Addresses, Calls, Sockets};

use super::PATIENCE;

/// A server that runs until the test is over.
pub(crate) struct Running {
    pub(crate) address: SocketAddr,
    pub(crate) handle: Handle<News>,
    /// The name of its logs.
    pub(crate) log: LogId,
    /// Whether the operator was told that the database has too much to do.
    pub(crate) is_busy: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Running {
    pub(crate) fn new(config: &Config, tls: Option<Arc<ServerConfig>>) -> Self {
        Self::with(config, tls, Rules::default())
    }

    pub(crate) fn with(config: &Config, tls: Option<Arc<ServerConfig>>, rules: Rules) -> Self {
        let log = store::log_id(&mut super::open(config)).expect("a name");
        Self::with_log(config, log, tls, rules)
    }

    /// Does not ask the database for the name of its logs.
    pub(crate) fn with_log(
        config: &Config,
        log: LogId,
        tls: Option<Arc<ServerConfig>>,
        rules: Rules,
    ) -> Self {
        Self::with_calls(config, log, tls, rules, None)
    }

    /// The same, with voice at a free port of this machine.
    pub(crate) fn with_voice(
        config: &Config,
        tls: Option<Arc<ServerConfig>>,
        rules: Rules,
    ) -> Self {
        Self::with_voice_at(config, tls, rules, None)
    }

    /// The same, but the clients are told that voice is at this address.
    pub(crate) fn with_voice_at(
        config: &Config,
        tls: Option<Arc<ServerConfig>>,
        rules: Rules,
        told: Option<SocketAddr>,
    ) -> Self {
        let log = store::log_id(&mut super::open(config)).expect("a name");
        let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let address = free.local_addr().expect("an address");
        let addresses = Addresses {
            public: vec![told.unwrap_or(address)],
            local: Some(vec![address]),
        };
        // Right before it is taken again, so that nobody else gets it.
        drop(free);
        let calls = Calls {
            sockets: Sockets::open(&addresses).expect("a socket"),
            most_in_call: 25,
            most: 100,
        };
        Self::with_calls(config, log, tls, rules, Some(calls))
    }

    fn with_calls(
        config: &Config,
        log: LogId,
        tls: Option<Arc<ServerConfig>>,
        rules: Rules,
        calls: Option<Calls>,
    ) -> Self {
        let options = Options {
            connections: 6,
            ..Options::default()
        };
        let pool = Pool::new(config.clone(), options, |_| {}).expect("a pool");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let address = listener.local_addr().expect("an address");
        let is_busy = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&is_busy);
        let server = server(
            vec![listener],
            Database { pool, log },
            Passwords::new(1, 4).expect("threads"),
            tls,
            rules,
            calls,
            move |notice| {
                if matches!(notice, Notice::BusyDatabase) {
                    busy.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect("a server");
        let handle = server.handle();
        let thread = thread::spawn(move || drop(server.run().expect("it runs")));
        Self {
            address,
            handle,
            log,
            is_busy,
            thread: Some(thread),
        }
    }

    pub(crate) fn tell(&self, news: News) {
        self.handle.send(news).expect("it runs");
    }

    /// Stops it, with these clients there. They answer and go away, and it does not wait
    /// any longer than that.
    pub(crate) fn stop(&mut self, clients: Vec<Wire>) {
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
pub(crate) struct Status(pub(crate) u16);

/// A client that waits for what it reads.
pub(crate) struct Wire {
    pub(crate) socket: TcpStream,
    pub(crate) stream: Stream,
    pub(crate) websocket: websocket::Connection,
}

impl Wire {
    pub(crate) fn open(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        path: &str,
        token: Option<&str>,
    ) -> Result<Self, Status> {
        Self::open_and_say(address, tls, path, token, None)
    }

    /// The client says this without waiting for the answer to its request.
    pub(crate) fn open_and_say(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        path: &str,
        token: Option<&str>,
        early: Option<ClientFrameKind>,
    ) -> Result<Self, Status> {
        let now = Instant::now();
        let (mut socket, mut stream) = connected(address, tls);
        let mut out = Vec::new();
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
                Some(client::Event::Response(response)) => {
                    // The client takes one of another kind for a proxy's.
                    let kind = response.fields.get("content-type");
                    assert_eq!(kind, Some("application/x-protobuf"));
                    return Err(Status(response.status.0));
                }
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

    pub(crate) fn send(&mut self, kind: ClientFrameKind) -> std::io::Result<()> {
        let frame = ClientFrame { kind: Some(kind) }.encode();
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket
            .send_binary(&mut message, &frame)
            .expect("open");
        self.stream.send(&message, &mut out).expect("open");
        self.socket.write_all(&out)
    }

    /// Sends a datagram of a call's voice.
    pub(crate) fn send_datagram(&mut self, data: &[u8]) -> std::io::Result<()> {
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket
            .send_binary(&mut message, data)
            .expect("open");
        self.stream.send(&message, &mut out).expect("open");
        self.socket.write_all(&out)
    }

    /// Sends a text, which no datagram is.
    pub(crate) fn send_text(&mut self, text: &str) {
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket.send_text(&mut message, text).expect("open");
        self.stream.send(&message, &mut out).expect("open");
        self.socket.write_all(&out).expect("sent");
    }

    /// The datagrams that are there within a moment, or how the WebSocket was closed.
    pub(crate) fn datagrams(&mut self) -> Result<Vec<Vec<u8>>, Option<Code>> {
        let mut all = Vec::new();
        let mut buffer = [0; 16 * 1024];
        let moment = Some(Duration::from_millis(1));
        self.socket.set_read_timeout(moment).expect("a timeout");
        loop {
            let (mut message, mut out) = (Vec::new(), Vec::new());
            let input = self.stream.input();
            let received = self.websocket.receive(input, Instant::now(), &mut message);
            let (used, event) = received.expect("the protocol");
            self.stream.consume(used);
            let _ = self.stream.send(&message, &mut out);
            let _ = self.socket.write_all(&out);
            match event {
                Some(websocket::Event::Binary(bytes)) => all.push(bytes),
                Some(websocket::Event::Close { code, .. }) => return Err(code),
                Some(websocket::Event::Text(text)) => panic!("text: {text}"),
                None => match self.socket.read(&mut buffer) {
                    Ok(0) => return Err(None),
                    Ok(read) => self.stream.receive(&buffer[..read], &mut out),
                    Err(error) => match error.kind() {
                        ErrorKind::WouldBlock | ErrorKind::TimedOut => return Ok(all),
                        _ => return Err(None),
                    },
                },
            }
        }
    }

    /// The next frame, or how the WebSocket was closed. `None` if the connection broke.
    pub(crate) fn next(&mut self) -> Result<ServerFrameKind, Option<Code>> {
        let start = Instant::now();
        loop {
            // The server's pings alone would go on for ever.
            assert!(start.elapsed() < PATIENCE, "nothing came");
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

    pub(crate) fn closed(&mut self) -> Option<u16> {
        loop {
            if let Err(code) = self.next() {
                return code.map(|code| code.0);
            }
        }
    }
}

/// A connection that is ready for the protocol.
fn connected(address: SocketAddr, tls: Option<&Arc<ClientConfig>>) -> (TcpStream, Stream) {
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
    socket.write_all(&out).expect("sent");
    (socket, stream)
}

/// What is answered to a client that sends this and says at once that nothing more comes.
pub(crate) fn hear_after_the_end(
    address: SocketAddr,
    tls: Option<&Arc<ClientConfig>>,
    request: &str,
) -> Vec<u8> {
    let (mut socket, mut stream) = connected(address, tls);
    let mut out = Vec::new();
    stream.send(request.as_bytes(), &mut out).expect("open");
    stream.close(&mut out);
    socket.write_all(&out).expect("sent");
    if tls.is_none() {
        socket.shutdown(Shutdown::Write).expect("no more");
    }
    while receive(&mut socket, &mut stream, &mut out).is_some() {}
    stream.input().to_vec()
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

/// A client that asks for one thing after the other, on one connection.
pub(crate) struct Browser {
    socket: TcpStream,
    http: Client,
    input: Vec<u8>,
}

/// What a client was answered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) fields: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        let mut all = self.fields.iter();
        let found = all.find(|(other, _)| other.eq_ignore_ascii_case(name))?;
        Some(&found.1)
    }
}

impl Browser {
    pub(crate) fn new(address: SocketAddr) -> Self {
        let socket = TcpStream::connect(address).expect("a connection");
        socket.set_read_timeout(Some(PATIENCE)).expect("a timeout");
        Self {
            socket,
            http: Client::new(client::Limits::default()),
            input: Vec::new(),
        }
    }

    pub(crate) fn say(&mut self, method: &str, target: &str, fields: &[(&str, &str)], body: &[u8]) {
        let ask = Ask {
            method,
            host: "localhost",
            target,
            fields,
        };
        let mut out = Vec::new();
        self.http
            .request(&mut out, Instant::now(), &ask, body)
            .expect("a request");
        self.socket.write_all(&out).expect("sent");
    }

    /// What still comes of a connection that is to end: nothing.
    pub(crate) fn hear_end(&mut self) -> Option<u8> {
        let mut byte = [0];
        match self.socket.read(&mut byte) {
            Ok(1) => Some(byte[0]),
            _ => None,
        }
    }

    /// The answer, or nothing if the connection ends without one.
    pub(crate) fn hear(&mut self) -> Option<Reply> {
        let mut reply = None;
        loop {
            let received = self.http.receive(&self.input, Instant::now());
            let (used, event) = received.expect("an answer");
            let mut done = false;
            match event {
                Some(client::Event::Response(response)) => {
                    let fields = response.fields.iter().map(|(name, value)| {
                        let value = String::from_utf8_lossy(value).into_owned();
                        (name.to_owned(), value)
                    });
                    reply = Some(Reply {
                        status: response.status.0,
                        fields: fields.collect(),
                        body: Vec::new(),
                    });
                }
                Some(client::Event::Body(piece)) => {
                    let reply = reply.as_mut().expect("a head");
                    reply.body.extend_from_slice(piece);
                }
                Some(client::Event::End) => done = true,
                Some(client::Event::Switched(_)) => panic!("not asked for"),
                None => {
                    self.input.drain(..used);
                    let mut buffer = [0; 16 * 1024];
                    match self.socket.read(&mut buffer) {
                        Ok(0) => return None,
                        Ok(read) => self.input.extend_from_slice(&buffer[..read]),
                        Err(error) if error.kind() == ErrorKind::ConnectionReset => return None,
                        Err(error) => panic!("nothing came: {error}"),
                    }
                    continue;
                }
            }
            self.input.drain(..used);
            if done {
                return reply;
            }
        }
    }
}
