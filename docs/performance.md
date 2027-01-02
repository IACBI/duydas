# Performance budgets

Budgets are **provisional** until every Phase 0 baseline is in. After that they are frozen, and CI gates on regressions once runner variance has been measured.

## Measurement markers

- `launch`: `cargo xtask perf` starts its clock just before spawning the app, and stops it when it reads the first-frame marker on the app's stdout.
- `first_present`: when `DUYDAS_PERF` is set (the runner sets it to `1`), the app prints `duydas-perf first_present_ms=…` once its window has the first frame. On Wayland the system may still be about to show it.
- `interactive`: the app has a session and a channel from the last time, the channel's messages are on the screen, and one can write. The app then prints `duydas-perf interactive_ms=…`. The network is not needed for it. The test `interactive` of `duydas-desktop` makes such a session and measures; how to run it is written there.
- Memory: the runner reports Windows private bytes and working set, Linux PSS, and macOS RSS. Measure macOS `phys_footprint` separately with `footprint`.

## Budgets

| Metric | Target |
|---|---|
| Warm launch → first_present | ≤ 300 ms p50 / 600 ms p95 |
| Warm launch → interactive | ≤ 500 ms p50 |
| Idle memory (1 community, 1 channel) | ≤ 90 MB |
| Heavy (20 communities, 50k cached messages, in voice) | ≤ 200 MB |
| Idle, focused, no activity | 0 redraws; < 1 wakeup/s outside heartbeat |
| Minimized with gateway connected | < 0.2% of one core over 10 min |
| Keystroke → present | ≤ 2 frames p95 at 60 Hz |
| Scrolling 10k messages incl. history prepend, 200% scale | frame time p99 ≤ 16.7 ms, no stall > 50 ms |
| Message commit → peer receipt (same region) | ≤ 150 ms p95 |
| Voice mouth-to-ear (physical loopback, 40 ms RTT, 1% loss) | ≤ 150 ms p95 |
| Voice CPU (5 incoming speakers, noise suppression on) | < 4% of one core |
| Package size | Windows ≤ 30 MB, macOS ≤ 35 MB |
| Idle network (both directions, heartbeat included) | ≤ 1 KB/min |
| Server, 2 vCPU / 4 GB | 10k idle sockets; 1k-member channel at 5 msg/s with p99 commit→receipt < 50 ms |

## Calls over a made-up internet (2027-01-01)

`.github/scripts/internet-call.sh` has two clients behind NAT talk through the real server, with the delay and loss of the internet between them. With 40 ms there and back and 1 % lost, 95 % of what was said was played within 107 ms, without what the devices add. That leaves 43 ms of the budget for them. [ADR 0131](adr/0131-strangers-give-way.md) has the other lines, and what this does not show.

## Baseline: the app (2026-12-08)

The Phase 0 shell on the in-house toolkit, 1100×720 window, release build (thin LTO, `panic = "abort"`). Started 11 times, in turns with the last build on Iced, on the machine below. `cargo xtask perf --runs 11` measures all but the idle CPU.

| | Iced 0.14 (wgpu, its default) | In-house | Budget |
|---|---|---|---|
| Spawn → first frame, p50 (range) | 2,236 ms (1,367–3,388) | **28 ms** (26–69) | 300 ms |
| Private bytes | 246 MB | **6.5 MB** | 90 MB |
| Working set | 219 MB | **14 MB** | |
| CPU used over 1.5 s of idling | 0–31 ms | **0 ms** | |
| Executable | 8.0 MB | **1.0 MB** | |

Iced's time is to the start of its first frame, the in-house one until the window shows it. Iced's varies: an earlier set of 11 had a p50 of 1,412 ms. Details: [ADR 0041](adr/0041-app-on-the-toolkit.md).

### With signing in (2026-12-25)

The same window and machine, with the client, its TLS and the form for signing in ([ADR 0079](adr/0079-signing-in.md)): **6.8 MB** private bytes, 17 MB working set, an executable of **1.7 MB**. The first frame did not come later in a way that could be told from chance. The computer was busy with other programs, so only the comparison counts: 77 ms (57–106) from spawn, against 72 ms (56–162) for the last build without it, 11 starts each, in turns.

With channels, their history and the live connection ([ADR 0081](adr/0081-channels-in-the-app.md)), before anyone signs in: **7.0 MB** private bytes, 19 MB working set, an executable of **1.9 MB**. The first frame came after 50 ms (28–101) in 11 starts on a busy computer, which cannot be compared with the numbers above.

### With calls, icons and what moves (2026-12-30)

The same window and machine, on a quiet computer, with calls, the icons and the logo ([ADR 0122](adr/0122-a-logo-and-icons.md), [ADR 0123](adr/0123-the-logo-moves.md)) and the ears behind signing in ([ADR 0124](adr/0124-ears-behind-signing-in.md)). `cargo xtask perf --runs 11`, before anyone signs in: the first frame after **37 ms** (33–132, the longest being the first start), **8.0 MB** private bytes (7.9–8.2), 19 MB working set, an executable of **3.7 MB**.

### With a channel from the last time (2026-12-26)

A session in the system's store for secrets and a channel of 200 messages, of which the encrypted cache has the newest 50. The server does not answer, so all that is there comes from the device. Release build on the same machine, which was busy with other programs, 11 starts one after another:

| | p50 (range) | Budget, p50 |
|---|---|---|
| Spawn → first frame | 129 ms (78–551) | 300 ms |
| Spawn → `interactive` | **150 ms** (92–566) | 500 ms |

So the store, the cache and the messages take about 20 ms more than the empty window. The app then has 7.5 MB private bytes and 18 MB working set. On Linux only the debug build was tried, and macOS was not measured.

## Iced baseline: Phase 0 shell (2026-11-21)

Iced is gone since ADR 0041. This section and the next stay for comparison.

Machine: Windows 11 Pro, Intel Core i5-11400H, 32 GB RAM, NVIDIA RTX 3050 Ti Laptop + Intel UHD. Release build (thin LTO, `panic = "abort"`), shell with sidebar, text and composer, 1100×720 window. Warm runs; the first cold run is excluded from p50.

| Renderer | spawn → first redraw (p50) | Private bytes | Working set |
|---|---|---|---|
| wgpu, `HighPerformance` (Iced default → discrete GPU) | 790 ms | 246 MB | 219 MB |
| wgpu, `WGPU_POWER_PREF=low` (integrated GPU) | 531 ms | 127 MB | 172 MB |
| tiny-skia (CPU), `ICED_BACKEND=tiny-skia` | **82 ms** | **10 MB** | **24 MB** |

Binary size: 9.0 MB (both renderers compiled in).

Findings, recorded in [ADR 0017](adr/0017-spike-renderer-baseline.md):

1. The wgpu path misses the startup and memory budgets on this machine, and Iced 0.14 asks for the **high-performance** GPU by default, which wakes the discrete GPU on laptops. A chat app should never do that.
2. The CPU renderer is about 10× faster to first frame and an order of magnitude smaller, **but it fails the scrolling budget** (next section). ADR 0017 therefore recommends wgpu on the low-power adapter, with DX12 on Windows (83 MB private in a same-session comparison, against 126 MB for wgpu's default backend). The app never selected this itself. The in-house CPU renderer (ADR 0024, below) replaced both.

## Iced baseline: scrolling 10k messages (2026-11-22)

A spike, since removed, scrolled by script through 10,000 messages, with history prepends, jumps and two resizes, on each renderer at 1× and 2× scale. Interval statistics come from redraw timestamps. With vsync on they show cadence (144 Hz here), so wgpu also ran with `ICED_PRESENT_MODE=no_vsync` to show cost.

| Renderer | Scale | p99 | Max | Stalls > 50 ms |
|---|---|---|---|---|
| wgpu low-power, vsync | 1× / 2× | 15.1 / 14.7 ms | 33.7 / 16.9 ms | 0 / 0 |
| wgpu low-power, no vsync (cost) | 1× / 2× | 3.3 / 3.6 ms | 27.5 / 10.0 ms | 0 / 0 |
| tiny-skia | 1× / 2× | 26.3 / 60.7 ms | 39.9 / 69.2 ms | 0 / 51 |

Details and the design findings behind these numbers are in [ADR 0018](adr/0018-spike-virtual-list.md).

## Baseline: in-house window layer (2026-11-22)

`examples/window.rs` in duydas-sys, release build, same machine as above. The window shows a full-window gradient and no text, at 1280×900 physical.

| | Command | Value |
|---|---|---|
| `main` → first successful present, p50 / p95 of 21 runs | `-- --first-frame` | 14 ms / 16 ms |
| One present: full frame / one 48×48 damage rectangle | `-- --present-bench` | about 1.7 ms / 30 µs |
| Private bytes / working set, sampled from outside while idle | `-- --idle 6` | 5.8 MB / 14.2 MB |
| CPU used over a 3 s idle sample, sampled from outside | `-- --idle 6` | 0.0 ms |
| Events while idle | `-- --idle 6` | none after the focus and paint that follow showing |

Run with `cargo run --release -p duydas-sys --example window -- <flag>`. The in-process clock starts at `main`, while the Iced baseline above starts at process spawn, so the two are not comparable. Design and caveats: [ADR 0023](adr/0023-platform-layer.md).

## Baseline: in-house CPU renderer (2026-11-22)

`cargo xtask render-bench` runs `crates/duydas-render/examples/scroll`, which replays the ADR 0018 session (same corpus and script) through `duydas-render`. It requires a valid run in all four configurations, checks only the damage-tracking runs against the scrolling budget, and prints full redraws for comparison. Percentiles use the steady-scroll frames; the stall count covers scrolling, history prepends, jumps and resizes. The first frame is timed separately. Same machine as above, five runs, release build, headless. A frame is building the scene plus rendering it.

| Mode | Scale | p99: median (range) | Worst frame | Stalls > 50 ms |
|---|---|---|---|---|
| Damage tracking | 1× / 2× | 1.5 ms (0.9–3.0) / 2.5 ms (2.0–7.7) | 14.8 / 41.6 ms | 0 / 0 |
| Full redraw | 1× / 2× | 1.8 ms (1.5–3.2) / 7.2 ms (6.5–11.8) | 5.7 / 54 ms | 0 / 1 run of 5 (a resize) |

In a real window (`--window`, presented through `duydas-sys`, 1125 × 875 physical pixels at 125%), damage tracking measured p99 2.5 ms at 1× and 1.9 ms at 2× layout scale, presents included, with no stalls.

Text uses synthetic glyph masks, so shaping and glyph rasterization are not measured yet; the numbers do not compare one-to-one with the Iced runs above. Details: [ADR 0024](adr/0024-cpu-renderer.md).

## Baseline: Unicode segmentation (2026-11-23)

`cargo run --release -p duydas-text --example bench` runs `duydas-text` over 4 MB of mixed Turkish, Japanese and English chat text. Same machine as above, ranges over six runs:

| Operation | Result |
|---|---|
| Grapheme clusters | 141–156 MB/s |
| Words | 70–79 MB/s |
| Line break opportunities, either strictness | 60–76 MB/s |
| One cursor step through emoji, Hangul syllables or Devanagari letters with nukta | 25–40 ns |

This covers segmentation only; shaping and layout come later. Details: [ADR 0025](adr/0025-text-segmentation.md).

## Baseline: font parsing and glyph rasterization (2026-11-23)

`cargo run --release -p duydas-text --example font_bench` parses each font, looks up the characters of mixed Turkish, Japanese and English text, and rasterizes every glyph of the font once with a quarter-pixel offset. Same machine as above, ranges over five runs, time per glyph with ink:

| Font | Glyphs | `glyph_index` | 12 px | 16 px | 24 px | 48 px |
|---|---|---|---|---|---|---|
| Segoe UI (TrueType) | 5,395 | 14–16 ns | 3.3–3.4 µs | 3.5–3.7 µs | 4.1–4.3 µs | 6.2–6.7 µs |
| Yu Gothic Medium (TrueType, collection) | 24,411 | 25–39 ns | 8.3–8.4 µs | 9.1–9.5 µs | 10.4–11.4 µs | 15.4–16.3 µs |
| Minion Pro (CFF) | 1,686 | 14–15 ns | 3.5–3.6 µs | 3.9–4.1 µs | 4.7–4.8 µs | 7.2–8.5 µs |

Parsing a face takes 1–13 µs. Once glyphs are cached (the cache is still to come), a screen with 2,000 distinct glyphs at 12–16 px would cost an estimated 7–19 ms the first time it appears. Details: [ADR 0026](adr/0026-font-parsing-and-rasterization.md).

## Baseline: shaping and font fallback (2026-11-24)

`cargo run --release -p duydas-text --example shape_bench` shapes Turkish, Japanese and English chat messages of 41–90 characters as one run each, and itemizes a mixed message over a list of three fonts. Same machine as above, ranges over five runs:

| Font | Per character | One-character run |
|---|---|---|
| Segoe UI (TrueType) | 233–548 ns | 1.2–2.2 µs |
| Yu Gothic Medium (TrueType, collection) | 220–508 ns | 1.2–2.3 µs |
| Minion Pro (CFF) | 202–442 ns | 1.1–1.7 µs |

The mixed message, 284 characters in 14 runs, is itemized in 16–27 µs and itemized and shaped in 87–140 µs. From these numbers, shaping a screen of 50 messages of 100 characters would take an estimated 2.5 ms the first time; layout, which will cache shaped runs, comes next. Details: [ADR 0027](adr/0027-text-shaping-and-font-fallback.md).

## Baseline: paragraph layout (2026-11-25)

`cargo run --release -p duydas-text --example shape_bench` also lays out each message as a paragraph over Segoe UI, Yu Gothic and Minion Pro. It builds `ShapedText::new` once, then lays it out at 240 px and at 640 px. Same machine as above, ranges over five runs (one run was about twice as slow as the others):

| Message | `ShapedText::new` | Layout at 240 px | Layout at 640 px |
|---|---|---|---|
| Turkish, 90 characters | 40–72 µs | 3 lines, 39–92 µs | 1 line, 8.7–20 µs |
| Japanese, 41 characters | 35–70 µs | 3 lines, 19–40 µs | 1 line, 6.5–17 µs |
| English, 84 characters | 37–71 µs | 3 lines, 34–75 µs | 1 line, 8.0–17 µs |
| Decomposed marks, 66 characters | 27–43 µs | 2 lines, 26–43 µs | 1 line, 6.6–13 µs |
| Mixed, 284 characters | 121–289 µs | 10 lines, 119–176 µs | 4 lines, 69–89 µs |

Per character, `ShapedText::new` takes 412–845 ns for the Turkish and English messages, 857–1,716 ns for the Japanese one and 426–1,018 ns for the mixed one. A layout at 240 px, where every message wraps, takes 400–1,019 ns; one at 640 px, where the short messages fit on one line, 95–410 ns. A wrapped line costs about as much as shaping it again, because the runs its breaks cut are shaped again. From these numbers, a screen of 50 messages of 100 characters would take an estimated 2.1–8.6 ms to shape the first time (2.1–4.2 ms for Latin text, Japanese at the top end), and 2.0–5.1 ms to lay out again at a new width where the messages wrap. Details: [ADR 0029](adr/0029-paragraph-layout.md).

## Baseline: glyph cache (2026-12-01)

`cargo run --release -p duydas-text --example cache_bench` lays out the four sample messages (Turkish, Japanese and English) in turn, 50 of them, in a 640 px column over Segoe UI, Yu Gothic and Minion Pro. It times looking up every glyph of that screen in the glyph cache: empty, then filled, then over a budget of half the screen. Shaping, layout and drawing are not timed, and as the four messages repeat, the screen has few distinct glyphs. Same machine as above, ranges over five runs:

| Scale | Glyphs (distinct) | Cached | Empty cache | From the cache | Half budget |
|---|---|---|---|---|---|
| 1× (15 px) | 3,455 (164) | 24 KB | 0.66–0.70 ms | 61–62 µs (17.6–18.0 ns a glyph) | 7.4–7.7 ms |
| 2× (30 px) | 3,455 (165) | 60 KB | 0.86–0.92 ms | 61–67 µs (17.8–19.3 ns a glyph) | 10.0–10.8 ms |

A hit took 34.8–38.4 ns with the standard library's SipHash, against 18.0–20.7 ns with the cache's own seeded hasher, over three interleaved runs with the hasher swapped. These runs predate the review's fixes, which interleaved runs on a busier machine found no slower. Looking up a screen in the same order over a budget too small for it evicts what it needs next, so the budget has to hold the screen; the default 8 MiB holds over a hundred screens like this one at 2×. ADR 0026 estimated 7–19 ms for the first frame of a screen with 2,000 distinct glyphs; this screen has 164, and its glyphs took under 1 ms to prepare. Details: [ADR 0030](adr/0030-glyph-cache.md).

## Baseline: UI toolkit core (2026-12-03)

`cargo run --release -p duydas-toolkit --example ui_bench` times a chat-like screen through `duydas-toolkit` without a window: 200 distinct messages (Turkish, Japanese, English and mixed) in a scrollable beside 8 buttons, over Segoe UI, Yu Gothic and Segoe UI Symbol. A frame builds the view, lays it out, records the scene and renders it on the CPU; presenting is not timed. Same machine as above, ranges over six runs:

| Measure | 1× (1100×720) | 2× (2200×1440) |
|---|---|---|
| First frame, cold caches (shapes 204 paragraphs) | 28–31 ms | 31–36 ms |
| Unchanged frame, p50 | 0.72–0.84 ms | 0.72–0.77 ms |
| Pointer move, no frame | under 1 µs | under 1 µs |
| Wheel event and frame, p50 | 0.94–1.0 ms | 1.5 ms |
| Resize drag, every message wraps again, p50 | 8.7–10 ms | 10.4–11 ms |

The history is not virtualized here: every frame lays out all 200 messages, from the text caches when nothing changed, and a resize wraps all of them again. The virtual list port lays out only what is on screen. Details: [ADR 0031](adr/0031-ui-core.md).

## Baseline: text editing (2026-12-03)

The same benchmark now has a composer under the history. It loads a 300-character draft of the four sample messages, then times 60 keystrokes, each with its frame. Every keystroke shapes the whole draft again. Ranges over six runs:

| Measure | 1× | 2× |
|---|---|---|
| Keystroke and frame, p50 | 1.2 ms | 1.2 ms |
| Keystroke and frame, p95 | 1.2–1.4 ms | 1.3–1.5 ms |

That is well inside the budget of two frames from keystroke to present (33 ms at 60 Hz), presenting aside. With the composer on screen, the other measures stayed within 1 ms of the core's baseline. Details: [ADR 0032](adr/0032-text-editing.md).

## Baseline: pop-ups (2026-12-03)

The sidebar now starts with a pick list of twelve channels. With its menu open, the benchmark times 60 pointer moves between the middles of the menu's first two rows, each changing the highlight. Each move builds and lays out the view, and is timed with the frame after it. Ranges over six runs:

| Measure | 1× | 2× |
|---|---|---|
| Pointer move over an open menu and frame, p50 | 0.92–1.1 ms | 1.0–1.1 ms |
| Pointer move over an open menu and frame, p95 | 1.0–1.7 ms | 1.1–1.4 ms |

The machine was busier than for the baselines above. Builds of `main` and of this change, run in turns five times each, had overlapping unchanged-frame, wheel, keystroke and resize times. Details: [ADR 0033](adr/0033-pop-ups-and-pick-list.md).

## Baseline: the virtual list (2026-12-04)

`cargo run --release -p duydas-toolkit --example list_bench` runs ADR 0018's scrolling script on the in-house toolkit, headless at 900 × 700 logical pixels. It covers 10,000 messages, 1,200 scroll steps, eight pages of older history added, two jumps and two resizes. Each step is timed with its frame, presenting aside. Ranges over six runs:

| Measure | 1× | 2× |
|---|---|---|
| Scroll step and frame, p50 | 0.34–0.36 ms | 0.80–0.96 ms |
| Scroll step and frame, p99 | 0.66–0.86 ms | 1.4–1.9 ms |
| Worst frame | 1.4–1.9 ms | 1.9–6.2 ms |
| Frames over 50 ms | 0 | 0 |

The criterion is p99 at most 16.7 ms and no frame over 50 ms (ADR 0018). Details: [ADR 0034](adr/0034-virtual-list.md).

## Baseline: a voice call (2026-12-19)

`cargo run --release -p duydas-client --example mouth_to_ear` runs two calls on this machine's audio devices, through a stand-in for the SFU with 20 ms each way and 1% loss, and times chirps that the second brings back. Same machine as above, in Linux containers whose sound server plays into a null sink, ten calls of four chirps each:

| Devices | p50 | p95 | Budget (p95) |
|---|---|---|---|
| PulseAudio 17.0 | 116 ms | 117 ms | 150 ms |
| PipeWire 1.4.2 | 121 ms | 121 ms | 150 ms |

The budget is for a physical loopback, through the air. On Windows 11, from the same machine's own speakers to its own microphone, ten calls gave **140 ms at p50 and 141 ms at p95**, within the budget; 37 of at least 40 chirps came through. The devices alone took 33 to 36 ms of that. At first it was 177 and 189 ms. Leaving out the capture device's effects and queueing less for playback made that 140 and 153 ms. Since then, speakers that run dry during the DTLS handshake no longer cost the call latency (ADR 0056). macOS and Linux have not been measured through the air. Through virtual devices on CI's runners, the median is 121 to 142 ms on macOS. On Windows it was 200 to 208 ms before that change and 173 and 190 ms after it, in two runs, still over the budget: the devices alone take 78 to 122 ms there, against 21 to 27 ms elsewhere.

In processor time, with five speaking, a call takes:

| | Voice thread | With the devices' and the socket's threads | Budget |
|---|---|---|---|
| One chirp of 60 ms a second, this end muted (`--speakers 5`) | 2.2 to 2.7% | 3.6 to 4.2% | 4% |
| The five and this end without a pause (`--speakers 5 --cost`) | 3.6 to 4.7% | 5.2 to 6.2% | 4% |

So the budget is missed when everybody speaks at once. A conversation lies between the two rows, and has not been measured. Details: [ADR 0056](adr/0056-call-engine.md).

## Baseline: passing voice on (2026-12-28)

`cargo run --release -p duydas-server --example voice` lets clients in rooms of several sizes talk for ten seconds through the server's part of a call, without sockets, on the same machine. A room of 25 with 3 who speak without a pause took **0.7% of one core**, and one in which all 25 do took 6%. Sending each packet takes the system 4.6 µs on top, about twice as long as preparing it. A [whole server in Linux containers](#baseline-a-call-with-25-people-2026-12-30) took much more. There is no budget for this yet. Details: [ADR 0114](adr/0114-passing-voice-on.md).

## Baseline: a call with 25 people (2026-12-30)

The whole server, with real sockets, TLS and its database. As for the [small server](#baseline-a-small-server-2026-12-26), it and its PostgreSQL 19 shared two hardware threads of one core, in Linux containers on the computer above. The 25 clients ran on the other cores. `examples/call.rs` measures it: 20 ms of voice in 80 bytes, which are 102 with RTP and its encryption, from each of those who speak, without a pause, and the time from one client to another, without devices, Opus and the jitter buffer.

| Speaking | Way | Runs | The server, of one hardware thread | p50 | p99 | Lost |
|---|---|---|---|---|---|---|
| 3 | UDP | 2 | 12–13% | 0.7–1.1 ms | 2.2–3.6 ms | none |
| 10 | UDP | 4 | 27% | 0.7–1.5 ms | 2–3 ms | none |
| 25 | UDP | 5 | 65–73% | 2.3–2.8 ms | 5–7 ms, once 74 ms | none |
| 3 | The web ([ADR 0120](adr/0120-voice-without-udp.md)) | 3 | 14% | 0.8–0.9 ms | 2.2–2.7 ms | none |
| 10 | The web | 3 | 23% | 0.7–0.8 ms | 1.6–1.7 ms | none |
| 25 | The web | 4 | 45% | 0.8–0.9 ms | 2 ms, once 12 ms | none |

Each run took 12 to 15 seconds, on a computer that otherwise had little to do. The server's part is that of its threads that took 1% or more: over UDP the one for voice, over the web also the one for connections, from one run each.

So **the server passed on one call of 25 with this little of a processor, even when all of them spoke**. With 10 who speak at the same time it took about a quarter of a hardware thread. The process had 8 MB in memory (`VmRSS`) after these runs. A call needs more than that:

- **The line has to carry it.** All 25 are 30,000 packets a second out of the server, about 30 Mb/s ([self-hosting](self-hosting.md#voice)).
- **A client plays 16 voices at once at most** (ADR 0055). The program hears all 24.

What else it shows:

- **Over UDP one thread does it all**, and four fifths of its time are the system's, for reading, waiting and sending together. For each packet it sends that is about 18 µs. So it is that thread that limits how much is said in all calls together.
- **It needs the processor to be there.** While other programs took more than nine tenths of the computer, 10 who spoke came to 28 to 50 ms at p99. With 25, two fifths of the voice and more were lost, as the server did not read its socket in time. An earlier version of the program measured that, in two runs each.
- **The web is not better than UDP,** though it looks so here. Several packets for one listener go out at once, but there was no way to go. On a long line it has gaps when many speak, and one lost packet holds up those behind it (ADR 0120).

Not measured: a real network, a rented small server, several calls at once, and a call beside the 10,000 clients of the small server.

## Baseline: waiting on sockets (2026-12-19)

`cargo run --release -p duydas-sys --example poll` times an echo of 64 bytes over one connection, and a wake from another thread, while other connections idle: 10,000, or as many as its argument says. Same machine as above, the medians of 20,000 echoes and 1,000 wakes in five runs each:

| | Echo, none idle | Echo, 10,000 idle | Wake, none idle | Wake, 10,000 idle |
|---|---|---|---|---|
| Windows 11 | 25–26 µs | 25–26 µs | 10 µs | 9–11 µs |
| Linux container | 48–51 µs | 48–50 µs | 28–30 µs | 26–29 µs |

Details: [ADR 0057](adr/0057-event-loop.md).

## Baseline: the server's event loop (2026-12-20)

`cargo run --release -p duydas-net --example server` times an echo of 64 bytes while 10,000 other connections idle, each with a timer, and messages of 256 bytes to 1,000 of them, from the thread that sends one to the last receipt. Same machine as above, in use at the time: the median of three runs on Windows and four on Linux, and their range.

| | Echo p50 | Echo p99 | Last of 1,000, p50 | Last of 1,000, p99 |
|---|---|---|---|---|
| Windows 11 | 57 µs (38–62) | 121 µs (116–122) | 24 ms (23–35) | 41 ms (38–142) |
| Linux container | 64 µs (58–78) | 128 µs (116–253) | 5 ms (5–6) | 13 ms (12–15) |

Without the idle connections, an echo takes 38 µs at the median on Windows and 65 µs on Linux. The budgets, 10,000 idle connections on 2 vCPUs and 4 GB and 50 ms at p99 for a channel of 1,000, are for the whole server, TLS and WebSocket included, and are still to be measured. On Linux, an idle connection takes about a third of a KiB of the process's memory, not counting what the system keeps for it. Details: [ADR 0058](adr/0058-server-loop.md).

## Baseline: HTTP/1.1 (2026-12-22)

`cargo run --release -p duydas-net --example http` reads a request of 492 bytes, like a browser's, and writes a short answer: first without sockets, then over the event loop, one after the other and from 64 connections at once. Same machine as above, four runs on Windows and three on Linux:

| | Without sockets | One after the other, p50 | p99 | From 64 connections |
|---|---|---|---|---|
| Windows 11 | 2.4–2.6 µs | 30–35 µs | 57–91 µs | 45,000–51,000 a second |
| Linux container | 2.4–2.5 µs | 67–76 µs | 154–185 µs | 30,000–34,000 a second |

Details: [ADR 0059](adr/0059-http.md).

## Baseline: WebSocket (2026-12-22)

`cargo run --release -p duydas-net --example websocket` reads messages and writes them back, first without sockets and then over the event loop, and sends messages to 1,000 peers, from the thread that sends one to the last receipt. Same machine as above, with little else to do, three runs on Windows and six on Linux:

| | Windows 11 | Linux container |
|---|---|---|
| Read and answered without sockets, 256 bytes | 73–75 ns | 40–52 ns |
| The same, 64 KiB | 4 µs, or 20 µs in two of the runs | 4 µs |
| An echo of 256 bytes, p50 | 25–26 µs | 46–48 µs |
| An echo of 256 bytes, p99 | 46–51 µs | 84–95 µs |
| 256 bytes to 1,000 peers, until the last, p50 | 14 ms | 3–4 ms |
| 256 bytes to 1,000 peers, until the last, p99 | 24–27 ms | 8–11 ms |

The budget of 50 ms at p99 for a channel of 1,000 is for the whole server. With other programs taking much of the processor, some runs took up to 102 ms on Windows, which is over that budget, and 22 ms on Linux. Details: [ADR 0060](adr/0060-websocket.md).

## Baseline: TLS (2026-12-22)

The same example does its runs over TLS too, and times handshakes and sealing without sockets. Same machine, five runs on Windows with other programs in use, and four on Linux:

| | Windows 11 | Linux |
|---|---|---|
| The server's part of a handshake, p50 | 1.4–3.1 ms | 0.8–1.0 ms |
| 256 bytes, sealed | 1.4–4.1 µs | 1.4–1.5 µs |
| 64 KiB, sealed | 188–410 µs | 182–219 µs |
| An echo of 256 bytes, p50, without TLS | 34–55 µs | 56–67 µs |
| The same with TLS | 58–77 µs | 66–81 µs |
| 256 bytes to 1,000 peers, until the last, p99, without TLS | 32–64 ms | 11–15 ms |
| The same with TLS | 38–94 ms | 11–18 ms |

A session takes about 28 KiB on a server. Three of the five runs on Windows were over the budget of 50 ms at p99 with TLS, and one without it. Details: [ADR 0061](adr/0061-tls.md).

## Baseline: PostgreSQL (2026-12-22)

The `postgres` example of `duydas-postgres` writes a message, its entry in the event log and the channel's new number in one transaction, with a database in Docker on the same machine. Two runs each on a nearly idle computer, 4 s for each row:

| | Windows 11 | Linux container |
|---|---|---|
| 1 connection, p50 | 4.5–4.6 ms | 2.4 ms |
| 1 connection, p99 | 7–8 ms | 3 ms |
| 16 connections, p50 | 6.8–7.0 ms | 4.3 ms |
| 16 connections, p99 | 11 ms | 5 ms |

With other programs busy on half of the processors, the p99 went up to 54 ms on Windows and 25 ms on Linux. Details: [ADR 0064](adr/0064-postgresql.md).

Through a pool of 16 connections, in two runs on Windows and three on Linux:

| | Windows 11 | Linux container |
|---|---|---|
| 16 threads ask, a second | 2,206–2,288 | 3,472–3,586 |
| 16 threads ask, p50 | 6.7–6.9 ms | 4.4 ms |
| 16 threads ask, p99 | 10 ms | 5–7 ms |
| 64 threads ask, p50 | 27–28 ms | 18 ms |
| 64 threads ask, p99 | 41–47 ms | 22–41 ms |

Three earlier runs were slower, with a p99 of up to 460 ms, and the cause is not known. Details: [ADR 0065](adr/0065-pool-and-migrations.md).

## Baseline: a small server (2026-12-26)

10,000 clients that only stay connected, 1,000 more that read one channel, and 200 messages to it, 5 a second. The server and its PostgreSQL 19 shared two hardware threads of one core and 4 GB, in Linux containers on the computer above; the clients ran on others. The server began with room for 1,024 open files, as under systemd. `examples/load.rs` measures it.

The budget counts from the commit to the last receipt. The commit is after the message was sent and before its author has the answer. So the true time is longer than the one from the answer, and shorter than the one from sending. Each line is one run:

| p99 (p50) | From the answer | From sending |
|---|---|---|
| With TLS | 24 ms (16) | 33 ms (24) |
| With TLS | not measured | 38 ms (24) |
| With TLS | not measured | 61 ms (24) |
| Without TLS | 22 ms (14) | 47 ms (20) |
| Without TLS | not measured | 48 ms (21) |
| Without TLS | 27 ms (14) | 75 ms (20) |
| With TLS, while other programs took all the rest of the processor | 65 ms (31) | 91 ms (43) |

So **four of the six runs on a computer that was not busy are within the budget of 50 ms**, even from sending. The two with 61 and 75 ms do not tell, and the one on a busy computer is not within it. The slow messages were probably those whose commit took long: the database's log has some of 25 to 100 ms in these runs, on a disk in a virtual machine that other programs used too. Two more runs with TLS were cut off by their time limit before the first message, as the disk took too long to make 11,000 sessions. A rented small server was not tried.

| | Without TLS | With TLS |
|---|---|---|
| The server's memory | 26 MB | 330 MB |
| The database's memory | 100 MB | 100 MB |
| Until 10,000 clients are connected | 3–4 s | 14–35 s |

## Baseline: gateway (2026-12-22)

`cargo run --release -p duydas-server --example gateway` connects 1,000 clients that read one channel, and sends 100 messages to it, 5 a second. The times go from sending a message to the last of its receipts, so they are longer than the budget counts, which begins with the commit. Database, server and clients shared one computer that was nearly idle otherwise. Two runs each:

| | Windows 11 | Linux container |
|---|---|---|
| Without TLS, p50 | 24–27 ms | 12–13 ms |
| Without TLS, p99 | 29–55 ms | 17–21 ms |
| With TLS, p50 | 28–30 ms | 16 ms |
| With TLS, p99 | 32–38 ms | 23 ms |

The budget is less than 50 ms at p99. With other programs in use, the p99 went up to 51 ms on Linux and 96 ms on Windows. Details: [ADR 0070](adr/0070-gateway.md).

## Baseline: long and hostile text (2026-12-31)

Measured with a program that is not kept: the toolkit without a window at 900 × 700 px, with an allocator that counts. Windows 11, the computer above, which had other work at the same time. The memory is exact, the times are not. Before and after ADR 0130:

| Memory after | Before | After |
|---|---|---|
| 1,000 keys typed into a draft of 300 characters | 122 MiB | 12 MiB |
| The same with 4,000 characters | 698 MiB | 17 MiB |
| The same with 16,000 characters | 2,213 MiB | 15 MiB |
| 1,000 messages of 300 characters shown in turn | 87 MiB | 8 MiB |
| The same with 4,000 characters | 807 MiB | 19 MiB |

A key and its frame took as long as before: 0.7 ms for 300 characters, and 4 ms for 4,000. The most while typing was 24 MiB.

| An emoji and then only joiners | Before | After |
|---|---|---|
| Shaping 16 KiB | 302 ms | 19 ms |
| First frame with 15 messages of 2,000 bytes | 317 ms | 43 ms |
| First frame with 15 messages of 16 KiB | 6 s | 0.3 s |

## Baseline: long messages and long lists (2027-01-01)

Measured with a program that is not kept: the app without a window at 1100 × 720 px, with the fonts of Windows 11, on the computer above. Before and after ADR 0132, three runs of each in turn. The ranges are of the p50 of the three, and for the jumps of the p95, as most of them need no new row.

| All messages have | A channel of 200 is shown, before | After | A jump of 2,400 px among 1,000, before | After |
|---|---|---|---|---|
| A line or two | 5–10 ms | 3–6 ms | 6–9 ms | 4–5 ms |
| 1,000 characters | 25–41 ms | 5–10 ms | 44–75 ms | 10–13 ms |
| 4,000 characters | 115–149 ms | 13–16 ms | 156–197 ms | 20–27 ms |
| 16 KB | 334–383 ms | 44–67 ms | 412–431 ms | 65–71 ms |

| Messages in the shown channel | A message comes, with its frame, before | After |
|---|---|---|
| 1,000 | 0.9–1.3 ms | 0.7–1.0 ms |
| 10,000 | 1.3–2.6 ms | 0.8–1.5 ms |
| 100,000 | 11–22 ms | 4–5 ms |
| 432,000 | 89–177 ms | 13–18 ms |

The longest messages are still over the 50 ms that nothing may take, by up to 21 ms: one of them alone is higher than the view.

## Baseline: an open channel and very many channels (2027-01-02)

Measured with programs that are not kept, on the computer above, in one run each: the app without a window, before and after ADR 0133. In the first, 432,000 messages of a line came to the channel that is shown, which is five a second for a day. What counts is the private memory of the process, read nine times on the way.

| Messages that came | Memory before | After |
|---|---|---|
| 48,000 | 48 MB | 33 MB |
| 240,000 | 201 MB | 47 MB |
| 432,000 | 342 MB | 44 MB |

It was never over 49 MB. The second has the p50 of 41 keys in the composer, and of 41 moves of the pointer between two channels, each with its frame. The server allows 1,000 channels, and the app accepts 10,000.

| Channels | A key before | After | A move of the pointer before | After |
|---|---|---|---|---|
| 100 | 0.95 ms | 0.74 ms | 0.30 ms | 0.22 ms |
| 1,000 | 3.5 ms | 0.44 ms | 1.9 ms | 0.21 ms |
| 10,000 | 50 ms | 0.25 ms | 27 ms | 0.13 ms |

With 100 channels nothing changed, so the differences there are those between two runs.
