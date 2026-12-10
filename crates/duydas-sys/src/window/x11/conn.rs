//! A display connection and the Xlib calls the backend makes on it, each wrapped in a safe
//! method. Every method takes plain values or Rust-owned memory, so callers stay in safe code.

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::ptr;
use std::sync::{Mutex, OnceLock, PoisonError};

use super::ffi::{self, Atom, Bool, Display, KeySym, Pixmap, Window, XEvent, Xlib};

/// An X protocol error the server reported for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct XError {
    pub(super) code: u8,
    pub(super) request: u8,
}

/// The last error each open display got, by display address. Xlib's default error handler
/// exits the process, so a handler that records errors is installed once for the process.
fn errors() -> &'static Mutex<Vec<(usize, XError)>> {
    static ERRORS: OnceLock<Mutex<Vec<(usize, XError)>>> = OnceLock::new();
    ERRORS.get_or_init(|| Mutex::new(Vec::new()))
}

unsafe extern "C" fn record_error(display: *mut Display, event: *mut ffi::XErrorEvent) -> c_int {
    if event.is_null() {
        return 0;
    }
    // SAFETY: Xlib passes a valid error event for the duration of the call.
    let event = unsafe { *event };
    let error = XError {
        code: event.error_code,
        request: event.request_code,
    };
    let mut errors = errors().lock().unwrap_or_else(PoisonError::into_inner);
    let key = display as usize;
    // A few per connection, so a later error cannot hide the one a caller looks for.
    if errors.iter().filter(|(d, _)| *d == key).count() >= KEPT_ERRORS
        && let Some(oldest) = errors.iter().position(|(d, _)| *d == key)
    {
        errors.remove(oldest);
    }
    errors.push((key, error));
    0
}

/// Errors kept per connection until taken.
const KEPT_ERRORS: usize = 16;

fn forget_errors(display: *mut Display) {
    let key = display as usize;
    let mut errors = errors().lock().unwrap_or_else(PoisonError::into_inner);
    errors.retain(|(d, _)| *d != key);
}

/// A property's value, as Xlib returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Property {
    pub(super) type_: Atom,
    pub(super) format: c_int,
    /// Format 8: the bytes. Format 32: each item in the low 32 bits of a long, as Xlib stores
    /// them, converted to bytes in native order four at a time.
    pub(super) bytes: Vec<u8>,
    pub(super) longs: Vec<c_ulong>,
    /// Bytes still on the server after what was read.
    pub(super) remaining: c_ulong,
}

/// One display connection, used by one thread.
#[derive(Debug)]
pub(super) struct Conn {
    pub(super) x: &'static Xlib,
    pub(super) dpy: *mut Display,
    pub(super) screen: c_int,
    pub(super) root: Window,
}

impl Conn {
    /// Opens the display `DISPLAY` names.
    pub(super) fn open(x: &'static Xlib) -> Option<Self> {
        static HANDLER: OnceLock<()> = OnceLock::new();
        HANDLER.get_or_init(|| {
            // SAFETY: installs a process-wide handler that only records the error and returns.
            unsafe { (x.XSetErrorHandler)(Some(record_error)) };
        });
        // SAFETY: null asks for the display in DISPLAY.
        let dpy = unsafe { (x.XOpenDisplay)(ptr::null()) };
        if dpy.is_null() {
            return None;
        }
        // A closed connection's address can come back: its errors are not this one's.
        forget_errors(dpy);
        // SAFETY: dpy is an open display.
        let screen = unsafe { (x.XDefaultScreen)(dpy) };
        // SAFETY: dpy is open and screen is its default screen.
        let root = unsafe { (x.XRootWindow)(dpy, screen) };
        Some(Self {
            x,
            dpy,
            screen,
            root,
        })
    }

    /// The oldest error the server reported for this connection and nobody took yet.
    pub(super) fn take_error(&self) -> Option<XError> {
        let mut errors = errors().lock().unwrap_or_else(PoisonError::into_inner);
        let key = self.dpy as usize;
        let at = errors.iter().position(|(d, _)| *d == key)?;
        Some(errors.remove(at).1)
    }

    /// The oldest error the server reported for one of `requests` and nobody took yet.
    pub(super) fn take_error_from(&self, requests: &[u8]) -> Option<XError> {
        let mut errors = errors().lock().unwrap_or_else(PoisonError::into_inner);
        let key = self.dpy as usize;
        let at = errors
            .iter()
            .position(|(d, e)| *d == key && requests.contains(&e.request))?;
        Some(errors.remove(at).1)
    }

    /// Takes the first queued event `select` accepts, reading what the server has sent
    /// meanwhile, and leaves every other event queued in order. None if no event is accepted.
    /// `select` must not call Xlib.
    pub(super) fn take_event(&self, select: &mut dyn FnMut(&XEvent) -> bool) -> Option<XEvent> {
        unsafe extern "C" fn predicate(
            _dpy: *mut Display,
            event: *mut XEvent,
            select: ffi::XPointer,
        ) -> Bool {
            // SAFETY: take_event passes a live `&mut &mut dyn FnMut`, used by this call only.
            let select = unsafe { &mut *select.cast::<&mut dyn FnMut(&XEvent) -> bool>() };
            // SAFETY: Xlib passes a live event.
            let event = unsafe { &*event };
            Bool::from(select(event))
        }
        let mut select = select;
        let mut event = XEvent::zeroed();
        // SAFETY: dpy is open; the predicate only reads the event and calls `select`, which
        // lives for the call.
        let found = unsafe {
            (self.x.XCheckIfEvent)(
                self.dpy,
                &raw mut event,
                Some(predicate),
                (&raw mut select).cast(),
            )
        };
        (found != 0).then_some(event)
    }

    /// The root window of the first screen, which every display has.
    pub(super) fn first_root(&self) -> Window {
        // SAFETY: dpy is open and has a screen 0.
        unsafe { (self.x.XRootWindow)(self.dpy, 0) }
    }

    pub(super) fn fd(&self) -> c_int {
        // SAFETY: dpy is open.
        unsafe { (self.x.XConnectionNumber)(self.dpy) }
    }

    /// Events Xlib has read or can read without blocking.
    pub(super) fn pending(&self) -> bool {
        self.pending_count() > 0
    }

    /// How many events Xlib has read or can read without blocking, after a flush.
    pub(super) fn pending_count(&self) -> c_int {
        // SAFETY: dpy is open.
        unsafe { (self.x.XPending)(self.dpy) }
    }

    /// The next event; blocks if none has arrived.
    pub(super) fn next_event(&self) -> XEvent {
        let mut event = XEvent::zeroed();
        // SAFETY: dpy is open; the event is a full-size XEvent Xlib writes into.
        unsafe { (self.x.XNextEvent)(self.dpy, &raw mut event) };
        event
    }

    /// The next event, left in the queue, if one is there.
    pub(super) fn peek_event(&self) -> Option<XEvent> {
        if !self.pending() {
            return None;
        }
        let mut event = XEvent::zeroed();
        // SAFETY: dpy is open and has an event queued, so this does not block.
        unsafe { (self.x.XPeekEvent)(self.dpy, &raw mut event) };
        Some(event)
    }

    /// Lets the input method see the event; true if it consumed it.
    pub(super) fn filter(&self, event: &mut XEvent) -> bool {
        // SAFETY: the event is a valid XEvent of this display; None means the event's window.
        unsafe { (self.x.XFilterEvent)(event, ffi::NONE) != 0 }
    }

    pub(super) fn flush(&self) {
        // SAFETY: dpy is open.
        unsafe { (self.x.XFlush)(self.dpy) };
    }

    /// Waits until the server has handled every request so far.
    pub(super) fn sync(&self) {
        // SAFETY: dpy is open; False keeps the event queue.
        unsafe { (self.x.XSync)(self.dpy, ffi::FALSE) };
    }

    pub(super) fn intern(&self, name: &CStr) -> Atom {
        // SAFETY: dpy is open and name a C string; False creates the atom if missing.
        unsafe { (self.x.XInternAtom)(self.dpy, name.as_ptr(), ffi::FALSE) }
    }

    /// A 24-bit TrueColor visual, which the frames' 0x00RRGGBB pixels suit.
    pub(super) fn true_color_visual(&self) -> Option<ffi::XVisualInfo> {
        let mut info = ffi::XVisualInfo {
            visual: ptr::null_mut(),
            visualid: 0,
            screen: 0,
            depth: 0,
            class: 0,
            red_mask: 0,
            green_mask: 0,
            blue_mask: 0,
            colormap_size: 0,
            bits_per_rgb: 0,
        };
        // SAFETY: dpy is open; info is a live XVisualInfo Xlib fills in.
        let found = unsafe {
            (self.x.XMatchVisualInfo)(self.dpy, self.screen, 24, ffi::TRUE_COLOR, &raw mut info)
        };
        (found != 0).then_some(info)
    }

    pub(super) fn create_colormap(&self, visual: *mut c_void) -> ffi::Colormap {
        // SAFETY: dpy is open and visual one of its visuals.
        unsafe { (self.x.XCreateColormap)(self.dpy, self.root, visual, ffi::ALLOC_NONE) }
    }

    pub(super) fn free_colormap(&self, colormap: ffi::Colormap) {
        // SAFETY: dpy is open and the colormap one this connection created.
        unsafe { (self.x.XFreeColormap)(self.dpy, colormap) };
    }

    pub(super) fn create_window(
        &self,
        size: (u32, u32),
        visual: &ffi::XVisualInfo,
        colormap: ffi::Colormap,
        event_mask: c_long,
    ) -> Window {
        let mut attributes = ffi::XSetWindowAttributes {
            background_pixmap: ffi::NONE,
            background_pixel: 0,
            border_pixmap: ffi::NONE,
            border_pixel: 0,
            bit_gravity: ffi::NORTH_WEST_GRAVITY,
            win_gravity: 0,
            backing_store: 0,
            backing_planes: 0,
            backing_pixel: 0,
            save_under: ffi::FALSE,
            event_mask,
            do_not_propagate_mask: 0,
            override_redirect: ffi::FALSE,
            colormap,
            cursor: ffi::NONE,
        };
        let mask = ffi::CW_BACK_PIXMAP
            | ffi::CW_BORDER_PIXEL
            | ffi::CW_BIT_GRAVITY
            | ffi::CW_EVENT_MASK
            | ffi::CW_COLORMAP;
        // SAFETY: dpy is open, visual and colormap belong to it, and the attributes struct is
        // live for the call and matches the mask.
        unsafe {
            (self.x.XCreateWindow)(
                self.dpy,
                self.root,
                0,
                0,
                size.0.max(1),
                size.1.max(1),
                0,
                visual.depth,
                ffi::INPUT_OUTPUT,
                visual.visual,
                mask,
                &raw mut attributes,
            )
        }
    }

    pub(super) fn destroy_window(&self, window: Window) {
        // SAFETY: dpy is open; destroying a window this connection created.
        unsafe { (self.x.XDestroyWindow)(self.dpy, window) };
    }

    pub(super) fn map(&self, window: Window) {
        // SAFETY: dpy is open and window one of its windows.
        unsafe { (self.x.XMapWindow)(self.dpy, window) };
    }

    /// Hides a top-level window the ICCCM way, so the window manager forgets it even when it
    /// is iconified, which plain unmapping cannot tell it.
    pub(super) fn withdraw(&self, window: Window) {
        // SAFETY: dpy is open, window one of its windows and screen its screen.
        unsafe { (self.x.XWithdrawWindow)(self.dpy, window, self.screen) };
    }

    /// An invisible child window that only receives property changes: a requestor for one
    /// selection conversion, destroyed after it.
    pub(super) fn create_requestor(&self, parent: Window) -> Window {
        // SAFETY: an all-zero XSetWindowAttributes is valid; only the event mask is used.
        let mut attributes: ffi::XSetWindowAttributes = unsafe { std::mem::zeroed() };
        attributes.event_mask = ffi::PROPERTY_CHANGE_MASK;
        // SAFETY: dpy is open and parent one of its windows; an InputOnly window takes depth
        // and visual from its parent (0 and null) and no border; the attributes are live.
        unsafe {
            (self.x.XCreateWindow)(
                self.dpy,
                parent,
                0,
                0,
                1,
                1,
                0,
                0,
                ffi::INPUT_ONLY,
                ptr::null_mut(),
                ffi::CW_EVENT_MASK,
                &raw mut attributes,
            )
        }
    }

    pub(super) fn resize(&self, window: Window, size: (u32, u32)) {
        // SAFETY: dpy is open and window one of its windows; sizes are at least 1.
        unsafe { (self.x.XResizeWindow)(self.dpy, window, size.0.max(1), size.1.max(1)) };
    }

    /// Where a window's top-left corner is on the screen; None when it is on another screen.
    pub(super) fn origin(&self, window: Window) -> Option<(i32, i32)> {
        let (mut x, mut y, mut child) = (0, 0, ffi::NONE);
        // SAFETY: dpy is open and window one of its windows; the out-pointers are live locals.
        let same_screen = unsafe {
            (self.x.XTranslateCoordinates)(
                self.dpy,
                window,
                self.root,
                0,
                0,
                &raw mut x,
                &raw mut y,
                &raw mut child,
            )
        };
        (same_screen != 0).then_some((x, y))
    }

    pub(super) fn select_input(&self, window: Window, mask: c_long) {
        // SAFETY: dpy is open; selecting events on any window is a plain request.
        unsafe { (self.x.XSelectInput)(self.dpy, window, mask) };
    }

    /// Replaces or appends to a property with 8-bit data.
    pub(super) fn set_bytes(
        &self,
        window: Window,
        property: Atom,
        type_: Atom,
        data: &[u8],
        append: bool,
    ) {
        let mode = if append {
            ffi::PROP_MODE_APPEND
        } else {
            ffi::PROP_MODE_REPLACE
        };
        let len = c_int::try_from(data.len()).unwrap_or(c_int::MAX);
        // SAFETY: dpy is open; data is live for the call and len never exceeds it.
        unsafe {
            (self.x.XChangeProperty)(
                self.dpy,
                window,
                property,
                type_,
                8,
                mode,
                data.as_ptr(),
                len,
            )
        };
    }

    /// Replaces a property with 32-bit items, which Xlib takes as longs.
    pub(super) fn set_longs(&self, window: Window, property: Atom, type_: Atom, data: &[c_ulong]) {
        let len = c_int::try_from(data.len()).unwrap_or(c_int::MAX);
        // SAFETY: dpy is open; format 32 data is an array of longs, live for the call.
        unsafe {
            (self.x.XChangeProperty)(
                self.dpy,
                window,
                property,
                type_,
                32,
                ffi::PROP_MODE_REPLACE,
                data.as_ptr().cast(),
                len,
            )
        };
    }

    /// Reads a property, up to `max_bytes`, deleting it if asked and if all of it was read.
    pub(super) fn get_property(
        &self,
        window: Window,
        property: Atom,
        delete: bool,
        max_bytes: usize,
    ) -> Option<Property> {
        let mut type_: Atom = 0;
        let mut format: c_int = 0;
        let mut items: c_ulong = 0;
        let mut remaining: c_ulong = 0;
        let mut data: *mut u8 = ptr::null_mut();
        let length = c_long::try_from(max_bytes / 4 + 1).unwrap_or(c_long::MAX);
        // SAFETY: dpy is open; every out-pointer points to a live local.
        let status = unsafe {
            (self.x.XGetWindowProperty)(
                self.dpy,
                window,
                property,
                0,
                length,
                if delete { ffi::TRUE } else { ffi::FALSE },
                ffi::ANY_PROPERTY_TYPE,
                &raw mut type_,
                &raw mut format,
                &raw mut items,
                &raw mut remaining,
                &raw mut data,
            )
        };
        if status != ffi::SUCCESS {
            return None;
        }
        let count = usize::try_from(items).unwrap_or(0);
        let mut property = Property {
            type_,
            format,
            bytes: Vec::new(),
            longs: Vec::new(),
            remaining,
        };
        if !data.is_null() {
            match format {
                8 => {
                    // SAFETY: Xlib returned `count` bytes for format 8 at data.
                    let bytes = unsafe { std::slice::from_raw_parts(data, count) };
                    property.bytes = bytes.to_vec();
                }
                32 => {
                    // SAFETY: for format 32 Xlib returns `count` longs at data, aligned.
                    let longs =
                        unsafe { std::slice::from_raw_parts(data.cast::<c_ulong>(), count) };
                    property.longs = longs.to_vec();
                }
                _ => {}
            }
            self.free(data.cast());
        }
        Some(property)
    }

    pub(super) fn delete_property(&self, window: Window, property: Atom) {
        // SAFETY: dpy is open; deleting a property is a plain request.
        unsafe { (self.x.XDeleteProperty)(self.dpy, window, property) };
    }

    /// Frees memory Xlib allocated.
    pub(super) fn free(&self, data: *mut c_void) {
        if !data.is_null() {
            // SAFETY: data was allocated by Xlib and is freed once, here.
            unsafe { (self.x.XFree)(data) };
        }
    }

    pub(super) fn set_protocols(&self, window: Window, protocols: &mut [Atom]) {
        let count = c_int::try_from(protocols.len()).unwrap_or(0);
        // SAFETY: dpy is open; the atoms are live for the call.
        unsafe { (self.x.XSetWMProtocols)(self.dpy, window, protocols.as_mut_ptr(), count) };
    }

    pub(super) fn set_min_size(&self, window: Window, size: (u32, u32)) {
        let mut hints = ffi::XSizeHints {
            flags: ffi::P_MIN_SIZE,
            min_width: c_int::try_from(size.0).unwrap_or(c_int::MAX),
            min_height: c_int::try_from(size.1).unwrap_or(c_int::MAX),
            ..ffi::XSizeHints::default()
        };
        // SAFETY: dpy is open; the hints are live for the call.
        unsafe { (self.x.XSetWMNormalHints)(self.dpy, window, &raw mut hints) };
    }

    pub(super) fn set_class(&self, window: Window, name: &CStr, class: &CStr) {
        let mut hint = ffi::XClassHint {
            res_name: name.as_ptr().cast_mut(),
            res_class: class.as_ptr().cast_mut(),
        };
        // SAFETY: dpy is open; Xlib only reads the strings, which outlive the call.
        unsafe { (self.x.XSetClassHint)(self.dpy, window, &raw mut hint) };
    }

    pub(super) fn send_event(&self, window: Window, mask: c_long, event: &mut XEvent) -> bool {
        // SAFETY: dpy is open; the event is a full XEvent live for the call.
        unsafe { (self.x.XSendEvent)(self.dpy, window, ffi::FALSE, mask, event) != 0 }
    }

    pub(super) fn create_gc(&self, drawable: ffi::Drawable) -> ffi::GC {
        // SAFETY: dpy is open; no values are given.
        unsafe { (self.x.XCreateGC)(self.dpy, drawable, 0, ptr::null_mut()) }
    }

    pub(super) fn free_gc(&self, gc: ffi::GC) {
        if !gc.is_null() {
            // SAFETY: the GC was created on this display and is freed once.
            unsafe { (self.x.XFreeGC)(self.dpy, gc) };
        }
    }

    pub(super) fn create_pixmap(&self, window: Window, size: (u32, u32), depth: c_int) -> Pixmap {
        let depth = c_uint::try_from(depth).unwrap_or(24);
        // SAFETY: dpy is open; sizes are at least 1 and the depth is the window's.
        unsafe { (self.x.XCreatePixmap)(self.dpy, window, size.0.max(1), size.1.max(1), depth) }
    }

    pub(super) fn free_pixmap(&self, pixmap: Pixmap) {
        // SAFETY: the pixmap was created on this display and is freed once.
        unsafe { (self.x.XFreePixmap)(self.dpy, pixmap) };
    }

    pub(super) fn set_background_pixmap(&self, window: Window, pixmap: Pixmap) {
        // SAFETY: dpy is open; the pixmap matches the window's depth, or is None.
        unsafe { (self.x.XSetWindowBackgroundPixmap)(self.dpy, window, pixmap) };
    }

    pub(super) fn convert_selection(
        &self,
        selection: Atom,
        target: Atom,
        property: Atom,
        window: Window,
        time: ffi::Time,
    ) {
        // SAFETY: dpy is open; a plain request.
        unsafe { (self.x.XConvertSelection)(self.dpy, selection, target, property, window, time) };
    }

    pub(super) fn set_selection_owner(&self, selection: Atom, window: Window, time: ffi::Time) {
        // SAFETY: dpy is open; a plain request.
        unsafe { (self.x.XSetSelectionOwner)(self.dpy, selection, window, time) };
    }

    pub(super) fn selection_owner(&self, selection: Atom) -> Window {
        // SAFETY: dpy is open; a plain round trip.
        unsafe { (self.x.XGetSelectionOwner)(self.dpy, selection) }
    }

    /// The largest property a single request can carry, in bytes.
    pub(super) fn max_request_bytes(&self) -> usize {
        // SAFETY: dpy is open.
        let extended = unsafe { (self.x.XExtendedMaxRequestSize)(self.dpy) };
        // SAFETY: dpy is open.
        let basic = unsafe { (self.x.XMaxRequestSize)(self.dpy) };
        let units = if extended > 0 { extended } else { basic };
        // Request sizes are in four-byte units; leave room for the request's header.
        usize::try_from(units)
            .unwrap_or(65_535)
            .saturating_mul(4)
            .saturating_sub(256)
    }

    pub(super) fn font_cursor(&self, shape: c_uint) -> ffi::Cursor {
        // SAFETY: dpy is open; shape is a cursor font glyph.
        unsafe { (self.x.XCreateFontCursor)(self.dpy, shape) }
    }

    pub(super) fn define_cursor(&self, window: Window, cursor: ffi::Cursor) {
        // SAFETY: dpy is open; the cursor belongs to it.
        unsafe { (self.x.XDefineCursor)(self.dpy, window, cursor) };
    }

    pub(super) fn free_cursor(&self, cursor: ffi::Cursor) {
        // SAFETY: the cursor was created on this display and is freed once.
        unsafe { (self.x.XFreeCursor)(self.dpy, cursor) };
    }

    /// Asks for key repeats without the releases between them; whether the server does so.
    pub(super) fn detectable_auto_repeat(&self) -> bool {
        let mut supported = ffi::FALSE;
        // SAFETY: dpy is open; the out-pointer points to a live local.
        let set =
            unsafe { (self.x.XkbSetDetectableAutoRepeat)(self.dpy, ffi::TRUE, &raw mut supported) };
        set != 0 && supported != 0
    }

    pub(super) fn keysym(&self, keycode: u32, group: c_int, level: c_int) -> KeySym {
        let Ok(keycode) = u8::try_from(keycode) else {
            return 0;
        };
        // SAFETY: dpy is open; out-of-range groups and levels give NoSymbol.
        unsafe { (self.x.XkbKeycodeToKeysym)(self.dpy, keycode, group, level) }
    }

    /// The state masks Alt and the logo key are on, from the server's modifier map.
    pub(super) fn alt_and_logo_masks(&self) -> (c_uint, c_uint) {
        // SAFETY: dpy is open.
        let map = unsafe { (self.x.XGetModifierMapping)(self.dpy) };
        if map.is_null() {
            return (1 << 3, 1 << 6);
        }
        // SAFETY: map is the live modifier map Xlib returned, read until it is freed below.
        let map_ref = unsafe { &*map };
        let (per, keys) = (map_ref.max_keypermod, map_ref.modifiermap);
        let per = usize::try_from(per).unwrap_or(0);
        let (mut alt, mut logo) = (0, 0);
        if !keys.is_null() {
            // SAFETY: the map holds 8 modifiers of `per` keycodes each.
            let codes = unsafe { std::slice::from_raw_parts(keys, 8 * per) };
            for (modifier, codes) in codes.chunks(per.max(1)).enumerate().skip(3) {
                for &code in codes.iter().filter(|&&c| c != 0) {
                    match self.keysym(u32::from(code), 0, 0) {
                        0xffe7..=0xffea => alt |= 1 << modifier,
                        0xffeb | 0xffec => logo |= 1 << modifier,
                        _ => {}
                    }
                }
            }
        }
        // SAFETY: map came from XGetModifierMapping and is freed once.
        unsafe { (self.x.XFreeModifiermap)(map) };
        (alt, logo)
    }

    pub(super) fn refresh_keyboard(&self, event: &mut XEvent) {
        let mapping = &raw mut event.mapping;
        // SAFETY: mapping points into the live event.
        unsafe { (self.x.XRefreshKeyboardMapping)(mapping) };
    }

    /// The keysym of a key event and its text in the locale's encoding, without an input
    /// method.
    pub(super) fn lookup(&self, key: &mut ffi::XKeyEvent) -> (KeySym, Vec<u8>) {
        let mut buffer = [0_u8; 32];
        let mut keysym: KeySym = 0;
        // SAFETY: the event is a live key event; the buffer's length is passed; the compose
        // status argument is unused by Xlib and may be null.
        let len = unsafe {
            (self.x.XLookupString)(
                key,
                buffer.as_mut_ptr().cast::<c_char>(),
                32,
                &raw mut keysym,
                ptr::null_mut(),
            )
        };
        let len = usize::try_from(len).unwrap_or(0).min(buffer.len());
        (keysym, buffer[..len].to_vec())
    }

    /// The root window's `RESOURCE_MANAGER` property, where Xft.dpi lives. Read from the
    /// server, not from Xlib's copy made at connection, so a change is seen.
    pub(super) fn resource_manager(&self) -> String {
        // On the first screen's root, as Xlib reads it, whatever screen the window is on.
        self.get_property(self.first_root(), ffi::XA_RESOURCE_MANAGER, false, 1 << 20)
            .map(|p| String::from_utf8_lossy(&p.bytes).into_owned())
            .unwrap_or_default()
    }

    /// How many errors are kept for the display at `key`, its address.
    #[cfg(test)]
    pub(super) fn kept_errors(key: usize) -> usize {
        let errors = errors().lock().unwrap_or_else(PoisonError::into_inner);
        errors.iter().filter(|(d, _)| *d == key).count()
    }

    pub(super) fn close(&self) {
        // SAFETY: dpy is open and closed once, by its owner, after every resource is freed.
        unsafe { (self.x.XCloseDisplay)(self.dpy) };
        forget_errors(self.dpy);
    }
}

/// A C string from text, for X properties: interior NULs end it.
pub(super) fn c_string(text: &str) -> CString {
    let end = text.find('\0').unwrap_or(text.len());
    CString::new(&text[..end]).unwrap_or_default()
}
