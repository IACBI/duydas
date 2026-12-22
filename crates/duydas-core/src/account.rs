//! What a user's name and password may be.

use std::fmt;

/// The fewest characters of a password: what NIST SP 800-63B-4 asks for if nothing but the password
/// is needed to sign in.
pub const SHORTEST_PASSWORD: usize = 15;
/// The most bytes of a password. More would only be work for the server.
pub const LONGEST_PASSWORD: usize = 1024;

/// A user's name does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameError;

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "a user name has 2 to 32 characters from a to z, 0 to 9, '.', '_' and '-', and begins \
             and ends with a letter or digit",
        )
    }
}

impl std::error::Error for NameError {}

/// Whether `name` can be a user's name, by which others find them and which they sign in with.
///
/// It has few characters on purpose: with all of Unicode, far more names look like another one.
///
/// # Errors
///
/// If it cannot.
pub fn check_user_name(name: &str) -> Result<(), NameError> {
    let plain = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    let fits = (2..=32).contains(&bytes.len())
        && bytes.iter().all(|b| plain(b) || b"._-".contains(b))
        && bytes.first().is_some_and(plain)
        && bytes.last().is_some_and(plain);
    fits.then_some(()).ok_or(NameError)
}

/// Why a password is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordError {
    /// It has fewer than [`SHORTEST_PASSWORD`] characters.
    TooShort,
    /// It has more than [`LONGEST_PASSWORD`] bytes.
    TooLong,
}

impl fmt::Display for PasswordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(
                f,
                "the password has fewer than {SHORTEST_PASSWORD} characters"
            ),
            Self::TooLong => write!(f, "the password has more than {LONGEST_PASSWORD} bytes"),
        }
    }
}

impl std::error::Error for PasswordError {}

/// Whether `password` can be chosen as a new one. All characters are allowed, and none is asked
/// for.
///
/// # Errors
///
/// If it cannot.
pub fn check_password(password: &str) -> Result<(), PasswordError> {
    if password.len() > LONGEST_PASSWORD {
        Err(PasswordError::TooLong)
    } else if password.chars().count() < SHORTEST_PASSWORD {
        Err(PasswordError::TooShort)
    } else {
        Ok(())
    }
}

/// The most characters of a device's name.
const LONGEST_DEVICE_NAME: usize = 64;

/// A device's name does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceNameError;

impl fmt::Display for DeviceNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a device's name has 1 to {LONGEST_DEVICE_NAME} characters and no control characters"
        )
    }
}

impl std::error::Error for DeviceNameError {}

/// Whether `name` can be the name by which a user knows the device of a session.
///
/// # Errors
///
/// If it cannot.
pub fn check_device_name(name: &str) -> Result<(), DeviceNameError> {
    let fits = !name.trim().is_empty()
        && name.chars().count() <= LONGEST_DEVICE_NAME
        && !name.chars().any(char::is_control);
    fits.then_some(()).ok_or(DeviceNameError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain() {
        let longest = "a".repeat(32);
        for name in ["ab", "42", "ada.lovelace", "a-_.b", "x2", &longest] {
            assert_eq!(check_user_name(name), Ok(()), "{name}");
        }
        let too_long = "a".repeat(33);
        for name in [
            "",
            "a",
            "Ada",
            "ışık",
            "a b",
            " ab",
            "ab ",
            ".ab",
            "ab-",
            "_a",
            "a\0b",
            "a@b",
            "а\u{431}",
            &too_long,
        ] {
            assert_eq!(check_user_name(name), Err(NameError), "{name:?}");
        }
    }

    #[test]
    fn a_device_has_a_name_that_can_be_shown() {
        for name in ["x", "Ayşe - ev bilgisayarı", &"ş".repeat(64)] {
            assert_eq!(check_device_name(name), Ok(()), "{name}");
        }
        for name in ["", " \u{a0}", "a\0", "a\nb", "\u{85}a", &"x".repeat(65)] {
            assert_eq!(check_device_name(name), Err(DeviceNameError), "{name:?}");
        }
    }

    #[test]
    fn passwords_are_counted_in_characters_and_limited_in_bytes() {
        for text in ["on beş harf var", &"ş".repeat(15), &"x".repeat(1024)] {
            assert_eq!(check_password(text), Ok(()), "{text}");
        }
        for text in ["", "on dört harf v", &"ş".repeat(14)] {
            assert_eq!(check_password(text), Err(PasswordError::TooShort), "{text}");
        }
        for text in ["x".repeat(1025), "ş".repeat(513)] {
            assert_eq!(check_password(&text), Err(PasswordError::TooLong));
        }
    }
}
