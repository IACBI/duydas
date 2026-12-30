//! The fonts text is shaped with, and which ones each system has.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use duydas_text::font::{Font, FontError};

use crate::text::{TextStyle, Weight};

/// The fonts text is shaped with: for each weight, a list tried in order for each character
/// (font fallback).
#[derive(Clone)]
pub struct Fonts {
    regular: Arc<[Font]>,
    semibold: Arc<[Font]>,
}

impl Fonts {
    /// Fonts from two fallback lists. An empty semibold list uses the regular one.
    pub fn new(regular: Vec<Font>, semibold: Vec<Font>) -> Self {
        let regular: Arc<[Font]> = regular.into();
        let semibold = if semibold.is_empty() {
            Arc::clone(&regular)
        } else {
            semibold.into()
        };
        Self { regular, semibold }
    }

    /// The fonts of a weight.
    pub fn get(&self, weight: Weight) -> &[Font] {
        match weight {
            Weight::Regular => &self.regular,
            Weight::Semibold => &self.semibold,
        }
    }

    /// The system's UI fonts, then others for what those lack: Japanese and symbols at least,
    /// where the system has them.
    ///
    /// - Windows: Segoe UI, then Yu Gothic, Segoe UI Symbol and Segoe UI Emoji.
    /// - macOS: San Francisco, then Hiragino Sans, SF Hebrew, Apple Symbols, Zapf Dingbats and
    ///   Apple Color Emoji.
    /// - Linux: what fontconfig says the desktop uses.
    ///
    /// # Errors
    /// When the UI font cannot be found, read or parsed, or on other systems.
    pub fn system() -> Result<Self, FontsError> {
        platform::system()
    }
}

/// A face of an installed font.
fn load(path: &Path, index: u32) -> Result<Font, FontsError> {
    let name = || path.display().to_string();
    let data = duydas_sys::fonts::map(path).map_err(|error| FontsError::Io(name(), error))?;
    Font::from_data(data, index).map_err(|error| FontsError::Parse(name(), error))
}

/// A variable font at this weight, and drawn for the size most text has; any other font as it
/// is.
fn at_weight(font: &Font, weight: Weight) -> Font {
    let value = match weight {
        Weight::Regular => 400.0,
        Weight::Semibold => 600.0,
    };
    font.with_variations(&[(*b"wght", value), (*b"opsz", TextStyle::default().size)])
}

/// Fonts from a folder: the files of the UI font, then of each fallback, for regular and for
/// semibold text. Without the UI font there are none; a missing fallback costs coverage, not the
/// app.
#[cfg(any(windows, target_os = "macos"))]
fn from_folder(folder: &Path, ui: [&str; 2], fallbacks: &[[&str; 2]]) -> Result<Fonts, FontsError> {
    let pair = |[regular, semibold]: [&str; 2]| {
        let first = load(&folder.join(regular), 0)?;
        // One font for both weights shares its caches.
        let second = if semibold == regular {
            first.clone()
        } else {
            load(&folder.join(semibold), 0).unwrap_or_else(|_| first.clone())
        };
        Ok((
            at_weight(&first, Weight::Regular),
            at_weight(&second, Weight::Semibold),
        ))
    };
    let (regular, semibold) = std::iter::once(pair(ui))
        .chain(fallbacks.iter().map(|&files| pair(files)))
        .enumerate()
        .filter(|(i, fonts)| *i == 0 || fonts.is_ok())
        .map(|(_, fonts)| fonts)
        .collect::<Result<(Vec<_>, Vec<_>), _>>()?;
    Ok(Fonts::new(regular, semibold))
}

#[cfg(windows)]
mod platform {
    use super::{Fonts, FontsError, from_folder};

    pub(super) fn system() -> Result<Fonts, FontsError> {
        let windows = std::env::var_os("WINDIR").ok_or(FontsError::Unsupported)?;
        from_folder(
            &std::path::Path::new(&windows).join("Fonts"),
            ["segoeui.ttf", "seguisb.ttf"],
            &[
                ["YuGothM.ttc", "YuGothB.ttc"],
                ["seguisym.ttf"; 2],
                ["seguiemj.ttf"; 2],
            ],
        )
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Fonts, FontsError, from_folder};

    pub(super) fn system() -> Result<Fonts, FontsError> {
        from_folder(
            std::path::Path::new("/System/Library/Fonts"),
            ["SFNS.ttf"; 2],
            &[
                // Hiragino Sans.
                ["ヒラギノ角ゴシック W3.ttc", "ヒラギノ角ゴシック W6.ttc"],
                ["SFHebrew.ttf"; 2],
                ["Apple Symbols.ttf"; 2],
                ["ZapfDingbats.ttf"; 2],
                ["Apple Color Emoji.ttc"; 2],
            ],
        )
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;

    use duydas_sys::fonts::{Face, Query, find};
    use duydas_text::font::Font;

    use super::{Fonts, FontsError, at_weight, load};
    use crate::text::Weight;

    /// The desktop's font for its UI, or its usual one without serifs.
    const FAMILIES: &[&str] = &["system-ui", "sans-serif"];
    /// What the UI font must have, so that Turkish is in one font: some fonts lack these.
    const UI: &str = "aAçÇğĞıİöÖşŞüÜ";
    const JAPANESE: &str = "あア漢";
    /// What some UI fonts lack, each with a font of its own if need be: Cyrillic, Greek, Hebrew
    /// and symbols.
    const OTHERS: &str = "яωא→✓★●♪☺";

    pub(super) fn system() -> Result<Fonts, FontsError> {
        let mut finder = Finder::default();
        let ui = finder
            .pair(UI, None)
            .or_else(|| finder.pair("aA", None))
            .ok_or(FontsError::Missing)?;
        let (mut regular, mut semibold) = (vec![ui.0], vec![ui.1]);
        // Kanji look as they do in Japanese, not in Chinese.
        let ui_has = |c| has(&regular[0], c) && has(&semibold[0], c);
        if !JAPANESE.chars().all(ui_has)
            && let Some((font, heavy)) = finder.pair(JAPANESE, Some("ja"))
        {
            regular.push(font);
            semibold.push(heavy);
        }
        for c in OTHERS.chars() {
            let covered = |fonts: &[Font]| fonts.iter().any(|font| has(font, c));
            if covered(&regular) && covered(&semibold) {
                continue;
            }
            let character = c.to_string();
            if let Some((font, _)) = finder.font(FAMILIES, &character, None, Weight::Regular) {
                regular.push(font.clone());
                semibold.push(font);
            }
        }
        if let Some(font) = finder.emoji() {
            regular.push(font.clone());
            semibold.push(font);
        }
        Ok(Fonts::new(regular, semibold))
    }

    fn has(font: &Font, c: char) -> bool {
        font.glyph_index(c).is_some()
    }

    /// Finds fonts, loading each once.
    #[derive(Default)]
    struct Finder {
        loaded: HashMap<Face, Option<Font>>,
    }

    impl Finder {
        /// Fonts with these characters for regular and semibold text, of one family.
        fn pair(&mut self, covers: &str, language: Option<&str>) -> Option<(Font, Font)> {
            let (regular, family) = self.font(FAMILIES, covers, language, Weight::Regular)?;
            let semibold = self
                .font(&[&family], covers, language, Weight::Semibold)
                .filter(|(_, other)| *other == family)
                .map_or_else(|| regular.clone(), |(font, _)| font);
            Some((regular, semibold))
        }

        /// The user's font for emoji, if it has colors in a way that is known here.
        fn emoji(&mut self) -> Option<Font> {
            let faces = find(&Query {
                families: &["emoji"],
                semibold: false,
                language: None,
                covers: "👍",
                colored: true,
            });
            let mut fonts = faces
                .into_iter()
                .filter_map(|face| load(&face.path, face.index).ok());
            fonts.find(Font::is_colored)
        }

        /// The best font with these characters, and its family.
        fn font(
            &mut self,
            families: &[&str],
            covers: &str,
            language: Option<&str>,
            weight: Weight,
        ) -> Option<(Font, String)> {
            let faces = find(&Query {
                families,
                semibold: weight == Weight::Semibold,
                language,
                covers,
                colored: false,
            });
            faces.into_iter().find_map(|face| {
                let family = face.family.clone();
                let font = self
                    .loaded
                    .entry(face)
                    .or_insert_with_key(|face| load(&face.path, face.index).ok())
                    .as_ref()?;
                covers
                    .chars()
                    .all(|c| has(font, c))
                    .then(|| (at_weight(font, weight), family))
            })
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Fonts, FontsError};

    pub(super) fn system() -> Result<Fonts, FontsError> {
        Err(FontsError::Unsupported)
    }
}

impl fmt::Debug for Fonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = |fonts: &[Font]| -> Vec<String> {
            fonts
                .iter()
                .map(|font| {
                    font.full_name()
                        .unwrap_or_else(|| format!("font {:x}", font.id()))
                })
                .collect()
        };
        f.debug_struct("Fonts")
            .field("regular", &names(&self.regular))
            .field("semibold", &names(&self.semibold))
            .finish()
    }
}

/// Why fonts could not be loaded.
#[derive(Debug)]
#[non_exhaustive]
pub enum FontsError {
    /// The fonts of this system are not known.
    Unsupported,
    /// fontconfig is not installed, or knows no font that can be used.
    Missing,
    /// A font file could not be read.
    Io(String, std::io::Error),
    /// A font file could not be parsed.
    Parse(String, FontError),
}

impl fmt::Display for FontsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("no system fonts on this platform"),
            Self::Missing => f.write_str("no usable font found with fontconfig"),
            Self::Io(path, error) => write!(f, "cannot read {path}: {error}"),
            Self::Parse(name, error) => write!(f, "cannot parse {name}: {error:?}"),
        }
    }
}

impl std::error::Error for FontsError {}
