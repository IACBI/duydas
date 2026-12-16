//! Residual echo suppression: the echo canceller and the noise suppressor together.
//!
//! The output is taken apart exactly: the canceller passes near-end speech and noise through
//! unchanged, so what it leaves of the echo is its output less those; and the suppressor's
//! gains, recorded hop by hop, are applied to each part through the same windows.

use super::*;
use crate::fft::RealFft;
use crate::noise::{DELAY, NoiseSuppressor};
use crate::testing::rms;

/// What the microphone hears, part by part.
struct Parts {
    far: Vec<f32>,
    echo: Vec<f32>,
    talk: Vec<f32>,
    noise: Vec<f32>,
}

/// The parts of what comes out.
struct Out {
    echo: Vec<f32>,
    talk: Vec<f32>,
    /// How many samples later than what went in.
    delay: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Chain {
    /// The canceller alone.
    Cancelled,
    /// The canceller, then the noise suppressor without the canceller's estimate.
    Suppressed,
    /// The canceller, then the noise suppressor with it.
    EchoSuppressed,
}

/// The suppressor's windows, applying gains it recorded to a part of the signal.
struct Shadow {
    fft: RealFft,
    window: Vec<f32>,
    input: Vec<f32>,
    overlap: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Complex>,
}

impl Shadow {
    fn new() -> Self {
        Shadow {
            fft: RealFft::new(2 * HOP),
            window: (0..2 * HOP)
                .map(|n| (std::f32::consts::PI * n as f32 / (2 * HOP) as f32).sin())
                .collect(),
            input: vec![0.0; 2 * HOP],
            overlap: vec![0.0; HOP],
            frame: vec![0.0; 2 * HOP],
            spectrum: vec![Complex::ZERO; HOP + 1],
        }
    }

    fn hop(&mut self, samples: &mut [f32], gains: &[f32]) {
        self.input.copy_within(HOP.., 0);
        self.input[HOP..].copy_from_slice(samples);
        for ((to, x), w) in self.frame.iter_mut().zip(&self.input).zip(&self.window) {
            *to = x * w;
        }
        self.fft.forward(&self.frame, &mut self.spectrum);
        for (x, &g) in self.spectrum.iter_mut().zip(gains) {
            *x = x.scale(g);
        }
        self.fft.inverse(&self.spectrum, &mut self.frame);
        for (n, out) in samples.iter_mut().enumerate() {
            *out = self.overlap[n] + self.frame[n] * self.window[n];
        }
        for (n, overlap) in self.overlap.iter_mut().enumerate() {
            *overlap = self.frame[HOP + n] * self.window[HOP + n];
        }
    }
}

impl Parts {
    /// Far-end speech, its echo through `room`, after the speakers bend it by `bend`, near-end
    /// speech `talk` dB under the far end's from `from` seconds on (none if `None`), and
    /// pink noise at −60 dBFS.
    fn new(
        seconds: f32,
        seed: u64,
        room: &[f32],
        bend: impl Fn(f32) -> f32,
        talk: Option<(f32, f32)>,
    ) -> Self {
        let far = speech(seconds, seed + 3).samples;
        let bent: Vec<f32> = far.iter().map(|&x| bend(x)).collect();
        let echo = convolve(&bent, room);
        let mut near = vec![0.0; far.len()];
        if let Some((from, gain)) = talk {
            let gain = 10f32.powf(gain / 20.0);
            let words = speech(seconds, seed + 11).samples;
            for (to, w) in near.iter_mut().zip(&words).skip(seconds_of(from)) {
                *to = gain * w;
            }
        }
        Parts {
            far,
            echo,
            talk: near,
            noise: noise(Noise::Pink, seconds, -60.0, seed + 8),
        }
    }

    fn run(&self, chain: Chain) -> Out {
        let mut canceller = EchoCanceller::new();
        let mut suppressor = NoiseSuppressor::new();
        let (mut echo_shadow, mut talk_shadow) = (Shadow::new(), Shadow::new());
        let mut out = Out {
            echo: vec![0.0; self.far.len()],
            talk: self.talk.clone(),
            delay: if chain == Chain::Cancelled { 0 } else { DELAY },
        };
        let mut estimate = [0.0; HOP];
        // One hop more, of silence, so that the suppressor gives out all it was given.
        out.echo.extend([0.0; HOP]);
        out.talk.extend([0.0; HOP]);
        let sample = |part: &[f32], n: usize| part.get(n).copied().unwrap_or(0.0);
        for hop in 0..self.far.len() / HOP + 1 {
            let at = hop * HOP..(hop + 1) * HOP;
            canceller.render(&at.clone().map(|n| sample(&self.far, n)).collect::<Vec<_>>());
            let mut signal: Vec<f32> = (at.clone())
                .map(|n| sample(&self.echo, n) + sample(&self.talk, n) + sample(&self.noise, n))
                .collect();
            canceller.process_with_estimate(&mut signal, &mut estimate);
            let echo = &mut out.echo[at.clone()];
            for (n, e) in at.clone().zip(echo.iter_mut()) {
                *e = signal[n - at.start] - sample(&self.talk, n) - sample(&self.noise, n);
            }
            match chain {
                Chain::Cancelled => continue,
                Chain::Suppressed => suppressor.process(&mut signal),
                Chain::EchoSuppressed => suppressor.process_with_echo(&mut signal, &estimate),
            }
            echo_shadow.hop(echo, &suppressor.gains);
            talk_shadow.hop(&mut out.talk[at], &suppressor.gains);
        }
        out
    }
}

fn seconds_of(s: f32) -> usize {
    (s * SECOND as f32) as usize
}

impl Out {
    /// How far the echo came down, in dB, from `from` to `to` seconds of what went in.
    fn echo_down(&self, parts: &Parts, from: f32, to: f32) -> f32 {
        let (a, b) = (seconds_of(from), seconds_of(to));
        db(power(&parts.echo[a..b]) / power(&self.echo[a + self.delay..b + self.delay]).max(1e-20))
    }

    /// How far the near-end speech came down, in dB.
    fn talk_down(&self, parts: &Parts, from: f32, to: f32) -> f32 {
        let (a, b) = (seconds_of(from), seconds_of(to));
        db(power(&parts.talk[a..b]) / power(&self.talk[a + self.delay..b + self.delay]))
    }
}

/// A loudspeaker driven past what it can play cleanly: soft clipping at `at` times the far
/// end's RMS.
fn clipping(far_rms: f32, at: f32) -> impl Fn(f32) -> f32 {
    let c = at * far_rms;
    move |x| c * (x / c).tanh()
}

/// A far end in a room with a reverberation time of `rt60` seconds, through speakers that
/// bend it by `bend`, and near-end speech as `talk`.
fn call(seed: u64, rt60: f32, bend: impl Fn(f32) -> f32, talk: Option<(f32, f32)>) -> Parts {
    Parts::new(12.0, seed, &room(0, rt60, -6.0, seed + 5), bend, talk)
}

/// Soft clipping at 1.5 times the far end's RMS.
fn clipped(seed: u64) -> impl Fn(f32) -> f32 {
    clipping(rms(&speech(12.0, seed + 3).samples), 1.5)
}

#[test]
fn residual_echo_is_turned_down() {
    for seed in SEEDS {
        let parts = call(seed, 0.2, |x| x, None);
        let (alone, out) = (
            parts.run(Chain::Cancelled),
            parts.run(Chain::EchoSuppressed),
        );
        let (early_alone, early) = (
            alone.echo_down(&parts, 1.0, 3.0),
            out.echo_down(&parts, 1.0, 3.0),
        );
        let (alone, suppressed) = (
            alone.echo_down(&parts, 3.0, 11.0),
            out.echo_down(&parts, 3.0, 11.0),
        );
        assert!(
            suppressed > 32.0 && suppressed > alone + 9.0 && early > early_alone + 4.0,
            "seed {seed}: {suppressed:.1} dB, {alone:.1} dB cancelled alone; \
             {early:.1} dB from 1 to 3 s, {early_alone:.1} dB alone"
        );
    }
}

#[test]
fn echo_the_speakers_distort_is_turned_down() {
    for seed in SEEDS {
        let parts = call(seed, 0.2, clipped(seed), None);
        let alone = parts.run(Chain::Cancelled).echo_down(&parts, 3.0, 11.0);
        let suppressed = parts
            .run(Chain::EchoSuppressed)
            .echo_down(&parts, 3.0, 11.0);
        assert!(
            suppressed > 15.0 && suppressed > alone + 4.5,
            "seed {seed}: {suppressed:.1} dB, {alone:.1} dB cancelled alone"
        );
    }
}

#[test]
fn echo_past_the_filter_is_turned_down() {
    for seed in SEEDS {
        let parts = call(seed, 0.6, |x| x, None);
        let alone = parts.run(Chain::Cancelled).echo_down(&parts, 3.0, 11.0);
        let suppressed = parts
            .run(Chain::EchoSuppressed)
            .echo_down(&parts, 3.0, 11.0);
        assert!(
            suppressed > 19.5 && suppressed > alone + 6.0,
            "seed {seed}: {suppressed:.1} dB, {alone:.1} dB cancelled alone"
        );
    }
}

#[test]
fn echo_while_a_new_room_is_learned_is_turned_down() {
    for seed in SEEDS {
        let mut parts = call(seed, 0.2, |x| x, None);
        let other = convolve(&parts.far, &room(0, 0.2, -6.0, seed + 6));
        parts.echo[seconds(6.0)..].copy_from_slice(&other[seconds(6.0)..]);
        let alone = parts.run(Chain::Cancelled);
        let suppressed = parts.run(Chain::EchoSuppressed);
        let (before, during) = (
            alone.echo_down(&parts, 6.0, 8.0),
            suppressed.echo_down(&parts, 6.0, 8.0),
        );
        let after = suppressed.echo_down(&parts, 8.0, 12.0);
        assert!(
            during > before + 2.0 && after > 17.0,
            "seed {seed}: {during:.1} dB from 6 to 8 s ({before:.1} dB cancelled alone), \
             {after:.1} dB after"
        );
    }
}

#[test]
fn the_near_end_keeps_its_voice() {
    for seed in SEEDS {
        // As loud as the far end, where its speech hides most of what is left of the echo;
        // and 10 dB under it, through speakers that distort.
        for (parts, echo, gain, loss) in [
            (call(seed, 0.2, |x| x, Some((4.0, 0.0))), 19.3, 1.0, 0.45),
            (
                call(seed, 0.2, clipped(seed), Some((4.0, -10.0))),
                13.8,
                3.5,
                1.0,
            ),
        ] {
            let noise = parts.run(Chain::Suppressed);
            let out = parts.run(Chain::EchoSuppressed);
            let (down, talk) = (
                out.echo_down(&parts, 4.0, 11.0),
                out.talk_down(&parts, 4.0, 11.0),
            );
            let without = noise.echo_down(&parts, 4.0, 11.0);
            assert!(
                down > echo && down > without + gain && talk < loss,
                "seed {seed}: echo {down:.1} dB ({without:.1} dB without the estimate), \
                 near end {talk:.2} dB down"
            );
        }
    }
}

#[test]
fn the_far_end_coming_back_leaves_the_near_end_its_voice() {
    // The far end silent from 4 to 10 s, as digital silence or as quiet noise, while the near
    // end talks from 4 s on.
    for (seed, quiet) in SEEDS
        .into_iter()
        .flat_map(|seed| [(seed, None), (seed, Some(-70.0))])
    {
        let mut parts = call(seed, 0.2, |x| x, Some((4.0, 0.0)));
        let gap = seconds(4.0)..seconds(10.0);
        match quiet {
            None => parts.far[gap].fill(0.0),
            Some(level) => {
                let hiss = noise(Noise::White, 6.0, level, seed + 9);
                parts.far[gap.clone()].copy_from_slice(&hiss[..gap.len()]);
            }
        }
        parts.echo = convolve(&parts.far, &room(0, 0.2, -6.0, seed + 5));
        parts.echo.truncate(parts.far.len());
        let noise = parts.run(Chain::Suppressed);
        let out = parts.run(Chain::EchoSuppressed);
        let (first, second) = (
            out.talk_down(&parts, 10.0, 10.5),
            out.talk_down(&parts, 10.0, 11.0),
        );
        let (down, without) = (
            out.echo_down(&parts, 10.0, 12.0),
            noise.echo_down(&parts, 10.0, 12.0),
        );
        assert!(
            first < 1.2 && second < 0.8 && down > without,
            "seed {seed}, quiet {quiet:?}: near end {first:.2} dB down in the first half second, {second:.2} dB \
             in the first; echo {down:.1} dB ({without:.1} dB without the estimate)"
        );
    }
}

#[test]
fn no_echo_leaves_it_all_to_the_noise_suppressor() {
    for seed in SEEDS {
        let mut parts = call(seed, 0.2, |x| x, Some((0.0, 0.0)));
        parts.echo.fill(0.0);
        assert_eq!(
            parts.run(Chain::Suppressed).talk,
            parts.run(Chain::EchoSuppressed).talk
        );
    }
}

#[test]
fn echo_is_turned_down_with_no_noise_floor() {
    let parts = call(0, 0.2, |x| x, None);
    let mut canceller = EchoCanceller::new();
    let mut suppressor = NoiseSuppressor::new();
    suppressor.set_attenuation(0.0);
    let mut out = Vec::new();
    let mut estimate = [0.0; HOP];
    for hop in 0..parts.far.len() / HOP {
        let at = hop * HOP..(hop + 1) * HOP;
        canceller.render(&parts.far[at.clone()]);
        let mut signal: Vec<f32> = at.map(|n| parts.echo[n] + parts.noise[n]).collect();
        canceller.process_with_estimate(&mut signal, &mut estimate);
        suppressor.process_with_echo(&mut signal, &estimate);
        out.extend(signal);
    }
    // Near-end noise alone is −60 dBFS: the echo is what is measured.
    let (a, b) = (seconds(3.0), seconds(11.0));
    let down = db(power(&parts.echo[a..b]) / power(&out[a + DELAY..b + DELAY]));
    assert!(down > 28.0, "{down:.1} dB");
}

#[test]
fn the_estimate_is_what_was_taken_out() {
    let call = quiet_call(8.0, seconds(0.1), 1);
    let mut canceller = EchoCanceller::new();
    let mut other = EchoCanceller::new();
    let mut out = call.mic();
    let mut plain = call.mic();
    let mut estimate = vec![0.0; out.len()];
    for hop in 0..out.len() / HOP {
        let at = hop * HOP..(hop + 1) * HOP;
        canceller.render(&call.far[at.clone()]);
        other.render(&call.far[at.clone()]);
        let found = canceller.delay.is_some();
        canceller.process_with_estimate(&mut out[at.clone()], &mut estimate[at.clone()]);
        other.process(&mut plain[at.clone()]);
        if !found && canceller.delay.is_none() {
            assert!(estimate[at].iter().all(|&x| x == 0.0), "hop {hop}");
        }
    }
    assert_eq!(out, plain);
    // All of the estimate, none where taking it out would have made the signal louder, or
    // part of it as the canceller crossfades between the two.
    let mic = call.mic();
    for n in 0..out.len() {
        let (taken, e) = (mic[n] - out[n], estimate[n]);
        assert!(
            taken.abs() <= e.abs() + 1e-5 && taken * e >= -1e-10,
            "sample {n}: {taken} taken out of an estimate of {e}"
        );
    }
    let hops = out.len() / HOP - seconds(1.0) / HOP;
    let whole = (seconds(1.0) / HOP..out.len() / HOP)
        .filter(|hop| {
            let at = hop * HOP..(hop + 1) * HOP;
            let left: Vec<f32> = at.clone().map(|n| mic[n] - out[n] - estimate[n]).collect();
            power(&left) <= 1e-6 * power(&estimate[at]).max(1e-20)
        })
        .count();
    assert!(whole * 100 >= 85 * hops, "{whole} of {hops} hops");
    // A muted hop has no echo in it.
    let mut muted = [0.0; HOP];
    let mut estimate = [1.0; HOP];
    canceller.render(&call.far[..HOP]);
    canceller.process_with_estimate(&mut muted, &mut estimate);
    assert_eq!(estimate, [0.0; HOP]);
}
