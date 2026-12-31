use std::borrow::Cow;
use std::fmt;

/// The most files that a message has.
pub const MOST_FILES: usize = 10;

/// A file goes over the network in pieces of this length. The last one is shorter if the rest is.
pub const PIECE_BYTES: u64 = 256 * 1024;

/// The most bytes of a file's name, which is what most file systems take.
const LONGEST_FILE_NAME: usize = 255;

/// How many pieces a file of this length has.
pub const fn pieces(bytes: u64) -> u64 {
    bytes.div_ceil(PIECE_BYTES)
}

/// How long the piece with this number is, from 0 on, or `None` if the file has no such piece.
pub const fn piece_bytes(bytes: u64, number: u64) -> Option<u64> {
    if number >= pieces(bytes) {
        return None;
    }
    let left = bytes - number * PIECE_BYTES;
    Some(if left < PIECE_BYTES {
        left
    } else {
        PIECE_BYTES
    })
}

/// A file cannot have this name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileNameError;

impl fmt::Display for FileNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a file's name has 1 to {LONGEST_FILE_NAME} bytes, no control characters or slashes, nothing that changes the direction of text, and no spaces around it"
        )
    }
}

impl std::error::Error for FileNameError {}

/// Whether `name` can be the name of a file in a message.
///
/// It is not a name that every system takes: whoever saves the file has to look at that. What is
/// refused here is what could lead out of a folder, or make a name look like one with another
/// ending.
///
/// # Errors
///
/// If it cannot.
pub fn check_file_name(name: &str) -> Result<(), FileNameError> {
    let fits = !name.is_empty()
        && name.len() <= LONGEST_FILE_NAME
        && name.trim() == name
        && !matches!(name, "." | "..")
        && !name.chars().any(misleads);
    fits.then_some(()).ok_or(FileNameError)
}

/// The name of someone else's file as it can be shown: without the characters that
/// [`check_file_name`] refuses, which a server that does not check them may send.
#[must_use]
pub fn shown_file_name(name: &str) -> Cow<'_, str> {
    if name.contains(misleads) {
        name.replace(misleads, "").into()
    } else {
        name.into()
    }
}

/// It is not for a name, or makes it look like another one.
fn misleads(c: char) -> bool {
    c.is_control()
        || matches!(c, '/' | '\\')
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        || matches!(c, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_shown_without_what_misleads() {
        assert_eq!(shown_file_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(shown_file_name("a\n/b\u{2029}.txt"), "ab.txt");
    }

    #[test]
    fn a_file_has_pieces_of_one_length_and_a_rest() {
        assert_eq!(pieces(0), 0);
        assert_eq!(pieces(1), 1);
        assert_eq!(pieces(PIECE_BYTES), 1);
        assert_eq!(pieces(PIECE_BYTES + 1), 2);
        assert_eq!(pieces(u64::MAX), 1 << 46);
        let of = |bytes| (0..3).map(move |number| piece_bytes(bytes, number));
        assert!(of(0).eq([None; 3]));
        assert!(of(7).eq([Some(7), None, None]));
        assert!(of(PIECE_BYTES).eq([Some(PIECE_BYTES), None, None]));
        assert!(of(PIECE_BYTES + 7).eq([Some(PIECE_BYTES), Some(7), None]));
        assert_eq!(piece_bytes(u64::MAX, u64::MAX), None);
    }

    #[test]
    fn names_do_not_mislead() {
        let longest = "a".repeat(255);
        for name in [
            "a",
            ".gitignore",
            "tatil fotoğrafı.png",
            "写真.jpg",
            "a:b",
            &longest,
        ] {
            assert_eq!(check_file_name(name), Ok(()), "{name}");
            assert_eq!(shown_file_name(name), name);
        }
        let too_long = "ş".repeat(128);
        for name in [
            "",
            ".",
            "..",
            " a",
            "a ",
            "a/b",
            "a\\b",
            "a\0",
            "a\nb",
            "a\u{7f}",
            "gpj.\u{202e}exe",
            "a\u{200f}b",
            "a\u{61c}b",
            "a\u{2069}b",
            "a\u{2028}b",
            &too_long,
        ] {
            assert_eq!(check_file_name(name), Err(FileNameError), "{name:?}");
        }
    }
}
