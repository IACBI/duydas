//! Linux: the X server where the session is one of X11, and the desktop's portal on Wayland, where a
//! program does not learn of keys that are not for its window.

use std::env;

use super::{Choice, Key, Looking, Tell, Why};
use crate::window::X11Keyboard;

use portal::Shortcut;

#[path = "portal.rs"]
mod portal;

#[derive(Debug)]
pub(super) enum Watch {
    X11 { _looking: Looking },
    Wayland { _shortcut: Shortcut },
}

impl Watch {
    pub(super) fn start(key: Option<Key>, purpose: &str, tell: Tell) -> Self {
        if is_wayland() {
            return Self::Wayland {
                _shortcut: Shortcut::start(key, purpose, tell),
            };
        }
        Self::X11 {
            _looking: Looking::start(move || on_x11(key), tell),
        }
    }
}

fn on_x11(key: Option<Key>) -> Result<impl FnMut() -> bool, Why> {
    let key = key.filter(|key| on_x11_keyboards().any(|it| it == *key));
    let (keysym, evdev) = key.and_then(codes).ok_or(Why::NoKey)?;
    let mut keyboard = X11Keyboard::open(keysym, evdev).ok_or(Why::Unsupported)?;
    Ok(move || keyboard.is_down())
}

/// Also for a window over XWayland, whose X server does not see the keys of other windows.
fn is_wayland() -> bool {
    let is_set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
    is_set("WAYLAND_DISPLAY") || env::var_os("XDG_SESSION_TYPE").is_some_and(|it| it == "wayland")
}

pub(super) fn choice() -> Choice {
    if is_wayland() {
        return Choice::System;
    }
    Choice::Keys(on_x11_keyboards().collect())
}

/// The usual layouts have the microphone's key and those of the touchpad on F20 to F23, so that the
/// desktop would do something of its own.
fn on_x11_keyboards() -> impl Iterator<Item = Key> {
    let keys = (1..=19).chain([24]).map(Key::F);
    keys.chain([Key::RightControl, Key::ScrollLock])
}

/// The keysym (`keysymdef.h`), and the evdev code (`input-event-codes.h`) for a layout that has
/// something else on the key, as many have on F13 to F24.
fn codes(key: Key) -> Option<(u32, u8)> {
    Some(match key {
        Key::F(number @ 1..=24) => {
            let evdev = match number {
                1..=10 => 58 + number,
                11 | 12 => 76 + number,
                _ => 170 + number,
            };
            (0xffbd + u32::from(number), evdev)
        }
        Key::F(_) => return None,
        Key::RightControl => (0xffe4, 97),
        Key::ScrollLock => (0xff14, 70),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_key_has_its_codes() {
        for (key, expected) in [
            (Key::F(1), (0xffbe, 59)),
            (Key::F(10), (0xffc7, 68)),
            (Key::F(11), (0xffc8, 87)),
            (Key::F(12), (0xffc9, 88)),
            (Key::F(13), (0xffca, 183)),
            (Key::F(24), (0xffd5, 194)),
            (Key::RightControl, (0xffe4, 97)),
            (Key::ScrollLock, (0xff14, 70)),
        ] {
            assert_eq!(codes(key), Some(expected), "{key}");
        }
        assert_eq!((codes(Key::F(0)), codes(Key::F(25))), (None, None));
        assert!(on_x11_keyboards().all(|key| codes(key).is_some()));
    }

    /// Also if the settings have one from another system.
    #[test]
    fn a_key_that_the_desktop_uses_itself_is_none() {
        for key in [None, Some(Key::F(20)), Some(Key::F(23))] {
            assert_eq!(on_x11(key).err(), Some(Why::NoKey), "{key:?}");
        }
    }
}
