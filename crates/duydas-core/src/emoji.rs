//! What someone can put under a message.

use std::fmt;

/// One of the emoji that are taken as a reaction.
///
/// They are a fixed set, so that nobody can put words under the messages of others. More can be
/// added, but none taken away, as there may be messages that have it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Emoji(usize);

const ALL: [&str; 12] = [
    "👍",
    "👎",
    "❤\u{fe0f}",
    "😂",
    "🎉",
    "😮",
    "😢",
    "🙏",
    "🔥",
    "👀",
    "✅",
    "❌",
];

impl Emoji {
    /// All of them, in the order in which they are offered.
    pub fn all() -> impl ExactSizeIterator<Item = Self> {
        (0..ALL.len()).map(Self)
    }

    /// `None` if it is no reaction, such as one that only a later version knows.
    #[must_use]
    pub fn new(emoji: &str) -> Option<Self> {
        ALL.iter().position(|one| *one == emoji).map(Self)
    }

    /// The emoji itself.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        ALL[self.0]
    }

    /// As a part of a path: each byte in percent-encoding.
    #[must_use]
    pub fn path(self) -> String {
        use fmt::Write as _;
        let mut path = String::new();
        for byte in self.as_str().bytes() {
            let _ = write!(path, "%{byte:02X}");
        }
        path
    }

    /// The one that [`path`](Self::path) gives this for, in letters of either case.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        Self::all().find(|emoji| emoji.path().eq_ignore_ascii_case(path))
    }
}

impl fmt::Debug for Emoji {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::Emoji;

    #[test]
    fn each_is_found_by_itself_and_by_its_path() {
        assert_eq!(Emoji::all().len(), 12);
        for emoji in Emoji::all() {
            assert_eq!(Emoji::new(emoji.as_str()), Some(emoji));
            assert_eq!(Emoji::from_path(&emoji.path()), Some(emoji));
            let small = emoji.path().to_ascii_lowercase();
            assert_eq!(Emoji::from_path(&small), Some(emoji));
        }
        let heart = Emoji::new("❤\u{fe0f}").expect("one of them");
        assert_eq!(heart.path(), "%E2%9D%A4%EF%B8%8F");
    }

    #[test]
    fn nothing_else_is_one() {
        for other in ["", "a", "❤", "👍👍", "👍 ", "👍🏽", "🦀"] {
            assert_eq!(Emoji::new(other), None, "{other}");
        }
        for other in ["", "👍", "%F0%9F%91", "%F0%9F%91%8D%20", "%F0%9F%A6%80"] {
            assert_eq!(Emoji::from_path(other), None, "{other}");
        }
    }
}
