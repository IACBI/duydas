//! Operating-system bindings for Duydaş, written by hand instead of pulled from crates.
//!
//! This is the only crate in the workspace allowed to use `unsafe`. Every block carries a
//! `SAFETY:` comment, does one unsafe operation, and is wrapped in a safe function.

pub mod access;
pub mod audio;
#[cfg(windows)]
mod com;
#[cfg(target_os = "linux")]
mod dbus;
pub mod fonts;
pub mod locale;
#[cfg(target_os = "macos")]
mod objc;
pub mod opus;
pub mod window;
