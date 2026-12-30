//! What a finger on the screen means: a press, scrolling, or dragging something.

use std::time::{Duration, Instant};

/// A finger that moves less than this is only pressing, in logical pixels.
const SLOP: f32 = 8.0;
/// What the finger did in this time before it was lifted is how fast it was.
const RECENT: Duration = Duration::from_millis(100);
/// A finger that rested so long scrolls no further.
const RESTED: Duration = Duration::from_millis(50);
/// In logical pixels per second: slower than that, the content stops with the finger.
const SLOWEST: f32 = 60.0;
const FASTEST: f32 = 6000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Doing {
    /// It has not moved yet. One that stopped something which was still scrolling presses nothing.
    Waiting {
        has_stopped: bool,
    },
    Scrolling,
    Dragging,
}

/// What a move of the finger leads to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Move {
    Nothing,
    /// The content goes with the finger, by so many logical pixels: positive toward the start.
    Scroll(f32),
    /// It drags what is where it began.
    BeginDrag,
    Drag,
}

/// One finger, from when it touches the screen until it is lifted.
#[derive(Debug, Clone)]
pub(crate) struct Touch {
    /// In physical window pixels.
    pub(crate) start: (i32, i32),
    pub(crate) at: (i32, i32),
    pub(crate) doing: Doing,
    /// When it was where, the oldest first: only what is recent.
    path: Vec<(Instant, i32)>,
}

impl Touch {
    pub(crate) fn new(at: (i32, i32), has_stopped: bool, now: Instant) -> Self {
        Self {
            start: at,
            at,
            doing: Doing::Waiting { has_stopped },
            path: vec![(now, at.1)],
        }
    }

    pub(crate) fn moved(&mut self, to: (i32, i32), scale: f32, now: Instant) -> Move {
        let before = std::mem::replace(&mut self.at, to);
        self.path
            .retain(|(at, _)| now.saturating_duration_since(*at) <= RECENT);
        self.path.push((now, to.1));
        match self.doing {
            Doing::Waiting { .. } => {
                let across = (to.0 - self.start.0) as f32 / scale;
                let down = (to.1 - self.start.1) as f32 / scale;
                if across.hypot(down) < SLOP {
                    Move::Nothing
                } else if across.abs() > down.abs() {
                    self.doing = Doing::Dragging;
                    Move::BeginDrag
                } else {
                    self.doing = Doing::Scrolling;
                    Move::Scroll(down)
                }
            }
            Doing::Scrolling => Move::Scroll((to.1 - before.1) as f32 / scale),
            Doing::Dragging => Move::Drag,
        }
    }

    /// How fast the content goes on when the finger is lifted, in logical pixels per second.
    pub(crate) fn speed(&self, scale: f32, now: Instant) -> f32 {
        let since = |at: Instant| now.saturating_duration_since(at);
        // The last place is told once more as the finger is lifted, so what counts is when it moved.
        let moved = self.path.windows(2).rev().find(|it| it[0].1 != it[1].1);
        if moved.is_none_or(|it| since(it[1].0) > RESTED) {
            return 0.0;
        }
        let first = self.path.iter().find(|(at, _)| since(*at) <= RECENT);
        let (Some(first), Some(last)) = (first, self.path.last()) else {
            return 0.0;
        };
        let time = last.0.saturating_duration_since(first.0).as_secs_f32();
        if time <= 0.0 {
            return 0.0;
        }
        let speed = (last.1 - first.1) as f32 / scale / time;
        if speed.abs() < SLOWEST {
            0.0
        } else {
            speed.clamp(-FASTEST, FASTEST)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(begin: Instant, ms: u64) -> Instant {
        begin + Duration::from_millis(ms)
    }

    #[test]
    fn a_finger_scrolls_down_a_list_and_drags_along_a_line() {
        let now = Instant::now();
        let mut touch = Touch::new((100, 100), false, now);
        assert_eq!(touch.moved((104, 110), 2.0, now), Move::Nothing);
        // What it went before counts too: the content is under the finger.
        assert_eq!(touch.moved((104, 120), 2.0, now), Move::Scroll(10.0));
        assert_eq!(touch.moved((180, 114), 2.0, now), Move::Scroll(-3.0));
        let mut touch = Touch::new((100, 100), false, now);
        assert_eq!(touch.moved((120, 110), 2.0, now), Move::BeginDrag);
        assert_eq!(touch.moved((120, 180), 2.0, now), Move::Drag);
    }

    #[test]
    fn only_a_finger_that_is_lifted_while_it_moves_scrolls_on() {
        let begin = Instant::now();
        let mut touch = Touch::new((0, 0), false, begin);
        for (step, y) in (1..=20).zip((10..).step_by(10)) {
            touch.moved((0, y), 1.0, after(begin, step * 10));
        }
        let speed = touch.speed(1.0, after(begin, 205));
        assert!((speed - 1000.0).abs() < 60.0, "{speed}");
        assert_eq!(touch.speed(1.0, after(begin, 300)), 0.0);
        // It is told where the finger was once more, after a rest.
        touch.moved((0, 200), 1.0, after(begin, 290));
        assert_eq!(touch.speed(1.0, after(begin, 291)), 0.0);
    }
}
