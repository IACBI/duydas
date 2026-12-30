//! Text.

use std::borrow::Cow;

use duydas_render::Color;
use duydas_sys::access::{Node as AccessNode, Role};
use duydas_text::layout::{Align, LineHeight};

use crate::access::AccessCx;
use crate::event::{Event, Status};
use crate::layout::{Length, Limits, Node, Sizing};
use crate::text::{TextStyle, Weight};
use crate::widget::{DrawCx, EventCx, LayoutCx, Widget};
use crate::{Element, Point, Size};

/// A paragraph of text that wraps at the width it is given.
#[derive(Debug, Clone)]
pub struct Text<'a> {
    content: Cow<'a, str>,
    style: TextStyle,
    color: Option<Color>,
    heading: Option<u8>,
    is_secret: bool,
    is_unseen: bool,
    is_untold: bool,
    width: Length,
    height: Length,
}

/// Text, 15 logical pixels by default, in the surrounding text color.
pub fn text<'a>(content: impl Into<Cow<'a, str>>) -> Text<'a> {
    Text {
        content: content.into(),
        style: TextStyle::default(),
        color: None,
        heading: None,
        is_secret: false,
        is_unseen: false,
        is_untold: false,
        width: Length::Shrink,
        height: Length::Shrink,
    }
}

impl Text<'_> {
    /// The font size in logical pixels.
    #[must_use]
    pub fn size(mut self, size: f32) -> Self {
        self.style.size = size;
        self
    }

    /// The weight.
    #[must_use]
    pub fn weight(mut self, weight: Weight) -> Self {
        self.style.weight = weight;
        self
    }

    /// The line height.
    #[must_use]
    pub fn line_height(mut self, line_height: LineHeight) -> Self {
        self.style.line_height = line_height;
        self
    }

    /// Where lines sit across the width.
    #[must_use]
    pub fn align(mut self, align: Align) -> Self {
        self.style.align = align;
        self
    }

    /// The color, instead of the surrounding text color.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Makes the text a heading of this level, from 1 to 9, which screen readers move by. It
    /// looks the same.
    #[must_use]
    pub fn heading(mut self, level: u8) -> Self {
        self.heading = Some(level.clamp(1, 9));
        self
    }

    /// Keeps nothing of the text once it is not shown any more. Everyone can still read it on the
    /// screen, and assistive technology too.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.is_secret = true;
        self
    }

    /// Takes no room and is not drawn, but assistive technology is told it, and what it is in is
    /// called after it: for what everyone else sees from where the text stands.
    #[must_use]
    pub fn unseen(mut self) -> Self {
        self.is_unseen = true;
        self
    }

    /// Is drawn, but assistive technology is not told of it, and nothing is called after it: for what
    /// only repeats something beside it.
    #[must_use]
    pub fn untold(mut self) -> Self {
        self.is_untold = true;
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
}

impl<M> Widget<M> for Text<'_> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width).height(self.height);
        let scale = cx.scale();
        let max = limits.max().width;
        let width = max.is_finite().then_some(max * scale);
        let mut laid = |width| {
            if self.is_secret {
                cx.secret_paragraph(&self.content, &self.style, width)
            } else {
                cx.paragraph(&self.content, &self.style, width)
            }
        };
        let mut paragraph = laid(width);
        let size = limits.resolve(self.width, self.height, paragraph.size());
        // Lines are placed across the width they were broken at; lay them out again at the
        // final width so alignment (and right-to-left text) lands inside the box. The content's
        // own width, in physical pixels exactly, breaks no line that fit before.
        let final_width = if size.width == paragraph.size().width {
            paragraph.layout().width()
        } else {
            size.width * scale
        };
        if paragraph.width() != Some(final_width) {
            paragraph = laid(Some(final_width));
        }
        let size = if self.is_unseen { Size::ZERO } else { size };
        let mut node = Node::new(size).paragraph(paragraph);
        node.is_untold = self.is_untold;
        node
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        if let Some(paragraph) = node.text().filter(|_| !self.is_unseen) {
            let color = self.color.unwrap_or_else(|| cx.text_color());
            let bounds = node.bounds();
            let size = paragraph.size();
            // Text that does not fit the box it got (a grapheme wider than the width, more lines
            // than the height) is cut to the box rather than drawn over its neighbours.
            if size.width > bounds.width || size.height > bounds.height {
                cx.with_clip(bounds, |cx| {
                    cx.paragraph(paragraph, Point::new(bounds.x, bounds.y), color);
                });
            } else {
                cx.paragraph(paragraph, Point::new(bounds.x, bounds.y), color);
            }
        }
    }

    fn event(&self, _cx: &mut EventCx<'_, M>, _node: &Node, _event: &Event) -> Status {
        Status::Ignored
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        if !self.content.is_empty() && !self.is_untold && !cx.is_naming() {
            let role = self.heading.map_or(Role::Text, Role::Heading);
            cx.add(node, AccessNode::new(role).name(&*self.content));
        }
    }
}

impl<'a, M> From<Text<'a>> for Element<'a, M> {
    fn from(text: Text<'a>) -> Self {
        Element::new(text)
    }
}
