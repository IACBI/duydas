//! Hand-written Xlib and libc declarations: only what the X11 backend uses, checked against the
//! Xlib headers (Xlib.h, Xutil.h, X.h, XKBlib.h) of libX11 1.8 on 64-bit and 32-bit Linux.
//!
//! libX11 is loaded with `dlopen` when the first window opens, so building needs no X11
//! development files and a system without X11 gets an error from `run` instead of a missing
//! library at start.

#![allow(
    non_camel_case_types,
    non_snake_case,
    clippy::upper_case_acronyms,
    reason = "names follow Xlib's, so they can be checked against its headers"
)]

use std::ffi::{CStr, c_char, c_int, c_long, c_short, c_uint, c_ulong, c_ushort, c_void};
use std::sync::OnceLock;

pub(super) type Display = c_void;
pub(super) type XID = c_ulong;
pub(super) type Window = XID;
pub(super) type Pixmap = XID;
pub(super) type Colormap = XID;
pub(super) type Cursor = XID;
pub(super) type Drawable = XID;
pub(super) type Atom = c_ulong;
pub(super) type Time = c_ulong;
pub(super) type KeySym = XID;
pub(super) type KeyCode = u8;
pub(super) type Bool = c_int;
pub(super) type Status = c_int;
pub(super) type GC = *mut c_void;
pub(super) type XIM = *mut c_void;
pub(super) type XIC = *mut c_void;
pub(super) type XPointer = *mut c_char;
pub(super) type XIMStyle = c_ulong;

pub(super) const FALSE: Bool = 0;
pub(super) const TRUE: Bool = 1;
pub(super) const NONE: XID = 0;
pub(super) const CURRENT_TIME: Time = 0;

// Event types (X.h).
pub(super) const KEY_PRESS: c_int = 2;
pub(super) const KEY_RELEASE: c_int = 3;
pub(super) const BUTTON_PRESS: c_int = 4;
pub(super) const BUTTON_RELEASE: c_int = 5;
pub(super) const MOTION_NOTIFY: c_int = 6;
pub(super) const ENTER_NOTIFY: c_int = 7;
pub(super) const LEAVE_NOTIFY: c_int = 8;
pub(super) const FOCUS_IN: c_int = 9;
pub(super) const FOCUS_OUT: c_int = 10;
pub(super) const EXPOSE: c_int = 12;
pub(super) const UNMAP_NOTIFY: c_int = 18;
pub(super) const MAP_NOTIFY: c_int = 19;
pub(super) const CONFIGURE_NOTIFY: c_int = 22;
pub(super) const PROPERTY_NOTIFY: c_int = 28;
pub(super) const DESTROY_NOTIFY: c_int = 17;
pub(super) const SELECTION_CLEAR: c_int = 29;
pub(super) const SELECTION_REQUEST: c_int = 30;
pub(super) const SELECTION_NOTIFY: c_int = 31;
pub(super) const CLIENT_MESSAGE: c_int = 33;
pub(super) const MAPPING_NOTIFY: c_int = 34;

// Event masks.
pub(super) const KEY_PRESS_MASK: c_long = 1 << 0;
pub(super) const KEY_RELEASE_MASK: c_long = 1 << 1;
pub(super) const BUTTON_PRESS_MASK: c_long = 1 << 2;
pub(super) const BUTTON_RELEASE_MASK: c_long = 1 << 3;
pub(super) const ENTER_WINDOW_MASK: c_long = 1 << 4;
pub(super) const LEAVE_WINDOW_MASK: c_long = 1 << 5;
pub(super) const POINTER_MOTION_MASK: c_long = 1 << 6;
pub(super) const EXPOSURE_MASK: c_long = 1 << 15;
pub(super) const STRUCTURE_NOTIFY_MASK: c_long = 1 << 17;
pub(super) const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
pub(super) const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;
pub(super) const FOCUS_CHANGE_MASK: c_long = 1 << 21;
pub(super) const PROPERTY_CHANGE_MASK: c_long = 1 << 22;

// Key and button state masks.
pub(super) const SHIFT_MASK: c_uint = 1 << 0;
pub(super) const CONTROL_MASK: c_uint = 1 << 2;

// Crossing and focus modes and details.
pub(super) const NOTIFY_NORMAL: c_int = 0;
pub(super) const NOTIFY_GRAB: c_int = 1;
pub(super) const NOTIFY_UNGRAB: c_int = 2;
pub(super) const NOTIFY_INFERIOR: c_int = 2;
pub(super) const NOTIFY_POINTER: c_int = 5;
pub(super) const NOTIFY_POINTER_ROOT: c_int = 6;
pub(super) const NOTIFY_DETAIL_NONE: c_int = 7;

// Window attributes.
pub(super) const CW_BACK_PIXMAP: c_ulong = 1 << 0;
pub(super) const CW_BORDER_PIXEL: c_ulong = 1 << 3;
pub(super) const CW_BIT_GRAVITY: c_ulong = 1 << 4;
pub(super) const CW_EVENT_MASK: c_ulong = 1 << 11;
/// A window class that only receives events and draws nothing.
pub(super) const INPUT_ONLY: c_uint = 2;
pub(super) const CW_COLORMAP: c_ulong = 1 << 13;
pub(super) const NORTH_WEST_GRAVITY: c_int = 1;
pub(super) const INPUT_OUTPUT: c_uint = 1;
pub(super) const TRUE_COLOR: c_int = 4;
pub(super) const ALLOC_NONE: c_int = 0;

// Properties.
pub(super) const PROP_MODE_REPLACE: c_int = 0;
pub(super) const PROP_MODE_APPEND: c_int = 2;
pub(super) const ANY_PROPERTY_TYPE: Atom = 0;
pub(super) const XA_ATOM: Atom = 4;
pub(super) const XA_CARDINAL: Atom = 6;
pub(super) const XA_INTEGER: Atom = 19;
pub(super) const XA_STRING: Atom = 31;
pub(super) const XA_RESOURCE_MANAGER: Atom = 23;
pub(super) const PROPERTY_NEW_VALUE: c_int = 0;
pub(super) const PROPERTY_DELETE: c_int = 1;
pub(super) const SUCCESS: c_int = 0;

// Size hints.
pub(super) const P_MIN_SIZE: c_long = 1 << 4;

// Images.
pub(super) const Z_PIXMAP: c_int = 2;
pub(super) const LSB_FIRST: c_int = 0;
pub(super) const MSB_FIRST: c_int = 1;

// XLookupString / Xutf8LookupString status.
pub(super) const X_BUFFER_OVERFLOW: c_int = -1;
pub(super) const X_LOOKUP_CHARS: c_int = 2;
pub(super) const X_LOOKUP_BOTH: c_int = 4;

// Input styles (Xlib.h).
pub(super) const XIM_PREEDIT_CALLBACKS: XIMStyle = 0x0002;
pub(super) const XIM_PREEDIT_NOTHING: XIMStyle = 0x0008;
pub(super) const XIM_PREEDIT_NONE: XIMStyle = 0x0010;
pub(super) const XIM_STATUS_NOTHING: XIMStyle = 0x0400;
pub(super) const XIM_STATUS_NONE: XIMStyle = 0x0800;

// Preedit caret directions (XIMCaretDirection).
pub(super) const XIM_FORWARD_CHAR: c_int = 0;
pub(super) const XIM_BACKWARD_CHAR: c_int = 1;
pub(super) const XIM_LINE_START: c_int = 8;
pub(super) const XIM_LINE_END: c_int = 9;
pub(super) const XIM_ABSOLUTE_POSITION: c_int = 10;
pub(super) const XIM_DONT_CHANGE: c_int = 11;

// Request codes, to tell which request an error came from.
pub(super) const X_CREATE_PIXMAP: u8 = 53;
pub(super) const X_PUT_IMAGE: u8 = 72;

/// The XIM attribute names Xlib's variadic calls take.
pub(super) mod xn {
    use std::ffi::CStr;
    pub(in super::super) const INPUT_STYLE: &CStr = c"inputStyle";
    pub(in super::super) const CLIENT_WINDOW: &CStr = c"clientWindow";
    pub(in super::super) const FOCUS_WINDOW: &CStr = c"focusWindow";
    pub(in super::super) const PREEDIT_ATTRIBUTES: &CStr = c"preeditAttributes";
    pub(in super::super) const PREEDIT_START: &CStr = c"preeditStartCallback";
    pub(in super::super) const PREEDIT_DONE: &CStr = c"preeditDoneCallback";
    pub(in super::super) const PREEDIT_DRAW: &CStr = c"preeditDrawCallback";
    pub(in super::super) const PREEDIT_CARET: &CStr = c"preeditCaretCallback";
    pub(in super::super) const SPOT_LOCATION: &CStr = c"spotLocation";
    pub(in super::super) const FILTER_EVENTS: &CStr = c"filterEvents";
    pub(in super::super) const QUERY_INPUT_STYLE: &CStr = c"queryInputStyle";
    pub(in super::super) const DESTROY_CALLBACK: &CStr = c"destroyCallback";
}

// Cursor font shapes (cursorfont.h).
pub(super) const XC_LEFT_PTR: c_uint = 68;
pub(super) const XC_XTERM: c_uint = 152;
pub(super) const XC_HAND2: c_uint = 60;
pub(super) const XC_SB_H_DOUBLE_ARROW: c_uint = 108;
pub(super) const XC_SB_V_DOUBLE_ARROW: c_uint = 116;
pub(super) const XC_CIRCLE: c_uint = 24;
pub(super) const XC_WATCH: c_uint = 150;

// libc.
pub(super) const LC_CTYPE: c_int = 0;
pub(super) const RTLD_NOW: c_int = 2;
pub(super) const RTLD_LOCAL: c_int = 0;
pub(super) const POLLIN: c_short = 0x001;
// Linux's values: asm-generic's, which SPARC and MIPS change.
#[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
pub(super) const O_NONBLOCK: c_int = 1 << 14;
#[cfg(any(
    target_arch = "mips",
    target_arch = "mips64",
    target_arch = "mips32r6",
    target_arch = "mips64r6"
))]
pub(super) const O_NONBLOCK: c_int = 1 << 7;
#[cfg(not(any(
    target_arch = "sparc",
    target_arch = "sparc64",
    target_arch = "mips",
    target_arch = "mips64",
    target_arch = "mips32r6",
    target_arch = "mips64r6"
)))]
pub(super) const O_NONBLOCK: c_int = 0o4000;
#[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
pub(super) const O_CLOEXEC: c_int = 1 << 22;
#[cfg(not(any(target_arch = "sparc", target_arch = "sparc64")))]
pub(super) const O_CLOEXEC: c_int = 0o2_000_000;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XAnyEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
}

/// XKeyEvent; XButtonEvent has its layout.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XKeyEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) root: Window,
    pub(super) subwindow: Window,
    pub(super) time: Time,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) x_root: c_int,
    pub(super) y_root: c_int,
    pub(super) state: c_uint,
    /// The keycode, or the button.
    pub(super) keycode: c_uint,
    pub(super) same_screen: Bool,
}

/// As XKeyEvent up to `state`, and then a byte with padding behind it that nobody has written.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XMotionEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) root: Window,
    pub(super) subwindow: Window,
    pub(super) time: Time,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) x_root: c_int,
    pub(super) y_root: c_int,
    pub(super) state: c_uint,
    pub(super) is_hint: c_char,
    pub(super) same_screen: Bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XCrossingEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) root: Window,
    pub(super) subwindow: Window,
    pub(super) time: Time,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) x_root: c_int,
    pub(super) y_root: c_int,
    pub(super) mode: c_int,
    pub(super) detail: c_int,
    pub(super) same_screen: Bool,
    pub(super) focus: Bool,
    pub(super) state: c_uint,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XFocusChangeEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) mode: c_int,
    pub(super) detail: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XExposeEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) width: c_int,
    pub(super) height: c_int,
    pub(super) count: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XConfigureEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) event: Window,
    pub(super) window: Window,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) width: c_int,
    pub(super) height: c_int,
    pub(super) border_width: c_int,
    pub(super) above: Window,
    pub(super) override_redirect: Bool,
}

/// XMapEvent and XUnmapEvent.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XMapEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) event: Window,
    pub(super) window: Window,
    pub(super) override_redirect: Bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XPropertyEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) atom: Atom,
    pub(super) time: Time,
    pub(super) state: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XClientMessageEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) message_type: Atom,
    pub(super) format: c_int,
    pub(super) data: [c_long; 5],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XSelectionRequestEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) owner: Window,
    pub(super) requestor: Window,
    pub(super) selection: Atom,
    pub(super) target: Atom,
    pub(super) property: Atom,
    pub(super) time: Time,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XSelectionEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) requestor: Window,
    pub(super) selection: Atom,
    pub(super) target: Atom,
    pub(super) property: Atom,
    pub(super) time: Time,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XSelectionClearEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) selection: Atom,
    pub(super) time: Time,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XMappingEvent {
    pub(super) type_: c_int,
    pub(super) serial: c_ulong,
    pub(super) send_event: Bool,
    pub(super) display: *mut Display,
    pub(super) window: Window,
    pub(super) request: c_int,
    pub(super) first_keycode: c_int,
    pub(super) count: c_int,
}

/// XEvent: 24 longs, read through the member its type names.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) union XEvent {
    pub(super) type_: c_int,
    pub(super) any: XAnyEvent,
    pub(super) key: XKeyEvent,
    pub(super) motion: XMotionEvent,
    pub(super) crossing: XCrossingEvent,
    pub(super) focus: XFocusChangeEvent,
    pub(super) expose: XExposeEvent,
    pub(super) configure: XConfigureEvent,
    pub(super) map: XMapEvent,
    pub(super) property: XPropertyEvent,
    pub(super) client: XClientMessageEvent,
    pub(super) selection_request: XSelectionRequestEvent,
    pub(super) selection: XSelectionEvent,
    pub(super) selection_clear: XSelectionClearEvent,
    pub(super) mapping: XMappingEvent,
    pub(super) pad: [c_long; 24],
}

impl XEvent {
    pub(super) const fn zeroed() -> Self {
        Self { pad: [0; 24] }
    }

    /// The event's type.
    pub(super) fn kind(&self) -> c_int {
        // SAFETY: every member starts with the type as a C int, and the padding member makes all
        // of the union's bytes initialized.
        unsafe { self.type_ }
    }
}

impl std::fmt::Debug for XEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XEvent")
            .field("type", &self.kind())
            .finish()
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XErrorEvent {
    pub(super) type_: c_int,
    pub(super) display: *mut Display,
    pub(super) resourceid: XID,
    pub(super) serial: c_ulong,
    pub(super) error_code: u8,
    pub(super) request_code: u8,
    pub(super) minor_code: u8,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XSetWindowAttributes {
    pub(super) background_pixmap: Pixmap,
    pub(super) background_pixel: c_ulong,
    pub(super) border_pixmap: Pixmap,
    pub(super) border_pixel: c_ulong,
    pub(super) bit_gravity: c_int,
    pub(super) win_gravity: c_int,
    pub(super) backing_store: c_int,
    pub(super) backing_planes: c_ulong,
    pub(super) backing_pixel: c_ulong,
    pub(super) save_under: Bool,
    pub(super) event_mask: c_long,
    pub(super) do_not_propagate_mask: c_long,
    pub(super) override_redirect: Bool,
    pub(super) colormap: Colormap,
    pub(super) cursor: Cursor,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XVisualInfo {
    pub(super) visual: *mut c_void,
    pub(super) visualid: c_ulong,
    pub(super) screen: c_int,
    pub(super) depth: c_int,
    pub(super) class: c_int,
    pub(super) red_mask: c_ulong,
    pub(super) green_mask: c_ulong,
    pub(super) blue_mask: c_ulong,
    pub(super) colormap_size: c_int,
    pub(super) bits_per_rgb: c_int,
}

#[repr(C)]
#[derive(Debug, Default)]
pub(super) struct XSizeHints {
    pub(super) flags: c_long,
    pub(super) x: c_int,
    pub(super) y: c_int,
    pub(super) width: c_int,
    pub(super) height: c_int,
    pub(super) min_width: c_int,
    pub(super) min_height: c_int,
    pub(super) max_width: c_int,
    pub(super) max_height: c_int,
    pub(super) width_inc: c_int,
    pub(super) height_inc: c_int,
    pub(super) min_aspect: [c_int; 2],
    pub(super) max_aspect: [c_int; 2],
    pub(super) base_width: c_int,
    pub(super) base_height: c_int,
    pub(super) win_gravity: c_int,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XClassHint {
    pub(super) res_name: *mut c_char,
    pub(super) res_class: *mut c_char,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XModifierKeymap {
    pub(super) max_keypermod: c_int,
    pub(super) modifiermap: *mut KeyCode,
}

pub(super) type ImageFn = Option<unsafe extern "C" fn()>;

/// XImage's function table; Xlib fills it in `XInitImage`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct XImageFuncs {
    pub(super) create_image: ImageFn,
    pub(super) destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    pub(super) get_pixel: Option<unsafe extern "C" fn(*mut XImage, c_int, c_int) -> c_ulong>,
    pub(super) put_pixel: ImageFn,
    pub(super) sub_image: ImageFn,
    pub(super) add_pixel: ImageFn,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XImage {
    pub(super) width: c_int,
    pub(super) height: c_int,
    pub(super) xoffset: c_int,
    pub(super) format: c_int,
    pub(super) data: *mut c_char,
    pub(super) byte_order: c_int,
    pub(super) bitmap_unit: c_int,
    pub(super) bitmap_bit_order: c_int,
    pub(super) bitmap_pad: c_int,
    pub(super) depth: c_int,
    pub(super) bytes_per_line: c_int,
    pub(super) bits_per_pixel: c_int,
    pub(super) red_mask: c_ulong,
    pub(super) green_mask: c_ulong,
    pub(super) blue_mask: c_ulong,
    pub(super) obdata: XPointer,
    pub(super) f: XImageFuncs,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct XPoint {
    pub(super) x: c_short,
    pub(super) y: c_short,
}

#[repr(C)]
#[derive(Debug)]
pub(super) struct XIMStyles {
    pub(super) count_styles: c_ushort,
    pub(super) supported_styles: *mut XIMStyle,
}

pub(super) type XIMProc = unsafe extern "C" fn(XIC, XPointer, XPointer);
pub(super) type XIMStartProc = unsafe extern "C" fn(XIC, XPointer, XPointer) -> c_int;
/// The predicate XCheckIfEvent asks about each queued event. It must not call Xlib.
pub(super) type EventPredicate = unsafe extern "C" fn(*mut Display, *mut XEvent, XPointer) -> Bool;

/// XIMCallback, with the callback's type chosen by the attribute it is set for.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XIMCallback<F> {
    pub(super) client_data: XPointer,
    pub(super) callback: F,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) union XIMTextString {
    pub(super) multi_byte: *mut c_char,
    pub(super) wide_char: *mut i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct XIMText {
    pub(super) length: c_ushort,
    pub(super) feedback: *mut c_ulong,
    pub(super) encoding_is_wchar: Bool,
    pub(super) string: XIMTextString,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XIMPreeditDrawCallbackStruct {
    pub(super) caret: c_int,
    pub(super) chg_first: c_int,
    pub(super) chg_length: c_int,
    pub(super) text: *mut XIMText,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct XIMPreeditCaretCallbackStruct {
    pub(super) position: c_int,
    pub(super) direction: c_int,
    pub(super) style: c_int,
}

pub(super) type ErrorHandler = unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> c_int;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct PollFd {
    pub(super) fd: c_int,
    pub(super) events: c_short,
    pub(super) revents: c_short,
}

unsafe extern "C" {
    pub(super) fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    pub(super) fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    pub(super) fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    pub(super) fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    pub(super) fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    pub(super) fn close(fd: c_int) -> c_int;
    pub(super) fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    pub(super) fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
    /// `wchar_t` is a 32-bit code point on Linux.
    pub(super) fn mbstowcs(dest: *mut i32, src: *const c_char, n: usize) -> usize;
    pub(super) fn getpid() -> c_int;
    pub(super) fn gethostname(name: *mut c_char, len: usize) -> c_int;
    pub(super) fn __errno_location() -> *mut c_int;
}

/// Declares the libX11 functions the backend calls, as a table of pointers resolved from the
/// loaded library.
macro_rules! xlib {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// libX11's functions, resolved once per process.
        #[derive(Debug)]
        pub(super) struct Xlib {
            $(pub(super) $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            pub(super) XCreateIC: unsafe extern "C" fn(XIM, ...) -> XIC,
            pub(super) XGetIMValues: unsafe extern "C" fn(XIM, ...) -> *mut c_char,
            pub(super) XSetIMValues: unsafe extern "C" fn(XIM, ...) -> *mut c_char,
            pub(super) XSetICValues: unsafe extern "C" fn(XIC, ...) -> *mut c_char,
            pub(super) XGetICValues: unsafe extern "C" fn(XIC, ...) -> *mut c_char,
            pub(super) XVaCreateNestedList: unsafe extern "C" fn(c_int, ...) -> *mut c_void,
        }

        impl Xlib {
            fn resolve(library: *mut c_void) -> Option<Self> {
                Some(Self {
                    $($name: {
                        let symbol = find(library, concat!(stringify!($name), "\0"))?;
                        // SAFETY: the symbol is the libX11 function of that name, whose C
                        // signature the declaration above copies from the headers.
                        unsafe {
                            std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                            >(symbol)
                        }
                    },)*
                    XCreateIC: variadic(library, c"XCreateIC")?,
                    XGetIMValues: variadic(library, c"XGetIMValues")?,
                    XSetIMValues: variadic(library, c"XSetIMValues")?,
                    XSetICValues: variadic(library, c"XSetICValues")?,
                    XGetICValues: variadic(library, c"XGetICValues")?,
                    XVaCreateNestedList: variadic(library, c"XVaCreateNestedList")?,
                })
            }
        }
    };
}

xlib! {
    XInitThreads: fn() -> Status;
    XOpenDisplay: fn(*const c_char) -> *mut Display;
    XCloseDisplay: fn(*mut Display) -> c_int;
    XDefaultScreen: fn(*mut Display) -> c_int;
    XRootWindow: fn(*mut Display, c_int) -> Window;
    XConnectionNumber: fn(*mut Display) -> c_int;
    XMatchVisualInfo: fn(*mut Display, c_int, c_int, c_int, *mut XVisualInfo) -> Status;
    XCreateColormap: fn(*mut Display, Window, *mut c_void, c_int) -> Colormap;
    XFreeColormap: fn(*mut Display, Colormap) -> c_int;
    XCreateWindow: fn(
        *mut Display, Window, c_int, c_int, c_uint, c_uint, c_uint, c_int, c_uint,
        *mut c_void, c_ulong, *mut XSetWindowAttributes
    ) -> Window;
    XDestroyWindow: fn(*mut Display, Window) -> c_int;
    XMapWindow: fn(*mut Display, Window) -> c_int;
    XWithdrawWindow: fn(*mut Display, Window, c_int) -> Status;
    XResizeWindow: fn(*mut Display, Window, c_uint, c_uint) -> c_int;
    XTranslateCoordinates: fn(
        *mut Display, Window, Window, c_int, c_int, *mut c_int, *mut c_int, *mut Window
    ) -> Bool;
    XSelectInput: fn(*mut Display, Window, c_long) -> c_int;
    XInternAtom: fn(*mut Display, *const c_char, Bool) -> Atom;
    XChangeProperty: fn(
        *mut Display, Window, Atom, Atom, c_int, c_int, *const u8, c_int
    ) -> c_int;
    XGetWindowProperty: fn(
        *mut Display, Window, Atom, c_long, c_long, Bool, Atom, *mut Atom, *mut c_int,
        *mut c_ulong, *mut c_ulong, *mut *mut u8
    ) -> c_int;
    XDeleteProperty: fn(*mut Display, Window, Atom) -> c_int;
    XSetWMProtocols: fn(*mut Display, Window, *mut Atom, c_int) -> Status;
    XSetWMNormalHints: fn(*mut Display, Window, *mut XSizeHints);
    XSetClassHint: fn(*mut Display, Window, *mut XClassHint) -> c_int;
    XFree: fn(*mut c_void) -> c_int;
    XFlush: fn(*mut Display) -> c_int;
    XSync: fn(*mut Display, Bool) -> c_int;
    XPending: fn(*mut Display) -> c_int;
    XNextEvent: fn(*mut Display, *mut XEvent) -> c_int;
    XPeekEvent: fn(*mut Display, *mut XEvent) -> c_int;
    XCheckIfEvent: fn(*mut Display, *mut XEvent, Option<EventPredicate>, XPointer) -> Bool;
    XFilterEvent: fn(*mut XEvent, Window) -> Bool;
    XSendEvent: fn(*mut Display, Window, Bool, c_long, *mut XEvent) -> Status;
    XSetErrorHandler: fn(Option<ErrorHandler>) -> Option<ErrorHandler>;
    XInitImage: fn(*mut XImage) -> Status;
    XPutImage: fn(
        *mut Display, Drawable, GC, *mut XImage, c_int, c_int, c_int, c_int, c_uint, c_uint
    ) -> c_int;
    XCreateGC: fn(*mut Display, Drawable, c_ulong, *mut c_void) -> GC;
    XFreeGC: fn(*mut Display, GC) -> c_int;
    XCreatePixmap: fn(*mut Display, Drawable, c_uint, c_uint, c_uint) -> Pixmap;
    XFreePixmap: fn(*mut Display, Pixmap) -> c_int;
    XSetWindowBackgroundPixmap: fn(*mut Display, Window, Pixmap) -> c_int;
    XConvertSelection: fn(*mut Display, Atom, Atom, Atom, Window, Time) -> c_int;
    XSetSelectionOwner: fn(*mut Display, Atom, Window, Time) -> c_int;
    XGetSelectionOwner: fn(*mut Display, Atom) -> Window;
    XMaxRequestSize: fn(*mut Display) -> c_long;
    XExtendedMaxRequestSize: fn(*mut Display) -> c_long;
    XCreateFontCursor: fn(*mut Display, c_uint) -> Cursor;
    XDefineCursor: fn(*mut Display, Window, Cursor) -> c_int;
    XFreeCursor: fn(*mut Display, Cursor) -> c_int;
    XkbSetDetectableAutoRepeat: fn(*mut Display, Bool, *mut Bool) -> Bool;
    XkbKeycodeToKeysym: fn(*mut Display, KeyCode, c_int, c_int) -> KeySym;
    XQueryKeymap: fn(*mut Display, *mut c_char) -> c_int;
    XGetModifierMapping: fn(*mut Display) -> *mut XModifierKeymap;
    XFreeModifiermap: fn(*mut XModifierKeymap) -> c_int;
    XRefreshKeyboardMapping: fn(*mut XMappingEvent) -> c_int;
    XLookupString: fn(*mut XKeyEvent, *mut c_char, c_int, *mut KeySym, *mut c_void) -> c_int;
    XSetLocaleModifiers: fn(*const c_char) -> *mut c_char;
    XSupportsLocale: fn() -> Bool;
    XOpenIM: fn(*mut Display, *mut c_void, *mut c_char, *mut c_char) -> XIM;
    XCloseIM: fn(XIM) -> Status;
    XDestroyIC: fn(XIC);
    XSetICFocus: fn(XIC);
    XUnsetICFocus: fn(XIC);
    Xutf8LookupString: fn(
        XIC, *mut XKeyEvent, *mut c_char, c_int, *mut KeySym, *mut c_int
    ) -> c_int;
    Xutf8ResetIC: fn(XIC) -> *mut c_char;
}

/// A symbol of the library, if it has one by that name (NUL-terminated).
fn find(library: *mut c_void, name: &str) -> Option<*mut c_void> {
    let name = CStr::from_bytes_with_nul(name.as_bytes()).ok()?;
    // SAFETY: the library handle came from dlopen and is never closed; the name is a C string.
    let symbol = unsafe { dlsym(library, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

/// A C-variadic function of the library, its type given by the field it is stored in.
fn variadic<F: Copy>(library: *mut c_void, name: &CStr) -> Option<F> {
    // SAFETY: the library handle came from dlopen and is never closed; the name is a C string.
    let symbol = unsafe { dlsym(library, name.as_ptr()) };
    if symbol.is_null() || std::mem::size_of::<F>() != std::mem::size_of::<*mut c_void>() {
        return None;
    }
    // SAFETY: F is the variadic function pointer type the caller declares for this libX11
    // function, the same size as the symbol's address.
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&symbol) })
}

/// libX11, loaded on first use. None if the library or one of its functions is missing.
pub(super) fn xlib() -> Option<&'static Xlib> {
    static XLIB: OnceLock<Option<Xlib>> = OnceLock::new();
    XLIB.get_or_init(|| {
        // SAFETY: a constant C string; dlopen runs libX11's initializers, which have no
        // preconditions.
        let library = unsafe { dlopen(c"libX11.so.6".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if library.is_null() {
            return None;
        }
        let xlib = Xlib::resolve(library)?;
        // Tests drive the display from more than one thread, and an input-method server may use
        // the library from callbacks: Xlib must be thread-safe before its first other call.
        // SAFETY: the first Xlib call of the process, as XInitThreads requires.
        unsafe { (xlib.XInitThreads)() };
        Some(xlib)
    })
    .as_ref()
}

/// The thread's errno.
pub(super) fn errno() -> c_int {
    // SAFETY: glibc's errno location is valid for the calling thread for its whole life.
    let location = unsafe { __errno_location() };
    // SAFETY: the pointer is valid and aligned, as above.
    unsafe { *location }
}
