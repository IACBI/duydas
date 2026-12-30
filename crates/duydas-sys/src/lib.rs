//! Operating-system bindings for Duydaş, written by hand instead of pulled from crates, and the
//! bindings to the two C libraries it vendors: libopus (ADR 0045) and Mbed TLS (ADR 0049).
//!
//! This is the only crate in the workspace allowed to use `unsafe`. Every block carries a
//! `SAFETY:` comment, does one unsafe operation, and is wrapped in a safe function.

pub mod access;
pub mod audio;
pub mod clock;
#[cfg(windows)]
mod com;
pub mod crypto;
#[cfg(target_os = "linux")]
mod dbus;
pub mod downloads;
pub mod files;
pub mod fonts;
pub mod held;
pub mod keychain;
pub mod locale;
pub mod motion;
#[cfg(target_os = "macos")]
mod objc;
pub mod opus;
pub mod poll;
pub mod stop;
pub mod tcp;
pub mod terminal;
pub mod udp;
pub mod wait;
pub mod window;
