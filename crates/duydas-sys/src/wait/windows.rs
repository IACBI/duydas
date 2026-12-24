//! Two events: one that Winsock sets for the socket, and one for the wake. Checked against the
//! Windows SDK headers (WinSock2.h, synchapi.h).

use std::ffi::c_void;
use std::io;
use std::net::TcpStream;
use std::os::windows::io::OwnedHandle;
use std::os::windows::io::{AsRawHandle as _, AsRawSocket as _, FromRawHandle as _};
use std::ptr;
use std::time::Duration;

use crate::com::Handle;

const FD_READ: i32 = 1 << 0;
const FD_WRITE: i32 = 1 << 1;
const FD_CLOSE: i32 = 1 << 5;
const FD_MAX_EVENTS: usize = 10;
const SOCKET_ERROR: i32 = -1;
const INFINITE: u32 = u32::MAX;
const WAIT_FAILED: u32 = u32::MAX;

/// `WSANETWORKEVENTS`.
#[repr(C)]
struct NetworkEvents {
    events: i32,
    errors: [i32; FD_MAX_EVENTS],
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAEventSelect(socket: usize, event: Handle, events: i32) -> i32;
    fn WSAEnumNetworkEvents(socket: usize, event: Handle, events: *mut NetworkEvents) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        attributes: *const c_void,
        manual_reset: i32,
        initial: i32,
        name: *const u16,
    ) -> Handle;
    safe fn SetEvent(event: Handle) -> i32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const Handle,
        wait_all: i32,
        milliseconds: u32,
    ) -> u32;
}

fn event(manual_reset: bool) -> io::Result<OwnedHandle> {
    // SAFETY: no attributes and no name are allowed; the rest are numbers.
    let event = unsafe { CreateEventW(ptr::null(), i32::from(manual_reset), 0, ptr::null()) };
    if event == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call just made this handle, and nothing else has it.
    Ok(unsafe { OwnedHandle::from_raw_handle(ptr::with_exposed_provenance_mut(event as usize)) })
}

fn number(handle: &OwnedHandle) -> Handle {
    handle.as_raw_handle().expose_provenance() as Handle
}

/// The event for the wake, which one wait takes back.
pub(super) struct Bell(OwnedHandle);

impl Bell {
    pub(super) fn new() -> io::Result<Self> {
        event(false).map(Self)
    }

    pub(super) fn ring(&self) -> io::Result<()> {
        if SetEvent(number(&self.0)) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(super) struct Waiter {
    /// Dropped before the event that Winsock sets for it.
    socket: TcpStream,
    network: OwnedHandle,
}

impl Waiter {
    pub(super) fn new(socket: TcpStream, _: &Bell) -> io::Result<Self> {
        let network = event(true)?;
        let raw = socket.as_raw_socket() as usize;
        let events = FD_READ | FD_WRITE | FD_CLOSE;
        // SAFETY: the socket and the event are open.
        if unsafe { WSAEventSelect(raw, number(&network), events) } == SOCKET_ERROR {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { socket, network })
    }

    pub(super) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    /// Room to write is always told of, but only after writing would have blocked, and once at the
    /// beginning.
    pub(super) fn wait(
        &mut self,
        bell: &Bell,
        _writable: bool,
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        let milliseconds = timeout.map_or(INFINITE, |timeout| {
            // Rounded up, so that a wait does not end before its time, and cut to what fits.
            u32::try_from(timeout.as_nanos().div_ceil(1_000_000))
                .map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
        });
        let handles = [number(&bell.0), number(&self.network)];
        // SAFETY: the two handles are open, and the array outlives the call.
        let woken = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, milliseconds) };
        match woken {
            WAIT_FAILED => Err(io::Error::last_os_error()),
            1 => self.take(),
            _ => Ok(()),
        }
    }

    /// Takes back the socket's event and what it was set for, both at once. What happened, reading
    /// and writing will say.
    fn take(&self) -> io::Result<()> {
        let mut events = NetworkEvents {
            events: 0,
            errors: [0; FD_MAX_EVENTS],
        };
        let raw = self.socket.as_raw_socket() as usize;
        // SAFETY: the socket and the event are open, and `events` is writable for the whole call.
        let result = unsafe { WSAEnumNetworkEvents(raw, number(&self.network), &raw mut events) };
        if result == SOCKET_ERROR {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
