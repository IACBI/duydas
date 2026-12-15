//! Noise suppression: steady background noise (fans, hum, hiss, traffic) taken out of the
//! microphone's signal, speech left in.
//!
//! The signal is cut into 20 ms windows, 10 ms apart, and each window's spectrum is turned
//! down where it holds noise rather than speech:
//!
//! - **The noise is estimated** by minima-controlled recursive averaging (MCRA; Cohen and
//!   Berdugo, 2002). Each frequency's power is smoothed, and its minimum over about a second is
//!   tracked. Where the power stands well above that minimum, speech is likely, and the noise
//!   estimate holds still; elsewhere it follows the power.
//! - **The gain** is the optimally-modified log-spectral amplitude estimator (OM-LSA; Cohen and
//!   Berdugo, 2001): Ephraim and Malah's log-spectral amplitude gain where speech is likely,
//!   the floor where it is not, weighted by how likely it is. The a priori SNR the gain needs
//!   comes from the decision-directed estimate, which keeps the residual noise from twinkling
//!   ("musical noise").
//! - **The floor** is the most any frequency is turned down: [`NoiseSuppressor::attenuation`].
//!   Noise does not vanish, it gets quieter, which sounds natural and keeps speech that the
//!   estimate mistook for noise.
//!
//! Below 75 Hz, where no voice reaches, everything is turned down to the floor.
//!
//! The input is made safe first. A hop with a sample that is not finite or is past ±8 (18 dB
//! over full scale) is garbage, and taken as silence whole; samples too small to matter (under
//! 10⁻¹⁵, where floats turn slow) are silence too. Windows that hold silence, as at the start
//! of a stream, while a device is muted, or around garbage, leave the estimate as it was.
//!
//! The estimate needs about 100 ms of sound to start: until then the signal passes unchanged,
//! so that a word at the very start is not taken for noise.
//!
//! Noise that comes and goes faster than the estimate can follow, such as other people talking
//! or keys typed, is left mostly as it was.

use crate::fft::{Complex, RealFft};

#[cfg(test)]
mod tests;

/// The sample rate the suppressor works at.
pub const RATE: u32 = 48_000;
/// Samples taken at a time: 10 ms.
pub const HOP: usize = 480;
/// What the suppressor delays the signal by, in samples: the overlap of its windows, 10 ms.
pub const DELAY: usize = HOP;

const WINDOW: usize = 2 * HOP;
const BINS: usize = WINDOW / 2 + 1;

/// The power smoothing over time and the noise estimate's smoothing (Cohen and Berdugo's α_s
/// and α_d, unchanged).
const SMOOTHING: f32 = 0.8;
const NOISE_SMOOTHING: f32 = 0.95;
/// Hops at the start in which the noise estimate is the mean power, no minimum is tracked yet,
/// and the signal passes unchanged. A minimum taken before the smoothing settles is too low,
/// and makes noise look like speech for seconds; a gain from an estimate that may still be a
/// word's power would cut that word.
const WARMUP: u64 = 10;
/// How many hops the minimum is tracked over before it starts again: one second.
const MINIMUM_SPAN: u64 = 100;
/// Power this many times the minimum counts as speech, and how fast the likelihood of speech
/// follows that (δ and α_p).
const SPEECH_RATIO: f32 = 5.0;
const PRESENCE_SMOOTHING: f32 = 0.2;
/// The decision-directed estimate's weight on the last hop, and the lowest a priori SNR it
/// gives, −25 dB.
const DECISION: f32 = 0.95;
const MIN_PRIOR: f32 = 0.003_162_3;
/// The most likely speech is ever thought to be absent, so that a sudden word is heard.
const MAX_ABSENCE: f32 = 0.95;
/// A power below every real one, so that silence does not divide by zero.
const TINY: f32 = 1e-12;
/// The largest sample a microphone's signal can hold, with room for gain past full scale: a
/// hop with a larger one is garbage.
const LIMIT: f32 = 8.0;
/// Samples smaller than this are silence: below it, powers would be subnormal, which many
/// CPUs handle a hundred times slower.
const QUIET: f32 = 1e-15;
/// Bins below 75 Hz, where speech has nothing (the lowest voices start near 85 Hz): they hold
/// only rumble and hum, always turned down to the floor.
const BELOW_SPEECH: usize = 2;

/// The default floor, in dB.
pub const DEFAULT_ATTENUATION: f32 = 18.0;
/// The deepest floor allowed, in dB.
pub const MAX_ATTENUATION: f32 = 40.0;

/// A noise suppressor for one mono stream at 48 kHz.
///
/// [`NoiseSuppressor::process`] takes the signal in place, in multiples of 10 ms, and gives it
/// back [`DELAY`] samples later. It allocates nothing after [`NoiseSuppressor::new`].
#[derive(Debug)]
pub struct NoiseSuppressor {
    fft: RealFft,
    /// sin(πn/WINDOW): the square root of a Hann window, for analysis and again for synthesis,
    /// so that windows half overlapped add up to one.
    window: Vec<f32>,
    /// The last window of input.
    input: Vec<f32>,
    /// The second half of the last window of output, waiting for the next window's first.
    overlap: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Complex>,
    power: Vec<f32>,
    bins: Vec<Bin>,
    /// How many windows the estimate has learned from; none yet means it has not started.
    updates: u64,
    /// Whether the last hop was digital silence, so the window now straddles it.
    last_silent: bool,
    floor: f32,
    attenuation: f32,
}

/// What the suppressor tracks for one frequency.
#[derive(Clone, Copy, Debug, Default)]
struct Bin {
    /// Power smoothed over frequency and time.
    smoothed: f32,
    /// Its minimum since the span started, and over the span before.
    minimum: f32,
    running_minimum: f32,
    /// How likely speech is here, from how far the power stands above the minimum.
    presence: f32,
    noise: f32,
    /// The last hop's clean speech power estimate over the noise, for the decision-directed
    /// a priori SNR.
    last_clean: f32,
}

impl Default for NoiseSuppressor {
    fn default() -> Self {
        Self::new()
    }
}

impl NoiseSuppressor {
    /// A suppressor with the default floor, [`DEFAULT_ATTENUATION`].
    pub fn new() -> Self {
        let mut suppressor = NoiseSuppressor {
            fft: RealFft::new(WINDOW),
            window: (0..WINDOW)
                .map(|n| (std::f32::consts::PI * n as f32 / WINDOW as f32).sin())
                .collect(),
            input: vec![0.0; WINDOW],
            overlap: vec![0.0; HOP],
            frame: vec![0.0; WINDOW],
            spectrum: vec![Complex::ZERO; BINS],
            power: vec![0.0; BINS],
            bins: vec![Bin::default(); BINS],
            updates: 0,
            last_silent: true,
            floor: 1.0,
            attenuation: 0.0,
        };
        suppressor.set_attenuation(DEFAULT_ATTENUATION);
        suppressor
    }

    /// How far noise is turned down at most, in dB; 0 passes the signal through unchanged,
    /// only delayed.
    pub fn attenuation(&self) -> f32 {
        self.attenuation
    }

    /// Sets the floor, in dB, from 0 to [`MAX_ATTENUATION`]; values outside are clamped, and
    /// NaN is taken as 0. The noise estimate goes on either way, so a floor set during a call
    /// takes effect at once.
    pub fn set_attenuation(&mut self, db: f32) {
        let db = if db.is_nan() {
            0.0
        } else {
            db.clamp(0.0, MAX_ATTENUATION)
        };
        self.attenuation = db;
        self.floor = 10f32.powf(-db / 20.0);
    }

    /// Forgets the signal so far, as for a new stream; the floor stays.
    pub fn reset(&mut self) {
        self.input.fill(0.0);
        self.overlap.fill(0.0);
        self.bins.fill(Bin::default());
        self.updates = 0;
        self.last_silent = true;
    }

    /// Takes noise out of `samples` in place. They come out [`DELAY`] samples later: the first
    /// call gives that many zeros first. A 10 ms hop with a sample that is not finite or past
    /// ±8 comes out as silence, and samples under 10⁻¹⁵ are silence.
    ///
    /// # Panics
    ///
    /// If `samples` is not a multiple of [`HOP`] long.
    pub fn process(&mut self, samples: &mut [f32]) {
        assert!(
            samples.len().is_multiple_of(HOP),
            "noise suppression takes multiples of 10 ms, not {} samples",
            samples.len()
        );
        for hop in samples.as_chunks_mut::<HOP>().0 {
            self.hop(hop);
        }
    }

    fn hop(&mut self, samples: &mut [f32]) {
        self.input.copy_within(HOP.., 0);
        let garbage = samples.iter().any(|x| !x.is_finite() || x.abs() > LIMIT);
        let mut silent = true;
        for (to, &x) in self.input[HOP..].iter_mut().zip(samples.iter()) {
            let x = if garbage || x.abs() < QUIET { 0.0 } else { x };
            silent &= x == 0.0;
            *to = x;
        }
        // A window with digital silence in it is not what the microphone hears.
        let live = !silent && !self.last_silent;
        self.last_silent = silent;
        for ((to, x), w) in self.frame.iter_mut().zip(&self.input).zip(&self.window) {
            *to = x * w;
        }
        self.fft.forward(&self.frame, &mut self.spectrum);
        for (power, x) in self.power.iter_mut().zip(&self.spectrum) {
            *power = x.norm();
        }
        if self.updates == 0 {
            if live {
                self.start();
            }
        } else {
            // The gain from what was known before this window, as both papers have it; then
            // the estimate learns from the window. While it warms up, the signal passes.
            if self.updates >= WARMUP {
                self.apply();
            }
            if live {
                self.estimate();
            }
        }
        self.fft.inverse(&self.spectrum, &mut self.frame);
        for (n, out) in samples.iter_mut().enumerate() {
            *out = self.overlap[n] + self.frame[n] * self.window[n];
        }
        for (n, overlap) in self.overlap.iter_mut().enumerate() {
            *overlap = self.frame[HOP + n] * self.window[HOP + n];
        }
    }

    /// Starts the estimate from the first window with no silence in it.
    fn start(&mut self) {
        let power = &self.power;
        for (k, bin) in self.bins.iter_mut().enumerate() {
            let local = smoothed_over_frequency(power, k);
            *bin = Bin {
                smoothed: local,
                minimum: local,
                running_minimum: local,
                presence: 0.0,
                noise: power[k].max(TINY),
                last_clean: 0.0,
            };
        }
        self.updates = 1;
    }

    /// Updates each bin's noise estimate and likelihood of speech from this window (MCRA).
    fn estimate(&mut self) {
        let updates = self.updates;
        let warming = updates < WARMUP;
        let restart = !warming && (updates - WARMUP).is_multiple_of(MINIMUM_SPAN);
        let power = &self.power;
        for (k, bin) in self.bins.iter_mut().enumerate() {
            let local = smoothed_over_frequency(power, k);
            bin.smoothed = SMOOTHING * bin.smoothed + (1.0 - SMOOTHING) * local;
            if warming {
                // The mean power so far, and a minimum that is just the power.
                bin.noise = (bin.noise + (power[k] - bin.noise) / (updates + 1) as f32).max(TINY);
                bin.minimum = bin.smoothed;
                bin.running_minimum = bin.smoothed;
                continue;
            }
            if restart {
                bin.minimum = bin.running_minimum.min(bin.smoothed);
                bin.running_minimum = bin.smoothed;
            } else {
                bin.minimum = bin.minimum.min(bin.smoothed);
                bin.running_minimum = bin.running_minimum.min(bin.smoothed);
            }
            let speech = if bin.smoothed > SPEECH_RATIO * bin.minimum {
                1.0
            } else {
                0.0
            };
            let presence = PRESENCE_SMOOTHING * bin.presence + (1.0 - PRESENCE_SMOOTHING) * speech;
            // Kept from going subnormal as it decays.
            bin.presence = if presence < 1e-6 { 0.0 } else { presence };
            let smoothing = NOISE_SMOOTHING + (1.0 - NOISE_SMOOTHING) * bin.presence;
            bin.noise = (smoothing * bin.noise + (1.0 - smoothing) * power[k]).max(TINY);
        }
        self.updates += 1;
    }

    /// Turns each bin down by its OM-LSA gain.
    fn apply(&mut self) {
        let log_floor = self.floor.ln();
        for (k, (bin, x)) in self
            .bins
            .iter_mut()
            .zip(self.spectrum.iter_mut())
            .enumerate()
        {
            let posterior = (self.power[k] / bin.noise).min(1e8);
            let prior = (DECISION * bin.last_clean + (1.0 - DECISION) * (posterior - 1.0).max(0.0))
                .max(MIN_PRIOR);
            let present = log_spectral_amplitude(prior, posterior);
            // How likely speech is here, given this hop's power and the likelihood MCRA gave
            // (OM-LSA estimates that from the a priori SNR instead; MCRA's is simpler and
            // follows the same minima).
            let v = prior / (1.0 + prior) * posterior;
            let absence = (1.0 - bin.presence).min(MAX_ABSENCE);
            let likely = 1.0 / (1.0 + absence / (1.0 - absence) * (1.0 + prior) * (-v).exp());
            let clean = present * present * posterior;
            bin.last_clean = if clean < 1e-20 { 0.0 } else { clean };
            let gain = if k < BELOW_SPEECH {
                self.floor
            } else {
                (likely * present.max(TINY).ln() + (1.0 - likely) * log_floor)
                    .exp()
                    .clamp(self.floor, 1.0)
            };
            *x = x.scale(gain);
        }
    }
}

/// A bin's power smoothed with its neighbors' (MCRA's window b, of 1/4, 1/2 and 1/4).
fn smoothed_over_frequency(power: &[f32], k: usize) -> f32 {
    let (below, above) = (
        power[k.saturating_sub(1)],
        power[(k + 1).min(power.len() - 1)],
    );
    (0.25 * below + 0.5 * power[k] + 0.25 * above).max(TINY)
}

/// Ephraim and Malah's log-spectral amplitude gain for an a priori and an a posteriori SNR,
/// ξ/(1+ξ)·exp(½E₁(v)) with v = γξ/(1+ξ), kept at most one.
fn log_spectral_amplitude(prior: f32, posterior: f32) -> f32 {
    let ratio = prior / (1.0 + prior);
    (ratio * (0.5 * exponential_integral(ratio * posterior)).exp()).min(1.0)
}

/// E₁(x) = ∫ₓ^∞ e^(-t)/t dt for x > 0: its series below 1, and Abramowitz and Stegun's
/// rational approximation 5.1.56 above (relative error under 10⁻⁴).
fn exponential_integral(x: f32) -> f32 {
    if x <= 0.0 {
        return f32::INFINITY;
    }
    if x < 1.0 {
        // -γ - ln x - Σ (-x)^k / (k·k!)
        let mut term = 1.0f32;
        let mut sum = 0.0f32;
        for k in 1..=8 {
            term *= -x / k as f32;
            sum += term / k as f32;
        }
        return -std::f32::consts::EULER_GAMMA - x.ln() - sum;
    }
    if x > 40.0 {
        return 0.0;
    }
    let numerator = x * x + 2.334_733 * x + 0.250_621;
    let denominator = x * x + 3.330_657 * x + 1.681_534;
    numerator / denominator * (-x).exp() / x
}
