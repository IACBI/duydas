//! How much the system keeps of what is sent over TCP. The standard library has no way to say so.

use std::ffi::{c_int, c_void};
use std::io;
use std::net::TcpStream;

/// Has the system take only about so many bytes that the peer has not received yet, and not as many
/// as it would like. For what is of no use when it comes late: whoever sends it notices sooner that
/// the peer is behind. Some systems take twice as many.
///
/// # Errors
///
/// The system's.
pub fn set_send_buffer(socket: &TcpStream, bytes: u32) -> io::Result<()> {
    let bytes = c_int::try_from(bytes).unwrap_or(c_int::MAX);
    let (value, length) = ((&raw const bytes).cast(), size_of::<c_int>() as u32);
    // SAFETY: the value is a number of that length, which is there until the call returns, and the
    // socket is open as long as it is borrowed.
    let result = unsafe { setsockopt(raw(socket), SOL_SOCKET, SO_SNDBUF, value, length) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// Checked against Linux's `asm-generic/socket.h`, macOS's `sys/socket.h` and `WinSock2.h`.
const SOL_SOCKET: c_int = if cfg!(target_os = "linux") { 1 } else { 0xffff };
const SO_SNDBUF: c_int = if cfg!(target_os = "linux") { 7 } else { 0x1001 };

#[cfg(unix)]
type Raw = c_int;
#[cfg(windows)]
type Raw = usize;

#[cfg(unix)]
fn raw(socket: &TcpStream) -> Raw {
    std::os::fd::AsRawFd::as_raw_fd(socket)
}

#[cfg(windows)]
fn raw(socket: &TcpStream) -> Raw {
    std::os::windows::io::AsRawSocket::as_raw_socket(socket) as usize
}

#[cfg_attr(windows, link(name = "ws2_32"))]
unsafe extern "system" {
    fn setsockopt(
        socket: Raw,
        level: c_int,
        name: c_int,
        value: *const c_void,
        length: u32,
    ) -> c_int;
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Write as _};
    use std::net::{TcpListener, TcpStream};

    use super::set_send_buffer;

    /// How much goes to someone who does not listen.
    fn taken(bytes: Option<u32>) -> usize {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().expect("its address");
        let mut from = TcpStream::connect(address).expect("connected");
        let (_to, _) = listener.accept().expect("accepted");
        from.set_nonblocking(true).expect("set");
        if let Some(bytes) = bytes {
            set_send_buffer(&from, bytes).expect("set");
        }
        let mut taken = 0;
        loop {
            match from.write(&[7; 1000]) {
                Ok(some) => taken += some,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return taken,
                Err(error) => panic!("{error}"),
            }
        }
    }

    #[test]
    fn the_system_takes_less_than_it_would_like() {
        let (few, usual) = (taken(Some(16 * 1024)), taken(None));
        assert!(few < usual, "{few} and {usual}");
    }
}
