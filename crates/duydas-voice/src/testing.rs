//! What the tests share: a seeded generator, and simulated speech and noise for the audio
//! processing.

use std::f32::consts::TAU;

/// The sample rate the simulated signals are made at.
const RATE: u32 = 48_000;
/// One second of samples.
pub(crate) const SECOND: usize = RATE as usize;

/// SplitMix64: seeded, so that every run is the same.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `data` with a few bytes changed, and perhaps cut short or run on.
    pub(crate) fn mutate(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        for _ in 0..1 + self.next() % 4 {
            if out.is_empty() {
                break;
            }
            let at = (self.next() % out.len() as u64) as usize;
            out[at] = self.next() as u8;
        }
        match self.next() % 4 {
            0 => out.truncate((self.next() % (out.len() as u64 + 1)) as usize),
            1 => out.extend((0..self.next() % 16).map(|_| self.next() as u8)),
            _ => {}
        }
        out
    }
}

/// Simulated speech: words of 200 to 450 ms, apart by 80 to 350 ms, voiced with a wandering
/// pitch and a vowel per syllable, some starting with a hiss like an "s". About −20 dBFS
/// while it speaks.
pub(crate) fn speech(seconds: f32, seed: u64) -> Speech {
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

pub(crate) struct Speech {
    pub(crate) samples: Vec<f32>,
    /// Where a word is under way, past its fade in and before its fade out.
    pub(crate) words: Vec<bool>,
    /// Where nothing of a word can be heard.
    pub(crate) pauses: Vec<bool>,
    /// The first 40 ms of each word, fade in included.
    pub(crate) onsets: Vec<bool>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Noise {
    White,
    /// Falling 3 dB an octave (Paul Kellet's filter).
    Pink,
    /// 50 Hz mains and its harmonics, over a little hiss.
    Hum,
}

/// `seconds` of noise at about `db` dBFS.
pub(crate) fn noise(kind: Noise, seconds: f32, db: f32, seed: u64) -> Vec<f32> {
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

pub(crate) fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

pub(crate) fn db(power_ratio: f32) -> f32 {
    10.0 * power_ratio.log10()
}

pub(crate) fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32
}

pub(crate) fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}
