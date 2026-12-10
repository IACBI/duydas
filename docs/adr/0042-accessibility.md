# 0042. Accessibility: a tree for screen readers, and UI Automation on Windows

- Status: Accepted
- Date: 2026-12-09

## Context

Screen readers are a 1.0 gate. ADR 0016 planned to try AccessKit's draft for Iced, but under ADR 0021 the app now runs on its own toolkit (ADR 0041), so it has to describe itself to the system's assistive technology on its own: UI Automation on Windows, NSAccessibility on macOS, AT-SPI on Linux. This is step 6 of ADR 0021.

## Decision

### One description, many systems

- **`duydas_sys::access` holds a description of the window that no system owns:** a `Tree` of `Node`s, each with a role (window, text, heading, button, text input, combo box, list, list item), a name, a value, bounds in the client area, and its states (focusable, disabled, expanded, selected, off screen, its place in a set). A text input also carries its text, as a `TextLayout`, and its selection.
- **`TextLayout` is how the bridges read text:** the text itself, its words, lines and paragraphs, the rectangles of a range, and the offset at a point. The toolkit gives it the paragraph it shows, so a screen reader's word is the editor's word, and a line is a line as wrapped on screen.
- **What a screen reader asks for comes back as events:** `Event::Access(Action(id, action))`, where an action is to focus, press, expand, collapse, select, scroll into view, set the text or set the selection. `Event::Access(Activated)` comes when something first asks for the tree.
- **A bridge compares each tree with the last** (`access::changes`) and raises the system's events for what changed: structure, names, values, states, text, selection and focus.

### In the toolkit

- **`Widget::access` describes a widget** into an `AccessCx`, the way `draw` paints it; containers pass it on to their children. Node ids are the widgets' own ids, so a node keeps its id across frames.
- **No tree is built until something asks for one.** After that, each frame builds one, and the runner hands it to the window. Before that, nothing is loaded or built. After it, `ui_bench --access` (200 messages in a plain scrollable, the worst case) measures 0 to 0.3 ms more per frame (p50) and about 3 ms more for a full relayout. That is small next to the 16.7 ms budget, so the tree is not thrown away when clients stop listening: an answer from a stale tree would cost more.
- **Widgets:**
  - `text` can be a heading (`.heading(level)`);
  - a `button` is named by the text inside it, which is not described again on its own;
  - `pick_list` is a combo box with a `.label()`. Its menu is a list of options, each saying whether it is the chosen one, and the option the keys are on has the focus. An option's id comes from what it says, so one a screen reader holds stays that option when others come or go;
  - `text_editor` is a text input with a `.label()` (the placeholder by default). While an input method composes, its text shows the composition, and nothing a screen reader writes replaces it;
  - `virtual_list` is a list with a `.label()`. Its rows are list items, named by their text, each with its place among all the rows, built or not. An item has an id of its own and stands around its row, so a row that is a button or a field still says so inside it; actions on the item go to the row. With `.browsable(true)`, Tab reaches the list and the arrow keys, Page Up/Down and Home/End move from row to row, scrolling as needed; a row taller than the view scrolls first. A focus ring shows the row.
- **Actions reach the widget they are for**, as targeted events. One no widget takes is still done where it can be: focus goes to a focusable widget, and a node is scrolled into view.
- **`AppCx::announce`** asks the screen reader to say something that is not on screen.

### On Windows: UI Automation

- **The window answers `WM_GETOBJECT`** with a UI Automation provider written by hand: COM objects with their own tables of methods, in `duydas-sys` only. They provide the fragment root, navigation, properties, bounds on screen, hit testing and focus, and the Invoke, Value, ExpandCollapse, Selection, SelectionItem, ScrollItem and Text patterns.
- **Text ranges** move by character, word, line and paragraph; a format stands for a word, and a page for the whole text, the next larger units the text has. A range keeps its ends in bytes of the text it was made on, and when the text changes, carries them over the edit: what was before the changed stretch stays, what was after it moves with it, and a caret inside it goes to its end. Each call works on one snapshot of the text, and changes to one range happen one at a time. Only `GetText`'s limit is in UTF-16 units, and it never cuts a character in two.
- **UI Automation calls these objects from its own threads.** They answer from the last tree, kept behind a mutex as an `Arc`, and never wait for the window's thread. What they are asked to do is posted to the window as a message and arrives as an event, so the app runs no code off its thread.
- **Since the caller hears nothing later, what the window would not do is refused at once:** an object for a node that is gone, or a window that is closed, says so (`UIA_E_ELEMENTNOTAVAILABLE`); a disabled one refuses (`UIA_E_ELEMENTNOTENABLED`); writing into a field while an input method composes in it, or focusing a node that takes no focus, is an invalid operation (`UIA_E_INVALIDOPERATION`). The window tells the bridge when a composition starts, so a write is refused even before the tree shows it.
- **A node has keyboard focus only while the window does and is the foreground window**: focus in the window's own thread stays with a window in the background. The window tells the bridge as it gains and loses focus. Focus events are raised, and the root names a focused element, only then.
- **Every method checks where its answer goes before doing any work, and catches a panic** (in builds that unwind), failing the call instead of aborting at the system's boundary. Release builds abort on any panic, as everywhere else in the app.
- **No bridge is made for a window on its way out** (after `WM_DESTROY`), and the window lets go of its bridge by `WM_NCDESTROY`, before Windows can give its handle to another window.
- **Events are raised only while a client listens** (`UiaClientsAreListening`). A text input's text changes raise both `TextChanged` and a change of its value.
- **`UIAutomationCore.dll` and `oleaut32.dll` load when first asked for, from the system folder only.** Announcements use `UiaRaiseNotificationEvent` where Windows has it (10 version 1709 and later); elsewhere, they are dropped.
- The window itself keeps the system's name and frame: the provider adds the client area's content to it.

### In the app

The welcome text is the first heading and the settings title the second, the language picker is labeled, and the history (`message-history`, new in all three locales) is a browsable list.

## Consequences

- Narrator, NVDA and other UI Automation clients can read the app on Windows, move through the composer's text by word and line, write and send, read the history message by message, and change the language.
- macOS and Linux get the tree, but no bridge yet: their `set_access_tree` and `announce` do nothing until NSAccessibility and AT-SPI bridges follow.
- The `unsafe` code grows by the provider's COM objects. Each method checks what it is called with and runs inside `duydas-sys`'s rules (one operation, one `SAFETY` comment).
- Startup is unchanged: nothing is loaded or built until a client asks. Measured as in `docs/performance.md`, in turns with the commit before this one: 47–61 ms against 55 ms (p50 of 15), 6.7 MB of private memory for both.

## Not covered

- Listening with real screen readers. The tests drive the app through UI Automation as a screen reader does, but nobody has used it with Narrator, NVDA or JAWS yet, and their speech is not checked.
- Announcing new messages. Nobody else can send one yet; `AppCx::announce` is there for when they can.
- Text attributes (fonts, colors).
- Rows of a virtual list that are not built. A client sees the rows near the view, each with its place among all of them, and the list's keys move through every row; UI Automation's ItemContainer and VirtualizedItem patterns, by which a client could find and build any row itself, are not there yet.
- Scrolling a field's text to a range: `ScrollIntoView` on a range brings the field into view, not the range inside it. A field's visible range is the lines between its top and bottom edges, and empty when none of its text is in view.
- Edits are inferred, not told: a range is carried over the one stretch between the common start and end of the old text and the new, so two edits in one frame count as one.
- An action is done on the window's thread after the call returns: a selection set in a field holds offsets into the text the client saw, and if the text changed in between, they apply to the new text, kept within it. A composition that starts in that gap still wins over a write, by the editor's own rule.
- Two nodes with the same name, role and place are told apart only by their ids, which a client does not show.
- Scales other than 100%. Bounds are converted to the screen's pixels with the window's per-monitor awareness, but the tests run at 100% only.

## Testing

- `duydas-sys` unit tests cover the tree, the diff, and text ranges by unit.
- `duydas-sys` drives the provider on a real window from another thread, as UI Automation does, asking for it with `WM_GETOBJECT` so the tree is given before the answer comes back. It checks reference counts and calls with nowhere to answer, properties and focus, navigation, bounds against the client area the window's thread reports, hit testing, patterns, text ranges (`GetText` limits around an emoji, visible ranges, moves that go nowhere, ranges carried over an edit), refusals, actions reaching the window, and a closed window.
- `duydas-toolkit`'s headless tests check the tree each widget gives, its focus, the pick list's menu and its options' ids, the virtual list's row-by-row keys and rows that are buttons, and actions from assistive technology, also during a composition.
- On Windows, CI starts the real app and drives it through the .NET UI Automation client (`tests/screen_reader.ps1`): it finds each control by role and name, focuses the composer, writes Turkish and Japanese text, reads it back by word, selects a word, sends, reads and focuses the message in the history, and picks another language from the menu. It compares elements by identity and text case-sensitively. Where the app cannot take the foreground, it checks that no element claims keyboard focus instead; there the .NET client waits about two seconds after each action for focus that cannot come.

### Review

Codex (`gpt-6.2-sol`, three rounds) and an independent reviewer went through the change. Their findings, fixed before merging: panics and unchecked out-pointers at the COM boundary, a race in which a failed wake dropped another caller's action, writes reported as done while an input method composed, keyboard focus reported while another window had it or while the window was in the background, focus on a row's own button taken by the list, a caret carried over an edit turned into a selection, actions asked of a closed window, visible ranges empty for right-to-left text or taking in a hidden wrapped line, a composition left marked after the input method was taken away, a list item focused inside a scrolled-away list left out of view, Home and End in a list not telling the app it reached an end, text out of view reported visible, ranges carried back over an edit by a call that read the text first, a bridge left behind by a window being destroyed, text ranges that moved by zero units or shifted after an edit, list rows hiding the button they were, menu options changing identity, missing value events, and tests that could not fail where they claimed to check.
