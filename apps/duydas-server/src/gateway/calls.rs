//! Who is in which call (ADR 0115). The voice itself goes another way: see `voice`.
//!
//! A place in a call begins with a client's `JoinCall`. The database says whether the user may, the
//! voice thread makes the place, and once the client's voice has a way to the server, the others see
//! it. It ends with the connection that asked for it, or when the user may not be there any more.
//! That is looked up again every few seconds as long as anybody is in a call.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::hash::Hash;
use std::mem;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use duydas_net::base64;
use duydas_proto::v1::{
    Address, CallEnded, CallJoined, CallMember, CallState, ErrorCode, JoinCall, ServerFrameKind,
};
use duydas_sys::crypto;
use duydas_voice::ice::{Credentials, is_tunnel};

use super::{Act, Failure, Gateway, Job, RETRY, Reader, SENDERS, SessionId, frame, millis};
use crate::limit::Limit;
use crate::sfu::{self, JoinError};
use crate::voice::{Command, News};

/// A user may join this many times at once, and then once in each such time. Each time the server
/// does a handshake.
const JOINS: u32 = 5;
pub(super) const EACH_JOIN: Duration = Duration::from_secs(3);
/// How often a user may mute themselves or not, as all who read the channel hear of it.
const MUTES: u32 = 20;
const EACH_MUTE: Duration = Duration::from_millis(500);
/// Datagrams that a client may send through its tunnel at once, and how often another one. Its voice
/// is 50 a second.
const DATAGRAMS: u32 = 200;
const EACH_DATAGRAM: Duration = Duration::from_millis(10);
/// For how long after it broke a client may come back into a call by itself. Ours does for two minutes.
pub(super) const COMES_BACK: Duration = Duration::from_secs(300);

/// What a user may do in a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Voice {
    /// The user's name.
    pub name: String,
    pub may_speak: bool,
}

/// How far a place has come.
#[derive(Debug)]
enum Stage {
    /// The database is asked, or will be. Then the voice thread needs this.
    Asking(Box<(Credentials, [u8; 32])>),
    /// The voice thread was asked.
    Joining,
    /// The client is told how to get there.
    Connecting(u32),
    /// The others see it, as this source.
    In(u32),
}

/// What lets a client have its voice go through a WebSocket (ADR 0120): the number of its place, and
/// a secret.
pub(crate) struct Ticket {
    number: u64,
    secret: [u8; 32],
}

impl Ticket {
    const PREFIX: &str = "duydas_v_";

    fn new(number: u64) -> Result<Self, crypto::Error> {
        let mut secret = [0; 32];
        crypto::fill_random(&mut secret)?;
        Ok(Self { number, secret })
    }

    /// The ticket in `text`, if it looks like one.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let bytes = base64::decode(text.strip_prefix(Self::PREFIX)?)?;
        let (number, secret) = bytes.split_first_chunk()?;
        Some(Self {
            number: u64::from_be_bytes(*number),
            secret: secret.try_into().ok()?,
        })
    }

    /// What the client gets. It is a secret.
    fn text(&self) -> String {
        let bytes = [&self.number.to_be_bytes()[..], &self.secret].concat();
        format!("{}{}", Self::PREFIX, base64::encode(&bytes))
    }

    /// Takes as long wherever the two differ.
    fn is(&self, other: &Self) -> bool {
        let bytes = self.secret.iter().zip(&other.secret);
        let differ = bytes.fold(0, |differ, (a, b)| differ | (a ^ b));
        self.number == other.number && std::hint::black_box(differ) == 0
    }
}

impl fmt::Debug for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ticket({})", self.number)
    }
}

/// The WebSocket that a place's voice goes through.
#[derive(Debug)]
struct Tunnel<C> {
    connection: C,
    /// When all that came through it is allowed again.
    until: Instant,
}

/// Someone's place in a call.
#[derive(Debug)]
struct Place<C> {
    connection: C,
    join_id: u64,
    user: i64,
    session: SessionId,
    /// When it was asked for.
    at: Instant,
    channel: i64,
    muted: bool,
    /// Known once the database has answered.
    voice: Option<Voice>,
    stage: Stage,
    /// The client has it once it knows how to get to the voice.
    ticket: Option<Ticket>,
    tunnel: Option<Tunnel<C>>,
}

#[derive(Debug)]
pub(super) struct Calls<C> {
    /// How many can be in a call. 0 if there is no voice.
    pub(super) most: u32,
    last: u64,
    /// By their number. No number is used again, so what comes too late is about nobody.
    places: BTreeMap<u64, Place<C>>,
    /// A user has one place.
    pub(super) users: HashMap<i64, u64>,
    /// The session with which a user was in a call last, and when they joined there.
    pub(super) from: HashMap<i64, (SessionId, Instant)>,
    /// Those whom the others see.
    channels: HashMap<i64, BTreeSet<u64>>,
    /// The places whose voice goes through these connections.
    tunnels: HashMap<C, u64>,
    /// Those that are to be closed.
    given_up: Vec<C>,
    /// Channels in which something has changed that nobody was told yet.
    changed: BTreeSet<i64>,
    /// Places that ended, whose clients were not told yet.
    ended: Vec<(C, CallEnded)>,
    /// [`Act::TellCalls`] was asked for.
    telling: bool,
    /// The database is being asked who may still be there, or will be.
    pub(super) looking: bool,
    joining: Limit<i64>,
    muting: Limit<i64>,
}

impl<C> Calls<C> {
    pub(super) fn new(most: u32) -> Self {
        Self {
            most,
            last: 0,
            places: BTreeMap::new(),
            users: HashMap::new(),
            from: HashMap::new(),
            channels: HashMap::new(),
            tunnels: HashMap::new(),
            given_up: Vec::new(),
            changed: BTreeSet::new(),
            ended: Vec::new(),
            telling: false,
            looking: false,
            joining: Limit::new(JOINS, EACH_JOIN, SENDERS),
            muting: Limit::new(MUTES, EACH_MUTE, SENDERS),
        }
    }

    /// Whether anyone is in the call of this channel.
    pub(super) fn is_on(&self, channel: i64) -> bool {
        self.channels.contains_key(&channel)
    }

    /// Whether the user has joined with another session within this time. It counts too if they have
    /// left there: they are not where this one is.
    fn is_elsewhere(&self, user: i64, session: SessionId, within: Duration, now: Instant) -> bool {
        let place = (self.users.get(&user)).and_then(|number| self.places.get(number));
        let joined = place.map(|place| (place.session, place.at));
        let mut joined = joined.into_iter().chain(self.from.get(&user).copied());
        joined.any(|(other, at)| other != session && now.saturating_duration_since(at) < within)
    }

    fn state(&self, channel: i64) -> ServerFrameKind {
        let numbers = self.channels.get(&channel).into_iter().flatten();
        let members = numbers.filter_map(|number| {
            let place = self.places.get(number)?;
            let voice = place.voice.as_ref()?;
            let Stage::In(ssrc) = place.stage else {
                return None;
            };
            Some(CallMember {
                user_id: place.user.cast_unsigned(),
                name: voice.name.clone(),
                ssrc,
                muted: place.muted,
                may_speak: voice.may_speak,
            })
        });
        ServerFrameKind::CallState(CallState {
            channel_id: channel.cast_unsigned(),
            members: members.collect(),
        })
    }
}

impl<C: Copy + Eq + Hash> Gateway<C> {
    pub(super) fn join_call(&mut self, connection: C, join: JoinCall, now: Instant) {
        let Some(peer) = self.peers.get(&connection) else {
            return;
        };
        let (user, session) = (peer.user, peer.session);
        // Also if this is refused, so that the client knows where it is: where it asked for last,
        // or nowhere.
        if let Some(number) = peer.call {
            self.end_place(number, None);
        }
        let refuse = |code, wait| CallEnded {
            join_id: join.join_id,
            code,
            retry_after_ms: wait,
        };
        let within = Duration::from_millis(join.since_ms.into());
        let mut refused = None;
        if self.calls.most == 0 {
            refused = Some(refuse(ErrorCode::CALL_NO_VOICE, None));
        } else if let Some(wait) = self.calls.joining.take(user, now) {
            refused = Some(refuse(ErrorCode::RATE_LIMITED, Some(millis(wait))));
        } else if self.calls.is_elsewhere(user, session, within, now) {
            refused = Some(refuse(ErrorCode::CALL_ELSEWHERE, None));
        }
        let client = Credentials::new(&join.ice_username, &join.ice_password);
        let fingerprint = <[u8; 32]>::try_from(&join.fingerprint[..]);
        let (refused, client) = match (refused, client, fingerprint) {
            (None, Ok(client), Ok(fingerprint)) => (None, Some((client, fingerprint))),
            (None, ..) => (Some(refuse(ErrorCode::INVALID, None)), None),
            (refused, ..) => (refused, None),
        };
        if let Some(refused) = refused {
            if self.is_refused_too_often(connection) {
                return;
            }
            self.send(connection, ServerFrameKind::CallEnded(refused));
            return;
        }
        let Some(client) = client else {
            return;
        };
        if let Some(&before) = self.calls.users.get(&user) {
            self.end_place(before, Some(ErrorCode::CALL_ELSEWHERE));
        }
        self.calls.last += 1;
        let number = self.calls.last;
        (self.calls.from).retain(|_, (_, at)| now.saturating_duration_since(*at) < COMES_BACK);
        self.calls.users.insert(user, number);
        let place = Place {
            connection,
            join_id: join.join_id,
            user,
            session,
            at: now,
            // No channel has the number 0, so nobody may.
            channel: i64::try_from(join.channel_id).unwrap_or(0),
            muted: join.muted,
            voice: None,
            stage: Stage::Asking(Box::new(client)),
            ticket: None,
            tunnel: None,
        };
        self.calls.places.insert(number, place);
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.call = Some(number);
            peer.refusals = 0;
            peer.wants_call = true;
        }
        self.want(connection);
    }

    pub(super) fn leave_call(&mut self, connection: C, join_id: u64) {
        if let Some(number) = self.peers.get(&connection).and_then(|peer| peer.call)
            && (self.calls.places.get(&number)).is_some_and(|place| place.join_id == join_id)
        {
            self.end_place(number, None);
        }
    }

    pub(super) fn set_muted(&mut self, connection: C, muted: bool, now: Instant) {
        let Some(peer) = self.peers.get(&connection) else {
            return;
        };
        let Some(number) = peer.call else {
            return;
        };
        if self.calls.muting.take(peer.user, now).is_some() {
            let code = duydas_net::websocket::Code::POLICY_VIOLATION;
            self.close(connection, code, "muted and not, too often");
            return;
        }
        if let Some(place) = self.calls.places.get_mut(&number)
            && mem::replace(&mut place.muted, muted) != muted
            && matches!(place.stage, Stage::In(_))
        {
            let channel = place.channel;
            self.call_changed(channel);
        }
    }

    /// The job with which the database is asked whether the user may join, if it still matters.
    pub(super) fn ask_to_join(&self, connection: C, number: u64) -> Option<Job<C>> {
        let place = self.calls.places.get(&number)?;
        Some(Job::Join {
            connection,
            number,
            user: place.user,
            channel: place.channel,
        })
    }

    pub(super) fn may_join(
        &mut self,
        connection: C,
        number: u64,
        result: Result<Option<Voice>, Failure>,
    ) {
        if let Some(peer) = self.peers.get_mut(&connection) {
            peer.reading = false;
            self.want(connection);
        }
        let Some(place) = self.calls.places.get_mut(&number) else {
            return;
        };
        let voice = match result {
            Ok(Some(voice)) => voice,
            Ok(None) => return self.end_place(number, Some(ErrorCode::NOT_ALLOWED)),
            Err(_) => return self.end_place(number, Some(ErrorCode::INTERNAL)),
        };
        let may_speak = voice.may_speak;
        place.voice = Some(voice);
        if let Stage::Asking(client) = mem::replace(&mut place.stage, Stage::Joining) {
            let (client, fingerprint) = *client;
            self.acts.push(Act::Voice(Command::Join {
                number,
                room: place.channel.cast_unsigned(),
                client,
                fingerprint,
                may_speak,
            }));
        }
    }

    /// The voice thread has something to say.
    pub(crate) fn heard(&mut self, news: News) {
        match news {
            News::Joined(number, result) => self.joined(number, *result),
            News::Connected(number) => {
                if let Some(place) = self.calls.places.get_mut(&number)
                    && let Stage::Connecting(ssrc) = place.stage
                {
                    place.stage = Stage::In(ssrc);
                    // Not before: a try that came to nothing takes them nowhere.
                    self.calls
                        .from
                        .insert(place.user, (place.session, place.at));
                    let channel = place.channel;
                    self.calls
                        .channels
                        .entry(channel)
                        .or_default()
                        .insert(number);
                    self.call_changed(channel);
                }
            }
            News::Gone(number) => self.end_place(number, Some(ErrorCode::CALL_LOST)),
            News::Tunnel(number, datagram) => {
                let place = self.calls.places.get(&number);
                if let Some(tunnel) = place.and_then(|place| place.tunnel.as_ref()) {
                    self.acts.push(Act::Tunnel(tunnel.connection, datagram));
                }
            }
            News::Look => self.look_at_calls(),
            News::Over => {
                self.calls.most = 0;
                let numbers: Vec<_> = self.calls.places.keys().copied().collect();
                for number in numbers {
                    self.end_place(number, Some(ErrorCode::INTERNAL));
                }
            }
        }
    }

    fn joined(&mut self, number: u64, result: Result<sfu::Place, JoinError>) {
        let Some(place) = self.calls.places.get_mut(&number) else {
            // It was given up meanwhile, and the voice thread was told so.
            return;
        };
        let joined = match result {
            Ok(joined) => joined,
            Err(JoinError::RoomFull | JoinError::ServerFull) => {
                return self.end_place(number, Some(ErrorCode::TOO_MANY));
            }
            Err(JoinError::Transport(_)) => {
                return self.end_place(number, Some(ErrorCode::INTERNAL));
            }
        };
        place.stage = Stage::Connecting(joined.ssrc);
        // Without one it still has UDP.
        place.ticket = Ticket::new(number).ok();
        let candidates = joined.candidates.iter();
        let candidates = candidates.filter(|candidate| !is_tunnel(candidate.address));
        let addresses = candidates.map(|candidate| Address {
            ip: match candidate.address.ip() {
                IpAddr::V4(ip) => ip.octets().to_vec(),
                IpAddr::V6(ip) => ip.octets().to_vec(),
            },
            port: candidate.address.port().into(),
        });
        let answer = CallJoined {
            join_id: place.join_id,
            ssrc: joined.ssrc,
            ice_username: joined.credentials.ufrag().to_owned(),
            ice_password: joined.credentials.password().to_owned(),
            fingerprint: joined.fingerprint.to_vec(),
            addresses: addresses.collect(),
            ticket: place.ticket.as_ref().map(Ticket::text).unwrap_or_default(),
        };
        let connection = place.connection;
        self.send(connection, ServerFrameKind::CallJoined(answer));
    }

    /// The voice of the ticket's place goes through this connection from now on, if the ticket holds.
    /// Says whether it does. The connection is told of as any other from then on.
    pub(crate) fn enter_tunnel(&mut self, connection: C, ticket: &Ticket, now: Instant) -> bool {
        let place = self.calls.places.get_mut(&ticket.number);
        let Some(place) = place.filter(|it| it.ticket.as_ref().is_some_and(|its| its.is(ticket)))
        else {
            return false;
        };
        let tunnel = Tunnel {
            connection,
            until: now,
        };
        let before = place.tunnel.replace(tunnel);
        self.calls.tunnels.insert(connection, ticket.number);
        if let Some(before) = before {
            self.give_up_tunnel(before.connection);
        }
        true
    }

    fn give_up_tunnel(&mut self, connection: C) {
        self.calls.tunnels.remove(&connection);
        self.calls.given_up.push(connection);
        self.tell_calls_later();
    }

    /// Whether this connection is a tunnel. What came through it goes to the voice then.
    pub(super) fn tunnelled(&mut self, connection: C, bytes: &[u8], now: Instant) -> bool {
        let Some(&number) = self.calls.tunnels.get(&connection) else {
            // What comes until it is closed is for nobody.
            return self.calls.given_up.contains(&connection);
        };
        let tunnel = (self.calls.places.get_mut(&number)).and_then(|it| it.tunnel.as_mut());
        if let Some(tunnel) = tunnel {
            let until = tunnel.until.max(now) + EACH_DATAGRAM;
            if until <= now + EACH_DATAGRAM * DATAGRAMS {
                tunnel.until = until;
                let command = Command::Tunnelled(number, bytes.to_vec());
                self.acts.push(Act::Voice(command));
            }
        }
        true
    }

    /// If the connection was a tunnel, its place has none now. The client may open another one.
    pub(super) fn tunnel_closed(&mut self, connection: C) {
        self.calls.given_up.retain(|it| *it != connection);
        if let Some(number) = self.calls.tunnels.remove(&connection)
            && let Some(place) = self.calls.places.get_mut(&number)
        {
            place.tunnel = None;
        }
    }

    /// Ends a place. Its client is told why, unless it knows.
    pub(super) fn end_place(&mut self, number: u64, why: Option<ErrorCode>) {
        let Some(place) = self.calls.places.remove(&number) else {
            return;
        };
        if self.calls.users.get(&place.user) == Some(&number) {
            self.calls.users.remove(&place.user);
        }
        if let Some(peer) = self.peers.get_mut(&place.connection)
            && peer.call == Some(number)
        {
            peer.call = None;
            peer.wants_call = false;
        }
        if !matches!(place.stage, Stage::Asking(_)) {
            self.acts.push(Act::Voice(Command::Leave(number)));
        }
        if let Some(tunnel) = place.tunnel {
            self.give_up_tunnel(tunnel.connection);
        }
        if let Some(there) = self.calls.channels.get_mut(&place.channel)
            && there.remove(&number)
        {
            if there.is_empty() {
                self.calls.channels.remove(&place.channel);
            }
            self.call_changed(place.channel);
        }
        if let Some(code) = why {
            let ended = CallEnded {
                join_id: place.join_id,
                code,
                retry_after_ms: (code == ErrorCode::INTERNAL).then(|| millis(RETRY)),
            };
            self.calls.ended.push((place.connection, ended));
            self.tell_calls_later();
        }
    }

    /// The user of this connection may read only these channels.
    pub(super) fn check_place(&mut self, connection: C, may_read: impl Fn(i64) -> bool) {
        if let Some(number) = self.peers.get(&connection).and_then(|peer| peer.call)
            && (self.calls.places.get(&number)).is_some_and(|place| !may_read(place.channel))
        {
            self.end_place(number, Some(ErrorCode::NOT_ALLOWED));
        }
    }

    /// Asks the database who may still be in the calls.
    pub(super) fn look_at_calls(&mut self) {
        if !self.calls.looking && !self.calls.places.is_empty() {
            self.calls.looking = true;
            // Before all others, however many come back at once: it is one query.
            self.reads.push_front(Reader::Calls);
            self.start_reads();
        }
    }

    pub(super) fn who_is_called(&self) -> Vec<(u64, i64, i64)> {
        let places = self.calls.places.iter();
        places
            .filter(|(_, place)| place.voice.is_some())
            .map(|(number, place)| (*number, place.user, place.channel))
            .collect()
    }

    pub(super) fn looked_at_calls(&mut self, result: Result<Vec<(u64, Option<Voice>)>, Failure>) {
        self.calls.looking = false;
        // Without an answer they stay, until the next one.
        for (number, voice) in result.unwrap_or_default() {
            let Some(voice) = voice else {
                self.end_place(number, Some(ErrorCode::NOT_ALLOWED));
                continue;
            };
            let Some(place) = self.calls.places.get_mut(&number) else {
                continue;
            };
            let may_speak = voice.may_speak;
            let before = place.voice.replace(voice);
            if before == place.voice {
                continue;
            }
            if before.is_none_or(|before| before.may_speak != may_speak) {
                let command = Command::MaySpeak(number, may_speak);
                self.acts.push(Act::Voice(command));
            }
            if matches!(place.stage, Stage::In(_)) {
                let channel = place.channel;
                self.call_changed(channel);
            }
        }
    }

    fn call_changed(&mut self, channel: i64) {
        self.calls.changed.insert(channel);
        self.tell_calls_later();
    }

    /// Others are to hear of it, who may not be at hand now.
    fn tell_calls_later(&mut self) {
        if !mem::replace(&mut self.calls.telling, true) {
            self.acts.push(Act::TellCalls);
        }
    }

    /// Tells everyone what has changed in the calls. This is what follows [`Act::TellCalls`].
    pub(crate) fn tell_calls(&mut self) {
        self.calls.telling = false;
        for connection in mem::take(&mut self.calls.given_up) {
            let code = duydas_net::websocket::Code::NORMAL;
            self.acts.push(Act::Close(connection, code, ""));
        }
        for (connection, ended) in mem::take(&mut self.calls.ended) {
            self.send(connection, ServerFrameKind::CallEnded(ended));
        }
        for id in mem::take(&mut self.calls.changed) {
            let Some(channel) = self.channels.get(&id) else {
                continue;
            };
            let mut to = Vec::with_capacity(channel.readers.len());
            for connection in &channel.readers {
                if let Some(peer) = self.peers.get_mut(connection) {
                    if peer.lagging || peer.unsure {
                        peer.calls.insert(id);
                    } else {
                        peer.calls.remove(&id);
                        to.push(*connection);
                    }
                }
            }
            if !to.is_empty() {
                let frame = frame(self.calls.state(id));
                self.acts.push(Act::Publish(to, frame));
            }
        }
    }

    /// Tells this one what it has missed.
    pub(super) fn tell_missed_calls(&mut self, connection: C) {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return;
        };
        if peer.lagging || peer.unsure {
            return;
        }
        for channel in mem::take(&mut peer.calls) {
            let state = self.calls.state(channel);
            self.send(connection, state);
        }
    }

    /// Whether the connection is closed, as it goes on asking for what it was refused.
    fn is_refused_too_often(&mut self, connection: C) -> bool {
        let Some(peer) = self.peers.get_mut(&connection) else {
            return true;
        };
        peer.refusals += 1;
        let is_too_often = peer.refusals >= super::REFUSALS;
        if is_too_often {
            let code = duydas_net::websocket::Code::POLICY_VIOLATION;
            self.close(connection, code, "it was told to wait, and does not");
        }
        is_too_often
    }

    #[cfg(test)]
    pub(super) fn call_of(&self, connection: C) -> Option<(i64, bool)> {
        let place = self.calls.places.get(&self.peers.get(&connection)?.call?)?;
        Some((place.channel, matches!(place.stage, Stage::In(_))))
    }

    #[cfg(test)]
    pub(super) fn tunnels(&self) -> BTreeSet<C>
    where
        C: Ord,
    {
        self.calls.tunnels.keys().copied().collect()
    }

    /// What has to be true at any time.
    #[cfg(test)]
    pub(super) fn check_calls(&self) {
        let calls = &self.calls;
        for (connection, number) in &calls.tunnels {
            let tunnel = calls.places[number].tunnel.as_ref();
            assert!(tunnel.is_some_and(|it| it.connection == *connection));
        }
        let have = calls.places.values().filter(|it| it.tunnel.is_some());
        assert_eq!(have.count(), calls.tunnels.len());
        for (number, place) in &calls.places {
            assert_eq!(calls.users.get(&place.user), Some(number));
            let peer = &self.peers[&place.connection];
            assert_eq!((peer.call, peer.user), (Some(*number), place.user));
            let is_asked = matches!(place.stage, Stage::Asking(_));
            assert!(is_asked || !peer.wants_call);
            let is_in = (calls.channels.get(&place.channel)).is_some_and(|it| it.contains(number));
            assert_eq!(is_in, matches!(place.stage, Stage::In(_)));
        }
        assert_eq!(calls.users.len(), calls.places.len());
        let shown: usize = calls.channels.values().map(BTreeSet::len).sum();
        let are_in = calls.places.values();
        let are_in = are_in.filter(|it| matches!(it.stage, Stage::In(_)));
        assert_eq!(shown, are_in.count());
        assert!(calls.channels.values().all(|there| !there.is_empty()));
        let places = self.peers.values().filter(|peer| peer.call.is_some());
        assert_eq!(places.count(), calls.places.len());
        let wants = |peer: &super::Peer| peer.wants_call && peer.call.is_none();
        assert!(!self.peers.values().any(wants));
    }
}
