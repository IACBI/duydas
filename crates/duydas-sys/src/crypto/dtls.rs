//! DTLS 1.2 with DTLS-SRTP (RFC 5764, RFC 6347) from Mbed TLS, sans-IO (ADR 0053).
//!
//! Each end has a [`Certificate`]: a P-256 key pair, made here, and a self-signed certificate for
//! it. The peer takes it by its SHA-256 fingerprint, signalled apart (RFC 8122), and nothing
//! else: a certificate whose fingerprint is not the one expected fails the handshake.
//!
//! A [`Dtls`] session is fed the datagrams that came and the time, in milliseconds from any
//! fixed point, and gives the datagrams to send and when it next needs to be woken. Once
//! connected, it gives the SRTP keying material the handshake agreed. Only
//! `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` on P-256 and the SRTP profile
//! `SRTP_AES128_CM_HMAC_SHA1_80` are offered or taken, as WebRTC requires (RFC 8827 §6.5).

use std::fmt;
use std::ptr::NonNull;
use std::sync::Arc;

use super::{Error, init, wipe};

#[cfg(test)]
mod tests;

mod ffi {
    /// `struct duydas_certificate`, whose layout is the glue's.
    #[repr(C)]
    pub(super) struct Certificate {
        _private: [u8; 0],
    }

    /// `struct duydas_dtls`, whose layout is the glue's.
    #[repr(C)]
    pub(super) struct Dtls {
        _private: [u8; 0],
    }

    // crypto/dtls.c, over the library's DTLS.
    unsafe extern "C" {
        pub(super) fn duydas_certificate_new(out: *mut *mut Certificate) -> i32;
        pub(super) fn duydas_certificate_free(certificate: *mut Certificate);
        pub(super) fn duydas_certificate_der(
            certificate: *const Certificate,
            length: *mut usize,
        ) -> *const u8;
        pub(super) fn duydas_certificate_fingerprint(certificate: *const Certificate) -> *const u8;
        pub(super) fn duydas_dtls_new(
            server: i32,
            certificate: *const Certificate,
            fingerprint: *const u8,
            mtu: u16,
            now: u64,
            out: *mut *mut Dtls,
        ) -> i32;
        pub(super) fn duydas_dtls_free(dtls: *mut Dtls);
        pub(super) fn duydas_dtls_receive(
            dtls: *mut Dtls,
            now: u64,
            data: *const u8,
            length: usize,
        );
        pub(super) fn duydas_dtls_timeout(dtls: *mut Dtls, now: u64);
        pub(super) fn duydas_dtls_deadline(dtls: *const Dtls) -> i64;
        pub(super) fn duydas_dtls_transmit(
            dtls: *mut Dtls,
            buffer: *mut u8,
            size: usize,
            length: *mut usize,
        ) -> i32;
        pub(super) fn duydas_dtls_state(
            dtls: *const Dtls,
            state: *mut i32,
            reason: *mut i32,
            code: *mut i32,
        );
        pub(super) fn duydas_dtls_keying_material(
            dtls: *mut Dtls,
            material: *mut u8,
            length: usize,
        ) -> i32;
        pub(super) fn duydas_dtls_close(dtls: *mut Dtls, now: u64);
        #[cfg(test)]
        pub(super) fn duydas_dtls_srtp_exporter(
            master: *const u8,
            client_random: *const u8,
            server_random: *const u8,
            out: *mut u8,
            length: usize,
        ) -> i32;
        #[cfg(test)]
        pub(super) fn duydas_dtls_randoms(
            dtls: *const Dtls,
            client_random: *mut u8,
            server_random: *mut u8,
        );
    }
}

/// The length of a SHA-256 fingerprint.
pub const FINGERPRINT: usize = 32;

/// The longest datagram a session sends (its MTU): under IPv6's smallest MTU, 1280 bytes, less
/// the IPv6 and UDP headers, as WebRTC keeps it.
pub const MTU: usize = 1200;

/// A P-256 key pair and a self-signed certificate for it, which says nothing of who holds it.
///
/// RFC 8827 §6.5 has a new one made for every call by default, so that calls cannot be linked,
/// and allows one to be kept across calls: a session takes it in an [`Arc`]. The private key
/// stays in the library, which destroys it when the certificate is dropped.
pub struct Certificate {
    raw: NonNull<ffi::Certificate>,
}

// SAFETY: the glue's certificate is only read once made: by the library's handshakes, which sign
// with its key through PSA (which locks), and by the accessors below. Nothing in it is tied to a
// thread.
unsafe impl Send for Certificate {}
// SAFETY: as for Send; every use after it is made only reads it.
unsafe impl Sync for Certificate {}

impl Certificate {
    /// Makes a new key pair from the library's random generator, and its certificate.
    pub fn generate() -> Result<Self, Error> {
        init()?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: the glue writes the new certificate, or null, through a pointer to a local.
        let status = unsafe { ffi::duydas_certificate_new(&raw mut raw) };
        Error::check(status)?;
        let raw = NonNull::new(raw).ok_or(Error::InsufficientMemory)?;
        Ok(Self { raw })
    }

    /// The certificate, in DER, as it goes to the peer.
    pub fn der(&self) -> &[u8] {
        let mut length = 0;
        // SAFETY: the certificate is alive; the glue writes the length through a pointer to a
        // local and returns a pointer into the certificate's own DER.
        let data = unsafe { ffi::duydas_certificate_der(self.raw.as_ptr(), &raw mut length) };
        // SAFETY: that DER is `length` bytes, unchanged until the certificate is freed, which
        // the borrow of self outlasts.
        unsafe { std::slice::from_raw_parts(data, length) }
    }

    /// The SHA-256 of the certificate's DER, which the peer is to be told (RFC 8122 §5).
    pub fn fingerprint(&self) -> [u8; FINGERPRINT] {
        // SAFETY: the certificate is alive; the glue returns a pointer to its own fingerprint.
        let data = unsafe { ffi::duydas_certificate_fingerprint(self.raw.as_ptr()) };
        // SAFETY: the fingerprint is FINGERPRINT bytes in the certificate, which is alive.
        let bytes = unsafe { std::slice::from_raw_parts(data, FINGERPRINT) };
        let mut fingerprint = [0; FINGERPRINT];
        fingerprint.copy_from_slice(bytes);
        fingerprint
    }
}

impl Drop for Certificate {
    fn drop(&mut self) {
        // SAFETY: the certificate is this value's own, freed once, here; every session that
        // uses it holds an Arc to it, so none is left.
        unsafe { ffi::duydas_certificate_free(self.raw.as_ptr()) };
    }
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificate").finish_non_exhaustive()
    }
}

/// Which end of the handshake a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Says hello first.
    Client,
    /// Waits for the client's hello.
    Server,
}

/// Why a session failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The peer's certificate is not the one whose fingerprint was given.
    Fingerprint,
    /// The peer stopped answering: nothing came within 123 s of the first send, over seven
    /// sends; or, for a server, no ClientHello came within 123 s of its start.
    Timeout,
    /// The peer ended the handshake with a fatal alert.
    Alert,
    /// The peer agreed to no SRTP profile, or to one with a master key identifier.
    NoSrtp,
    /// The library failed otherwise, with this error.
    Other(i32),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fingerprint => {
                f.write_str("the peer's certificate is not the one its fingerprint names")
            }
            Self::Timeout => f.write_str("the peer stopped answering the DTLS handshake"),
            Self::Alert => f.write_str("the peer ended the DTLS handshake with an alert"),
            Self::NoSrtp => f.write_str("the peer agreed to no SRTP profile"),
            Self::Other(code) => write!(f, "the DTLS handshake failed with {code}"),
        }
    }
}

/// Where a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The handshake is under way.
    Handshaking,
    /// The handshake is done: the keying material can be had.
    Connected,
    /// Closed, by either end.
    Closed,
    /// Failed, and nothing more is sent.
    Failed(Failure),
}

/// SRTP's master keys and salts, as the handshake exported them (RFC 5764 §4.2), for
/// `SRTP_AES128_CM_HMAC_SHA1_80`: wiped when dropped.
pub struct KeyingMaterial {
    bytes: [u8; Self::LENGTH],
}

impl KeyingMaterial {
    const KEY: usize = 16;
    const SALT: usize = 14;
    const LENGTH: usize = 2 * (Self::KEY + Self::SALT);

    /// The master key that protects what the client sends.
    pub fn client_key(&self) -> &[u8] {
        &self.bytes[..Self::KEY]
    }

    /// The master key that protects what the server sends.
    pub fn server_key(&self) -> &[u8] {
        &self.bytes[Self::KEY..2 * Self::KEY]
    }

    /// The master salt for what the client sends.
    pub fn client_salt(&self) -> &[u8] {
        &self.bytes[2 * Self::KEY..2 * Self::KEY + Self::SALT]
    }

    /// The master salt for what the server sends.
    pub fn server_salt(&self) -> &[u8] {
        &self.bytes[2 * Self::KEY + Self::SALT..]
    }
}

impl Drop for KeyingMaterial {
    fn drop(&mut self) {
        wipe(&mut self.bytes);
    }
}

impl fmt::Debug for KeyingMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyingMaterial").finish_non_exhaustive()
    }
}

/// One end of a DTLS-SRTP handshake, sans-IO.
///
/// Times are milliseconds from any fixed point, never going back. Datagrams in are the DTLS
/// ones only: telling them from STUN and SRTP on the shared port (RFC 7983) is the caller's.
pub struct Dtls {
    raw: NonNull<ffi::Dtls>,
    /// Kept alive while the library holds pointers into it.
    _certificate: Arc<Certificate>,
}

// SAFETY: a session is used by one thread at a time (every call takes &mut self, or &self only
// to read), and holds nothing tied to a thread: its certificate is Send and Sync, and the
// library's shared state locks.
unsafe impl Send for Dtls {}

impl Dtls {
    /// A session with this end's `certificate`, taking only a peer whose certificate's SHA-256
    /// is `fingerprint`. A client sends its hello at once.
    pub fn new(
        role: Role,
        certificate: Arc<Certificate>,
        fingerprint: &[u8; FINGERPRINT],
        now: u64,
    ) -> Result<Self, Error> {
        init()?;
        let server = i32::from(role == Role::Server);
        let mut raw = std::ptr::null_mut();
        // SAFETY: the certificate is alive (and is kept so in the session), the fingerprint is
        // FINGERPRINT readable bytes, copied; the glue writes the session, or null, through a
        // pointer to a local.
        let status = unsafe {
            ffi::duydas_dtls_new(
                server,
                certificate.raw.as_ptr(),
                fingerprint.as_ptr(),
                MTU as u16,
                now,
                &raw mut raw,
            )
        };
        Error::check(status)?;
        let raw = NonNull::new(raw).ok_or(Error::InsufficientMemory)?;
        Ok(Self {
            raw,
            _certificate: certificate,
        })
    }

    /// Takes a DTLS datagram that came from the peer.
    pub fn receive(&mut self, now: u64, datagram: &[u8]) {
        // SAFETY: the session is alive and this value's alone; the datagram is readable for its
        // length, and the glue keeps no pointer to it after the call.
        unsafe {
            ffi::duydas_dtls_receive(self.raw.as_ptr(), now, datagram.as_ptr(), datagram.len())
        };
    }

    /// Does what is due by `now`: sends the last flight again, or gives up.
    pub fn handle_timeout(&mut self, now: u64) {
        // SAFETY: the session is alive and this value's alone.
        unsafe { ffi::duydas_dtls_timeout(self.raw.as_ptr(), now) };
    }

    /// When [`handle_timeout`](Self::handle_timeout) is next due, if ever.
    pub fn deadline(&self) -> Option<u64> {
        // SAFETY: the session is alive; the glue only reads it.
        let deadline = unsafe { ffi::duydas_dtls_deadline(self.raw.as_ptr()) };
        u64::try_from(deadline).ok()
    }

    /// The next datagram to send to the peer.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        let mut buffer = vec![0; MTU];
        let mut length = 0;
        // SAFETY: the session is alive and this value's alone; the buffer is writable for its
        // length, and the glue writes the length through a pointer to a local.
        let sent = unsafe {
            ffi::duydas_dtls_transmit(
                self.raw.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &raw mut length,
            )
        };
        // The glue queues nothing longer than the MTU, so the buffer always fits.
        debug_assert!(sent >= 0, "the glue refused to transmit: {sent}");
        if sent != 1 {
            return None;
        }
        buffer.truncate(length);
        Some(buffer)
    }

    /// Where the session is.
    pub fn state(&self) -> State {
        let (mut state, mut reason, mut code) = (0, 0, 0);
        // SAFETY: the session is alive; the glue reads it and writes through pointers to
        // locals.
        unsafe {
            ffi::duydas_dtls_state(
                self.raw.as_ptr(),
                &raw mut state,
                &raw mut reason,
                &raw mut code,
            );
        }
        match state {
            0 => State::Handshaking,
            1 => State::Connected,
            2 => State::Closed,
            _ => State::Failed(match reason {
                1 => Failure::Fingerprint,
                2 => Failure::Timeout,
                3 => Failure::Alert,
                4 => Failure::NoSrtp,
                _ => Failure::Other(code),
            }),
        }
    }

    /// SRTP's keying material, once connected; [`Error::Other`] before.
    pub fn keying_material(&mut self) -> Result<KeyingMaterial, Error> {
        let mut material = KeyingMaterial {
            bytes: [0; KeyingMaterial::LENGTH],
        };
        // SAFETY: the session is alive and this value's alone; the material is writable for
        // its length.
        let status = unsafe {
            ffi::duydas_dtls_keying_material(
                self.raw.as_ptr(),
                material.bytes.as_mut_ptr(),
                material.bytes.len(),
            )
        };
        Error::check(status)?;
        Ok(material)
    }

    /// Ends the session: a connected one tells the peer with close_notify.
    pub fn close(&mut self, now: u64) {
        // SAFETY: the session is alive and this value's alone.
        unsafe { ffi::duydas_dtls_close(self.raw.as_ptr(), now) };
    }
}

impl Drop for Dtls {
    fn drop(&mut self) {
        // SAFETY: the session is this value's own, freed once, here, before its certificate
        // (a field, dropped after this).
        unsafe { ffi::duydas_dtls_free(self.raw.as_ptr()) };
    }
}

impl fmt::Debug for Dtls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dtls")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}
