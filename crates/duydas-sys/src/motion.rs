//! Whether things may move on the screen by themselves: not if the user has asked their system for less
//! motion, and not while the computer runs on its battery.
//!
//! - Windows: `SystemParametersInfoW` (user32) and `GetSystemPowerStatus` (kernel32).
//! - macOS: `NSWorkspace`, and `IOPSGetTimeRemainingEstimate` (IOKit).
//! - Linux: the desktop's settings portal, which the window listens to, and
//!   `/sys/class/power_supply`.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// For so long an answer holds, but for what the portal tells by itself.
const KNOWN_FOR: Duration = Duration::from_secs(10);

/// Whether things may move by themselves now. It may be asked for each frame. The answer can be ten
/// seconds old, as most systems have to be asked for it.
pub fn is_welcome() -> bool {
    static KNOWN: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let is_unwelcome = match *known {
        Some((asked, answer)) if asked.elapsed() < KNOWN_FOR => answer,
        _ => {
            let answer = platform::is_unwelcome() || platform::is_on_battery();
            *known = Some((Instant::now(), answer));
            answer
        }
    };
    drop(known);
    !is_unwelcome && !is_told()
}

/// Whether the desktop has told that the user wants less motion.
fn is_told() -> bool {
    #[cfg(target_os = "linux")]
    return platform::is_reduced();
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    /// `ACLineStatus` without a cable. Others are with one, and not known.
    const OFFLINE: u8 = 0;

    /// `SYSTEM_POWER_STATUS`.
    #[repr(C)]
    #[derive(Default)]
    struct PowerStatus {
        line: u8,
        battery_flag: u8,
        battery_percent: u8,
        saver: u8,
        seconds_left: u32,
        seconds_when_full: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, data: *mut c_void, change: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
    }

    pub(super) fn is_unwelcome() -> bool {
        let mut is_animated = 1_i32;
        // SAFETY: this action writes a BOOL to the data, which is a live i32, and changes nothing.
        let done = unsafe {
            let data = (&raw mut is_animated).cast();
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, data, 0)
        };
        done != 0 && is_animated == 0
    }

    pub(super) fn is_on_battery() -> bool {
        let mut status = PowerStatus::default();
        // SAFETY: the status is live and has the layout of `SYSTEM_POWER_STATUS`.
        let done = unsafe { GetSystemPowerStatus(&raw mut status) };
        done != 0 && status.line == OFFLINE
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use crate::objc::*;

    /// `kIOPSTimeRemainingUnlimited`: there is a cable. While it is not known how long the battery lasts
    /// it is another number below zero.
    const UNLIMITED: f64 = -2.0;

    classes! {
        NSWorkspace = c"NSWorkspace";
    }

    class_methods!(NSWorkspace {
        shared = c"sharedWorkspace"() -> NSWorkspace;
    });

    methods!(NSWorkspace {
        reduces_motion = c"accessibilityDisplayShouldReduceMotion"() -> bool;
    });

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    // Checked against IOPowerSources.h.
    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        safe fn IOPSGetTimeRemainingEstimate() -> f64;
    }

    pub(super) fn is_unwelcome() -> bool {
        NSWorkspace::shared().reduces_motion()
    }

    pub(super) fn is_on_battery() -> bool {
        IOPSGetTimeRemainingEstimate() != UNLIMITED
    }
}

#[cfg(target_os = "linux")]
pub(crate) use platform::{NO_ANIMATIONS, REDUCED};

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// What the portal says of less motion.
    pub(crate) static REDUCED: AtomicBool = AtomicBool::new(false);
    /// Whether GNOME's own setting is off. Portals before 1.21 only tell that one.
    pub(crate) static NO_ANIMATIONS: AtomicBool = AtomicBool::new(false);

    pub(super) fn is_reduced() -> bool {
        REDUCED.load(Ordering::Relaxed) || NO_ANIMATIONS.load(Ordering::Relaxed)
    }

    /// The portal tells of it by itself.
    pub(super) fn is_unwelcome() -> bool {
        false
    }

    pub(super) fn is_on_battery() -> bool {
        is_drained(Path::new("/sys/class/power_supply"))
    }

    /// Whether a battery in this folder of the kernel's runs down that is not a mouse's or the like.
    fn is_drained(supplies: &Path) -> bool {
        let supplies = fs::read_dir(supplies).into_iter().flatten().flatten();
        supplies.map(|it| it.path()).any(|supply| {
            let is = |name: &str, value: &str| {
                fs::read_to_string(supply.join(name)).is_ok_and(|it| it.trim() == value)
            };
            is("type", "Battery") && is("status", "Discharging") && !is("scope", "Device")
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_computers_own_battery_counts() {
            let folder = format!("duydas-power-{}", std::process::id());
            let folder = std::env::temp_dir().join(folder);
            let supply = |name: &str, files: &[(&str, &str)]| {
                let supply = folder.join(name);
                fs::create_dir_all(&supply).expect("a folder");
                for (name, value) in files {
                    fs::write(supply.join(name), format!("{value}\n")).expect("written");
                }
            };
            assert!(!is_drained(&folder));
            supply("AC", &[("type", "Mains"), ("online", "0")]);
            let mouse = [
                ("type", "Battery"),
                ("status", "Discharging"),
                ("scope", "Device"),
            ];
            supply("hidpp_battery_0", &mouse);
            supply("BAT0", &[("type", "Battery"), ("status", "Charging")]);
            assert!(!is_drained(&folder));
            supply("BAT0", &[("status", "Discharging")]);
            assert!(is_drained(&folder));
            fs::remove_dir_all(&folder).expect("removed");
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    pub(super) fn is_unwelcome() -> bool {
        false
    }

    pub(super) fn is_on_battery() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    /// What the answer is depends on the computer.
    #[test]
    fn every_system_answers() {
        let _ = super::is_welcome();
    }
}
