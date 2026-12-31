# 0031. UI core: widgets, layout, events and the update loop

- Status: Accepted
- Date: 2026-12-03

## Context

ADR 0021 step 5 replaces Iced with an in-house toolkit. Steps 2 to 4 provide its parts:

- a window with input, IME, clipboard and damage-only presentation (`duydas-sys`, ADR 0023);
- a CPU renderer that diffs scenes and blits scrolls (`duydas-render`, ADR 0024);
- text from segmentation to cached glyph masks (`duydas-text`, ADRs 0025 to 0030).

What is missing is the toolkit itself:

- a tree of widgets built from app state;
- layout;
- event routing and focus;
- state that outlives a frame;
- the loop that ties them to the window.

The app has to keep its Elm-style `update`/`view` structure, so the switch from Iced is one change (ADR 0021). The budgets (performance.md) constrain the design:

- an idle window does no work: no timers and no redraws;
- a key press reaches the screen within two frames;
- scrolling 10,000 messages keeps p99 frame time under 16.7 ms.

Step 5 lands in several pull requests. This ADR covers the first: the core and the basic widgets.

## Decision

- **A new crate, `duydas-toolkit`.** It depends only on `duydas-sys`, `duydas-render` and `duydas-text`, and has no `unsafe`. `duydas-ui` keeps the design tokens and the app's own widgets, and moves onto the toolkit when the app switches.

- **Elm-style app.** An `App` has `update(&mut self, message, cx)` and `view(&self) -> Element<'_, Message>`.
  - `Element` is a boxed widget that may borrow from the app, so a view copies no strings.
  - `AppCx` lets an update set the title, set the text language, exit, or hand out a `Sender`.

- **The tree is rebuilt, not kept.**
  - Each event that can change something, and each frame, builds the tree from `view`, lays it out, and drops it.
  - Messages are collected while the tree is alive and applied after it is dropped, so the tree's borrow of the app never meets `update`'s `&mut`.
  - A rebuild is cheap because the expensive parts are cached outside the tree:
    - shaped text, keyed by the text, weight, size, line height and language;
    - its line layouts, keyed by the shaped text, the wrap width and the alignment;
    - rasterized glyphs, in the glyph cache (ADR 0030), kept as the same `Arc<Mask>` from frame to frame;
    - the drawing itself, which the renderer diffs against the previous frame (ADR 0024), so an unchanged widget costs no pixels.

    Both text caches check the full key on a hit, not just its hash. The layout cache's key includes the scale, since the same physical text has other logical metrics at another scale. Once a cache passes 2,048 entries or 128 KiB of text (ADR 0130), what the last two layout passes did not use is dropped.

- **Widget state lives in a store, keyed by id.**
  - Hover, presses, focus and scroll offsets must survive rebuilds. State belongs to the widget type that made it: a widget of another type in the slot, even for one layout, discards it.
  - A widget's id derives from its parent's id and either its index among its siblings or a key the view gives it (`.key(...)`). A key is for a widget whose position changes, such as a list after a banner appears above it. Keys are scoped to their parent, and a duplicate key falls back to the index.
  - States that a frame's layout does not visit are dropped, so a widget that leaves the view leaves nothing behind.
  - Focus, pointer capture and the input method's owner are cleared when their widget leaves the view, or when the widget in its slot stops taking them (a disabled button loses focus). A capture also ends when a widget of another type takes its slot, so a button that replaces a dragged scrollbar inherits nothing, while a drag survives its own widget changing whether it takes focus. Types are told apart by name, as widgets may borrow and so have no `TypeId`; two local types of the same name in one function count as one. Targets are looked up after the layout each event triggers, so a widget that layout retires gets nothing more.

- **Layout in logical pixels.**
  - Each widget gets limits (a minimum and maximum size) and returns a node with its size. Containers place their children.
  - Lengths are `Fixed`, `Shrink` (the content's size), `Fill` or `FillPortion`.
  - Rows and columns lay out their non-filling children first, in order, each with the room the ones before it left. So a paragraph next to a button wraps at the width it really gets. Filling children then share the rest by portion.
  - Across the main axis, filling children stretch to the row's height or the column's width. Filling means taking the room offered, as in Iced: a vertical rule makes even a shrinking row as tall as the room it gets.
  - A `Fill` child under an unbounded limit, such as inside a scrollable, shrinks.
  - Text is laid out again at its final width, so alignment and right-to-left lines land inside its box.

- **Drawing in physical pixels.**
  - The draw pass snaps logical rectangles to whole physical pixels. Shared edges stay shared and 1 px lines stay sharp at any scale.
  - Text is shaped at its physical size, so glyphs are rasterized for the display.
  - A scrollable keeps its offset in logical pixels, so wheel and touchpad fractions add up. Once the layout has placed it, the offset becomes whole physical pixels from the snapped edges where it sits, and drawing, hit testing and the renderer's scroll blit all use that one value. The end of the content is the distance between the snapped bottom edges of content and viewport, and no offset goes past it: the last row is reached and never followed by a blank one. The draw and event helpers for scroll layers read that value from the node, so a custom scrolling widget cannot disagree with the hit list. Revealing a focused widget allows a physical pixel for each layer between that is scrolled by a fraction of one, where the viewport has room for it, so the widget is in view as drawn.

- **Events.**
  - **Hit list.** Every layout records the widgets that take part in input: their visible rectangle in physical pixels (scrolled and clipped), and what they care about (hover, focus, IME, cursor). A pointer move without a capture only looks the pointer up in this list to update hover and the cursor. It builds nothing, and it requests a frame only when hover changes.
  - **Pointer.** A press or release goes to the widgets under the pointer, topmost first, until one captures it. A widget that is pressed captures the pointer until that button's release, so a drag that leaves it still reaches it; other buttons do nothing meanwhile. Losing window focus or the system's capture sends it `PointerCancelled`, so no click fires. What sticks out of a widget's rectangle, the root's included, is neither hovered nor clicked, in the hit list and in routing alike.
  - **Keyboard.** Keys and characters go to the focused widget. Keys the input method consumed (`ImeProcess`) go nowhere, so they never trigger a shortcut, Enter or Tab.
  - **Focus.** Tab and Shift+Tab move focus through focusable widgets in tree order, wrapping, and scroll the new one into view. A click focuses the focusable widget it hits, or clears focus. The focus ring is drawn only for keyboard focus, and only while the window is focused.
  - **Input method.** Its events go to the widget that had focus when the composition started, until it ends, even if focus moves. Disabling the IME on a focus change confirms the composition after the change. If that widget leaves the view, the rest of the composition goes nowhere rather than into another widget. Outside a composition, text goes to the focused widget only if it still takes text.
  - **Wheel.** The wheel goes to the innermost scrollable under the pointer. What it cannot use (it reached an end) passes outward to the next scrollable.

- **The loop.** `run(settings, app)` drives a `duydas-sys` window.
  - An event that changes state, or publishes messages, requests a redraw. The messages run `update` first.
  - A redraw builds, lays out and draws the tree into a scene, renders it, and presents the renderer's damage plus whatever the system exposed (ADR 0023). A frame the screen missed is redrawn in full next time.
  - Nothing else wakes the loop. Other threads post messages through a `Sender`, which queues them and wakes the loop. It handles at most 256 a wake. From a wake until the frame for its batch is up, senders post no further wake, including the updates themselves; then the loop wakes itself if more wait. Windows handles posted messages before input and painting, so this pacing is what keeps a stream of messages from starving both. When a wake cannot be posted, because the window's message queue is full, the loop takes the next batch itself at the next event or frame, one batch a frame as with wakes, and never once the window is closing. A send whose post fails while the loop is already idle waits for the next event; since wakes are coalesced to one in the queue at a time, only a queue another party filled can refuse one.
  - The window opens hidden and is shown after its first frame, so it never flashes an empty background.
  - `UserInterface` runs the same logic without a window: it takes window events and draws into a scene. Tests and benchmarks drive it directly.

- **Fonts.** `Fonts` holds a list per weight (regular, semibold) for shaping and fallback. Until the app bundles its fonts (Phase 1), `Fonts::system()` loads Segoe UI, Segoe UI Semibold, Yu Gothic and Segoe UI Symbol from the Windows font folder, reading the fallbacks once for both weights. ADR 0039 adds Linux and macOS.

- **Widgets in this step:**
  - `text`;
  - `container`: padding, background, border, rounded corners, alignment, maximum size, clipping;
  - `row` and `column`;
  - `space` and `rule`;
  - `button`: hover, press, keyboard activation, focus ring, disabled state;
  - `scrollable`: wheel, dragging and paging on the bar, keys when focusable, a scroll layer the renderer blits.

  A `Theme` gives colors, dark and light. The text colors meet WCAG AA contrast on both backgrounds, which a test checks.

- **Not in this step:**
  - text editing (ADR 0032);
  - pick lists and other overlays (ADR 0033);
  - the virtual list port (ADR 0034);
  - timers and animations;
  - system theme changes;
  - accessibility (step 6).

## Measurements

`cargo run --release -p duydas-toolkit --example ui_bench` times a chat-like screen headless: 200 distinct messages in a scrollable beside 8 buttons, over the system fonts. A frame builds the view, lays it out, records the scene and renders it on the CPU; presenting is not timed. Ranges are over six runs on the machine in performance.md.

| Measure | 1× (1100×720) | 2× (2200×1440) |
|---|---|---|
| First frame, cold caches (shapes 204 paragraphs) | 28–31 ms | 31–36 ms |
| Unchanged frame, p50 | 0.72–0.84 ms | 0.72–0.77 ms |
| Pointer move, no frame | under 1 µs | under 1 µs |
| Wheel event and frame, p50 | 0.94–1.0 ms | 1.5 ms |
| Resize drag, every message wraps again, p50 | 8.7–10 ms | 10.4–11 ms |

An unchanged frame still builds and lays out the whole tree, all 200 messages, with every paragraph from the cache. Its cost grows with the history, as does a resize, which wraps every message again. When its width changes, a scrollable whose content was at most twice its height lays the content out without the bar first, to see whether the bar is still needed. While the window is being resized, a longer one keeps the bar if it is at most a twentieth of the width, which spares a long list a second layout on every frame, and asks for one more frame to check once the resize ends. Only a change in the window's size or scale counts, so a widget laid out at two widths in a still window never keeps frames coming. The virtual list port (ADR 0018) lays out only what is on screen, which bounds both.

## Consequences

- **Next in step 5:**
  - text editing, which ADR 0032 adds;
  - overlays and the pick list, which ADR 0033 adds;
  - the virtual list port, which ADR 0034 adds;
  - system theme detection;
  - the switch that removes Iced.
- Rebuilding the tree on every event that can change something trades some work for simplicity: no diffing and no invalidation bugs. Pointer moves, the most frequent event, skip it.
- An app gets no timers yet. A widget that moves can ask for its next frame (ADR 0123); caret blinking and timers of an app would come after text editing (ADR 0032).
