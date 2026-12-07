# 0037. Cocoa window backend

- Status: Accepted
- Date: 2026-12-07

## Context

`duydas-sys` has window backends for Windows (ADR 0023), X11 (ADR 0035) and Wayland (ADR 0036). macOS is the last platform on which the desktop app still needs Iced to open a window. The macOS backend must offer what ADR 0023 lists and behave like the other three, since the toolkit is written against their common contract.

There is no Mac to develop on. The code is checked for both Apple targets on Windows and runs only on CI's macOS machines, so what can be tested automatically has to be.

## Decision

- **Objective-C, in-house.**
  - The backend calls the Objective-C runtime directly: `objc_msgSend`, cast to the type of each method. Tables of selectors and types, one per class, generate safe Rust methods, so messages are sent from one file. The declarations were checked against bindings generated from Apple's headers.
  - References are counted: a Rust value holds one, and results AppKit autoreleases are retained. Each pass of the event loop has its own autorelease pool.
  - Two classes are made at run time: the view (`NSTextInputClient`) and a delegate for the window and the app. Their methods only queue events. The handler runs after they return, so nothing it does happens inside AppKit's work.
  - macOS 11 or later, on Apple silicon and Intel.
- **Main thread.** AppKit works only there. `run` returns `Error::NotMainThread` on any other thread, and an error without a login session (over SSH), where AppKit would end the process.
- **Event loop.**
  - `nextEventMatchingMask:` and `sendEvent:`, as `NSApplication`'s own loop, which cannot be left and entered again.
  - AppKit runs loops of its own while the user resizes a window or opens a menu. Wakes, frames and queued events are therefore handled in the thread's run loop, in its common modes: a source for wakes, an observer that runs before the loop sleeps, and a timer for the next frame.
  - A due frame waits for other events once.
- **Frames.**
  - They are paced by a timer at the screen's refresh rate, not by the display link: `CVDisplayLink` calls from another thread, and `CADisplayLink` needs macOS 14.
  - A window that is covered, minimized or on another space gets four frames a second. The toolkit paces its messages by its frames, so they must not stop.
  - A frame with a new size goes out at once, before Core Animation shows the window at that size.
- **Presentation.**
  - Frames are copied into `IOSurface`s, which the view's layer shows without another copy. Each surface remembers the damage it missed, as on Wayland. There are up to four, as the window server keeps some.
  - They are tagged sRGB, so colors are right on wide-gamut screens.
- **The first frame.** A window is ordered in with its first frame after becoming visible, never unpainted.
- **Size and scale.** AppKit measures in points. The scale is the window's backing scale factor; sizes and positions are converted to physical pixels.
- **Keyboard.**
  - Scan codes are those a PC keyboard sends for the same physical key, as on the other platforms. Names follow the active layout; with Command, the layout's Command variant.
  - Command is `logo`, Option `alt`.
  - Command+Q and Command+W ask to close, Command+H hides the app, Command+M minimizes the window, Control+Command+F toggles full screen and Control+Command+Space opens the emoji picker. There is no menu bar yet to do it: its titles need translations, which `duydas-sys` does not have.
  - AppKit does not pass on the release of a key held with Command. The loop does.
  - A held key repeats. The accent menu would need the text around the cursor.
- **Input methods.**
  - Key presses go through `interpretKeyEvents:`. What a press types waits until the press itself is known, as the contract puts the key first.
  - A key the input method used is `ImeProcess`. A key that ends a composition and is then left to the app (Enter in Korean) comes after the commit, under its own name.
  - A click, or disallowing input methods, keeps the composed text as a commit.
  - While input methods are disallowed, characters come from the key event alone. Dead keys do not compose there.
- **Pointer.** Control and a click is the right button. Wheel notches come as they are; 48 points of touchpad scrolling count as a notch, the distance the toolkit scrolls for one.
- **Clipboard.** Plain text on the general pasteboard.
- **Quitting** from the Dock, or logging out, arrives as `CloseRequested`. The app's own answer decides, so a logout waits for the user to try again.

## Measurements

On GitHub's Macs, which are virtual machines without a graphics card of their own. Release build of `examples/window.rs`, 1024×720 (scale 1; 1024×656 on Apple silicon, whose screen is smaller). No real Mac has been measured.

| | Apple silicon, macOS 15 | Intel, macOS 15 | Intel, macOS 26 |
|---|---|---|---|
| `main` → first successful present, p50 of 21 runs (in-process clock) | 159 ms | 202 ms | 340 ms |
| Present cost, full frame vs one 48×48 damage rectangle | 0.3 ms vs 3 µs | 1.6 ms vs 115 µs | 1.9 ms vs 131 µs |
| Peak memory footprint | 19.4 MB | 13.7 MB | 14.9 MB |
| Example binary | 0.5 MB | 0.5 MB | 0.5 MB |

An idle window gets no events after those that follow showing it.

## Consequences

- **Verified by tests** with real windows on CI's Macs, Apple silicon and Intel:
  - startup order, the first frame, hiding and showing again, resizing, closing;
  - a frame read back from the screen;
  - frame pacing, and frames and wakes not holding each other back;
  - key names and typed text, and Command shortcuts through AppKit's own dispatch;
  - compositions, as input methods call the view, and the candidate window's position;
  - the pointer, the wheel and the clipboard;
  - handler panics, and `run` on another thread or inside itself.

  They are a test binary of their own (`tests/cocoa`). Rust's test harness keeps the main thread, so this one has its own, which understands `cargo test` and `cargo nextest`.
- **Not verified automatically:** real input methods, touchpads, Retina screens, several screens, full screen and live resizing. These join the manual matrix in `docs/i18n-guide.md`.
- **Limitations:**
  - No menu bar, and so no shortcuts but those above and the toolkit's (ADR 0032).
  - Timer pacing can miss or double a refresh now and then.
  - Hiding a full-screen window leaves its space empty until the user switches.
  - No drag and drop, touch or window icon, as on the other platforms. (System theme changes: ADR 0040.)
- **Next:** system fonts on Linux and macOS, then the desktop app leaves Iced.
