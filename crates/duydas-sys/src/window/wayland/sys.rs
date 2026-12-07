//! Hand-written libc declarations the Wayland backend needs beyond what `std` offers: passing
//! file descriptors over the socket, memory files and `poll`. Layouts are the Linux kernel's,
//! which glibc and musl share on little-endian targets.

#![allow(
    non_camel_case_types,
    reason = "names follow the C declarations, so they can be checked against them"
)]

use std::ffi::{c_char, c_int, c_short, c_uint, c_ulong, c_void};

/// A buffer for `sendmsg` and `recvmsg`.
#[repr(C)]
pub(super) struct iovec {
    pub(super) iov_base: *mut c_void,
    pub(super) iov_len: usize,
}

/// `struct msghdr`. The lengths are `size_t` as the kernel reads them; musl declares
/// two of them as `int` followed by padding, which is the same memory on little-endian
/// targets.
#[repr(C)]
pub(super) struct msghdr {
    pub(super) msg_name: *mut c_void,
    pub(super) msg_namelen: c_uint,
    pub(super) msg_iov: *mut iovec,
    pub(super) msg_iovlen: usize,
    pub(super) msg_control: *mut c_void,
    pub(super) msg_controllen: usize,
    pub(super) msg_flags: c_int,
}

#[repr(C)]
pub(super) struct pollfd {
    pub(super) fd: c_int,
    pub(super) events: c_short,
    pub(super) revents: c_short,
}

#[cfg(any(target_arch = "mips", target_arch = "mips64", target_arch = "sparc64"))]
pub(super) const SOL_SOCKET: c_int = 0xffff;
#[cfg(not(any(target_arch = "mips", target_arch = "mips64", target_arch = "sparc64")))]
pub(super) const SOL_SOCKET: c_int = 1;
pub(super) const SCM_RIGHTS: c_int = 1;
pub(super) const MSG_CTRUNC: c_int = 0x8;
pub(super) const MSG_DONTWAIT: c_int = 0x40;
pub(super) const MSG_NOSIGNAL: c_int = 0x4000;
pub(super) const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;

pub(super) const POLLIN: c_short = 0x001;
pub(super) const POLLOUT: c_short = 0x004;
pub(super) const POLLERR: c_short = 0x008;
pub(super) const POLLHUP: c_short = 0x010;

pub(super) const MFD_CLOEXEC: c_uint = 1;
pub(super) const MFD_ALLOW_SEALING: c_uint = 2;
pub(super) const F_ADD_SEALS: c_int = 1033;
pub(super) const F_SEAL_SEAL: c_int = 0x1;
pub(super) const F_SEAL_SHRINK: c_int = 0x2;

pub(super) const RTLD_NOW: c_int = 2;
pub(super) const RTLD_LOCAL: c_int = 0;

unsafe extern "C" {
    pub(super) fn sendmsg(fd: c_int, msg: *const msghdr, flags: c_int) -> isize;
    pub(super) fn recvmsg(fd: c_int, msg: *mut msghdr, flags: c_int) -> isize;
    pub(super) fn poll(fds: *mut pollfd, nfds: c_ulong, timeout: c_int) -> c_int;
    pub(super) fn memfd_create(name: *const c_char, flags: c_uint) -> c_int;
    pub(super) fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    pub(super) fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    pub(super) fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}
