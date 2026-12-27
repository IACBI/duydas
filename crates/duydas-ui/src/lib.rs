//! Duydaş design system: what the app's screens share on top of the toolkit's widgets.

pub mod qr;
pub mod tokens;

use duydas_toolkit::{ColorScheme, Theme};

/// The app's colors for what the user set in the system. Duydaş is dark unless they want light.
pub fn theme(scheme: Option<ColorScheme>) -> Theme {
    match scheme {
        Some(ColorScheme::Light) => Theme::LIGHT,
        Some(ColorScheme::Dark) | None => Theme::DARK,
    }
}
