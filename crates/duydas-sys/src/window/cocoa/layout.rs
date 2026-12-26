//! What a key types by the keyboard's layout alone, where no input method may take part, and
//! input that other programs cannot read. All of it belongs to the main thread.
//!
//! Checked against the SDK's `TextInputSources.h`, `UnicodeUtilities.h`, `CFData.h`, `Events.h` and
//! `CarbonEventsCore.h`.

use std::ffi::c_void;
use std::ptr::NonNull;

use super::appkit::{CAPS_LOCK, COMMAND, CONTROL, OPTION, SHIFT};

type CfRef = *const c_void;

const KEY_ACTION_DOWN: u16 = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFEqual(one: CfRef, other: CfRef) -> u8;
    fn CFRelease(object: CfRef);
    fn CFDataGetBytePtr(data: CfRef) -> *const u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: CfRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CfRef;
    fn TISGetInputSourceProperty(source: CfRef, property: CfRef) -> CfRef;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        room: usize,
        length: *mut usize,
        text: *mut u16,
    ) -> i32;
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

/// A keyboard layout. Two are the same if they are the same input source.
#[derive(Debug)]
pub(super) struct Layout(NonNull<c_void>);

impl Layout {
    /// The one that the user types with now, or that is behind their input method.
    pub(super) fn current() -> Option<Self> {
        // SAFETY: no preconditions on the main thread.
        let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
        NonNull::new(source.cast_mut()).map(Self)
    }

    /// What the key types with these modifiers. `dead` is the state that dead keys before it left,
    /// 0 if there were none, and becomes that after this key.
    ///
    /// It is empty if the key types nothing, or the layout does not say.
    pub(super) fn translate(&self, code: u16, flags: usize, dead: &mut u32) -> String {
        let before = std::mem::take(dead);
        // SAFETY: the framework sets its constants before any code of ours runs.
        let property = unsafe { kTISPropertyUnicodeKeyLayoutData };
        // SAFETY: a live input source and one of the names of its properties.
        let data = unsafe { TISGetInputSourceProperty(self.0.as_ptr(), property) };
        if data.is_null() {
            return String::new();
        }
        // SAFETY: the property is a `CFData`, which lives as long as the source.
        let layout = unsafe { CFDataGetBytePtr(data) };
        // SAFETY: no preconditions on the main thread.
        let keyboard = unsafe { LMGetKbdType() };
        let mut units = [0_u16; 16];
        let mut length = 0;
        *dead = before;
        // SAFETY: the data is a layout, the text has room for as many units as it says, and the
        // rest are places for one value each.
        let status = unsafe {
            UCKeyTranslate(
                layout.cast(),
                code,
                KEY_ACTION_DOWN,
                modifiers(flags),
                u32::from(keyboard),
                0,
                dead,
                units.len(),
                &raw mut length,
                units.as_mut_ptr(),
            )
        };
        if status != 0 {
            *dead = 0;
            length = 0;
        }
        String::from_utf16_lossy(&units[..length.min(units.len())])
    }

    /// The accent that dead keys left, by itself: what Space types after them.
    pub(super) fn accent(&self, mut dead: u32) -> String {
        const SPACE: u16 = 0x31;
        let mut text = self.translate(SPACE, 0, &mut dead);
        // Where a layout has nothing for the two together, the space comes after the accent.
        if text.chars().count() > 1 && text.ends_with(' ') {
            text.pop();
        }
        text
    }
}

impl PartialEq for Layout {
    fn eq(&self, other: &Self) -> bool {
        // SAFETY: two live objects.
        unsafe { CFEqual(self.0.as_ptr(), other.0.as_ptr()) != 0 }
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        // SAFETY: the copy is this value's.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

/// The modifiers as `UCKeyTranslate` wants them: those of a Carbon event, eight bits to the right.
fn modifiers(flags: usize) -> u32 {
    [COMMAND, SHIFT, CAPS_LOCK, OPTION, CONTROL]
        .into_iter()
        .zip(0..)
        .filter(|(flag, _)| flags & flag != 0)
        .fold(0, |all, (_, bit)| all | 1 << bit)
}

/// Turns on, or off again, that only the app with the keyboard's focus gets the keys. The system
/// counts how often it was turned on. Says whether that worked.
pub(super) fn set_secure_input(on: bool) -> bool {
    let status = if on {
        // SAFETY: no preconditions on the main thread.
        unsafe { EnableSecureEventInput() }
    } else {
        // SAFETY: the same.
        unsafe { DisableSecureEventInput() }
    };
    status == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_are_those_of_carbon() {
        assert_eq!(modifiers(0), 0);
        assert_eq!(modifiers(SHIFT), 0x200 >> 8);
        assert_eq!(modifiers(CAPS_LOCK | OPTION), (0x400 | 0x800) >> 8);
        assert_eq!(modifiers(COMMAND | CONTROL), (0x100 | 0x1000) >> 8);
    }
}
