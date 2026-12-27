//! The system's font files: mapping them into memory and, on Linux, finding them.

#[cfg(target_os = "linux")]
mod fontconfig;

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

#[cfg(target_os = "linux")]
pub use fontconfig::find;

/// A face in a font file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    /// The font file.
    pub path: PathBuf,
    /// The face's place in a font collection; 0 in other files.
    pub index: u32,
    /// The font family.
    pub family: String,
}

/// What a font should be like.
#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    /// Font families, or fontconfig's names for kinds of them such as `sans-serif`, best first.
    pub families: &'a [&'a str],
    /// Heavier than regular, for headings.
    pub semibold: bool,
    /// The language the text is in, such as `ja`; the system's when none.
    pub language: Option<&'a str>,
    /// Characters the font must have.
    pub covers: &'a str,
    /// Whether its glyphs are to have colors of their own, as emoji do. Others are never given
    /// where this is not asked for, and the other way around.
    pub colored: bool,
}

/// A font file's contents, mapped into memory: only what is read takes up memory, which programs
/// that use the font share. A file is mapped once and stays mapped.
///
/// This is for fonts the system has installed. Those are replaced when they change rather than
/// written to; reading a mapped file that was cut short ends the program, here as in any that
/// shows text.
///
/// # Errors
/// When the file cannot be opened or mapped.
pub fn map(path: &Path) -> io::Result<&'static [u8]> {
    static MAPPED: Mutex<Option<HashMap<PathBuf, &'static [u8]>>> = Mutex::new(None);
    let mut mapped = MAPPED.lock().unwrap_or_else(PoisonError::into_inner);
    let mapped = mapped.get_or_insert_default();
    if let Some(&data) = mapped.get(path) {
        return Ok(data);
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // No slice is longer than `isize::MAX`.
    let len = isize::try_from(metadata.len())
        .map_err(|_| io::ErrorKind::FileTooLarge)?
        .unsigned_abs();
    // An empty file cannot be mapped.
    let data = if len == 0 {
        &[]
    } else {
        platform::map(&file, len)?
    };
    mapped.insert(path.to_owned(), data);
    Ok(data)
}

// Where pointers are 64 bits wide, `off_t` is too.
#[cfg(all(unix, target_pointer_width = "64"))]
mod platform {
    use std::ffi::{c_int, c_void};
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    const PROT_READ: c_int = 1;
    const MAP_PRIVATE: c_int = 2;

    unsafe extern "C" {
        fn mmap(
            address: *mut c_void,
            length: usize,
            protection: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
    }

    pub(super) fn map(file: &File, len: usize) -> io::Result<&'static [u8]> {
        // SAFETY: a new mapping of an open file, at an address the system picks.
        let address = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if address.addr() == usize::MAX {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the mapping is readable, as long as the file, and never unmapped; installed
        // fonts do not change (see `map` in the parent module).
        Ok(unsafe { std::slice::from_raw_parts(address.cast(), len) })
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    const PAGE_READONLY: u32 = 2;
    const FILE_MAP_READ: u32 = 4;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileMappingW(
            file: *mut c_void,
            attributes: *const c_void,
            protection: u32,
            size_high: u32,
            size_low: u32,
            name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            mapping: *mut c_void,
            access: u32,
            offset_high: u32,
            offset_low: u32,
            length: usize,
        ) -> *mut c_void;
    }

    pub(super) fn map(file: &File, len: usize) -> io::Result<&'static [u8]> {
        // SAFETY: the file is open; no attributes, its own size, and no name.
        let mapping = unsafe {
            CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle this function just made, and is the only owner of.
        let mapping = unsafe { OwnedHandle::from_raw_handle(mapping) };
        // SAFETY: the mapping is open, and `len` is the size it was made with or, if the file
        // grew since, less. The view keeps the mapping open.
        let address = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_READ, 0, 0, len) };
        if address.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the view is readable, `len` bytes long, and never unmapped; Windows keeps a
        // mapped file from being cut short.
        Ok(unsafe { std::slice::from_raw_parts(address.cast(), len) })
    }
}

#[cfg(not(any(all(unix, target_pointer_width = "64"), windows)))]
mod platform {
    use std::fs::File;
    use std::io::{self, Read};

    pub(super) fn map(mut file: &File, len: usize) -> io::Result<&'static [u8]> {
        let mut data = Vec::with_capacity(len);
        file.read_to_end(&mut data)?;
        Ok(data.leak())
    }
}

#[cfg(test)]
mod tests {
    use super::map;

    #[test]
    fn files_map_once() {
        let path = std::env::temp_dir().join(format!("duydas-map-{}", std::process::id()));
        let text = "ş".repeat(5000);
        std::fs::write(&path, &text).expect("a file to map");
        let data = map(&path).expect("it maps");
        assert_eq!(data, text.as_bytes());
        assert!(std::ptr::eq(data, map(&path).expect("again")));
        // Not all systems let go of a mapped file.
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn what_is_no_file_fails() {
        let dir = std::env::temp_dir();
        assert!(map(&dir).is_err());
        assert!(map(&dir.join("duydas-no-such-file")).is_err());
    }
}
