//! A voice call on this machine: the microphone and the speakers, the sockets, and the thread
//! that runs the call's media and transport between them (ADR 0056).
//!
//! ```text
//! microphone ── callback ──▶ ring ──▶┐                ┌──▶ ring ── callback ──▶ speakers
//!                                    │  voice thread  │
//! socket ── receiving thread ─ queue▶┘ media+transport└──▶ socket
//! ```
//!
//! Where UDP is blocked, a [tunnel](Tunnel) with a thread of its own is in place of the sockets (ADR
//! 0120).
//!
//! The devices' callbacks only move samples to and from lock-free rings and wake the voice
//! thread. It alone owns the [`Media`] and the [`Transport`], so nothing they do waits on a
//! lock.
//!
//! The voice thread keeps as little ahead of the speakers as it can: one of the device's
//! pieces. Each time the speakers run dry in a connected call, it goes 5 ms further ahead, up
//! to 100 ms.

use std::any::Any;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel, sync_channel};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use duydas_sys::audio::Device;
use duydas_sys::audio::{self, Direction};
use duydas_sys::crypto;
use duydas_voice::dtls::{Certificate, FINGERPRINT};
use duydas_voice::ice::{self, Agent, Candidate, Credentials, Kind, Mode, Path};
use duydas_voice::media::{self, FRAME, HOP, Media, SourceStats};
use duydas_voice::transport::{self, Failure, Received, Transport};

use ring::{Consumer, Producer, ring};

mod ring;
#[cfg(test)]
mod tests;
mod tunnel;

pub use tunnel::Tunnel;

/// The microphone's ring: what the voice thread may fall behind before audio is lost, about a
/// third of a second.
const MICROPHONE_RING: usize = 1 << 14;
/// The speakers' ring: more than [`MOST_MARGIN`], a device's piece and a frame.
const SPEAKERS_RING: usize = 1 << 14;
/// How much further ahead of the speakers the voice thread goes each time they run dry: 5 ms.
const MARGIN_STEP: usize = 240;
/// The furthest it goes for that: 100 ms.
const MOST_MARGIN: usize = 4800;
/// What a device takes within this of its last call is one piece with it: some layers hand over
/// a piece in several calls.
const BURST: Duration = Duration::from_millis(2);
/// The largest of a device's pieces kept ready for, 100 ms: a device that takes more runs dry.
const MOST_PIECE: usize = 4800;
/// Datagrams that may wait for the voice thread; more are dropped, as a network would.
const QUEUE: usize = 256;
/// Datagrams taken before the audio is seen to again, so that a flood cannot hold it up.
const BATCH: usize = 64;
/// How often it is looked at whether the devices work.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How long the ways over UDP have before the tunnel is opened as well.
const UDP_FIRST: Duration = Duration::from_secs(1);
/// No UDP payload is longer, so none is cut short, which Windows reports as an error.
const DATAGRAM: usize = 65_535;

/// Takes what the microphone heard.
pub type Hears = Box<dyn FnMut(&[f32]) + Send>;
/// Fills in what the speakers play next.
pub type Plays = Box<dyn FnMut(&mut [f32]) + Send>;

/// What a call is started with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// The microphone, by [`Device::id`]; `None` for the default for calls.
    pub microphone: Option<String>,
    /// The speakers, the same way.
    pub speakers: Option<String>,
}

impl Config {
    /// The same with the default in place of each device that is not connected. This may take a while.
    #[must_use]
    pub(crate) fn or_default(self) -> Self {
        self.among(&Connected::now())
    }

    /// If the system does not tell which devices there are, the one that was chosen may be there.
    fn among(self, connected: &Connected) -> Self {
        let is_there = |id: &String, devices: &Option<Vec<Device>>| {
            (devices.as_ref()).is_none_or(|all| all.iter().any(|device| device.id == *id))
        };
        Self {
            microphone: (self.microphone).filter(|id| is_there(id, &connected.microphones)),
            speakers: (self.speakers).filter(|id| is_there(id, &connected.speakers)),
        }
    }
}

/// The devices that are connected, or `None` where the system did not tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Connected {
    /// Those that a [`Config`] can have as the microphone.
    pub microphones: Option<Vec<Device>>,
    /// The same as the speakers.
    pub speakers: Option<Vec<Device>>,
}

impl Connected {
    /// Those of now. This may take a while.
    #[must_use]
    pub fn now() -> Self {
        let of = |direction| audio::devices(direction).ok();
        Self {
            microphones: of(Direction::Input),
            speakers: of(Direction::Output),
        }
    }
}

/// Who this end is in one call. Each call has a new one, so that nobody can tell that two are of the
/// same user.
#[derive(Debug)]
pub struct Identity {
    credentials: Credentials,
    certificate: Arc<Certificate>,
}

impl Identity {
    /// A new one.
    ///
    /// # Errors
    ///
    /// [`Error::Ice`] and [`Error::Certificate`].
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            credentials: Credentials::generate().map_err(Error::Ice)?,
            certificate: Arc::new(Certificate::generate().map_err(Error::Certificate)?),
        })
    }

    /// The ICE credentials, for the SFU.
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// The fingerprint of the certificate for DTLS, for the SFU.
    pub fn fingerprint(&self) -> [u8; FINGERPRINT] {
        self.certificate.fingerprint()
    }
}

/// What the SFU says of its end, and of this one's place there.
#[derive(Clone, Debug)]
pub struct Place {
    /// Its ICE credentials.
    pub credentials: Credentials,
    /// Its ICE candidates. They choose the addresses of this machine that the call uses: the ones
    /// its traffic to them leaves from.
    pub candidates: Vec<Candidate>,
    /// The fingerprint of its certificate for DTLS.
    pub fingerprint: [u8; FINGERPRINT],
    /// The source that this end's voice has to come as.
    pub ssrc: u32,
    /// The way that is left if none of the candidates can be reached, if the server has it.
    pub tunnel: Option<Tunnel>,
}

impl Place {
    /// The candidates, and the server's end of the tunnel after them.
    fn ways(&self) -> Vec<Candidate> {
        let tunnel = self.tunnel.as_ref().map(|_| Candidate {
            kind: Kind::Relayed,
            address: ice::TUNNEL_SERVER,
            priority: ice::priority(Kind::Relayed, 0),
            foundation: "tunnel".to_owned(),
        });
        self.candidates.iter().cloned().chain(tunnel).collect()
    }
}

/// Why a call could not be started.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// No address of this machine reaches the SFU's.
    NoRoute,
    /// A socket could not be opened.
    Socket(io::Error),
    /// The voice thread could not be started.
    Thread(io::Error),
    /// The microphone could not be opened.
    Microphone(audio::Error),
    /// The speakers could not be opened.
    Speakers(audio::Error),
    /// The media could not be set up.
    Media(media::Error),
    /// What the SFU said of its end cannot be used.
    Refused(transport::Error),
    /// ICE could not be set up.
    Ice(ice::Error),
    /// No certificate could be made.
    Certificate(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRoute => f.write_str("no address of this machine reaches the server"),
            Self::Socket(error) => write!(f, "a socket: {error}"),
            Self::Thread(error) => write!(f, "the voice thread: {error}"),
            Self::Microphone(error) => write!(f, "the microphone: {error}"),
            Self::Speakers(error) => write!(f, "the speakers: {error}"),
            Self::Media(error) => write!(f, "the media: {error}"),
            Self::Refused(error) => write!(f, "the server's end: {error}"),
            Self::Ice(error) => write!(f, "ICE: {error}"),
            Self::Certificate(error) => write!(f, "the certificate: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoRoute => None,
            Self::Socket(error) | Self::Thread(error) => Some(error),
            Self::Microphone(error) | Self::Speakers(error) => Some(error),
            Self::Media(error) => Some(error),
            Self::Refused(error) => Some(error),
            Self::Ice(error) => Some(error),
            Self::Certificate(error) => Some(error),
        }
    }
}

/// Something that happened to a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Voice goes both ways.
    Connected,
    /// From now on these sources speak, this end's own among them, and no others. Nobody does before
    /// the first of these.
    Speaking(Vec<u32>),
    /// Whether the devices work changed. They do before the first of these. The call goes on without
    /// one that does not.
    Devices {
        /// The microphone does.
        microphone: bool,
        /// The speakers do.
        speakers: bool,
    },
    /// The call could not be connected. It is over, and its devices are released.
    Failed(Failure),
    /// The SFU no longer answers, or let this client go. The call is over, and its devices are
    /// released.
    Disconnected,
}

/// How a device's stream does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceStats {
    /// The stream's own counts.
    pub stream: audio::Stats,
    /// Why it does not run now, if it does not.
    pub failed: Option<audio::Error>,
}

/// How a call does.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// The way to the SFU, once the call is connected.
    pub path: Option<Path>,
    /// This end's own stream.
    pub sent: media::Stats,
    /// The others' streams.
    pub sources: Vec<SourceStats>,
    /// The microphone.
    pub microphone: DeviceStats,
    /// The speakers.
    pub speakers: DeviceStats,
    /// Times the speakers ran dry, before the call connected too.
    pub underruns: u32,
    /// How far ahead of the speakers the call plays, beyond a piece of the device's.
    pub margin: Duration,
    /// Microphone audio lost because the voice thread was behind. Silence took its place, up to a
    /// third of a second at a time.
    pub lost: Duration,
    /// Datagrams dropped because the voice thread was behind.
    pub dropped: u64,
    /// How long the voice thread has worked, by the clock. What waking it costs the system is
    /// not in it.
    pub busy: Duration,
}

/// What the callbacks, the receiving threads, the voice thread and the caller share.
#[derive(Debug)]
struct Shared {
    muted: AtomicBool,
    /// The speakers' volume, as bits.
    volume: AtomicU32,
    /// Samples the speakers take at a time.
    piece: AtomicUsize,
    underruns: AtomicU32,
    /// Microphone samples lost.
    lost: AtomicU64,
    dropped: AtomicU64,
    /// Whether the receiving threads are to end.
    stop: AtomicBool,
}

enum Command {
    Stats(SyncSender<Stats>),
    Volumes(Vec<(u32, f32)>),
    Leave,
}

/// A call under way. Dropping it leaves the call, says goodbye to the others, and releases the
/// devices before it returns. It is not to be dropped in a callback of an audio stream, which the
/// devices may wait for.
#[derive(Debug)]
pub struct Call {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Call {
    /// Opens the devices and the sockets, and connects to the SFU, which was told the identity and
    /// gave the place. While `muted`, no voice is sent, as with [`set_muted`](Self::set_muted). This
    /// waits for the devices, which can take a moment. `tell` is called on the
    /// voice thread and has to return at once. It may be called before this returns.
    ///
    /// # Errors
    ///
    /// See [`Error`]. No device is open then.
    pub fn start(
        config: &Config,
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: impl FnMut(Event) + Send + 'static,
    ) -> Result<Self, Error> {
        let (microphone, speakers) = (config.microphone.clone(), config.speakers.clone());
        Self::start_with(muted, identity, place, tell, move |mut from, mut to| {
            let config = |device| audio::Config {
                device,
                channels: 1,
            };
            let speakers = audio::play(&config(speakers), move |out| to.fill(out, Instant::now()))
                .map_err(Error::Speakers)?;
            let microphone = audio::capture(&config(microphone), move |samples| from.give(samples))
                .map_err(Error::Microphone)?;
            Ok(Streams {
                microphone,
                speakers,
            })
        })
    }

    /// The same on other devices than the system's. `open` opens them on the voice thread, given what
    /// they call back: for the microphone and for the speakers, both with one channel at 48 kHz.
    /// Dropping what it returns has to release them, so that neither is called any more.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn start_on(
        config: &Config,
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: impl FnMut(Event) + Send + 'static,
        open: impl FnOnce(&Config, Hears, Plays) -> Result<Box<dyn Any>, Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let its_config = config.clone();
        Self::start_with(muted, identity, place, tell, move |mut from, mut to| {
            let hears = Box::new(move |samples: &[f32]| from.give(samples));
            let plays = Box::new(move |out: &mut [f32]| to.fill(out, Instant::now()));
            open(&its_config, hears, plays).map(Other)
        })
    }

    /// The same on devices that `open` opens, on the voice thread, given what they call back.
    fn start_with<D: Devices>(
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: impl FnMut(Event) + Send + 'static,
        open: impl FnOnce(FromMicrophone, ToSpeakers) -> Result<D, Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let now = Instant::now();
        let mut sockets = Vec::new();
        let mut refused = None;
        let servers = place.candidates.iter().map(|it| it.address.ip());
        for address in routes(servers) {
            match open_socket(address) {
                Ok((local, socket)) => sockets.push((local, Arc::new(socket))),
                Err(error) => refused = Some(error),
            }
        }
        // One address that cannot be used does not matter while another can, or the tunnel.
        if sockets.is_empty() && place.tunnel.is_none() {
            return Err(refused.map_or(Error::NoRoute, Error::Socket));
        }
        let mut hosts: Vec<SocketAddr> = sockets.iter().map(|&(local, _)| local).collect();
        hosts.extend(place.tunnel.as_ref().map(|_| tunnel::HERE));
        let agent = Agent::new(
            Mode::Full,
            identity.credentials.clone(),
            &hosts,
            ice::Config::default(),
            now,
        )
        .map_err(Error::Ice)?;
        let mut transport = Transport::new(agent, Arc::clone(&identity.certificate));
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut media = Media::new(now, unix).map_err(Error::Media)?;
        media.set_ssrc(place.ssrc);

        let shared = Arc::new(Shared {
            muted: AtomicBool::new(muted),
            volume: AtomicU32::new(1.0f32.to_bits()),
            piece: AtomicUsize::new(0),
            underruns: AtomicU32::new(0),
            lost: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let (commands, commanded) = channel();
        let (opened, is_open) = sync_channel(1);
        let thread = thread::Builder::new()
            .name("voice".into())
            .spawn({
                let (shared, place) = (Arc::clone(&shared), place.clone());
                move || {
                    let (feed, microphone) = ring(MICROPHONE_RING);
                    let (speakers, drain) = ring(SPEAKERS_RING);
                    let from = FromMicrophone::new(feed, &shared);
                    let to = ToSpeakers::new(drain, &shared);
                    let devices = match open(from, to) {
                        Ok(devices) => devices,
                        Err(error) => {
                            let _ = opened.send(Err(error));
                            return;
                        }
                    };
                    let (queue, datagrams, listeners) = match listen(&sockets, &shared) {
                        Ok(listening) => listening,
                        Err(error) => {
                            let _ = opened.send(Err(Error::Thread(error)));
                            return;
                        }
                    };
                    // Only now, so that the time that the devices took does not count.
                    let (it, now) = (&place, Instant::now());
                    let ways = it.ways();
                    let taken = transport.set_remote(&it.credentials, &ways, &it.fingerprint, now);
                    if let Err(error) = taken {
                        drop((devices, listeners));
                        let _ = opened.send(Err(Error::Refused(error)));
                        return;
                    }
                    let _ = opened.send(Ok(()));
                    let udp_until = if sockets.is_empty() {
                        now
                    } else {
                        now + UDP_FIRST
                    };
                    let engine = Engine {
                        transport,
                        media,
                        sockets,
                        tunnel: place.tunnel.map(tunnel::Line::new),
                        udp_until,
                        queue,
                        microphone,
                        speakers,
                        margin: 0,
                        underruns: 0,
                        connected: false,
                        end: None,
                        busy: Duration::ZERO,
                        packet: Vec::new(),
                        report: Vec::new(),
                        commands: commanded,
                        datagrams,
                        tell: Box::new(tell),
                        speaking: Vec::new(),
                        speak_now: Vec::new(),
                        works: (true, true),
                        look_at: now,
                        shared,
                    };
                    engine.run(devices, listeners);
                }
            })
            .map_err(Error::Thread)?;
        // The thread answers once, unless opening the devices panicked.
        match is_open.recv() {
            Ok(Ok(())) => Ok(Self {
                commands,
                shared,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(Error::Speakers(audio::Error::Panicked))
            }
        }
    }

    /// Stops sending voice, or starts again. The microphone stays open, for the echo canceller.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// Sets how loud the others are played, from 0 for silence to 1 for as they come.
    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Sets how loud each of these sources is played, from 0 for silence over 1 for as it comes to 2.
    /// All others are played as they come. See [`Media::set_source_volumes`].
    pub fn set_source_volumes(&self, volumes: Vec<(u32, f32)>) {
        self.command(Command::Volumes(volumes));
    }

    /// How the call does, or `None` once it is over. It waits for the voice thread's next turn,
    /// some milliseconds.
    pub fn stats(&self) -> Option<Stats> {
        let (reply, stats) = sync_channel(1);
        self.command(Command::Stats(reply));
        stats.recv().ok()
    }

    fn command(&self, command: Command) {
        let sent = self.commands.send(command);
        if let (Ok(()), Some(thread)) = (sent, &self.thread) {
            thread.thread().unpark();
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.command(Command::Leave);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// This machine's addresses that its traffic to `servers` leaves from, each once. Connecting a
/// UDP socket asks the system's routing table and sends nothing (RFC 8828 §6.2). The machine's
/// other addresses are not found, and so never told to the SFU.
fn routes(servers: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut found = Vec::new();
    for server in servers {
        // ICE takes an IPv4 address written as an IPv6 one for what it is.
        let server = server.to_canonical();
        let any: IpAddr = match server {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        // The port says nothing here, but not every system connects to port 0.
        let route = UdpSocket::bind((any, 0)).and_then(|socket| {
            socket.connect((server, 9))?;
            socket.local_addr()
        });
        if let Ok(address) = route
            && !address.ip().is_unspecified()
            && !found.contains(&address.ip())
        {
            found.push(address.ip());
        }
    }
    found
}

fn open_socket(address: IpAddr) -> io::Result<(SocketAddr, UdpSocket)> {
    let socket = UdpSocket::bind(SocketAddr::new(address, 0))?;
    // A receiving thread is woken to its end with a datagram; should that be lost, it looks for
    // itself within this.
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    // What cannot go at once is better lost than holding the audio up.
    socket.set_write_timeout(Some(Duration::from_millis(5)))?;
    Ok((socket.local_addr()?, socket))
}

/// The devices a call runs on.
trait Devices {
    fn microphone(&self) -> DeviceStats;
    fn speakers(&self) -> DeviceStats;
}

/// Devices that this module knows nothing of.
struct Other(#[expect(dead_code, reason = "it is dropped to release them")] Box<dyn Any>);

impl Devices for Other {
    fn microphone(&self) -> DeviceStats {
        DeviceStats::default()
    }

    fn speakers(&self) -> DeviceStats {
        DeviceStats::default()
    }
}

struct Streams {
    microphone: audio::Stream,
    speakers: audio::Stream,
}

impl Devices for Streams {
    fn microphone(&self) -> DeviceStats {
        stats_of(&self.microphone)
    }

    fn speakers(&self) -> DeviceStats {
        stats_of(&self.speakers)
    }
}

fn stats_of(stream: &audio::Stream) -> DeviceStats {
    DeviceStats {
        stream: stream.stats(),
        failed: stream.failed(),
    }
}

/// What the microphone's callback calls.
struct FromMicrophone {
    ring: Producer,
    /// Samples that did not fit, and are still to be made up with silence: the echo canceller
    /// counts what is captured (ADR 0047).
    owed: usize,
    shared: Arc<Shared>,
    voice: Thread,
}

impl FromMicrophone {
    /// It wakes the thread that makes it.
    fn new(ring: Producer, shared: &Arc<Shared>) -> Self {
        Self {
            ring,
            owed: 0,
            shared: Arc::clone(shared),
            voice: thread::current(),
        }
    }

    fn give(&mut self, samples: &[f32]) {
        self.owed -= self.ring.push_silence(self.owed);
        // Not before all the silence: the voice thread may make room at any time.
        let taken = if self.owed == 0 {
            self.ring.push(samples)
        } else {
            0
        };
        let lost = samples.len() - taken;
        if lost > 0 {
            self.shared.lost.fetch_add(lost as u64, Ordering::Relaxed);
            // Past the ring's length it would only be silence for long after.
            self.owed = (self.owed + lost).min(MICROPHONE_RING);
        }
        self.voice.unpark();
    }
}

/// What the speakers' callback calls.
struct ToSpeakers {
    ring: Consumer,
    /// Whether the call has given any audio yet: before that there is nothing to run out of.
    started: bool,
    /// When it was last called.
    last: Option<Instant>,
    /// Samples taken in this burst of calls, and in the one before, if that tells what a piece
    /// is.
    burst: usize,
    before: Option<usize>,
    shared: Arc<Shared>,
    voice: Thread,
}

impl ToSpeakers {
    /// It wakes the thread that makes it.
    fn new(ring: Consumer, shared: &Arc<Shared>) -> Self {
        Self {
            ring,
            started: false,
            last: None,
            burst: 0,
            before: None,
            shared: Arc::clone(shared),
            voice: thread::current(),
        }
    }

    fn fill(&mut self, out: &mut [f32], now: Instant) {
        let filled = self.ring.pop(out);
        out[filled..].fill(0.0);
        self.started |= filled > 0;
        if self.started && filled < out.len() {
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
        }
        match self.last {
            Some(last) if now.saturating_duration_since(last) >= BURST => {
                // The first burst fills the device's whole buffer, and says nothing of those
                // that follow.
                self.before = Some(self.before.map_or(0, |_| self.burst));
                self.burst = 0;
            }
            _ => {}
        }
        self.last = Some(now);
        self.burst += out.len();
        if let Some(before) = self.before {
            let piece = self.burst.max(before);
            self.shared.piece.store(piece, Ordering::Relaxed);
        }
        self.voice.unpark();
    }
}

struct Datagram {
    local: SocketAddr,
    from: SocketAddr,
    data: Vec<u8>,
}

type Sockets = Vec<(SocketAddr, Arc<UdpSocket>)>;

/// The receiving threads, one for each socket. They end when this is dropped.
struct Listeners {
    threads: Vec<(JoinHandle<()>, SocketAddr, Arc<UdpSocket>)>,
    shared: Arc<Shared>,
}

/// What comes from the network, on its way to the voice thread.
type Queue = SyncSender<Datagram>;

/// Starts the receiving threads, which pass what comes to the thread that calls this.
fn listen(
    sockets: &Sockets,
    shared: &Arc<Shared>,
) -> io::Result<(Queue, Receiver<Datagram>, Listeners)> {
    let (queue, datagrams) = sync_channel(QUEUE);
    let mut listeners = Listeners {
        threads: Vec::new(),
        shared: Arc::clone(shared),
    };
    for (local, socket) in sockets {
        let thread = thread::Builder::new().name("voice-net".into()).spawn({
            let (local, socket) = (*local, Arc::clone(socket));
            let (queue, shared) = (queue.clone(), Arc::clone(shared));
            let voice = thread::current();
            move || receive(local, &socket, &queue, &shared, &voice)
        })?;
        listeners.threads.push((thread, *local, Arc::clone(socket)));
    }
    Ok((queue, datagrams, listeners))
}

fn receive(local: SocketAddr, socket: &UdpSocket, queue: &Queue, shared: &Shared, voice: &Thread) {
    let mut buffer = vec![0; DATAGRAM];
    while !shared.stop.load(Ordering::Acquire) {
        match socket.recv_from(&mut buffer) {
            Ok((0, _)) => {}
            Ok((length, from)) => {
                let datagram = Datagram {
                    local,
                    from,
                    data: buffer[..length].to_vec(),
                };
                if queue.try_send(datagram).is_err() {
                    shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
                voice.unpark();
            }
            Err(error) => match error.kind() {
                // Windows tells of an ICMP error to an earlier datagram as the first.
                io::ErrorKind::ConnectionReset
                | io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut
                | io::ErrorKind::Interrupted => {}
                // Anything else may last, and must not keep the processor busy.
                _ => thread::sleep(Duration::from_millis(20)),
            },
        }
    }
}

impl Drop for Listeners {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        for (_, local, socket) in &self.threads {
            let _ = socket.send_to(&[], local);
        }
        for (thread, ..) in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// How a call came to its end.
enum End {
    /// It was dropped.
    Left,
    /// The transport ended.
    Told(Event),
}

/// What the voice thread runs.
struct Engine {
    transport: Transport,
    media: Media,
    sockets: Sockets,
    /// Until there is a way over UDP.
    tunnel: Option<tunnel::Line>,
    /// When the tunnel is opened if there is none by then.
    udp_until: Instant,
    /// For what comes through the tunnel.
    queue: Queue,
    microphone: Consumer,
    speakers: Producer,
    /// Samples kept ahead of the speakers beyond a piece of theirs.
    margin: usize,
    /// The underruns the margin has answered.
    underruns: u32,
    connected: bool,
    end: Option<End>,
    busy: Duration,
    /// A protected packet, on its way to a socket.
    packet: Vec<u8>,
    /// A report, before it is protected.
    report: Vec<u8>,
    commands: Receiver<Command>,
    datagrams: Receiver<Datagram>,
    tell: Box<dyn FnMut(Event) + Send>,
    /// Those of whom it was told that they speak, in order, and those who do now.
    speaking: Vec<u32>,
    speak_now: Vec<u32>,
    /// Whether the microphone and the speakers work, as it was told, and when to look again.
    works: (bool, bool),
    look_at: Instant,
    shared: Arc<Shared>,
}

impl Engine {
    fn run(mut self, devices: impl Devices, listeners: Listeners) {
        let end = loop {
            let now = Instant::now();
            let wake = self.turn(now, &devices);
            self.busy += now.elapsed();
            if let Some(end) = self.end.take() {
                break end;
            }
            match wake {
                Some(at) => thread::park_timeout(at.saturating_duration_since(Instant::now())),
                None => thread::park(),
            }
        };
        // Released before the end is told, as `Event` has it.
        drop(devices);
        drop(listeners);
        if let End::Told(event) = end {
            (self.tell)(event);
        }
    }

    /// Does what there is to do, and says when there will be more, if nothing wakes the thread
    /// before.
    fn turn(&mut self, now: Instant, devices: &impl Devices) -> Option<Instant> {
        self.obey(now, devices);
        let more = self.take_datagrams(now);
        if self.transport.poll_timeout().is_some_and(|at| at <= now) {
            self.transport.handle_timeout(now);
        }
        // The transport's datagrams go before any voice, as `send_rtp` has it.
        self.flush();
        self.media
            .set_muted(self.shared.muted.load(Ordering::Relaxed) || !self.connected);
        self.play(now);
        self.capture(now);
        if self.connected {
            self.report.clear();
            if self.media.poll_report(now, &mut self.report) {
                self.send_report(now);
            }
        }
        self.flush();
        let tunnel = self.see_to_tunnel(now);
        if self.connected {
            self.tell_who_speaks(now);
            self.look_at_devices(now, devices);
        }
        if more {
            return Some(now);
        }
        let report = (self.connected).then(|| self.media.poll_timeout().min(self.look_at));
        self.transport
            .poll_timeout()
            .into_iter()
            .chain(report)
            .chain(tunnel)
            .min()
    }

    /// Opens the tunnel if UDP takes too long, and lets go of it once UDP works. Says when to look
    /// again, if nothing else happens before.
    fn see_to_tunnel(&mut self, now: Instant) -> Option<Instant> {
        let tunnel = self.tunnel.as_mut()?;
        match self.transport.agent().selected() {
            Some(path) if !ice::is_tunnel(path.local) => self.tunnel = None,
            None if !tunnel.is_opened() => {
                if now < self.udp_until {
                    return Some(self.udp_until);
                }
                let (queue, shared) = (self.queue.clone(), Arc::clone(&self.shared));
                tunnel.open(queue, shared, thread::current());
            }
            _ => {}
        }
        None
    }

    /// Sends a datagram on its way. One that does not go is lost, as any may be: ICE notices when none
    /// arrive.
    fn send(&self, path: Path, data: &[u8]) {
        if ice::is_tunnel(path.local) {
            if let Some(tunnel) = &self.tunnel {
                tunnel.send(data);
            }
        } else if let Some((_, socket)) = self.sockets.iter().find(|(at, _)| *at == path.local) {
            let _ = socket.send_to(data, path.remote);
        }
    }

    fn tell_who_speaks(&mut self, now: Instant) {
        self.speak_now.clear();
        self.speak_now.extend(self.media.speaking(now));
        self.speak_now.sort_unstable();
        if self.speak_now != self.speaking {
            self.speaking.clone_from(&self.speak_now);
            (self.tell)(Event::Speaking(self.speaking.clone()));
        }
    }

    /// Without a device nothing wakes this thread for it. So it is looked at now and then.
    fn look_at_devices(&mut self, now: Instant, devices: &impl Devices) {
        if now < self.look_at {
            return;
        }
        self.look_at = now + LOOK_AGAIN;
        let works = |stats: DeviceStats| stats.failed.is_none();
        let (microphone, speakers) = (works(devices.microphone()), works(devices.speakers()));
        if self.works != (microphone, speakers) {
            self.works = (microphone, speakers);
            (self.tell)(Event::Devices {
                microphone,
                speakers,
            });
        }
    }

    fn obey(&mut self, now: Instant, devices: &impl Devices) {
        loop {
            match self.commands.try_recv() {
                Ok(Command::Stats(reply)) => {
                    let _ = reply.try_send(self.stats(now, devices));
                }
                Ok(Command::Volumes(volumes)) => self.media.set_source_volumes(volumes),
                Ok(Command::Leave) | Err(TryRecvError::Disconnected) => {
                    if self.connected {
                        self.report.clear();
                        self.media.goodbye(now, &mut self.report);
                        self.send_report(now);
                    }
                    self.transport.close(now);
                    self.connected = false;
                    self.end.get_or_insert(End::Left);
                    return;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
    }

    /// Takes in what the sockets gave, and says whether there may be more.
    fn take_datagrams(&mut self, now: Instant) -> bool {
        for _ in 0..BATCH {
            let Ok(Datagram { local, from, data }) = self.datagrams.try_recv() else {
                return false;
            };
            match self.transport.receive(now, local, from, &data) {
                Some(Received::Rtp(packet)) => self.media.receive_rtp(packet, now),
                Some(Received::Rtcp(packet)) => self.media.receive_rtcp(packet, now),
                None => {}
            }
        }
        true
    }

    /// Keeps the speakers a piece of theirs and the margin ahead.
    fn play(&mut self, now: Instant) {
        let underruns = self.shared.underruns.load(Ordering::Relaxed);
        if underruns != self.underruns {
            // One step however many there were: they came of one delay of this thread.
            self.underruns = underruns;
            self.margin = (self.margin + MARGIN_STEP).min(MOST_MARGIN);
        }
        let piece = self.shared.piece.load(Ordering::Relaxed);
        let ahead = piece.clamp(HOP, MOST_PIECE) + self.margin;
        let volume = f32::from_bits(self.shared.volume.load(Ordering::Relaxed));
        self.media.set_volume(volume);
        while self.speakers.len() < ahead && self.speakers.free() >= FRAME {
            self.speakers.push(self.media.play(now));
        }
    }

    /// Takes what the microphone gave, and sends what comes of it.
    fn capture(&mut self, now: Instant) {
        let mut hop = [0.0; HOP];
        while self.microphone.len() >= HOP {
            self.microphone.pop(&mut hop);
            if let Some(packet) = self.media.capture(&hop, now) {
                self.packet.clear();
                let sent = self.transport.send_rtp(now, packet, &mut self.packet);
                if let Ok(path) = sent {
                    self.send(path, &self.packet);
                }
            }
        }
    }

    fn send_report(&mut self, now: Instant) {
        self.packet.clear();
        let sent = self
            .transport
            .send_rtcp(now, &self.report, &mut self.packet);
        if let Ok(path) = sent {
            self.send(path, &self.packet);
        }
    }

    /// Sends what the transport has to send, and acts on what happened to it.
    fn flush(&mut self) {
        while let Some(datagram) = self.transport.poll_transmit() {
            let path = Path {
                local: datagram.local,
                remote: datagram.remote,
            };
            self.send(path, &datagram.data);
        }
        while let Some(event) = self.transport.poll_event() {
            let end = match event {
                transport::Event::Connected => {
                    self.begin();
                    continue;
                }
                transport::Event::Failed(failure) => Event::Failed(failure),
                transport::Event::Disconnected => Event::Disconnected,
            };
            self.connected = false;
            // Not when the call was dropped, which disconnects it too.
            self.end.get_or_insert(End::Told(end));
        }
    }

    /// The call is connected, and has something to play from here on.
    fn begin(&mut self) {
        self.connected = true;
        // The DTLS handshake holds this thread up, for 14 to 20 ms where it was measured. If the
        // speakers ran dry over that, it was silence that broke off, and will not happen again.
        self.underruns = self.shared.underruns.load(Ordering::Relaxed);
        self.margin = 0;
        (self.tell)(Event::Connected);
    }

    fn stats(&self, now: Instant, devices: &impl Devices) -> Stats {
        let samples = |count: u64| {
            Duration::from_nanos(count.saturating_mul(1_000_000_000) / u64::from(media::RATE))
        };
        Stats {
            path: self.transport.path(),
            sent: self.media.stats(now),
            sources: self.media.sources().collect(),
            microphone: devices.microphone(),
            speakers: devices.speakers(),
            underruns: self.shared.underruns.load(Ordering::Relaxed),
            margin: samples(self.margin as u64),
            lost: samples(self.shared.lost.load(Ordering::Relaxed)),
            dropped: self.shared.dropped.load(Ordering::Relaxed),
            busy: self.busy,
        }
    }
}
