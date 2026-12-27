use duydas_text::testing::{colored_boxes, mirrored_boxes, pictured_boxes};

use super::*;

const BLUE: Color = Color::rgb(0, 0, 255);

fn part(left: i32, top: i32, width: u32, data: &[u8]) -> GlyphImage {
    GlyphImage {
        left,
        top,
        width,
        height: data.len() as u32 / width,
        data: data.to_vec(),
    }
}

fn stack(parts: &[(GlyphImage, Option<[u8; 4]>)], text: Color) -> ([i32; 2], u32, Vec<u32>) {
    let placed = stacked(parts, text).expect("a picture");
    let image = &placed.image;
    let pixels = image.pixels().to_vec();
    ([placed.left, placed.top], image.width(), pixels)
}

#[test]
fn parts_are_put_on_each_other() {
    let red = Some([255, 0, 0, 255]);
    let green = Some([0, 255, 0, 128]);
    // Three across and two down, and one below its right end that is covered by half.
    let parts = [
        (part(-1, -5, 3, &[255, 255, 255, 255, 255, 255]), red),
        (part(1, -4, 1, &[255, 128]), green),
    ];
    let (corner, width, pixels) = stack(&parts, BLUE);
    assert_eq!((corner, width), ([-1, -5], 3));
    let r = 0xffff_0000;
    let expected = [r, r, r, r, r, 0xff7f_8000, 0, 0, 0x4000_4000];
    assert_eq!(pixels, expected);
    // In the other order, it is the green one that is covered.
    let [first, second] = parts;
    let (corner, _, pixels) = stack(&[second, first], BLUE);
    assert_eq!(corner, [-1, -5]);
    assert_eq!(pixels, [r, r, r, r, r, r, 0, 0, 0x4000_4000]);
}

#[test]
fn faint_text_makes_the_whole_faint() {
    let parts = [
        (part(0, 0, 2, &[255, 255]), Some([255, 0, 0, 255])),
        (part(1, 0, 1, &[255]), None),
    ];
    let (_, _, pixels) = stack(&parts, BLUE);
    assert_eq!(pixels, [0xffff_0000, 0xff00_00ff]);
    let (_, _, pixels) = stack(&parts, BLUE.with_alpha(128));
    assert_eq!(pixels, [0x8080_0000, 0x8000_0080]);
}

#[test]
fn parts_of_255_are_rounded() {
    let parts = [(128, 128, 64), (129, 128, 65), (255, 7, 7), (0, 255, 0)];
    for (a, b, product) in parts {
        assert_eq!(times(a, b), product);
    }
}

#[test]
fn what_is_too_large_or_empty_is_not_drawn() {
    assert!(stacked(&[], BLUE).is_none());
    let far = [part(0, 0, 1, &[255]), part(5000, 5000, 1, &[255])];
    let far = far.map(|part| (part, None));
    assert!(stacked(&far, BLUE).is_none());
    let ends = [part(i32::MIN, 0, 1, &[255]), part(i32::MAX, 0, 1, &[255])];
    assert!(stacked(&ends.map(|part| (part, None)), BLUE).is_none());
}

/// Red and blue above green and nothing, each 2 pixels wide and high.
const QUARTERS: &[u8] = include_bytes!("quarters.png");

/// Red and blue, one pixel each.
const PAIR: &[u8] = include_bytes!("pair.png");

fn pictured(png: &[u8], pixels_per_em: u16, c: char, size: f32, color: Color) -> Look {
    let font = Font::from_data(pictured_boxes(png, pixels_per_em), 0).expect("it parses");
    let glyph = font.glyph_index(c).expect("it has it");
    Emoji::default().get((&font, glyph), size, color, 1)
}

#[test]
fn a_picture_has_the_size_of_the_text() {
    let look = |pixels_per_em, size, color| {
        let look = pictured(QUARTERS, pixels_per_em, '\u{1F600}', size, color);
        let Look::Picture(Some(placed)) = look else {
            panic!("no picture");
        };
        let (width, height) = (placed.image.width(), placed.image.height());
        let pixels = placed.image.pixels();
        let corners = [0, width - 1, width * (height - 1), width * height - 1];
        let corners = corners.map(|at| pixels[at as usize]);
        ((placed.left, placed.top, width, height), corners)
    };
    let colors = [0xffff_0000, 0xff00_00ff, 0xff00_ff00, 0];
    // As large as in the font, and larger: 0.05 em to the right, and 1 em high from 0.1 em below.
    assert_eq!(look(4, 4.0, BLUE), ((0, -4, 4, 4), colors));
    assert_eq!(look(4, 40.0, BLUE), ((2, -36, 40, 40), colors));
    // Twice as many pixels in an em, so it is half as large.
    assert_eq!(look(8, 40.0, BLUE), ((2, -16, 20, 20), colors));
    assert_eq!(look(4, 2.0, BLUE), ((0, -2, 2, 2), colors));
    // To the nearest pixel.
    assert_eq!(look(4, 2.6, BLUE), ((0, -2, 3, 3), colors));
    // There is always something to see. A quarter of it is transparent.
    let (place, [color, ..]) = look(4, 0.4, BLUE);
    assert_eq!(place, (0, 0, 1, 1));
    assert_eq!(color, 0xbf40_4040);
    // The color of the text says nothing, but how faint it is does.
    assert_eq!(look(4, 40.0, Color::BLACK).1, colors);
    let faint = [0x8080_0000, 0x8000_0080, 0x8000_8000, 0];
    assert_eq!(look(4, 40.0, BLUE.with_alpha(128)).1, faint);
}

#[test]
fn a_mirrored_picture_has_its_left_on_the_right() {
    let pixels = |png| {
        let font = Font::from_data(mirrored_boxes(png, 4), 0).expect("it parses");
        let glyph = font.glyph_index('a').expect("it has it");
        let look = Emoji::default().get((&font, glyph), 4.0, BLUE, 1);
        let Look::Picture(Some(placed)) = look else {
            panic!("no picture");
        };
        placed.image.pixels().to_vec()
    };
    let row = |colors: [u32; 2]| colors.map(|color| [color; 2]).concat();
    let (red, blue, green) = (0xffff_0000, 0xff00_00ff, 0xff00_ff00);
    let rows = [[blue, red], [blue, red], [0, green], [0, green]];
    assert_eq!(pixels(QUARTERS), rows.map(row).concat());
    assert_eq!(pixels(PAIR), [blue, red]);
}

#[test]
fn a_picture_that_cannot_be_shown_leaves_a_gap() {
    let is_gap = |look| matches!(look, Look::Picture(None));
    let broken = &QUARTERS[..QUARTERS.len() - 20];
    assert!(is_gap(pictured(broken, 4, '\u{1F600}', 20.0, BLUE)));
    assert!(is_gap(pictured(QUARTERS, 4, '\u{1F600}', 5000.0, BLUE)));
    // Other glyphs of such a font are drawn as in any other.
    let look = pictured(QUARTERS, 4, 'a', 20.0, BLUE);
    assert!(matches!(look, Look::Plain));
}

#[test]
fn a_picture_is_the_same_in_text_of_each_color() {
    let font = Font::from_data(pictured_boxes(QUARTERS, 4), 0).expect("it parses");
    let glyph = font.glyph_index('\u{1F600}').expect("it has it");
    let mut emoji = Emoji::default();
    let mut get = |color| match emoji.get((&font, glyph), 20.0, color, 1) {
        Look::Picture(Some(placed)) => placed.image,
        _ => panic!("no picture"),
    };
    let first = get(BLUE);
    assert!(Arc::ptr_eq(&first, &get(Color::BLACK)));
    assert!(!Arc::ptr_eq(&first, &get(BLUE.with_alpha(9))));
}

/// The renderer takes a new picture for a change, so there may only be one of each.
#[test]
fn each_is_made_once() {
    let font = Font::from_data(colored_boxes([255, 0, 0, 255]), 0).expect("it parses");
    let glyph = font.glyph_index('\u{1F600}').expect("it has it");
    let mut emoji = Emoji::default();
    let mut get = |size, color, pass| match emoji.get((&font, glyph), size, color, pass) {
        Look::Picture(Some(placed)) => placed.image,
        _ => panic!("no picture"),
    };
    let first = get(20.0, BLUE, 1);
    assert!(Arc::ptr_eq(&first, &get(20.0, BLUE, 2)));
    for (size, color) in [
        (21.0, BLUE),
        (20.0, Color::BLACK),
        (20.0, BLUE.with_alpha(9)),
    ] {
        assert!(!Arc::ptr_eq(&first, &get(size, color, 2)));
    }
    // Each has more than 4 MB.
    for (size, pass) in [(1500.0, 3), (1501.0, 4)] {
        assert!(get(size, BLUE, pass).pixels().len() > 1 << 20);
    }
    assert!(Arc::ptr_eq(&first, &get(20.0, BLUE, 4)));
    assert_eq!(emoji.entries.len(), 6);
    // Too much, so only what one of the last two passes drew stays, whenever it was made.
    emoji.end_pass(4);
    assert_eq!(emoji.entries.len(), 3);
    let held: usize = emoji.entries.values().map(|e| bytes(&e.look)).sum();
    assert_eq!(emoji.bytes, held);
    emoji.end_pass(5);
    assert_eq!(emoji.entries.len(), 2);
    // There is room again.
    emoji.end_pass(9);
    assert_eq!(emoji.entries.len(), 2);
}
