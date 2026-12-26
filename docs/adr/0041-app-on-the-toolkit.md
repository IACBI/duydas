# 0041. The app on the in-house toolkit

- Status: Accepted
- Date: 2026-12-08

## Context

ADR 0021 kept the desktop app on Iced until the in-house toolkit could do what the app needs. It now can: windows, input methods and the clipboard on Windows, Linux and macOS (ADR 0023, 0035, 0036, 0037), text editing, pop-ups and the virtual list (ADR 0032 to 0034), the system's fonts (ADR 0039) and its color scheme (ADR 0040).

## Decision

- **The app runs on `duydas-toolkit`, and Iced is gone.** So are all its dependencies: `Cargo.lock` lists only this workspace's crates.
- **The app keeps its structure:** the same state, update and view, and everything the Iced app did. What changed:
  - The history is a virtual list. It keeps every message, where it kept the last 200, and follows the newest.
  - Enter during a composition is the toolkit's business (ADR 0032). The app no longer tracks compositions.
- **`duydas-ui` holds the spacing, type and radius scales,** and picks the toolkit's theme for the system's color scheme. The palettes were in the toolkit already.
- **`App::first_frame_shown`** tells an app that its first frame is on screen. `cargo xtask perf` measures up to it, so the marker is now `first_present`. Iced only announced the start of a frame. (Since 2026-12-26 it is `App::frame_shown`, after each frame, as the app also reports when a channel is there.)
- **Windows release builds have no console window.**
- **Removed with Iced:** the `duydas-ui` prototype of the virtual list, `spikes/virtual-list` and `cargo xtask vlist` (ADR 0018 and `docs/performance.md` keep their measurements), and the toolkit's `shell` example, which the app has become.

## Not covered

- Screen readers (step 6): Iced had no support for them either. ADR 0042 added them on Windows.
- A message on screen when the app cannot start. It goes to the standard error stream, which a release build on Windows does not show.

## Testing

- The app runs without a window, in every language, at its initial and smallest size and at 2×: it finds the composer with the pointer, types, sends with Enter and with the button, composes Japanese, changes the language with the keyboard, and changes colors with the system.
- CI starts the real app on Windows, macOS, X11 and Wayland, and waits for its first frame.

Both release builds were started 11 times in turns on the machine of `docs/performance.md` (Windows 11):

| | Iced 0.14 (wgpu, its default) | In-house |
|---|---|---|
| Spawn to first frame, p50 (range) | 2,236 ms (1,367–3,388) | 28 ms (26–69) |
| Private bytes | 246 MB | 6.5 MB |
| Working set | 219 MB | 14 MB |
| Executable | 8.0 MB | 1.0 MB |

Iced's time is to the start of its first frame, the in-house one until the window shows it. Iced's varies: an earlier set of 11 had a p50 of 1,412 ms, and ADR 0017 measured 790 ms; there, its CPU renderer took 82 ms and 10 MB and failed the scrolling budget.
