//! Echo cancellation: what the speakers play taken out of what the microphone hears, so that
//! the others in a call do not hear themselves back.
//!
//! The canceller is told what is played ([`EchoCanceller::render`]) and what is captured
//! ([`EchoCanceller::process`]), 10 ms at a time each, and works in three parts:
//!
//! - **The delay is found** between the two: up to [`MAX_DELAY`], which covers what the
//!   playback and capture buffers, the system's mixer and a Bluetooth link add. For each lag,
//!   10 ms apart, it tracks how coherent the captured spectrum is with the played one that
//!   long before, between 200 Hz and 4 kHz; the echo's lag is the most coherent one. Until
//!   a lag stands out, the signal passes unchanged.
//! - **The echo is modelled** by an adaptive filter of [`TAIL`] from 10 ms before that delay,
//!   in the frequency domain: 12 partitions of 10 ms (Soo and Pang's multidelay filter). Its
//!   estimate of the echo is subtracted from the microphone's signal, which adds no delay.
//! - **Two filters** keep near-end speech from undoing what was learned (after Ochiai,
//!   Araseki and Ogihara's two echo path models). The background one adapts by normalized
//!   least mean squares, fast, and drifts while the other side speaks. The foreground one,
//!   whose estimate is taken out, steps in each bin as far as its uncertainty about the echo
//!   path stands against the error (a diagonal frequency-domain Kalman filter, after Enzner
//!   and Vary), so that it hardly moves while the other side speaks. The background is
//!   copied into the foreground once it has taken out clearly more for a quarter of a
//!   second, and set back to the foreground when it takes out far less. If even the
//!   foreground makes the signal louder than it came in, as when the room changes all at
//!   once, its estimate is not taken out until it does better.
//!
//! What the filters cannot model passes: echo later than [`TAIL`], and whatever the speakers
//! or the room add that is not linear. The noise suppressor takes that down too when given the
//! canceller's estimate of the echo ([`EchoCanceller::process_with_estimate`] and
//! [`NoiseSuppressor::process_with_echo`](crate::noise::NoiseSuppressor::process_with_echo)).
//!
//! The delay is found from the lag between the counts of hops played and captured, not from
//! when the calls come, so the two may be called unevenly: played hops may run up to 500 ms
//! ahead, in batches, as long as they come back to their latest at least once a second.
//! Played samples have to reach [`EchoCanceller::render`] before their echo reaches
//! [`EchoCanceller::process`]: playback code should pass on what it gives the device, silence
//! included, as it gives it, and capture code a hop of zeros for each one it knows was lost,
//! which keeps the counts exact. The echo is still followed when audio goes missing unseen,
//! keeping what the filters learned: at once when played hops come later than the delay
//! allows, as after the speakers ran dry; within a few seconds when captured audio was lost.
//! Clock drift between the playback and capture devices is not handled.
//!
//! A captured hop of nothing but zeros, as from a muted microphone, teaches nothing: it would
//! only teach the filters that the echo is gone.

use crate::fft::{Complex, RealFft};
use std::ops::Range;

#[cfg(test)]
mod tests;

/// The sample rate the canceller works at.
pub const RATE: u32 = 48_000;
/// Samples taken at a time: 10 ms.
pub const HOP: usize = 480;
/// The longest delay looked for between a sample played and its echo: 500 ms.
pub const MAX_DELAY: usize = LAGS * HOP;
/// How long an echo the filter models: 120 ms, from 10 ms before the delay found, or from the
/// delay itself when that is the shortest one possible.
pub const TAIL: usize = PARTITIONS * HOP;

const WINDOW: usize = 2 * HOP;
const BINS: usize = HOP + 1;
/// Lags looked at, one per hop.
const LAGS: usize = 50;
const PARTITIONS: usize = 12;
/// Partitions the filter starts before the delay found, for an echo that begins a little
/// earlier than the lag that is most coherent with it.
const HEADROOM: i64 = 1;
/// How far played hops may run ahead of their latest, in hops, with all of the ones an echo
/// can be of still kept: 500 ms. Past that, the oldest lags and partitions are left out.
const AHEAD: i64 = 50;
/// For how many hops in a row played hops have to stay ahead of their latest before lag 0
/// moves down to where they now are: a second.
const LOWER_HOLD: u32 = 100;
/// Spectra of played hops kept: every lag and partition, as far ahead as played hops may
/// run.
const BLOCKS: usize = LAGS + PARTITIONS + AHEAD as usize + 2;

/// The bins the delay is found from: 200 Hz to 4 kHz, where speech has most of its power.
const BAND: Range<usize> = 4..80;
/// How fast the coherence of each lag follows: about 0.5 s of played sound.
const COHERENCE_SMOOTHING: f32 = 0.98;
/// Hops of played sound a lag needs before it can be taken for the delay.
const MIN_SEEN: u32 = 25;
/// The mean coherence over the band a lag needs to be taken for the delay.
const MIN_COHERENCE: f32 = 0.2;
/// How many times more coherent than the delay in use another lag has to be to replace it:
/// with two reflections about as strong, the delay would otherwise go back and forth
/// between them, each time moving the other out of the filters.
const SWITCH_RATIO: f32 = 1.3;

/// The background filter's step.
const STEP: f32 = 1.0;
/// How fast the average played power that also normalizes the step follows: about 0.5 s of
/// played sound.
const POWER_SMOOTHING: f32 = 0.98;
/// What the step's normalization adds to the played power: the power of −60 dBFS noise over
/// the filter, so that the filter does not chase played signals too quiet to echo.
const REGULARIZATION: f32 = PARTITIONS as f32 * WINDOW as f32 * 1e-6;
/// Played power, as a mean square per hop, under which a lag learns nothing: −70 dBFS. The
/// filters learn nothing while the sum of it over their partitions is under it.
const FAR_ACTIVE: f32 = 1e-7;
/// How fast the errors' powers are smoothed for comparing the filters: about 50 ms.
const ERROR_SMOOTHING: f32 = 0.8;
/// The background is copied once its error is under this share of the foreground's for
/// [`COPY_HOLD`] hops in a row, and set back to the foreground when it is over
/// [`RESET_RATIO`] times it.
const COPY_RATIO: f32 = 0.5;
const COPY_HOLD: u32 = 25;
const RESET_RATIO: f32 = 4.0;
/// The foreground's uncertainty about the echo path in a bin, as the variance of a
/// partition's error: at the start, the least it falls to, how much it grows each hop for a
/// path that may drift, and at least what it is after a copy.
const INITIAL_UNCERTAINTY: f32 = 1.0;
const MIN_UNCERTAINTY: f32 = 1e-6;
const DRIFT: f32 = 3e-4;
const COPIED_UNCERTAINTY: f32 = 1e-3;

/// A power below every real one.
const TINY: f32 = 1e-12;
/// As for noise suppression: a hop with a sample past this is garbage, and samples smaller
/// than [`QUIET`] are silence.
const LIMIT: f32 = 8.0;
const QUIET: f32 = 1e-15;

/// An echo canceller for one mono stream at 48 kHz, with one mono stream played.
///
/// It allocates nothing after [`EchoCanceller::new`], and adds no delay.
#[derive(Debug)]
pub struct EchoCanceller {
    fft: RealFft,
    frame: Vec<f32>,
    spectrum: Vec<Complex>,

    /// The last hop played, for the window of the next.
    last_played: Vec<f32>,
    /// Spectra of the last [`BLOCKS`] windows played, each of a hop and the one before it,
    /// by hop number modulo [`BLOCKS`]; and each hop's mean square.
    played: Vec<Complex>,
    played_power: Vec<f32>,
    /// How many hops have been played.
    blocks: i64,

    /// The last hop captured, for the window of the next.
    last_captured: Vec<f32>,
    /// How many hops have been captured.
    hops: i64,
    /// Captured hop t is lined up with played hop t − anchor: the newest one played, or
    /// older. Set at the first hop captured after one is played.
    anchor: Option<i64>,

    estimator: DelayEstimator,
    /// The echo's delay, in hops, as captured hop number minus played hop number.
    delay: Option<i64>,
    /// Partition p of the filters is played hop t − lead − p for captured hop t.
    lead: i64,
    /// Hops in a row in which played hops were ahead of the anchor, and the least they were
    /// ahead by.
    below: u32,
    highest_below: i64,
    /// How far the anchor last moved down, while the delay has not changed since.
    lowered: i64,

    foreground: Vec<Complex>,
    background: Vec<Complex>,
    /// The partition to constrain next.
    constrain: usize,
    /// The power played in each bin over the filter's partitions, as it is now and on
    /// average, which normalize the step.
    far_power: Vec<f32>,
    average_far: Vec<f32>,
    echo: Vec<Complex>,
    /// The window the filters' estimates come out in.
    estimate: Vec<f32>,
    /// This hop as captured, and each filter's error on it.
    mic: Vec<f32>,
    /// The foreground's estimate of the echo in the last hop captured.
    reported: Vec<f32>,
    foreground_error: Vec<f32>,
    background_error: Vec<f32>,
    /// How unsure the foreground is of the echo path in each bin.
    uncertainty: Vec<f32>,
    mic_power: f32,
    foreground_power: f32,
    background_power: f32,
    /// Hops in a row the background has done better.
    better: u32,
    /// How much of the foreground's estimate is being taken out: 1, or 0 while it makes the
    /// signal louder.
    taken: f32,
}

impl Default for EchoCanceller {
    fn default() -> Self {
        Self::new()
    }
}

impl EchoCanceller {
    /// A canceller that has heard nothing yet.
    pub fn new() -> Self {
        EchoCanceller {
            fft: RealFft::new(WINDOW),
            frame: vec![0.0; WINDOW],
            spectrum: vec![Complex::ZERO; BINS],
            last_played: vec![0.0; HOP],
            played: vec![Complex::ZERO; BLOCKS * BINS],
            played_power: vec![0.0; BLOCKS],
            blocks: 0,
            last_captured: vec![0.0; HOP],
            hops: 0,
            anchor: None,
            estimator: DelayEstimator::new(),
            delay: None,
            lead: 0,
            below: 0,
            highest_below: i64::MIN,
            lowered: 0,
            foreground: vec![Complex::ZERO; PARTITIONS * BINS],
            background: vec![Complex::ZERO; PARTITIONS * BINS],
            constrain: 0,
            far_power: vec![0.0; BINS],
            average_far: vec![0.0; BINS],
            echo: vec![Complex::ZERO; BINS],
            estimate: vec![0.0; WINDOW],
            mic: vec![0.0; HOP],
            reported: vec![0.0; HOP],
            foreground_error: vec![0.0; HOP],
            background_error: vec![0.0; HOP],
            uncertainty: vec![INITIAL_UNCERTAINTY; BINS],
            mic_power: 0.0,
            foreground_power: 0.0,
            background_power: 0.0,
            better: 0,
            taken: 1.0,
        }
    }

    /// Forgets everything heard, as for a new call, without allocating.
    pub fn reset(&mut self) {
        // Every field is named, so that one added later cannot be left out.
        let EchoCanceller {
            fft: _,
            frame,
            spectrum,
            last_played,
            played,
            played_power,
            blocks,
            last_captured,
            hops,
            anchor,
            estimator,
            delay,
            lead,
            below,
            highest_below,
            lowered,
            foreground,
            background,
            constrain,
            far_power,
            average_far,
            echo,
            estimate,
            mic,
            reported,
            foreground_error,
            background_error,
            uncertainty,
            mic_power,
            foreground_power,
            background_power,
            better,
            taken,
        } = self;
        for v in [
            frame,
            last_played,
            played_power,
            last_captured,
            far_power,
            average_far,
            estimate,
            mic,
            reported,
            foreground_error,
            background_error,
        ] {
            v.fill(0.0);
        }
        for v in [spectrum, played, foreground, background, echo] {
            v.fill(Complex::ZERO);
        }
        uncertainty.fill(INITIAL_UNCERTAINTY);
        estimator.reset();
        (*blocks, *hops, *lead, *constrain) = (0, 0, 0, 0);
        (*better, *below, *highest_below, *lowered) = (0, 0, i64::MIN, 0);
        (*anchor, *delay) = (None, None);
        (*mic_power, *foreground_power, *background_power) = (0.0, 0.0, 0.0);
        *taken = 1.0;
    }

    /// Takes in what the speakers are given to play, in multiples of 10 ms, before its echo
    /// can be captured. A 10 ms hop with a sample that is not finite or past ±8 counts as
    /// silence, as do samples under 10⁻¹⁵.
    ///
    /// # Panics
    ///
    /// If `samples` is not a multiple of [`HOP`] long.
    pub fn render(&mut self, samples: &[f32]) {
        assert!(
            samples.len().is_multiple_of(HOP),
            "echo cancellation takes multiples of 10 ms, not {} samples",
            samples.len()
        );
        for hop in samples.as_chunks::<HOP>().0 {
            self.play(hop);
        }
    }

    /// Takes the echo out of what the microphone captured, in place, in multiples of 10 ms.
    /// A 10 ms hop with a sample that is not finite or past ±8 comes out as silence, and
    /// samples under 10⁻¹⁵ are silence.
    ///
    /// # Panics
    ///
    /// If `samples` is not a multiple of [`HOP`] long.
    pub fn process(&mut self, samples: &mut [f32]) {
        assert!(
            samples.len().is_multiple_of(HOP),
            "echo cancellation takes multiples of 10 ms, not {} samples",
            samples.len()
        );
        for hop in samples.as_chunks_mut::<HOP>().0 {
            self.capture(hop);
        }
    }

    /// As [`EchoCanceller::process`], and writes into `echo` the canceller's estimate of the
    /// echo in what was captured, for the residual echo suppressor after it
    /// ([`NoiseSuppressor::process_with_echo`](crate::noise::NoiseSuppressor::process_with_echo)).
    /// That is what was taken out of `samples`, except where taking it out would have made
    /// them louder; zeros until the delay is found, and for muted or garbage hops.
    ///
    /// # Panics
    ///
    /// If `samples` is not a multiple of [`HOP`] long, or `echo` is not as long as it.
    pub fn process_with_estimate(&mut self, samples: &mut [f32], echo: &mut [f32]) {
        assert!(
            samples.len().is_multiple_of(HOP),
            "echo cancellation takes multiples of 10 ms, not {} samples",
            samples.len()
        );
        assert_eq!(
            echo.len(),
            samples.len(),
            "the echo estimate has to be as long as the samples"
        );
        for (hop, echo) in samples
            .as_chunks_mut::<HOP>()
            .0
            .iter_mut()
            .zip(echo.as_chunks_mut::<HOP>().0)
        {
            self.capture(hop);
            echo.copy_from_slice(&self.reported);
        }
    }

    fn play(&mut self, samples: &[f32; HOP]) {
        let garbage = is_garbage(samples);
        let (previous, current) = self.frame.split_at_mut(HOP);
        previous.copy_from_slice(&self.last_played);
        for (to, &x) in current.iter_mut().zip(samples) {
            *to = clean(x, garbage);
        }
        self.last_played.copy_from_slice(current);
        let slot = self.blocks.rem_euclid(BLOCKS as i64) as usize;
        self.played_power[slot] = mean_square(current);
        self.fft.forward(
            &self.frame,
            &mut self.played[slot * BINS..(slot + 1) * BINS],
        );
        self.blocks += 1;
    }

    fn capture(&mut self, samples: &mut [f32; HOP]) {
        let t = self.hops;
        self.hops += 1;
        self.reported.fill(0.0);
        let garbage = is_garbage(samples);
        for x in samples.iter_mut() {
            *x = clean(*x, garbage);
        }
        // A muted microphone, or garbage, says nothing about the echo: learning from it
        // would teach the filters that the echo is gone, and let the estimates decay into
        // subnormal numbers.
        if samples.iter().all(|&x| x == 0.0) {
            self.last_captured.fill(0.0);
            return;
        }
        let newest = self.blocks - 1;
        if newest < 0 {
            self.last_captured.copy_from_slice(samples.as_slice());
            return;
        }
        self.line_up(t - newest);
        let (previous, current) = self.frame.split_at_mut(HOP);
        previous.copy_from_slice(&self.last_captured);
        current.copy_from_slice(samples);
        // The next window starts with this hop as captured, not as it comes out: the delay
        // is found from what the microphone heard.
        self.last_captured.copy_from_slice(samples.as_slice());
        self.fft.forward(&self.frame, &mut self.spectrum);
        let anchor = self.anchor.unwrap_or_default();
        let (played, power, blocks) = (&self.played, &self.played_power, self.blocks);
        let found = self.estimator.update(
            &self.spectrum,
            |lag| {
                slot(blocks, t - anchor - lag as i64)
                    .map(|slot| (&played[slot * BINS..(slot + 1) * BINS], power[slot]))
            },
            self.delay.map(|delay| (delay - anchor) as usize),
        );
        if let Some(lag) = found {
            self.set_delay(anchor + lag as i64);
        }
        if self.delay.is_some() {
            self.cancel(t, samples);
        }
    }

    /// Keeps captured hops lined up with played ones: `offset` is this captured hop's number
    /// minus the newest played hop's.
    ///
    /// The anchor puts lag 0 at the newest played hop at its latest, since nothing newer
    /// can have been heard yet: the delay is at least the offset. Played hops that run
    /// ahead of that, as in batches, change nothing.
    ///
    /// Played hops that come later than the delay allows mean that the echo has moved, as
    /// when the speakers ran dry: the anchor, the delay and the filters move up by as much,
    /// and what was learned at each lag stays valid. Played hops that come later than the
    /// anchor but not than the delay, as when captured hops come in a burst, move nothing.
    /// Before a delay is found, the anchor just moves up to them.
    ///
    /// Played hops that stay ahead of the anchor for [`LOWER_HOLD`] captured hops in a row
    /// may mean that captured audio was lost unseen, or only that playback now runs further
    /// ahead. The anchor moves down to the latest they have been since, so that a delay
    /// below the old lag 0 can be found, but the delay and the filters stay; [`set_delay`]
    /// moves them down if the delay is then found as far below.
    ///
    /// [`set_delay`]: Self::set_delay
    fn line_up(&mut self, offset: i64) {
        let Some(anchor) = self.anchor else {
            self.anchor = Some(offset);
            return;
        };
        if offset >= anchor {
            self.below = 0;
            self.highest_below = i64::MIN;
        }
        if offset > anchor {
            match &mut self.delay {
                Some(delay) if *delay >= offset => {}
                Some(delay) => {
                    *delay += offset - anchor;
                    self.lead += offset - anchor;
                    self.anchor = Some(offset);
                    self.lowered = 0;
                }
                None => {
                    self.estimator.shift(offset - anchor);
                    self.anchor = Some(offset);
                }
            }
            return;
        }
        if offset == anchor {
            return;
        }
        self.below += 1;
        self.highest_below = self.highest_below.max(offset);
        if self.below < LOWER_HOLD {
            return;
        }
        // The delay in use has to stay among the lags looked at.
        let lower = match self.delay {
            Some(delay) => self.highest_below.max(delay - (LAGS as i64 - 1)),
            None => self.highest_below,
        };
        self.anchor = Some(lower);
        self.below = 0;
        self.highest_below = i64::MIN;
        self.estimator.shift(lower - anchor);
        if self.delay.is_some() {
            self.lowered = anchor - lower;
        }
    }

    fn set_delay(&mut self, delay: i64) {
        // The anchor moved down, and the echo is found as far below where it was: captured
        // audio was lost unseen. The echo of each played hop has moved by as much, so the
        // filters move with the delay, and keep what they learned.
        if self.lowered > 0 && self.delay == Some(delay + self.lowered) {
            self.lead -= self.lowered;
            self.lowered = 0;
            self.delay = Some(delay);
            return;
        }
        self.lowered = 0;
        let anchor = self.anchor.unwrap_or_default();
        let lead = (delay - HEADROOM).max(anchor);
        if self.delay.is_none() {
            self.lead = lead;
        } else {
            self.move_filters(lead);
        }
        self.delay = Some(delay);
    }

    /// Moves the filters to start at `lead`, keeping each partition's coefficients with the
    /// played hop it models.
    fn move_filters(&mut self, lead: i64) {
        let by = lead - self.lead;
        self.lead = lead;
        shift(&mut self.foreground, by);
        shift(&mut self.background, by);
    }

    /// Subtracts the foreground's estimate of the echo from captured hop `t`, and adapts
    /// both filters.
    fn cancel(&mut self, t: i64, samples: &mut [f32; HOP]) {
        let slots: [Option<usize>; PARTITIONS] =
            std::array::from_fn(|p| slot(self.blocks, t - self.lead - p as i64));
        let far: f32 = slots
            .iter()
            .flatten()
            .map(|&slot| self.played_power[slot])
            .sum();
        let active = far > FAR_ACTIVE;

        self.mic.copy_from_slice(samples);
        self.filter(&slots, Path::Foreground);
        self.reported.copy_from_slice(&self.estimate[HOP..]);
        for ((error, x), y) in self
            .foreground_error
            .iter_mut()
            .zip(&self.mic)
            .zip(&self.estimate[HOP..])
        {
            *error = x - y;
        }
        self.filter(&slots, Path::Background);
        for ((error, x), y) in self
            .background_error
            .iter_mut()
            .zip(&self.mic)
            .zip(&self.estimate[HOP..])
        {
            *error = x - y;
        }
        // An estimate that makes the signal louder than it came in, as when the room changed
        // all at once, is not taken out: judged over the last few hops, or over this one when
        // it doubles its power. Over a hop alone, near-end speech and echo that partly cancel
        // would switch it off at random. Crossfaded over the hop, so that switching does not
        // click.
        let from = self.taken;
        let louder = mean_square(&self.foreground_error) > 2.0 * mean_square(&self.mic)
            || self.foreground_power > self.mic_power;
        let to = if louder { 0.0 } else { 1.0 };
        for (n, (out, (x, e))) in samples
            .iter_mut()
            .zip(self.mic.iter().zip(&self.foreground_error))
            .enumerate()
        {
            let taken = from + (to - from) * (n + 1) as f32 / HOP as f32;
            *out = x - taken * (x - e);
        }
        self.taken = to;
        if !active {
            return;
        }

        let smooth =
            |old: f32, new: f32| (ERROR_SMOOTHING * old + (1.0 - ERROR_SMOOTHING) * new).max(TINY);
        self.mic_power = smooth(self.mic_power, mean_square(&self.mic));
        self.foreground_power = smooth(self.foreground_power, mean_square(&self.foreground_error));
        self.background_power = smooth(self.background_power, mean_square(&self.background_error));
        if self.background_power < COPY_RATIO * self.foreground_power {
            self.better += 1;
        } else {
            self.better = 0;
        }
        if self.better >= COPY_HOLD {
            self.foreground.copy_from_slice(&self.background);
            self.foreground_power = self.background_power;
            for p in &mut self.uncertainty {
                *p = p.max(COPIED_UNCERTAINTY);
            }
            self.better = 0;
        } else if self.background_power > RESET_RATIO * self.foreground_power {
            self.background.copy_from_slice(&self.foreground);
            self.background_power = self.foreground_power;
        }

        self.far_power.fill(0.0);
        for slot in slots.iter().flatten() {
            let x = &self.played[slot * BINS..(slot + 1) * BINS];
            for (power, x) in self.far_power.iter_mut().zip(x) {
                *power += x.norm();
            }
        }
        self.adapt_foreground(&slots);
        self.adapt_background(&slots);
        self.constrain = (self.constrain + 1) % PARTITIONS;
    }

    /// The filter's estimate of the echo, into the second half of `estimate`.
    fn filter(&mut self, slots: &[Option<usize>; PARTITIONS], path: Path) {
        let filter = match path {
            Path::Foreground => &self.foreground,
            Path::Background => &self.background,
        };
        self.echo.fill(Complex::ZERO);
        for (p, slot) in slots.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let x = &self.played[slot * BINS..(slot + 1) * BINS];
            let w = &filter[p * BINS..(p + 1) * BINS];
            for ((echo, &x), &w) in self.echo.iter_mut().zip(x).zip(w) {
                *echo = *echo + w * x;
            }
        }
        self.fft.inverse(&self.echo, &mut self.estimate);
    }

    /// The spectrum of an error, as it comes out of the second half of a window, into
    /// `spectrum`.
    fn error_spectrum(&mut self, path: Path) {
        let error = match path {
            Path::Foreground => &self.foreground_error,
            Path::Background => &self.background_error,
        };
        let (zeros, second) = self.frame.split_at_mut(HOP);
        zeros.fill(0.0);
        second.copy_from_slice(error);
        self.fft.forward(&self.frame, &mut self.spectrum);
    }

    /// One step of the foreground: in each bin, as far as its uncertainty about the echo
    /// path stands against the error, which holds near-end speech and noise as well as echo
    /// (a diagonal frequency-domain Kalman filter, after Enzner and Vary). Where the error
    /// is mostly echo the step is about half a normalized one; while the other side speaks,
    /// it is small.
    fn adapt_foreground(&mut self, slots: &[Option<usize>; PARTITIONS]) {
        self.error_spectrum(Path::Foreground);
        for ((e, &power), p) in self
            .spectrum
            .iter_mut()
            .zip(&self.far_power)
            .zip(&mut self.uncertainty)
        {
            // The error's spectrum covers half a window: twice its power is on the scale of
            // the played power over whole windows.
            let step = *p / (*p * power + 2.0 * e.norm() + REGULARIZATION);
            *e = e.scale(step);
            *p = (*p * (1.0 - 0.5 * step * power) + DRIFT)
                .clamp(MIN_UNCERTAINTY, INITIAL_UNCERTAINTY);
        }
        self.step(slots, Path::Foreground);
    }

    /// One step of the background: normalized least mean squares in each bin, over the
    /// power played across the filter's partitions.
    fn adapt_background(&mut self, slots: &[Option<usize>; PARTITIONS]) {
        self.error_spectrum(Path::Background);
        // The power now alone lets a bin whose signal dips for a hop take a step far too
        // large; its average alone, one too large at an onset.
        for ((e, &power), average) in self
            .spectrum
            .iter_mut()
            .zip(&self.far_power)
            .zip(&mut self.average_far)
        {
            *average = POWER_SMOOTHING * *average + (1.0 - POWER_SMOOTHING) * power;
            *e = e.scale(STEP / (power.max(*average) + REGULARIZATION));
        }
        self.step(slots, Path::Background);
    }

    /// Adds each partition's played spectrum, conjugated, times the scaled error in
    /// `spectrum` to the filter; then keeps one partition to a filter of a hop's length, so
    /// that what the others learn in between does not wrap around the window.
    fn step(&mut self, slots: &[Option<usize>; PARTITIONS], path: Path) {
        let filter = match path {
            Path::Foreground => &mut self.foreground,
            Path::Background => &mut self.background,
        };
        for (p, slot) in slots.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let x = &self.played[slot * BINS..(slot + 1) * BINS];
            let w = &mut filter[p * BINS..(p + 1) * BINS];
            for ((w, x), e) in w.iter_mut().zip(x).zip(&self.spectrum) {
                *w = *w + x.conj() * *e;
            }
        }
        let p = self.constrain;
        let w = &mut filter[p * BINS..(p + 1) * BINS];
        self.fft.inverse(w, &mut self.frame);
        self.frame[HOP..].fill(0.0);
        self.fft.forward(&self.frame, w);
    }
}

#[derive(Clone, Copy)]
enum Path {
    Foreground,
    Background,
}

/// Finds the echo's lag from how coherent the captured spectrum is with each played one.
#[derive(Debug)]
struct DelayEstimator {
    /// For each lag and bin of [`BAND`]: the smoothed cross spectrum of played and captured,
    /// and their smoothed powers, from the hops in which something was played at that lag.
    cross: Vec<Complex>,
    far: Vec<f32>,
    near: Vec<f32>,
    seen: Vec<u32>,
}

const WIDTH: usize = BAND.end - BAND.start;

impl DelayEstimator {
    fn new() -> Self {
        DelayEstimator {
            cross: vec![Complex::ZERO; LAGS * WIDTH],
            far: vec![0.0; LAGS * WIDTH],
            near: vec![0.0; LAGS * WIDTH],
            seen: vec![0; LAGS],
        }
    }

    fn reset(&mut self) {
        self.cross.fill(Complex::ZERO);
        self.far.fill(0.0);
        self.near.fill(0.0);
        self.seen.fill(0);
    }

    /// Learns from a captured spectrum, given the played hop and its mean square at each lag;
    /// returns a lag to take for the delay, if one now should replace `current`.
    fn update<'a>(
        &mut self,
        captured: &[Complex],
        played: impl Fn(usize) -> Option<(&'a [Complex], f32)>,
        current: Option<usize>,
    ) -> Option<usize> {
        let a = COHERENCE_SMOOTHING;
        let captured = &captured[BAND];
        for lag in 0..LAGS {
            let Some((spectrum, power)) = played(lag) else {
                continue;
            };
            if power <= FAR_ACTIVE {
                continue;
            }
            let range = lag * WIDTH..(lag + 1) * WIDTH;
            for (((cross, far), near), (x, d)) in self.cross[range.clone()]
                .iter_mut()
                .zip(&mut self.far[range.clone()])
                .zip(&mut self.near[range])
                .zip(spectrum[BAND].iter().zip(captured))
            {
                *cross = cross.scale(a) + (x.conj() * *d).scale(1.0 - a);
                *far = a * *far + (1.0 - a) * x.norm();
                *near = a * *near + (1.0 - a) * d.norm();
            }
            self.seen[lag] = self.seen[lag].saturating_add(1);
        }
        let (best, coherence) = (0..LAGS)
            .filter(|&lag| self.seen[lag] >= MIN_SEEN)
            .map(|lag| (lag, self.coherence(lag)))
            .fold(None, |best: Option<(usize, f32)>, (lag, c)| match best {
                Some((_, b)) if b >= c => best,
                _ => Some((lag, c)),
            })?;
        let wins = current.is_none_or(|current| coherence > SWITCH_RATIO * self.coherence(current));
        (coherence >= MIN_COHERENCE && Some(best) != current && wins).then_some(best)
    }

    /// The mean over [`BAND`] of the magnitude-squared coherence at `lag`.
    fn coherence(&self, lag: usize) -> f32 {
        let range = lag * WIDTH..(lag + 1) * WIDTH;
        self.cross[range.clone()]
            .iter()
            .zip(&self.far[range.clone()])
            .zip(&self.near[range])
            .map(|((c, f), n)| c.norm() / (f * n + TINY))
            .sum::<f32>()
            / WIDTH as f32
    }

    /// Moves what was learned for lag ℓ to lag ℓ − `by`, when the anchor moves by `by`.
    fn shift(&mut self, by: i64) {
        let n = (by.unsigned_abs() as usize).min(LAGS);
        fn slide<T: Copy + Default>(v: &mut [T], by: i64, n: usize, width: usize) {
            let len = v.len();
            if by > 0 {
                v.copy_within(n * width.., 0);
                v[len - n * width..].fill(T::default());
            } else if by < 0 {
                v.copy_within(..len - n * width, n * width);
                v[..n * width].fill(T::default());
            }
        }
        slide(&mut self.cross, by, n, WIDTH);
        slide(&mut self.far, by, n, WIDTH);
        slide(&mut self.near, by, n, WIDTH);
        slide(&mut self.seen, by, n, 1);
    }
}

/// Moves a filter's partitions `by` towards its start, partition p taking p + `by`'s
/// coefficients, and clears those that have none.
fn shift(filter: &mut [Complex], by: i64) {
    let n = (by.unsigned_abs() as usize).min(PARTITIONS) * BINS;
    let len = filter.len();
    if by > 0 {
        filter.copy_within(n.., 0);
        filter[len - n..].fill(Complex::ZERO);
    } else if by < 0 {
        filter.copy_within(..len - n, n);
        filter[..n].fill(Complex::ZERO);
    }
}

/// Where played hop `block` is kept, of the `blocks` played so far, if it still is.
fn slot(blocks: i64, block: i64) -> Option<usize> {
    (block >= 0 && block < blocks && block > blocks - 1 - BLOCKS as i64)
        .then(|| block.rem_euclid(BLOCKS as i64) as usize)
}

fn is_garbage(samples: &[f32]) -> bool {
    samples.iter().any(|x| !x.is_finite() || x.abs() > LIMIT)
}

fn clean(x: f32, garbage: bool) -> f32 {
    if garbage || x.abs() < QUIET { 0.0 } else { x }
}

fn mean_square(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32
}
