# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Cargo workspace: client, server, shared crates and `xtask`.
- `duydas-i18n`: Fluent-syntax messages with compile-time typed keys, system language detection, live language switching, number/date formatting, Turkish-aware case mapping and a pseudo-locale.
- en-US, tr-TR and ja-JP seed translations.
- Desktop shell with language picker, formatting preview and an IME-aware composer.
- `cargo xtask i18n-check` and `cargo xtask perf`.
- CI: formatting, i18n check, typos, cargo-deny, rustdoc and MSRV, plus clippy, nextest and doctests on Windows, macOS and Linux. CodeQL and Dependabot.
- Architecture docs, ADRs, threat model draft, performance budgets and contributor guides.
- Send button in the composer.
- `duydas-ui::virtual_list`: windowing for variable-height, bottom-anchored lists (Fenwick-tree height index, measured rows, prepend-safe positioning).
- `spikes/virtual-list` and `cargo xtask vlist`: scripted 10k-message scroll benchmark across renderers and scale factors.
- `duydas-sys::window`: in-house window layer with a Win32 backend (ADR 0023). It has:
  - a blocking event loop;
  - keyboard and text input, and IME composition with candidate placement;
  - pointer, wheel and capture-loss events;
  - clipboard text and per-monitor DPI;
  - damage-based presentation of CPU-rendered frames.

  In the example on Windows 11: first frame 14 ms (p50) / 16 ms (p95) after `main` over 21 runs, 5.8 MB private memory, 0.0 ms CPU over a 3 s idle sample.
- `duydas-sys::window`: an X11 backend (ADR 0035), loaded at run time with no build-time X11 files. It has:
  - a blocking event loop with cross-thread wakes;
  - keyboard input with Windows-compatible scan codes, and text through XIM with inline preedit, dead keys through Xlib's own input method (in password fields too), and a server found when it starts after the window or restarts;
  - pointer, wheel and capture-loss events;
  - clipboard text by ICCCM, incremental for large text, handed to a clipboard manager on close;
  - scale from `Xft.dpi`, followed while the window runs;
  - damage-based presentation, with the first frame drawn before the window appears.

  Its tests drive real windows under Xvfb, which CI now runs on Linux, once alone and once with IBus as the input method server. Under Xvfb, the example's first frame comes 12 ms (p50) / 13 ms (p95) after `main` over 21 runs, with 5.6 MB PSS and no CPU while idle.
- `duydas-render`: in-house CPU renderer (ADR 0024), with no runtime dependencies and no `unsafe` (its windowed example uses `duydas-sys`). It has:
  - anti-aliased rectangles, rounded rectangles and borders;
  - glyph and icon masks, and images with rounded corners;
  - clips and scroll layers;
  - tile-fingerprint damage tracking, so only damaged tiles are redrawn and presented;
  - scroll blitting, so scrolling moves existing pixels and repaints the exposed rows plus whatever changed.

  Incremental frames are tested pixel for pixel against full redraws.
- `cargo xtask render-bench`: replays the ADR 0018 scrolling session on the new renderer and checks the budget. Headless with synthetic glyphs, median p99 over five runs with damage tracking is 1.5 ms at 1× and 2.5 ms at 2× (budget: 16.7 ms), with no stalls over 50 ms.
- `duydas-text`: in-house Unicode 18.0 text segmentation (ADR 0025), with no dependencies and no `unsafe`. It finds grapheme clusters, word boundaries, and line break opportunities that follow the Japanese line-breaking rules, with a strict and a loose mode for small kana. It passes Unicode 18.0's grapheme, word and line break conformance tests.
- `cargo xtask unicode-gen`: regenerates `duydas-text`'s tables and conformance data from the Unicode Character Database.
- `duydas-text::font`: in-house OpenType parsing and glyph rasterization (ADR 0026), with no dependencies and no `unsafe`. It reads TrueType and CFF outlines (CID-keyed included) from fonts and collections, character maps with Japanese variation sequences, metrics and names, and turns glyphs into anti-aliased coverage masks for `duydas-render`. Malformed fonts fail with an error, with the work per glyph bounded. It reads all 2,051,134 glyphs of 415 installed faces without an error, and rasterizes a glyph in 3–16 µs at 12–48 px.
- `duydas-text::shaping`: in-house text shaping and font fallback (ADR 0027), with no dependencies and no `unsafe`. It applies a font's GSUB and GPOS lookups (ligatures, contextual and language-specific forms, kerning, mark positioning) or its legacy `kern` table, with HarfBuzz's feature planning, normalization and fallback mark positioning, and picks a font from a fallback list for each grapheme cluster. For left-to-right scripts that need no script-specific shaper, its output matches HarfBuzz 10.4.0 in all 275,310 runs over 437 installed faces. A hostile font cannot make it run away: the work per run is bounded as in HarfBuzz.
- `duydas-text::bidi`: the Unicode Bidirectional Algorithm (UAX #9, Unicode 18.0; ADR 0028), with no dependencies and no `unsafe`. It splits text into paragraphs, resolves an embedding level for every byte, and gives each line's runs in display order. It passes all of BidiTest.txt and BidiCharacterTest.txt.
- `duydas-text::layout`: in-house paragraph layout (ADR 0029), with no dependencies and no `unsafe`.
  - It breaks shaped text into lines at a width, with hanging spaces, words that are too long broken between graphemes, tab stops and line breaks.
  - It reorders each line for display and places the glyphs with CSS line metrics and alignment.
  - It finds the caret, hit-test positions, selection rectangles and arrow-key moves in bidirectional text.
  - `ShapedText` keeps the shaped text, so a layout at a new width reuses the glyphs of whole runs and shapes again only the pieces of runs that its breaks cut.
  - Font fallback can take a run's direction, counting a font with a character's mirror image (`shaping::itemize_with`).
- `duydas-text::glyph_cache`: in-house glyph cache (ADR 0030), with no dependencies and no `unsafe`. It keeps glyphs rasterized at quarter-pixel positions within a memory budget, evicting the least recently used first, and hands out the same image while a glyph stays cached, so a glyph drawn again with the same position, color and clip adds no damage. A hit takes about 18 ns. The `paragraph` example now draws through it.
- `duydas-text::shaping`: right-to-left shaping (ADR 0028), with mirroring, `rtla`/`rtlm`, HarfBuzz's modified combining classes and its Hebrew shaper. Over 403,788 runs on 437 installed faces, the output matches HarfBuzz 10.4.0 in both directions except in Arabic, which needs a joining shaper, and two documented cluster and COLR v1 differences.
- CI: a `Unicode` workflow regenerates the Unicode tables and runs the full bidirectional conformance tests, weekly and on pull requests that touch them.
- `duydas-toolkit`: the in-house UI toolkit's core (ADR 0031), with no `unsafe`. An Elm-style `App` (update and view) runs in a `duydas-sys` window through `run`, or headless through `UserInterface`. It has:
  - layout in logical pixels with fixed, shrinking and filling lengths, drawn snapped to physical pixels;
  - widget state kept by id across rebuilds, with keys for widgets that move;
  - pointer capture, Tab focus, input-method routing to the widget that started a composition, and wheel scrolling that passes what an inner list cannot use outward;
  - caches for shaped text and line layouts, so an unchanged frame reshapes nothing;
  - `text`, `container`, `row`, `column`, `space`, `rule`, `button` and `scrollable`, with dark and light themes.

  An idle window does no work, and pointer moves update hover without rebuilding the view. In the headless benchmark (200 messages, 1×), an unchanged frame takes about 0.8 ms and a wheel step about 1 ms. The `shell` example runs the localized shell on it.
- `duydas-toolkit`: text editing (ADR 0032). `text_editor` (multi-line) and `text_input` (single-line) edit a `Content` the app owns. They have:
  - selection with the pointer and the keyboard, by grapheme, word, line and page, in bidirectional text;
  - the clipboard, read only when the user pastes;
  - undo and redo, a word at a time;
  - input-method composition drawn inline, with the candidate window at the caret;
  - Enter to submit and Shift+Enter for a new line. Enter never submits while a composition is under way.

  `duydas-text`'s layout gains `grapheme_at`, the grapheme under a point.

  A keystroke in a 300-character draft, frame included, takes about 1.2 ms in the headless benchmark. The `shell` example's composer now uses it.
- `duydas-toolkit`: pop-ups and the pick list (ADR 0033). A widget opens one pop-up at a time above the window's content, anchored to where it shows, below it or above it where there is more room. While it is open:
  - a click or the wheel outside it only closes it;
  - nothing under it is hovered;
  - keys go to it first.

  `pick_list` shows the selected option and opens a menu of the options. The menu works with the pointer and the keyboard, scrolls past eight options, and picks on release after a press on the pick list. A pointer move over an open menu, frame included, takes about 1 ms in the headless benchmark. The `shell` example's language switch now uses it.
- `duydas-toolkit`: the virtual list (ADR 0034), the port of ADR 0018's prototype. `virtual_list` lays out only the rows near the view, measures them as they come, and keeps the first row in view where it is while rows are added, removed or measured elsewhere. It can follow its end like a chat, jump to a row, and ask for more history as either end comes near. Adding older history moves no pixel on screen. On ADR 0018's script, 10,000 messages scroll at a p99 of 0.66–0.86 ms a frame at 1× and 1.4–1.9 ms at 2× on the CPU renderer, with no stalls. The `shell` example's history now uses it, with no cap on its length.
- `duydas-text`: a `testing` feature with a small font of box glyphs, for other crates' layout tests.

### Changed

- Third-party crates are being replaced with in-house code (ADR 0021). Done so far: localization (own FTL parser and resolver, hand-written CLDR data for en, tr and ja), permissions flags and system language detection (`duydas-sys`, the only crate allowed `unsafe`). Our crates no longer depend on ICU4X, Fluent, sys-locale, unic-langid or bitflags directly. sys-locale and bitflags remain in `Cargo.lock` through Iced until the in-house UI replaces it.
- The build now fails on invalid FTL in any locale: syntax errors, duplicate ids, references to missing messages, terms or attributes, and reference cycles.
- `duydas-sys::window`: `Event::RedrawRequested` now says which area the system exposed, so frames the app requested can present only their damage. `Event::Wheel` carries the pointer position, and its deltas are now `dx` and `dy`.

### Fixed

- `duydas-toolkit`: a key's release reaches the widget that got its press even when the input method consumed a quick second tap of the key first, and that second tap's repeats stay the input method's.
- Plain Enter sends only while the composer is focused and no IME composition is tracked; Shift+Enter is left to Iced. Testing with real input methods is still pending.
- Messages missing a value or failing to resolve now fall back to English instead of showing partial text.
- Message counts use locale grouping (`1.234 mesaj`).
- Pseudo-locale no longer mangles interpolated user data.
- Generated localization code no longer embeds machine-specific absolute paths.
- `xtask perf` drains the child's stderr while waiting, so a chatty app cannot block on a full pipe.
- `xtask` decodes every JSON escape in the executable path Cargo reports, so a target directory with unusual characters works.
- `xtask perf` validates `--runs`, times out when no marker arrives, always cleans up the child process and uses the executable path Cargo reports.
- The hardcoded-string lint handles multi-line calls, raw strings and comments.

### Security

- CI runs clippy on Windows and macOS too, so platform-specific `unsafe` code is linted where it compiles.
- nextest stops a hung test after 2 minutes.
- CI installs typos and cargo-deny through `taiki-e/install-action`, which verifies SHA256 checksums of downloaded binaries.
