//! The gateway against a database and clients that are only played. Jobs end in any order, some
//! fail, and what a client is sent is checked with each frame.

use super::*;
use duydas_proto::v1::{
    CallEnded, CallMember, ChannelPosition, EventKind, MessageCreated, MessageDeleted, Renew,
};
use duydas_voice::ice::{self, Agent, Credentials};
use std::collections::BTreeMap;

use crate::sfu;
use crate::voice::News;

mod in_calls;

/// Random numbers that are the same in each run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % end.max(1) as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

fn token(session: u8, secret: u8) -> Token {
    let digits = format!("{session:02x}").repeat(16) + &format!("{secret:02x}").repeat(32);
    Token::parse(Kind::Access, &format!("duydas_a_{digits}")).expect("a token")
}

/// What the client of a connection knows.
#[derive(Default)]
struct Client {
    user: i64,
    session: u8,
    open: bool,
    greeted: bool,
    /// Each channel it has, with the numbers of the events after the last `Resync`.
    has: BTreeMap<i64, i64>,
    waiting: HashSet<[u8; 16]>,
    /// The call it is in or wants to be in, with whether the server has given it a place.
    call: Option<(u64, i64, bool)>,
    /// Who is in the calls, as it was told.
    calls: BTreeMap<i64, Vec<CallMember>>,
    muted: bool,
}

/// Everything around the gateway.
struct World {
    gateway: Gateway<u32>,
    now: Instant,
    random: Random,
    logs: BTreeMap<i64, Vec<Event>>,
    members: BTreeSet<(i64, i64)>,
    /// Those whom no role lets write.
    mute: BTreeSet<i64>,
    /// Those who left a channel, and how long its log was when the gateway was told.
    left: BTreeMap<(i64, i64), i64>,
    /// The user of each session that goes on.
    sessions: BTreeMap<u8, i64>,
    clients: BTreeMap<u32, Client>,
    lagging: BTreeSet<u32>,
    jobs: Vec<Job<u32>>,
    results: Vec<Done<u32>>,
    /// Jobs and results that a test has put aside.
    aside: usize,
    /// What the deleted messages were, by their `send_id`.
    deleted: BTreeMap<[u8; 16], Event>,
    /// Deletions of which the gateway is not told yet, or that may have failed.
    untold: Vec<(i64, Option<Event>)>,
    /// Commits that nobody waits for any more. They still go through, or not. Whoever locks the
    /// channel waits for that.
    hanging: Vec<(i64, i64, [u8; 16], String)>,
    failures: bool,
    next: u32,
    /// The last close, and the last error, of any client.
    closed: Option<(u32, u16)>,
    error: Option<Error>,
    published: usize,
    resyncs: usize,
    caught_up: usize,
    tails: usize,
    replaced: usize,
    /// The places that the voice thread has, with the channel, and whether voice is passed on.
    places: BTreeMap<u64, (i64, bool)>,
    /// What it said that the gateway has not heard yet.
    news: VecDeque<News>,
    /// The gateway wants to tell of the calls.
    telling: bool,
    /// Those whom no role lets join calls, or speak there.
    no_calls: BTreeSet<i64>,
    no_voice: BTreeSet<i64>,
    /// Those who have another name now.
    renamed: BTreeSet<i64>,
    /// The last end of a place that a client was told of.
    ended: Option<CallEnded>,
    /// The tickets for the places that clients were given last.
    tickets: BTreeMap<u32, String>,
    /// The connections that are tunnels, with the ticket that they came with.
    tunnels: BTreeMap<u32, String>,
    /// What went through tunnels, to the voice thread and from it.
    to_voice: Vec<(u64, Vec<u8>)>,
    from_voice: Vec<(u32, Vec<u8>)>,
    /// How often a client saw someone else in a call.
    seen: usize,
}

const MOST_IN_CALL: u32 = 3;
const LOG: LogId = [6; 16];
const LARGEST_FILE: u64 = 7 << 20;

impl World {
    fn new(seed: u64) -> Self {
        Self {
            gateway: Gateway::new(LOG, LARGEST_FILE, MOST_IN_CALL),
            now: Instant::now(),
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            logs: (1..=3).map(|channel| (channel, Vec::new())).collect(),
            members: BTreeSet::new(),
            mute: BTreeSet::new(),
            left: BTreeMap::new(),
            sessions: BTreeMap::new(),
            clients: BTreeMap::new(),
            lagging: BTreeSet::new(),
            jobs: Vec::new(),
            results: Vec::new(),
            aside: 0,
            deleted: BTreeMap::new(),
            untold: Vec::new(),
            hanging: Vec::new(),
            failures: true,
            next: 0,
            closed: None,
            error: None,
            published: 0,
            resyncs: 0,
            caught_up: 0,
            tails: 0,
            replaced: 0,
            places: BTreeMap::new(),
            news: VecDeque::new(),
            telling: false,
            tickets: BTreeMap::new(),
            tunnels: BTreeMap::new(),
            to_voice: Vec::new(),
            from_voice: Vec::new(),
            no_calls: BTreeSet::new(),
            no_voice: BTreeSet::new(),
            renamed: BTreeSet::new(),
            ended: None,
            seen: 0,
        }
    }

    fn append(&mut self, channel: i64, author: i64, send_id: [u8; 16], content: String) -> Event {
        let log = self.logs.get_mut(&channel).expect("a channel");
        let event = Event {
            channel_id: channel.cast_unsigned(),
            sequence: log.len() as u64 + 1,
            kind: Some(EventKind::MessageCreated(MessageCreated {
                author_id: author.cast_unsigned(),
                created_at_ms: 0,
                content,
                send_id: send_id.to_vec(),
                author_name: format!("user{author}"),
                reply_to: 0,
                files: Vec::new(),
            })),
        };
        log.push(event.clone());
        event
    }

    fn page(&self, channel: i64, after: i64) -> Vec<Event> {
        let log = &self.logs[&channel];
        let from = usize::try_from(after).expect("a number").min(log.len());
        log[from..].iter().take(PAGE as usize).cloned().collect()
    }

    fn written(&self, send_id: [u8; 16]) -> Option<Event> {
        if let Some(event) = self.deleted.get(&send_id) {
            return Some(event.clone());
        }
        let mut all = self.logs.values().flatten();
        all.find(|event| matches!(&event.kind, Some(EventKind::MessageCreated(m)) if m.send_id == send_id))
            .cloned()
    }

    /// The commits that hang in a channel, or in any, come to their end.
    fn unhang(&mut self, channel: Option<i64>) {
        for commit in mem::take(&mut self.hanging) {
            if channel.is_some_and(|channel| channel != commit.0) {
                self.hanging.push(commit);
            } else if self.random.one_in(4) {
                // It was undone.
            } else {
                self.append(commit.0, commit.1, commit.2, commit.3);
            }
        }
    }

    /// Someone deletes a message, if there is that one, and the gateway hears of it later.
    fn delete(&mut self, channel: i64, message: usize) {
        self.unhang(Some(channel));
        if self.failures && self.random.one_in(4) {
            self.untold.push((channel, None));
            if self.random.one_in(2) {
                return;
            }
        }
        let log = self.logs.get_mut(&channel).expect("a channel");
        let sequence = message as u64 + 1;
        let Some(before) = log.get_mut(message) else {
            return;
        };
        let Some(EventKind::MessageCreated(created)) = &before.kind else {
            return;
        };
        let send_id = created.send_id.as_slice().try_into().expect("16 bytes");
        let gone = Some(EventKind::MessageDeleted(MessageDeleted { sequence }));
        let kind = gone.clone();
        let before = mem::replace(before, Event { kind, ..*before });
        self.deleted.insert(send_id, before);
        let event = Event {
            channel_id: channel.cast_unsigned(),
            sequence: log.len() as u64 + 1,
            kind: gone,
        };
        log.push(event.clone());
        self.untold.push((channel, Some(event)));
    }

    fn tell_deleted(&mut self) {
        if !self.untold.is_empty() {
            let at = self.random.below(self.untold.len());
            let (channel, event) = self.untold.swap_remove(at);
            self.gateway.logged(channel, event);
            self.follow();
        }
    }

    /// Does what the gateway asks for.
    fn follow(&mut self) {
        let acts = self.gateway.acts();
        self.obey(acts);
    }

    /// The same after something was told about one connection. Others are not at hand then.
    fn follow_one(&mut self, this: u32) {
        let acts = self.gateway.acts();
        for act in &acts {
            match act {
                Act::Run(_) | Act::Voice(_) | Act::TellCalls => {}
                Act::Accept(id) | Act::Refuse(id) | Act::Defer(id) => assert_eq!(*id, this),
                Act::Send(id, _) | Act::Close(id, ..) => assert_eq!(*id, this),
                Act::Publish(..) | Act::Tunnel(..) => panic!("for others"),
            }
        }
        self.obey(acts);
    }

    fn obey(&mut self, acts: Vec<Act<u32>>) {
        for act in acts {
            self.obey_only(act);
        }
        let reads = self.gateway.reading;
        let (writes, tails) = (self.gateway.writing, self.gateway.tailing);
        assert!(reads <= READS && writes <= WRITES && tails <= TAILS);
        let under_way = self.jobs.len() + self.results.len() + self.aside;
        assert_eq!(under_way, reads + writes + tails);
    }

    fn obey_only(&mut self, act: Act<u32>) {
        match act {
            Act::Accept(connection) => {
                self.clients.get_mut(&connection).expect("a client").open = true;
            }
            Act::Refuse(connection) | Act::Defer(connection) | Act::Close(connection, ..) => {
                if let Act::Close(_, code, _) = act {
                    self.closed = Some((connection, code.0));
                    self.replaced += usize::from(code.0 == close::REPLACED);
                }
                self.clients.remove(&connection);
                self.lagging.remove(&connection);
                self.tunnels.remove(&connection);
            }
            Act::Tunnel(connection, datagram) => {
                assert!(self.tunnels.contains_key(&connection));
                self.from_voice.push((connection, datagram.data().to_vec()));
            }
            Act::Send(connection, frame) => self.receive(connection, &frame.0),
            Act::Publish(to, frame) => {
                self.published += 1;
                for connection in to {
                    self.receive(connection, &frame.0);
                }
            }
            Act::Voice(command) => self.do_voice(command),
            Act::TellCalls => self.telling = true,
            Act::Run(job) => {
                if let Job::Tail { channel, after } = &job {
                    let read = !self.gateway.channels[channel].readers.is_empty();
                    assert_eq!(after.is_some(), read);
                }
                if let Job::CatchUp { connection, .. } = &job {
                    assert!(!self.lagging.contains(connection));
                }
                self.jobs.push(job);
            }
        }
    }

    fn receive(&mut self, connection: u32, frame: &[u8]) {
        let client = self.clients.get_mut(&connection).expect("a client");
        assert!(client.open);
        let kind = ServerFrame::decode(frame).expect("a frame").kind;
        match kind.expect("a kind") {
            ServerFrameKind::Ready(ready) => {
                assert_eq!(ready.user_id, client.user.cast_unsigned());
                assert_eq!(ready.max_in_call, self.gateway.calls.most);
                assert!(!client.greeted);
                client.greeted = true;
            }
            ServerFrameKind::Event(event) => {
                assert!(client.greeted);
                let channel = event.channel_id.cast_signed();
                let at = client.has.get_mut(&channel).expect("a channel it has");
                *at += 1;
                assert_eq!(event.sequence.cast_signed(), *at, "a gap, or one twice");
                let logged = &self.logs[&channel][*at as usize - 1];
                // It may have been on its way when it was deleted.
                let is_late = |created: &MessageCreated| {
                    let before = self.deleted.get(&created.send_id[..]);
                    before == Some(&event)
                };
                assert!(
                    event == *logged
                        || matches!(&event.kind, Some(EventKind::MessageCreated(c)) if is_late(c)),
                    "{event:?}, {logged:?}"
                );
                let left = self.left.get(&(channel, client.user));
                assert!(left.is_none_or(|last| *at <= *last), "they left before");
            }
            ServerFrameKind::Resync(resync) => {
                assert!(client.greeted);
                self.resyncs += 1;
                let (channel, end) = (resync.channel_id.cast_signed(), resync.sequence);
                assert!(end as usize <= self.logs[&channel].len());
                client.has.insert(channel, end.cast_signed());
            }
            ServerFrameKind::ChannelGone(gone) => {
                client.has.remove(&gone.channel_id.cast_signed());
                client.calls.remove(&gone.channel_id.cast_signed());
            }
            ServerFrameKind::CallJoined(joined) => {
                assert_eq!(joined.addresses.len(), 1);
                self.tickets.insert(connection, joined.ticket);
                if let Some((join_id, _, has_place)) = &mut client.call
                    && *join_id == joined.join_id
                {
                    assert!(!mem::replace(has_place, true), "twice");
                }
            }
            ServerFrameKind::CallEnded(ended) => {
                assert!(client.greeted);
                if client.call.is_some_and(|(id, ..)| id == ended.join_id) {
                    client.call = None;
                }
                self.ended = Some(ended);
            }
            ServerFrameKind::CallState(state) => {
                let channel = state.channel_id.cast_signed();
                assert!(client.has.contains_key(&channel), "a channel it has");
                let left = self.left.contains_key(&(channel, client.user));
                assert!(!left, "they left before");
                let user = client.user.cast_unsigned();
                self.seen += usize::from(state.members.iter().any(|it| it.user_id != user));
                if state.members.is_empty() {
                    client.calls.remove(&channel);
                } else {
                    client.calls.insert(channel, state.members);
                }
            }
            ServerFrameKind::MessageSent(sent) => {
                let id: [u8; 16] = sent.send_id.try_into().expect("16 bytes");
                assert!(client.waiting.remove(&id));
                let event = self.written(id).expect("it is written");
                assert_eq!(event.sequence, sent.sequence);
                assert_eq!(event.channel_id, sent.channel_id);
            }
            ServerFrameKind::Error(error) => {
                if let Some(id) = &error.send_id {
                    let id: [u8; 16] = id[..].try_into().expect("16 bytes");
                    assert!(client.waiting.remove(&id));
                }
                self.error = Some(error);
            }
        }
    }

    /// The database does a job.
    fn work(&mut self) {
        if self.jobs.is_empty() {
            return;
        }
        let at = self.random.below(self.jobs.len());
        let job = self.jobs.swap_remove(at);
        let fails = self.failures && self.random.one_in(12);
        let failed = if fails && self.random.one_in(2) {
            Failure::Unknown
        } else {
            Failure::NotDone
        };
        let done = match job {
            Job::Look { connection, token } => {
                let client = self
                    .sessions
                    .iter()
                    .find(|(session, _)| self::token(**session, 1).session() == token.session());
                let access = client.map(|(_, user)| Access {
                    user: *user,
                    holds_for: Duration::from_secs(900),
                });
                Done::Looked {
                    connection,
                    session: token.session(),
                    result: if fails { Err(failed) } else { Ok(access) },
                }
            }
            Job::List {
                connection,
                user,
                session,
            } => {
                let mut sessions = self.sessions.keys();
                let open = sessions.any(|id| token(*id, 1).session() == session);
                let list = self.members.iter().filter(|(_, member)| *member == user);
                let list = list.map(|(channel, _)| (*channel, self.logs[channel].len() as i64));
                Done::Listed {
                    connection,
                    result: if fails {
                        Err(failed)
                    } else {
                        Ok(open.then(|| list.collect()))
                    },
                }
            }
            Job::CatchUp {
                connection,
                user,
                from,
            } => {
                assert!(!from.is_empty());
                self.caught_up += 1;
                let some = 1 + self.random.below(from.len());
                let mut left = PAGE as usize;
                let mut read = Vec::new();
                for (channel, after) in from.into_iter().take(some) {
                    if left == 0 {
                        break;
                    }
                    let may = self.members.contains(&(channel, user));
                    let mut page = self.page(channel, after);
                    page.truncate(left);
                    left -= page.len();
                    read.push((channel, may.then_some(page)));
                }
                Done::CaughtUp {
                    connection,
                    result: if fails { Err(failed) } else { Ok(read) },
                }
            }
            Job::Tail { channel, after } => {
                self.tails += 1;
                if !fails {
                    self.unhang(Some(channel));
                }
                let log = self.logs.get(&channel).map(|log| {
                    let events = after.map(|after| self.page(channel, after));
                    (log.len() as i64, events.unwrap_or_default())
                });
                Done::Tailed {
                    channel,
                    after,
                    result: if fails { Err(failed) } else { Ok(log) },
                }
            }
            Job::Join {
                connection,
                number,
                user,
                channel,
            } => Done::MayJoin {
                connection,
                number,
                result: if fails {
                    Err(failed)
                } else {
                    Ok(self.may_join(user, channel))
                },
            },
            Job::Called { places } => {
                let may = places
                    .into_iter()
                    .map(|(number, user, channel)| (number, self.may_join(user, channel)));
                Done::Called {
                    result: if fails {
                        Err(failed)
                    } else {
                        Ok(may.collect())
                    },
                }
            }
            Job::Write(write) => {
                self.unhang(None);
                let result = self.write(&write, fails.then_some(failed));
                write.done(result)
            }
        };
        self.results.push(done);
    }

    fn write(
        &mut self,
        write: &Write<u32>,
        fails: Option<Failure>,
    ) -> Result<(Sent, Option<Event>), Unwritten> {
        if fails == Some(Failure::NotDone) {
            return Err(Unwritten::Failed(Failure::NotDone));
        }
        let before = self.written(write.send_id);
        let new = before.is_none();
        let event = match before {
            Some(event) => event,
            None if self.members.contains(&(write.channel, write.user))
                && !self.mute.contains(&write.user) =>
            {
                // What was unknown may have been done or not.
                if fails.is_some() && self.random.one_in(2) {
                    let content = write.content.clone();
                    let commit = (write.channel, write.user, write.send_id, content);
                    self.hanging.push(commit);
                    return Err(Unwritten::Failed(Failure::Unknown));
                }
                self.append(
                    write.channel,
                    write.user,
                    write.send_id,
                    write.content.clone(),
                )
            }
            None if fails.is_some() => return Err(Unwritten::Failed(Failure::Unknown)),
            None if self.members.contains(&(write.channel, write.user)) => {
                return Err(Unwritten::NoRole);
            }
            None => return Err(Unwritten::Refused(ErrorCode::NOT_ALLOWED)),
        };
        if fails.is_some() {
            return Err(Unwritten::Failed(Failure::Unknown));
        }
        let sent = Sent {
            channel: event.channel_id.cast_signed(),
            sequence: event.sequence.cast_signed(),
            created_at_ms: 0,
            new,
            author_name: format!("user{}", write.user),
        };
        Ok((sent, new.then_some(event)))
    }

    fn answer(&mut self) {
        if !self.results.is_empty() {
            let at = self.random.below(self.results.len());
            let done = self.results.swap_remove(at);
            self.gateway.done(done, self.now);
            self.follow();
        }
    }

    fn connect(&mut self, session: u8) {
        self.next += 1;
        let client = Client {
            user: i64::from(session % 4) + 1,
            session,
            ..Client::default()
        };
        self.clients.insert(self.next, client);
        self.gateway.enter(self.next, token(session, 1));
        self.follow_one(self.next);
    }

    fn say(&mut self, connection: u32, kind: ClientFrameKind) {
        let frame = ClientFrame { kind: Some(kind) }.encode();
        self.gateway.frame(connection, &frame, self.now);
        self.follow_one(connection);
    }

    /// The client says where it is, which may be nonsense.
    fn hello(&mut self, connection: u32) {
        let mut has = BTreeMap::new();
        for (channel, log) in &self.logs {
            if self.random.one_in(3) {
                has.insert(*channel, self.random.below(log.len() + 2) as i64);
            }
        }
        if self.random.one_in(3) {
            has.insert(77, 5);
        }
        let positions = has.iter().map(|(channel, at)| ChannelPosition {
            channel_id: channel.cast_unsigned(),
            sequence: at.cast_unsigned(),
        });
        let hello = Hello {
            newest_version: 1,
            oldest_version: 1,
            client_version: "test".to_owned(),
            positions: positions.collect(),
            log_id: LOG.to_vec(),
        };
        self.clients.get_mut(&connection).expect("a client").has = has;
        self.say(connection, ClientFrameKind::Hello(hello));
    }

    fn send(&mut self, connection: u32, channel: i64) {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&(self.random.below(usize::MAX) as u64).to_le_bytes());
        self.send_as(connection, channel, id);
    }

    fn send_as(&mut self, connection: u32, channel: i64, send_id: [u8; 16]) {
        let client = self.clients.get_mut(&connection).expect("a client");
        client.waiting.insert(send_id);
        let message = SendMessage {
            channel_id: channel.cast_unsigned(),
            send_id: send_id.to_vec(),
            content: format!("{send_id:?}"),
            reply_to: 0,
            files: Vec::new(),
        };
        self.say(connection, ClientFrameKind::SendMessage(message));
    }

    /// Someone is taken out of a channel, and the gateway is told.
    fn leave(&mut self, member: (i64, i64)) {
        assert!(self.members.remove(&member));
        self.left.insert(member, self.logs[&member.0].len() as i64);
        self.gateway.changed(member.1);
        self.follow();
    }

    fn someone(&mut self, greeted: bool) -> Option<u32> {
        let clients = self.clients.iter();
        let some = clients.filter(|(_, client)| client.open && client.greeted == greeted);
        let some: Vec<u32> = some.map(|(id, _)| *id).collect();
        (!some.is_empty()).then(|| some[self.random.below(some.len())])
    }

    fn step(&mut self) {
        self.now += Duration::from_millis(self.random.below(60) as u64);
        match self.random.below(116) {
            100..116 => self.call_step(),
            0 => self.unhang(None),
            1..4 => self.tell_deleted(),
            4..6 => {
                let channel = 1 + self.random.below(3) as i64;
                let message = self.random.below(self.logs[&channel].len() + 1);
                self.delete(channel, message);
            }
            6..30 => self.work(),
            30..60 => self.answer(),
            60..64 => {
                let session = self.random.below(12) as u8;
                self.sessions.insert(session, i64::from(session % 4) + 1);
                self.connect(session);
            }
            64..72 => {
                if let Some(connection) = self.someone(false) {
                    self.hello(connection);
                }
            }
            72..88 => {
                if let Some(connection) = self.someone(true) {
                    let channel = self.random.below(4) as i64;
                    self.send(connection, channel);
                }
            }
            88..90 => {
                // A connection breaks.
                let ids: Vec<u32> = self.clients.keys().copied().collect();
                if !ids.is_empty() {
                    let id = ids[self.random.below(ids.len())];
                    self.clients.remove(&id);
                    self.lagging.remove(&id);
                    self.gateway.closed(id);
                    self.follow_one(id);
                }
            }
            90..94 => {
                let member = (
                    1 + self.random.below(3) as i64,
                    1 + self.random.below(4) as i64,
                );
                if self.members.contains(&member) {
                    self.leave(member);
                } else {
                    self.members.insert(member);
                    self.left.remove(&member);
                    self.gateway.changed(member.1);
                    self.follow();
                }
            }
            94 => {
                let session = self.random.below(12) as u8;
                if self.sessions.remove(&session).is_some() {
                    self.gateway.ended(&[token(session, 1).session()]);
                    self.follow();
                    assert!(
                        !self
                            .clients
                            .values()
                            .any(|c| c.open && c.session == session)
                    );
                }
            }
            95..98 => {
                if let Some(connection) = self.someone(true) {
                    if self.lagging.remove(&connection) {
                        self.gateway.drained(connection);
                    } else {
                        self.lagging.insert(connection);
                        self.gateway.lagging(connection);
                    }
                    self.follow_one(connection);
                }
            }
            _ => {
                if let Some(connection) = self.someone(true) {
                    let session = self.clients[&connection].session;
                    let access_token = token(session, 1).text();
                    self.say(connection, ClientFrameKind::Renew(Renew { access_token }));
                }
            }
        }
    }

    /// Lets everything come to rest, without failures.
    fn rest(&mut self) {
        self.failures = false;

        for connection in mem::take(&mut self.lagging) {
            self.gateway.drained(connection);
            self.follow_one(connection);
        }
        while let Some(connection) = self.someone(false) {
            self.hello(connection);
        }
        self.follow();
        while !self.untold.is_empty() {
            self.tell_deleted();
        }
        self.settle();
        // One look may have been under way when something changed, and the next one finds it.
        self.gateway.heard(News::Look);
        self.follow();
        loop {
            self.settle();
            self.now += READ_AGAIN;
            self.gateway.retry(self.now);
            self.follow();
            if self.jobs.is_empty() {
                break;
            }
        }
    }

    /// Everyone has everything that they may read, and nothing else.
    fn check(&self) {
        self.check_calls();
        for client in self.clients.values().filter(|client| client.greeted) {
            assert!(client.waiting.is_empty(), "an answer is missing");
            let may = self.members.iter().filter(|(_, user)| *user == client.user);
            let all: BTreeMap<i64, i64> = may
                .map(|(channel, _)| (*channel, self.logs[channel].len() as i64))
                .collect();
            assert_eq!(client.has, all);
        }
        let gateway = &self.gateway;
        assert_eq!(gateway.reading + gateway.writing + gateway.tailing, 0);
        assert!(self.hanging.is_empty() && gateway.doubtful.is_empty());
        assert!(gateway.channels.keys().all(|id| self.logs.contains_key(id)));
        assert!(gateway.lanes.is_empty() && gateway.ready.is_empty());
        assert!(gateway.reads.is_empty() && gateway.tails.is_empty());
        assert_eq!(gateway.peers.len(), gateway.sessions.len());
        let connections: usize = gateway.users.values().map(Vec::len).sum();
        assert_eq!(gateway.peers.len(), connections);
        let readers: usize = gateway.channels.values().map(|c| c.readers.len()).sum();
        let read: usize = gateway.peers.values().map(|peer| peer.at.len()).sum();
        assert_eq!(readers, read);
        assert!(
            gateway
                .peers
                .values()
                .all(|peer| peer.unanswered == 0 && peer.lanes.is_empty())
        );
    }

    /// Clients that have said hello, one for each session.
    fn with(members: &[(i64, i64)], sessions: &[u8]) -> (Self, Vec<u32>) {
        let mut world = Self::new(7);
        world.failures = false;
        world.members = members.iter().copied().collect();
        let mut connections = Vec::new();
        for &session in sessions {
            world.sessions.insert(session, i64::from(session % 4) + 1);
            world.connect(session);
            connections.push(world.next);
        }
        world.settle();
        for &connection in &connections {
            world.greet(connection, &[]);
        }
        world.settle();
        (world, connections)
    }

    fn greet(&mut self, connection: u32, has: &[(i64, i64)]) {
        let client = self.clients.get_mut(&connection).expect("a client");
        client.has = has.iter().copied().collect();
        let positions = has.iter().map(|(channel, at)| ChannelPosition {
            channel_id: channel.cast_unsigned(),
            sequence: at.cast_unsigned(),
        });
        let hello = Hello {
            newest_version: 9,
            oldest_version: 1,
            client_version: String::new(),
            positions: positions.collect(),
            log_id: LOG.to_vec(),
        };
        self.say(connection, ClientFrameKind::Hello(hello));
    }

    fn settle(&mut self) {
        while !self.jobs.is_empty()
            || !self.results.is_empty()
            || !self.news.is_empty()
            || self.telling
        {
            self.work();
            self.answer();
            self.hear();
            self.tell_calls();
        }
    }
}

/// Plays these games, and counts what happened in them.
fn play(seeds: std::ops::Range<u64>, steps: usize) -> [usize; 7] {
    let mut happened = [0; 7];
    for seed in seeds {
        let mut world = World::new(seed);
        for round in 0..4 {
            for _ in 0..steps {
                world.step();
            }
            world.rest();
            world.check();
            world.failures = round % 2 == 0;
        }
        let greeted = world.clients.values().filter(|c| c.greeted).count();
        let these = [
            world.published,
            world.resyncs,
            greeted,
            world.caught_up,
            world.tails,
            world.replaced,
            world.seen,
        ];
        happened
            .iter_mut()
            .zip(these)
            .for_each(|(all, n)| *all += n);
    }
    happened
}

#[test]
fn whatever_happens_nobody_misses_anything() {
    let long = play(1..200, 400);
    let short = play(1000..1500, 100);
    // It is not true only because nothing happened.
    let least = [5_000, 5_000, 500, 1_500, 700, 1_000, 200];
    let enough = long.iter().zip(least).all(|(count, least)| *count >= least);
    assert!(enough, "{long:?} {short:?}");
}

/// Rare things need many games. Run it after a change to the gateway, with `--release`.
#[test]
#[ignore = "takes a minute"]
fn whatever_happens_in_many_games() {
    let threads = 4;
    std::thread::scope(|scope| {
        for thread in 0..threads {
            scope.spawn(move || {
                play(10_000 * (thread + 1)..10_000 * (thread + 1) + 8_000, 150);
                play(100_000 * (thread + 1)..100_000 * (thread + 1) + 4_000, 40);
            });
        }
    });
}

fn hello(oldest_version: u32, newest_version: u32) -> ClientFrameKind {
    ClientFrameKind::Hello(Hello {
        newest_version,
        oldest_version,
        client_version: String::new(),
        ..Hello::default()
    })
}

fn a_message() -> ClientFrameKind {
    ClientFrameKind::SendMessage(SendMessage {
        channel_id: 1,
        send_id: vec![1; 16],
        content: "selam".to_owned(),
        reply_to: 0,
        files: Vec::new(),
    })
}

#[test]
fn a_connection_begins_with_one_hello() {
    let (mut world, all) = World::with(&[], &[1, 2]);
    world.say(all[0], hello(1, 1));
    assert_eq!(world.closed, Some((all[0], 1002)));
    world.gateway.frame(all[1], b"\xff\xff", world.now);
    world.follow();
    assert_eq!(world.closed, Some((all[1], 1007)));
    world.sessions.insert(3, 4);
    world.connect(3);
    world.settle();
    world.say(world.next, a_message());
    assert_eq!(world.closed, Some((world.next, 1002)));
    world.connect(3);
    world.settle();
    assert_eq!(
        world.gateway.deadline(world.next),
        Some(world.now + HELLO_WITHIN)
    );
    world.gateway.time_out(world.next, world.now + HELLO_WITHIN);
    world.follow();
    assert_eq!(world.closed, Some((world.next, 1002)));
    assert!(world.clients.is_empty());
    world.check();
}

#[test]
fn both_sides_have_to_speak_one_version() {
    for (oldest, newest, code) in [
        (2, 3, Some(ErrorCode::SERVER_TOO_OLD)),
        (0, 0, Some(ErrorCode::CLIENT_TOO_OLD)),
        (0, 1, None),
        (1, 7, None),
    ] {
        let (mut world, _) = World::with(&[], &[]);
        world.sessions.insert(1, 2);
        world.connect(1);
        world.settle();
        world.say(world.next, hello(oldest, newest));
        assert_eq!(world.error.as_ref().map(|error| error.code), code);
        assert_eq!(world.clients.is_empty(), code.is_some());
    }
}

/// The same numbers may be other messages there.
#[test]
fn positions_in_other_logs_mean_nothing() {
    let (mut world, _) = World::with(&[(1, 2), (2, 2)], &[]);
    for n in 0..3 {
        world.append(1, 9, [n; 16], String::new());
    }
    world.sessions.insert(1, 2);
    for (log_id, resyncs) in [(LOG.to_vec(), 1), (vec![7; 16], 2), (Vec::new(), 2)] {
        world.connect(1);
        world.settle();
        world.resyncs = 0;
        let at = ChannelPosition {
            channel_id: 1,
            sequence: 3,
        };
        let hello = Hello {
            newest_version: 1,
            oldest_version: 1,
            positions: vec![at],
            log_id,
            ..Hello::default()
        };
        world.say(world.next, ClientFrameKind::Hello(hello));
        world.settle();
        assert_eq!(world.resyncs, resyncs);
    }
}

/// A client that is a little behind reads on, and one that is far behind loads anew.
#[test]
fn how_far_a_client_may_be_behind() {
    let (mut world, _) = World::with(&[(1, 2), (2, 2)], &[]);
    for n in 0..FURTHEST_BEHIND + 5 {
        let id = u128::try_from(n).expect("a number").to_le_bytes();
        world.append(1, 9, id, String::new());
    }
    world.sessions.insert(1, 2);
    for (at, resyncs) in [(5, 1), (4, 2), (FURTHEST_BEHIND + 6, 2)] {
        world.connect(1);
        world.settle();
        world.resyncs = 0;
        world.greet(world.next, &[(1, at)]);
        world.settle();
        assert_eq!(world.resyncs, resyncs);
        world.check();
    }
    assert!(world.caught_up >= (FURTHEST_BEHIND as usize).div_ceil(PAGE as usize));
}

#[test]
fn a_log_that_was_cut_does_not_hold_up_a_client() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    let events = vec![(1, Some(Vec::new()))];
    let peer = world.gateway.peers.get_mut(&all[0]).expect("a peer");
    peer.behind.insert(1, 9);
    world.gateway.reading += 1;
    world.logs.insert(1, vec![Event::default(); 9]);
    let done = Done::CaughtUp {
        connection: all[0],
        result: Ok(events),
    };
    world.gateway.done(done, world.now);
    world.follow();
    world.check();
}

#[test]
fn a_user_sends_only_so_much() {
    let (mut world, all) = World::with(&[(1, 2)], &[1, 5]);
    for n in 0..BURST {
        // Both connections are the same user's.
        world.send(all[n as usize % 2], 1);
        world.settle();
        assert_eq!(world.error, None);
    }
    world.send(all[0], 1);
    let error = world.error.take().expect("an error");
    assert_eq!(error.code, ErrorCode::RATE_LIMITED);
    assert_eq!(error.retry_after_ms, Some(EACH.as_millis() as u32));
    // Connecting anew does not help, waiting does.
    world.connect(1);
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    world.send(world.next, 1);
    assert_eq!(
        world.error.take().map(|e| e.code),
        Some(ErrorCode::RATE_LIMITED)
    );
    world.now += EACH;
    world.send(world.next, 1);
    world.settle();
    assert_eq!(world.error, None);
    world.check();
    assert_eq!(world.logs[&1].len(), BURST as usize + 1);
}

#[test]
fn only_so_much_waits_for_the_database() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    for _ in 0..UNANSWERED {
        world.now += EACH;
        world.send(all[0], 1);
    }
    assert_eq!(world.error, None);
    world.now += EACH;
    world.send(all[0], 1);
    assert_eq!(
        world.error.take().map(|e| e.code),
        Some(ErrorCode::RATE_LIMITED)
    );
    // One at a time, as they are for one channel.
    assert_eq!(world.jobs.len(), 1);
    world.settle();
    world.check();
    assert_eq!(world.logs[&1].len(), UNANSWERED);
}

/// The answers may come in any order, but a client's messages are written in the order in which
/// they came, also those that came before its channels were known.
#[test]
fn messages_keep_their_order() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    world.connect(1);
    world.settle();
    world.greet(world.next, &[]);
    let ids: Vec<[u8; 16]> = (1..=9).map(|n| [n; 16]).collect();
    for &id in &ids {
        world.send_as(world.next, 1, id);
        if id == [4; 16] {
            world.settle();
        }
    }
    world.settle();
    let log = world.logs[&1].iter().map(|event| match &event.kind {
        Some(EventKind::MessageCreated(message)) => message.send_id.clone(),
        _ => Vec::new(),
    });
    assert!(log.eq(ids.iter().map(|id| id.to_vec())));
    assert_eq!(world.clients[&all[1]].has[&1], 9);
    world.check();
}

/// Whoever may not write to a channel does not hold up those who may.
#[test]
fn a_stranger_has_a_lane_of_their_own() {
    let (mut world, all) = World::with(&[(1, 2), (2, 2)], &[1, 2]);
    for _ in 0..3 {
        world.send(all[1], 1);
    }
    world.send(all[0], 1);
    world.send(all[0], 2);
    assert_eq!(world.jobs.len(), 3);
    world.settle();
    assert_eq!(
        world.error.take().map(|e| e.code),
        Some(ErrorCode::NOT_ALLOWED)
    );
    world.check();
}

/// Whoever is in a channel and may not write there goes on reading it. Nothing has to be looked up
/// again.
#[test]
fn whoever_may_not_write_reads_on() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.mute.insert(2);
    world.send(all[0], 1);
    world.work();
    world.answer();
    let error = world.error.take().map(|error| error.code);
    assert_eq!(error, Some(ErrorCode::NOT_ALLOWED));
    assert!(world.jobs.is_empty(), "{:?}", world.jobs);
    world.mute.clear();
    world.send(all[0], 1);
    world.settle();
    assert_eq!(world.clients[&all[0]].has[&1], 1);
    world.check();
}

#[test]
fn a_connection_lives_as_long_as_its_token() {
    let (mut world, all) = World::with(&[], &[1, 5]);
    let end = world.now + Duration::from_secs(900);
    assert_eq!(world.gateway.deadline(all[0]), Some(end));
    world.now += Duration::from_secs(600);
    let renew = |session| {
        let access_token = token(session, 1).text();
        ClientFrameKind::Renew(Renew { access_token })
    };
    world.say(all[0], renew(1));
    world.settle();
    let later = world.now + Duration::from_secs(900);
    assert_eq!(world.gateway.deadline(all[0]), Some(later));
    world.gateway.time_out(all[0], end);
    world
        .gateway
        .time_out(all[1], end - Duration::from_millis(1));
    world.follow();
    assert_eq!(world.closed, None);
    world.gateway.time_out(all[1], end);
    world.follow();
    assert_eq!(world.closed, Some((all[1], close::UNAUTHORIZED)));
    // A good token, but of another session.
    world.say(all[0], renew(5));
    assert_eq!(world.closed, Some((all[0], close::UNAUTHORIZED)));
    assert!(world.clients.is_empty());
}

/// Answers the only job with a failure.
fn fail(world: &mut World) {
    let job = world.jobs.pop().expect("a job");
    assert!(world.jobs.is_empty());
    let done = job.failed(Failure::Unknown);
    world.gateway.done(done, world.now);
    world.follow();
}

#[test]
fn a_database_that_does_not_answer() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    // The token from before still holds, so the connection stays.
    let access_token = token(1, 1).text();
    world.say(all[0], ClientFrameKind::Renew(Renew { access_token }));
    fail(&mut world);
    assert_eq!(world.closed, None);
    // Whether it may still read its channels is not known, so it does not.
    world.gateway.changed(2);
    world.follow();
    fail(&mut world);
    assert_eq!(world.closed, Some((all[0], 1013)));
    world.connect(1);
    fail(&mut world);
    assert!(world.clients.is_empty());
    world.check();
}

/// Nobody knows whether the message was written. It was, and the log tells the others.
#[test]
fn an_event_that_nobody_told_is_found() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    world.send(all[0], 1);
    world.append(1, 2, [9; 16], String::new());
    fail(&mut world);
    assert_eq!(
        world.error.take().map(|e| e.code),
        Some(ErrorCode::INTERNAL)
    );
    // The first look at the log fails as well.
    fail(&mut world);
    assert!(world.jobs.is_empty());
    world.now += READ_AGAIN;
    world.gateway.retry(world.now);
    world.follow();
    world.settle();
    assert_eq!(world.clients[&all[1]].has[&1], 1);
    world.check();
}

#[test]
fn a_slow_client_gets_the_rest_later() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    world.gateway.lagging(all[1]);
    for _ in 0..3 {
        world.send(all[0], 1);
        world.settle();
    }
    assert_eq!(world.clients[&all[0]].has[&1], 3);
    assert_eq!(world.clients[&all[1]].has[&1], 0);
    assert!(world.jobs.is_empty());
    world.gateway.drained(all[1]);
    world.follow();
    world.settle();
    world.check();
}

/// Tokens one after the other do not keep the server from finding out that a client may not read
/// a channel any more.
#[test]
fn renewing_does_not_put_off_the_end_of_access() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    let renew = |world: &mut World| {
        let access_token = token(1, 1).text();
        world.say(all[0], ClientFrameKind::Renew(Renew { access_token }));
    };
    renew(&mut world);
    world.members.remove(&(1, 2));
    world.gateway.changed(2);
    world.follow();
    for _ in 0..3 {
        renew(&mut world);
        world.work();
        world.answer();
    }
    assert!(world.clients[&all[0]].has.is_empty());
    assert_eq!(world.closed, None);
}

/// The one before was refreshed away while it waited for its turn, but a newer one is there.
#[test]
fn a_newer_token_makes_up_for_an_older_one() {
    let (mut world, all) = World::with(&[], &[1]);
    let access_token = token(1, 1).text();
    world.say(
        all[0],
        ClientFrameKind::Renew(Renew {
            access_token: access_token.clone(),
        }),
    );
    let Some(Job::Look { connection, token }) = world.jobs.pop() else {
        panic!("no look");
    };
    world.aside = 1;
    world.say(all[0], ClientFrameKind::Renew(Renew { access_token }));
    let session = token.session();
    let looked = |result| Done::Looked {
        connection,
        session,
        result,
    };
    world.aside = 0;
    world.gateway.done(looked(Ok(None)), world.now);
    world.follow();
    assert_eq!(world.closed, None);
    assert!(matches!(world.jobs.pop(), Some(Job::Look { .. })));
    world.gateway.done(looked(Ok(None)), world.now);
    world.follow();
    assert_eq!(world.closed, Some((all[0], close::UNAUTHORIZED)));
}

/// The client gave up on the first one and connected anew, but the database answers the other way
/// round.
#[test]
fn an_older_connection_does_not_replace_a_newer_one() {
    let mut world = World::new(1);
    world.failures = false;
    world.sessions.insert(1, 2);
    world.connect(1);
    world.connect(1);
    let older = world.jobs.remove(0);
    world.aside = 1;
    world.settle();
    assert!(world.clients[&2].open);
    world.aside = 0;
    world.jobs.push(older);
    world.settle();
    assert_eq!((world.clients.len(), world.replaced), (1, 0));
    world.greet(2, &[]);
    world.settle();
    world.check();
}

/// The author is gone, and a client's channels were read before the message was there.
#[test]
fn an_event_that_nobody_could_tell_is_found() {
    for others in [false, true] {
        let (mut world, all) = World::with(&[(1, 2), (1, 3), (1, 4)], &[1]);
        if others {
            world.sessions.insert(3, 4);
            world.connect(3);
            world.settle();
            world.greet(world.next, &[]);
            world.settle();
        }
        world.send(all[0], 1);
        world.clients.remove(&all[0]);
        world.gateway.closed(all[0]);
        world.follow_one(all[0]);
        let write = world.jobs.pop().expect("a write");
        world.aside = 1;
        world.sessions.insert(2, 3);
        world.connect(2);
        world.settle();
        world.greet(world.next, &[(1, 0)]);
        // The list is read, but not told yet.
        world.work();
        world.append(1, 2, [9; 16], String::new());
        world.aside = 0;
        world
            .gateway
            .done(write.failed(Failure::Unknown), world.now);
        world.follow();
        world.settle();
        assert_eq!(world.clients[&world.next].has[&1], 1);
        world.check();
    }
}

/// Nobody has to ask for it: the next thing that the database does shows that it answers again.
#[test]
fn a_log_that_could_not_be_read_is_read_later() {
    let (mut world, all) = World::with(&[(1, 2), (2, 2)], &[1]);
    world.send(all[0], 1);
    world.append(1, 2, [9; 16], String::new());
    fail(&mut world);
    fail(&mut world);
    world.send(all[0], 2);
    world.settle();
    // Not with each thing that works, or a log that cannot be read would cost a look each time.
    assert_eq!(world.clients[&all[0]].has[&1], 0);
    world.now += READ_AGAIN;
    world.send(all[0], 2);
    world.settle();
    assert_eq!(world.clients[&all[0]].has[&1], 1);
    world.check();
}

/// It was written past the gateway, and is found when someone else's channels are read, or with
/// the next one, which costs one look at the log and not one for each client.
#[test]
fn what_was_written_elsewhere_is_found() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3), (1, 4)], &[1, 2]);
    world.append(1, 9, [9; 16], String::new());
    world.sessions.insert(3, 4);
    world.connect(3);
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    assert_eq!(world.clients[&all[0]].has[&1], 1);
    world.check();
    world.append(1, 9, [8; 16], String::new());
    (world.tails, world.caught_up) = (0, 0);
    world.send(all[0], 1);
    world.settle();
    world.check();
    assert_eq!((world.tails, world.caught_up), (1, 0));
    // More than fits in one look.
    for n in 0..120 {
        world.append(1, 9, [100 + n; 16], String::new());
    }
    world.send(all[0], 1);
    world.settle();
    world.check();
}

/// Whoever is there hears of it at once, and whoever comes later never gets the text.
#[test]
fn a_deleted_message_is_told_and_not_read_again() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3), (1, 4)], &[1, 2]);
    world.send(all[0], 1);
    world.settle();
    (world.tails, world.caught_up, world.published) = (0, 0, 0);
    world.failures = false;
    world.delete(1, 0);
    world.tell_deleted();
    assert_eq!((world.published, world.tails), (1, 0));
    assert_eq!(world.clients[&all[1]].has[&1], 2);
    // One of which nobody knows makes it look.
    world.append(1, 9, [9; 16], String::new());
    world.untold.push((1, None));
    world.tell_deleted();
    world.settle();
    assert_eq!(world.clients[&all[1]].has[&1], 3);
    world.sessions.insert(3, 4);
    world.connect(3);
    world.settle();
    world.greet(world.next, &[(1, 0)]);
    world.settle();
    world.check();
}

/// Both read the same page of the log at once, one for all and one for a client that is behind.
#[test]
fn two_looks_at_the_log_cost_nobody_their_history() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    world.resyncs = 0;
    world.gateway.lagging(all[1]);
    world.lagging.insert(all[1]);
    world.send(all[0], 1);
    world.settle();
    for n in 0..120 {
        world.append(1, 9, [100 + n; 16], String::new());
    }
    world.lagging.remove(&all[1]);
    world.gateway.drained(all[1]);
    world.follow_one(all[1]);
    // It has read its page, and then the log is read for all.
    world.work();
    world.gateway.doubt(1);
    world.follow();
    let late = world.results.pop().expect("a page");
    world.aside = 1;
    world.settle();
    world.aside = 0;
    world.gateway.done(late, world.now);
    world.follow();
    world.settle();
    world.check();
    assert_eq!(world.resyncs, 0);
}

#[test]
fn a_hole_in_the_log_is_told() {
    let (mut world, _) = World::with(&[(1, 2)], &[]);
    for n in 0..6 {
        world.append(1, 9, [n; 16], String::new());
    }
    world.sessions.insert(1, 2);
    world.connect(1);
    world.settle();
    world.greet(world.next, &[(1, 1)]);
    world.work();
    world.answer();
    let Some(Job::CatchUp { connection, .. }) = world.jobs.pop() else {
        panic!("no look at the log");
    };
    world.resyncs = 0;
    let events = vec![world.logs[&1][1].clone(), world.logs[&1][3].clone()];
    let caught_up = |events| Done::CaughtUp {
        connection,
        result: Ok(vec![(1, Some(events))]),
    };
    world.gateway.done(caught_up(events), world.now);
    world.follow();
    assert_eq!((world.clients[&connection].has[&1], world.resyncs), (2, 0));
    assert!(matches!(world.jobs.pop(), Some(Job::CatchUp { .. })));
    let events = vec![world.logs[&1][3].clone()];
    world.gateway.done(caught_up(events), world.now);
    world.follow();
    assert_eq!((world.clients[&connection].has[&1], world.resyncs), (6, 1));
    world.check();
}

/// The first message waits behind others of the channel. Then nobody knows for a moment whether
/// the author still reads it, and then they are gone.
#[test]
fn a_message_does_not_overtake_the_one_before_it() {
    for joins in [false, true] {
        let members = [(1, 2), (1, 3)];
        let (mut world, all) = World::with(&members[usize::from(joins)..], &[1, 2]);
        world.members.insert((1, 2));
        world.send(all[1], 1);
        // If it does not read the channel yet, one of its other messages is in the way.
        world.send(all[0], if joins { 2 } else { 1 });
        world.send_as(all[0], 1, [1; 16]);
        world.gateway.changed(2);
        world.follow();
        if joins {
            let at = world
                .jobs
                .iter()
                .position(|job| matches!(job, Job::List { .. }));
            let list = world.jobs.remove(at.expect("a list"));
            let writes = mem::replace(&mut world.jobs, vec![list]);
            world.aside = writes.len();
            world.work();
            world.answer();
            world.aside = 0;
            world.jobs.extend(writes);
        }
        world.send_as(all[0], 1, [2; 16]);
        world.clients.remove(&all[0]);
        world.gateway.closed(all[0]);
        world.follow_one(all[0]);
        world.settle();
        let at = |id: [u8; 16]| world.written(id).expect("it is written").sequence;
        assert!(at([1; 16]) < at([2; 16]));
        world.check();
    }
}

#[test]
fn nothing_is_written_for_a_session_that_is_over() {
    for told in [false, true] {
        let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
        world.send(all[1], 1);
        world.send(all[0], 1);
        world.send(all[0], 1);
        world.send(all[0], 2);
        world.send(all[0], 2);
        world.sessions.remove(&1);
        let writes = mem::take(&mut world.jobs);
        world.aside = writes.len();
        if told {
            world.gateway.ended(&[token(1, 1).session()]);
        } else {
            world.gateway.changed(2);
        }
        world.follow();
        world.settle();
        assert_eq!(world.closed, Some((all[0], close::UNAUTHORIZED)));
        world.aside = 0;
        world.jobs = writes;
        world.settle();
        world.check();
        assert_eq!(world.logs[&1].len(), 1);
    }
}

/// It may be a member no longer, though nobody told.
#[test]
fn a_message_that_is_refused_makes_the_server_look_again() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.members.clear();
    world.send(all[0], 1);
    world.settle();
    world.check();
}

#[test]
fn a_new_token_makes_the_server_look_again() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.members.clear();
    let access_token = token(1, 1).text();
    world.say(all[0], ClientFrameKind::Renew(Renew { access_token }));
    world.settle();
    world.check();
}

#[test]
fn only_so_many_jobs_at_once() {
    let (mut world, all) = World::with(&[], &(0..12).collect::<Vec<_>>()[..]);
    assert_eq!(all.len(), 12);
    let mut gateway = Gateway::<u32>::new(LOG, LARGEST_FILE, 0);
    for n in 0..20 {
        gateway.enter(n, token(1, 1));
    }
    assert_eq!(gateway.acts().len(), READS);
    // Each user has a lane, and each channel.
    world.members = (1..=3).flat_map(|c| (1..=4).map(move |u| (c, u))).collect();
    (1..=4).for_each(|user| world.gateway.changed(user));
    world.follow();
    world.settle();
    for lane in 0..10_i64 {
        let (peers, lanes) = (&mut world.gateway.lanes, &mut world.gateway.ready);
        let write = Write {
            connection: 999,
            session: token(99, 1).session(),
            lane: Lane::User(100 + lane),
            user: 100 + lane,
            channel: 1,
            send_id: [lane as u8; 16],
            content: String::new(),
            reply_to: None,
            files: Vec::new(),
        };
        peers.insert(write.lane, VecDeque::from([write]));
        lanes.push_back(Lane::User(100 + lane));
    }
    world.gateway.start_writes();
    world.follow();
    assert_eq!(world.jobs.len(), WRITES);
    // One whose session ends while its lane waits for its turn.
    let user = world.clients[&all[0]].user;
    world.send(all[0], 2);
    world.sessions.remove(&0);
    world.gateway.ended(&[token(0, 1).session()]);
    world.follow();
    assert_eq!(world.closed, Some((all[0], close::UNAUTHORIZED)));
    assert_eq!(user, 1);
    world.settle();
    world.check();
}

#[test]
fn a_client_that_does_not_wait_is_sent_away() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    for n in 0..u128::from(BURST + REFUSALS) {
        assert_eq!(world.closed, None);
        world.send_as(all[0], 1, n.to_le_bytes());
    }
    assert_eq!(world.closed, Some((all[0], 1008)));
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.say(
        all[0],
        ClientFrameKind::SendMessage(SendMessage {
            send_id: vec![1; 15],
            ..SendMessage::default()
        }),
    );
    assert_eq!(world.closed, Some((all[0], 1007)));
}

#[test]
fn only_so_many_channels_of_a_hello_are_looked_at() {
    let (mut world, _) = World::with(&[], &[]);
    world.sessions.insert(1, 2);
    world.connect(1);
    world.settle();
    let made_up: Vec<(i64, i64)> = (100..5000).map(|channel| (channel, 1)).collect();
    world.greet(world.next, &made_up);
    world.settle();
    let left = world.clients[&world.next].has.len();
    assert_eq!(made_up.len() - left, POSITIONS);
}

#[test]
fn what_people_write_stays_out_of_debug_output() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.say(all[0], a_message());
    let shown = format!("{:?} {:?}", world.jobs, world.gateway);
    assert!(shown.contains("5 bytes") && !shown.contains("selam"));
    assert_eq!(format!("{:?}", Frame(vec![1; 3])), "Frame(3 bytes)");
}

/// The author left before their session ended.
#[test]
fn nothing_is_written_for_a_session_that_ended_later() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    world.send(all[1], 1);
    world.send(all[0], 1);
    world.clients.remove(&all[0]);
    world.gateway.closed(all[0]);
    world.follow_one(all[0]);
    world.sessions.remove(&1);
    world.gateway.ended(&[token(1, 1).session()]);
    world.follow();
    world.settle();
    world.check();
    assert_eq!(world.logs[&1].len(), 1);
}

#[test]
fn a_session_can_end_while_its_token_is_looked_at() {
    let mut world = World::new(1);
    world.failures = false;
    world.sessions.insert(1, 2);
    world.connect(1);
    world.work();
    world.gateway.ended(&[token(1, 1).session()]);
    world.follow();
    world.answer();
    assert!(world.clients.is_empty() && world.gateway.peers.is_empty());
}

/// Logs that wait for a lock keep nobody from connecting.
#[test]
fn logs_that_cannot_be_read_hold_up_nobody() {
    let (mut world, _) = World::with(&[(1, 2), (2, 2), (3, 2)], &[1]);
    (1..=3).for_each(|channel| world.gateway.doubt(channel));
    world.follow();
    assert_eq!(world.jobs.len(), TAILS);
    let tails = mem::take(&mut world.jobs);
    world.aside = tails.len();
    world.sessions.insert(2, 3);
    world.connect(2);
    world.settle();
    assert!(world.clients[&world.next].open);
    world.aside = 0;
    world.jobs = tails;
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    world.check();
}

/// So much is missing that a look at the log finds nothing.
#[test]
fn a_wide_hole_in_the_log_is_told() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1, 2]);
    for n in 0..60 {
        world.append(1, 9, [n; 16], String::new());
    }
    world.gateway.doubt(1);
    world.follow();
    world.jobs.clear();
    world.resyncs = 0;
    let done = Done::Tailed {
        channel: 1,
        after: Some(0),
        result: Ok(Some((60, Vec::new()))),
    };
    world.gateway.done(done, world.now);
    world.follow();
    assert_eq!(world.jobs.len(), 2);
    while let Some(Job::CatchUp { connection, .. }) = world.jobs.pop() {
        let result = Ok(vec![(1, Some(Vec::new()))]);
        let done = Done::CaughtUp { connection, result };
        world.gateway.done(done, world.now);
        world.follow();
    }
    assert_eq!(world.resyncs, 2);
    world.check();
    world.send(all[0], 1);
    world.settle();
    world.check();
}

/// Someone begins to read a channel while its last number is looked up.
#[test]
fn a_look_at_an_unread_log_is_repeated_for_a_new_reader() {
    let (mut world, _) = World::with(&[(1, 2)], &[]);
    world.sessions.insert(1, 2);
    world.connect(1);
    world.settle();
    world.greet(world.next, &[(1, 0)]);
    world.work();
    world.append(1, 9, [9; 16], String::new());
    world.gateway.doubt(1);
    world.follow();
    let tail = world.jobs.pop().expect("a look at the log");
    assert!(matches!(tail, Job::Tail { after: None, .. }));
    world.aside = 1;
    world.settle();
    assert_eq!(world.clients[&world.next].has[&1], 0);
    world.aside = 0;
    world.jobs.push(tail);
    world.settle();
    assert_eq!(world.clients[&world.next].has[&1], 1);
    world.check();
}

/// The gateway learns the last number of a channel from the list, and passes on what comes next
/// without a look at the log.
#[test]
fn the_log_is_not_read_without_need() {
    let (mut world, all) = World::with(&[(1, 2), (1, 3)], &[1]);
    world.clients.remove(&all[0]);
    world.gateway.closed(all[0]);
    world.follow_one(all[0]);
    for n in 0..3 {
        world.append(1, 9, [n; 16], String::new());
    }
    world.sessions.insert(2, 3);
    world.connect(2);
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    world.send(world.next, 1);
    world.settle();
    world.check();
    // It is known that this was not written.
    world.send(world.next, 1);
    let write = world.jobs.pop().expect("a write");
    world
        .gateway
        .done(write.failed(Failure::NotDone), world.now);
    world.follow();
    world.settle();
    assert_eq!((world.tails, world.caught_up), (0, 0));
}

/// Two of its messages wait in one lane. When the first is written, a third must not go another
/// way than the second.
#[test]
fn a_message_waits_behind_all_that_came_before_it() {
    let (mut world, all) = World::with(&[(1, 3)], &[1, 2]);
    world.members.insert((1, 2));
    let mut ids = [[1; 16], [2; 16], [3; 16]];
    world.send_as(all[0], 1, ids[0]);
    world.send_as(all[0], 1, ids[1]);
    world.gateway.changed(2);
    world.follow();
    let at = world
        .jobs
        .iter()
        .position(|job| matches!(job, Job::List { .. }));
    let list = world.jobs.remove(at.expect("a list"));
    world.aside = 1;
    // The first is written, and the second begins.
    world.work();
    world.answer();
    let second = world.jobs.pop().expect("the second");
    world.jobs.push(list);
    // Now it reads the channel.
    world.work();
    world.answer();
    world.send_as(all[0], 1, ids[2]);
    world.settle();
    world.aside = 0;
    world.jobs.push(second);
    world.settle();
    ids.sort_by_key(|id| world.written(*id).expect("it is written").sequence);
    assert_eq!(ids, [[1; 16], [2; 16], [3; 16]]);
    world.check();
}

#[test]
fn a_client_that_waits_begins_anew() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    let mut n = 0_u128;
    for _ in 0..3 {
        while world.error.take().is_none() {
            n += 1;
            world.send_as(all[0], 1, n.to_le_bytes());
        }
        for _ in 0..REFUSALS / 2 {
            n += 1;
            world.send_as(all[0], 1, n.to_le_bytes());
        }
        world.error = None;
        world.settle();
        world.now += EACH * BURST;
    }
    assert_eq!(world.closed, None);
}

/// What is written after someone left does not reach them, however long the database takes to
/// say that they did.
#[test]
fn nothing_new_comes_while_it_is_looked_up_who_may_read() {
    let (mut world, all) = World::with(&[(1, 2), (2, 2), (1, 3), (2, 3)], &[1, 2]);
    world.leave((1, 2));
    let list = mem::take(&mut world.jobs);
    world.aside = list.len();
    world.send(all[1], 1);
    world.send(all[1], 2);
    world.settle();
    assert_eq!(world.clients[&all[1]].has, BTreeMap::from([(1, 1), (2, 1)]));
    assert_eq!(world.clients[&all[0]].has, BTreeMap::from([(1, 0), (2, 0)]));
    // It changes once more while the list from before is on its way.
    world.gateway.changed(2);
    world.follow();
    world.aside = 0;
    world.jobs = list;
    world.work();
    world.answer();
    world.send(all[1], 2);
    let write = world
        .jobs
        .iter()
        .position(|job| matches!(job, Job::Write(_)));
    let others = world.jobs.split_off(write.expect("a write") + 1);
    let write = world.jobs.pop().expect("a write");
    let others: Vec<_> = world.jobs.drain(..).chain(others).collect();
    world.aside = others.len();
    world.jobs = vec![write];
    world.work();
    world.answer();
    assert_eq!(world.clients[&all[0]].has, BTreeMap::from([(2, 0)]));
    // What they may still read comes afterwards.
    world.aside = 0;
    world.jobs = others;
    world.settle();
    assert_eq!(world.clients[&all[0]].has, BTreeMap::from([(2, 2)]));
    world.check();
}

#[test]
fn a_session_does_not_bring_one_token_after_the_other() {
    let (mut world, all) = World::with(&[(1, 2)], &[1, 2]);
    let renew = |world: &mut World, n: usize| {
        let session = world.clients[&all[n]].session;
        let access_token = token(session, 1).text();
        world.say(all[n], ClientFrameKind::Renew(Renew { access_token }));
    };
    for _ in 0..RENEWALS {
        renew(&mut world, 0);
    }
    world.now += EACH_RENEWAL;
    renew(&mut world, 0);
    assert_eq!(world.closed, None);
    renew(&mut world, 0);
    assert_eq!(world.closed, Some((all[0], 1008)));
    renew(&mut world, 1);
    world.settle();
    assert_eq!(world.clients.len(), 1);
    world.check();
}

/// Nobody knows whether it ended. If it did, its connection does too.
#[test]
fn a_session_in_doubt_is_looked_at() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    world.gateway.doubt_session(token(1, 1).session());
    world.gateway.doubt_session(token(9, 1).session());
    world.follow();
    world.settle();
    assert_eq!(world.closed, None);
    world.sessions.remove(&1);
    world.gateway.doubt_session(token(1, 1).session());
    world.follow();
    world.settle();
    assert_eq!(world.closed, Some((all[0], close::UNAUTHORIZED)));
    world.check();
}

#[test]
fn only_so_many_files_are_in_a_message() {
    let (mut world, all) = World::with(&[(1, 2)], &[1]);
    let files = |many| {
        ClientFrameKind::SendMessage(SendMessage {
            channel_id: 1,
            send_id: vec![1; 16],
            files: vec![duydas_proto::v1::FileId { id: u64::MAX }; many],
            ..SendMessage::default()
        })
    };
    let client = world.clients.get_mut(&all[0]).expect("a client");
    client.waiting.insert([1; 16]);
    world.say(all[0], files(MOST_FILES + 1));
    let error = world.error.take().expect("an error");
    assert_eq!(error.code, ErrorCode::INVALID);
    assert_eq!(error.send_id, Some(vec![1; 16]));
    world.say(all[0], files(MOST_FILES));
    assert_eq!(world.error, None);
    let lanes = world.jobs.iter();
    let asked = lanes.filter_map(|job| match job {
        Job::Write(write) => Some(&write.files),
        _ => None,
    });
    // A number that cannot be one is none, and no other file.
    assert_eq!(asked.collect::<Vec<_>>(), [&vec![0; MOST_FILES]]);

    // Nobody can go on with it without an end.
    let codes = (0..30).map(|_| {
        let client = world.clients.get_mut(&all[0]).expect("a client");
        client.waiting.insert([1; 16]);
        world.say(all[0], files(MOST_FILES + 1));
        world.error.take().expect("an error").code
    });
    assert!(
        codes
            .into_iter()
            .any(|code| code == ErrorCode::RATE_LIMITED)
    );
}
