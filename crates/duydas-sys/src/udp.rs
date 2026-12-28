//! UDP sockets of IPv6 that leave IPv4 alone. The standard library has no way to say so, and what
//! it opens takes both on Linux and macOS, so that no other socket can have the port of IPv4.

use std::io;
use std::net::{SocketAddrV6, UdpSocket};

/// Opens a socket at this address that takes nothing over IPv4, also if the address is that for
/// all.
///
/// # Errors
///
/// The system's, such as for an address that is taken.
pub fn bind_v6(address: SocketAddrV6) -> io::Result<UdpSocket> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return unix::open(&address);
    // On Windows that is how they are.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    UdpSocket::bind(address)
}

/// Checked against Linux's `bits/socket.h` and `bits/in.h` and macOS's `sys/socket.h`,
/// `netinet6/in6.h` and `sys/fcntl.h`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::net::{SocketAddrV6, UdpSocket};
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

    #[repr(C)]
    struct Address {
        #[cfg(target_os = "macos")]
        length: u8,
        #[cfg(target_os = "macos")]
        family: u8,
        #[cfg(target_os = "linux")]
        family: u16,
        /// In network order, and so are the next two.
        port: [u8; 2],
        flow: [u8; 4],
        ip: [u8; 16],
        scope: u32,
    }

    const LENGTH: u32 = 28;
    const _: () = assert!(size_of::<Address>() == LENGTH as usize);

    const AF_INET6: c_int = if cfg!(target_os = "macos") { 30 } else { 10 };
    const SOCK_DGRAM: c_int = 2;
    #[cfg(target_os = "linux")]
    const SOCK_CLOEXEC: c_int = 0o2_000_000;
    const IPPROTO_IPV6: c_int = 41;
    const IPV6_V6ONLY: c_int = if cfg!(target_os = "macos") { 27 } else { 26 };
    #[cfg(target_os = "macos")]
    const F_SETFD: c_int = 2;
    #[cfg(target_os = "macos")]
    const FD_CLOEXEC: c_int = 1;

    unsafe extern "C" {
        fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
        fn setsockopt(
            fd: c_int,
            level: c_int,
            name: c_int,
            value: *const c_void,
            length: u32,
        ) -> c_int;
        fn bind(fd: c_int, address: *const Address, length: u32) -> c_int;
        #[cfg(target_os = "macos")]
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    }

    fn check(result: c_int) -> io::Result<c_int> {
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(result)
    }

    pub(super) fn open(address: &SocketAddrV6) -> io::Result<UdpSocket> {
        #[cfg(target_os = "linux")]
        let kind = SOCK_DGRAM | SOCK_CLOEXEC;
        #[cfg(target_os = "macos")]
        let kind = SOCK_DGRAM;
        // SAFETY: takes no pointers.
        let fd = check(unsafe { socket(AF_INET6, kind, 0) })?;
        // SAFETY: it was just opened, and nobody else has it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        #[cfg(target_os = "macos")]
        // SAFETY: takes no pointers, and a number for this command.
        check(unsafe { fcntl(fd.as_raw_fd(), F_SETFD, FD_CLOEXEC) })?;
        let yes: c_int = 1;
        let (value, length) = ((&raw const yes).cast(), size_of::<c_int>() as u32);
        // SAFETY: the value is a number of that length, which is there until the call returns.
        check(unsafe { setsockopt(fd.as_raw_fd(), IPPROTO_IPV6, IPV6_V6ONLY, value, length) })?;
        let address = Address {
            #[cfg(target_os = "macos")]
            length: LENGTH as u8,
            family: AF_INET6 as _,
            port: address.port().to_be_bytes(),
            flow: address.flowinfo().to_be_bytes(),
            ip: address.ip().octets(),
            scope: address.scope_id(),
        };
        // SAFETY: the address has the system's form and that length, and is there until the call
        // returns.
        check(unsafe { bind(fd.as_raw_fd(), &raw const address, LENGTH) })?;
        Ok(UdpSocket::from(fd))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
    use std::time::Duration;

    use super::bind_v6;

    #[test]
    fn a_port_of_ipv6_leaves_that_of_ipv4_free() {
        let any = SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0);
        let Ok(probe) = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)) else {
            eprintln!("this machine has no IPv6");
            return;
        };
        // Someone else may have the port of IPv4, so there are some tries.
        let (v6, v4, port) = (0..20)
            .find_map(|_| {
                let v6 = bind_v6(any).expect("a socket");
                let port = v6.local_addr().expect("its address").port();
                let v4 = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).ok()?;
                Some((v6, v4, port))
            })
            .expect("both");
        let mut buffer = [0; 8];
        for socket in [&v6, &v4] {
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("a timeout");
        }
        let from = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        from.send_to(b"four", (Ipv4Addr::LOCALHOST, port))
            .expect("sent");
        let (length, _) = v4.recv_from(&mut buffer).expect("received");
        assert_eq!(&buffer[..length], b"four");
        probe
            .send_to(b"six", (Ipv6Addr::LOCALHOST, port))
            .expect("sent");
        let (length, from) = v6.recv_from(&mut buffer).expect("received");
        assert_eq!(&buffer[..length], b"six");
        assert_eq!(Some(from), probe.local_addr().ok());
        // An answer goes back, and the port is taken now.
        v6.send_to(b"back", from).expect("sent");
        let (length, from) = probe.recv_from(&mut buffer).expect("received");
        assert_eq!((&buffer[..length], from.port()), (&b"back"[..], port));
        let taken = bind_v6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, 0));
        assert_eq!(
            taken.expect_err("taken").kind(),
            std::io::ErrorKind::AddrInUse
        );
        assert!(matches!(from, SocketAddr::V6(_)));
    }
}
