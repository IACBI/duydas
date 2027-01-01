//! A connection to the server: found, secured, and never waited on longer than wanted.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::tls::{ClientConfig, Failure, Stream};
use duydas_sys::crypto::wipe;
use duydas_sys::tcp;
use duydas_sys::wait::{Waiter, Waker};

use crate::address::Address;
use crate::secret::append;

#[cfg(test)]
mod tests;

/// How long it may take to find the server and to shake hands, each.
const CONNECT_WITHIN: Duration = Duration::from_secs(15);
/// How long one address has before the next is tried beside it (RFC 8305 §5).
const NEXT_AFTER: Duration = Duration::from_millis(250);
/// The most of a name's addresses that are tried.
const ADDRESSES: usize = 10;
/// How soon a stop is noticed while connecting, where there is no socket to wait on yet.
pub(crate) const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How long the server may take nothing of what is sent.
const STUCK_AFTER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How much is read at once. Less in tests, so that a record of TLS takes several reads.
const PIECE: usize = if cfg!(test) { 1024 } else { 16 * 1024 };
/// How often a connection that should be quiet is read before it is given up.
const LOOKS: usize = 32;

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
///
/// What was asked already may be done all the same. A wait for the system cannot be ended while it
/// checks a certificate, which on Windows can take seconds if the authority does not answer.
#[derive(Clone, Default)]
pub struct Interrupt(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stopped: AtomicBool,
    waiting: Mutex<Waiting>,
    /// For those who wait without a connection.
    changed: Condvar,
}

/// Has the [`read`](Wire::read) of one connection return, from any thread.
pub(crate) struct Nudge {
    given: Arc<AtomicBool>,
    waker: Waker,
}

impl Nudge {
    pub(crate) fn wake(&self) {
        self.given.store(true, Ordering::Release);
        // Without the wake it is noticed when the wait's time is over.
        let _ = self.waker.wake();
    }
}

/// Each connection has a waker of its own: one for all would wake only one of them.
#[derive(Default)]
struct Waiting {
    next: u64,
    wakers: Vec<(u64, Waker)>,
}

/// Wakes one thread that waits without a connection, unless the [`Interrupt`] does.
#[derive(Clone)]
pub(crate) struct Bell {
    interrupt: Interrupt,
    rung: Arc<AtomicBool>,
}

impl Bell {
    pub(crate) fn new(interrupt: &Interrupt) -> Self {
        Self {
            interrupt: interrupt.clone(),
            rung: Arc::default(),
        }
    }

    pub(crate) fn ring(&self) {
        // Under the lock, so that it is not between the last look and the wait.
        let waiting = self.interrupt.waiting();
        self.rung.store(true, Ordering::Release);
        drop(waiting);
        self.interrupt.0.changed.notify_all();
    }

    /// Waits so long, or without an end, but not after a ring since the last wait or a stop.
    pub(crate) fn wait(&self, time: Option<Duration>) {
        let is_quiet =
            |_: &mut Waiting| !self.interrupt.is_stopped() && !self.rung.load(Ordering::Acquire);
        let changed = &self.interrupt.0.changed;
        let waiting = self.interrupt.waiting();
        let waiting = if let Some(time) = time {
            let waited = changed.wait_timeout_while(waiting, time, is_quiet);
            waited.unwrap_or_else(PoisonError::into_inner).0
        } else {
            let waited = changed.wait_while(waiting, is_quiet);
            waited.unwrap_or_else(PoisonError::into_inner)
        };
        // Under the lock too, so that no ring gets lost.
        self.rung.store(false, Ordering::Release);
        drop(waiting);
    }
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
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops everything, now and later.
    pub fn stop(&self) {
        // Before the lock: whoever adds a waker after this looks at it before the first wait.
        self.0.stopped.store(true, Ordering::Release);
        for (_, waker) in &self.waiting().wakers {
            // Without the wake it is noticed when the wait's time is over.
            let _ = waker.wake();
        }
        self.0.changed.notify_all();
    }

    /// Waits so long. `false` if it was stopped, which ends the wait.
    pub(crate) fn pause(&self, time: Duration) -> bool {
        let waiting = self.waiting();
        let waited = self
            .0
            .changed
            .wait_timeout_while(waiting, time, |_| !self.is_stopped());
        drop(waited);
        !self.is_stopped()
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        // Nothing in there can be left half done.
        self.0
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, waker: Waker) -> u64 {
        let mut waiting = self.waiting();
        let id = waiting.next;
        waiting.next += 1;
        waiting.wakers.push((id, waker));
        id
    }

    fn remove(&self, id: u64) {
        self.waiting().wakers.retain(|(other, _)| *other != id);
    }

    /// Whether [`stop`](Self::stop) was called.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }
}

/// Where the records of TLS end in what came: each says its length in the last two of its header's
/// five bytes (RFC 8446 §5.1). The library does not tell that it has a part of one.
#[derive(Default)]
struct Records {
    /// How much of a header came.
    header: u8,
    /// How much is still to come after it.
    left: usize,
}

impl Records {
    fn pass(&mut self, mut data: &[u8]) {
        while let [first, rest @ ..] = data {
            if self.header < 5 {
                self.header += 1;
                // After the last two, what was before them is shifted out.
                self.left = (self.left << 8 | usize::from(*first)) & 0xffff;
                data = rest;
            } else {
                let part = self.left.min(data.len());
                self.left -= part;
                data = &data[part..];
            }
            if self.header == 5 && self.left == 0 {
                self.header = 0;
            }
        }
    }

    /// Whether nothing is missing.
    fn are_whole(&self) -> bool {
        self.header == 0
    }
}

/// A connection to the server, with TLS unless the server is on this machine and wants none.
pub(crate) struct Wire {
    interrupt: Interrupt,
    /// The number of its waker there.
    id: u64,
    waiter: Waiter,
    stream: Stream,
    secure: bool,
    /// Used with TLS only.
    records: Records,
    /// What goes to the server, and how much of it went.
    out: Vec<u8>,
    gone: usize,
    /// When the server has to have taken some more.
    stuck: Option<Instant>,
    ended: bool,
    /// The connection failed: nothing more can be sent, and nobody said that this is the end.
    cut: bool,
    /// Someone wants the next read to return.
    nudged: Arc<AtomicBool>,
}

impl fmt::Debug for Wire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Wire")
            .field("stream", &self.stream)
            .field("unsent", &self.unsent())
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
        Self::open_within(address, trust, interrupt, CONNECT_WITHIN)
    }

    fn open_within(
        address: &Address,
        trust: &Arc<ClientConfig>,
        interrupt: &Interrupt,
        within: Duration,
    ) -> Result<Self, ConnectError> {
        let socket = dial(address, interrupt, within)?;
        socket.set_nodelay(true).map_err(ConnectError::Network)?;
        let waiter = Waiter::new(socket).map_err(ConnectError::Network)?;
        let mut out = Vec::new();
        let stream = if address.is_secure() {
            let (date, now) = (SystemTime::now(), Instant::now());
            Stream::client(trust, address.name(), date, now, within, &mut out)
                .map_err(ConnectError::Crypto)?
        } else {
            Stream::plain()
        };
        let mut wire = Self {
            interrupt: interrupt.clone(),
            id: interrupt.add(waiter.waker()),
            waiter,
            stream,
            secure: address.is_secure(),
            records: Records::default(),
            out,
            gone: 0,
            stuck: None,
            ended: false,
            cut: false,
            nudged: Arc::default(),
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

    /// Has the system keep no more than about so much of what is sent. See [`tcp::set_send_buffer`].
    pub(crate) fn set_send_buffer(&self, bytes: u32) -> io::Result<()> {
        tcp::set_send_buffer(self.waiter.socket(), bytes)
    }

    /// How much waits for the server to take it.
    pub(crate) fn unsent(&self) -> usize {
        self.out.len() - self.gone
    }

    pub(crate) fn nudge(&self) -> Nudge {
        Nudge {
            given: Arc::clone(&self.nudged),
            waker: self.waiter.waker(),
        }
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
        if !self.secure {
            // As it is, and without leaving a copy behind where it was.
            append(&mut self.out, data);
        } else if self.stream.send(data, &mut self.out).is_err() {
            self.fail();
        }
        self.flush();
    }

    /// Waits until something came, or the end, but no longer than until then or a [`Nudge`]. Says
    /// whether it did.
    pub(crate) fn read(&mut self, until: Option<Instant>) -> Result<bool, Broken> {
        loop {
            if self.interrupt.is_stopped() {
                return Err(Broken::Stopped);
            }
            self.flush();
            if self.ended {
                return Ok(true);
            }
            // Also while something comes: the server may send without an end and take nothing.
            if self.stuck.is_some_and(|stuck| stuck <= Instant::now()) {
                return Err(Broken::Stuck);
            }
            let before = self.input().len();
            let open = self.stream.is_open();
            let read = self.take()?;
            if read && (self.ended || self.input().len() > before || self.stream.is_open() != open)
            {
                return Ok(true);
            }
            // TLS has messages of its own, which are nobody else's business. But a server that
            // sends nothing else must not get past the time.
            let now = Instant::now();
            if until.is_some_and(|until| until <= now) || self.nudged.swap(false, Ordering::AcqRel)
            {
                return Ok(false);
            }
            if !read {
                self.wait(until, now)?;
            }
        }
    }

    /// Whether nothing came that waits here, not even a part of a record, and nobody ended the
    /// connection. It does not wait itself.
    pub(crate) fn is_quiet(&mut self) -> bool {
        if self.interrupt.is_stopped() {
            return false;
        }
        self.flush();
        for _ in 0..LOOKS {
            if self.ended || self.cut || !self.input().is_empty() {
                return false;
            }
            match self.take() {
                Ok(true) => {}
                Ok(false) => return self.records.are_whole(),
                Err(_) => return false,
            }
        }
        false
    }

    /// Takes a piece of what is there, or the end. `false` if there is nothing right now.
    fn take(&mut self) -> Result<bool, Broken> {
        let mut buffer = [0; PIECE];
        let read = loop {
            match self.waiter.socket().read(&mut buffer) {
                Ok(read) => break read,
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => {}
                    ErrorKind::WouldBlock => return Ok(false),
                    _ => {
                        self.cut = true;
                        break 0;
                    }
                },
            }
        };
        let came = self.came(&buffer[..read]);
        if !self.secure {
            wipe(&mut buffer[..read]);
        }
        came.map(|()| true)
    }

    fn wait(&mut self, until: Option<Instant>, now: Instant) -> Result<(), Broken> {
        let next = [until, self.stuck].into_iter().flatten().min();
        let left = next.map(|next| next.saturating_duration_since(now));
        match self.waiter.wait(self.stuck.is_some(), left) {
            Err(error) if error.kind() != ErrorKind::Interrupted => Err(Broken::System),
            _ => Ok(()),
        }
    }

    /// Opens what came. Nothing means the end.
    fn came(&mut self, data: &[u8]) -> Result<(), Broken> {
        if self.secure {
            self.records.pass(data);
        }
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
            match self.waiter.socket().write(&self.out[self.gone..]) {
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
                        self.drop_sent();
                        return;
                    }
                    _ => self.fail(),
                },
            }
        }
        self.forget();
        self.gone = 0;
        self.stuck = None;
    }

    /// Drops what was sent of what waits. A server that always leaves a little of it would otherwise
    /// have all that it ever took stay here.
    fn drop_sent(&mut self) {
        if self.gone == 0 || self.gone < self.out.len() / 2 {
            return;
        }
        let left = self.out.len() - self.gone;
        self.out.copy_within(self.gone.., 0);
        if !self.secure {
            wipe(&mut self.out[left..]);
        }
        self.out.truncate(left);
        self.gone = 0;
    }

    fn forget(&mut self) {
        if !self.secure {
            // Without TLS it is what was asked, such as a password.
            wipe(&mut self.out);
        }
        self.out = Vec::new();
    }

    fn fail(&mut self) {
        self.cut = true;
        let _ = self.waiter.socket().shutdown(Shutdown::Write);
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        // With TLS the server is told that this is the end, if there is room for it right now.
        self.stream.close(&mut self.out);
        self.flush();
        self.forget();
        self.interrupt.remove(self.id);
    }
}

/// Connects to whichever of the server's addresses answers first.
fn dial(
    address: &Address,
    interrupt: &Interrupt,
    within: Duration,
) -> Result<TcpStream, ConnectError> {
    let until = Instant::now() + within;
    let mut addresses = find(address, interrupt, until)?;
    if !address.is_secure() {
        addresses = only_here(addresses)?;
    }
    race(in_turns(addresses), interrupt, until)
}

/// Whatever `localhost` stands for on this machine: a password must not leave it without TLS.
fn only_here(mut addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, ConnectError> {
    addresses.retain(|address| address.ip().is_loopback());
    if addresses.is_empty() {
        return Err(ConnectError::NotHere);
    }
    Ok(addresses)
}

/// Tries the addresses in this order, but each a little after the one before and not only when
/// that one failed (RFC 8305). The first that answers is taken.
fn race(
    addresses: Vec<SocketAddr>,
    interrupt: &Interrupt,
    until: Instant,
) -> Result<TcpStream, ConnectError> {
    let mut waiting = addresses.into_iter().take(ADDRESSES).peekable();
    let (sender, receiver) = mpsc::channel();
    let mut under_way = 0;
    let mut first = None;
    let mut next = Instant::now();
    loop {
        let now = Instant::now();
        if interrupt.is_stopped() {
            return Err(ConnectError::Stopped);
        }
        if now >= until {
            return Err(ConnectError::TimedOut);
        }
        if now >= next
            && let Some(address) = waiting.next()
        {
            let sender = sender.clone();
            let left = until - now;
            // If another address was faster, nobody takes this one and it closes.
            spawn(move || drop(sender.send(TcpStream::connect_timeout(&address, left))))?;
            under_way += 1;
            next = now + NEXT_AFTER;
        }
        let more = waiting.peek().is_some();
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
    if interrupt.is_stopped() {
        return Err(ConnectError::Stopped);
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
