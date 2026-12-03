//! The headless engine: builds the view, lays it out, routes events and draws.

use std::collections::HashMap;
use std::time::Instant;

use duydas_render::{IRect, Scene};
use duydas_sys::window::{self, Cursor, ImeEvent, Key, Modifiers};
use duydas_text::shaping::Language;

use crate::app::{App, AppCx, Sender};
use crate::event::Event;
use crate::geometry::{Point, Size, snap_rect};
use crate::id::Id;
use crate::layout::{Interest, Limits, Node};
use crate::store::Store;
use crate::text::{Fonts, TextStats, TextSystem};
use crate::widget::{DrawCx, Element, EventCx, Interaction, LayoutCx, Requester, add_translation};

/// Who an event goes to. Targets are looked up after the layout the event triggers, so a
/// widget that layout retires (it left, or stopped taking focus or input-method text) gets
/// nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// The widgets under the pointer.
    Pointer,
    /// The focused widget.
    Focus,
    /// The widget holding the pointer.
    Capture,
    /// The widget composing, or the focused one when no composition is under way.
    Ime,
}

/// How far one wheel notch scrolls, in logical pixels: three 16-pixel lines.
const WHEEL_STEP: f32 = 48.0;

/// Counters for tests and benchmarks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiStats {
    /// Times the app's view was built.
    pub views: u64,
    /// The text caches' counters.
    pub text: TextStats,
}

/// A widget the last layout found taking part in input.
#[derive(Debug, Clone, Copy)]
struct Hit {
    id: Id,
    /// What of it is visible, in physical window pixels.
    rect: IRect,
    interest: Interest,
    kind: &'static str,
}

/// The toolkit without a window: it takes the window layer's events and draws into a scene.
/// [`run`](crate::run) drives one in a window; tests and benchmarks drive it directly.
///
/// The view is built again for each event that may publish a message and for each frame, and
/// dropped before the app updates, so the view's borrows of the app never meet the update.
/// Pointer moves without a capture only update hover, from the last layout's hit list, and
/// build nothing.
#[derive(Debug)]
pub struct UserInterface<A: App> {
    app: A,
    core: Core<A::Message>,
}

#[derive(Debug)]
struct Core<M> {
    store: Store,
    text: TextSystem,
    interaction: Interaction,
    size: (u32, u32),
    scale: f32,
    /// The size and scale of the last layout, to tell a layout during a resize.
    laid_out: Option<((u32, u32), f32)>,
    pointer: Option<(i32, i32)>,
    hits: Vec<Hit>,
    orders: HashMap<Id, u32>,
    reveal: Option<Id>,
    /// The button whose press started the capture.
    capture_button: Option<window::PointerButton>,
    /// The type of the widget that captured: a widget of another type in its slot does not
    /// inherit the capture.
    capture_kind: Option<&'static str>,
    /// The type of the widget composing, for the same reason.
    ime_kind: Option<&'static str>,
    sender: Sender<M>,
    redraw: bool,
    cursor: Cursor,
    exit: bool,
    title: Option<String>,
    views: u64,
    /// Text a widget copied, for the window's clipboard, and the widget that cut it.
    clipboard: Option<(String, Option<Requester>)>,
    /// The widget that asked for the clipboard's text.
    paste: Option<Requester>,
    /// The scan codes of the keys whose presses the input method consumed, until their release.
    ime_keys: Vec<u16>,
    /// Characters still to come from repeats of those keys, which go nowhere either.
    skip_chars: u32,
    /// Where the input method's caret was last drawn.
    ime_area: Option<window::Rect>,
    /// The time events see instead of the system's, in tests.
    clock: Option<Instant>,
}

impl<A: App> UserInterface<A> {
    /// An interface for `app` in a window of `size` physical pixels at `scale`.
    pub fn new(app: A, fonts: Fonts, size: (u32, u32), scale: f32) -> Self {
        Self {
            app,
            core: Core {
                store: Store::default(),
                text: TextSystem::new(fonts),
                interaction: Interaction {
                    window_focused: true,
                    ..Interaction::default()
                },
                size,
                scale: valid_scale(scale),
                laid_out: None,
                pointer: None,
                hits: Vec::new(),
                orders: HashMap::new(),
                reveal: None,
                capture_button: None,
                capture_kind: None,
                ime_kind: None,
                sender: Sender::new(),
                redraw: true,
                cursor: Cursor::Default,
                exit: false,
                title: None,
                views: 0,
                clipboard: None,
                paste: None,
                ime_keys: Vec::new(),
                skip_chars: 0,
                ime_area: None,
                clock: None,
            },
        }
    }

    /// The app.
    pub fn app(&self) -> &A {
        &self.app
    }

    /// Gives the app back.
    pub fn into_app(self) -> A {
        self.app
    }

    /// Sets the language text is shaped for (a BCP 47 tag such as `ja-JP`), which picks fonts'
    /// language-specific forms, such as Japanese glyph shapes.
    pub fn set_language(&mut self, tag: &str) {
        self.core.text.set_language(Language::from_bcp47(tag));
        self.core.redraw = true;
    }

    /// A handle that posts messages to the app from any thread.
    pub fn sender(&self) -> Sender<A::Message> {
        self.core.sender.clone()
    }

    /// Whether something changed since the last frame, and clears the flag.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.core.redraw)
    }

    /// The cursor the pointer should show.
    pub fn cursor(&self) -> Cursor {
        self.core.cursor
    }

    /// Whether the focused widget takes input-method text.
    pub fn ime_allowed(&self) -> bool {
        let focused = self.core.interaction.focused;
        self.core
            .hits
            .iter()
            .any(|hit| Some(hit.id) == focused && hit.interest.ime)
    }

    /// If a widget copied or cut text, puts it on the clipboard with `write`, which says
    /// whether it could. A widget that cut the text gets [`Event::Cut`] once the text is there,
    /// if it still has focus.
    pub fn write_clipboard_with(&mut self, write: impl FnOnce(&str) -> bool) {
        let Some((text, cut)) = self.core.clipboard.take() else {
            return;
        };
        if write(&text)
            && let Some(who) = cut
        {
            self.deliver(who, || Event::Cut(text));
        }
    }

    /// If a widget asked for the clipboard's text and still has focus, reads the text with
    /// `read` and hands it to the widget as [`Event::Paste`]. The clipboard is not read
    /// otherwise.
    pub fn paste_with(&mut self, read: impl FnOnce() -> Option<String>) {
        if let Some(who) = self.core.paste.take() {
            self.deliver(who, || Event::Paste(read().unwrap_or_default()));
        }
    }

    /// Sends the widget that asked for something the event `make` makes, if it still has
    /// focus in the view as it is now: the update after its request may have removed it,
    /// disabled it or put a widget of another type in its slot. The view checked is the one the
    /// event goes to, and `make` runs only if it does.
    fn deliver(&mut self, (id, kind): Requester, make: impl FnOnce() -> Event) {
        let root = self.app.view();
        self.core.views += 1;
        let node = self.core.layout(&root);
        let core = &self.core;
        if core.interaction.focused != Some(id)
            || !core.hits.iter().any(|h| h.id == id && h.kind == kind)
        {
            return;
        }
        let event = make();
        let messages = self
            .core
            .dispatch(&root, &node, &event, Some(id), (0.0, 0.0))
            .1;
        drop(root);
        self.update_all(messages);
    }

    /// Where the input method's caret is, in physical pixels, as the last frame drew it: where
    /// its candidate window should open.
    pub fn ime_cursor_area(&self) -> Option<window::Rect> {
        self.core.ime_area
    }

    /// Makes events see this time instead of the system's.
    #[cfg(test)]
    pub(crate) fn set_clock(&mut self, now: Instant) {
        self.core.clock = Some(now);
    }

    /// Whether the app asked to exit, and clears the request.
    pub fn take_exit(&mut self) -> bool {
        std::mem::take(&mut self.core.exit)
    }

    /// A title the app set, if it set one since the last call.
    pub fn take_title(&mut self) -> Option<String> {
        self.core.title.take()
    }

    /// The widget with keyboard focus.
    pub fn focused(&self) -> Option<Id> {
        self.core.interaction.focused
    }

    /// The topmost widget under the pointer that cares about hover.
    pub fn hovered(&self) -> Option<Id> {
        self.core.interaction.hovered
    }

    /// The app's background color: what the canvas is cleared to.
    pub fn background(&self) -> duydas_render::Color {
        self.app.theme().background
    }

    /// Counters.
    pub fn stats(&self) -> UiStats {
        UiStats {
            views: self.core.views,
            text: self.core.text.stats(),
        }
    }

    /// Runs the app's update with a message, as a button or a [`Sender`] would.
    pub fn update(&mut self, message: A::Message) {
        let core = &mut self.core;
        let mut language = None;
        let mut cx = AppCx {
            sender: &core.sender,
            exit: &mut core.exit,
            title: &mut core.title,
            language: &mut language,
        };
        self.app.update(message, &mut cx);
        if let Some(tag) = language {
            self.set_language(&tag);
        }
        self.core.redraw = true;
    }

    /// Runs the update for each message in order, until one asks to exit: the rest go with the
    /// window.
    fn update_all(&mut self, messages: Vec<A::Message>) {
        for message in messages {
            if self.core.exit {
                break;
            }
            self.update(message);
        }
    }

    /// Updates the app with up to `limit` messages from its [`Sender`]s; true when more wait.
    ///
    /// Senders stay quiet from then on, whatever the updates send, until
    /// [`settle_messages`](Self::settle_messages): a loop calls that once the frame for the batch
    /// is up, so a stream of messages cannot crowd out input and drawing.
    pub fn process_messages(&mut self, limit: usize) -> bool {
        let (messages, more) = self.core.sender.take(limit);
        self.update_all(messages);
        more
    }

    /// Ends a batch of messages: true when more wait and the loop should process them next;
    /// otherwise the next message sent wakes it.
    pub fn settle_messages(&self) -> bool {
        self.core.sender.settle()
    }

    /// Whether messages wait that no wake will deliver, because posting one failed. If so,
    /// senders are quietened as after a wake, and the caller is to process a batch.
    pub(crate) fn claim_stranded_messages(&self) -> bool {
        self.core.sender.claim_stranded()
    }

    /// The focused widget's rectangle as it is visible, in physical pixels.
    #[cfg(test)]
    pub(crate) fn focused_visible(&self) -> Option<IRect> {
        let focused = self.core.interaction.focused?;
        let hit = self.core.hits.iter().find(|h| h.id == focused)?;
        Some(hit.rect)
    }

    #[cfg(test)]
    pub(crate) fn captured(&self) -> bool {
        self.core.interaction.capture.is_some()
    }

    /// Lays the view out and records it into `scene`.
    pub fn draw(&mut self, scene: &mut Scene) {
        let theme = self.app.theme();
        let root = self.app.view();
        self.core.views += 1;
        // This frame answers the requests so far; its own layout may ask for another.
        self.core.redraw = false;
        let node = self.core.layout(&root);
        let core = &mut self.core;
        let mut cx = DrawCx {
            scene,
            text: &mut core.text,
            store: &core.store,
            theme: &theme,
            interaction: &core.interaction,
            scale: core.scale,
            origin: 0,
            translate: 0,
            background: theme.background.with_alpha(255),
            text_color: theme.text,
            ime_area: None,
        };
        root.widget().draw(&mut cx, &node);
        core.ime_area = cx.ime_area;
    }

    /// Handles an event from the window layer. Redraws, exposure and closing are the caller's.
    pub fn event(&mut self, event: window::Event) {
        match event {
            window::Event::ScaleFactorChanged { scale } => {
                self.core.scale = valid_scale(scale);
                self.core.redraw = true;
            }
            window::Event::Resized { width, height } => {
                self.core.size = (width, height);
                self.core.redraw = true;
            }
            window::Event::Focused(focused) => {
                self.core.interaction.window_focused = focused;
                // Keys released while another window had focus never reach this one.
                self.core.interaction.modifiers = Modifiers::default();
                if !focused {
                    self.cancel_capture();
                    // The input method may keep a composition through the focus change and never
                    // end it here; end it for the widgets. A commit that comes later goes to the
                    // focused widget.
                    if self.core.interaction.composing {
                        self.ime(ImeEvent::End);
                    }
                }
                self.core.redraw = true;
            }
            window::Event::PointerMoved { x, y } => {
                self.core.pointer = Some((x, y));
                let position = self.core.logical(x, y);
                match self.core.interaction.capture {
                    Some(_) => {
                        self.dispatch(
                            &Event::PointerMoved { position },
                            Route::Capture,
                            (0.0, 0.0),
                        );
                    }
                    None => self.core.update_hover(),
                }
            }
            window::Event::PointerLeft => {
                if self.core.interaction.capture.is_none() {
                    self.core.pointer = None;
                    self.core.update_hover();
                }
            }
            window::Event::PointerButton {
                button,
                pressed,
                x,
                y,
            } => {
                self.core.pointer = Some((x, y));
                let position = self.core.logical(x, y);
                if let Some(capture) = self.core.interaction.capture {
                    // While a press holds the pointer, other buttons do nothing.
                    if pressed || self.core.capture_button.is_some_and(|b| b != button) {
                        return;
                    }
                    self.dispatch(
                        &Event::PointerReleased { button, position },
                        Route::Capture,
                        (0.0, 0.0),
                    );
                    if self.core.interaction.capture == Some(capture) {
                        // The widget forgot to release; never leave the pointer stuck.
                        self.core.interaction.capture = None;
                        self.core.redraw = true;
                    }
                    self.core.capture_button = None;
                } else if pressed {
                    self.press(&Event::PointerPressed { button, position });
                    if self.core.interaction.capture.is_some() {
                        self.core.capture_button = Some(button);
                    }
                } else {
                    self.dispatch(
                        &Event::PointerReleased { button, position },
                        Route::Pointer,
                        (0.0, 0.0),
                    );
                }
                self.core.update_hover();
            }
            window::Event::PointerCaptureLost => self.cancel_capture(),
            window::Event::Wheel { dx, dy, x, y } => {
                if !dx.is_finite() || !dy.is_finite() {
                    return;
                }
                self.core.pointer = Some((x, y));
                let position = self.core.logical(x, y);
                self.dispatch(
                    &Event::Wheel { position },
                    Route::Pointer,
                    (dx * WHEEL_STEP, dy * WHEEL_STEP),
                );
                self.core.update_hover();
            }
            window::Event::Key(key) => {
                // The window layer reports the modifiers as they are after the key, both Shift
                // keys together; a press holds its own modifier whatever a test says.
                let mut held = key.modifiers;
                match key.key {
                    Key::Shift => held.shift |= key.pressed,
                    Key::Control => held.control |= key.pressed,
                    Key::Alt => held.alt |= key.pressed,
                    Key::Logo => held.logo |= key.pressed,
                    _ => {}
                }
                self.core.interaction.modifiers = held;
                // The input method consumed it: never a shortcut, never Tab or Enter. Its repeats
                // and its release are the input method's too, even once they arrive as the key
                // itself after the composition is confirmed: holding the Enter that confirmed a
                // word must not send it. A fresh press of the key is the key's again.
                if key.key == Key::ImeProcess {
                    let keys = &mut self.core.ime_keys;
                    keys.retain(|&k| k != key.scancode);
                    if key.pressed && key.scancode != 0 {
                        keys.push(key.scancode);
                    }
                    return;
                }
                if let Some(at) = self.core.ime_keys.iter().position(|&k| k == key.scancode) {
                    if key.pressed && !key.repeat {
                        self.core.ime_keys.swap_remove(at);
                    } else {
                        if key.pressed {
                            // The window layer follows a repeat with the character it types.
                            self.core.skip_chars += 1;
                        } else {
                            self.core.ime_keys.swap_remove(at);
                        }
                        return;
                    }
                }
                if key.pressed {
                    self.core.skip_chars = 0;
                }
                // Nor does an Enter reach anyone while a composition is under way, even in
                // another widget than the one composing (ADR 0015).
                if self.core.interaction.composing && key.key == Key::Enter {
                    return;
                }
                let handled = self.core.interaction.focused.is_some()
                    && self
                        .dispatch(&Event::Key(key), Route::Focus, (0.0, 0.0))
                        .is_captured();
                let m = key.modifiers;
                if !handled && key.pressed && key.key == Key::Tab && !m.control && !m.alt && !m.logo
                {
                    if self.core.interaction.focused.is_none() {
                        // No dispatch laid out the current view: Tab must see what is there now.
                        self.refresh();
                    }
                    self.core.move_focus(!m.shift);
                }
            }
            window::Event::Char(c) => {
                if self.core.skip_chars > 0 {
                    self.core.skip_chars -= 1;
                } else if self.core.interaction.focused.is_some() {
                    self.dispatch(&Event::Char(c), Route::Focus, (0.0, 0.0));
                }
            }
            window::Event::Ime(ime) => self.ime(ime),
            _ => {}
        }
    }

    /// Input-method events go to the widget that had focus when the composition started, until
    /// it ends, even if focus moves meanwhile (disabling the IME confirms a composition after
    /// the focus change that caused it).
    ///
    /// If the owner leaves the view mid-composition, the rest of the composition goes nowhere:
    /// its text never lands in another widget.
    fn ime(&mut self, ime: ImeEvent) {
        let interaction = &mut self.core.interaction;
        let end = matches!(ime, ImeEvent::End);
        // A composition update that comes after the composition ended here (the window lost
        // focus during it) starts it again, so its end comes back to the same widget.
        let starts = match ime {
            ImeEvent::Start => true,
            ImeEvent::Preedit { .. } => !interaction.composing,
            _ => false,
        };
        if starts {
            interaction.composing = true;
            interaction.ime_owner = interaction.focused;
            let owner = interaction.ime_owner;
            self.core.ime_kind = self
                .core
                .hits
                .iter()
                .find(|h| Some(h.id) == owner)
                .map(|h| h.kind);
        }
        let interaction = &mut self.core.interaction;
        let target = if interaction.composing {
            interaction.ime_owner
        } else {
            interaction.focused
        };
        if target.is_some() {
            self.dispatch(&Event::Ime(ime), Route::Ime, (0.0, 0.0));
        }
        if end {
            self.core.interaction.composing = false;
            self.core.interaction.ime_owner = None;
            self.core.ime_kind = None;
        }
    }

    /// Builds and lays out the view, refreshing the hit list, without an event.
    fn refresh(&mut self) {
        let root = self.app.view();
        self.core.views += 1;
        self.core.layout(&root);
    }

    /// A press focuses the focusable widget under the pointer (or clears focus), then goes to
    /// the widgets under it.
    fn press(&mut self, event: &Event) {
        let root = self.app.view();
        self.core.views += 1;
        let node = self.core.layout(&root);
        let core = &mut self.core;
        if let Some((x, y)) = core.pointer {
            let target = core
                .hits
                .iter()
                .rev()
                .find(|hit| hit.interest.focusable && contains(&hit.rect, x, y))
                .map(|hit| hit.id);
            if core.interaction.focused != target {
                core.interaction.focused = target;
                core.redraw = true;
            }
            core.interaction.focus_visible = false;
        }
        let messages = self.core.dispatch(&root, &node, event, None, (0.0, 0.0)).1;
        let core = &mut self.core;
        core.capture_kind = core
            .interaction
            .capture
            .and_then(|id| core.hits.iter().find(|h| h.id == id))
            .map(|h| h.kind);
        drop(root);
        self.update_all(messages);
    }

    /// Builds the view, lays it out and sends it the event: to `target` and its ancestors'
    /// routing, or by position when there is none. Then runs the update for every message.
    fn dispatch(&mut self, event: &Event, route: Route, wheel: (f32, f32)) -> crate::Status {
        let root = self.app.view();
        self.core.views += 1;
        let node = self.core.layout(&root);
        let interaction = &self.core.interaction;
        let target = match route {
            Route::Pointer => None,
            Route::Focus => interaction.focused,
            Route::Capture => interaction.capture,
            Route::Ime if interaction.composing => interaction.ime_owner,
            // Outside a composition, only a focused widget that takes the text gets it.
            Route::Ime => interaction
                .focused
                .filter(|&id| self.core.hits.iter().any(|h| h.id == id && h.interest.ime)),
        };
        if route != Route::Pointer && target.is_none() {
            return crate::Status::Ignored;
        }
        let (status, messages) = self.core.dispatch(&root, &node, event, target, wheel);
        drop(root);
        self.update_all(messages);
        status
    }

    #[cfg(test)]
    pub(crate) fn core_focus_visible(&self) -> bool {
        self.core.interaction.focus_visible
    }

    /// Builds and lays out the view, as an event would.
    #[cfg(test)]
    pub(crate) fn layout_tree(&mut self) -> Node {
        let root = self.app.view();
        self.core.layout(&root)
    }

    /// Tells the widget holding the pointer that it lost it, without a click.
    fn cancel_capture(&mut self) {
        if self.core.interaction.capture.is_some() {
            self.dispatch(&Event::PointerCancelled, Route::Capture, (0.0, 0.0));
            self.core.interaction.capture = None;
            self.core.capture_button = None;
            self.core.redraw = true;
        }
    }
}

fn valid_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn contains(r: &IRect, x: i32, y: i32) -> bool {
    x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1
}

impl<M> Core<M> {
    fn logical(&self, x: i32, y: i32) -> Point {
        Point::new(x as f32 / self.scale, y as f32 / self.scale)
    }

    fn window(&self) -> IRect {
        let (w, h) = self.size;
        IRect::new(
            0,
            0,
            i32::try_from(w).unwrap_or(i32::MAX),
            i32::try_from(h).unwrap_or(i32::MAX),
        )
    }

    /// Lays the view out at the window's size, then refreshes everything derived from the
    /// layout: the hit list, the states and caches kept, focus and capture of widgets that left,
    /// and hover.
    fn layout(&mut self, root: &Element<'_, M>) -> Node {
        self.store.begin_pass();
        self.text.begin_pass();
        let size = Size::new(
            self.size.0 as f32 / self.scale,
            self.size.1 as f32 / self.scale,
        );
        let mut cx = LayoutCx {
            id: Id::ROOT,
            kind: "",
            store: &mut self.store,
            text: &mut self.text,
            scale: self.scale,
            reveal: self.reveal.take(),
            resizing: self
                .laid_out
                .is_some_and(|laid_out| laid_out != (self.size, self.scale)),
            relayout: false,
        };
        let mut node = cx.layout_child(Id::ROOT, root, &Limits::new(Size::ZERO, size));
        if cx.relayout {
            self.redraw = true;
        }
        self.laid_out = Some((self.size, self.scale));
        let mut next = 0;
        node.finish(0.0, 0.0, &mut next, self.scale);
        self.store.sweep();
        self.text.end_pass();

        self.hits.clear();
        self.orders.clear();
        let window = self.window();
        self.index(&node, 0, window);

        // Focus, capture and the composition stay only with a widget that still takes them: one
        // that left, or whose slot now holds a widget that does not (a disabled button, a
        // space), loses them.
        let interaction = &mut self.interaction;
        let hits = &self.hits;
        let keep = |id: &mut Option<Id>, wants: fn(&Interest) -> bool| {
            if id.is_some_and(|id| !hits.iter().any(|h| h.id == id && wants(&h.interest))) {
                *id = None;
            }
        };
        let had_focus = interaction.focused.is_some();
        let had_capture = interaction.capture.is_some();
        keep(&mut interaction.focused, |i| i.focusable);
        keep(&mut interaction.ime_owner, |i| i.ime);
        let ime_kind = self.ime_kind;
        if let Some(id) = interaction.ime_owner
            && !hits
                .iter()
                .any(|h| h.id == id && ime_kind.is_none_or(|kind| kind == h.kind))
        {
            interaction.ime_owner = None;
        }
        let kind = self.capture_kind;
        if let Some(id) = interaction.capture
            && !hits
                .iter()
                .any(|h| h.id == id && kind.is_none_or(|kind| kind == h.kind))
        {
            interaction.capture = None;
        }
        if had_capture && interaction.capture.is_none() {
            self.capture_button = None;
            self.capture_kind = None;
            self.redraw = true;
        }
        if had_focus && interaction.focused.is_none() {
            self.redraw = true;
        }
        self.update_hover();
        node
    }

    /// Records the input-taking widgets with what of them is visible. A widget's children are
    /// limited to its own rectangle, as positional dispatch, which descends only into widgets
    /// under the pointer, limits them.
    fn index(&mut self, node: &Node, translate: i32, clip: IRect) {
        let rect = snap_rect(node.bounds, self.scale)
            .translate(0, -translate)
            .intersect(&clip);
        // A node a widget made for itself, not through `layout_child`, has no id: it is part of
        // that widget and takes part in no input of its own.
        if let Some(id) = node.id {
            self.orders.insert(id, node.order.start);
            if node.has_interest() {
                self.hits.push(Hit {
                    id,
                    rect,
                    interest: node.interest,
                    kind: node.kind,
                });
            }
        }
        let clip = match node.clip {
            Some(c) => rect.intersect(&snap_rect(c, self.scale).translate(0, -translate)),
            None => rect,
        };
        let translate = add_translation(translate, node.scroll);
        for child in &node.children {
            self.index(child, translate, clip);
        }
    }

    /// Hover and cursor from the last layout's hit list.
    fn update_hover(&mut self) {
        let (hovered, cursor) = match self.pointer {
            Some((x, y)) => {
                let under = |h: &&Hit| contains(&h.rect, x, y);
                let hovered = self
                    .hits
                    .iter()
                    .rev()
                    .filter(under)
                    .find(|h| h.interest.hover)
                    .map(|h| h.id);
                let cursor = match self.interaction.capture {
                    Some(capture) => self.hits.iter().find(|h| h.id == capture),
                    None => self
                        .hits
                        .iter()
                        .rev()
                        .filter(under)
                        .find(|h| h.interest.cursor.is_some()),
                }
                .and_then(|h| h.interest.cursor)
                .unwrap_or(Cursor::Default);
                (hovered, cursor)
            }
            None => (None, Cursor::Default),
        };
        if hovered != self.interaction.hovered {
            self.interaction.hovered = hovered;
            self.redraw = true;
        }
        self.cursor = cursor;
    }

    /// Tab and Shift+Tab: the next or previous focusable widget in tree order, wrapping.
    fn move_focus(&mut self, forward: bool) {
        let focusable: Vec<Id> = self
            .hits
            .iter()
            .filter(|h| h.interest.focusable)
            .map(|h| h.id)
            .collect();
        if focusable.is_empty() {
            return;
        }
        let n = focusable.len();
        let current = self
            .interaction
            .focused
            .and_then(|id| focusable.iter().position(|&f| f == id));
        let next = match (current, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.interaction.focused = Some(focusable[next]);
        self.interaction.focus_visible = true;
        self.reveal = Some(focusable[next]);
        self.redraw = true;
    }

    fn dispatch(
        &mut self,
        root: &Element<'_, M>,
        node: &Node,
        event: &Event,
        target: Option<Id>,
        wheel: (f32, f32),
    ) -> (crate::Status, Vec<M>) {
        let target = match target {
            Some(id) => match self.orders.get(&id) {
                Some(&order) => Some(order),
                // The target left the view.
                None => return (crate::Status::Ignored, Vec::new()),
            },
            None => None,
        };
        let mut messages = Vec::new();
        let window = self.window();
        let mut cx = EventCx {
            messages: &mut messages,
            store: &mut self.store,
            interaction: &mut self.interaction,
            scale: self.scale,
            pointer: self.pointer,
            translate: 0,
            // What sticks out of the root is no more clickable than it is hoverable.
            clip: window.intersect(&snap_rect(node.bounds, self.scale)),
            target,
            wheel,
            redraw: false,
            now: self.clock.unwrap_or_else(Instant::now),
            clipboard: &mut self.clipboard,
            paste: &mut self.paste,
        };
        let status = if target.is_some() || cx.hit(node) {
            root.widget().event(&mut cx, node, event)
        } else {
            crate::Status::Ignored
        };
        self.redraw |= cx.redraw;
        (status, messages)
    }
}
