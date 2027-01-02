//! What waits for the network, the disk or the system's store for secrets: the session and all that
//! belongs to it, on a thread of its own. The interface sends [`Command`]s and gets [`Event`]s.

use std::cell::RefCell;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use duydas_client::address::Address;
use duydas_client::attached::{AttachError, Attached};
use duydas_client::cache::{self, OnlyApp};
use duydas_client::calls;
use duydas_client::calls::Talk;
use duydas_client::download::{self, SaveError};
use duydas_client::keychain::Keychain;
use duydas_client::outbox::SendId;
use duydas_client::secret::Secret;
use duydas_client::server::{Error, Server};
use duydas_client::session::{Memory, Session, Vault, VaultError};
use duydas_client::voice::{Config, Connected};
use duydas_client::{ConnectError, Interrupt};
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_net::tls::{ClientConfig, Failure};
use duydas_proto::requests::{
    Bans, Channel, FoundMessages, FoundPlace, HistoryMessage, Invite, Me, Member, Reaction, Record,
    Role,
};
use duydas_proto::v1::{self, CallMember, ErrorCode};
use duydas_toolkit::Image;

use crate::settings::Settings;
use live::{Live, News};
pub(crate) use live::{Offline, Pending, Refusal, State};
pub(crate) use pictures::{NoPicture, is_picture};

mod live;
mod pictures;

/// Set to anything, the app keeps nothing on this device: the session ends with it, and it runs
/// beside others.
const TEMPORARY: &str = "DUYDAS_TEMPORARY";
/// The name of a session with a cache of its own, beside the usual one and beside others. It is for
/// trying and measuring.
const PROFILE: &str = "DUYDAS_PROFILE";

#[derive(Debug)]
pub(crate) enum Command {
    /// Goes on with the session of the last start, if there is one.
    Resume,
    SignIn(Box<SignIn>),
    SignOut,
    /// Tries once more to take what is left of a session out of the system's store.
    Forget,
    /// Keeps these for the next start, if the app keeps anything.
    Keep(Settings),
    /// The user looks at this channel now.
    Show(Option<u64>),
    /// The user has come to the first message of that channel that is here.
    Older,
    /// What the message with this sequence says, which is older than all that is here of that channel.
    LookUp(u64),
    Send(Draft),
    /// Looks at files that the user wants to send in that channel.
    Attach {
        channel_id: u64,
        paths: Private<Vec<PathBuf>>,
    },
    /// Saves a file of a message on this device, after those before it.
    Save {
        file: v1::File,
        /// How often there was [`Event::NewLogs`] before.
        logs: u64,
    },
    /// Does not save the one with this number any more.
    StopSaving(u64),
    /// These pictures are wanted now, the first one first, and no others that were asked for before.
    Pictures {
        files: Vec<v1::File>,
        /// As for [`Self::Save`].
        logs: u64,
    },
    /// Shows a file in the system's file manager.
    ShowInFolder(Private<PathBuf>),
    /// Sends one again that the server did not take.
    Retry(SendId),
    /// Does not send it any more.
    Discard(SendId),
    Manage(Manage),
    /// Goes into the call of this channel, with these devices, or anew if the user is in it. The others
    /// hear them as the last one says.
    JoinCall(u64, Config, Talk),
    /// The same for the call that the user is in, which goes on.
    Talk(Talk),
    /// How loud these voices are played from now on, by their sources. All others are as they come.
    Volumes(Vec<(u32, f32)>),
    LeaveCall,
    /// The others are not to hear the user, or are to again. It holds for later calls too.
    Mute(bool),
    /// Looks which devices for calls are connected.
    LookForDevices,
}

/// Which files someone has, or what they look for, is nobody's business who reads what the app prints for debugging.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Private<T>(pub(crate) T);

impl<T> fmt::Debug for Private<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

/// What is asked of the server once, and not again by itself: some of it would be done twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Manage {
    /// Makes a channel with this name.
    CreateChannel(String),
    /// Who is in this channel.
    Members(u64),
    AddMember {
        channel_id: u64,
        name: String,
    },
    RemoveMember {
        channel_id: u64,
        user_id: u64,
        /// To say what became of it.
        name: String,
    },
    /// Takes the user themselves out of a channel.
    Leave {
        channel_id: u64,
        user_id: u64,
    },
    Invites,
    CreateInvite {
        accounts: u32,
        days: u32,
        channels: Vec<u64>,
    },
    RemoveInvite(u64),
    Roles,
    CreateRole {
        name: String,
        permissions: Permissions,
    },
    ChangeRole {
        role_id: u64,
        name: String,
        permissions: Permissions,
    },
    RemoveRole(u64),
    /// Who has this role.
    RoleMembers(u64),
    GiveRole {
        role_id: u64,
        name: String,
    },
    TakeRole {
        role_id: u64,
        user_id: u64,
        /// To say what became of it.
        name: String,
    },
    DeleteMessage {
        channel_id: u64,
        sequence: u64,
    },
    /// Puts an emoji under a message, or takes it back.
    React {
        channel_id: u64,
        sequence: u64,
        emoji: Emoji,
        add: bool,
    },
    /// Takes someone out of all channels, with their roles and invites.
    RemoveUser {
        user_id: u64,
        name: String,
    },
    Ban {
        user_id: u64,
        name: String,
    },
    LetBack {
        user_id: u64,
        name: String,
    },
    /// Who is banned.
    Bans,
    /// What was done to others, before the one with this number or up to now.
    Record(Option<u64>),
    /// Messages with these words, in this channel or with 0 in all, before that place or up to now.
    Search {
        text: Private<String>,
        channel_id: u64,
        before: Option<FoundPlace>,
        /// The numbers are of other messages if this is another one.
        turn: u64,
    },
    /// A message, and those around it.
    Around {
        channel_id: u64,
        sequence: u64,
        turn: u64,
    },
    /// Asks for a key for the user's authenticator app, with their password.
    NewAuthenticator(Secret),
    /// Turns it on, with a code from the app.
    ConfirmAuthenticator(Secret),
    RemoveAuthenticator {
        password: Secret,
        code: Secret,
    },
    ChangePassword {
        old: Secret,
        new: Secret,
        /// If the user has two-step sign-in.
        code: Option<Secret>,
    },
}

impl Manage {
    /// What it is about, for longer than the request takes.
    pub(crate) fn without_secrets(mut self) -> Self {
        match &mut self {
            Self::NewAuthenticator(secret) | Self::ConfirmAuthenticator(secret) => {
                *secret = Secret::default();
            }
            Self::RemoveAuthenticator { password, code } => {
                *password = Secret::default();
                *code = Secret::default();
            }
            Self::ChangePassword { old, new, code } => {
                *old = Secret::default();
                *new = Secret::default();
                *code = None;
            }
            _ => {}
        }
        self
    }
}

/// What the server answered to [`Manage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Managed {
    Done,
    /// The channel with this number is there now.
    Channel(u64),
    Members(Vec<Member>),
    Invites(Vec<Invite>),
    /// The code of the new invite.
    Invite(Secret),
    Roles(Vec<Role>),
    Bans(Bans),
    Record(Record),
    Found(FoundMessages),
    /// The newest one first.
    Around(Vec<HistoryMessage>),
    /// The key for the app.
    Authenticator(Secret),
    RecoveryCodes(Vec<Secret>),
}

/// Why that did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unmanaged {
    NotAllowed,
    NoSuchUser,
    NameTaken,
    /// The user has made as many as one may.
    TooMany,
    /// Too many requests in a short time.
    TooFast,
    /// The user has two-step sign-in, which this app did not know.
    CodeNeeded,
    CodeWrong,
    /// There were too many wrong codes. Only a recovery code is taken now.
    CodesPaused,
    HasAuthenticator,
    /// There is no connection, so nothing was done.
    Unreachable,
    /// Nobody knows whether it was done.
    MayBeDone,
    Failed,
}

impl From<&Error> for Unmanaged {
    fn from(error: &Error) -> Self {
        match error {
            Error::Connect(_) => Self::Unreachable,
            Error::NoAnswer => Self::MayBeDone,
            Error::Refused { code, .. } => match *code {
                ErrorCode::NOT_ALLOWED => Self::NotAllowed,
                ErrorCode::NO_SUCH_USER => Self::NoSuchUser,
                ErrorCode::NAME_TAKEN => Self::NameTaken,
                ErrorCode::TOO_MANY => Self::TooMany,
                ErrorCode::RATE_LIMITED => Self::TooFast,
                ErrorCode::CODE_NEEDED => Self::CodeNeeded,
                ErrorCode::CODE_WRONG => Self::CodeWrong,
                ErrorCode::CODES_PAUSED => Self::CodesPaused,
                ErrorCode::HAS_AUTHENTICATOR => Self::HasAuthenticator,
                ErrorCode::INTERNAL => Self::MayBeDone,
                _ => Self::Failed,
            },
            // The server took the request, but what came back makes no sense.
            Error::NotDuydas(status) if !(300..500).contains(status) => Self::MayBeDone,
            _ => Self::Failed,
        }
    }
}

/// What the thread with the session does next.
enum Work {
    Do(Command),
    /// Of the [`Live`] with this number.
    News(u64, News),
    /// The app ends.
    End,
}

/// How long the end of the app waits until all that is to be kept is written.
const KEEP_WITHIN: Duration = Duration::from_secs(2);

/// To the thread with the session. It ends when this is gone.
pub(crate) struct Commands {
    work: Sender<Work>,
    /// To a thread of their own, as the one with the session may wait for a server.
    settings: Option<Sender<Settings>>,
    /// Ends once all of them are written.
    written: Receiver<()>,
    /// Ends once everything is done that was asked for before the end.
    done: Receiver<()>,
    /// Ends the wait of the last sign-in.
    sign_in: RefCell<Option<Interrupt>>,
}

impl Commands {
    pub(crate) fn send(&self, command: Command) {
        match command {
            // macOS wants it on the thread of the window, which is this one.
            Command::ShowInFolder(path) => download::show(&path.0),
            // If that does not work, they hold until the app ends.
            Command::Keep(settings) => {
                let _ = self.settings.as_ref().map(|to| to.send(settings));
            }
            command => {
                if let Command::SignIn(wanted) = &command {
                    self.sign_in.replace(Some(wanted.interrupt.clone()));
                }
                let _ = self.work.send(Work::Do(command));
            }
        }
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        let until = Instant::now() + KEEP_WITHIN;
        self.settings = None;
        // After this, another app may have the folder.
        let _ = self.written.recv_timeout(KEEP_WITHIN);
        if let Some(sign_in) = self.sign_in.take() {
            sign_in.stop();
        }
        let _ = self.work.send(Work::End);
        // A message that was just written is on this device only after that.
        let left = until.saturating_duration_since(Instant::now());
        let _ = self.done.recv_timeout(left);
    }
}

#[derive(Debug)]
pub(crate) struct SignIn {
    pub(crate) address: Address,
    pub(crate) name: String,
    pub(crate) password: Secret,
    /// From the user's authenticator app, once the server asked for it.
    pub(crate) code: Option<Secret>,
    /// Makes the account first.
    pub(crate) is_new: bool,
    /// The code of an invite, for a new account.
    pub(crate) invite: Option<Secret>,
    /// Ends the wait for the server.
    pub(crate) interrupt: Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// Another app of the same user runs. This one does nothing.
    RunsAlready,
    SignedIn(Account),
    /// Nobody is signed in, and why, if someone was or wanted to be.
    SignedOut(Option<Problem>),
    /// The server is there. It takes messages of so many bytes.
    Online {
        longest: usize,
        /// And files of so many, or none at all if it is 0.
        longest_file: u64,
        /// The user's number.
        user_id: u64,
        /// So many can be in a call, or 0 if the server has none. Nobody is in one until
        /// [`InCall`](Self::InCall) says so.
        most_in_call: u32,
    },
    Offline(Offline),
    /// The channels the user is in.
    Channels(Vec<Channel>),
    /// All there is of the channel that the user looks at, the oldest first.
    Shown {
        channel_id: u64,
        messages: Vec<HistoryMessage>,
        /// The server may have more, with smaller numbers than this. From there on nothing is
        /// missing.
        older: Option<u64>,
    },
    /// Someone wrote in that channel.
    Message {
        channel_id: u64,
        message: HistoryMessage,
        /// As [`Pending`](Self::Pending), if that changed with it.
        pending: Option<Vec<Pending>>,
    },
    /// Someone else wrote, in any channel. Of what they wrote, this has only the beginning. If the user looks at that one, there was a
    /// [`Message`](Self::Message) before.
    Arrived {
        channel_id: u64,
        message: HistoryMessage,
        /// It answers one of the user's.
        is_answer: bool,
    },
    /// The user is not in this channel any more. The others come next.
    Left(u64),
    /// A message is not there any more, in whichever channel.
    Deleted {
        channel_id: u64,
        sequence: u64,
    },
    /// All that is under a message of that channel by now.
    Reactions {
        channel_id: u64,
        sequence: u64,
        reactions: Vec<Reaction>,
    },
    /// The messages of that channel before this one are not here any more, as very many came since.
    /// They are older ones now, which the server still has. The [`Message`](Self::Message) that made it
    /// so comes next.
    Dropped {
        channel_id: u64,
        before: u64,
    },
    /// What comes before the first message of that channel, the oldest first.
    Older {
        channel_id: u64,
        messages: Vec<HistoryMessage>,
        /// As in [`Shown`](Self::Shown).
        older: Option<u64>,
    },
    /// What an older message of that channel says, or `None` if it is deleted.
    LookedUp {
        channel_id: u64,
        sequence: u64,
        message: Option<HistoryMessage>,
    },
    /// The server's logs are others, and so are the messages with the numbers from before. Those of
    /// the channel that is shown came right before this.
    NewLogs,
    /// Not all is known that happened in this channel, so messages may be deleted without
    /// [`Deleted`](Self::Deleted).
    Missed(u64),
    /// What the user wrote in all channels and the server has not yet, in its order.
    Pending(Vec<Pending>),
    /// The message could not even be kept to be sent, and why.
    NotTaken(Draft, Refusal),
    /// The files that were to be sent there, without those that cannot be, whose names are here.
    Attached {
        channel_id: u64,
        files: Vec<Attached>,
        not: Vec<(Private<String>, Unattachable)>,
    },
    /// So many bytes of the file with this number are saved.
    Saving {
        file_id: u64,
        bytes: u64,
    },
    /// The file with this number is saved here, or it is not. Nothing is said of one that was
    /// stopped.
    Saved(u64, Result<Private<PathBuf>, Unsaved>),
    /// The picture in the file with this number.
    Picture(u64, Result<Arc<Image>, NoPicture>),
    /// Who the user is, and what they may do.
    Me(Me),
    /// The answer to that.
    Managed(Manage, Result<Managed, Unmanaged>),
    /// These are in the call of this channel now.
    InCall {
        channel_id: u64,
        members: Vec<CallMember>,
    },
    /// What the user's own place in a call has new.
    Call(calls::News),
    /// The devices for calls that are connected.
    Connected(Connected),
}

/// What the user wrote, and where.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) channel_id: u64,
    pub(crate) content: String,
    /// The sequence of the message that it answers, or 0.
    pub(crate) reply_to: u64,
    /// How often there was [`Event::NewLogs`] before that was chosen.
    pub(crate) logs: u64,
    pub(crate) files: Vec<Attached>,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("channel_id", &self.channel_id)
            .field("bytes", &self.content.len())
            .field("files", &self.files.len())
            .finish()
    }
}

/// Why a file cannot be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unattachable {
    /// It is a folder, or something else.
    NotAFile,
    Unreadable,
}

impl From<&AttachError> for Unattachable {
    fn from(error: &AttachError) -> Self {
        match error {
            AttachError::NotAFile => Self::NotAFile,
            _ => Self::Unreadable,
        }
    }
}

/// Why a file is not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unsaved {
    /// The message is deleted, or the user is not in its channel any more.
    Gone,
    /// There is no room, or the folder may not be written to.
    Disk,
    Unreachable,
    Failed,
}

impl From<&SaveError> for Unsaved {
    fn from(error: &SaveError) -> Self {
        match error {
            SaveError::Disk(_) => Self::Disk,
            SaveError::Asked(Error::Connect(_) | Error::NoAnswer) => Self::Unreachable,
            SaveError::Asked(Error::Refused {
                code: ErrorCode::NOT_ALLOWED,
                ..
            }) => Self::Gone,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) name: String,
    pub(crate) server: String,
    /// It is where [`Keeping`] says. If not, the next start does not go on with it.
    pub(crate) is_kept: bool,
}

/// Why it did not work, as far as the user can do something about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    /// The name or the password is wrong.
    Unauthorized,
    NameTaken,
    /// The password is right, but the account is banned.
    Banned,
    /// The password is right, and the account needs a code as well.
    CodeNeeded,
    CodeWrong,
    /// There were too many wrong codes. Only a recovery code is taken now.
    CodesPaused,
    /// The server does not let people sign up without an invite.
    SignUpClosed,
    /// The invite does not hold, or not any more.
    InviteNotValid,
    /// Too many attempts. The seconds to wait, if the server said so.
    TooMany(Option<u64>),
    AppTooOld,
    ServerTooOld,
    /// The server failed, or gave an answer that makes no sense here.
    ServerFailed,
    /// Something else is at this address.
    NotDuydas,
    /// There is no connection, so nothing was sent.
    Unreachable,
    /// The server could not show that it is the one with this name. Nothing was sent.
    NotTrusted,
    /// The connection broke before the server answered.
    NoAnswer,
    /// Nobody knows whether the server made the account.
    MayHaveAccount,
    /// The server ended the session.
    SessionOver,
    /// The session of the last start could not be read. It may be there still.
    StoreClosed,
    /// The user signed out, but the session may still be in the system's store.
    NotForgotten,
    /// This system does not do what the app needs.
    System,
}

impl From<&Error> for Problem {
    fn from(error: &Error) -> Self {
        match error {
            Error::Connect(ConnectError::Tls(
                Failure::Untrusted
                | Failure::WrongName
                | Failure::Expired
                | Failure::NotYetValid
                | Failure::Revoked
                | Failure::Unfit,
            )) => Self::NotTrusted,
            Error::Connect(ConnectError::Crypto(_)) | Error::Random(_) => Self::System,
            Error::Connect(_) => Self::Unreachable,
            Error::NoAnswer => Self::NoAnswer,
            Error::NotDuydas(_) => Self::NotDuydas,
            Error::Refused { code, retry_after } => match *code {
                ErrorCode::UNAUTHORIZED => Self::Unauthorized,
                ErrorCode::NAME_TAKEN => Self::NameTaken,
                ErrorCode::BANNED => Self::Banned,
                ErrorCode::CODE_NEEDED => Self::CodeNeeded,
                ErrorCode::CODE_WRONG => Self::CodeWrong,
                ErrorCode::CODES_PAUSED => Self::CodesPaused,
                ErrorCode::NOT_ALLOWED => Self::SignUpClosed,
                ErrorCode::INVITE_NOT_VALID => Self::InviteNotValid,
                ErrorCode::RATE_LIMITED => {
                    // A part of a second is one more to wait.
                    let seconds =
                        |wait: Duration| wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
                    Self::TooMany(retry_after.map(seconds))
                }
                ErrorCode::CLIENT_TOO_OLD => Self::AppTooOld,
                ErrorCode::SERVER_TOO_OLD => Self::ServerTooOld,
                _ => Self::ServerFailed,
            },
            _ => Self::ServerFailed,
        }
    }
}

/// Where the session is kept between two starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Keeping {
    InTheSystem,
    /// There too, under this name.
    Profile(String),
    /// Nowhere.
    Nothing,
}

/// The name of a profile is part of a folder's name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoProfile;

impl fmt::Display for NoProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{PROFILE} is not 1 to 32 of a-z, 0-9 and -, or Windows has a device of that name"
        )
    }
}

impl Keeping {
    /// A name that cannot be one is an error, as the usual session is the last thing that whoever
    /// gave it wants to open.
    pub(crate) fn from_env() -> Result<Self, NoProfile> {
        if std::env::var_os(TEMPORARY).is_some() {
            return Ok(Self::Nothing);
        }
        std::env::var_os(PROFILE).map_or(Ok(Self::InTheSystem), |name| {
            Self::profile(&name.into_string().map_err(|_| NoProfile)?)
        })
    }

    fn profile(name: &str) -> Result<Self, NoProfile> {
        let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        // Windows makes no folders with these names. Without one there would be no cache.
        let is_device = matches!(name, "con" | "prn" | "aux" | "nul")
            || matches!(
                name.as_bytes(),
                [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
            );
        if name.is_empty() || name.len() > 32 || !name.chars().all(fits) || is_device {
            return Err(NoProfile);
        }
        Ok(Self::Profile(name.to_owned()))
    }

    /// Where the app keeps what it keeps.
    pub(crate) fn folder(&self) -> Option<PathBuf> {
        match self {
            Self::InTheSystem => cache::folder(),
            Self::Profile(name) => Some(cache::folder()?.join("profiles").join(name)),
            Self::Nothing => None,
        }
    }

    fn vault(&self) -> Box<dyn Vault> {
        match self {
            Self::InTheSystem => Box::<Keychain>::default(),
            Self::Profile(name) => Box::new(Keychain::of_profile(name)),
            Self::Nothing => Box::<Memory>::default(),
        }
    }
}

/// Starts the thread.
pub(crate) fn start(
    keeping: Keeping,
    tell: impl Fn(Event) + Send + 'static,
) -> io::Result<Commands> {
    start_in(keeping.folder(), keeping, tell)
}

fn start_in(
    folder: Option<PathBuf>,
    keeping: Keeping,
    tell: impl Fn(Event) + Send + 'static,
) -> io::Result<Commands> {
    let (sender, work) = mpsc::channel();
    let own = sender.clone();
    let (settings, to_keep) = mpsc::channel::<Settings>();
    let (writing, written) = mpsc::channel();
    let (doing, done) = mpsc::channel();
    let keep = move |folder: PathBuf| {
        while let Ok(settings) = to_keep.recv() {
            let _ = settings.write(&folder);
        }
        drop(writing);
    };
    std::thread::Builder::new()
        .name("session".to_owned())
        .spawn(move || {
            run(
                folder.as_deref(),
                keeping,
                keep,
                (&own, &work),
                doing,
                &tell,
            )
        })?;
    Ok(Commands {
        work: sender,
        settings: Some(settings),
        written,
        done,
        sign_in: RefCell::default(),
    })
}

fn run(
    folder: Option<&Path>,
    keeping: Keeping,
    keep: impl FnOnce(PathBuf) + Send + 'static,
    (own, work): (&Sender<Work>, &Receiver<Work>),
    doing: Sender<()>,
    tell: &impl Fn(Event),
) {
    let only = match folder.map(OnlyApp::new) {
        Some(Err(cache::Error::InUse)) => return tell(Event::RunsAlready),
        Some(Ok(only)) => Some(only),
        // A folder that cannot be written to does not keep anybody from signing in.
        Some(Err(_)) | None => None,
    };
    match folder.map(Path::to_owned) {
        Some(folder) => {
            let _ = std::thread::Builder::new()
                .name("settings".to_owned())
                .spawn(move || keep(folder));
        }
        // Or the app's end would wait for it.
        None => drop(keep),
    }
    let mut worker = Worker {
        folder,
        keeping,
        own,
        tell,
        number: 0,
        live: None,
    };
    loop {
        let again = worker.live.as_ref().and_then(Live::again_at);
        let next = match again {
            Some(at) => work.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => work.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(Work::Do(command)) => worker.run(command),
            Ok(Work::News(number, news)) => worker.hear(number, news),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(live) = &mut worker.live {
                    live.ask_again();
                }
            }
            Ok(Work::End) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some(live) = worker.live {
        live.stop();
    }
    // Whoever waits for the end may begin anew in the same folder.
    drop(only);
    drop(doing);
}

struct Worker<'a, T> {
    folder: Option<&'a Path>,
    keeping: Keeping,
    /// To this thread itself.
    own: &'a Sender<Work>,
    tell: &'a T,
    /// Of the last [`Live`].
    number: u64,
    live: Option<Live>,
}

impl<T: Fn(Event)> Worker<'_, T> {
    fn run(&mut self, command: Command) {
        let tell = self.tell;
        match command {
            Command::Resume => match resume(&self.keeping) {
                Ok(Some(session)) => self.begin(session),
                Ok(None) => tell(Event::SignedOut(None)),
                Err(problem) => tell(Event::SignedOut(Some(problem))),
            },
            Command::SignIn(wanted) => match sign_in(&self.keeping, *wanted) {
                Ok(session) => self.begin(session),
                Err(problem) => tell(Event::SignedOut(problem)),
            },
            Command::SignOut => {
                let problem = self.live.take().and_then(Live::sign_out);
                tell(Event::SignedOut(problem));
            }
            Command::Forget => {
                let is_left = self.keeping.vault().clear().is_err();
                tell(Event::SignedOut(is_left.then_some(Problem::NotForgotten)));
            }
            Command::Show(channel_id) => self.with(|live| live.show(channel_id, tell)),
            Command::Older => self.with(Live::older),
            Command::LookUp(sequence) => self.with(|live| live.look_up(sequence)),
            Command::Send(draft) => self.with(|live| live.send(draft, tell)),
            Command::Attach { channel_id, paths } => {
                self.with(|live| live.attach(channel_id, paths, tell))
            }
            Command::Save { file, logs } => self.with(|live| live.save(file, logs, tell)),
            Command::StopSaving(file_id) => self.with(|live| live.stop_saving(file_id)),
            Command::Pictures { files, logs } => {
                self.with(|live| live.want_pictures(files, logs, tell))
            }
            // `Commands` did that.
            Command::ShowInFolder(_) | Command::Keep(_) => {}
            Command::Retry(send_id) => self.with(|live| live.retry(&send_id, tell)),
            Command::Discard(send_id) => self.with(|live| live.discard(&send_id, tell)),
            Command::Manage(manage) => self.with(|live| live.manage(manage)),
            // First how they are heard, so that the microphone is never open for longer.
            Command::JoinCall(channel_id, devices, talk) => self.with(|live| {
                live.calls.set_talk(talk);
                live.calls.join(channel_id, devices);
            }),
            Command::Talk(talk) => self.with(|live| live.calls.set_talk(talk)),
            Command::Volumes(volumes) => {
                self.with(|live| live.calls.set_source_volumes(volumes));
            }
            Command::LeaveCall => self.with(|live| live.calls.leave()),
            Command::Mute(is_muted) => self.with(|live| live.calls.set_muted(is_muted)),
            Command::LookForDevices => self.with(Live::look_for_devices),
        }
    }

    /// Without a session, the interface has not heard of its end yet.
    fn with(&mut self, act: impl FnOnce(&mut Live)) {
        if let Some(live) = &mut self.live {
            act(live);
        }
    }

    fn hear(&mut self, number: u64, news: News) {
        let live = self.live.as_mut().filter(|live| live.number == number);
        if let Some(problem) = live.and_then(|live| live.hear(news, self.tell)) {
            let left = self.live.take().and_then(Live::sign_out);
            (self.tell)(Event::SignedOut(left.or(Some(problem))));
        }
    }

    fn begin(&mut self, session: Session) {
        (self.tell)(signed_in(&session));
        self.number += 1;
        match Live::start(self.number, session, self.folder, self.own, self.tell) {
            Ok(live) => self.live = Some(live),
            Err(_) => (self.tell)(Event::SignedOut(Some(Problem::System))),
        }
    }
}

fn signed_in(session: &Session) -> Event {
    let address = session.address();
    Event::SignedIn(Account {
        name: session.user().to_owned(),
        server: address.to_string(),
        is_kept: session.is_kept(),
    })
}

fn attach(channel_id: u64, paths: &[PathBuf]) -> Event {
    let (mut files, mut not) = (Vec::new(), Vec::new());
    for path in paths {
        match Attached::new(path) {
            Ok(file) => files.push(file),
            Err(error) => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let name = Private(name.to_string_lossy().into_owned());
                not.push((name, (&error).into()));
            }
        }
    }
    Event::Attached {
        channel_id,
        files,
        not,
    }
}

fn trust() -> Result<Arc<ClientConfig>, Problem> {
    let system = ClientConfig::system().map_err(|_| Problem::System)?;
    Ok(Arc::new(system))
}

fn resume(keeping: &Keeping) -> Result<Option<Session>, Problem> {
    match Session::resume(keeping.vault(), trust()?, Interrupt::new()) {
        Ok(session) => Ok(session),
        Err(VaultError::Missing) => Ok(None),
        Err(_) => Err(Problem::StoreClosed),
    }
}

/// If there is no problem, the user did not want to wait any longer.
fn sign_in(keeping: &Keeping, wanted: SignIn) -> Result<Session, Option<Problem>> {
    let SignIn {
        address,
        name,
        password,
        code,
        is_new,
        invite,
        interrupt,
    } = wanted;
    let server = Server::new(address, trust()?, interrupt.clone());
    let vault = keeping.vault();
    let asked = if is_new {
        Session::sign_up(server, vault, &name, &password, invite.as_ref(), device())
    } else {
        Session::sign_in(server, vault, &name, &password, code.as_ref(), device())
    };
    match asked {
        Ok(mut session) => {
            // What ends this wait must not end what the session asks later, such as to sign out.
            session.use_interrupt(&Interrupt::new());
            if interrupt.is_stopped() {
                let left = live::leave(&Arc::new(Mutex::new(session)));
                Err(left.or(is_new.then_some(Problem::MayHaveAccount)))
            } else {
                Ok(session)
            }
        }
        Err(
            Error::NoAnswer
            | Error::Refused {
                code: ErrorCode::INTERNAL,
                ..
            },
        ) if is_new => Err(Some(Problem::MayHaveAccount)),
        Err(_) if interrupt.is_stopped() => Err(None),
        Err(error) => Err(Some(Problem::from(&error))),
    }
}

/// What the user will know the session by. The computer's own name could tell more than they want
/// the server to know.
fn device() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use duydas_i18n::UiLocale;
    use duydas_proto::requests::Tokens;
    use duydas_proto::v1;

    use duydas_toolkit::editor::Action;

    use super::*;
    use crate::app::conversation::{Conversation, Message, Row, Written};
    use crate::chat::Chat;

    const PATIENCE: Duration = Duration::from_secs(30);

    /// The thread with the session waits for a server that does not answer, and the app closes.
    #[test]
    fn without_a_folder_the_end_waits_for_nothing() {
        let commands = start_in(None, Keeping::Nothing, |_| {}).expect("started");
        commands.send(Command::Resume);
        let start = Instant::now();
        drop(commands);
        assert!(start.elapsed() < KEEP_WITHIN);
    }

    #[test]
    fn settings_are_kept_whatever_else_goes_on() {
        let folder = std::env::temp_dir().join(format!("duydas-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let (address, asked) = server(None);
        let start = || start_in(Some(folder.clone()), Keeping::Nothing, |_| {}).expect("started");
        let commands = start();
        commands.send(ask(address, false).0);
        asked.recv_timeout(PATIENCE).expect("asked");
        let [first, last] = [UiLocale::JaJp, UiLocale::TrTr].map(|language| Settings {
            language: Some(language),
            notices: crate::settings::Notices::Count,
            ..Settings::default()
        });
        commands.send(Command::Keep(first.clone()));
        commands.send(Command::Keep(last.clone()));
        // Another app that has the same folder does not write to it.
        let other = start();
        other.send(Command::Keep(first));
        drop(other);
        drop(commands);
        assert_eq!(Settings::read(Some(&folder)), last);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn what_was_written_just_before_the_end_is_kept() {
        let chat = Chat::new(&[(3, "genel", 1)]);
        let mut ada = Person::sign_in(&chat, None);
        ada.until_rows(&["bora: genel 1"]);
        chat.shut(true);
        for n in 0..50 {
            ada.write(&n.to_string());
        }
        drop(ada.commands);
        // Each is told once it is kept.
        let told = ada.events.try_iter();
        let kept = told.filter_map(|event| match event {
            Event::Pending(pending) => pending.last().map(|last| last.content.clone()),
            _ => None,
        });
        assert_eq!(kept.last().as_deref(), Some("49"));
    }

    #[test]
    fn the_end_does_not_wait_for_a_sign_in() {
        let (address, asked) = server(None);
        let commands = start_in(None, Keeping::Nothing, |_| {}).expect("started");
        commands.send(ask(address, false).0);
        asked.recv_timeout(PATIENCE).expect("asked");
        let start = Instant::now();
        drop(commands);
        assert!(start.elapsed() < KEEP_WITHIN);
    }

    #[test]
    fn what_the_server_refuses_is_told_as_it_is() {
        for (code, problem) in [
            (ErrorCode::UNAUTHORIZED, Problem::Unauthorized),
            (ErrorCode::NAME_TAKEN, Problem::NameTaken),
            (ErrorCode::BANNED, Problem::Banned),
            (ErrorCode::CODE_NEEDED, Problem::CodeNeeded),
            (ErrorCode::CODE_WRONG, Problem::CodeWrong),
            (ErrorCode::CODES_PAUSED, Problem::CodesPaused),
            (ErrorCode::NOT_ALLOWED, Problem::SignUpClosed),
            (ErrorCode::INVITE_NOT_VALID, Problem::InviteNotValid),
            (ErrorCode::RATE_LIMITED, Problem::TooMany(Some(2))),
            (ErrorCode::CLIENT_TOO_OLD, Problem::AppTooOld),
            (ErrorCode::SERVER_TOO_OLD, Problem::ServerTooOld),
            (ErrorCode::INTERNAL, Problem::ServerFailed),
        ] {
            let retry_after = Some(Duration::from_millis(1500));
            let refused = Error::Refused { code, retry_after };
            assert_eq!(Problem::from(&refused), problem);
        }
    }

    #[test]
    fn a_profile_has_a_name_that_is_safe_in_a_path() {
        let long = "a".repeat(32);
        for name in ["test-1", "a", "com10", "null", &long] {
            let profile = Keeping::profile(name).expect("a name");
            assert_eq!(profile, Keeping::Profile(name.to_owned()));
            let folder = profile.folder().expect("a folder");
            assert_ne!(Some(&*folder), cache::folder().as_deref());
            assert!(folder.ends_with(name));
        }
        for name in [
            "",
            "..",
            "a/b",
            "a\\b",
            "A",
            "ğ",
            "a b",
            "nul",
            "com1",
            "lpt9",
            &(long.clone() + "a"),
        ] {
            assert_eq!(Keeping::profile(name), Err(NoProfile), "{name}");
        }
    }

    /// The thread, and what it tells.
    fn backend() -> (Commands, Receiver<Event>) {
        let (tell, events) = mpsc::channel();
        let commands = start(Keeping::Nothing, move |event| {
            let _ = tell.send(event);
        });
        (commands.expect("a thread"), events)
    }

    /// Takes what comes until nobody is signed in any more, and says why.
    fn until_out(events: &Receiver<Event>, patience: Duration) -> Option<Problem> {
        loop {
            match events.recv_timeout(patience) {
                Ok(Event::SignedOut(problem)) => return problem,
                Ok(_) => {}
                Err(error) => panic!("{error}"),
            }
        }
    }

    /// A server that gives this answer to each request, or none, and closes the connection.
    /// Gives its address, and a word for each request that came.
    fn server(answer: Option<Vec<u8>>) -> (Address, Receiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let (came, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for mut stream in listener.incoming().map_while(Result::ok) {
                let mut some = [0; 4096];
                if stream.read(&mut some).unwrap_or(0) == 0 {
                    continue;
                }
                let _ = came.send(());
                match &answer {
                    Some(answer) => drop(stream.write_all(answer)),
                    None => open.push(stream),
                }
            }
        });
        (address.parse().expect("an address"), asked)
    }

    fn answer(status: u16, body: &impl duydas_proto::Message) -> Option<Vec<u8>> {
        let body = body.encode();
        let head = format!(
            "HTTP/1.1 {status} x\r\nContent-Type: application/x-protobuf\r\n\
             Connection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        Some([head.as_bytes(), &body].concat())
    }

    fn sign_in(address: Address) -> (Command, Interrupt) {
        ask(address, false)
    }

    fn ask(address: Address, is_new: bool) -> (Command, Interrupt) {
        let interrupt = Interrupt::new();
        let wanted = SignIn {
            address,
            name: "ada".to_owned(),
            password: Secret::new("correct horse battery".to_owned()),
            code: None,
            is_new,
            invite: None,
            interrupt: interrupt.clone(),
        };
        (Command::SignIn(Box::new(wanted)), interrupt)
    }

    #[test]
    fn someone_signs_in_and_out() {
        let tokens = Tokens {
            access_token: "duydas_a_1".to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 900_000,
        };
        let (address, asked) = server(answer(200, &tokens));
        let (commands, events) = backend();
        commands.send(Command::Resume);
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        commands.send(sign_in(address.clone()).0);
        let account = Account {
            name: "ada".to_owned(),
            server: address.to_string(),
            is_kept: true,
        };
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedIn(account)));
        asked.recv_timeout(PATIENCE).expect("asked for a session");
        // The server's odd answer does not keep anybody signed in.
        commands.send(Command::SignOut);
        assert_eq!(until_out(&events, PATIENCE), None);
    }

    #[test]
    fn a_code_goes_to_the_server_with_the_password() {
        let chat = Chat::new(&[]);
        chat.needs_code();
        let (commands, events) = backend();
        for (code, problem) in [
            (None, Some(Problem::CodeNeeded)),
            (Some("000000"), Some(Problem::CodeWrong)),
            (Some(crate::chat::CODE), None),
        ] {
            let (mut command, _) = sign_in(chat.address.parse().expect("an address"));
            if let Command::SignIn(wanted) = &mut command {
                wanted.code = code.map(|code| Secret::new(code.to_owned()));
            }
            commands.send(command);
            let told = events.recv_timeout(PATIENCE).expect("an answer");
            match problem {
                Some(problem) => assert_eq!(told, Event::SignedOut(Some(problem))),
                None => assert!(matches!(told, Event::SignedIn(_)), "{told:?}"),
            }
        }
    }

    #[test]
    fn why_nobody_is_signed_in_is_told() {
        let refusal = |code, retry_after_ms| v1::Error {
            code,
            retry_after_ms,
            ..v1::Error::default()
        };
        let closed = TcpListener::bind("127.0.0.1:0").expect("a port");
        let nobody = format!("http://{}", closed.local_addr().expect("its address"));
        drop(closed);
        let unauthorized = answer(401, &refusal(ErrorCode::UNAUTHORIZED, None));
        let too_many = answer(429, &refusal(ErrorCode::RATE_LIMITED, Some(1500)));
        let page = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nhi";
        let (commands, events) = backend();
        for (address, problem) in [
            (nobody.parse().expect("an address"), Problem::Unreachable),
            (server(unauthorized).0, Problem::Unauthorized),
            (server(too_many).0, Problem::TooMany(Some(2))),
            (server(Some(page.to_vec())).0, Problem::NotDuydas),
        ] {
            commands.send(sign_in(address).0);
            let told = events.recv_timeout(PATIENCE);
            assert_eq!(told, Ok(Event::SignedOut(Some(problem))));
        }
    }

    #[test]
    fn a_wait_that_the_user_ends_is_no_problem_but_may_leave_an_account() {
        for (is_new, problem) in [(false, None), (true, Some(Problem::MayHaveAccount))] {
            let (address, asked) = server(None);
            let (commands, events) = backend();
            let (command, interrupt) = ask(address, is_new);
            commands.send(command);
            asked.recv_timeout(PATIENCE).expect("asked");
            interrupt.stop();
            let told = events.recv_timeout(PATIENCE);
            assert_eq!(told, Ok(Event::SignedOut(problem)));
        }
    }

    #[test]
    fn nobody_says_that_there_is_no_account_if_there_may_be_one() {
        let failed = v1::Error {
            code: ErrorCode::INTERNAL,
            ..v1::Error::default()
        };
        for answer in [answer(500, &failed), Some(Vec::new())] {
            for (is_new, problem) in [(true, Problem::MayHaveAccount), (false, Problem::NoAnswer)] {
                let problem = match (&answer, is_new) {
                    (Some(answer), false) if !answer.is_empty() => Problem::ServerFailed,
                    _ => problem,
                };
                let (commands, events) = backend();
                let command = ask(server(answer.clone()).0, is_new).0;
                commands.send(command);
                let told = events.recv_timeout(PATIENCE);
                assert_eq!(told, Ok(Event::SignedOut(Some(problem))));
            }
        }
    }

    #[test]
    fn signing_out_does_not_wait_for_the_server() {
        let tokens = Tokens {
            access_token: "duydas_a_1".to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 900_000,
        };
        let session = answer(200, &tokens).expect("an answer");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let (came, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for (n, stream) in listener.incoming().map_while(Result::ok).enumerate() {
                let mut stream = stream;
                let mut some = [0; 4096];
                let read = stream.read(&mut some).unwrap_or(0);
                let _ = came.send(some[..read].starts_with(b"DELETE"));
                if n == 0 {
                    let _ = stream.write_all(&session);
                } else {
                    open.push(stream);
                }
            }
        });
        let (commands, events) = backend();
        let (command, interrupt) = sign_in(address.parse().expect("an address"));
        commands.send(command);
        let told = events.recv_timeout(PATIENCE);
        assert!(matches!(told, Ok(Event::SignedIn(_))), "{told:?}");
        // Too late to end the wait, which must not keep the server from being told.
        interrupt.stop();
        commands.send(Command::SignOut);
        // Well before the client gives up on a server, which it does after 30 seconds.
        assert_eq!(until_out(&events, Duration::from_secs(10)), None);
        while !asked.recv_timeout(PATIENCE).expect("told that it is over") {}
    }

    #[test]
    fn a_second_app_does_nothing_and_the_first_keeps_others_out() {
        let name = format!("duydas-app-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let begin = || {
            let (tell, events) = mpsc::channel();
            let commands = start_in(Some(folder.clone()), Keeping::Nothing, move |event| {
                let _ = tell.send(event);
            });
            let commands = commands.expect("a thread");
            // The thread may be over already.
            commands.send(Command::Resume);
            (commands, events)
        };
        let (first, events) = begin();
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        let (_second, others) = begin();
        assert_eq!(others.recv_timeout(PATIENCE), Ok(Event::RunsAlready));
        assert!(others.recv_timeout(PATIENCE).is_err(), "its thread is over");
        drop(first);
        assert!(events.recv_timeout(PATIENCE).is_err(), "its thread is over");
        let (_third, events) = begin();
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        drop(_third);
        let _ = events.recv_timeout(PATIENCE);
        std::fs::remove_dir_all(&folder).expect("removed");
    }

    /// Someone who uses the app without a window.
    struct Person {
        commands: Commands,
        events: Receiver<Event>,
        conversation: Conversation,
    }

    impl Person {
        fn sign_in(chat: &Chat, folder: Option<PathBuf>) -> Self {
            let (tell, events) = mpsc::channel();
            let commands = start_in(folder, Keeping::Nothing, move |event| {
                let _ = tell.send(event);
            });
            let commands = commands.expect("a thread");
            let address = chat.address.parse().expect("an address");
            commands.send(sign_in(address).0);
            let conversation = match events.recv_timeout(PATIENCE) {
                Ok(Event::SignedIn(account)) => Conversation::new(account),
                other => panic!("{other:?}"),
            };
            Self {
                commands,
                events,
                conversation,
            }
        }

        /// Ends the app, and waits until its folder is free for the next one.
        fn leave(self) {
            drop(self.commands);
            loop {
                match self.events.recv_timeout(PATIENCE) {
                    Ok(_) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => panic!("its thread goes on"),
                }
            }
        }

        fn act(&mut self, message: Message) {
            if let Some(command) = self.conversation.update(message) {
                self.commands.send(command);
            }
        }

        fn write(&mut self, content: &str) {
            self.act(Message::Edit(Action::Insert(content.to_owned())));
            self.act(Message::Send);
        }

        /// Takes what comes until that is so.
        fn until(&mut self, is_so: impl Fn(&Conversation) -> bool) {
            while !is_so(&self.conversation) {
                match self.events.recv_timeout(PATIENCE) {
                    Ok(event) => {
                        if let Some(command) = self.conversation.hear(event) {
                            self.commands.send(command);
                        }
                    }
                    Err(_) => panic!("it did not come: {:?}", self.rows()),
                }
            }
        }

        fn rows(&self) -> Vec<String> {
            rows(&self.conversation)
        }

        fn until_rows(&mut self, expected: &[&str]) {
            self.until(|conversation| rows(conversation) == expected);
        }

        fn until_out(&mut self) -> Option<Problem> {
            until_out(&self.events, PATIENCE)
        }
    }

    /// The authors and the messages of the channel that is shown. Those that are not there yet have
    /// a mark in front.
    fn rows(conversation: &Conversation) -> Vec<String> {
        let row = |row: &Row| match row {
            Row::Day { .. } => None,
            Row::Written(Written { message, .. }) => {
                Some(format!("{}: {}", message.author_name, message.content))
            }
            Row::Pending(message) => Some(match message.state {
                State::Waiting | State::Written(_) => format!("? {}", message.content),
                State::Refused(_) => format!("! {}", message.content),
            }),
        };
        conversation.rows.iter().filter_map(row).collect()
    }

    #[test]
    fn someone_reads_and_writes() {
        let chat = Chat::new(&[(3, "genel", 120), (9, "oyun", 0)]);
        let mut ada = Person::sign_in(&chat, None);
        // The first channel, from its last messages.
        ada.until(|conversation| rows(conversation).len() == 50);
        assert_eq!(ada.rows()[0], "bora: genel 71");
        assert_eq!(ada.rows()[49], "bora: genel 120");
        for count in [100, 120] {
            ada.act(Message::Older);
            ada.until(|conversation| rows(conversation).len() == count);
        }
        let all = (1..=120).map(|n| format!("bora: genel {n}"));
        assert_eq!(ada.rows(), all.collect::<Vec<_>>());

        chat.write(3, "cem", "selam");
        ada.until(|conversation| rows(conversation).len() == 121);
        ada.write("merhaba 👋");
        ada.until(|conversation| {
            rows(conversation)
                .last()
                .is_some_and(|row| row == "ada: merhaba 👋")
        });
        assert_eq!(ada.conversation.unsent(), 0);
        assert_eq!(chat.contents(3)[120..], ["selam", "merhaba 👋"]);

        // What was written in the other one meanwhile is there at once.
        chat.write(9, "bora", "oynayalım mı?");
        ada.act(Message::Show(9));
        ada.until_rows(&["bora: oynayalım mı?"]);
        for n in 0..5 {
            ada.write(&n.to_string());
        }
        ada.until(|conversation| conversation.unsent() == 0 && rows(conversation).len() == 6);
        assert_eq!(chat.contents(9)[1..], ["0", "1", "2", "3", "4"]);
    }

    #[test]
    fn a_refused_message_waits_for_the_user() {
        let chat = Chat::new(&[(3, "genel", 1)]);
        let mut ada = Person::sign_in(&chat, None);
        ada.until_rows(&["bora: genel 1"]);
        for is_sent_again in [false, true] {
            chat.refuse(ErrorCode::INVALID);
            ada.write("hayır");
            ada.until_rows(&["bora: genel 1", "! hayır"]);
            let Some(Row::Pending(refused)) = ada.conversation.rows.last() else {
                panic!("{:?}", ada.rows());
            };
            let send_id = refused.send_id;
            if is_sent_again {
                ada.act(Message::Retry(send_id));
                ada.until_rows(&["bora: genel 1", "ada: hayır"]);
            } else {
                ada.act(Message::Discard(send_id));
                ada.until_rows(&["bora: genel 1"]);
            }
        }
        assert_eq!(chat.contents(3), ["genel 1", "hayır"]);
    }

    #[test]
    fn nothing_is_missing_after_the_connection_broke() {
        let chat = Chat::new(&[(3, "genel", 1), (9, "oyun", 0)]);
        // The first page does not come at once, either.
        chat.fail(1);
        let mut ada = Person::sign_in(&chat, None);
        ada.until_rows(&["bora: genel 1"]);
        for n in 0..3 {
            let until = Instant::now() + PATIENCE;
            while !chat.is_heard() {
                assert!(Instant::now() < until, "it does not come back");
                std::thread::sleep(Duration::from_millis(5));
            }
            chat.cut();
            chat.write(3, "bora", &format!("ara {n}"));
            ada.write(&format!("yanıt {n}"));
        }
        ada.until(|conversation| conversation.unsent() == 0 && rows(conversation).len() == 7);
        let mut texts: Vec<_> = ada.rows();
        let on_server: Vec<_> = chat.contents(3);
        assert!(
            texts
                .iter()
                .zip(&on_server)
                .all(|(row, text)| row.ends_with(text))
        );
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), 7, "none twice");
    }

    #[test]
    fn channels_come_and_go_while_someone_is_there() {
        let chat = Chat::new(&[(3, "genel", 1)]);
        let mut ada = Person::sign_in(&chat, None);
        ada.until_rows(&["bora: genel 1"]);
        chat.open(9, "oyun");
        ada.act(Message::Show(9));
        ada.until(|conversation| conversation.title().as_deref() == Some("#oyun"));
        chat.write(9, "bora", "ilk");
        ada.until_rows(&["bora: ilk"]);
        chat.close(9);
        ada.until(|conversation| conversation.title().is_none());
        ada.act(Message::Show(3));
        ada.until_rows(&["bora: genel 1"]);
    }

    /// Such as an answer that was on its way when the user signed out.
    #[test]
    fn news_of_an_earlier_session_change_nothing() {
        let chat = Chat::new(&[(3, "genel", 1)]);
        let mut ada = Person::sign_in(&chat, None);
        ada.commands.send(Command::SignOut);
        assert_eq!(ada.until_out(), None);
        let address = chat.address.parse().expect("an address");
        ada.commands.send(sign_in(address).0);
        ada.until_rows(&["bora: genel 1"]);
        for number in [1, 2] {
            let over = live::News::Ended(duydas_client::gateway::End::SignedOut);
            let own = &ada.commands.work;
            own.send(Work::News(number, over)).expect("it runs");
            if number == 1 {
                ada.write("hâlâ burada");
                ada.until_rows(&["bora: genel 1", "ada: hâlâ burada"]);
            }
        }
        assert_eq!(ada.until_out(), Some(Problem::SessionOver));
    }

    #[test]
    fn whatever_ends_the_session_leaves_nothing_behind() {
        let name = format!("duydas-live-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let files = || {
            let mut files = Vec::new();
            let mut folders = vec![folder.clone()];
            while let Some(next) = folders.pop() {
                for entry in std::fs::read_dir(next).expect("a folder").flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        folders.push(path);
                    } else {
                        files.push(path.file_name().expect("a name").to_owned());
                    }
                }
            }
            files.sort();
            files
        };
        for by_server in [false, true] {
            let chat = Chat::new(&[(3, "genel", 5)]);
            let mut ada = Person::sign_in(&chat, Some(folder.clone()));
            ada.until(|conversation| rows(conversation).len() == 5);
            assert!(files().iter().any(|name| name == "cache"), "{:?}", files());
            let problem = if by_server {
                chat.end();
                Some(Problem::SessionOver)
            } else {
                ada.commands.send(Command::SignOut);
                None
            };
            assert_eq!(ada.until_out(), problem);
            let is_lock = |name: &OsString| name == "lock" || name == "app";
            assert!(files().iter().all(is_lock), "{by_server}: {:?}", files());
            // Neither does anything that is asked for now.
            ada.commands.send(Command::Older);
            ada.commands.send(Command::Resume);
            assert_eq!(ada.until_out(), None);
            ada.leave();
        }
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
