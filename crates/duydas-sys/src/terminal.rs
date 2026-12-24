//! Typing a password into a terminal without showing it.

use std::io;

/// While this is there, the terminal does not show what is typed, nor the end of the line. If the program is ended
/// meanwhile, that stays so until something else, usually the shell, sets it back.
#[derive(Debug)]
pub struct Hidden(system::State);

impl Hidden {
    /// Hides what is typed into the terminal that the standard input is.
    ///
    /// # Errors
    ///
    /// The system's, also if the standard input is no terminal.
    pub fn new() -> io::Result<Self> {
        let before = system::get()?;
        system::set(&system::hidden(&before))?;
        Ok(Self(before))
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = system::set(&self.0);
    }
}

/// Checked against Linux's `asm-generic/termbits.h` with glibc's and musl's `bits/termios.h`, and
/// macOS's `sys/termios.h`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod system {
    use std::ffi::c_int;
    use std::io;

    #[cfg(target_os = "linux")]
    type Flags = u32;
    #[cfg(target_os = "macos")]
    type Flags = std::ffi::c_ulong;

    /// `struct termios`, of which only the local flags are looked at.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub(super) struct State {
        input: Flags,
        output: Flags,
        control: Flags,
        local: Flags,
        #[cfg(target_os = "linux")]
        rest: [u32; 11],
        #[cfg(target_os = "macos")]
        rest: [u64; 5],
    }

    const _: () = assert!(size_of::<State>() == if cfg!(target_os = "macos") { 72 } else { 60 });

    const NOTHING: State = State {
        input: 0,
        output: 0,
        control: 0,
        local: 0,
        #[cfg(target_os = "linux")]
        rest: [0; 11],
        #[cfg(target_os = "macos")]
        rest: [0; 5],
    };

    const ECHO: Flags = 0x8;
    /// Once the output is written. What was typed before is thrown away.
    const TCSAFLUSH: c_int = 2;
    const STDIN: c_int = 0;

    unsafe extern "C" {
        fn tcgetattr(file: c_int, state: *mut State) -> c_int;
        fn tcsetattr(file: c_int, when: c_int, state: *const State) -> c_int;
    }

    pub(super) fn get() -> io::Result<State> {
        let mut state = NOTHING;
        // SAFETY: the state is a local of the size that the system writes.
        match unsafe { tcgetattr(STDIN, &raw mut state) } {
            0 => Ok(state),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn set(state: &State) -> io::Result<()> {
        // SAFETY: the state is readable, and is only read.
        match unsafe { tcsetattr(STDIN, TCSAFLUSH, state) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn hidden(state: &State) -> State {
        State {
            local: state.local & !ECHO,
            ..*state
        }
    }
}

/// Checked against the Windows SDK headers (consoleapi.h, processenv.h, WinBase.h).
#[cfg(windows)]
mod system {
    use std::io;
    use std::os::windows::io::RawHandle;

    /// The console's mode.
    pub(super) type State = u32;

    const STD_INPUT_HANDLE: u32 = -10_i32 as u32;
    const ENABLE_ECHO_INPUT: u32 = 0x4;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> RawHandle;
        fn GetConsoleMode(console: RawHandle, mode: *mut u32) -> i32;
        fn SetConsoleMode(console: RawHandle, mode: u32) -> i32;
    }

    fn input() -> RawHandle {
        // SAFETY: it takes a number, and gives a handle that is not to be closed.
        unsafe { GetStdHandle(STD_INPUT_HANDLE) }
    }

    pub(super) fn get() -> io::Result<State> {
        let mut mode = 0;
        // SAFETY: the mode is a local. A handle that is no console is an error.
        match unsafe { GetConsoleMode(input(), &raw mut mode) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(mode),
        }
    }

    pub(super) fn set(mode: &State) -> io::Result<()> {
        // SAFETY: a handle that is no console, and a mode that cannot be, are errors.
        match unsafe { SetConsoleMode(input(), *mode) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    pub(super) fn hidden(mode: &State) -> State {
        mode & !ENABLE_ECHO_INPUT
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    use std::io;

    pub(super) type State = ();

    pub(super) fn get() -> io::Result<State> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn set((): &State) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn hidden((): &State) -> State {}
}
