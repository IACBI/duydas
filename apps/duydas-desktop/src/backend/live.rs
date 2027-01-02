//! What goes on while someone is signed in: the connection to the server, what is kept on this
//! device, what is still to be sent, and what is asked for meanwhile.
//!
//! One thread has all of it, and does one [`Work`] after the other. Others only wait: one for what
//! the server tells, one for its answers, one uploads files, and one saves some while there are any.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duydas_client::Interrupt;
use duydas_client::attached::{Attached, upload};
use duydas_client::cache::{Added, Cache, Timeline};
use duydas_client::calls::{self, Calls};
use duydas_client::download::{self, SaveError, download};
use duydas_client::gateway::{End, Gateway, Reason, Update};
use duydas_client::outbox::{self, New, Outbox, SendId, Unsent};
use duydas_client::server::Error;
use duydas_client::session::Session;
use duydas_client::voice::Connected;
use duydas_proto::requests::{Channels, HistoryMessage, Me, Messages};
use duydas_proto::v1::{self, ErrorCode};
use duydas_toolkit::Image;

use super::pictures::{self, NoPicture};
use super::{
    Draft, Event, Manage, Managed, Private, Problem, Unmanaged, Unsaved, Work, attach, device,
};

/// How many messages are asked for at once.
const PAGE: u32 = 50;
/// So many updates of the gateway wait at most. If there are more, no more is read from the server.
const MOST_UPDATES: usize = 512;
/// The same for entries of the record.
const ENTRIES: u32 = 50;
/// So many messages are shown before a message that was found, and as many after it.
const AROUND: usize = 25;
/// So many numbers after it are looked through for them, as reactions and deletions have some too.
const NUMBERS: u32 = 100;
/// What is asked for again after it did not work waits so long, and twice as long each time.
const AGAIN: Duration = Duration::from_secs(2);
const LONGEST_AGAIN: Duration = Duration::from_secs(60);

/// A message of the user's that is not among those of the channel yet.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Pending {
    pub(crate) send_id: SendId,
    pub(crate) channel_id: u64,
    pub(crate) content: String,
    /// The sequence of the message that it answers, or 0.
    pub(crate) reply_to: u64,
    pub(crate) files: Vec<Attached>,
    /// How many bytes of the files the server has.
    pub(crate) uploaded: u64,
    pub(crate) state: State,
}

impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pending")
            .field("channel_id", &self.channel_id)
            .field("bytes", &self.content.len())
            .field("files", &self.files.len())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Waiting,
    /// The server does not take it, and it goes only if the user says so.
    Refused(Refusal),
    /// The server has written it under this number, and the channel is not that far here.
    Written(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    TooLong,
    /// The user may not write there any more.
    NotAllowed,
    /// The user may not send files any more, or the server takes none.
    NoFiles,
    /// One of the files was changed or is not there any more.
    FileGone,
    FileTooLong,
    /// The server has no room for the files.
    NoRoom,
    Other,
}

impl Refusal {
    fn of(code: ErrorCode, message: &Unsent) -> Self {
        // Its text is not sent before all of its files are there.
        let is_of_file = message.files.iter().any(|file| file.file_id == 0);
        match code {
            ErrorCode::TOO_LONG if is_of_file => Self::FileTooLong,
            ErrorCode::TOO_LONG => Self::TooLong,
            ErrorCode::NOT_ALLOWED if is_of_file => Self::NoFiles,
            ErrorCode::NOT_ALLOWED => Self::NotAllowed,
            ErrorCode::FILE_GONE => Self::FileGone,
            ErrorCode::NO_ROOM => Self::NoRoom,
            _ => Self::Other,
        }
    }
}

/// Why nothing comes at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offline {
    Unreachable,
    NotTrusted,
    /// The server has too much to do, or fails.
    Refused,
    NotDuydas,
    AppTooOld,
    ServerTooOld,
    /// The same session is in use elsewhere. Nothing comes until the app starts anew.
    Replaced,
}

/// What came from the other two threads.
#[derive(Debug)]
pub(super) enum News {
    Update(Update),
    Ended(End),
    Channels(Result<Channels, Error>),
    Older {
        channel_id: u64,
        before: u64,
        page: Result<Messages, Error>,
    },
    /// The page that ends with that message.
    LookedUp {
        channel_id: u64,
        sequence: u64,
        since: u64,
        page: Result<Messages, Error>,
    },
    Me(Result<Me, Error>),
    Managed(Manage, Result<Managed, Error>),
    /// The outbox can tell something new of its files.
    Uploads,
    /// The session ended while they were uploaded.
    UploadsOver,
    /// So many bytes of the file that is being saved are there.
    Saving {
        file_id: u64,
        bytes: u64,
    },
    Saved(u64, Result<Private<PathBuf>, SaveError>),
    /// `None` if it was stopped.
    Picture(u64, Option<Result<Arc<Image>, NoPicture>>),
    /// These files were looked at.
    Attached(Event),
    Call(calls::News),
    Connected(Connected),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Channels,
    Me,
    Older {
        channel_id: u64,
        before: u64,
    },
    LookUp {
        channel_id: u64,
        sequence: u64,
        /// How often a message was deleted or the logs changed before. What was asked for before that
        /// is not what is asked for after it.
        since: u64,
    },
}

impl Ask {
    /// The channel that somebody has to look at for this to be worth asking again.
    fn channel(self) -> Option<u64> {
        match self {
            Self::Channels | Self::Me => None,
            Self::Older { channel_id, .. } | Self::LookUp { channel_id, .. } => Some(channel_id),
        }
    }
}

/// What the thread for requests is to do.
#[derive(Debug)]
enum Request {
    Ask(Ask),
    Manage(Manage),
}

/// What was asked for and is not there yet.
#[derive(Debug)]
struct Asked {
    ask: Ask,
    /// It did not work, and is asked for again.
    has_failed: bool,
    /// The channel dropped messages since, and was asked for others. This answer is of no use.
    is_over: bool,
}

/// A picture that is on its way.
struct GoingPicture {
    file: v1::File,
    stop: Interrupt,
    /// The connection was away meanwhile. If the picture does not come, that may be why.
    had_break: bool,
}

type TellCalls = Box<dyn FnMut(calls::News) + Send>;

pub(super) struct Live {
    /// Which one it is. News of an earlier one still come after its end.
    pub(super) number: u64,
    session: Arc<Mutex<Session>>,
    /// Ends what the session waits for.
    session_stop: Interrupt,
    gateway_stop: Interrupt,
    updates: Arc<Updates>,
    pub(super) calls: Arc<Calls>,
    /// The devices for calls are being looked for, and whether that is to be done once more.
    looks: Option<bool>,
    uploads_stop: Interrupt,
    /// There is a [`News::Uploads`] that was not heard yet. One is enough.
    uploads_told: Arc<AtomicBool>,
    /// The pictures that are on the screen and not here yet.
    pictures: VecDeque<v1::File>,
    /// The one that is on its way.
    picture: Option<GoingPicture>,
    /// The files to be saved after the one that is.
    saves: VecDeque<v1::File>,
    /// The number of that one, and what ends it.
    saving: Option<(u64, Interrupt)>,
    /// Where they go, if not to the system's folder for that.
    saves_to: Option<PathBuf>,
    work: Sender<Work>,
    requests: Sender<Request>,
    asked: Vec<Asked>,
    /// The user's number, once the gateway said it.
    user_id: Option<u64>,
    /// The server has said who the user is, so it is one that can.
    knows_me: bool,
    /// The lists for the pages that were asked for and are not there yet.
    lists: Vec<Manage>,
    /// What changed while the channels were asked for. The answer may not know of it yet.
    new: Vec<u64>,
    gone: Vec<u64>,
    /// When what failed is asked for again, and how long it is until the next time.
    again: Option<Instant>,
    pause: Duration,
    cache: Cache,
    outbox: Outbox,
    pending: Vec<Pending>,
    shown: Option<u64>,
    /// See [`Ask::LookUp`].
    changes: u64,
    /// How often there was [`Event::NewLogs`].
    logs: u64,
}

impl Live {
    /// Begins with what is kept on this device. `base` is the app's folder, if it keeps anything.
    pub(super) fn start(
        number: u64,
        session: Session,
        base: Option<&Path>,
        work: &Sender<Work>,
        tell: &impl Fn(Event),
    ) -> io::Result<Self> {
        Self::start_with(number, session, base, work, tell, Calls::new)
    }

    /// The same with calls on these devices.
    fn start_with(
        number: u64,
        mut session: Session,
        base: Option<&Path>,
        work: &Sender<Work>,
        tell: &impl Fn(Event),
        calls: impl FnOnce(TellCalls) -> io::Result<Calls>,
    ) -> io::Result<Self> {
        let session_stop = Interrupt::new();
        session.use_interrupt(&session_stop);
        // What cannot be opened is not needed: the server has all but what was still to be sent.
        let cache = base
            .zip(session.cache_key())
            .and_then(|(base, key)| Cache::open(base, key).ok())
            .unwrap_or_else(Cache::in_memory);
        let _ = cache.sweep();
        let outbox = Outbox::new(cache.unsent().iter().cloned());
        let session = Arc::new(Mutex::new(session));
        let gateway_stop = Interrupt::new();
        let updates = Arc::new(Updates::new());
        let (asks, wanted) = channel();
        {
            let (session, work) = (Arc::clone(&session), work.clone());
            let stop = session_stop.clone();
            std::thread::Builder::new()
                .name("requests".to_owned())
                .spawn(move || {
                    requests(&session, &stop, &wanted, &|news| said(&work, number, news));
                })?;
        }
        let calls = {
            let work = work.clone();
            Arc::new(calls(Box::new(move |news| {
                said(&work, number, News::Call(news));
            }))?)
        };
        {
            let mut gateway = Gateway::new(cache.log_id(), cache.positions());
            let (session, work) = (Arc::clone(&session), work.clone());
            let (outbox, stop) = (outbox.clone(), gateway_stop.clone());
            let calls = Arc::clone(&calls);
            let updates = Arc::clone(&updates);
            std::thread::Builder::new()
                .name("gateway".to_owned())
                .spawn(move || {
                    let end = gateway.run(&session, &outbox, &calls, &stop, &mut |update| {
                        updates.add();
                        said(&work, number, News::Update(update));
                    });
                    said(&work, number, News::Ended(end));
                })?;
        }
        let uploads_stop = Interrupt::new();
        let uploads_told = Arc::new(AtomicBool::new(false));
        {
            let (session, work) = (Arc::clone(&session), work.clone());
            let (outbox, stop) = (outbox.clone(), uploads_stop.clone());
            let told = Arc::clone(&uploads_told);
            std::thread::Builder::new()
                .name("uploads".to_owned())
                .spawn(move || {
                    let is_over = upload(&session, &outbox, &stop, &mut || {
                        if !told.swap(true, Ordering::AcqRel) {
                            said(&work, number, News::Uploads);
                        }
                    });
                    if is_over {
                        said(&work, number, News::UploadsOver);
                    }
                })
                // The gateway's thread would go on for a session that nobody has.
                .inspect_err(|_| gateway_stop.stop())?;
        }
        let mut live = Self {
            number,
            session,
            session_stop,
            gateway_stop,
            updates,
            calls,
            looks: None,
            uploads_stop,
            uploads_told,
            pictures: VecDeque::new(),
            picture: None,
            saves: VecDeque::new(),
            saving: None,
            saves_to: None,
            work: work.clone(),
            requests: asks,
            asked: Vec::new(),
            user_id: None,
            knows_me: false,
            lists: Vec::new(),
            new: Vec::new(),
            gone: Vec::new(),
            again: None,
            pause: AGAIN,
            cache,
            outbox,
            pending: Vec::new(),
            shown: None,
            changes: 0,
            logs: 0,
        };
        tell(Event::Channels(live.cache.channels().to_vec()));
        live.refresh_pending(None);
        if !live.pending.is_empty() {
            tell(Event::Pending(live.pending.clone()));
        }
        Ok(live)
    }

    /// The user looks at this channel now.
    pub(super) fn show(&mut self, channel_id: Option<u64>, tell: &impl Fn(Event)) {
        self.shown = channel_id;
        self.cache.show(channel_id);
        // Nobody waits for older messages of another one any more.
        self.asked.retain(|asked| {
            let is_wanted = asked.ask.channel().is_none_or(|of| Some(of) == channel_id);
            is_wanted || !asked.has_failed
        });
        self.tell_shown(tell);
        self.fill();
    }

    /// Older messages of the channel that the user looks at.
    pub(super) fn older(&mut self) {
        let older = self.shown.and_then(|channel_id| {
            let before = self.cache.timeline(channel_id)?.older()?;
            Some(Ask::Older { channel_id, before })
        });
        if let Some(ask) = older {
            self.ask(ask);
        }
    }

    /// What is on its way for the channel ends at a message that it does not have any more.
    fn ask_older_anew(&mut self, channel_id: u64) {
        let is_it = |ask| matches!(ask, Ask::Older { channel_id: of, .. } if of == channel_id);
        let mut waits = false;
        self.asked.retain_mut(|asked| {
            let is_it = is_it(asked.ask) && !asked.is_over;
            waits |= is_it;
            asked.is_over |= is_it;
            // No answer comes any more to what failed.
            !(is_it && asked.has_failed)
        });
        if waits {
            self.older();
        }
    }

    /// What an older message of the channel says that the user looks at.
    pub(super) fn look_up(&mut self, sequence: u64) {
        if let Some(channel_id) = self.shown {
            self.ask(Ask::LookUp {
                channel_id,
                sequence,
                since: self.changes,
            });
        }
    }

    pub(super) fn send(&mut self, mut draft: Draft, tell: &impl Fn(Event)) {
        // The user wrote it before they saw that there are others.
        if draft.logs != self.logs {
            draft.reply_to = 0;
        }
        let content = draft.content.clone();
        let log_id = self.cache.log_id();
        let sent = self.outbox.send(New {
            channel_id: draft.channel_id,
            content,
            reply_to: draft.reply_to,
            log_id,
            files: draft.files.clone(),
        });
        match sent {
            Ok(send_id) => self.taken(send_id, draft, tell),
            Err(outbox::Error::TooLong) => tell(Event::NotTaken(draft, Refusal::TooLong)),
            Err(_) => tell(Event::NotTaken(draft, Refusal::Other)),
        }
    }

    /// The outbox has it, or had it: the server can be faster than this.
    fn taken(&mut self, send_id: SendId, draft: Draft, tell: &impl Fn(Event)) {
        self.pending.push(Pending {
            send_id,
            channel_id: draft.channel_id,
            content: draft.content,
            reply_to: draft.reply_to,
            files: draft.files,
            uploaded: 0,
            state: State::Waiting,
        });
        self.cache.keep_unsent(&self.outbox);
        self.refresh_pending(None);
        tell(Event::Pending(self.pending.clone()));
    }

    pub(super) fn retry(&mut self, send_id: &SendId, tell: &impl Fn(Event)) {
        self.outbox.retry(send_id);
        self.tell_pending(None, tell);
    }

    pub(super) fn discard(&mut self, send_id: &SendId, tell: &impl Fn(Event)) {
        let before = self.pending.len();
        // If the outbox does not have it any more, the server does, and it stays until it is back.
        if self.outbox.remove(send_id).is_some() {
            self.pending.retain(|message| message.send_id != *send_id);
        }
        self.cache.keep_unsent(&self.outbox);
        self.refresh_pending(None);
        if self.pending.len() != before {
            tell(Event::Pending(self.pending.clone()));
        }
    }

    /// Looks at these files on a thread of its own, as they may be on a device that takes its time.
    pub(super) fn attach(
        &self,
        channel_id: u64,
        paths: Private<Vec<PathBuf>>,
        tell: &impl Fn(Event),
    ) {
        let (work, number, theirs) = (self.work.clone(), self.number, paths.clone());
        let look = move || {
            let attached = attach(channel_id, &theirs.0);
            said(&work, number, News::Attached(attached));
        };
        let thread = std::thread::Builder::new().name("attach".to_owned());
        if thread.spawn(look).is_err() {
            tell(attach(channel_id, &paths.0));
        }
    }

    /// On a thread of its own: some systems take their time.
    pub(super) fn look_for_devices(&mut self) {
        if let Some(again) = &mut self.looks {
            *again = true;
            return;
        }
        let (work, number) = (self.work.clone(), self.number);
        let look = move || said(&work, number, News::Connected(Connected::now()));
        let thread = std::thread::Builder::new().name("devices".to_owned());
        self.looks = thread.spawn(look).is_ok().then_some(false);
    }

    /// Saves a file, once those before it are.
    pub(super) fn save(&mut self, file: v1::File, logs: u64, tell: &impl Fn(Event)) {
        // The number may be that of another file by now, and the interface is about to hear of it.
        if logs != self.logs {
            return;
        }
        let is_there = self.saves.iter().any(|other| other.id == file.id);
        if !is_there && !self.is_saving(file.id) {
            self.saves.push_back(file);
            self.save_next(tell);
        }
    }

    pub(super) fn stop_saving(&mut self, file_id: u64) {
        self.saves.retain(|file| file.id != file_id);
        if let Some((_, stop)) = self.saving.as_ref().filter(|(id, _)| *id == file_id) {
            stop.stop();
        }
    }

    /// The file with this number is on its way, and not stopped.
    fn is_saving(&self, file_id: u64) -> bool {
        let saving = self.saving.as_ref();
        saving.is_some_and(|(id, stop)| *id == file_id && !stop.is_stopped())
    }

    fn stop_all_saves(&mut self) {
        self.saves.clear();
        if let Some((_, stop)) = &self.saving {
            stop.stop();
        }
    }

    fn save_next(&mut self, tell: &impl Fn(Event)) {
        while self.saving.is_none()
            && let Some(file) = self.saves.pop_front()
        {
            let file_id = file.id;
            let Some(folder) = self.saves_to.clone().or_else(download::folder) else {
                tell(Event::Saved(file_id, Err(Unsaved::Disk)));
                continue;
            };
            let stop = Interrupt::new();
            let (session, work) = (Arc::clone(&self.session), self.work.clone());
            let (number, interrupt) = (self.number, stop.clone());
            let save = move || {
                // A hundred times is enough, however long the file is.
                let mut told = 0;
                let saved = download(&session, &interrupt, &file, &folder, &mut |bytes| {
                    if bytes - told >= file.bytes / 100 {
                        told = bytes;
                        said(&work, number, News::Saving { file_id, bytes });
                    }
                });
                said(&work, number, News::Saved(file_id, saved.map(Private)));
            };
            let thread = std::thread::Builder::new().name("save".to_owned());
            if thread.spawn(save).is_ok() {
                self.saving = Some((file_id, stop));
            } else {
                tell(Event::Saved(file_id, Err(Unsaved::Failed)));
            }
        }
    }

    /// These are on the screen now. What was asked for before and is not among them is not wanted
    /// any more.
    pub(super) fn want_pictures(&mut self, files: Vec<v1::File>, logs: u64, tell: &impl Fn(Event)) {
        if logs != self.logs {
            return;
        }
        let is_going = |id| {
            let going = self.picture.as_ref();
            going.is_some_and(|it| it.file.id == id && !it.stop.is_stopped())
        };
        let is_kept = files.iter().any(|file| is_going(file.id));
        self.pictures = files.into_iter().filter(|f| !is_going(f.id)).collect();
        if !is_kept && let Some(going) = &self.picture {
            going.stop.stop();
        }
        self.next_picture(tell);
    }

    fn next_picture(&mut self, tell: &impl Fn(Event)) {
        while self.picture.is_none()
            && let Some(file) = self.pictures.pop_front()
        {
            let stop = Interrupt::new();
            let (session, work) = (Arc::clone(&self.session), self.work.clone());
            let (number, interrupt, theirs) = (self.number, stop.clone(), file.clone());
            let look = move || {
                let picture = pictures::picture(&session, &interrupt, &theirs);
                said(&work, number, News::Picture(theirs.id, picture));
            };
            let thread = std::thread::Builder::new().name("picture".to_owned());
            if thread.spawn(look).is_ok() {
                self.picture = Some(GoingPicture {
                    file,
                    stop,
                    had_break: false,
                });
            } else {
                tell(Event::Picture(file.id, Err(NoPicture::NotNow)));
            }
        }
    }

    fn stop_pictures(&mut self) {
        self.pictures.clear();
        if let Some(going) = &self.picture {
            going.stop.stop();
        }
    }

    pub(super) fn manage(&mut self, what: Manage) {
        let is_list = matches!(
            what,
            Manage::Members(_)
                | Manage::Invites
                | Manage::Roles
                | Manage::RoleMembers(_)
                | Manage::Bans
                | Manage::Record(_)
                | Manage::Search { .. }
                | Manage::Around { .. }
        );
        if is_list {
            // Whoever opens a page again and again does not hold up all that comes after.
            if self.lists.contains(&what) {
                return;
            }
            self.lists.push(what.clone());
        }
        let _ = self.requests.send(Request::Manage(what));
    }

    /// `Some` if it is over with the session, and why.
    pub(super) fn hear(&mut self, news: News, tell: &impl Fn(Event)) -> Option<Problem> {
        match news {
            News::Update(update) => {
                self.updates.take();
                self.update(update, tell);
            }
            News::Ended(End::SignedOut)
            | News::Channels(Err(Error::SignedOut))
            | News::Me(Err(Error::SignedOut))
            | News::Managed(_, Err(Error::SignedOut))
            | News::UploadsOver
            | News::Saved(_, Err(SaveError::Asked(Error::SignedOut)))
            | News::Picture(_, Some(Err(NoPicture::SignedOut)))
            | News::Older {
                page: Err(Error::SignedOut),
                ..
            }
            | News::LookedUp {
                page: Err(Error::SignedOut),
                ..
            } => return Some(Problem::SessionOver),
            News::Ended(End::Replaced) => tell(Event::Offline(Offline::Replaced)),
            News::Ended(End::Stopped) => {}
            News::Uploads => {
                // First, so that nothing new after this goes untold.
                self.uploads_told.store(false, Ordering::Release);
                self.tell_pending(None, tell);
            }
            News::Attached(attached) => tell(attached),
            News::Saving { file_id, bytes } => {
                if self.is_saving(file_id) {
                    tell(Event::Saving { file_id, bytes });
                }
            }
            News::Saved(file_id, saved) => {
                let is_wanted = self.is_saving(file_id);
                self.saving = None;
                match saved {
                    // Whoever stopped it knows. It may have been too late to stop it, and the user
                    // may have asked for it again, or for another file that has its number now.
                    _ if !is_wanted => {}
                    Err(SaveError::Stopped) => {}
                    Err(error) => tell(Event::Saved(file_id, Err((&error).into()))),
                    Ok(path) => tell(Event::Saved(file_id, Ok(path))),
                }
                self.save_next(tell);
            }
            News::Picture(file_id, picture) => {
                // If it was stopped, the number may be that of another file by now.
                let going = self.picture.take().filter(|it| !it.stop.is_stopped());
                match (going, picture) {
                    (Some(going), Some(Err(NoPicture::NotNow))) if going.had_break => {
                        self.pictures.push_front(going.file);
                    }
                    (Some(_), Some(picture)) => tell(Event::Picture(file_id, picture)),
                    _ => {}
                }
                self.next_picture(tell);
            }
            News::Call(news) => tell(Event::Call(news)),
            News::Connected(connected) => {
                if self.looks.take() == Some(true) {
                    self.look_for_devices();
                }
                tell(Event::Connected(connected));
            }
            News::Channels(answer) => {
                self.answered(Ask::Channels, answer.is_ok());
                if let Ok(mut answer) = answer {
                    let gone = std::mem::take(&mut self.gone);
                    answer.channels.retain(|c| !gone.contains(&c.id));
                    let mut new = std::mem::take(&mut self.new);
                    new.retain(|id| !answer.channels.iter().any(|c| c.id == *id));
                    self.cache.set_channels(answer.channels);
                    tell(Event::Channels(self.cache.channels().to_vec()));
                    // Once more, and not again and again if the server never tells of it.
                    if !new.is_empty() {
                        self.ask(Ask::Channels);
                    }
                }
            }
            News::Older {
                channel_id,
                before,
                page,
            } => {
                // The gateway tells that the channel is gone, if it is.
                let is_done = page.is_ok() || is_no(&page);
                let ask = Ask::Older { channel_id, before };
                let is_it = |asked: &mut Asked| asked.ask == ask && asked.is_over;
                if self.asked.extract_if(.., is_it).next().is_some() {
                    return None;
                }
                self.answered(ask, is_done);
                let Ok(page) = page else {
                    return None;
                };
                let added = self.cache.add_older(channel_id, before, &page);
                if self.shown != Some(channel_id) {
                    return None;
                }
                match added {
                    // The channel began anew meanwhile.
                    Added::DoesNotFit => self.tell_shown(tell),
                    // The interface still waits for them.
                    Added::AskAgain => self.older(),
                    Added::All => {
                        // Not as they came: some may have been deleted since the server read them.
                        let timeline = self.cache.timeline(channel_id);
                        let messages = timeline
                            .into_iter()
                            .flat_map(|timeline| timeline.messages());
                        let messages = messages.take_while(|message| message.sequence < before);
                        tell(Event::Older {
                            channel_id,
                            messages: messages.cloned().collect(),
                            older: self.older_than(channel_id),
                        });
                        self.fill();
                    }
                }
            }
            News::LookedUp {
                channel_id,
                sequence,
                since,
                page,
            } => {
                let ask = Ask::LookUp {
                    channel_id,
                    sequence,
                    since,
                };
                // The message may have been deleted since the server read it, or be another one now.
                if !self.asked.iter().any(|asked| asked.ask == ask) {
                    return None;
                }
                self.answered(ask, page.is_ok() || is_no(&page));
                if let Ok(page) = page
                    && self.shown == Some(channel_id)
                {
                    let message = page.messages.into_iter().next();
                    tell(Event::LookedUp {
                        channel_id,
                        sequence,
                        message: message.filter(|message| message.sequence == sequence),
                    });
                }
            }
            News::Me(answer) => {
                // This is what the server says to a request that it does not know. One of before
                // there were roles will not learn it.
                let is_unknown = matches!(
                    answer,
                    Err(Error::Refused {
                        code: ErrorCode::NOT_ALLOWED,
                        ..
                    } | Error::NotDuydas(_))
                );
                // One that knew it once has only something in its way.
                let is_final = answer.is_ok() || (is_unknown && !self.knows_me);
                self.answered(Ask::Me, is_final);
                if let Ok(me) = answer {
                    self.knows_me = true;
                    tell(Event::Me(me));
                }
            }
            News::Managed(what, answer) => {
                self.lists.retain(|list| *list != what);
                let answer = answer.map_err(|error| Unmanaged::from(&error));
                let may_be_done = matches!(answer, Ok(_) | Err(Unmanaged::MayBeDone));
                let is_about_channels =
                    matches!(what, Manage::CreateChannel(_) | Manage::Leave { .. });
                // The user may have the role themselves.
                let is_about_me = matches!(
                    what,
                    Manage::ChangeRole { .. }
                        | Manage::RemoveRole(_)
                        | Manage::TakeRole { .. }
                        | Manage::ConfirmAuthenticator(_)
                        | Manage::RemoveAuthenticator { .. }
                        // It is off if the server took one without a code.
                        | Manage::ChangePassword { .. }
                );
                let is_refused = answer == Err(Unmanaged::NotAllowed);
                let is_on_already = matches!(
                    answer,
                    Err(Unmanaged::HasAuthenticator | Unmanaged::CodeNeeded)
                );
                // The live connection tells of the channels too, if there is one.
                let asks_channels = is_refused || (is_about_channels && may_be_done);
                let asks_me = is_refused || is_on_already || (is_about_me && may_be_done);
                if asks_me {
                    self.ask(Ask::Me);
                }
                if asks_channels {
                    self.ask(Ask::Channels);
                }
                if asks_me || asks_channels {
                    // The server is there, so what failed before need not wait.
                    self.ask_again();
                }
                tell(Event::Managed(what, answer));
            }
        }
        None
    }

    /// When something is to be asked for [`again`](Self::ask_again).
    pub(super) fn again_at(&self) -> Option<Instant> {
        self.again
    }

    pub(super) fn ask_again(&mut self) {
        self.again = None;
        for asked in &mut self.asked {
            if asked.has_failed {
                asked.has_failed = false;
                let _ = self.requests.send(Request::Ask(asked.ask));
            }
        }
    }

    /// The app ends, or something else ended the session. What waits is stopped.
    pub(super) fn stop(&self) {
        self.uploads_stop.stop();
        if let Some((_, stop)) = &self.saving {
            stop.stop();
        }
        if let Some(going) = &self.picture {
            going.stop.stop();
        }
        // At once, and not when the server has answered: the microphone is open.
        self.calls.leave();
        self.gateway_stop.stop();
        self.updates.stop();
        self.session_stop.stop();
    }

    /// Takes the session and everything of it from this device.
    pub(super) fn sign_out(mut self) -> Option<Problem> {
        self.stop();
        let left = leave(&self.session);
        // Without the key nobody can read what cannot be deleted. The next session tries again.
        let _ = self.cache.clear();
        left
    }

    fn update(&mut self, update: Update, tell: &impl Fn(Event)) {
        // Or each word of a server about a channel that is not here would be told with all others.
        if let Update::Gone { channel_id } = update
            && self.shown != Some(channel_id)
            && self.cache.timeline(channel_id).is_none()
            && !self.cache.channels().iter().any(|c| c.id == channel_id)
            && !self.asked.iter().any(|asked| asked.ask == Ask::Channels)
        {
            return;
        }
        let older = self.shown.map(|channel_id| self.older_than(channel_id));
        // What is answered can be among what the channel drops as the answer comes.
        let is_answer = match &update {
            Update::Message {
                channel_id,
                message,
                ..
            } => self.is_answer(*channel_id, message.reply_to),
            _ => false,
        };
        self.cache.apply(&update);
        match update {
            // Those that were written may be gone with the old logs, and if not, they come with the
            // new ones.
            Update::NewLog { .. } => {
                self.logs += 1;
                self.forget_look_ups(|_, _| true);
                // The files with these numbers may be others too.
                self.stop_all_saves();
                self.stop_pictures();
                let before = self.pending.clone();
                self.cache.keep_unsent(&self.outbox);
                self.refresh_pending(None);
                // As in the outbox: the number may be that of another message now.
                for message in &mut self.pending {
                    message.reply_to = 0;
                    // What it says of its files is no sign any more of why it was refused.
                    let same = before.iter().find(|old| old.send_id == message.send_id);
                    if let (State::Refused(why), Some(State::Refused(old))) =
                        (&mut message.state, same.map(|old| old.state))
                    {
                        *why = old;
                    }
                }
                if self.pending != before {
                    tell(Event::Pending(self.pending.clone()));
                }
                // First the new messages, so that nobody can choose an old one after the event.
                self.tell_shown(tell);
                tell(Event::NewLogs);
            }
            Update::Online {
                max_content_bytes,
                max_file_bytes,
                user_id,
                max_in_call,
            } => {
                self.user_id = Some(user_id);
                if let Some(going) = &mut self.picture {
                    going.had_break = true;
                }
                let longest = usize::try_from(max_content_bytes).unwrap_or(usize::MAX);
                tell(Event::Online {
                    longest,
                    longest_file: max_file_bytes,
                    user_id,
                    most_in_call: max_in_call,
                });
                // Channels may have got another name meanwhile.
                self.ask(Ask::Channels);
                // And the user may have got roles, or lost them.
                self.ask(Ask::Me);
                self.pause = AGAIN;
                self.ask_again();
            }
            Update::Message {
                channel_id,
                sequence,
                message,
            } => {
                let is_shown = self.shown == Some(channel_id);
                // If it is the user's own, nothing else may say that it was written.
                let written = SendId::try_from(&*message.send_id);
                let written = written.ok().map(|send_id| (send_id, channel_id, sequence));
                let pending = self.changed_pending(written);
                let message = HistoryMessage {
                    sequence,
                    author_id: message.author_id,
                    created_at_ms: message.created_at_ms,
                    content: message.content,
                    send_id: message.send_id,
                    author_name: message.author_name,
                    reply_to: message.reply_to,
                    reactions: Vec::new(),
                    files: message.files,
                };
                let arrived = (self.user_id.is_some_and(|id| id != message.author_id)).then(|| {
                    Event::Arrived {
                        channel_id,
                        is_answer,
                        message: start_of(&message),
                    }
                });
                if is_shown {
                    let is_other = |now: &u64| older != Some(Some(*now));
                    if let Some(before) = self.older_than(channel_id).filter(is_other) {
                        tell(Event::Dropped { channel_id, before });
                        self.ask_older_anew(channel_id);
                    }
                    tell(Event::Message {
                        channel_id,
                        message,
                        pending,
                    });
                } else if let Some(pending) = pending {
                    tell(Event::Pending(pending));
                }
                arrived.into_iter().for_each(tell);
            }
            Update::Deleted {
                channel_id,
                message,
                ..
            } => {
                self.forget_look_ups(|of, sequence| (of, sequence) == (channel_id, message));
                self.tell_pending(None, tell);
                tell(Event::Deleted {
                    channel_id,
                    sequence: message,
                });
                if self.shown == Some(channel_id) {
                    self.fill();
                }
            }
            Update::Reacted {
                channel_id,
                message: sequence,
                ..
            } => {
                self.tell_pending(None, tell);
                if self.shown == Some(channel_id)
                    && let Some(timeline) = self.cache.timeline(channel_id)
                    && let Some(message) = timeline.messages().find(|m| m.sequence == sequence)
                {
                    tell(Event::Reactions {
                        channel_id,
                        sequence,
                        reactions: message.reactions.clone(),
                    });
                }
            }
            Update::Unknown { .. } => self.tell_pending(None, tell),
            Update::InCall {
                channel_id,
                members,
            } => tell(Event::InCall {
                channel_id,
                members,
            }),
            Update::Resync { channel_id, .. } => {
                // It may be a new one, whose name nobody knows here.
                self.gone.retain(|gone| *gone != channel_id);
                if !self.cache.channels().iter().any(|c| c.id == channel_id) {
                    self.new.push(channel_id);
                    self.ask(Ask::Channels);
                }
                self.tell_pending(None, tell);
                tell(Event::Missed(channel_id));
                if self.shown == Some(channel_id) {
                    self.tell_shown(tell);
                    self.fill();
                }
            }
            Update::Sent {
                send_id,
                channel_id,
                sequence,
                ..
            } => self.tell_pending(Some((send_id, channel_id, sequence)), tell),
            Update::NotSent { .. } => self.tell_pending(None, tell),
            Update::Gone { channel_id } => {
                self.new.retain(|new| *new != channel_id);
                if self.asked.iter().any(|asked| asked.ask == Ask::Channels) {
                    self.gone.push(channel_id);
                }
                if self.shown == Some(channel_id) {
                    self.shown = None;
                    self.cache.show(None);
                }
                self.tell_pending(None, tell);
                tell(Event::Left(channel_id));
                tell(Event::Channels(self.cache.channels().to_vec()));
            }
            Update::Offline { reason, .. } => tell(Event::Offline(offline(reason))),
            _ => {}
        }
    }

    /// Whether the message with this number is one of the user's. Of a channel that nobody looks at,
    /// only the last ones are here.
    fn is_answer(&self, channel_id: u64, reply_to: u64) -> bool {
        let timeline = self.cache.timeline(channel_id).filter(|_| reply_to != 0);
        timeline.is_some_and(|timeline| {
            let answered = timeline.messages().rev().find(|m| m.sequence == reply_to);
            answered.is_some_and(|message| self.user_id == Some(message.author_id))
        })
    }

    fn tell_shown(&self, tell: &impl Fn(Event)) {
        let Some(channel_id) = self.shown else {
            return;
        };
        let timeline = self.cache.timeline(channel_id);
        tell(Event::Shown {
            channel_id,
            messages: timeline
                .map(|timeline| timeline.messages().cloned().collect())
                .unwrap_or_default(),
            older: self.older_than(channel_id),
        });
    }

    /// As [`Event::Shown`] tells it.
    fn older_than(&self, channel_id: u64) -> Option<u64> {
        let timeline = self.cache.timeline(channel_id);
        timeline.map_or(Some(u64::MAX), Timeline::older)
    }

    /// What was asked about these messages, by channel and sequence, is not wanted any more, also if
    /// the answer is on its way.
    fn forget_look_ups(&mut self, is_one: impl Fn(u64, u64) -> bool) {
        self.changes += 1;
        self.asked.retain(|asked| match asked.ask {
            Ask::LookUp {
                channel_id,
                sequence,
                ..
            } => !is_one(channel_id, sequence),
            _ => true,
        });
    }

    /// Has older messages come, if there are too few here to fill a window. That is so after a
    /// channel that nobody has looked at yet got a new message or two.
    fn fill(&mut self) {
        let is_short = self
            .shown
            .and_then(|channel_id| self.cache.timeline(channel_id))
            .is_some_and(|timeline| timeline.messages().len() < PAGE as usize);
        if is_short {
            self.older();
        }
    }

    fn ask(&mut self, ask: Ask) {
        // What failed comes again by itself.
        let is_asked = |asked: &Asked| asked.ask == ask && !asked.is_over;
        if !self.asked.iter().any(is_asked) {
            self.asked.push(Asked {
                ask,
                has_failed: false,
                is_over: false,
            });
            let _ = self.requests.send(Request::Ask(ask));
        }
    }

    fn answered(&mut self, ask: Ask, is_done: bool) {
        let is_wanted = ask.channel().is_none_or(|of| self.shown == Some(of));
        if is_done || !is_wanted {
            self.asked.retain(|asked| asked.ask != ask);
            if is_done {
                self.pause = AGAIN;
            }
            return;
        }
        for asked in &mut self.asked {
            asked.has_failed |= asked.ask == ask;
        }
        if self.again.is_none() {
            self.again = Some(Instant::now() + self.pause);
            self.pause = (self.pause * 2).min(LONGEST_AGAIN);
        }
    }

    /// Brings what is still to be shown as the user's own up to date. `written` is a message that
    /// the server has.
    fn refresh_pending(&mut self, written: Option<(SendId, u64, u64)>) {
        let unsent = self.outbox.progress();
        let waiting: HashSet<_> = unsent.iter().map(|(unsent, _)| unsent.send_id).collect();
        let mut pending = std::mem::take(&mut self.pending);
        for message in &mut pending {
            if let Some((send_id, channel_id, sequence)) = written
                && message.send_id == send_id
            {
                message.channel_id = channel_id;
                message.state = State::Written(sequence);
            }
        }
        pending.retain_mut(|message| match message.state {
            State::Written(sequence) => self
                .cache
                .positions()
                .any(|(id, position)| id == message.channel_id && position < sequence),
            // It leaves the outbox once it is written, and the news of that is still to come.
            State::Waiting | State::Refused(_) => {
                message.state = State::Waiting;
                !waiting.contains(&message.send_id)
            }
        });
        let unsent = unsent.into_iter().map(|(unsent, uploaded)| Pending {
            state: unsent.refused.map_or(State::Waiting, |code| {
                State::Refused(Refusal::of(code, &unsent))
            }),
            uploaded,
            send_id: unsent.send_id,
            channel_id: unsent.channel_id,
            content: unsent.content,
            reply_to: unsent.reply_to,
            files: unsent.files,
        });
        pending.extend(unsent);
        self.pending = pending;
    }

    /// All of them, if anything changed.
    fn changed_pending(&mut self, written: Option<(SendId, u64, u64)>) -> Option<Vec<Pending>> {
        let before = self.pending.clone();
        // They are on the disk before they are shown as what will be sent.
        self.cache.keep_unsent(&self.outbox);
        self.refresh_pending(written);
        (self.pending != before).then(|| self.pending.clone())
    }

    fn tell_pending(&mut self, written: Option<(SendId, u64, u64)>, tell: &impl Fn(Event)) {
        if let Some(pending) = self.changed_pending(written) {
            tell(Event::Pending(pending));
        }
    }
}

/// As much of a message as someone is told of it who does not look: many may come at once.
fn start_of(message: &HistoryMessage) -> HistoryMessage {
    const LONGEST: usize = 500;
    let start = |text: &str| text.trim_start().chars().take(LONGEST).collect::<String>();
    let file = message.files.first().map(|file| v1::File {
        name: start(&file.name),
        ..*file
    });
    HistoryMessage {
        content: start(&message.content),
        author_name: start(&message.author_name),
        send_id: message.send_id.clone(),
        files: file.into_iter().collect(),
        reactions: Vec::new(),
        ..*message
    }
}

fn offline(reason: Reason) -> Offline {
    match reason {
        Reason::Unreachable | Reason::Closed(_) => Offline::Unreachable,
        Reason::Untrusted => Offline::NotTrusted,
        Reason::Refused(ErrorCode::CLIENT_TOO_OLD) => Offline::AppTooOld,
        Reason::Refused(ErrorCode::SERVER_TOO_OLD) => Offline::ServerTooOld,
        Reason::Refused(_) => Offline::Refused,
        Reason::NotDuydas => Offline::NotDuydas,
        _ => Offline::Unreachable,
    }
}

/// The session is gone from here when this returns, whether or not the app ends then. The server
/// is told meanwhile, as that may take long. If it cannot be told, the session ends there by
/// itself, and nobody has its tokens any more.
pub(super) fn leave(session: &Arc<Mutex<Session>>) -> Option<Problem> {
    let mut ending = lock(session);
    // What it waited for is stopped, and so would this be.
    ending.use_interrupt(&Interrupt::new());
    let is_left = ending.forget().is_err();
    drop(ending);
    let session = Arc::clone(session);
    let _ = std::thread::Builder::new()
        .name("sign-out".to_owned())
        .spawn(move || lock(&session).tell_server());
    is_left.then_some(Problem::NotForgotten)
}

/// The server does not let the user read this, and will not if it is asked again.
fn is_no(page: &Result<Messages, Error>) -> bool {
    matches!(
        page,
        Err(Error::Refused {
            code: ErrorCode::NOT_ALLOWED,
            ..
        })
    )
}

fn said(work: &Sender<Work>, number: u64, news: News) {
    let _ = work.send(Work::News(number, news));
}

/// How many updates of the gateway wait. Each has to be written to the disk, so a server could send
/// them faster than that, and they would take more and more memory.
struct Updates {
    /// `None` once nobody takes them any more.
    waiting: Mutex<Option<usize>>,
    taken: Condvar,
}

impl Updates {
    fn new() -> Self {
        Self {
            waiting: Mutex::new(Some(0)),
            taken: Condvar::new(),
        }
    }

    /// Waits until there is room for one more.
    fn add(&self) {
        let is_full = |waiting: &mut Option<usize>| waiting.is_some_and(|n| n >= MOST_UPDATES);
        let waiting = self.lock();
        let waiting = self.taken.wait_while(waiting, is_full);
        let mut waiting = waiting.unwrap_or_else(PoisonError::into_inner);
        *waiting = waiting.map(|n| n + 1);
    }

    fn take(&self) {
        let mut waiting = self.lock();
        *waiting = waiting.map(|n| n.saturating_sub(1));
        self.taken.notify_one();
    }

    fn stop(&self) {
        *self.lock() = None;
        self.taken.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, Option<usize>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn lock(session: &Mutex<Session>) -> MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the server for one thing after the other, until nobody wants anything any more.
fn requests(
    session: &Mutex<Session>,
    stop: &Interrupt,
    requests: &Receiver<Request>,
    tell: &impl Fn(News),
) {
    for request in requests {
        let mut session = lock(session);
        // Whoever signs out has stopped this before they took the lock.
        if stop.is_stopped() {
            return;
        }
        let news = match request {
            Request::Ask(Ask::Channels) => News::Channels(session.channels()),
            Request::Ask(Ask::Me) => News::Me(session.me()),
            Request::Ask(Ask::Older { channel_id, before }) => News::Older {
                channel_id,
                before,
                page: session.history(channel_id, Some(before), PAGE),
            },
            Request::Ask(Ask::LookUp {
                channel_id,
                sequence,
                since,
            }) => News::LookedUp {
                channel_id,
                sequence,
                since,
                page: session.history(channel_id, sequence.checked_add(1), 1),
            },
            Request::Manage(what) => {
                let answer = manage(&mut session, &what);
                News::Managed(what.without_secrets(), answer)
            }
        };
        drop(session);
        tell(news);
    }
}

fn manage(session: &mut Session, what: &Manage) -> Result<Managed, Error> {
    match what {
        Manage::CreateChannel(name) => session.create_channel(name).map(|c| Managed::Channel(c.id)),
        Manage::Members(channel_id) => session.members(*channel_id).map(Managed::Members),
        Manage::AddMember { channel_id, name } => session
            .add_member(*channel_id, name)
            .map(|()| Managed::Done),
        Manage::RemoveMember {
            channel_id,
            user_id,
            ..
        }
        | Manage::Leave {
            channel_id,
            user_id,
        } => session
            .remove_member(*channel_id, *user_id)
            .map(|()| Managed::Done),
        Manage::Invites => session.invites().map(Managed::Invites),
        Manage::CreateInvite {
            accounts,
            days,
            channels,
        } => session
            .create_invite(*accounts, *days, channels)
            .map(|(_, code)| Managed::Invite(code)),
        Manage::RemoveInvite(id) => session.remove_invite(*id).map(|()| Managed::Done),
        Manage::Roles => session.roles().map(Managed::Roles),
        Manage::CreateRole { name, permissions } => session
            .create_role(name, *permissions)
            .map(|_| Managed::Done),
        Manage::ChangeRole {
            role_id,
            name,
            permissions,
        } => session
            .change_role(*role_id, name, *permissions)
            .map(|()| Managed::Done),
        Manage::RemoveRole(id) => session.remove_role(*id).map(|()| Managed::Done),
        Manage::RoleMembers(id) => session.role_members(*id).map(Managed::Members),
        Manage::GiveRole { role_id, name } => {
            session.give_role(*role_id, name).map(|()| Managed::Done)
        }
        Manage::TakeRole {
            role_id, user_id, ..
        } => session
            .take_role(*role_id, *user_id)
            .map(|()| Managed::Done),
        Manage::DeleteMessage {
            channel_id,
            sequence,
        } => session
            .delete_message(*channel_id, *sequence)
            .map(|()| Managed::Done),
        Manage::React {
            channel_id,
            sequence,
            emoji,
            add,
        } => session
            .react(*channel_id, *sequence, *emoji, *add)
            .map(|()| Managed::Done),
        Manage::RemoveUser { user_id, .. } => session.remove_user(*user_id).map(|()| Managed::Done),
        Manage::Ban { user_id, .. } => session.ban(*user_id).map(|()| Managed::Done),
        Manage::LetBack { user_id, .. } => session.let_back(*user_id).map(|()| Managed::Done),
        Manage::Bans => session.bans().map(Managed::Bans),
        Manage::Record(before) => session.record(*before, ENTRIES).map(Managed::Record),
        Manage::Search {
            text,
            channel_id,
            before,
            turn: _,
        } => {
            let only = (*channel_id != 0).then_some(*channel_id);
            session
                .search(&text.0, only, before.clone())
                .map(Managed::Found)
        }
        Manage::Around {
            channel_id,
            sequence,
            turn: _,
        } => around(session, *channel_id, *sequence).map(Managed::Around),
        Manage::NewAuthenticator(password) => session
            .new_authenticator(password)
            .map(Managed::Authenticator),
        Manage::ConfirmAuthenticator(code) => session
            .confirm_authenticator(code)
            .map(Managed::RecoveryCodes),
        Manage::RemoveAuthenticator { password, code } => session
            .remove_authenticator(password, code)
            .map(|()| Managed::Done),
        Manage::ChangePassword { old, new, code } => session
            .change_password(old, new, code.as_ref(), device())
            .map(|()| Managed::Done),
    }
}

/// A message and those around it without a gap, the newest first. It is not among them if it is
/// deleted.
fn around(
    session: &mut Session,
    channel_id: u64,
    sequence: u64,
) -> Result<Vec<HistoryMessage>, Error> {
    let mut messages: Vec<HistoryMessage> = Vec::new();
    let mut before = sequence.checked_add(u64::from(NUMBERS) + 1);
    // The server says less at once if messages are long.
    loop {
        let mut page = session.history(channel_id, before, NUMBERS)?;
        before = page.messages.last().map(|oldest| oldest.sequence);
        messages.append(&mut page.messages);
        let older = messages
            .iter()
            .rev()
            .take_while(|it| it.sequence < sequence);
        if !page.more || before.is_none() || older.count() >= AROUND {
            break;
        }
    }
    let newer = messages.iter().take_while(|it| it.sequence > sequence);
    messages.drain(..newer.count().saturating_sub(AROUND));
    let newer_and_it = messages.iter().take_while(|it| it.sequence >= sequence);
    messages.truncate(newer_and_it.count() + AROUND);
    Ok(messages)
}

#[cfg(test)]
mod tests;
