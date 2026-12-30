//! Drawings of one color, such as icons, from paths as SVG writes them.

use std::collections::HashMap;
use std::sync::Arc;

use duydas_render::Mask;
use duydas_text::font::Rasterizer;

/// The sizes of drawings that are kept. An app has some dozens of icons, in few sizes.
const KEPT: usize = 256;
/// The most pixels that a side of a drawing gets.
const MAX_SIDE: u32 = 1024;
/// How far, in pixels, a flattened curve may stray from the true one.
const TOLERANCE: f32 = 1.0 / 32.0;
/// Pieces that one curve may be cut into.
const MAX_PIECES: f32 = 256.0;

/// A square drawing of one color, which it gets where it is shown.
#[derive(Debug)]
pub struct Drawing {
    /// The length of a side, in the units of the paths. It begins at 0, 0 at the top left.
    pub side: f32,
    /// What it is made of. Each part is drawn over those before it.
    pub parts: &'static [Part],
}

/// A part of a [`Drawing`]. The paths are as in SVG, with the commands M, L, H, V, C, A and Z, all of
/// them for absolute places and each with its letter. The arcs are of circles: both radii are the same.
#[derive(Debug, Clone, Copy)]
pub enum Part {
    /// The area inside a path.
    Fill(&'static str),
    /// A line along a path, this wide, with round ends and corners.
    Line(&'static str, f32),
    /// Takes away the area inside a path.
    CutFill(&'static str),
    /// Takes away such a line.
    CutLine(&'static str, f32),
}

type Point = (f32, f32);

/// A path as straight lines, in pixels.
#[derive(Debug, Default)]
struct Lines {
    /// Each contour, and whether it goes back to where it began.
    contours: Vec<(Vec<Point>, bool)>,
}

impl Lines {
    /// None if it is not such a path.
    fn read(path: &str, scale: f32) -> Option<Self> {
        let mut lines = Self::default();
        let mut words = Words { rest: path };
        let mut at = (0.0, 0.0);
        while let Some(command) = words.command() {
            if command == 'M' {
                at = words.point(scale)?;
                lines.contours.push((vec![at], false));
                continue;
            }
            let (points, is_closed) = lines.contours.last_mut()?;
            if *is_closed {
                return None;
            }
            match command {
                'L' => points.push(words.point(scale)?),
                'H' => points.push((words.number()? * scale, at.1)),
                'V' => points.push((at.0, words.number()? * scale)),
                'C' => {
                    let (a, b) = (words.point(scale)?, words.point(scale)?);
                    curve(points, [at, a, b, words.point(scale)?]);
                }
                'A' => {
                    let radius = words.number()? * scale;
                    let (other, _turn) = (words.number()? * scale, words.number()?);
                    if other != radius {
                        return None;
                    }
                    let (is_large, is_clockwise) = (words.number()? != 0.0, words.number()? != 0.0);
                    arc(
                        points,
                        at,
                        radius,
                        is_large,
                        is_clockwise,
                        words.point(scale)?,
                    );
                }
                'Z' => *is_closed = true,
                _ => return None,
            }
            at = *points.last()?;
        }
        (words.rest.is_empty() && !lines.contours.is_empty()).then_some(lines)
    }

    /// The lines from point to point.
    fn segments(&self) -> impl Iterator<Item = (Point, Point)> {
        self.contours.iter().flat_map(|(points, is_closed)| {
            let last = points.last().copied();
            let back = last.filter(|_| *is_closed).zip(points.first().copied());
            // A dot is a line that goes nowhere.
            let dot = last.zip(last).filter(|_| points.len() == 1);
            let pairs = points.windows(2).map(|pair| (pair[0], pair[1]));
            pairs.chain(back).chain(dot)
        })
    }
}

/// What a path says, one after the other.
struct Words<'a> {
    rest: &'a str,
}

impl Words<'_> {
    fn command(&mut self) -> Option<char> {
        let command = self.rest.chars().next().filter(char::is_ascii_uppercase)?;
        self.rest = &self.rest[1..];
        Some(command)
    }

    fn number(&mut self) -> Option<f32> {
        let rest = self.rest.trim_start_matches(' ');
        let is_inside =
            |(i, c): (usize, char)| c.is_ascii_digit() || c == '.' || (i == 0 && c == '-');
        let end = rest.char_indices().find(|&it| !is_inside(it));
        let (number, rest) = rest.split_at(end.map_or(rest.len(), |(i, _)| i));
        self.rest = rest;
        number.parse().ok()
    }

    fn point(&mut self, scale: f32) -> Option<Point> {
        Some((self.number()? * scale, self.number()? * scale))
    }
}

/// The points of a Bézier curve after its first one.
fn curve(points: &mut Vec<Point>, [p0, p1, p2, p3]: [Point; 4]) {
    let bend = |a: Point, b: Point, c: Point| (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1);
    let bend = bend(p0, p1, p2).max(bend(p1, p2, p3));
    let pieces = (0.75 * bend / TOLERANCE).sqrt().ceil();
    let pieces = pieces.clamp(1.0, MAX_PIECES);
    for i in 1..=pieces as u32 {
        let t = i as f32 / pieces;
        let u = 1.0 - t;
        let part = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let along = |of: fn(Point) -> f32| {
            part[0] * of(p0) + part[1] * of(p1) + part[2] * of(p2) + part[3] * of(p3)
        };
        points.push((along(|p| p.0), along(|p| p.1)));
    }
}

/// The points of an arc of a circle after its first one, as SVG describes arcs. A radius that is too
/// small to reach `to` grows until it does.
fn arc(
    points: &mut Vec<Point>,
    from: Point,
    radius: f32,
    is_large: bool,
    is_clockwise: bool,
    to: Point,
) {
    let (half_x, half_y) = ((to.0 - from.0) / 2.0, (to.1 - from.1) / 2.0);
    let half = half_x.hypot(half_y);
    if half == 0.0 {
        return;
    }
    let radius = radius.max(half);
    // How far the center is from the middle between the two, to one side or the other.
    let away = (radius * radius - half * half).max(0.0).sqrt() / half;
    let away = if is_large == is_clockwise {
        away
    } else {
        -away
    };
    let center = (
        from.0 + half_x + away * half_y,
        from.1 + half_y - away * half_x,
    );
    let start = (from.1 - center.1).atan2(from.0 - center.0);
    let end = (to.1 - center.1).atan2(to.0 - center.0);
    let whole = std::f32::consts::TAU;
    let turn = (end - start).rem_euclid(whole);
    let turn = if is_clockwise { turn } else { turn - whole };
    let step = 2.0 * (1.0 - TOLERANCE / radius).clamp(0.0, 1.0).acos();
    let pieces = (turn.abs() / step).ceil().clamp(1.0, MAX_PIECES);
    for i in 1..pieces as u32 {
        let angle = start + turn * i as f32 / pieces;
        points.push((
            center.0 + radius * angle.cos(),
            center.1 + radius * angle.sin(),
        ));
    }
    points.push(to);
}

/// The larger one. What `f32::max` does for what is no number costs more than all else in a line.
fn most(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

fn least(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

/// How much of each pixel a line is over, for `side` pixels in each of `side` rows. Each piece has two
/// ends, with half the line's width there.
fn line(pieces: impl Iterator<Item = [(Point, f32); 2]>, side: usize) -> Vec<u8> {
    // How far inside of the line the middle of each pixel is.
    let mut depths = vec![f32::NEG_INFINITY; side * side];
    for [((x0, y0), r0), ((x1, y1), r1)] in pieces {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let length = dx * dx + dy * dy;
        let reach = r0.max(r1) + 1.0;
        let range = |a: f32, b: f32| {
            let end = ((a.max(b) + reach).max(0.0) as usize)
                .saturating_add(1)
                .min(side);
            // It may be outside altogether.
            ((a.min(b) - reach).max(0.0) as usize).min(end)..end
        };
        // Without a branch, so that several pixels are computed at once.
        let columns = range(x0, x1);
        let part = if length > 0.0 { 1.0 / length } else { 0.0 };
        for y in range(y0, y1) {
            let py = y as f32 + 0.5 - y0;
            let first = columns.start as f32 + 0.5 - x0;
            let row = &mut depths[y * side..][columns.clone()];
            for (i, deepest) in (0u16..).zip(row) {
                let px = first + f32::from(i);
                let along = least(most((px * dx + py * dy) * part, 0.0), 1.0);
                let (ox, oy) = (px - along * dx, py - along * dy);
                let half = r0 + (r1 - r0) * along;
                // One that is thinner than a pixel covers no more of it than it is wide.
                let depth = least(half - (ox * ox + oy * oy).sqrt(), 2.0 * half - 0.5);
                *deepest = most(*deepest, depth);
            }
        }
    }
    let covered = |depth: f32| ((depth + 0.5).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    depths.into_iter().map(covered).collect()
}

/// A square to draw on in one color, for a shape that is another one in each frame. What does not change
/// is a [`Drawing`], which is drawn once.
#[derive(Debug)]
pub struct Sketch<'a> {
    side: u32,
    /// Pixels for each unit.
    scale: f32,
    covered: Vec<u8>,
    rasterizer: &'a mut Rasterizer,
}

impl<'a> Sketch<'a> {
    fn new(side: u32, units: f32, rasterizer: &'a mut Rasterizer) -> Self {
        Self {
            side,
            scale: side as f32 / units,
            covered: vec![0; side as usize * side as usize],
            rasterizer,
        }
    }

    /// What `draw` draws on a square of `units` a side: how much of each pixel is covered, for `side`
    /// pixels in each of `side` rows. None for more than 1024 rows, as nothing is drawn that large.
    pub fn pixels(side: u32, units: f32, draw: impl FnOnce(&mut Sketch<'_>)) -> Option<Vec<u8>> {
        if side > MAX_SIDE {
            return None;
        }
        let mut rasterizer = Rasterizer::new();
        let mut sketch = Sketch::new(side, units, &mut rasterizer);
        draw(&mut sketch);
        Some(sketch.covered)
    }

    /// Fills a polygon, or takes the area inside it away.
    pub fn area(&mut self, points: &[(f32, f32)], is_cut: bool) {
        let scale = self.scale;
        let points: Vec<_> = points
            .iter()
            .map(|it| (it.0 * scale, it.1 * scale))
            .collect();
        self.contours(&[&points], is_cut);
    }

    /// Draws a line through these places, with its width at each and round ends, or takes it away.
    pub fn line(&mut self, places: &[((f32, f32), f32)], is_cut: bool) {
        let scale = self.scale;
        let end = |&((x, y), width): &(Point, f32)| ((x * scale, y * scale), width * scale / 2.0);
        let pieces = places.windows(2).map(|it| [end(&it[0]), end(&it[1])]);
        // One place alone is a dot.
        let dot = places.first().filter(|_| places.len() == 1);
        let pieces = pieces.chain(dot.map(|it| [end(it); 2]));
        let covered = line(pieces, self.side as usize);
        self.add(&covered, is_cut);
    }

    fn contours(&mut self, contours: &[&[Point]], is_cut: bool) {
        let contours = contours.iter().copied();
        let covered = self.rasterizer.area(contours, self.side, self.side);
        self.add(&covered, is_cut);
    }

    fn add(&mut self, covered: &[u8], is_cut: bool) {
        for (all, &covered) in self.covered.iter_mut().zip(covered) {
            // What is open, times what the part leaves open.
            let left = |a: u8, b: u8| ((u16::from(a) * u16::from(255 - b) + 127) / 255) as u8;
            *all = if is_cut {
                left(*all, covered)
            } else {
                255 - left(255 - *all, covered)
            };
        }
    }
}

/// The places along a path of a [`Part`], close enough together for up to eight pixels a unit. None if it
/// is not such a path, or is in more than one piece.
pub fn places(path: &str) -> Option<Vec<(f32, f32)>> {
    const SCALE: f32 = 8.0;
    let mut contours = Lines::read(path, SCALE)?.contours;
    let (points, is_closed) = contours.pop().filter(|_| contours.is_empty())?;
    let first = points.first().copied().filter(|_| is_closed);
    let all = points.into_iter().chain(first);
    Some(all.map(|(x, y)| (x / SCALE, y / SCALE)).collect())
}

impl Drawing {
    /// How much of each pixel it covers, 0 to 255, for `side` pixels in each of `side` rows: for a
    /// place outside of the window that wants a picture of its own. None if a path is not one, or for
    /// more than 1024 pixels.
    pub fn pixels(&self, side: u32) -> Option<Vec<u8>> {
        let is_small = side <= MAX_SIDE;
        is_small.then(|| self.cover(side, &mut Rasterizer::new()))?
    }

    /// How much of each pixel is covered, for `side` pixels in each of `side` rows. None if a path is
    /// not one.
    fn cover(&self, side: u32, rasterizer: &mut Rasterizer) -> Option<Vec<u8>> {
        let mut sketch = Sketch::new(side, self.side, rasterizer);
        for part in self.parts {
            let (Part::Fill(path)
            | Part::CutFill(path)
            | Part::Line(path, _)
            | Part::CutLine(path, _)) = *part;
            let lines = Lines::read(path, sketch.scale)?;
            let is_cut = matches!(part, Part::CutFill(_) | Part::CutLine(..));
            match *part {
                Part::Fill(_) | Part::CutFill(_) => {
                    let contours: Vec<_> = lines.contours.iter().map(|it| &it.0[..]).collect();
                    sketch.contours(&contours, is_cut);
                }
                Part::Line(_, width) | Part::CutLine(_, width) => {
                    let half = width * sketch.scale / 2.0;
                    let pieces = lines.segments().map(|(a, b)| [(a, half), (b, half)]);
                    let covered = line(pieces, side as usize);
                    sketch.add(&covered, is_cut);
                }
            }
        }
        Some(sketch.covered)
    }
}

struct Kept {
    /// None if it cannot be drawn.
    mask: Option<Arc<Mask>>,
    /// The last pass that showed it.
    pass: u64,
}

/// The drawings that were shown lately, in the sizes that they had.
#[derive(Default)]
pub(crate) struct Drawings {
    masks: HashMap<(usize, u32), Kept>,
    rasterizer: Rasterizer,
}

impl Drawings {
    /// What `draw` draws, on a square of `units` a side with `side` pixels.
    pub(crate) fn sketch(
        &mut self,
        side: u32,
        units: f32,
        draw: impl FnOnce(&mut Sketch<'_>),
    ) -> Option<Mask> {
        let side = side.min(MAX_SIDE);
        let mut sketch = Sketch::new(side, units, &mut self.rasterizer);
        draw(&mut sketch);
        Mask::new(side, side, sketch.covered)
    }

    /// `drawing` with `side` pixels a side.
    pub(crate) fn mask(
        &mut self,
        drawing: &'static Drawing,
        side: u32,
        pass: u64,
    ) -> Option<Arc<Mask>> {
        let side = side.min(MAX_SIDE);
        // It is never dropped, so no other one gets to be at its address.
        let key = (std::ptr::from_ref(drawing).addr(), side);
        let rasterizer = &mut self.rasterizer;
        let kept = self.masks.entry(key).or_insert_with(|| {
            let covered = drawing.cover(side, rasterizer);
            let mask = covered.and_then(|it| Mask::new(side, side, it));
            Kept {
                mask: mask.map(Arc::new),
                pass,
            }
        });
        kept.pass = pass;
        kept.mask.clone()
    }

    /// Once there are too many, drops those that the last two passes did not show.
    pub(crate) fn end_pass(&mut self, pass: u64) {
        if self.masks.len() > KEPT {
            self.masks.retain(|_, it| it.pass + 1 >= pass);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(parts: &'static [Part], side: u32) -> Vec<u8> {
        let drawing = Drawing { side: 8.0, parts };
        let drawn = drawing.cover(side, &mut Rasterizer::new());
        drawn.expect("a drawing")
    }

    /// How many pixels are covered, together.
    fn area(drawn: &[u8]) -> f32 {
        drawn.iter().map(|&it| f32::from(it)).sum::<f32>() / 255.0
    }

    #[test]
    fn an_area_is_filled_and_cut_exactly() {
        let square = drawn(&[Part::Fill("M2 2H6V6H2Z")], 8);
        for (i, &covered) in square.iter().enumerate() {
            let is_in = (2..6).contains(&(i % 8)) && (2..6).contains(&(i / 8));
            assert_eq!(covered, if is_in { 255 } else { 0 }, "{i}");
        }
        let half = drawn(
            &[Part::Fill("M2 2H6V6H2Z"), Part::CutFill("M4 0H8V8H4Z")],
            8,
        );
        assert_eq!(area(&half), 8.0);
        // Between two pixels each gets its half, and what is over the edge is not there.
        let over = drawn(&[Part::Fill("M-4 1.5H9V2.5H-4Z")], 8);
        assert_eq!(over[8..24], [128; 16]);
        assert_eq!(area(&over[24..]), 0.0);
    }

    #[test]
    fn pixels_are_as_many_as_asked_for_or_none() {
        let drawing = Drawing {
            side: 8.0,
            parts: &[Part::Fill("M2 2H6V6H2Z")],
        };
        let count = |side| drawing.pixels(side).map(|it| it.len());
        assert_eq!(count(MAX_SIDE), Some(1024 * 1024));
        assert_eq!(count(MAX_SIDE + 1), None);
        assert_eq!(Sketch::pixels(MAX_SIDE + 1, 1.0, |_| {}), None);
    }

    #[test]
    fn circles_and_curves_have_their_area() {
        const DISC: &str = "M1 4A3 3 0 1 0 7 4A3 3 0 1 0 1 4Z";
        let disc = area(&drawn(&[Part::Fill(DISC)], 80));
        let true_area = std::f32::consts::PI * 900.0;
        assert!((disc - true_area).abs() < 10.0, "{disc} {true_area}");
        // The small and the large arc between the same places, each way around.
        let areas = ["0 0", "0 1", "1 0"].map(|how| {
            let path = format!("M4 1A3 3 0 {how} 7 4L4 4Z");
            let path: &'static str = path.leak();
            let parts: &'static [Part] = vec![Part::Fill(path)].leak();
            area(&drawn(parts, 80)) / 900.0
        });
        let quarter = std::f32::consts::FRAC_PI_4;
        // Parts of the square and circles around it; the second is a quarter of a disc.
        assert!((areas[0] - (1.0 - quarter)).abs() < 0.01, "{areas:?}");
        assert!((areas[1] - quarter).abs() < 0.01, "{areas:?}");
        assert!((areas[2] - 3.0 * quarter).abs() < 0.02, "{areas:?}");
        // The large one the other way round has room here: three quarters, and a whole square.
        let rest = area(&drawn(&[Part::Fill("M3 2A1 1 0 1 1 4 3L3 3Z")], 80)) / 100.0;
        assert!((rest - 3.0 * quarter - 1.0).abs() < 0.02, "{rest}");
        let bow = area(&drawn(&[Part::Fill("M0 4C0 0 8 0 8 4Z")], 80));
        // Three quarters of the height of its control points, and 3/5 of the box around them.
        assert!((bow - 0.6 * 80.0 * 40.0).abs() < 10.0, "{bow}");
    }

    #[test]
    fn a_sketch_has_lines_of_more_than_one_width() {
        let mut rasterizer = Rasterizer::new();
        let mut sketch = Sketch::new(80, 8.0, &mut rasterizer);
        sketch.line(&[((2.0, 4.0), 1.0), ((6.0, 4.0), 3.0)], false);
        let wide = |x: usize| {
            let column = sketch.covered.iter().skip(x).step_by(80);
            column.map(|&it| f32::from(it)).sum::<f32>() / 255.0
        };
        let widths = [20, 40, 59].map(wide);
        for (width, about) in widths.into_iter().zip([10.0, 20.0, 30.0]) {
            assert!((width - about).abs() < 1.2, "{widths:?}");
        }
        sketch.area(&[(0.0, 0.0), (8.0, 0.0), (8.0, 8.0), (0.0, 8.0)], true);
        assert_eq!(sketch.covered, [0; 6400]);
        sketch.line(&[((4.0, 4.0), 2.0)], false);
        assert!((area(&sketch.covered) - std::f32::consts::PI * 100.0).abs() < 10.0);

        // One that is thinner than a pixel is paler, and not wider.
        let thin = |width| {
            let through = [((2.05, 4.05), width), ((6.05, 4.05), width)];
            let pixels = Sketch::pixels(80, 8.0, |it| it.line(&through, false));
            let pixels = pixels.expect("small enough");
            f32::from(pixels[40 * 80 + 40]) / 255.0
        };
        assert!((thin(0.1) - 1.0).abs() < 0.01, "{}", thin(0.1));
        assert!((thin(0.03) - 0.3).abs() < 0.01, "{}", thin(0.03));
    }

    #[test]
    fn what_is_outside_or_no_number_draws_nothing_there() {
        let line = |places: &[((f32, f32), f32)], units| {
            let pixels =
                Sketch::pixels(16, units, |it| it.line(places, false)).expect("small enough");
            pixels.iter().map(|it| u32::from(*it)).sum::<u32>()
        };
        for far in [-40.0, 40.0, 1e30, f32::INFINITY] {
            assert_eq!(line(&[((far, 8.0), 2.0)], 16.0), 0, "{far}");
            assert_eq!(line(&[((8.0, far), 2.0)], 16.0), 0, "{far}");
        }
        assert!(line(&[((-40.0, 8.0), 2.0), ((40.0, 8.0), 2.0)], 16.0) > 0);
        for units in [0.0, -1.0, f32::NAN] {
            line(&[((8.0, 8.0), 2.0), ((9.0, f32::NAN), -4.0)], units);
        }
        assert_eq!(line(&[], 16.0), 0);
    }

    #[test]
    fn a_path_is_read_as_places() {
        let square = [(1.0, 1.0), (3.0, 1.0), (3.0, 3.0), (1.0, 1.0)];
        assert_eq!(places("M1 1H3V3Z").as_deref(), Some(&square[..]));
        assert_eq!(places("M1 1H3"), Some(vec![(1.0, 1.0), (3.0, 1.0)]));
        assert_eq!(
            [places("M1 1H3M2 2H5"), places("no path"), places("")],
            [None, None, None]
        );
    }

    #[test]
    fn lines_have_their_width_and_round_ends() {
        let line = area(&drawn(&[Part::Line("M2 4H6", 2.0)], 80));
        let true_area = 40.0 * 20.0 + std::f32::consts::PI * 100.0;
        assert!((line - true_area).abs() < 10.0, "{line} {true_area}");
        let dot = area(&drawn(&[Part::Line("M4 4", 2.0)], 80));
        assert!((dot - std::f32::consts::PI * 100.0).abs() < 10.0, "{dot}");
        // The line back to the beginning belongs to it only if the path is closed.
        let [open, closed] = [
            [Part::Line("M2 2H6V6", 1.0)].as_slice(),
            &[Part::Line("M2 2H6V6Z", 1.0)],
        ]
        .map(|parts| {
            let parts: &'static [Part] = parts.to_vec().leak();
            drawn(parts, 8)[3 * 8 + 3]
        });
        assert_eq!((open, closed > 100), (0, true));
        let cut = drawn(
            &[Part::Fill("M0 0H8V8H0Z"), Part::CutLine("M4 -4V12", 2.0)],
            8,
        );
        assert_eq!(cut[..8], [255, 255, 255, 0, 0, 255, 255, 255]);
    }

    #[test]
    fn what_is_no_path_is_not_drawn() {
        for path in [
            "",
            "L2 2",
            "M2",
            "M2 2L",
            "M2 2l1 1",
            "M2 2A3 4 0 0 1 5 5",
            "M2 2Q1 1 3 3",
            "M2 2ZL3 3",
            "M2 2 3 3",
            "é",
        ] {
            assert!(Lines::read(path, 1.0).is_none(), "{path}");
        }
    }

    #[test]
    fn a_drawing_is_kept_in_each_size_while_it_is_shown() {
        static DOT: Drawing = Drawing {
            side: 8.0,
            parts: &[Part::Line("M4 4", 4.0)],
        };
        let mut drawings = Drawings::default();
        let first = drawings.mask(&DOT, 16, 1).expect("a mask");
        let again = drawings.mask(&DOT, 16, 2).expect("a mask");
        assert!(Arc::ptr_eq(&first, &again));
        for side in 20..20 + KEPT as u32 {
            drawings.mask(&DOT, side, 2);
        }
        drawings.end_pass(3);
        assert_eq!(drawings.masks.len(), KEPT + 1);
        drawings.mask(&DOT, 16, 9);
        drawings.end_pass(9);
        assert_eq!(drawings.masks.len(), 1);
        assert_eq!(
            drawings.mask(&DOT, 1 << 20, 9).map(|it| it.width()),
            Some(MAX_SIDE)
        );
    }
}
