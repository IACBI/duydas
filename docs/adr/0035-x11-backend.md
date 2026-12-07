# 0035. X11 window backend

- Status: Accepted
- Date: 2026-12-05

## Context

ADR 0023 gave `duydas-sys::window` one platform-neutral API and a Win32 backend. Linux and macOS still return `Error::Unsupported`, so the toolkit (ADR 0031) runs only on Windows. The app cannot leave Iced (ADR 0021 step 6) until every platform has a backend. The backends come first, one at a time: X11, then Wayland, then Cocoa.

X11 comes before Wayland for two reasons:

- XWayland runs X11 clients on GNOME and KDE Wayland sessions, so one backend reaches every Linux desktop until the Wayland one exists.
- Xvfb runs it headless, so CI can drive real windows the way the Windows tests drive hidden ones.

The backend needs what ADR 0023 lists: one window, keyboard and text input, input methods with inline preedit, the pointer, clipboard text, scale changes and damage-based presentation. It must cost nothing while idle, and it must behave like the Win32 backend, since the toolkit is tested against that.

## Decision

- **Linux only, for now.** The backend uses Linux's C library. Other Unix systems get `Error::Unsupported`, as macOS does until its backend lands.
- **Xlib, loaded at run time.**
  - `libX11.so.6` is opened with `dlopen` when the first window opens. Building needs no X11 development files. On a system without the library, `run` returns `Error::Os` and the program does not fail at startup.
  - `XInitThreads` runs before any other Xlib call, and each window thread opens its own display connection.
  - Only libX11 is used (its XKB and XIM parts included): no XCB, XInput2, MIT-SHM or other extensions.
  - Declarations are written by hand from `Xlib.h`, `Xutil.h` and `XKBlib.h`, under the ADR 0021 rules.
  - Xlib's default error handler exits the process. A recording handler is installed once instead, and errors are kept per connection.
- **Event loop.**
  - The loop blocks in `poll` on the connection and a wake pipe. Before each `poll` it checks `XPending` again: any Xlib call, even a flush, can read events into Xlib's queue, where `poll` cannot see them. Testing found that lost wakeup.
  - X events are translated one at a time. Each one's events are delivered before the next is translated, so what the handler does about a click (focusing another editor, say) applies to the key after it.
  - After 64 X events (merged motion counts), the loop checks the wake pipe, and a requested frame goes before more X events. A stream of X traffic holds back neither wakes nor frames.
  - Events reach the handler from a queue, never re-entrantly, as on Windows. Input-method callbacks run inside Xlib calls, so they only record what happened.
- **Wakes.** `Proxy::wake` writes one byte to a non-blocking pipe. A flag merges a burst into one `Wake`. The write end is closed under the proxy's lock at teardown, after which `wake` returns false.
- **Redraws.** Requests and Expose rectangles merge into one `RedrawRequested`. It is delivered once nothing else is waiting, so an animation cannot starve input or wakes. What arrives while a frame is due goes first only once, so a stream of wakes or events cannot starve the frame either. `exposed` is the bounding box of what the server exposed. A hidden window's frames expose all of it, as on Windows.
- **The first frame.**
  - `set_visible(true)` maps the window after the next frame.
  - That frame is also written into a pixmap, set as the window's background before `XMapWindow`. The server paints the frame the moment the window maps, so an unpainted window is never on screen. This plays the role of cloaking on Windows. The pixmap is kept only after a round trip confirms the server made it.
  - Hiding withdraws the window, as ICCCM asks, so a window manager forgets it even when it was minimized. A window manager that maps the window after the app hid it gets it withdrawn again.
  - After the first frame while mapped, the pixmap is freed and the app presents exposed areas itself.
- **Presentation.**
  - Each damaged rectangle goes out with `XPutImage` as a 32-bit `ZPixmap` on a depth-24 TrueColor visual. Pixels are converted only when the visual's channel masks differ from the frame's.
  - `present` fails if Xlib cannot describe the buffer. Errors the server reports for a frame surface on a later `present`.
- **Scale.**
  - The scale is `Xft.dpi / 96`, from the root window's `RESOURCE_MANAGER`, which desktops set and GTK and Qt read on X11.
  - It is watched through the root's property changes. A new value sends `ScaleFactorChanged` with the new size already in place, then `Resized`. The window keeps its logical size.
  - At startup, `ScaleFactorChanged` comes before `Resized`, as on Windows.
- **Keyboard.**
  - Keys are named from the keysym of the active group at level 0, so Shift does not rename them. A key with no Latin letter takes one from another group, as Windows gives `VK_C` to the C key whatever the layout, so Ctrl+C works on a Russian layout.
  - A held key keeps the name it was pressed with until it is released.
  - Scan codes are Windows' set-1 codes, converted from evdev keycodes (X keycode − 8). Enter is `0x1C`, as the toolkit expects, and F13–F24 and the Japanese keyboard's keys have their own codes. Keys with no set-1 code get `0x8000 | evdev`, so each physical key still has a distinct code.
  - Repeats are presses without releases (XKB detectable auto-repeat). Without it, a release and a press with the same time merge into a repeat.
  - Modifiers are reported as they are after the key, as on Windows. Alt and the logo key come from the server's modifier map.
  - AltGr (`ISO_Level3_Shift`) chooses characters. It is `Key::Other`, not a modifier, so a toolkit that opens menus on Alt ignores it.
  - Control or Alt with a key types nothing, as on Windows. AltGr still types.
  - Without an input context, text comes from the keysym: Latin-1, Unicode keysyms, the keypad, and the legacy sets from a table generated from xorgproto's `keysymdef.h` (Turkish `ğ` is `0x02bb`). `XLookupString`'s bytes are in the locale's encoding, so they are used only as valid UTF-8 for a keysym the table lacks.
- **Input methods (XIM).**
  - XIM needs a locale Xlib supports. If the program never set `LC_CTYPE`, it is set from the environment, or to `C.UTF-8`. This is process-wide and happens once.
  - The window keeps two input contexts:
    - one with Xlib's own method (`@im=none`), which composes accented letters with dead keys and needs no server;
    - one with the server `XMODIFIERS` names (IBus and fcitx5 both serve XIM), while it runs. If it starts after the window, or restarts, the window connects when it registers in the root's `XIM_SERVERS`, which each window watches on its own display. Xlib's instantiate callbacks are not used: they are one list for the whole process, called from whichever display noticed, and Xlib watches only the first registrant's display.
  - Keys go through the server's context while the app allows input methods, and through Xlib's own otherwise (a password field) or while no server runs. Dead keys therefore work in a password field as on Windows, and no server ever sees its keys.
  - The preferred style is on-the-spot (`XIMPreeditCallbacks`), so the app draws the preedit inline: draw and caret callbacks become `Ime(Preedit { text, cursor })`. With other styles the method draws the preedit itself. Over-the-spot methods put it at the area the app reports. Preedit text in the locale's multibyte encoding is converted by the C library, so a non-UTF-8 locale works too.
  - A server takes every key first, and it arrives as `Key::ImeProcess`. A key the server does not use comes back as a key event with the same time and is reported as the key. Any other press of a key the server took comes back as a repeat, even after the key's release, so holding the Enter that confirmed a conversion never sends.
  - A key event a server hands back carries the time of the one it took. Each key keeps the times of the last presses (8), repeats (64) and releases (8) the server took, so a key event that comes back is told apart from one the user pressed past the server, as a server with dynamic event flow lets keys through. Quick taps that are all on their way back stay separate presses. The decision is a pure function of the key's state (`Keyboard::route`), unit-tested on each order of events below.
  - Each press is reported once and each release matches its press. Once the server hands a key back, its repeats come back as the key's. If the release reaches the server before the press comes back, the app gets an `ImeProcess` press and release, then the key's own. A repeat that comes back after the release, of a press the server used, is dropped. A release that comes back was reported when the server took it, as servers hand back the releases of presses they used. A key that comes up past the server, as with a server that takes only presses, has its press released at once when that comes back. A key the server took stays its own until released, even if the app disallows input methods meanwhile: repeats of a press it used, handed back or not, are `ImeProcess` repeats, as on Windows.
  - Without detectable auto-repeat, a release paired with a press at the same time is dropped before any input method sees it.
  - Keys Xlib's own method takes keep their names, and the letter a dead key composes arrives as `Char`, as on Windows.
  - A key is named by its keysym in the layout (XKB group) its event is in. A key whose layout has no Latin letter or digit there is named by the first Latin letter of another layout, so Ctrl+C on a Russian or Greek layout is still Ctrl+C, as Windows names keys by their virtual key. A keymap change while the window runs is followed.
  - Text a server sends (keycode-0 key events) arrives as `Commit`. A composition's `End` waits until the X events read with it are translated, for one more batch at most, so its `Commit` comes first. Typed text that follows a composition with no commit comes after its `End`.
  - Disallowing input methods mid-composition resets the context and keeps its text as a `Commit`, then `End`.
  - A server that dies ends the composition, and Xlib's own method takes over until it comes back.
- **Pointer.**
  - Buttons 1, 2, 3, 8 and 9 are left, middle, right, back and forward.
  - Buttons 4–7 are wheel notches, with the pointer's position: up is `dy = 1`, as on Windows.
  - Motion is compressed to the latest position. Entering the window reports the position, since no motion may follow.
  - A drag's implicit grab plays the role of capture on Windows. `PointerLeft` waits for the release.
  - Hiding the window or another client's grab mid-drag sends `PointerCaptureLost`.
- **Window manager.** The window has:
  - `WM_DELETE_WINDOW`, which arrives as `CloseRequested`;
  - `_NET_WM_PING` answers;
  - `_NET_WM_NAME` in UTF-8, and `WM_NAME` (Latin-1 where the title fits);
  - `WM_CLASS` `duydas`/`Duydas`, plus `_NET_WM_PID` and `WM_CLIENT_MACHINE`;
  - `_GTK_THEME_VARIANT=dark` for a dark title bar;
  - a minimum size hint in physical pixels;
  - font cursors.
- **Clipboard (ICCCM).**
  - Taking the selection uses a server timestamp, from a zero-length property append. The window offers `TARGETS`, `TIMESTAMP`, `MULTIPLE`, `UTF8_STRING`, `TEXT`, and `STRING` when the text fits Latin-1.
  - Text over the server's request size goes incrementally (`INCR`) in both directions.
  - Reading waits up to a second for each reply and 10 s in all. Meanwhile it takes only clipboard events out of Xlib's queue (`XCheckIfEvent`) and answers other clients' requests. Every other event stays queued, in order, for the loop. So nothing the handler's call runs into can call an input method server, and the keys a server hands back, which Xlib puts at the head of the queue, keep their place. It reads at most 64 MiB.
  - Each conversion has a requestor window of its own, destroyed after it, so an owner still writing after a paste gave up cannot write into the next. An `INCR` announcement that is not one 32-bit size is refused before it is acknowledged.
  - Sending incrementally stops after 5 s without progress, even when no other event arrives.
  - Losing the selection is checked with the server, since a `SelectionClear` can be older than taking it back.
  - Timestamps compare across the 32-bit wrap.
  - On close, the window hands the copied text to a running clipboard manager (`SAVE_TARGETS`, at most 2 s), so it outlives the window as it does on Windows.

## Measurements

Measured under Xvfb (1280×1024, 24-bit) in Docker on WSL 2, i5-11400H; release build of `examples/window.rs`: an empty window showing a full-window gradient, 1024×720 (scale 1). Xvfb renders in memory, so these say what the backend costs, not what a desktop's compositor adds.

| | Value |
|---|---|
| `main` → first successful present, p50 / p95 of 21 runs (in-process clock) | 12.3 ms / 13.1 ms |
| Present cost, 1024×720 full frame vs one 48×48 damage rectangle | about 0.4 ms vs 2 µs |
| Proportional set size (PSS) / resident | 5.6 MB / 7.1 MB |
| CPU used over a 2 s idle sample | 0 ticks (10 ms resolution) |
| Events while idle | none after the pointer's entry and the exposure that follow showing the window |
| Example binary | 0.5 MB |

Measuring this found a redundant first frame: a window shown from inside its first `RedrawRequested`, as the toolkit does, asked for one more full frame before mapping. The pending map now counts as the request, and a test checks that only the exposure follows.

## Consequences

- **Verified by tests.** Unit tests cover key names, scan codes, modifiers, keysym text, the routing of keys through a server in every order of events the reviews found (quick taps, repeats after the release, presses and releases handed back late, input methods disallowed mid-key), preedit drawing and caret moves (pinned to Xlib's enum values), the input style preferred, pixel conversion, timestamp wrap, DPI parsing and rectangle merging. Tests with real windows under Xvfb cover:
  - startup order;
  - events sent as the server sends them (keys, text, shortcuts that type nothing, buttons, the wheel in all four directions, motion compression, enter, leave, a drag that ends outside, close);
  - XTEST input with the server's own key state: real auto-repeat, modifiers after the key, a drag that hiding the window ends;
  - the first frame read back from the server before and after a damaged present, and a window shown with its first frame asking for no other;
  - thousands of queued X events not holding an animation's frames back;
  - an `Xft.dpi` change keeping the logical size;
  - wakes (a burst gives one `Wake`), an animation that must not starve them, a handler panic and a nested `run`;
  - a dead key composing an accented letter through Xlib's own method with input methods disallowed, with and without IBus running;
  - IBus over XIM taking a key and handing it back, so it still types, with its auto-repeats each reported once;
  - IBus started after the window, found once it registers, its context then receiving the events it filters, and kept when the list of servers changes again;
  - shortcut names from another layout, after a keymap change while the window runs;
  - a clipboard round trip with Turkish, Japanese and emoji text, incremental both ways, between two connections;
  - `STRING` offered and answered in Latin-1 only for text it can hold;
  - `MULTIPLE` answered with failed conversions marked and malformed lists refused, three incremental transfers at once (two to one window, two into one property name), and an abandoned one expiring;
  - the hand-over to a clipboard manager;
  - frames converted for a visual with other channel masks, the minimum size hint, and errors kept per connection until taken.
- **CI** installs Xvfb and libXtst on the Linux test job and runs nextest under `xvfb-run`.
  - `-noreset` keeps the server up between test processes. Xvfb otherwise resets each time its last client leaves, refusing connections meanwhile.
  - `DUYDAS_REQUIRE_X11` makes a missing server fail the tests instead of skipping them.
  - The X11 tests run one at a time (a nextest test group), since they share the server's focus, pointer and clipboard.
  - A second step runs them again with IBus as the XIM server, in a D-Bus session. It starts IBus from inside a test with a window already open, then waits until IBus registers with the X server and runs the rest.
- **Not verified automatically:**
  - Japanese composition (Mozc) with IBus and fcitx5, and fcitx5 at all;
  - a compositing window manager showing the first frame;
  - desktops changing `Xft.dpi`;
  - clipboard managers other than the test's;
  - XWayland.

  These join the manual matrix in `docs/i18n-guide.md`.
- **Mutation testing** (cargo-mutants in Docker, once without a server and once with IBus). Every mutant that both runs missed was checked by hand, and tests were added until each one left fell in one of these groups:
  - equivalent: `|` and `^` on disjoint flag bits, the terminator slot of a wide-character buffer, the keysym fallback that runs only without XIM, a loop condition whose case the next check catches;
  - defensive: a libX11 symbol missing, `errno`, a method that answers no input styles;
  - work with no visible effect in a test: freeing the colormap and the window on close, a flush that the next read does anyway, the event mask of a ping answer that no window manager receives under Xvfb, input-context focus;
  - needing a composing engine, which CI does not install: preedit and caret reports, the spot, resetting a composition, commits longer than the first buffer, the wait for a commit after a composition's end.

  The late-server mutants are caught by the CI step that starts IBus after the window; each was applied by hand to check. A mutant that times out counts as caught, so the scheduler's were run again on an idle machine: three that had timed out under the parallel run's load survived, and a test now pins them.
- **Limitations:**
  - One scale for all outputs, as `Xft.dpi` is global.
  - XIM over the X connection only: a method that opens a connection of its own is not polled.
  - A server that commits a reset composition later, not from the reset itself, delivers that text after the composition's `End`.
  - A server that switches between taking and passing a key's events mid-key (dynamic event flow) can merge two quick taps, or report a repeat on its way back as a fresh press's.
  - A key held while input methods become allowed has its repeats taken by the server; the toolkit keeps them from the widget until the key is released.
  - A server that dies while the window is closing can hold the close up: Xlib waits for its answer to destroying the input context with no timeout. The window first lets Xlib see every destroy notification already queued.
  - A clipboard reply the X server cannot store (`BadAlloc`) is still announced to the requestor, which then finds no property. Checking each write would cost a round trip per request.
  - With a server, every key reaches the app twice, as `ImeProcess` and then as itself. That is how XIM servers work, and the toolkit treats the first as the input method's.
  - A resize for a scale change is reported before the window manager confirms it. A manager that clamps the size corrects it with the next `Resized`.
  - No MIT-SHM (measured cheap enough without), smooth scrolling or touch (XInput2), primary selection, drag and drop, or window icon.
- **Next:** the Wayland backend, then Cocoa, then system fonts on Linux for the toolkit. The desktop app stays on Iced until all of them are in.
