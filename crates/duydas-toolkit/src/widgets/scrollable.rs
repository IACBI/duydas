//! Vertical scrolling.

use crate::access::AccessCx;
use crate::event::{Event, Key, KeyEvent, Modifiers, PointerButton, Status};
use crate::geometry::{Rect, Size};
use crate::layout::{Interest, Length, Limits, Node, Sizing};
use crate::theme::mix;
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};
use crate::{Element, Id};

/// How far the ring reaches around what has the focus.
pub(super) const RING: f32 = 4.0;

/// The scrollbar's column, reserved only while the content overflows.
const GUTTER: f32 = 10.0;
const THUMB: f32 = 6.0;
const MIN_THUMB: f32 = 24.0;
/// How far the arrow keys scroll.
const KEY_STEP: f32 = 40.0;

/// Content taller than the room it gets, scrolled vertically by the wheel, the scrollbar and,
/// when focusable, the keyboard.
///
/// The content lays out at the viewport's width (less the scrollbar's column while it
/// overflows) and its own height. It is drawn in a scroll layer, so the renderer scrolls by
/// moving pixels. The offset is kept in logical pixels, so wheel and touchpad fractions add up,
/// and snapped to whole physical pixels once for drawing and hit testing alike.
#[derive(Debug)]
pub struct Scrollable<'a, M> {
    content: Element<'a, M>,
    width: Length,
    height: Length,
    focusable: bool,
    fills: bool,
}

/// Scrolls `content`; fills the room it is given.
pub fn scrollable<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M> {
    Scrollable {
        content: content.into(),
        width: Length::Fill,
        height: Length::Fill,
        focusable: false,
        fills: false,
    }
}

#[derive(Debug, Default)]
struct State {
    /// The content row at the top of the viewport, in logical pixels.
    offset: f32,
    overflowed: bool,
    /// Where on the thumb a drag grabbed it.
    drag: Option<f32>,
    content: f32,
    viewport: f32,
    /// The widest the content could be when `overflowed` was found.
    width: f32,
    /// The tallest the scrollable could be then.
    height: f32,
    /// What has the focus and is in view, until the user scrolls.
    kept: Option<Id>,
    /// Whether `overflowed` at `width` was found with the bar's column given back, when the
    /// bar might not be needed; false after a resize kept the bar without asking.
    checked: bool,
}

impl State {
    fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    fn scroll_to(&mut self, offset: f32) -> bool {
        if !offset.is_finite() {
            return false;
        }
        let offset = offset.clamp(0.0, self.max_offset());
        let moved = offset != self.offset;
        self.offset = offset;
        if moved {
            // They may want to see something else than what has the focus.
            self.kept = None;
        }
        moved
    }
}

impl<M> Scrollable<'_, M> {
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

    /// Lets Tab focus the scrollable, so the arrow keys, Page Up and Down, Home and End scroll.
    #[must_use]
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// Has the content be at least as high as the viewport.
    #[must_use]
    pub fn fills(mut self, fills: bool) -> Self {
        self.fills = fills;
        self
    }
}

/// Where a key scrolls to.
fn step(key: Key, state: &State) -> Option<f32> {
    let page = state.viewport * 0.9;
    Some(match key {
        Key::ArrowUp => state.offset - KEY_STEP,
        Key::ArrowDown => state.offset + KEY_STEP,
        Key::PageUp => state.offset - page,
        Key::PageDown => state.offset + page,
        Key::Home => 0.0,
        Key::End => state.max_offset(),
        _ => return None,
    })
}

/// The track and thumb, when the content overflows.
fn bar(node: &Node, state: &State) -> Option<(Rect, Rect)> {
    let bounds = node.bounds();
    let viewport = node.clip?;
    let max = state.max_offset();
    if viewport.width >= bounds.width || max <= 0.0 {
        return None;
    }
    let track = Rect::new(bounds.right() - GUTTER, bounds.y, GUTTER, bounds.height);
    let length = (state.viewport * state.viewport / state.content)
        .max(MIN_THUMB)
        .min(track.height);
    let offset = node.offset;
    let y = track.y + (offset / max).clamp(0.0, 1.0) * (track.height - length);
    let thumb = Rect::new(track.x + (GUTTER - THUMB) / 2.0, y, THUMB, length);
    Some((track, thumb))
}

impl<M> Widget<M> for Scrollable<'_, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width).height(self.height);
        let max_width = limits.max().width;
        let max_height = limits.max().height;
        let id = cx.child_id(&self.content);
        // A scrollable too narrow to give up the bar's column scrolls without a bar.
        let room = max_width >= 2.0 * GUTTER;
        let resizing = cx.resizing;
        let state = cx.state::<State>();
        // Lay out with last frame's guess about the scrollbar. A new width starts from no bar,
        // so a bar the wider content no longer needs does not keep itself. While the window is
        // being resized, though, content over twice the viewport's height keeps its bar if the
        // bar is at most a twentieth of the width, which will hardly ever halve the content: a
        // long list is not laid out twice on every frame. The first layout after the resize
        // checks. A wrong guess costs one more pass, and the second always agrees: narrower
        // content is never shorter.
        let same = state.width == max_width && state.height == max_height;
        let long = state.content > 2.0 * state.viewport && max_width >= 20.0 * GUTTER;
        let unchecked = resizing && room && state.overflowed && !same && long;
        let mut overflow = room && state.overflowed && ((same && state.checked) || unchecked);
        let mut checked = !unchecked;
        let attempt = |cx: &mut LayoutCx<'_>, overflow: bool| {
            let gutter = if overflow { GUTTER } else { 0.0 };
            let content_limits = Limits::new(
                Size::new(
                    0.0,
                    if self.fills && max_height.is_finite() {
                        max_height
                    } else {
                        0.0
                    },
                ),
                Size::new((max_width - gutter).max(0.0), f32::INFINITY),
            );
            let child = cx.layout_child(id, &self.content, &content_limits);
            let size = limits.resolve(
                self.width,
                self.height,
                Size::new(child.size().width + gutter, child.size().height),
            );
            let overflows = child.size().height > size.height;
            (child, size, overflows)
        };
        let (mut child, mut size, mut overflows) = attempt(cx, overflow);
        if (overflows && room) != overflow {
            overflow = overflows && room;
            checked = true;
            (child, size, overflows) = attempt(cx, overflow);
        }
        if overflow && size.width < 2.0 * GUTTER {
            // A shrinking scrollable came out too narrow to give up the bar's column.
            overflow = false;
            checked = true;
            (child, size, overflows) = attempt(cx, overflow);
        }
        if !checked {
            cx.relayout = true;
        }
        // The layout kept is the one made with `overflow`'s gutter.
        let gutter = if overflow { GUTTER } else { 0.0 };
        // Revealed with a physical pixel to spare for each layer between scrolled by a fraction
        // of one, so the target is in view as drawn, not only as laid out.
        let scale = cx.scale();
        // What has the focus stays in view when something comes above it, or when there is less room:
        // a key would press it all the same.
        let focused = cx.focused();
        let focused = focused.and_then(|id| Some((id, child.find_unscrolled(id)?)));
        let is_seen = |(_, rect): &(Id, Rect), offset: f32| {
            let above = rect.y - offset;
            let below = offset + size.height - rect.bottom();
            // What is taller than the view fills it.
            (above >= -1.0 && below >= -1.0) || (above <= 1.0 && below <= 1.0)
        };
        let state = cx.state::<State>();
        let (kept, offset) = (state.kept, state.offset);
        let is_lost = |it: &(Id, Rect)| kept == Some(it.0) && !is_seen(it, offset);
        let lost = focused.filter(is_lost).map(|(id, _)| id);
        let reveal = cx.reveal().or(lost).and_then(|target| {
            let (rect, levels) = child.find_scrolled(target, scale, size.height)?;
            // Only while the spare fits: past that it could push the target itself out. The ring around
            // what has the focus is to be in view too.
            let spare = levels as f32 / scale + RING;
            let spare = if rect.height + 2.0 * spare <= size.height {
                spare
            } else {
                0.0
            };
            Some(Rect {
                y: rect.y - spare,
                height: rect.height + 2.0 * spare,
                ..rect
            })
        });
        let state = cx.state::<State>();
        state.overflowed = overflows;
        state.width = max_width;
        state.height = max_height;
        state.checked = checked;
        state.content = child.size().height;
        state.viewport = size.height;
        if let Some(target) = reveal {
            if target.y < state.offset {
                state.offset = target.y;
            } else if target.bottom() > state.offset + size.height {
                state.offset = target.bottom() - size.height;
            }
        }
        let offset = state.offset.clamp(0.0, state.max_offset());
        state.offset = offset;
        state.kept = focused.filter(|it| is_seen(it, offset)).map(|(id, _)| id);
        let viewport = Rect::new(0.0, 0.0, (size.width - gutter).max(0.0), size.height);
        Node::with_children(size, vec![child])
            .clip(viewport)
            .scroll(offset)
            .interest(Interest {
                hover: overflow,
                focusable: self.focusable,
                ..Interest::default()
            })
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let [child] = node.children() else {
            return;
        };
        let viewport = node.clip.unwrap_or(node.bounds());
        cx.with_scroll_layer(node, viewport, |cx| {
            cx.draw_child(&self.content, child);
        });
        let Some(state) = cx.state::<State>(node) else {
            return;
        };
        if let Some((_, thumb)) = bar(node, state) {
            let theme = *cx.theme();
            let color = if cx.is_captured(node) || cx.is_hovered(node) {
                mix(theme.scrollbar, theme.text, 0.3)
            } else {
                theme.scrollbar
            };
            cx.fill_rounded(thumb, THUMB / 2.0, color);
        }
        if cx.shows_focus(node) {
            let focus = cx.theme().focus;
            cx.stroke(viewport, 0.0, 2.0, focus);
        }
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        let viewport = node.clip.unwrap_or(node.bounds());
        let content = std::slice::from_ref(&self.content);
        let takes_wheel = matches!(event, Event::Wheel { .. }) && cx.takes_wheel(node);
        if cx.target.is_some() && !cx.is_target(node) {
            let status = cx.forward_scrolled(content, node, event, viewport);
            // Whatever has the focus has no use for the key, so it scrolls what is around it. Text
            // that is above the first button could not be read with the keyboard otherwise.
            return match event {
                Event::Key(key)
                    if !status.is_captured() && key.modifiers == Modifiers::default() =>
                {
                    Self::scroll_by_key(cx, node, *key)
                }
                _ => status,
            };
        }
        if cx.is_target(node) {
            return self.targeted(cx, node, event);
        }
        if let Event::PointerPressed {
            button: PointerButton::Left,
            ..
        } = event
        {
            let state = cx.state::<State>(node);
            if let Some((track, thumb)) = bar(node, state)
                && cx.hit_rect(track)
            {
                let Some(pointer) = cx.pointer() else {
                    return Status::Ignored;
                };
                // The thumb's band across the track, judged on the pixels it is drawn on.
                if cx.hit_rect(Rect::new(track.x, thumb.y, track.width, thumb.height)) {
                    cx.state::<State>(node).drag = Some(pointer.y - thumb.y);
                    cx.capture(node);
                } else {
                    let state = cx.state::<State>(node);
                    let page = state.viewport * 0.9;
                    let toward = if pointer.y < thumb.y { -page } else { page };
                    if state.scroll_to(state.offset + toward) {
                        cx.request_redraw();
                    }
                }
                return Status::Captured;
            }
        }
        if cx.hit_rect(viewport)
            && cx
                .forward_scrolled(content, node, event, viewport)
                .is_captured()
        {
            return Status::Captured;
        }
        if takes_wheel {
            let (_, dy) = cx.wheel();
            let state = cx.state::<State>(node);
            let before = state.offset;
            // Positive notches scroll toward the start: the offset shrinks.
            if dy != 0.0 && state.scroll_to(before - dy) {
                let used = before - state.offset;
                cx.consume_wheel(0.0, used);
                cx.request_redraw();
            }
            if cx.wheel() == (0.0, 0.0) {
                return Status::Captured;
            }
        }
        Status::Ignored
    }
    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(std::slice::from_ref(&self.content), node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        cx.forward(std::slice::from_ref(&self.content), node);
    }
}

impl<M> Scrollable<'_, M> {
    /// Events for the scrollable itself: its drag while captured and its keys while focused.
    fn targeted(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        match event {
            Event::PointerMoved { .. } => {
                let pointer = cx.pointer();
                let state = cx.state::<State>(node);
                if let (Some(grab), Some(pointer), Some((track, thumb))) =
                    (state.drag, pointer, bar(node, state))
                {
                    let travel = track.height - thumb.height;
                    if travel > 0.0 {
                        let along = (pointer.y - grab - track.y) / travel;
                        let target = along * state.max_offset();
                        if state.scroll_to(target) {
                            cx.request_redraw();
                        }
                    }
                }
                Status::Captured
            }
            Event::PointerReleased { .. } => {
                cx.state::<State>(node).drag = None;
                cx.release();
                Status::Captured
            }
            Event::PointerCancelled => {
                cx.state::<State>(node).drag = None;
                cx.request_redraw();
                Status::Captured
            }
            Event::Key(key) => match Self::scroll_by_key(cx, node, *key) {
                // At its end already: the keys are still its own.
                Status::Ignored if key.pressed && step(key.key, &State::default()).is_some() => {
                    Status::Captured
                }
                status => status,
            },
            _ => Status::Ignored,
        }
    }

    /// Captured if it moved.
    fn scroll_by_key(cx: &mut EventCx<'_, M>, node: &Node, key: KeyEvent) -> Status {
        if !key.pressed {
            return Status::Ignored;
        }
        let state = cx.state::<State>(node);
        let Some(target) = step(key.key, state) else {
            return Status::Ignored;
        };
        if !state.scroll_to(target) {
            return Status::Ignored;
        }
        cx.request_redraw();
        Status::Captured
    }
}

impl<'a, M: 'a> From<Scrollable<'a, M>> for Element<'a, M> {
    fn from(scrollable: Scrollable<'a, M>) -> Self {
        Element::new(scrollable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_stay_numbers() {
        let mut state = State {
            offset: 20.0,
            content: 400.0,
            viewport: 100.0,
            ..State::default()
        };
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!state.scroll_to(bad));
            assert_eq!(state.offset, 20.0);
        }
        assert!(state.scroll_to(1.0e12));
        assert_eq!(state.offset, 300.0);
    }
}
