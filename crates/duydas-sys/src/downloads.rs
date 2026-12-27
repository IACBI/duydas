//! Where the user has what they download, and how the system learns that a file came from someone
//! else, so that it asks before it opens it.
//!
//! - Windows: `SHGetKnownFolderPath` (shell32), and the stream `Zone.Identifier` of the file.
//! - macOS: `~/Downloads`, whatever the Finder calls it, and the quarantine properties
//!   (CoreFoundation, LaunchServices).
//! - Other Unix: `user-dirs.dirs` of xdg-user-dirs. Nothing marks a file there, and one that is
//!   saved cannot be run until the user allows it.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The folder for downloads, which need not be there. `None` if the system does not say.
#[must_use]
pub fn folder() -> Option<PathBuf> {
    platform::folder().filter(|folder| folder.is_absolute())
}

/// Tells the system that this file came from someone else. Not every disk can keep that.
///
/// # Errors
///
/// The system does not take it.
pub fn mark(path: &Path) -> io::Result<()> {
    platform::mark(path)
}

/// `$HOME`, if it says a folder.
#[cfg_attr(windows, allow(dead_code))]
fn home(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    var("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// The folder that `user-dirs.dirs` says, or `Downloads` without one. Each line is as a shell reads
/// it: `XDG_DOWNLOAD_DIR="$HOME/İndirilenler"`, and nothing else than `$HOME/…` and `/…` is allowed.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn from_user_dirs(content: &str, home: &Path) -> PathBuf {
    let mut found = None;
    for line in content.lines() {
        let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR");
        let value = value.and_then(|rest| rest.trim_start().strip_prefix('='));
        let value = value.and_then(|rest| rest.trim_start().strip_prefix('"'));
        let Some(value) = value else {
            continue;
        };
        let (value, is_of_home) = match value.strip_prefix("$HOME/") {
            Some(rest) => (rest, true),
            None if value.starts_with('/') => (value, false),
            None => continue,
        };
        let mut path = String::new();
        let mut signs = value.chars();
        while let Some(c) = signs.next() {
            match c {
                '"' => break,
                '\\' => path.extend(signs.next()),
                c => path.push(c),
            }
        }
        found = Some(if is_of_home {
            home.join(path)
        } else {
            PathBuf::from(path)
        });
    }
    // The home itself means that there is no such folder.
    found
        .filter(|found| found != home)
        .unwrap_or_else(|| home.join("Downloads"))
}

#[cfg(windows)]
mod platform {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::{fs, io, ptr};

    use crate::com::{Guid, Handle, Hresult, S_OK, guid};

    /// `FOLDERID_Downloads` of `KnownFolders.h`.
    const DOWNLOADS: Guid = guid(0x374d_e290_123f_4565_9164_39c4_925e_467b);

    /// `KF_FLAG_DONT_VERIFY`: also a folder that is not there. Whoever saves something makes it.
    const DONT_VERIFY: u32 = 0x4000;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            id: *const Guid,
            flags: u32,
            token: Handle,
            path: *mut *mut u16,
        ) -> Hresult;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *mut c_void);
    }

    unsafe extern "C" {
        /// Of the C library, which Rust's own links too.
        fn wcslen(text: *const u16) -> usize;
    }

    pub(super) fn folder() -> Option<PathBuf> {
        let (id, mut path) = (DOWNLOADS, ptr::null_mut());
        // SAFETY: it reads the identifier and writes one pointer, both of which outlive the call.
        let result = unsafe { SHGetKnownFolderPath(&raw const id, DONT_VERIFY, 0, &raw mut path) };
        let found = (result == S_OK && !path.is_null()).then(|| {
            // SAFETY: the system gave a text that ends with a zero.
            let length = unsafe { wcslen(path) };
            // SAFETY: so many characters are before the zero, and nobody changes them.
            let text = unsafe { std::slice::from_raw_parts(path, length) };
            PathBuf::from(OsString::from_wide(text))
        });
        // SAFETY: the caller has to free it, whatever the result; null is allowed.
        unsafe { CoTaskMemFree(path.cast()) };
        found
    }

    pub(super) fn mark(path: &Path) -> io::Result<()> {
        // Writing the stream would make the file.
        fs::metadata(path)?;
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        // 3 is the zone "Internet", as browsers write it.
        fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{self, NonNull};
    use std::{env, io};

    type CfRef = *const c_void;

    /// `CFDictionaryKeyCallBacks` and `CFDictionaryValueCallBacks`, of which only the address is
    /// needed.
    #[repr(C)]
    struct CallBacks {
        _private: [u8; 0],
    }

    const UTF8: u32 = 0x0800_0100;

    // Checked against CFURL.h, CFDictionary.h and CFString.h.
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: CallBacks;
        static kCFTypeDictionaryValueCallBacks: CallBacks;
        static kCFURLQuarantinePropertiesKey: CfRef;
        fn CFRelease(object: CfRef);
        fn CFStringCreateWithBytes(
            allocator: CfRef,
            bytes: *const u8,
            length: isize,
            encoding: u32,
            external: u8,
        ) -> CfRef;
        fn CFDictionaryCreate(
            allocator: CfRef,
            keys: *const CfRef,
            values: *const CfRef,
            count: isize,
            key_callbacks: *const CallBacks,
            value_callbacks: *const CallBacks,
        ) -> CfRef;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: CfRef,
            path: *const u8,
            length: isize,
            is_folder: u8,
        ) -> CfRef;
        fn CFURLSetResourcePropertyForKey(
            url: CfRef,
            key: CfRef,
            value: CfRef,
            error: *mut CfRef,
        ) -> u8;
    }

    // Checked against LSQuarantine.h, which is part of LaunchServices.
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        static kLSQuarantineAgentNameKey: CfRef;
        static kLSQuarantineTypeKey: CfRef;
        static kLSQuarantineTypeInstantMessageAttachment: CfRef;
    }

    /// An object of Core Foundation's that is this value's own.
    struct Owned(NonNull<c_void>);

    impl Owned {
        fn new(object: CfRef) -> io::Result<Self> {
            NonNull::new(object.cast_mut())
                .map(Self)
                .ok_or_else(|| io::Error::other("Core Foundation gave nothing"))
        }

        fn get(&self) -> CfRef {
            self.0.as_ptr()
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the object is this value's own, released once.
            unsafe { CFRelease(self.get()) };
        }
    }

    pub(super) fn folder() -> Option<PathBuf> {
        Some(super::home(|name| env::var_os(name))?.join("Downloads"))
    }

    pub(super) fn mark(path: &Path) -> io::Result<()> {
        let path = path.as_os_str().as_bytes();
        let length = isize::try_from(path.len()).map_err(io::Error::other)?;
        let (nobody, bytes) = (ptr::null(), path.as_ptr());
        // SAFETY: the bytes are readable for their length and are copied.
        let url = unsafe { CFURLCreateFromFileSystemRepresentation(nobody, bytes, length, 0) };
        let url = Owned::new(url)?;
        let agent = "Duydaş";
        let (bytes, length) = (agent.as_ptr(), agent.len().cast_signed());
        // SAFETY: as above.
        let agent = unsafe { CFStringCreateWithBytes(nobody, bytes, length, UTF8, 0) };
        let agent = Owned::new(agent)?;
        // SAFETY: a constant of the framework.
        let agent_key = unsafe { kLSQuarantineAgentNameKey };
        // SAFETY: as above.
        let type_key = unsafe { kLSQuarantineTypeKey };
        // SAFETY: as above.
        let of_a_message = unsafe { kLSQuarantineTypeInstantMessageAttachment };
        let keys = [agent_key, type_key];
        let values = [agent.get(), of_a_message];
        let key_callbacks = &raw const kCFTypeDictionaryKeyCallBacks;
        let value_callbacks = &raw const kCFTypeDictionaryValueCallBacks;
        // SAFETY: both arrays have two objects that are alive, and the callbacks are Core
        // Foundation's own, which retain them.
        let properties = unsafe {
            CFDictionaryCreate(
                nobody,
                keys.as_ptr(),
                values.as_ptr(),
                2,
                key_callbacks,
                value_callbacks,
            )
        };
        let properties = Owned::new(properties)?;
        // SAFETY: a constant of the framework.
        let key = unsafe { kCFURLQuarantinePropertiesKey };
        let (url, properties) = (url.get(), properties.get());
        // SAFETY: all three are alive, and no error is asked for.
        match unsafe { CFURLSetResourcePropertyForKey(url, key, properties, ptr::null_mut()) } {
            0 => Err(io::Error::other("the file cannot be marked")),
            _ => Ok(()),
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::path::{Path, PathBuf};
    use std::{env, fs, io};

    pub(super) fn folder() -> Option<PathBuf> {
        let home = super::home(|name| env::var_os(name))?;
        let config = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let config = config
            .filter(|config| config.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let content = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
        Some(super::from_user_dirs(&content, &home))
    }

    pub(super) fn mark(_path: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn there_is_a_folder() {
        let folder = folder().expect("the system says one");
        assert!(folder.is_absolute(), "{folder:?}");
        assert!(folder.file_name().is_some(), "{folder:?}");
    }

    #[test]
    fn what_the_user_calls_it_counts() {
        let home = if cfg!(windows) { "C:\\ev" } else { "/ev" };
        let home = Path::new(home);
        for (content, folder) in [
            ("", "Downloads"),
            ("XDG_DOWNLOAD_DIR=\"$HOME/İndirilenler\"\n", "İndirilenler"),
            (
                "# XDG_DOWNLOAD_DIR=\"$HOME/a\"\nXDG_MUSIC_DIR=\"$HOME/b\"\n  XDG_DOWNLOAD_DIR = \"$HOME/c d\" # x\n",
                "c d",
            ),
            ("XDG_DOWNLOAD_DIR=\"$HOME/a\\\"b\\$c\"", "a\"b$c"),
            // The last one counts, as in a shell.
            (
                "XDG_DOWNLOAD_DIR=\"$HOME/a\"\nXDG_DOWNLOAD_DIR=\"$HOME/b\"",
                "b",
            ),
            // Nothing that is not allowed.
            ("XDG_DOWNLOAD_DIR=\"a\"", "Downloads"),
            ("XDG_DOWNLOAD_DIR=$HOME/a", "Downloads"),
            ("XDG_DOWNLOAD_DIRS=\"$HOME/a\"", "Downloads"),
            ("XDG_DOWNLOAD_DIR=\"$HOMES/a\"", "Downloads"),
            // The user has none.
            ("XDG_DOWNLOAD_DIR=\"$HOME/\"", "Downloads"),
        ] {
            assert_eq!(
                from_user_dirs(content, home),
                home.join(folder),
                "{content}"
            );
        }
        let elsewhere = from_user_dirs("XDG_DOWNLOAD_DIR=\"/disk/a\"", home);
        assert_eq!(elsewhere, Path::new("/disk/a"));
    }

    #[test]
    fn a_home_is_a_whole_path() {
        let of = |home: &str| {
            let home = OsString::from(home);
            super::home(move |name| (name == "HOME").then(|| home.clone()))
        };
        let whole = if cfg!(windows) { "C:\\ev" } else { "/ev" };
        assert_eq!(of(whole).as_deref(), Some(Path::new(whole)));
        assert_eq!(of("ev"), None);
        assert_eq!(super::home(|_| None), None);
    }

    /// What the system itself reads of it.
    #[test]
    fn a_marked_file_is_as_it_was() {
        let name = format!("duydas-mark-{}.txt", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, "content").expect("written");
        let marked = mark(&path);
        #[cfg(windows)]
        let said = {
            let mut stream = path.clone().into_os_string();
            stream.push(":Zone.Identifier");
            fs::read_to_string(stream)
        };
        #[cfg(target_os = "macos")]
        let said = {
            let of_the_file = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&path)
                .output();
            of_the_file.map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let content = fs::read_to_string(&path);
        fs::remove_file(&path).expect("gone");
        marked.expect("marked");
        assert_eq!(content.expect("there"), "content");
        #[cfg(windows)]
        assert!(said.expect("there").contains("ZoneId=3"));
        #[cfg(target_os = "macos")]
        {
            let said = said.expect("it runs");
            assert!(said.contains("Duyda"), "{said:?}");
        }
        assert!(
            mark(Path::new("no/such/file")).is_err() || cfg!(all(unix, not(target_os = "macos")))
        );
    }
}
