//! Empty space.

use crate::Element;
use crate::geometry::Size;
use crate::layout::{Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, LayoutCx, Widget};

/// Empty space that takes room in a row or column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Space {
    width: Length,
    height: Length,
}

impl Space {
    /// Space of these lengths.
    pub fn new(width: impl Into<Length>, height: impl Into<Length>) -> Self {
        Self {
            width: width.into(),
            height: height.into(),
        }
    }
}

/// Space that fills the width: pushes what follows it in a row to the end.
pub fn horizontal_space() -> Space {
    Space::new(Length::Fill, Length::Shrink)
}

/// Space that fills the height: pushes what follows it in a column to the end.
pub fn vertical_space() -> Space {
    Space::new(Length::Shrink, Length::Fill)
}

impl<M> Widget<M> for Space {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, _cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        Node::new(limits.resolve(self.width, self.height, Size::ZERO))
    }

    fn draw(&self, _cx: &mut DrawCx<'_>, _node: &Node) {}
}

impl<'a, M> From<Space> for Element<'a, M> {
    fn from(space: Space) -> Self {
        Element::new(space)
    }
}
