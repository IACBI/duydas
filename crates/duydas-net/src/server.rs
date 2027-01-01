//! The server's event loop (ADR 0058): one thread that accepts connections, reads, writes and
//! keeps the time for all of them.
//!
//! What the connections are about is up to a [`Service`]. The loop calls it when a connection
//! has input, when its time has come and when another thread has a message, and the service
//! answers through the connection's [`Link`]. Nothing in a service may block: what takes long,
//! such as the database or hashing a password, belongs on another thread, which answers through
//! the [`Handle`].
//!
//! The loop keeps connections from harming each other. Each gets one read a turn, however much
//! it sends. What waits to be read or written has a limit, and a peer that does not take what it
//! is sent is dropped after a while.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::mem;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use duydas_sys::poll::{Event, Events, Interest, Poller};
use duydas_sys::tcp;

use timers::{Kind, Timers};

#[cfg(test)]
mod tests;
mod timers;

/// The most read from a connection in one turn.
const READ: usize = 64 * 1024;
/// The most written in one call. Windows takes a write of any size whole, and then nothing until
/// the peer has all of it, which would look as if the peer took nothing.
const WRITE: usize = 64 * 1024;
/// Sockets reported in one turn.
const EVENTS: usize = 1024;
/// Connections accepted in one turn, and messages taken, so that neither holds up the rest.
const ACCEPTS: usize = 64;
const MESSAGES: usize = 1024;
/// How long accepting rests after the system refused to: most often there were no more file
/// descriptors, and the listener would be ready again at once.
const REST: Duration = Duration::from_millis(100);

/// What the connections of a [`Server`] are about.
///
/// The loop's one thread makes every call, so none of them may block.
pub trait Service {
    /// What the service keeps for each connection.
    type Connection;
    /// What other threads send it, through a [`Handle`].
    type Message: Send;

    /// A peer connected. `None` drops the connection at once; to tell the peer why, take it,
    /// [send](Link::send) that and [close](Link::close).
    ///
    /// A peer that says nothing, or vanishes without a word, is not noticed by itself: a
    /// service sets a timer against that.
    fn connected(&mut self, link: &mut Link<'_>, peer: SocketAddr) -> Option<Self::Connection>;

    /// There is input. Says how much of it was used; the rest comes again, in front of what
    /// comes next. It is not called again before that, so it has to use all it can, or
    /// [pause](Link::pause). One that has used some and wants to go on later, so that others
    /// have their turn, pauses and [resumes](Link::resume) at once.
    ///
    /// A peer may send a byte at a time. A service that looks for the end of a long message
    /// remembers how far it has looked, rather than begin again each time.
    fn input(
        &mut self,
        connection: &mut Self::Connection,
        link: &mut Link<'_>,
        input: &[u8],
    ) -> usize;

    /// The peer will send nothing more. It may still be reading.
    ///
    /// A service that does not close the connection here sets a timer: if the peer goes away
    /// while there is nothing to send, nothing tells.
    fn ended(&mut self, connection: &mut Self::Connection, link: &mut Link<'_>) {
        let _ = connection;
        link.close();
    }

    /// The time set with [`Link::set_timer`] has come. It is not set any more.
    fn timer(&mut self, connection: &mut Self::Connection, link: &mut Link<'_>);

    /// There is room again for what [`Link::send`] refused, and at least half of the limit.
    fn room(&mut self, connection: &mut Self::Connection, link: &mut Link<'_>) {
        let _ = (connection, link);
    }

    /// The system took all that was [sent](Link::send), as [`Link::tell_when_sent`] asked to be
    /// told. The peer need not have it yet.
    fn sent(&mut self, connection: &mut Self::Connection, link: &mut Link<'_>) {
        let _ = (connection, link);
    }

    /// Another thread sent a message.
    fn message(
        &mut self,
        connections: &mut Connections<'_, Self::Connection>,
        message: Self::Message,
    );

    /// The server is stopping, and waits [`Options::close_within`] for its connections.
    fn stopping(&mut self, connection: &mut Self::Connection, link: &mut Link<'_>) {
        let _ = connection;
        link.close();
    }

    /// A connection is gone. Every one that [`Self::connected`] took comes here once.
    fn closed(&mut self, id: Id, connection: Self::Connection, why: Closed) {
        let _ = (id, connection, why);
    }

    /// The system refused to accept a connection, or to wait on it, which then is dropped.
    /// Accepting goes on, at the latest a moment later.
    fn accept_failed(&mut self, error: &io::Error) {
        let _ = error;
    }
}

/// Names a connection. No two of a server's connections have the same, one after the other
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(usize);

/// Why a connection is gone.
#[derive(Debug)]
pub enum Closed {
    /// The service closed it, and all that was sent went to the system. The peer closed it too,
    /// or went away.
    Finished,
    /// The service aborted it.
    Aborted,
    /// It failed.
    Failed(io::Error),
    /// The peer did not take what it was sent, or did not close its end, in time.
    TimedOut,
    /// As much as [`Options::unread`] waited, and the service could not use it.
    TooMuchInput,
    /// The server stopped before it was finished.
    Stopped,
}

/// The output does not fit: none of it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

impl fmt::Display for Full {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too much output is waiting for the peer")
    }
}

impl std::error::Error for Full {}

/// The limits of a [`Server`].
///
/// What may wait is for each connection: peers that all take it to the limit multiply it, to
/// 16 GiB with the defaults.
#[derive(Debug, Clone)]
pub struct Options {
    /// Connections at a time. More wait in the system's queue until others close.
    pub connections: usize,
    /// Bytes of input that may wait for a service that cannot use them yet. A message of the
    /// service's protocol has to be shorter. Up to 64 KiB more may be there for a moment.
    pub unread: usize,
    /// Bytes of output that may wait for a peer.
    pub unsent: usize,
    /// How long a peer may take none of the output that waits for it.
    pub stalled: Duration,
    /// How long a peer may take for the output that waits when its connection is closed, however
    /// steadily it takes it: the service no longer watches it then.
    pub finish_within: Duration,
    /// How long a peer may take to close its end, once it was sent everything, and how long all
    /// connections may take when the server stops.
    pub close_within: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connections: 16_384,
            unread: 64 * 1024,
            unsent: 1024 * 1024,
            stalled: Duration::from_secs(30),
            finish_within: Duration::from_secs(5 * 60),
            close_within: Duration::from_secs(10),
        }
    }
}

/// How far a connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    /// The service is done with it: what waits is still written.
    Closing,
    /// All is written, and the peer knows. What it still sends is thrown away: closing while
    /// there is something unread resets the connection, and the peer may lose the end of what it
    /// was sent.
    Lingering,
    Aborted,
}

/// A connection's socket and what waits on it.
#[derive(Debug)]
struct Io {
    id: usize,
    socket: TcpStream,
    phase: Phase,
    interest: Interest,
    /// Input the service has not used.
    unread: Vec<u8>,
    paused: bool,
    /// The service is to be told once nothing waits any more.
    tells: bool,
    /// The service went on after a pause, and has not seen `unread` since.
    resumed: bool,
    /// The peer stopped sending.
    ended: bool,
    /// Output, of which the first `sent` bytes are written.
    unsent: Vec<u8>,
    sent: usize,
    /// Output of this length was refused, so the service is told once there is room for it.
    refused: Option<usize>,
    timer: Option<Instant>,
    guard: Option<Instant>,
    /// When the output has to be gone, once the service closed the connection.
    deadline: Option<Instant>,
    /// Something was written since this was last looked at.
    progress: bool,
    /// The turn in which it was last written to make room.
    flushed: u64,
    /// The turn in which the service was last called back for room or after a pause.
    called: u64,
    /// It is in [`Server::again`].
    queued: bool,
    /// It is in [`Core::touched`].
    touched: bool,
}

impl Io {
    fn waiting(&self) -> usize {
        self.unsent.len() - self.sent
    }

    /// Whether the service waits to hear that everything was sent, and it was.
    fn all_sent(&self) -> bool {
        self.tells && self.phase == Phase::Open && self.waiting() == 0
    }

    /// Whether there is room for what was refused.
    fn has_room(&self, limit: usize) -> bool {
        self.refused
            .is_some_and(|wanted| self.waiting() <= (limit / 2).min(limit - wanted))
    }

    /// Writes what the system takes.
    fn flush(&mut self) -> io::Result<()> {
        while self.sent < self.unsent.len() {
            let end = self.unsent.len().min(self.sent + WRITE);
            match self.socket.write(&self.unsent[self.sent..end]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    self.sent += written;
                    self.progress = true;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if self.sent == self.unsent.len() {
            // Given back: thousands of idle connections would each keep a buffer.
            self.unsent = Vec::new();
            self.sent = 0;
        }
        Ok(())
    }
}

/// What the loop and the links share.
#[derive(Debug)]
struct Core {
    poller: Arc<Poller>,
    timers: Timers,
    /// When this turn began, and how many there were with it.
    now: Instant,
    turn: u64,
    options: Options,
    /// Connections the service had in its hands through [`Connections`].
    touched: Vec<usize>,
}

impl Core {
    /// The time so long after this turn began, or `None` if that is never.
    fn after(&self, duration: Duration) -> Option<Instant> {
        self.now.checked_add(duration)
    }
}

/// A connection, as its service acts on it. What is sent goes out once the service
/// returns, or before that when more waits than may.
#[derive(Debug)]
pub struct Link<'a> {
    io: &'a mut Io,
    core: &'a mut Core,
}

impl Link<'_> {
    /// The connection's name.
    #[must_use]
    pub fn id(&self) -> Id {
        Id(self.io.id)
    }

    /// The time, as of the start of this turn of the loop.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.core.now
    }

    /// Sends all of `output`, after what was sent before. On a connection that is closing it
    /// does nothing.
    ///
    /// # Errors
    /// [`Full`] if it does not fit in what may wait for the peer ([`Options::unsent`]), and then
    /// none of it is sent. [`Service::room`] is called once there is room, though not for what
    /// is longer than the limit, which never fits.
    pub fn send(&mut self, output: &[u8]) -> Result<(), Full> {
        if self.io.phase != Phase::Open {
            return Ok(());
        }
        let limit = self.core.options.unsent;
        if output.len() > limit.saturating_sub(self.io.waiting()) {
            // The peer may be fast, and the output of one turn much. Once a turn, as a service may
            // go on until it is refused. An error comes again when the rest is written.
            if mem::replace(&mut self.io.flushed, self.core.turn) != self.core.turn {
                let _ = self.io.flush();
            }
        }
        if output.len() > limit.saturating_sub(self.io.waiting()) {
            if output.len() <= limit {
                self.io.refused = self.io.refused.max(Some(output.len()));
            }
            return Err(Full);
        }
        if self.io.sent > 0 && self.io.sent >= self.io.unsent.len() / 2 {
            self.io.unsent.drain(..self.io.sent);
            self.io.sent = 0;
        }
        self.io.unsent.extend_from_slice(output);
        Ok(())
    }

    /// Bytes that wait for the peer.
    #[must_use]
    pub fn unsent(&self) -> usize {
        self.io.waiting()
    }

    /// Gives the system now what waits for the peer, and not only once the turn is over. For whoever
    /// wants to know from [`Self::unsent`] whether the peer is behind.
    pub fn flush(&mut self) {
        if matches!(self.io.phase, Phase::Open | Phase::Closing) {
            // An error comes again when the rest is written.
            let _ = self.io.flush();
        }
    }

    /// Has the system take only about so many bytes that the peer has not received yet. For what is of
    /// no use when it comes late: [`Self::unsent`] tells sooner then that the peer is behind.
    ///
    /// # Errors
    /// The system's.
    pub fn set_send_buffer(&mut self, bytes: u32) -> io::Result<()> {
        tcp::set_send_buffer(&self.io.socket, bytes)
    }

    /// Calls [`Service::sent`] once, as soon as nothing waits for the peer. If nothing does now,
    /// that is after the service returns.
    pub fn tell_when_sent(&mut self) {
        self.io.tells = true;
    }

    /// Calls [`Service::timer`] at this time, instead of any set before, or not at all.
    pub fn set_timer(&mut self, at: Option<Instant>) {
        if self.io.phase == Phase::Open {
            let Io { id, timer, .. } = &mut *self.io;
            self.core.timers.set(*id, Kind::Service, timer, at);
        }
    }

    /// Reads nothing more from the peer until [`Self::resume`], so that it has to wait.
    ///
    /// A service that pauses sets a timer, or knows that something else will wake it: if the
    /// peer goes away meanwhile, nothing tells.
    pub fn pause(&mut self) {
        self.io.paused = true;
        self.io.resumed = false;
    }

    /// Reads again. Input that the service has not used comes again by itself, unless it was
    /// offered in this very call and none of it used: then only more input can help.
    pub fn resume(&mut self) {
        self.io.resumed |= self.io.paused;
        self.io.paused = false;
    }

    /// Closes the connection once the peer was sent what waits for it. It has to take some of it
    /// all the time ([`Options::stalled`]), and all of it in [`Options::finish_within`]. The
    /// service hears nothing more of it until [`Service::closed`].
    pub fn close(&mut self) {
        if self.io.phase == Phase::Open {
            self.set_timer(None);
            self.io.phase = Phase::Closing;
            self.io.unread = Vec::new();
            self.io.deadline = self.core.after(self.core.options.finish_within);
        }
    }

    /// Drops the connection as it is. What the system has is still delivered, but what
    /// [waits](Self::unsent) is lost.
    pub fn abort(&mut self) {
        self.set_timer(None);
        self.io.phase = Phase::Aborted;
    }

    fn guard(&mut self, at: Option<Instant>) {
        let Io { id, guard, .. } = &mut *self.io;
        self.core.timers.set(*id, Kind::Guard, guard, at);
    }
}

#[derive(Debug)]
struct Slot<C> {
    io: Io,
    connection: C,
}

/// A server's connections, for a service that has a message for some of them.
#[derive(Debug)]
pub struct Connections<'a, C> {
    slots: &'a mut HashMap<usize, Slot<C>>,
    core: &'a mut Core,
}

impl<C> Connections<'_, C> {
    /// A connection, unless it is closed or closing.
    pub fn get(&mut self, id: Id) -> Option<(&mut C, Link<'_>)> {
        let slot = self.slots.get_mut(&id.0)?;
        if slot.io.phase != Phase::Open {
            return None;
        }
        if !mem::replace(&mut slot.io.touched, true) {
            self.core.touched.push(id.0);
        }
        let link = Link {
            io: &mut slot.io,
            core: self.core,
        };
        Some((&mut slot.connection, link))
    }

    /// A connection that is [closing](Link::close), to see what its peer still has to take, or to
    /// [drop](Link::abort) it sooner.
    pub fn closing(&mut self, id: Id) -> Option<Link<'_>> {
        let slot = self.slots.get_mut(&id.0)?;
        if !matches!(slot.io.phase, Phase::Closing | Phase::Lingering) {
            return None;
        }
        if !mem::replace(&mut slot.io.touched, true) {
            self.core.touched.push(id.0);
        }
        Some(Link {
            io: &mut slot.io,
            core: self.core,
        })
    }
}

enum Command<M> {
    Message(M),
    Stop,
}

/// Reaches a [`Server`] from other threads.
pub struct Handle<M> {
    commands: Sender<Command<M>>,
    poller: Arc<Poller>,
}

impl<M> Handle<M> {
    /// Sends the service a message. They arrive in order, except that those sent after
    /// [`Self::stop`] may not arrive at all.
    ///
    /// Nothing limits how many wait, so whoever sends has to: as many as there are requests under
    /// way, for example.
    ///
    /// # Errors
    /// The message, if the server is gone.
    pub fn send(&self, message: M) -> Result<(), M> {
        self.command(Command::Message(message))
            .map_err(|command| match command {
                Command::Message(message) => message,
                Command::Stop => unreachable!("a message comes back as one"),
            })
    }

    /// Stops the server: it accepts nothing more, and [`Server::run`] returns once the
    /// connections are closed, or after [`Options::close_within`].
    pub fn stop(&self) {
        let _ = self.command(Command::Stop);
    }

    fn command(&self, command: Command<M>) -> Result<(), Command<M>> {
        self.commands.send(command).map_err(|error| error.0)?;
        // A wake that fails delays the message until the loop's next turn, and no more.
        let _ = self.poller.wake();
        Ok(())
    }
}

impl<M> Clone for Handle<M> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            poller: Arc::clone(&self.poller),
        }
    }
}

impl<M> fmt::Debug for Handle<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle").finish_non_exhaustive()
    }
}

/// The event loop, with the service it runs.
pub struct Server<S: Service> {
    service: S,
    /// Their keys are their places here.
    listeners: Vec<TcpListener>,
    slots: HashMap<usize, Slot<S::Connection>>,
    core: Core,
    next_id: usize,
    commands: Receiver<Command<S::Message>>,
    handle: Handle<S::Message>,
    /// Whether the listeners are waited on.
    accepting: bool,
    /// Until when accepting rests.
    rest: Option<Instant>,
    stopping: bool,
    /// When to give up on the connections, once the server is stopping.
    stop: Option<Instant>,
    /// Connections to see to again in the next turn, without waiting.
    again: Vec<usize>,
    /// There are messages that the last turn did not get to.
    more: bool,
    buffer: Box<[u8]>,
    events: Events,
    /// Empty between turns, and kept for their memory.
    found: Vec<Event>,
    due: Vec<(Instant, usize, Kind)>,
}

impl<S: Service> fmt::Debug for Server<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("listeners", &self.listeners)
            .field("connections", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl<S: Service> Server<S> {
    /// A server that will accept connections from these listeners.
    ///
    /// # Errors
    /// The system's, and [`io::ErrorKind::Unsupported`] on Windows before 11 or Server 2022.
    pub fn new(listeners: Vec<TcpListener>, service: S, options: Options) -> io::Result<Self> {
        let poller = Arc::new(Poller::new()?);
        for (key, listener) in listeners.iter().enumerate() {
            listener.set_nonblocking(true)?;
            poller.add(listener, key, Interest::READ)?;
        }
        let (sender, commands) = channel();
        let handle = Handle {
            commands: sender,
            poller: Arc::clone(&poller),
        };
        Ok(Self {
            service,
            next_id: listeners.len(),
            listeners,
            slots: HashMap::new(),
            core: Core {
                poller,
                timers: Timers::default(),
                now: Instant::now(),
                turn: 0,
                options,
                touched: Vec::new(),
            },
            commands,
            handle,
            accepting: true,
            rest: None,
            stopping: false,
            stop: None,
            again: Vec::new(),
            more: false,
            buffer: vec![0; READ].into_boxed_slice(),
            events: Events::with_capacity(EVENTS),
            found: Vec::new(),
            due: Vec::new(),
        })
    }

    /// For other threads to reach the service.
    #[must_use]
    pub fn handle(&self) -> Handle<S::Message> {
        self.handle.clone()
    }

    /// Serves until [`Handle::stop`], and gives the service back.
    ///
    /// # Errors
    /// The system's, from waiting. What goes wrong with one connection ends that one only.
    pub fn run(mut self) -> io::Result<S> {
        while self.turn()? {}
        Ok(self.service)
    }

    /// Waits for something to do, and does it. Says whether the server goes on.
    fn turn(&mut self) -> io::Result<bool> {
        let timeout = if self.more || !self.again.is_empty() {
            Some(Duration::ZERO)
        } else {
            self.wake_at()
                .map(|at| at.saturating_duration_since(Instant::now()))
        };
        self.core.poller.wait(&mut self.events, timeout)?;
        self.core.now = Instant::now();
        self.core.turn += 1;

        for id in mem::take(&mut self.again) {
            if let Some(slot) = self.slots.get_mut(&id) {
                slot.io.queued = false;
                self.settle(id);
            }
        }
        let mut found = mem::take(&mut self.found);
        found.extend(self.events.iter());
        for event in found.drain(..) {
            self.event(event);
        }
        self.found = found;
        self.more = self.take_commands();
        let mut due = mem::take(&mut self.due);
        self.core.timers.take_due(self.core.now, &mut due);
        for (at, id, kind) in due.drain(..) {
            self.time(at, id, kind);
        }
        self.due = due;

        let late = self.stop.is_some_and(|give_up| give_up <= self.core.now);
        if self.stopping && (late || self.slots.is_empty()) {
            let left: Vec<usize> = self.slots.keys().copied().collect();
            for id in left {
                self.remove(id, Closed::Stopped);
            }
            return Ok(false);
        }
        self.accept_or_rest();
        Ok(true)
    }

    /// When the next turn has to come, if nothing else happens.
    fn wake_at(&self) -> Option<Instant> {
        let timers = self.core.timers.next();
        timers.into_iter().chain(self.rest).chain(self.stop).min()
    }

    fn event(&mut self, event: Event) {
        if event.key < self.listeners.len() {
            self.accept(event.key);
            return;
        }
        if event.readable {
            self.read(event.key);
        }
        self.settle(event.key);
    }

    fn accept(&mut self, listener: usize) {
        for _ in 0..ACCEPTS {
            if self.slots.len() >= self.core.options.connections || self.stopping {
                return;
            }
            match self.listeners[listener].accept() {
                Ok((socket, peer)) => self.welcome(socket, peer),
                Err(error) => match error.kind() {
                    io::ErrorKind::WouldBlock => return,
                    // That connection's error, not the listener's.
                    io::ErrorKind::Interrupted
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::ConnectionReset => {}
                    _ => {
                        self.rest = self.core.after(REST);
                        self.service.accept_failed(&error);
                        return;
                    }
                },
            }
        }
    }

    fn welcome(&mut self, socket: TcpStream, peer: SocketAddr) {
        let id = self.next_id;
        // Where keys are 32 bits they may run out, and then none is used that is still in use.
        self.next_id = id
            .checked_add(1)
            .filter(|next| *next < usize::MAX)
            .unwrap_or(self.listeners.len());
        if self.slots.contains_key(&id) {
            return;
        }
        // Small messages go at once: the loop already joins what a service sends in one call.
        // It fails where the peer is gone again, which reading will tell.
        let _ = socket.set_nodelay(true);
        let added = socket
            .set_nonblocking(true)
            .and_then(|()| self.core.poller.add(&socket, id, Interest::READ));
        if let Err(error) = added {
            self.service.accept_failed(&error);
            return;
        }
        let mut io = Io {
            id,
            socket,
            phase: Phase::Open,
            interest: Interest::READ,
            unread: Vec::new(),
            paused: false,
            tells: false,
            resumed: false,
            ended: false,
            unsent: Vec::new(),
            sent: 0,
            refused: None,
            timer: None,
            guard: None,
            deadline: None,
            progress: false,
            flushed: 0,
            called: 0,
            queued: false,
            touched: false,
        };
        let mut link = Link {
            io: &mut io,
            core: &mut self.core,
        };
        match self.service.connected(&mut link, peer) {
            Some(connection) => {
                self.slots.insert(id, Slot { io, connection });
                self.settle(id);
            }
            None => forget(&mut self.core, &mut io),
        }
    }

    /// Reads once, and gives the service what came.
    fn read(&mut self, id: usize) {
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        let io = &mut slot.io;
        let lingers = io.phase == Phase::Lingering;
        // What the service was not offered since a pause comes before anything new.
        let waits = io.paused || io.resumed || io.phase != Phase::Open;
        if io.ended || (waits && !lingers) {
            return;
        }
        let count = match io.socket.read(&mut self.buffer) {
            Ok(count) => count,
            Err(error) => match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => return,
                _ if lingers => return self.remove(id, Closed::Finished),
                _ => return self.remove(id, Closed::Failed(error)),
            },
        };
        if count == 0 {
            io.ended = true;
            if !lingers {
                let mut link = Link {
                    io,
                    core: &mut self.core,
                };
                self.service.ended(&mut slot.connection, &mut link);
            }
        } else if lingers {
            // Thrown away.
        } else if io.unread.is_empty() {
            let mut link = Link {
                io,
                core: &mut self.core,
            };
            let input = &self.buffer[..count];
            let used = self.service.input(&mut slot.connection, &mut link, input);
            if io.phase == Phase::Open {
                io.unread.extend_from_slice(&input[used.min(count)..]);
            }
            // It would be offered the same for ever, and nothing more read.
            io.resumed &= used > 0;
            self.check_unread(id);
        } else {
            io.unread.extend_from_slice(&self.buffer[..count]);
            self.offer(id);
        }
    }

    /// Gives the service what it has not used yet.
    fn offer(&mut self, id: usize) {
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        let mut input = mem::take(&mut slot.io.unread);
        let mut link = Link {
            io: &mut slot.io,
            core: &mut self.core,
        };
        let used = self.service.input(&mut slot.connection, &mut link, &input);
        if slot.io.phase == Phase::Open && used < input.len() {
            input.drain(..used);
            input.shrink_to(2 * input.len());
            slot.io.unread = input;
        }
        slot.io.resumed &= used > 0;
        self.check_unread(id);
    }

    /// Ends a connection that sends something too long for the service to use.
    fn check_unread(&mut self, id: usize) {
        let limit = self.core.options.unread;
        let stuck = self.slots.get(&id).is_some_and(|slot| {
            let io = &slot.io;
            io.phase == Phase::Open && !io.paused && !io.resumed && io.unread.len() >= limit
        });
        if stuck {
            self.remove(id, Closed::TooMuchInput);
        }
    }

    /// Says whether there are more.
    fn take_commands(&mut self) -> bool {
        let mut more = true;
        for _ in 0..MESSAGES {
            match self.commands.try_recv() {
                Ok(Command::Message(message)) => {
                    let mut connections = Connections {
                        slots: &mut self.slots,
                        core: &mut self.core,
                    };
                    self.service.message(&mut connections, message);
                }
                Ok(Command::Stop) => self.begin_to_stop(),
                // Never disconnected: this end has a handle too.
                Err(_) => {
                    more = false;
                    break;
                }
            }
        }
        for id in mem::take(&mut self.core.touched) {
            if let Some(slot) = self.slots.get_mut(&id) {
                slot.io.touched = false;
                self.settle(id);
            }
        }
        more
    }

    fn begin_to_stop(&mut self) {
        if mem::replace(&mut self.stopping, true) {
            return;
        }
        self.stop = self.core.after(self.core.options.close_within);
        let open: Vec<usize> = self.slots.keys().copied().collect();
        for id in open {
            if let Some(slot) = self.slots.get_mut(&id)
                && slot.io.phase == Phase::Open
            {
                let mut link = Link {
                    io: &mut slot.io,
                    core: &mut self.core,
                };
                self.service.stopping(&mut slot.connection, &mut link);
                self.settle(id);
            }
        }
    }

    /// A time that was set has come.
    fn time(&mut self, at: Instant, id: usize, kind: Kind) {
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        match kind {
            Kind::Guard => {
                // The system may have room before it says so: Linux does once a third of its
                // buffer is free, which can take a slow peer longer than it may stall.
                self.settle(id);
                let guard = self.slots.get(&id).and_then(|slot| slot.io.guard);
                if guard == Some(at) {
                    self.remove(id, Closed::TimedOut);
                }
            }
            Kind::Service => {
                // Unless it was changed in this very turn.
                if slot.io.timer != Some(at) {
                    return;
                }
                slot.io.timer = None;
                let mut link = Link {
                    io: &mut slot.io,
                    core: &mut self.core,
                };
                self.service.timer(&mut slot.connection, &mut link);
                self.settle(id);
            }
        }
    }

    /// Does what has to follow whatever happened to a connection: writes, calls the service back
    /// for what it waits for, closes, and waits for what is needed next.
    fn settle(&mut self, id: usize) {
        if let Err(closed) = self.try_settle(id) {
            self.remove(id, closed);
        }
    }

    fn try_settle(&mut self, id: usize) -> Result<(), Closed> {
        self.write(id)?;
        let Some(slot) = self.slots.get_mut(&id) else {
            return Ok(());
        };
        let limit = self.core.options.unsent;
        // Once a turn, so that one connection which always has more does not hold up the rest.
        let mut called = false;
        let first = slot.io.called != self.core.turn;
        if first && slot.io.phase == Phase::Open && slot.io.has_room(limit) {
            slot.io.refused = None;
            let mut link = Link {
                io: &mut slot.io,
                core: &mut self.core,
            };
            self.service.room(&mut slot.connection, &mut link);
            called = true;
        }
        if first && slot.io.all_sent() {
            slot.io.tells = false;
            let mut link = Link {
                io: &mut slot.io,
                core: &mut self.core,
            };
            self.service.sent(&mut slot.connection, &mut link);
            called = true;
        }
        if first && slot.io.phase == Phase::Open && mem::take(&mut slot.io.resumed) {
            if !slot.io.unread.is_empty() {
                self.offer(id);
            }
            called = true;
        }
        if called {
            self.write(id)?;
        }
        let Some(slot) = self.slots.get_mut(&id) else {
            return Ok(());
        };
        let io = &mut slot.io;
        if called {
            io.called = self.core.turn;
        }
        if io.phase == Phase::Closing && io.waiting() == 0 {
            if io.ended || io.socket.shutdown(Shutdown::Write).is_err() {
                return Err(Closed::Finished);
            }
            io.phase = Phase::Lingering;
            let at = self.core.after(self.core.options.close_within);
            let mut link = Link {
                io: &mut *io,
                core: &mut self.core,
            };
            link.guard(at);
        }
        if io.phase == Phase::Lingering && io.ended {
            return Err(Closed::Finished);
        }
        let more = io.phase == Phase::Open && (io.has_room(limit) || io.all_sent() || io.resumed);
        if more && !mem::replace(&mut io.queued, true) {
            self.again.push(id);
        }
        let interest = Interest {
            readable: !io.ended
                && match io.phase {
                    Phase::Open => !io.paused,
                    phase => phase == Phase::Lingering,
                },
            writable: io.waiting() > 0,
        };
        if interest != io.interest {
            self.core
                .poller
                .modify(&io.socket, id, interest)
                .map_err(Closed::Failed)?;
            io.interest = interest;
        }
        Ok(())
    }

    /// Writes what the peer takes, and watches that it takes some in time.
    fn write(&mut self, id: usize) -> Result<(), Closed> {
        let Some(slot) = self.slots.get_mut(&id) else {
            return Ok(());
        };
        let io = &mut slot.io;
        if io.phase == Phase::Aborted {
            return Err(Closed::Aborted);
        }
        io.flush().map_err(Closed::Failed)?;
        let progress = mem::take(&mut io.progress);
        if io.phase != Phase::Lingering {
            let at = if io.waiting() == 0 {
                None
            } else {
                let stalled = if progress || io.guard.is_none() {
                    self.core.after(self.core.options.stalled)
                } else {
                    io.guard
                };
                stalled.into_iter().chain(io.deadline).min()
            };
            let mut link = Link {
                io,
                core: &mut self.core,
            };
            link.guard(at);
        }
        Ok(())
    }

    fn remove(&mut self, id: usize, why: Closed) {
        if let Some(Slot { mut io, connection }) = self.slots.remove(&id) {
            forget(&mut self.core, &mut io);
            drop(io);
            self.service.closed(Id(id), connection, why);
        }
    }

    /// Waits on the listeners only while there may be more connections.
    fn accept_or_rest(&mut self) {
        if self.rest.is_some_and(|until| until <= self.core.now) {
            self.rest = None;
        }
        let accepting = !self.stopping
            && self.rest.is_none()
            && self.slots.len() < self.core.options.connections;
        if accepting != self.accepting {
            let interest = if accepting {
                Interest::READ
            } else {
                Interest::NONE
            };
            if let Err(error) = self.listen(interest) {
                if accepting {
                    // Some of them may be waited on already.
                    let _ = self.listen(Interest::NONE);
                }
                self.rest = self.core.after(REST);
                self.service.accept_failed(&error);
                return;
            }
            self.accepting = accepting;
        }
    }

    /// Changes what every listener is waited on for, and gives the first error.
    fn listen(&self, interest: Interest) -> io::Result<()> {
        let mut result = Ok(());
        for (key, listener) in self.listeners.iter().enumerate() {
            result = result.and(self.core.poller.modify(listener, key, interest));
        }
        result
    }
}

/// Takes a connection out of everything that knows it by its key.
fn forget(core: &mut Core, io: &mut Io) {
    core.timers.set(io.id, Kind::Service, &mut io.timer, None);
    core.timers.set(io.id, Kind::Guard, &mut io.guard, None);
    let _ = core.poller.remove(&io.socket);
}
