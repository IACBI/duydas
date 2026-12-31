//! X11 backend tests. The event-loop tests talk to a real X server, Xvfb in CI, where
//! DUYDAS_REQUIRE_X11 turns a missing server into a failure instead of a skip. They hold one
//! lock because they share the server's focus, pointer and resources; nextest runs them one at
//! a time through the `x-server` test group.

use std::ffi::{CStr, c_int, c_uint, c_ulong, c_void};
use std::panic;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::clipboard::Atoms;
use super::conn::Conn;
use super::ffi::{self, Bool, Display, KeySym, Window, XEvent};
use super::present::{self, Masks};
use super::{Inner, button, click_time, keys, parse_dpi, scaled};
use crate::window::notices;
use crate::window::portal::tests::Desktop;
use crate::window::{
    self, ColorScheme, Context, Error, Event, Frame, Handler, IconImage, Key, KeyEvent, Modifiers,
    PointerButton, Rect, WindowOptions,
};

static SERVER: Mutex<()> = Mutex::new(());

/// Runs a window on this backend, whatever session the tests run in.
fn run<H: Handler + 'static>(options: WindowOptions, handler: H) -> Result<H, Error> {
    super::run(&options, handler)
}

/// Holds the X server for one test, or None to skip the test where there is no server.
fn x_server() -> Option<MutexGuard<'static, ()>> {
    if std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty()) {
        assert!(
            std::env::var_os("DUYDAS_REQUIRE_X11").is_none(),
            "DUYDAS_REQUIRE_X11 is set, but DISPLAY is not"
        );
        return None;
    }
    let guard = SERVER.lock().unwrap_or_else(PoisonError::into_inner);
    static UP: OnceLock<()> = OnceLock::new();
    UP.get_or_init(keep_the_server_up);
    Some(guard)
}

/// Xvfb resets when its last client leaves and refuses connections meanwhile, so one
/// connection stays open for the process (CI also passes -noreset, since nextest runs each test
/// in a process of its own). xvfb-run can also start the tests a moment before its server
/// takes connections.
fn keep_the_server_up() {
    let x = ffi::xlib().expect("libX11");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(conn) = Conn::open(x) {
            // Never closed: the process's exit closes it.
            let _ = conn;
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the X server never took a connection"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A function the tests need beyond the backend's table.
fn symbol<F: Copy>(library: &CStr, name: &CStr) -> F {
    assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
    // SAFETY: a library name and flags; the handle is kept for the process.
    let handle = unsafe { ffi::dlopen(library.as_ptr(), ffi::RTLD_NOW | ffi::RTLD_LOCAL) };
    assert!(!handle.is_null(), "{library:?} is not installed");
    // SAFETY: a live handle and a symbol name.
    let address = unsafe { ffi::dlsym(handle, name.as_ptr()) };
    assert!(!address.is_null(), "{name:?} is missing");
    // SAFETY: the caller names F as the symbol's function pointer type.
    unsafe { std::mem::transmute_copy(&address) }
}

type GetImage = unsafe extern "C" fn(
    *mut Display,
    ffi::Drawable,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_ulong,
    c_int,
) -> *mut ffi::XImage;
type SetInputFocus = unsafe extern "C" fn(*mut Display, Window, c_int, ffi::Time) -> c_int;
type TranslateCoordinates = unsafe extern "C" fn(
    *mut Display,
    Window,
    Window,
    c_int,
    c_int,
    *mut c_int,
    *mut c_int,
    *mut Window,
) -> Bool;
type GetRepeatRate = unsafe extern "C" fn(*mut Display, c_uint, *mut c_uint, *mut c_uint) -> Bool;
type SetRepeatRate = unsafe extern "C" fn(*mut Display, c_uint, c_uint, c_uint) -> Bool;
const USE_CORE_KBD: c_uint = 0x0100;
type GetGeometry = unsafe extern "C" fn(
    *mut Display,
    ffi::Drawable,
    *mut Window,
    *mut c_int,
    *mut c_int,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
) -> c_int;
type FakeKey = unsafe extern "C" fn(*mut Display, c_uint, Bool, c_ulong) -> c_int;
type FakeMotion = unsafe extern "C" fn(*mut Display, c_int, c_int, c_int, c_ulong) -> c_int;

const X11: &CStr = c"libX11.so.6";
/// The predefined atom of the window manager's size hints.
const WM_NORMAL_HINTS: ffi::Atom = 40;
const XTST: &CStr = c"libXtst.so.6";

fn inner(cx: &Context) -> Rc<Inner> {
    let crate::window::imp::Context::X11(cx) = cx.imp() else {
        panic!("the X11 tests run on the X11 backend");
    };
    Rc::clone(&cx.inner)
}

/// One pixel of a window, as the server holds it.
fn pixel(conn: &Conn, window: Window, x: i32, y: i32) -> u32 {
    let get_image: GetImage = symbol(X11, c"XGetImage");
    // SAFETY: a live display and window, a 1×1 area inside the window, all planes.
    let image = unsafe { get_image(conn.dpy, window, x, y, 1, 1, c_ulong::MAX, ffi::Z_PIXMAP) };
    assert!(!image.is_null(), "XGetImage failed");
    // SAFETY: image is the live image XGetImage returned.
    let funcs = unsafe { (*image).f };
    let get_pixel = funcs.get_pixel.expect("get_pixel");
    let destroy = funcs.destroy_image.expect("destroy_image");
    // SAFETY: (0, 0) lies inside the live image.
    let value = unsafe { get_pixel(image, 0, 0) };
    // SAFETY: the image is destroyed once, by its own function.
    unsafe { destroy(image) };
    u32::try_from(value & 0x00FF_FFFF).expect("24 bits")
}

fn keycode(conn: &Conn, keysym: KeySym) -> u32 {
    (8..=255)
        .find(|&code| conn.keysym(code, 0, 0) == keysym)
        .expect("the keymap has the key")
}

fn present_solid(cx: &mut Context, color: u32, damage: Option<Rect>) {
    let (width, height) = cx.size();
    let pixels = vec![color; width as usize * height as usize];
    let frame = Frame::new(&pixels, width, height).expect("frame");
    let whole = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    cx.present(frame, &[damage.unwrap_or(whole)])
        .expect("present");
}

fn close_message(inner: &Inner) -> XEvent {
    let mut event = XEvent::zeroed();
    event.client = ffi::XClientMessageEvent {
        type_: ffi::CLIENT_MESSAGE,
        serial: 0,
        send_event: ffi::TRUE,
        display: inner.conn.dpy,
        window: inner.window,
        message_type: inner.wm.protocols,
        format: 32,
        data: [inner.wm.delete_window as _, 0, 0, 0, 0],
    };
    event
}

#[test]
fn a_startup_id_has_the_time_of_the_click() {
    assert_eq!(click_time("gnome-shell-1-pc-2_TIME123456"), Some(123_456));
    assert_eq!(click_time("a_TIME1_TIME2"), Some(2));
    assert_eq!(click_time("a_TIME"), None);
    assert_eq!(click_time("a_TIME-1"), None);
    // The X server would take these for no time at all.
    assert_eq!(click_time("a_TIME0"), None);
    assert_eq!(click_time("a_TIME4294967296"), None);
    assert_eq!(click_time("3b6e"), None);
}

#[test]
fn dpi_comes_from_the_resource_database() {
    assert_eq!(parse_dpi("Xft.antialias:\t1\nXft.dpi:\t144\n"), Some(144.0));
    assert_eq!(parse_dpi("Xft.dpi: 96.5"), Some(96.5));
    assert_eq!(parse_dpi("Xft.dpix:\t144\n*.dpi:\t120"), None);
    assert_eq!(
        parse_dpi("Xft.dpi:\t-1\nXft.dpi:\tNaN\nXft.dpi:\tinf"),
        None
    );
    assert_eq!(parse_dpi("Xft.dpi:\t0\nXft.dpi:\t120"), Some(120.0));
    assert_eq!(parse_dpi(""), None);
}

#[test]
fn sizes_scale_within_x_limits() {
    assert_eq!(scaled((1024, 720), 1.5), (1536, 1080));
    assert_eq!(scaled((0, 1), 1.0), (1, 1));
    assert_eq!(scaled((40_000, 3), 1.0), (32_767, 3));
    assert_eq!(scaled((3, 3), 1.25), (4, 4));
}

/// Feeds events of one key to a keyboard, as `Inner::key` does, and says what each reports.
/// `p`/`r`: a press or release the server took; `P`/`R`: one that came past it, with the time
/// after it; `x`: input methods disallowed from then on.
fn routed(events: &[(char, ffi::Time)]) -> Vec<&'static str> {
    let mut keyboard = super::Keyboard::default();
    let mut modifiers = crate::window::Modifiers::default();
    let mut serving = true;
    let mut reported = Vec::new();
    for &(event, time) in events {
        if event == 'x' {
            serving = false;
            continue;
        }
        let pressed = event.eq_ignore_ascii_case(&'p');
        let took = event.is_ascii_lowercase() && serving;
        match keyboard.route(38, pressed, time, took, serving) {
            super::Route::Drop => {}
            super::Route::Ime { repeat } => {
                reported.push(match (pressed, repeat) {
                    (true, false) => "ime+",
                    (true, true) => "ime+r",
                    (false, _) => "ime-",
                });
            }
            super::Route::Key {
                repeat,
                release_at_once,
            } => {
                if pressed {
                    keyboard.press(38, &mut modifiers, || (None, Key::Character('a')));
                    reported.push(if repeat { "key+r" } else { "key+" });
                } else {
                    assert!(keyboard.release(38, &mut modifiers).is_some());
                    reported.push("key-");
                }
                if release_at_once {
                    assert!(keyboard.release(38, &mut modifiers).is_some());
                    reported.push("key-");
                }
            }
        }
    }
    reported
}

#[test]
fn each_tap_through_a_server_is_one_press_and_one_release() {
    // A tap the server hands back after its release.
    assert_eq!(
        routed(&[('p', 1), ('r', 2), ('P', 1), ('R', 2)]),
        ["ime+", "ime-", "key+", "key-"]
    );
    // A tap handed back while the key is down, repeating: the server's repeats are dropped,
    // their copies are the repeats.
    assert_eq!(
        routed(&[('p', 1), ('P', 1), ('p', 5), ('P', 5), ('r', 9), ('R', 9)]),
        ["ime+", "key+", "key+r", "key-"]
    );
    // A second tap the server takes before the first one's release comes back; its repeat,
    // while the first tap's release is on its way, is still a repeat.
    assert_eq!(
        routed(&[
            ('p', 1),
            ('r', 2),
            ('P', 1),
            ('p', 3),
            ('R', 2),
            ('p', 5),
            ('r', 6),
            ('P', 3),
            ('P', 5),
            ('R', 6)
        ]),
        [
            "ime+", "ime-", "key+", "ime+", "key-", "ime+r", "ime-", "key+", "key+r", "key-"
        ]
    );
    // A held key handed back with all its repeats after the release.
    assert_eq!(
        routed(&[
            ('p', 1),
            ('p', 5),
            ('p', 6),
            ('r', 9),
            ('P', 1),
            ('P', 5),
            ('P', 6),
            ('R', 9)
        ]),
        [
            "ime+", "ime+r", "ime+r", "ime-", "key+", "key+r", "key+r", "key-"
        ]
    );
}

#[test]
fn keys_a_server_used_stay_its_own() {
    // The Enter that confirmed a conversion, held: its repeats come back but stay the
    // server's, and a repeat that comes back after the release goes nowhere.
    assert_eq!(
        routed(&[('p', 1), ('p', 5), ('p', 6), ('P', 5), ('r', 9), ('P', 6)]),
        ["ime+", "ime+r", "ime+r", "ime+r", "ime-"]
    );
    // Pressed past the server while a press it used is down: the key repeating.
    assert_eq!(routed(&[('p', 1), ('P', 7)]), ["ime+", "ime+r"]);
    // Input methods disallowed while a key the server used is down: its repeats and release
    // stay the server's; the next press is the key's.
    assert_eq!(
        routed(&[('p', 1), ('x', 0), ('P', 5), ('R', 9), ('P', 10), ('R', 11)]),
        ["ime+", "ime+r", "ime-", "key+", "key-"]
    );
    // A repeat the server hands back after the release, with input methods disallowed
    // meanwhile, is as stale as before; the next press is the key's.
    assert_eq!(
        routed(&[('p', 1), ('p', 5), ('r', 9), ('x', 0), ('P', 5), ('P', 10)]),
        ["ime+", "ime+r", "ime-", "key+"]
    );
    // The same for a key the server handed back: let go of with input methods disallowed, it
    // is up, so its next press is no repeat.
    assert_eq!(
        routed(&[
            ('p', 1),
            ('r', 2),
            ('P', 1),
            ('R', 2),
            ('p', 3),
            ('P', 3),
            ('x', 0),
            ('R', 4),
            ('P', 5)
        ]),
        [
            "ime+", "ime-", "key+", "key-", "ime+", "key+", "key-", "key+"
        ]
    );
}

#[test]
fn releases_a_server_hands_back_are_reported_once() {
    // A press the server used, its release handed back: the server's release was reported.
    assert_eq!(routed(&[('p', 1), ('r', 2), ('R', 2)]), ["ime+", "ime-"]);
    // The same in quick taps: the first tap's release comes back while the second is down.
    assert_eq!(
        routed(&[
            ('p', 1),
            ('r', 2),
            ('p', 3),
            ('R', 2),
            ('p', 4),
            ('r', 5),
            ('R', 5)
        ]),
        ["ime+", "ime-", "ime+", "ime+r", "ime-"]
    );
}

#[test]
fn keys_past_a_server_that_takes_only_presses_or_none() {
    // Its press comes back after the release, which came past it: released at once.
    assert_eq!(
        routed(&[('p', 1), ('R', 2), ('P', 1)]),
        ["ime+", "ime-", "key+", "key-"]
    );
    // Two quick taps, both on their way back.
    assert_eq!(
        routed(&[('p', 1), ('R', 2), ('p', 3), ('R', 4), ('P', 1), ('P', 3)]),
        [
            "ime+", "ime-", "ime+", "ime-", "key+", "key-", "key+", "key-"
        ]
    );
    // A server that stopped taking keys: a fresh press, and the key repeating past it.
    assert_eq!(
        routed(&[('p', 1), ('r', 2), ('P', 8), ('P', 9), ('R', 10)]),
        ["ime+", "ime-", "key+", "key+r", "key-"]
    );
    // No server: classic repeats.
    assert_eq!(
        routed(&[('x', 0), ('P', 1), ('P', 2), ('R', 3), ('R', 3)]),
        ["key+", "key+r", "key-"]
    );
}

#[test]
fn a_key_is_named_as_pressed_and_lets_its_modifier_go() {
    let mut keyboard = super::Keyboard::default();
    let mut modifiers = crate::window::Modifiers::default();
    let shift = || (Some(super::ModifierKey::Shift), Key::Shift);
    assert_eq!(keyboard.press(50, &mut modifiers, shift), Key::Shift);
    assert!(modifiers.shift);
    // The other Shift too; letting go of one leaves Shift held.
    keyboard.press(62, &mut modifiers, shift);
    assert_eq!(keyboard.release(50, &mut modifiers), Some(Key::Shift));
    assert!(modifiers.shift, "the other Shift is still down");
    assert_eq!(keyboard.release(62, &mut modifiers), Some(Key::Shift));
    assert!(!modifiers.shift);
    assert_eq!(keyboard.release(62, &mut modifiers), None, "released once");
    // A held key keeps the name it was pressed as.
    keyboard.press(10, &mut modifiers, || (None, Key::Character('&')));
    let again = keyboard.press(10, &mut modifiers, || (None, Key::Character('1')));
    assert_eq!(again, Key::Character('&'));
}

#[test]
fn keys_a_server_took_are_told_apart_by_time() {
    let mut taken = super::Taken::default();
    // A press, its repeat, then a second tap, all still with the server.
    taken.took(10, false);
    taken.took(15, true);
    taken.took(17, true);
    taken.took(20, false);
    let press = Some(super::CameBack::Press { up: false });
    assert_eq!(taken.came_back(10), press, "the first press");
    assert_eq!(
        taken.came_back(15),
        Some(super::CameBack::Repeat),
        "its repeat"
    );
    // Releases are told apart by time too.
    taken.took_release(12);
    taken.took_release(14);
    assert!(taken.release_came_back(12));
    assert!(taken.release_came_back(14));
    assert!(!taken.release_came_back(14), "handed back once");
    let repeat = Some(super::CameBack::Repeat);
    assert_eq!(taken.came_back(17), repeat, "its next repeat");
    assert_eq!(taken.came_back(20), press, "the second tap");
    assert_eq!(taken.came_back(20), None, "handed back once");
    assert_eq!(taken.came_back(99), None, "a press the server never took");
    // A press that comes back means those before it were used.
    taken.took(30, false);
    taken.took(40, false);
    assert_eq!(taken.came_back(40), press);
    assert_eq!(taken.came_back(30), None);
    // Each press remembers whether the key came up before it came back.
    taken.took(50, false);
    taken.up_early();
    taken.took(60, false);
    taken.up_early();
    taken.took(70, false);
    let up = Some(super::CameBack::Press { up: true });
    assert_eq!(taken.came_back(50), up);
    assert_eq!(taken.came_back(60), up);
    assert_eq!(taken.came_back(70), press);
    // Only the latest few are kept.
    for time in 0..=super::TAKEN_PRESSES as ffi::Time {
        taken.took(100 + time, false);
    }
    assert_eq!(taken.came_back(100), None);
    assert_eq!(taken.came_back(101), press);
}

#[test]
fn buttons_map_to_pointer_buttons() {
    assert_eq!(button(1), Some(PointerButton::Left));
    assert_eq!(button(2), Some(PointerButton::Middle));
    assert_eq!(button(3), Some(PointerButton::Right));
    assert_eq!(button(8), Some(PointerButton::Back));
    assert_eq!(button(9), Some(PointerButton::Forward));
    for wheel_or_other in [0, 4, 5, 6, 7, 10] {
        assert_eq!(button(wheel_or_other), None);
    }
}

#[derive(Default)]
struct Startup {
    events: Vec<(Event, (u32, u32), f32)>,
}

impl Handler for Startup {
    fn event(&mut self, cx: &mut Context, event: Event) {
        self.events.push((event, cx.size(), cx.scale_factor()));
        if self.events.len() == 2 {
            cx.exit();
        }
    }
}

#[test]
fn x11_startup_reports_the_scale_then_the_size() {
    let Some(_server) = x_server() else { return };
    let startup = run(WindowOptions::default(), Startup::default()).expect("run");
    let [(first, _, scale), (second, size, _)] = startup.events.as_slice() else {
        panic!("two events: {:?}", startup.events);
    };
    assert_eq!(*first, Event::ScaleFactorChanged { scale: *scale });
    assert_eq!(
        *second,
        Event::Resized {
            width: size.0,
            height: size.1
        }
    );
    assert_eq!(*size, scaled((1024, 720), *scale));
}

#[derive(Default)]
struct Waker {
    wakes: u32,
    proxy: Option<window::Proxy>,
    /// Whether every wake of the burst was accepted.
    burst: Option<bool>,
}

impl Handler for Waker {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if self.burst.is_none() {
            let proxy = cx.proxy();
            self.proxy = Some(proxy.clone());
            let burst = std::thread::spawn(move || (0..3).all(|_| proxy.wake()));
            // The whole burst is in before the loop looks at the pipe again.
            self.burst = Some(burst.join().expect("waking thread"));
        }
        match event {
            Event::Wake => {
                self.wakes += 1;
                // Stay up a round longer, so a second Wake would show.
                let inner = inner(cx);
                let mut close = close_message(&inner);
                assert!(inner.conn.send_event(inner.window, 0, &mut close));
            }
            Event::CloseRequested => cx.exit(),
            _ => {}
        }
    }
}

/// Wakes from another thread arrive as one Wake for all that came before the loop looked.
#[test]
fn x11_proxies_wake_the_loop_from_other_threads() {
    let Some(_server) = x_server() else { return };
    let waker = run(WindowOptions::default(), Waker::default()).expect("run");
    assert_eq!(waker.burst, Some(true));
    assert_eq!(waker.wakes, 1);
    let proxy = waker.proxy.expect("proxy");
    assert!(!proxy.wake(), "a closed window must not accept wakes");
}

/// Wakes itself over and over, and wants frames.
#[derive(Default)]
struct SelfWaking {
    wakes: u32,
    frames: u32,
}

impl Handler for SelfWaking {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.wakes == 0 => {
                cx.proxy().wake();
            }
            Event::Wake => {
                self.wakes += 1;
                assert!(self.wakes < 1000, "wakes hold frames back");
                cx.request_redraw();
                cx.proxy().wake();
            }
            Event::RedrawRequested { .. } if self.wakes > 0 => {
                self.frames += 1;
                if self.frames == 5 {
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

/// A stream of wakes does not hold frames back.
#[test]
fn x11_wakes_do_not_hold_frames_back() {
    let Some(_server) = x_server() else { return };
    let waking = run(WindowOptions::default(), SelfWaking::default()).expect("run");
    assert_eq!(waking.frames, 5);
    assert!(waking.wakes <= 20, "{} wakes for 5 frames", waking.wakes);
}

#[derive(Debug)]
struct Panicker;

impl Handler for Panicker {
    fn event(&mut self, _cx: &mut Context, _event: Event) {
        panic!("handler failed on purpose");
    }
}

#[derive(Debug)]
struct ExitAtOnce;

impl Handler for ExitAtOnce {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        cx.exit();
    }
}

#[test]
fn x11_handler_panics_reach_the_caller_and_the_thread_recovers() {
    let Some(_server) = x_server() else { return };
    let result = panic::catch_unwind(|| run(WindowOptions::default(), Panicker));
    let payload = result.expect_err("the panic propagates");
    assert_eq!(
        payload.downcast_ref::<&str>(),
        Some(&"handler failed on purpose")
    );
    assert!(run(WindowOptions::default(), ExitAtOnce).is_ok());
}

#[derive(Default)]
struct Nested {
    inner: Option<Result<(), Error>>,
}

impl Handler for Nested {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        if self.inner.is_none() {
            self.inner = Some(run(WindowOptions::default(), ExitAtOnce).map(|_| ()));
        }
        cx.exit();
    }
}

#[test]
fn x11_one_window_per_thread() {
    let Some(_server) = x_server() else { return };
    let nested = run(WindowOptions::default(), Nested::default()).expect("run");
    assert_eq!(nested.inner, Some(Err(Error::AlreadyRunning)));
}

#[derive(Default)]
struct SentInput {
    sent: bool,
    events: Vec<Event>,
}

/// Sends the window the events a server would, through XSendEvent: no focus or pointer needed.
fn send_input(inner: &Inner) {
    let conn = &inner.conn;
    let window = inner.window;
    let a = keycode(conn, 0x61);
    let alt = inner.keyboard.borrow().alt_mask;
    let with = |mut event: XEvent, state| {
        event.key.state = state;
        event
    };
    let key = |type_, keycode, time, x, y| {
        let mut event = XEvent::zeroed();
        event.key = ffi::XKeyEvent {
            type_,
            serial: 0,
            send_event: ffi::TRUE,
            display: conn.dpy,
            window,
            root: conn.root,
            subwindow: ffi::NONE,
            time,
            x,
            y,
            x_root: x,
            y_root: y,
            state: 0,
            keycode,
            same_screen: ffi::TRUE,
        };
        event
    };
    let crossing = |type_, time, x, y| {
        let mut event = XEvent::zeroed();
        event.crossing = ffi::XCrossingEvent {
            type_,
            serial: 0,
            send_event: ffi::TRUE,
            display: conn.dpy,
            window,
            root: conn.root,
            subwindow: ffi::NONE,
            time,
            x,
            y,
            x_root: x,
            y_root: y,
            mode: ffi::NOTIFY_NORMAL,
            detail: 0,
            same_screen: ffi::TRUE,
            focus: ffi::FALSE,
            state: 0,
        };
        event
    };
    let events = [
        crossing(ffi::ENTER_NOTIFY, 999, 5, 6),
        key(ffi::KEY_PRESS, a, 1000, 10, 20),
        key(ffi::KEY_RELEASE, a, 1001, 10, 20),
        key(ffi::BUTTON_PRESS, 1, 1002, 10, 20),
        key(ffi::BUTTON_RELEASE, 1, 1003, 10, 20),
        key(ffi::BUTTON_PRESS, 4, 1004, 10, 20),
        key(ffi::BUTTON_RELEASE, 4, 1005, 10, 20),
        key(ffi::BUTTON_PRESS, 6, 1006, 10, 20),
        key(ffi::BUTTON_PRESS, 5, 1007, 10, 20),
        key(ffi::BUTTON_PRESS, 7, 1008, 10, 20),
        // Shortcuts type nothing.
        with(key(ffi::KEY_PRESS, a, 1009, 10, 20), ffi::CONTROL_MASK),
        with(key(ffi::KEY_RELEASE, a, 1010, 10, 20), ffi::CONTROL_MASK),
        with(key(ffi::KEY_PRESS, a, 1011, 10, 20), alt),
        with(key(ffi::KEY_RELEASE, a, 1012, 10, 20), alt),
        key(ffi::MOTION_NOTIFY, 0, 1013, 30, 40),
        key(ffi::MOTION_NOTIFY, 0, 1014, 31, 41),
        // A drag that leaves the window: the pointer has left once it ends.
        key(ffi::BUTTON_PRESS, 1, 1015, 10, 20),
        crossing(ffi::LEAVE_NOTIFY, 1016, 50, 60),
        key(ffi::BUTTON_RELEASE, 1, 1017, 50, 60),
        close_message(inner),
    ];
    for mut event in events {
        assert!(conn.send_event(window, 0, &mut event));
    }
    // All of them queued before the first is translated, as the motion merging assumes.
    conn.sync();
}

impl Handler for SentInput {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !self.sent {
            self.sent = true;
            send_input(&inner(cx));
            return;
        }
        match event {
            Event::Resized { .. } | Event::RedrawRequested { .. } => {}
            Event::CloseRequested => {
                self.events.push(event);
                cx.exit();
            }
            _ => self.events.push(event),
        }
    }
}

/// Maps keycodes to four keysyms each: two levels of two layouts (groups).
fn map_keys(conn: &Conn, keys: &[(u32, [KeySym; 4])]) {
    let change: ChangeKeyboardMapping = symbol(X11, c"XChangeKeyboardMapping");
    for (keycode, keysyms) in keys {
        let keycode = c_int::try_from(*keycode).expect("a keycode");
        // SAFETY: a live display; four keysyms for one keycode.
        unsafe { change(conn.dpy, keycode, 4, keysyms.as_ptr(), 1) };
    }
    conn.sync();
}

/// Two keycodes the server maps to nothing, from the bottom, as `remap_spare_key` takes its
/// key from the top for tests that may run at the same time.
fn spare_keycodes(conn: &Conn) -> [u32; 2] {
    let mut spare = (8..=255_u32)
        .filter(|&k| (0..2).all(|g| (0..2).all(|level| conn.keysym(k, g, level) == 0)));
    [
        spare.next().expect("a spare keycode"),
        spare.next().expect("another spare keycode"),
    ]
}

#[derive(Default)]
struct OtherLayouts {
    keys: Option<[u32; 2]>,
    events: Vec<(Key, bool)>,
}

impl Handler for OtherLayouts {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let inner = inner(cx);
        if self.keys.is_none() {
            let keys = spare_keycodes(&inner.conn);
            self.keys = Some(keys);
            // Q in the first layout and K in the second; a Russian layout's К with a Latin
            // layout's K. Changed while the window runs, as switching layouts does.
            map_keys(
                &inner.conn,
                &[
                    (keys[0], [0x71, 0x51, 0x6b, 0x4b]),
                    (keys[1], [0x6cb, 0x6eb, 0x6b, 0x4b]),
                ],
            );
            let second_layout = 1 << 13;
            let presses = [
                (keys[0], 0),
                (keys[0], second_layout),
                (keys[1], ffi::CONTROL_MASK),
            ];
            let mut time = 2000;
            for (keycode, state) in presses {
                for type_ in [ffi::KEY_PRESS, ffi::KEY_RELEASE] {
                    let mut event = XEvent::zeroed();
                    event.key = ffi::XKeyEvent {
                        type_,
                        serial: 0,
                        send_event: ffi::TRUE,
                        display: inner.conn.dpy,
                        window: inner.window,
                        root: inner.conn.root,
                        subwindow: ffi::NONE,
                        time,
                        x: 10,
                        y: 10,
                        x_root: 10,
                        y_root: 10,
                        state,
                        keycode,
                        same_screen: ffi::TRUE,
                    };
                    time += 1;
                    assert!(inner.conn.send_event(inner.window, 0, &mut event));
                }
            }
            let mut close = close_message(&inner);
            assert!(inner.conn.send_event(inner.window, 0, &mut close));
            inner.conn.sync();
            return;
        }
        match event {
            Event::Key(key) => self.events.push((key.key, key.pressed)),
            Event::CloseRequested => cx.exit(),
            _ => {}
        }
    }
}

/// A key is named by the layout its event is in, and a key whose layout has no Latin letter
/// by the Latin letter of another layout, for shortcuts, as Windows names it by its virtual
/// key. The keyboard mapping changes while the window runs.
#[test]
fn x11_keys_are_named_by_their_layout_or_a_latin_one() {
    let Some(_server) = x_server() else { return };
    if super::ime::server_named() {
        return;
    }
    let layouts = run(WindowOptions::default(), OtherLayouts::default()).expect("run");
    let conn = Conn::open(ffi::xlib().expect("libX11")).expect("display");
    if let Some(keys) = layouts.keys {
        map_keys(&conn, &keys.map(|k| (k, [0; 4])));
    }
    conn.close();
    let (q, k) = (Key::Character('q'), Key::Character('k'));
    assert_eq!(
        layouts.events,
        [
            (q, true),
            (q, false),
            (k, true),
            (k, false),
            (k, true),
            (k, false)
        ]
    );
}

#[test]
fn x11_server_events_translate_in_order() {
    let Some(_server) = x_server() else { return };
    if super::ime::server_named() {
        // An input method server takes every key first: see the test of what it hands back.
        return;
    }
    let sent = run(WindowOptions::default(), SentInput::default()).expect("run");
    let scancode = sent
        .events
        .iter()
        .find_map(|event| match event {
            Event::Key(key) => Some(key.scancode),
            _ => None,
        })
        .expect("a key event");
    let key_with = |pressed, modifiers| {
        Event::Key(KeyEvent {
            key: Key::Character('a'),
            scancode,
            pressed,
            repeat: false,
            modifiers,
        })
    };
    let key = |pressed| key_with(pressed, Modifiers::default());
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    let button_at = |pressed, x, y| Event::PointerButton {
        button: PointerButton::Left,
        pressed,
        x,
        y,
    };
    let button = |pressed| button_at(pressed, 10, 20);
    let wheel = |dx, dy| Event::Wheel {
        dx,
        dy,
        x: 10,
        y: 20,
    };
    assert_eq!(
        sent.events,
        [
            Event::PointerMoved { x: 5, y: 6 },
            key(true),
            Event::Char('a'),
            key(false),
            button(true),
            button(false),
            wheel(0.0, 1.0),
            wheel(-1.0, 0.0),
            wheel(0.0, -1.0),
            wheel(1.0, 0.0),
            key_with(true, control),
            key_with(false, control),
            key_with(true, alt),
            key_with(false, alt),
            // Two motions in a row come as the latest.
            Event::PointerMoved { x: 31, y: 41 },
            button(true),
            button_at(false, 50, 60),
            Event::PointerLeft,
            Event::CloseRequested,
        ]
    );
    // The A key is scancode 0x1E wherever the server uses evdev keycodes, as Xvfb does.
    assert_eq!(scancode, keys::scancode(30));
}

#[derive(Default)]
struct RealInput {
    started: bool,
    origin: (i32, i32),
    events: Vec<Event>,
}

/// Types and clicks through XTEST, so the server keeps key and button state as for a person:
/// repeats, modifiers and the implicit grab of a drag.
fn fake_input(cx: &mut Context) -> (i32, i32) {
    let inner = inner(cx);
    let conn = &inner.conn;
    let set_input_focus: SetInputFocus = symbol(X11, c"XSetInputFocus");
    let translate: TranslateCoordinates = symbol(X11, c"XTranslateCoordinates");
    let fake_key: FakeKey = symbol(XTST, c"XTestFakeKeyEvent");
    let fake_button: FakeKey = symbol(XTST, c"XTestFakeButtonEvent");
    let fake_motion: FakeMotion = symbol(XTST, c"XTestFakeMotionEvent");
    let (mut x, mut y, mut child) = (0, 0, ffi::NONE);
    // SAFETY: live display and windows; the out-pointers are live locals.
    let on_screen = unsafe {
        translate(
            conn.dpy,
            inner.window,
            conn.root,
            0,
            0,
            &raw mut x,
            &raw mut y,
            &raw mut child,
        )
    };
    assert_ne!(on_screen, 0);
    const REVERT_TO_PARENT: c_int = 2;
    // SAFETY: a live display and a mapped window.
    unsafe { set_input_focus(conn.dpy, inner.window, REVERT_TO_PARENT, ffi::CURRENT_TIME) };
    // SAFETY: a live display; -1 is the pointer's current screen.
    unsafe { fake_motion(conn.dpy, -1, x + 50, y + 60, 0) };
    let shift = keycode(conn, 0xffe1);
    let a = keycode(conn, 0x61);
    let get_rate: GetRepeatRate = symbol(X11, c"XkbGetAutoRepeatRate");
    let set_rate: SetRepeatRate = symbol(X11, c"XkbSetAutoRepeatRate");
    let (mut delay, mut interval) = (0, 0);
    // SAFETY: a live display; the out-pointers are live locals.
    let got = unsafe { get_rate(conn.dpy, USE_CORE_KBD, &raw mut delay, &raw mut interval) };
    assert_ne!(got, 0);
    // The server repeats a held key, as for a person; soon, for the test.
    // SAFETY: a live display.
    unsafe { set_rate(conn.dpy, USE_CORE_KBD, 40, 40) };
    let key = |code, press: bool| {
        // SAFETY: a live display and a keycode from its keymap.
        unsafe { fake_key(conn.dpy, code, Bool::from(press), 0) };
    };
    key(shift, true);
    key(a, true);
    conn.sync();
    std::thread::sleep(Duration::from_millis(200));
    key(a, false);
    key(shift, false);
    // SAFETY: a live display; the rate read above.
    unsafe { set_rate(conn.dpy, USE_CORE_KBD, delay, interval) };
    // SAFETY: a live display; button 1.
    unsafe { fake_button(conn.dpy, 1, ffi::TRUE, 0) };
    conn.sync();
    // Hiding the window mid-drag ends the drag's grab.
    cx.set_visible(false);
    conn.sync();
    // SAFETY: as above.
    unsafe { fake_button(conn.dpy, 1, ffi::FALSE, 0) };
    let mut close = close_message(&inner);
    assert!(conn.send_event(inner.window, 0, &mut close));
    (x, y)
}

impl Handler for RealInput {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if !self.started => {
                cx.set_visible(true);
            }
            Event::RedrawRequested { .. } => {
                present_solid(cx, 0x0020_3040, None);
                if !self.started && inner(cx).mapped.get() {
                    self.started = true;
                    self.origin = fake_input(cx);
                }
            }
            Event::CloseRequested => cx.exit(),
            Event::Key(_)
            | Event::Char(_)
            | Event::PointerButton { .. }
            | Event::PointerCaptureLost
            | Event::Focused(_)
                if self.started =>
            {
                self.events.push(event);
            }
            _ => {}
        }
    }
}

#[test]
fn x11_real_input_reports_repeats_modifiers_and_lost_drags() {
    let Some(_server) = x_server() else { return };
    if super::ime::server_named() {
        // An input method server takes every key first: see the test of what it hands back.
        return;
    }
    let input = run(WindowOptions::default(), RealInput::default()).expect("run");
    let mut events = input.events;
    // Hiding the focused window also moves focus away, in an order the server picks.
    let lost_focus = events.iter().position(|e| *e == Event::Focused(false));
    assert!(lost_focus.is_some(), "{events:?}");
    events.retain(|e| *e != Event::Focused(false));
    let key = |key, scancode, pressed, repeat, shift| {
        Event::Key(KeyEvent {
            key,
            scancode,
            pressed,
            repeat,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
        })
    };
    let (shift, a) = (keys::scancode(42), keys::scancode(30));
    // The server's repeats: presses without releases, each typing again.
    let first = events
        .iter()
        .position(|e| matches!(e, Event::Key(k) if k.repeat))
        .expect("the held key repeats");
    let mut repeats = 0;
    while events.get(first) == Some(&key(Key::Character('a'), a, true, true, true)) {
        assert_eq!(events.get(first + 1), Some(&Event::Char('A')), "{events:?}");
        events.drain(first..first + 2);
        repeats += 1;
    }
    assert!(repeats > 0);
    assert_eq!(
        events,
        [
            Event::Focused(true),
            key(Key::Shift, shift, true, false, true),
            key(Key::Character('a'), a, true, false, true),
            Event::Char('A'),
            key(Key::Character('a'), a, false, false, true),
            key(Key::Shift, shift, false, false, false),
            Event::PointerButton {
                button: PointerButton::Left,
                pressed: true,
                x: 50,
                y: 60
            },
            Event::PointerCaptureLost,
        ],
        "window at {:?}",
        input.origin
    );
}

type ChangeKeyboardMapping =
    unsafe extern "C" fn(*mut Display, c_int, c_int, *const KeySym, c_int) -> c_int;

/// Gives a key no keymap uses the keysym `keysym`, or none with 0; the key's code.
fn remap_spare_key(conn: &Conn, code: Option<u32>, keysym: KeySym) -> u32 {
    let code = code.unwrap_or_else(|| {
        (8..=255)
            .rev()
            .find(|&code| {
                (0..4).all(|group| (0..4).all(|level| conn.keysym(code, group, level) == 0))
            })
            .expect("a spare key")
    });
    let change: ChangeKeyboardMapping = symbol(X11, c"XChangeKeyboardMapping");
    let first = c_int::try_from(code).expect("keycode");
    // SAFETY: a live display; one keysym for one key, read from a live local.
    unsafe { change(conn.dpy, first, 1, &raw const keysym, 1) };
    conn.sync();
    code
}

struct DeadKeys {
    dead: u32,
    started: bool,
    events: Vec<Event>,
}

impl Handler for DeadKeys {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if !self.started => {
                // A password field: no input method server, but accents still compose.
                cx.set_ime_allowed(false);
                cx.set_visible(true);
            }
            Event::RedrawRequested { .. } => {
                present_solid(cx, 0x0020_3040, None);
                let inner = inner(cx);
                if self.started || !inner.mapped.get() {
                    return;
                }
                self.started = true;
                let conn = &inner.conn;
                let set_input_focus: SetInputFocus = symbol(X11, c"XSetInputFocus");
                let fake_key: FakeKey = symbol(XTST, c"XTestFakeKeyEvent");
                const REVERT_TO_PARENT: c_int = 2;
                // SAFETY: a live display and a mapped window.
                unsafe {
                    set_input_focus(conn.dpy, inner.window, REVERT_TO_PARENT, ffi::CURRENT_TIME)
                };
                let e = keycode(conn, 0x65);
                for code in [self.dead, e] {
                    for press in [true, false] {
                        // SAFETY: a live display and a keycode from its keymap.
                        unsafe { fake_key(conn.dpy, code, Bool::from(press), 0) };
                    }
                }
                conn.sync();
                let mut close = close_message(&inner);
                assert!(conn.send_event(inner.window, 0, &mut close));
            }
            Event::CloseRequested => cx.exit(),
            Event::Key(_) | Event::Char(_) | Event::Ime(_) if self.started => {
                self.events.push(event);
            }
            _ => {}
        }
    }
}

/// Xlib's own input method composes accents even with input methods disallowed, as Windows'
/// dead keys do in a password field: the keys keep their names, and the letter is typed.
#[test]
fn x11_dead_keys_compose_with_input_methods_disallowed() {
    let Some(_server) = x_server() else { return };
    let x = ffi::xlib().expect("libX11");
    let conn = Conn::open(x).expect("display");
    let dead = remap_spare_key(&conn, None, 0xfe51);
    let result = panic::catch_unwind(|| {
        run(
            WindowOptions::default(),
            DeadKeys {
                dead,
                started: false,
                events: Vec::new(),
            },
        )
    });
    remap_spare_key(&conn, Some(dead), 0);
    conn.close();
    let keys = result
        .unwrap_or_else(|payload| panic::resume_unwind(payload))
        .expect("run");
    let e = keycode_scancode(0x65);
    let key = |key, scancode, pressed| {
        Event::Key(KeyEvent {
            key,
            scancode,
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    };
    let dead = keys::scancode(dead - 8);
    let acute = Key::Other(0xfe51);
    assert_eq!(
        keys.events,
        [
            key(acute, dead, true),
            key(acute, dead, false),
            key(Key::Character('e'), e, true),
            Event::Char('é'),
            key(Key::Character('e'), e, false),
        ]
    );
}

struct HandedBack {
    started: bool,
    events: Vec<Event>,
    /// Releases of the B key seen.
    b_releases: u32,
    timer: Option<JoinHandle<()>>,
    /// Dropped to end the timer early.
    stop: Option<std::sync::mpsc::Sender<()>>,
}

impl Handler for HandedBack {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if !self.started => {
                cx.set_visible(true);
                if self.timer.is_none() {
                    // From the start: a window that never maps must not hang the test.
                    let proxy = cx.proxy();
                    let (stop, stopped) = std::sync::mpsc::channel::<()>();
                    self.stop = Some(stop);
                    self.timer = Some(std::thread::spawn(move || {
                        if stopped.recv_timeout(Duration::from_secs(5)).is_err() {
                            proxy.wake();
                        }
                    }));
                }
            }
            Event::RedrawRequested { .. } => {
                present_solid(cx, 0x0020_3040, None);
                let inner = inner(cx);
                if self.started || !inner.mapped.get() {
                    return;
                }
                self.started = true;
                let conn = &inner.conn;
                let set_input_focus: SetInputFocus = symbol(X11, c"XSetInputFocus");
                let fake_key: FakeKey = symbol(XTST, c"XTestFakeKeyEvent");
                const REVERT_TO_PARENT: c_int = 2;
                // SAFETY: a live display and a mapped window.
                unsafe {
                    set_input_focus(conn.dpy, inner.window, REVERT_TO_PARENT, ffi::CURRENT_TIME)
                };
                let (a, b) = (keycode(conn, 0x61), keycode(conn, 0x62));
                let get_rate: GetRepeatRate = symbol(X11, c"XkbGetAutoRepeatRate");
                let set_rate: SetRepeatRate = symbol(X11, c"XkbSetAutoRepeatRate");
                let (mut delay, mut interval) = (0, 0);
                // SAFETY: a live display; the out-pointers are live locals.
                let got =
                    unsafe { get_rate(conn.dpy, USE_CORE_KBD, &raw mut delay, &raw mut interval) };
                assert_ne!(got, 0);
                // A held key, long enough to repeat; the repeats go through the server too.
                // SAFETY: a live display.
                unsafe { set_rate(conn.dpy, USE_CORE_KBD, 40, 40) };
                // SAFETY: a live display and a keycode from its keymap.
                unsafe { fake_key(conn.dpy, a, ffi::TRUE, 0) };
                conn.sync();
                std::thread::sleep(Duration::from_millis(200));
                // SAFETY: as above.
                unsafe { fake_key(conn.dpy, a, ffi::FALSE, 0) };
                // SAFETY: a live display; the rate read above.
                unsafe { set_rate(conn.dpy, USE_CORE_KBD, delay, interval) };
                // Then two quick taps, both on their way to the server before either comes
                // back.
                for press in [true, false, true, false] {
                    // SAFETY: a live display and a keycode from its keymap.
                    unsafe { fake_key(conn.dpy, b, Bool::from(press), 0) };
                }
                // The server answers through this loop, which goes on.
                conn.sync();
            }
            Event::Key(KeyEvent {
                key: Key::Character('b'),
                pressed: false,
                ..
            }) if self.started => {
                self.events.push(event);
                self.b_releases += 1;
                if self.b_releases == 2 {
                    cx.exit();
                }
            }
            Event::Key(_) | Event::Char(_) | Event::Ime(_) if self.started => {
                self.events.push(event);
            }
            Event::Wake | Event::CloseRequested => cx.exit(),
            _ => {}
        }
    }
}

/// With an input method server (IBus or fcitx5 over XIM), every key goes to the server first
/// and arrives as `ImeProcess`; one it does not use comes back as the key itself and types,
/// and so do its repeats, each once, and quick taps, each its own press. Runs only where
/// XMODIFIERS names a running server, as in CI's IBus step.
#[test]
fn x11_input_method_servers_hand_back_keys_they_do_not_use() {
    let Some(_server) = x_server() else { return };
    if !super::ime::server_named() {
        return;
    }
    let back = HandedBack {
        started: false,
        events: Vec::new(),
        b_releases: 0,
        timer: None,
        stop: None,
    };
    let mut back = run(WindowOptions::default(), back).expect("run");
    drop(back.stop.take());
    if let Some(timer) = back.timer.take() {
        timer.join().expect("timer");
    }
    let (a, b) = (keycode_scancode(0x61), keycode_scancode(0x62));
    let key = |key, scancode, pressed, repeat| {
        Event::Key(KeyEvent {
            key,
            scancode,
            pressed,
            repeat,
            modifiers: Modifiers::default(),
        })
    };
    let events = &back.events;
    // A key's events, with the characters that follow them.
    let of = |scancode: u16| -> Vec<Event> {
        let mut typing = false;
        events
            .iter()
            .filter(|e| match e {
                Event::Key(k) => {
                    typing = k.scancode == scancode;
                    typing
                }
                Event::Char(_) => typing,
                _ => false,
            })
            .cloned()
            .collect()
    };
    let ime = |e: &Event| {
        matches!(
            e,
            Event::Key(KeyEvent {
                key: Key::ImeProcess,
                ..
            })
        )
    };
    // The held A: first the press the server took, then the repeats it took before it handed
    // the press back. If the release reached the server before the press came back, the
    // server's release ends the pair it began, and the key's own press and release follow.
    let held = of(a);
    assert_eq!(
        held.first(),
        Some(&key(Key::ImeProcess, a, true, false)),
        "{events:?}"
    );
    let (taken, typed): (Vec<Event>, Vec<Event>) = held.into_iter().partition(ime);
    let mut later = &taken[1..];
    if later.last() == Some(&key(Key::ImeProcess, a, false, false)) {
        later = &later[..later.len() - 1];
    }
    assert!(
        later
            .iter()
            .all(|e| *e == key(Key::ImeProcess, a, true, true)),
        "{events:?}"
    );
    // Then the key and its character, its repeats each with theirs, and one release.
    let repeats = typed
        .iter()
        .filter(|e| **e == key(Key::Character('a'), a, true, true))
        .count();
    assert!(repeats > 0, "{events:?}");
    let mut expected = vec![key(Key::Character('a'), a, true, false), Event::Char('a')];
    for _ in 0..repeats {
        expected.extend([key(Key::Character('a'), a, true, true), Event::Char('a')]);
    }
    expected.push(key(Key::Character('a'), a, false, false));
    assert_eq!(typed, expected, "{events:?}");
    // The taps of B: each its own press, typed once, and released.
    let (_, tapped): (Vec<Event>, Vec<Event>) = of(b).into_iter().partition(ime);
    let tap = [
        key(Key::Character('b'), b, true, false),
        Event::Char('b'),
        key(Key::Character('b'), b, false, false),
    ];
    assert_eq!(tapped, [tap.clone(), tap].concat(), "{events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Ime(window::ImeEvent::Commit(_)))),
        "{events:?}"
    );
}

/// The scan code of the key with `keysym`, on a connection of its own.
fn keycode_scancode(keysym: KeySym) -> u16 {
    let conn = Conn::open(ffi::xlib().expect("libX11")).expect("display");
    let code = keycode(&conn, keysym);
    conn.close();
    keys::scancode(code - 8)
}

struct LateServer {
    command: String,
    serving_before: Option<bool>,
    found: bool,
    /// Once found, the window filters the events the server asks for.
    filters_its_events: bool,
    /// Another change of the root's list of servers kept the open one.
    kept: bool,
    ticker: Option<JoinHandle<()>>,
    stop: Option<std::sync::mpsc::Sender<()>>,
    /// Set by the ticker before its last wake.
    gave_up: std::sync::Arc<std::sync::atomic::AtomicBool>,
    child: Option<std::process::Child>,
}

impl Handler for LateServer {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        let inner = inner(cx);
        if self.serving_before.is_none() {
            self.serving_before = Some(inner.ime.serving());
            // Not waited for here: the ticker's deadline covers a command that never returns.
            self.child = Some(
                std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&self.command)
                    .spawn()
                    .expect("the server's command runs"),
            );
            let proxy = cx.proxy();
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            self.stop = Some(stop);
            let gave_up = std::sync::Arc::clone(&self.gave_up);
            self.ticker = Some(std::thread::spawn(move || {
                for _ in 0..200 {
                    if stopped.recv_timeout(Duration::from_millis(50)).is_ok() {
                        return;
                    }
                    proxy.wake();
                }
                gave_up.store(true, std::sync::atomic::Ordering::SeqCst);
                proxy.wake();
            }));
            return;
        }
        if inner.ime.serving() {
            let (ic, mask) = inner.ime.server_context().expect("the server's context");
            self.filters_its_events = inner.ime.filter_mask.get() & mask == mask;
            // Another server registering changes the list as well.
            inner.ime.servers_changed();
            self.kept = inner.ime.server_context().map(|(ic, _)| ic) == Some(ic);
            self.found = true;
            cx.exit();
        } else if self.gave_up.load(std::sync::atomic::Ordering::SeqCst) {
            cx.exit();
        }
    }
}

/// A server the environment names that starts after the window is found when it registers
/// with the X server, through the window's own display. Runs where DUYDAS_TEST_XIM_LATE holds
/// the command that starts it, and no server runs yet, as in CI's IBus step.
#[test]
fn x11_input_method_servers_are_found_when_they_start_later() {
    let Some(_server) = x_server() else { return };
    let Some(command) = std::env::var_os("DUYDAS_TEST_XIM_LATE") else {
        return;
    };
    assert!(super::ime::server_named(), "XMODIFIERS names no server");
    let late = LateServer {
        command: command.into_string().expect("a UTF-8 command"),
        serving_before: None,
        found: false,
        filters_its_events: false,
        kept: false,
        ticker: None,
        stop: None,
        gave_up: std::sync::Arc::default(),
        child: None,
    };
    let mut late = run(WindowOptions::default(), late).expect("run");
    drop(late.stop.take());
    if let Some(ticker) = late.ticker.take() {
        ticker.join().expect("ticker");
    }
    if let Some(mut child) = late.child.take() {
        // A daemon's launcher returns once the daemon runs; anything else is left running.
        if child.try_wait().expect("the command's state").is_none() {
            child.kill().ok();
            child.wait().ok();
        }
    }
    assert_eq!(late.serving_before, Some(false), "a server ran already");
    assert!(late.found, "the window never found the server");
    assert!(late.filters_its_events, "keys do not reach the server");
    assert!(late.kept, "the open server was opened again");
}

#[derive(Default)]
struct FirstFrame {
    background: Option<u32>,
    after: Option<(u32, u32)>,
}

const FIRST: u32 = 0x0033_6699;
const SECOND: u32 = 0x00CC_8844;

impl Handler for FirstFrame {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !matches!(event, Event::RedrawRequested { .. }) {
            return;
        }
        let inner = inner(cx);
        if !inner.mapped.get() {
            present_solid(cx, FIRST, None);
            return;
        }
        // Before this frame, the window shows the first one, which the server painted.
        self.background = Some(pixel(&inner.conn, inner.window, 20, 20));
        let damage = Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        present_solid(cx, SECOND, Some(damage));
        self.after = Some((
            pixel(&inner.conn, inner.window, 5, 5),
            pixel(&inner.conn, inner.window, 20, 20),
        ));
        cx.exit();
    }
}

#[derive(Default)]
struct Stream {
    flooded: bool,
    frames: u32,
    /// Frames drawn while X events were still queued.
    mid_stream: u32,
    timer: Option<JoinHandle<()>>,
    /// Dropped to end the timer early.
    stop: Option<std::sync::mpsc::Sender<()>>,
}

impl Handler for Stream {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let inner = inner(cx);
        match event {
            Event::Resized { .. } if !self.flooded => {
                self.flooded = true;
                // Thousands of X events queued at once, from another client, while the app
                // animates.
                let other = Conn::open(ffi::xlib().expect("libX11")).expect("display");
                let property = other.intern(c"_DUYDAS_STREAM");
                for _ in 0..4000 {
                    other.set_bytes(inner.window, property, ffi::XA_STRING, b"x", false);
                }
                other.sync();
                other.close();
                // A round trip on the window's own connection: every one of those events is
                // in its queue before the reply.
                inner.conn.sync();
                cx.request_redraw();
                let proxy = cx.proxy();
                let (stop, stopped) = std::sync::mpsc::channel::<()>();
                self.stop = Some(stop);
                self.timer = Some(std::thread::spawn(move || {
                    if stopped.recv_timeout(Duration::from_secs(5)).is_err() {
                        proxy.wake();
                    }
                }));
            }
            Event::RedrawRequested { .. } => {
                self.frames += 1;
                if inner.conn.pending_count() > 0 {
                    self.mid_stream += 1;
                    cx.request_redraw();
                } else {
                    cx.exit();
                }
            }
            Event::Wake => cx.exit(),
            _ => {}
        }
    }
}

/// A stream of X events does not hold an animation's frames back: after each full batch of
/// them, the frame goes first.
#[test]
fn x11_a_stream_of_events_does_not_hold_frames_back() {
    let Some(_server) = x_server() else { return };
    let mut stream = run(WindowOptions::default(), Stream::default()).expect("run");
    drop(stream.stop.take());
    if let Some(timer) = stream.timer.take() {
        timer.join().expect("timer");
    }
    // 4000 events at 64 a batch: a frame after each batch.
    assert!(
        stream.mid_stream >= 10,
        "{} of {} frames drawn while events were queued",
        stream.mid_stream,
        stream.frames
    );
}

#[derive(Default)]
struct ShownWithFrame {
    frames: u32,
    mapped: bool,
    timer: Option<JoinHandle<()>>,
}

impl Handler for ShownWithFrame {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.timer.is_none() => {
                cx.request_redraw();
                let proxy = cx.proxy();
                self.timer = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(1));
                    proxy.wake();
                }));
            }
            Event::RedrawRequested { .. } => {
                self.frames += 1;
                if self.frames == 1 {
                    // Shown with the frame it draws, as the toolkit does.
                    cx.set_visible(true);
                }
                present_solid(cx, FIRST, None);
            }
            Event::Wake => {
                self.mapped = inner(cx).mapped.get();
                cx.exit();
            }
            _ => {}
        }
    }
}

/// A window shown from its first frame maps with that frame, and only its exposure asks for
/// another: Xvfb keeps no pixels of a window.
#[test]
fn x11_showing_a_window_with_its_first_frame_asks_for_no_other() {
    let Some(_server) = x_server() else { return };
    let mut shown = run(WindowOptions::default(), ShownWithFrame::default()).expect("run");
    if let Some(timer) = shown.timer.take() {
        timer.join().expect("timer");
    }
    assert!(shown.mapped, "the window never mapped");
    assert_eq!(shown.frames, 2, "the first frame, then its exposure");
}

#[test]
fn x11_windows_appear_with_their_first_frame_and_present_only_damage() {
    let Some(_server) = x_server() else { return };
    let options = WindowOptions {
        visible: true,
        ..WindowOptions::default()
    };
    let frame = run(options, FirstFrame::default()).expect("run");
    assert_eq!(frame.background, Some(FIRST));
    assert_eq!(frame.after, Some((SECOND, FIRST)));
}

#[derive(Default)]
struct DpiChange {
    saved: Option<String>,
    start: ((u32, u32), f32),
    seen: Vec<(Event, (u32, u32))>,
    /// The window's size on the server after the change.
    server_size: Option<(u32, u32)>,
}

fn set_resources(conn: &Conn, resources: &str) {
    if resources.is_empty() {
        conn.delete_property(conn.root, ffi::XA_RESOURCE_MANAGER);
    } else {
        conn.set_bytes(
            conn.root,
            ffi::XA_RESOURCE_MANAGER,
            ffi::XA_STRING,
            resources.as_bytes(),
            false,
        );
    }
    conn.sync();
}

impl Handler for DpiChange {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let inner = inner(cx);
        let Some(saved) = &self.saved else {
            if matches!(event, Event::Resized { .. }) {
                self.start = (cx.size(), cx.scale_factor());
                let saved = inner.conn.resource_manager();
                let mut changed: String = saved
                    .lines()
                    .filter(|line| !line.starts_with("Xft.dpi:"))
                    .flat_map(|line| [line, "\n"])
                    .collect();
                changed.push_str("Xft.dpi:\t144\n");
                // As after another program had the clipboard's text put on the root.
                let clipboard = inner.clipboard.borrow();
                clipboard.release(&inner.conn, inner.conn.root);
                drop(clipboard);
                set_resources(&inner.conn, &changed);
                self.saved = Some(saved);
            }
            return;
        };
        let resized = matches!(event, Event::Resized { .. });
        self.seen.push((event, cx.size()));
        if resized {
            let get_geometry: GetGeometry = symbol(X11, c"XGetGeometry");
            let (mut root, mut x, mut y) = (ffi::NONE, 0, 0);
            let (mut width, mut height, mut border, mut depth) = (0, 0, 0, 0);
            inner.conn.sync();
            // SAFETY: a live display and window; the out-pointers are live locals.
            let got = unsafe {
                get_geometry(
                    inner.conn.dpy,
                    inner.window,
                    &raw mut root,
                    &raw mut x,
                    &raw mut y,
                    &raw mut width,
                    &raw mut height,
                    &raw mut border,
                    &raw mut depth,
                )
            };
            assert_ne!(got, 0);
            self.server_size = Some((width, height));
            set_resources(&inner.conn, saved);
            cx.exit();
        }
    }
}

/// The new scale arrives with the new size already in place, as on Windows.
#[test]
fn x11_scale_follows_xft_dpi_and_keeps_the_logical_size() {
    let Some(_server) = x_server() else { return };
    let change = run(WindowOptions::default(), DpiChange::default()).expect("run");
    let ((width, height), scale) = change.start;
    let logical = (
        (width as f32 / scale).round() as u32,
        (height as f32 / scale).round() as u32,
    );
    let size = scaled(logical, 1.5);
    assert_eq!(
        change.server_size,
        Some(size),
        "the window itself was resized"
    );
    assert_eq!(
        change.seen,
        [
            (Event::ScaleFactorChanged { scale: 1.5 }, size),
            (
                Event::Resized {
                    width: size.0,
                    height: size.1
                },
                size
            ),
        ]
    );
}

struct HiddenAnimation {
    redraws: u32,
    thread: Option<JoinHandle<()>>,
}

impl Handler for HiddenAnimation {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.thread.is_none() => {
                let proxy = cx.proxy();
                self.thread = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    proxy.wake();
                }));
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => {
                self.redraws += 1;
                cx.request_redraw();
            }
            Event::Wake => cx.exit(),
            _ => {}
        }
    }
}

/// A handler that requests its next frame from every frame must not starve wakes.
#[test]
fn x11_animations_let_wakes_through() {
    let Some(_server) = x_server() else { return };
    let animation = HiddenAnimation {
        redraws: 0,
        thread: None,
    };
    let mut animation = run(WindowOptions::default(), animation).expect("run");
    animation
        .thread
        .take()
        .expect("thread")
        .join()
        .expect("waking thread");
    assert!(animation.redraws > 1, "redraws: {}", animation.redraws);
}

struct Owner {
    text: String,
    own_read: Option<String>,
    reader: Option<JoinHandle<Option<String>>>,
}

#[derive(Default)]
struct Reader {
    read: Option<Option<String>>,
}

impl Handler for Reader {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        if self.read.is_none() {
            self.read = Some(cx.clipboard_text());
        }
        cx.exit();
    }
}

impl Handler for Owner {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if self.reader.is_none() {
            // Small chunks: the text goes incrementally, as large text does.
            inner(cx).clipboard.borrow_mut().incr_above = Some(997);
            cx.set_clipboard_text(&self.text).expect("set clipboard");
            self.own_read = cx.clipboard_text();
            let proxy = cx.proxy();
            self.reader = Some(std::thread::spawn(move || {
                let reader =
                    panic::catch_unwind(|| run(WindowOptions::default(), Reader::default()));
                proxy.wake();
                match reader {
                    Ok(reader) => reader.expect("reader").read.flatten(),
                    Err(payload) => panic::resume_unwind(payload),
                }
            }));
        } else if event == Event::Wake {
            cx.exit();
        }
    }
}

/// Another window, on its own connection, reads what this one copied. Replaces the session's
/// clipboard, so it only runs when DUYDAS_TEST_CLIPBOARD is set (CI sets it).
#[test]
fn x11_clipboard_round_trips_unicode_incrementally() {
    let Some(_server) = x_server() else { return };
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    let text: String = (0..3000)
        .map(|i| format!("Duydaş ğİ 日本 😀 {i}\n"))
        .collect();
    let owner = Owner {
        text: text.clone(),
        own_read: None,
        reader: None,
    };
    let mut owner = run(WindowOptions::default(), owner).expect("run");
    let read = owner
        .reader
        .take()
        .expect("reader")
        .join()
        .expect("reader thread");
    assert_eq!(owner.own_read.as_deref(), Some(text.as_str()));
    assert!(
        read.as_deref() == Some(text.as_str()),
        "read {:?} bytes",
        read.map(|r| r.len())
    );
}

/// What the server calls XFreePixmap, for the errors it reports.
const X_FREE_PIXMAP: u8 = 54;
/// The server's error for a resource that is not a pixmap.
const BAD_PIXMAP: u8 = 4;

/// Each connection keeps the errors the server reported to it until they are taken, oldest
/// first, and forgets them when it closes.
#[test]
fn x11_errors_are_kept_per_connection_until_taken() {
    let Some(_server) = x_server() else { return };
    let x = ffi::xlib().expect("libX11");
    let (a, b) = (Conn::open(x).expect("a"), Conn::open(x).expect("b"));
    // The root window is no pixmap.
    let fail = || {
        a.free_pixmap(a.root);
        a.sync();
    };
    fail();
    assert!(b.take_error().is_none(), "another connection's error");
    assert!(a.take_error_from(&[ffi::X_PUT_IMAGE]).is_none());
    let error = a.take_error_from(&[X_FREE_PIXMAP]).expect("the error");
    assert_eq!((error.code, error.request), (BAD_PIXMAP, X_FREE_PIXMAP));
    assert!(a.take_error().is_none(), "taken once");
    fail();
    assert_eq!(a.take_error().map(|e| e.request), Some(X_FREE_PIXMAP));
    fail();
    let key = a.dpy as usize;
    assert_eq!(Conn::kept_errors(key), 1);
    a.close();
    assert_eq!(Conn::kept_errors(key), 0, "forgotten on close");
    b.close();
}

/// The MULTIPLE answer, and the texts three parallel incremental reads got.
type RawAnswers = (Vec<std::ffi::c_ulong>, [Option<String>; 3]);

/// Requests the clipboard the way other clients do, on a connection of its own: MULTIPLE
/// requests, then incremental reads at once, and one left unread. Returns the MULTIPLE
/// answer and the texts read.
fn raw_requests() -> RawAnswers {
    let x = ffi::xlib().expect("libX11");
    let conn = Conn::open(x).expect("connection");
    let visual = conn.true_color_visual().expect("visual");
    let colormap = conn.create_colormap(visual.visual);
    let windows =
        [0, 1].map(|_| conn.create_window((1, 1), &visual, colormap, ffi::PROPERTY_CHANGE_MASK));
    let atoms = Atoms::new(&conn);
    let [pairs, a, b, c, d, incoming, second, abandoned] = [
        c"_DUYDAS_PAIRS",
        c"_DUYDAS_A",
        c"_DUYDAS_B",
        c"_DUYDAS_C",
        c"_DUYDAS_D",
        c"_DUYDAS_INCOMING",
        c"_DUYDAS_SECOND",
        c"_DUYDAS_ABANDONED",
    ]
    .map(|name| conn.intern(name));
    let unknown = conn.intern(c"_DUYDAS_NO_SUCH_TARGET");
    let deadline = Instant::now() + Duration::from_secs(5);
    let next = |conn: &Conn| -> Option<XEvent> {
        while Instant::now() < deadline {
            if conn.pending() {
                return Some(conn.next_event());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    };
    // A list that is not pairs of atoms is refused.
    let refused = |conn: &Conn| {
        conn.convert_selection(
            atoms.clipboard,
            atoms.multiple,
            pairs,
            windows[0],
            ffi::CURRENT_TIME,
        );
        conn.flush();
        while let Some(event) = next(conn) {
            if event.kind() == ffi::SELECTION_NOTIFY {
                // SAFETY: the type says this is a selection notify.
                return unsafe { event.selection }.property == ffi::NONE;
            }
        }
        false
    };
    conn.set_longs(
        windows[0],
        pairs,
        atoms.atom_pair,
        &[atoms.timestamp, a, unknown],
    );
    assert!(refused(&conn), "an odd list");
    conn.set_bytes(windows[0], pairs, atoms.atom_pair, &[0; 8], false);
    assert!(refused(&conn), "a list of bytes");
    // One request that works, then each kind that must fail.
    let asked = [
        atoms.timestamp,
        a,
        unknown,
        b,
        atoms.multiple,
        c,
        atoms.targets,
        d,
        atoms.timestamp,
        ffi::NONE,
        atoms.timestamp,
        pairs,
    ];
    conn.set_longs(windows[0], pairs, atoms.atom_pair, &asked);
    conn.convert_selection(
        atoms.clipboard,
        atoms.multiple,
        pairs,
        windows[0],
        ffi::CURRENT_TIME,
    );
    conn.flush();
    let mut answer = Vec::new();
    while let Some(event) = next(&conn) {
        if event.kind() == ffi::SELECTION_NOTIFY {
            // SAFETY: the type says this is a selection notify.
            let notify = unsafe { event.selection };
            assert_eq!(notify.property, pairs, "the MULTIPLE request was refused");
            answer = conn
                .get_property(windows[0], pairs, true, 64)
                .expect("the answer")
                .longs;
            for (property, type_) in [(a, ffi::XA_INTEGER), (d, ffi::XA_ATOM)] {
                let value = conn.get_property(windows[0], property, true, 64);
                assert_eq!(value.map(|v| v.type_), Some(type_));
            }
            break;
        }
    }
    // One transfer is never read: it must expire. The others run at once, two of them to
    // the same window, two into the same property name.
    conn.convert_selection(
        atoms.clipboard,
        atoms.utf8_string,
        abandoned,
        windows[1],
        ffi::CURRENT_TIME,
    );
    let transfers = [
        (windows[0], incoming),
        (windows[1], incoming),
        (windows[0], second),
    ];
    for (window, property) in transfers {
        conn.convert_selection(
            atoms.clipboard,
            atoms.utf8_string,
            property,
            window,
            ffi::CURRENT_TIME,
        );
    }
    conn.flush();
    let mut read: [Vec<u8>; 3] = Default::default();
    let mut started = [false; 3];
    let mut finished = [false; 3];
    while !finished.iter().all(|&f| f)
        && let Some(event) = next(&conn)
    {
        let (window, property, new_value) = match event.kind() {
            ffi::SELECTION_NOTIFY => {
                // SAFETY: the type says this is a selection notify.
                let notify = unsafe { event.selection };
                (notify.requestor, notify.property, false)
            }
            ffi::PROPERTY_NOTIFY => {
                // SAFETY: the type says this is a property event.
                let changed = unsafe { event.property };
                if changed.state != ffi::PROPERTY_NEW_VALUE {
                    continue;
                }
                (changed.window, changed.atom, true)
            }
            _ => continue,
        };
        let Some(at) = transfers.iter().position(|&t| t == (window, property)) else {
            continue;
        };
        if finished[at] || started[at] != new_value {
            continue;
        }
        let value = conn
            .get_property(window, property, true, 1 << 20)
            .expect("a reply");
        if !started[at] {
            assert_eq!(value.type_, atoms.incr, "large text goes incrementally");
            started[at] = true;
        } else if value.bytes.is_empty() {
            finished[at] = true;
        } else {
            read[at].extend_from_slice(&value.bytes);
        }
    }
    // The abandoned transfer began: its announcement waits, never deleted.
    let announced = conn.get_property(windows[1], abandoned, false, 64);
    assert_eq!(announced.map(|p| p.type_), Some(atoms.incr));
    for window in windows {
        conn.destroy_window(window);
    }
    conn.free_colormap(colormap);
    conn.close();
    let texts = read.map(|bytes| {
        finished
            .iter()
            .all(|&f| f)
            .then(|| String::from_utf8(bytes).ok())
            .flatten()
    });
    (answer, texts)
}

struct RawRequests {
    text: String,
    requester: Option<JoinHandle<RawAnswers>>,
    /// Transfers under way when the requests were done, then once the abandoned one had
    /// time to expire.
    counts: Vec<usize>,
    sleeper: Option<JoinHandle<()>>,
}

/// How long the test's transfers may stall.
const TEST_TRANSFER_TIMEOUT: Duration = Duration::from_millis(1000);

impl Handler for RawRequests {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if self.requester.is_none() {
            let inner = inner(cx);
            let mut clipboard = inner.clipboard.borrow_mut();
            clipboard.incr_above = Some(997);
            clipboard.transfer_timeout = TEST_TRANSFER_TIMEOUT;
            drop(clipboard);
            cx.set_clipboard_text(&self.text).expect("set clipboard");
            let proxy = cx.proxy();
            self.requester = Some(std::thread::spawn(move || {
                let requests = panic::catch_unwind(raw_requests);
                proxy.wake();
                requests.unwrap_or_else(|payload| panic::resume_unwind(payload))
            }));
        } else if event == Event::Wake {
            let count = inner(cx).clipboard.borrow().transfer_count();
            self.counts.push(count);
            if self.counts.len() == 1 {
                // Once more, after the abandoned transfer's time is up.
                let proxy = cx.proxy();
                self.sleeper = Some(std::thread::spawn(move || {
                    std::thread::sleep(TEST_TRANSFER_TIMEOUT * 3 / 2);
                    proxy.wake();
                }));
            } else {
                cx.exit();
            }
        }
    }
}

/// What a requestor got for each target: the property's type and bytes or longs, or None
/// where the owner refused.
type Answers = Vec<Option<(ffi::Atom, Vec<u8>, Vec<ffi::Atom>)>>;

/// Asks the clipboard's owner for each target, one at a time, from a connection of its own.
fn request_targets(targets: fn(&Atoms, ffi::Atom) -> Vec<ffi::Atom>) -> Answers {
    let x = ffi::xlib().expect("libX11");
    let conn = Conn::open(x).expect("connection");
    let visual = conn.true_color_visual().expect("visual");
    let colormap = conn.create_colormap(visual.visual);
    let window = conn.create_window((1, 1), &visual, colormap, 0);
    let atoms = Atoms::new(&conn);
    let property = conn.intern(c"_DUYDAS_ANSWER");
    let unknown = conn.intern(c"_DUYDAS_NO_SUCH_TARGET");
    let answers = targets(&atoms, unknown)
        .into_iter()
        .map(|target| {
            conn.convert_selection(atoms.clipboard, target, property, window, ffi::CURRENT_TIME);
            conn.flush();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if !conn.pending() {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                let event = conn.next_event();
                if event.kind() != ffi::SELECTION_NOTIFY {
                    continue;
                }
                // SAFETY: the type says this is a selection notify.
                if unsafe { event.selection }.property == ffi::NONE {
                    return None;
                }
                let value = conn.get_property(window, property, true, 1 << 16)?;
                return Some((value.type_, value.bytes, value.longs));
            }
            panic!("no answer for target {target}");
        })
        .collect();
    conn.destroy_window(window);
    conn.free_colormap(colormap);
    conn.close();
    answers
}

/// TARGETS, STRING and a target no owner knows.
fn string_targets(atoms: &Atoms, unknown: ffi::Atom) -> Vec<ffi::Atom> {
    vec![atoms.targets, ffi::XA_STRING, unknown]
}

#[derive(Default)]
struct Latin1Requests {
    requester: Option<JoinHandle<Answers>>,
    answers: Vec<Answers>,
}

impl Handler for Latin1Requests {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let texts = ["Ça va, ß", "ğ"];
        if self.requester.is_none() && self.answers.is_empty() || event == Event::Wake {
            if let Some(requester) = self.requester.take() {
                self.answers
                    .push(requester.join().expect("requester thread"));
            }
            let Some(text) = texts.get(self.answers.len()) else {
                cx.exit();
                return;
            };
            cx.set_clipboard_text(text).expect("set clipboard");
            let proxy = cx.proxy();
            self.requester = Some(std::thread::spawn(move || {
                let answers = panic::catch_unwind(|| request_targets(string_targets));
                proxy.wake();
                answers.unwrap_or_else(|payload| panic::resume_unwind(payload))
            }));
        }
    }
}

/// STRING is offered and answered only for text Latin-1 holds, in Latin-1. Replaces the
/// session's clipboard, so it only runs when DUYDAS_TEST_CLIPBOARD is set.
#[test]
fn x11_clipboard_offers_string_only_for_latin1_text() {
    let Some(_server) = x_server() else { return };
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    let requests = run(WindowOptions::default(), Latin1Requests::default()).expect("run");
    let [latin1, other] = <[Answers; 2]>::try_from(requests.answers).expect("two rounds");
    let offered = |answers: &Answers| {
        let (type_, _, targets) = answers[0].clone().expect("TARGETS");
        assert_eq!(type_, ffi::XA_ATOM);
        targets.contains(&ffi::XA_STRING)
    };
    assert!(offered(&latin1), "STRING is offered for Latin-1 text");
    assert_eq!(
        latin1[1]
            .as_ref()
            .map(|(type_, bytes, _)| (*type_, bytes.as_slice())),
        Some((ffi::XA_STRING, &b"\xc7a va, \xdf"[..]))
    );
    assert_eq!(latin1[2], None, "an unknown target is refused");
    assert!(!offered(&other), "no STRING for text Latin-1 cannot hold");
    assert_eq!(other[1], None);
    assert_eq!(other[2], None);
}

/// The window answers MULTIPLE as ICCCM says, failed conversions marked, and serves two
/// incremental transfers at once without mixing them. Replaces the session's clipboard, so
/// it only runs when DUYDAS_TEST_CLIPBOARD is set.
#[test]
fn x11_clipboard_answers_multiple_and_parallel_transfers() {
    let Some(_server) = x_server() else { return };
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    let text: String = (0..400)
        .map(|i| format!("Eşzamanlı ğİ 日本 {i}\n"))
        .collect();
    let requests = RawRequests {
        text: text.clone(),
        requester: None,
        counts: Vec::new(),
        sleeper: None,
    };
    let mut requests = run(WindowOptions::default(), requests).expect("run");
    let (answer, texts) = requests
        .requester
        .take()
        .expect("requester")
        .join()
        .expect("requester thread");
    let x = ffi::xlib().expect("libX11");
    let conn = Conn::open(x).expect("connection");
    let atoms = Atoms::new(&conn);
    let [pairs, a, b, c, d] = [
        c"_DUYDAS_PAIRS",
        c"_DUYDAS_A",
        c"_DUYDAS_B",
        c"_DUYDAS_C",
        c"_DUYDAS_D",
    ]
    .map(|name| conn.intern(name));
    conn.close();
    assert_eq!(
        answer,
        [
            atoms.timestamp,
            a,
            ffi::NONE,
            b,
            ffi::NONE,
            c,
            atoms.targets,
            d,
            ffi::NONE,
            ffi::NONE,
            ffi::NONE,
            pairs,
        ]
    );
    for read in texts {
        assert!(
            read.as_deref() == Some(text.as_str()),
            "read {:?} bytes",
            read.map(|r| r.len())
        );
    }
    requests
        .sleeper
        .take()
        .expect("sleeper")
        .join()
        .expect("sleeper thread");
    assert_eq!(requests.counts, [1, 0], "the abandoned transfer, then none");
}

struct OtherLayout {
    /// Pixels read back, with what they should be.
    checked: Vec<(u32, u32)>,
    /// The window's minimum size hint, and what it should be.
    min_size: Option<((i64, i64), (i64, i64))>,
}

impl Handler for OtherLayout {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !matches!(event, Event::Resized { .. }) {
            return;
        }
        let inner = inner(cx);
        let conn = &inner.conn;
        // The minimum size goes to the window manager in physical pixels.
        let hints = conn
            .get_property(inner.window, WM_NORMAL_HINTS, false, 18 * 4)
            .expect("size hints")
            .longs;
        let flag = c_ulong::try_from(ffi::P_MIN_SIZE).expect("a flag");
        assert_ne!(hints[0] & flag, 0, "{hints:?}");
        let (width, height) = scaled((480, 360), cx.scale_factor());
        self.min_size = Some((
            (hints[5] as i64, hints[6] as i64),
            (i64::from(width), i64::from(height)),
        ));
        // Channels in the other order: the damaged area alone is converted and placed.
        let bgr = Masks {
            red: 0x0000_00ff,
            green: 0x0000_ff00,
            blue: 0x00ff_0000,
        };
        let (w, h) = (8, 8);
        let pixels: Vec<u32> = (0..w * h).map(|i| 0x0010_2000 | (i << 16) | i).collect();
        let frame = Frame::new(&pixels, w, h).expect("frame");
        let pixmap = conn.create_pixmap(inner.window, (w, h), inner.depth);
        // A sentinel first: only the damaged area may change.
        const SENTINEL: u32 = 0x00a5_5a3c;
        let filled = vec![SENTINEL; (w * h) as usize];
        let whole = Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        let frame_layout = Frame::new(&filled, w, h).expect("frame");
        assert!(present::put(
            conn,
            pixmap,
            inner.gc,
            inner.depth,
            Masks::FRAME,
            frame_layout,
            &[whole]
        ));
        let damage = Rect {
            x: 2,
            y: 3,
            width: 4,
            height: 4,
        };
        let put = present::put(conn, pixmap, inner.gc, inner.depth, bgr, frame, &[damage]);
        assert!(put);
        conn.sync();
        // Red and blue trade places.
        let swapped = |p: u32| ((p & 0xff) << 16) | (p & 0xff00) | ((p >> 16) & 0xff);
        for (x, y) in [(2, 3), (5, 6), (3, 5)] {
            let at = (y * w + x) as usize;
            self.checked
                .push((pixel(conn, pixmap, x as i32, y as i32), swapped(pixels[at])));
        }
        for (x, y) in [(0, 0), (6, 3), (2, 7)] {
            self.checked.push((pixel(conn, pixmap, x, y), SENTINEL));
        }
        conn.free_pixmap(pixmap);
        cx.exit();
    }
}

/// Visuals whose channels are not 0x00RRGGBB get frames converted, and the window manager
/// learns the minimum size.
#[test]
fn x11_frames_convert_to_other_layouts_and_hints_carry_the_minimum_size() {
    let Some(_server) = x_server() else { return };
    let layout = OtherLayout {
        checked: Vec::new(),
        min_size: None,
    };
    let layout = run(WindowOptions::default(), layout).expect("run");
    assert_eq!(layout.checked.len(), 6);
    for (got, want) in layout.checked {
        assert_eq!(got, want, "{got:#08x} for {want:#08x}");
    }
    let (got, want) = layout.min_size.expect("hints");
    assert_eq!(got, want);
}

/// A clipboard manager on a connection of its own: owns CLIPBOARD_MANAGER and, asked to
/// SAVE_TARGETS, copies the clipboard as UTF-8, as managers do. Returns what it saved.
fn run_manager(ready: &std::sync::mpsc::Sender<()>) -> Option<String> {
    let x = ffi::xlib()?;
    let conn = Conn::open(x)?;
    let visual = conn.true_color_visual()?;
    let colormap = conn.create_colormap(visual.visual);
    let window = conn.create_window((1, 1), &visual, colormap, ffi::PROPERTY_CHANGE_MASK);
    let atoms = Atoms::new(&conn);
    let saved = conn.intern(c"_DUYDAS_TEST_SAVED");
    conn.set_selection_owner(atoms.clipboard_manager, window, ffi::CURRENT_TIME);
    conn.sync();
    ready.send(()).ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut request = None;
    let mut text = None;
    while Instant::now() < deadline {
        if !conn.pending() {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let event = conn.next_event();
        if event.kind() == ffi::SELECTION_REQUEST {
            // SAFETY: the type says this is a selection request.
            let asked = unsafe { event.selection_request };
            if asked.target == atoms.save_targets {
                conn.convert_selection(
                    atoms.clipboard,
                    atoms.utf8_string,
                    saved,
                    window,
                    asked.time,
                );
                request = Some(asked);
            }
        } else if event.kind() == ffi::SELECTION_NOTIFY {
            // SAFETY: the type says this is a selection notify.
            let notify = unsafe { event.selection };
            if notify.property != ffi::NONE {
                text = conn
                    .get_property(window, saved, true, 1 << 20)
                    .and_then(|p| String::from_utf8(p.bytes).ok());
            }
            if let Some(asked) = request.take() {
                let mut reply = XEvent::zeroed();
                reply.selection = ffi::XSelectionEvent {
                    type_: ffi::SELECTION_NOTIFY,
                    serial: 0,
                    send_event: ffi::TRUE,
                    display: conn.dpy,
                    requestor: asked.requestor,
                    selection: asked.selection,
                    target: asked.target,
                    property: asked.property,
                    time: asked.time,
                };
                conn.send_event(asked.requestor, 0, &mut reply);
                conn.flush();
                break;
            }
        }
    }
    conn.destroy_window(window);
    conn.free_colormap(colormap);
    conn.close();
    text
}

struct Copier;

impl Handler for Copier {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        cx.set_clipboard_text("Kopyala: ğİ 日本 😀")
            .expect("set clipboard");
        cx.exit();
    }
}

/// Closing hands the copied text to a running clipboard manager, so it outlives the window.
#[test]
fn x11_closing_hands_the_clipboard_to_a_manager() {
    let Some(_server) = x_server() else { return };
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    let (ready, started) = std::sync::mpsc::channel();
    let manager = std::thread::spawn(move || run_manager(&ready));
    started.recv().expect("the manager starts");
    run(WindowOptions::default(), Copier).expect("run");
    let saved = manager.join().expect("manager thread");
    assert_eq!(saved.as_deref(), Some("Kopyala: ğİ 日本 😀"));
}

/// Takes the desktop from dark to light to no preference.
struct Schemes {
    desktop: std::sync::mpsc::Sender<u32>,
    events: Vec<Event>,
}

impl Handler for Schemes {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::ColorSchemeChanged(Some(ColorScheme::Dark)) => {
                cx.set_dark_title_bar(true);
                self.desktop.send(2).expect("a desktop");
            }
            Event::ColorSchemeChanged(Some(ColorScheme::Light)) => {
                cx.set_dark_title_bar(false);
                self.desktop.send(0).expect("a desktop");
            }
            Event::ColorSchemeChanged(None) => cx.exit(),
            _ => {}
        }
        self.events.push(event);
    }
}

#[test]
fn x11_the_desktop_s_color_scheme_is_followed() {
    let Some(_server) = x_server() else {
        return;
    };
    let Some(desktop) = Desktop::start() else {
        return;
    };
    let schemes = Schemes {
        desktop: desktop.values(),
        events: Vec::new(),
    };
    let schemes = run(WindowOptions::default(), schemes).expect("run");
    assert_eq!(
        schemes.events[2..],
        [
            Event::ColorSchemeChanged(Some(ColorScheme::Dark)),
            Event::ColorSchemeChanged(Some(ColorScheme::Light)),
            Event::ColorSchemeChanged(None),
        ]
    );
}

/// What another program holds over the window.
struct Held<'a> {
    kinds: &'a [&'a CStr],
    list: &'a [u8],
    /// Runs once the window has said whether it takes it, before it is dropped.
    before: &'a dyn Fn(),
}

/// Holds something over the window, and drops it. Gives the actions of the two answers, 0 if it was
/// not taken, and where the window wanted the files.
fn drag_onto(window: Window, held: &Held<'_>) -> (bool, bool, Option<ffi::Atom>) {
    let x = ffi::xlib().expect("libX11");
    let conn = Conn::open(x).expect("connection");
    let visual = conn.true_color_visual().expect("visual");
    let colormap = conn.create_colormap(visual.visual);
    let source = conn.create_window((1, 1), &visual, colormap, ffi::PROPERTY_CHANGE_MASK);
    let [
        selection,
        enter,
        position,
        status,
        leave,
        drop,
        finished,
        type_list,
        copy,
        uri_list,
    ] = [
        c"XdndSelection",
        c"XdndEnter",
        c"XdndPosition",
        c"XdndStatus",
        c"XdndLeave",
        c"XdndDrop",
        c"XdndFinished",
        c"XdndTypeList",
        c"XdndActionCopy",
        c"text/uri-list",
    ]
    .map(|name| conn.intern(name));
    conn.set_selection_owner(selection, source, ffi::CURRENT_TIME);
    let send = |message_type, [a, b, c, d]: [ffi::Atom; 4]| {
        let mut event = XEvent::zeroed();
        event.client = ffi::XClientMessageEvent {
            type_: ffi::CLIENT_MESSAGE,
            serial: 0,
            send_event: ffi::TRUE,
            display: conn.dpy,
            window,
            message_type,
            format: 32,
            data: [source, a, b, c, d].map(|value| value as _),
        };
        conn.send_event(window, 0, &mut event);
        conn.flush();
    };
    let asked_for = std::cell::Cell::new(None);
    // Serves the files until this answer comes.
    let answer = |wanted: ffi::Atom| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !conn.pending() {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let event = conn.next_event();
            if event.kind() == ffi::CLIENT_MESSAGE {
                // SAFETY: the type says this is a client message.
                let message = unsafe { event.client };
                assert_eq!(message.message_type, wanted);
                let data = message.data.map(|value| value as ffi::Atom);
                assert_eq!(data[0], window);
                return data;
            } else if event.kind() == ffi::SELECTION_REQUEST {
                // SAFETY: the type says this is a selection request.
                let asked = unsafe { event.selection_request };
                assert_eq!((asked.selection, asked.target), (selection, uri_list));
                assert_eq!((asked.requestor, asked.time), (window, 7));
                asked_for.set(Some(asked.property));
                if held.list.is_empty() {
                    // It never answers.
                    continue;
                }
                conn.set_bytes(window, asked.property, uri_list, held.list, false);
                let mut notify = XEvent::zeroed();
                notify.selection = ffi::XSelectionEvent {
                    type_: ffi::SELECTION_NOTIFY,
                    serial: 0,
                    send_event: ffi::TRUE,
                    display: conn.dpy,
                    requestor: window,
                    selection,
                    target: uri_list,
                    property: asked.property,
                    time: asked.time,
                };
                conn.send_event(window, 0, &mut notify);
                conn.flush();
            }
        }
        panic!("no answer");
    };
    let kinds: Vec<_> = held.kinds.iter().map(|kind| conn.intern(kind)).collect();
    let has_more = kinds.len() > 3;
    if has_more {
        conn.set_longs(source, type_list, ffi::XA_ATOM, &kinds);
    }
    conn.sync();
    let kind = |at| kinds.get(at).copied().unwrap_or_default();
    let version = |version: ffi::Atom| {
        let about = version << 24 | ffi::Atom::from(has_more);
        send(enter, [about, kind(0), kind(1), kind(2)]);
    };
    // None of these gets an answer, which would come before the one that is waited for.
    send(position, [0, 0, 7, copy]);
    version(2);
    send(position, [0, 0, 7, copy]);
    version(5);
    send(leave, [0; 4]);
    send(drop, [0, 7, 0, 0]);
    version(5);
    send(position, [0, 0, 7, copy]);
    let status = answer(status);
    (held.before)();
    send(drop, [0, 7, 0, 0]);
    let end = answer(finished);
    for (is_taken, action) in [(status[1], status[4]), (end[1], end[2])] {
        assert_eq!(action, if is_taken == 1 { copy } else { 0 });
    }
    conn.destroy_window(source);
    conn.free_colormap(colormap);
    conn.close();
    (status[1] == 1, end[1] == 1, asked_for.get())
}

type Case<'a> = (&'a [&'a CStr], &'a [u8], &'a dyn Fn());
type Dragged = Vec<(bool, bool, Option<ffi::Atom>)>;

#[derive(Default)]
struct Dropping {
    source: Option<std::thread::JoinHandle<Dragged>>,
    is_off: Arc<AtomicBool>,
    dropped: Vec<Vec<std::path::PathBuf>>,
}

impl Handler for Dropping {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let inner = inner(cx);
        let (window, aware) = (inner.window, inner.conn.intern(c"XdndAware"));
        let version = |inner: &Inner| {
            let version = inner.conn.get_property(window, aware, false, 64);
            version.map(|version| (version.type_, version.longs))
        };
        if self.source.is_none() {
            assert_eq!(version(&inner), Some((ffi::NONE, Vec::new())));
            // Nothing is taken from a window that is not there.
            cx.set_visible(true);
            cx.take_files(true);
            assert_eq!(version(&inner), Some((ffi::XA_ATOM, vec![5])));
            let (proxy, is_off) = (cx.proxy(), Arc::clone(&self.is_off));
            self.source = Some(std::thread::spawn(move || {
                let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                    let files = b"file:///ev/a%20b.txt\r\n".as_slice();
                    let many = [c"a", c"b", c"c", c"d", c"text/uri-list"];
                    let turn_off = || {
                        proxy.wake();
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while !is_off.load(Ordering::SeqCst) {
                            assert!(Instant::now() < deadline, "it was not turned off");
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    };
                    let nothing = || {};
                    let cases: [Case<'_>; 6] = [
                        (&many[4..], files, &nothing),
                        (&many, files, &nothing),
                        (&many[..3], files, &nothing),
                        (&many[4..], b"https://x/y", &nothing),
                        (&many[4..], b"", &nothing),
                        (&many[4..], files, &turn_off),
                    ];
                    let held = |(kinds, list, before)| Held {
                        kinds,
                        list,
                        before,
                    };
                    cases.map(|case| drag_onto(window, &held(case))).to_vec()
                }));
                proxy.wake();
                result.unwrap_or_else(|payload| panic::resume_unwind(payload))
            }));
        }
        match event {
            Event::FilesDropped(files) => self.dropped.push(files),
            Event::Wake if self.is_off.load(Ordering::SeqCst) => cx.exit(),
            Event::Wake => {
                cx.take_files(false);
                assert_eq!(version(&inner), Some((ffi::NONE, Vec::new())));
                self.is_off.store(true, Ordering::SeqCst);
                if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.is_finished())
                {
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn x11_files_are_dropped_on_the_window() {
    let Some(_server) = x_server() else { return };
    let mut dropping = run(WindowOptions::default(), Dropping::default()).expect("run");
    let source = dropping.source.take().expect("started");
    let dragged = source.join().expect("the other program");
    let taken: Vec<_> = dragged.iter().map(|it| (it.0, it.1)).collect();
    // What is no file is not taken at all. Of the others, only the window that gets some says so.
    let [yes, no, shown] = [(true, true), (false, false), (true, false)];
    assert_eq!(taken, [yes, yes, no, shown, shown, shown]);
    let file = vec![std::path::PathBuf::from("/ev/a b.txt")];
    assert_eq!(dropping.dropped, [file.clone(), file]);
    // Whoever is late does not write where the next one does.
    let places: Vec<_> = dragged.iter().filter_map(|it| it.2).collect();
    assert_eq!(places.len(), 4);
    assert!(places.windows(2).all(|two| two[0] != two[1]));
}

#[test]
fn x11_the_user_comes_back_by_a_notice() {
    let Some(_server) = x_server() else { return };
    let token = "shell-1-pc-2_TIME1234".to_owned();
    let Some(desktop) = notices::tests::Desktop::start(token) else {
        return;
    };
    // In the place of a window manager.
    let manager = Conn::open(ffi::xlib().expect("libX11")).expect("display");
    manager.select_input(manager.root, ffi::SUBSTRUCTURE_NOTIFY_MASK);
    manager.sync();
    let options = WindowOptions {
        title: "Duydaş".to_owned(),
        ..WindowOptions::default()
    };
    run(options, notices::tests::Noticed::default()).expect("run");
    desktop.end();
    manager.sync();
    let active_window = manager.intern(c"_NET_ACTIVE_WINDOW");
    let mut asked = 0;
    while manager.pending() {
        let event = manager.next_event();
        if event.kind() == ffi::CLIENT_MESSAGE {
            // SAFETY: the type says that it is one.
            let message = unsafe { event.client };
            if message.message_type == active_window {
                assert_eq!(
                    (message.format, message.data[..2].to_vec()),
                    (32, vec![1, 1234])
                );
                asked += 1;
            }
        }
    }
    manager.close();
    assert_eq!(asked, 1);
}

/// A server takes 256 of them or so, and each call has a new one.
#[test]
fn x11_a_key_that_is_no_longer_watched_leaves_no_connection() {
    let Some(_server) = x_server() else {
        return;
    };
    for time in 0..600 {
        let keyboard = super::keyboard::Keyboard::open(0xffc5, 66);
        assert!(keyboard.is_some(), "after {time}");
    }
}

/// Whoever plays has no window of the app in front, and holds other keys too. It presses keys for all
/// programs, so it needs to be asked for.
#[test]
fn x11_a_key_is_seen_without_a_window() {
    use crate::held::{Event as Told, Key as Held, Watch};
    use std::sync::mpsc::channel;

    const LONG: Duration = Duration::from_secs(10);
    if std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none() {
        return;
    }
    let Some(_server) = x_server() else {
        return;
    };
    let conn = Conn::open(ffi::xlib().expect("libX11")).expect("a connection");
    let fake_key: FakeKey = symbol(XTST, c"XTestFakeKeyEvent");
    let press = |code: c_uint, down: bool| {
        // SAFETY: a live display, and a code that its keyboard has.
        unsafe { fake_key(conn.dpy, code, Bool::from(down), 0) };
        conn.sync();
    };
    let other = keycode(&conn, 0x61);
    // Many layouts have no F13, and then the place of the key counts.
    let f13 = 183 + 8;
    for (key, code) in [
        (Held::F(8), keycode(&conn, 0xffc5)),
        (Held::RightControl, keycode(&conn, 0xffe4)),
        (Held::F(13), f13),
    ] {
        let (say, told) = channel();
        let tell = move |event| {
            let _ = say.send(event);
        };
        let _watch = Watch::start(Some(key), "", tell);
        let is_quiet = || told.recv_timeout(Duration::from_millis(100)).is_err();
        press(other, true);
        assert!(is_quiet(), "{key}: that is another one");
        press(code, true);
        assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(true)), "{key}");
        press(other, false);
        assert!(is_quiet(), "{key}: it is still held");
        press(code, false);
        assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(false)), "{key}");
    }
    conn.close();
}

/// Looks at what the server has for the window.
#[derive(Default)]
struct WithIcon {
    icon: Vec<c_ulong>,
}

impl Handler for WithIcon {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        let inner = inner(cx);
        let icon = inner.wm.net_wm_icon;
        let found = inner.conn.get_property(inner.window, icon, false, 1 << 20);
        // Xlib reads 32 bits as a signed number and widens them.
        let longs = found.map(|it| it.longs).unwrap_or_default();
        self.icon = longs.into_iter().map(|it| it & 0xffff_ffff).collect();
        cx.exit();
    }
}

#[test]
fn x11_the_window_has_its_icon_in_all_sizes() {
    let Some(_server) = x_server() else { return };
    let image = |side: u32, pixel| IconImage {
        side,
        pixels: vec![pixel; (side * side) as usize],
    };
    let broken = IconImage {
        side: 9,
        pixels: vec![1],
    };
    let options = WindowOptions {
        icon: vec![image(4096, 0), image(2, 0xff35_c4c0), broken, image(1, 7)],
        ..WindowOptions::default()
    };
    let found = run(options, WithIcon::default()).expect("run");
    let color = 0xff35_c4c0;
    assert_eq!(found.icon, [2, 2, color, color, color, color, 1, 1, 7]);
    let none = run(WindowOptions::default(), WithIcon::default()).expect("run");
    assert!(none.icon.is_empty());
}
