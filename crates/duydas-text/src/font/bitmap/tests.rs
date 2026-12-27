use std::iter::repeat_n;

use super::super::FontError;
use super::super::tests::{simple_glyph, tt_font};
use super::*;

/// What of a PNG file is looked at here: its height. The last byte says which one it is.
fn png(height: u32, name: u8) -> Vec<u8> {
    let mut png = vec![0; 20];
    png.extend(height.to_be_bytes());
    png.push(name);
    png
}

/// One size of `sbix`, with what each glyph has: where it is, its kind and its data.
type Strike<'a> = (u16, &'a [Option<(i16, i16, &'a [u8; 4], Vec<u8>)>]);

fn sbix(strikes: &[Strike<'_>]) -> Vec<u8> {
    let mut out = [0, 1, 0, 1].to_vec();
    out.extend((strikes.len() as u32).to_be_bytes());
    let mut place = out.len() + 4 * strikes.len();
    let mut all = Vec::new();
    for (pixels, glyphs) in strikes {
        out.extend((place as u32).to_be_bytes());
        let mut strike = [pixels.to_be_bytes(), 72_u16.to_be_bytes()].concat();
        let start = strike.len() + 4 * (glyphs.len() + 1);
        let mut data = Vec::new();
        for glyph in *glyphs {
            strike.extend(((start + data.len()) as u32).to_be_bytes());
            if let Some((x, y, kind, content)) = glyph {
                data.extend([x.to_be_bytes(), y.to_be_bytes()].concat());
                data.extend_from_slice(*kind);
                data.extend_from_slice(content);
            }
        }
        strike.extend(((start + data.len()) as u32).to_be_bytes());
        strike.extend(data);
        place += strike.len();
        all.extend(strike);
    }
    out.extend(all);
    out
}

/// Five glyphs, of which the fourth has an outline that begins at 100, 200 of 1000.
fn font(tables: &[(&[u8; 4], Vec<u8>)]) -> Font {
    let mut glyphs = vec![Vec::new(); 5];
    glyphs[3] = simple_glyph(&[&[(100, 200, true), (100, 700, true), (600, 200, true)]]);
    let data = tt_font(&glyphs, &[(500, 0); 5], tables);
    Font::from_data(data, 0).expect("it parses")
}

/// The name of the picture, and its left and top in thousandths of an em.
fn look(font: &Font, glyph: u16, size: f32) -> Option<(u8, i32, i32)> {
    let picture = font.picture(GlyphId(glyph), size)?;
    let [left, top] = [picture.left, picture.top].map(|ems| (ems * 1000.0).round() as i32);
    Some((*picture.png.last()?, left, top))
}

#[test]
fn sbix_has_pictures_in_several_sizes() {
    let table = sbix(&[
        (
            100,
            &[None, Some((0, 0, b"png ", png(100, 1))), None, None, None],
        ),
        (
            20,
            &[
                None,
                Some((1, -2, b"png ", png(18, 2))),
                Some((0, 0, b"dupe", vec![0, 1])),
                Some((4, 2, b"png ", png(10, 3))),
                Some((0, 0, b"tiff", png(10, 4))),
            ],
        ),
        (
            50,
            &[None, Some((5, 0, b"png ", png(50, 5))), None, None, None],
        ),
    ]);
    let font = font(&[(b"sbix", table)]);
    assert!(font.is_colored());
    // The smallest that is large enough, or the largest.
    for (size, expected) in [
        (1.0, (2, 50, 800)),
        (20.0, (2, 50, 800)),
        (20.5, (5, 100, 1000)),
        (50.0, (5, 100, 1000)),
        (51.0, (1, 0, 1000)),
        (300.0, (1, 0, 1000)),
    ] {
        assert_eq!(look(&font, 1, size), Some(expected), "{size}");
    }
    assert_eq!(
        font.picture(GlyphId(1), 20.0).expect("one").pixels_per_em,
        20
    );
    // There is only a small one, which looks as another glyph.
    assert_eq!(look(&font, 2, 300.0), Some((2, 50, 800)));
    // From the corner of the outline: 0.1 + 4 / 20 and 0.2 + (2 + 10) / 20.
    assert_eq!(look(&font, 3, 20.0), Some((3, 300, 800)));
    // None at all, one that is not a PNG file, and a glyph that there is not.
    for glyph in [0, 4, 5, u16::MAX] {
        assert_eq!(look(&font, glyph, 20.0), None, "{glyph}");
    }
}

#[test]
fn glyphs_that_look_as_each_other_come_to_an_end() {
    let dupe = |of| Some((0, 0, b"dupe", vec![0, of]));
    let last = Some((0, 0, b"png ", png(20, 1)));
    let table = sbix(&[(20, &[dupe(1), dupe(2), dupe(3), last, dupe(4)])]);
    let font = font(&[(b"sbix", table)]);
    assert_eq!(look(&font, 2, 20.0).expect("one").0, 1);
    assert_eq!(look(&font, 0, 20.0).expect("one").0, 1);
    assert_eq!(look(&font, 4, 20.0), None);
}

#[test]
fn a_glyph_can_look_as_the_mirror_image_of_another_one() {
    let as_other = |kind, of| Some((9, 9, kind, vec![0, of]));
    let png = Some((1, 2, b"png ", png(18, 1)));
    let glyphs = [
        as_other(b"flip", 4),
        as_other(b"flip", 0),
        as_other(b"dupe", 0),
        as_other(b"flip", 3),
        png,
    ];
    let font = font(&[(b"sbix", sbix(&[(20, &glyphs)]))]);
    let picture = |glyph| font.picture(GlyphId(glyph), 20.0);
    // As the other one it is where that one is, and twice mirrored it is as before.
    for (glyph, is_mirrored) in [(4, false), (0, true), (1, false), (2, true)] {
        assert_eq!(look(&font, glyph, 20.0), Some((1, 50, 1000)), "{glyph}");
        assert_eq!(picture(glyph).expect("one").is_mirrored, is_mirrored);
    }
    assert_eq!(picture(3), None);
}

#[test]
fn a_glyph_that_the_font_does_not_have_has_no_picture_to_share() {
    // The list has six, and the font five.
    let as_other = |of| Some((0, 0, b"dupe", vec![0, of]));
    let one = |pixels| Some((0, 0, b"png ", png(20, pixels)));
    let table = sbix(&[(20, &[as_other(4), as_other(5), None, None, one(1), one(2)])]);
    let font = font(&[(b"sbix", table)]);
    assert_eq!(look(&font, 0, 20.0).expect("one").0, 1);
    assert_eq!(look(&font, 1, 20.0), None);
}

/// The start of a list of glyphs in `CBLC`, whose pictures have this format and place in `CBDT`.
fn header(kind: u16, format: u16, start: u32) -> Vec<u8> {
    let mut out = [kind.to_be_bytes(), format.to_be_bytes()].concat();
    out.extend(start.to_be_bytes());
    out
}

fn words(values: impl IntoIterator<Item = u16>) -> Vec<u8> {
    values.into_iter().flat_map(u16::to_be_bytes).collect()
}

fn longs(values: impl IntoIterator<Item = u32>) -> Vec<u8> {
    values.into_iter().flat_map(u32::to_be_bytes).collect()
}

/// Lists of glyphs, each with its first and last one.
type Lists = [(u16, u16, Vec<u8>)];

/// `CBLC` with one size of 20 pixels, and in it these lists.
fn cblc(lists: &Lists) -> Vec<u8> {
    cblc_of(&[(20, lists)])
}

/// `CBLC` with these sizes. A pixel is not as wide as it is high: an em has 7 more across.
fn cblc_of(sizes: &[(u8, &Lists)]) -> Vec<u8> {
    let mut out = longs([0x0003_0000, sizes.len() as u32]);
    let mut all = Vec::new();
    for (pixels, lists) in sizes {
        let start = 8 + 48 * sizes.len() + all.len();
        out.extend(longs([start as u32, 0, lists.len() as u32, 0]));
        out.extend(repeat_n(0, 24));
        out.extend(words([0, 4]));
        out.extend([pixels + 7, *pixels, 32, 1]);
        let mut place = 8 * lists.len();
        for (first, last, list) in *lists {
            all.extend(words([*first, *last]));
            all.extend(longs([place as u32]));
            place += list.len();
        }
        all.extend(lists.iter().flat_map(|(.., list)| list));
    }
    out.extend(all);
    out
}

/// A picture as formats 17 to 19 have it, which is 2 pixels to the right and 16 up.
fn record(format: u16, name: u8) -> Vec<u8> {
    let metrics: &[u8] = match format {
        17 => &[18, 19, 2, 16, 20],
        18 => &[18, 19, 2, 16, 20, 99, 98, 97],
        _ => &[],
    };
    let png = png(18, name);
    [metrics, &(png.len() as u32).to_be_bytes(), &png].concat()
}

const SAME: [u8; 8] = [18, 19, 0xfe, 16, 20, 99, 98, 97];

#[test]
fn cblc_lists_glyphs_in_five_ways() {
    let up = Some((1, 100, 800));
    // The first four bytes are the version. What begins there is no picture.
    let data = |records: &[Vec<u8>]| [longs([0x0003_0000]), records.concat()].concat();
    for format in [17, 18] {
        let one = |name| record(format, name);
        let length = one(1).len();
        let with = |list: Vec<u8>, records: &[Vec<u8>]| {
            font(&[(b"CBLC", cblc(&[(1, 3, list)])), (b"CBDT", data(records))])
        };
        // From one place to the next, in four bytes or in two. Glyph 2 has nothing.
        let ends = [0, length, length, 2 * length];
        let offsets = longs(ends.map(|end| end as u32));
        let long = with([header(1, format, 4), offsets].concat(), &[one(1), one(3)]);
        let offsets = words(ends.map(|end| end as u16));
        let short = with([header(3, format, 4), offsets].concat(), &[one(1), one(3)]);
        // Only those that there are, and an end.
        let pairs = words([1, 0, 3, length as u16, 0, 2 * length as u16]);
        let listed = [header(4, format, 4), longs([2]), pairs].concat();
        let listed = with(listed, &[one(1), one(3)]);
        for font in [long, short, listed] {
            assert!(font.is_colored());
            assert_eq!(look(&font, 1, 20.0), up, "{format}");
            assert_eq!(look(&font, 3, 500.0), Some((3, 100, 800)), "{format}");
            for none in [0, 2, 4, 5] {
                assert_eq!(look(&font, none, 20.0), None, "{format}, {none}");
            }
        }
    }
    // All of the same length, with one place for all of them: every glyph, or those in a list.
    let length = longs([record(19, 0).len() as u32]);
    let every = [header(2, 19, 4), length.clone(), SAME.to_vec()].concat();
    let some = [
        header(5, 19, 4),
        length,
        SAME.to_vec(),
        longs([2]),
        words([1, 3]),
    ]
    .concat();
    let records = [1, 2, 3].map(|name| record(19, name));
    for (list, last) in [(every, 3), (some, 2)] {
        let tables = [(b"CBLC", cblc(&[(1, 3, list)])), (b"CBDT", data(&records))];
        let font = font(&tables);
        assert_eq!(look(&font, 1, 20.0), Some((1, -100, 800)));
        assert_eq!(look(&font, 3, 20.0), Some((last, -100, 800)));
        assert_eq!(look(&font, 2, 20.0).is_some(), last == 3);
        assert_eq!(look(&font, 4, 20.0), None);
    }
    // Several lists, and one whose pictures are not PNG files.
    let list = |format, start| {
        let end = record(17, 0).len() as u32;
        [header(1, format, start), longs([0, end])].concat()
    };
    let second = 4 + record(17, 0).len() as u32;
    let lists = [
        (1, 1, list(17, 4)),
        (2, 2, list(1, 4)),
        (4, 4, list(17, second)),
    ];
    let tables = [
        (b"CBLC", cblc(&lists)),
        (b"CBDT", data(&[record(17, 1), record(17, 4)])),
    ];
    let font = font(&tables);
    let names = [0, 1, 2, 3, 4].map(|glyph| look(&font, glyph, 20.0).map(|(name, ..)| name));
    assert_eq!(names, [None, Some(1), None, None, Some(4)]);
}

#[test]
fn cblc_has_pictures_in_several_sizes() {
    let list = |start| [header(2, 19, start), longs([29]), SAME.to_vec()].concat();
    // Below the baseline and to the left of the pen.
    let below = [18, 19, 0xff, 0xfb, 20, 0, 0, 0].to_vec();
    let low = [header(2, 19, 4), longs([29]), below].concat();
    let sizes = [
        (100, &[(1, 1, list(4))][..]),
        (20, &[(1, 1, list(34)), (2, 2, low)]),
        (50, &[(1, 1, list(64))]),
    ];
    let records = [1, 2, 3].map(|name| [vec![0], record(19, name)].concat());
    assert_eq!(records[0].len(), 30);
    // The first byte of each belongs to none.
    let data = [longs([0x0003_0000])[..3].to_vec(), records.concat()].concat();
    let font = font(&[(b"CBLC", cblc_of(&sizes)), (b"CBDT", data)]);
    for (size, expected) in [
        (20.0, (2, -100, 800)),
        (21.0, (3, -40, 320)),
        (51.0, (1, -20, 160)),
        (300.0, (1, -20, 160)),
    ] {
        assert_eq!(look(&font, 1, size), Some(expected), "{size}");
    }
    assert_eq!(look(&font, 2, 300.0), Some((1, -50, -250)));
}

#[test]
fn only_an_outline_moves_a_picture_and_only_the_fonts_glyphs_have_one() {
    let one = |name| Some((2, 0, b"png ", png(20, name)));
    let table = sbix(&[(20, &[one(0), one(1), one(2), one(3), one(4), one(5)])]);
    let mut glyphs = vec![Vec::new(); 5];
    // It has a corner at 100, 200, but no outline.
    glyphs[2] = words([0, 100, 200, 300, 400, 0]);
    let data = tt_font(&glyphs, &[(500, 0); 5], &[(b"sbix", table)]);
    let font = Font::from_data(data, 0).expect("it parses");
    assert_eq!(look(&font, 2, 20.0), Some((2, 100, 1000)));
    assert_eq!(look(&font, 4, 20.0), Some((4, 100, 1000)));
    // The table has one more, which is no glyph.
    assert_eq!(look(&font, 5, 20.0), None);
}

/// Many sizes that share one long list without the glyph. To go through all of it for each of them
/// would take many seconds.
#[test]
fn a_glyph_that_is_not_there_is_soon_given_up() {
    const COUNT: u32 = 40_000;
    let mut places = longs([0x0003_0000, COUNT]);
    for _ in 0..COUNT {
        places.extend(longs([8 + 48 * COUNT, 0, COUNT, 0]));
        places.extend([vec![0; 28], vec![20, 20, 32, 1]].concat());
    }
    let records = (0..COUNT).flat_map(|_| [words([4, 4]), longs([0])].concat());
    places.extend(records);
    let font = font(&[(b"CBLC", places), (b"CBDT", vec![0; 8])]);
    let start = std::time::Instant::now();
    assert_eq!(look(&font, 1, 20.0), None);
    let taken = start.elapsed();
    assert!(taken < std::time::Duration::from_secs(1), "{taken:?}");
}

/// Text can be read without colors, and without joined emoji.
#[test]
fn a_table_that_text_does_not_need_can_be_cut_off() {
    let last = Some((0, 0, b"png ", png(20, 1)));
    let whole = tt_font(
        &vec![Vec::new(); 5],
        &[(500, 0); 5],
        &[
            (b"morx", vec![0; 8]),
            (b"sbix", sbix(&[(20, &[None, last])])),
        ],
    );
    let with = |name: &[u8; 4], length: u32| {
        let mut font = whole.clone();
        let mut records = font[12..].as_chunks_mut::<16>().0.iter_mut();
        let record = records.find(|record| record[..4] == name[..]);
        record.expect("it is there")[12..].copy_from_slice(&length.to_be_bytes());
        Font::from_data(font, 0)
    };
    assert!(Font::from_data(whole.clone(), 0).is_ok_and(|font| font.is_colored()));
    for length in [whole.len() as u32, u32::MAX] {
        let font = with(b"sbix", length).expect("it parses");
        assert!(!font.is_colored());
        assert_eq!(font.glyph_count(), 5);
        assert!(with(b"morx", length).is_ok_and(|font| font.is_colored()));
        let error = with(b"cmap", length).expect_err("nothing can be read without it");
        assert_eq!(error, FontError::Malformed("table directory"));
    }
}

/// Noto Color Emoji is such a font.
#[test]
fn a_font_may_have_only_pictures() {
    let list = [header(1, 17, 4), longs([0, record(17, 1).len() as u32])].concat();
    let data = [longs([0x0003_0000]), record(17, 1)].concat();
    let whole = tt_font(
        &vec![Vec::new(); 5],
        &[(500, 0); 5],
        &[(b"CBLC", cblc(&[(1, 1, list)])), (b"CBDT", data)],
    );
    let without = |names: &[&[u8; 4]]| {
        let mut font = whole.clone();
        for record in font[12..].as_chunks_mut::<16>().0.iter_mut().take(9) {
            if names.iter().any(|name| record[..4] == name[..]) {
                record[..4].copy_from_slice(b"none");
            }
        }
        Font::from_data(font, 0)
    };
    let font = without(&[b"glyf", b"loca"]).expect("it parses");
    assert_eq!(font.glyph_count(), 5);
    assert_eq!(look(&font, 1, 20.0), Some((1, 100, 800)));
    assert_eq!(font.advance(GlyphId(1)), Some(500));
    assert_eq!(font.bounds(GlyphId(1)).expect("none"), None);
    // Half of what it takes is as good as nothing.
    for half in [b"CBLC", b"CBDT"] {
        let error = without(&[b"glyf", b"loca", half]).expect_err("no glyphs");
        assert_eq!(error, FontError::MissingTable("glyf"));
        let font = without(&[half]).expect("it parses");
        assert!(!font.is_colored());
    }
}

/// Whatever the tables say, it is no reason to panic, and nothing after them is read.
#[test]
fn a_picture_that_is_cut_off_is_none() {
    let look = |more: u32| {
        let mut record = record(17, 1);
        let length = u32::try_from(record.len()).expect("it is short");
        let png = length - 9 + more;
        record[5..9].copy_from_slice(&png.to_be_bytes());
        let list = [header(1, 17, 0), longs([0, length])].concat();
        let font = font(&[(b"CBLC", cblc(&[(1, 1, list)])), (b"CBDT", record)]);
        font.picture(GlyphId(1), 20.0).is_some()
    };
    assert!(look(0));
    assert!(!look(1));
}

#[test]
fn broken_tables_do_no_harm() {
    let glyphs = [
        None,
        Some((1, 2, b"png ", png(20, 1))),
        Some((0, 0, b"dupe", vec![0, 1])),
        Some((0, 0, b"png ", png(20, 2))),
        None,
    ];
    let sbix = sbix(&[(20, &glyphs), (40, &glyphs)]);
    let length = record(17, 1).len();
    let all = [
        [header(1, 17, 4), longs([0, length as u32])].concat(),
        [header(3, 17, 4), words([0, length as u16])].concat(),
        [
            header(4, 17, 4),
            longs([1]),
            words([3, 0, 0, length as u16]),
        ]
        .concat(),
        [
            header(5, 19, 4),
            longs([29]),
            SAME.to_vec(),
            longs([1]),
            words([4]),
        ]
        .concat(),
    ];
    let lists: Vec<_> = (1..).zip(all).map(|(at, list)| (at, at, list)).collect();
    let cblc = cblc(&lists);
    let cbdt = [longs([0x0003_0000]), record(17, 1), record(19, 2)].concat();
    let look = |tables: &[(&[u8; 4], Vec<u8>)]| {
        let font = font(tables);
        for glyph in 0..6 {
            for size in [1.0, 30.0] {
                if let Some(picture) = font.picture(GlyphId(glyph), size) {
                    assert!(picture.left.is_finite() && picture.top.is_finite());
                }
            }
        }
    };
    let changes = |table: &[u8]| {
        let cut = (0..table.len()).map(|end| table[..end].to_vec());
        let values = [0, 1, 0x7f, 0xff].into_iter();
        let places = values.flat_map(|value| (0..table.len()).map(move |place| (place, value)));
        let changed = places.map(|(place, value)| {
            let mut table = table.to_vec();
            table[place] = value;
            table
        });
        cut.chain(changed).collect::<Vec<_>>()
    };
    for sbix in changes(&sbix) {
        look(&[(b"sbix", sbix)]);
    }
    for cblc in changes(&cblc) {
        look(&[(b"CBLC", cblc), (b"CBDT", cbdt.clone())]);
    }
    for cbdt in changes(&cbdt) {
        look(&[(b"CBLC", cblc.clone()), (b"CBDT", cbdt)]);
    }
}
