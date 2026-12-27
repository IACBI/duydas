//! The classes AppKit calls: the view, for input, and the delegate of the window and the app.
//!
//! Their methods only queue events. The handler runs after they return, so nothing it does
//! happens inside AppKit's own work.

use std::ffi::{CStr, c_void};
use std::ptr::{self, NonNull};

use super::super::{Event, KeyEvent, PointerButton};
use super::appkit::*;
use super::drop::{dropped, held, is_taken};
use super::{Inner, keys, with};
use crate::objc::*;

/// What the scroll wheel's pixels are worth: the toolkit scrolls 48 logical pixels a notch.
const PIXELS_PER_NOTCH: f64 = 48.0;

classes! {
    View = c"DuydasView";
    Delegate = c"DuydasDelegate";
}

initializers!(View {
    with_frame = c"initWithFrame:"(frame: NSRect);
});

methods!(View {
    set_layer = c"setLayer:"(layer: &CALayer) -> ();
    set_wants_layer = c"setWantsLayer:"(wants: bool) -> ();
    bounds = c"bounds"() -> NSRect;
    point_from = c"convertPoint:fromView:"(point: NSPoint, view: Option<&NSView>) -> NSPoint;
    rect_to_window = c"convertRect:toView:"(rect: NSRect, view: Option<&NSView>) -> NSRect;
    add_tracking_area = c"addTrackingArea:"(area: &NSTrackingArea) -> ();
    add_cursor_rect = c"addCursorRect:cursor:"(rect: NSRect, cursor: &NSCursor) -> ();
    interpret_key_events = c"interpretKeyEvents:"(events: &NSArray) -> ();
    input_context = c"inputContext"() -> Option<NSTextInputContext>;
});

initializers!(Delegate {
    new = c"init"();
});

/// The type encoding of a boolean.
#[cfg(target_arch = "x86_64")]
macro_rules! b {
    () => {
        "c"
    };
}
#[cfg(not(target_arch = "x86_64"))]
macro_rules! b {
    () => {
        "B"
    };
}
pub(super) use b;

/// A C string made of literals.
macro_rules! cstr {
    ($($part:expr),*) => {
        const {
            match CStr::from_bytes_with_nul(concat!($($part,)* "\0").as_bytes()) {
                Ok(text) => text,
                Err(_) => panic!("a NUL inside"),
            }
        }
    };
}
pub(super) use cstr;

const YES: RawBool = 1;
const NO: RawBool = 0;

/// Adds methods to a class: each is a function of the type given, and its encoding.
macro_rules! implement {
    ($class:ident: $($sel:literal = $imp:ident as $ty:ty, $types:expr;)*) => {$(
        // SAFETY: the function takes and returns what the SDK declares for the method, and the
        // encoding says the same.
        unsafe { $class.method($sel, $imp as $ty as *const c_void, $types) };
    )*};
}
pub(super) use implement;

type Action = extern "C" fn(RawId, RawSel, RawId);
type Question = extern "C" fn(RawId, RawSel) -> RawBool;
type Dragged<T> = extern "C" fn(RawId, RawSel, RawId) -> T;

/// Makes the classes, once per process.
pub(super) fn register_classes() {
    super::access::register_class();
    if let Some(class) = ClassBuilder::new::<View, NSView>() {
        class.protocol(c"NSTextInputClient");
        super::access::add_view_methods(&class);
        implement!(class:
            c"isFlipped" = yes as Question, cstr!(b!(), "@:");
            c"isOpaque" = yes as Question, cstr!(b!(), "@:");
            c"acceptsFirstResponder" = yes as Question, cstr!(b!(), "@:");
            c"mouseDownCanMoveWindow" = no as Question, cstr!(b!(), "@:");
            c"resetCursorRects" = reset_cursor_rects as extern "C" fn(RawId, RawSel), c"v@:";
            c"keyDown:" = key_down as Action, c"v@:@";
            c"keyUp:" = key_up as Action, c"v@:@";
            c"flagsChanged:" = flags_changed as Action, c"v@:@";
            c"mouseDown:" = mouse_down as Action, c"v@:@";
            c"mouseUp:" = mouse_up as Action, c"v@:@";
            c"rightMouseDown:" = right_mouse_down as Action, c"v@:@";
            c"rightMouseUp:" = right_mouse_up as Action, c"v@:@";
            c"otherMouseDown:" = other_mouse_down as Action, c"v@:@";
            c"otherMouseUp:" = other_mouse_up as Action, c"v@:@";
            c"mouseMoved:" = mouse_moved as Action, c"v@:@";
            c"mouseDragged:" = mouse_moved as Action, c"v@:@";
            c"rightMouseDragged:" = mouse_moved as Action, c"v@:@";
            c"otherMouseDragged:" = mouse_moved as Action, c"v@:@";
            c"mouseEntered:" = mouse_moved as Action, c"v@:@";
            c"mouseExited:" = mouse_exited as Action, c"v@:@";
            c"scrollWheel:" = scroll_wheel as Action, c"v@:@";
            c"draggingEntered:" = held as Dragged<usize>, c"Q@:@";
            c"draggingUpdated:" = held as Dragged<usize>, c"Q@:@";
            c"prepareForDragOperation:" = is_taken as Dragged<RawBool>, cstr!(b!(), "@:@");
            c"performDragOperation:" = dropped as Dragged<RawBool>, cstr!(b!(), "@:@");
            c"doCommandBySelector:" = do_command as extern "C" fn(RawId, RawSel, RawSel), c"v@::";
            c"insertText:replacementRange:" =
                insert_text as extern "C" fn(RawId, RawSel, RawId, NSRange),
                c"v@:@{_NSRange=QQ}";
            c"setMarkedText:selectedRange:replacementRange:" =
                set_marked_text as extern "C" fn(RawId, RawSel, RawId, NSRange, NSRange),
                c"v@:@{_NSRange=QQ}{_NSRange=QQ}";
            c"unmarkText" = unmark_text as extern "C" fn(RawId, RawSel), c"v@:";
            c"hasMarkedText" = has_marked_text as Question, cstr!(b!(), "@:");
            c"markedRange" = marked_range as extern "C" fn(RawId, RawSel) -> NSRange,
                c"{_NSRange=QQ}@:";
            c"selectedRange" = selected_range as extern "C" fn(RawId, RawSel) -> NSRange,
                c"{_NSRange=QQ}@:";
            c"validAttributesForMarkedText" =
                valid_attributes as extern "C" fn(RawId, RawSel) -> RawId,
                c"@@:";
            c"attributedSubstringForProposedRange:actualRange:" =
                substring as extern "C" fn(RawId, RawSel, NSRange, *mut NSRange) -> RawId,
                c"@@:{_NSRange=QQ}^{_NSRange=QQ}";
            c"characterIndexForPoint:" =
                character_index as extern "C" fn(RawId, RawSel, NSPoint) -> usize,
                c"Q@:{CGPoint=dd}";
            c"firstRectForCharacterRange:actualRange:" =
                first_rect as extern "C" fn(RawId, RawSel, NSRange, *mut NSRange) -> NSRect,
                c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{_NSRange=QQ}^{_NSRange=QQ}";
        );
        class.register();
    }
    if let Some(class) = ClassBuilder::new::<Delegate, NSObject>() {
        class.protocol(c"NSWindowDelegate");
        class.protocol(c"NSApplicationDelegate");
        implement!(class:
            c"windowShouldClose:" =
                window_should_close as extern "C" fn(RawId, RawSel, RawId) -> RawBool,
                cstr!(b!(), "@:@");
            c"windowDidBecomeKey:" = became_key as Action, c"v@:@";
            c"windowDidResignKey:" = resigned_key as Action, c"v@:@";
            c"windowDidResize:" = geometry_changed as Action, c"v@:@";
            c"windowDidChangeBackingProperties:" = geometry_changed as Action, c"v@:@";
            c"observeValueForKeyPath:ofObject:change:context:" =
                observe as extern "C" fn(RawId, RawSel, RawId, RawId, RawId, *mut c_void),
                c"v@:@@@^v";
            c"applicationShouldTerminate:" =
                should_terminate as extern "C" fn(RawId, RawSel, RawId) -> usize,
                c"Q@:@";
            c"applicationSupportsSecureRestorableState:" =
                secure_state as extern "C" fn(RawId, RawSel, RawId) -> RawBool,
                cstr!(b!(), "@:@");
        );
        class.register();
    }
}

/// Runs `f` with the window and the event AppKit passed.
fn with_event(event: RawId, f: impl FnOnce(&Inner, &NSEvent)) {
    // SAFETY: AppKit passes these methods a live event, or a test does.
    let event: Option<NSEvent> = unsafe { FromObjc::from_raw(event) };
    if let Some(event) = event {
        with(|inner| f(inner, &event));
    }
}

extern "C" fn yes(_: RawId, _: RawSel) -> RawBool {
    YES
}

extern "C" fn no(_: RawId, _: RawSel) -> RawBool {
    NO
}

extern "C" fn reset_cursor_rects(_: RawId, _: RawSel) {
    with(|inner| {
        let cursor = super::system_cursor(inner.cursor.get());
        inner.view.add_cursor_rect(inner.view.bounds(), &cursor);
    });
}

// The keyboard

extern "C" fn key_down(_: RawId, _: RawSel, event: RawId) {
    with_event(event, Inner::key_down);
}

extern "C" fn key_up(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        inner.push(Event::Key(keys::key_event(event, false)));
    });
}

extern "C" fn flags_changed(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        let (code, flags) = (event.key_code(), event.flags());
        let key = |key, pressed| {
            Event::Key(KeyEvent {
                key,
                scancode: keys::scan_code(code),
                pressed,
                repeat: false,
                modifiers: keys::modifiers(flags),
            })
        };
        if code == 0x39 {
            // AppKit tells when Caps Lock goes on and off, not when its key moves.
            inner.push(key(super::super::Key::CapsLock, true));
            inner.push(key(super::super::Key::CapsLock, false));
        } else if let Some((name, pressed)) = keys::modifier_key(code, flags) {
            inner.push(key(name, pressed));
        }
    });
}

// Text

/// The text of an `NSString` or `NSAttributedString` argument.
pub(super) fn text_of(raw: RawId) -> String {
    // SAFETY: AppKit passes these methods a live string.
    let Some(id) = (unsafe { Id::retain(raw) }) else {
        return String::new();
    };
    if is_kind_of::<NSAttributedString>(&id) {
        NSAttributedString::from_id(id).string().text()
    } else if is_kind_of::<NSString>(&id) {
        NSString::from_id(id).text()
    } else {
        String::new()
    }
}

extern "C" fn do_command(_: RawId, _: RawSel, _command: RawSel) {
    with(|inner| inner.text.pass_on());
}

extern "C" fn insert_text(_: RawId, _: RawSel, text: RawId, _replacement: NSRange) {
    with(|inner| inner.insert_text(&text_of(text)));
}

extern "C" fn set_marked_text(
    _: RawId,
    _: RawSel,
    text: RawId,
    selected: NSRange,
    _replacement: NSRange,
) {
    with(|inner| inner.set_marked_text(text_of(text), selected));
}

extern "C" fn unmark_text(_: RawId, _: RawSel) {
    with(Inner::unmark_text);
}

extern "C" fn has_marked_text(_: RawId, _: RawSel) -> RawBool {
    with(|inner| inner.text.composing()).map_or(NO, RawBool::from)
}

extern "C" fn marked_range(_: RawId, _: RawSel) -> NSRange {
    with(|inner| inner.text.marked_range()).unwrap_or(NSRange::NONE)
}

extern "C" fn selected_range(_: RawId, _: RawSel) -> NSRange {
    with(|inner| inner.text.selected_range()).unwrap_or(NSRange::NONE)
}

extern "C" fn valid_attributes(_: RawId, _: RawSel) -> RawId {
    // An empty array, which the autorelease pool holds.
    // SAFETY: the class method takes nothing and returns an array.
    unsafe { ().send(class::<NSArray>(), sel!(c"array")) }
}

extern "C" fn substring(_: RawId, _: RawSel, _: NSRange, _: *mut NSRange) -> RawId {
    ptr::null_mut()
}

extern "C" fn character_index(_: RawId, _: RawSel, _: NSPoint) -> usize {
    NSRange::NONE.location
}

extern "C" fn first_rect(_: RawId, _: RawSel, range: NSRange, actual: *mut NSRange) -> NSRect {
    if let Some(actual) = NonNull::new(actual) {
        // SAFETY: AppKit passes a pointer to a range of its own, or null.
        unsafe { actual.write(range) };
    }
    with(Inner::ime_rect).unwrap_or_default()
}

// The pointer

impl Inner {
    /// Where an event happened, in physical pixels of the view.
    fn position(&self, event: &NSEvent) -> (i32, i32) {
        let point = self.view.point_from(event.location(), None);
        let scale = self.scale.get();
        (
            (point.x * scale).floor() as i32,
            (point.y * scale).floor() as i32,
        )
    }

    fn pointer_moved(&self, event: &NSEvent) {
        let (x, y) = self.position(event);
        self.pointer_inside.set(true);
        self.push(Event::PointerMoved { x, y });
    }

    fn button(&self, event: &NSEvent, button: PointerButton, pressed: bool) {
        let bit = 1 << button as u8;
        let buttons = self.buttons.get();
        if pressed {
            // Native text fields do the same.
            self.finish_composition();
            self.type_accent();
            if buttons & bit != 0 {
                // The release was lost, as when the screen locks.
                self.release_buttons();
            }
        } else if buttons & bit == 0 {
            // A click that only activated the app may still report its release.
            return;
        }
        self.buttons.set(self.buttons.get() ^ bit);
        let (x, y) = self.position(event);
        self.push(Event::PointerButton {
            button,
            pressed,
            x,
            y,
        });
        let (width, height) = self.size.get();
        let inside =
            u32::try_from(x).is_ok_and(|x| x < width) && u32::try_from(y).is_ok_and(|y| y < height);
        if self.buttons.get() == 0 && !inside {
            self.pointer_left();
        }
    }

    /// The buttons held now will not be reported as released.
    pub(super) fn release_buttons(&self) {
        self.control_click.set(false);
        if self.buttons.replace(0) != 0 {
            self.push(Event::PointerCaptureLost);
        }
    }

    pub(super) fn pointer_left(&self) {
        if self.pointer_inside.replace(false) {
            self.push(Event::PointerLeft);
        }
    }
}

extern "C" fn mouse_down(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        // Control and the only button are the secondary button.
        let secondary = event.flags() & CONTROL != 0;
        let button = if secondary {
            PointerButton::Right
        } else {
            PointerButton::Left
        };
        inner.button(event, button, true);
        inner.control_click.set(secondary);
    });
}

extern "C" fn mouse_up(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        let button = if inner.control_click.replace(false) {
            PointerButton::Right
        } else {
            PointerButton::Left
        };
        inner.button(event, button, false);
    });
}

extern "C" fn right_mouse_down(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        inner.button(event, PointerButton::Right, true);
    });
}

extern "C" fn right_mouse_up(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        inner.button(event, PointerButton::Right, false);
    });
}

fn other_button(event: &NSEvent) -> Option<PointerButton> {
    match event.button() {
        2 => Some(PointerButton::Middle),
        3 => Some(PointerButton::Back),
        4 => Some(PointerButton::Forward),
        _ => None,
    }
}

extern "C" fn other_mouse_down(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        if let Some(button) = other_button(event) {
            inner.button(event, button, true);
        }
    });
}

extern "C" fn other_mouse_up(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        if let Some(button) = other_button(event) {
            inner.button(event, button, false);
        }
    });
}

extern "C" fn mouse_moved(_: RawId, _: RawSel, event: RawId) {
    with_event(event, Inner::pointer_moved);
}

extern "C" fn mouse_exited(_: RawId, _: RawSel, _event: RawId) {
    with(|inner| {
        if inner.buttons.get() == 0 {
            inner.pointer_left();
        }
    });
}

extern "C" fn scroll_wheel(_: RawId, _: RawSel, event: RawId) {
    with_event(event, |inner, event| {
        let notch = if event.scroll_is_precise() {
            PIXELS_PER_NOTCH
        } else {
            1.0
        };
        // AppKit says how far the content moves: to the right is scrolling left.
        let dx = (-event.scroll_x() / notch) as f32;
        let dy = (event.scroll_y() / notch) as f32;
        if dx != 0.0 || dy != 0.0 {
            let (x, y) = inner.position(event);
            inner.push(Event::Wheel {
                dx: dx + 0.0,
                dy,
                x,
                y,
            });
        }
    });
}

// The window and the app

extern "C" fn window_should_close(_: RawId, _: RawSel, _: RawId) -> RawBool {
    with(|inner| inner.push(Event::CloseRequested)).map_or(YES, |()| NO)
}

extern "C" fn became_key(_: RawId, _: RawSel, _: RawId) {
    with(|inner| inner.focused(true));
}

extern "C" fn resigned_key(_: RawId, _: RawSel, _: RawId) {
    with(|inner| inner.focused(false));
}

extern "C" fn geometry_changed(_: RawId, _: RawSel, _: RawId) {
    with(Inner::update_geometry);
}

/// The app's appearance is the only value observed.
extern "C" fn observe(_: RawId, _: RawSel, _: RawId, _: RawId, _: RawId, _: *mut c_void) {
    with(Inner::update_color_scheme);
}

/// Quitting from the Dock, or logging out: the handler decides.
extern "C" fn should_terminate(_: RawId, _: RawSel, _: RawId) -> usize {
    const CANCEL: usize = 0;
    const NOW: usize = 1;
    with(|inner| inner.push(Event::CloseRequested)).map_or(NOW, |()| CANCEL)
}

extern "C" fn secure_state(_: RawId, _: RawSel, _: RawId) -> RawBool {
    YES
}
