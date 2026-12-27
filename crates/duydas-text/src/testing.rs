//! A synthetic font for tests of crates built on this one: every glyph a box, every advance
//! exact, so layouts can be checked to the pixel on any machine. Enabled by the `testing`
//! feature.

use std::sync::Arc;

/// Units per em of [`boxes`].
pub const UNITS_PER_EM: u16 = 1000;

/// A TrueType font of boxes, 1,000 units per em, ascender 800 and descender 200:
///
/// - the space (U+0020) and the ideographic space (U+3000) are 250 units wide and draw nothing;
/// - characters from U+3001 to U+9FFF and from U+10000 up (kana, kanji, emoji) are 1,000-unit
///   boxes, x 50 to 950 and y -100 to 800;
/// - every other character from U+0021 is a 500-unit box, x 50 to 450 and y 0 to 700.
///
/// Control characters (below U+0020, and U+007F to U+009F) have no glyph. At 16 px a narrow box advances 8 px, a wide one 16 px and
/// a space 4 px.
pub fn boxes() -> Arc<[u8]> {
    font(Vec::new())
}

/// The same, but the wide boxes have two colors: all of it is `color`, and a narrow box over it has
/// the color of the text.
pub fn colored_boxes(color: [u8; 4]) -> Arc<[u8]> {
    let mut colr = Vec::new();
    // One glyph, whose record comes after 14 bytes and its two layers after 6 more.
    for value in [0, 1, 0, 14, 0, 20, 2, 3, 0, 2, 3, 0, 2, 0xffff_u16] {
        colr.extend(value.to_be_bytes());
    }
    let mut cpal = Vec::new();
    for value in [0, 1, 1, 1, 0, 14, 0_u16] {
        cpal.extend(value.to_be_bytes());
    }
    let [red, green, blue, alpha] = color;
    cpal.extend([blue, green, red, alpha]);
    font(vec![(*b"COLR", colr), (*b"CPAL", cpal)])
}

/// The same as [`boxes`], but a wide box is this PNG file, which has so many pixels per em. Its lower
/// left corner is where that of the box is, 0.05 em to the right and 0.1 em below the baseline.
pub fn pictured_boxes(png: &[u8], pixels_per_em: u16) -> Arc<[u8]> {
    with_pictures(&[], png, pixels_per_em)
}

/// The same as [`pictured_boxes`], but a narrow box is the mirror image of a wide one.
pub fn mirrored_boxes(png: &[u8], pixels_per_em: u16) -> Arc<[u8]> {
    with_pictures(b"\0\0\0\0flip\0\x03", png, pixels_per_em)
}

/// What the narrow box has in `sbix`, and the picture of the wide one.
fn with_pictures(narrow: &[u8], png: &[u8], pixels_per_em: u16) -> Arc<[u8]> {
    // One size, which begins after 12 bytes. In it, only the last two of the four glyphs can have
    // anything, which begins after 24 bytes. A picture has 8 bytes before the file.
    let mut sbix = Vec::new();
    sbix.extend([0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 12]);
    sbix.extend(pixels_per_em.to_be_bytes());
    sbix.extend(72_u16.to_be_bytes());
    let wide = 24 + narrow.len() as u32;
    for offset in [24, 24, 24, wide, wide + 8 + png.len() as u32] {
        sbix.extend(offset.to_be_bytes());
    }
    sbix.extend(narrow);
    sbix.extend([0; 4]);
    sbix.extend(b"png ");
    sbix.extend(png);
    font(vec![(*b"sbix", sbix)])
}

fn font(more: Vec<([u8; 4], Vec<u8>)>) -> Arc<[u8]> {
    let glyphs = [
        Vec::new(),
        Vec::new(),
        rectangle(50, 0, 450, 700),
        rectangle(50, -100, 950, 800),
    ];
    let advances: [u16; 4] = [500, 250, 500, 1000];
    let groups: [(u32, u32, u32); 7] = [
        (0x20, 0x20, 1),
        (0x21, 0x7E, 2),
        (0xA0, 0x2FFF, 2),
        (0x3000, 0x3000, 1),
        (0x3001, 0x9FFF, 3),
        (0xA000, 0xFFFF, 2),
        (0x1_0000, 0x10_FFFF, 3),
    ];

    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    for glyph in &glyphs {
        loca.extend(
            u16::try_from(glyf.len() / 2)
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        glyf.extend(glyph);
    }
    loca.extend(
        u16::try_from(glyf.len() / 2)
            .unwrap_or(u16::MAX)
            .to_be_bytes(),
    );

    // Left side bearings equal each outline's x minimum, as in a well-formed font.
    let bearings: [i16; 4] = [0, 0, 50, 50];
    let mut hmtx = Vec::new();
    for (advance, bearing) in advances.into_iter().zip(bearings) {
        hmtx.extend(advance.to_be_bytes());
        hmtx.extend(bearing.to_be_bytes());
    }

    // Format 13 maps each group to one glyph.
    let mut cmap = Vec::new();
    cmap.extend(0_u16.to_be_bytes());
    cmap.extend(1_u16.to_be_bytes());
    cmap.extend(3_u16.to_be_bytes());
    cmap.extend(10_u16.to_be_bytes());
    cmap.extend(12_u32.to_be_bytes());
    let length = 16 + 12 * groups.len() as u32;
    cmap.extend(13_u16.to_be_bytes());
    cmap.extend(0_u16.to_be_bytes());
    cmap.extend(length.to_be_bytes());
    cmap.extend(0_u32.to_be_bytes());
    cmap.extend((groups.len() as u32).to_be_bytes());
    for (start, end, glyph) in groups {
        cmap.extend(start.to_be_bytes());
        cmap.extend(end.to_be_bytes());
        cmap.extend(glyph.to_be_bytes());
    }

    let mut head = vec![0_u8; 54];
    head[..4].copy_from_slice(&[0, 1, 0, 0]);
    head[12..16].copy_from_slice(&0x5F0F_3CF5_u32.to_be_bytes());
    head[18..20].copy_from_slice(&UNITS_PER_EM.to_be_bytes());
    head[36..38].copy_from_slice(&50_i16.to_be_bytes());
    head[38..40].copy_from_slice(&(-100_i16).to_be_bytes());
    head[40..42].copy_from_slice(&950_i16.to_be_bytes());
    head[42..44].copy_from_slice(&800_i16.to_be_bytes());

    let mut hhea = vec![0_u8; 36];
    hhea[..4].copy_from_slice(&[0, 1, 0, 0]);
    hhea[4..6].copy_from_slice(&800_i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200_i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&(advances.len() as u16).to_be_bytes());

    let mut maxp = vec![0, 0, 0x50, 0];
    maxp.extend((glyphs.len() as u16).to_be_bytes());

    let mut tables = vec![
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
    ];
    tables.extend(more);
    sfnt(&mut tables).into()
}

/// A glyph of one clockwise rectangle, its coordinates as 16-bit deltas.
fn rectangle(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<u8> {
    let mut out = Vec::new();
    for v in [1, x0, y0, x1, y1] {
        out.extend(v.to_be_bytes());
    }
    out.extend(3_u16.to_be_bytes());
    out.extend(0_u16.to_be_bytes());
    // Four on-curve points; no short or repeated coordinates.
    out.extend([1, 1, 1, 1]);
    let points = [(x0, y0), (x0, y1), (x1, y1), (x1, y0)];
    let mut previous = 0;
    for (x, _) in points {
        out.extend((x - previous).to_be_bytes());
        previous = x;
    }
    previous = 0;
    for (_, y) in points {
        out.extend((y - previous).to_be_bytes());
        previous = y;
    }
    // Glyph data is padded to an even length for the short loca format.
    out.resize(out.len().next_multiple_of(2), 0);
    out
}

/// An sfnt file of these tables, sorted by tag, each padded to four bytes.
fn sfnt(tables: &mut [([u8; 4], Vec<u8>)]) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let count = tables.len() as u16;
    let entry_selector = 15 - count.leading_zeros() as u16;
    let search_range = 16 << entry_selector;
    let mut out = vec![0, 1, 0, 0];
    for v in [
        count,
        search_range,
        entry_selector,
        count * 16 - search_range,
    ] {
        out.extend(v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables.iter() {
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in tables.iter() {
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0_u32, |sum, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::{Font, GlyphId, Rasterizer};
    use crate::layout::{Align, ShapedText, TextOptions};

    #[test]
    fn boxes_map_and_advance_as_documented() {
        let font = Font::from_data(boxes(), 0).expect("the box font parses");
        assert_eq!(font.glyph_index(' '), Some(GlyphId(1)));
        assert_eq!(font.glyph_index('ğ'), Some(GlyphId(2)));
        assert_eq!(font.glyph_index('あ'), Some(GlyphId(3)));
        assert_eq!(font.glyph_index('😀'), Some(GlyphId(3)));
        assert_eq!(font.glyph_index('\n'), None);
        assert_eq!(font.glyph_index('\u{7f}'), None);
        assert_eq!(font.glyph_index('\u{85}'), None);
        assert_eq!(font.glyph_index('\u{a0}'), Some(GlyphId(2)));
        let options = TextOptions {
            size: 16.0,
            ..TextOptions::default()
        };
        let layout = ShapedText::new("ab あ", &[&font], &options).layout(None, Align::Start);
        assert_eq!(layout.width(), 8.0 + 8.0 + 4.0 + 16.0);
        assert_eq!(layout.height(), 16.0);
        let image = Rasterizer::new()
            .rasterize(&font, GlyphId(2), 16.0, 0.0, 0.0)
            .expect("rasterizes")
            .expect("has ink");
        // x 50..450 and y 0..700 units at 16 px: 0.8..7.2 by -11.2..0 pixels.
        assert_eq!(
            (image.left, image.top, image.width, image.height),
            (0, -12, 8, 12)
        );
    }
}
