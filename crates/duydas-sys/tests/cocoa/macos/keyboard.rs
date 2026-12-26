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

fn press(view: &View, code: u16, flags: usize, text: &str) {
    view.key_down(&key(code, flags, text, true));
}

/// It changes the keyboard of whoever is signed in, so it runs in CI only.
pub(super) fn dead_keys() {
    if std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none() {
        return;
    }
    let _chosen = Chosen::new("com.apple.keylayout.French");
    let typed = |keys: fn(&View)| {
        let events = play(move |cx| {
            cx.set_ime_allowed(false);
            keys(&view());
        });
        let mut said = String::new();
        for event in events {
            match event {
                Event::Char(c) => said.push(c),
                Event::Key(KeyEvent { key, .. }) => match key {
                    Key::Enter => said.push('\n'),
                    Key::Backspace => said.push('<'),
                    Key::ImeProcess => said.push('_'),
                    _ => {}
                },
                _ => {}
            }
        }
        said
    };
    assert_eq!(
        typed(|view| {
            press(view, CIRCUMFLEX, 0, "");
            press(view, 0x0E, 0, "e");
            press(view, 0x0E, 0, "e");
            press(view, CIRCUMFLEX, SHIFT, "");
            press(view, 0x0E, SHIFT, "E");
        }),
        "êeË"
    );
    assert_eq!(
        typed(|view| {
            press(view, CIRCUMFLEX, 0, "");
            press(view, 0x31, 0, " ");
            press(view, CIRCUMFLEX, 0, "");
            press(view, 0x24, 0, "\r");
        }),
        "^^\n",
        "alone"
    );
    assert_eq!(
        typed(|view| {
            press(view, 0x0E, 0, "e");
            press(view, CIRCUMFLEX, 0, "");
            press(view, 0x33, 0, "\u{7F}");
            press(view, 0x0E, 0, "e");
            press(view, 0x33, 0, "\u{7F}");
        }),
        "e_e<",
        "taken back"
    );
    assert_eq!(
        typed(|view| {
            press(view, 0, 0, "gizli");
            press(view, CIRCUMFLEX, 0, "");
            press(view, 0, 0, "ß");
            press(view, 0x0E, 0, "e");
        }),
        "gizliße",
        "a program types it"
    );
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
