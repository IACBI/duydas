//! Buttons.

use std::borrow::Cow;

use duydas_sys::access::{Action, Node as AccessNode, Role};
use duydas_sys::window::Cursor;

use crate::Element;
use crate::access::{AccessCx, label};
use crate::event::{Event, Key, PointerButton, Status};
use crate::fade::Fade;
use crate::geometry::{Padding, Rect, Size};
use crate::layout::{Interest, Length, Limits, Node, RowKeys, Sizing};
use crate::theme::mix;
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

/// How a button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonStyle {
    /// Filled with the accent: the main action.
    #[default]
    Primary,
    /// A surface with a border.
    Secondary,
    /// As [`Secondary`](Self::Secondary), with border and text in the accent: one of several that is
    /// on. What is in it keeps its colors, which the fill of [`Primary`](Self::Primary) may hide.
    Chosen,
    /// Filled with the color of errors: for what ends something at once.
    Danger,
    /// Text only, until hovered.
    Text,
    /// As [`Text`](Self::Text), and as quiet as a caption until hovered or focused: for something
    /// that each row of a long list has.
    Quiet,
    /// One line of a list to go through, such as a channel, or an icon beside a field: muted, until
    /// hovered.
    Row,
    /// As [`Row`](Self::Row), for the line that is open now: with a fill, and a bar in the accent at
    /// its start, as the fill alone is faint.
    RowOpen,
}

/// A button that publishes a message when clicked, or when Enter or Space is pressed while it
/// has focus. Without a message it is disabled: it cannot be focused and does not react.
#[derive(Debug)]
pub struct Button<'a, M> {
    pub(super) content: Element<'a, M>,
    pub(super) on_press: Option<M>,
    padding: Padding,
    width: Length,
    height: Length,
    style: ButtonStyle,
    label: Option<Cow<'a, str>>,
    tip: Option<Cow<'a, str>>,
    tip_below: bool,
    focus: Option<u64>,
    catches_focus: bool,
    in_row: bool,
    names_row: bool,
    checked: Option<bool>,
}

/// A button around `content`.
pub fn button<'a, M>(content: impl Into<Element<'a, M>>) -> Button<'a, M> {
    Button {
        content: content.into(),
        on_press: None,
        padding: Padding::symmetric(8.0, 16.0),
        width: Length::Shrink,
        height: Length::Shrink,
        style: ButtonStyle::Primary,
        label: None,
        tip: None,
        tip_below: false,
        focus: None,
        catches_focus: false,
        in_row: false,
        names_row: false,
        checked: None,
    }
}

#[derive(Debug, Default)]
pub(super) struct State {
    pressed: Pressed,
    /// The last [`focus`](Button::focus) that it took.
    focused: Option<u64>,
    hover: Fade,
    /// Of the check in a [`Checkbox`](super::Checkbox), which is a button too.
    pub(super) checked: Fade,
}

/// Whether a click that started on the button is still over it.
#[derive(Debug, Default)]
struct Pressed {
    /// A press on this button started the capture.
    down: bool,
    over: bool,
}

const RADIUS: f32 = 6.0;
/// The bar of [`ButtonStyle::RowOpen`], and how far it stays from the top and the bottom.
const BAR: f32 = 3.0;
const BAR_INSET: f32 = 8.0;

impl<'a, M> Button<'a, M> {
    /// The message a press publishes; without one the button is disabled.
    #[must_use]
    pub fn on_press(mut self, message: M) -> Self {
        self.on_press = Some(message);
        self
    }

    /// The message, or disabled when none.
    #[must_use]
    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.on_press = message;
        self
    }

    /// Space around the content.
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

    /// The look.
    #[must_use]
    pub fn style(mut self, style: ButtonStyle) -> Self {
        self.style = style;
        self
    }

    /// What assistive technology calls it, in place of the text in it. It is for a button that says
    /// what it does, but not to what, and has to have that text in it: speech input goes by that.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// What it does in a word or two, for a button without text in it. It is shown beside the button
    /// while the pointer is on it or the keyboard has got to it, and it is the button's name unless
    /// there is a [`label`](Self::label), which has to have it in it.
    #[must_use]
    pub fn tip(mut self, tip: impl Into<Cow<'a, str>>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    /// Shows the [`tip`](Self::tip) below the button, where there is room: for one that has what it is
    /// about right above it.
    #[must_use]
    pub fn tip_below(mut self) -> Self {
        self.tip_below = true;
        self
    }

    /// Takes keyboard focus when the button is first shown, and once for each new `revision`, as
    /// [`TextEditor::focus`](super::TextEditor::focus). A disabled one takes none.
    #[must_use]
    pub fn focus(mut self, revision: u64) -> Self {
        self.focus = Some(revision);
        self
    }

    /// If `catches`, it gets the keyboard focus whenever the widget that had it goes away, as with
    /// [`TextEditor::catch_focus`](super::TextEditor::catch_focus). A disabled one gets none.
    #[must_use]
    pub fn catch_focus(mut self, catches: bool) -> Self {
        self.catches_focus = catches;
        self
    }

    /// Has Tab go past it, unless the keys are on its row of a
    /// [browsable list](super::VirtualList::browsable): with a button in each row, the way through a
    /// long list would be a long one. It is clicked and focused as any other.
    #[must_use]
    pub fn in_row(mut self, in_row: bool) -> Self {
        self.in_row = in_row;
        self
    }

    /// Has what a row is called say the text in it, although it is [in that row](Self::in_row): for
    /// what is not the same in each row.
    #[must_use]
    pub fn names_row(mut self, names_row: bool) -> Self {
        self.names_row = names_row;
        self
    }

    /// Something that is on or off, and that a press changes. Assistive technology is told which, as
    /// of a [`Checkbox`](super::Checkbox). What is seen has to say it too, such as the
    /// [`style`](Self::style).
    #[must_use]
    pub fn checked(mut self, is_checked: bool) -> Self {
        self.checked = Some(is_checked);
        self
    }
}

impl<M: Clone> Widget<M> for Button<'_, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width).height(self.height);
        let id = cx.child_id(&self.content);
        let mut child = cx.layout_child(id, &self.content, &limits.shrink(self.padding).loose());
        let padded = Size::new(
            child.size().width + self.padding.horizontal(),
            child.size().height + self.padding.vertical(),
        );
        let size = limits.resolve(self.width, self.height, padded);
        // Content is centred, as on every platform's buttons.
        child.move_to(
            ((size.width - child.size().width) / 2.0).max(0.0).floor(),
            ((size.height - child.size().height) / 2.0).max(0.0).floor(),
        );
        let enabled = self.on_press.is_some();
        let state = cx.state::<State>();
        if enabled
            && let Some(revision) = self.focus
            && state.focused != self.focus
        {
            state.focused = self.focus;
            cx.request_focus_once(revision);
        }
        Node::with_children(size, vec![child]).interest(Interest {
            hover: enabled,
            hover_beside: false,
            hover_within: false,
            focusable: enabled,
            in_row: self.in_row,
            is_quiet: self.style == ButtonStyle::Quiet,
            names_row: self.names_row,
            in_current_row: false,
            row_keys: RowKeys::Away,
            inherits_focus: false,
            catches_focus: enabled && self.catches_focus,
            ime: false,
            secret: false,
            cursor: enabled.then_some(Cursor::Pointer),
        })
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let theme = *cx.theme();
        let bounds = node.bounds();
        let enabled = self.on_press.is_some();
        let pressed =
            cx.is_captured(node) && cx.state::<State>(node).is_some_and(|s| s.pressed.over);
        let hovered = cx.is_hovered(node);
        let is_used = hovered || pressed || cx.shows_focus(node);
        if self.style == ButtonStyle::Quiet && !is_used && !cx.is_focused(node) && !cx.sees_quiet {
            if let Some(state) = cx.store.get::<State>(node.id()) {
                state.hover.forget();
            }
            return;
        }
        let (fill, text) = match self.style {
            ButtonStyle::Primary => (Some(theme.primary), theme.on_primary),
            ButtonStyle::Secondary => (Some(theme.surface), theme.text),
            // That color is one for text on the background, so the background is seen on it as well.
            ButtonStyle::Danger => (Some(theme.danger), theme.background),
            ButtonStyle::Chosen => (Some(theme.surface), theme.primary),
            ButtonStyle::Text => (None, theme.primary),
            ButtonStyle::Quiet if is_used => (None, theme.primary),
            ButtonStyle::RowOpen => (Some(theme.surface), theme.text),
            ButtonStyle::Row if is_used => (None, theme.text),
            ButtonStyle::Quiet | ButtonStyle::Row => (None, theme.text_muted),
        };
        let store = cx.store;
        let hover = match store.get::<State>(node.id()) {
            Some(state) => state
                .hover
                .amount(cx, hovered || pressed, pressed || !enabled),
            None => f32::from(u8::from(hovered || pressed)),
        };
        // States move the fill away from the label, so the label keeps its contrast.
        let tint = |base: duydas_render::Color| {
            if !enabled {
                mix(base, theme.background, 0.5)
            } else if pressed {
                away(base, text, 0.2)
            } else {
                away(base, text, 0.1 * hover)
            }
        };
        let background = match fill {
            Some(color) => Some(tint(color)),
            None if enabled && hover > 0.0 => {
                Some(tint(theme.surface).with_alpha((255.0 * hover).round() as u8))
            }
            None => None,
        };
        if let Some(color) = background {
            cx.fill_rounded(bounds, RADIUS, color);
        }
        match self.style {
            ButtonStyle::Secondary => cx.stroke(bounds, RADIUS, 1.0, theme.border),
            ButtonStyle::Chosen => {
                let edge = if enabled {
                    theme.primary
                } else {
                    mix(theme.primary, theme.background, 0.45)
                };
                cx.stroke(bounds, RADIUS, 2.0, edge);
            }
            ButtonStyle::RowOpen => {
                let inset = BAR_INSET.min(bounds.height / 4.0);
                let bar = Rect {
                    y: bounds.y + inset,
                    width: BAR,
                    height: bounds.height - 2.0 * inset,
                    ..bounds
                };
                cx.fill_rounded(bar, BAR / 2.0, theme.primary);
            }
            ButtonStyle::Primary
            | ButtonStyle::Danger
            | ButtonStyle::Text
            | ButtonStyle::Quiet
            | ButtonStyle::Row => {}
        }
        if cx.shows_focus(node) {
            cx.stroke(bounds.expand(3.0), RADIUS + 3.0, 2.0, theme.focus);
        }
        if let Some(tip) = &self.tip
            && (hovered || cx.shows_focus(node))
        {
            cx.show_tip(bounds, tip, hovered, self.tip_below);
        }
        let text = match self.style {
            _ if enabled => text,
            // It may say what the app is doing meanwhile, so it can still be read.
            ButtonStyle::Primary | ButtonStyle::Danger => theme.text,
            _ => mix(text, theme.background, 0.45),
        };
        let [child] = node.children() else {
            return;
        };
        // Inside the rounded fill, a scroll layer may clear to it only if the padding keeps the
        // layer off the corners.
        let behind = match background {
            Some(color) if self.padding.min() >= RADIUS => color,
            Some(_) => duydas_render::Color::TRANSPARENT,
            None => cx.background(),
        };
        cx.with_background(behind, |cx| {
            cx.with_text_color(text, |cx| cx.draw_child(&self.content, child));
        });
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        // Events for a focused or captured widget inside go on to it.
        if cx.target.is_some() && !cx.is_target(node) {
            return cx.forward(std::slice::from_ref(&self.content), node.children(), event);
        }
        let Some(message) = &self.on_press else {
            return Status::Ignored;
        };
        match event {
            Event::PointerPressed {
                button: PointerButton::Left,
                ..
            } => {
                // The first click may have brought this button to where another one was, and
                // nobody has read yet what it does.
                let counts = !cx.is_second_click_of_another(node);
                cx.state::<State>(node).pressed = Pressed {
                    down: counts,
                    over: counts,
                };
                cx.capture(node);
                Status::Captured
            }
            Event::PointerMoved { .. } if cx.is_captured(node) => {
                let over = cx.hit(node);
                let state = &mut cx.state::<State>(node).pressed;
                let over = over && state.down;
                if state.over != over {
                    state.over = over;
                    cx.request_redraw();
                }
                Status::Captured
            }
            Event::PointerReleased {
                button: PointerButton::Left,
                ..
            } if cx.is_captured(node) => {
                cx.release();
                let state = std::mem::take(&mut cx.state::<State>(node).pressed);
                // Only a press on this button clicks it: a widget that took over its slot
                // mid-press inherits nothing.
                if state.down && cx.hit(node) {
                    cx.note_click(node);
                    cx.publish(message.clone());
                }
                Status::Captured
            }
            Event::PointerCancelled => {
                cx.state::<State>(node).pressed = Pressed::default();
                cx.request_redraw();
                Status::Captured
            }
            Event::Key(key)
                if cx.is_target(node)
                    && key.pressed
                    && !key.repeat
                    && !key.modifiers.alt
                    && !key.modifiers.control
                    && !key.modifiers.logo
                    && matches!(key.key, Key::Enter | Key::Space) =>
            {
                cx.publish(message.clone());
                Status::Captured
            }
            Event::Access(Action::Press) => {
                cx.publish(message.clone());
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }
    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(std::slice::from_ref(&self.content), node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let name = match self.label.as_ref().or(self.tip.as_ref()) {
            Some(label) => label.clone().into_owned(),
            None => label(node),
        };
        let role = match self.checked {
            Some(_) => Role::CheckBox,
            None => Role::Button,
        };
        let button = AccessNode {
            disabled: self.on_press.is_none(),
            checked: self.checked,
            ..AccessNode::new(role).name(name)
        };
        cx.add_with(node, button, |cx| {
            cx.naming(|cx| cx.forward(std::slice::from_ref(&self.content), node));
        });
    }
}

impl<'a, M: Clone + 'a> From<Button<'a, M>> for Element<'a, M> {
    fn from(button: Button<'a, M>) -> Self {
        Element::new(button)
    }
}

/// `base` moved by `t` toward black or white, whichever contrasts more with `label`.
pub(crate) fn away(
    base: duydas_render::Color,
    label: duydas_render::Color,
    t: f32,
) -> duydas_render::Color {
    let darker = mix(base, duydas_render::Color::BLACK, t);
    let lighter = mix(base, duydas_render::Color::WHITE, t);
    if crate::theme::contrast_ratio(label, darker) >= crate::theme::contrast_ratio(label, lighter) {
        darker
    } else {
        lighter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Theme, contrast_ratio};

    /// Those of the main buttons also while they are disabled, as they say then what is going on.
    #[test]
    fn labels_keep_aa_contrast() {
        for theme in [Theme::DARK, Theme::LIGHT] {
            let pairs = [
                (theme.primary, theme.on_primary),
                (theme.danger, theme.background),
                (theme.surface, theme.text),
                // A chosen one, and a text button while hovered or pressed.
                (theme.surface, theme.primary),
                // A line of a list on a panel, before anything happens to it.
                (theme.panel, theme.text_muted),
            ];
            for (fill, label) in pairs {
                for (state, t) in [("hovered", 0.1), ("pressed", 0.2)] {
                    let ratio = contrast_ratio(label, away(fill, label, t));
                    assert!(ratio >= 4.5, "{state} {fill:?} {label:?}: {ratio:.2}");
                }
            }
            for fill in [theme.primary, theme.danger] {
                let ratio = contrast_ratio(theme.text, mix(fill, theme.background, 0.5));
                assert!(ratio >= 4.5, "disabled {fill:?}: {ratio:.2}");
            }
        }
    }
}
