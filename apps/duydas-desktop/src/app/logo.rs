//! The logo: a D with the fold of an ear in it (ADR 0122), and how it moves in the app (ADR 0123).

use std::cell::Cell;
use std::time::{Duration, Instant};

use duydas_toolkit::widgets::icon;
use duydas_toolkit::{
    Color, DrawCx, Drawing, Element, Interest, LayoutCx, Limits, Node, Part, Size, Theme, Widget,
};

pub(crate) use looks::{Looks, Named, named};
use motion::{Motion, Wish};
pub(crate) use motion::{Movement, Shape};

mod looks;
mod motion;

/// The D. Both shapes have it, or nearly so.
const BODY: &str = "M50 20H130A108 108 0 0 1 130 236H50A20 20 0 0 1 30 216V40A20 20 0 0 1 50 20Z";
/// The fold, from its mouth at the left into the ear.
const FOLD: &str = "M20 200H92A24 24 0 0 0 116 176C116 148 168 146 168 104A48 48 0 0 0 72 104\
                    A26 26 0 0 0 124 104";
const FOLD_WIDTH: f32 = 22.0;
/// Letter and ear in one line.
const LINE: &str = "M50 222H132A94 94 0 0 0 132 34H66A16 16 0 0 0 50 50V126A47 47 0 0 0 144 126\
                    A25 25 0 0 0 96 114";
const LINE_WIDTH: f32 = 28.0;

/// The one face that the app has wherever it is to be recognized, whatever its user likes better.
pub(crate) static FACE: Drawing = Drawing {
    side: 256.0,
    parts: &[Part::Fill(BODY), Part::CutLine(FOLD, FOLD_WIDTH)],
};

/// Its color on something light, and on something dark.
pub(crate) const ON_LIGHT: Color = Color::hex(0x0c6f75);
pub(crate) const ON_DARK: Color = Color::hex(0x35c4c0);

static LINE_FACE: Drawing = Drawing {
    side: 256.0,
    parts: &[Part::Line(LINE, LINE_WIDTH)],
};

/// The colors that the logo can have in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tint {
    #[default]
    Turquoise,
    Amber,
    Pomegranate,
    Olive,
}

impl Tint {
    pub(crate) const ALL: [Self; 4] =
        [Self::Turquoise, Self::Amber, Self::Pomegranate, Self::Olive];

    pub(super) const fn color(self, is_on_dark: bool) -> Color {
        match (self, is_on_dark) {
            (Self::Turquoise, false) => ON_LIGHT,
            (Self::Turquoise, true) => ON_DARK,
            (Self::Amber, false) => Color::hex(0x8f5400),
            (Self::Amber, true) => Color::hex(0xf2a93b),
            (Self::Pomegranate, false) => Color::hex(0x96142b),
            (Self::Pomegranate, true) => Color::hex(0xf0647a),
            (Self::Olive, false) => Color::hex(0x59640f),
            (Self::Olive, true) => Color::hex(0xb4c04a),
        }
    }
}

/// What the user chose for the logo in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Look {
    pub(crate) shape: Shape,
    pub(crate) tint: Tint,
    /// None is another one now and then.
    pub(crate) movement: Option<Movement>,
}

/// How long after one frame the next one is wanted while much of it changes.
const FAST_FRAME: Duration = Duration::from_millis(16);
/// The same while its outline goes about a pixel in that time, or less. What passes through a large one
/// goes further.
const FRAME: Duration = Duration::from_millis(33);
const LARGE: f32 = 48.0;
/// After a pause it goes on where it was.
const LONGEST_STEP: f32 = 0.05;

/// The logo as the user wants it. While the pointer is on it, it flows into its other shape.
#[derive(Debug)]
pub(crate) struct Logo {
    look: Look,
    is_on_dark: bool,
    side: f32,
    /// Something goes on in it also without the pointer.
    moves: bool,
}

/// The logo, `side` logical pixels wide and high.
pub(crate) fn logo(look: Look, theme: Theme, side: f32) -> Logo {
    Logo {
        look,
        is_on_dark: theme.dark,
        side,
        moves: false,
    }
}

impl Logo {
    pub(crate) fn moves(mut self, moves: bool) -> Self {
        self.moves = moves;
        self
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct State {
    motion: Motion,
    /// The time of the last frame in which it was not at rest.
    last: Option<Instant>,
}

impl<M> Widget<M> for Logo {
    fn layout(&self, cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        cx.state::<Cell<State>>();
        Node::new(Size::new(self.side, self.side)).interest(Interest::hover())
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        if !cx.is_in_view(node) {
            // It begins anew when it comes back, as it cannot tell what it missed.
            if let Some(kept) = cx.state::<Cell<State>>(node) {
                kept.take();
            }
            return;
        }
        let color = self.look.tint.color(self.is_on_dark);
        let is_hovered = cx.is_hovered(node);
        let other = match self.look.shape {
            Shape::Fold => Shape::Line,
            Shape::Line => Shape::Fold,
        };
        let may_move = cx.may_move();
        let wish = Wish {
            shape: if is_hovered && may_move {
                other
            } else {
                self.look.shape
            },
            movement: self.look.movement,
            moves: may_move && (self.moves || is_hovered),
            may_flow: may_move,
        };
        let kept = cx.state::<Cell<State>>(node);
        let mut state = kept.map(Cell::get).unwrap_or_default();
        let since = state
            .last
            .map(|last| cx.now().saturating_duration_since(last));
        let seconds = since.map_or(0.0, |it| it.as_secs_f32().min(LONGEST_STEP));
        state.motion.step(wish, seconds);
        let rests = state
            .motion
            .rests()
            .filter(|it| *it == wish.shape && !wish.moves);
        state.last = rests.is_none().then(|| cx.now());
        if let Some(kept) = cx.state::<Cell<State>>(node) {
            kept.set(state);
        }
        if let Some(shape) = state.motion.rests() {
            // Drawn once, as it is what is shown most of the time.
            let face = if shape == Shape::Fold {
                &FACE
            } else {
                &LINE_FACE
            };
            Widget::<M>::draw(&icon(face, self.side).color(color), cx, node);
        } else {
            cx.sketch(node.bounds(), 256.0, color, |sketch| {
                state.motion.draw(sketch)
            });
        }
        if rests.is_none() {
            let is_fast = state.motion.is_fast(self.side >= LARGE);
            cx.draw_again_in(if is_fast { FAST_FRAME } else { FRAME });
        }
    }
}

impl<M> From<Logo> for Element<'_, M> {
    fn from(logo: Logo) -> Self {
        Element::new(logo)
    }
}

#[cfg(test)]
mod tests {
    use duydas_toolkit::contrast_ratio;
    use duydas_ui::Palette;

    use super::*;

    #[test]
    fn the_face_is_a_d_with_a_fold_that_opens_at_the_left() {
        let pixels = FACE.pixels(256).expect("paths");
        let at = |x: usize, y: usize| pixels[y * 256 + x];
        assert_eq!((at(5, 128), at(40, 128), at(230, 128)), (0, 255, 255));
        // Along the fold: its mouth, where it goes up, around, and its end in the ear.
        for (x, y) in [
            (31, 200),
            (92, 200),
            (142, 146),
            (120, 56),
            (72, 104),
            (124, 104),
        ] {
            assert_eq!(at(x, y), 0, "{x} {y}");
        }
        assert_eq!((at(98, 104), at(200, 104)), (255, 255));
    }

    #[test]
    fn it_can_be_seen_on_the_background() {
        for tint in Tint::ALL {
            for theme in Palette::ALL.map(|it| [it.theme(true), it.theme(false)]) {
                for theme in theme {
                    let color = tint.color(theme.dark);
                    assert!(contrast_ratio(color, theme.background) >= 4.5, "{tint:?}");
                    assert!(contrast_ratio(color, theme.panel) >= 4.5, "{tint:?}");
                }
            }
        }
    }
}
