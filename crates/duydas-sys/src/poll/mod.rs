//! Waiting on many sockets at once (ADR 0057): epoll on Linux, kqueue on macOS, and an I/O
//! completion port with socket notifications on Windows.
//!
//! A [`Poller`] says which sockets can be read or written. It is level-triggered: as long as a
//! socket is ready, every [`Poller::wait`] says so. The sockets are `std`'s, and have to be
//! non-blocking, as a socket may turn out not to be ready after all.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(target_os = "linux")]
#[path = "epoll.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "kqueue.rs"]
mod sys;
#[cfg(windows)]
#[path = "iocp.rs"]
mod sys;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "unsupported.rs"]
mod sys;

#[cfg(test)]
mod tests;

/// What can be waited on: a socket.
#[cfg(unix)]
pub use std::os::fd::AsFd as Source;
/// What can be waited on: a socket.
#[cfg(windows)]
pub use std::os::windows::io::AsSocket as Source;

/// The key of the poller's own wakes, which no socket may have.
const WAKE: usize = usize::MAX;

/// What to wait for on a socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interest {
    /// That it has something to read, or to accept.
    pub readable: bool,
    /// That it has room to write.
    pub writable: bool,
}

impl Interest {
    /// Nothing for now, not even that it failed: that is reported once it waits again.
    pub const NONE: Self = Self::new(false, false);
    /// Something to read, or to accept.
    pub const READ: Self = Self::new(true, false);
    /// Room to write.
    pub const WRITE: Self = Self::new(false, true);
    /// Either.
    pub const BOTH: Self = Self::new(true, true);

    const fn new(readable: bool, writable: bool) -> Self {
        Self { readable, writable }
    }
}

/// A socket that is ready.
///
/// A connection that failed is reported as both readable and writable, whichever of the two was
/// asked for: reading or writing then gives the error. One whose peer stopped sending is
/// readable, and reads nothing once the rest is read. That this end shut it down itself is not
/// an event on every system.
///
/// A UDP socket is readable when a datagram it sent was refused. Receiving then gives an error
/// that is about that datagram: the socket goes on working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// The key the socket was added with.
    pub key: usize,
    /// Reading will not block.
    pub readable: bool,
    /// Writing will not block.
    pub writable: bool,
}

/// What a [`Poller::wait`] found. Keep it for the next one, to reuse its memory.
#[derive(Debug)]
pub struct Events {
    buffer: sys::Buffer,
    found: Vec<Event>,
}

impl Events {
    /// Room for this many at a time. Sockets that do not fit are reported by the next wait.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.clamp(1, 65_536);
        Self {
            buffer: sys::Buffer::new(capacity),
            found: Vec::with_capacity(capacity),
        }
    }

    /// The sockets that are ready. One may be there twice, once to read and once to write.
    pub fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        self.found.iter().copied()
    }

    /// Whether none is.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }
}

/// Waits on many sockets at once.
#[derive(Debug)]
pub struct Poller {
    sys: sys::Poller,
    /// A wake is on its way, so another need not be sent.
    woken: AtomicBool,
}

impl Poller {
    /// A poller with no sockets.
    ///
    /// # Errors
    /// The system's, and [`io::ErrorKind::Unsupported`] on Windows before 11 or Server 2022.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            sys: sys::Poller::new()?,
            woken: AtomicBool::new(false),
        })
    }

    /// Waits on this socket too, and reports it by `key`.
    ///
    /// Each socket is added once, to one poller. Dropping it removes it, but an event found
    /// before may still come: give each socket a key that no earlier one had. Of one that was
    /// cloned (`try_clone`), add only one, and remove that one before dropping it: the clones
    /// would keep it there.
    ///
    /// # Errors
    /// [`io::ErrorKind::InvalidInput`] for the key `usize::MAX`, and the system's.
    pub fn add(&self, socket: &impl Source, key: usize, interest: Interest) -> io::Result<()> {
        self.sys.add(socket, checked(key)?, interest)
    }

    /// Changes what to wait for on a socket that was added, with the key it was added with.
    ///
    /// # Errors
    /// As for [`Self::add`].
    pub fn modify(&self, socket: &impl Source, key: usize, interest: Interest) -> io::Result<()> {
        self.sys.modify(socket, checked(key)?, interest)
    }

    /// Stops waiting on a socket, for good. An event found before may still come.
    /// Not every system tells that a socket was not added.
    ///
    /// # Errors
    /// The system's.
    pub fn remove(&self, socket: &impl Source) -> io::Result<()> {
        self.sys.remove(socket)
    }

    /// Waits until a socket is ready, [`Self::wake`] is called or the time is over, whichever is
    /// first, and puts the sockets in `events`. It may also return early, with none.
    ///
    /// # Errors
    /// The system's.
    pub fn wait(&self, events: &mut Events, timeout: Option<Duration>) -> io::Result<()> {
        events.found.clear();
        self.sys.wait(&mut events.buffer, millis(timeout))?;
        for event in events.buffer.iter() {
            if event.key == WAKE {
                // Before the caller looks for what it was woken for: a wake after this sends
                // another.
                self.woken.swap(false, Ordering::AcqRel);
            } else if event.readable || event.writable {
                events.found.push(event);
            }
        }
        Ok(())
    }

    /// Ends the wait under way on another thread, or the next one if there is none. Several
    /// before a wait may end only one.
    ///
    /// # Errors
    /// The system's. Wakes from other threads at the same moment may then be lost too.
    pub fn wake(&self) -> io::Result<()> {
        if self.woken.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.sys
            .wake()
            .inspect_err(|_| self.woken.store(false, Ordering::Release))
    }
}

fn checked(key: usize) -> io::Result<usize> {
    if key == WAKE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(key)
}

/// Whole milliseconds, rounded up so that a wait does not end before its time, and cut to what
/// every system takes: a longer wait returns early.
fn millis(timeout: Option<Duration>) -> Option<i32> {
    timeout.map(|timeout| i32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX))
}
