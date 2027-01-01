//! The widget trait, elements and the contexts widgets lay out, draw and handle events in.

use std::fmt;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_render::{Color, IRect, Radii, Scene, ScrollLayer};

use crate::access::AccessCx;
use crate::drawing::Sketch;
use crate::event::{Event, Status};
use crate::geometry::{Point, Rect, snap, snap_rect, to_render};
use crate::id::{Id, key_of};
use crate::layout::{Limits, Node, RowKeys, Sizing};
use crate::store::Store;
use crate::text::{Paragraph, TextStyle, TextSystem};
use crate::theme::Theme;

/// The longest gap between the clicks of a double click (Windows' default).
pub(crate) const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// How far apart, in logical pixels, the clicks of a double click may be.
pub(crate) const DOUBLE_CLICK_SLOP: f32 = 4.0;

/// A piece of the interface: something that lays out, draws and handles events.
///
/// Widgets are built by [`App::view`](crate::App::view) and dropped after each pass, so they
/// may borrow from the app. Whatever must last longer (a scroll offset, a drag) lives in state
/// the contexts give out by widget id.
pub trait Widget<M> {
    /// The lengths the widget prefers, for its parent's layout.
    fn sizing(&self) -> Sizing {
        Sizing::default()
    }

    /// Lays the widget out within `limits`, its children's bounds relative to its own.
    ///
    /// A parent may lay a child out more than once in a pass, to try another width say, and
    /// then keeps the last layout: a widget may keep what that layout found, such as a scroll
    /// offset, as its state.
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node;

    /// Draws the widget; `node` is what [`layout`](Self::layout) returned, made absolute.
    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node);

    /// Handles an event; containers pass it on with [`EventCx::forward`].
    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        let _ = (cx, node, event);
        Status::Ignored
    }

    /// The pop-up the widget opened with [`EventCx::open_popup`]: what to show above everything
    /// else, next to the widget, while it stays open. The toolkit asks only the widget that
    /// opened it ([`OverlayCx::is_target`]); containers pass the request on with
    /// [`OverlayCx::forward`]. `None` closes the pop-up.
    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        let _ = (cx, node);
        None
    }

    /// Describes the widget to assistive technology with [`AccessCx::add`]; containers pass on
    /// to their children with [`AccessCx::forward`]. What no widget describes, a screen reader
    /// does not find.
    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        let _ = (cx, node);
    }
}

/// Finds the widget whose pop-up is open, for [`Widget::overlay`].
#[derive(Debug, Clone, Copy)]
pub struct OverlayCx<'a> {
    /// The preorder index of the widget that opened the pop-up.
    pub(crate) target: u32,
    pub(crate) store: &'a Store,
}

impl OverlayCx<'_> {
    /// The widget's state, if it has one of this type.
    pub fn state<S: 'static>(&self, node: &Node) -> Option<&S> {
        self.store.get(node.id())
    }

    /// Whether the node is the widget that opened the pop-up.
    pub fn is_target(&self, node: &Node) -> bool {
        node.order.start == self.target
    }

    /// Asks the child that holds the widget that opened the pop-up.
    pub fn forward<'b, M>(
        &self,
        children: &'b [Element<'_, M>],
        nodes: &[Node],
    ) -> Option<Element<'b, M>> {
        let (child, node) = children
            .iter()
            .zip(nodes)
            .find(|(_, node)| node.holds(self.target))?;
        child.widget.overlay(self, node)
    }
}

/// A boxed widget, with the key that identifies it among its siblings.
pub struct Element<'a, M> {
    widget: Box<dyn Widget<M> + 'a>,
    key: Option<u64>,
    /// The widget's type, which tells a widget from another in the same slot.
    kind: &'static str,
}

impl<'a, M> Element<'a, M> {
    /// Boxes a widget.
    pub fn new(widget: impl Widget<M> + 'a) -> Self {
        Self {
            kind: std::any::type_name_of_val(&widget),
            widget: Box::new(widget),
            key: None,
        }
    }

    /// Identifies the element among its siblings by `key` instead of by position, so it keeps
    /// its state, focus and scroll position when siblings before it come and go. Keys must be
    /// unique among siblings; a repeated key falls back to the position. Keys are compared by
    /// their 64-bit hash, so two keys whose hashes collide count as repeated.
    #[must_use]
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(key_of(&key));
        self
    }

    /// The widget.
    pub fn widget(&self) -> &(dyn Widget<M> + 'a) {
        &*self.widget
    }
}

impl<M> fmt::Debug for Element<'_, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Element")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// A click that pressed a button.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clicked {
    at: Instant,
    /// In physical pixels of the window.
    pointer: (i32, i32),
    button: Option<Id>,
}

/// What the toolkit knows about the pointer and the keyboard between passes.
#[derive(Debug, Default)]
pub(crate) struct Interaction {
    /// The topmost widget under the pointer that cares about hover.
    pub(crate) hovered: Option<Id>,
    /// The innermost one under the pointer that cares about it being anywhere inside.
    pub(crate) hovered_within: Option<Id>,
    /// The widget with keyboard focus.
    pub(crate) focused: Option<Id>,
    /// Whether focus came from the keyboard, so a focus ring should show.
    pub(crate) focus_visible: bool,
    /// The keyboard was used to go somewhere since the pointer last moved.
    pub(crate) are_keys_last: bool,
    /// The widget that captured the pointer.
    pub(crate) capture: Option<Id>,
    /// The widget composing with the input method; none once it left the view.
    pub(crate) ime_owner: Option<Id>,
    /// A composition is under way, from its start to its end.
    pub(crate) composing: bool,
    /// Whether the window has keyboard focus.
    pub(crate) window_focused: bool,
    pub(crate) motion_welcome: bool,
    /// The app lets things move too.
    pub(crate) app_moves: bool,
    /// The frames that something asks for are drawn when they are due.
    pub(crate) is_smooth: bool,
    /// The modifier keys held, as of the last key event.
    pub(crate) modifiers: crate::event::Modifiers,
    /// Whose conventions the keys of text editors follow.
    pub(crate) keymap: crate::Keymap,
    /// The widget whose pop-up is open, and its type: a widget of another type in its slot
    /// does not inherit it.
    pub(crate) popup: Option<(Id, &'static str)>,
    /// The action from assistive technology being handled is for the node around its target
    /// widget, not the widget itself (see `AccessCx::add_around`).
    pub(crate) around: bool,
    /// The last click on a button, to know the second one of a double click.
    pub(crate) clicked: Option<Clicked>,
    /// The press that is being handled does not count, so the focus stays where it was.
    pub(crate) is_press_refused: bool,
}

impl Interaction {
    pub(crate) fn may_move(&self) -> bool {
        self.window_focused && self.motion_welcome && self.app_moves
    }
}

/// How far the ring reaches around what has the focus.
const RING: f32 = 4.0;

/// Lays widgets out.
#[derive(Debug)]
pub struct LayoutCx<'a> {
    pub(crate) id: Id,
    /// The type of the widget laying out.
    pub(crate) kind: &'static str,
    pub(crate) store: &'a mut Store,
    pub(crate) text: &'a mut TextSystem,
    pub(crate) scale: f32,
    pub(crate) reveal: Option<Id>,
    pub(crate) is_focus_by_key: bool,
    pub(crate) focused: Option<Id>,
    /// The window's size or scale changed since the last layout.
    pub(crate) resizing: bool,
    /// A widget settled for a cheaper layout during a resize and wants another pass once it
    /// ends. Only ever set while resizing, so it cannot keep frames coming.
    pub(crate) relayout: bool,
    /// The widget that asked for keyboard focus.
    pub(crate) focus: Option<Id>,
    /// The last one of [`request_focus_once`](Self::request_focus_once).
    pub(crate) focus_taken: &'a mut Option<(Id, u64)>,
    /// A list went to another place because it was asked to.
    pub(crate) has_jumped: bool,
    /// The widgets that asked to hear of it once this layout is drawn.
    pub(crate) tells: &'a mut Vec<Id>,
}

impl LayoutCx<'_> {
    /// Gives this widget keyboard focus after the layout, if it takes it.
    pub fn request_focus(&mut self) {
        self.focus = Some(self.id);
    }

    /// The same, but not if this widget was the last to ask, with this `revision`. A widget in a
    /// list forgets that it did once it is scrolled out of view, and would take focus from where
    /// the user has gone since.
    pub(crate) fn request_focus_once(&mut self, revision: u64) {
        let taken = Some((self.id, revision));
        if *self.focus_taken != taken {
            *self.focus_taken = taken;
            self.request_focus();
        }
    }

    /// Sends this widget one [`Event::Drawn`](crate::Event::Drawn) after the frame, if it is in it.
    /// What only the layout finds out can go to the app then. A parent may lay a widget out more than
    /// once, so what counts is in the node that comes with the event.
    pub fn tell_when_drawn(&mut self) {
        if !self.tells.contains(&self.id) {
            self.tells.push(self.id);
        }
    }

    /// The id of the widget laying out.
    pub fn id(&self) -> Id {
        self.id
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The state of the widget laying out, kept while the widget stays in the view.
    pub fn state<S: Default + 'static>(&mut self) -> &mut S {
        self.store.visit(self.id, self.kind)
    }

    /// `text` shaped and laid out at this scale, with lines broken at `width` physical pixels
    /// (none: only at line breaks). Cached, so asking again is cheap.
    pub fn paragraph(
        &mut self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
    ) -> Arc<Paragraph> {
        self.text.paragraph(text, style, self.scale, width)
    }

    /// [`paragraph`](Self::paragraph) for a secret. It leaves the cache as soon as a layout does not
    /// ask for it any more.
    pub(crate) fn secret_paragraph(
        &mut self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
    ) -> Arc<Paragraph> {
        self.text.secret_paragraph(text, style, self.scale, width)
    }

    /// The widget keyboard focus just moved to, which a scrollable around it should bring into
    /// view.
    pub fn reveal(&self) -> Option<Id> {
        self.reveal
    }

    /// How much room what is brought into view needs on each side for the ring around it. None after a
    /// press: what was pressed is to move as little as it can, or the pointer is not on it any more.
    pub(crate) fn room_for_ring(&self) -> f32 {
        if self.is_focus_by_key { RING } else { 0.0 }
    }

    /// The widget with the keyboard focus.
    pub(crate) fn focused(&self) -> Option<Id> {
        self.focused
    }

    /// The ids of these children: by key where they have one, else by position. A key repeated
    /// among the children falls back to the position.
    pub fn child_ids<M>(&self, children: &[Element<'_, M>]) -> Vec<Id> {
        let mut ids: Vec<Id> = Vec::with_capacity(children.len());
        let mut seen = std::collections::HashSet::with_capacity(children.len());
        for (index, child) in children.iter().enumerate() {
            let id = match child.key {
                Some(key) if seen.insert(key) => self.id.keyed(key),
                _ => self.id.child(index),
            };
            ids.push(id);
        }
        ids
    }

    /// The id of an only child.
    pub fn child_id<M>(&self, child: &Element<'_, M>) -> Id {
        child
            .key
            .map_or_else(|| self.id.child(0), |key| self.id.keyed(key))
    }

    /// Lays out a child under `id` (from [`child_ids`](Self::child_ids)).
    pub fn layout_child<M>(&mut self, id: Id, child: &Element<'_, M>, limits: &Limits) -> Node {
        let parent = std::mem::replace(&mut self.id, id);
        let parent_kind = std::mem::replace(&mut self.kind, child.kind);
        self.store.touch(id, child.kind);
        let mut node = child.widget.layout(self, limits);
        self.id = parent;
        self.kind = parent_kind;
        node.id = Some(id);
        node.kind = child.kind;
        node
    }
}

/// Draws widgets into the scene.
///
/// Geometry is in logical pixels; the context snaps every edge to physical pixels from the same
/// origin, so shared edges stay shared and lines stay sharp at any scale.
#[derive(Debug)]
pub struct DrawCx<'a> {
    pub(crate) scene: &'a mut Scene,
    pub(crate) text: &'a mut TextSystem,
    pub(crate) store: &'a Store,
    pub(crate) theme: &'a Theme,
    pub(crate) interaction: &'a Interaction,
    pub(crate) scale: f32,
    /// The top of the innermost scroll layer's viewport, in unscrolled physical pixels:
    /// subtracted from everything drawn inside it (the renderer's content coordinates).
    pub(crate) origin: i32,
    /// Physical pixels the enclosing scroll layers moved their content up by.
    pub(crate) translate: i32,
    /// What the enclosing clips and viewports leave visible, in physical window pixels.
    pub(crate) clip: IRect,
    pub(crate) background: Color,
    pub(crate) text_color: Color,
    /// Quiet buttons are seen before anyone turns to them.
    pub(crate) sees_quiet: bool,
    /// Where the input method's caret is, in physical window pixels, as the widget taking its
    /// text drew it.
    pub(crate) ime_area: Option<duydas_sys::window::Rect>,
    /// What the widget that the user is at says of itself, and where that is in the window, in
    /// physical pixels.
    pub(crate) tip: Option<(IRect, String, bool)>,
    pub(crate) now: Instant,
    /// The pointer in physical window pixels.
    pub(crate) pointer: Option<(i32, i32)>,
    /// When the next frame is wanted.
    pub(crate) next_frame: Option<Instant>,
}

impl DrawCx<'_> {
    /// The theme.
    pub fn theme(&self) -> &Theme {
        self.theme
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The color text takes unless it says otherwise.
    pub fn text_color(&self) -> Color {
        self.text_color
    }

    /// The opaque color behind what is being drawn.
    pub fn background(&self) -> Color {
        self.background
    }

    /// The rectangle in the scene's current coordinates.
    pub fn snap(&self, rect: Rect) -> IRect {
        snap_rect(rect, self.scale).translate(0, -self.origin)
    }

    /// Fills a rectangle.
    pub fn fill(&mut self, rect: Rect, color: Color) {
        let r = to_render(self.snap(rect));
        self.scene.fill(r, color);
    }

    /// Fills a rectangle with rounded corners (`radius` in logical pixels).
    pub fn fill_rounded(&mut self, rect: Rect, radius: f32, color: Color) {
        let r = to_render(self.snap(rect));
        self.scene
            .fill_rounded(r, Radii::all(radius * self.scale), color);
    }

    /// Strokes the inside edge of a rounded rectangle, `width` logical pixels wide (at least one
    /// physical pixel).
    pub fn stroke(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        let r = to_render(self.snap(rect));
        let width = (width * self.scale).round().max(1.0);
        self.scene
            .stroke_rounded(r, Radii::all(radius * self.scale), width, color);
    }

    /// Draws a paragraph with its top-left corner at `position`. Rows snap to whole pixels;
    /// columns keep their subpixel position.
    pub fn paragraph(&mut self, paragraph: &Paragraph, position: Point, color: Color) {
        let x = position.x * self.scale;
        let y = snap(position.y, self.scale) - self.origin;
        self.text.draw(self.scene, paragraph, x, y, color);
    }

    /// Whether the widget is the topmost one under the pointer that cares about hover.
    pub fn is_hovered(&self, node: &Node) -> bool {
        self.interaction.hovered == node.id
    }

    /// Whether the pointer is in the widget, or the keyboard has got to the row of a list that it is.
    pub(crate) fn is_attended(&self, node: &Node) -> bool {
        let interaction = self.interaction;
        let has_keys = match node.interest.row_keys {
            RowKeys::Away => false,
            // A click into the list goes to no row.
            RowKeys::OnList => interaction.focus_visible,
            // Enter would press it, whoever gave it the keys.
            RowKeys::Inside => true,
        };
        (has_keys && interaction.window_focused)
            || (node.id.is_some() && interaction.hovered_within == node.id)
    }

    /// Runs `f` with [quiet buttons](crate::widgets::ButtonStyle::Quiet) seen or not.
    pub(crate) fn with_quiet(&mut self, is_seen: bool, f: impl FnOnce(&mut Self)) {
        let saved = std::mem::replace(&mut self.sees_quiet, is_seen);
        f(self);
        self.sees_quiet = saved;
    }

    /// Whether the widget holds the pointer captured.
    pub fn is_captured(&self, node: &Node) -> bool {
        self.interaction.capture == node.id
    }

    /// Whether the widget has keyboard focus.
    pub fn is_focused(&self, node: &Node) -> bool {
        self.interaction.focused == node.id
    }

    /// Whether the widget's pop-up is open.
    pub fn is_popup_open(&self, node: &Node) -> bool {
        is_popup_of(self.interaction, node)
    }

    /// Whether the window has keyboard focus: a caret shows only then.
    pub fn is_window_focused(&self) -> bool {
        self.interaction.window_focused
    }

    /// Whether input-method text goes to the widget: it owns the composition under way, or, when
    /// none is, it has focus.
    pub fn takes_ime(&self, node: &Node) -> bool {
        let interaction = self.interaction;
        if interaction.composing {
            interaction.ime_owner == node.id
        } else {
            interaction.focused == node.id
        }
    }

    /// Draws a shape that is another one in each frame into a square, `units` wide and high for `draw`.
    pub fn sketch(
        &mut self,
        bounds: Rect,
        units: f32,
        color: Color,
        draw: impl FnOnce(&mut Sketch<'_>),
    ) {
        let area = self.snap(bounds);
        let side = (bounds.width * self.scale).round() as u32;
        if let Some(mask) = self.text.drawings.sketch(side, units, draw) {
            self.scene
                .draw_mask(&std::sync::Arc::new(mask), area.x0, area.y0, color);
        }
    }

    /// Draws something once that is to be shown in more than one place or frame, on a square of `side`
    /// logical pixels.
    pub fn make_stamp(&mut self, side: f32, draw: impl FnOnce(&mut Sketch<'_>)) -> Stamp {
        let pixels = (side * self.scale).round() as u32;
        let mask = self.text.drawings.sketch(pixels, side, draw);
        Stamp(mask.map(std::sync::Arc::new))
    }

    /// Shows a stamp with its top left corner here.
    pub fn stamp(&mut self, stamp: &Stamp, corner: Point, color: Color) {
        if let Some(mask) = &stamp.0 {
            let at = self.snap(Rect::new(corner.x, corner.y, 0.0, 0.0));
            self.scene.draw_mask(mask, at.x0, at.y0, color);
        }
    }

    /// The pointer in the coordinates of what is being drawn (scrolled content included), in logical
    /// pixels, if it is in the part of it that is seen. A move alone is no reason for a frame.
    pub fn pointer(&self) -> Option<Point> {
        let (x, y) = self.pointer?;
        let is_in = x >= self.clip.x0 && x < self.clip.x1 && y >= self.clip.y0 && y < self.clip.y1;
        let y = i64::from(y) + i64::from(self.translate);
        is_in.then(|| Point::new(x as f32 / self.scale, y as f32 / self.scale))
    }

    /// The part of the content being drawn that is in view, in logical pixels.
    pub fn view(&self) -> Rect {
        let clip = self.clip.translate(0, self.translate);
        let [x, y, right, bottom] =
            [clip.x0, clip.y0, clip.x1, clip.y1].map(|it| it as f32 / self.scale);
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Where the widget with keyboard focus is, if it is this one or in it.
    pub fn focused_in(&self, node: &Node) -> Option<Rect> {
        node.find_absolute(self.interaction.focused?)
    }

    /// The time of this frame.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Whether something may move by itself: only while the user is at the window, has not asked the
    /// system or the app for less motion, and does not live on a battery.
    pub fn may_move(&self) -> bool {
        self.interaction.may_move()
    }

    /// Whether a color may change over several frames.
    pub(crate) fn may_fade(&self) -> bool {
        self.interaction.is_smooth && self.may_move()
    }

    /// Whether any of a widget can be seen: a viewport may have scrolled it away. Then what moves in it
    /// needs no frames, and it is drawn when it comes back.
    pub fn is_in_view(&self, node: &Node) -> bool {
        let bounds = snap_rect(node.bounds(), self.scale).translate(0, -self.translate);
        !bounds.intersect(&self.clip).is_empty()
    }

    /// Asks for another frame after this time, for something that moves. Another may ask for an earlier
    /// one, and a frame comes at any event too, so what moves goes by [`now`](Self::now).
    pub fn draw_again_in(&mut self, wait: Duration) {
        // One that is too far away for the clock never comes.
        let Some(at) = self.now.checked_add(wait) else {
            return;
        };
        self.next_frame = Some(self.next_frame.map_or(at, |it| it.min(at)));
    }

    /// Says over everything else what `rect` is about, if any of it is in view. There is one tip at a
    /// time: where the pointer is or where the keyboard is, whichever was used last.
    pub(crate) fn show_tip(&mut self, rect: Rect, says: &str, is_hovered: bool, below: bool) {
        let of = snap_rect(rect, self.scale).translate(0, -self.translate);
        let of = of.intersect(&self.clip);
        let is_first = is_hovered != self.interaction.are_keys_last;
        if !of.is_empty() && (is_first || self.tip.is_none()) {
            self.tip = Some((of, says.to_owned(), below));
        }
    }

    /// Tells the input method where the caret is, a rectangle in the content's coordinates, so
    /// its candidate window opens beside it instead of over it. For the widget that
    /// [takes its text](Self::takes_ime).
    pub fn set_ime_area(&mut self, rect: Rect) {
        let r = snap_rect(rect, self.scale).translate(0, -self.translate);
        self.ime_area = Some(duydas_sys::window::Rect {
            x: r.x0,
            y: r.y0,
            width: r.width(),
            height: r.height(),
        });
    }

    /// Whether the widget has keyboard focus that the keyboard gave it, so it should show a
    /// focus ring (pointer users get none, as with CSS :focus-visible).
    pub fn shows_focus(&self, node: &Node) -> bool {
        self.is_focused(node) && self.interaction.focus_visible && self.interaction.window_focused
    }

    /// The widget's state, if it has one of this type.
    pub fn state<S: 'static>(&self, node: &Node) -> Option<&S> {
        self.store.get(node.id())
    }

    /// Draws a child.
    pub fn draw_child<M>(&mut self, child: &Element<'_, M>, node: &Node) {
        child.widget.draw(self, node);
    }

    /// Runs `f` with `color` as the background, when it is opaque (scroll layers need one).
    pub fn with_background(&mut self, color: Color, f: impl FnOnce(&mut Self)) {
        // Only an opaque color is a backdrop a scroll layer can clear to; anything else blends
        // with what is under it, so the backdrop becomes unknown (transparent) inside.
        let color = if color.a == 255 {
            color
        } else {
            Color::TRANSPARENT
        };
        let saved = std::mem::replace(&mut self.background, color);
        f(self);
        self.background = saved;
    }

    /// Runs `f` with `color` as the default text color.
    pub fn with_text_color(&mut self, color: Color, f: impl FnOnce(&mut Self)) {
        let saved = std::mem::replace(&mut self.text_color, color);
        f(self);
        self.text_color = saved;
    }

    /// Runs `f` with drawing clipped to `rect`.
    pub fn with_clip(&mut self, rect: Rect, f: impl FnOnce(&mut Self)) {
        let clip = self.snap(rect);
        self.scene.push_clip(clip);
        let saved = self.clip;
        self.clip = saved.intersect(&snap_rect(rect, self.scale).translate(0, -self.translate));
        f(self);
        self.clip = saved;
        self.scene.pop_clip();
    }

    /// Runs `f` inside a scroll layer: `viewport` shows `node`'s content moved up by its scroll
    /// offset (see [`Node::scroll`]), in the whole physical pixels the layout settled on, over
    /// the current background. The renderer moves the layer's pixels when only the offset
    /// changes, instead of drawing them again.
    pub fn with_scroll_layer(&mut self, node: &Node, viewport: Rect, f: impl FnOnce(&mut Self)) {
        let layer = ScrollLayer {
            id: node.id().raw(),
            viewport: self.snap(viewport),
            offset: node.scroll,
            background: self.background,
        };
        self.scene.push_scroll_layer(layer);
        let saved = (self.origin, self.translate, self.clip);
        let visible = snap_rect(viewport, self.scale).translate(0, -self.translate);
        self.clip = self.clip.intersect(&visible);
        self.origin = snap(viewport.y, self.scale);
        self.translate = add_translation(self.translate, node.scroll);
        f(self);
        (self.origin, self.translate, self.clip) = saved;
        self.scene.pop_scroll_layer();
    }
}

/// What [`DrawCx::make_stamp`] drew.
#[derive(Debug, Clone)]
pub struct Stamp(Option<std::sync::Arc<duydas_render::Mask>>);

/// A widget that asked for something done after the event, by id and type: a widget of another
/// type in its slot by then gets nothing.
pub(crate) type Requester = (Id, &'static str);

fn requester(node: &Node) -> Option<Requester> {
    node.id.map(|id| (id, node.kind))
}

/// Handles an event: routes it, collects messages and requests.
#[derive(Debug)]
pub struct EventCx<'a, M> {
    pub(crate) messages: &'a mut Vec<M>,
    pub(crate) store: &'a mut Store,
    pub(crate) interaction: &'a mut Interaction,
    pub(crate) scale: f32,
    /// The pointer in physical window pixels.
    pub(crate) pointer: Option<(i32, i32)>,
    /// Physical pixels the enclosing scrollables moved their content up by.
    pub(crate) translate: i32,
    /// What the enclosing clips and viewports leave visible, in physical window pixels.
    pub(crate) clip: IRect,
    /// The preorder index of the widget a targeted event is for (focus, capture, composition).
    pub(crate) target: Option<u32>,
    /// Wheel movement still to scroll, in logical pixels.
    pub(crate) wheel: (f32, f32),
    pub(crate) route: &'a mut crate::glide::Route,
    pub(crate) redraw: bool,
    /// When the event is handled.
    pub(crate) now: Instant,
    /// Text a widget copied, for the window to put on the clipboard, and the widget that cut
    /// it, if it was cut.
    pub(crate) clipboard: &'a mut Option<(String, Option<Requester>)>,
    /// The widget that asked for the clipboard's text.
    pub(crate) paste: &'a mut Option<Requester>,
}

impl<M> EventCx<'_, M> {
    /// Sends a message to the app's update.
    pub fn publish(&mut self, message: M) {
        self.messages.push(message);
        self.redraw = true;
    }

    /// Asks for a frame: the widget's look changed.
    pub fn request_redraw(&mut self) {
        self.redraw = true;
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The modifier keys held, as of the last key event: Shift with a click extends a
    /// selection.
    pub fn modifiers(&self) -> crate::event::Modifiers {
        self.interaction.modifiers
    }

    /// Whose conventions the keys of text editors follow.
    pub fn keymap(&self) -> crate::Keymap {
        self.interaction.keymap
    }

    /// When the event is handled, to tell a double click from two clicks.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// A click pressed this button, or chose something in a menu.
    pub(crate) fn note_click(&mut self, node: &Node) {
        self.interaction.clicked = self.pointer.map(|pointer| Clicked {
            at: self.now,
            pointer,
            button: node.id,
        });
    }

    /// Whether the press that is being handled belongs to a double click that began on another
    /// button, which was in this place until its first click.
    pub(crate) fn is_second_click_of_another(&mut self, node: &Node) -> bool {
        let (Some(last), Some((x, y))) = (&mut self.interaction.clicked, self.pointer) else {
            return false;
        };
        let slop = DOUBLE_CLICK_SLOP * self.scale;
        let is_near = |a: i32, b: i32| a.abs_diff(b) as f32 <= slop;
        let is_second = last.button != node.id
            && self.now.saturating_duration_since(last.at) <= DOUBLE_CLICK
            && is_near(x, last.pointer.0)
            && is_near(y, last.pointer.1);
        if is_second {
            // There may be a third one.
            last.at = self.now;
            self.interaction.is_press_refused = true;
        }
        is_second
    }

    /// Puts text on the clipboard once the event is handled.
    pub fn set_clipboard(&mut self, text: impl Into<String>) {
        *self.clipboard = Some((text.into(), None));
    }

    /// Puts text on the clipboard once the event is handled, then sends the widget
    /// [`Event::Cut`] if the text is there: the widget removes the text only then.
    pub fn cut(&mut self, node: &Node, text: impl Into<String>) {
        *self.clipboard = Some((text.into(), requester(node)));
    }

    /// Asks for the clipboard's text: it arrives as [`Event::Paste`] once this event is handled,
    /// if the widget still has focus then. The clipboard is read only when a widget asks.
    pub fn request_paste(&mut self, node: &Node) {
        *self.paste = requester(node);
    }

    /// The widget's state.
    pub fn state<S: Default + 'static>(&mut self, node: &Node) -> &mut S {
        self.store.visit(node.id(), node.kind)
    }

    /// The pointer in the coordinates of the content being handled (scrolled content included),
    /// in logical pixels.
    pub fn pointer(&self) -> Option<Point> {
        let (x, y) = self.pointer?;
        let y = i64::from(y) + i64::from(self.translate);
        Some(Point::new(x as f32 / self.scale, y as f32 / self.scale))
    }

    /// Whether the pointer is over the visible part of the node, judged on the same snapped
    /// pixels it was drawn on.
    pub fn hit(&self, node: &Node) -> bool {
        self.hit_rect(node.bounds)
    }

    /// Whether the pointer is over the visible part of a rectangle in the content's
    /// coordinates.
    pub fn hit_rect(&self, rect: Rect) -> bool {
        let Some((x, y)) = self.pointer else {
            return false;
        };
        let r = snap_rect(rect, self.scale).translate(0, -self.translate);
        let inside = |r: &IRect| x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1;
        inside(&r) && inside(&self.clip)
    }

    /// Whether this targeted event is for the node itself (not one of its descendants).
    pub fn is_target(&self, node: &Node) -> bool {
        self.target == Some(node.order.start)
    }

    /// Whether this action from assistive technology is for the node a widget described around
    /// `node` ([`AccessCx::add_around`](crate::AccessCx)), rather than for the widget itself.
    pub(crate) fn is_around(&self, node: &Node) -> bool {
        self.interaction.around && self.is_target(node)
    }

    /// Sends pointer moves and the release of the button that pressed to this widget until it
    /// releases, wherever the pointer goes. The capture ends, with `PointerCancelled`, when
    /// the window loses focus or the pointer; it ends silently when the widget leaves the view
    /// or stops declaring an [`Interest`](crate::Interest).
    pub fn capture(&mut self, node: &Node) {
        self.interaction.capture = node.id;
        self.redraw = true;
    }

    /// Ends this widget's capture.
    pub fn release(&mut self) {
        self.interaction.capture = None;
        self.redraw = true;
    }

    /// Whether this widget holds the pointer.
    pub fn is_captured(&self, node: &Node) -> bool {
        self.interaction.capture == node.id
    }

    /// Gives the widget keyboard focus, as Tab would.
    pub fn focus(&mut self, node: &Node) {
        self.interaction.focused = node.id;
        self.interaction.focus_visible = true;
        self.redraw = true;
    }

    /// Opens the widget's pop-up, which [`Widget::overlay`] gives, closing any other: only one
    /// is open at a time. It stays open while the widget has focus and shows, until a press or
    /// the wheel outside it, the window losing focus, or [`close_popup`](Self::close_popup).
    /// Meanwhile keys go to the pop-up first, then to the focused widget, and nothing under it
    /// is hovered or clicked.
    pub fn open_popup(&mut self, node: &Node) {
        if let Some(id) = node.id {
            self.interaction.popup = Some((id, node.kind));
            self.redraw = true;
        }
    }

    /// Closes the open pop-up, whichever widget opened it.
    pub fn close_popup(&mut self) {
        if self.interaction.popup.take().is_some() {
            self.redraw = true;
        }
    }

    /// Whether the widget's pop-up is open.
    pub fn is_popup_open(&self, node: &Node) -> bool {
        is_popup_of(self.interaction, node)
    }

    /// The wheel movement still to scroll, in logical pixels: positive y toward the start.
    pub fn wheel(&self) -> (f32, f32) {
        self.wheel
    }

    /// Whether the wheel may scroll this widget, which has to ask before its children do. The later parts
    /// of a notch scroll only what the first one came to.
    pub fn takes_wheel(&mut self, node: &Node) -> bool {
        if self.route.is_new {
            self.route.who.push(node.id());
        }
        self.route.who.contains(&node.id())
    }

    /// Takes scrolled movement off what is left for enclosing scrollables.
    pub fn consume_wheel(&mut self, dx: f32, dy: f32) {
        self.route.has_moved |= (dx, dy) != (0.0, 0.0);
        self.wheel.0 -= dx;
        self.wheel.1 -= dy;
    }

    /// Passes the event to the children: a targeted event to the child holding its target, a
    /// pointer event to the children under the pointer, topmost first, until one captures it.
    pub fn forward(
        &mut self,
        children: &[Element<'_, M>],
        nodes: &[Node],
        event: &Event,
    ) -> Status {
        let pairs = children.iter().zip(nodes);
        if let Some(target) = self.target {
            for (child, node) in pairs {
                if node.holds(target) {
                    return self.inside(node, |cx| child.widget.event(cx, node, event));
                }
            }
            return Status::Ignored;
        }
        for (child, node) in pairs.rev() {
            if !self.hit(node) {
                continue;
            }
            let status = self.inside(node, |cx| child.widget.event(cx, node, event));
            // The wheel goes down one branch only, the topmost under the pointer: what its
            // scrollables leave goes back up through its ancestors, never to a sibling.
            if status.is_captured() || matches!(event, Event::Wheel { .. }) {
                return status;
            }
        }
        Status::Ignored
    }

    /// Runs `f` with hit tests limited to `node`'s rectangle, as for everything inside it:
    /// what sticks out of a widget is neither hovered nor clicked.
    fn inside(&mut self, node: &Node, f: impl FnOnce(&mut Self) -> Status) -> Status {
        let rect = snap_rect(node.bounds, self.scale).translate(0, -self.translate);
        let saved = self.clip;
        self.clip = self.clip.intersect(&rect);
        let status = f(self);
        self.clip = saved;
        status
    }

    /// [`forward`](Self::forward) into `node`'s children, moved up by its scroll offset (see
    /// [`Node::scroll`]) as drawn and hit-tested, and visible only through `viewport`.
    pub fn forward_scrolled(
        &mut self,
        children: &[Element<'_, M>],
        node: &Node,
        event: &Event,
        viewport: Rect,
    ) -> Status {
        let (nodes, scroll) = (node.children(), node.scroll);
        let visible = snap_rect(viewport, self.scale).translate(0, -self.translate);
        let saved = (self.translate, self.clip);
        self.clip = self.clip.intersect(&visible);
        self.translate = add_translation(self.translate, scroll);
        let status = self.forward(children, nodes, event);
        (self.translate, self.clip) = saved;
        status
    }
}

pub(crate) fn is_popup_of(interaction: &Interaction, node: &Node) -> bool {
    node.id
        .is_some_and(|id| interaction.popup == Some((id, node.kind)))
}

/// Adds a scrollable's offset to the enclosing ones', kept within the range snapping produces,
/// so nested offsets never overflow.
pub(crate) fn add_translation(translate: i32, scroll: i32) -> i32 {
    translate
        .saturating_add(scroll)
        .clamp(-crate::geometry::SNAP_LIMIT, crate::geometry::SNAP_LIMIT)
}
