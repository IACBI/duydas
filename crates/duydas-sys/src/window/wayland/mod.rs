//! Wayland backend (ADR 0036): one `xdg_toplevel` on a connection the backend speaks itself
//! ([`wire`]), a loop that blocks in `poll` on the socket and a wake pipe, and translation of
//! Wayland events into [`Event`]s, one at a time, delivered from a queue so the handler is
//! never re-entered.

mod clipboard;
mod cursor;
mod decor;
mod drop;
mod ime;
mod input;
mod present;
mod protocol;
mod sys;
#[cfg(test)]
mod tests;
mod wire;
mod xkb;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_int;
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use self::clipboard::Clipboard;
use self::cursor::Cursors;
use self::decor::{Capabilities, Decor, States};
use self::ime::TextInput;
use self::input::{Keyboard, Pointer};
use self::present::{Buffers, Written};
use self::protocol::*;
use self::wire::{Arg, Connection, DISPLAY};
use super::atspi::Bridge;
use super::chooser::Chooser;
use super::damage::union;
use super::notices::Notices;
use super::portal::Watcher;
use super::{Cursor, Error, Event, Frame, Handler, ImeEvent, Notice, Rect, WindowOptions};

/// Wayland events translated before wakes and frames are looked at again.
const MAX_BATCH: u32 = 64;
/// Reads from the socket before what they brought is translated.
const MAX_READS: u32 = 16;
/// How long a requested frame waits for a compositor that does not show the window.
const UNSEEN_FRAME: Duration = Duration::from_millis(250);
/// How long startup waits for the compositor to answer.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
/// The app id, as X11's `WM_CLASS` names the window.
const APP_ID: &str = "duydas";
/// The largest window side, in logical pixels.
const MAX_SIDE: u32 = 16_384;
/// The longest title sent: a request may not exceed the wire limit.
const MAX_TITLE: usize = 2048;

/// The highest version of each global the backend implements.
const COMPOSITOR_VERSION: u32 = 6;
const SEAT_VERSION: u32 = 9;
const OUTPUT_VERSION: u32 = 4;
const WM_BASE_VERSION: u32 = 6;
const DATA_DEVICE_MANAGER_VERSION: u32 = 3;

/// A handler with its concrete type erased, handed back to the caller of `run`.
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
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Marks the thread as running a window until dropped.
struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(false));
    }
}

fn os(call: &'static str, code: u32) -> Error {
    Error::Os { call, code }
}

/// Runs a window on Wayland. On an error before the window exists, the handler comes back
/// with it, so another backend can run it.
#[allow(
    clippy::type_complexity,
    reason = "the handler travels back with the error"
)]
pub(crate) fn run<H: Handler + 'static>(
    options: &WindowOptions,
    handler: H,
) -> Result<H, (Option<H>, Error)> {
    if ACTIVE.with(|active| active.replace(true)) {
        return Err((None, Error::AlreadyRunning));
    }
    let _running = Running;
    let inner = match Inner::create(options) {
        Ok(inner) => Rc::new(inner),
        Err(error) => return Err((Some(handler), error)),
    };
    let handler = run_erased(&inner, Box::new(handler)).map_err(|error| (None, error))?;
    let handler = handler
        .into_any()
        .downcast::<H>()
        .unwrap_or_else(|_| unreachable!("the handler passed in is handed back"));
    Ok(*handler)
}

fn run_erased(
    inner: &Rc<Inner>,
    mut handler: Box<dyn ErasedHandler>,
) -> Result<Box<dyn ErasedHandler>, Error> {
    let mut cx = super::Context::new(super::imp::Context::Wayland(Context {
        inner: Rc::clone(inner),
    }));
    let panic = inner.run_loop(&mut cx, &mut handler);
    drop(cx);
    let failure = inner.conn.borrow().failure();
    let exited = inner.exiting.get();
    inner.teardown();
    if let Some(payload) = panic {
        panic::resume_unwind(payload);
    }
    match failure {
        // The compositor ended the connection: the window is gone.
        Some(failure) if !exited => Err(os(failure.call, failure.code)),
        _ => Ok(handler),
    }
}

/// The globals the window uses: object ids, 0 when the compositor lacks one.
#[derive(Debug, Default, Clone, Copy)]
struct Globals {
    compositor: u32,
    shm: u32,
    wm_base: u32,
    seat: u32,
    seat_name: u32,
    data_device_manager: u32,
    decoration_manager: u32,
    subcompositor: u32,
    viewporter: u32,
    fractional_scale_manager: u32,
    cursor_shape_manager: u32,
    activation: u32,
    text_input_manager: u32,
}

/// An output the compositor announced: its registry name and integer scale.
#[derive(Debug, Clone, Copy)]
struct Output {
    name: u32,
    scale: i32,
    pending_scale: i32,
}

/// The `xdg_surface` role objects, made again each time the window is shown after hiding.
#[derive(Debug, Clone, Copy)]
struct Role {
    xdg_surface: u32,
    toplevel: u32,
    decoration: u32,
}

/// What `xdg_toplevel.configure` said, applied at `xdg_surface.configure`.
#[derive(Debug, Default, Clone, Copy)]
struct Configure {
    size: (i32, i32),
    states: States,
}

/// What wakes the loop from other threads.
#[derive(Debug, Default)]
struct WakeTarget {
    state: Mutex<WakeState>,
}

#[derive(Debug, Default)]
struct WakeState {
    /// The pipe's write end, until teardown.
    fd: Option<UnixStream>,
    /// A wake is in the pipe, not yet delivered.
    pending: bool,
}

#[derive(Debug)]
struct Inner {
    conn: RefCell<Connection>,
    registry: u32,
    globals: Cell<Globals>,
    outputs: RefCell<HashMap<u32, Output>>,
    /// The outputs the surface is on.
    entered: RefCell<Vec<u32>>,
    surface: u32,
    viewport: u32,
    fractional: u32,
    role: Cell<Option<Role>>,
    configure: Cell<Configure>,
    /// The role has had its first configure, so buffers may be attached.
    configured: Cell<bool>,
    /// A frame written before the role was configured, committed once it is.
    pending_commit: Cell<Option<(Written, bool)>>,
    /// The sync callback a startup round trip waits for.
    sync: Cell<Option<u32>>,
    title: RefCell<String>,
    min_size: Option<(u32, u32)>,
    /// Logical size, as the compositor configures it.
    logical: Cell<(u32, u32)>,
    /// The logical size while neither maximized, fullscreen nor tiled, to return to.
    floating: Cell<(u32, u32)>,
    /// Physical size: logical times the scale.
    size: Cell<(u32, u32)>,
    scale: Cell<f32>,
    /// The fractional scale in units of 1/120, when the compositor reports one.
    scale120: Cell<Option<u32>>,
    /// The integer scale the compositor prefers (`wl_surface` version 6).
    preferred_buffer_scale: Cell<Option<i32>>,
    /// What the last commit told the compositor: the viewport's destination or buffer scale.
    committed_logical: Cell<(u32, u32)>,
    committed_buffer_scale: Cell<i32>,
    visible: Cell<bool>,
    /// The surface shows a buffer.
    mapped: Cell<bool>,
    /// Shown, waiting for its first frame.
    map_pending: Cell<bool>,
    redraw: Cell<bool>,
    /// When the handler got its last frame, or the compositor was last asked for a callback.
    paced_from: Cell<Option<Instant>>,
    exposed: Cell<Option<Rect>>,
    /// The frame callback of the last commit, until the compositor says it was shown.
    frame_pending: Cell<Option<u32>>,
    buffers: RefCell<Buffers>,
    queue: RefCell<VecDeque<Event>>,
    exiting: Cell<bool>,
    keyboard: RefCell<Keyboard>,
    pointer: RefCell<Pointer>,
    touch: RefCell<input::Touch>,
    cursor: Cell<Cursor>,
    cursors: RefCell<Cursors>,
    text_input: RefCell<TextInput>,
    clipboard: RefCell<Clipboard>,
    /// The serial of the latest key, button or keyboard focus event: setting the clipboard
    /// needs one.
    input_serial: Cell<u32>,
    /// Events read while the clipboard was read, for the loop, in order.
    deferred: RefCell<VecDeque<wire::Event>>,
    /// Client-side decorations: drawn while the last configure said so, or when the
    /// compositor has no decoration manager.
    csd: Cell<bool>,
    pending_csd: Cell<bool>,
    decor: RefCell<Option<Decor>>,
    dark_title_bar: Cell<bool>,
    states: Cell<States>,
    capabilities: Cell<Capabilities>,
    /// The window geometry and minimum size last sent.
    geometry: Cell<Option<(i32, i32, i32, i32)>>,
    min_sent: Cell<Option<(i32, i32)>>,
    xkb: xkb::Context,
    wake: Arc<WakeTarget>,
    wake_read: UnixStream,
    /// The desktop's preference for light or dark.
    portal: Watcher,
    /// The dialog in which the user chooses files, while it is open.
    chooser: RefCell<Option<Chooser>>,
    notices: Notices,
    /// What screen readers see of the window: in window coordinates, which is all Wayland tells.
    access: Bridge,
}

impl Inner {
    fn create(options: &WindowOptions) -> Result<Self, Error> {
        let x = xkb::xkb().ok_or(os("dlopen(libxkbcommon.so.0)", 0))?;
        let xkb = xkb::Context::new(x).ok_or(os("xkb_context_new", 0))?;
        let mut conn = Connection::connect().ok_or(os("wayland: connect", 0))?;
        let registry = conn.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
        let pipe = || {
            let (read, write) = UnixStream::pair()?;
            read.set_nonblocking(true)?;
            write.set_nonblocking(true)?;
            Ok((read, write))
        };
        let (wake_read, wake_write) = pipe().map_err(|e: std::io::Error| {
            let code = e.raw_os_error().and_then(|c| u32::try_from(c).ok());
            os("socketpair", code.unwrap_or(0))
        })?;
        let wake = Arc::new(WakeTarget::default());
        wake.state.lock().unwrap_or_else(PoisonError::into_inner).fd = Some(wake_write);
        let proxy = Proxy {
            target: Arc::clone(&wake),
        };
        let portal = Watcher::start({
            let proxy = proxy.clone();
            move || proxy.nudge()
        });
        let notices = Notices::start(&options.title, {
            let proxy = proxy.clone();
            move || proxy.nudge()
        });
        let access = Bridge::start(move || proxy.nudge());
        access.set_title(&options.title);
        let side = |v: u32| v.clamp(1, MAX_SIDE);
        let size = (side(options.size.0), side(options.size.1));
        let inner = Self {
            conn: RefCell::new(conn),
            registry,
            globals: Cell::new(Globals::default()),
            outputs: RefCell::new(HashMap::new()),
            entered: RefCell::new(Vec::new()),
            surface: 0,
            viewport: 0,
            fractional: 0,
            role: Cell::new(None),
            configure: Cell::new(Configure::default()),
            configured: Cell::new(false),
            pending_commit: Cell::new(None),
            sync: Cell::new(None),
            title: RefCell::new(truncate(&options.title)),
            min_size: options
                .min_size
                .map(|(w, h)| (w.min(MAX_SIDE), h.min(MAX_SIDE))),
            logical: Cell::new(size),
            floating: Cell::new(size),
            size: Cell::new(size),
            scale: Cell::new(1.0),
            scale120: Cell::new(None),
            preferred_buffer_scale: Cell::new(None),
            committed_logical: Cell::new((0, 0)),
            committed_buffer_scale: Cell::new(1),
            visible: Cell::new(options.visible),
            mapped: Cell::new(false),
            map_pending: Cell::new(options.visible),
            redraw: Cell::new(options.visible),
            paced_from: Cell::new(None),
            exposed: Cell::new(None),
            frame_pending: Cell::new(None),
            buffers: RefCell::new(Buffers::default()),
            queue: RefCell::new(VecDeque::new()),
            exiting: Cell::new(false),
            keyboard: RefCell::new(Keyboard::default()),
            pointer: RefCell::new(Pointer::default()),
            touch: RefCell::default(),
            cursor: Cell::new(Cursor::Default),
            cursors: RefCell::new(Cursors::default()),
            text_input: RefCell::new(TextInput::new()),
            clipboard: RefCell::new(Clipboard::default()),
            input_serial: Cell::new(0),
            deferred: RefCell::new(VecDeque::new()),
            csd: Cell::new(false),
            pending_csd: Cell::new(false),
            decor: RefCell::new(None),
            dark_title_bar: Cell::new(options.dark_title_bar),
            states: Cell::new(States::default()),
            capabilities: Cell::new(Capabilities::default()),
            geometry: Cell::new(None),
            min_sent: Cell::new(None),
            xkb,
            wake,
            wake_read,
            portal,
            chooser: RefCell::new(None),
            notices,
            access,
        };
        // Globals, then what binding them made the compositor send (seat capabilities,
        // output scales).
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        inner.sync_until(deadline)?;
        inner.sync_until(deadline)?;
        let globals = inner.globals.get();
        if globals.compositor == 0 || globals.shm == 0 || globals.wm_base == 0 {
            return Err(os(
                "wayland: wl_compositor, wl_shm or xdg_wm_base missing",
                0,
            ));
        }
        let inner = inner.with_surface();
        inner.create_text_input();
        inner.create_data_device();
        // The role waits configured while hidden, so showing the window needs no round trip.
        inner.create_role();
        inner.sync_until(deadline)?;
        inner.wait_until(deadline, || inner.configured.get())?;
        inner.update_scale(false);
        // The handler hears of the size and scale once, as they are now.
        inner.queue.borrow_mut().retain(|event| {
            !matches!(
                event,
                Event::ScaleFactorChanged { .. } | Event::Resized { .. }
            )
        });
        inner.exposed.set(None);
        let scale = inner.scale.get();
        inner.push(Event::ScaleFactorChanged { scale });
        let (width, height) = inner.size.get();
        inner.push(Event::Resized { width, height });
        if let Some(scheme) = inner.portal.first() {
            inner.push(Event::ColorSchemeChanged(Some(scheme)));
        }
        Ok(inner)
    }

    /// Makes the surface and its scaling objects.
    fn with_surface(mut self) -> Self {
        let globals = self.globals.get();
        let mut conn = self.conn.borrow_mut();
        let surface = conn.request(
            globals.compositor,
            wl_compositor::CREATE_SURFACE,
            [Arg::New],
        );
        if globals.viewporter != 0 && globals.fractional_scale_manager != 0 {
            let viewport = conn.request(
                globals.viewporter,
                wp_viewporter::GET_VIEWPORT,
                [Arg::New, Arg::Object(surface)],
            );
            let fractional = conn.request(
                globals.fractional_scale_manager,
                wp_fractional_scale_manager_v1::GET_FRACTIONAL_SCALE,
                [Arg::New, Arg::Object(surface)],
            );
            drop(conn);
            self.viewport = viewport;
            self.fractional = fractional;
        } else {
            drop(conn);
        }
        self.surface = surface;
        self
    }

    /// The next Wayland event: those read while the clipboard was read first.
    fn next_event(&self) -> Option<wire::Event> {
        let deferred = self.deferred.borrow_mut().pop_front();
        deferred.or_else(|| self.conn.borrow_mut().next_event())
    }

    fn request<const N: usize>(&self, object: u32, opcode: u16, args: [Arg<'_>; N]) -> u32 {
        self.conn.borrow_mut().request(object, opcode, args)
    }

    fn push(&self, event: Event) {
        // What the bridge must know as soon as the handler does.
        match event {
            Event::Ime(ImeEvent::Start) => self.access.set_composing(true),
            Event::Ime(ImeEvent::End) => self.access.set_composing(false),
            Event::Focused(focused) => self.access.set_focused(focused),
            _ => {}
        }
        self.queue.borrow_mut().push_back(event);
    }

    /// Sends `wl_display.sync` and handles events until the compositor answers it.
    #[cfg(test)]
    fn roundtrip(&self) -> Result<(), Error> {
        self.sync_until(Instant::now() + STARTUP_TIMEOUT)
    }

    fn sync_until(&self, deadline: Instant) -> Result<(), Error> {
        let callback = self.request(DISPLAY, wl_display::SYNC, [Arg::New]);
        self.sync.set(Some(callback));
        self.wait_until(deadline, || self.sync.get().is_none())
    }

    /// Handles Wayland events until `done`.
    fn wait_until(&self, deadline: Instant, done: impl Fn() -> bool) -> Result<(), Error> {
        while !done() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(os("wayland: the compositor did not answer", 0));
            }
            let event = self.next_event();
            if let Some(event) = event {
                self.handle(event);
                continue;
            }
            if let Some(failure) = self.conn.borrow().failure() {
                return Err(os(failure.call, failure.code));
            }
            self.conn.borrow_mut().flush();
            self.poll(Some(left), false);
        }
        Ok(())
    }

    /// Makes the `xdg_toplevel` and asks for its first configure (a commit without a buffer).
    fn create_role(&self) {
        let globals = self.globals.get();
        let xdg_surface = self.request(
            globals.wm_base,
            xdg_wm_base::GET_XDG_SURFACE,
            [Arg::New, Arg::Object(self.surface)],
        );
        let toplevel = self.request(xdg_surface, xdg_surface::GET_TOPLEVEL, [Arg::New]);
        self.request(
            toplevel,
            xdg_toplevel::SET_TITLE,
            [Arg::Str(Some(&self.title.borrow()))],
        );
        self.request(toplevel, xdg_toplevel::SET_APP_ID, [Arg::Str(Some(APP_ID))]);
        if let Some(min) = self.min_size {
            let (w, h) = (to_i32(min.0), to_i32(min.1));
            self.request(
                toplevel,
                xdg_toplevel::SET_MIN_SIZE,
                [Arg::Int(w), Arg::Int(h)],
            );
        }
        let mut decoration = 0;
        // Without a decoration manager, the window draws its own until told otherwise.
        self.pending_csd.set(globals.decoration_manager == 0);
        self.geometry.set(None);
        self.min_sent
            .set(self.min_size.map(|(w, h)| (to_i32(w), to_i32(h))));
        if globals.decoration_manager != 0 {
            decoration = self.request(
                globals.decoration_manager,
                zxdg_decoration_manager_v1::GET_TOPLEVEL_DECORATION,
                [Arg::New, Arg::Object(toplevel)],
            );
            self.request(
                decoration,
                zxdg_toplevel_decoration_v1::SET_MODE,
                [Arg::Uint(zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE)],
            );
        }
        self.request(self.surface, wl_surface::COMMIT, []);
        self.role.set(Some(Role {
            xdg_surface,
            toplevel,
            decoration,
        }));
        self.configured.set(false);
    }

    /// Unmaps the window and destroys its role, decoration first.
    fn destroy_role(&self) {
        let Some(role) = self.role.take() else {
            return;
        };
        self.request(
            self.surface,
            wl_surface::ATTACH,
            [Arg::Object(0), Arg::Int(0), Arg::Int(0)],
        );
        self.request(self.surface, wl_surface::COMMIT, []);
        if role.decoration != 0 {
            self.request(role.decoration, zxdg_toplevel_decoration_v1::DESTROY, []);
        }
        self.request(role.toplevel, xdg_toplevel::DESTROY, []);
        self.request(role.xdg_surface, xdg_surface::DESTROY, []);
        self.configured.set(false);
        self.mapped.set(false);
        self.frame_pending.set(None);
        if let Some((written, _)) = self.pending_commit.take() {
            self.buffers.borrow_mut().unused(written.buffer);
        }
        self.buffers.borrow_mut().forget_contents();
        self.committed_logical.set((0, 0));
    }

    /// Delivers queued events until the queue is empty or the window is exiting. Returns a
    /// panic from the handler.
    fn deliver(
        &self,
        cx: &mut super::Context,
        handler: &mut Box<dyn ErasedHandler>,
    ) -> Option<Box<dyn Any + Send>> {
        loop {
            if self.exiting.get() {
                return None;
            }
            let event = self.queue.borrow_mut().pop_front()?;
            let redraw = matches!(event, Event::RedrawRequested { .. });
            // A tree the handler gives from now on shows what it made of the action, and edits
            // asked after it build on that.
            if matches!(event, Event::Access(crate::access::Event::Action(..))) {
                self.access.handled();
            }
            let result = panic::catch_unwind(AssertUnwindSafe(|| handler.event(cx, event)));
            if let Err(payload) = result {
                return Some(payload);
            }
            if redraw
                && self.map_pending.get()
                && self.visible.get()
                && self.pending_commit.get().is_none()
            {
                // Shown, but the frame presented nothing: the window still appears. If that
                // fails too, the next frame the handler presents shows it.
                self.present_blank();
                self.map_pending.set(self.pending_commit.get().is_some());
            }
        }
    }

    fn run_loop(
        &self,
        cx: &mut super::Context,
        handler: &mut Box<dyn ErasedHandler>,
    ) -> Option<Box<dyn Any + Send>> {
        // Whether a due frame already waited once for what arrived meanwhile.
        let mut waited = false;
        // The same for a key that is due to repeat.
        let mut listened = false;
        loop {
            let mut budget = MAX_BATCH;
            while budget > 0 {
                let Some(event) = self.next_event() else {
                    break;
                };
                budget -= 1;
                self.handle(event);
                if let Some(payload) = self.deliver(cx, handler) {
                    return Some(payload);
                }
                if self.exiting.get() {
                    return None;
                }
            }
            let full = budget == 0;
            // A stream of Wayland events must not hold wakes back.
            self.poll_wakes();
            if self.repeat_due() {
                if !full && !listened && self.poll(Some(Duration::ZERO), false) {
                    // After a slow frame the key's release may wait unread. Handled first, but
                    // once, or a stream of events would hold the repeats back for good.
                    listened = true;
                    continue;
                }
                listened = false;
                self.repeat_keys();
            }
            if let Some(payload) = self.deliver(cx, handler) {
                return Some(payload);
            }
            if self.exiting.get() || self.conn.borrow().failure().is_some() {
                return None;
            }
            if self.redraw_due() {
                if !full && !waited && self.poll(Some(Duration::ZERO), true) {
                    // What arrived meanwhile may change the frame: handled first, but once, or
                    // a stream of wakes would hold the frame back for good.
                    waited = true;
                    continue;
                }
                waited = false;
                self.redraw.set(false);
                self.paced_from.set(Some(Instant::now()));
                let (w, h) = self.size.get();
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                };
                let exposed = self.exposed.take();
                // A hidden window keeps no pixels: its frames expose it all.
                let exposed = if self.mapped.get() {
                    exposed
                } else {
                    Some(whole)
                };
                self.push(Event::RedrawRequested { exposed });
                // Before anything else is translated: a resize must not reach the window's
                // state ahead of the frame and the handler after it.
                if let Some(payload) = self.deliver(cx, handler) {
                    return Some(payload);
                }
                continue;
            }
            if full {
                continue;
            }
            self.conn.borrow_mut().flush();
            let repeat = self.keyboard.borrow().repeat_deadline();
            let timeout = [repeat, self.unseen_deadline()]
                .into_iter()
                .flatten()
                .min()
                .map(|d| d.saturating_duration_since(Instant::now()));
            self.poll(timeout, true);
        }
    }

    /// Whether a frame is due: the first one of a shown window, exposed areas, or a request
    /// the compositor is ready for. A visible window's requests wait for the last frame's
    /// callback, or for [`UNSEEN_FRAME`].
    fn redraw_due(&self) -> bool {
        let unpainted = self.map_pending.get() && self.pending_commit.get().is_none();
        if unpainted || self.exposed.get().is_some() {
            return true;
        }
        if !self.redraw.get() {
            return false;
        }
        !self.mapped.get()
            || self.frame_pending.get().is_none()
            || self.unseen_deadline().is_some_and(|d| d <= Instant::now())
    }

    /// When a requested frame stops waiting for the compositor, which calls none for a window
    /// it does not show. The handler may pace its work by its frames, so it still gets some.
    fn unseen_deadline(&self) -> Option<Instant> {
        if !self.redraw.get() {
            return None;
        }
        self.paced_from.get().map(|from| from + UNSEEN_FRAME)
    }

    /// Waits until the socket or the wake pipe has something, or `timeout` passes, and reads
    /// what came. Returns false on timeout.
    fn poll(&self, timeout: Option<Duration>, wakes: bool) -> bool {
        let mut fds = [
            sys::pollfd {
                fd: self.conn.borrow().fd(),
                events: sys::POLLIN
                    | if self.conn.borrow().has_output() {
                        sys::POLLOUT
                    } else {
                        0
                    },
                revents: 0,
            },
            sys::pollfd {
                fd: self.wake_read.as_raw_fd(),
                events: sys::POLLIN,
                revents: 0,
            },
        ];
        let count = if wakes { 2 } else { 1 };
        let ms = timeout.map_or(-1, |t| {
            c_int::try_from(t.as_millis().max(u128::from(!t.is_zero()))).unwrap_or(c_int::MAX)
        });
        // SAFETY: the array holds live pollfd structs, at least as many as the count says.
        let ready = unsafe { sys::poll(fds.as_mut_ptr(), count, ms) };
        if ready <= 0 {
            return ready < 0;
        }
        if fds[0].revents & sys::POLLOUT != 0 {
            self.conn.borrow_mut().flush();
        }
        if fds[0].revents & (sys::POLLIN | sys::POLLERR | sys::POLLHUP) != 0 {
            let mut conn = self.conn.borrow_mut();
            let mut budget = MAX_READS;
            while budget > 0 && conn.read() {
                budget -= 1;
            }
        }
        if wakes && fds[1].revents != 0 {
            self.drain_wakes();
        }
        true
    }

    fn poll_wakes(&self) {
        let mut fds = [sys::pollfd {
            fd: self.wake_read.as_raw_fd(),
            events: sys::POLLIN,
            revents: 0,
        }];
        // SAFETY: the array holds one live pollfd struct, as the count says.
        let ready = unsafe { sys::poll(fds.as_mut_ptr(), 1, 0) };
        if ready > 0 && fds[0].revents != 0 {
            self.drain_wakes();
        }
    }

    /// Empties the wake pipe, then lets the next wake write again, and queues one Wake for
    /// all of them, or what else it was written for.
    fn drain_wakes(&self) {
        let mut buffer = [0_u8; 64];
        while matches!((&self.wake_read).read(&mut buffer), Ok(n) if n > 0) {}
        let woken = std::mem::take(
            &mut self
                .wake
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending,
        );
        if woken {
            self.push(Event::Wake);
        }
        if let Some(scheme) = self.portal.take() {
            self.push(Event::ColorSchemeChanged(scheme));
        }
        let chosen = self.chooser.borrow().as_ref().and_then(Chooser::take);
        if let Some(chosen) = chosen {
            *self.chooser.borrow_mut() = None;
            self.push(Event::FilesChosen(chosen));
        }
        if let Some(token) = self.notices.take() {
            self.bring_up(token.as_deref());
            self.push(Event::NoticeChosen);
        }
        for event in self.access.take() {
            self.push(Event::Access(event));
        }
    }

    /// Translates one Wayland event into queued events.
    fn handle(&self, mut event: wire::Event) {
        if event.is(&WL_CALLBACK) {
            self.callback_done(event.object);
        } else if event.is(&WL_REGISTRY) {
            self.registry_event(&event);
        } else if event.is(&XDG_WM_BASE) {
            if event.opcode == xdg_wm_base::event::PING {
                self.request(event.object, xdg_wm_base::PONG, [Arg::Uint(event.uint(0))]);
            }
        } else if event.is(&XDG_SURFACE) {
            if event.opcode == xdg_surface::event::CONFIGURE {
                self.configured_role(event.object, event.uint(0));
            }
        } else if event.is(&XDG_TOPLEVEL) {
            self.toplevel_event(&event);
        } else if event.is(&WL_BUFFER) {
            if self.decor_buffer_released(event.object) {
                return;
            }
            if let Some(starved) = self.buffers.borrow_mut().released(event.object) {
                self.exposed.set(Some(union(self.exposed.get(), starved)));
            }
        } else if event.is(&ZXDG_TOPLEVEL_DECORATION_V1) {
            self.decoration_event(&event);
        } else if event.is(&WL_SURFACE) {
            self.surface_event(&event);
        } else if event.is(&WL_OUTPUT) {
            self.output_event(&event);
        } else if event.is(&WP_FRACTIONAL_SCALE_V1) {
            if event.opcode == wp_fractional_scale_v1::event::PREFERRED_SCALE {
                self.scale120.set(Some(event.uint(0)));
                self.update_scale(true);
            }
        } else if event.is(&WL_SEAT) {
            self.seat_event(&event);
        } else if event.is(&WL_KEYBOARD) {
            self.keyboard_event(&mut event);
        } else if event.is(&WL_POINTER) {
            self.pointer_event(&event);
        } else if event.is(&WL_TOUCH) {
            self.touch_event(&event);
        } else if event.is(&ZWP_TEXT_INPUT_V3) {
            self.text_input_event(&event);
        } else if event.is(&WL_DATA_DEVICE) || event.is(&WL_DATA_OFFER) || event.is(&WL_DATA_SOURCE)
        {
            self.clipboard_event(&mut event);
        }
    }

    /// Has the compositor put the window before the others, which it only does for someone who got
    /// a token for it from the user's click.
    fn bring_up(&self, token: Option<&str>) {
        let activation = self.globals.get().activation;
        // A message has room for 4 KiB, and one that is too long would end the connection.
        if let Some(token) = token.filter(|token| activation != 0 && token.len() < 2048) {
            let token = Arg::Str(Some(token));
            let surface = Arg::Object(self.surface);
            self.request(activation, xdg_activation_v1::ACTIVATE, [token, surface]);
            #[cfg(test)]
            tests::ACTIVATED.set(true);
        }
    }

    fn callback_done(&self, callback: u32) {
        if self.sync.get() == Some(callback) {
            self.sync.set(None);
        }
        if self.frame_pending.get() == Some(callback) {
            self.frame_pending.set(None);
        }
    }

    fn registry_event(&self, event: &wire::Event) {
        if event.opcode == wl_registry::event::GLOBAL_REMOVE {
            let name = event.uint(0);
            let removed: Vec<u32> = self
                .outputs
                .borrow()
                .iter()
                .filter(|(_, o)| o.name == name)
                .map(|(&id, _)| id)
                .collect();
            for id in removed {
                self.outputs.borrow_mut().remove(&id);
                self.entered.borrow_mut().retain(|&o| o != id);
                if self.conn.borrow().version(id).is_some_and(|v| v >= 3) {
                    self.request(id, wl_output::RELEASE, []);
                }
            }
            if self.globals.get().seat_name == name && name != 0 {
                self.remove_seat();
            }
            self.update_scale(true);
            return;
        }
        let name = event.uint(0);
        let version = event.uint(2);
        let Some(interface) = event.string(1) else {
            return;
        };
        let mut globals = self.globals.get();
        let bind = |interface: &'static wire::Interface, highest: u32| {
            self.conn
                .borrow_mut()
                .bind(self.registry, name, interface, version.min(highest))
        };
        match interface {
            "wl_compositor" if globals.compositor == 0 && version >= 4 => {
                globals.compositor = bind(&WL_COMPOSITOR, COMPOSITOR_VERSION)
            }
            "wl_shm" if globals.shm == 0 => globals.shm = bind(&WL_SHM, 1),
            "xdg_wm_base" if globals.wm_base == 0 => {
                globals.wm_base = bind(&XDG_WM_BASE, WM_BASE_VERSION)
            }
            "wl_seat" if globals.seat == 0 => {
                globals.seat = bind(&WL_SEAT, SEAT_VERSION);
                globals.seat_name = name;
            }
            "wl_data_device_manager" if globals.data_device_manager == 0 => {
                globals.data_device_manager =
                    bind(&WL_DATA_DEVICE_MANAGER, DATA_DEVICE_MANAGER_VERSION);
            }
            "zxdg_decoration_manager_v1"
                if globals.decoration_manager == 0 && !decor::ignores_decoration_manager() =>
            {
                globals.decoration_manager = bind(&ZXDG_DECORATION_MANAGER_V1, 1);
            }
            "wl_subcompositor" if globals.subcompositor == 0 => {
                globals.subcompositor = bind(&WL_SUBCOMPOSITOR, 1)
            }
            "wp_viewporter" if globals.viewporter == 0 => {
                globals.viewporter = bind(&WP_VIEWPORTER, 1)
            }
            "wp_fractional_scale_manager_v1" if globals.fractional_scale_manager == 0 => {
                globals.fractional_scale_manager = bind(&WP_FRACTIONAL_SCALE_MANAGER_V1, 1);
            }
            "wp_cursor_shape_manager_v1" if globals.cursor_shape_manager == 0 => {
                globals.cursor_shape_manager = bind(&WP_CURSOR_SHAPE_MANAGER_V1, 1)
            }
            "xdg_activation_v1" if globals.activation == 0 => {
                globals.activation = bind(&XDG_ACTIVATION_V1, 1)
            }
            "zwp_text_input_manager_v3" if globals.text_input_manager == 0 => {
                globals.text_input_manager = bind(&ZWP_TEXT_INPUT_MANAGER_V3, 1)
            }
            "wl_output" => {
                let id = bind(&WL_OUTPUT, OUTPUT_VERSION);
                self.outputs.borrow_mut().insert(
                    id,
                    Output {
                        name,
                        scale: 1,
                        pending_scale: 1,
                    },
                );
            }
            _ => {}
        }
        self.globals.set(globals);
        if self.surface != 0 {
            // A seat that came back.
            self.create_text_input();
            self.create_data_device();
        }
    }

    /// The seat is gone: so are its devices, its clipboard and its input method.
    fn remove_seat(&self) {
        let mut globals = self.globals.get();
        let seat = std::mem::take(&mut globals.seat);
        globals.seat_name = 0;
        self.globals.set(globals);
        self.seat_capabilities(0);
        self.text_input_teardown();
        self.clipboard_teardown();
        self.input_serial.set(0);
        if self.conn.borrow().version(seat).is_some_and(|v| v >= 5) {
            self.request(seat, wl_seat::RELEASE, []);
        }
    }

    fn output_event(&self, event: &wire::Event) {
        let mut outputs = self.outputs.borrow_mut();
        let Some(output) = outputs.get_mut(&event.object) else {
            return;
        };
        match event.opcode {
            wl_output::event::SCALE => {
                output.pending_scale = event.int(0).max(1);
                // Before version 2 there is no done event.
                if self
                    .conn
                    .borrow()
                    .version(event.object)
                    .is_some_and(|v| v < 2)
                {
                    output.scale = output.pending_scale;
                }
            }
            wl_output::event::DONE => output.scale = output.pending_scale,
            _ => return,
        }
        drop(outputs);
        self.update_scale(true);
    }

    fn surface_event(&self, event: &wire::Event) {
        if event.object != self.surface {
            return;
        }
        match event.opcode {
            wl_surface::event::ENTER => {
                let output = event.uint(0);
                let mut entered = self.entered.borrow_mut();
                if !entered.contains(&output) {
                    entered.push(output);
                }
            }
            wl_surface::event::LEAVE => {
                let output = event.uint(0);
                self.entered.borrow_mut().retain(|&o| o != output);
            }
            wl_surface::event::PREFERRED_BUFFER_SCALE => {
                self.preferred_buffer_scale.set(Some(event.int(0).max(1)))
            }
            _ => return,
        }
        self.update_scale(true);
    }

    /// The scale the compositor wants: its fractional scale, else the integer scale it prefers
    /// or that of the outputs the surface is on. A new scale keeps the logical size.
    fn update_scale(&self, announce: bool) {
        if announce {
            // A cursor the backend draws has the integer scale, whatever the window's.
            self.rescale_cursor();
        }
        let scale = if let Some(scale120) = self.scale120.get().filter(|_| self.fractional != 0) {
            scale120 as f32 / 120.0
        } else {
            self.integer_scale() as f32
        };
        let old = self.scale.get();
        if (scale - old).abs() < f32::EPSILON || scale <= 0.0 {
            return;
        }
        self.scale.set(scale);
        let size = physical(self.logical.get(), scale);
        let resized = size != self.size.replace(size);
        if announce {
            self.push(Event::ScaleFactorChanged { scale });
            if resized {
                self.push(Event::Resized {
                    width: size.0,
                    height: size.1,
                });
            }
            self.expose_all();
            self.rescale_text_input();
            self.update_decorations();
        }
    }

    fn integer_scale(&self) -> i32 {
        if let Some(scale) = self.preferred_buffer_scale.get() {
            return scale;
        }
        let outputs = self.outputs.borrow();
        let entered = self.entered.borrow();
        let on: Vec<i32> = entered
            .iter()
            .filter_map(|id| outputs.get(id))
            .map(|o| o.scale)
            .collect();
        if let Some(&scale) = on.iter().max() {
            return scale;
        }
        // Not shown yet: the largest output's scale, as the window will likely open there.
        outputs.values().map(|o| o.scale).max().unwrap_or(1).max(1)
    }

    fn expose_all(&self) {
        let (w, h) = self.size.get();
        self.exposed.set(Some(Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }));
    }

    fn toplevel_event(&self, event: &wire::Event) {
        if self
            .role
            .get()
            .is_none_or(|role| role.toplevel != event.object)
        {
            return;
        }
        match event.opcode {
            xdg_toplevel::event::CONFIGURE => {
                let mut configure = self.configure.get();
                configure.size = (event.int(0), event.int(1));
                configure.states = States::parse(event.array(2));
                self.configure.set(configure);
            }
            xdg_toplevel::event::WM_CAPABILITIES => {
                self.capabilities.set(Capabilities::parse(event.array(0)));
            }
            xdg_toplevel::event::CLOSE => self.push(Event::CloseRequested),
            _ => {}
        }
    }

    /// Applies what the compositor configured and acknowledges it.
    fn configured_role(&self, xdg_surface: u32, serial: u32) {
        if self
            .role
            .get()
            .is_none_or(|role| role.xdg_surface != xdg_surface)
        {
            return;
        }
        self.request(xdg_surface, xdg_surface::ACK_CONFIGURE, [Arg::Uint(serial)]);
        let configure = self.configure.get();
        self.csd.set(self.pending_csd.get());
        self.states.set(configure.states);
        // The configured size is the window's with its bar.
        let title = if self.csd.get()
            && self.globals.get().subcompositor != 0
            && !configure.states.fullscreen
        {
            decor::TITLE
        } else {
            0
        };
        let (w, h) = configure.size;
        let h = if h > 0 {
            (h - i32::try_from(title).unwrap_or(0)).max(1)
        } else {
            h
        };
        let logical = self.logical.get();
        let floating = configure.states.floating();
        // No size means the window chooses: the one it had before it was maximized.
        let own = if floating {
            self.floating.get()
        } else {
            logical
        };
        let side = |configured: i32, own: u32| match u32::try_from(configured) {
            Ok(side) if side > 0 => side.min(MAX_SIDE),
            _ => own,
        };
        let next = (side(w, own.0), side(h, own.1));
        if floating {
            self.floating.set(next);
        }
        if next != logical {
            self.logical.set(next);
            let size = physical(next, self.scale.get());
            if size != self.size.replace(size) {
                self.push(Event::Resized {
                    width: size.0,
                    height: size.1,
                });
            }
            self.expose_all();
        }
        self.update_decorations();
        if self.mapped.get() && self.committed_logical.get() == next {
            // The acknowledgment takes effect with a commit, and no frame will bring one. While
            // a frame of another size is due, it does: the old frame may break the limits this
            // configure sets, which is a protocol error.
            self.request(self.surface, wl_surface::COMMIT, []);
        }
        let first = !self.configured.replace(true);
        if first && let Some((written, whole)) = self.pending_commit.take() {
            if written.size == self.size.get() {
                self.commit(written, &[], whole);
            } else {
                // Written for a size the compositor did not keep: drawn again.
                self.buffers.borrow_mut().unused(written.buffer);
                self.expose_all();
            }
        }
    }

    /// Attaches a written buffer and commits it, with its damage and a frame callback.
    fn commit(&self, written: Written, damage: &[Rect], whole: bool) {
        let surface = self.surface;
        let mut conn = self.conn.borrow_mut();
        conn.request(
            surface,
            wl_surface::ATTACH,
            [Arg::Object(written.buffer), Arg::Int(0), Arg::Int(0)],
        );
        let first = !self.mapped.get();
        if whole || first {
            conn.request(
                surface,
                wl_surface::DAMAGE_BUFFER,
                [
                    Arg::Int(0),
                    Arg::Int(0),
                    Arg::Int(i32::MAX),
                    Arg::Int(i32::MAX),
                ],
            );
        } else {
            for rect in damage {
                let args = [
                    Arg::Int(rect.x),
                    Arg::Int(rect.y),
                    Arg::Int(to_i32(rect.width)),
                    Arg::Int(to_i32(rect.height)),
                ];
                conn.request(surface, wl_surface::DAMAGE_BUFFER, args);
            }
        }
        let logical = self.logical.get();
        let resized = self.committed_logical.replace(logical) != logical;
        if self.viewport != 0 {
            if resized {
                conn.request(
                    self.viewport,
                    wp_viewport::SET_DESTINATION,
                    [Arg::Int(to_i32(logical.0)), Arg::Int(to_i32(logical.1))],
                );
            }
        } else {
            let scale = self.integer_scale();
            // A buffer whose size the scale does not divide is a protocol error.
            let scale = if written.size.0.is_multiple_of(scale.unsigned_abs())
                && written.size.1.is_multiple_of(scale.unsigned_abs())
            {
                scale
            } else {
                1
            };
            if self.committed_buffer_scale.replace(scale) != scale {
                conn.request(surface, wl_surface::SET_BUFFER_SCALE, [Arg::Int(scale)]);
            }
        }
        // One callback at a time: a window the compositor does not show gets none.
        if self.frame_pending.get().is_none() {
            let callback = conn.request(surface, wl_surface::FRAME, [Arg::New]);
            self.frame_pending.set(Some(callback));
            self.paced_from.set(Some(Instant::now()));
        }
        conn.request(surface, wl_surface::COMMIT, []);
        drop(conn);
        self.mapped.set(true);
        self.map_pending.set(false);
    }

    /// Shows the window with an empty frame, when the one it was shown with presented nothing.
    fn present_blank(&self) {
        let (w, h) = self.size.get();
        // What a shared-memory pool holds, in pixels.
        let most = i32::MAX.unsigned_abs() / 4;
        let Some(count) = w.checked_mul(h).filter(|&n| n <= most) else {
            return;
        };
        let pixels = vec![0_u32; count as usize];
        let whole = Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        if let Some(frame) = Frame::new(&pixels, w, h) {
            let _ = self.present(frame, &[whole]);
        }
    }

    fn present(&self, frame: Frame<'_>, damage: &[Rect]) -> Result<(), Error> {
        if let Some(failure) = self.conn.borrow().failure() {
            return Err(os(failure.call, failure.code));
        }
        if !self.visible.get() {
            // A hidden window shows nothing; its first frame after showing presents it all.
            return Ok(());
        }
        let size = self.size.get();
        let (w, h) = (size.0.min(frame.width()), size.1.min(frame.height()));
        if damage.iter().all(|rect| rect.clip(w, h).is_none()) {
            return Ok(());
        }
        let whole = !self.mapped.get();
        let shm = self.globals.get().shm;
        let written = {
            let mut conn = self.conn.borrow_mut();
            let mut buffers = self.buffers.borrow_mut();
            if let Some((pending, _)) = self.pending_commit.take() {
                buffers.unused(pending.buffer);
            }
            buffers
                .write(&mut conn, shm, frame, damage, size)
                .map_err(|(call, code)| os(call, code))?
        };
        let Some(written) = written else {
            // Every buffer is busy: the damage comes back as exposed once one is free.
            return Ok(());
        };
        if self.configured.get() {
            self.commit(written, damage, whole);
        } else {
            self.pending_commit.set(Some((written, whole)));
        }
        Ok(())
    }

    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) == visible {
            return;
        }
        if visible {
            self.map_pending.set(true);
            if self.role.get().is_none() {
                self.create_role();
            }
        } else {
            self.map_pending.set(false);
            self.pointer_gone();
            self.touch_cancelled();
            if let Some((written, _)) = self.pending_commit.take() {
                self.buffers.borrow_mut().unused(written.buffer);
            }
            if self.mapped.get() {
                self.destroy_role();
                // Configured again while hidden, ready for showing.
                self.create_role();
            }
        }
    }

    fn set_title(&self, title: &str) {
        self.access.set_title(title);
        let title = truncate(title);
        if let Some(role) = self.role.get() {
            self.request(
                role.toplevel,
                xdg_toplevel::SET_TITLE,
                [Arg::Str(Some(&title))],
            );
        }
        *self.title.borrow_mut() = title;
    }

    fn teardown(&self) {
        self.exiting.set(true);
        {
            let mut state = self
                .wake
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Closing the write end under the lock: later wakes find it gone.
            state.fd = None;
        }
        if self.conn.borrow().failure().is_some() {
            return;
        }
        self.text_input_teardown();
        self.clipboard_teardown();
        self.keyboard_teardown();
        self.decor_teardown();
        self.cursor_teardown();
        self.destroy_role();
        self.buffers
            .borrow_mut()
            .destroy(&mut self.conn.borrow_mut());
        if self.viewport != 0 {
            self.request(self.viewport, wp_viewport::DESTROY, []);
            self.request(self.fractional, wp_fractional_scale_v1::DESTROY, []);
        }
        self.request(self.surface, wl_surface::DESTROY, []);
        // The socket closes with the connection; what is buffered goes first.
        self.conn.borrow_mut().flush();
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
        self.inner.scale.get()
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
        self.inner.set_title(title);
    }

    pub(crate) fn set_dark_title_bar(&mut self, dark: bool) {
        if self.inner.dark_title_bar.replace(dark) != dark {
            self.inner.draw_header();
        }
    }

    pub(crate) fn set_access_tree(&mut self, tree: crate::access::Tree) {
        self.inner.access.set_tree(tree);
    }

    pub(crate) fn announce(&mut self, text: &str) {
        self.inner.access.announce(text);
    }

    pub(crate) fn set_cursor(&mut self, cursor: Cursor) {
        if self.inner.cursor.replace(cursor) != cursor {
            self.inner.apply_cursor();
        }
    }

    pub(crate) fn set_ime_allowed(&mut self, allowed: bool) {
        self.inner.set_ime_allowed(allowed);
    }

    pub(crate) fn set_ime_cursor_area(&mut self, area: Rect) {
        self.inner.set_ime_cursor_area(area);
    }

    pub(crate) fn clipboard_text(&mut self) -> Option<String> {
        self.inner.clipboard_text()
    }

    pub(crate) fn set_clipboard_text(&mut self, text: &str) -> Result<(), Error> {
        self.inner.set_clipboard_text(text)
    }

    pub(crate) fn take_files(&mut self, take: bool) {
        self.inner.take_files(take);
    }

    pub(crate) fn notify(&mut self, notice: Option<&Notice>) {
        self.inner.notices.tell(notice.cloned());
    }

    pub(crate) fn choose_files(&mut self, title: &str) {
        let mut chooser = self.inner.chooser.borrow_mut();
        if chooser.is_some() {
            return;
        }
        // Wayland names a window to other programs only through an extension (`xdg-foreign`).
        // Without a name, the dialog is a window of its own.
        let parent = String::new();
        let proxy = self.proxy();
        *chooser = Some(Chooser::open(title, parent, move || proxy.nudge()));
    }

    pub(crate) fn proxy(&self) -> Proxy {
        Proxy {
            target: Arc::clone(&self.inner.wake),
        }
    }

    pub(crate) fn exit(&mut self) {
        self.inner.exiting.set(true);
    }
}

/// Wakes the loop from any thread.
#[derive(Debug, Clone)]
pub(crate) struct Proxy {
    target: Arc<WakeTarget>,
}

impl Proxy {
    /// Makes the loop look for news, without a Wake.
    fn nudge(&self) {
        let mut state = self
            .target
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(fd) = state.fd.as_mut() {
            // A full pipe already wakes the loop.
            let _ = fd.write(&[1]);
        }
    }

    pub(crate) fn wake(&self) -> bool {
        let mut state = self
            .target
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pending = state.pending;
        let Some(fd) = state.fd.as_mut() else {
            return false;
        };
        if !pending {
            // A full pipe already has a wake in it, so a failed write loses nothing.
            let _ = fd.write(&[1]);
            state.pending = true;
        }
        true
    }
}

/// Logical size times the scale, rounded half away from zero, at least 1.
fn physical(logical: (u32, u32), scale: f32) -> (u32, u32) {
    // In units of 1/120, as the compositor counts: exact, where a float product may miss a tie.
    let scale120 = (scale * 120.0).round().clamp(1.0, 120_000.0) as u64;
    let scale = |v: u32| {
        let scaled = (u64::from(v) * scale120 + 60) / 120;
        u32::try_from(scaled.clamp(1, 32_767)).unwrap_or(32_767)
    };
    (scale(logical.0), scale(logical.1))
}

fn to_i32(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// A title short enough for one request, cut at a character boundary.
fn truncate(title: &str) -> String {
    let mut end = title.len().min(MAX_TITLE);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    title[..end].to_owned()
}
