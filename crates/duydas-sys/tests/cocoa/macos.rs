//! The tests, and what they need from AppKit to play the user.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_void};
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;
use std::ptr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use duydas_sys::window::{
    self, ColorScheme, Context, Error, Event, Frame, Handler, ImeEvent, Key, KeyEvent, Modifiers,
    Notice, PointerButton, Rect, WindowOptions,
};

use crate::objc::*;

mod access;
mod files;
mod held;
mod keyboard;

const TESTS: &[(&str, fn())] = &[
    ("startup_reports_scale_then_size", startup),
    ("a_window_appears_with_its_first_frame", first_frame),
    ("frames_reach_the_screen", screen),
    ("frames_are_paced", paced),
    ("resizing_exposes_the_whole_window", resizing),
    ("windows_hide_and_show_again", hiding),
    ("other_threads_wake_the_loop", waking),
    ("wakes_do_not_hold_frames_back", wakes_and_frames),
    ("keys_are_named_and_type", typing),
    ("command_keys_do_what_menus_would", command_keys),
    ("input_methods_compose_and_commit", composing),
    ("disallowing_input_methods_commits", disallowing),
    (
        "dead_keys_compose_without_an_input_method",
        keyboard::dead_keys,
    ),
    ("secrets_are_typed_in_private", keyboard::secure_input),
    ("a_key_is_seen_from_anywhere", held::watched),
    ("the_candidate_window_follows_the_cursor", candidate_window),
    ("the_pointer_moves_clicks_and_scrolls", pointing),
    ("the_color_scheme_is_followed", color_scheme),
    ("closing_asks_first", closing),
    ("files_are_dropped_on_the_window", files::dropped),
    ("the_dialog_for_files_can_be_cancelled", files::cancelled),
    ("the_dialog_for_files_goes_with_the_window", files::closed),
    (
        "screen_readers_read_the_tree_and_ask_the_window",
        access::screen_readers,
    ),
    ("the_clipboard_goes_both_ways", clipboard),
    ("notices_are_counted_at_the_dock_icon", notices),
    ("panics_reach_the_caller", panicking),
    ("windows_need_the_main_thread_to_themselves", threads),
];

/// The window's size, in logical pixels: what a small screen has room for.
const SIZE: (u32, u32) = (640, 480);

fn options() -> WindowOptions {
    WindowOptions {
        size: SIZE,
        ..WindowOptions::default()
    }
}

/// Longer than every test takes.
const TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in TESTS {
                println!("{name}: test");
            }
        }
        return ExitCode::SUCCESS;
    }
    let mut filters = Vec::new();
    let mut skipped = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--skip" => skipped.extend(words.next()),
            "--format" | "--color" | "--test-threads" | "--logfile" => {
                words.next();
            }
            flag if flag.starts_with('-') => {}
            _ => filters.push(word),
        }
    }
    let matches = |name: &str, filter: &String| {
        if has("--exact") {
            name == filter
        } else {
            name.contains(filter.as_str())
        }
    };
    let wanted = |name: &str| {
        !has("--ignored")
            && (filters.is_empty() || filters.iter().any(|f| matches(name, f)))
            && !skipped.iter().any(|f| matches(name, f))
    };
    let mut failed = 0;
    for (name, test) in TESTS.iter().filter(|(name, _)| wanted(name)) {
        let (done, watchdog) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            if watchdog.recv_timeout(TIMEOUT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                eprintln!("the test hung");
                std::process::exit(101);
            }
        });
        let outcome = panic::catch_unwind(AssertUnwindSafe(test));
        drop(done);
        let _ = thread.join();
        println!(
            "test {name} ... {}",
            if outcome.is_ok() { "ok" } else { "FAILED" }
        );
        failed += u32::from(outcome.is_err());
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        println!("{failed} failed");
        ExitCode::from(101)
    }
}

// AppKit

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct NSSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NSRange {
    location: usize,
    length: usize,
}

plain!(NSPoint, NSSize, NSRect, NSRange);

const NO_RANGE: NSRange = NSRange {
    location: isize::MAX as usize,
    length: 0,
};

classes! {
    NSAppearance = c"NSAppearance";
    NSApplication = c"NSApplication";
    NSArray = c"NSArray";
    NSEvent = c"NSEvent";
    NSObject = c"NSObject";
    NSString = c"NSString";
    NSWindow = c"NSWindow";
    View = c"DuydasView";
}

class_methods!(NSApplication {
    shared = c"sharedApplication"() -> NSApplication;
});

methods!(NSApplication {
    post_event = c"postEvent:atStart:"(event: &NSEvent, at_start: bool) -> ();
    windows = c"windows"() -> NSArray;
    set_appearance = c"setAppearance:"(appearance: Option<&NSAppearance>) -> ();
});

class_methods!(NSAppearance {
    named = c"appearanceNamed:"(name: &NSString) -> Option<NSAppearance>;
});

methods!(NSArray {
    count = c"count"() -> usize;
    window = c"objectAtIndex:"(index: usize) -> NSWindow;
});

methods!(NSObject {
    became_key = c"windowDidBecomeKey:"(notification: Option<&NSObject>) -> ();
    resigned_key = c"windowDidResignKey:"(notification: Option<&NSObject>) -> ();
});

methods!(NSWindow {
    content_view = c"contentView"() -> Option<NSObject>;
    is_visible = c"isVisible"() -> bool;
    delegate = c"delegate"() -> Option<NSObject>;
    appearance = c"appearance"() -> Option<NSAppearance>;
    number = c"windowNumber"() -> isize;
    set_content_size = c"setContentSize:"(size: NSSize) -> ();
    perform_close = c"performClose:"(sender: Option<&NSObject>) -> ();
    rect_from_screen = c"convertRectFromScreen:"(rect: NSRect) -> NSRect;
});

methods!(View {
    key_down = c"keyDown:"(event: &NSEvent) -> ();
    key_up = c"keyUp:"(event: &NSEvent) -> ();
    flags_changed = c"flagsChanged:"(event: &NSEvent) -> ();
    mouse_down = c"mouseDown:"(event: &NSEvent) -> ();
    mouse_up = c"mouseUp:"(event: &NSEvent) -> ();
    mouse_moved = c"mouseMoved:"(event: &NSEvent) -> ();
    mouse_dragged = c"mouseDragged:"(event: &NSEvent) -> ();
    scroll_wheel = c"scrollWheel:"(event: &NSEvent) -> ();
    set_marked_text = c"setMarkedText:selectedRange:replacementRange:"(
        text: &NSString,
        selected: NSRange,
        replacement: NSRange
    ) -> ();
    insert_text = c"insertText:replacementRange:"(text: &NSString, replacement: NSRange) -> ();
    unmark_text = c"unmarkText"() -> ();
    has_marked_text = c"hasMarkedText"() -> bool;
    marked_range = c"markedRange"() -> NSRange;
});

class_methods!(NSEvent {
    key = c"keyEventWithType:location:modifierFlags:timestamp:windowNumber:context:characters:charactersIgnoringModifiers:isARepeat:keyCode:"(
        kind: usize,
        location: NSPoint,
        flags: usize,
        timestamp: f64,
        window: isize,
        context: Option<&NSObject>,
        characters: &NSString,
        unmodified: &NSString,
        repeat: bool,
        code: u16
    ) -> NSEvent;
    mouse = c"mouseEventWithType:location:modifierFlags:timestamp:windowNumber:context:eventNumber:clickCount:pressure:"(
        kind: usize,
        location: NSPoint,
        flags: usize,
        timestamp: f64,
        window: isize,
        context: Option<&NSObject>,
        number: isize,
        clicks: isize,
        pressure: f32
    ) -> NSEvent;
});

const CAPS_LOCK: usize = 1 << 16;
const SHIFT: usize = 1 << 17;
const CONTROL: usize = 1 << 18;
const COMMAND: usize = 1 << 20;

fn string(text: &str) -> NSString {
    // SAFETY: every class has `alloc`, which takes nothing and returns an object.
    let raw: RawId = unsafe { ().send(class::<NSString>(), sel!(c"alloc")) };
    let args = (text.as_ptr(), text.len(), 4_usize);
    // SAFETY: the initializer copies that many bytes of UTF-8, encoding 4.
    let raw: RawId = unsafe { args.send(raw, sel!(c"initWithBytes:length:encoding:")) };
    // SAFETY: an initializer returns the reference `alloc` made.
    let id = unsafe { Id::owned(raw) };
    NSString::from_id(id.expect("a string"))
}

/// The window under test and its view.
fn window_and_view() -> (NSWindow, View) {
    let windows = NSApplication::shared().windows();
    (0..windows.count())
        .map(|index| windows.window(index))
        .find_map(|window| {
            let view = window.content_view()?;
            is_kind_of::<View>(view.id()).then(|| (window, View::from_id(view.id().clone())))
        })
        .expect("the window")
}

fn view() -> View {
    window_and_view().1
}

fn key(code: u16, flags: usize, text: &str, pressed: bool) -> NSEvent {
    let kind = if pressed { 10 } else { 11 };
    press_or_release(kind, code, flags, text, false)
}

/// The key is held down.
fn repeated(code: u16, text: &str) -> NSEvent {
    press_or_release(10, code, 0, text, true)
}

fn press_or_release(kind: usize, code: u16, flags: usize, text: &str, repeat: bool) -> NSEvent {
    let number = window_and_view().0.number();
    let text = string(text);
    let origin = NSPoint::default();
    NSEvent::key(
        kind, origin, flags, 0.0, number, None, &text, &text, repeat, code,
    )
}

// Handlers

/// Records events, after showing each to a step of the test.
struct Driver<F> {
    step: F,
    events: Vec<Event>,
}

impl<F: FnMut(&mut Context, &Event)> Handler for Driver<F> {
    fn event(&mut self, cx: &mut Context, event: Event) {
        (self.step)(cx, &event);
        // The first depends on the machine.
        let machine = self.events.len() == 2 && matches!(event, Event::ColorSchemeChanged(_));
        if !machine {
            self.events.push(event);
        }
    }
}

/// Runs a window and returns its events.
fn drive(options: WindowOptions, step: impl FnMut(&mut Context, &Event) + 'static) -> Vec<Event> {
    let driver = Driver {
        step,
        events: Vec::new(),
    };
    window::run(options, driver).expect("run").events
}

/// Runs a hidden window, plays the user once it is ready, and returns the events of that.
fn play(user: impl Fn(&mut Context) + 'static) -> Vec<Event> {
    let events = drive(options(), move |cx, event| match event {
        Event::Resized { .. } => {
            user(cx);
            assert!(cx.proxy().wake());
        }
        Event::Wake => cx.exit(),
        _ => {}
    });
    let start = events
        .iter()
        .position(|e| matches!(e, Event::Resized { .. }));
    let end = events.len() - 1;
    assert_eq!(events[end], Event::Wake);
    events[start.expect("Resized") + 1..end].to_vec()
}

/// Presents the whole window in one color above and one below its middle.
fn present(cx: &mut Context, top: u32, bottom: u32) {
    let (width, height) = cx.size();
    let half = (width * (height / 2)) as usize;
    let mut pixels = vec![top; half];
    pixels.resize((width * height) as usize, bottom);
    let frame = Frame::new(&pixels, width, height).expect("frame");
    cx.present(frame, &[whole(cx)]).expect("present");
}

fn whole(cx: &Context) -> Rect {
    let (width, height) = cx.size();
    Rect {
        x: 0,
        y: 0,
        width,
        height,
    }
}

// Tests

fn startup() {
    let events = drive(options(), |cx, event| {
        if let Event::Resized { width, height } = *event {
            assert_eq!(cx.size(), (width, height));
            let scale = cx.scale_factor();
            assert_eq!(width, (SIZE.0 as f32 * scale).round() as u32);
            assert_eq!(height, (SIZE.1 as f32 * scale).round() as u32);
            assert!(!window_and_view().0.is_visible());
            cx.exit();
        }
    });
    assert!(
        matches!(
            events[..],
            [Event::ScaleFactorChanged { .. }, Event::Resized { .. }]
        ),
        "{events:?}"
    );
}

fn first_frame() {
    for visible in [false, true] {
        let frames = Rc::new(Cell::new(0));
        let count = Rc::clone(&frames);
        let options = WindowOptions {
            visible,
            ..options()
        };
        drive(options, move |cx, event| match *event {
            Event::Resized { .. } if count.get() == 0 => cx.request_redraw(),
            Event::RedrawRequested { exposed } => {
                count.set(count.get() + 1);
                if count.get() == 1 {
                    assert!(!window_and_view().0.is_visible());
                    assert_eq!(exposed, Some(whole(cx)));
                    cx.set_visible(true);
                    assert!(!window_and_view().0.is_visible());
                    present(cx, 0, 0);
                    assert!(window_and_view().0.is_visible());
                    cx.request_redraw();
                } else {
                    cx.exit();
                }
            }
            _ => {}
        });
        assert_eq!(frames.get(), 2);
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: RawId) -> usize;
    fn CGImageGetHeight(image: RawId) -> usize;
    fn CGImageGetBytesPerRow(image: RawId) -> usize;
    fn CGImageGetDataProvider(image: RawId) -> RawId;
    fn CGDataProviderCopyData(provider: RawId) -> RawId;
    fn CFDataGetBytePtr(data: RawId) -> *const u8;
    fn CFDataGetLength(data: RawId) -> isize;
    fn CGEventCreateScrollWheelEvent(
        source: RawId,
        units: u32,
        wheels: u32,
        wheel1: i32,
        ...
    ) -> RawId;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// A picture of the window: its size, the bytes of a row, and the bytes. None if the system does
/// not allow one.
fn capture() -> Option<(usize, usize, usize, Vec<u8>)> {
    type Capture = unsafe extern "C" fn(NSRect, u32, u32, u32) -> RawId;
    const NAME: &CStr = c"CGWindowListCreateImage";
    const ONLY_THIS_WINDOW: u32 = 1 << 3;
    const NO_SHADOW_BEST_RESOLUTION: u32 = 1 | 1 << 3;
    let no_rect = NSRect {
        origin: NSPoint {
            x: f64::INFINITY,
            y: f64::INFINITY,
        },
        size: NSSize::default(),
    };
    let number = u32::try_from(window_and_view().0.number()).ok()?;
    // SDKs since macOS 15 no longer declare the function.
    // SAFETY: -2 is RTLD_DEFAULT, and the name a C string.
    let function = unsafe {
        dlsym(
            ptr::without_provenance_mut(-2_isize as usize),
            NAME.as_ptr(),
        )
    };
    if function.is_null() {
        return None;
    }
    // SAFETY: the function has this type.
    let function = unsafe { std::mem::transmute::<*mut c_void, Capture>(function) };
    // SAFETY: plain values; the result is an image for the caller, or null.
    let image = unsafe { function(no_rect, ONLY_THIS_WINDOW, number, NO_SHADOW_BEST_RESOLUTION) };
    // SAFETY: as above.
    let image = unsafe { Id::owned(image) }?;
    // SAFETY: a live image.
    let width = unsafe { CGImageGetWidth(image.as_ptr()) };
    // SAFETY: a live image.
    let height = unsafe { CGImageGetHeight(image.as_ptr()) };
    // SAFETY: a live image.
    let stride = unsafe { CGImageGetBytesPerRow(image.as_ptr()) };
    // SAFETY: a live image.
    let provider = unsafe { CGImageGetDataProvider(image.as_ptr()) };
    // SAFETY: the image's data provider.
    let data = unsafe { CGDataProviderCopyData(provider) };
    // SAFETY: the copy is for the caller.
    let data = unsafe { Id::owned(data) }?;
    // SAFETY: live data.
    let bytes = unsafe { CFDataGetBytePtr(data.as_ptr()) };
    // SAFETY: live data.
    let length = unsafe { CFDataGetLength(data.as_ptr()) }.unsigned_abs();
    if bytes.is_null() || width == 0 {
        return None;
    }
    // SAFETY: the data holds that many bytes.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec();
    Some((width, height, stride, bytes))
}

fn screen() {
    let frames = Rc::new(Cell::new(0));
    let options = WindowOptions {
        size: (400, 300),
        min_size: None,
        ..WindowOptions::default()
    };
    drive(options, move |cx, event| match *event {
        Event::Resized { .. } => cx.request_redraw(),
        Event::RedrawRequested { .. } => {
            frames.set(frames.get() + 1);
            cx.set_visible(true);
            present(cx, 0x00FF_0000, 0x0000_00FF);
            cx.request_redraw();
            if frames.get() < 20 {
                return;
            }
            cx.exit();
            let Some((width, height, stride, bytes)) = capture() else {
                eprintln!("the system allows no picture of the window");
                return;
            };
            let (w, h) = cx.size();
            let (w, h) = (w as usize, h as usize);
            assert_eq!(width, w);
            assert!(height >= h, "{height} rows for {h} and a title bar");
            let pixel = |x: usize, y: usize| {
                let at = (height - h + y) * stride + x * 4;
                let [b, g, r] = [bytes[at], bytes[at + 1], bytes[at + 2]];
                if r > 200 && b < 80 {
                    "red"
                } else if b > 200 && r < 80 {
                    "blue"
                } else {
                    eprintln!("({x}, {y}): {r} {g} {b}");
                    "other"
                }
            };
            for x in [40, w / 2, w - 40] {
                assert_eq!(pixel(x, 2), "red");
                assert_eq!(pixel(x, h / 2 - 2), "red");
                assert_eq!(pixel(x, h / 2 + 2), "blue");
                assert_eq!(pixel(x, h - 40), "blue");
            }
        }
        _ => {}
    });
}

fn paced() {
    let start = Cell::new(None);
    let frames = Cell::new(0);
    drive(options(), move |cx, event| match event {
        Event::Resized { .. } => cx.request_redraw(),
        Event::RedrawRequested { .. } => {
            let first = start.get().unwrap_or_else(Instant::now);
            start.set(Some(first));
            frames.set(frames.get() + 1);
            if frames.get() == 1 {
                cx.set_visible(true);
            }
            present(cx, frames.get(), 0);
            cx.request_redraw();
            if frames.get() == 13 {
                let taken = first.elapsed();
                // No screen shows more than 240 a second, and one nobody sees gets 4.
                assert!(taken >= Duration::from_millis(48), "{taken:?}");
                assert!(taken < Duration::from_secs(6), "{taken:?}");
                eprintln!("12 frames in {taken:?}");
                cx.exit();
            }
        }
        _ => {}
    });
}

fn resizing() {
    let frames = Cell::new(0);
    let resized = Rc::new(Cell::new(None));
    let seen = Rc::clone(&resized);
    drive(options(), move |cx, event| match *event {
        Event::Resized { width, height } => {
            if frames.get() == 0 {
                cx.request_redraw();
            } else {
                seen.set(Some((width, height)));
            }
        }
        Event::RedrawRequested { exposed } => {
            frames.set(frames.get() + 1);
            match frames.get() {
                1 => cx.set_visible(true),
                2 => {
                    assert_eq!(exposed, None);
                    let size = NSSize {
                        width: 560.0,
                        height: 420.0,
                    };
                    window_and_view().0.set_content_size(size);
                    return;
                }
                _ => {
                    assert_eq!(seen.get(), Some(cx.size()));
                    assert_eq!(exposed, Some(whole(cx)));
                    let scale = cx.scale_factor();
                    let size = ((560.0 * scale) as u32, (420.0 * scale) as u32);
                    assert_eq!(cx.size(), size);
                    present(cx, 0, 0);
                    return cx.exit();
                }
            }
            present(cx, 0, 0);
            cx.request_redraw();
        }
        _ => {}
    });
    assert!(resized.get().is_some());
}

fn hiding() {
    let frames = Rc::new(Cell::new(0));
    let count = Rc::clone(&frames);
    drive(options(), move |cx, event| match *event {
        Event::Resized { .. } => cx.request_redraw(),
        Event::RedrawRequested { exposed } => {
            count.set(count.get() + 1);
            let window = window_and_view().0;
            match count.get() {
                1 | 4 => {
                    assert_eq!(exposed, Some(whole(cx)));
                    cx.set_visible(true);
                    present(cx, 0, 0);
                    assert!(window.is_visible());
                }
                2 => {
                    cx.set_visible(false);
                    assert!(!window.is_visible());
                }
                3 => {
                    // Hidden windows show nothing.
                    present(cx, 0, 0);
                    assert!(!window.is_visible());
                }
                _ => cx.exit(),
            }
            cx.request_redraw();
        }
        _ => {}
    });
    assert_eq!(frames.get(), 5);
}

fn waking() {
    let proxy = Rc::new(RefCell::new(None));
    let kept = Rc::clone(&proxy);
    let events = drive(options(), move |cx, event| match event {
        Event::Resized { .. } => {
            let proxy = cx.proxy();
            *kept.borrow_mut() = Some(proxy.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                assert!(proxy.wake());
                // The window may be gone after the first.
                for _ in 0..100 {
                    proxy.wake();
                }
            });
        }
        Event::Wake => cx.exit(),
        _ => {}
    });
    let wakes = events.iter().filter(|e| **e == Event::Wake).count();
    assert_eq!(wakes, 1);
    assert!(!proxy.take().expect("proxy").wake(), "the window is gone");
}

fn wakes_and_frames() {
    for show in [false, true] {
        let counts = Rc::new(Cell::new((0_u32, 0_u32)));
        let seen = Rc::clone(&counts);
        drive(options(), move |cx, event| {
            let (wakes, frames) = seen.get();
            match event {
                Event::Resized { .. } => {
                    cx.set_visible(show);
                    cx.request_redraw();
                    cx.proxy().wake();
                }
                Event::Wake => {
                    seen.set((wakes + 1, frames));
                    cx.proxy().wake();
                }
                Event::RedrawRequested { .. } => {
                    seen.set((wakes, frames + 1));
                    if show {
                        present(cx, 0, 0);
                    }
                    cx.request_redraw();
                    if frames == 4 {
                        cx.exit();
                    }
                }
                _ => {}
            }
        });
        assert_eq!(counts.get().1, 5);
    }
}

fn key_event(name: Key, scancode: u16, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key(KeyEvent {
        key: name,
        scancode,
        pressed,
        repeat: false,
        modifiers,
    })
}

fn typing() {
    let none = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..none
    };
    let events = play(|cx| {
        cx.set_ime_allowed(true);
        let view = view();
        view.key_down(&key(0x00, 0, "a", true));
        view.key_up(&key(0x00, 0, "a", false));
        view.flags_changed(&key(0x38, SHIFT | 2, "", true));
        view.key_down(&key(0x0B, SHIFT, "B", true));
        view.key_up(&key(0x0B, SHIFT, "B", false));
        view.flags_changed(&key(0x38, 0, "", true));
        view.key_down(&key(0x24, 0, "\r", true));
        view.key_down(&key(0x7B, 0, "\u{F702}", true));
        cx.set_ime_allowed(false);
        view.key_down(&key(0x00, 0, "a", true));
        view.key_down(&key(0x7B, 0, "\u{F702}", true));
    });
    let (a, b) = (Key::Character('a'), Key::Character('b'));
    assert_eq!(
        events,
        [
            key_event(a, 0x1E, true, none),
            Event::Char('a'),
            key_event(a, 0x1E, false, none),
            key_event(Key::Shift, 0x2A, true, shift),
            key_event(b, 0x30, true, shift),
            Event::Char('B'),
            key_event(b, 0x30, false, shift),
            key_event(Key::Shift, 0x2A, false, none),
            key_event(Key::Enter, 0x1C, true, none),
            key_event(Key::ArrowLeft, 0xE04B, true, none),
            key_event(a, 0x1E, true, none),
            Event::Char('a'),
            key_event(Key::ArrowLeft, 0xE04B, true, none),
        ]
    );
}

fn command_keys() {
    let command = Modifiers {
        logo: true,
        ..Modifiers::default()
    };
    let frames = Cell::new(0);
    let closing = Cell::new(0);
    // Through the loop, as AppKit treats them differently from other keys.
    let events = drive(options(), move |cx, event| match event {
        Event::Resized { .. } => cx.request_redraw(),
        Event::RedrawRequested { .. } => {
            frames.set(frames.get() + 1);
            if frames.get() == 1 {
                cx.set_visible(true);
                present(cx, 0, 0);
                cx.request_redraw();
            } else if frames.get() == 2 {
                let app = NSApplication::shared();
                for event in [
                    key(0x0C, COMMAND, "q", true),
                    key(0x08, COMMAND, "c", true),
                    key(0x08, COMMAND, "c", false),
                    key(0x0D, COMMAND, "w", true),
                ] {
                    app.post_event(&event, false);
                }
            }
        }
        Event::CloseRequested => {
            closing.set(closing.get() + 1);
            if closing.get() == 2 {
                cx.exit();
            }
        }
        _ => {}
    });
    let events: Vec<Event> = events
        .into_iter()
        .filter(|e| matches!(e, Event::Key(_) | Event::CloseRequested | Event::Char(_)))
        .collect();
    let c = Key::Character('c');
    assert_eq!(
        events,
        [
            Event::CloseRequested,
            key_event(c, 0x2E, true, command),
            key_event(c, 0x2E, false, command),
            Event::CloseRequested,
        ]
    );
}

fn range(location: usize) -> NSRange {
    NSRange {
        location,
        length: 0,
    }
}

fn preedit(text: &str, cursor: usize) -> Event {
    Event::Ime(ImeEvent::Preedit {
        text: text.to_owned(),
        cursor: Some(cursor),
    })
}

fn commit(text: &str) -> Event {
    Event::Ime(ImeEvent::Commit(text.to_owned()))
}

fn composing() {
    let events = play(|_cx| {
        let view = view();
        assert!(!view.has_marked_text());
        view.set_marked_text(&string("k"), range(1), NO_RANGE);
        view.set_marked_text(&string("かん"), range(2), NO_RANGE);
        assert!(view.has_marked_text());
        assert_eq!(view.marked_range().length, 2);
        view.insert_text(&string("漢"), NO_RANGE);
        assert!(!view.has_marked_text());
        // Without a composition, as from the emoji picker.
        view.insert_text(&string("😀"), NO_RANGE);
        view.set_marked_text(&string("ab"), range(2), NO_RANGE);
        view.unmark_text();
        // Given up.
        view.set_marked_text(&string("x"), range(1), NO_RANGE);
        view.set_marked_text(&string(""), range(0), NO_RANGE);
    });
    let (start, end) = (Event::Ime(ImeEvent::Start), Event::Ime(ImeEvent::End));
    assert_eq!(
        events,
        [
            start.clone(),
            preedit("k", 1),
            preedit("かん", 6),
            commit("漢"),
            end.clone(),
            Event::Char('😀'),
            start.clone(),
            preedit("ab", 2),
            commit("ab"),
            end.clone(),
            start,
            preedit("x", 1),
            end,
        ]
    );
}

fn disallowing() {
    let events = play(|cx| {
        let view = view();
        view.set_marked_text(&string("か"), range(1), NO_RANGE);
        cx.set_ime_allowed(false);
        assert!(!view.has_marked_text());
        view.insert_text(&string("z"), NO_RANGE);
    });
    assert_eq!(
        events,
        [
            Event::Ime(ImeEvent::Start),
            preedit("か", 3),
            commit("か"),
            Event::Ime(ImeEvent::End),
            Event::Char('z'),
        ]
    );
}

fn candidate_window() {
    play(|cx| {
        let scale = cx.scale_factor();
        let size = |v: f32| (v * scale) as u32;
        cx.set_ime_cursor_area(Rect {
            x: size(40.0).cast_signed(),
            y: size(60.0).cast_signed(),
            width: size(2.0),
            height: size(20.0),
        });
        let (window, view) = window_and_view();
        let sel = sel!(c"firstRectForCharacterRange:actualRange:");
        let args = (range(0), ptr::null_mut::<NSRange>());
        // SAFETY: the method takes a range and an optional pointer, and returns a rectangle.
        let rect: NSRect = unsafe { send(view.id().as_ptr(), sel, args) };
        // The origin of windows is at the bottom.
        let expected = NSRect {
            origin: NSPoint {
                x: 40.0,
                y: f64::from(SIZE.1) - 60.0 - 20.0,
            },
            size: NSSize {
                width: 2.0,
                height: 20.0,
            },
        };
        assert_eq!(window.rect_from_screen(rect), expected);
    });
}

fn pointing() {
    let scale = Rc::new(Cell::new(0.0));
    let seen = Rc::clone(&scale);
    let events = play(move |cx| {
        seen.set(cx.scale_factor());
        let (window, view) = window_and_view();
        let mouse = |kind, x, y, flags| {
            let at = NSPoint {
                x,
                y: f64::from(SIZE.1) - y,
            };
            NSEvent::mouse(kind, at, flags, 0.0, window.number(), None, 0, 1, 1.0)
        };
        view.mouse_moved(&mouse(5, 10.0, 20.0, 0));
        view.mouse_down(&mouse(1, 10.0, 20.0, 0));
        view.mouse_dragged(&mouse(6, -5.0, 20.0, 0));
        view.mouse_up(&mouse(2, -5.0, 20.0, 0));
        // A release without a press.
        view.mouse_up(&mouse(2, 10.0, 20.0, 0));
        // Control and a click, with Control let go first.
        view.mouse_down(&mouse(1, 30.0, 40.0, CONTROL));
        view.mouse_up(&mouse(2, 30.0, 40.0, 0));
        for (units, dy, dx) in [(0, 96, -48), (1, -3, 0)] {
            // SAFETY: no source, then as many distances as wheels.
            let event = unsafe { CGEventCreateScrollWheelEvent(ptr::null_mut(), units, 2, dy, dx) };
            // SAFETY: the function returns an event for the caller.
            let event = unsafe { Id::owned(event) }.expect("a scroll event");
            let (class, sel) = (class::<NSEvent>(), sel!(c"eventWithCGEvent:"));
            // SAFETY: the method takes a live event of Core Graphics' and returns AppKit's.
            let event: NSEvent = unsafe { send(class, sel, (event.as_ptr(),)) };
            view.scroll_wheel(&event);
        }
    });
    let at = |v: f32| (v * scale.get()) as i32;
    let button = |button, pressed, x, y| Event::PointerButton {
        button,
        pressed,
        x: at(x),
        y: at(y),
    };
    let moved = |x, y| Event::PointerMoved { x: at(x), y: at(y) };
    let (left, right) = (PointerButton::Left, PointerButton::Right);
    assert_eq!(
        events[..7],
        [
            moved(10.0, 20.0),
            button(left, true, 10.0, 20.0),
            moved(-5.0, 20.0),
            button(left, false, -5.0, 20.0),
            Event::PointerLeft,
            button(right, true, 30.0, 40.0),
            button(right, false, 30.0, 40.0),
        ]
    );
    let wheel: Vec<(f32, f32)> = events[7..]
        .iter()
        .map(|event| match *event {
            Event::Wheel { dx, dy, .. } => (dx, dy),
            _ => panic!("{event:?}"),
        })
        .collect();
    assert_eq!(wheel.len(), 2, "{wheel:?}");
    assert_eq!(wheel[0], (1.0, 2.0));
    assert!(wheel[1].0 == 0.0 && wheel[1].1 < 0.0, "{wheel:?}");
}

fn color_scheme() {
    fn appearance(name: &str) -> Option<NSAppearance> {
        NSAppearance::named(&string(name))
    }
    let dark = appearance("NSAppearanceNameDarkAqua");
    let light = appearance("NSAppearanceNameAqua");
    assert!(dark.is_some() && light.is_some());
    // What the app's own appearance does, the system's does the same way.
    let set = |appearance: &Option<NSAppearance>| {
        NSApplication::shared().set_appearance(appearance.as_ref());
    };
    // Light first, whatever the machine's is: the two changes after it are known.
    let mut steps = vec![light.clone(), dark.clone(), light.clone()].into_iter();
    let events = drive(options(), move |cx, event| match event {
        Event::Resized { .. } | Event::Wake => {
            let Some(next) = steps.next() else {
                cx.exit();
                return;
            };
            set(&next);
            let title_bar_dark = next == dark;
            cx.set_dark_title_bar(title_bar_dark);
            let window = window_and_view().0.appearance().expect("an appearance");
            let expected = if title_bar_dark { &dark } else { &light };
            assert_eq!(Some(&window), expected.as_ref());
            assert!(cx.proxy().wake());
        }
        _ => {}
    });
    NSApplication::shared().set_appearance(None);
    let schemes: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::ColorSchemeChanged(scheme) => *scheme,
            _ => None,
        })
        .collect();
    assert!(
        schemes.ends_with(&[ColorScheme::Dark, ColorScheme::Light]),
        "{events:?}"
    );
}

fn closing() {
    let frames = Cell::new(0);
    let events = drive(options(), move |cx, event| match event {
        Event::Resized { .. } => cx.request_redraw(),
        Event::RedrawRequested { .. } => {
            frames.set(frames.get() + 1);
            if frames.get() == 1 {
                cx.set_visible(true);
                present(cx, 0, 0);
                cx.request_redraw();
            } else {
                window_and_view().0.perform_close(None);
            }
        }
        Event::CloseRequested => {
            assert!(window_and_view().0.is_visible());
            cx.exit();
        }
        _ => {}
    });
    assert_eq!(events.last(), Some(&Event::CloseRequested));
}

fn clipboard() {
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    play(|cx| {
        for text in ["Duydaş 通話 😀\nsecond line", ""] {
            cx.set_clipboard_text(text).expect("set");
            assert_eq!(cx.clipboard_text().as_deref(), Some(text));
        }
    });
}

/// What the icon in the Dock shows.
fn badge() -> Option<String> {
    // SAFETY: a class method without arguments that returns an object.
    let app: RawId = unsafe { ().send(class::<NSApplication>(), sel!(c"sharedApplication")) };
    // SAFETY: a getter that returns an object.
    let tile: RawId = unsafe { ().send(app, sel!(c"dockTile")) };
    // SAFETY: as above, or nil.
    let label: RawId = unsafe { ().send(tile, sel!(c"badgeLabel")) };
    // SAFETY: a string's bytes end with a zero and live as long as the pool. Nil answers with null.
    let text: *const c_char = unsafe { ().send(label, sel!(c"UTF8String")) };
    if text.is_null() {
        return None;
    }
    // SAFETY: as above.
    let text = unsafe { CStr::from_ptr(text) };
    Some(text.to_str().expect("UTF-8").to_owned())
}

fn notices() {
    play(|cx| {
        let notice = |count, is_quiet| Notice {
            title: "Ayşe".to_owned(),
            text: "selam".to_owned(),
            count,
            is_quiet,
            is_only_count: false,
        };
        assert_eq!(badge(), None);
        cx.notify(Some(&notice(1, false)));
        assert_eq!(badge().as_deref(), Some("1"));
        cx.notify(Some(&notice(12, true)));
        assert_eq!(badge().as_deref(), Some("12"));
        cx.notify(None);
        assert_eq!(badge(), None);
        // The window's end takes it back.
        cx.notify(Some(&notice(3, true)));
    });
    assert_eq!(badge(), None);
}

fn panicking() {
    let payload = panic::catch_unwind(|| {
        drive(options(), |_cx, _event| panic!("on purpose"));
    })
    .expect_err("the panic");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"on purpose"));
    startup();
}

fn threads() {
    let other = std::thread::spawn(|| {
        let driver = Driver {
            step: |_: &mut Context, _: &Event| {},
            events: Vec::new(),
        };
        window::run(options(), driver).err()
    });
    assert_eq!(other.join().expect("join"), Some(Error::NotMainThread));
    play(|_cx| {
        let driver = Driver {
            step: |_: &mut Context, _: &Event| {},
            events: Vec::new(),
        };
        let nested = window::run(options(), driver);
        assert_eq!(nested.err(), Some(Error::AlreadyRunning));
    });
}
