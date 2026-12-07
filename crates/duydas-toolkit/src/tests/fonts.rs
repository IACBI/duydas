//! The fonts of the system the tests run on.

use duydas_text::font::Rasterizer;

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
