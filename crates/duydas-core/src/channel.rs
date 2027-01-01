use std::fmt;

/// The most characters that a channel's name has.
const LONGEST_CHANNEL_NAME: usize = 100;

/// A channel's name does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelNameError;

impl fmt::Display for ChannelNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a channel's name has 1 to {LONGEST_CHANNEL_NAME} characters, no control characters, nothing that changes the direction of text, and no spaces around it"
        )
    }
}

impl std::error::Error for ChannelNameError {}

/// Whether `name` can be a channel's name.
///
/// # Errors
///
/// If it cannot.
pub fn check_channel_name(name: &str) -> Result<(), ChannelNameError> {
    is_line(name, LONGEST_CHANNEL_NAME)
        .then_some(())
        .ok_or(ChannelNameError)
}

/// Whether `name` is one line of at most `longest` characters, without spaces around it.
pub(crate) fn is_line(name: &str, longest: usize) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= longest
        && !name.chars().any(misleads)
}

/// It is not for a name, or makes it look like another one: it ends the line, or changes the
/// direction of what follows.
pub(crate) fn misleads(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        || matches!(c, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_one_line() {
        for name in [
            "a",
            "Genel sohbet",
            "雑談",
            "👩\u{200d}💻",
            &"ş".repeat(100),
        ] {
            assert_eq!(check_channel_name(name), Ok(()), "{name}");
        }
        for name in [
            "",
            " ",
            " a",
            "a ",
            "a\nb",
            "a\u{1b}[2J",
            "a\u{2028}b",
            "a\u{202e}b",
            &"a".repeat(101),
        ] {
            assert_eq!(check_channel_name(name), Err(ChannelNameError), "{name:?}");
        }
    }
}
