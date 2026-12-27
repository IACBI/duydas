use duydas_text::testing::colored_boxes;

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

/// The renderer takes a new picture for a change, so there may only be one of each.
#[test]
fn each_is_made_once() {
    let font = Font::from_data(colored_boxes([255, 0, 0, 255]), 0).expect("it parses");
    let glyph = font.glyph_index('\u{1F600}').expect("it has it");
    let mut emoji = Emoji::default();
    let mut get = |size, color, pass| {
        let layers = font.color_layers(glyph).expect("colors");
        let placed = emoji.get((&font, glyph), layers, size, color, pass);
        placed.expect("a picture").image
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
    let held: usize = emoji
        .entries
        .values()
        .map(|e| bytes(e.placed.as_ref()))
        .sum();
    assert_eq!(emoji.bytes, held);
    emoji.end_pass(5);
    assert_eq!(emoji.entries.len(), 2);
    // There is room again.
    emoji.end_pass(9);
    assert_eq!(emoji.entries.len(), 2);
}
