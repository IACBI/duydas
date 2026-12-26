//! Keyboard layouts, and input that other programs cannot read.

use super::*;

type CfRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: CfRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
    fn CFEqual(one: CfRef, other: CfRef) -> u8;
    fn CFRelease(object: CfRef);
    fn CFRetain(object: CfRef) -> CfRef;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: CfRef;
    fn TISCopyCurrentKeyboardInputSource() -> CfRef;
    fn TISCreateInputSourceList(properties: CfRef, all: u8) -> CfRef;
    fn TISGetInputSourceProperty(source: CfRef, property: CfRef) -> CfRef;
    fn TISEnableInputSource(source: CfRef) -> i32;
    fn TISSelectInputSource(source: CfRef) -> i32;
    fn IsSecureEventInputEnabled() -> u8;
}

/// Where the French layout has a dead key.
const CIRCUMFLEX: u16 = 0x21;

/// The user's input source, which comes back when this is dropped.
struct Chosen(CfRef);

impl Chosen {
    /// Chooses the layout with this name for the whole session.
    fn new(name: &str) -> Self {
        // SAFETY: no preconditions on the main thread.
        let before = Self(unsafe { TISCopyCurrentKeyboardInputSource() });
        let name = string(name);
        // SAFETY: no properties are asked for, and all sources that are installed.
        let all = unsafe { TISCreateInputSourceList(ptr::null(), 1) };
        // SAFETY: a live array.
        let count = unsafe { CFArrayGetCount(all) };
        let source = (0..count).find_map(|at| {
            // SAFETY: within the array.
            let source = unsafe { CFArrayGetValueAtIndex(all, at) };
            // SAFETY: the framework sets its constants before any code of ours runs.
            let property = unsafe { kTISPropertyInputSourceID };
            // SAFETY: a live source, and one of the names of its properties.
            let id = unsafe { TISGetInputSourceProperty(source, property) };
            // SAFETY: two live strings: an `NSString` is a `CFString`.
            (!id.is_null() && unsafe { CFEqual(id, name.id().as_ptr().cast_const()) } != 0).then(
                || {
                    // SAFETY: a live source, which outlives the array so.
                    unsafe { CFRetain(source) }
                },
            )
        });
        // SAFETY: this function made it.
        unsafe { CFRelease(all) };
        let source = source.expect("every Mac has the layout");
        // SAFETY: a live source.
        assert_eq!(unsafe { TISEnableInputSource(source) }, 0);
        // SAFETY: the same.
        assert_eq!(unsafe { TISSelectInputSource(source) }, 0);
        // SAFETY: it was retained above.
        unsafe { CFRelease(source) };
        before
    }
}

impl Drop for Chosen {
    fn drop(&mut self) {
        // SAFETY: a live source.
        unsafe { TISSelectInputSource(self.0) };
        // SAFETY: the copy is this value's.
        unsafe { CFRelease(self.0) };
    }
}

const E: u16 = 0x0E;

fn press(view: &View, code: u16, flags: usize, text: &str) {
    view.key_down(&key(code, flags, text, true));
}

/// What came of these keys in a field without an input method: what was typed, and a sign for each
/// of the other events that matter here.
fn typed(keys: fn(&View)) -> String {
    let events = play(move |cx| {
        cx.set_ime_allowed(false);
        keys(&view());
    });
    let sign = |event| match event {
        Event::Char(c) => Some(c),
        Event::PointerButton { pressed: true, .. } => Some('.'),
        Event::Focused(false) => Some('!'),
        Event::Key(KeyEvent { key, modifiers, .. }) => match key {
            Key::Enter => Some('\n'),
            Key::Tab => Some('\t'),
            Key::ArrowLeft => Some('←'),
            Key::Backspace => Some('<'),
            Key::ImeProcess => Some('_'),
            Key::Character(_) if modifiers.logo => Some('⌘'),
            _ => None,
        },
        _ => None,
    };
    events.into_iter().filter_map(sign).collect()
}

/// It changes the keyboard of whoever is signed in, so it runs in CI only.
pub(super) fn dead_keys() {
    if std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none() {
        return;
    }
    let _chosen = Chosen::new("com.apple.keylayout.French");
    let composed = typed(|view| {
        press(view, CIRCUMFLEX, 0, "");
        press(view, E, 0, "e");
        press(view, E, 0, "e");
        press(view, CIRCUMFLEX, SHIFT, "");
        press(view, E, SHIFT, "E");
        press(view, CIRCUMFLEX, 0, "");
        press(view, E, CAPS_LOCK, "E");
    });
    assert_eq!(composed, "êeËÊ");
    let held = typed(|view| {
        press(view, CIRCUMFLEX, 0, "");
        for _ in 0..3 {
            view.key_down(&repeated(CIRCUMFLEX, ""));
        }
        press(view, E, 0, "e");
    });
    assert_eq!(held, "ê", "held down");
    let alone = typed(|view| {
        press(view, CIRCUMFLEX, 0, "");
        press(view, 0x31, 0, " ");
        press(view, CIRCUMFLEX, 0, "");
        press(view, 0x07, 0, "x");
        press(view, CIRCUMFLEX, 0, "");
        press(view, CIRCUMFLEX, 0, "");
        press(view, 0x31, 0, " ");
    });
    assert_eq!(alone, "^^x^^", "on no letter");
    let taken_back = typed(|view| {
        press(view, E, 0, "e");
        press(view, CIRCUMFLEX, 0, "");
        press(view, 0x33, 0, "\u{7F}");
        press(view, E, 0, "e");
        press(view, 0x33, 0, "\u{7F}");
    });
    assert_eq!(taken_back, "e_e<");
    // Nobody sees that it waits, so whatever ends the wait has to type it.
    let ended = typed(|view| {
        for (code, flags, text) in [
            (0x24, 0, "\r"),
            (0x24, 0, "^\r"),
            (0x30, 0, "\t"),
            (0x30, SHIFT, "\u{19}"),
            (0x7B, 0, "\u{F702}"),
            (0x09, COMMAND, "v"),
        ] {
            press(view, CIRCUMFLEX, 0, "");
            press(view, code, flags, text);
        }
        press(view, CIRCUMFLEX, 0, "");
        let window = window_and_view().0;
        let number = window.number();
        let at = NSPoint { x: 10.0, y: 20.0 };
        view.mouse_down(&NSEvent::mouse(1, at, 0, 0.0, number, None, 0, 1, 1.0));
        press(view, CIRCUMFLEX, 0, "");
        let delegate = window.delegate().expect("the window has one");
        delegate.resigned_key(None);
    });
    assert_eq!(ended, "^\n^\n^\t^\t^←^⌘^.^!");
    let other_layout = typed(|view| {
        press(view, CIRCUMFLEX, 0, "");
        let _chosen = Chosen::new("com.apple.keylayout.US");
        press(view, E, 0, "e");
    });
    assert_eq!(other_layout, "^e");
    // TEMPORARY: how often, and for how long, is the layout not the one that was chosen last?
    let mut late = Vec::new();
    for round in 0..60 {
        typed(|view| {
            press(view, CIRCUMFLEX, 0, "");
            let _chosen = Chosen::new("com.apple.keylayout.US");
            press(view, E, 0, "e");
        });
        let at_once = is_current("com.apple.keylayout.French");
        let first = typed(|view| {
            press(view, CIRCUMFLEX, 0, "");
            press(view, E, 0, "ê");
        });
        let since = std::time::Instant::now();
        let mut plays = 0;
        while !is_current("com.apple.keylayout.French") && plays < 40 {
            typed(|_| {});
            plays += 1;
        }
        if !at_once || first != "ê" || plays > 0 {
            late.push(format!(
                "{round}: at once {at_once}, {first:?}, {plays} plays, {:?}",
                since.elapsed()
            ));
        }
    }
    let mut steady = 0;
    for _ in 0..60 {
        steady += u32::from(
            typed(|view| {
                press(view, CIRCUMFLEX, 0, "");
                press(view, E, 0, "ê");
            }) != "ê",
        );
    }
    panic!(
        "PROBE late {} of 60: {late:#?}; without a change of layout {steady} of 60",
        late.len()
    );
}

fn is_current(name: &str) -> bool {
    // SAFETY: no preconditions on the main thread.
    let now = unsafe { TISCopyCurrentKeyboardInputSource() };
    // SAFETY: the framework sets its constants before any code of ours runs.
    let property = unsafe { kTISPropertyInputSourceID };
    // SAFETY: a live source, and one of the names of its properties.
    let id = unsafe { TISGetInputSourceProperty(now, property) };
    // SAFETY: two live strings.
    let same = unsafe { CFEqual(id, string(name).id().as_ptr().cast_const()) } != 0;
    // SAFETY: the copy is this function's.
    unsafe { CFRelease(now) };
    same
}

#[allow(dead_code)]
fn rest() {
    let by_a_program = typed(|view| {
        press(view, 0, 0, "gizli");
        press(view, CIRCUMFLEX, 0, "");
        press(view, 0, 0, "ß");
        press(view, CIRCUMFLEX, 0, "");
        press(view, E, 0, "ê");
        press(view, E, 0, "e");
    });
    assert_eq!(by_a_program, "gizli^ßêe");
}

/// Whether any program keeps the keys for itself.
fn is_secure() -> bool {
    // SAFETY: no preconditions on the main thread.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

pub(super) fn secure_input() {
    if is_secure() {
        // Another program has it on, such as a terminal, and nobody can tell them apart.
        assert!(
            std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none(),
            "nothing else runs in CI"
        );
        return;
    }
    play(|cx| {
        let window = window_and_view().0;
        let delegate = window.delegate().expect("the window has one");
        delegate.became_key(None);
        assert!(!is_secure());
        cx.set_secret_input(true);
        assert!(is_secure());
        cx.set_secret_input(true);
        cx.set_secret_input(false);
        assert!(!is_secure(), "in another field");
        cx.set_secret_input(true);
        delegate.resigned_key(None);
        assert!(!is_secure(), "in another program");
        delegate.became_key(None);
        assert!(is_secure());
    });
    assert!(!is_secure(), "the window is gone");
}
