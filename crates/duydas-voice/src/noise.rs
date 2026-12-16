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
//!
//! **Residual echo**, what an echo canceller could not take out, is turned down by the same
//! gain when the suppressor is given the canceller's estimate of the echo
//! ([`NoiseSuppressor::process_with_echo`]), with no more delay. The residual is estimated
//! from that estimate, in 28 bands (two bins wide up to 800 Hz, about a quarter of an octave
//! above): as the share of the estimate's power that rises and falls in the canceller's
//! output too, the slope of one on the other over about a second (after Valin's leak
//! estimate, 2007). Near-end speech and noise do not follow the far end, so they leave that
//! slope alone on average; the slope learns fastest where the estimate is ten times the output
//! or more, and holds still while the far end is silent. The residual is taken four times over, since the
//! slope is an average and what distorting speakers add peaks as the far end is loudest, and
//! it fades as a room's reverberation does once the estimate falls, by 60 dB in under a
//! second, for the room's tail past the canceller's filter. It counts with the noise in the
//! gain, and the floor stands between the noise's and [`ECHO_ATTENUATION`], as much of each as
//! there is: residual echo is turned down by up to 40 dB even with the noise floor at 0 dB,
//! once the estimate has started. Near-end speech louder than the residual keeps the gain
//! open, so while both sides talk less of the echo is taken out.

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

/// How fast each band's leak of echo follows: about a second, at its full rate.
const LEAK_SMOOTHING: f32 = 0.99;
/// The leak learns at its full rate where the estimate's power is at least ten times what
/// came out of the canceller, and in proportion below that, as near-end speech or noise add
/// to the output: by chance, they would seem to rise and fall with the echo. With the far end
/// silent, the estimate is zero and the leak holds still.
const LEARNING_SHARE: f32 = 0.1;
/// How much of a hop's residual echo power is thought to be left in the next one, for the
/// room's tail past the canceller's filter: down 0.7 dB a hop, as a room's reverberation
/// fades, 60 dB in about 850 ms.
const ECHO_DECAY: f32 = 0.85;
/// How many times over the leak is taken: it is an average, and the residual of speakers
/// that distort comes in bursts as the far end is loudest.
const OVERESTIMATE: f32 = 4.0;

/// How far residual echo is turned down at most, in dB, whatever the noise floor.
pub const ECHO_ATTENUATION: f32 = 40.0;

/// The default floor, in dB.
pub const DEFAULT_ATTENUATION: f32 = 18.0;
/// The deepest floor allowed, in dB.
pub const MAX_ATTENUATION: f32 = 40.0;

/// A noise suppressor for one mono stream at 48 kHz.
///
/// [`NoiseSuppressor::process`] takes the signal in place, in multiples of 10 ms, and gives it
/// back [`DELAY`] samples later; [`NoiseSuppressor::process_with_echo`] does the same, and
/// takes residual echo out too. It allocates nothing after [`NoiseSuppressor::new`].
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

    /// The last window of the canceller's estimate of the echo, and its power in each bin.
    echo_input: Vec<f32>,
    echo_spectrum: Vec<Complex>,
    echo_power: Vec<f32>,
    /// The residual echo thought to be in each bin.
    residual: Vec<f32>,
    /// Each bin's band, and what each band tracks of how the echo leaks past the canceller.
    band_of: Vec<usize>,
    bands: Vec<Leak>,
    echo_floor: f32,
    /// Whether there is echo to follow: an estimate in the window, or a residual not yet died
    /// away. Without, the suppressor works as it does with no canceller, and as fast.
    echoing: bool,
    /// The gain each bin got in the last hop, for tests to apply to parts of the signal.
    #[cfg(test)]
    pub(crate) gains: Vec<f32>,
}

/// How much of the canceller's estimate of the echo is left as residual echo in one band:
/// the slope of the error's power on the estimate's, from their covariance over time
/// (after Valin's leak estimate). Near-end speech and noise do not rise and fall with the
/// echo, so they leave the slope alone.
#[derive(Clone, Copy, Debug, Default)]
struct Leak {
    echo_mean: f32,
    error_mean: f32,
    covariance: f32,
    variance: f32,
    leak: f32,
    /// This window's powers over the band.
    echo: f32,
    error: f32,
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
            echo_input: vec![0.0; WINDOW],
            echo_spectrum: vec![Complex::ZERO; BINS],
            echo_power: vec![0.0; BINS],
            residual: vec![0.0; BINS],
            band_of: band_of(),
            bands: vec![Leak::default(); band_of()[BINS - 1] + 1],
            echo_floor: 10f32.powf(-ECHO_ATTENUATION / 20.0),
            echoing: false,
            #[cfg(test)]
            gains: vec![1.0; BINS],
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
        self.echo_input.fill(0.0);
        self.residual.fill(0.0);
        self.bands.fill(Leak::default());
        self.echoing = false;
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
            self.hop(hop, None);
        }
    }

    /// As [`NoiseSuppressor::process`], and turns down residual echo too: what is left of
    /// the echo after an echo canceller, whose estimate of the echo in `samples` is `echo`
    /// ([`EchoCanceller::process_with_estimate`](crate::echo::EchoCanceller::process_with_estimate)).
    /// `echo` has to be the estimate for these same samples, as the canceller gave it.
    ///
    /// Residual echo is turned down by up to [`ECHO_ATTENUATION`], even with the noise floor
    /// at 0 dB, once the estimate has started (as for noise, after about 100 ms of sound).
    /// How much of the echo is left is learned over about a second of the far end speaking,
    /// so little of it is taken out at first and after [`NoiseSuppressor::reset`]. An
    /// estimate of zeros gives exactly what [`NoiseSuppressor::process`] gives, and a 10 ms
    /// hop of estimate with a sample that is not finite or past ±8 counts as zeros.
    ///
    /// # Panics
    ///
    /// If `samples` is not a multiple of [`HOP`] long, or `echo` is not as long as it.
    pub fn process_with_echo(&mut self, samples: &mut [f32], echo: &[f32]) {
        assert!(
            samples.len().is_multiple_of(HOP),
            "noise suppression takes multiples of 10 ms, not {} samples",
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
            .zip(echo.as_chunks::<HOP>().0)
        {
            self.hop(hop, Some(echo));
        }
    }

    fn hop(&mut self, samples: &mut [f32], echo: Option<&[f32; HOP]>) {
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
        let echoing = echo.is_some() || self.echoing;
        if echoing {
            self.echo(echo);
        }
        #[cfg(test)]
        self.gains.fill(1.0);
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
                if echoing {
                    self.learn_leak();
                }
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

    /// Takes in the canceller's estimate of the echo for this hop, and from it and what is
    /// known of the leak, the residual echo in each bin.
    fn echo(&mut self, echo: Option<&[f32; HOP]>) {
        self.echo_input.copy_within(HOP.., 0);
        match echo {
            Some(echo) if echo.iter().all(|x| x.is_finite() && x.abs() <= LIMIT) => {
                for (to, &x) in self.echo_input[HOP..].iter_mut().zip(echo) {
                    *to = if x.abs() < QUIET { 0.0 } else { x };
                }
            }
            _ => self.echo_input[HOP..].fill(0.0),
        }
        if self.echo_input.iter().all(|&x| x == 0.0) {
            self.echo_power.fill(0.0);
        } else {
            for ((to, x), w) in self
                .frame
                .iter_mut()
                .zip(&self.echo_input)
                .zip(&self.window)
            {
                *to = x * w;
            }
            self.fft.forward(&self.frame, &mut self.echo_spectrum);
            for (power, x) in self.echo_power.iter_mut().zip(&self.echo_spectrum) {
                *power = x.norm();
            }
        }
        for ((residual, &power), &band) in self
            .residual
            .iter_mut()
            .zip(&self.echo_power)
            .zip(&self.band_of)
        {
            let now = OVERESTIMATE * self.bands[band].leak * power;
            let tail = ECHO_DECAY * *residual;
            // Kept from going subnormal as it decays.
            *residual = if now.max(tail) < TINY {
                0.0
            } else {
                now.max(tail)
            };
        }
        self.echoing = self.echo_input[HOP..].iter().any(|&x| x != 0.0)
            || self.residual.iter().any(|&r| r != 0.0);
    }

    /// Learns each band's leak from this window.
    fn learn_leak(&mut self) {
        let a = LEAK_SMOOTHING;
        for leak in &mut self.bands {
            (leak.echo, leak.error) = (0.0, 0.0);
        }
        for ((&band, &echo), &error) in self.band_of.iter().zip(&self.echo_power).zip(&self.power) {
            self.bands[band].echo += echo;
            self.bands[band].error += error;
        }
        for leak in &mut self.bands {
            let (echo, error) = (leak.echo, leak.error);
            let rate = (1.0 - a) * (LEARNING_SHARE * echo / error.max(TINY)).min(1.0);
            leak.echo_mean += rate * (echo - leak.echo_mean);
            leak.error_mean += rate * (error - leak.error_mean);
            let (dy, de) = (echo - leak.echo_mean, error - leak.error_mean);
            leak.covariance += rate * (dy * de - leak.covariance);
            leak.variance += rate * (dy * dy - leak.variance);
            leak.leak = if leak.variance > TINY {
                (leak.covariance / leak.variance).max(0.0)
            } else {
                0.0
            };
        }
    }

    /// Turns each bin down by its OM-LSA gain, against noise and residual echo.
    fn apply(&mut self) {
        let (floor, echo_floor) = (self.floor * self.floor, self.echo_floor * self.echo_floor);
        let log_floor = self.floor.ln();
        for (k, (bin, x)) in self
            .bins
            .iter_mut()
            .zip(self.spectrum.iter_mut())
            .enumerate()
        {
            let residual = self.residual[k];
            let interference = bin.noise + residual;
            // The floor in between the noise's and the echo's, as much of each as there is.
            let (floor, log_floor) = if residual == 0.0 {
                (self.floor, log_floor)
            } else {
                let floor = ((floor * bin.noise + echo_floor * residual) / interference).sqrt();
                (floor, floor.ln())
            };
            let posterior = (self.power[k] / interference).min(1e8);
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
                floor
            } else {
                (likely * present.max(TINY).ln() + (1.0 - likely) * log_floor)
                    .exp()
                    .clamp(floor, 1.0)
            };
            #[cfg(test)]
            {
                self.gains[k] = gain;
            }
            *x = x.scale(gain);
        }
    }
}

/// Each bin's band for the leak of echo: two bins wide at the bottom, then a fifth of where
/// it starts, about a quarter of an octave; 28 bands in all.
fn band_of() -> Vec<usize> {
    let mut of = vec![0; BINS];
    let (mut start, mut band) = (0, 0);
    while start < BINS {
        let end = (start + (start / 5).max(2)).min(BINS);
        of[start..end].fill(band);
        (start, band) = (end, band + 1);
    }
    of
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
