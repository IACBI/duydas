//! An I/O completion port that sockets post their state to (`ProcessSocketNotifications`,
//! Windows 11 and Server 2022). Checked against the Windows SDK headers (WinSock2.h,
//! ioapiset.h, minwinbase.h).

use std::io;
use std::os::windows::io::{AsRawHandle as _, AsRawSocket as _, AsSocket, FromRawHandle as _};
use std::os::windows::io::{OwnedHandle, RawHandle};
use std::ptr;
use std::sync::OnceLock;

use super::{Event, Interest, WAKE};
use crate::com::{function, library};

/// `OVERLAPPED_ENTRY`. Socket notifications give their events as the number of bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Entry {
    key: usize,
    overlapped: usize,
    internal: usize,
    events: u32,
}

/// `SOCK_NOTIFY_REGISTRATION`. The key is a pointer there.
#[repr(C)]
#[derive(Debug)]
struct Registration {
    socket: usize,
    key: usize,
    filter: u16,
    operation: u8,
    trigger: u8,
    result: u32,
}

const EVENT_IN: u16 = 0x01;
const EVENT_OUT: u16 = 0x02;
const EVENT_HANGUP: u16 = 0x04;
const EVENT_ERR: u16 = 0x40;

const OP_ENABLE: u8 = 0x01;
const OP_REMOVE: u8 = 0x04;

const TRIGGER_ONESHOT: u8 = 0x01;
const TRIGGER_PERSISTENT: u8 = 0x02;
const TRIGGER_LEVEL: u8 = 0x04;

const INFINITE: u32 = u32::MAX;
const WAIT_TIMEOUT: i32 = 258;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateIoCompletionPort(
        file: RawHandle,
        port: RawHandle,
        key: usize,
        threads: u32,
    ) -> RawHandle;
    fn GetQueuedCompletionStatusEx(
        port: RawHandle,
        entries: *mut Entry,
        count: u32,
        removed: *mut u32,
        milliseconds: u32,
        alertable: i32,
    ) -> i32;
    fn PostQueuedCompletionStatus(
        port: RawHandle,
        bytes: u32,
        key: usize,
        overlapped: usize,
    ) -> i32;
}

type ProcessSocketNotifications = unsafe extern "system" fn(
    port: RawHandle,
    registration_count: u32,
    registrations: *mut Registration,
    milliseconds: u32,
    completion_count: u32,
    entries: *mut Entry,
    received: *mut u32,
) -> u32;

/// Loaded at run time, as the desktop app runs on Windows 10, which does not have it.
fn process() -> Option<ProcessSocketNotifications> {
    static PROCESS: OnceLock<Option<ProcessSocketNotifications>> = OnceLock::new();
    *PROCESS.get_or_init(|| {
        let module = library("ws2_32.dll")?;
        // SAFETY: the type is the function's, from WinSock2.h.
        unsafe { function(module, c"ProcessSocketNotifications") }
    })
}

#[derive(Debug)]
pub(super) struct Buffer {
    entries: Vec<Entry>,
    found: usize,
}

impl Buffer {
    pub(super) fn new(capacity: usize) -> Self {
        let entry = Entry {
            key: 0,
            overlapped: 0,
            internal: 0,
            events: 0,
        };
        Self {
            entries: vec![entry; capacity],
            found: 0,
        }
    }

    /// A removal's notice comes out neither readable nor writable.
    pub(super) fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        self.entries[..self.found].iter().map(|entry| {
            let has = |event: u16| entry.events & u32::from(event) != 0;
            let failed = has(EVENT_ERR);
            Event {
                key: entry.key,
                readable: failed || has(EVENT_IN | EVENT_HANGUP),
                writable: failed || has(EVENT_OUT),
            }
        })
    }
}

#[derive(Debug)]
pub(super) struct Poller {
    port: OwnedHandle,
    process: ProcessSocketNotifications,
}

impl Poller {
    pub(super) fn new() -> io::Result<Self> {
        let process = process().ok_or(io::ErrorKind::Unsupported)?;
        let no_file = ptr::without_provenance_mut(usize::MAX);
        // SAFETY: INVALID_HANDLE_VALUE and no port make a new one.
        let port = unsafe { CreateIoCompletionPort(no_file, ptr::null_mut(), 0, 0) };
        if port.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: the call just made this handle, and nothing else has it.
            port: unsafe { OwnedHandle::from_raw_handle(port) },
            process,
        })
    }

    pub(super) fn add(&self, socket: &impl AsSocket, key: usize, wait: Interest) -> io::Result<()> {
        let mut filter = 0;
        if wait.readable {
            // The end of what the peer sends is no input here, but a hang-up.
            filter |= EVENT_IN | EVENT_HANGUP;
        }
        if wait.writable {
            filter |= EVENT_OUT;
        }
        let mut trigger = TRIGGER_LEVEL | TRIGGER_PERSISTENT;
        if filter == 0 {
            // It has to wait for something: the end of what the peer sends, once.
            filter = EVENT_HANGUP;
            trigger = TRIGGER_LEVEL | TRIGGER_ONESHOT;
        }
        self.register(socket, key, filter, OP_ENABLE, trigger)
    }

    /// Registering again replaces what was registered.
    pub(super) fn modify(
        &self,
        socket: &impl AsSocket,
        key: usize,
        wait: Interest,
    ) -> io::Result<()> {
        self.add(socket, key, wait)
    }

    pub(super) fn remove(&self, socket: &impl AsSocket) -> io::Result<()> {
        self.register(socket, 0, 0, OP_REMOVE, 0)
    }

    fn register(
        &self,
        socket: &impl AsSocket,
        key: usize,
        filter: u16,
        operation: u8,
        trigger: u8,
    ) -> io::Result<()> {
        let mut registration = Registration {
            socket: socket.as_socket().as_raw_socket() as usize,
            key,
            filter,
            operation,
            trigger,
            result: 0,
        };
        // SAFETY: the port and the socket are open, the one registration outlives the call,
        // and nothing is asked to be received.
        let error = unsafe {
            (self.process)(
                self.port.as_raw_handle(),
                1,
                &raw mut registration,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match if error == 0 {
            registration.result
        } else {
            error
        } {
            0 => Ok(()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    pub(super) fn wait(&self, buffer: &mut Buffer, timeout: Option<i32>) -> io::Result<()> {
        buffer.found = 0;
        let count = buffer.entries.len() as u32;
        let mut found = 0;
        // SAFETY: the port is open, the buffer holds `count` entries, and nothing else uses it
        // or the count meanwhile.
        let ok = unsafe {
            GetQueuedCompletionStatusEx(
                self.port.as_raw_handle(),
                buffer.entries.as_mut_ptr(),
                count,
                &raw mut found,
                timeout.map_or(INFINITE, |ms| ms as u32),
                0,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(WAIT_TIMEOUT) {
                return Err(error);
            }
            return Ok(());
        }
        buffer.found = found as usize;
        Ok(())
    }

    pub(super) fn wake(&self) -> io::Result<()> {
        // SAFETY: the port is open; the rest are numbers that only `wait` reads back.
        if unsafe { PostQueuedCompletionStatus(self.port.as_raw_handle(), 0, WAKE, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
