//! Chirps, and how long after each one it is heard again: once straight from the device, and
//! once more after the call carried it. The time between the two is the mouth-to-ear latency,
//! whatever the device and the listener add, as both come the same way.

use std::f32::consts::TAU;
use std::ops::Range;
use std::time::Duration;

const RATE: usize = 48_000;
/// A chirp lasts 60 ms.
const LENGTH: usize = RATE * 60 / 1000;
/// Chirps come every 1,007 ms, so that they fall on every part of the call's 20 ms frames.
const PERIOD: usize = RATE * 1007 / 1000;
/// The search works on every fourth sample's average, at 12 kHz: the chirp ends at 3 kHz.
const STEP: usize = 4;
/// The same in steps: a period, a millisecond, and the longest a call is given.
const EVERY: usize = PERIOD / STEP;
const MS: usize = RATE / STEP / 1000;
const LATEST: usize = 700 * MS;
/// A chirp is heard where the sound is this many times more like it than it is on average
/// around. Noise alone comes to 4 or 5 times among this many places.
const CLEAR: f32 = 6.0;
/// One that the call brought is at least this loud against the one before it: less is what a
/// chirp has in common with itself a little later.
const LEAST: f32 = 0.003;

/// 60 ms from 500 Hz to 3 kHz, which speech and the codec have in common, fading in and out.
fn chirp() -> Vec<f32> {
    let seconds = LENGTH as f32 / RATE as f32;
    (0..LENGTH)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let phase = TAU * (500.0 * t + 2500.0 * t * t / (2.0 * seconds));
            let fade = 0.5 - 0.5 * (TAU * i as f32 / LENGTH as f32).cos();
            fade * phase.sin()
        })
        .collect()
}

/// Plays chirps.
pub(crate) struct Chirps {
    chirp: Vec<f32>,
    period: usize,
    at: usize,
}

impl Chirps {
    /// Chirps as loud as `level`, from 0 to 1. The first comes after a period.
    pub(crate) fn new(level: f32) -> Self {
        Self::from(level, LENGTH)
    }

    /// The same from this sample on, where the first chirp starts at 0.
    pub(crate) fn from(level: f32, at: usize) -> Self {
        Self {
            chirp: chirp().iter().map(|sample| level * sample).collect(),
            period: PERIOD,
            at: at % PERIOD,
        }
    }

    /// Chirps one after another, without a pause: these cannot be timed.
    pub(crate) fn unbroken(level: f32) -> Self {
        Self {
            period: LENGTH,
            at: 0,
            ..Self::new(level)
        }
    }

    /// Adds the next of them to `out`, and says whether one starts in it.
    pub(crate) fn add_to(&mut self, out: &mut [f32]) -> bool {
        let mut starts = false;
        for sample in out {
            starts |= self.at == 0;
            *sample += self.chirp.get(self.at).copied().unwrap_or(0.0);
            self.at = (self.at + 1) % self.period;
        }
        starts
    }
}

/// Where a chirp was heard, in steps, and how loud: 1 for one at full level.
#[derive(Clone, Copy)]
struct Found {
    at: usize,
    level: f32,
}

/// What was heard, ready to be searched.
pub(crate) struct Heard {
    sound: Vec<f32>,
    chirp: Vec<f32>,
    energy: f32,
}

impl Heard {
    pub(crate) fn new(samples: &[f32]) -> Self {
        let slower = |samples: &[f32]| -> Vec<f32> {
            let (pieces, _) = samples.as_chunks::<STEP>();
            pieces
                .iter()
                .map(|piece| piece.iter().sum::<f32>() / STEP as f32)
                .collect()
        };
        let chirp = slower(&chirp());
        Self {
            sound: slower(samples),
            energy: chirp.iter().map(|sample| sample * sample).sum(),
            chirp,
        }
    }

    /// The loudest chirp that starts in `range`, if one stands out, and by how many times.
    fn best(&self, range: Range<usize>) -> Option<(Found, f32)> {
        let last = (self.sound.len() + 1).checked_sub(self.chirp.len())?;
        let alike: Vec<f32> = (range.start..range.end.min(last))
            .map(|at| {
                let pairs = self.sound[at..].iter().zip(&self.chirp);
                pairs.map(|(a, b)| a * b).sum::<f32>().abs()
            })
            .collect();
        let (at, most) = alike.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        let average = (alike.iter().map(|x| x * x).sum::<f32>() / alike.len() as f32).sqrt();
        let found = Found {
            at: range.start + at,
            level: most / self.energy,
        };
        (average > 0.0).then(|| (found, most / average))
    }

    fn find(&self, range: Range<usize>) -> Option<Found> {
        self.best(range)
            .filter(|(_, clear)| *clear > CLEAR)
            .map(|(found, _)| found)
    }

    /// Where each chirp was heard first, which is where it is loudest: one that came through a
    /// call has to be quieter. The way there may lose some, and move the others.
    fn first(&self) -> Vec<Found> {
        let mut found = Vec::new();
        let mut from = 0;
        while from + EVERY <= self.sound.len() {
            match self.find(from..from + EVERY) {
                Some(chirp) => {
                    from = chirp.at + EVERY / 2;
                    found.push(chirp);
                }
                None => from += EVERY,
            }
        }
        found
    }

    /// The samples at which the chirps were first heard.
    pub(crate) fn starts(&self) -> Vec<usize> {
        self.first().iter().map(|chirp| chirp.at * STEP).collect()
    }

    /// How loud the chirps came, on average.
    pub(crate) fn level(&self) -> Option<f32> {
        let found = self.first();
        (!found.is_empty())
            .then(|| found.iter().map(|chirp| chirp.level).sum::<f32>() / found.len() as f32)
    }

    /// How long after each chirp the call brought it again, from `least` to 700 ms, or `None`
    /// for one it did not bring.
    ///
    /// A room echoes each chirp, less and less. What is loudest before `least` is that echo, and
    /// not the call: `least` has to be too soon for any call. One that came fainter than that echo
    /// is missed.
    pub(crate) fn latencies(&self, least: Duration) -> Vec<Option<Duration>> {
        let least = least.as_millis() as usize * MS;
        self.first()
            .iter()
            .filter(|chirp| chirp.at + LATEST + self.chirp.len() < self.sound.len())
            .map(|direct| {
                let again = self
                    .find(direct.at + least - 10 * MS..direct.at + LATEST)
                    .filter(|again| again.at >= direct.at + least)
                    .filter(|again| again.level > LEAST * direct.level)?;
                let steps = (again.at - direct.at) as f64;
                Some(Duration::from_secs_f64(steps * STEP as f64 / RATE as f64))
            })
            .collect()
    }

    /// How many chirps there are to be heard twice, wherever the first of them is.
    pub(crate) fn expected(&self) -> usize {
        self.sound.len().saturating_sub(LATEST + self.chirp.len()) / EVERY
    }
}
