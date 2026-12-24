//! A server for the tests, which does what it is told, also what no server should.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::tls::{ClientConfig, ServerConfig, Stream};
use duydas_proto::Message;
use duydas_proto::v1::{self, ErrorCode};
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
