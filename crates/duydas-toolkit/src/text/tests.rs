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
