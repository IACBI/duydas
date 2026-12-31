//! Shaped-text caches and glyph drawing.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use duydas_render::{Color, Mask, Radii, Rect, Scene};
use duydas_text::font::Font;
use duydas_text::glyph_cache::GlyphCache;
use duydas_text::layout::{Align, Layout, LineHeight, ShapedText, TextOptions};
use duydas_text::shaping::Language;

use crate::drawing::Drawings;
use crate::emoji::{Emoji, Look};
use crate::fonts::Fonts;
use crate::geometry::Size;

#[cfg(test)]
mod tests;

/// How heavy text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Weight {
    /// Body text.
    #[default]
    Regular,
    /// Headings and emphasis.
    Semibold,
}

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

/// Bytes of text kept beyond the last two passes, per cache. A character takes about 150 bytes in
/// the two together, and each key typed into a draft makes another entry with all of it.
const CACHE_TEXT: usize = 128 * 1024;

/// Shapes, lays out and draws text, caching each step. Shaping does not depend on the width, so
/// a resize only lays the cached shapes out again.
pub(crate) struct TextSystem {
    fonts: Fonts,
    language: Language,
    shaped: HashMap<u64, ShapedEntry>,
    laid: HashMap<u64, LaidEntry>,
    glyphs: GlyphCache<Option<Arc<Mask>>>,
    emoji: Emoji,
    pub(crate) drawings: Drawings,
    pub(crate) pass: u64,
    stats: TextStats,
    /// Whether any entry is a secret.
    has_secrets: bool,
    /// Whether there is a new entry since the caches were last looked through.
    has_new: bool,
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
    is_secret: bool,
}

struct LaidEntry {
    shaped: Arc<ShapedText>,
    width: Option<u32>,
    align: Align,
    scale: u32,
    value: Arc<Paragraph>,
    pass: u64,
    is_secret: bool,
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
            emoji: Emoji::default(),
            drawings: Drawings::default(),
            pass: 0,
            stats: TextStats::default(),
            has_secrets: false,
            has_new: false,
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

    /// Drops entries the last two passes did not use once a cache holds too many, and secrets
    /// that this one did not use.
    pub(crate) fn end_pass(&mut self) {
        self.emoji.end_pass(self.pass);
        self.drawings.end_pass(self.pass);
        if self.has_secrets {
            let pass = self.pass;
            self.shaped.retain(|_, e| !e.is_secret || e.pass == pass);
            self.laid.retain(|_, e| !e.is_secret || e.pass == pass);
            self.has_secrets = self.shaped.values().any(|e| e.is_secret);
        }
        if !std::mem::take(&mut self.has_new) {
            return;
        }
        let keep = self.pass.saturating_sub(1);
        let text: usize = self.shaped.values().map(|e| e.text.len()).sum();
        if self.shaped.len() > CACHE_ENTRIES || text > CACHE_TEXT {
            self.shaped.retain(|_, e| e.pass >= keep);
        }
        let laid: usize = self.laid.values().map(|e| e.shaped.text().len()).sum();
        if self.laid.len() > CACHE_ENTRIES || laid > CACHE_TEXT {
            self.laid.retain(|_, e| e.pass >= keep);
        }
        // What was in use now may be what is too much, and goes once it is not.
        self.has_new = text.max(laid) > CACHE_TEXT;
    }

    /// `text` in `style` at `scale`, with lines broken at `width` physical pixels.
    pub(crate) fn paragraph(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale: f32,
        width: Option<f32>,
    ) -> Arc<Paragraph> {
        self.cached(text, style, scale, width, false)
    }

    /// `text` in `style` at `scale`, which is dropped after the first pass that does not ask for
    /// it. Its memory is not wiped.
    pub(crate) fn secret_paragraph(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale: f32,
        width: Option<f32>,
    ) -> Arc<Paragraph> {
        self.has_secrets = true;
        self.cached(text, style, scale, width, true)
    }

    fn cached(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale: f32,
        width: Option<f32>,
        is_secret: bool,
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
                entry.is_secret |= is_secret;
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
                        is_secret,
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
                entry.is_secret |= is_secret;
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
                self.has_new = true;
                self.laid.insert(
                    layout_key,
                    LaidEntry {
                        shaped,
                        width: width_bits,
                        align: style.align,
                        scale: scale_bits,
                        value: Arc::clone(&value),
                        pass,
                        is_secret,
                    },
                );
                value
            }
        }
    }

    /// Whether the caches have this text.
    #[cfg(test)]
    pub(crate) fn has(&self, text: &str) -> bool {
        self.shaped.values().any(|e| *e.text == *text)
            || self.laid.values().any(|e| e.shaped.text() == text)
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
            let (size, x, y) = (paragraph.size, x + glyph.x, y as f32 + glyph.y);
            if font.is_colored()
                && let Look::Picture(placed) =
                    self.emoji.get((font, glyph.glyph), size, color, self.pass)
            {
                if let Some(placed) = placed {
                    let left = x.round() + placed.left as f32;
                    let top = y.round() + placed.top as f32;
                    let (width, height) = (placed.image.width(), placed.image.height());
                    let place = Rect::new(left, top, width as f32, height as f32);
                    scene.draw_image(&placed.image, place, Radii::ZERO);
                }
                continue;
            }
            let placed = self.glyphs.get(font, glyph.glyph, size, x, y, |image| {
                Mask::new(image.width, image.height, image.data).map(Arc::new)
            });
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
