//! What a wheel's notch scrolls, spread over the next frames.

use std::time::{Duration, Instant};

/// Between two frames.
const FRAME: Duration = Duration::from_millis(16);
/// After this time, a bit more than a third is left. Longer looks softer, and feels late.
const REACH: f32 = 0.045;
/// As little as this is not worth another frame, in logical pixels.
const REST: f32 = 0.5;

/// Quick at first, as it answers to a hand, and then slower and slower.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glide {
    /// Still to scroll, in logical pixels: positive toward the start.
    left: f32,
    /// Where the pointer was at the last notch, in physical window pixels.
    pub(crate) at: (i32, i32),
    last: Instant,
}

impl Glide {
    /// A notch `more` far, with what is left of `before`. One the other way takes its place at once.
    pub(crate) fn after(before: Option<Self>, more: f32, at: (i32, i32), now: Instant) -> Self {
        // The first part comes with the notch itself.
        let last = before.map_or_else(|| now.checked_sub(FRAME).unwrap_or(now), |it| it.last);
        let left = before.map_or(0.0, |it| it.left);
        let left = if left * more < 0.0 { 0.0 } else { left };
        Self {
            left: left + more,
            at,
            last,
        }
    }

    /// How far to scroll now, however long the last time is ago.
    pub(crate) fn step(&mut self, now: Instant) -> f32 {
        let since = now.saturating_duration_since(self.last).as_secs_f32();
        self.last = self.last.max(now);
        let left = self.left * (-since / REACH).exp();
        let left = if left.abs() < REST { 0.0 } else { left };
        let part = self.left - left;
        self.left = left;
        part
    }

    /// All that is left, at once.
    pub(crate) fn rest(self) -> f32 {
        self.left
    }

    /// When to go on, if there is anything left.
    pub(crate) fn next(&self) -> Option<Instant> {
        (self.left != 0.0)
            .then(|| self.last.checked_add(FRAME))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_scrolls_as_far_as_the_notches_and_ever_slower() {
        let start = Instant::now();
        let mut glide = Glide::after(None, -48.0, (0, 0), start);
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
        let (mut often, mut once) = [Glide::after(None, 480.0, (0, 0), start); 2].into();
        let parts: f32 = (0..=60).step_by(10).map(|ms| often.step(after(ms))).sum();
        assert!((parts - once.step(after(60))).abs() < 1e-2);
        assert_eq!(often.step(start), 0.0, "a clock never goes back");
    }

    #[test]
    fn another_notch_goes_on_from_there_and_one_back_turns_at_once() {
        let start = Instant::now();
        let mut glide = Glide::after(None, 48.0, (0, 0), start);
        let done = glide.step(start);
        let on = Glide::after(Some(glide), 48.0, (1, 2), start);
        assert!((on.rest() - (96.0 - done)).abs() < 1e-3);
        assert_eq!(on.at, (1, 2));
        let back = Glide::after(Some(glide), -48.0, (0, 0), start);
        assert_eq!(back.rest(), -48.0);
    }
}
