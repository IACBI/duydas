//! Duydaş text stack (ADR 0021, step 4).
//!
//! Unicode text segmentation from Unicode 18.0 data (ADR 0025):
//!
//! - [`graphemes`]: extended grapheme clusters (UAX #29), the unit of cursor movement and
//!   deletion;
//! - [`words`]: word boundaries (UAX #29), for selection and moving by word;
//! - [`line_breaks`]: line break opportunities (UAX #14), with the Japanese rules that keep
//!   closing brackets, small kana and punctuation off the start of a line.
//!
//! Every function takes byte offsets into UTF-8 text. All three algorithms pass the Unicode
//! conformance tests.
//!
//! Fonts (ADR 0026): [`font`] parses OpenType fonts and rasterizes their glyphs.
//!
//! Shaping (ADR 0027): [`shaping`] turns text into positioned glyphs with a font's OpenType
//! layout tables, and picks a font from a fallback list for each grapheme cluster.
//!
//! Bidirectional text (ADR 0028): [`bidi`] resolves embedding levels and display order with
//! the Unicode Bidirectional Algorithm (UAX #9).
//!
//! Paragraph layout (ADR 0029): [`layout`] breaks shaped text into lines, reorders and places
//! them, and finds the caret, hit-test positions and selection over them.
//!
//! Glyph cache (ADR 0030): [`glyph_cache`] keeps rasterized glyphs, at quarter-pixel
//! positions, within a memory budget.

pub mod bidi;
#[rustfmt::skip]
mod bidi_tables;
pub mod font;
pub mod glyph_cache;
mod grapheme;
pub mod layout;
mod line;
mod props;
pub mod shaping;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[rustfmt::skip]
mod shaping_tables;
#[rustfmt::skip]
mod tables;
#[cfg(test)]
mod tests;
mod word;

pub use grapheme::{
    Graphemes, graphemes, is_grapheme_boundary, next_grapheme_boundary, prev_grapheme_boundary,
};
pub use line::{LineBreak, LineBreaks, Strictness, line_breaks};
pub use word::{Words, is_word, next_word_boundary, prev_word_boundary, words};

/// The version of the Unicode Character Database the tables come from, as (major, minor,
/// update).
pub const UNICODE_VERSION: (u8, u8, u8) = tables::UNICODE_VERSION;

/// `index` clamped to the text and moved back to a character boundary.
fn floor_boundary(text: &str, index: usize) -> usize {
    text.floor_char_boundary(index.min(text.len()))
}

/// The character ending at `index` (a character boundary) and where it starts.
fn char_before(text: &str, index: usize) -> Option<(usize, char)> {
    let c = text[..index].chars().next_back()?;
    Some((index - c.len_utf8(), c))
}
