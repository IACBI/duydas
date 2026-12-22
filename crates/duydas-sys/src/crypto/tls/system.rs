//! Whom the operating system trusts (ADR 0062). Windows and macOS judge a server's certificates
//! themselves; elsewhere the authorities are read from the distribution's file.

#[cfg(any(windows, target_os = "macos"))]
mod judge;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(any(windows, target_os = "macos"))]
pub(super) use judge::{Anchors, judge};
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) use unix::authorities;
