use super::*;
use crate::testing::Rng;
use std::f32::consts::TAU;

const SECOND: usize = RATE as usize;

/// Simulated speech: words of 200 to 450 ms, apart by 80 to 350 ms, voiced with a wandering
/// pitch and a vowel per syllable, some starting with a hiss like an "s". About −20 dBFS
/// while it speaks.
fn speech(seconds: f32, seed: u64) -> Speech {
    // F1 and F2 of a few vowels.
    const VOWELS: [(f32, f32); 5] = [
        (730.0, 1090.0),
        (270.0, 2290.0),
        (300.0, 870.0),
        (530.0, 1840.0),
        (570.0, 840.0),
    ];
    let n = (seconds * SECOND as f32) as usize;
    let mut rng = Rng(seed);
    let mut out = vec![0.0; n];
    let mut active = vec![false; n];
    let mut at = (0.3 * SECOND as f32) as usize;
    let mut phase = 0.0f32;
    while at < n {
        let length = (SECOND as f64 * (0.2 + 0.25 * rng.unit())) as usize;
        let pitch = 100.0 + 120.0 * rng.unit() as f32;
        let glide = (rng.unit() as f32 - 0.5) * 40.0;
        let hiss = rng.unit() < 0.4;
        let mut vowel = VOWELS[rng.next() as usize % VOWELS.len()];
        let mut last = 0.0f32;
        for i in 0..length.min(n - at) {
            let t = i as f32 / length as f32;
            if i % (SECOND * 3 / 20) == 0 && i > 0 {
                vowel = VOWELS[rng.next() as usize % VOWELS.len()];
            }
            // 20 ms in and out.
            let edge = (i.min(length - i) as f32 / (0.02 * SECOND as f32)).min(1.0);
            let envelope = 0.5 - 0.5 * (std::f32::consts::PI * edge).cos();
            let f0 = pitch + glide * t;
            phase = (phase + TAU * f0 / RATE as f32) % TAU;
            let mut voiced = 0.0;
            let mut h = 1;
            while f0 * (h as f32) < 4000.0 {
                let f = f0 * h as f32;
                let formants = (-((f - vowel.0) / 120.0).powi(2)).exp()
                    + 0.7 * (-((f - vowel.1) / 180.0).powi(2)).exp()
                    + 0.05;
                voiced += formants * (phase * h as f32).sin();
                h += 1;
            }
            let mut sample = 0.08 * envelope * voiced;
            if hiss && i < SECOND * 6 / 100 {
                // A first difference of white noise: mostly above 4 kHz.
                let white = rng.unit() as f32 - 0.5;
                sample += 0.15 * (white - last);
                last = white;
            }
            out[at + i] = sample;
            active[at + i] = envelope > 0.5;
        }
        at += length + (SECOND as f64 * (0.08 + 0.27 * rng.unit())) as usize;
    }
    // Pauses: 30 ms or more from any sound of a word, past where a window could smear it.
    let reach = 3 * SECOND / 100;
    let mut pauses = vec![true; n];
    let mut last: Option<usize> = None;
    for i in 0..n {
        if out[i] != 0.0 {
            last = Some(i);
        }
        if last.is_some_and(|at| i - at < reach) {
            pauses[i] = false;
        }
    }
    let mut next: Option<usize> = None;
    for i in (0..n).rev() {
        if out[i] != 0.0 {
            next = Some(i);
        }
        if next.is_some_and(|at| at - i < reach) {
            pauses[i] = false;
        }
    }
    // Onsets: the first 40 ms of each word's sound.
    let mut onsets = vec![false; n];
    let mut i = 0;
    while i < n {
        if out[i] != 0.0 && (i == 0 || out[i - 1] == 0.0) {
            for flag in onsets.iter_mut().skip(i).take(SECOND / 25) {
                *flag = true;
            }
        }
        i += 1;
    }
    Speech {
        samples: out,
        words: active,
        pauses,
        onsets,
    }
}

struct Speech {
    samples: Vec<f32>,
    /// Where a word is under way, past its fade in and before its fade out.
    words: Vec<bool>,
    /// Where nothing of a word can be heard.
    pauses: Vec<bool>,
    /// The first 40 ms of each word, fade in included.
    onsets: Vec<bool>,
}

#[derive(Clone, Copy, Debug)]
enum Noise {
    White,
    /// Falling 3 dB an octave (Paul Kellet's filter).
    Pink,
    /// 50 Hz mains and its harmonics, over a little hiss.
    Hum,
}

/// `seconds` of noise at about `db` dBFS.
fn noise(kind: Noise, seconds: f32, db: f32, seed: u64) -> Vec<f32> {
    let n = (seconds * SECOND as f32) as usize;
    let mut rng = Rng(seed);
    let mut white = move || (0..4).map(|_| rng.unit() as f32 - 0.5).sum::<f32>();
    let mut b = [0.0f32; 7];
    let raw: Vec<f32> = (0..n)
        .map(|i| match kind {
            Noise::White => white(),
            Noise::Pink => {
                let w = white();
                b[0] = 0.99886 * b[0] + w * 0.055_517_9;
                b[1] = 0.99332 * b[1] + w * 0.075_075_9;
                b[2] = 0.969 * b[2] + w * 0.153_852;
                b[3] = 0.8665 * b[3] + w * 0.310_485_6;
                b[4] = 0.55 * b[4] + w * 0.532_952_2;
                b[5] = -0.7616 * b[5] - w * 0.016_898;
                let pink = b.iter().sum::<f32>() + w * 0.5362;
                b[6] = w * 0.115_926;
                pink
            }
            Noise::Hum => {
                let t = i as f32 / RATE as f32;
                (1..=8)
                    .map(|h| (TAU * 50.0 * h as f32 * t + h as f32).sin() / h as f32)
                    .sum::<f32>()
                    + 0.05 * white()
            }
        })
        .collect();
    let scale = 10f32.powf(db / 20.0) / rms(&raw);
    raw.iter().map(|x| x * scale).collect()
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

fn db(power_ratio: f32) -> f32 {
    10.0 * power_ratio.log10()
}

fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32
}

/// The signal through a suppressor at `attenuation` dB, in 20 ms frames, moved back by the
/// delay so that it lines up with what went in.
fn suppress(input: &[f32], attenuation: f32) -> Vec<f32> {
    let mut suppressor = NoiseSuppressor::new();
    suppressor.set_attenuation(attenuation);
    let mut out = input.to_vec();
    out.resize(input.len().div_ceil(2 * HOP) * 2 * HOP + 2 * HOP, 0.0);
    suppressor.process(&mut out);
    out[DELAY..DELAY + input.len()].to_vec()
}

fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

/// Power in pauses and in words, each from `from` on, in what came out against what went in,
/// in dB.
fn changes(input: &[f32], output: &[f32], speech: &Speech, from: usize) -> (f32, f32) {
    let pick = |samples: &[f32], mask: &[bool]| -> f32 {
        let chosen: Vec<f32> = samples[from..]
            .iter()
            .zip(&mask[from..])
            .filter(|(_, a)| **a)
            .map(|(x, _)| *x)
            .collect();
        power(&chosen)
    };
    (
        db(pick(output, &speech.pauses) / pick(input, &speech.pauses)),
        db(pick(output, &speech.words) / pick(input, &speech.words)),
    )
}

/// Power where `mask` is set, from `from` on, out against in, in dB.
fn change_in(input: &[f32], output: &[f32], mask: &[bool], from: usize) -> f32 {
    let pick = |samples: &[f32]| -> f32 {
        let chosen: Vec<f32> = samples[from..]
            .iter()
            .zip(&mask[from..])
            .filter(|(_, a)| **a)
            .map(|(x, _)| *x)
            .collect();
        power(&chosen)
    };
    db(pick(output) / pick(input))
}

/// How spiky a signal's spectrogram is: for each bin of 20 ms Hann windows 10 ms apart, the
/// mean of its power squared over its mean power squared, averaged over the bins from 100 Hz
/// to 20 kHz. Noise gives about 2; noise with "musical" tones that come and go, more.
fn spikiness(samples: &[f32]) -> f32 {
    use crate::fft::{Complex, RealFft};
    let n = 2 * HOP;
    let mut fft = RealFft::new(n);
    let window: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())
        .collect();
    let mut frame = vec![0.0; n];
    let mut spectrum = vec![Complex::ZERO; fft.bins()];
    let bins = 2..400;
    let (mut sum, mut sum_squares) = (vec![0.0f64; 400], vec![0.0f64; 400]);
    let mut frames = 0;
    for start in (0..samples.len().saturating_sub(n)).step_by(HOP) {
        for (i, to) in frame.iter_mut().enumerate() {
            *to = samples[start + i] * window[i];
        }
        fft.forward(&frame, &mut spectrum);
        for k in bins.clone() {
            let p = f64::from(spectrum[k].norm());
            sum[k] += p;
            sum_squares[k] += p * p;
        }
        frames += 1;
    }
    let frames = f64::from(frames);
    let ratios: f64 = bins
        .clone()
        .map(|k| (sum_squares[k] / frames) / (sum[k] / frames).powi(2))
        .sum();
    (ratios / bins.len() as f64) as f32
}

/// SNR of `output` against `clean`, in dB.
fn snr(clean: &[f32], output: &[f32]) -> f32 {
    let error: Vec<f32> = clean.iter().zip(output).map(|(c, o)| o - c).collect();
    db(power(clean) / power(&error))
}

#[test]
fn off_it_only_delays() {
    let input = mix(&speech(2.0, 1).samples, &noise(Noise::Pink, 2.0, -30.0, 2));
    let mut suppressor = NoiseSuppressor::new();
    suppressor.set_attenuation(0.0);
    let mut output = input.clone();
    suppressor.process(&mut output);
    assert!(output[..DELAY].iter().all(|x| x.abs() < 1e-7));
    let worst = input
        .iter()
        .zip(&output[DELAY..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "off by {worst:e}");
}

#[test]
fn noise_alone_is_turned_down_by_the_floor() {
    for kind in [Noise::White, Noise::Pink, Noise::Hum] {
        for attenuation in [10.0, DEFAULT_ATTENUATION, 30.0] {
            let input = noise(kind, 6.0, -35.0, 3);
            let output = suppress(&input, attenuation);
            // From 300 ms: the estimate starts within 200.
            let settled = 3 * SECOND / 10;
            let change = db(power(&output[settled..]) / power(&input[settled..]));
            assert!(
                change < -(attenuation - 3.0) && change > -(attenuation + 0.5),
                "{kind:?} at {attenuation} dB: {change:.1} dB"
            );
        }
    }
}

#[test]
fn speech_comes_through_noise() {
    for seed in [4, 24] {
        let speech = speech(12.0, seed);
        let clean = &speech.samples;
        for kind in [Noise::White, Noise::Pink, Noise::Hum] {
            for snr_in in [5.0, 10.0, 20.0] {
                // The noise at `snr_in` below the speech's level while it speaks.
                let words: Vec<f32> = clean
                    .iter()
                    .zip(&speech.words)
                    .filter(|(_, a)| **a)
                    .map(|(x, _)| *x)
                    .collect();
                let level = db(power(&words));
                let noise = noise(kind, 12.0, level - snr_in, seed + 1);
                let input = mix(clean, &noise);
                let output = suppress(&input, DEFAULT_ATTENUATION);
                let from = 2 * SECOND;
                let onsets = change_in(&input, &output, &speech.onsets, from);
                let (noise_change, speech_change) = changes(&input, &output, &speech, from);
                let before = snr(&clean[from..], &input[from..]);
                let after = snr(&clean[from..], &output[from..]);
                eprintln!(
                    "{kind:?} {snr_in} dB, seed {seed}: pauses {noise_change:.1} dB, words \
                     {speech_change:.1} dB, onsets {onsets:.1} dB, SNR {before:.1} -> {after:.1} dB"
                );
                assert!(
                    noise_change < -(DEFAULT_ATTENUATION - 3.0),
                    "{kind:?} {snr_in} dB: pauses {noise_change:.1} dB"
                );
                assert!(
                    speech_change > -3.0,
                    "{kind:?} {snr_in} dB: words {speech_change:.1} dB"
                );
                // The first 40 ms of a word, which a slow gain would clip: measured to lose
                // 3.6 dB at worst, at 5 dB SNR.
                let clipped = if snr_in < 7.0 { 5.0 } else { 3.0 };
                assert!(
                    onsets > -clipped,
                    "{kind:?} {snr_in} dB: onsets {onsets:.1} dB"
                );
                // Noise far below the speech leaves less to gain.
                let gain = if snr_in < 15.0 { 5.0 } else { 2.5 };
                assert!(
                    after > before + gain,
                    "{kind:?} {snr_in} dB: SNR {before:.1} -> {after:.1}"
                );
            }
        }
    }
}

#[test]
fn clean_speech_is_left_alone() {
    let clean = speech(8.0, 6);
    let input = mix(&clean.samples, &noise(Noise::White, 8.0, -80.0, 7));
    let output = suppress(&input, DEFAULT_ATTENUATION);
    let from = 2 * SECOND;
    let (_, speech_change) = changes(&input, &output, &clean, from);
    let kept = snr(&input[from..], &output[from..]);
    eprintln!("clean: words {speech_change:.2} dB, SNR to the input {kept:.1} dB");
    assert!(
        speech_change.abs() < 1.0,
        "words changed by {speech_change:.2} dB"
    );
    assert!(kept > 20.0, "only {kept:.1} dB SNR to the input");
}

#[test]
fn speech_from_the_first_moment_is_kept() {
    // Words from the very first sample, in noise 10 dB under them: the estimate must not
    // learn the first word as noise, nor cut it while it starts. Over these ten seeds the
    // first half second loses 5.1 dB at worst: what the warm-up takes for noise.
    for seed in 30..40 {
        let mut speech = speech(4.3, seed);
        let lead = 3 * SECOND / 10;
        for mask in [&mut speech.words, &mut speech.pauses] {
            mask.drain(..lead);
        }
        speech.samples.drain(..lead);
        let input = mix(&speech.samples, &noise(Noise::Pink, 4.0, -30.0, seed + 100));
        let output = suppress(&input, DEFAULT_ATTENUATION);
        let half = SECOND / 2;
        let first = change_in(&input[..half], &output[..half], &speech.words[..half], 0);
        let rest = change_in(&input, &output, &speech.words, half);
        let pauses = change_in(&input, &output, &speech.pauses, half);
        assert!(first > -6.0, "seed {seed}: first half second {first:.1} dB");
        assert!(rest > -3.0, "seed {seed}: words after it {rest:.1} dB");
        assert!(
            pauses < -(DEFAULT_ATTENUATION - 3.0),
            "seed {seed}: pauses {pauses:.1} dB"
        );
    }
}

#[test]
fn what_noise_is_left_does_not_twinkle() {
    // Residual noise from a gain that jumps between bins and hops is heard as tones that come
    // and go ("musical noise"), and makes the spectrogram spiky. The decision-directed
    // estimate keeps it at about 2.15 against 2.0 for the noise itself; with its weight at
    // 0.8 it is 4.2, and without it 8.5.
    for kind in [Noise::White, Noise::Pink] {
        let input = noise(kind, 8.0, -35.0, 32);
        let output = suppress(&input, DEFAULT_ATTENUATION);
        let (before, after) = (spikiness(&input[SECOND..]), spikiness(&output[SECOND..]));
        assert!(before < 2.2, "{kind:?}: the noise itself is {before:.2}");
        assert!(after < 2.6, "{kind:?}: what is left is {after:.2}");
    }
}

#[test]
fn digital_silence_leaves_the_estimate_alone() {
    // A second of zeros first, as a device may give while it starts.
    let mut input = noise(Noise::Pink, 4.0, -35.0, 33);
    input[..SECOND].fill(0.0);
    let output = suppress(&input, DEFAULT_ATTENUATION);
    let from = SECOND + 3 * SECOND / 10;
    let change = db(power(&output[from..]) / power(&input[from..]));
    assert!(
        change < -(DEFAULT_ATTENUATION - 3.0),
        "after zeros: {change:.1} dB"
    );
    // Muted for a while in the middle: the estimate is still right when it comes back.
    for gap in [SECOND / 10, SECOND / 5, SECOND / 2, 2 * SECOND] {
        let mut input = noise(Noise::Pink, 7.0, -35.0, 34);
        input[3 * SECOND..3 * SECOND + gap].fill(0.0);
        let output = suppress(&input, DEFAULT_ATTENUATION);
        let back = 3 * SECOND + gap;
        let (from, to) = (back + SECOND / 50, back + SECOND);
        let change = db(power(&output[from..to]) / power(&input[from..to]));
        assert!(
            change < -(DEFAULT_ATTENUATION - 3.0),
            "after {gap} samples muted: {change:.1} dB"
        );
    }
}

#[test]
fn garbage_does_not_poison_the_estimate() {
    // 10 ms of samples far past full scale, as a driver's garbage could be: finite, but their
    // power would overflow, and even clipped they would teach the estimate a burst of noise.
    let speech = speech(10.0, 35);
    let noise = noise(Noise::Pink, 10.0, -30.0, 36);
    let clean_input = mix(&speech.samples, &noise);
    for at in [SECOND / 10, 5 * SECOND] {
        let mut input = clean_input.clone();
        input[at..at + HOP].fill(1e20);
        input[at + HOP] = 9.0;
        let output = suppress(&input, DEFAULT_ATTENUATION);
        assert!(output.iter().all(|x| x.is_finite() && x.abs() < 1.0));
        // The words right after it, and the pauses once the estimate has started.
        let to = (at + 2 * SECOND).max(3 * SECOND);
        let words = change_in(&clean_input[..to], &output[..to], &speech.words[..to], at);
        let pauses = change_in(&clean_input, &output, &speech.pauses, at.max(SECOND));
        assert!(words > -3.0, "garbage at {at}: words {words:.1} dB");
        assert!(
            pauses < -(DEFAULT_ATTENUATION - 3.0),
            "garbage at {at}: pauses {pauses:.1} dB"
        );
    }
}

#[test]
fn signals_too_small_to_hear_are_silence() {
    // Far below anything audible, where powers would be subnormal and slow.
    for level in [1e-20f32, 1e-30, 1e-39] {
        let input: Vec<f32> = noise(Noise::White, 1.0, 0.0, 37)
            .iter()
            .map(|x| x * level)
            .collect();
        let output = suppress(&input, DEFAULT_ATTENUATION);
        assert!(output.iter().all(|&x| x == 0.0), "{level:e}");
    }
}

#[test]
fn the_gain_is_the_log_spectral_amplitude_one() {
    // ξ/(1+ξ)·exp(½E₁(v)), v = γξ/(1+ξ), with E₁ from its series in f64.
    let e1 = |x: f64| {
        let (mut term, mut sum) = (1.0, 0.0);
        for k in 1..60 {
            term *= -x / f64::from(k);
            sum += term / f64::from(k);
        }
        -std::f64::consts::EULER_GAMMA - x.ln() - sum
    };
    for (prior, posterior) in [
        (1.0f32, 2.0f32),
        (0.1, 1.0),
        (3.0, 0.5),
        (0.01, 20.0),
        (10.0, 0.3),
    ] {
        let ratio = f64::from(prior) / (1.0 + f64::from(prior));
        let want = (ratio * (0.5 * e1(ratio * f64::from(posterior))).exp()).min(1.0);
        let got = f64::from(log_spectral_amplitude(prior, posterior));
        assert!(
            (got - want).abs() < 1e-4,
            "ξ {prior}, γ {posterior}: {got} against {want}"
        );
    }
    // Strong speech: the Wiener gain ξ/(1+ξ).
    assert!((log_spectral_amplitude(10.0, 1e4) - 10.0 / 11.0).abs() < 1e-5);
}

#[test]
fn noise_that_grows_is_followed() {
    let quiet = noise(Noise::Pink, 4.0, -45.0, 8);
    let loud = noise(Noise::Pink, 5.0, -35.0, 9);
    let input = [quiet, loud].concat();
    let output = suppress(&input, DEFAULT_ATTENUATION);
    // Three seconds after the step.
    let from = 7 * SECOND;
    let change = db(power(&output[from..]) / power(&input[from..]));
    assert!(
        change < -(DEFAULT_ATTENUATION - 3.0),
        "{change:.1} dB after growing"
    );
}

#[test]
fn a_word_after_noise_drops_is_heard_whole() {
    let loud = noise(Noise::Pink, 4.0, -30.0, 10);
    let quiet = noise(Noise::Pink, 4.0, -60.0, 11);
    let noise = [loud, quiet].concat();
    let mut speech = speech(8.0, 12);
    // Speech only after the drop, from 4.5 s.
    let start = 4 * SECOND + SECOND / 2;
    speech.samples[..start].fill(0.0);
    speech.words[..start].fill(false);
    let input = mix(&speech.samples, &noise);
    let output = suppress(&input, DEFAULT_ATTENUATION);
    let (_, speech_change) = changes(&input, &output, &speech, start);
    assert!(
        speech_change > -2.0,
        "words {speech_change:.1} dB after the noise dropped"
    );
}

#[test]
fn samples_that_are_not_numbers_are_silence() {
    let mut input = noise(Noise::White, 4.0, -35.0, 13);
    for i in (SECOND..SECOND + 2000).step_by(7) {
        input[i] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][i % 3];
    }
    let output = suppress(&input, DEFAULT_ATTENUATION);
    assert!(output.iter().all(|x| x.is_finite()));
    let input: Vec<f32> = input
        .iter()
        .map(|x| if x.is_finite() { *x } else { 0.0 })
        .collect();
    let from = 3 * SECOND;
    let change = db(power(&output[from..]) / power(&input[from..]));
    assert!(
        change < -(DEFAULT_ATTENUATION - 3.0),
        "{change:.1} dB after bad samples"
    );
}

#[test]
fn loud_input_stays_finite_and_in_scale() {
    // Full-scale noise and a square wave, past what a microphone gives.
    let mut input = noise(Noise::White, 2.0, 0.0, 14);
    for (i, x) in input.iter_mut().enumerate().skip(SECOND) {
        *x = if (i / 40) % 2 == 0 { 1.0 } else { -1.0 };
    }
    let output = suppress(&input, DEFAULT_ATTENUATION);
    // No bin is ever turned up, so nothing comes out much louder than what went in.
    let peak = |samples: &[f32]| samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let (before, after) = (peak(&input), peak(&output));
    assert!(output.iter().all(|x| x.is_finite()));
    assert!(after < 1.5 * before, "peak {before:.2} in, {after:.2} out");
}

#[test]
fn how_it_is_called_does_not_matter() {
    let input = mix(
        &speech(1.0, 15).samples,
        &noise(Noise::Pink, 1.0, -35.0, 16),
    );
    let input = &input[..input.len() / (4 * HOP) * 4 * HOP];
    let mut by_hop = input.to_vec();
    let mut by_frame = input.to_vec();
    let mut at_once = input.to_vec();
    let (mut a, mut b, mut c) = (
        NoiseSuppressor::new(),
        NoiseSuppressor::new(),
        NoiseSuppressor::new(),
    );
    by_hop
        .as_chunks_mut::<HOP>()
        .0
        .iter_mut()
        .for_each(|x| a.process(x));
    by_frame
        .as_chunks_mut::<{ 4 * HOP }>()
        .0
        .iter_mut()
        .for_each(|x| b.process(x));
    c.process(&mut at_once);
    c.process(&mut []);
    assert_eq!(by_hop, by_frame);
    assert_eq!(by_hop, at_once);
}

#[test]
#[should_panic(expected = "multiples of 10 ms")]
fn part_of_a_hop_is_refused() {
    NoiseSuppressor::new().process(&mut [0.0; 100]);
}

#[test]
fn a_reset_starts_over() {
    let first = noise(Noise::Hum, 1.0, -30.0, 17);
    let second = mix(
        &speech(1.0, 18).samples,
        &noise(Noise::White, 1.0, -40.0, 19),
    );
    let mut used = NoiseSuppressor::new();
    used.process(&mut first.clone()[..first.len() / HOP * HOP]);
    used.reset();
    let mut fresh = NoiseSuppressor::new();
    let mut a = second[..second.len() / HOP * HOP].to_vec();
    let mut b = a.clone();
    used.process(&mut a);
    fresh.process(&mut b);
    assert_eq!(a, b);
}

#[test]
fn the_floor_is_kept_in_range() {
    let mut suppressor = NoiseSuppressor::new();
    assert_eq!(suppressor.attenuation(), DEFAULT_ATTENUATION);
    for (asked, got) in [
        (-5.0, 0.0),
        (100.0, MAX_ATTENUATION),
        (f32::NAN, 0.0),
        (12.0, 12.0),
    ] {
        suppressor.set_attenuation(asked);
        assert_eq!(suppressor.attenuation(), got, "{asked}");
    }
}

#[test]
fn the_exponential_integral_is_accurate() {
    // From the series, in f64.
    for (x, want) in [
        (1e-4, 8.633_225_315_9),
        (0.1, 1.822_923_958_419),
        (0.5, 0.559_773_594_776),
        (0.999, 0.219_752_178),
        (1.0, 0.219_383_934_395_5),
        (2.0, 0.048_900_510_708),
        (5.0, 0.001_148_295_591_275),
        (10.0, 4.156_968_929_685e-6),
    ] {
        let got = f64::from(exponential_integral(x as f32));
        assert!(
            (got - want).abs() / want < 2e-4,
            "E1({x}) = {got}, not {want}"
        );
    }
    assert_eq!(exponential_integral(0.0), f32::INFINITY);
    assert_eq!(exponential_integral(50.0), 0.0);
}

/// What the suppressor costs: `cargo test -p duydas-voice --release -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a test"]
fn cost() {
    let input = mix(
        &speech(10.0, 38).samples,
        &noise(Noise::Pink, 10.0, -35.0, 39),
    );
    let mut suppressor = NoiseSuppressor::new();
    let mut times = Vec::new();
    for _ in 0..5 {
        let mut samples = input[..input.len() / HOP * HOP].to_vec();
        for hop in samples.as_chunks_mut::<HOP>().0 {
            let start = std::time::Instant::now();
            suppressor.process(hop);
            times.push(start.elapsed());
        }
    }
    times.sort();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
    eprintln!("per 10 ms: median {:?}, p99 {:?}", at(0.5), at(0.99));
}
