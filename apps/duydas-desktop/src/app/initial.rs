//! A person at a glance: the first letter of their name on a disc whose color comes from the name.

use duydas_i18n::Localizer;
use duydas_toolkit::widgets::{ContainerStyle, container, text};
use duydas_toolkit::{Alignment, Color, Element, Theme, Weight, next_grapheme_boundary};

/// Beside a message.
pub(crate) const LARGE: f32 = 32.0;
/// Beside a name in a list.
pub(crate) const MEDIUM: f32 = 24.0;
/// Beside a name below a channel.
pub(crate) const SMALL: f32 = 18.0;

/// The disc and the letter on it, for something dark and for something light.
type Colors = [(Color, Color); 2];

const fn colors(dark: (u32, u32), light: (u32, u32)) -> Colors {
    [
        (Color::hex(dark.0), Color::hex(dark.1)),
        (Color::hex(light.0), Color::hex(light.1)),
    ]
}

static ALL: [Colors; 8] = [
    colors((0x5a3d0c, 0xf7cf8d), (0xfbe3b8, 0x6b4100)),
    colors((0x5e1f2b, 0xf8b3bd), (0xfbd3d9, 0x84152a)),
    colors((0x0f4a4d, 0x9be3e0), (0xc5ebe9, 0x0a5055)),
    colors((0x424a12, 0xd9e08f), (0xe6ebb5, 0x474f0a)),
    colors((0x1f3f6b, 0xb3d0fb), (0xd0e2fd, 0x1d4480)),
    colors((0x43316e, 0xd3c3f9), (0xe3d9fc, 0x4a3391)),
    colors((0x5a2753, 0xf1b8e6), (0xf8d5f1, 0x77246b)),
    colors((0x3a4350, 0xcfd8e4), (0xdde3ea, 0x3a4654)),
];

/// The same ones for the same name, everywhere and after each start.
fn of(name: &str) -> &'static Colors {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    // The last bits alone tell names apart badly that differ in one letter.
    &ALL[((hash ^ (hash >> 15)) >> 3) as usize % ALL.len()]
}

fn letter(l: &Localizer, name: &str) -> String {
    let name = name.trim_start();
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
        .size((side * 0.46).round())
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
        .style(ContainerStyle {
            background: Some(disc),
            border: speaks.then_some((theme.primary, 2.0)),
            radius: side / 2.0,
            ..ContainerStyle::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use duydas_i18n::UiLocale;
    use duydas_toolkit::contrast_ratio;

    use super::*;

    #[test]
    fn the_letter_is_as_the_language_of_the_app_writes_it() {
        let turkish = UiLocale::SHIPPED.into_iter().find(|it| it.tag() == "tr-TR");
        let turkish = Localizer::new(turkish.expect("Turkish"));
        let english = Localizer::new(UiLocale::SHIPPED[0]);
        assert_eq!(letter(&turkish, "ismail"), "\u{130}");
        assert_eq!(letter(&english, "ismail"), "I");
        assert_eq!(letter(&english, " e\u{301}va"), "E\u{301}");
        assert_eq!(letter(&english, ""), "?");
    }

    #[test]
    fn every_letter_can_be_read_and_every_disc_seen() {
        for colors in &ALL {
            for ((disc, ink), theme) in colors.iter().zip([Theme::DARK, Theme::LIGHT]) {
                assert!(contrast_ratio(*ink, *disc) >= 4.5, "{ink:?} on {disc:?}");
                for behind in [theme.background, theme.panel, theme.surface] {
                    assert_ne!(behind, *disc);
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
