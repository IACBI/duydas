//! A picture that someone made.

use std::borrow::Cow;
use std::sync::Arc;

use duydas_render::{Image, Radii};
use duydas_sys::access::{Node as AccessNode, Role};

use crate::Element;
use crate::access::AccessCx;
use crate::geometry::{Size, to_render};
use crate::layout::{Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, LayoutCx, Widget};

/// A decoded picture, with its proportions.
#[derive(Debug)]
pub struct Picture<'a> {
    image: Arc<Image>,
    size: Size,
    radius: f32,
    label: Cow<'a, str>,
}

/// A picture that is `size` logical pixels large, or smaller with the same proportions if there is
/// less room. `image` can have more or fewer pixels than that.
pub fn picture<'a>(image: &Arc<Image>, size: Size) -> Picture<'a> {
    Picture {
        image: Arc::clone(image),
        size,
        radius: 0.0,
        label: Cow::Borrowed(""),
    }
}

impl<'a> Picture<'a> {
    /// How round its corners are, in logical pixels.
    #[must_use]
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// What assistive technology calls it. Without one it is not told of it.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }
}

/// The largest size with the proportions of `size` that is no larger, and fits into `room`. However
/// thin that is, it is a `pixel` wide and high, so that it can be seen.
fn fitted(size: Size, room: Size, pixel: f32) -> Size {
    let is_one = |side: f32| side > 0.0 && side.is_finite();
    if !is_one(size.width) || !is_one(size.height) {
        return Size::ZERO;
    }
    let factor = (room.width / size.width).min(room.height / size.height);
    let factor = factor.clamp(0.0, 1.0);
    let side = |side: f32| (side * factor).max(pixel);
    Size::new(side(size.width), side(size.height))
}

impl<M> Widget<M> for Picture<'_> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: Length::Shrink,
            height: Length::Shrink,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let size = fitted(self.size, limits.max(), 1.0 / cx.scale());
        Node::new(limits.resolve(Length::Shrink, Length::Shrink, size))
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        // On whole pixels, so that its edges are sharp.
        let area = to_render(cx.snap(node.bounds()));
        let radii = Radii::all(self.radius * cx.scale());
        cx.scene.draw_image(&self.image, area, radii);
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        if !self.label.is_empty() {
            cx.add(node, AccessNode::new(Role::Image).name(self.label.as_ref()));
        }
    }
}

impl<'a, M> From<Picture<'a>> for Element<'a, M> {
    fn from(picture: Picture<'a>) -> Self {
        Element::new(picture)
    }
}
