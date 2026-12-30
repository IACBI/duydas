//! What assistive technology, such as a screen reader, sees of the view (ADR 0042).

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use duydas_render::IRect;
use duydas_sys::access::{Node as AccessNode, NodeId, TextLayout, TextUnit, Tree};
use duydas_sys::window;
use duydas_text::{is_grapheme_boundary, next_grapheme_boundary, prev_grapheme_boundary};

use crate::editor::{Position, word_after, word_before};
use crate::geometry::{Rect, snap_rect};
use crate::id::Id;
use crate::layout::Node;
use crate::store::Store;
use crate::text::Paragraph;
use crate::widget::{Element, Interaction, add_translation};

/// Describes widgets to assistive technology, in [`Widget::access`](crate::Widget::access).
#[derive(Debug)]
pub struct AccessCx<'a> {
    pub(crate) tree: &'a mut Tree,
    /// What the nodes added go into.
    pub(crate) parent: NodeId,
    pub(crate) store: &'a Store,
    pub(crate) interaction: &'a Interaction,
    pub(crate) scale: f32,
    /// Physical pixels the enclosing scrollables moved their content up by.
    pub(crate) translate: i32,
    /// What the enclosing widgets leave visible, in physical window pixels.
    pub(crate) clip: IRect,
    /// Text here is the name of what holds it, not something of its own.
    pub(crate) names: bool,
    /// Nodes that stand for a widget without being it, and the widget actions on them go to.
    pub(crate) aliases: &'a mut HashMap<NodeId, Id>,
}

impl AccessCx<'_> {
    /// The widget's state, if it has one of this type.
    pub fn state<S: 'static>(&self, node: &Node) -> Option<&S> {
        self.store.get(node.id())
    }

    /// Whether the widget has keyboard focus.
    pub fn is_focused(&self, node: &Node) -> bool {
        self.interaction.window_focused && self.interaction.focused == node.id
    }

    /// Whether the widget's pop-up is open.
    pub fn is_popup_open(&self, node: &Node) -> bool {
        crate::widget::is_popup_of(self.interaction, node)
    }

    /// Whether text here is the name of what holds it (see [`naming`](Self::naming)).
    pub fn is_naming(&self) -> bool {
        self.names
    }

    /// Adds the widget. Its place and whether it can have focus come from its layout.
    pub fn add(&mut self, node: &Node, access: AccessNode) {
        self.add_with(node, access, |_| {});
    }

    /// Adds the widget, with what `f` adds inside it.
    pub fn add_with(&mut self, node: &Node, access: AccessNode, f: impl FnOnce(&mut Self)) {
        if let Some(id) = node.id {
            self.add_as(node, node_id(id), access, f);
        }
    }

    /// Adds a node that stands for the widget without being it, so that the widget can still
    /// describe itself inside: a list's item around a row. Actions on it go to the widget.
    pub(crate) fn add_around(
        &mut self,
        node: &Node,
        access: AccessNode,
        f: impl FnOnce(&mut Self),
    ) {
        if let Some(id) = node.id {
            let around = around(id);
            self.aliases.insert(around, id);
            self.add_as(node, around, access, f);
        }
    }

    /// Says that the node around a widget (see [`add_around`](Self::add_around)) is the one
    /// keys go to.
    pub(crate) fn set_focus_around(&mut self, node: &Node) {
        if self.interaction.window_focused
            && let Some(id) = node.id
        {
            self.tree.set_focus(Some(around(id)));
        }
    }

    fn add_as(&mut self, node: &Node, id: NodeId, access: AccessNode, f: impl FnOnce(&mut Self)) {
        let rect = snap_rect(node.bounds, self.scale).translate(0, -self.translate);
        let visible = rect.intersect(&self.clip);
        let offscreen = visible.is_empty();
        let access = AccessNode {
            bounds: to_window(if offscreen { rect } else { visible }),
            offscreen: access.offscreen || offscreen,
            focusable: access.focusable || node.interest.focusable,
            ..access
        };
        if !self.tree.push(self.parent, id, access) {
            return;
        }
        if self.is_focused(node) {
            self.tree.set_focus(Some(id));
        }
        let parent = std::mem::replace(&mut self.parent, id);
        f(self);
        self.parent = parent;
    }

    /// Says that a widget already added is the one keys go to, instead of the focused one that
    /// holds it: the highlighted option of a menu.
    pub fn set_focus(&mut self, node: &Node) {
        if self.interaction.window_focused {
            self.tree.set_focus(node.id.map(node_id));
        }
    }

    /// Runs `f` with text as the name of what holds it: a button's label is not told again
    /// inside the button.
    pub fn naming(&mut self, f: impl FnOnce(&mut Self)) {
        let names = std::mem::replace(&mut self.names, true);
        f(self);
        self.names = names;
    }

    /// Describes a widget's children, scrolled and clipped as the widget's layout says.
    pub fn forward<M>(&mut self, children: &[Element<'_, M>], node: &Node) {
        self.inside(node, |cx| {
            for (child, child_node) in children.iter().zip(node.children()) {
                child.widget().access(cx, child_node);
            }
        });
    }

    /// Runs `f` for what is inside a widget, scrolled and clipped as the widget's layout says.
    pub fn inside(&mut self, node: &Node, f: impl FnOnce(&mut Self)) {
        let saved = (self.translate, self.clip);
        let place = |rect: Rect| snap_rect(rect, self.scale).translate(0, -self.translate);
        let mut clip = self.clip.intersect(&place(node.bounds));
        if let Some(viewport) = node.clip {
            clip = clip.intersect(&place(viewport));
        }
        self.clip = clip;
        self.translate = add_translation(self.translate, node.scroll);
        f(self);
        (self.translate, self.clip) = saved;
    }

    /// Laid-out text whose paragraph was drawn at (`x`, `y`) logical pixels, as seen inside the
    /// widget it is in.
    pub(crate) fn text(&self, paragraph: &Arc<Paragraph>, x: f32, y: f32) -> Arc<dyn TextLayout> {
        Arc::new(ShownText {
            paragraph: Arc::clone(paragraph),
            x: x * self.scale,
            y: (y * self.scale).round() - self.translate as f32,
            clip: self.clip,
        })
    }
}

/// The id of the node around a widget, which no widget has.
fn around(id: Id) -> NodeId {
    const AROUND: u64 = 0x3C6E_F372_FE94_F82B;
    node_id(id.keyed(AROUND))
}

pub(crate) fn node_id(id: Id) -> NodeId {
    NodeId(id.raw())
}

pub(crate) fn to_window(r: IRect) -> window::Rect {
    window::Rect {
        x: r.x0,
        y: r.y0,
        width: r.width(),
        height: r.height(),
    }
}

/// The text in a widget, which names it.
pub(crate) fn label(node: &Node) -> String {
    fn collect(node: &Node, label: &mut String) {
        if let Some(paragraph) = node.text().filter(|_| !node.is_untold) {
            let text = paragraph.shaped().text();
            if !label.is_empty() && !text.is_empty() {
                label.push(' ');
            }
            label.push_str(text);
        }
        // Each row of a list would be called after what is the same in all of them.
        for child in node
            .children()
            .iter()
            .filter(|child| !child.interest.in_row || child.interest.names_row)
        {
            collect(child, label);
        }
    }
    let mut text = String::new();
    collect(node, &mut text);
    text
}

/// Text on screen.
struct ShownText {
    paragraph: Arc<Paragraph>,
    /// The paragraph's top-left corner, in physical window pixels.
    x: f32,
    y: f32,
    /// What of the window shows the text.
    clip: IRect,
}

impl fmt::Debug for ShownText {
    // Without the text: it is the user's, and no log's business.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShownText").finish_non_exhaustive()
    }
}

fn is_paragraph_break(c: char) -> bool {
    matches!(c, '\n' | '\u{2029}')
}

impl ShownText {
    /// Where the lines start, in order.
    fn lines(&self) -> impl DoubleEndedIterator<Item = usize> {
        self.paragraph
            .layout()
            .lines()
            .iter()
            .map(|line| line.range.start)
    }
}

impl TextLayout for ShownText {
    fn text(&self) -> &str {
        self.paragraph.shaped().text()
    }

    fn starts(&self, unit: TextUnit, at: usize) -> bool {
        let text = self.text();
        match unit {
            _ if at > text.len() => false,
            TextUnit::Character => is_grapheme_boundary(text, at),
            _ if at == 0 => true,
            TextUnit::Word => {
                at < text.len() && word_after(text, prev_grapheme_boundary(text, at)) == at
            }
            TextUnit::Line => self.lines().any(|start| start == at),
            TextUnit::Paragraph => text
                .get(..at)
                .is_some_and(|before| before.ends_with(is_paragraph_break)),
        }
    }

    fn next(&self, unit: TextUnit, at: usize) -> usize {
        let text = self.text();
        if at >= text.len() {
            return text.len();
        }
        match unit {
            TextUnit::Character => next_grapheme_boundary(text, at),
            TextUnit::Word => word_after(text, at),
            TextUnit::Line => self.lines().find(|&start| start > at).unwrap_or(text.len()),
            TextUnit::Paragraph => text
                .char_indices()
                .find(|&(i, c)| i >= at && is_paragraph_break(c))
                .map_or(text.len(), |(i, c)| i + c.len_utf8()),
        }
    }

    fn previous(&self, unit: TextUnit, at: usize) -> usize {
        let text = self.text();
        let at = at.min(text.len());
        match unit {
            TextUnit::Character => prev_grapheme_boundary(text, at),
            TextUnit::Word => word_before(text, at),
            TextUnit::Line => self.lines().rev().find(|&start| start < at).unwrap_or(0),
            TextUnit::Paragraph => text
                .char_indices()
                .rev()
                .map(|(i, c)| (i + c.len_utf8(), c))
                .find(|&(end, c)| end < at && is_paragraph_break(c))
                .map_or(0, |(end, _)| end),
        }
    }

    fn rects(&self, range: Range<usize>) -> Vec<window::Rect> {
        self.paragraph
            .layout()
            .selection(range)
            .into_iter()
            .map(|r| {
                let (x, y) = (self.x + r.x, self.y + r.y);
                // Every pixel the text touches.
                IRect::new(
                    x.floor() as i32,
                    y.floor() as i32,
                    (x + r.width).ceil() as i32,
                    (y + r.height).ceil() as i32,
                )
                .intersect(&self.clip)
            })
            .filter(|r| !r.is_empty())
            .map(to_window)
            .collect()
    }

    fn offset_at(&self, x: i32, y: i32) -> usize {
        self.paragraph
            .layout()
            .hit(x as f32 - self.x, y as f32 - self.y)
            .index
    }

    fn caret(&self, at: usize) -> Option<window::Rect> {
        if self.clip.is_empty() {
            return None;
        }
        let caret = self.paragraph.layout().caret(Position::new(at));
        // As the editor draws it: spaces hanging past a wrapped line's end leave the caret at
        // the view's edge.
        let x = ((self.x + caret.x).floor() as i32).clamp(self.clip.x0, self.clip.x1 - 1);
        let y = self.y + caret.top;
        let bar = IRect::new(x, y.floor() as i32, x + 1, (y + caret.height).ceil() as i32)
            .intersect(&self.clip);
        (!bar.is_empty()).then(|| to_window(bar))
    }

    fn character_at(&self, x: i32, y: i32) -> Option<Range<usize>> {
        let under = self
            .paragraph
            .layout()
            .grapheme_at(x as f32 - self.x, y as f32 - self.y)?;
        // `grapheme_at` takes the nearest line: only a point on the character, in view, counts.
        let on = |r: &window::Rect| {
            (r.x..r.x.saturating_add_unsigned(r.width)).contains(&x)
                && (r.y..r.y.saturating_add_unsigned(r.height)).contains(&y)
        };
        self.rects(under.clone()).iter().any(on).then_some(under)
    }
}
