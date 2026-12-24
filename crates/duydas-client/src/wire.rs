//! A connection to the server: found, secured, and never waited on longer than wanted.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::tls::{ClientConfig, Failure, Stream};
use duydas_sys::poll::{Events, Interest, Poller};

use crate::address::Address;

#[cfg(test)]
mod tests;

/// How long it may take to find the server and to shake hands, each.
const CONNECT_WITHIN: Duration = Duration::from_secs(15);
/// How long one address has before the next is tried beside it (RFC 8305 §5).
const NEXT_AFTER: Duration = Duration::from_millis(250);
/// The most of a name's addresses that are tried.
const ADDRESSES: usize = 10;
/// How soon a stop is noticed while connecting, where there is no socket to wait on yet.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How long the server may take nothing of what is sent.
const STUCK_AFTER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// Why there is no connection. Nothing was asked of the server yet.
#[derive(Debug)]
#[non_exhaustive]
pub enum ConnectError {
    /// The name has no address, or this machine is offline.
    Name(io::Error),
    /// `http` was asked for, and the name stands for an address of another machine.
    NotHere,
    /// None of its addresses takes a connection. The error is of the first that was tried.
    Network(io::Error),
    /// It took too long.
    TimedOut,
    /// The connection ended while it was being secured.
    Ended,
    /// TLS failed, such as for a certificate that does not hold.
    Tls(Failure),
    /// The cryptographic library failed.
    Crypto(duydas_net::tls::Error),
    /// [`Interrupt::stop`] was called.
    Stopped,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(error) => write!(f, "the server's address cannot be found: {error}"),
            Self::NotHere => f.write_str("http is only for a server on this machine"),
            Self::Network(error) => write!(f, "the server cannot be reached: {error}"),
            Self::TimedOut => f.write_str("the server took too long to answer"),
            Self::Ended => f.write_str("the server closed the connection"),
            Self::Tls(failure) => failure.fmt(f),
            Self::Crypto(error) => error.fmt(f),
            Self::Stopped => f.write_str("it was stopped"),
        }
    }
}

impl std::error::Error for ConnectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Name(error) | Self::Network(error) => Some(error),
            Self::Tls(failure) => Some(failure),
            Self::Crypto(error) => Some(error),
            Self::NotHere | Self::TimedOut | Self::Ended | Self::Stopped => None,
        }
    }
}

/// Why a connection does not go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Broken {
    Stopped,
    /// The server takes nothing of what is sent.
    Stuck,
    Tls(Failure),
    /// The system cannot wait on the socket.
    System,
}

/// Stops the connections that were made with it, from any thread and for good: whoever waits for
/// one returns at once.
#[derive(Clone)]
pub struct Interrupt(Arc<Shared>);

struct Shared {
    poller: Poller,
    stopped: AtomicBool,
    /// The next socket's key.
    next: AtomicUsize,
}

impl fmt::Debug for Interrupt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interrupt")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

impl Interrupt {
    /// One that stops nothing yet.
    ///
    /// # Errors
    ///
    /// The system's, when it cannot wait on sockets.
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(Shared {
            poller: Poller::new()?,
            stopped: AtomicBool::new(false),
            next: AtomicUsize::new(0),
        })))
    }

    /// Stops everything, now and later.
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::Release);
        // Without the wake it is noticed when the wait's time is over.
        let _ = self.0.poller.wake();
    }

    /// Whether [`stop`](Self::stop) was called.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }
}

/// A connection to the server, with TLS unless the server is on this machine and wants none.
pub(crate) struct Wire {
    interrupt: Interrupt,
    socket: TcpStream,
    key: usize,
    interest: Interest,
    events: Events,
    stream: Stream,
    secure: bool,
    /// What goes to the server, and how much of it went.
    out: Vec<u8>,
    gone: usize,
    /// When the server has to have taken some more.
    stuck: Option<Instant>,
    ended: bool,
    /// The connection failed: nothing more can be sent, and nobody said that this is the end.
    cut: bool,
}

impl fmt::Debug for Wire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Wire")
            .field("stream", &self.stream)
            .field("unsent", &(self.out.len() - self.gone))
            .field("ended", &self.ended)
            .field("cut", &self.cut)
            .finish_non_exhaustive()
    }
}

impl Wire {
    pub(crate) fn open(
        address: &Address,
        trust: &Arc<ClientConfig>,
        interrupt: &Interrupt,
    ) -> Result<Self, ConnectError> {
        let socket = dial(address, interrupt, CONNECT_WITHIN)?;
        socket.set_nodelay(true).map_err(ConnectError::Network)?;
        socket
            .set_nonblocking(true)
            .map_err(ConnectError::Network)?;
        let mut out = Vec::new();
        let stream = if address.is_secure() {
            let (date, now) = (SystemTime::now(), Instant::now());
            Stream::client(trust, address.name(), date, now, CONNECT_WITHIN, &mut out)
                .map_err(ConnectError::Crypto)?
        } else {
            Stream::plain()
        };
        let key = interrupt.0.next.fetch_add(1, Ordering::Relaxed);
        interrupt
            .0
            .poller
            .add(&socket, key, Interest::READ)
            .map_err(ConnectError::Network)?;
        let mut wire = Self {
            interrupt: interrupt.clone(),
            socket,
            key,
            interest: Interest::READ,
            events: Events::with_capacity(4),
            stream,
            secure: address.is_secure(),
            out,
            gone: 0,
            stuck: None,
            ended: false,
            cut: false,
        };
        while !wire.stream.is_open() {
            let until = wire.stream.deadline();
            match wire.read(until) {
                Ok(true) if wire.ended && !wire.stream.is_open() => {
                    return Err(ConnectError::Ended);
                }
                Ok(true) => {}
                Ok(false) | Err(Broken::Stuck) => return Err(ConnectError::TimedOut),
                Err(Broken::Stopped) => return Err(ConnectError::Stopped),
                Err(Broken::Tls(failure)) => return Err(ConnectError::Tls(failure)),
                Err(Broken::System) => return Err(ConnectError::Ended),
            }
        }
        Ok(wire)
    }

    /// What came and was not [used](Self::consume).
    pub(crate) fn input(&self) -> &[u8] {
        self.stream.input()
    }

    pub(crate) fn consume(&mut self, bytes: usize) {
        self.stream.consume(bytes);
    }

    /// Whether nothing more comes than what is there.
    pub(crate) fn has_ended(&self) -> bool {
        self.ended
    }

    /// Whether the server itself said that this is the end, as far as anyone can tell.
    pub(crate) fn said_so(&self) -> bool {
        if self.secure {
            self.stream.has_ended()
        } else {
            !self.cut
        }
    }

    /// Sends this, now or during the next [`read`](Self::read)s. If the connection failed, a read
    /// tells: there may still be an answer in it.
    pub(crate) fn send(&mut self, data: &[u8]) {
        if self.stream.send(data, &mut self.out).is_err() {
            self.fail();
        }
        self.flush();
    }

    /// Waits until something came, or the end, but no longer than until then. Says whether it did.
    pub(crate) fn read(&mut self, until: Option<Instant>) -> Result<bool, Broken> {
        let mut buffer = [0; 16 * 1024];
        loop {
            if self.interrupt.is_stopped() {
                return Err(Broken::Stopped);
            }
            self.flush();
            if self.ended {
                return Ok(true);
            }
            let read = match self.socket.read(&mut buffer) {
                Ok(read) => Some(read),
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::WouldBlock => None,
                    _ => {
                        self.cut = true;
                        Some(0)
                    }
                },
            };
            if let Some(read) = read {
                let before = self.input().len();
                let open = self.stream.is_open();
                self.came(&buffer[..read])?;
                // TLS has messages of its own, which are nobody else's business.
                if self.ended || self.input().len() > before || self.stream.is_open() != open {
                    return Ok(true);
                }
                continue;
            }
            let now = Instant::now();
            if until.is_some_and(|until| until <= now) {
                return Ok(false);
            }
            if self.stuck.is_some_and(|stuck| stuck <= now) {
                return Err(Broken::Stuck);
            }
            self.wait(until, now)?;
        }
    }

    fn wait(&mut self, until: Option<Instant>, now: Instant) -> Result<(), Broken> {
        let interest = if self.stuck.is_some() {
            Interest::BOTH
        } else {
            Interest::READ
        };
        let poller = &self.interrupt.0.poller;
        if interest != self.interest {
            poller
                .modify(&self.socket, self.key, interest)
                .map_err(|_| Broken::System)?;
            self.interest = interest;
        }
        let next = [until, self.stuck].into_iter().flatten().min();
        let left = next.map(|next| next.saturating_duration_since(now));
        match poller.wait(&mut self.events, left) {
            Err(error) if error.kind() != ErrorKind::Interrupted => Err(Broken::System),
            _ => Ok(()),
        }
    }

    /// Opens what came. Nothing means the end.
    fn came(&mut self, data: &[u8]) -> Result<(), Broken> {
        self.stream.receive(data, &mut self.out);
        self.ended = data.is_empty() || self.stream.has_ended();
        if let Some(failure) = self.stream.failure() {
            // The server is told why, if it still listens.
            self.flush();
            self.ended = true;
            // What came before still counts.
            if self.stream.input().is_empty() {
                return Err(Broken::Tls(failure));
            }
        }
        Ok(())
    }

    fn flush(&mut self) {
        while !self.cut && self.gone < self.out.len() {
            match self.socket.write(&self.out[self.gone..]) {
                Ok(0) => self.fail(),
                Ok(written) => {
                    self.gone += written;
                    self.stuck = None;
                }
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => {}
                    ErrorKind::WouldBlock => {
                        if self.stuck.is_none() {
                            self.stuck = Instant::now().checked_add(STUCK_AFTER);
                        }
                        return;
                    }
                    _ => self.fail(),
                },
            }
        }
        self.out = Vec::new();
        self.gone = 0;
        self.stuck = None;
    }

    fn fail(&mut self) {
        self.cut = true;
        let _ = self.socket.shutdown(Shutdown::Write);
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        // With TLS the server is told that this is the end, if there is room for it right now.
        self.stream.close(&mut self.out);
        self.flush();
        let _ = self.interrupt.0.poller.remove(&self.socket);
    }
}

/// Connects to whichever of the server's addresses answers first. They are tried in the system's
/// order, but each a little after the one before and not only when that one failed (RFC 8305).
fn dial(
    address: &Address,
    interrupt: &Interrupt,
    within: Duration,
) -> Result<TcpStream, ConnectError> {
    let until = Instant::now() + within;
    let mut addresses = find(address, interrupt, until)?;
    if !address.is_secure() {
        // Whatever `localhost` stands for here: a password must not leave the machine like this.
        addresses.retain(|address| address.ip().is_loopback());
        if addresses.is_empty() {
            return Err(ConnectError::NotHere);
        }
    }
    let mut waiting = in_turns(addresses).into_iter().take(ADDRESSES);
    let (sender, receiver) = mpsc::channel();
    let mut under_way = 0;
    let mut first = None;
    let mut next = Instant::now();
    let mut more = true;
    loop {
        let now = Instant::now();
        if interrupt.is_stopped() {
            return Err(ConnectError::Stopped);
        }
        if now >= until {
            return Err(ConnectError::TimedOut);
        }
        if more && now >= next {
            if let Some(address) = waiting.next() {
                let sender = sender.clone();
                let left = until - now;
                // If another address was faster, nobody takes this one and it closes.
                spawn(move || drop(sender.send(TcpStream::connect_timeout(&address, left))))?;
                under_way += 1;
                next = now + NEXT_AFTER;
            } else {
                more = false;
            }
        }
        if !more && under_way == 0 {
            let error = first.unwrap_or_else(|| ErrorKind::AddrNotAvailable.into());
            return Err(ConnectError::Network(error));
        }
        let mut wait = LOOK_EVERY.min(until - now);
        if more {
            wait = wait.min(next.saturating_duration_since(now));
        }
        match receiver.recv_timeout(wait) {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(error)) => {
                under_way -= 1;
                first.get_or_insert(error);
                next = now;
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

/// The server's addresses, in the system's order.
fn find(
    address: &Address,
    interrupt: &Interrupt,
    until: Instant,
) -> Result<Vec<SocketAddr>, ConnectError> {
    if let Ok(ip) = address.name().parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, address.port())]);
    }
    // The system gives no way to end this, so a thread waits for it.
    let (sender, receiver) = mpsc::channel();
    let asked = (address.name().to_owned(), address.port());
    spawn(move || drop(sender.send(asked.to_socket_addrs().map(Vec::from_iter))))?;
    loop {
        if interrupt.is_stopped() {
            return Err(ConnectError::Stopped);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ConnectError::TimedOut);
        }
        match receiver.recv_timeout(left.min(LOOK_EVERY)) {
            Ok(Ok(addresses)) if addresses.is_empty() => {
                return Err(ConnectError::Name(ErrorKind::NotFound.into()));
            }
            Ok(found) => return found.map_err(ConnectError::Name),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ConnectError::Name(ErrorKind::Other.into()));
            }
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> Result<(), ConnectError> {
    thread::Builder::new()
        .name("connect".to_owned())
        .spawn(work)
        .map(drop)
        .map_err(ConnectError::Network)
}

/// IPv6 and IPv4 in turns, beginning with the kind that the system prefers, so that a network on
/// which one of them leads nowhere costs one wait only.
fn in_turns(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let six = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let count = addresses.len();
    let (preferred, other): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == six);
    let (mut preferred, mut other) = (preferred.into_iter(), other.into_iter());
    let mut turns = Vec::with_capacity(count);
    while turns.len() < count {
        turns.extend(preferred.next());
        turns.extend(other.next());
    }
    turns
}
