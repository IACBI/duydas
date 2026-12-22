//! Certificates and keys made on the spot, for tests and examples of [`tls`](super::tls) (ADR
//! 0061), so that no key is ever in the repository.

use std::ffi::{CString, c_char};
use std::fmt;
use std::net::IpAddr;
use std::ptr;

use super::{Error, init, wipe};

// crypto/issue.c.
unsafe extern "C" {
    fn duydas_issue(
        bits: i32,
        kind: i32,
        subject: *const c_char,
        name: *const c_char,
        address: *const u8,
        address_length: usize,
        from: *const c_char,
        until: *const c_char,
        issuer: *const u8,
        issuer_length: usize,
        issuer_key: *const u8,
        issuer_key_length: usize,
        certificate: *mut u8,
        certificate_size: usize,
        key: *mut u8,
        key_size: usize,
    ) -> i32;
}

/// What a certificate is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// To sign others with.
    Authority,
    /// For a server.
    Server,
    /// For a client, which a server's is not to be.
    Client,
}

/// What a certificate is to say.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    /// What it is for.
    pub kind: Kind,
    /// The bits of its key: 256 for P-256, or 384 for P-384.
    pub bits: i32,
    /// Its subject's common name.
    pub subject: &'a str,
    /// The host name it is for.
    pub name: Option<&'a str>,
    /// The address it is for.
    pub address: Option<IpAddr>,
    /// The time it begins to hold, in UTC, as `YYYYMMDDhhmmss`.
    pub from: &'a str,
    /// The last time it holds.
    pub until: &'a str,
}

impl Default for Request<'_> {
    /// A server's certificate for `localhost` on P-256, from 2000 to 2099.
    fn default() -> Self {
        Self {
            kind: Kind::Server,
            bits: 256,
            subject: "Test",
            name: Some("localhost"),
            address: None,
            from: "20000101000000",
            until: "20991231235959",
        }
    }
}

/// A certificate and its key, in PEM.
#[derive(Clone)]
pub struct Issued {
    /// The certificate.
    pub certificate: String,
    /// Its private key, wiped when this is dropped.
    pub key: String,
}

impl Drop for Issued {
    fn drop(&mut self) {
        wipe(&mut std::mem::take(&mut self.key).into_bytes());
    }
}

impl fmt::Debug for Issued {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issued").finish_non_exhaustive()
    }
}

/// Makes a key and a certificate for it, which `issuer` signs, or its own key if there is none.
///
/// # Errors
///
/// If the library fails, as it does for a key of another size, or a date that is not 14 characters
/// long. Nothing else about a date is checked.
pub fn issue(request: &Request<'_>, issuer: Option<&Issued>) -> Result<Issued, Error> {
    init()?;
    let text = |text: &str| CString::new(text).map_err(|_| Error::InvalidArgument);
    let subject = text(&format!("CN={}", request.subject))?;
    let name = request.name.map(text).transpose()?;
    let (from, until) = (text(request.from)?, text(request.until)?);
    let address = match request.address {
        Some(IpAddr::V4(address)) => address.octets().to_vec(),
        Some(IpAddr::V6(address)) => address.octets().to_vec(),
        None => Vec::new(),
    };
    let above = issuer
        .map(|issuer| Ok((text(&issuer.certificate)?, text(&issuer.key)?)))
        .transpose()?;
    let (issuer, mut issuer_key) = match above {
        Some((certificate, key)) => (certificate.into_bytes_with_nul(), key.into_bytes_with_nul()),
        None => (Vec::new(), Vec::new()),
    };
    let pointer = |bytes: &[u8]| {
        if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        }
    };
    let mut certificate = vec![0; 4096];
    let mut key = vec![0; 1024];
    // SAFETY: the strings end with a NUL, and the name is one or null; every other pointer goes
    // with the length of its own bytes, the outputs writable; all of them outlive the call,
    // which keeps none.
    let status = unsafe {
        duydas_issue(
            request.bits,
            request.kind as i32,
            subject.as_ptr(),
            name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
            pointer(&address),
            address.len(),
            from.as_ptr(),
            until.as_ptr(),
            pointer(&issuer),
            issuer.len(),
            pointer(&issuer_key),
            issuer_key.len(),
            certificate.as_mut_ptr(),
            certificate.len(),
            key.as_mut_ptr(),
            key.len(),
        )
    };
    wipe(&mut issuer_key);
    let text = |bytes: &[u8]| {
        let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(0);
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    };
    let issued = Issued {
        certificate: text(&certificate),
        key: text(&key),
    };
    wipe(&mut key);
    Error::check(status)?;
    Ok(issued)
}
