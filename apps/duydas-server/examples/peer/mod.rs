//! What the examples that measure the server share: a client, and how times are told.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::client::{self, Ask, Client};
use duydas_net::tls::{ClientConfig, Stream};
use duydas_net::websocket::{self, Event, Limits, Offer};
use duydas_proto::Message;
use duydas_proto::v1::{ClientFrame, ClientFrameKind, Hello, ServerFrame, ServerFrameKind};
use duydas_server::serve::GATEWAY;

#[allow(dead_code, reason = "one of the examples has no use for it")]
pub(crate) const TEXT: &str =
    "Yarın akşam sekizde sesli kanalda buluşalım mı? Yeni sürümü birlikte deneriz.";
const PATIENCE: Duration = Duration::from_secs(60);

pub(crate) type Failure = Box<dyn std::error::Error + Send + Sync>;

/// A client's WebSocket.
pub(crate) struct Peer {
    socket: TcpStream,
    stream: Stream,
    websocket: websocket::Connection,
}

impl Peer {
    fn receive(&mut self) -> Result<(), Failure> {
        let (mut buffer, mut out) = ([0; 4096], Vec::new());
        let read = self.socket.read(&mut buffer)?;
        if read == 0 {
            return Err("the server closed a connection".into());
        }
        self.stream.receive(&buffer[..read], &mut out);
        self.socket.write_all(&out)?;
        Ok(())
    }

    /// Connects to the gateway and greets.
    pub(crate) fn open(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        token: &str,
    ) -> Result<Self, Failure> {
        let mut peer = Self::connect(address, tls, GATEWAY, token)?;
        peer.send(ClientFrameKind::Hello(Hello {
            newest_version: 1,
            oldest_version: 1,
            ..Hello::default()
        }))?;
        while !matches!(peer.next()?, ServerFrameKind::Resync(_)) {}
        Ok(peer)
    }

    pub(crate) fn connect(
        address: SocketAddr,
        tls: Option<&Arc<ClientConfig>>,
        target: &str,
        token: &str,
    ) -> Result<Self, Failure> {
        let now = Instant::now();
        let mut out = Vec::new();
        let stream = match tls {
            None => Stream::plain(),
            Some(tls) => {
                Stream::client(tls, "localhost", SystemTime::now(), now, PATIENCE, &mut out)?
            }
        };
        let socket = TcpStream::connect(address)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(PATIENCE))?;
        let mut peer = Self {
            socket,
            stream,
            websocket: websocket::Connection::client(Limits::default(), now),
        };
        peer.socket.write_all(&out)?;
        while !peer.stream.is_open() {
            peer.receive()?;
        }
        let mut http = Client::new(client::Limits::default());
        let ask = Ask {
            method: "GET",
            host: "localhost",
            target,
            fields: &[("Authorization", token)],
        };
        let (mut request, mut out) = (Vec::new(), Vec::new());
        Offer::new()?.request(&mut http, &mut request, now, &ask)?;
        peer.stream.send(&request, &mut out)?;
        peer.socket.write_all(&out)?;
        loop {
            let (used, event) = http.receive(peer.stream.input(), now)?;
            let switched = matches!(event, Some(client::Event::Switched(_)));
            peer.stream.consume(used);
            if switched {
                break;
            }
            peer.receive()?;
        }
        Ok(peer)
    }

    pub(crate) fn send(&mut self, kind: ClientFrameKind) -> Result<(), Failure> {
        self.send_binary(&ClientFrame { kind: Some(kind) }.encode())
    }

    pub(crate) fn send_binary(&mut self, data: &[u8]) -> Result<(), Failure> {
        let (mut message, mut out) = (Vec::new(), Vec::new());
        self.websocket.send_binary(&mut message, data)?;
        self.stream.send(&message, &mut out)?;
        self.socket.write_all(&out)?;
        Ok(())
    }

    /// Reads what is there, without waiting, and answers what has to be answered.
    #[allow(dead_code, reason = "one of the examples has no use for it")]
    pub(crate) fn stay(&mut self) -> Result<(), Failure> {
        let mut buffer = [0; 16 * 1024];
        self.socket.set_nonblocking(true)?;
        let read = self.read(&mut buffer);
        // An answer has to go out whole.
        self.socket.set_nonblocking(false)?;
        let read = read?;
        self.take(&buffer[..read]).map(drop)
    }

    /// The messages that are there, or that come within this time.
    #[allow(dead_code, reason = "only a call has use for it")]
    pub(crate) fn take_within(&mut self, time: Duration) -> Result<Vec<Vec<u8>>, Failure> {
        // None would mean for ever.
        let time = time.max(Duration::from_micros(1));
        let mut buffer = [0; 16 * 1024];
        self.socket.set_read_timeout(Some(time))?;
        let read = self.read(&mut buffer);
        self.socket.set_read_timeout(Some(PATIENCE))?;
        let read = read?;
        self.take(&buffer[..read])
    }

    /// How much there was, if anything.
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Failure> {
        match self.socket.read(buffer) {
            Ok(0) => Err("the server closed a connection".into()),
            Ok(read) => Ok(read),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Ok(0)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn take(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, Failure> {
        let (mut message, mut out, mut taken) = (Vec::new(), Vec::new(), Vec::new());
        self.stream.receive(data, &mut out);
        loop {
            let input = self.stream.input();
            let (used, event) = self
                .websocket
                .receive(input, Instant::now(), &mut message)?;
            self.stream.consume(used);
            match event {
                Some(Event::Binary(bytes)) => taken.push(bytes),
                Some(event) => return Err(format!("{event:?}").into()),
                None => break,
            }
        }
        self.stream.send(&message, &mut out)?;
        self.socket.write_all(&out)?;
        Ok(taken)
    }

    pub(crate) fn next(&mut self) -> Result<ServerFrameKind, Failure> {
        loop {
            let (mut message, mut out) = (Vec::new(), Vec::new());
            let input = self.stream.input();
            let (used, event) = self
                .websocket
                .receive(input, Instant::now(), &mut message)?;
            self.stream.consume(used);
            self.stream.send(&message, &mut out)?;
            self.socket.write_all(&out)?;
            match event {
                Some(Event::Binary(bytes)) => {
                    return ServerFrame::decode(&bytes)?.kind.ok_or("no kind".into());
                }
                Some(event) => return Err(format!("{event:?}").into()),
                None => self.receive()?,
            }
        }
    }
}

pub(crate) fn tell(what: &str, mut times: Vec<Duration>) {
    if times.is_empty() {
        println!("  {what}: nothing came");
        return;
    }
    times.sort();
    let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize].as_secs_f64() * 1e3;
    println!(
        "  {what}: p50 {:.1} ms, p99 {:.1} ms, longest {:.1} ms",
        at(0.5),
        at(0.99),
        at(1.0)
    );
}
