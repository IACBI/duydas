//! When the logo moves, and what the user can choose for it.

use std::time::{Duration, Instant};

use super::super::super::logo::{Look, Movement, Shape, Tint};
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

/// A window that is small scrolls, and the logo may be above what is seen of it.
#[test]
fn the_logo_needs_no_frames_while_it_is_out_of_view() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], (480, 320), 1.0);
    hear(&mut ui, Event::SignedOut(None));
    assert!(moves(&mut ui));
    ui.event(WindowEvent::PointerMoved { x: 240, y: 160 });
    let mut wheel = |dy| {
        ui.event(WindowEvent::Wheel {
            dx: 0.0,
            dy,
            x: 240,
            y: 160,
        });
        moves(&mut ui)
    };
    assert!(!wheel(-10.0), "above the window");
    assert!(wheel(10.0), "there again");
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
