//! A native window, its event loop, input, IME, clipboard and frame presentation.
//!
//! Duydaş is a single-window app, so this module manages exactly one window per thread. The
//! loop blocks in the OS until something happens: an idle window costs no CPU and no wakeups.
//!
//! Frames are CPU-rendered BGRX pixel buffers (`0x00RRGGBB` per pixel). [`Context::present`]
//! copies only the damaged rectangles to the screen.
//!
//! Coordinates and sizes are physical pixels; divide by [`Context::scale_factor`] for logical
//! units.
//!
//! ```no_run
//! use duydas_sys::window::{self, Context, Event, Handler, WindowOptions};
//!
//! struct App;
//!
//! impl Handler for App {
//!     fn event(&mut self, cx: &mut Context, event: Event) {
//!         if let Event::CloseRequested = event {
//!             cx.exit();
//!         }
//!     }
//! }
//!
//! let options = WindowOptions {
//!     title: "Duydaş".to_owned(),
//!     visible: true,
//!     ..WindowOptions::default()
//! };
//! window::run(options, App).expect("window");
//! ```

use std::fmt;
use std::marker::PhantomData;
use std::path::PathBuf;

use crate::access;

#[cfg(windows)]
#[path = "win32/mod.rs"]
mod imp;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
mod atspi;

#[cfg(target_os = "linux")]
mod chooser;

#[cfg(target_os = "linux")]
mod notices;

#[cfg(target_os = "linux")]
mod portal;

#[cfg(target_os = "linux")]
mod wayland;

#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "linux")]
pub(crate) use x11::keyboard::Keyboard as X11Keyboard;

#[cfg(target_os = "macos")]
#[path = "cocoa/mod.rs"]
mod imp;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[path = "unsupported.rs"]
mod imp;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod damage;

/// A square picture for the window, such as in the taskbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    /// How many pixels it has a side.
    pub side: u32,
    /// Its pixels as `0xAARRGGBB`, row by row from the top. The colors are not multiplied by alpha.
    pub pixels: Vec<u32>,
}

impl IconImage {
    /// Whether it has as many pixels as it says, and any.
    #[cfg_attr(target_os = "macos", expect(dead_code))]
    fn is_whole(&self) -> bool {
        let count = u64::from(self.side) * u64::from(self.side);
        self.side > 0 && self.pixels.len() as u64 == count
    }
}

/// How the window starts.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowOptions {
    /// Title bar text.
    pub title: String,
    /// Initial client size in logical pixels (clamped to what the OS supports).
    pub size: (u32, u32),
    /// Smallest client size the user can resize to, in logical pixels.
    pub min_size: Option<(u32, u32)>,
    /// Show the window at once. To never show an unpainted window, start hidden and, on the
    /// first [`Event::RedrawRequested`], call [`Context::set_visible`] and then
    /// [`Context::present`] in the same event: the window appears with that frame.
    pub visible: bool,
    /// Ask the OS for a dark title bar; see [`Context::set_dark_title_bar`].
    pub dark_title_bar: bool,
    /// The same picture in the sizes that the system may want, for wherever it shows the window. With
    /// none, or on macOS and Wayland, where that is up to how the app is installed, it has its own.
    pub icon: Vec<IconImage>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: String::new(),
            size: (1024, 720),
            min_size: Some((480, 360)),
            visible: false,
            dark_title_bar: false,
            icon: Vec::new(),
        }
    }
}

/// Receives events on the window's thread.
pub trait Handler {
    /// Handles one event. Calls on `cx` that make the OS send messages synchronously (resizing,
    /// for example) queue the resulting events; they arrive after this call returns, never
    /// re-entrantly.
    fn event(&mut self, cx: &mut Context, event: Event);
}

/// Sets what holds for the whole process, which [`run`] otherwise does itself. A program that starts
/// threads before it opens the window calls this first: on Linux it sets the locale, and nobody may
/// use that meanwhile.
pub fn prepare() {
    #[cfg(target_os = "linux")]
    x11::set_locale();
}

/// Runs the window until [`Context::exit`] is called, then returns the handler.
///
/// # Errors
/// [`Error::AlreadyRunning`] if this thread already runs a window, [`Error::NotMainThread`] on
/// macOS outside the main thread, [`Error::Unsupported`] on platforms without a backend yet, or
/// [`Error::Os`] if the OS refuses to create the window.
///
/// # Panics
/// A panic in the handler closes the window and is resumed from this function, so it reaches the
/// caller (or a test harness) with its original message.
pub fn run<H: Handler + 'static>(options: WindowOptions, handler: H) -> Result<H, Error> {
    imp::run(&options, handler)
}

/// Access to the window from inside [`Handler::event`].
#[derive(Debug)]
pub struct Context {
    imp: imp::Context,
    /// The window belongs to one thread.
    _not_send: PhantomData<*const ()>,
}

impl Context {
    #[cfg_attr(
        not(any(windows, target_os = "linux", target_os = "macos")),
        allow(dead_code, reason = "no backend constructs a Context")
    )]
    pub(crate) fn new(imp: imp::Context) -> Self {
        Self {
            imp,
            _not_send: PhantomData,
        }
    }

    /// Client area size in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        self.imp.size()
    }

    /// Physical pixels per logical pixel (1.0 at 96 DPI).
    pub fn scale_factor(&self) -> f32 {
        self.imp.scale_factor()
    }

    /// Asks for an [`Event::RedrawRequested`]. Requests made before the OS gets around to
    /// painting merge into one, with each other and with the system's own requests.
    pub fn request_redraw(&mut self) {
        self.imp.request_redraw();
    }

    /// Copies the damaged rectangles of `frame` to the window. Rectangles are clipped to the
    /// frame; an empty list presents nothing.
    ///
    /// # Errors
    /// [`Error::Os`] if the OS rejects the copy (for example while the session is locked).
    pub fn present(&mut self, frame: Frame<'_>, damage: &[Rect]) -> Result<(), Error> {
        self.imp.present(frame, damage)
    }

    /// Shows or hides the window.
    pub fn set_visible(&mut self, visible: bool) {
        self.imp.set_visible(visible);
    }

    /// Sets the title bar text.
    pub fn set_title(&mut self, title: &str) {
        self.imp.set_title(title);
    }

    /// Asks the OS for a dark title bar, or a light one. Not every system follows.
    pub fn set_dark_title_bar(&mut self, dark: bool) {
        self.imp.set_dark_title_bar(dark);
    }

    /// Sets the mouse cursor shown over the client area.
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.imp.set_cursor(cursor);
    }

    /// Enables or disables input methods, e.g. off while no text field has focus.
    ///
    /// Disabling during a composition confirms it, so the user's text is kept: its
    /// [`ImeEvent::Commit`] and [`ImeEvent::End`] arrive after the current event. Route them to
    /// the editor that was composing, which may no longer have focus.
    pub fn set_ime_allowed(&mut self, allowed: bool) {
        self.imp.set_ime_allowed(allowed);
    }

    /// Says whether what is typed now is a secret, such as a password. While it is, and the window
    /// has the focus, macOS keeps other programs from reading the keys. The other systems have
    /// nothing like it.
    pub fn set_secret_input(&mut self, secret: bool) {
        #[cfg(target_os = "macos")]
        self.imp.set_secret_input(secret);
        #[cfg(not(target_os = "macos"))]
        let _ = secret;
    }

    /// Tells the input method where the text cursor is, so its candidate window opens next to
    /// it instead of covering it.
    pub fn set_ime_cursor_area(&mut self, area: Rect) {
        self.imp.set_ime_cursor_area(area);
    }

    /// The clipboard's text, if it holds any.
    pub fn clipboard_text(&mut self) -> Option<String> {
        self.imp.clipboard_text()
    }

    /// Replaces the clipboard's contents with `text`.
    ///
    /// # Errors
    /// [`Error::Os`] if the clipboard stays locked by another program or memory runs out.
    pub fn set_clipboard_text(&mut self, text: &str) -> Result<(), Error> {
        self.imp.set_clipboard_text(text)
    }

    /// Has the user choose files in the system's dialog, which has this title where the system shows
    /// one. The window goes on meanwhile, and [`Event::FilesChosen`] says what came of it. While
    /// such a dialog is open, this does nothing.
    pub fn choose_files(&mut self, title: &str) {
        self.imp.choose_files(title);
    }

    /// Whether the user can drop files on the window, for which [`Event::FilesDropped`] comes. At
    /// first they cannot.
    pub fn take_files(&mut self, take: bool) {
        self.imp.take_files(take);
    }

    /// Tells the user something outside of the window, in place of what it told them before. `None`
    /// takes that back, and so does the window's end.
    ///
    /// Windows and Linux show a notification, if the user lets them. macOS shows the count at the
    /// app's icon, which it also moves once unless the notice is quiet.
    pub fn notify(&mut self, notice: Option<&Notice>) {
        self.imp.notify(notice);
    }

    /// Gives assistive technology the window as it is now, once it asked for it with
    /// [`access::Event::Activated`].
    pub fn set_access_tree(&mut self, tree: access::Tree) {
        self.imp.set_access_tree(tree);
    }

    /// Has a screen reader say `text`, after what it is saying: something happened that keyboard
    /// focus does not show.
    pub fn announce(&mut self, text: &str) {
        self.imp.announce(text);
    }

    /// A handle other threads can use to wake the loop.
    pub fn proxy(&self) -> Proxy {
        Proxy {
            imp: self.imp.proxy(),
        }
    }

    /// Closes the window and makes [`run`] return. No further events are delivered.
    pub fn exit(&mut self) {
        self.imp.exit();
    }

    #[cfg(all(test, any(windows, target_os = "linux")))]
    pub(crate) fn imp(&self) -> &imp::Context {
        &self.imp
    }
}

/// Wakes the event loop from any thread.
#[derive(Debug, Clone)]
pub struct Proxy {
    imp: imp::Proxy,
}

impl Proxy {
    /// Delivers an [`Event::Wake`]. Wakes sent before the loop handles the first one merge
    /// into one event. Returns false once the window is gone; a wake that races with the
    /// window closing may be accepted and then dropped.
    pub fn wake(&self) -> bool {
        self.imp.wake()
    }
}

/// A frame to present: `width * height` pixels, row-major, top row first, `0x00RRGGBB`.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pixels: &'a [u32],
    width: u32,
    height: u32,
}

impl<'a> Frame<'a> {
    /// Wraps a pixel buffer, or `None` if it holds fewer than `width * height` pixels or a
    /// dimension does not fit the OS's signed 32-bit coordinates.
    pub fn new(pixels: &'a [u32], width: u32, height: u32) -> Option<Self> {
        let fits = i32::try_from(width).is_ok() && i32::try_from(height).is_ok();
        let needed = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        (fits && pixels.len() >= needed).then_some(Self {
            pixels,
            width,
            height,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels, at least `width * height` of them.
    pub fn pixels(&self) -> &'a [u32] {
        self.pixels
    }
}

/// A rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl Rect {
    /// The part of this rectangle inside `0..width` × `0..height`, if any.
    pub fn clip(self, width: u32, height: u32) -> Option<Rect> {
        let x0 = i64::from(self.x).max(0);
        let y0 = i64::from(self.y).max(0);
        let x1 = (i64::from(self.x) + i64::from(self.width)).min(i64::from(width));
        let y1 = (i64::from(self.y) + i64::from(self.height)).min(i64::from(height));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        // All four values lie in 0..=u32::MAX after clamping to the frame.
        Some(Rect {
            x: i32::try_from(x0).ok()?,
            y: i32::try_from(y0).ok()?,
            width: u32::try_from(x1 - x0).ok()?,
            height: u32::try_from(y1 - y0).ok()?,
        })
    }
}

/// Something that happened to the window.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The client area changed size (physical pixels). Also sent once at start.
    Resized {
        /// New width.
        width: u32,
        /// New height.
        height: u32,
    },
    /// The window moved to a display with a different scale. Also sent once at start.
    ScaleFactorChanged {
        /// Physical pixels per logical pixel.
        scale: f32,
    },
    /// Draw a frame and present what changed since the last one.
    RedrawRequested {
        /// The bounding box of the part of the window whose pixels the system dropped or never
        /// had: the window is hidden, or was shown, grew, was restored or came back on screen.
        /// Present it too, even if nothing in it changed. None when only
        /// [`Context::request_redraw`] asked for the frame of a visible window.
        exposed: Option<Rect>,
    },
    /// The user asked to close the window. Call [`Context::exit`] to close it.
    CloseRequested,
    /// The window gained (true) or lost keyboard focus.
    Focused(bool),
    /// A key went down or up.
    Key(KeyEvent),
    /// A character was typed (after keyboard layout and dead keys; control characters are
    /// excluded, see [`Event::Key`] for those keys). Input-method text normally arrives as
    /// [`ImeEvent::Commit`]; input methods that type characters directly, without a
    /// composition, send it here.
    Char(char),
    /// The pointer moved inside the client area, or anywhere while a button is held.
    PointerMoved {
        /// Horizontal position.
        x: i32,
        /// Vertical position.
        y: i32,
    },
    /// The pointer left the client area.
    PointerLeft,
    /// A mouse button was pressed or released.
    PointerButton {
        /// Which button.
        button: PointerButton,
        /// Pressed (true) or released.
        pressed: bool,
        /// Horizontal position.
        x: i32,
        /// Vertical position.
        y: i32,
    },
    /// Another window or the system took the mouse while buttons were held. Treat every
    /// button as released and cancel the drag; this is not a click.
    PointerCaptureLost,
    /// A finger on a touch screen, which moves no pointer. Only the first one is told of: others that
    /// come while it is there are not.
    Touch {
        /// What it did.
        phase: TouchPhase,
        /// Horizontal position.
        x: i32,
        /// Vertical position.
        y: i32,
        /// When, in milliseconds since some moment. It starts again at 0 after 49 days.
        time: u32,
    },
    /// The wheel or touchpad scrolled, in notches: 1.0 is one wheel detent, fractions come
    /// from high-resolution devices. Positive `dy` means the wheel turned away from the user
    /// (scroll content up, toward the start); positive `dx` means right. How far a notch
    /// scrolls is the toolkit's decision.
    Wheel {
        /// Horizontal notches.
        dx: f32,
        /// Vertical notches.
        dy: f32,
        /// Horizontal pointer position. The wheel can scroll while the pointer is outside the
        /// client area, so it may lie outside the window.
        x: i32,
        /// Vertical pointer position.
        y: i32,
    },
    /// Input method activity.
    Ime(ImeEvent),
    /// [`Proxy::wake`] was called.
    Wake,
    /// Whether the user wants light or dark apps changed, or `None`: the system has no such
    /// preference. Also sent once the window starts, after its size, if there is one.
    ColorSchemeChanged(Option<ColorScheme>),
    /// Assistive technology asks for something.
    Access(access::Event),
    /// The files that the user chose after [`Context::choose_files`], which are none if they changed
    /// their mind. `None` if the system has no such dialog, or if it failed.
    FilesChosen(Option<Vec<PathBuf>>),
    /// The files that the user dropped on the window, at least one. They can also be folders.
    FilesDropped(Vec<PathBuf>),
    /// The user chose the notice of [`Context::notify`]. The window came to the front, as far as the
    /// system lets it.
    NoticeChosen,
}

/// What a finger does on a touch screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    /// It touched the screen.
    Down,
    /// It moved, also out of the window.
    Moved,
    /// It was lifted.
    Up,
    /// The system took it, such as for a gesture of its own: whatever it did was not meant.
    Cancelled,
}

/// What the user is told outside of the window, in the system's own way.
#[derive(Clone, PartialEq, Eq)]
pub struct Notice {
    /// Its first line.
    pub title: String,
    /// What is below that. It can be empty.
    pub text: String,
    /// How many things there are to look at, for systems that show a number.
    pub count: u32,
    /// Makes no sound, as far as the system lets the app say so.
    pub is_quiet: bool,
    /// Says what the one before said, but for how many things there are. Where the system would show
    /// all of it once more for that, it stays as it is.
    pub is_only_count: bool,
}

/// The notice that is told next. Only the newest one is, but it has what the user would miss of
/// those before.
#[derive(Debug, Default)]
pub struct NextNotice {
    next: Option<Option<Notice>>,
    /// One with a sound went before the user was told of it.
    owes_sound: bool,
}

impl NextNotice {
    /// `None` takes the one before back. Says whether another one was waiting already.
    pub fn put(&mut self, mut notice: Option<Notice>) -> bool {
        let before = self.next.as_ref();
        let has_sound = |it: &Option<Notice>| it.as_ref().is_some_and(|it| !it.is_quiet);
        self.owes_sound |= before.is_some_and(has_sound);
        if let Some(new) = &mut notice {
            let is_told = before.is_none_or(|it| it.as_ref().is_some_and(|it| it.is_only_count));
            new.is_only_count &= is_told;
            if !new.is_only_count {
                new.is_quiet &= !std::mem::take(&mut self.owes_sound);
            }
        }
        self.next.replace(notice).is_some()
    }

    /// The one to tell now, or `None` in it if the one before is to go.
    pub fn take(&mut self) -> Option<Option<Notice>> {
        self.next.take()
    }

    /// The one that was taken last was not told, and goes in front of one that came since.
    #[cfg(target_os = "linux")]
    fn put_back(&mut self, notice: Option<Notice>) {
        let since = self.next.replace(notice);
        if let Some(since) = since {
            self.put(since);
        }
    }
}

impl fmt::Debug for Notice {
    /// Without what it says, which is private.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notice")
            .field("count", &self.count)
            .field("is_quiet", &self.is_quiet)
            .finish_non_exhaustive()
    }
}

/// What the user set in the system for apps to look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorScheme {
    /// Dark text on a light background.
    Light,
    /// Light text on a dark background.
    Dark,
}

/// Input method (IME) events, e.g. Japanese kana-kanji conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImeEvent {
    /// A composition started.
    Start,
    /// The text being composed changed. Draw it inline at the text cursor, underlined; it is
    /// not part of the document yet.
    Preedit {
        /// The composition text.
        text: String,
        /// Caret position inside `text` as a byte offset, if the IME reports one.
        cursor: Option<usize>,
    },
    /// Text the user accepted; insert it.
    Commit(String),
    /// The composition ended; clear any preedit.
    End,
}

/// A key press or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    /// The key, according to the active keyboard layout.
    pub key: Key,
    /// Hardware scan code (extended keys have `0xE000` set), independent of layout.
    pub scancode: u16,
    /// Pressed (true) or released.
    pub pressed: bool,
    /// An auto-repeat of a key that is held down.
    pub repeat: bool,
    /// Modifier keys held at the time.
    pub modifiers: Modifiers,
}

/// A key, as the active keyboard layout names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Key {
    /// A letter or digit key as a lowercase ASCII character (`'k'` for Ctrl+K on any layout
    /// that has a K key). Use [`Event::Char`] for typed text.
    Character(char),
    /// Enter or numpad Enter.
    Enter,
    /// Tab.
    Tab,
    /// Space bar.
    Space,
    /// Backspace.
    Backspace,
    /// Escape.
    Escape,
    /// Delete.
    Delete,
    /// Insert.
    Insert,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
    /// Up arrow.
    ArrowUp,
    /// Down arrow.
    ArrowDown,
    /// Function key F1–F24.
    F(u8),
    /// Either Shift key.
    Shift,
    /// Either Control key.
    Control,
    /// Either Alt key.
    Alt,
    /// The Windows / Command / Super key.
    Logo,
    /// Caps Lock.
    CapsLock,
    /// The context menu key.
    ContextMenu,
    /// The input method consumed this key (it is composing). Never treat it as a shortcut or as
    /// Enter: the user is confirming a conversion, not sending a message.
    ImeProcess,
    /// Any other key, by its platform key code.
    Other(u32),
}

/// Modifier keys held during an event. On Windows, AltGr reports Control and Alt together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub control: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    /// Windows / Command / Super.
    pub logo: bool,
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PointerButton {
    /// Primary (usually left).
    Left,
    /// Secondary (usually right).
    Right,
    /// Wheel button.
    Middle,
    /// Browser "back" side button.
    Back,
    /// Browser "forward" side button.
    Forward,
}

/// Mouse cursor shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Cursor {
    /// The normal arrow.
    #[default]
    Default,
    /// Text selection I-beam.
    Text,
    /// Hand, for links and buttons.
    Pointer,
    /// Horizontal resize.
    ResizeHorizontal,
    /// Vertical resize.
    ResizeVertical,
    /// The action is not allowed.
    NotAllowed,
    /// Busy.
    Wait,
}

/// Why a window operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// This platform has no window backend yet.
    Unsupported,
    /// This thread already runs a window.
    AlreadyRunning,
    /// The system only allows windows on the process's main thread (macOS).
    NotMainThread,
    /// An OS call failed.
    Os {
        /// The failing function.
        call: &'static str,
        /// The OS error code (`GetLastError` on Windows).
        code: u32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported => f.write_str("no window backend for this platform yet"),
            Error::AlreadyRunning => f.write_str("this thread already runs a window"),
            Error::NotMainThread => f.write_str("windows need the process's main thread"),
            Error::Os { call, code } => write!(f, "{call} failed with OS error {code}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_check_their_size() {
        let pixels = vec![0_u32; 12];
        assert!(Frame::new(&pixels, 4, 3).is_some());
        assert!(Frame::new(&pixels, 4, 4).is_none());
        assert!(Frame::new(&pixels, u32::MAX, 0).is_none());
        assert!(Frame::new(&[], 0, 0).is_some());
    }

    #[test]
    fn rects_clip_to_the_frame() {
        let r = Rect {
            x: -5,
            y: 2,
            width: 10,
            height: 100,
        };
        assert_eq!(
            r.clip(8, 6),
            Some(Rect {
                x: 0,
                y: 2,
                width: 5,
                height: 4
            })
        );
        let outside = Rect {
            x: 9,
            y: 0,
            width: 3,
            height: 3,
        };
        assert_eq!(outside.clip(8, 6), None);
        let huge = Rect {
            x: i32::MAX,
            y: i32::MAX,
            width: u32::MAX,
            height: u32::MAX,
        };
        assert_eq!(huge.clip(8, 6), None);
    }
}
