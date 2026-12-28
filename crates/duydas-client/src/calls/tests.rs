use std::net::Ipv6Addr;

use super::*;
use crate::stand_in::{Reply, StandIn};
use duydas_proto::v1::Address;
use duydas_sys::audio;

/// What the voices that are only played did.
#[derive(Default)]
struct Played {
    /// The numbers of those that run.
    running: Vec<u32>,
    started: Vec<(Config, Place)>,
    tells: Vec<Tell>,
    muted: bool,
    volume: f32,
    source_volumes: Vec<(u32, f32)>,
    fails: Option<fn() -> voice::Error>,
    /// The keys that are watched, and all that ever were.
    watched: usize,
    keys: Vec<(Option<Key>, String)>,
    presses: Vec<TellKey>,
    is_headset_away: bool,
}

#[derive(Clone, Default)]
struct Player(Arc<Mutex<Played>>);

impl Player {
    fn played(&self) -> MutexGuard<'_, Played> {
        self.0.lock().expect("no panic")
    }
}

struct Playing(Player, u32);

impl Voice for Playing {
    fn set_muted(&self, muted: bool) {
        self.0.played().muted = muted;
    }

    fn set_volume(&self, volume: f32) {
        self.0.played().volume = volume;
    }

    fn set_source_volumes(&self, volumes: Vec<(u32, f32)>) {
        self.0.played().source_volumes = volumes;
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.0.played().running.retain(|number| *number != self.1);
    }
}

/// A key that only a test presses.
struct Watching(Player);

impl Drop for Watching {
    fn drop(&mut self) {
        self.0.played().watched -= 1;
    }
}

impl Voices for Player {
    type Voice = Playing;

    fn watch(&self, key: Option<Key>, purpose: &str, tell: TellKey) -> Box<dyn Any + Send> {
        let mut played = self.played();
        assert_eq!(played.watched, 0, "one at a time");
        played.watched += 1;
        played.keys.push((key, purpose.to_owned()));
        played.presses.push(tell);
        Box::new(Watching(self.clone()))
    }

    fn choose(&self, config: Config) -> Config {
        if self.played().is_headset_away {
            Config::default()
        } else {
            config
        }
    }

    fn start(
        &mut self,
        config: &Config,
        muted: bool,
        _: &Identity,
        place: &Place,
        tell: Tell,
    ) -> Result<Playing, voice::Error> {
        let mut played = self.played();
        assert!(played.running.is_empty(), "one at a time");
        if let Some(error) = played.fails {
            return Err(error());
        }
        let number = played.started.len() as u32;
        played.started.push((config.clone(), place.clone()));
        played.tells.push(tell);
        played.running.push(number);
        played.muted = muted;
        Ok(Playing(self.clone(), number))
    }
}

/// A seat without its thread, whose time goes on only when a test says so.
struct World {
    seat: Seat<Player>,
    heard: Receiver<Word>,
    player: Player,
    told: Arc<Mutex<Vec<State>>>,
    /// What else was told.
    other: Arc<Mutex<Vec<News>>>,
    now: Moment,
}

const CHANNEL: u64 = 7;
const JOINING: State = State::Joining {
    channel_id: CHANNEL,
};
const IN: State = State::In {
    channel_id: CHANNEL,
};

fn out(why: Why) -> State {
    State::Out { why: Some(why) }
}

impl World {
    fn new() -> Self {
        let (words, heard) = channel();
        let player = Player::default();
        let (told, other) = (Arc::default(), Arc::default());
        let tell = {
            let told: Arc<Mutex<Vec<State>>> = Arc::clone(&told);
            let other: Arc<Mutex<Vec<News>>> = Arc::clone(&other);
            move |news| match news {
                News::State(state) => told.lock().expect("no panic").push(state),
                news => other.lock().expect("no panic").push(news),
            }
        };
        Self {
            seat: Seat::new(player.clone(), Box::new(tell), Arc::default(), words),
            heard,
            player,
            told,
            other,
            now: Moment::now(),
        }
    }

    /// One in which the user is in the call.
    fn in_call() -> Self {
        let mut world = Self::new();
        world.connect(25);
        world.join();
        world.get_in();
        world
    }

    fn say(&mut self, word: Word) {
        self.seat.hear(word, self.now);
        self.seat.look(self.now);
    }

    fn wait(&mut self, time: Duration) {
        self.now.clock += time;
        self.now.wall += time;
        self.seat.look(self.now);
    }

    /// Time goes on until something is sent or told.
    fn wait_for_it(&mut self) -> Duration {
        let (start, told) = (self.now.clock, self.state());
        assert!(lock(&self.seat.line).out.is_empty());
        while lock(&self.seat.line).out.is_empty() && self.state() == told {
            let at = self.seat.deadline(self.now).expect("something");
            assert!(at <= self.now.clock + TICK);
            self.wait(at.saturating_duration_since(self.now.clock));
        }
        self.now.clock - start
    }

    /// The call lasts for a while.
    fn stay(&mut self) {
        for _ in 0..6 {
            self.wait(TICK);
        }
    }

    fn connect(&mut self, most: u32) {
        let number = lock(&self.seat.line).begin(None);
        self.say(Word::Online(number, most));
    }

    fn disconnect(&mut self) {
        self.say(Word::Offline);
    }

    fn join(&mut self) {
        self.say(Word::Join(CHANNEL, Config::default()));
    }

    fn sent(&self) -> Vec<ClientFrameKind> {
        lock(&self.seat.line).out.drain(..).collect()
    }

    /// The only thing that was sent is this, after the place before was given back.
    fn asked(&self) -> JoinCall {
        let mut sent = self.sent();
        let Some(ClientFrameKind::JoinCall(join)) = sent.pop() else {
            panic!("{sent:?}, and no JoinCall");
        };
        match sent[..] {
            [] => {}
            [ClientFrameKind::LeaveCall(LeaveCall { join_id })] if join_id + 1 == join.join_id => {}
            _ => panic!("{sent:?}"),
        }
        join
    }

    fn has_left(&self, join_id: u64) {
        let leave = ClientFrameKind::LeaveCall(LeaveCall { join_id });
        assert_eq!(self.sent(), [leave]);
    }

    fn end(&mut self, join_id: u64, code: ErrorCode, wait: Option<u32>) {
        self.say(Word::Ended(CallEnded {
            join_id,
            code,
            retry_after_ms: wait,
        }));
    }

    /// The server gives a place, and the voice gets there.
    fn get_in(&mut self) {
        let join = self.asked();
        self.say(Word::Joined(Box::new(a_place(join.join_id))));
        assert_eq!(self.running(), 1);
        self.voice(voice::Event::Connected);
        assert_eq!(self.state(), IN);
    }

    /// The last voice says this.
    fn voice(&mut self, event: voice::Event) {
        let mut tell = self.player.played().tells.pop().expect("a voice");
        tell(event);
        self.player.played().tells.push(tell);
        self.hear();
    }

    /// The key that was watched last says this.
    fn key(&mut self, event: held::Event) {
        let last = self.player.played().keys.len() - 1;
        self.key_of(last, event);
    }

    /// The same of an earlier one.
    fn key_of(&mut self, index: usize, event: held::Event) {
        (self.player.played().presses[index])(event);
        self.hear();
    }

    /// Whether the voice that runs is sent.
    fn is_heard(&self) -> bool {
        let played = self.player.played();
        assert_eq!(played.running.len(), 1);
        !played.muted
    }

    fn other(&self) -> Vec<News> {
        std::mem::take(&mut *self.other.lock().expect("no panic"))
    }

    fn hear(&mut self) {
        while let Ok(word) = self.heard.try_recv() {
            self.say(word);
        }
    }

    fn running(&self) -> usize {
        self.player.played().running.len()
    }

    fn state(&self) -> State {
        self.seat.told.clone()
    }

    fn told(&self) -> Vec<State> {
        std::mem::take(&mut *self.told.lock().expect("no panic"))
    }
}

fn a_place(join_id: u64) -> CallJoined {
    CallJoined {
        join_id,
        ssrc: 99,
        ice_username: "abcd".to_owned(),
        ice_password: "0123456789012345678901".to_owned(),
        fingerprint: vec![3; 32],
        addresses: vec![
            Address {
                ip: vec![192, 0, 2, 1],
                port: 3478,
            },
            Address {
                ip: Ipv6Addr::LOCALHOST.octets().to_vec(),
                port: 3479,
            },
        ],
        ticket: "a-ticket".to_owned(),
    }
}

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_user_goes_into_a_call_and_out_of_it() {
    let mut world = World::new();
    world.say(Word::Volume(0.5));
    world.say(Word::Mute(true));
    world.connect(25);
    assert_eq!((world.sent(), world.told()), (vec![], vec![]));
    let microphone = Some("mic".to_owned());
    let config = Config {
        microphone: microphone.clone(),
        ..Config::default()
    };
    world.say(Word::Join(CHANNEL, config));
    assert_eq!(world.told(), [JOINING]);
    let join = world.asked();
    assert_eq!((join.channel_id, join.muted), (CHANNEL, true));
    assert_eq!(join.since_ms, 0, "the user wants it now");
    assert_eq!(join.fingerprint.len(), 32);
    // No device is open before there is a place.
    assert_eq!(world.running(), 0);
    world.say(Word::Joined(Box::new(a_place(join.join_id))));
    {
        let played = world.player.played();
        let (config, place) = &played.started[0];
        assert_eq!((&config.microphone, played.muted), (&microphone, true));
        let addresses: Vec<_> = (place.candidates.iter())
            .map(|it| it.address.to_string())
            .collect();
        assert_eq!(addresses, ["192.0.2.1:3478", "[::1]:3479"]);
        assert!(place.candidates[0].priority > place.candidates[1].priority);
        assert_eq!((place.ssrc, place.fingerprint), (99, [3; 32]));
        assert_eq!(played.volume, 0.5);
    }
    assert_eq!(world.told(), []);
    world.voice(voice::Event::Connected);
    assert_eq!(world.told(), [IN]);
    world.say(Word::Mute(false));
    assert!(!world.player.played().muted);
    let muted = SetMuted { muted: false };
    assert_eq!(world.sent(), [ClientFrameKind::SetMuted(muted)]);
    world.say(Word::Volume(0.25));
    assert_eq!(world.player.played().volume, 0.25);

    world.say(Word::Leave);
    assert_eq!(world.told(), [State::Out { why: None }]);
    let leave = LeaveCall {
        join_id: join.join_id,
    };
    assert_eq!(world.sent(), [ClientFrameKind::LeaveCall(leave)]);
    assert_eq!(world.running(), 0);
    world.say(Word::Leave);
    assert_eq!((world.sent(), world.told()), (vec![], vec![]));
    assert_eq!(world.seat.deadline(world.now), None);
}

#[test]
fn a_call_comes_back_with_the_connection() {
    let mut world = World::in_call();
    world.told();
    world.wait(TICK);
    world.disconnect();
    assert_eq!(world.told(), [JOINING]);
    // The server may not know yet, and then the others can still be heard.
    assert_eq!(world.running(), 1);
    world.wait(20 * SECOND);
    assert_eq!(world.sent(), []);
    world.connect(25);
    let join = world.asked();
    // When it had asked for the place it had: the user may have joined elsewhere since.
    assert_eq!(join.since_ms, 25_000);
    assert_eq!(world.running(), 1);
    // What the one from before says does not matter any more.
    world.voice(voice::Event::Disconnected);
    world.say(Word::Joined(Box::new(a_place(join.join_id))));
    assert_eq!(
        (world.running(), world.player.played().started.len()),
        (1, 2)
    );
    assert_eq!(world.told(), []);
    world.voice(voice::Event::Connected);
    assert_eq!(world.told(), [IN]);
}

#[test]
fn who_speaks_and_what_is_broken_is_over_with_the_voice() {
    let mut world = World::in_call();
    let broken = News::Devices {
        microphone: false,
        speakers: true,
    };
    let is_broken = voice::Event::Devices {
        microphone: false,
        speakers: true,
    };
    let other = |world: &World| world.other();
    world.voice(voice::Event::Speaking(vec![99]));
    world.voice(is_broken.clone());
    assert_eq!(other(&world), [News::Speaking(vec![99]), broken]);
    // It goes on without the connection, until there is another voice.
    world.disconnect();
    world.connect(25);
    let join_id = world.asked().join_id;
    assert_eq!(other(&world), []);
    // That the devices work again is nothing to tell: they are other ones.
    world.told();
    world.say(Word::Joined(Box::new(a_place(join_id))));
    assert_eq!(other(&world), [News::Speaking(vec![])]);
    // And if there is nothing to take back, nothing is told.
    world.voice(voice::Event::Connected);
    assert_eq!(world.told(), [IN]);
    world.voice(voice::Event::Speaking(vec![99]));
    world.voice(voice::Event::Speaking(vec![]));
    other(&world);
    world.say(Word::Leave);
    assert_eq!(other(&world), []);
}

#[test]
fn each_voice_has_its_own_volume_in_later_calls_too() {
    let mut world = World::new();
    // Before there is a call, and before the voice of one.
    world.say(Word::Volumes(vec![(5, 0.5)]));
    world.connect(25);
    world.join();
    let volumes = |world: &World| std::mem::take(&mut world.player.played().source_volumes);
    assert_eq!(volumes(&world), []);
    world.get_in();
    assert_eq!(volumes(&world), [(5, 0.5)]);
    world.say(Word::Volumes(vec![(5, 0.0), (6, 2.0)]));
    assert_eq!(volumes(&world), [(5, 0.0), (6, 2.0)]);
    // A call that comes back by itself has another voice.
    world.voice(voice::Event::Disconnected);
    world.get_in();
    assert_eq!(volumes(&world), [(5, 0.0), (6, 2.0)]);
    world.say(Word::Volumes(Vec::new()));
    world.say(Word::Leave);
    world.sent();
    world.join();
    world.get_in();
    assert_eq!(volumes(&world), []);
}

const DOWN: held::Event = held::Event::Held(true);
const UP: held::Event = held::Event::Held(false);

fn holding(key: Key) -> Talk {
    Talk::Held {
        key: Some(key),
        purpose: "talk".to_owned(),
    }
}

/// In a call where the user is heard only while they hold a key.
fn with_key() -> World {
    let mut world = World::new();
    world.say(Word::Talk(holding(Key::F(8))));
    world.connect(25);
    world.join();
    world.get_in();
    assert_eq!(world.other(), [News::Key(None)]);
    world
}

#[test]
fn a_user_is_heard_while_they_hold_the_key() {
    let mut world = with_key();
    let keys = [(Some(Key::F(8)), "talk".to_owned())];
    assert_eq!(world.player.played().keys, keys);
    assert!(!world.is_heard());
    for _ in 0..2 {
        world.key(DOWN);
        assert_eq!(world.other(), [News::Talks(true)]);
        assert!(world.is_heard());
        world.wait(2 * SECOND);
        world.key(DOWN);
        world.key(UP);
        // The last syllable is on its way.
        assert_eq!(world.other(), []);
        assert!(world.is_heard());
        let end = world.seat.deadline(world.now).expect("something");
        assert_eq!(end, world.now.clock + TALK_ON);
        world.wait(TALK_ON - Duration::from_millis(1));
        assert!(world.is_heard());
        world.wait(Duration::from_millis(1));
        assert!(!world.is_heard());
        assert_eq!(world.other(), [News::Talks(false)]);
    }
    // Pressed again within that time, it does not end.
    world.key(DOWN);
    world.key(UP);
    world.wait(TALK_ON / 2);
    world.key(DOWN);
    world.wait(TALK_ON);
    assert!(world.is_heard());
    // The server and the others are told nothing of all that.
    assert_eq!(world.sent(), []);
}

#[test]
fn whoever_is_muted_stays_that_with_the_key() {
    let mut world = with_key();
    world.say(Word::Mute(true));
    world.key(DOWN);
    assert!(!world.is_heard());
    world.say(Word::Mute(false));
    assert!(world.is_heard());
    // It counts at once, also just after the key.
    world.key(UP);
    assert!(world.is_heard());
    world.say(Word::Mute(true));
    assert!(!world.is_heard());
    world.say(Word::Mute(false));
    assert!(!world.is_heard(), "they let it go before");
}

/// Nobody is heard who does not know it.
#[test]
fn a_key_that_is_lost_closes_the_microphone() {
    let mut world = with_key();
    world.key(DOWN);
    world.other();
    world.key(held::Event::Lost(held::Why::Taken));
    let expected = [News::Talks(false), News::NoKey(held::Why::Taken)];
    assert_eq!(world.other(), expected);
    assert!(!world.is_heard());
    assert_eq!(world.player.played().watched, 0);
    world.key(DOWN);
    assert!(!world.is_heard(), "that was on its way");
    // Also just after it was let go.
    let mut other = with_key();
    other.key(DOWN);
    other.key(UP);
    other.key(held::Event::Lost(held::Why::Unsupported));
    assert!(!other.is_heard());
    // Whoever joins anew has it tried again.
    world.join();
    assert_eq!(world.player.played().watched, 1);
    world.get_in();
    world.other();
    world.key_of(0, DOWN);
    assert!(!world.is_heard(), "that is the one before");
    world.key(held::Event::Named("Ctrl+K".to_owned()));
    assert_eq!(world.other(), [News::Key(Some("Ctrl+K".to_owned()))]);
    world.key(DOWN);
    assert!(world.is_heard());
}

#[test]
fn a_key_is_watched_only_for_a_call() {
    let watched = |world: &World| world.player.played().watched;
    let mut world = World::new();
    world.say(Word::Talk(holding(Key::F(8))));
    world.connect(25);
    assert_eq!(watched(&world), 0);
    world.join();
    assert_eq!(watched(&world), 1, "it is soon needed");
    // It is held already when the voice begins.
    world.key(DOWN);
    world.get_in();
    assert!(world.is_heard());
    // A call that comes back goes on with it, and a desktop does not ask the user again.
    world.voice(voice::Event::Disconnected);
    world.get_in();
    assert!(world.is_heard());
    assert_eq!(world.player.played().keys.len(), 1);
    world.other();
    world.say(Word::Leave);
    assert_eq!(watched(&world), 0);
    assert_eq!(world.other(), [News::Talks(false)]);
    world.key(DOWN);
    assert_eq!(world.other(), []);
    // Also if it ends by itself.
    world.sent();
    world.join();
    let join_id = world.asked().join_id;
    world.end(join_id, ErrorCode::TOO_MANY, None);
    assert_eq!(watched(&world), 0);
}

#[test]
fn the_way_to_talk_can_change_during_a_call() {
    let mut world = World::in_call();
    assert!(world.is_heard());
    assert_eq!(world.player.played().keys, []);
    world.say(Word::Talk(holding(Key::F(8))));
    assert!(!world.is_heard());
    world.key(DOWN);
    assert!(world.is_heard());
    // Another key is up until it is seen down.
    world.other();
    world.say(Word::Talk(holding(Key::RightControl)));
    assert_eq!(world.other(), [News::Talks(false), News::Key(None)]);
    assert!(!world.is_heard());
    world.key(DOWN);
    // The same one in another language is no other.
    world.say(Word::Talk(Talk::Held {
        key: Some(Key::RightControl),
        purpose: "konuş".to_owned(),
    }));
    assert!(world.is_heard());
    assert_eq!(world.player.played().keys.len(), 2);
    world.key(UP);
    world.say(Word::Talk(Talk::Open));
    assert!(world.is_heard());
    assert_eq!(world.player.played().watched, 0);
    world.wait(TALK_ON);
    assert!(world.is_heard());
    // It holds for later calls too.
    world.say(Word::Leave);
    world.say(Word::Talk(holding(Key::F(9))));
    world.sent();
    world.join();
    world.get_in();
    assert!(!world.is_heard());
}

/// The list of the system is only read. Where there is none, as on some machines that run the tests, the
/// device stays.
#[test]
fn the_real_devices_are_asked_for() {
    let away = Config {
        microphone: Some("nobody's".to_owned()),
        speakers: None,
    };
    let connected = voice::Connected::now();
    let chosen = Devices.choose(away.clone());
    let is_told = connected.microphones.is_some();
    assert_eq!(chosen, if is_told { Config::default() } else { away });
}

/// In place of a headset that is away the default is used, but only if the user is there and wants to
/// go into the call.
#[test]
fn no_other_device_is_opened_without_the_user() {
    let headset = Config {
        microphone: Some("headset".to_owned()),
        speakers: Some("headset".to_owned()),
    };
    let mut world = World::new();
    world.connect(25);
    world.say(Word::Join(CHANNEL, headset.clone()));
    world.get_in();
    let opened = |world: &World| {
        let played = world.player.played();
        played.started.last().expect("a voice").0.clone()
    };
    world.player.played().is_headset_away = true;
    world.voice(voice::Event::Disconnected);
    world.get_in();
    assert_eq!(opened(&world), headset);
    world.say(Word::Join(CHANNEL, headset.clone()));
    world.get_in();
    assert_eq!(opened(&world), Config::default());
    // It stays with those too.
    world.player.played().is_headset_away = false;
    world.voice(voice::Event::Disconnected);
    world.get_in();
    assert_eq!(opened(&world), Config::default());
    // Between the user's wish and the place they may have gone.
    world.say(Word::Join(CHANNEL, headset.clone()));
    world.player.played().is_headset_away = true;
    world.get_in();
    assert_eq!(opened(&world), headset);
}

/// Whoever closes their laptop during a call and opens it the next day is not heard then.
#[test]
fn a_call_does_not_come_back_after_long() {
    for sleeps in [false, true] {
        let mut world = World::in_call();
        // It is written down now and then that it is still there.
        for _ in 0..50 {
            assert_eq!(world.seat.deadline(world.now), Some(world.now.clock + TICK));
            world.wait(TICK);
        }
        assert_eq!(world.state(), IN);
        world.sent();
        if sleeps {
            // One clock stood still meanwhile, and nobody knows yet that the call broke.
            world.now.wall += 121 * SECOND;
            world.seat.look(world.now);
        } else {
            world.disconnect();
            world.wait(119 * SECOND);
            assert_eq!(world.state(), JOINING);
            assert_eq!(world.wait_for_it(), SECOND);
        }
        assert_eq!(world.state(), out(Why::Offline));
        assert_eq!(world.running(), 0);
        world.sent();
        world.connect(25);
        assert_eq!(world.sent(), []);
    }
    // Someone sets the clock back meanwhile.
    let mut world = World::in_call();
    world.disconnect();
    world.now.wall -= 3600 * SECOND;
    world.wait(119 * SECOND);
    assert_eq!(world.state(), JOINING);
    assert_eq!(world.wait_for_it(), SECOND);
    assert_eq!(world.state(), out(Why::Offline));
}

#[test]
fn a_call_that_breaks_is_joined_again_and_later_each_time() {
    let mut world = World::in_call();
    world.voice(voice::Event::Disconnected);
    assert_eq!((world.running(), world.state()), (0, JOINING));
    // At once at first.
    let mut waits = vec![Duration::ZERO];
    for _ in 0..6 {
        let join = world.asked();
        world.end(join.join_id, ErrorCode::CALL_LOST, None);
        waits.push(world.wait_for_it());
    }
    let seconds: Vec<u64> = waits.iter().map(Duration::as_secs).collect();
    assert_eq!(seconds, [0, 1, 2, 4, 8, 15, 15]);
    // Once it works for a while, the next one is the first again.
    world.get_in();
    world.stay();
    world.voice(voice::Event::Failed(Failure::NoPath));
    let join = world.asked();
    // The server says how long to wait, if it has too much to do.
    world.end(join.join_id, ErrorCode::INTERNAL, Some(9_000));
    assert_eq!(world.wait_for_it(), 9 * SECOND);
    // Without an answer it is asked once more.
    let before = world.asked();
    assert_eq!(world.wait_for_it(), ANSWER_WITHIN);
    world.has_left(before.join_id);
    assert_eq!(world.wait_for_it(), 2 * SECOND);
    let now = world.asked();
    assert_ne!(now.join_id, before.join_id);
    world.say(Word::Joined(Box::new(a_place(before.join_id))));
    world.end(before.join_id, ErrorCode::NOT_ALLOWED, None);
    assert_eq!((world.running(), world.state()), (0, JOINING));
    world.say(Word::Joined(Box::new(a_place(now.join_id))));
    world.voice(voice::Event::Connected);
    assert_eq!(world.state(), IN);
}

#[test]
fn a_refusal_is_the_end() {
    for code in [
        ErrorCode::NOT_ALLOWED,
        ErrorCode::TOO_MANY,
        ErrorCode::CALL_ELSEWHERE,
        ErrorCode::INVALID,
        ErrorCode(4711),
    ] {
        let mut world = World::in_call();
        let join_id = world.seat.join_id;
        world.end(join_id, code, None);
        assert_eq!(world.state(), out(Why::Refused(code)));
        assert_eq!((world.running(), world.sent()), (0, vec![]));
    }
    let mut world = World::new();
    world.connect(0);
    world.join();
    let none = Why::Refused(ErrorCode::CALL_NO_VOICE);
    assert_eq!((world.state(), world.sent()), (out(none), vec![]));
    // The server was started again without voice. It knows of no place that could be left.
    let mut world = World::in_call();
    world.disconnect();
    world.connect(0);
    assert_eq!((world.state(), world.sent()), (out(none), vec![]));
}

/// Whoever was not in the call yet hears why that is, and does not wait for two minutes.
#[test]
fn the_first_try_says_what_is_wrong() {
    let start = || {
        let mut world = World::new();
        world.connect(25);
        world.join();
        let join = world.asked();
        (world, join.join_id)
    };
    let (mut world, join_id) = start();
    world.end(join_id, ErrorCode::INTERNAL, Some(5_000));
    let internal = Why::Refused(ErrorCode::INTERNAL);
    assert_eq!(world.state(), out(internal));
    let (mut world, join_id) = start();
    world.end(join_id, ErrorCode::CALL_LOST, None);
    assert_eq!(world.state(), out(Why::NoWay));

    // But whoever was too fast only waits.
    let (mut world, join_id) = start();
    world.end(join_id, ErrorCode::RATE_LIMITED, Some(3_000));
    assert_eq!(world.state(), JOINING);
    assert_eq!(world.wait_for_it(), 3 * SECOND);
    world.get_in();
    // It holds for the user, whatever they do and on whichever connection they are.
    let (mut world, join_id) = start();
    world.end(join_id, ErrorCode::RATE_LIMITED, Some(7_000));
    world.join();
    world.wait(SECOND);
    world.disconnect();
    world.connect(25);
    assert_eq!(world.wait_for_it(), 6 * SECOND);
    let join_id = world.asked().join_id;
    world.end(join_id, ErrorCode::RATE_LIMITED, None);
    assert_eq!(world.wait_for_it(), FIRST_WAIT);

    let (mut world, join_id) = start();
    assert_eq!(world.wait_for_it(), ANSWER_WITHIN);
    assert_eq!(world.state(), out(Why::Offline));
    world.has_left(join_id);

    let (mut world, join_id) = start();
    world.say(Word::Joined(Box::new(a_place(join_id))));
    world.voice(voice::Event::Failed(Failure::NoPath));
    assert_eq!(world.state(), out(Why::NoWay));
    let leave = ClientFrameKind::LeaveCall(LeaveCall { join_id });
    assert_eq!(world.sent(), std::slice::from_ref(&leave));

    let fails: [(fn() -> voice::Error, Why); 4] = [
        (
            || voice::Error::Microphone(audio::Error::Denied),
            Why::Microphone,
        ),
        (
            || voice::Error::Speakers(audio::Error::Denied),
            Why::Speakers,
        ),
        (|| voice::Error::NoRoute, Why::NoWay),
        (
            || voice::Error::Thread(std::io::ErrorKind::OutOfMemory.into()),
            Why::System,
        ),
    ];
    for (error, why) in fails {
        let (mut world, join_id) = start();
        world.player.played().fails = Some(error);
        world.say(Word::Joined(Box::new(a_place(join_id))));
        assert_eq!(world.state(), out(why));
        let leave = ClientFrameKind::LeaveCall(LeaveCall { join_id });
        assert_eq!(world.sent(), [leave]);
        // In a call that was there it may only take a moment, such as after the computer slept.
        let mut world = World::in_call();
        world.voice(voice::Event::Disconnected);
        world.player.played().fails = Some(error);
        let join = world.asked();
        world.say(Word::Joined(Box::new(a_place(join.join_id))));
        assert_eq!(world.state(), JOINING);
        world.has_left(join.join_id);
        world.player.played().fails = None;
        world.wait_for_it();
        world.get_in();
    }

    // Without a connection there is a while for it to come.
    let mut world = World::new();
    world.join();
    assert_eq!(world.wait_for_it(), GIVE_UP);
    assert_eq!(world.state(), out(Why::Offline));
}

#[test]
fn places_that_make_no_sense_are_not_taken() {
    let good = || a_place(1);
    let with = |ip: Vec<u8>, port| CallJoined {
        addresses: vec![Address { ip, port }],
        ..good()
    };
    let server = StandIn::new(|_, _| Reply::Nothing).server().origin();
    let of = |joined| place(joined, Some(server.clone()));
    let tunnel = of(good()).expect("a place").tunnel.expect("a tunnel");
    assert_eq!(
        (tunnel.address, tunnel.ticket.text()),
        (server.0.clone(), "a-ticket")
    );
    // An older server has none. One that cannot be sent is no reason to stay out of the call.
    for ticket in ["", "two\r\nlines", "bir bilet", &"a".repeat(513)] {
        let ticket = ticket.to_owned();
        let other = of(CallJoined { ticket, ..good() });
        assert!(other.expect("a place").tunnel.is_none());
    }
    for wrong in [
        CallJoined {
            ice_username: "abc".to_owned(),
            ..good()
        },
        CallJoined {
            fingerprint: vec![3; 31],
            ..good()
        },
        with(vec![1; 5], 1),
        with(Vec::new(), 1),
        with(vec![192, 0, 2, 1], 65_536),
        with(vec![192, 0, 2, 1], 0),
        with(vec![0; 4], 1),
        with(vec![0; 16], 1),
        with(Ipv4Addr::UNSPECIFIED.to_ipv6_mapped().octets().to_vec(), 1),
        with(vec![255; 4], 1),
        with(vec![224, 0, 0, 1], 1),
        with(vec![255; 16], 1),
        CallJoined {
            addresses: Vec::new(),
            ..good()
        },
    ] {
        assert!(of(wrong).is_none());
    }
    let many = CallJoined {
        addresses: vec![good().addresses[0].clone(); 1000],
        ..good()
    };
    assert_eq!(of(many).expect("a place").candidates.len(), 8);
}

/// A user can be faster than the server wants to hear of it.
#[test]
fn the_server_hears_of_mutes_now_and_then() {
    let mut world = World::in_call();
    let mut said = Vec::new();
    for number in 0..100 {
        world.say(Word::Mute(number % 2 == 0));
        assert_eq!(world.player.played().muted, number % 2 == 0);
        world.wait(Duration::from_millis(50));
        said.extend(world.sent());
    }
    assert!((4..=9).contains(&said.len()), "{said:?}");
    // The last one is told in any case, without another one.
    world.wait(SECOND);
    world.say(Word::Mute(true));
    world.say(Word::Mute(false));
    world.say(Word::Mute(true));
    world.say(Word::Mute(false));
    world.sent();
    world.say(Word::Mute(true));
    world.say(Word::Mute(false));
    world.say(Word::Mute(true));
    assert!(world.wait_for_it() <= BETWEEN_MUTES);
    said.extend(world.sent());
    let muted = ClientFrameKind::SetMuted(SetMuted { muted: true });
    assert_eq!(said.last(), Some(&muted));
    world.wait(10 * SECOND);
    assert_eq!(world.sent(), []);
    // One that is taken back in time is none.
    world.say(Word::Mute(false));
    assert_eq!(world.sent().len(), 1);
    world.say(Word::Mute(true));
    world.say(Word::Mute(false));
    assert!(world.seat.deadline(world.now) > Some(world.now.clock + SECOND));
    world.wait(SECOND);
    assert_eq!(world.sent(), []);
}

#[test]
fn joining_another_call_ends_the_first() {
    let mut world = World::in_call();
    let before = world.seat.join_id;
    world.say(Word::Join(8, Config::default()));
    assert_eq!(world.running(), 0);
    let sent = <[_; 2]>::try_from(world.sent());
    let Ok(
        [
            ClientFrameKind::LeaveCall(left),
            ClientFrameKind::JoinCall(join),
        ],
    ) = sent
    else {
        panic!("{sent:?}");
    };
    assert_eq!((left.join_id, join.channel_id), (before, 8));
    // The server ends the one before by itself, and says so late.
    world.end(before, ErrorCode::CALL_LOST, None);
    assert_eq!(world.state(), State::Joining { channel_id: 8 });
    world.say(Word::Leave);
    world.say(Word::Joined(Box::new(a_place(join.join_id))));
    assert_eq!(
        (
            world.running(),
            world.told.lock().expect("told").last().cloned()
        ),
        (0, Some(State::Out { why: None }))
    );
}

#[test]
fn what_was_for_one_connection_does_not_go_over_the_next() {
    let mut world = World::new();
    world.connect(25);
    // The connection is another one, and the thread did not hear of it yet.
    let number = lock(&world.seat.line).begin(None);
    world.join();
    assert_eq!(world.sent(), []);
    world.say(Word::Online(number, 25));
    world.get_in();
    // Nor does what was not on its way yet when the connection broke.
    world.say(Word::Mute(true));
    world.disconnect();
    world.connect(25);
    world.get_in();
}

/// The user hears nothing of the others then, and is told that they are not in the call. So nobody is
/// to hear them either.
#[test]
fn no_microphone_stays_open_outside_of_a_call() {
    let connecting = |was_in| {
        let mut world = World::new();
        world.connect(25);
        world.join();
        if was_in {
            world.get_in();
            world.voice(voice::Event::Disconnected);
        }
        let join_id = world.asked().join_id;
        world.say(Word::Joined(Box::new(a_place(join_id))));
        assert_eq!(world.running(), 1);
        (world, join_id)
    };
    // The place ends before the voice gets there.
    for (was_in, code) in [
        (false, ErrorCode::RATE_LIMITED),
        (true, ErrorCode::RATE_LIMITED),
        (true, ErrorCode::CALL_LOST),
        (true, ErrorCode::INTERNAL),
    ] {
        let (mut world, join_id) = connecting(was_in);
        world.end(join_id, code, Some(100_000));
        assert_eq!((world.running(), world.state()), (0, JOINING));
        world.voice(voice::Event::Connected);
        assert_eq!(world.state(), JOINING);
    }
    // And so does the connection.
    let (mut world, _) = connecting(false);
    world.disconnect();
    assert_eq!((world.running(), world.state()), (0, JOINING));

    // The voice of the place before goes on until there is another. If it ends, so do its devices.
    let mut world = World::in_call();
    world.disconnect();
    world.connect(25);
    let join_id = world.asked().join_id;
    world.end(join_id, ErrorCode::RATE_LIMITED, Some(50_000));
    assert_eq!(world.running(), 1);
    world.voice(voice::Event::Disconnected);
    assert_eq!((world.running(), world.state()), (0, JOINING));
}

/// What waited while the computer slept is looked at only after how late it is.
#[test]
fn what_comes_after_long_opens_nothing() {
    let returning = || {
        let mut world = World::in_call();
        world.voice(voice::Event::Disconnected);
        let join_id = world.asked().join_id;
        (world, join_id)
    };
    let (mut world, join_id) = returning();
    world.now.wall += GIVE_UP;
    world.say(Word::Joined(Box::new(a_place(join_id))));
    assert_eq!(world.player.played().started.len(), 1);
    assert_eq!(world.state(), out(Why::NoWay));
    let (mut world, join_id) = returning();
    world.say(Word::Joined(Box::new(a_place(join_id))));
    world.now.wall += GIVE_UP;
    world.told();
    world.voice(voice::Event::Connected);
    assert_eq!((world.running(), world.told()), (0, vec![out(Why::NoWay)]));
    // But whoever wants it now gets it.
    world.sent();
    world.now.wall += GIVE_UP;
    world.join();
    world.get_in();
    world.now.wall += GIVE_UP;
    world.told();
    world.join();
    assert_eq!(world.told(), [JOINING]);
}

/// Each time costs the server a handshake, and the user hears nothing of use.
#[test]
fn a_call_that_breaks_each_time_is_given_up() {
    let mut world = World::in_call();
    let mut tries = 0;
    loop {
        world.wait(SECOND);
        world.voice(voice::Event::Disconnected);
        let is_asking = |world: &World| {
            let last = lock(&world.seat.line).out.back().cloned();
            matches!(last, Some(ClientFrameKind::JoinCall(_)))
        };
        while world.state() == JOINING && !is_asking(&world) {
            world.sent();
            world.wait_for_it();
        }
        if world.state() != JOINING {
            break;
        }
        tries += 1;
        world.get_in();
    }
    assert_eq!(world.state(), out(Why::NoWay));
    assert_eq!(tries, MOST_FAILURES);
}

/// The two minutes are for whoever may have gone, and not for a network that breaks now and then.
#[test]
fn whoever_got_back_late_has_two_minutes_again() {
    let mut world = World::in_call();
    world.disconnect();
    world.wait(100 * SECOND);
    world.connect(25);
    world.get_in();
    world.wait(TICK);
    world.disconnect();
    world.wait(100 * SECOND);
    assert_eq!(world.state(), JOINING);
    // Nobody knows where a user is who has waited in vain, if they said it here first.
    let mut world = World::new();
    world.join();
    world.wait(100 * SECOND);
    world.connect(25);
    assert_eq!(world.asked().since_ms, 100_000);
}

#[test]
fn whoever_waited_in_vain_hears_what_was_wrong() {
    let mut world = World::in_call();
    world.voice(voice::Event::Disconnected);
    world.player.played().fails = Some(|| voice::Error::Microphone(audio::Error::Denied));
    while world.state() == JOINING {
        match world.sent().pop() {
            Some(ClientFrameKind::JoinCall(join)) => {
                world.say(Word::Joined(Box::new(a_place(join.join_id))));
            }
            _ => {
                world.wait_for_it();
            }
        }
    }
    assert_eq!(world.state(), out(Why::Microphone));
}

/// Only what is waited for gets into the queue, which has no end.
/// Whoever joined on another device before the last place was asked for is not there any more: that
/// place would not have been given.
#[test]
fn the_server_hears_when_the_last_place_was_asked_for() {
    let mut world = World::in_call();
    world.wait(TICK);
    world.voice(voice::Event::Disconnected);
    let join = world.asked();
    assert_eq!(join.since_ms, 5_000);
    world.wait(3 * SECOND);
    world.say(Word::Joined(Box::new(a_place(join.join_id))));
    world.wait(4 * SECOND);
    world.voice(voice::Event::Connected);
    world.wait(TICK);
    world.disconnect();
    world.connect(25);
    assert_eq!(world.asked().since_ms, 12_000);
}

/// What was wrong before does not matter any more then.
#[test]
fn it_is_said_what_is_in_the_way_at_the_end() {
    // The voice did not get through, but then the connection was gone too.
    let mut world = World::in_call();
    world.voice(voice::Event::Failed(Failure::NoPath));
    world.disconnect();
    world.wait(GIVE_UP);
    assert_eq!(world.state(), out(Why::Offline));
    // The connection is back at last, and the voice does not get through.
    let mut world = World::in_call();
    world.disconnect();
    world.wait(GIVE_UP - SECOND);
    world.connect(25);
    let join = world.asked();
    world.say(Word::Joined(Box::new(a_place(join.join_id))));
    world.wait(SECOND);
    assert_eq!(world.state(), out(Why::NoWay));
}

/// The server says that a place is lost which was given back already, as the voice noticed it first.
#[test]
fn what_is_lost_is_lost_once() {
    let mut world = World::in_call();
    world.voice(voice::Event::Disconnected);
    world.get_in();
    let join_id = world.seat.join_id;
    world.voice(voice::Event::Disconnected);
    world.has_left(join_id);
    world.end(join_id, ErrorCode::CALL_LOST, None);
    assert_eq!(world.wait_for_it(), SECOND);
}

#[test]
fn answers_are_heard_once() {
    let (words, heard) = channel();
    let calls = Calls {
        words,
        line: Arc::default(),
        thread: None,
    };
    let ended = CallEnded {
        join_id: 5,
        code: ErrorCode::INTERNAL,
        retry_after_ms: None,
    };
    calls.joined(a_place(0));
    calls.ended(ended.clone());
    assert_eq!(heard.try_iter().count(), 0);
    {
        let mut line = lock(&calls.line);
        (line.awaits_place, line.awaits_end) = (Some(5), Some(5));
    }
    for _ in 0..3 {
        calls.joined(a_place(4));
        calls.joined(a_place(5));
        calls.ended(ended.clone());
    }
    let heard: Vec<_> = heard.try_iter().collect();
    assert!(matches!(heard[..], [Word::Joined(_), Word::Ended(_)]));
    lock(&calls.line).awaits_place = Some(6);
    lock(&calls.line).begin(None);
    assert_eq!(lock(&calls.line).awaits_place, None);
}

#[test]
fn it_ends_with_the_gateway() {
    let mut world = World::in_call();
    world.say(Word::Over);
    assert_eq!((world.running(), world.state()), (0, out(Why::Offline)));
}

#[test]
fn the_one_that_is_told_may_drop_it() {
    let holds: Arc<Mutex<Option<Calls>>> = Arc::default();
    let (tell, told) = channel();
    let calls = Calls::with(Player::default(), {
        let holds = Arc::clone(&holds);
        move |_| {
            drop(holds.lock().expect("no panic").take());
            let _ = tell.send(());
        }
    });
    let calls = holds
        .lock()
        .expect("no panic")
        .insert(calls.expect("a thread"))
        .words
        .clone();
    let _ = calls.send(Word::Join(CHANNEL, Config::default()));
    let soon = Duration::from_secs(10);
    assert_eq!(told.recv_timeout(soon), Ok(()));
    // The thread ends too, and with it goes what it tells with.
    let gone = Err(RecvTimeoutError::Disconnected);
    assert_eq!(told.recv_timeout(soon), gone);
}

/// What was said before it was dropped may still wait.
#[test]
fn nothing_begins_once_it_is_over() {
    let mut world = World::in_call();
    let join_id = world.seat.join_id;
    world.told();
    lock(&world.seat.line).is_over = true;
    for word in [Word::Join(CHANNEL + 1, Config::default()), Word::Stop] {
        let _ = world.seat.words.send(word);
    }
    world.seat.run(&world.heard);
    assert_eq!(world.running(), 0);
    world.has_left(join_id);
    assert_eq!(world.told(), []);
    // Nor is anyone told who dropped it just as something was done.
    let mut world = World::in_call();
    world.told();
    lock(&world.seat.line).is_over = true;
    world.say(Word::Leave);
    assert_eq!(world.told(), []);
}

#[test]
fn dropping_it_ends_the_call() {
    let player = Player::default();
    let (tell, told) = channel();
    let calls = Calls::with(player.clone(), move |news| {
        if let News::State(state) = news {
            let _ = tell.send(state);
        }
    });
    let calls = calls.expect("a thread");
    lock(&calls.line).number = 1;
    calls.say(Word::Online(1, 25));
    calls.join(CHANNEL, Config::default());
    let soon = Duration::from_secs(10);
    assert_eq!(told.recv_timeout(soon), Ok(JOINING));
    let begun = Instant::now();
    let join_id = loop {
        match calls.next() {
            Some(ClientFrameKind::JoinCall(join)) => break join.join_id,
            Some(other) => panic!("{other:?}"),
            None => assert!(begun.elapsed() < soon, "it does not ask"),
        }
        thread::sleep(Duration::from_millis(1));
    };
    calls.joined(a_place(join_id));
    while player.played().tells.is_empty() {
        assert!(begun.elapsed() < soon, "it does not start");
        thread::sleep(Duration::from_millis(1));
    }
    (player.played().tells[0])(voice::Event::Connected);
    assert_eq!(told.recv_timeout(soon), Ok(IN));
    drop(calls);
    assert!(player.played().running.is_empty());
    // Whoever drops it knows, and may hold what `tell` waits for.
    assert!(told.recv().is_err());
}
