//! Check boxes.

use std::borrow::Cow;

use duydas_render::Color;
use duydas_sys::access::{Node as AccessNode, Role};

use super::button::State;
use super::{Button, Space, button, row, text};
use crate::Element;
use crate::access::{AccessCx, label};
use crate::event::{Event, Status};
use crate::geometry::Rect;
use crate::layout::{Alignment, Limits, Node, Sizing};
use crate::theme::mix;
use crate::widget::{DrawCx, EventCx, LayoutCx, Widget};

/// The side of the box.
const SIDE: f32 = 18.0;
const RADIUS: f32 = 4.0;
/// Around the box and its label, and between them.
const GAP: f32 = 8.0;

/// Something that is on or off, with what it is beside it. A click on either publishes a message,
/// and so do Enter and Space while it has focus. It shows what it is given, so the message has to
/// change that. Without a message it is disabled: it cannot be focused and does not react.
#[derive(Debug)]
pub struct Checkbox<'a, M> {
    is_checked: bool,
    /// The box and its label, and all that happens to them.
    button: Button<'a, M>,
}

/// A check box, which is on if `is_checked`.
pub fn checkbox<'a, M: Clone + 'a>(
    label: impl Into<Cow<'a, str>>,
    is_checked: bool,
) -> Checkbox<'a, M> {
    let content = row([Space::new(SIDE, SIDE).into(), text(label).into()])
        .spacing(GAP)
        .align_items(Alignment::Center);
    Checkbox {
        is_checked,
        button: button(content).padding(GAP),
    }
}

impl<M> Checkbox<'_, M> {
    /// The message that a press publishes, to turn it on or off. It is disabled when there is none.
    #[must_use]
    pub fn on_toggle_maybe(mut self, message: Option<M>) -> Self {
        self.button = self.button.on_press_maybe(message);
        self
    }
}

impl<M: Clone> Widget<M> for Checkbox<'_, M> {
    fn sizing(&self) -> Sizing {
        self.button.sizing()
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        self.button.layout(cx, limits)
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let theme = *cx.theme();
        let is_enabled = self.button.on_press.is_some();
        let dim = |color: Color| {
            if is_enabled {
                color
            } else {
                mix(color, theme.background, 0.45)
            }
        };
        let [content] = node.children() else {
            return;
        };
        let Some(square) = content.children().first().map(Node::bounds) else {
            return;
        };
        let store = cx.store;
        let much = match store.get::<State>(node.id()) {
            Some(state) => state.checked.amount(cx, self.is_checked, false),
            None => f32::from(u8::from(self.is_checked)),
        };
        let soft = |color: Color| color.with_alpha((f32::from(color.a) * much).round() as u8);
        if much < 1.0 {
            // The border of other widgets is too faint to be all that there is to see.
            let edge = if cx.is_hovered(node) {
                theme.text
            } else {
                theme.text_muted
            };
            cx.stroke(square, RADIUS, 1.5, dim(edge));
        }
        if much > 0.0 {
            cx.fill_rounded(square, RADIUS, soft(dim(theme.primary)));
            // Its dots lie on each other, so they cannot be seen through.
            if self.is_checked {
                check(cx, square, mix(theme.primary, theme.on_primary, much));
            }
        }
        if cx.shows_focus(node) {
            cx.stroke(node.bounds(), RADIUS, 2.0, theme.focus);
        }
        cx.with_text_color(dim(theme.text), |cx| {
            cx.draw_child(&self.button.content, content);
        });
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        self.button.event(cx, node, event)
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let checkbox = AccessNode {
            disabled: self.button.on_press.is_none(),
            checked: Some(self.is_checked),
            ..AccessNode::new(Role::CheckBox).name(label(node))
        };
        cx.add(node, checkbox);
    }
}

/// A check mark: two strokes, each drawn as many round dots.
fn check(cx: &mut DrawCx<'_>, square: Rect, color: Color) {
    const DOT: f32 = SIDE / 8.0;
    const STEPS: u8 = 16;
    let points = [(0.24, 0.53), (0.43, 0.71), (0.77, 0.32)];
    for ends in points.windows(2) {
        let [from, to] = ends else { continue };
        for step in 0..=STEPS {
            let along = f32::from(step) / f32::from(STEPS);
            let at = |from: f32, to: f32| (from + (to - from) * along) * SIDE - DOT / 2.0;
            let (x, y) = (at(from.0, to.0), at(from.1, to.1));
            let dot = Rect::new(square.x + x, square.y + y, DOT, DOT);
            cx.fill_rounded(dot, DOT / 2.0, color);
        }
    }
}

impl<'a, M: Clone + 'a> From<Checkbox<'a, M>> for Element<'a, M> {
    fn from(checkbox: Checkbox<'a, M>) -> Self {
        Element::new(checkbox)
    }
}
