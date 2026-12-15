# 0046. Noise suppression: MCRA and OM-LSA, with an FFT of our own

- Status: Accepted
- Date: 2026-12-15

## Context

A microphone hears more than its speaker: fans, mains hum, traffic, the hiss of a cheap preamp. In a call, that noise reaches everyone else. It also keeps Opus's DTX (ADR 0045) from going quiet in pauses. Step 7 of ADR 0021 calls for noise suppression of our own, and issue #13 left open whether it should be ours or the system's.

The choices:

- **The system's.** Windows' voice capture DSP, macOS's voice-processing I/O unit, and PulseAudio's `module-echo-cancel` each suppress noise. But each does it differently, with settings we cannot see, and many Linux setups have none. We could not test them in CI, or promise the same sound on every system.
- **A neural suppressor,** such as RNNoise. It handles noise that comes and goes, like keyboards and other voices, better than classical methods do. But its weights come from training data we did not make, and ADR 0021 allows no library for it. Writing one would need its own decision about training.
- **A classical statistical suppressor.** It rests on decades of literature, needs no training data, and is small enough to write and test here, and cheap. It handles steady noise well, and noise that changes quickly poorly.

## Decision

`duydas_voice::noise::NoiseSuppressor` is a classical suppressor, written in-house, for one mono stream at 48 kHz.

### Framing

The suppressor works on 20 ms windows, 10 ms apart. The window is the square root of a periodic Hann window, applied once before the transform and once after. Two of them, half overlapped, add up to one, so a gain of one everywhere gives the input back exactly, 10 ms late. The delay is the overlap, 480 samples. `process` takes the signal in place in multiples of 10 ms, and gives the same result however the calls cut it up.

### The transform

20 ms at 48 kHz is 960 samples, which is 2⁶·3·5, not a power of two. `duydas_voice::fft` is therefore a mixed-radix FFT:

- a digit-reversal permutation, then passes with butterflies of radix 4, 2, 3 and 5;
- a plain DFT for any other factor;
- a real transform of n samples runs through a complex one of n/2.

Plans are made once, so a transform allocates nothing, unless its size has a prime factor over 64. A real transform of 960 samples there and back takes about 9 µs. Echo cancellation will use the same transform.

### The input

Before anything else, the input is made safe:

- **Garbage is dropped.** A 10 ms hop with a sample that is not finite, or one past ±8 (18 dB over full scale, room enough for gain), is garbage, and the whole hop comes out as silence. A hop just under the limit counts as sound: at 7.9 it comes out as it went in, and the words in the second after it lose about 1 dB more. One buffer of finite garbage near 10²⁰ once made the estimate infinite for good. Clipping it to ±64 instead still taught the estimate a burst of noise, cut the words after it by up to 9 dB for two seconds, and let the burst through at 64 times full scale.
- **Tiny samples are silence.** Samples under 10⁻¹⁵ count as silence: below that level powers turn subnormal, and at 10⁻³⁹ a hop took 20 times as long.

A window that holds silence teaches the estimate nothing. That covers the start of a stream, which begins with half a window of zeros, a device that starts with zeros, a mute, and the hops around garbage. The gain still applies to such a window, from what is already known.

### The noise estimate

The noise is estimated by minima-controlled recursive averaging (MCRA; Cohen and Berdugo, "Noise estimation by minima controlled recursive averaging for robust speech enhancement", IEEE Signal Processing Letters, 2002):

- each bin's power is smoothed over three bins and over time (α_s = 0.8);
- its minimum is tracked over spans of one second, so the minimum can rise again after a span;
- where the smoothed power stands more than five times above the minimum, speech is counted present, and that count is smoothed into a likelihood (α_p = 0.2);
- the noise estimate follows the power at α_d = 0.95, held still in proportion to that likelihood.

The paper's constants are used as they are, not rescaled for 10 ms hops.

**The start is our addition.** The first window with no silence starts the estimate. For the next 10 windows (100 ms), three things hold:

- the estimate is the mean power;
- the minimum is just the smoothed power;
- the signal passes unchanged.

Tracking starts after that. Without the warm-up, a minimum taken while the smoothing still settles is too low, and noise then looked like speech for two seconds, staying only about 12.5 dB down. Without the pass-through, a word at the very start was taken for noise and cut by 18 dB. With both, noise passes for the first 100 ms and is at the floor from 150 ms on.

A word that starts the stream can still be learned as noise in part. Over ten seeds, with noise 10 dB under the words, the first half second lost 5.1 dB at worst, and the words from 0.5 s on 2 dB.

### The gain

The gain is the optimally-modified log-spectral amplitude estimator (OM-LSA; Cohen and Berdugo, "Speech enhancement for non-stationary noise environments", Signal Processing, 2001):

- **The a priori SNR** comes from the decision-directed estimate (Ephraim and Malah, 1984), with weight 0.95 and a minimum of −25 dB. This keeps residual noise from twinkling ("musical noise").
- **Where speech is present,** Ephraim and Malah's log-spectral amplitude gain applies (1985). It needs the exponential integral E₁: its series below 1, and Abramowitz and Stegun's 5.1.56 above.
- **Where it is absent,** the floor applies. The two gains are mixed geometrically, weighted by how likely speech is given this hop's power.
- **The gain stays between the floor and one.**

The gain of a window uses the noise estimate and the likelihood from before it, as both papers have it. Only then does the estimate learn from the window.

**One simplification.** OM-LSA estimates the a priori likelihood of speech from the a priori SNR, averaged locally, globally and over the frame. Here it is MCRA's likelihood, never above 95% absent, so a sudden word gets through. That is simpler, and follows the same minima.

**The floor** is `set_attenuation`, from 0 to 40 dB, 18 dB by default. At 0 dB the suppressor is off and only delays. Bins below 75 Hz, where no voice reaches, always get the floor, because they hold only rumble and hum. Without that, pink noise, which carries most of its power down there, came down only 14.6 dB with an 18 dB floor. A DC offset is turned down to the floor too.

There is no voice activity detection. An earlier draft reported the mean likelihood of speech, but MCRA keeps believing in speech for about 300 ms after a word, so pauses read as speech half the time. Opus's DTX and the RTP audio level (RFC 6464) already say when someone talks.

### Where it runs

The suppressor runs on the microphone's signal, after echo cancellation and before Opus. Echo cancellation needs the signal as the room changed it: a suppressor before it would change the echo in ways the echo path does not. After suppression, Opus's DTX sees quieter pauses and sends less.

## Tests

`noise/tests.rs` uses simulated speech:

- words of 200 to 450 ms, with pauses of 80 to 350 ms;
- a wandering pitch, vowels made from their formants, and hisses like an "s".

The noise is white, pink, or 50 Hz hum with its harmonics. Pauses are measured at least 30 ms from any sound of a word. Onsets are the first 40 ms of each word. The numbers below are after two seconds, with the 18 dB floor, for one of the two seeds the tests use:

| Noise, SNR in | Pauses | Words | Onsets | SNR out |
|---|---|---|---|---|
| white, 5 dB | −17.8 dB | −1.6 dB | −3.3 dB | 12.2 dB |
| white, 20 dB | −17.6 dB | −0.1 dB | −0.4 dB | 23.0 dB |
| pink, 5 dB | −17.8 dB | −2.0 dB | −3.6 dB | 10.6 dB |
| pink, 20 dB | −17.5 dB | −0.2 dB | −0.4 dB | 21.5 dB |
| hum, 5 dB | −18.0 dB | −1.6 dB | −2.1 dB | 13.3 dB |
| hum, 20 dB | −17.8 dB | −0.1 dB | −0.3 dB | 23.2 dB |

The SNR is measured against the clean speech, which goes in at 2.9 dB for the 5 dB rows and at 17.9 dB for the 20 dB ones.

The tests check the following.

**Noise alone and speech in noise:**

- **Noise alone** comes down to within 3 dB of the floor from 300 ms on, at floors of 10, 18 and 30 dB.
- **Speech in noise,** at 5, 10 and 20 dB SNR and with two seeds:
  - pauses fall by at least 15 dB;
  - words fall by less than 3 dB;
  - onsets fall by less than 5 dB at 5 dB SNR, and by less than 3 dB otherwise;
  - the SNR rises by at least 5 dB, or 2.5 dB at 20 dB SNR.
- **Clean speech** changes by less than 1 dB, and comes out more than 20 dB SNR from what went in.
- **Speech from the first sample,** in noise 10 dB under it and over ten seeds, loses less than 6 dB in its first half second and less than 3 dB after it, while its pauses fall by at least 15 dB.
- **Residual noise does not twinkle.** For each bin, the mean of its power squared over its mean power squared is about 2 for noise. The residual must stay under 2.6. It measures 2.15; with the decision-directed weight at 0.8 it is 4.2, and without the estimate, 8.5.

**Changes over time:**

- Noise that grows by 10 dB is turned down again within three seconds.
- A word after the noise drops by 30 dB is heard whole.
- A second of zeros first, and mutes of 100 ms to 2 s, leave the estimate right.

**Bad input:**

- 10 ms at 10²⁰, at 100 ms or at 5 s, comes out as silence; the words in the two seconds after it lose less than 3 dB, and the pauses still fall by at least 15 dB.
- NaN and infinities are taken as silence.
- Signals at 10⁻²⁰ to 10⁻³⁹ come out as exact silence.
- Input past full scale comes out finite, and no louder than it went in.

**The rest:**

- Off, the suppressor only delays.
- The result does not depend on how the calls cut up the signal.
- A reset starts over, and the floor is clamped.
- The LSA gain matches its formula, computed with E₁ in f64.
- E₁ is accurate against its series.

**The FFT** is checked against the DFT computed in f64, at every size up to 256 and at others up to 1,024: primes, two large factors, and a prime over 64. The real form is checked against the DFT at every even size up to 256. Its inverse is checked against the inverse DFT on spectra no forward transform made. It round-trips, ignores the imaginary parts a real signal cannot have, keeps energy (Parseval), and refuses bad sizes.

**Breaking a part on purpose fails a test.** In the suppressor:

- the Wiener gain in place of the LSA gain;
- no garbage check, or clipping garbage to ±64 in place of dropping it;
- no flushing of tiny samples;
- learning from digital silence;
- no warm-up, or a gain during it;
- the decision-directed weight at 0.8;
- a noise estimate that follows speech;
- a minimum that never restarts;
- no synthesis window;
- no floor below 75 Hz.

In the FFT: the digit reversal in the wrong order, and wrong roots of unity.

The suppressor costs 31 to 34 µs per 10 ms at the median, with p99 between 48 and 75 µs: about 0.3% of one core. That was measured on the development machine (i5-11400H, release build, other programs busy), with `cargo test -p duydas-voice --release -- --ignored --nocapture`.

## Consequences

- The microphone's signal arrives 10 ms later, which counts in the 150 ms mouth-to-ear budget of issue #13.
- Steady noise goes. Noise that changes faster than about a second mostly stays: typing, clatter, other voices. A neural suppressor could be added for that later, with its own decision.
- A word that starts the stream can be learned as noise in part: up to about 5 dB off its first half second.
- A whistle or a tone held for seconds is taken for noise, which is the right call for a call.
- The floor will be a user setting; the app has none yet.
- Not verified yet: listening tests, and real microphones in real rooms.
- Next in step 7: echo cancellation, on the same transform, then SRTP and ICE/STUN.
