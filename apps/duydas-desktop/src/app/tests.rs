//! The app without a window, on a font of boxes.

use std::sync::mpsc::{Receiver, channel};

use duydas_client::secret::Secret;
use duydas_render::Scene;
use duydas_sys::access::{self, Node, NodeId};
use duydas_sys::window::{
    Cursor, Event as WindowEvent, ImeEvent, Key as KeyName, KeyEvent, Modifiers, PointerButton,
};
use duydas_text::font::Font;
use duydas_text::testing::boxes;
use duydas_toolkit::{App as _, Fonts, UserInterface};

use super::sign_in::Field;
use super::*;

/// What the settings ask for at the start, and the least the user can resize the window to.
const SIZES: [(u32, u32); 2] = [(1100, 720), (640, 480)];

type Ui = UserInterface<App>;

/// The app as it starts, and what it asks the thread with the session.
fn open(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    let fonts = Fonts::new(vec![font], Vec::new());
    let (sender, commands) = channel();
    let connect: Connect = Box::new(|_| Some(sender));
    let app = App::new(Localizer::new(locale), connect, None);
    let mut ui = Ui::new(app, fonts, size, scale);
    ui.set_language(locale.tag());
    draw(&mut ui);
    assert!(matches!(commands.try_recv(), Ok(Command::Resume)));
    (ui, commands)
}

/// The app after someone signed in.
fn start(locale: UiLocale, size: (u32, u32), scale: f32) -> Ui {
    let (mut ui, _) = open(locale, size, scale);
    hear(&mut ui, Event::SignedIn(account()));
    ui
}

fn account() -> Account {
    Account {
        name: "ada".to_owned(),
        server: "https://chat.example.org".to_owned(),
        is_kept: true,
    }
}

fn hear(ui: &mut Ui, event: Event) {
    ui.update(Message::Backend(event));
    draw(ui);
}

fn draw(ui: &mut Ui) {
    ui.draw(&mut Scene::new());
}

fn move_to(ui: &mut Ui, (x, y): (i32, i32)) {
    ui.event(WindowEvent::PointerMoved { x, y });
}

fn click(ui: &mut Ui, (x, y): (i32, i32)) {
    move_to(ui, (x, y));
    for pressed in [true, false] {
        ui.event(WindowEvent::PointerButton {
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
        ui.event(WindowEvent::Key(KeyEvent {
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
        ui.event(WindowEvent::Char(c));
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
    ui.event(WindowEvent::Ime(ImeEvent::Start));
    ui.event(WindowEvent::Ime(ImeEvent::Preedit {
        text: "にほん".into(),
        cursor: None,
    }));
    press(&mut ui, KeyName::ImeProcess, false);
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&ui).is_empty());
    ui.event(WindowEvent::Ime(ImeEvent::Commit("日本".into())));
    ui.event(WindowEvent::Ime(ImeEvent::End));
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
    // The lowest of what can be clicked in the sidebar.
    let picker = find(&mut ui, Cursor::Pointer, (0..720).rev().map(|y| (60, y)));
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
        ui.event(WindowEvent::ColorSchemeChanged(scheme));
        assert_eq!(ui.app().theme(), theme, "{scheme:?}");
    }
}

fn form(ui: &Ui) -> &Form {
    match &ui.app().screen {
        Screen::SignIn(form) => form,
        _ => panic!("not signing in"),
    }
}

/// What the app says is wrong, in English.
fn trouble(ui: &Ui) -> Option<String> {
    form(ui).trouble(&Localizer::new(UiLocale::SHIPPED[0]))
}

fn say(key: Key) -> Option<String> {
    Some(Localizer::new(UiLocale::SHIPPED[0]).tr(key))
}

fn tab(ui: &mut Ui) {
    press(ui, KeyName::Tab, false);
}

/// The screen for signing in, with the address and the name typed into it.
fn signing_in(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = open(locale, size, scale);
    hear(&mut ui, Event::SignedOut(None));
    // The first field has the keys already.
    type_text(&mut ui, "chat.example.org");
    tab(&mut ui);
    type_text(&mut ui, " Ada ");
    tab(&mut ui);
    (ui, commands)
}

#[test]
fn someone_signs_in_with_the_keyboard_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let (mut ui, commands) = signing_in(locale, size, scale);
            type_text(&mut ui, "geheim");
            press(&mut ui, KeyName::Enter, false);
            let Ok(Command::SignIn(wanted)) = commands.try_recv() else {
                panic!("{locale:?} {size:?}: {:?}", trouble(&ui));
            };
            assert_eq!(wanted.address.to_string(), "https://chat.example.org");
            assert_eq!(wanted.name, "ada");
            assert!(wanted.password == Secret::new("geheim".to_owned()));
            assert!(!wanted.is_new && !wanted.interrupt.is_stopped());
            hear(&mut ui, Event::SignedIn(account()));
            assert!(matches!(ui.app().screen, Screen::Conversation(_)));
        }
    }
}

#[test]
fn what_is_wrong_in_the_form_is_said_where_it_is_corrected() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedOut(None));
    let submit = |ui: &mut Ui| {
        ui.take_announcements();
        press(ui, KeyName::Enter, false);
        let trouble = trouble(ui);
        let said = trouble.clone().or(say(Key::SigningIn));
        assert_eq!(ui.take_announcements(), Vec::from_iter(said));
        trouble
    };
    assert_eq!(submit(&mut ui), say(Key::AddressMissing));
    type_text(&mut ui, "chat.example.org/x");
    assert_eq!(submit(&mut ui), say(Key::AddressWrong));
    press(&mut ui, KeyName::Backspace, false);
    press(&mut ui, KeyName::Backspace, false);
    // The field with what is wrong has the keys each time.
    assert_eq!(submit(&mut ui), say(Key::UserNameWrong));
    type_text(&mut ui, "ada");
    assert_eq!(submit(&mut ui), say(Key::PasswordMissing));
    type_text(&mut ui, "kısa");
    ui.update(Message::SignIn(sign_in::Message::New(true)));
    let short = submit(&mut ui).expect("it is too short");
    assert!(short.contains("15"), "{short}");
    assert!(commands.try_recv().is_err(), "nothing was asked");
    type_text(&mut ui, " bir parola değil");
    assert_eq!(submit(&mut ui), None);
    match commands.try_recv() {
        Ok(Command::SignIn(wanted)) => assert!(wanted.is_new),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_wait_for_the_server_can_be_ended() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    let Ok(Command::SignIn(wanted)) = commands.try_recv() else {
        panic!("not sent");
    };
    // Neither what is typed nor another Enter does anything meanwhile.
    type_text(&mut ui, "x");
    ui.update(Message::SignIn(sign_in::Message::Submit));
    assert!(commands.try_recv().is_err());
    // The only button that works is the one that ends it.
    tab(&mut ui);
    tab(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    assert!(wanted.interrupt.is_stopped());
    // It shows that it was pressed, as the answer may take a moment.
    assert!(in_tree(&mut ui, &say(Key::Cancel).expect("words")).disabled);
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);
    // The keys are where they were, and so is what was typed.
    type_text(&mut ui, "2");
    press(&mut ui, KeyName::Enter, false);
    match commands.try_recv() {
        Ok(Command::SignIn(wanted)) => {
            assert!(wanted.password == Secret::new("geheim2".to_owned()));
            assert!(!wanted.interrupt.is_stopped());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_that_nobody_waits_for_signs_nobody_in() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);

    // If it was for a new account, that is there now.
    ui.update(Message::SignIn(sign_in::Message::New(true)));
    type_text(&mut ui, " ve daha uzun");
    ui.update(Message::SignIn(sign_in::Message::Submit));
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), say(Key::ErrorMayHaveAccount));

    // That session took the place of the old one, so there is no old one to try again.
    hear(&mut ui, Event::SignedOut(Some(Problem::StoreClosed)));
    ui.update(Message::SignIn(sign_in::Message::New(false)));
    ui.update(Message::SignIn(sign_in::Message::Submit));
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);
}

/// The thread with the session ends at once if another app runs, and tells that itself.
#[test]
fn a_thread_that_is_over_is_no_problem_of_its_own() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    drop(commands);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(trouble(&ui), None);
    hear(&mut ui, Event::RunsAlready);
    assert!(matches!(ui.app().screen, Screen::AlreadyOpen));
}

/// What is wrong is in view in the smallest window too, wherever the user was before.
#[test]
fn what_is_wrong_is_in_view() {
    for problem in [
        Problem::NotTrusted,
        Problem::NameTaken,
        Problem::Unauthorized,
        Problem::ServerFailed,
        Problem::StoreClosed,
    ] {
        for is_new in [false, true] {
            // The part of the text that shows, and all of it in a window with room.
            let [shown, all] = [SIZES[1], (SIZES[1].0, 3000)].map(|size| {
                let (mut ui, _commands) = signing_in(UiLocale::SHIPPED[0], size, 1.0);
                ui.update(Message::SignIn(sign_in::Message::New(is_new)));
                hear(&mut ui, Event::SignedOut(Some(problem)));
                draw(&mut ui);
                let said = trouble(&ui).expect("words");
                let node = in_tree(&mut ui, &said);
                (!node.offscreen).then_some(node.bounds.height)
            });
            assert!(all.is_some_and(|height| height > 0));
            assert_eq!(shown, all, "{problem:?} {is_new}");
        }
    }
}

/// What has these words, as a screen reader sees it.
fn in_tree(ui: &mut Ui, name: &str) -> Node {
    ui.event(WindowEvent::Access(access::Event::Activated));
    ui.draw(&mut Scene::new());
    let tree = ui.take_access_tree().expect("a tree");
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        if node.name == name {
            return node.clone();
        }
        ids.extend(tree.children(id));
    }
    panic!("not in the tree: {name}");
}

#[test]
fn what_the_store_did_not_do_can_be_tried_again() {
    for (problem, key) in [
        (Problem::StoreClosed, Key::ErrorStoreClosed),
        (Problem::NotForgotten, Key::ErrorNotForgotten),
    ] {
        let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        hear(&mut ui, Event::SignedOut(Some(problem)));
        assert_eq!(trouble(&ui), say(key));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        let asked = commands.try_recv().expect("asked");
        match problem {
            Problem::StoreClosed => assert!(matches!(asked, Command::Resume)),
            _ => assert!(matches!(asked, Command::Forget)),
        }
        // Nothing overtakes the answer.
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        ui.update(Message::SignIn(sign_in::Message::Submit));
        assert!(commands.try_recv().is_err());
        // Nothing else can be asked meanwhile.
        assert!(in_tree(&mut ui, &say(Key::TryAgain).expect("words")).disabled);
        // It did not work, and whatever else the user does here, they can still try again.
        hear(&mut ui, Event::SignedOut(Some(problem)));
        ui.update(Message::SignIn(sign_in::Message::New(true)));
        ui.update(Message::SignIn(sign_in::Message::Submit));
        assert_eq!(trouble(&ui), say(Key::AddressMissing));
        hear(&mut ui, Event::SignedOut(Some(Problem::Unreachable)));
        assert_eq!(trouble(&ui), say(Key::ErrorUnreachable));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        commands.try_recv().expect("asked once more");
        // Something else is wrong now, which does not mean that the store did it.
        hear(&mut ui, Event::SignedOut(Some(Problem::System)));
        assert_eq!(trouble(&ui), say(Key::ErrorSystem));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        commands.try_recv().expect("asked a third time");
        // Now it did, and there is nothing left to try.
        hear(&mut ui, Event::SignedOut(None));
        assert_eq!(trouble(&ui), None);
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn signing_out_leaves_nothing_on_the_screen() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    focus_composer(&mut ui, (1100, 720));
    type_text(&mut ui, "one");
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "taslak");
    ui.update(Message::SignOut);
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    draw(&mut ui);
    assert!(matches!(ui.app().screen, Screen::SigningOut));
    hear(&mut ui, Event::SignedOut(None));
    assert!(ui.app().sent.is_empty());
    assert_eq!(ui.app().composer.text(), "");
}

#[test]
fn a_second_app_only_says_that_there_is_one() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::RunsAlready);
    let heading = say(Key::AlreadyOpenHeading).expect("a text");
    assert_eq!(ui.take_announcements(), [heading]);
    // The button closes it.
    tab(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    assert!(ui.take_exit());
    assert!(commands.try_recv().is_err());
}

/// Every reason is said in every language, and where the user can correct something, the keys go
/// there.
#[test]
fn every_problem_has_words() {
    let problems = [
        (Problem::Unauthorized, Some(Field::Password)),
        (Problem::NameTaken, Some(Field::Name)),
        (Problem::SignUpClosed, None),
        (Problem::TooMany(None), None),
        (Problem::TooMany(Some(30)), None),
        (Problem::AppTooOld, None),
        (Problem::ServerTooOld, None),
        (Problem::ServerFailed, None),
        (Problem::MayHaveAccount, None),
        (Problem::NotDuydas, Some(Field::Address)),
        (Problem::Unreachable, Some(Field::Address)),
        (Problem::NotTrusted, Some(Field::Address)),
        (Problem::NoAnswer, None),
        (Problem::StoreClosed, None),
        (Problem::NotForgotten, None),
        (Problem::System, None),
    ];
    let (mut ui, _commands) = signing_in(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    let mut said = Vec::new();
    for (problem, field) in problems {
        // A new form, as what the store did not do would stay in this one.
        ui.update(Message::SignOut);
        ui.update(Message::SignIn(sign_in::Message::New(true)));
        hear(&mut ui, Event::SignedOut(Some(problem)));
        said.push(trouble(&ui).expect("words"));
        if let Some(field) = field {
            assert_eq!(form(&ui).focused(), field, "{problem:?}");
        }
    }
    let count = said.len();
    said.sort();
    said.dedup();
    assert_eq!(said.len(), count, "each has its own");
    assert!(said.iter().any(|text| text.contains("30")));
}
