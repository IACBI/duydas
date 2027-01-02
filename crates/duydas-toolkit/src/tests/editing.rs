//! Text editing through the interface: the editor widget publishes actions, the harness applies
//! them to its content. Text is 16 px of the box font, so a narrow character is 8 px wide and a
//! line 24 px tall; editors are padded by 8 px, so text starts at (8, 8).

use std::time::{Duration, Instant};

use duydas_render::{Canvas, Renderer, Scene};
use duydas_sys::window::{self, ImeEvent, Key, KeyEvent, Modifiers};

use super::{
    Harness, ImeProbe, Msg, button_event, click, fonts, key, log, move_to, ui_with, wheel,
};
use crate::editor::{Action, Content, Position, Selection};
use crate::text::TextSystem;
use crate::widgets::{
    Space, button, column, container, row, scrollable, text, text_editor, text_input, virtual_list,
};
use crate::*;

type Fields = [Content; 2];

fn apply(fields: &mut Fields, message: &Msg) {
    if let Msg::Edit(i, action) = message {
        fields[*i].perform(action.clone());
    }
}

fn editor_ui(
    text: &str,
    view: for<'a> fn(&'a Fields) -> Element<'a, Msg>,
) -> UserInterface<Harness<Fields>> {
    let app = Harness {
        state: [Content::with_text(text), Content::new()],
        view,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.set_clock(Instant::now());
    ui.set_keymap(Keymap::Pc);
    ui.layout_tree();
    ui
}

/// A multi-line editor that sends on Enter.
fn composer(fields: &Fields) -> Element<'_, Msg> {
    text_editor(&fields[0])
        .on_action(|a| Msg::Edit(0, a))
        .on_submit(Msg::Send)
        .size(16.0)
        .into()
}

fn content(ui: &UserInterface<Harness<Fields>>) -> &Content {
    &ui.app().state[0]
}

fn chord<A: App>(ui: &mut UserInterface<A>, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        ui.event(window::Event::Key(KeyEvent {
            key,
            scancode: 0,
            pressed,
            repeat: false,
            modifiers,
        }));
    }
}

const CTRL: Modifiers = Modifiers {
    shift: false,
    control: true,
    alt: false,
    logo: false,
};

const SHIFT: Modifiers = Modifiers {
    shift: true,
    control: false,
    alt: false,
    logo: false,
};

fn typed<A: App>(ui: &mut UserInterface<A>, text: &str) {
    for c in text.chars() {
        ui.event(window::Event::Char(c));
    }
}

fn ime<A: App>(ui: &mut UserInterface<A>, event: ImeEvent) {
    ui.event(window::Event::Ime(event));
}

fn caret(at: usize) -> Selection {
    Selection::caret(Position::new(at))
}

fn range(anchor: usize, focus: usize) -> Selection {
    Selection::new(Position::new(anchor), Position::new(focus))
}

/// The text the editor shows, with any composition in it.
fn shown(ui: &mut UserInterface<Harness<Fields>>) -> String {
    let root = ui.layout_tree();
    let paragraph = root.children()[0].text().expect("the editor's text");
    paragraph.shaped().text().to_owned()
}

#[test]
fn typing_goes_in_at_the_caret_and_backspace_takes_it_back() {
    let mut ui = editor_ui("", composer);
    // Clicking focuses the editor; it takes input-method text while it has focus.
    click(&mut ui, 100, 20);
    assert!(ui.ime_allowed());
    assert!(!ui.is_secret_focused());
    typed(&mut ui, "merhaba");
    assert_eq!(content(&ui).text(), "merhaba");
    key(&mut ui, Key::Backspace, false);
    key(&mut ui, Key::ArrowLeft, false);
    typed(&mut ui, "-");
    assert_eq!(content(&ui).text(), "merha-b");
    assert_eq!(content(&ui).selection(), caret(6));
}

#[test]
fn enter_submits_and_shift_enter_starts_a_line() {
    let mut ui = editor_ui("bir", composer);
    click(&mut ui, 100, 20);
    key(&mut ui, Key::Enter, true);
    typed(&mut ui, "iki");
    assert_eq!(content(&ui).text(), "bir\niki");
    key(&mut ui, Key::Enter, false);
    assert_eq!(log(&ui).last(), Some(&Msg::Send));
    assert_eq!(
        content(&ui).text(),
        "bir\niki",
        "Enter sent, and typed nothing"
    );
    // Without a submit message, Enter starts a line.
    let mut ui = editor_ui("bir", |f| {
        text_editor(&f[0]).on_action(|a| Msg::Edit(0, a)).into()
    });
    click(&mut ui, 100, 20);
    key(&mut ui, Key::Enter, false);
    assert_eq!(content(&ui).text(), "bir\n");
}

#[test]
fn composition_shows_inline_and_enter_never_sends_while_composing() {
    let mut ui = editor_ui("abcd", composer);
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(range(1, 3))));
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "にほ".into(),
            cursor: Some(3),
        },
    );
    // The composition takes the selection's place on screen, not in the content.
    assert_eq!(shown(&mut ui), "aにほd");
    assert_eq!(content(&ui).text(), "abcd");
    // An Enter that reaches the editor mid-composition sends nothing and types nothing; nor
    // do other keys change the content under the composition.
    key(&mut ui, Key::Enter, false);
    key(&mut ui, Key::Backspace, false);
    typed(&mut ui, "x");
    assert!(!log(&ui).contains(&Msg::Send));
    assert_eq!(content(&ui).text(), "abcd");
    ime(&mut ui, ImeEvent::Commit("日本".into()));
    ime(&mut ui, ImeEvent::End);
    assert_eq!(content(&ui).text(), "a日本d");
    assert_eq!(shown(&mut ui), "a日本d");
    assert_eq!(content(&ui).selection(), caret(7));
}

#[test]
fn a_commit_lands_in_the_editor_that_composed_after_focus_moves() {
    let mut ui = editor_ui("", |f| {
        column([
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .size(16.0)
                .into(),
            text_editor(&f[1])
                .on_action(|a| Msg::Edit(1, a))
                .size(16.0)
                .into(),
        ])
        .into()
    });
    // The editors are 40 px tall, one over the other.
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    click(&mut ui, 100, 60);
    ime(&mut ui, ImeEvent::Commit("書".into()));
    ime(&mut ui, ImeEvent::End);
    let state = &ui.app().state;
    assert_eq!((state[0].text(), state[1].text()), ("書", ""));
    typed(&mut ui, "b");
    assert_eq!(ui.app().state[1].text(), "b", "typing follows focus");
}

#[test]
fn clicks_place_the_caret_and_drags_select() {
    let start = Instant::now();
    let mut ui = editor_ui("abcd efgh", composer);
    ui.set_clock(start);
    // 27 is 19 px into the text: before the middle of "c" (16 to 24).
    click(&mut ui, 27, 20);
    assert_eq!(content(&ui).selection(), caret(2));
    ui.set_clock(start + Duration::from_secs(1));
    move_to(&mut ui, 17, 20);
    button_event(&mut ui, true, 17, 20);
    move_to(&mut ui, 37, 20);
    button_event(&mut ui, false, 37, 20);
    assert_eq!(content(&ui).selection(), range(1, 4));
    // Shift and a click extend the selection from its anchor.
    ui.set_clock(start + Duration::from_secs(2));
    ui.event(window::Event::Key(KeyEvent {
        key: Key::Shift,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: SHIFT,
    }));
    click(&mut ui, 300, 20);
    assert_eq!(content(&ui).selection(), range(1, 9));
}

#[test]
fn double_clicks_select_words_and_triple_clicks_lines() {
    let start = Instant::now();
    let mut ui = editor_ui("abcd efgh\nij", composer);
    ui.set_clock(start);
    // "efgh" starts 36 px into the text; 46 is over its "e".
    click(&mut ui, 46, 20);
    click(&mut ui, 46, 20);
    assert_eq!(content(&ui).selection(), range(5, 9));
    click(&mut ui, 47, 21);
    assert_eq!(
        content(&ui).selection(),
        range(0, 9),
        "the line, not its break"
    );
    // Too late for a double click: a click again.
    ui.set_clock(start + Duration::from_secs(1));
    click(&mut ui, 46, 20);
    assert_eq!(content(&ui).selection(), caret(5));
    // Dragging after a double click selects whole words.
    ui.set_clock(start + Duration::from_secs(2));
    click(&mut ui, 46, 20);
    button_event(&mut ui, true, 46, 20);
    move_to(&mut ui, 10, 20);
    button_event(&mut ui, false, 10, 20);
    assert_eq!(content(&ui).selection(), range(9, 0));
}

#[test]
fn arrows_move_by_grapheme_word_and_line() {
    let mut ui = editor_ui("one two three", composer);
    click(&mut ui, 300, 20);
    assert_eq!(content(&ui).selection(), caret(13));
    chord(&mut ui, Key::ArrowLeft, CTRL);
    assert_eq!(content(&ui).selection(), caret(8));
    chord(
        &mut ui,
        Key::ArrowLeft,
        Modifiers {
            shift: true,
            ..CTRL
        },
    );
    assert_eq!(content(&ui).selection(), range(8, 4));
    // An arrow without Shift collapses the selection to its end on that side.
    key(&mut ui, Key::ArrowRight, false);
    assert_eq!(content(&ui).selection(), caret(8));
    key(&mut ui, Key::Home, true);
    assert_eq!(content(&ui).selection(), range(8, 0));
    key(&mut ui, Key::ArrowLeft, false);
    assert_eq!(content(&ui).selection(), caret(0));
    chord(&mut ui, Key::ArrowRight, CTRL);
    assert_eq!(content(&ui).selection(), caret(4));
    key(&mut ui, Key::End, false);
    assert_eq!(content(&ui).selection(), caret(13));
    key(&mut ui, Key::ArrowRight, false);
    assert_eq!(content(&ui).selection(), caret(13), "nothing past the end");
}

#[test]
fn up_and_down_keep_the_column() {
    let mut ui = editor_ui("abcd\nab\nabcd", composer);
    click(&mut ui, 300, 20);
    assert_eq!(content(&ui).selection(), caret(4));
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(content(&ui).selection(), caret(7), "the short line's end");
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(content(&ui).selection(), caret(12), "back in the column");
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(content(&ui).selection(), caret(12));
    key(&mut ui, Key::ArrowUp, true);
    assert_eq!(content(&ui).selection(), range(12, 7));
    chord(&mut ui, Key::Home, CTRL);
    assert_eq!(content(&ui).selection(), caret(0));
    key(&mut ui, Key::ArrowUp, false);
    assert_eq!(content(&ui).selection(), caret(0));
    chord(&mut ui, Key::End, CTRL);
    assert_eq!(content(&ui).selection(), caret(12));
}

/// Writes what the editors put on the clipboard, succeeding as `ok` says, and returns it.
fn clipboard(ui: &mut UserInterface<Harness<Fields>>, ok: bool) -> Option<String> {
    let mut written = None;
    ui.write_clipboard_with(|text| {
        written = Some(text.to_owned());
        ok
    });
    written
}

#[test]
fn the_clipboard_is_written_on_copy_and_read_only_to_paste() {
    let mut ui = editor_ui("kopya", composer);
    click(&mut ui, 300, 20);
    ui.paste_with(|| panic!("no widget asked for the clipboard"));
    chord(&mut ui, Key::Character('a'), CTRL);
    chord(&mut ui, Key::Character('c'), CTRL);
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("kopya"));
    assert_eq!(clipboard(&mut ui, true), None);
    // A cut the clipboard refuses keeps the text; one it takes removes it.
    chord(&mut ui, Key::Character('x'), CTRL);
    assert_eq!(clipboard(&mut ui, false).as_deref(), Some("kopya"));
    assert_eq!(content(&ui).text(), "kopya");
    chord(&mut ui, Key::Character('x'), CTRL);
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("kopya"));
    assert_eq!(content(&ui).text(), "");
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("bir\r\niki".into()));
    assert_eq!(content(&ui).text(), "bir\niki");
    // A request whose widget lost focus before the paste reads nothing.
    chord(&mut ui, Key::Insert, SHIFT);
    click(&mut ui, 300, 250);
    assert_eq!(ui.focused(), None);
    ui.paste_with(|| panic!("the editor lost focus"));
    assert_eq!(content(&ui).text(), "bir\niki");
    // A paste is an undo step of its own, even one character after typing.
    click(&mut ui, 300, 20);
    chord(&mut ui, Key::End, CTRL);
    typed(&mut ui, "x");
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("y".into()));
    assert_eq!(content(&ui).text(), "bir\nikixy");
    chord(&mut ui, Key::Character('z'), CTRL);
    assert_eq!(content(&ui).text(), "bir\nikix");
}

/// An editor that is disabled while the second field holds text.
fn switchable(fields: &Fields) -> Element<'_, Msg> {
    let editor = text_editor(&fields[0]).size(16.0);
    if fields[1].is_empty() {
        editor.on_action(|a| Msg::Edit(0, a)).into()
    } else {
        editor.into()
    }
}

fn disable(ui: &mut UserInterface<Harness<Fields>>, disabled: bool) {
    let action = if disabled {
        Action::Insert("x".into())
    } else {
        Action::Undo
    };
    ui.update(Msg::Edit(1, action));
}

#[test]
fn a_paste_reads_nothing_for_an_editor_the_update_disabled() {
    let mut ui = editor_ui("", switchable);
    click(&mut ui, 100, 20);
    chord(&mut ui, Key::Character('v'), CTRL);
    disable(&mut ui, true);
    ui.paste_with(|| panic!("the editor was disabled"));
    assert_eq!(content(&ui).text(), "");
}

#[test]
fn a_paste_is_checked_and_delivered_on_one_build_of_the_view() {
    let mut ui = editor_ui("", composer);
    click(&mut ui, 100, 20);
    chord(&mut ui, Key::Character('v'), CTRL);
    let views = ui.stats().views;
    ui.paste_with(|| Some("a".into()));
    assert_eq!(ui.stats().views, views + 1);
    assert_eq!(content(&ui).text(), "a");
}

#[test]
fn a_reenabled_editor_forgets_the_composition_it_missed() {
    let mut ui = editor_ui("", switchable);
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    disable(&mut ui, true);
    ime(&mut ui, ImeEvent::End);
    disable(&mut ui, false);
    click(&mut ui, 100, 20);
    typed(&mut ui, "a");
    assert_eq!(content(&ui).text(), "a");
    assert_eq!(shown(&mut ui), "a");
}

#[test]
fn a_widget_that_takes_a_composers_slot_inherits_no_composition() {
    let mut ui = editor_ui("", |f| {
        let child: Element<'_, Msg> = if f[1].is_empty() {
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .size(16.0)
                .into()
        } else {
            Element::new(ImeProbe(0))
        };
        row([child]).into()
    });
    click(&mut ui, 20, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    disable(&mut ui, true);
    ime(&mut ui, ImeEvent::Commit("書".into()));
    ime(&mut ui, ImeEvent::End);
    assert!(
        !log(&ui).iter().any(|m| matches!(m, Msg::Ime(..))),
        "{:?}",
        log(&ui)
    );
}

#[test]
fn neither_a_drag_nor_a_paste_moves_what_a_composition_replaces() {
    let mut ui = editor_ui("abcd", composer);
    button_event(&mut ui, true, 11, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "x".into(),
            cursor: None,
        },
    );
    move_to(&mut ui, 30, 20);
    button_event(&mut ui, false, 30, 20);
    assert_eq!(content(&ui).selection(), caret(0));
    ime(&mut ui, ImeEvent::Commit("y".into()));
    ime(&mut ui, ImeEvent::End);
    assert_eq!(content(&ui).text(), "yabcd");
    // A paste asked for before a composition started arrives during it: it waits for nothing
    // and changes nothing.
    chord(&mut ui, Key::Character('v'), CTRL);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "q".into(),
            cursor: None,
        },
    );
    ui.paste_with(|| Some("z".into()));
    ime(&mut ui, ImeEvent::Commit("w".into()));
    ime(&mut ui, ImeEvent::End);
    assert_eq!(content(&ui).text(), "ywabcd");
}

#[test]
fn enter_sends_nothing_while_another_editor_composes() {
    let mut ui = editor_ui("", |f| {
        column([
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .size(16.0)
                .into(),
            text_editor(&f[1])
                .on_action(|a| Msg::Edit(1, a))
                .on_submit(Msg::Send)
                .size(16.0)
                .into(),
        ])
        .into()
    });
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    click(&mut ui, 100, 60);
    key(&mut ui, Key::Enter, false);
    assert!(!log(&ui).contains(&Msg::Send));
    ime(&mut ui, ImeEvent::Commit("か".into()));
    ime(&mut ui, ImeEvent::End);
    key(&mut ui, Key::Enter, false);
    assert!(log(&ui).contains(&Msg::Send));
    assert_eq!(ui.app().state[0].text(), "か");
}

#[test]
fn a_shift_click_extends_however_soon_it_follows_a_click() {
    let mut ui = editor_ui("abcd", composer);
    click(&mut ui, 11, 20);
    ui.event(window::Event::Key(KeyEvent {
        key: Key::Shift,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: SHIFT,
    }));
    click(&mut ui, 15, 20);
    assert_eq!(content(&ui).selection(), range(0, 1));
}

#[test]
fn up_and_down_keep_the_column_across_a_change_of_scale() {
    let mut ui = editor_ui("abcd\nab\nabcd", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .into()
    });
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(caret(4))));
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(content(&ui).selection(), caret(7));
    ui.event(window::Event::ScaleFactorChanged { scale: 2.0 });
    key(&mut ui, Key::ArrowDown, false);
    assert_eq!(content(&ui).selection(), caret(12));
}

#[test]
fn a_single_line_input_flattens_pastes_and_scrolls_sideways() {
    let mut ui = editor_ui("", |f| {
        text_input(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .width(100.0)
            .size(16.0)
            .into()
    });
    click(&mut ui, 50, 20);
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("ab\ncd".into()));
    assert_eq!(content(&ui).text(), "ab cd");
    key(&mut ui, Key::Enter, false);
    assert_eq!(content(&ui).text(), "ab cd", "Enter adds no line");
    typed(&mut ui, "efghijklmnop");
    // 17 graphemes, 16 of 8 px and a space of 4: the caret is 132 px into the text, which
    // scrolls left to keep it, its pixel included, in the 84 px view.
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let area = ui.ime_cursor_area().expect("the caret");
    assert_eq!(
        area,
        window::Rect {
            x: 8 + 84 - 1,
            y: 8,
            width: 1,
            height: 24
        }
    );
}

/// A 100 px single-line input: an 84 px view.
fn single_line(fields: &Fields) -> Element<'_, Msg> {
    text_input(&fields[0])
        .on_action(|a| Msg::Edit(0, a))
        .width(100.0)
        .size(16.0)
        .into()
}

fn ime_area(ui: &mut UserInterface<Harness<Fields>>) -> window::Rect {
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    ui.ime_cursor_area().expect("the caret")
}

#[test]
fn a_single_line_input_shows_any_line_break_as_a_space() {
    let mut ui = editor_ui("a\nb", single_line);
    let root = ui.layout_tree();
    let paragraph = root.children()[0].text().expect("the input's text");
    assert_eq!(paragraph.layout().lines().len(), 1);
    assert_eq!(content(&ui).text(), "a\nb", "the content is the app's");
    click(&mut ui, 50, 20);
    chord(&mut ui, Key::Character('a'), CTRL);
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("c\u{2028}d\u{2029}e".into()));
    assert_eq!(content(&ui).text(), "c d e");
}

#[test]
fn the_caret_after_trailing_spaces_stays_in_a_single_line_view() {
    let mut ui = editor_ui("", single_line);
    click(&mut ui, 50, 20);
    // "a" and 20 spaces of 4 px: the caret is 88 px in, past the 84 px view.
    typed(&mut ui, &format!("a{}", " ".repeat(20)));
    assert_eq!(ime_area(&mut ui).x, 8 + 84 - 1);
    // The text scrolled 5 px: a click at the view's last pixel is at the end.
    click(&mut ui, 8 + 84 - 1, 20);
    assert_eq!(content(&ui).selection(), caret(21));
}

#[test]
fn a_filled_field_shows_its_caret_when_tabbed_into() {
    let mut ui = editor_ui("abcdefghijklmnop", single_line);
    key(&mut ui, Key::Tab, false);
    // 128 px of text: the caret at its end is scrolled into the 84 px view.
    assert_eq!(ime_area(&mut ui).x, 8 + 84 - 1);
    click(&mut ui, 8 + 84 - 1, 20);
    assert_eq!(content(&ui).selection(), caret(16));
}

#[test]
fn a_line_as_wide_as_the_editor_leaves_room_for_the_caret() {
    let mut ui = editor_ui("", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .width(48.0)
            .size(16.0)
            .into()
    });
    click(&mut ui, 20, 20);
    // Four characters fill the 32 px the padding leaves; the caret pixel after them would not
    // fit, so the fourth goes to the next line.
    typed(&mut ui, "abcd");
    let area = ime_area(&mut ui);
    assert_eq!((area.x, area.y), (16, 32));
    // Spaces hang past a line's end; the caret after them stays at the view's edge.
    typed(&mut ui, "      ");
    let area = ime_area(&mut ui);
    assert!(area.x + area.width as i32 <= 8 + 32, "{area:?}");
}

#[test]
fn the_editor_grows_then_scrolls_to_keep_the_caret_in_view() {
    let mut ui = editor_ui("", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .max_height(88.0)
            .into()
    });
    click(&mut ui, 50, 20);
    assert_eq!(ui.layout_tree().size().height, 40.0);
    typed(&mut ui, "1");
    for line in ["2", "3", "4", "5"] {
        key(&mut ui, Key::Enter, false);
        typed(&mut ui, line);
    }
    let root = ui.layout_tree();
    // Five lines (120 px) in three lines' room: scrolled to the last.
    assert_eq!((root.size().height, root.scroll), (88.0, 48));
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let area = ui.ime_cursor_area().expect("the caret");
    assert_eq!((area.x, area.y), (16, 8 + 96 - 48));
    wheel(&mut ui, 50, 40, 1.0);
    assert_eq!(ui.layout_tree().scroll, 0);
    // Typing brings the caret back.
    typed(&mut ui, "6");
    assert_eq!(ui.layout_tree().scroll, 48);
}

#[test]
fn the_caret_stays_in_view_when_the_editor_narrows() {
    let mut ui = editor_ui("", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .max_height(88.0)
            .into()
    });
    click(&mut ui, 50, 20);
    // Twenty words of 32 px with 4 px spaces: two lines at 384 px.
    typed(&mut ui, &["aaaa"; 20].join(" "));
    assert_eq!(ui.layout_tree().scroll, 0);
    // At 184 px they take four lines, in three lines' room: the caret, on the last, stays in
    // view without any event moving it.
    ui.event(window::Event::Resized {
        width: 200,
        height: 300,
    });
    let root = ui.layout_tree();
    assert_eq!((root.size().height, root.scroll), (88.0, 24));
}

#[test]
fn undo_and_redo_keys() {
    let mut ui = editor_ui("", composer);
    click(&mut ui, 50, 20);
    typed(&mut ui, "ab cd");
    chord(&mut ui, Key::Character('z'), CTRL);
    assert_eq!(content(&ui).text(), "ab");
    chord(&mut ui, Key::Character('y'), CTRL);
    assert_eq!(content(&ui).text(), "ab cd");
    chord(&mut ui, Key::Character('z'), CTRL);
    chord(
        &mut ui,
        Key::Character('z'),
        Modifiers {
            shift: true,
            ..CTRL
        },
    );
    assert_eq!(content(&ui).text(), "ab cd");
    chord(&mut ui, Key::Backspace, CTRL);
    assert_eq!(content(&ui).text(), "ab ");
}

#[test]
fn a_disabled_editor_takes_no_focus_and_no_text() {
    let mut ui = editor_ui("salt okunur", |f| text_editor(&f[0]).size(16.0).into());
    click(&mut ui, 50, 20);
    assert_eq!(ui.focused(), None);
    assert!(!ui.ime_allowed());
    typed(&mut ui, "x");
    assert_eq!(content(&ui).text(), "salt okunur");
}

/// The field on top takes the keys of a button that goes away, and of nothing else.
#[test]
fn a_field_can_take_the_focus_of_what_goes_away() {
    fn view(fields: &Fields) -> Element<'_, Msg> {
        let field = text_input(&fields[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .catch_focus(true);
        let button = button(text("sil")).on_press(Msg::Send);
        let button = fields[1].is_empty().then(|| Element::from(button));
        column(
            [Element::from(field).key("field")]
                .into_iter()
                .chain(button),
        )
        .into()
    }
    let mut ui = editor_ui("", view);
    disable(&mut ui, true);
    ui.layout_tree();
    assert_eq!(ui.focused(), None, "nothing had it");
    disable(&mut ui, false);
    key(&mut ui, Key::Tab, false);
    let field = ui.focused().expect("the field");
    key(&mut ui, Key::Tab, false);
    ui.layout_tree();
    assert_ne!(ui.focused(), Some(field));
    disable(&mut ui, true);
    ui.layout_tree();
    assert_eq!(ui.focused(), Some(field));
    typed(&mut ui, "a");
    assert_eq!(content(&ui).text(), "a");
}

/// A button too, if nothing else is there to type in.
#[test]
fn a_button_can_take_the_focus_of_what_goes_away() {
    fn view(fields: &Fields) -> Element<'_, Msg> {
        let other = button(text("sil")).on_press(Msg::Send);
        let other = fields[1].is_empty().then(|| Element::from(other));
        let close = button(text("kapat")).on_press(Msg::Send).catch_focus(true);
        column([Element::from(close).key("close")].into_iter().chain(other)).into()
    }
    let mut ui = editor_ui("", view);
    key(&mut ui, Key::Tab, false);
    let close = ui.focused().expect("the button");
    key(&mut ui, Key::Tab, false);
    ui.layout_tree();
    assert_ne!(ui.focused(), Some(close));
    disable(&mut ui, true);
    ui.layout_tree();
    assert_eq!(ui.focused(), Some(close));
}

/// Whoever goes by the ring sees where it is then. For whoever points, nothing moves.
#[test]
fn what_takes_the_focus_of_what_goes_away_comes_into_view() {
    fn view(fields: &Fields) -> Element<'_, Msg> {
        let close = button(text("kapat")).on_press(Msg::Send).catch_focus(true);
        let gap = Space::new(Length::Fill, 900.0);
        let other = button(text("sil")).on_press(Msg::Send);
        let other = fields[1].is_empty().then(|| Element::from(other));
        let parts = [Element::from(close).key("close"), gap.into()].into_iter();
        scrollable(column(parts.chain(other))).into()
    }
    for points in [false, true] {
        let mut ui = editor_ui("", view);
        key(&mut ui, Key::Tab, false);
        let close = ui.focused().expect("the button");
        key(&mut ui, Key::Tab, false);
        ui.layout_tree();
        assert!(ui.layout_tree().offset > 300.0);
        if points {
            click(&mut ui, 10, 290);
        }
        assert!(ui.focused().is_some_and(|other| other != close));
        disable(&mut ui, true);
        ui.layout_tree();
        assert_eq!(ui.focused(), Some(close));
        assert_eq!(ui.layout_tree().offset > 300.0, points);
    }
}

/// The last one that can takes it: the list, unless it goes too.
#[test]
fn of_several_the_last_takes_the_focus_of_what_goes_away() {
    fn view(fields: &Fields) -> Element<'_, Msg> {
        let field = text_input(&fields[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .catch_focus(true);
        let list = virtual_list(&ROWS, |row| *row, |_| text("satır").into())
            .browsable(true)
            .catch_focus(true);
        let list = container(list).height(48.0);
        let list = (fields[1].text() != "xx").then(|| Element::from(list).key("list"));
        let button = button(text("sil")).on_press(Msg::Send);
        let button = fields[1].is_empty().then(|| Element::from(button));
        let parts = [Element::from(field).key("field")].into_iter();
        column(parts.chain(list).chain(button)).into()
    }
    const ROWS: [u32; 2] = [1, 2];
    let mut ui = editor_ui("", view);
    let mut in_turn = [None; 3];
    for focused in &mut in_turn {
        key(&mut ui, Key::Tab, false);
        ui.layout_tree();
        *focused = ui.focused();
    }
    disable(&mut ui, true);
    ui.layout_tree();
    assert_eq!(ui.focused(), in_turn[1]);
    disable(&mut ui, true);
    ui.layout_tree();
    assert_eq!(ui.focused(), in_turn[0]);
}

#[test]
fn the_caret_shows_only_while_the_window_has_focus() {
    let mut ui = editor_ui("", composer);
    click(&mut ui, 50, 20);
    let mut renderer = Renderer::new();
    let background = Theme::DARK.background;
    let mut canvas = Canvas::new(400, 300, background).expect("canvas");
    let mut scene = Scene::new();
    let mut caret_pixel = |ui: &mut UserInterface<Harness<Fields>>| {
        ui.draw(&mut scene);
        renderer.render(&mut scene, &mut canvas, background);
        canvas.pixels()[20 * 400 + 8]
    };
    let rgb = |c: Color| (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b);
    assert_eq!(caret_pixel(&mut ui), rgb(Theme::DARK.text));
    ui.event(window::Event::Focused(false));
    assert_eq!(caret_pixel(&mut ui), rgb(Theme::DARK.surface));
}

fn key_event(
    ui: &mut UserInterface<Harness<Fields>>,
    key: Key,
    scancode: u16,
    pressed: bool,
    repeat: bool,
    modifiers: Modifiers,
) {
    ui.event(window::Event::Key(KeyEvent {
        key,
        scancode,
        pressed,
        repeat,
        modifiers,
    }));
}

const ENTER: u16 = 0x1C;

#[test]
fn a_cut_removes_only_the_text_it_put_on_the_clipboard() {
    let mut ui = editor_ui("AB", composer);
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(range(0, 1))));
    chord(&mut ui, Key::Character('x'), CTRL);
    // An update between the cut and the clipboard's write selects something else.
    ui.update(Msg::Edit(0, Action::Select(range(1, 2))));
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("A"));
    assert_eq!(content(&ui).text(), "AB");
}

#[test]
fn holding_the_enter_that_confirmed_a_word_sends_nothing() {
    let mut ui = editor_ui("", composer);
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    let none = Modifiers::default();
    key_event(&mut ui, Key::ImeProcess, ENTER, true, false, none);
    ime(&mut ui, ImeEvent::Commit("か".into()));
    ime(&mut ui, ImeEvent::End);
    // The composition is over; the key is still down and repeats as itself.
    key_event(&mut ui, Key::Enter, ENTER, true, true, none);
    key_event(&mut ui, Key::Enter, ENTER, false, false, none);
    assert!(!log(&ui).contains(&Msg::Send));
    assert_eq!(content(&ui).text(), "か");
    // The next press sends, once however long it is held.
    key_event(&mut ui, Key::Enter, ENTER, true, false, none);
    key_event(&mut ui, Key::Enter, ENTER, true, true, none);
    key_event(&mut ui, Key::Enter, ENTER, false, false, none);
    assert_eq!(log(&ui).iter().filter(|m| **m == Msg::Send).count(), 1);

    // Without a submit message, the held key's repeats start no lines either.
    let mut ui = editor_ui("", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .into()
    });
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    key_event(&mut ui, Key::ImeProcess, ENTER, true, false, none);
    ime(&mut ui, ImeEvent::Commit("か".into()));
    ime(&mut ui, ImeEvent::End);
    key_event(&mut ui, Key::Enter, ENTER, true, true, none);
    key_event(&mut ui, Key::Enter, ENTER, true, true, none);
    assert_eq!(content(&ui).text(), "か");
}

#[test]
fn an_empty_composition_still_keeps_keys_from_the_content() {
    let mut ui = editor_ui("abcd", composer);
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(range(1, 3))));
    ime(&mut ui, ImeEvent::Start);
    key(&mut ui, Key::Backspace, false);
    assert_eq!(content(&ui).text(), "abcd");
    ime(&mut ui, ImeEvent::End);
    key(&mut ui, Key::Backspace, false);
    assert_eq!(content(&ui).text(), "ad");
}

#[test]
fn losing_window_focus_ends_a_composition_for_the_widgets() {
    let mut ui = editor_ui("a", composer);
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    ui.event(window::Event::Focused(false));
    ui.event(window::Event::Focused(true));
    assert_eq!(shown(&mut ui), "a");
    key(&mut ui, Key::Enter, false);
    assert!(log(&ui).contains(&Msg::Send));
}

#[test]
fn a_widget_that_takes_the_slot_of_one_that_asked_for_a_paste_gets_none() {
    let mut ui = editor_ui("", |f| {
        let child: Element<'_, Msg> = if f[1].is_empty() {
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .size(16.0)
                .into()
        } else {
            Element::new(ImeProbe(0))
        };
        row([child]).into()
    });
    click(&mut ui, 20, 20);
    chord(&mut ui, Key::Character('v'), CTRL);
    disable(&mut ui, true);
    ui.paste_with(|| panic!("the editor's slot holds another widget"));
}

#[test]
fn the_caret_after_spaces_that_hang_left_of_right_to_left_text_is_in_reach() {
    // Three Hebrew letters and a space: the space hangs left of the letters.
    let mut ui = editor_ui("\u{5d0}\u{5d1}\u{5d2} ", single_line);
    key(&mut ui, Key::Tab, false);
    assert_eq!(ime_area(&mut ui).x, 8);
    // The line scrolled right to show the space: a click at the view's left edge is past it.
    click(&mut ui, 9, 20);
    assert_eq!(content(&ui).selection(), caret(7));
}

#[test]
fn a_shrinking_editor_keeps_right_to_left_text_inside_it() {
    let mut ui = editor_ui("\u{5d0}\u{5d1}", |f| {
        widgets::container(
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .width(Length::Shrink)
                .size(16.0),
        )
        .width(Length::Fill)
        .into()
    });
    // Two 8 px letters: the editor is 8 + 16 + 1 + 8 px wide, and they sit inside it, so a
    // click on the right half of the right one is at the start of the text, which reads from
    // the right.
    assert_eq!(ui.layout_tree().children()[0].size().width, 33.0);
    click(&mut ui, 22, 20);
    assert_eq!(content(&ui).selection(), caret(0));
}

#[test]
fn a_composition_that_joins_the_next_mark_keeps_its_caret_after_it() {
    let mut ui = editor_ui("\u{301}", composer);
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(caret(0))));
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "e".into(),
            cursor: Some(1),
        },
    );
    // "e" and the accent are one 8 px cluster: the caret is after it.
    assert_eq!(ime_area(&mut ui).x, 16);
}

#[test]
fn a_caret_the_app_moves_comes_back_into_view_after_the_wheel() {
    let mut ui = editor_ui("1\n2\n3\n4\n5\n6", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .max_height(88.0)
            .into()
    });
    // Six lines of 24 px in a 72 px view, the caret on the last.
    assert_eq!(ui.layout_tree().scroll, 72);
    wheel(&mut ui, 100, 40, 10.0);
    assert_eq!(ui.layout_tree().scroll, 0);
    ui.update(Msg::Edit(0, Action::Select(caret(9))));
    assert_eq!(ui.layout_tree().scroll, 48);
}

#[test]
fn a_double_click_selects_what_is_under_it_or_the_word_before_a_lines_end() {
    let mut ui = editor_ui("abc😀", composer);
    // The emoji takes 24 to 40 px of the text.
    click(&mut ui, 8 + 30, 20);
    click(&mut ui, 8 + 30, 20);
    assert_eq!(content(&ui).selection(), range(3, 7));
    let mut ui = editor_ui("abc", composer);
    // Past the line's end.
    ui.set_clock(Instant::now() + Duration::from_secs(1));
    click(&mut ui, 300, 20);
    click(&mut ui, 300, 20);
    assert_eq!(content(&ui).selection(), range(0, 3));
}

#[test]
fn a_double_click_past_a_wide_characters_middle_selects_it() {
    let mut ui = editor_ui("\u{6771}\u{4eac}", composer);
    // 東 spans 8 to 24 px: its right half.
    click(&mut ui, 20, 20);
    click(&mut ui, 20, 20);
    assert_eq!(content(&ui).selection(), range(0, 3));
}

#[test]
fn a_single_line_input_types_a_line_separator_as_a_space() {
    let mut ui = editor_ui("", single_line);
    click(&mut ui, 50, 20);
    typed(&mut ui, "a\u{2028}b");
    assert_eq!(content(&ui).text(), "a b");
}

#[test]
fn altgr_never_cuts_or_pastes() {
    let mut ui = editor_ui("abcd", composer);
    click(&mut ui, 100, 20);
    chord(&mut ui, Key::Character('a'), CTRL);
    let altgr = Modifiers {
        shift: true,
        control: true,
        alt: true,
        logo: false,
    };
    // As plain keys, Delete deletes the selection and Insert does nothing; neither is a
    // clipboard shortcut.
    chord(&mut ui, Key::Delete, altgr);
    chord(&mut ui, Key::Insert, altgr);
    assert_eq!(clipboard(&mut ui, true), None);
    ui.paste_with(|| panic!("AltGr asked for the clipboard"));
}

#[test]
fn releasing_one_of_two_shift_keys_keeps_shift_held() {
    let mut ui = editor_ui("abcd", composer);
    click(&mut ui, 11, 20);
    key_event(&mut ui, Key::Shift, 0x2A, true, false, SHIFT);
    key_event(&mut ui, Key::Shift, 0x36, true, false, SHIFT);
    // The window layer reports Shift still held: the other key is down.
    key_event(&mut ui, Key::Shift, 0x36, false, false, SHIFT);
    click(&mut ui, 15, 20);
    assert_eq!(content(&ui).selection(), range(0, 1));
}

#[test]
fn a_late_composition_update_after_focus_loss_ends_in_its_own_editor() {
    let mut ui = editor_ui("", |f| {
        column([
            text_editor(&f[0])
                .on_action(|a| Msg::Edit(0, a))
                .size(16.0)
                .into(),
            text_editor(&f[1])
                .on_action(|a| Msg::Edit(1, a))
                .size(16.0)
                .into(),
        ])
        .into()
    });
    click(&mut ui, 100, 20);
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "か".into(),
            cursor: None,
        },
    );
    ui.event(window::Event::Focused(false));
    ui.event(window::Event::Focused(true));
    // The input method kept the composition and goes on with it, then ends it after focus
    // moved to the other editor.
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "かき".into(),
            cursor: None,
        },
    );
    click(&mut ui, 100, 60);
    ime(&mut ui, ImeEvent::End);
    click(&mut ui, 100, 20);
    typed(&mut ui, "a");
    assert_eq!(ui.app().state[0].text(), "a");
}

#[test]
fn each_key_the_input_method_consumed_stays_its_own_until_released() {
    let mut ui = editor_ui("", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .into()
    });
    click(&mut ui, 100, 20);
    let none = Modifiers::default();
    ime(&mut ui, ImeEvent::Start);
    key_event(&mut ui, Key::ImeProcess, ENTER, true, false, none);
    // Another key, pressed and released while Enter is held.
    key_event(&mut ui, Key::ImeProcess, 0x1E, true, false, none);
    key_event(&mut ui, Key::ImeProcess, 0x1E, false, false, none);
    ime(&mut ui, ImeEvent::Commit("か".into()));
    ime(&mut ui, ImeEvent::End);
    key_event(&mut ui, Key::Enter, ENTER, true, true, none);
    assert_eq!(content(&ui).text(), "か");
    // A held letter key's repeats type nothing either, nor do the characters they make.
    ime(&mut ui, ImeEvent::Start);
    key_event(&mut ui, Key::ImeProcess, 0x02, true, false, none);
    ime(&mut ui, ImeEvent::Commit("候補".into()));
    ime(&mut ui, ImeEvent::End);
    key_event(&mut ui, Key::Character('1'), 0x02, true, true, none);
    ui.event(window::Event::Char('1'));
    key_event(&mut ui, Key::Character('1'), 0x02, false, false, none);
    assert_eq!(content(&ui).text(), "か候補");
    // Once released, the key types again.
    key_event(&mut ui, Key::Character('1'), 0x02, true, false, none);
    ui.event(window::Event::Char('1'));
    assert_eq!(content(&ui).text(), "か候補1");
    // A quick second tap the input method consumes before the first tap's release comes back:
    // that release is the first tap's, and the second tap's repeats stay the input method's.
    key_event(&mut ui, Key::ImeProcess, 0x02, true, false, none);
    key_event(&mut ui, Key::Character('1'), 0x02, false, false, none);
    key_event(&mut ui, Key::Character('1'), 0x02, true, true, none);
    ui.event(window::Event::Char('1'));
    assert_eq!(content(&ui).text(), "か候補1");
}

#[test]
fn a_cut_removes_nothing_once_its_selection_moved_to_the_same_text() {
    let mut ui = editor_ui("ABA", composer);
    click(&mut ui, 100, 20);
    ui.update(Msg::Edit(0, Action::Select(range(0, 1))));
    chord(&mut ui, Key::Character('x'), CTRL);
    ui.update(Msg::Edit(0, Action::Select(range(2, 3))));
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("A"));
    assert_eq!(content(&ui).text(), "ABA");
}

#[test]
fn a_double_click_where_directions_meet_selects_the_word_under_it() {
    // "abc" takes 0 to 24 px, the space to 28, and the Hebrew word, right to left, to 52: its
    // first letter is the rightmost.
    let mut ui = editor_ui("abc \u{5d0}\u{5d1}\u{5d2}", composer);
    click(&mut ui, 8 + 50, 20);
    click(&mut ui, 8 + 50, 20);
    assert_eq!(content(&ui).selection(), range(4, 10));
}

#[test]
fn an_app_edit_of_the_same_length_brings_the_caret_back_into_view() {
    let mut ui = editor_ui("1\n2\n3\n4\n5\n6", |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .max_height(88.0)
            .into()
    });
    assert_eq!(ui.layout_tree().scroll, 72);
    wheel(&mut ui, 100, 40, 10.0);
    assert_eq!(ui.layout_tree().scroll, 0);
    // The same length and the same caret, after the app replaced the text.
    ui.update(Msg::Edit(0, Action::SelectAll));
    ui.update(Msg::Edit(0, Action::Paste("a\nb\nc\nd\ne\nf".into())));
    assert_eq!(content(&ui).selection(), caret(11));
    assert_eq!(ui.layout_tree().scroll, 72);
}

#[test]
fn a_single_line_input_pastes_every_kind_of_line_break_as_a_space() {
    let mut ui = editor_ui("", single_line);
    click(&mut ui, 50, 20);
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("a\u{85}b\u{b}c\u{c}d\r\ne\rf".into()));
    assert_eq!(content(&ui).text(), "a b c d e f");
}

/// An editor with macOS's keys, its caret at `at`.
fn mac_ui(
    text: &str,
    at: usize,
    view: for<'a> fn(&'a Fields) -> Element<'a, Msg>,
) -> UserInterface<Harness<Fields>> {
    let mut ui = editor_ui(text, view);
    ui.set_keymap(Keymap::Mac);
    click(&mut ui, 50, 20);
    ui.update(Msg::Edit(0, Action::Select(caret(at))));
    ui
}

const COMMAND: Modifiers = Modifiers {
    shift: false,
    control: false,
    alt: false,
    logo: true,
};

const OPTION: Modifiers = Modifiers {
    shift: false,
    control: false,
    alt: true,
    logo: false,
};

/// Each press, and where it leaves the selection.
fn moves(ui: &mut UserInterface<Harness<Fields>>, steps: &[(Key, Modifiers, Selection)]) {
    for (i, &(key, modifiers, expected)) in steps.iter().enumerate() {
        chord(ui, key, modifiers);
        assert_eq!(content(ui).selection(), expected, "step {i}: {key:?}");
    }
}

fn with_shift(modifiers: Modifiers) -> Modifiers {
    Modifiers {
        shift: true,
        ..modifiers
    }
}

#[test]
fn macos_edits_with_command() {
    let mut ui = mac_ui("abc", 3, composer);
    for (letter, shift) in [('a', false), ('c', false), ('x', false), ('v', true)] {
        // Control is for other things, and Windows' older shortcuts are not there.
        let m = if shift { with_shift(CTRL) } else { CTRL };
        chord(&mut ui, Key::Character(letter), m);
    }
    chord(&mut ui, Key::Insert, SHIFT);
    assert_eq!(clipboard(&mut ui, true), None);
    ui.paste_with(|| panic!("nothing asked for the clipboard"));

    chord(&mut ui, Key::Character('a'), COMMAND);
    assert_eq!(content(&ui).selected_text(), "abc");
    chord(&mut ui, Key::Character('c'), COMMAND);
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("abc"));
    chord(&mut ui, Key::Character('x'), COMMAND);
    assert_eq!(clipboard(&mut ui, true).as_deref(), Some("abc"));
    assert_eq!(content(&ui).text(), "");
    chord(&mut ui, Key::Character('v'), COMMAND);
    ui.paste_with(|| Some("de".into()));
    let match_style = Modifiers {
        alt: true,
        ..with_shift(COMMAND)
    };
    chord(&mut ui, Key::Character('v'), match_style);
    ui.paste_with(|| Some("f".into()));
    assert_eq!(content(&ui).text(), "def");
    chord(&mut ui, Key::Character('z'), COMMAND);
    assert_eq!(content(&ui).text(), "de");
    chord(&mut ui, Key::Character('z'), with_shift(COMMAND));
    assert_eq!(content(&ui).text(), "def");
}

#[test]
fn macos_moves_by_word_with_option() {
    let mut ui = mac_ui("one two, three", 0, composer);
    moves(
        &mut ui,
        &[
            (Key::ArrowRight, OPTION, caret(3)),
            (Key::ArrowRight, OPTION, caret(7)),
            (Key::ArrowRight, with_shift(OPTION), range(7, 14)),
            (Key::ArrowLeft, with_shift(OPTION), range(7, 9)),
            (Key::ArrowLeft, OPTION, caret(4)),
        ],
    );
    chord(&mut ui, Key::Delete, OPTION);
    assert_eq!(content(&ui).text(), "one , three");
    chord(&mut ui, Key::Backspace, OPTION);
    assert_eq!(content(&ui).text(), ", three");
    chord(&mut ui, Key::Backspace, OPTION);
    assert_eq!(content(&ui).text(), ", three", "nothing before the caret");
}

#[test]
fn macos_moves_by_line_with_command() {
    let mut ui = mac_ui("abc\ndef", 5, composer);
    moves(
        &mut ui,
        &[
            (Key::ArrowRight, COMMAND, caret(7)),
            (Key::ArrowLeft, with_shift(COMMAND), range(7, 4)),
            (Key::ArrowUp, COMMAND, caret(0)),
            (Key::ArrowDown, with_shift(COMMAND), range(0, 7)),
        ],
    );
    ui.update(Msg::Edit(0, Action::Select(caret(6))));
    chord(&mut ui, Key::Backspace, COMMAND);
    assert_eq!(content(&ui).text(), "abc\nf");
    chord(&mut ui, Key::Backspace, COMMAND);
    assert_eq!(content(&ui).text(), "abcf", "the line break");
    chord(&mut ui, Key::Delete, COMMAND);
    assert_eq!(content(&ui).text(), "abc");
    // Left and right are on screen: the end of right-to-left text is on the left.
    let mut ui = mac_ui("\u{5d0}\u{5d1}\u{5d2}", 2, composer);
    moves(
        &mut ui,
        &[
            (Key::ArrowLeft, COMMAND, caret(6)),
            (Key::ArrowRight, COMMAND, caret(0)),
        ],
    );
}

#[test]
fn macos_lines_are_the_ones_on_screen() {
    // Ten characters wide: "one two " and "three".
    let mut ui = mac_ui("one two three\nx", 9, |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .width(98.0)
            .size(16.0)
            .into()
    });
    chord(&mut ui, Key::ArrowLeft, COMMAND);
    assert_eq!(content(&ui).selection(), caret(8));
    moves(
        &mut ui,
        &[
            (Key::Character('a'), CTRL, caret(0)),
            (Key::Character('e'), CTRL, caret(13)),
        ],
    );
    chord(&mut ui, Key::Backspace, COMMAND);
    assert_eq!(content(&ui).text(), "one two \nx");
}

#[test]
fn macos_has_the_keys_of_emacs() {
    let mut ui = mac_ui("ab\ncd\nef", 4, composer);
    let letter = |c| Key::Character(c);
    moves(
        &mut ui,
        &[
            (letter('a'), CTRL, caret(3)),
            (letter('a'), CTRL, caret(3)),
            (letter('e'), CTRL, caret(5)),
            (letter('b'), CTRL, caret(4)),
            (letter('f'), CTRL, caret(5)),
            (letter('p'), CTRL, caret(2)),
            (letter('n'), CTRL, caret(5)),
            (letter('b'), with_shift(CTRL), range(5, 4)),
            (letter('b'), CTRL, caret(4)),
            // Paragraphs, on from the end of one to the next.
            (Key::ArrowUp, OPTION, caret(3)),
            (Key::ArrowUp, OPTION, caret(0)),
            (Key::ArrowDown, OPTION, caret(2)),
            (Key::ArrowDown, with_shift(OPTION), range(2, 5)),
            (letter('f'), CTRL, caret(5)),
            (letter('b'), CTRL, caret(4)),
        ],
    );
    chord(&mut ui, letter('k'), CTRL);
    assert_eq!(content(&ui).text(), "ab\nc\nef");
    chord(&mut ui, letter('k'), CTRL);
    assert_eq!(content(&ui).text(), "ab\ncef", "the line break");
    chord(&mut ui, letter('k'), with_shift(CTRL));
    assert_eq!(content(&ui).text(), "ab\ncef", "not with Shift");
    chord(&mut ui, letter('h'), CTRL);
    chord(&mut ui, letter('d'), CTRL);
    assert_eq!(content(&ui).text(), "ab\nf");
}

#[test]
fn macos_scrolls_with_home_end_and_the_page_keys() {
    let mut ui = mac_ui("1\n2\n3\n4\n5\n6", 11, |f| {
        text_editor(&f[0])
            .on_action(|a| Msg::Edit(0, a))
            .size(16.0)
            .max_height(88.0)
            .into()
    });
    let none = Modifiers::default();
    for (key, scroll) in [
        (Key::Home, 0),
        (Key::End, 72),
        (Key::PageUp, 0),
        (Key::PageDown, 72),
    ] {
        chord(&mut ui, key, none);
        assert_eq!(ui.layout_tree().scroll, scroll, "{key:?}");
        assert_eq!(content(&ui).selection(), caret(11), "{key:?}");
    }
    chord(&mut ui, Key::Home, SHIFT);
    assert_eq!(content(&ui).selection(), range(11, 0));
    assert_eq!(ui.layout_tree().scroll, 0);
}

#[test]
fn macos_enters_and_single_lines() {
    let mut ui = mac_ui("a", 1, composer);
    chord(&mut ui, Key::Enter, OPTION);
    assert_eq!(content(&ui).text(), "a\n");
    chord(&mut ui, Key::Enter, COMMAND);
    assert!(!log(&ui).contains(&Msg::Send));
    chord(&mut ui, Key::Enter, Modifiers::default());
    assert!(log(&ui).contains(&Msg::Send));
    assert_eq!(content(&ui).text(), "a\n");
    let mut ui = mac_ui("abc", 1, single_line);
    moves(
        &mut ui,
        &[
            (Key::ArrowDown, Modifiers::default(), caret(3)),
            (Key::ArrowUp, SHIFT, range(3, 0)),
        ],
    );
}

/// A field for a secret, which is shown as it is while the second field holds text.
fn password(fields: &Fields) -> Element<'_, Msg> {
    text_input(&fields[0])
        .on_action(|a| Msg::Edit(0, a))
        .on_submit(Msg::Send)
        .reveal(!fields[1].is_empty())
        .width(200.0)
        .size(16.0)
        .into()
}

/// The field for a secret, focused, with `text` typed into it.
fn password_ui(text: &str) -> UserInterface<Harness<Fields>> {
    let app = Harness {
        state: [Content::secret(), Content::new()],
        view: password,
        update: apply,
        log: Vec::new(),
    };
    let mut ui = UserInterface::new(app, fonts(), (400, 300), 1.0);
    ui.set_clock(Instant::now());
    ui.set_keymap(Keymap::Pc);
    click(&mut ui, 100, 20);
    typed(&mut ui, text);
    ui
}

#[test]
fn a_secret_is_shown_as_dots_unless_it_is_revealed() {
    let mut ui = password_ui("şifre söz");
    assert_eq!(content(&ui).text(), "şifre söz");
    assert_eq!(shown(&mut ui), "•••••••••");
    key(&mut ui, Key::Enter, false);
    assert!(log(&ui).contains(&Msg::Send));
    ui.update(Msg::Edit(1, Action::Insert("x".into())));
    assert_eq!(shown(&mut ui), "şifre söz");
}

#[test]
fn a_secret_never_goes_to_the_clipboard() {
    let mut ui = password_ui("gizli");
    for reveal in [false, true] {
        if reveal {
            ui.update(Msg::Edit(1, Action::Insert("x".into())));
        }
        chord(&mut ui, Key::Character('a'), CTRL);
        assert_eq!(content(&ui).selected_text(), "gizli");
        chord(&mut ui, Key::Character('c'), CTRL);
        assert_eq!(clipboard(&mut ui, true), None);
        chord(&mut ui, Key::Character('x'), CTRL);
        assert_eq!(clipboard(&mut ui, true), None);
        chord(&mut ui, Key::Delete, SHIFT);
        assert_eq!(clipboard(&mut ui, true), None);
        ui.update(Msg::Edit(0, Action::SelectAll));
        ui.update(Msg::Edit(0, Action::Insert("gizli".into())));
    }
}

#[test]
fn a_password_is_pasted_without_the_line_break_after_it() {
    let mut ui = password_ui("");
    chord(&mut ui, Key::Character('v'), CTRL);
    ui.paste_with(|| Some("iki kelime\r\n".into()));
    assert_eq!(content(&ui).text(), "iki kelime");
    typed(&mut ui, "\u{2028}");
    assert_eq!(content(&ui).text(), "iki kelime");
}

#[test]
fn dots_do_not_tell_where_the_words_of_a_secret_are() {
    let mut ui = password_ui("bir iki üç");
    let end = "bir iki üç".len();
    let ctrl_shift = with_shift(CTRL);
    moves(
        &mut ui,
        &[
            (Key::ArrowLeft, CTRL, caret(0)),
            (Key::ArrowRight, Modifiers::default(), caret(1)),
            (Key::ArrowRight, CTRL, caret(end)),
            // A character of two bytes.
            (Key::ArrowLeft, Modifiers::default(), caret(end - 2)),
            (Key::ArrowLeft, ctrl_shift, range(end - 2, 0)),
            (Key::ArrowRight, Modifiers::default(), caret(end - 2)),
            (Key::Home, Modifiers::default(), caret(0)),
            (Key::End, SHIFT, range(0, end)),
            (Key::ArrowLeft, Modifiers::default(), caret(0)),
        ],
    );
    // A double click in the first word takes all of it, and so does a triple click.
    let mut ui = password_ui("bir iki üç");
    click(&mut ui, 12, 20);
    assert_ne!(content(&ui).selected_text(), "bir iki üç");
    click(&mut ui, 12, 20);
    assert_eq!(content(&ui).selected_text(), "bir iki üç");
    click(&mut ui, 12, 20);
    assert_eq!(content(&ui).selected_text(), "bir iki üç");
    // Neither do deletions by words.
    let mut ui = password_ui("bir iki üç");
    key(&mut ui, Key::ArrowLeft, false);
    chord(&mut ui, Key::Backspace, CTRL);
    assert_eq!(content(&ui).text(), "ç");
    let mut ui = password_ui("bir iki üç");
    key(&mut ui, Key::Home, false);
    key(&mut ui, Key::ArrowRight, false);
    chord(&mut ui, Key::Delete, CTRL);
    assert_eq!(content(&ui).text(), "b");
}

#[test]
fn a_click_on_a_dot_lands_beside_its_character() {
    let mut ui = password_ui("ğüşi");
    let dots = {
        let root = ui.layout_tree();
        let paragraph = root.children()[0].text().expect("the dots").clone();
        let x = |dots: usize| paragraph.layout().caret(Position::new(dots * 3)).x;
        [x(0), x(1), x(2), x(3)]
    };
    for (dots, x) in dots.into_iter().enumerate() {
        // Past the time in which clicks count together.
        ui.set_clock(Instant::now() + Duration::from_secs(dots as u64 + 10));
        click(&mut ui, 8 + x.round() as i32, 20);
        assert_eq!(content(&ui).selection(), caret(dots * 2));
    }
}

#[test]
fn an_input_method_takes_no_part_in_a_secret() {
    let mut ui = password_ui("a");
    assert!(ui.focused().is_some());
    assert!(!ui.ime_allowed());
    assert!(ui.is_secret_focused());
    ime(&mut ui, ImeEvent::Start);
    ime(
        &mut ui,
        ImeEvent::Preedit {
            text: "にほ".into(),
            cursor: None,
        },
    );
    assert_eq!(shown(&mut ui), "•");
    typed(&mut ui, "b");
    assert_eq!(content(&ui).text(), "ab", "keys are the field's");
    ui.update(Msg::Edit(1, Action::Insert("x".into())));
    assert!(!ui.ime_allowed(), "nor while it is shown");
    assert!(ui.is_secret_focused(), "it still is one");
}

#[test]
fn a_secret_that_is_hidden_again_leaves_the_text_cache() {
    let mut ui = password_ui("gizli");
    ui.layout_tree();
    assert!(!ui.has_text("gizli"));
    ui.update(Msg::Edit(1, Action::Insert("x".into())));
    ui.layout_tree();
    assert!(ui.has_text("gizli"));
    typed(&mut ui, "!");
    ui.layout_tree();
    assert!(ui.has_text("gizli!") && !ui.has_text("gizli"));
    ui.update(Msg::Edit(1, Action::Undo));
    ui.layout_tree();
    assert!(!ui.has_text("gizli!") && ui.has_text("••••••"));
}

#[test]
fn a_secret_leaves_the_text_cache_with_its_field_and_if_a_label_had_it_first() {
    let mut text = TextSystem::new(fonts());
    let style = TextStyle::default();
    for is_plain_first in [false, true] {
        text.begin_pass();
        if is_plain_first {
            text.paragraph("gizli", &style, 1.0, None);
        }
        text.secret_paragraph("gizli", &style, 1.0, None);
        text.end_pass();
        for _ in 0..2 {
            text.begin_pass();
            text.secret_paragraph("gizli", &style, 1.0, None);
            text.end_pass();
            assert!(text.has("gizli"));
        }
        text.begin_pass();
        text.end_pass();
        assert!(!text.has("gizli"), "{is_plain_first}");
    }
}

#[test]
fn a_secret_that_is_only_shown_leaves_the_text_cache_too() {
    type Shown = Option<&'static str>;
    let view = |shown: &Shown| {
        let lines = shown.iter().flat_map(|shown| {
            // Narrow, so that it is laid out more than once.
            let secret = widgets::text(*shown).secret().width(60.0);
            [secret.into(), widgets::text("label").into()]
        });
        widgets::column(lines).into()
    };
    let mut ui = ui_with(
        Some("bir gizli anahtar"),
        view,
        |shown, _| *shown = None,
        (400, 300),
        1.0,
    );
    for _ in 0..2 {
        ui.layout_tree();
        assert!(ui.has_text("bir gizli anahtar"));
    }
    ui.update(Msg::Add);
    ui.layout_tree();
    assert!(!ui.has_text("bir gizli anahtar") && ui.has_text("label"));
}

#[test]
fn macos_moves_among_the_dots_of_a_secret() {
    let mut ui = password_ui("bir iki üç");
    ui.set_keymap(Keymap::Mac);
    let end = "bir iki üç".len();
    moves(
        &mut ui,
        &[
            (Key::ArrowUp, Modifiers::default(), caret(0)),
            (Key::ArrowDown, Modifiers::default(), caret(end)),
            (Key::ArrowLeft, OPTION, caret(0)),
            (Key::ArrowRight, OPTION, caret(end)),
            (Key::ArrowLeft, COMMAND, caret(0)),
            (Key::ArrowRight, with_shift(COMMAND), range(0, end)),
        ],
    );
    ui.update(Msg::Edit(0, Action::Select(caret(5))));
    chord(&mut ui, Key::Backspace, OPTION);
    assert_eq!(content(&ui).text(), "ki üç");
}

/// Two fields. The second asks for the keys each time the counter, the first one's text length,
/// is new; it only works while that text does not begin with "x".
fn asking(fields: &Fields) -> Element<'_, Msg> {
    let text = fields[0].text();
    let second = text_input(&fields[1])
        .focus(text.len() as u64)
        .width(200.0)
        .size(16.0);
    let second = if text.starts_with('x') {
        second
    } else {
        second.on_action(|a| Msg::Edit(1, a))
    };
    let first = text_input(&fields[0])
        .on_action(|a| Msg::Edit(0, a))
        .width(200.0)
        .size(16.0);
    column([first.into(), second.into()]).into()
}

#[test]
fn a_field_takes_the_keys_when_shown_and_once_for_each_new_request() {
    let mut ui = editor_ui("", asking);
    assert!(ui.core_focus_visible());
    typed(&mut ui, "ab");
    assert_eq!(ui.app().state[1].text(), "ab");
    // It asked once: the user may go elsewhere, and nothing takes the keys back.
    click(&mut ui, 100, 20);
    ui.layout_tree();
    ui.layout_tree();
    let first = ui.focused();
    // With what is typed there the request is new.
    typed(&mut ui, "c");
    ui.layout_tree();
    assert_ne!(ui.focused(), first);
    typed(&mut ui, "d");
    assert_eq!(ui.app().state[0].text(), "c");
    assert!(ui.app().state[1].text().contains('d'));
}

#[test]
fn a_field_that_does_not_work_takes_the_keys_once_it_does() {
    let mut ui = editor_ui("x", asking);
    assert_eq!(ui.focused(), None);
    ui.update(Msg::Edit(0, Action::SelectAll));
    ui.update(Msg::Edit(0, Action::Insert("a".into())));
    ui.layout_tree();
    typed(&mut ui, "b");
    assert_eq!(ui.app().state[1].text(), "b");
}

/// Two groups of a field with a text above and below it, each 88 px tall, in a view of 100 px.
fn groups(fields: &Fields) -> Element<'_, Msg> {
    let group = |i: usize| {
        let field = text_input(&fields[i])
            .on_action(move |a| Msg::Edit(i, a))
            .width(200.0)
            .size(16.0);
        let line = || text("x").size(16.0).into();
        container(column([line(), field.into(), line()])).whole(true)
    };
    let space = || Element::from(container(text("")).height(100.0));
    scrollable(column([
        space(),
        group(0).into(),
        space(),
        group(1).into(),
        space(),
    ]))
    .height(100.0)
    .into()
}

#[test]
fn what_belongs_to_a_field_is_scrolled_into_view_with_it() {
    let mut ui = editor_ui("", groups);
    let mut scrolled = |back: bool| {
        key(&mut ui, Key::Tab, back);
        ui.layout_tree();
        ui.layout_tree().scroll
    };
    // The groups are at 100..188 and at 288..376. Coming from above, the group ends where the view
    // does, and coming from below it begins there, with 4 for the ring.
    assert_eq!(scrolled(false), 188 - 100 + 4);
    assert_eq!(scrolled(false), 376 - 100 + 4);
    assert_eq!(scrolled(true), 100 - 4);
}
