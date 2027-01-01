use std::fmt;

use crate::channel::is_line;

/// The most characters that a role's name has.
const LONGEST_ROLE_NAME: usize = 100;

/// A role's name does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleNameError;

impl fmt::Display for RoleNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a role's name has 1 to {LONGEST_ROLE_NAME} characters, no control characters, nothing that changes the direction of text, and no spaces around it"
        )
    }
}

impl std::error::Error for RoleNameError {}

/// Whether `name` can be a role's name.
///
/// # Errors
///
/// If it cannot.
pub fn check_role_name(name: &str) -> Result<(), RoleNameError> {
    is_line(name, LONGEST_ROLE_NAME)
        .then_some(())
        .ok_or(RoleNameError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_one_line() {
        for name in ["a", "Çay ekibi", &"ş".repeat(100)] {
            assert_eq!(check_role_name(name), Ok(()), "{name}");
        }
        for name in ["", " a", "a\nb", &"a".repeat(101)] {
            assert_eq!(check_role_name(name), Err(RoleNameError), "{name:?}");
        }
    }
}
