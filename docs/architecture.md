# Architecture

This document is the map. Decisions and their reasoning live in [`adr/`](adr/README.md).

## Shape of the system

```
┌──────────────────────────────── duydas-desktop ────────────────────────────────┐
│  view(state) ← update(state, message)        duydas-toolkit, duydas-ui         │
│        ▲                     │               duydas-i18n (own FTL + CLDR data) │
│        │ messages            │ commands                                        │
│  ┌─────┴─────────────────────▼──────┐   ┌───────────────────────────────────┐  │
│  │ duydas-client (headless)         │   │ duydas-voice (sans-IO: Opus,      │  │
│  │ gateway state machine, outbox,   ├───▶ NS/AEC, RTP, ICE, DTLS-SRTP)      │  │
│  │ REST, local cache, keychain,     │   └───────────────────────────────────┘  │
│  │ call engine (devices, sockets)   │                                          │
│  └───────────┬────────────────────┬─┘                                          │
└──────────────┼────────────────────┼────────────────────────────────────────────┘
               │ WSS + HTTPS        │ DTLS-SRTP over UDP / ICE-TCP
┌──────────────▼────────────────────▼────────────────────────────────────────────┐
│ duydas-server: auth · gateway · rest · sfu · media           PostgreSQL        │
└────────────────────────────────────────────────────────────────────────────────┘
```

This is the planned shape: application boundaries and protocols, not current behaviour. Today the desktop app is a shell on the in-house toolkit, without any third-party crate (ADR 0041). ADR 0021 sets the order in which dependencies are replaced and earlier library choices revised, keeping only Opus and audited cryptography from outside. The crate table records what exists today.

## Crates

| Crate | Role | Status |
|---|---|---|
| `duydas-core` | Pure domain logic: permissions, ids, validation. No I/O. | Permissions (hand-written flags) |
| `duydas-proto` | Protobuf schema (`proto/`) and generated types. | Protocol version constant and a `Hello` schema stub; generated types planned |
| `duydas-i18n` | FTL parser and resolver, typed keys, negotiation, number/date/case formatting. No third-party crates (ADR 0022). | **Complete for Phase 0** |
| `duydas-sys` | Hand-written OS bindings, the Opus codec from vendored libopus, and cryptography from vendored Mbed TLS; the only crate allowed `unsafe` (ADR 0021). | System UI languages; window, input, IME, clipboard and presentation on Windows (ADR 0023), Linux (ADR 0035, ADR 0036) and macOS (ADR 0037); finding and mapping fonts (ADR 0039); the system's light or dark setting (ADR 0040); audio I/O (ADR 0043); Opus (ADR 0045); HMAC-SHA-1, AES in counter mode, AES-GCM and random bytes (ADR 0049), SHA-1 for WebSocket's handshake (ADR 0060), SHA-256, HMAC-SHA-256 and PBKDF2 for signing in to PostgreSQL (ADR 0064); DTLS 1.2 and P-256 certificates (ADR 0053); TLS 1.3 (ADR 0061), and the system's trust in certificates (ADR 0062); waiting on many sockets at once (ADR 0057) |
| `duydas-client` | Headless SDK: voice calls; connection, outbox, cache, sync. | The call engine: devices, sockets and the voice thread (ADR 0056); the rest in Phase 1 |
| `duydas-voice` | Audio pipeline and WebRTC transport. | RTP, RTCP, reception statistics and the jitter buffer (ADR 0044); noise suppression (ADR 0046); echo cancellation (ADR 0047) and residual echo suppression (ADR 0048); SRTP (ADR 0050); STUN messages (ADR 0051); the ICE agent (ADR 0052); the DTLS-SRTP handshake (ADR 0053); the transport that carries STUN, DTLS and SRTP on one port (ADR 0054); a call's media at the client, from the microphone to RTP and back (ADR 0055); voice in the app in Phase 4 |
| `duydas-net` | Networking without third-party crates: the server's event loop; TLS 1.3 for both ends; both ends of HTTP/1.1 and WebSocket. No `unsafe`. | The event loop (ADR 0058), HTTP/1.1 and WebSocket for the server (ADR 0059, ADR 0060) and for the client (ADR 0063), and TLS (ADR 0061), with the system's trusted certificates for the client (ADR 0062) |
| `duydas-postgres` | The server's PostgreSQL client. No `unsafe`. | Connections with SCRAM-SHA-256 and TLS, prepared statements and transactions (ADR 0064); a pool that does jobs on threads of its own, and changes to the tables with each version (ADR 0065) |
| `duydas-render` | CPU renderer: canvas, display list, rasterizers, damage tracking and scroll blitting. No runtime dependencies, no `unsafe` (ADR 0024). | Step 3 done, exercised by the `scroll` example (which uses `duydas-sys` as a dev-dependency) |
| `duydas-text` | Text stack: Unicode segmentation (grapheme clusters, words, line breaking with Japanese rules), OpenType parsing and glyph rasterization, shaping (GSUB, GPOS, legacy `kern`) and font fallback, bidirectional text (UAX #9), paragraph layout with the caret, hit testing and selection, and a glyph cache. No dependencies, no `unsafe` (ADR 0025 to 0030 and 0038). | Segmentation and bidirectional levels (Unicode 18.0), fonts (TrueType and CFF outlines, variable fonts, coverage masks), shaping that matches HarfBuzz in both directions for scripts without a script-specific shaper, Hebrew included, apart from documented exceptions (ADR 0028), paragraph layout and the glyph cache |
| `duydas-toolkit` | In-house UI toolkit: Elm-style apps, layout, widgets, event routing and focus, and the update loop on `duydas-sys`, `duydas-render` and `duydas-text`. No `unsafe` (ADR 0031 to 0034). | Core and basic widgets (text, container, row, column, space, rule, button, scrollable), text editing, pop-ups and the virtual list, headless and in a window on Windows, Linux and macOS, with the system's fonts (ADR 0039) and color scheme (ADR 0040) |
| `duydas-ui` | Design system: what the app's screens share on top of the toolkit. | Spacing, type and radius tokens; the choice of theme |
| `apps/duydas-desktop` | The desktop application (ADR 0041). | Phase 0 shell |
| `apps/duydas-server` | Self-hostable server binary. | Stub that prints a notice; Phase 1 |
| `xtask` | `i18n-check`, `perf`, benchmarks, later `proto-gen` and release helpers. | i18n-check, perf, render-bench, unicode-gen, wayland-gen |

## Key invariants

These are design requirements. The current shell already keeps the UI a function of state; the call engine does real-time audio (ADR 0056). The rest of client I/O, durable delivery and authorization arrive with the phases below.

- **The UI is a function of state.** All I/O happens in `duydas-client`; `duydas-voice` does none itself. The UI receives events through bounded channels and sends commands back.
- **Message delivery is durable.** The server writes each message and its event-log entry in one transaction and assigns a per-channel sequence number. In-process broadcast only wakes up connections; clients resume from their last sequence, and a connection that falls behind gets an explicit resync. Clients deduplicate with client-generated send ids.
- **Authorization has one entry point.** Every REST and gateway handler calls `authorize(resource, action)`; permission-sensitive writes re-check inside the transaction, and revocation closes affected live subscriptions and voice sessions.
- **No hardcoded UI strings.** The build generates `Key` from the English FTL files, and `cargo xtask i18n-check` checks locale coverage and flags literals passed to UI calls.
- **Audio callbacks never allocate or lock.** Real-time threads exchange data with the rest of the app through lock-free ring buffers (ADR 0056).

## Version skew

Planned policy: a client supports the current and previous server protocol version (N-1), and vice versa. Unknown event types are ignored; errors carry stable codes that clients localize.

## Roadmap

These phases are product milestones. ADR 0021 tracks the in-house replacements separately (issue #4), and its toolkit work pushes the timeline below back.

| Phase | Outcome |
|---|---|
| 0 | Foundations: workspace, i18n, CI, governance, feasibility spikes with go/no-go decisions |
| 1 | Vertical slice: minimal server, durable send/replay, real client shell, cache and logout policy |
| 2 | Invite-only text alpha: roles, invites, moderation basics, TOTP, self-hosting guide |
| 3 | Messaging completeness: replies, reactions, uploads, notifications, Turkish/Japanese search |
| 4 | Voice beta: SFU, devices, push-to-talk, noise suppression, echo cancellation, TURN |
| 5 | End-to-end encryption track: MLS direct messages, SFrame calls, passkeys, external review |
| 6 | Release engineering and 1.0: signed packages, verified updates, accessibility gate |
