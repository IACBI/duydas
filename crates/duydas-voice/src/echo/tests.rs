use super::*;
use crate::testing::{Noise, Rng, SECOND, db, noise, power, speech};
use std::time::Instant;

/// A room's impulse response from the speakers to the microphone: `delay` samples of
/// nothing, a direct path, and reverberation that decays by 60 dB in `rt60` seconds, with
/// as much power as the direct path. The echo comes back `gain` dB under what was played.
fn room(delay: usize, rt60: f32, gain: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let length = (rt60 * SECOND as f32) as usize;
    let mut h = vec![0.0f32; delay + length];
    h[delay] = 1.0;
    let mut tail = 0.0;
    for i in SECOND / 1000..length {
        let decay = (-6.9 * i as f32 / (rt60 * SECOND as f32)).exp();
        let x = (rng.unit() as f32 - 0.5) * decay;
        h[delay + i] = x;
        tail += x * x;
    }
    let scale = 1.0 / tail.sqrt();
    for x in &mut h[delay + 1..] {
        *x *= scale;
    }
    let level = 10f32.powf(gain / 20.0) / 2f32.sqrt();
    for x in &mut h {
        *x *= level;
    }
    h
}

/// `x` through `h`, as long as `x`, by overlap-add with the crate's own transform.
fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let n = (2 * h.len()).next_power_of_two();
    let block = n - h.len() + 1;
    let mut fft = crate::fft::RealFft::new(n);
    let mut frame = vec![0.0; n];
    let mut response = vec![crate::fft::Complex::ZERO; fft.bins()];
    frame[..h.len()].copy_from_slice(h);
    fft.forward(&frame, &mut response);
    let mut spectrum = vec![crate::fft::Complex::ZERO; fft.bins()];
    let mut out = vec![0.0; x.len() + n];
    for start in (0..x.len()).step_by(block) {
        frame.fill(0.0);
        let end = (start + block).min(x.len());
        frame[..end - start].copy_from_slice(&x[start..end]);
        fft.forward(&frame, &mut spectrum);
        for (s, r) in spectrum.iter_mut().zip(&response) {
            *s = *s * *r;
        }
        fft.inverse(&spectrum, &mut frame);
        for (o, y) in out[start..].iter_mut().zip(&frame) {
            *o += y;
        }
    }
    out.truncate(x.len());
    out
}

/// A call: what is played, the echo of it, and what else the microphone hears.
struct Call {
    far: Vec<f32>,
    echo: Vec<f32>,
    /// Near-end speech and noise.
    near: Vec<f32>,
}

impl Call {
    fn new(far: Vec<f32>, h: &[f32], near: Vec<f32>) -> Self {
        let echo = convolve(&far, h);
        Call { far, echo, near }
    }

    fn mic(&self) -> Vec<f32> {
        self.echo
            .iter()
            .zip(&self.near)
            .map(|(e, n)| e + n)
            .collect()
    }

    /// The canceller's output, played and captured 10 ms at a time in turn.
    fn run(&self, canceller: &mut EchoCanceller) -> Vec<f32> {
        self.run_ahead(canceller, |_| 1)
    }

    /// The canceller's output, with `ahead(hop)` hops played before captured hop `hop` is
    /// taken: the most that will have been played by then, at least one more than before.
    fn run_ahead(&self, canceller: &mut EchoCanceller, ahead: impl Fn(usize) -> usize) -> Vec<f32> {
        let mut out = self.mic();
        let hops = out.len() / HOP;
        let mut played = 0;
        for hop in 0..hops {
            let until = (hop + ahead(hop)).clamp(played, hops);
            canceller.render(&self.far[played * HOP..until * HOP]);
            played = until;
            canceller.process(&mut out[hop * HOP..(hop + 1) * HOP]);
        }
        out
    }

    /// How far the echo was taken down from `from` to `to`, in dB: its power against that of
    /// what is left of it.
    fn erle(&self, out: &[f32], from: usize, to: usize) -> f32 {
        let left: Vec<f32> = out[from..to]
            .iter()
            .zip(&self.near[from..to])
            .map(|(o, n)| o - n)
            .collect();
        db(power(&self.echo[from..to]) / power(&left))
    }
}

const SEEDS: [u64; 3] = [0, 100, 200];

/// Far-end speech in a room with a reverberation time of 200 ms, its echo 6 dB down, and a
/// quiet microphone.
fn quiet_call(seconds: f32, delay: usize, seed: u64) -> Call {
    Call::new(
        speech(seconds, seed + 3).samples,
        &room(delay, 0.2, -6.0, seed + 5),
        noise(Noise::Pink, seconds, -60.0, seed + 8),
    )
}

/// The same, with near-end speech as loud as the far end's from `from` seconds on.
fn talking_call(seconds: f32, seed: u64, from: f32, gain: f32) -> Call {
    let mut call = quiet_call(seconds, 0, seed);
    let talk = speech(seconds, seed + 11).samples;
    let gain = 10f32.powf(gain / 20.0);
    for (n, t) in call
        .near
        .iter_mut()
        .zip(&talk)
        .skip((from * SECOND as f32) as usize)
    {
        *n += gain * t;
    }
    call
}

fn seconds(s: f32) -> usize {
    (s * SECOND as f32) as usize
}

/// The lag of the delay found, in hops from the newest hop played.
fn lag(canceller: &EchoCanceller) -> Option<i64> {
    Some(canceller.delay? - canceller.anchor?)
}

/// The loudest a hop of the output is against the same hop of the input, in dB, over hops of
/// the input above −50 dBFS.
fn loudest(input: &[f32], output: &[f32]) -> f32 {
    input
        .chunks(HOP)
        .zip(output.chunks(HOP))
        .filter(|(i, _)| power(i) > 1e-5)
        .map(|(i, o)| db(power(o) / power(i)))
        .fold(f32::MIN, f32::max)
}

#[test]
fn the_delay_is_found() {
    for (i, ms) in [0usize, 37, 150, 260, 490].into_iter().enumerate() {
        let delay = ms * SECOND / 1000;
        let call = quiet_call(4.0, delay, i as u64);
        let mut canceller = EchoCanceller::new();
        let mut out = call.mic();
        let mut found = None;
        for (hop, (far, mic)) in call.far.chunks(HOP).zip(out.chunks_mut(HOP)).enumerate() {
            canceller.render(far);
            canceller.process(mic);
            if found.is_none() && canceller.delay.is_some() {
                found = Some(hop);
            }
        }
        let lag = lag(&canceller).expect("no delay found");
        // Speech starts at 0.3 s.
        let found = found.expect("no delay found") * HOP;
        assert!(found < seconds(1.2), "{ms} ms: found at {found}");
        // An echo that starts a little before the lag found is taken out too.
        let erle = call.erle(&out, seconds(2.5), seconds(4.0));
        assert!(erle > 6.5, "{ms} ms: {erle:.1} dB");
        assert!(
            (lag * HOP as i64 - delay as i64).abs() <= HOP as i64,
            "{ms} ms: lag {lag}"
        );
    }
}

#[test]
fn echo_alone_is_taken_out() {
    for seed in SEEDS {
        let call = quiet_call(10.0, 0, seed);
        let out = call.run(&mut EchoCanceller::new());
        let (early, later) = (
            call.erle(&out, seconds(1.0), seconds(3.0)),
            call.erle(&out, seconds(3.0), seconds(10.0)),
        );
        assert!(early > 5.0, "seed {seed}: {early:.1} dB from 1 s to 3 s");
        assert!(later > 18.0, "seed {seed}: {later:.1} dB from 3 s to 10 s");
    }
    // A longer room: the filter covers 120 ms of it, which leaves its tail.
    let call = Call::new(
        speech(10.0, 3).samples,
        &room(0, 0.4, -6.0, 5),
        noise(Noise::Pink, 10.0, -60.0, 8),
    );
    let out = call.run(&mut EchoCanceller::new());
    let long = call.erle(&out, seconds(3.0), seconds(10.0));
    assert!(long > 14.0, "long room: {long:.1} dB");
}

#[test]
fn the_other_side_speaking_does_not_undo_it() {
    for seed in SEEDS {
        for gain in [0.0, 6.0] {
            let call = talking_call(12.0, seed, 4.0, gain);
            let out = call.run(&mut EchoCanceller::new());
            let (before, during) = (
                call.erle(&out, seconds(3.0), seconds(4.0)),
                call.erle(&out, seconds(4.0), seconds(12.0)),
            );
            // Near-end speech as loud as the far end's, or 6 dB louder, stands 6 or 12 dB
            // over the echo.
            let least = if gain == 0.0 { 13.0 } else { 9.0 };
            assert!(before > 12.0, "seed {seed}: {before:.1} dB before");
            assert!(
                during > least,
                "seed {seed}, {gain} dB: {during:.1} dB during"
            );
        }
    }
}

#[test]
fn both_sides_speaking_from_the_start() {
    for seed in SEEDS {
        let call = talking_call(12.0, seed, 0.0, 0.0);
        let out = call.run(&mut EchoCanceller::new());
        let later = call.erle(&out, seconds(4.0), seconds(12.0));
        assert!(later > 6.0, "seed {seed}: {later:.1} dB");
    }
}

#[test]
fn a_new_room_is_learned() {
    for seed in SEEDS {
        let mut call = quiet_call(12.0, 0, seed);
        let other = convolve(&call.far, &room(0, 0.2, -6.0, seed + 6));
        call.echo[seconds(6.0)..].copy_from_slice(&other[seconds(6.0)..]);
        let out = call.run(&mut EchoCanceller::new());
        let mic = call.mic();
        let later = call.erle(&out, seconds(8.0), seconds(12.0));
        let worst = loudest(&mic[seconds(6.0)..], &out[seconds(6.0)..]);
        assert!(later > 10.0, "seed {seed}: {later:.1} dB from 8 s");
        assert!(worst < 5.0, "seed {seed}: a hop {worst:.1} dB louder");
    }
}

#[test]
fn uneven_calls_line_up() {
    for seed in SEEDS {
        let call = quiet_call(10.0, 0, seed);
        let even = call.run(&mut EchoCanceller::new());
        // Played hops come in bursts, one to four hops ahead of the capture.
        let jitter: Vec<usize> = {
            let mut rng = Rng(seed + 40);
            (0..call.far.len() / HOP)
                .map(|_| 1 + (rng.next() % 4) as usize)
                .collect()
        };
        let uneven = call.run_ahead(&mut EchoCanceller::new(), |hop| jitter[hop]);
        let (even, uneven) = (
            call.erle(&even, seconds(3.0), seconds(10.0)),
            call.erle(&uneven, seconds(3.0), seconds(10.0)),
        );
        assert!(
            (even - uneven).abs() < 1.0,
            "seed {seed}: {even:.1} and {uneven:.1} dB"
        );
    }
}

#[test]
fn an_echo_that_moves_is_followed() {
    // At 5 s the system's output latency grows by 50 ms, which nothing told the canceller:
    // from then on the echo comes 50 ms later than before.
    for seed in SEEDS {
        let mut call = quiet_call(10.0, 0, seed);
        let h = room(0, 0.2, -6.0, seed + 5);
        let mut played = call.far.clone();
        played.splice(seconds(5.0)..seconds(5.0), vec![0.0; seconds(0.05)]);
        played.truncate(call.far.len());
        call.echo = convolve(&played, &h);
        let mut canceller = EchoCanceller::new();
        let out = call.run(&mut canceller);
        let later = call.erle(&out, seconds(7.0), seconds(10.0));
        assert_eq!(lag(&canceller), Some(5), "seed {seed}");
        assert!(later > 7.0, "seed {seed}: {later:.1} dB from 7 s");
    }
}

/// A call in which the canceller is given `play(hop)` hops played before captured hop `hop`,
/// and skips the captured hops `lost`.
fn run_with(
    call: &Call,
    canceller: &mut EchoCanceller,
    play: impl Fn(usize) -> usize,
    lost: std::ops::Range<usize>,
) -> Vec<f32> {
    let mut out = call.mic();
    let mut played = 0;
    for hop in 0..out.len() / HOP {
        while played < play(hop).min(call.far.len() / HOP) {
            canceller.render(&call.far[played * HOP..(played + 1) * HOP]);
            played += 1;
        }
        if !lost.contains(&hop) {
            canceller.process(&mut out[hop * HOP..(hop + 1) * HOP]);
        }
    }
    out
}

#[test]
fn speakers_that_run_dry_are_followed() {
    // At 5 s the speakers run dry for 50 ms: what is played after comes 50 ms later than
    // before, and so does its echo.
    for seed in SEEDS {
        let mut call = quiet_call(10.0, 0, seed);
        let mut played = call.far.clone();
        played.splice(seconds(5.0)..seconds(5.0), vec![0.0; seconds(0.05)]);
        played.truncate(call.far.len());
        call.echo = convolve(&played, &room(0, 0.2, -6.0, seed + 5));
        let mut canceller = EchoCanceller::new();
        let out = run_with(
            &call,
            &mut canceller,
            |hop| match hop {
                ..500 => hop + 1,
                500..505 => 500,
                _ => hop - 4,
            },
            0..0,
        );
        let (soon, later) = (
            call.erle(&out, seconds(5.1), seconds(6.0)),
            call.erle(&out, seconds(7.0), seconds(10.0)),
        );
        // What was learned still holds, 50 ms later: the echo hardly comes through.
        assert_eq!(lag(&canceller), Some(0), "seed {seed}");
        assert!(soon > 18.0, "seed {seed}: {soon:.1} dB from 5.1 s to 6 s");
        assert!(later > 26.0, "seed {seed}: {later:.1} dB from 7 s");
    }
}

#[test]
fn captured_audio_lost_and_told_of_keeps_its_place() {
    // At 5 s, 10 or 300 ms of captured audio is lost, and the capture code passes zeros for
    // it.
    for seed in SEEDS {
        let call = quiet_call(12.0, 0, seed);
        for lost in [1, 30] {
            let mut canceller = EchoCanceller::new();
            let mut out = call.mic();
            for (hop, (far, mic)) in call.far.chunks(HOP).zip(out.chunks_mut(HOP)).enumerate() {
                canceller.render(far);
                if (500..500 + lost).contains(&hop) {
                    mic.fill(0.0);
                }
                canceller.process(mic);
            }
            let (soon, later) = (
                call.erle(&out, seconds(5.4), seconds(7.0)),
                call.erle(&out, seconds(7.0), seconds(12.0)),
            );
            assert_eq!(lag(&canceller), Some(0), "seed {seed}, {lost} hops");
            assert!(soon > 20.0, "seed {seed}, {lost} hops: {soon:.1} dB to 7 s");
            assert!(
                later > 28.0,
                "seed {seed}, {lost} hops: {later:.1} dB from 7 s"
            );
        }
    }
}

#[test]
fn captured_audio_lost_unseen_is_found_again() {
    // At 5 s, 10 to 300 ms of captured audio never reaches the canceller. With no delay to
    // spare, the echo then comes before lag 0 until the anchor moves down, and the delay is
    // found again below.
    for seed in SEEDS {
        let call = quiet_call(20.0, 0, seed);
        for lost in [1, 5, 30] {
            let mut canceller = EchoCanceller::new();
            let out = run_with(&call, &mut canceller, |hop| hop + 1, 500..500 + lost);
            let later = call.erle(&out, seconds(12.0), seconds(20.0));
            assert_eq!(lag(&canceller), Some(0), "seed {seed}, {lost} hops");
            assert!(
                later > 26.0,
                "seed {seed}, {lost} hops: {later:.1} dB from 12 s"
            );
        }
    }
}

#[test]
fn playing_that_stays_ahead_changes_nothing() {
    // From 5 s, played hops come three further ahead of their echo than before, for good,
    // as when the playback buffer grows; the echo does not move. The anchor moves down,
    // as it would for captured audio lost unseen, but the delay is found where it was.
    for seed in SEEDS {
        let call = quiet_call(14.0, seconds(0.1), seed);
        let even = call.run(&mut EchoCanceller::new());
        let mut canceller = EchoCanceller::new();
        let ahead = run_with(
            &call,
            &mut canceller,
            |hop| match hop {
                ..500 => hop + 1,
                _ => hop + 4,
            },
            0..0,
        );
        let (even, ahead) = (
            call.erle(&even, seconds(5.0), seconds(14.0)),
            call.erle(&ahead, seconds(5.0), seconds(14.0)),
        );
        assert_eq!(canceller.delay, Some(10), "seed {seed}");
        assert!(
            (even - ahead).abs() < 1.0,
            "seed {seed}: {even:.1} and {ahead:.1} dB"
        );
    }
}

#[test]
fn two_reflections_as_strong_keep_one_delay() {
    // Two paths as strong, 30 ms apart, are about as coherent: the delay must not go back
    // and forth between them, moving the other out of the filters each time.
    for seed in SEEDS {
        let mut room = vec![0.0; seconds(0.25)];
        room[seconds(0.1)] = 0.4;
        room[seconds(0.13)] = 0.4;
        let call = Call::new(
            speech(20.0, seed + 3).samples,
            &room,
            noise(Noise::Pink, 20.0, -60.0, seed + 8),
        );
        let mut canceller = EchoCanceller::new();
        let mut out = call.mic();
        let (mut changes, mut last) = (0, None);
        for (far, mic) in call.far.chunks(HOP).zip(out.chunks_mut(HOP)) {
            canceller.render(far);
            canceller.process(mic);
            if canceller.delay != last {
                changes += 1;
                last = canceller.delay;
            }
        }
        let erle = call.erle(&out, seconds(5.0), seconds(20.0));
        assert!(changes <= 5, "seed {seed}: {changes} changes");
        assert!(erle > 20.0, "seed {seed}: {erle:.1} dB");
    }
}

#[test]
fn playing_in_batches_changes_nothing() {
    // From 3 s, played hops come 30 or 50 at a time, ahead of their echo, which comes
    // straight away or 250 ms later.
    for seed in SEEDS {
        for delay in [0.0, 0.25] {
            let call = quiet_call(12.0, seconds(delay), seed);
            let even = call.run(&mut EchoCanceller::new());
            let even = call.erle(&even, seconds(6.0), seconds(12.0));
            for batch in [30, 50] {
                let out = run_with(
                    &call,
                    &mut EchoCanceller::new(),
                    |hop| match hop {
                        ..300 => hop + 1,
                        _ => (hop / batch + 1) * batch,
                    },
                    0..0,
                );
                let batched = call.erle(&out, seconds(6.0), seconds(12.0));
                assert!(
                    (even - batched).abs() < 0.5,
                    "seed {seed}, {delay} s, {batch}: {even:.1} and {batched:.1} dB"
                );
            }
        }
    }
}

#[test]
fn captured_hops_in_a_burst_change_nothing() {
    // At 5 s, captured hops come up to 2 hops before the played ones, for 50 ms; the echo
    // is 100 ms late, so nothing it is of comes too late.
    for seed in SEEDS {
        let call = quiet_call(10.0, seconds(0.1), seed);
        let even = call.run(&mut EchoCanceller::new());
        let mut canceller = EchoCanceller::new();
        let burst = run_with(
            &call,
            &mut canceller,
            |hop| match hop {
                500..505 => hop - 2,
                _ => hop + 1,
            },
            0..0,
        );
        let (even, burst) = (
            call.erle(&even, seconds(5.0), seconds(10.0)),
            call.erle(&burst, seconds(5.0), seconds(10.0)),
        );
        assert_eq!(lag(&canceller), Some(10), "seed {seed}");
        assert!(
            (even - burst).abs() < 0.5,
            "seed {seed}: {even:.1} and {burst:.1} dB"
        );
    }
}

#[test]
fn the_delay_is_found_from_what_the_microphone_heard() {
    // A direct path at 37 ms and a reflection at 145 ms: the delay found has to leave both
    // in the filter. Found from what comes out, with the direct path already taken out of
    // half of each window, it came out a hop short, and the reflection past the filter.
    for seed in SEEDS {
        let mut room = vec![0.0; seconds(0.2)];
        room[seconds(0.037)] = 0.5;
        room[seconds(0.145)] = 0.3;
        let call = Call::new(
            speech(8.0, seed + 3).samples,
            &room,
            noise(Noise::Pink, 8.0, -60.0, seed + 8),
        );
        let mut canceller = EchoCanceller::new();
        let out = call.run(&mut canceller);
        let erle = call.erle(&out, seconds(3.0), seconds(8.0));
        assert_eq!(lag(&canceller), Some(4), "seed {seed}");
        assert!(erle > 10.0, "seed {seed}: {erle:.1} dB");
    }
}

#[test]
fn a_new_room_after_both_sides_spoke_is_learned() {
    // The background filter drifts while both speak; it has to be set back to the
    // foreground, not left to drift, to learn the new room quickly.
    for seed in SEEDS {
        let mut call = talking_call(14.0, seed, 3.0, 0.0);
        call.near[seconds(7.0)..].copy_from_slice(&noise(Noise::Pink, 7.0, -60.0, seed + 31));
        let other = convolve(&call.far, &room(0, 0.2, -6.0, seed + 33));
        call.echo[seconds(8.0)..].copy_from_slice(&other[seconds(8.0)..]);
        let out = call.run(&mut EchoCanceller::new());
        let later = call.erle(&out, seconds(11.0), seconds(14.0));
        assert!(later > 15.0, "seed {seed}: {later:.1} dB from 11 s");
    }
}

#[test]
fn a_long_call_keeps_getting_better() {
    for seed in SEEDS {
        let call = quiet_call(60.0, 0, seed);
        let out = call.run(&mut EchoCanceller::new());
        let late = call.erle(&out, seconds(50.0), seconds(60.0));
        assert!(late > 30.5, "seed {seed}: {late:.1} dB after 50 s");
    }
}

#[test]
fn playing_that_starts_ahead_is_lined_up() {
    // For the first 0.8 s, played hops come 20 ahead of their echo; then one ahead. The
    // anchor moves up as they fall back, before the delay is found, and what was learned
    // of each lag has to move with it.
    for seed in SEEDS {
        let call = quiet_call(8.0, seconds(0.1), seed);
        let mut canceller = EchoCanceller::new();
        let out = run_with(
            &call,
            &mut canceller,
            |hop| match hop {
                ..80 => hop + 20,
                _ => hop + 1,
            },
            0..0,
        );
        let erle = call.erle(&out, seconds(2.0), seconds(8.0));
        assert_eq!(canceller.delay, Some(10), "seed {seed}");
        assert!(erle > 14.0, "seed {seed}: {erle:.1} dB");
    }
}

#[test]
fn playing_that_starts_late_is_lined_up() {
    // The capture runs for 300 ms before anything is played, so the echo of the first hop
    // played comes 300 ms into the capture.
    let on_time = quiet_call(8.0, 0, 7);
    let expected = on_time.run(&mut EchoCanceller::new());
    let mut call = quiet_call(8.0, 0, 7);
    call.echo.splice(0..0, vec![0.0; seconds(0.3)]);
    call.echo.truncate(call.far.len());
    let mut canceller = EchoCanceller::new();
    let mut out = call.mic();
    let late = 30;
    for hop in 0..out.len() / HOP {
        if hop >= late {
            canceller.render(&call.far[(hop - late) * HOP..(hop - late + 1) * HOP]);
        }
        canceller.process(&mut out[hop * HOP..(hop + 1) * HOP]);
    }
    assert_eq!(lag(&canceller), Some(0));
    // It does as well as when both start together, 300 ms later.
    let (late, on_time) = (
        call.erle(&out, seconds(3.3), seconds(8.0)),
        on_time.erle(&expected, seconds(3.0), seconds(7.7)),
    );
    assert!(
        (late - on_time).abs() < 1.0,
        "{late:.1} dB late, {on_time:.1} dB on time"
    );
}

#[test]
fn nothing_played_leaves_the_signal_alone() {
    let call = talking_call(3.0, 1, 0.0, 0.0);
    let mic = call.mic();
    let mut out = mic.clone();
    let mut canceller = EchoCanceller::new();
    canceller.process(&mut out);
    assert_eq!(out, mic);
    // Silence played, all along.
    let mut out = mic.clone();
    let mut canceller = EchoCanceller::new();
    for hop in out.chunks_mut(HOP) {
        canceller.render(&[0.0; HOP]);
        canceller.process(hop);
    }
    assert_eq!(out, mic);
}

#[test]
fn headphones_leave_the_signal_alone() {
    // Something is played, but none of it reaches the microphone: no lag is coherent
    // enough to be taken for a delay, so nothing is taken out of the speech or the noise.
    for seed in SEEDS {
        for gain in [-20.0, 0.0] {
            let mut call = talking_call(12.0, seed, 0.0, gain);
            call.echo.fill(0.0);
            let mut canceller = EchoCanceller::new();
            let out = call.run(&mut canceller);
            assert_eq!(canceller.delay, None, "seed {seed}, {gain} dB");
            assert_eq!(out, call.mic(), "seed {seed}, {gain} dB");
        }
    }
}

#[test]
fn speech_once_the_echo_is_over_is_left_alone() {
    let mut call = talking_call(8.0, 2, 5.0, 0.0);
    // The far end stops at 4.5 s, and the echo of it is over by 4.7 s.
    call.far[seconds(4.5)..].fill(0.0);
    call.echo = convolve(&call.far, &room(0, 0.2, -6.0, 7));
    let out = call.run(&mut EchoCanceller::new());
    let mic = call.mic();
    assert_eq!(out[seconds(4.7)..], mic[seconds(4.7)..]);
}

#[test]
fn a_muted_microphone_teaches_nothing() {
    let mut call = quiet_call(9.0, 0, 3);
    call.echo[seconds(5.0)..seconds(7.0)].fill(0.0);
    call.near[seconds(5.0)..seconds(7.0)].fill(0.0);
    let out = call.run(&mut EchoCanceller::new());
    assert!(out[seconds(5.0)..seconds(7.0)].iter().all(|&x| x == 0.0));
    let (before, after) = (
        call.erle(&out, seconds(4.0), seconds(5.0)),
        call.erle(&out, seconds(7.0), seconds(8.0)),
    );
    assert!(
        after > before - 3.0,
        "{before:.1} dB before, {after:.1} dB after"
    );
}

#[test]
fn garbage_is_silence() {
    let call = quiet_call(8.0, 0, 4);
    let clean = call.run(&mut EchoCanceller::new());
    let mut far = call.far.clone();
    far[seconds(5.0)..seconds(5.0) + HOP].fill(f32::NAN);
    far[seconds(6.0)] = 1e20;
    let mut mic = call.mic();
    mic[seconds(5.5)..seconds(5.5) + HOP].fill(1e20);
    mic[seconds(6.5)] = f32::INFINITY;
    let garbled = Call {
        far,
        echo: call.echo.clone(),
        near: call.near.clone(),
    };
    let mut out = mic.clone();
    let mut canceller = EchoCanceller::new();
    for (far, mic) in garbled.far.chunks(HOP).zip(out.chunks_mut(HOP)) {
        canceller.render(far);
        canceller.process(mic);
    }
    assert!(out.iter().all(|x| x.is_finite() && x.abs() < 1.0));
    let hop = seconds(5.5)..seconds(5.5) + HOP;
    assert!(out[hop].iter().all(|&x| x == 0.0));
    let (clean, garbled) = (
        call.erle(&clean, seconds(7.0), seconds(8.0)),
        call.erle(&out, seconds(7.0), seconds(8.0)),
    );
    assert!(
        garbled > clean - 3.0,
        "{clean:.1} dB clean, {garbled:.1} dB garbled"
    );
}

#[test]
fn signals_too_small_to_hear_are_silence() {
    for tiny in [1e-20f32, 1e-30, 1e-39] {
        let mut canceller = EchoCanceller::new();
        quiet_call(2.0, 0, 5).run(&mut canceller);
        let mut out = vec![tiny; 4 * HOP];
        for hop in out.chunks_mut(HOP) {
            canceller.render(&[tiny; HOP]);
            canceller.process(hop);
        }
        assert!(out.iter().all(|&x| x == 0.0), "{tiny}");
    }
}

#[test]
fn how_it_is_called_does_not_matter() {
    let call = quiet_call(4.0, SECOND / 10, 6);
    let one = call.run(&mut EchoCanceller::new());
    // Three hops played, then the same three captured at once.
    let mut three = call.mic();
    let mut canceller = EchoCanceller::new();
    for (far, mic) in call.far.chunks(3 * HOP).zip(three.chunks_mut(3 * HOP)) {
        canceller.render(far);
        canceller.process(mic);
    }
    assert_eq!(one, three);
}

#[test]
#[should_panic(expected = "multiples of 10 ms")]
fn part_of_a_hop_is_refused_when_played() {
    EchoCanceller::new().render(&[0.0; HOP + 1]);
}

#[test]
#[should_panic(expected = "multiples of 10 ms")]
fn part_of_a_hop_is_refused_when_captured() {
    EchoCanceller::new().process(&mut [0.0; HOP - 1]);
}

#[test]
#[should_panic(expected = "as long as the samples")]
fn an_estimate_of_another_length_is_refused() {
    EchoCanceller::new().process_with_estimate(&mut [0.0; HOP], &mut [0.0; 2 * HOP]);
}

#[test]
fn a_reset_starts_over() {
    let call = quiet_call(3.0, 0, 9);
    let fresh = call.run(&mut EchoCanceller::new());
    let mut canceller = EchoCanceller::new();
    // Another call, with another delay: what was learned of it must not stay.
    quiet_call(3.0, seconds(0.2), 10).run(&mut canceller);
    assert_eq!(canceller.delay, Some(20));
    canceller.reset();
    assert_eq!(call.run(&mut canceller), fresh);
}

/// What a hop costs, played and captured, once the filters run: `cargo test -p duydas-voice
/// --release -- --ignored --nocapture`.
#[test]
#[ignore = "a benchmark"]
fn cost() {
    let call = talking_call(20.0, 12, 3.0, 0.0);
    let mic = call.mic();
    let mut canceller = EchoCanceller::new();
    let mut hop = [0.0f32; HOP];
    let mut times = Vec::new();
    for (i, (far, near)) in call.far.chunks(HOP).zip(mic.chunks(HOP)).enumerate() {
        hop.copy_from_slice(near);
        let start = Instant::now();
        canceller.render(far);
        canceller.process(&mut hop);
        if i >= 300 {
            times.push(start.elapsed());
        }
    }
    times.sort();
    eprintln!(
        "per 10 ms: median {:?}, p99 {:?}",
        times[times.len() / 2],
        times[times.len() * 99 / 100]
    );
}

mod residual;
