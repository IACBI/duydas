# 0056. The call engine: devices, sockets and one voice thread

- Status: Accepted
- Date: 2026-12-19

## Context

The parts of a call are done, and all of them leave the machine to their caller. The audio layer (ADR 0043) calls back with samples on threads of its own, where nothing may wait. The media pipeline (ADR 0055) wants one owner, a hop of the microphone every 10 ms and a frame for the speakers every 20 ms. The transport (ADR 0054) takes and gives datagrams, and left finding this machine's addresses and binding sockets to this step.

The audio spike (ADR 0019) asks for a call between real devices, with its latency and its cost measured.

## Decision

`duydas_client::voice` runs a call. It is in `duydas-client`, which owns the client's I/O; `duydas-voice` stays free of threads, clocks and sockets.

### One thread owns the call

```text
microphone ── callback ──▶ ring ──▶┐                ┌──▶ ring ── callback ──▶ speakers
                                   │  voice thread  │
socket ── receiving thread ─ queue▶┘ media+transport└──▶ socket
```

- **The voice thread** owns `Media` and `Transport`, so neither is ever behind a lock. It parks until a callback, a datagram, a command or the next timer wakes it, and then does all there is to do: commands, datagrams, timers, playback, capture, reports.
- **The callbacks** copy samples to or from a ring, and unpark the voice thread. They take no lock and allocate nothing.
- **A receiving thread for each socket** waits in `recv_from` and passes datagrams on through one bounded queue of 256, which they share. Past that they are dropped and counted, as a network would drop them. The voice thread takes at most 64 before it sees to the audio again, so a flood cannot hold the audio up.

A wait on sockets and audio at once would save the receiving threads. std has none, and it would take code for each system; the event loop of step 8 will have one, and can take the sockets over.

### The rings

A ring has one writer and one reader. Its samples are `AtomicU32`s that hold each `f32`'s bits, with the counts of samples written and read as two more atomics. A count is published with release and read with acquire, so a sample is always seen written before it is read, without `unsafe`.

- **The microphone's** holds a third of a second. Samples that do not fit are lost, and as much silence takes their place once there is room, up to the ring's length. The echo canceller counts what is captured, and so stays lined up (ADR 0047); after a longer loss it has to line up again. Audio the device itself lost between two pieces is not made up: the audio layer says how often that happened, not how much was lost.
- **The speakers'** is kept as empty as it can be, as all in it is latency. The voice thread fills it, 20 ms at a time, until it holds at least one piece of the device's and a margin.
  - **A piece** is what the device takes at once, 10 ms at least and 100 ms at most. The PulseAudio backend hands over a larger piece in several calls of 10 ms, one right after the other, so calls within 2 ms of each other count as one piece. The larger of the last two counts. The device's first one, which fills its whole buffer, does not.
  - **The margin** starts at nothing. When the speakers ran dry since the voice thread last looked, it grows by 5 ms, up to 100 ms, and it does not come down again in the same call. Only what happens once the call is connected counts: the DTLS handshake holds the voice thread up for 14 to 20 ms, while there is nothing to hear yet, and will not do so again.

The volume is set in the media pipeline, before the echo canceller is told what is played. Set after it, every change of the volume would be a change of the echo's way, to be learned again: in the test below, the echo was then only 9 dB down in the two seconds after the volume went from a tenth back to whole, instead of over 30 dB.

### Addresses

The call uses the addresses of this machine that its traffic to the SFU leaves from. They are found by connecting a UDP socket to each of the SFU's addresses, which asks the system's routing table and sends nothing (RFC 8828 §6.2). One socket is bound to each address found, and these are the ICE agent's host candidates. The machine's other addresses are neither used nor told to the SFU. That is RFC 8828's mode 2 (§5.2), the one it recommends without the user's consent to more, with the SFU in place of the web application's host. An address that no socket can be bound to is left out, as long as another can.

The sockets are bound to those addresses, where RFC 8828 §6.1 suggests the wildcard address so that the traffic follows the routing table. Bound this way, a call stays on the path ICE checked. When the route changes during a call, as when a VPN comes up, the call does not move to the new one: it goes on where it was, or loses the SFU's consent within 30 s and is disconnected. Starting another is the caller's, with new credentials.

### The API

- `Call::start(&Config)` opens the devices and sockets. `local()` is what to tell the SFU: the ICE credentials, the candidates and the certificate's fingerprint. `connect(Description)` takes the same of the SFU's. Until then nothing is sent.
- `events()` is a channel that tells of `Connected`, and then of the end: `Refused` for a description ICE cannot use, `Failed`, or `Disconnected`. The devices are released before the end is told.
- `set_muted`, `set_volume` and `stats`.
- Dropping the `Call` says goodbye to the others, closes the transport and releases the devices before it returns. It is not to be dropped in an audio callback: on macOS the devices' streams share a thread, and would wait for each other.

## Measured

`cargo run --release -p duydas-client --example mouth_to_ear` runs two calls on this machine's devices, through a stand-in for the SFU that ends ICE, DTLS and SRTP as the SFU will, and delays and loses voice and reports. Chirps are played on the output device. The input device hears each one straight, and again once the call has carried it. The time between the two is what the call adds between a mouth and an ear: the capture buffer, the media, the network and the playback buffer, with the way from the output device to the input device once. The delays of the streams that play the chirps and hear them are in both, and so fall out. The example also times the devices alone, from handing a chirp to the output device to getting it from the input device.

**The latency,** with 20 ms each way and 1% of the packets lost, over ten calls of four chirps each:

| Devices | p50 | p95 | Range |
|---|---|---|---|
| PulseAudio 17.0, null sink | 116 ms | 117 ms | 106 to 117 ms |
| PipeWire 1.4.2, null sink | 121 ms | 121 ms | 106 to 121 ms |

All chirps came through, and nothing ran dry. The budget is 150 ms at p95. The latency hardly varies within a call, where one clock paces a null sink's both ends. Between calls it does, by how the devices' pieces happen to meet the call's frames.

On CI's runners, two runs of five calls each, with the Windows streams as ADR 0043 first had them:

| Devices | p50 | p95 | The devices alone |
|---|---|---|---|
| Windows, VB-CABLE | 200 and 208 ms | 211 and 213 ms | 97 to 107 ms |
| macOS on Apple silicon, BlackHole | 121 and 138 ms | 279 and 174 ms | 21 ms |
| macOS on Intel, BlackHole | 142 and 135 ms | 142 and 168 ms | 21 ms |
| Linux, PipeWire | 124 and 114 ms | 130 and 128 ms | 21 to 27 ms |
| Linux, PulseAudio (one run) | 116 ms | 116 ms | |

- **Windows is over the budget there.** The devices alone took about 75 ms more than on the other systems. WASAPI's buffers held 22 ms each way, so they cannot be all of it, and the rest is in the cable or in the system's mixing. Which has not been found out. With the streams as they are now, two runs gave 173 and 190 ms at p50, and 78 to 122 ms for the devices alone. What a real device takes is below.
- **The macOS runners stall,** which shows as speakers that ran dry up to 14 times in a call and as gaps in the devices' streams. The slow calls are those.

**The cost,** with five speaking, all with the same voice, over 10 s of a call:

| | Voice thread | With the devices' and the socket's threads |
|---|---|---|
| One chirp of 60 ms a second, this end muted | 2.2 to 2.7% of one core | 3.6 to 4.2% |
| The five and this end speaking without a pause | 3.6 to 4.7% | 5.2 to 6.2% |

That is processor time, from `/proc/<pid>/task/*/schedstat`. The example itself prints the voice thread's time by the clock (`Stats::busy`), which leaves out what waking the thread costs, and comes out 0.3 to 0.7% lower. So **the budget of 4% is missed when everybody speaks without a pause.** A conversation, where most are silent most of the time, lies between the two, and has not been measured.

Without a pause, about 2.9% of a core by the clock goes to the microphone's side: echo cancellation, noise suppression and Opus. The media pipeline alone takes 2.5 to 3.4% in its own benchmark (ADR 0055), where nothing sleeps between its steps. Opus at complexity 5 instead of its default of 9 took about 0.5% off that benchmark. What it costs in quality has not been measured, so the default stays.

**Through the air,** on the development machine under Windows 11, from its own speakers to its own microphone (Realtek), ten calls of four or five chirps in each run:

| | p50 | p95 | Range | The devices alone |
|---|---|---|---|---|
| Streams as ADR 0043 first had them | 177 ms | 189 ms | 159 to 190 ms | 77 to 79 ms |
| Raw capture, and 11 ms queued for playback | 140 ms | 153 ms | 120 to 156 ms | 32 to 36 ms |
| The handshake no longer counted as well | 140 ms | 141 ms | 123 to 141 ms | 33 to 36 ms |

The last run is **within the budget of 150 ms**; the second was 3 ms over it, and the first 39. Each row is one run, and calls differ by how the devices' pieces meet the call's frames, so not all of the last 11 ms need be the handshake's: it cost 5 ms in half of the calls. The chirps came back 18 to 22 dB down. 50 of 50 came through in the first run, 40 of at least 40 in the second and 37 of at least 40 in the last: one call brought 1 of 4, and why is not known. The voice thread took 0.9 to 1.7% of one core by the clock. The microphone lost audio 6 to 14 times in the first call of each run, and 3 times in the second call of the second run. One more run, between the first two, is left out, because the speakers were turned up only halfway through it; its four loud calls gave 120 to 140 ms at the median.

So the devices' part was looked into, with one short call each and the speakers turned down. A few ms between rows mean little:

| | The devices alone |
|---|---|
| As above | 79 ms |
| Raw playback | 81 ms |
| Raw capture | 43 ms |
| 11 ms queued for playback rather than 22 | 61 ms |
| Both raw, and 11 ms queued | 37 ms |

The driver offers no period shorter than 10 ms, raw or not. Capture is now raw, and playback keeps 11 ms queued (ADR 0043).

In the second run of ten calls the speakers had run dry once in five of them, always once, which cost each of those calls 5 ms. It was the handshake: in silent calls with a log, they ran dry 88 to 130 ms after the start, before the call was connected. In the last run they still did in five calls, and it cost them nothing.

All but the runners' figures and the runs through the air was measured in containers on the development machine (i5-11400H, Linux in a virtual machine under Windows 11).

## Verification

- **The ring:** samples come out as they went in, around its end and when the counts wrap; no more are taken than fit; a million pass between two threads in order.
- **The callbacks:** lost microphone audio is counted and made up with as much silence, which nothing overtakes; the speakers run dry only once the call has played; a piece is what a burst of calls takes, and the first one does not count; both callbacks wake the voice thread.
- **Playback** keeps a piece of the device's ahead, to the next whole frame; more for a device that takes more at a time; 5 ms more when it ran dry, to 100 ms at most, and nothing for what ran dry before the call connected; never past the ring.
- **The volume** is the one set. An echo stays over 30 dB down when it goes from a tenth back to whole.
- **The network:** a flood does not hold the audio up, and datagrams past the queue are dropped and counted. An IPv4 address written as an IPv6 one is taken for what it is.
- **A whole call** on a virtual sound card, over UDP on the loopback interface: two calls connect and their reports answer each other. Chirps come through, with a median from 70 to 250 ms; on the development machine it was 76 to 106 ms, with 20 ms on the network. Nothing from before the call connected is made into packets. Muted, a call sends no more voice. Junk on its port, of each kind the transport tells apart, changes nothing. Dropping a call releases its devices, and the other end hears its goodbye.
- **The ends:** a description ICE cannot use, and one without candidates, end the call. The devices are released, then the end is told, and then the channel closes. A device that does not open, and no server to reach, are errors of `Call::start`. A disconnection by the SFU's silence is tested in the transport (ADR 0054), not here.
- **In CI,** the example runs on virtual devices on Windows (VB-CABLE), macOS (BlackHole, on both architectures) and Linux (PulseAudio and PipeWire). It fails unless more than half of the chirps come through within 250 ms. Runners are too uneven to hold the budget there.

Of 51 deliberate breakages, 50 fail a test, 5 of them by hanging one. They cover the ring's counts and publishing; the callbacks' silence, counting, pieces and wakes; the margin, the bounds and the volume; each step of the voice thread's turn, left out; what is told of the end; and the bounds on datagrams. The first run found gaps, and the tests above were added for them. The one left would let captured audio overtake the silence owed when the voice thread makes room between the two. That takes two threads at the right moment, and no test brings it about.

## Consequences

- **The audio spike** (ADR 0019) has its answer: the latency is within the budget on Linux with virtual devices, and over it on a Windows runner through a virtual cable that is slow by itself; the processor time is over its budget at the worst. Through the air on Windows it is within the budget, since the streams were changed and the handshake no longer counts against the margin.
- **`duydas-client` has its first part.** What Phase 4 still needs of the client for voice is signalling, choosing devices in the UI, and TURN. The app does not use the engine yet.
- **Open:**
  - The latency through the air on macOS and Linux, and on other machines with Windows.
  - The processor time when everybody speaks at once.
  - The voice thread runs at normal priority. A busy machine shows as the speakers running dry, and the margin answers that with latency.
  - The margin does not come down again in a call.
  - When the speakers run dry, the echo canceller is not told of the silence played. It finds the echo's new place by itself (ADR 0047).
  - Clock drift between the microphone and the speakers is not handled in the echo canceller (ADR 0047).
  - A call does not follow a change of the route.
