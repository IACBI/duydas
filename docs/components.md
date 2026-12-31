# The in-house components

Under [ADR 0021](adr/0021-in-house-implementation.md), Duydaş writes these components itself, in this repository and without third-party crates; only the Opus codec and cryptography libraries come from outside. Each component has its own tests. [The architecture overview](architecture.md#crates) lists every crate and its role.

## `duydas-sys`

A window layer for Windows (Win32), Linux (Wayland and X11) and macOS (Cocoa) with keyboard and IME input, clipboard, DPI scaling, and presentation of only the changed areas. On Windows 11 its example shows the first frame 14 ms after `main` (median of 21 runs). The Linux and macOS backends' tests run real windows in CI ([ADR 0035](adr/0035-x11-backend.md), [ADR 0036](adr/0036-wayland-backend.md), [ADR 0037](adr/0037-cocoa-backend.md)).

It also records and plays audio, through WASAPI on Windows, CoreAudio on macOS and the sound server (PipeWire or PulseAudio) on Linux, at 48 kHz in the format that calls use, and follows the default device as it changes ([ADR 0043](adr/0043-audio-io.md)).

It also holds the Opus codec: libopus as released, compiled by the crate's own build script with the platform's C compiler, with SIMD where the CPU has it. Its decoder recovers a lost frame from the next packet's in-band FEC, much closer to what the decoder gives with no loss than concealment gets ([ADR 0045](adr/0045-opus-codec.md)).

The cryptography is here too: Mbed TLS as released, built the same way, with little more than what Duydaş calls compiled in. For voice that is HMAC-SHA-1, AES in counter mode, AES-GCM and random bytes, which SRTP and STUN need ([ADR 0049](adr/0049-cryptography-library.md)), and DTLS 1.2 with P-256 certificates for the handshake that agrees the keys ([ADR 0053](adr/0053-dtls-srtp.md)). For the connection to the server it is TLS 1.3 ([ADR 0061](adr/0061-tls.md)). The server hashes passwords with Argon2id, from the part of libsodium that is built the same way ([ADR 0068](adr/0068-password-hashing.md)).

## `duydas-render`

A CPU renderer that repaints only what changed and scrolls by moving pixels. In a headless replay of scrolling through 10,000 messages, p99 frame time is 1.5 ms at 1× and 2.5 ms at 2× (median of five runs; the budget is 16.7 ms). The replay draws text with placeholder glyphs.

## `duydas-text`

Unicode 18.0 grapheme clusters, word boundaries and line breaking with Japanese rules. It passes all 853 grapheme, 1,944 word and 19,346 line break cases of Unicode's conformance tests.

It also parses TrueType and CFF fonts and rasterizes their glyphs: all 2,051,134 glyphs of the 415 font faces on the development machine load without an error. Text shaping (ligatures, kerning, mark placement) and font fallback come out the same as HarfBuzz's in all 275,310 comparison runs over 437 font faces, for left-to-right scripts such as Latin, Greek, Cyrillic, Japanese and Korean.

Bidirectional text (Unicode's algorithm, passing all of its conformance tests) and right-to-left shaping follow: Hebrew and other right-to-left runs match HarfBuzz too in the same comparison, apart from two documented corner cases ([ADR 0028](adr/0028-bidi-and-right-to-left-shaping.md)); Arabic still needs its own shaper.

Paragraph layout puts it together: it wraps text to a width, reorders mixed-direction lines, and places the caret and selection ([ADR 0029](adr/0029-paragraph-layout.md)).

Rasterized glyphs are kept in a cache with a memory budget: in a benchmark of 50 chat messages (four samples repeated), looking up every glyph takes under 1 ms with an empty cache and about 60 µs from the cache ([ADR 0030](adr/0030-glyph-cache.md)).

## `duydas-toolkit`

The UI toolkit that puts these together: layout, buttons, scrolling, keyboard focus and input-method routing, with the same update and view structure as the app ([ADR 0031](adr/0031-ui-core.md)). The app has five themes for it ([ADR 0129](adr/0129-themes.md)). What moves by itself stops while nobody looks, on a battery, and where the system or the user asks for it ([ADR 0126](adr/0126-smooth-scrolling.md)). An idle window does no work. With 200 messages in a scrolling history, a frame where nothing changed takes about 0.8 ms and a scroll step about 1 ms.

## `duydas-voice`

RTP and RTCP packets for voice, which can be encrypted and authenticated with SRTP as WebRTC does it, and a jitter buffer that fits its delay to the network. Protecting or opening a voice packet takes about a microsecond with AES-GCM ([ADR 0050](adr/0050-srtp.md)).

The STUN messages of ICE's connectivity checks are read and written as in RFC 5769's test vectors, and a check with its answer takes about 7 µs ([ADR 0051](adr/0051-stun-messages.md)). The ICE agent finds the path between a client and the SFU, through a NAT and over IPv6 or IPv4, and then keeps checking that the SFU still wants the traffic. On a simulated network with 20 ms of delay each way it connects in 90 ms, falls back from an IPv6 that drops everything to IPv4 in 630 ms, and gets through 20% loss each way ([ADR 0052](adr/0052-ice-agent.md)).

The DTLS-SRTP handshake then checks that the client and the SFU each present the certificate whose fingerprint the other was given, and agrees SRTP's keys in two round trips. For now it agrees AES-CM with HMAC-SHA-1, about 2.4 µs a packet. It gets through 30% loss each way, and comes to the same keys as OpenSSL in both roles ([ADR 0053](adr/0053-dtls-srtp.md)).

The transport carries STUN, DTLS and SRTP on one port, telling them apart by their first byte. On a simulated network with 20 ms each way a client and the SFU connect in 170 ms, and a test runs a call over real UDP sockets on the loopback interface ([ADR 0054](adr/0054-transport.md)).

In simulated calls with jitter, loss, delay spikes and clock drift, p95 latency stays at or under 100 ms in all but the harshest case ([ADR 0044](adr/0044-voice-packets-and-jitter-buffer.md)).

Noise suppression takes steady background noise such as fans, hum and hiss down by about 18 dB in the pauses, and leaves words within about 2 dB, for 0.3% of one core and 10 ms of delay ([ADR 0046](adr/0046-noise-suppression.md)).

Echo cancellation takes what the speakers play out of what the microphone hears: once settled, the echo comes down by 20 to 25 dB, and by 12 to 19 dB while the other side talks too, with no added delay ([ADR 0047](adr/0047-echo-cancellation.md)).

The noise suppressor then turns down what the canceller leaves, using the canceller's estimate of the echo: in simulated rooms the echo comes down by 34 to 38 dB in all, and by 16 to 18 dB from speakers driven into distortion; while both sides talk, the person at the microphone loses about 1 dB of their speech at most ([ADR 0048](adr/0048-residual-echo-suppression.md)).

The media pipeline puts these parts together for a call: the microphone's audio goes through echo cancellation and noise suppression into Opus and RTP, and each person's packets come out of their own jitter buffer and decoder, mixed for the speakers. With 20 ms on the network, voice reaches the other end's speakers 77 ms after the microphone, before what the devices add. Sending your own voice and playing five others' takes 3.3% of one core ([ADR 0055](adr/0055-media-pipeline.md)).

## `duydas-client`

What the app needs from the network. It connects to a server, signs in, reads channels and their history, and keeps the session alive through lost answers and crashes ([ADR 0073](adr/0073-the-clients-session.md)), in your system's store for secrets ([ADR 0074](adr/0074-where-the-tokens-are-kept.md)).

It gets new messages as they are written, and after a lost connection the ones it missed ([ADR 0075](adr/0075-the-clients-live-connection.md)). Your own messages arrive once and in order, even if the connection breaks halfway ([ADR 0076](adr/0076-the-outbox.md)). The last messages of each channel stay on your device in an encrypted file, and signing out makes it unreadable ([ADR 0077](adr/0077-the-cache.md)).

Its call engine runs a call over your audio devices and the network. One thread does the call's media and transport work, and the audio devices hand samples to it without locks. On Linux with virtual devices, 20 ms each way and 1% loss, a test sound comes out at the other end after 117 ms with PulseAudio and 121 ms with PipeWire (p95; the target is 150 ms). Through real speakers and a real microphone on a Windows 11 machine, it takes 141 ms (p95). With five people and you all speaking without a pause, the call takes 5 to 6% of one core, over the target of 4% ([ADR 0056](adr/0056-call-engine.md)).

## `duydas-net`

The server's event loop, HTTP/1.1, WebSocket and TLS 1.3. One thread serves thousands of connections, and a client that is slow, silent or sends too much does not keep the others waiting. With 10,000 idle connections, a small message and its answer take about 57 µs on Windows 11 and 64 µs on Linux (median). A message to 1,000 connections reaches the last one in about 13 ms on Linux and 41 ms on Windows (p99) ([ADR 0058](adr/0058-server-loop.md)).

HTTP requests that can be read in more than one way are refused. The HTTP code has been tried with curl, directly and behind nginx ([ADR 0059](adr/0059-http.md)).

WebSocket passes the Autobahn test suite, except for compression, which it does not offer ([ADR 0060](adr/0060-websocket.md)). The client's end of both HTTP and WebSocket is there too, and the app reaches its server through it ([ADR 0063](adr/0063-net-client.md)).

TLS works for clients and servers alike, and a server behind a reverse proxy can do without it ([ADR 0061](adr/0061-tls.md)). A client can trust the certificates that the operating system trusts, including those you added to it ([ADR 0062](adr/0062-system-trust.md)).

## `duydas-postgres`

A PostgreSQL client for the server. The password is never sent, and if one is set, a database that cannot prove it knows the password is refused. What people write goes to the database apart from the statements, so it cannot become part of one by mistake.

A pool gives work to several connections without holding up the server and brings lost ones back. It can also bring the database's tables up to date with each new version. It is tested with PostgreSQL 15 and 19 ([ADR 0064](adr/0064-postgresql.md), [ADR 0065](adr/0065-pool-and-migrations.md)).

## `duydas-i18n`

Locale-aware numbers, dates and Turkish casing (`istanbul` → `İSTANBUL`), from our own Fluent-syntax parser and hand-written CLDR rules.

UI code refers to messages through keys generated from the English source, so a typo doesn't compile. CI checks that every locale has every message and flags string literals passed straight to UI functions.

## Trying them

```sh
cargo run --release -p duydas-sys --example window                  # window, keyboard input and IME
cargo run --release -p duydas-render --example scroll -- --window   # scrolling benchmark in a window
```

Developer tasks that measure them:

```sh
cargo xtask perf           # measure startup time and memory of a release build
cargo xtask render-bench   # check the renderer against the scrolling budget
```
