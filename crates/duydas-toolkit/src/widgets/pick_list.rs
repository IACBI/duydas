//! Pick lists: a button showing the selected option, which opens a menu of the options.

use std::borrow::Cow;
use std::fmt::{self, Display};

use duydas_render::Color;
use duydas_sys::access::{Action, Node as AccessNode, Role};
use duydas_sys::window::Cursor;

use super::button::away;
use crate::Element;
use crate::access::{AccessCx, label};
use crate::event::{Event, Key, KeyEvent, PointerButton, Status};
use crate::fade::Fade;
use crate::geometry::{Padding, Point, Rect, Size, snap, snap_rect};
use crate::id::key_of;
use crate::layout::{Interest, Length, Limits, Node, RowKeys, Sizing};
use crate::text::TextStyle;
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

/// A button showing the selected option. A click, or Enter, Space or an arrow key while it has
/// focus, opens a menu of the options below it (above it where there is more room), with the
/// selected option highlighted. In the menu, the pointer and the arrow keys, Home, End, Page Up
/// and Page Down move the highlight. A click on an option picks it and publishes it, as does
/// pressing on the pick list and releasing over an option. Enter or Space picks the highlighted
/// option, or only closes the menu when no option is highlighted. Escape, Alt with an arrow,
/// Tab, or a click or the wheel outside the menu closes it without picking.
pub struct PickList<'a, T, M> {
    options: &'a [T],
    selected: Option<T>,
    on_select: Box<dyn Fn(T) -> M + 'a>,
    placeholder: Option<Cow<'a, str>>,
    label: Cow<'a, str>,
    width: Length,
    padding: Padding,
    style: TextStyle,
    focus: Option<u64>,
}

/// A pick list of `options`, showing `selected`, that publishes the message `on_select` makes
/// from the option picked. Options show as their [`Display`] text.
pub fn pick_list<'a, T, M>(
    options: &'a [T],
    selected: Option<T>,
    on_select: impl Fn(T) -> M + 'a,
) -> PickList<'a, T, M>
where
    T: Display + PartialEq + Clone,
{
    PickList {
        options,
        selected,
        on_select: Box::new(on_select),
        placeholder: None,
        label: Cow::Borrowed(""),
        width: Length::Shrink,
        padding: Padding::symmetric(8.0, 12.0),
        style: TextStyle::default(),
        focus: None,
    }
}

impl<T, M> fmt::Debug for PickList<'_, T, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PickList")
            .field("options", &self.options.len())
            .field("width", &self.width)
            .finish_non_exhaustive()
    }
}

/// What is kept of a pick list.
#[derive(Debug, Default)]
struct Opened {
    /// The menu was last opened by a press, whose release over an option picks it.
    by_pointer: bool,
    /// The last request for focus that was met.
    focused: Option<u64>,
    hover: Fade,
}

const RADIUS: f32 = 6.0;
/// The width of the arrow, and the gap before it.
const ARROW: f32 = 8.0;
const GAP: f32 = 8.0;

impl<'a, T, M> PickList<'a, T, M>
where
    T: Display + PartialEq + Clone,
{
    /// The text shown while nothing is selected.
    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<Cow<'a, str>>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// What the pick list is for, which screen readers say: the text of a label beside it.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }

    /// The width; by default, that of the widest option.
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Space around the text, in the button and in each row of the menu.
    #[must_use]
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    /// The font size in logical pixels.
    #[must_use]
    pub fn size(mut self, size: f32) -> Self {
        self.style.size = size;
        self
    }

    /// Takes keyboard focus when the pick list is first shown, and once for each new `revision`, as
    /// [`TextEditor::focus`](super::TextEditor::focus). Its menu stays closed.
    #[must_use]
    pub fn focus(mut self, revision: u64) -> Self {
        self.focus = Some(revision);
        self
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.options.iter().position(|option| option == selected)
    }
}

impl<T, M> Widget<M> for PickList<'_, T, M>
where
    T: Display + PartialEq + Clone,
{
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: Length::Shrink,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width);
        let shown: Cow<'_, str> = match &self.selected {
            Some(option) => option.to_string().into(),
            None => self.placeholder.clone().unwrap_or_default(),
        };
        let label = cx.paragraph(&shown, &self.style, None);
        // As wide as the widest option or the placeholder, so picking one does not move what is
        // beside it. A width the limits already settle needs no measuring.
        let mut widest = label.size().width;
        if limits.min().width < limits.max().width {
            if let Some(placeholder) = &self.placeholder {
                let width = cx.paragraph(placeholder, &self.style, None).size().width;
                widest = widest.max(width);
            }
            for option in self.options {
                let width = cx
                    .paragraph(&option.to_string(), &self.style, None)
                    .size()
                    .width;
                widest = widest.max(width);
            }
        }
        let padded = Size::new(
            widest + GAP + ARROW + self.padding.horizontal(),
            label.size().height + self.padding.vertical(),
        );
        let size = limits.resolve(self.width, Length::Shrink, padded);
        let mut text = Node::new(label.size()).paragraph(label);
        let y = ((size.height - text.size().height) / 2.0).max(0.0).floor();
        text.move_to(self.padding.left, y);
        let state = cx.state::<Opened>();
        if let Some(revision) = self.focus
            && state.focused != self.focus
        {
            state.focused = self.focus;
            cx.request_focus_once(revision);
        }
        Node::with_children(size, vec![text]).interest(Interest {
            hover: true,
            hover_beside: false,
            hover_within: false,
            focusable: true,
            in_row: false,
            names_row: false,
            is_quiet: false,
            in_current_row: false,
            row_keys: RowKeys::Away,
            inherits_focus: false,
            catches_focus: false,
            ime: false,
            secret: false,
            cursor: Some(Cursor::Pointer),
        })
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let theme = *cx.theme();
        let bounds = node.bounds();
        let open = cx.is_popup_open(node);
        let is_used = cx.is_hovered(node) || open;
        let store = cx.store;
        let much = match store.get::<Opened>(node.id()) {
            Some(state) => state.hover.amount(cx, is_used, open),
            None => f32::from(u8::from(is_used)),
        };
        let fill = away(theme.surface, theme.text, 0.1 * much);
        cx.fill_rounded(bounds, RADIUS, fill);
        let edge = if open { theme.primary } else { theme.outline };
        cx.stroke(bounds, RADIUS, 1.0, edge);
        if cx.shows_focus(node) {
            cx.stroke(bounds.expand(3.0), RADIUS + 3.0, 2.0, theme.focus);
        }
        let color = if self.selected.is_some() {
            theme.text
        } else {
            theme.text_muted
        };
        if let [label] = node.children()
            && let Some(paragraph) = label.text()
        {
            let at = label.bounds();
            let room = Rect::new(
                at.x,
                bounds.y,
                (bounds.right() - self.padding.right - ARROW - GAP - at.x).max(0.0),
                bounds.height,
            );
            // A label wider than the room it got is cut, never drawn over the arrow.
            cx.with_clip(room, |cx| {
                cx.paragraph(paragraph, Point::new(at.x, at.y), color);
            });
        }
        let center = Point::new(
            bounds.right() - self.padding.right - ARROW / 2.0,
            bounds.y + bounds.height / 2.0,
        );
        arrow(cx, center, open, theme.text_muted);
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        match event {
            Event::PointerPressed {
                button: PointerButton::Left,
                ..
            } => {
                // A pick list without options gives no menu, which closes it again.
                cx.state::<Opened>(node).by_pointer = true;
                cx.open_popup(node);
                Status::Captured
            }
            Event::Key(key) if cx.is_target(node) && opens(key) && !cx.is_popup_open(node) => {
                cx.state::<Opened>(node).by_pointer = false;
                cx.open_popup(node);
                Status::Captured
            }
            Event::Access(action @ (Action::Press | Action::Expand | Action::Collapse)) => {
                let open = cx.is_popup_open(node);
                if open && *action != Action::Expand {
                    cx.close_popup();
                } else if !open && *action != Action::Collapse {
                    // Only a focused widget keeps its pop-up open.
                    cx.focus(node);
                    cx.state::<Opened>(node).by_pointer = false;
                    cx.open_popup(node);
                }
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let combo_box = AccessNode {
            value: Some(label(node)),
            expanded: Some(cx.is_popup_open(node)),
            ..AccessNode::new(Role::ComboBox).name(&*self.label)
        };
        cx.add(node, combo_box);
    }

    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        if !cx.is_target(node) || self.options.is_empty() {
            return None;
        }
        Some(Element::new(Menu {
            labels: self.options.iter().map(ToString::to_string).collect(),
            selected: self.selected_index(),
            select: Box::new(move |index| (self.on_select)(self.options[index].clone())),
            armed: cx.state::<Opened>(node).is_some_and(|o| o.by_pointer),
            style: self.style,
            padding: self.padding,
        }))
    }
}

impl<'a, T, M> From<PickList<'a, T, M>> for Element<'a, M>
where
    T: Display + PartialEq + Clone + 'a,
    M: 'a,
{
    fn from(pick_list: PickList<'a, T, M>) -> Self {
        Element::new(pick_list)
    }
}

/// Whether a key opens a closed pick list: a fresh press of Enter, Space, or an arrow up or
/// down, with Alt or without. A held key does not open the menu again once it closed it.
fn opens(key: &KeyEvent) -> bool {
    let m = key.modifiers;
    if !key.pressed || key.repeat || m.control || m.logo {
        return false;
    }
    match key.key {
        Key::ArrowDown | Key::ArrowUp => true,
        Key::Enter | Key::Space => !m.alt,
        _ => false,
    }
}

/// A small triangle pointing down, or up while the menu is open, in whole physical pixels so
/// its edges stay sharp at any scale.
fn arrow(cx: &mut DrawCx<'_>, center: Point, up: bool, color: Color) {
    let scale = cx.scale();
    let half = (ARROW / 2.0 * scale).round().max(2.0) as i32;
    let x = (center.x * scale).round() as i32;
    let top = (center.y * scale).round() as i32 - half / 2;
    for row in 0..half {
        // The widest row first, pointing down; the other way pointing up.
        let reach = if up { row } else { half - 1 - row };
        let rect = Rect::new(
            (x - reach) as f32 / scale,
            (top + row) as f32 / scale,
            (2 * reach + 1) as f32 / scale,
            1.0 / scale,
        );
        cx.fill(rect, color);
    }
}

/// The menu of a pick list: the options, one a row, scrolling past eight.
struct Menu<'b, M> {
    labels: Vec<String>,
    selected: Option<usize>,
    select: Box<dyn Fn(usize) -> M + 'b>,
    /// A press on the pick list opened it: releasing that press over an option picks it.
    armed: bool,
    style: TextStyle,
    padding: Padding,
}

/// Space above and below the rows, inside the menu's border.
const INSET: f32 = 4.0;
/// The rows a menu shows before it scrolls.
const MAX_ROWS: f32 = 8.0;
/// The width of the scroll bar's track, and of its thumb.
const TRACK: f32 = 10.0;
const THUMB: f32 = 4.0;
const MIN_THUMB: f32 = 16.0;

/// What a menu keeps while it is open. It is dropped when the menu closes, so the next one
/// starts again at the selected option.
#[derive(Debug, Default, Clone, Copy)]
struct MenuState {
    /// The option the keyboard or the pointer is on.
    highlight: Option<usize>,
    /// How far the rows are scrolled up, in logical pixels.
    offset: f32,
    /// The last layout's row height, and the heights of the rows' viewport and of all rows.
    row: f32,
    viewport: f32,
    content: f32,
    /// The menu was laid out before: it opened at the selected option.
    shown: bool,
    /// A press that started on the pick list or in the menu is down: its release over an
    /// option picks it. A release that no such press began picks nothing.
    armed: bool,
    /// Where the pointer holds the thumb, from the thumb's top, while it drags it.
    drag: Option<f32>,
}

impl MenuState {
    fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    fn scroll_to(&mut self, offset: f32) {
        let offset = if offset.is_nan() { 0.0 } else { offset };
        self.offset = offset.clamp(0.0, self.max_offset());
    }

    /// Scrolls the least that brings the row into view.
    fn reveal(&mut self, index: usize) {
        let top = index as f32 * self.row;
        if top < self.offset {
            self.scroll_to(top);
        } else if top + self.row > self.offset + self.viewport {
            self.scroll_to(top + self.row - self.viewport);
        }
    }

    fn scrolls(&self) -> bool {
        self.content > self.viewport
    }

    /// The thumb's top and height, in logical pixels from the viewport's top.
    fn thumb(&self) -> (f32, f32) {
        // A short track keeps room for the thumb to move.
        let height = (self.viewport * self.viewport / self.content)
            .max(MIN_THUMB.min(self.viewport / 2.0))
            .min(self.viewport);
        let max = self.max_offset();
        let top = if max > 0.0 {
            self.offset / max * (self.viewport - height)
        } else {
            0.0
        };
        (top, height)
    }
}

impl<M> Menu<'_, M> {
    /// The rows' viewport.
    fn viewport(node: &Node, state: &MenuState) -> Rect {
        let bounds = node.bounds();
        Rect::new(bounds.x, bounds.y + INSET, bounds.width, state.viewport)
    }

    /// The scroll bar's track, when the rows scroll.
    fn track(node: &Node, state: &MenuState) -> Option<Rect> {
        let viewport = Self::viewport(node, state);
        state
            .scrolls()
            .then(|| Rect::new(viewport.right() - TRACK, viewport.y, TRACK, viewport.height))
    }

    /// Where the rows are drawn: the viewport, less the track.
    fn rows(node: &Node, state: &MenuState) -> Rect {
        let viewport = Self::viewport(node, state);
        let track = Self::track(node, state).map_or(0.0, |t| t.width);
        Rect {
            width: (viewport.width - track).max(0.0),
            ..viewport
        }
    }

    /// The scroll offset as drawn, in whole physical pixels: at the end, exactly what brings
    /// the last row's bottom pixel to the viewport's, as a scrollable does (ADR 0031).
    fn shift(rows: Rect, state: &MenuState, scale: f32) -> f32 {
        let end = snap(rows.y + state.content, scale) - snap(rows.bottom(), scale);
        let end = end.max(0);
        let pixels = if state.offset >= state.max_offset() {
            end
        } else {
            ((state.offset * scale).round() as i32).clamp(0, end)
        };
        pixels as f32 / scale
    }

    /// The physical pixel row where row `index` starts and the one before it ends: drawing and
    /// hit testing share it, so every pixel belongs to one row.
    fn edge(rows: Rect, state: &MenuState, scale: f32, index: usize) -> i32 {
        snap(
            rows.y + index as f32 * state.row - Self::shift(rows, state, scale),
            scale,
        )
    }

    /// The thumb's first physical pixel row and the one past its last, as drawn and grabbed:
    /// at least one, inside the track.
    fn thumb_pixels(node: &Node, state: &MenuState, scale: f32) -> (i32, i32) {
        let viewport = Self::viewport(node, state);
        let (top, height) = state.thumb();
        let (start, end) = (snap(viewport.y, scale), snap(viewport.bottom(), scale));
        let first = snap(viewport.y + top, scale).clamp(start, (end - 1).max(start));
        let last = snap(viewport.y + top + height, scale).clamp(first + 1, end.max(first + 1));
        (first, last)
    }

    /// Where an option's row is drawn across, and takes clicks: inside the menu's border and
    /// padding.
    fn row_span(rows: Rect) -> Rect {
        Rect {
            x: rows.x + INSET,
            width: (rows.width - 2.0 * INSET).max(0.0),
            ..rows
        }
    }

    /// The row under the pointer, judged on the physical pixels the rows are drawn on: a row
    /// starts at the pixel its top snaps to.
    fn row_at(&self, cx: &EventCx<'_, M>, node: &Node, state: &MenuState) -> Option<usize> {
        let pointer = cx.pointer()?;
        let rows = Self::rows(node, state);
        if !cx.hit_rect(Self::row_span(rows)) || state.row <= 0.0 || self.labels.is_empty() {
            return None;
        }
        let scale = cx.scale();
        let shift = Self::shift(rows, state, scale);
        let top = |index: usize| Self::edge(rows, state, scale, index);
        let y = (pointer.y * scale).round() as i32;
        let guess = ((pointer.y - rows.y + shift) / state.row).floor().max(0.0) as usize;
        // Rounding to pixels never moves a row's top up past the unsnapped estimate, only down.
        let mut index = guess.min(self.labels.len() - 1);
        while index + 1 < self.labels.len() && y >= top(index + 1) {
            index += 1;
        }
        (y >= top(index) && y < top(index + 1)).then_some(index)
    }

    fn choose(&self, cx: &mut EventCx<'_, M>, index: usize) {
        cx.publish((self.select)(index));
        cx.close_popup();
    }

    fn key(&self, cx: &mut EventCx<'_, M>, node: &Node, key: &KeyEvent) -> Status {
        let m = key.modifiers;
        if !key.pressed || m.control || m.logo {
            return Status::Ignored;
        }
        let last = self.labels.len().saturating_sub(1);
        let state = cx.state::<MenuState>(node);
        let current = state.highlight;
        let page = if state.row > 0.0 {
            ((state.viewport / state.row).floor() as usize)
                .saturating_sub(1)
                .max(1)
        } else {
            1
        };
        // Picking and closing take a fresh press: a held key does not go on to act on the pick
        // list behind the menu. Moving the highlight repeats.
        let act = !key.repeat;
        let next = match key.key {
            Key::Escape => {
                if act {
                    cx.close_popup();
                }
                return Status::Captured;
            }
            Key::ArrowUp | Key::ArrowDown if m.alt => {
                if act {
                    cx.close_popup();
                }
                return Status::Captured;
            }
            Key::Enter | Key::Space if !m.alt => {
                if act {
                    match current {
                        Some(index) => self.choose(cx, index),
                        None => cx.close_popup(),
                    }
                }
                return Status::Captured;
            }
            Key::ArrowDown => current.map_or(0, |i| (i + 1).min(last)),
            Key::ArrowUp => current.map_or(last, |i| i.saturating_sub(1)),
            Key::Home => 0,
            Key::End => last,
            Key::PageDown => current.map_or(0, |i| (i + page).min(last)),
            Key::PageUp => current.map_or(0, |i| i.saturating_sub(page)),
            _ => return Status::Ignored,
        };
        state.highlight = Some(next);
        state.reveal(next);
        cx.request_redraw();
        Status::Captured
    }

    /// Moves the thumb so the pointer holds it where it grabbed it.
    fn drag(cx: &mut EventCx<'_, M>, node: &Node, grab: f32) {
        let Some(pointer) = cx.pointer() else {
            return;
        };
        let state = cx.state::<MenuState>(node);
        let viewport = Self::viewport(node, state);
        let (_, height) = state.thumb();
        let room = viewport.height - height;
        if room > 0.0 {
            let top = pointer.y - grab - viewport.y;
            state.scroll_to(top / room * state.max_offset());
        }
        cx.request_redraw();
    }
}

impl<M> Widget<M> for Menu<'_, M> {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let mut rows = Vec::with_capacity(self.labels.len());
        let (mut widest, mut line) = (0.0_f32, 0.0_f32);
        for label in &self.labels {
            let paragraph = cx.paragraph(label, &self.style, None);
            widest = widest.max(paragraph.size().width);
            line = line.max(paragraph.size().height);
            rows.push(paragraph);
        }
        let row = line + self.padding.vertical();
        let content = row * rows.len() as f32;
        // The rows' viewport is whole physical pixels, wherever it lands: as many rows of pixels
        // as are counted, never one that rounds away.
        let scale = cx.scale();
        let whole = |v: f32| (v * scale).floor() / scale;
        let room = (limits.max().height - 2.0 * INSET).max(0.0);
        let viewport = whole(content.min(MAX_ROWS * row).min(room));
        // Without a pixel of room for its rows, the menu has nothing to show and takes no room,
        // which closes it.
        if viewport <= 0.0 {
            return Node::new(Size::ZERO);
        }
        let bar = if content > viewport { TRACK } else { 0.0 };
        let size = limits.resolve(
            Length::Shrink,
            Length::Shrink,
            Size::new(
                widest + self.padding.horizontal() + bar,
                viewport + 2.0 * INSET,
            ),
        );
        let state = cx.state::<MenuState>();
        (state.row, state.viewport, state.content) = (row, viewport, content);
        if !state.shown {
            state.shown = true;
            state.highlight = self.selected;
            state.armed = self.armed;
            if let Some(index) = self.selected {
                // Open with the selected option in the middle, as far as the ends allow.
                state.scroll_to(index as f32 * row - (viewport - row) / 2.0);
            }
        }
        state.highlight = state.highlight.filter(|&i| i < self.labels.len());
        let offset = state.offset;
        state.scroll_to(offset);
        let id = cx.id();
        let children = rows
            .into_iter()
            .enumerate()
            .map(|(i, paragraph)| {
                let mut node = Node::new(paragraph.size()).paragraph(paragraph);
                let y = INSET + i as f32 * row + ((row - node.size().height) / 2.0).floor();
                node.move_to(self.padding.left, y);
                // For assistive technology, which acts on options one by one: by what they say,
                // so that an option it holds on to stays that option when others come or go.
                let label = &self.labels[i];
                let before = self.labels[..i].iter().filter(|l| *l == label).count();
                node.id = Some(id.keyed(key_of(&(label, before))));
                node
            })
            .collect();
        Node::with_children(size, children).interest(Interest {
            hover: true,
            ..Interest::default()
        })
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let theme = *cx.theme();
        let bounds = node.bounds();
        cx.fill_rounded(bounds, RADIUS, theme.surface);
        cx.stroke(bounds, RADIUS, 1.0, theme.outline);
        let Some(&state) = cx.state::<MenuState>(node) else {
            return;
        };
        let scale = cx.scale();
        // Rows, text included, stay off the scroll bar, where a click scrolls.
        let rows = Self::rows(node, &state);
        let shift = Self::shift(rows, &state, scale);
        let span = Self::row_span(rows);
        cx.with_clip(rows, |cx| {
            for (index, child) in node.children().iter().enumerate() {
                let top = rows.y + index as f32 * state.row - shift;
                if top + state.row <= rows.y || top >= rows.bottom() {
                    continue;
                }
                let (y0, y1) = (
                    Self::edge(rows, &state, scale, index),
                    Self::edge(rows, &state, scale, index + 1),
                );
                let row = Rect::new(
                    span.x,
                    y0 as f32 / scale,
                    span.width,
                    (y1 - y0) as f32 / scale,
                );
                let highlighted = state.highlight == Some(index);
                if highlighted {
                    cx.fill_rounded(row, RADIUS - 2.0, theme.primary);
                }
                let (text, mark) = if highlighted {
                    (theme.on_primary, theme.on_primary)
                } else {
                    (theme.text, theme.primary)
                };
                if self.selected == Some(index) {
                    // The option now selected is marked at its start.
                    let mark_rect =
                        Rect::new(row.x, row.y + 6.0, 3.0, (row.height - 12.0).max(0.0));
                    cx.fill_rounded(mark_rect, 1.5, mark);
                }
                if let Some(paragraph) = child.text() {
                    let at = child.bounds();
                    cx.paragraph(paragraph, Point::new(at.x, at.y - shift), text);
                }
            }
        });
        if let Some(track) = Self::track(node, &state) {
            let (first, end) = Self::thumb_pixels(node, &state, scale);
            let thumb = Rect::new(
                track.x + (TRACK - THUMB) / 2.0,
                first as f32 / scale,
                THUMB,
                (end - first) as f32 / scale,
            );
            cx.fill_rounded(thumb, THUMB / 2.0, theme.scrollbar);
        }
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        let state = *cx.state::<MenuState>(node);
        match event {
            Event::PopupKey(key) => self.key(cx, node, key),
            Event::Access(action) => {
                let options = node.children();
                let Some(index) = options.iter().position(|option| cx.is_target(option)) else {
                    return Status::Ignored;
                };
                match action {
                    Action::Press | Action::Select => self.choose(cx, index),
                    Action::Focus | Action::Reveal => {
                        let menu = cx.state::<MenuState>(node);
                        if *action == Action::Focus {
                            menu.highlight = Some(index);
                        }
                        menu.reveal(index);
                        cx.request_redraw();
                    }
                    _ => return Status::Ignored,
                }
                Status::Captured
            }
            Event::PointerMoved { .. } => {
                if let Some(grab) = state.drag {
                    Self::drag(cx, node, grab);
                } else if let Some(index) = self.row_at(cx, node, &state)
                    && state.highlight != Some(index)
                {
                    cx.state::<MenuState>(node).highlight = Some(index);
                    cx.request_redraw();
                }
                Status::Captured
            }
            Event::PointerPressed {
                button: PointerButton::Left,
                ..
            } => {
                if let (Some(track), Some(pointer)) = (Self::track(node, &state), cx.pointer())
                    && cx.hit_rect(track)
                {
                    let (top, height) = state.thumb();
                    let thumb = Self::viewport(node, &state).y + top;
                    // On the pixels the thumb is drawn on.
                    let scale = cx.scale();
                    let (first, end) = Self::thumb_pixels(node, &state, scale);
                    let y = (pointer.y * scale).round() as i32;
                    let on_thumb = (first..end).contains(&y);
                    let grab = if on_thumb {
                        pointer.y - thumb
                    } else {
                        height / 2.0
                    };
                    cx.state::<MenuState>(node).drag = Some(grab);
                    cx.capture(node);
                    if !on_thumb {
                        // A press on the track brings the thumb under the pointer.
                        Self::drag(cx, node, grab);
                    }
                } else {
                    let index = self.row_at(cx, node, &state);
                    let menu = cx.state::<MenuState>(node);
                    menu.armed = true;
                    if index.is_some() {
                        menu.highlight = index;
                    }
                    cx.request_redraw();
                }
                Status::Captured
            }
            Event::PointerReleased {
                button: PointerButton::Left,
                ..
            } => {
                let menu = cx.state::<MenuState>(node);
                let armed = std::mem::take(&mut menu.armed);
                if cx.is_captured(node) {
                    cx.release();
                    cx.state::<MenuState>(node).drag = None;
                } else if armed
                    && let Some(index) = self.row_at(cx, node, &state)
                    // Not one that came to be under a pointer that stood still.
                    && state.highlight == Some(index)
                {
                    // A release over an option picks it, also at the end of a drag from the pick
                    // list that opened the menu. What was under the menu is no part of a double
                    // click on the option.
                    cx.note_click(node);
                    self.choose(cx, index);
                }
                Status::Captured
            }
            Event::PointerCancelled => {
                let menu = cx.state::<MenuState>(node);
                (menu.drag, menu.armed) = (None, false);
                cx.request_redraw();
                Status::Captured
            }
            Event::Wheel { .. } => {
                let dy = cx.wheel().1;
                let menu = cx.state::<MenuState>(node);
                let before = menu.offset;
                menu.scroll_to(before - dy);
                let used = before - menu.offset;
                // Nothing under the menu gets what is left: it is above all of that.
                cx.consume_wheel(0.0, used);
                cx.request_redraw();
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let Some(&state) = cx.state::<MenuState>(node) else {
            return;
        };
        let rows = Self::rows(node, &state);
        let span = Self::row_span(rows);
        let shift = Self::shift(rows, &state, cx.scale);
        let menu = AccessNode {
            above: true,
            ..AccessNode::new(Role::List)
        };
        cx.add_with(node, menu, |cx| {
            let count = self.labels.len() as u32;
            for (index, (option, label)) in node.children().iter().zip(&self.labels).enumerate() {
                let top = rows.y + index as f32 * state.row - shift;
                // The whole row, where it is drawn: the node holds only its text.
                let place = Node {
                    id: option.id,
                    bounds: Rect::new(span.x, top, span.width, state.row),
                    ..Node::default()
                };
                let item = AccessNode {
                    focusable: true,
                    selected: Some(self.selected == Some(index)),
                    position: Some((index as u32 + 1, count)),
                    ..AccessNode::new(Role::ListItem).name(label)
                };
                let saved = cx.clip;
                cx.clip = cx.clip.intersect(&snap_rect(rows, cx.scale));
                cx.add(&place, item);
                cx.clip = saved;
                if state.highlight == Some(index) {
                    cx.set_focus(&place);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestMenu = Menu<'static, ()>;

    #[test]
    fn scrolled_to_the_end_the_last_row_ends_on_the_viewports_last_pixel() {
        // At 1.09375 the rows start 0.375 into a physical pixel: rounding the offset alone
        // would leave the last row's bottom pixel below the viewport.
        let scale = 1.093_75;
        let (top, viewport, content) = (50.375 / scale, 50.0 / scale, 100.25 / scale);
        let state = MenuState {
            offset: content - viewport,
            row: content / 4.0,
            viewport,
            content,
            ..MenuState::default()
        };
        let rows = Rect::new(0.0, top, 100.0, viewport);
        let shift = TestMenu::shift(rows, &state, scale);
        assert_eq!(
            snap(rows.y + content - shift, scale),
            snap(rows.bottom(), scale)
        );
        assert_eq!(TestMenu::edge(rows, &state, scale, 4), 100);
    }

    #[test]
    fn the_thumb_keeps_a_pixel_wherever_its_track_starts() {
        // A one-pixel track from 43.6: the thumb, half a pixel, would round to nothing.
        let mut node = Node::new(Size::new(100.0, 9.0));
        node.bounds.y = 43.6 - INSET;
        let state = MenuState {
            row: 40.0,
            viewport: 1.0,
            content: 800.0,
            ..MenuState::default()
        };
        assert_eq!(TestMenu::thumb_pixels(&node, &state, 1.0), (44, 45));
        let end = MenuState {
            offset: state.max_offset(),
            ..state
        };
        assert_eq!(TestMenu::thumb_pixels(&node, &end, 1.0), (44, 45));
    }
}
