//! Windows: `GetAsyncKeyState`, which is asked about one key. Checked against `winuser.h`.

use super::{Choice, Key, Looking, Tell, Why};

const VK_F1: i32 = 0x70;
const VK_SCROLL: i32 = 0x91;
const VK_RCONTROL: i32 = 0xA3;

#[link(name = "user32")]
unsafe extern "system" {
    safe fn GetAsyncKeyState(virtual_key: i32) -> i16;
}

#[derive(Debug)]
pub(super) struct Watch {
    _looking: Looking,
}

impl Watch {
    pub(super) fn start(key: Option<Key>, _: &str, tell: Tell) -> Self {
        let open = move || {
            let key = key.and_then(virtual_key).ok_or(Why::NoKey)?;
            // The lowest bit, for a press since the last time, is not to be relied on.
            Ok(move || GetAsyncKeyState(key) < 0)
        };
        Self {
            _looking: Looking::start(open, tell),
        }
    }
}

pub(super) fn choice() -> Choice {
    let keys = (1..=24).map(Key::F);
    Choice::Keys(keys.chain([Key::RightControl, Key::ScrollLock]).collect())
}

fn virtual_key(key: Key) -> Option<i32> {
    match key {
        Key::F(number @ 1..=24) => Some(VK_F1 + i32::from(number) - 1),
        Key::F(_) => None,
        Key::RightControl => Some(VK_RCONTROL),
        Key::ScrollLock => Some(VK_SCROLL),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::super::Event;
    use super::*;

    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 2;

    /// `INPUT` with a `KEYBDINPUT`, which is shorter than the `MOUSEINPUT` that gives the union its
    /// size.
    #[repr(C)]
    struct Input {
        kind: u32,
        key: KeyboardInput,
        rest: [u32; 2],
    }

    #[repr(C)]
    struct KeyboardInput {
        virtual_key: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra: usize,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    }

    fn press(key: i32, down: bool) {
        let input = Input {
            kind: INPUT_KEYBOARD,
            key: KeyboardInput {
                virtual_key: u16::try_from(key).expect("small"),
                scan: 0,
                flags: if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                extra: 0,
            },
            rest: [0; 2],
        };
        let size = i32::try_from(size_of::<Input>()).expect("small");
        // SAFETY: one INPUT of the size that is given, which the call only reads.
        assert_eq!(unsafe { SendInput(1, &raw const input, size) }, 1);
    }

    #[test]
    fn each_key_has_its_code() {
        let Choice::Keys(keys) = choice() else {
            panic!("the app decides");
        };
        assert_eq!(keys.len(), 26);
        assert!(keys.iter().all(|&key| virtual_key(key).is_some()));
        assert_eq!(virtual_key(Key::F(8)), Some(0x77));
        assert_eq!(virtual_key(Key::F(24)), Some(0x87));
        assert_eq!(virtual_key(Key::F(0)), None);
        assert_eq!(virtual_key(Key::F(25)), None);
        assert_eq!(
            size_of::<Input>(),
            if cfg!(target_pointer_width = "64") {
                40
            } else {
                28
            }
        );
    }

    /// It presses keys that whoever is at the computer could notice, so it runs in CI only.
    #[test]
    fn a_real_key_is_seen_without_a_window() {
        const LONG: Duration = Duration::from_secs(10);
        if std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none() {
            return;
        }
        for (key, other) in [(Key::F(24), 0x86), (Key::RightControl, 0xA2)] {
            let (say, told) = channel();
            let tell = move |event| {
                let _ = say.send(event);
            };
            let watch = super::super::Watch::start(Some(key), "", tell);
            let code = virtual_key(key).expect("a key");
            press(other, true);
            assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
            press(code, true);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
            press(other, false);
            assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
            press(code, false);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(false)));
            drop(watch);
        }
        let (say, told) = channel();
        let tell = move |event| {
            let _ = say.send(event);
        };
        let _watch = super::super::Watch::start(None, "", tell);
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Lost(Why::NoKey)));
    }
}
