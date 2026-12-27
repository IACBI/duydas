//! The parts of AppKit, Foundation and Core Animation the backend uses. Each selector has the
//! types the macOS SDK's headers declare for it; everything here belongs to the main thread.

use crate::objc::*;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct NSPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct NSSize {
    pub(super) width: f64,
    pub(super) height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct NSRect {
    pub(super) origin: NSPoint,
    pub(super) size: NSSize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NSRange {
    pub(super) location: usize,
    pub(super) length: usize,
}

impl NSRange {
    /// "No range": `NSNotFound`, which is `NSIntegerMax`.
    pub(super) const NONE: Self = Self {
        location: isize::MAX as usize,
        length: 0,
    };
}

plain!(NSPoint, NSSize, NSRect, NSRange);

classes! {
    NSObject = c"NSObject";
    NSString = c"NSString";
    NSAttributedString = c"NSAttributedString";
    NSArray = c"NSArray";
    NSNumber = c"NSNumber";
    NSMutableDictionary = c"NSMutableDictionary";
    NSDate = c"NSDate";
    NSUserDefaults = c"NSUserDefaults";
    NSApplication = c"NSApplication";
    NSDockTile = c"NSDockTile";
    NSWindow = c"NSWindow";
    NSView = c"NSView";
    NSScreen = c"NSScreen";
    NSEvent = c"NSEvent";
    NSCursor = c"NSCursor";
    NSAppearance = c"NSAppearance";
    NSTrackingArea = c"NSTrackingArea";
    NSTextInputContext = c"NSTextInputContext";
    NSPasteboard = c"NSPasteboard";
    CALayer = c"CALayer";
    CATransaction = c"CATransaction";
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSDefaultRunLoopMode: RawId;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSPasteboardTypeString: RawId;
    static NSPasteboardTypeFileURL: RawId;
    static NSAppearanceNameAqua: RawId;
    static NSAppearanceNameDarkAqua: RawId;
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}

/// Constant strings of the system's frameworks.
macro_rules! constants {
    ($($name:ident = $constant:ident;)*) => {$(
        pub(super) fn $name() -> NSString {
            // SAFETY: the framework sets its constants before any code of ours runs.
            let raw = unsafe { $constant };
            // SAFETY: the constant is a string that lives as long as the process.
            unsafe { FromObjc::from_raw(raw) }
        }
    )*};
}

constants! {
    default_run_loop_mode = NSDefaultRunLoopMode;
    pasteboard_type_string = NSPasteboardTypeString;
    pasteboard_type_file_url = NSPasteboardTypeFileURL;
    aqua = NSAppearanceNameAqua;
    dark_aqua = NSAppearanceNameDarkAqua;
}

/// `NSUTF8StringEncoding`.
const UTF8: usize = 4;

// Strings

impl NSString {
    pub(super) fn new(text: &str) -> Self {
        // SAFETY: every class has `alloc`, which takes nothing and returns an object.
        let raw: RawId = unsafe { ().send(class::<NSString>(), sel!(c"alloc")) };
        let args = (text.as_ptr(), text.len(), UTF8);
        // SAFETY: the initializer copies `length` bytes, which are valid UTF-8.
        let raw: RawId = unsafe { args.send(raw, sel!(c"initWithBytes:length:encoding:")) };
        // SAFETY: an initializer returns the reference `alloc` made.
        let id = unsafe { Id::owned(raw) };
        Self::from_id(id.expect("UTF-8 makes a string"))
    }

    /// The text; an unpaired surrogate becomes U+FFFD.
    pub(super) fn text(&self) -> String {
        let mut units = vec![0_u16; self.length()];
        let range = NSRange {
            location: 0,
            length: units.len(),
        };
        let args = (units.as_mut_ptr(), range);
        // SAFETY: writes as many units as the range is long, which the vector holds.
        unsafe { send::<()>(self.id().as_ptr(), sel!(c"getCharacters:range:"), args) };
        String::from_utf16_lossy(&units)
    }
}

methods!(NSString {
    length = c"length"() -> usize;
});

methods!(NSAttributedString {
    string = c"string"() -> NSString;
});

class_methods!(NSArray {
    of_event = c"arrayWithObject:"(event: &NSEvent) -> NSArray;
    of_string = c"arrayWithObject:"(string: &NSString) -> NSArray;
});

methods!(NSArray {
    adding = c"arrayByAddingObject:"(string: &NSString) -> NSArray;
});

// Settings

class_methods!(NSNumber {
    from_bool = c"numberWithBool:"(value: bool) -> NSNumber;
    from_usize = c"numberWithUnsignedInteger:"(value: usize) -> NSNumber;
});

class_methods!(NSMutableDictionary {
    new = c"dictionary"() -> NSMutableDictionary;
});

methods!(NSMutableDictionary {
    set = c"setObject:forKey:"(value: &NSNumber, key: &NSString) -> ();
    set_string = c"setObject:forKey:"(value: &NSString, key: &NSString) -> ();
});

class_methods!(NSUserDefaults {
    standard = c"standardUserDefaults"() -> NSUserDefaults;
});

methods!(NSUserDefaults {
    register = c"registerDefaults:"(defaults: &NSMutableDictionary) -> ();
});

class_methods!(NSDate {
    distant_future = c"distantFuture"() -> NSDate;
});

// The application

/// `NSApplicationActivationPolicyRegular`: an app with a Dock icon.
pub(super) const ACTIVATION_POLICY_REGULAR: isize = 0;
/// `NSInformationalRequest`: the icon in the Dock moves once.
pub(super) const INFORMATIONAL_REQUEST: usize = 10;
/// `NSEventMaskAny`.
pub(super) const ANY_EVENT: u64 = u64::MAX;

class_methods!(NSApplication {
    shared = c"sharedApplication"() -> NSApplication;
});

methods!(NSApplication {
    set_activation_policy = c"setActivationPolicy:"(policy: isize) -> bool;
    finish_launching = c"finishLaunching"() -> ();
    set_delegate = c"setDelegate:"(delegate: Option<&super::view::Delegate>) -> ();
    next_event = c"nextEventMatchingMask:untilDate:inMode:dequeue:"(
        mask: u64,
        until: &NSDate,
        mode: &NSString,
        dequeue: bool
    ) -> Option<NSEvent>;
    send_event = c"sendEvent:"(event: &NSEvent) -> ();
    post_event = c"postEvent:atStart:"(event: &NSEvent, at_start: bool) -> ();
    activate = c"activateIgnoringOtherApps:"(ignoring: bool) -> ();
    hide = c"hide:"(sender: Option<&NSObject>) -> ();
    dock_tile = c"dockTile"() -> NSDockTile;
    request_user_attention = c"requestUserAttention:"(kind: usize) -> isize;
    order_front_character_palette =
        c"orderFrontCharacterPalette:"(sender: Option<&NSObject>) -> ();
    key_window = c"keyWindow"() -> Option<NSWindow>;
    effective_appearance = c"effectiveAppearance"() -> NSAppearance;
    add_observer = c"addObserver:forKeyPath:options:context:"(
        observer: &super::view::Delegate,
        key_path: &NSString,
        options: usize,
        context: usize
    ) -> ();
});

methods!(NSDockTile {
    set_badge_label = c"setBadgeLabel:"(label: Option<&NSString>) -> ();
});

// Windows

/// Titled, closable, miniaturizable and resizable.
pub(super) const WINDOW_STYLE: usize = 0b1111;
/// `NSBackingStoreBuffered`.
pub(super) const BACKING_BUFFERED: usize = 2;
/// `NSWindowTabbingModeDisallowed`.
pub(super) const TABBING_DISALLOWED: isize = 2;
/// `NSWindowOcclusionStateVisible`.
pub(super) const OCCLUSION_VISIBLE: usize = 1 << 1;

initializers!(NSWindow {
    with_content_rect = c"initWithContentRect:styleMask:backing:defer:"(
        rect: NSRect,
        style: usize,
        backing: usize,
        defer: bool
    );
});

methods!(NSWindow {
    set_released_when_closed = c"setReleasedWhenClosed:"(released: bool) -> ();
    set_restorable = c"setRestorable:"(restorable: bool) -> ();
    set_tabbing_mode = c"setTabbingMode:"(mode: isize) -> ();
    set_title = c"setTitle:"(title: &NSString) -> ();
    set_appearance = c"setAppearance:"(appearance: Option<&NSAppearance>) -> ();
    set_content_min_size = c"setContentMinSize:"(size: NSSize) -> ();
    set_content_view = c"setContentView:"(view: Option<&super::view::View>) -> ();
    set_delegate = c"setDelegate:"(delegate: Option<&super::view::Delegate>) -> ();
    make_first_responder = c"makeFirstResponder:"(view: Option<&super::view::View>) -> bool;
    center = c"center"() -> ();
    make_key_and_order_front = c"makeKeyAndOrderFront:"(sender: Option<&NSObject>) -> ();
    order_out = c"orderOut:"(sender: Option<&NSObject>) -> ();
    miniaturize = c"miniaturize:"(sender: Option<&NSObject>) -> ();
    toggle_full_screen = c"toggleFullScreen:"(sender: Option<&NSObject>) -> ();
    close = c"close"() -> ();
    send_event = c"sendEvent:"(event: &NSEvent) -> ();
    scale = c"backingScaleFactor"() -> f64;
    occlusion_state = c"occlusionState"() -> usize;
    screen = c"screen"() -> Option<NSScreen>;
    rect_to_screen = c"convertRectToScreen:"(rect: NSRect) -> NSRect;
    rect_from_screen = c"convertRectFromScreen:"(rect: NSRect) -> NSRect;
    is_key = c"isKeyWindow"() -> bool;
    invalidate_cursor_rects = c"invalidateCursorRectsForView:"(view: &super::view::View) -> ();
});

methods!(NSScreen {
    max_frames_per_second = c"maximumFramesPerSecond"() -> isize;
});

class_methods!(NSAppearance {
    named = c"appearanceNamed:"(name: &NSString) -> Option<NSAppearance>;
});

methods!(NSAppearance {
    best_match = c"bestMatchFromAppearancesWithNames:"(names: &NSArray) -> Option<NSString>;
});

/// `NSTrackingArea` options: entering, leaving and moving, in the active app, over the visible
/// part of the view.
pub(super) const TRACKING: usize = 0x01 | 0x02 | 0x40 | 0x200;

initializers!(NSTrackingArea {
    with_rect = c"initWithRect:options:owner:userInfo:"(
        rect: NSRect,
        options: usize,
        owner: &super::view::View,
        info: Option<&NSObject>
    );
});

class_methods!(NSCursor {
    arrow = c"arrowCursor"() -> NSCursor;
    i_beam = c"IBeamCursor"() -> NSCursor;
    pointing_hand = c"pointingHandCursor"() -> NSCursor;
    resize_left_right = c"resizeLeftRightCursor"() -> NSCursor;
    resize_up_down = c"resizeUpDownCursor"() -> NSCursor;
    operation_not_allowed = c"operationNotAllowedCursor"() -> NSCursor;
});

methods!(NSTextInputContext {
    discard_marked_text = c"discardMarkedText"() -> ();
    invalidate_character_coordinates = c"invalidateCharacterCoordinates"() -> ();
});

// Events

/// `NSEventTypeKeyUp`.
pub(super) const KEY_UP: usize = 11;
/// `NSEventTypeApplicationDefined`.
pub(super) const APPLICATION_DEFINED: usize = 15;

/// `NSEventModifierFlags`: these and the ones that follow.
pub(super) const CAPS_LOCK: usize = 1 << 16;
pub(super) const SHIFT: usize = 1 << 17;
pub(super) const CONTROL: usize = 1 << 18;
pub(super) const OPTION: usize = 1 << 19;
pub(super) const COMMAND: usize = 1 << 20;

class_methods!(NSEvent {
    other = c"otherEventWithType:location:modifierFlags:timestamp:windowNumber:context:subtype:data1:data2:"(
        kind: usize,
        location: NSPoint,
        flags: usize,
        timestamp: f64,
        window: isize,
        context: Option<&NSObject>,
        subtype: i16,
        data1: isize,
        data2: isize
    ) -> Option<NSEvent>;
});

methods!(NSEvent {
    kind = c"type"() -> usize;
    flags = c"modifierFlags"() -> usize;
    location = c"locationInWindow"() -> NSPoint;
});

// Only key events have these; others throw.
methods!(NSEvent {
    key_code = c"keyCode"() -> u16;
    is_repeat = c"isARepeat"() -> bool;
    characters = c"characters"() -> Option<NSString>;
    characters_with = c"charactersByApplyingModifiers:"(flags: usize) -> Option<NSString>;
});

// Only mouse and scroll events have these; others throw.
methods!(NSEvent {
    button = c"buttonNumber"() -> isize;
    scroll_x = c"scrollingDeltaX"() -> f64;
    scroll_y = c"scrollingDeltaY"() -> f64;
    scroll_is_precise = c"hasPreciseScrollingDeltas"() -> bool;
});

// The clipboard

class_methods!(NSPasteboard {
    general = c"generalPasteboard"() -> NSPasteboard;
});

methods!(NSPasteboard {
    clear = c"clearContents"() -> isize;
    set_string = c"setString:forType:"(string: &NSString, kind: &NSString) -> bool;
    string = c"stringForType:"(kind: &NSString) -> Option<NSString>;
});

// Core Animation

class_methods!(CALayer {
    new = c"layer"() -> CALayer;
});

methods!(CALayer {
    set_opaque = c"setOpaque:"(opaque: bool) -> ();
    set_contents_scale = c"setContentsScale:"(scale: f64) -> ();
    set_contents = c"setContents:"(contents: &super::surface::Surface) -> ();
});

class_methods!(CATransaction {
    flush = c"flush"() -> ();
    begin = c"begin"() -> ();
    commit = c"commit"() -> ();
    set_disable_actions = c"setDisableActions:"(disabled: bool) -> ();
});
