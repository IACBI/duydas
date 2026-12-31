//! The themes that a user can choose from, each for the dark and for the light.

use duydas_toolkit::{Color, Theme};

/// Which colors the app has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Palette {
    /// Ink or paper, with amber: the app's own.
    #[default]
    Amber,
    /// Navy or mist, with blue.
    Sea,
    /// Moss or birch, with green.
    Forest,
    /// Dusk or linen, with violet.
    Lavender,
    /// Black or white, for whoever finds the others hard to read.
    Contrast,
}

impl Palette {
    /// All of them, in the order in which they are offered.
    pub const ALL: [Self; 5] = [
        Self::Amber,
        Self::Sea,
        Self::Forest,
        Self::Lavender,
        Self::Contrast,
    ];

    /// Its colors on something dark or on something light.
    #[must_use]
    pub const fn theme(self, is_dark: bool) -> Theme {
        match (self, is_dark) {
            (Self::Amber, true) => Theme::DARK,
            (Self::Amber, false) => Theme::LIGHT,
            (Self::Sea, true) => SEA_DARK,
            (Self::Sea, false) => SEA_LIGHT,
            (Self::Forest, true) => FOREST_DARK,
            (Self::Forest, false) => FOREST_LIGHT,
            (Self::Lavender, true) => LAVENDER_DARK,
            (Self::Lavender, false) => LAVENDER_LIGHT,
            (Self::Contrast, true) => CONTRAST_DARK,
            (Self::Contrast, false) => CONTRAST_LIGHT,
        }
    }
}

const SEA_DARK: Theme = Theme {
    dark: true,
    background: Color::hex(0x121a25),
    panel: Color::hex(0x0c121b),
    surface: Color::hex(0x1b2634),
    text: Color::hex(0xe3e8ef),
    text_muted: Color::hex(0x9eabbb),
    primary: Color::hex(0x74b9f5),
    on_primary: Color::hex(0x0a1420),
    selection: Color::hex(0x27496b),
    border: Color::hex(0x2a3849),
    outline: Color::hex(0x67788e),
    // The accent is as blue as the ring of the others.
    focus: Color::hex(0xf0d08c),
    scrollbar: Color::hex(0x67788e),
    danger: Color::hex(0xee7079),
};

const SEA_LIGHT: Theme = Theme {
    dark: false,
    background: Color::hex(0xf8fafc),
    panel: Color::hex(0xecf1f7),
    surface: Color::hex(0xe1e8f1),
    text: Color::hex(0x18202b),
    text_muted: Color::hex(0x50606f),
    primary: Color::hex(0x14588f),
    on_primary: Color::hex(0xffffff),
    selection: Color::hex(0xb9d5ef),
    border: Color::hex(0xcbd5e1),
    outline: Color::hex(0x728295),
    focus: Color::hex(0xa04e00),
    scrollbar: Color::hex(0x728295),
    danger: Color::hex(0xb3262f),
};

const FOREST_DARK: Theme = Theme {
    dark: true,
    background: Color::hex(0x141a17),
    panel: Color::hex(0x0e1311),
    surface: Color::hex(0x1e2722),
    text: Color::hex(0xe4e9e5),
    text_muted: Color::hex(0xa0ada5),
    primary: Color::hex(0x86cb9c),
    on_primary: Color::hex(0x0c1710),
    selection: Color::hex(0x2c4f3a),
    border: Color::hex(0x2d3932),
    outline: Color::hex(0x68786e),
    focus: Color::hex(0x8fbaff),
    scrollbar: Color::hex(0x68786e),
    danger: Color::hex(0xec6f76),
};

const FOREST_LIGHT: Theme = Theme {
    dark: false,
    background: Color::hex(0xf9fbf8),
    panel: Color::hex(0xedf2ec),
    surface: Color::hex(0xe2eae1),
    text: Color::hex(0x19201b),
    text_muted: Color::hex(0x536057),
    primary: Color::hex(0x23683f),
    on_primary: Color::hex(0xffffff),
    selection: Color::hex(0xbcdcc5),
    border: Color::hex(0xccd7cc),
    outline: Color::hex(0x738377),
    focus: Color::hex(0x1d5fd1),
    scrollbar: Color::hex(0x738377),
    danger: Color::hex(0xb3262f),
};

const LAVENDER_DARK: Theme = Theme {
    dark: true,
    background: Color::hex(0x191722),
    panel: Color::hex(0x121019),
    surface: Color::hex(0x25212f),
    text: Color::hex(0xe9e6ee),
    text_muted: Color::hex(0xaba5b7),
    primary: Color::hex(0xbda8f5),
    on_primary: Color::hex(0x171125),
    selection: Color::hex(0x483d6c),
    border: Color::hex(0x363043),
    outline: Color::hex(0x756e87),
    focus: Color::hex(0x7fcbe4),
    scrollbar: Color::hex(0x756e87),
    danger: Color::hex(0xee6f7a),
};

const LAVENDER_LIGHT: Theme = Theme {
    dark: false,
    background: Color::hex(0xfbfafc),
    panel: Color::hex(0xf2eff7),
    surface: Color::hex(0xe8e4f0),
    text: Color::hex(0x1f1b27),
    text_muted: Color::hex(0x605a6c),
    primary: Color::hex(0x6442a6),
    on_primary: Color::hex(0xffffff),
    selection: Color::hex(0xd6c9f0),
    border: Color::hex(0xd6d0e1),
    outline: Color::hex(0x827a92),
    focus: Color::hex(0x0b6687),
    scrollbar: Color::hex(0x827a92),
    danger: Color::hex(0xb3262f),
};

const CONTRAST_DARK: Theme = Theme {
    dark: true,
    background: Color::hex(0x000000),
    panel: Color::hex(0x0a0a0a),
    surface: Color::hex(0x1a1a1a),
    text: Color::hex(0xffffff),
    text_muted: Color::hex(0xd2d2d2),
    primary: Color::hex(0xffd23f),
    on_primary: Color::hex(0x000000),
    selection: Color::hex(0x5c4a00),
    border: Color::hex(0x858585),
    outline: Color::hex(0xbdbdbd),
    focus: Color::hex(0x6fd3ff),
    scrollbar: Color::hex(0xb0b0b0),
    danger: Color::hex(0xff9191),
};

const CONTRAST_LIGHT: Theme = Theme {
    dark: false,
    background: Color::hex(0xffffff),
    panel: Color::hex(0xf5f5f5),
    surface: Color::hex(0xe9e9e9),
    text: Color::hex(0x000000),
    text_muted: Color::hex(0x333333),
    primary: Color::hex(0x003d8f),
    on_primary: Color::hex(0xffffff),
    selection: Color::hex(0xa9cbff),
    border: Color::hex(0x6e6e6e),
    outline: Color::hex(0x4a4a4a),
    focus: Color::hex(0xa3006b),
    scrollbar: Color::hex(0x5a5a5a),
    danger: Color::hex(0x8f0010),
};

#[cfg(test)]
mod tests {
    use duydas_toolkit::contrast_ratio;

    use super::*;

    fn all() -> impl Iterator<Item = (Palette, Theme)> {
        let both = |palette: Palette| [true, false].map(|dark| (palette, palette.theme(dark)));
        Palette::ALL.into_iter().flat_map(both)
    }

    #[test]
    fn all_can_be_read_and_seen() {
        for (palette, theme) in all() {
            let is_contrast = palette == Palette::Contrast;
            // WCAG 1.4.3, and 1.4.6 for whoever needs more.
            let least = if is_contrast { 7.0 } else { 4.5 };
            let check = |what: &str, a: Color, b: Color, least: f32| {
                let contrast = contrast_ratio(a, b);
                let dark = theme.dark;
                assert!(
                    contrast >= least,
                    "{palette:?}, dark {dark}, {what}: {contrast}"
                );
            };
            for behind in [theme.background, theme.panel, theme.surface] {
                check("text", theme.text, behind, least);
                check("muted text", theme.text_muted, behind, least);
                check("danger", theme.danger, behind, 4.5);
                check("accent", theme.primary, behind, 4.5);
                // WCAG 1.4.11.
                check("focus", theme.focus, behind, 3.0);
                check("outline", theme.outline, behind, 3.0);
                check("scroll bar", theme.scrollbar, behind, 3.0);
            }
            check("accent's text", theme.on_primary, theme.primary, least);
            check("danger's text", theme.background, theme.danger, 4.5);
            // They may say what is going on.
            for fill in [theme.primary, theme.danger] {
                check("disabled button", theme.text, theme.disabled(fill), least);
            }
            check("selection", theme.text, theme.selection, 4.5);
            if is_contrast {
                check("border", theme.border, theme.background, 3.0);
            }
        }
    }

    /// Long texts tire the eye if they are as bright as can be.
    #[test]
    fn only_the_one_for_contrast_is_glaring() {
        for (palette, theme) in all().filter(|it| it.0 != Palette::Contrast) {
            let contrast = contrast_ratio(theme.text, theme.background);
            assert!((12.0..17.0).contains(&contrast), "{palette:?}: {contrast}");
        }
    }

    #[test]
    fn each_is_another_one() {
        for (i, (palette, theme)) in all().enumerate() {
            assert_eq!(theme.dark, i % 2 == 0);
            assert!(!all().skip(i + 1).any(|it| it.1 == theme), "{palette:?}");
            // The ring is not taken for the accent, nor the accent for a warning.
            for (a, b) in [(theme.focus, theme.primary), (theme.danger, theme.primary)] {
                let far = |a: u8, b: u8| u32::from(a.abs_diff(b));
                let far = far(a.r, b.r) + far(a.g, b.g) + far(a.b, b.b);
                assert!(far > 90, "{palette:?}: {far}");
            }
        }
    }
}
