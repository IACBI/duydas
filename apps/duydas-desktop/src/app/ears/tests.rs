use duydas_render::Scene;
use duydas_sys::window::{Event as WindowEvent, Key, KeyEvent, Modifiers};
use duydas_text::font::Font;
use duydas_text::testing::boxes;
use duydas_toolkit::widgets::{Space, button};
use duydas_toolkit::{App, AppCx, Fonts, UserInterface};

use super::*;

const SIZE: Size = Size {
    width: 1100.0,
    height: 720.0,
};
const STEP: f32 = 1.0 / 30.0;

fn crowd() -> Crowd {
    let mut crowd = Crowd::default();
    crowd.fill(SIZE);
    // No sound but those of the test.
    crowd.pause = f32::INFINITY;
    crowd
}

/// How far an ear is turned away from `from`.
fn off(ear: &Ear, from: Point) -> f32 {
    let (sin, cos) = ear.direction.sin_cos();
    let mouth = (-6.0 * cos - 8.0 * sin, -6.0 * sin + 8.0 * cos);
    let to = (from.y - ear.at.y).atan2(from.x - ear.at.x);
    shorter(to - mouth.1.atan2(mouth.0)).abs()
}

impl Ear {
    fn rests(&self) -> bool {
        self.direction == self.rest && self.speed == 0.0 && self.heeds == 0.0
    }
}

#[test]
fn they_are_all_over_the_window() {
    let crowd = crowd();
    for x in 0..11 {
        for y in 0..8 {
            let place = Point::new(x as f32 * 110.0, y as f32 * 102.0);
            let nearest = crowd.ears.iter().map(|it| distance(it.at, place));
            let nearest = nearest.fold(f32::INFINITY, f32::min);
            assert!(nearest < APART, "{place:?}: {nearest}");
        }
    }
}

#[test]
fn a_sound_turns_the_near_ones_first_and_is_forgotten() {
    let mut crowd = crowd();
    let from = Point::new(0.0, 360.0);
    crowd.hear(from);
    let far = |ear: &Ear| distance(ear.at, from);
    for _ in 0..30 {
        crowd.step(STEP, None);
    }
    // After a second.
    for ear in &crowd.ears {
        if (40.0..200.0).contains(&far(ear)) {
            assert!(off(ear, from) < 0.2 && ear.heeds > 0.9, "{ear:?}");
        } else if far(ear) > SPEED + 1.0 {
            assert!(ear.rests(), "{ear:?}");
        }
    }
    for _ in 0..30 * 12 {
        crowd.step(STEP, None);
    }
    assert!(crowd.ears.iter().all(Ear::rests) && !crowd.moves);
}

#[test]
fn they_turn_to_the_pointer_only_near_it() {
    let mut crowd = crowd();
    let pointer = Point::new(600.0, 300.0);
    for _ in 0..60 {
        crowd.step(STEP, Some(pointer));
    }
    for ear in &crowd.ears {
        let far = distance(ear.at, pointer);
        if far < CLOSE {
            assert!(off(ear, pointer) < 0.1 && ear.heeds > 0.95, "{ear:?}");
        }
        assert_eq!(ear.rests(), far >= NEAR, "{ear:?}");
    }
    // One that stays where it is needs no more frames.
    for _ in 0..60 {
        crowd.step(STEP, Some(pointer));
    }
    assert!(!crowd.moves);
    crowd.step(STEP, None);
    assert!(crowd.moves);
}

/// It goes the shorter way, over some frames, and hardly too far.
#[test]
fn none_is_thrown_round_by_any_step_that_there_can_be() {
    for step in [STEP, LONGEST_STEP] {
        for direction in 0..16u8 {
            let mut ear = Ear::new(3, 4);
            let angle = f32::from(direction) / 16.0 * TAU;
            let from = Point::new(
                ear.at.x + 100.0 * angle.cos(),
                ear.at.y + 100.0 * angle.sin(),
            );
            let whole = off(&ear, from);
            let mut turned = 0.0;
            for _ in 0..90 {
                let before = ear.direction;
                ear.step(step, Some(from), 1.0);
                let far = shorter(ear.direction - before).abs();
                assert!(far < 0.7, "{step} {direction}: {far}");
                turned += far;
            }
            assert!(off(&ear, from) < 0.02, "{step} {ear:?}");
            assert!(
                turned < whole + 0.5,
                "{step} {direction}: {turned} of {whole}"
            );
        }
    }
}

#[test]
fn a_long_pause_throws_none_round() {
    let mut crowd = crowd();
    crowd.step(1.0, Some(Point::new(600.0, 300.0)));
    // They could turn round at this speed in a sixth of a second, and are slowed down before that.
    let fastest = crowd
        .ears
        .iter()
        .map(|it| it.speed.abs())
        .fold(0.0, f32::max);
    assert!((5.0..40.0).contains(&fastest), "{fastest}");
}

/// A button with the ears behind it, and how often something was typed.
struct Around(u64);

impl App for Around {
    type Message = ();

    fn update(&mut self, (): (), _cx: &mut AppCx<'_, ()>) {
        self.0 += 1;
    }

    fn view(&self) -> Element<'_, ()> {
        let content = button(Space::new(20.0, 20.0)).on_press(());
        ears(content, Color::WHITE, self.0).into()
    }
}

/// Until the next frame.
fn wait(ui: &mut UserInterface<Around>) -> Duration {
    ui.draw(&mut Scene::new());
    let next = ui.next_frame().expect("it looks again");
    next.saturating_duration_since(Instant::now())
}

#[test]
fn they_only_look_now_and_then_until_something_is_typed() {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    let fonts = Fonts::new(vec![font], Vec::new());
    let mut ui = UserInterface::new(Around(0), fonts, (900, 600), 1.0);
    ui.event(WindowEvent::Key(KeyEvent {
        key: Key::Tab,
        scancode: 0,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::default(),
    }));
    assert!(wait(&mut ui) > FRAME);
    ui.update(());
    // The step after that is one that has something to do.
    std::thread::sleep(FRAME);
    assert!(wait(&mut ui) <= FRAME);
}

#[test]
fn those_that_nobody_sees_do_nothing() {
    let mut crowd = crowd();
    let view = Rect::new(0.0, 200.0, 1100.0, 300.0);
    let card = Rect::new(400.0, 200.0, 300.0, 300.0);
    crowd.look(Point::new(0.0, 0.0), view, &[card]);
    for (at, is_seen) in [
        ((550.0, 350.0), false),
        ((100.0, 350.0), true),
        ((100.0, 650.0), false),
    ] {
        let at = Point::new(at.0, at.1);
        for _ in 0..30 {
            crowd.step(STEP, Some(at));
        }
        let near = |it: &&Ear| distance(it.at, at) < 60.0;
        let heeds = crowd.ears.iter().filter(near).any(|it| it.heeds > 0.5);
        assert_eq!(heeds, is_seen, "{at:?}");
    }
}

#[test]
fn a_sound_is_heard_to_its_end_in_a_window_that_became_smaller() {
    let mut crowd = crowd();
    crowd.hear(Point::new(1100.0, 0.0));
    crowd.fill(Size::new(1000.0, 300.0));
    crowd.pause = f32::INFINITY;
    let mut heeds: f32 = 0.0;
    while !crowd.sounds.is_empty() {
        crowd.step(STEP, None);
        heeds = heeds.max(crowd.ears[0].heeds);
    }
    assert!(heeds > 0.9, "{heeds}");
}

#[test]
fn a_larger_window_keeps_those_that_were_there() {
    let mut crowd = crowd();
    crowd.hear(Point::new(300.0, 300.0));
    for _ in 0..20 {
        crowd.step(STEP, None);
    }
    let before = crowd.ears.clone();
    let columns = crowd.columns;
    crowd.fill(Size::new(1500.0, 900.0));
    assert!(crowd.ears.len() > before.len());
    for (i, ear) in before.iter().enumerate() {
        assert_eq!(crowd.ears[i / columns * crowd.columns + i % columns], *ear);
    }
    for (i, ear) in crowd.ears.iter().enumerate() {
        let (row, column) = (i / crowd.columns, i % crowd.columns);
        if column >= columns {
            assert_eq!(*ear, Ear::new(row, column));
        }
    }
    crowd.fill(Size::new(0.0, 0.0));
    crowd.fill(SIZE);
    crowd.step(STEP, None);
}

#[test]
fn a_sound_comes_by_itself_now_and_then() {
    let mut crowd = Crowd::default();
    crowd.fill(SIZE);
    let mut begun = Vec::new();
    for step in 0..30 * 60 {
        let before = crowd.sounds.len();
        crowd.step(STEP, None);
        if crowd.sounds.len() > before {
            begun.push(step as f32 * STEP);
        }
    }
    assert!(begun[0] < 1.5 && begun.len() >= 4, "{begun:?}");
    for pair in begun.windows(2) {
        assert!((8.9..16.2).contains(&(pair[1] - pair[0])), "{begun:?}");
    }
}

#[test]
fn nothing_is_behind_what_there_is_to_read() {
    let card = Rect::new(400.0, 300.0, 300.0, 200.0);
    for (at, expected) in [
        ((500.0, 400.0), 0.0),
        ((400.0 - CLEAR, 400.0), 0.0),
        ((400.0 - CLEAR - FADE, 400.0), 1.0),
        ((100.0, 100.0), 1.0),
    ] {
        assert_eq!(seen(Point::new(at.0, at.1), &[card]), expected, "{at:?}");
    }
    assert_eq!(seen(Point::new(1.0, 1.0), &[]), 1.0);
}
