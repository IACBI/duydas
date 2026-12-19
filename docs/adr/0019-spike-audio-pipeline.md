# 0019. Spike: audio pipeline

- Status: Accepted (latency within budget through the air on Windows, and on Linux with virtual devices; processor time over budget at the worst)
- Date: 2026-11-21, revised 2026-12-19

## Context

Voice has to be built from parts whose sum decides whether it is usable: the devices, echo cancellation, noise suppression, the codec, the jitter buffer and the transport. When this spike was planned they were cpal, nnnoiseless and str0m (ADR 0006), with webrtc-audio-processing or the system's own voice processing for echo cancellation. ADR 0021 replaced them all with in-house parts, except for Opus and the cryptography, which are vendored.

## Decision

Run a call over the in-house parts, from a microphone to speakers, on all three systems, and measure the mouth-to-ear latency and the processor time. Pass means both within their budgets ([performance.md](../performance.md)), and a build that CI reproduces.

The call engine that runs it stays as part of the client: [ADR 0056](0056-call-engine.md).

## Results

- **Latency on Linux: within the budget,** with null sinks, in containers on the development machine: 117 ms at p95 on PulseAudio and 121 ms on PipeWire, over ten calls each, with 40 ms of round trip and 1% loss. The budget is 150 ms. On CI's runners, macOS is at 121 to 142 ms at the median, with slower calls when the runner stalls. Windows was at 200 to 208 ms, over the budget, through a virtual cable and before the change below, and at 173 and 190 ms after it, in two runs. The devices alone took about 100 ms there before it, against 21 to 27 ms elsewhere.
- **Latency through the air: within the budget.** On Windows, from the development machine's own speakers to its own microphone, 140 ms at the median and 141 ms at p95 over ten calls. At first it was 177 and 189 ms, of which the devices alone took 77 to 79 ms; raw capture and a shorter queue for playback brought those to 33 to 36 ms, and the DTLS handshake no longer adds to the latency of the call after it (ADR 0056).
- **Processor time: over the budget at the worst.** With five speaking and this end too, none of them pausing, the voice thread takes 3.6 to 4.7% of one core, and 5.2 to 6.2% with the threads of the devices and the socket. The budget is 4%. With one short chirp a second instead, all of it takes 3.6 to 4.2%. A conversation lies between the two, and has not been measured.
- **The build: pass.** Everything is built from the repository, with the platform's C compiler for Opus and Mbed TLS, and CI runs the call on Windows, macOS and Linux.
- **Echo cancellation and noise suppression are our own** (ADR 0046 to 0048), rather than the system's, so they behave alike everywhere and can be tested without a device.

## Not verified

- The way through the air on macOS and Linux, and on more than one machine with Windows. `cargo run --release -p duydas-client --example mouth_to_ear` measures it on a machine whose microphone hears its speakers.
- Processor time on Windows and macOS. CI checks there that a call through a virtual device brings more than half of the chirps within 250 ms.

## Consequences

Phase 4 builds voice on the in-house parts. Nothing measured here calls for the fallback of ADR 0006, a LiveKit server of one's own; the SFU itself is still to be built.
