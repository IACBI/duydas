//! Colors widgets draw with.

use duydas_render::Color;

/// The colors of a theme. Text colors meet WCAG AA contrast (4.5:1) on the backgrounds they are
/// meant for; tests check it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Whether this is a dark theme (light text on dark backgrounds).
    pub dark: bool,
    /// The window background.
    pub background: Color,
    /// What stands beside the content, such as a list of channels.
    pub panel: Color,
    /// Fields, cards and buttons, on the background or a panel.
    pub surface: Color,
    /// Text.
    pub text: Color,
    /// Secondary text: hints, captions, timestamps.
    pub text_muted: Color,
    /// Accent: primary buttons, links, selection.
    pub primary: Color,
    /// Text on the accent.
    pub on_primary: Color,
    /// Selected text's background, under text in the text color.
    pub selection: Color,
    /// Borders and rules.
    pub border: Color,
    /// The outline of what is typed or chosen in, which has to be seen on every background.
    pub outline: Color,
    /// The keyboard focus ring.
    pub focus: Color,
    /// Scrollbar thumbs.
    pub scrollbar: Color,
    /// Errors and destructive actions.
    pub danger: Color,
}

impl Theme {
    /// Deep ink background with a warm amber accent.
    pub const DARK: Self = Self {
        dark: true,
        background: Color::hex(0x15171d),
        panel: Color::hex(0x0f1116),
        surface: Color::hex(0x1f222b),
        text: Color::hex(0xe8e6e3),
        text_muted: Color::hex(0xa9a59f),
        primary: Color::hex(0xf2a93b),
        on_primary: Color::hex(0x12141a),
        selection: Color::hex(0x5c482c),
        border: Color::hex(0x2e323d),
        outline: Color::hex(0x686e7d),
        focus: Color::hex(0x7fb2ff),
        scrollbar: Color::hex(0x686e7d),
        danger: Color::hex(0xe5636b),
    };

    /// Warm paper background with a deep amber accent.
    pub const LIGHT: Self = Self {
        dark: false,
        background: Color::hex(0xfbfaf8),
        panel: Color::hex(0xf2efea),
        surface: Color::hex(0xeae6df),
        text: Color::hex(0x1b1d22),
        text_muted: Color::hex(0x5c5e66),
        primary: Color::hex(0x8f5400),
        on_primary: Color::hex(0xffffff),
        selection: Color::hex(0xe6cfa8),
        border: Color::hex(0xd8d3cb),
        outline: Color::hex(0x87827a),
        focus: Color::hex(0x1d5fd1),
        scrollbar: Color::hex(0x87827a),
        danger: Color::hex(0xb3262f),
    };

    /// The fill of a main button that cannot be pressed now, which is `fill` otherwise. What it says
    /// is in the text color then.
    pub fn disabled(&self, fill: Color) -> Color {
        mix(fill, self.background, 0.6)
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::DARK
    }
}

/// `a` moved toward `b` by `t` (0 to 1), channel by channel in sRGB.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let channel = |x: u8, y: u8| {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t;
        v.round().clamp(0.0, 255.0) as u8
    };
    Color::rgba(
        channel(a.r, b.r),
        channel(a.g, b.g),
        channel(a.b, b.b),
        channel(a.a, b.a),
    )
}

/// WCAG 2.x contrast ratio between two opaque colors.
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    fn luminance(c: Color) -> f32 {
        let channel = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_meets_wcag_aa() {
        for theme in [Theme::DARK, Theme::LIGHT] {
            for background in [theme.background, theme.panel, theme.surface] {
                assert!(contrast_ratio(theme.text, background) >= 4.5, "{theme:?}");
                assert!(
                    contrast_ratio(theme.text_muted, background) >= 4.5,
                    "{theme:?}"
                );
                assert!(contrast_ratio(theme.danger, background) >= 4.5, "{theme:?}");
                // Non-text contrast (WCAG 1.4.11).
                for part in [theme.scrollbar, theme.outline] {
                    assert!(contrast_ratio(part, background) >= 3.0, "{theme:?}");
                }
            }
            assert!(contrast_ratio(theme.primary, theme.background) >= 4.5);
            assert!(contrast_ratio(theme.primary, theme.panel) >= 4.5);
            assert!(contrast_ratio(theme.on_primary, theme.primary) >= 4.5);
            assert!(
                contrast_ratio(theme.text, theme.selection) >= 4.5,
                "{theme:?}"
            );
            // Focus rings need 3:1 too.
            assert!(contrast_ratio(theme.focus, theme.background) >= 3.0);
            assert!(contrast_ratio(theme.focus, theme.panel) >= 3.0);
            assert!(contrast_ratio(theme.focus, theme.surface) >= 3.0);
        }
    }

    #[test]
    fn mixing_interpolates() {
        let m = mix(Color::BLACK, Color::WHITE, 0.5);
        assert_eq!((m.r, m.g, m.b, m.a), (128, 128, 128, 255));
        assert_eq!(mix(Color::BLACK, Color::WHITE, 2.0), Color::WHITE);
    }
}
