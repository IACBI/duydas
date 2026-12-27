//! Files that the user drops on the window, as shellapi.h has it.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;

use super::ffi::Handle;

/// Asks for the number of files.
const COUNT: u32 = u32::MAX;

#[link(name = "shell32")]
unsafe extern "system" {
    fn DragAcceptFiles(window: Handle, accepts: i32);
    fn DragQueryFileW(files: usize, index: u32, path: *mut u16, length: u32) -> u32;
    fn DragFinish(files: usize);
}

/// Whether the system lets the user drop files here.
pub(super) fn accept(hwnd: Handle, accepts: bool) {
    // SAFETY: plain values, of a window that is there.
    unsafe { DragAcceptFiles(hwnd, i32::from(accepts)) };
}

/// The files of a `WM_DROPFILES`.
///
/// # Safety
///
/// `files` is the first argument of that message, which is not used after this.
pub(super) unsafe fn take(files: usize) -> Vec<PathBuf> {
    // SAFETY: the caller gives such a handle, and nothing is written.
    let count = unsafe { DragQueryFileW(files, COUNT, ptr::null_mut(), 0) };
    let path = |index| {
        // SAFETY: as above.
        let length = unsafe { DragQueryFileW(files, index, ptr::null_mut(), 0) };
        let length = length.saturating_add(1);
        let mut path = vec![0_u16; length as usize];
        // SAFETY: the buffer has room for what the system said, and the zero after it.
        let written = unsafe { DragQueryFileW(files, index, path.as_mut_ptr(), length) };
        path.truncate(written as usize);
        PathBuf::from(OsString::from_wide(&path))
    };
    let paths = (0..count).map(path);
    let paths = paths.filter(|path| !path.as_os_str().is_empty()).collect();
    // SAFETY: the receiver frees it, once.
    unsafe { DragFinish(files) };
    paths
}
