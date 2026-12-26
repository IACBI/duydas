//! Text that is wiped when it is no longer needed.

use std::fmt;

use duydas_sys::crypto::wipe;

/// A password or a token. It is not shown in [`fmt::Debug`], and is overwritten when dropped.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Takes the text. A copy that the caller keeps is not wiped.
    #[must_use]
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// The text, to be sent or shown to whom it is for. A copy of it is not wiped.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe_text(&mut self.0);
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// Adds to what may be secret: when it has to move, what stays behind is wiped.
pub(crate) fn append(bytes: &mut Vec<u8>, piece: &[u8]) {
    if bytes.capacity() - bytes.len() < piece.len() {
        let mut larger = Vec::with_capacity((bytes.len() + piece.len()).next_power_of_two());
        larger.extend_from_slice(bytes);
        wipe(bytes);
        *bytes = larger;
    }
    bytes.extend_from_slice(piece);
}

/// Overwrites the text and leaves it empty.
pub(crate) fn wipe_text(text: &mut String) {
    wipe(&mut std::mem::take(text).into_bytes());
}
