//! Waiting on one connection, with a way to be woken from another thread (ADR 0073).
//!
//! Beside [`poll`](crate::poll), which waits on many, this is for a client: on Windows it needs
//! nothing that came after Windows 10. Elsewhere it is a [`Poller`](crate::poll::Poller) of its own.

use std::fmt;
use std::io;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
#[path = "wait/windows.rs"]
mod sys;
#[cfg(not(windows))]
#[path = "wait/other.rs"]
mod sys;

#[cfg(test)]
mod tests;

/// A connection that one thread waits on. The connection does not block.
pub struct Waiter {
    sys: sys::Waiter,
    bell: Arc<sys::Bell>,
}

/// Ends the waits of one [`Waiter`], from any thread. It may outlive it.
#[derive(Clone)]
pub struct Waker(Arc<sys::Bell>);

impl fmt::Debug for Waiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Waiter").field(self.socket()).finish()
    }
}

impl fmt::Debug for Waker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Waker")
    }
}

impl Waiter {
    /// Takes a connection, and makes it one that does not block.
    ///
    /// # Errors
    /// The system's.
    pub fn new(socket: TcpStream) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let bell = Arc::new(sys::Bell::new()?);
        Ok(Self {
            sys: sys::Waiter::new(socket, &bell)?,
            bell,
        })
    }

    /// The connection.
    #[must_use]
    pub fn socket(&self) -> &TcpStream {
        self.sys.socket()
    }

    /// What wakes this one.
    #[must_use]
    pub fn waker(&self) -> Waker {
        Waker(Arc::clone(&self.bell))
    }

    /// Waits until there is something to read, or the end, or room to write if `writable` says so,
    /// or it is woken, or the time is over. It may also return early, for nothing.
    ///
    /// Before each wait, reading has to have said that it would block, and so has writing if there
    /// is something to write. A system may tell only once of what was there before.
    ///
    /// # Errors
    /// The system's.
    pub fn wait(&mut self, writable: bool, timeout: Option<Duration>) -> io::Result<()> {
        self.sys.wait(&self.bell, writable, timeout)
    }
}

impl Waker {
    /// Ends the wait under way, or the next one if there is none. Several before a wait may end
    /// only one.
    ///
    /// # Errors
    /// The system's.
    pub fn wake(&self) -> io::Result<()> {
        self.0.ring()
    }
}
