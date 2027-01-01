//! What the user wrote and the server does not have yet (ADR 0076).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duydas_core::MOST_FILES;

use duydas_proto::v1::{ErrorCode, FileId, SendMessage};
use duydas_sys::crypto::{self, fill_random};

use crate::attached::{Attached, UploadId};
use crate::gateway::LogId;
use crate::wire::{Bell, Nudge};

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
/// How often in a row the upload of a message fails until the others no longer wait for it.
const PATIENCE: u32 = 4;
/// The least wait after the user sent too much, whatever the server says. It doubles as long as
/// none is taken in between.
const SHORTEST_WAIT: Duration = Duration::from_millis(100);
/// The server ends the connection over a frame of more than 64 KiB (ADR 0060), and this leaves
/// room for what is around the text, such as the numbers of its files.
const MOST_BYTES: usize = 64 * 1024 - 256;

/// Tells a message from all others. The server writes only one with it, however often it comes,
/// and the message has it when it comes back.
pub type SendId = [u8; 16];

/// Why a message is not in the outbox.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// It is longer than any server takes.
    TooLong,
    /// It has more files than a message can have.
    TooManyFiles,
    /// The system has no random bytes.
    Random(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => f.write_str("the message is longer than any server takes"),
            Self::TooManyFiles => write!(f, "a message has at most {MOST_FILES} files"),
            Self::Random(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLong | Self::TooManyFiles => None,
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
    /// Its files, in the order in which they are shown.
    pub files: Vec<Attached>,
    /// Why the server does not take it. It is not sent again by itself then. With
    /// [`ErrorCode::FILE_GONE`], one of its files is not there any more or was changed, on this
    /// device or on the server.
    pub refused: Option<ErrorCode>,
}

impl fmt::Debug for New {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("New")
            .field("channel_id", &self.channel_id)
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Unsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unsent")
            .field("channel_id", &self.channel_id)
            .field("content", &format_args!("<{} bytes>", self.content.len()))
            .field("reply_to", &self.reply_to)
            .field("files", &self.files.len())
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// What the user wrote, for [`Outbox::send`].
#[derive(Default)]
pub struct New {
    /// Where it goes.
    pub channel_id: u64,
    /// The text. It can be empty if there are files.
    pub content: String,
    /// The sequence of the message in the same channel that it answers, or 0, as the logs with the
    /// name `log_id` have it.
    pub reply_to: u64,
    /// What [`Cache::log_id`](crate::cache::Cache::log_id) says. If the server has other logs by
    /// now, the message answers nothing.
    pub log_id: Option<LogId>,
    /// Its files.
    pub files: Vec<Attached>,
}

/// The messages that are still to be sent, in the order in which they were written. All clones are
/// the same one.
///
/// [`Gateway::run`](crate::gateway::Gateway::run) sends them, and one stays here until the server
/// says that it is written. In each channel, one is sent only after the one before it was
/// answered, so they arrive in their order also when the connection breaks in between.
///
/// Files are uploaded before their message is sent, by [`upload`](crate::attached::upload). Until
/// they are, those behind it go first: a long upload does not silence the user.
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
    /// Wakes whoever uploads, if anybody does.
    bell: Option<Bell>,
    /// Files that the server has and that are in no message that is still to be sent.
    given_up: Vec<u64>,
    /// The server could not be told of them, and is not before then.
    give_up_not_before: Option<Instant>,
}

struct Entry {
    message: Unsent,
    asked: Option<Instant>,
    not_before: Option<Instant>,
    failures: u32,
    /// The server may have it already, although no answer came. Only the server can tell then, so
    /// it is asked also if the message is longer than it takes by now.
    may_be_there: bool,
    /// The file that is being uploaded: its upload, its number on the server or 0 before that is
    /// known, and how many of its bytes are there.
    going: Option<(UploadId, u64, u64)>,
    /// As `not_before` and `failures`, for its files.
    upload_not_before: Option<Instant>,
    upload_failures: u32,
    /// The server did not have a file any more that it had, and all are uploaded once more. That is
    /// done by itself only once.
    is_anew: bool,
}

impl From<Unsent> for Entry {
    fn from(message: Unsent) -> Self {
        Self {
            message,
            asked: None,
            not_before: None,
            failures: 0,
            may_be_there: false,
            going: None,
            upload_not_before: None,
            upload_failures: 0,
            is_anew: false,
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

/// What is to be done next about files.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NextUpload {
    /// The first file of this message that the server does not have.
    Upload(SendId, Attached),
    /// The server has this file, and nobody wants it any more.
    GiveUp(u64),
    /// Nothing before then, or before the bell rings.
    Wait(Option<Instant>),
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
        let entry = |message: Unsent| Entry {
            // It was not sent before its files were there.
            may_be_there: message.is_uploaded(),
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
        self.send(New {
            channel_id,
            content,
            ..New::default()
        })
    }

    /// The same, for a message that may answer another one or have files.
    ///
    /// # Errors
    ///
    /// Those of [`Self::add`], and [`Error::TooManyFiles`].
    pub fn send(&self, new: New) -> Result<SendId, Error> {
        let New {
            channel_id,
            content,
            reply_to,
            log_id,
            files,
        } = new;
        if content.len() > MOST_BYTES {
            return Err(Error::TooLong);
        }
        if files.len() > MOST_FILES {
            return Err(Error::TooManyFiles);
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
            files,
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

    /// The same, each with how many bytes of its files the server has.
    #[must_use]
    pub fn progress(&self) -> Vec<(Unsent, u64)> {
        let messages = self.lock();
        let all = messages.all.iter();
        all.map(|m| (m.message.clone(), m.uploaded_bytes()))
            .collect()
    }

    /// How many bytes of the message's files the server has.
    #[must_use]
    pub fn uploaded_bytes(&self, send_id: &SendId) -> u64 {
        let messages = self.lock();
        let place = messages.find(send_id);
        place.map_or(0, |place| messages.all[place].uploaded_bytes())
    }

    /// Sends a refused message once more, after all others. `false` if there is no such one. If one
    /// of its files was changed or gone, they are taken as they are now.
    pub fn retry(&self, send_id: &SendId) -> bool {
        let again = |message: &Unsent| message.refused == Some(ErrorCode::FILE_GONE);
        let files_of = |messages: &Messages| {
            let message = &messages.all[messages.find(send_id)?].message;
            again(message).then(|| message.files.clone())
        };
        let files = files_of(&self.lock());
        // This reads from the disk, so it is done while nobody waits for the messages.
        let mut files = files.unwrap_or_default();
        for file in &mut files {
            file.look_again();
        }
        let mut messages = self.lock();
        let Some(place) = messages.find(send_id) else {
            return false;
        };
        if messages.all[place].message.refused.is_none() {
            return false;
        }
        let mut entry = messages.all.remove(place);
        if again(&entry.message) && files.len() == entry.message.files.len() {
            let before = std::mem::replace(&mut entry.message.files, files);
            let is_there = |id| entry.message.files.iter().any(|f| f.upload_id == id);
            let whole = before.iter().map(|file| (file.upload_id, file.file_id));
            let part = entry
                .going
                .map(|(upload_id, file_id, _)| (upload_id, file_id));
            // What the server has of those that were changed is of no use any more.
            for (_, file_id) in whole.chain(part).filter(|(id, _)| !is_there(*id)) {
                messages.give_up(file_id);
            }
            entry.going = entry.going.filter(|(id, ..)| is_there(*id));
        }
        entry.is_anew = false;
        entry.upload_not_before = None;
        entry.upload_failures = 0;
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
        let Entry { message, going, .. } = messages.all.remove(place);
        // If the message is written all the same, the server keeps them.
        let part = going.map(|(_, file_id, _)| file_id);
        let whole = message.files.iter().map(|file| file.file_id);
        for file_id in whole.chain(part) {
            messages.give_up(file_id);
        }
        // The one behind it may go now.
        messages.wake();
        Some(message)
    }

    /// Somebody uploads from now on, and hears of what there is to do.
    pub(crate) fn uploads_with(&self, bell: Bell) {
        self.lock().bell = Some(bell);
    }

    pub(crate) fn next_upload(&self, now: Instant) -> NextUpload {
        let mut messages = self.lock();
        let mut wait = messages.give_up_not_before.filter(|until| *until > now);
        if wait.is_none()
            && let Some(file_id) = messages.given_up.pop()
        {
            return NextUpload::GiveUp(file_id);
        }
        wait = wait.filter(|_| !messages.given_up.is_empty());
        // The server keeps only so many files that are in no message yet. Several messages that each
        // have a part of theirs there could take all the places, and none could ever go. But one that
        // gets no further does not keep the others for ever.
        let goes_on = |entry: &Entry| entry.has_begun() && entry.upload_failures < PATIENCE;
        let begun = messages.all.iter().position(goes_on);
        for (place, entry) in messages.all.iter_mut().enumerate() {
            let message = &entry.message;
            let Some(file) = message.files.iter().find(|file| file.file_id == 0) else {
                continue;
            };
            if message.refused.is_some() || begun.is_some_and(|begun| begun != place) {
                continue;
            }
            match entry.upload_not_before.filter(|until| *until > now) {
                Some(until) => wait = Some(wait.map_or(until, |w| w.min(until))),
                None => {
                    if entry.going.is_none_or(|(id, ..)| id != file.upload_id) {
                        entry.going = Some((file.upload_id, 0, 0));
                    }
                    return NextUpload::Upload(message.send_id, file.clone());
                }
            }
        }
        NextUpload::Wait(wait)
    }

    /// The server could not be told that nobody wants this file. It is told later.
    pub(crate) fn give_up_failed(&self, file_id: u64, now: Instant) {
        let mut messages = self.lock();
        messages.give_up(file_id);
        messages.give_up_not_before = Some(now + LONGEST_WAIT);
    }

    /// The server has so many bytes of this upload. `false` if nobody wants it any more. Then it is
    /// given up.
    pub(crate) fn uploading(
        &self,
        send_id: &SendId,
        file: &Attached,
        file_id: u64,
        there: u64,
    ) -> bool {
        let mut messages = self.lock();
        let Some(entry) = messages.uploads(send_id, file) else {
            messages.give_up(file_id);
            return false;
        };
        let Some(going) = entry
            .going
            .as_mut()
            .filter(|(id, ..)| *id == file.upload_id)
        else {
            // The server's logs are others since then, and so is what has this number.
            return false;
        };
        if there > going.2 {
            entry.upload_failures = 0;
        }
        (going.1, going.2) = (file_id, there);
        // It may have been given up before, and the server not told yet.
        messages.given_up.retain(|other| *other != file_id);
        true
    }

    /// The server has all of this file.
    pub(crate) fn uploaded(&self, send_id: &SendId, file: &Attached, file_id: u64) {
        let mut messages = self.lock();
        // If somebody took the message back meanwhile, the file is given up already.
        let Some(entry) = messages.uploads(send_id, file) else {
            return;
        };
        let is_it = |(upload_id, number, _)| (upload_id, number) == (file.upload_id, file_id);
        if !entry.going.is_some_and(is_it) {
            return;
        }
        entry.going = None;
        entry.upload_failures = 0;
        let files = entry.message.files.iter_mut();
        for there in files.filter(|f| f.upload_id == file.upload_id) {
            there.file_id = file_id;
        }
        messages.wake();
    }

    /// It did not work, or nobody knows, and is tried again later. With a `code` it is not.
    pub(crate) fn upload_failed(
        &self,
        send_id: &SendId,
        file: &Attached,
        code: Option<ErrorCode>,
        wanted: Option<Duration>,
        now: Instant,
    ) {
        let mut messages = self.lock();
        // There is room again once the messages that have them are sent, or the server knows that
        // nobody wants them.
        let other = |entry: &Entry| entry.message.send_id != *send_id && entry.has_some();
        let have_files = !messages.given_up.is_empty()
            || (messages.all.iter()).any(|entry| entry.message.refused.is_none() && other(entry));
        if code == Some(ErrorCode::TOO_MANY) {
            messages.make_places(send_id);
        }
        let code = code.filter(|code| *code != ErrorCode::TOO_MANY || !have_files);
        let Some(entry) = messages.uploads(send_id, file) else {
            return;
        };
        if let Some(code) = code {
            entry.message.refused = Some(code);
            return;
        }
        let wait = pause(&mut entry.upload_failures, wanted);
        entry.upload_not_before = Some(now + wait);
    }

    /// The server does not have what it had of this message's files. They are uploaded anew, but
    /// not over and over again.
    pub(crate) fn upload_gone(&self, send_id: &SendId, file: &Attached) {
        if let Some(entry) = self.lock().uploads(send_id, file)
            && !entry.begin_anew()
        {
            entry.message.refused = Some(ErrorCode::FILE_GONE);
        }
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
            let is_ready = entry.message.refused.is_none() && entry.message.is_uploaded();
            if !is_ready || !channels.insert(channel_id) {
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
                let files = entry.message.files.iter();
                return Next::Send(SendMessage {
                    channel_id,
                    send_id: entry.message.send_id.to_vec(),
                    content: entry.message.content.clone(),
                    reply_to: entry.message.reply_to,
                    files: files.map(|f| FileId { id: f.file_id }).collect(),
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
            ErrorCode::FILE_GONE if entry.begin_anew() => {
                messages.wake();
                None
            }
            _ => {
                entry.message.refused = Some(code);
                Some(entry.message.send_id)
            }
        }
    }

    /// The server's logs are others, and so may be the messages with the numbers from before. It is
    /// better to answer nothing than something else. The same goes for the numbers of files.
    pub(crate) fn forget_answered(&self, log_id: LogId) {
        let mut messages = self.lock();
        messages.log_id = Some(log_id);
        for entry in &mut messages.all {
            entry.message.reply_to = 0;
            entry.forget_files();
        }
        messages.given_up.clear();
        messages.wake();
    }

    fn lock(&self) -> MutexGuard<'_, Messages> {
        // Nothing in there can be left half done.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How long to wait after a failure, longer each time.
fn pause(failures: &mut u32, wanted: Option<Duration>) -> Duration {
    let wait = FIRST_WAIT * (1 << (*failures).min(6));
    *failures = failures.saturating_add(1);
    wait.min(LONGEST_WAIT).max(wanted.unwrap_or_default())
}

impl Unsent {
    /// Whether the server has all of its files.
    fn is_uploaded(&self) -> bool {
        self.files.iter().all(|file| file.file_id != 0)
    }
}

impl Entry {
    fn uploaded_bytes(&self) -> u64 {
        let whole = self.message.files.iter().filter(|f| f.file_id != 0);
        let part = self.going.map_or(0, |(.., bytes)| bytes);
        whole.fold(part, |sum, file| sum.saturating_add(file.bytes))
    }

    /// Whether the server has some of its files, or a part of one, and still gets the others.
    fn has_begun(&self) -> bool {
        self.message.refused.is_none() && self.has_some() && !self.message.is_uploaded()
    }

    /// Whether the server has some of its files, or a part of one.
    fn has_some(&self) -> bool {
        let has_part = self.going.is_some_and(|(_, file_id, _)| file_id != 0);
        has_part || self.message.files.iter().any(|file| file.file_id != 0)
    }

    /// Has it wait before it is sent again.
    fn wait(&mut self, wanted: Option<Duration>, now: Instant) {
        self.not_before = Some(now + pause(&mut self.failures, wanted));
    }

    /// The server is asked about each file again. It goes on with what it has.
    fn forget_files(&mut self) {
        self.going = None;
        for file in &mut self.message.files {
            file.file_id = 0;
        }
    }

    /// `false` if that was done before.
    fn begin_anew(&mut self) -> bool {
        self.forget_files();
        !std::mem::replace(&mut self.is_anew, true)
    }
}

impl Messages {
    fn find(&self, send_id: &[u8]) -> Option<usize> {
        self.all.iter().position(|m| m.message.send_id == *send_id)
    }

    /// The server is told that nobody wants this file, unless there is none.
    fn give_up(&mut self, file_id: u64) {
        if file_id != 0 && !self.given_up.contains(&file_id) {
            self.given_up.push(file_id);
        }
    }

    /// Gives up what the server has of another message, if all that it has are parts of some: none of
    /// them would ever go. That is so after one was refused and is tried again.
    fn make_places(&mut self, send_id: &SendId) {
        let has_files = |entry: &Entry| !entry.message.files.is_empty();
        let goes = |entry: &Entry| {
            entry.message.refused.is_none() && has_files(entry) && entry.message.is_uploaded()
        };
        if self.all.iter().any(goes) {
            return;
        }
        let other = |entry: &Entry| entry.message.send_id != *send_id && entry.has_begun();
        let Some(place) = self.all.iter().rposition(other) else {
            return;
        };
        let entry = &mut self.all[place];
        let part = entry.going.map(|(_, file_id, _)| file_id);
        let whole = entry.message.files.iter().map(|file| file.file_id);
        let all: Vec<_> = whole.chain(part).collect();
        entry.forget_files();
        for file_id in all {
            self.give_up(file_id);
        }
    }

    /// The message that waits for this upload.
    fn uploads(&mut self, send_id: &SendId, file: &Attached) -> Option<&mut Entry> {
        let place = self.find(send_id)?;
        let entry = &mut self.all[place];
        let is_it = |other: &Attached| other.upload_id == file.upload_id && other.file_id == 0;
        let is_wanted = entry.message.refused.is_none() && entry.message.files.iter().any(is_it);
        is_wanted.then_some(entry)
    }

    fn wake(&self) {
        if let Some(nudge) = &self.nudge {
            nudge.wake();
        }
        if let Some(bell) = &self.bell {
            bell.ring();
        }
    }
}
