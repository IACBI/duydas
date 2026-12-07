//! Keysyms and keycodes to [`Key`]s, scan codes and text.

use std::ffi::c_uint;

use super::super::{Key, Modifiers};
use super::ffi::{CONTROL_MASK, KeySym, SHIFT_MASK};

/// A modifier key's class, for tracking which are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum ModifierKey {
    Shift,
    Control,
    Alt,
    Logo,
}

/// The key a keysym names. `base` is the key's keysym without Shift or Num Lock, which names
/// letter and digit keys; `actual` is the keysym the layout produced, which names the rest, so
/// keypad keys are navigation keys or digits as Num Lock says.
pub(in crate::window) fn key(base: KeySym, actual: KeySym) -> Key {
    if let Some(c) = shortcut_char(base) {
        return Key::Character(c);
    }
    match actual {
        0xff0d | 0xff8d => Key::Enter,
        0xff09 | 0xfe20 | 0xff89 => Key::Tab,
        0x0020 | 0xff80 => Key::Space,
        0xff08 => Key::Backspace,
        0xff1b => Key::Escape,
        0xffff | 0xff9f => Key::Delete,
        0xff63 | 0xff9e => Key::Insert,
        0xff50 | 0xff95 => Key::Home,
        0xff57 | 0xff9c => Key::End,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xff51 | 0xff96 => Key::ArrowLeft,
        0xff53 | 0xff98 => Key::ArrowRight,
        0xff52 | 0xff97 => Key::ArrowUp,
        0xff54 | 0xff99 => Key::ArrowDown,
        0xffe1 | 0xffe2 => Key::Shift,
        0xffe3 | 0xffe4 => Key::Control,
        // AltGr is the Alt key that types other characters, as on Windows.
        0xffe7..=0xffea => Key::Alt,
        0xffeb | 0xffec => Key::Logo,
        0xffe5 => Key::CapsLock,
        0xff67 => Key::ContextMenu,
        // F1 is 0xffbe, F24 is 0xffd5.
        f @ 0xffbe..=0xffd5 => Key::F(u8::try_from(f - 0xffbe + 1).unwrap_or(0)),
        other => {
            if let Some(c) = shortcut_char(actual) {
                return Key::Character(c);
            }
            Key::Other(u32::try_from(other).unwrap_or(u32::MAX))
        }
    }
}

/// The lowercase ASCII letter or digit a keysym names, as shortcuts use it.
fn shortcut_char(keysym: KeySym) -> Option<char> {
    let c = char::from_u32(u32::try_from(keysym).ok()?)?;
    (c.is_ascii_alphanumeric()).then(|| c.to_ascii_lowercase())
}

/// The modifier class of a key, if it is a modifier.
pub(in crate::window) fn modifier_key(keysym: KeySym) -> Option<ModifierKey> {
    match keysym {
        0xffe1 | 0xffe2 => Some(ModifierKey::Shift),
        0xffe3 | 0xffe4 => Some(ModifierKey::Control),
        0xffe7..=0xffea => Some(ModifierKey::Alt),
        0xffeb | 0xffec => Some(ModifierKey::Logo),
        _ => None,
    }
}

/// The modifiers a core state reports, with Alt and the logo key at the masks the server's
/// modifier map gives them.
pub(super) fn modifiers(state: c_uint, alt_mask: c_uint, logo_mask: c_uint) -> Modifiers {
    Modifiers {
        shift: state & SHIFT_MASK != 0,
        control: state & CONTROL_MASK != 0,
        alt: alt_mask != 0 && state & alt_mask != 0,
        logo: logo_mask != 0 && state & logo_mask != 0,
    }
}

/// The PC (set 1) scan code of an evdev key code (X keycode minus 8), as Windows reports it:
/// extended keys have `0xE000` set. Keys set 1 has no code for get a code of their own above
/// `0x8000`, so each physical key still has one.
pub(in crate::window) fn scancode(evdev: u32) -> u16 {
    let extended = match evdev {
        1..=88 => return u16::try_from(evdev).unwrap_or(0),
        // Japanese keyboards' keys.
        89 => return 0x73,
        92 => return 0x79,
        93 => return 0x70,
        94 => return 0x7b,
        124 => return 0x7d,
        // F13 to F23, then F24.
        183..=193 => return u16::try_from(evdev - 183 + 0x64).unwrap_or(0),
        194 => return 0x76,
        96 => 0x1c,
        97 => 0x1d,
        98 => 0x35,
        99 => 0x37,
        100 => 0x38,
        102 => 0x47,
        103 => 0x48,
        104 => 0x49,
        105 => 0x4b,
        106 => 0x4d,
        107 => 0x4f,
        108 => 0x50,
        109 => 0x51,
        110 => 0x52,
        111 => 0x53,
        125 => 0x5b,
        126 => 0x5c,
        127 => 0x5d,
        _ => return 0x8000 | u16::try_from(evdev & 0x7fff).unwrap_or(0),
    };
    0xe000 | extended
}

/// The character a keysym types, for when no input method context exists: Latin-1 keysyms
/// are their code points, `0x0100_0000 + U` keysyms are Unicode, the legacy ones in between
/// (Turkish `ğ` is `0x02bb`) come from xorgproto's table, and keypad keys are `0xff80` plus
/// their ASCII character, except the keypad's space.
pub(super) fn keysym_char(keysym: KeySym) -> Option<char> {
    let code = u32::try_from(keysym).ok()?;
    match code {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(code),
        0x0100..=0x20ff => super::keysyms::legacy_char(code),
        0xff80 => Some(' '),
        0xffaa..=0xffb9 | 0xffbd => char::from_u32(code - 0xff80),
        0x0100_0100..=0x0110_ffff => char::from_u32(code - 0x0100_0000),
        _ => None,
    }
}

/// Whether a typed character is text, not a control character a key already reports.
pub(in crate::window) fn is_text(c: char) -> bool {
    !c.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named_by_layout() {
        // 'k' on a layout that has it, whatever Shift does.
        assert_eq!(key(0x6b, 0x4b), Key::Character('k'));
        assert_eq!(key(0x31, 0x21), Key::Character('1'));
        // Keypad keys follow Num Lock.
        assert_eq!(key(0xff95, 0xff95), Key::Home);
        assert_eq!(key(0xff95, 0xffb7), Key::Other(0xffb7));
        assert_eq!(key(0xff09, 0xfe20), Key::Tab, "Shift+Tab");
        assert_eq!(key(0xff8d, 0xff8d), Key::Enter);
        assert_eq!(key(0xffbe, 0xffbe), Key::F(1));
        assert_eq!(key(0xffd5, 0xffd5), Key::F(24));
        // AltGr chooses characters; it is no shortcut modifier, and no Alt key to a toolkit
        // that opens menus on Alt.
        assert_eq!(key(0xfe03, 0xfe03), Key::Other(0xfe03), "AltGr");
        assert_eq!(modifier_key(0xfe03), None);
        // A key whose base keysym is not ASCII (Turkish ı) but whose layout gives one.
        assert_eq!(key(0x2b9, 0x2b9), Key::Other(0x2b9));
    }

    #[test]
    fn scan_codes_match_windows() {
        assert_eq!(scancode(28), 0x1c, "Enter");
        assert_eq!(scancode(96), 0xe01c, "keypad Enter");
        assert_eq!(scancode(30), 0x1e, "A");
        assert_eq!(scancode(111), 0xe053, "Delete");
        assert_eq!(scancode(125), 0xe05b, "left logo");
        assert_eq!(scancode(183), 0x64, "F13");
        assert_eq!(scancode(193), 0x6e, "F23");
        assert_eq!(scancode(194), 0x76, "F24");
        assert_eq!(scancode(93), 0x70, "katakana/hiragana");
        assert_eq!(scancode(92), 0x79, "henkan");
        assert_eq!(scancode(94), 0x7b, "muhenkan");
        assert_eq!(scancode(89), 0x73, "ro");
        assert_eq!(scancode(124), 0x7d, "yen");
        assert_eq!(scancode(240), 0x80f0, "a key set 1 has no code for");
        assert_ne!(scancode(240), scancode(241));
        // The extended keys, as Windows reports them.
        let extended = [
            (97, 0xe01d, "right Control"),
            (98, 0xe035, "keypad divide"),
            (99, 0xe037, "print screen"),
            (100, 0xe038, "right Alt"),
            (102, 0xe047, "Home"),
            (103, 0xe048, "Up"),
            (104, 0xe049, "Page Up"),
            (105, 0xe04b, "Left"),
            (106, 0xe04d, "Right"),
            (107, 0xe04f, "End"),
            (108, 0xe050, "Down"),
            (109, 0xe051, "Page Down"),
            (110, 0xe052, "Insert"),
            (126, 0xe05c, "right logo"),
            (127, 0xe05d, "menu"),
        ];
        for (evdev, code, name) in extended {
            assert_eq!(scancode(evdev), code, "{name}");
        }
        assert_eq!(scancode(1), 0x01, "Escape");
        assert_eq!(scancode(88), 0x58, "F12");
        assert_eq!(scancode(184), 0x65, "F14");
    }

    #[test]
    fn modifier_keys_are_classified() {
        for (keysym, class) in [
            (0xffe1, ModifierKey::Shift),
            (0xffe2, ModifierKey::Shift),
            (0xffe3, ModifierKey::Control),
            (0xffe4, ModifierKey::Control),
            (0xffe7, ModifierKey::Alt),
            (0xffea, ModifierKey::Alt),
            (0xffeb, ModifierKey::Logo),
            (0xffec, ModifierKey::Logo),
        ] {
            assert_eq!(modifier_key(keysym), Some(class), "{keysym:#x}");
        }
        assert_eq!(modifier_key(0xffe5), None, "Caps Lock");
        assert_eq!(modifier_key(0xfe03), None, "AltGr");
    }

    #[test]
    fn keysyms_type_latin1_and_unicode() {
        assert_eq!(keysym_char(0x61), Some('a'));
        assert_eq!(keysym_char(0xe7), Some('ç'));
        assert_eq!(keysym_char(0x0100_011f), Some('ğ'));
        assert_eq!(keysym_char(0x0100_6771), Some('東'));
        assert_eq!(keysym_char(0x0101_f600), Some('😀'));
        assert_eq!(keysym_char(0xff0d), None);
        // Legacy keysyms: Turkish, Polish, Cyrillic, Greek, Hebrew, kana, Hangul.
        assert_eq!(keysym_char(0x02bb), Some('ğ'));
        assert_eq!(keysym_char(0x01ba), Some('ş'));
        assert_eq!(keysym_char(0x02b9), Some('ı'));
        assert_eq!(keysym_char(0x02a9), Some('İ'));
        assert_eq!(keysym_char(0x01b1), Some('ą'));
        assert_eq!(keysym_char(0x06c6), Some('ф'));
        assert_eq!(keysym_char(0x07e1), Some('α'));
        assert_eq!(keysym_char(0x0ce0), Some('א'));
        assert_eq!(keysym_char(0x04b1), Some('ア'));
        assert_eq!(keysym_char(0x0ebf), Some('ㅏ'));
        assert_eq!(keysym_char(0x20ac), Some('€'));
        assert_eq!(keysym_char(0x0100), None, "no keysym there");
        // The keypad, with Num Lock on.
        assert_eq!(keysym_char(0xffb7), Some('7'));
        assert_eq!(keysym_char(0xffae), Some('.'));
        assert_eq!(keysym_char(0xffab), Some('+'));
        assert_eq!(keysym_char(0xffbd), Some('='));
        assert_eq!(keysym_char(0xff80), Some(' '));
        assert_eq!(keysym_char(0xff8d), None, "KP_Enter is a key, not text");
        assert!(!is_text('\r') && !is_text('\u{7f}') && is_text('ı'));
    }

    #[test]
    fn modifiers_follow_the_map() {
        let m = modifiers(SHIFT_MASK | 0x08 | 0x40, 0x08, 0x40);
        assert!(m.shift && m.alt && m.logo && !m.control);
        assert!(!modifiers(0x08, 0, 0).alt, "no Alt in the map");
    }
}
