# 0047. Echo cancellation: a delay estimate, and two frequency-domain filters

- Status: Accepted
- Date: 2026-12-16

## Context

Without headphones, the microphone hears the speakers. In a call, everyone else then hears themselves back, some 200 ms or more late, which makes talking hard. Step 7 of ADR 0021 calls for echo cancellation of our own, and issue #13 left open whether it should be ours or the system's.

The choices:

- **The system's.** Windows' voice capture DSP, macOS's voice-processing I/O unit and PulseAudio's `module-echo-cancel` each cancel echo. But each needs its own way of opening the devices, which ADR 0043's streams do not use; each works differently, with settings we cannot see; and many Linux setups have none. We could not test them in CI, or promise the same call on every system.
- **WebRTC's AEC3.** It is what most calls on the web use, and it is good. But it is a large C++ library, and ADR 0021 allows no library for it.
- **Our own.** Adaptive echo cancellation has decades of literature behind it. A linear canceller is small enough to write and test here, and cheap. What it cannot take out, echo that is not linear and the tail of a long room, needs a residual echo suppressor after it, which is its own step.

## Decision

`duydas_voice::echo::EchoCanceller` is a linear echo canceller, written in-house, for one mono stream captured at 48 kHz while one mono stream is played. `render` takes what is played and `process` takes what is captured, in place, each in multiples of 10 ms. It adds no delay, and allocates nothing after `new`.

It runs on the microphone's signal first, before noise suppression (ADR 0046) and Opus: the filters have to see the echo as the room made it.

### Lining up what is played with what is captured

Played and captured hops are numbered as they come. Captured hop t is lined up with played hop t − anchor, and the echo's delay is a number of hops on top of that. The anchor puts lag 0 at the newest played hop at its latest: nothing newer can have been heard yet, so the delay is at least the offset between the two counts. The two may therefore be called unevenly: played hops may run ahead in batches, up to 500 ms, and playback may start late, as long as played samples reach `render` before their echo reaches `process`. Played hops further ahead than that push out the oldest lags and partitions, which are then left out.

The counts only stay true if nothing goes missing. Playback code therefore passes on what it gives the device, silence included, as it gives it; capture code passes a hop of zeros for each one it knows was lost, which keeps the counts exact and teaches nothing. Audio can still go missing unseen, and the counts alone cannot tell played hops that ran ahead from captured hops that were lost. So:

- **Played hops that come later than the delay allows** mean that the echo has moved, as when the speakers ran dry: the anchor, the delay and the filters move up by as much, at once.
- **Played hops that come later than the anchor, but not than the delay,** as when captured hops come in a burst, move nothing. Before a delay is found, the anchor moves up to them, and what was learned of each lag stays with the played hops it was learned from.
- **Played hops that stay ahead of the anchor for a second,** never once reaching it, may mean that captured audio was lost, and the echo is now that much earlier; or that playback now runs further ahead for good, and the echo has not moved. The anchor moves down to the latest the played hops have been since, so that a delay below the old lag 0 can be found, but the delay and the filters stay. If the delay is then found exactly as far below, audio was lost: the delay and the filters move down by as much.

Moving the delay and the filters with the anchor keeps what the filters learned: the echo of each played hop has moved by as many hops. A first draft kept each partition with the played hop it was learned from instead, which threw the room away after the speakers ran dry: the echo came through almost whole for a second, and was still about 15 dB louder than in an undisturbed call two seconds later. Another moved the anchor down at once whenever played hops ran more than 200 ms ahead, and up whenever they came later than ever; playing in batches of 300 ms then made it move both ways within each batch, and the echo came through whole. A third moved the delay and the filters down with the anchor straight away: when playback had only come three hops further ahead, the echo came through for about five seconds, 12 to 14 dB down from 8 s against 30 to 31 dB now.

### Finding the delay

For each of 50 lags, 10 ms apart, from 0 to 490 ms, the canceller tracks the magnitude-squared coherence between the captured spectrum and the spectrum played that long before:

- over the bins from 200 Hz to 4 kHz, where speech has most of its power;
- smoothed with 0.98, about 0.5 s of played sound;
- only from hops in which something was played at that lag, above −70 dBFS;
- from what the microphone heard, before any echo is taken out of it.

A lag can be taken once it has seen 25 such hops and its mean coherence is at least 0.2. The most coherent lag is the delay, and another replaces it once it is 1.3 times as coherent. Until a lag is taken, the signal passes unchanged: with headphones, where nothing played reaches the microphone, that is all along.

Without that margin, two paths as strong, 30 ms apart, made the delay go back and forth between them over a hundred times in 30 s, each time moving the other path out of the filters: 4 to 5 dB, against 23 to 32 dB with it.

A first draft windowed the hop before with the echo already taken out of it. With a direct path at 37 ms and a reflection at 145 ms, the delay then came out a hop short, which left the reflection past the filter: 5 to 7 dB, against 14 to 18 dB.

500 ms covers what the playback and capture buffers, the system's mixer and a Bluetooth link add.

### The filters

The echo is modelled by a multidelay filter (Soo and Pang, "Multidelay block frequency domain adaptive filter", IEEE Transactions on Acoustics, Speech, and Signal Processing, 1990):

- 12 partitions of 10 ms, so 120 ms of echo;
- starting one hop before the delay found, for an echo that begins a little before its most coherent lag, or at the delay itself when that is the shortest one possible;
- overlap-save on windows of two hops, through the FFT of ADR 0046;
- one partition per hop, in turn, constrained to a filter of one hop, so that what the partitions learn does not wrap around the window.

Its estimate of the echo is subtracted from the microphone's signal.

There are two such filters (after Ochiai, Araseki and Ogihara, "Echo canceler with two echo path models", IEEE Transactions on Communications, 1977):

- **The background filter** adapts by normalized least mean squares, with a step of 1. Each bin is normalized by the larger of the power played across the partitions now and its average over about 0.5 s, plus the power of −60 dBFS noise. The power now alone let a bin whose signal dipped take a step far too large; the average alone, one too large at an onset.
- **The foreground filter,** whose estimate is taken out, steps in each bin as far as its uncertainty about the echo path stands against the error: a diagonal frequency-domain Kalman filter (after Enzner and Vary, "Frequency-domain adaptive Kalman filter for acoustic echo control in hands-free telephones", Signal Processing, 2006). Where the error is mostly echo, its step is about half a normalized one. While the other side speaks, the error is large and the step small, so it hardly moves. Its uncertainty grows by 3·10⁻⁴ with each hop it learns from, for an echo path that may drift, and stays between 10⁻⁶ and 1.

The background drifts while the other side speaks; the foreground does not. Between them:

- **The background is copied into the foreground** once its error power, smoothed over about 50 ms, has been under half the foreground's for 25 hops in a row. The foreground's uncertainty is then at least 10⁻³.
- **The background is set back to the foreground** when its error power is over four times the foreground's, so that it does not have to unlearn what it drifted to.

Both filters learn only from hops in which the power played across the partitions adds up to more than −70 dBFS.

**A plain normalized filter as the foreground,** copied as above, lost the echo path while both sides spoke: the background fits the other side's speech for a moment, and a copy then took that in. Rules that copy only while the played and captured signals are coherent did worse still, since voiced speech on both sides is often coherent by chance.

### Doing no harm

- **An estimate that makes the signal louder is not taken out,** as when the room changed all at once: over the last few hops, or over this one alone when it doubles the power. Over one hop alone, near-end speech and echo that partly cancel would switch it off at random. The switch is crossfaded over a hop.
- **A delay that changes** moves both filters with it, each partition staying with its played hop.
- **A captured hop of nothing but zeros,** as from a muted microphone, teaches nothing: it would only teach the filters that the echo is gone.
- **Garbage, as in ADR 0046:** a hop with a sample that is not finite or past ±8 is garbage. A garbage captured hop comes out as silence and teaches nothing; a garbage played hop counts as silence. Samples under 10⁻¹⁵ are silence.

## Tests

`echo/tests.rs` uses the simulated speech of ADR 0046's tests, now in `testing.rs`, played into simulated rooms:

- a direct path and a tail of noise that decays exponentially, with a reverberation time of 0.2 s (0.4 s for the long room), 6 dB down;
- pink noise at −60 dBFS at the microphone;
- near-end speech, as loud as the far end's or 6 dB louder, which stands 6 or 12 dB over the echo.

The figure is the echo return loss enhancement: the echo's power over the power of what is left of it in the output. The tests check three seeds, unless noted. Measured in release:

| Case | Checked | Measured |
|---|---|---|
| Echo alone, 1 to 3 s | > 5 dB | 7.4 to 10.5 dB |
| Echo alone, 3 to 10 s | > 18 dB | 21.5 to 24.8 dB |
| Echo alone, 50 to 60 s | > 30.5 dB | 31.7 to 34.2 dB |
| Long room (0.4 s), 3 to 10 s, one seed | > 14 dB | 17.7 dB |
| The other side speaking from 4 s, as loud | > 13 dB | 16.2 to 18.6 dB |
| The other side speaking from 4 s, 6 dB louder | > 9 dB | 11.9 to 16.8 dB |
| Both speaking from the start, 4 to 12 s | > 6 dB | 8.2 to 13.2 dB |
| A new room at 6 s, from 8 s | > 10 dB | 13.5 to 14.4 dB |
| A new room at 6 s, loudest hop over the input | < 5 dB | 2.7 to 3.4 dB |
| Both spoke, then a new room at 8 s, from 11 s | > 15 dB | 17.1 to 20.8 dB |
| The echo 50 ms later from 5 s, from 7 s | > 7 dB | 10.6 to 14.4 dB |
| The speakers dry for 50 ms at 5 s, 5.1 to 6 s | > 18 dB | 24.1 to 26.8 dB |
| The speakers dry for 50 ms at 5 s, from 7 s | > 26 dB | 29.3 to 30.9 dB |
| 10 or 300 ms of capture lost at 5 s and passed as zeros, to 7 s | > 20 dB | 23.6 to 28.3 dB |
| 10 or 300 ms of capture lost at 5 s and passed as zeros, from 7 s | > 28 dB | 30.1 to 31.9 dB |
| 10, 50 or 300 ms of capture lost unseen at 5 s, from 12 s | > 26 dB | 29.6 to 32.7 dB |
| Two paths as strong, 100 and 130 ms, 5 to 20 s | > 20 dB | 28.4 to 31.0 dB |
| Played hops 20 ahead for 0.8 s, then 1, from 2 s | > 14 dB | 15.5 to 18.8 dB |
| A direct path at 37 ms and a reflection at 145 ms, from 3 s | > 10 dB | 14.4 to 18.4 dB |
| Delays of 0, 37, 150, 260 and 490 ms, 2.5 to 4 s, one seed each | > 6.5 dB | 8.4 to 15.6 dB |

The tests also check:

- **The delay** is found to within a hop, at the five delays above, before 1.2 s, with speech from 0.3 s: it was found at 0.57 to 1.03 s.
- **Uneven calls,** with played hops one to four ahead in bursts, do within 1 dB of even ones; played hops 30 or 50 at a time, with the echo straight away or 250 ms later, within 0.5 dB; and played hops three further ahead for good from 5 s, within 1 dB. All measure the same. With the two paths as strong, the delay changes at most 5 times (1 to 3).
- **Captured hops that come up to 2 hops before the played ones** for 50 ms, with the echo 100 ms late, change nothing (within 0.5 dB; they measure the same).
- **With headphones,** where nothing played reaches the microphone, no delay is found, and the signal comes out exactly as it went in, with the other side speaking 20 dB quieter or as loud.
- **Playing that starts 300 ms late** is lined up, and does within 1 dB of a call that starts on time (17.1 and 16.5 dB).
- **Nothing played,** or only silence, leaves the signal exactly as it was; so does speech once the echo is over.
- **A muted microphone** comes out as zeros, and the echo after it is taken out no more than 3 dB worse than before; it measured better (20.9 dB before, 23.8 dB after).
- **Garbage** comes out finite, the garbage hop as silence, and the echo within 3 dB of a clean call (31.1 and 30.9 dB). Signals at 10⁻²⁰ to 10⁻³⁹ come out as exact silence.
- **How the calls cut up the signal** does not change the result, and parts of a hop are refused.
- **A reset** starts over, without allocating.

**Breaking a part on purpose fails a test:**

- finding the delay from what comes out instead of what the microphone heard;
- moving the delay up whenever the anchor moves, or never once it is found;
- moving what was learned of each lag the wrong way when the anchor moves up;
- never moving the anchor down, or moving the delay and the filters down with it straight away, or not moving the filters with a delay then found as far below, or not keeping what was learned of each lag where it was;
- no minimum coherence, or no minimum of hops seen, for a delay, or no margin for replacing it;
- a plain normalized filter as the foreground;
- no drift in the foreground's uncertainty;
- never copying the background, or never setting it back;
- taking out an estimate that makes the signal louder;
- no constraint on the partitions;
- no headroom before the delay;
- the background normalized by the power now alone;
- a delay change that moves no filter;
- learning from a muted microphone;
- only non-finite samples counted as garbage;
- no flushing of tiny samples;
- a reset that keeps the delay estimate, or the foreground's uncertainty.

Two parts were taken out because no test could tell them apart from their absence: a number of hops for which another lag had to be the most coherent before replacing the delay, and smoothing of the foreground's error power over hops. The margin by which it has to be more coherent was taken out for the same reason, and put back when the two paths as strong showed what it is for.

The canceller costs 63 to 76 µs per 10 ms at the median, with p99 between 93 and 370 µs, while both sides speak: about 0.7% of one core. That was measured on the development machine (i5-11400H, release build, other programs busy), with `cargo test -p duydas-voice --release -- --ignored --nocapture`.

Without optimization, it took about 13 ms per 10 ms, more than real time, which a debug build of the app could not keep up with. `duydas-voice` is therefore built at `opt-level = 2` in the dev profile; its tests run in seconds instead of close to a minute.

## Consequences

- The others in a call hear 20 to 25 dB less of their own echo once the canceller has settled, which takes a few seconds of their speech, and 7 to 10 dB less in the first seconds.
- Echo the filter cannot model is left: echo past its 120 ms, as in a large room, and what the speakers add that is not linear, as when they are driven hard. A residual echo suppressor is to take that down, and is next.
- When the room changes, or the delay does, the echo comes through for a second or two until the filters learn again.
- If both sides talk from the very start, the canceller learns slower: about 8 dB down after 4 s at worst. If the other side talks 6 dB louder than the echo's source, without a pause, from the very start, the delay may not be found at all until they pause: in 20 s of that, it was not for two seeds of three.
- Playback code has to pass on what it gives the device, silence included, as it gives it, and before its echo can be captured, no more than 500 ms ahead, and coming back to its latest at least once a second; capture code has to pass zeros for audio it knows it lost. Audio lost unseen lets the echo through for a few seconds, up to about seven for a single lost hop.
- Clock drift between the playback and capture devices is not handled. An independent reviewer's simulation with 20 ppm of drift kept only 10 to 13 dB; drift would need the two streams resampled to one clock first.
- Not verified yet: listening tests, and real speakers, microphones and rooms.
- Next in step 7: the residual echo suppressor, then SRTP and ICE/STUN.
