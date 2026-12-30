//! Backend tests. The event-loop tests create real (hidden) windows and drive them with the
//! same messages the OS sends.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::PathBuf;

use super::ffi::{self, Handle};
use super::{
    STATE, WM_APP_NOTICE, exposed_rect, files, ime, keys, notice, point_from_lparam, present,
};
use crate::window::{
    self, ColorScheme, Context, Error, Event, Frame, Handler, Key, Modifiers, Notice, Rect,
    TouchPhase, WindowOptions,
};

const SW_MINIMIZE: i32 = 6;

fn lparam_point(x: i16, y: i16) -> isize {
    ((usize::from(y as u16) << 16) | usize::from(x as u16)) as isize
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetQueueStatus(flags: u32) -> u32;
}

/// Whether a paint is waiting in this thread's queue.
fn paint_pending() -> bool {
    const QS_PAINT: u32 = 0x0020;
    // SAFETY: plain flags; the high word is what the queue holds now.
    unsafe { GetQueueStatus(QS_PAINT) >> 16 & QS_PAINT != 0 }
}

/// A client point as the screen coordinates a wheel message carries.
fn screen_lparam(hwnd: Handle, x: i32, y: i32) -> isize {
    let mut point = ffi::Point { x, y };
    // SAFETY: hwnd is a live window; point is a live, writable POINT.
    assert_ne!(unsafe { ffi::ClientToScreen(hwnd, &raw mut point) }, 0);
    lparam_point(
        i16::try_from(point.x).expect("on screen"),
        i16::try_from(point.y).expect("on screen"),
    )
}

#[test]
fn virtual_keys_map_to_keys() {
    assert_eq!(keys::key_from_vk(0x4B), Key::Character('k'));
    assert_eq!(keys::key_from_vk(0x37), Key::Character('7'));
    assert_eq!(keys::key_from_vk(ffi::VK_RETURN), Key::Enter);
    assert_eq!(keys::key_from_vk(ffi::VK_F1), Key::F(1));
    assert_eq!(keys::key_from_vk(ffi::VK_F24), Key::F(24));
    assert_eq!(keys::key_from_vk(ffi::VK_PROCESSKEY), Key::ImeProcess);
    assert_eq!(keys::key_from_vk(0xBA), Key::Other(0xBA));
}

#[test]
fn key_parameters_decode() {
    // Numpad Enter: scan code 0x1C with the extended bit, auto-repeat.
    let lparam = (0x1C << 16) | (1 << 24) | (1 << 30) | 1;
    let event = keys::key_event(
        usize::from(ffi::VK_RETURN),
        lparam,
        true,
        Modifiers::default(),
    );
    assert_eq!(event.key, Key::Enter);
    assert_eq!(event.scancode, 0xE01C);
    assert!(event.repeat);
    let released = keys::key_event(
        usize::from(ffi::VK_RETURN),
        lparam,
        false,
        Modifiers::default(),
    );
    assert!(!released.repeat);
}

#[test]
fn utf16_units_assemble_into_chars() {
    let high = Cell::new(None);
    assert_eq!(keys::utf16_char(&high, 0x011F), Some('ğ'));
    assert_eq!(keys::utf16_char(&high, 0xD83D), None);
    assert_eq!(keys::utf16_char(&high, 0xDE00), Some('😀'));
    // An unpaired low surrogate, and a high surrogate followed by a normal unit.
    assert_eq!(keys::utf16_char(&high, 0xDE00), None);
    assert_eq!(keys::utf16_char(&high, 0xD83D), None);
    assert_eq!(keys::utf16_char(&high, 0x0061), Some('a'));
    assert_eq!(keys::utf16_char(&high, 0xDE00), None);
}

#[test]
fn points_are_signed() {
    assert_eq!(point_from_lparam(lparam_point(-5, 7)), (-5, 7));
    assert_eq!(
        point_from_lparam(lparam_point(32767, -32768)),
        (32767, -32768)
    );
}

#[test]
fn paint_regions_become_exposed_rects() {
    let rect = |left, top, right, bottom| ffi::Rect {
        left,
        top,
        right,
        bottom,
    };
    assert_eq!(exposed_rect(rect(0, 0, 0, 0)), None);
    assert_eq!(exposed_rect(rect(5, 5, 5, 9)), None);
    assert_eq!(exposed_rect(rect(9, 9, 5, 5)), None);
    assert_eq!(
        exposed_rect(rect(-2, 3, 8, 7)),
        Some(Rect {
            x: -2,
            y: 3,
            width: 10,
            height: 4
        })
    );
    assert_eq!(exposed_rect(rect(i32::MIN, 0, i32::MAX, 1)), None);
}

#[test]
fn ime_cursor_offsets_convert_to_bytes() {
    let text = "日本😀a";
    assert_eq!(ime::byte_offset(text, 0), 0);
    assert_eq!(ime::byte_offset(text, 1), 3);
    assert_eq!(ime::byte_offset(text, 2), 6);
    assert_eq!(ime::byte_offset(text, 4), 10);
    assert_eq!(ime::byte_offset(text, 99), text.len());
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: Handle) -> Handle;
    fn CreateDIBSection(
        hdc: Handle,
        info: *const ffi::BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn SelectObject(hdc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn DeleteDC(hdc: Handle) -> i32;
}

/// Presents into an off-screen top-down bitmap and reads it back, so orientation and damage
/// clipping are checked without a visible window.
#[test]
fn present_copies_exactly_the_damage() {
    const W: u32 = 5;
    const H: u32 = 4;
    let source: Vec<u32> = (1..=W * H).collect();
    let frame = Frame::new(&source, W, H).expect("frame");

    // SAFETY: null creates a memory DC compatible with the screen.
    let dc = unsafe { CreateCompatibleDC(0) };
    assert_ne!(dc, 0);
    let info = ffi::BitmapInfo {
        header: ffi::BitmapInfoHeader {
            size: size_of::<ffi::BitmapInfoHeader>() as u32,
            width: W as i32,
            height: -(H as i32),
            planes: 1,
            bit_count: 32,
            compression: ffi::BI_RGB,
            ..Default::default()
        },
        colors: [0],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: info is initialized and bits is a live out-pointer.
    let bitmap = unsafe { CreateDIBSection(dc, &raw const info, 0, &raw mut bits, 0, 0) };
    assert!(bitmap != 0 && !bits.is_null());
    // SAFETY: dc and bitmap are the live objects created above.
    let previous = unsafe { SelectObject(dc, bitmap) };

    let damage = [
        Rect {
            x: 1,
            y: 0,
            width: 2,
            height: 1,
        },
        Rect {
            x: 4,
            y: 3,
            width: 9,
            height: 9,
        },
        Rect {
            x: -3,
            y: 2,
            width: 4,
            height: 1,
        },
        Rect {
            x: 50,
            y: 50,
            width: 1,
            height: 1,
        },
    ];
    present::blit(dc, frame, &damage).expect("blit");

    // SAFETY: the DIB section holds W * H zero-initialized 32-bit pixels at bits, alive until
    // DeleteObject below; GDI work is complete after the synchronous blit.
    let target = unsafe { std::slice::from_raw_parts(bits.cast::<u32>(), (W * H) as usize) };
    let mut expected = vec![0_u32; (W * H) as usize];
    for (x, y) in [(1, 0), (2, 0), (4, 3), (0, 2)] {
        let i = (y * W + x) as usize;
        expected[i] = source[i];
    }
    let actual: Vec<u32> = target.iter().map(|p| p & 0x00FF_FFFF).collect();
    assert_eq!(actual, expected);

    // SAFETY: restores and frees the objects created above, once each.
    unsafe { SelectObject(dc, previous) };
    // SAFETY: as above.
    unsafe { DeleteObject(bitmap) };
    // SAFETY: as above.
    unsafe { DeleteDC(dc) };
}

#[derive(Default)]
struct Recorder {
    events: Vec<Event>,
    started: bool,
}

impl Handler for Recorder {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !self.started && matches!(event, Event::Resized { .. }) {
            self.started = true;
            let imp = cx.imp();
            imp.send(ffi::WM_CHAR, 0x011F, 0);
            imp.send(ffi::WM_CHAR, 0xD83D, 0);
            imp.send(ffi::WM_CHAR, 0xDE00, 0);
            imp.send(ffi::WM_CHAR, 0x08, 0);
            // Repeat counts: Windows merges auto-repeats when the app falls behind.
            imp.send(ffi::WM_CHAR, 0x61, 3);
            imp.send(
                ffi::WM_KEYDOWN,
                usize::from(ffi::VK_RETURN),
                (0x1C << 16) | 2,
            );
            imp.send(ffi::WM_KEYDOWN, usize::from(ffi::VK_PROCESSKEY), 1);
            imp.send(ffi::WM_MOUSEMOVE, 0, lparam_point(-5, 7));
            imp.send(
                ffi::WM_MOUSEWHEEL,
                usize::from((-240_i16) as u16) << 16,
                screen_lparam(imp.hwnd(), -3, 4),
            );
            // Re-enters the window procedure with WM_SIZE while this handler runs.
            imp.resize_outer(640, 480);
            imp.send(ffi::WM_CLOSE, 0, 0);
        }
        if event == Event::CloseRequested {
            cx.exit();
        }
        // Whether there is one depends on the machine.
        if !matches!(event, Event::ColorSchemeChanged(_)) {
            self.events.push(event);
        }
    }
}

#[test]
fn messages_become_events_in_order_without_reentrancy() {
    let recorder = window::run(WindowOptions::default(), Recorder::default()).expect("run");
    let events = recorder.events;
    assert!(
        matches!(events[0], Event::ScaleFactorChanged { .. }),
        "{events:?}"
    );
    assert!(matches!(events[1], Event::Resized { .. }), "{events:?}");
    let rest: Vec<_> = events[2..]
        .iter()
        .map(|e| match e {
            Event::Key(k) => format!(
                "key {:?} {:#x} {} {}",
                k.key, k.scancode, k.pressed, k.repeat
            ),
            Event::Resized { .. } => "resized".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        rest,
        [
            "Char('ğ')",
            "Char('😀')",
            "Char('a')",
            "Char('a')",
            "Char('a')",
            "key Enter 0x1c true false",
            "key Enter 0x1c true true",
            "key ImeProcess 0x0 true false",
            "PointerMoved { x: -5, y: 7 }",
            "Wheel { dx: 0.0, dy: -2.0, x: -3, y: 4 }",
            "resized",
            "CloseRequested",
        ]
    );
}

#[derive(Default)]
struct Schemes {
    seen: Vec<Option<ColorScheme>>,
}

impl Handler for Schemes {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } => {
                cx.set_dark_title_bar(true);
                cx.set_dark_title_bar(false);
                cx.proxy().wake();
            }
            Event::ColorSchemeChanged(scheme) => self.seen.push(scheme),
            Event::Wake => {
                let changed = |told| {
                    super::STATE.with(|s| s.color_scheme.set(told));
                    cx.imp().send(ffi::WM_SETTINGCHANGE, 0, 0);
                };
                // As if the window had been told otherwise, then as it was.
                changed(match super::color_scheme() {
                    Some(ColorScheme::Dark) => Some(ColorScheme::Light),
                    _ => Some(ColorScheme::Dark),
                });
                changed(super::color_scheme());
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => cx.exit(),
            _ => {}
        }
    }
}

#[test]
fn the_color_scheme_is_told_at_the_start_and_when_it_changes() {
    let schemes = window::run(WindowOptions::default(), Schemes::default()).expect("run");
    let now = super::color_scheme();
    let first = now.is_some().then_some(now);
    let expected: Vec<_> = first.into_iter().chain([now]).collect();
    assert_eq!(schemes.seen, expected);
}

struct Waker {
    wakes: u32,
    proxy: Option<window::Proxy>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handler for Waker {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.proxy.is_none() => {
                let proxy = cx.proxy();
                self.proxy = Some(proxy.clone());
                self.thread = Some(std::thread::spawn(move || {
                    for _ in 0..3 {
                        // Later wakes may race with the window closing; only the first must land.
                        proxy.wake();
                    }
                }));
            }
            Event::Wake => {
                self.wakes += 1;
                cx.exit();
            }
            _ => {}
        }
    }
}

#[test]
fn proxies_wake_the_loop_from_other_threads() {
    let waker = Waker {
        wakes: 0,
        proxy: None,
        thread: None,
    };
    let mut waker = window::run(WindowOptions::default(), waker).expect("run");
    assert_eq!(waker.wakes, 1, "the handler exits on the first wake");
    waker
        .thread
        .take()
        .expect("thread")
        .join()
        .expect("waking thread");
    let proxy = waker.proxy.expect("proxy");
    assert!(!proxy.wake(), "a destroyed window must not accept wakes");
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
fn handler_panics_reach_the_caller_and_the_thread_recovers() {
    let result = std::panic::catch_unwind(|| window::run(WindowOptions::default(), Panicker));
    let payload = result.expect_err("panic propagates");
    assert_eq!(
        payload.downcast_ref::<&str>(),
        Some(&"handler failed on purpose")
    );
    assert!(window::run(WindowOptions::default(), ExitAtOnce).is_ok());
}

#[derive(Default)]
struct Nested {
    inner: Option<Result<(), Error>>,
}

impl Handler for Nested {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        if self.inner.is_none() {
            self.inner = Some(window::run(WindowOptions::default(), ExitAtOnce).map(|_| ()));
        }
        cx.exit();
    }
}

#[test]
fn one_window_per_thread() {
    let nested = window::run(WindowOptions::default(), Nested::default()).expect("run");
    assert_eq!(nested.inner, Some(Err(Error::AlreadyRunning)));
}

struct ClipboardRoundTrip {
    read: Option<String>,
}

impl Handler for ClipboardRoundTrip {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        if self.read.is_none() {
            cx.set_clipboard_text("Duydaş ğİ 日本 😀")
                .expect("set clipboard");
            self.read = cx.clipboard_text();
        }
        cx.exit();
    }
}

/// Replaces the user's clipboard, so it only runs when DUYDAS_TEST_CLIPBOARD is set (CI sets it).
#[test]
fn clipboard_round_trips_unicode() {
    if std::env::var_os("DUYDAS_TEST_CLIPBOARD").is_none() {
        return;
    }
    let result =
        window::run(WindowOptions::default(), ClipboardRoundTrip { read: None }).expect("run");
    assert_eq!(result.read.as_deref(), Some("Duydaş ğİ 日本 😀"));
}

/// Drops files as the system tells of them: `DROPFILES` and then the paths, each with its end.
fn drop_files(hwnd: Handle, paths: &[&str]) {
    let mut memory: Vec<u16> = vec![0; 10];
    memory[0] = 20;
    memory[8] = 1;
    for path in paths {
        memory.extend(path.encode_utf16().chain([0]));
    }
    memory.push(0);
    let bytes = memory.len() * 2;
    // SAFETY: plain values.
    let handle = unsafe { ffi::GlobalAlloc(ffi::GMEM_MOVEABLE, bytes) };
    // SAFETY: the memory was just made.
    let start = unsafe { ffi::GlobalLock(handle) };
    assert!(!start.is_null());
    // SAFETY: it has room for as many bytes, and nothing else uses it.
    unsafe { std::ptr::copy_nonoverlapping(memory.as_ptr().cast::<u8>(), start.cast(), bytes) };
    // SAFETY: it is locked, once.
    unsafe { ffi::GlobalUnlock(handle) };
    // SAFETY: the window frees the memory, as the message says.
    let sent = unsafe { ffi::PostMessageW(hwnd, ffi::WM_DROPFILES, handle as usize, 0) };
    assert_ne!(sent, 0);
}

#[derive(Default)]
struct Dropping {
    dropped: Vec<Vec<PathBuf>>,
}

impl Handler for Dropping {
    fn event(&mut self, cx: &mut Context, event: Event) {
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_ACCEPTFILES: isize = 0x10;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetWindowLongPtrW(hwnd: Handle, index: i32) -> isize;
        }
        let hwnd = cx.imp.hwnd();
        // SAFETY: plain values.
        let accepts = || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_ACCEPTFILES != 0;
        match event {
            Event::Resized { .. } => {
                assert!(!accepts());
                cx.take_files(true);
                assert!(accepts());
                // None at all is no event.
                drop_files(hwnd, &[]);
                let long = format!("C:\\{}", "ğ".repeat(400));
                drop_files(hwnd, &["C:\\a b.txt", &long]);
            }
            Event::FilesDropped(files) => {
                self.dropped.push(files);
                cx.take_files(false);
                assert!(!accepts());
                // As one that was on its way.
                drop_files(hwnd, &["C:\\a"]);
                cx.proxy().wake();
            }
            Event::Wake => cx.exit(),
            _ => {}
        }
    }
}

#[test]
fn files_are_dropped_on_the_window() {
    let result = window::run(WindowOptions::default(), Dropping::default()).expect("run");
    let long = format!("C:\\{}", "ğ".repeat(400));
    let expected = vec![PathBuf::from("C:\\a b.txt"), PathBuf::from(long)];
    assert_eq!(result.dropped, [expected]);
}

/// Plays the user in the dialog for choosing files: presses one of its buttons once it is there.
struct Choosing {
    button: usize,
    /// Closes the window instead, with the dialog still open.
    closes: bool,
    chosen: Vec<Option<Vec<PathBuf>>>,
}

impl Handler for Choosing {
    fn event(&mut self, cx: &mut Context, event: Event) {
        const WM_COMMAND: u32 = 0x0111;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetLastActivePopup(hwnd: Handle) -> Handle;
            fn GetWindowTextW(hwnd: Handle, text: *mut u16, length: i32) -> i32;
        }
        match event {
            Event::Resized { .. } => {
                cx.choose_files("Dosya ekle");
                // One is enough.
                cx.choose_files("x");
                assert!(cx.proxy().wake());
            }
            Event::Wake if self.chosen.is_empty() => {
                // SAFETY: plain values.
                let dialog = unsafe { GetLastActivePopup(cx.imp.hwnd()) };
                // SAFETY: as above.
                if dialog == cx.imp.hwnd() || unsafe { ffi::IsWindowVisible(dialog) } == 0 {
                    let proxy = cx.proxy();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        proxy.wake();
                    });
                    return;
                }
                let mut title = [0; 64];
                // SAFETY: the buffer has room for so much, and the zero after it.
                let length = unsafe { GetWindowTextW(dialog, title.as_mut_ptr(), 64) };
                let title = String::from_utf16_lossy(&title[..length as usize]);
                assert_eq!(title, "Dosya ekle");
                if self.closes {
                    cx.exit();
                } else {
                    // SAFETY: as above.
                    unsafe { ffi::PostMessageW(dialog, WM_COMMAND, self.button, 0) };
                }
            }
            Event::FilesChosen(chosen) => {
                self.chosen.push(chosen);
                cx.exit();
            }
            _ => {}
        }
    }
}

/// Opens the system's dialog, which takes the focus from whoever works at the computer, so it only
/// runs when DUYDAS_TEST_DIALOG is set (CI sets it).
#[test]
fn the_user_chooses_files() {
    const OK: usize = 1;
    const CANCEL: usize = 2;
    if std::env::var_os("DUYDAS_TEST_DIALOG").is_none() {
        return;
    }
    let folder = std::env::temp_dir().join(format!("duydas-choose-{}", std::process::id()));
    std::fs::create_dir(&folder).expect("made");
    let paths = ["a ğ.txt", "b.txt"].map(|name| folder.join(name));
    for path in &paths {
        std::fs::write(path, "x").expect("written");
    }
    // The dialog can give a folder's long name where the short one was typed.
    let same = |path: &PathBuf| std::fs::canonicalize(path).expect("it is there");
    let run = |typed: String, button: usize, closes: bool| {
        files::TYPED.set(Some(typed));
        let handler = Choosing {
            button,
            closes,
            chosen: Vec::new(),
        };
        let handler = window::run(WindowOptions::default(), handler).expect("run");
        let chosen = handler.chosen.into_iter();
        let chosen = chosen.map(|all| all.map(|all| all.iter().map(same).collect::<Vec<_>>()));
        chosen.collect::<Vec<_>>()
    };
    let one = run(paths[1].display().to_string(), OK, false);
    let both = format!("\"{}\" \"{}\"", paths[0].display(), paths[1].display());
    let both = run(both, OK, false);
    let none = run(String::new(), CANCEL, false);
    let closed = run(String::new(), CANCEL, true);
    let paths = paths.each_ref().map(same);
    std::fs::remove_dir_all(&folder).expect("gone");
    assert_eq!(one, [Some(vec![paths[1].clone()])]);
    assert_eq!(both, [Some(paths.to_vec())]);
    assert_eq!(none, [Some(Vec::new())]);
    assert!(closed.is_empty(), "{closed:?}");
}

struct HiddenAnimation {
    redraws: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handler for HiddenAnimation {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.thread.is_none() => {
                let proxy = cx.proxy();
                self.thread = Some(std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(30));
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

/// A handler that requests its next frame from every redraw (an animation) must not starve
/// wakes and other messages while the window is hidden.
#[test]
fn hidden_animations_let_other_messages_through() {
    let animation = HiddenAnimation {
        redraws: 0,
        thread: None,
    };
    let mut animation = window::run(WindowOptions::default(), animation).expect("run");
    animation
        .thread
        .take()
        .expect("thread")
        .join()
        .expect("waking thread");
    assert!(animation.redraws > 1, "redraws: {}", animation.redraws);
}

/// Wakes itself over and over, and wants frames.
#[derive(Debug, Default)]
struct SelfWaking {
    show: bool,
    wakes: u32,
    frames: u32,
}

impl Handler for SelfWaking {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.wakes == 0 => {
                if self.show {
                    cx.set_visible(true);
                }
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

/// A stream of wakes does not hold frames back, in a hidden or a visible window.
#[test]
fn wakes_do_not_hold_frames_back() {
    for show in [false, true] {
        let waking = SelfWaking {
            show,
            ..SelfWaking::default()
        };
        let waking = window::run(WindowOptions::default(), waking).expect("run");
        assert_eq!(waking.frames, 5);
        assert!(waking.wakes <= 20, "{} wakes for 5 frames", waking.wakes);
    }
}

/// Minimizes itself, then wants frames.
#[derive(Debug, Default)]
struct Minimized {
    frames: u32,
}

impl Handler for Minimized {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.frames == 0 => {
                cx.set_visible(true);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => {
                self.frames += 1;
                match self.frames {
                    1 => {
                        // SAFETY: the window is live.
                        unsafe { ffi::ShowWindow(cx.imp.hwnd(), SW_MINIMIZE) };
                        wake_after(cx, 2000);
                    }
                    5 => return cx.exit(),
                    _ => {}
                }
                cx.request_redraw();
            }
            Event::Wake => cx.exit(),
            _ => {}
        }
    }
}

/// An app that paces its work by its frames goes on while minimized.
#[test]
fn minimized_windows_get_frames() {
    let minimized = window::run(WindowOptions::default(), Minimized::default()).expect("run");
    assert_eq!(minimized.frames, 5);
}

#[derive(Debug, Default)]
struct ForeignQuit {
    quit_sent: bool,
}

impl Handler for ForeignQuit {
    fn event(&mut self, _cx: &mut Context, _event: Event) {
        if !self.quit_sent {
            self.quit_sent = true;
            ffi::PostQuitMessage(0);
        }
    }
}

/// A WM_QUIT the window did not ask for still destroys the window, and leaves no quit message
/// behind that would end the thread's next loop at once.
#[test]
fn a_foreign_quit_tears_down_and_the_thread_runs_again() {
    let quit = window::run(WindowOptions::default(), ForeignQuit::default()).expect("run");
    assert!(quit.quit_sent);
    let recorder =
        window::run(WindowOptions::default(), CloseOnSecondEvent::default()).expect("run");
    assert!(
        recorder.events >= 2,
        "the second loop ran: {}",
        recorder.events
    );
}

#[derive(Debug, Default)]
struct CloseOnSecondEvent {
    events: u32,
}

impl Handler for CloseOnSecondEvent {
    fn event(&mut self, cx: &mut Context, _event: Event) {
        self.events += 1;
        if self.events == 1 {
            // A wake keeps the loop busy for one more round trip through GetMessageW.
            assert!(cx.proxy().wake());
        } else {
            cx.exit();
        }
    }
}

#[derive(Default)]
struct DpiChange {
    sent: bool,
    seen: Vec<(Event, (u32, u32))>,
}

impl Handler for DpiChange {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !self.sent && matches!(event, Event::Resized { .. }) {
            self.sent = true;
            let suggested = ffi::Rect {
                left: 100,
                top: 100,
                right: 1000,
                bottom: 800,
            };
            let dpi = 144_usize;
            cx.imp().send(
                ffi::WM_DPICHANGED,
                (dpi << 16) | dpi,
                (&raw const suggested) as isize,
            );
            // Exit on a wake, which arrives after everything the change queued.
            assert!(cx.proxy().wake());
            return;
        }
        if event == Event::Wake {
            cx.exit();
        } else if self.sent && !matches!(event, Event::ColorSchemeChanged(_)) {
            self.seen.push((event, cx.size()));
        }
    }
}

/// The new scale arrives before the new size, and by then the window already has its new
/// size: no handler sees the new scale with stale geometry.
#[test]
fn dpi_changes_report_the_scale_with_the_new_size() {
    let change = window::run(WindowOptions::default(), DpiChange::default()).expect("run");
    let seen = change.seen;
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].0, Event::ScaleFactorChanged { scale: 1.5 });
    let Event::Resized { width, height } = seen[1].0 else {
        panic!("expected a resize: {seen:?}");
    };
    assert_eq!(seen[0].1, (width, height), "size seen with the new scale");
    assert_eq!(seen[1].1, (width, height));
}

#[derive(Default)]
struct CaptureLoss {
    started: bool,
    events: Vec<Event>,
}

impl Handler for CaptureLoss {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !self.started && matches!(event, Event::Resized { .. }) {
            self.started = true;
            let imp = cx.imp();
            imp.send(ffi::WM_LBUTTONDOWN, 0, lparam_point(10, 10));
            // Another window took the mouse mid-drag.
            imp.send(ffi::WM_CAPTURECHANGED, 0, 0);
            imp.send(ffi::WM_LBUTTONUP, 0, lparam_point(10, 10));
            assert!(cx.proxy().wake());
            return;
        }
        if event == Event::Wake {
            cx.exit();
        } else if self.started && !matches!(event, Event::ColorSchemeChanged(_)) {
            self.events.push(event);
        }
    }
}

#[test]
fn losing_capture_mid_drag_is_reported() {
    let loss = window::run(WindowOptions::default(), CaptureLoss::default()).expect("run");
    let names: Vec<String> = loss
        .events
        .iter()
        .map(|e| match e {
            Event::PointerButton { pressed, .. } => format!("button pressed={pressed}"),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        [
            "button pressed=true",
            "PointerCaptureLost",
            "button pressed=false"
        ]
    );
}

#[derive(Debug, Default)]
struct QuitDuringAnimation {
    redraws: u32,
}

impl Handler for QuitDuringAnimation {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.redraws == 0 => cx.request_redraw(),
            Event::RedrawRequested { .. } => {
                self.redraws += 1;
                if self.redraws == 3 {
                    ffi::PostQuitMessage(0);
                }
                cx.request_redraw();
            }
            _ => {}
        }
    }
}

/// A quit message must end the loop even while a hidden window keeps requesting frames.
#[test]
fn hidden_animations_do_not_block_quit() {
    let animation =
        window::run(WindowOptions::default(), QuitDuringAnimation::default()).expect("run");
    assert!(animation.redraws >= 3, "redraws: {}", animation.redraws);
}

/// Drives a shown window through a script of redraws: each redraw's exposed area is recorded and
/// the script says what to do next. A watchdog ends a run whose expected paint never comes.
struct Exposes {
    /// Whether the first size event also shows the window, after deferring a hidden request.
    show_at_start: bool,
    size: (u32, u32),
    redraws: Vec<Option<Rect>>,
    /// How many redraws the script expects; after the last, it waits for stray paints.
    expected: usize,
    /// Whether a paint was still waiting when the run ended.
    paint_pending_at_exit: bool,
}

const KNOWN: Rect = Rect {
    x: 10,
    y: 20,
    width: 30,
    height: 40,
};

fn wake_after(cx: &Context, ms: u64) {
    let proxy = cx.proxy();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        proxy.wake();
    });
}

impl Handler for Exposes {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { width, height } => {
                let first = self.size == (0, 0);
                self.size = (width, height);
                if first {
                    wake_after(cx, 5_000);
                    cx.request_redraw();
                    if self.show_at_start {
                        cx.set_visible(true);
                    }
                }
            }
            Event::RedrawRequested { exposed } => {
                self.redraws.push(exposed);
                let step = self.redraws.len();
                if step == self.expected {
                    // Long enough for a repeated paint to arrive before the wake.
                    wake_after(cx, 300);
                } else if self.show_at_start {
                    cx.request_redraw();
                } else {
                    match step {
                        1 => cx.set_visible(true),
                        2 => cx.request_redraw(),
                        // A system invalidation and a request in one paint.
                        3 => {
                            cx.imp().invalidate(KNOWN);
                            cx.request_redraw();
                        }
                        _ => {}
                    }
                }
            }
            Event::Wake => {
                // Posted messages overtake paints: one still queued would otherwise go unseen.
                self.paint_pending_at_exit = paint_pending();
                cx.exit();
            }
            _ => {}
        }
    }
}

fn run_exposes(show_at_start: bool, expected: usize) -> Exposes {
    // Small enough to fit any screen: the system exposes only the part that is on it.
    let options = WindowOptions {
        size: (320, 240),
        ..WindowOptions::default()
    };
    let exposes = Exposes {
        show_at_start,
        size: (0, 0),
        redraws: Vec::new(),
        expected,
        paint_pending_at_exit: false,
    };
    let exposes = window::run(options, exposes).expect("run");
    assert!(!exposes.paint_pending_at_exit, "{:?}", exposes.redraws);
    exposes
}

fn full(exposes: &Exposes) -> Option<Rect> {
    Some(Rect {
        x: 0,
        y: 0,
        width: exposes.size.0,
        height: exposes.size.1,
    })
}

/// A hidden window's frames and the frame after showing expose everything; requested frames
/// expose nothing; a system invalidation exposes its area; each paints once.
#[test]
fn redraws_report_what_the_system_exposed() {
    let exposes = run_exposes(false, 4);
    let full = full(&exposes);
    assert_eq!(exposes.redraws, [full, full, None, Some(KNOWN)]);
}

/// A request deferred while hidden must survive showing the window, and must not swallow the
/// requests that follow (retrieving an internal paint consumes it, even when only peeking).
#[test]
fn a_request_deferred_while_hidden_survives_showing() {
    let exposes = run_exposes(true, 3);
    let full = full(&exposes);
    assert_eq!(exposes.redraws, [full, None, None]);
}

/// Is told things, and plays the user who chooses the notice, in the order of `step`.
#[derive(Default)]
struct Told {
    step: u32,
    chosen: u32,
    told: Vec<Vec<String>>,
}

impl Handler for Told {
    fn event(&mut self, cx: &mut Context, event: Event) {
        // From shellapi.h: the user pointed at the icon, or chose it or its notification.
        const POPUP_OPEN: isize = 0x0406;
        const CHOSEN: [isize; 3] = [0x0400, 0x0401, 0x0405];
        let hwnd = cx.imp.hwnd();
        let choose = |event: isize| {
            // The upper half is the icon's number.
            // SAFETY: plain values.
            let sent = unsafe { ffi::PostMessageW(hwnd, WM_APP_NOTICE, 0, 1 << 16 | event) };
            assert_ne!(sent, 0);
        };
        let notice = |title: &str, is_quiet| Notice {
            title: title.to_owned(),
            text: "selam".to_owned(),
            count: 1,
            is_quiet,
            is_only_count: false,
        };
        // A new taskbar has no icon.
        let renew_taskbar = || {
            notice::tests::HAS_ICON.set(false);
            let message = STATE.with(|state| state.new_taskbar.get());
            assert!(message >= 0xC000);
            // SAFETY: plain values.
            unsafe { ffi::PostMessageW(hwnd, message, 0, 0) };
        };
        match event {
            Event::Resized { .. } if self.step == 0 => assert!(cx.proxy().wake()),
            Event::NoticeChosen => self.chosen += 1,
            Event::Wake => {
                match self.step {
                    0 => {
                        cx.notify(None);
                        cx.notify(Some(&notice("Ayşe", false)));
                        cx.notify(Some(&notice("Can", true)));
                        // It would come up once more.
                        cx.notify(Some(&Notice {
                            is_only_count: true,
                            ..notice("Can", true)
                        }));
                    }
                    1 => {
                        choose(POPUP_OPEN);
                        CHOSEN.into_iter().for_each(choose);
                    }
                    2 => renew_taskbar(),
                    3 => {
                        cx.notify(None);
                        cx.notify(None);
                        choose(CHOSEN[0]);
                    }
                    4 => {
                        // While there is no taskbar.
                        notice::tests::TOLD.set(None);
                        cx.notify(Some(&notice("Deniz", false)));
                        assert!(!STATE.with(|state| state.has_icon.get()));
                        notice::tests::TOLD.set(Some(Vec::new()));
                        cx.notify(Some(&notice("Ece", false)));
                    }
                    5 => {
                        cx.notify(None);
                        notice::tests::TOLD.set(None);
                        cx.notify(Some(&notice("Deniz", false)));
                        notice::tests::TOLD.set(Some(Vec::new()));
                        renew_taskbar();
                    }
                    6 => {
                        cx.notify(None);
                        cx.notify(Some(&notice("Can", false)));
                    }
                    _ => return cx.exit(),
                }
                self.told.push(notice::tests::told());
                self.step += 1;
                // Behind what was posted here.
                cx.proxy().wake();
            }
            _ => {}
        }
    }
}

#[test]
fn notices_are_shown_and_chosen() {
    let told = window::run(WindowOptions::default(), Told::default()).expect("run");
    assert_eq!(told.chosen, 3);
    let (add, version) = (
        |name: &str| format!("add {name}"),
        || "version 4".to_owned(),
    );
    assert_eq!(
        told.told,
        [
            vec![
                add("Ayşe"),
                version(),
                "show Ayşe: selam".to_owned(),
                "hide".to_owned(),
                "show Can: selam (quiet)".to_owned()
            ],
            vec![],
            vec![],
            // The icon that the new taskbar got.
            vec![add("Can"), version(), "remove".to_owned()],
            vec![add("Ece"), version(), "show Ece: selam".to_owned()],
            vec![],
            // The one that came while there was none.
            vec![
                add("Deniz"),
                version(),
                "remove".to_owned(),
                add("Can"),
                version(),
                "show Can: selam".to_owned()
            ],
        ]
    );
    // The window takes it along.
    assert_eq!(notice::tests::told(), ["remove"]);
}

/// The taskbar does not answer once while there is a notice.
#[derive(Default)]
struct Hung {
    told: Vec<Vec<String>>,
}

impl Handler for Hung {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !matches!(event, Event::Resized { .. }) {
            return;
        }
        let notice = |title: &str| Notice {
            title: title.to_owned(),
            text: "selam".to_owned(),
            count: 1,
            is_quiet: false,
            is_only_count: false,
        };
        let hung = |cx: &mut Context, next: Option<&Notice>| {
            cx.notify(Some(&notice("Ayşe")));
            notice::tests::told();
            notice::tests::TOLD.set(None);
            cx.notify(next);
            notice::tests::TOLD.set(Some(Vec::new()));
        };
        hung(cx, Some(&notice("Can")));
        // Windows says that the taskbar is new after other changes too, with the icon still there.
        assert!(notice::add(cx.imp.hwnd(), "Can", 0));
        let change = ["change Can", "version 4"].map(str::to_owned);
        assert_eq!(notice::tests::told(), change);
        cx.notify(None);
        self.told.push(notice::tests::told());
        hung(cx, None);
        cx.notify(None);
        self.told.push(notice::tests::told());
        cx.notify(None);
        self.told.push(notice::tests::told());
        hung(cx, None);
        cx.exit();
    }
}

/// The taskbar does not answer when the notice goes, and says that it is new right after that.
#[derive(Default)]
struct Renewed {
    is_told: bool,
}

impl Handler for Renewed {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if !std::mem::replace(&mut self.is_told, true) => {
                cx.notify(Some(&Notice {
                    title: "Ayşe".to_owned(),
                    text: "selam".to_owned(),
                    count: 1,
                    is_quiet: false,
                    is_only_count: false,
                }));
                notice::tests::TOLD.set(None);
                cx.notify(None);
                notice::tests::TOLD.set(Some(Vec::new()));
                let message = STATE.with(|state| state.new_taskbar.get());
                // SAFETY: plain values.
                unsafe { ffi::PostMessageW(cx.imp.hwnd(), message, 0, 0) };
                cx.proxy().wake();
            }
            Event::Wake => {
                assert_eq!(notice::tests::told(), ["remove"]);
                cx.exit();
            }
            _ => {}
        }
    }
}

#[test]
fn an_icon_is_not_forgotten_with_a_new_taskbar() {
    window::run(WindowOptions::default(), Renewed::default()).expect("run");
    assert_eq!(notice::tests::told(), Vec::<String>::new());
}

#[test]
fn no_icon_stays_after_the_taskbar_hung() {
    let hung = window::run(WindowOptions::default(), Hung::default()).expect("run");
    let remove = || vec!["remove".to_owned()];
    assert_eq!(hung.told, [remove(), remove(), vec![]]);
    // At the window's end.
    assert_eq!(notice::tests::told(), remove());
}

struct Shown;

impl Handler for Shown {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if !matches!(event, Event::Resized { .. }) {
            return;
        }
        let notice = Notice {
            title: "Duydaş".to_owned(),
            text: "Bu bir deneme.".to_owned(),
            count: 1,
            is_quiet: true,
            is_only_count: false,
        };
        cx.notify(Some(&notice));
        let has_icon = || STATE.with(|state| state.has_icon.get());
        assert!(has_icon());
        assert!(notice::show(cx.imp.hwnd(), &notice, 0));
        cx.notify(None);
        assert!(!has_icon() && !notice::show(cx.imp.hwnd(), &notice, 0));
        cx.exit();
    }
}

/// Shows a notification on the desktop for a moment, so it only runs when DUYDAS_TEST_NOTICE is set.
#[test]
fn the_real_taskbar_takes_notices() {
    if std::env::var_os("DUYDAS_TEST_NOTICE").is_some() {
        notice::tests::IS_REAL.set(true);
        window::run(WindowOptions::default(), Shown).expect("run");
    }
}

#[derive(Default)]
struct Fingers {
    phases: Vec<Option<TouchPhase>>,
    events: Vec<Event>,
}

impl Handler for Fingers {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if self.phases.is_empty() && matches!(event, Event::Resized { .. }) {
            let imp = cx.imp();
            // Bits 0 to 15 are the finger's id, and the flags are above them.
            let messages = [
                (ffi::WM_POINTERUPDATE, 7),
                (ffi::WM_POINTERDOWN, 7),
                (ffi::WM_POINTERDOWN, 8),
                (ffi::WM_POINTERUPDATE, 8),
                (ffi::WM_POINTERUPDATE, 7),
                (ffi::WM_POINTERUP, 8),
                (ffi::WM_POINTERUP, 7),
                (ffi::WM_POINTERDOWN, 9),
                (ffi::WM_POINTERUP, 0x8000_0009),
                (ffi::WM_POINTERDOWN, 9),
                (ffi::WM_POINTERUPDATE, 0x8000_0009),
                (ffi::WM_POINTERUPDATE, 9),
                (ffi::WM_POINTERDOWN, 12),
                (ffi::WM_POINTERDOWN, 0x2000_000A),
                (ffi::WM_POINTERUP, 12),
            ];
            self.phases = messages
                .map(|(msg, wparam)| imp.with_state(|state| state.finger_phase(msg, wparam)))
                .to_vec();
            imp.send(ffi::WM_POINTERCAPTURECHANGED, 9, 0);
            imp.send(ffi::WM_POINTERCAPTURECHANGED, 10, 0);
            imp.send(ffi::WM_POINTERCAPTURECHANGED, 10, 0);
            // No such pointer is there, so it is no finger.
            imp.send(ffi::WM_POINTERDOWN, 11, 0);
            assert!(cx.proxy().wake());
        } else if event == Event::Wake {
            cx.exit();
        } else if matches!(event, Event::Touch { .. }) {
            self.events.push(event);
        }
    }
}

#[test]
fn only_the_first_finger_is_told_of() {
    use TouchPhase::{Cancelled, Down, Moved, Up};

    let fingers = window::run(WindowOptions::default(), Fingers::default()).expect("run");
    let (down, moved) = (Some(Down), Some(Moved));
    assert_eq!(
        fingers.phases,
        [
            None,
            down,
            None,
            None,
            moved,
            None,
            Some(Up),
            down,
            Some(Cancelled),
            down,
            Some(Cancelled),
            None,
            down,
            down,
            None
        ]
    );
    let [Event::Touch { phase, .. }] = fingers.events[..] else {
        panic!("{:?}", fingers.events);
    };
    assert_eq!(phase, Cancelled);
}
