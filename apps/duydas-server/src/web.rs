//! The requests over HTTPS beside the gateway (ADR 0071): what they are, and the steps in which
//! they are done. It knows neither sockets nor threads: `serve` hands each step to the database or
//! to the threads for passwords, and comes back with what follows.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};

use duydas_core::permissions::Permissions;
use duydas_core::search as words;
use duydas_core::{Emoji, PIECE_BYTES, check_device_name, check_user_name};
use duydas_net::http::{Fields, Request, Status};
use duydas_postgres::Connection;
use duydas_proto::requests::{
    Authenticator, Ban, Bans, ChangePassword, Channel, ChannelId, Channels, ConfirmAuthenticator,
    Entry, FoundMessage, FoundMessages, FoundPlace, HistoryMessage, Invite, Invites, MadeInvite,
    Me, Member, Members, Messages, NewAuthenticator, NewChannel, NewFile, NewInvite, NewMember,
    NewRole, Record, RecoveryCode, RecoveryCodes, Refresh, RemoveAuthenticator, Role, Roles,
    Search, SignIn, SignUp, Upload,
};
use duydas_proto::v1::{Error, ErrorCode, Event, MessageCreated};
use duydas_proto::{Message, requests};
use duydas_sys::crypto;

use crate::account::{self, ACCESS_FOR, AccountError, Attempt, Kind, SessionId, Token, Tokens};
use crate::authenticator::{self, Given, Refusal};
use crate::file::{self, FileError, Room};
use crate::invite::{self, Code, InviteError};
use crate::limit::Limit;
use crate::manage::{self, ManageError, roles, users};
use crate::password::{Checked, Chosen, Stored, Typed};
use crate::record;
use crate::search;
use crate::serve::Notice;
use crate::store::{self, StoreError};

/// The type of every body but those of pieces of files.
const PROTOBUF: &str = "application/x-protobuf";
/// It says nothing about what is in a file, so no browser shows it.
const BYTES: &str = "application/octet-stream";
/// Pieces of files that are in memory on their way to the database, in all and from one address.
/// Anyone can begin to send one, as the token is looked at after that.
const PIECES: usize = 64;
const PIECES_FOR_PLACE: usize = 8;
/// The longest body of any other request: twice a password, as long as it may be, and names.
pub(crate) const LONGEST_BODY: usize = 4096;
/// Requests that are with the database at once, and those that may wait for it. The gateway has
/// connections of its own.
const RUNNING: usize = 4;
/// How many of these may be searches, which can take far longer than anything else.
const SEARCHING: usize = 2;
/// Searches that may wait. They have to leave room for other requests too.
const SEARCHES_WAITING: usize = 100;
/// Messages that a search finds at once.
const FOUND: u32 = 25;
const WAITING: usize = 1000;
/// Messages of a page of history: at most, and if the client does not say.
const LONGEST_PAGE: u32 = 100;
const PAGE: u32 = 50;
/// The most bytes that the contents of a page have together, if it is more than one message.
const PAGE_BYTES: usize = 256 * 1024;
/// Requests of one address that are being done at once, together with its connections for which much
/// waits. Otherwise one could take all the room there is.
const FOR_PLACE: u32 = 100;
/// When a client may try again after the server could not do something.
const RETRY: Duration = Duration::from_secs(1);
/// Of so many addresses, names and sessions each limit remembers what they did.
pub(crate) const REMEMBERED: usize = 100_000;

/// From so many sizes of networks the connections are counted.
pub(crate) const WIDTHS: usize = 3;

/// Where a client is, as far as its limits go: an IPv4 address, or the 64 bits of an IPv6 address
/// that a network has at least, as whoever has one of its addresses has them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    V4(u32),
    V6(u64),
}

impl Default for Place {
    fn default() -> Self {
        Self::V4(0)
    }
}

impl Place {
    pub(crate) fn new(address: IpAddr) -> Self {
        match address.to_canonical() {
            IpAddr::V4(address) => Self::V4(address.to_bits()),
            IpAddr::V6(address) => Self::V6((address.to_bits() >> 64) as u64),
        }
    }

    /// The place itself, and the larger networks that it is in: the 56 and the 48 bits that a line
    /// with IPv6 often has. Each can only be compared with those of the same size. IPv4 has none,
    /// as its addresses are too few for one line to have many.
    pub(crate) fn networks(self) -> impl Iterator<Item = Self> {
        (0..WIDTHS as u32).map_while(move |width| match self {
            Self::V4(_) => (width == 0).then_some(self),
            Self::V6(bits) => Some(Self::V6(bits >> (8 * width))),
        })
    }

    /// What a proxy says about a request. It adds the address that it saw at the end of
    /// `X-Forwarded-For`, and some add the port. What comes before is what the client made of it.
    fn told(fields: &Fields<'_>) -> Option<Self> {
        let last = fields.all("x-forwarded-for").last()?;
        let last = std::str::from_utf8(last).ok()?.rsplit(',').next()?;
        let last = last.trim();
        let bare = last
            .strip_prefix('[')
            .and_then(|last| last.strip_suffix(']'));
        let with_port = || last.parse().ok().map(|address: SocketAddr| address.ip());
        let address = bare.unwrap_or(last).parse().ok().or_else(with_port)?;
        Some(Self::new(address))
    }
}

/// What the operator decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    /// Whether anyone who reaches the server may make themselves a user.
    pub sign_up: bool,
    /// Whether all connections come from a reverse proxy, which says in `X-Forwarded-For` where
    /// each request is from. If that is not so, clients can make up where they are, and no limit
    /// for addresses holds.
    pub behind_proxy: bool,
    /// How many clients can be connected at a time, if not as many as the event loop takes by
    /// itself.
    pub connections: Option<usize>,
    /// How much of files the server takes.
    pub room: Room,
}

/// What a request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    SignUp,
    SignIn,
    Refresh,
    SignOut,
    ChangePassword,
    NewAuthenticator,
    ConfirmAuthenticator,
    RemoveAuthenticator,
    Channels,
    Messages {
        channel: i64,
        before: i64,
        most: u32,
    },
    Search,
    Me,
    NewChannel,
    Members {
        channel: i64,
    },
    NewMember {
        channel: i64,
    },
    RemoveMember {
        channel: i64,
        member: i64,
    },
    DeleteMessage {
        channel: i64,
        message: i64,
    },
    React {
        channel: i64,
        message: i64,
        emoji: Emoji,
        add: bool,
    },
    Invites,
    NewInvite,
    RemoveInvite {
        id: i64,
    },
    Roles,
    NewRole,
    ChangeRole {
        role: i64,
    },
    RemoveRole {
        role: i64,
    },
    RoleMembers {
        role: i64,
    },
    GiveRole {
        role: i64,
    },
    TakeRole {
        role: i64,
        member: i64,
    },
    RemoveUser {
        user: i64,
    },
    Bans,
    Ban {
        user: i64,
    },
    LetBack {
        user: i64,
    },
    Record {
        before: i64,
        most: u32,
    },
    NewFile,
    GiveUpFile {
        file: i64,
    },
    AddPiece {
        file: i64,
        number: i64,
    },
    Piece {
        file: i64,
        number: i64,
    },
}

/// A request whose body is still to come.
pub(crate) struct Asked {
    route: Route,
    place: Place,
    token: Option<Token>,
    body: Vec<u8>,
    /// For the piece of a file: that it is one of [`PIECES`], for as long as this is there.
    counted: Option<Arc<()>>,
}

impl Asked {
    /// The most its body may have.
    pub(crate) fn longest_body(&self) -> usize {
        match self.route {
            Route::SignUp
            | Route::SignIn
            | Route::Refresh
            | Route::ChangePassword
            | Route::NewAuthenticator
            | Route::ConfirmAuthenticator
            | Route::RemoveAuthenticator
            | Route::NewChannel
            | Route::NewMember { .. }
            | Route::NewInvite
            | Route::NewRole
            | Route::ChangeRole { .. }
            | Route::GiveRole { .. }
            | Route::NewFile
            | Route::Search => LONGEST_BODY,
            Route::AddPiece { .. } => PIECE_BYTES as usize,
            Route::SignOut
            | Route::Channels
            | Route::Messages { .. }
            | Route::Me
            | Route::Members { .. }
            | Route::RemoveMember { .. }
            | Route::DeleteMessage { .. }
            | Route::React { .. }
            | Route::Invites
            | Route::RemoveInvite { .. }
            | Route::Roles
            | Route::RemoveRole { .. }
            | Route::RoleMembers { .. }
            | Route::TakeRole { .. }
            | Route::RemoveUser { .. }
            | Route::Bans
            | Route::Ban { .. }
            | Route::LetBack { .. }
            | Route::Record { .. }
            | Route::GiveUpFile { .. }
            | Route::Piece { .. } => 0,
        }
    }

    pub(crate) fn body(&mut self, piece: &[u8]) {
        if self.body.is_empty() {
            // It may have a password, which would stay behind each time it had to grow.
            self.body.reserve_exact(self.longest_body());
        }
        self.body.extend_from_slice(piece);
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        crypto::wipe(&mut self.body);
    }
}

impl fmt::Debug for Asked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Asked({:?}, ..)", self.route)
    }
}

/// What a request took off the limits. It gets that back unless something was found wrong.
#[derive(Debug, Default)]
pub(crate) struct Ticket {
    place: Place,
    /// It brought a token, which may be wrong.
    token: bool,
    new_user: bool,
    name: Option<String>,
    /// Whose password was right.
    user: Option<i64>,
    /// For its old password, and for its refresh token.
    session: Option<SessionId>,
    refresh: Option<SessionId>,
    /// The database looks for messages for this user now.
    searches: Option<i64>,
}

/// Bytes that are wiped when they are dropped.
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

/// What comes next for a request.
pub(crate) enum Step {
    Database(Query),
    /// Without a user, the password is wrong, but only after as long as for one.
    Check {
        user: Option<(i64, Stored)>,
        password: Typed,
        then: Then,
    },
    Hash {
        password: Chosen,
        then: Store,
    },
    Answer(Answer),
}

/// What a right password is for.
pub(crate) enum Then {
    Begin {
        code: Given,
        device: String,
    },
    Change {
        new: Chosen,
        code: Given,
        device: String,
    },
    NewAuthenticator,
    RemoveAuthenticator(Given),
}

/// An emoji that is put under a message or taken back.
#[derive(Clone, Copy)]
pub(crate) struct React {
    channel: i64,
    message: i64,
    emoji: Emoji,
    add: bool,
}

/// What the hash of a new password is for.
pub(crate) enum Store {
    Create {
        name: String,
        device: String,
        invite: Option<Code>,
    },
    Change {
        user: i64,
        checked: Stored,
        code: Given,
        device: String,
    },
}

/// The piece of a file, which counts as one of [`PIECES`] until it is dropped.
pub(crate) struct Content {
    bytes: Vec<u8>,
    _counted: Option<Arc<()>>,
}

/// What the database is to do.
pub(crate) enum Query {
    /// Whether the invite of a new user holds.
    Invited {
        password: Chosen,
        then: Store,
    },
    PasswordOf {
        name: String,
        password: Typed,
        code: Given,
        device: String,
    },
    Begin {
        user: i64,
        checked: Stored,
        renewed: Option<Stored>,
        code: Given,
        device: String,
    },
    Create {
        name: String,
        password: Stored,
        device: String,
        invite: Option<Code>,
    },
    Refresh {
        token: Token,
        attempt: Attempt,
    },
    SignOut(Token),
    /// The password of whoever is signed in, before something that takes it once more.
    OldPassword {
        token: Token,
        old: Typed,
        then: Then,
    },
    NewAuthenticator {
        user: i64,
        checked: Stored,
    },
    ConfirmAuthenticator {
        token: Token,
        code: Given,
    },
    RemoveAuthenticator {
        user: i64,
        checked: Stored,
        code: Given,
    },
    Change {
        user: i64,
        checked: Stored,
        new: Stored,
        code: Given,
        device: String,
    },
    /// First without the user, as only the database knows whose token it is, and then with them, once
    /// it is counted how much they do.
    React {
        token: Token,
        user: Option<i64>,
        react: React,
    },
    Channels(Token),
    Messages {
        token: Token,
        channel: i64,
        before: i64,
        most: u32,
    },
    /// As with [`React`](Self::React), first without the user.
    Search {
        token: Token,
        user: Option<i64>,
        search: Search,
    },
    NewFile {
        token: Token,
        new: NewFile,
        room: Room,
    },
    GiveUpFile {
        token: Token,
        file: i64,
    },
    AddPiece {
        token: Token,
        file: i64,
        number: i64,
        content: Content,
    },
    Piece {
        token: Token,
        file: i64,
        number: i64,
    },
    Manage(Token, Manage),
}

/// What a user does to run the server.
pub(crate) enum Manage {
    Me,
    NewChannel(String),
    Members {
        channel: i64,
    },
    NewMember {
        channel: i64,
        name: String,
    },
    RemoveMember {
        channel: i64,
        member: i64,
    },
    DeleteMessage {
        channel: i64,
        message: i64,
    },
    React(React),
    Invites,
    NewInvite {
        accounts: i32,
        days: i32,
        channels: Vec<i64>,
    },
    RemoveInvite(i64),
    Roles,
    NewRole {
        name: String,
        permissions: Permissions,
    },
    ChangeRole {
        role: i64,
        name: String,
        permissions: Permissions,
    },
    RemoveRole(i64),
    RoleMembers(i64),
    GiveRole {
        role: i64,
        name: String,
    },
    TakeRole {
        role: i64,
        member: i64,
    },
    RemoveUser(i64),
    Bans,
    Ban(i64),
    LetBack(i64),
    Record {
        before: i64,
        most: u32,
    },
}

impl Step {
    /// Whether this is nothing without a client that waits for it: it makes a session, of which only
    /// that one can know, or it looks for messages, which takes long.
    pub(crate) fn needs_client(&self) -> bool {
        matches!(
            self,
            Self::Check { .. }
                | Self::Hash { .. }
                | Self::Database(
                    Query::Begin { .. }
                        | Query::Create { .. }
                        | Query::Change { .. }
                        | Query::Search { .. }
                )
        )
    }
}

impl Query {
    /// The user for whom this looks for messages.
    fn searcher(&self) -> Option<i64> {
        match self {
            Self::Search { user, .. } => *user,
            _ => None,
        }
    }
}

impl fmt::Debug for Query {
    /// Without passwords, tokens and names.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Query(..)")
    }
}

impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Database(_) => "Step(Database)",
            Self::Check { .. } => "Step(Check)",
            Self::Hash { .. } => "Step(Hash)",
            Self::Answer(_) => "Step(Answer)",
        })
    }
}

/// What the gateway has to hear of.
pub(crate) enum Changed {
    /// Something about the user with this number: the channels, or perhaps the sessions.
    User(i64),
    Log(Box<Logged>),
}

/// Something was written to this channel's log.
pub(crate) struct Logged {
    pub(crate) channel: i64,
    /// Nothing if nobody knows whether there is such an event.
    pub(crate) event: Option<Event>,
}

/// What a client is answered, and what the server's other parts have to hear.
pub(crate) struct Answer {
    status: Status,
    body: Secret,
    /// The body is a piece of a file, and no message.
    is_piece: bool,
    retry_after: Option<Duration>,
    allow: Option<&'static str>,
    pub(crate) ended: Vec<SessionId>,
    pub(crate) changed: Option<Changed>,
    /// It may have ended, or not.
    pub(crate) doubtful: Option<SessionId>,
    /// A token did not hold, which counts for the address that it came from.
    wrong_token: bool,
    /// The password was right.
    right: bool,
    /// The server failed, so the client has to ask again and that must not cost it anything.
    failed: bool,
}

impl Answer {
    fn new(status: Status, body: Vec<u8>) -> Self {
        Self {
            status,
            body: Secret(body),
            is_piece: false,
            retry_after: None,
            allow: None,
            ended: Vec::new(),
            changed: None,
            doubtful: None,
            wrong_token: false,
            right: false,
            failed: false,
        }
    }

    fn error(status: Status, code: ErrorCode, retry_after: Option<Duration>) -> Self {
        let error = Error {
            code,
            send_id: None,
            retry_after_ms: retry_after.map(|wait| wait.as_millis() as u32),
        };
        Self {
            retry_after,
            ..Self::new(status, error.encode())
        }
    }

    fn done() -> Self {
        Self::new(Status::NO_CONTENT, Vec::new())
    }

    fn members(members: Vec<(i64, String)>) -> Self {
        let members = members.into_iter().map(|(id, name)| Member {
            user_id: id.cast_unsigned(),
            name,
        });
        let members = members.collect();
        Self::new(Status::OK, Members { members }.encode())
    }

    fn invalid() -> Self {
        Self::error(Status::BAD_REQUEST, ErrorCode::INVALID, None)
    }

    pub(crate) fn wait(wait: Duration) -> Self {
        let status = Status::TOO_MANY_REQUESTS;
        Self::error(status, ErrorCode::RATE_LIMITED, Some(wait))
    }

    pub(crate) fn unauthorized() -> Self {
        Self::error(Status::UNAUTHORIZED, ErrorCode::UNAUTHORIZED, None)
    }

    fn wrong_token() -> Self {
        Self {
            wrong_token: true,
            ..Self::unauthorized()
        }
    }

    fn wrong_invite() -> Self {
        Self::error(Status::FORBIDDEN, ErrorCode::INVITE_NOT_VALID, None)
    }

    /// The server could not do it, or does not know whether it did.
    pub(crate) fn failed() -> Self {
        let status = Status::SERVICE_UNAVAILABLE;
        Self {
            failed: true,
            ..Self::error(status, ErrorCode::INTERNAL, Some(RETRY))
        }
    }

    /// The same, and it may have changed something about this user's sessions.
    fn failed_for(user: i64) -> Self {
        Self {
            changed: Some(Changed::User(user)),
            ..Self::failed()
        }
    }

    fn tokens(tokens: &Tokens) -> Self {
        let tokens = requests::Tokens {
            access_token: tokens.access.text(),
            refresh_token: tokens.refresh.text(),
            access_for_ms: ACCESS_FOR.as_millis() as u32,
        };
        let body = tokens.encode();
        drop(Secret(tokens.access_token.into_bytes()));
        drop(Secret(tokens.refresh_token.into_bytes()));
        Self::new(Status::OK, body)
    }

    pub(crate) fn status(&self) -> Status {
        self.status
    }

    pub(crate) fn body(&self) -> &[u8] {
        &self.body.0
    }

    /// Gives `write` the fields of the answer.
    pub(crate) fn with_fields<R>(&self, write: impl FnOnce(&[(&str, &str)]) -> R) -> R {
        // Tokens and messages are for this client alone, and nobody on the way may keep them.
        let mut fields = vec![("Cache-Control", "no-store")];
        // Also with an empty body, which is a message without anything in it, such as no channels.
        if self.status != Status::NO_CONTENT {
            let kind = if self.is_piece { BYTES } else { PROTOBUF };
            fields.push(("Content-Type", kind));
        }
        if self.is_piece {
            fields.push(("X-Content-Type-Options", "nosniff"));
        }
        if self.status == Status::UNAUTHORIZED {
            fields.push(("WWW-Authenticate", "Bearer"));
        }
        if let Some(allow) = self.allow {
            fields.push(("Allow", allow));
        }
        let seconds = self
            .retry_after
            .map(|wait| (wait.as_millis().div_ceil(1000)).to_string());
        if let Some(seconds) = &seconds {
            fields.push(("Retry-After", seconds));
        }
        write(&fields)
    }
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Answer({}, {} bytes)", self.status.0, self.body.0.len())
    }
}

/// The limits, and the requests that wait for the database.
pub(crate) struct Web<C> {
    rules: Rules,
    /// Tokens that did not hold, for each address.
    wrong_tokens: Limit<Place>,
    /// Wrong passwords for each address, and for each name whether there is such a user or not.
    from: Limit<Place>,
    names: Limit<String>,
    /// Right passwords for each user, as they cost as much. Only who knows it can use this up.
    right: Limit<i64>,
    /// New users of each address.
    new_users: Limit<Place>,
    /// Requests with a token, refreshes, and wrong old passwords, for each session.
    requests: Limit<SessionId>,
    refreshes: Limit<SessionId>,
    old_passwords: Limit<SessionId>,
    /// Reactions of each user.
    reactions: Limit<i64>,
    /// Searches of each user.
    searches: Limit<i64>,
    /// Requests that are being done, and connections for which much waits.
    busy: HashMap<Place, u32>,
    /// The pieces of files that are in memory, or were not long ago.
    pieces: Vec<(Place, Weak<()>)>,
    waiting: VecDeque<(C, Ticket, Query)>,
    running: usize,
    /// Whose searches are among these.
    searching: Vec<i64>,
}

impl<C> Web<C> {
    pub(crate) fn new(rules: Rules) -> Self {
        let (second, minute) = (Duration::from_secs(1), Duration::from_secs(60));
        Self {
            rules,
            wrong_tokens: Limit::new(100, second, REMEMBERED),
            from: Limit::new(30, second * 5, REMEMBERED),
            names: Limit::new(10, minute, REMEMBERED),
            right: Limit::new(30, second * 10, REMEMBERED),
            new_users: Limit::new(10, minute, REMEMBERED),
            requests: Limit::new(100, second / 20, REMEMBERED),
            refreshes: Limit::new(10, second * 30, REMEMBERED),
            old_passwords: Limit::new(5, minute, REMEMBERED),
            // As the gateway has it for messages. Each is an event like them.
            reactions: Limit::new(20, second / 5, REMEMBERED),
            searches: Limit::new(10, second * 2, REMEMBERED),
            busy: HashMap::new(),
            pieces: Vec::new(),
            waiting: VecDeque::new(),
            running: 0,
            searching: Vec::new(),
        }
    }

    /// What becomes of a step that is nothing without its client, once that has gone. It keeps what
    /// it took, or going away would make everything free, but not if its password was right.
    pub(crate) fn left(&mut self, ticket: &mut Ticket, step: Step, now: Instant) -> Answer {
        let right = !matches!(step, Step::Check { .. });
        match self.limit(ticket, step, now) {
            Step::Answer(answer) => answer,
            _ => Answer {
                failed: false,
                right,
                ..Answer::failed()
            },
        }
    }

    /// One more of this address.
    pub(crate) fn stay(&mut self, place: Place) {
        *self.busy.entry(place).or_default() += 1;
    }

    /// One less of this address.
    pub(crate) fn leave(&mut self, place: Place) {
        if let Some(busy) = self.busy.get_mut(&place) {
            *busy -= 1;
            if *busy == 0 {
                self.busy.remove(&place);
            }
        }
    }

    /// The step, unless a password was right and its user brings it all the time: that would have
    /// the server do nothing else. It counts like a wrong one then. Nor may a user react all the
    /// time.
    pub(crate) fn limit(&mut self, ticket: &mut Ticket, step: Step, now: Instant) -> Step {
        let user = match &step {
            Step::Database(
                Query::Begin { user, .. }
                | Query::NewAuthenticator { user, .. }
                | Query::RemoveAuthenticator { user, .. },
            )
            | Step::Hash {
                then: Store::Change { user, .. },
                ..
            } => *user,
            Step::Database(Query::React {
                user: Some(user), ..
            }) => {
                return match self.reactions.take(*user, now) {
                    Some(wait) => Step::Answer(Answer::wait(wait)),
                    None => step,
                };
            }
            Step::Database(Query::Search {
                user: Some(user), ..
            }) => {
                return match self.searches.take(*user, now) {
                    Some(wait) => Step::Answer(Answer::wait(wait)),
                    None => step,
                };
            }
            _ => return step,
        };
        if let Some(wait) = self.right.take(user, now) {
            return Step::Answer(Answer::wait(wait));
        }
        ticket.user = Some(user);
        step
    }

    /// Where a request came from, and what the operator should know about that. If the proxy does
    /// not say where, it is taken to be from the proxy.
    pub(crate) fn place(
        &self,
        peer: SocketAddr,
        fields: &Fields<'_>,
    ) -> (Place, Option<Notice<'static>>) {
        let (from_peer, told) = (Place::new(peer.ip()), Place::told(fields));
        match (self.rules.behind_proxy, told) {
            (true, Some(told)) => (told, None),
            (true, None) => (from_peer, Some(Notice::NoAddress)),
            // Anyone can send the field, but only from this machine it looks like a proxy.
            (false, Some(_)) if peer.ip().to_canonical().is_loopback() => {
                (from_peer, Some(Notice::UnknownProxy))
            }
            (false, _) => (from_peer, None),
        }
    }

    /// How long this address has to wait before another of its tokens is looked at, if it has to.
    pub(crate) fn wait(&self, place: Place, now: Instant) -> Option<Duration> {
        self.wrong_tokens.wait(&place, now)
    }

    /// The same, and a token is looked at now. It counts as wrong until it is known not to be, or
    /// many could be looked at in the time that takes.
    pub(crate) fn take_token(&mut self, place: Place, now: Instant) -> Option<Duration> {
        self.wrong_tokens.take(place, now)
    }

    pub(crate) fn token_was_not_wrong(&mut self, place: Place) {
        self.wrong_tokens.give_back(&place);
    }

    /// What the head of a request asks for, or how it is refused.
    pub(crate) fn ask(
        &mut self,
        request: &Request<'_>,
        place: Place,
        now: Instant,
    ) -> Result<Asked, Answer> {
        let (route, methods) = route(request)?;
        let method = request.method;
        if !methods.split(", ").any(|known| known == method) {
            let status = Status::METHOD_NOT_ALLOWED;
            return Err(Answer {
                allow: Some(methods),
                ..Answer::error(status, ErrorCode::INVALID, None)
            });
        }
        // A browser asks before it sends this type for a page of another site, and is not answered.
        let kind = if matches!(route, Route::AddPiece { .. }) {
            BYTES
        } else {
            PROTOBUF
        };
        if matches!(method, "POST" | "PUT") && !is_of_type(&request.fields, kind) {
            let status = Status::UNSUPPORTED_MEDIA_TYPE;
            return Err(Answer::error(status, ErrorCode::INVALID, None));
        }
        let mut token = None;
        match route {
            Route::SignUp | Route::SignIn => {}
            Route::Refresh => {
                if let Some(wait) = self.wait(place, now) {
                    return Err(Answer::wait(wait));
                }
            }
            _ => {
                let bearer = bearer(&request.fields).ok_or_else(Answer::unauthorized)?;
                let wait = self.wait(place, now);
                let wait = wait.or_else(|| self.requests.take(bearer.session(), now));
                if let Some(wait) = wait {
                    return Err(Answer::wait(wait));
                }
                token = Some(bearer);
            }
        }
        let counted = match route {
            Route::AddPiece { .. } => Some(self.count_piece(place)?),
            _ => None,
        };
        Ok(Asked {
            route,
            place,
            token,
            body: Vec::new(),
            counted,
        })
    }

    /// Whether another piece of a file may come from this address. It counts until what this gives
    /// is dropped.
    fn count_piece(&mut self, place: Place) -> Result<Arc<()>, Answer> {
        self.pieces.retain(|(_, piece)| piece.strong_count() > 0);
        let from_there = self.pieces.iter().filter(|(from, _)| *from == place);
        if self.pieces.len() >= PIECES || from_there.count() >= PIECES_FOR_PLACE {
            return Err(Answer::wait(RETRY));
        }
        let counted = Arc::new(());
        self.pieces.push((place, Arc::downgrade(&counted)));
        Ok(counted)
    }

    /// The request is there with its body. Gives the first step of doing it.
    pub(crate) fn begin(&mut self, asked: Asked, now: Instant) -> Result<(Ticket, Step), Answer> {
        let place = asked.place;
        if self.busy.get(&place).is_some_and(|busy| *busy >= FOR_PLACE) {
            return Err(Answer::wait(RETRY));
        }
        let token = asked.token.is_some() || asked.route == Route::Refresh;
        if token && let Some(wait) = self.take_token(place, now) {
            return Err(Answer::wait(wait));
        }
        match self.first(asked, now) {
            Ok((mut ticket, step)) => {
                ticket.token = token;
                self.stay(place);
                Ok((ticket, step))
            }
            Err(answer) => {
                if token && !answer.wrong_token {
                    self.token_was_not_wrong(place);
                }
                Err(answer)
            }
        }
    }

    fn first(&mut self, mut asked: Asked, now: Instant) -> Result<(Ticket, Step), Answer> {
        let mut ticket = Ticket {
            place: asked.place,
            ..Ticket::default()
        };
        let step = match (asked.route, asked.token.take()) {
            (Route::SignUp, _) => {
                let SignUp {
                    name,
                    password,
                    device,
                    invite,
                } = read(&asked.body)?;
                let password = Chosen::new(password);
                let invite = Secret(invite.into_bytes());
                let invite = match std::str::from_utf8(&invite.0).unwrap_or_default().trim() {
                    "" if self.rules.sign_up => None,
                    "" => {
                        let status = Status::FORBIDDEN;
                        return Err(Answer::error(status, ErrorCode::NOT_ALLOWED, None));
                    }
                    text => Some(Code::parse(text).ok_or_else(Answer::wrong_invite)?),
                };
                if check_user_name(&name).is_err() || check_device_name(&device).is_err() {
                    return Err(Answer::invalid());
                }
                let password = password.map_err(|_| Answer::invalid())?;
                if let Some(wait) = self.new_users.take(asked.place, now) {
                    return Err(Answer::wait(wait));
                }
                ticket.new_user = true;
                let then = |invite| Store::Create {
                    name,
                    device,
                    invite,
                };
                match invite {
                    // Hashing costs far more than a look at the invite.
                    Some(code) => Step::Database(Query::Invited {
                        password,
                        then: then(Some(code)),
                    }),
                    None => Step::Hash {
                        password,
                        then: then(None),
                    },
                }
            }
            (Route::SignIn, _) => {
                let SignIn {
                    name,
                    password,
                    device,
                    code,
                } = read(&asked.body)?;
                let (password, code) = (Typed::new(password), Given::new(code));
                if check_user_name(&name).is_err() || check_device_name(&device).is_err() {
                    return Err(Answer::invalid());
                }
                let password = password.map_err(|_| Answer::invalid())?;
                let wait = self.from.wait(&asked.place, now);
                let wait = wait.or_else(|| self.names.take(name.clone(), now));
                if let Some(wait) = wait {
                    return Err(Answer::wait(wait));
                }
                self.from.take(asked.place, now);
                ticket.name = Some(name.clone());
                Step::Database(Query::PasswordOf {
                    name,
                    password,
                    code,
                    device,
                })
            }
            (Route::Refresh, _) => {
                let mut refresh: Refresh = read(&asked.body)?;
                let text = Secret(refresh.refresh_token.into_bytes());
                let text = std::str::from_utf8(&text.0).unwrap_or_default();
                let token = Token::parse(Kind::Refresh, text);
                let attempt = <[u8; 16]>::try_from(&refresh.attempt[..]).map(Attempt::new);
                crypto::wipe(&mut refresh.attempt);
                let attempt = attempt.map_err(|_| Answer::invalid())?;
                // One that no session can have is not worth a look, but counts.
                let token = token.ok_or_else(Answer::wrong_token)?;
                let session = token.session();
                if let Some(wait) = self.refreshes.take(session, now) {
                    return Err(Answer::wait(wait));
                }
                ticket.refresh = Some(session);
                Step::Database(Query::Refresh { token, attempt })
            }
            (Route::SignOut, Some(token)) => Step::Database(Query::SignOut(token)),
            (Route::ChangePassword, Some(token)) => {
                let change: ChangePassword = read(&asked.body)?;
                let old = Typed::new(change.old_password);
                let new = Chosen::new(change.new_password);
                let code = Given::new(change.code);
                let (Ok(old), Ok(new)) = (old, new) else {
                    return Err(Answer::invalid());
                };
                if check_device_name(&change.device).is_err() {
                    return Err(Answer::invalid());
                }
                let then = Then::Change {
                    new,
                    code,
                    device: change.device,
                };
                self.with_old_password(&mut ticket, token, old, then, now)?
            }
            (Route::NewAuthenticator, Some(token)) => {
                let new: NewAuthenticator = read(&asked.body)?;
                let old = Typed::new(new.password).map_err(|_| Answer::invalid())?;
                self.with_old_password(&mut ticket, token, old, Then::NewAuthenticator, now)?
            }
            (Route::ConfirmAuthenticator, Some(token)) => {
                let confirm: ConfirmAuthenticator = read(&asked.body)?;
                let code = Given::new(confirm.code);
                Step::Database(Query::ConfirmAuthenticator { token, code })
            }
            (Route::RemoveAuthenticator, Some(token)) => {
                let remove: RemoveAuthenticator = read(&asked.body)?;
                let (old, code) = (Typed::new(remove.password), Given::new(remove.code));
                let old = old.map_err(|_| Answer::invalid())?;
                let then = Then::RemoveAuthenticator(code);
                self.with_old_password(&mut ticket, token, old, then, now)?
            }
            (Route::Channels, Some(token)) => Step::Database(Query::Channels(token)),
            (
                Route::Messages {
                    channel,
                    before,
                    most,
                },
                Some(token),
            ) => Step::Database(Query::Messages {
                token,
                channel,
                before,
                most,
            }),
            (Route::Search, Some(token)) => Step::Database(Query::Search {
                token,
                user: None,
                search: read(&asked.body)?,
            }),
            (Route::Me, Some(token)) => Step::Database(Query::Manage(token, Manage::Me)),
            (Route::NewChannel, Some(token)) => {
                let NewChannel { name } = read(&asked.body)?;
                Step::Database(Query::Manage(token, Manage::NewChannel(name)))
            }
            (Route::Members { channel }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::Members { channel }))
            }
            (Route::NewMember { channel }, Some(token)) => {
                let name = member_name(&asked.body)?;
                Step::Database(Query::Manage(token, Manage::NewMember { channel, name }))
            }
            (Route::RemoveMember { channel, member }, Some(token)) => {
                let remove = Manage::RemoveMember { channel, member };
                Step::Database(Query::Manage(token, remove))
            }
            (Route::DeleteMessage { channel, message }, Some(token)) => {
                let delete = Manage::DeleteMessage { channel, message };
                Step::Database(Query::Manage(token, delete))
            }
            (
                Route::React {
                    channel,
                    message,
                    emoji,
                    add,
                },
                Some(token),
            ) => Step::Database(Query::React {
                token,
                user: None,
                react: React {
                    channel,
                    message,
                    emoji,
                    add,
                },
            }),
            (Route::RemoveUser { user }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::RemoveUser(user)))
            }
            (Route::Bans, Some(token)) => Step::Database(Query::Manage(token, Manage::Bans)),
            (Route::Ban { user }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::Ban(user)))
            }
            (Route::LetBack { user }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::LetBack(user)))
            }
            (Route::Record { before, most }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::Record { before, most }))
            }
            (Route::Invites, Some(token)) => Step::Database(Query::Manage(token, Manage::Invites)),
            (Route::NewInvite, Some(token)) => {
                let new: NewInvite = read(&asked.body)?;
                // What does not fit is too much in any case, and is refused there.
                let fitting = |number: u32| i32::try_from(number).unwrap_or(i32::MAX);
                let channels = new.channels.iter().map(|channel| channel.id.cast_signed());
                let new = Manage::NewInvite {
                    accounts: fitting(new.accounts),
                    days: fitting(new.days),
                    channels: channels.collect(),
                };
                Step::Database(Query::Manage(token, new))
            }
            (Route::RemoveInvite { id }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::RemoveInvite(id)))
            }
            (Route::Roles, Some(token)) => Step::Database(Query::Manage(token, Manage::Roles)),
            (Route::NewRole, Some(token)) => {
                let NewRole { name, permissions } = read(&asked.body)?;
                let permissions = Permissions::from_bits_retain(permissions);
                let new = Manage::NewRole { name, permissions };
                Step::Database(Query::Manage(token, new))
            }
            (Route::ChangeRole { role }, Some(token)) => {
                let NewRole { name, permissions } = read(&asked.body)?;
                let change = Manage::ChangeRole {
                    role,
                    name,
                    permissions: Permissions::from_bits_retain(permissions),
                };
                Step::Database(Query::Manage(token, change))
            }
            (Route::RemoveRole { role }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::RemoveRole(role)))
            }
            (Route::RoleMembers { role }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::RoleMembers(role)))
            }
            (Route::GiveRole { role }, Some(token)) => {
                let name = member_name(&asked.body)?;
                Step::Database(Query::Manage(token, Manage::GiveRole { role, name }))
            }
            (Route::TakeRole { role, member }, Some(token)) => {
                Step::Database(Query::Manage(token, Manage::TakeRole { role, member }))
            }
            (Route::NewFile, Some(token)) => {
                let new = read(&asked.body)?;
                let room = self.rules.room;
                Step::Database(Query::NewFile { token, new, room })
            }
            (Route::GiveUpFile { file }, Some(token)) => {
                Step::Database(Query::GiveUpFile { token, file })
            }
            (Route::AddPiece { file, number }, Some(token)) => {
                let content = Content {
                    bytes: std::mem::take(&mut asked.body),
                    _counted: asked.counted.take(),
                };
                Step::Database(Query::AddPiece {
                    token,
                    file,
                    number,
                    content,
                })
            }
            (Route::Piece { file, number }, Some(token)) => Step::Database(Query::Piece {
                token,
                file,
                number,
            }),
            // They were not let in without one.
            (_, None) => return Err(Answer::unauthorized()),
        };
        Ok((ticket, step))
    }

    fn with_old_password(
        &mut self,
        ticket: &mut Ticket,
        token: Token,
        old: Typed,
        then: Then,
        now: Instant,
    ) -> Result<Step, Answer> {
        let session = token.session();
        if let Some(wait) = self.old_passwords.take(session, now) {
            return Err(Answer::wait(wait));
        }
        ticket.session = Some(session);
        Ok(Step::Database(Query::OldPassword { token, old, then }))
    }

    /// Lines a request up for the database. It is given back if too many wait.
    pub(crate) fn wait_for_database(
        &mut self,
        connection: C,
        ticket: Ticket,
        query: Query,
    ) -> Result<(), (C, Ticket)> {
        let mut waiting = self.waiting.iter().map(|(.., query)| query.searcher());
        let is_full = self.waiting.len() >= WAITING
            || (query.searcher().is_some()
                && waiting.by_ref().flatten().count() >= SEARCHES_WAITING);
        if is_full {
            return Err((connection, ticket));
        }
        self.waiting.push_back((connection, ticket, query));
        Ok(())
    }

    /// The next request that the database may have. Of each user it looks for one thing at a time, so
    /// nobody takes all the searches.
    pub(crate) fn next(&mut self) -> Option<(C, Ticket, Query)> {
        if self.running >= RUNNING {
            return None;
        }
        let searching = &self.searching;
        let may = |query: &Query| {
            query
                .searcher()
                .is_none_or(|user| searching.len() < SEARCHING && !searching.contains(&user))
        };
        let place = self.waiting.iter().position(|(.., query)| may(query))?;
        let (connection, mut ticket, query) = self.waiting.remove(place)?;
        self.running += 1;
        ticket.searches = query.searcher();
        self.searching.extend(ticket.searches);
        Some((connection, ticket, query))
    }

    /// The database is done with one.
    pub(crate) fn done(&mut self, ticket: &mut Ticket) {
        self.running -= 1;
        if let Some(user) = ticket.searches.take() {
            self.searching.retain(|searching| *searching != user);
        }
    }

    /// The request is done.
    pub(crate) fn finish(&mut self, ticket: &Ticket, answer: &Answer) {
        self.leave(ticket.place);
        if ticket.token && !answer.wrong_token {
            self.token_was_not_wrong(ticket.place);
        }
        if answer.right || answer.failed {
            if let Some(name) = &ticket.name {
                self.names.give_back(name);
                self.from.give_back(&ticket.place);
            }
            if let Some(session) = &ticket.session {
                self.old_passwords.give_back(session);
            }
        }
        if answer.failed {
            if ticket.new_user {
                self.new_users.give_back(&ticket.place);
            }
            if let Some(user) = &ticket.user {
                self.right.give_back(user);
            }
            if let Some(session) = &ticket.refresh {
                self.refreshes.give_back(session);
            }
        }
    }
}

/// What a request is for, and the methods that its path takes.
fn route(request: &Request<'_>) -> Result<(Route, &'static str), Answer> {
    let not_found = || Answer::error(Status::NOT_FOUND, ErrorCode::NOT_ALLOWED, None);
    let path = request.path.strip_prefix("/v1/").ok_or_else(not_found)?;
    let parts: Vec<&str> = path.split('/').collect();
    let id = |text| number(text).ok_or_else(not_found);
    let posts = request.method == "POST";
    Ok(match parts[..] {
        ["accounts"] => (Route::SignUp, "POST"),
        ["sessions"] => (Route::SignIn, "POST"),
        ["sessions", "refresh"] => (Route::Refresh, "POST"),
        ["sessions", "current"] => (Route::SignOut, "DELETE"),
        ["password"] => (Route::ChangePassword, "POST"),
        ["authenticator"] => (Route::NewAuthenticator, "POST"),
        ["authenticator", "confirm"] => (Route::ConfirmAuthenticator, "POST"),
        ["authenticator", "remove"] => (Route::RemoveAuthenticator, "POST"),
        ["search"] => (Route::Search, "POST"),
        ["me"] => (Route::Me, "GET"),
        ["channels"] if posts => (Route::NewChannel, "GET, POST"),
        ["channels"] => (Route::Channels, "GET, POST"),
        ["channels", channel, "messages"] => {
            let (channel, (before, most)) = (id(channel)?, page(request.query)?);
            let route = Route::Messages {
                channel,
                before,
                most,
            };
            (route, "GET")
        }
        ["channels", channel, "messages", message] => {
            let (channel, message) = (id(channel)?, id(message)?);
            (Route::DeleteMessage { channel, message }, "DELETE")
        }
        ["channels", channel, "messages", message, "reactions", emoji] => {
            let (channel, message) = (id(channel)?, id(message)?);
            let emoji = Emoji::from_path(emoji)
                .ok_or_else(|| Answer::error(Status::BAD_REQUEST, ErrorCode::INVALID, None))?;
            let route = Route::React {
                channel,
                message,
                emoji,
                add: request.method == "PUT",
            };
            (route, "PUT, DELETE")
        }
        ["users", user] => (Route::RemoveUser { user: id(user)? }, "DELETE"),
        ["bans"] => (Route::Bans, "GET"),
        ["bans", user] => {
            let user = id(user)?;
            let route = if request.method == "PUT" {
                Route::Ban { user }
            } else {
                Route::LetBack { user }
            };
            (route, "PUT, DELETE")
        }
        ["files"] => (Route::NewFile, "POST"),
        ["files", file] => (Route::GiveUpFile { file: id(file)? }, "DELETE"),
        ["files", file, "pieces", piece] => {
            let (file, number) = (id(file)?, id(piece)?);
            let route = if request.method == "PUT" {
                Route::AddPiece { file, number }
            } else {
                Route::Piece { file, number }
            };
            (route, "GET, PUT")
        }
        ["record"] => {
            let (before, most) = page(request.query)?;
            (Route::Record { before, most }, "GET")
        }
        ["channels", channel, "members"] => {
            let channel = id(channel)?;
            let route = if posts {
                Route::NewMember { channel }
            } else {
                Route::Members { channel }
            };
            (route, "GET, POST")
        }
        ["channels", channel, "members", member] => {
            let (channel, member) = (id(channel)?, id(member)?);
            (Route::RemoveMember { channel, member }, "DELETE")
        }
        ["invites"] if posts => (Route::NewInvite, "GET, POST"),
        ["invites"] => (Route::Invites, "GET, POST"),
        ["invites", invite] => (Route::RemoveInvite { id: id(invite)? }, "DELETE"),
        ["roles"] if posts => (Route::NewRole, "GET, POST"),
        ["roles"] => (Route::Roles, "GET, POST"),
        ["roles", role] => {
            let role = id(role)?;
            let route = if request.method == "PUT" {
                Route::ChangeRole { role }
            } else {
                Route::RemoveRole { role }
            };
            (route, "PUT, DELETE")
        }
        ["roles", role, "members"] => {
            let role = id(role)?;
            let route = if posts {
                Route::GiveRole { role }
            } else {
                Route::RoleMembers { role }
            };
            (route, "GET, POST")
        }
        ["roles", role, "members", member] => {
            let (role, member) = (id(role)?, id(member)?);
            (Route::TakeRole { role, member }, "DELETE")
        }
        _ => return Err(not_found()),
    })
}

/// The name in a request to take someone in, if it can be a user's.
fn member_name(body: &[u8]) -> Result<String, Answer> {
    let NewMember { name } = read(body)?;
    check_user_name(&name).map_err(|_| Answer::invalid())?;
    Ok(name)
}

/// Which page of a channel's history is asked for.
fn page(query: Option<&str>) -> Result<(i64, u32), Answer> {
    let (mut before, mut most) = (i64::MAX, PAGE);
    for pair in query.unwrap_or("").split('&') {
        // Others are for a newer server.
        match pair.split_once('=') {
            Some(("before", value)) => {
                before = number(value).ok_or_else(Answer::invalid)?;
            }
            Some(("limit", value)) => {
                let value = number(value).ok_or_else(Answer::invalid)?;
                most = value.clamp(1, i64::from(LONGEST_PAGE)) as u32;
            }
            _ => {}
        }
    }
    Ok((before, most))
}

/// A number with nothing but digits.
fn number(text: &str) -> Option<i64> {
    let plain = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

fn is_of_type(fields: &Fields<'_>, wanted: &str) -> bool {
    let kind = fields.get("content-type").unwrap_or("");
    let kind = kind.split(';').next().unwrap_or("");
    kind.trim().eq_ignore_ascii_case(wanted)
}

/// The access token of a request (RFC 6750 §2.1).
pub(crate) fn bearer(fields: &Fields<'_>) -> Option<Token> {
    Token::parse(Kind::Access, credentials(fields)?)
}

/// What the request brings as its bearer token.
pub(crate) fn credentials<'a>(fields: &Fields<'a>) -> Option<&'a str> {
    let (scheme, token) = fields.get("authorization")?.split_once(' ')?;
    let is_bearer = scheme.eq_ignore_ascii_case("bearer");
    is_bearer.then(|| token.trim_start_matches(' '))
}

fn read<M: Message>(body: &[u8]) -> Result<M, Answer> {
    M::decode(body).map_err(|_| Answer::invalid())
}

/// What follows from a check of a password.
pub(crate) fn checked(
    user: Option<(i64, Stored)>,
    then: Then,
    result: Result<Checked, crypto::Error>,
) -> Step {
    let (user, stored, renewed) = match (result, user) {
        (Ok(Checked::Right { renewed }), Some((user, stored))) => (user, stored, renewed),
        (Ok(_), _) => {
            return Step::Answer(match then {
                Then::Begin { .. } => Answer::unauthorized(),
                // The token is good, so the client is not to throw it away.
                Then::Change { .. } | Then::NewAuthenticator | Then::RemoveAuthenticator(_) => {
                    Answer::error(Status::FORBIDDEN, ErrorCode::NOT_ALLOWED, None)
                }
            });
        }
        (Err(_), _) => return Step::Answer(Answer::failed()),
    };
    match then {
        Then::Begin { code, device } => Step::Database(Query::Begin {
            user,
            checked: stored,
            renewed,
            code,
            device,
        }),
        Then::Change { new, code, device } => Step::Hash {
            password: new,
            then: Store::Change {
                user,
                checked: stored,
                code,
                device,
            },
        },
        Then::NewAuthenticator => Step::Database(Query::NewAuthenticator {
            user,
            checked: stored,
        }),
        Then::RemoveAuthenticator(code) => Step::Database(Query::RemoveAuthenticator {
            user,
            checked: stored,
            code,
        }),
    }
}

/// What follows once a new password is hashed.
pub(crate) fn hashed(then: Store, result: Result<Stored, crypto::Error>) -> Step {
    let Ok(new) = result else {
        return Step::Answer(Answer::failed());
    };
    Step::Database(match then {
        Store::Create {
            name,
            device,
            invite,
        } => Query::Create {
            name,
            invite,
            password: new,
            device,
        },
        Store::Change {
            user,
            checked,
            code,
            device,
        } => Query::Change {
            user,
            checked,
            new,
            code,
            device,
        },
    })
}

/// Does what the database is to do.
pub(crate) fn perform(query: Query, database: &mut Connection) -> Step {
    step(query, database).unwrap_or_else(Step::Answer)
}

/// The user of a token, or how the request is refused.
fn user_of(database: &mut Connection, token: &Token) -> Result<i64, Answer> {
    match account::user_of(database, token) {
        Ok(access) => Ok(access.user),
        Err(AccountError::Refused) => Err(Answer::wrong_token()),
        Err(_) => Err(Answer::failed()),
    }
}

fn step(query: Query, database: &mut Connection) -> Result<Step, Answer> {
    let answer = match query {
        Query::Invited { password, then } => {
            if let Store::Create {
                invite: Some(code), ..
            } = &then
                && !invite::holds(database, code).map_err(|_| Answer::failed())?
            {
                return Err(Answer::wrong_invite());
            }
            return Ok(Step::Hash { password, then });
        }
        Query::PasswordOf {
            name,
            password,
            code,
            device,
        } => {
            let user = account::password_of(database, &name).map_err(|_| Answer::failed())?;
            return Ok(Step::Check {
                user,
                password,
                then: Then::Begin { code, device },
            });
        }
        Query::OldPassword { token, old, then } => {
            let user = user_of(database, &token)?;
            let stored = account::password_of_user(database, user);
            let stored = stored.map_err(|_| Answer::failed())?;
            return Ok(Step::Check {
                user: Some((user, stored)),
                password: old,
                then,
            });
        }
        Query::Begin {
            user,
            checked,
            renewed,
            code,
            device,
        } => {
            let renewed = renewed.as_ref();
            let begun = account::sign_in(database, user, &checked, renewed, &code, &device);
            begun_or_not(user, begun)
        }
        Query::NewAuthenticator { user, checked } => {
            match authenticator::begin(database, user, &checked) {
                Ok(secret) => {
                    let secret = secret.text().to_owned();
                    let made = Authenticator { secret };
                    let body = made.encode();
                    drop(Secret(made.secret.into_bytes()));
                    Answer {
                        right: true,
                        ..Answer::new(Status::OK, body)
                    }
                }
                Err(error) => not_let_in(&error).unwrap_or_else(Answer::failed),
            }
        }
        Query::ConfirmAuthenticator { token, code } => {
            let user = user_of(database, &token)?;
            match authenticator::turn_on(database, user, &code) {
                Ok(codes) => {
                    let codes = codes.iter().map(|code| RecoveryCode {
                        code: code.text().to_owned(),
                    });
                    let made = RecoveryCodes {
                        codes: codes.collect(),
                    };
                    let body = made.encode();
                    for code in made.codes {
                        drop(Secret(code.code.into_bytes()));
                    }
                    Answer::new(Status::OK, body)
                }
                Err(AccountError::Refused) => {
                    Answer::error(Status::FORBIDDEN, ErrorCode::NOT_ALLOWED, None)
                }
                Err(error) => not_let_in(&error).unwrap_or_else(Answer::failed),
            }
        }
        Query::RemoveAuthenticator {
            user,
            checked,
            code,
        } => match authenticator::turn_off(database, user, &checked, &code) {
            Ok(()) => Answer {
                right: true,
                ..Answer::done()
            },
            Err(error) => not_let_in(&error).unwrap_or_else(Answer::failed),
        },
        Query::Create {
            name,
            password,
            device,
            invite,
        } => match account::sign_up(database, &name, &password, &device, invite.as_ref()) {
            Ok(begun) => Answer::tokens(&begun.tokens),
            Err(AccountError::NameTaken) => {
                Answer::error(Status::CONFLICT, ErrorCode::NAME_TAKEN, None)
            }
            // Someone else used it up meanwhile.
            Err(AccountError::Invite) => Answer::wrong_invite(),
            Err(_) => Answer::failed(),
        },
        Query::Change {
            user,
            checked,
            new,
            code,
            device,
        } => {
            let begun = account::change_password(database, user, &checked, &new, &code, &device);
            begun_or_not(user, begun)
        }
        Query::Refresh { token, attempt } => {
            let session = token.session();
            match account::refresh(database, &token, &attempt) {
                Ok(tokens) => Answer::tokens(&tokens),
                Err(AccountError::Refused) => Answer::wrong_token(),
                Err(AccountError::Reused(session)) => Answer {
                    ended: vec![session],
                    ..Answer::wrong_token()
                },
                // The client asks again, with the same attempt. If the token was used before, the
                // session may be over.
                Err(_) => Answer {
                    doubtful: Some(session),
                    ..Answer::failed()
                },
            }
        }
        Query::SignOut(token) => {
            let user = user_of(database, &token)?;
            match account::sign_out(database, token.session()) {
                Ok(_) => Answer {
                    ended: vec![token.session()],
                    ..Answer::done()
                },
                Err(_) => Answer::failed_for(user),
            }
        }
        Query::Channels(token) => {
            let user = user_of(database, &token)?;
            let channels = store::channel_names(database, user).map_err(|_| Answer::failed())?;
            let channels = channels.into_iter().map(|(id, name)| Channel {
                id: id.cast_unsigned(),
                name,
            });
            let channels = channels.collect();
            Answer::new(Status::OK, Channels { channels }.encode())
        }
        Query::Messages {
            token,
            channel,
            before,
            most,
        } => {
            let user = user_of(database, &token)?;
            // One more than asked for tells whether there are older ones.
            let messages = store::messages_before(database, user, channel, before, most + 1);
            let page = messages.and_then(|messages| {
                let mut page = history(messages, most);
                add_reactions(database, user, channel, &mut page)?;
                Ok(page)
            });
            match page {
                Ok(page) => Answer::new(Status::OK, page.encode()),
                Err(StoreError::NotAllowed) => {
                    Answer::error(Status::NOT_FOUND, ErrorCode::NOT_ALLOWED, None)
                }
                Err(_) => Answer::failed(),
            }
        }
        Query::Manage(token, what) => {
            let user = user_of(database, &token)?;
            run(database, user, what)
        }
        Query::NewFile { token, new, room } => {
            let user = user_of(database, &token)?;
            let upload_id = <[u8; 16]>::try_from(&new.upload_id[..]);
            let upload_id = upload_id.map_err(|_| Answer::invalid())?;
            match file::begin(database, user, upload_id, &new.name, new.bytes, room) {
                Ok(upload) => {
                    let upload = Upload {
                        file_id: upload.file.cast_unsigned(),
                        pieces: upload.pieces.cast_unsigned(),
                    };
                    Answer::new(Status::OK, upload.encode())
                }
                Err(error) => no_file(&error),
            }
        }
        Query::GiveUpFile { token, file } => {
            let user = user_of(database, &token)?;
            match file::give_up(database, user, file) {
                Ok(()) => Answer::done(),
                Err(error) => no_file(&error),
            }
        }
        Query::AddPiece {
            token,
            file,
            number,
            content,
        } => {
            let user = user_of(database, &token)?;
            match file::add_piece(database, user, file, number, &content.bytes) {
                Ok(()) => Answer::done(),
                Err(error) => no_file(&error),
            }
        }
        Query::Piece {
            token,
            file,
            number,
        } => {
            let user = user_of(database, &token)?;
            match file::piece(database, user, file, number) {
                Ok(content) => Answer {
                    is_piece: true,
                    ..Answer::new(Status::OK, content)
                },
                Err(error) => no_file(&error),
            }
        }
        Query::React { token, user, react } => {
            let is_counted = user.is_some();
            // The token may have ended since.
            let user = user_of(database, &token)?;
            if !is_counted {
                let user = Some(user);
                return Ok(Step::Database(Query::React { token, user, react }));
            }
            run(database, user, Manage::React(react))
        }
        Query::Search {
            token,
            user,
            search,
        } => {
            let is_counted = user.is_some();
            let user = user_of(database, &token)?;
            // What cannot be found costs the user nothing.
            let query = words::Query::new(&search.text).map_err(|_| Answer::invalid())?;
            if !is_counted {
                let user = Some(user);
                return Ok(Step::Database(Query::Search {
                    token,
                    user,
                    search,
                }));
            }
            let channel = search.channel_id.cast_signed();
            let channel = (channel != 0).then_some(channel);
            let before = search.before.map(place_of);
            // One more than there is room for tells whether there are others.
            match search::find(database, user, &query, channel, before, FOUND + 1) {
                Ok(found) => Answer::new(Status::OK, found_messages(found).encode()),
                Err(StoreError::NotAllowed) => {
                    Answer::error(Status::NOT_FOUND, ErrorCode::NOT_ALLOWED, None)
                }
                Err(_) => Answer::failed(),
            }
        }
    };
    Ok(Step::Answer(answer))
}

/// What the gateway has to hear of something that writes an event if it changes anything.
fn to_tell(channel: i64, done: &Result<Option<Event>, ManageError>) -> Option<Logged> {
    let event = match done {
        Ok(None) => return None,
        Ok(event) => event.clone(),
        Err(ManageError::Database(_)) => None,
        Err(_) => return None,
    };
    Some(Logged { channel, event })
}

/// Does something for a user who runs the server.
fn run(database: &mut Connection, user: i64, what: Manage) -> Answer {
    // The gateway is told at once, and does not have to wait until someone looks for the note.
    let mut changed = None;
    let mut logged = None;
    let answer = match what {
        Manage::Me => manage::me(database, user).map(|me| {
            let me = Me {
                user_id: user.cast_unsigned(),
                name: me.name,
                permissions: me.permissions.bits(),
                has_authenticator: me.has_authenticator,
            };
            Answer::new(Status::OK, me.encode())
        }),
        Manage::NewChannel(name) => manage::create_channel(database, user, &name, &mut changed)
            .map(|id| {
                let id = id.cast_unsigned();
                Answer::new(Status::OK, Channel { id, name }.encode())
            }),
        Manage::Members { channel } => {
            manage::members(database, user, channel).map(Answer::members)
        }
        Manage::NewMember { channel, name } => {
            manage::add_member(database, user, channel, &name, &mut changed).map(|_| Answer::done())
        }
        Manage::RemoveMember { channel, member } => {
            manage::remove_member(database, user, channel, member, &mut changed)
                .map(|_| Answer::done())
        }
        Manage::DeleteMessage { channel, message } => {
            let done = manage::delete_message(database, user, channel, message);
            let done = done.map(|event| Some(store::deletion(channel, event?, message)));
            logged = to_tell(channel, &done);
            done.map(|_| Answer::done())
        }
        Manage::React(React {
            channel,
            message,
            emoji,
            add,
        }) => {
            let done = manage::react(database, user, channel, message, emoji, add);
            logged = to_tell(channel, &done);
            done.map(|_| Answer::done())
        }
        Manage::RemoveUser(member) => {
            users::remove(database, user, member, &mut changed).map(|()| Answer::done())
        }
        Manage::Bans => users::bans(database, user).map(|(bans, more)| {
            let bans = bans.into_iter().map(|ban| Ban {
                user_id: ban.user.cast_unsigned(),
                name: ban.name,
                at_ms: ban.at_ms,
                by: ban.by.unwrap_or_default(),
            });
            let bans = bans.collect();
            Answer::new(Status::OK, Bans { bans, more }.encode())
        }),
        Manage::Ban(member) => {
            users::ban(database, user, member, &mut changed).map(|_| Answer::done())
        }
        Manage::LetBack(member) => users::let_back(database, user, member).map(|_| Answer::done()),
        Manage::Record { before, most } => {
            // One more than asked for tells whether there are older ones.
            users::record(database, user, before, most + 1)
                .map(|entries| Answer::new(Status::OK, record(entries, most).encode()))
        }
        Manage::Invites => manage::invites(database, user).map(|invites| {
            let invites = invites.into_iter().map(|invite| Invite {
                id: invite.id.cast_unsigned(),
                accounts_left: invite.uses_left.cast_unsigned(),
                until_ms: invite.until_ms,
                channels: (invite.channels.iter())
                    .map(|id| ChannelId {
                        id: id.cast_unsigned(),
                    })
                    .collect(),
                made_by: invite.made_by.unwrap_or_default(),
                holds: invite.holds,
            });
            let invites = invites.collect();
            Answer::new(Status::OK, Invites { invites }.encode())
        }),
        Manage::NewInvite {
            accounts,
            days,
            channels,
        } => manage::create_invite(database, user, accounts, days, &channels).map(|(id, code)| {
            let made = MadeInvite {
                id: id.cast_unsigned(),
                code: code.text(),
            };
            let body = made.encode();
            drop(Secret(made.code.into_bytes()));
            Answer::new(Status::OK, body)
        }),
        Manage::RemoveInvite(id) => {
            manage::remove_invite(database, user, id).map(|()| Answer::done())
        }
        Manage::Roles => roles::list(database, user).map(|roles| {
            let roles = roles.into_iter().map(|role| Role {
                id: role.id.cast_unsigned(),
                name: role.name,
                permissions: role.permissions.bits(),
                is_everyone: role.is_everyone,
                users: role.users.cast_unsigned(),
            });
            let roles = roles.collect();
            Answer::new(Status::OK, Roles { roles }.encode())
        }),
        Manage::NewRole { name, permissions } => roles::create(database, user, &name, permissions)
            .map(|id| {
                let role = Role {
                    id: id.cast_unsigned(),
                    name,
                    permissions: permissions.bits(),
                    ..Role::default()
                };
                Answer::new(Status::OK, role.encode())
            }),
        Manage::ChangeRole {
            role,
            name,
            permissions,
        } => roles::change(database, user, role, &name, permissions).map(|()| Answer::done()),
        Manage::RemoveRole(role) => roles::remove(database, user, role).map(|()| Answer::done()),
        Manage::RoleMembers(role) => roles::members(database, user, role).map(Answer::members),
        Manage::GiveRole { role, name } => {
            roles::give(database, user, role, &name).map(|_| Answer::done())
        }
        Manage::TakeRole { role, member } => {
            roles::take(database, user, role, member).map(|_| Answer::done())
        }
    };
    let answer = answer.unwrap_or_else(|error| not_managed(&error));
    Answer {
        changed: match logged {
            Some(logged) => Some(Changed::Log(Box::new(logged))),
            None => changed.map(Changed::User),
        },
        ..answer
    }
}

fn no_file(error: &FileError) -> Answer {
    let (status, code) = match error {
        FileError::NotAllowed => (Status::NOT_FOUND, ErrorCode::NOT_ALLOWED),
        FileError::NoRole => (Status::FORBIDDEN, ErrorCode::NOT_ALLOWED),
        FileError::TooLong => (Status::CONTENT_TOO_LARGE, ErrorCode::TOO_LONG),
        FileError::TooMany => (Status::CONFLICT, ErrorCode::TOO_MANY),
        FileError::NoRoom => (Status::CONFLICT, ErrorCode::NO_ROOM),
        FileError::Invalid => return Answer::invalid(),
        FileError::Database(_) => return Answer::failed(),
    };
    Answer::error(status, code, None)
}

fn not_managed(error: &ManageError) -> Answer {
    let (status, code) = match error {
        ManageError::NoRole => (Status::FORBIDDEN, ErrorCode::NOT_ALLOWED),
        ManageError::NotThere => (Status::NOT_FOUND, ErrorCode::NOT_ALLOWED),
        ManageError::NoUser => (Status::NOT_FOUND, ErrorCode::NO_SUCH_USER),
        ManageError::TooMany => (Status::CONFLICT, ErrorCode::TOO_MANY),
        ManageError::NameTaken => (Status::CONFLICT, ErrorCode::NAME_TAKEN),
        ManageError::Invite(InviteError::Crypto(_)) | ManageError::Database(_) => {
            return Answer::failed();
        }
        ManageError::ChannelName(_) | ManageError::Invite(_) | ManageError::Role(_) => {
            return Answer::invalid();
        }
    };
    Answer::error(status, code, None)
}

fn begun_or_not(user: i64, begun: Result<account::Begun, AccountError>) -> Answer {
    match begun {
        Ok(begun) => Answer {
            ended: begun.ended,
            right: true,
            ..Answer::tokens(&begun.tokens)
        },
        // Someone was faster. The client tries again, with what is stored now.
        Err(AccountError::Changed) => Answer::failed(),
        Err(error) => not_let_in(&error).unwrap_or_else(|| Answer::failed_for(user)),
    }
}

/// What someone hears whose password was right, if that is not enough. A wrong code counts like a
/// wrong password.
fn not_let_in(error: &AccountError) -> Option<Answer> {
    let (code, right) = match error {
        AccountError::Banned => (ErrorCode::BANNED, true),
        AccountError::HasAuthenticator => (ErrorCode::HAS_AUTHENTICATOR, true),
        AccountError::Code(Refusal::Needed) => (ErrorCode::CODE_NEEDED, true),
        AccountError::Code(Refusal::Wrong) => (ErrorCode::CODE_WRONG, false),
        AccountError::Code(Refusal::Paused) => (ErrorCode::CODES_PAUSED, false),
        _ => return None,
    };
    Some(Answer {
        right,
        ..Answer::error(Status::FORBIDDEN, code, None)
    })
}

fn record(mut entries: Vec<record::Entry>, most: u32) -> Record {
    let more = entries.len() > most as usize;
    entries.truncate(most as usize);
    let entries = entries.into_iter().map(|entry| {
        let (channel, channel_name) = entry.channel.unwrap_or_default();
        Entry {
            id: entry.id.cast_unsigned(),
            at_ms: entry.at_ms,
            by: entry.by.unwrap_or_default(),
            act: entry.act,
            user_id: entry.user.cast_unsigned(),
            name: entry.name,
            channel_id: channel.cast_unsigned(),
            channel_name,
            message: entry.message.unwrap_or_default().cast_unsigned(),
            role_name: entry.role.unwrap_or_default(),
        }
    });
    Record {
        entries: entries.collect(),
        more,
    }
}

/// The place in the time and in the channels that a page of what was found begins before.
fn place_of(place: FoundPlace) -> search::Place {
    let time = Duration::from_micros(place.created_at_us).min(search::LAST_TIME);
    let time = SystemTime::UNIX_EPOCH + time;
    let (channel, sequence) = (place.channel_id, place.sequence);
    (time, channel.cast_signed(), sequence.cast_signed())
}

fn found_messages(mut found: Vec<search::Found>) -> FoundMessages {
    let fit = fitting(found.iter().map(|it| &it.message), FOUND);
    let more = fit < found.len();
    found.truncate(fit);
    let next = found.last().filter(|_| more).and_then(|last| {
        let (time, channel, sequence) = last.place;
        // A clock that was so wrong has no place to go on from, or that would be the same for ever.
        let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        Some(FoundPlace {
            created_at_us: since.as_micros() as u64,
            channel_id: channel.cast_unsigned(),
            sequence: sequence.cast_unsigned(),
        })
    });
    let messages = found.into_iter().map(|it| {
        let (_, channel, sequence) = it.place;
        FoundMessage {
            channel_id: channel.cast_unsigned(),
            message: Some(history_message(sequence, it.message)),
        }
    });
    FoundMessages {
        messages: messages.collect(),
        next,
    }
}

/// How many of the messages go into an answer: at most `most`, and not too many bytes, but at least
/// one.
fn fitting<'a>(messages: impl Iterator<Item = &'a MessageCreated>, most: u32) -> usize {
    let mut bytes = 0;
    messages
        .take(most as usize)
        .take_while(|message| {
            let first = bytes == 0;
            bytes += message.content.len();
            bytes += message
                .files
                .iter()
                .map(|file| file.name.len())
                .sum::<usize>();
            first || bytes <= PAGE_BYTES
        })
        .count()
}

fn history(mut messages: Vec<(i64, MessageCreated)>, most: u32) -> Messages {
    let fit = fitting(messages.iter().map(|(_, message)| message), most);
    let more = fit < messages.len();
    messages.truncate(fit);
    let messages = messages
        .into_iter()
        .map(|(sequence, message)| history_message(sequence, message));
    Messages {
        messages: messages.collect(),
        more,
    }
}

/// Without reactions.
fn history_message(sequence: i64, message: MessageCreated) -> HistoryMessage {
    HistoryMessage {
        sequence: sequence.cast_unsigned(),
        author_id: message.author_id,
        created_at_ms: message.created_at_ms,
        content: message.content,
        send_id: message.send_id,
        author_name: message.author_name,
        reply_to: message.reply_to,
        reactions: Vec::new(),
        files: message.files,
    }
}

/// They are read after the messages, and so are newer. That does no harm: what changes them comes to
/// the client as an event too, and says how it is then.
fn add_reactions(
    database: &mut Connection,
    user: i64,
    channel: i64,
    page: &mut Messages,
) -> Result<(), StoreError> {
    let messages = &mut page.messages;
    let (Some(last), Some(first)) = (messages.first(), messages.last()) else {
        return Ok(());
    };
    let between = (first.sequence.cast_signed(), last.sequence.cast_signed());
    for (message, reaction) in store::reactions(database, user, channel, between)? {
        // The newest is the first.
        let place = messages.binary_search_by(|m| message.cast_unsigned().cmp(&m.sequence));
        if let Ok(place) = place {
            messages[place].reactions.push(reaction);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use duydas_net::http::{self, Event};
    use duydas_proto::v1::File;

    const PEER: &str = "198.51.100.7:4000";

    /// Hands the head of a request to `test`.
    fn with<R>(head: &str, test: impl FnOnce(&Request<'_>) -> R) -> R {
        let mut http = http::Connection::new(http::Limits::default());
        let text = format!("{}\r\nHost: x\r\n\r\n", head.replace('\n', "\r\n"));
        let (_, event) = http.receive(text.as_bytes(), Instant::now()).expect("HTTP");
        let Some(Event::Request(request)) = event else {
            panic!("no request");
        };
        test(&request)
    }

    fn token(kind: char, n: u8) -> String {
        format!(
            "duydas_{kind}_{}{}",
            format!("{n:02x}").repeat(16),
            "00".repeat(32)
        )
    }

    fn body(web: &mut Web<u8>, route: Route, body: &impl Message, now: Instant) -> u16 {
        let asked = Asked {
            route,
            place: Place::V4(1),
            token: (route == Route::ChangePassword)
                .then(|| Token::parse(Kind::Access, &token('a', 1)).expect("one")),
            body: body.encode(),
            counted: None,
        };
        web.begin(asked, now)
            .map_or_else(|answer| answer.status.0, |_| 0)
    }

    fn sign_in(name: &str) -> SignIn {
        SignIn {
            name: name.to_owned(),
            password: "gizli".to_owned(),
            device: "x".to_owned(),
            ..SignIn::default()
        }
    }

    #[test]
    fn a_path_is_for_one_thing() {
        let of = |target: &str| {
            with(&format!("GET {target} HTTP/1.1"), |request| {
                route(request)
                    .map(|(route, _)| route)
                    .map_err(|a| a.status.0)
            })
        };
        let messages = |channel, before, most| {
            Ok(Route::Messages {
                channel,
                before,
                most,
            })
        };
        assert_eq!(of("/v1/channels"), Ok(Route::Channels));
        let (channel, member) = (7, 9);
        assert_eq!(of("/v1/me"), Ok(Route::Me));
        assert_eq!(of("/v1/channels/7/members"), Ok(Route::Members { channel }));
        let member = Route::RemoveMember { channel, member };
        assert_eq!(of("/v1/channels/7/members/9"), Ok(member));
        let message = Route::DeleteMessage {
            channel,
            message: 9,
        };
        assert_eq!(of("/v1/channels/7/messages/9"), Ok(message));
        assert_eq!(of("/v1/invites"), Ok(Route::Invites));
        assert_eq!(of("/v1/invites/3"), Ok(Route::RemoveInvite { id: 3 }));
        assert_eq!(of("/v1/roles"), Ok(Route::Roles));
        assert_eq!(of("/v1/roles/3"), Ok(Route::RemoveRole { role: 3 }));
        assert_eq!(
            of("/v1/roles/3/members"),
            Ok(Route::RoleMembers { role: 3 })
        );
        let member = Route::TakeRole { role: 3, member: 9 };
        assert_eq!(of("/v1/roles/3/members/9"), Ok(member));
        assert_eq!(of("/v1/files/4"), Ok(Route::GiveUpFile { file: 4 }));
        let piece = "/v1/files/4/pieces/0";
        assert_eq!(of(piece), Ok(Route::Piece { file: 4, number: 0 }));
        let put = with(&format!("PUT {piece} HTTP/1.1"), |request| {
            route(request).map_err(|answer| answer.status.0)
        });
        let piece = Route::AddPiece { file: 4, number: 0 };
        assert_eq!(put, Ok((piece, "GET, PUT")));
        for (path, wants, methods) in [
            ("/v1/channels", Route::NewChannel, "GET, POST"),
            (
                "/v1/channels/7/members",
                Route::NewMember { channel },
                "GET, POST",
            ),
            ("/v1/invites", Route::NewInvite, "GET, POST"),
            ("/v1/me", Route::Me, "GET"),
            ("/v1/roles", Route::NewRole, "GET, POST"),
            (
                "/v1/roles/3/members",
                Route::GiveRole { role: 3 },
                "GET, POST",
            ),
        ] {
            let found = with(&format!("POST {path} HTTP/1.1"), |request| {
                route(request).map_err(|answer| answer.status.0)
            });
            assert_eq!(found, Ok((wants, methods)));
        }
        assert_eq!(of("/v1/channels/7/messages"), messages(7, i64::MAX, 50));
        assert_eq!(of("/v1/channels/7/messages?"), messages(7, i64::MAX, 50));
        let far = "/v1/channels/7/messages?limit=99999999&x&before=9";
        assert_eq!(of(far), messages(7, 9, 100));
        for path in [
            "/",
            "/v1/channels/",
            "/v1/channels//messages",
            "/v1/channels/+7/messages",
            "/v1/channels/-7/messages",
            "/v1/channels/7/messages/",
            "/v1/channels/99999999999999999999/messages",
            "/V1/channels",
            "/v1",
            "/v1/me/",
            "/v1/channels/7",
            "/v1/channels/x/members",
            "/v1/channels/7/members/",
            "/v1/channels/7/members/-1",
            "/v1/invites/x",
            "/v1/invites/3/4",
            "/v1/files/x",
            "/v1/files/4/pieces",
            "/v1/files/4/pieces/-1",
            "/v1/files/x/pieces/1",
        ] {
            assert_eq!(of(path), Err(404), "{path}");
        }
        for query in [
            "before=",
            "limit=x",
            "before=1%30",
            "limit=99999999999999999999",
        ] {
            let path = format!("/v1/channels/7/messages?{query}");
            assert_eq!(of(&path), Err(400), "{query}");
        }
    }

    #[test]
    fn a_network_is_one_place() {
        let of = |address: &str| Place::new(address.parse().expect("an address"));
        assert_eq!(of("192.0.2.1"), of("::ffff:192.0.2.1"));
        assert_ne!(of("192.0.2.1"), of("192.0.2.2"));
        assert_eq!(of("2001:db8:1:2::1"), of("2001:db8:1:2:ffff::9"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
    }

    /// Only the proxy's own word counts, and only if there is one.
    #[test]
    fn a_client_cannot_say_where_it_is() {
        let peer = PEER.parse().expect("an address");
        let of = |fields: &str, behind_proxy: bool| {
            let rules = Rules {
                behind_proxy,
                ..Rules::default()
            };
            let web = Web::<u8>::new(rules);
            let head = format!("GET / HTTP/1.1{fields}");
            with(&head, |request| {
                let (place, notice) = web.place(peer, &request.fields);
                (place, notice.map(|notice| format!("{notice:?}")))
            })
        };
        let place = |address: &str| (Place::new(address.parse().expect("an address")), None);
        let here = Place::new(peer.ip());
        let said = "\nX-Forwarded-For: 10.0.0.1, 192.0.2.1";
        assert_eq!(of(said, false), (here, None));
        assert_eq!(of(said, true), place("192.0.2.1"));
        let twice = "\nX-Forwarded-For: 10.0.0.1\nx-forwarded-for: 2001:db8::1";
        assert_eq!(of(twice, true), place("2001:db8::1"));
        for (said, place) in [
            ("192.0.2.1:51234", place("192.0.2.1")),
            ("[2001:db8::1]:443", place("2001:db8::1")),
            ("[2001:db8::1]", place("2001:db8::1")),
        ] {
            let field = format!("\nX-Forwarded-For: {said}");
            assert_eq!(of(&field, true), place, "{said}");
        }
        for nothing in [
            "",
            "\nX-Forwarded-For: unknown",
            "\nX-Forwarded-For: 192.0.2.1,",
        ] {
            let notice = Some("NoAddress".to_owned());
            assert_eq!(of(nothing, true), (here, notice), "{nothing}");
        }
    }

    #[test]
    fn a_session_asks_only_so_often() {
        let mut web = Web::<u8>::new(Rules::default());
        let (here, now) = (Place::V4(1), Instant::now());
        let mut ask = |n: u8, now: Instant| {
            let head = format!(
                "GET /v1/channels HTTP/1.1\nAuthorization: bearer {}",
                token('a', n)
            );
            with(&head, |request| {
                web.ask(request, here, now)
                    .map_or_else(|answer| answer.status.0, |_| 200)
            })
        };
        for _ in 0..100 {
            assert_eq!(ask(1, now), 200);
        }
        assert_eq!(ask(1, now), 429);
        assert_eq!(ask(2, now), 200);
        assert_eq!(ask(1, now + Duration::from_millis(50)), 200);
        // One for something else is no token here.
        let head = format!(
            "GET /v1/channels HTTP/1.1\nAuthorization: Bearer {}",
            token('r', 1)
        );
        let answer = with(&head, |request| web.ask(request, here, now).map(|_| ()));
        assert_eq!(answer.map_err(|answer| answer.status.0), Err(401));
    }

    #[test]
    fn the_head_decides_what_is_looked_at() {
        let mut web = Web::<u8>::new(Rules::default());
        let (here, now) = (Place::V4(1), Instant::now());
        let good = token('a', 1);
        let ask = |web: &mut Web<u8>, head: &str| {
            with(head, |request| {
                web.ask(request, here, now)
                    .map_or_else(|answer| (answer.status.0, answer.allow), |_| (200, None))
            })
        };
        let channels = format!("GET /v1/channels HTTP/1.1\nAuthorization: Bearer {good}");
        let refresh =
            "POST /v1/sessions/refresh HTTP/1.1\nContent-Type: Application/X-Protobuf; x=y";
        let wrong = [
            (channels.replace("GET", "PUT"), (405, Some("GET, POST"))),
            (channels.replace("GET", "GE"), (405, Some("GET, POST"))),
            (
                channels.replace("GET /v1/channels", "POST /v1/me"),
                (405, Some("GET")),
            ),
            (channels.replace("GET", "POST"), (415, None)),
            (refresh.replace("POST", "PUT"), (405, Some("POST"))),
            // A page of another site can send these without asking.
            (
                refresh.replace("Application/X-Protobuf", "text/plain"),
                (415, None),
            ),
            ("POST /v1/sessions HTTP/1.1".to_owned(), (415, None)),
            (
                channels.replace("GET /v1/channels", "PUT /v1/roles/1"),
                (415, None),
            ),
            (channels.replace("Bearer", "Basic"), (401, None)),
            ("GET /v1/channels HTTP/1.1".to_owned(), (401, None)),
        ];
        for (head, answer) in wrong {
            assert_eq!(ask(&mut web, &head), answer, "{head}");
        }
        assert_eq!(ask(&mut web, &channels), (200, None));
        assert_eq!(ask(&mut web, refresh), (200, None));
        // An address with too many wrong tokens waits, whatever the next one is.
        for _ in 0..100 {
            assert_eq!(web.take_token(here, now), None);
        }
        assert_eq!(ask(&mut web, &channels), (429, None));
        assert_eq!(ask(&mut web, refresh), (429, None));
    }

    /// Whoever comes back after that long is let in.
    #[test]
    fn the_time_to_wait_is_rounded_up() {
        for (wait, told) in [(1, "1"), (1000, "1"), (1001, "2"), (59_999, "60")] {
            Answer::wait(Duration::from_millis(wait)).with_fields(|fields| {
                assert!(fields.contains(&("Retry-After", told)), "{fields:?}");
            });
        }
    }

    #[test]
    fn each_thing_has_its_limit() {
        let now = Instant::now();
        let rules = Rules {
            sign_up: true,
            ..Rules::default()
        };
        let mut web = Web::<u8>::new(rules);
        // From one address, whatever the names are.
        for n in 0..30 {
            assert_eq!(
                body(&mut web, Route::SignIn, &sign_in(&format!("user{n}")), now),
                0
            );
        }
        assert_eq!(body(&mut web, Route::SignIn, &sign_in("ada"), now), 429);
        // What is refused does not count for the name.
        let name = "ada".to_owned();
        assert_eq!(web.names.wait(&name, now), None);
        for _ in 0..10 {
            assert_eq!(web.names.take(name.clone(), now), None);
        }
        assert!(web.names.wait(&name, now).is_some());

        let up = |n: u8, password: &str| SignUp {
            name: format!("user{n}"),
            password: password.to_owned(),
            device: "x".to_owned(),
            invite: String::new(),
        };
        // What cannot be a password costs nothing.
        assert_eq!(body(&mut web, Route::SignUp, &up(0, "kısa"), now), 400);
        for n in 0..10 {
            assert_eq!(
                body(&mut web, Route::SignUp, &up(n, "uzun bir parola işte"), now),
                0
            );
        }
        assert_eq!(
            body(
                &mut web,
                Route::SignUp,
                &up(11, "uzun bir parola işte"),
                now
            ),
            429
        );

        let change = ChangePassword {
            old_password: "eski".to_owned(),
            new_password: "uzun bir parola işte".to_owned(),
            device: "x".to_owned(),
            code: String::new(),
        };
        for _ in 0..5 {
            assert_eq!(body(&mut web, Route::ChangePassword, &change, now), 0);
        }
        assert_eq!(body(&mut web, Route::ChangePassword, &change, now), 429);

        let refresh = |token: String, attempt: usize| Refresh {
            refresh_token: token,
            attempt: vec![1; attempt],
        };
        assert_eq!(
            body(&mut web, Route::Refresh, &refresh(token('r', 1), 16), now),
            0
        );
        assert_eq!(
            body(&mut web, Route::Refresh, &refresh(token('r', 1), 15), now),
            400
        );
        // The five changes and the refresh from before are still being done, so they count too, but
        // what made no sense does not.
        for _ in 0..94 {
            assert_eq!(
                body(&mut web, Route::Refresh, &refresh(token('a', 1), 16), now),
                401
            );
        }
        assert!(web.wait(Place::V4(1), now).is_some());
    }

    #[test]
    fn a_right_password_gives_back_what_it_took() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let right = || Answer {
            right: true,
            ..Answer::new(Status::OK, Vec::new())
        };
        for n in 0..200 {
            let asked = Asked {
                route: Route::SignIn,
                place: Place::V4(1),
                token: None,
                body: sign_in("ada").encode(),
                counted: None,
            };
            let (ticket, _) = web.begin(asked, now).expect("room");
            // A server that fails costs the client nothing either.
            let answer = if n % 2 == 0 {
                right()
            } else {
                Answer::failed()
            };
            web.finish(&ticket, &answer);
        }
        assert!(web.busy.is_empty());
    }

    /// Those that are still being looked at count, or many could be tried at the same time.
    #[test]
    fn tokens_are_tried_only_so_often() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let begin = |web: &mut Web<u8>, n: u8| {
            let asked = Asked {
                route: Route::Channels,
                place: Place::V4(1),
                token: Token::parse(Kind::Access, &token('a', n)),
                body: Vec::new(),
                counted: None,
            };
            let begun = web.begin(asked, now);
            begun.map(|(ticket, _)| ticket).map_err(|a| a.status.0)
        };
        for answer in [Answer::new(Status::OK, Vec::new()), Answer::failed()] {
            for n in 0..200 {
                let ticket = begin(&mut web, n).expect("a good one costs nothing");
                web.finish(&ticket, &answer);
            }
        }
        let under_way: Vec<_> = (0..60).map(|n| begin(&mut web, n).expect("room")).collect();
        for n in 0..40 {
            let ticket = begin(&mut web, n).expect("room");
            web.finish(&ticket, &Answer::wrong_token());
        }
        assert_eq!(begin(&mut web, 1).err(), Some(429));
        for ticket in under_way {
            web.finish(&ticket, &Answer::new(Status::OK, Vec::new()));
        }
        assert!(begin(&mut web, 1).is_ok());
    }

    /// So do an old password and a refresh token, unless something was wrong with them.
    #[test]
    fn a_server_that_fails_costs_nothing() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let session = Token::parse(Kind::Access, &token('a', 1))
            .expect("one")
            .session();
        let ticket = |refreshes: bool| Ticket {
            session: (!refreshes).then_some(session),
            refresh: refreshes.then_some(session),
            ..Ticket::default()
        };
        let right = Answer {
            right: true,
            ..Answer::new(Status::OK, Vec::new())
        };
        for _ in 0..5 {
            assert_eq!(web.old_passwords.take(session, now), None);
        }
        for answer in [&right, &Answer::failed()] {
            assert!(web.old_passwords.wait(&session, now).is_some());
            web.finish(&ticket(false), answer);
            assert_eq!(web.old_passwords.take(session, now), None);
        }
        web.finish(&ticket(false), &Answer::invalid());
        assert!(web.old_passwords.wait(&session, now).is_some());

        for _ in 0..10 {
            assert_eq!(web.refreshes.take(session, now), None);
        }
        web.finish(&ticket(true), &Answer::new(Status::OK, Vec::new()));
        assert!(web.refreshes.wait(&session, now).is_some());
        web.finish(&ticket(true), &Answer::failed());
        assert_eq!(web.refreshes.wait(&session, now), None);

        let new = Ticket {
            new_user: true,
            ..Ticket::default()
        };
        for _ in 0..10 {
            assert_eq!(web.new_users.take(new.place, now), None);
        }
        web.finish(&new, &Answer::new(Status::OK, Vec::new()));
        assert!(web.new_users.wait(&new.place, now).is_some());
        web.finish(&new, &Answer::failed());
        assert_eq!(web.new_users.wait(&new.place, now), None);
    }

    /// From many addresses.
    #[test]
    fn a_name_is_tried_only_so_often() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let mut from = |place: u32, name: &str| {
            let asked = Asked {
                route: Route::SignIn,
                place: Place::V4(place),
                token: None,
                body: sign_in(name).encode(),
                counted: None,
            };
            web.begin(asked, now)
                .map_or_else(|answer| answer.status.0, |_| 0)
        };
        for n in 0..10 {
            assert_eq!(from(n, "ada"), 0);
        }
        assert_eq!(from(10, "ada"), 429);
        assert_eq!(from(10, "can"), 0);
    }

    /// However many tokens or names it has.
    #[test]
    fn an_address_has_only_so_many_requests_under_way() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let asked = |place: u32, n: u8| Asked {
            route: Route::Channels,
            place: Place::V4(place),
            token: Token::parse(Kind::Access, &token('a', n)),
            body: Vec::new(),
            counted: None,
        };
        let mut tickets = Vec::new();
        for n in 0..FOR_PLACE {
            tickets.push(web.begin(asked(1, n as u8), now).expect("room").0);
        }
        let refused = web.begin(asked(1, 200), now).map(|_| ());
        assert_eq!(refused.map_err(|answer| answer.status.0), Err(429));
        assert!(web.begin(asked(2, 200), now).is_ok());
        let ticket = tickets.pop().expect("one");
        // A connection for which much waits counts as much.
        web.stay(ticket.place);
        web.finish(&ticket, &Answer::failed());
        assert!(web.begin(asked(1, 200), now).is_err());
        web.leave(ticket.place);
        assert!(web.begin(asked(1, 200), now).is_ok());
    }

    /// Whoever has no token that is worth anything can begin to send one too.
    #[test]
    fn only_so_many_pieces_are_in_memory() {
        let mut web = Web::<u8>::new(Rules::default());
        let now = Instant::now();
        let mut ask = |place: u32, n: u8, kind: &str| {
            let head = format!(
                "PUT /v1/files/1/pieces/0 HTTP/1.1\nContent-Type: {kind}\nAuthorization: Bearer {}",
                token('a', n)
            );
            with(&head, |request| {
                let asked = web.ask(request, Place::V4(place), now);
                asked.map_err(|answer| answer.status.0)
            })
        };
        assert_eq!(ask(1, 1, PROTOBUF).err(), Some(415));
        let mut asked: Vec<_> = (0..PIECES_FOR_PLACE)
            .map(|_| ask(1, 1, BYTES).expect("room"))
            .collect();
        assert_eq!(asked[0].longest_body(), 256 * 1024);
        assert_eq!(ask(1, 1, BYTES).err(), Some(429));
        for n in PIECES_FOR_PLACE..PIECES {
            let place = 1 + (n / PIECES_FOR_PLACE) as u32;
            asked.push(ask(place, 2, BYTES).expect("room"));
        }
        assert_eq!(ask(200, 3, BYTES).err(), Some(429));
        asked.pop();
        asked.push(ask(200, 3, BYTES).expect("room again"));
        assert_eq!(ask(200, 3, BYTES).err(), Some(429));
        // As long as it waits for the database, it counts too.
        let first = asked.remove(0);
        let mut web = Web::<u8>::new(Rules::default());
        let (_, step) = web.begin(first, now).expect("begun");
        let Step::Database(Query::AddPiece { content, .. }) = step else {
            panic!("another step");
        };
        let counted = content._counted.as_ref().expect("it counts");
        assert_eq!(Arc::strong_count(counted), 1);
    }

    /// They cost as much as wrong ones.
    #[test]
    fn right_passwords_are_limited_too() {
        let now = Instant::now();
        let mut web = Web::<u8>::new(Rules::default());
        let begin = |user: i64| {
            Step::Database(Query::Begin {
                user,
                checked: Stored::new(String::new()),
                renewed: None,
                code: Given::none(),
                device: String::new(),
            })
        };
        let status = |step: Step| match step {
            Step::Answer(answer) => answer.status.0,
            _ => 0,
        };
        let ticket = &mut Ticket::default();
        for _ in 0..30 {
            assert_eq!(status(web.limit(ticket, begin(1), now)), 0);
        }
        assert_eq!(ticket.user, Some(1));
        assert_eq!(status(web.limit(ticket, begin(1), now)), 429);
        let change = |user: i64| Step::Hash {
            password: Chosen::new("uzun bir parola işte".to_owned()).expect("one"),
            then: Store::Change {
                user,
                checked: Stored::new(String::new()),
                code: Given::none(),
                device: String::new(),
            },
        };
        assert_eq!(status(web.limit(ticket, change(1), now)), 429);
        let new = Query::NewAuthenticator {
            user: 1,
            checked: Stored::new(String::new()),
        };
        let remove = Query::RemoveAuthenticator {
            user: 1,
            checked: Stored::new(String::new()),
            code: Given::none(),
        };
        for query in [new, remove] {
            assert_eq!(status(web.limit(ticket, Step::Database(query), now)), 429);
        }
        web.finish(ticket, &Answer::new(Status::OK, Vec::new()));
        assert!(web.right.wait(&1, now).is_some());
        web.finish(ticket, &Answer::failed());
        assert_eq!(web.right.wait(&1, now), None);
        assert_eq!(status(web.limit(ticket, begin(2), now)), 0);

        // Those of clients that do not wait for the answer count too, and give back the name.
        let name = "ada".to_owned();
        for _ in 0..30 {
            assert_eq!(web.names.take(name.clone(), now), None);
            let mut ticket = Ticket {
                name: Some(name.clone()),
                ..Ticket::default()
            };
            let answer = web.left(&mut ticket, begin(3), now);
            assert_eq!(answer.status.0, 503);
            web.finish(&ticket, &answer);
        }
        assert_eq!(web.left(ticket, begin(3), now).status.0, 429);
        // Whether this one was right is not known, so it stays used.
        for left in 0..11 {
            assert_eq!(web.names.take(name.clone(), now).is_some(), left == 10);
            let mut ticket = Ticket {
                name: Some(name.clone()),
                ..Ticket::default()
            };
            let check = Step::Check {
                user: None,
                password: Typed::new("gizli".to_owned()).expect("one"),
                then: Then::Begin {
                    code: Given::none(),
                    device: String::new(),
                },
            };
            let answer = web.left(&mut ticket, check, now);
            assert_eq!(answer.status.0, 503);
            web.finish(&ticket, &answer);
        }
    }

    #[test]
    fn a_page_has_only_so_many_bytes() {
        let page = |lengths: &[usize], most| {
            let messages = lengths.iter().enumerate().map(|(n, length)| {
                let message = MessageCreated {
                    content: "x".repeat(*length),
                    ..MessageCreated::default()
                };
                (n as i64, message)
            });
            let page = history(messages.collect(), most);
            (page.messages.len(), page.more)
        };
        assert_eq!(page(&[], 50), (0, false));
        assert_eq!(page(&[1; 50], 50), (50, false));
        assert_eq!(page(&[1; 51], 50), (50, true));
        assert_eq!(page(&[PAGE_BYTES / 2; 2], 50), (2, false));
        assert_eq!(page(&[PAGE_BYTES / 2, PAGE_BYTES / 2, 1], 50), (2, true));
        // One comes in any case, or the client could not go on.
        assert_eq!(page(&[PAGE_BYTES + 1, 1], 50), (1, true));
        // The names of files count too.
        let of_files = |bytes: usize| MessageCreated {
            files: vec![File {
                name: "x".repeat(bytes),
                ..File::default()
            }],
            ..MessageCreated::default()
        };
        let messages = vec![(2, of_files(PAGE_BYTES)), (1, of_files(1))];
        let page = history(messages, 50);
        assert_eq!((page.messages.len(), page.more), (1, true));
    }

    /// The database gets a few at a time, in their order, and only so many wait for it.
    #[test]
    fn requests_wait_for_the_database() {
        let mut web = Web::<usize>::new(Rules::default());
        let ticket = Ticket::default;
        let query = || Query::Channels(Token::parse(Kind::Access, &token('a', 1)).expect("one"));
        for n in 0..WAITING {
            assert!(web.wait_for_database(n, ticket(), query()).is_ok());
        }
        let refused = web.wait_for_database(WAITING, ticket(), query());
        assert_eq!(refused.map_err(|(id, _)| id), Err(WAITING));
        for n in 0..RUNNING {
            assert_eq!(web.next().map(|(id, ..)| id), Some(n));
        }
        assert!(web.next().is_none());
        web.done(&mut ticket());
        assert_eq!(web.next().map(|(id, ..)| id), Some(RUNNING));
        assert!(web.next().is_none());
    }

    /// They take long, and others need the database too.
    #[test]
    fn searches_leave_room_for_others() {
        let mut web = Web::<usize>::new(Rules::default());
        let token = || Token::parse(Kind::Access, &token('a', 1)).expect("one");
        let search = |user| Query::Search {
            token: token(),
            user,
            search: Search::default(),
        };
        for id in 0..4 {
            // The first two are of the same user.
            let search = search(Some(id.max(1) as i64));
            assert!(web.wait_for_database(id, Ticket::default(), search).is_ok());
        }
        // Whose token it is does not take long.
        for (id, query) in [(4, search(None)), (5, Query::Channels(token()))] {
            assert!(web.wait_for_database(id, Ticket::default(), query).is_ok());
        }
        let mut next = |done: Option<&mut Ticket>| {
            if let Some(ticket) = done {
                web.done(ticket);
            }
            web.next().map(|(id, ticket, _)| (id, ticket))
        };
        let mut running = Vec::new();
        for expected in [0, 2, 4, 5] {
            let (id, ticket) = next(None).expect("room");
            assert_eq!(id, expected);
            running.push(ticket);
        }
        assert!(next(None).is_none());
        // One that is no search makes no room for one.
        assert!(next(Some(&mut running[3])).is_none());
        assert_eq!(next(Some(&mut running[0])).map(|(id, _)| id), Some(1));
        assert_eq!(next(None).map(|(id, _)| id), None);
        assert_eq!(next(Some(&mut running[1])).map(|(id, _)| id), Some(3));
        // Nor do they take all the room where requests wait.
        for id in 0..SEARCHES_WAITING {
            let search = search(Some(id as i64));
            assert!(web.wait_for_database(id, Ticket::default(), search).is_ok());
        }
        let one_more = web.wait_for_database(0, Ticket::default(), search(Some(1)));
        assert!(one_more.is_err());
        let other = Query::Channels(token());
        assert!(web.wait_for_database(0, Ticket::default(), other).is_ok());
    }

    #[test]
    fn nothing_secret_is_shown() {
        let mut web = Web::<u8>::new(Rules::default());
        let asked = Asked {
            route: Route::SignIn,
            place: Place::V4(1),
            token: Token::parse(Kind::Access, &token('a', 1)),
            body: sign_in("ada").encode(),
            counted: None,
        };
        assert_eq!(format!("{asked:?}"), "Asked(SignIn, ..)");
        let (_, step) = web.begin(asked, Instant::now()).expect("room");
        assert_eq!(format!("{step:?}"), "Step(Database)");
        let Step::Database(query) = step else {
            panic!("another step");
        };
        assert_eq!(format!("{query:?}"), "Query(..)");
        let answer = Answer::new(Status::OK, b"gizli".to_vec());
        assert_eq!(format!("{answer:?}"), "Answer(200, 5 bytes)");
    }
}
