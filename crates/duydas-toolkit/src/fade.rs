//! What shows softly that the pointer is there.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::widget::DrawCx;

/// Short enough that nobody waits for it.
const LENGTH: Duration = Duration::from_millis(120);
const FRAME: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy)]
struct Change {
    from: f32,
    is_on: bool,
    since: Instant,
}

impl Change {
    fn end(self) -> f32 {
        f32::from(u8::from(self.is_on))
    }

    fn at(self, now: Instant) -> f32 {
        let gone = now.saturating_duration_since(self.since).as_secs_f32() / LENGTH.as_secs_f32();
        let left = (1.0 - gone.min(1.0)).powi(2);
        self.end() + (self.from - self.end()) * left
    }
}

/// How much of it shows, which is kept with the widget. It is not the color itself that changes softly:
/// text on it would be hard to read on the way from one theme to another.
#[derive(Debug, Default)]
pub(crate) struct Fade(Cell<Option<Change>>);

impl Fade {
    /// From 0 to 1, on the way to whether it `is_on`. What is drawn for the first time, or changes
    /// `at_once`, is there already.
    pub(crate) fn amount(&self, cx: &mut DrawCx<'_>, is_on: bool, at_once: bool) -> f32 {
        let now = cx.now();
        let last = self.0.get().filter(|_| !at_once && cx.may_fade());
        let change = match last {
            Some(last) if last.is_on == is_on => last,
            last => Change {
                from: last.map_or(f32::from(u8::from(is_on)), |it| it.at(now)),
                is_on,
                since: now,
            },
        };
        self.0.set(Some(change));
        let amount = change.at(now);
        if amount != change.end() {
            cx.draw_again_in(FRAME);
        }
        amount
    }

    /// Nobody sees it, so it has nothing to come back from.
    pub(crate) fn forget(&self) {
        self.0.set(None);
    }
}
