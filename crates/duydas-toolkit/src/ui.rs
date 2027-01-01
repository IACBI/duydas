//! The headless engine: builds the view, lays it out, routes events and draws.

use std::collections::HashMap;
use std::time::Instant;

use duydas_render::{IRect, Scene};
use duydas_sys::access::{self, Action, NodeId, Tree};
use duydas_sys::window::{self, Cursor, ImeEvent, Key, Modifiers, NextNotice, Notice, TouchPhase};
use duydas_text::shaping::Language;

use crate::access::{AccessCx, node_id, to_window};
use crate::app::{App, AppCx, Chosen, Copied, Sender};
use crate::event::Event;
use crate::fonts::Fonts;
use crate::geometry::{Point, Size, snap, snap_rect};
use crate::glide::{self, Glide};
use crate::id::Id;
use crate::keymap::Keymap;
use crate::layout::{Interest, Limits, Node};
use crate::store::Store;
use crate::text::{TextStats, TextSystem};
use crate::touch::{Doing, Move, Touch};
use crate::widget::{
    DrawCx, Element, EventCx, Interaction, LayoutCx, OverlayCx, Requester, add_translation,
};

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

/// The key of a pop-up's id under the widget that opened it.
const POPUP_KEY: u64 = 0x706F_7075_705F_6964;

/// A laid-out view: the tree, and the open pop-up with its own.
struct Laid<'r, M> {
    node: Node,
    popup: Option<(Element<'r, M>, Node)>,
}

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
    /// Where the part of that begins in which the pointer is on it.
    hover_from: i32,
    interest: Interest,
    kind: &'static str,
    /// What takes the focus if this has it and goes away.
    heir: Option<Id>,
}

/// The topmost of them there that the pointer can be on.
fn hovered_in(hits: &[Hit], (x, y): (i32, i32)) -> Option<Id> {
    let is_it = |h: &&Hit| h.interest.hover && x >= h.hover_from && contains(&h.rect, x, y);
    hits.iter().rev().find(is_it).map(|h| h.id)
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
    /// It is outside the window, but a widget still holds it captured.
    has_pointer_left: bool,
    hits: Vec<Hit>,
    orders: HashMap<Id, u32>,
    reveal: Option<Id>,
    /// What was last asked for was so by a key, and not by a press that the pointer may still be at. It
    /// is kept from then on: other input may come before the layout that shows it.
    is_focus_by_key: bool,
    /// A key, or a screen reader, was used since the last press of the pointer.
    is_key_last: bool,
    /// The button that last took focus because it was asked to, and which time that was.
    focus_taken: Option<(Id, u64)>,
    /// The widgets that asked to hear of it once the last layout is drawn.
    tells: Vec<Id>,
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
    /// Text the app copied.
    copied: Option<Copied<M>>,
    /// The title of a dialog for files that is to be opened.
    choose: Option<String>,
    /// What becomes of the files, from then until the dialog is closed.
    chosen: Option<Chosen<M>>,
    /// What the user is to be told outside of the window, or that they are not any more.
    notice: NextNotice,
    /// The widget that asked for the clipboard's text.
    paste: Option<Requester>,
    /// The scan codes of the keys whose presses the input method consumed, until their release.
    ime_keys: Vec<u16>,
    /// The scan codes of the keys whose presses were delivered as the key, until their release.
    named_keys: Vec<u16>,
    /// Characters still to come from repeats of those keys, which go nowhere either.
    skip_chars: u32,
    /// Where the input method's caret was last drawn.
    ime_area: Option<window::Rect>,
    /// Where the open pop-up is, in physical window pixels, as the last layout placed it.
    popup_rect: Option<IRect>,
    /// Where the pop-up's widgets start in the hit list.
    popup_hits: usize,
    /// The time events see instead of the system's, in tests.
    clock: Option<Instant>,
    /// When something that moves wants the next frame.
    next_frame: Option<Instant>,
    /// What the wheel still has to scroll.
    glide: Option<Glide>,
    route: glide::Route,
    /// The finger on the screen, and what it scrolls.
    touch: Option<(Touch, Glide)>,
    /// What the pointer can be on, as it was drawn last.
    drawn: Vec<Hit>,
    /// The row under the pointer that was drawn last, with its buttons.
    row_drawn: Option<Id>,
    /// Assistive technology wants to know what is on screen.
    access: bool,
    /// What it has not been told yet.
    tree: Option<Tree>,
    /// The last tree's nodes that stand for a widget without being it, and the widget.
    aliases: HashMap<NodeId, Id>,
    /// What a screen reader is to say.
    announcements: Vec<String>,
}

impl<A: App> UserInterface<A> {
    /// An interface for `app` in a window of `size` physical pixels at `scale`.
    pub fn new(app: A, fonts: Fonts, size: (u32, u32), scale: f32) -> Self {
        let mut ui = Self {
            app,
            core: Core {
                store: Store::default(),
                text: TextSystem::new(fonts),
                interaction: Interaction {
                    window_focused: true,
                    motion_welcome: true,
                    app_moves: true,
                    ..Interaction::default()
                },
                size,
                scale: valid_scale(scale),
                laid_out: None,
                pointer: None,
                has_pointer_left: false,
                hits: Vec::new(),
                orders: HashMap::new(),
                reveal: None,
                is_focus_by_key: false,
                is_key_last: false,
                focus_taken: None,
                tells: Vec::new(),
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
                copied: None,
                choose: None,
                chosen: None,
                notice: NextNotice::default(),
                paste: None,
                ime_keys: Vec::new(),
                named_keys: Vec::new(),
                skip_chars: 0,
                ime_area: None,
                popup_rect: None,
                popup_hits: 0,
                clock: None,
                next_frame: None,
                glide: None,
                route: glide::Route::default(),
                touch: None,
                drawn: Vec::new(),
                row_drawn: None,
                access: false,
                tree: None,
                aliases: HashMap::new(),
                announcements: Vec::new(),
            },
        };
        ui.with_app(App::started);
        ui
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

    /// Sets whose conventions the keys of text editors follow, instead of this system's: for
    /// tests that run on several systems.
    pub fn set_keymap(&mut self, keymap: Keymap) {
        self.core.interaction.keymap = keymap;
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

    /// Whether the text caches have this text.
    #[cfg(test)]
    pub(crate) fn has_text(&self, text: &str) -> bool {
        self.core.text.has(text)
    }

    /// Whether the focused widget takes input-method text.
    pub fn ime_allowed(&self) -> bool {
        self.focused_interest().is_some_and(|interest| interest.ime)
    }

    /// Whether what is typed into the focused widget is a secret.
    pub fn is_secret_focused(&self) -> bool {
        self.focused_interest()
            .is_some_and(|interest| interest.secret)
    }

    fn focused_interest(&self) -> Option<Interest> {
        let focused = self.core.interaction.focused?;
        let hit = self.core.hits.iter().find(|hit| hit.id == focused)?;
        Some(hit.interest)
    }

    /// If a widget copied or cut text, or the app copied some, puts it on the clipboard with
    /// `write`, which says whether it could. The app gets the message it asked for. A widget that cut the text gets [`Event::Cut`] once the text is there,
    /// if it still has focus.
    pub fn write_clipboard_with(&mut self, mut write: impl FnMut(&str) -> bool) {
        if let Some((text, done)) = self.core.copied.take() {
            self.update(done(write(&text)));
        }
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
        let laid = self.core.layout(&root);
        let core = &self.core;
        if core.interaction.focused != Some(id)
            || !core.hits.iter().any(|h| h.id == id && h.kind == kind)
        {
            return;
        }
        let event = make();
        let messages = self
            .core
            .dispatch(&root, &laid, &event, Some(id), (0.0, 0.0))
            .1;
        drop(laid);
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

    /// The interface as assistive technology sees it, if it changed since the last call. There
    /// is one after each frame, once something asked for it with
    /// [`access::Event::Activated`].
    pub fn take_access_tree(&mut self) -> Option<Tree> {
        self.core.tree.take()
    }

    /// The title of a dialog for choosing files, if the app asked for one since the last call. What
    /// the user does there is to come as [`window::Event::FilesChosen`].
    pub fn take_choose_files(&mut self) -> Option<String> {
        self.core.choose.take()
    }

    /// The last notice that the app gave since the last call, or `None` in it if the one before is to
    /// go.
    pub fn take_notice(&mut self) -> Option<Option<Notice>> {
        self.core.notice.take()
    }

    /// What the app announced since the last call, for a screen reader to say.
    pub fn take_announcements(&mut self) -> Vec<String> {
        std::mem::take(&mut self.core.announcements)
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
        self.core.is_focus_by_key = self.core.is_key_last;
        self.with_app(|app, cx| app.update(message, cx));
    }

    fn with_app(&mut self, run: impl FnOnce(&mut A, &mut AppCx<'_, A::Message>)) {
        let core = &mut self.core;
        let mut language = None;
        let mut copied = None;
        let mut choose = None;
        let mut cx = AppCx {
            sender: &core.sender,
            exit: &mut core.exit,
            title: &mut core.title,
            announcements: &mut core.announcements,
            language: &mut language,
            copied: &mut copied,
            choose: &mut choose,
            notice: &mut core.notice,
        };
        run(&mut self.app, &mut cx);
        if copied.is_some() {
            self.core.copied = copied;
        }
        if let Some((title, chosen)) = choose
            && self.core.chosen.is_none()
        {
            self.core.choose = Some(title);
            self.core.chosen = Some(chosen);
        }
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
        self.core.interaction.app_moves = self.app.may_move();
        self.glide_on();
        let theme = self.app.theme();
        let root = self.app.view();
        self.core.views += 1;
        // This frame answers the requests so far; its own layout may ask for another.
        self.core.redraw = false;
        let laid = self.core.layout(&root);
        let core = &mut self.core;
        let window = core.window();
        let now = core.now();
        let mut cx = DrawCx {
            scene,
            text: &mut core.text,
            store: &core.store,
            theme: &theme,
            interaction: &core.interaction,
            scale: core.scale,
            origin: 0,
            translate: 0,
            clip: window,
            background: theme.background.with_alpha(255),
            sees_quiet: true,
            text_color: theme.text,
            ime_area: None,
            tip: None,
            now,
            pointer: core.pointer,
            next_frame: None,
        };
        root.widget().draw(&mut cx, &laid.node);
        // The pop-up goes above everything, outside every clip and scroll layer.
        if let Some((popup, node)) = &laid.popup {
            popup.widget().draw(&mut cx, node);
        }
        if let Some((of, says, below)) = cx.tip.take() {
            draw_tip(&mut cx, of, &says, below, core.size);
        }
        core.ime_area = cx.ime_area;
        core.row_drawn = core.interaction.hovered_within;
        let glide = core.glide.as_ref().and_then(Glide::next);
        core.next_frame = cx.next_frame.into_iter().chain(glide).min();
        let mut drawn = std::mem::take(&mut core.drawn);
        drawn.clear();
        drawn.extend_from_slice(core.above());
        core.drawn = drawn;
        if core.access {
            let (tree, aliases) = core.access_tree(&root, &laid);
            (core.tree, core.aliases) = (Some(tree), aliases);
        }
        let mut messages = Vec::new();
        for id in std::mem::take(&mut core.tells) {
            let (_, more) = core.dispatch(&root, &laid, &Event::Drawn, Some(id), (0.0, 0.0));
            messages.extend(more);
        }
        drop(laid);
        drop(root);
        self.update_all(messages);
    }

    /// Whether the system lets things move by themselves.
    pub(crate) fn set_motion_welcome(&mut self, is_welcome: bool) {
        self.core.interaction.motion_welcome = is_welcome;
    }

    /// The wheel scrolls smoothly, and colors change softly. Only for someone who draws again at
    /// [`next_frame`](Self::next_frame).
    pub(crate) fn be_smooth(&mut self) {
        self.core.interaction.is_smooth = true;
    }

    /// Scrolls what is due of a wheel's notch.
    fn glide_on(&mut self) {
        let core = &mut self.core;
        let Some(mut glide) = core.glide.take() else {
            return;
        };
        let part = if core.interaction.may_move() {
            glide.step(core.now())
        } else if glide.is_after_finger() {
            return;
        } else {
            glide.rest()
        };
        // Another frame at the same time scrolls nothing, and takes nothing away.
        if part == 0.0 || self.wheel_on(&mut glide, part) {
            self.core.glide = glide.next().map(|_| glide);
        }
    }

    /// Scrolls the rest of a wheel's notch, before something that goes by where everything is.
    fn end_glide(&mut self) {
        let glide = self.core.glide.take();
        if let Some(mut glide) = glide.filter(|it| !it.is_after_finger()) {
            let rest = glide.rest();
            self.wheel_on(&mut glide, rest);
        }
    }

    /// A notch, which begins at once.
    fn notch(&mut self, by: f32, at: (i32, i32)) {
        let before = self.core.glide.take();
        let before = before.filter(|it| !it.is_after_finger());
        let now = self.core.now();
        let mut glide = Glide::new(by, at, now);
        let part = glide.step(now);
        let has_moved = self.wheel((0.0, part), at);
        glide.who = std::mem::take(&mut self.core.route.who);
        if let Some(mut before) = before.filter(|_| !self.core.route.has_jumped) {
            let is_same = before.who == glide.who;
            let is_shared = before.who.iter().any(|it| glide.who.contains(it));
            // Another inner list may have come under the pointer, and it is still one place.
            if is_same || (is_shared && glide.is_back(&before)) {
                glide.add(&before);
            } else {
                // The pointer is at something else by now.
                let rest = before.rest();
                self.wheel_on(&mut before, rest);
            }
        }
        // Otherwise it is at its end.
        if has_moved {
            self.core.glide = glide.next().map(|_| glide);
        }
    }

    /// Scrolls more of what the glide began with, and tells whether anything moved.
    fn wheel_on(&mut self, glide: &mut Glide, by: f32) -> bool {
        let route = glide::Route {
            at: Some(glide.at),
            who: std::mem::take(&mut glide.who),
            ..glide::Route::default()
        };
        let has_moved = self.wheel_along(route, (0.0, by));
        glide.who = std::mem::take(&mut self.core.route.who);
        has_moved
    }

    /// Scrolls what is at `at`.
    fn wheel(&mut self, by: (f32, f32), at: (i32, i32)) -> bool {
        let route = glide::Route {
            at: Some(at),
            is_new: true,
            ..glide::Route::default()
        };
        self.wheel_along(route, by)
    }

    fn wheel_along(&mut self, route: glide::Route, by: (f32, f32)) -> bool {
        // Whoever scrolled in between saw what came to be under the pointer.
        self.core.interaction.clicked = None;
        let (x, y) = route.at.unwrap_or_default();
        let position = self.core.logical(x, y);
        let event = Event::Wheel { position };
        self.core.route = route;
        if self.core.interaction.popup.is_some() {
            self.over_popup(&event, by);
        } else {
            self.dispatch(&event, Route::Pointer, by);
        }
        self.core.route.at = None;
        self.core.update_hover();
        self.core.route.has_moved
    }

    /// A finger scrolls what is under it, up or down. Without moving it presses, as a click does, and
    /// along a line it drags, as the pointer does with its button held.
    fn touch(&mut self, phase: TouchPhase, at: (i32, i32), time: u32) {
        if phase == TouchPhase::Down {
            self.cancel_touch();
            // Someone holds something with the mouse.
            if self.core.interaction.capture.is_none() {
                let has_stopped = self.core.glide.take().is_some();
                self.core.is_key_last = false;
                let on = hovered_in(&self.core.drawn, at);
                let touch = Touch::new(at, on, has_stopped, time);
                let scrolls = Glide::new(0.0, at, self.core.now());
                self.core.touch = Some((touch, scrolls));
            }
            return;
        }
        if phase == TouchPhase::Up && self.core.touch.as_ref().is_some_and(|it| it.0.at != at) {
            self.touch(TouchPhase::Moved, at, time);
        }
        let Some((mut touch, mut scrolls)) = self.core.touch.take() else {
            return;
        };
        match phase {
            TouchPhase::Moved => {
                self.finger_moves(&mut touch, &mut scrolls, at, time);
                self.core.touch = Some((touch, scrolls));
            }
            TouchPhase::Up => match touch.doing {
                Doing::Nothing | Doing::Waiting { has_stopped: true } => {}
                Doing::Waiting { has_stopped: false } => {
                    // The first press on a message shows its buttons, and presses none.
                    if self.may_press(&touch) {
                        self.finger_button(true, touch.start);
                        self.finger_button(false, touch.start);
                        if !self.is_beside_buttons() {
                            // It would look as if it were still pressed, and say what it is for.
                            self.event(window::Event::PointerLeft);
                        }
                    }
                }
                Doing::Dragging => {
                    self.finger_button(false, touch.at);
                    self.event(window::Event::PointerLeft);
                }
                Doing::Scrolling => {
                    let speed = touch.speed(self.core.scale, time);
                    let interaction = &self.core.interaction;
                    // Where nothing may move, the next frame drops it.
                    if speed != 0.0 && touch.has_moved && interaction.is_smooth {
                        let now = self.core.now();
                        let glide = Glide::after_finger(speed, touch.start, scrolls.who, now);
                        self.core.glide = Some(glide);
                        self.core.redraw = true;
                    }
                }
            },
            TouchPhase::Cancelled | TouchPhase::Down => {
                if touch.doing == Doing::Dragging {
                    self.cancel_capture();
                    self.event(window::Event::PointerLeft);
                }
            }
        }
    }

    fn finger_moves(&mut self, touch: &mut Touch, scrolls: &mut Glide, at: (i32, i32), time: u32) {
        let was_waiting = matches!(touch.doing, Doing::Waiting { .. });
        match touch.moved(at, self.core.scale, time) {
            Move::Nothing => {}
            Move::Scroll(by) if was_waiting => {
                // Nothing is under a finger as it is under a pointer.
                self.event(window::Event::PointerLeft);
                touch.has_moved = self.wheel((0.0, by), touch.start);
                scrolls.who = std::mem::take(&mut self.core.route.who);
            }
            Move::Scroll(by) => {
                if by != 0.0 {
                    touch.has_moved = self.wheel_on(scrolls, by);
                }
            }
            Move::BeginDrag => {
                if self.may_press(touch) {
                    self.finger_button(true, touch.start);
                    self.pointer_to(at);
                } else {
                    touch.doing = Doing::Nothing;
                }
            }
            Move::Drag => self.pointer_to(at),
        }
    }

    fn cancel_touch(&mut self) {
        if let Some((touch, _)) = &self.core.touch {
            self.touch(TouchPhase::Cancelled, touch.at, 0);
        }
    }

    fn pointer_to(&mut self, (x, y): (i32, i32)) {
        self.event(window::Event::PointerMoved { x, y });
    }

    fn finger_button(&mut self, pressed: bool, (x, y): (i32, i32)) {
        self.event(window::Event::PointerButton {
            button: window::PointerButton::Left,
            pressed,
            x,
            y,
        });
    }

    /// Whether the pointer is on a row that shows its buttons, and on nothing in it. What is behind the
    /// row, such as the list it is in, does not count.
    fn is_beside_buttons(&self) -> bool {
        let place = |id| self.core.hits.iter().position(|hit| hit.id == id);
        let interaction = &self.core.interaction;
        let row = interaction.hovered_within.and_then(place);
        row.is_some() && interaction.hovered.and_then(place) < row
    }

    /// Brings the pointer to where the finger began, to press there. Not if something else is there by
    /// now, or a button that nobody has seen yet: that is only shown.
    fn may_press(&mut self, touch: &Touch) -> bool {
        self.refresh();
        self.pointer_to(touch.start);
        let core = &self.core;
        let on = hovered_in(core.above(), touch.start);
        if on != touch.on {
            self.event(window::Event::PointerLeft);
            return false;
        }
        let is_quiet = |id| core.hits.iter().any(|h| h.id == id && h.interest.is_quiet);
        core.interaction.hovered_within == core.row_drawn || !on.is_some_and(is_quiet)
    }

    /// Nobody is at the window until it says so: it may open behind another one.
    pub(crate) fn begin_unfocused(&mut self) {
        self.core.interaction.window_focused = false;
    }

    /// When to [draw](Self::draw) again although nothing happened, if something moves.
    pub fn next_frame(&self) -> Option<Instant> {
        self.core.next_frame
    }

    /// Handles an event from the window layer. Redraws, exposure and closing are the caller's.
    pub fn event(&mut self, event: window::Event) {
        match event {
            // A press stops it: what someone presses is to stay where they see it. As these are the
            // ways to open a pop-up, nothing scrolls below one either.
            window::Event::PointerButton { pressed: true, .. } => {
                self.core.glide = None;
                // Someone has the mouse as well. The finger's own press does not come by here: it is
                // put away while it presses.
                self.cancel_touch();
                self.core.is_key_last = false;
            }
            // It was turned at a place that is somewhere else by now.
            window::Event::Resized { .. } | window::Event::ScaleFactorChanged { .. } => {
                self.core.glide = None;
                self.cancel_touch();
            }
            window::Event::Focused(false) => {
                self.cancel_touch();
                let glide = self.core.glide.take();
                self.core.glide = glide.filter(|it| !it.is_after_finger());
            }
            // What was under the finger goes.
            window::Event::Wheel { .. } => self.cancel_touch(),
            window::Event::Key(key) if key.pressed => {
                self.cancel_touch();
                self.end_glide();
                self.core.is_key_last = true;
            }
            window::Event::Access(access::Event::Action(..)) => {
                self.end_glide();
                self.core.is_key_last = true;
            }
            _ => {}
        }
        match event {
            window::Event::ScaleFactorChanged { scale } => {
                self.core.scale = valid_scale(scale);
                self.core.redraw = true;
            }
            window::Event::Resized { width, height } => {
                self.core.size = (width, height);
                self.core.redraw = true;
            }
            window::Event::ColorSchemeChanged(scheme) => {
                if let Some(message) = self.app.color_scheme_changed(scheme) {
                    self.update(message);
                }
            }
            window::Event::FilesChosen(files) => {
                if let Some(chosen) = self.core.chosen.take() {
                    self.update(chosen(files));
                }
            }
            window::Event::FilesDropped(files) => {
                // It may have changed its mind since they were let go.
                if let Some(dropped) = self.app.takes_files() {
                    self.update(dropped(files));
                }
            }
            window::Event::Focused(focused) => {
                self.core.interaction.window_focused = focused;
                // Keys released while another window had focus never reach this one.
                self.core.interaction.modifiers = Modifiers::default();
                self.core.named_keys.clear();
                if !focused {
                    self.cancel_capture();
                    // The input method may keep a composition through the focus change and never
                    // end it here; end it for the widgets. A commit that comes later goes to the
                    // focused widget.
                    if self.core.interaction.composing {
                        self.ime(ImeEvent::End);
                    }
                    self.core.interaction.popup = None;
                }
                self.core.redraw = true;
                if let Some(message) = self.app.focus_changed(focused) {
                    self.update(message);
                }
            }
            window::Event::NoticeChosen => {
                if let Some(message) = self.app.notice_chosen() {
                    self.update(message);
                }
            }
            window::Event::PointerMoved { x, y } => {
                // Windows tells it again without a move, such as when something appears.
                if self.core.pointer != Some((x, y))
                    && std::mem::take(&mut self.core.interaction.are_keys_last)
                {
                    self.core.redraw = true;
                }
                self.core.pointer = Some((x, y));
                self.core.has_pointer_left = false;
                let position = self.core.logical(x, y);
                let event = Event::PointerMoved { position };
                if self.core.interaction.capture.is_some() {
                    self.dispatch(&event, Route::Capture, (0.0, 0.0));
                } else if self.core.interaction.popup.is_some() {
                    self.over_popup(&event, (0.0, 0.0));
                } else {
                    self.core.update_hover();
                }
            }
            window::Event::PointerLeft => {
                if self.core.interaction.capture.is_none() {
                    self.core.pointer = None;
                    self.core.update_hover();
                } else {
                    // Whoever drags still needs to know where it is.
                    self.core.has_pointer_left = true;
                }
            }
            window::Event::PointerButton {
                button,
                pressed,
                x,
                y,
            } => {
                self.core.pointer = Some((x, y));
                self.core.has_pointer_left = false;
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
                } else if self.core.interaction.popup.is_some() {
                    self.over_popup(&Event::PointerReleased { button, position }, (0.0, 0.0));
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
            window::Event::Touch { phase, x, y, time } => self.touch(phase, (x, y), time),
            window::Event::Wheel { dx, dy, x, y } => {
                if !dx.is_finite() || !dy.is_finite() {
                    return;
                }
                self.core.pointer = Some((x, y));
                let (dx, dy) = (dx * WHEEL_STEP, dy * WHEEL_STEP);
                let interaction = &self.core.interaction;
                // A touchpad tells small parts, which are smooth as they are. And whoever drags
                // something goes by where everything is.
                let glides = dy != 0.0
                    && (dy / WHEEL_STEP).fract() == 0.0
                    && interaction.is_smooth
                    && interaction.may_move()
                    && interaction.popup.is_none()
                    && interaction.capture.is_none();
                if glides {
                    if dx != 0.0 {
                        self.wheel((dx, 0.0), (x, y));
                    }
                    self.notch(dy, (x, y));
                } else {
                    self.end_glide();
                    self.wheel((dx, dy), (x, y));
                }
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
                let named = self.core.named_keys.iter().position(|&k| k == key.scancode);
                if let Some(at) = self.core.ime_keys.iter().position(|&k| k == key.scancode) {
                    if key.pressed && !key.repeat {
                        self.core.ime_keys.swap_remove(at);
                    } else if !key.pressed && named.is_some() {
                        // The release of a press delivered before the input method took the key
                        // again, in a quick second tap: delivered, and the second tap stays the
                        // input method's.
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
                if key.pressed && !key.repeat {
                    if named.is_none() {
                        self.core.named_keys.push(key.scancode);
                    }
                } else if !key.pressed
                    && let Some(at) = named
                {
                    self.core.named_keys.swap_remove(at);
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
            window::Event::Access(access::Event::Activated) => {
                self.core.access = true;
                // Whatever asked waits for an answer: not until the next frame.
                let root = self.app.view();
                self.core.views += 1;
                let laid = self.core.layout(&root);
                let (tree, aliases) = self.core.access_tree(&root, &laid);
                (self.core.tree, self.core.aliases) = (Some(tree), aliases);
            }
            window::Event::Access(access::Event::Action(id, action)) => self.assist(id, action),
            _ => {}
        }
    }

    /// Does what assistive technology asks of a widget, which may be gone or hidden under a
    /// pop-up by now.
    fn assist(&mut self, id: NodeId, action: Action) {
        let around = self.core.aliases.get(&id).copied();
        let id = around.unwrap_or(Id::from_raw(id.0));
        let root = self.app.view();
        self.core.views += 1;
        let laid = self.core.layout(&root);
        let event = Event::Access(action);
        self.core.interaction.around = around.is_some();
        let (status, messages) = self
            .core
            .dispatch(&root, &laid, &event, Some(id), (0.0, 0.0));
        self.core.interaction.around = false;
        drop(laid);
        drop(root);
        self.update_all(messages);
        let core = &mut self.core;
        // Focus on an item: its list shows its row, and what scrolls around the list shows it too.
        if around.is_some() && status.is_captured() && event == Event::Access(Action::Focus) {
            core.reveal = Some(id);
            core.redraw = true;
        }
        if status.is_captured() || !core.orders.contains_key(&id) {
            return;
        }
        match event {
            Event::Access(Action::Focus)
                if core.hits.iter().any(|h| h.id == id && h.interest.focusable) =>
            {
                core.focus(id);
            }
            Event::Access(Action::Reveal) => {
                core.reveal = Some(id);
                core.is_focus_by_key = true;
                core.redraw = true;
            }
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
        drop(self.core.layout(&root));
    }

    /// A pointer move, a release or the wheel while a pop-up is open, judged against the pop-up
    /// where a fresh layout puts it and sent on that same layout. Over the pop-up, it goes to the
    /// pop-up, which follows the pointer with its highlight. Outside it, a move goes nowhere, a
    /// release goes to the pop-up's root so a press that began elsewhere arms nothing there, and
    /// the wheel closes it and scrolls nothing: what is under the pop-up would move away from
    /// it. Once the layout closed the pop-up, the release and the wheel go where they would.
    fn over_popup(&mut self, event: &Event, wheel: (f32, f32)) {
        let root = self.app.view();
        self.core.views += 1;
        let laid = self.core.layout(&root);
        let core = &mut self.core;
        // A finger scrolls without a pointer.
        let at = core.route.at.or(core.pointer);
        let inside = at
            .zip(core.popup_rect)
            .is_some_and(|((x, y), r)| contains(&r, x, y));
        let messages = match (&laid.popup, event) {
            (_, Event::PointerMoved { .. }) if !inside => Vec::new(),
            (None, _) => self.core.dispatch(&root, &laid, event, None, wheel).1,
            _ if inside => self.core.dispatch(&root, &laid, event, None, wheel).1,
            (Some(_), Event::Wheel { .. }) => {
                core.interaction.popup = None;
                core.redraw = true;
                Vec::new()
            }
            (Some((_, popup)), _) => {
                let id = popup.id();
                self.core.dispatch(&root, &laid, event, Some(id), wheel).1
            }
        };
        drop(laid);
        drop(root);
        self.update_all(messages);
    }

    /// A press focuses the focusable widget under the pointer (or clears focus), then goes to
    /// the widgets under it. While a pop-up is open, a press goes to it, and one outside it
    /// only closes it.
    fn press(&mut self, event: &Event) {
        let root = self.app.view();
        self.core.views += 1;
        let laid = self.core.layout(&root);
        let core = &mut self.core;
        let before = (core.interaction.focused, core.interaction.focus_visible);
        if laid.popup.is_some() {
            let inside = core
                .pointer
                .zip(core.popup_rect)
                .is_some_and(|((x, y), r)| contains(&r, x, y));
            if !inside {
                core.interaction.popup = None;
                core.redraw = true;
                drop(laid);
                drop(root);
                self.refresh();
                return;
            }
        } else if let Some((x, y)) = core.pointer {
            let target = core
                .hits
                .iter()
                .rev()
                .find(|hit| hit.interest.focusable && contains(&hit.rect, x, y))
                .map(|hit| hit.id);
            if core.interaction.focused != target || core.interaction.focus_visible {
                core.interaction.focused = target;
                core.redraw = true;
            }
            core.interaction.focus_visible = false;
        }
        let messages = self.core.dispatch(&root, &laid, event, None, (0.0, 0.0)).1;
        let core = &mut self.core;
        if std::mem::take(&mut core.interaction.is_press_refused) {
            (core.interaction.focused, core.interaction.focus_visible) = before;
        }
        core.capture_kind = core
            .interaction
            .capture
            .and_then(|id| core.hits.iter().find(|h| h.id == id))
            .map(|h| h.kind);
        drop(laid);
        drop(root);
        self.update_all(messages);
    }

    /// Builds the view, lays it out and sends it the event: to `target` and its ancestors'
    /// routing, or by position when there is none. Then runs the update for every message.
    fn dispatch(&mut self, event: &Event, route: Route, wheel: (f32, f32)) -> crate::Status {
        let root = self.app.view();
        self.core.views += 1;
        let laid = self.core.layout(&root);
        // Keys go to an open pop-up first, then to the focused widget.
        let mut messages = Vec::new();
        if let (Event::Key(key), Some((_, popup))) = (event, &laid.popup) {
            let popup_key = Event::PopupKey(*key);
            let (status, first) =
                self.core
                    .dispatch(&root, &laid, &popup_key, Some(popup.id()), wheel);
            messages = first;
            if status.is_captured() {
                drop(laid);
                drop(root);
                self.update_all(messages);
                return status;
            }
            // Tab the pop-up does not take closes it, whatever the focused widget does with it,
            // even when focus comes round to the pop-up's widget.
            let m = key.modifiers;
            if key.pressed && key.key == Key::Tab && !m.control && !m.alt && !m.logo {
                self.core.interaction.popup = None;
                self.core.redraw = true;
            }
        }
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
        let status = if route != Route::Pointer && target.is_none() {
            crate::Status::Ignored
        } else {
            let (status, more) = self.core.dispatch(&root, &laid, event, target, wheel);
            messages.extend(more);
            status
        };
        drop(laid);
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
        self.core.layout(&root).node
    }

    /// Builds and lays out the view, and gives the open pop-up's tree.
    #[cfg(test)]
    pub(crate) fn popup_tree(&mut self) -> Option<Node> {
        let root = self.app.view();
        self.core.layout(&root).popup.map(|(_, node)| node)
    }

    /// Tells the widget holding the pointer that it lost it, without a click; without one, an
    /// open pop-up's root, as a press that opened it may be under way.
    fn cancel_capture(&mut self) {
        if self.core.interaction.capture.is_some() {
            self.dispatch(&Event::PointerCancelled, Route::Capture, (0.0, 0.0));
            self.core.interaction.capture = None;
            self.core.capture_button = None;
            self.core.redraw = true;
            self.core.update_hover();
        } else if self.core.interaction.popup.is_some() {
            let root = self.app.view();
            self.core.views += 1;
            let laid = self.core.layout(&root);
            let popup = laid.popup.as_ref().map(|(_, node)| node.id());
            let messages = match popup {
                Some(id) => {
                    let event = Event::PointerCancelled;
                    self.core
                        .dispatch(&root, &laid, &event, Some(id), (0.0, 0.0))
                        .1
                }
                None => Vec::new(),
            };
            drop(laid);
            drop(root);
            self.update_all(messages);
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
    fn layout<'r>(&mut self, root: &'r Element<'_, M>) -> Laid<'r, M> {
        self.store.begin_pass();
        self.text.begin_pass();
        let size = Size::new(
            self.size.0 as f32 / self.scale,
            self.size.1 as f32 / self.scale,
        );
        let resizing = self
            .laid_out
            .is_some_and(|laid_out| laid_out != (self.size, self.scale));
        self.tells.clear();
        let mut cx = LayoutCx {
            id: Id::ROOT,
            kind: "",
            store: &mut self.store,
            text: &mut self.text,
            scale: self.scale,
            reveal: self.reveal.take(),
            is_focus_by_key: self.is_focus_by_key,
            focused: self.interaction.focused,
            resizing,
            relayout: false,
            focus: None,
            focus_taken: &mut self.focus_taken,
            has_jumped: false,
            tells: &mut self.tells,
        };
        let mut node = cx.layout_child(Id::ROOT, root, &Limits::new(Size::ZERO, size));
        let wants_focus = cx.focus;
        let has_jumped = cx.has_jumped;
        if cx.relayout {
            self.redraw = true;
        }
        if has_jumped {
            // Whoever asked for something is shown that, and not what is a bit beside it.
            self.glide = None;
            self.route.who.clear();
            self.route.has_jumped = true;
        }
        self.laid_out = Some((self.size, self.scale));
        let mut next = 0;
        node.finish(0.0, 0.0, &mut next, self.scale);

        let focused = self.interaction.focused;
        let focused = self.hits.iter().find(|hit| Some(hit.id) == focused);
        let heir = focused.and_then(|hit| hit.heir);
        self.hits.clear();
        self.orders.clear();
        let window = self.window();
        self.index(&node, 0, window, None);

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
        if let Some(id) = wants_focus
            && hits.iter().any(|h| h.id == id && h.interest.focusable)
        {
            interaction.focused = Some(id);
            interaction.focus_visible = true;
            interaction.are_keys_last = true;
            // Whatever it is in scrolls to it with the next layout.
            self.reveal = Some(id);
            self.redraw = true;
        }
        let had_focus = interaction.focused.is_some();
        let had_capture = interaction.capture.is_some();
        keep(&mut interaction.focused, |i| i.focusable);
        if had_focus && interaction.focused.is_none() {
            interaction.focused = heir;
            keep(&mut interaction.focused, |i| i.focusable);
            let mut catchers = hits.iter().filter(|hit| hit.interest.catches_focus);
            let catcher = || catchers.next_back().map(|hit| hit.id);
            interaction.focused = interaction.focused.or_else(catcher);
            // Whoever goes by the ring has to see where it is now.
            if interaction.focus_visible && interaction.focused.is_some() {
                self.reveal = interaction.focused;
            }
            self.redraw = true;
        }
        keep(&mut interaction.ime_owner, |i| i.ime);
        let popup = self.lay_out_popup(root, &node, &mut next, resizing);
        // States are kept for what this layout visited, the pop-up's included.
        self.store.sweep();
        self.text.end_pass();
        let interaction = &mut self.interaction;
        let hits = &self.hits;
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
        self.update_hover();
        Laid { node, popup }
    }

    /// Lays out the open pop-up next to the widget that opened it, below it or, when there is
    /// more room there, above it, and inside the window across. The pop-up closes when that
    /// widget left, lost focus or no longer shows, or gives no pop-up; the window losing focus
    /// closes it as that happens.
    fn lay_out_popup<'r>(
        &mut self,
        root: &'r Element<'_, M>,
        node: &Node,
        next: &mut u32,
        resizing: bool,
    ) -> Option<(Element<'r, M>, Node)> {
        self.popup_rect = None;
        self.popup_hits = self.hits.len();
        let (owner, kind) = self.interaction.popup?;
        let anchor = self
            .hits
            .iter()
            .find(|h| h.id == owner && h.kind == kind)
            .map(|h| h.rect)
            .filter(|r| !r.is_empty());
        let element = match (anchor, self.orders.get(&owner)) {
            (Some(_), Some(&target)) if self.interaction.focused == Some(owner) => {
                let cx = OverlayCx {
                    target,
                    store: &self.store,
                };
                root.widget().overlay(&cx, node)
            }
            _ => None,
        };
        let (Some(anchor), Some(element)) = (anchor, element) else {
            self.interaction.popup = None;
            self.redraw = true;
            return None;
        };
        let scale = self.scale;
        let window = self.window();
        let logical = |v: i32| v as f32 / scale;
        let (width, height) = (logical(window.x1), logical(window.y1));
        let (top, bottom) = (logical(anchor.y0), logical(anchor.y1));
        let below = (height - bottom).max(0.0);
        let above = top.max(0.0);
        let limits = Limits::new(
            Size::new(logical(anchor.x1 - anchor.x0).min(width), 0.0),
            Size::new(width, below.max(above)),
        );
        // A pop-up turned down below leaves no state, or it would come back with the next one.
        self.store.record();
        let mut cx = LayoutCx {
            id: owner,
            kind,
            store: &mut self.store,
            text: &mut self.text,
            scale,
            reveal: None,
            is_focus_by_key: false,
            focused: None,
            resizing,
            relayout: false,
            focus: None,
            focus_taken: &mut self.focus_taken,
            has_jumped: false,
            tells: &mut self.tells,
        };
        let mut popup = cx.layout_child(owner.keyed(POPUP_KEY), &element, &limits);
        if cx.relayout {
            self.redraw = true;
        }
        let size = popup.size();
        // Judged on the pixels it would be drawn on: below, it ends where its bottom snaps.
        let fits_below = snap(bottom + size.height, scale) <= window.y1;
        let y = if fits_below || below >= above {
            bottom
        } else {
            top - size.height
        };
        let x = logical(anchor.x0).min(width - size.width).max(0.0);
        popup.finish(x, y, next, scale);
        let rect = snap_rect(popup.bounds, scale).intersect(&window);
        // A pop-up with no room to show, even a pixel, would take keys while unseen.
        if rect.is_empty() {
            self.store.forget_recorded();
            self.interaction.popup = None;
            self.redraw = true;
            return None;
        }
        self.store.keep_recorded();
        self.index(&popup, 0, window, None);
        // Focus stays with the widget that opened the pop-up: nothing in it takes focus or text.
        for hit in &mut self.hits[self.popup_hits..] {
            hit.interest.focusable = false;
            hit.interest.ime = false;
        }
        self.popup_rect = Some(rect);
        Some((element, popup))
    }

    /// Records the input-taking widgets with what of them is visible. A widget's children are
    /// limited to its own rectangle, as positional dispatch, which descends only into widgets
    /// under the pointer, limits them.
    fn index(&mut self, node: &Node, translate: i32, clip: IRect, mut heir: Option<Id>) {
        let rect = snap_rect(node.bounds, self.scale)
            .translate(0, -translate)
            .intersect(&clip);
        let inner = match node.clip {
            Some(c) => rect.intersect(&snap_rect(c, self.scale).translate(0, -translate)),
            None => rect,
        };
        // A node a widget made for itself, not through `layout_child`, has no id: it is part of
        // that widget and takes part in no input of its own.
        if let Some(id) = node.id {
            self.orders.insert(id, node.order.start);
            if node.has_interest() {
                self.hits.push(Hit {
                    id,
                    rect,
                    hover_from: if node.interest.hover_beside {
                        inner.x1
                    } else {
                        rect.x0
                    },
                    interest: node.interest,
                    kind: node.kind,
                    heir,
                });
            }
            if node.interest.inherits_focus {
                heir = Some(id);
            }
        }
        let translate = add_translation(translate, node.scroll);
        for child in &node.children {
            self.index(child, translate, inner, heir);
        }
    }

    /// The time, or what a test says it is.
    fn now(&self) -> Instant {
        self.clock.unwrap_or_else(Instant::now)
    }

    /// What the pointer can be on. Under an open pop-up, nothing is hovered. One closed since the last
    /// layout no longer hides anything, and its widgets are gone, though the hit list still holds them.
    fn above(&self) -> &[Hit] {
        match (self.interaction.popup, self.popup_rect) {
            (Some(_), Some(_)) => &self.hits[self.popup_hits..],
            // Nothing in it is there any more.
            _ => &self.hits[..self.popup_hits],
        }
    }

    /// Hover and cursor from the last layout's hit list.
    fn update_hover(&mut self) {
        // Nothing holds it any more, for whatever reason.
        if self.interaction.capture.is_none() && std::mem::take(&mut self.has_pointer_left) {
            self.pointer = None;
        }
        let within = self.pointer.and_then(|(x, y)| {
            let mut above = self.above().iter().rev();
            above.find(|h| h.interest.hover_within && contains(&h.rect, x, y))
        });
        let within = within.map(|h| h.id);
        if within != self.interaction.hovered_within {
            self.interaction.hovered_within = within;
            self.redraw = true;
        }
        let (hovered, cursor) = match self.pointer {
            Some((x, y)) => {
                let under = |h: &&Hit| contains(&h.rect, x, y);
                let hovered = hovered_in(self.above(), (x, y));
                let cursor = match self.interaction.capture {
                    Some(capture) => self.hits.iter().find(|h| h.id == capture),
                    None => self
                        .above()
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
        let focused = self.interaction.focused;
        // What has the focus counts also where Tab does not stop: it goes on from there.
        let stops: Vec<Id> = self
            .hits
            .iter()
            .filter(|h| h.interest.is_tab_stop() || (h.interest.focusable && Some(h.id) == focused))
            .map(|h| h.id)
            .collect();
        if stops.is_empty() {
            return;
        }
        let n = stops.len();
        let current = focused.and_then(|id| stops.iter().position(|&stop| stop == id));
        let next = match (current, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.focus(stops[next]);
    }

    /// Gives a widget focus, and shows it.
    fn focus(&mut self, id: Id) {
        self.interaction.focused = Some(id);
        self.interaction.focus_visible = true;
        self.interaction.are_keys_last = true;
        self.is_focus_by_key = true;
        self.reveal = Some(id);
        self.redraw = true;
    }

    /// The laid-out view as assistive technology sees it.
    fn access_tree(
        &self,
        root: &Element<'_, M>,
        laid: &Laid<'_, M>,
    ) -> (Tree, HashMap<NodeId, Id>) {
        let mut tree = Tree::new();
        // The frame covers the client area, where clients look for what is in it.
        if let Some(frame) = tree.get_mut(NodeId::WINDOW) {
            frame.bounds = to_window(self.window());
        }
        let mut aliases = HashMap::new();
        let mut cx = AccessCx {
            tree: &mut tree,
            parent: NodeId::WINDOW,
            store: &self.store,
            interaction: &self.interaction,
            scale: self.scale,
            translate: 0,
            clip: self.window(),
            names: false,
            aliases: &mut aliases,
        };
        root.widget().access(&mut cx, &laid.node);
        if let (Some((popup, node)), Some((owner, _))) = (&laid.popup, self.interaction.popup) {
            cx.parent = node_id(owner);
            popup.widget().access(&mut cx, node);
        }
        (tree, aliases)
    }

    /// Sends the event into the tree that holds `target`, or by position into the open pop-up,
    /// or the view when none is open.
    fn dispatch(
        &mut self,
        root: &Element<'_, M>,
        laid: &Laid<'_, M>,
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
        let (element, node) = match (&laid.popup, target) {
            (Some((popup, node)), Some(order)) if node.holds(order) => (popup, node),
            (Some((popup, node)), None) => (popup, node),
            _ => (root, &laid.node),
        };
        let mut messages = Vec::new();
        let window = self.window();
        let popup = self.interaction.popup;
        let now = self.now();
        let mut cx = EventCx {
            messages: &mut messages,
            store: &mut self.store,
            interaction: &mut self.interaction,
            scale: self.scale,
            pointer: self.route.at.or(self.pointer),
            route: &mut self.route,
            translate: 0,
            // What sticks out of the root is no more clickable than it is hoverable.
            clip: window.intersect(&snap_rect(node.bounds, self.scale)),
            target,
            wheel,
            redraw: false,
            now,
            clipboard: &mut self.clipboard,
            paste: &mut self.paste,
        };
        let status = if target.is_some() || cx.hit(node) {
            element.widget().event(&mut cx, node, event)
        } else {
            crate::Status::Ignored
        };
        self.redraw |= cx.redraw;
        if status.is_captured() {
            self.is_focus_by_key = self.is_key_last;
        }
        // Its owner may be scrolled out of view, when it opens by a key or by assistive technology.
        // What the pointer pressed is in view, and stays where it is.
        if let Some((owner, _)) = self.interaction.popup
            && self.interaction.popup != popup
            && !matches!(event, Event::PointerPressed { .. })
        {
            self.reveal = Some(owner);
        }
        (status, messages)
    }
}

/// How far a tip is from what it is about and from the edges of the window, and the room around its
/// text, in logical pixels.
const TIP_GAP: f32 = 6.0;
const TIP_PADDING: (f32, f32) = (8.0, 4.0);

/// Writes what `of` is, above it, or below it where there is no room above, or the other way round.
/// It is over everything else, and takes no input.
fn draw_tip(
    cx: &mut DrawCx<'_>,
    of: IRect,
    says: &str,
    is_below: bool,
    (width, height): (u32, u32),
) {
    let scale = cx.scale;
    let (width, height) = (width as f32 / scale, height as f32 / scale);
    let style = crate::TextStyle {
        size: 13.0,
        ..crate::TextStyle::default()
    };
    let most = width - 2.0 * (TIP_GAP + TIP_PADDING.0);
    if most <= 0.0 {
        return;
    }
    let paragraph = cx.text.paragraph(says, &style, scale, Some(most * scale));
    let text = paragraph.size();
    // Right-to-left text is at the right of the width that it was laid out for.
    let own = paragraph.layout().width();
    let paragraph = cx.text.paragraph(says, &style, scale, Some(own));
    let size = Size::new(
        text.width + 2.0 * TIP_PADDING.0,
        text.height + 2.0 * TIP_PADDING.1,
    );
    let logical = |v: i32| v as f32 / scale;
    let middle = (logical(of.x0) + logical(of.x1)) / 2.0;
    let last = (width - TIP_GAP - size.width).max(TIP_GAP);
    let x = (middle - size.width / 2.0).clamp(TIP_GAP, last);
    let above = logical(of.y0) - TIP_GAP - size.height;
    let below = logical(of.y1) + TIP_GAP;
    let last = height - size.height;
    let y = if above < 0.0 || is_below && below <= last {
        below.min(last)
    } else {
        above
    };
    let bounds = crate::Rect::new(x, y, size.width, size.height);
    let theme = *cx.theme;
    // The colors of the window the other way round, so that it is seen on whatever is below it.
    cx.fill_rounded(bounds, 5.0, theme.text);
    let at = crate::Point::new(x + TIP_PADDING.0, y + TIP_PADDING.1);
    cx.paragraph(&paragraph, at, theme.background);
}
