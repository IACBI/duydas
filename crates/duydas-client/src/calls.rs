//! The user's place in a call: getting it over the gateway, running the [`voice`] on
//! it, and getting it again when it is lost (ADR 0115, ADR 0116).
//!
//! A thread of its own does that, as the devices can take a while to open. It has a queue, in which
//! the user's wishes, the server's answers and the news of the voice come one after the other. What
//! it wants the server to know goes through [`Gateway::run`](crate::gateway::Gateway::run).

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::mem;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use duydas_net::tls::ClientConfig;
use duydas_proto::v1::{
    CallEnded, CallJoined, ClientFrameKind, ErrorCode, JoinCall, LeaveCall, SetMuted,
};
pub use duydas_sys::held;
use duydas_sys::held::{Key, Watch};
use duydas_voice::ice::{Candidate, Credentials, Kind};
use duydas_voice::transport::Failure;

use crate::address::Address;
use crate::secret::Secret;
use crate::server::{Server, is_token};
use crate::voice::{self, Call, Config, Hears, Identity, Place, Plays, Tunnel};
use crate::wire::Nudge;

#[cfg(test)]
mod tests;

/// How long a call that broke is tried to be joined again. After that the user may have gone, and
/// the microphone does not open by itself any more.
const GIVE_UP: Duration = Duration::from_secs(120);
/// How long the server has for an answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);
/// The wait after the second failure in a row. The first has none, and with each more it doubles.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(15);
/// So many failures in a row are enough. They take about as long as [`GIVE_UP`], unless the call is
/// there for a moment each time.
const MOST_FAILURES: u32 = 12;
/// A call that lasted so long before it broke is one that works.
const GOOD_AFTER: Duration = Duration::from_secs(30);
/// The voice goes on for so long after the key to talk came up: many let go with the last syllable.
const TALK_ON: Duration = Duration::from_millis(200);
/// How often it is looked at how late it is.
const TICK: Duration = Duration::from_secs(5);
/// The least time between two mutes that the server is told of. It closes the connection over more than
/// two a second (ADR 0115), and a user can be faster. The last one always gets there.
const BETWEEN_MUTES: Duration = Duration::from_millis(600);
/// A server has one address of each family.
const MOST_ADDRESSES: usize = 8;

/// Where the user is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// In no call.
    Out {
        /// What ended the last one, unless the user did.
        why: Option<Why>,
    },
    /// On the way into the call of this channel, or back into it.
    Joining {
        /// Which.
        channel_id: u64,
    },
    /// In the call of this channel.
    In {
        /// Which.
        channel_id: u64,
    },
}

/// When the others hear the user, unless they are muted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Talk {
    /// Always.
    #[default]
    Open,
    /// Only while they hold a key, whichever program has the keyboard (ADR 0118).
    Held {
        /// Which. Where the system asks the user for it, this is what they are offered. `None` if
        /// there is none, and then nobody hears them.
        key: Option<Key>,
        /// What it is for, in the user's language, if the system asks them.
        purpose: String,
    },
}

/// What the user's place in a call has new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The user is somewhere else now.
    State(State),
    /// From now on these sources speak and no others, as [`voice::Event::Speaking`] has it. The server
    /// says whose they are. Nobody does once the voice is over, which is told too.
    Speaking(Vec<u32>),
    /// Whether the devices work changed, as [`voice::Event::Devices`] has it. After each
    /// [`State::In`] they do, until this says otherwise.
    Devices {
        /// The microphone does.
        microphone: bool,
        /// The speakers do.
        speakers: bool,
    },
    /// The key to talk is watched from now on. `Some` with what the system calls it, where it asks
    /// the user for it, which may be empty.
    Key(Option<String>),
    /// The key to talk cannot be watched, or not any more. Nobody hears the user until they join anew
    /// or choose something else.
    NoKey(held::Why),
    /// Whether the user holds the key to talk. They can be muted nevertheless.
    Talks(bool),
}

/// Why the user is in no call any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// The server does not let them in, or not any more. With [`ErrorCode::CALL_ELSEWHERE`] they
    /// joined on another device, with [`ErrorCode::CALL_NO_VOICE`] the server has no calls, and with
    /// [`ErrorCode::TOO_MANY`] there is no place left.
    Refused(ErrorCode),
    /// The microphone cannot be used.
    Microphone,
    /// The speakers cannot be used.
    Speakers,
    /// Voice does not get to the server or back, such as in a network that blocks UDP.
    NoWay,
    /// There is no connection to the server, or none that came back soon enough, or the server does
    /// not answer.
    Offline,
    /// Something else failed on this machine.
    System,
}

/// The user's place in a call. Dropping it leaves the call, and waits until the devices are released.
pub struct Calls {
    words: Sender<Word>,
    line: Arc<Mutex<Line>>,
    thread: Option<JoinHandle<()>>,
}

/// What goes to the server over the connection that is there now.
#[derive(Default)]
struct Line {
    /// Each connection has one. What is meant for one before is not sent.
    number: u64,
    /// The server that it goes to, and whom to trust for its certificate.
    server: Option<(Address, Arc<ClientConfig>)>,
    nudge: Option<Nudge>,
    out: VecDeque<ClientFrameKind>,
    /// The number of the last time that a place was asked for, as long as an answer to it is news. Each
    /// is let through once: while a device opens, a server could fill the memory with them.
    awaits_place: Option<u64>,
    awaits_end: Option<u64>,
    /// Nothing more is to be done, also of what waits already.
    is_over: bool,
}

impl Line {
    /// Another connection is there. This gives its number.
    fn begin(&mut self, nudge: Option<Nudge>) -> u64 {
        self.number += 1;
        self.nudge = nudge;
        self.out.clear();
        (self.awaits_place, self.awaits_end) = (None, None);
        self.number
    }
}

/// Something that the thread hears.
enum Word {
    Join(u64, Config),
    Leave,
    Mute(bool),
    Talk(Talk),
    /// Of the key that is watched with this number.
    Key(u64, held::Event),
    Volume(f32),
    Volumes(Vec<(u32, f32)>),
    /// The connection with this number is there, and the server has calls for so many.
    Online(u64, u32),
    Offline,
    /// There will be no other connection.
    Over,
    Joined(Box<CallJoined>),
    Ended(CallEnded),
    /// From the voice that was started with this number.
    Voice(u64, voice::Event),
    Stop,
}

impl fmt::Debug for Calls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Calls").finish_non_exhaustive()
    }
}

impl Calls {
    /// In no call yet. `tell` hears of each change, on a thread of this, and has to return soon.
    ///
    /// Dropping this tells nothing. It is not to be dropped while a lock is held that `tell` waits
    /// for. If `tell` itself drops it, the devices are released soon after.
    ///
    /// # Errors
    ///
    /// The system's, if there is no thread.
    pub fn new(tell: impl FnMut(News) + Send + 'static) -> std::io::Result<Self> {
        Self::with(Devices, tell)
    }

    /// The same on other devices than the system's, such as in a test, where nobody holds a key to
    /// talk. See [`Call::start_on`].
    ///
    /// # Errors
    ///
    /// The system's, if there is no thread.
    pub fn on_devices(
        open: impl Fn(&Config, Hears, Plays) -> Result<Box<dyn Any>, voice::Error>
        + Send
        + Sync
        + 'static,
        tell: impl FnMut(News) + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::with(Others(Arc::new(open)), tell)
    }

    fn with(
        voices: impl Voices + Send + 'static,
        tell: impl FnMut(News) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (words, heard) = channel();
        let line = Arc::default();
        let mut seat = Seat::new(voices, Box::new(tell), Arc::clone(&line), words.clone());
        let thread = thread::Builder::new()
            .name("call".to_owned())
            .spawn(move || seat.run(&heard))?;
        Ok(Self {
            words,
            line,
            thread: Some(thread),
        })
    }

    /// Goes into the call of this channel, with these devices, and out of any other. In place of one
    /// that is not connected the default is used. In the same channel it joins anew, such as with
    /// other devices. From then on it comes back by itself for
    /// two minutes whenever the call breaks. Whether they are muted stays as it is.
    pub fn join(&self, channel_id: u64, config: Config) {
        self.say(Word::Join(channel_id, config));
    }

    /// Leaves the call, or gives up getting into it.
    pub fn leave(&self) {
        self.say(Word::Leave);
    }

    /// Stops sending voice, or starts again. The others are told.
    pub fn set_muted(&self, muted: bool) {
        self.say(Word::Mute(muted));
    }

    /// Sets when the others hear the user. It holds for later calls too, and a call that they are in
    /// goes on with it at once.
    pub fn set_talk(&self, talk: Talk) {
        self.say(Word::Talk(talk));
    }

    /// See [`Call::set_volume`]. It holds for later calls too.
    pub fn set_volume(&self, volume: f32) {
        self.say(Word::Volume(volume));
    }

    /// See [`Call::set_source_volumes`]. It holds until this is called again, also for later calls. Each
    /// member of a call has another source whenever they join, so it is to be told anew then.
    pub fn set_source_volumes(&self, volumes: Vec<(u32, f32)>) {
        self.say(Word::Volumes(volumes));
    }

    fn say(&self, word: Word) {
        let _ = self.words.send(word);
    }

    /// The server let the client in.
    pub(crate) fn connected(&self, nudge: Nudge, server: &Server, most_in_call: u32) {
        // Under the lock, so that the thread cannot say anything for it before it hears of it.
        let mut line = lock(&self.line);
        let number = line.begin(Some(nudge));
        line.server = Some(server.origin());
        self.say(Word::Online(number, most_in_call));
    }

    /// Puts several into the queue, and wakes the connection only once. Or there is none yet.
    #[cfg(test)]
    pub(crate) fn say_together(&self, kinds: Vec<ClientFrameKind>) -> bool {
        let mut line = lock(&self.line);
        if line.nudge.is_some() {
            line.out.extend(kinds);
        }
        line.nudge.as_ref().map(Nudge::wake).is_some()
    }

    pub(crate) fn disconnected(&self) {
        if lock(&self.line).nudge.take().is_some() {
            self.say(Word::Offline);
        }
    }

    /// What is to be sent next.
    pub(crate) fn next(&self) -> Option<ClientFrameKind> {
        lock(&self.line).out.pop_front()
    }

    /// The gateway has ended for good.
    pub(crate) fn over(&self) {
        self.disconnected();
        self.say(Word::Over);
    }

    pub(crate) fn joined(&self, joined: CallJoined) {
        let is_news = |id: &mut u64| *id == joined.join_id;
        if lock(&self.line).awaits_place.take_if(is_news).is_some() {
            self.say(Word::Joined(Box::new(joined)));
        }
    }

    pub(crate) fn ended(&self, ended: CallEnded) {
        let is_news = |id: &mut u64| *id == ended.join_id;
        if lock(&self.line).awaits_end.take_if(is_news).is_some() {
            self.say(Word::Ended(ended));
        }
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        lock(&self.line).is_over = true;
        self.say(Word::Stop);
        // `tell` may drop this, and the thread cannot wait for itself.
        let is_here = |thread: &JoinHandle<()>| thread.thread().id() == thread::current().id();
        if let Some(thread) = self.thread.take().filter(|thread| !is_here(thread)) {
            let _ = thread.join();
        }
    }
}

fn lock(line: &Mutex<Line>) -> MutexGuard<'_, Line> {
    line.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What runs the voice. Dropping it ends the voice.
trait Voice {
    fn set_muted(&self, muted: bool);
    fn set_volume(&self, volume: f32);
    fn set_source_volumes(&self, volumes: Vec<(u32, f32)>);
}

impl Voice for Call {
    fn set_muted(&self, muted: bool) {
        Self::set_muted(self, muted);
    }

    fn set_volume(&self, volume: f32) {
        Self::set_volume(self, volume);
    }

    fn set_source_volumes(&self, volumes: Vec<(u32, f32)>) {
        Self::set_source_volumes(self, volumes);
    }
}

type Tell = Box<dyn FnMut(voice::Event) + Send>;
type TellKey = Box<dyn FnMut(held::Event) + Send>;

trait Voices {
    type Voice: Voice + Send;

    /// What to start with when the user goes into a call, and to stay with for as long as it lasts.
    fn choose(&self, config: Config) -> Config {
        config
    }

    /// Watches a key until what this gives is dropped.
    fn watch(&self, key: Option<Key>, purpose: &str, tell: TellKey) -> Box<dyn Any + Send> {
        Box::new(Watch::start(key, purpose, tell))
    }

    fn start(
        &mut self,
        config: &Config,
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: Tell,
    ) -> Result<Self::Voice, voice::Error>;
}

/// The real ones.
struct Devices;

impl Voices for Devices {
    type Voice = Call;

    fn choose(&self, config: Config) -> Config {
        config.or_default()
    }

    fn start(
        &mut self,
        config: &Config,
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: Tell,
    ) -> Result<Call, voice::Error> {
        Call::start(config, muted, identity, place, tell)
    }
}

struct Others<F>(Arc<F>);

impl<F> Voices for Others<F>
where
    F: Fn(&Config, Hears, Plays) -> Result<Box<dyn Any>, voice::Error> + Send + Sync + 'static,
{
    type Voice = Call;

    /// Nobody holds a key on these.
    fn watch(&self, _: Option<Key>, _: &str, _: TellKey) -> Box<dyn Any + Send> {
        Box::new(())
    }

    fn start(
        &mut self,
        config: &Config,
        muted: bool,
        identity: &Identity,
        place: &Place,
        tell: Tell,
    ) -> Result<Call, voice::Error> {
        let open = Arc::clone(&self.0);
        Call::start_on(
            config,
            muted,
            identity,
            place,
            tell,
            move |config, hears, plays| open(config, hears, plays),
        )
    }
}

/// A moment by both clocks. One of them stands still while the computer sleeps, on some systems.
#[derive(Clone, Copy, Debug)]
struct Moment {
    clock: Instant,
    wall: SystemTime,
}

impl Moment {
    fn now() -> Self {
        Self {
            clock: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// How long it is since `earlier`, by the clock that says more.
    fn since(&self, earlier: &Self) -> Duration {
        let wall = self.wall.duration_since(earlier.wall).unwrap_or_default();
        let clock = self.clock.saturating_duration_since(earlier.clock);
        clock.max(wall)
    }
}

/// What the user wants.
struct Wish {
    channel_id: u64,
    config: Config,
    /// When they said so, or were in the call last.
    good_at: Moment,
    /// When they said so, or the place was asked for in which they were last. Whoever joined on another
    /// device since is there.
    asked_at: Moment,
    /// They were in it since they said so.
    was_in: bool,
    /// What went wrong last.
    trouble: Option<Why>,
    /// How often in a row it did not work.
    failures: u32,
    step: Step,
}

/// How far it is.
enum Step {
    /// The next try is then, or once there is a connection.
    Waiting(Instant),
    /// The server is asked.
    Asked { at: Moment, identity: Identity },
    /// The server gave a place that was asked for then, and the voice is on its way there.
    Connecting(Moment),
    /// Since then.
    In(Instant),
}

/// What the thread runs.
struct Seat<V: Voices> {
    voices: V,
    tell: Box<dyn FnMut(News) + Send>,
    line: Arc<Mutex<Line>>,
    words: Sender<Word>,
    /// The connection, and for how many the server has calls.
    online: Option<(u64, u32)>,
    muted: bool,
    talk: Talk,
    /// The key to talk, while the user is in a call or on the way into one.
    key: Option<Box<dyn Any + Send>>,
    /// Of the last key that was watched. No number is used again.
    key_number: u64,
    /// It is down.
    is_held: bool,
    /// It came up, and the voice goes on until then.
    talks_until: Option<Instant>,
    /// What was told of that last.
    talks: bool,
    volume: f32,
    source_volumes: Vec<(u32, f32)>,
    wish: Option<Wish>,
    /// Of the last time that the server was asked. No number is used again.
    join_id: u64,
    /// The server may have a place for that on this connection.
    is_asked: bool,
    /// What the server knows of the muting, and when it may be told again.
    said_muted: bool,
    mute_not_before: Option<Instant>,
    /// The server does not want to be asked before. That is about the user, on any connection.
    not_before: Option<Instant>,
    /// With the number that was asked with for its place. It goes on while another place is asked for.
    voice: Option<(u64, V::Voice)>,
    /// As it was told.
    is_anyone_speaking: bool,
    told: State,
}

impl<V: Voices> Seat<V> {
    fn new(
        voices: V,
        tell: Box<dyn FnMut(News) + Send>,
        line: Arc<Mutex<Line>>,
        words: Sender<Word>,
    ) -> Self {
        Self {
            voices,
            tell,
            line,
            words,
            online: None,
            muted: false,
            talk: Talk::Open,
            key: None,
            key_number: 0,
            is_held: false,
            talks_until: None,
            talks: false,
            volume: 1.0,
            source_volumes: Vec::new(),
            wish: None,
            join_id: 0,
            is_asked: false,
            said_muted: false,
            mute_not_before: None,
            not_before: None,
            voice: None,
            is_anyone_speaking: false,
            told: State::Out { why: None },
        }
    }

    fn run(&mut self, heard: &Receiver<Word>) {
        loop {
            let now = Moment::now();
            let word = match self.deadline(now) {
                None => heard.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => heard.recv_timeout(at.saturating_duration_since(now.clock)),
            };
            if lock(&self.line).is_over {
                break;
            }
            match word {
                Ok(Word::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(word) => self.hear(word, Moment::now()),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.look(Moment::now());
        }
        drop(self.voice.take());
        self.key = None;
        self.give_back();
    }

    /// When there is something to do, if nothing comes before.
    fn deadline(&self, now: Moment) -> Option<Instant> {
        let wish = self.wish.as_ref()?;
        let mute = self.mute_not_before.filter(|_| self.has_to_say_muted());
        // While the computer sleeps, the clock that is waited by may stand still. So the other one is
        // looked at now and then.
        let tick = now.clock + TICK;
        let next = match wish.step {
            Step::Waiting(at) if self.online.is_some() => self.not_too_early(at).min(tick),
            Step::Asked { at, .. } => (at.clock + ANSWER_WITHIN).min(tick),
            Step::Waiting(_) | Step::Connecting(_) | Step::In(_) => tick,
        };
        let left = GIVE_UP.saturating_sub(now.since(&wish.good_at));
        let dues = [Some(next), Some(now.clock + left), mute, self.talks_until];
        dues.into_iter().flatten().min()
    }

    fn hear(&mut self, word: Word, now: Moment) {
        // Before the word, which may have waited for as long as the computer slept.
        if !matches!(word, Word::Join(..) | Word::Leave) {
            self.expire(now);
        }
        match word {
            Word::Join(channel_id, config) => {
                self.end_voice();
                self.give_back();
                // Not when there is a place: that may be later, or for a call that comes back by
                // itself. The user may be elsewhere then, and their headset with them, and no other
                // microphone is to be opened, nor the call played to a room.
                let config = self.voices.choose(config);
                // Also anew if it is watched already: it may be the key that did not work.
                self.watch_key();
                self.wish = Some(Wish {
                    channel_id,
                    config,
                    good_at: now,
                    asked_at: now,
                    was_in: false,
                    trouble: None,
                    failures: 0,
                    step: Step::Waiting(now.clock),
                });
                self.tell(State::Joining { channel_id });
            }
            Word::Leave => self.leave(None),
            Word::Mute(muted) => {
                self.muted = muted;
                // What was left of the last word is not sent later either.
                self.talks_until = self.talks_until.filter(|_| !muted);
                self.open_or_close();
            }
            Word::Talk(talk) => {
                let is_same_key = match (&self.talk, &talk) {
                    (Talk::Held { key: before, .. }, Talk::Held { key, .. }) => before == key,
                    (before, talk) => before == talk,
                };
                self.talk = talk;
                if self.wish.is_some() && !is_same_key {
                    self.watch_key();
                }
            }
            Word::Key(number, event) if self.key.is_some() && number == self.key_number => {
                self.hear_key(event, now);
            }
            Word::Volume(volume) => {
                self.volume = volume;
                if let Some((_, voice)) = &self.voice {
                    voice.set_volume(volume);
                }
            }
            Word::Volumes(volumes) => {
                self.source_volumes = volumes;
                if let Some((_, voice)) = &self.voice {
                    voice.set_source_volumes(self.source_volumes.clone());
                }
            }
            Word::Online(number, most_in_call) => {
                self.online = Some((number, most_in_call));
                // The server ends the place with the connection that it was asked for on, so
                // another one is needed. The voice goes on until it is there.
                self.again(now, false);
            }
            Word::Offline => {
                self.online = None;
                self.is_asked = false;
                // One that is in the call may go on until there is another place. Nobody is to be
                // heard before they are told that they are in it.
                if (self.wish.as_ref()).is_some_and(|wish| matches!(wish.step, Step::Connecting(_)))
                {
                    self.end_voice();
                }
                if let Some(wish) = &mut self.wish {
                    if !matches!(wish.step, Step::Waiting(_)) {
                        wish.step = Step::Waiting(now.clock);
                    }
                    let channel_id = wish.channel_id;
                    self.tell(State::Joining { channel_id });
                }
            }
            Word::Over => self.leave(Some(Why::Offline)),
            Word::Joined(joined) => self.joined(*joined, now),
            Word::Ended(ended) if ended.join_id == self.join_id && self.is_asked => {
                self.is_asked = false;
                if self.is_voice(ended.join_id) {
                    self.end_voice();
                }
                self.ended(&ended, now);
            }
            Word::Voice(number, event) if self.is_voice(number) => {
                self.happened(event, now);
            }
            Word::Ended(_) | Word::Voice(..) | Word::Key(..) | Word::Stop => {}
        }
    }

    /// Whether nobody is to hear the user now. When it is not known, nobody is.
    fn is_silent(&self) -> bool {
        let is_closed = self.talk != Talk::Open && !self.is_held && self.talks_until.is_none();
        self.muted || is_closed
    }

    fn open_or_close(&mut self) {
        let talks = self.is_held || self.talks_until.is_some();
        if mem::replace(&mut self.talks, talks) != talks {
            (self.tell)(News::Talks(talks));
        }
        if let Some((_, voice)) = &self.voice {
            voice.set_muted(self.is_silent());
        }
    }

    /// Watches the key that the user chose now, if they did, and none before.
    fn watch_key(&mut self) {
        self.forget_key();
        let Talk::Held { key, purpose } = &self.talk else {
            return;
        };
        self.key_number += 1;
        let (number, words) = (self.key_number, self.words.clone());
        let tell = Box::new(move |event| {
            let _ = words.send(Word::Key(number, event));
        });
        (self.tell)(News::Key(None));
        self.key = Some(self.voices.watch(*key, purpose, tell));
    }

    /// Whoever holds it does not talk any more.
    fn forget_key(&mut self) {
        // First, as on some systems a key cannot be watched twice.
        self.key = None;
        (self.is_held, self.talks_until) = (false, None);
        self.open_or_close();
    }

    fn hear_key(&mut self, event: held::Event, now: Moment) {
        match event {
            held::Event::Held(is_held) => {
                let was_held = mem::replace(&mut self.is_held, is_held);
                if was_held && !is_held {
                    self.talks_until = Some(now.clock + TALK_ON);
                }
                self.open_or_close();
            }
            held::Event::Named(name) => (self.tell)(News::Key(Some(name))),
            held::Event::Lost(why) => {
                self.forget_key();
                (self.tell)(News::NoKey(why));
            }
            _ => {}
        }
    }

    fn is_voice(&self, number: u64) -> bool {
        self.voice.as_ref().is_some_and(|&(its, _)| its == number)
    }

    /// Gives up if it takes too long to get into the call, or back into it.
    fn expire(&mut self, now: Moment) {
        let Some(wish) = &self.wish else {
            return;
        };
        // Also if they are in the call: if the computer slept, the voice does not know yet that it is
        // over.
        if now.since(&wish.good_at) >= GIVE_UP {
            let why = match (self.online, &wish.step) {
                (None, _) => Why::Offline,
                (_, Step::Connecting(_)) => Why::NoWay,
                _ => wish.trouble.unwrap_or(Why::Offline),
            };
            self.leave(Some(why));
        }
    }

    /// Does what is due.
    fn look(&mut self, now: Moment) {
        self.expire(now);
        if self
            .talks_until
            .take_if(|until| *until <= now.clock)
            .is_some()
        {
            self.open_or_close();
        }
        if self.has_to_say_muted() && self.mute_not_before.is_none_or(|at| at <= now.clock) {
            let muted = self.muted;
            self.say(ClientFrameKind::SetMuted(SetMuted { muted }));
            self.said_muted = muted;
            self.mute_not_before = Some(now.clock + BETWEEN_MUTES);
        }
        let not_before = self.not_before;
        let Some(wish) = &mut self.wish else {
            return;
        };
        match &mut wish.step {
            Step::In(since) => {
                wish.good_at = now;
                // Not before, or a call that breaks each time would be joined again without end.
                if now.clock.saturating_duration_since(*since) >= GOOD_AFTER {
                    wish.failures = 0;
                    wish.trouble = None;
                }
            }
            Step::Waiting(at) if (*at).max(not_before.unwrap_or(*at)) <= now.clock => self.ask(now),
            Step::Asked { at, .. } if at.clock + ANSWER_WITHIN <= now.clock => {
                self.failed(Why::Offline, now);
            }
            _ => {}
        }
    }

    fn has_to_say_muted(&self) -> bool {
        self.is_asked && self.said_muted != self.muted
    }

    /// Asks the server for a place.
    fn ask(&mut self, now: Moment) {
        let (Some(wish), Some((_, most))) = (&mut self.wish, self.online) else {
            return;
        };
        if most == 0 {
            return self.leave(Some(Why::Refused(ErrorCode::CALL_NO_VOICE)));
        }
        let Ok(identity) = Identity::new() else {
            return self.leave(Some(Why::System));
        };
        self.join_id += 1;
        let join = JoinCall {
            channel_id: wish.channel_id,
            join_id: self.join_id,
            ice_username: identity.credentials().ufrag().to_owned(),
            ice_password: identity.credentials().password().to_owned(),
            fingerprint: identity.fingerprint().to_vec(),
            muted: self.muted,
            since_ms: u32::try_from(now.since(&wish.asked_at).as_millis()).unwrap_or(u32::MAX),
        };
        wish.step = Step::Asked { at: now, identity };
        self.is_asked = true;
        self.said_muted = self.muted;
        {
            let mut line = lock(&self.line);
            line.awaits_place = Some(self.join_id);
            line.awaits_end = Some(self.join_id);
        }
        self.say(ClientFrameKind::JoinCall(join));
    }

    fn joined(&mut self, joined: CallJoined, now: Moment) {
        let is_asked = |wish: &Wish| matches!(wish.step, Step::Asked { .. });
        if joined.join_id != self.join_id || !self.wish.as_ref().is_some_and(is_asked) {
            return;
        }
        // Before the new voice, as not every system opens a device twice.
        self.end_voice();
        let (number, is_silent) = (self.join_id, self.is_silent());
        let Some(wish) = &mut self.wish else {
            return;
        };
        let Step::Asked { at, identity } = &wish.step else {
            return;
        };
        let words = self.words.clone();
        let tell = Box::new(move |event| {
            let _ = words.send(Word::Voice(number, event));
        });
        let config = &wish.config;
        let server = lock(&self.line).server.clone();
        let started = place(joined, server)
            .ok_or(Why::System)
            .map(|place| self.voices.start(config, is_silent, identity, &place, tell));
        wish.step = Step::Connecting(*at);
        let error = match started {
            Ok(Ok(voice)) => {
                voice.set_volume(self.volume);
                voice.set_source_volumes(self.source_volumes.clone());
                self.voice = Some((number, voice));
                return;
            }
            Ok(Err(error)) => why(&error),
            Err(why) => why,
        };
        self.failed(error, now);
    }

    fn ended(&mut self, ended: &CallEnded, now: Moment) {
        let wait = ended
            .retry_after_ms
            .map(|ms| Duration::from_millis(ms.into()));
        match ended.code {
            ErrorCode::RATE_LIMITED => {
                self.not_before = Some(now.clock + wait.unwrap_or(FIRST_WAIT).min(GIVE_UP));
                self.again(now, true);
            }
            ErrorCode::INTERNAL => {
                self.not_before = wait.map(|wait| now.clock + wait.min(GIVE_UP));
                self.failed(Why::Refused(ErrorCode::INTERNAL), now);
            }
            ErrorCode::CALL_LOST => self.failed(Why::NoWay, now),
            code => self.leave(Some(Why::Refused(code))),
        }
    }

    fn happened(&mut self, event: voice::Event, now: Moment) {
        match event {
            voice::Event::Connected => {
                let Some(wish) = &mut self.wish else {
                    return;
                };
                // While the server is asked for another place, it is not in that one yet.
                let Step::Connecting(asked_at) = wish.step else {
                    return;
                };
                wish.asked_at = asked_at;
                wish.step = Step::In(now.clock);
                wish.was_in = true;
                let channel_id = wish.channel_id;
                self.tell(State::In { channel_id });
            }
            voice::Event::Failed(failure) => {
                let why = match failure {
                    Failure::NoPath => Why::NoWay,
                    _ => Why::System,
                };
                self.lost(why, now);
            }
            voice::Event::Disconnected => self.lost(Why::NoWay, now),
            voice::Event::Speaking(who) => {
                self.is_anyone_speaking = !who.is_empty();
                (self.tell)(News::Speaking(who));
            }
            voice::Event::Devices {
                microphone,
                speakers,
            } => {
                (self.tell)(News::Devices {
                    microphone,
                    speakers,
                });
            }
        }
    }

    /// The voice has ended by itself.
    fn lost(&mut self, why: Why, now: Moment) {
        self.end_voice();
        // Otherwise another place is asked for already, or will be.
        if (self.wish.as_ref())
            .is_some_and(|wish| matches!(wish.step, Step::Connecting(_) | Step::In(_)))
        {
            self.failed(why, now);
        }
    }

    /// It did not work. Whoever was in the call gets back into it if that is possible, and whoever
    /// was not is told.
    fn failed(&mut self, why: Why, now: Moment) {
        match &mut self.wish {
            Some(wish) if wish.was_in && wish.failures < MOST_FAILURES => {
                wish.trouble = Some(why);
                self.again(now, true);
            }
            _ => self.leave(Some(why)),
        }
    }

    /// Begins anew, and later each time that it was a failure.
    fn again(&mut self, now: Moment, has_failed: bool) {
        self.give_back();
        let Some(wish) = &mut self.wish else {
            return;
        };
        let wait = match wish.failures {
            0 => Duration::ZERO,
            failures => (FIRST_WAIT * (1 << (failures - 1).min(8))).min(LONGEST_WAIT),
        };
        if has_failed {
            wish.failures += 1;
        }
        wish.step = Step::Waiting(now.clock + if has_failed { wait } else { Duration::ZERO });
        let channel_id = wish.channel_id;
        self.tell(State::Joining { channel_id });
    }

    fn not_too_early(&self, at: Instant) -> Instant {
        self.not_before.map_or(at, |not_before| at.max(not_before))
    }

    /// The place that was asked for is not used any more, and what the server still says of it is no
    /// news.
    fn give_back(&mut self) {
        if mem::take(&mut self.is_asked) {
            let join_id = self.join_id;
            self.say(ClientFrameKind::LeaveCall(LeaveCall { join_id }));
        }
    }

    /// The user is in no call after this.
    fn leave(&mut self, why: Option<Why>) {
        self.end_voice();
        self.forget_key();
        self.give_back();
        if self.wish.take().is_some() {
            self.tell(State::Out { why });
        }
    }

    /// The others hear a goodbye.
    fn end_voice(&mut self) {
        drop(self.voice.take());
        if mem::take(&mut self.is_anyone_speaking) {
            (self.tell)(News::Speaking(Vec::new()));
        }
    }

    fn say(&self, kind: ClientFrameKind) {
        let mut line = lock(&self.line);
        if self.online.is_some_and(|(number, _)| number == line.number) {
            line.out.push_back(kind);
            if let Some(nudge) = &line.nudge {
                nudge.wake();
            }
        }
    }

    fn tell(&mut self, state: State) {
        if self.told != state && !lock(&self.line).is_over {
            self.told = state.clone();
            (self.tell)(News::State(state));
        }
    }
}

fn why(error: &voice::Error) -> Why {
    match error {
        voice::Error::Microphone(_) => Why::Microphone,
        voice::Error::Speakers(_) => Why::Speakers,
        voice::Error::NoRoute => Why::NoWay,
        _ => Why::System,
    }
}

fn is_of_one_machine(ip: IpAddr) -> bool {
    !ip.is_unspecified() && !ip.is_multicast() && ip != IpAddr::V4(Ipv4Addr::BROADCAST)
}

/// What the server gave, if it makes sense. No device is opened for what does not.
fn place(joined: CallJoined, server: Option<(Address, Arc<ClientConfig>)>) -> Option<Place> {
    let credentials = Credentials::new(&joined.ice_username, &joined.ice_password).ok()?;
    let addresses = joined.addresses.iter().take(MOST_ADDRESSES);
    let candidates: Option<Vec<_>> = addresses
        .zip(1u32..)
        .map(|(address, number)| {
            let ip = match address.ip.len() {
                4 => IpAddr::from(<[u8; 4]>::try_from(&address.ip[..]).ok()?),
                _ => IpAddr::from(<[u8; 16]>::try_from(&address.ip[..]).ok()?),
            };
            let port = u16::try_from(address.port).ok().filter(|&port| port != 0)?;
            if !is_of_one_machine(ip.to_canonical()) {
                return None;
            }
            Some(Candidate {
                kind: Kind::Host,
                address: SocketAddr::new(ip, port),
                // The first is the one that the server would rather have.
                priority: (1 << 31) - number,
                foundation: number.to_string(),
            })
        })
        .collect();
    // An older server gives no ticket, as it has no tunnels.
    let ticket = Some(Secret::new(joined.ticket)).filter(|ticket| is_token(ticket.text()));
    let tunnel = server.zip(ticket).map(|((address, trust), ticket)| Tunnel {
        address,
        trust,
        ticket,
    });
    Some(Place {
        credentials,
        tunnel,
        candidates: candidates.filter(|them| !them.is_empty())?,
        fingerprint: joined.fingerprint.try_into().ok()?,
        ssrc: joined.ssrc,
    })
}
