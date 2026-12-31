//! A box around one child: padding, background, border and alignment.

use duydas_render::Color;

use crate::Element;
use crate::access::AccessCx;
use crate::event::{Event, Status};
use crate::fade::Fade;
use crate::geometry::{Padding, Size};
use crate::layout::{Alignment, Interest, Length, Limits, Node, Sizing};
use crate::theme::mix;
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

/// How a container looks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ContainerStyle {
    /// The fill behind the content.
    pub background: Option<Color>,
    /// The border color and width in logical pixels.
    pub border: Option<(Color, f32)>,
    /// The corner radius in logical pixels.
    pub radius: f32,
    /// The default text color inside.
    pub text_color: Option<Color>,
    /// The fill while the pointer is in it, or the keys are on the row of a
    /// [browsable list](super::VirtualList::browsable) that it is. Otherwise
    /// [quiet buttons](super::ButtonStyle::Quiet) in it are not seen, and work all the same.
    pub attended: Option<Color>,
}

/// A box around one child.
#[derive(Debug)]
pub struct Container<'a, M> {
    content: Element<'a, M>,
    padding: Padding,
    width: Length,
    height: Length,
    max_width: f32,
    max_height: f32,
    align_x: Alignment,
    align_y: Alignment,
    style: ContainerStyle,
    clip: bool,
    whole: bool,
    halo: Option<(Color, f32, bool)>,
}

/// What a container keeps, if something in its look comes and goes.
#[derive(Debug, Default)]
struct State {
    attended: Fade,
    halo: Fade,
}

/// A box around `content`, shrinking to it.
pub fn container<'a, M>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    Container {
        content: content.into(),
        padding: Padding::ZERO,
        width: Length::Shrink,
        height: Length::Shrink,
        max_width: f32::INFINITY,
        max_height: f32::INFINITY,
        align_x: Alignment::Start,
        align_y: Alignment::Start,
        style: ContainerStyle::default(),
        clip: false,
        whole: false,
        halo: None,
    }
}

impl<M> Container<'_, M> {
    /// Space between the edges and the content.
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

    /// The widest the container may be, in logical pixels.
    #[must_use]
    pub fn max_width(mut self, width: f32) -> Self {
        self.max_width = width;
        self
    }

    /// The tallest the container may be, in logical pixels.
    #[must_use]
    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = height;
        self
    }

    /// Where the content sits across the width.
    #[must_use]
    pub fn align_x(mut self, alignment: Alignment) -> Self {
        self.align_x = alignment;
        self
    }

    /// Where the content sits down the height.
    #[must_use]
    pub fn align_y(mut self, alignment: Alignment) -> Self {
        self.align_y = alignment;
        self
    }

    /// The look.
    #[must_use]
    pub fn style(mut self, style: ContainerStyle) -> Self {
        self.style = style;
        self
    }

    /// A background fill.
    #[must_use]
    pub fn background(mut self, color: Color) -> Self {
        self.style.background = Some(color);
        self
    }

    /// When something in the container takes the keys, whatever scrolls to it shows all of the
    /// container if there is room: a field together with what is said about it.
    #[must_use]
    pub fn whole(mut self, whole: bool) -> Self {
        self.whole = whole;
        self
    }

    /// A line of this color and width along the edge, above the content, while `is_on`. It comes and
    /// goes softly.
    #[must_use]
    pub fn halo(mut self, color: Color, width: f32, is_on: bool) -> Self {
        self.halo = Some((color, width, is_on));
        self
    }

    /// Clips the content to the container.
    #[must_use]
    pub fn clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }
}

impl<M> Widget<M> for Container<'_, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits
            .max_width(self.max_width)
            .max_height(self.max_height)
            .width(self.width)
            .height(self.height);
        if self.style.attended.is_some() || self.halo.is_some() {
            cx.state::<State>();
        }
        let id = cx.child_id(&self.content);
        let mut child = cx.layout_child(id, &self.content, &limits.shrink(self.padding).loose());
        let padded = Size::new(
            child.size().width + self.padding.horizontal(),
            child.size().height + self.padding.vertical(),
        );
        let size = limits.resolve(self.width, self.height, padded);
        let inner = Size::new(
            size.width - self.padding.horizontal(),
            size.height - self.padding.vertical(),
        );
        child.move_to(
            self.padding.left + self.align_x.offset(inner.width, child.size().width),
            self.padding.top + self.align_y.offset(inner.height, child.size().height),
        );
        let node = Node::with_children(size, vec![child])
            .whole(self.whole)
            .interest(Interest {
                hover_within: self.style.attended.is_some(),
                ..Interest::default()
            });
        if self.clip {
            let clip = crate::geometry::Rect::from_size(size);
            node.clip(clip)
        } else {
            node
        }
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let bounds = node.bounds();
        let is_attended = cx.is_attended(node);
        let store = cx.store;
        let state = store.get::<State>(node.id());
        let fill = match self.style.attended {
            Some(color) => {
                let much = match state {
                    Some(state) => state.attended.amount(cx, is_attended, false),
                    None => f32::from(u8::from(is_attended)),
                };
                // On the way it is a color of its own, not one that lets something through: what
                // scrolls inside may clear to it.
                let behind = self.style.background.unwrap_or_else(|| cx.background());
                match much {
                    0.0 => self.style.background,
                    much if behind.a == u8::MAX => Some(mix(behind, color, much)),
                    _ => Some(color.with_alpha((f32::from(color.a) * much).round() as u8)),
                }
            }
            None => self.style.background,
        };
        if let Some(background) = fill {
            if self.style.radius > 0.0 {
                cx.fill_rounded(bounds, self.style.radius, background);
            } else {
                cx.fill(bounds, background);
            }
        }
        if let Some((color, width)) = self.style.border {
            cx.stroke(bounds, self.style.radius, width, color);
        }
        let [child] = node.children() else {
            return;
        };
        // What a scroll layer inside may clear to: the fill, if the padding keeps the content
        // off its rounded corners and its border; otherwise nothing known.
        // Judged in physical pixels: the padding counts only in whole pixels, as snapping may
        // lose a fraction, and a border is drawn at least one pixel wide.
        let scale = cx.scale();
        let border = self
            .style
            .border
            .map_or(0.0, |(_, width)| (width * scale).max(1.0));
        let edges = (self.style.radius * scale).max(border);
        let clear_of_edges = (self.padding.min() * scale).floor() >= edges;
        let background = match fill {
            Some(color) if clear_of_edges && color.a == u8::MAX => color,
            None if clear_of_edges => cx.background(),
            _ => Color::TRANSPARENT,
        };
        let text_color = self.style.text_color.unwrap_or_else(|| cx.text_color());
        cx.with_background(background, |cx| {
            cx.with_text_color(text_color, |cx| {
                // One without that look changes nothing for what is in it.
                let is_seen = match self.style.attended {
                    Some(_) => is_attended,
                    None => cx.sees_quiet,
                };
                cx.with_quiet(is_seen, |cx| {
                    if self.clip {
                        cx.with_clip(bounds, |cx| cx.draw_child(&self.content, child));
                    } else {
                        cx.draw_child(&self.content, child);
                    }
                });
            });
        });
        if let Some((color, width, is_on)) = self.halo {
            let much = match state {
                Some(state) => state.halo.amount(cx, is_on, false),
                None => f32::from(u8::from(is_on)),
            };
            if much > 0.0 {
                let color = color.with_alpha((f32::from(color.a) * much).round() as u8);
                cx.stroke(bounds, self.style.radius, width, color);
            }
        }
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        match (self.clip, node.clip) {
            (true, Some(clip)) => {
                cx.forward_scrolled(std::slice::from_ref(&self.content), node, event, clip)
            }
            _ => cx.forward(std::slice::from_ref(&self.content), node.children(), event),
        }
    }
    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(std::slice::from_ref(&self.content), node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        cx.forward(std::slice::from_ref(&self.content), node);
    }
}

impl<'a, M: 'a> From<Container<'a, M>> for Element<'a, M> {
    fn from(container: Container<'a, M>) -> Self {
        Element::new(container)
    }
}
