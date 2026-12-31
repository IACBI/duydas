//! Lines of small things.

use crate::Element;
use crate::access::AccessCx;
use crate::event::{Event, Status};
use crate::geometry::Size;
use crate::layout::{Alignment, Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

/// Children side by side, in as many lines as it takes, each in the middle of its line's height unless
/// it is [told otherwise](Self::align_items). One that fills across is as wide as there is room.
#[derive(Debug)]
pub struct Wrap<'a, M> {
    children: Vec<Element<'a, M>>,
    spacing: f32,
    align_items: Alignment,
}

/// Children side by side, in as many lines as it takes.
pub fn wrap<'a, M>(children: impl IntoIterator<Item = Element<'a, M>>) -> Wrap<'a, M> {
    Wrap {
        children: children.into_iter().collect(),
        spacing: 0.0,
        align_items: Alignment::Center,
    }
}

impl<M> Wrap<'_, M> {
    /// Space between children and between lines, in logical pixels.
    #[must_use]
    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = if spacing.is_finite() {
            spacing.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Where each child is in the height of its line.
    #[must_use]
    pub fn align_items(mut self, alignment: Alignment) -> Self {
        self.align_items = alignment;
        self
    }
}

impl<M> Widget<M> for Wrap<'_, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: Length::Shrink,
            height: Length::Shrink,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let ids = cx.child_ids(&self.children);
        let room = limits.max().width;
        let child_limits = Limits::new(Size::ZERO, Size::new(room, f32::INFINITY));
        let mut nodes: Vec<Node> = Vec::with_capacity(self.children.len());
        // Where the line begins, and how much of it is taken.
        let (mut first, mut top, mut used, mut height) = (0, 0.0, 0.0_f32, 0.0_f32);
        let mut width = 0.0_f32;
        let end_line = |line: &mut [Node], top: f32, height: f32| {
            for node in line {
                let left = node.bounds().x;
                let down = self.align_items.offset(height, node.size().height);
                node.move_to(left, top + down.floor());
            }
        };
        for (id, child) in ids.into_iter().zip(&self.children) {
            let mut node = cx.layout_child(id, child, &child_limits);
            let size = node.size();
            let mut left = used;
            if nodes.len() > first {
                left += self.spacing;
                if left + size.width > room {
                    end_line(&mut nodes[first..], top, height);
                    first = nodes.len();
                    top += height + self.spacing;
                    (left, height) = (0.0, 0.0);
                }
            }
            node.move_to(left, 0.0);
            used = left + size.width;
            width = width.max(used);
            height = height.max(size.height);
            nodes.push(node);
        }
        end_line(&mut nodes[first..], top, height);
        let content = Size::new(width, top + height);
        let size = limits.resolve(Length::Shrink, Length::Shrink, content);
        Node::with_children(size, nodes)
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        for (child, child_node) in self.children.iter().zip(node.children()) {
            cx.draw_child(child, child_node);
        }
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        cx.forward(&self.children, node.children(), event)
    }

    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(&self.children, node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        cx.forward(&self.children, node);
    }
}

impl<'a, M: 'a> From<Wrap<'a, M>> for Element<'a, M> {
    fn from(wrap: Wrap<'a, M>) -> Self {
        Element::new(wrap)
    }
}
