//! What assistive technology (screen readers, magnifiers, voice control) sees of the window, and
//! what it asks for (ADR 0042).
//!
//! The window is a [`Tree`] of [`Node`]s. The handler builds one only once something asked for
//! it ([`Event::Activated`]), and again whenever what is on screen changes. Each tree is a
//! snapshot: the system's accessibility service reads it, from any thread, without waiting for
//! the window's, and the window layer tells the service what changed from one to the next.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::window::Rect;

/// A node's identity from one tree to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u64);

impl NodeId {
    /// The window, the root of every tree.
    pub const WINDOW: Self = Self(0);
}

/// What a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    /// The window.
    Window,
    /// Text that cannot be edited.
    Text,
    /// Text that heads what follows it, with its level from 1 to 9.
    Heading(u8),
    /// A picture, with what it shows as its name.
    Image,
    /// A button.
    Button,
    /// Something that is on or off.
    CheckBox,
    /// Text the user edits.
    TextInput,
    /// A field showing one of several options, which opens a list of them.
    ComboBox,
    /// A list.
    List,
    /// An item of a list.
    ListItem,
}

/// Something on screen, as assistive technology sees it.
#[derive(Debug, Clone)]
pub struct Node {
    /// What it is.
    pub role: Role,
    /// What it is called: a button's label, a message's text.
    pub name: String,
    /// The option a [`Role::ComboBox`] shows.
    pub value: Option<String>,
    /// The text of a [`Role::TextInput`].
    pub text: Option<Text>,
    /// Where it is, in physical pixels from the client area's top-left corner.
    pub bounds: Rect,
    /// Scrolled out of view.
    pub offscreen: bool,
    /// It can have keyboard focus.
    pub focusable: bool,
    /// It does not react for now.
    pub disabled: bool,
    /// Whether what it opens is open, if it opens something.
    pub expanded: Option<bool>,
    /// Whether it is the option selected, if it is one.
    pub selected: Option<bool>,
    /// Whether a [`Role::CheckBox`] is on.
    pub checked: Option<bool>,
    /// Its place among its siblings, from 1, and how many there are, with those the tree leaves
    /// out.
    pub position: Option<(u32, u32)>,
    /// It is above whatever else is in the same place: a menu.
    pub above: bool,
    /// The text of a [`Role::TextInput`] stands for a secret, such as a password, and is not
    /// what the user typed.
    pub protected: bool,
}

impl Node {
    /// A node without a name or a place.
    pub fn new(role: Role) -> Self {
        Self {
            role,
            name: String::new(),
            value: None,
            text: None,
            bounds: Rect::default(),
            offscreen: false,
            focusable: false,
            disabled: false,
            expanded: None,
            selected: None,
            checked: None,
            position: None,
            above: false,
            protected: false,
        }
    }

    /// The node with this name.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

/// A stretch of text to read or move by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextUnit {
    /// What a user sees as one character.
    Character,
    /// A word, with the spaces after it.
    Word,
    /// A line as it is laid out.
    Line,
    /// A paragraph, with the line break that ends it.
    Paragraph,
}

/// Text as it is laid out. Offsets are in bytes.
pub trait TextLayout: fmt::Debug + Send + Sync {
    /// The text.
    fn text(&self) -> &str;
    /// Whether a unit starts at `at`, or could: at the end of the text, for characters and for
    /// an empty last line.
    fn starts(&self, unit: TextUnit, at: usize) -> bool;
    /// Where the first unit after `at` starts, or the end of the text.
    fn next(&self, unit: TextUnit, at: usize) -> usize;
    /// Where the last unit before `at` starts, or the start of the text.
    fn previous(&self, unit: TextUnit, at: usize) -> usize;
    /// What of a stretch of text is in view, line by line, in the pixels of [`Node::bounds`].
    fn rects(&self, range: Range<usize>) -> Vec<Rect>;
    /// The offset nearest to a point.
    fn offset_at(&self, x: i32, y: i32) -> usize;

    /// Where a caret at `at` shows, as a bar a pixel wide; none out of view. By default, the
    /// leading edge of the character after it, or the trailing edge of the one before it at
    /// the end of the text or a line break, both as if the text ran left to right.
    fn caret(&self, at: usize) -> Option<Rect> {
        let after = self.next(TextUnit::Character, at);
        if let Some(&rect) = self.rects(at..after).first() {
            return Some(Rect { width: 1, ..rect });
        }
        // Not the line before: the character after may be on a line out of view.
        let breaks = |c| matches!(c, '\n' | '\r' | '\u{2029}');
        if !self
            .text()
            .get(at..after)
            .is_some_and(|next| next.chars().all(breaks))
        {
            return None;
        }
        let before = self.previous(TextUnit::Character, at);
        self.rects(before..at).last().map(|&rect| Rect {
            x: rect.x.saturating_add_unsigned(rect.width),
            width: 1,
            ..rect
        })
    }

    /// The character under a point, if one is. By default, whichever of the characters on
    /// either side of [`offset_at`](Self::offset_at) holds the point.
    fn character_at(&self, x: i32, y: i32) -> Option<Range<usize>> {
        let at = self.offset_at(x, y);
        let before = self.previous(TextUnit::Character, at)..at;
        let after = at..self.next(TextUnit::Character, at);
        [before, after].into_iter().find(|range| {
            !range.is_empty()
                && self
                    .rects(range.clone())
                    .into_iter()
                    .any(|r| contains(r, x, y))
        })
    }
}

/// Editable text and what of it is selected.
#[derive(Debug, Clone)]
pub struct Text {
    /// The text, laid out.
    pub layout: Arc<dyn TextLayout>,
    /// Where the selection started.
    pub anchor: usize,
    /// Where the caret is.
    pub focus: usize,
    /// Whether an input method is composing in the text, which then is not to be changed.
    pub composing: bool,
}

impl Text {
    /// The selected bytes, start first.
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.focus)..self.anchor.max(self.focus)
    }
}

/// What assistive technology asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Something wants the tree. From now on, give it with
    /// [`Context::set_access_tree`](crate::window::Context::set_access_tree) whenever it changes.
    Activated,
    /// Something wants a node to do this. The node may be gone.
    Action(NodeId, Action),
}

/// Something assistive technology asks of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// To take keyboard focus.
    Focus,
    /// To do what a click does.
    Press,
    /// To open what it opens.
    Expand,
    /// To close it.
    Collapse,
    /// To become the option selected.
    Select,
    /// To scroll into view.
    Reveal,
    /// To replace its text.
    SetText(String),
    /// To select this much of its text, as byte offsets.
    SetSelection {
        /// Where the selection starts.
        anchor: usize,
        /// Where the caret goes.
        focus: usize,
    },
}

/// A node in its place.
#[derive(Debug, Clone)]
struct Entry {
    node: Node,
    parent: Option<NodeId>,
    /// Which of its parent's children it is.
    index: usize,
    children: Vec<NodeId>,
}

/// The window as assistive technology sees it: a snapshot.
#[derive(Debug, Clone)]
pub struct Tree {
    entries: HashMap<NodeId, Entry>,
    focus: Option<NodeId>,
}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

impl Tree {
    /// A window with nothing in it.
    pub fn new() -> Self {
        let window = Entry {
            node: Node::new(Role::Window),
            parent: None,
            index: 0,
            children: Vec::new(),
        };
        Self {
            entries: HashMap::from([(NodeId::WINDOW, window)]),
            focus: None,
        }
    }

    /// Adds a node as its parent's last child. False, with nothing added, when the tree lacks
    /// the parent or has the id already.
    pub fn push(&mut self, parent: NodeId, id: NodeId, node: Node) -> bool {
        if self.entries.contains_key(&id) {
            return false;
        }
        let Some(entry) = self.entries.get_mut(&parent) else {
            return false;
        };
        let index = entry.children.len();
        entry.children.push(id);
        self.entries.insert(
            id,
            Entry {
                node,
                parent: Some(parent),
                index,
                children: Vec::new(),
            },
        );
        true
    }

    /// The node with this id.
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.entries.get(&id).map(|entry| &entry.node)
    }

    /// The node with this id, to change it.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.entries.get_mut(&id).map(|entry| &mut entry.node)
    }

    /// The node's children, in order.
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.entries.get(&id).map_or(&[], |entry| &entry.children)
    }

    /// The node's parent.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.entries.get(&id)?.parent
    }

    /// Whether a list is the menu of a combo box, or an item is in one.
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    pub(crate) fn in_menu(&self, id: NodeId) -> bool {
        let has = |id: Option<NodeId>, role| {
            id.and_then(|id| self.get(id))
                .is_some_and(|node| node.role == role)
        };
        let is_menu =
            |id: NodeId| has(Some(id), Role::List) && has(self.parent(id), Role::ComboBox);
        is_menu(id) || self.parent(id).is_some_and(is_menu)
    }

    /// The sibling `by` places after the node, or before it.
    pub fn sibling(&self, id: NodeId, by: isize) -> Option<NodeId> {
        let entry = self.entries.get(&id)?;
        let siblings = self.children(entry.parent?);
        siblings.get(entry.index.checked_add_signed(by)?).copied()
    }

    /// The node with keyboard focus, while the window has it.
    pub fn focus(&self) -> Option<NodeId> {
        self.focus
    }

    /// Sets the node with keyboard focus, or none. A node the tree does not have changes
    /// nothing.
    pub fn set_focus(&mut self, focus: Option<NodeId>) {
        match focus {
            Some(id) if !self.entries.contains_key(&id) => {}
            focus => self.focus = focus,
        }
    }

    /// The innermost node at a point of the client area; the window when there is no other.
    pub fn hit(&self, x: i32, y: i32) -> NodeId {
        let above = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.node.above)
            .find_map(|(&id, _)| self.hit_in(id, x, y));
        above
            .or_else(|| self.hit_in(NodeId::WINDOW, x, y))
            .unwrap_or(NodeId::WINDOW)
    }

    fn hit_in(&self, id: NodeId, x: i32, y: i32) -> Option<NodeId> {
        let entry = self.entries.get(&id)?;
        // A node's children may be outside it, as the menu of a combo box is.
        let inside = entry
            .children
            .iter()
            .rev()
            .find_map(|&child| self.hit_in(child, x, y));
        inside.or_else(|| {
            let node = &entry.node;
            (id != NodeId::WINDOW && !node.offscreen && contains(node.bounds, x, y)).then_some(id)
        })
    }
}

pub(crate) fn contains(rect: Rect, x: i32, y: i32) -> bool {
    let within = |at: i32, start: i32, length: u32| {
        let along = i64::from(at) - i64::from(start);
        along >= 0 && along < i64::from(length)
    };
    within(x, rect.x, rect.width) && within(y, rect.y, rect.height)
}

/// Something that differs between two trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(
        dead_code,
        reason = "every bridge to a screen reader tells what changed"
    )
)]
pub(crate) enum Change {
    /// The node has other children, or has them in another order.
    Children(NodeId),
    /// The node has another name.
    Name(NodeId),
    /// The node has another value.
    Value(NodeId),
    /// The node became enabled or disabled.
    Enabled(NodeId),
    /// What the node opens opened or closed.
    Expanded(NodeId),
    /// The node became the option selected.
    Selected(NodeId),
    /// The node was turned on or off.
    Checked(NodeId),
    /// The node's text changed.
    Text(NodeId),
    /// The caret moved in the node's text, or what is selected changed.
    Selection(NodeId),
    /// Keyboard focus moved to the node.
    Focus(NodeId),
}

/// What changed from one tree to the next, in the order to tell: first what is there, then what
/// it is like, then where focus is.
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(
        dead_code,
        reason = "every bridge to a screen reader tells what changed"
    )
)]
pub(crate) fn changes(old: &Tree, new: &Tree) -> Vec<Change> {
    let mut children = Vec::new();
    let mut rest = Vec::new();
    // In tree order, which a map does not keep.
    let mut pending = vec![NodeId::WINDOW];
    while let Some(id) = pending.pop() {
        let Some(now) = new.entries.get(&id) else {
            continue;
        };
        pending.extend(now.children.iter().rev());
        let Some(before) = old.entries.get(&id) else {
            // Its parent has other children, which says it all; but a menu opens with an option
            // selected, and no one hears of that.
            continue;
        };
        if now.children != before.children {
            children.push(Change::Children(id));
        }
        let (now, before) = (&now.node, &before.node);
        if now.name != before.name {
            rest.push(Change::Name(id));
        }
        if now.value != before.value {
            rest.push(Change::Value(id));
        }
        if now.disabled != before.disabled {
            rest.push(Change::Enabled(id));
        }
        if now.expanded != before.expanded {
            rest.push(Change::Expanded(id));
        }
        if now.selected == Some(true) && before.selected != Some(true) {
            rest.push(Change::Selected(id));
        }
        if now.checked != before.checked {
            rest.push(Change::Checked(id));
        }
        if let (Some(now), Some(before)) = (&now.text, &before.text) {
            let edited = now.layout.text() != before.layout.text();
            if edited {
                rest.push(Change::Text(id));
            }
            if edited || (now.anchor, now.focus) != (before.anchor, before.focus) {
                rest.push(Change::Selection(id));
            }
        }
    }
    children.extend(rest);
    if new.focus != old.focus
        && let Some(id) = new.focus
    {
        children.push(Change::Focus(id));
    }
    children
}

/// The lines of a text with something in view, in `bounds`, its node's.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(
        dead_code,
        reason = "only the UI Automation and macOS bridges ask for the text in view"
    )
)]
pub(crate) fn visible(layout: &dyn TextLayout, bounds: Rect) -> Range<usize> {
    let right = bounds
        .x
        .saturating_add_unsigned(bounds.width.saturating_sub(1));
    let bottom = bounds
        .y
        .saturating_add_unsigned(bounds.height.saturating_sub(1));
    // A corner may be either end of a line: right-to-left text puts its start on the right.
    let corners = [
        layout.offset_at(bounds.x, bounds.y),
        layout.offset_at(right, bounds.y),
        layout.offset_at(bounds.x, bottom),
        layout.offset_at(right, bottom),
    ];
    let first = corners.into_iter().min().unwrap_or_default();
    let last = corners.into_iter().max().unwrap_or_default();
    let start = if layout.starts(TextUnit::Line, first) {
        first
    } else {
        layout.previous(TextUnit::Line, first)
    };
    let mut end = layout.next(TextUnit::Line, last).max(start);
    // The far edge of a wrapped line is also where the next line starts, which may be out of
    // view.
    if last > start && layout.starts(TextUnit::Line, last) && layout.rects(last..end).is_empty() {
        end = last;
    }
    // A field scrolled out of view, or clipped away, shows none of its text.
    if start < end && layout.rects(start..end).is_empty() {
        return start..start;
    }
    start..end
}

/// The UTF-16 offset of a byte offset, a character's start if it is inside one.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only the macOS bridge counts in UTF-16 units and lines"
    )
)]
pub(crate) fn units(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at].encode_utf16().count()
}

/// The byte offset of a UTF-16 offset, the start of the character it is inside.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only the macOS bridge counts in UTF-16 units and lines"
    )
)]
pub(crate) fn byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (offset, c) in text.char_indices() {
        if seen + c.len_utf16() > units {
            return offset;
        }
        seen += c.len_utf16();
    }
    text.len()
}

/// The line, from 0, that a byte offset is on.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only the macOS bridge counts in UTF-16 units and lines"
    )
)]
pub(crate) fn line_of(layout: &dyn TextLayout, at: usize) -> usize {
    let (mut line, mut start) = (0, 0);
    loop {
        let next = layout.next(TextUnit::Line, start);
        let starts_there = next < at || (next == at && layout.starts(TextUnit::Line, at));
        if next <= start || !starts_there {
            return line;
        }
        line += 1;
        start = next;
    }
}

/// A line's bytes, with what ends it; none past the last.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only the macOS bridge counts in UTF-16 units and lines"
    )
)]
pub(crate) fn line_range(layout: &dyn TextLayout, line: usize) -> Option<Range<usize>> {
    let mut start = 0;
    for _ in 0..line {
        let next = layout.next(TextUnit::Line, start);
        if next <= start || !layout.starts(TextUnit::Line, next) {
            return None;
        }
        start = next;
    }
    Some(start..layout.next(TextUnit::Line, start).max(start))
}

/// The character a byte offset is in, as a range.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux")),
    allow(
        dead_code,
        reason = "only the macOS and AT-SPI bridges ask for the character at an offset"
    )
)]
pub(crate) fn character(layout: &dyn TextLayout, at: usize) -> Range<usize> {
    let start = if layout.starts(TextUnit::Character, at) {
        at
    } else {
        layout.previous(TextUnit::Character, at)
    };
    start..layout.next(TextUnit::Character, start).max(start)
}

/// The unit at the start of `range`: what a range becomes when asked to enclose one.
#[cfg_attr(
    not(any(windows, target_os = "linux")),
    allow(
        dead_code,
        reason = "only the UI Automation and AT-SPI bridges take text by unit"
    )
)]
pub(crate) fn enclosing(
    text: &dyn TextLayout,
    unit: TextUnit,
    range: Range<usize>,
) -> Range<usize> {
    let start = if text.starts(unit, range.start) {
        range.start
    } else {
        text.previous(unit, range.start)
    };
    start..text.next(unit, start).max(start)
}

/// Where `at` goes by `count` units, or backward when negative, and by how many it went.
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "only the UI Automation bridge moves text ranges by unit"
    )
)]
pub(crate) fn step(text: &dyn TextLayout, unit: TextUnit, at: usize, count: i32) -> (usize, i32) {
    let (mut at, mut moved) = (at, 0);
    while moved != count {
        let to = if count > 0 {
            text.next(unit, at)
        } else {
            text.previous(unit, at)
        };
        if to == at {
            break;
        }
        at = to;
        moved += count.signum();
    }
    (at, moved)
}

/// Moves a range by `count` units, and by how many it went. A caret stays one; anything else
/// becomes the unit it lands on. A range with nowhere to go, or asked to go nowhere, stays.
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "only the UI Automation bridge moves text ranges by unit"
    )
)]
pub(crate) fn step_range(
    text: &dyn TextLayout,
    unit: TextUnit,
    range: Range<usize>,
    count: i32,
) -> (Range<usize>, i32) {
    if count == 0 {
        return (range, 0);
    }
    if range.is_empty() {
        let (at, moved) = step(text, unit, range.start, count);
        return (at..at, moved);
    }
    let first = enclosing(text, unit, range.clone()).start;
    let (mut start, mut moved) = step(text, unit, first, count);
    // The end of the text starts no unit, unless an empty line is there.
    let blank = unit != TextUnit::Character && text.starts(unit, start);
    if moved > 0 && start == text.text().len() && !blank {
        start = text.previous(unit, start);
        moved -= 1;
    }
    if moved == 0 {
        // Nowhere to go: the range stays as it was.
        return (range, 0);
    }
    (enclosing(text, unit, start..start), moved)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Ten pixels a byte and twenty a line, which only line breaks end.
    #[derive(Debug)]
    pub(crate) struct Plain(pub(crate) &'static str);

    impl Plain {
        fn starts_of(&self, unit: TextUnit) -> Vec<usize> {
            let text = self.0;
            match unit {
                TextUnit::Character => text
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain([text.len()])
                    .collect(),
                TextUnit::Word => std::iter::once(0)
                    .chain(text.match_indices(' ').map(|(i, _)| i + 1))
                    .filter(|&i| i < text.len())
                    .collect(),
                TextUnit::Line | TextUnit::Paragraph => std::iter::once(0)
                    .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                    .collect(),
            }
        }
    }

    impl TextLayout for Plain {
        fn text(&self) -> &str {
            self.0
        }
        fn starts(&self, unit: TextUnit, at: usize) -> bool {
            self.starts_of(unit).contains(&at)
        }
        fn next(&self, unit: TextUnit, at: usize) -> usize {
            let starts = self.starts_of(unit);
            let next = starts.into_iter().find(|&start| start > at);
            next.unwrap_or(self.0.len())
        }
        fn previous(&self, unit: TextUnit, at: usize) -> usize {
            let starts = self.starts_of(unit);
            let previous = starts.into_iter().rev().find(|&start| start < at);
            previous.unwrap_or(0)
        }
        fn rects(&self, range: Range<usize>) -> Vec<Rect> {
            let mut rects = Vec::new();
            let mut start = 0;
            for (row, line) in self.0.split_inclusive('\n').enumerate() {
                let from = range.start.clamp(start, start + line.len());
                let to = range.end.clamp(start, start + line.len());
                if from < to {
                    rects.push(Rect {
                        x: (from - start) as i32 * 10,
                        y: row as i32 * 20,
                        width: (to - from) as u32 * 10,
                        height: 20,
                    });
                }
                start += line.len();
            }
            rects
        }
        fn offset_at(&self, x: i32, y: i32) -> usize {
            let row = y.max(0) as usize / 20;
            let mut start = 0;
            for (i, line) in self.0.split_inclusive('\n').enumerate() {
                if i == row {
                    let shown = line.strip_suffix('\n').unwrap_or(line).len();
                    return start + (x.max(0) as usize / 10).min(shown);
                }
                start += line.len();
            }
            self.0.len()
        }
    }

    /// Lines of three bytes, of which only the first is in view.
    #[derive(Debug)]
    struct Wrapped(&'static str);

    impl TextLayout for Wrapped {
        fn text(&self) -> &str {
            self.0
        }
        fn starts(&self, _: TextUnit, at: usize) -> bool {
            at.is_multiple_of(3) && at <= self.0.len()
        }
        fn next(&self, _: TextUnit, at: usize) -> usize {
            (at / 3 * 3 + 3).min(self.0.len())
        }
        fn previous(&self, _: TextUnit, at: usize) -> usize {
            at.saturating_sub(1) / 3 * 3
        }
        fn rects(&self, range: Range<usize>) -> Vec<Rect> {
            let shown = range.start.min(3)..range.end.min(3);
            let width = (shown.end - shown.start) as u32 * 10;
            (!shown.is_empty())
                .then(|| rect(shown.start as i32 * 10, 0, width, 20))
                .into_iter()
                .collect()
        }
        fn offset_at(&self, x: i32, y: i32) -> usize {
            let row = (y.max(0) / 20) as usize;
            (row * 3 + (x.max(0) / 10).min(3) as usize).min(self.0.len())
        }
    }

    #[test]
    fn carets_and_characters_under_points_by_default() {
        let plain = Plain("ab\nc");
        assert_eq!(plain.caret(0), Some(rect(0, 0, 1, 20)));
        assert_eq!(
            plain.caret(2),
            Some(rect(20, 0, 1, 20)),
            "before the line break"
        );
        assert_eq!(plain.caret(4), Some(rect(10, 20, 1, 20)), "at the end");
        assert_eq!(Plain("").caret(0), None);
        // The right half of a is a, not b.
        assert_eq!(plain.character_at(7, 5), Some(0..1));
        assert_eq!(plain.character_at(12, 5), Some(1..2));
        assert_eq!(plain.character_at(50, 5), None);
    }

    #[test]
    fn offsets_count_in_utf16_units_and_lines_from_zero() {
        let text = "a😀b\nüç";
        let found: Vec<usize> = [0, 1, 2, 5, 6, 11, 99].map(|at| units(text, at)).to_vec();
        assert_eq!(found, [0, 1, 1, 3, 4, 7, 7], "inside the emoji: its start");
        let found: Vec<usize> = [0, 1, 2, 3, 4, 99].map(|unit| byte(text, unit)).to_vec();
        assert_eq!(found, [0, 1, 1, 5, 6, 11], "inside the emoji: its start");
        let plain = Plain(text);
        let lines: Vec<usize> = [0, 6, 7, 11].map(|at| line_of(&plain, at)).to_vec();
        assert_eq!(lines, [0, 0, 1, 1], "a line break is on the line it ends");
        assert_eq!(line_range(&plain, 0), Some(0..7));
        assert_eq!(line_range(&plain, 1), Some(7..11));
        assert_eq!(line_range(&plain, 2), None);
        assert_eq!(character(&plain, 2), 1..5);
        assert_eq!(character(&plain, 11), 11..11);
        // An empty last line is a line of its own.
        let ended = Plain("ab\n");
        assert_eq!(line_of(&ended, 3), 1);
        assert_eq!(line_range(&ended, 1), Some(3..3));
        assert_eq!(line_range(&ended, 2), None);
    }

    #[test]
    fn the_visible_lines_end_where_the_view_does() {
        let plain = Plain("bir iki\nüç");
        assert_eq!(visible(&plain, rect(0, 0, 200, 20)), 0..8);
        assert_eq!(visible(&plain, rect(0, 0, 200, 40)), 0..12);
        assert_eq!(visible(&plain, rect(0, 20, 200, 20)), 8..12);
        // The right edge of the first line hits where the second starts, which is hidden.
        assert_eq!(visible(&Wrapped("abcdef"), rect(0, 0, 40, 20)), 0..3);
        // None of the second line is in view: nothing is.
        assert_eq!(visible(&Wrapped("abcdef"), rect(0, 20, 40, 20)), 3..3);
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn at(role: Role, bounds: Rect) -> Node {
        Node {
            bounds,
            ..Node::new(role)
        }
    }

    const LIST: NodeId = NodeId(1);
    const FIRST: NodeId = NodeId(2);
    const SECOND: NodeId = NodeId(3);
    const BUTTON: NodeId = NodeId(4);

    fn sample() -> Tree {
        let mut tree = Tree::new();
        let item = |y| at(Role::ListItem, rect(0, y, 100, 20));
        assert!(tree.push(NodeId::WINDOW, LIST, at(Role::List, rect(0, 0, 100, 40))));
        assert!(tree.push(LIST, FIRST, item(0)));
        assert!(tree.push(LIST, SECOND, item(20)));
        let button = at(Role::Button, rect(0, 50, 100, 20));
        assert!(tree.push(NodeId::WINDOW, BUTTON, button));
        tree
    }

    #[test]
    fn a_tree_knows_parents_children_and_siblings() {
        let mut tree = sample();
        assert_eq!(tree.children(NodeId::WINDOW), [LIST, BUTTON]);
        assert_eq!(tree.children(LIST), [FIRST, SECOND]);
        assert_eq!(tree.parent(SECOND), Some(LIST));
        assert_eq!(tree.parent(NodeId::WINDOW), None);
        assert_eq!(tree.sibling(FIRST, 1), Some(SECOND));
        assert_eq!(tree.sibling(SECOND, -1), Some(FIRST));
        assert_eq!(tree.sibling(FIRST, -1), None);
        assert_eq!(tree.sibling(SECOND, 1), None);
        assert_eq!(tree.sibling(NodeId::WINDOW, 1), None);
        // Neither a node twice nor one nowhere.
        assert!(!tree.push(BUTTON, FIRST, Node::new(Role::Text)));
        assert!(!tree.push(NodeId(99), NodeId(5), Node::new(Role::Text)));
        assert!(!tree.push(FIRST, NodeId::WINDOW, Node::new(Role::Text)));
        assert!(tree.get(NodeId(5)).is_none());
        tree.set_focus(Some(NodeId(99)));
        assert_eq!(tree.focus(), None);
    }

    #[test]
    fn a_point_hits_the_innermost_node_and_menus_first() {
        let mut tree = sample();
        assert_eq!(tree.hit(10, 25), SECOND);
        assert_eq!(tree.hit(10, 45), NodeId::WINDOW);
        assert_eq!(tree.hit(10, 50), BUTTON);
        assert_eq!(
            tree.hit(100, 25),
            NodeId::WINDOW,
            "the right edge is outside"
        );
        assert_eq!(tree.hit(-1, 25), NodeId::WINDOW);
        // A menu over the button, though it comes before it.
        let menu = Node {
            above: true,
            ..at(Role::List, rect(0, 40, 50, 40))
        };
        assert!(tree.push(FIRST, NodeId(6), menu));
        assert_eq!(tree.hit(10, 55), NodeId(6));
        assert_eq!(tree.hit(60, 55), BUTTON);
        if let Some(node) = tree.get_mut(SECOND) {
            node.offscreen = true;
        }
        assert_eq!(tree.hit(10, 25), LIST);
    }

    #[test]
    fn changes_come_with_what_is_there_first_and_focus_last() {
        let old = sample();
        assert_eq!(changes(&old, &old.clone()), []);
        let mut new = sample();
        new.push(LIST, NodeId(5), Node::new(Role::ListItem));
        new.set_focus(Some(NodeId(5)));
        let button = new.get_mut(BUTTON).expect("a button");
        button.name = "Send".into();
        button.disabled = true;
        let first = new.get_mut(FIRST).expect("an item");
        (first.selected, first.expanded) = (Some(true), Some(false));
        first.value = Some("x".into());
        first.checked = Some(true);
        assert_eq!(
            changes(&old, &new),
            [
                Change::Children(LIST),
                Change::Value(FIRST),
                Change::Expanded(FIRST),
                Change::Selected(FIRST),
                Change::Checked(FIRST),
                Change::Name(BUTTON),
                Change::Enabled(BUTTON),
                Change::Focus(NodeId(5)),
            ]
        );
        // Nothing is told of focus leaving the window, nor of an option no longer selected.
        let mut later = new.clone();
        later.set_focus(None);
        if let Some(first) = later.get_mut(FIRST) {
            first.selected = Some(false);
        }
        assert_eq!(changes(&new, &later), []);
        // But of one that was turned off.
        if let Some(first) = later.get_mut(FIRST) {
            first.checked = Some(false);
        }
        assert_eq!(changes(&new, &later), [Change::Checked(FIRST)]);
    }

    #[test]
    fn text_changes_are_told_from_caret_moves() {
        let with = |text: &'static str, anchor, focus| {
            let mut tree = sample();
            let node = tree.get_mut(BUTTON).expect("a node");
            node.text = Some(Text {
                layout: Arc::new(Plain(text)),
                anchor,
                focus,
                composing: false,
            });
            tree
        };
        let old = with("ab", 2, 2);
        assert_eq!(changes(&old, &with("ab", 2, 2)), []);
        assert_eq!(
            changes(&old, &with("ab", 2, 1)),
            [Change::Selection(BUTTON)]
        );
        assert_eq!(
            changes(&old, &with("abc", 3, 3)),
            [Change::Text(BUTTON), Change::Selection(BUTTON)]
        );
    }

    #[test]
    fn ranges_enclose_units() {
        let text = Plain("çok iyi\nson");
        let cases = [
            (TextUnit::Character, 0, 0..2),
            (TextUnit::Word, 6, 5..12),
            (TextUnit::Line, 6, 0..9),
            (TextUnit::Line, 12, 9..12),
            (TextUnit::Word, 12, 5..12),
            // The caret at the end of the text is at no character.
            (TextUnit::Character, 12, 12..12),
        ];
        for (unit, at, expected) in cases {
            assert_eq!(enclosing(&text, unit, at..at), expected, "{unit:?} {at}");
        }
        let blank = Plain("a\n");
        assert_eq!(enclosing(&blank, TextUnit::Line, 2..2), 2..2);
        assert_eq!(enclosing(&Plain(""), TextUnit::Word, 0..0), 0..0);
    }

    #[test]
    fn ranges_move_by_units_and_stop_at_the_ends() {
        let text = Plain("bir iki üç");
        let word = TextUnit::Word;
        assert_eq!(step(&text, word, 0, 2), (8, 2));
        assert_eq!(step(&text, word, 0, 9), (12, 3));
        assert_eq!(step(&text, word, 12, -1), (8, -1));
        assert_eq!(step(&text, word, 0, -1), (0, 0));
        // A caret stays a caret; a word becomes the next word, and the last stays.
        assert_eq!(step_range(&text, word, 1..1, 1), (4..4, 1));
        assert_eq!(step_range(&text, word, 0..4, 1), (4..8, 1));
        assert_eq!(step_range(&text, word, 0..4, 9), (8..12, 2));
        assert_eq!(step_range(&text, word, 8..12, 1), (8..12, 0));
        assert_eq!(step_range(&text, word, 8..12, -9), (0..4, -2));
        assert_eq!(
            step_range(&text, TextUnit::Character, 10..12, 1).1,
            0,
            "no character after the last"
        );
        // An empty last line is a line to move to.
        let blank = Plain("a\n");
        assert_eq!(step_range(&blank, TextUnit::Line, 0..2, 1), (2..2, 1));
    }

    #[test]
    fn only_the_list_of_a_combo_box_is_a_menu() {
        let mut tree = Tree::new();
        let add = |tree: &mut Tree, parent, id, role| {
            assert!(tree.push(parent, NodeId(id), Node::new(role)));
            NodeId(id)
        };
        let combo = add(&mut tree, NodeId::WINDOW, 1, Role::ComboBox);
        let menu = add(&mut tree, combo, 2, Role::List);
        let option = add(&mut tree, menu, 3, Role::ListItem);
        let part = add(&mut tree, option, 4, Role::Text);
        let list = add(&mut tree, NodeId::WINDOW, 5, Role::List);
        let item = add(&mut tree, list, 6, Role::ListItem);
        for (id, is_in) in [
            (combo, false),
            (menu, true),
            (option, true),
            (part, false),
            (list, false),
            (item, false),
        ] {
            assert_eq!(tree.in_menu(id), is_in, "{id:?}");
        }
    }
}
