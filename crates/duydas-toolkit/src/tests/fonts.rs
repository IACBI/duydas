//! The fonts of the system the tests run on.

use duydas_text::font::Rasterizer;
use duydas_text::testing::colored_boxes;

use super::*;

/// The system's fonts; none on a Linux system without any, unless it must have them.
fn system() -> Option<Fonts> {
    match Fonts::system() {
        Ok(fonts) => Some(fonts),
        Err(error) if cfg!(target_os = "linux") && !required() => {
            eprintln!("skipped: {error}");
            None
        }
        Err(error) => panic!("{error}"),
    }
}

fn required() -> bool {
    std::env::var_os("DUYDAS_REQUIRE_FONTS").is_some()
}

/// Checks that some font of each weight draws each character but the spaces, which are blank.
fn assert_drawn(fonts: &Fonts, text: &str) {
    let mut rasterizer = Rasterizer::new();
    for weight in [Weight::Regular, Weight::Semibold] {
        for c in text.chars().filter(|c| !c.is_whitespace()) {
            let drawn = fonts.get(weight).iter().any(|font| {
                font.glyph_index(c).is_some_and(|glyph| {
                    let image = rasterizer.rasterize(font, glyph, 16.0, 0.0, 0.0);
                    image.expect("the glyph draws").is_some()
                })
            });
            assert!(drawn, "{c} in {fonts:?}");
        }
    }
}

#[test]
fn the_systems_fonts_have_the_languages_of_the_app() {
    let Some(fonts) = system() else {
        return;
    };
    assert_drawn(
        &fonts,
        "The quick brown fox. Şişli'de ağır İŞLER, ılık çöl üzümü!",
    );
    // All in the UI font.
    for weight in [Weight::Regular, Weight::Semibold] {
        let ui = &fonts.get(weight)[0];
        assert!(
            "aAçÇğĞıİöÖşŞüÜ"
                .chars()
                .all(|c| ui.glyph_index(c).is_some())
        );
    }
    // Other systems may not have Japanese installed.
    if cfg!(target_os = "macos") || required() {
        assert_drawn(&fonts, "こんにちは、世界！カタカナ");
    }
}

#[test]
fn headings_are_heavier() {
    let Some(fonts) = system() else {
        return;
    };
    let weight = |w| fonts.get(w)[0].style().weight;
    assert!((300..=500).contains(&weight(Weight::Regular)), "{fonts:?}");
    if !cfg!(target_os = "linux") || required() {
        assert!(weight(Weight::Semibold) >= 600, "{fonts:?}");
    }
}

#[test]
fn emoji_have_their_own_colors() {
    let draw_with = |emoji: [u8; 4], color: Color| {
        let regular = [boxes(), colored_boxes(emoji)];
        let regular = regular.map(|data| Font::from_data(data, 0).expect("it parses"));
        let app = Harness {
            state: color,
            view: |color: &Color| text("a\u{1F600}a").size(20.0).color(*color).into(),
            update: |_, _| {},
            log: Vec::new(),
        };
        let fonts = Fonts::new(regular.to_vec(), Vec::new());
        let mut ui = UserInterface::new(app, fonts, (400, 300), 1.0);
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        let black = Color::rgb(0, 0, 0);
        let mut canvas = Canvas::new(400, 300, black).expect("canvas");
        Renderer::new().render(&mut scene, &mut canvas, black);
        // The middle of the first letter, of both parts of the emoji, and of the last letter. The
        // letters are 10 pixels wide and the emoji is 20, of which the first and the last are empty.
        [5, 10, 15, 25, 28, 29, 35].map(|x| canvas.pixel(x, 15).expect("it is there") & 0xff_ffff)
    };
    let draw = |color| draw_with([255, 0, 0, 255], color);
    assert_eq!(
        draw(Color::rgb(0, 0, 255)),
        [0xff, 0, 0xff, 0xff_0000, 0xff_0000, 0, 0xff]
    );
    // Text that is fainter has fainter emoji, and none of its parts is seen through another.
    let [letter, _, narrow, wide, ..] = draw(Color::rgba(0, 0, 255, 128));
    assert!((0x7e..=0x82).contains(&letter), "{letter:#x}");
    assert_eq!(wide & 0xffff, 0);
    assert!((0x7e..=0x82).contains(&(wide >> 16)), "{wide:#x}");
    assert_eq!(narrow >> 8, 0);
    assert!((0x7e..=0x82).contains(&narrow), "{narrow:#x}");
    // So has a color that is itself half transparent.
    let [letter, _, _, wide, ..] = draw_with([255, 0, 0, 128], Color::rgb(0, 0, 255));
    assert_eq!(letter, 0xff);
    assert_eq!(wide & 0xffff, 0);
    assert!((0x7e..=0x82).contains(&(wide >> 16)), "{wide:#x}");
}

/// Emoji have lines of the same height as any other text, also if their font is of another height.
#[test]
#[cfg(windows)]
fn an_emoji_does_not_move_the_lines() {
    let fonts = Fonts::system().expect("fonts");
    let height = |line| {
        let mut system = crate::text::TextSystem::new(fonts.clone());
        let paragraph = system.paragraph(line, &TextStyle::default(), 1.0, None);
        paragraph.size().height
    };
    let plain = height("a");
    for line in ["a \u{1F44D}", "\u{1F44D}", "\u{2764}\u{FE0F} a"] {
        assert_eq!(height(line), plain, "{line}");
    }
}

#[test]
#[cfg(windows)]
fn windows_has_emoji_in_color() {
    let fonts = Fonts::system().expect("fonts");
    for weight in [Weight::Regular, Weight::Semibold] {
        let colored = fonts.get(weight).iter().find(|font| font.is_colored());
        let colored = colored.expect("Segoe UI Emoji");
        // Those that can be put under a message.
        for c in "👍👎❤😂🎉😮😢🙏🔥👀✅❌".chars() {
            let glyph = colored.glyph_index(c).expect("it has it");
            let layers = colored.color_layers(glyph).expect("it has colors");
            assert!(layers.count() > 0, "{c}");
        }
    }
}
