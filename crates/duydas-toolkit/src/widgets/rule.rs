//! Divider lines.

use duydas_render::Color;

use crate::Element;
use crate::geometry::Size;
use crate::layout::{Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, LayoutCx, Widget};

/// A divider line across a row or down a column, in the theme's border color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    horizontal: bool,
    thickness: f32,
    color: Option<Color>,
}

/// A line across the width, one logical pixel thick.
pub fn horizontal_rule() -> Rule {
    Rule {
        horizontal: true,
        thickness: 1.0,
        color: None,
    }
}

/// A line down the height, one logical pixel thick.
pub fn vertical_rule() -> Rule {
    Rule {
        horizontal: false,
        ..horizontal_rule()
    }
}

impl Rule {
    /// The thickness in logical pixels; never thinner than one physical pixel.
    #[must_use]
    pub fn thickness(mut self, thickness: f32) -> Self {
        self.thickness = thickness;
        self
    }

    /// The color.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

impl<M> Widget<M> for Rule {
    fn sizing(&self) -> Sizing {
        if self.horizontal {
            Sizing {
                width: Length::Fill,
                height: Length::Fixed(self.thickness),
            }
        } else {
            Sizing {
                width: Length::Fixed(self.thickness),
                height: Length::Fill,
            }
        }
    }

    fn layout(&self, _cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let sizing = <Self as Widget<M>>::sizing(self);
        Node::new(limits.resolve(sizing.width, sizing.height, Size::ZERO))
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let color = self.color.unwrap_or(cx.theme().border);
        let mut rect = cx.snap(node.bounds());
        // At least one physical pixel, so the line never vanishes at a fractional scale.
        if self.horizontal && rect.height() == 0 {
            rect.y1 = rect.y0 + 1;
        } else if !self.horizontal && rect.width() == 0 {
            rect.x1 = rect.x0 + 1;
        }
        cx.scene.fill(crate::geometry::to_render(rect), color);
    }
}

impl<'a, M> From<Rule> for Element<'a, M> {
    fn from(rule: Rule) -> Self {
        Element::new(rule)
    }
}
