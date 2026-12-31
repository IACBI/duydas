//! Text editing: a multi-line editor and a single-line input over the app's [`Content`].

use std::borrow::Cow;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use duydas_render::Color;
use duydas_sys::access::{Action as AccessAction, Node as AccessNode, Role, Text};
use duydas_sys::window::Cursor;
use duydas_text::bidi::Direction;
use duydas_text::layout::Layout;
use duydas_text::{next_grapheme_boundary, prev_grapheme_boundary};

use crate::Element;
use crate::access::AccessCx;
use crate::editor::{
    self, Action, Content, Position, Selection, Unit, paragraph_at, segment_at, word_after,
    word_at, word_before, word_end_after, word_start_before,
};
use crate::event::{Event, ImeEvent, Key, KeyEvent, PointerButton, Status};
use crate::geometry::{Padding, Point, Rect, Size};
use crate::keymap::{Command, Extent, Keymap, Motion, Scroll};
use crate::layout::{Interest, Length, Limits, Node, RowKeys, Sizing};
use crate::text::{Paragraph, TextStyle};
use crate::theme::mix;
use crate::widget::{DOUBLE_CLICK, DOUBLE_CLICK_SLOP, DrawCx, EventCx, LayoutCx, Widget};

const RADIUS: f32 = 6.0;

/// An editor for the app's [`Content`]: multi-line ([`text_editor`]) or single-line
/// ([`text_input`]).
///
/// It publishes [`Action`]s for the app to apply with [`Content::perform`], so the text stays
/// the app's. It handles typing, selection with the pointer and the keyboard, word and line
/// movement, the clipboard, undo, and input-method composition, which it draws inline, underlined,
/// until the input method commits it. Keys follow the system's conventions, such as Ctrl+C on
/// Windows and Linux and Command+C on macOS.
///
/// Enter publishes the [`on_submit`](Self::on_submit) message when there is one; otherwise, and
/// always with Shift, a multi-line editor starts a new line. While the input method composes,
/// keys go to it, never to the editor: Enter confirms the composition and sends nothing.
///
/// Without an [`on_action`](Self::on_action) the editor is disabled: it cannot be focused and
/// does not react.
///
/// For [a secret](Content::secret) it is always single-line, nothing is copied or cut, and no
/// input method takes part. It shows dots, among which moving, deleting and double-clicking by
/// words take all of it, as the words would tell where the spaces are. [`reveal`](Self::reveal)
/// shows the text.
pub struct TextEditor<'a, M> {
    content: &'a Content,
    on_action: Option<Box<dyn Fn(Action) -> M + 'a>>,
    on_submit: Option<M>,
    placeholder: Cow<'a, str>,
    label: Cow<'a, str>,
    multiline: bool,
    style: TextStyle,
    padding: Padding,
    width: Length,
    height: Length,
    max_height: f32,
    reveal: bool,
    focus: Option<u64>,
    catches_focus: bool,
}

/// A multi-line editor for `content` that wraps its lines and grows with them, up to its
/// [maximum height](TextEditor::max_height), then scrolls.
pub fn text_editor<'a, M>(content: &'a Content) -> TextEditor<'a, M> {
    TextEditor {
        content,
        on_action: None,
        on_submit: None,
        placeholder: Cow::Borrowed(""),
        label: Cow::Borrowed(""),
        multiline: !content.is_secret(),
        style: TextStyle::default(),
        padding: Padding::all(8.0),
        width: Length::Fill,
        height: Length::Shrink,
        max_height: f32::INFINITY,
        reveal: false,
        focus: None,
        catches_focus: false,
    }
}

/// A single-line input for `content` that scrolls sideways to keep the caret in view. Pasted
/// line breaks become spaces.
pub fn text_input<'a, M>(content: &'a Content) -> TextEditor<'a, M> {
    TextEditor {
        multiline: false,
        ..text_editor(content)
    }
}

impl<'a, M> TextEditor<'a, M> {
    /// Turns each edit into a message; without one the editor is disabled.
    #[must_use]
    pub fn on_action(mut self, f: impl Fn(Action) -> M + 'a) -> Self {
        self.on_action = Some(Box::new(f));
        self
    }

    /// The message Enter publishes, instead of starting a new line (Shift+Enter still does).
    #[must_use]
    pub fn on_submit(mut self, message: M) -> Self {
        self.on_submit = Some(message);
        self
    }

    /// Text shown, muted, while the content is empty.
    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<Cow<'a, str>>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// What the text is for, which screen readers say: the text of a label beside the editor. By
    /// default, its placeholder.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }

    /// Takes keyboard focus when the editor is first shown, and once for each new `revision`: the
    /// app counts them, such as when an entry has to be corrected.
    #[must_use]
    pub fn focus(mut self, revision: u64) -> Self {
        self.focus = Some(revision);
        self
    }

    /// Takes the keyboard focus if the widget that has it goes away, and no
    /// [browsable list](super::VirtualList::browsable) around that takes it. So the user is never
    /// nowhere. If several widgets do that, the last one in the order of Tab gets it.
    ///
    /// Enter still [submits](Self::on_submit), also if it was meant for what is gone.
    #[must_use]
    pub fn catch_focus(mut self, catches: bool) -> Self {
        self.catches_focus = catches;
        self
    }

    /// Whether a secret is shown as it is, for users who want to check what they typed. Screen
    /// readers get it too then, as from any other field. It is still not copied.
    #[must_use]
    pub fn reveal(mut self, reveal: bool) -> Self {
        self.reveal = reveal;
        self
    }

    /// The font size in logical pixels.
    #[must_use]
    pub fn size(mut self, size: f32) -> Self {
        self.style.size = size;
        self
    }

    /// Space around the text.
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

    /// The height; by default, the text's.
    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// The tallest the editor grows before it scrolls, in logical pixels.
    #[must_use]
    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = height;
        self
    }
}

impl<M> fmt::Debug for TextEditor<'_, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextEditor")
            .field("content", &self.content)
            .field("multiline", &self.multiline)
            .field("enabled", &self.on_action.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct State {
    /// The input method's composition, from its start to its end.
    preedit: Option<Preedit>,
    /// The x the caret keeps while Up and Down move it, in logical pixels.
    goal: Option<f32>,
    /// How far the text is scrolled up, in logical pixels.
    offset: f32,
    /// How far a single line is scrolled left, in logical pixels.
    shift: f32,
    /// The text's height and the viewport's at the last layout.
    content: f32,
    viewport: f32,
    /// Keep the caret in view: it moved or the text changed since the wheel last scrolled. Every
    /// layout honours it, so one that runs twice (inside a scrollable) cannot lose it.
    follow: bool,
    /// A selection the pointer is making.
    drag: Option<Drag>,
    /// The last press, to count clicks.
    click: Option<Click>,
    /// The selection and a hash of the text at the last layout, to notice the app changing them.
    seen: Option<(Selection, u64)>,
    /// The last [`focus`](TextEditor::focus) that it took.
    focused: Option<u64>,
    /// The selection a cut copied, removed once the clipboard has it.
    cut: Option<Range<usize>>,
}

#[derive(Debug, Default, Clone)]
struct Preedit {
    text: String,
    /// The caret inside the text, a byte offset.
    cursor: Option<usize>,
}

/// What a drag selects by, and what the click that started it selected.
#[derive(Debug, Clone)]
struct Drag {
    unit: DragUnit,
    origin: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragUnit {
    Grapheme,
    Word,
    Paragraph,
}

#[derive(Debug, Clone, Copy)]
struct Click {
    at: Instant,
    position: Point,
    /// 1 to 3: a click, a double click or a triple click.
    count: u8,
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{B}' | '\u{C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// `text` on one line: each line break becomes a space as long in bytes, so offsets into the
/// text are offsets into what is shown.
fn one_line(text: Cow<'_, str>) -> Cow<'_, str> {
    if !text.contains(is_line_break) {
        return text;
    }
    let flat = text
        .chars()
        .map(|c| match c {
            '\u{85}' => '\u{A0}',
            '\u{2028}' | '\u{2029}' => '\u{2002}',
            c if is_line_break(c) => ' ',
            c => c,
        })
        .collect();
    Cow::Owned(flat)
}

/// The content with the composition in place of the selection.
fn spliced<'t>(
    content: &'t Content,
    preedit: Option<&Preedit>,
) -> (Cow<'t, str>, Option<Range<usize>>, Position) {
    let text = content.text();
    let selection = content.selection();
    match preedit {
        Some(p) if !p.text.is_empty() => {
            let range = selection.range();
            let mut shown = String::with_capacity(text.len() + p.text.len());
            shown.push_str(&text[..range.start]);
            shown.push_str(&p.text);
            shown.push_str(&text[range.end..]);
            let cursor = p
                .cursor
                .filter(|&c| p.text.is_char_boundary(c))
                .unwrap_or(p.text.len());
            // A mark after the composition joins its last character: the underline and a caret
            // at its end take the whole cluster.
            let end = editor::ceil_grapheme(&shown, range.start + p.text.len());
            let caret = editor::ceil_grapheme(&shown, range.start + cursor);
            (
                Cow::Owned(shown),
                Some(range.start..end),
                Position::new(caret),
            )
        }
        _ => (Cow::Borrowed(text), None, selection.focus),
    }
}

/// How far the text reaches left and right of its origin, in logical pixels: spaces at the end of
/// a line hang past its width, on the left in right-to-left text.
fn extent(paragraph: &Paragraph, len: usize, scale: f32) -> (f32, f32) {
    let layout = paragraph.layout();
    let (a, b) = (
        layout.caret(Position::new(0)).x / scale,
        layout.caret(Position::new(len)).x / scale,
    );
    (a.min(b).min(0.0), a.max(b).max(paragraph.size().width))
}

fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The caret's width: one physical pixel, or more on high-density screens.
fn caret_width(scale: f32) -> f32 {
    scale.round().max(1.0) / scale
}

impl<M: Clone> Widget<M> for TextEditor<'_, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits
            .width(self.width)
            .height(self.height)
            .max_height(self.max_height);
        let scale = cx.scale();
        let padding = self.padding;
        let inner = (limits.max().width - padding.horizontal()).max(0.0);
        let enabled = self.on_action.is_some();
        let text = self.content.text();
        let print = if self.content.is_secret() {
            // Not a hash, which would let guesses at the secret be checked.
            text.len() as u64 * 2 + u64::from(self.reveal)
        } else {
            fingerprint(text)
        };
        let seen = (self.content.selection(), print);
        let state = cx.state::<State>();
        if !enabled {
            // A disabled editor hears no more of its composition or its drag.
            state.preedit = None;
            state.drag = None;
        }
        if self.content.is_secret() {
            state.preedit = None;
        }
        // The caret moved or the text changed, whoever did it: show the caret again.
        if state.seen != Some(seen) {
            state.seen = Some(seen);
            state.follow = true;
        }
        let wants_focus = enabled && self.focus.is_some() && state.focused != self.focus;
        if wants_focus {
            state.focused = self.focus;
        }
        let preedit = state.preedit.clone();
        let follow = state.follow;
        if wants_focus {
            cx.request_focus();
        }
        let (shown, _, caret) = self.display(preedit.as_ref());
        let caret_width = caret_width(scale);
        let hint = (shown.is_empty() && !self.placeholder.is_empty()).then_some(&*self.placeholder);
        // Lines leave room for the caret at their end.
        let wrap =
            (self.multiline && inner.is_finite()).then_some((inner - caret_width).max(0.0) * scale);
        let paragraph = if self.content.is_secret() {
            cx.secret_paragraph(&shown, &self.style, None)
        } else {
            cx.paragraph(&shown, &self.style, wrap)
        };
        let placeholder = hint.map(|hint| cx.paragraph(hint, &self.style, wrap));
        // Wrapped lines are aligned in the wrap width, so only a single line's ends say how far
        // it reaches.
        let (left, right) = if self.multiline {
            (0.0, paragraph.size().width)
        } else {
            extent(&paragraph, shown.len(), scale)
        };
        let hint_width = placeholder.as_ref().map_or(0.0, |p| p.size().width);
        let line = paragraph.layout().lines().first().map_or(0.0, |l| l.height) / scale;
        let frame = |content: Size| {
            let size = limits.resolve(
                self.width,
                self.height,
                Size::new(
                    content.width + padding.horizontal(),
                    content.height + padding.vertical(),
                ),
            );
            let viewport = Rect::new(
                padding.left,
                padding.top,
                (size.width - padding.horizontal()).max(0.0),
                (size.height - padding.vertical()).max(0.0),
            );
            (size, viewport)
        };
        let mut content = Size::new(
            (right - left).max(hint_width) + caret_width,
            paragraph.size().height.max(line),
        );
        let (mut size, mut viewport) = frame(content);
        // An editor narrower than the width its lines were broken at (one that shrinks to its
        // text) breaks them again at its own: right-to-left lines, aligned to the wider width,
        // would sit outside it. Half a pixel of slack keeps the same breaks, but shaping again
        // can still break a line more, so the height is taken again.
        let fitted = (viewport.width - caret_width).max(0.0) * scale + 0.5;
        let (paragraph, placeholder) = match wrap {
            Some(width) if fitted < width => {
                let paragraph = cx.paragraph(&shown, &self.style, Some(fitted));
                content.height = paragraph.size().height.max(line);
                (size, viewport) = frame(content);
                let placeholder = hint.map(|hint| cx.paragraph(hint, &self.style, Some(fitted)));
                (paragraph, placeholder)
            }
            _ => (paragraph, placeholder),
        };
        let text = paragraph.size();

        let at = paragraph.layout().caret(caret);
        let state = cx.state::<State>();
        state.content = content.height;
        state.viewport = viewport.height;
        if follow {
            let (top, bottom) = (at.top / scale, (at.top + at.height) / scale);
            if top < state.offset {
                state.offset = top;
            } else if bottom > state.offset + viewport.height {
                state.offset = bottom - viewport.height;
            }
            let x = at.x / scale;
            if x < state.shift {
                state.shift = x;
            } else if x + caret_width > state.shift + viewport.width {
                state.shift = x + caret_width - viewport.width;
            }
        }
        state.offset = state
            .offset
            .clamp(0.0, (content.height - viewport.height).max(0.0));
        state.shift = if self.multiline {
            0.0
        } else {
            // Spaces after right-to-left text hang left of it: the line can scroll that far.
            state
                .shift
                .clamp(left, (right + caret_width - viewport.width).max(left))
        };
        let offset = if self.multiline { state.offset } else { 0.0 };

        let place = |paragraph: Arc<Paragraph>| {
            let mut node = Node::new(Size::new(viewport.width.max(text.width), content.height))
                .paragraph(paragraph);
            node.move_to(viewport.x, viewport.y);
            node
        };
        let mut children = vec![place(paragraph)];
        children.extend(placeholder.map(place));
        Node::with_children(size, children)
            .clip(viewport)
            .scroll(offset)
            .interest(Interest {
                hover: enabled,
                hover_beside: false,
                hover_within: false,
                focusable: enabled,
                in_row: false,
                names_row: false,
                is_quiet: false,
                in_current_row: false,
                row_keys: RowKeys::Away,
                inherits_focus: false,
                catches_focus: enabled && self.catches_focus,
                ime: enabled && !self.content.is_secret(),
                secret: enabled && self.content.is_secret(),
                cursor: enabled.then_some(Cursor::Text),
            })
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let theme = *cx.theme();
        let bounds = node.bounds();
        let enabled = self.on_action.is_some();
        let focused = enabled && cx.is_focused(node);
        let fill = theme.surface;
        cx.fill_rounded(bounds, RADIUS, fill);
        let (border, width) = if focused {
            (theme.focus, 2.0)
        } else if cx.is_hovered(node) {
            (mix(theme.outline, theme.text, 0.3), 1.0)
        } else {
            (theme.outline, 1.0)
        };
        cx.stroke(bounds, RADIUS, width, border);
        let [text_node, rest @ ..] = node.children() else {
            return;
        };
        let Some(paragraph) = text_node.text() else {
            return;
        };
        let state = cx.state::<State>(node);
        let shift = state.map_or(0.0, |s| s.shift);
        let preedit = state.and_then(|s| s.preedit.clone());
        let (_, composed, caret) = self.display(preedit.as_ref());
        let selection = self.shown_selection();
        let show_caret = focused && cx.is_window_focused();
        let takes_ime = enabled && cx.takes_ime(node);
        let placeholder = rest.first().and_then(Node::text);
        let viewport = node.clip.unwrap_or(bounds);
        let scale = cx.scale();
        // Rows as the paragraph draws them: from its snapped top edge.
        let origin = Point::new(
            text_node.bounds().x - shift,
            (text_node.bounds().y * scale).round() / scale,
        );
        let rect = |r: duydas_text::layout::Rect| {
            Rect::new(
                origin.x + r.x / scale,
                origin.y + r.y / scale,
                r.width / scale,
                r.height / scale,
            )
        };
        let text_color = if enabled {
            theme.text
        } else {
            mix(theme.text, fill, 0.45)
        };
        let content = |cx: &mut DrawCx<'_>| {
            let layout = paragraph.layout();
            if composed.is_none() && !selection.is_empty() {
                let color = if focused {
                    theme.selection
                } else {
                    mix(theme.selection, fill, 0.5)
                };
                for r in layout.selection(selection.range()) {
                    cx.fill(rect(r), color);
                }
            }
            if let Some(placeholder) = placeholder {
                cx.paragraph(placeholder, origin, theme.text_muted);
            }
            cx.paragraph(paragraph, origin, text_color);
            if let Some(composed) = composed {
                underline(cx, layout, composed, origin, text_color);
            }
            if show_caret || takes_ime {
                let at = layout.caret(caret);
                let width = caret_width(scale);
                // Spaces hanging past a wrapped line's end leave the caret at the view's edge.
                let x = (origin.x + at.x / scale)
                    .min(viewport.x + viewport.width - width)
                    .max(viewport.x);
                let bar = Rect::new(x, origin.y + at.top / scale, width, at.height / scale);
                if show_caret {
                    cx.fill(bar, text_color);
                }
                if takes_ime {
                    cx.set_ime_area(bar);
                }
            }
        };
        // Inside the rounded fill, a scroll layer may clear to it only if the padding keeps the
        // layer off the corners.
        let behind = if self.padding.min() >= RADIUS {
            fill
        } else {
            Color::TRANSPARENT
        };
        cx.with_background(behind, |cx| {
            if self.multiline {
                cx.with_scroll_layer(node, viewport, content);
            } else {
                cx.with_clip(viewport, content);
            }
        });
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        if self.on_action.is_none() {
            return Status::Ignored;
        }
        let Some(paragraph) = node.children().first().and_then(Node::text).cloned() else {
            return Status::Ignored;
        };
        let target = cx.is_target(node);
        match event {
            Event::PointerPressed {
                button: PointerButton::Left,
                ..
            } => self.press(cx, node, &paragraph),
            Event::PointerMoved { .. } if cx.is_captured(node) => {
                self.drag(cx, node, &paragraph);
                Status::Captured
            }
            Event::PointerReleased {
                button: PointerButton::Left,
                ..
            } if cx.is_captured(node) => {
                cx.state::<State>(node).drag = None;
                cx.release();
                Status::Captured
            }
            Event::PointerCancelled => {
                cx.state::<State>(node).drag = None;
                Status::Captured
            }
            Event::Wheel { .. } if self.multiline && cx.takes_wheel(node) => {
                let (_, dy) = cx.wheel();
                let state = cx.state::<State>(node);
                let max = (state.content - state.viewport).max(0.0);
                let before = state.offset;
                // Positive notches scroll toward the start: the offset shrinks.
                let after = (before - dy).clamp(0.0, max);
                if after != before {
                    state.offset = after;
                    state.follow = false;
                    cx.consume_wheel(0.0, before - after);
                    cx.request_redraw();
                }
                if cx.wheel() == (0.0, 0.0) {
                    Status::Captured
                } else {
                    Status::Ignored
                }
            }
            Event::Key(key) if target => self.key(cx, node, paragraph.layout(), key),
            Event::Char(c) if target => {
                if self.content.is_secret() && is_line_break(*c) {
                    return Status::Captured;
                }
                if !composing(cx, node) {
                    let c = if !self.multiline && is_line_break(*c) {
                        ' '
                    } else {
                        *c
                    };
                    self.act(cx, node, Action::Insert(c.to_string()));
                }
                Status::Captured
            }
            Event::Paste(text) if target => {
                // The composition stays where it is until the input method ends it.
                let text = self.incoming(text);
                if !text.is_empty() && !composing(cx, node) {
                    self.act(cx, node, Action::Paste(text));
                }
                Status::Captured
            }
            Event::Cut(text) if target => {
                // Only what was cut: an update since may have changed the selection.
                let range = cx.state::<State>(node).cut.take();
                let selection = self.content.selection().range();
                if range == Some(selection)
                    && self.content.selected_text() == text
                    && !composing(cx, node)
                {
                    self.act(
                        cx,
                        node,
                        Action::Delete {
                            forward: false,
                            unit: Unit::Grapheme,
                        },
                    );
                }
                Status::Captured
            }
            Event::Ime(ime) if target && !self.content.is_secret() => {
                self.ime(cx, node, ime);
                Status::Captured
            }
            Event::Access(action) if target => self.assist(cx, node, action),
            _ => Status::Ignored,
        }
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let [text_node, ..] = node.children() else {
            return;
        };
        let Some(paragraph) = text_node.text() else {
            return;
        };
        let state = cx.state::<State>(node);
        let shift = state.map_or(0.0, |s| s.shift);
        let preedit = state.and_then(|s| s.preedit.as_ref());
        let composing = preedit.is_some();
        let (_, composed, caret) = self.display(preedit);
        // The caret is in the composition, which took the selection's place.
        let anchor = match composed {
            Some(_) => caret.index,
            None => self.shown_selection().anchor.index,
        };
        let at = text_node.bounds();
        let mut layout = None;
        cx.inside(node, |cx| {
            layout = Some(cx.text(paragraph, at.x - shift, at.y));
        });
        let name = if self.label.is_empty() {
            &self.placeholder
        } else {
            &self.label
        };
        let editor = AccessNode {
            disabled: self.on_action.is_none(),
            protected: self.is_masked(),
            text: layout.map(|layout| Text {
                layout,
                anchor,
                focus: caret.index,
                composing,
            }),
            ..AccessNode::new(Role::TextInput).name(&**name)
        };
        cx.add(node, editor);
    }
}

/// Underlines a composition, as input methods expect, a physical pixel or more below each line's
/// baseline.
fn underline(
    cx: &mut DrawCx<'_>,
    layout: &Layout,
    range: Range<usize>,
    origin: Point,
    color: Color,
) {
    let scale = cx.scale();
    let thickness = scale.round().max(1.0);
    for r in layout.selection(range) {
        let Some(line) = layout.lines().iter().find(|l| l.top == r.y) else {
            continue;
        };
        let y = line.baseline + thickness;
        cx.fill(
            Rect::new(
                origin.x + r.x / scale,
                origin.y + y / scale,
                r.width / scale,
                thickness / scale,
            ),
            color,
        );
    }
}

/// Whether the input method is composing text into the editor, from its start to its commit or
/// end, even while the composition is empty: keys are its, not the editor's.
fn composing<M>(cx: &mut EventCx<'_, M>, node: &Node) -> bool {
    cx.state::<State>(node).preedit.is_some()
}

impl<M> TextEditor<'_, M> {
    /// Whether dots are shown in place of the text.
    fn is_masked(&self) -> bool {
        self.content.is_secret() && !self.reveal
    }

    /// The text as shown: the content with the composition in place of the selection, the
    /// composition's range in it, and where the caret is in it.
    fn display(&self, preedit: Option<&Preedit>) -> (Cow<'_, str>, Option<Range<usize>>, Position) {
        if self.is_masked() {
            let shown = editor::mask(self.content.text());
            return (Cow::Owned(shown), None, self.shown_selection().focus);
        }
        let (shown, composed, caret) = spliced(self.content, preedit);
        let shown = if self.multiline {
            shown
        } else {
            one_line(shown)
        };
        (shown, composed, caret)
    }

    /// The selection in what is shown.
    fn shown_selection(&self) -> Selection {
        let selection = self.content.selection();
        if !self.is_masked() {
            return selection;
        }
        let text = self.content.text();
        let at = |p: Position| Position::new(editor::masked(text, p.index));
        Selection::new(at(selection.anchor), at(selection.focus))
    }

    /// Where in the content an offset in what is shown is.
    fn in_content(&self, index: usize) -> usize {
        if self.is_masked() {
            editor::unmasked(self.content.text(), index)
        } else {
            index
        }
    }
}

impl<M: Clone> TextEditor<'_, M> {
    /// Pasted or committed text as the editor takes it: cleaned, and on one line in a
    /// single-line input.
    fn incoming(&self, text: &str) -> String {
        if self.multiline {
            editor::clean(text).into_owned()
        } else if self.content.is_secret() {
            // The line break copied along with a password is not part of it.
            editor::clean(&text.replace(is_line_break, "")).into_owned()
        } else {
            // Breaks become spaces before cleaning drops those that are control characters.
            let flat = text.replace("\r\n", " ").replace(is_line_break, " ");
            editor::clean(&flat).into_owned()
        }
    }

    fn publish(&self, cx: &mut EventCx<'_, M>, action: Action) {
        if let Some(on_action) = &self.on_action {
            cx.publish(on_action(action));
        }
    }

    /// Does what assistive technology asks, unless the input method is composing.
    fn assist(&self, cx: &mut EventCx<'_, M>, node: &Node, action: &AccessAction) -> Status {
        if !matches!(
            action,
            AccessAction::SetText(_) | AccessAction::SetSelection { .. }
        ) {
            return Status::Ignored;
        }
        if composing(cx, node) {
            return Status::Captured;
        }
        match action {
            AccessAction::SetText(text) => {
                self.act(cx, node, Action::SelectAll);
                // Nothing in place of the text deletes it.
                self.act(cx, node, Action::Paste(self.incoming(text)));
            }
            AccessAction::SetSelection { anchor, focus } => {
                let at = |index| Position::new(self.in_content(index));
                let selection = Selection::new(at(*anchor), at(*focus));
                self.select(cx, node, selection, false);
            }
            _ => {}
        }
        Status::Captured
    }

    /// Publishes an edit, and brings the caret into view after it.
    fn act(&self, cx: &mut EventCx<'_, M>, node: &Node, action: Action) {
        let state = cx.state::<State>(node);
        state.follow = true;
        state.goal = None;
        self.publish(cx, action);
    }

    /// Moves the caret or the selection, and brings the caret into view. A vertical move keeps
    /// the x it aims for.
    fn select(&self, cx: &mut EventCx<'_, M>, node: &Node, selection: Selection, vertical: bool) {
        let state = cx.state::<State>(node);
        state.follow = true;
        if !vertical {
            state.goal = None;
        }
        if selection != self.content.selection() {
            self.publish(cx, Action::Select(selection));
        }
        cx.request_redraw();
    }

    /// The caret position nearest the pointer, and the start of the grapheme under it, if any:
    /// past a character's middle, the caret goes after it, but a double click selects the word
    /// it is in.
    fn hit(
        &self,
        cx: &EventCx<'_, M>,
        node: &Node,
        paragraph: &Paragraph,
        shift: f32,
    ) -> Option<(Position, Option<usize>)> {
        let pointer = cx.pointer()?;
        let text = node.children().first()?.bounds();
        let scale = cx.scale();
        let x = (pointer.x - text.x + shift) * scale;
        let y = pointer.y * scale + node.scroll as f32 - (text.y * scale).round();
        let layout = paragraph.layout();
        let position = layout.hit(x, y);
        let cell = layout.grapheme_at(x, y).map(|g| self.in_content(g.start));
        if self.is_masked() {
            let index = self.in_content(position.index);
            return Some((Position::new(index), cell));
        }
        Some((position, cell))
    }

    /// The word a double click or a word drag takes: the one under the pointer, or past the end
    /// of a line, the last word before it.
    fn word(&self, position: Position, cell: Option<usize>) -> Range<usize> {
        let text = self.content.text();
        if self.is_masked() {
            return 0..text.len();
        }
        cell.map_or_else(|| word_at(text, position.index), |at| segment_at(text, at))
    }

    fn press(&self, cx: &mut EventCx<'_, M>, node: &Node, paragraph: &Paragraph) -> Status {
        // The composition stays where it is until the input method ends it.
        if composing(cx, node) {
            return Status::Captured;
        }
        let shift = cx.state::<State>(node).shift;
        let (Some(pointer), Some((position, cell))) =
            (cx.pointer(), self.hit(cx, node, paragraph, shift))
        else {
            return Status::Captured;
        };
        let now = cx.now();
        let extend = cx.modifiers().shift;
        let state = cx.state::<State>(node);
        let count = match state.click {
            // Shift with a click extends the selection, however soon after the last click.
            Some(last)
                if !extend
                    && now.saturating_duration_since(last.at) <= DOUBLE_CLICK
                    && (pointer.x - last.position.x).abs() <= DOUBLE_CLICK_SLOP
                    && (pointer.y - last.position.y).abs() <= DOUBLE_CLICK_SLOP =>
            {
                last.count % 3 + 1
            }
            _ => 1,
        };
        state.click = (!extend).then_some(Click {
            at: now,
            position: pointer,
            count,
        });
        let text = self.content.text();
        let current = self.content.selection();
        let (unit, origin, selection) = match count {
            1 if extend => (
                DragUnit::Grapheme,
                current.range(),
                Selection::new(current.anchor, position),
            ),
            1 => (
                DragUnit::Grapheme,
                position.index..position.index,
                Selection::caret(position),
            ),
            2 => {
                let word = self.word(position, cell);
                (DragUnit::Word, word.clone(), span(word))
            }
            _ => {
                let line = if self.is_masked() {
                    0..text.len()
                } else {
                    paragraph_at(text, cell.unwrap_or(position.index))
                };
                (DragUnit::Paragraph, line.clone(), span(line))
            }
        };
        cx.state::<State>(node).drag = Some(Drag { unit, origin });
        cx.capture(node);
        self.select(cx, node, selection, false);
        Status::Captured
    }

    /// Extends the selection to the pointer, by the unit the drag started with.
    fn drag(&self, cx: &mut EventCx<'_, M>, node: &Node, paragraph: &Paragraph) {
        // The composition took the selection's place on screen: positions under the pointer are
        // in it, not in the content.
        if composing(cx, node) {
            return;
        }
        let state = cx.state::<State>(node);
        let (Some(drag), shift) = (state.drag.clone(), state.shift) else {
            return;
        };
        let Some((position, cell)) = self.hit(cx, node, paragraph, shift) else {
            return;
        };
        let text = self.content.text();
        let current = self.content.selection();
        let selection = match drag.unit {
            DragUnit::Grapheme => Selection::new(current.anchor, position),
            DragUnit::Word | DragUnit::Paragraph => {
                let under = if drag.unit == DragUnit::Word {
                    self.word(position, cell)
                } else {
                    paragraph_at(text, cell.unwrap_or(position.index))
                };
                // The selection grows from the unit first clicked, whole units at a time.
                if under.start < drag.origin.start {
                    span(drag.origin.end..under.start)
                } else {
                    span(drag.origin.start..under.end.max(drag.origin.end))
                }
            }
        };
        self.select(cx, node, selection, false);
    }

    fn key(&self, cx: &mut EventCx<'_, M>, node: &Node, layout: &Layout, key: &KeyEvent) -> Status {
        if !key.pressed {
            return Status::Ignored;
        }
        // Keys while composing are the input method's; Enter must never send half a word. Tab
        // still moves focus.
        if composing(cx, node) {
            return if key.key == Key::Tab {
                Status::Ignored
            } else {
                Status::Captured
            };
        }
        let Some(command) = cx.keymap().command(key) else {
            return Status::Ignored;
        };
        match command {
            Command::SelectAll => self.act(cx, node, Action::SelectAll),
            Command::Copy => self.copy(cx),
            Command::Cut => self.cut(cx, node),
            Command::Paste => cx.request_paste(node),
            Command::Undo => self.act(cx, node, Action::Undo),
            Command::Redo => self.act(cx, node, Action::Redo),
            Command::Enter { newline } => match &self.on_submit {
                // A held Enter sends once.
                Some(message) if !newline => {
                    if !key.repeat {
                        cx.publish(message.clone());
                    }
                }
                _ if self.multiline => self.act(cx, node, Action::Insert("\n".into())),
                _ => return Status::Ignored,
            },
            Command::Delete { forward, extent } => {
                let action = self.deletion(layout, cx.keymap(), forward, extent);
                self.act(cx, node, action);
            }
            Command::Move { motion, extend } => {
                let Some(position) = self.destination(cx, node, layout, motion, extend) else {
                    return Status::Ignored;
                };
                let selection = if extend {
                    Selection::new(self.content.selection().anchor, position)
                } else {
                    Selection::caret(position)
                };
                self.select(cx, node, selection, motion.is_vertical());
            }
            Command::Scroll(to) => return self.scroll(cx, node, to),
        }
        Status::Captured
    }

    /// The deletion a key asks for, with lines as they are laid out.
    fn deletion(&self, layout: &Layout, keymap: Keymap, forward: bool, extent: Extent) -> Action {
        let unit = |unit| Action::Delete { forward, unit };
        let text = self.content.text();
        let current = self.content.selection();
        if !current.is_empty() {
            return unit(Unit::Grapheme);
        }
        let at = current.focus;
        let to = match extent {
            Extent::Word | Extent::Line | Extent::Paragraph if self.is_masked() => {
                if forward {
                    text.len()
                } else {
                    0
                }
            }
            Extent::Grapheme => at.index,
            Extent::Word if keymap == Keymap::Pc => return unit(Unit::Word),
            Extent::Word if forward => word_end_after(text, at.index),
            Extent::Word => word_start_before(text, at.index),
            Extent::Line if forward => layout.line_end(layout.line_of(at)).index,
            Extent::Line => layout.line_start(layout.line_of(at)).index,
            Extent::Paragraph if forward => paragraph_at(text, at.index).end,
            Extent::Paragraph => paragraph_at(text, at.index).start,
        };
        if to == at.index {
            // Already at the end of it: the line break goes, as on macOS.
            return unit(Unit::Grapheme);
        }
        Action::DeleteTo(to)
    }

    /// Where a motion takes the caret; none if an editor of this kind has no use for it.
    fn destination(
        &self,
        cx: &mut EventCx<'_, M>,
        node: &Node,
        layout: &Layout,
        motion: Motion,
        extend: bool,
    ) -> Option<Position> {
        let text = self.content.text();
        let current = self.content.selection();
        let focus = current.focus;
        let mac = cx.keymap() == Keymap::Mac;
        if self.is_masked() {
            return self.masked_destination(motion, extend, mac);
        }
        let collapse = !extend && !current.is_empty();
        let line = layout.line_of(focus);
        let ltr = layout.lines()[line].direction == Direction::LeftToRight;
        let paragraph = paragraph_at(text, focus.index);
        Some(match motion {
            Motion::Left | Motion::Right => {
                let right = motion == Motion::Right;
                if collapse {
                    // A selection collapses to its end on that side.
                    let (a, f) = (layout.caret(current.anchor), layout.caret(focus));
                    let anchor_first = (a.line, a.x) < (f.line, f.x);
                    if anchor_first != right {
                        current.anchor
                    } else {
                        focus
                    }
                } else if right {
                    layout.move_right(focus)
                } else {
                    layout.move_left(focus)
                }
            }
            Motion::Backward if collapse => Position::new(current.range().start),
            Motion::Forward if collapse => Position::new(current.range().end),
            Motion::Backward => Position::new(prev_grapheme_boundary(text, focus.index)),
            Motion::Forward => Position::new(next_grapheme_boundary(text, focus.index)),
            Motion::WordLeft | Motion::WordRight => {
                let forward = (motion == Motion::WordRight) == ltr;
                Position::new(match (mac, forward) {
                    (false, false) => word_before(text, focus.index),
                    (false, true) => word_after(text, focus.index),
                    (true, false) => word_start_before(text, focus.index),
                    (true, true) => word_end_after(text, focus.index),
                })
            }
            Motion::LineLeft if ltr => layout.line_start(line),
            Motion::LineRight if !ltr => layout.line_start(line),
            Motion::LineLeft | Motion::LineRight => layout.line_end(line),
            Motion::LineStart => layout.line_start(line),
            Motion::LineEnd => layout.line_end(line),
            Motion::ParagraphBackward if focus.index == paragraph.start => {
                let before = prev_grapheme_boundary(text, focus.index);
                Position::new(paragraph_at(text, before).start)
            }
            Motion::ParagraphForward if focus.index == paragraph.end => {
                let after = next_grapheme_boundary(text, focus.index);
                Position::new(paragraph_at(text, after).end)
            }
            Motion::ParagraphStart | Motion::ParagraphBackward => Position::new(paragraph.start),
            Motion::ParagraphEnd | Motion::ParagraphForward => Position::new(paragraph.end),
            Motion::TextStart => Position::new(0),
            Motion::TextEnd => Position::new(text.len()),
            // On macOS, up and down go to the ends of a single line too.
            Motion::Up | Motion::Down if !self.multiline && !mac => return None,
            Motion::PageUp | Motion::PageDown if !self.multiline => return None,
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => {
                let at = layout.caret(focus);
                let scale = cx.scale();
                let state = cx.state::<State>(node);
                // Kept in logical pixels, so a change of scale between two presses keeps it.
                let goal = state.goal.unwrap_or(at.x / scale);
                state.goal = Some(goal);
                let goal = goal * scale;
                let page = state.viewport * scale;
                let last = layout.lines().len() - 1;
                match motion {
                    Motion::Up if at.line == 0 => Position::new(0),
                    Motion::Up => layout.hit_line(at.line - 1, goal),
                    Motion::Down if at.line == last => Position::new(text.len()),
                    Motion::Down => layout.hit_line(at.line + 1, goal),
                    Motion::PageUp => {
                        let y = at.top + at.height / 2.0 - page;
                        if y < 0.0 {
                            layout.hit_line(0, goal)
                        } else {
                            layout.hit(goal, y)
                        }
                    }
                    _ => layout.hit(goal, at.top + at.height / 2.0 + page),
                }
            }
        })
    }

    /// [`destination`](Self::destination) among dots, which run from left to right on one line.
    fn masked_destination(&self, motion: Motion, extend: bool, mac: bool) -> Option<Position> {
        let text = self.content.text();
        let current = self.content.selection();
        let at = current.focus.index;
        let collapse = !extend && !current.is_empty();
        Some(Position::new(match motion {
            Motion::Left | Motion::Backward if collapse => current.range().start,
            Motion::Right | Motion::Forward if collapse => current.range().end,
            Motion::Left | Motion::Backward => prev_grapheme_boundary(text, at),
            Motion::Right | Motion::Forward => next_grapheme_boundary(text, at),
            Motion::Up | Motion::Down if !mac => return None,
            Motion::PageUp | Motion::PageDown => return None,
            Motion::Up
            | Motion::WordLeft
            | Motion::LineLeft
            | Motion::LineStart
            | Motion::ParagraphStart
            | Motion::ParagraphBackward
            | Motion::TextStart => 0,
            Motion::Down
            | Motion::WordRight
            | Motion::LineRight
            | Motion::LineEnd
            | Motion::ParagraphEnd
            | Motion::ParagraphForward
            | Motion::TextEnd => text.len(),
        }))
    }

    /// Scrolls the text, if there is more of it than shows.
    fn scroll(&self, cx: &mut EventCx<'_, M>, node: &Node, to: Scroll) -> Status {
        let state = cx.state::<State>(node);
        let max = (state.content - state.viewport).max(0.0);
        if !self.multiline || max == 0.0 {
            return Status::Ignored;
        }
        let offset = match to {
            Scroll::Start => 0.0,
            Scroll::End => max,
            Scroll::PageUp => state.offset - state.viewport,
            Scroll::PageDown => state.offset + state.viewport,
        };
        state.offset = offset.clamp(0.0, max);
        state.follow = false;
        cx.request_redraw();
        Status::Captured
    }

    fn copy(&self, cx: &mut EventCx<'_, M>) {
        let selected = self.content.selected_text();
        if !selected.is_empty() && !self.content.is_secret() {
            cx.set_clipboard(selected);
        }
    }

    /// Copies the selection; [`Event::Cut`] removes it once the clipboard has it.
    fn cut(&self, cx: &mut EventCx<'_, M>, node: &Node) {
        let selected = self.content.selected_text();
        if !selected.is_empty() && !self.content.is_secret() {
            cx.state::<State>(node).cut = Some(self.content.selection().range());
            cx.cut(node, selected);
        }
    }

    fn ime(&self, cx: &mut EventCx<'_, M>, node: &Node, ime: &ImeEvent) {
        let state = cx.state::<State>(node);
        match ime {
            ImeEvent::Start => state.preedit = Some(Preedit::default()),
            ImeEvent::Preedit { text, cursor } => {
                state.preedit = Some(Preedit {
                    text: text.clone(),
                    cursor: *cursor,
                });
                state.follow = true;
            }
            ImeEvent::Commit(text) => {
                state.preedit = None;
                let text = self.incoming(text);
                // An empty insert would delete the selection.
                if !text.is_empty() {
                    self.act(cx, node, Action::Paste(text));
                }
            }
            ImeEvent::End => state.preedit = None,
            _ => {}
        }
        cx.request_redraw();
    }
}

/// A selection over `range`, anchored at its start.
fn span(range: Range<usize>) -> Selection {
    Selection::new(Position::new(range.start), Position::new(range.end))
}

impl<'a, M: Clone + 'a> From<TextEditor<'a, M>> for Element<'a, M> {
    fn from(editor: TextEditor<'a, M>) -> Self {
        Element::new(editor)
    }
}
