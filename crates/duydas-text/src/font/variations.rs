//! Variable fonts: the axes (`fvar`, `avar`), what they do to TrueType outlines (`gvar`), and the
//! delta stores other tables keep (`HVAR`, `GDEF`, `CFF2`).
//!
//! Positions on the axes are normalized: from -1 to 1 with 0 as the default, in 2.14 fixed point.

use super::FontError;
use super::reader::{Reader, i16_at, u8_at, u16_at, u32_at};

const MALFORMED: FontError = FontError::Malformed("gvar");

/// Axes a font may have; a font with more has none, and only its default instance.
const MAX_AXES: usize = 64;
/// Regions a set of deltas may have, so that reading one stays cheap; more count as none.
const MAX_REGIONS: usize = 4096;

/// An axis a variable font varies along, such as its weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    /// The axis's tag, such as `wght`.
    pub tag: [u8; 4],
    /// The lowest value.
    pub min: f32,
    /// The value of the default instance.
    pub default: f32,
    /// The highest value.
    pub max: f32,
}

/// The axes an `fvar` table lists; none if it is malformed.
pub(super) fn axes(fvar: &[u8]) -> Vec<Axis> {
    let read = || {
        let first = usize::from(u16_at(fvar, 4)?);
        let count = usize::from(u16_at(fvar, 8)?);
        let size = usize::from(u16_at(fvar, 10)?);
        if u16_at(fvar, 0)? != 1 || size < 20 || count > MAX_AXES {
            return None;
        }
        (0..count)
            .map(|i| {
                let mut r = Reader::at(fvar, first + i * size)?;
                let tag = r.bytes(4)?.try_into().ok()?;
                let mut fixed = || r.i32().map(|v| v as f32 / 65536.0);
                let (min, default, max) = (fixed()?, fixed()?, fixed()?);
                Some(Axis {
                    tag,
                    min: min.min(default),
                    default,
                    max: max.max(default),
                })
            })
            .collect()
    };
    read().unwrap_or_default()
}

/// The normalized position of the instance with these values; empty for the default instance.
pub(super) fn normalize(axes: &[Axis], avar: &[u8], values: &[([u8; 4], f32)]) -> Vec<i16> {
    let mut maps = Reader::at(avar, 8).filter(|_| {
        matches!(u16_at(avar, 0), Some(1 | 2))
            && u16_at(avar, 6).map(usize::from) == Some(axes.len())
    });
    let coords: Vec<i16> = axes
        .iter()
        .map(|axis| {
            let value = axis.pick(values);
            let v = if value < axis.default {
                (value - axis.default) / (axis.default - axis.min)
            } else if value > axis.default {
                (value - axis.default) / (axis.max - axis.default)
            } else {
                0.0
            };
            let mapped = maps.as_mut().and_then(|r| map_segments(r, v));
            if mapped.is_none() {
                // The map of the next axis cannot be found past a malformed one.
                maps = None;
            }
            // In range, as v is from -1 to 1; a map that leaves it is held to it.
            (mapped.unwrap_or(v).clamp(-1.0, 1.0) * 16384.0).round() as i16
        })
        .collect();
    if coords.iter().all(|&c| c == 0) {
        return Vec::new();
    }
    coords
}

impl Axis {
    /// The last of `values` for this axis, within its range, or the default.
    pub(super) fn pick(&self, values: &[([u8; 4], f32)]) -> f32 {
        values
            .iter()
            .rev()
            .find(|(tag, value)| *tag == self.tag && !value.is_nan())
            .map_or(self.default, |&(_, value)| value.clamp(self.min, self.max))
    }
}

/// Reads an axis's segment map from `avar` and maps `v` through it.
fn map_segments(r: &mut Reader<'_>, v: f32) -> Option<f32> {
    let count = usize::from(r.u16()?);
    let mut r = Reader::new(r.bytes(4 * count)?);
    let mut f2dot14 = || r.i16().map(|v| f32::from(v) / 16384.0);
    let mut before: Option<(f32, f32)> = None;
    for _ in 0..count {
        let (from, to) = (f2dot14()?, f2dot14()?);
        if v <= from {
            return Some(match before {
                Some((from0, to0)) if from > from0 => {
                    to0 + (to - to0) * (v - from0) / (from - from0)
                }
                _ => v - from + to,
            });
        }
        before = Some((from, to));
    }
    Some(before.map_or(v, |(from, to)| v - from + to))
}

/// How much of a delta applies at `coord` along one axis of its region.
fn axis_scalar(coord: i16, start: i16, peak: i16, end: i16) -> f32 {
    // A region that is not a tent around its peak does not depend on the axis.
    if peak == 0 || coord == peak || start > peak || peak > end || (start < 0 && end > 0) {
        return 1.0;
    }
    if coord <= start || coord >= end {
        return 0.0;
    }
    let [coord, start, peak, end] = [coord, start, peak, end].map(f32::from);
    if coord < peak {
        (coord - start) / (peak - start)
    } else {
        (end - coord) / (end - peak)
    }
}

/// `base` plus a 32-bit offset, if that lands inside the table, so that small sums with it
/// cannot overflow.
fn within(t: &[u8], base: usize, offset: u32) -> Option<usize> {
    base.checked_add(usize::try_from(offset).ok()?)
        .filter(|&at| at < t.len())
}

/// The nearest whole number, as HarfBuzz rounds deltas: halves go up.
pub(super) fn round(delta: f32) -> f32 {
    (delta + 0.5).floor()
}

/// An item variation store: deltas, each for a region of the design space.
#[derive(Clone, Copy, Debug)]
pub(super) struct Store<'a> {
    pub(super) table: &'a [u8],
    pub(super) coords: &'a [i16],
}

impl Store<'_> {
    /// What the store adds to the value with this delta set index.
    pub(super) fn delta(&self, outer: u16, inner: u16) -> f32 {
        self.read(outer, inner).unwrap_or(0.0)
    }

    fn data(&self, outer: u16) -> Option<usize> {
        let t = self.table;
        if u16_at(t, 0)? != 1 || outer >= u16_at(t, 6)? {
            return None;
        }
        let offset = u32_at(t, 8 + 4 * usize::from(outer)).filter(|&o| o != 0)?;
        within(t, 0, offset)
    }

    /// How many regions the delta sets at `data` have.
    fn regions(&self, data: usize) -> Option<usize> {
        u16_at(self.table, data + 4)
            .map(usize::from)
            .filter(|&regions| regions <= MAX_REGIONS)
    }

    /// How many positions on axes a delta of `outer` may depend on.
    pub(super) fn cost(&self, outer: u16) -> usize {
        self.data(outer)
            .and_then(|data| self.regions(data))
            .map_or(0, |regions| regions * self.coords.len())
    }

    fn read(&self, outer: u16, inner: u16) -> Option<f32> {
        let t = self.table;
        let data = self.data(outer)?;
        if inner >= u16_at(t, data)? {
            return None;
        }
        let words = u16_at(t, data + 2)?;
        let regions = self.regions(data)?;
        let long = words & 0x8000 != 0;
        let words = usize::from(words & 0x7FFF).min(regions);
        let half = words + regions;
        let row = if long { 2 * half } else { half };
        let start = usize::from(inner)
            .checked_mul(row)?
            .checked_add(data + 6 + 2 * regions)?;
        let mut r = Reader::at(t, start)?;
        let mut sum = 0.0;
        for k in 0..regions {
            let delta = match (long, k < words) {
                (true, true) => r.i32()? as f32,
                (true, false) | (false, true) => f32::from(r.i16()?),
                (false, false) => f32::from(r.i8()?),
            };
            if delta != 0.0 {
                sum += delta * self.scalar(u16_at(t, data + 6 + 2 * k)?)?;
            }
        }
        Some(sum)
    }

    /// How much of a region's deltas applies.
    fn scalar(&self, region: u16) -> Option<f32> {
        let t = self.table;
        let list = within(t, 0, u32_at(t, 2)?)?;
        let axes = usize::from(u16_at(t, list)?);
        if axes > MAX_AXES || region >= u16_at(t, list + 2)? {
            return None;
        }
        let start = usize::from(region)
            .checked_mul(6 * axes)?
            .checked_add(list + 4)?;
        let mut r = Reader::at(t, start)?;
        let mut scalar = 1.0;
        for axis in 0..axes {
            let coord = self.coords.get(axis).copied().unwrap_or(0);
            scalar *= axis_scalar(coord, r.i16()?, r.i16()?, r.i16()?);
            if scalar == 0.0 {
                break;
            }
        }
        Some(scalar)
    }

    /// How much of each delta of a CFF2 `blend` applies.
    pub(super) fn scalars(&self, outer: u16) -> Option<Vec<f32>> {
        let data = self.data(outer)?;
        (0..self.regions(data)?)
            .map(|k| self.scalar(u16_at(self.table, data + 6 + 2 * k)?))
            .collect()
    }
}

/// What `HVAR` adds to a glyph's advance.
pub(super) fn advance_delta(hvar: &[u8], coords: &[i16], glyph: u16) -> f32 {
    let read = || {
        let store = Store {
            table: hvar.get(within(hvar, 0, u32_at(hvar, 4)?)?..)?,
            coords,
        };
        let (outer, inner) = match u32_at(hvar, 8)? {
            0 => (0, glyph),
            map => delta_set(hvar.get(within(hvar, 0, map)?..)?, glyph)?,
        };
        Some(store.delta(outer, inner))
    };
    read().unwrap_or(0.0)
}

/// The delta set index a DeltaSetIndexMap gives item `i`; items past the last share its entry.
fn delta_set(map: &[u8], i: u16) -> Option<(u16, u16)> {
    let format = u8_at(map, 1)?;
    let (count, entries) = match u8_at(map, 0)? {
        0 => (u32::from(u16_at(map, 2)?), 4),
        1 => (u32_at(map, 2)?, 6),
        _ => return None,
    };
    let Some(last) = count.checked_sub(1) else {
        return Some((0, i));
    };
    let size = usize::from(format >> 4 & 3) + 1;
    let at = entries + size * usize::try_from(u32::from(i).min(last)).ok()?;
    let entry = map
        .get(at..at + size)?
        .iter()
        .fold(0u32, |v, &b| v << 8 | u32::from(b));
    let bits = u32::from(format & 0xF) + 1;
    let outer = u16::try_from(entry >> bits).ok()?;
    Some((outer, (entry & ((1 << bits) - 1)) as u16))
}

/// How a `gvar` table moves the points of TrueType glyphs at an instance.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gvar<'a> {
    pub(super) table: &'a [u8],
    pub(super) coords: &'a [i16],
}

impl<'a> Gvar<'a> {
    /// How far each of a glyph's points moves. `points` are the glyph's own, then four for its
    /// metrics; a composite has one for each component, which is where the component goes.
    /// `ends` has the last point of each contour. Points the font says nothing of move with
    /// their neighbours on the contour. A set of deltas takes 1 of `budget`, and if it
    /// applies, 1 for each point of the glyph and for each point it lists.
    pub(super) fn deltas(
        &self,
        glyph: u16,
        points: &[(f32, f32)],
        ends: &[usize],
        budget: &mut u32,
    ) -> Result<Vec<(f32, f32)>, FontError> {
        const SHARED_POINTS: u16 = 0x8000;
        const EMBEDDED_PEAK: u16 = 0x8000;
        const INTERMEDIATE: u16 = 0x4000;
        const PRIVATE_POINTS: u16 = 0x2000;
        const INDEX: u16 = 0x0FFF;

        let mut out = vec![(0.0, 0.0); points.len()];
        let data = self.data(glyph).ok_or(MALFORMED)?;
        if data.is_empty() {
            return Ok(out);
        }
        let mut headers = Reader::new(data);
        let count = headers.u16().ok_or(MALFORMED)?;
        let start = usize::from(headers.u16().ok_or(MALFORMED)?);
        let mut body = Reader::at(data, start).ok_or(MALFORMED)?;
        let mut spend = |cost: usize| {
            let left = u32::try_from(cost).ok().and_then(|c| budget.checked_sub(c));
            *budget = left.ok_or(FontError::TooLarge)?;
            Ok(())
        };
        let shared = if count & SHARED_POINTS != 0 {
            packed_points(&mut body).ok_or(MALFORMED)?
        } else {
            Vec::new()
        };
        spend(shared.len())?;
        for _ in 0..count & INDEX {
            spend(1)?;
            let size = usize::from(headers.u16().ok_or(MALFORMED)?);
            let flags = headers.u16().ok_or(MALFORMED)?;
            let mut tuple = || headers.bytes(2 * self.coords.len()).ok_or(MALFORMED);
            let peak = if flags & EMBEDDED_PEAK != 0 {
                tuple()?
            } else {
                self.shared_tuple(flags & INDEX).ok_or(MALFORMED)?
            };
            let between = if flags & INTERMEDIATE != 0 {
                Some((tuple()?, tuple()?))
            } else {
                None
            };
            let mut r = Reader::new(body.bytes(size).ok_or(MALFORMED)?);
            let scalar = self.scalar(peak, between).ok_or(MALFORMED)?;
            if scalar == 0.0 {
                continue;
            }
            let private = if flags & PRIVATE_POINTS != 0 {
                Some(packed_points(&mut r).ok_or(MALFORMED)?)
            } else {
                None
            };
            let chosen = private.as_ref().unwrap_or(&shared);
            spend(points.len() + chosen.len())?;
            // No point numbers at all stands for every point.
            let all = chosen.is_empty();
            let n = if all { points.len() } else { chosen.len() };
            let xs = packed_deltas(&mut r, n).ok_or(MALFORMED)?;
            let ys = packed_deltas(&mut r, n).ok_or(MALFORMED)?;
            let deltas = xs.into_iter().zip(ys);
            let mut add = |i: usize, (x, y): (f32, f32)| {
                if let Some(total) = out.get_mut(i) {
                    total.0 += scalar * x;
                    total.1 += scalar * y;
                }
            };
            if all {
                deltas.enumerate().for_each(|(i, d)| add(i, d));
                continue;
            }
            let mut moved = vec![None; points.len()];
            for (&i, delta) in chosen.iter().zip(deltas) {
                if let Some(slot) = moved.get_mut(usize::from(i)) {
                    *slot = Some(delta);
                }
            }
            infer(points, ends, &mut moved);
            for (i, delta) in moved.into_iter().enumerate() {
                if let Some(delta) = delta {
                    add(i, delta);
                }
            }
        }
        Ok(out)
    }

    /// A glyph's variation data, empty if it has none.
    fn data(&self, glyph: u16) -> Option<&'a [u8]> {
        let t = self.table;
        if u16_at(t, 0)? != 1 || usize::from(u16_at(t, 4)?) != self.coords.len() {
            return None;
        }
        if glyph >= u16_at(t, 12)? {
            return Some(&[]);
        }
        let long = u16_at(t, 14)? & 1 != 0;
        let array = t.get(usize::try_from(u32_at(t, 16)?).ok()?..)?;
        let i = usize::from(glyph);
        let (start, end) = if long {
            (u32_at(t, 20 + 4 * i)?, u32_at(t, 24 + 4 * i)?)
        } else {
            let half = |at| u16_at(t, at).map(|v| 2 * u32::from(v));
            (half(20 + 2 * i)?, half(22 + 2 * i)?)
        };
        array.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    }

    fn shared_tuple(&self, index: u16) -> Option<&'a [u8]> {
        let t = self.table;
        if index >= u16_at(t, 6)? {
            return None;
        }
        let size = 2 * self.coords.len();
        let start = within(t, 0, u32_at(t, 8)?)? + size * usize::from(index);
        t.get(start..start + size)
    }

    /// How much of a tuple's deltas applies, by its peak and, for an intermediate tuple, where
    /// its region starts and ends.
    fn scalar(&self, peak: &[u8], between: Option<(&[u8], &[u8])>) -> Option<f32> {
        let mut scalar = 1.0;
        for (i, &coord) in self.coords.iter().enumerate() {
            let peak = i16_at(peak, 2 * i)?;
            let (start, end) = match between {
                Some((start, end)) => (i16_at(start, 2 * i)?, i16_at(end, 2 * i)?),
                None => (peak.min(0), peak.max(0)),
            };
            scalar *= match between {
                // Past the peak, up to where the axis ends, there is nothing.
                None if peak != 0 && coord != peak && (coord < start || coord > end) => 0.0,
                // From 0 to the peak, as a tent whose other side is missing.
                None if peak != 0 => f32::from(coord) / f32::from(peak),
                _ => axis_scalar(coord, start, peak, end),
            };
            if scalar == 0.0 {
                break;
            }
        }
        Some(scalar)
    }
}

/// Packed point numbers; none stands for every point.
fn packed_points(r: &mut Reader<'_>) -> Option<Vec<u16>> {
    const WORDS: u8 = 0x80;
    let first = r.u8()?;
    let count = if first & 0x80 != 0 {
        usize::from(first & 0x7F) << 8 | usize::from(r.u8()?)
    } else {
        usize::from(first)
    };
    let mut points = Vec::with_capacity(count);
    let mut point = 0u16;
    while points.len() < count {
        let control = r.u8()?;
        let run = usize::from(control & 0x7F) + 1;
        if run > count - points.len() {
            return None;
        }
        for _ in 0..run {
            let step = if control & WORDS != 0 {
                r.u16()?
            } else {
                u16::from(r.u8()?)
            };
            point = point.wrapping_add(step);
            points.push(point);
        }
    }
    Some(points)
}

/// `count` packed deltas.
fn packed_deltas(r: &mut Reader<'_>, count: usize) -> Option<Vec<f32>> {
    const ZERO: u8 = 0x80;
    const WORDS: u8 = 0x40;
    let mut deltas = Vec::with_capacity(count);
    while deltas.len() < count {
        let control = r.u8()?;
        let run = usize::from(control & 0x3F) + 1;
        if run > count - deltas.len() {
            return None;
        }
        for _ in 0..run {
            deltas.push(match control & (ZERO | WORDS) {
                0 => f32::from(r.i8()?),
                WORDS => f32::from(r.i16()?),
                ZERO => 0.0,
                _ => r.i32()? as f32,
            });
        }
    }
    Some(deltas)
}

/// Gives each point without a delta one from the nearest points before and after it on its
/// contour that have one (the font format's "inferred deltas").
fn infer(points: &[(f32, f32)], ends: &[usize], moved: &mut [Option<(f32, f32)>]) {
    let mut start = 0;
    for &end in ends {
        let given: Vec<usize> = (start..=end)
            .filter(|&i| moved.get(i).is_some_and(Option::is_some))
            .collect();
        let after = |i: usize| if i == end { start } else { i + 1 };
        for (k, &prev) in given.iter().enumerate() {
            let next = given[(k + 1) % given.len()];
            let (Some(d0), Some(d1)) = (moved[prev], moved[next]) else {
                continue;
            };
            let (p0, p1) = (points[prev], points[next]);
            let mut i = after(prev);
            while i != next {
                let p = points[i];
                moved[i] = Some((
                    between(p.0, (p0.0, d0.0), (p1.0, d1.0)),
                    between(p.1, (p0.1, d0.1), (p1.1, d1.1)),
                ));
                i = after(i);
            }
        }
        start = end + 1;
    }
}

/// The delta of a coordinate from those of two others, each given with its delta.
fn between(v: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (low, high) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    if low.0 == high.0 {
        if low.1 == high.1 { low.1 } else { 0.0 }
    } else if v <= low.0 {
        low.1
    } else if v >= high.0 {
        high.1
    } else {
        low.1 + (high.1 - low.1) * (v - low.0) / (high.0 - low.0)
    }
}
