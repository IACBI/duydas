//! What there is to choose from for how the app looks (ADR 0129), in the user's language.

use duydas_i18n::{Key, Localizer};
use duydas_toolkit::widgets::pick_list;
use duydas_toolkit::{Element, Length};
use duydas_ui::Palette;

use super::logo::{Named, named};
use crate::settings::{Appearance, Brightness};

#[derive(Debug)]
pub(crate) struct Appearances {
    palettes: Vec<Named<Palette>>,
    brightnesses: Vec<Named<Brightness>>,
    /// Whether things move.
    motions: Vec<Named<bool>>,
}

impl Appearances {
    pub(crate) fn all(l: &Localizer) -> Self {
        let palette = |it| match it {
            Palette::Amber => Key::ThemeAmber,
            Palette::Sea => Key::ThemeSea,
            Palette::Forest => Key::ThemeForest,
            Palette::Lavender => Key::ThemeLavender,
            Palette::Contrast => Key::ThemeContrast,
        };
        let brightness = |it| match it {
            Brightness::System => Key::BrightnessSystem,
            Brightness::Light => Key::BrightnessLight,
            Brightness::Dark => Key::BrightnessDark,
        };
        let motion = |it| match it {
            true => Key::MotionSystem,
            false => Key::MotionOff,
        };
        Self {
            palettes: Palette::ALL.map(|it| Named(it, l.tr(palette(it)))).into(),
            brightnesses: Brightness::ALL
                .map(|it| Named(it, l.tr(brightness(it))))
                .into(),
            motions: [true, false].map(|it| Named(it, l.tr(motion(it)))).into(),
        }
    }

    /// The three lists, with what each is called.
    pub(crate) fn lists<M: Clone + 'static>(
        &self,
        l: &Localizer,
        now: Appearance,
        choose: fn(Appearance) -> M,
    ) -> [(Key, Element<'_, M>); 3] {
        let palette = named(&self.palettes, now.palette);
        let palette = pick_list(&self.palettes, palette, move |it| {
            choose(Appearance {
                palette: it.0,
                ..now
            })
        });
        let brightness = named(&self.brightnesses, now.brightness);
        let brightness = pick_list(&self.brightnesses, brightness, move |it| {
            choose(Appearance {
                brightness: it.0,
                ..now
            })
        });
        let motion = pick_list(&self.motions, named(&self.motions, now.moves), move |it| {
            choose(Appearance { moves: it.0, ..now })
        });
        let (theme, bright, moves) = (
            Key::SettingsTheme,
            Key::SettingsBrightness,
            Key::SettingsMotion,
        );
        [
            (theme, palette.label(l.tr(theme)).width(Length::Fill).into()),
            (
                bright,
                brightness.label(l.tr(bright)).width(Length::Fill).into(),
            ),
            (moves, motion.label(l.tr(moves)).width(Length::Fill).into()),
        ]
    }
}
