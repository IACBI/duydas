//! What the user is told outside of the window: an icon in the notification area while there is
//! something, and the notification that belongs to it, as shellapi.h has them.

use super::ffi::{self, Handle};
use crate::window::Notice;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;

const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_INFO: u32 = 0x10;
const NIF_SHOWTIP: u32 = 0x80;

const NIIF_USER: u32 = 0x4;
const NIIF_NOSOUND: u32 = 0x10;
const NIIF_LARGE_ICON: u32 = 0x20;
const NIIF_RESPECT_QUIET_TIME: u32 = 0x80;

const NOTIFYICON_VERSION_4: u32 = 4;

/// The user chose the icon with the mouse, or with the keyboard.
const NIN_SELECT: u32 = 0x0400;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// The user clicked the notification.
const NIN_BALLOONUSERCLICK: u32 = 0x0400 + 5;

/// The only icon of the window.
const ID: u32 = 1;

#[repr(C)]
#[derive(Clone)]
pub(super) struct NotifyIconDataW {
    size: u32,
    hwnd: Handle,
    id: u32,
    flags: u32,
    callback_message: u32,
    icon: Handle,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    /// A union with a time that is not used any more.
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u32; 4],
    balloon_icon: Handle,
}

// The header packs it for 32-bit programs, which there are none of here.
const _: () = assert!(size_of::<NotifyIconDataW>() == 976);

impl NotifyIconDataW {
    fn new(hwnd: Handle, flags: u32) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            hwnd,
            id: ID,
            flags,
            callback_message: super::WM_APP_NOTICE,
            icon: 0,
            tip: [0; 128],
            state: 0,
            state_mask: 0,
            info: [0; 256],
            version: NOTIFYICON_VERSION_4,
            info_title: [0; 64],
            info_flags: 0,
            guid: [0; 4],
            balloon_icon: 0,
        }
    }
}

#[cfg(not(test))]
fn tell(message: u32, data: &NotifyIconDataW) -> bool {
    shell::tell(message, data)
}

#[cfg(test)]
use tests::tell;

mod shell {
    use super::NotifyIconDataW;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NotifyIconDataW) -> i32;
    }

    pub(super) fn tell(message: u32, data: &NotifyIconDataW) -> bool {
        // SAFETY: data is initialized, says its own size, and outlives the call.
        unsafe { Shell_NotifyIconW(message, data) != 0 }
    }
}

/// `text` in a field with a zero at its end. What does not fit is cut between two characters, with
/// an ellipsis.
fn field<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0; N];
    let room = N - 1;
    let units = |c: char| if c == '\0' { '\u{FFFD}' } else { c };
    if text.encode_utf16().nth(room).is_none() {
        for (to, unit) in out
            .iter_mut()
            .zip(text.chars().map(units).collect::<String>().encode_utf16())
        {
            *to = unit;
        }
        return out;
    }
    let mut at = 0;
    for c in text.chars().map(units) {
        // One place is for the ellipsis.
        if at + c.len_utf16() > room - 1 {
            break;
        }
        at += c.encode_utf16(&mut out[at..]).len();
    }
    out[at] = '…' as u16;
    out
}

/// Puts the icon there, which is `own` unless that is 0, or tells whether that failed, such as while the taskbar does not run.
pub(super) fn add(hwnd: Handle, title: &str, own: Handle) -> bool {
    let mut data = NotifyIconDataW::new(hwnd, NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
    data.icon = if own == 0 { icon() } else { own };
    data.tip = field(title);
    // It may be there still, if Windows did not hear that it was to go.
    if !tell(NIM_ADD, &data) && !tell(NIM_MODIFY, &data) {
        return false;
    }
    // Since version 4, the messages of the icon say that it was chosen, by whatever means.
    tell(NIM_SETVERSION, &data);
    true
}

/// Takes the notification back and leaves the icon. Otherwise the next one could wait until this one
/// had its time.
pub(super) fn hide(hwnd: Handle) -> bool {
    tell(NIM_MODIFY, &NotifyIconDataW::new(hwnd, NIF_INFO))
}

/// Shows a notification at the icon that is there, with the large icon `own` in it unless that is 0.
pub(super) fn show(hwnd: Handle, notice: &Notice, own: Handle) -> bool {
    let mut data = NotifyIconDataW::new(hwnd, NIF_INFO | NIF_TIP | NIF_SHOWTIP);
    data.tip = field(&notice.title);
    data.info_title = field(&notice.title);
    // Without a text there would be no notification.
    data.info = field(if notice.text.is_empty() {
        " "
    } else {
        &notice.text
    });
    data.info_flags = NIIF_RESPECT_QUIET_TIME;
    if own != 0 {
        data.info_flags |= NIIF_USER | NIIF_LARGE_ICON;
        data.balloon_icon = own;
    }
    if notice.is_quiet {
        data.info_flags |= NIIF_NOSOUND;
    }
    tell(NIM_MODIFY, &data)
}

/// Takes the icon away, and its notification.
pub(super) fn remove(hwnd: Handle) -> bool {
    tell(NIM_DELETE, &NotifyIconDataW::new(hwnd, 0))
}

/// Whether the user chose the icon or its notification, from the second argument of its message.
pub(super) fn is_chosen(lparam: isize) -> bool {
    let event = u32::from(super::loword(lparam as usize));
    matches!(event, NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK)
}

fn icon() -> Handle {
    // SAFETY: IDI_APPLICATION is a system icon's id passed as MAKEINTRESOURCE. It is shared, so
    // nobody frees it.
    unsafe { ffi::LoadIconW(0, std::ptr::without_provenance(ffi::IDI_APPLICATION)) }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    thread_local! {
        /// What the taskbar was told, or `None` while it does not run. Tests do not show anything
        /// on the desktop that they run on.
        pub(in super::super) static TOLD: RefCell<Option<Vec<String>>> =
            const { RefCell::new(Some(Vec::new())) };
        /// The thread's window talks to the real one.
        pub(in super::super) static IS_REAL: Cell<bool> = const { Cell::new(false) };
        /// The taskbar has the icon.
        pub(in super::super) static HAS_ICON: Cell<bool> = const { Cell::new(false) };
    }

    pub(in super::super) fn told() -> Vec<String> {
        TOLD.with_borrow_mut(|told| told.as_mut().map(std::mem::take).unwrap_or_default())
    }

    pub(super) fn tell(message: u32, data: &NotifyIconDataW) -> bool {
        if IS_REAL.get() {
            return shell::tell(message, data);
        }
        let text = |units: &[u16]| {
            let end = units.iter().position(|unit| *unit == 0);
            String::from_utf16(&units[..end.expect("a zero at the end")]).expect("whole characters")
        };
        assert_eq!((data.size, data.id), (976, ID));
        if TOLD.with_borrow(Option::is_none) {
            return false;
        }
        let had_icon = HAS_ICON.get();
        match message {
            NIM_ADD => HAS_ICON.set(true),
            NIM_DELETE => HAS_ICON.set(false),
            _ => {}
        }
        if had_icon == (message == NIM_ADD) {
            return false;
        }
        let line = match message {
            NIM_ADD => format!("add {}", text(&data.tip)),
            NIM_SETVERSION => format!("version {}", data.version),
            NIM_MODIFY if data.flags & NIF_INFO == 0 => format!("change {}", text(&data.tip)),
            NIM_MODIFY if data.info[0] == 0 => "hide".to_owned(),
            NIM_MODIFY => format!(
                "show {}: {}{}",
                text(&data.info_title),
                text(&data.info),
                if data.info_flags & NIIF_NOSOUND == 0 {
                    ""
                } else {
                    " (quiet)"
                }
            ),
            NIM_DELETE => "remove".to_owned(),
            _ => panic!("{message}"),
        };
        TOLD.with_borrow_mut(|told| told.as_mut().map(|told| told.push(line)).is_some())
    }

    #[test]
    fn long_texts_are_cut_between_characters() {
        let text = |units: &[u16]| {
            let end = units
                .iter()
                .position(|unit| *unit == 0)
                .expect("a zero at the end");
            String::from_utf16(&units[..end]).expect("whole characters")
        };
        assert_eq!(text(&field::<8>("")), "");
        assert_eq!(text(&field::<8>("abcdefg")), "abcdefg");
        assert_eq!(text(&field::<8>("abcdefgh")), "abcdef…");
        // An emoji takes two places.
        assert_eq!(text(&field::<8>("abcde😀")), "abcde😀");
        assert_eq!(text(&field::<8>("abcde😀f")), "abcde…");
        assert_eq!(text(&field::<8>("a\0b")), "a\u{FFFD}b");
        assert_eq!(text(&field::<8>("a\0bcdefgh")), "a\u{FFFD}bcde…");
    }
}
