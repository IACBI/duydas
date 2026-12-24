//! Being asked to stop: Ctrl+C, and what the system or whatever runs the program sends.
//!
//! On Linux and macOS these are `SIGINT` and `SIGTERM`, on Windows the console's events.

use std::io;

/// Calls `call`, on a thread of its own, when the program is asked to stop for the first time. If
/// it is asked again, it ends at once, also if `call` has not returned.
///
/// This has to come before the program starts its first thread. On Linux and macOS, a thread that
/// is there already could still take the signal, which then ends the program. Programs that are
/// started later do not hear the signals either.
///
/// If Windows closes the console, signs the user out or shuts down, it gives the program a few
/// seconds and then ends it.
///
/// # Errors
///
/// The system's, or [`io::ErrorKind::AlreadyExists`] if this was called before.
pub fn on_request(call: impl FnOnce() + Send + 'static) -> io::Result<()> {
    system::on_request(Box::new(call))
}

type Call = Box<dyn FnOnce() + Send>;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn thread() -> std::thread::Builder {
    std::thread::Builder::new().name("stop".to_owned())
}

/// `sigwait`, so that nothing runs in a signal handler. Checked against glibc's and musl's
/// `signal.h` and `bits/sigaction.h`, and macOS's `sys/signal.h`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod system {
    use std::ffi::c_int;
    use std::io;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;

    use super::Call;

    /// `sigset_t`.
    #[cfg(target_os = "linux")]
    type Set = [u64; 16];
    #[cfg(target_os = "macos")]
    type Set = u32;

    #[cfg(target_os = "linux")]
    const NONE: Set = [0; 16];
    #[cfg(target_os = "macos")]
    const NONE: Set = 0;

    const SIG_BLOCK: c_int = if cfg!(target_os = "macos") { 1 } else { 0 };
    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;
    const EINTR: c_int = 4;

    unsafe extern "C" {
        fn sigemptyset(set: *mut Set) -> c_int;
        fn sigaddset(set: *mut Set, signal: c_int) -> c_int;
        fn pthread_sigmask(how: c_int, set: *const Set, old: *mut Set) -> c_int;
        fn sigwait(set: *const Set, signal: *mut c_int) -> c_int;
        fn _exit(status: c_int) -> !;
    }

    static ASKED: AtomicBool = AtomicBool::new(false);

    pub(super) fn on_request(call: Call) -> io::Result<()> {
        if ASKED.swap(true, Ordering::Relaxed) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let mut set = NONE;
        // SAFETY: the set is a local that is large enough for the system's.
        unsafe { sigemptyset(&raw mut set) };
        for signal in [SIGINT, SIGTERM] {
            // SAFETY: the set is a local that `sigemptyset` made, and the signal exists.
            unsafe { sigaddset(&raw mut set, signal) };
        }
        // SAFETY: the set is readable, and nobody asks for the old one.
        match unsafe { pthread_sigmask(SIG_BLOCK, &raw const set, ptr::null_mut()) } {
            0 => {}
            error => return Err(io::Error::from_raw_os_error(error)),
        }
        let (tell, told) = channel::<()>();
        super::thread().spawn(move || {
            if told.recv().is_ok() {
                call();
            }
        })?;
        super::thread().spawn(move || {
            wait(&set);
            let _ = tell.send(());
            // The signal's own action would do nothing to the first process of a container.
            let signal = wait(&set);
            // SAFETY: it takes a number. Nothing of the program runs after it.
            unsafe { _exit(128 + signal) };
        })?;
        Ok(())
    }

    /// Waits for a signal of the set, which all threads block.
    fn wait(set: &Set) -> c_int {
        let mut signal = 0;
        // SAFETY: the set is readable, and the signal is a local.
        while unsafe { sigwait(ptr::from_ref(set), &raw mut signal) } == EINTR {}
        signal
    }
}

/// Checked against the Windows SDK headers (consoleapi.h, wincon.h).
#[cfg(windows)]
mod system {
    use std::io;
    use std::sync::{Mutex, PoisonError};
    use std::thread;

    use super::Call;

    type Handler = unsafe extern "system" fn(kind: u32) -> i32;

    const CTRL_CLOSE_EVENT: u32 = 2;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }

    enum State {
        Unasked,
        Waiting(Call),
        Called,
    }

    static STATE: Mutex<State> = Mutex::new(State::Unasked);

    pub(super) fn on_request(call: Call) -> io::Result<()> {
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, State::Unasked) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        // SAFETY: the handler is a function of this program, which stays.
        if unsafe { SetConsoleCtrlHandler(Some(asked), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        *state = State::Waiting(call);
        Ok(())
    }

    /// The system calls this on a thread of its own. Zero leaves the event to the next handler,
    /// and the last one ends the program.
    unsafe extern "system" fn asked(kind: u32) -> i32 {
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, State::Waiting(_)) {
            return 0;
        }
        let State::Waiting(call) = std::mem::replace(&mut *state, State::Called) else {
            return 0;
        };
        drop(state);
        // The system may hold back the next event until this returns.
        if super::thread().spawn(call).is_err() {
            return 0;
        }
        // From closing the console on, the program ends as soon as this returns.
        if kind >= CTRL_CLOSE_EVENT {
            loop {
                thread::park();
            }
        }
        1
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    use std::io;

    use super::Call;

    pub(super) fn on_request(_: Call) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
