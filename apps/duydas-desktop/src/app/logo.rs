//! The logo: a D with the fold of an ear in it (ADR 0122).

use duydas_toolkit::widgets::{Icon, icon};
use duydas_toolkit::{Color, Drawing, Part, Theme};

/// The D. Both shapes have it, or nearly so.
const BODY: &str = "M50 20H130A108 108 0 0 1 130 236H50A20 20 0 0 1 30 216V40A20 20 0 0 1 50 20Z";
/// The fold, from its mouth at the left into the ear.
const FOLD: &str = "M20 200H92A24 24 0 0 0 116 176C116 148 168 146 168 104A48 48 0 0 0 72 104\
                    A26 26 0 0 0 124 104";

/// The one face that the app has wherever it is to be recognized, whatever its user likes better.
pub(crate) static FACE: Drawing = Drawing {
    side: 256.0,
    parts: &[Part::Fill(BODY), Part::CutLine(FOLD, 22.0)],
};

/// Its color on something light, and on something dark.
pub(crate) const ON_LIGHT: Color = Color::hex(0x0c6f75);
pub(crate) const ON_DARK: Color = Color::hex(0x35c4c0);

/// The face, `side` logical pixels wide and high.
pub(crate) fn logo(theme: Theme, side: f32) -> Icon {
    icon(&FACE, side).color(if theme.dark { ON_DARK } else { ON_LIGHT })
}

#[cfg(test)]
mod tests {
    use duydas_toolkit::contrast_ratio;

    use super::*;

    #[test]
    fn the_face_is_a_d_with_a_fold_that_opens_at_the_left() {
        let pixels = FACE.pixels(256).expect("paths");
        let at = |x: usize, y: usize| pixels[y * 256 + x];
        assert_eq!((at(5, 128), at(40, 128), at(230, 128)), (0, 255, 255));
        // Along the fold: its mouth, where it goes up, around, and its end in the ear.
        for (x, y) in [
            (31, 200),
            (92, 200),
            (142, 146),
            (120, 56),
            (72, 104),
            (124, 104),
        ] {
            assert_eq!(at(x, y), 0, "{x} {y}");
        }
        assert_eq!((at(98, 104), at(200, 104)), (255, 255));
    }

    #[test]
    fn it_can_be_seen_on_the_background() {
        assert!(contrast_ratio(ON_LIGHT, Theme::LIGHT.background) >= 4.5);
        assert!(contrast_ratio(ON_DARK, Theme::DARK.background) >= 4.5);
    }
}
