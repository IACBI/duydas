# 0019. Spike: audio pipeline

- Status: Accepted (latency within budget on Linux with virtual devices; processor time over budget at the worst; real devices pending)
- Date: 2026-11-21, revised 2026-12-19

## Context

Voice has to be built from parts whose sum decides whether it is usable: the devices, echo cancellation, noise suppression, the codec, the jitter buffer and the transport. When this spike was planned they were cpal, nnnoiseless and str0m (ADR 0006), with webrtc-audio-processing or the system's own voice processing for echo cancellation. ADR 0021 replaced them all with in-house parts, except for Opus and the cryptography, which are vendored.

## Decision

Run a call over the in-house parts, from a microphone to speakers, on all three systems, and measure the mouth-to-ear latency and the processor time. Pass means both within their budgets ([performance.md](../performance.md)), and a build that CI reproduces.

The call engine that runs it stays as part of the client: [ADR 0056](0056-call-engine.md).

## Results

- **Latency: within the budget where it was measured,** on Linux with null sinks, in containers on the development machine: 117 ms at p95 on PulseAudio and 121 ms on PipeWire, over ten calls each, with 40 ms of round trip and 1% loss. The budget is 150 ms. On CI's runners, macOS is at 121 to 142 ms at the median, with slower calls when the runner stalls. Windows is at 200 to 208 ms, over the budget, through a virtual cable: there the devices alone take about 100 ms, against 21 to 27 ms elsewhere.
- **Processor time: over the budget at the worst.** With five speaking and this end too, none of them pausing, the voice thread takes 3.6 to 4.7% of one core, and 5.2 to 6.2% with the threads of the devices and the socket. The budget is 4%. With one short chirp a second instead, all of it takes 3.6 to 4.2%. A conversation lies between the two, and has not been measured.
- **The build: pass.** Everything is built from the repository, with the platform's C compiler for Opus and Mbed TLS, and CI runs the call on Windows, macOS and Linux.
- **Echo cancellation and noise suppression are our own** (ADR 0046 to 0048), rather than the system's, so they behave alike everywhere and can be tested without a device.

## Not verified

- The way through the air, with real speakers, a room and a microphone. A first run on Windows, with the speakers too quiet to trust it, pointed to 170 to 177 ms, over the budget (ADR 0056). `cargo run --release -p duydas-client --example mouth_to_ear` measures it on a machine whose microphone hears its speakers.
- Latency with real devices on Windows and macOS, and processor time on both. CI checks there that a call through a virtual device brings more than half of the chirps within 250 ms.

## Consequences

Phase 4 builds voice on the in-house parts. Nothing measured here calls for the fallback of ADR 0006, a LiveKit server of one's own; the SFU itself is still to be built.
