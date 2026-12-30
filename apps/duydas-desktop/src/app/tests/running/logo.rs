//! When the logo moves, and what the user can choose for it.

use std::time::{Duration, Instant};

use duydas_render::{Canvas, Color, Renderer};
use duydas_toolkit as toolkit;
use duydas_toolkit::UserInterface;
use duydas_toolkit::widgets::{column, container, scrollable, text};

use super::super::super::logo::{Look, Movement, Shape, Tint, logo};
use super::*;

/// Draws until nothing moves any more.
fn comes_to_rest(ui: &mut Ui) {
    let start = Instant::now();
    while ui.next_frame().is_some() {
        assert!(start.elapsed() < Duration::from_secs(10), "it goes on");
        std::thread::sleep(Duration::from_millis(5));
        draw(ui);
    }
}

fn moves(ui: &mut Ui) -> bool {
    draw(ui);
    ui.next_frame().is_some()
}

#[test]
fn the_logo_moves_until_there_is_a_connection_and_then_only_for_the_pointer() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    assert!(moves(&mut ui), "while the last session is read");
    hear(&mut ui, Event::SignedIn(account()));
    assert!(moves(&mut ui), "while it connects");
    hear(&mut ui, online());
    comes_to_rest(&mut ui);
    assert!(!moves(&mut ui));

    // It is at the top of the side panel, at its left.
    ui.event(WindowEvent::PointerMoved { x: 30, y: 26 });
    assert!(moves(&mut ui), "under the pointer");
    // Its other shape is only for who is at the window.
    let drawn = |ui: &mut Ui| {
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        format!("{scene:?}")
    };
    ui.event(WindowEvent::Focused(false));
    comes_to_rest(&mut ui);
    let with_pointer = drawn(&mut ui);
    ui.event(WindowEvent::PointerLeft);
    comes_to_rest(&mut ui);
    assert!(with_pointer == drawn(&mut ui));
    ui.event(WindowEvent::PointerMoved { x: 30, y: 26 });
    ui.event(WindowEvent::Focused(true));
    assert!(moves(&mut ui));
    ui.event(WindowEvent::PointerLeft);
    comes_to_rest(&mut ui);
}

/// Nothing but the logo above something that is as high as the window.
struct Alone;

impl toolkit::App for Alone {
    type Message = ();

    fn update(&mut self, (): (), _cx: &mut toolkit::AppCx<'_, ()>) {}

    fn view(&self) -> toolkit::Element<'_, ()> {
        let logo = logo(Look::default(), toolkit::Theme::DARK, 96.0).moves(true);
        scrollable(column([
            logo.into(),
            container(text("")).height(320.0).into(),
        ]))
        .into()
    }
}

#[test]
fn the_logo_needs_no_frames_while_it_is_out_of_view() {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    let fonts = Fonts::new(vec![font], Vec::new());
    let mut ui = UserInterface::new(Alone, fonts, (480, 320), 1.0);
    let mut moves = |event: Option<WindowEvent>| {
        event.into_iter().for_each(|it| ui.event(it));
        ui.draw(&mut Scene::new());
        ui.next_frame().is_some()
    };
    assert!(moves(None));
    let wheel = |dy| WindowEvent::Wheel {
        dx: 0.0,
        dy,
        x: 240,
        y: 160,
    };
    moves(Some(WindowEvent::PointerMoved { x: 240, y: 160 }));
    assert!(!moves(Some(wheel(-10.0))), "above the window");
    assert!(moves(Some(wheel(10.0))), "there again");
}

fn pixels(ui: &mut Ui) -> Vec<u32> {
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    let (width, height) = SIZES[0];
    let mut canvas = Canvas::new(width, height, Color::BLACK).expect("a size");
    Renderer::new().render(&mut scene, &mut canvas, ui.background());
    canvas.pixels().to_vec()
}

/// How far from now the next frame is wanted.
fn wait(ui: &mut Ui) -> Option<Duration> {
    draw(ui);
    let next = ui.next_frame()?;
    Some(next.saturating_duration_since(Instant::now()))
}

/// Nothing of the screen for signing in moves for someone who is somewhere else.
#[test]
fn signing_in_needs_no_frames_while_the_user_is_elsewhere() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedOut(None));
    assert!(wait(&mut ui).is_some());
    ui.event(WindowEvent::Focused(false));
    comes_to_rest(&mut ui);
    let still = pixels(&mut ui);
    ui.event(WindowEvent::PointerMoved { x: 40, y: 200 });
    assert!(still == pixels(&mut ui), "not for the pointer either");
    assert_eq!(ui.next_frame(), None);
    // Those that had turned to the pointer have turned back.
    ui.event(WindowEvent::Focused(true));
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(30));
        draw(&mut ui);
    }
    assert!(still != pixels(&mut ui));
    ui.event(WindowEvent::Focused(false));
    comes_to_rest(&mut ui);
    assert!(still == pixels(&mut ui), "as before");
    ui.event(WindowEvent::Focused(true));
    assert!(wait(&mut ui).is_some());
}

/// What is typed is heard from its field, which is deep in the form.
#[test]
fn what_is_typed_is_a_sound_from_its_field() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedOut(None));
    let typed = |ui: &Ui| match &ui.app().screen {
        Screen::SignIn(form) => form.typed(),
        _ => unreachable!("the form is there"),
    };
    let edit = |ui: &mut Ui, action| {
        ui.update(Message::SignIn(sign_in::Message::Edit(Field::Name, action)));
        typed(ui)
    };
    let before = typed(&ui);
    assert_eq!(edit(&mut ui, Action::Undo), before);
    assert_eq!(edit(&mut ui, Action::Insert("a".to_owned())), before + 1);
    assert_eq!(edit(&mut ui, Action::SelectAll), before + 1);
}

#[test]
fn how_the_logo_looks_is_kept() {
    let (mut ui, commands) = at(Page::Settings);
    let look = Look {
        shape: Shape::Line,
        tint: Tint::Olive,
        movement: Some(Movement::Drops),
    };
    commands.try_iter().count();
    ui.update(Message::Logo(look));
    draw(&mut ui);
    let kept = Kept {
        logo: look,
        ..Kept::default()
    };
    let told = commands.try_iter().last();
    assert!(
        matches!(&told, Some(Command::Keep(it)) if *it == kept),
        "{told:?}"
    );
    let tree = tree(&mut ui);
    let mut found = Vec::new();
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        found.push(node.value.clone().unwrap_or_default());
        ids.extend(tree.children(id));
    }
    for key in [
        Key::LogoShapeLine,
        Key::LogoColorOlive,
        Key::LogoMovementDrops,
    ] {
        assert!(found.contains(&words(key)), "{key:?} in {found:?}");
    }
}
