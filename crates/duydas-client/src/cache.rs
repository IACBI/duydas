//! What the client has of a server: the channels, their last messages, and what is still to be
//! sent. It is there at once after a start, also without the network (ADR 0077).
//!
//! It is kept in an encrypted file whose key is with the session's token in the system's store for
//! secrets. When the session ends, the key goes, and nobody can read the file any more, nor a copy
//! of it in a backup.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use duydas_proto::Message as _;
use duydas_proto::device::{
    self, ChannelDropped, ChannelList, KeptFile, KeptMessage, KeptReaction, KnownChannel, NewLog,
    Record, RecordKind, UnsentChange,
};
use duydas_proto::requests::{Channel, HistoryMessage, Messages, Reaction};
use duydas_proto::v1::{self, ErrorCode};
use duydas_sys::crypto::{self, HmacSha256, fill_random, wipe};

use crate::attached::Attached;
use crate::gateway::{LogId, MOST_REACTIONS, Update};
use crate::outbox::{Outbox, SendId, Unsent};
use journal::{AROUND, Journal};

mod journal;
#[cfg(test)]
mod tests;

/// The most messages that are kept of a channel, and of all channels together.
const OF_ONE: usize = 500;
const OF_ALL: usize = 50_000;
/// The most bytes of text of all channels together.
const TEXT: usize = 64 << 20;
/// Once so much came to the channel that the user looks at, this is how much stays of it. Until then
/// it has all of them, so whoever reads older ones is not taken away from there.
const OF_SHOWN: Most = Most {
    messages: if cfg!(test) { 2000 } else { 20_000 },
    text: 32 << 20,
};
/// Under how many messages that are not here changes are remembered.
const MOST_REMEMBERED: usize = if cfg!(test) { 8 } else { 1000 };
/// Of how many messages a record is made when everything is written anew.
const IN_A_RECORD: usize = 100;
/// The file is written anew when it has twice what is needed and this much more.
const ROOM: u64 = if cfg!(test) { 4096 } else { 1 << 20 };

const FILE: &str = "cache";
const LOCK: &str = "lock";
/// The file that [`OnlyApp`] locks.
const APP: &str = "app";
/// How long a folder's name is.
const NAME: usize = 32;

/// Opens what is kept. It is made with the session and ends with it.
#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; Self::LENGTH]);

impl Key {
    pub(crate) const LENGTH: usize = 32;

    pub(crate) fn random() -> Result<Self, crypto::Error> {
        let mut key = Self([0; Self::LENGTH]);
        fill_random(&mut key.0)?;
        Ok(key)
    }

    pub(crate) fn from_bytes(bytes: [u8; Self::LENGTH]) -> Self {
        Self(bytes)
    }

    pub(crate) fn bytes(&self) -> &[u8; Self::LENGTH] {
        &self.0
    }

    /// Where its file is. Without the key nobody can tell whose folder that is.
    fn folder(&self) -> Result<String, crypto::Error> {
        use fmt::Write as _;
        let tag = HmacSha256::new(&self.0)?.tag(&[b"folder"])?;
        let mut name = String::with_capacity(NAME);
        for byte in &tag[..NAME / 2] {
            let _ = write!(name, "{byte:02x}");
        }
        Ok(name)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key")
    }
}

/// Why something cannot be kept on the device.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Another app of this user runs already.
    InUse,
    /// The system does not read or write it.
    Io(io::Error),
    /// The cryptographic library failed.
    Crypto(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InUse => f.write_str("the app runs already"),
            Self::Io(error) => write!(f, "the cache cannot be read or written: {error}"),
            Self::Crypto(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InUse => None,
            Self::Io(error) => Some(error),
            Self::Crypto(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

/// A channel's last messages, without a gap.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Timeline {
    position: u64,
    floor: u64,
    left_out_by: String,
    messages: VecDeque<HistoryMessage>,
}

impl fmt::Debug for Timeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Timeline")
            .field("position", &self.position)
            .field("floor", &self.floor)
            .field("messages", &self.messages.len())
            .finish_non_exhaustive()
    }
}

/// How much memory a message takes that another one may not.
fn text_of(message: &HistoryMessage) -> usize {
    let names = message.files.iter().map(|file| file.name.len());
    let emojis = message.reactions.iter().map(|one| one.emoji.len());
    let lists = size_of_val(&*message.files) + size_of_val(&*message.reactions);
    let who = message.author_name.len() + message.send_id.len();
    message.content.len() + who + lists + names.chain(emojis).sum::<usize>()
}

/// The channel with the most of these, by the channel of each.
fn largest(channels: impl Iterator<Item = u64>) -> Option<u64> {
    let mut counts = BTreeMap::new();
    for channel in channels {
        *counts.entry(channel).or_insert(0) += 1;
    }
    let largest = counts.into_iter().max_by_key(|(_, count)| *count);
    largest.map(|(channel, _)| channel)
}

impl Timeline {
    /// The messages, the oldest first.
    pub fn messages(&self) -> impl DoubleEndedIterator<Item = &HistoryMessage> + ExactSizeIterator {
        self.messages.iter()
    }

    /// If there are older ones, what [`Session::history`](crate::session::Session::history) takes
    /// as `before` for the next of them.
    #[must_use]
    pub fn older(&self) -> Option<u64> {
        (self.floor > 0).then(|| self.floor.saturating_add(1))
    }

    fn place(&self, message: u64) -> Option<usize> {
        self.messages
            .binary_search_by_key(&message, |m| m.sequence)
            .ok()
    }

    /// How many of the first messages are too many.
    fn too_many(&self, most: Most) -> usize {
        let mut text = 0;
        let fits = |message: &&HistoryMessage| {
            text += text_of(message);
            text <= most.text
        };
        let last = self.messages.iter().rev().take(most.messages);
        self.messages.len() - last.take_while(fits).count()
    }

    /// Says whether it dropped any.
    fn trim(&mut self, most: Most) -> bool {
        let too_many = self.too_many(most);
        let last = self.messages.drain(..too_many).next_back();
        if let Some(last) = &last {
            self.floor = last.sequence;
        }
        // Dropping messages leaves their room. A new one is much faster than `shrink_to`, which took
        // Windows most of a second for thousands of channels.
        let messages = &mut self.messages;
        if messages.capacity() > 2 * messages.len() {
            let mut fewer = VecDeque::with_capacity(messages.len());
            fewer.append(messages);
            *messages = fewer;
        }
        last.is_some()
    }

    fn record(&self, channel_id: u64, anew: bool, messages: Vec<KeptMessage>) -> Record {
        self.record_to(self.position, channel_id, anew, messages)
    }

    fn record_to(
        &self,
        position: u64,
        channel_id: u64,
        anew: bool,
        messages: Vec<KeptMessage>,
    ) -> Record {
        Record {
            kind: Some(RecordKind::Timeline(device::Timeline {
                channel_id,
                anew,
                position,
                floor: self.floor,
                left_out_by: self.left_out_by.clone(),
                messages,
                deleted: 0,
                reacted: 0,
                reactions: Vec::new(),
            })),
        }
    }
}

/// What is kept of one channel, or how much came for all.
#[derive(Clone, Copy, Default)]
struct Most {
    messages: usize,
    text: usize,
}

/// What became of older messages that the server sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    /// They are there now, but for those that were deleted meanwhile.
    All,
    /// They do not belong before what is there, such as because the channel began anew meanwhile.
    DoesNotFit,
    /// The server may have read them before something of which this does not know any more. The same
    /// ones can be asked for again.
    AskAgain,
}

/// See the [module](self).
///
/// Whatever changes it writes to the disk. That may take a while, so it does not belong on the
/// thread that draws.
#[derive(Default)]
pub struct Cache {
    channels: Vec<Channel>,
    /// Which of the server's logs the timelines are from.
    log_id: Option<LogId>,
    timelines: BTreeMap<u64, Timeline>,
    /// Messages that were deleted before they came here, with their channels. An answer of the
    /// server may still have them, if it was asked before.
    deleted: BTreeSet<(u64, u64)>,
    /// What happened under messages that are not here, for the same reason.
    reacted: BTreeMap<(u64, u64), Vec<Change>>,
    /// Channels in which that was too much. The next page that comes for one of them may have been
    /// read before something of it, so it is not taken. The one after that was asked for later.
    distrusted: BTreeSet<u64>,
    unsent: Vec<Unsent>,
    /// The channel that the user looks at.
    shown: Option<u64>,
    /// What came to it since it is shown, or since older messages of it were last dropped.
    came_here: Most,
    /// What came since all channels were last trimmed.
    came: Most,
    file: Option<Kept>,
}

impl fmt::Debug for Cache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cache")
            .field("channels", &self.channels.len())
            .field("unsent", &self.unsent.len())
            .field("is_kept", &self.is_kept())
            .finish_non_exhaustive()
    }
}

/// The file, and what keeps other apps from it.
struct Kept {
    /// What is in it gives what is in memory, and maybe older messages before that. `None` after
    /// it could not be written. The lock stays, as the session is in use all the same.
    journal: Option<Journal>,
    key: Key,
    /// How long it would be with nothing in it that is not needed.
    length: u64,
    base: PathBuf,
    folder: PathBuf,
    lock: File,
}

impl Cache {
    /// One that is gone when the app ends. It is for a session that is not
    /// [kept](crate::session::Session::is_kept): without a store for its key, nothing of it is
    /// written to the disk.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Opens what is there for this key, or begins anew. `base` is the app's folder, as
    /// [`folder`] gives it. Nobody else can open it as long as this is there.
    ///
    /// What cannot be read is dropped, as the server has it, but for what is still to be sent. If
    /// nothing can be written, it is all in memory and not [kept](Self::is_kept).
    ///
    /// # Errors
    ///
    /// See [`Error`]. After [`Error::Io`], what is there may be read later, such as when another
    /// program has the file open.
    pub fn open(base: &Path, key: &Key) -> Result<Self, Error> {
        make_folder(base)?;
        let alone = alone(base)?;
        let folder = base.join(key.folder()?);
        make_folder(&folder)?;
        let lock = lock_file(&folder)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::InUse),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let path = folder.join(FILE);
        let mut cache = Self::default();
        let mut journal = None;
        if let Some(found) = Journal::read(&path, key)? {
            let mut good = 0;
            for record in &found.records {
                // What comes after one that cannot be read may build upon it. One of a kind that
                // this version does not know can be read.
                let Ok(Record { kind }) = Record::decode(record) else {
                    break;
                };
                kind.into_iter().for_each(|kind| cache.take(kind));
                good += 1;
            }
            journal = found.first(good).ok();
        }
        let before = cache.timelines.len();
        // This version may know what another one left out.
        cache.timelines.retain(|_, timeline| {
            timeline.left_out_by.is_empty() || timeline.left_out_by == VERSION
        });
        let is_shorter = cache.trim() || cache.timelines.len() != before;
        let around = AROUND as u64;
        let length = cache.records().map(|r| r.len() as u64 + around).sum();
        let (journal, length) = match journal {
            Some(journal) if is_shorter || is_long(&journal, length) => cache.rewrite(journal, key),
            Some(journal) => (Some(journal), length),
            None => (Journal::create(&path, key, cache.records()).ok(), length),
        };
        if journal.is_none() {
            let _ = journal::delete(&path);
        }
        drop(alone);
        cache.file = Some(Kept {
            journal,
            key: key.clone(),
            length,
            base: base.to_owned(),
            folder,
            lock,
        });
        Ok(cache)
    }

    /// Whether it will be there after the app ends. That ends with the first failure to write.
    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.file
            .as_ref()
            .is_some_and(|file| file.journal.is_some())
    }

    /// The channels, as the server gave them last.
    #[must_use]
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    /// What there is of a channel. `None` before the gateway said where it begins.
    #[must_use]
    pub fn timeline(&self, channel_id: u64) -> Option<&Timeline> {
        self.timelines.get(&channel_id)
    }

    /// Which logs the [positions](Self::positions) are in, for
    /// [`Gateway::new`](crate::gateway::Gateway::new).
    #[must_use]
    pub fn log_id(&self) -> Option<LogId> {
        self.log_id
    }

    /// Where the client is, for [`Gateway::new`](crate::gateway::Gateway::new).
    pub fn positions(&self) -> impl Iterator<Item = (u64, u64)> {
        let position = |(channel_id, timeline): (&u64, &Timeline)| (*channel_id, timeline.position);
        self.timelines.iter().map(position)
    }

    /// What was still to be sent, for [`Outbox::new`](crate::outbox::Outbox::new).
    #[must_use]
    pub fn unsent(&self) -> &[Unsent] {
        &self.unsent
    }

    /// The server's answer to [`Session::channels`](crate::session::Session::channels).
    pub fn set_channels(&mut self, channels: Vec<Channel>) {
        if self.channels != channels {
            self.channels = channels;
            self.keep(&channel_list(&self.channels), false);
        }
    }

    /// Takes in what the gateway tells. The others are nothing that is kept.
    pub fn apply(&mut self, update: &Update) {
        match update {
            Update::NewLog { log_id } => {
                // Both at once, or old positions could be taken for some in the new logs.
                self.begin_log(Some(*log_id));
                self.keep(&new_log(*log_id), false);
            }
            Update::Message {
                channel_id,
                sequence,
                message,
            } => {
                let message = HistoryMessage {
                    sequence: *sequence,
                    author_id: message.author_id,
                    created_at_ms: message.created_at_ms,
                    content: message.content.clone(),
                    send_id: message.send_id.clone(),
                    author_name: message.author_name.clone(),
                    reply_to: message.reply_to,
                    reactions: Vec::new(),
                    files: message.files.clone(),
                };
                self.event(*channel_id, *sequence, Some(message));
            }
            Update::Deleted {
                channel_id,
                sequence,
                message,
            } => self.delete(*channel_id, *sequence, *message),
            Update::Reacted {
                channel_id,
                sequence,
                message,
                emoji,
                count,
                mine,
            } => {
                let change = Change {
                    emoji: emoji.clone(),
                    count: *count,
                    mine: *mine,
                };
                self.react(*channel_id, *sequence, *message, change);
            }
            Update::Unknown {
                channel_id,
                sequence,
            } => self.event(*channel_id, *sequence, None),
            Update::Resync {
                channel_id,
                sequence,
            } => {
                let timeline = Timeline {
                    position: *sequence,
                    floor: *sequence,
                    ..Timeline::default()
                };
                let record = timeline.record(*channel_id, true, Vec::new());
                self.timelines.insert(*channel_id, timeline);
                // There may be something newer that nobody told.
                self.forget(*channel_id);
                self.keep(&record, false);
            }
            Update::Gone { channel_id } => {
                let channel_id = *channel_id;
                if self.drop_channel(channel_id) {
                    let kind = Some(RecordKind::Dropped(ChannelDropped { channel_id }));
                    self.keep(&Record { kind }, false);
                }
            }
            _ => {}
        }
    }

    /// Takes in older messages of a channel, the answer to
    /// [`Session::history`](crate::session::Session::history) with `before` from
    /// [`Timeline::older`].
    #[must_use]
    pub fn add_older(&mut self, channel_id: u64, before: u64, page: &Messages) -> Added {
        let Some(timeline) = self.timelines.get_mut(&channel_id) else {
            return Added::DoesNotFit;
        };
        if timeline.older() != Some(before) {
            return Added::DoesNotFit;
        }
        // The newest first, each older than the one before.
        let mut next = before;
        for message in &page.messages {
            if message.sequence >= next || message.sequence == 0 {
                return Added::DoesNotFit;
            }
            next = message.sequence;
        }
        if page.more && page.messages.is_empty() {
            return Added::DoesNotFit;
        }
        if self.distrusted.remove(&channel_id) {
            return Added::AskAgain;
        }
        timeline.floor = if page.more { next - 1 } else { 0 };
        let has_all = before - timeline.floor - 1 == page.messages.len() as u64;
        // Another version may not know them, and would leave them out when it writes the file.
        let has_new = |m: &HistoryMessage| !m.reactions.is_empty() || !m.files.is_empty();
        if !has_all || page.messages.iter().any(has_new) {
            VERSION.clone_into(&mut timeline.left_out_by);
        }
        let deleted = &self.deleted;
        let is_there = |m: &&HistoryMessage| !deleted.contains(&(channel_id, m.sequence));
        let (mut messages, mut text) = (Vec::new(), 0);
        for message in page.messages.iter().filter(is_there) {
            let mut message = message.clone();
            let changes = self.reacted.get(&(channel_id, message.sequence));
            for change in changes.into_iter().flatten() {
                change.apply(&mut message.reactions);
            }
            messages.push(kept(&message));
            text += text_of(&message);
            timeline.messages.push_front(message);
        }
        messages.reverse();
        let came = messages.len();
        let record = timeline.record(channel_id, false, messages);
        // What the server is asked for from now on knows of all this.
        self.forget(channel_id);
        self.keep(&record, false);
        self.count(came, text);
        Added::All
    }

    /// Forgets what was told about messages of this channel that are not here.
    fn forget(&mut self, channel_id: u64) {
        self.deleted.retain(|(channel, _)| *channel != channel_id);
        self.reacted
            .retain(|(channel, _), _| *channel != channel_id);
        self.distrusted.remove(&channel_id);
    }

    /// Keeps what is in the outbox now. It is to be called after each change there, and before a
    /// new message is shown as one that will be sent.
    pub fn keep_unsent(&mut self, outbox: &Outbox) {
        self.set_unsent(&outbox.messages());
    }

    fn set_unsent(&mut self, unsent: &[Unsent]) {
        let mut change = UnsentChange::default();
        // What is added comes last. So those stay that follow each other as before, up to the
        // first that does not, and the rest is taken out and added again.
        let mut old = self.unsent.iter();
        let mut stay = 0;
        for now in unsent {
            let mut ahead = old.clone();
            let skipped = ahead.position(|before| before.send_id == now.send_id);
            let Some(skipped) = skipped else {
                break;
            };
            let gone = old.by_ref().take(skipped);
            change.removed.extend(gone.map(|m| m.send_id.to_vec()));
            if old.next() != Some(now) {
                change.added.push(added(now));
            }
            stay += 1;
        }
        change.removed.extend(old.map(|m| m.send_id.to_vec()));
        change.added.extend(unsent[stay..].iter().map(added));
        if change != UnsentChange::default() {
            self.unsent = unsent.to_vec();
            let kind = Some(RecordKind::Unsent(change));
            self.keep(&Record { kind }, true);
        }
    }

    /// Deletes everything. It is for the end of the session, whatever ended it.
    ///
    /// # Errors
    ///
    /// The system does not delete it. Nobody can read it any more without the session's key.
    pub fn clear(&mut self) -> Result<(), Error> {
        let file = self.file.take();
        *self = Self::default();
        file.map_or(Ok(()), Kept::delete)
    }

    /// Deletes what other sessions left behind in the app's folder, such as when the app ended
    /// before it could. What another app has open stays.
    ///
    /// Only the last session that was signed in can still be used, so this has to be the cache of
    /// that one.
    ///
    /// # Errors
    ///
    /// The folder cannot be read. If something in it cannot be deleted, the rest is all the same.
    pub fn sweep(&self) -> Result<(), Error> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let _alone = alone(&file.base)?;
        for entry in fs::read_dir(&file.base)? {
            let folder = entry?.path();
            let name = folder.file_name().and_then(|name| name.to_str());
            let is_one = name.is_some_and(|name| {
                name.len() == NAME && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            });
            if !is_one || folder == file.folder {
                continue;
            }
            let lock = File::open(folder.join(LOCK));
            if lock.as_ref().is_ok_and(|lock| lock.try_lock().is_err()) {
                continue;
            }
            if journal::delete(&folder.join(FILE)).is_ok() {
                drop(lock);
                let _ = fs::remove_dir_all(&folder);
            }
        }
        Ok(())
    }

    /// The channel that the user looks at. Of all others, only the last messages stay in memory
    /// too. This one drops older messages only when a [message](Update::Message) comes, after very
    /// many of them. [`Timeline::older`] is another one then.
    pub fn show(&mut self, channel_id: Option<u64>) {
        let before = std::mem::replace(&mut self.shown, channel_id);
        if before != channel_id {
            self.came_here = Most::default();
        }
        let most = self.most();
        if let Some(before) = before.filter(|_| before != channel_id)
            && let Some(timeline) = self.timelines.get_mut(&before)
            && timeline.trim(most)
        {
            let record = timeline.record(before, false, Vec::new());
            self.keep(&record, false);
        }
    }

    /// Says whether it dropped anything.
    fn trim(&mut self) -> bool {
        self.came = Most::default();
        let most = self.most();
        let mut dropped = false;
        for (channel_id, timeline) in &mut self.timelines {
            if self.shown != Some(*channel_id) {
                dropped |= timeline.trim(most);
            }
        }
        dropped
    }

    fn most(&self) -> Most {
        let channels = self.timelines.len().max(1);
        Most {
            messages: (OF_ALL / channels).min(OF_ONE),
            text: TEXT / channels,
        }
    }

    /// The timeline of an event that comes next in it, which it then has.
    fn next_event(&mut self, channel_id: u64, sequence: u64) -> Option<&mut Timeline> {
        let timeline = self.timelines.get_mut(&channel_id);
        let timeline = timeline.filter(|t| t.position.checked_add(1) == Some(sequence));
        debug_assert!(timeline.is_some(), "the gateway began from somewhere else");
        let timeline = timeline?;
        timeline.position = sequence;
        Some(timeline)
    }

    /// How much stays of a channel that nobody looks at, if it is time to drop what is older. That is
    /// not after each event, so that it does not begin anew with each.
    fn trims_at(&self, channel_id: u64, sequence: u64) -> Option<Most> {
        let is_time = self.shown != Some(channel_id) && sequence.is_multiple_of(IN_A_RECORD as u64);
        is_time.then(|| self.most())
    }

    /// The same for the channel that the user looks at, to which a message comes with so much text.
    fn trims_shown(&mut self, channel_id: u64, text: usize) -> Option<Most> {
        if self.shown != Some(channel_id) {
            return None;
        }
        let came = &mut self.came_here;
        came.messages += 1;
        came.text += text;
        let is_time = came.messages >= OF_SHOWN.messages || came.text >= OF_SHOWN.text;
        is_time.then(|| {
            *came = Most::default();
            OF_SHOWN
        })
    }

    fn delete(&mut self, channel_id: u64, sequence: u64, message: u64) {
        let trims = self.trims_at(channel_id, sequence);
        let Some(timeline) = self.next_event(channel_id, sequence) else {
            return;
        };
        let place = timeline.place(message);
        if let Some(place) = place {
            timeline.messages.remove(place);
        }
        let is_older = message <= timeline.floor;
        // A version of the app that does not know this kind of event would keep the message.
        VERSION.clone_into(&mut timeline.left_out_by);
        if let Some(most) = trims {
            timeline.trim(most);
        }
        let mut record = timeline.record(channel_id, false, Vec::new());
        if let Some(RecordKind::Timeline(timeline)) = &mut record.kind {
            // Also if it is not in memory: the file may have more.
            timeline.deleted = message;
        }
        if is_older && !self.distrusted.contains(&channel_id) {
            self.remember_deleted((channel_id, message));
        }
        self.keep(&record, false);
    }

    /// Remembers that a message is deleted that is not here.
    fn remember_deleted(&mut self, message: (u64, u64)) {
        if self.deleted.len() >= MOST_REMEMBERED
            && !self.deleted.contains(&message)
            && let Some(largest) = largest(self.deleted.iter().map(|(channel, _)| *channel))
        {
            self.forget(largest);
            self.distrusted.insert(largest);
            if largest == message.0 {
                return;
            }
        }
        self.deleted.insert(message);
    }

    /// Remembers what happened under a message that is not here.
    fn remember(&mut self, message: (u64, u64), mut change: Change) {
        if self.reacted.len() >= MOST_REMEMBERED
            && !self.reacted.contains_key(&message)
            // The one with the most of them pays for it, and not whichever comes next.
            && let Some(largest) = largest(self.reacted.keys().map(|(channel, _)| *channel))
        {
            self.forget(largest);
            self.distrusted.insert(largest);
            if largest == message.0 {
                return;
            }
        }
        let changes = self.reacted.entry(message).or_default();
        if let Some(before) = changes.iter_mut().find(|c| c.emoji == change.emoji) {
            change.mine = change.mine.or(before.mine);
            *before = change;
        } else if changes.len() < MOST_REACTIONS {
            changes.push(change);
        }
    }

    fn react(&mut self, channel_id: u64, sequence: u64, message: u64, change: Change) {
        let trims = self.trims_at(channel_id, sequence);
        let Some(timeline) = self.next_event(channel_id, sequence) else {
            return;
        };
        // A version of the app that does not know this kind of event would leave it out.
        VERSION.clone_into(&mut timeline.left_out_by);
        let place = timeline.place(message);
        let text = place.map_or(0, |_| size_of::<Reaction>() + change.emoji.len());
        let reactions = place.map(|place| {
            let reactions = &mut timeline.messages[place].reactions;
            change.apply(reactions);
            reactions.iter().map(kept_reaction).collect()
        });
        let is_older = message <= timeline.floor;
        if let Some(most) = trims {
            timeline.trim(most);
        }
        let mut record = timeline.record(channel_id, false, Vec::new());
        if let (Some(RecordKind::Timeline(timeline)), Some(reactions)) =
            (&mut record.kind, reactions)
        {
            (timeline.reacted, timeline.reactions) = (message, reactions);
        }
        if is_older && !self.distrusted.contains(&channel_id) {
            self.remember((channel_id, message), change);
        }
        self.keep(&record, false);
        self.count(0, text);
    }

    fn event(&mut self, channel_id: u64, sequence: u64, message: Option<HistoryMessage>) {
        let text = message.as_ref().map(text_of);
        let trims = self.trims_at(channel_id, sequence);
        let trims = trims.or_else(|| self.trims_shown(channel_id, text?));
        let Some(timeline) = self.next_event(channel_id, sequence) else {
            return;
        };
        // What a version of the app does not know, it leaves out.
        if message.as_ref().is_none_or(|m| !m.files.is_empty()) {
            VERSION.clone_into(&mut timeline.left_out_by);
        }
        let messages = message.iter().map(kept).collect();
        timeline.messages.extend(message);
        if let Some(most) = trims {
            timeline.trim(most);
        }
        let record = timeline.record(channel_id, false, messages);
        self.keep(&record, false);
        self.count(1, text.unwrap_or_default());
    }

    /// Trims all channels after so much came. Many of them hold too much together before one of them
    /// is trimmed by itself.
    fn count(&mut self, messages: usize, text: usize) {
        self.came.messages += messages;
        self.came.text += text;
        if self.came.messages >= OF_ALL || self.came.text >= TEXT {
            self.trim();
        }
    }

    /// Does what a record says.
    fn take(&mut self, kind: RecordKind) {
        match kind {
            RecordKind::Channels(list) => {
                let channel = |KnownChannel { id, name }| Channel { id, name };
                self.channels = list.channels.into_iter().map(channel).collect();
            }
            // One that is no name leaves none, and then the server has everything loaded anew.
            RecordKind::NewLog(NewLog { log_id }) => self.begin_log(log_id.try_into().ok()),
            RecordKind::Timeline(record) => {
                let timeline = self.timelines.entry(record.channel_id).or_default();
                if record.anew {
                    timeline.messages.clear();
                }
                timeline.position = record.position;
                timeline.floor = record.floor;
                timeline.left_out_by = record.left_out_by;
                let messages = record.messages.into_iter();
                let messages = messages.map(|message| HistoryMessage {
                    sequence: message.sequence,
                    author_id: message.author_id,
                    created_at_ms: message.created_at_ms,
                    content: message.content,
                    send_id: message.send_id,
                    author_name: message.author_name,
                    reply_to: message.reply_to,
                    reactions: message.reactions.into_iter().map(reaction).collect(),
                    files: message.files.into_iter().map(file).collect(),
                });
                // Some may be there: the file has more than the memory had, if it could not be
                // written anew. What is said last about their reactions counts.
                let mut new = Vec::new();
                for message in messages {
                    match timeline.place(message.sequence) {
                        Some(place) => timeline.messages[place].reactions = message.reactions,
                        None => new.push(message),
                    }
                }
                let first = timeline.messages.front().map(|message| message.sequence);
                let is_older =
                    |message: &HistoryMessage| first.is_some_and(|f| message.sequence < f);
                let (older, newer): (Vec<_>, Vec<_>) = new.into_iter().partition(is_older);
                let last = timeline.messages.back().map(|message| message.sequence);
                let newer = newer
                    .into_iter()
                    .filter(|message| last.is_none_or(|last| message.sequence > last));
                for message in older.into_iter().rev() {
                    timeline.messages.push_front(message);
                }
                timeline.messages.extend(newer);
                let floor = timeline.floor;
                let is_dropped = |message: &mut HistoryMessage| message.sequence <= floor;
                while timeline.messages.pop_front_if(is_dropped).is_some() {}
                if let Some(place) = timeline.place(record.deleted) {
                    timeline.messages.remove(place);
                }
                if let Some(place) = timeline.place(record.reacted) {
                    let reactions = record.reactions.into_iter().map(reaction);
                    timeline.messages[place].reactions = reactions.collect();
                }
            }
            RecordKind::Dropped(ChannelDropped { channel_id }) => {
                self.drop_channel(channel_id);
            }
            RecordKind::Unsent(change) => {
                self.unsent
                    .retain(|message| change.removed.iter().all(|id| message.send_id != **id));
                for message in change.added {
                    let Ok(send_id) = SendId::try_from(message.send_id) else {
                        continue;
                    };
                    // Without one of them, it would not be what the user wrote.
                    let files = message.files.into_iter().map(attached).collect();
                    let Some(files) = files else {
                        continue;
                    };
                    let code = |code: u32| ErrorCode(code.cast_signed());
                    let message = Unsent {
                        send_id,
                        channel_id: message.channel_id,
                        content: message.content,
                        reply_to: message.reply_to,
                        files,
                        refused: message.refused.map(code),
                    };
                    match self.unsent.iter_mut().find(|m| m.send_id == send_id) {
                        Some(before) => *before = message,
                        None => self.unsent.push(message),
                    }
                }
            }
        }
    }

    /// Everything that is to be kept, as records.
    fn records(&self) -> impl Iterator<Item = Vec<u8>> {
        let timelines = self.timelines.iter().flat_map(|(channel_id, timeline)| {
            let messages = &timeline.messages;
            let last = messages.len().div_ceil(IN_A_RECORD).max(1) - 1;
            (0..=last).map(move |number| {
                let from = number * IN_A_RECORD;
                let piece = messages.range(from..messages.len().min(from + IN_A_RECORD));
                let piece: Vec<_> = piece.map(kept).collect();
                // If the file ends after this piece, the others are still missing.
                let to = piece.last().filter(|_| number != last);
                let to = to.map_or(timeline.position, |message| message.sequence);
                timeline.record_to(to, *channel_id, number == 0, piece)
            })
        });
        let unsent = self.unsent.iter().map(|message| Record {
            kind: Some(RecordKind::Unsent(UnsentChange {
                removed: Vec::new(),
                added: vec![added(message)],
            })),
        });
        // First what nobody else has, so that no damage behind it takes it away.
        unsent
            .chain(self.log_id.map(new_log))
            .chain(std::iter::once(channel_list(&self.channels)))
            .chain(timelines)
            .map(|record| record.encode())
    }

    fn begin_log(&mut self, log_id: Option<LogId>) {
        // The numbers may belong to other messages now. This is done with the name in one step, as
        // the app may end before it writes down what it still has to send. In a file, what is still
        // to be sent may be ahead of the first name.
        if self.log_id.is_some() && self.log_id != log_id {
            for message in &mut self.unsent {
                message.reply_to = 0;
                for file in &mut message.files {
                    file.file_id = 0;
                }
            }
        }
        self.log_id = log_id;
        self.timelines.clear();
        self.deleted.clear();
        self.reacted.clear();
        self.distrusted.clear();
    }

    /// Says whether it was there.
    fn drop_channel(&mut self, channel_id: u64) -> bool {
        let before = self.channels.len();
        self.channels.retain(|channel| channel.id != channel_id);
        self.forget(channel_id);
        self.timelines.remove(&channel_id).is_some() || self.channels.len() != before
    }

    /// Writes down what has just been done here. If that fails, the file is given up: what comes
    /// later would not fit to it.
    fn keep(&mut self, record: &Record, lasts: bool) {
        let Some(mut file) = self.file.take() else {
            return;
        };
        if let Some(mut journal) = file.journal.take() {
            let is_added = journal.add(&record.encode(), lasts).is_ok();
            if is_added && is_long(&journal, file.length) {
                self.trim();
                (file.journal, file.length) = self.rewrite(journal, &file.key);
            } else if is_added {
                file.journal = Some(journal);
            }
            if file.journal.is_none() {
                // The next start would send what the user has taken back since.
                let _ = journal::delete(&file.folder.join(FILE));
            }
        }
        self.file = Some(file);
    }

    /// Writes only what is needed, and says how long that is. The file goes on as it is if that
    /// fails. It may have older messages then that are not in memory any more.
    fn rewrite(&self, journal: Journal, key: &Key) -> (Option<Journal>, u64) {
        let journal = journal
            .rewrite(key, self.records())
            .map_or_else(|old| old, Some);
        // Of the old one too, or it would be tried again with each record.
        let length = journal.as_ref().map_or(0, |journal| journal.length);
        (journal, length)
    }
}

fn new_log(log_id: LogId) -> Record {
    let log_id = log_id.to_vec();
    Record {
        kind: Some(RecordKind::NewLog(NewLog { log_id })),
    }
}

fn is_long(journal: &Journal, needed: u64) -> bool {
    journal.length > needed.saturating_mul(2).saturating_add(ROOM)
}

impl Kept {
    fn delete(self) -> Result<(), Error> {
        let Self {
            journal,
            base,
            folder,
            lock,
            ..
        } = self;
        drop(journal);
        journal::delete(&folder.join(FILE))?;
        let _alone = alone(&base)?;
        drop(lock);
        fs::remove_dir_all(&folder)?;
        Ok(())
    }
}

fn lock_file(folder: &Path) -> io::Result<File> {
    let mut options = journal::only_mine();
    options.create(true).truncate(false).write(true);
    options.open(folder.join(LOCK))
}

/// Waits until no other app makes or deletes folders in there, and keeps them from it.
fn alone(base: &Path) -> io::Result<File> {
    let lock = lock_file(base)?;
    lock.lock()?;
    Ok(lock)
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn kept(message: &HistoryMessage) -> KeptMessage {
    KeptMessage {
        sequence: message.sequence,
        author_id: message.author_id,
        created_at_ms: message.created_at_ms,
        content: message.content.clone(),
        send_id: message.send_id.clone(),
        author_name: message.author_name.clone(),
        reply_to: message.reply_to,
        reactions: message.reactions.iter().map(kept_reaction).collect(),
        files: message.files.iter().map(kept_file).collect(),
    }
}

fn file(kept: KeptFile) -> v1::File {
    let KeptFile { id, name, bytes } = kept;
    v1::File { id, name, bytes }
}

fn kept_file(file: &v1::File) -> KeptFile {
    KeptFile {
        id: file.id,
        name: file.name.clone(),
        bytes: file.bytes,
    }
}

fn reaction(kept: KeptReaction) -> Reaction {
    let KeptReaction { emoji, count, mine } = kept;
    Reaction { emoji, count, mine }
}

fn kept_reaction(reaction: &Reaction) -> KeptReaction {
    KeptReaction {
        emoji: reaction.emoji.clone(),
        count: reaction.count,
        mine: reaction.mine,
    }
}

/// What the gateway told of an emoji under a message.
#[derive(Clone)]
struct Change {
    emoji: String,
    count: u32,
    /// If it was the user who did it.
    mine: Option<bool>,
}

impl Change {
    fn apply(&self, reactions: &mut Vec<Reaction>) {
        let place = reactions.iter().position(|r| r.emoji == self.emoji);
        match place {
            Some(place) if self.count == 0 => {
                reactions.remove(place);
            }
            Some(place) => {
                let reaction = &mut reactions[place];
                reaction.count = self.count;
                reaction.mine = self.mine.unwrap_or(reaction.mine);
            }
            None if self.count == 0 || reactions.len() >= MOST_REACTIONS => {}
            None => reactions.push(Reaction {
                emoji: self.emoji.clone(),
                count: self.count,
                mine: self.mine.unwrap_or(false),
            }),
        }
    }
}

fn channel_list(channels: &[Channel]) -> Record {
    let known = |channel: &Channel| KnownChannel {
        id: channel.id,
        name: channel.name.clone(),
    };
    let channels = channels.iter().map(known).collect();
    Record {
        kind: Some(RecordKind::Channels(ChannelList { channels })),
    }
}

fn added(message: &Unsent) -> device::Unsent {
    device::Unsent {
        send_id: message.send_id.to_vec(),
        channel_id: message.channel_id,
        content: message.content.clone(),
        refused: message.refused.map(|code| code.0.cast_unsigned()),
        reply_to: message.reply_to,
        files: message.files.iter().map(unsent_file).collect(),
    }
}

fn unsent_file(file: &Attached) -> device::UnsentFile {
    device::UnsentFile {
        upload_id: file.upload_id.to_vec(),
        // Only one whose path is text can be there.
        path: file.path.to_string_lossy().into_owned(),
        name: file.name.clone(),
        bytes: file.bytes,
        changed_ns: file.changed_ns,
        file_id: file.file_id,
    }
}

fn attached(file: device::UnsentFile) -> Option<Attached> {
    Some(Attached {
        upload_id: file.upload_id.try_into().ok()?,
        path: file.path.into(),
        name: file.name,
        bytes: file.bytes,
        changed_ns: file.changed_ns,
        file_id: file.file_id,
    })
}

fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// The app that has a session. As long as this is there, no other one of the same user gets one.
#[derive(Debug)]
pub struct OnlyApp {
    _lock: File,
}

impl OnlyApp {
    /// Two apps that use one session would end it (ADR 0073), so this comes before
    /// [`Session::resume`](crate::session::Session::resume). `base` is the app's folder, as
    /// [`folder`] gives it.
    ///
    /// # Errors
    ///
    /// [`Error::InUse`] if another app has it, and [`Error::Io`] if nobody can tell.
    pub fn new(base: &Path) -> Result<Self, Error> {
        make_folder(base)?;
        let mut options = journal::only_mine();
        options.create(true).truncate(false).write(true);
        let lock = options.open(base.join(APP))?;
        match lock.try_lock() {
            Ok(()) => Ok(Self { _lock: lock }),
            Err(TryLockError::WouldBlock) => Err(Error::InUse),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

/// The folder of the app's own data for this user: in `%LOCALAPPDATA%` on Windows, in
/// `~/Library/Application Support` on macOS, and in `$XDG_DATA_HOME` or `~/.local/share` elsewhere.
/// `None` if the system does not say.
#[must_use]
pub fn folder() -> Option<PathBuf> {
    folder_from(|name| std::env::var_os(name))
}

fn folder_from(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // One that is not absolute depends on where the app was started.
    let path = |name| {
        var(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = if cfg!(windows) {
        path("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        path("HOME").map(|home| home.join("Library").join("Application Support"))
    } else {
        path("XDG_DATA_HOME").or_else(|| Some(path("HOME")?.join(".local").join("share")))
    };
    Some(base?.join(if cfg!(any(windows, target_os = "macos")) {
        "Duydaş"
    } else {
        "duydas"
    }))
}
