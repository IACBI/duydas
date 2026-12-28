//! A server for the tests, which does what it is told, also what no server should.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::http;
use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_net::websocket;
use duydas_proto::Message;
use duydas_proto::v1::{
    self, ClientFrame, ClientFrameKind, ErrorCode, Hello, ServerFrame, ServerFrameKind,
};
use duydas_sys::crypto::issue::{Request, issue};

use crate::address::Address;
use crate::server::Server;
use crate::wire::Interrupt;

/// A request as it came.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    /// Which connection it came over, from 0.
    pub(crate) connection: usize,
    /// The method and the target.
    pub(crate) line: String,
    /// All of the head, in small letters but for the values.
    pub(crate) head: String,
    pub(crate) body: Vec<u8>,
}

impl Asked {
    pub(crate) fn token(&self) -> Option<&str> {
        self.head
            .lines()
            .find_map(|line| line.strip_prefix("Authorization: Bearer "))
    }
}

pub(crate) enum Reply {
    /// These bytes, and then the next request.
    Say(Vec<u8>),
    /// These bytes, and then the end.
    Last(Vec<u8>),
    /// These bytes, and then the connection is cut, without a word of TLS.
    Cut(Vec<u8>),
    /// These bytes a while later, although no request came.
    Later(Vec<u8>, Vec<u8>),
    /// These bytes, and so many bytes of the record with the second ones, at once or a while later.
    /// The rest of it comes once there is another request.
    Part(Vec<u8>, Vec<u8>, usize, bool),
    /// Nothing, for as long as the client waits.
    Nothing,
    /// Goes on as a WebSocket, whose end is this one's as well.
    Talk(Box<dyn FnOnce(&mut Talk<'_>)>),
}

/// The server's end of a WebSocket.
pub(crate) struct Talk<'a> {
    peer: &'a mut Peer,
    websocket: websocket::Connection,
}

impl<'a> Talk<'a> {
    fn begin(peer: &'a mut Peer, asked: &Asked) -> Self {
        let mut http = http::Connection::new(http::Limits::default());
        let head = format!("{}\r\n\r\n", asked.head);
        let mut out = Vec::new();
        let accept = match http.receive(head.as_bytes(), Instant::now()) {
            Ok((_, Some(http::Event::Request(request)))) => websocket::accept(&request),
            other => panic!("{other:?}"),
        };
        let accept = accept.expect("a WebSocket");
        accept.switch(&mut http, &mut out).expect("it switches");
        peer.say(&out);
        let websocket = websocket::Connection::new(websocket::Limits::default(), Instant::now());
        Self { peer, websocket }
    }

    /// What the client says next. `None` once it leaves.
    pub(crate) fn next(&mut self) -> Option<ClientFrameKind> {
        let bytes = self.datagram()?;
        ClientFrame::decode(&bytes).expect("a frame").kind
    }

    /// The same as it came.
    pub(crate) fn datagram(&mut self) -> Option<Vec<u8>> {
        loop {
            let mut out = Vec::new();
            let input = self.peer.stream.input();
            let received = self.websocket.receive(input, Instant::now(), &mut out);
            let (used, event) = received.expect("the protocol");
            self.peer.stream.consume(used);
            self.peer.say(&out);
            match event {
                Some(websocket::Event::Binary(bytes)) => return Some(bytes),
                Some(websocket::Event::Close { .. }) => return None,
                Some(websocket::Event::Text(text)) => panic!("{text}"),
                None => {
                    // The last of it may come together with the end.
                    let before = self.peer.stream.input().len();
                    if !self.peer.more() && self.peer.stream.input().len() == before {
                        return None;
                    }
                }
            }
        }
    }

    pub(crate) fn hello(&mut self) -> Hello {
        match self.next() {
            Some(ClientFrameKind::Hello(hello)) => hello,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) fn say(&mut self, kind: ServerFrameKind) {
        self.raw(&ServerFrame { kind: Some(kind) }.encode());
    }

    /// A message of these bytes, whatever they are.
    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        let mut out = Vec::new();
        websocket::binary(&mut out, bytes);
        self.peer.say(&out);
    }

    /// Has another thread send messages too, if there is no TLS. Then this one is to send nothing.
    pub(crate) fn sender(&self) -> impl FnMut(&[u8]) + Send + 'static {
        let mut socket = self.peer.socket.try_clone().expect("a socket");
        move |bytes| {
            let mut out = Vec::new();
            websocket::binary(&mut out, bytes);
            let _ = socket.write_all(&out);
        }
    }

    pub(crate) fn text(&mut self, text: &str) {
        let mut out = Vec::new();
        websocket::text(&mut out, text);
        self.peer.say(&out);
    }

    /// These bytes as they are, which may be a part of a frame.
    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        self.peer.say(bytes);
    }

    /// Sends 16 KiB of these again and again, and takes as much of what comes each time.
    pub(crate) fn flood(&mut self, bytes: [u8; 2]) {
        let piece = bytes.repeat(8192);
        let mut taken = vec![0; piece.len()];
        let socket = &mut self.peer.socket;
        while socket.write_all(&piece).is_ok() && socket.read(&mut taken).is_ok_and(|read| read > 0)
        {
        }
    }

    /// Takes what comes, and answers nothing.
    pub(crate) fn sleep(&mut self) {
        while self.peer.more() {}
    }

    pub(crate) fn close(&mut self, code: u16) {
        let mut out = Vec::new();
        self.websocket
            .close(&mut out, websocket::Code(code), "", Instant::now());
        self.peer.say(&out);
        while self.next().is_some() {}
    }
}

/// An answer of the server's own.
pub(crate) fn answer(status: u16, body: &impl Message) -> Reply {
    Reply::Say(written(
        status,
        "application/x-protobuf",
        "",
        &body.encode(),
    ))
}

pub(crate) fn refuse(status: u16, code: ErrorCode, retry_after_ms: Option<u32>) -> Reply {
    let error = v1::Error {
        code,
        send_id: None,
        retry_after_ms,
    };
    answer(status, &error)
}

pub(crate) fn written(status: u16, kind: &str, more: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status} x\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{more}\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

pub(crate) struct StandIn {
    pub(crate) port: u16,
    trust: Arc<ClientConfig>,
    secure: bool,
    pub(crate) asked: Arc<Mutex<Vec<Asked>>>,
}

impl StandIn {
    /// Without TLS. Each request, with how many came before it, gets what `reply` says.
    pub(crate) fn new(reply: impl Fn(usize, &Asked) -> Reply + Send + Sync + 'static) -> Self {
        Self::with(false, reply)
    }

    pub(crate) fn with(
        secure: bool,
        reply: impl Fn(usize, &Asked) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let own = issue(&Request::default(), None).expect("a certificate");
        let config = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let config = Arc::new(config.expect("they fit"));
        let trust = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (reply, all, count) = (Arc::new(reply), Arc::clone(&asked), AtomicUsize::new(0));
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let connection = count.fetch_add(1, Ordering::Relaxed);
                let (reply, all) = (Arc::clone(&reply), Arc::clone(&all));
                let stream = if secure {
                    Stream::server(&config, Instant::now(), Duration::from_secs(10))
                        .expect("a session")
                } else {
                    Stream::plain()
                };
                thread::spawn(move || {
                    let peer = Peer { socket, stream };
                    peer.serve(connection, &all, &*reply);
                });
            }
        });
        Self {
            port,
            trust: Arc::new(trust),
            secure,
            asked,
        }
    }

    pub(crate) fn address(&self) -> Address {
        // By the number where that can be: `localhost` is tried over IPv6 first on some systems, and
        // nobody listens there.
        let address = if self.secure {
            format!("https://localhost:{}", self.port)
        } else {
            format!("http://127.0.0.1:{}", self.port)
        };
        address.parse().expect("an address")
    }

    pub(crate) fn trust(&self) -> Arc<ClientConfig> {
        Arc::clone(&self.trust)
    }

    pub(crate) fn server(&self) -> Server {
        let interrupt = Interrupt::new();
        Server::new(self.address(), self.trust(), interrupt)
    }

    /// What was asked so far: the connection, and the method and the target.
    pub(crate) fn lines(&self) -> Vec<(usize, String)> {
        let asked = self.asked.lock().expect("no panic");
        asked
            .iter()
            .map(|asked| (asked.connection, asked.line.clone()))
            .collect()
    }
}

struct Peer {
    socket: TcpStream,
    stream: Stream,
}

impl Peer {
    fn serve(
        mut self,
        connection: usize,
        all: &Mutex<Vec<Asked>>,
        reply: &(dyn Fn(usize, &Asked) -> Reply + Send + Sync),
    ) {
        while let Some(mut asked) = self.request() {
            asked.connection = connection;
            let before = {
                let mut all = all.lock().expect("no panic");
                all.push(asked.clone());
                all.len() - 1
            };
            match reply(before, &asked) {
                Reply::Say(bytes) => self.say(&bytes),
                Reply::Last(bytes) => {
                    self.say(&bytes);
                    let mut out = Vec::new();
                    self.stream.close(&mut out);
                    let _ = self.socket.write_all(&out);
                    let _ = self.socket.shutdown(Shutdown::Both);
                    return;
                }
                Reply::Cut(bytes) => {
                    self.say(&bytes);
                    let _ = self.socket.shutdown(Shutdown::Both);
                    return;
                }
                Reply::Later(bytes, later) => {
                    self.say(&bytes);
                    thread::sleep(Duration::from_millis(50));
                    self.say(&later);
                }
                Reply::Part(bytes, later, length, at_once) => {
                    let mut out = Vec::new();
                    self.stream.send(&bytes, &mut out).expect("it is open");
                    let mut record = Vec::new();
                    self.stream.send(&later, &mut record).expect("it is open");
                    let (part, rest) = record.split_at(length);
                    if at_once {
                        out.extend_from_slice(part);
                    }
                    let _ = self.socket.write_all(&out);
                    if !at_once {
                        thread::sleep(Duration::from_millis(50));
                        let _ = self.socket.write_all(part);
                    }
                    if !self.more() {
                        return;
                    }
                    let _ = self.socket.write_all(rest);
                }
                Reply::Nothing => while self.more() {},
                Reply::Talk(talk) => {
                    talk(&mut Talk::begin(&mut self, &asked));
                    let _ = self.socket.shutdown(Shutdown::Both);
                    return;
                }
            }
        }
    }

    fn say(&mut self, bytes: &[u8]) {
        let mut out = Vec::new();
        let _ = self.stream.send(bytes, &mut out);
        let _ = self.socket.write_all(&out);
    }

    fn more(&mut self) -> bool {
        let mut buffer = [0; 4096];
        let read = self.socket.read(&mut buffer).unwrap_or(0);
        let mut out = Vec::new();
        self.stream.receive(&buffer[..read], &mut out);
        let _ = self.socket.write_all(&out);
        read > 0 && !self.stream.has_ended() && self.stream.failure().is_none()
    }

    fn request(&mut self) -> Option<Asked> {
        loop {
            let input = self.stream.input();
            if let Some(end) = input.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let head = String::from_utf8(input[..end].to_vec()).expect("text");
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .map_or(0, |length| length.parse().expect("a number"));
                let whole = end + 4 + length;
                if input.len() >= whole {
                    let body = input[end + 4..whole].to_vec();
                    self.stream.consume(whole);
                    let line = head.lines().next().expect("a line");
                    let line = line.strip_suffix(" HTTP/1.1").expect("HTTP").to_owned();
                    return Some(Asked {
                        connection: 0,
                        line,
                        head,
                        body,
                    });
                }
            }
            if !self.more() {
                return None;
            }
        }
    }
}

/// An address on which nobody listens.
pub(crate) fn nobody() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    listener.local_addr().expect("an address")
}
