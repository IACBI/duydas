//! How many files a process may have open at a time. Sockets count among them.

use std::io;

/// Lets this process have so many files open, or as many as it may without special rights, and
/// says how many that is. A limit that is higher already stays, and so does the one there is if the
/// system refuses to change it. `None` means that the system has no such limit, as on Windows, or
/// that it is not known here how to ask: that is on processors other than those of the app.
///
/// Systems begin with a low one, often 1024, because `select` cannot deal with more. Nothing here
/// uses that. Programs that this one starts get the same limit.
///
/// # Errors
///
/// The system does not say what the limit is.
pub fn allow_open(count: u64) -> io::Result<Option<u64>> {
    system::allow_open(count)
}

/// Checked against glibc's and musl's `sys/resource.h` and Linux's `asm-generic/resource.h`, and
/// macOS's `sys/resource.h`.
#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod system {
    use std::ffi::c_int;
    use std::io;

    /// `struct rlimit`, whose `rlim_t` has 64 bits on all of these.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Limit {
        now: u64,
        most: u64,
    }

    const RLIMIT_NOFILE: c_int = if cfg!(target_os = "macos") { 8 } else { 7 };

    unsafe extern "C" {
        fn getrlimit(resource: c_int, limit: *mut Limit) -> c_int;
        fn setrlimit(resource: c_int, limit: *const Limit) -> c_int;
        #[cfg(target_os = "macos")]
        safe fn getdtablesize() -> c_int;
    }

    pub(super) fn allow_open(count: u64) -> io::Result<Option<u64>> {
        let limit = get()?;
        let wanted = count.min(limit.most);
        if wanted > limit.now {
            // Whatever comes of it, the caller has to know the limit that holds now.
            let _ = set(Limit {
                now: wanted,
                ..limit
            });
        }
        let now = get()?.now;
        // macOS takes any number, but goes by `kern.maxfilesperproc` if that is less. This gives
        // the lesser one.
        #[cfg(target_os = "macos")]
        let now = now.min(u64::try_from(getdtablesize()).unwrap_or(0));
        Ok(Some(now))
    }

    fn get() -> io::Result<Limit> {
        let mut limit = Limit { now: 0, most: 0 };
        // SAFETY: it writes one `struct rlimit`, for which there is room.
        match unsafe { getrlimit(RLIMIT_NOFILE, &raw mut limit) } {
            0 => Ok(limit),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn set(limit: Limit) -> io::Result<()> {
        // SAFETY: it reads one `struct rlimit`, which lives until it returns.
        match unsafe { setrlimit(RLIMIT_NOFILE, &raw const limit) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
mod system {
    use std::io;

    pub(super) fn allow_open(_count: u64) -> io::Result<Option<u64>> {
        Ok(None)
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod tests {
    use std::fs::File;
    use std::process::Command;

    use super::*;

    const INSIDE: &str = "DUYDAS_TEST_FILES";

    /// It changes the whole process, so the test runs itself again, begun with a low limit.
    #[test]
    fn more_files_can_be_open_than_at_the_beginning() {
        if std::env::var_os(INSIDE).is_some() {
            let open = |count| -> io::Result<Vec<File>> {
                (0..count).map(|_| File::open("/dev/null")).collect()
            };
            assert!(open(200).is_err(), "the limit is not low");
            assert_eq!(allow_open(400).expect("allowed"), Some(400));
            assert_eq!(open(300).expect("open").len(), 300);
            assert_eq!(allow_open(100).expect("allowed"), Some(400));
            // No more than what whoever started it allows.
            assert_eq!(allow_open(u64::MAX).expect("allowed"), Some(500));
            return;
        }
        let test = std::env::current_exe().expect("this program");
        let script = "ulimit -S -n 100 && ulimit -H -n 500 && exec \"$0\" \"$@\"";
        let output = Command::new("sh")
            .args(["-c", script])
            .arg(test)
            .args([
                "--exact",
                "files::tests::more_files_can_be_open_than_at_the_beginning",
            ])
            .env(INSIDE, "1")
            .output()
            .expect("it runs");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{output:?}"
        );
    }
}
