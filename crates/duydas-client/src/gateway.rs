//! The live connection to the server: what others write comes at once, and what was missed
//! meanwhile comes first (ADR 0070, ADR 0075).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use duydas_core::MOST_FILES;
use duydas_net::websocket::{Code, Connection, Event as Came, Limits};
use duydas_proto::v1::{
    CallMember, ChannelPosition, ClientFrame, ClientFrameKind, ErrorCode, EventKind, File, Hello,
    MessageCreated, Renew, ServerFrame, ServerFrameKind,
};
use duydas_proto::{Message, PROTOCOL_VERSION, close};
use duydas_sys::crypto::{fill_random, wipe};

use crate::calls::Calls;
use crate::outbox::{Next, Outbox, SendId};
use crate::secret::{Secret, wipe_text};
use crate::server::{Error, LONGEST_WAIT, Server};
use crate::session::{Session, lock};
use crate::wire::{Broken, ConnectError, Interrupt, LOOK_EVERY, Nudge, Wire};

#[cfg(test)]
mod tests;

/// For how many channels the server looks at where the client is. The others begin with a
/// [`Update::Resync`] each time.
const POSITIONS: usize = 1000;
/// The longest emoji under a message, in bytes. Longer ones than any there is would be something else.
pub(crate) const LONGEST_EMOJI: usize = 64;
/// The most different emojis under a message. The server has far fewer, and each change of one is
/// told and written with all of them.
pub(crate) const MOST_REACTIONS: usize = 100;
/// The longest name of a user, in bytes, and by far.
pub(crate) const LONGEST_NAME: usize = 1024;
/// The longest send_id. Those of this client have 16 bytes.
const LONGEST_SEND_ID: usize = 64;
/// More people in one call, or in all the calls that a server tells of, make no sense either. An
/// entry that says nothing has two bytes on the way here and many more in memory.
const MOST_IN_CALL: usize = 1000;
const MOST_IN_CALLS: usize = 10_000;
/// A server that has more channels for one user than this makes no sense.
pub(crate) const MOST_CHANNELS: usize = if cfg!(test) { 1500 } else { 10_000 };

/// How much may wait for the server. A server can have answers made without an end, such as to
/// pings, and take only a little of them now and then.
const MOST_UNSENT: usize = 1 << 20;

/// The name of a server's event logs. Positions in them mean something only together with it.
pub type LogId = [u8; 16];

/// What [`Gateway::run`] tells, in the order in which it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Update {
    /// The server's logs are not those that the app knows, such as after a backup was restored, or
    /// the app does not know any yet. What it has of all channels is to be thrown away, but for
    /// what is still to be sent. An [`Online`](Self::Online) follows, and then a
    /// [`Resync`](Self::Resync) for each channel.
    /// What the messages in the [`Outbox`] answered is forgotten too.
    NewLog {
        /// Their name, for the next [`Gateway::new`].
        log_id: LogId,
    },
    /// The connection is there. What was missed follows.
    Online {
        /// The user's number, by which the messages say who wrote them.
        user_id: u64,
        /// The longest message that the server takes, in bytes.
        max_content_bytes: u32,
        /// The longest file that it takes, or 0 if it takes none.
        max_file_bytes: u64,
        /// How many people can be in a call, or 0 if there are none.
        max_in_call: u32,
    },
    /// Someone wrote, maybe this user.
    Message {
        /// Where.
        channel_id: u64,
        /// Its number in the channel. They come one after the other, without a gap.
        sequence: u64,
        /// The message.
        message: MessageCreated,
    },
    /// A message was deleted, by its author or by someone who may.
    Deleted {
        /// Where.
        channel_id: u64,
        /// The number of this in the channel.
        sequence: u64,
        /// The number of the message. If it is the same, the message was gone before it came here.
        message: u64,
    },
    /// Someone put an emoji under a message or took it back.
    Reacted {
        /// Where.
        channel_id: u64,
        /// The number of this in the channel.
        sequence: u64,
        /// The number of the message. The app may not have it, or it may be deleted by now.
        message: u64,
        /// Which.
        emoji: String,
        /// How many have put it there. With 0 it is gone.
        count: u32,
        /// Whether this user has it there now, if it was they who did this.
        mine: Option<bool>,
    },
    /// Something happened in the channel that this version does not know. The app has to remember
    /// that: once it is updated, it loads the channel anew.
    Unknown {
        /// Where.
        channel_id: u64,
        /// Its number in the channel.
        sequence: u64,
    },
    /// The channel is new, or too much was missed. What the app has of it is to be thrown away, but
    /// for what is still to be sent, and [`Session::history`] has what is there up to this number.
    /// What comes after it follows here.
    Resync {
        /// Which.
        channel_id: u64,
        /// The last thing that does not come by itself.
        sequence: u64,
    },
    /// The server has written a message from the [`Outbox`]. It comes like any other too, before or
    /// after this, and only this one is left out if it came before.
    Sent {
        /// Which.
        send_id: SendId,
        /// Where.
        channel_id: u64,
        /// Its number in the channel.
        sequence: u64,
        /// When, in milliseconds since 1970.
        created_at_ms: u64,
    },
    /// The server does not take a message from the [`Outbox`]. It stays there, until the app has it
    /// sent again or takes it out.
    NotSent {
        /// Which.
        send_id: SendId,
        /// Why.
        code: ErrorCode,
    },
    /// The user may not read the channel any more. What the app has of it is to be thrown away.
    Gone {
        /// Which.
        channel_id: u64,
    },
    /// This is who is in the call of a channel now, with nobody if it is over. After
    /// [`Online`](Self::Online) there are no calls until this says so. Without a connection nobody
    /// knows.
    InCall {
        /// Which.
        channel_id: u64,
        /// In the order in which they asked for their places. This user is one of them.
        members: Vec<CallMember>,
    },
    /// There is no connection. The next is tried after this time.
    Offline {
        /// What happened.
        reason: Reason,
        /// How long until then.
        retry_in: Duration,
    },
}

/// Why there is no connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    /// The server cannot be reached, or the connection to it broke.
    Unreachable,
    /// Something is wrong with the server's certificate, or with TLS otherwise.
    Untrusted,
    /// The server is there but refused, for example because it has too much to do.
    Refused(ErrorCode),
    /// What answers is not a Duydaş server, or does not keep to the protocol.
    NotDuydas,
    /// The server closed the connection, with this code.
    Closed(Option<u16>),
}

/// Why [`Gateway::run`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The [`Interrupt`] was used.
    Stopped,
    /// The session is over: the user has to sign in again.
    SignedOut,
    /// The session connected somewhere else, twice within a few minutes. So the app runs twice,
    /// and if this one connected again, the two would throw each other out without an end.
    Replaced,
}

/// How long things take.
#[derive(Debug, Clone)]
struct Pace {
    /// What the server has for its first frame.
    ready: Duration,
    /// The wait after the first connection that failed, before chance shortens it. It doubles with
    /// each more.
    first_wait: Duration,
    longest_wait: Duration,
    /// A connection that lasted so long was a good one: the waits begin anew after it.
    good_after: Duration,
    /// How soon a token is asked for again, if there was none, or if the server's hold for no time.
    next_token: Duration,
    /// Being replaced twice within this time means that the app runs twice.
    replaced_within: Duration,
    websocket: Limits,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            ready: Duration::from_secs(15),
            first_wait: Duration::from_secs(2),
            longest_wait: Duration::from_secs(60),
            good_after: Duration::from_secs(30),
            next_token: Duration::from_secs(10),
            replaced_within: Duration::from_secs(5 * 60),
            websocket: Limits::default(),
        }
    }
}

impl Pace {
    /// How long to wait after so many failures: twice as long each time, and between a quarter of
    /// that and all of it, by chance. Otherwise all clients would come back at once after the
    /// server was away.
    fn wait(&self, failures: u32, chance: u32) -> Duration {
        let longest = self
            .first_wait
            .saturating_mul(1 << failures.min(10))
            .min(self.longest_wait);
        let share = f64::from(chance) / f64::from(u32::MAX);
        longest.mul_f64(0.25 + 0.75 * share)
    }
}

/// How far the client is in each channel, and the way to stay there.
///
/// It keeps to one rule: an event counts only if it is the next one of its channel. If another
/// comes, the server and the client do not agree, and connecting anew has the server go on from
/// where the client is.
#[derive(Debug, Default)]
pub struct Gateway {
    /// Which logs the positions are in.
    log_id: Option<LogId>,
    /// The last event of each channel, without one missing before it.
    positions: BTreeMap<u64, u64>,
    /// How many are in the call of each channel, as this connection told.
    in_calls: HashMap<u64, usize>,
    /// How many connections in a row were no good.
    failures: u32,
    /// When another connection of the session took the place of this one.
    replaced: Option<Instant>,
    pace: Pace,
}

/// Whether there can be such a message. It answers an earlier one, and what the cache does not count
/// as text is small: a file that says nothing has two bytes on the way here and many more in memory.
pub(crate) fn can_be(
    sequence: u64,
    reply_to: u64,
    author_name: &str,
    send_id: &[u8],
    files: &[File],
) -> bool {
    reply_to < sequence
        && author_name.len() <= LONGEST_NAME
        && send_id.len() <= LONGEST_SEND_ID
        && files.len() <= MOST_FILES
        && files.iter().all(|file| file.name.len() <= LONGEST_NAME)
}

/// How far a connection is.
#[derive(Clone, Copy)]
enum Stage {
    /// The server has until then for its first frame.
    New(Instant),
    /// It let this user in, and takes messages of this length.
    Ready {
        user_id: u64,
        longest: u32,
        most_in_call: u32,
    },
}

/// Why one connection ended.
#[derive(Debug, PartialEq, Eq)]
enum Over {
    End(End),
    /// With the time that the server wants to have, if it said so.
    Lost(Reason, Option<Duration>),
}

impl From<End> for Over {
    fn from(end: End) -> Self {
        Self::End(end)
    }
}

impl From<Reason> for Over {
    fn from(reason: Reason) -> Self {
        Self::Lost(reason, None)
    }
}

impl From<Error> for Over {
    fn from(error: Error) -> Self {
        match error {
            Error::SignedOut => End::SignedOut.into(),
            Error::Connect(ConnectError::Stopped) => End::Stopped.into(),
            Error::Connect(ConnectError::Tls(_)) => Reason::Untrusted.into(),
            Error::Refused { code, retry_after } => Self::Lost(Reason::Refused(code), retry_after),
            Error::NotDuydas(_) => Reason::NotDuydas.into(),
            _ => Reason::Unreachable.into(),
        }
    }
}

impl From<Broken> for Over {
    fn from(broken: Broken) -> Self {
        match broken {
            Broken::Stopped => End::Stopped.into(),
            Broken::Tls(_) => Reason::Untrusted.into(),
            Broken::Stuck | Broken::System => Reason::Unreachable.into(),
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => f.write_str("the server cannot be reached"),
            Self::Untrusted => f.write_str("the server cannot be trusted"),
            Self::Refused(code) => write!(f, "the server refused with {code:?}"),
            Self::NotDuydas => f.write_str("this does not answer like a Duydaş server"),
            Self::Closed(Some(code)) => write!(f, "the server closed the connection ({code})"),
            Self::Closed(None) => f.write_str("the server closed the connection"),
        }
    }
}

impl Gateway {
    /// Goes on from these: for each channel, the last event that the app has, without one missing
    /// before it. `log_id` comes from the last [`Update::NewLog`]. Without either, each channel
    /// begins with an [`Update::Resync`].
    #[must_use]
    pub fn new(log_id: Option<LogId>, positions: impl IntoIterator<Item = (u64, u64)>) -> Self {
        Self {
            log_id,
            positions: positions.into_iter().collect(),
            in_calls: HashMap::new(),
            failures: 0,
            replaced: None,
            pace: Pace::default(),
        }
    }

    /// Where the app is after all updates so far, for the next [`new`](Self::new).
    pub fn positions(&self) -> impl Iterator<Item = (u64, u64)> {
        self.positions
            .iter()
            .map(|(channel, sequence)| (*channel, *sequence))
    }

    /// Connects, sends what is in the outbox and what `calls` wants, and tells what comes until the
    /// session is over or its [`Interrupt`] is used. If the connection breaks, it makes a new one,
    /// and waits longer each time that this fails.
    ///
    /// It needs a thread of its own. Others can use the session meanwhile, for as long as they
    /// want: nothing here waits for it but a new connection. Every few minutes it is locked by
    /// another thread, which asks for a token.
    ///
    /// `interrupt` ends this and nothing else, so that the session can still sign out afterwards.
    /// If a token is being asked for then, that goes on, and the session is locked until its end.
    ///
    /// Whoever is in a call is out of it when this returns, or soon after.
    pub fn run(
        &mut self,
        session: &Arc<Mutex<Session>>,
        outbox: &Outbox,
        calls: &Calls,
        interrupt: &Interrupt,
        tell: &mut dyn FnMut(Update),
    ) -> End {
        let end = self.connections(session, outbox, calls, interrupt, tell);
        calls.over();
        end
    }

    /// One connection after the other.
    fn connections(
        &mut self,
        session: &Arc<Mutex<Session>>,
        outbox: &Outbox,
        calls: &Calls,
        interrupt: &Interrupt,
        tell: &mut dyn FnMut(Update),
    ) -> End {
        let mut tokens = Tokens {
            session,
            interrupt,
            refused: None,
            coming: None,
        };
        loop {
            let (reason, wanted) = match self.connection(&mut tokens, outbox, calls, tell) {
                Over::End(end) => return end,
                Over::Lost(..) if interrupt.is_stopped() => return End::Stopped,
                Over::Lost(reason, wanted) => (reason, wanted),
            };
            if reason == Reason::Closed(Some(close::REPLACED)) {
                // Once may be a connection of this one's own, which it had given up already, and
                // which reached the server late.
                let within = self.pace.replaced_within;
                if self.replaced.is_some_and(|last| last.elapsed() < within) {
                    return End::Replaced;
                }
                self.replaced = Some(Instant::now());
            }
            // On top of what the server wants, or all would come back at once then.
            let retry_in = self.pace.wait(self.failures, chance()) + wanted.unwrap_or_default();
            self.failures = self.failures.saturating_add(1);
            tell(Update::Offline { reason, retry_in });
            if !interrupt.pause(retry_in) {
                return End::Stopped;
            }
        }
    }

    /// One connection, from its beginning to its end.
    fn connection(
        &mut self,
        tokens: &mut Tokens<'_>,
        outbox: &Outbox,
        calls: &Calls,
        tell: &mut dyn FnMut(Update),
    ) -> Over {
        let (server, mut wire, token, token_until) = match open(tokens) {
            Ok(opened) => opened,
            Err(over) => return over,
        };
        outbox.connected(wire.nudge());
        self.in_calls.clear();
        let start = Instant::now();
        let mut line = Line {
            websocket: Connection::client(self.pace.websocket.clone(), start),
            server: &server,
            wire: &mut wire,
            token,
            out: Vec::new(),
        };
        let over = self.follow(&mut line, tokens, (outbox, calls), token_until, tell);
        let Err(over) = over;
        outbox.disconnected();
        calls.disconnected();
        if start.elapsed() >= self.pace.good_after {
            self.failures = 0;
        }
        if over == Reason::Closed(Some(close::UNAUTHORIZED)).into() {
            // The next connection needs another one, whatever this end thinks of it.
            tokens.refused = Some(line.token.clone());
        }
        let code = match &over {
            Over::Lost(Reason::NotDuydas, _) => Code::PROTOCOL_ERROR,
            _ => Code::NORMAL,
        };
        // As good as it goes: nobody waits for the server's answer.
        line.websocket
            .close(&mut line.out, code, "", Instant::now());
        line.flush();
        over
    }

    fn follow(
        &mut self,
        line: &mut Line<'_>,
        tokens: &mut Tokens<'_>,
        (outbox, calls): (&Outbox, &Calls),
        token_until: Instant,
        tell: &mut dyn FnMut(Update),
    ) -> Result<std::convert::Infallible, Over> {
        let hello = Hello {
            newest_version: PROTOCOL_VERSION,
            oldest_version: PROTOCOL_VERSION,
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            log_id: self.log_id.map(Vec::from).unwrap_or_default(),
            positions: self
                .positions()
                .take(POSITIONS)
                .map(|(channel_id, sequence)| ChannelPosition {
                    channel_id,
                    sequence,
                })
                .collect(),
        };
        line.say(ClientFrameKind::Hello(hello));
        let mut stage = Stage::New(Instant::now() + self.pace.ready);
        // Not there while a token is being asked for.
        let mut renew_at = Some(token_until.max(Instant::now() + self.pace.next_token));
        // The answer to the request may have had more behind it.
        let mut came = true;
        loop {
            // Looking again at what is there already would count as a sign of life.
            while came && let Some(frame) = line.next()? {
                let was_new = matches!(stage, Stage::New(_));
                self.frame(frame, &mut stage, (outbox, calls), tell)?;
                if was_new && let Stage::Ready { most_in_call, .. } = stage {
                    calls.connected(line.wire.nudge(), line.server, most_in_call);
                }
            }
            came = false;
            let now = Instant::now();
            if let Some(access) = tokens.given() {
                renew_at = Some(line.renew(access, now + self.pace.next_token)?);
            }
            if matches!(stage, Stage::Ready { .. })
                && let Some(kind) = calls.next()
            {
                line.say(kind);
                continue;
            }
            let (next, next_token) = match stage {
                Stage::New(until) if until <= now => return Err(Reason::NotDuydas.into()),
                // Nobody gets a second token before it is clear who that is.
                Stage::New(until) => (Some(until), None),
                Stage::Ready { longest, .. } => match outbox.next(longest, now) {
                    Next::Send(message) => {
                        line.say(ClientFrameKind::SendMessage(message));
                        continue;
                    }
                    Next::NotSent(send_id, code) => {
                        tell(Update::NotSent { send_id, code });
                        continue;
                    }
                    Next::Overdue => return Err(Reason::Unreachable.into()),
                    Next::Wait(until) => (until, renew_at),
                },
            };
            if next_token.is_some_and(|until| until <= now) {
                tokens.ask(Some(line.wire.nudge()));
                renew_at = None;
                continue;
            }
            let until = [next, next_token, line.websocket.deadline()];
            came = line.wait(until.into_iter().flatten().min())?;
        }
    }

    /// One frame of the server's.
    fn frame(
        &mut self,
        frame: ServerFrame,
        stage: &mut Stage,
        (outbox, calls): (&Outbox, &Calls),
        tell: &mut dyn FnMut(Update),
    ) -> Result<(), Over> {
        let broken = || Err(Reason::NotDuydas.into());
        match frame.kind {
            Some(ServerFrameKind::Ready(ready)) => {
                if !matches!(stage, Stage::New(_))
                    || ready.protocol_version != PROTOCOL_VERSION
                    // Every message would be refused.
                    || ready.max_content_bytes == 0
                {
                    return broken();
                }
                let Ok(log_id) = LogId::try_from(ready.log_id) else {
                    return broken();
                };
                if self.log_id != Some(log_id) {
                    self.log_id = Some(log_id);
                    self.positions.clear();
                    outbox.forget_answered(log_id);
                    tell(Update::NewLog { log_id });
                }
                *stage = Stage::Ready {
                    user_id: ready.user_id,
                    longest: ready.max_content_bytes,
                    most_in_call: ready.max_in_call,
                };
                tell(Update::Online {
                    user_id: ready.user_id,
                    max_content_bytes: ready.max_content_bytes,
                    max_file_bytes: ready.max_file_bytes,
                    max_in_call: ready.max_in_call,
                });
            }
            // Without a message that it is about, it is about the connection, which ends with it.
            Some(ServerFrameKind::Error(error)) => {
                let wanted = error
                    .retry_after_ms
                    .map(|ms| Duration::from_millis(ms.into()).min(LONGEST_WAIT));
                let code = error.code;
                let Some(send_id) = error.send_id else {
                    return Err(Over::Lost(Reason::Refused(code), wanted));
                };
                if matches!(stage, Stage::New(_)) {
                    return broken();
                }
                if let Some(send_id) = outbox.failed(&send_id, code, wanted, Instant::now()) {
                    tell(Update::NotSent { send_id, code });
                }
            }
            _ if matches!(stage, Stage::New(_)) => return broken(),
            Some(ServerFrameKind::Event(event)) => {
                let (channel_id, sequence) = (event.channel_id, event.sequence);
                let Some(position) = self.positions.get_mut(&channel_id) else {
                    return broken();
                };
                if position.checked_add(1) != Some(sequence) {
                    return broken();
                }
                let is_possible = match &event.kind {
                    Some(EventKind::MessageDeleted(deleted)) => {
                        (1..=sequence).contains(&deleted.sequence)
                    }
                    Some(EventKind::MessageCreated(m)) => {
                        can_be(sequence, m.reply_to, &m.author_name, &m.send_id, &m.files)
                    }
                    Some(EventKind::ReactionChanged(changed)) => {
                        (1..sequence).contains(&changed.sequence)
                            && (1..=LONGEST_EMOJI).contains(&changed.emoji.len())
                    }
                    None => true,
                };
                if !is_possible {
                    return broken();
                }
                *position = sequence;
                let own = match stage {
                    Stage::Ready { user_id, .. } => Some(*user_id),
                    _ => None,
                };
                if let Some(EventKind::MessageCreated(message)) = &event.kind
                    // Everyone in the channel knows its send_id by now, and may use it too.
                    && own == Some(message.author_id)
                {
                    outbox.written(&message.send_id, channel_id);
                }
                tell(match event.kind {
                    Some(EventKind::MessageCreated(message)) => Update::Message {
                        channel_id,
                        sequence,
                        message,
                    },
                    Some(EventKind::MessageDeleted(deleted)) => Update::Deleted {
                        channel_id,
                        sequence,
                        message: deleted.sequence,
                    },
                    Some(EventKind::ReactionChanged(changed)) => {
                        let is_mine = own == Some(changed.user_id);
                        Update::Reacted {
                            channel_id,
                            sequence,
                            message: changed.sequence,
                            emoji: changed.emoji,
                            count: changed.count,
                            mine: is_mine.then_some(changed.added),
                        }
                    }
                    None => Update::Unknown {
                        channel_id,
                        sequence,
                    },
                });
            }
            Some(ServerFrameKind::CallJoined(joined)) => calls.joined(joined),
            Some(ServerFrameKind::CallEnded(ended)) => calls.ended(ended),
            Some(ServerFrameKind::CallState(state)) => {
                let most = match stage {
                    Stage::Ready { most_in_call, .. } => *most_in_call,
                    Stage::New(_) => 0,
                };
                let count = state.members.len();
                let is_long = |member: &CallMember| member.name.len() > LONGEST_NAME;
                if count > (most as usize).min(MOST_IN_CALL) || state.members.iter().any(is_long) {
                    return broken();
                }
                if count == 0 {
                    self.in_calls.remove(&state.channel_id);
                } else {
                    self.in_calls.insert(state.channel_id, count);
                    if self.in_calls.values().sum::<usize>() > MOST_IN_CALLS {
                        return broken();
                    }
                }
                tell(Update::InCall {
                    channel_id: state.channel_id,
                    members: state.members,
                });
            }
            Some(ServerFrameKind::Resync(resync)) => {
                let (channel_id, sequence) = (resync.channel_id, resync.sequence);
                if self.positions.len() >= MOST_CHANNELS
                    && !self.positions.contains_key(&channel_id)
                {
                    return broken();
                }
                self.positions.insert(channel_id, sequence);
                tell(Update::Resync {
                    channel_id,
                    sequence,
                });
            }
            Some(ServerFrameKind::ChannelGone(gone)) => {
                let channel_id = gone.channel_id;
                self.positions.remove(&channel_id);
                tell(Update::Gone { channel_id });
            }
            Some(ServerFrameKind::MessageSent(sent)) => {
                if sent.sequence == 0 {
                    return broken();
                }
                if let Ok(send_id) = SendId::try_from(sent.send_id)
                    && outbox.written(&send_id, sent.channel_id)
                {
                    tell(Update::Sent {
                        send_id,
                        channel_id: sent.channel_id,
                        sequence: sent.sequence,
                        created_at_ms: sent.created_at_ms,
                    });
                }
            }
            // What later versions have.
            None => {}
        }
        Ok(())
    }
}

/// Gets tokens from the session on a thread of its own. Whoever has the session may keep it for
/// long, and a new token takes a request. Neither what comes meanwhile nor a stop waits for that.
struct Tokens<'a> {
    session: &'a Arc<Mutex<Session>>,
    interrupt: &'a Interrupt,
    /// The server refused this one, and the session does not know yet.
    refused: Option<Secret>,
    coming: Option<Receiver<Result<Access, Error>>>,
}

/// What a connection needs.
struct Access {
    server: Server,
    token: Secret,
    until: Instant,
}

impl Tokens<'_> {
    /// Asks for one, unless one is coming already. The nudge says when it is there.
    fn ask(&mut self, nudge: Option<Nudge>) {
        if self.coming.is_some() {
            return;
        }
        let (give, coming) = mpsc::channel();
        let (session, interrupt) = (Arc::clone(self.session), self.interrupt.clone());
        let refused = self.refused.take();
        let ask = move || {
            let mut session = lock(&session);
            if interrupt.is_stopped() {
                return;
            }
            if let Some(refused) = refused {
                session.refused(&refused);
            }
            let access = session.access().map(|(token, until)| Access {
                server: session.server(&interrupt),
                token,
                until,
            });
            drop(session);
            // Nobody may be there any more, and the session has it all the same.
            let _ = give.send(access);
            if let Some(nudge) = nudge {
                nudge.wake();
            }
        };
        // Without a thread, the sender is gone, which counts like an answer that did not come.
        let _ = thread::Builder::new().name("token".to_owned()).spawn(ask);
        self.coming = Some(coming);
    }

    /// The one that was asked for, if it is there.
    fn given(&mut self) -> Option<Result<Access, Error>> {
        let given = match self.coming.as_ref()?.try_recv() {
            Ok(given) => given,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(Error::NoAnswer),
        };
        self.coming = None;
        Some(given)
    }

    /// Waits for one, or for a stop. One that is coming already is not one that was refused
    /// meanwhile: it was asked for when that one had run out.
    fn wait(&mut self) -> Result<Access, Over> {
        // One from the last connection may be there. If that failed, it says nothing about now.
        match self.given() {
            Some(Ok(access)) if access.until > Instant::now() => return Ok(access),
            Some(Err(Error::SignedOut)) => return Err(End::SignedOut.into()),
            _ => {}
        }
        loop {
            if self.interrupt.is_stopped() {
                return Err(End::Stopped.into());
            }
            self.ask(None);
            let Some(coming) = &self.coming else {
                return Err(Reason::Unreachable.into());
            };
            let given = match coming.recv_timeout(LOOK_EVERY) {
                Ok(given) => given,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => Err(Error::NoAnswer),
            };
            self.coming = None;
            return given.map_err(Over::from);
        }
    }
}

/// A connection that the server let in, with that server, its token, and until when that is good.
fn open(tokens: &mut Tokens<'_>) -> Result<(Server, Wire, Secret, Instant), Over> {
    let mut again = true;
    loop {
        let Access {
            server,
            token,
            until,
        } = tokens.wait()?;
        let error = match server.gateway(&token) {
            Ok(wire) => return Ok((server, wire, token, until)),
            Err(error) => error,
        };
        let code = ErrorCode::UNAUTHORIZED;
        let is_refused = matches!(&error, Error::Refused { code: other, .. } if *other == code);
        if is_refused {
            tokens.refused = Some(token);
        }
        // The computer slept, for example, and the clock did not count that.
        if !(is_refused && again) {
            return Err(error.into());
        }
        again = false;
    }
}

/// A WebSocket and the connection below it.
struct Line<'a> {
    websocket: Connection,
    server: &'a Server,
    wire: &'a mut Wire,
    /// The last one that the server was told.
    token: Secret,
    out: Vec<u8>,
}

impl Line<'_> {
    fn flush(&mut self) {
        if !self.out.is_empty() {
            self.wire.send(&self.out);
            // It may have been a token.
            wipe(&mut self.out);
            self.out.clear();
        }
    }

    fn say(&mut self, kind: ClientFrameKind) {
        let mut frame = ClientFrame { kind: Some(kind) };
        let mut bytes = frame.encode();
        // If it is not open any more, the next thing to come says so.
        let _ = self.websocket.send_binary(&mut self.out, &bytes);
        wipe(&mut bytes);
        if let Some(ClientFrameKind::Renew(renew)) = &mut frame.kind {
            wipe_text(&mut renew.access_token);
        }
        self.flush();
    }

    /// The next frame, if it is there already.
    fn next(&mut self) -> Result<Option<ServerFrame>, Over> {
        let now = Instant::now();
        let received = self
            .websocket
            .receive(self.wire.input(), now, &mut self.out);
        let Ok((used, event)) = received else {
            return Err(Reason::NotDuydas.into());
        };
        self.wire.consume(used);
        self.flush();
        match event {
            Some(Came::Binary(bytes)) => match ServerFrame::decode(&bytes) {
                Ok(frame) => Ok(Some(frame)),
                Err(_) => Err(Reason::NotDuydas.into()),
            },
            Some(Came::Text(_)) => Err(Reason::NotDuydas.into()),
            Some(Came::Close { code, .. }) => Err(Reason::Closed(code.map(|code| code.0)).into()),
            None if self.wire.has_ended() => Err(Reason::Unreachable.into()),
            None => Ok(None),
        }
    }

    /// Waits until something came, but no longer than until then. Says whether it did.
    fn wait(&mut self, until: Option<Instant>) -> Result<bool, Over> {
        // Something could not be sent, or too much waits.
        if self.websocket.closes() || self.wire.unsent() > MOST_UNSENT {
            return Err(Reason::Unreachable.into());
        }
        if self.wire.read(until)? {
            return Ok(true);
        }
        let now = Instant::now();
        if self.websocket.deadline().is_some_and(|until| until <= now) {
            self.websocket.time_out(&mut self.out, now);
            self.flush();
        }
        Ok(false)
    }

    /// Has the connection go on after the token's end. Says when that is to be done again, which
    /// is not before `least`.
    fn renew(&mut self, access: Result<Access, Error>, least: Instant) -> Result<Instant, Over> {
        match access {
            Ok(Access { token, until, .. }) => {
                self.say(ClientFrameKind::Renew(Renew {
                    access_token: token.text().to_owned(),
                }));
                self.token = token;
                Ok(until.max(least))
            }
            // Without a new one, the server ends the connection when the old one runs out. Until
            // then it may be there again.
            Err(error) => match Over::from(error) {
                Over::End(end) => Err(end.into()),
                Over::Lost(_, wanted) => Ok(least.max(Instant::now() + wanted.unwrap_or_default())),
            },
        }
    }
}

fn chance() -> u32 {
    let mut bytes = [0; 4];
    // Without it, everyone waits the longest.
    if fill_random(&mut bytes).is_err() {
        return u32::MAX;
    }
    u32::from_le_bytes(bytes)
}
