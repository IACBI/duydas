# 0043. Audio I/O: one stream API, WASAPI on Windows

- Status: Accepted
- Date: 2026-12-11

## Context

Voice channels need the microphone and the speakers. ADR 0006 planned cpal for this. Under ADR 0021 it is now step 7: audio input and output on each system, written in-house. Echo cancellation, noise suppression, a jitter buffer and the voice transport come after it in the same step.

What the voice path needs from the device layer:

- **Opus's own format:** 48 kHz, 20 ms frames, float samples. A layer that hands over exactly this keeps resampling and format conversion out of the voice code.
- **Little latency:** the mouth-to-ear budget is 150 ms p95 (docs/performance.md), and the network, the jitter buffer and the codec need most of it. The device layer should add tens of milliseconds, not hundreds.
- **Little CPU:** voice with five speakers and noise suppression has to stay under 4% of one core.
- **Devices that change:** headsets get plugged in and out during calls, and users switch defaults in the middle of one.

Like the window layer (ADR 0023), this is done system by system, Windows first. This ADR records the API and the Windows backend. CoreAudio and ALSA/PipeWire will add their own sections.

## Decision

### The API

`duydas_sys::audio` has the same shape on every system:

- **`capture(config, on_input)` and `play(config, on_output)`** start a stream and return once the device runs, or with the reason it could not. The callback gets interleaved `f32` samples. For playback the buffer comes zeroed, so a callback with nothing to say leaves silence.
- **Always 48 kHz (`RATE`), mono or stereo.** The callback never sees the device's own format.
- **`Config::device` is a `Device::id` from `devices(direction)`, or `None` for the default device for calls.** A stream on the default follows it: it moves when the user picks another default and when the device goes. A stream on a named device that goes reports `Error::Lost` and stays stopped.
- **A `Stream` stops when dropped.** `drop` returns once the callback has returned for the last time, so state the callback borrows can go right after it. A callback may drop its own stream; the stream then ends when the callback returns.
- **`Stream::stats()` and `Stream::failed()`** say how the stream is doing: frames passed, gaps (audio lost because the callback fell behind the device), moves to another device, the size of the system's buffer, and why it is not running now, if it is not.
- **A callback that panics stops its stream** with `Error::Panicked`. The panic never crosses into the system, and a buffer the engine lent is given back before the stream closes. Release builds of the app abort on a panic (`panic = "abort"`), so there the process ends instead. That is the app's choice for every panic, not this API's.
- **Other systems return `Error::Unsupported`** until their backend lands.

The callback runs on the stream's own thread, where being late is heard. It should not block, take locks that other threads hold for long, or allocate much. The voice pipeline will move frames to and from it through lock-free queues.

### Windows: WASAPI in shared mode

- **Shared mode, with the engine doing the conversion.** The stream asks for 48 kHz float with `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY`. The audio engine resamples and remaps channels to the device's mix format, so every device looks the same and no resampler is needed in this step. Exclusive mode would take the device away from every other program, which is wrong for a chat app.
- **Event-driven, with a 20 ms buffer.** That is two of the engine's usual 10 ms periods, so one late wake is not yet a gap. The engine reports 1,056 frames (22 ms) for it on the development machine. A playback stream fills its buffer through the callback before it starts, so it never starts with a gap.
- **One thread per stream.** The thread joins COM's multithreaded apartment and asks the multimedia class scheduler for the "Pro Audio" task (`AvSetMmThreadCharacteristicsW`; without avrt.dll it runs at normal priority). It waits on stop, on default changed (for a stream that follows the default), and on the ready event of the client it has open. Stop wins when several are set. Each client gets a fresh event, so a signal one left behind cannot wake the next.
- **A stream that goes quiet is checked.** An event-driven stream is woken every period, so a second without a wake means something is wrong. The engine does not always say so: a change of the device's format or a restart of the audio service can end a stream without a default-device change. The thread then asks the client for its padding, and an error there counts as losing the device. A stream that has lost its default device looks for one again at the same pace.
- **Capture** drains the packets waiting each time it wakes, up to a buffer's worth (always at least one packet). It then waits again, with its own event set, so a callback slower than the device cannot keep stop from being seen. Between packets it checks stop too, so a callback that dropped its own stream is not called again. A silent packet reaches the callback as zeros, and a discontinuity after the first packet counts as a gap. A buffer that is not 4-byte aligned is copied rather than read in place.
- **Playback** fills the room the engine has each time it wakes. The engine's buffer is zeroed before the callback sees it. If the engine has nothing queued, before the callback or after it, it ran dry, and that counts as a gap.
- **The default device for calls** is `eCommunications`, the one Windows' Sound settings call "Default Communication Device". An `IMMNotificationClient` of ours, implemented as a COM object by hand like the UI Automation providers (ADR 0042), signals the stream's thread when that default changes for the stream's direction. `AUDCLNT_E_DEVICE_INVALIDATED` also sends a stream that follows the default to the new one. A change that leaves the stream where it was, such as A to B and back to A before the thread looks, reopens nothing, and only a stream that ends up on another device counts a move.
- **`devices()` runs on a short-lived thread of its own,** so it does not matter what the caller's thread did with COM.
- **Errors:** `AUDCLNT_E_DEVICE_INVALIDATED` is `Lost`, `AUDCLNT_E_DEVICE_IN_USE` is `Busy`, and `E_NOTFOUND` or `AUDCLNT_E_SERVICE_NOT_RUNNING` is `NoDevice`. `E_ACCESSDENIED` is `Denied`: Windows' privacy settings can keep desktop programs from the microphone, and the app will have to tell the user where to change that. Anything else is `Os`, with the call and its code.
- **Libraries:** ole32.dll and avrt.dll are loaded from System32 at run time, as for UI Automation. The COM plumbing the two share (interface pointers that release themselves, GUIDs, the loader) moved to `duydas-sys`'s `com` module. The interface tables are written by hand from the Windows SDK's headers, and their layouts are checked at compile time where the headers pack them.

### Tests

The Windows tests use real devices:

- **Tones played come back.** A quiet tone (about −26 dBFS) is played in mono and in stereo, and heard again in stereo: through WASAPI loopback of the default device for calls, or, where VB-CABLE is installed, from the cable's output after playing into its input. The second is how CI hears it, because loopback on GitHub's Windows runners hears only silence while the cable carries the tone. Goertzel's algorithm must find the tone at least 100 times stronger than at 440 and 3,000 Hz.
- **The sample rate matches the wall clock.** Samples must come within 5% of 48,000 a second. A format the engine misread on both sides would still sound right through loopback. Forcing a wrong rate into the format, and forcing a mono format under a stereo callback, both make the test fail.
- **Stereo keeps its sides.** The stereo stream plays a different tone on each side, and the loopback is stereo too. Each side must hold its own tone and not the other's.
- **The rest:**
  - devices are listed with names and at most one default;
  - a stream on a device named by its id plays;
  - a microphone delivers samples;
  - dropping a stream waits for a callback under way, and no call comes after;
  - a callback can drop its own stream;
  - a callback slower than the device loses audio, which both directions count as gaps, and its stream still stops at once;
  - a callback that panics at the start or later stops its stream with `Panicked`;
  - an unknown device id is `NoDevice`;
  - more than two channels are refused.

  Removing the bound on a capture pass, or the check that keeps a callback from joining its own thread, makes the tests fail.

Without a device the tests say so and pass, unless `DUYDAS_REQUIRE_AUDIO` is set. GitHub's Windows runners have no sound card, so CI installs VB-CABLE, a virtual one. Its driver package must match a pinned SHA-256, and `devcon` from LABSN/sound-ci-helpers, pinned to a commit, creates the device. On the runner the cable's playback endpoint is called "Speakers", and the privacy settings keep desktop programs from recording, so the step allows that in the registry. It then sets `DUYDAS_REQUIRE_AUDIO`. Locally, a test that finds no device or no permission says so and passes.

On the development machine (Windows 11, Realtek), loopback measures 47,960 samples a second, and the tests saw no gaps.

## Consequences

- The voice pipeline gets 48 kHz float on every system and never deals with device formats. The cost on Windows is the engine's resampler where the device runs at another rate. That runs in the audio service, not in our process.
- Each direction adds a 20 ms buffer plus the engine's period, about 30 ms. That leaves most of the 150 ms budget for the network and the jitter buffer. Mouth-to-ear has not been measured with a physical loopback yet; that waits for the full voice pipeline (issue #13).
- Streams do not declare themselves as communications (`AudioCategory_Communications` through `IAudioClient2::SetClientProperties`). They do open the default device for calls, though, and Windows may count that as communication activity and lower other programs' audio, as the user's Sound settings say. Whether echo cancellation is our own or the system's is still open (issue #13). Declaring the category is how the system's would be asked for, and it is there only where the device's audio effects offer it.
- Not tested yet: Bluetooth hands-free devices, which switch profile when a communications stream opens; a device unplugged during a test run; and CPU use, which will be measured with the voice pipeline against its 4% budget.
- CoreAudio and ALSA/PipeWire implement the same API next. Where a system cannot convert formats for us, that backend brings a resampler of its own.
