//! A call's datagrams through a WebSocket to the server's web address, for networks that block UDP
//! (ADR 0120).

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use duydas_net::tls::ClientConfig;
use duydas_net::websocket::{Code, Connection, Event, Limits};
use duydas_proto::v1::ErrorCode;
use duydas_voice::ice::{TUNNEL_SERVER, tunnel_client};

use super::{Datagram, Shared};
use crate::address::Address;
use crate::secret::Secret;
use crate::server::{Error, Server};
use crate::wire::{Interrupt, Nudge, Wire};

#[cfg(test)]
mod tests;

/// This machine's end, as ICE knows it.
pub(super) const HERE: SocketAddr = tunnel_client(0);
/// Datagrams that may wait to be sent. While the WebSocket is not open yet, they are ICE's checks,
/// which are few.
const QUEUE: usize = 64;
/// The longest datagram that comes, as the server has it for those that it takes.
const LONGEST: usize = 2048;
/// What may wait here, and about as much in the system, before voice is dropped: about two seconds
/// of it.
const UNSENT: usize = 8 * 1024;
/// The same with the answers to the server's pings. One that asks and does not take them is left.
const MOST_UNSENT: usize = 64 * 1024;
/// How long the server may be silent until it is pinged, and how long it may take to answer. It
/// answers a check of ICE every six seconds at most. After 30 seconds without one the call is lost, so
/// a connection that is dead without anybody saying so has to be noticed well before.
const PING_AFTER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 8 });
const ANSWER_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 4 });
/// How long after a WebSocket broke, or did not open, the next is tried.
const AGAIN: Duration = Duration::from_secs(1);

/// The way to the server that is left where UDP is blocked.
#[derive(Clone, Debug)]
pub struct Tunnel {
    /// The server's.
    pub address: Address,
    /// Whom to trust for its certificate.
    pub trust: Arc<ClientConfig>,
    /// What the server gave for this one place in a call.
    pub ticket: Secret,
}

/// The voice thread's end of a tunnel. Once this is dropped, what still waits is sent, as far as an
/// open WebSocket takes it at once, and then that is closed. Nobody waits for it.
pub(super) struct Line {
    /// Taken when this is dropped, which tells the thread that nothing more comes.
    queue: Option<SyncSender<Vec<u8>>>,
    state: Arc<Mutex<State>>,
    interrupt: Interrupt,
    /// The other end, until the tunnel is opened.
    unopened: Option<(Tunnel, Receiver<Vec<u8>>)>,
}

#[derive(Default)]
struct State {
    /// Wakes the thread while a WebSocket is open.
    nudge: Option<Nudge>,
    is_over: bool,
}

impl Line {
    pub(super) fn new(tunnel: Tunnel) -> Self {
        let (queue, waiting) = sync_channel(QUEUE);
        Self {
            queue: Some(queue),
            state: Arc::default(),
            interrupt: Interrupt::new(),
            unopened: Some((tunnel, waiting)),
        }
    }

    pub(super) fn is_opened(&self) -> bool {
        self.unopened.is_none()
    }

    /// Connects to the server, on a thread of its own. From then on, `came` gets what comes, and
    /// `voice` is woken for it.
    pub(super) fn open(&mut self, came: SyncSender<Datagram>, shared: Arc<Shared>, voice: Thread) {
        let Some((tunnel, waiting)) = self.unopened.take() else {
            return;
        };
        let runner = Runner {
            server: Server::new(tunnel.address, tunnel.trust, self.interrupt.clone()),
            ticket: tunnel.ticket,
            interrupt: self.interrupt.clone(),
            state: Arc::clone(&self.state),
            waiting,
            came,
            shared,
            voice,
        };
        // Without the thread the call has no way, which ICE notices.
        let _ = thread::Builder::new()
            .name("voice-web".into())
            .spawn(move || runner.run());
    }

    /// Sends a datagram, now or once the tunnel is open. It is lost if too many wait.
    pub(super) fn send(&self, data: &[u8]) {
        let queue = self.queue.as_ref();
        if queue.is_some_and(|queue| queue.try_send(data.to_vec()).is_ok())
            && let Some(nudge) = &lock(&self.state).nudge
        {
            nudge.wake();
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        // Before the wake, or the thread may look too early and then wait on.
        self.queue = None;
        let mut state = lock(&self.state);
        state.is_over = true;
        match &state.nudge {
            Some(nudge) => nudge.wake(),
            None => self.interrupt.stop(),
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the tunnel's thread runs.
struct Runner {
    server: Server,
    ticket: Secret,
    interrupt: Interrupt,
    state: Arc<Mutex<State>>,
    waiting: Receiver<Vec<u8>>,
    came: SyncSender<Datagram>,
    shared: Arc<Shared>,
    voice: Thread,
}

impl Runner {
    fn run(self) {
        let mut was_open = false;
        loop {
            let mut pause = AGAIN;
            match self.server.voice(&self.ticket) {
                Ok(mut wire) => {
                    if was_open {
                        // It is voice from before the last one broke, and too late by now.
                        while self.waiting.try_recv().is_ok() {}
                    }
                    was_open = true;
                    if !self.set_nudge(Some(wire.nudge())) {
                        return;
                    }
                    self.carry(&mut wire);
                    if !self.set_nudge(None) {
                        return;
                    }
                }
                // The place in the call is gone, and the ticket with it.
                Err(Error::Refused {
                    code: ErrorCode::UNAUTHORIZED,
                    ..
                }) => return,
                Err(Error::Refused {
                    retry_after: Some(wait),
                    ..
                }) => pause = pause.max(wait),
                Err(_) => {}
            }
            if !self.interrupt.pause(pause) {
                return;
            }
        }
    }

    /// Says whether the tunnel is still wanted.
    fn set_nudge(&self, nudge: Option<Nudge>) -> bool {
        let mut state = lock(&self.state);
        state.nudge = nudge;
        !state.is_over
    }

    /// Carries datagrams both ways until the WebSocket ends, or the tunnel is not wanted any more.
    fn carry(&self, wire: &mut Wire) {
        // Without it, more waits in the system before voice is dropped.
        let _ = wire.set_send_buffer(UNSENT as u32);
        let limits = Limits {
            message: LONGEST,
            ping_after: PING_AFTER,
            answer_within: ANSWER_WITHIN,
            ..Limits::default()
        };
        let mut websocket = Connection::client(limits, Instant::now());
        let mut out = Vec::new();
        // With nothing new, what waits is a part of a frame, and no sign that the server is there.
        let mut has_come = true;
        loop {
            let is_over = loop {
                match self.waiting.try_recv() {
                    // Voice that waits longer comes too late for anyone.
                    Ok(_) if wire.unsent() > UNSENT => {}
                    Ok(data) => {
                        let _ = websocket.send_binary(&mut out, &data);
                        flush(wire, &mut out);
                    }
                    Err(TryRecvError::Empty) => break false,
                    Err(TryRecvError::Disconnected) => break true,
                }
            };
            if is_over {
                websocket.close(&mut out, Code::NORMAL, "", Instant::now());
                flush(wire, &mut out);
                return;
            }
            while has_come {
                let received = websocket.receive(wire.input(), Instant::now(), &mut out);
                let Ok((used, event)) = received else {
                    flush(wire, &mut out);
                    return;
                };
                wire.consume(used);
                flush(wire, &mut out);
                match event {
                    Some(Event::Binary(data)) => self.hand_over(data),
                    // The server has nothing to say in words.
                    Some(Event::Text(_)) => {}
                    Some(Event::Close { .. }) => return,
                    None => has_come = false,
                }
            }
            if wire.has_ended() || websocket.closes() || wire.unsent() > MOST_UNSENT {
                return;
            }
            match wire.read(websocket.deadline()) {
                // The answer to a ping may be in it, however late this thread looks.
                Ok(true) => {
                    has_come = true;
                    continue;
                }
                Ok(false) => {}
                Err(_) => return,
            }
            let now = Instant::now();
            if websocket.deadline().is_some_and(|until| until <= now) {
                websocket.time_out(&mut out, now);
                flush(wire, &mut out);
            }
        }
    }

    fn hand_over(&self, data: Vec<u8>) {
        let datagram = Datagram {
            local: HERE,
            from: TUNNEL_SERVER,
            data,
        };
        if self.came.try_send(datagram).is_err() {
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
        }
        self.voice.unpark();
    }
}

fn flush(wire: &mut Wire, out: &mut Vec<u8>) {
    if !out.is_empty() {
        wire.send(out);
        out.clear();
    }
}
