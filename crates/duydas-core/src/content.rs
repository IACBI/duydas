//! What a message may contain.

use std::fmt;

/// Why a text cannot be sent as a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentError {
    /// It has nothing but white space.
    Empty,
    /// It has more bytes than the server takes.
    TooLong,
    /// It has a character that cannot be stored (U+0000).
    Character,
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "the message is empty",
            Self::TooLong => "the message is too long",
            Self::Character => "the message has a character that cannot be stored",
        })
    }
}

impl std::error::Error for ContentError {}

/// Whether `content` can be a message of at most `longest` bytes. The client asks before it
/// sends, and the server before it writes.
///
/// # Errors
///
/// If it cannot.
pub fn check_content(content: &str, longest: usize) -> Result<(), ContentError> {
    if content.len() > longest {
        Err(ContentError::TooLong)
    } else if content.contains('\0') {
        Err(ContentError::Character)
    } else if content.trim().is_empty() {
        Err(ContentError::Empty)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ContentError, check_content};

    #[test]
    fn a_message_has_something_to_say() {
        assert_eq!(check_content(" şu \n", 6), Ok(()));
        assert_eq!(check_content(" şu \n", 5), Err(ContentError::TooLong));
        for empty in ["", " ", "\n\t \u{3000}\u{a0}"] {
            assert_eq!(check_content(empty, 100), Err(ContentError::Empty));
        }
        assert_eq!(check_content("a\0", 100), Err(ContentError::Character));
        assert_eq!(check_content("\0", 0), Err(ContentError::TooLong));
    }
}
