# 0021. Write the stack in-house; libraries only for Opus and cryptography

- Status: Accepted
- Date: 2026-11-22
- Supersedes: ADR 0007; parts of ADR 0001, 0002, 0005 and 0006 as each replacement lands

## Context

The maintainer wants to own the whole codebase and not depend on third-party crates. The two exceptions the maintainer chose are the areas where a home-grown version would be a liability, not an asset:

- **the Opus codec**, a standardized codec with decades of tuning;
- **cryptography**: TLS, and DTLS-SRTP for voice.

Hand-written crypto would need an independent audit before anyone could trust it.

## Decision

- **New code adds no crates.** Existing dependencies are replaced one area at a time. Each replacement keeps the existing tests passing, so those tests act as its specification.
- **Allowed libraries:**
  - Opus: `libopus` through a thin binding;
  - cryptography: TLS, DTLS-SRTP, the primitives they need, and password hashing, from audited libraries.

  Each one needs an entry in `deny.toml` and a line in this ADR. Those in use are libopus 1.6.1 (ADR 0045), Mbed TLS 4.1.2 (ADR 0049), and Argon2id from libsodium 1.0.22 (ADR 0068). None is a crate, so `deny.toml` does not see them: their licenses are in `NOTICE`, CI checks their sources against manifests made from the releases, and weekly workflows check those manifests against the releases.
- **Operating-system access goes through `duydas-sys`.** It is the only crate allowed `unsafe`. Every block carries a `SAFETY:` comment and does one unsafe operation, enforced by `clippy::undocumented_unsafe_blocks` and `clippy::multiple_unsafe_ops_per_block`. Each unsafe block is wrapped in a safe function. The rest of the workspace keeps `unsafe_code = "forbid"`.
- **Tools are not dependencies.** cargo-deny, typos, nextest and the Codex CLI run in CI or locally and never ship.

### Order of replacement

| Step | Area | Replaces | State |
|---|---|---|---|
| 1 | Localization, permissions, system language | fluent-bundle, fluent-syntax, fluent-langneg, unic-langid, ICU4X, sys-locale, bitflags | **Done** (ADR 0022) |
| 2 | Platform layer: windows, input, clipboard, IME. Win32 first, then Wayland/X11 and Cocoa | winit (via Iced) | **Win32 done** (ADR 0023), **X11 done** (ADR 0035), **Wayland done** (ADR 0036), **Cocoa done** (ADR 0037) |
| 3 | Renderer: CPU rasterizer with damage tracking and scroll blitting; a GPU path only if measurements require it | wgpu, tiny-skia | **Done** (ADR 0024); no GPU path needed |
| 4 | Text: OpenType parsing, glyph rasterization, font fallback, UAX #14 line breaking (Japanese line-breaking rules included) | cosmic-text | **Done**: segmentation (ADR 0025), font parsing and rasterization (ADR 0026), shaping and font fallback (ADR 0027), bidirectional text and right-to-left shaping (ADR 0028), paragraph layout (ADR 0029) and the glyph cache (ADR 0030). Variable fonts followed (ADR 0038). Arabic shaping and color glyphs not yet |
| 5 | Widgets, layout and the Elm-style update loop; port of the virtual list (ADR 0018) | iced | **Done**: the core, layout, events, update loop and basic widgets (ADR 0031), text editing (ADR 0032), pop-ups with the pick list (ADR 0033), the virtual list (ADR 0034), system fonts (ADR 0039), the system's color scheme (ADR 0040), and the switch (ADR 0041) |
| 6 | Accessibility: UI Automation, NSAccessibility, AT-SPI | (missing in Iced) | **Done** (ADR 0042) |
| 7 | Audio I/O (WASAPI, CoreAudio, ALSA/PipeWire), echo cancellation, noise suppression, jitter buffer, RTP/RTCP, ICE/STUN | cpal and the str0m media stack (ADR 0006) | **Audio I/O done** on Windows, macOS and Linux (ADR 0043); **RTP, RTCP and the jitter buffer done** (ADR 0044); **Opus done**, as vendored libopus (ADR 0045); **noise suppression done** (ADR 0046); **echo cancellation done** (ADR 0047), with residual echo suppression (ADR 0048); **the cryptography library chosen**, Mbed TLS (ADR 0049); **SRTP done** (ADR 0050); **STUN messages done** (ADR 0051); **the ICE agent done**, with host candidates (ADR 0052; TURN with Phase 4); **the DTLS-SRTP handshake done** (ADR 0053); **the transport done** (ADR 0054); **the media pipeline done** (ADR 0055); **the call engine done** (ADR 0056), and with it the audio spike (ADR 0019): latency within budget on Linux with virtual devices, processor time over it at the worst, and real devices still to be measured |
| 8 | Event loop (IOCP, kqueue, epoll), HTTP/1.1, WebSocket, server storage | tokio, axum, sqlx (ADR 0005) | **Waiting on sockets, the event loop, both ends of HTTP/1.1 and WebSocket, TLS 1.3 with the system's trusted certificates, and the PostgreSQL client with its pool and migrations done** (ADR 0057 to ADR 0065) |

Iced stayed in `duydas-ui` and `duydas-desktop` until steps 2–5 could do all the shell did, and then left in one change (ADR 0041).

## Consequences

- The planned phase timeline no longer holds. Steps 2–6 are a GUI toolkit, the largest piece of work in the project, and take months.
- Every replaced area needs its own tests and fuzzing. The FTL parser gets a fuzz target alongside the other parsers in Phase 3.
- ADR 0018 showed that a CPU renderer which repaints the whole window fails the scrolling budget. Step 3 must therefore repaint only damaged regions and blit on scroll from the start.
- Security review effort shifts from vetting dependencies to reviewing our own code. Independent reviews (and later an external one) cover each step.
