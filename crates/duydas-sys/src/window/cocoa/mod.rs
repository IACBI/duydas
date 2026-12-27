//! Cocoa backend: one `NSWindow` on the main thread, its view showing frames from `IOSurface`s.
//!
//! AppKit's calls into the view and the delegate queue events. They reach the handler from the
//! loop, and from an observer that runs before the run loop sleeps: AppKit's own loops, such as
//! the one that resizes the window, run inside the calls of ours.

mod access;
mod appkit;
mod drop;
mod files;
mod keys;
mod layout;
mod run_loop;
mod surface;
mod text;
mod view;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use self::appkit::*;
use self::files::NSOpenPanel;
use self::run_loop::{RunLoop, WakeTarget};
use self::surface::Surfaces;
use self::text::Text;
use self::view::{Delegate, View};
use super::{ColorScheme, Cursor, Error, Event, Frame, Handler, Notice, Rect, WindowOptions};
use crate::objc::{self, Pool, Selector, responds_to, sel};

/// The largest window side, in logical pixels.
const MAX_SIDE: u32 = 16_384;
/// How often a window nobody sees gets the frames it asks for.
const UNSEEN_FRAME: Duration = Duration::from_millis(250);

unsafe extern "C" {
    fn pthread_main_np() -> c_int;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> objc::RawId;
}

/// A handler with its concrete type erased, so it can live next to the window and be handed back
/// to the caller of `run`.
trait ErasedHandler {
    fn event(&mut self, cx: &mut super::Context, event: Event);
    fn into_any(self: Box<Self>) -> Box<dyn Any>;
}

impl<H: Handler + 'static> ErasedHandler for H {
    fn event(&mut self, cx: &mut super::Context, event: Event) {
        Handler::event(self, cx, event);
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

thread_local! {
    /// A `run` is active on this thread.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    /// The delegate of the app and its windows, once the app was set up.
    static DELEGATE: RefCell<Option<Delegate>> = const { RefCell::new(None) };
    /// The window, for the methods AppKit calls.
    static CURRENT: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
}

/// Runs `f` with the window, if there is one.
fn with<R>(f: impl FnOnce(&Inner) -> R) -> Option<R> {
    let inner = CURRENT
        .try_with(|current| current.borrow().clone())
        .ok()??;
    Some(f(&inner))
}

/// Ends the active run, however it ends.
struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(false));
    }
}

pub(crate) fn run<H: Handler + 'static>(options: &WindowOptions, handler: H) -> Result<H, Error> {
    // SAFETY: no preconditions.
    if unsafe { pthread_main_np() } == 0 {
        return Err(Error::NotMainThread);
    }
    if ACTIVE.with(|active| active.replace(true)) {
        return Err(Error::AlreadyRunning);
    }
    let _running = Running;
    let _pool = Pool::new();
    let delegate = launch()?;
    let inner = Rc::new(Inner::create(options, delegate, Box::new(handler))?);
    let handler = run_erased(&inner);
    let handler = handler
        .into_any()
        .downcast::<H>()
        .unwrap_or_else(|_| unreachable!("the handler passed in is handed back"));
    Ok(*handler)
}

/// Sets the app up, the first time, and returns its delegate.
fn launch() -> Result<Delegate, Error> {
    // Without a login session, as over SSH, AppKit ends the process instead of failing.
    // SAFETY: no preconditions.
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    // SAFETY: the function returns a reference for the caller, or null.
    if unsafe { objc::Id::owned(session) }.is_none() {
        return Err(os("CGSessionCopyCurrentDictionary", 0));
    }
    if let Some(delegate) = DELEGATE.with(|delegate| delegate.borrow().clone()) {
        return Ok(delegate);
    }
    view::register_classes();
    let app = NSApplication::shared();
    let delegate = Delegate::new();
    DELEGATE.with(|slot| *slot.borrow_mut() = Some(delegate.clone()));
    app.set_delegate(Some(&delegate));
    app.set_activation_policy(ACTIVATION_POLICY_REGULAR);
    // A held key repeats instead of offering accents, which need the text around the cursor.
    let defaults = NSMutableDictionary::new();
    defaults.set(
        &NSNumber::from_bool(false),
        &NSString::new("ApplePressAndHoldEnabled"),
    );
    NSUserDefaults::standard().register(&defaults);
    app.finish_launching();
    // The app does not keep its observers, and this one stays for good.
    std::mem::forget(delegate.clone());
    app.add_observer(&delegate, &NSString::new("effectiveAppearance"), 0, 0);
    Ok(delegate)
}

fn run_erased(inner: &Rc<Inner>) -> Box<dyn ErasedHandler> {
    CURRENT.with(|current| *current.borrow_mut() = Some(Rc::clone(inner)));
    inner.window.set_delegate(Some(&inner.delegate));
    inner.push(Event::ScaleFactorChanged {
        scale: inner.scale.get() as f32,
    });
    let (width, height) = inner.size.get();
    inner.push(Event::Resized { width, height });
    inner.update_color_scheme();
    inner.run_loop();
    inner.teardown();
    if let Some(payload) = inner.panic.take() {
        panic::resume_unwind(payload);
    }
    let handler = inner.handler.take();
    handler.unwrap_or_else(|| unreachable!("the handler is back after every event"))
}

fn os(call: &'static str, code: u32) -> Error {
    Error::Os { call, code }
}

extern "C" fn woken(_info: *mut c_void) {
    with(|inner| {
        let _pool = Pool::new();
        inner.run_loop.target().delivered();
        inner.push(Event::Wake);
        inner.handled();
    });
}

extern "C" fn waiting(_observer: *mut c_void, _activity: usize, _info: *mut c_void) {
    with(|inner| {
        let _pool = Pool::new();
        inner.before_waiting();
    });
}

/// Waking up is all the timer is for: the observer runs before the loop sleeps again.
extern "C" fn fired(_timer: *mut c_void, _info: *mut c_void) {
    with(|inner| inner.timer.set(None));
}

struct Inner {
    app: NSApplication,
    window: NSWindow,
    view: View,
    layer: CALayer,
    delegate: Delegate,
    run_loop: RunLoop,
    handler: RefCell<Option<Box<dyn ErasedHandler>>>,
    queue: RefCell<VecDeque<Event>>,
    /// The handler runs, further up the stack.
    dispatching: Cell<bool>,
    /// Files can be dropped on the view.
    takes_files: Cell<bool>,
    exiting: Cell<bool>,
    panic: RefCell<Option<Box<dyn Any + Send>>>,
    /// Client area in physical pixels.
    size: Cell<(u32, u32)>,
    scale: Cell<f64>,
    /// The window should be visible.
    visible: Cell<bool>,
    /// The window is ordered in: it was visible and had its first frame.
    shown: Cell<bool>,
    redraw: Cell<bool>,
    /// The next frame must present the whole window.
    exposed: Cell<bool>,
    last_frame: Cell<Option<Instant>>,
    /// A due frame already waited once for what arrived meanwhile.
    frame_waited: Cell<bool>,
    /// When the timer goes off.
    timer: Cell<Option<Instant>>,
    surfaces: RefCell<Surfaces>,
    cursor: Cell<Cursor>,
    text: Text,
    pointer_inside: Cell<bool>,
    /// Held mouse buttons, one bit per [`super::PointerButton`].
    buttons: Cell<u8>,
    /// The left button was pressed with Control: it counts as the right one.
    control_click: Cell<bool>,
    /// The preference the handler was last told.
    color_scheme: Cell<Option<ColorScheme>>,
    /// What screen readers see.
    access: access::Bridge,
    /// The dialog in which the user chooses files, while it is open.
    panel: RefCell<Option<NSOpenPanel>>,
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inner")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

impl Inner {
    fn create(
        options: &WindowOptions,
        delegate: Delegate,
        handler: Box<dyn ErasedHandler>,
    ) -> Result<Self, Error> {
        let run_loop = RunLoop::new(woken, waiting, fired).ok_or(os("CFRunLoopSourceCreate", 0))?;
        let side = |v: u32| f64::from(v.clamp(1, MAX_SIDE));
        let frame = NSRect {
            origin: NSPoint::default(),
            size: NSSize {
                width: side(options.size.0),
                height: side(options.size.1),
            },
        };
        let window = NSWindow::with_content_rect(frame, WINDOW_STYLE, BACKING_BUFFERED, false);
        window.set_released_when_closed(false);
        window.set_restorable(false);
        window.set_tabbing_mode(TABBING_DISALLOWED);
        window.set_title(&NSString::new(&options.title));
        if let Some((width, height)) = options.min_size {
            window.set_content_min_size(NSSize {
                width: side(width),
                height: side(height),
            });
        }
        set_dark_title_bar(&window, options.dark_title_bar);
        let view = View::with_frame(frame);
        let layer = CALayer::new();
        layer.set_opaque(true);
        // The layer first: then the view shows this one instead of making its own.
        view.set_layer(&layer);
        view.set_wants_layer(true);
        view.add_tracking_area(&NSTrackingArea::with_rect(
            NSRect::default(),
            TRACKING,
            &view,
            None,
        ));
        window.set_content_view(Some(&view));
        window.make_first_responder(Some(&view));
        window.center();
        let inner = Self {
            app: NSApplication::shared(),
            window,
            view,
            layer,
            delegate,
            run_loop,
            handler: RefCell::new(Some(handler)),
            queue: RefCell::new(VecDeque::new()),
            dispatching: Cell::new(false),
            takes_files: Cell::new(false),
            exiting: Cell::new(false),
            panic: RefCell::new(None),
            size: Cell::new((0, 0)),
            scale: Cell::new(0.0),
            visible: Cell::new(options.visible),
            shown: Cell::new(false),
            redraw: Cell::new(false),
            exposed: Cell::new(false),
            last_frame: Cell::new(None),
            frame_waited: Cell::new(false),
            timer: Cell::new(None),
            surfaces: RefCell::new(Surfaces::default()),
            cursor: Cell::new(Cursor::Default),
            text: Text::default(),
            pointer_inside: Cell::new(false),
            buttons: Cell::new(0),
            control_click: Cell::new(false),
            color_scheme: Cell::new(None),
            access: access::Bridge::default(),
            panel: RefCell::new(None),
        };
        inner.measure();
        Ok(inner)
    }

    fn push(&self, event: Event) {
        if self.exiting.get() {
            return;
        }
        let mut queue = self.queue.borrow_mut();
        // Live resizing produces bursts of sizes; only the latest matters.
        if let (Event::Resized { .. }, Some(Event::Resized { .. })) = (&event, queue.back()) {
            queue.pop_back();
        }
        queue.push_back(event);
    }

    /// The app's appearance is the system's: only the window has one of its own.
    fn update_color_scheme(&self) {
        let dark = dark_aqua();
        let names = NSArray::of_string(&aqua()).adding(&dark);
        let best = self.app.effective_appearance().best_match(&names);
        let scheme = best.map(|name| {
            if name.text() == dark.text() {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            }
        });
        if self.color_scheme.replace(scheme) != scheme {
            self.push(Event::ColorSchemeChanged(scheme));
        }
    }

    fn extend(&self, events: Vec<Event>) {
        for event in events {
            self.push(event);
        }
    }

    /// Delivers queued events, unless a delivery is already running further up the stack or a
    /// key press waits for the input method's answer.
    fn pump(&self) {
        if self.dispatching.get() || self.text.holding() {
            return;
        }
        let Some(current) = CURRENT.with(|current| current.borrow().clone()) else {
            return;
        };
        let mut cx = super::Context::new(Context { inner: current });
        self.dispatching.set(true);
        while !self.exiting.get() {
            let Some(event) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            let Some(mut handler) = self.handler.take() else {
                break;
            };
            let result = panic::catch_unwind(AssertUnwindSafe(|| handler.event(&mut cx, event)));
            *self.handler.borrow_mut() = Some(handler);
            if let Err(payload) = result {
                // Exiting stops the loop, so there is no second one to lose.
                *self.panic.borrow_mut() = Some(payload);
                self.exit();
            }
        }
        self.dispatching.set(false);
    }

    /// Something was handled. A due frame waits for what else arrived, but once, or a stream of
    /// events or wakes would hold it back for good.
    fn handled(&self) {
        self.pump();
        if self.frame_due() && self.frame_waited.replace(true) {
            self.frame();
        }
    }

    /// Nothing else is left to handle.
    fn before_waiting(&self) {
        self.pump();
        if self.frame_due() {
            self.frame();
        }
        self.set_timer();
    }

    fn run_loop(&self) {
        let mode = default_run_loop_mode();
        let forever = NSDate::distant_future();
        self.handled();
        while !self.exiting.get() {
            let _pool = Pool::new();
            if let Some(event) = self.app.next_event(ANY_EVENT, &forever, &mode, true) {
                if self.exiting.get() {
                    break;
                }
                // AppKit keeps the release of a key pressed with Command to itself.
                if event.kind() == KEY_UP
                    && event.flags() & COMMAND != 0
                    && let Some(window) = self.app.key_window()
                {
                    window.send_event(&event);
                } else {
                    self.app.send_event(&event);
                }
            }
            self.handled();
        }
    }

    /// How long a frame stays on screen before the next.
    fn frame_time(&self) -> Duration {
        if self.shown.get() && self.window.occlusion_state() & OCCLUSION_VISIBLE == 0 {
            return UNSEEN_FRAME;
        }
        let rate = self
            .window
            .screen()
            // macOS 12.
            .filter(|screen| responds_to(screen, sel!(c"maximumFramesPerSecond")))
            .and_then(|screen| u32::try_from(screen.max_frames_per_second()).ok())
            .map_or(60, |rate| rate.clamp(30, 240));
        Duration::from_secs(1) / rate
    }

    /// When the next frame may be drawn, if one is due and nothing is in its way.
    fn frame_at(&self) -> Option<Instant> {
        if self.exiting.get() || self.dispatching.get() || self.text.holding() {
            return None;
        }
        // A resized window must not stretch its last frame, nor a new one wait to appear.
        let urgent = self.exposed.get() || (self.visible.get() && !self.shown.get());
        match self.last_frame.get() {
            Some(last) if !urgent => self.redraw.get().then(|| last + self.frame_time()),
            _ => (urgent || self.redraw.get()).then(Instant::now),
        }
    }

    fn frame_due(&self) -> bool {
        self.frame_at().is_some_and(|at| at <= Instant::now())
    }

    fn frame(&self) {
        self.frame_waited.set(false);
        self.redraw.set(false);
        self.last_frame.set(Some(Instant::now()));
        let exposed = self.exposed.replace(false) || !self.shown.get();
        let (width, height) = self.size.get();
        self.push(Event::RedrawRequested {
            exposed: exposed.then_some(Rect {
                x: 0,
                y: 0,
                width,
                height,
            }),
        });
        self.pump();
        // Made visible, but the frame presented nothing: the window still appears.
        self.show();
        self.pump();
    }

    /// Makes the run loop wake up for the requested frame.
    fn set_timer(&self) {
        let at = self.frame_at();
        if self.timer.get() != at {
            self.timer.set(at);
            let wait = at.map(|at| at.saturating_duration_since(Instant::now()));
            self.run_loop.fire_after(wait);
        }
    }

    /// Orders the window in, if it should be visible and is not.
    fn show(&self) {
        if !self.visible.get() || self.exiting.get() || self.shown.replace(true) {
            return;
        }
        // The frame reaches the window server before the window does.
        CATransaction::flush();
        self.window.make_key_and_order_front(None);
        self.app.activate(true);
    }

    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) == visible {
            return;
        }
        if visible {
            // It appears with its next frame.
            return;
        }
        if self.shown.replace(false) {
            self.window.order_out(None);
        }
        self.release_buttons();
        self.pointer_left();
    }

    /// Reads the size and the scale. Returns whether each changed.
    fn measure(&self) -> (bool, bool) {
        let scale = self.window.scale();
        let bounds = self.view.bounds().size;
        let side = |v: f64| (v * scale).round().clamp(0.0, f64::from(u32::MAX)) as u32;
        let size = (side(bounds.width), side(bounds.height));
        let rescaled = self.scale.replace(scale) != scale;
        if rescaled {
            without_animation(|| self.layer.set_contents_scale(scale));
        }
        (self.size.replace(size) != size, rescaled)
    }

    fn update_geometry(&self) {
        let (resized, rescaled) = self.measure();
        if rescaled {
            self.push(Event::ScaleFactorChanged {
                scale: self.scale.get() as f32,
            });
        }
        if resized {
            let (width, height) = self.size.get();
            self.push(Event::Resized { width, height });
        }
        if resized || rescaled {
            self.exposed.set(true);
        }
    }

    fn present(&self, frame: Frame<'_>, damage: &[Rect]) -> Result<(), Error> {
        if !self.visible.get() || self.exiting.get() {
            // A hidden window shows nothing; its first frame after showing presents it all.
            return Ok(());
        }
        let size = self.size.get();
        let (width, height) = (size.0.min(frame.width()), size.1.min(frame.height()));
        if damage.iter().all(|rect| rect.clip(width, height).is_none()) {
            return Ok(());
        }
        let surface = self
            .surfaces
            .borrow_mut()
            .write(frame, damage, size)
            .map_err(|(call, code)| os(call, code))?;
        without_animation(|| self.layer.set_contents(&surface));
        self.show();
        Ok(())
    }

    fn set_cursor(&self, cursor: Cursor) {
        if self.cursor.replace(cursor) != cursor {
            self.window.invalidate_cursor_rects(&self.view);
        }
    }

    fn exit(&self) {
        if self.exiting.replace(true) {
            return;
        }
        self.queue.borrow_mut().clear();
        // The loop may be waiting for an event further up the stack.
        let origin = NSPoint::default();
        if let Some(event) = NSEvent::other(APPLICATION_DEFINED, origin, 0, 0.0, 0, None, 0, 0, 0) {
            self.app.post_event(&event, true);
        }
    }

    /// Only apps in a bundle can show notifications. The icon in the Dock is there without one.
    fn notify(&self, notice: Option<&Notice>) {
        let count = notice.map(|notice| NSString::new(&notice.count.to_string()));
        self.app.dock_tile().set_badge_label(count.as_ref());
        if notice.is_some_and(|notice| !notice.is_quiet) {
            // Does nothing while the app is in front.
            self.app.request_user_attention(INFORMATIONAL_REQUEST);
        }
    }

    fn teardown(&self) {
        self.close_access();
        self.notify(None);
        self.close_panel();
        CURRENT.with(|current| current.take());
        self.set_secret_input(false);
        self.window.set_delegate(None);
        self.window.close();
        // AppKit may keep the window for a while, but not for input.
        self.window.set_content_view(None);
    }
}

/// Changes a layer at once. Otherwise the old frame would fade into the new one.
fn without_animation(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::set_disable_actions(true);
    change();
    CATransaction::commit();
}

fn set_dark_title_bar(window: &NSWindow, dark: bool) {
    let name = if dark { dark_aqua() } else { aqua() };
    window.set_appearance(NSAppearance::named(&name).as_ref());
}

fn system_cursor(cursor: Cursor) -> NSCursor {
    match cursor {
        // The system shows its own busy cursor when an app does not answer.
        Cursor::Default | Cursor::Wait => NSCursor::arrow(),
        Cursor::Text => NSCursor::i_beam(),
        Cursor::Pointer => NSCursor::pointing_hand(),
        Cursor::ResizeHorizontal => NSCursor::resize_left_right(),
        Cursor::ResizeVertical => NSCursor::resize_up_down(),
        Cursor::NotAllowed => NSCursor::operation_not_allowed(),
    }
}

/// The window, from inside the handler.
#[derive(Debug)]
pub(crate) struct Context {
    inner: Rc<Inner>,
}

impl Context {
    pub(crate) fn size(&self) -> (u32, u32) {
        self.inner.size.get()
    }

    pub(crate) fn scale_factor(&self) -> f32 {
        self.inner.scale.get() as f32
    }

    pub(crate) fn request_redraw(&mut self) {
        self.inner.redraw.set(true);
    }

    pub(crate) fn present(&mut self, frame: Frame<'_>, damage: &[Rect]) -> Result<(), Error> {
        self.inner.present(frame, damage)
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        self.inner.set_visible(visible);
    }

    pub(crate) fn set_title(&mut self, title: &str) {
        self.inner.window.set_title(&NSString::new(title));
    }

    pub(crate) fn set_dark_title_bar(&mut self, dark: bool) {
        set_dark_title_bar(&self.inner.window, dark);
    }

    pub(crate) fn set_access_tree(&mut self, tree: crate::access::Tree) {
        self.inner.set_access_tree(tree);
    }

    pub(crate) fn announce(&mut self, text: &str) {
        self.inner.announce(text);
    }

    pub(crate) fn set_cursor(&mut self, cursor: Cursor) {
        self.inner.set_cursor(cursor);
    }

    pub(crate) fn set_ime_allowed(&mut self, allowed: bool) {
        self.inner.set_ime_allowed(allowed);
    }

    pub(crate) fn set_secret_input(&mut self, secret: bool) {
        self.inner.set_secret_input(secret);
    }

    pub(crate) fn set_ime_cursor_area(&mut self, area: Rect) {
        self.inner.set_ime_cursor_area(area);
    }

    pub(crate) fn clipboard_text(&mut self) -> Option<String> {
        let text = NSPasteboard::general().string(&pasteboard_type_string())?;
        Some(text.text())
    }

    pub(crate) fn set_clipboard_text(&mut self, text: &str) -> Result<(), Error> {
        let pasteboard = NSPasteboard::general();
        pasteboard.clear();
        if pasteboard.set_string(&NSString::new(text), &pasteboard_type_string()) {
            Ok(())
        } else {
            Err(os("setString:forType:", 0))
        }
    }

    pub(crate) fn take_files(&mut self, take: bool) {
        self.inner.take_files(take);
    }

    pub(crate) fn notify(&mut self, notice: Option<&Notice>) {
        self.inner.notify(notice);
    }

    pub(crate) fn choose_files(&mut self, title: &str) {
        self.inner.choose_files(title);
    }

    pub(crate) fn proxy(&self) -> Proxy {
        Proxy {
            target: Arc::clone(self.inner.run_loop.target()),
        }
    }

    pub(crate) fn exit(&mut self) {
        self.inner.exit();
    }
}

/// Wakes the loop from any thread.
#[derive(Debug, Clone)]
pub(crate) struct Proxy {
    target: Arc<WakeTarget>,
}

impl Proxy {
    pub(crate) fn wake(&self) -> bool {
        self.target.wake()
    }
}
