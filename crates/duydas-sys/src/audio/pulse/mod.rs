//! Linux: the user's sound server, PipeWire or PulseAudio, through the PulseAudio protocol, which
//! both serve (ADR 0043). The server converts to and from the device, so a stream asks for
//! 48 kHz float and gets it.
//!
//! Each stream has a thread and a connection of its own. The thread waits on the connection for
//! the server's requests and audio, and calls back from there.

#[cfg(test)]
pub(super) mod tests;
mod wire;

use std::io::{self, ErrorKind};
use std::mem;
use std::os::unix::net::UnixStream;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use self::wire::{
    CREATE_PLAYBACK_STREAM, CREATE_RECORD_STREAM, Connection, ERROR, EVENT_FACILITY_MASK,
    EVENT_REMOVE, EVENT_SERVER, EVENT_SINK, EVENT_SOURCE, EVENT_TYPE_MASK, Frame, GET_SERVER_INFO,
    GET_SINK_INFO_LIST, GET_SOURCE_INFO_LIST, INVALID_INDEX, LOOKUP_SINK, LOOKUP_SOURCE, OVERFLOW,
    PLAYBACK_BUFFER_ATTR_CHANGED, PLAYBACK_STREAM_KILLED, PLAYBACK_STREAM_MOVED,
    PLAYBACK_STREAM_SUSPENDED, POSITION_FRONT_LEFT, POSITION_FRONT_RIGHT, POSITION_MONO,
    RECORD_STREAM_KILLED, RECORD_STREAM_MOVED, RECORD_STREAM_SUSPENDED, REPLY, REQUEST, Reader,
    SAMPLE_FLOAT32LE, SUBSCRIBE, SUBSCRIBE_EVENT, SUBSCRIPTION_MASK_SERVER, SUBSCRIPTION_MASK_SINK,
    SUBSCRIPTION_MASK_SOURCE, UNDERFLOW, VOLUME_NORM, failure,
};
use super::{Config, Device, Direction, Error, OnInput, OnOutput, RATE, Status};

/// The most frames a call gets: 10 ms.
const CHUNK: usize = RATE as usize / 100;
/// Captured audio the callback has not taken yet past which the oldest is dropped: 100 ms.
const BACKLOG: usize = RATE as usize / 10;
/// How long a stream on the default waits for the server to move it to a new default itself,
/// as PipeWire and PulseAudio 15 do, before it opens there anew.
const FOLLOW: Duration = Duration::from_millis(500);
/// How long a running stream may go without a request or audio before it is opened again:
/// longer than the 2 s a PulseAudio null sink's monitor can go between blocks when idle.
const STALL: Duration = Duration::from_secs(4);
/// How often a stream that cannot open tries again, and the thread's longest wait.
const IDLE: Duration = Duration::from_secs(1);
/// How long a wait on the connection lasts at most, so that deadlines are seen.
const TICK: Duration = Duration::from_millis(100);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The defaults of the server: its sink's and its source's names.
fn defaults(mut reader: Reader<'_>) -> io::Result<(Option<String>, Option<String>)> {
    for _ in 0..4 {
        // The server's name and version, the user's name, and the host's.
        reader.string()?;
    }
    reader.sample_spec()?;
    Ok((reader.string()?, reader.string()?))
}

fn ask_defaults(
    connection: &mut Connection,
    direction: Direction,
) -> Result<Option<String>, Error> {
    let reply = connection.call("GET_SERVER_INFO", GET_SERVER_INFO, |_| {})?;
    let (sink, source) =
        defaults(reply.reader()).map_err(|error| failure("GET_SERVER_INFO", &error))?;
    Ok(match direction {
        Direction::Input => source,
        Direction::Output => sink,
    })
}

/// The server's sinks or sources, monitors among them.
fn infos(connection: &mut Connection, direction: Direction) -> Result<Vec<wire::Info>, Error> {
    let (call, command) = match direction {
        Direction::Input => ("GET_SOURCE_INFO_LIST", GET_SOURCE_INFO_LIST),
        Direction::Output => ("GET_SINK_INFO_LIST", GET_SINK_INFO_LIST),
    };
    let reply = connection.call(call, command, |_| {})?;
    wire::infos(
        reply.bytes(),
        connection.version,
        direction == Direction::Input,
    )
    .map_err(|error| failure(call, &error))
}

pub(super) fn devices(direction: Direction) -> Result<Vec<Device>, Error> {
    let mut connection = Connection::open()?;
    let default = ask_defaults(&mut connection, direction)?;
    let list = infos(&mut connection, direction)?;
    Ok(list
        .into_iter()
        // A sink's monitor hears what the sink plays, not a microphone; it is listed only when
        // the user made it the default.
        .filter(|info| !info.monitor || default.as_ref() == Some(&info.name))
        .map(|info| Device {
            default: default.as_ref() == Some(&info.name),
            id: info.name,
            name: info.description,
        })
        .collect())
}

enum Callback {
    Input(OnInput),
    Output(OnOutput),
}

/// What a stream's thread and the stream share.
#[derive(Debug, Default)]
struct Shared {
    status: Status,
    /// Set by the drop: no call comes after it.
    stop: AtomicBool,
    /// Set while the thread connects, which nothing can cut short: a drop then leaves the
    /// thread to end on its own, as it does once it sees `stop`, without a call.
    connecting: AtomicBool,
    /// The connection's socket, for the drop to shut down, which wakes the thread.
    socket: Mutex<Option<UnixStream>>,
    /// The stream's thread, for the drop to join.
    handle: Mutex<Option<JoinHandle<()>>>,
    /// The device the stream runs on now.
    #[cfg(test)]
    device: Mutex<String>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Lets go of the connection's socket: a copy kept here would keep the stream open on the
    /// server.
    fn forget(&self) {
        lock(&self.socket).take();
    }

    /// Ends the stream for good, saying why.
    fn fail(&self, error: Error) {
        self.forget();
        self.status.set_failed(Some(error));
    }

    /// Waits for the stream to stop, for `limit` at most.
    fn rest(&self, limit: Duration) {
        let until = Instant::now() + limit;
        while !self.stopped() {
            let now = Instant::now();
            if now >= until {
                return;
            }
            thread::park_timeout(until - now);
        }
    }
}

/// A running stream: what it shares with its thread.
#[derive(Debug)]
pub(super) struct Stream {
    shared: Arc<Shared>,
}

impl Stream {
    pub(super) fn status(&self) -> &Status {
        &self.shared.status
    }

    /// Whether the stream was told to stop.
    #[cfg(test)]
    pub(super) fn stop_signal(&self) -> impl Fn() -> bool + Send + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.stopped()
    }

    /// The name of the device the stream runs on now.
    #[cfg(test)]
    pub(super) fn device(&self) -> String {
        lock(&self.shared.device).clone()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let shared = &self.shared;
        shared.stop.store(true, Ordering::SeqCst);
        if let Some(socket) = lock(&shared.socket).as_ref() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        let Some(handle) = lock(&shared.handle).take() else {
            return;
        };
        if shared.connecting.load(Ordering::SeqCst) {
            return;
        }
        // A callback that drops its own stream runs on the stream's thread, which ends once the
        // callback returns.
        if handle.thread().id() == thread::current().id() {
            return;
        }
        handle.thread().unpark();
        let _ = handle.join();
    }
}

pub(super) fn capture(config: &Config, on_input: OnInput) -> Result<Stream, Error> {
    start(config, Direction::Input, Callback::Input(on_input))
}

pub(super) fn play(config: &Config, on_output: OnOutput) -> Result<Stream, Error> {
    start(config, Direction::Output, Callback::Output(on_output))
}

fn start(config: &Config, direction: Direction, callback: Callback) -> Result<Stream, Error> {
    let shared = Arc::new(Shared::default());
    let (started, result) = sync_channel(1);
    let thread = thread::Builder::new()
        .name("duydas-audio".into())
        .spawn({
            let (config, shared) = (config.clone(), Arc::clone(&shared));
            move || run(&config, direction, callback, &shared, &started)
        })
        .map_err(|error| failure("pthread_create", &error))?;
    *lock(&shared.handle) = Some(thread);
    let stream = Stream { shared };
    // A thread that ended without a word panicked.
    result.recv().unwrap_or(Err(Error::Panicked))?;
    Ok(stream)
}

/// Why a stream's session with the server ended.
#[derive(Debug)]
enum End {
    Stop,
    Panicked,
    /// The server ended the stream: its device went, and the server did not move it.
    Killed,
    /// The stream should open again: on the server's default by name, when the server did not
    /// move it there (`true`), or where the server puts it, after it stalled.
    Reopen(bool),
    /// The connection failed: the server went, or broke the protocol.
    Broken,
}

/// The stream's thread: opens the stream, tells `started` how that went, then keeps it running
/// until the stream stops or fails for good.
fn run(
    config: &Config,
    direction: Direction,
    mut callback: Callback,
    shared: &Shared,
    started: &SyncSender<Result<(), Error>>,
) {
    let mut session = match Session::open(config, direction, shared, &mut callback, false) {
        Ok(session) => session,
        Err(error) => {
            shared.forget();
            let _ = started.send(Err(error));
            return;
        }
    };
    let _ = started.send(Ok(()));
    let named = config.device.is_some();
    loop {
        let end = session.serve(&mut callback, shared);
        if let End::Reopen(true) = end {
            // The stream stays where it runs until it runs on the default, which may refuse it,
            // as a sink busy with passthrough does.
            match Session::open(config, direction, shared, &mut callback, true) {
                Ok(next) => {
                    if next.device != session.device {
                        shared.status.add_move();
                    }
                    session = next;
                    continue;
                }
                Err(Error::Panicked) => return shared.fail(Error::Panicked),
                Err(_) => match session.resume(shared) {
                    Ok(()) => continue,
                    Err(End::Stop) => return,
                    Err(_) => {}
                },
            }
        }
        let on = mem::take(&mut session.device);
        drop(session);
        shared.forget();
        let correct = match end {
            End::Stop => return,
            End::Panicked => return shared.fail(Error::Panicked),
            End::Killed | End::Broken if named => return shared.fail(Error::Lost),
            End::Killed | End::Broken | End::Reopen(_) => false,
        };
        // Opens the stream again, at once and then every `IDLE` while it cannot.
        session = loop {
            if shared.stopped() {
                return;
            }
            match Session::open(config, direction, shared, &mut callback, correct) {
                Ok(session) => {
                    if session.device != on {
                        shared.status.add_move();
                    }
                    shared.status.set_failed(None);
                    break session;
                }
                Err(Error::Panicked) => return shared.fail(Error::Panicked),
                Err(Error::NoDevice) if named => return shared.fail(Error::Lost),
                Err(error) => {
                    shared.forget();
                    shared.status.set_failed(Some(error));
                    shared.rest(IDLE);
                }
            }
        };
    }
}

/// Runs the callback, and says whether it returned rather than panicked.
fn call(run: impl FnOnce()) -> bool {
    match panic::catch_unwind(AssertUnwindSafe(run)) {
        Ok(()) => true,
        Err(payload) => {
            // The payload's destructor might panic too; only such a second payload is leaked.
            if let Err(again) = panic::catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                mem::forget(again);
            }
            false
        }
    }
}

/// A stream open on the server, through a connection of its own.
struct Session {
    connection: Connection,
    state: State,
    device: String,
}

/// What a session keeps track of, apart from its connection.
struct State {
    direction: Direction,
    channels: usize,
    /// The stream's channel on the connection.
    channel: u32,
    /// The device it runs on, by index and by name.
    index: u32,
    device: String,
    /// Whether it follows the default.
    follow: bool,
    /// The server's default for the stream's direction, as last heard.
    default: Option<String>,
    /// A request for the defaults: under way by its tag, or to be sent (`u32::MAX`).
    asking: Option<u32>,
    /// When the last request for the defaults went out.
    asked: Instant,
    /// Whether the defaults changed while a request for them was under way.
    stale: bool,
    /// A default the server would not put the stream on when asked by name, as WirePlumber may
    /// not: the stream stays where it is until the default changes again.
    refused: Option<String>,
    /// Since when the stream has not been on the default.
    astray: Option<Instant>,
    suspended: bool,
    /// When the server last asked for audio or gave some.
    heard: Instant,
    /// Bytes of audio the server asked for and has not had.
    requested: usize,
    /// Samples: what a playback call fills, or captured audio the callback has not had.
    samples: Vec<f32>,
    /// Where the captured audio not yet passed on starts.
    taken: usize,
    /// Bytes: what is sent, or the part of a captured sample that came without the rest.
    bytes: Vec<u8>,
    gaps: u64,
    moved: bool,
    /// How much the server buffers, when that changed.
    buffer: Option<Duration>,
    killed: bool,
}

impl Session {
    /// Connects, opens the stream, and, for playback, fills what the server asks for first.
    /// `correct`: a stream on the default opens on the server's default by name, where the
    /// server would put it elsewhere.
    fn open(
        config: &Config,
        direction: Direction,
        shared: &Shared,
        callback: &mut Callback,
        correct: bool,
    ) -> Result<Self, Error> {
        let mut connection = Self::connect(shared)?;
        // Every stream hears when its device goes, which a server may not say otherwise; one
        // on the default hears when the defaults change too.
        let follow = config.device.is_none();
        let devices = match direction {
            Direction::Input => SUBSCRIPTION_MASK_SOURCE,
            Direction::Output => SUBSCRIPTION_MASK_SINK,
        };
        let mask = devices | if follow { SUBSCRIPTION_MASK_SERVER } else { 0 };
        connection.call("SUBSCRIBE", SUBSCRIBE, |body| {
            body.u32(mask);
        })?;
        let prefer = if follow && correct {
            ask_defaults(&mut connection, direction)?
        } else {
            None
        };
        let Created {
            channel,
            index,
            device,
            suspended,
            requested,
            buffer,
        } = create(&mut connection, config, direction, prefer.as_deref())?;
        // A server that could not use the device named may have put the stream elsewhere.
        if config.device.as_ref().is_some_and(|named| *named != device) {
            return Err(Error::NoDevice);
        }
        // Asked once the stream is there, so that a change while it opened is not missed, and
        // answered in the stream's loop, which takes all that comes for the stream meanwhile.
        let asking = if follow {
            let asked = connection.send(GET_SERVER_INFO, |_| {});
            Some(asked.map_err(|error| failure("GET_SERVER_INFO", &error))?)
        } else {
            None
        };
        let channels = usize::from(config.channels);
        let mut session = Self {
            connection,
            state: State {
                direction,
                channels,
                channel,
                index,
                device: device.clone(),
                follow,
                refused: prefer.clone().filter(|prefer| *prefer != device),
                default: prefer,
                asking,
                asked: Instant::now(),
                stale: false,
                astray: None,
                suspended,
                heard: Instant::now(),
                requested,
                samples: vec![0.0; (BACKLOG + CHUNK) * channels],
                taken: 0,
                bytes: Vec::with_capacity(CHUNK * channels * 4),
                gaps: 0,
                moved: false,
                buffer: None,
                killed: false,
            },
            device,
        };
        if direction == Direction::Input {
            session.state.samples.clear();
        }
        session.state.check_default();
        // The server starts playback once it has what it asked for first.
        if let Callback::Output(callback) = callback {
            session.fill(callback, shared).map_err(|end| match end {
                End::Panicked => Error::Panicked,
                _ => Error::NoDevice,
            })?;
        }
        session
            .connection
            .set_read_timeout(TICK)
            .map_err(|error| failure("setsockopt", &error))?;
        shared.status.set_buffer(buffer);
        #[cfg(test)]
        {
            *lock(&shared.device) = session.device.clone();
        }
        Ok(session)
    }

    /// Runs on after a stream meant to replace it could not open: on a device the server would
    /// not open the default's stream on, it stays until the default changes again.
    fn resume(&mut self, shared: &Shared) -> Result<(), End> {
        let handle = self.connection.handle().map_err(|_| End::Broken)?;
        {
            let mut socket = lock(&shared.socket);
            if shared.stopped() {
                return Err(End::Stop);
            }
            *socket = Some(handle);
        }
        self.state.refused.clone_from(&self.state.default);
        self.state.check_default();
        Ok(())
    }

    /// Connects, with the socket where a drop can shut it down before the handshake.
    fn connect(shared: &Shared) -> Result<Connection, Error> {
        // Against the drop's store of `stop` and load of `connecting`: a drop either sees this
        // and does not wait for a connect it cannot cut short, or this sees the drop.
        shared.connecting.store(true, Ordering::SeqCst);
        let connected = if shared.stopped() {
            Err(Error::NoDevice)
        } else {
            Connection::connect()
        };
        shared.connecting.store(false, Ordering::SeqCst);
        let mut connection = connected?;
        {
            let handle = connection
                .handle()
                .map_err(|error| failure("dup", &error))?;
            let mut socket = lock(&shared.socket);
            // A drop that came first has shut the last one down, and will not see this one.
            if shared.stopped() {
                return Err(Error::NoDevice);
            }
            *socket = Some(handle);
        }
        connection.handshake()?;
        Ok(connection)
    }

    /// Keeps the stream running until something ends it.
    fn serve(&mut self, callback: &mut Callback, shared: &Shared) -> End {
        loop {
            if shared.stopped() {
                return End::Stop;
            }
            let served = match callback {
                Callback::Output(callback) => self.fill(callback, shared),
                Callback::Input(callback) => self.pass(callback, shared),
            };
            if let Err(end) = served {
                return end;
            }
            // Captured audio waiting goes out a piece at a time, with what came meanwhile read
            // in between, so that a slow callback is seen as one.
            let waiting = self.state.direction == Direction::Input
                && self.state.samples.len() - self.state.taken >= self.state.channels;
            let read = if waiting {
                self.drain()
            } else {
                // What came with the frame waited for is read too, or it would wait a pass.
                match self.connection.frame() {
                    Ok(frame) => self.state.take(frame).and_then(|()| self.drain()),
                    Err(error) if timed_out(&error) => Ok(false),
                    Err(error) => Err(error),
                }
            };
            if let Err(error) = read {
                return if shared.stopped() {
                    End::Stop
                } else {
                    let _ = error;
                    End::Broken
                };
            }
            if let Some(end) = self.after(shared) {
                return end;
            }
        }
    }

    /// Reads all that has come, without waiting.
    fn drain(&mut self) -> io::Result<bool> {
        let mut any = false;
        while let Some(frame) = self.connection.try_frame()? {
            self.state.take(frame)?;
            any = true;
        }
        Ok(any)
    }

    /// Acts on what the frames read said; returns why the session ends, if it does.
    fn after(&mut self, shared: &Shared) -> Option<End> {
        let state = &mut self.state;
        for _ in 0..mem::take(&mut state.gaps) {
            shared.status.add_gap();
        }
        if let Some(buffer) = state.buffer.take() {
            shared.status.set_buffer(buffer);
        }
        if mem::take(&mut state.moved) {
            if state.device != self.device {
                shared.status.add_move();
                self.device = state.device.clone();
                #[cfg(test)]
                {
                    *lock(&shared.device) = self.device.clone();
                }
            }
            state.check_default();
        }
        if state.killed {
            return Some(End::Killed);
        }
        // A server owes every request an answer; one that has not come is asked again.
        if state.asking.is_some_and(|tag| tag != u32::MAX) && state.asked.elapsed() >= wire::ANSWER
        {
            state.asking = Some(u32::MAX);
        }
        if state.asking == Some(u32::MAX) {
            match self.connection.send(GET_SERVER_INFO, |_| {}) {
                Ok(tag) => {
                    state.asking = Some(tag);
                    state.asked = Instant::now();
                }
                Err(_) => return Some(End::Broken),
            }
        }
        // A default heard while a request for the defaults is under way may be gone already.
        if state.asking.is_none() && state.astray.is_some_and(|since| since.elapsed() >= FOLLOW) {
            return Some(End::Reopen(true));
        }
        if !state.suspended && state.heard.elapsed() >= STALL {
            return Some(End::Reopen(false));
        }
        None
    }

    /// Gives the server the audio it asked for, a call's worth at a time.
    fn fill(&mut self, callback: &mut OnOutput, shared: &Shared) -> Result<(), End> {
        let state = &mut self.state;
        let frame = state.channels * 4;
        while state.requested >= frame {
            if shared.stopped() {
                return Err(End::Stop);
            }
            let frames = (state.requested / frame).min(CHUNK);
            let samples = &mut state.samples[..frames * state.channels];
            samples.fill(0.0);
            if !call(|| callback(samples)) {
                return Err(End::Panicked);
            }
            state.bytes.clear();
            state
                .bytes
                .extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
            if self
                .connection
                .send_audio(state.channel, &state.bytes)
                .is_err()
            {
                return Err(if shared.stopped() {
                    End::Stop
                } else {
                    End::Broken
                });
            }
            state.requested -= frames * frame;
            shared.status.add_frames(frames as u64);
        }
        Ok(())
    }

    /// Passes on a call's worth of the audio captured.
    fn pass(&mut self, callback: &mut OnInput, shared: &Shared) -> Result<(), End> {
        let state = &mut self.state;
        // Whole frames only: a frame cut between two calls would swap the channels after it.
        let waiting = (state.samples.len() - state.taken) / state.channels * state.channels;
        if waiting == 0 {
            return Ok(());
        }
        if shared.stopped() {
            return Err(End::Stop);
        }
        let n = waiting.min(CHUNK * state.channels);
        let samples = &state.samples[state.taken..state.taken + n];
        if !call(|| callback(samples)) {
            return Err(End::Panicked);
        }
        state.taken += n;
        if state.taken == state.samples.len() {
            state.samples.clear();
            state.taken = 0;
        } else if state.taken >= BACKLOG * state.channels {
            state.samples.drain(..state.taken);
            state.taken = 0;
        }
        shared.status.add_frames((n / state.channels) as u64);
        Ok(())
    }
}

fn timed_out(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

impl State {
    /// How much the server buffers, from the attributes it sends for the stream.
    fn buffered(&self, reader: &mut Reader<'_>) -> io::Result<Duration> {
        reader.u32()?;
        // Playback: the target length, where it starts and how much it asks for at a time.
        // Capture: how much comes at a time.
        let length = reader.u32()?;
        if self.direction == Direction::Output {
            reader.u32()?;
            reader.u32()?;
        }
        Ok(buffered(length, self.channels, reader.usec()?))
    }

    /// Notes whether the stream is off the default it follows, and since when.
    fn check_default(&mut self) {
        let astray = self.follow
            && self.default.as_ref().is_some_and(|default| {
                *default != self.device && Some(default) != self.refused.as_ref()
            });
        match (astray, self.astray) {
            (true, None) => self.astray = Some(Instant::now()),
            (false, _) => self.astray = None,
            (true, Some(_)) => {}
        }
    }

    /// Takes in a frame from the server.
    fn take(&mut self, frame: Frame<'_>) -> io::Result<()> {
        let (command, tag, mut reader) = match frame {
            Frame::Audio(channel, data) => {
                if channel == self.channel && self.direction == Direction::Input {
                    self.capture(data);
                }
                return Ok(());
            }
            Frame::Packet(command, tag, reader) => (command, tag, reader),
        };
        let ours =
            |reader: &mut Reader<'_>, channel| -> io::Result<bool> { Ok(reader.u32()? == channel) };
        match command {
            REQUEST if ours(&mut reader, self.channel)? => {
                self.requested = self.requested.saturating_add(reader.u32()? as usize);
                self.heard = Instant::now();
            }
            UNDERFLOW | OVERFLOW if ours(&mut reader, self.channel)? => self.gaps += 1,
            PLAYBACK_STREAM_KILLED | RECORD_STREAM_KILLED if ours(&mut reader, self.channel)? => {
                self.killed = true;
            }
            PLAYBACK_STREAM_MOVED | RECORD_STREAM_MOVED if ours(&mut reader, self.channel)? => {
                self.index = reader.u32()?;
                let device = reader.string()?.ok_or_else(wire::broken)?;
                // A stream on a device named does not go to another.
                if !self.follow && device != self.device {
                    self.killed = true;
                }
                self.device = device;
                self.suspended = reader.bool()?;
                self.buffer = Some(self.buffered(&mut reader)?);
                self.moved = true;
                self.heard = Instant::now();
            }
            // Only playback's: libpulse would misread capture's, so servers do not send it.
            PLAYBACK_BUFFER_ATTR_CHANGED if ours(&mut reader, self.channel)? => {
                self.buffer = Some(self.buffered(&mut reader)?);
            }
            PLAYBACK_STREAM_SUSPENDED | RECORD_STREAM_SUSPENDED
                if ours(&mut reader, self.channel)? =>
            {
                self.suspended = reader.bool()?;
                self.heard = Instant::now();
            }
            SUBSCRIBE_EVENT => {
                let event = reader.u32()?;
                let index = reader.u32()?;
                let devices = match self.direction {
                    Direction::Input => EVENT_SOURCE,
                    Direction::Output => EVENT_SINK,
                };
                let facility = event & EVENT_FACILITY_MASK;
                // PipeWire may suspend a stream whose device went rather than end it.
                if facility == devices
                    && event & EVENT_TYPE_MASK == EVENT_REMOVE
                    && index == self.index
                {
                    self.killed = true;
                }
                // The defaults are the server's; one request at a time asks for them, and a
                // change while one is under way may not be in its answer.
                if self.follow && facility == EVENT_SERVER {
                    match self.asking {
                        None => self.asking = Some(u32::MAX),
                        Some(u32::MAX) => {}
                        Some(_) => self.stale = true,
                    }
                }
            }
            REPLY if self.asking == Some(tag) => {
                self.asking = mem::take(&mut self.stale).then_some(u32::MAX);
                let (sink, source) = defaults(reader)?;
                let default = match self.direction {
                    Direction::Input => source,
                    Direction::Output => sink,
                };
                // A new default gets the server its own time to move the stream there.
                if default != self.default {
                    self.refused = None;
                    self.astray = None;
                }
                self.default = default;
                self.check_default();
            }
            ERROR if self.asking == Some(tag) => {
                self.asking = mem::take(&mut self.stale).then_some(u32::MAX);
            }
            _ => {}
        }
        Ok(())
    }

    /// Keeps captured audio for the callback, dropping the oldest when the callback falls
    /// behind.
    fn capture(&mut self, data: &[u8]) {
        self.heard = Instant::now();
        let mut data = data;
        // A sample split between two pieces.
        if !self.bytes.is_empty() {
            let need = 4 - self.bytes.len();
            let (head, rest) = data.split_at(need.min(data.len()));
            self.bytes.extend_from_slice(head);
            data = rest;
            if self.bytes.len() == 4 {
                let sample = f32::from_le_bytes([
                    self.bytes[0],
                    self.bytes[1],
                    self.bytes[2],
                    self.bytes[3],
                ]);
                self.samples.push(sample);
                self.bytes.clear();
            }
        }
        let (samples, rest) = data.as_chunks::<4>();
        self.samples
            .extend(samples.iter().map(|bytes| f32::from_le_bytes(*bytes)));
        self.bytes.extend_from_slice(rest);
        let waiting = (self.samples.len() - self.taken) / self.channels;
        if waiting > BACKLOG {
            // The newest call's worth stays; what is dropped is a gap.
            let keep = CHUNK * self.channels;
            let whole = self.samples.len() - self.samples.len() % self.channels;
            self.samples.drain(..whole - keep);
            self.taken = 0;
            self.gaps += 1;
        }
    }
}

/// Checks that a device is there: the servers refuse a stream on one that is not with codes
/// that differ (PulseAudio's INVALID for a name it would not give a device, PipeWire's IO),
/// where a lookup says NOENTITY, or INVALID for such a name.
fn lookup(connection: &mut Connection, direction: Direction, device: &str) -> Result<(), Error> {
    let (call, command) = match direction {
        Direction::Input => ("LOOKUP_SOURCE", LOOKUP_SOURCE),
        Direction::Output => ("LOOKUP_SINK", LOOKUP_SINK),
    };
    match connection.call(call, command, |body| {
        body.string(Some(device));
    }) {
        Ok(_) => Ok(()),
        Err(Error::Os { code, .. }) if code == wire::ERR_INVALID.cast_signed() => {
            Err(Error::NoDevice)
        }
        Err(error) => Err(error),
    }
}

/// How much the server buffers: `length` bytes, and the device's latency in µs.
fn buffered(length: u32, channels: usize, latency: u64) -> Duration {
    let rate = f64::from(RATE) * 4.0 * channels as f64;
    Duration::from_secs_f64(f64::from(length) / rate) + Duration::from_micros(latency)
}

/// A stream the server made.
struct Created {
    /// The stream's channel on the connection.
    channel: u32,
    /// Its device, by index and by name, and whether that is suspended.
    index: u32,
    device: String,
    suspended: bool,
    /// The bytes the server asks for first.
    requested: usize,
    /// How much the server buffers.
    buffer: Duration,
}

/// Creates the stream on the connection, on `prefer` if the stream is on the default.
fn create(
    connection: &mut Connection,
    config: &Config,
    direction: Direction,
    prefer: Option<&str>,
) -> Result<Created, Error> {
    let version = connection.version;
    let channels = config.channels as u8;
    let frame = 4 * u32::from(channels);
    let bytes = |ms: u32| RATE / 1000 * ms * frame;
    let positions: &[u8] = if channels == 1 {
        &[POSITION_MONO]
    } else {
        &[POSITION_FRONT_LEFT, POSITION_FRONT_RIGHT]
    };
    let follow = config.device.is_none();
    let (call, command, name) = match direction {
        Direction::Input => ("CREATE_RECORD_STREAM", CREATE_RECORD_STREAM, "Capture"),
        Direction::Output => ("CREATE_PLAYBACK_STREAM", CREATE_PLAYBACK_STREAM, "Playback"),
    };
    if let Some(device) = &config.device {
        lookup(connection, direction, device)?;
    }
    let output = direction == Direction::Output;
    // The fields of pa_stream_connect_playback and _record, for this version (pulse/stream.c).
    let reply = connection.call(call, command, |body| {
        body.sample_spec(SAMPLE_FLOAT32LE, channels, RATE)
            .channel_map(positions)
            .u32(INVALID_INDEX)
            .string(config.device.as_deref().or(prefer))
            // The longest the server's queue may grow: its own choice.
            .u32(u32::MAX)
            // Not corked: it runs at once.
            .bool(false);
        if output {
            // 20 ms in all, the server choosing how much of it starts playback and how much
            // it asks for at a time.
            body.u32(bytes(20))
                .u32(u32::MAX)
                .u32(u32::MAX)
                .u32(0)
                .cvolume(channels, VOLUME_NORM);
        } else {
            body.u32(bytes(10));
        }
        // No remapping or remixing, nothing fixed to the device's format, moved only when on
        // the default, no variable rate.
        body.bool(false)
            .bool(false)
            .bool(false)
            .bool(false)
            .bool(false)
            .bool(!follow)
            .bool(false);
        // Not muted, or no peak detection; the server sets the device's latency to what the
        // stream asks for.
        body.bool(false)
            .bool(true)
            .proplist(&[("media.name", name)]);
        if !output {
            body.u32(INVALID_INDEX);
        }
        if version >= 14 {
            if output {
                body.bool(false);
            }
            body.bool(false);
        }
        if version >= 15 {
            if output {
                body.bool(false);
            }
            body.bool(false).bool(false);
        }
        if version >= 17 && output {
            body.bool(false);
        }
        if version >= 18 && output {
            body.bool(false);
        }
        if (version >= 21 && output) || version >= 22 {
            body.u8(0);
        }
        if version >= 22 && !output {
            body.cvolume(channels, VOLUME_NORM)
                .bool(false)
                .bool(false)
                .bool(false)
                .bool(false)
                .bool(false);
        }
    });
    let reply = match (reply, &config.device) {
        // pipewire-pulse refuses with IO a device that went since the lookup, and a stream on
        // the default when there is no device at all.
        (Err(error @ Error::Os { .. }), Some(device)) => {
            lookup(connection, direction, device)?;
            return Err(error);
        }
        (Err(error @ Error::Os { .. }), None) => {
            return Err(if infos(connection, direction)?.is_empty() {
                Error::NoDevice
            } else {
                error
            });
        }
        (reply, _) => reply?,
    };
    let read = || -> io::Result<Created> {
        let mut r = reply.reader();
        let channel = r.u32()?;
        r.u32()?;
        let requested = if output { r.u32()? as usize } else { 0 };
        r.u32()?;
        // Playback: the target length, where it starts and how much it asks for at a time.
        // Capture: how much comes at a time.
        let length = r.u32()?;
        if output {
            r.u32()?;
            r.u32()?;
        }
        let (format, got, rate) = r.sample_spec()?;
        let map = r.channel_map()?;
        let index = r.u32()?;
        let device = r.string()?.ok_or_else(wire::broken)?;
        let suspended = r.bool()?;
        let latency = r.usec()?;
        if (version >= 21 && output) || version >= 22 {
            r.format_info()?;
        }
        r.end()?;
        if channel == INVALID_INDEX
            || (format, got, rate) != (SAMPLE_FLOAT32LE, channels, RATE)
            || map.len() != usize::from(channels)
        {
            return Err(wire::broken());
        }
        let buffer = buffered(length, usize::from(channels), latency);
        Ok(Created {
            channel,
            index,
            device,
            suspended,
            requested,
            buffer,
        })
    };
    read().map_err(|error| failure(call, &error))
}
