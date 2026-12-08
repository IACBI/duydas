//! The app without a window, on a font of boxes.

use duydas_render::Scene;
use duydas_sys::window::{
    Cursor, Event, ImeEvent, Key as KeyName, KeyEvent, Modifiers, PointerButton,
};
use duydas_text::font::Font;
use duydas_text::testing::boxes;
use duydas_toolkit::{App as _, Fonts, UserInterface};

use super::*;

/// What the settings ask for at the start, and the least the user can resize the window to.
const SIZES: [(u32, u32); 2] = [(1100, 720), (640, 480)];

type Ui = UserInterface<App>;

fn start(locale: UiLocale, size: (u32, u32), scale: f32) -> Ui {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    let fonts = Fonts::new(vec![font], Vec::new());
    let mut ui = Ui::new(App::new(Localizer::new(locale), None), fonts, size, scale);
    ui.set_language(locale.tag());
    draw(&mut ui);
    ui
}

fn draw(ui: &mut Ui) {
    ui.draw(&mut Scene::new());
}

fn move_to(ui: &mut Ui, (x, y): (i32, i32)) {
    ui.event(Event::PointerMoved { x, y });
}

fn click(ui: &mut Ui, (x, y): (i32, i32)) {
    move_to(ui, (x, y));
    for pressed in [true, false] {
        ui.event(Event::PointerButton {
            button: PointerButton::Left,
            pressed,
            x,
            y,
        });
    }
    draw(ui);
}

/// The first point, of these, where the pointer has this cursor.
fn find(ui: &mut Ui, cursor: Cursor, points: impl IntoIterator<Item = (i32, i32)>) -> (i32, i32) {
    let found = points.into_iter().find(|&point| {
        move_to(ui, point);
        ui.cursor() == cursor
    });
    found.unwrap_or_else(|| panic!("no {cursor:?}"))
}

fn press(ui: &mut Ui, key: KeyName, shift: bool) {
    for pressed in [true, false] {
        ui.event(Event::Key(KeyEvent {
            key,
            scancode: 28,
            pressed,
            repeat: false,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
        }));
    }
    draw(ui);
}

fn type_text(ui: &mut Ui, text: &str) {
    for c in text.chars() {
        ui.event(Event::Char(c));
    }
    draw(ui);
}

/// Clicks into the composer, at the bottom of the window.
fn focus_composer(ui: &mut Ui, (_, height): (i32, i32)) {
    let point = find(ui, Cursor::Text, (0..height).rev().map(|y| (400, y)));
    click(ui, point);
    assert!(ui.ime_allowed(), "the composer has focus");
}

fn sent(ui: &Ui) -> Vec<&str> {
    ui.app().sent.iter().map(|s| s.body.as_str()).collect()
}

#[test]
fn messages_are_sent_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let mut ui = start(locale, size, scale);
            let (width, height) = (size.0 as i32, size.1 as i32);
            let x = if scale > 1.0 { 900 } else { 400 };
            let composer = find(&mut ui, Cursor::Text, (0..height).rev().map(|y| (x, y)));
            click(&mut ui, composer);
            type_text(&mut ui, "Merhaba, ｄünya 世界 😀");
            press(&mut ui, KeyName::Enter, false);
            assert_eq!(
                sent(&ui),
                ["Merhaba, ｄünya 世界 😀"],
                "{locale:?} {size:?}"
            );
            assert_eq!(ui.app().composer.text(), "", "{locale:?} {size:?}");
            // The button is to the right of the composer.
            type_text(&mut ui, "ikinci");
            let send = find(
                &mut ui,
                Cursor::Pointer,
                (0..width).rev().map(|x| (x, composer.1)),
            );
            click(&mut ui, send);
            assert_eq!(sent(&ui).len(), 2, "{locale:?} {size:?}");
        }
    }
}

#[test]
fn blank_messages_are_not_sent() {
    let mut ui = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    focus_composer(&mut ui, (1100, 720));
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "   ");
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&ui).is_empty());
    type_text(&mut ui, "x ");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(
        sent(&ui),
        ["   x"],
        "indented as typed, without the end's spaces"
    );
}

#[test]
fn enter_with_shift_starts_a_line_and_enter_while_composing_sends_nothing() {
    let mut ui = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    focus_composer(&mut ui, (1100, 720));
    type_text(&mut ui, "a");
    press(&mut ui, KeyName::Enter, true);
    ui.event(Event::Ime(ImeEvent::Start));
    ui.event(Event::Ime(ImeEvent::Preedit {
        text: "にほん".into(),
        cursor: None,
    }));
    press(&mut ui, KeyName::ImeProcess, false);
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&ui).is_empty());
    ui.event(Event::Ime(ImeEvent::Commit("日本".into())));
    ui.event(Event::Ime(ImeEvent::End));
    draw(&mut ui);
    assert_eq!(ui.app().composer.text(), "a\n日本");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&ui), ["a\n日本"]);
}

#[test]
fn the_language_changes_at_once_and_keeps_the_draft() {
    let mut ui = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    focus_composer(&mut ui, (1100, 720));
    type_text(&mut ui, "taslak");
    let picker = find(&mut ui, Cursor::Pointer, (0..720).map(|y| (60, y)));
    click(&mut ui, picker);
    press(&mut ui, KeyName::ArrowDown, false);
    press(&mut ui, KeyName::Enter, false);
    let app = ui.app();
    assert_eq!(app.l10n.ui_locale(), app.languages[1].0);
    assert_eq!(app.composer.text(), "taslak");
    assert_eq!(ui.take_title(), Some(ui.app().l10n.tr(Key::AppName)));
}

#[test]
fn the_theme_follows_the_system() {
    let mut ui = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    assert_eq!(ui.app().theme(), Theme::DARK);
    for (scheme, theme) in [
        (Some(ColorScheme::Light), Theme::LIGHT),
        (None, Theme::DARK),
        (Some(ColorScheme::Light), Theme::LIGHT),
        (Some(ColorScheme::Dark), Theme::DARK),
    ] {
        ui.event(Event::ColorSchemeChanged(scheme));
        assert_eq!(ui.app().theme(), theme, "{scheme:?}");
    }
}
