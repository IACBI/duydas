//! Glyphs in several colors, as emoji have them: the `COLR` table, version 0, and its colors in
//! `CPAL`. Such a glyph is a stack of others, each in one color.

use super::reader::{Reader, Span, u16_at, u32_at};
use super::{Font, GlyphId};

#[cfg(test)]
pub(crate) mod tests;

/// One of the glyphs that a colored one is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorLayer {
    /// Whose outline is filled. It is placed as the whole glyph is.
    pub glyph: GlyphId,
    /// With what: red, green, blue and alpha, not multiplied by it. `None` is the color of the
    /// text.
    pub color: Option<[u8; 4]>,
}

/// Where both tables are.
#[derive(Clone, Copy, Debug)]
pub(super) struct Layers {
    pub(super) colr: Span,
    pub(super) cpal: Span,
}

/// The number that stands for the color of the text.
const TEXT_COLOR: u16 = 0xffff;
const BASE_RECORD: usize = 6;
const LAYER_RECORD: usize = 4;

impl Layers {
    /// The range of the glyph's layers, counted from the first one of the font.
    fn of(self, data: &[u8], glyph: GlyphId) -> Option<std::ops::Range<usize>> {
        let colr = self.colr.of(data);
        let count = usize::from(u16_at(colr, 2)?);
        let records = colr.get(u32_at(colr, 4)? as usize..)?;
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = low.midpoint(high);
            let mut record = Reader::at(records, middle * BASE_RECORD)?;
            let base = record.u16()?;
            if base == glyph.0 {
                let first = usize::from(record.u16()?);
                let layers = usize::from(record.u16()?);
                let all = usize::from(u16_at(colr, 12)?);
                return (layers > 0 && first + layers <= all).then_some(first..first + layers);
            }
            if base < glyph.0 {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        None
    }

    fn layer(self, data: &[u8], at: usize) -> Option<ColorLayer> {
        let colr = self.colr.of(data);
        let start = u32_at(colr, 8)? as usize;
        let mut record = Reader::at(colr, start.checked_add(at * LAYER_RECORD)?)?;
        let glyph = GlyphId(record.u16()?);
        let color = match record.u16()? {
            TEXT_COLOR => None,
            number => Some(self.color(data, number)?),
        };
        Some(ColorLayer { glyph, color })
    }

    /// From the first palette, which is the one to use unless something else is asked for.
    fn color(self, data: &[u8], number: u16) -> Option<[u8; 4]> {
        let cpal = self.cpal.of(data);
        let (entries, all) = (u16_at(cpal, 2)?, u16_at(cpal, 6)?);
        let place = usize::from(u16_at(cpal, 12)?) + usize::from(number);
        if number >= entries || place >= usize::from(all) {
            return None;
        }
        let start = (u32_at(cpal, 8)? as usize).checked_add(place * 4)?;
        let mut record = Reader::at(cpal, start)?;
        let (blue, green, red) = (record.u8()?, record.u8()?, record.u8()?);
        Some([red, green, blue, record.u8()?])
    }
}

impl Font {
    /// Whether it has glyphs in several colors, as fonts for emoji do, or that are pictures.
    #[must_use]
    pub fn is_colored(&self) -> bool {
        self.layers.is_some() || self.pictures.is_some()
    }

    /// What a glyph in several colors is made of, from the bottom to the top. `None` if it is one
    /// that is drawn in the color of the text. Layers that the font does not describe properly are
    /// left out.
    pub fn color_layers(&self, glyph: GlyphId) -> Option<impl Iterator<Item = ColorLayer>> {
        let layers = self.layers?;
        let range = layers.of(&self.data, glyph)?;
        let is_there = |layer: &ColorLayer| layer.glyph.0 < self.num_glyphs;
        let all = range.filter_map(move |at| layers.layer(&self.data, at));
        Some(all.filter(is_there))
    }
}
