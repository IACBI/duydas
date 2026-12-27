//! Glyphs in several colors and those that are pictures. Each is made a picture of the right size
//! once, and then drawn as such.

use std::collections::HashMap;
use std::sync::Arc;

use duydas_image::png;
use duydas_render::{Color, Image};
use duydas_text::font::{Font, GlyphId, GlyphImage, GlyphPicture, Rasterizer};

#[cfg(test)]
mod tests;

/// Once the pictures take more bytes than this, those that were not drawn of late are dropped.
const MOST_BYTES: usize = 8 << 20;
/// What a glyph may take, so that a strange font cannot ask for any amount of it.
const MOST_PIXELS: u32 = 1 << 22;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    font: u64,
    glyph: GlyphId,
    size: u32,
    /// Of the text around it, which parts of it may have. A picture has only the last one, alpha,
    /// so that it is not decoded for each color.
    color: [u8; 4],
}

/// Where the picture's top left corner is, from the pixel that the pen is at.
#[derive(Clone)]
pub(crate) struct Placed {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) image: Arc<Image>,
}

/// What there is to draw.
#[derive(Clone)]
pub(crate) enum Look {
    /// It has no colors of its own, and is drawn as any other glyph.
    Plain,
    /// `None` if there is nothing to see.
    Picture(Option<Placed>),
}

struct Entry {
    look: Look,
    pass: u64,
}

/// Emoji may have a hundred parts. As a picture, each costs as much as a letter does.
#[derive(Default)]
pub(crate) struct Emoji {
    rasterizer: Rasterizer,
    entries: HashMap<Key, Entry>,
    bytes: usize,
}

impl Emoji {
    /// How a glyph of a font with colors looks in text of this size and color.
    pub(crate) fn get(
        &mut self,
        (font, glyph): (&Font, GlyphId),
        size: f32,
        color: Color,
        pass: u64,
    ) -> Look {
        let has_layers = font.color_layers(glyph).is_some();
        let [red, green, blue] =
            [color.r, color.g, color.b].map(|c| if has_layers { c } else { 0 });
        let key = Key {
            font: font.id(),
            glyph,
            size: size.to_bits(),
            color: [red, green, blue, color.a],
        };
        let entry = self.entries.entry(key).or_insert_with(|| {
            let look = look((font, glyph), size, color, &mut self.rasterizer);
            self.bytes += bytes(&look);
            Entry { look, pass }
        });
        entry.pass = pass;
        entry.look.clone()
    }

    /// How many pictures there are.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.entries.len()
    }

    /// Drops what neither this pass nor the one before it drew, if there is too much.
    pub(crate) fn end_pass(&mut self, pass: u64) {
        if self.bytes > MOST_BYTES {
            self.entries.retain(|_, entry| entry.pass + 1 >= pass);
            let left = self.entries.values();
            self.bytes = left.map(|entry| bytes(&entry.look)).sum();
        }
    }
}

/// With something for the entry itself, as there may be many that show nothing.
fn bytes(look: &Look) -> usize {
    let pixels = match look {
        Look::Picture(Some(placed)) => placed.image.pixels().len(),
        _ => 0,
    };
    64 + pixels * 4
}

fn look(
    (font, glyph): (&Font, GlyphId),
    size: f32,
    color: Color,
    rasterizer: &mut Rasterizer,
) -> Look {
    if let Some(layers) = font.color_layers(glyph) {
        let parts = layers.filter_map(|layer| {
            // A part that cannot be drawn is left out.
            let drawn = rasterizer.rasterize(font, layer.glyph, size, 0.0, 0.0);
            Some((drawn.ok()??, layer.color))
        });
        return Look::Picture(stacked(&parts.collect::<Vec<_>>(), color));
    }
    match font.picture(glyph, size) {
        Some(picture) => Look::Picture(scaled(&picture, size, color.a)),
        None => Look::Plain,
    }
}

/// The font's picture in the size of the text.
fn scaled(picture: &GlyphPicture<'_>, size: f32, alpha: u8) -> Option<Placed> {
    let decoded = png::decode(picture.png, MOST_PIXELS).ok()?;
    let (width, height) = (decoded.width, decoded.height);
    let image = Image::from_rgba8(width, height, &decoded.rgba)?;
    let times_size = size / f32::from(picture.pixels_per_em);
    let [width, height] = [width, height].map(|side| (side as f32 * times_size).round().max(1.0));
    if width * height > MOST_PIXELS as f32 {
        return None;
    }
    let (width, height) = (width as u32, height as u32);
    let mut image = image.resized(width, height)?;
    if picture.is_mirrored {
        let mut pixels = image.pixels().to_vec();
        for row in pixels.chunks_exact_mut(width as usize) {
            row.reverse();
        }
        image = Image::from_premultiplied(width, height, pixels)?;
    }
    if alpha < 255 {
        let faint = |pixel: &u32| u32::from_be_bytes(pixel.to_be_bytes().map(|c| times(c, alpha)));
        let pixels = image.pixels().iter().map(faint).collect();
        image = Image::from_premultiplied(width, height, pixels)?;
    }
    Some(Placed {
        left: (picture.left * size).round() as i32,
        top: -(picture.top * size).round() as i32,
        image: Arc::new(image),
    })
}

/// Puts the parts on each other. Text that is partly transparent makes the whole so, and not each
/// part, as what is behind another part would be seen through it.
fn stacked(parts: &[(GlyphImage, Option<[u8; 4]>)], text: Color) -> Option<Placed> {
    let (first, _) = parts.first()?;
    let (mut left, mut top) = (first.left, first.top);
    let (mut right, mut bottom) = (i64::MIN, i64::MIN);
    for (part, _) in parts {
        left = left.min(part.left);
        top = top.min(part.top);
        right = right.max(i64::from(part.left) + i64::from(part.width));
        bottom = bottom.max(i64::from(part.top) + i64::from(part.height));
    }
    let width = u32::try_from(right - i64::from(left)).ok()?;
    let height = u32::try_from(bottom - i64::from(top)).ok()?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > u64::from(MOST_PIXELS) {
        return None;
    }
    // Red, green, blue and alpha, multiplied by it.
    let mut all = vec![[0_u8; 4]; pixels as usize];
    for (part, color) in parts {
        let [red, green, blue, alpha] = color.unwrap_or([text.r, text.g, text.b, 255]);
        // Both are at least 0, as `left` and `top` are the least of all.
        let (x, y) = ((part.left - left) as usize, (part.top - top) as usize);
        let from = part.data.chunks_exact(part.width.max(1) as usize);
        let to = all.chunks_exact_mut(width.max(1) as usize).skip(y);
        for (from, to) in from.zip(to) {
            for (covered, pixel) in from.iter().zip(&mut to[x..]) {
                let alpha = times(*covered, alpha);
                for (channel, value) in pixel.iter_mut().zip([red, green, blue, 255]) {
                    // The sum of both is at most 255, up to rounding.
                    *channel = times(value, alpha).saturating_add(times(*channel, 255 - alpha));
                }
            }
        }
    }
    let pixels = all.iter().map(|pixel| {
        let [red, green, blue, alpha] = pixel.map(|channel| times(channel, text.a));
        u32::from_be_bytes([alpha, red, green, blue])
    });
    let image = Image::from_premultiplied(width, height, pixels.collect())?;
    let image = Arc::new(image);
    Some(Placed { left, top, image })
}

/// Both are parts of 255.
fn times(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}
