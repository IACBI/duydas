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
    assert!(crowd.rests());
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
}

/// Neither a spring that is too strong for the step, nor the long way round.
#[test]
fn none_turns_too_far_in_any_step_that_there_can_be() {
    for step in [STEP, LONGEST_STEP] {
        for direction in 0..16 {
            let mut ear = Ear::new(3, 4);
            let angle = f32::from(direction as u8) / 16.0 * TAU;
            let from = Point::new(
                ear.at.x + 100.0 * angle.cos(),
                ear.at.y + 100.0 * angle.sin(),
            );
            let mut before = off(&ear, from);
            // Only the first step after a pause is that long.
            ear.step(step, Some(from), 1.0);
            for _ in 0..90 {
                ear.step(STEP, Some(from), 1.0);
                assert!(off(&ear, from) < before.max(0.0) + 0.6, "{step} {ear:?}");
                before = before.min(off(&ear, from));
            }
            assert!(off(&ear, from) < 0.01, "{step} {ear:?}");
        }
    }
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
    assert!(begun[0] < 1.5, "{begun:?}");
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
