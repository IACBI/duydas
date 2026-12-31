//! What is behind signing in: small ears all over the window that turn to whatever is to be heard
//! (ADR 0124).

use std::cell::RefCell;
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

use duydas_toolkit::{
    AccessCx, Color, DrawCx, Element, Event, EventCx, LayoutCx, Limits, Node, OverlayCx, Point,
    Rect, Size, Stamp, Status, Widget, places,
};

/// One ear, as a line from its mouth into the ear. It hears from its left and below.
const EAR: &str =
    "M2 17C8 17 7 12.5 11 10.5C16 8 14.5 1 8.5 1C3.5 1 2 5.5 3.6 8.4C5 10.8 9 9.6 8.6 6.6";
/// The point that it turns around.
const MIDDLE: Point = Point { x: 8.0, y: 9.0 };
const LINE_WIDTH: f32 = 1.5;
/// A square around it, whichever way it is turned.
const SIDE: f32 = 26.0;
/// It is drawn once for each of these directions. From one to the next no part of it goes further than a
/// quarter of a logical pixel.
const DIRECTIONS: u16 = 256;

/// How far apart they are in a row, and how far each may be from its place.
const APART: f32 = 62.0;
const ROW: f32 = APART * 0.86;
const ASTRAY: f32 = 17.0;
/// The space around whatever is in front of them, and how far from there they are seen in full.
const CLEAR: f32 = 14.0;
const FADE: f32 = 30.0;

/// The part of the empty room that is above the content.
const ABOVE_MIDDLE: f32 = 0.42;

/// How fast a sound goes, in logical pixels a second, and how long it is.
const SPEED: f32 = 430.0;
const LENGTH: f32 = 560.0;
/// More than these at once would only be noise.
const MOST_SOUNDS: usize = 5;
/// How near the pointer has to be to be heard, and to be heard in full.
const NEAR: f32 = 230.0;
const CLOSE: f32 = 110.0;

const FRAME: Duration = Duration::from_millis(33);
/// While they all rest it only looks whether the pointer is there or a sound is due.
const WATCH: Duration = Duration::from_millis(120);
/// After a pause they go on where they were.
const LONGEST_STEP: f32 = 0.05;

/// `content` in the middle, with the ears behind it, wherever it leaves room for them.
pub(crate) struct Ears<'a, M> {
    content: Element<'a, M>,
    color: Color,
    /// Another number than before is a sound from where the user types.
    typed: u64,
}

/// See [`Ears`].
pub(crate) fn ears<'a, M>(
    content: impl Into<Element<'a, M>>,
    color: Color,
    typed: u64,
) -> Ears<'a, M> {
    Ears {
        content: content.into(),
        color,
        typed,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Ear {
    at: Point,
    /// The direction it has while there is nothing to hear.
    rest: f32,
    direction: f32,
    /// How fast it turns.
    speed: f32,
    /// Some are quicker than others.
    quick: f32,
    /// How much it listens, 0 to 1.
    heeds: f32,
    /// How much is to be seen of it where it is.
    seen: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sound {
    from: Point,
    /// How far it has got.
    reach: f32,
}

#[derive(Debug, Default)]
struct Crowd {
    size: Size,
    columns: usize,
    ears: Vec<Ear>,
    sounds: Vec<Sound>,
    /// The next step changes something that can be seen.
    moves: bool,
    /// Until the next sound that nobody made, in seconds.
    pause: f32,
    chance: u32,
}

/// A number from 0 to 1 that is always the same one for `of`.
fn odd(of: u32) -> f32 {
    let mut x = of.wrapping_add(0x9E37_79B9);
    x = (x ^ (x >> 16)).wrapping_mul(0x21F0_AAAD);
    x = (x ^ (x >> 15)).wrapping_mul(0x735A_2D97);
    ((x ^ (x >> 15)) >> 8) as f32 / 16_777_216.0
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The same turn by the shorter way round.
fn shorter(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

fn distance(a: Point, b: Point) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl Crowd {
    /// Has as many as fit. Those that were there stay as they are.
    fn fill(&mut self, size: Size) {
        if self.size == size {
            return;
        }
        let first = self.size == Size::default();
        let count = |length: f32, each: f32| (length.clamp(0.0, 16_384.0) / each) as usize + 2;
        let (columns, rows) = (count(size.width, APART), count(size.height, ROW));
        let mut ears = Vec::with_capacity(columns * rows);
        for row in 0..rows {
            for column in 0..columns {
                let known = (column < self.columns).then_some(row * self.columns + column);
                let known = known.and_then(|it| self.ears.get(it));
                ears.push(known.copied().unwrap_or_else(|| Ear::new(row, column)));
            }
        }
        (self.size, self.columns, self.ears) = (size, columns, ears);
        if first {
            self.pause = 1.2;
        }
    }

    fn hear(&mut self, from: Point) {
        if self.sounds.len() == MOST_SOUNDS {
            self.sounds.remove(0);
        }
        self.sounds.push(Sound { from, reach: 0.0 });
    }

    fn chance(&mut self) -> f32 {
        self.chance = self.chance.wrapping_add(1);
        odd(self.chance)
    }

    /// Goes on by this many seconds.
    fn step(&mut self, seconds: f32, pointer: Option<Point>) {
        self.pause -= seconds;
        if self.pause <= 0.0 {
            // From one of the sides, as there is something in the middle.
            let (side, along, wait) = (self.chance(), self.chance(), self.chance());
            let x = if side < 0.5 {
                side * 0.4
            } else {
                0.6 + side * 0.4
            };
            let y = 0.1 + along * 0.7;
            self.hear(Point::new(self.size.width * x, self.size.height * y));
            self.pause = 9.0 + wait * 7.0;
        }
        // One long step would throw them round.
        let seconds = seconds.min(LONGEST_STEP);
        let (right, bottom) = (self.size.width, self.size.height);
        self.sounds.retain_mut(|it| {
            it.reach += SPEED * seconds;
            // To the corner that is furthest from it. The window may have become smaller since.
            let x = it.from.x.max(right - it.from.x);
            let y = it.from.y.max(bottom - it.from.y);
            it.reach < x.hypot(y) + LENGTH
        });
        self.moves = !self.sounds.is_empty();
        for ear in &mut self.ears {
            if ear.seen == 0.0 {
                ear.calm();
                continue;
            }
            let mut heard = None;
            let mut much: f32 = 0.0;
            for sound in &self.sounds {
                let behind = sound.reach - distance(ear.at, sound.from);
                if behind > 0.0 && behind < LENGTH {
                    heard = Some(sound.from);
                    much = much.max((behind / 60.0).min(1.0));
                }
            }
            // The pointer is what is nearest.
            if let Some(pointer) = pointer {
                let far = distance(ear.at, pointer);
                if far < NEAR {
                    heard = Some(pointer);
                    much = much.max(ease((NEAR - far) / (NEAR - CLOSE)));
                }
            }
            self.moves |= ear.step(seconds, heard, much);
        }
    }

    /// Has them all rest at once.
    fn calm(&mut self) {
        self.sounds.clear();
        self.moves = false;
        self.ears.iter_mut().for_each(Ear::calm);
    }

    /// Finds out how much is to be seen of each, where the crowd is at `corner`.
    fn look(&mut self, corner: Point, view: Rect, in_front: &[Rect]) {
        for ear in &mut self.ears {
            let at = Point::new(corner.x + ear.at.x, corner.y + ear.at.y);
            let is_in_view = at.x + SIDE > view.x
                && at.x - SIDE < view.right()
                && at.y + SIDE > view.y
                && at.y - SIDE < view.bottom();
            ear.seen = if is_in_view { seen(at, in_front) } else { 0.0 };
        }
    }
}

impl Ear {
    fn new(row: usize, column: usize) -> Self {
        let number = (row as u32) << 16 | (column as u32) << 2;
        let astray = |which: u32| (odd(number | which) - 0.5) * ASTRAY;
        let every_other = if row % 2 == 1 { APART / 2.0 } else { 0.0 };
        let rest = (odd(number | 2) - 0.5) * 0.9;
        Self {
            at: Point::new(
                column as f32 * APART + every_other - 10.0 + astray(0),
                row as f32 * ROW - 10.0 + astray(1),
            ),
            rest,
            direction: rest,
            speed: 0.0,
            quick: 0.85 + odd(number | 3) * 0.35,
            heeds: 0.0,
            seen: 1.0,
        }
    }

    fn calm(&mut self) {
        (self.direction, self.speed, self.heeds) = (self.rest, 0.0, 0.0);
    }

    /// Whether anything of it went on.
    fn step(&mut self, seconds: f32, heard: Option<Point>, much: f32) -> bool {
        // Where its mouth is while it is not turned.
        const FACES: (f32, f32) = (-6.0, 8.0);
        let (goal, pull) = match heard {
            Some(from) => {
                let to = (from.y - self.at.y).atan2(from.x - self.at.x);
                (to - FACES.1.atan2(FACES.0), 9.0)
            }
            None => (self.rest, 2.6),
        };
        let (left, pull) = (shorter(goal - self.direction), pull * self.quick);
        self.speed += (left * pull * pull - self.speed * 2.0 * pull) * seconds;
        self.direction = shorter(self.direction + self.speed * seconds);
        let haste = if much > self.heeds { 9.0 } else { 1.5 };
        self.heeds += (much - self.heeds) * (seconds * haste).min(1.0);
        // What nobody could see any more is over.
        let is_there = shorter(goal - self.direction).abs() < 0.01 && self.speed.abs() < 0.02;
        if is_there && (much - self.heeds).abs() < 0.01 {
            (self.direction, self.speed, self.heeds) = (goal, 0.0, much);
            return false;
        }
        true
    }

    /// Which of the drawings shows it.
    fn drawn(&self) -> u16 {
        let part = self.direction.rem_euclid(TAU) / TAU;
        (part * f32::from(DIRECTIONS)).round() as u16 % DIRECTIONS
    }
}

/// How much is to be seen of one that is here: nothing where it would be behind something.
fn seen(at: Point, in_front: &[Rect]) -> f32 {
    let far = |it: &Rect| {
        let x = (it.x - at.x).max(at.x - it.right()).max(0.0);
        let y = (it.y - at.y).max(at.y - it.bottom()).max(0.0);
        x.hypot(y)
    };
    let nearest = in_front.iter().map(far).fold(f32::INFINITY, f32::min);
    ease((nearest - CLEAR) / FADE)
}

#[derive(Debug, Default)]
struct State {
    crowd: Crowd,
    typed: u64,
    last: Option<Instant>,
    /// One for each direction in which one was shown, at this scale.
    stamps: Vec<Option<Stamp>>,
    scale: f32,
}

impl<M> Ears<'_, M> {
    fn draw_ears(&self, cx: &mut DrawCx<'_>, node: &Node, content: &Node, state: &mut State) {
        let bounds = node.bounds();
        let inside = |it: Point| Point::new(it.x - bounds.x, it.y - bounds.y);
        state.crowd.fill(bounds.size());
        let in_front: Vec<_> = content.children().iter().map(Node::bounds).collect();
        let corner = Point::new(bounds.x, bounds.y);
        state.crowd.look(corner, cx.view(), &in_front);
        let is_typed = std::mem::replace(&mut state.typed, self.typed) != self.typed;
        if cx.may_move() {
            if is_typed && let Some(field) = cx.focused_in(node) {
                let middle = Point::new(field.x + field.width / 2.0, field.y + field.height / 2.0);
                state.crowd.hear(inside(middle));
            }
            let since = state.last.map(|it| cx.now().saturating_duration_since(it));
            // Whatever is in front of them may have more frames.
            if since.is_none_or(|it| it >= FRAME * 3 / 4) {
                let seconds = since.map_or(0.0, |it| it.as_secs_f32().min(1.0));
                state.crowd.step(seconds, cx.pointer().map(inside));
                state.last = Some(cx.now());
            }
            cx.draw_again_in(if state.crowd.moves { FRAME } else { WATCH });
        } else {
            state.crowd.calm();
            state.last = None;
        }

        if state.scale != cx.scale() {
            state.scale = cx.scale();
            state.stamps.clear();
        }
        state.stamps.resize_with(usize::from(DIRECTIONS), || None);
        for ear in &state.crowd.ears {
            let at = Point::new(corner.x + ear.at.x, corner.y + ear.at.y);
            let alpha = (ear.seen * (0.17 + 0.5 * ear.heeds) * 255.0) as u8;
            if alpha == 0 {
                continue;
            }
            let direction = ear.drawn();
            let stamp = &mut state.stamps[usize::from(direction)];
            let stamp = stamp.get_or_insert_with(|| turned(cx, direction));
            let at = Point::new(at.x - SIDE / 2.0, at.y - SIDE / 2.0);
            cx.stamp(stamp, at, self.color.with_alpha(alpha));
        }
    }
}

/// The drawing for this direction.
fn turned(cx: &mut DrawCx<'_>, direction: u16) -> Stamp {
    let (sin, cos) = (f32::from(direction) / f32::from(DIRECTIONS) * TAU).sin_cos();
    let line: Vec<_> = places(EAR)
        .unwrap_or_default()
        .into_iter()
        .map(|(x, y)| {
            let (x, y) = (x - MIDDLE.x, y - MIDDLE.y);
            let turned = (x * cos - y * sin, x * sin + y * cos);
            let middle = SIDE / 2.0;
            ((middle + turned.0, middle + turned.1), LINE_WIDTH)
        })
        .collect();
    cx.make_stamp(SIDE, |sketch| sketch.line(&line, false))
}

impl<M> Widget<M> for Ears<'_, M> {
    fn layout(&self, cx: &mut LayoutCx<'_>, limits: &Limits) -> Node {
        cx.state::<RefCell<State>>();
        let id = cx.child_id(&self.content);
        let mut content = cx.layout_child(id, &self.content, &limits.loose());
        let size = limits.clamp(content.size());
        // What is a little above the middle looks as if it were in it.
        let room = (size.height - content.size().height).max(0.0);
        content.move_to(0.0, (room * ABOVE_MIDDLE).floor());
        Node::with_children(size, vec![content])
    }

    fn draw(&self, cx: &mut DrawCx<'_>, node: &Node) {
        let [content] = node.children() else {
            return;
        };
        let kept = cx.state::<RefCell<State>>(node);
        if let Some(mut state) = kept.and_then(|it| {
            it.try_borrow_mut()
                .ok()
                .map(|mut it| std::mem::take(&mut *it))
        }) {
            self.draw_ears(cx, node, content, &mut state);
            if let Some(kept) = cx.state::<RefCell<State>>(node) {
                *kept.borrow_mut() = state;
            }
        }
        cx.draw_child(&self.content, content);
    }

    fn event(&self, cx: &mut EventCx<'_, M>, node: &Node, event: &Event) -> Status {
        cx.forward(std::slice::from_ref(&self.content), node.children(), event)
    }

    fn overlay<'b>(&'b self, cx: &OverlayCx<'_>, node: &Node) -> Option<Element<'b, M>> {
        cx.forward(std::slice::from_ref(&self.content), node.children())
    }

    fn access(&self, cx: &mut AccessCx<'_>, node: &Node) {
        cx.forward(std::slice::from_ref(&self.content), node);
    }
}

impl<'a, M: 'a> From<Ears<'a, M>> for Element<'a, M> {
    fn from(ears: Ears<'a, M>) -> Self {
        Element::new(ears)
    }
}

#[cfg(test)]
mod tests;
