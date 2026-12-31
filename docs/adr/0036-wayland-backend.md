# 0036. Wayland window backend

- Status: Accepted
- Date: 2026-12-05

## Context

ADR 0035 added an X11 backend, which also runs on GNOME and KDE Wayland sessions through XWayland. XWayland costs what matters most to Duydaş's users:

- fractional scales are blurry, because the compositor upscales XWayland windows;
- input methods go through XIM, which GNOME's and KDE's Wayland sessions support poorly (IBus over XIM loses the candidate window's position, fcitx5 needs extra setup);
- on a mixed-DPI setup the X11 scale is one value for every output.

A native Wayland backend fixes all three. It must offer what ADR 0023 lists and behave like the Win32 and X11 backends, since the toolkit is tested against them.

## Decision

- **Selection.**
  - On Linux, `run` uses Wayland when `WAYLAND_DISPLAY` is set, the connection succeeds, the compositor offers `wl_compositor` (version 4+), `wl_shm` and `xdg_wm_base`, and libxkbcommon loads. Otherwise it uses X11.
  - The compositor has 5 s in all to answer at startup, after which X11 is tried. `WAYLAND_SOCKET`, an inherited connection some compositors hand to programs they start, is not used.
  - `DUYDAS_WINDOW_BACKEND=x11` or `wayland` forces one, for broken sessions and for tests.
- **The wire protocol, in-house.**
  - The backend speaks the Wayland wire format over the Unix socket itself. File descriptors pass with `sendmsg` and `recvmsg` (`SCM_RIGHTS`). It does not load libwayland-client, which would still need a table of every protocol's messages and bring C callbacks and their `unsafe` code.
  - The tables of messages, opcodes and enum values are generated from the protocols' XML, at pinned revisions, by `cargo xtask wayland-gen`, and committed. `--check` compares the committed file with a fresh one. CI does not run it, as it downloads the XML.
  - Each global is bound at the lower of the compositor's version and the highest the backend implements. Events of a version the backend did not bind are never sent.
  - Messages are limited to 4096 bytes, as in libwayland. A malformed event, an unknown object or opcode, or `wl_display.error` ends the connection: `run` returns, and calls that need the server return `Error::Os`.
  - What the compositor sent before it closed the socket is still decoded, so the protocol error that explains the close is the one reported.
  - Object ids are reused only after the server's `wl_display.delete_id`.
- **libxkbcommon, loaded at run time.**
  - The compositor sends the keymap as XKB text. Interpreting it (key types, groups, levels, Compose sequences) the way every other Wayland app does takes libxkbcommon, the library every compositor itself uses. `libxkbcommon.so.0` is opened with `dlopen`, as ADR 0035 opens libX11, and its declarations are written by hand from `xkbcommon.h` and `xkbcommon-compose.h`.
  - Without it, `run` falls back to X11.
- **Event loop.**
  - The loop blocks in `poll` on the socket and the wake pipe, with a timeout for key repeat.
  - Wayland events are read in full into a queue and translated one at a time. Each one's events reach the handler before the next is translated, as on X11.
  - After 64 Wayland events, the wake pipe and a requested frame go first.
  - Requests are buffered and flushed before `poll`, and when the buffer fills.
- **Wakes** are the X11 backend's: a non-blocking pipe, a flag merging a burst into one `Wake`, and the write end closed under the proxy's lock at teardown.
- **Redraws.**
  - `request_redraw` asks for a frame callback (`wl_surface.frame`) with the next commit. `RedrawRequested` is delivered when the compositor says the last frame was shown, and at once when no frame is in flight. A window the compositor does not show (minimized, on another workspace) gets no callbacks; its requests are delivered 250 ms after the last frame instead. An animation then costs little CPU, and an app that paces its work by its frames, as the toolkit does with messages, goes on.
  - A hidden window's frames are not throttled, and expose all of it, as on X11.
  - `exposed` is the whole window when there are new buffers to fill: the first frame, a resize, a scale change. The compositor keeps the window's pixels otherwise, so a frame asked for by `request_redraw` exposes nothing.
- **Presentation.**
  - Frames go into `wl_shm` buffers in `XRGB8888`, which is the frame's own layout. Each buffer is a `memfd` sealed against shrinking.
  - A buffer keeps the damage it missed while another was on screen, so a present copies the frame's damage plus that. A new buffer is made when the compositor holds the others, up to four. When it holds all four, the damage comes back as exposed once one is free.
  - The part of the window a smaller frame does not reach keeps its pixels, copied from the buffer on screen.
  - `wl_surface.damage_buffer` gets each rectangle.
- **The first frame.**
  - The window has its `xdg_toplevel` from the start and waits for the first `configure` before the handler runs. A Wayland window appears with its first buffer, so it is never on screen unpainted: hidden windows present nothing, and the first frame after `set_visible(true)` shows it.
  - Hiding destroys the `xdg_toplevel` and `xdg_surface` and makes new ones, which the compositor configures while the window is hidden.
- **Size and scale.**
  - `xdg_toplevel.configure` gives the size in logical pixels. A size of 0 lets the window keep its own.
  - With `wp_fractional_scale_v1` and `wp_viewporter`, the scale is the compositor's preferred scale (in units of 1/120), the buffer is the logical size times the scale, rounded half away from zero, and the viewport's destination is the logical size.
  - Without them, the scale is an integer: `wl_surface.preferred_buffer_scale` (compositor version 6), or the largest scale of the outputs the surface is on, set with `wl_surface.set_buffer_scale`.
  - A `configure` is acknowledged at once and takes effect with the next commit: the frame of the new size, or an empty commit when the size on screen is already the configured one. The old frame is never committed against a new size, which compositors treat as an error in full screen.
  - A window the compositor un-maximizes without a size returns to the one it had.
  - A new scale sends `ScaleFactorChanged` with the new size already in place, then `Resized`. The window keeps its logical size. At startup, `ScaleFactorChanged` comes before `Resized`.
  - The minimum size goes to `xdg_toplevel.set_min_size` in logical pixels.
- **Decorations.**
  - With `zxdg_decoration_manager_v1`, the window asks for server-side decorations.
  - When the compositor draws none (GNOME, Weston), the backend draws its own: a title bar subsurface above the window with minimize, maximize and close buttons, and invisible resize borders around it. Dragging the bar moves the window (`xdg_toplevel.move`), a double click maximizes it, a right click opens the compositor's window menu, and the borders resize it. The bar is dark or light, as the app asks (since ADR 0040), and dimmer without focus. The window geometry covers the bar and the window, not the borders.
  - The bar shows no title: `duydas-sys` has no text rendering. A toolkit-drawn title bar can replace it later.
- **Keyboard.**
  - The keymap comes from `wl_keyboard.keymap` (mapped privately, as version 7 requires). Modifiers and the active layout come from `wl_keyboard.modifiers`.
  - Scan codes are the X11 backend's: Windows set-1 codes from evdev codes. Key names follow ADR 0035: the keysym of the active layout at level 0, a Latin letter from another layout for keys whose layout has none, the name a held key was pressed with kept until its release.
  - Modifiers are reported as they are after the key, as on Windows and X11: the compositor's state, with the key's own modifier set or cleared. Keys held when focus arrives count as held, but their releases are not reported.
  - Repeats are the client's job on Wayland. A held key that the keymap marks as repeating repeats at `wl_keyboard.repeat_info`'s rate and delay, from a timer in the loop. A new press, a release, focus loss or the keymap changing stops it. When one is due, what the compositor sent is read first, once, or a release during a slow frame would come after it.
  - Text comes from `xkb_state_key_get_utf8`, after Compose (`xkb_compose_table_new_from_locale`, with the locale from `LC_ALL`, `LC_CTYPE` or `LANG`), so dead keys work with and without an input method, and in password fields. Control or Alt with a key types nothing; AltGr does.
  - The key event's serial is kept for the clipboard, `xdg_toplevel.move` and the like.
- **Input methods (`zwp_text_input_v3`).**
  - While the app allows input methods and the window has keyboard focus, the text input is enabled, with the cursor area in logical coordinates. GNOME, KDE and wlroots compositors pass this to IBus or fcitx5. Keys the input method uses never reach the window, so there is no `ImeProcess` key on Wayland: the Enter that confirms a conversion does not arrive at all.
  - `preedit_string`, `commit_string` and `delete_surrounding_text` take effect at `done`, in the protocol's order. A preedit appearing starts a composition (`Start`, then `Preedit` with the cursor's byte offset), a commit is `Commit`, and the preedit going away is `End`, after the commit.
  - `delete_surrounding_text` is ignored: the app reports no surrounding text, so the input method has none to delete.
  - Disallowing input methods mid-composition keeps the preedit as a `Commit`, then `End`, as on X11, and the text input is disabled. Batches sent before the compositor saw it enabled again are ignored.
  - Compositors without text-input-v3 (Weston has only v1) get no input methods; Compose still works.
- **Pointer.**
  - Positions are surface-local logical coordinates in 24.8 fixed point, converted to physical pixels with the scale.
  - `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE` and `BTN_EXTRA` are left, right, middle, back and forward.
  - Scrolling is grouped by `wl_pointer.frame`. Wheel notches come from `axis_value120` (version 8) or `axis_discrete` (5–7), so 120 is one notch. Continuous scrolling (touchpads) counts 10 logical pixels as a notch, as libinput reports a wheel click. Up is `dy = 1`.
  - The compositor keeps the pointer on the window while a button is held. A `leave` with a button held, a compositor grab for instance, sends `PointerCaptureLost`.
- **Cursors.**
  - With `wp_cursor_shape_v1`, the compositor draws the cursor by name.
  - Otherwise the backend loads the cursor theme itself: Xcursor files from `XCURSOR_THEME` (else `default`, else `Adwaita`) and its `Inherits`, along `XCURSOR_PATH`, at `XCURSOR_SIZE` (default 24) times the scale. A built-in arrow is the last resort, so the cursor never disappears.
- **Clipboard (`wl_data_device`).**
  - Setting it needs the serial of a recent input event. Before the window has had any, `set_clipboard_text` fails.
  - The window offers `text/plain;charset=utf-8`, `UTF8_STRING`, `text/plain` and `TEXT`, all as UTF-8. A thread writes each request, until the reader has taken nothing for 10 s. Text the window replaces is still served until the compositor cancels it.
  - Reading takes the first of those types on offer. While the pipe is read (10 s in all, 64 MiB), the connection is read too, so the compositor never blocks on the window. Pings, clipboard requests, and the events of objects whose ids could be reused are handled at once. The rest wait, in order, for the loop. While the window itself owns the selection, its own text is returned without a pipe.
  - On close, the text goes away with the window, as Wayland has no standard clipboard manager hand-over.
- **Window.**
  - `xdg_toplevel.close` arrives as `CloseRequested`. `xdg_wm_base.ping` is answered.
  - The app id is `duydas`, as X11's `WM_CLASS`.
  - Keyboard focus is `Focused`.

## Measurements

Measured under headless sway 1.10 (pixman renderer, 1280×1024) in Docker on WSL 2, i5-11400H; release build of `examples/window.rs`: an empty window showing a full-window gradient, 1024×720 (scale 1).

| | Value |
|---|---|
| `main` → first successful present, p50 / p95 of 21 runs (in-process clock) | 6.7 ms / 7.3 ms |
| Proportional set size (PSS) / resident | 7.1 MB / 8.5 MB |
| CPU used over a 2 s idle sample | 0 ticks (10 ms resolution) |
| Events while idle | none |
| Example binary | 0.7 MB |

The example's present benchmark says nothing here: presents in a tight loop soon find every buffer held by the compositor, and those copy nothing.

## Consequences

- **Verified by tests.** Unit tests cover the wire format (encoding, decoding, descriptors that arrive late or in large numbers, malformed events, the error behind a closed connection, id reuse), buffer damage and frames smaller than the window, scale rounding, preedit cursors, Xcursor files, and the title bar's layout. Tests with real windows drive them from a second client:
  - startup order, also on a scaled output;
  - the first frame, and a fractional scale, read back from the screen pixel by pixel;
  - key names and typed text through a virtual keyboard;
  - a composition and its commit through a test input method;
  - the clipboard both ways, with another client;
  - pointer motion, buttons and the wheel;
  - the window's own title bar: its buttons, and resizing from its margin;
  - showing, hiding and showing again, a hidden window staying hidden, and a lost connection being an error.
- **CI** runs all of them under headless sway on the Linux test job. The ones that need no wlroots protocol run under headless Weston too, which has no decoration manager and no text-input-v3. `DUYDAS_REQUIRE_WAYLAND` makes a missing compositor fail the tests instead of skipping them. They run one at a time (a nextest test group), since they share the compositor's focus and clipboard.
- The resize step runs on sway 1.10 and later only: on 1.9 (Ubuntu 24.04), the pointer never reached the margin.
- **Not verified automatically:** GNOME and KDE, IBus and fcitx5, real touchpads, and several outputs of different scales. These join the manual matrix in `docs/i18n-guide.md`.
- **Limitations:**
  - The window's own title bar shows no title: `duydas-sys` draws no text. Without `wp_viewporter` it has no resize margin.
  - The bar is drawn on its own, so it can be a frame ahead of the window's contents during a resize.
  - The first seat only. No tablet (touch came with ADR 0128), drag and drop, primary selection or window icon.
  - Copied text goes away with the window. A compositor that refuses a copy (an input serial it finds too old) does not say so.
  - A compositor whose socket has a full backlog blocks the connection attempt: the startup deadline begins after it.
  - Moving focus between two text fields mid-composition does not restart the input method: the toolkit sends the rest to the field where it began, as on the other platforms.
- **Next:** the Cocoa backend, then system fonts on Linux for the toolkit. The desktop app stays on Iced until both are in.
