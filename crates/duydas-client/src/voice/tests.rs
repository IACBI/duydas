use super::*;
use std::sync::Mutex;

#[path = "../../examples/mouth_to_ear/chirp.rs"]
mod chirp;
#[path = "../../examples/mouth_to_ear/relay.rs"]
mod relay;

use crate::stand_in::{Reply, StandIn};
use chirp::{Chirps, Heard};
use relay::{Network, Relay};

type Plays = Box<dyn FnMut(&mut [f32]) + Send>;
type Hears = Box<dyn FnMut(&[f32]) + Send>;

/// A virtual sound card: every 10 ms, what all players give is mixed, and every listener hears
/// the mix at once.
#[derive(Clone, Default)]
struct Cable(Arc<Mutex<Ends>>);

#[derive(Default)]
struct Ends {
    next: u32,
    players: Vec<(u32, Plays)>,
    listeners: Vec<(u32, Hears)>,
    /// The most it was late by: the machine did not let it run.
    late: Duration,
    stop: bool,
}

impl Cable {
    fn start() -> (Self, JoinHandle<()>) {
        let cable = Self::default();
        let thread = thread::spawn({
            let cable = cable.clone();
            move || {
                let mut next = Instant::now();
                loop {
                    let mut ends = cable.0.lock().expect("the cable");
                    if ends.stop {
                        return;
                    }
                    ends.late = ends.late.max(next.elapsed());
                    let mut mix = [0.0; HOP];
                    for (_, plays) in &mut ends.players {
                        let mut piece = [0.0; HOP];
                        plays(&mut piece);
                        for (sum, sample) in mix.iter_mut().zip(piece) {
                            *sum += sample;
                        }
                    }
                    for (_, hears) in &mut ends.listeners {
                        hears(&mix);
                    }
                    drop(ends);
                    next += Duration::from_millis(10);
                    thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            }
        });
        (cable, thread)
    }

    fn plug(&self, hears: Option<Hears>, plays: Option<Plays>) -> Plug {
        let mut ends = self.0.lock().expect("the cable");
        ends.next += 1;
        let id = ends.next;
        ends.listeners.extend(hears.map(|hears| (id, hears)));
        ends.players.extend(plays.map(|plays| (id, plays)));
        Plug {
            cable: self.clone(),
            id,
        }
    }

    fn call(&self, muted: bool, identity: &Identity, place: &Place) -> Result<Talk, Error> {
        let cable = self.clone();
        let (tell, events) = channel();
        let tell = move |event| {
            let _ = tell.send(event);
        };
        let call = Call::start_with(muted, identity, place, tell, move |mut from, mut to| {
            Ok(cable.plug(
                Some(Box::new(move |samples| from.give(samples))),
                Some(Box::new(move |out| to.fill(out, Instant::now()))),
            ))
        })?;
        Ok(Talk { call, events })
    }

    fn plugs(&self) -> usize {
        self.0.lock().expect("the cable").players.len()
    }
}

/// A call with what it told.
struct Talk {
    call: Call,
    events: Receiver<Event>,
}

impl std::ops::Deref for Talk {
    type Target = Call;

    fn deref(&self) -> &Call {
        &self.call
    }
}

struct Plug {
    cable: Cable,
    id: u32,
}

impl Drop for Plug {
    fn drop(&mut self) {
        let mut ends = self.cable.0.lock().expect("the cable");
        ends.players.retain(|(id, _)| *id != self.id);
        ends.listeners.retain(|(id, _)| *id != self.id);
    }
}

impl Devices for Plug {
    fn microphone(&self) -> DeviceStats {
        DeviceStats::default()
    }

    fn speakers(&self) -> DeviceStats {
        DeviceStats::default()
    }
}

struct NoDevices;

impl Devices for NoDevices {
    fn microphone(&self) -> DeviceStats {
        DeviceStats::default()
    }

    fn speakers(&self) -> DeviceStats {
        DeviceStats::default()
    }
}

fn identity() -> Identity {
    Identity::new().expect("an identity")
}

/// A server at these addresses, which nobody runs.
fn place(addresses: &[SocketAddr]) -> Place {
    let candidate = |address: &SocketAddr| Candidate {
        kind: ice::Kind::Host,
        address: *address,
        priority: 1,
        foundation: "1".into(),
    };
    Place {
        credentials: Credentials::generate().expect("credentials"),
        candidates: addresses.iter().map(candidate).collect(),
        fingerprint: [0; FINGERPRINT],
        ssrc: 1,
        tunnel: None,
    }
}

pub(super) fn shared() -> Arc<Shared> {
    Arc::new(Shared {
        muted: AtomicBool::new(false),
        volume: AtomicU32::new(1.0f32.to_bits()),
        piece: AtomicUsize::new(0),
        underruns: AtomicU32::new(0),
        lost: AtomicU64::new(0),
        dropped: AtomicU64::new(0),
        stop: AtomicBool::new(false),
    })
}

/// Later than a machine that has time for it wakes a thread.
const STALL: Duration = Duration::from_millis(30);
/// Too soon for any call with 20 ms on the network.
const LEAST: Duration = Duration::from_millis(60);
const SOON: Duration = Duration::from_secs(10);

#[test]
fn chirps_are_found_and_timed() {
    // Heard straight, and again 123 ms later, quieter and upside down, in some noise.
    let mut chirps = Chirps::new(0.25);
    let mut straight = vec![0.0; 6 * 48_000];
    assert!(chirps.add_to(&mut straight));
    let mut noise = 1u32;
    let later = 123 * 48;
    let heard: Vec<f32> = (0..straight.len())
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = 0.01 * (noise as f32 / u32::MAX as f32 - 0.5);
            let again = i.checked_sub(later).map_or(0.0, |i| straight[i]);
            straight[i] - 0.3 * again + noise
        })
        .collect();
    let heard = Heard::new(&heard);
    assert!(heard.starts()[0].abs_diff(48_336 - 2880) <= 4);
    let level = heard.level().expect("chirps");
    assert!((level - 0.25).abs() < 0.01, "{level}");
    let latencies = heard.latencies(LEAST);
    assert!(latencies.len() >= 4, "{latencies:?}");
    for latency in latencies {
        let ms = latency.expect("heard again").as_secs_f64() * 1000.0;
        assert!((ms - 123.0).abs() < 0.2, "{ms}");
    }
    // Unbroken ones follow each other at once.
    let mut unbroken = vec![0.0; 2 * 2880];
    Chirps::unbroken(0.25).add_to(&mut unbroken);
    assert_eq!(unbroken[..2880], unbroken[2880..]);
    assert_eq!(unbroken[..2880], straight[48_336 - 2880..][..2880]);
    // Nothing is found where there is nothing.
    assert!(Heard::new(&[0.0; 48_000]).level().is_none());
    let once = Heard::new(&straight).latencies(LEAST);
    // Of 6 s, those with 760 ms after them, wherever the first is.
    assert_eq!(Heard::new(&straight).expected(), 5);
    assert!(
        once.len() >= 4 && once.iter().all(Option::is_none),
        "{once:?}"
    );
}

#[test]
fn the_echo_of_a_room_is_not_taken_for_the_call() {
    let mut chirps = Chirps::new(0.25);
    let mut straight = vec![0.0; 6 * 48_000];
    chirps.add_to(&mut straight);
    // A reflection every 7 ms, 3 dB down each, and the call after 150 ms.
    let heard = |call: f32| -> Vec<f32> {
        let mut heard = straight.clone();
        for (after, gain) in (1..60)
            .map(|n| (n * 7, 0.7f32.powi(n)))
            .chain([(150, call)])
        {
            for i in after as usize * 48..heard.len() {
                heard[i] += gain * straight[i - after as usize * 48];
            }
        }
        heard
    };
    let with = Heard::new(&heard(0.1)).latencies(LEAST);
    assert!(with.len() >= 4);
    for latency in with {
        let ms = latency.expect("the call").as_secs_f64() * 1000.0;
        assert!((ms - 150.0).abs() < 0.5, "{ms}");
    }
    let without = Heard::new(&heard(0.0)).latencies(LEAST);
    assert!(without.iter().all(Option::is_none), "{without:?}");
}

#[test]
fn faint_chirps_are_found_in_noise() {
    // As through a room, from quiet speakers: no louder than the noise, and the call's 10 dB
    // fainter.
    let mut chirps = Chirps::new(0.01);
    let mut straight = vec![0.0; 6 * 48_000];
    chirps.add_to(&mut straight);
    let mut noise = 1u32;
    let later = 180 * 48;
    let heard: Vec<f32> = (0..straight.len())
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = 0.02 * (noise as f32 / u32::MAX as f32 - 0.5);
            let again = i.checked_sub(later).map_or(0.0, |i| straight[i]);
            straight[i] + 0.3 * again + noise
        })
        .collect();
    let latencies = Heard::new(&heard).latencies(LEAST);
    assert!(latencies.len() >= 4, "{latencies:?}");
    for latency in latencies {
        let ms = latency.expect("heard again").as_secs_f64() * 1000.0;
        assert!((ms - 180.0).abs() < 0.5, "{ms}");
    }
}

#[test]
fn chirps_are_found_again_after_a_gap() {
    let mut chirps = Chirps::new(0.25);
    let mut straight = vec![0.0; 12 * 48_000];
    chirps.add_to(&mut straight);
    let later = 120 * 48;
    let mut heard: Vec<f32> = (0..straight.len())
        .map(|i| straight[i] + i.checked_sub(later).map_or(0.0, |i| 0.5 * straight[i]))
        .collect();
    // 25 ms go missing, and later a whole chirp.
    heard.drain(3 * 48_000..3 * 48_000 + 25 * 48);
    heard[6 * 48_336 - 1200..][..2880].fill(0.0);
    let latencies = Heard::new(&heard).latencies(LEAST);
    assert_eq!(latencies.len(), 11, "{latencies:?}");
    let right = latencies.iter().flatten().filter(|latency| {
        let ms = latency.as_secs_f64() * 1000.0;
        (ms - 120.0).abs() < 0.2
    });
    assert!(right.count() >= 9, "{latencies:?}");
}

#[test]
fn lost_microphone_audio_is_made_up_with_silence() {
    let (to, mut from) = ring(MICROPHONE_RING);
    let shared = shared();
    let mut microphone = FromMicrophone::new(to, &shared);
    let piece = [0.5; 4096];
    for _ in 0..4 {
        microphone.give(&piece);
    }
    assert_eq!(shared.lost.load(Ordering::Relaxed), 0);
    // The voice thread is behind: this is lost.
    microphone.give(&piece[..1000]);
    assert_eq!(shared.lost.load(Ordering::Relaxed), 1000);
    let mut out = vec![9.0; MICROPHONE_RING];
    assert_eq!(from.pop(&mut out), MICROPHONE_RING);
    // As much silence comes in its place, so that the count stays right.
    microphone.give(&piece[..10]);
    assert_eq!(from.pop(&mut out), 1010);
    assert!(out[..1000].iter().all(|&sample| sample == 0.0));
    assert!(out[1000..1010].iter().all(|&sample| sample == 0.5));
    assert_eq!(shared.lost.load(Ordering::Relaxed), 1000);
    // Nothing overtakes the silence: while it has no room, what comes is lost too.
    for _ in 0..4 {
        microphone.give(&piece);
    }
    microphone.give(&piece[..1000]);
    assert_eq!(from.pop(&mut out[..600]), 600);
    microphone.give(&piece[..10]);
    assert_eq!(shared.lost.load(Ordering::Relaxed), 2010);
    assert_eq!(from.pop(&mut out), MICROPHONE_RING);
    assert!(out[MICROPHONE_RING - 600..].iter().all(|&s| s == 0.0));
    microphone.give(&piece[..10]);
    assert_eq!(from.pop(&mut out), 420);
}

#[test]
fn the_callbacks_wake_the_voice_thread() {
    let shared = shared();
    let mut microphone = FromMicrophone::new(ring(16).0, &shared);
    let mut speakers = ToSpeakers::new(ring(16).1, &shared);
    let woken = |call: &mut dyn FnMut()| {
        // Whatever came before is used up.
        thread::park_timeout(Duration::ZERO);
        call();
        let start = Instant::now();
        thread::park_timeout(SOON);
        start.elapsed() < SOON / 2
    };
    assert!(woken(&mut || microphone.give(&[0.0])));
    assert!(woken(&mut || speakers.fill(&mut [0.0], Instant::now())));
}

#[test]
fn the_speakers_run_dry_only_once_the_call_played() {
    let (mut to, from) = ring(SPEAKERS_RING);
    let shared = shared();
    let mut speakers = ToSpeakers::new(from, &shared);
    let underruns = || shared.underruns.load(Ordering::Relaxed);
    let now = Instant::now();
    let mut out = [9.0; 1056];
    speakers.fill(&mut out, now);
    assert_eq!(out, [0.0; 1056]);
    assert_eq!(underruns(), 0);
    to.push(&[0.5; 500]);
    speakers.fill(&mut out[..480], now);
    assert_eq!(out[..480], [0.5; 480]);
    assert_eq!(underruns(), 0);
    speakers.fill(&mut out[..480], now);
    assert_eq!(out[..20], [0.5; 20]);
    assert_eq!(out[20..480], [0.0; 460]);
    assert_eq!(underruns(), 1);
}

#[test]
fn a_piece_is_what_a_burst_of_calls_takes() {
    let shared = shared();
    let mut speakers = ToSpeakers::new(ring(16).1, &shared);
    let start = Instant::now();
    let mut take = |ms, count| {
        speakers.fill(&mut vec![0.0; count], start + Duration::from_millis(ms));
        shared.piece.load(Ordering::Relaxed)
    };
    // The device's whole buffer, at first, tells nothing.
    assert_eq!(take(0, 1056), 0);
    assert_eq!(take(1, 1056), 0);
    // What comes in several calls counts as one, and the one before counts until this is whole.
    assert_eq!(take(20, 480), 480);
    assert_eq!(take(20, 480), 960);
    assert_eq!(take(21, 64), 1024);
    assert_eq!(take(41, 480), 1024);
    assert_eq!(take(61, 480), 480);
}

/// The far ends of an engine's rings and channels.
struct Around {
    feed: Producer,
    drain: Consumer,
    events: Receiver<Event>,
    commands: Sender<Command>,
    queue: SyncSender<Datagram>,
}

#[test]
fn a_default_is_in_place_of_what_is_not_connected() {
    let device = |id: &str| Device {
        id: id.to_owned(),
        name: String::new(),
        default: false,
    };
    let of = |microphone: Option<&str>, speakers: Option<&str>| Config {
        microphone: microphone.map(str::to_owned),
        speakers: speakers.map(str::to_owned),
    };
    let connected = |microphones, speakers| Connected {
        microphones,
        speakers,
    };
    let (a, b) = (Some(vec![device("a")]), Some(vec![device("b")]));
    let there = connected(a.clone(), b.clone());
    let both = of(Some("a"), Some("b"));
    assert_eq!(both.clone().among(&there), both);
    assert_eq!(of(Some("b"), Some("b")).among(&there), of(None, Some("b")));
    assert_eq!(of(Some("a"), Some("a")).among(&there), of(Some("a"), None));
    assert_eq!(Config::default().among(&there), Config::default());
    let none = connected(Some(vec![]), Some(vec![]));
    assert_eq!(both.clone().among(&none), Config::default());
    // Whether it is there shows when it is opened.
    assert_eq!(both.clone().among(&connected(None, b)), both);
    assert_eq!(both.clone().among(&connected(a, None)), both);
}

/// An engine without threads.
fn engine() -> (Engine, Around) {
    let now = Instant::now();
    let host = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
    let credentials = Credentials::generate().expect("credentials");
    let agent = Agent::new(
        Mode::Full,
        credentials,
        &[host],
        ice::Config::default(),
        now,
    )
    .expect("an agent");
    let certificate = Arc::new(Certificate::generate().expect("a certificate"));
    let (feed, microphone) = ring(MICROPHONE_RING);
    let (speakers, drain) = ring(SPEAKERS_RING);
    let (commands, commanded) = channel();
    let (tell, events) = channel();
    let (queue, datagrams) = sync_channel(QUEUE);
    let engine = Engine {
        transport: Transport::new(agent, certificate),
        media: Media::new(now, Duration::ZERO).expect("media"),
        sockets: Vec::new(),
        tunnel: None,
        udp_until: now,
        queue: queue.clone(),
        microphone,
        speakers,
        margin: 0,
        underruns: 0,
        connected: false,
        end: None,
        busy: Duration::ZERO,
        packet: Vec::new(),
        report: Vec::new(),
        commands: commanded,
        datagrams,
        tell: Box::new(move |event| {
            let _ = tell.send(event);
        }),
        speaking: Vec::new(),
        speak_now: Vec::new(),
        works: (true, true),
        look_at: now,
        shared: shared(),
    };
    let around = Around {
        feed,
        drain,
        events,
        commands,
        queue,
    };
    (engine, around)
}

#[test]
fn the_call_plays_no_further_ahead_than_it_must() {
    let (mut engine, Around { mut drain, .. }) = engine();
    let now = Instant::now();
    let mut out = vec![0.0; SPEAKERS_RING];
    // A piece ahead, in frames.
    engine.play(now);
    assert_eq!(drain.len(), FRAME);
    drain.pop(&mut out[..HOP]);
    engine.play(now);
    assert_eq!(drain.len(), HOP, "a piece is enough");
    drain.pop(&mut out[..1]);
    engine.play(now);
    assert_eq!(drain.len(), HOP - 1 + FRAME);
    // A device that takes more at a time has more ready.
    engine.shared.piece.store(2000, Ordering::Relaxed);
    engine.play(now);
    assert!((2000..2000 + FRAME).contains(&drain.len()));
    engine.shared.piece.store(HOP, Ordering::Relaxed);
    // Each time it ran dry, 5 ms more, however many pieces came short.
    engine.shared.underruns.store(3, Ordering::Relaxed);
    engine.play(now);
    engine.play(now);
    assert_eq!(engine.margin, MARGIN_STEP);
    while drain.len() >= HOP + MARGIN_STEP {
        drain.pop(&mut out[..1]);
    }
    engine.play(now);
    assert_eq!(drain.len(), HOP + MARGIN_STEP - 1 + FRAME);
    // Up to 100 ms, and whatever a device says it takes, the ring holds.
    engine.shared.piece.store(usize::MAX, Ordering::Relaxed);
    for underruns in 4..60 {
        engine.shared.underruns.store(underruns, Ordering::Relaxed);
        engine.play(now);
    }
    assert_eq!(engine.margin, MOST_MARGIN);
    let most = MOST_PIECE + MOST_MARGIN;
    assert!((most..most + FRAME).contains(&drain.len()));
}

#[test]
fn speakers_that_ran_dry_before_the_call_connected_cost_it_nothing() {
    let (mut engine, Around { events, .. }) = engine();
    let now = Instant::now();
    engine.shared.underruns.store(1, Ordering::Relaxed);
    engine.play(now);
    assert_eq!(engine.margin, MARGIN_STEP);
    // Once more, in the turn that connects it.
    engine.shared.underruns.store(2, Ordering::Relaxed);
    engine.begin();
    engine.play(now);
    assert_eq!(engine.margin, 0);
    assert!(engine.connected);
    assert!(matches!(events.try_recv(), Ok(Event::Connected)));
    engine.shared.underruns.store(3, Ordering::Relaxed);
    engine.play(now);
    assert_eq!(engine.margin, MARGIN_STEP, "after that it counts");
}

#[test]
fn a_device_that_does_not_work_is_told_of_once() {
    struct Failing(Option<audio::Error>);
    impl Devices for Failing {
        fn microphone(&self) -> DeviceStats {
            DeviceStats {
                failed: self.0.clone(),
                ..DeviceStats::default()
            }
        }

        fn speakers(&self) -> DeviceStats {
            DeviceStats::default()
        }
    }
    // Without the other end of its commands it would leave.
    let (mut engine, around) = engine();
    engine.connected = true;
    let start = Instant::now();
    let mut at = |seconds, error| {
        let now = start + Duration::from_secs(seconds);
        let wake = engine.turn(now, &Failing(error)).expect("a time to look");
        assert!(wake <= now + LOOK_AGAIN, "nothing else may wake it");
        around.events.try_iter().collect::<Vec<_>>()
    };
    let told = |microphone| {
        vec![Event::Devices {
            microphone,
            speakers: true,
        }]
    };
    assert_eq!(at(1, None), []);
    assert_eq!(at(2, Some(audio::Error::Denied)), told(false));
    assert_eq!(at(3, Some(audio::Error::Denied)), []);
    assert_eq!(at(4, None), told(true));
}

#[test]
fn the_volume_set_is_the_one_played() {
    let start = Instant::now();
    let mut speaker = Media::new(start, Duration::ZERO).expect("media");
    let mut chirps = Chirps::unbroken(0.5);
    let (mut engine, Around { mut drain, .. }) = engine();
    let mut loudest = |volume: f32, from: u32, engine: &mut Engine| {
        engine
            .shared
            .volume
            .store(volume.to_bits(), Ordering::Relaxed);
        let mut loudest = 0.0f32;
        for step in from..from + 50 {
            let now = start + Duration::from_millis(10) * step;
            let mut hop = [0.0; HOP];
            chirps.add_to(&mut hop);
            if let Some(packet) = speaker.capture(&hop, now) {
                engine.media.receive_rtp(packet, now);
            }
            engine.play(now);
            drain.pop(&mut hop);
            loudest = hop
                .iter()
                .fold(loudest, |most, sample| most.max(sample.abs()));
        }
        loudest
    };
    assert!(loudest(1.0, 0, &mut engine) > 0.1);
    // What was ahead of the speakers is out after a frame or two.
    loudest(0.0, 50, &mut engine);
    assert!(loudest(0.0, 100, &mut engine) == 0.0);
}

#[test]
fn the_volume_of_a_source_gets_to_what_is_played() {
    let start = Instant::now();
    let mut speaker = Media::new(start, Duration::ZERO).expect("media");
    let mut chirps = Chirps::unbroken(0.5);
    let (mut engine, Around { commands, .. }) = engine();
    let mut loudest = |from: u32, engine: &mut Engine| {
        let mut loudest = 0.0f32;
        for step in from..from + 50 {
            let now = start + Duration::from_millis(10) * step;
            let mut hop = [0.0; HOP];
            chirps.add_to(&mut hop);
            if let Some(packet) = speaker.capture(&hop, now) {
                engine.media.receive_rtp(packet, now);
            }
            if step % 2 == 0 {
                let played = engine.media.play(now).iter();
                loudest = played.fold(loudest, |most, sample| most.max(sample.abs()));
            }
        }
        loudest
    };
    assert!(loudest(0, &mut engine) > 0.1);
    let ssrc = engine.media.sources().next().expect("one").ssrc;
    let silent = Command::Volumes(vec![(ssrc, 0.0)]);
    commands.send(silent).expect("the engine is there");
    engine.obey(start, &NoDevices);
    assert!(loudest(50, &mut engine) == 0.0);
}

#[test]
fn a_flood_does_not_hold_the_audio_up() {
    let (mut engine, around) = engine();
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
    for _ in 0..BATCH + 1 {
        let junk = Datagram {
            local: at,
            from: at,
            data: vec![0; 20],
        };
        around.queue.try_send(junk).expect("room");
    }
    let now = Instant::now();
    // It comes back for the rest at once, and then has nothing more to do.
    assert_eq!(engine.turn(now, &NoDevices), Some(now));
    assert_ne!(engine.turn(now, &NoDevices), Some(now));
    assert!(engine.datagrams.try_recv().is_err());
    assert_eq!(around.drain.len(), FRAME);
}

#[test]
fn datagrams_past_the_queue_are_dropped_and_counted() {
    let (local, socket) = open_socket(Ipv4Addr::LOCALHOST.into()).expect("a socket");
    let shared = shared();
    let (_, datagrams, listeners) =
        listen(&vec![(local, Arc::new(socket))], &shared).expect("threads");
    let from = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
    let deadline = Instant::now() + SOON;
    while shared.dropped.load(Ordering::Relaxed) == 0 {
        assert!(Instant::now() < deadline, "none dropped");
        from.send_to(&[7], local).expect("sent");
        thread::yield_now();
    }
    drop(listeners);
    assert_eq!(datagrams.try_iter().count(), QUEUE);
}

#[test]
fn the_voice_thread_wakes_for_the_transports_timers() {
    let (mut engine, _around) = engine();
    let now = Instant::now();
    assert_eq!(engine.turn(now, &NoDevices), None);
    let server = place(&[(Ipv4Addr::LOCALHOST, 9).into()]);
    let (credentials, candidates) = (&server.credentials, &server.candidates);
    let taken = (engine.transport).set_remote(credentials, candidates, &server.fingerprint, now);
    taken.expect("a server");
    let wake = engine.turn(now, &NoDevices);
    assert!(wake.is_some_and(|at| at > now), "{wake:?}");
    assert_eq!(wake, engine.transport.poll_timeout());
}

#[test]
fn leaving_closes_the_transport() {
    let (mut engine, around) = engine();
    around.commands.send(Command::Leave).expect("sent");
    engine.turn(Instant::now(), &NoDevices);
    assert!(matches!(engine.end, Some(End::Left)));
    assert_eq!(engine.transport.state(), transport::State::Disconnected);
    assert!(around.events.try_recv().is_err());
}

#[test]
fn nothing_said_before_the_call_connects_is_made_into_packets() {
    let (mut engine, mut around) = engine();
    let mut chirps = Chirps::unbroken(0.5);
    let now = Instant::now();
    for _ in 0..50 {
        let mut hop = [0.0; HOP];
        chirps.add_to(&mut hop);
        around.feed.push(&hop);
        engine.turn(now, &NoDevices);
    }
    assert_eq!(engine.media.stats(now).packets, 0);
    assert_eq!(engine.microphone.len(), 0);
}

#[test]
fn how_a_call_ended_is_told_once_its_devices_are_released() {
    let (cable, card) = Cable::start();
    // Nobody answers there.
    let nobody = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
    let nobody = place(&[nobody.local_addr().expect("its address")]);
    let call = cable.call(false, &identity(), &nobody).expect("a call");
    assert_eq!(cable.plugs(), 1);
    let end = call.events.recv_timeout(Duration::from_secs(60));
    assert_eq!(end, Ok(Event::Failed(Failure::NoPath)));
    assert_eq!(cable.plugs(), 0);
    assert!(call.events.recv().is_err(), "the channel closes");
    assert_eq!(call.stats(), None);
    call.set_muted(true);

    // Port 0 is none.
    let unusable = place(&[(Ipv4Addr::LOCALHOST, 0).into()]);
    let refused = cable.call(false, &identity(), &unusable);
    let why = transport::Error::Ice(ice::Error::Candidate);
    assert!(matches!(refused, Err(Error::Refused(error)) if error == why));
    assert_eq!(cable.plugs(), 0);
    cable.0.lock().expect("the cable").stop = true;
    card.join().expect("the cable");
}

#[test]
fn the_address_is_the_one_that_reaches_the_server() {
    let loopback = IpAddr::from(Ipv4Addr::LOCALHOST);
    let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped().into();
    assert_eq!(routes([mapped]), [loopback]);
    assert_eq!(routes([loopback, mapped]), [loopback]);
    let nowhere = Call::start_with(
        false,
        &identity(),
        &place(&[]),
        |_| {},
        |_, _| Ok(NoDevices),
    );
    assert!(matches!(nowhere, Err(Error::NoRoute)));
}

#[test]
fn a_device_that_does_not_open_is_told() {
    let server = place(&[(Ipv4Addr::LOCALHOST, 9).into()]);
    let refused = Call::start_with(
        false,
        &identity(),
        &server,
        |_| {},
        |_, _| Err::<NoDevices, _>(Error::Microphone(audio::Error::Denied)),
    );
    assert!(matches!(
        refused,
        Err(Error::Microphone(audio::Error::Denied))
    ));
}

#[test]
fn a_call_carries_sound_from_one_machine_to_another() {
    let (cable, card) = Cable::start();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let probe = cable.plug(
        Some(Box::new({
            let heard = Arc::clone(&heard);
            move |samples| heard.lock().expect("heard").extend_from_slice(samples)
        })),
        Some(Box::new({
            let mut chirps = Chirps::new(0.25);
            move |out| {
                chirps.add_to(out);
            }
        })),
    );
    let mut tries = 0;
    let (a, b, relay, ssrc) = loop {
        tries += 1;
        cable.0.lock().expect("the cable").late = Duration::ZERO;
        let network = Network {
            delay: Duration::from_millis(20),
            loss: 0.0,
            speakers: 1,
        };
        let (one, other) = (identity(), identity());
        let (relay, places) = Relay::start(&[&one, &other], network);
        let a = cable.call(false, &one, &places[0]).expect("a call");
        let b = cable.call(true, &other, &places[1]).expect("a call");
        // So that a chirp that comes around again dies down.
        b.set_volume(0.4);
        for call in [&a, &b] {
            assert_eq!(call.events.recv_timeout(SOON), Ok(Event::Connected));
        }
        thread::sleep(Duration::from_secs(1));
        heard.lock().expect("heard").clear();
        thread::sleep(Duration::from_secs(7));
        let late = cable.0.lock().expect("the cable").late;
        // Taken out, so that the cable does not wait while they are looked for.
        let samples = std::mem::take(&mut *heard.lock().expect("heard"));
        let latencies = Heard::new(&samples).latencies(LEAST);
        let mut came: Vec<u128> = latencies
            .iter()
            .flatten()
            .map(Duration::as_millis)
            .collect();
        came.sort_unstable();
        let played = b.stats().expect("stats");
        eprintln!(
            "{came:?} ms, of {}; the cable was late by up to {late:?}; the speakers ran dry {} \
             times, and play {:?} ahead",
            latencies.len(),
            played.underruns,
            played.margin
        );
        // 20 ms on the network and 57 in the media; a busy machine adds to it.
        let in_time = came.len() * 4 >= latencies.len() * 3
            && came.len() >= 4
            && (70..250).contains(&came[came.len() / 2]);
        if in_time {
            break (a, b, relay, places[0].ssrc);
        }
        // A call makes room for each stall, and keeps it. One made while the machine stood
        // still says nothing about a call, so another is made; any other has to be in time.
        assert!(late > STALL && tries < 3, "{latencies:?}, late by {late:?}");
        drop((a, b, relay));
    };

    let (at_a, at_b) = (a.stats().expect("stats"), b.stats().expect("stats"));
    assert!(at_a.sent.packets > 10 && at_b.sent.packets == 0);
    assert!(at_a.busy > Duration::ZERO);
    assert_eq!((at_a.dropped, at_b.dropped), (0, 0));
    // It comes as the source that the server gave.
    assert_eq!(at_b.sources.len(), 1);
    assert_eq!(at_b.sources[0].ssrc, ssrc);
    // B's reports reach a, and answer a's.
    let deadline = Instant::now() + SOON;
    while a.stats().expect("stats").sent.round_trip.is_none() {
        assert!(Instant::now() < deadline, "no reports");
        thread::sleep(Duration::from_millis(10));
    }
    // Each one is told who speaks: the only one with a microphone that is on.
    for call in [&a, &b] {
        let told: Vec<Event> = call.events.try_iter().collect();
        assert!(told.contains(&Event::Speaking(vec![ssrc])), "{told:?}");
        let is_that = |event: &Event| matches!(event, Event::Speaking(who) if who.is_empty() || *who == [ssrc]);
        assert!(told.iter().all(is_that), "{told:?}");
    }
    // Muted, a sends no more voice.
    a.set_muted(true);
    thread::sleep(Duration::from_millis(100));
    let muted = a.stats().expect("stats").sent.packets;
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(a.stats().expect("stats").sent.packets, muted);
    // Junk changes nothing.
    let junk = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
    let address = at_b.path.expect("connected").local;
    // Its first byte says what each claims to be: STUN, DTLS, RTP and others.
    for i in 0..1024u32 {
        let data = vec![i as u8; 1 + i as usize * 7 % 1400];
        let _ = junk.send_to(&data, address);
    }
    // Leaving releases the devices and says goodbye.
    drop(a);
    assert_eq!(cable.plugs(), 2);
    let deadline = Instant::now() + SOON;
    while !b.stats().expect("b goes on").sources.is_empty() {
        assert!(Instant::now() < deadline, "no goodbye");
        thread::sleep(Duration::from_millis(10));
    }
    let told: Vec<Event> = b.events.try_iter().collect();
    let is_speaking = |event: &Event| matches!(event, Event::Speaking(_));
    assert!(told.iter().all(is_speaking), "{told:?}");
    assert!(
        told.last()
            .is_none_or(|last| *last == Event::Speaking(Vec::new()))
    );
    drop((b, probe, relay));
    assert_eq!(cable.plugs(), 0);
    cable.0.lock().expect("the cable").stop = true;
    card.join().expect("the cable");
}

/// A network that lets only the web out: what comes through the tunnel gets to this address of the
/// server's, and the other way round.
fn web(to: SocketAddr) -> StandIn {
    StandIn::new(move |_, _| {
        Reply::Talk(Box::new(move |talk| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
            socket.connect(to).expect("connected");
            let (back, mut send) = (socket.try_clone().expect("a socket"), talk.sender());
            back.set_read_timeout(Some(Duration::from_millis(100)))
                .expect("a timeout");
            let is_over = Arc::new(AtomicBool::new(false));
            let its_end = Arc::clone(&is_over);
            let thread = thread::spawn(move || {
                let mut buffer = [0; 2048];
                while !its_end.load(Ordering::Relaxed) {
                    if let Ok(length) = back.recv(&mut buffer) {
                        send(&buffer[..length]);
                    }
                }
            });
            while let Some(data) = talk.datagram() {
                let _ = socket.send(&data);
            }
            is_over.store(true, Ordering::Relaxed);
            thread.join().expect("no panic");
        }))
    })
}

fn tunnel_to(server: &StandIn) -> Option<Tunnel> {
    Some(Tunnel {
        address: server.address(),
        trust: server.trust(),
        ticket: crate::secret::Secret::new("a ticket".to_owned()),
    })
}

#[test]
fn a_call_goes_through_the_web_where_udp_is_blocked() {
    let (cable, card) = Cable::start();
    let mut chirps = Chirps::unbroken(0.25);
    let probe = cable.plug(
        None,
        Some(Box::new(move |out| {
            chirps.add_to(out);
        })),
    );
    let network = Network {
        delay: Duration::ZERO,
        loss: 0.0,
        speakers: 1,
    };
    let [one, other, third] = [(); 3].map(|()| identity());
    let (relay, mut places) = Relay::start(&[&one, &other, &third], network);
    let webs = [0, 1, 2].map(|index| web(places[index].candidates[0].address));
    // The first has no address that reaches the server at all, the second gets no answer, and the
    // third needs no tunnel.
    let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
    places[0].candidates.clear();
    places[1].candidates[0].address = silent.local_addr().expect("its address");
    for (place, web) in places.iter_mut().zip(&webs) {
        place.tunnel = tunnel_to(web);
    }
    let start = Instant::now();
    let calls = [&one, &other, &third]
        .iter()
        .zip(&places)
        .map(|(identity, place)| cable.call(false, identity, place).expect("a call"))
        .collect::<Vec<_>>();
    for (call, is_tunnel) in calls.iter().zip([true, true, false]) {
        assert_eq!(call.events.recv_timeout(SOON), Ok(Event::Connected));
        let path = call.stats().expect("stats").path.expect("a path");
        assert_eq!(ice::is_tunnel(path.local), is_tunnel, "{path:?}");
    }
    // The others' voice comes, whichever way each of them goes.
    for call in &calls {
        while call.stats().expect("stats").sources.len() < 2 {
            assert!(start.elapsed() < SOON * 2, "{:?}", call.stats());
            thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(webs.each_ref().map(|web| web.lines().len()), [1, 1, 0]);
    // Whoever leaves says goodbye through the tunnel too.
    let mut calls = calls.into_iter();
    drop(calls.next());
    let rest: Vec<_> = calls.collect();
    let start = Instant::now();
    while rest
        .iter()
        .any(|call| call.stats().expect("stats").sources.len() > 1)
    {
        assert!(start.elapsed() < SOON, "no goodbye");
        thread::sleep(Duration::from_millis(10));
    }
    drop((rest, probe, relay));
    cable.0.lock().expect("the cable").stop = true;
    card.join().expect("the cable");
}

/// A network where the first checks get lost.
#[test]
fn the_tunnel_is_closed_once_udp_works() {
    let (cable, card) = Cable::start();
    let network = Network {
        delay: Duration::ZERO,
        loss: 0.0,
        speakers: 1,
    };
    let one = identity();
    let (relay, mut places) = Relay::start(&[&one], network);
    let (tell, told) = channel();
    let tell = Mutex::new(tell);
    // What goes through this gets nowhere.
    let web = StandIn::new(move |_, _| {
        let tell = tell.lock().expect("no panic").clone();
        Reply::Talk(Box::new(move |talk| {
            let _ = tell.send("open");
            // It answers pings, so that only the client ends it.
            while talk.datagram().is_some() {}
            let _ = tell.send("closed");
        }))
    });
    let [near, far] = [(); 2].map(|()| {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        let timeout = Some(Duration::from_millis(5));
        socket.set_read_timeout(timeout).expect("a timeout");
        socket
    });
    far.connect(places[0].candidates[0].address)
        .expect("connected");
    places[0].candidates[0].address = near.local_addr().expect("its address");
    places[0].tunnel = tunnel_to(&web);
    let call = cable.call(false, &one, &places[0]).expect("a call");
    assert_eq!(told.recv_timeout(SOON), Ok("open"));
    let is_over = Arc::new(AtomicBool::new(false));
    let its_end = Arc::clone(&is_over);
    let router = thread::spawn(move || {
        // Those until now are lost.
        near.set_nonblocking(true).expect("set");
        let mut buffer = [0; 2048];
        while near.recv_from(&mut buffer).is_ok() {}
        near.set_nonblocking(false).expect("set");
        let mut client = None;
        while !its_end.load(Ordering::Relaxed) {
            if let Ok((length, from)) = near.recv_from(&mut buffer) {
                client = Some(from);
                let _ = far.send(&buffer[..length]);
            }
            if let Some(client) = client
                && let Ok(length) = far.recv(&mut buffer)
            {
                let _ = near.send_to(&buffer[..length], client);
            }
        }
    });
    assert_eq!(call.events.recv_timeout(SOON), Ok(Event::Connected));
    let path = call.stats().expect("stats").path.expect("a path");
    assert!(!ice::is_tunnel(path.local), "{path:?}");
    // The call goes on without it.
    assert_eq!(told.recv_timeout(SOON), Ok("closed"));
    assert!(call.stats().is_some());
    drop((call, relay));
    is_over.store(true, Ordering::Relaxed);
    router.join().expect("no panic");
    cable.0.lock().expect("the cable").stop = true;
    card.join().expect("the cable");
}

#[test]
fn the_tunnel_waits_for_udp_only_so_long() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let (mut engine, _around) = engine();
    let now = Instant::now();
    engine.udp_until = now + UDP_FIRST;
    engine.tunnel = tunnel_to(&server).map(tunnel::Line::new);
    let is_opened = |engine: &Engine| engine.tunnel.as_ref().map(tunnel::Line::is_opened);
    assert_eq!(engine.turn(now, &NoDevices), Some(now + UDP_FIRST));
    assert_eq!(is_opened(&engine), Some(false));
    assert_eq!(engine.turn(now + UDP_FIRST, &NoDevices), None);
    assert_eq!(is_opened(&engine), Some(true));
}
