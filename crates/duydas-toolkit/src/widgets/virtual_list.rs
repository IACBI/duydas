//! Long lists that lay out only the rows in view, such as a chat history.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use duydas_sys::access::{Action, Node as AccessNode, Role};

use crate::Element;
use crate::access::{AccessCx, label};
use crate::event::{Event, Key, PointerButton, Status};
use crate::fade::Fade;
use crate::geometry::{Padding, Rect, Size};
use crate::heights::Heights;
use crate::id::{Id, key_of};
use crate::layout::{Interest, Length, Limits, Node, RowKeys, Sizing};
use crate::widget::{DrawCx, EventCx, LayoutCx, OverlayCx, Widget};

use super::{draw_thumb, place_thumb};

/// The scrollbar's column, reserved only while the content overflows.
const GUTTER: f32 = 10.0;
const MIN_THUMB: f32 = 24.0;
/// How far the arrow keys scroll.
const KEY_STEP: f32 = 40.0;
/// Rows within this distance of the view are laid out too, so they are measured before they
/// come into view.
const OVERSCAN: f32 = 200.0;
/// How much of the view Page Up and Page Down, or a click beside the thumb, scroll.
const PAGE: f64 = 0.9;
/// How many views at once are scrolled exactly, for which the rows on the way are laid out.
/// Whoever goes further is not reading them.
const EXACT: f64 = 3.0;
/// Where the pinned row sits in the content coordinates (see [`VirtualList`]), and how far the
/// rows in view may move from it, either way, before the coordinates are pinned again.
const PIN: f32 = 65_536.0;

/// Where [`VirtualList::jump`] takes the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jump(Target);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Start,
    End,
    Row(u64),
}

impl Jump {
    /// To the first row.
    pub fn start() -> Self {
        Self(Target::Start)
    }

    /// To the last row, following the end from then on in a list that
    /// [follows its end](VirtualList::follow_end).
    pub fn end() -> Self {
        Self(Target::End)
    }

    /// To the row with this key, centred when it fits. A key no row has leaves the view alone. In a
    /// [browsable](VirtualList::browsable) list, the arrow keys and Tab go on from that row.
    pub fn to(key: &impl Hash) -> Self {
        Self(Target::Row(key_of(key)))
    }
}

/// A list of rows of any height, of which only those in view, and a little beyond, are built
/// and laid out: a history of ten thousand messages costs about what the screenful in view
/// costs.
///
/// - **Rows.** `row` builds an item's row when it comes near the view. Rows are measured as
///   they are laid out; a row not laid out yet counts as [`estimate`](Self::estimate) tall.
///   Each row is identified by `key`, so its state follows it as rows come and go above it.
///   Keys must be unique across the whole list.
/// - **What stays put.** The view keeps the row at its top where it is when rows are added or
///   removed elsewhere, when rows are measured, and when the width changes. If the view's top
///   cuts that row, what is there in the row stays, whether the row grows above it or below. A
///   list that [follows its end](Self::follow_end) stays at the end while it is there, as a chat
///   does when messages arrive.
/// - **Pixels.** The rows' content coordinates are pinned to one row, so adding rows before or
///   after the ones in view moves no pixel the renderer has: scrolling blits, and a page of
///   older history costs only its own rows.
/// - **Cost.** Each layout compares the items' keys with the last ones, which costs a hash a
///   row; a list whose app counts its changes skips that with [`revision`](Self::revision).
/// - **Limits.** Rows that leave the built range drop their state, focus and pointer capture,
///   and Tab reaches only built rows. In a [browsable](Self::browsable) list the focus goes to the
///   list then, as it does if the widget that has it goes away. Under an unbounded height the list is as tall as its
///   rows, and at most ten estimated rows.
pub struct VirtualList<'a, T, M> {
    items: &'a [T],
    key: Box<dyn Fn(&T) -> u64 + 'a>,
    row: Box<dyn Fn(&'a T) -> Element<'a, M> + 'a>,
    estimate: f32,
    spacing: f32,
    padding: Padding,
    width: Length,
    height: Length,
    follow_end: bool,
    focusable: bool,
    browsable: bool,
    catches_focus: bool,
    label: Cow<'a, str>,
    on_reach_start: Option<M>,
    on_reach_end: Option<M>,
    jump: Option<(u64, Jump)>,
    revision: Option<u64>,
    /// The rows and scroll metrics each layout of this view made, by the number the layout
    /// tagged its node with: a parent may keep any of them.
    batches: Batches<Batch<'a, M>>,
    layouts: Cell<usize>,
    /// The jump this view's first layout made, which its later layouts keep to.
    aimed: Cell<Option<Aim>>,
    /// The rows some layout of this view showed: a later layout leaving them out does not take
    /// their state, as the parent may keep the earlier layout.
    shown: RefCell<HashSet<Id>>,
}

/// One layout's rows, in order, and where it put the view.
struct Batch<'a, M> {
    rows: Vec<Element<'a, M>>,
    /// Which of the items each row shows.
    items: Vec<usize>,
    bar: Bar,
}

/// Where a layout put the view, for the scrollbar and as the start of a scroll: the offset from
/// the content's top, the content's height, the view's, and where the rows start.
#[derive(Debug, Clone, Copy, Default)]
struct Bar {
    offset: f64,
    content: f64,
    viewport: f64,
    top: f64,
}

/// Values set once each, by index, kept as long as the collection: eight slots, then eight
/// more as needed.
struct Batches<T> {
    slots: [OnceCell<T>; 8],
    more: OnceCell<Box<Batches<T>>>,
}

impl<T> Default for Batches<T> {
    fn default() -> Self {
        Self {
            slots: Default::default(),
            more: OnceCell::new(),
        }
    }
}

impl<T> Batches<T> {
    fn set(&self, i: usize, value: T) {
        match self.slots.get(i) {
            Some(slot) => {
                let _ = slot.set(value);
            }
            None => self
                .more
                .get_or_init(Box::default)
                .set(i - self.slots.len(), value),
        }
    }

    fn get(&self, i: usize) -> Option<&T> {
        match self.slots.get(i) {
            Some(slot) => slot.get(),
            None => self.more.get()?.get(i - self.slots.len()),
        }
    }
}

/// A virtual list of `items`, identified by `key`, each shown as the row `row` builds.
pub fn virtual_list<'a, T, K, M>(
    items: &'a [T],
    key: impl Fn(&T) -> K + 'a,
    row: impl Fn(&'a T) -> Element<'a, M> + 'a,
) -> VirtualList<'a, T, M>
where
    K: Hash,
{
    VirtualList {
        items,
        key: Box::new(move |item| key_of(&key(item))),
        row: Box::new(row),
        estimate: 48.0,
        spacing: 0.0,
        padding: Padding::all(0.0),
        width: Length::Fill,
        height: Length::Fill,
        follow_end: false,
        focusable: false,
        browsable: false,
        catches_focus: false,
        label: Cow::Borrowed(""),
        on_reach_start: None,
        on_reach_end: None,
        jump: None,
        revision: None,
        batches: Batches::default(),
        layouts: Cell::new(0),
        aimed: Cell::new(None),
        shown: RefCell::new(HashSet::new()),
    }
}

impl<T, M> fmt::Debug for VirtualList<'_, T, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VirtualList")
            .field("items", &self.items.len())
            .field("follow_end", &self.follow_end)
            .finish_non_exhaustive()
    }
}

impl<'a, T, M> VirtualList<'a, T, M> {
    /// How tall a row counts until it is laid out. The closer to the real average, the less the
    /// scrollbar moves as rows are measured.
    #[must_use]
    pub fn estimate(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.estimate = height;
        }
        self
    }

    /// Space between rows.
    #[must_use]
    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = if spacing.is_finite() {
            spacing.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Space around the rows, inside the scrolled content.
    #[must_use]
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    /// The width. A shrinking list is as wide as the widest row it laid out.
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// The height. A shrinking list is as tall as its rows, up to the room it gets.
    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// Starts at the end and stays there while the view is at the end, as a chat history does;
    /// rows that do not fill the view sit at its bottom.
    #[must_use]
    pub fn follow_end(mut self, follow: bool) -> Self {
        self.follow_end = follow;
        self
    }

    /// Lets Tab focus the list, so the arrow keys, Page Up and Down, Home and End scroll it.
    #[must_use]
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// Lets Tab focus the list, and the arrow keys, Page Up and Down, Home and End move from row
    /// to row in it, which is how a screen reader reads a history. The row they are on shows the
    /// focus ring, and Tab goes on to what is in it, also to
    /// [buttons that it goes past otherwise](super::Button::in_row).
    #[must_use]
    pub fn browsable(mut self, browsable: bool) -> Self {
        self.browsable = browsable;
        self
    }

    /// Takes the keyboard focus if a widget outside of the list has it and goes away, such as a button
    /// that adds more rows. If several widgets do that, the last one in the order of Tab gets it. A
    /// browsable list takes the focus of what is in it either way.
    #[must_use]
    pub fn catch_focus(mut self, catches: bool) -> Self {
        self.catches_focus = catches;
        self
    }

    /// What the list is of, which screen readers say.
    #[must_use]
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }

    /// Published when scrolling toward the start, the view comes within a screenful of it, or
    /// is there already: time to load older rows. Once until the view has been away again.
    #[must_use]
    pub fn on_reach_start(mut self, message: M) -> Self {
        self.on_reach_start = Some(message);
        self
    }

    /// Published when scrolling toward the end, the view comes within a screenful of it, or is
    /// there already.
    #[must_use]
    pub fn on_reach_end(mut self, message: M) -> Self {
        self.on_reach_end = Some(message);
        self
    }

    /// Takes the view to `jump` once for each new `revision`: the app counts its jumps, and the
    /// list makes each one when it first sees its number.
    #[must_use]
    pub fn jump(mut self, revision: u64, jump: Jump) -> Self {
        self.jump = Some((revision, jump));
        self
    }

    /// The items' revision, which the app changes whenever it changes the items: while it
    /// stays the same and the items are as many, the list does not compare their keys.
    #[must_use]
    pub fn revision(mut self, revision: u64) -> Self {
        self.revision = Some(revision);
        self
    }

    /// The batch a layout of this view tagged `node` with.
    fn batch(&self, node: &Node) -> Option<&Batch<'_, M>> {
        let i = usize::try_from(node.tag()).ok()?;
        self.batches.get(i)
    }

    /// Which of the batch's rows the keys are on, if it is in view.
    fn browsed(&self, state: &State, batch: &Batch<'_, M>) -> Option<usize> {
        let i = state.browsed(batch.bar).filter(|_| self.browsable)?;
        batch.items.iter().position(|&item| item == i)
    }
}

/// What the list keeps between views.
#[derive(Debug, Default)]
struct State {
    /// The items' keys in order, as last laid out, and the first row with each key.
    keys: Vec<u64>,
    index: HashMap<u64, usize>,
    revision: Option<u64>,
    /// Each row's height plus the spacing after it, measured or estimated, and which rows were
    /// measured.
    heights: Heights,
    measured: Vec<bool>,
    spacing: f32,
    estimate: f32,
    /// The scroll offset from the top of the content, in logical pixels.
    offset: f64,
    /// The row at the top of the view and how far its top is below the view's top.
    anchor: Option<(u64, f32)>,
    /// What is at the view's top in that row, and how far its top is below the row's.
    part: Part,
    /// The view is at the end and stays there.
    follow: bool,
    /// The list was laid out before.
    started: bool,
    /// The last jump made.
    jumped: Option<u64>,
    /// The row the keys are on, in a list the user browses.
    current: Option<u64>,
    /// The row the next layout is to bring into view.
    reveal: Option<Goal>,
    /// The row the content coordinates are pinned to (see `VirtualList`).
    pin: Option<u64>,
    /// As of the last layout: the view's height, the content's, and where the rows start (below
    /// the empty space of a short list that follows its end, and the padding).
    viewport: f64,
    content: f64,
    top: f64,
    /// The bar has its column, at this width.
    column: bool,
    /// Of the bar.
    hover: Fade,
    width: f32,
    /// The width at which the rows were found to overflow without the bar's column, and the
    /// content's and the view's heights then: until the content gets shorter or the view
    /// taller, the bar stays.
    checked: Option<(f32, f64, f64)>,
    /// Where on the thumb a drag grabbed it, and the pointer's height last seen.
    drag: Option<(f32, f32)>,
    /// A message for reaching the start or the end went out since the view was last away
    /// from it.
    asked_start: bool,
    asked_end: bool,
}

impl State {
    fn max_offset(&self) -> f64 {
        (self.content - self.viewport).max(0.0)
    }

    /// The top of row `i` from the content's top.
    fn row_top(&self, i: usize) -> f64 {
        self.top + self.heights.offset_of(i)
    }

    /// The row at `y` from the content's top.
    fn row_at(&self, y: f64) -> usize {
        self.heights.index_at(y - self.top)
    }

    /// The row at `y`, or the first of the rows of no height just before it, which would
    /// never be laid out again otherwise.
    fn first_at(&self, y: f64) -> usize {
        let mut i = self.row_at(y);
        while i > 0 && self.is_flat(i - 1) {
            i -= 1;
        }
        i
    }

    /// Whether the row has no height.
    fn is_flat(&self, i: usize) -> bool {
        self.heights.height(i) == Some(0.0)
    }

    /// How tall row `i` is, without the spacing after it.
    fn row_height(&self, i: usize) -> f64 {
        f64::from(self.heights.height(i).unwrap_or(0.0) - self.spacing)
    }

    /// The row the keys are on, if a view there shows any of it.
    fn browsed(&self, view: Bar) -> Option<usize> {
        let i = self.position(self.current?)?;
        let top = self.row_top(i);
        let shows = top < view.offset + view.viewport && top + self.row_height(i) > view.offset;
        shows.then_some(i)
    }

    fn position(&self, key: u64) -> Option<usize> {
        self.index.get(&key).copied()
    }

    /// The row that `goal` is. The view moves by a page at most to show it, so nothing is passed
    /// unseen, unless it is the next row and needs more.
    fn row_of(&self, goal: Goal) -> Option<usize> {
        let (from, below, toward) = match goal {
            Goal::Row(key) => return self.position(key),
            Goal::Page {
                from,
                below,
                toward,
            } => (self.position(from)?, f64::from(below), toward),
        };
        let page = PAGE * self.viewport;
        let (top, height) = (self.row_top(from), self.row_height(from));
        let (start, end) = (top - below, top - below + self.viewport);
        let from_start = top.max(start);
        // Less than half a pixel is not seen.
        Some(match toward {
            Toward::Start => {
                let to = self.row_at(from_start - page);
                let is_too_far = self.row_top(to) < start - page;
                let is_cut = top < start - 0.5;
                let next = if is_cut { from } else { from.saturating_sub(1) };
                next.min(if is_too_far { to + 1 } else { to })
            }
            Toward::End => {
                let to = self.row_at(from_start + page);
                let is_too_far = self.row_top(to) + self.row_height(to) > end + page;
                let is_cut = top + height > end + 0.5 && height <= self.viewport;
                let next = if is_cut { from } else { from + 1 };
                let to = if is_too_far { to.saturating_sub(1) } else { to };
                next.max(to).min(self.keys.len() - 1)
            }
        })
    }

    /// Whether the view goes to the beginning of `row`, which `goal` is. On a page back, the end of
    /// one that is taller than the view is seen first.
    fn is_shown(&self, goal: Goal, row: usize) -> bool {
        let is_back = matches!(goal, Goal::Page { toward, .. } if toward == Toward::Start);
        !is_back || self.row_height(row) <= self.viewport
    }

    /// How far the view of `bar` has to be scrolled to show row `i`.
    fn offset_to_show(&self, i: usize, bar: Bar) -> f64 {
        let (top, bottom) = (self.row_top(i), self.row_top(i) + self.row_height(i));
        if top < bar.offset {
            top
        } else if bottom > bar.offset + bar.viewport {
            (bottom - bar.viewport).min(top)
        } else {
            bar.offset
        }
    }

    /// Scrolls to `offset` and keeps the row now at the view's top there; whether the view
    /// moved. `part` is as for [`settle`](Self::settle).
    fn scroll_to(
        &mut self,
        offset: f64,
        follow_end: bool,
        part: impl Fn(usize, f32) -> Option<Part>,
    ) -> bool {
        if !offset.is_finite() {
            return false;
        }
        let offset = offset.clamp(0.0, self.max_offset());
        let moved = offset != self.offset;
        self.offset = offset;
        self.settle(follow_end, part);
        moved
    }

    /// Records what keeps the view where it is: the first row in view, by its top, and whether
    /// the view is at the end. If the view's top cuts the row this far below the row's own, `part`
    /// tells what is there in it, if it was laid out.
    fn settle(&mut self, follow_end: bool, part: impl Fn(usize, f32) -> Option<Part>) {
        self.follow = follow_end && self.offset >= self.max_offset();
        self.part = None;
        self.anchor = (!self.keys.is_empty()).then(|| {
            let mut i = self.row_at(self.offset);
            let cut = self.offset - self.row_top(i);
            let is_last = i + 1 == self.keys.len();
            // The view's top in the space after a row: the next row is the first in view.
            if !is_last && cut >= self.row_height(i) {
                i += 1;
            } else if cut > 0.0
                && let Some(part) = part(i, cut as f32)
            {
                self.part = part;
                // Only space is left of the row. What it gets now, it gets above the view.
                if !is_last && self.part.is_none() {
                    i += 1;
                }
            }
            (self.keys[i], (self.row_top(i) - self.offset) as f32)
        });
    }
}

/// What is at the view's top in a row, and how far its top is below the row's, or `None` if nothing
/// of the row is seen there.
type Part = Option<(Id, f32)>;

/// The first part of a row without parts of its own that is seen below `y`, and its top. Both are
/// from the top of `node`, or from where all bounds are from if the row `is_placed` in the window.
fn part_at(node: &Node, y: f32, is_placed: bool) -> Part {
    node.children().iter().find_map(|child| {
        let bounds = child.bounds();
        if !child.children().is_empty() && child.clip.is_none() {
            let from = if is_placed { 0.0 } else { bounds.y };
            let (id, top) = part_at(child, y - from, is_placed)?;
            return Some((id, top + from));
        }
        // Less than half a pixel is none.
        (bounds.bottom() > y + 0.5).then_some((child.id?, bounds.y))
    })
}

/// The track and thumb, when the content overflows.
fn bar(node: &Node, metrics: Bar) -> Option<(Rect, Rect)> {
    let bounds = node.bounds();
    let viewport = node.clip?;
    let max = (metrics.content - metrics.viewport).max(0.0);
    if viewport.width >= bounds.width || max <= 0.0 {
        return None;
    }
    let track = Rect::new(bounds.right() - GUTTER, bounds.y, GUTTER, bounds.height);
    let Bar {
        viewport,
        content,
        offset,
        ..
    } = metrics;
    let (top, length) = place_thumb(track.height, MIN_THUMB, viewport, content, offset);
    let thumb = Rect::new(track.x, track.y + top, GUTTER, length);
    Some((track, thumb))
}

/// Whether content this tall overflows a view this tall: by more than a thousandth of a pixel,
/// which rounding alone can add.
fn overflows(content: f64, viewport: f64) -> bool {
    content > viewport + 1e-3
}

/// Where a layout is to put the view, kept through its passes as rows are measured.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Aim {
    /// This far from the content's top.
    Offset(f64),
    /// With row `.0`'s top this far below the view's top.
    Anchor(usize, f32),
    /// With the row centred, or its top at the view's top when it does not fit.
    Center(usize),
    End,
}

/// Where the keys go.
#[derive(Debug, Clone, Copy)]
enum Goal {
    /// To the row with this key.
    Row(u64),
    /// A page on from the row `from`, whose top was this far below the view's. Which row that is
    /// shows once those between are laid out.
    Page {
        from: u64,
        below: f32,
        toward: Toward,
    },
}

/// Which end a scroll goes toward, for the messages about reaching one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Toward {
    Start,
    End,
}

/// One layout's rows, laid out by index.
type Laid<'a, M> = BTreeMap<usize, (Element<'a, M>, Node)>;

/// The states each laid-out row's subtree visited, by row.
type Visits = HashMap<usize, Vec<Id>>;

impl<'a, T, M: Clone> VirtualList<'a, T, M> {
    /// Brings the state's keys and heights up to date with the items: heights go with their
    /// keys, and rows never measured take the estimate.
    fn reconcile(&self, state: &mut State) {
        let slot = self.estimate + self.spacing;
        if state.spacing != self.spacing {
            let (old, new) = (state.spacing, self.spacing);
            let heights = (0..state.heights.len())
                .map(|i| state.heights.height(i).unwrap_or(0.0) - old + new)
                .collect();
            state.heights = Heights::new(heights);
            state.spacing = new;
        }
        if state.estimate != self.estimate {
            for i in 0..state.heights.len() {
                if !state.measured[i] {
                    state.heights.set(i, slot);
                }
            }
            state.estimate = self.estimate;
        }
        if self.revision.is_some()
            && self.revision == state.revision
            && state.keys.len() == self.items.len()
        {
            return;
        }
        state.revision = self.revision;
        let keys: Vec<u64> = self.items.iter().map(|item| (self.key)(item)).collect();
        if keys == state.keys {
            return;
        }
        // Most often rows only came at the end, and looking each up takes the longest by far.
        let pairs = keys.iter().zip(&state.keys);
        let same = pairs.take_while(|(new, old)| new == old).count();
        let mut heights = Vec::with_capacity(keys.len());
        heights.extend((0..same).map(|i| state.heights.height(i).unwrap_or(slot)));
        let mut measured = Vec::with_capacity(keys.len());
        measured.extend_from_slice(&state.measured[..same]);
        for key in &keys[same..] {
            let old = state.position(*key);
            heights.push(old.and_then(|i| state.heights.height(i)).unwrap_or(slot));
            measured.push(old.is_some_and(|i| state.measured[i]));
        }
        state.heights = Heights::new(heights);
        state.measured = measured;
        // Taking them out one by one takes longer than beginning again, unless they are few.
        let kept = if 2 * same < state.keys.len() { 0 } else { same };
        if kept == 0 {
            state.index.clear();
        }
        for key in &state.keys[kept..] {
            if state.index.get(key).is_some_and(|&i| i >= kept) {
                state.index.remove(key);
            }
        }
        for (i, &key) in keys.iter().enumerate().skip(kept) {
            state.index.entry(key).or_insert(i);
        }
        // Whoever was at a row that is gone is at the next one, or else at the one before it.
        if let Some(current) = state.current
            && state.position(current).is_none()
            && let Some(i) = state.keys.iter().position(|&key| key == current)
        {
            let is_here = |key: &&u64| state.index.contains_key(key);
            let next = state.keys[i..].iter().find(is_here);
            let near = next.or_else(|| state.keys[..i].iter().rfind(is_here));
            state.current = near.copied();
        }
        state.keys = keys;
        // Other rows: whether the bar is needed may have changed.
        state.checked = None;
    }

    /// Places the view for the heights as they are: the content's geometry, the offset `aim`
    /// gives.
    fn place(&self, state: &mut State, aim: Aim, viewport: f64) -> f64 {
        let n = state.keys.len();
        let spacing = f64::from(self.spacing);
        let rows = if n == 0 {
            0.0
        } else {
            (state.heights.total() - spacing).max(0.0)
        };
        let filled = f64::from(self.padding.vertical()) + rows;
        let lead = if self.follow_end {
            (viewport - filled).max(0.0)
        } else {
            0.0
        };
        state.top = lead + f64::from(self.padding.top);
        state.content = lead + filled;
        state.viewport = viewport;
        let height = |i: usize| f64::from(state.heights.height(i).unwrap_or(0.0)) - spacing;
        let offset = match aim {
            Aim::Offset(o) => o,
            Aim::Anchor(i, below) => state.row_top(i) - f64::from(below),
            Aim::Center(i) if height(i) < viewport => {
                state.row_top(i) - (viewport - height(i)) / 2.0
            }
            Aim::Center(i) => state.row_top(i),
            Aim::End => state.max_offset(),
        };
        if offset.is_finite() {
            offset.clamp(0.0, state.max_offset())
        } else {
            0.0
        }
    }

    /// Lays out row `i`, measuring it.
    fn measure(
        &self,
        cx: &mut LayoutCx<'_>,
        laid: &mut Laid<'a, M>,
        visits: &mut Visits,
        i: usize,
        width: f32,
    ) {
        let state = cx.state::<State>();
        let key = state.keys[i];
        // A repeated key gets its position: ids must not collide.
        let id = if state.position(key) == Some(i) {
            cx.id().keyed(key)
        } else {
            cx.id().child(i)
        };
        let element = (self.row)(&self.items[i]);
        let limits = Limits::new(Size::ZERO, Size::new(width, f32::INFINITY));
        cx.store.record();
        let node = cx.layout_child(id, &element, &limits);
        visits
            .entry(i)
            .or_default()
            .extend(cx.store.take_recorded());
        let state = cx.state::<State>();
        state.heights.set(i, node.size().height + self.spacing);
        state.measured[i] = true;
        laid.insert(i, (element, node));
    }

    /// Lays out the rows in and near the view, and gives the view's place on their heights. One at a
    /// time, from the row that the view is aimed at: each can turn out so tall that those after it are
    /// out of reach.
    fn cover(
        &self,
        cx: &mut LayoutCx<'_>,
        laid: &mut Laid<'a, M>,
        visits: &mut Visits,
        aim: Aim,
        viewport: f64,
        width: f32,
    ) -> (f64, (usize, usize)) {
        let state = cx.state::<State>();
        let offset = self.place(state, aim, viewport);
        if state.keys.is_empty() {
            return (offset, (0, 0));
        }
        let overscan = f64::from(OVERSCAN);
        let last = state.row_at(offset + viewport + overscan);
        let from = match aim {
            Aim::Anchor(i, _) | Aim::Center(i) => i,
            Aim::Offset(_) => state.row_at(offset),
            Aim::End => last,
        };
        // All rows between these two are laid out. The first one can be out of view, and then those
        // on the way there are as well.
        let (mut first, mut end) = (from, from);
        loop {
            while laid.contains_key(&end) {
                end += 1;
            }
            while first > 0 && laid.contains_key(&(first - 1)) {
                first -= 1;
            }
            let state = cx.state::<State>();
            let offset = self.place(state, aim, viewport);
            let last = state.row_at(offset + viewport + overscan);
            let top = offset - overscan;
            let next = if end <= last {
                end
            } else if first > state.row_at(top) || (first > 0 && state.is_flat(first - 1)) {
                first - 1
            } else {
                return (offset, (state.first_at(top), last + 1));
            };
            self.measure(cx, laid, visits, next, width);
        }
    }

    /// Where the view goes when no jump says otherwise: the end while following it, else the
    /// row that was at its top.
    fn resting_aim(state: &State) -> Aim {
        if state.follow {
            return Aim::End;
        }
        state
            .anchor
            .and_then(|(key, below)| state.position(key).map(|i| Aim::Anchor(i, below)))
            .unwrap_or(Aim::Offset(state.offset))
    }
}

impl<'a, T, M: Clone> Widget<M> for VirtualList<'a, T, M> {
    fn sizing(&self) -> Sizing {
        Sizing {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        let limits = limits.width(self.width).height(self.height);
        let max = limits.max();
        let padding = self.padding;
        let follow_end = self.follow_end;
        let state = cx.state::<State>();
        self.reconcile(state);
        // Under an unbounded height there is no view to fill: ten estimated rows at most.
        let cap = if max.height.is_finite() {
            max.height
        } else {
            10.0 * (self.estimate + self.spacing) + padding.vertical()
        };
        let mut size = limits.resolve(self.width, self.height, Size::new(max.width, cap));
        let mut viewport = f64::from(size.height);
        let room = size.width >= 2.0 * GUTTER;
        // The bar's column, by last layout's guess.
        let mut gutter = if room && state.column && state.width == size.width {
            GUTTER
        } else {
            0.0
        };
        state.width = size.width;
        if !state.started {
            state.started = true;
            state.follow = follow_end;
        }
        if !follow_end {
            state.follow = false;
        }
        let mut has_jumped = false;
        let aim = match self.aimed.get() {
            Some(aim) => aim,
            None => match self.jump {
                Some((revision, Jump(target))) if state.jumped != Some(revision) => {
                    state.jumped = Some(revision);
                    has_jumped = true;
                    let aim = match target {
                        Target::Start => {
                            state.follow = false;
                            Aim::Offset(0.0)
                        }
                        Target::End => {
                            state.follow = follow_end;
                            Aim::End
                        }
                        Target::Row(key) => match state.position(key) {
                            Some(i) => {
                                state.follow = false;
                                // The keys go on from there.
                                state.current = self.browsable.then_some(key);
                                Aim::Center(i)
                            }
                            None => {
                                has_jumped = false;
                                Self::resting_aim(state)
                            }
                        },
                    };
                    // A parent laying the list out again in this pass sees the same jump.
                    self.aimed.set(Some(aim));
                    aim
                }
                _ => Self::resting_aim(state),
            },
        };
        cx.has_jumped |= has_jumped;
        // Rows a rounding error taller than the list do not overflow it (see `overflows`).
        let rows_height = |state: &State| {
            let rows = f64::from(padding.vertical())
                + (state.heights.total() - f64::from(self.spacing)).max(0.0);
            rows as f32
        };
        let mut laid: Laid<'a, M> = BTreeMap::new();
        let mut visits = Visits::new();
        let mut discarded = Vec::new();
        let mut tried_without = false;
        let placed = loop {
            let width = (size.width - gutter - padding.horizontal()).max(0.0);
            let mut placed = self.cover(cx, &mut laid, &mut visits, aim, viewport, width);
            // A list that shrinks, or has unbounded room, is as tall as its rows, now that they
            // are measured.
            let height = limits
                .resolve(
                    self.width,
                    self.height,
                    Size::new(max.width, rows_height(cx.state::<State>()).min(cap)),
                )
                .height;
            if height != size.height {
                size.height = height;
                viewport = f64::from(height);
                placed = self.cover(cx, &mut laid, &mut visits, aim, viewport, width);
            }
            let state = cx.state::<State>();
            let content = state.content;
            let want = if room && overflows(content, viewport) {
                GUTTER
            } else {
                0.0
            };
            // The bar's column follows the content, judged on measured rows. Narrower text is
            // taller, so a short list, or one laid out whole, that overflows with the bar may
            // fit without it. That is tried once, until the content gets shorter or the view
            // taller. A narrower picture is less tall, so one that fits with the bar may
            // overflow without it. Then the column stays, although there is no bar in it.
            if gutter == 0.0 && want == GUTTER {
                tried_without = true;
            }
            let known = state.checked.is_some_and(|(width, height, view)| {
                width == size.width && content >= height && viewport <= view
            });
            let may_fit = content <= 2.0 * viewport || laid.len() == state.keys.len();
            let next = if gutter == 0.0 && want == GUTTER {
                Some(GUTTER)
            } else if gutter == GUTTER && !tried_without && !known && may_fit {
                tried_without = true;
                Some(0.0)
            } else {
                None
            };
            match next {
                Some(next) => {
                    gutter = next;
                    laid.clear();
                    // What that attempt laid out stays only if the next lays it out again.
                    discarded.extend(visits.drain().flat_map(|(_, ids)| ids));
                }
                None => {
                    if gutter == GUTTER && tried_without {
                        state.checked = Some((size.width, content, viewport));
                    }
                    break placed;
                }
            }
        };
        let width = (size.width - gutter - padding.horizontal()).max(0.0);
        let (mut offset, mut window) = placed;
        // What was at the view's top stays there if the row changed above it.
        if let Aim::Anchor(i, below) = aim
            && let Some((part, top)) = cx.state::<State>().part
            && let Some((_, row)) = laid.get(&i)
            && let Some(now) = row.find(part)
            // Where rows are placed far down, positions in them are not exact.
            && (now.y - top).abs() > 0.05
        {
            let aim = Aim::Anchor(i, below - (now.y - top));
            // If the parent lays the list out again, the part is there already.
            if self.aimed.get().is_some() {
                self.aimed.set(Some(aim));
            }
            (offset, window) = self.cover(cx, &mut laid, &mut visits, aim, viewport, width);
        }
        // Keyboard focus moved into a built row: bring it into view, with a physical pixel to
        // spare on each side where it fits, so it shows whole as drawn. Without room for the
        // spare, its top goes to the view's top, which is the same pixel however it rounds.
        let mut revealed = false;
        let scale = cx.scale();
        let ring = cx.room_for_ring();
        let mut found = cx.reveal().and_then(|target| {
            laid.iter()
                .find_map(|(&i, (_, node))| node.find(target).map(|rect| (i, rect)))
        });
        // Or the keys moved to a row, which may be anywhere in the list.
        let state = cx.state::<State>();
        let row = state.reveal.take().and_then(|goal| {
            let row = state.row_of(goal)?;
            state.current = Some(state.keys[row]);
            state.is_shown(goal, row).then_some(row)
        });
        if let (None, Some(i)) = (found, row) {
            if !laid.contains_key(&i) {
                revealed = true;
                let aim = Aim::Anchor(i, 0.0);
                (offset, window) = self.cover(cx, &mut laid, &mut visits, aim, viewport, width);
            }
            found = laid
                .get(&i)
                .map(|(_, node)| (i, Rect::from_size(node.size())));
        }
        if let Some((i, rect)) = found {
            let state = cx.state::<State>();
            let height = f64::from(rect.height);
            let fits = |spare: &f32| rect.height + 2.0 * spare <= size.height;
            let spares = [1.0 / scale + ring, 1.0 / scale];
            let spare = spares.into_iter().find(fits).unwrap_or(0.0);
            let top = state.row_top(i) + f64::from(rect.y);
            let above = top - f64::from(spare) < offset;
            let below = top + height + f64::from(spare) > offset + viewport;
            let aim = if spare == 0.0 {
                // However the view rounds, the row's top on the view's top shows its first
                // pixel row there.
                ((top - offset).abs() > 1e-9).then_some(Aim::Anchor(i, -rect.y))
            } else if above {
                Some(Aim::Anchor(i, spare - rect.y))
            } else if below {
                Some(Aim::Anchor(i, size.height - rect.y - rect.height - spare))
            } else {
                None
            };
            if let Some(aim) = aim {
                revealed = true;
                (offset, window) = self.cover(cx, &mut laid, &mut visits, aim, viewport, width);
            }
        }
        let focused = cx.focused();
        let state = cx.state::<State>();
        state.offset = offset;
        state.column = gutter == GUTTER;
        state.settle(follow_end, |i, cut| {
            laid.get(&i).map(|(_, row)| part_at(row, cut, false))
        });
        if aim == Aim::End && !revealed {
            // Asked for the end: it holds even if the last measurements moved it.
            state.follow = follow_end;
        }
        // Away from an end, the next approach to it tells the app again, even when the view got
        // away by rows added there rather than by scrolling.
        if state.offset >= state.viewport {
            state.asked_start = false;
        }
        if state.max_offset() - state.offset >= state.viewport {
            state.asked_end = false;
        }
        // Pin the content coordinates to a row near the view, and keep them while the rows in
        // view stay within reach of it. Positions are taken as distances from the pinned row,
        // which stay exact however long the list is.
        let (first, end) = window;
        let n = state.keys.len();
        // Content that fits needs no pin: it does not scroll, and its rows start at the view's
        // top, where nothing large can round them away.
        let fits = !overflows(state.content, viewport);
        let pin = state
            .pin
            .filter(|_| !fits)
            .and_then(|key| state.position(key))
            .filter(|&pin| {
                let top = PIN + state.heights.between(pin, first) as f32;
                let view = PIN + (offset - state.row_top(pin)) as f32;
                (0.0..=2.0 * PIN).contains(&top) && view >= 0.0
            })
            .or_else(|| (end > first && !fits).then_some(first));
        state.pin = pin.map(|pin| state.keys[pin]);
        let at = |i: usize| match pin {
            Some(pin) => PIN + state.heights.between(pin, i) as f32,
            None => state.row_top(i) as f32,
        };
        let from_pin = |y: f64| match pin {
            Some(pin) => PIN + (y - state.row_top(pin)) as f32,
            None => y as f32,
        };
        let mut rows = Vec::with_capacity(end.saturating_sub(first));
        let mut items = Vec::with_capacity(end.saturating_sub(first));
        let mut nodes: Vec<Node> = Vec::with_capacity(end.saturating_sub(first));
        let mut now_shown = HashSet::new();
        let mut dropped = Vec::new();
        let mut widest = 0.0_f32;
        for (i, (element, mut node)) in laid {
            let ids = visits.remove(&i).unwrap_or_default();
            if i < first || i >= end {
                dropped.extend(ids);
                continue;
            }
            now_shown.extend(ids);
            widest = widest.max(node.size().width);
            node.move_to(padding.left, at(i));
            rows.push(element);
            items.push(i);
            nodes.push(node);
        }
        for ids in visits.into_values() {
            dropped.extend(ids);
        }
        dropped.extend(discarded);
        // Rows laid out on the way but left out keep no state, as if never laid out. So do
        // rows an earlier layout of this view showed and this one does not: the parent keeps
        // the last layout it makes.
        let mut shown = self.shown.borrow_mut();
        dropped.extend(shown.difference(&now_shown).copied());
        dropped.retain(|id| !now_shown.contains(id));
        *shown = now_shown;
        drop(shown);
        // The end of the content in the same coordinates. With the last row laid out, it is
        // that row's own edge and the padding after it, which the node's scrolling takes from
        // the row as it is drawn, so the row ends on the view's last pixel.
        let last_shown = (end == n && n > 0).then(|| nodes.last()).flatten();
        let (extent, content_end) = if !fits {
            match last_shown {
                Some(last) => (None, last.bounds().bottom() + padding.bottom),
                None => {
                    let end = at(n) - self.spacing + padding.bottom;
                    (Some(end), end)
                }
            }
        } else {
            let end = from_pin(viewport);
            (Some(end), end)
        };
        let scroll = if offset >= state.max_offset() && !fits {
            content_end - size.height
        } else {
            from_pin(offset)
        };
        let metrics = Bar {
            offset,
            content: state.content,
            viewport,
            top: state.top,
        };
        // Whoever is at something in a row is at the row, however they got there.
        if self.browsable
            && let Some(focused) = focused
            && let Some(row) = nodes.iter().position(|row| row.find(focused).is_some())
        {
            state.current = state.keys.get(items[row]).copied();
        }
        let browsed = state.browsed(metrics).filter(|_| self.browsable);
        if let Some(row) = browsed.and_then(|browsed| items.iter().position(|&i| i == browsed)) {
            let is_inside = focused.is_some_and(|focused| nodes[row].find(focused).is_some());
            nodes[row].be_current_row(if is_inside {
                RowKeys::Inside
            } else if focused == Some(cx.id()) {
                RowKeys::OnList
            } else {
                RowKeys::Away
            });
        }
        cx.store.unvisit(&dropped);
        // A shrinking list is as wide as its widest row.
        let content_width = widest + padding.horizontal() + gutter;
        size.width = limits
            .resolve(
                self.width,
                self.height,
                Size::new(content_width, size.height),
            )
            .width;
        let layout = self.layouts.get();
        self.layouts.set(layout + 1);
        let batch = Batch {
            rows,
            items,
            bar: metrics,
        };
        self.batches.set(layout, batch);
        let clip = Rect::new(0.0, 0.0, (size.width - gutter).max(0.0), size.height);
        let node = Node::with_children(size, nodes)
            .clip(clip)
            .scroll(scroll)
            .tagged(layout as u64)
            .interest(Interest {
                hover: gutter > 0.0,
                hover_beside: true,
                focusable: self.focusable || self.browsable,
                inherits_focus: self.browsable,
                catches_focus: self.catches_focus,
                ..Interest::default()
            });
        match extent {
            Some(extent) => node.extent(extent),
            None => Node {
                trailing: padding.bottom,
                ..node
            },
        }
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let viewport = node.clip.unwrap_or(node.bounds());
        let Some(batch) = self.batch(node) else {
            return;
        };
        let browsed = cx
            .state::<State>(node)
            .filter(|_| cx.shows_focus(node))
            .and_then(|state| self.browsed(state, batch));
        cx.with_scroll_layer(node, viewport, |cx| {
            for (row, child) in batch.rows.iter().zip(node.children()) {
                cx.draw_child(row, child);
            }
            if let Some(i) = browsed {
                let focus = cx.theme().focus;
                cx.stroke(node.children()[i].bounds(), 0.0, 2.0, focus);
            }
        });
        if let Some((_, thumb)) = bar(node, batch.bar) {
            let store = cx.store;
            let hover = store.get::<State>(node.id()).map(|state| &state.hover);
            draw_thumb(cx, node, thumb, hover);
        }
        if cx.shows_focus(node) && browsed.is_none() {
            let focus = cx.theme().focus;
            cx.stroke(viewport, 0.0, 2.0, focus);
        }
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        let viewport = node.clip.unwrap_or(node.bounds());
        let Some(batch) = self.batch(node) else {
            return Status::Ignored;
        };
        let rows = batch.rows.as_slice();
        let base = batch.bar;
        let takes_wheel = matches!(event, Event::Wheel { .. }) && cx.takes_wheel(node);
        // Focus on the item around a row; focus on the row's own widget, a button say, goes to it.
        if let Event::Access(Action::Focus) = event
            && self.browsable
            && let Some(i) = node.children().iter().position(|row| cx.is_around(row))
        {
            let state = cx.state::<State>(node);
            let key = state.keys.get(batch.items[i]).copied();
            (state.current, state.reveal) = (key, key.map(Goal::Row));
            cx.focus(node);
            return Status::Captured;
        }
        if cx.target.is_some() && !cx.is_target(node) {
            return cx.forward_scrolled(rows, node, event, viewport);
        }
        if cx.is_target(node) {
            return self.targeted(cx, node, event, base);
        }
        if let Event::PointerPressed {
            button: PointerButton::Left,
            ..
        } = event
            && let Some((track, thumb)) = bar(node, base)
            && cx.hit_rect(track)
        {
            let Some(pointer) = cx.pointer() else {
                return Status::Ignored;
            };
            if cx.hit_rect(Rect::new(track.x, thumb.y, track.width, thumb.height)) {
                cx.state::<State>(node).drag = Some((pointer.y - thumb.y, pointer.y));
                cx.capture(node);
            } else {
                let page = PAGE * base.viewport;
                if pointer.y < thumb.y {
                    self.scroll_by(cx, node, base, -page, Toward::Start);
                } else {
                    self.scroll_by(cx, node, base, page, Toward::End);
                }
            }
            return Status::Captured;
        }
        if cx.hit_rect(viewport)
            && cx
                .forward_scrolled(rows, node, event, viewport)
                .is_captured()
        {
            return Status::Captured;
        }
        if takes_wheel {
            let (_, dy) = cx.wheel();
            // Positive notches scroll toward the start: the offset shrinks.
            if dy != 0.0 {
                let toward = if dy > 0.0 { Toward::Start } else { Toward::End };
                let by = self.scroll_by(cx, node, base, -f64::from(dy), toward);
                cx.consume_wheel(0.0, -by as f32);
            }
            if cx.wheel() == (0.0, 0.0) {
                return Status::Captured;
            }
        }
        Status::Ignored
    }

    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(&self.batch(node)?.rows, node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let Some(batch) = self.batch(node) else {
            return;
        };
        let browsed = cx
            .state::<State>(node)
            .filter(|_| cx.is_focused(node))
            .and_then(|state| self.browsed(state, batch));
        let count = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        let list = AccessNode::new(Role::List).name(&*self.label);
        cx.add_with(node, list, |cx| {
            cx.inside(node, |cx| {
                for (i, (row, child)) in batch.rows.iter().zip(node.children()).enumerate() {
                    let place = u32::try_from(batch.items[i]).unwrap_or(u32::MAX);
                    let item = AccessNode {
                        focusable: self.browsable,
                        position: Some((place.saturating_add(1), count)),
                        ..AccessNode::new(Role::ListItem).name(label(child))
                    };
                    // Around the row, which may be a button or a field of its own.
                    cx.add_around(child, item, |cx| {
                        cx.naming(|cx| row.widget().access(cx, child));
                    });
                    if browsed == Some(i) {
                        cx.set_focus_around(child);
                    }
                }
            });
        });
    }
}

impl<T, M: Clone> VirtualList<'_, T, M> {
    /// Scrolls to `offset`, and tells the app if that is near the end it goes toward.
    fn scroll(
        &self,
        cx: &mut EventCx<'_, M>,
        node: &Node,
        base: Bar,
        offset: f64,
        toward: Option<Toward>,
    ) {
        self.go(cx, node, base, offset);
        let offset = cx.state::<State>(node).offset;
        self.tell(cx, node, offset, toward);
    }

    /// Scrolls by this much (see [`go_by`](Self::go_by)), and tells the app as
    /// [`scroll`](Self::scroll) does.
    fn scroll_by(
        &self,
        cx: &mut EventCx<'_, M>,
        node: &Node,
        base: Bar,
        by: f64,
        toward: Toward,
    ) -> f64 {
        let moved = self.go_by(cx, node, base, by, toward);
        self.tell(cx, node, base.offset + moved, Some(toward));
        moved
    }

    /// Takes the view from where the layout of `node` put it (`base`) to `offset`, keeping the
    /// row then at the view's top there through the next layout's measurements.
    fn go(&self, cx: &mut EventCx<'_, M>, node: &Node, base: Bar, offset: f64) {
        // The row may change before the next layout.
        let part = |i, cut| {
            let at = self.batch(node)?.items.iter().position(|&item| item == i)?;
            let row = node.children().get(at)?;
            let from = row.bounds().y;
            Some(part_at(row, from + cut, true).map(|(id, top)| (id, top - from)))
        };
        let state = cx.state::<State>(node);
        (state.offset, state.content, state.viewport, state.top) =
            (base.offset, base.content, base.viewport, base.top);
        if state.scroll_to(offset, self.follow_end, part) {
            cx.request_redraw();
        }
    }

    /// Takes the view this much further, and tells how much of it there seems to be. What was not
    /// laid out yet can be taller than it is thought to be, so the view goes that far from a row
    /// that was, or it would pass rows that nobody has seen.
    fn go_by(
        &self,
        cx: &mut EventCx<'_, M>,
        node: &Node,
        base: Bar,
        by: f64,
        toward: Toward,
    ) -> f64 {
        let target = base.offset + by;
        self.go(cx, node, base, target);
        let laid = self.batch(node).map_or(&[][..], |batch| &batch.items);
        let state = cx.state::<State>(node);
        let moved = state.offset - base.offset;
        let (Some(&first), Some(&last)) = (laid.first(), laid.last()) else {
            return moved;
        };
        let sees_end = match toward {
            Toward::Start => first == 0,
            Toward::End => last + 1 == state.keys.len(),
        };
        if sees_end || by.abs() > EXACT * base.viewport {
            return moved;
        }
        // Where the end is, the next layout finds out.
        state.follow = false;
        let at = state.row_at(target);
        let near = at.clamp(first, last);
        if near != at || state.offset != target {
            state.part = None;
            state.anchor = Some((state.keys[near], (state.row_top(near) - target) as f32));
            cx.request_redraw();
        }
        moved
    }

    /// Tells the app when the view goes toward an end and is near it at `offset`, even where it
    /// cannot move any further.
    fn tell(&self, cx: &mut EventCx<'_, M>, node: &Node, offset: f64, toward: Option<Toward>) {
        let state = cx.state::<State>(node);
        let near_start = offset < state.viewport;
        let near_end = state.max_offset() - offset < state.viewport;
        if !near_start {
            state.asked_start = false;
        }
        if !near_end {
            state.asked_end = false;
        }
        let start = match &self.on_reach_start {
            Some(message) if toward == Some(Toward::Start) && near_start && !state.asked_start => {
                state.asked_start = true;
                Some(message.clone())
            }
            _ => None,
        };
        let end = match &self.on_reach_end {
            Some(message) if toward == Some(Toward::End) && near_end && !state.asked_end => {
                state.asked_end = true;
                Some(message.clone())
            }
            _ => None,
        };
        for message in [start, end].into_iter().flatten() {
            cx.publish(message);
        }
    }

    /// Moves from row to row. False when the key has the list scroll instead: it does not move
    /// between rows, or the row it is on is taller than the view and has more to show.
    fn browse(&self, cx: &mut EventCx<'_, M>, node: &Node, key: Key, base: Bar) -> bool {
        let state = cx.state::<State>(node);
        let Some(last) = state.keys.len().checked_sub(1) else {
            return false;
        };
        let (start, end) = (base.offset, base.offset + base.viewport);
        let mut current = state.browsed(base);
        // A page from no row in view begins at the first one or the last one. If that is taller
        // than the view, it is read from where the view is.
        let edge = match key {
            Key::PageUp => Some(state.row_at(end)),
            Key::PageDown => Some(state.row_at(start)),
            _ => None,
        };
        if let (None, Some(i)) = (current, edge)
            && state.row_height(i) > base.viewport
        {
            current = Some(i);
            state.current = Some(state.keys[i]);
        }
        let tall = current.is_some_and(|i| state.row_height(i) > base.viewport);
        let more_above = tall && current.is_some_and(|i| state.row_top(i) < start);
        let more_below =
            tall && current.is_some_and(|i| state.row_top(i) + state.row_height(i) > end);
        if let (Key::PageUp | Key::PageDown, Some(i)) = (key, current) {
            let (top, bottom) = (state.row_top(i), state.row_top(i) + state.row_height(i));
            let page = PAGE * base.viewport;
            let toward = if key == Key::PageUp {
                Toward::Start
            } else {
                Toward::End
            };
            // The rest of a row that is taller than the view comes before any other row.
            let (by, goal) = match toward {
                Toward::Start if tall && top < start - 0.5 => ((top - start).max(-page), None),
                Toward::End if tall && bottom > end + 0.5 => ((bottom - end).min(page), None),
                // There is no row to go to, and this one is not to begin again.
                Toward::End if tall && i == last => return false,
                _ => {
                    let goal = Goal::Page {
                        from: state.keys[i],
                        below: (top - start) as f32,
                        toward,
                    };
                    let by = match toward {
                        Toward::Start => (top.max(start) - page - start).min(0.0),
                        Toward::End => (top.max(start) + page - end).max(0.0),
                    };
                    (by, Some(goal))
                }
            };
            state.reveal = goal;
            let moved = self.go_by(cx, node, base, by, toward);
            let view = Bar {
                offset: base.offset + moved,
                ..base
            };
            // Which row it is shows at the next layout. The app hears by the one that it seems to
            // be.
            let state = cx.state::<State>(node);
            let row = goal.and_then(|goal| Some((goal, state.row_of(goal)?)));
            let row = row.filter(|&(goal, row)| state.is_shown(goal, row));
            let offset = row.map_or(view.offset, |(_, row)| state.offset_to_show(row, view));
            self.tell(cx, node, offset, Some(toward));
            // Also after a click into the list: from now on they have to see where they are.
            cx.focus(node);
            return true;
        }
        let (to, toward) = match (key, current) {
            (Key::ArrowUp, _) if more_above => return false,
            (Key::ArrowDown, _) if more_below => return false,
            // There is no row to go to, and this one is not to begin again.
            (Key::ArrowDown, Some(i)) if tall && i == last => return false,
            (Key::Home, _) => (0, Toward::Start),
            (Key::End, _) => (last, Toward::End),
            // From no row in view: the last one up, the first one down.
            (Key::ArrowUp | Key::PageUp, None) => (state.row_at(end), Toward::Start),
            (Key::ArrowDown | Key::PageDown, None) => (state.row_at(start), Toward::End),
            (Key::ArrowUp, Some(i)) => (i.saturating_sub(1), Toward::Start),
            (Key::ArrowDown, Some(i)) => (i + 1, Toward::End),
            _ => return false,
        };
        let to = to.min(last);
        let key = state.keys[to];
        (state.current, state.reveal) = (Some(key), Some(Goal::Row(key)));
        // Where the view goes to show the row, from which the app hears of reaching an end, as
        // when scrolling there. The next layout puts the row exactly in view.
        let offset = state.offset_to_show(to, base);
        self.scroll(cx, node, base, offset, Some(toward));
        cx.focus(node);
        true
    }

    /// Events for the list itself: its thumb drag while captured and its keys while focused.
    fn targeted(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event, base: Bar) -> Status {
        match event {
            Event::PointerMoved { .. } => {
                let pointer = cx.pointer();
                let state = cx.state::<State>(node);
                if let (Some((grab, last)), Some(pointer), Some((track, thumb))) =
                    (state.drag, pointer, bar(node, base))
                {
                    // A move across the thumb, at the same height, drags nothing.
                    state.drag = Some((grab, pointer.y));
                    let travel = track.height - thumb.height;
                    if travel > 0.0 && pointer.y != last {
                        let along = f64::from((pointer.y - grab - track.y) / travel);
                        let max = (base.content - base.viewport).max(0.0);
                        let target = along * max;
                        // A drag that does not move the thumb goes toward neither end.
                        let toward = match target.partial_cmp(&base.offset) {
                            Some(std::cmp::Ordering::Less) => Some(Toward::Start),
                            Some(std::cmp::Ordering::Greater) => Some(Toward::End),
                            _ => None,
                        };
                        self.scroll(cx, node, base, target, toward);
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
            Event::Key(key)
                if key.pressed && self.browsable && self.browse(cx, node, key.key, base) =>
            {
                Status::Captured
            }
            Event::Key(key) if key.pressed => {
                let page = PAGE * base.viewport;
                let max = (base.content - base.viewport).max(0.0);
                match key.key {
                    Key::ArrowUp => {
                        self.scroll_by(cx, node, base, -f64::from(KEY_STEP), Toward::Start);
                    }
                    Key::ArrowDown => {
                        self.scroll_by(cx, node, base, f64::from(KEY_STEP), Toward::End);
                    }
                    Key::PageUp => {
                        self.scroll_by(cx, node, base, -page, Toward::Start);
                    }
                    Key::PageDown => {
                        self.scroll_by(cx, node, base, page, Toward::End);
                    }
                    Key::Home => self.scroll(cx, node, base, 0.0, Some(Toward::Start)),
                    Key::End => self.scroll(cx, node, base, max, Some(Toward::End)),
                    _ => return Status::Ignored,
                }
                if self.browsable {
                    // As when it goes to another row: this one is taller than the view.
                    cx.focus(node);
                }
                Status::Captured
            }
            _ => Status::Ignored,
        }
    }
}

impl<'a, T, M: Clone + 'a> From<VirtualList<'a, T, M>> for Element<'a, M>
where
    T: 'a,
{
    fn from(list: VirtualList<'a, T, M>) -> Self {
        Element::new(list)
    }
}
