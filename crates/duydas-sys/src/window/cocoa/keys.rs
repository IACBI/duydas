//! Keys: their names, scan codes and modifiers.

use super::appkit::{COMMAND, CONTROL, NSEvent, OPTION, SHIFT};
use crate::window::{Key, KeyEvent, Modifiers};

/// The scan code a PC keyboard sends for each macOS key code, or 0.
#[rustfmt::skip]
const SCAN_CODES: [u16; 128] = [
    0x1E, 0x1F, 0x20, 0x21, 0x23, 0x22, 0x2C, 0x2D, 0x2E, 0x2F, 0x56, 0x30, 0x10, 0x11, 0x12, 0x13,
    0x15, 0x14, 0x02, 0x03, 0x04, 0x05, 0x07, 0x06, 0x0D, 0x0A, 0x08, 0x0C, 0x09, 0x0B, 0x1B, 0x18,
    0x16, 0x1A, 0x17, 0x19, 0x1C, 0x26, 0x24, 0x28, 0x25, 0x27, 0x2B, 0x33, 0x35, 0x31, 0x32, 0x34,
    0x0F, 0x39, 0x29, 0x0E, 0, 0x01, 0xE05C, 0xE05B, 0x2A, 0x3A, 0x38, 0x1D, 0x36, 0xE038, 0xE01D, 0,
    0x68, 0x53, 0, 0x37, 0, 0x4E, 0, 0x45, 0xE030, 0xE02E, 0xE020, 0xE035, 0xE01C, 0, 0x4A, 0x69,
    0x6A, 0x59, 0x52, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x6B, 0x48, 0x49, 0x7D, 0x73, 0x7E,
    0x3F, 0x40, 0x41, 0x3D, 0x42, 0x43, 0x71, 0x57, 0x72, 0x64, 0x67, 0x65, 0, 0x44, 0xE05D, 0x58,
    0, 0x66, 0xE052, 0xE047, 0xE049, 0xE053, 0x3E, 0xE04F, 0x3C, 0xE051, 0x3B, 0xE04B, 0xE04D, 0xE050, 0xE048, 0,
];

pub(super) fn scan_code(code: u16) -> u16 {
    SCAN_CODES.get(usize::from(code)).copied().unwrap_or(0)
}

pub(super) fn modifiers(flags: usize) -> Modifiers {
    Modifiers {
        shift: flags & SHIFT != 0,
        control: flags & CONTROL != 0,
        alt: flags & OPTION != 0,
        logo: flags & COMMAND != 0,
    }
}

/// Decodes a key-down or key-up event.
pub(super) fn key_event(event: &NSEvent, pressed: bool) -> KeyEvent {
    let code = event.key_code();
    let flags = event.flags();
    let with = |flags: usize| event.characters_with(flags)?.text().chars().next();
    KeyEvent {
        key: name(code, flags & COMMAND != 0, with),
        scancode: scan_code(code),
        pressed,
        repeat: pressed && event.is_repeat(),
        modifiers: modifiers(flags),
    }
}

/// The key a key code names. `with` says which character the key types with only the given
/// modifiers held.
fn name(code: u16, command: bool, with: impl Fn(usize) -> Option<char>) -> Key {
    match code {
        0x24 | 0x4C => Key::Enter,
        0x30 => Key::Tab,
        0x31 => Key::Space,
        0x33 => Key::Backspace,
        0x35 => Key::Escape,
        // Help, where PC keyboards have Insert.
        0x72 => Key::Insert,
        0x73 => Key::Home,
        0x74 => Key::PageUp,
        0x75 => Key::Delete,
        0x77 => Key::End,
        0x79 => Key::PageDown,
        0x7B => Key::ArrowLeft,
        0x7C => Key::ArrowRight,
        0x7D => Key::ArrowDown,
        0x7E => Key::ArrowUp,
        0x36 | 0x37 => Key::Logo,
        0x38 | 0x3C => Key::Shift,
        0x39 => Key::CapsLock,
        0x3A | 0x3D => Key::Alt,
        0x3B | 0x3E => Key::Control,
        0x6E => Key::ContextMenu,
        0x7A => Key::F(1),
        0x78 => Key::F(2),
        0x63 => Key::F(3),
        0x76 => Key::F(4),
        0x60 => Key::F(5),
        0x61 => Key::F(6),
        0x62 => Key::F(7),
        0x64 => Key::F(8),
        0x65 => Key::F(9),
        0x6D => Key::F(10),
        0x67 => Key::F(11),
        0x6F => Key::F(12),
        0x69 => Key::F(13),
        0x6B => Key::F(14),
        0x71 => Key::F(15),
        0x6A => Key::F(16),
        0x40 => Key::F(17),
        0x4F => Key::F(18),
        0x50 => Key::F(19),
        0x5A => Key::F(20),
        // The keypad, as on Windows.
        0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4E | 0x51..=0x59 | 0x5B | 0x5C => {
            Key::Other(u32::from(code))
        }
        _ => character(code, command, with).map_or(Key::Other(u32::from(code)), Key::Character),
    }
}

/// The letter or digit a key stands for in shortcuts.
fn character(code: u16, command: bool, with: impl Fn(usize) -> Option<char>) -> Option<char> {
    let shortcut = |c: Option<char>| {
        c.map(|c| c.to_ascii_lowercase())
            .filter(char::is_ascii_alphanumeric)
    };
    // Some layouts type other letters while Command is held, meant for shortcuts.
    if command && let Some(c) = shortcut(with(COMMAND)) {
        return Some(c);
    }
    let base = with(0);
    if let Some(c) = shortcut(base) {
        return Some(c);
    }
    // Digits that need Shift, as on French keyboards.
    if let Some(digit) = with(SHIFT).filter(char::is_ascii_digit) {
        return Some(digit);
    }
    if base.is_some_and(|c| c.is_ascii()) {
        return None;
    }
    // Other scripts: the Latin letters they give shortcuts, or the ones printed on US keyboards.
    shortcut(with(COMMAND)).or_else(|| us_character(code))
}

/// What a key types on a US keyboard, if a letter or digit.
fn us_character(code: u16) -> Option<char> {
    let scan = usize::from(scan_code(code));
    let (first, row): (usize, &[u8]) = match scan {
        0x02..=0x0B => (0x02, b"1234567890"),
        0x10..=0x19 => (0x10, b"qwertyuiop"),
        0x1E..=0x26 => (0x1E, b"asdfghjkl"),
        0x2C..=0x32 => (0x2C, b"zxcvbnm"),
        _ => return None,
    };
    row.get(scan - first).copied().map(char::from)
}

/// The modifier key a flags-changed event is about, and whether it is down now.
pub(super) fn modifier_key(code: u16, flags: usize) -> Option<(Key, bool)> {
    // Flags for the left and the right key, next to the one for both (`IOLLEvent.h`).
    let (key, either, left, right) = match code {
        0x38 | 0x3C => (Key::Shift, SHIFT, 0x2, 0x4),
        0x3B | 0x3E => (Key::Control, CONTROL, 0x1, 0x2000),
        0x3A | 0x3D => (Key::Alt, OPTION, 0x20, 0x40),
        0x37 | 0x36 => (Key::Logo, COMMAND, 0x8, 0x10),
        _ => return None,
    };
    let this = if matches!(code, 0x38 | 0x3B | 0x3A | 0x37) {
        left
    } else {
        right
    };
    // Events other programs make may lack the flags that tell the keys apart.
    let pressed = flags & either != 0 && (flags & (left | right) == 0 || flags & this != 0);
    Some((key, pressed))
}

/// The characters of typed text that are text: neither control characters nor the private ones
/// AppKit uses for function and arrow keys.
pub(super) fn typed(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(|c| !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layout from what a key types alone, with Shift and with Command.
    fn layout(
        base: Option<char>,
        shift: Option<char>,
        command: Option<char>,
    ) -> impl Fn(usize) -> Option<char> {
        move |flags| match flags {
            0 => base,
            SHIFT => shift,
            COMMAND => command,
            _ => None,
        }
    }

    #[test]
    fn keys_are_named_by_the_layout() {
        let qwerty = layout(Some('a'), Some('A'), Some('a'));
        assert_eq!(name(0x00, false, qwerty), Key::Character('a'));
        let french_two = layout(Some('é'), Some('2'), Some('é'));
        assert_eq!(name(0x13, false, french_two), Key::Character('2'));
        let semicolon = layout(Some(';'), Some(':'), Some(';'));
        assert_eq!(name(0x29, false, semicolon), Key::Other(0x29));
        let russian = layout(Some('ф'), Some('Ф'), Some('a'));
        assert_eq!(name(0x00, false, russian), Key::Character('a'));
        let greek = layout(Some('α'), Some('Α'), Some('α'));
        assert_eq!(name(0x00, false, greek), Key::Character('a'));
        let turkish = layout(Some('ı'), Some('I'), Some('ı'));
        assert_eq!(name(0x22, false, turkish), Key::Character('i'));
        let dead = layout(None, None, None);
        assert_eq!(name(0x21, false, dead), Key::Other(0x21));
        let dvorak_qwerty = || layout(Some('o'), Some('O'), Some('s'));
        assert_eq!(name(0x01, false, dvorak_qwerty()), Key::Character('o'));
        assert_eq!(name(0x01, true, dvorak_qwerty()), Key::Character('s'));
        let nothing = || layout(None, None, None);
        assert_eq!(name(0x4C, false, nothing()), Key::Enter);
        assert_eq!(name(0x53, false, nothing()), Key::Other(0x53));
        assert_eq!(name(0x200, false, nothing()), Key::Other(0x200));
    }

    #[test]
    fn scan_codes_are_those_of_pc_keyboards() {
        assert_eq!(scan_code(0x00), 0x1E, "A");
        assert_eq!(scan_code(0x24), 0x1C, "Return");
        assert_eq!(scan_code(0x4C), 0xE01C, "keypad Enter");
        assert_eq!(scan_code(0x7E), 0xE048, "up");
        assert_eq!(scan_code(0x200), 0);
        let mut seen = std::collections::HashSet::new();
        for scan in SCAN_CODES.into_iter().filter(|&s| s != 0) {
            assert!(seen.insert(scan), "{scan:#x} twice");
        }
    }

    #[test]
    fn modifier_keys_are_told_apart() {
        assert_eq!(modifier_key(0x38, SHIFT | 0x2), Some((Key::Shift, true)));
        assert_eq!(modifier_key(0x38, SHIFT | 0x4), Some((Key::Shift, false)));
        assert_eq!(modifier_key(0x3C, SHIFT | 0x4), Some((Key::Shift, true)));
        assert_eq!(modifier_key(0x38, SHIFT), Some((Key::Shift, true)));
        assert_eq!(modifier_key(0x37, 0), Some((Key::Logo, false)));
        assert_eq!(modifier_key(0x00, 0), None);
    }

    #[test]
    fn typed_text_has_no_control_characters() {
        let text: String = typed("a\r\u{F700}ü\u{7F}😀").collect();
        assert_eq!(text, "aü😀");
    }
}
