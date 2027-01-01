//! What the gateway does (ADR 0070): who is connected, what each client has, and who gets what.
//!
//! [`Gateway`] knows neither sockets nor the database. It is told what happened, and says what is
//! to be done as [`Act`]s: something for a connection, or a [`Job`] for the database, whose
//! [`Done`] comes back later. Jobs may end in any order.
//!
//! What is done for a connection comes out either when something is told about that very connection,
//! or with [`Gateway::done`], [`Gateway::ended`], [`Gateway::changed`] and [`Gateway::logged`].
//!
//! What holds it together: for each channel that a client reads, the gateway knows the last event
//! it was sent. The next event goes out only if it is the one after that. A client that is further
//! back reads the log until it has caught up.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::Hash;
use std::mem;
use std::time::{Duration, Instant};

use duydas_core::MOST_FILES;
use duydas_net::websocket::Code;
use duydas_proto::v1::{
    ChannelGone, ClientFrame, ClientFrameKind, Error, ErrorCode, Event, Hello, MessageSent, Ready,
    Resync, SendMessage, ServerFrame, ServerFrameKind,
};
use duydas_proto::{Message, PROTOCOL_VERSION, close};

use crate::account::{Access, Kind, SessionId, Token};
use crate::limit::Limit;
use crate::store::{LogId, Sent};
use crate::voice::{Command, Datagram};
use calls::Calls;
pub(crate) use calls::Ticket as VoiceTicket;
pub(crate) use calls::Voice;

mod calls;
#[cfg(test)]
mod tests;

/// The oldest version of the protocol that the server still speaks.
const OLDEST_VERSION: u32 = 1;
/// The longest content of a message, in bytes of UTF-8.
pub(crate) const LONGEST_CONTENT: usize = 16 * 1024;
/// How long a client may take for its `Hello`.
const HELLO_WITHIN: Duration = Duration::from_secs(10);
/// A client that is further back than this in a channel loads its history anew.
const FURTHEST_BEHIND: i64 = 1000;
/// Events that are read at once, for one client or for all of a channel.
pub(crate) const PAGE: u32 = 50;
/// Jobs that read, that write, and that read a log for a whole channel, at the same time. Together
/// they are fewer than the connections to the database, so that none has to wait for the others, nor
/// the rest of the server for them. The last ones may wait long for a lock, and are not to keep
/// anyone from connecting.
const READS: usize = 6;
const WRITES: usize = 6;
const TAILS: usize = 2;
/// Messages of one connection that wait to be written.
const UNANSWERED: usize = 32;
/// A client that was told to wait this many times in a row, and goes on, is sent away.
const REFUSALS: u32 = 500;
/// Channels of a `Hello` that are looked at. Any others are as if they were not named.
const POSITIONS: usize = 1000;
/// A user may send this many messages at once, and then one in each such time.
const BURST: u32 = 20;
const EACH: Duration = Duration::from_millis(200);
/// Of so many users the gateway remembers what they sent.
const SENDERS: usize = 100_000;
/// A session may bring this many new tokens at once, and then one in each such time. A client
/// needs one in 15 minutes.
const RENEWALS: u32 = 5;
const EACH_RENEWAL: Duration = Duration::from_secs(30);
/// When a client may try again after the server could not do something.
const RETRY: Duration = Duration::from_secs(1);
/// When the server tries again to read a log that it could not read.
const READ_AGAIN: Duration = Duration::from_secs(5);

/// Why a job was not done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Nothing was done.
    NotDone,
    /// Nobody knows whether it was done.
    Unknown,
}

/// Why a message was not written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unwritten {
    /// This is what the client is told.
    Refused(ErrorCode),
    /// The user is in the channel, but may not write.
    NoRole,
    Failed(Failure),
}

/// Something for the database to do. `C` names a connection.
#[derive(Debug)]
pub(crate) enum Job<C> {
    /// Finds out whom a token is for.
    Look {
        connection: C,
        token: Token,
    },
    /// Reads the channels of a user, if the session goes on.
    List {
        connection: C,
        user: i64,
        session: SessionId,
    },
    /// Reads what comes after these numbers in these channels, [`PAGE`] events at most in all. As
    /// many of the channels as that allows, but at least the first.
    CatchUp {
        connection: C,
        user: i64,
        from: Vec<(i64, i64)>,
    },
    /// Reads the last number of a channel, and if `after` is there, up to [`PAGE`] events that come
    /// after it, for all who read the channel. It first waits for those who are writing to it.
    Tail {
        channel: i64,
        after: Option<i64>,
    },
    Write(Write<C>),
    /// Finds out whether the user may join the call of a channel.
    Join {
        connection: C,
        number: u64,
        user: i64,
        channel: i64,
    },
    /// Finds out what those who are in calls may do: the number of the place, the user and the
    /// channel.
    Called {
        places: Vec<(u64, i64, i64)>,
    },
}

/// A message to be written.
pub(crate) struct Write<C> {
    pub connection: C,
    session: SessionId,
    lane: Lane,
    pub user: i64,
    pub channel: i64,
    pub send_id: [u8; 16],
    pub content: String,
    pub reply_to: Option<i64>,
    pub files: Vec<i64>,
}

impl<C: fmt::Debug> fmt::Debug for Write<C> {
    /// Without what people write.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Write")
            .field("connection", &self.connection)
            .field("lane", &self.lane)
            .field("content", &format_args!("{} bytes", self.content.len()))
            .finish_non_exhaustive()
    }
}

/// A frame as it is sent.
pub(crate) struct Frame(pub Vec<u8>);

impl fmt::Debug for Frame {
    /// Without what people write.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Frame({} bytes)", self.0.len())
    }
}

/// The last number of a channel, and what comes next in it. `None` if there is no such channel.
pub(crate) type Log = Option<(i64, Vec<Event>)>;
/// What came next in some channels. `None` for one that the user may not read.
pub(crate) type Pages = Vec<(i64, Option<Vec<Event>>)>;

/// What came of a [`Job`].
#[derive(Debug)]
pub(crate) enum Done<C> {
    /// `None` if the token does not hold.
    Looked {
        connection: C,
        session: SessionId,
        result: Result<Option<Access>, Failure>,
    },
    /// The channels with the last number of each. `None` if the session is over.
    Listed {
        connection: C,
        result: Result<Option<Vec<(i64, i64)>>, Failure>,
    },
    CaughtUp {
        connection: C,
        result: Result<Pages, Failure>,
    },
    Tailed {
        channel: i64,
        after: Option<i64>,
        result: Result<Log, Failure>,
    },
    /// The event comes with a message that was written just now.
    Written {
        connection: C,
        lane: Lane,
        channel: i64,
        send_id: [u8; 16],
        result: Result<(Sent, Option<Event>), Unwritten>,
    },
    /// `None` if the user may not.
    MayJoin {
        connection: C,
        number: u64,
        result: Result<Option<Voice>, Failure>,
    },
    /// `None` for those who may not be there any more.
    Called {
        result: Result<Vec<(u64, Option<Voice>)>, Failure>,
    },
}

impl<C: Copy> Job<C> {
    /// What comes back if the job is not done.
    pub(crate) fn failed(&self, failure: Failure) -> Done<C> {
        match *self {
            Self::Look {
                connection,
                ref token,
            } => Done::Looked {
                connection,
                session: token.session(),
                result: Err(failure),
            },
            Self::List { connection, .. } => Done::Listed {
                connection,
                result: Err(failure),
            },
            Self::CatchUp { connection, .. } => Done::CaughtUp {
                connection,
                result: Err(failure),
            },
            Self::Tail { channel, after } => Done::Tailed {
                channel,
                after,
                result: Err(failure),
            },
            Self::Write(ref write) => Done::Written {
                connection: write.connection,
                lane: write.lane,
                channel: write.channel,
                send_id: write.send_id,
                result: Err(Unwritten::Failed(failure)),
            },
            Self::Join {
                connection, number, ..
            } => Done::MayJoin {
                connection,
                number,
                result: Err(failure),
            },
            Self::Called { .. } => Done::Called {
                result: Err(failure),
            },
        }
    }
}

impl<C> Write<C> {
    pub(crate) fn done(self, result: Result<(Sent, Option<Event>), Unwritten>) -> Done<C> {
        Done::Written {
            connection: self.connection,
            lane: self.lane,
            channel: self.channel,
            send_id: self.send_id,
            result,
        }
    }
}

/// Messages of one lane are written one after the other. Those of a channel would wait for each
/// other in the database, and each would hold a connection meanwhile. A user who writes to a
/// channel that they do not read has a lane of their own, so that they do not hold up the channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Lane {
    Channel(i64),
    User(i64),
}

/// Something to be done, in this order.
#[derive(Debug)]
pub(crate) enum Act<C> {
    /// The connection may have its WebSocket.
    Accept(C),
    /// It may not: the token does not hold.
    Refuse(C),
    /// Nobody knows: the database does not answer.
    Defer(C),
    /// A frame for one.
    Send(C, Frame),
    /// A frame for many.
    Publish(Vec<C>, Frame),
    /// The gateway has forgotten the connection already.
    Close(C, Code, &'static str),
    Run(Job<C>),
    /// Something for the voice thread.
    Voice(Command),
    /// Something from it, for the connection that a client's voice goes through.
    Tunnel(C, Datagram),
    /// Calls [`Gateway::tell_calls`] as soon as all connections are at hand.
    TellCalls,
}

/// A client's connection whose token was found to be good.
#[derive(Debug)]
struct Peer {
    user: i64,
    session: SessionId,
    /// Those that asked later have a higher one.
    number: u64,
    /// When its access token runs out.
    until: Instant,
    /// When its `Hello` has to be there, until it is.
    hello_until: Option<Instant>,
    /// Where the client says it is, until its channels are known.
    positions: Option<HashMap<i64, i64>>,
    /// The channels it reads, with the last event it was sent.
    at: HashMap<i64, i64>,
    /// Those in which it misses something, with how far it has to come at least.
    behind: BTreeMap<i64, i64>,
    /// It does not take its output fast enough. It gets no events until it has.
    lagging: bool,
    /// A job of its own is under way, or it waits for its turn to have one. There is one at a time.
    reading: bool,
    queued: bool,
    /// Its channels have to be read.
    wants_list: bool,
    /// They were not read yet since they may have changed. It gets no events until they are, or it
    /// would be sent what it may not read any more.
    unsure: bool,
    renewal: Option<Token>,
    /// For each channel, the lane of its messages that are not written yet, and how many they
    /// are. The next one goes the same way, so that it does not overtake them.
    lanes: HashMap<i64, (Lane, usize)>,
    unanswered: usize,
    /// How often in a row it was told to wait.
    refusals: u32,
    /// Its place in a call, and whether the database is still to be asked about that.
    call: Option<u64>,
    wants_call: bool,
    /// Channels in whose calls something has changed that it was not told yet.
    calls: BTreeSet<i64>,
}

impl Peer {
    /// What it may read has to be looked up, and until then it gets nothing new.
    fn look_again(&mut self) {
        self.wants_list = true;
        self.unsure = true;
    }

    fn wants(&self) -> bool {
        self.renewal.is_some()
            || self.wants_list
            || self.wants_call
            || (!self.lagging && !self.behind.is_empty())
    }
}

#[derive(Debug)]
struct Channel<C> {
    /// Up to where the events went to those who read it.
    head: i64,
    readers: HashSet<C>,
    tail: Tail,
}

/// Whether the log is to be read for all of a channel, as there may be events that nobody told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    Known,
    Queued,
    Reading { again: bool },
}

/// A connection whose token is being looked at.
#[derive(Debug)]
struct Entering {
    number: u64,
    session: SessionId,
    /// Until it is its turn.
    token: Option<Token>,
    /// The session ended meanwhile.
    over: bool,
}

#[derive(Debug)]
enum Reader<C> {
    Enter(C),
    Peer(C),
    /// Who may still be in the calls.
    Calls,
}

#[derive(Debug)]
pub(crate) struct Gateway<C> {
    /// What clients' positions have to be from.
    log: LogId,
    /// The longest file that the server takes.
    longest_file: u64,
    entering: HashMap<C, Entering>,
    entered: u64,
    peers: HashMap<C, Peer>,
    /// A session has one connection.
    sessions: HashMap<SessionId, C>,
    users: HashMap<i64, Vec<C>>,
    /// Those that anybody read or wrote to since the server started. They are never forgotten, or
    /// an event could be missed that is told while a client's channels are being read.
    channels: HashMap<i64, Channel<C>>,
    /// Those whose log could not be read, with when to try again.
    doubtful: BTreeMap<i64, Instant>,
    reads: VecDeque<Reader<C>>,
    reading: usize,
    tails: VecDeque<i64>,
    tailing: usize,
    /// A lane is here as long as it has a message that waits or is being written.
    lanes: HashMap<Lane, VecDeque<Write<C>>>,
    /// Lanes with a message that waits, and none that is being written.
    ready: VecDeque<Lane>,
    writing: usize,
    /// How much each user may send, beyond the connection, or connecting anew would give more.
    sending: Limit<i64>,
    renewing: Limit<SessionId>,
    calls: Calls<C>,
    acts: Vec<Act<C>>,
}

impl<C: Copy + Eq + Hash> Gateway<C> {
    /// `most_in_call` is 0 if the server has no voice.
    pub(crate) fn new(log: LogId, longest_file: u64, most_in_call: u32) -> Self {
        Self {
            log,
            longest_file,
            entering: HashMap::new(),
            entered: 0,
            peers: HashMap::new(),
            sessions: HashMap::new(),
            users: HashMap::new(),
            channels: HashMap::new(),
            doubtful: BTreeMap::new(),
            reads: VecDeque::new(),
            reading: 0,
            tails: VecDeque::new(),
            tailing: 0,
            lanes: HashMap::new(),
            ready: VecDeque::new(),
            writing: 0,
            sending: Limit::new(BURST, EACH, SENDERS),
            renewing: Limit::new(RENEWALS, EACH_RENEWAL, SENDERS),
            calls: Calls::new(most_in_call),
            acts: Vec::new(),
        }
    }

    /// What is to be done since this was last asked.
    pub(crate) fn acts(&mut self) -> Vec<Act<C>> {
        mem::take(&mut self.acts)
    }

    /// Someone asks for a WebSocket with this token.
    pub(crate) fn enter(&mut self, connection: C, token: Token) {
        self.entered += 1;
        let entering = Entering {
            number: self.entered,
            session: token.session(),
            token: Some(token),
            over: false,
        };
        self.entering.insert(connection, entering);
        self.reads.push_back(Reader::Enter(connection));
        self.start_reads();
    }

    /// When [`time_out`](Self::time_out) is to be called.
    pub(crate) fn deadline(&self, connection: C) -> Option<Instant> {
        let peer = self.peers.get(&connection)?;
        Some(peer.hello_until.map_or(peer.until, |at| at.min(peer.until)))
    }

    pub(crate) fn time_out(&mut self, connection: C, now: Instant) {
        let Some(peer) = self.peers.get(&connection) else {
            return;
        };
        if peer.until <= now {
            self.close(connection, Code(close::UNAUTHORIZED), "the token ran out");
        } else if peer.hello_until.is_some_and(|until| until <= now) {
            self.close(connection, Code::PROTOCOL_ERROR, "no hello came");
        }
    }

    /// The connection does not take its output fast enough.
    pub(crate) fn lagging(&mut self, connection: C) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.lagging = true;
        }
    }

    /// It has taken all of it.
    pub(crate) fn drained(&mut self, connection: C) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.lagging = false;
            self.tell_missed_calls(connection);
            self.want(connection);
        }
    }

    pub(crate) fn closed(&mut self, connection: C) {
        self.tunnel_closed(connection);
        self.entering.remove(&connection);
        if let Some(number) = self.peers.get(&connection).and_then(|peer| peer.call) {
            self.end_place(number, None);
        }
        let Some(peer) = self.peers.remove(&connection) else {
            return;
        };
        self.sessions.remove(&peer.session);
        if let Some(connections) = self.users.get_mut(&peer.user) {
            connections.retain(|other| *other != connection);
            if connections.is_empty() {
                self.users.remove(&peer.user);
            }
        }
        for channel in peer.at.keys() {
            if let Some(channel) = self.channels.get_mut(channel) {
                channel.readers.remove(&connection);
            }
        }
        // What it sent is still written, though nobody hears the answer.
    }

    fn close(&mut self, connection: C, code: Code, why: &'static str) {
        self.closed(connection);
        self.acts.push(Act::Close(connection, code, why));
    }

    /// These sessions are over. What they sent and is not being written yet never is.
    pub(crate) fn ended(&mut self, sessions: &[SessionId]) {
        // As after nearly every request.
        if sessions.is_empty() {
            return;
        }
        for waiting in self.lanes.values_mut() {
            waiting.retain(|write| !sessions.contains(&write.session));
        }
        for entering in self.entering.values_mut() {
            entering.over |= sessions.contains(&entering.session);
        }
        for session in sessions {
            if let Some(&connection) = self.sessions.get(session) {
                let code = Code(close::UNAUTHORIZED);
                self.close(connection, code, "the session is over");
            }
        }
    }

    /// The channels of this user, or their sessions, have changed or may have.
    pub(crate) fn changed(&mut self, user: i64) {
        for connection in self.users.get(&user).cloned().unwrap_or_default() {
            if let Some(peer) = self.peers.get_mut(&connection)
                // Whoever has not said hello yet has them read then.
                && peer.hello_until.is_none()
            {
                peer.look_again();
                self.want(connection);
            }
        }
    }

    /// Anything may have changed for anyone.
    pub(crate) fn all_changed(&mut self) {
        let users: Vec<_> = self.users.keys().copied().collect();
        for user in users {
            self.changed(user);
        }
    }

    /// This session may be over, or not.
    pub(crate) fn doubt_session(&mut self, session: SessionId) {
        if let Some(&connection) = self.sessions.get(&session)
            && let Some(peer) = self.peers.get_mut(&connection)
        {
            peer.look_again();
            // Whoever has not said hello yet has them read then.
            if peer.hello_until.is_none() {
                self.want(connection);
            }
        }
    }

    /// Tries again what failed. It is to be called now and then.
    pub(crate) fn retry(&mut self, now: Instant) {
        if self.doubtful.is_empty() {
            return;
        }
        let due = self.doubtful.iter().filter(|(_, at)| **at <= now);
        let due: Vec<i64> = due.map(|(channel, _)| *channel).collect();
        for channel in due {
            self.doubtful.remove(&channel);
            self.doubt(channel);
        }
    }

    /// A message came from a client.
    pub(crate) fn frame(&mut self, connection: C, message: &[u8], now: Instant) {
        if self.tunnelled(connection, message, now) {
            return;
        }
        let Some(peer) = self.peers.get(&connection) else {
            return;
        };
        let greeted = peer.hello_until.is_none();
        let Ok(frame) = ClientFrame::decode(message) else {
            let why = "the message is not a frame of the protocol";
            self.close(connection, Code::INVALID_DATA, why);
            return;
        };
        match frame.kind {
            Some(ClientFrameKind::Hello(hello)) if !greeted => self.hello(connection, hello),
            Some(ClientFrameKind::SendMessage(message)) if greeted => {
                self.message(connection, message, now);
            }
            Some(ClientFrameKind::Renew(renew)) if greeted => {
                let token = Token::parse(Kind::Access, &renew.access_token);
                self.renew(connection, token, now);
            }
            Some(ClientFrameKind::JoinCall(join)) if greeted => {
                self.join_call(connection, join, now);
            }
            Some(ClientFrameKind::LeaveCall(leave)) if greeted => {
                self.leave_call(connection, leave.join_id);
            }
            Some(ClientFrameKind::SetMuted(set)) if greeted => {
                self.set_muted(connection, set.muted, now);
            }
            // One that this version does not know.
            None if greeted => {}
            _ => {
                let why = "a connection begins with one hello";
                self.close(connection, Code::PROTOCOL_ERROR, why);
            }
        }
    }

    fn hello(&mut self, connection: C, hello: Hello) {
        let refused = if hello.oldest_version > PROTOCOL_VERSION {
            Some(ErrorCode::SERVER_TOO_OLD)
        } else if hello.newest_version < OLDEST_VERSION {
            Some(ErrorCode::CLIENT_TOO_OLD)
        } else {
            None
        };
        if let Some(code) = refused {
            self.error(connection, code, None, None);
            let why = "there is no version that both speak";
            self.close(connection, Code::PROTOCOL_ERROR, why);
            return;
        }
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        peer.hello_until = None;
        let is_ours = hello.log_id == self.log;
        let positions = hello.positions.iter().take(POSITIONS).map(|position| {
            // No channel has the number 0, and no log is that long, so the client starts anew.
            let channel = i64::try_from(position.channel_id).unwrap_or(0);
            let sequence = i64::try_from(position.sequence).ok().filter(|_| is_ours);
            (channel, sequence.unwrap_or(i64::MAX))
        });
        peer.positions = Some(positions.collect());
        peer.look_again();
        let ready = Ready {
            protocol_version: hello.newest_version.min(PROTOCOL_VERSION),
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
            user_id: peer.user.cast_unsigned(),
            max_content_bytes: LONGEST_CONTENT as u32,
            log_id: self.log.to_vec(),
            max_file_bytes: self.longest_file,
            max_in_call: self.calls.most,
        };
        self.send(connection, ServerFrameKind::Ready(ready));
        self.want(connection);
    }

    fn renew(&mut self, connection: C, token: Option<Token>, now: Instant) {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        match token {
            Some(token) if token.session() == peer.session => {
                if self.renewing.take(peer.session, now).is_some() {
                    let why = "too many tokens";
                    return self.close(connection, Code::POLICY_VIOLATION, why);
                }
                peer.renewal = Some(token);
                self.want(connection);
            }
            _ => self.close(
                connection,
                Code(close::UNAUTHORIZED),
                "the token is not one of this session",
            ),
        }
    }

    fn message(&mut self, connection: C, message: SendMessage, now: Instant) {
        let Ok(send_id) = <[u8; 16]>::try_from(message.send_id) else {
            let why = "a send_id has 16 bytes";
            self.close(connection, Code::INVALID_DATA, why);
            return;
        };
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        let wait = if peer.unanswered >= UNANSWERED {
            Some(RETRY)
        } else {
            self.sending.take(peer.user, now)
        };
        if let Some(wait) = wait {
            peer.refusals += 1;
            if peer.refusals >= REFUSALS {
                let why = "it was told to wait, and does not";
                self.close(connection, Code::POLICY_VIOLATION, why);
                return;
            }
            let code = ErrorCode::RATE_LIMITED;
            self.error(connection, code, Some(send_id), Some(wait));
            return;
        }
        if message.files.len() > MOST_FILES {
            self.error(connection, ErrorCode::INVALID, Some(send_id), None);
            return;
        }
        // No channel has the number 0. The message may be there already, in another one, so the
        // database is asked all the same.
        let id = i64::try_from(message.channel_id).unwrap_or(0);
        let (lane, waiting) = peer.lanes.entry(id).or_insert_with(|| {
            let lane = if peer.at.contains_key(&id) {
                Lane::Channel(id)
            } else {
                Lane::User(peer.user)
            };
            (lane, 0)
        });
        *waiting += 1;
        peer.unanswered += 1;
        peer.refusals = 0;
        let write = Write {
            connection,
            session: peer.session,
            lane: *lane,
            user: peer.user,
            channel: id,
            send_id,
            content: message.content,
            // No message has the number 0, so that is one that is not there.
            reply_to: (message.reply_to != 0).then(|| i64::try_from(message.reply_to).unwrap_or(0)),
            // Nor has a file.
            files: (message.files.iter())
                .map(|file| i64::try_from(file.id).unwrap_or(0))
                .collect(),
        };
        let (lane, ready) = (*lane, &mut self.ready);
        let waiting = self.lanes.entry(lane).or_insert_with(|| {
            ready.push_back(lane);
            VecDeque::new()
        });
        waiting.push_back(write);
        self.start_writes();
    }

    fn start_writes(&mut self) {
        while self.writing < WRITES
            && let Some(lane) = self.ready.pop_front()
        {
            if let Some(write) = self.lanes.get_mut(&lane).and_then(VecDeque::pop_front) {
                self.writing += 1;
                self.acts.push(Act::Run(Job::Write(write)));
            } else {
                // The sessions of all that waited are over.
                self.lanes.remove(&lane);
            }
        }
    }

    /// Lines the connection up for a job, if it needs one and has none.
    fn want(&mut self, connection: C) {
        if let Some(peer) = self.peers.get_mut(&connection)
            && !peer.reading
            && !peer.queued
            && peer.wants()
        {
            peer.queued = true;
            self.reads.push_back(Reader::Peer(connection));
            self.start_reads();
        }
    }

    /// There may be events in a channel that nobody told, so its log is read. That is also done if
    /// nobody reads the channel: a client's channels may have been read before the event was there.
    fn doubt(&mut self, id: i64) {
        let channel = self.channels.entry(id).or_insert_with(|| Channel {
            head: 0,
            readers: HashSet::new(),
            tail: Tail::Known,
        });
        match channel.tail {
            Tail::Known => {
                channel.tail = Tail::Queued;
                self.tails.push_back(id);
                self.start_tails();
            }
            Tail::Queued => {}
            Tail::Reading { .. } => channel.tail = Tail::Reading { again: true },
        }
    }

    fn start_tails(&mut self) {
        while self.tailing < TAILS
            && let Some(id) = self.tails.pop_front()
        {
            if let Some(channel) = self.channels.get_mut(&id) {
                channel.tail = Tail::Reading { again: false };
                let after = (!channel.readers.is_empty()).then_some(channel.head);
                self.tailing += 1;
                self.acts.push(Act::Run(Job::Tail { channel: id, after }));
            }
        }
    }

    /// This can bring up something for another connection than the one that is being told about,
    /// but only for those in the queue. They are only there while all places are taken, and only
    /// [`done`](Self::done) makes a place free.
    fn start_reads(&mut self) {
        while self.reading < READS
            && let Some(reader) = self.reads.pop_front()
        {
            let job = match reader {
                Reader::Enter(connection) => self
                    .entering
                    .get_mut(&connection)
                    .and_then(|entering| entering.token.take())
                    .map(|token| Job::Look { connection, token }),
                Reader::Peer(connection) => self.next_job(connection),
                Reader::Calls => Some(Job::Called {
                    places: self.who_is_called(),
                }),
            };
            if let Some(job) = job {
                self.reading += 1;
                self.acts.push(Act::Run(job));
            }
        }
    }

    /// What the connection needs most.
    fn next_job(&mut self, connection: C) -> Option<Job<C>> {
        let peer = self.peers.get_mut(&connection)?;
        peer.queued = false;
        let user = peer.user;
        // The list comes first, or a client could put it off with one token after the other, and
        // read what it may not any more.
        let job = if peer.wants_list {
            peer.wants_list = false;
            Job::List {
                connection,
                user,
                session: peer.session,
            }
        } else if let Some(token) = peer.renewal.take() {
            Job::Look { connection, token }
        } else if let Some(number) = peer.call.filter(|_| peer.wants_call) {
            peer.wants_call = false;
            self.ask_to_join(connection, number)?
        } else if peer.lagging {
            return None;
        } else {
            let mut far = Vec::new();
            let mut from = Vec::new();
            for (&channel, &end) in &peer.behind {
                let at = peer.at.get(&channel).copied().unwrap_or(end);
                if end - at > FURTHEST_BEHIND {
                    far.push((channel, end));
                } else if from.len() < PAGE as usize {
                    from.push((channel, at));
                }
            }
            peer.reading = !from.is_empty();
            for (channel, end) in far {
                self.resync(connection, channel, end);
            }
            if from.is_empty() {
                return None;
            }
            Job::CatchUp {
                connection,
                user,
                from,
            }
        };
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.reading = true;
        }
        Some(job)
    }

    /// A job came to its end.
    pub(crate) fn done(&mut self, done: Done<C>, now: Instant) {
        let failed = match done {
            Done::Looked {
                connection,
                session,
                result,
            } => {
                self.reading -= 1;
                let failed = result.is_err();
                if let Some(entering) = self.entering.remove(&connection) {
                    let result = if entering.over { Ok(None) } else { result };
                    self.entered(connection, entering.number, session, result, now);
                } else {
                    self.renewed(connection, result, now);
                }
                failed
            }
            Done::Listed { connection, result } => {
                self.reading -= 1;
                let failed = result.is_err();
                self.listed(connection, result);
                failed
            }
            Done::CaughtUp { connection, result } => {
                self.reading -= 1;
                let failed = result.is_err();
                self.caught_up(connection, result);
                failed
            }
            Done::Tailed {
                channel,
                after,
                result,
            } => {
                self.tailing -= 1;
                let failed = result.is_err();
                self.tailed(channel, after, result, now);
                failed
            }
            Done::Written {
                connection,
                lane,
                channel,
                send_id,
                result,
            } => {
                self.writing -= 1;
                match self.lanes.get(&lane) {
                    Some(waiting) if !waiting.is_empty() => self.ready.push_back(lane),
                    _ => drop(self.lanes.remove(&lane)),
                }
                let failed = matches!(result, Err(Unwritten::Failed(_)));
                self.written(connection, channel, send_id, result);
                failed
            }
            Done::MayJoin {
                connection,
                number,
                result,
            } => {
                self.reading -= 1;
                let failed = result.is_err();
                self.may_join(connection, number, result);
                failed
            }
            Done::Called { result } => {
                self.reading -= 1;
                let failed = result.is_err();
                self.looked_at_calls(result);
                failed
            }
        };
        if !failed {
            self.retry(now);
        }
        self.start_reads();
        self.start_tails();
        self.start_writes();
        self.tell_calls();
    }

    fn entered(
        &mut self,
        connection: C,
        number: u64,
        session: SessionId,
        result: Result<Option<Access>, Failure>,
        now: Instant,
    ) {
        let access = match result {
            Ok(Some(access)) => access,
            Ok(None) => return self.acts.push(Act::Refuse(connection)),
            Err(_) => return self.acts.push(Act::Defer(connection)),
        };
        // Most often the one before is dead, and nobody has noticed yet.
        if let Some(&before) = self.sessions.get(&session) {
            // The answers of the database came in another order than the connections.
            if self.peers.get(&before).is_some_and(|p| p.number > number) {
                return self.acts.push(Act::Defer(connection));
            }
            let why = "the session has connected anew";
            self.close(before, Code(close::REPLACED), why);
        }
        self.sessions.insert(session, connection);
        self.users.entry(access.user).or_default().push(connection);
        self.peers.insert(
            connection,
            Peer {
                user: access.user,
                session,
                number,
                until: now + access.holds_for,
                hello_until: Some(now + HELLO_WITHIN),
                positions: None,
                at: HashMap::new(),
                behind: BTreeMap::new(),
                lagging: false,
                reading: false,
                queued: false,
                wants_list: false,
                unsure: false,
                renewal: None,
                lanes: HashMap::new(),
                unanswered: 0,
                refusals: 0,
                call: None,
                wants_call: false,
                calls: BTreeSet::new(),
            },
        );
        self.acts.push(Act::Accept(connection));
    }

    fn renewed(&mut self, connection: C, result: Result<Option<Access>, Failure>, now: Instant) {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        peer.reading = false;
        match result {
            Ok(Some(access)) if access.user == peer.user => {
                peer.until = now + access.holds_for;
                // In case nobody told that something changed.
                peer.look_again();
            }
            // It was replaced already, by the one that comes next.
            Ok(_) if peer.renewal.is_some() => {}
            Ok(_) => {
                let code = Code(close::UNAUTHORIZED);
                self.close(connection, code, "the token does not hold");
                return;
            }
            // The one from before still holds for a while. When it runs out, the client comes
            // back with the new one.
            Err(_) => {}
        }
        self.want(connection);
    }

    fn listed(&mut self, connection: C, result: Result<Option<Vec<(i64, i64)>>, Failure>) {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        peer.reading = false;
        let list = match result {
            Ok(Some(list)) => list,
            Ok(None) => {
                let session = peer.session;
                return self.ended(&[session]);
            }
            // It may read what it may not any more, so it cannot stay.
            Err(_) => {
                let why = "the database does not answer";
                return self.close(connection, Code::TRY_AGAIN_LATER, why);
            }
        };
        let positions = peer.positions.take().unwrap_or_default();
        let may_read: HashSet<i64> = list.iter().map(|(channel, _)| *channel).collect();
        let had = positions.keys().chain(peer.at.keys());
        let gone: BTreeSet<i64> = had.filter(|id| !may_read.contains(id)).copied().collect();
        for channel in gone {
            self.gone(connection, channel);
        }
        self.check_place(connection, |channel| may_read.contains(&channel));
        for (channel, last) in list {
            self.reads(connection, channel, last, positions.get(&channel).copied());
        }
        if let Some(peer) = self.peers.get_mut(&connection) {
            // If something changed while they were read, they are read once more.
            peer.unsure = peer.wants_list;
        }
        self.tell_missed_calls(connection);
        self.want(connection);
    }

    /// The client may read a channel whose last event is `last`, and has it up to `position`.
    fn reads(&mut self, connection: C, id: i64, last: i64, position: Option<i64>) {
        let channel = self.channels.entry(id).or_insert_with(|| Channel {
            head: last,
            readers: HashSet::new(),
            tail: Tail::Known,
        });
        // What was written may be told in a moment, or never: the connection to the database may
        // have broken when it was.
        let untold = channel.head < last;
        if channel.readers.is_empty() {
            channel.head = channel.head.max(last);
        }
        let others = !channel.readers.is_empty();
        let end = channel.head.max(last);
        let new = channel.readers.insert(connection);
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        if new {
            if self.calls.is_on(id) {
                peer.calls.insert(id);
            }
            match position {
                Some(at) if at <= last => {
                    peer.at.insert(id, at);
                    if at < end {
                        peer.behind.insert(id, end);
                    }
                }
                _ => self.resync(connection, id, end),
            }
        }
        if untold && others {
            self.doubt(id);
        }
    }

    /// The client drops what it has of the channel, and goes on after `end`.
    fn resync(&mut self, connection: C, channel: i64, end: i64) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.at.insert(channel, end);
            peer.behind.remove(&channel);
            let resync = Resync {
                channel_id: channel.cast_unsigned(),
                sequence: end.cast_unsigned(),
            };
            self.send(connection, ServerFrameKind::Resync(resync));
        }
    }

    fn gone(&mut self, connection: C, id: i64) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.at.remove(&id);
            peer.behind.remove(&id);
            peer.calls.remove(&id);
        }
        if let Some(channel) = self.channels.get_mut(&id) {
            channel.readers.remove(&connection);
        }
        let gone = ChannelGone {
            channel_id: id.cast_unsigned(),
        };
        self.send(connection, ServerFrameKind::ChannelGone(gone));
        self.check_place(connection, |channel| channel != id);
    }

    fn caught_up(&mut self, connection: C, result: Result<Pages, Failure>) {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        peer.reading = false;
        let Ok(channels) = result else {
            let why = "the database does not answer";
            return self.close(connection, Code::TRY_AGAIN_LATER, why);
        };
        let read = channels.iter().flat_map(|(_, events)| events).map(Vec::len);
        debug_assert!(read.sum::<usize>() <= PAGE as usize);
        for (channel, events) in channels {
            let Some(events) = events else {
                self.gone(connection, channel);
                continue;
            };
            let first = events.first().map(|event| event.sequence.cast_signed());
            // It may have been sent some of them meanwhile, but none that come after a gap.
            let peer = self.peers.get(&connection);
            let at = peer.and_then(|peer| peer.at.get(&channel)).copied();
            let at = at.unwrap_or(0);
            let lacks = first.is_none_or(|first| first > at + 1);
            for event in events {
                let Some(peer) = self.peers.get_mut(&connection) else {
                    return;
                };
                let Some(at) = peer.at.get_mut(&channel) else {
                    break;
                };
                if event.sequence.cast_signed() == *at + 1 {
                    *at += 1;
                    self.send(connection, ServerFrameKind::Event(event));
                }
            }
            let Some(peer) = self.peers.get_mut(&connection) else {
                return;
            };
            let end = peer.behind.get(&channel).copied().unwrap_or(0);
            if peer.at.get(&channel).is_none_or(|at| *at >= end) {
                peer.behind.remove(&channel);
            } else if lacks {
                // The log does not have what comes next.
                self.resync(connection, channel, end);
            }
        }
        self.want(connection);
    }

    fn tailed(&mut self, id: i64, after: Option<i64>, result: Result<Log, Failure>, now: Instant) {
        let Some(channel) = self.channels.get_mut(&id) else {
            return;
        };
        let mut again = channel.tail == Tail::Reading { again: true };
        channel.tail = Tail::Known;
        let (last, events) = match result {
            Ok(Some(log)) => log,
            Ok(None) => {
                // A client made it up.
                if channel.readers.is_empty() {
                    self.channels.remove(&id);
                }
                return;
            }
            Err(_) => {
                self.doubtful.insert(id, now + READ_AGAIN);
                return;
            }
        };
        let went_on = !events.is_empty();
        for event in events {
            self.publish(event);
        }
        if let Some(channel) = self.channels.get_mut(&id) {
            if channel.readers.is_empty() {
                channel.head = channel.head.max(last);
            } else if channel.head < last {
                // There is more, or someone began to read the channel meanwhile.
                again |= went_on || after.is_none();
                if !went_on && after == Some(channel.head) {
                    // The log has a hole here. Each client learns that when it reads on.
                    self.skip(id, last);
                }
            }
        }
        if again {
            self.doubt(id);
        }
    }

    /// Goes on at `last` in a channel, as nothing can be read that comes before it.
    fn skip(&mut self, id: i64, last: i64) {
        let Some(channel) = self.channels.get_mut(&id) else {
            return;
        };
        channel.head = last;
        for connection in channel.readers.iter().copied().collect::<Vec<_>>() {
            if let Some(peer) = self.peers.get_mut(&connection)
                && peer.at.get(&id).is_some_and(|at| *at < last)
            {
                peer.behind.insert(id, last);
                self.want(connection);
            }
        }
    }

    fn written(
        &mut self,
        connection: C,
        channel: i64,
        send_id: [u8; 16],
        result: Result<(Sent, Option<Event>), Unwritten>,
    ) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.unanswered -= 1;
            if let Some((_, waiting)) = peer.lanes.get_mut(&channel) {
                *waiting -= 1;
                if *waiting == 0 {
                    peer.lanes.remove(&channel);
                }
            }
        }
        let failure = match result {
            Ok((sent, event)) => {
                let answer = MessageSent {
                    send_id: send_id.to_vec(),
                    channel_id: sent.channel.cast_unsigned(),
                    sequence: sent.sequence.cast_unsigned(),
                    created_at_ms: sent.created_at_ms,
                };
                self.send(connection, ServerFrameKind::MessageSent(answer));
                self.told(sent.channel, sent.sequence, event);
                return;
            }
            Err(Unwritten::Refused(code)) => {
                self.error(connection, code, Some(send_id), None);
                if code == ErrorCode::NOT_ALLOWED
                    && let Some(peer) = self.peers.get_mut(&connection)
                    && peer.at.contains_key(&channel)
                {
                    peer.look_again();
                    self.want(connection);
                }
                return;
            }
            Err(Unwritten::NoRole) => {
                // Unlike above, this says nothing about which channels the user is in.
                self.error(connection, ErrorCode::NOT_ALLOWED, Some(send_id), None);
                return;
            }
            Err(Unwritten::Failed(failure)) => failure,
        };
        let code = ErrorCode::INTERNAL;
        self.error(connection, code, Some(send_id), Some(RETRY));
        if failure == Failure::Unknown {
            self.doubt(channel);
        }
    }

    /// Something else than a client's message was written to a channel's log, or nobody knows whether
    /// it was.
    pub(crate) fn logged(&mut self, channel: i64, event: Option<Event>) {
        match event {
            Some(event) => self.told(channel, event.sequence.cast_signed(), Some(event)),
            None => self.doubt(channel),
        }
    }

    /// The channel's log goes at least up to `sequence`.
    fn told(&mut self, id: i64, sequence: i64, event: Option<Event>) {
        let channel = self.channels.entry(id).or_insert_with(|| Channel {
            head: sequence,
            readers: HashSet::new(),
            tail: Tail::Known,
        });
        if sequence <= channel.head {
            return;
        }
        if channel.readers.is_empty() {
            channel.head = sequence;
        } else if sequence == channel.head + 1
            && let Some(event) = event
        {
            self.publish(event);
        } else {
            self.doubt(id);
        }
    }

    /// Gives an event to all who have the one before it.
    fn publish(&mut self, event: Event) {
        let id = event.channel_id.cast_signed();
        let sequence = event.sequence.cast_signed();
        let Some(channel) = self.channels.get_mut(&id) else {
            return;
        };
        if sequence <= channel.head {
            return;
        }
        channel.head = sequence;
        let mut to = Vec::with_capacity(channel.readers.len());
        let mut behind = Vec::new();
        for connection in &channel.readers {
            let Some(peer) = self.peers.get_mut(connection) else {
                continue;
            };
            let Some(at) = peer.at.get_mut(&id) else {
                continue;
            };
            if *at >= sequence {
                continue;
            }
            if *at + 1 == sequence && !peer.lagging && !peer.unsure {
                *at = sequence;
                to.push(*connection);
            } else {
                peer.behind.insert(id, sequence);
                behind.push(*connection);
            }
        }
        if !to.is_empty() {
            let frame = frame(ServerFrameKind::Event(event));
            self.acts.push(Act::Publish(to, frame));
        }
        for connection in behind {
            self.want(connection);
        }
    }

    fn send(&mut self, connection: C, kind: ServerFrameKind) {
        if self.peers.contains_key(&connection) {
            self.acts.push(Act::Send(connection, frame(kind)));
        }
    }

    fn error(
        &mut self,
        connection: C,
        code: ErrorCode,
        send_id: Option<[u8; 16]>,
        retry_after: Option<Duration>,
    ) {
        let error = Error {
            code,
            send_id: send_id.map(|id| id.to_vec()),
            retry_after_ms: retry_after.map(millis),
        };
        self.send(connection, ServerFrameKind::Error(error));
    }
}

/// Rounded up: a client that comes back a moment too early is refused again.
fn millis(wait: Duration) -> u32 {
    wait.as_nanos().div_ceil(1_000_000) as u32
}

fn frame(kind: ServerFrameKind) -> Frame {
    Frame(ServerFrame { kind: Some(kind) }.encode())
}
