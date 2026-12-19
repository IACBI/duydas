//! epoll, with an eventfd to wake it. Checked against Linux's `sys/epoll.h` and `sys/eventfd.h`.

use std::ffi::{c_int, c_uint};
use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::{AsFd, AsRawFd as _, FromRawFd as _, OwnedFd};

use super::{Event, Interest, WAKE};

/// The kernel packs it on x86-64 only, to be as 32-bit x86 has it.
#[cfg_attr(target_arch = "x86_64", repr(C, packed))]
#[cfg_attr(not(target_arch = "x86_64"), repr(C))]
#[derive(Debug, Clone, Copy)]
struct EpollEvent {
    events: u32,
    data: u64,
}

const EPOLLIN: u32 = 0x001;
const EPOLLOUT: u32 = 0x004;
const EPOLLERR: u32 = 0x008;
const EPOLLHUP: u32 = 0x010;
const EPOLLET: u32 = 1 << 31;

const EPOLL_CTL_ADD: c_int = 1;
const EPOLL_CTL_DEL: c_int = 2;
const EPOLL_CTL_MOD: c_int = 3;

const ENOENT: i32 = 2;

/// `O_CLOEXEC` and `O_NONBLOCK`, as the architectures Duydaş is built for have them.
const CLOEXEC: c_int = 0o2_000_000;
const NONBLOCK: c_int = 0o4_000;

unsafe extern "C" {
    fn epoll_create1(flags: c_int) -> c_int;
    fn epoll_ctl(epfd: c_int, op: c_int, fd: c_int, event: *mut EpollEvent) -> c_int;
    fn epoll_wait(epfd: c_int, events: *mut EpollEvent, max: c_int, timeout: c_int) -> c_int;
    fn eventfd(initial: c_uint, flags: c_int) -> c_int;
}

#[derive(Debug)]
pub(super) struct Buffer {
    events: Vec<EpollEvent>,
    found: usize,
}

impl Buffer {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            events: vec![EpollEvent { events: 0, data: 0 }; capacity],
            found: 0,
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        self.events[..self.found].iter().map(|event| {
            let EpollEvent { events, data } = *event;
            let failed = events & (EPOLLERR | EPOLLHUP) != 0;
            Event {
                key: data as usize,
                readable: failed || events & EPOLLIN != 0,
                writable: failed || events & EPOLLOUT != 0,
            }
        })
    }
}

#[derive(Debug)]
pub(super) struct Poller {
    epoll: OwnedFd,
    wakes: File,
}

impl Poller {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: takes no pointers.
        let epoll = owned(unsafe { epoll_create1(CLOEXEC) })?;
        // SAFETY: takes no pointers.
        let wakes = owned(unsafe { eventfd(0, CLOEXEC | NONBLOCK) })?;
        let poller = Self {
            epoll,
            wakes: File::from(wakes),
        };
        // Edge-triggered, each wake is reported once without reading the counter back.
        poller.control(EPOLL_CTL_ADD, &poller.wakes, WAKE, EPOLLIN | EPOLLET)?;
        Ok(poller)
    }

    pub(super) fn add(&self, socket: &impl AsFd, key: usize, wait: Interest) -> io::Result<()> {
        if wait == Interest::NONE {
            return Ok(());
        }
        self.control(EPOLL_CTL_ADD, socket, key, flags(wait))
    }

    pub(super) fn modify(&self, socket: &impl AsFd, key: usize, wait: Interest) -> io::Result<()> {
        if wait == Interest::NONE {
            // epoll reports failures of whatever it has, asked or not, so it may not have this.
            return self.remove(socket);
        }
        match self.control(EPOLL_CTL_MOD, socket, key, flags(wait)) {
            Err(error) if error.raw_os_error() == Some(ENOENT) => self.add(socket, key, wait),
            result => result,
        }
    }

    pub(super) fn remove(&self, socket: &impl AsFd) -> io::Result<()> {
        match self.control(EPOLL_CTL_DEL, socket, 0, 0) {
            Err(error) if error.raw_os_error() != Some(ENOENT) => Err(error),
            _ => Ok(()),
        }
    }

    fn control(&self, op: c_int, fd: &impl AsFd, key: usize, events: u32) -> io::Result<()> {
        let mut event = EpollEvent {
            events,
            data: key as u64,
        };
        let fd = fd.as_fd().as_raw_fd();
        // SAFETY: both descriptors are open, and the event outlives the call, which copies it.
        check(unsafe { epoll_ctl(self.epoll.as_raw_fd(), op, fd, &raw mut event) })?;
        Ok(())
    }

    pub(super) fn wait(&self, buffer: &mut Buffer, timeout: Option<i32>) -> io::Result<()> {
        buffer.found = 0;
        let max = buffer.events.len() as c_int;
        let events = buffer.events.as_mut_ptr();
        let epoll = self.epoll.as_raw_fd();
        // SAFETY: the buffer holds `max` events, and nothing else uses it meanwhile.
        let found = unsafe { epoll_wait(epoll, events, max, timeout.unwrap_or(-1)) };
        match check(found) {
            Ok(found) => buffer.found = found as usize,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(super) fn wake(&self) -> io::Result<()> {
        (&self.wakes).write_all(&1u64.to_ne_bytes())
    }
}

fn flags(wait: Interest) -> u32 {
    let mut flags = 0;
    if wait.readable {
        flags |= EPOLLIN;
    }
    if wait.writable {
        flags |= EPOLLOUT;
    }
    flags
}

fn check(result: c_int) -> io::Result<c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

fn owned(fd: c_int) -> io::Result<OwnedFd> {
    let fd = check(fd)?;
    // SAFETY: a call just made this descriptor, and nothing else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
