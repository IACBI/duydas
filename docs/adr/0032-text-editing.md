# 0032. Text editing

- Status: Accepted
- Date: 2026-12-03

## Context

ADR 0031 built the toolkit's core and left text editing for the next pull request. The app's composer needs it first; sign-in and search fields need it later. The editing has to cover:

- typing;
- selection with the pointer and the keyboard;
- the clipboard;
- undo;
- input-method composition, drawn inline;
- Enter to send and Shift+Enter for a new line. ADR 0015 adds a hard rule: Enter that confirms a composition never sends.

Iced's `text_editor` covered all of this with a `Content` the app owns and actions the app applies. The in-house stack already provides the parts underneath:

- paragraph layout (ADR 0029) gives the caret, hit testing, selection rectangles, and arrow-key moves in bidirectional text;
- segmentation (ADR 0025) gives grapheme and word boundaries;
- the window layer (ADR 0023) gives clipboard text, IME events and candidate-window placement.

## Decision

- **The app owns the text.**
  - **Why not the widget.** The view is rebuilt for every event (ADR 0031), so a widget cannot keep the text. The app keeps a `Content` for each field: its text, its selection and its undo history. Keeping the three together means they never disagree, whatever the app does: it can clear a draft after sending it, keep one draft for each conversation, or refuse an edit.
  - **Actions.** The editor publishes `Action`s, and the app applies them in its update with `Content::perform`:
    - `Select`;
    - `SelectAll`;
    - `Insert`, for typing;
    - `Paste`, for pasted text and an input method's commits;
    - `Delete`, by grapheme or by word;
    - `Undo`;
    - `Redo`.
  - **`perform` is total.**
    - It never panics.
    - Offsets past the text are clamped, and offsets inside a grapheme cluster move to its start. After an edit, the caret is never inside a cluster, even when a combining mark after the edit joins the inserted text.
    - Inserted text has CR LF and CR turned into LF, and control characters other than tab and LF dropped.
    - Backspace removes a whole grapheme cluster: a family emoji, or an "e" with a combining accent.
  - **Undo** merges edits that a user thinks of as one step:
    - typing, a word at a time: a space typed after a word starts a new step;
    - a run of Backspace or Delete.

    Anything else ends a step: a paste or a commit, however short, deleting a selection, or moving the caret. Typing over a selection starts a step that the typing after it continues, a word at a time, and undoing it brings the selection back. The history keeps 200 steps.

- **The widget resolves what needs layout.** `text_editor` is multi-line and `text_input` is single-line. Moves that depend on how the text is laid out are worked out against the paragraph the widget just laid out, and published as `Select`.
  - **Keyboard moves:**
    - left and right, one grapheme at a time, in visual order;
    - Ctrl with left or right, a word at a time, in logical order. The direction follows the paragraph, so it is reversed in right-to-left text;
    - up and down keep the x they started from, in logical pixels, so a change of scale keeps it too;
    - Home and End go to the ends of the visual line; Ctrl with Home or End goes to the ends of the text;
    - Page Up and Page Down move by the viewport's height.
  - **Pointer:**
    - a click places the caret, and Shift with a click extends the selection, however soon it follows the last click;
    - a double click selects the word under the pointer, and a triple click selects a paragraph, up to a line feed or U+2029;
    - dragging extends the selection by the unit the click started with.

    Clicks count as one double or triple click within 500 ms and 4 px of each other, as with Windows' defaults.
  - **Shortcuts:**
    - Ctrl+A;
    - Ctrl+C, Ctrl+X and Ctrl+V, and the older Ctrl+Insert, Shift+Delete and Shift+Insert;
    - Ctrl+Z, Ctrl+Y and Ctrl+Shift+Z.

    These are the keys of Windows and Linux; macOS has its own (amendment below).

    AltGr arrives as Ctrl+Alt, so it types and is never read as a shortcut, the Shift ones included. Tab is left alone and moves focus. Shift comes from the window layer's report of both Shift keys, so releasing one of two keeps it held.
  - **Enter:**
    - it publishes the `on_submit` message when there is one, once for each press, however long Enter is held;
    - otherwise, and always with Shift, a multi-line editor starts a new line;
    - a single-line input never takes a line break: Enter submits or does nothing, and pasted or typed line breaks, U+2028 and U+2029 included, become spaces. Line breaks already in its content are shown as spaces of the same length in bytes, so offsets stay valid.
  - **Layout.**
    - A multi-line editor wraps at its width less the caret's, so the caret fits after a full line. It grows with its lines up to `max_height`. Past that it scrolls, in a scroll layer the renderer blits. One that shrinks to its text breaks its lines again at its own width, so right-to-left lines, aligned to the end of the line, stay inside it.
    - A single-line input scrolls sideways, as far as the caret after trailing spaces, which hang on the left of right-to-left text.
    - The caret is kept in view: at first, and whenever the text or the selection changes, whoever changed them, until the wheel scrolls the editor. Spaces hanging past a wrapped line's end leave it at the view's edge.
  - **Disabled editors.** An editor without `on_action` is disabled: it cannot be focused, takes no text, and draws its text muted. It forgets a composition or a drag it had, since their end never reaches it.
  - **Drawing:**
    - the selection is drawn in `Theme::selection`, which keeps the text at WCAG AA contrast (a test checks it). It is muted while the editor does not have focus;
    - the placeholder is drawn muted;
    - the caret is one physical pixel wide, or the rounded scale on dense screens. It shows only while both the editor and the window have focus. It does not blink yet (see Consequences).

- **Input methods.**
  - **The composition** lives in the widget's state, not in the content. It is drawn in place of the selection, underlined, with the caret where the input method puts it. A combining mark after it, which joins its last character, is underlined with it.
  - **While a composition is under way**, from its start to its commit or end, empty or not:
    - keys, characters, clicks, drags, cuts and pastes leave the content alone; Tab still moves focus;
    - Enter never submits, nor reaches any widget, even one focused since the composition started;
    - each key whose press the input method consumed is the input method's until it is released. Holding the Enter that confirmed a word sends nothing, even after the composition ends.

    That is ADR 0015's rule. The toolkit enforces it for every widget, besides dropping the keys the input method consumes, and the editor enforces it for its own composition.
  - **When the window loses focus**, the toolkit ends a composition for its widgets: the input method may keep it and never end it there. If the input method goes on with it afterwards, its next update starts it again in the focused widget, which then gets its end. A commit that arrives on its own goes to the focused widget.
  - **The commit** replaces the selection. It goes to the editor that composed, even when focus has moved since (ADR 0031's routing). A widget of another type that takes the editor's place does not inherit the composition, as it does not inherit a capture.
  - **The candidate window** opens next to the caret.
    - The editor reports the caret's rectangle while drawing: `DrawCx::set_ime_area`. The rectangle is in physical window pixels, worked out through the enclosing scroll layers.
    - The loop passes it to the window when it changes.

- **The clipboard.**
  - **Copying.** A copy is written to the clipboard after the event, by `UserInterface::write_clipboard_with`. If another program keeps the clipboard locked past the window layer's brief retries, the copy is lost.
  - **Cutting.** A cut, with `EventCx::cut`, removes its text only once the clipboard has it: the editor gets `Event::Cut` with the text then, and removes it only if the same range still holds it. A clipboard that stays locked loses no text.
  - **Pasting.**
    - The clipboard is read only when a focused widget asks for it, with `EventCx::request_paste`.
    - The text is handed over as `Event::Paste`, and only if that widget still has focus after the update that followed the request, and no widget of another type has taken its slot: `UserInterface::paste_with`. The view is built once to check this and to deliver the text.

    No keystroke reads the clipboard unless it is a paste.

- **Changes to the core:**
  - `Event::Paste` and `Event::Cut`;
  - on `EventCx`:
    - `now`, so double clicks can be timed, with a fixed clock in tests;
    - `modifiers`, kept from the key events and cleared when the window loses focus, so Shift with a click can extend a selection;
    - `set_clipboard`, `cut` and `request_paste`;
  - on `UserInterface`: `write_clipboard_with`, `paste_with` and `ime_cursor_area`;
  - in `duydas-text`, `Layout::grapheme_at`: the grapheme under a point, which a double click selects the word around even where the nearest caret position is the edge of a neighbouring grapheme, as where directions meet;
  - on `DrawCx`: `is_window_focused`, `takes_ime` and `set_ime_area`;
  - `Theme::selection`.

  Nodes a widget builds for itself, without `layout_child`, have no id and take no part in input. Before this change, they were recorded under the root's id, and that took focus routing away from a root widget that had such children.

## Measurements

`cargo run --release -p duydas-toolkit --example ui_bench` times the screen from ADR 0031 with a composer under the history. It loads a 300-character draft of four sample messages over several lines, then times each keystroke: the event, the new frame, and shaping the whole draft again. Machine and method are as in performance.md, with ranges over six runs.

| Measure | 1× | 2× |
|---|---|---|
| Keystroke and frame, 300-character draft, p50 | 1.2 ms | 1.2 ms |
| Keystroke and frame, 300-character draft, p95 | 1.2–1.4 ms | 1.3–1.5 ms |

The budget is two frames, 33 ms at 60 Hz. Each keystroke shapes the whole draft again, so the cost grows with its length. A draft many times longer would still fit the budget. If measurements ever say otherwise, the next step is to shape only the edited paragraph again.

## Consequences

- **The caret does not blink yet.** An idle window does no work (performance.md), and blinking needs deadlines in the loop. Deadlines come next. With them, the caret will blink for a while after the last input and then stay solid, as GTK's does after ten seconds, so a focused field never keeps waking the window.
- **Not covered yet:**
  - password masking and a maximum length, needed with accounts;
  - read-only selectable text;
  - the context menu, which can now be built on pop-ups (ADR 0033);
  - drag and drop;
  - scrolling while a drag rests outside the field, which needs deadlines;
  - reconversion, and the composition's clause attributes, since the window layer reports only the composition's text and caret;
  - shortcuts of Linux toolkits that differ from Windows'.
- **Japanese words.** Double clicks and Ctrl+arrows split Japanese into single characters, because UAX #29 without a dictionary does. ADR 0025 records the same limit.
- **A line break next to a character that joins a space in a single-line input:** a combining mark or a zero-width joiner after it, or a prepended character before it. Shown as a space, the break joins its neighbour's cluster, so the caret cannot stop between them. Only an app that puts line breaks into a single-line input's content can get there; typing and pasting cannot.
- **Testing.** Synthetic events drive the tests through the headless interface; each fix from the review has a test that fails without it. In a real window on Windows 11, typing, Turkish and Japanese text, and Enter to send were checked by posting messages to the window. Composition with a real input method has not been tried yet.

## Amendment, 2026-12-08: macOS keys

A key press now becomes a command first, in one table per system (`keymap.rs`), and the editor carries the command out. `Keymap` picks the table: this system's, unless `UserInterface::set_keymap` says otherwise, so the tests of both run everywhere.

The macOS table has the Edit menu's shortcuts and the system's standard key bindings:

- Command with A, C, X, V and Z, Shift+Command+Z to redo, and Paste and Match Style, which is a plain paste here as all are;
- Option with left or right moves by word, and Option with up or down by paragraph. Words end at their last letter on the way forward, and punctuation between words is passed over, as on macOS;
- Command with left or right goes to the ends of the line on screen, and with up or down to the ends of the text;
- Option with Backspace or Delete deletes a word, and Command with them to the ends of the line on screen, or the line break when already there;
- Home, End, Page Up and Page Down scroll and leave the caret where it is. With Shift, or Option for the page keys, they move it;
- Control with A, E, B, F, P, N, V, H, D and K, as in Emacs;
- Option+Enter starts a new line, as Shift+Enter does.

`Action::DeleteTo` is new: what a line on screen is, only the widget knows, so it tells the content where the deletion ends.

Not covered: the kill buffer (Control+Y), transposing (Control+T), and bindings the user changed in `DefaultKeyBinding.dict`.
