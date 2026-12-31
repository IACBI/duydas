//! How the logo moves: what goes on in its groove, and how one shape becomes the other.
//!
//! Both shapes are a D with one groove, which goes in at the left, around, and into the ear. That of
//! [`Shape::Fold`] is as wide everywhere. That of [`Shape::Line`] is all the room that its line leaves.
//! So the one becomes the other without ever breaking: each piece of the groove has its place in both.

use std::f32::consts::PI;
use std::sync::OnceLock;

use duydas_toolkit::{Sketch, places};

use super::{FOLD, FOLD_WIDTH, LINE, LINE_WIDTH};

type Place = (f32, f32);

/// The shapes that the logo can have in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Shape {
    #[default]
    Fold,
    Line,
}

impl Shape {
    pub(crate) const ALL: [Self; 2] = [Self::Fold, Self::Line];
}

/// What can go on in the groove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Movement {
    /// It widens as something passes through it.
    #[default]
    Wave,
    /// It rolls up, and out again.
    Curl,
    /// Drops go into the ear.
    Drops,
}

impl Movement {
    pub(crate) const ALL: [Self; 3] = [Self::Wave, Self::Curl, Self::Drops];

    /// How many seconds it takes to come round.
    const fn period(self) -> f32 {
        match self {
            Self::Wave => 3.4,
            Self::Curl => 4.2,
            Self::Drops => 1.5,
        }
    }
}

/// How many seconds one shape takes to become the other, without getting faster and slower.
const FLOW: f32 = 2.8;
/// One movement goes on for at least so many seconds before another one follows.
const LEAST: f32 = 8.0;
/// How much later the end of the groove changes than its mouth, in parts of the whole change.
const LATE: f32 = 1.15;
/// Into so many pieces a groove is cut for what goes on in it.
const PIECES: usize = 90;

fn mix(a: f32, b: f32, f: f32) -> f32 {
    a + (b - a) * f
}

fn mix_places(a: Place, b: Place, f: f32) -> Place {
    (mix(a.0, b.0, f), mix(a.1, b.1, f))
}

fn ease(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

/// Begins and ends without a jolt.
fn soft(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * x * (x * (6.0 * x - 15.0) + 10.0)
}

fn arc(center: Place, radius: f32, from: f32, to: f32, pieces: u16) -> impl Iterator<Item = Place> {
    (0..=pieces).map(move |i| {
        let angle = mix(from, to, f32::from(i) / f32::from(pieces));
        (
            center.0 + radius * angle.cos(),
            center.1 + radius * angle.sin(),
        )
    })
}

/// A path that knows how long it is.
struct Path {
    places: Vec<Place>,
    /// How far each place is along it.
    along: Vec<f32>,
}

impl Path {
    fn new(path: &str) -> Self {
        let places = places(path).unwrap_or_default();
        let mut length = 0.0;
        let mut along = vec![0.0];
        for ends in places.windows(2) {
            length += (ends[1].0 - ends[0].0).hypot(ends[1].1 - ends[0].1);
            along.push(length);
        }
        Self { places, along }
    }

    fn length(&self) -> f32 {
        self.along.last().copied().unwrap_or_default()
    }

    /// The place at this part of its length, 0 to 1.
    fn at(&self, part: f32) -> Place {
        let want = part.clamp(0.0, 1.0) * self.length();
        let last = self.places.len() - 1;
        let next = self.along.partition_point(|&it| it < want).clamp(1, last);
        let (from, to) = (self.along[next - 1], self.along[next]);
        let f = (want - from) / (to - from).max(1e-6);
        mix_places(self.places[next - 1], self.places[next], f.clamp(0.0, 1.0))
    }

    /// The places this far to its left, seen in the direction in which it runs.
    fn beside(&self, far: f32) -> Vec<Place> {
        const COUNT: u16 = 900;
        let one = |i: u16| {
            let part = f32::from(i) / f32::from(COUNT);
            let (a, b) = (self.at(part - 0.0008), self.at(part + 0.0008));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dy).max(1e-6);
            let (x, y) = self.at(part);
            (x + dy / length * far, y - dx / length * far)
        };
        (0..=COUNT).map(one).collect()
    }
}

/// The same places of both grooves, one after the other.
const SAME: [[Place; 2]; 14] = [
    [(20.0, 200.0), (8.0, 190.0)],
    [(60.0, 200.0), (52.0, 199.0)],
    [(92.0, 200.0), (97.0, 197.5)],
    [(116.0, 176.0), (142.0, 189.0)],
    [(142.0, 146.0), (176.0, 164.0)],
    [(168.0, 104.0), (186.0, 122.0)],
    [(154.0, 70.0), (170.0, 80.0)],
    [(120.0, 56.0), (130.0, 63.0)],
    [(86.0, 70.0), (88.0, 64.0)],
    [(72.0, 104.0), (74.0, 98.0)],
    [(80.0, 122.0), (80.0, 132.0)],
    [(98.0, 130.0), (98.0, 143.0)],
    [(117.0, 122.0), (114.0, 137.0)],
    [(124.0, 104.0), (120.0, 121.0)],
];

/// The one of `all` from `from` on that is nearest to `to`.
fn nearest(all: &[Place], to: Place, from: usize) -> usize {
    let far = |it: &Place| (it.0 - to.0).powi(2) + (it.1 - to.1).powi(2);
    let rest = all.iter().enumerate().skip(from);
    let best = rest.min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
    best.map_or(from, |it| it.0)
}

/// An edge of a groove with as many places between each two of [`SAME`] as every other edge has.
fn fitted(edge: &[Place], shape: usize) -> Vec<Place> {
    const EACH: u16 = 40;
    let last = edge.len() - 1;
    let mut ends = vec![0];
    for same in &SAME[1..SAME.len() - 1] {
        ends.push(nearest(edge, same[shape], ends[ends.len() - 1]));
    }
    ends.push(last);
    let mut out = Vec::new();
    for pair in ends.windows(2) {
        for i in 0..EACH {
            let at = mix(
                pair[0] as f32,
                pair[1] as f32,
                f32::from(i) / f32::from(EACH),
            );
            let before = (at as usize).min(last - 1);
            out.push(mix_places(
                edge[before],
                edge[before + 1],
                at - before as f32,
            ));
        }
    }
    out.push(edge[last]);
    out
}

struct Grooves {
    fold: Path,
    line: Path,
    /// The edge of the groove at the ear and the one around it, each as the fold and as the line has it,
    /// from its mouth to its end, with the same places at the same index.
    edges: [[Vec<Place>; 2]; 2],
}

impl Grooves {
    fn get() -> &'static Self {
        static ALL: OnceLock<Grooves> = OnceLock::new();
        ALL.get_or_init(Self::new)
    }

    fn new() -> Self {
        let (fold, line) = (Path::new(FOLD), Path::new(LINE));
        let angle = |of: Place, center: Place| (of.1 - center.1).atan2(of.0 - center.0);

        // The fold's groove is what is this near to its path. Its end is round.
        let half = FOLD_WIDTH / 2.0;
        let tip = fold.at(1.0);
        let end = |far: f32, turn: f32| {
            let mut edge = fold.beside(far);
            let from = angle(edge[edge.len() - 1], tip);
            edge.extend(arc(tip, half, from, from + turn, 40));
            edge
        };
        let (fold_in, fold_out) = (end(half, PI / 2.0), end(-half, -PI / 2.0));

        // The line's is what is between two parts of it: first its stem and its bow, then its bow and the
        // end in the ear.
        let half = LINE_WIDTH / 2.0;
        let (inner, outer) = (line.beside(half), line.beside(-half));
        let stem = nearest(&outer, (36.0, 126.0), 0);
        let end = nearest(&inner, (129.5, 120.0), 700);
        let tip = line.at(1.0);
        let from = angle(outer[outer.len() - 1], tip);
        let mut line_in = vec![(10.0, 126.0)];
        line_in.extend(&outer[stem..]);
        line_in.extend(arc(tip, half, from, from - PI, 40));
        line_in.extend(inner[end..].iter().rev());
        let mut line_out = vec![(10.0, 222.0)];
        line_out.extend(arc(line.at(0.0), half, PI, PI * 1.5, 40));
        line_out.extend(&inner[..=end]);

        let edges = [
            [fitted(&fold_in, 0), fitted(&line_in, 1)],
            [fitted(&fold_out, 0), fitted(&line_out, 1)],
        ];
        Self { fold, line, edges }
    }
}

/// The D around the groove. `at_right` and `at_left` say how far each side of it is from the fold's to
/// the line's.
fn body(at_right: f32, at_left: f32) -> Vec<Place> {
    let left = mix(30.0, 36.0, at_left);
    let (above, below) = (mix(20.0, 30.0, at_left), mix(20.0, 14.0, at_left));
    let right = mix(130.0, 132.0, at_right);
    let bow = arc((right, 128.0), 108.0, -PI / 2.0, PI / 2.0, 96);
    let below = arc((left + below, 236.0 - below), below, PI / 2.0, PI, 24);
    let above = arc((left + above, 20.0 + above), above, PI, PI * 1.5, 24);
    bow.chain(below).chain(above).collect()
}

/// The logo at one time.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Motion {
    /// From the fold at 0 to the line at 1.
    flow: f32,
    /// How much of that in a second. It may turn round anywhere, and has to slow down first.
    speed: f32,
    movement: Movement,
    /// How many seconds the movement goes on.
    clock: f32,
    /// How much of it is to be seen, 0 to 1. It comes to rest before anything else changes.
    much: f32,
    /// It has a shape already.
    has_begun: bool,
    chance: u32,
}

/// What the logo is to do.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wish {
    pub(crate) shape: Shape,
    /// None is another one now and then.
    pub(crate) movement: Option<Movement>,
    /// Otherwise it comes to rest.
    pub(crate) moves: bool,
    /// Otherwise it has its shape at once.
    pub(crate) may_flow: bool,
}

impl Motion {
    /// Goes on by this many seconds.
    pub(crate) fn step(&mut self, wish: Wish, seconds: f32) {
        let goal = if wish.shape == Shape::Line { 1.0 } else { 0.0 };
        if !std::mem::replace(&mut self.has_begun, true) {
            self.flow = goal;
            self.movement = wish.movement.unwrap_or_default();
        }
        if !wish.may_flow {
            (self.flow, self.speed) = (goal, 0.0);
        }
        let is_away = self.flow != goal;
        let next = wish.movement.unwrap_or_else(|| self.next(is_away));
        let is_calmed = !wish.moves || is_away || self.is_flowing() || next != self.movement;
        let change = if is_calmed {
            -seconds / 0.4
        } else {
            seconds / 0.9
        };
        self.much = (self.much + change).clamp(0.0, 1.0);
        if self.much == 0.0 && next != self.movement {
            self.movement = next;
            self.clock = 0.0;
            // The numbers of a simple generator: enough for not always the same order.
            self.chance = self
                .chance
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
        }
        if self.much == 0.0 || self.is_flowing() {
            let want = if is_away {
                (goal - self.flow).signum() / FLOW
            } else {
                0.0
            };
            self.speed += (want - self.speed) * (seconds / 0.22).min(1.0);
            self.flow = (self.flow + self.speed * seconds).clamp(0.0, 1.0);
            // At either end, as it may have turned round just before the other one.
            if !self.is_flowing() {
                self.speed = 0.0;
            }
        }
        if self.much > 0.0 {
            self.clock += seconds;
        }
        // One that stays goes on for ever, and a large number has no room for small steps.
        if wish.movement.is_some() {
            self.clock %= self.movement.period();
        }
    }

    /// It is on its way from one shape to the other.
    pub(crate) fn is_flowing(&self) -> bool {
        self.flow > 0.0 && self.flow < 1.0
    }

    /// So much of it changes that it takes more frames to look smooth.
    pub(crate) fn is_fast(&self, is_large: bool) -> bool {
        let moves_far = match self.movement {
            Movement::Curl => true,
            Movement::Wave => is_large,
            Movement::Drops => false,
        };
        self.is_flowing() || (moves_far && self.much > 0.0)
    }

    /// The movement that is to follow, once this one went on for long enough and has come round.
    fn next(&self, is_away: bool) -> Movement {
        let period = self.movement.period();
        let turns = (LEAST / period).ceil();
        if is_away || self.clock < turns * period {
            return self.movement;
        }
        let mut others = Movement::ALL.into_iter().filter(|it| *it != self.movement);
        others
            .nth((self.chance >> 16) as usize % 2)
            .unwrap_or_default()
    }

    /// The shape in which it rests, if it does and there is nothing to be seen of the movement.
    pub(crate) fn rests(&self) -> Option<Shape> {
        let is_still = self.much == 0.0 && self.has_begun;
        match self.flow {
            0.0 if is_still => Some(Shape::Fold),
            1.0 if is_still => Some(Shape::Line),
            _ => None,
        }
    }

    /// Draws it, on 256 units a side.
    pub(crate) fn draw(&self, sketch: &mut Sketch<'_>) {
        let all = Grooves::get();
        if self.flow <= 0.0 {
            sketch.area(&body(0.0, 0.0), false);
            self.draw_movement(sketch, &all.fold, Shape::Fold);
        } else if self.flow >= 1.0 {
            self.draw_movement(sketch, &all.line, Shape::Line);
        } else {
            let at = self.flow;
            sketch.area(&body(soft(at), soft(at * (1.0 + LATE))), false);
            sketch.area(&groove(at), true);
        }
    }

    fn draw_movement(&self, sketch: &mut Sketch<'_>, path: &Path, shape: Shape) {
        // The fold is cut out of the D, and the line is what there is.
        let (is_cut, width, swell, least) = match shape {
            Shape::Fold => (true, FOLD_WIDTH, 0.42, 0.0),
            Shape::Line => (false, LINE_WIDTH, 0.3, 0.66),
        };
        let much = ease(self.much);
        let time = (self.clock / self.movement.period()).fract();
        let curled = match time {
            _ if self.movement != Movement::Curl => 0.0,
            t if t < 0.3 => ease(t / 0.3),
            t if t < 0.45 => 1.0,
            t if t < 0.75 => 1.0 - ease((t - 0.45) / 0.3),
            _ => 0.0,
        };
        let end = 1.0 - (1.0 - least) * curled * much;
        let one = |part: f32| {
            let mut wide = width;
            if self.movement == Movement::Wave {
                for other in [0.0, 0.5] {
                    let middle = (time + other).fract() * 1.5 - 0.25;
                    let far = (part - middle) / 0.075;
                    wide += much * width * swell * (-far * far).exp();
                }
            }
            (path.at(part), wide)
        };
        if end > 0.002 {
            // Also where the path turns, or its corners would be cut off while it moves.
            let even = (0..=PIECES).map(|i| end * i as f32 / PIECES as f32);
            let turns = path.along.iter().map(|it| it / path.length());
            let mut parts: Vec<_> = even.chain(turns.filter(|it| *it < end)).collect();
            parts.sort_by(f32::total_cmp);
            let places: Vec<_> = parts.into_iter().map(one).collect();
            sketch.line(&places, is_cut);
        }
        if self.movement == Movement::Drops {
            let count = (path.length() / 95.0).round();
            for i in 0..count as u16 {
                let part = (f32::from(i) + time) / count;
                let near = (part * count / 0.9).min((1.0 - part) * count / 0.9);
                let wide = 0.54 * width * ease(near.clamp(0.0, 1.0)) * much;
                if wide > 0.0 {
                    sketch.line(&[(path.at(part), wide)], !is_cut);
                }
            }
        }
    }
}

/// The groove at this part of the way from the fold's to the line's. The change goes in at the mouth and
/// runs along it, as a sound would: each place is a little late, and widens as it passes.
fn groove(at: f32) -> Vec<Place> {
    let [inner, outer] = &Grooves::get().edges;
    let last = (inner[0].len() - 1) as f32;
    let head = (at * (1.0 + LATE) - 0.45) / LATE;
    let much = 3.0 * (PI * at).sin();
    let both = |i: usize| {
        let part = i as f32 / last;
        let f = soft(at * (1.0 + LATE) - part * LATE);
        let a = mix_places(inner[0][i], inner[1][i], f);
        let b = mix_places(outer[0][i], outer[1][i], f);
        let (dx, dy) = (a.0 - b.0, a.1 - b.1);
        let wide = dx.hypot(dy).max(1e-6);
        let far = (part - head) / 0.09;
        // At its end both edges meet.
        let more = much * (-far * far).exp() * (wide / 16.0).min(1.0) / wide;
        let (dx, dy) = (dx * more, dy * more);
        ((a.0 + dx, a.1 + dy), (b.0 - dx, b.1 - dy))
    };
    let (mut around, back): (Vec<_>, Vec<_>) = (0..inner[0].len()).map(both).unzip();
    around.extend(back.into_iter().rev());
    around
}

#[cfg(test)]
mod tests {
    use super::super::{FACE, LINE_FACE};
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;
    const SIDE: u32 = 128;

    fn pixels(motion: &Motion) -> Vec<u8> {
        Sketch::pixels(SIDE, 256.0, |sketch| motion.draw(sketch)).expect("small enough")
    }

    /// How many pixels are different, whole ones and parts of them together.
    fn apart(a: &[u8], b: &[u8]) -> f32 {
        let both = a.iter().zip(b);
        both.map(|(&a, &b)| f32::from(a.abs_diff(b))).sum::<f32>() / 255.0
    }

    fn wish(shape: Shape, movement: Option<Movement>, moves: bool) -> Wish {
        Wish {
            shape,
            movement,
            moves,
            may_flow: true,
        }
    }

    #[test]
    fn it_begins_and_ends_as_the_shapes_that_rest() {
        let at = |flow| Motion {
            flow,
            ..Motion::default()
        };
        let [fold, line] = [&FACE, &LINE_FACE].map(|it| it.pixels(SIDE).expect("paths"));
        // The outline is as long as some hundred pixels, and each may be a little different.
        for (flow, face) in [(0.0, &fold), (0.001, &fold), (0.999, &line), (1.0, &line)] {
            let apart = apart(&pixels(&at(flow)), face);
            assert!(apart < 40.0, "{flow}: {apart}");
        }
        assert!(apart(&fold, &line) > 1000.0);
    }

    /// Its corners are as round while it moves as when it rests.
    #[test]
    fn a_groove_that_moves_has_the_shape_that_it_rests_in() {
        // It has rolled out again by then, and is all there.
        let unrolled = 0.9 * Movement::Curl.period();
        for (flow, face) in [(0.0, &FACE), (1.0, &LINE_FACE)] {
            let motion = Motion {
                flow,
                movement: Movement::Curl,
                clock: unrolled,
                much: 1.0,
                ..Motion::default()
            };
            let face = face.pixels(SIDE).expect("paths");
            let apart = apart(&pixels(&motion), &face);
            assert!(apart < 15.0, "{flow}: {apart}");
        }
    }

    /// The change goes along the groove from its mouth, and is not everywhere at once.
    #[test]
    fn the_end_of_the_groove_changes_after_its_mouth() {
        let half = Motion {
            flow: 0.5,
            ..Motion::default()
        };
        let [fold, line] = [&FACE, &LINE_FACE].map(|it| it.pixels(SIDE).expect("paths"));
        let now = pixels(&half);
        // Where the mouth of the fold is, and the end of both grooves.
        let near = |face: &[u8], (left, top): (usize, usize)| {
            let rows = (top..top + 12).map(|y| y * SIDE as usize + left);
            rows.map(|at| apart(&now[at..at + 16], &face[at..at + 16]))
                .sum::<f32>()
        };
        let (mouth, end) = ((18, 92), (50, 48));
        assert!(near(&line, mouth) < near(&fold, mouth));
        assert!(near(&fold, end) < near(&line, end));
    }

    /// No frame of the change is far from the one before, and the groove is open all the way.
    #[test]
    fn one_shape_becomes_the_other_without_a_jump_or_a_gap() {
        let mut motion = Motion::default();
        motion.step(wish(Shape::Fold, None, false), FRAME);
        let mut before = pixels(&motion);
        let mut seconds = 0.0;
        while motion.rests() != Some(Shape::Line) {
            motion.step(wish(Shape::Line, None, false), FRAME);
            let now = pixels(&motion);
            let moved = apart(&before, &now);
            assert!(moved < 130.0, "{}: {moved}", motion.flow);
            before = now;
            seconds += FRAME;
            assert!(seconds < 5.0, "{motion:?}");
            let groove = groove(motion.flow);
            let count = groove.len() / 2;
            for i in 0..count * 9 / 10 {
                let (a, b) = (groove[i], groove[2 * count - 1 - i]);
                let wide = (a.0 - b.0).hypot(a.1 - b.1);
                assert!(wide > 9.0, "{} {i}: {wide}", motion.flow);
            }
        }
        assert!((2.5..4.0).contains(&seconds), "{seconds}");
    }

    #[test]
    fn it_turns_round_anywhere_and_comes_to_rest() {
        let mut motion = Motion::default();
        let mut most = 0.0f32;
        let mut go = |motion: &mut Motion, shape, seconds: f32| {
            for _ in 0..(seconds / FRAME) as u32 {
                let (flow, speed) = (motion.flow, motion.speed);
                motion.step(wish(shape, None, false), FRAME);
                assert!((motion.flow - flow).abs() < 0.01, "{motion:?}");
                // It only stops at once where it is there, and the shape hardly changes by then.
                if motion.rests().is_none() {
                    most = most.max((motion.speed - speed).abs());
                }
            }
        };
        go(&mut motion, Shape::Fold, 0.1);
        go(&mut motion, Shape::Line, 1.2);
        assert!((0.1..0.9).contains(&motion.flow), "{motion:?}");
        go(&mut motion, Shape::Fold, 3.0);
        assert_eq!(motion.rests(), Some(Shape::Fold));
        assert!(most < 0.1, "{most}");
    }

    #[test]
    fn it_has_its_shape_at_once_if_nothing_may_move() {
        let mut motion = Motion::default();
        motion.step(wish(Shape::Fold, None, false), FRAME);
        for _ in 0..60 {
            motion.step(wish(Shape::Line, None, false), FRAME);
        }
        assert!(motion.is_flowing());
        for shape in [Shape::Fold, Shape::Line] {
            let still = Wish {
                may_flow: false,
                ..wish(shape, None, false)
            };
            motion.step(still, 0.0);
            assert_eq!(motion.rests(), Some(shape));
        }
    }

    /// The numbers get no room for small steps once they are large.
    #[test]
    fn a_movement_that_stays_goes_on_for_ever() {
        let mut motion = Motion::default();
        for _ in 0..200_000 {
            motion.step(wish(Shape::Fold, Some(Movement::Wave), true), 0.05);
        }
        assert!(motion.clock <= Movement::Wave.period(), "{motion:?}");
    }

    #[test]
    fn only_a_movement_that_nobody_chose_changes() {
        let mut seen = Vec::new();
        let mut motion = Motion::default();
        for _ in 0..(120.0 / FRAME) as u32 {
            motion.step(wish(Shape::Fold, None, true), FRAME);
            if seen.last() != Some(&motion.movement) {
                // One is never seen to end.
                assert!(seen.is_empty() || motion.much <= FRAME * 2.0, "{motion:?}");
                seen.push(motion.movement);
            }
            assert_eq!(motion.flow, 0.0);
        }
        assert!((8..=15).contains(&seen.len()), "{seen:?}");
        assert!(Movement::ALL.iter().all(|it| seen.contains(it)), "{seen:?}");

        for _ in 0..(30.0 / FRAME) as u32 {
            motion.step(wish(Shape::Fold, Some(Movement::Curl), true), FRAME);
        }
        assert_eq!(motion.movement, Movement::Curl);
        assert_eq!(motion.much, 1.0);
        // It is calm soon after nobody wants it any more.
        for _ in 0..(0.5 / FRAME) as u32 {
            motion.step(wish(Shape::Fold, Some(Movement::Curl), false), FRAME);
        }
        assert_eq!(motion.rests(), Some(Shape::Fold));
    }

    /// Each movement is seen in both shapes, and none of its frames is far from the one before.
    #[test]
    fn every_movement_is_smooth() {
        for shape in Shape::ALL {
            for movement in Movement::ALL {
                let mut motion = Motion::default();
                let rest = {
                    motion.step(wish(shape, Some(movement), true), 0.0);
                    pixels(&motion)
                };
                let (mut before, mut most) = (rest.clone(), 0.0f32);
                for _ in 0..(6.0 / FRAME) as u32 {
                    motion.step(wish(shape, Some(movement), true), FRAME);
                    if !motion.is_fast(false) {
                        motion.step(wish(shape, Some(movement), true), FRAME);
                    }
                    let now = pixels(&motion);
                    let moved = apart(&before, &now);
                    assert!(moved < 130.0, "{shape:?} {movement:?}: {moved}");
                    most = most.max(apart(&rest, &now));
                    before = now;
                }
                assert!(most > 40.0, "{shape:?} {movement:?}: {most}");
            }
        }
    }

    /// `DUYDAS_LOGO_SHEET=<file>` writes the frames as a picture in the PGM format, to look at.
    #[test]
    fn a_sheet_of_all_frames() {
        let Some(file) = std::env::var_os("DUYDAS_LOGO_SHEET") else {
            return;
        };
        let mut rows = Vec::new();
        let flows = (0..12).map(|i| Motion {
            flow: i as f32 / 11.0,
            ..Motion::default()
        });
        rows.push(flows.collect::<Vec<_>>());
        for movement in Movement::ALL {
            for flow in [0.0, 1.0] {
                let frames = (0..12).map(|i| Motion {
                    flow,
                    movement,
                    clock: movement.period() * i as f32 / 12.0,
                    much: 1.0,
                    ..Motion::default()
                });
                rows.push(frames.collect());
            }
        }
        let side = SIDE as usize;
        let mut sheet = format!("P5 {} {} 255\n", side * 12, side * rows.len()).into_bytes();
        for row in rows {
            let frames: Vec<_> = row.iter().map(pixels).collect();
            for y in 0..side {
                frames
                    .iter()
                    .for_each(|it| sheet.extend(&it[y * side..][..side]));
            }
        }
        std::fs::write(file, sheet).expect("written");
    }
}
