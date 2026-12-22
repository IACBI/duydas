# Architecture Decision Records

Each ADR records one decision: context, decision, consequences. Copy [`template.md`](template.md) for new ones. Superseded ADRs stay, marked as such.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-iced-toolkit.md) | Use Iced 0.14 from crates.io | Superseded by 0021 and 0041 |
| [0002](0002-workspace.md) | One Cargo workspace for client, server and shared crates | Accepted; dependency and `unsafe` rules revised by 0021 |
| [0003](0003-elm-ui-headless-sdk.md) | Elm-architecture UI over a headless client SDK | Accepted |
| [0004](0004-protobuf-wire.md) | Protobuf over WSS + HTTPS | Accepted |
| [0005](0005-server-monolith-durable-log.md) | Single modular server with a transactional event log | Accepted for topology and delivery; library choices revised by 0021 |
| [0006](0006-voice-str0m-sfu.md) | Voice SFU built on str0m | Accepted for the SFU design; media stack revised by 0021 |
| [0007](0007-fluent-icu4x.md) | Fluent messages with typed keys; ICU4X formatting | Superseded by 0022 |
| [0008](0008-local-cache-keychain.md) | SQLite cache, tokens in the OS keychain | Accepted |
| [0009](0009-protection-matrix.md) | Protection matrix and E2EE scope | Accepted |
| [0010](0010-distribution-update-trust.md) | Velopack packages, Flatpak, and TUF-style update metadata | Accepted |
| [0011](0011-no-telemetry.md) | No telemetry by default | Accepted |
| [0012](0012-permissions.md) | Deny-by-default u64 permission flags | Accepted |
| [0013](0013-markdown.md) | pulldown-cmark with a strict rendered subset | Accepted; not implemented, parser to be revisited under 0021 |
| [0014](0014-license.md) | Apache-2.0 | Accepted |
| [0015](0015-spike-text-and-ime.md) | Spike: Turkish/Japanese text and IME | Pending: needs manual runs |
| [0016](0016-spike-accessibility.md) | Spike: screen-reader support | Superseded by 0042 |
| [0017](0017-spike-renderer-baseline.md) | Spike: renderer, startup and memory baseline | Measured on Windows; superseded by 0024 and 0041 |
| [0018](0018-spike-virtual-list.md) | Spike: virtualized message list | Measured on Windows; superseded by 0034 |
| [0019](0019-spike-audio-pipeline.md) | Spike: audio pipeline | Accepted (latency within budget through the air on Windows; processor time over budget at the worst) |
| [0020](0020-spike-update-trust.md) | Spike: Velopack + update metadata verification | Pending |
| [0021](0021-in-house-implementation.md) | Write the stack in-house; libraries only for Opus and cryptography | Accepted |
| [0022](0022-in-house-localization.md) | In-house FTL parser, resolver and locale data | Accepted |
| [0023](0023-platform-layer.md) | In-house platform layer, starting with Win32 | Accepted; X11 backend added by 0035, Wayland by 0036, Cocoa by 0037 |
| [0024](0024-cpu-renderer.md) | In-house CPU renderer with damage tracking and scroll blitting | Accepted |
| [0025](0025-text-segmentation.md) | In-house Unicode text segmentation | Accepted |
| [0026](0026-font-parsing-and-rasterization.md) | In-house OpenType parsing and glyph rasterization | Accepted; variable fonts and CFF2 added by 0038 |
| [0027](0027-text-shaping-and-font-fallback.md) | In-house text shaping and font fallback | Accepted; right-to-left text added by 0028, variable fonts by 0038 |
| [0028](0028-bidi-and-right-to-left-shaping.md) | In-house bidirectional text and right-to-left shaping | Accepted; font fallback by direction added by 0029 |
| [0029](0029-paragraph-layout.md) | In-house paragraph layout: line breaking, reordering, caret and selection | Accepted |
| [0030](0030-glyph-cache.md) | In-house glyph cache | Accepted |
| [0031](0031-ui-core.md) | In-house UI toolkit core: widgets, layout, events and the update loop | Accepted; text editing added by 0032, pop-ups by 0033, the virtual list by 0034, fonts on Linux and macOS by 0039 |
| [0032](0032-text-editing.md) | Text editing: app-owned content, editor widgets, input methods and the clipboard | Accepted; macOS keys added 2026-12-08 |
| [0033](0033-pop-ups-and-pick-list.md) | Pop-ups and the pick list | Accepted |
| [0034](0034-virtual-list.md) | The virtual list | Accepted |
| [0035](0035-x11-backend.md) | X11 window backend | Accepted |
| [0036](0036-wayland-backend.md) | Wayland window backend | Accepted |
| [0037](0037-cocoa-backend.md) | Cocoa window backend | Accepted |
| [0038](0038-variable-fonts.md) | Variable fonts | Accepted |
| [0039](0039-system-fonts.md) | System fonts | Accepted |
| [0040](0040-color-scheme.md) | The system's color scheme | Accepted |
| [0041](0041-app-on-the-toolkit.md) | The app on the in-house toolkit | Accepted |
| [0042](0042-accessibility.md) | Accessibility: a tree for screen readers, UI Automation on Windows, NSAccessibility on macOS and AT-SPI on Linux | Accepted |
| [0043](0043-audio-io.md) | Audio I/O: one stream API, WASAPI on Windows, CoreAudio on macOS and the PulseAudio protocol on Linux | Accepted |
| [0044](0044-voice-packets-and-jitter-buffer.md) | Voice packets: RTP, RTCP and the jitter buffer | Accepted |
| [0045](0045-opus-codec.md) | The Opus codec: vendored libopus, built without a build crate | Accepted |
| [0046](0046-noise-suppression.md) | Noise suppression: MCRA and OM-LSA, with an FFT of our own | Accepted |
| [0047](0047-echo-cancellation.md) | Echo cancellation: a delay estimate, and two frequency-domain filters | Accepted |
| [0048](0048-residual-echo-suppression.md) | Residual echo suppression: the canceller's estimate, in the noise suppressor's gain | Accepted |
| [0049](0049-cryptography-library.md) | Cryptography: vendored Mbed TLS, configured down to what Duydaş calls | Accepted |
| [0050](0050-srtp.md) | SRTP: AES-CM with HMAC-SHA-1 and AES-GCM, on the vendored library | Accepted |
| [0051](0051-stun-messages.md) | STUN messages for ICE, with MESSAGE-INTEGRITY and FINGERPRINT | Accepted |
| [0052](0052-ice-agent.md) | The ICE agent: a full controlling client and a lite SFU, with consent freshness | Accepted |
| [0053](0053-dtls-srtp.md) | DTLS-SRTP: the handshake that authenticates the ends of a call and keys SRTP | Accepted |
| [0054](0054-transport.md) | The transport: STUN, DTLS and SRTP on one port, for one peer | Accepted |
| [0055](0055-media-pipeline.md) | The media pipeline: from the microphone to RTP, and from RTP to the speakers | Accepted |
| [0056](0056-call-engine.md) | The call engine: devices, sockets and one voice thread | Accepted |
| [0057](0057-event-loop.md) | Waiting on sockets: one readiness interface over epoll, kqueue and IOCP | Accepted |
| [0058](0058-server-loop.md) | The server's event loop: one thread, readiness and bounded queues | Accepted |
| [0059](0059-http.md) | HTTP/1.1: a strict server end that takes bytes and gives bytes | Accepted |
| [0060](0060-websocket.md) | WebSocket: a server's end that keeps the protocol to itself | Accepted |
| [0061](0061-tls.md) | TLS 1.3: both ends on Mbed TLS, under any protocol | Accepted |
| [0062](0062-system-trust.md) | The system's trust: Windows and macOS judge a server, Linux gives its authorities | Accepted |
| [0063](0063-net-client.md) | The client's end of HTTP and WebSocket: as strict as the server's, and without a socket | Accepted |
| [0064](0064-postgresql.md) | A PostgreSQL client of our own: blocking, strict and small | Accepted |
| [0065](0065-pool-and-migrations.md) | A pool of threads for the database, and tables that change with the program | Accepted |
