//! kqueue, with a user event to wake it. Checked against macOS's `sys/event.h`.

use std::ffi::{c_int, c_long};
use std::io;
use std::os::fd::{AsFd, AsRawFd as _, FromRawFd as _, OwnedFd};
use std::ptr;

use super::{Event, Interest, WAKE};

/// `struct kevent`. `udata` is a pointer there; here it carries a key.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Kevent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: usize,
}

#[repr(C)]
#[derive(Debug)]
struct Timespec {
    sec: c_long,
    nsec: c_long,
}

const EVFILT_READ: i16 = -1;
const EVFILT_WRITE: i16 = -2;
const EVFILT_USER: i16 = -10;

const EV_ADD: u16 = 0x0001;
const EV_DELETE: u16 = 0x0002;
const EV_CLEAR: u16 = 0x0020;
const EV_RECEIPT: u16 = 0x0040;
const EV_ERROR: u16 = 0x4000;
const EV_EOF: u16 = 0x8000;

const NOTE_TRIGGER: u32 = 0x0100_0000;

const ENOENT: i32 = 2;

unsafe extern "C" {
    fn kqueue() -> c_int;
    fn kevent(
        kq: c_int,
        changes: *const Kevent,
        change_count: c_int,
        events: *mut Kevent,
        event_count: c_int,
        timeout: *const Timespec,
    ) -> c_int;
}

const fn change(ident: usize, filter: i16, flags: u16, fflags: u32, udata: usize) -> Kevent {
    Kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata,
    }
}

#[derive(Debug)]
pub(super) struct Buffer {
    events: Vec<Kevent>,
    found: usize,
}

impl Buffer {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            events: vec![change(0, 0, 0, 0, 0); capacity],
            found: 0,
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        self.events[..self.found].iter().map(|event| {
            // With an end of file, `fflags` is the socket's error, if it failed.
            let failed = event.flags & EV_EOF != 0 && event.fflags != 0;
            Event {
                key: event.udata,
                readable: failed || event.filter == EVFILT_READ,
                writable: failed || event.filter == EVFILT_WRITE,
            }
        })
    }
}

#[derive(Debug)]
pub(super) struct Poller {
    queue: OwnedFd,
}

impl Poller {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: takes no pointers.
        let queue = unsafe { kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        let poller = Self {
            // SAFETY: the call just made this descriptor, and nothing else has it.
            queue: unsafe { OwnedFd::from_raw_fd(queue) },
        };
        poller.apply([change(0, EVFILT_USER, EV_ADD | EV_CLEAR, 0, WAKE)])?;
        Ok(poller)
    }

    pub(super) fn add(&self, socket: &impl AsFd, key: usize, wait: Interest) -> io::Result<()> {
        self.modify(socket, key, wait)
    }

    pub(super) fn modify(&self, socket: &impl AsFd, key: usize, wait: Interest) -> io::Result<()> {
        let fd = socket.as_fd().as_raw_fd() as usize;
        let filter = |filter, wanted| {
            let flags = if wanted { EV_ADD } else { EV_DELETE };
            change(fd, filter, flags, 0, key)
        };
        self.apply([
            filter(EVFILT_READ, wait.readable),
            filter(EVFILT_WRITE, wait.writable),
        ])
    }

    pub(super) fn remove(&self, socket: &impl AsFd) -> io::Result<()> {
        self.modify(socket, 0, Interest::NONE)
    }

    /// Makes every change, and gives the first one's error. One that deletes what is not there
    /// has none.
    fn apply<const N: usize>(&self, mut changes: [Kevent; N]) -> io::Result<()> {
        for change in &mut changes {
            change.flags |= EV_RECEIPT;
        }
        let mut receipts = [change(0, 0, 0, 0, 0); N];
        let count = N as c_int;
        // SAFETY: both arrays hold `count` events and outlive the call; a null timeout waits,
        // but with receipts asked for, each change gives its event at once.
        let found = unsafe {
            kevent(
                self.queue.as_raw_fd(),
                changes.as_ptr(),
                count,
                receipts.as_mut_ptr(),
                count,
                ptr::null(),
            )
        };
        if found < 0 {
            return Err(io::Error::last_os_error());
        }
        for (change, receipt) in changes.iter().zip(&receipts[..found as usize]) {
            let error = receipt.data as i32;
            let gone = change.flags & EV_DELETE != 0 && error == ENOENT;
            if receipt.flags & EV_ERROR != 0 && error != 0 && !gone {
                return Err(io::Error::from_raw_os_error(error));
            }
        }
        Ok(())
    }

    pub(super) fn wait(&self, buffer: &mut Buffer, timeout: Option<i32>) -> io::Result<()> {
        buffer.found = 0;
        let timeout = timeout.map(|ms| Timespec {
            sec: c_long::from(ms / 1000),
            nsec: c_long::from(ms % 1000) * 1_000_000,
        });
        let timeout = timeout.as_ref().map_or(ptr::null(), ptr::from_ref);
        let count = buffer.events.len() as c_int;
        let events = buffer.events.as_mut_ptr();
        // SAFETY: the buffer holds `count` events, nothing else uses it meanwhile, and the
        // timeout is null or outlives the call.
        let found = unsafe {
            kevent(
                self.queue.as_raw_fd(),
                ptr::null(),
                0,
                events,
                count,
                timeout,
            )
        };
        if found < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
            return Ok(());
        }
        buffer.found = found as usize;
        Ok(())
    }

    pub(super) fn wake(&self) -> io::Result<()> {
        self.apply([change(0, EVFILT_USER, 0, NOTE_TRIGGER, WAKE)])
    }
}
