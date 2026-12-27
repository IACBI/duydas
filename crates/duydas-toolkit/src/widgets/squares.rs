//! A square of dark and light squares, such as a QR code.

use std::borrow::Cow;

use duydas_render::{Color, IRect};
use duydas_sys::access::{Node as AccessNode, Role};

use crate::Element;
use crate::access::AccessCx;
use crate::geometry::{Size, to_render};
use crate::layout::{Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, LayoutCx, Widget};

/// Black squares on white ones, in the same colors in every theme: what reads them off the screen
/// wants dark on light. Each is as many whole physical pixels wide as fit, so all have the same size
/// and sharp edges, and the whole can be a little smaller than was asked for.
pub struct Squares<'a> {
    count: usize,
    is_dark: Box<dyn Fn(usize, usize) -> bool + 'a>,
    side: f32,
    label: Cow<'a, str>,
}

/// `count` squares in each of `count` rows, of which those are black for which `is_dark` says so,
/// from its column and row. A side is at most `side` logical pixels long, and less if there is no
/// room for that. If not even a physical pixel is left for each square, the rest is cut off.
pub fn squares<'a>(
    count: usize,
    side: f32,
    is_dark: impl Fn(usize, usize) -> bool + 'a,
) -> Squares<'a> {
    Squares {
        count,
        is_dark: Box::new(is_dark),
        side,
        label: Cow::Borrowed(""),
    }
}

impl std::fmt::Debug for Squares<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Squares")
            .field("count", &self.count)
            .field("side", &self.side)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

impl<'a> Squares<'a> {
    /// What assistive technology calls it. Without one it is not told of it.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }

    /// How wide one of them is, in physical pixels, if a side has this many.
    fn pixels(&self, side: f32) -> i32 {
        ((side / self.count as f32) as i32).max(1)
    }
}

impl<M> Widget<M> for Squares<'_> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: Length::Shrink,
            height: Length::Shrink,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        if self.count == 0 {
            return Node::new(limits.resolve(Length::Shrink, Length::Shrink, Size::ZERO));
        }
        let room = limits.max();
        let side = self.side.min(room.width).min(room.height) * cx.scale();
        let side = self.pixels(side) as f32 * self.count as f32 / cx.scale();
        Node::new(limits.resolve(Length::Shrink, Length::Shrink, Size::new(side, side)))
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        if self.count == 0 {
            return;
        }
        let bounds = node.bounds();
        let area = cx.snap(bounds);
        let pixels = self.pixels((bounds.width.min(bounds.height) * cx.scale()).round());
        cx.with_clip(bounds, |cx| self.fill(cx, area, pixels));
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        if !self.label.is_empty() {
            cx.add(node, AccessNode::new(Role::Image).name(self.label.as_ref()));
        }
    }
}

impl Squares<'_> {
    fn fill(&self, cx: &mut DrawCx<'_>, area: IRect, pixels: i32) {
        let side = pixels * self.count as i32;
        let white = IRect::new(area.x0, area.y0, area.x0 + side, area.y0 + side);
        cx.scene.fill(to_render(white), Color::WHITE);
        for y in 0..self.count {
            let mut x = 0;
            while x < self.count {
                let run = (x..self.count).take_while(|&x| (self.is_dark)(x, y));
                let run = run.count();
                if run > 0 {
                    let (left, top) = (area.x0 + x as i32 * pixels, area.y0 + y as i32 * pixels);
                    let right = left + run as i32 * pixels;
                    let dark = IRect::new(left, top, right, top + pixels);
                    cx.scene.fill(to_render(dark), Color::BLACK);
                }
                x += run + 1;
            }
        }
    }
}

impl<'a, M> From<Squares<'a>> for Element<'a, M> {
    fn from(squares: Squares<'a>) -> Self {
        Element::new(squares)
    }
}
