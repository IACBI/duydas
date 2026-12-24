//! The system's store for secrets, for one small thing at a time (ADR 0074): Windows' Credential
//! Manager, macOS' keychain, and the Secret Service on Linux.
//!
//! The calls wait for the system, and on macOS and Linux it may ask the user first. So they belong
//! on a thread of their own. Other programs that this user runs may be able to read what is stored.

use std::fmt;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(windows)]
use windows as sys;

#[cfg(test)]
mod tests;

/// Bytes of the longest secret, on every system: Windows takes no more.
pub const LONGEST: usize = 5 * 512;

/// Why the store did not do what it was asked for. There is nothing secret in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// This system has no store for secrets, or none that runs.
    Missing,
    /// It is locked, and the user did not open it or was not to be asked.
    Refused,
    /// The secret has more than [`LONGEST`] bytes.
    TooLong,
    /// The system's own words or number.
    System(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("there is none on this system"),
            Self::Refused => f.write_str("it is locked"),
            Self::TooLong => write!(f, "it takes no more than {LONGEST} bytes"),
            Self::System(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Error {}

/// The place of one secret of this user.
#[derive(Debug)]
pub struct Keychain(sys::Place);

impl Keychain {
    /// The secret that `service` has under the name of `account`. Users see both, for example in
    /// Windows' Credential Manager.
    #[must_use]
    pub fn new(service: &str, account: &str) -> Self {
        Self(sys::Place::new(service, account))
    }

    /// The secret, or `None` if there is none. Whoever takes it has to
    /// [wipe](crate::crypto::wipe) it.
    ///
    /// # Errors
    /// If nobody knows whether there is one.
    pub fn load(&mut self) -> Result<Option<Vec<u8>>, Error> {
        self.0.load()
    }

    /// Puts this secret, which has to be text, in the place of the one before. Empty text is no
    /// secret: it [clears](Self::clear) the place.
    ///
    /// # Errors
    /// If it could not be saved. The one before may still be there.
    pub fn save(&mut self, secret: &str) -> Result<(), Error> {
        if secret.len() > LONGEST {
            return Err(Error::TooLong);
        }
        // macOS says that it changed the entry then, and leaves the one before.
        if secret.is_empty() {
            return self.clear();
        }
        self.0.save(secret.as_bytes())
    }

    /// Whoever said no, or nothing, when the system asked them to open the store, may be asked once
    /// more. That is for something that they want themselves; otherwise nobody is asked again.
    pub fn may_ask_again(&mut self) {
        self.0.may_ask_again();
    }

    /// Deletes the secret. It is no error if there is none.
    ///
    /// # Errors
    /// If it may still be there.
    pub fn clear(&mut self) -> Result<(), Error> {
        self.0.clear()
    }
}
