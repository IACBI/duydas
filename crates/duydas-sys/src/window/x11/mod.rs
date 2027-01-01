//! X11 backend: one window on an Xlib connection, a loop that blocks in `poll` on the
//! connection and a wake pipe, and translation of X events into [`Event`]s.
//!
//! The loop is ours, so the handler is never re-entered: events are translated into a queue and
//! delivered between Xlib calls. Input-method callbacks run inside Xlib calls and only record
//! what happened (see [`ime`]).

mod clipboard;
mod conn;
mod drop;
mod ffi;
mod ime;
pub(in crate::window) mod keyboard;
pub(super) mod keys;
mod keysyms;
mod present;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_long, c_uint, c_ulong};
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use self::clipboard::{Atoms, Clipboard};
use self::conn::{Conn, c_string};
use self::drop::Drops;
use self::ffi::{Atom, Window, XEvent};
use self::ime::Ime;
pub(super) use self::ime::set_locale;
use self::keys::ModifierKey;
use self::present::Masks;
use super::atspi::Bridge;
use super::chooser::Chooser;
use super::damage::union;
use super::notices::Notices;
use super::portal::Watcher;
use super::{
    Cursor, Error, Event, Frame, Handler, IconImage, ImeEvent, Key, KeyEvent, Notice,
    PointerButton, Rect, WindowOptions,
};

/// How long reading the clipboard waits for its owner, per reply.
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(1);
/// How long closing waits for a clipboard manager to take the copied text.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a paste may take in all, however the owner paces it.
const PASTE_TIMEOUT: Duration = Duration::from_secs(10);
/// The most clipboard text read, in bytes.
const CLIPBOARD_LIMIT: usize = 64 << 20;
/// X coordinates are 16-bit.
const MAX_WINDOW_EXTENT: f32 = 32_767.0;
/// X events translated before wakes are looked at again.
const MAX_BATCH: u32 = 64;

/// How a selection conversion ended.
enum Conversion {
    /// As this type.
    Read(Atom, Vec<u8>),
    /// The owner cannot give this target: another may do.
    Refused,
    /// No answer, or a broken one.
    Failed,
}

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

/// The other atoms the window uses.
#[derive(Debug, Clone, Copy)]
struct WmAtoms {
    protocols: Atom,
    delete_window: Atom,
    ping: Atom,
    net_wm_name: Atom,
    net_wm_pid: Atom,
    net_wm_icon: Atom,
    client_machine: Atom,
    gtk_theme_variant: Atom,
    time: Atom,
    active_window: Atom,
}

/// Held keys: each keycode, with the modifier class and the key it was pressed as.
#[derive(Debug, Default)]
struct Keyboard {
    held: HashMap<u32, (Option<ModifierKey>, Key)>,
    alt_mask: c_uint,
    logo_mask: c_uint,
    /// The server reports repeats as presses without releases between them.
    detectable_repeat: bool,
    /// Keys an input method server took. A server hands back a key it does not use as a key
    /// event with the time of the press it took; any other press is the key repeating, like
    /// the held Enter that confirmed a conversion.
    taken: HashMap<u32, Taken>,
}

/// Where a key event goes, once an input method server had its say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Nowhere.
    Drop,
    /// The input method's: reported as `Key::ImeProcess`.
    Ime { repeat: bool },
    /// The key itself. A press that came back after its release is released at once.
    Key { repeat: bool, release_at_once: bool },
}

impl Keyboard {
    /// Where an event of a key (a nonzero keycode) goes. `took`: a server took it;
    /// `serving`: keys go through a server.
    fn route(
        &mut self,
        keycode: u32,
        pressed: bool,
        time: ffi::Time,
        took: bool,
        serving: bool,
    ) -> Route {
        let held = self.held.contains_key(&keycode);
        if took {
            // Maybe for a composition; a key it does not use comes back as a key event of its
            // own. Kept out of the held keys, so that one is named as usual.
            let taken = self.taken.entry(keycode).or_default();
            if !pressed {
                taken.down = false;
                taken.took_release(time);
                // A key the server handed back, or pressed before the server took over, is let
                // go of here.
                return if held {
                    Route::Key {
                        repeat: false,
                        release_at_once: false,
                    }
                } else {
                    Route::Ime { repeat: false }
                };
            }
            let repeat = taken.down;
            taken.took(time, repeat);
            taken.down = true;
            // A repeat of a key the server handed back: its own copy, if it hands this one back
            // too, is the repeat.
            return if repeat && held {
                Route::Drop
            } else {
                Route::Ime { repeat }
            };
        }
        if !pressed && !held {
            // No press of it was reported as the key: pressed before the window had focus, or
            // taken by the server, or released already, through the server.
            let Some(taken) = self.taken.get_mut(&keycode) else {
                return Route::Drop;
            };
            if taken.release_came_back(time) || !taken.down {
                return Route::Drop;
            }
            // The key came up past the server: its press, if the server hands it back, is let
            // go of at once.
            taken.down = false;
            taken.up_early();
            return Route::Ime { repeat: false };
        }
        let mut repeat = pressed && held;
        let mut release_at_once = false;
        if let Some(taken) = self.taken.get_mut(&keycode) {
            if !pressed {
                // A release the server hands back was noted when it took it; another tap may be
                // down since. Any other came past it.
                if !taken.release_came_back(time) {
                    taken.down = false;
                }
            } else {
                // What the server hands back is told by its time, even once input methods are
                // disallowed: a late repeat of the Enter that confirmed a conversion must not
                // become a fresh press.
                match taken.came_back(time) {
                    Some(CameBack::Press { up }) => release_at_once = up,
                    // Stale once the key is up, unless the press came back.
                    Some(CameBack::Repeat) if !(taken.down || repeat) => return Route::Drop,
                    Some(CameBack::Repeat) => repeat = true,
                    // Pressed past the server, which stopped taking keys, or with input methods
                    // disallowed: still down since the server took it, the server's until its
                    // release.
                    None if taken.down => repeat = true,
                    None if serving => {}
                    None => {
                        self.taken.remove(&keycode);
                    }
                }
            }
        }
        if repeat && !held {
            // A repeat of a press the server used, never handed back: the server's, as its
            // release will be.
            return Route::Ime { repeat };
        }
        Route::Key {
            repeat,
            release_at_once,
        }
    }

    /// Notes a press reported as the key and returns its name: what it was pressed as if held
    /// already, as a key stays what it was pressed as whatever modifier was let go of since
    /// (the 1 key of a French layout is `&` without Shift), else `name`'s. The modifiers are
    /// as they are after the key, as on Windows.
    fn press(
        &mut self,
        keycode: u32,
        modifiers: &mut super::Modifiers,
        name: impl FnOnce() -> (Option<ModifierKey>, Key),
    ) -> Key {
        let (class, name) = *self.held.entry(keycode).or_insert_with(name);
        if let Some(class) = class {
            set_modifier(modifiers, class, true);
        }
        name
    }

    /// Notes a release and returns what the key was pressed as; None if no press of it was
    /// reported as the key.
    fn release(&mut self, keycode: u32, modifiers: &mut super::Modifiers) -> Option<Key> {
        let (class, name) = self.held.remove(&keycode)?;
        if let Some(class) = class {
            let held = self.held.values().any(|&(c, _)| c == Some(class));
            set_modifier(modifiers, class, held);
        }
        Some(name)
    }
}

/// What an input method server took of one key. A key event it hands back carries the time
/// of the one it took, which tells them apart from the user's.
#[derive(Debug, Default)]
struct Taken {
    /// The times of the presses it took and may still hand back, oldest first: a few, as
    /// quick taps may all be on their way back. With each, whether the key came up past the
    /// server, which takes only presses, before the press came back.
    presses: VecDeque<(ffi::Time, bool)>,
    /// The same for the key's repeats.
    repeats: VecDeque<ffi::Time>,
    /// The same for its releases, reported when the server took them.
    releases: VecDeque<ffi::Time>,
    /// The key is down, as far as the events the server took go.
    down: bool,
}

/// A press that came past an input method server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CameBack {
    /// A press it took and handed back; `up` if the key came up meanwhile.
    Press { up: bool },
    /// A repeat it took and handed back.
    Repeat,
}

impl Taken {
    /// Notes a press the server took.
    fn took(&mut self, time: ffi::Time, repeat: bool) {
        if repeat {
            if self.repeats.len() == TAKEN_REPEATS {
                self.repeats.pop_front();
            }
            self.repeats.push_back(time);
        } else {
            if self.presses.len() == TAKEN_PRESSES {
                self.presses.pop_front();
            }
            self.presses.push_back((time, false));
        }
    }

    /// Notes a release the server took.
    fn took_release(&mut self, time: ffi::Time) {
        if self.releases.len() == TAKEN_PRESSES {
            self.releases.pop_front();
        }
        self.releases.push_back(time);
    }

    /// Whether a release with `time` that came past the server is one it took and handed back.
    fn release_came_back(&mut self, time: ffi::Time) -> bool {
        let Some(at) = self.releases.iter().position(|&t| t == time) else {
            return false;
        };
        self.releases.drain(..=at);
        true
    }

    /// Notes that the key came up past the server, before its latest press came back.
    fn up_early(&mut self) {
        if let Some((_, up)) = self.presses.back_mut() {
            *up = true;
        }
    }

    /// What a press with `time` that came past the server is, or None for one it never took.
    /// Those taken before it were used, or they would have come back first.
    fn came_back(&mut self, time: ffi::Time) -> Option<CameBack> {
        if let Some(at) = self.presses.iter().position(|&(t, _)| t == time) {
            let up = self.presses[at].1;
            self.presses.drain(..=at);
            return Some(CameBack::Press { up });
        }
        let at = self.repeats.iter().position(|&t| t == time)?;
        self.repeats.drain(..=at);
        Some(CameBack::Repeat)
    }
}

/// How many presses of one key a server may still hand back, and how many repeats.
const TAKEN_PRESSES: usize = 8;
const TAKEN_REPEATS: usize = 64;

/// What the loop and the context share. Cells only: no borrow is held across an Xlib call,
/// which may run an input-method callback.
#[derive(Debug)]
struct Inner {
    conn: Conn,
    window: Window,
    depth: c_int,
    masks: Masks,
    colormap: ffi::Colormap,
    gc: ffi::GC,
    atoms: Atoms,
    wm: WmAtoms,
    event_mask: Cell<c_long>,
    size: Cell<(u32, u32)>,
    scale: Cell<f32>,
    min_size: Option<(u32, u32)>,
    mapped: Cell<bool>,
    /// Whether the handler wants the window shown; `mapped` follows the server.
    visible: Cell<bool>,
    /// Shown by the handler; mapped once the handler has presented a frame.
    map_pending: Cell<bool>,
    /// The first frame, painted before the window maps, as its background.
    first_frame: Cell<ffi::Pixmap>,
    first_frame_size: Cell<(u32, u32)>,
    redraw: Cell<bool>,
    exposed: Cell<Option<Rect>>,
    queue: RefCell<VecDeque<Event>>,
    exiting: Cell<bool>,
    cursor: Cell<Cursor>,
    cursors: RefCell<HashMap<Cursor, ffi::Cursor>>,
    ime: Ime,
    ime_allowed: Cell<bool>,
    focused: Cell<bool>,
    keyboard: RefCell<Keyboard>,
    /// Held buttons, one bit per X button number.
    buttons: Cell<u16>,
    pointer_outside: Cell<bool>,
    clipboard: RefCell<Clipboard>,
    drops: Drops,
    /// The latest server time seen on an event.
    time: Cell<ffi::Time>,
    /// The root's list of input method servers.
    xim_servers: ffi::Atom,
    /// The first screen's root, where input method servers register and desktops keep the
    /// resource database.
    first_root: Window,
    wake: Arc<WakeTarget>,
    wake_read: c_int,
    /// The desktop's preference for light or dark.
    portal: Watcher,
    /// The dialog in which the user chooses files, while it is open.
    chooser: RefCell<Option<Chooser>>,
    notices: Notices,
    /// What screen readers see of the window.
    access: Bridge,
}

/// The write end of the wake pipe, closed under the lock when the window goes.
#[derive(Debug, Default)]
struct WakeTarget {
    state: Mutex<WakeState>,
}

#[derive(Debug, Default)]
struct WakeState {
    fd: Option<c_int>,
    pending: bool,
}

/// The most pixels that the icon has in all its sizes: a request to the server has a limit, and with
/// one that is too long it would end the connection.
const MOST_ICON_PIXELS: usize = 1 << 15;

/// The icon as `_NET_WM_ICON` has it: for each size its width, its height, and its pixels.
fn icon_property(images: &[IconImage]) -> Vec<c_ulong> {
    let mut out = Vec::new();
    for image in images.iter().filter(|it| it.is_whole()) {
        if out.len() + image.pixels.len() + 2 > MOST_ICON_PIXELS {
            continue;
        }
        out.extend([image.side; 2].map(c_ulong::from));
        out.extend(image.pixels.iter().map(|&it| c_ulong::from(it)));
    }
    out
}

pub(crate) fn run<H: Handler + 'static>(options: &WindowOptions, handler: H) -> Result<H, Error> {
    if ACTIVE.with(|active| active.replace(true)) {
        return Err(Error::AlreadyRunning);
    }
    let result = panic::catch_unwind(AssertUnwindSafe(|| run_erased(options, Box::new(handler))));
    ACTIVE.with(|active| active.set(false));
    let handler = result.unwrap_or_else(|payload| panic::resume_unwind(payload))?;
    let handler = handler
        .into_any()
        .downcast::<H>()
        .unwrap_or_else(|_| unreachable!("the handler passed in is handed back"));
    Ok(*handler)
}

fn os(call: &'static str, code: u32) -> Error {
    Error::Os { call, code }
}

fn run_erased(
    options: &WindowOptions,
    mut handler: Box<dyn ErasedHandler>,
) -> Result<Box<dyn ErasedHandler>, Error> {
    let x = ffi::xlib().ok_or(os("dlopen(libX11.so.6)", 0))?;
    // If nobody did it before. The window starts threads.
    ime::ensure_locale(x);
    let conn = Conn::open(x).ok_or(os("XOpenDisplay", 0))?;
    let inner = match Inner::create(conn, options) {
        Ok(inner) => Rc::new(inner),
        Err((conn, error)) => {
            conn.close();
            return Err(error);
        }
    };
    // The input method finds its state at this address, inside the Rc, from now on.
    inner.ime.open();
    inner.select_window_events();
    let mut cx = super::Context::new(super::imp::Context::X11(Context {
        inner: Rc::clone(&inner),
    }));
    let panic = inner.run_loop(&mut cx, &mut handler);
    drop(cx);
    inner.teardown();
    if let Some(payload) = panic {
        panic::resume_unwind(payload);
    }
    Ok(handler)
}

/// Sets the flag of one modifier class.
fn set_modifier(modifiers: &mut super::Modifiers, class: ModifierKey, held: bool) {
    match class {
        ModifierKey::Shift => modifiers.shift = held,
        ModifierKey::Control => modifiers.control = held,
        ModifierKey::Alt => modifiers.alt = held,
        ModifierKey::Logo => modifiers.logo = held,
    }
}

/// Parses `Xft.dpi` out of an X resource database string.
fn parse_dpi(resources: &str) -> Option<f32> {
    resources.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim() != "Xft.dpi" {
            return None;
        }
        let dpi: f32 = value.trim().parse().ok()?;
        (dpi.is_finite() && dpi > 0.0).then_some(dpi)
    })
}

/// The time at the end of a startup notification's id.
fn click_time(id: &str) -> Option<ffi::Time> {
    let (_, time) = id.rsplit_once("_TIME")?;
    // Times have 32 bits, and 0 stands for no time.
    let time = time.parse::<u32>().ok().filter(|time| *time != 0)?;
    Some(time.into())
}

fn scaled(size: (u32, u32), scale: f32) -> (u32, u32) {
    let scale = |v: u32| (v as f32 * scale).round().clamp(1.0, MAX_WINDOW_EXTENT) as u32;
    (scale(size.0), scale(size.1))
}

fn button(number: c_uint) -> Option<PointerButton> {
    match number {
        1 => Some(PointerButton::Left),
        2 => Some(PointerButton::Middle),
        3 => Some(PointerButton::Right),
        8 => Some(PointerButton::Back),
        9 => Some(PointerButton::Forward),
        _ => None,
    }
}

const BASE_EVENT_MASK: c_long = ffi::KEY_PRESS_MASK
    | ffi::KEY_RELEASE_MASK
    | ffi::BUTTON_PRESS_MASK
    | ffi::BUTTON_RELEASE_MASK
    | ffi::ENTER_WINDOW_MASK
    | ffi::LEAVE_WINDOW_MASK
    | ffi::POINTER_MOTION_MASK
    | ffi::EXPOSURE_MASK
    | ffi::STRUCTURE_NOTIFY_MASK
    | ffi::FOCUS_CHANGE_MASK
    | ffi::PROPERTY_CHANGE_MASK;

impl Inner {
    fn create(conn: Conn, options: &WindowOptions) -> Result<Self, (Conn, Error)> {
        // Asked first: the answer has the time the window takes to make.
        let wake = Arc::new(WakeTarget::default());
        let proxy = Proxy {
            target: Arc::clone(&wake),
        };
        let portal = Watcher::start({
            let proxy = proxy.clone();
            move || proxy.nudge()
        });
        let Some(visual) = conn.true_color_visual() else {
            return Err((conn, os("XMatchVisualInfo", 0)));
        };
        let scale = parse_dpi(&conn.resource_manager()).map_or(1.0, |dpi| dpi / 96.0);
        let size = scaled(options.size, scale);
        let colormap = conn.create_colormap(visual.visual);
        let window = conn.create_window(size, &visual, colormap, BASE_EVENT_MASK);
        conn.sync();
        if window == ffi::NONE || conn.take_error().is_some() {
            conn.free_colormap(colormap);
            return Err((conn, os("XCreateWindow", 0)));
        }
        let drops = Drops::new(&conn);
        let atoms = Atoms::new(&conn);
        let xim_servers = conn.intern(c"XIM_SERVERS");
        // Input method servers register on the first screen's root, whatever the window's.
        let first_root = conn.first_root();
        if first_root != conn.root {
            conn.select_input(first_root, ffi::PROPERTY_CHANGE_MASK);
        }
        let wm = WmAtoms {
            protocols: conn.intern(c"WM_PROTOCOLS"),
            delete_window: conn.intern(c"WM_DELETE_WINDOW"),
            ping: conn.intern(c"_NET_WM_PING"),
            net_wm_name: conn.intern(c"_NET_WM_NAME"),
            net_wm_pid: conn.intern(c"_NET_WM_PID"),
            net_wm_icon: conn.intern(c"_NET_WM_ICON"),
            client_machine: conn.intern(c"WM_CLIENT_MACHINE"),
            gtk_theme_variant: conn.intern(c"_GTK_THEME_VARIANT"),
            time: conn.intern(c"_DUYDAS_TIME"),
            active_window: conn.intern(c"_NET_ACTIVE_WINDOW"),
        };
        conn.set_protocols(window, &mut [wm.delete_window, wm.ping]);
        conn.set_class(window, c"duydas", c"Duydas");
        // SAFETY: getpid has no preconditions.
        let pid = unsafe { ffi::getpid() };
        conn.set_longs(
            window,
            wm.net_wm_pid,
            ffi::XA_CARDINAL,
            &[c_ulong::try_from(pid).unwrap_or(0)],
        );
        let icon = icon_property(&options.icon);
        if !icon.is_empty() {
            conn.set_longs(window, wm.net_wm_icon, ffi::XA_CARDINAL, &icon);
        }
        let mut host = [0_u8; 256];
        // SAFETY: the buffer's length is passed; gethostname NUL-terminates when it fits.
        if unsafe { ffi::gethostname(host.as_mut_ptr().cast(), host.len()) } == 0 {
            let end = host.iter().position(|&b| b == 0).unwrap_or(host.len());
            conn.set_bytes(
                window,
                wm.client_machine,
                ffi::XA_STRING,
                &host[..end],
                false,
            );
        }
        if let Some(min) = options.min_size {
            conn.set_min_size(window, scaled(min, scale));
        }
        // Scale changes arrive as changes to the root's resource database.
        conn.select_input(conn.root, ffi::PROPERTY_CHANGE_MASK);
        let gc = conn.create_gc(window);
        let mut keyboard = Keyboard {
            detectable_repeat: conn.detectable_auto_repeat(),
            ..Keyboard::default()
        };
        (keyboard.alt_mask, keyboard.logo_mask) = conn.alt_and_logo_masks();
        let mut fds = [0 as c_int; 2];
        // SAFETY: the array holds the two descriptors pipe2 writes.
        if unsafe { ffi::pipe2(fds.as_mut_ptr(), ffi::O_CLOEXEC | ffi::O_NONBLOCK) } != 0 {
            conn.free_gc(gc);
            conn.destroy_window(window);
            conn.free_colormap(colormap);
            return Err((conn, os("pipe2", u32::try_from(ffi::errno()).unwrap_or(0))));
        }
        wake.state.lock().unwrap_or_else(PoisonError::into_inner).fd = Some(fds[1]);
        // Once the loop can be woken: a client's first question must reach it.
        let notices = Notices::start(&options.title, {
            let proxy = proxy.clone();
            move || proxy.nudge()
        });
        let access = Bridge::start(move || proxy.nudge());
        let ime = Ime::new(&conn, window);
        let inner = Self {
            masks: Masks {
                red: visual.red_mask,
                green: visual.green_mask,
                blue: visual.blue_mask,
            },
            depth: visual.depth,
            colormap,
            gc,
            atoms,
            wm,
            event_mask: Cell::new(BASE_EVENT_MASK),
            size: Cell::new(size),
            scale: Cell::new(scale),
            min_size: options.min_size,
            mapped: Cell::new(false),
            visible: Cell::new(options.visible),
            map_pending: Cell::new(options.visible),
            first_frame: Cell::new(ffi::NONE),
            first_frame_size: Cell::new((0, 0)),
            redraw: Cell::new(options.visible),
            exposed: Cell::new(None),
            queue: RefCell::new(VecDeque::new()),
            exiting: Cell::new(false),
            cursor: Cell::new(Cursor::Default),
            cursors: RefCell::new(HashMap::new()),
            ime,
            ime_allowed: Cell::new(true),
            focused: Cell::new(false),
            keyboard: RefCell::new(keyboard),
            buttons: Cell::new(0),
            pointer_outside: Cell::new(true),
            clipboard: RefCell::new(Clipboard::new(window)),
            drops,
            time: Cell::new(ffi::CURRENT_TIME),
            xim_servers,
            first_root,
            wake,
            wake_read: fds[0],
            portal,
            chooser: RefCell::new(None),
            notices,
            access,
            window,
            conn,
        };
        inner.set_title(&options.title);
        if options.dark_title_bar {
            inner.set_dark_title_bar(true);
        }
        inner.push(Event::ScaleFactorChanged { scale });
        inner.push(Event::Resized {
            width: size.0,
            height: size.1,
        });
        if let Some(scheme) = inner.portal.first() {
            inner.push(Event::ColorSchemeChanged(Some(scheme)));
        }
        Ok(inner)
    }

    fn set_dark_title_bar(&self, dark: bool) {
        let property = self.wm.gtk_theme_variant;
        if dark {
            let utf8 = self.atoms.utf8_string;
            self.conn
                .set_bytes(self.window, property, utf8, b"dark", false);
        } else {
            self.conn.delete_property(self.window, property);
        }
    }

    /// The window's event mask: ours, plus what the input context asks for.
    fn select_window_events(&self) {
        let mask = BASE_EVENT_MASK | self.ime.filter_mask.get();
        if mask != self.event_mask.replace(mask) {
            self.conn.select_input(self.window, mask);
        }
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

    /// Moves what the input-method callbacks reported into the queue.
    fn take_ime_events(&self) {
        let events = std::mem::take(&mut *self.ime.events.borrow_mut());
        for event in events {
            self.push(Event::Ime(event));
        }
        // A server that came or went changes which context has focus and what it wants to see.
        self.ime.sync();
        self.select_window_events();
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
            self.take_ime_events();
            if redraw {
                if self.map_pending.get() {
                    // A window shown before its first frame maps once that frame is presented.
                    self.apply_map();
                } else if self.mapped.get() {
                    self.retire_first_frame();
                }
            }
        }
    }

    /// Maps the window the handler showed, with the frame it presented as its background, so
    /// the window never appears unpainted.
    fn apply_map(&self) {
        if !self.map_pending.replace(false) || self.exiting.get() {
            return;
        }
        let pixmap = self.first_frame.get();
        if pixmap != ffi::NONE {
            self.conn.set_background_pixmap(self.window, pixmap);
        }
        self.conn.map(self.window);
    }

    /// Once the mapped window has had a frame of its own, the background is no longer needed:
    /// exposed areas are presented by the app.
    fn retire_first_frame(&self) {
        let pixmap = self.first_frame.replace(ffi::NONE);
        if pixmap != ffi::NONE {
            self.conn.set_background_pixmap(self.window, ffi::NONE);
            self.conn.free_pixmap(pixmap);
        }
    }

    fn run_loop(
        &self,
        cx: &mut super::Context,
        handler: &mut Box<dyn ErasedHandler>,
    ) -> Option<Box<dyn Any + Send>> {
        // A composition's End has waited through a full batch already.
        let mut end_waited = false;
        // So has a due frame, for what arrived after it was asked for.
        let mut frame_waited = false;
        loop {
            // One X event at a time, delivered before the next is translated: what the handler
            // does about a click (focusing another editor, say) applies to the key after it.
            self.clipboard.borrow_mut().expire(&self.conn);
            let mut budget = MAX_BATCH;
            while budget > 0 && self.conn.pending() {
                let event = self.conn.next_event();
                budget = budget.saturating_sub(self.handle(event, budget));
                if let Some(payload) = self.deliver(cx, handler) {
                    return Some(payload);
                }
                if self.exiting.get() {
                    return None;
                }
            }
            // A full batch: more X events may be waiting.
            let full = budget == 0;
            // A stream of X events must not hold wakes back.
            self.poll_wakes();
            // A composition's end waits for the commit that may follow it among the events
            // still queued, for one more batch at most.
            if self.ime.end_pending.get() {
                if !full || end_waited || !self.conn.pending() {
                    self.ime.end_pending.set(false);
                    self.push(Event::Ime(ImeEvent::End));
                    end_waited = false;
                } else {
                    end_waited = true;
                }
            } else {
                end_waited = false;
            }
            if let Some(payload) = self.deliver(cx, handler) {
                return Some(payload);
            }
            if self.exiting.get() {
                return None;
            }
            let redraw =
                self.redraw.get() || self.exposed.get().is_some() || self.map_pending.get();
            // An animation requests a frame from every frame: wakes, and X events that change
            // what the frame shows (a resize, an expose), go first. They do so once, and not
            // after a full batch, so a stream of X events or wakes cannot hold the frame back.
            let frame_first = redraw && (full || frame_waited);
            if !frame_first && self.conn.pending() {
                frame_waited = redraw;
                continue;
            }
            if redraw {
                if !frame_first && self.wait(Some(Duration::ZERO)) {
                    frame_waited = true;
                    continue;
                }
                frame_waited = false;
                // Every event so far was delivered: requests made meanwhile merge into one frame.
                self.redraw.set(false);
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
            frame_waited = false;
            self.conn.flush();
            if self.conn.pending() {
                continue;
            }
            // An abandoned incremental transfer expires even if nothing else happens.
            let deadline = self.clipboard.borrow().deadline();
            self.wait(deadline.map(|d| d.saturating_duration_since(Instant::now())));
        }
    }

    /// Whether a key release is half of an auto-repeat, without detectable repeat: a release
    /// and a press of the key at the same time. Looked at before an input method sees it.
    fn repeat_release(&self, release: &XEvent) -> bool {
        if self.keyboard.borrow().detectable_repeat {
            return false;
        }
        // SAFETY: the caller passes a key release.
        let release = unsafe { release.key };
        self.conn.peek_event().is_some_and(|next| {
            next.kind() == ffi::KEY_PRESS && {
                // SAFETY: the type says this is a key event.
                let next = unsafe { next.key };
                next.keycode == release.keycode && next.time == release.time
            }
        })
    }

    /// Blocks until the connection or the wake pipe has something, or `timeout` passes.
    /// Queues a Wake if the pipe woke it. False on timeout.
    fn poll_wakes(&self) {
        let mut fds = [ffi::PollFd {
            fd: self.wake_read,
            events: ffi::POLLIN,
            revents: 0,
        }];
        // SAFETY: the array holds one live pollfd struct, as the count says.
        let ready = unsafe { ffi::poll(fds.as_mut_ptr(), 1, 0) };
        if ready > 0 && fds[0].revents != 0 {
            self.drain_wakes();
        }
    }

    fn wait(&self, timeout: Option<Duration>) -> bool {
        // Any Xlib call since the caller last looked, even a flush, may have read events into
        // Xlib's queue, where poll cannot see them.
        if self.conn.pending() {
            return true;
        }
        self.poll_connection(timeout)
    }

    /// Blocks until the server sends something or the wake pipe has something, or `timeout`
    /// passes, whatever Xlib holds queued already. False on timeout.
    fn poll_connection(&self, timeout: Option<Duration>) -> bool {
        let mut fds = [
            ffi::PollFd {
                fd: self.conn.fd(),
                events: ffi::POLLIN,
                revents: 0,
            },
            ffi::PollFd {
                fd: self.wake_read,
                events: ffi::POLLIN,
                revents: 0,
            },
        ];
        let ms = timeout.map_or(-1, |t| c_int::try_from(t.as_millis()).unwrap_or(c_int::MAX));
        // SAFETY: the array holds two live pollfd structs, as the count says.
        let ready = unsafe { ffi::poll(fds.as_mut_ptr(), 2, ms) };
        if ready < 0 {
            // EINTR and the like: the caller loops.
            return true;
        }
        if ready == 0 {
            return false;
        }
        if fds[1].revents != 0 {
            self.drain_wakes();
        }
        true
    }

    /// Empties the wake pipe, then lets the next wake write again, and queues one Wake for
    /// all of them, or what else it was written for.
    fn drain_wakes(&self) {
        let mut buffer = [0_u8; 64];
        loop {
            // SAFETY: the descriptor is the pipe's read end, open until teardown; the buffer's
            // length is passed.
            let read =
                unsafe { ffi::read(self.wake_read, buffer.as_mut_ptr().cast(), buffer.len()) };
            if read <= 0 {
                break;
            }
        }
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
            if event == crate::access::Event::Activated {
                self.access.set_origin(self.conn.origin(self.window));
            }
            self.push(Event::Access(event));
        }
    }

    /// Asks the window manager to put the window before the others. `token` is from the user's click,
    /// whose time it has.
    fn bring_up(&self, token: Option<&str>) {
        let time = token.and_then(click_time).unwrap_or(self.time.get());
        let mut event = XEvent::zeroed();
        event.client = ffi::XClientMessageEvent {
            type_: ffi::CLIENT_MESSAGE,
            serial: 0,
            send_event: ffi::TRUE,
            display: self.conn.dpy,
            window: self.window,
            message_type: self.wm.active_window,
            format: 32,
            // From an application, and none of its windows has the focus.
            data: [1, time.cast_signed(), 0, 0, 0],
        };
        let mask = ffi::SUBSTRUCTURE_REDIRECT_MASK | ffi::SUBSTRUCTURE_NOTIFY_MASK;
        self.conn.send_event(self.conn.root, mask, &mut event);
    }

    /// Translates one X event into queued events. Returns how many X events it took: more
    /// than one when it merged motion, up to `limit`.
    fn handle(&self, mut event: XEvent, limit: u32) -> u32 {
        let mut taken = 1;
        let original = event;
        let is_key = matches!(original.kind(), ffi::KEY_PRESS | ffi::KEY_RELEASE);
        if original.kind() == ffi::KEY_RELEASE && self.repeat_release(&original) {
            // No release at all: not for the input method either, which sees the press.
            return taken;
        }
        // With input methods disallowed (a password field, say), keys bypass the server; Xlib's
        // own method still composes dead keys.
        let filtered = if is_key && !self.ime.active() {
            false
        } else {
            self.conn.filter(&mut event)
        };
        self.take_ime_events();
        if self.ime.lost.replace(false) {
            // A replacement may have registered before the old server's window went.
            self.ime.servers_changed();
            self.take_ime_events();
        }
        match original.kind() {
            ffi::KEY_PRESS | ffi::KEY_RELEASE => {
                // SAFETY: the type says this is a key event.
                let key = unsafe { original.key };
                // SAFETY: as above, for the event after the input method saw it.
                let mut filtered_key = unsafe { event.key };
                self.note_time(key.time);
                self.key(key, &mut filtered_key, filtered);
            }
            _ if filtered => {}
            ffi::BUTTON_PRESS | ffi::BUTTON_RELEASE => {
                // SAFETY: the type says this is a button event, laid out as a key event.
                let button = unsafe { event.key };
                self.note_time(button.time);
                self.button(&button, event.kind() == ffi::BUTTON_PRESS);
            }
            ffi::MOTION_NOTIFY => {
                // SAFETY: the type says this is a motion event.
                let mut motion = unsafe { event.motion };
                // Only the latest position matters, within the batch.
                while taken < limit
                    && let Some(next) = self.conn.peek_event()
                    && next.kind() == ffi::MOTION_NOTIFY
                {
                    let next = self.conn.next_event();
                    taken += 1;
                    // SAFETY: the type says this is a motion event.
                    motion = unsafe { next.motion };
                }
                self.note_time(motion.time);
                self.push(Event::PointerMoved {
                    x: motion.x,
                    y: motion.y,
                });
            }
            ffi::ENTER_NOTIFY => {
                // SAFETY: the type says this is a crossing event.
                let crossing = unsafe { event.crossing };
                self.note_time(crossing.time);
                self.pointer_outside.set(false);
                // The pointer may rest where it entered: no motion need follow.
                self.push(Event::PointerMoved {
                    x: crossing.x,
                    y: crossing.y,
                });
            }
            ffi::LEAVE_NOTIFY => {
                // SAFETY: the type says this is a crossing event.
                let crossing = unsafe { event.crossing };
                self.pointer_outside.set(true);
                if crossing.mode == ffi::NOTIFY_GRAB && self.buttons.get() != 0 {
                    // Another client grabbed the pointer in the middle of a drag.
                    self.buttons.set(0);
                    self.push(Event::PointerCaptureLost);
                    self.push(Event::PointerLeft);
                } else if crossing.mode == ffi::NOTIFY_NORMAL && self.buttons.get() == 0 {
                    self.push(Event::PointerLeft);
                }
            }
            ffi::FOCUS_IN | ffi::FOCUS_OUT => {
                // SAFETY: the type says this is a focus event.
                let focus = unsafe { event.focus };
                let ignored = matches!(focus.mode, ffi::NOTIFY_GRAB | ffi::NOTIFY_UNGRAB)
                    || matches!(
                        focus.detail,
                        ffi::NOTIFY_INFERIOR
                            | ffi::NOTIFY_POINTER
                            | ffi::NOTIFY_POINTER_ROOT
                            | ffi::NOTIFY_DETAIL_NONE
                    );
                if !ignored {
                    self.set_focused(event.kind() == ffi::FOCUS_IN);
                }
            }
            ffi::EXPOSE => {
                // SAFETY: the type says this is an expose event.
                let expose = unsafe { event.expose };
                let rect = Rect {
                    x: expose.x,
                    y: expose.y,
                    width: u32::try_from(expose.width).unwrap_or(0),
                    height: u32::try_from(expose.height).unwrap_or(0),
                };
                self.exposed.set(Some(union(self.exposed.get(), rect)));
            }
            ffi::CONFIGURE_NOTIFY => {
                // SAFETY: the type says this is a configure event.
                let configure = unsafe { event.configure };
                if configure.window == self.window {
                    if self.access.is_active() {
                        self.access.set_origin(self.conn.origin(self.window));
                    }
                    let size = (
                        u32::try_from(configure.width).unwrap_or(1),
                        u32::try_from(configure.height).unwrap_or(1),
                    );
                    if size != self.size.replace(size) {
                        self.push(Event::Resized {
                            width: size.0,
                            height: size.1,
                        });
                    }
                }
            }
            ffi::MAP_NOTIFY => {
                // SAFETY: the type says this is a map event.
                if unsafe { event.map }.window == self.window {
                    self.mapped.set(true);
                    if !self.visible.get() {
                        // The window manager mapped it after the app hid it.
                        self.conn.withdraw(self.window);
                    }
                }
            }
            ffi::UNMAP_NOTIFY => {
                // SAFETY: the type says this is an unmap event, laid out as a map event.
                if unsafe { event.map }.window == self.window {
                    self.mapped.set(false);
                    if self.buttons.replace(0) != 0 {
                        self.push(Event::PointerCaptureLost);
                    }
                }
            }
            ffi::PROPERTY_NOTIFY => {
                // SAFETY: the type says this is a property event.
                let property = unsafe { event.property };
                self.note_time(property.time);
                if property.window == self.first_root && property.atom == self.xim_servers {
                    self.ime.servers_changed();
                    self.take_ime_events();
                }
                if property.window == self.first_root && property.atom == ffi::XA_RESOURCE_MANAGER {
                    self.rescale();
                } else {
                    self.clipboard
                        .borrow_mut()
                        .property_changed(&self.conn, &property);
                }
            }
            ffi::SELECTION_REQUEST => {
                // SAFETY: the type says this is a selection request.
                let request = unsafe { event.selection_request };
                self.clipboard
                    .borrow_mut()
                    .answer(&self.conn, &self.atoms, self.window, &request);
            }
            ffi::SELECTION_CLEAR => {
                // SAFETY: the type says this is a selection clear.
                let clear = unsafe { event.selection_clear };
                // A clear can be older than taking the selection back, even within the same
                // server millisecond: only the server knows who owns it now.
                if clear.selection == self.atoms.clipboard
                    && self.conn.selection_owner(self.atoms.clipboard) != self.window
                {
                    self.clipboard.borrow_mut().lost();
                }
            }
            ffi::CLIENT_MESSAGE => {
                // SAFETY: the type says this is a client message.
                let message = unsafe { event.client };
                if message.message_type == self.wm.protocols && message.format == 32 {
                    let protocol = message.data[0] as Atom;
                    if protocol == self.wm.delete_window {
                        self.push(Event::CloseRequested);
                    } else if protocol == self.wm.ping {
                        // Answer the window manager's liveness check.
                        let mut reply = event;
                        reply.client.window = self.conn.root;
                        let mask = (1 << 19) | (1 << 20);
                        self.conn.send_event(self.conn.root, mask, &mut reply);
                    }
                } else {
                    self.drop_message(&message);
                }
            }
            ffi::MAPPING_NOTIFY => {
                self.conn.refresh_keyboard(&mut event);
                let masks = self.conn.alt_and_logo_masks();
                let mut keyboard = self.keyboard.borrow_mut();
                (keyboard.alt_mask, keyboard.logo_mask) = masks;
            }
            _ => {}
        }
        taken
    }

    fn note_time(&self, time: ffi::Time) {
        if time != ffi::CURRENT_TIME {
            self.time.set(time);
        }
    }

    fn set_focused(&self, focused: bool) {
        if self.focused.replace(focused) == focused {
            return;
        }
        if !focused {
            // Keys released in another window never reach this one.
            let mut keyboard = self.keyboard.borrow_mut();
            keyboard.held.clear();
            keyboard.taken.clear();
        }
        self.ime.set_focus(focused);
        self.take_ime_events();
        self.push(Event::Focused(focused));
    }

    fn key(&self, key: ffi::XKeyEvent, filtered_key: &mut ffi::XKeyEvent, filtered: bool) {
        let pressed = key.type_ == ffi::KEY_PRESS;
        let keycode = key.keycode;
        if keycode == 0 {
            // A carrier for text an input method committed or a compose sequence typed.
            if pressed && !filtered {
                self.text(filtered_key, true);
            }
            return;
        }
        let scancode = keys::scancode(keycode.saturating_sub(8));
        let (alt_mask, logo_mask) = {
            let keyboard = self.keyboard.borrow();
            (keyboard.alt_mask, keyboard.logo_mask)
        };
        let mut modifiers = keys::modifiers(key.state, alt_mask, logo_mask);
        let serving = self.ime.serving();
        let route = self.keyboard.borrow_mut().route(
            keycode,
            pressed,
            key.time,
            filtered && serving,
            serving,
        );
        let (repeat, release_at_once) = match route {
            Route::Drop => return,
            Route::Ime { repeat } => {
                self.push(Event::Key(KeyEvent {
                    key: Key::ImeProcess,
                    scancode,
                    pressed,
                    repeat,
                    modifiers,
                }));
                return;
            }
            Route::Key {
                repeat,
                release_at_once,
            } => (repeat, release_at_once),
        };
        let name = if pressed {
            let group = c_int::try_from((key.state >> 13) & 3).unwrap_or(0);
            let mut base = self.conn.keysym(keycode, group, 0);
            if !char::from_u32(u32::try_from(base).unwrap_or(0))
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                // A shortcut letter from another layout of the key, as Windows gives VK_K for
                // the K key whatever the layout.
                if let Some(latin) = (0..4).map(|g| self.conn.keysym(keycode, g, 0)).find(|&k| {
                    char::from_u32(u32::try_from(k).unwrap_or(0))
                        .is_some_and(|c| c.is_ascii_alphabetic())
                }) {
                    base = latin;
                }
            }
            let mut copy = key;
            let (actual, _) = self.conn.lookup(&mut copy);
            self.keyboard
                .borrow_mut()
                .press(keycode, &mut modifiers, || {
                    let class = keys::modifier_key(actual).or_else(|| keys::modifier_key(base));
                    (class, keys::key(base, actual))
                })
        } else {
            self.keyboard
                .borrow_mut()
                .release(keycode, &mut modifiers)
                .unwrap_or(Key::ImeProcess)
        };
        if pressed && self.ime.end_pending.replace(false) {
            // A key the server did not take: the composition before it is over, whatever
            // commit came with it already.
            self.push(Event::Ime(ImeEvent::End));
        }
        self.push(Event::Key(KeyEvent {
            key: name,
            scancode,
            pressed,
            repeat,
            modifiers,
        }));
        // A key Xlib's own method took types through the keycode-0 event it sends.
        if pressed && !filtered {
            self.text(filtered_key, false);
        }
        if release_at_once {
            let name = self
                .keyboard
                .borrow_mut()
                .release(keycode, &mut modifiers)
                .unwrap_or(name);
            self.push(Event::Key(KeyEvent {
                key: name,
                scancode,
                pressed: false,
                repeat: false,
                modifiers,
            }));
        }
    }

    /// The text a key press typed. What a server sent (a keycode-0 `carrier`) or what is typed
    /// during a composition is a commit. Anything else is characters, including a letter Xlib's
    /// own method composed, as Windows types a dead key's letter.
    fn text(&self, key: &mut ffi::XKeyEvent, carrier: bool) {
        let (text, committed) = if carrier {
            // The context that sent it holds the text. Xlib's own method keeps its last letter,
            // so it is asked only while it is the one keys go through.
            let serving = self.ime.serving();
            let found = self
                .ime
                .carrier_contexts()
                .filter(|&(_, server)| server || !serving)
                .find_map(|(ic, server)| {
                    let text = self.lookup_chars(ic, key);
                    (!text.is_empty()).then_some((text, server))
                });
            let Some(found) = found else {
                return;
            };
            found
        } else {
            let text = match self.ime.ic() {
                Some(ic) => self.lookup_chars(ic, key),
                None => self.keysym_text(key),
            };
            (text, false)
        };
        let text: String = text.chars().filter(|&c| keys::is_text(c)).collect();
        if text.is_empty() {
            return;
        }
        if committed || self.ime.composing.get() {
            self.push(Event::Ime(ImeEvent::Commit(text)));
            if self.ime.end_pending.replace(false) {
                self.push(Event::Ime(ImeEvent::End));
            }
            return;
        }
        // A composition that ended with no commit ends before this text.
        if self.ime.end_pending.replace(false) {
            self.push(Event::Ime(ImeEvent::End));
        }
        // A shortcut types nothing, as on Windows: Control or Alt with a key. AltGr is neither,
        // so it still types.
        let alt_mask = self.keyboard.borrow().alt_mask;
        if key.state & (ffi::CONTROL_MASK | alt_mask) != 0 {
            return;
        }
        for c in text.chars() {
            self.push(Event::Char(c));
        }
    }

    /// The characters a context gives for a key event.
    fn lookup_chars(&self, ic: ffi::XIC, key: &mut ffi::XKeyEvent) -> String {
        let (status, _, text) = self.ime.lookup(ic, key);
        self.take_ime_events();
        if matches!(status, ffi::X_LOOKUP_CHARS | ffi::X_LOOKUP_BOTH) {
            text
        } else {
            String::new()
        }
    }

    /// The text of a key with no context.
    fn keysym_text(&self, key: &mut ffi::XKeyEvent) -> String {
        // The keysym says which character it is; Xlib's text is in the locale's encoding,
        // which need not be UTF-8.
        let (keysym, bytes) = self.conn.lookup(key);
        keys::keysym_char(keysym)
            .map(String::from)
            .or_else(|| String::from_utf8(bytes).ok())
            .unwrap_or_default()
    }

    fn button(&self, event: &ffi::XKeyEvent, pressed: bool) {
        let number = event.keycode;
        let (x, y) = (event.x, event.y);
        let wheel = match number {
            4 => Some((0.0, 1.0)),
            5 => Some((0.0, -1.0)),
            6 => Some((-1.0, 0.0)),
            7 => Some((1.0, 0.0)),
            _ => None,
        };
        if let Some((dx, dy)) = wheel {
            if pressed {
                self.push(Event::Wheel { dx, dy, x, y });
            }
            return;
        }
        let Some(button) = button(number) else {
            return;
        };
        let bit = 1_u16 << number.min(15);
        let held = self.buttons.get();
        self.buttons
            .set(if pressed { held | bit } else { held & !bit });
        self.push(Event::PointerButton {
            button,
            pressed,
            x,
            y,
        });
        if !pressed && self.buttons.get() == 0 && self.pointer_outside.get() {
            // The drag that kept the pointer ended outside the window.
            self.push(Event::PointerLeft);
        }
    }

    /// Takes a new scale from the resource database: the window keeps its logical size.
    fn rescale(&self) {
        let scale = parse_dpi(&self.conn.resource_manager()).map_or(1.0, |dpi| dpi / 96.0);
        let old = self.scale.get();
        if (scale - old).abs() < f32::EPSILON {
            return;
        }
        self.scale.set(scale);
        let (w, h) = self.size.get();
        let logical = (
            (w as f32 / old).round() as u32,
            (h as f32 / old).round() as u32,
        );
        let size = scaled(logical, scale);
        if let Some(min) = self.min_size {
            self.conn.set_min_size(self.window, scaled(min, scale));
        }
        self.push(Event::ScaleFactorChanged { scale });
        if size != self.size.replace(size) {
            self.conn.resize(self.window, size);
            self.push(Event::Resized {
                width: size.0,
                height: size.1,
            });
        }
    }

    fn set_title(&self, title: &str) {
        self.access.set_title(title);
        let utf8 = self.atoms.utf8_string;
        self.conn.set_bytes(
            self.window,
            self.wm.net_wm_name,
            utf8,
            title.as_bytes(),
            false,
        );
        // WM_NAME in Latin-1 where the title fits, else in UTF-8, which window managers read.
        let latin1: Option<Vec<u8>> = title
            .chars()
            .map(|c| u8::try_from(u32::from(c)).ok())
            .collect();
        match latin1 {
            Some(bytes) => self
                .conn
                .set_bytes(self.window, 39, ffi::XA_STRING, &bytes, false),
            None => self
                .conn
                .set_bytes(self.window, 39, utf8, title.as_bytes(), false),
        }
        let _ = c_string;
    }

    /// Waits for an event `matches` accepts, handling the others as usual, up to `timeout`.
    fn wait_for(&self, timeout: Duration, matches: impl Fn(&XEvent) -> bool) -> Option<XEvent> {
        let deadline = Instant::now() + timeout;
        let roots = [self.conn.root, self.first_root];
        loop {
            let queued = self.conn.pending_count();
            // Other clients' clipboard requests are answered meanwhile. Every other event stays
            // in Xlib's queue, in order, for the loop: handling it here could call into an
            // input method server, from inside the handler's call, and an input method puts
            // the keys it hands back at the head of that queue.
            let event = self.conn.take_event(&mut |event| {
                matches(event)
                    || match event.kind() {
                        ffi::SELECTION_REQUEST | ffi::SELECTION_CLEAR => true,
                        // SAFETY: the type says this is a property event.
                        ffi::PROPERTY_NOTIFY => !roots.contains(&unsafe { event.property }.window),
                        _ => false,
                    }
            });
            if let Some(event) = event {
                if matches(&event) {
                    return Some(event);
                }
                self.handle(event, MAX_BATCH);
                if Instant::now() >= deadline {
                    return None;
                }
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            // Xlib may have taken in events after it last looked, even while flushing, and
            // poll cannot see those: look again until nothing new came in.
            if self.conn.pending_count() != queued {
                continue;
            }
            if !self.poll_connection(Some(deadline - now)) {
                return None;
            }
        }
    }

    /// A server timestamp for now: the time of a property change on the window, waited for up
    /// to `timeout`.
    fn server_time(&self, timeout: Duration) -> ffi::Time {
        let (window, atom) = (self.window, self.wm.time);
        self.conn
            .set_bytes(window, atom, ffi::XA_INTEGER, &[], true);
        let event = self.wait_for(timeout, |e| {
            if e.kind() != ffi::PROPERTY_NOTIFY {
                return false;
            }
            // SAFETY: the type says this is a property event.
            let p = unsafe { e.property };
            p.window == window && p.atom == atom
        });
        // SAFETY: the event matched as a property event.
        event.map_or(self.time.get(), |e| unsafe { e.property }.time)
    }

    fn clipboard_text(&self) -> Option<String> {
        let atoms = self.atoms;
        let owner = self.conn.selection_owner(atoms.clipboard);
        if owner == self.window
            && let Some(text) = self.clipboard.borrow().owned_text()
        {
            return Some(text);
        }
        if owner == ffi::NONE {
            return None;
        }
        // A paste blocks the window: it ends after PASTE_TIMEOUT, however the owner paces it.
        let deadline = Instant::now() + PASTE_TIMEOUT;
        for target in [atoms.utf8_string, ffi::XA_STRING] {
            let time = self.server_time(CLIPBOARD_TIMEOUT);
            // A window of its own for each conversion: an owner still writing after the paste
            // gave up writes to a window that is gone, never into the next paste.
            let requestor = self.conn.create_requestor(self.window);
            let place = (requestor, atoms.reply);
            let read = self.convert(atoms.clipboard, target, place, time, deadline);
            self.conn.destroy_window(requestor);
            match read {
                Conversion::Read(kind, text) => {
                    return clipboard::decode(kind, atoms.utf8_string, &text);
                }
                Conversion::Refused => {}
                Conversion::Failed => return None,
            }
        }
        None
    }

    /// Asks the owner of a selection for it as `target`, in a property of the window `requestor`,
    /// and reads the reply.
    fn convert(
        &self,
        selection: Atom,
        target: Atom,
        (requestor, property): (Window, Atom),
        time: ffi::Time,
        deadline: Instant,
    ) -> Conversion {
        self.conn
            .convert_selection(selection, target, property, requestor, time);
        let Some(reply) = self.wait_until(deadline, |e| {
            if e.kind() != ffi::SELECTION_NOTIFY {
                return false;
            }
            // SAFETY: the type says this is a selection notify.
            let s = unsafe { e.selection };
            s.requestor == requestor
                && s.selection == selection
                && s.target == target
                && s.time == time
        }) else {
            return Conversion::Failed;
        };
        // SAFETY: the event matched as a selection notify.
        let reply = unsafe { reply.selection };
        if reply.property != property {
            // Refused (None), or written somewhere we did not ask for.
            return Conversion::Refused;
        }
        self.read_reply(requestor, property, deadline)
            .map_or(Conversion::Failed, |(kind, data)| {
                Conversion::Read(kind, data)
            })
    }

    /// Waits for an event as [`wait_for`](Self::wait_for) does, a reply at a time, until
    /// `deadline` at the latest.
    fn wait_until(&self, deadline: Instant, matches: impl Fn(&XEvent) -> bool) -> Option<XEvent> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        self.wait_for(left.min(CLIPBOARD_TIMEOUT), matches)
    }

    /// Reads a selection reply from the requestor's property, incrementally if the owner chose
    /// so.
    fn read_reply(
        &self,
        requestor: Window,
        property: Atom,
        deadline: Instant,
    ) -> Option<(Atom, Vec<u8>)> {
        let value = self
            .conn
            .get_property(requestor, property, false, CLIPBOARD_LIMIT)?;
        if value.type_ != self.atoms.incr {
            if value.remaining != 0 || value.format != 8 {
                return None;
            }
            // Deleting the reply tells the owner it was read.
            self.conn.delete_property(requestor, property);
            return Some((value.type_, value.bytes));
        }
        // INCR announces the size as one 32-bit item. Anything else is refused before it is
        // acknowledged, so the owner waits for a deletion that never comes and gives up.
        if value.format != 32 || value.longs.len() != 1 || value.remaining != 0 {
            return None;
        }
        // Deleting the announcement asks for the first chunk.
        self.conn.delete_property(requestor, property);
        let mut data = Vec::new();
        let mut type_ = ffi::NONE;
        loop {
            self.wait_until(deadline, |e| {
                if e.kind() != ffi::PROPERTY_NOTIFY {
                    return false;
                }
                // SAFETY: the type says this is a property event.
                let p = unsafe { e.property };
                p.window == requestor && p.atom == property && p.state == ffi::PROPERTY_NEW_VALUE
            })?;
            let chunk = self
                .conn
                .get_property(requestor, property, true, CLIPBOARD_LIMIT)?;
            if chunk.type_ == ffi::NONE {
                // The property is gone: the owner broke off.
                return None;
            }
            if chunk.format != 8
                || chunk.remaining != 0
                || (type_ != ffi::NONE && chunk.type_ != type_)
            {
                return None;
            }
            type_ = chunk.type_;
            if chunk.bytes.is_empty() {
                return Some((type_, data));
            }
            data.extend_from_slice(&chunk.bytes);
            if data.len() > CLIPBOARD_LIMIT {
                return None;
            }
        }
    }

    fn set_clipboard_text(&self, text: &str) -> Result<(), Error> {
        let time = self.server_time(CLIPBOARD_TIMEOUT);
        self.conn
            .set_selection_owner(self.atoms.clipboard, self.window, time);
        if self.conn.selection_owner(self.atoms.clipboard) != self.window {
            return Err(os("XSetSelectionOwner", 0));
        }
        self.clipboard.borrow_mut().own(text, time);
        Ok(())
    }

    fn cursor_for(&self, cursor: Cursor) -> ffi::Cursor {
        if let Some(&c) = self.cursors.borrow().get(&cursor) {
            return c;
        }
        let shape = match cursor {
            Cursor::Text => ffi::XC_XTERM,
            Cursor::Pointer => ffi::XC_HAND2,
            Cursor::ResizeHorizontal => ffi::XC_SB_H_DOUBLE_ARROW,
            Cursor::ResizeVertical => ffi::XC_SB_V_DOUBLE_ARROW,
            Cursor::NotAllowed => ffi::XC_CIRCLE,
            Cursor::Wait => ffi::XC_WATCH,
            _ => ffi::XC_LEFT_PTR,
        };
        let c = self.conn.font_cursor(shape);
        self.cursors.borrow_mut().insert(cursor, c);
        c
    }

    /// Asks a clipboard manager, if one runs, to keep the copied text once the window is
    /// gone, and answers its requests until it has (the freedesktop.org clipboard manager
    /// convention), as Windows keeps clipboard data after its owner exits.
    fn hand_over_clipboard(&self) {
        let atoms = self.atoms;
        if !self.clipboard.borrow().owns()
            || self.conn.selection_owner(atoms.clipboard) != self.window
            || self.conn.selection_owner(atoms.clipboard_manager) == ffi::NONE
        {
            return;
        }
        // One limit for the timestamp and the manager's answer.
        let start = Instant::now();
        let time = self.server_time(HANDOVER_TIMEOUT);
        let left = HANDOVER_TIMEOUT.saturating_sub(start.elapsed());
        if left.is_zero() {
            return;
        }
        self.conn.convert_selection(
            atoms.clipboard_manager,
            atoms.save_targets,
            atoms.reply,
            self.window,
            time,
        );
        let window = self.window;
        self.wait_for(left, |e| {
            if e.kind() != ffi::SELECTION_NOTIFY {
                return false;
            }
            // SAFETY: the type says this is a selection notify.
            let s = unsafe { e.selection };
            s.requestor == window && s.selection == atoms.clipboard_manager
        });
    }

    fn teardown(&self) {
        self.exiting.set(true);
        // Before the wake pipe closes: waiting for the manager polls it.
        self.hand_over_clipboard();
        {
            let mut state = self
                .wake
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(fd) = state.fd.take() {
                // SAFETY: the write end is closed once, under the lock wake takes.
                unsafe { ffi::close(fd) };
            }
        }
        // SAFETY: the read end is closed once; nothing reads it after the loop.
        unsafe { ffi::close(self.wake_read) };
        // A server that went away while the window closed must be known as gone, or closing
        // its context would wait for it forever: Xlib learns it from the destroy notification
        // of the server's window, through its filter.
        self.conn.sync();
        while let Some(mut event) = self
            .conn
            .take_event(&mut |event| event.kind() == ffi::DESTROY_NOTIFY)
        {
            self.conn.filter(&mut event);
        }
        self.ime.close();
        let cursors: Vec<ffi::Cursor> = self.cursors.borrow_mut().drain().map(|(_, c)| c).collect();
        for cursor in cursors {
            self.conn.free_cursor(cursor);
        }
        self.retire_first_frame();
        self.conn.free_gc(self.gc);
        self.conn.destroy_window(self.window);
        self.conn.free_colormap(self.colormap);
        self.conn.sync();
        self.conn.close();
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
        let inner = &self.inner;
        if inner.map_pending.get() {
            // The frame that shows the window: kept as its background until it is up. The
            // frame holds every pixel, so all of it goes there, whatever the damage.
            let size = (frame.width(), frame.height());
            if size.0 > 0x7fff || size.1 > 0x7fff {
                // X sizes are 16-bit: BadValue.
                return Err(os("XCreatePixmap", 2));
            }
            let mut pixmap = inner.first_frame.get();
            if pixmap != ffi::NONE && inner.first_frame_size.get() != size {
                inner.conn.free_pixmap(pixmap);
                inner.first_frame.set(ffi::NONE);
                pixmap = ffi::NONE;
            }
            if pixmap == ffi::NONE {
                let created = inner.conn.create_pixmap(inner.window, size, inner.depth);
                // Checked before anything is drawn into it, so the errors those draws would
                // cause cannot crowd this one out.
                inner.conn.sync();
                if let Some(error) = inner.conn.take_error_from(&[ffi::X_CREATE_PIXMAP]) {
                    return Err(os("XCreatePixmap", u32::from(error.code)));
                }
                pixmap = created;
                inner.first_frame.set(pixmap);
                inner.first_frame_size.set(size);
            }
            let whole = [Rect {
                x: 0,
                y: 0,
                width: frame.width(),
                height: frame.height(),
            }];
            let put = present::put(
                &inner.conn,
                pixmap,
                inner.gc,
                inner.depth,
                inner.masks,
                frame,
                &whole,
            );
            // The window shows this pixmap the moment it maps: keep it only if the frame
            // reached it.
            inner.conn.sync();
            let failed = inner.conn.take_error_from(&[ffi::X_PUT_IMAGE]);
            if !put || failed.is_some() {
                inner.conn.free_pixmap(pixmap);
                inner.first_frame.set(ffi::NONE);
                return Err(failed.map_or(os("XInitImage", 0), |error| {
                    os("XPutImage", u32::from(error.code))
                }));
            }
        }
        let put = present::put(
            &inner.conn,
            inner.window,
            inner.gc,
            inner.depth,
            inner.masks,
            frame,
            damage,
        );
        if !put {
            return Err(os("XInitImage", 0));
        }
        // The server reports errors later: one for an earlier frame surfaces here.
        if let Some(error) = inner.conn.take_error_from(&[ffi::X_PUT_IMAGE]) {
            return Err(os("XPutImage", u32::from(error.code)));
        }
        Ok(())
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        let inner = &self.inner;
        if inner.visible.replace(visible) == visible {
            return;
        }
        if visible {
            // Mapped after the next frame, which becomes its background: the frame being drawn,
            // when shown from a `RedrawRequested`, else one the loop asks for.
            inner.map_pending.set(true);
        } else {
            inner.map_pending.set(false);
            inner.conn.withdraw(inner.window);
        }
    }

    pub(crate) fn set_title(&mut self, title: &str) {
        self.inner.set_title(title);
    }

    pub(crate) fn set_dark_title_bar(&mut self, dark: bool) {
        self.inner.set_dark_title_bar(dark);
    }

    pub(crate) fn set_access_tree(&mut self, tree: crate::access::Tree) {
        self.inner.access.set_tree(tree);
    }

    pub(crate) fn announce(&mut self, text: &str) {
        self.inner.access.announce(text);
    }

    pub(crate) fn set_cursor(&mut self, cursor: Cursor) {
        if self.inner.cursor.replace(cursor) != cursor {
            let c = self.inner.cursor_for(cursor);
            self.inner.conn.define_cursor(self.inner.window, c);
        }
    }

    pub(crate) fn set_ime_allowed(&mut self, allowed: bool) {
        let inner = &self.inner;
        if inner.ime_allowed.replace(allowed) == allowed {
            return;
        }
        if !allowed && inner.ime.composing.get() {
            // Keep what the user typed: it arrives after the current event.
            let text = inner.ime.reset().unwrap_or_default();
            inner.take_ime_events();
            if inner.ime.composing.replace(false) || inner.ime.end_pending.get() {
                if !text.is_empty() {
                    inner.push(Event::Ime(ImeEvent::Commit(text)));
                }
                inner.ime.end_pending.set(false);
                inner.push(Event::Ime(ImeEvent::End));
            }
        }
        inner.ime.set_allowed(allowed);
        inner.take_ime_events();
    }

    pub(crate) fn set_ime_cursor_area(&mut self, area: Rect) {
        let bottom = area
            .y
            .saturating_add(i32::try_from(area.height).unwrap_or(i32::MAX));
        self.inner.ime.set_spot(area.x, bottom);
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
        let parent = format!("x11:{:x}", self.inner.window);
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
        let state = self
            .target
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(fd) = state.fd {
            write_wake(fd);
        }
    }

    pub(crate) fn wake(&self) -> bool {
        let mut state = self
            .target
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(fd) = state.fd else {
            return false;
        };
        if !state.pending {
            state.pending = true;
            write_wake(fd);
        }
        true
    }
}

/// Writes to the wake pipe, whose state the caller has locked.
fn write_wake(fd: c_int) {
    let byte = 1_u8;
    // SAFETY: the write end is open while the lock is held; a full pipe already wakes the loop,
    // so a failed write loses nothing.
    unsafe { ffi::write(fd, (&raw const byte).cast(), 1) };
}
