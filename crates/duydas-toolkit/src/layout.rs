//! The layout model: lengths, limits and the node tree a layout pass produces.

use std::ops::Range;
use std::sync::Arc;

use duydas_sys::window::Cursor;

use crate::geometry::{Padding, Rect, Size, snap};
use crate::id::Id;
use crate::text::Paragraph;

/// How long a widget wants to be along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Length {
    /// As long as its content.
    #[default]
    Shrink,
    /// All the room its parent can give; siblings that fill share it equally. Under an unbounded
    /// limit, such as the content of a scrollable along its axis, it shrinks.
    Fill,
    /// Like [`Fill`](Self::Fill), with a share proportional to the portion.
    FillPortion(u16),
    /// This many logical pixels, within the limits.
    Fixed(f32),
}

impl Length {
    /// The fill portion: 0 for lengths that do not fill.
    pub fn portion(self) -> u16 {
        match self {
            Self::Fill => 1,
            // A portion of 0 would fill without a share; it counts as 1.
            Self::FillPortion(n) => n.max(1),
            Self::Shrink | Self::Fixed(_) => 0,
        }
    }
}

impl From<f32> for Length {
    fn from(pixels: f32) -> Self {
        Self::Fixed(pixels)
    }
}

/// A widget's preferred lengths.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sizing {
    /// Along x.
    pub width: Length,
    /// Along y.
    pub height: Length,
}

/// Where something sits along an axis in the room it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Alignment {
    /// At the start: left or top.
    #[default]
    Start,
    /// Centred.
    Center,
    /// At the end: right or bottom.
    End,
}

impl Alignment {
    /// The offset of something `size` long in `space`.
    pub fn offset(self, space: f32, size: f32) -> f32 {
        let free = (space - size).max(0.0);
        match self {
            Self::Start => 0.0,
            Self::Center => (free / 2.0).floor(),
            Self::End => free,
        }
    }
}

/// The smallest and largest size a widget may take. The largest may be infinite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    min: Size,
    max: Size,
}

impl Limits {
    /// Limits from a minimum and a maximum; a minimum above the maximum is lowered to it.
    pub fn new(min: Size, max: Size) -> Self {
        let max = Size::new(nonneg(max.width), nonneg(max.height));
        Self {
            min: Size::new(
                nonneg(min.width).min(max.width),
                nonneg(min.height).min(max.height),
            ),
            max,
        }
    }

    /// Exactly this size.
    pub fn exact(size: Size) -> Self {
        Self::new(size, size)
    }

    /// The smallest size.
    pub fn min(&self) -> Size {
        self.min
    }

    /// The largest size.
    pub fn max(&self) -> Size {
        self.max
    }

    /// The limits with the width set by a length: fixed, filling (when bounded) or unchanged.
    pub fn width(self, length: Length) -> Self {
        let (min, max) = axis(self.min.width, self.max.width, length);
        Self::new(
            Size::new(min, self.min.height),
            Size::new(max, self.max.height),
        )
    }

    /// The limits with the height set by a length.
    pub fn height(self, length: Length) -> Self {
        let (min, max) = axis(self.min.height, self.max.height, length);
        Self::new(
            Size::new(self.min.width, min),
            Size::new(self.max.width, max),
        )
    }

    /// The limits with the width at most `width`.
    pub fn max_width(self, width: f32) -> Self {
        Self::new(
            self.min,
            Size::new(self.max.width.min(width), self.max.height),
        )
    }

    /// The limits with the height at most `height`.
    pub fn max_height(self, height: f32) -> Self {
        Self::new(
            self.min,
            Size::new(self.max.width, self.max.height.min(height)),
        )
    }

    /// The limits of the content inside this padding.
    pub fn shrink(self, padding: Padding) -> Self {
        let less = |size: Size| {
            Size::new(
                size.width - padding.horizontal(),
                size.height - padding.vertical(),
            )
        };
        Self::new(less(self.min), less(self.max))
    }

    /// The limits with no minimum.
    pub fn loose(self) -> Self {
        Self::new(Size::ZERO, self.max)
    }

    /// The size within these limits of a widget with these lengths and this content size.
    pub fn resolve(&self, width: Length, height: Length, content: Size) -> Size {
        Size::new(
            resolve(self.min.width, self.max.width, width, content.width),
            resolve(self.min.height, self.max.height, height, content.height),
        )
    }

    /// The size clamped into the limits.
    pub fn clamp(&self, size: Size) -> Size {
        Size::new(
            clamp(size.width, self.min.width, self.max.width),
            clamp(size.height, self.min.height, self.max.height),
        )
    }
}

fn nonneg(v: f32) -> f32 {
    if v > 0.0 { v } else { 0.0 }
}

/// Like `f32::clamp`, but NaN lands on the minimum and the bounds never panic.
fn clamp(v: f32, min: f32, max: f32) -> f32 {
    let v = if v.is_nan() { min } else { v };
    v.max(min).min(max)
}

fn axis(min: f32, max: f32, length: Length) -> (f32, f32) {
    match length {
        Length::Fixed(v) => {
            let v = clamp(v, min, max);
            (v, v)
        }
        Length::Fill | Length::FillPortion(_) if max.is_finite() => (max, max),
        _ => (min, max),
    }
}

fn resolve(min: f32, max: f32, length: Length, content: f32) -> f32 {
    match length {
        Length::Fixed(v) => clamp(v, min, max),
        Length::Fill | Length::FillPortion(_) if max.is_finite() => max,
        _ => clamp(content, min, max),
    }
}

/// What a widget takes part in besides drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Interest {
    /// It looks different under the pointer, so hover changes redraw it.
    pub hover: bool,
    /// It does so only beside what it clips, which is where its scroll bar is.
    pub(crate) hover_beside: bool,
    /// It looks different while the pointer is anywhere in it, also over something that cares about
    /// hover itself.
    pub hover_within: bool,
    /// Tab and clicks can focus it.
    pub focusable: bool,
    /// Tab goes past it, unless the keys are on the row of a
    /// [browsable list](crate::widgets::VirtualList::browsable) that it is in. What the row is called
    /// says nothing of it either, but for [`names_row`](Self::names_row).
    pub in_row: bool,
    /// It is only seen while its row is, so to say: under the pointer, or with the keys in it.
    pub(crate) is_quiet: bool,
    /// The text in it is part of what the row is called all the same.
    pub names_row: bool,
    /// The list last had the keys on that row.
    pub(crate) in_current_row: bool,
    /// They are there now.
    pub(crate) row_keys: RowKeys,
    /// It takes the focus of what goes away inside it.
    pub(crate) inherits_focus: bool,
    /// It takes the focus of what goes away anywhere, if nothing around that does.
    pub(crate) catches_focus: bool,
    /// It takes text from input methods while focused.
    pub ime: bool,
    /// What is typed into it is a secret.
    pub secret: bool,
    /// The cursor to show over it.
    pub cursor: Option<Cursor>,
}

/// What of a [browsable list](crate::widgets::VirtualList::browsable) has the keyboard, for its
/// current row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RowKeys {
    /// Nothing.
    #[default]
    Away,
    /// The list, which goes from row to row.
    OnList,
    /// Something in the row.
    Inside,
}

impl Interest {
    /// That of what only looks different under the pointer.
    pub fn hover() -> Self {
        Self {
            hover: true,
            ..Self::default()
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Tab stops at it.
    pub(crate) fn is_tab_stop(&self) -> bool {
        self.focusable && (!self.in_row || self.in_current_row)
    }
}

/// A laid-out widget: its bounds, its children's nodes and what the toolkit needs to know about
/// it between passes.
///
/// While a widget lays out, its children's bounds are relative to its own top-left corner. The
/// toolkit then makes every bound absolute, in logical window pixels before any scrolling, which
/// is what [`Widget::draw`](crate::Widget::draw) and [`Widget::event`](crate::Widget::event)
/// see.
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub(crate) id: Option<Id>,
    pub(crate) bounds: Rect,
    pub(crate) children: Vec<Node>,
    pub(crate) interest: Interest,
    pub(crate) clip: Option<Rect>,
    /// What scrolls to something in it shows all of it.
    pub(crate) whole: bool,
    /// How far the children are scrolled up, in logical pixels.
    pub(crate) offset: f32,
    /// The children may be scrolled, also if they are not now.
    pub(crate) scrolls: bool,
    /// The same in physical pixels, worked out from the snapped edges once the node's place is
    /// known (see `finish`).
    pub(crate) scroll: i32,
    pub(crate) paragraph: Option<Arc<Paragraph>>,
    /// Nothing is called after that text.
    pub(crate) is_untold: bool,
    pub(crate) order: Range<u32>,
    /// The type of the widget that laid it out.
    pub(crate) kind: &'static str,
    /// How tall the scrolled content is, when the children do not say: a list that lays out
    /// only the rows in view.
    pub(crate) extent: Option<f32>,
    /// What the widget that laid the node out keeps with it.
    pub(crate) tag: u64,
    /// Space after the lowest child that belongs to the scrolled content, when no extent is
    /// given: a list's bottom padding.
    pub(crate) trailing: f32,
}

impl Node {
    /// A node of this size, without children.
    pub fn new(size: Size) -> Self {
        Self {
            bounds: Rect::from_size(size),
            ..Self::default()
        }
    }

    /// A node of this size with children, whose bounds are relative to it.
    pub fn with_children(size: Size, children: Vec<Node>) -> Self {
        Self {
            children,
            ..Self::new(size)
        }
    }

    /// The node with what its widget takes part in.
    pub fn interest(mut self, interest: Interest) -> Self {
        self.interest = interest;
        self
    }

    /// It is the current row: Tab stops at all in it that can have the focus.
    pub(crate) fn be_current_row(&mut self, keys: RowKeys) {
        self.interest.in_current_row = true;
        self.interest.row_keys = keys;
        // Another list in it says itself which of its rows is the one.
        if !self.interest.inherits_focus {
            for child in &mut self.children {
                child.be_current_row(keys);
            }
        }
    }

    /// The node with its children clipped to `rect`, relative to the node.
    pub fn clip(mut self, rect: Rect) -> Self {
        self.clip = Some(rect);
        self
    }

    /// What scrolls to something in this node shows all of it, if there is room.
    #[must_use]
    pub fn whole(mut self, whole: bool) -> Self {
        self.whole = whole;
        self
    }

    /// The node with its children moved up by `offset` logical pixels: a scroll offset. It is
    /// drawn and hit-tested in whole physical pixels, and at the end of the content it lands
    /// exactly on the content's last row.
    pub fn scroll(mut self, offset: f32) -> Self {
        self.scrolls = true;
        self.offset = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// The node with its scrolled content this tall, in the children's coordinates, instead of
    /// down to its lowest child: for a widget that lays out only the part of its content in view.
    pub fn extent(mut self, height: f32) -> Self {
        self.extent = height.is_finite().then_some(height.max(0.0));
        self
    }

    /// The node with a number its widget keeps with it, such as which of its layouts made it:
    /// a parent may lay a child out more than once and keep any of the nodes.
    pub fn tagged(mut self, tag: u64) -> Self {
        self.tag = tag;
        self
    }

    /// The number [`tagged`](Self::tagged) gave the node; 0 by default.
    pub fn tag(&self) -> u64 {
        self.tag
    }

    /// The node with laid-out text.
    pub fn paragraph(mut self, paragraph: Arc<Paragraph>) -> Self {
        self.paragraph = Some(paragraph);
        self
    }

    /// The widget's id. Set by the toolkit once the widget has laid out.
    pub fn id(&self) -> Id {
        self.id.unwrap_or(Id::ROOT)
    }

    /// The bounds.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// The size.
    pub fn size(&self) -> Size {
        self.bounds.size()
    }

    /// Moves the node, relative to its parent while laying out.
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.bounds.x = x;
        self.bounds.y = y;
    }

    /// The children's nodes.
    pub fn children(&self) -> &[Node] {
        &self.children
    }

    /// The laid-out text, for text widgets.
    pub fn text(&self) -> Option<&Arc<Paragraph>> {
        self.paragraph.as_ref()
    }

    /// Where the node with this id shows, relative to this node, while laying out: this node
    /// itself or a descendant, moved by the scrollables on the way (`scale` converts their
    /// physical offsets) and cut to their viewports.
    pub fn find(&self, id: Id) -> Option<Rect> {
        self.find_scrolled(id, 1.0, 0.0).map(|(rect, _)| rect)
    }

    /// [`find`](Self::find), and how many nodes between are scrolled by a fraction of a
    /// physical pixel at `scale`: each may move the rectangle by up to a pixel where it is
    /// drawn. It is the place of the [`whole`](Self::whole) node around it if that is no taller
    /// than `room`.
    pub(crate) fn find_scrolled(&self, id: Id, scale: f32, room: f32) -> Option<(Rect, u32)> {
        if self.id == Some(id) {
            return Some((Rect::from_size(self.size()), 0));
        }
        self.children.iter().find_map(|child| {
            let (found, levels) = child.find_scrolled(id, scale, room)?;
            let rect = Rect {
                x: found.x + child.bounds.x,
                y: found.y + child.bounds.y - self.offset,
                ..found
            };
            let rect = match self.clip {
                Some(clip) => rect.intersect(clip),
                None => rect,
            };
            let rect = if self.whole && self.size().height <= room {
                Rect::from_size(self.size())
            } else {
                rect
            };
            let rounded = (self.offset * scale).fract() != 0.0;
            Some((rect, levels + u32::from(rounded)))
        })
    }

    /// The bounds of the node with this id once they are absolute: this node or one in it, but not in
    /// anything that scrolls by itself.
    pub(crate) fn find_absolute(&self, id: Id) -> Option<Rect> {
        if self.id == Some(id) {
            return Some(self.bounds);
        }
        let children = self.children.iter().filter(|_| !self.scrolls);
        children.into_iter().find_map(|it| it.find_absolute(id))
    }

    /// [`find`](Self::find), but not in anything that scrolls by itself.
    pub(crate) fn find_unscrolled(&self, id: Id) -> Option<Rect> {
        if self.id == Some(id) {
            return Some(Rect::from_size(self.size()));
        }
        if self.scrolls {
            return None;
        }
        self.children.iter().find_map(|child| {
            let found = child.find_unscrolled(id)?;
            Some(Rect {
                x: found.x + child.bounds.x,
                y: found.y + child.bounds.y,
                ..found
            })
        })
    }

    /// Whether the node is the one with this preorder index, or one of its ancestors.
    pub(crate) fn holds(&self, order: u32) -> bool {
        self.order.contains(&order)
    }

    /// Makes the bounds absolute, numbers the nodes in preorder from `next`, and turns scroll
    /// offsets into physical pixels at `scale`.
    pub(crate) fn finish(&mut self, x: f32, y: f32, next: &mut u32, scale: f32) {
        let top = self.bounds.y + y;
        if self.offset > 0.0 {
            self.scroll = self.physical_scroll(top, scale);
        }
        self.bounds.x += x;
        self.bounds.y = top;
        if let Some(clip) = &mut self.clip {
            clip.x += self.bounds.x;
            clip.y += top;
        }
        let start = *next;
        *next += 1;
        let (x, y) = (self.bounds.x, top);
        for child in &mut self.children {
            child.finish(x, y, next, scale);
        }
        self.order = start..*next;
    }

    /// The scroll offset in physical pixels, for a node whose top is at `top`: the snapped
    /// distance the content moves, never past the distance between the snapped bottom edges
    /// of the content and the viewport, and exactly that at the end, so the last row of the
    /// content is reached and never followed by a blank one.
    fn physical_scroll(&self, top: f32, scale: f32) -> i32 {
        let trailing = self.trailing;
        let (content, edge) = match self.extent {
            Some(extent) => (extent, snap(top + extent, scale)),
            // Each child's bottom edge rounded as it will be drawn: its top is placed first and
            // its height added after, and in f32 the order can move the edge by a pixel.
            None => self
                .children
                .iter()
                .fold((0.0_f32, snap(top, scale)), |(c, e), child| {
                    let drawn = ((child.bounds.y + top) + child.bounds.height) + trailing;
                    (
                        c.max(child.bounds.bottom() + trailing),
                        e.max(snap(drawn, scale)),
                    )
                }),
        };
        // The viewport's bottom edge as the clip will be drawn, in the same order.
        let (viewport, viewport_edge) = match self.clip {
            Some(c) => (c.bottom(), snap((c.y + top) + c.height, scale)),
            None => (self.bounds.height, snap(top + self.bounds.height, scale)),
        };
        let end = (edge - viewport_edge).max(0);
        if self.offset >= content - viewport {
            end
        } else {
            (snap(top + self.offset, scale) - snap(top, scale)).clamp(0, end)
        }
    }

    pub(crate) fn has_interest(&self) -> bool {
        !self.interest.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_resolve_within_limits() {
        let limits = Limits::new(Size::new(10.0, 0.0), Size::new(100.0, f32::INFINITY));
        let content = Size::new(40.0, 30.0);
        assert_eq!(
            limits.resolve(Length::Shrink, Length::Shrink, content),
            Size::new(40.0, 30.0)
        );
        assert_eq!(
            limits.resolve(Length::Fill, Length::Fill, content),
            Size::new(100.0, 30.0),
            "filling an unbounded axis shrinks"
        );
        assert_eq!(
            limits.resolve(Length::Fixed(500.0), Length::Fixed(-5.0), content),
            Size::new(100.0, 0.0)
        );
        assert_eq!(
            limits.resolve(Length::Fixed(5.0), Length::Shrink, content),
            Size::new(10.0, 30.0)
        );
        assert_eq!(
            limits.resolve(Length::Shrink, Length::Shrink, Size::new(f32::NAN, 1.0)),
            Size::new(10.0, 1.0)
        );
    }

    #[test]
    fn limits_narrow_and_never_invert() {
        let limits = Limits::new(Size::new(50.0, 50.0), Size::new(20.0, 100.0));
        assert_eq!(limits.min(), Size::new(20.0, 50.0));
        let padded = Limits::exact(Size::new(10.0, 10.0)).shrink(Padding::all(8.0));
        assert_eq!((padded.min(), padded.max()), (Size::ZERO, Size::ZERO));
        let fixed = Limits::new(Size::ZERO, Size::new(100.0, 100.0)).width(Length::Fixed(30.0));
        assert_eq!((fixed.min().width, fixed.max().width), (30.0, 30.0));
    }

    #[test]
    fn alignment_offsets_stay_on_whole_pixels_when_centring() {
        assert_eq!(Alignment::Center.offset(11.0, 4.0), 3.0);
        assert_eq!(Alignment::End.offset(11.0, 4.0), 7.0);
        assert_eq!(Alignment::End.offset(3.0, 4.0), 0.0);
    }

    fn scrolled(viewport: f32, content: f32, offset: f32, top: f32) -> i32 {
        let mut node = Node::with_children(
            Size::new(10.0, viewport),
            vec![Node::new(Size::new(10.0, content))],
        )
        .clip(Rect::new(0.0, 0.0, 10.0, viewport))
        .scroll(offset);
        node.finish(0.0, top, &mut 0, 1.0);
        node.scroll
    }

    #[test]
    fn the_end_is_taken_from_edges_as_they_are_drawn() {
        // A clip and a child 20 px down, finished at a top a millionth of a pixel down: their
        // bottom edges snap to 25 and 28 as drawn, so the end scrolls 3 pixels.
        let tiny = 1.0 / 1_048_576.0;
        let mut child = Node::new(Size::new(10.0, 8.5 - 2.0 * tiny));
        child.move_to(0.0, 20.0);
        let mut node = Node::with_children(Size::new(10.0, 30.0), vec![child])
            .clip(Rect::new(0.0, 20.0, 10.0, 5.5 - 2.0 * tiny))
            .scroll(3.0);
        node.finish(0.0, tiny, &mut 0, 1.0);
        assert_eq!(node.scroll, 3);
    }

    #[test]
    fn scroll_offsets_never_pass_the_last_physical_row() {
        // Edges at 100.6 and 101.4 both snap to 101: nothing to scroll, even mid-way.
        assert_eq!(scrolled(100.6, 101.4, 0.6, 0.0), 0);
        assert_eq!(scrolled(100.6, 101.4, 0.8, 0.0), 0);
        assert_eq!(scrolled(100.0, 100.2, 0.2, 0.4), 1);
        assert_eq!(scrolled(100.0, 300.0, 50.4, 0.0), 50);
        assert_eq!(scrolled(100.0, 300.0, 200.0, 0.3), 200);
        assert_eq!(scrolled(100.0, 300.0, f32::NAN, 0.0), 0);
    }

    #[test]
    fn finishing_makes_bounds_absolute_and_numbers_preorder() {
        let mut leaf = Node::new(Size::new(5.0, 5.0));
        leaf.move_to(2.0, 3.0);
        let mut middle = Node::with_children(Size::new(20.0, 20.0), vec![leaf]);
        middle.move_to(10.0, 10.0);
        let other = Node::new(Size::new(1.0, 1.0));
        let mut root = Node::with_children(Size::new(100.0, 100.0), vec![middle, other]);
        let mut next = 0;
        root.finish(0.0, 0.0, &mut next, 1.0);
        assert_eq!(next, 4);
        assert_eq!(root.order, 0..4);
        assert_eq!(root.children[0].order, 1..3);
        assert_eq!(
            root.children[0].children[0].bounds,
            Rect::new(12.0, 13.0, 5.0, 5.0)
        );
        assert_eq!(root.children[1].order, 3..4);
    }
}
