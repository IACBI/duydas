//! What a wheel's notch scrolls, or a finger that was lifted while it moved, spread over the next
//! frames.

use std::time::{Duration, Instant};

use crate::Id;

/// Between two frames.
const FRAME: Duration = Duration::from_millis(16);
/// What is due after less than this may be lost in how exactly a far offset is known.
const SHORTEST: Duration = Duration::from_millis(1);
/// After this time, a bit more than a third is left. Longer looks softer, and feels late.
const REACH: f32 = 0.045;
/// The same after a finger: the content goes on as if it had some weight.
const REACH_OF_FINGER: f32 = 0.325;
/// As little as this is not worth another frame, in logical pixels.
const REST: f32 = 0.5;

/// Quick at first, as it answers to a hand, and then slower and slower.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Glide {
    /// Still to scroll, in logical pixels: positive toward the start.
    left: f32,
    /// Where the pointer was at the notch, in physical window pixels.
    pub(crate) at: (i32, i32),
    /// What it scrolls, the innermost last: whatever comes under that place later stays as it is.
    pub(crate) who: Vec<Id>,
    last: Instant,
    reach: f32,
}

impl Glide {
    /// A notch that is `left` long. Its first part is due at once.
    pub(crate) fn new(left: f32, at: (i32, i32), now: Instant) -> Self {
        Self {
            left,
            at,
            who: Vec::new(),
            last: now.checked_sub(FRAME).unwrap_or(now),
            reach: REACH,
        }
    }

    /// Goes on as fast as a finger did, in logical pixels per second, and then slower and slower.
    pub(crate) fn after_finger(speed: f32, at: (i32, i32), who: Vec<Id>, now: Instant) -> Self {
        Self {
            left: speed * REACH_OF_FINGER,
            at,
            who,
            last: now,
            reach: REACH_OF_FINGER,
        }
    }

    /// Whatever comes ends it, and what is left of it is dropped: nobody asked for a certain place.
    pub(crate) fn is_after_finger(&self) -> bool {
        self.reach > REACH
    }

    /// Goes on with what an earlier notch has left. One the other way takes its place.
    pub(crate) fn add(&mut self, before: &Self) {
        if !self.is_back(before) {
            self.left += before.left;
        }
    }

    /// Whether it goes the other way.
    pub(crate) fn is_back(&self, before: &Self) -> bool {
        self.left * before.left < 0.0
    }

    /// How far to scroll now, however long the last time is ago.
    pub(crate) fn step(&mut self, now: Instant) -> f32 {
        let since = now.saturating_duration_since(self.last);
        if since < SHORTEST {
            return 0.0;
        }
        let since = since.as_secs_f32();
        self.last = self.last.max(now);
        let left = self.left * (-since / self.reach).exp();
        let left = if left.abs() < REST { 0.0 } else { left };
        let part = self.left - left;
        self.left = left;
        part
    }

    /// All that is left, at once.
    pub(crate) fn rest(&mut self) -> f32 {
        std::mem::take(&mut self.left)
    }

    /// When to go on, if there is anything left.
    pub(crate) fn next(&self) -> Option<Instant> {
        let next = self.last.checked_add(FRAME);
        next.filter(|_| self.left != 0.0)
    }
}

/// Where the wheel's event goes that is being handled.
#[derive(Debug, Default)]
pub(crate) struct Route {
    /// The pointer for this event, wherever it is by now.
    pub(crate) at: Option<(i32, i32)>,
    /// What may scroll, or what could have, if it is `new`.
    pub(crate) who: Vec<Id>,
    pub(crate) is_new: bool,
    /// Something scrolled.
    pub(crate) has_moved: bool,
    /// A list has just shown what it was asked for.
    pub(crate) has_jumped: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_scrolls_as_far_as_the_notch_and_ever_slower() {
        let start = Instant::now();
        let mut glide = Glide::new(-48.0, (0, 0), start);
        let mut parts = vec![glide.step(start)];
        while let Some(at) = glide.next() {
            parts.push(glide.step(at));
        }
        assert!(parts[0] < -10.0, "it answers at once: {parts:?}");
        let steady = &parts[..parts.len() - 1];
        assert!(steady.windows(2).all(|it| it[0] < it[1]), "{parts:?}");
        assert!((parts.iter().sum::<f32>() + 48.0).abs() < 1e-3);
        assert!((5..20).contains(&parts.len()), "{parts:?}");
    }

    #[test]
    fn it_goes_by_the_time_and_not_by_the_frames() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut often = Glide::new(480.0, (0, 0), start);
        let mut once = often.clone();
        let parts: f32 = (0..=60).step_by(10).map(|ms| often.step(after(ms))).sum();
        assert!((parts - once.step(after(60))).abs() < 1e-2);
        assert_eq!(often.step(start), 0.0, "a clock never goes back");
        let soon = after(60) + Duration::from_micros(1);
        assert_eq!(often.step(soon), 0.0, "too little to scroll");
        assert!(often.step(after(76)) > 0.0, "it comes later");
    }

    #[test]
    fn a_notch_adds_what_is_left_and_one_back_does_not() {
        let start = Instant::now();
        let mut first = Glide::new(48.0, (0, 0), start);
        let done = first.step(start);
        let mut on = Glide::new(48.0, (0, 0), start);
        on.add(&first);
        assert!((on.rest() - (96.0 - done)).abs() < 1e-3);
        let mut back = Glide::new(-48.0, (0, 0), start);
        back.add(&first);
        assert_eq!((back.rest(), back.rest()), (-48.0, 0.0));
    }
}
