//! A small drawing in the color of the text around it.

use duydas_render::Color;

use crate::Element;
use crate::drawing::Drawing;
use crate::geometry::Size;
use crate::layout::{Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, LayoutCx, Widget};

/// A [`Drawing`]. Assistive technology is not told of it: what it stands for is said by the text
/// beside it, or by the [label](super::Button::label) of the button that it is in.
#[derive(Debug)]
pub struct Icon {
    drawing: &'static Drawing,
    side: f32,
    color: Option<Color>,
}

/// `drawing`, `side` logical pixels wide and high, in the surrounding text color. It keeps that size
/// where there is less room.
pub fn icon(drawing: &'static Drawing, side: f32) -> Icon {
    Icon {
        drawing,
        side,
        color: None,
    }
}

impl Icon {
    /// The color, in place of the surrounding text color.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

impl<M> Widget<M> for Icon {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: Length::Shrink,
            height: Length::Shrink,
        }
    }

    fn layout(&self, _cx: &mut LayoutCx<'_>, _limits: &Limits) -> Node {
        Node::new(Size::new(self.side, self.side))
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let color = self.color.unwrap_or_else(|| cx.text_color());
        let area = cx.snap(node.bounds());
        // As many pixels at every place, although the edges are rounded one by one.
        let side = (self.side * cx.scale()).round() as u32;
        let pass = cx.text.pass;
        if let Some(mask) = cx.text.drawings.mask(self.drawing, side, pass) {
            cx.scene.draw_mask(&mask, area.x0, area.y0, color);
        }
    }
}

impl<M> From<Icon> for Element<'_, M> {
    fn from(icon: Icon) -> Self {
        Element::new(icon)
    }
}
