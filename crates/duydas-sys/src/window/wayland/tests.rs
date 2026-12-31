//! Wayland backend tests: the wire format against a socket pair.

use std::cell::Cell;
use std::io::{Read as _, Seek as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use super::protocol::*;
use super::wire::{Arg, Connection, DISPLAY, Failure};
use super::{physical, truncate};

/// A client connection and the raw end a test plays the compositor on.
fn pair() -> (Connection, Connection) {
    let (a, b) = UnixStream::pair().expect("socketpair");
    a.set_nonblocking(true).expect("non-blocking");
    b.set_nonblocking(true).expect("non-blocking");
    (Connection::new(a.into()), Connection::new(b.into()))
}

/// One message as the wire carries it.
fn message(object: u32, opcode: u16, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&object.to_ne_bytes());
    let size = u32::try_from(8 + body.len()).expect("fits");
    bytes.extend_from_slice(&((size << 16) | u32::from(opcode)).to_ne_bytes());
    bytes.extend_from_slice(body);
    bytes
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn string(text: &str) -> Vec<u8> {
    let mut bytes = words(&[u32::try_from(text.len() + 1).expect("fits")]);
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes
}

/// Moves what one side sent to the other.
fn transfer(from: &mut Connection, to: &mut Connection) {
    assert!(from.flush(), "everything sent");
    while to.read() {}
}

/// A connection with a registry (2), a seat (3) and its keyboard (4).
fn with_keyboard() -> (Connection, Connection) {
    let (mut client, server) = pair();
    assert_eq!(
        client.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]),
        2
    );
    assert_eq!(client.bind(2, 7, &WL_SEAT, 7), 3);
    assert_eq!(client.request(3, wl_seat::GET_KEYBOARD, [Arg::New]), 4);
    (client, server)
}

#[test]
fn requests_are_encoded_as_the_protocol_says() {
    let (mut client, mut server) = with_keyboard();
    let surface = client.bind(2, 9, &WL_COMPOSITOR, 6);
    assert_eq!(surface, 5);
    let created = client.request(surface, wl_compositor::CREATE_SURFACE, [Arg::New]);
    client.request(
        created,
        wl_surface::DAMAGE_BUFFER,
        [Arg::Int(-1), Arg::Int(2), Arg::Int(3), Arg::Int(4)],
    );
    client.request(
        created,
        wl_surface::ATTACH,
        [Arg::Object(0), Arg::Int(0), Arg::Int(0)],
    );
    transfer(&mut client, &mut server);
    let (bytes, fds) = server.take_raw();
    assert!(fds.is_empty());
    let mut expected = message(DISPLAY, wl_display::GET_REGISTRY, &words(&[2]));
    let mut bind = words(&[7]);
    bind.extend(string("wl_seat"));
    bind.extend(words(&[7, 3]));
    expected.extend(message(2, wl_registry::BIND, &bind));
    expected.extend(message(3, wl_seat::GET_KEYBOARD, &words(&[4])));
    let mut bind = words(&[9]);
    bind.extend(string("wl_compositor"));
    bind.extend(words(&[6, 5]));
    expected.extend(message(2, wl_registry::BIND, &bind));
    expected.extend(message(5, wl_compositor::CREATE_SURFACE, &words(&[6])));
    expected.extend(message(
        6,
        wl_surface::DAMAGE_BUFFER,
        &words(&[u32::MAX, 2, 3, 4]),
    ));
    expected.extend(message(6, wl_surface::ATTACH, &words(&[0, 0, 0])));
    assert_eq!(bytes, expected);
}

#[test]
fn strings_arrays_and_fixed_point_are_padded_and_scaled() {
    let (mut client, mut server) = pair();
    let registry = client.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
    let shell = client.bind(registry, 1, &XDG_WM_BASE, 6);
    let surface = client.bind(registry, 2, &WL_COMPOSITOR, 6);
    let wl_surface = client.request(surface, wl_compositor::CREATE_SURFACE, [Arg::New]);
    let xdg = client.request(
        shell,
        xdg_wm_base::GET_XDG_SURFACE,
        [Arg::New, Arg::Object(wl_surface)],
    );
    let toplevel = client.request(xdg, xdg_surface::GET_TOPLEVEL, [Arg::New]);
    server.take_raw();
    transfer(&mut client, &mut server);
    server.take_raw();
    // A NUL ends the title; "ğ" is two bytes.
    client.request(
        toplevel,
        xdg_toplevel::SET_TITLE,
        [Arg::Str(Some("ğa\0hidden"))],
    );
    transfer(&mut client, &mut server);
    let (bytes, _) = server.take_raw();
    let mut body = words(&[4]);
    body.extend_from_slice(&[0xc4, 0x9f, b'a', 0]);
    assert_eq!(bytes, message(toplevel, xdg_toplevel::SET_TITLE, &body));
    let vp = client.bind(registry, 3, &WP_VIEWPORTER, 1);
    let viewport = client.request(
        vp,
        wp_viewporter::GET_VIEWPORT,
        [Arg::New, Arg::Object(wl_surface)],
    );
    client.request(
        viewport,
        wp_viewport::SET_SOURCE,
        [
            Arg::Fixed(1.5),
            Arg::Fixed(-0.25),
            Arg::Fixed(2.0),
            Arg::Fixed(0.0),
        ],
    );
    transfer(&mut client, &mut server);
    let (bytes, _) = server.take_raw();
    let tail = &bytes[bytes.len() - 24..];
    assert_eq!(
        &tail[8..],
        words(&[384, (-64_i32) as u32, 512, 0]).as_slice()
    );
}

#[test]
fn events_decode_with_their_descriptors() {
    let (mut client, mut server) = with_keyboard();
    server.take_raw();
    let mut file = tempfile();
    file.write_all(b"xkb_keymap {}").expect("test I/O");
    let fd: OwnedFd = file.try_clone().expect("test I/O").into();
    // keymap(format 1, fd, size 13), then a global with a string.
    let keymap = message(4, wl_keyboard::event::KEYMAP, &words(&[1, 13]));
    let mut global = words(&[42]);
    global.extend(string("wl_output"));
    global.extend(words(&[4]));
    let mut raw = keymap;
    raw.extend(message(2, wl_registry::event::GLOBAL, &global));
    server.send_raw(&raw, vec![fd]);
    transfer(&mut server, &mut client);
    let mut event = client.next_event().expect("keymap");
    assert!(event.is(&WL_KEYBOARD));
    assert_eq!(
        (event.object, event.opcode, event.uint(0), event.uint(2)),
        (4, 0, 1, 13)
    );
    let mut received = std::fs::File::from(event.take_fd(1).expect("its descriptor"));
    let mut text = String::new();
    received.rewind().expect("test I/O");
    received.read_to_string(&mut text).expect("test I/O");
    assert_eq!(text, "xkb_keymap {}");
    let event = client.next_event().expect("global");
    assert_eq!(
        (event.uint(0), event.string(1), event.uint(2)),
        (42, Some("wl_output"), 4)
    );
    assert!(client.next_event().is_none());
    assert_eq!(client.failure(), None);
}

#[test]
fn a_message_split_across_reads_waits_for_its_end() {
    let (mut client, mut server) = with_keyboard();
    let raw = message(4, wl_keyboard::event::REPEAT_INFO, &words(&[25, 600]));
    server.send_raw(&raw[..6], Vec::new());
    transfer(&mut server, &mut client);
    assert!(client.next_event().is_none());
    server.send_raw(&raw[6..], Vec::new());
    transfer(&mut server, &mut client);
    let event = client.next_event().expect("the whole message");
    assert_eq!((event.int(0), event.int(1)), (25, 600));
}

#[test]
fn ids_come_back_only_after_the_server_deletes_them() {
    let (mut client, mut server) = with_keyboard();
    let callback = client.request(DISPLAY, wl_display::SYNC, [Arg::New]);
    assert_eq!(callback, 5);
    // done is a destructor event: the object is dead once it arrives, but its id is the
    // server's until delete_id.
    server.send_raw(
        &message(callback, wl_callback::event::DONE, &words(&[7])),
        Vec::new(),
    );
    transfer(&mut server, &mut client);
    assert_eq!(client.next_event().expect("done").uint(0), 7);
    assert_eq!(client.request(DISPLAY, wl_display::SYNC, [Arg::New]), 6);
    server.send_raw(
        &message(DISPLAY, wl_display::event::DELETE_ID, &words(&[callback])),
        Vec::new(),
    );
    transfer(&mut server, &mut client);
    assert!(client.next_event().is_none());
    assert_eq!(
        client.request(DISPLAY, wl_display::SYNC, [Arg::New]),
        callback
    );
}

#[test]
fn events_for_destroyed_objects_are_read_and_dropped() {
    let (mut client, mut server) = with_keyboard();
    client.request(4, wl_keyboard::RELEASE, []);
    let mut file = tempfile();
    file.write_all(b"x").expect("test I/O");
    let mut raw = message(4, wl_keyboard::event::KEYMAP, &words(&[1, 1]));
    raw.extend(message(4, wl_keyboard::event::REPEAT_INFO, &words(&[1, 2])));
    raw.extend(message(3, wl_seat::event::CAPABILITIES, &words(&[3])));
    server.send_raw(&raw, vec![file.into()]);
    transfer(&mut server, &mut client);
    let event = client.next_event().expect("the seat's event");
    assert!(event.is(&WL_SEAT));
    assert_eq!(client.failure(), None);
}

#[test]
fn server_objects_are_created_by_events() {
    let (mut client, mut server) = pair();
    let registry = client.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
    let manager = client.bind(registry, 1, &WL_DATA_DEVICE_MANAGER, 3);
    let seat = client.bind(registry, 2, &WL_SEAT, 7);
    let device = client.request(
        manager,
        wl_data_device_manager::GET_DATA_DEVICE,
        [Arg::New, Arg::Object(seat)],
    );
    let offer = 0xff00_0001_u32;
    let mut raw = message(device, wl_data_device::event::DATA_OFFER, &words(&[offer]));
    raw.extend(message(
        offer,
        wl_data_offer::event::OFFER,
        &string("text/plain;charset=utf-8"),
    ));
    server.send_raw(&raw, Vec::new());
    transfer(&mut server, &mut client);
    assert_eq!(client.next_event().expect("data_offer").uint(0), offer);
    let event = client.next_event().expect("offer");
    assert!(event.is(&WL_DATA_OFFER));
    assert_eq!(event.string(0), Some("text/plain;charset=utf-8"));
    assert_eq!(client.version(offer), Some(3));
}

#[test]
fn malformed_events_end_the_connection() {
    for raw in [
        // Too small to be a message.
        words(&[2, 4 << 16]),
        // An object nobody created.
        message(77, 0, &[]),
        // An event the interface does not have.
        message(DISPLAY, 9, &[]),
        // A string without its NUL.
        message(
            2,
            wl_registry::event::GLOBAL,
            &[words(&[1, 2]), b"ab\0\0".to_vec(), words(&[1])].concat(),
        ),
    ] {
        let (mut client, mut server) = pair();
        client.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
        let mut raw = raw.clone();
        if raw.len() < 8 {
            raw.resize(8, 0);
        }
        server.send_raw(&raw, Vec::new());
        transfer(&mut server, &mut client);
        assert!(client.next_event().is_none());
        assert!(client.failure().is_some(), "{raw:?}");
    }
}

#[test]
fn descriptors_may_come_after_their_event() {
    let (mut client, mut server) = with_keyboard();
    server.send_raw(
        &message(4, wl_keyboard::event::KEYMAP, &words(&[1, 13])),
        Vec::new(),
    );
    transfer(&mut server, &mut client);
    assert!(client.next_event().is_none());
    assert_eq!(client.failure(), None);
    server.send_raw(
        &message(4, wl_keyboard::event::REPEAT_INFO, &words(&[25, 600])),
        vec![tempfile().into()],
    );
    transfer(&mut server, &mut client);
    let mut event = client.next_event().expect("keymap");
    assert!(event.take_fd(1).is_some());
    assert_eq!(client.next_event().expect("repeat_info").int(0), 25);
}

#[test]
fn many_descriptors_all_arrive() {
    let (mut client, mut server) = pair();
    let fds = (0..100).map(|_| tempfile().into()).collect();
    client.send_raw(&vec![7; 800], fds);
    transfer(&mut client, &mut server);
    let (bytes, fds) = server.take_raw();
    assert_eq!((bytes.len(), fds.len()), (800, 100));
}

#[test]
fn the_error_that_closed_the_connection_is_read() {
    let (mut client, mut server) = pair();
    let mut body = words(&[DISPLAY, 2]);
    body.extend(string("out of memory"));
    server.send_raw(
        &message(DISPLAY, wl_display::event::ERROR, &body),
        Vec::new(),
    );
    assert!(server.flush());
    drop(server);
    // Sending fails first.
    client.request(DISPLAY, wl_display::SYNC, [Arg::New]);
    assert!(!client.flush());
    assert!(client.next_event().is_none());
    assert_eq!(client.failure().map(|f| f.code), Some(2));

    let (mut client, server) = pair();
    drop(server);
    while client.read() {}
    assert!(client.next_event().is_none());
    assert!(client.failure().is_some(), "closed without an error");
}

#[test]
fn a_protocol_error_ends_the_connection_with_its_code() {
    let (mut client, mut server) = pair();
    let mut body = words(&[DISPLAY, 3]);
    body.extend(string("invalid size"));
    server.send_raw(
        &message(DISPLAY, wl_display::event::ERROR, &body),
        Vec::new(),
    );
    transfer(&mut server, &mut client);
    assert!(client.next_event().is_none());
    assert_eq!(
        client.failure(),
        Some(Failure {
            call: "wayland: protocol error",
            code: 3
        })
    );
}

#[test]
fn sizes_scale_and_titles_fit_a_request() {
    assert_eq!(physical((1024, 720), 1.25), (1280, 900));
    assert_eq!(physical((101, 1), 1.5), (152, 2));
    assert_eq!(physical((27, 1), 140.0 / 120.0), (32, 1), "ties go up");
    assert_eq!(physical((0, 0), 2.0), (1, 1));
    let long = "ş".repeat(4000);
    let cut = truncate(&long);
    assert!(cut.len() <= 2048 && long.starts_with(&cut));
}

/// An anonymous file for descriptors to carry.
fn tempfile() -> std::fs::File {
    let path = std::env::temp_dir().join(format!(
        "duydas-wl-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("test I/O");
    std::fs::remove_file(&path).expect("test I/O");
    file
}

// Tests with real windows on a compositor: headless sway in CI, where DUYDAS_REQUIRE_WAYLAND
// turns a missing compositor into a failure instead of a skip. They hold one lock because they
// share the compositor's seat, focus and outputs.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::sys;
use super::wire::{self, Interface, Value};
use crate::window::notices;
use crate::window::portal::tests::Desktop;
use crate::window::{
    ColorScheme, Context, Error, Event, Frame, Handler, ImeEvent, Key, KeyEvent, PointerButton,
    Rect, TouchPhase, WindowOptions,
};

static COMPOSITOR: Mutex<()> = Mutex::new(());

/// Holds the compositor for one test, or None to skip the test where there is none.
fn compositor() -> Option<MutexGuard<'static, ()>> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|display| display.is_empty()) {
        assert!(
            std::env::var_os("DUYDAS_REQUIRE_WAYLAND").is_none(),
            "DUYDAS_REQUIRE_WAYLAND is set, but WAYLAND_DISPLAY is not"
        );
        return None;
    }
    Some(COMPOSITOR.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Runs a window on this backend.
fn run<H: Handler + 'static>(options: WindowOptions, handler: H) -> Result<H, Error> {
    super::run(&options, handler).map_err(|(_, error)| error)
}

/// The backend's state behind a context.
fn inner(cx: &Context) -> std::rc::Rc<super::Inner> {
    let crate::window::imp::Context::Wayland(cx) = cx.imp() else {
        panic!("the Wayland tests run on the Wayland backend");
    };
    std::rc::Rc::clone(&cx.inner)
}

/// A second client that plays the user and the screen: virtual input devices, an input
/// method, screen capture.
struct Client {
    conn: Connection,
    registry: u32,
    globals: Vec<(u32, String, u32)>,
    seat: u32,
    events: VecDeque<wire::Event>,
}

impl Client {
    fn connect() -> Self {
        let mut conn = Connection::connect().expect("a second connection");
        let registry = conn.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
        let mut client = Self {
            conn,
            registry,
            globals: Vec::new(),
            seat: 0,
            events: VecDeque::new(),
        };
        client.roundtrip();
        let globals = std::mem::take(&mut client.events);
        for event in globals {
            if event.is(&WL_REGISTRY) && event.opcode == wl_registry::event::GLOBAL {
                let name = event.string(1).unwrap_or_default().to_owned();
                client.globals.push((event.uint(0), name, event.uint(2)));
            }
        }
        client.seat = client.bind(&WL_SEAT, 7);
        client.roundtrip();
        client.events.clear();
        client
    }

    fn bind(&mut self, interface: &'static Interface, highest: u32) -> u32 {
        let &(name, _, version) = self
            .globals
            .iter()
            .find(|(_, n, _)| n == interface.name)
            .unwrap_or_else(|| panic!("the compositor has no {}", interface.name));
        self.conn
            .bind(self.registry, name, interface, version.min(highest))
    }

    /// Reads what arrived, waiting up to `timeout` for something.
    fn pump(&mut self, timeout: Duration) {
        self.conn.flush();
        let mut fds = [sys::pollfd {
            fd: self.conn.fd(),
            events: sys::POLLIN,
            revents: 0,
        }];
        let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: one live pollfd, as the count says.
        if unsafe { sys::poll(fds.as_mut_ptr(), 1, ms) } > 0 {
            while self.conn.read() {}
        }
        while let Some(event) = self.conn.next_event() {
            self.events.push_back(event);
        }
        assert_eq!(
            self.conn.failure(),
            None,
            "the test client's connection failed"
        );
    }

    fn roundtrip(&mut self) {
        let callback = self.conn.request(DISPLAY, wl_display::SYNC, [Arg::New]);
        self.wait(|e| e.is(&WL_CALLBACK) && e.object == callback);
    }

    /// Waits for an event, keeping the others.
    fn wait(&mut self, mut wanted: impl FnMut(&wire::Event) -> bool) -> wire::Event {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(at) = self.events.iter().position(&mut wanted) {
                return self.events.remove(at).expect("found");
            }
            assert!(
                Instant::now() < deadline,
                "the compositor did not send the event"
            );
            self.pump(Duration::from_millis(50));
        }
    }

    /// The first output's pixels, top row first, as 0x00RRGGBB.
    fn capture(&mut self) -> (u32, u32, Vec<u32>) {
        let manager = self.bind(&ZWLR_SCREENCOPY_MANAGER_V1, 1);
        let output = self.bind(&WL_OUTPUT, 1);
        let shm = self.bind(&WL_SHM, 1);
        let frame = self.conn.request(
            manager,
            zwlr_screencopy_manager_v1::CAPTURE_OUTPUT,
            [Arg::New, Arg::Int(0), Arg::Object(output)],
        );
        let buffer = self.wait(|e| {
            e.is(&ZWLR_SCREENCOPY_FRAME_V1) && e.opcode == zwlr_screencopy_frame_v1::event::BUFFER
        });
        let (format, width, height, stride) = (
            buffer.uint(0),
            buffer.uint(1),
            buffer.uint(2),
            buffer.uint(3),
        );
        let file = tempfile();
        let bytes = u64::from(stride) * u64::from(height);
        file.set_len(bytes).expect("test I/O");
        let pool = self.conn.request(
            shm,
            wl_shm::CREATE_POOL,
            [
                Arg::New,
                Arg::Fd(file.try_clone().expect("test I/O").into()),
                Arg::Int(i32::try_from(bytes).expect("fits")),
            ],
        );
        let target = self.conn.request(
            pool,
            wl_shm_pool::CREATE_BUFFER,
            [
                Arg::New,
                Arg::Int(0),
                Arg::Int(i32::try_from(width).expect("fits")),
                Arg::Int(i32::try_from(height).expect("fits")),
                Arg::Int(i32::try_from(stride).expect("fits")),
                Arg::Uint(format),
            ],
        );
        self.conn
            .request(frame, zwlr_screencopy_frame_v1::COPY, [Arg::Object(target)]);
        let mut flags = 0;
        loop {
            let event = self.wait(|e| e.is(&ZWLR_SCREENCOPY_FRAME_V1));
            match event.opcode {
                zwlr_screencopy_frame_v1::event::FLAGS => flags = event.uint(0),
                zwlr_screencopy_frame_v1::event::READY => break,
                zwlr_screencopy_frame_v1::event::FAILED => panic!("the screen capture failed"),
                _ => {}
            }
        }
        let mut raw = vec![0_u8; usize::try_from(bytes).expect("fits")];
        std::os::unix::fs::FileExt::read_exact_at(&file, &mut raw, 0).expect("test I/O");
        let mut pixels = Vec::with_capacity(usize::try_from(width * height).expect("fits"));
        let rows: Vec<usize> = if flags & zwlr_screencopy_frame_v1::FLAGS_Y_INVERT != 0 {
            (0..height as usize).rev().collect()
        } else {
            (0..height as usize).collect()
        };
        for row in rows {
            let start = row * stride as usize;
            let row = &raw[start..start + width as usize * 4];
            pixels.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|px| u32::from_le_bytes(*px) & 0x00ff_ffff),
            );
        }
        self.conn.request(target, wl_buffer::DESTROY, []);
        self.conn.request(pool, wl_shm_pool::DESTROY, []);
        self.conn
            .request(frame, zwlr_screencopy_frame_v1::DESTROY, []);
        self.roundtrip();
        (width, height, pixels)
    }

    /// A virtual keyboard with these XKB layouts.
    fn keyboard(&mut self, layouts: &CStr) -> u32 {
        let manager = self.bind(&ZWP_VIRTUAL_KEYBOARD_MANAGER_V1, 1);
        let keyboard = self.conn.request(
            manager,
            zwp_virtual_keyboard_manager_v1::CREATE_VIRTUAL_KEYBOARD,
            [Arg::Object(self.seat), Arg::New],
        );
        let x = super::xkb::xkb().expect("libxkbcommon");
        let text = super::xkb::Context::new(x)
            .expect("context")
            .keymap_text(layouts);
        let mut file = tempfile();
        file.write_all(text.as_bytes()).expect("test I/O");
        file.write_all(&[0]).expect("test I/O");
        let size = u32::try_from(text.len() + 1).expect("fits");
        self.conn.request(
            keyboard,
            zwp_virtual_keyboard_v1::KEYMAP,
            [Arg::Uint(1), Arg::Fd(file.into()), Arg::Uint(size)],
        );
        self.roundtrip();
        keyboard
    }

    fn key(&mut self, keyboard: u32, code: u32, pressed: bool) {
        self.conn.request(
            keyboard,
            zwp_virtual_keyboard_v1::KEY,
            [
                Arg::Uint(now()),
                Arg::Uint(code),
                Arg::Uint(u32::from(pressed)),
            ],
        );
        self.roundtrip();
    }

    fn modifiers(&mut self, keyboard: u32, depressed: u32, group: u32) {
        self.conn.request(
            keyboard,
            zwp_virtual_keyboard_v1::MODIFIERS,
            [
                Arg::Uint(depressed),
                Arg::Uint(0),
                Arg::Uint(0),
                Arg::Uint(group),
            ],
        );
        self.roundtrip();
    }
}

/// Wakes the window after a while: the tests' handlers treat that as a hang and fail.
fn watchdog(cx: &Context) {
    let proxy = cx.proxy();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(15));
        proxy.wake();
    });
}

/// Plays the user from a thread, and lets go of its devices before the next test starts.
struct Script {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Script {
    /// Runs `play` with a flag that says when the window is gone.
    fn start(play: impl FnOnce(&std::sync::atomic::AtomicBool) + Send + 'static) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = std::sync::Arc::clone(&stop);
        Self {
            stop,
            thread: Some(std::thread::spawn(move || play(&stopped))),
        }
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let ended = self.thread.take().map(std::thread::JoinHandle::join);
        if !std::thread::panicking() {
            assert!(!matches!(ended, Some(Err(_))), "the test's script panicked");
        }
    }
}

/// Waits, at most ten seconds, for the window to go.
fn wait_stopped(stopped: &std::sync::atomic::AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !stopped.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A millisecond clock for input events.
fn now() -> u32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    u32::try_from(START.get_or_init(Instant::now).elapsed().as_millis() & 0xffff_ffff).unwrap_or(0)
}

/// Presents one color over the whole window.
fn present_solid(cx: &mut Context, color: u32) {
    let (w, h) = cx.size();
    let pixels = vec![color; (w * h) as usize];
    let frame = Frame::new(&pixels, w, h).expect("frame");
    cx.present(
        frame,
        &[Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }],
    )
    .expect("present");
}

#[derive(Default)]
struct Startup {
    events: Vec<Event>,
}

impl Handler for Startup {
    fn event(&mut self, cx: &mut Context, event: Event) {
        self.events.push(event);
        if self.events.len() == 2 {
            cx.exit();
        }
    }
}

#[test]
fn wayland_startup_reports_scale_then_size() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let startup = run(WindowOptions::default(), Startup::default()).expect("run");
    assert!(
        matches!(startup.events[0], Event::ScaleFactorChanged { scale } if scale > 0.0),
        "{:?}",
        startup.events
    );
    assert!(
        matches!(startup.events[1], Event::Resized { width, height } if width > 0 && height > 0),
        "{:?}",
        startup.events
    );
}

const FIRST: u32 = 0x0012_3456;

#[derive(Default)]
struct FirstFrame {
    frames: u32,
    center: Option<u32>,
}

impl Handler for FirstFrame {
    fn event(&mut self, cx: &mut Context, event: Event) {
        if let Event::Resized { .. } = event
            && self.frames == 0
        {
            watchdog(cx);
            cx.request_redraw();
        }
        assert_ne!(event, Event::Wake, "the test hung");
        if let Event::RedrawRequested { exposed } = event {
            self.frames += 1;
            if self.frames == 1 {
                // Shown with the frame it draws.
                cx.set_visible(true);
                present_solid(cx, FIRST);
                cx.request_redraw();
            } else if exposed.is_none() {
                // The compositor showed the first frame, or this one would not have come.
                // The compositor may show it a moment after the callback: sway renders its
                // floating windows' placement on the next output frame.
                let mut client = Client::connect();
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let (w, h, pixels) = client.capture();
                    let center = pixels[(h / 2 * w + w / 2) as usize];
                    self.center = Some(center);
                    if center == FIRST || Instant::now() > deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                cx.exit();
            }
        }
    }
}

#[test]
fn wayland_a_window_appears_with_its_first_frame() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let shown = run(WindowOptions::default(), FirstFrame::default()).expect("run");
    assert_eq!(shown.center, Some(FIRST));
}

#[derive(Default)]
struct Typing {
    keys: Vec<(Key, bool, bool)>,
    chars: String,
    client: Option<Client>,
    keyboard: u32,
    step: u32,
}

const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;

impl Handler for Typing {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(
            event,
            Event::Wake,
            "the test hung: {:?} {:?}",
            self.keys,
            self.chars
        );
        match event {
            Event::Resized { .. } if self.client.is_none() => {
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.client.is_none() => {
                cx.set_visible(true);
                present_solid(cx, 0);
                let mut client = Client::connect();
                self.keyboard = client.keyboard(c"us");
                self.client = Some(client);
            }
            Event::Focused(true) if self.step == 0 => {
                self.step = 1;
                let (client, keyboard) = (self.client.as_mut().expect("client"), self.keyboard);
                client.key(keyboard, KEY_A, true);
                client.key(keyboard, KEY_A, false);
                client.modifiers(keyboard, 1, 0);
                client.key(keyboard, KEY_LEFTSHIFT, true);
                client.key(keyboard, KEY_A, true);
                client.key(keyboard, KEY_A, false);
                client.key(keyboard, KEY_LEFTSHIFT, false);
                client.modifiers(keyboard, 0, 0);
            }
            Event::Key(KeyEvent {
                key,
                pressed,
                repeat,
                ..
            }) => {
                self.keys.push((key, pressed, repeat));
                if self.keys.len() == 6 {
                    cx.exit();
                }
            }
            Event::Char(c) => self.chars.push(c),
            _ => {}
        }
    }
}

#[test]
fn wayland_keys_are_named_and_type_through_the_keymap() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let typing = run(WindowOptions::default(), Typing::default()).expect("run");
    assert_eq!(
        typing.keys,
        [
            (Key::Character('a'), true, false),
            (Key::Character('a'), false, false),
            (Key::Shift, true, false),
            (Key::Character('a'), true, false),
            (Key::Character('a'), false, false),
            (Key::Shift, false, false),
        ]
    );
    assert_eq!(typing.chars, "aA");
}

/// Is busy past the moment at which the key would repeat, while the user lets go of it.
#[derive(Default)]
struct Busy(Typing);

impl Handler for Busy {
    fn event(&mut self, cx: &mut Context, event: Event) {
        let typing = &mut self.0;
        match event {
            Event::Focused(true) if typing.step == 0 => {
                typing.step = 1;
                let client = typing.client.as_mut().expect("client");
                client.key(typing.keyboard, KEY_A, true);
            }
            Event::Key(KeyEvent {
                key,
                pressed,
                repeat,
                ..
            }) => {
                typing.keys.push((key, pressed, repeat));
                let client = typing.client.as_mut().expect("client");
                if !pressed && typing.step == 2 {
                    cx.exit();
                } else if !pressed {
                    // The same again: the first time may not use up what helps.
                    typing.step = 2;
                    client.key(typing.keyboard, KEY_A, true);
                } else if !repeat {
                    client.key(typing.keyboard, KEY_A, false);
                    let due = inner(cx).keyboard.borrow().repeat_deadline();
                    let due = due.expect("a key that repeats");
                    let left = due.saturating_duration_since(Instant::now());
                    std::thread::sleep(left + Duration::from_millis(5));
                }
            }
            Event::Focused(_) | Event::Char(_) => {}
            event => typing.event(cx, event),
        }
    }
}

#[test]
fn wayland_a_key_let_go_of_during_a_slow_frame_does_not_repeat() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let busy = run(WindowOptions::default(), Busy::default()).expect("run");
    let a = Key::Character('a');
    let tap = [(a, true, false), (a, false, false)];
    assert_eq!(busy.0.keys, [tap, tap].concat());
}

/// Plays an input method on its own thread, as the window's loop must run while it types.
/// Each step is a preedit (text, cursor) and a commit, sent once the input method is active.
fn input_method(steps: Vec<(Option<&'static str>, i32, Option<&'static str>)>) -> Script {
    let (ready, ready_rx) = std::sync::mpsc::channel();
    let script = Script::start(move |_| {
        let mut client = Client::connect();
        let manager = client.bind(&ZWP_INPUT_METHOD_MANAGER_V2, 1);
        let seat = client.seat;
        let im = client.conn.request(
            manager,
            zwp_input_method_manager_v2::GET_INPUT_METHOD,
            [Arg::Object(seat), Arg::New],
        );
        client.roundtrip();
        ready.send(()).expect("the test waits");
        let mut dones = 0_u32;
        let mut active = false;
        // Until activate and the done that applies it.
        while !active {
            let event = client.wait(|e| e.object == im);
            match event.opcode {
                zwp_input_method_v2::event::ACTIVATE => active = true,
                zwp_input_method_v2::event::DONE => dones += 1,
                zwp_input_method_v2::event::UNAVAILABLE => {
                    panic!("another input method is running")
                }
                _ => {}
            }
        }
        while client.wait(|e| e.object == im).opcode != zwp_input_method_v2::event::DONE {}
        dones += 1;
        for (preedit, cursor, commit) in steps {
            if let Some(text) = commit {
                client.conn.request(
                    im,
                    zwp_input_method_v2::COMMIT_STRING,
                    [Arg::Str(Some(text))],
                );
            }
            if let Some(text) = preedit {
                client.conn.request(
                    im,
                    zwp_input_method_v2::SET_PREEDIT_STRING,
                    [Arg::Str(Some(text)), Arg::Int(cursor), Arg::Int(cursor)],
                );
            }
            client
                .conn
                .request(im, zwp_input_method_v2::COMMIT, [Arg::Uint(dones)]);
            client.roundtrip();
        }
        // Stays the input method until the window is gone.
        let _ =
            client.wait(|e| e.object == im && e.opcode == zwp_input_method_v2::event::DEACTIVATE);
    });
    ready_rx.recv().expect("the input method");
    script
}

#[derive(Default)]
struct Composing {
    ime: Vec<ImeEvent>,
    shown: bool,
}

impl Handler for Composing {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung: {:?}", self.ime);
        match event {
            Event::Resized { .. } if !self.shown => {
                self.shown = true;
                watchdog(cx);
                cx.set_visible(true);
                present_solid(cx, 0);
                cx.set_ime_cursor_area(Rect {
                    x: 10,
                    y: 20,
                    width: 2,
                    height: 16,
                });
            }
            Event::Ime(event) => {
                let end = event == ImeEvent::End;
                self.ime.push(event);
                if end {
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_input_methods_compose_and_commit() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let _input_method = input_method(vec![
        (Some("か"), 3, None),
        (Some("かな"), -1, None),
        (None, 0, Some("仮名")),
    ]);
    let composed = run(WindowOptions::default(), Composing::default()).expect("run");
    assert_eq!(
        composed.ime,
        [
            ImeEvent::Start,
            ImeEvent::Preedit {
                text: "か".to_owned(),
                cursor: Some(3)
            },
            ImeEvent::Preedit {
                text: "かな".to_owned(),
                cursor: None
            },
            ImeEvent::Commit("仮名".to_owned()),
            ImeEvent::End,
        ]
    );
}

/// A clipboard client on its own thread: sets text through wlr data-control and serves it,
/// or reads what the clipboard holds.
fn data_control(set: Option<&'static str>) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut client = Client::connect();
        let manager = client.bind(&ZWLR_DATA_CONTROL_MANAGER_V1, 1);
        let seat = client.seat;
        let device = client.conn.request(
            manager,
            zwlr_data_control_manager_v1::GET_DATA_DEVICE,
            [Arg::New, Arg::Object(seat)],
        );
        if let Some(text) = set {
            let source = client.conn.request(
                manager,
                zwlr_data_control_manager_v1::CREATE_DATA_SOURCE,
                [Arg::New],
            );
            client.conn.request(
                source,
                zwlr_data_control_source_v1::OFFER,
                [Arg::Str(Some("text/plain;charset=utf-8"))],
            );
            client.conn.request(
                device,
                zwlr_data_control_device_v1::SET_SELECTION,
                [Arg::Object(source)],
            );
            client.roundtrip();
            tx.send(String::new()).expect("the test waits");
            loop {
                let mut event = client.wait(|e| e.object == source);
                if event.opcode == zwlr_data_control_source_v1::event::CANCELLED {
                    return;
                }
                let mut pipe = std::fs::File::from(event.take_fd(1).expect("a pipe"));
                pipe.write_all(text.as_bytes()).expect("test I/O");
            }
        }
        // The selection the device starts with, after the offer and its types.
        let offer = client
            .wait(|e| {
                e.object == device && e.opcode == zwlr_data_control_device_v1::event::DATA_OFFER
            })
            .uint(0);
        let selection = client.wait(|e| {
            e.object == device && e.opcode == zwlr_data_control_device_v1::event::SELECTION
        });
        assert_eq!(selection.uint(0), offer);
        let (mut read, write) = std::io::pipe().expect("a pipe");
        client.conn.request(
            offer,
            zwlr_data_control_offer_v1::RECEIVE,
            [
                Arg::Str(Some("text/plain;charset=utf-8")),
                Arg::Fd(write.into()),
            ],
        );
        client.roundtrip();
        let mut text = String::new();
        read.read_to_string(&mut text).expect("test I/O");
        tx.send(text).expect("the test waits");
    });
    rx
}

const OURS: &str = "Duydaş: ğüşiöç İı 日本語";
const THEIRS: &str = "Başka bir uygulama\nからのテキスト";

#[derive(Default)]
struct Pasting {
    step: u32,
    shown: bool,
    from_window: Option<String>,
    own: Option<String>,
    from_other: Option<String>,
    pending: Option<std::sync::mpsc::Receiver<String>>,
    deadline: Option<Instant>,
    /// Keyboard focus, which the clipboard needs, comes with a keyboard on the seat.
    keyboard: Option<Client>,
}

impl Handler for Pasting {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung at step {}", self.step);
        match event {
            Event::Resized { .. } if !self.shown => {
                self.shown = true;
                watchdog(cx);
                cx.set_visible(true);
                present_solid(cx, 0);
                let mut client = Client::connect();
                client.keyboard(c"us");
                self.keyboard = Some(client);
            }
            Event::Focused(true) if self.step == 0 => {
                self.step = 1;
                cx.set_clipboard_text(OURS).expect("set the clipboard");
                self.own = cx.clipboard_text();
                self.pending = Some(data_control(None));
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.step == 1 => {
                if let Ok(text) = self.pending.as_ref().expect("reader").try_recv() {
                    self.from_window = Some(text);
                    self.step = 2;
                    let set = data_control(Some(THEIRS));
                    set.recv().expect("the other client set the clipboard");
                    self.deadline = Some(Instant::now() + Duration::from_secs(5));
                }
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.step == 2 => {
                // The selection reaches the window some time after the other client set it.
                let text = cx.clipboard_text();
                if text.as_deref() != Some(OURS) || Instant::now() > self.deadline.expect("set") {
                    self.from_other = text;
                    cx.exit();
                } else {
                    cx.request_redraw();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_the_clipboard_goes_both_ways() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let pasted = run(WindowOptions::default(), Pasting::default()).expect("run");
    assert_eq!(pasted.own.as_deref(), Some(OURS));
    assert_eq!(pasted.from_window.as_deref(), Some(OURS));
    assert_eq!(pasted.from_other.as_deref(), Some(THEIRS));
}

/// Moves, clicks and scrolls through a wlr virtual pointer. The test windows float at the
/// output's center, so its center is over them, wherever exactly they are.
#[derive(Default)]
struct Pointing {
    script: Option<Script>,
    events: Vec<Event>,
    shown: bool,
    frames: u32,
    started: bool,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

const BTN_LEFT: u32 = 0x110;

/// Plays the pointer from a thread: sway may ignore a new device's first motions, so it moves
/// until the window says the pointer came in, then clicks and scrolls.
fn pointer_script(
    mut client: Client,
    pointer: u32,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stopped: &std::sync::atomic::AtomicBool,
) {
    let by = |client: &mut Client, dx: f64, dy: f64| {
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::MOTION,
            [Arg::Uint(now()), Arg::Fixed(dx), Arg::Fixed(dy)],
        );
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        client.roundtrip();
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the pointer never came in");
        let center = [
            Arg::Uint(now()),
            Arg::Uint(640),
            Arg::Uint(512),
            Arg::Uint(1280),
            Arg::Uint(1024),
        ];
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::MOTION_ABSOLUTE, center);
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        by(&mut client, 1.0, 1.0);
        std::thread::sleep(Duration::from_millis(20));
    }
    by(&mut client, 5.0, 5.0);
    by(&mut client, 20.0, 10.0);
    for state in [1, 0] {
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::BUTTON,
            [Arg::Uint(now()), Arg::Uint(BTN_LEFT), Arg::Uint(state)],
        );
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
    }
    // One wheel notch down.
    client.conn.request(
        pointer,
        zwlr_virtual_pointer_v1::AXIS_SOURCE,
        [Arg::Uint(0)],
    );
    client.conn.request(
        pointer,
        zwlr_virtual_pointer_v1::AXIS_DISCRETE,
        [
            Arg::Uint(now()),
            Arg::Uint(0),
            Arg::Fixed(15.0),
            Arg::Int(1),
        ],
    );
    client
        .conn
        .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
    client.roundtrip();
    // Off the window, onto the empty output.
    by(&mut client, 2000.0, 2000.0);
    // The device stays until the window is done with it.
    wait_stopped(stopped);
}

impl Handler for Pointing {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung: {:?}", self.events);
        match event {
            Event::Resized { .. } if !self.shown => {
                self.shown = true;
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.frames == 0 => {
                self.frames = 1;
                cx.set_visible(true);
                present_solid(cx, 0);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if !self.started => {
                self.started = true;
                let mut client = Client::connect();
                let manager = client.bind(&ZWLR_VIRTUAL_POINTER_MANAGER_V1, 2);
                let seat = client.seat;
                let pointer = client.conn.request(
                    manager,
                    zwlr_virtual_pointer_manager_v1::CREATE_VIRTUAL_POINTER,
                    [Arg::Object(seat), Arg::New],
                );
                client.roundtrip();
                // The seat has a pointer now: the window takes it (the first roundtrip reads the
                // capabilities, the second sends its request) before it moves.
                let inner = inner(cx);
                inner.roundtrip().expect("roundtrip");
                inner.roundtrip().expect("roundtrip");
                let entered = std::sync::Arc::clone(&self.entered);
                self.script = Some(Script::start(move |stopped| {
                    pointer_script(client, pointer, entered, stopped);
                }));
            }
            Event::PointerMoved { .. } | Event::PointerButton { .. } | Event::Wheel { .. } => {
                self.entered
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.events.push(event);
            }
            Event::PointerLeft => {
                self.events.push(event);
                cx.exit();
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_the_pointer_moves_clicks_and_scrolls() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let pointing = run(WindowOptions::default(), Pointing::default()).expect("run");
    let events = &pointing.events;
    let Some(
        &[
            Event::PointerMoved { x: x0, y: y0 },
            Event::PointerMoved { x, y },
        ],
    ) = events.len().checked_sub(6).map(|at| &events[at..at + 2])
    else {
        panic!("{events:?}");
    };
    assert_eq!((x - x0, y - y0), (20, 10), "{events:?}");
    assert_eq!(
        events[events.len() - 5..],
        [
            Event::PointerMoved { x, y },
            Event::PointerButton {
                button: PointerButton::Left,
                pressed: true,
                x,
                y
            },
            Event::PointerButton {
                button: PointerButton::Left,
                pressed: false,
                x,
                y
            },
            Event::Wheel {
                dx: 0.0,
                dy: -1.0,
                x,
                y
            },
            Event::PointerLeft,
        ]
    );
}

/// Drags files from the window back onto itself, which is another client's drag as far as the
/// compositor tells.
#[derive(Default)]
struct Dragging {
    script: Option<Script>,
    /// Files can be dropped, and what is dragged is some.
    takes: bool,
    /// The same once the drag is over the window.
    takes_then: bool,
    kind: &'static str,
    shown: bool,
    started: bool,
    source: u32,
    signs: std::sync::Arc<Signs>,
    dropped: Vec<Vec<std::path::PathBuf>>,
}

/// How far the window and whoever plays the user are.
#[derive(Default)]
struct Signs {
    has_entered: std::sync::atomic::AtomicBool,
    is_dragging: std::sync::atomic::AtomicBool,
    is_held: std::sync::atomic::AtomicBool,
    is_let_go: std::sync::atomic::AtomicBool,
}

/// Presses, moves until the window has seen the drag, and lets go.
fn drag_script(
    mut client: Client,
    pointer: u32,
    signs: &Signs,
    stopped: &std::sync::atomic::AtomicBool,
) {
    use std::sync::atomic::Ordering::SeqCst;
    let frame = |client: &mut Client| {
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(20));
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut at = 640;
    let mut to_center = |client: &mut Client| {
        // Another place each time, or it is no motion.
        at = 1280 - at + 1;
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::MOTION_ABSOLUTE,
            [now(), at, 512, 1280, 1024].map(Arg::Uint),
        );
        frame(client);
    };
    while !signs.has_entered.load(SeqCst) {
        assert!(Instant::now() < deadline, "the pointer never came in");
        to_center(&mut client);
    }
    let press = |client: &mut Client, state| {
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::BUTTON,
            [now(), BTN_LEFT, state].map(Arg::Uint),
        );
        frame(client);
    };
    press(&mut client, 1);
    while !signs.is_dragging.load(SeqCst) {
        assert!(Instant::now() < deadline, "the button was not pressed");
        std::thread::sleep(Duration::from_millis(5));
    }
    while !signs.is_held.load(SeqCst) {
        assert!(Instant::now() < deadline, "the drag never came in");
        to_center(&mut client);
    }
    // The drag goes on, whether the window takes it or not.
    for _ in 0..3 {
        to_center(&mut client);
    }
    signs.is_let_go.store(true, SeqCst);
    press(&mut client, 0);
    wait_stopped(stopped);
}

impl Handler for Dragging {
    fn event(&mut self, cx: &mut Context, event: Event) {
        use std::sync::atomic::Ordering::SeqCst;
        assert_ne!(event, Event::Wake, "the test hung");
        match event {
            Event::Resized { .. } if !self.shown => {
                self.shown = true;
                watchdog(cx);
                cx.take_files(self.takes);
                cx.set_visible(true);
                present_solid(cx, 0);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if !self.started => {
                self.started = true;
                let mut client = Client::connect();
                let manager = client.bind(&ZWLR_VIRTUAL_POINTER_MANAGER_V1, 2);
                let seat = client.seat;
                let pointer = client.conn.request(
                    manager,
                    zwlr_virtual_pointer_manager_v1::CREATE_VIRTUAL_POINTER,
                    [Arg::Object(seat), Arg::New],
                );
                client.roundtrip();
                let inner = inner(cx);
                inner.roundtrip().expect("roundtrip");
                inner.roundtrip().expect("roundtrip");
                let signs = std::sync::Arc::clone(&self.signs);
                let play = move |stopped: &_| drag_script(client, pointer, &signs, stopped);
                self.script = Some(Script::start(play));
            }
            Event::PointerButton { pressed: true, .. } => {
                let inner = inner(cx);
                let manager = inner.globals.get().data_device_manager;
                let device = inner.clipboard.borrow().device;
                let create = wl_data_device_manager::CREATE_DATA_SOURCE;
                self.source = inner.request(manager, create, [Arg::New]);
                let kind = [Arg::Str(Some(self.kind))];
                inner.request(self.source, wl_data_source::OFFER, kind);
                let copy = [Arg::Uint(wl_data_device_manager::DND_ACTION_COPY)];
                inner.request(self.source, wl_data_source::SET_ACTIONS, copy);
                let list = "file:///ev/a%20b.txt\r\nfile:///ev/c\r\n";
                let source = (self.source, std::sync::Arc::from(list));
                inner.clipboard.borrow_mut().replaced.push(source);
                let serial = inner.input_serial.get();
                let args = [
                    Arg::Object(self.source),
                    Arg::Object(inner.surface),
                    Arg::Object(0),
                    Arg::Uint(serial),
                ];
                inner.request(device, wl_data_device::START_DRAG, args);
                self.signs.is_dragging.store(true, SeqCst);
                cx.request_redraw();
            }
            Event::PointerMoved { .. } => self.signs.has_entered.store(true, SeqCst),
            Event::FilesDropped(files) => {
                self.dropped.push(files);
                let inner = inner(cx);
                // The compositor has nothing to complain about, and tells the source that it is
                // done.
                inner.roundtrip().expect("roundtrip");
                assert!(inner.clipboard.borrow().is_finished);
                cx.exit();
            }
            Event::RedrawRequested { .. } if self.source != 0 => {
                let (is_over, is_held) = {
                    let inner = inner(cx);
                    let clipboard = inner.clipboard.borrow();
                    (clipboard.replaced.is_empty(), clipboard.drag.is_some())
                };
                if is_over {
                    // The compositor cancels what nobody takes, but not before it is let go.
                    assert!(self.signs.is_let_go.load(SeqCst));
                    assert!(!inner(cx).clipboard.borrow().is_finished);
                    cx.exit();
                    return;
                }
                if is_held && !self.signs.is_held.load(SeqCst) {
                    cx.take_files(self.takes_then);
                    self.signs.is_held.store(true, SeqCst);
                }
                cx.request_redraw();
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_files_are_dropped_on_the_window() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let run = |takes, takes_then, kind| {
        let dragging = Dragging {
            takes,
            takes_then,
            kind,
            ..Dragging::default()
        };
        run(WindowOptions::default(), dragging)
            .expect("run")
            .dropped
    };
    let files = ["/ev/a b.txt", "/ev/c"].map(std::path::PathBuf::from);
    for (takes, takes_then) in [(true, true), (false, true), (true, false), (false, false)] {
        let expected: &[_] = if takes_then { &[files.to_vec()] } else { &[] };
        assert_eq!(run(takes, takes_then, "text/uri-list"), expected, "{takes}");
    }
    assert!(run(true, true, "text/plain").is_empty());
}

/// Whether sway gives the pointer to a window's margin, outside its geometry: since 1.10.
fn sway_reaches_margins() -> bool {
    let output = std::process::Command::new("swaymsg")
        .args(["-t", "get_version", "-r"])
        .output()
        .expect("swaymsg");
    let text = String::from_utf8_lossy(&output.stdout);
    let number = |key: &str| -> u32 {
        let rest = text.split_once(key).map_or("", |(_, rest)| rest);
        let digits = rest.trim_start_matches(|c: char| !c.is_ascii_digit());
        let end = digits.find(|c: char| !c.is_ascii_digit());
        digits[..end.unwrap_or(digits.len())]
            .parse()
            .expect("sway's version")
    };
    (number("\"major\""), number("\"minor\"")) >= (1, 10)
}

/// The window draws its own title bar where the compositor draws none, as on GNOME: sway
/// plays such a compositor here, its decoration manager ignored.
#[derive(Default)]
struct Decorated {
    script: Option<Script>,
    events: Vec<Event>,
    frames: u32,
    started: bool,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    capture: Option<(u32, u32, Vec<u32>)>,
}

/// From a thread, once the pointer came in: drags the window by its bar, resizes it by
/// `grow` from its bottom right corner, then clicks close. Sway has no maximizing, so that is not tried here.
/// `window` is the window's top left on screen, `size` its logical size.
fn decoration_script(
    mut client: Client,
    pointer: u32,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    window: (f64, f64),
    size: (f64, f64),
    grow: (f64, f64),
    stopped: &std::sync::atomic::AtomicBool,
) {
    let by = |client: &mut Client, (dx, dy): (f64, f64)| {
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::MOTION,
            [Arg::Uint(now()), Arg::Fixed(dx), Arg::Fixed(dy)],
        );
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(50));
    };
    let button = |client: &mut Client, state: u32| {
        client.conn.request(
            pointer,
            zwlr_virtual_pointer_v1::BUTTON,
            [Arg::Uint(now()), Arg::Uint(BTN_LEFT), Arg::Uint(state)],
        );
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(50));
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the pointer never came in");
        let center = [
            Arg::Uint(now()),
            Arg::Uint(640),
            Arg::Uint(512),
            Arg::Uint(1280),
            Arg::Uint(1024),
        ];
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::MOTION_ABSOLUTE, center);
        client
            .conn
            .request(pointer, zwlr_virtual_pointer_v1::FRAME, []);
        by(&mut client, (1.0, 1.0));
    }
    let mut at = (641.0, 513.0);
    let mut to = |client: &mut Client, target: (f64, f64)| {
        by(client, (target.0 - at.0, target.1 - at.1));
        at = target;
    };
    let title = f64::from(super::decor::TITLE);
    // Close, pressed but let go over the window: nothing.
    to(
        &mut client,
        (window.0 + size.0 - 20.0, window.1 - title / 2.0),
    );
    button(&mut client, 1);
    to(&mut client, (window.0 + size.0 - 20.0, window.1 + 100.0));
    button(&mut client, 0);
    // The bar, away from its buttons: dragged by (30, 20).
    to(&mut client, (window.0 + 100.0, window.1 - title / 2.0));
    button(&mut client, 1);
    to(
        &mut client,
        (window.0 + 130.0, window.1 - title / 2.0 + 20.0),
    );
    button(&mut client, 0);
    let window = (window.0 + 30.0, window.1 + 20.0);
    if grow != (0.0, 0.0) {
        // Just outside the bottom right corner.
        let corner = (window.0 + size.0 + 4.0, window.1 + size.1 + 4.0);
        to(&mut client, corner);
        button(&mut client, 1);
        to(&mut client, (corner.0 + grow.0, corner.1 + grow.1));
        button(&mut client, 0);
    }
    // Close, the rightmost button.
    to(
        &mut client,
        (window.0 + size.0 + grow.0 - 20.0, window.1 - title / 2.0),
    );
    // The window may take a moment to draw its new size: clicked until it closes.
    let mut step = 1.0;
    while !stopped.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
        by(&mut client, (step, 0.0));
        step = -step;
        button(&mut client, 1);
        button(&mut client, 0);
    }
}

impl Handler for Decorated {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung: {:?}", self.events);
        match event {
            Event::Resized { .. } if self.frames == 0 => {
                self.events.push(event);
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.frames == 0 => {
                self.frames = 1;
                cx.set_visible(true);
                present_solid(cx, FIRST);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if !self.started => {
                self.started = true;
                let mut client = Client::connect();
                // Sway shows a new floating window a frame or two after its first commit.
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let capture = client.capture();
                    let shown = capture.2.contains(&FIRST);
                    self.capture = Some(capture);
                    if shown || Instant::now() > deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let manager = client.bind(&ZWLR_VIRTUAL_POINTER_MANAGER_V1, 2);
                let seat = client.seat;
                let pointer = client.conn.request(
                    manager,
                    zwlr_virtual_pointer_manager_v1::CREATE_VIRTUAL_POINTER,
                    [Arg::Object(seat), Arg::New],
                );
                client.roundtrip();
                let inner = inner(cx);
                inner.roundtrip().expect("roundtrip");
                inner.roundtrip().expect("roundtrip");
                // Where the pointer comes in, in screen coordinates: the window's top left is
                // where its color starts on screen.
                let (w, _, pixels) = self.capture.as_ref().expect("captured");
                let first = pixels
                    .iter()
                    .position(|&p| p == FIRST)
                    .expect("the window on screen");
                let (left, top) = ((first as u32 % w) as f64, (first as u32 / w) as f64);
                let (width, height) = cx.size();
                let size = (f64::from(width), f64::from(height));
                let entered = std::sync::Arc::clone(&self.entered);
                let grow = if sway_reaches_margins() {
                    (50.0, 40.0)
                } else {
                    (0.0, 0.0)
                };
                self.script = Some(Script::start(move |stopped| {
                    decoration_script(client, pointer, entered, (left, top), size, grow, stopped);
                }));
            }
            Event::RedrawRequested { .. } => present_solid(cx, FIRST),
            Event::PointerMoved { .. } => self
                .entered
                .store(true, std::sync::atomic::Ordering::SeqCst),
            Event::Resized { .. } => {
                self.events.push(event);
                cx.request_redraw();
            }
            Event::CloseRequested => {
                self.events.push(event);
                cx.exit();
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_the_window_draws_its_own_title_bar() {
    let Some(_compositor) = compositor() else {
        return;
    };
    super::decor::IGNORE_DECORATION_MANAGER.set(true);
    let decorated = run(WindowOptions::default(), Decorated::default());
    super::decor::IGNORE_DECORATION_MANAGER.set(false);
    let decorated = decorated.expect("run");
    // The bar: the window's width of its color right above the window.
    let (w, _, pixels) = decorated.capture.as_ref().expect("captured");
    let first = pixels
        .iter()
        .position(|&p| p == FIRST)
        .expect("the window on screen");
    let above = first - 10 * *w as usize;
    assert_eq!(
        pixels[above],
        super::decor::LIGHT.active,
        "the bar above the window"
    );
    let mut expected = vec![Event::Resized {
        width: 1024,
        height: 720,
    }];
    if sway_reaches_margins() {
        expected.push(Event::Resized {
            width: 1074,
            height: 760,
        });
    }
    expected.push(Event::CloseRequested);
    assert_eq!(decorated.events, expected);
}

/// Runs `swaymsg` with these arguments.
fn swaymsg(args: &[&str]) {
    let status = std::process::Command::new("swaymsg")
        .args(args)
        .stdout(std::process::Stdio::null())
        .status();
    assert!(status.is_ok_and(|s| s.success()), "swaymsg {args:?}");
}

/// Puts the output's scale back however the test ends.
struct ScaleGuard;

impl Drop for ScaleGuard {
    fn drop(&mut self) {
        swaymsg(&["output", "HEADLESS-1", "scale", "1"]);
    }
}

const SCALED: u32 = 0x0065_4321;

#[derive(Default)]
struct Rescaled {
    events: Vec<Event>,
    frames: u32,
    rescaled: bool,
    pixels: Option<usize>,
}

impl Handler for Rescaled {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung: {:?}", self.events);
        match event {
            Event::Resized { .. } if self.frames == 0 => {
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.frames == 0 => {
                self.frames = 1;
                cx.set_visible(true);
                present_solid(cx, 0);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.frames == 1 => {
                self.frames = 2;
                swaymsg(&["output", "HEADLESS-1", "scale", "1.5"]);
            }
            Event::ScaleFactorChanged { .. } | Event::Resized { .. } if self.frames == 2 => {
                self.events.push(event);
                self.rescaled = true;
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.rescaled && self.pixels.is_none() => {
                present_solid(cx, SCALED);
                self.pixels = Some(0);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } if self.pixels == Some(0) => {
                // Every physical pixel of the window, once, and nothing stretched around them.
                let (w, h) = cx.size();
                let mut client = Client::connect();
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let count = client.capture().2.iter().filter(|&&p| p == SCALED).count();
                    self.pixels = Some(count);
                    if count == (w * h) as usize || Instant::now() > deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                cx.exit();
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_fractional_scales_draw_every_pixel() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let _scale = ScaleGuard;
    let options = WindowOptions {
        size: (400, 300),
        min_size: None,
        ..WindowOptions::default()
    };
    let rescaled = run(options, Rescaled::default()).expect("run");
    assert_eq!(
        rescaled.events,
        [
            Event::ScaleFactorChanged { scale: 1.5 },
            Event::Resized {
                width: 600,
                height: 450
            }
        ]
    );
    assert_eq!(rescaled.pixels, Some(600 * 450));
}

/// Shown, hidden and shown again, each time with a frame. Runs on any compositor: CI runs it on
/// Weston too, which has no decoration manager, cursor shapes or wlroots protocols.
#[derive(Default)]
struct Toggling {
    frames: u32,
}

impl Handler for Toggling {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(
            event,
            Event::Wake,
            "the test hung after {} frames",
            self.frames
        );
        match event {
            Event::Resized { .. } if self.frames == 0 => {
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => {
                self.frames += 1;
                match self.frames {
                    1 | 3 => {
                        cx.set_visible(true);
                        present_solid(cx, FIRST);
                        cx.request_redraw();
                    }
                    2 => {
                        cx.set_visible(false);
                        cx.request_redraw();
                    }
                    _ => cx.exit(),
                }
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_any_compositor_shows_hides_and_shows_again() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let toggled = run(WindowOptions::default(), Toggling::default()).expect("run");
    assert_eq!(toggled.frames, 4);
}

/// Makes the compositor end the connection.
struct Offending;

impl Handler for Offending {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung");
        if let Event::Resized { .. } = event {
            watchdog(cx);
            let inner = inner(cx);
            // A buffer scale of 0 is wl_surface's invalid_scale error, 0.
            inner.request(inner.surface, wl_surface::SET_BUFFER_SCALE, [Arg::Int(0)]);
        }
    }
}

#[test]
fn wayland_any_compositor_ending_the_connection_is_an_error() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let error = run(WindowOptions::default(), Offending).err();
    let expected = Error::Os {
        call: "wayland: protocol error",
        code: wl_surface::ERROR_INVALID_SCALE,
    };
    assert_eq!(error, Some(expected));
    // The thread can run another window.
    run(WindowOptions::default(), Startup::default()).expect("run");
}

/// Wakes itself over and over, and wants a frame.
#[derive(Default)]
struct Waking {
    wakes: u32,
}

impl Handler for Waking {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } => {
                cx.proxy().wake();
            }
            Event::Wake => {
                self.wakes += 1;
                assert!(self.wakes < 1000, "wakes hold the frame back");
                cx.request_redraw();
                cx.proxy().wake();
            }
            Event::RedrawRequested { .. } if self.wakes > 0 => cx.exit(),
            _ => {}
        }
    }
}

#[test]
fn wayland_any_compositor_wakes_do_not_hold_frames_back() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let waking = run(WindowOptions::default(), Waking::default()).expect("run");
    assert!(waking.wakes > 0);
}

/// Puts the first workspace back however the test ends.
struct WorkspaceGuard;

impl Drop for WorkspaceGuard {
    fn drop(&mut self) {
        swaymsg(&["workspace", "1"]);
    }
}

/// Animates on a workspace that is not on screen.
#[derive(Default)]
struct Unseen {
    frames: Vec<Instant>,
}

impl Handler for Unseen {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(
            event,
            Event::Wake,
            "the test hung after {} frames",
            self.frames.len()
        );
        match event {
            Event::Resized { .. } if self.frames.is_empty() => {
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => {
                self.frames.push(Instant::now());
                match self.frames.len() {
                    1 => cx.set_visible(true),
                    2 => swaymsg(&["workspace", "2"]),
                    6 => return cx.exit(),
                    _ => {}
                }
                present_solid(cx, FIRST);
                cx.request_redraw();
            }
            _ => {}
        }
    }
}

/// The compositor calls no frames for a window nobody sees, but an app that paces its work by
/// its frames must go on.
#[test]
fn wayland_windows_out_of_sight_get_slow_frames() {
    let Some(_compositor) = compositor() else {
        return;
    };
    swaymsg(&["workspace", "1"]);
    let _workspace = WorkspaceGuard;
    let unseen = run(WindowOptions::default(), Unseen::default()).expect("run");
    // The third frame's callback may still have come for the switch itself.
    for pair in unseen.frames[2..].windows(2) {
        let gap = pair[1] - pair[0];
        assert!(gap >= super::UNSEEN_FRAME / 2, "{gap:?}");
    }
}

/// Hidden again before the compositor configured it: never appears.
#[derive(Default)]
struct HiddenEarly {
    frames: u32,
    mapped: Option<bool>,
}

impl Handler for HiddenEarly {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung");
        match event {
            Event::Resized { .. } if self.frames == 0 => {
                watchdog(cx);
                cx.request_redraw();
            }
            Event::RedrawRequested { .. } => {
                self.frames += 1;
                if self.frames == 1 {
                    cx.set_visible(true);
                    present_solid(cx, 0);
                    // Hiding makes the role again, not configured yet.
                    cx.set_visible(false);
                    cx.set_visible(true);
                    present_solid(cx, 0);
                    cx.set_visible(false);
                    cx.request_redraw();
                } else {
                    let inner = inner(cx);
                    for _ in 0..3 {
                        inner.roundtrip().expect("roundtrip");
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    assert!(inner.configured.get());
                    self.mapped = Some(inner.mapped.get());
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_any_compositor_keeps_a_hidden_window_hidden() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let hidden = run(WindowOptions::default(), HiddenEarly::default()).expect("run");
    assert_eq!(hidden.mapped, Some(false));
}

#[test]
fn wayland_startup_on_a_scaled_output_reports_once() {
    let Some(_compositor) = compositor() else {
        return;
    };
    let _scale = ScaleGuard;
    swaymsg(&["output", "HEADLESS-1", "scale", "2"]);
    let options = WindowOptions {
        size: (400, 300),
        ..WindowOptions::default()
    };
    let startup = run(options, Startup::default()).expect("run");
    assert_eq!(
        startup.events,
        [
            Event::ScaleFactorChanged { scale: 2.0 },
            Event::Resized {
                width: 800,
                height: 600
            }
        ]
    );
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
fn wayland_the_desktop_s_color_scheme_is_followed() {
    let Some(_compositor) = compositor() else {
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

thread_local! {
    /// Whether a window asked to come to the front.
    pub(super) static ACTIVATED: Cell<bool> = const { Cell::new(false) };
}

#[test]
fn wayland_the_user_comes_back_by_a_notice() {
    let Some(_compositor) = compositor() else {
        return;
    };
    // The compositor does not know these, and the second one is too long to be sent.
    for (token, is_sent) in [("x".to_owned(), true), ("x".repeat(5000), false)] {
        ACTIVATED.set(false);
        let Some(desktop) = notices::tests::Desktop::start(token) else {
            return;
        };
        let options = WindowOptions {
            title: "Duydaş".to_owned(),
            ..WindowOptions::default()
        };
        run(options, notices::tests::Noticed::default()).expect("run");
        assert_eq!(ACTIVATED.get(), is_sent);
        desktop.end();
    }
}

/// What a touch screen says is played to the window: neither sway nor Weston takes a virtual one.
#[derive(Default)]
struct Fingers {
    shown: bool,
    events: Vec<Event>,
}

impl Handler for Fingers {
    fn event(&mut self, cx: &mut Context, event: Event) {
        assert_ne!(event, Event::Wake, "the test hung: {:?}", self.events);
        match event {
            Event::Resized { .. } if !self.shown => {
                self.shown = true;
                watchdog(cx);
                let inner = inner(cx);
                let ours = inner.surface;
                let fixed = |v: i32| Value::Fixed(v * 256);
                inner.touch.borrow_mut().id = 77;
                let say = |opcode, args| {
                    inner.touch_event(&wire::Event {
                        object: 77,
                        interface: &WL_TOUCH,
                        opcode,
                        args,
                    });
                };
                let down = |serial, surface, id, x, y| {
                    let (serial, id) = (Value::Uint(serial), Value::Int(id));
                    let surface = Value::Object(surface);
                    let args = vec![serial, Value::Uint(100), surface, id, fixed(x), fixed(y)];
                    say(wl_touch::event::DOWN, args);
                };
                let motion = |id, x, y| {
                    let args = vec![Value::Uint(200), Value::Int(id), fixed(x), fixed(y)];
                    say(wl_touch::event::MOTION, args);
                };
                let up = |id| {
                    let args = vec![Value::Uint(0), Value::Uint(300), Value::Int(id)];
                    say(wl_touch::event::UP, args);
                };
                // On something that is not ours.
                down(1, ours + 1000, 3, 1, 1);
                motion(3, 2, 2);
                up(3);
                let serial = inner.input_serial.get();
                assert_ne!(serial, 1);
                down(5, ours, 0, 10, 20);
                assert_eq!(inner.input_serial.get(), 5);
                down(6, ours, 1, 90, 90);
                motion(1, 91, 91);
                motion(0, 12, 34);
                up(1);
                up(0);
                motion(0, 1, 1);
                down(7, ours, 0, 40, 40);
                say(wl_touch::event::CANCEL, Vec::new());
                up(0);
                inner.touch.borrow_mut().id = 0;
            }
            Event::Touch { phase, .. } => {
                self.events.push(event);
                if phase == TouchPhase::Cancelled {
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn wayland_tells_of_the_first_finger() {
    use TouchPhase::{Cancelled, Down, Moved, Up};

    let Some(_compositor) = compositor() else {
        return;
    };
    let fingers = run(WindowOptions::default(), Fingers::default()).expect("run");
    let touch = |phase, x, y, time| Event::Touch { phase, x, y, time };
    assert_eq!(
        fingers.events,
        [
            touch(Down, 10, 20, 100),
            touch(Moved, 12, 34, 200),
            touch(Up, 12, 34, 300),
            touch(Down, 40, 40, 100),
            touch(Cancelled, 40, 40, 0),
        ]
    );
}
