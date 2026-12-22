//! What `tls.c` calls to have the system judge a server's certificates.

use std::ffi::{CStr, c_char, c_void};
use std::slice;

#[cfg(target_os = "macos")]
use super::macos as system;
#[cfg(windows)]
use super::windows as system;

/// Certificates in DER that are trusted instead of the system's authorities, for tests.
pub(in super::super) type Anchors = Vec<Vec<u8>>;

/// Why the system refuses a server. The numbers are those of `tls.c`'s `enum reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Refusal {
    Untrusted = 1,
    WrongName = 2,
    Expired = 3,
    #[cfg(target_os = "macos")]
    NotYetValid = 4,
    Unfit = 5,
    Revoked = 10,
    /// The system could not judge it.
    Broken = -1,
}

/// Judges the certificates, the server's own first, for `name` at a time in seconds since 1970.
/// Without a name, that is left to the caller. Gives 0, or the number of a [`Refusal`].
///
/// # Safety
///
/// `context` is null or points to [`Anchors`]. `certificates` and `lengths` have `count` elements
/// each, of which every pointer is readable for its length. `name` is null or ends with a NUL.
/// All of it stays as it is during the call.
pub(in super::super) unsafe extern "C" fn judge(
    context: *const c_void,
    certificates: *const *const u8,
    lengths: *const usize,
    count: usize,
    name: *const c_char,
    seconds: i64,
) -> i32 {
    // SAFETY: the caller says that it is null or points to anchors that stay as they are.
    let anchors = unsafe { context.cast::<Anchors>().as_ref() };
    // SAFETY: the caller says that there are `count` pointers.
    let starts = unsafe { slice::from_raw_parts(certificates, count) };
    // SAFETY: the caller says that there are `count` lengths.
    let lengths = unsafe { slice::from_raw_parts(lengths, count) };
    let certificates: Vec<&[u8]> = starts
        .iter()
        .zip(lengths)
        .map(|(&start, &length)| {
            // SAFETY: the caller says that each is readable for its length.
            unsafe { slice::from_raw_parts(start, length) }
        })
        .collect();
    let name = if name.is_null() {
        None
    } else {
        // SAFETY: the caller says that it ends with a NUL.
        match unsafe { CStr::from_ptr(name) }.to_str() {
            Ok(name) => Some(name),
            Err(_) => return Refusal::Broken as i32,
        }
    };
    match system::judge(anchors, &certificates, name, seconds) {
        Ok(()) => 0,
        Err(refusal) => refusal as i32,
    }
}
