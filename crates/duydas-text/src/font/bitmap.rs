//! Glyphs that are PNG files in the font, as emoji are on macOS (`sbix`) and on many Linux systems
//! (`CBDT` with `CBLC`).

use super::reader::{Reader, Span, i16_at, u8_at, u16_at, u32_at};
use super::{Font, GlyphId, Outlines};

#[cfg(test)]
mod tests;

/// A glyph that is a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphPicture<'a> {
    /// A PNG file. Nothing in it was looked at but its height.
    pub png: &'a [u8],
    /// How far the left edge is to the right of the pen, in ems.
    pub left: f32,
    /// How far the top edge is above the baseline, in ems.
    pub top: f32,
    /// Whether its left and right are to be exchanged, without moving its edges.
    pub is_mirrored: bool,
    /// How many of its pixels an em has.
    pub pixels_per_em: u16,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Pictures {
    Sbix(Span),
    Cbdt { places: Span, data: Span },
}

/// A glyph in `sbix` can say that it looks as another one or as its mirror image, and that one can say
/// so too. This is how many glyphs are asked at most.
const MOST_DUPES: usize = 4;

/// How many entries of lists in `CBLC` are looked at to find one glyph. All sizes can share one long
/// list, and each of them would be a reason to go through it again.
const MOST_ENTRIES: usize = 1 << 18;

impl Font {
    /// The picture of a glyph, if it is one: of those in several sizes the smallest that has at
    /// least `size` pixels per em, or else the largest.
    pub fn picture(&self, glyph: GlyphId, size: f32) -> Option<GlyphPicture<'_>> {
        if glyph.0 >= self.num_glyphs {
            return None;
        }
        match self.pictures? {
            Pictures::Sbix(table) => self.sbix(table.of(&self.data), glyph, size),
            Pictures::Cbdt { places, data } => {
                cbdt(places.of(&self.data), data.of(&self.data), glyph.0, size)
            }
        }
    }

    fn sbix<'a>(&self, table: &'a [u8], glyph: GlyphId, size: f32) -> Option<GlyphPicture<'a>> {
        let count = u32_at(table, 4)? as usize;
        let strikes = (0..count).map_while(|at| {
            let strike = table.get(u32_at(table, 8 + 4 * at)? as usize..)?;
            Some((u16_at(strike, 0)?, strike))
        });
        best(strikes, size, |pixels_per_em, strike| {
            let ([x, y], png, is_mirrored) = in_strike(strike, self.num_glyphs, glyph.0)?;
            let em = f32::from(pixels_per_em);
            let (left, bottom) = self.corner(glyph);
            let height = u32_at(png, 20)? as f32;
            Some(GlyphPicture {
                png,
                left: left + f32::from(x) / em,
                top: bottom + (f32::from(y) + height) / em,
                is_mirrored,
                pixels_per_em,
            })
        })
    }

    /// Where pictures in `sbix` begin, in ems: at the lower left corner of the glyph's outline, if
    /// it has one too.
    fn corner(&self, glyph: GlyphId) -> (f32, f32) {
        let corner = || {
            let Outlines::Glyf(glyf) = &self.outlines else {
                return None;
            };
            let header = glyf.bytes(&self.data, glyph.0).ok()?;
            let has_contours = i16_at(header, 0)? != 0;
            let corner = (i16_at(header, 2)?, i16_at(header, 4)?);
            has_contours.then_some(corner)
        };
        let (x, y) = corner().unwrap_or_default();
        let em = f32::from(self.metrics.units_per_em);
        (f32::from(x) / em, f32::from(y) / em)
    }
}

/// What `find` finds in the strike that fits best of those that have the glyph.
fn best<S, T>(
    strikes: impl Iterator<Item = (u16, S)>,
    size: f32,
    mut find: impl FnMut(u16, S) -> Option<T>,
) -> Option<T> {
    // Those that are large enough come first, and then the smaller they are the better.
    let rank = |pixels: u16| {
        let is_small = f32::from(pixels) < size;
        (is_small, if is_small { u16::MAX - pixels } else { pixels })
    };
    let mut best = None;
    for (pixels, strike) in strikes.filter(|(pixels, _)| *pixels > 0) {
        if best
            .as_ref()
            .is_some_and(|(least, _)| *least <= rank(pixels))
        {
            continue;
        }
        if let Some(found) = find(pixels, strike) {
            best = Some((rank(pixels), found));
        }
    }
    best.map(|(_, found)| found)
}

/// The place of the left and of the lower edge, in pixels, the PNG file, and whether it is mirrored.
fn in_strike(strike: &[u8], num_glyphs: u16, mut glyph: u16) -> Option<([i16; 2], &[u8], bool)> {
    let mut is_mirrored = false;
    for _ in 0..MOST_DUPES {
        // Pictures follow the list of places.
        if glyph >= num_glyphs {
            return None;
        }
        let at = 4 + 4 * usize::from(glyph);
        let (start, end) = (u32_at(strike, at)?, u32_at(strike, at + 4)?);
        let record = strike.get(start as usize..end as usize)?;
        let data = record.get(8..)?;
        match &record[4..8] {
            b"png " => {
                let place = [i16_at(record, 0)?, i16_at(record, 2)?];
                return Some((place, data, is_mirrored));
            }
            b"dupe" => {}
            // Not in the specification, but in Apple's font for emoji.
            b"flip" => is_mirrored = !is_mirrored,
            _ => return None,
        }
        glyph = u16_at(data, 0)?;
    }
    None
}

/// The first entry of a list that is the right one, unless too many were looked at before.
fn first<T>(
    list: impl Iterator<Item = T>,
    left: &mut usize,
    is_it: impl Fn(&T) -> bool,
) -> Option<T> {
    list.take(*left).find(|entry| {
        *left -= 1;
        is_it(entry)
    })
}

fn cbdt<'a>(places: &[u8], data: &'a [u8], glyph: u16, size: f32) -> Option<GlyphPicture<'a>> {
    let count = u32_at(places, 4)? as usize;
    let strikes = (0..count).map_while(|at| {
        let strike = Reader::at(places, 48 * at + 8)?.bytes(48)?;
        Some((u16::from(u8_at(strike, 45)?), strike))
    });
    let mut left = MOST_ENTRIES;
    best(strikes, size, |pixels_per_em, strike| {
        let list = places.get(u32_at(strike, 0)? as usize..)?;
        let count = u32_at(strike, 8)? as usize;
        let records = (0..count).map_while(|at| Reader::at(list, 8 * at)?.bytes(8));
        let is_in = |record: &&[u8]| {
            let ends = u16_at(record, 0).zip(u16_at(record, 2));
            ends.is_some_and(|(first, last)| (first..=last).contains(&glyph))
        };
        let record = first(records, &mut left, is_in)?;
        let subtable = list.get(u32_at(record, 4)? as usize..)?;
        let place = Place::find(subtable, glyph, u16_at(record, 0)?, &mut left)?;
        let ([_, _, x, y], png) = place.read(data)?;
        let em = f32::from(pixels_per_em);
        Some(GlyphPicture {
            png,
            left: f32::from(x.cast_signed()) / em,
            top: f32::from(y.cast_signed()) / em,
            is_mirrored: false,
            pixels_per_em,
        })
    })
}

/// Where in `CBDT` a glyph is.
struct Place {
    start: usize,
    length: usize,
    format: u16,
    /// The height, the width, and how far right and up the picture is, if they are not there.
    metrics: Option<[u8; 4]>,
}

impl Place {
    /// Of a glyph in a part of `CBLC` that begins with the glyph `start`.
    fn find(subtable: &[u8], glyph: u16, start: u16, left: &mut usize) -> Option<Self> {
        let at = usize::from(glyph - start);
        let mut header = Reader::new(subtable);
        let (kind, format, start) = (header.u16()?, header.u16()?, header.u32()? as usize);
        // All glyphs have the same size and metrics.
        let same = |at: usize| {
            let length = u32_at(subtable, 8)? as usize;
            let metrics = Reader::at(subtable, 12)?.bytes(4)?.try_into().ok()?;
            Some((at.checked_mul(length)?, length, Some(metrics)))
        };
        let between = |start: usize, end: usize| Some((start, end.checked_sub(start)?, None));
        let mut listed = |glyphs: &mut dyn Iterator<Item = u16>| {
            let found = first(glyphs.enumerate(), left, |(_, other)| *other == glyph);
            found.map(|(at, _)| at)
        };
        let (offset, length, metrics) = match kind {
            1 => between(
                u32_at(subtable, 8 + 4 * at)? as usize,
                u32_at(subtable, 12 + 4 * at)? as usize,
            )?,
            2 => same(at)?,
            3 => between(
                u16_at(subtable, 8 + 2 * at)?.into(),
                u16_at(subtable, 10 + 2 * at)?.into(),
            )?,
            4 => {
                let count = u32_at(subtable, 8)? as usize;
                let mut glyphs = (0..count).map_while(|at| u16_at(subtable, 12 + 4 * at));
                let at = listed(&mut glyphs)?;
                between(
                    u16_at(subtable, 14 + 4 * at)?.into(),
                    u16_at(subtable, 18 + 4 * at)?.into(),
                )?
            }
            5 => {
                let count = u32_at(subtable, 20)? as usize;
                let mut glyphs = (0..count).map_while(|at| u16_at(subtable, 24 + 2 * at));
                same(listed(&mut glyphs)?)?
            }
            _ => return None,
        };
        Some(Self {
            start: start.checked_add(offset)?,
            length,
            format,
            metrics,
        })
    }

    fn read(self, data: &[u8]) -> Option<([u8; 4], &[u8])> {
        let mut record = Reader::new(Reader::at(data, self.start)?.bytes(self.length)?);
        let mut own = |more| {
            let metrics = record.bytes(4)?.try_into().ok()?;
            record.skip(more)?;
            Some(metrics)
        };
        let metrics = match self.format {
            17 => own(1)?,
            18 => own(4)?,
            19 => self.metrics?,
            // Without colors, or not a PNG file.
            _ => return None,
        };
        let length = record.u32()? as usize;
        Some((metrics, record.bytes(length)?))
    }
}
