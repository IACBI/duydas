# 0048. Residual echo suppression: the canceller's estimate, in the noise suppressor's gain

- Status: Accepted
- Date: 2026-12-16

## Context

The echo canceller of ADR 0047 takes 20 to 25 dB of echo out once it has settled. What its filters cannot model is left in: what the speakers add that is not linear, as when they are driven hard; echo past its 120 ms, as in a large room; and the echo while the filters learn a room that changed. With speakers that distort, the canceller takes out only about 10 dB. Step 7 of ADR 0021 calls for a residual echo suppressor, which turns that down as a noise suppressor turns down noise: by a gain on each frequency, where the residual stands over the speech.

The choices:

- **A suppressor of its own after the canceller,** as WebRTC's AEC3 has. It would need a transform of its own, 10 ms more delay for its windows, and a second gain after the noise suppressor's: two gains, each deciding without the other where speech is, each cutting some of it.
- **In the noise suppressor's gain,** as Speex's preprocessor does, with the leak estimate of Valin ("On adjusting the learning rate in frequency domain echo cancellation with double-talk", IEEE Transactions on Audio, Speech, and Language Processing, 2007). The residual counts as noise there: one transform, one gain that weighs speech against noise and echo together, and no more delay. The suppressor only needs to know how much echo is left in each frequency.

## Decision

`EchoCanceller::process_with_estimate` cancels as `process` does, and also gives out its estimate of the echo in each captured sample: what it took out, or, where taking it out would have made the signal louder, what it would have taken out. `NoiseSuppressor::process_with_echo` suppresses as `process` does, and turns down residual echo too, from that estimate. The two run as before, the canceller first; the estimate goes from one to the other along with the signal. `process` is `process_with_echo` with an estimate of zeros.

### What is left of the echo

The suppressor takes the estimate's spectrum just as the signal's: the same window, the same transform. For each of 28 bands, two bins wide up to 800 Hz and about a quarter of an octave above, it learns the **leak**: how much of the estimate's power is still in the canceller's output. Near-end speech and noise do not rise and fall with the far end, but what the canceller left of the echo does. The leak is therefore the slope of the output's power on the estimate's, from their covariance and the estimate's variance, and at least 0.

By chance, though, near-end speech does rise and fall with the far end now and then, and the slope then takes some of it for leak. So each hop, the leak moves by 0.01 (about a second) times the band's estimate power over ten times the canceller's output power, at most 1: in full while the estimate is ten times the output or more, as when the far end talks alone, and in proportion below that, as near-end speech or noise add to the output. While the far end is silent, the estimate is zero and the leak holds still. As an independent reviewer pointed out, this weighs least the windows with most left in them, so where much of the echo is left, as while a new room is learned or from speakers that distort, the leak comes out lower, not only slower.

In each bin, the residual is the larger of:

- **four times the leak** times the estimate's power in that bin. The slope is an average, and what speakers that distort add peaks as the far end is loudest;
- **the last hop's residual,** down 0.7 dB a hop, as a room's reverberation fades, for the room's tail past the filter.

The leak learns from the windows the noise estimate learns from (ADR 0046), which leave out digital silence. A hop of estimate with a sample that is not finite or past ±8 counts as no estimate.

Without an estimate, and once the residual has died away, the suppressor skips all of this, and works exactly as it did before, as fast.

### The gain

The residual counts with the noise in the OM-LSA gain: the a posteriori SNR is the signal's power over the noise and the residual. The floor stands between the noise floor and the echo floor, 40 dB, as much of each as there is: residual echo is turned down by up to 40 dB, even with the noise floor at 0 dB. Near-end speech louder than the residual keeps the gain open, so the near end keeps its words while both sides talk, and less of the echo is taken out then.

### What was tried

The numbers are for the three seeds of the tests, in release. The echo is what was taken out from 3 to 11 s. The near end's speech lost is from 4 to 11 s, while it talks 10 dB under the far end through speakers that distort; and in the first half second after the far end comes back from six seconds of silence while the near end talks (10 to 10.5 s).

- **With the true residual** given to the suppressor instead of its estimate, the echo came down by 46.6 to 48.7 dB with echo alone, 35.9 to 36.3 dB with speakers that distort, and 39.2 to 40.7 dB in the long room; when the far end came back, the near end lost 0.15 to 0.25 dB. The gain is not what limits the suppressor; the estimate of the residual is.
- **How the leak learns.** At its full rate whatever the estimate's share, the near end lost up to 2.72 dB when the far end came back (0.07 to 0.09 dB without the estimate), as an independent reviewer found. Slowing it only where the far end was quiet in the band, under a tenth of its recent peak, did not help (2.12 dB), and was worse everywhere else. In proportion to the estimate's power over the output's, full where it is 1, 4 or 10 times as much, the near end lost up to 1.71, 1.14 and 0.91 dB; from 1 to 3 s, the echo came down by 12.8 to 26.4, 12.4 to 26.7 and 12.2 to 26.6 dB (11.6 to 21.3 dB at the full rate). The cost is a new room learned slower: from 6 to 8 s, 7.5 to 16.0, 6.6 to 14.5 and 5.9 to 12.9 dB, against 8.4 to 16.6 dB at the full rate and 3.7 to 9.2 dB from the canceller alone. Words cut whenever the far end starts talking matter more than the second after a room changes.
- **The overestimate:** one, two, four and eight times the leak gave 29.1 to 33.7, 31.1 to 36.0, 33.5 to 37.8 and 35.1 to 36.9 dB with echo alone, and 13.9 to 14.7, 14.7 to 15.9, 15.6 to 17.6 and 16.6 to 19.6 dB with speakers that distort. The near end lost at most 0.42, 0.58, 0.83 and 1.14 dB through speakers that distort, and 0.43, 0.64, 0.91 and 1.28 dB when the far end came back. Four takes most of the echo for less than a decibel of speech.
- **The tail:** down 0.7 dB a hop gave 20.6 to 22.8 dB in the long room; down 2.2 dB a hop (a factor of 0.6), 17.9 to 19.2 dB.
- **A leak that follows faster,** over 0.2 s, learned a new room 1.3 to 2 dB better, and cost up to 1.16 dB of the near end when the far end came back.
- **A ratio of the two powers** for the leak, instead of the slope, took out 0.2 to 2.5 dB more echo in rooms with noise at −45 and −35 dBFS, and cost 0.02 to 0.08 dB more of the near end's speech. No test tells the two apart; the slope is kept because it leaves steady noise out by itself, not only through how it learns.

Measured before the leak's learning was weighted:

- **Spreading the estimate to the bins next to it,** for the harmonics distortion adds, gained at most 1 dB with speakers that distort, and the near end lost up to 1.22 dB, against 0.89.
- **A cap on the leak,** of 2, changed nothing: as a slope, the leak times the estimate stays within the spread of the output's own power. It was taken out.
- **Only what was taken out,** given as the estimate, changed nothing by more than 0.3 dB; telling the suppressor three times the estimate where it was not taken out, by at most 0.6 dB while a new room is learned. The hops where the canceller holds its estimate back hold little echo.

## Tests

`echo/tests/residual.rs` runs the canceller and the suppressor on the simulated calls of ADR 0047, and takes what comes out apart exactly: the canceller passes near-end speech and noise through as they came, so what it leaves of the echo is its output less those; the suppressor's gains, hop by hop, are applied to each part through the same windows. The speakers that distort clip softly at 1.5 times the far end's RMS. The long room has a reverberation time of 0.6 s.

The figure for the echo is its power over what is left of it; for the near end, its power over what is left of it, so how much of its speech was lost. Measured in release, three seeds:

| Case | Checked | Canceller alone | Canceller, then suppressor |
|---|---|---|---|
| Echo alone, 3 to 11 s | > 32 dB, and 9 dB more than alone | 22.0 to 24.8 dB | 33.5 to 37.8 dB |
| Echo alone, 1 to 3 s | 4 dB more | 7.4 to 11.1 dB | 12.2 to 26.6 dB |
| Speakers that distort, 3 to 11 s | > 15 dB, and 4.5 dB more | 10.4 to 10.9 dB | 15.6 to 17.6 dB |
| Long room, 3 to 11 s | > 19.5 dB, and 6 dB more | 13.4 to 15.1 dB | 20.6 to 22.8 dB |
| A new room at 6 s, 6 to 8 s | 2 dB more | 3.7 to 9.2 dB | 5.9 to 12.9 dB |
| A new room at 6 s, 8 to 12 s | > 17 dB | | 18.2 to 22.8 dB |
| The other side as loud from 4 s, 4 to 11 s: echo | > 19.3 dB, and 1 dB more than the suppressor without the estimate (18.3 to 19.9 dB) | 17.4 to 18.6 dB | 19.8 to 21.8 dB |
| The other side as loud: its speech lost | < 0.45 dB | 0 dB (0.07 to 0.09 dB with the suppressor without the estimate) | 0.21 to 0.32 dB |
| The other side 10 dB quieter from 4 s, speakers that distort, 4 to 11 s: echo | > 13.8 dB, and 3.5 dB more (10.2 to 10.8 dB) | 9.2 to 9.7 dB | 14.3 to 16.6 dB |
| The other side 10 dB quieter, speakers that distort: its speech lost | < 1 dB | 0 dB (0.15 to 0.23 dB) | 0.65 to 0.83 dB |
| The far end silent from 4 to 10 s, as digital silence or as noise at −70 dBFS, while the other side talks from 4 s: its speech lost from 10 to 10.5 s | < 1.2 dB | 0 dB (0.07 to 0.09 dB with digital silence) | 0.09 to 1.03 dB |
| The same, from 10 to 11 s | < 0.8 dB | 0 dB (0.06 to 0.12 dB) | 0.10 to 0.68 dB |
| The same, echo from 10 to 12 s | more than without the estimate (12.7 to 19.6 dB) | 13.7 to 18.3 dB with digital silence | 14.6 to 22.3 dB |
| The noise floor at 0 dB, echo alone, one seed | > 28 dB | | 29.7 dB |

The tests also check, here and in `noise/tests.rs`:

- **With headphones,** where the canceller finds no echo, the output is exactly the noise suppressor's alone.
- **An estimate of zeros** gives exactly what `process` gives, and `process` gives exactly what it gave before this change.
- **`process` after `process_with_echo`,** as when the canceller is switched off during a call, gives what an estimate of zeros would: what was left of the echo still dies away.
- **A garbage estimate,** with a sample not finite or past ±8 in a hop, gives exactly what zeros in that hop give, and the output stays finite.
- **A muted microphone,** for two seconds or for four, the estimate zero too: what comes after is exactly the same.
- **The estimate is what was taken out:** sample by sample, what the canceller took out is the estimate times a factor from 0 to 1, and all of it in 619 of 700 hops (88%) after the first second, where the test asks for 85%; a muted hop gives an estimate of zeros. The canceller's output is exactly that of `process`.
- **A reset** forgets the leak and the residual; an estimate of another length than the samples is refused, by both.

**Breaking a part on purpose fails a test:**

- no overestimate;
- no tail;
- a leak that is not learned, or learned at its full rate whatever the estimate's share, or over 0.1 s;
- one band for all frequencies;
- no window on the estimate;
- the noise floor alone, or the echo floor alone;
- the residual left out of the SNR;
- a residual that stops dying away without an estimate, or that is forgotten once the estimate is zero, or a leak that does not learn from the last estimate still in the window once the estimate stops;
- a garbage estimate taken as it is;
- a reset that keeps the leak, or the residual;
- the background filter's estimate given instead of the foreground's;
- an estimate left over from the hop before.

No test tells apart from its absence the plain floor in bins with no residual, a shortcut that changes nothing but the cost. Learning the leak from digital silence too is not caught either: a muted microphone gives an estimate of zeros, which the leak does not learn from anyway. It still learns only from the noise estimate's windows, which costs nothing.

`process` costs what it did before this change: 38 to 39 µs per 10 ms at the median, against 37.7 to 40.1 µs before, measured in turn. With an estimate, it costs 50 to 51 µs; with the canceller, about 1.2% of one core. That was measured on the development machine (i5-11400H, release build, other programs busy), with `cargo test -p duydas-voice --release -- --ignored --nocapture`.

## Consequences

- Once settled, the others in a call hear 34 to 38 dB less of their echo instead of 22 to 25 dB; 16 to 18 dB less instead of 10 to 11 with speakers that distort, and 21 to 23 dB instead of 13 to 15 in a large room. In the first seconds, 12 to 27 dB instead of 7 to 11. While a new room is learned, the echo comes through 2 to 4 dB quieter.
- While both sides talk, 2 to 7 dB more of the echo is taken out than by the canceller alone (1.5 to 6 dB more than by the noise suppressor without the estimate), and the near end loses up to 0.83 dB of its speech, and up to 1.03 dB in the first half second after the far end starts talking over it. A suppressor that took more then would cut the near end's words.
- No delay is added: the noise suppressor's 10 ms is still all the chain adds.
- The app has to call the two with the estimate. If noise suppression is switched off altogether, residual echo is not suppressed either; with its floor at 0 dB, it still is. Nothing is suppressed in the first 100 ms of sound, before the noise estimate starts; the canceller has found no delay by then either.
- With speakers that distort, 16 to 18 dB is still well short of the 36 dB the true residual allows. A better estimate of what distortion adds, as from the far end's power over all frequencies, is left for when real devices show how much it matters.
- Not verified yet: listening tests, and real speakers, microphones and rooms.
- Next in step 7: SRTP and ICE/STUN, with an audited cryptography library (ADR 0021).
