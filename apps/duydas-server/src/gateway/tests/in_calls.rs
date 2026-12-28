//! Calls, with a voice thread that is only played too.

use super::super::calls::{COMES_BACK, EACH_JOIN};
use super::*;
use crate::sfu::JoinError;
use crate::voice::Datagram;
use duydas_net::base64;
use duydas_proto::v1::{JoinCall, LeaveCall, SetMuted};
use std::sync::Arc;

impl World {
    pub(super) fn may_join(&self, user: i64, channel: i64) -> Option<Voice> {
        let may = self.members.contains(&(channel, user)) && !self.no_calls.contains(&user);
        may.then(|| Voice {
            name: if self.renamed.contains(&user) {
                "another".to_owned()
            } else {
                format!("user{user}")
            },
            may_speak: !self.no_voice.contains(&user),
        })
    }

    /// What the voice thread does.
    pub(super) fn do_voice(&mut self, command: Command) {
        match command {
            Command::Join {
                number,
                room,
                may_speak,
                ..
            } => {
                let there = self.places.values().filter(|it| it.0 == room.cast_signed());
                let result = if there.count() >= MOST_IN_CALL as usize {
                    Err(JoinError::RoomFull)
                } else {
                    let place = (room.cast_signed(), may_speak);
                    assert!(self.places.insert(number, place).is_none());
                    Ok(place_as(number as u32))
                };
                self.news.push_back(News::Joined(number, Box::new(result)));
            }
            Command::MaySpeak(number, may_speak) => {
                if let Some(place) = self.places.get_mut(&number) {
                    place.1 = may_speak;
                }
            }
            Command::Leave(number) => {
                self.places.remove(&number);
            }
            Command::Tunnelled(number, data) => {
                assert!(self.places.contains_key(&number));
                self.to_voice.push((number, data));
            }
        }
    }

    /// The gateway hears what the voice thread said.
    pub(super) fn hear(&mut self) {
        if let Some(news) = self.news.pop_front() {
            if let News::Joined(number, _) = news
                && self.places.contains_key(&number)
                && !self.random.one_in(8)
            {
                self.news.push_back(News::Connected(number));
            }
            self.gateway.heard(news);
            self.follow();
        }
    }

    pub(super) fn tell_calls(&mut self) {
        if mem::take(&mut self.telling) {
            self.gateway.tell_calls();
            self.follow();
        }
    }

    pub(super) fn join(&mut self, connection: u32, channel: i64) -> u64 {
        let join_id = self.random.below(usize::MAX) as u64;
        self.join_as(connection, channel, join_id, 0);
        join_id
    }

    fn join_as(&mut self, connection: u32, channel: i64, join_id: u64, since_ms: u32) {
        let client = self.clients.get_mut(&connection).expect("a client");
        client.call = Some((join_id, channel, false));
        client.muted = join_id.is_multiple_of(2);
        let join = JoinCall {
            join_id,
            muted: client.muted,
            since_ms,
            ..a_join(channel)
        };
        self.say(connection, ClientFrameKind::JoinCall(join));
    }

    fn leave_call(&mut self, connection: u32) {
        let client = self.clients.get_mut(&connection).expect("a client");
        if let Some((join_id, ..)) = client.call.take() {
            self.say(
                connection,
                ClientFrameKind::LeaveCall(LeaveCall { join_id }),
            );
        }
    }

    /// A new connection comes with this ticket. Says whether it is a tunnel now, and its number.
    fn enter_tunnel(&mut self, ticket: &str) -> (bool, u32) {
        self.next += 1;
        let connection = self.next;
        let entered = VoiceTicket::parse(ticket)
            .is_some_and(|ticket| self.gateway.enter_tunnel(connection, &ticket));
        if entered {
            self.tunnels.insert(connection, ticket.to_owned());
        }
        self.follow_one(connection);
        (entered, connection)
    }

    fn close_tunnel(&mut self, connection: u32) {
        self.tunnels.remove(&connection);
        self.gateway.closed(connection);
        self.follow_one(connection);
    }

    fn mute(&mut self, connection: u32, muted: bool) {
        self.clients.get_mut(&connection).expect("a client").muted = muted;
        self.say(connection, ClientFrameKind::SetMuted(SetMuted { muted }));
    }

    pub(super) fn call_step(&mut self) {
        let user = 1 + self.random.below(4) as i64;
        match self.random.below(23) {
            20 | 21 => {
                let tickets: Vec<_> = self.tickets.values().cloned().collect();
                if !tickets.is_empty() {
                    let at = self.random.below(tickets.len());
                    self.enter_tunnel(&tickets[at]);
                }
            }
            22 => {
                if let Some(connection) = self.tunnels.keys().next().copied() {
                    self.close_tunnel(connection);
                }
            }
            0..5 => {
                if let Some(connection) = self.someone(true) {
                    let channel = self.random.below(4) as i64;
                    // Or most would be refused, as they come too fast.
                    self.now += Duration::from_secs(1);
                    let join_id = self.random.below(usize::MAX) as u64;
                    let since_ms = [0, 0, 5_000, 100_000][self.random.below(4)];
                    self.join_as(connection, channel, join_id, since_ms);
                }
            }
            5 => {
                if let Some(connection) = self.someone(true) {
                    self.leave_call(connection);
                }
            }
            6..8 => {
                if let Some(connection) = self.someone(true) {
                    let muted = self.random.one_in(2);
                    self.mute(connection, muted);
                }
            }
            8 => {
                // Someone's network is gone.
                let numbers: Vec<u64> = self.places.keys().copied().collect();
                if !numbers.is_empty() {
                    let number = numbers[self.random.below(numbers.len())];
                    self.places.remove(&number);
                    self.news.push_back(News::Gone(number));
                }
            }
            9 => self.news.push_back(News::Look),
            10 => {
                let set = if self.random.one_in(2) {
                    &mut self.no_calls
                } else {
                    &mut self.no_voice
                };
                if !set.remove(&user) {
                    set.insert(user);
                }
            }
            11..16 => self.hear(),
            _ => self.tell_calls(),
        }
    }

    /// Everyone sees who is in the calls, and only those are there who may.
    pub(super) fn check_calls(&self) {
        self.gateway.check_calls();
        // No tunnel is left without its place.
        let tunnels: BTreeSet<u32> = self.tunnels.keys().copied().collect();
        assert_eq!(self.gateway.tunnels(), tunnels);
        let mut there: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for (connection, client) in &self.clients {
            let place = self.gateway.call_of(*connection);
            let (is_in, wants) = (place.map(|it| it.0), client.call.map(|it| it.1));
            assert_eq!(is_in, wants, "it knows where it is");
            assert_eq!(place.is_some(), client.call.is_some_and(|it| it.2));
            if let Some((channel, true)) = place {
                assert!(self.may_join(client.user, channel).is_some());
                assert!(there.entry(channel).or_default().insert(client.user));
            }
        }
        for client in self.clients.values().filter(|client| client.greeted) {
            let may = |channel: &i64| self.members.contains(&(*channel, client.user));
            let seen: BTreeMap<i64, BTreeSet<i64>> = client
                .calls
                .iter()
                .map(|(channel, members)| {
                    let users = members.iter().map(|it| it.user_id.cast_signed());
                    (*channel, users.collect())
                })
                .collect();
            let expected: BTreeMap<_, _> =
                there.clone().into_iter().filter(|it| may(&it.0)).collect();
            assert_eq!(seen, expected);
            for member in client.calls.values().flatten() {
                let user = member.user_id.cast_signed();
                let is_it = |it: &&Client| it.user == user && it.call.is_some();
                let of = self.clients.values().find(is_it).expect("their client");
                assert_eq!(member.muted, of.muted);
                assert_eq!(member.may_speak, !self.no_voice.contains(&user));
                let (_, may_speak) = self.places[&u64::from(member.ssrc)];
                assert_eq!(member.may_speak, may_speak);
            }
        }
        let places = self.clients.values().filter(|it| it.call.is_some());
        assert_eq!(self.places.len(), places.count(), "none is left behind");
    }

    fn calls_of(&self, connection: u32) -> Vec<(i64, Vec<(u64, bool)>)> {
        let calls = self.clients[&connection].calls.iter();
        calls
            .map(|(channel, members)| {
                let members = members.iter().map(|it| (it.user_id, it.muted));
                (*channel, members.collect())
            })
            .collect()
    }

    fn ended(&mut self) -> Option<ErrorCode> {
        self.ended.take().map(|ended| ended.code)
    }
}

fn place_as(ssrc: u32) -> sfu::Place {
    let host = "203.0.113.5:3478".parse().expect("an address");
    let hosts = [host, ice::TUNNEL_SERVER];
    let credentials = Credentials::generate().expect("credentials");
    let agent = Agent::new(
        ice::Mode::Lite,
        credentials.clone(),
        &hosts,
        ice::Config::default(),
        Instant::now(),
    );
    sfu::Place {
        peer: sfu::PeerId::for_tests(ssrc.into()),
        ssrc,
        credentials,
        candidates: agent.expect("an agent").candidates().to_vec(),
        fingerprint: [9; 32],
    }
}

fn a_join(channel: i64) -> JoinCall {
    JoinCall {
        channel_id: channel.cast_unsigned(),
        join_id: 1,
        ice_username: "abcd".to_owned(),
        ice_password: "0123456789012345678901".to_owned(),
        fingerprint: vec![1; 32],
        muted: false,
        since_ms: 0,
    }
}

const ALL: [(i64, i64); 4] = [(1, 1), (1, 2), (1, 3), (1, 4)];

#[test]
fn others_see_who_is_in_a_call() {
    let (mut world, them) = World::with(&[(1, 1), (1, 2), (2, 3)], &[0, 1, 2]);
    world.join_as(them[0], 1, 4, 0);
    // Nobody is there before their voice is, and nobody hears that they muted themselves.
    assert_eq!(world.calls_of(them[1]), []);
    world.mute(them[0], false);
    world.mute(them[0], true);
    assert!(!world.telling);
    world.settle();
    assert_eq!(world.clients[&them[0]].call, Some((4, 1, true)));
    assert_eq!(world.calls_of(them[0]), [(1, vec![(1, true)])]);
    assert_eq!(world.calls_of(them[1]), [(1, vec![(1, true)])]);
    assert_eq!(world.calls_of(them[2]), []);
    world.mute(them[0], false);
    world.join_as(them[1], 1, 5, 0);
    world.settle();
    let both = [(1, vec![(1, false), (2, false)])];
    assert_eq!(world.calls_of(them[1]), both);

    // Someone who comes later hears of it too, and someone who may read the channel later.
    world.sessions.insert(4, 1);
    world.connect(4);
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    assert_eq!(world.calls_of(world.next), both);
    world.members.insert((1, 3));
    world.gateway.changed(3);
    world.follow();
    world.settle();
    assert_eq!(world.calls_of(them[2]), both);

    world.leave_call(them[0]);
    world.settle();
    assert_eq!(world.calls_of(them[2]), [(1, vec![(2, false)])]);
    world.gateway.closed(them[1]);
    world.clients.remove(&them[1]);
    world.follow_one(them[1]);
    world.settle();
    assert_eq!(world.calls_of(them[2]), []);
    assert!(world.places.is_empty());
    world.check();
}

#[test]
fn whoever_may_not_join_is_told() {
    let (mut world, them) = World::with(&ALL, &[0, 1, 2, 3]);
    world.join(them[0], 2);
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    world.no_calls.insert(1);
    world.join(them[0], 1);
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    world.no_calls.clear();
    for connection in &them {
        world.join(*connection, 1);
    }
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::TOO_MANY));
    assert_eq!(world.places.len(), 3);
    world.check();

    for wrong in [
        JoinCall {
            ice_username: "abc".to_owned(),
            ..a_join(1)
        },
        JoinCall {
            ice_password: "short".to_owned(),
            ..a_join(1)
        },
        JoinCall {
            fingerprint: vec![1; 31],
            ..a_join(1)
        },
    ] {
        world.now += Duration::from_secs(5);
        world.say(them[1], ClientFrameKind::JoinCall(wrong));
        assert_eq!(world.ended(), Some(ErrorCode::INVALID));
    }
    let mut without = World::with(&ALL, &[0]);
    without.0.gateway = Gateway::new(LOG, LARGEST_FILE, 0);
    let (mut world, _) = without;
    world.clients.clear();
    world.connect(0);
    world.settle();
    world.greet(world.next, &[]);
    world.settle();
    world.join(world.next, 1);
    assert_eq!(world.ended(), Some(ErrorCode::CALL_NO_VOICE));
}

#[test]
fn whoever_may_not_be_there_any_more_is_taken_out() {
    let (mut world, them) = World::with(&ALL, &[0, 1, 2]);
    for connection in &them {
        world.join(*connection, 1);
    }
    world.settle();
    // Out of the channel: at once.
    world.leave((1, 1));
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    assert_eq!(world.places.len(), 2);
    assert_eq!(world.calls_of(them[0]), []);
    // A role: with the next look.
    world.no_voice.insert(2);
    world.no_calls.insert(3);
    world.news.push_back(News::Look);
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    assert_eq!(world.calls_of(them[1]).len(), 1);
    let member = &world.clients[&them[1]].calls[&1][0];
    assert!(member.user_id == 2 && !member.may_speak);
    assert_eq!(world.places.values().collect::<Vec<_>>(), [&(1, false)]);
    // A session that ends takes the place with it.
    world.sessions.remove(&1);
    world.gateway.ended(&[token(1, 1).session()]);
    world.follow();
    world.settle();
    assert!(world.places.is_empty());
    world.check();
}

/// The log may be read before the list of channels, and says first that they left.
#[test]
fn whoever_cannot_read_on_is_taken_out() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.join(them[0], 1);
    world.settle();
    world.members.remove(&(1, 1));
    // One job is under way, and what it reads is this.
    world.gateway.changed(1);
    world.follow();
    assert!(world.jobs.pop().is_some());
    let pages = Done::CaughtUp {
        connection: them[0],
        result: Ok(vec![(1, None)]),
    };
    world.gateway.done(pages, world.now);
    world.follow();
    world.tell_calls();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    assert!(world.places.is_empty());
    assert_eq!(world.calls_of(them[1]), []);
}

/// However many come at once, whoever may not be there any more does not stay for that.
#[test]
fn a_look_at_the_calls_does_not_wait_for_others() {
    let (mut world, them) = World::with(&ALL, &[0]);
    world.join(them[0], 1);
    world.settle();
    for session in 0..READS as u8 + 3 {
        world.sessions.insert(session, 1);
        world.connect(session);
    }
    assert_eq!(world.jobs.len(), READS);
    world.gateway.heard(News::Look);
    world.follow();
    world.work();
    world.answer();
    assert!(matches!(world.jobs.last(), Some(Job::Called { .. })));
}

/// Someone who is still on the way has nothing that others see.
#[test]
fn nobody_is_told_of_whom_they_do_not_see() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.join(them[0], 1);
    world.work();
    world.answer();
    // The place is asked for, and the voice thread has not answered yet.
    world.no_voice.insert(1);
    world.gateway.heard(News::Look);
    world.follow();
    world.work();
    world.answer();
    assert!(!world.telling);
    world.settle();
    let member = &world.clients[&them[1]].calls[&1][0];
    assert!(!member.may_speak);
    world.check();
}

/// They were put into the channel and taken out again, and the gateway heard of neither before.
#[test]
fn whoever_was_in_a_channel_for_a_moment_is_taken_out() {
    let (mut world, them) = World::with(&[(1, 1)], &[0]);
    world.members.insert((2, 1));
    world.join(them[0], 2);
    world.settle();
    assert_eq!(world.places.len(), 1);
    world.members.remove(&(2, 1));
    world.gateway.changed(1);
    world.follow();
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    assert!(world.places.is_empty());
    world.check();
}

#[test]
fn others_see_a_new_name() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.join(them[0], 1);
    world.settle();
    world.renamed.insert(1);
    world.news.push_back(News::Look);
    world.settle();
    assert_eq!(world.clients[&them[1]].calls[&1][0].name, "another");
}

#[test]
fn a_user_is_in_one_call() {
    // Sessions 0 and 4 are of the same user.
    let (mut world, them) = World::with(&[(1, 1), (2, 1), (1, 2)], &[0, 4, 1]);
    world.join(them[0], 1);
    world.settle();
    world.join(them[1], 1);
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::CALL_ELSEWHERE));
    assert_eq!(world.calls_of(them[2])[0].1.len(), 1);
    assert_eq!(world.clients[&them[0]].call, None);
    // On the same connection nobody has to be told.
    world.join(them[1], 2);
    world.settle();
    assert_eq!(world.ended(), None);
    assert_eq!(world.calls_of(them[2]), []);
    assert_eq!(world.places.len(), 1);
    // What is said about the place from before is about no other one.
    let leave = LeaveCall { join_id: 1 };
    world.say(them[1], ClientFrameKind::LeaveCall(leave));
    world.settle();
    assert_eq!(world.places.len(), 1);
    world.check();
}

/// Someone's laptop loses its network, and they go on with their phone. The laptop comes back by itself,
/// and is not to take the call away, nor to open its microphone.
#[test]
fn coming_back_takes_no_call_from_another_device() {
    let comes_back = |world: &mut World, connection, since: u32| {
        world.join_as(connection, 1, 1, since * 1000);
        world.settle();
        world.ended()
    };
    let pass = |world: &mut World, seconds| world.now += Duration::from_secs(seconds);
    // Sessions 0 and 4 are of the same user, 1 is another's.
    let (mut world, them) = World::with(&[(1, 1), (1, 2)], &[0, 4, 1]);
    let (laptop, phone) = (them[0], them[1]);
    let elsewhere = Some(ErrorCode::CALL_ELSEWHERE);
    world.join(phone, 1);
    world.settle();
    pass(&mut world, 10);
    // It was on the phone before, but that is over since the user wanted it here.
    assert_eq!(
        comes_back(&mut world, laptop, 5),
        elsewhere,
        "the phone is told"
    );
    pass(&mut world, 100);
    assert_eq!(comes_back(&mut world, laptop, 100), None);

    pass(&mut world, 10);
    world.join(phone, 1);
    world.settle();
    assert_eq!(world.ended(), elsewhere);
    let place = world.gateway.calls.users[&1];
    pass(&mut world, 60);
    assert_eq!(comes_back(&mut world, laptop, 70), elsewhere);
    assert_eq!(world.gateway.calls.users[&1], place);
    // Nor is it to begin again when they leave there.
    world.leave_call(phone);
    world.settle();
    assert_eq!(comes_back(&mut world, laptop, 70), elsewhere);
    assert!(!world.gateway.calls.users.contains_key(&1));
    // The user themselves can go wherever they want.
    assert_eq!(comes_back(&mut world, laptop, 0), None);
    // The place that they come back from is their own, however long it took to ask for it.
    pass(&mut world, 10);
    assert_eq!(comes_back(&mut world, laptop, 12), None);
    world.check();
}

/// Someone tries it on their phone, and may not or cannot. Their laptop goes on.
#[test]
fn a_try_that_came_to_nothing_takes_nobody_away() {
    let (mut world, them) = World::with(&[(1, 1), (1, 2)], &[0, 4, 1]);
    let (laptop, phone) = (them[0], them[1]);
    world.join(phone, 3);
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::NOT_ALLOWED));
    world.now += Duration::from_secs(5);
    world.join_as(laptop, 1, 1, 60_000);
    world.settle();
    assert_eq!(world.ended(), None);
    // While it is on its way there, nobody knows.
    world.join(phone, 1);
    world.join_as(laptop, 1, 1, 60_000);
    assert_eq!(world.ended(), Some(ErrorCode::CALL_ELSEWHERE));
    // It is kept only for as long as it matters.
    world.settle();
    world.leave_call(phone);
    world.settle();
    assert_eq!(world.gateway.calls.from.len(), 1);
    world.now += COMES_BACK;
    world.join(them[2], 1);
    world.settle();
    assert!(!world.gateway.calls.from.contains_key(&1));
    world.check();
}

#[test]
fn only_so_many_calls_and_mutes() {
    let (mut world, them) = World::with(&ALL, &[0]);
    for _ in 0..5 {
        world.join(them[0], 1);
        world.settle();
        assert_eq!(world.ended(), None);
    }
    world.say(them[0], ClientFrameKind::JoinCall(a_join(1)));
    let ended = world.ended.take().expect("an answer");
    assert_eq!(ended.code, ErrorCode::RATE_LIMITED);
    assert!(
        ended
            .retry_after_ms
            .is_some_and(|ms| (1..=3000).contains(&ms))
    );
    // It has given up the place before, and the next one as soon as it may.
    assert!(world.places.is_empty());
    world.now += Duration::from_secs(3);
    world.join(them[0], 1);
    world.settle();
    assert_eq!(world.places.len(), 1);
    for number in 0..20 {
        world.mute(them[0], number % 2 == 0);
    }
    assert!(world.closed.is_none());
    world.mute(them[0], true);
    let closed = Some((them[0], Code::POLICY_VIOLATION.0));
    assert_eq!(world.closed, closed);
    world.settle();
    assert!(world.places.is_empty());

    // Another connection of the same user does not help.
    world.sessions.insert(4, 1);
    world.connect(4);
    world.settle();
    world.greet(world.next, &[]);
    let next = world.next;
    world.join(next, 1);
    assert_eq!(world.ended(), Some(ErrorCode::RATE_LIMITED));
    world.now += EACH_JOIN;
    world.join(next, 1);
    world.settle();
    world.closed = None;
    // Six more are allowed after three seconds, and not another twenty.
    let mut mutes = 0;
    while world.closed.is_none() {
        world.mute(next, mutes % 2 == 0);
        mutes += 1;
    }
    assert_eq!(world.closed, Some((next, Code::POLICY_VIOLATION.0)));
    assert_eq!(mutes, 7);

    let (mut world, them) = World::with(&ALL, &[0]);
    for _ in 0..REFUSALS + 5 {
        if world.clients.contains_key(&them[0]) {
            world.say(them[0], ClientFrameKind::JoinCall(a_join(1)));
        }
    }
    assert_eq!(world.closed, closed);
}

#[test]
fn two_connections_of_a_user_share_the_limit() {
    // Sessions 0 and 4 are of the same user, and another one has a limit of their own.
    let (mut world, them) = World::with(&ALL, &[0, 4, 1]);
    for at in [0, 1, 0, 1, 0] {
        world.join(them[at], 1);
        world.settle();
        assert_ne!(world.ended(), Some(ErrorCode::RATE_LIMITED));
    }
    world.join(them[1], 1);
    assert_eq!(world.ended(), Some(ErrorCode::RATE_LIMITED));
    world.join(them[2], 1);
    world.settle();
    assert_eq!(world.ended(), None);
}

#[test]
fn a_slow_client_hears_of_calls_later() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.gateway.lagging(them[1]);
    world.lagging.insert(them[1]);
    world.join(them[0], 1);
    world.settle();
    world.leave_call(them[0]);
    world.settle();
    world.join_as(them[0], 1, 3, 0);
    world.settle();
    assert_eq!(world.calls_of(them[1]), []);
    world.gateway.drained(them[1]);
    world.lagging.clear();
    world.follow_one(them[1]);
    assert_eq!(world.calls_of(them[1]), [(1, vec![(1, false)])]);
    world.check();
}

#[test]
fn without_the_voice_thread_there_are_no_calls() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.join(them[0], 1);
    world.settle();
    world.places.clear();
    world.news.push_back(News::Over);
    world.settle();
    // They may try again, but not all at once.
    let ended = world.ended.take().expect("an end");
    let wait = Some(millis(RETRY));
    assert_eq!(
        (ended.code, ended.retry_after_ms),
        (ErrorCode::INTERNAL, wait)
    );
    assert_eq!(world.calls_of(them[1]), []);
    world.join(them[1], 1);
    assert_eq!(world.ended(), Some(ErrorCode::CALL_NO_VOICE));
}

#[test]
fn a_call_goes_on_while_the_database_is_away() {
    let (mut world, them) = World::with(&ALL, &[0, 1]);
    world.join(them[0], 1);
    world.settle();
    world.gateway.heard(News::Look);
    world.gateway.heard(News::Look);
    world.follow();
    assert_eq!(world.jobs.len(), 1, "one look at a time");
    let job = world.jobs.pop().expect("a job");
    world.results.push(job.failed(Failure::NotDone));
    world.settle();
    assert_eq!(world.ended(), None);
    assert_eq!(world.places.len(), 1);

    // Joining does not go without it.
    world.join(them[1], 1);
    let job = world.jobs.pop().expect("a job");
    world.results.push(job.failed(Failure::NotDone));
    world.settle();
    assert_eq!(world.ended(), Some(ErrorCode::INTERNAL));
    assert_eq!(world.places.len(), 1);
}

#[test]
fn voice_goes_through_a_tunnel_as_long_as_the_place_lasts() {
    let (mut world, them) = World::with(&[(1, 1), (1, 2)], &[0, 1]);
    world.join_as(them[0], 1, 4, 0);
    world.join_as(them[1], 1, 5, 0);
    world.settle();
    let tickets = [them[0], them[1]].map(|it| world.tickets[&it].clone());
    assert_ne!(tickets[0], tickets[1]);
    let numbers = [them[0], them[1]].map(|it| world.gateway.peers[&it].call.expect("a place"));

    let (entered, tunnel) = world.enter_tunnel(&tickets[0]);
    assert!(entered);
    // It is no client of the gateway: whatever comes is for the voice.
    world.gateway.frame(tunnel, b"to it", world.now);
    world.follow_one(tunnel);
    assert_eq!(world.to_voice, [(numbers[0], b"to it".to_vec())]);
    let datagram = |data: &[u8]| Datagram::new(data, &Arc::default()).expect("room");
    world
        .gateway
        .heard(News::Tunnel(numbers[0], datagram(b"back")));
    // The other one has none, and there is no third.
    for number in [numbers[1], 99] {
        world.gateway.heard(News::Tunnel(number, datagram(b"none")));
    }
    world.follow();
    assert_eq!(world.from_voice, [(tunnel, b"back".to_vec())]);

    // Another one takes its place, and nothing that the first still says counts.
    let (entered, second) = world.enter_tunnel(&tickets[0]);
    assert!(entered && world.telling);
    world.to_voice.clear();
    world.gateway.frame(tunnel, b"old", world.now);
    world.gateway.frame(second, b"new", world.now);
    world.follow_one(second);
    assert_eq!(world.to_voice, [(numbers[0], b"new".to_vec())]);
    world.settle();
    assert_eq!(world.closed, Some((tunnel, Code::NORMAL.0)));
    world.gateway.closed(tunnel);
    world.check();

    // One that breaks can be opened again, and the place is still there.
    world.close_tunnel(second);
    world.check();
    let (entered, third) = world.enter_tunnel(&tickets[0]);
    assert!(entered);
    world.leave_call(them[0]);
    world.settle();
    assert_eq!(world.closed, Some((third, Code::NORMAL.0)));
    assert!(!world.enter_tunnel(&tickets[0]).0);
    assert!(world.enter_tunnel(&tickets[1]).0);
    world.check();
}

#[test]
fn only_its_own_ticket_opens_a_tunnel() {
    let (mut world, them) = World::with(&[(1, 1), (1, 2)], &[0, 1]);
    world.join_as(them[0], 1, 4, 0);
    world.join_as(them[1], 1, 5, 0);
    world.settle();
    let [one, two] = [0, 1].map(|at| world.tickets[&them[at]].clone());
    let bytes = |ticket: &str| {
        let digits = ticket.strip_prefix("duydas_v_").expect("the prefix");
        base64::decode(digits).expect("base64")
    };
    let text = |bytes: &[u8]| format!("duydas_v_{}", base64::encode(bytes));
    assert_eq!(text(&bytes(&one)), one);
    // The number of one place with the secret of another.
    let mut wrong = vec![text(&[&bytes(&one)[..8], &bytes(&two)[8..]].concat())];
    for at in [0, 7, 8, 39] {
        let mut changed = bytes(&one);
        changed[at] ^= 1;
        wrong.push(text(&changed));
    }
    wrong.push(text(&bytes(&one)[..39]));
    wrong.push(text(&[&bytes(&one)[..], &[0]].concat()));
    wrong.push(one.replace("duydas_v_", "duydas_a_"));
    wrong.push(String::new());
    for wrong in wrong {
        assert!(!world.enter_tunnel(&wrong).0, "{wrong}");
    }
    assert!(world.enter_tunnel(&one).0);
    // It is not to be read in a log.
    let ticket = VoiceTicket::parse(&one).expect("a ticket");
    assert_eq!(format!("{ticket:?}"), "Ticket(1)");
}

#[test]
fn a_tunnel_carries_only_so_much() {
    let (mut world, them) = World::with(&[(1, 1)], &[0]);
    world.join_as(them[0], 1, 4, 0);
    world.settle();
    let ticket = world.tickets[&them[0]].clone();
    let (_, tunnel) = world.enter_tunnel(&ticket);
    let carried = |world: &mut World, tunnel, how_many| {
        world.to_voice.clear();
        for _ in 0..how_many {
            world.gateway.frame(tunnel, b"voice", world.now);
        }
        world.follow_one(tunnel);
        world.to_voice.len()
    };
    assert_eq!(carried(&mut world, tunnel, 1000), 200);
    world.now += Duration::from_secs(1);
    assert_eq!(carried(&mut world, tunnel, 1000), 100);
    // Nor does another one with the same ticket carry more.
    let (_, tunnel) = world.enter_tunnel(&ticket);
    assert_eq!(carried(&mut world, tunnel, 1000), 0);
    // As much as voice takes never comes to an end.
    for _ in 0..500 {
        world.now += Duration::from_millis(20);
        assert_eq!(carried(&mut world, tunnel, 1), 1);
    }
}
