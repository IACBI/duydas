//! Decoding pictures.
//!
//! What is decoded here comes from other people, so none of it is trusted: every number is checked
//! before it is used, the memory that a picture takes is known before it is taken, and damage to what
//! the picture is made of gives an [`Error`] and no half of a picture.

mod inflate;
pub mod png;

use std::fmt;

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// It is something else, or a kind that is not known here.
    Unknown,
    /// It ends too early.
    CutOff,
    /// It contradicts itself, or a checksum is wrong.
    Damaged,
    /// It has more pixels than are wanted.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unknown => "not a picture of a known kind",
            Self::CutOff => "the picture ends too early",
            Self::Damaged => "the picture is damaged",
            Self::TooLarge => "the picture is too large",
        })
    }
}

impl std::error::Error for Error {}

/// A decoded picture.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    /// In pixels, at least 1.
    pub width: u32,
    /// In pixels, at least 1.
    pub height: u32,
    /// Red, green, blue and alpha of each pixel, from the top left, line by line. The colors are not
    /// multiplied by alpha.
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({} x {})", self.width, self.height)
    }
}
