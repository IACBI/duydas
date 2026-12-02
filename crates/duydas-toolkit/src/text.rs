//! Fonts, shaped-text caches and glyph drawing.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use duydas_render::{Color, Mask, Scene};
use duydas_text::font::{Font, FontError};
use duydas_text::glyph_cache::GlyphCache;
use duydas_text::layout::{Align, Layout, LineHeight, ShapedText, TextOptions};
use duydas_text::shaping::Language;

use crate::geometry::Size;

/// How heavy text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Weight {
    /// Body text.
    #[default]
    Regular,
    /// Headings and emphasis.
    Semibold,
}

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

    /// The system's UI fonts: Segoe UI (Semibold for headings), then Yu Gothic for Japanese and
    /// Segoe UI Symbol, from the Windows font folder. Until the app bundles its fonts, other
    /// systems have none.
    ///
    /// # Errors
    /// When Segoe UI cannot be read or parsed, or on systems other than Windows.
    pub fn system() -> Result<Self, FontsError> {
        let Some(windows) = std::env::var_os("WINDIR") else {
            return Err(FontsError::Unsupported);
        };
        let dir = std::path::Path::new(&windows).join("Fonts");
        let load = |name: &str, index: u32| -> Result<Font, FontsError> {
            let path = dir.join(name);
            let data: Arc<[u8]> = std::fs::read(&path)
                .map_err(|error| FontsError::Io(path.display().to_string(), error))?
                .into();
            Font::from_data(data, index).map_err(|error| FontsError::Parse(name.to_owned(), error))
        };
        let regular = load("segoeui.ttf", 0)?;
        // The fallbacks are optional: a missing one costs coverage, not the app. Both weights
        // share them, so each is read once (Yu Gothic is about 14 MB).
        let fallbacks: Vec<Font> = [("YuGothM.ttc", 0), ("seguisym.ttf", 0)]
            .into_iter()
            .filter_map(|(name, index)| load(name, index).ok())
            .collect();
        let semibold = load("seguisb.ttf", 0).unwrap_or_else(|_| regular.clone());
        let list = |first: Font| {
            let mut list = vec![first];
            list.extend(fallbacks.iter().cloned());
            list
        };
        Ok(Self::new(list(regular), list(semibold)))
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
    /// The system has no font backend yet.
    Unsupported,
    /// A font file could not be read.
    Io(String, std::io::Error),
    /// A font file could not be parsed.
    Parse(String, FontError),
}

impl fmt::Display for FontsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("no system fonts on this platform yet"),
            Self::Io(path, error) => write!(f, "cannot read {path}: {error}"),
            Self::Parse(name, error) => write!(f, "cannot parse {name}: {error:?}"),
        }
    }
}

impl std::error::Error for FontsError {}

/// How text looks, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    /// Font size in logical pixels per em.
    pub size: f32,
    /// Weight.
    pub weight: Weight,
    /// Line height; an absolute height is in logical pixels.
    pub line_height: LineHeight,
    /// Where lines sit across the width.
    pub align: Align,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: 15.0,
            weight: Weight::Regular,
            // Room for Japanese glyphs, which fill the em box.
            line_height: LineHeight::Relative(1.5),
            align: Align::Start,
        }
    }
}

/// Text shaped and laid out for the display: its metrics are in physical pixels.
#[derive(Debug)]
pub struct Paragraph {
    layout: Layout,
    shaped: Arc<ShapedText>,
    weight: Weight,
    size: f32,
    scale: f32,
    width: Option<f32>,
}

impl Paragraph {
    /// The lines and glyphs, in physical pixels from the paragraph's top-left corner.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The shaped text, for editing.
    pub fn shaped(&self) -> &ShapedText {
        &self.shaped
    }

    /// Physical pixels per logical pixel when it was laid out.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The width lines were broken at, in physical pixels.
    pub fn width(&self) -> Option<f32> {
        self.width
    }

    /// The size of the content in logical pixels: the widest line by the lines' height.
    pub fn size(&self) -> Size {
        Size::new(
            self.layout.width() / self.scale,
            self.layout.height() / self.scale,
        )
    }
}

/// Text cache counters, for tests and benchmarks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextStats {
    /// Texts shaped.
    pub shaped: u64,
    /// Shaped texts laid out.
    pub laid_out: u64,
    /// Lookups answered from the caches.
    pub hits: u64,
}

/// Entries kept beyond the last two passes, per cache.
const CACHE_ENTRIES: usize = 2048;

/// Shapes, lays out and draws text, caching each step. Shaping does not depend on the width, so
/// a resize only lays the cached shapes out again.
pub(crate) struct TextSystem {
    fonts: Fonts,
    language: Language,
    shaped: HashMap<u64, ShapedEntry>,
    laid: HashMap<u64, LaidEntry>,
    glyphs: GlyphCache<Option<Arc<Mask>>>,
    pass: u64,
    stats: TextStats,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShapeParams {
    weight: Weight,
    size: u32,
    line_height: (u8, u32),
    language: Language,
}

struct ShapedEntry {
    text: Box<str>,
    params: ShapeParams,
    value: Arc<ShapedText>,
    pass: u64,
}

struct LaidEntry {
    shaped: Arc<ShapedText>,
    width: Option<u32>,
    align: Align,
    scale: u32,
    value: Arc<Paragraph>,
    pass: u64,
}

impl fmt::Debug for TextSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextSystem")
            .field("fonts", &self.fonts)
            .field("shaped", &self.shaped.len())
            .field("laid", &self.laid.len())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl TextSystem {
    pub(crate) fn new(fonts: Fonts) -> Self {
        Self {
            fonts,
            language: Language::default(),
            shaped: HashMap::new(),
            laid: HashMap::new(),
            glyphs: GlyphCache::default(),
            pass: 0,
            stats: TextStats::default(),
        }
    }

    pub(crate) fn set_language(&mut self, language: Language) {
        self.language = language;
    }

    pub(crate) fn stats(&self) -> TextStats {
        self.stats
    }

    pub(crate) fn begin_pass(&mut self) {
        self.pass += 1;
    }

    /// Drops entries the last two passes did not use once a cache holds too many.
    pub(crate) fn end_pass(&mut self) {
        let keep = self.pass.saturating_sub(1);
        if self.shaped.len() > CACHE_ENTRIES {
            self.shaped.retain(|_, e| e.pass >= keep);
        }
        if self.laid.len() > CACHE_ENTRIES {
            self.laid.retain(|_, e| e.pass >= keep);
        }
    }

    /// `text` in `style` at `scale`, with lines broken at `width` physical pixels.
    pub(crate) fn paragraph(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale: f32,
        width: Option<f32>,
    ) -> Arc<Paragraph> {
        let size = style.size * scale;
        let line_height = match style.line_height {
            LineHeight::Absolute(v) => LineHeight::Absolute(v * scale),
            other => other,
        };
        let params = ShapeParams {
            weight: style.weight,
            size: size.to_bits(),
            line_height: match line_height {
                LineHeight::Normal => (0, 0),
                LineHeight::Relative(v) => (1, v.to_bits()),
                LineHeight::Absolute(v) => (2, v.to_bits()),
            },
            language: self.language,
        };
        let shape_key = hash(&(text, params));
        let pass = self.pass;
        let shaped = match self.shaped.get_mut(&shape_key) {
            Some(entry) if *entry.text == *text && entry.params == params => {
                entry.pass = pass;
                self.stats.hits += 1;
                Arc::clone(&entry.value)
            }
            _ => {
                let fonts: Vec<&Font> = self.fonts.get(style.weight).iter().collect();
                let options = TextOptions {
                    size,
                    language: self.language,
                    line_height,
                    ..TextOptions::default()
                };
                let value = Arc::new(ShapedText::new(text, &fonts, &options));
                self.stats.shaped += 1;
                self.shaped.insert(
                    shape_key,
                    ShapedEntry {
                        text: text.into(),
                        params,
                        value: Arc::clone(&value),
                        pass,
                    },
                );
                value
            }
        };
        let width_bits = width.map(f32::to_bits);
        // The scale is part of the key: the same physical text at another scale has other
        // logical metrics.
        let scale_bits = scale.to_bits();
        let layout_key = hash(&(shape_key, width_bits, style.align, scale_bits));
        match self.laid.get_mut(&layout_key) {
            Some(entry)
                if Arc::ptr_eq(&entry.shaped, &shaped)
                    && entry.width == width_bits
                    && entry.align == style.align
                    && entry.scale == scale_bits =>
            {
                entry.pass = pass;
                self.stats.hits += 1;
                Arc::clone(&entry.value)
            }
            _ => {
                let value = Arc::new(Paragraph {
                    layout: shaped.layout(width, style.align),
                    shaped: Arc::clone(&shaped),
                    weight: style.weight,
                    size,
                    scale,
                    width,
                });
                self.stats.laid_out += 1;
                self.laid.insert(
                    layout_key,
                    LaidEntry {
                        shaped,
                        width: width_bits,
                        align: style.align,
                        scale: scale_bits,
                        value: Arc::clone(&value),
                        pass,
                    },
                );
                value
            }
        }
    }

    /// Draws a paragraph with its top-left corner at (`x`, `y`) physical pixels. Glyph masks
    /// come from the glyph cache, so the same glyph keeps the same mask from frame to frame and
    /// the renderer sees nothing new.
    pub(crate) fn draw(
        &mut self,
        scene: &mut Scene,
        paragraph: &Paragraph,
        x: f32,
        y: i32,
        color: Color,
    ) {
        let fonts = self.fonts.get(paragraph.weight);
        for glyph in paragraph.layout.glyphs() {
            let Some(font) = fonts.get(glyph.font) else {
                continue;
            };
            let placed = self.glyphs.get(
                font,
                glyph.glyph,
                paragraph.size,
                x + glyph.x,
                y as f32 + glyph.y,
                |image| Mask::new(image.width, image.height, image.data).map(Arc::new),
            );
            if let Some(placed) = placed
                && let Some(mask) = &placed.image
            {
                scene.draw_mask(mask, placed.x, placed.y, color);
            }
        }
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}
