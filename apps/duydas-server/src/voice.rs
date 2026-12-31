//! The thread that runs the voice of all calls (ADR 0115): its sockets, and the [`Sfu`] behind
//! them.
//!
//! The gateway decides who has a place, and tells this thread with a `Command`. It answers with
//! `News`. Neither waits for the other.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use duydas_sys::poll::{Events, Interest, Poller};
use duydas_sys::udp;
use duydas_voice::dtls::{Certificate, FINGERPRINT};
use duydas_voice::ice::{Credentials, TUNNEL_SERVER, tunnel_client, tunnel_number};

use crate::sfu::{Event, JoinError, Options, PeerId, Place, Sfu};

#[cfg(test)]
mod tests;

/// No UDP payload is longer, so none is cut short, which Windows reports as an error.
const DATAGRAM: usize = 65_535;
/// Datagrams that are taken from a socket before the others have their turn.
const BATCH: usize = 64;
/// How often the gateway is to look whether those in the calls may still be there.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// Datagrams for tunnels that may wait for the event loop. More are dropped, as a network would.
const MOST_WAITING: usize = 1024;
/// How long to wait if the system does not let this thread wait on its sockets.
const PAUSE: Duration = Duration::from_millis(20);

/// Something for this thread to do. A place has a number that the gateway gives it.
#[derive(Debug)]
pub(crate) enum Command {
    Join {
        number: u64,
        room: u64,
        client: Credentials,
        fingerprint: [u8; FINGERPRINT],
        may_speak: bool,
    },
    MaySpeak(u64, bool),
    Leave(u64),
    /// A datagram that came through the place's tunnel (ADR 0120).
    Tunnelled(u64, Vec<u8>),
}

/// What became of a place.
#[derive(Debug)]
pub(crate) enum News {
    Joined(u64, Box<Result<Place, JoinError>>),
    /// Its voice has a way to the server.
    Connected(u64),
    /// It has none, or not any more. The place is gone.
    Gone(u64),
    /// A datagram that is to go through the place's tunnel, if it has one.
    Tunnel(u64, Datagram),
    /// It is time to look who may still be there. This comes as long as anyone is.
    Look,
    /// The thread has ended.
    Over,
}

/// A datagram that waits for the event loop.
pub(crate) struct Datagram {
    data: Vec<u8>,
    /// How many do, with this one.
    waiting: Arc<AtomicUsize>,
}

impl Datagram {
    /// None if too many wait already.
    pub(crate) fn new(data: &[u8], waiting: &Arc<AtomicUsize>) -> Option<Self> {
        if waiting.fetch_add(1, Ordering::Relaxed) >= MOST_WAITING {
            waiting.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Self {
            data: data.to_vec(),
            waiting: Arc::clone(waiting),
        })
    }

    pub(crate) fn data(&self) -> &[u8] {
        &self.data
    }
}

impl fmt::Debug for Datagram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Datagram({} bytes)", self.data.len())
    }
}

impl Drop for Datagram {
    fn drop(&mut self) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Where clients reach the server's voice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addresses {
    /// What they are told: at most one address of each family.
    pub public: Vec<SocketAddr>,
    /// Where the sockets are opened, one for each public address and of its family. Without it, that
    /// is the public address if the machine has it, so that answers come from there also if it has
    /// others. If it does not, as behind a NAT, it is the same port on all addresses.
    pub local: Option<Vec<SocketAddr>>,
}

/// What the server needs for voice.
#[derive(Debug)]
pub struct Calls {
    pub sockets: Sockets,
    /// How many can be in one call, and in all of them.
    pub most_in_call: u32,
    pub most: u32,
}

/// The sockets for the voice, open and not used yet.
#[derive(Debug)]
pub struct Sockets(Vec<Socket>);

#[derive(Debug)]
struct Socket {
    /// What clients call it.
    public: SocketAddr,
    socket: UdpSocket,
}

impl Sockets {
    /// Opens them.
    ///
    /// # Errors
    ///
    /// The address that cannot be used, with the system's error.
    pub fn open(addresses: &Addresses) -> Result<Self, (SocketAddr, io::Error)> {
        let open = |(at, public): (usize, &SocketAddr)| {
            let (local, socket) = match &addresses.local {
                Some(local) => (local[at], bind(local[at])),
                None => match bind(*public) {
                    Err(error) if error.kind() == io::ErrorKind::AddrNotAvailable => {
                        let any = match public {
                            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
                        };
                        let any = SocketAddr::new(any, public.port());
                        (any, bind(any))
                    }
                    bound => (*public, bound),
                },
            };
            Ok(Socket {
                public: *public,
                socket: socket.map_err(|error| (local, error))?,
            })
        };
        let all = addresses.public.iter().enumerate();
        all.map(open).collect::<Result<_, _>>().map(Self)
    }
}

fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = match address {
        SocketAddr::V4(address) => UdpSocket::bind(address),
        // Or it would take the port of IPv4 too on some systems, which has its own socket.
        SocketAddr::V6(address) => udp::bind_v6(address),
    }?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

/// The voice thread. It ends when this is dropped. Whoever is still in a call then hears of it from
/// the gateway.
pub(crate) struct Voice {
    commands: Option<Sender<Command>>,
    poller: Arc<Poller>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for Voice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Voice").finish_non_exhaustive()
    }
}

impl Voice {
    /// Starts it. `tell` is called on the thread, and has to return quickly.
    pub(crate) fn start(calls: Calls, tell: impl FnMut(News) + Send + 'static) -> io::Result<Self> {
        let Calls {
            sockets,
            most_in_call,
            most,
        } = calls;
        let certificate = Certificate::generate().map_err(io::Error::other)?;
        let options = Options {
            hosts: (sockets.0.iter().map(|socket| socket.public))
                .chain([TUNNEL_SERVER])
                .collect(),
            most_in_room: most_in_call as usize,
            most: most as usize,
        };
        let poller = Arc::new(Poller::new()?);
        for (key, Socket { socket, .. }) in sockets.0.iter().enumerate() {
            poller.add(socket, key, Interest::READ)?;
        }
        let (commands, commanded) = channel();
        let runner = Runner {
            sfu: Sfu::new(Arc::new(certificate), options),
            sockets: sockets.0,
            poller: Arc::clone(&poller),
            commands: commanded,
            places: HashMap::new(),
            numbers: HashMap::new(),
            look_at: None,
            waiting: Arc::default(),
            tell: Tell(tell),
        };
        let thread = thread::Builder::new()
            .name("voice".into())
            .spawn(move || runner.run())?;
        Ok(Self {
            commands: Some(commands),
            poller,
            thread: Some(thread),
        })
    }

    pub(crate) fn command(&self, command: Command) {
        if let Some(commands) = &self.commands {
            // If the thread has ended, it has said so.
            let _ = commands.send(command);
            let _ = self.poller.wake();
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.commands = None;
        let _ = self.poller.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Says that the thread is over, however it ends.
struct Tell<F: FnMut(News)>(F);

impl<F: FnMut(News)> Drop for Tell<F> {
    fn drop(&mut self) {
        (self.0)(News::Over);
    }
}

struct Runner<F: FnMut(News)> {
    sfu: Sfu,
    sockets: Vec<Socket>,
    poller: Arc<Poller>,
    commands: Receiver<Command>,
    places: HashMap<u64, PeerId>,
    numbers: HashMap<PeerId, u64>,
    look_at: Option<Instant>,
    /// Datagrams for tunnels that the event loop did not take yet.
    waiting: Arc<AtomicUsize>,
    tell: Tell<F>,
}

impl<F: FnMut(News)> Runner<F> {
    fn run(mut self) {
        let mut events = Events::with_capacity(self.sockets.len() + 1);
        let mut buffer = vec![0; DATAGRAM];
        loop {
            let next = self
                .sfu
                .poll_timeout()
                .into_iter()
                .chain(self.look_at)
                .min();
            let wait = next.map(|at| at.saturating_duration_since(Instant::now()));
            if self.poller.wait(&mut events, wait).is_err() {
                thread::sleep(PAUSE);
            }
            // Whoever is to go is gone before what they say is looked at.
            if !self.obey() {
                break;
            }
            self.receive(&mut buffer);
            let now = Instant::now();
            if self.sfu.poll_timeout().is_some_and(|at| at <= now) {
                let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                self.sfu.handle_timeout(now, send);
            }
            self.pass_events_on();
            self.look(now);
        }
    }

    /// Whether the thread is to go on.
    fn obey(&mut self) -> bool {
        loop {
            let command = match self.commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            let now = Instant::now();
            match command {
                Command::Join {
                    number,
                    room,
                    client,
                    fingerprint,
                    may_speak,
                } => {
                    let joined = self.sfu.join(now, room, &client, &fingerprint);
                    if let Ok(place) = &joined {
                        let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                        self.sfu.set_may_speak(now, place.peer, may_speak, send);
                        self.places.insert(number, place.peer);
                        self.numbers.insert(place.peer, number);
                    }
                    (self.tell.0)(News::Joined(number, Box::new(joined)));
                }
                Command::MaySpeak(number, may_speak) => {
                    if let Some(id) = self.places.get(&number) {
                        let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                        self.sfu.set_may_speak(now, *id, may_speak, send);
                    }
                }
                Command::Leave(number) => {
                    if let Some(id) = self.places.remove(&number) {
                        self.numbers.remove(&id);
                        let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                        self.sfu.leave(now, id, send);
                    }
                }
                Command::Tunnelled(number, data) => {
                    let from = tunnel_client(number);
                    let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                    self.sfu.receive(now, TUNNEL_SERVER, from, &data, send);
                }
            }
        }
    }

    fn receive(&mut self, buffer: &mut [u8]) {
        for at in 0..self.sockets.len() {
            let Socket { public, socket } = &self.sockets[at];
            for _ in 0..BATCH {
                let (length, from) = match socket.recv_from(buffer) {
                    Ok(datagram) => datagram,
                    // Windows tells of an ICMP error to an earlier datagram as the first.
                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => continue,
                    Err(_) => break,
                };
                let (now, data) = (Instant::now(), &buffer[..length]);
                let send = &mut sender(&self.sockets, &self.waiting, &mut self.tell.0);
                self.sfu.receive(now, *public, from, data, send);
            }
        }
    }

    fn pass_events_on(&mut self) {
        while let Some(event) = self.sfu.poll_event() {
            match event {
                Event::Connected(id) => {
                    if let Some(number) = self.numbers.get(&id) {
                        (self.tell.0)(News::Connected(*number));
                    }
                }
                Event::Gone(id, _) => {
                    if let Some(number) = self.numbers.remove(&id) {
                        self.places.remove(&number);
                        (self.tell.0)(News::Gone(number));
                    }
                }
            }
        }
    }

    fn look(&mut self, now: Instant) {
        if self.places.is_empty() {
            self.look_at = None;
        } else if self.look_at.is_none_or(|at| at <= now) {
            if self.look_at.is_some() {
                (self.tell.0)(News::Look);
            }
            self.look_at = Some(now + LOOK_EVERY);
        }
    }
}

/// Sends from the socket that has this public address, or through a tunnel. What the system does not
/// take now is lost, as anything may be on a network.
fn sender(
    sockets: &[Socket],
    waiting: &Arc<AtomicUsize>,
    tell: &mut impl FnMut(News),
) -> impl FnMut(SocketAddr, SocketAddr, &[u8]) {
    move |host, to, data| {
        if host == TUNNEL_SERVER {
            if let Some(number) = tunnel_number(to)
                && let Some(datagram) = Datagram::new(data, waiting)
            {
                tell(News::Tunnel(number, datagram));
            }
        } else if let Some(it) = sockets.iter().find(|it| it.public == host) {
            let _ = it.socket.send_to(data, to);
        }
    }
}
