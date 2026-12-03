# 0033. Pop-ups and the pick list

- Status: Accepted
- Date: 2026-12-03

## Context

ADR 0031 left overlays out of the toolkit's core. The app needs one now: its settings use Iced's `pick_list` to choose the interface language. More are coming:

- the editor's context menu (ADR 0032);
- mention and emoji pickers;
- tooltips.

All of them show content above the rest of the window, next to the widget that opened it, outside the clips and scroll layers around that widget.

The toolkit rebuilds its tree for every event (ADR 0031), so a pop-up cannot be a window or a layer kept between events. It has to come from the view like everything else, be laid out in the same pass, be drawn after it, and get input before it.

## Decision

- **One pop-up at a time, opened by a widget.**
  - A widget opens its pop-up with `EventCx::open_popup` and closes it with `close_popup`. Opening one closes any other: menus on every desktop behave this way, and nested menus are not needed yet.
  - The toolkit keeps the open pop-up's widget by id and type, as it keeps the pointer capture and the input method's owner (ADR 0031).
  - The pop-up's content comes from the widget's `Widget::overlay`, an `Element` that may borrow from the widget, as the view borrows from the app.
  - The toolkit asks only the widget that opened it. Containers pass the request to the one child that holds that widget, found by its preorder index, so asking costs one branch of the tree.

- **Placement.**
  - The pop-up is anchored to the widget as it shows: its rectangle after scrolling and clipping, in physical pixels.
  - It is at least as wide as the widget and stays inside the window across.
  - It opens below the widget. It opens above when it does not fit below and there is more room above, judged on the pixels it would be drawn on. Its height is limited to the larger of the two rooms.
  - It is laid out in the same pass as the view, numbered after it, with an id under its widget's. Its state lasts while it is open and is dropped when it closes, so a menu opens again at the selected option.

- **It closes when:**
  - its widget leaves the view, or a widget of another type takes its slot;
  - its widget no longer shows, scrolled or clipped out of sight;
  - its widget loses focus;
  - Tab is pressed and the pop-up does not take it, even when focus comes round to its widget again. A pop-up may take Tab, as a list of suggestions does to accept one;
  - the window loses focus;
  - its widget gives no pop-up;
  - it has no room to show: none at all, or, for a menu, not a pixel for its rows.

  A pop-up with no room would take keys while unseen. Its state goes with it, so the next pop-up there does not inherit it.

- **Input while it is open.**
  - **A press outside it only closes it.** The click goes no further, so dismissing a menu never presses the button under it.
  - **The wheel outside it closes it and scrolls nothing.** What is under the pop-up would move away from it.
  - **Nothing under it is hovered.**
  - **Pointer moves over it reach it**, so a menu can highlight the option a click would pick.
  - **A release outside it goes to its root**, unless a widget holds the pointer, which gets it as always. This lets a menu forget a press that began elsewhere. When the system takes the pointer and no widget holds it, the root gets `PointerCancelled`.
  - **Each pointer move, release and wheel turn that no capture takes builds and lays out the view once.** It checks the pop-up's place on that fresh layout and is sent on the same layout, because a resize or an update since the last frame may have moved the pop-up. With no pop-up open, pointer moves still build nothing (ADR 0031).
  - **Keys reach it first, as `Event::PopupKey`.** Only a key it ignores reaches the focused widget, as `Event::Key`. A separate event keeps pop-up content from mistaking a key for focus: a button in a pop-up does not take Enter as a press.
  - **Focus stays with the widget that opened it.** Nothing in a pop-up takes focus or input-method text, and a click in it moves no focus.

- **Drawing.** The pop-up is drawn after the view, at the top level, outside every clip and scroll layer. The renderer already redraws what is drawn above a scroll layer when the layer moves (ADR 0024).

- **The pick list.**
  - `pick_list(options, selected, on_select)` takes the options as a slice, shows each with its `Display` text, and publishes the message `on_select` makes from the option picked, as Iced's did.
  - It is as wide as its widest option, or its placeholder if that is wider, so picking one moves nothing beside it. With a width the layout already settles, it measures no option.
  - **Opening.** A click, or Enter, Space, or an arrow key with or without Alt, opens the menu. A held key does not open it again.
  - **The menu** opens with the selected option highlighted, scrolled to its middle where the ends allow. It shows eight options, then scrolls with the wheel, the keyboard and a thumb that can be dragged.
  - **Highlight.** The pointer moves the highlight, and the arrow keys, Home, End, Page Up and Page Down move it on from there.
  - **Picking.** A click on an option picks it, as does pressing on the pick list and releasing over an option. A release that no press on the pick list or the menu began picks nothing, and a click on the menu's border or padding does nothing. Enter or Space picks the highlighted option, or only closes the menu when nothing is highlighted.
  - **Closing.** Escape and Alt with an arrow close the menu without picking.
  - **Keys and pixels.** Picking and closing take a fresh press; moving the highlight repeats.
    - The rows' viewport is whole physical pixels, and rows and the thumb are hit-tested on the pixels they are drawn on, so every pixel belongs to one row.
    - Scrolled to the end, the last row ends on the viewport's last pixel, as in a scrollable.
    - Text stays off the scroll bar. A short track still leaves the thumb room to move, and the thumb keeps at least a pixel.

- **Changes to the core:**
  - `Widget::overlay` and `OverlayCx`, with which containers forward the request and a widget reads its state;
  - `EventCx::open_popup`, `close_popup` and `is_popup_open`;
  - `DrawCx::is_popup_open`;
  - `Event::PopupKey`;
  - `container`, `row`, `column`, `scrollable` and `button` forward the request.

## Measurements

`cargo run --release -p duydas-toolkit --example ui_bench` now has a pick list of twelve channels at the top of the sidebar. With its menu open, it times pointer moves between the middles of the menu's first two rows, so each changes the highlight: the event, which builds and lays out the view, and the frame after it. Machine and method are as in performance.md, with ranges over six runs.

| Measure | 1× | 2× |
|---|---|---|
| Pointer move over an open menu and frame, p50 | 0.92–1.1 ms | 1.0–1.1 ms |
| Pointer move over an open menu and frame, p95 | 1.0–1.7 ms | 1.1–1.4 ms |

The budget is two frames, 33 ms at 60 Hz. Each such move builds the whole view, as other events do, so its cost follows the view's size. It is paid only while a pop-up is open.

The machine was busier during these runs than for earlier baselines. To keep that noise apart from what this change costs, the benchmark was built from `main` and from this change and run in turns, five times each. Their unchanged frame, wheel, keystroke and resize times overlapped run for run.

## Consequences

- **Context menus, pickers and tooltips** can be built on this. Tooltips also need deadlines in the loop, to show after a pause, and a pop-up that lets clicks through, which this one does not.
- **Not covered yet:**
  - nested pop-ups, such as submenus;
  - typing a letter to jump to an option;
  - pop-ups that reach outside the window, as native menus can: a menu taller than the window scrolls instead;
  - mirroring for right-to-left interfaces;
  - labels that end in an ellipsis: a label wider than the window is cut;
  - screen-reader semantics, which come with step 6 (ADR 0021).
- **Testing.**
  - Synthetic events drive the tests through the headless interface. A test widget whose pop-up holds a button checks the mechanism apart from the pick list.
  - Each fix from the reviews has a test that fails without it.
  - In a real window on Windows 11 at 125%, the `shell` example's language pick list was opened by a click and by the keyboard, moved with the arrows, and switched the interface to English with Enter. Clicks and keys were posted to the window, and only the window was captured.
