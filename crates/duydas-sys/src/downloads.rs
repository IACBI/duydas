//! Where the user has what they download, how the system learns that a file came from someone else,
//! so that it asks before it opens it, and how the user gets to the file.
//!
//! - Windows: `SHGetKnownFolderPath` and `SHOpenFolderAndSelectItems` (shell32), and the stream
//!   `Zone.Identifier` of the file.
//! - macOS: `~/Downloads`, whatever the Finder calls it, the quarantine properties (CoreFoundation,
//!   LaunchServices), and `NSWorkspace`.
//! - Other Unix: `user-dirs.dirs` of xdg-user-dirs, and the file manager over D-Bus, or `xdg-open`.
//!   Nothing marks a file there, and one that is saved cannot be run until the user allows it.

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

/// Shows this file in its folder, in the system's file manager, without opening it. It returns at
/// once, and does nothing if the file is gone. On macOS, the thread is the one of the window.
pub fn show(path: &Path) {
    platform::show(path);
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
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::{fs, io, ptr, thread};

    use crate::com::{self, Apartment, Guid, Handle, Hresult, S_OK, This, done, guid};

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
        fn SHParseDisplayName(
            name: *const u16,
            context: This,
            item: *mut *mut c_void,
            asked: u32,
            attributes: *mut u32,
        ) -> Hresult;
        fn SHOpenFolderAndSelectItems(
            folder: *const c_void,
            count: u32,
            items: *const *const c_void,
            flags: u32,
        ) -> Hresult;
        fn ILFree(item: *mut c_void);
    }

    pub(super) fn folder() -> Option<PathBuf> {
        let (id, mut path) = (DOWNLOADS, ptr::null_mut());
        // SAFETY: it reads the identifier and writes one pointer, both of which outlive the call.
        let result = unsafe { SHGetKnownFolderPath(&raw const id, DONT_VERIFY, 0, &raw mut path) };
        // SAFETY: null or a text that ends with a zero, which the caller has to free, whatever the
        // result.
        let path = unsafe { com::take_path(path) };
        path.filter(|_| result == S_OK)
    }

    pub(super) fn show(path: &Path) {
        let path = path.to_owned();
        // The shell takes its time, and needs COM as this thread may not have it.
        let _ = thread::Builder::new()
            .name("duydas-show".into())
            .spawn(move || select(&path));
    }

    /// Whether the folder was opened.
    pub(super) fn select(path: &Path) -> bool {
        let Some(_apartment) = Apartment::enter() else {
            return false;
        };
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let (nothing, mut item) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: the path ends with a zero, no context and no attributes are asked for, and one
        // pointer is written to a local.
        let parsed = unsafe {
            SHParseDisplayName(path.as_ptr(), nothing, &raw mut item, 0, ptr::null_mut())
        };
        if done(parsed).is_none() || item.is_null() {
            return false;
        }
        // SAFETY: a list that the shell made. Without children it is the thing to be selected, in
        // the folder that has it.
        let opened = unsafe { SHOpenFolderAndSelectItems(item, 0, ptr::null(), 0) };
        // SAFETY: the list is this function's to free, once.
        unsafe { ILFree(item) };
        done(opened).is_some()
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

    use crate::objc::*;

    classes! {
        NSArray = c"NSArray";
        NSUrl = c"NSURL";
        NSWorkspace = c"NSWorkspace";
    }

    class_methods!(NSArray {
        of = c"arrayWithObject:"(url: &NSUrl) -> NSArray;
    });

    class_methods!(NSWorkspace {
        shared = c"sharedWorkspace"() -> NSWorkspace;
    });

    methods!(NSWorkspace {
        show = c"activateFileViewerSelectingURLs:"(urls: &NSArray) -> ();
    });

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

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

    fn address(path: &Path) -> io::Result<Owned> {
        let path = path.as_os_str().as_bytes();
        let length = isize::try_from(path.len()).map_err(io::Error::other)?;
        let bytes = path.as_ptr();
        // SAFETY: the bytes are readable for their length and are copied.
        let url = unsafe { CFURLCreateFromFileSystemRepresentation(ptr::null(), bytes, length, 0) };
        Owned::new(url)
    }

    pub(super) fn show(path: &Path) {
        let Some(url) = address(path).ok().filter(|_| path.exists()) else {
            return;
        };
        let _pool = Pool::new();
        // SAFETY: a `CFURL` is an `NSURL`, and it is alive.
        let Some(url) = (unsafe { Id::retain(url.get().cast_mut()) }) else {
            return;
        };
        NSWorkspace::shared().show(&NSArray::of(&NSUrl::from_id(url)));
    }

    pub(super) fn mark(path: &Path) -> io::Result<()> {
        let nobody = ptr::null();
        let url = address(path)?;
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
    use std::process::Command;
    use std::{env, fs, io, thread};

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

    pub(super) fn show(path: &Path) {
        let path = path.to_owned();
        let _ = thread::Builder::new()
            .name("duydas-show".into())
            .spawn(move || {
                if !path.exists() {
                    return;
                }
                #[cfg(target_os = "linux")]
                if super::manager::show(crate::dbus::session, &path).is_ok() {
                    return;
                }
                // Not every desktop has a file manager that can select a file.
                if let Some(folder) = path.parent() {
                    let _ = Command::new("xdg-open").arg(folder).status();
                }
            });
    }
}

/// The file manager over D-Bus (the "File Manager D-Bus Interface" of freedesktop.org).
#[cfg(target_os = "linux")]
mod manager {
    use std::fmt::Write;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use crate::dbus::{self, Body, Connection, Target};

    const FILE_MANAGER: Target<'static> = Target {
        name: "org.freedesktop.FileManager1",
        path: "/org/freedesktop/FileManager1",
        interface: "org.freedesktop.FileManager1",
    };
    /// It may have to start first.
    const TIME: Duration = Duration::from_secs(30);

    pub(super) fn show(
        connect: impl FnOnce() -> io::Result<UnixStream>,
        path: &Path,
    ) -> io::Result<()> {
        let mut bus = Connection::open(connect()?)?;
        let body = Body::default()
            .and("as", |uris| uris.array("s", |uri| uri.str(&address(path))))
            .str("");
        let asked = bus.call(FILE_MANAGER, "ShowItems", &body)?;
        bus.wait_at_most(TIME)?;
        let end = Instant::now() + TIME;
        while Instant::now() < end {
            if let Some(message) = bus.receive_one()?
                && message.reply_to == Some(asked)
            {
                return match message.kind {
                    dbus::METHOD_RETURN => Ok(()),
                    _ => Err(io::ErrorKind::Unsupported.into()),
                };
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }

    /// The path as an address: what is more than a letter, a digit or one of these is escaped.
    pub(super) fn address(path: &Path) -> String {
        let mut address = "file://".to_owned();
        for byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
                address.push(char::from(*byte));
            } else {
                // Writing to a string cannot fail.
                let _ = write!(address, "%{byte:02X}");
            }
        }
        address
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::dbus::tests::Bus;

        #[test]
        fn the_file_manager_is_asked() {
            let Some(bus) = Bus::start() else {
                return;
            };
            let mut manager = bus.connect();
            manager.own(FILE_MANAGER.name);
            for answer in [Ok(&Body::default()), Err("org.x.No")] {
                let connect = || dbus::connect(&bus.address);
                std::thread::scope(|scope| {
                    let shown = scope.spawn(|| show(connect, Path::new("/ev/a b%ş.txt")));
                    let call = manager.serve();
                    assert_eq!(call.member.as_deref(), Some("ShowItems"));
                    let mut body = call.body("ass").expect("its arguments");
                    let end = body.array("s").expect("addresses");
                    assert_eq!(body.str(), Some("file:///ev/a%20b%25%C5%9F.txt"));
                    assert_eq!((body.at(), body.str()), (end, Some("")));
                    manager.answer(&call, answer).expect("answered");
                    let shown = shown.join().expect("no panic");
                    assert_eq!(shown.is_ok(), answer.is_ok());
                });
            }
        }

        #[test]
        fn a_desktop_without_one_is_told() {
            let Some(bus) = Bus::without_services() else {
                return;
            };
            assert!(show(|| dbus::connect(&bus.address), Path::new("/a")).is_err());
        }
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

    /// Opens a window of the file manager, so it only runs when DUYDAS_TEST_DIALOG is set (CI sets
    /// it).
    #[cfg(windows)]
    #[test]
    fn a_file_is_shown_in_its_folder() {
        if std::env::var_os("DUYDAS_TEST_DIALOG").is_none() {
            return;
        }
        let path = std::env::temp_dir().join(format!("duydas-show-{}.txt", std::process::id()));
        fs::write(&path, "x").expect("written");
        let shown = platform::select(&path);
        fs::remove_file(&path).expect("gone");
        assert!(shown);
        assert!(!platform::select(&path));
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
        // Marking a file that is gone does not make one.
        assert!(mark(&path).is_err() || cfg!(all(unix, not(target_os = "macos"))));
        assert!(fs::symlink_metadata(&path).is_err());
    }
}
