//! A person at a glance: the first letter of their name on a disc whose color comes from the name.

use duydas_i18n::Localizer;
use duydas_toolkit::widgets::{ContainerStyle, container, text};
use duydas_toolkit::{Alignment, Color, Element, Theme, Weight, next_grapheme_boundary};

/// Beside a message.
pub(crate) const LARGE: f32 = 32.0;
/// Beside a name in a list.
pub(crate) const MEDIUM: f32 = 24.0;
/// Beside a name below a channel.
pub(crate) const SMALL: f32 = 20.0;

/// A smaller letter cannot be read.
const SMALLEST: f32 = 11.0;

/// The disc and the letter on it, for something dark and for something light.
type Colors = [(Color, Color); 2];

const fn colors(dark: (u32, u32), light: (u32, u32)) -> Colors {
    [
        (Color::hex(dark.0), Color::hex(dark.1)),
        (Color::hex(light.0), Color::hex(light.1)),
    ]
}

static ALL: [Colors; 8] = [
    colors((0x5a3d0c, 0xf7cf8d), (0xf2cd88, 0x5a3600)),
    colors((0x5e1f2b, 0xf8b3bd), (0xf3b6bf, 0x7a1024)),
    colors((0x0f4a4d, 0x9be3e0), (0xa3dbd8, 0x084549)),
    colors((0x424a12, 0xd9e08f), (0xc6ce7c, 0x353c06)),
    colors((0x1f3f6b, 0xb3d0fb), (0xb4cff6, 0x173a70)),
    colors((0x43316e, 0xd3c3f9), (0xcfc0f6, 0x402a82)),
    colors((0x5a2753, 0xf1b8e6), (0xedbbe4, 0x66195b)),
    colors((0x3a4350, 0xcfd8e4), (0xc6cfda, 0x2f3a47)),
];

/// The same ones for the same name, everywhere and after each start.
fn of(name: &str) -> &'static Colors {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    // The last bits alone tell names apart badly that differ in one letter.
    &ALL[((hash ^ (hash >> 15)) >> 3) as usize % ALL.len()]
}

/// Spaces, marks that say how text runs or breaks, and letters that only fill a place.
fn is_unseen(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
        )
}

fn letter(l: &Localizer, name: &str) -> String {
    // Marks and what nobody sees come before some names.
    let letters = name.trim_start_matches(|c: char| is_unseen(c) || !c.is_alphanumeric());
    let name = if letters.is_empty() {
        name.trim_start_matches(is_unseen)
    } else {
        letters
    };
    match &name[..next_grapheme_boundary(name, 0)] {
        // Nobody knows who that was.
        "" => "?".to_owned(),
        first => l.uppercase(first),
    }
}

/// The disc for this name. A ring around it says that this person speaks.
pub(crate) fn initial<'a, M: 'a>(
    l: &Localizer,
    theme: Theme,
    name: &str,
    side: f32,
    speaks: bool,
) -> Element<'a, M> {
    let letter = letter(l, name);
    let (disc, ink) = of(name)[usize::from(!theme.dark)];
    let letter = text(letter)
        .size((side * 0.46).round().max(SMALLEST))
        .weight(Weight::Semibold)
        .color(ink)
        // The name is right beside it.
        .untold();
    container(letter)
        .width(side)
        .height(side)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .halo(theme.primary, 2.0, speaks)
        .style(ContainerStyle {
            background: Some(disc),
            radius: side / 2.0,
            ..ContainerStyle::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use duydas_i18n::UiLocale;
    use duydas_toolkit::contrast_ratio;
    use duydas_ui::Palette;

    use super::*;

    #[test]
    fn the_letter_is_as_the_language_of_the_app_writes_it() {
        let turkish = UiLocale::SHIPPED.into_iter().find(|it| it.tag() == "tr-TR");
        let turkish = Localizer::new(turkish.expect("Turkish"));
        let english = Localizer::new(UiLocale::SHIPPED[0]);
        assert_eq!(letter(&turkish, "ismail"), "\u{130}");
        assert_eq!(letter(&english, "ismail"), "I");
        assert_eq!(letter(&english, " e\u{301}va"), "E\u{301}");
        assert_eq!(letter(&english, "\u{200f}\u{5d0}\u{5d1}"), "\u{5d0}");
        assert_eq!(letter(&english, "\u{1f98a}"), "\u{1f98a}");
        assert_eq!(letter(&english, "\u{200f}\u{1f98a}"), "\u{1f98a}");
        assert_eq!(letter(&english, "\u{61c}\u{1f98a}"), "\u{1f98a}");
        assert_eq!(letter(&english, "\u{3164}alice"), "A");
        assert_eq!(letter(&english, " \u{200b}"), "?");
        assert_eq!(letter(&english, ""), "?");
    }

    #[test]
    fn every_letter_can_be_read_and_every_disc_seen() {
        for colors in &ALL {
            for ((disc, ink), is_dark) in colors.iter().zip([true, false]) {
                assert!(contrast_ratio(*ink, *disc) >= 4.5, "{ink:?} on {disc:?}");
                for theme in Palette::ALL.map(|it| it.theme(is_dark)) {
                    for behind in [theme.background, theme.panel, theme.surface] {
                        let contrast = contrast_ratio(*disc, behind);
                        assert!(contrast >= 1.2, "{disc:?} on {behind:?}: {contrast}");
                    }
                }
            }
        }
    }

    #[test]
    fn names_have_all_the_colors_about_as_often() {
        let mut counts = [0; ALL.len()];
        for number in 0..800 {
            let name = format!("person{number}");
            let at = ALL.iter().position(|it| std::ptr::eq(it, of(&name)));
            counts[at.expect("one of them")] += 1;
        }
        assert!(counts.iter().all(|it| (60..140).contains(it)), "{counts:?}");
        assert!(std::ptr::eq(of("ada"), of("ada")));
    }
}
