//! A color that changes softly.

use std::cell::Cell;
use std::time::{Duration, Instant};

use duydas_render::Color;

use crate::theme::mix;
use crate::widget::DrawCx;

/// Short enough that nobody waits for it.
const LENGTH: Duration = Duration::from_millis(120);
const FRAME: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy)]
struct Change {
    from: Color,
    to: Color,
    since: Instant,
}

impl Change {
    /// The color now, and whether it is the last one.
    fn at(&self, now: Instant) -> (Color, bool) {
        let gone = now.saturating_duration_since(self.since).as_secs_f32() / LENGTH.as_secs_f32();
        if gone >= 1.0 {
            return (self.to, true);
        }
        (mix(self.from, self.to, 1.0 - (1.0 - gone).powi(2)), false)
    }
}

/// What a widget keeps of the color it had.
#[derive(Debug, Default)]
pub(crate) struct Fade(Cell<Option<Change>>);

impl Fade {
    /// The color to draw on the way to `to`. The first one, and one that comes `at_once`, is there
    /// immediately.
    pub(crate) fn color(&self, cx: &mut DrawCx<'_>, to: Color, at_once: bool) -> Color {
        let now = cx.now();
        let ended = Change {
            from: to,
            to,
            since: now,
        };
        let change = match self.0.get() {
            Some(last) if !at_once && cx.may_fade() => {
                if last.to == to {
                    last
                } else {
                    let (from, _) = last.at(now);
                    Change { from, ..ended }
                }
            }
            _ => ended,
        };
        self.0.set(Some(change));
        if change.from == change.to {
            return to;
        }
        let (color, is_over) = change.at(now);
        if !is_over {
            cx.draw_again_in(FRAME);
        }
        color
    }
}
