//! What the user wrote and the server does not have yet (ADR 0076).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duydas_proto::v1::{ErrorCode, SendMessage};
use duydas_sys::crypto::{self, fill_random};

use crate::gateway::LogId;
use crate::wire::Nudge;

#[cfg(test)]
mod tests;

/// How long the server has for an answer, before nobody counts on one from this connection.
const ANSWER_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 60 });
/// How many messages wait for an answer at once, each in a channel of its own. The server lets 20
/// come at once, and 32 of a connection wait.
const AT_ONCE: usize = 8;
/// The wait after the server failed for the first time. It doubles with each more.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// The least wait after the user sent too much, whatever the server says. It doubles as long as
/// none is taken in between.
const SHORTEST_WAIT: Duration = Duration::from_millis(100);
/// The server ends the connection over a frame of more than 64 KiB (ADR 0060), and this leaves
/// room for what is around the text.
const MOST_BYTES: usize = 64 * 1024 - 128;

/// Tells a message from all others. The server writes only one with it, however often it comes,
/// and the message has it when it comes back.
pub type SendId = [u8; 16];

/// Why a message is not in the outbox.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// It is longer than any server takes.
    TooLong,
    /// The system has no random bytes.
    Random(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => f.write_str("the message is longer than any server takes"),
            Self::Random(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLong => None,
            Self::Random(error) => Some(error),
        }
    }
}

/// A message that is still to be sent.
#[derive(Clone, PartialEq, Eq)]
pub struct Unsent {
    /// Which.
    pub send_id: SendId,
    /// Where it goes.
    pub channel_id: u64,
    /// The text.
    pub content: String,
    /// The sequence of the message in the same channel that it answers, or 0.
    pub reply_to: u64,
    /// Why the server does not take it. It is not sent again by itself then.
    pub refused: Option<ErrorCode>,
}

impl fmt::Debug for Unsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unsent")
            .field("channel_id", &self.channel_id)
            .field("content", &format_args!("<{} bytes>", self.content.len()))
            .field("reply_to", &self.reply_to)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// The messages that are still to be sent, in the order in which they were written. All clones are
/// the same one.
///
/// [`Gateway::run`](crate::gateway::Gateway::run) sends them, and one stays here until the server
/// says that it is written. In each channel, one is sent only after the one before it was
/// answered, so they arrive in their order also when the connection breaks in between.
#[derive(Clone, Default)]
pub struct Outbox(Arc<Mutex<Messages>>);

#[derive(Default)]
struct Messages {
    all: Vec<Entry>,
    /// The user sent too much, and nothing goes before then.
    not_before: Option<Instant>,
    /// How often that has been since the server took one.
    pauses: u32,
    /// Which of the server's logs the messages go to, if they are others than at the start.
    log_id: Option<LogId>,
    /// Wakes the connection, if there is one.
    nudge: Option<Nudge>,
}

struct Entry {
    message: Unsent,
    asked: Option<Instant>,
    not_before: Option<Instant>,
    failures: u32,
    /// The server may have it already, although no answer came. Only the server can tell then, so
    /// it is asked also if the message is longer than it takes by now.
    may_be_there: bool,
}

impl From<Unsent> for Entry {
    fn from(message: Unsent) -> Self {
        Self {
            message,
            asked: None,
            not_before: None,
            failures: 0,
            may_be_there: false,
        }
    }
}

/// What the connection has to do next.
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    Send(SendMessage),
    /// The server would not take it, so it is not even sent.
    NotSent(SendId, ErrorCode),
    /// Nothing before then, or before something comes.
    Wait(Option<Instant>),
    /// The server owes an answer for too long.
    Overdue,
}

impl fmt::Debug for Outbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outbox")
            .field("messages", &self.lock().all.len())
            .finish()
    }
}

impl Outbox {
    /// One with what was still to be sent when the app ended.
    pub fn new(messages: impl IntoIterator<Item = Unsent>) -> Self {
        let entry = |message| Entry {
            may_be_there: true,
            ..Entry::from(message)
        };
        let all = messages.into_iter().map(entry).collect();
        Self(Arc::new(Mutex::new(Messages {
            all,
            ..Messages::default()
        })))
    }

    /// Has a message sent as soon as that is possible.
    ///
    /// # Errors
    ///
    /// See [`Error`]. The message is not here then.
    pub fn add(&self, channel_id: u64, content: String) -> Result<SendId, Error> {
        self.reply(channel_id, content, 0, None)
    }

    /// The same, for a message that answers the one with the sequence `reply_to` in that channel, as
    /// the logs with the name `log_id` have it. That is what
    /// [`Cache::log_id`](crate::cache::Cache::log_id) says. If the server has others by now, the
    /// message answers nothing.
    ///
    /// # Errors
    ///
    /// Those of [`Self::add`].
    pub fn reply(
        &self,
        channel_id: u64,
        content: String,
        reply_to: u64,
        log_id: Option<LogId>,
    ) -> Result<SendId, Error> {
        if content.len() > MOST_BYTES {
            return Err(Error::TooLong);
        }
        let mut send_id = SendId::default();
        fill_random(&mut send_id).map_err(Error::Random)?;
        let mut messages = self.lock();
        let is_of_others = messages.log_id.is_some() && messages.log_id != log_id;
        let reply_to = if is_of_others { 0 } else { reply_to };
        messages.all.push(Entry::from(Unsent {
            send_id,
            channel_id,
            content,
            reply_to,
            refused: None,
        }));
        messages.wake();
        Ok(send_id)
    }

    /// What is here, in its order.
    #[must_use]
    pub fn messages(&self) -> Vec<Unsent> {
        let messages = self.lock();
        messages.all.iter().map(|m| m.message.clone()).collect()
    }

    /// Sends a refused message once more, after all others. `false` if there is no such one.
    pub fn retry(&self, send_id: &SendId) -> bool {
        let mut messages = self.lock();
        let Some(place) = messages.find(send_id) else {
            return false;
        };
        if messages.all[place].message.refused.is_none() {
            return false;
        }
        let mut entry = messages.all.remove(place);
        entry.message.refused = None;
        entry.not_before = None;
        entry.failures = 0;
        messages.all.push(entry);
        messages.wake();
        true
    }

    /// Does not send it any more, and gives it back. If the server was asked already, it may be
    /// written all the same.
    pub fn remove(&self, send_id: &SendId) -> Option<Unsent> {
        let mut messages = self.lock();
        let place = messages.find(send_id)?;
        let message = messages.all.remove(place).message;
        // The one behind it may go now.
        messages.wake();
        Some(message)
    }

    /// There is a new connection, on which nothing was asked yet.
    pub(crate) fn connected(&self, nudge: Nudge) {
        let mut messages = self.lock();
        messages.nudge = Some(nudge);
        for entry in &mut messages.all {
            entry.asked = None;
        }
    }

    pub(crate) fn disconnected(&self) {
        self.lock().nudge = None;
    }

    /// The next step, for a server that takes messages of this length.
    pub(crate) fn next(&self, longest: u32, now: Instant) -> Next {
        let mut messages = self.lock();
        let paused = messages.not_before.filter(|until| *until > now);
        let mut wait: Option<Instant> = paused;
        let mut soonest = |until: Instant| wait = Some(wait.map_or(until, |w| w.min(until)));
        let mut channels = BTreeSet::new();
        let asked = messages.all.iter().filter(|m| m.asked.is_some()).count();
        for entry in &mut messages.all {
            let channel_id = entry.message.channel_id;
            if entry.message.refused.is_some() || !channels.insert(channel_id) {
                continue;
            }
            let bytes = entry.message.content.len();
            if let Some(since) = entry.asked {
                if since + ANSWER_WITHIN <= now {
                    // So that the others get their turn on one of the next connections.
                    entry.wait(None, now);
                    return Next::Overdue;
                }
                soonest(since + ANSWER_WITHIN);
            } else if let Some(until) = entry.not_before.filter(|until| *until > now) {
                soonest(until);
            } else if bytes > MOST_BYTES || (bytes > longest as usize && !entry.may_be_there) {
                let code = ErrorCode::TOO_LONG;
                entry.message.refused = Some(code);
                return Next::NotSent(entry.message.send_id, code);
            } else if paused.is_none() && asked < AT_ONCE {
                entry.asked = Some(now);
                entry.may_be_there = true;
                return Next::Send(SendMessage {
                    channel_id,
                    send_id: entry.message.send_id.to_vec(),
                    content: entry.message.content.clone(),
                    reply_to: entry.message.reply_to,
                    files: Vec::new(),
                });
            }
        }
        Next::Wait(wait)
    }

    /// The server has written it. `false` if no such message is here.
    pub(crate) fn written(&self, send_id: &[u8], channel_id: u64) -> bool {
        let mut messages = self.lock();
        let place = messages.find(send_id);
        let place = place.filter(|place| messages.all[*place].message.channel_id == channel_id);
        if let Some(place) = place {
            messages.all.remove(place);
            messages.pauses = 0;
        }
        place.is_some()
    }

    /// The server did not write it, or does not know. `Some` if it will not be sent again by
    /// itself.
    pub(crate) fn failed(
        &self,
        send_id: &[u8],
        code: ErrorCode,
        wanted: Option<Duration>,
        now: Instant,
    ) -> Option<SendId> {
        let mut messages = self.lock();
        let place = messages.find(send_id)?;
        let entry = &mut messages.all[place];
        // One that was not asked for would hold up or refuse what the server never saw.
        entry.asked.take()?;
        match code {
            ErrorCode::RATE_LIMITED => {
                let before = messages.not_before.filter(|before| *before > now);
                // Those that were on their way together count as one.
                if before.is_none() {
                    messages.pauses = messages.pauses.saturating_add(1);
                }
                let doubled = messages.pauses.saturating_sub(1).min(9);
                let shortest = SHORTEST_WAIT * (1 << doubled);
                let until = now + wanted.unwrap_or(FIRST_WAIT).max(shortest);
                messages.not_before = before.max(Some(until));
                None
            }
            // Nobody knows whether it was written. The same send_id finds out.
            ErrorCode::INTERNAL => {
                entry.wait(wanted, now);
                None
            }
            _ => {
                entry.message.refused = Some(code);
                Some(entry.message.send_id)
            }
        }
    }

    /// The server's logs are others, and so may be the messages with the numbers from before. It is
    /// better to answer nothing than something else.
    pub(crate) fn forget_answered(&self, log_id: LogId) {
        let mut messages = self.lock();
        messages.log_id = Some(log_id);
        for entry in &mut messages.all {
            entry.message.reply_to = 0;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Messages> {
        // Nothing in there can be left half done.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Entry {
    /// Has it wait before it is sent again, longer each time.
    fn wait(&mut self, wanted: Option<Duration>, now: Instant) {
        let wait = FIRST_WAIT * (1 << self.failures.min(6));
        let wait = wait.min(LONGEST_WAIT).max(wanted.unwrap_or_default());
        self.failures = self.failures.saturating_add(1);
        self.not_before = Some(now + wait);
    }
}

impl Messages {
    fn find(&self, send_id: &[u8]) -> Option<usize> {
        self.all.iter().position(|m| m.message.send_id == *send_id)
    }

    fn wake(&self) {
        if let Some(nudge) = &self.nudge {
            nudge.wake();
        }
    }
}
