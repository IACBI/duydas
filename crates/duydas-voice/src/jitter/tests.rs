//! The buffer against a simulated network: delays, loss, reordering, spikes, clock drift, pauses
//! and timestamps that wrap, all from a seeded generator so that every run is the same.

use super::*;
use crate::testing::Rng;

const FRAME: Duration = Duration::from_millis(20);

/// A simulated call: one sender, the network, and a receiver whose device asks for a frame
/// every 20 ms of its own clock.
struct Call {
    seconds: f64,
    /// How much faster than nominal the sender's and the receiver's clocks run, in ppm.
    sender_ppm: f64,
    receiver_ppm: f64,
    /// The first timestamp.
    timestamp: u32,
    seed: u64,
}

impl Default for Call {
    fn default() -> Self {
        Self {
            seconds: 60.0,
            sender_ppm: 0.0,
            receiver_ppm: 0.0,
            timestamp: 12_345,
            seed: 1,
        }
    }
}

/// What a call did, after the first two seconds.
#[derive(Default)]
struct Outcome {
    turns: u64,
    played: u64,
    recovered: u64,
    concealed: u64,
    silent: u64,
    sent: u64,
    lost: u64,
    /// From sending to playing, in ms, of frames played, by when they played.
    latency: Vec<(f64, f64)>,
    stats: Stats,
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "turns {} played {} recovered {} concealed {} silent {} sent {} lost {} {:?}",
            self.turns,
            self.played,
            self.recovered,
            self.concealed,
            self.silent,
            self.sent,
            self.lost,
            self.stats
        )
    }
}

impl Outcome {
    fn percentile(&self, from: f64, share: f64) -> f64 {
        self.percentile_until(from, f64::INFINITY, share)
    }

    /// Of frames played from `from` to `until`, in s.
    fn percentile_until(&self, from: f64, until: f64, share: f64) -> f64 {
        let mut values: Vec<f64> = self
            .latency
            .iter()
            .filter(|(at, _)| (from..until).contains(at))
            .map(|(_, latency)| *latency)
            .collect();
        assert!(!values.is_empty(), "nothing played after {from} s");
        values.sort_by(f64::total_cmp);
        values[((values.len() - 1) as f64 * share) as usize]
    }
}

const WARMUP: f64 = 2.0;

impl Call {
    /// Runs the call. `network` gives a packet's delay in ms from when it is sent, in s, or
    /// None if it is lost; `sends` whether frame n is sent, false in a pause (DTX).
    fn run(
        &self,
        mut network: impl FnMut(&mut Rng, f64) -> Option<f64>,
        sends: impl Fn(u64) -> bool,
    ) -> Outcome {
        let mut rng = Rng(self.seed);
        let frame = FRAME.as_secs_f64();
        let sender = frame / (1.0 + self.sender_ppm * 1e-6);
        let receiver = frame / (1.0 + self.receiver_ppm * 1e-6);
        let frames = (self.seconds / sender) as u64;
        let mut outcome = Outcome::default();
        let mut arrivals: Vec<(f64, u64)> = Vec::new();
        for n in 0..frames {
            if !sends(n) {
                continue;
            }
            let sent = n as f64 * sender;
            outcome.sent += u64::from(sent >= WARMUP);
            match network(&mut rng, sent) {
                Some(delay) => arrivals.push((sent + delay / 1000.0, n)),
                None => outcome.lost += u64::from(sent >= WARMUP),
            }
        }
        arrivals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        let mut buffer = JitterBuffer::new(Config::default());
        let mut last_played: Option<u64> = None;
        let mut arrival = arrivals.iter().peekable();
        // The device starts a little after the first packet is sent, off the sender's beat.
        let mut turn = 0u64;
        loop {
            let now = 0.007 + turn as f64 * receiver;
            if now > self.seconds {
                break;
            }
            while let Some(&&(time, n)) = arrival.peek() {
                if time > now {
                    break;
                }
                let timestamp = self.timestamp.wrapping_add((n * 960) as u32);
                buffer.push(timestamp, &n.to_le_bytes(), at(time));
                arrival.next();
            }
            let counted = now >= WARMUP;
            outcome.turns += u64::from(counted);
            match buffer.pop(at(now)) {
                Playout::Frame(payload) => {
                    let n = u64::from_le_bytes(payload.try_into().expect("a frame number"));
                    assert!(
                        last_played.is_none_or(|last| n > last),
                        "{n} after {last_played:?}"
                    );
                    last_played = Some(n);
                    if counted {
                        outcome.played += 1;
                        outcome
                            .latency
                            .push((now, (now - n as f64 * sender) * 1000.0));
                    }
                }
                Playout::Recover(_) => outcome.recovered += u64::from(counted),
                Playout::Conceal => outcome.concealed += u64::from(counted),
                Playout::Silence => outcome.silent += u64::from(counted),
            }
            turn += 1;
        }
        outcome.stats = buffer.stats();
        outcome
    }
}

fn always(_: u64) -> bool {
    true
}

#[test]
fn a_steady_network_plays_every_packet() {
    let outcome = Call::default().run(|_, _| Some(30.0), always);
    assert_eq!(outcome.played, outcome.turns, "{outcome:?}");
    assert_eq!(outcome.stats.late, 0);
    let p95 = outcome.percentile(WARMUP, 0.95);
    assert!(p95 <= 30.0 + 30.0 + 20.0, "p95 latency {p95} ms");
}

#[test]
fn uneven_arrivals_are_absorbed() {
    // Up to 60 ms of jitter, which reorders packets.
    let outcome = Call::default().run(|rng, _| Some(30.0 + 60.0 * rng.unit()), always);
    let late = outcome.stats.late as f64 / outcome.sent as f64;
    assert!(late < 0.03, "{:.2}% late: {outcome:?}", late * 100.0);
    let p95 = outcome.percentile(10.0, 0.95);
    assert!(p95 <= 30.0 + 60.0 + 50.0, "p95 latency {p95} ms");
    let missing = (outcome.concealed + outcome.recovered) as f64 / outcome.turns as f64;
    assert!(missing < 0.04, "{:.2}% missing", missing * 100.0);
}

#[test]
fn rare_spikes_do_not_hold_the_delay_up() {
    // 2% of packets come 100 to 300 ms later than the rest.
    let outcome = Call::default().run(
        |rng, _| {
            let spike = if rng.unit() < 0.02 {
                100.0 + 200.0 * rng.unit()
            } else {
                0.0
            };
            Some(30.0 + 10.0 * rng.unit() + spike)
        },
        talking,
    );
    let p95 = outcome.percentile(10.0, 0.95);
    assert!(p95 <= 100.0, "p95 latency {p95} ms: {outcome:?}");
    let late = outcome.stats.late as f64 / outcome.sent as f64;
    assert!(late < 0.03, "{:.2}% late", late * 100.0);
}

#[test]
fn losses_are_offered_for_recovery() {
    let outcome = Call::default().run(|rng, _| (rng.unit() >= 0.03).then_some(30.0), always);
    let lost = outcome.lost as f64;
    // A loss is recovered from the next packet unless that one is lost too.
    assert!(outcome.recovered as f64 >= 0.9 * lost, "{outcome:?}");
    assert!(outcome.played + outcome.recovered + outcome.concealed >= outcome.turns - 1);
    assert_eq!(outcome.stats.late, 0);
}

/// Speech in four-second stretches with a second of pause between, during which an Opus
/// sender in DTX sends a frame every 400 ms.
fn talking(n: u64) -> bool {
    n % 250 < 200 || n.is_multiple_of(20)
}

#[test]
fn a_delay_spike_grows_the_delay_then_it_comes_back_down() {
    let call = Call {
        seconds: 40.0,
        ..Call::default()
    };
    let outcome = call.run(
        |_, sent| {
            Some(if (10.0..12.0).contains(&sent) {
                150.0
            } else {
                30.0
            })
        },
        talking,
    );
    assert!(outcome.stats.grown >= 4, "{outcome:?}");
    // The packets sent as the spike starts come 120 ms after their turn.
    assert!(outcome.stats.late <= 12, "{outcome:?}");
    let before = outcome.percentile_until(WARMUP, 10.0, 0.95);
    let after = outcome.percentile(25.0, 0.95);
    assert!(
        after <= before + 20.0,
        "{after} ms after the spike, {before} ms before"
    );
}

#[test]
fn clock_drift_is_followed() {
    for (sender_ppm, receiver_ppm) in [(500.0, 0.0), (0.0, 500.0)] {
        let call = Call {
            seconds: 600.0,
            sender_ppm,
            receiver_ppm,
            ..Call::default()
        };
        let outcome = call.run(|rng, _| Some(30.0 + 20.0 * rng.unit()), talking);
        // 0.05% of 600 s is 15 frames to take away or add.
        let changes = outcome.stats.shrunk + outcome.stats.grown;
        assert!(
            (15..=60).contains(&changes),
            "{changes} changes: {outcome:?}"
        );
        let early = outcome.percentile(WARMUP, 0.95);
        let late = outcome.percentile(540.0, 0.95);
        assert!(
            late <= early + 30.0,
            "{late} ms at the end, {early} ms at the start"
        );
        let share = outcome.stats.late as f64 / outcome.sent as f64;
        assert!(share < 0.02, "{:.2}% late", share * 100.0);
    }
}

#[test]
fn pauses_are_not_losses() {
    let outcome = Call::default().run(|_, _| Some(30.0), talking);
    assert_eq!(outcome.stats.late, 0, "{outcome:?}");
    assert_eq!(outcome.stats.dropped, 0);
    assert!(outcome.recovered + outcome.concealed > 0, "pauses conceal");
}

#[test]
fn timestamps_wrap() {
    let call = Call {
        timestamp: u32::MAX - 960 * 500,
        ..Call::default()
    };
    let outcome = call.run(|_, _| Some(30.0), always);
    assert_eq!(outcome.played, outcome.turns, "{outcome:?}");
}

#[test]
fn a_source_that_stops_falls_silent_and_resumes() {
    // Nothing from 10 s to 20 s; the sender's clock runs on.
    let outcome = Call {
        seconds: 30.0,
        ..Call::default()
    }
    .run(|_, _| Some(30.0), |n| !(500..1000).contains(&n));
    assert!(outcome.silent >= 440, "{outcome:?}");
    assert_eq!(outcome.stats.late, 0);
    assert_eq!(outcome.stats.restarts, 0);
    assert!(outcome.percentile(21.0, 0.95) <= 90.0);
}

#[test]
fn a_jump_starts_the_buffer_over_once_the_next_packet_confirms_it() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    assert_eq!(buffer.pop(at(10)), Playout::Silence, "still waiting");
    assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
    // Ten seconds ahead in the source's clock.
    buffer.push(480_000, b"b", at(45));
    assert_eq!(
        buffer.stats().restarts,
        0,
        "a lone packet far ahead may be a stray"
    );
    buffer.push(480_960, b"c", at(50));
    assert_eq!(buffer.stats().restarts, 1);
    assert_eq!(buffer.pop(at(60)), Playout::Silence);
    assert_eq!(buffer.pop(at(75)), Playout::Frame(b"b"));
    assert_eq!(buffer.pop(at(95)), Playout::Frame(b"c"));
}

#[test]
fn duplicates_and_late_packets_are_counted() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    buffer.push(0, b"a", at(1));
    buffer.push(1920, b"c", at(2));
    assert_eq!(buffer.pop(at(40)), Playout::Frame(b"a"));
    assert_eq!(buffer.pop(at(60)), Playout::Recover(b"c"));
    assert_eq!(buffer.pop(at(80)), Playout::Frame(b"c"));
    buffer.push(960, b"b", at(81));
    buffer.push(0, b"a", at(82));
    let stats = buffer.stats();
    assert_eq!((stats.duplicates, stats.late), (2, 1), "{stats:?}");
}

#[test]
fn any_input_plays_packets_in_order_and_never_twice() {
    for seed in 0..20 {
        let mut rng = Rng(seed);
        let mut buffer = JitterBuffer::new(Config::default());
        let start = Instant::now();
        let mut now = 0u64;
        // The timestamp played last, and the restarts before it: between restarts, what
        // plays moves forward, so nothing plays twice or out of order.
        let mut last: Option<(u32, u64)> = None;
        let mut played = 0;
        for _ in 0..5_000 {
            now += rng.next() % 30;
            let at = start + Duration::from_millis(now);
            if rng.unit() < 0.5 {
                let timestamp = match rng.next() % 4 {
                    0 => rng.next() as u32,
                    _ => (now as u32 * 48).wrapping_add(rng.next() as u32 % 5_000),
                };
                let length = 4 + (rng.next() % 300) as usize;
                let mut payload = vec![0; length];
                payload[..4].copy_from_slice(&timestamp.to_le_bytes());
                buffer.push(timestamp, &payload, at);
            } else if let Playout::Frame(payload) = buffer.pop(at) {
                let timestamp = u32::from_le_bytes(payload[..4].try_into().expect("a timestamp"));
                let restarts = buffer.stats().restarts;
                if let Some((before, then)) = last
                    && then == restarts
                {
                    let ahead = timestamp.wrapping_sub(before) as i32;
                    assert!(ahead > 0, "seed {seed}: {timestamp} after {before}");
                }
                last = Some((timestamp, restarts));
                played += 1;
            }
        }
        assert!(played > 100, "seed {seed}: {played} played");
    }
}

#[test]
fn a_packet_overtaken_by_the_first_still_plays() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(960, b"b", at(0));
    buffer.push(0, b"a", at(5));
    assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
    assert_eq!(buffer.pop(at(50)), Playout::Frame(b"b"));
    assert_eq!(buffer.stats().late, 0);
}

#[test]
fn copies_of_a_late_packet_count_once() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Steady packets that play 30 ms after they come; the 100th comes three times, 170 ms
    // after its turn.
    for n in 0..200u64 {
        if n != 100 {
            buffer.push((n * 960) as u32, b"x", at(n * 20));
        }
        if n == 110 {
            for copy in 0..3 {
                buffer.push(100 * 960, b"x", at(n * 20 + copy));
            }
        }
        let _ = buffer.pop(at(n * 20 + 10));
    }
    let stats = buffer.stats();
    assert_eq!((stats.late, stats.duplicates), (1, 2), "{stats:?}");
    assert_eq!(stats.grown, 0, "one late packet is not a rise in delay");
    assert_eq!(stats.recovered, 1);
}

#[test]
fn an_old_packet_after_a_pause_does_not_play_again() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
    for turn in 1..50 {
        assert_ne!(buffer.pop(at(30 + 20 * turn)), Playout::Frame(b"a"));
    }
    // A copy of the packet that played, after a second of nothing.
    buffer.push(0, b"a", at(1_021));
    assert_eq!(buffer.pop(at(1_030)), Playout::Silence);
    assert_eq!(buffer.pop(at(1_050)), Playout::Silence);
    assert_eq!(buffer.stats().restarts, 0);
    // The source resumes with its clock where it stopped.
    buffer.push(960, b"b", at(1_055));
    assert_eq!(buffer.stats().restarts, 1);
    // Another copy of the old packet does not move the new start back to it.
    buffer.push(0, b"a", at(1_060));
    assert_eq!(buffer.pop(at(1_070)), Playout::Silence);
    assert_eq!(buffer.pop(at(1_090)), Playout::Frame(b"b"));
}

#[test]
fn packets_seconds_late_do_not_hold_up_the_next() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Slots 20 and 21 go missing; ten seconds later they come, and the stream with them.
    let mut ms = 0;
    for n in 0..23u64 {
        if !(20..22).contains(&n) {
            buffer.push((n * 960) as u32, b"x", at(n * 20));
        }
        ms = n * 20 + 10;
        let _ = buffer.pop(at(ms));
    }
    while ms < 10_000 {
        ms += 20;
        let _ = buffer.pop(at(ms));
    }
    buffer.push(20 * 960, b"x", at(ms + 1));
    buffer.push(21 * 960, b"x", at(ms + 2));
    buffer.push(500 * 960, b"y", at(ms + 3));
    let mut waited = 0;
    loop {
        ms += 20;
        if buffer.pop(at(ms)) == Playout::Frame(b"y") {
            break;
        }
        waited += 1;
        assert!(waited < 10, "{:?}", buffer.stats());
    }
}

#[test]
fn copies_of_an_old_packet_neither_play_nor_restart() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    for n in 0..60u64 {
        buffer.push((n * 960) as u32, &n.to_le_bytes(), at(n * 20));
        let _ = buffer.pop(at(n * 20 + 10));
    }
    let mut ms = 60 * 20;
    while ms < 3_000 {
        ms += 20;
        let _ = buffer.pop(at(ms));
    }
    // Eleven copies of the first packet, after its turn has left the buffer's memory.
    for copy in 0..11 {
        buffer.push(0, &0u64.to_le_bytes(), at(ms + copy));
    }
    // A copy after a real resumption does not move the start back to it either.
    buffer.push(60 * 960, &60u64.to_le_bytes(), at(ms + 20));
    buffer.push(0, &0u64.to_le_bytes(), at(ms + 21));
    assert_eq!(buffer.stats().restarts, 1, "{:?}", buffer.stats());
    for turn in 0..10 {
        if let Playout::Frame(payload) = buffer.pop(at(ms + 30 + 20 * turn)) {
            assert_eq!(payload, 60u64.to_le_bytes());
        }
    }
    assert_eq!(buffer.stats().played, 61);
}

/// A buffer that played frames 0 to 150, then heard nothing for a second; and the time. Its
/// memory of turns still holds frames 148 to 150 played, not those before.
fn played_then_idle(start: Instant) -> (JitterBuffer, u64) {
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut buffer = JitterBuffer::new(Config::default());
    for n in 0..=150u64 {
        buffer.push((n * 960) as u32, &n.to_le_bytes(), at(n * 20));
        let _ = buffer.pop(at(n * 20 + 10));
    }
    let mut ms = 150 * 20 + 10;
    while ms < 4_100 {
        ms += 20;
        let _ = buffer.pop(at(ms));
    }
    assert_eq!(buffer.stats().played, 151);
    (buffer, ms)
}

/// Pushes copies of frames `frames` a frame apart, as a sender would, from `ms`; and the time.
fn copies_at_pace(
    buffer: &mut JitterBuffer,
    start: Instant,
    mut ms: u64,
    frames: impl Iterator<Item = u64>,
) -> u64 {
    for n in frames {
        ms += 20;
        buffer.push(
            (n * 960) as u32,
            &n.to_le_bytes(),
            start + Duration::from_millis(ms),
        );
        assert_eq!(
            buffer.pop(start + Duration::from_millis(ms + 5)),
            Playout::Silence
        );
    }
    ms
}

#[test]
fn a_burst_of_stale_copies_does_not_restart() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let (mut buffer, ms) = played_then_idle(start);
    // Copies of 0 to 60, which the buffer no longer remembers, all at once; then, a pause
    // later, of 0 and 61.
    for n in 0..=60u64 {
        buffer.push((n * 960) as u32, &n.to_le_bytes(), at(ms + 1));
    }
    buffer.push(0, &0u64.to_le_bytes(), at(ms + 201));
    buffer.push(61 * 960, &61u64.to_le_bytes(), at(ms + 221));
    // A copy that would go on with the burst, but a second later.
    buffer.push(62 * 960, &62u64.to_le_bytes(), at(ms + 1_221));
    for turn in 1..20 {
        assert_eq!(buffer.pop(at(ms + 20 * turn)), Playout::Silence);
    }
    assert_eq!(buffer.stats().restarts, 0);
}

#[test]
fn a_remembered_frame_does_not_restart_after_stale_copies() {
    let start = Instant::now();
    let (mut buffer, ms) = played_then_idle(start);
    // A second of copies at a sender's pace, then one of a frame the buffer played.
    let ms = copies_at_pace(&mut buffer, start, ms, (98..148).chain([148]));
    assert_eq!(
        buffer.pop(start + Duration::from_millis(ms + 20)),
        Playout::Silence
    );
    assert_eq!(buffer.stats().restarts, 0);
    assert_eq!(buffer.stats().played, 151);
}

#[test]
fn copies_within_one_frame_do_not_make_a_run() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let (mut buffer, mut ms) = played_then_idle(start);
    // Fifty timestamps that all round to frame 10, at a sender's pace, then frame 11.
    for unit in 0..50u64 {
        ms += 20;
        buffer.push((10 * 960 + unit) as u32, b"x", at(ms));
    }
    buffer.push(11 * 960, b"x", at(ms + 20));
    assert_eq!(buffer.stats().restarts, 0);
}

#[test]
fn an_old_copy_that_does_not_go_on_with_a_run_does_not_restart() {
    let start = Instant::now();
    let (mut buffer, ms) = played_then_idle(start);
    copies_at_pace(&mut buffer, start, ms, (98..148).chain([10]));
    assert_eq!(buffer.stats().restarts, 0);
}

#[test]
fn the_first_packet_plays_before_the_ring_fills() {
    // Asked to wait as long as the buffer holds, it waits a little less, and plays the first.
    let mut buffer = JitterBuffer::new(Config {
        initial_delay: Duration::from_secs(1),
        ..Config::default()
    });
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut played = Vec::new();
    for n in 0..200u64 {
        buffer.push((n * 960) as u32, &n.to_le_bytes(), at(n * 20));
        if let Playout::Frame(payload) = buffer.pop(at(n * 20)) {
            played.push(u64::from_le_bytes(
                payload.try_into().expect("a frame number"),
            ));
        }
    }
    assert_eq!(played.first(), Some(&0), "{:?}", buffer.stats());
    assert!(played.len() >= 140, "{} played", played.len());
    assert_eq!(buffer.stats().restarts, 0);
}

#[test]
fn a_reset_forgets_the_losses() {
    let config = Config {
        initial_delay: Duration::ZERO,
        ..Config::default()
    };
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Packets that come 5 ms before their turn: enough without losses, not after one.
    let feed = |buffer: &mut JitterBuffer, from: u64| -> Vec<bool> {
        (0..40u64)
            .map(|n| {
                buffer.push((n * 960) as u32, b"x", at(from + n * 20));
                matches!(buffer.pop(at(from + n * 20 + 5)), Playout::Frame(_))
            })
            .collect()
    };
    let mut used = JitterBuffer::new(config);
    used.push(0, b"a", at(0));
    let _ = used.pop(at(5));
    let _ = used.pop(at(25));
    used.push(1920, b"c", at(40));
    let _ = used.pop(at(45));
    used.reset();
    let mut fresh = JitterBuffer::new(config);
    assert_eq!(feed(&mut used, 1_000), feed(&mut fresh, 1_000));
}

#[test]
fn a_source_that_went_back_in_time_is_followed() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Two packets ten seconds ahead, in sequence; then the source goes on from where it was.
    let mut played = 0;
    for n in 0..400u64 {
        let ahead = if (50..52).contains(&n) { 480_000 } else { 0 };
        buffer.push((n * 960 + ahead) as u32, b"x", at(n * 20));
        let frame = matches!(buffer.pop(at(n * 20 + 10)), Playout::Frame(_));
        played += u32::from(frame && n >= 300);
    }
    assert_eq!(buffer.stats().restarts, 2, "{:?}", buffer.stats());
    assert!(played >= 95, "{played} played: {:?}", buffer.stats());
}

#[test]
fn a_jump_is_followed_when_its_packets_come_out_of_order() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
    // After the jump, every pair comes swapped, a millisecond apart: 501, 500, 503, 502...
    let mut played = Vec::new();
    for pair in 0..50u64 {
        for (n, ms) in [
            (501 + 2 * pair, 40 + pair * 40),
            (500 + 2 * pair, 41 + pair * 40),
        ] {
            buffer.push((n * 960) as u32, &n.to_le_bytes(), at(ms));
        }
        for turn in 0..2 {
            if let Playout::Frame(payload) = buffer.pop(at(50 + pair * 40 + turn * 20)) {
                played.push(u64::from_le_bytes(
                    payload.try_into().expect("a frame number"),
                ));
            }
        }
    }
    assert_eq!(buffer.stats().restarts, 1);
    assert_eq!(
        played.first(),
        Some(&500),
        "the first of the new stream plays"
    );
    assert!(played.len() >= 90, "{} played", played.len());
    assert!(
        played.windows(2).all(|pair| pair[0] < pair[1]),
        "{played:?}"
    );
}

#[test]
fn a_jump_into_a_pause_in_sending_is_followed_without_waiting_out_the_pause() {
    for max_delay in [Duration::from_secs(1), Duration::from_secs(10)] {
        let mut buffer = JitterBuffer::new(Config {
            max_delay,
            ..Config::default()
        });
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        buffer.push(0, b"a", at(0));
        assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
        // Twenty seconds ahead, in DTX: a packet every 400 ms; then speech.
        let mut first = None;
        for k in 0..10u64 {
            let n = 1_000 + 20 * k;
            buffer.push((n * 960) as u32, &n.to_le_bytes(), at(40 + 400 * k));
            for turn in 0..20 {
                let now = 50 + 400 * k + 20 * turn;
                if let Playout::Frame(payload) = buffer.pop(at(now)) {
                    let n = u64::from_le_bytes(payload.try_into().expect("a frame number"));
                    first.get_or_insert((n, now));
                }
            }
        }
        assert_eq!(buffer.stats().restarts, 1, "{max_delay:?}");
        // The packet that confirmed the jump plays soon after it came, not a pause later.
        let (n, played_at) = first.expect("a frame played");
        let came = 40 + 400 * (n - 1_000) / 20;
        assert!(
            played_at - came <= 100,
            "{max_delay:?}: frame {n} came at {came} ms, played at {played_at} ms"
        );
    }
}

#[test]
fn a_jump_too_wide_for_a_small_buffer_goes_on_from_the_newer_packet() {
    let mut buffer = JitterBuffer::new(Config {
        max_delay: Duration::from_millis(40),
        initial_delay: Duration::ZERO,
        ..Config::default()
    });
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    // Two packets far ahead, four frames apart in a buffer of four, then the rest in pairs
    // that come swapped.
    let arrivals = [
        (100, 21),
        (104, 80),
        (103, 81),
        (107, 140),
        (106, 141),
        (110, 200),
    ];
    let mut played = 0;
    let mut next = arrivals.iter().peekable();
    for turn in 0..12u64 {
        let now = 5 + 20 * turn;
        while let Some(&&(n, ms)) = next.peek()
            && ms <= now
        {
            buffer.push((n * 960) as u32, b"x", at(ms));
            next.next();
        }
        played += u32::from(matches!(buffer.pop(at(now)), Playout::Frame(_)));
    }
    assert!(played >= 4, "{played} played: {:?}", buffer.stats());
}

#[test]
fn reordering_before_the_first_frame_does_not_take_the_stream_for_a_jump() {
    let mut buffer = JitterBuffer::new(Config {
        initial_delay: Duration::from_secs(1),
        ..Config::default()
    });
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Frame 3 first, then 0 to 2 that it overtook, then the rest a frame apart.
    buffer.push(3 * 960, b"x", at(0));
    for n in 0..3u64 {
        buffer.push((n * 960) as u32, b"x", at(5 + n));
    }
    let mut first = None;
    for n in 4..150u64 {
        buffer.push((n * 960) as u32, b"x", at((n - 3) * 20));
        if matches!(buffer.pop(at((n - 3) * 20)), Playout::Frame(_)) {
            first.get_or_insert(n);
        }
    }
    assert_eq!(buffer.stats().restarts, 0);
    let first = first.expect("frames played");
    assert!(first <= 55, "the first frame played at frame {first}");
}

#[test]
fn a_packet_held_as_too_far_ahead_fills_its_gap() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    buffer.push(0, b"a", at(0));
    assert_eq!(buffer.pop(at(30)), Playout::Frame(b"a"));
    // Frame 51 comes a step too early to hold; by the time 52 comes, the window has moved.
    buffer.push(51 * 960, b"h", at(31));
    let _ = buffer.pop(at(50));
    let _ = buffer.pop(at(70));
    buffer.push(52 * 960, b"n", at(75));
    assert_eq!(buffer.stats().restarts, 0);
    // Frames 1 to 50 never came; 51 plays in its turn, then 52.
    let mut frames = Vec::new();
    for turn in 0..60u64 {
        if let Playout::Frame(payload) = buffer.pop(at(90 + 20 * turn)) {
            frames.push(payload.to_vec());
        }
    }
    assert_eq!(frames, [b"h".to_vec(), b"n".to_vec()]);
}

#[test]
fn a_source_that_went_back_in_time_is_followed_when_packets_come_in_bursts() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let (mut buffer, _) = played_then_idle(start);
    // The sender starts its clock over from frame 0; its packets come twelve at a time, 240 ms
    // apart.
    let mut played = 0;
    // Twelve batches stay below frame 150, where the sender would be newer than before.
    for batch in 0..12u64 {
        let ms = 3_020 + 240 * batch;
        for n in 12 * batch..12 * (batch + 1) {
            buffer.push((n * 960) as u32, b"x", at(ms));
        }
        for turn in 0..12 {
            played += u32::from(matches!(buffer.pop(at(ms + 20 * turn)), Playout::Frame(_)));
        }
    }
    assert_eq!(buffer.stats().restarts, 1, "{:?}", buffer.stats());
    assert!(played >= 50, "{played} played");
}

#[test]
fn a_reset_leaves_nothing_buffered() {
    let mut buffer = JitterBuffer::new(Config::default());
    buffer.push(0, b"a", Instant::now());
    assert_eq!(buffer.buffered(), FRAME);
    buffer.reset();
    assert_eq!(buffer.buffered(), Duration::ZERO);
}

#[test]
fn a_small_buffer_still_sees_burst_losses() {
    let mut buffer = JitterBuffer::new(Config {
        max_delay: Duration::from_millis(40),
        initial_delay: Duration::ZERO,
        ..Config::default()
    });
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // Pairs lost at 10 and 11, and 30 and 31: after the first, the buffer keeps a frame more,
    // and the second pair's last frame is offered for recovery.
    let lost = |n: u64| matches!(n, 10 | 11 | 30 | 31);
    let mut recovered = Vec::new();
    for n in 0..60u64 {
        if !lost(n) {
            buffer.push((n * 960) as u32, b"x", at(n * 20));
        }
        if let Playout::Recover(_) = buffer.pop(at(n * 20 + 5)) {
            recovered.push(n);
        }
    }
    assert!(!recovered.is_empty(), "{:?}", buffer.stats());
}

#[test]
fn a_stray_timestamp_does_not_stop_the_stream() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    // One packet ten seconds ahead; the others go on as before.
    let mut played = 0;
    for n in 0..300u64 {
        let ahead = if n == 50 { 480_000 } else { 0 };
        buffer.push((n * 960 + ahead) as u32, b"x", at(n * 20));
        let frame = matches!(buffer.pop(at(n * 20 + 10)), Playout::Frame(_));
        played += u32::from(frame && n >= 150);
    }
    assert!(played >= 145, "{played} played: {:?}", buffer.stats());
    assert_eq!(buffer.stats().restarts, 0);
}

#[test]
fn the_last_frame_of_a_burst_loss_is_offered_for_recovery() {
    // Two packets in a row lost every second: the next packet can rebuild the second.
    let outcome = Call::default().run(
        |_, sent| {
            let n = (sent / FRAME.as_secs_f64()).round() as u64;
            (!matches!(n % 50, 10 | 11)).then_some(30.0)
        },
        always,
    );
    let bursts = outcome.lost / 2;
    assert!(outcome.recovered + 2 >= bursts, "{outcome:?}");
}

#[test]
fn a_loss_amid_speech_is_recovered_not_skipped() {
    // Margins of 50 ms, enough to shrink the delay where no packet came.
    let mut buffer = JitterBuffer::new(Config {
        initial_delay: Duration::from_millis(50),
        ..Config::default()
    });
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    for n in 0..200u64 {
        if n != 100 {
            buffer.push((n * 960) as u32, b"x", at(n * 20));
        }
        let _ = buffer.pop(at(n * 20 + 10));
    }
    let stats = buffer.stats();
    assert_eq!((stats.recovered, stats.shrunk), (1, 0), "{stats:?}");
}

/// The network keeps what it could not deliver for a while, and then delivers it all at once.
/// Nobody wants to hear the last second of it then, and be a second behind for long.
#[test]
fn what_waited_in_an_outage_does_not_delay_what_comes_after_it() {
    for (seed, outage) in [(1, 1.3), (2, 2.0), (3, 5.0), (4, 20.0)] {
        // How long the line needs for each of them, in ms.
        for each in [0.0, 0.2, 1.0] {
            for sends in [always, talking] {
                let call = Call {
                    seed,
                    ..Call::default()
                };
                let back = 15.0 + outage;
                let network = |rng: &mut Rng, sent: f64| {
                    let usual = 20.0 + 5.0 * rng.unit();
                    let waits = (back - sent) * 1000.0 + (sent - 15.0) * 50.0 * each;
                    Some(if (15.0..back).contains(&sent) {
                        waits + usual
                    } else {
                        usual
                    })
                };
                let outcome = call.run(network, sends);
                let soon = outcome.percentile_until(back + 1.0, back + 4.0, 0.95);
                assert!(
                    soon < 150.0,
                    "{outage} s, {each} ms: {soon} ms, {outcome:?}"
                );
            }
        }
    }
}

/// One that comes out of order does not bring back what was passed over.
#[test]
fn a_burst_out_of_order_does_not_go_back_to_its_start() {
    let mut buffer = JitterBuffer::new(Config::default());
    let start = Instant::now();
    for n in (0..=17u32).filter(|n| *n != 1).chain([1]) {
        buffer.push(n * 960, &n.to_le_bytes(), start);
    }
    let first = buffer.pop(start + Duration::from_millis(30));
    assert_eq!(first, Playout::Frame(&16u32.to_le_bytes()));
    assert_eq!(buffer.stats().late, 1);
}

/// It may come again, so the delay covers it for a while, and then comes down soon.
#[test]
fn a_single_stall_does_not_delay_the_rest_of_the_call() {
    for stall in [0.3, 0.6, 0.9] {
        for sends in [always, talking] {
            let back = 15.0 + stall;
            let network = |rng: &mut Rng, sent: f64| {
                let usual = 20.0 + 5.0 * rng.unit();
                let waits = if (15.0..back).contains(&sent) {
                    (back - sent) * 1000.0
                } else {
                    0.0
                };
                Some(waits + usual)
            };
            let outcome = Call::default().run(network, sends);
            let later = outcome.percentile_until(back + 10.0, back + 15.0, 0.95);
            assert!(later < 130.0, "{stall} s: {later} ms, {outcome:?}");
        }
    }
}
