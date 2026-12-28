//! Whether one key is down, whichever window has the keyboard (ADR 0118).

use std::ffi::c_char;

use super::conn::Conn;
use super::ffi::{self, KeyCode, KeySym};

/// A connection of its own, which only looks at this key.
#[derive(Debug)]
pub(crate) struct Keyboard {
    conn: Conn,
    key: KeyCode,
}

impl Keyboard {
    /// The key that has this keysym without Shift, or else the one with this evdev code. None without
    /// an X server.
    pub(crate) fn open(keysym: u32, evdev: u8) -> Option<Self> {
        let conn = Conn::open(ffi::xlib()?)?;
        // From here on it is closed whatever happens.
        let mut keyboard = Self { conn, key: 0 };
        let conn = &keyboard.conn;
        let named = (8..=KeyCode::MAX).find(|&key| {
            // SAFETY: an open display, a code that X keyboards can have, and the first group and
            // level.
            let has = unsafe { (conn.x.XkbKeycodeToKeysym)(conn.dpy, key, 0, 0) };
            has == KeySym::from(keysym)
        });
        // X's codes are the evdev ones and 8.
        keyboard.key = named.or_else(|| evdev.checked_add(8))?;
        Some(keyboard)
    }

    pub(crate) fn is_down(&mut self) -> bool {
        // A bit for each key. There is no question about only one.
        let mut keys: [c_char; 32] = [0; 32];
        // SAFETY: an open display, and room for the 32 bytes that the call writes.
        unsafe { (self.conn.x.XQueryKeymap)(self.conn.dpy, keys.as_mut_ptr()) };
        let byte = keys[usize::from(self.key / 8)] as u8;
        byte & (1 << (self.key % 8)) != 0
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.conn.close();
    }
}
