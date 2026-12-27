use super::super::tests::{simple_glyph, tt_font};
use super::*;

/// `COLR` with these glyphs, each with its layers: the glyph and the number of its color.
pub(crate) fn colr(version: u16, glyphs: &[(u16, &[(u16, u16)])]) -> Vec<u8> {
    let (mut bases, mut layers) = (Vec::new(), Vec::new());
    for (glyph, parts) in glyphs {
        let first = (layers.len() / LAYER_RECORD) as u16;
        for value in [*glyph, first, parts.len() as u16] {
            bases.extend(value.to_be_bytes());
        }
        let parts = parts.iter().flat_map(|(glyph, color)| [*glyph, *color]);
        layers.extend(parts.flat_map(u16::to_be_bytes));
    }
    let count = |bytes: &[u8], size: usize| ((bytes.len() / size) as u16).to_be_bytes();
    let mut out = version.to_be_bytes().to_vec();
    out.extend(count(&bases, BASE_RECORD));
    out.extend(14_u32.to_be_bytes());
    out.extend((14 + bases.len() as u32).to_be_bytes());
    out.extend(count(&layers, LAYER_RECORD));
    [out, bases, layers].concat()
}

/// `CPAL` with these palettes of the same length, of red, green, blue and alpha.
pub(crate) fn cpal(palettes: &[&[[u8; 4]]]) -> Vec<u8> {
    let entries = palettes[0].len() as u16;
    let count = palettes.len() as u16;
    let mut out = Vec::new();
    for value in [0, entries, count, entries * count] {
        out.extend(value.to_be_bytes());
    }
    out.extend((12 + 2 * u32::from(count)).to_be_bytes());
    out.extend((0..count).flat_map(|at| (at * entries).to_be_bytes()));
    let colors = palettes.iter().flat_map(|palette| palette.iter());
    out.extend(colors.flat_map(|[red, green, blue, alpha]| [*blue, *green, *red, *alpha]));
    out
}

const RED: [u8; 4] = [255, 1, 2, 255];
const GREEN: [u8; 4] = [3, 200, 4, 128];

fn data(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let square = simple_glyph(&[&[(0, 0, true), (0, 500, true), (500, 500, true)]]);
    tt_font(&vec![square; 5], &[(500, 0); 5], tables)
}

fn font(colr: Vec<u8>, cpal: Vec<u8>) -> Font {
    Font::from_data(data(&[(b"COLR", colr), (b"CPAL", cpal)]), 0).expect("it parses")
}

fn layers(font: &Font, glyph: u16) -> Option<Vec<(u16, Option<[u8; 4]>)>> {
    let layers = font.color_layers(GlyphId(glyph))?;
    Some(layers.map(|layer| (layer.glyph.0, layer.color)).collect())
}

#[test]
fn a_glyph_has_its_layers_from_the_bottom_up() {
    let glyphs: [(u16, &[(u16, u16)]); 3] = [
        (0, &[(4, 1)]),
        (2, &[(3, 1), (2, TEXT_COLOR), (4, 0)]),
        (3, &[(1, 0)]),
    ];
    // The other palette is for a dark background, or whatever the font means by it.
    let palettes = cpal(&[&[RED, GREEN], &[GREEN, RED]]);
    for version in [0, 1] {
        let font = font(colr(version, &glyphs), palettes.clone());
        assert!(font.is_colored());
        assert_eq!(layers(&font, 0), Some(vec![(4, Some(GREEN))]));
        let second = vec![(3, Some(GREEN)), (2, None), (4, Some(RED))];
        assert_eq!(layers(&font, 2), Some(second));
        assert_eq!(layers(&font, 3), Some(vec![(1, Some(RED))]));
        for plain in [1, 4, 5, u16::MAX] {
            assert_eq!(layers(&font, plain), None, "{plain}");
        }
    }
}

/// The palettes may share their colors, and the first one need not begin with the first color.
#[test]
fn a_palette_says_where_it_begins() {
    let mut cpal = cpal(&[&[RED], &[GREEN]]);
    // The second palette's place for the first one.
    cpal[13] = 1;
    let glyphs = || colr(0, &[(1, &[(2, 0)])]);
    let colored = font(glyphs(), cpal.clone());
    assert_eq!(layers(&colored, 1), Some(vec![(2, Some(GREEN))]));
    // It is there, but not one of the colors that the font says it has.
    cpal[7] = 1;
    let colored = font(glyphs(), cpal);
    assert_eq!(layers(&colored, 1), Some(vec![]));
}

#[test]
fn a_font_without_both_tables_has_no_colors() {
    let glyphs = colr(0, &[(1, &[(2, 0)])]);
    for tables in [
        vec![],
        vec![(b"COLR", glyphs.clone())],
        vec![(b"CPAL", cpal(&[&[RED]]))],
        // What only version 1 describes is not known here.
        vec![(b"COLR", colr(1, &[])), (b"CPAL", cpal(&[&[RED]]))],
    ] {
        let font = Font::from_data(data(&tables), 0).expect("it parses");
        assert!(!font.is_colored());
        assert_eq!(layers(&font, 1), None);
    }
}

#[test]
fn what_is_not_there_is_left_out() {
    // A glyph and two colors that the font does not have.
    let parts = [(5, 0), (4, 0), (3, 2), (2, 3), (1, 1)];
    let font_of = |parts: &[(u16, u16)]| {
        let palettes = cpal(&[&[RED, GREEN], &[GREEN, GREEN]]);
        font(colr(0, &[(1, parts)]), palettes)
    };
    let expected = vec![(4, Some(RED)), (1, Some(GREEN))];
    assert_eq!(layers(&font_of(&parts), 1), Some(expected));
    // Without layers, it is drawn as any other.
    assert_eq!(layers(&font_of(&[]), 1), None);
    let mut colr = colr(0, &[(1, &[(2, 0), (3, 0)])]);
    // One more than there are.
    colr[19] = 3;
    assert_eq!(layers(&font(colr, cpal(&[&[RED]])), 1), None);
}

/// What comes after a table in the file is not part of it.
#[test]
fn tables_end_where_they_say() {
    let colr = colr(0, &[(1, &[(2, 0), (3, 1)])]);
    let palette = cpal(&[&[RED, GREEN]]);
    let (red, green) = ((2, Some(RED)), (3, Some(GREEN)));
    let whole = font(colr.clone(), palette.clone());
    assert_eq!(layers(&whole, 1), Some(vec![red, green]));
    let cut = font(colr[..colr.len() - 1].to_vec(), palette.clone());
    assert_eq!(layers(&cut, 1), Some(vec![red]));
    let cut = font(colr, palette[..palette.len() - 1].to_vec());
    assert_eq!(layers(&cut, 1), Some(vec![red]));
}

/// Whatever the tables say, it is no reason to panic.
#[test]
fn broken_tables_do_no_harm() {
    let colr = colr(0, &[(1, &[(2, 0), (3, 1)]), (3, &[(4, 1)])]);
    let cpal = cpal(&[&[RED, GREEN]]);
    let look = |colr: Vec<u8>, cpal: Vec<u8>| {
        let font = font(colr, cpal);
        for glyph in 0..6 {
            let _ = layers(&font, glyph);
        }
    };
    for end in 0..colr.len() {
        look(colr[..end].to_vec(), cpal.clone());
    }
    for end in 0..cpal.len() {
        look(colr.clone(), cpal[..end].to_vec());
    }
    for value in [0, 1, 0x7f, 0xff] {
        for place in 0..colr.len() {
            let mut colr = colr.clone();
            colr[place] = value;
            look(colr, cpal.clone());
        }
        for place in 0..cpal.len() {
            let mut cpal = cpal.clone();
            cpal[place] = value;
            look(colr.clone(), cpal);
        }
    }
}
