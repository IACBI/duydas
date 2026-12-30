//! What a finger on the screen means: a press, scrolling, or dragging something.

use crate::id::Id;

/// A finger that moves less than this is only pressing, in logical pixels.
const SLOP: f32 = 8.0;
/// What the finger did in this time before it was lifted is how fast it was, in milliseconds.
const RECENT: u32 = 100;
/// A finger that rested so long scrolls no further.
const RESTED: u32 = 50;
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
    /// What it began at is not for it, or not there any more.
    Nothing,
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
    /// What can be pressed where it began.
    pub(crate) on: Option<Id>,
    /// The last time it scrolled, something moved.
    pub(crate) has_moved: bool,
    /// When it was where, the oldest first: only what is recent.
    path: Vec<(u32, i32)>,
}

impl Touch {
    pub(crate) fn new(at: (i32, i32), on: Option<Id>, has_stopped: bool, now: u32) -> Self {
        Self {
            start: at,
            at,
            doing: Doing::Waiting { has_stopped },
            on,
            has_moved: false,
            path: vec![(now, at.1)],
        }
    }

    pub(crate) fn moved(&mut self, to: (i32, i32), scale: f32, now: u32) -> Move {
        let before = std::mem::replace(&mut self.at, to);
        self.path.retain(|(at, _)| now.wrapping_sub(*at) <= RECENT);
        self.path.push((now, to.1));
        match self.doing {
            Doing::Waiting { has_stopped } => {
                let across = (to.0 - self.start.0) as f32 / scale;
                let down = (to.1 - self.start.1) as f32 / scale;
                if across.hypot(down) < SLOP {
                    Move::Nothing
                } else if has_stopped && across.abs() > down.abs() {
                    self.doing = Doing::Nothing;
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
            Doing::Nothing => Move::Nothing,
        }
    }

    /// How fast the content goes on when the finger is lifted, in logical pixels per second.
    pub(crate) fn speed(&self, scale: f32, now: u32) -> f32 {
        let since = |at: u32| now.wrapping_sub(at);
        // The last place is told once more as the finger is lifted, so what counts is when it moved.
        let moved = self.path.windows(2).rev().find(|it| it[0].1 != it[1].1);
        if moved.is_none_or(|it| since(it[1].0) > RESTED) {
            return 0.0;
        }
        let first = self.path.iter().find(|(at, _)| since(*at) <= RECENT);
        let (Some(first), Some(last)) = (first, self.path.last()) else {
            return 0.0;
        };
        let time = last.0.wrapping_sub(first.0) as f32 / 1000.0;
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

    #[test]
    fn a_finger_scrolls_down_a_list_and_drags_along_a_line() {
        let mut touch = Touch::new((100, 100), None, false, 0);
        assert_eq!(touch.moved((104, 110), 2.0, 0), Move::Nothing);
        // What it went before counts too: the content is under the finger.
        assert_eq!(touch.moved((104, 120), 2.0, 0), Move::Scroll(10.0));
        assert_eq!(touch.moved((180, 114), 2.0, 0), Move::Scroll(-3.0));
        let mut touch = Touch::new((100, 100), None, false, 0);
        assert_eq!(touch.moved((120, 110), 2.0, 0), Move::BeginDrag);
        assert_eq!(touch.moved((120, 180), 2.0, 0), Move::Drag);
        // One that stopped something may only scroll it on.
        let mut touch = Touch::new((100, 100), None, true, 0);
        assert_eq!(touch.moved((120, 110), 2.0, 0), Move::Nothing);
        assert_eq!(touch.doing, Doing::Nothing);
        let mut touch = Touch::new((100, 100), None, true, 0);
        assert_eq!(touch.moved((100, 120), 2.0, 0), Move::Scroll(10.0));
    }

    #[test]
    fn only_a_finger_that_is_lifted_while_it_moves_scrolls_on() {
        // The clock of the events starts again in between.
        let begin = u32::MAX - 100;
        let after = |ms| begin.wrapping_add(ms);
        let mut touch = Touch::new((0, 0), None, false, begin);
        for (step, y) in (1..=20).zip((10..).step_by(10)) {
            touch.moved((0, y), 1.0, after(step * 10));
        }
        let speed = touch.speed(1.0, after(205));
        assert!((speed - 1000.0).abs() < 60.0, "{speed}");
        assert_eq!(touch.speed(1.0, after(300)), 0.0);
        // It is told where the finger was once more, after a rest.
        touch.moved((0, 200), 1.0, after(260));
        assert_eq!(touch.speed(1.0, after(261)), 0.0);
        touch.moved((0, 200), 1.0, after(290));
        assert_eq!(touch.speed(1.0, after(291)), 0.0);
    }
}
