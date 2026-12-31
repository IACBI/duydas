use duydas_text::testing::colored_boxes;

use super::*;

#[test]
fn large_emoji_are_dropped_when_they_are_no_longer_drawn() {
    let font = Font::from_data(colored_boxes([255, 0, 0, 255]), 0).expect("it parses");
    let mut system = TextSystem::new(Fonts::new(vec![font], Vec::new()));
    let mut scene = Scene::new();
    // Each has several MB, so there is room for one.
    for (scale, held) in [(Some(100.0), 1), (Some(101.0), 2), (None, 1)] {
        system.begin_pass();
        if let Some(scale) = scale {
            let paragraph = system.paragraph("\u{1F600}", &TextStyle::default(), scale, None);
            system.draw(&mut scene, &paragraph, 0.0, 0, Color::BLACK);
        }
        system.end_pass();
        assert_eq!(system.emoji.held(), held, "{scale:?}");
    }
}

/// As while someone types: every version of the text is another one.
#[test]
fn long_texts_are_dropped_when_there_is_much_of_them() {
    let font = Font::from_data(colored_boxes([255, 0, 0, 255]), 0).expect("it parses");
    let mut system = TextSystem::new(Fonts::new(vec![font], Vec::new()));
    let held = |system: &TextSystem| {
        let shaped = system.shaped.values().map(|e| e.text.len());
        let laid = system.laid.values().map(|e| e.shaped.text().len());
        shaped.sum::<usize>().max(laid.sum())
    };
    let mut pass = |texts: &[&str]| {
        system.begin_pass();
        for text in texts {
            system.paragraph(text, &TextStyle::default(), 1.0, None);
        }
        system.end_pass();
        (held(&system), system.stats())
    };
    let draft = "a".repeat(10_000);
    let mut most = 0;
    for n in 0..50 {
        most = most.max(pass(&["label", &format!("{draft}{n}")]).0);
    }
    assert!(most <= CACHE_TEXT, "{most} bytes");
    // Not even what is too much by itself is shaped again while it is shown.
    let long = "b".repeat(CACHE_TEXT);
    let shown = pass(&["label", &long]).1;
    for _ in 0..3 {
        let now = pass(&["label", &long]).1;
        assert_eq!((now.shaped, now.laid_out), (shown.shaped, shown.laid_out));
    }
    // And it goes when it is not.
    for _ in 0..3 {
        pass(&["label"]);
    }
    assert_eq!(pass(&["label"]).0, "label".len());
}
