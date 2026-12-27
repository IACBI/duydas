//! PNG (Portable Network Graphics, third edition).
//!
//! All kinds of pixels are decoded, also interlaced ones, to 8 bits a channel. The colors are taken
//! as sRGB: what a file says about its gamma or color profile is passed over. Of an animated PNG
//! there is the picture that programs without animation show.

use std::iter::repeat_n;

use crate::inflate;
use crate::{Error, Picture};

#[cfg(test)]
mod tests;

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// The passes of an interlaced picture: the first pixel, and how far the next ones are, each across
/// and down.
const PASSES: [[u32; 4]; 7] = [
    [0, 0, 8, 8],
    [4, 0, 8, 8],
    [0, 4, 4, 8],
    [2, 0, 4, 4],
    [0, 2, 2, 4],
    [1, 0, 2, 2],
    [0, 1, 1, 2],
];

/// Whether it begins as a PNG does.
#[must_use]
pub fn is_png(data: &[u8]) -> bool {
    data.starts_with(&SIGNATURE)
}

/// The width and height that it says it has, without decoding it.
///
/// # Errors
///
/// As [`decode`] for what comes first in the file.
pub fn size(data: &[u8]) -> Result<(u32, u32), Error> {
    let (header, _) = Header::read(data)?;
    Ok((header.width, header.height))
}

/// Decodes it, if it has at most `most_pixels`. The picture takes 4 bytes for each pixel. While it is
/// decoded, all of it takes at most 18 bytes for each pixel and as much as the file has.
///
/// # Errors
///
/// - [`Error::Unknown`] if it is no PNG, or needs something that is not in the standard.
/// - [`Error::TooLarge`], [`Error::CutOff`] or [`Error::Damaged`].
pub fn decode(data: &[u8], most_pixels: u32) -> Result<Picture, Error> {
    let (header, mut chunks) = Header::read(data)?;
    let pixels = u64::from(header.width) * u64::from(header.height);
    if pixels > u64::from(most_pixels) {
        return Err(Error::TooLarge);
    }
    let parts = Parts::read(&header, &mut chunks)?;
    let length = header.passes().map(|pass| pass.length(&header)).sum();
    let mut lines = inflate::zlib(&parts.packed, in_memory(length)?)?;

    let mut rgba = vec![0; in_memory(pixels * 4)?];
    let width = header.width as usize;
    let mut lines = &mut lines[..];
    let mut line = vec![0; width * 4];
    for pass in header.passes() {
        let (pass_lines, rest) = lines.split_at_mut(pass.length(&header) as usize);
        lines = rest;
        let length = header.line(pass.width) as usize + 1;
        let mut above: &[u8] = &[];
        for (y, packed) in pass_lines.chunks_exact_mut(length).enumerate() {
            let (filter, packed) = packed.split_first_mut().ok_or(Error::Damaged)?;
            unfilter(*filter, header.pixel_bytes(), packed, above)?;
            let start = (pass.top as usize + y * pass.down as usize) * width * 4;
            let whole = &mut rgba[start..start + width * 4];
            if pass.across == 1 {
                parts.expand(&header, packed, whole);
            } else {
                let line = &mut line[..pass.width as usize * 4];
                parts.expand(&header, packed, line);
                let to = whole[pass.left as usize * 4..].chunks_mut(pass.across as usize * 4);
                for (to, from) in to.zip(line.as_chunks::<4>().0) {
                    to[..4].copy_from_slice(from);
                }
            }
            above = packed;
        }
    }
    Ok(Picture {
        width: header.width,
        height: header.height,
        rgba,
    })
}

/// So many bytes, if there can be a vector of them.
fn in_memory(bytes: u64) -> Result<usize, Error> {
    let bytes = isize::try_from(bytes).map_err(|_| Error::TooLarge)?;
    Ok(bytes.unsigned_abs())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Gray,
    Rgb,
    Palette,
    GrayAlpha,
    Rgba,
}

struct Header {
    width: u32,
    height: u32,
    /// Bits of each channel, or of each number in the palette.
    depth: u8,
    kind: Kind,
    is_interlaced: bool,
}

/// Some of the pixels, which are packed as a picture of their own.
struct Pass {
    left: u32,
    top: u32,
    across: u32,
    down: u32,
    width: u32,
    height: u32,
}

impl Pass {
    /// Packed, with the byte before each line that says how it is filtered.
    fn length(&self, header: &Header) -> u64 {
        (header.line(self.width) + 1) * u64::from(self.height)
    }
}

impl Header {
    fn read(data: &[u8]) -> Result<(Self, Chunks<'_>), Error> {
        let Some(rest) = data.strip_prefix(&SIGNATURE) else {
            // An empty file, or one that was cut off right there, begins as nothing else either.
            return Err(if SIGNATURE.starts_with(data) {
                Error::CutOff
            } else {
                Error::Unknown
            });
        };
        let mut chunks = Chunks(rest);
        let chunk = chunks.next()?;
        if chunk.kind != *b"IHDR" {
            return Err(Error::Damaged);
        }
        let &[
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            h,
            depth,
            kind,
            packing,
            filter,
            interlace,
        ] = chunk.data()?
        else {
            return Err(Error::Damaged);
        };
        let (width, height) = (
            u32::from_be_bytes([a, b, c, d]),
            u32::from_be_bytes([e, f, g, h]),
        );
        let is_size = |size| (1..1 << 31).contains(&size);
        if !is_size(width) || !is_size(height) {
            return Err(Error::Damaged);
        }
        let kind = match (kind, depth) {
            (0, 1 | 2 | 4 | 8 | 16) => Kind::Gray,
            (2, 8 | 16) => Kind::Rgb,
            (3, 1 | 2 | 4 | 8) => Kind::Palette,
            (4, 8 | 16) => Kind::GrayAlpha,
            (6, 8 | 16) => Kind::Rgba,
            _ => return Err(Error::Damaged),
        };
        if packing != 0 || filter != 0 || interlace > 1 {
            return Err(Error::Unknown);
        }
        let header = Self {
            width,
            height,
            depth,
            kind,
            is_interlaced: interlace == 1,
        };
        Ok((header, chunks))
    }

    fn pixel_bits(&self) -> usize {
        let channels = match self.kind {
            Kind::Gray | Kind::Palette => 1,
            Kind::GrayAlpha => 2,
            Kind::Rgb => 3,
            Kind::Rgba => 4,
        };
        channels * usize::from(self.depth)
    }

    /// How far back the filters look. It is at least 1.
    fn pixel_bytes(&self) -> usize {
        self.pixel_bits().div_ceil(8)
    }

    /// How many bytes a line of so many pixels has.
    fn line(&self, width: u32) -> u64 {
        (u64::from(width) * self.pixel_bits() as u64).div_ceil(8)
    }

    /// Those that have any columns. Without any rows, there is nothing of them in the file either.
    fn passes(&self) -> impl Iterator<Item = Pass> {
        let passes = if self.is_interlaced {
            &PASSES[..]
        } else {
            &[[0, 0, 1, 1]]
        };
        let pass = |&[left, top, across, down]: &[u32; 4]| Pass {
            left,
            top,
            across,
            down,
            width: self.width.saturating_sub(left).div_ceil(across),
            height: self.height.saturating_sub(top).div_ceil(down),
        };
        let passes = passes.iter().map(pass);
        passes.filter(|pass| pass.width > 0)
    }
}

#[derive(Clone)]
struct Chunks<'a>(&'a [u8]);

struct Chunk<'a> {
    kind: [u8; 4],
    /// The kind and the data, which the checksum is of.
    all: &'a [u8],
    sum: u32,
}

impl<'a> Chunks<'a> {
    /// How much data of the picture there is, all of its chunks together.
    fn packed(&self) -> usize {
        let mut chunks = self.clone();
        let all = std::iter::from_fn(|| chunks.next().ok());
        let data = all.filter(|chunk| chunk.kind == *b"IDAT");
        data.map(|chunk| chunk.all.len() - 4).sum()
    }

    fn next(&mut self) -> Result<Chunk<'a>, Error> {
        let (length, rest) = self.0.split_first_chunk().ok_or(Error::CutOff)?;
        let length = u32::from_be_bytes(*length) as usize;
        let length = length.checked_add(4).ok_or(Error::Damaged)?;
        let (all, rest) = rest.split_at_checked(length).ok_or(Error::CutOff)?;
        let (sum, rest) = rest.split_first_chunk().ok_or(Error::CutOff)?;
        self.0 = rest;
        Ok(Chunk {
            kind: *all.first_chunk().ok_or(Error::CutOff)?,
            all,
            sum: u32::from_be_bytes(*sum),
        })
    }
}

impl<'a> Chunk<'a> {
    fn data(&self) -> Result<&'a [u8], Error> {
        if crc32(self.all) != self.sum {
            return Err(Error::Damaged);
        }
        Ok(&self.all[4..])
    }
}

const CRC: [[u32; 256]; 4] = {
    let mut tables = [[0; 256]; 4];
    let mut at = 0;
    while at < 256 {
        let mut value = at as u32;
        let mut bit = 0;
        while bit < 8 {
            value = value >> 1 ^ if value & 1 == 1 { 0xedb8_8320 } else { 0 };
            bit += 1;
        }
        tables[0][at] = value;
        at += 1;
    }
    let mut at = 0;
    while at < 256 * 3 {
        let before = tables[at / 256][at % 256];
        tables[at / 256 + 1][at % 256] = before >> 8 ^ tables[0][(before & 255) as usize];
        at += 1;
    }
    tables
};

fn crc32(data: &[u8]) -> u32 {
    let (words, rest) = data.as_chunks::<4>();
    let mut crc = u32::MAX;
    for word in words {
        let [a, b, c, d] = (crc ^ u32::from_le_bytes(*word)).to_le_bytes();
        crc = CRC[3][usize::from(a)]
            ^ CRC[2][usize::from(b)]
            ^ CRC[1][usize::from(c)]
            ^ CRC[0][usize::from(d)];
    }
    for byte in rest {
        crc = crc >> 8 ^ CRC[0][(crc as u8 ^ byte) as usize];
    }
    !crc
}

/// What the file has besides its header.
struct Parts {
    packed: Vec<u8>,
    /// All numbers have a color. Those that the file has none for are black.
    palette: [[u8; 4]; 256],
    /// The gray or the color, not brought to 8 bits, that is transparent.
    clear: Option<[u16; 3]>,
}

impl Parts {
    fn read(header: &Header, chunks: &mut Chunks<'_>) -> Result<Self, Error> {
        let mut packed = Vec::with_capacity(chunks.packed());
        let mut palette = [[0, 0, 0, 255]; 256];
        let (mut colors, mut clear) = (0, None);
        // The data may be in several chunks, but nothing else comes between them.
        let (mut has_data, mut is_over) = (false, false);
        loop {
            let chunk = chunks.next()?;
            is_over |= has_data && chunk.kind != *b"IDAT";
            match &chunk.kind {
                b"IDAT" if is_over => return Err(Error::Damaged),
                b"IDAT" => {
                    if header.kind == Kind::Palette && colors == 0 {
                        return Err(Error::Damaged);
                    }
                    packed.extend_from_slice(chunk.data()?);
                    has_data = true;
                }
                b"IEND" => {
                    chunk.data()?;
                    break;
                }
                // Elsewhere it only says which colors to use on an old screen.
                b"PLTE" if header.kind == Kind::Palette => {
                    let (given, rest) = chunk.data()?.as_chunks::<3>();
                    if colors > 0 || !rest.is_empty() || given.is_empty() {
                        return Err(Error::Damaged);
                    }
                    if given.len() > palette.len() {
                        return Err(Error::Damaged);
                    }
                    for (color, [red, green, blue]) in palette.iter_mut().zip(given) {
                        *color = [*red, *green, *blue, 255];
                    }
                    colors = given.len();
                }
                b"tRNS" if !has_data => {
                    let data = chunk.data()?;
                    let (values, _) = data.as_chunks::<2>();
                    let value = |at: usize| {
                        // Only the bits that the pixels have count.
                        u16::from_be_bytes(values[at]) & u16::MAX >> (16 - header.depth)
                    };
                    match (header.kind, data.len()) {
                        // Alpha for more colors than there are does no harm.
                        (Kind::Palette, _) => {
                            for (color, alpha) in palette.iter_mut().zip(data) {
                                color[3] = *alpha;
                            }
                        }
                        (Kind::Gray, 2) => clear = Some([value(0); 3]),
                        (Kind::Rgb, 6) => clear = Some([value(0), value(1), value(2)]),
                        // It has alpha already.
                        (Kind::GrayAlpha | Kind::Rgba, _) => {}
                        _ => return Err(Error::Damaged),
                    }
                }
                b"IHDR" => return Err(Error::Damaged),
                b"PLTE" => {}
                // A capital says that the picture cannot be shown without knowing this chunk.
                [b'A'..=b'Z', ..] => return Err(Error::Unknown),
                _ => {}
            }
        }
        if !has_data {
            return Err(Error::Damaged);
        }
        Ok(Self {
            packed,
            palette,
            clear,
        })
    }

    /// Makes four bytes of each pixel of a line. `out` says how many there are.
    fn expand(&self, header: &Header, line: &[u8], out: &mut [u8]) {
        let (out, _) = out.as_chunks_mut::<4>();
        let words = || {
            line.as_chunks::<2>()
                .0
                .iter()
                .map(|w| u16::from_be_bytes(*w))
        };
        let alpha = |color: [u16; 3]| [255, 0][usize::from(self.clear == Some(color))];
        match (header.kind, header.depth) {
            (Kind::Palette, depth) => {
                for (out, number) in out.iter_mut().zip(small(line, depth)) {
                    *out = self.palette[usize::from(number)];
                }
            }
            (Kind::Gray, 16) => {
                for (out, gray) in out.iter_mut().zip(words()) {
                    let value = to_8(gray);
                    *out = [value, value, value, alpha([gray; 3])];
                }
            }
            (Kind::Gray, depth) => {
                let most = (1_u16 << depth) - 1;
                // 255 is a multiple of all of them.
                let times = (255 / most) as u8;
                for (out, gray) in out.iter_mut().zip(small(line, depth)) {
                    let value = gray * times;
                    *out = [value, value, value, alpha([gray.into(); 3])];
                }
            }
            (Kind::GrayAlpha, 8) => {
                for (out, [gray, alpha]) in out.iter_mut().zip(line.as_chunks::<2>().0) {
                    *out = [*gray, *gray, *gray, *alpha];
                }
            }
            (Kind::Rgb, 8) => {
                for (out, [red, green, blue]) in out.iter_mut().zip(line.as_chunks::<3>().0) {
                    *out = [*red, *green, *blue, 255];
                }
                if self.clear.is_some() {
                    for out in out {
                        let [red, green, blue, _] = out.map(u16::from);
                        out[3] = alpha([red, green, blue]);
                    }
                }
            }
            (Kind::Rgba, 8) => {
                for (out, pixel) in out.iter_mut().zip(line.as_chunks::<4>().0) {
                    *out = *pixel;
                }
            }
            (Kind::GrayAlpha, _) => {
                let mut words = words();
                for (out, (gray, alpha)) in out.iter_mut().zip(pairs(&mut words)) {
                    let value = to_8(gray);
                    *out = [value, value, value, to_8(alpha)];
                }
            }
            (Kind::Rgb, _) => {
                let pixels = line.as_chunks::<6>().0;
                for (out, &[a, b, c, d, e, f]) in out.iter_mut().zip(pixels) {
                    let color = [[a, b], [c, d], [e, f]].map(u16::from_be_bytes);
                    let [red, green, blue] = color.map(to_8);
                    *out = [red, green, blue, alpha(color)];
                }
            }
            (Kind::Rgba, _) => {
                for (out, &[a, b, c, d, e, f, g, h]) in out.iter_mut().zip(line.as_chunks::<8>().0)
                {
                    *out = [[a, b], [c, d], [e, f], [g, h]].map(|v| to_8(u16::from_be_bytes(v)));
                }
            }
        }
    }
}

fn pairs<T>(from: &mut impl Iterator<Item = T>) -> impl Iterator<Item = (T, T)> {
    std::iter::from_fn(move || Some((from.next()?, from.next()?)))
}

/// The nearest.
fn to_8(value: u16) -> u8 {
    ((u32::from(value) * 255 + 32_767) / 65_535) as u8
}

/// The values of up to 8 bits in a line, the first in the highest bits.
fn small(line: &[u8], depth: u8) -> impl Iterator<Item = u8> {
    let most = u8::MAX >> (8 - depth);
    let values = move |byte: &u8| {
        let byte = *byte;
        let shifts = (0..8 / depth).rev();
        shifts.map(move |shift| byte >> (shift * depth) & most)
    };
    line.iter().flat_map(values)
}

/// Takes back what the encoder did to a line so that it packs better. `above` is the line before it,
/// or nothing for the first one of a pass, which counts as zeros.
fn unfilter(filter: u8, pixel: usize, line: &mut [u8], above: &[u8]) -> Result<(), Error> {
    // With the number known, there is a loop of its own for each.
    match pixel {
        1 => unfilter_by::<1>(filter, line, above),
        2 => unfilter_by::<2>(filter, line, above),
        3 => unfilter_by::<3>(filter, line, above),
        4 => unfilter_by::<4>(filter, line, above),
        6 => unfilter_by::<6>(filter, line, above),
        _ => unfilter_by::<8>(filter, line, above),
    }
}

fn unfilter_by<const N: usize>(filter: u8, line: &mut [u8], above: &[u8]) -> Result<(), Error> {
    let is_first = above.is_empty();
    match filter {
        0 => {}
        2 => {
            for (byte, up) in line.iter_mut().zip(above) {
                *byte = byte.wrapping_add(*up);
            }
        }
        // The one above and left of it is not nearer than the one on the left, so it is that one.
        1 | 4 if filter == 1 || is_first => {
            let mut left = [0; N];
            for pixel in line.as_chunks_mut::<N>().0 {
                for (byte, left) in pixel.iter_mut().zip(&mut left) {
                    *byte = byte.wrapping_add(*left);
                    *left = *byte;
                }
            }
        }
        3 => {
            let mut left = [0; N];
            let zeros = repeat_n(&[0; N], if is_first { usize::MAX } else { 0 });
            let up = above.as_chunks::<N>().0.iter().chain(zeros);
            for (pixel, up) in line.as_chunks_mut::<N>().0.iter_mut().zip(up) {
                for ((byte, left), up) in pixel.iter_mut().zip(&mut left).zip(up) {
                    let mean = (u16::from(*left) + u16::from(*up)) / 2;
                    *byte = byte.wrapping_add(mean as u8);
                    *left = *byte;
                }
            }
        }
        4 => {
            let (mut left, mut corner) = ([0; N], [0; N]);
            let up = above.as_chunks::<N>().0;
            for (pixel, up) in line.as_chunks_mut::<N>().0.iter_mut().zip(up) {
                for at in 0..N {
                    pixel[at] = pixel[at].wrapping_add(nearest(left[at], up[at], corner[at]));
                }
                (left, corner) = (*pixel, *up);
            }
        }
        _ => return Err(Error::Damaged),
    }
    Ok(())
}

/// The one of the three that is nearest to `left + up - corner`.
fn nearest(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let (to_left, to_up) = ((b - c).abs(), (a - c).abs());
    let to_corner = (a + b - 2 * c).abs();
    if to_left <= to_up && to_left <= to_corner {
        left
    } else if to_up <= to_corner {
        up
    } else {
        corner
    }
}
