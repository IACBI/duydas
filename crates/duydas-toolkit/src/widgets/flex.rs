//! Rows and columns.

use crate::Element;
use crate::access::AccessCx;
use crate::event::{Event, Status};
use crate::geometry::{Padding, Size};
use crate::layout::{Alignment, Length, Limits, Node, Sizing};
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

/// Children side by side (a row) or one above the other (a column).
///
/// Children that do not fill lay out first, each with the room the ones before it left, so a
/// paragraph next to a button wraps at the width it will really get. Children that fill then
/// share what is left by portion. Along the other axis, children align as set, and filling ones
/// stretch to the row's height (the column's width).
///
/// Filling means taking the room offered: a child that fills across makes even a shrinking row
/// as tall as the room it gets, as in Iced. Where that room is unbounded, as in a scrollable,
/// the child shrinks instead, and the row is as tall as its other children.
#[derive(Debug)]
pub struct Flex<'a, M> {
    horizontal: bool,
    children: Vec<Element<'a, M>>,
    spacing: f32,
    padding: Padding,
    width: Length,
    height: Length,
    align: Alignment,
}

/// Children side by side.
pub fn row<'a, M>(children: impl IntoIterator<Item = Element<'a, M>>) -> Flex<'a, M> {
    Flex {
        horizontal: true,
        children: children.into_iter().collect(),
        spacing: 0.0,
        padding: Padding::ZERO,
        width: Length::Shrink,
        height: Length::Shrink,
        align: Alignment::Start,
    }
}

/// Children one above the other.
pub fn column<'a, M>(children: impl IntoIterator<Item = Element<'a, M>>) -> Flex<'a, M> {
    Flex {
        horizontal: false,
        ..row(children)
    }
}

impl<'a, M> Flex<'a, M> {
    /// Adds a child at the end.
    #[must_use]
    pub fn push(mut self, child: impl Into<Element<'a, M>>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Space between children, in logical pixels.
    #[must_use]
    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    /// Space around the children.
    #[must_use]
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    /// The width.
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// The height.
    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// Where children sit across the main axis.
    #[must_use]
    pub fn align_items(mut self, alignment: Alignment) -> Self {
        self.align = alignment;
        self
    }

    fn main(&self, size: Size) -> f32 {
        if self.horizontal {
            size.width
        } else {
            size.height
        }
    }

    fn cross(&self, size: Size) -> f32 {
        if self.horizontal {
            size.height
        } else {
            size.width
        }
    }

    fn pack(&self, main: f32, cross: f32) -> Size {
        if self.horizontal {
            Size::new(main, cross)
        } else {
            Size::new(cross, main)
        }
    }

    fn cross_length(&self, sizing: Sizing) -> Length {
        if self.horizontal {
            sizing.height
        } else {
            sizing.width
        }
    }

    fn main_length(&self, sizing: Sizing) -> Length {
        if self.horizontal {
            sizing.width
        } else {
            sizing.height
        }
    }
}

impl<'a, M> Widget<M> for Flex<'a, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width).height(self.height);
        let inner = limits.shrink(self.padding);
        let main_max = self.main(inner.max());
        let cross_max = self.cross(inner.max());
        let gaps = self.spacing * self.children.len().saturating_sub(1) as f32;
        let ids = cx.child_ids(&self.children);
        let mut nodes: Vec<Option<Node>> = vec![None; self.children.len()];
        let mut used = 0.0_f32;
        let mut cross = 0.0_f32;
        let mut portions = 0_u64;
        let fills_across = |child: &Element<'a, M>| {
            matches!(
                self.cross_length(child.widget().sizing()),
                Length::Fill | Length::FillPortion(_)
            )
        };

        // Children that do not fill take what they need, in order.
        for (i, child) in self.children.iter().enumerate() {
            let sizing = child.widget().sizing();
            let portion = if main_max.is_finite() {
                self.main_length(sizing).portion()
            } else {
                0
            };
            if portion > 0 {
                portions += u64::from(portion);
                continue;
            }
            let room = (main_max - gaps - used).max(0.0);
            let child_limits = Limits::new(Size::ZERO, self.pack(room, cross_max));
            let node = cx.layout_child(ids[i], child, &child_limits);
            used += self.main(node.size());
            cross = cross.max(self.cross(node.size()));
            nodes[i] = Some(node);
        }

        // Filling children share the rest by portion; the last takes the rounding remainder.
        if portions > 0 {
            let rest = (main_max - gaps - used).max(0.0);
            let mut given = 0.0_f32;
            let mut seen = 0_u64;
            for (i, child) in self.children.iter().enumerate() {
                if nodes[i].is_some() {
                    continue;
                }
                let portion = u64::from(self.main_length(child.widget().sizing()).portion());
                seen += portion;
                let share = if seen == portions {
                    rest - given
                } else {
                    (rest * portion as f32 / portions as f32).floor()
                };
                given += share;
                let child_limits = Limits::new(self.pack(share, 0.0), self.pack(share, cross_max));
                let node = cx.layout_child(ids[i], child, &child_limits);
                used += self.main(node.size());
                cross = cross.max(self.cross(node.size()));
                nodes[i] = Some(node);
            }
        }

        let content = self.pack(used + gaps, cross);
        let padded = Size::new(
            content.width + self.padding.horizontal(),
            content.height + self.padding.vertical(),
        );
        let size = limits.resolve(self.width, self.height, padded);
        let cross_room = self.cross(size)
            - if self.horizontal {
                self.padding.vertical()
            } else {
                self.padding.horizontal()
            };

        let mut children = Vec::with_capacity(nodes.len());
        let mut main = if self.horizontal {
            self.padding.left
        } else {
            self.padding.top
        };
        for (i, node) in nodes.into_iter().enumerate() {
            let Some(mut node) = node else {
                continue;
            };
            let child = &self.children[i];
            // Children that fill across stretch to the room the row (column) ended up with.
            if fills_across(child) && self.cross(node.size()) != cross_room {
                let main_size = self.main(node.size());
                let exact = Limits::exact(self.pack(main_size, cross_room.max(0.0)));
                node = cx.layout_child(ids[i], child, &exact);
            }
            let offset = self.align.offset(cross_room, self.cross(node.size()));
            if self.horizontal {
                node.move_to(main, self.padding.top + offset);
            } else {
                node.move_to(self.padding.left + offset, main);
            }
            main += self.main(node.size()) + self.spacing;
            children.push(node);
        }
        Node::with_children(size, children)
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

impl<'a, M: 'a> From<Flex<'a, M>> for Element<'a, M> {
    fn from(flex: Flex<'a, M>) -> Self {
        Element::new(flex)
    }
}
