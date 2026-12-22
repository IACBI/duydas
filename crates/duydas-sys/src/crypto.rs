//! Cryptography from Mbed TLS and TF-PSA-Crypto, built from their vendored sources (ADR 0049).
//!
//! What SRTP (RFC 3711, RFC 7714) and STUN (RFC 8489) take from it: HMAC-SHA-1, AES in counter
//! mode, AES-GCM, and random bytes. WebSocket's handshake (RFC 6455) takes SHA-1, and the
//! password for PostgreSQL (RFC 7677) SHA-256, HMAC-SHA-256 and PBKDF2.
//!
//! Keys live inside the library, which wipes them when the key is dropped; the library is
//! thread-safe, so a key may be used from several threads at once.
//! [`dtls`] is the DTLS-SRTP handshake that keys SRTP (ADR 0053), and [`tls`] is TLS 1.3 (ADR
//! 0061). [`password`] hashes passwords with Argon2id, which is from libsodium (ADR 0068).
//!
//! The library starts on first use. If the operating system gives it no entropy then, the call
//! fails with [`Error::InsufficientEntropy`], and the next one tries again.

use std::ffi::CStr;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

pub mod dtls;
pub mod issue;
pub mod password;
pub mod tls;

#[cfg(test)]
mod tests;

mod ffi {
    use std::ffi::{c_char, c_void};

    #[allow(dead_code)]
    mod statuses {
        include!(concat!(env!("OUT_DIR"), "/psa_statuses.rs"));
    }
    pub(super) use statuses::*;

    /// A key's handle in the library's key store.
    pub(super) type KeyId = u32;

    // crypto/glue.c, over the library's PSA API.
    unsafe extern "C" {
        pub(super) fn duydas_threading_init();
        pub(super) fn duydas_crypto_init() -> i32;
        pub(super) safe fn duydas_mbedtls_version() -> *const c_char;
        pub(super) fn duydas_keys_in_use(count: *mut usize) -> i32;
        pub(super) fn duydas_import_hmac_sha1(key: *const u8, length: usize, id: *mut KeyId)
        -> i32;
        pub(super) fn duydas_import_hmac_sha256(
            key: *const u8,
            length: usize,
            id: *mut KeyId,
        ) -> i32;
        pub(super) fn duydas_import_aes_ctr(key: *const u8, length: usize, id: *mut KeyId) -> i32;
        pub(super) fn duydas_import_aes_gcm(key: *const u8, length: usize, id: *mut KeyId) -> i32;
        pub(super) fn duydas_destroy_key(id: KeyId) -> i32;
        pub(super) fn duydas_random(output: *mut u8, length: usize) -> i32;
        pub(super) fn duydas_sha1(
            message: *const u8,
            length: usize,
            hash: *mut u8,
            hash_size: usize,
        ) -> i32;
        pub(super) fn duydas_sha256(
            message: *const u8,
            length: usize,
            hash: *mut u8,
            hash_size: usize,
        ) -> i32;
        pub(super) fn duydas_pbkdf2_sha256(
            password: *const u8,
            password_length: usize,
            salt: *const u8,
            salt_length: usize,
            iterations: u32,
            output: *mut u8,
            output_length: usize,
        ) -> i32;
        pub(super) fn duydas_hmac_sha256_sign(
            id: KeyId,
            parts: *const *const u8,
            lengths: *const usize,
            count: usize,
            tag: *mut u8,
            tag_length: usize,
        ) -> i32;
        pub(super) fn duydas_hmac_sha256_verify(
            id: KeyId,
            parts: *const *const u8,
            lengths: *const usize,
            count: usize,
            tag: *const u8,
            tag_length: usize,
        ) -> i32;
        // platform/platform_util.c, which zeroes in a way the C compiler keeps.
        pub(super) fn mbedtls_platform_zeroize(buffer: *mut c_void, length: usize);
        pub(super) fn duydas_hmac_sha1_sign(
            id: KeyId,
            parts: *const *const u8,
            lengths: *const usize,
            count: usize,
            tag: *mut u8,
            tag_length: usize,
        ) -> i32;
        pub(super) fn duydas_hmac_sha1_verify(
            id: KeyId,
            parts: *const *const u8,
            lengths: *const usize,
            count: usize,
            tag: *const u8,
            tag_length: usize,
        ) -> i32;
        pub(super) fn duydas_aes_ctr(
            id: KeyId,
            iv: *const u8,
            input: *const u8,
            output: *mut u8,
            length: usize,
        ) -> i32;
        pub(super) fn duydas_aes_gcm_seal(
            id: KeyId,
            nonce: *const u8,
            aad: *const u8,
            aad_length: usize,
            plaintext: *const u8,
            plaintext_length: usize,
            output: *mut u8,
            output_size: usize,
            written: *mut usize,
        ) -> i32;
        pub(super) fn duydas_aes_gcm_open(
            id: KeyId,
            nonce: *const u8,
            aad: *const u8,
            aad_length: usize,
            ciphertext: *const u8,
            ciphertext_length: usize,
            output: *mut u8,
            output_size: usize,
            written: *mut usize,
        ) -> i32;
    }
}

/// The library's version, as "Mbed TLS 4.1.2".
pub fn version() -> &'static str {
    let version = ffi::duydas_mbedtls_version();
    // SAFETY: the glue returns MBEDTLS_VERSION_STRING_FULL, a static NUL-terminated literal.
    let version = unsafe { CStr::from_ptr(version) };
    version.to_str().unwrap_or("Mbed TLS")
}

/// Why the library refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// An argument was out of range: a key or tag of a length the algorithm has not, or an
    /// output of another length than its input.
    InvalidArgument,
    /// The output buffer was too small.
    BufferTooSmall,
    /// The tag is not the message's: it was changed, or made with another key.
    BadTag,
    /// The library does not do this.
    NotSupported,
    /// The operating system gave the random generator no entropy.
    InsufficientEntropy,
    /// The library could not allocate.
    InsufficientMemory,
    /// Another PSA status.
    Other(i32),
}

impl Error {
    fn check(status: i32) -> Result<(), Self> {
        match status {
            ffi::PSA_SUCCESS => Ok(()),
            ffi::PSA_ERROR_INVALID_ARGUMENT => Err(Self::InvalidArgument),
            ffi::PSA_ERROR_BUFFER_TOO_SMALL => Err(Self::BufferTooSmall),
            ffi::PSA_ERROR_INVALID_SIGNATURE => Err(Self::BadTag),
            ffi::PSA_ERROR_NOT_SUPPORTED => Err(Self::NotSupported),
            ffi::PSA_ERROR_INSUFFICIENT_ENTROPY => Err(Self::InsufficientEntropy),
            ffi::PSA_ERROR_INSUFFICIENT_MEMORY => Err(Self::InsufficientMemory),
            other => Err(Self::Other(other)),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument => {
                f.write_str("an argument to the cryptography was out of range")
            }
            Self::BufferTooSmall => f.write_str("the buffer was too small for the cryptography"),
            Self::BadTag => f.write_str("the authentication tag does not match"),
            Self::NotSupported => f.write_str("the cryptography library does not do this"),
            Self::InsufficientEntropy => f.write_str("the random generator has no entropy"),
            Self::InsufficientMemory => f.write_str("the cryptography library is out of memory"),
            Self::Other(status) => write!(f, "the cryptography library failed with {status}"),
        }
    }
}

impl std::error::Error for Error {}

/// Starts the library on first use, from whichever thread gets there first; after a failure, on
/// the next call.
fn init() -> Result<(), Error> {
    static READY: AtomicBool = AtomicBool::new(false);
    /// Whether the library's locks are set up, which happens once even if starting fails.
    static LOCKS: Mutex<bool> = Mutex::new(false);
    if READY.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    if READY.load(Ordering::Acquire) {
        return Ok(());
    }
    if !*locks {
        // SAFETY: once in the process (the flag, under the lock), before any other call into the
        // library: every other function here calls it only after init() returns Ok.
        unsafe { ffi::duydas_threading_init() };
        *locks = true;
    }
    // SAFETY: the locks are set up, and one thread at a time gets here; a failed start leaves the
    // library as it was, so it may be called again.
    let status = unsafe { ffi::duydas_crypto_init() };
    Error::check(status)?;
    READY.store(true, Ordering::Release);
    Ok(())
}

/// Overwrites `bytes` with zeros, for secrets that pass through Rust's memory on their way into
/// the library, such as keys derived from a master key.
///
/// Rust may leave out a write to memory that is never read again; it cannot leave out this call,
/// which goes to the library's `mbedtls_platform_zeroize`. Copies the compiler made earlier, in
/// registers or moved values, are beyond its reach.
pub fn wipe(bytes: &mut [u8]) {
    // SAFETY: the pointer and length are the slice's own, writable for the whole call; the
    // function writes nothing for a length of zero.
    unsafe { ffi::mbedtls_platform_zeroize(bytes.as_mut_ptr().cast(), bytes.len()) };
}

/// Fills `output` with random bytes from the library's generator (CTR_DRBG with AES-256,
/// seeded and reseeded from the operating system).
pub fn fill_random(output: &mut [u8]) -> Result<(), Error> {
    init()?;
    // SAFETY: the pointer and length are the slice's own, writable for the whole call.
    let status = unsafe { ffi::duydas_random(output.as_mut_ptr(), output.len()) };
    Error::check(status)
}

/// The message's SHA-1 hash, which WebSocket's handshake takes (RFC 6455 §4.2.2). Whoever wants to
/// can find two messages with the same hash, so nothing may rest on it that has to be secure.
pub fn sha1(message: &[u8]) -> Result<[u8; 20], Error> {
    init()?;
    let mut hash = [0; 20];
    // SAFETY: the message's pointer and length are the slice's own, and the hash is a local that
    // is writable for its length.
    let status = unsafe {
        ffi::duydas_sha1(
            message.as_ptr(),
            message.len(),
            hash.as_mut_ptr(),
            hash.len(),
        )
    };
    Error::check(status)?;
    Ok(hash)
}

/// The message's SHA-256 hash.
pub fn sha256(message: &[u8]) -> Result<[u8; 32], Error> {
    init()?;
    let mut hash = [0; 32];
    // SAFETY: the message's pointer and length are the slice's own, and the hash is a local that
    // is writable for its length.
    let status = unsafe {
        ffi::duydas_sha256(
            message.as_ptr(),
            message.len(),
            hash.as_mut_ptr(),
            hash.len(),
        )
    };
    Error::check(status)?;
    Ok(hash)
}

/// 32 bytes derived from a password with PBKDF2 and HMAC-SHA-256 (RFC 8018 §5.2). The time it
/// takes grows with `iterations`, of which there has to be one at least. The caller [wipes](wipe)
/// them.
///
/// It is for protocols that ask for it, such as SCRAM (RFC 7677). Passwords that are stored should
/// have a function that also takes memory: [`password::hash`].
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> Result<[u8; 32], Error> {
    init()?;
    let mut output = [0; 32];
    // SAFETY: the password's and the salt's pointers and lengths are the slices' own, and the
    // output is a local that is writable for its length.
    let status = unsafe {
        ffi::duydas_pbkdf2_sha256(
            password.as_ptr(),
            password.len(),
            salt.as_ptr(),
            salt.len(),
            iterations,
            output.as_mut_ptr(),
            output.len(),
        )
    };
    Error::check(status)?;
    Ok(output)
}

/// How many keys the library holds: one for each [`HmacSha1`], [`HmacSha256`], [`AesCtr`] and
/// [`AesGcm`] alive, in the whole process. For diagnostics and tests.
pub fn keys_in_use() -> Result<usize, Error> {
    init()?;
    let mut count = 0;
    // SAFETY: the glue writes the count through a pointer to a local, and reads the key store
    // under the library's own lock.
    let status = unsafe { ffi::duydas_keys_in_use(&raw mut count) };
    Error::check(status)?;
    Ok(count)
}

/// What a key is for, which decides its type and the one algorithm it may be used with.
#[derive(Clone, Copy)]
enum Kind {
    HmacSha1,
    HmacSha256,
    AesCtr,
    AesGcm,
}

/// A key in the library's key store, destroyed (and wiped) when dropped.
struct Key(ffi::KeyId);

impl Key {
    fn import(key: &[u8], kind: Kind) -> Result<Self, Error> {
        init()?;
        let import = match kind {
            Kind::HmacSha1 => ffi::duydas_import_hmac_sha1,
            Kind::HmacSha256 => ffi::duydas_import_hmac_sha256,
            Kind::AesCtr => ffi::duydas_import_aes_ctr,
            Kind::AesGcm => ffi::duydas_import_aes_gcm,
        };
        let mut id: ffi::KeyId = 0;
        // SAFETY: import is one of the glue's import functions, which read the key's length in
        // bytes from its pointer, and write the id through a pointer to a local.
        let status = unsafe { import(key.as_ptr(), key.len(), &raw mut id) };
        Error::check(status)?;
        Ok(Self(id))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the id is this Key's own, imported and not yet destroyed: nothing else
        // destroys it, and nothing uses it after this.
        let status = unsafe { ffi::duydas_destroy_key(self.0) };
        debug_assert_eq!(status, ffi::PSA_SUCCESS, "a key is destroyed once");
    }
}

/// The most parts a message given to [`HmacSha1`] or [`HmacSha256`] may come in.
pub const MAX_PARTS: usize = 8;

/// The parts of a message as the glue takes them: their pointers and their lengths.
fn parts(message: &[&[u8]]) -> Result<([*const u8; MAX_PARTS], [usize; MAX_PARTS]), Error> {
    if message.len() > MAX_PARTS {
        return Err(Error::InvalidArgument);
    }
    let mut pointers = [std::ptr::null(); MAX_PARTS];
    let mut lengths = [0; MAX_PARTS];
    for (i, part) in message.iter().enumerate() {
        pointers[i] = part.as_ptr();
        lengths[i] = part.len();
    }
    Ok((pointers, lengths))
}

/// HMAC with SHA-1 (RFC 2104), as STUN's MESSAGE-INTEGRITY and SRTP's authentication use it.
///
/// A message may come in up to [`MAX_PARTS`] parts, tagged as one: SRTP's tag covers the packet
/// and then its rollover counter. Tags may be cut to their first 4 to 20 bytes, as SRTP's
/// 80-bit and 32-bit tags are.
pub struct HmacSha1 {
    key: Key,
}

impl HmacSha1 {
    /// The length of a whole tag.
    pub const TAG: usize = 20;

    /// The shortest tag.
    pub const SHORTEST_TAG: usize = 4;

    /// A key of 1 to 8191 bytes: one longer than 64 bytes is hashed first, as RFC 2104 says.
    pub fn new(key: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            key: Key::import(key, Kind::HmacSha1)?,
        })
    }

    /// Writes the message's tag, cut to `tag.len()` bytes, into `tag`.
    pub fn sign(&self, message: &[&[u8]], tag: &mut [u8]) -> Result<(), Error> {
        if !(Self::SHORTEST_TAG..=Self::TAG).contains(&tag.len()) {
            return Err(Error::InvalidArgument);
        }
        let (pointers, lengths) = parts(message)?;
        // SAFETY: the first message.len() pointers and lengths are the parts' own slices, alive
        // for the call; the tag is writable for its length.
        let status = unsafe {
            ffi::duydas_hmac_sha1_sign(
                self.key.0,
                pointers.as_ptr(),
                lengths.as_ptr(),
                message.len(),
                tag.as_mut_ptr(),
                tag.len(),
            )
        };
        Error::check(status)
    }

    /// The message's whole tag.
    pub fn tag(&self, message: &[&[u8]]) -> Result<[u8; Self::TAG], Error> {
        let mut tag = [0; Self::TAG];
        self.sign(message, &mut tag)?;
        Ok(tag)
    }

    /// Whether `tag` is the message's tag, cut to `tag.len()` bytes, compared in constant time:
    /// [`Error::BadTag`] if not.
    pub fn verify(&self, message: &[&[u8]], tag: &[u8]) -> Result<(), Error> {
        if !(Self::SHORTEST_TAG..=Self::TAG).contains(&tag.len()) {
            return Err(Error::InvalidArgument);
        }
        let (pointers, lengths) = parts(message)?;
        // SAFETY: as in sign, with the tag only read.
        let status = unsafe {
            ffi::duydas_hmac_sha1_verify(
                self.key.0,
                pointers.as_ptr(),
                lengths.as_ptr(),
                message.len(),
                tag.as_ptr(),
                tag.len(),
            )
        };
        Error::check(status)
    }
}

impl fmt::Debug for HmacSha1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HmacSha1").finish_non_exhaustive()
    }
}

/// HMAC with SHA-256 (RFC 2104). A message may come in up to [`MAX_PARTS`] parts, tagged as one.
pub struct HmacSha256 {
    key: Key,
}

impl HmacSha256 {
    /// The length of a tag.
    pub const TAG: usize = 32;

    /// A key of 1 to 8191 bytes: one longer than 64 bytes is hashed first, as RFC 2104 says.
    pub fn new(key: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            key: Key::import(key, Kind::HmacSha256)?,
        })
    }

    /// The message's tag.
    pub fn tag(&self, message: &[&[u8]]) -> Result<[u8; Self::TAG], Error> {
        let (pointers, lengths) = parts(message)?;
        let mut tag = [0; Self::TAG];
        // SAFETY: the first message.len() pointers and lengths are the parts' own slices, alive
        // for the call; the tag is a local that is writable for its length.
        let status = unsafe {
            ffi::duydas_hmac_sha256_sign(
                self.key.0,
                pointers.as_ptr(),
                lengths.as_ptr(),
                message.len(),
                tag.as_mut_ptr(),
                tag.len(),
            )
        };
        Error::check(status)?;
        Ok(tag)
    }

    /// Whether `tag` is the message's, compared in constant time: [`Error::BadTag`] if not.
    pub fn verify(&self, message: &[&[u8]], tag: &[u8; Self::TAG]) -> Result<(), Error> {
        let (pointers, lengths) = parts(message)?;
        // SAFETY: as in tag, with the tag only read.
        let status = unsafe {
            ffi::duydas_hmac_sha256_verify(
                self.key.0,
                pointers.as_ptr(),
                lengths.as_ptr(),
                message.len(),
                tag.as_ptr(),
                tag.len(),
            )
        };
        Error::check(status)
    }
}

impl fmt::Debug for HmacSha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HmacSha256").finish_non_exhaustive()
    }
}

/// AES in counter mode (NIST SP 800-38A), as SRTP's AES-CM encryption and key derivation use it.
///
/// The counter block counts up as one big-endian 128-bit number. SRTP's counts only in its last
/// 16 bits, which is the same for any packet under 2^16 blocks (1 MiB).
pub struct AesCtr {
    key: Key,
}

impl AesCtr {
    /// A key of 16, 24 or 32 bytes: AES-128, AES-192 or AES-256.
    pub fn new(key: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            key: Key::import(key, Kind::AesCtr)?,
        })
    }

    /// XORs `input` with the key stream from the `counter` block into `output`, which must be as
    /// long. Encrypting and decrypting are the same.
    pub fn apply(&self, counter: &[u8; 16], input: &[u8], output: &mut [u8]) -> Result<(), Error> {
        if input.len() != output.len() {
            return Err(Error::InvalidArgument);
        }
        // SAFETY: the counter is 16 readable bytes; the input and output are distinct slices
        // (one shared, one exclusive), each readable or writable for the length given.
        let status = unsafe {
            ffi::duydas_aes_ctr(
                self.key.0,
                counter.as_ptr(),
                input.as_ptr(),
                output.as_mut_ptr(),
                input.len(),
            )
        };
        Error::check(status)
    }
}

impl fmt::Debug for AesCtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AesCtr").finish_non_exhaustive()
    }
}

/// AES-GCM (NIST SP 800-38D) with a 12-byte nonce and a 16-byte tag, as SRTP's AEAD_AES_128_GCM
/// and AEAD_AES_256_GCM (RFC 7714) use it.
///
/// A nonce must never be used twice with one key: that would give away the authentication key.
pub struct AesGcm {
    key: Key,
}

impl AesGcm {
    /// The nonce's length.
    pub const NONCE: usize = 12;

    /// The tag's length, which sealing adds after the ciphertext.
    pub const TAG: usize = 16;

    /// A key of 16, 24 or 32 bytes: AES-128, AES-192 or AES-256.
    pub fn new(key: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            key: Key::import(key, Kind::AesGcm)?,
        })
    }

    /// Encrypts `plaintext` and authenticates it with `aad` into `output`: the ciphertext, then
    /// the tag. Returns the bytes written, the plaintext's length and [`Self::TAG`].
    pub fn seal(
        &self,
        nonce: &[u8; Self::NONCE],
        aad: &[u8],
        plaintext: &[u8],
        output: &mut [u8],
    ) -> Result<usize, Error> {
        let mut written = 0;
        // SAFETY: the nonce is 12 readable bytes; the aad and plaintext are readable, and the
        // output writable, for the lengths given, and the output is distinct from both; written
        // is a local.
        let status = unsafe {
            ffi::duydas_aes_gcm_seal(
                self.key.0,
                nonce.as_ptr(),
                aad.as_ptr(),
                aad.len(),
                plaintext.as_ptr(),
                plaintext.len(),
                output.as_mut_ptr(),
                output.len(),
                &raw mut written,
            )
        };
        Error::check(status)?;
        Ok(written)
    }

    /// Checks `ciphertext`'s tag (its last [`Self::TAG`] bytes) against it and `aad`, and
    /// decrypts it into `output`. Returns the bytes written. A tag that does not match is
    /// [`Error::BadTag`], and leaves nothing of the plaintext in `output`.
    pub fn open(
        &self,
        nonce: &[u8; Self::NONCE],
        aad: &[u8],
        ciphertext: &[u8],
        output: &mut [u8],
    ) -> Result<usize, Error> {
        let mut written = 0;
        // SAFETY: as in seal, with the ciphertext as the input.
        let status = unsafe {
            ffi::duydas_aes_gcm_open(
                self.key.0,
                nonce.as_ptr(),
                aad.as_ptr(),
                aad.len(),
                ciphertext.as_ptr(),
                ciphertext.len(),
                output.as_mut_ptr(),
                output.len(),
                &raw mut written,
            )
        };
        Error::check(status)?;
        Ok(written)
    }
}

impl fmt::Debug for AesGcm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AesGcm").finish_non_exhaustive()
    }
}
