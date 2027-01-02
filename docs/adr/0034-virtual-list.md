# 0034. The virtual list

- Status: Accepted
- Date: 2026-12-04

## Context

ADR 0018 proved, in a prototype on Iced, that a chat history of 10,000 messages can scroll within budget if only the rows near the view are built. It listed what a real widget would need:

1. scroll offsets that do not jump when older history is added above;
2. rows identified by message, so their state follows them as the window slides;
3. a view that stays put when messages arrive while the reader is scrolled up;
4. every built row measured, or the window can lose track of the view;
5. the view's size taken from layout;
6. watching the cost of adding history, which grows with its length.

ADR 0031 left the port of that prototype to the in-house toolkit for later. The toolkit has no Iced underneath, so the port is a widget of its own, and the shell's history is its first user.

## Decision

- **`virtual_list(items, key, row)`.**
  - The app passes its items as a slice. `key` identifies each item; keys must be unique across the list. `row` builds the row for an item when it comes near the view.
  - Options:
    - `estimate`, how tall a row counts until it is laid out;
    - `spacing` and `padding`;
    - `width` and `height`;
    - `follow_end`, for a chat that starts at the newest message and stays there while it is there;
    - `focusable`, for keyboard scrolling as in a scrollable;
    - `on_reach_start` and `on_reach_end`, for loading more history;
    - `jump(revision, Jump)`, to the start, the end or a row;
    - `revision`, for an app that counts its changes.

- **Heights.**
  - Row heights live in a Fenwick tree, so the offset of a row and the row at an offset are found in O(log n). Offsets are `f64`: far down a long list, `f32` steps by more than a pixel.
  - Each row counts at its estimate until it is laid out. A new estimate reaches only rows never measured.
  - Heights go with their keys when rows are added, removed or moved.

- **What stays put** (findings 1 and 3).
  - The list keeps an anchor, the first row in view and how far its top is below the view's top. When the view's top is in the gap after a row, the anchor is the next row. Since ADR 0110 the list also keeps what is at the view's top within that row.
  - Every layout places the view from that anchor. Rows added or removed elsewhere, rows measured, and a new width leave the anchored row where it was.
  - A list that follows its end stays at the end while it is exactly there. A short list that follows its end sits at the view's bottom.
  - A jump happens once for each new revision. A jump to a key no row has leaves the view where it would have been.

- **Measuring** (finding 4).
  - A layout lays out the rows within 200 px of the view and measures them, again while measurements move them, for up to six passes.
  - It then lays out the rows in view until all of them are, however many passes that takes; each lays out one row more at least.
  - The view is then placed on the final heights. Rows outside the window keep their last measurement.

- **Identity and state** (finding 2).
  - Each row's id comes from the list's id and its key, so its state, focus and pointer capture follow it while rows come and go above it.
  - A repeated key falls back to the row's position.
  - A row that leaves the built range drops its state, like a widget that leaves the view. So do:
    - rows a layout laid out on the way and then left out;
    - what an attempt with or without the scroll bar laid out and the kept attempt did not;
    - what an earlier layout of the view showed and the last one does not.

    The store gains nested recording and `unvisit` for this: what a layout visited and then left out is dropped at the end of the pass, unless a later layout visits it again.

- **Size** (finding 5).
  - The view's size comes from layout.
  - A list that shrinks, or has unbounded room, is as tall as its rows, and at most ten estimated rows when unbounded.
  - A list that shrinks across is as wide as the widest row it laid out.

- **Pixels.**
  - The rows' content coordinates are pinned to one row near the view, at 65,536 px, and positions are exact distances from it. So rows added before or after the ones in view move no pixel the renderer has.
  - Content that fits the view is not pinned: it does not scroll, and its rows start at the view's top, where nothing large can round them away.
  - Scrolling blits. A page of older history costs only the scroll bar's thumb.
  - The content's end is the last row's own bottom edge, plus the bottom padding, when that row is laid out. The node's scrolling takes that edge in the order the row is drawn, so the last row ends on the view's last pixel.
  - Content overflows only by more than a thousandth of a pixel, which rounding alone can add.

- **The scroll bar** follows the content, decided on measured rows.
  - Rows can only grow when they get narrower, so a list that overflows with the bar is tried once without it, when it is short (at most two views of content) or laid out whole.
  - That check happens again only when the rows change, the content gets shorter, or the view taller.

- **More history.**
  - `on_reach_start` is published when scrolling toward the start finds the view within a screenful of it, even at the very start where the view cannot move. The same holds for `on_reach_end`. Since [ADR 0133](0133-an-open-channel-has-an-end.md) it is published after the frame, by where the layout put the view.
  - Each is sent once, until the view has been away again, including away by rows added there.

- **Cost** (finding 6).
  - Each layout compares the items' keys with the last ones, a hash a row. On a change, the heights are rebuilt and the key index is rebuilt, which is O(n).
  - With `revision`, the comparison is skipped while the revision and the item count stay the same. The shell and the benchmark use it.

- **Changes to the core:**
  - `Node::extent`, the scrolled content's height when the children do not show it;
  - `Node::tagged` and `Node::tag`, a number a widget keeps with its node. The list uses it to find the rows of the layout that made the node;
  - `physical_scroll` takes each child's bottom edge, and the clip's, in the order they are drawn: in `f32`, adding the node's position first or last can move an edge by a pixel. This also helps `scrollable`;
  - `Widget::layout` now documents what the toolkit already assumed: **a parent that lays a child out more than once in a pass keeps the last layout.** All the built-in containers do.

- **The `shell` example's history** is a virtual list that follows its end, keyed by message id. It is no longer capped at 200 messages.

## Measurements

`cargo run --release -p duydas-toolkit --example list_bench` runs ADR 0018's script headless at 900 × 700 logical pixels:

1. a history of 10,000 messages is scrolled toward the start at 2,400 px/s, 60 frames a second;
2. a jump to the oldest message, then more scrolling, with a page of 50 older messages added each time the start comes near;
3. a jump to the newest message, resizes to 600 and 1,300 px wide, then more scrolling.

Each step is timed with its frame: the event, building and laying out the view, recording the scene and rendering it on the CPU. Presenting is not timed. The machine is the one in performance.md, with ranges over six runs.

| Measure | 1× | 2× |
|---|---|---|
| Scroll step and frame, p50 | 0.34–0.36 ms | 0.80–0.96 ms |
| Scroll step and frame, p99 | 0.66–0.86 ms | 1.4–1.9 ms |
| Worst frame | 1.4–1.9 ms | 1.9–6.2 ms |
| Frames over 50 ms | 0 | 0 |
| Unchanged frame, p50 | 89–98 µs | 91–102 µs |
| Jump or resize and frame, worst | 2.7–3.1 ms | 6.4–7.5 ms |

Eight pages were added in every run. ADR 0018's criterion is p99 at most 16.7 ms with no stall over 50 ms. The prototype passed it on wgpu (3.3 ms and 3.6 ms) and failed it on tiny-skia, Iced's CPU renderer (26 ms and 61 ms). This runs on the in-house CPU renderer (ADR 0024).

A test scrolls a list whose rows never repeat in step with the wheel, and checks each frame pixel for pixel against a full redraw. Over 20 steps it repaints 363,000 px. With the content coordinates moved to the first built row on every layout, it repainted 2,347,000.

## Consequences

- **The app can switch off Iced's history** when the switch happens (ADR 0021). `duydas-ui::virtual_list`, the prototype, goes with Iced.
- **Not covered yet:**
  - Tab reaches only built rows, and focus leaves a row that scrolls out of the built range. Rows that hold drafts or focus need their state in the app.
  - Rows that only fit without the bar, in a list longer than two views that is only partly built, keep the bar.
  - A focused widget inside a row, below a fractional position, can still lose a pixel row to rounding when Tab shows it with no pixel to spare. The row itself shows whole.
  - The list draws and hits the rows of whichever layout its parent keeps, but what scrolling settles on follows the last layout, as the contract above says.
  - The overscan is a fixed 200 px.
  - Smooth scrolling and kinetic scrolling need deadlines in the loop.
  - Screen-reader semantics come with step 6.
- **Testing.**
  - Headless tests drive the list through the interface. A test widget lays the list out twice, to check what a parent that lays a child out more than once sees.
  - Each fix from the reviews has a test that fails without it.
  - In a real window on Windows 11 at 125%, the `shell` example was checked with posted messages, capturing only the window:
    - 40 messages sent;
    - the history scrolled up;
    - a message sent while scrolled up, which left the view in place;
    - back to the end;
    - another message, which the history followed.
