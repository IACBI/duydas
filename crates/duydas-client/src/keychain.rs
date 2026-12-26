//! The system's store for secrets as the session's vault (ADR 0074).

use duydas_sys::keychain::{self, Error};

use crate::session::{Vault, VaultError};

/// Names of the entry, which users see in their system's list.
const SERVICE: &str = "Duydaş";
const ACCOUNT: &str = "session";

/// Windows' Credential Manager, macOS' keychain, or the Secret Service on Linux.
///
/// On Linux it may ask the user to open the store, and so may macOS. Meanwhile the session waits.
#[derive(Debug)]
pub struct Keychain(keychain::Keychain);

impl Default for Keychain {
    fn default() -> Self {
        Self(keychain::Keychain::new(SERVICE, ACCOUNT))
    }
}

impl Keychain {
    /// An entry of its own for a session beside the usual one.
    #[must_use]
    pub fn of_profile(name: &str) -> Self {
        let account = format!("{ACCOUNT} {name}");
        Self(keychain::Keychain::new(SERVICE, &account))
    }
}

impl From<Error> for VaultError {
    fn from(error: Error) -> Self {
        match error {
            Error::Missing => Self::Missing,
            Error::Refused => Self::Refused,
            error => Self::Other(error.to_string()),
        }
    }
}

impl Vault for Keychain {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(self.0.load()?)
    }

    fn save(&mut self, content: &[u8]) -> Result<(), VaultError> {
        // What a session saves is text, as some systems' stores want it.
        let text =
            std::str::from_utf8(content).map_err(|_| VaultError::Other("no text".to_owned()))?;
        Ok(self.0.save(text)?)
    }

    fn may_ask_again(&mut self) {
        self.0.may_ask_again();
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        Ok(self.0.clear()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(account: &str) -> Keychain {
        // Never the entry of the app that whoever runs the tests may have.
        let account = format!("{account} {}", std::process::id());
        Keychain(keychain::Keychain::new("Duydaş test", &account))
    }

    #[test]
    fn only_text_is_taken() {
        assert!(named("bytes").save(&[0xff]).is_err());
    }

    #[test]
    fn a_missing_store_is_not_a_locked_one() {
        assert_eq!(VaultError::from(Error::Missing), VaultError::Missing);
        assert_eq!(VaultError::from(Error::Refused), VaultError::Refused);
        let other = VaultError::from(Error::System("5".to_owned()));
        assert_eq!(other, VaultError::Other("5".to_owned()));
    }

    #[test]
    fn it_is_a_vault() {
        if std::env::var_os("DUYDAS_TEST_KEYCHAIN").is_none() {
            return;
        }
        let mut vault: Box<dyn Vault> = Box::new(named("vault"));
        assert_eq!(vault.load(), Ok(None));
        vault.save(b"duydas 1\nx\n").expect("saved");
        assert_eq!(vault.load(), Ok(Some(b"duydas 1\nx\n".to_vec())));
        vault.clear().expect("deleted");
        assert_eq!(vault.load(), Ok(None));
    }
}
