//! A finger on a touch screen.

use std::time::{Duration, Instant};

use duydas_render::Scene;
use duydas_sys::window::{self, Key, TouchPhase};

use super::{Harness, Msg, Seen, key, label, log, quiet_row, seen, ui};
use crate::widgets::{button, column, scrollable, text_input};
use crate::*;

type Ui<S> = UserInterface<Harness<S>>;

fn finger_at<S>(ui: &mut Ui<S>, phase: TouchPhase, x: i32, y: i32, time: u32) {
    ui.event(window::Event::Touch { phase, x, y, time });
}

fn finger<S>(ui: &mut Ui<S>, phase: TouchPhase, x: i32, y: i32) {
    finger_at(ui, phase, x, y, 100);
}

fn tap<S>(ui: &mut Ui<S>, x: i32, y: i32) {
    finger(ui, TouchPhase::Down, x, y);
    finger(ui, TouchPhase::Up, x, y);
    ui.draw(&mut Scene::new());
}

/// Thirty buttons, 40 high each, and room for some of them.
fn buttons() -> (Ui<()>, Instant) {
    let mut ui = ui((), |()| {
        let one = |n| {
            let button = button(label("ab")).width(100.0).height(40.0);
            button.on_press(Msg::Press(n)).into()
        };
        scrollable(column((0..30).map(one)).spacing(0.0))
            .height(200.0)
            .into()
    });
    let now = Instant::now();
    ui.set_clock(now);
    ui.be_smooth();
    ui.draw(&mut Scene::new());
    (ui, now)
}

/// Up by 10 every 10 ms, from 150 to 50.
fn swipe(ui: &mut Ui<()>, now: &mut Instant) {
    finger_at(ui, TouchPhase::Down, 50, 150, 0);
    for (time, y) in (10..=100).step_by(10).zip((50..=140).rev().step_by(10)) {
        *now += Duration::from_millis(10);
        ui.set_clock(*now);
        finger_at(ui, TouchPhase::Moved, 50, y, time);
        ui.draw(&mut Scene::new());
    }
}

#[test]
fn the_content_goes_with_the_finger_and_nothing_is_pressed() {
    let (mut ui, mut now) = buttons();
    swipe(&mut ui, &mut now);
    assert_eq!(ui.layout_tree().offset, 100.0);
    // It rested, so nothing goes on.
    finger_at(&mut ui, TouchPhase::Up, 50, 50, 300);
    ui.draw(&mut Scene::new());
    assert_eq!((ui.layout_tree().offset, ui.next_frame()), (100.0, None));
    assert_eq!(log(&ui), []);
    // Another one that comes meanwhile, or is never told to begin, changes nothing.
    finger(&mut ui, TouchPhase::Moved, 50, 10);
    finger(&mut ui, TouchPhase::Up, 50, 10);
    assert_eq!((ui.layout_tree().offset, log(&ui).len()), (100.0, 0));
}

#[test]
fn a_swipe_goes_on_and_a_touch_stops_it() {
    let (mut ui, mut now) = buttons();
    swipe(&mut ui, &mut now);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    let mut offsets = vec![ui.layout_tree().offset];
    for _ in 0..5 {
        ui.draw(&mut Scene::new());
        now = ui.next_frame().expect("another frame");
        ui.set_clock(now);
        ui.draw(&mut Scene::new());
        offsets.push(ui.layout_tree().offset);
    }
    let steps: Vec<_> = offsets.windows(2).map(|it| it[1] - it[0]).collect();
    assert!(steps.iter().all(|it| *it > 5.0 && *it < 20.0), "{steps:?}");
    assert!(steps.first() > steps.last(), "{steps:?}");
    // What is under the finger by then is not pressed.
    tap(&mut ui, 50, 50);
    let offset = ui.layout_tree().offset;
    assert_eq!((ui.next_frame(), log(&ui).len()), (None, 0));
    tap(&mut ui, 50, 50);
    assert_eq!(log(&ui).len(), 1);
    assert_eq!(ui.layout_tree().offset, offset);
}

#[test]
fn a_swipe_ends_by_itself_and_a_key_drops_the_rest() {
    let (mut ui, mut now) = buttons();
    swipe(&mut ui, &mut now);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    let mut frames = 0;
    ui.draw(&mut Scene::new());
    while let Some(next) = ui.next_frame() {
        ui.set_clock(next);
        ui.draw(&mut Scene::new());
        frames += 1;
        assert!(frames < 300, "it never rests");
    }
    let end = ui.layout_tree().offset;
    // 1000 pixels per second, for about a third of a second.
    assert!((400.0..460.0).contains(&end), "{end}");

    let (mut ui, mut now) = buttons();
    swipe(&mut ui, &mut now);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    key(&mut ui, Key::Shift, false);
    ui.draw(&mut Scene::new());
    assert_eq!((ui.layout_tree().offset, ui.next_frame()), (100.0, None));
    // Nothing goes on where nothing may move by itself.
    let (mut ui, mut now) = buttons();
    ui.set_motion_welcome(false);
    swipe(&mut ui, &mut now);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    ui.draw(&mut Scene::new());
    assert_eq!((ui.layout_tree().offset, ui.next_frame()), (100.0, None));
}

#[test]
fn what_comes_after_a_swipe_begins_where_that_ends() {
    let swiped = || {
        let (mut ui, mut now) = buttons();
        swipe(&mut ui, &mut now);
        finger(&mut ui, TouchPhase::Up, 50, 50);
        (ui, now)
    };
    let rest = |ui: &mut Ui<()>| {
        ui.draw(&mut Scene::new());
        while let Some(next) = ui.next_frame() {
            ui.set_clock(next);
            ui.draw(&mut Scene::new());
        }
        ui.layout_tree().offset
    };
    let (mut ui, _) = swiped();
    super::wheel(&mut ui, 50, 50, -1.0);
    assert!((rest(&mut ui) - 148.0).abs() < 1e-3);
    // The charger is pulled out.
    let (mut ui, now) = swiped();
    ui.set_motion_welcome(false);
    ui.set_clock(now + Duration::from_millis(50));
    assert_eq!(rest(&mut ui), 100.0);
}

#[test]
fn a_finger_that_is_taken_away_presses_nothing() {
    let (mut ui, _) = buttons();
    finger(&mut ui, TouchPhase::Down, 50, 50);
    finger(&mut ui, TouchPhase::Cancelled, 0, 0);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    finger(&mut ui, TouchPhase::Down, 50, 50);
    ui.event(window::Event::Focused(false));
    finger(&mut ui, TouchPhase::Up, 50, 50);
    assert_eq!(log(&ui), []);
    finger(&mut ui, TouchPhase::Down, 50, 50);
    let (width, height) = (400, 200);
    ui.event(window::Event::Resized { width, height });
    finger(&mut ui, TouchPhase::Up, 50, 50);
    assert_eq!(log(&ui), []);
    // Nor one that leaves the button sideways.
    ui.event(window::Event::Focused(true));
    finger(&mut ui, TouchPhase::Down, 50, 50);
    finger(&mut ui, TouchPhase::Moved, 250, 50);
    finger(&mut ui, TouchPhase::Up, 250, 50);
    assert_eq!(log(&ui), []);
    tap(&mut ui, 50, 50);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

/// Whoever touches the place of a button that is not seen would delete a message by chance.
#[test]
fn the_buttons_of_a_row_are_seen_before_they_can_be_pressed() {
    let mut ui = ui((), |()| {
        let rows = (0..30).map(|_| quiet_row(false));
        scrollable(column(rows).spacing(0.0)).height(200.0).into()
    });
    ui.draw(&mut Scene::new());
    assert_eq!(seen(&mut ui, 0), Seen::Nothing);
    tap(&mut ui, 110, 10);
    assert_eq!(log(&ui), []);
    assert_eq!(seen(&mut ui, 0), Seen::ButtonInUse);
    tap(&mut ui, 110, 10);
    assert_eq!(log(&ui), [Msg::Add]);
    // Only what has the focus now, as after a click.
    assert_eq!(seen(&mut ui, 0), Seen::Button);
    // Another touch beside them shows them as well.
    tap(&mut ui, 50, 10);
    assert_eq!(seen(&mut ui, 0), Seen::RowAndButton);
    tap(&mut ui, 110, 10);
    assert_eq!(log(&ui), [Msg::Add, Msg::Add]);
    // Nobody has seen it as long as it is not drawn.
    for _ in 0..2 {
        finger(&mut ui, TouchPhase::Down, 110, 10);
        finger(&mut ui, TouchPhase::Up, 110, 10);
    }
    assert_eq!(log(&ui).len(), 2);
    // Nor is it dragged.
    ui.event(window::Event::PointerLeft);
    ui.draw(&mut Scene::new());
    finger(&mut ui, TouchPhase::Down, 110, 10);
    finger(&mut ui, TouchPhase::Moved, 122, 10);
    finger(&mut ui, TouchPhase::Up, 110, 10);
    ui.draw(&mut Scene::new());
    assert_eq!(log(&ui).len(), 2);
}

#[test]
fn where_the_finger_is_lifted_counts() {
    let (mut ui, _) = buttons();
    finger(&mut ui, TouchPhase::Down, 50, 50);
    finger(&mut ui, TouchPhase::Up, 250, 50);
    assert_eq!(log(&ui), []);
    finger(&mut ui, TouchPhase::Down, 50, 150);
    finger(&mut ui, TouchPhase::Up, 50, 100);
    assert_eq!((log(&ui).len(), ui.layout_tree().offset), (0, 50.0));
}

#[test]
fn what_came_under_the_finger_meanwhile_is_not_pressed() {
    let mut ui = super::ui_with(
        false,
        |has_come| {
            let one = |n: u32| {
                let button = button(label("ab")).width(100.0).height(40.0);
                Element::from(button.on_press(Msg::Press(n))).key(n)
            };
            let new = has_come.then(|| one(0));
            column(new.into_iter().chain([one(1)])).spacing(0.0).into()
        },
        |has_come, msg| *has_come = matches!(msg, Msg::Add),
        (400, 300),
        1.0,
    );
    ui.draw(&mut Scene::new());
    finger(&mut ui, TouchPhase::Down, 50, 20);
    ui.update(Msg::Add);
    finger(&mut ui, TouchPhase::Up, 50, 20);
    // Nor by the next one, as long as nobody has seen it.
    finger(&mut ui, TouchPhase::Down, 50, 20);
    finger(&mut ui, TouchPhase::Up, 50, 20);
    assert_eq!(log(&ui), [Msg::Add]);
    ui.draw(&mut Scene::new());
    tap(&mut ui, 50, 20);
    assert_eq!(log(&ui).last(), Some(&Msg::Press(0)));
}

#[test]
fn the_mouse_comes_before_a_finger() {
    let (mut ui, _) = buttons();
    finger(&mut ui, TouchPhase::Down, 50, 20);
    super::move_to(&mut ui, 50, 60);
    super::button_event(&mut ui, true, 50, 60);
    finger(&mut ui, TouchPhase::Up, 50, 20);
    finger(&mut ui, TouchPhase::Down, 50, 60);
    finger(&mut ui, TouchPhase::Up, 50, 60);
    assert_eq!(log(&ui), []);
    super::button_event(&mut ui, false, 50, 60);
    assert_eq!(log(&ui), [Msg::Press(1)]);
}

#[test]
fn only_what_a_finger_scrolled_goes_on() {
    let (mut ui, _) = buttons();
    // It is at its beginning already.
    finger_at(&mut ui, TouchPhase::Down, 50, 50, 0);
    finger_at(&mut ui, TouchPhase::Moved, 50, 150, 50);
    finger_at(&mut ui, TouchPhase::Up, 50, 150, 50);
    tap(&mut ui, 50, 20);
    assert_eq!(log(&ui), [Msg::Press(0)]);
    // Nor in a window that somebody left meanwhile.
    let (mut ui, mut now) = buttons();
    swipe(&mut ui, &mut now);
    finger(&mut ui, TouchPhase::Up, 50, 50);
    ui.event(window::Event::Focused(false));
    ui.event(window::Event::Focused(true));
    ui.set_clock(now + Duration::from_millis(100));
    ui.draw(&mut Scene::new());
    assert_eq!(ui.layout_tree().offset, 100.0);
}

#[test]
fn a_finger_along_a_line_selects_its_text() {
    let mut content = editor::Content::new();
    content.perform(editor::Action::Insert("abcdefgh".to_owned()));
    let mut ui = super::ui_with(
        content,
        |content| {
            let field = text_input(content).on_action(|a| Msg::Edit(0, a));
            field.size(16.0).width(300.0).into()
        },
        |content, msg| {
            if let Msg::Edit(_, action) = msg {
                content.perform(action.clone());
            }
        },
        (400, 300),
        1.0,
    );
    ui.draw(&mut Scene::new());
    finger(&mut ui, TouchPhase::Down, 2, 12);
    finger(&mut ui, TouchPhase::Moved, 30, 13);
    finger(&mut ui, TouchPhase::Moved, 290, 13);
    finger(&mut ui, TouchPhase::Up, 290, 13);
    assert_eq!(ui.app().state.selected_text(), "abcdefgh");
    // What the system takes away is over, and the mouse goes on with none of it.
    ui.set_clock(Instant::now() + Duration::from_secs(5));
    finger(&mut ui, TouchPhase::Down, 2, 12);
    finger(&mut ui, TouchPhase::Moved, 30, 13);
    let selected = ui.app().state.selected_text().to_owned();
    assert!(!selected.is_empty() && selected.len() < 8, "{selected}");
    finger(&mut ui, TouchPhase::Cancelled, 0, 0);
    super::move_to(&mut ui, 290, 13);
    assert_eq!(ui.app().state.selected_text(), selected);
}
