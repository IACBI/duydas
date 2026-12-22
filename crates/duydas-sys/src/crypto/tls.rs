//! TLS 1.3 (RFC 8446) from Mbed TLS, sans-IO (ADR 0061).
//!
//! A [`Tls`] session is fed the bytes that came, and gives the data that was in them and the
//! bytes to send. A server's sessions share a [`ServerConfig`], with its certificates and key; a
//! client's share a [`ClientConfig`], with the authorities it trusts, or with the system's trust
//! (ADR 0062). The client checks that the server's certificate comes from one of them, is for the
//! host it wanted, and holds at the time it is told.
//!
//! Only TLS 1.3 with `TLS_AES_128_GCM_SHA256` is offered or taken, with keys agreed on X25519 or
//! P-256. Every handshake is a full one.

use std::ffi::CString;
use std::fmt;
use std::net::IpAddr;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Error, init, wipe};

mod system;
#[cfg(test)]
mod tests;

mod ffi {
    use std::ffi::c_char;
    #[cfg(any(windows, target_os = "macos", test))]
    use std::ffi::c_void;

    /// `duydas_tls_judge`.
    #[cfg(any(windows, target_os = "macos", test))]
    pub(super) type Judge = unsafe extern "C" fn(
        context: *const c_void,
        certificates: *const *const u8,
        lengths: *const usize,
        count: usize,
        name: *const c_char,
        seconds: i64,
    ) -> i32;

    /// `struct duydas_tls_config`, whose layout is the glue's.
    #[repr(C)]
    pub(super) struct Config {
        _private: [u8; 0],
    }

    /// `struct duydas_tls`, whose layout is the glue's.
    #[repr(C)]
    pub(super) struct Tls {
        _private: [u8; 0],
    }

    // crypto/tls.c, over the library's TLS.
    unsafe extern "C" {
        pub(super) fn duydas_tls_server_config(
            chain: *const u8,
            chain_length: usize,
            key: *const u8,
            key_length: usize,
            out: *mut *mut Config,
        ) -> i32;
        pub(super) fn duydas_tls_client_config(
            authorities: *const u8,
            length: usize,
            skipped: *mut i32,
            out: *mut *mut Config,
        ) -> i32;
        #[cfg(any(windows, target_os = "macos", test))]
        pub(super) fn duydas_tls_system_config(
            judge: Judge,
            context: *const c_void,
            out: *mut *mut Config,
        ) -> i32;
        pub(super) fn duydas_tls_speak_postgresql(config: *mut Config) -> i32;
        pub(super) fn duydas_tls_config_free(config: *mut Config);
        pub(super) fn duydas_tls_new(
            config: *const Config,
            name: *const c_char,
            address: *const u8,
            address_length: usize,
            now: *const i32,
            seconds: i64,
            out: *mut *mut Tls,
        ) -> i32;
        pub(super) fn duydas_tls_free(tls: *mut Tls);
        pub(super) fn duydas_tls_receive(
            tls: *mut Tls,
            input: *const u8,
            input_length: usize,
            taken: *mut usize,
            data: *mut u8,
            data_size: usize,
            data_length: *mut usize,
            out: *mut u8,
            out_size: usize,
            out_length: *mut usize,
        ) -> i32;
        pub(super) fn duydas_tls_send(
            tls: *mut Tls,
            data: *const u8,
            length: usize,
            taken: *mut usize,
            out: *mut u8,
            out_size: usize,
            out_length: *mut usize,
        ) -> i32;
        pub(super) fn duydas_tls_close(
            tls: *mut Tls,
            out: *mut u8,
            out_size: usize,
            out_length: *mut usize,
        ) -> i32;
        pub(super) fn duydas_tls_state(
            tls: *const Tls,
            state: *mut i32,
            reason: *mut i32,
            code: *mut i32,
        );
        #[cfg(test)]
        pub(super) fn duydas_tls_check(
            tls: *mut Tls,
            config: *mut Config,
            name: *const c_char,
            chain: *const u8,
            length: usize,
            flags: *mut u32,
        ) -> i32;
        #[cfg(test)]
        pub(super) fn duydas_tls_wear(tls: *mut Tls, blocks: u64);
    }
}

/// Why a server's certificates and key were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityError {
    /// There is no certificate in PEM, or one that cannot be read.
    Chain,
    /// There is no private key in PEM, or it cannot be read, as one with a password.
    Key,
    /// The key is not one on P-256 or P-384.
    KeyNotSupported,
    /// The key is not that of the first certificate.
    NotItsKey,
    /// The certificate says that it is not for a server.
    NotForServers,
    /// The certificates take more than about 8 KiB together.
    ChainTooLong,
    /// The library failed.
    Crypto(Error),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Chain => f.write_str("the certificates cannot be read; they have to be in PEM"),
            Self::Key => f.write_str(
                "the private key cannot be read; it has to be in PEM and without a password",
            ),
            Self::KeyNotSupported => {
                f.write_str("the key has to be an elliptic-curve one, on P-256 or P-384")
            }
            Self::NotItsKey => f.write_str("the private key is not that of the first certificate"),
            Self::NotForServers => f.write_str("the certificate is not for a server"),
            Self::ChainTooLong => f.write_str("the certificates are too long together"),
            Self::Crypto(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for IdentityError {}

/// The glue's configuration, freed when dropped.
struct Config(NonNull<ffi::Config>);

#[cfg(any(windows, target_os = "macos", test))]
impl Config {
    /// A client's, which asks `judge` whether it trusts a server.
    ///
    /// # Safety
    ///
    /// `judge` can be called with `context`, from any thread, for as long as this is used.
    unsafe fn asking(judge: ffi::Judge, context: *const std::ffi::c_void) -> Result<Self, Error> {
        init()?;
        let mut raw = ptr::null_mut();
        // SAFETY: the caller vouches for the judge and its context; the glue writes the
        // configuration, or null, through a pointer to a local.
        let status = unsafe { ffi::duydas_tls_system_config(judge, context, &raw mut raw) };
        Error::check(status)?;
        NonNull::new(raw).map(Self).ok_or(Error::InsufficientMemory)
    }
}

// SAFETY: once made, a configuration is only read, by every session that uses it. Its key and
// certificates are used through PSA, which locks. A judge can be called from any thread. Nothing
// else in it is tied to a thread.
unsafe impl Send for Config {}
// SAFETY: as for Send.
unsafe impl Sync for Config {}

impl Drop for Config {
    fn drop(&mut self) {
        // SAFETY: the configuration is this value's own, freed once, here; every session holds
        // an Arc to it, so none is left.
        unsafe { ffi::duydas_tls_config_free(self.0.as_ptr()) };
    }
}

/// `text` with the NUL at its end that the library wants PEM to have.
fn terminated(text: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    bytes.extend_from_slice(text);
    bytes.push(0);
    bytes
}

/// What a server's sessions share.
pub struct ServerConfig(Config);

impl ServerConfig {
    /// With the server's certificate, those that lead from it to an authority, and its private
    /// key, all in PEM, as `fullchain.pem` and `privkey.pem` from an ACME client are.
    ///
    /// # Errors
    ///
    /// If they cannot be used.
    pub fn new(chain: &[u8], key: &[u8]) -> Result<Self, IdentityError> {
        init().map_err(IdentityError::Crypto)?;
        let chain = terminated(chain);
        let mut key = terminated(key);
        let mut raw = ptr::null_mut();
        // SAFETY: both are readable for their lengths, end with a NUL and are not kept; the glue
        // writes the configuration, or null, through a pointer to a local.
        let status = unsafe {
            ffi::duydas_tls_server_config(
                chain.as_ptr(),
                chain.len(),
                key.as_ptr(),
                key.len(),
                &raw mut raw,
            )
        };
        wipe(&mut key);
        match status {
            1 => return Err(IdentityError::Chain),
            2 => return Err(IdentityError::Key),
            3 => return Err(IdentityError::KeyNotSupported),
            4 => return Err(IdentityError::NotItsKey),
            5 => return Err(IdentityError::NotForServers),
            6 => return Err(IdentityError::ChainTooLong),
            _ => Error::check(status).map_err(IdentityError::Crypto)?,
        }
        let raw = NonNull::new(raw).ok_or(IdentityError::Crypto(Error::InsufficientMemory))?;
        Ok(Self(Config(raw)))
    }
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig").finish_non_exhaustive()
    }
}

/// What a client's sessions share.
pub struct ClientConfig {
    config: Config,
    postgresql: bool,
    skipped: usize,
    /// Kept for the glue, which hands them back to the judge.
    #[cfg(any(windows, target_os = "macos"))]
    _anchors: Option<Arc<system::Anchors>>,
}

impl ClientConfig {
    /// Trusts the authorities whose certificates are in `authorities`, in PEM.
    ///
    /// # Errors
    ///
    /// If there is none that can be read. The rest are [skipped](Self::skipped).
    pub fn new(authorities: &[u8]) -> Result<Self, Error> {
        init()?;
        let authorities = terminated(authorities);
        let mut skipped = 0;
        let mut raw = ptr::null_mut();
        // SAFETY: the certificates are readable for their length, end with a NUL and are not
        // kept; the glue writes the count and the configuration, or null, through pointers to
        // locals.
        let status = unsafe {
            ffi::duydas_tls_client_config(
                authorities.as_ptr(),
                authorities.len(),
                &raw mut skipped,
                &raw mut raw,
            )
        };
        Error::check(status)?;
        let raw = NonNull::new(raw).ok_or(Error::InsufficientMemory)?;
        Ok(Self {
            config: Config(raw),
            postgresql: false,
            skipped: usize::try_from(skipped).unwrap_or(0),
            #[cfg(any(windows, target_os = "macos"))]
            _anchors: None,
        })
    }

    /// Trusts whom the operating system trusts, with what its user or administrator added.
    ///
    /// Windows and macOS judge each server themselves, by their own rules. Windows asks on the
    /// network for an authority that it trusts and does not have yet, and whether the server's
    /// certificate was revoked. So [`Tls::receive`] may take many seconds once in a handshake, and
    /// is not to be called from a thread that must not wait. Elsewhere, the authorities are read
    /// now from the distribution's file, or from the one that the environment variable
    /// `SSL_CERT_FILE` names.
    ///
    /// # Errors
    ///
    /// If there is no such file, or none of its certificates can be read.
    pub fn system() -> Result<Self, SystemError> {
        #[cfg(any(windows, target_os = "macos"))]
        return Self::judged(None).map_err(SystemError::Crypto);
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let authorities = system::authorities().ok_or(SystemError::NoAuthorities)?;
            Self::new(&authorities).map_err(SystemError::Crypto)
        }
    }

    /// Has the system judge, by its own authorities or by these.
    #[cfg(any(windows, target_os = "macos"))]
    fn judged(anchors: Option<system::Anchors>) -> Result<Self, Error> {
        let anchors = anchors.map(Arc::new);
        let context = anchors
            .as_deref()
            .map_or(ptr::null(), |anchors| ptr::from_ref(anchors).cast());
        // SAFETY: the judge takes null or anchors, and these are in an Arc that this configuration
        // keeps for as long as sessions use it, and that nobody changes.
        let config = unsafe { Config::asking(system::judge, context) }?;
        Ok(Self {
            config,
            postgresql: false,
            skipped: 0,
            _anchors: anchors,
        })
    }

    /// Has the sessions say that they speak PostgreSQL's protocol, where they say HTTP/1.1
    /// otherwise. A database refuses a session that names another one, since PostgreSQL 17.
    ///
    /// # Errors
    ///
    /// If the library refuses it.
    pub fn for_postgresql(mut self) -> Result<Self, Error> {
        // SAFETY: the configuration is alive, and as it is not shared yet, no session uses it.
        let status = unsafe { ffi::duydas_tls_speak_postgresql(self.config.0.as_ptr()) };
        Error::check(status)?;
        self.postgresql = true;
        Ok(self)
    }

    /// Whether it is [for PostgreSQL](Self::for_postgresql).
    #[must_use]
    pub fn is_for_postgresql(&self) -> bool {
        self.postgresql
    }

    /// How many of the certificates could not be read, as those with a kind of key that is not
    /// supported.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig").finish_non_exhaustive()
    }
}

/// Why the system's trust cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SystemError {
    /// The system's authorities are nowhere to be found.
    NoAuthorities,
    /// The library failed, or can read none of them.
    Crypto(Error),
}

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAuthorities => f.write_str("the system's trusted certificates cannot be found"),
            Self::Crypto(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SystemError {}

/// Why a session failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The server's certificate does not come from an authority that is trusted.
    Untrusted,
    /// The certificate is for another host.
    WrongName,
    /// The certificate, or one that it comes from, does not hold any more. Windows and macOS say
    /// this too of one that it comes from and that does not hold yet.
    Expired,
    /// The certificate, or one that it comes from, does not hold yet. This machine's clock may
    /// be wrong.
    NotYetValid,
    /// The authority took the certificate back. Only [the system](ClientConfig::system) knows, on
    /// Windows and macOS.
    Revoked,
    /// The certificate is unfit otherwise, as one that is not for servers, or with a weak key.
    Unfit,
    /// The peer ended the session with an alert, or before the handshake was done.
    Alert,
    /// The client does not speak TLS 1.3. If it is the server that does not, its client gets
    /// [`Alert`](Self::Alert) or [`Other`](Self::Other).
    Version,
    /// As much was sent as one key is good for, which is 256 GiB or less. A new session is
    /// needed.
    Worn,
    /// The peer broke the protocol, or the library failed, with this error. A server's
    /// certificate that cannot be read is among them.
    Other(i32),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untrusted => f.write_str("no trusted authority vouches for the certificate"),
            Self::WrongName => f.write_str("the certificate is for another host"),
            Self::Expired => f.write_str("the certificate has expired"),
            Self::NotYetValid => f.write_str("the certificate is not valid yet"),
            Self::Revoked => f.write_str("the certificate was revoked"),
            Self::Unfit => f.write_str("the certificate is not fit for this"),
            Self::Alert => f.write_str("the peer ended the TLS session with an alert"),
            Self::Version => f.write_str("the peer does not speak TLS 1.3"),
            Self::Worn => f.write_str("the TLS session has sent as much as its key is good for"),
            Self::Other(code) => write!(f, "TLS failed with {code}"),
        }
    }
}

impl std::error::Error for Failure {}

/// Where a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The handshake is under way.
    Handshaking,
    /// Data can go both ways.
    Connected,
    /// The peer said that it will send nothing more. It can still be sent to.
    Ended,
    /// Failed. Nothing more goes either way.
    Failed(Failure),
}

/// Data was to be sent before the handshake was done, or after [`Tls::close`] or a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotOpen;

impl fmt::Display for NotOpen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the TLS session is not open")
    }
}

impl std::error::Error for NotOpen {}

/// Whose configuration a session uses, which it keeps alive.
enum Shared {
    Server(#[allow(dead_code)] Arc<ServerConfig>),
    Client(#[allow(dead_code)] Arc<ClientConfig>),
}

/// One end of a TLS session, sans-IO.
pub struct Tls {
    raw: NonNull<ffi::Tls>,
    _shared: Shared,
}

// SAFETY: a session is used by one thread at a time (every call that changes it takes &mut self),
// and holds nothing tied to a thread: its configuration is Send and Sync, and the library's shared
// state locks.
unsafe impl Send for Tls {}

/// What the glue asks for before it goes on.
const ROOM_FOR_OUTPUT: i32 = 1;
const ROOM_FOR_DATA: i32 = 2;

/// Offers a call room at the end of `buffer`, `least` bytes or more, and keeps what it wrote.
fn with_room<R>(
    buffer: &mut Vec<u8>,
    least: usize,
    call: impl FnOnce(&mut [u8]) -> (R, usize),
) -> R {
    let start = buffer.len();
    buffer.resize(start + least, 0);
    let (result, written) = call(&mut buffer[start..]);
    buffer.truncate(start + written.min(least));
    result
}

impl Tls {
    /// A server's end, which waits for the client's hello.
    ///
    /// # Errors
    ///
    /// If there is no memory for it.
    pub fn server(config: &Arc<ServerConfig>) -> Result<Self, Error> {
        let shared = Shared::Server(Arc::clone(config));
        Self::new(&config.0, None, &[], None, shared)
    }

    /// A client's end, which takes only the server whose certificate is for `host`, a name or an
    /// address, and holds at `now`. It says hello when [`receive`](Self::receive) is called
    /// first, with no input.
    ///
    /// # Errors
    ///
    /// If `host` is neither, or there is no memory.
    pub fn client(config: &Arc<ClientConfig>, host: &str, now: SystemTime) -> Result<Self, Error> {
        // The dot that may end a name says that nothing comes after it.
        let host = host.strip_suffix('.').unwrap_or(host);
        let (name, address) = match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(address)) => (None, address.octets().to_vec()),
            Ok(IpAddr::V6(address)) => (None, address.octets().to_vec()),
            Err(_) => (Some(host_name(host)?), Vec::new()),
        };
        let shared = Shared::Client(Arc::clone(config));
        Self::new(&config.config, name, &address, Some(now), shared)
    }

    fn new(
        config: &Config,
        name: Option<CString>,
        address: &[u8],
        now: Option<SystemTime>,
        shared: Shared,
    ) -> Result<Self, Error> {
        let seconds = now.map_or(0, seconds);
        let now = now.map(|_| civil(seconds));
        let mut raw = ptr::null_mut();
        // SAFETY: the configuration is alive, and the session keeps it so; the name is null or
        // ends with a NUL, the address is readable for its length, the time is null or six
        // integers, and none of them is kept; the glue writes the session, or null, through a
        // pointer to a local.
        let status = unsafe {
            ffi::duydas_tls_new(
                config.0.as_ptr(),
                name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
                address.as_ptr(),
                address.len(),
                now.as_ref().map_or(ptr::null(), |now| now.as_ptr()),
                seconds.cast_signed(),
                &raw mut raw,
            )
        };
        Error::check(status)?;
        let raw = NonNull::new(raw).ok_or(Error::InsufficientMemory)?;
        Ok(Self {
            raw,
            _shared: shared,
        })
    }

    /// Takes all of `input`, puts the data that was in it at the end of `data`, and what is to be
    /// sent to the peer at the end of `out`. `data` gets less than what came.
    ///
    /// What was in front of the peer's end or its mistake still counts, so look at the
    /// [state](Self::state) after `data`. If the session failed, `out` may tell the peer why.
    pub fn receive(&mut self, mut input: &[u8], data: &mut Vec<u8>, out: &mut Vec<u8>) {
        let raw = self.raw.as_ptr();
        // For the hello and a server's answer, most of the time.
        let mut out_room = if self.state() == State::Handshaking {
            2048
        } else {
            64
        };
        let mut data_room = input.len().clamp(64, 16_384);
        loop {
            let mut taken = 0;
            let left = with_room(data, data_room, |data| {
                let (left, data_length) = with_room(out, out_room, |out| {
                    let (mut data_length, mut out_length) = (0, 0);
                    // SAFETY: the session is alive and this value's alone; the input is readable
                    // for its length, the rooms are writable for theirs, and the glue keeps none
                    // of them after the call; it writes the lengths through pointers to locals.
                    let left = unsafe {
                        ffi::duydas_tls_receive(
                            raw,
                            input.as_ptr(),
                            input.len(),
                            &raw mut taken,
                            data.as_mut_ptr(),
                            data.len(),
                            &raw mut data_length,
                            out.as_mut_ptr(),
                            out.len(),
                            &raw mut out_length,
                        )
                    };
                    ((left, data_length), out_length)
                });
                (left, data_length)
            });
            input = &input[taken.min(input.len())..];
            match left {
                ROOM_FOR_OUTPUT => out_room = 4096,
                ROOM_FOR_DATA => data_room = 16_384,
                _ => return,
            }
        }
    }

    /// Puts `data`, sealed for the peer, at the end of `out`, which has to be sent whole and in
    /// this order: the peer cannot read on after a gap.
    ///
    /// # Errors
    ///
    /// If the session is not open. It may have failed just now, as [worn](Failure::Worn): nothing
    /// of `data` is sealed then, but `out` tells the peer of the end.
    pub fn send(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> Result<(), NotOpen> {
        let raw = self.raw.as_ptr();
        while !data.is_empty() {
            // Each record takes a header, a type, padding to 16 bytes and a tag.
            let room = data.len() + 64 * (data.len() / 8000 + 1);
            let mut taken = 0;
            let left = with_room(out, room, |out| {
                let mut out_length = 0;
                // SAFETY: the session is alive and this value's alone; the data is readable for
                // its length, the room is writable for its own, and the glue keeps neither after
                // the call; it writes the lengths through pointers to locals.
                let left = unsafe {
                    ffi::duydas_tls_send(
                        raw,
                        data.as_ptr(),
                        data.len(),
                        &raw mut taken,
                        out.as_mut_ptr(),
                        out.len(),
                        &raw mut out_length,
                    )
                };
                (left, out_length)
            });
            data = &data[taken.min(data.len())..];
            if left != ROOM_FOR_OUTPUT && !data.is_empty() {
                return Err(NotOpen);
            }
        }
        Ok(())
    }

    /// Tells the peer that nothing more will be sent. What it sends can still be received.
    pub fn close(&mut self, out: &mut Vec<u8>) {
        let raw = self.raw.as_ptr();
        while ROOM_FOR_OUTPUT
            == with_room(out, 64, |out| {
                let mut out_length = 0;
                // SAFETY: the session is alive and this value's alone; the room is writable for
                // its length and not kept; the glue writes the length through a pointer to a
                // local.
                let left = unsafe {
                    ffi::duydas_tls_close(raw, out.as_mut_ptr(), out.len(), &raw mut out_length)
                };
                (left, out_length)
            })
        {}
    }

    /// Where the session is.
    pub fn state(&self) -> State {
        let (mut state, mut reason, mut code) = (0, 0, 0);
        // SAFETY: the session is alive; the glue reads it and writes through pointers to locals.
        unsafe {
            ffi::duydas_tls_state(
                self.raw.as_ptr(),
                &raw mut state,
                &raw mut reason,
                &raw mut code,
            );
        }
        match state {
            0 => State::Handshaking,
            1 => State::Connected,
            2 => State::Ended,
            _ => State::Failed(match reason {
                1 => Failure::Untrusted,
                2 => Failure::WrongName,
                3 => Failure::Expired,
                4 => Failure::NotYetValid,
                5 => Failure::Unfit,
                6 => Failure::Alert,
                7 => Failure::Version,
                8 => Failure::Worn,
                10 => Failure::Revoked,
                _ => Failure::Other(code),
            }),
        }
    }
}

impl Drop for Tls {
    fn drop(&mut self) {
        // SAFETY: the session is this value's own, freed once, here, before its configuration (a
        // field, dropped after this).
        unsafe { ffi::duydas_tls_free(self.raw.as_ptr()) };
    }
}

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tls")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

/// A host's name as it goes to the server, in ASCII. One with a `_` is not taken: the library
/// would find it in no certificate.
fn host_name(name: &str) -> Result<CString, Error> {
    let fits = (1..=253).contains(&name.len())
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    if !fits {
        return Err(Error::InvalidArgument);
    }
    CString::new(name).map_err(|_| Error::InvalidArgument)
}

/// Seconds since 1970. A time before that or after 9999, which a broken clock may give, becomes the
/// nearest there is.
fn seconds(time: SystemTime) -> u64 {
    const LAST: u64 = 253_402_300_799;
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs().min(LAST))
}

/// Seconds since 1970 in UTC, as year, month, day, hour, minute and second.
fn civil(seconds: u64) -> [i32; 6] {
    let (mut days, second) = (seconds / 86_400, seconds % 86_400);
    let leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    // Every 400 years have as many days.
    let mut year = 1970 + 400 * (days / 146_097);
    days %= 146_097;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    loop {
        let length = match month {
            2 => 28 + u64::from(leap(year)),
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    [
        year,
        month,
        days + 1,
        second / 3600,
        second / 60 % 60,
        second % 60,
    ]
    .map(|part| part as i32)
}
