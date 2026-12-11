# 0043. Audio I/O: one stream API, WASAPI on Windows, CoreAudio on macOS and the PulseAudio protocol on Linux

- Status: Accepted
- Date: 2026-12-11

## Context

Voice channels need the microphone and the speakers. ADR 0006 planned cpal for this. Under ADR 0021 it is now step 7: audio input and output on each system, written in-house. Echo cancellation, noise suppression, a jitter buffer and the voice transport come after it in the same step.

What the voice path needs from the device layer:

- **Opus's own format:** 48 kHz, 20 ms frames, float samples. A layer that hands over exactly this keeps resampling and format conversion out of the voice code.
- **Little latency:** the mouth-to-ear budget is 150 ms p95 (docs/performance.md), and the network, the jitter buffer and the codec need most of it. The device layer should add tens of milliseconds, not hundreds.
- **Little CPU:** voice with five speakers and noise suppression has to stay under 4% of one core.
- **Devices that change:** headsets get plugged in and out during calls, and users switch defaults in the middle of one.

Like the window layer (ADR 0023), this was done system by system, Windows first. This ADR records the API and the backends for Windows, macOS and Linux.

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

### macOS: CoreAudio through AUHAL

- **One AUHAL unit per stream** (`kAudioUnitSubType_HALOutput`), opened, watched and reopened by a thread of the stream's own. The callbacks run on the HAL's IO thread for the device, which CoreAudio already schedules for real time.
- **Playback** gives the unit 48 kHz float, and the unit converts rate and channels for the device. A mono stream goes to both sides of the device's stereo pair (`kAudioDevicePropertyPreferredChannelsForStereo`) through the unit's channel map; without one the unit would give it to the first channel only. A stereo stream on a mono device is mixed down to (L+R)/2, which the unit would otherwise do by dropping the right side.
- **Capture** gets no rate conversion from AUHAL (Apple's TN2091), so the unit gives float at the device's own rate and an AudioConverter of ours takes it to 48 kHz. The converter is given each piece once and asked for more until it has used it all, so it never reads a buffer after the callback returns. The channel map picks the device's stereo pair for a stereo stream, and the pair's first channel for a mono one (channel 1 where the device names no pair).
- **The default device** is `kAudioHardwarePropertyDefaultInputDevice` or `…DefaultOutputDevice`. macOS has no separate default for calls. A listener block on a global dispatch queue hears changes to the defaults and to the device list, and wakes every stream. On each device in use, plain listeners count `kAudioDeviceProcessorOverload` as a gap and wake the stream when the device's rate changes. A capture stream then reopens with a converter for the new rate. Right after a change a new unit can still show the old format, so a unit that opens stale is tried again every 20 ms, up to 50 times. Once a second the stream's thread checks that the device is alive, at the same rate, and still calling, so a listener that never fires costs at most a second.
- **A named device** is found by its UID through `kAudioHardwarePropertyTranslateUIDToDevice`. The stream is `Lost` only when the HAL says so: it knows no device with that UID, the device no longer goes the stream's way, or `kAudioDevicePropertyDeviceIsAlive` is 0. A query that fails is asked again on the next wake.
- **The IO thread waits for nothing.** The callback's state sits behind a lock that only a closing unit takes, and the IO thread only tries it. Everything else it touches is atomic: it counts frames and gaps, and wakes the stream's thread by setting a flag and unparking it, which keeps a wake that comes before the thread parks. A panic, a failed render, a failed conversion or a call for more frames than the unit said it would ask for wakes the thread, which reopens the unit, with room for that many frames, or reports the panic. A converter that failed may still hold its input, so nothing more is rendered into that buffer until the reopen. One thing on the IO thread is not ours: a callback that panics runs the process's panic hook there first, and Rust's default hook writes to stderr, which takes its lock. Release builds of the app abort on a panic anyway.
- **Closing a unit** marks it closed, stops it, and waits for any call already under way before it uninitializes and disposes of it. The state the calls use is freed only when stopping and disposing both succeeded. Otherwise the unit might call again, so the state is leaked rather than risked.
- **Dropping a stream** stops its unit and waits for it, except on a CoreAudio IO thread: streams on one device share that thread, which must not wait for itself. A stream dropped in any stream's callback is not waited for. Its own thread stops it, and a call of its own under way may end after the drop returns. The API documents this.
- **`Stream::stats().buffer`** is the device's IO buffer (`kAudioDevicePropertyBufferFrameSize`) plus its safety offset, at its rate.
- **Errors:** `kAudioHardwareBadDeviceError` and `kAudioHardwareBadObjectError` are `Lost`, `kAudioHardwareNotRunningError` is `NoDevice`, `kAudioDevicePermissionsError` (another process has the device to itself) is `Busy`, and anything else is `Os`. Before capture, `+[AVCaptureDevice authorizationStatusForMediaType:]` says whether the user denied the microphone or a policy restricts it, and either is `Denied`. While the user has not been asked, opening the microphone asks.
- **Libraries:** CoreAudio, AudioToolbox and CoreFoundation are linked as system frameworks. AVFoundation is loaded at run time, only when a stream captures. The listener block is a global Objective-C block built by hand, and the Objective-C runtime module moved out of the Cocoa window backend so that audio can use it.

### Linux: the PulseAudio protocol, served by PipeWire and PulseAudio

- **The sound server, not ALSA.** Linux desktops run a sound server, PipeWire on most current distributions and PulseAudio on the rest, and it owns the devices: it mixes programs, follows the user's default, and moves streams between devices. A program that opens ALSA itself goes around all of that, and may not get the device at all. Both servers speak PulseAudio's native protocol, PipeWire through pipewire-pulse, so one client reaches either.
- **Written from PulseAudio's sources, with no library and no `unsafe`.** The client sends and reads the protocol's frames and tagstructs over `std::os::unix::net::UnixStream`. It is written from PulseAudio's `pstream.c`, `tagstruct.c`, `protocol-native.c` and `pulse/stream.c`, and checked against pipewire-pulse's sources. It speaks version 35 and offers no shared memory, so audio travels inline in the socket. PipeWire's own protocol would need shared-memory buffers passed as file descriptors, which std cannot do without `unsafe`. Every value read is type-checked, and a frame over 4 MB or one that claims shared memory ends the connection.
- **Connecting.** The socket is the first local one `PULSE_SERVER` names (servers over the network are not used, nor one that a `{machine id}` prefix gives to another machine), otherwise `native` in `PULSE_RUNTIME_PATH`, `$XDG_RUNTIME_DIR/pulse` or `/run/user/<uid>/pulse`. Both servers trust a client of the same user from the socket's credentials, which Linux attaches on its own once the server asks for them. The PulseAudio cookie (`PULSE_COOKIE`, `pulse/cookie` in `$XDG_CONFIG_HOME` or `~/.config`, or `~/.pulse-cookie`) is sent too, for a server set up to ask for it. libpulse sends its credentials explicitly, which std cannot do. PulseAudio may read a first `AUTH` before it has asked for them; it refuses that one but keeps the connection, so a refused `AUTH` is sent once more. Servers older than protocol 13 (PulseAudio 0.9.11) are refused as `Unsupported`.
- **The server converts.** A stream asks for 48 kHz float in its own channel layout, and the server resamples and remixes to and from the device, so this backend needs no resampler of its own either.
- **One connection and one thread per stream.** The thread waits on the socket, at most 100 ms at a time so that deadlines are seen, for the server's requests and its captured audio, and calls back from there. A frame that comes a little at a time is kept between waits, and a command waits 5 s at most for its reply, whatever else comes meanwhile. A wait that a stop and a resume of the process cut short goes on. After each frame it waits for, it reads what else has come without waiting. pipewire-pulse sends a client nothing new while the client has not read what it sent, and keeps the audio in its own buffer, which can hold seconds; a client that read one frame per pass fell behind that way, unseen.
- **Playback** asks for 20 ms in all, with `ADJUST_LATENCY`, and leaves to the server how much of it starts playback and how much it asks for at a time. The stream fills what the server asks for first before `play` returns, so playback starts with the stream's audio rather than waiting for it; a server that then runs dry still counts as a gap. Each call fills at most 10 ms. The server's `UNDERFLOW`, and an `OVERFLOW` if its queue ever refuses audio, count as gaps.
- **Capture** asks for 10 ms pieces. Captured audio waits in a backlog of the stream's own for the callback, which gets at most 10 ms a call and whole frames only. When more than 100 ms waits, everything but the newest 10 ms is dropped and counted as a gap. Neither server says when it drops captured audio for a slow client.
- **The default device** is the server's default sink or source. A stream on the default is created without a device and may be moved, and both PipeWire and PulseAudio 15 and later move it when the default changes or its device goes. The stream subscribes to the server's changes, and asks for the defaults once it has been created, so a change while it opens is not missed. The answer comes to the stream's loop, which takes all else that comes for the stream meanwhile. When the default changes and the server has not moved the stream there within 500 ms (an older PulseAudio, or a device remembered for the program by `module-stream-restore`), the stream opens again on the default by name, asking the server which it is on every try. If the server still puts it elsewhere, as WirePlumber may, it stays there until the default changes again. A request for the defaults that has had no answer in 5 s is sent again. A stream that has had no request and no audio for 2 s, while its device is not suspended, opens again too.
- **A named device** is a sink or source name from `devices`. It is looked up first, because the servers refuse a stream on a device that is not there with different codes (PulseAudio's `INVALID` for a name it would not give a device, pipewire-pulse's `IO`), where a lookup says `NOENTITY`. A create refused for another reason is looked up again, for a device that went in between. The stream asks not to be moved, and must be created on the device named: WirePlumber may link a stream elsewhere when its device goes during the request, and such a stream is refused as `NoDevice`. It is `Lost` when the server kills it or moves it to another device, when the device's removal comes through its subscription (pipewire-pulse may suspend such a stream rather than kill it), or when the connection fails.
- **The buffer** reported in `stats` is what the server buffers for the stream and the device's latency, updated when the server moves the stream or changes its playback buffer.
- **Devices** are listed with their descriptions as names. A source that monitors a sink hears what the sink plays, not a microphone, so it is listed only when it is the default, but it can still be opened by name.
- **Dropping a stream** sets its stop flag, shuts the socket down, which wakes the thread wherever it waits on the server, and joins the thread, except from the stream's own callback. A new connection's socket is published before its handshake, so a drop also cuts a slow handshake short. `connect` has no timeout in std, and a shut socket does not cut short reading the cookie from a file, so a drop that comes while the thread does either during a reopen does not wait for it: the thread ends by itself afterwards, when it sees the stop flag, without another call.
- **Errors:** `ACCESS` is `Denied`, `NOENTITY` or no server is `NoDevice`, `BUSY` is `Busy`, `KILLED` is `Lost`, `VERSION` or `NOTSUPPORTED` is `Unsupported`, and anything else is `Os`, with the command and the code. A stream that fails for good lets go of its connection, so the server closes the stream.
- **Not done yet:** the thread runs at normal priority; real-time scheduling through RTKit would need D-Bus calls of its own. Streams do not set `media.role` to `phone`, which would let PulseAudio load its own echo cancellation; whether that is ours or the system's is still open (issue #13).

### Tests

The tests use real devices on every system, and `audio/tests.rs` holds the ones the backends share. Each backend says how to reach its devices: where to play and where to hear it back.

On Windows:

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

On macOS the shared tests run too, and play into BlackHole 2ch, a virtual loopback device, and hear it back from the same device. Three more tests are macOS's own:

- **A stream on the default follows it.** The default output, then the default input, moves from BlackHole 2ch to BlackHole 16ch while a stream runs. The stream must move once and keep being called. A change to the other direction's default must not move it again.
- **A named device that goes is `Lost`.** The stream plays on a private aggregate device over BlackHole 2ch, which the test then destroys. The stream must report `Lost` and not be called again.
- **A device whose rate changes is still converted.** A capture stream opens on BlackHole 2ch at 48 kHz, and the device then switches to 44.1 kHz. The stream must still pass 48,000 frames a second, within 5%, and the tones must still be heard.

Both rate checks measure over a stretch in which the device reported no overload, taking the first of three such stretches. The Intel runner's virtual machine now and then misses the device's deadline: the HAL reports it, and the frames it lost say nothing of the rate. A wrong conversion is wrong in every stretch.

The first and the last change system settings, so they run only where `DUYDAS_REQUIRE_AUDIO` is set. CI installs BlackHole 2ch and 16ch 0.7.1 from their pinned packages (SHA-256 checked) and restarts `coreaudiod`. GitHub's macOS images already grant the runner microphone access. The tests run on Apple silicon (`macos-latest`) and on Intel (`macos-15-intel`), where calls follow the other ABI.

On Linux the shared tests run too, against a null sink, `duydas_test`: they play into it and hear it back from its monitor. Three more tests are Linux's own:

- **A stream on the default follows it.** A null sink is loaded, and the default sink, then the default source (its monitor), moves to it while a stream runs. The stream must move at least once, end up there, and keep being called there.
- **A named device that goes is `Lost`.** A stream plays on a null sink, then captures from its monitor, and the sink's module is unloaded. The stream must report `Lost` and not be called again.
- **The server answers** where audio is required.

Both change the server's devices and defaults, so they run only where `DUYDAS_REQUIRE_AUDIO` is set: a local `cargo test` leaves the user's sound alone.

Unit tests check the tagstruct values both ways, refuse values of the wrong type or cut short, read sink and source lists as each protocol version from 13 to 35 sends them, and pick a local server from a `PULSE_SERVER` list.

CI runs them twice on Ubuntu, against PulseAudio and against PipeWire with pipewire-pulse and WirePlumber under a D-Bus session, whose packages conflict. `.github/scripts/linux-audio.sh` starts a server of its own, with its own runtime, config and state directories, a session bus of its own for PipeWire, and `PULSE_SERVER` pointing at it, so it stays apart from a desktop's. It starts WirePlumber once PipeWire listens, makes the null sink the default sink and its monitor the default source, retrying until WirePlumber is ready and failing if they do not take, and sets `DUYDAS_REQUIRE_AUDIO`. A sound card runs on its own clock, but PulseAudio's null sink does not: while nothing plays into it, and after a suspend, it renders its monitor in blocks of up to 2 s. So under PulseAudio the script plays silence into the sink all along and unloads `module-suspend-on-idle`, and the follow test plays silence into its new sink and waits until it runs before switching. Locally, the tests ran in Docker on Ubuntu 24.04 against PulseAudio 16.1 and PipeWire 1.0.5.

## Consequences

- The voice pipeline gets 48 kHz float on every system and never deals with device formats. The cost on Windows is the engine's resampler where the device runs at another rate. That runs in the audio service, not in our process.
- Each direction adds a 20 ms buffer plus the engine's period, about 30 ms. That leaves most of the 150 ms budget for the network and the jitter buffer. Mouth-to-ear has not been measured with a physical loopback yet; that waits for the full voice pipeline (issue #13).
- Streams do not declare themselves as communications (`AudioCategory_Communications` through `IAudioClient2::SetClientProperties`). They do open the default device for calls, though, and Windows may count that as communication activity and lower other programs' audio, as the user's Sound settings say. Whether echo cancellation is our own or the system's is still open (issue #13). Declaring the category is how the system's would be asked for, and it is there only where the device's audio effects offer it.
- Not tested yet: Bluetooth hands-free devices, which switch profile when a communications stream opens; a device unplugged during a test run; and CPU use, which will be measured with the voice pipeline against its 4% budget.
- macOS runs no resampler of ours for playback, and capture uses the system's AudioConverter, so this step still needs no resampler written in-house.
- The macOS backend has only run in CI, on virtual devices: the development machine is not a Mac. Not tested there yet: real microphones and speakers, Bluetooth devices, the microphone permission prompt, a device unplugged during a stream, and sleep and wake.
- On Linux the sound server converts, so the whole device layer still needs no resampler of ours. A system with no sound server, ALSA alone, gets `NoDevice`.
- The Linux backend has run against null sinks only, in Docker and in CI. Not tested there yet: real microphones and speakers, Bluetooth devices, a device unplugged during a stream, sleep and wake, PulseAudio before 15, and CPU use.
