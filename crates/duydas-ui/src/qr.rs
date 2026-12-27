//! QR codes (ISO/IEC 18004) for a short text that a phone is to read off the screen.
//!
//! Only what that takes: bytes, error correction level M, which survives 15 % of damage, and
//! versions up to 20, which hold 666 bytes.

/// Squares of light around the code, without which readers do not find it.
const QUIET: usize = 4;

/// The largest version that is made. A larger one would be hard to read off a screen.
const LAST_VERSION: usize = 20;

/// For each version from 1: how many bytes of error correction a block has at level M, and how
/// many blocks there are (table 9 of the standard).
const BLOCKS: [(usize, usize); LAST_VERSION] = [
    (10, 1),
    (16, 1),
    (26, 1),
    (18, 2),
    (24, 2),
    (16, 4),
    (18, 4),
    (22, 4),
    (22, 5),
    (26, 5),
    (30, 5),
    (22, 8),
    (22, 9),
    (24, 9),
    (24, 10),
    (28, 10),
    (28, 11),
    (26, 13),
    (26, 14),
    (26, 16),
];

/// A code: a square of dark and light squares.
#[derive(Clone, PartialEq, Eq)]
pub struct Code {
    size: usize,
    dark: Vec<bool>,
}

/// What it says may be secret.
impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Code")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Code {
    /// The smallest code for this text, or none if it is too long.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let version = (1..=LAST_VERSION).find(|&version| text.len() <= capacity(version))?;
        let mut drawing = Drawing::new(version);
        drawing.write(&codewords(text.as_bytes(), version));
        let masked = (0..8).map(|mask| drawing.masked(mask));
        masked.min_by_key(penalty)
    }

    /// How many squares a side of the picture has. The outer four are light on each side: without
    /// them readers do not find the code.
    #[must_use]
    pub fn side(&self) -> usize {
        self.size + 2 * QUIET
    }

    /// Whether this square of the picture is dark.
    #[must_use]
    pub fn is_dark_in_picture(&self, x: usize, y: usize) -> bool {
        // Those before the code are past its end then.
        self.is_dark(x.wrapping_sub(QUIET), y.wrapping_sub(QUIET))
    }

    fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.dark[y * self.size + x]
    }
}

/// How many squares are left for data once all that finds and describes the code is drawn.
fn data_squares(version: usize) -> usize {
    let mut squares = (16 * version + 128) * version + 64;
    if version >= 2 {
        let marks = version / 7 + 2;
        squares -= (25 * marks - 10) * marks - 55;
        if version >= 7 {
            squares -= 36;
        }
    }
    squares
}

/// The bytes that a code has for the text and what describes it.
fn data_bytes(version: usize) -> usize {
    let (correction, blocks) = BLOCKS[version - 1];
    data_squares(version) / 8 - correction * blocks
}

/// How many bits say how long the text is.
fn length_bits(version: usize) -> usize {
    if version < 10 { 8 } else { 16 }
}

fn capacity(version: usize) -> usize {
    (data_bytes(version) * 8 - 4 - length_bits(version)) / 8
}

/// The text as it goes into the code: with its length before it, filled up, and each block followed
/// by its error correction, a byte of each block in turn.
fn codewords(text: &[u8], version: usize) -> Vec<u8> {
    let room = data_bytes(version);
    let mut bits = Vec::with_capacity(room * 8);
    let mut push = |value: usize, count: usize| {
        bits.extend((0..count).rev().map(|bit| value >> bit & 1 == 1));
    };
    const BYTES: usize = 0b0100;
    push(BYTES, 4);
    push(text.len(), length_bits(version));
    for &byte in text {
        push(byte.into(), 8);
    }
    // The end is four light bits, or as many as there is room for, and more up to a whole byte.
    let end = (bits.len() + 4).min(room * 8).next_multiple_of(8);
    bits.resize(end, false);
    let bytes = bits.as_chunks::<8>().0.iter();
    let mut data: Vec<u8> = bytes
        .map(|bits| bits.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit)))
        .collect();
    let filling = [0xec, 0x11].into_iter().cycle();
    data.extend(filling.take(room - data.len()));

    let (correction, count) = BLOCKS[version - 1];
    let divisor = divisor(correction);
    // The last blocks are a byte longer if it does not come out even.
    let (short, longer) = (room / count, room % count);
    let mut rest = data.as_slice();
    let blocks: Vec<(&[u8], Vec<u8>)> = (0..count)
        .map(|block| {
            let length = short + usize::from(block >= count - longer);
            let (block, after) = rest.split_at(length);
            rest = after;
            (block, remainder(block, &divisor))
        })
        .collect();
    let data = (0..=short).flat_map(|at| blocks.iter().filter_map(move |(data, _)| data.get(at)));
    let correction = (0..correction).flat_map(|at| blocks.iter().map(move |(_, more)| &more[at]));
    data.chain(correction).copied().collect()
}

/// In the field of 256 elements with the polynomial x⁸ + x⁴ + x³ + x² + 1.
fn multiply(a: u8, b: u8) -> u8 {
    (0..8).rev().fold(0_u8, |product, bit| {
        let doubled = (product << 1) ^ ((product >> 7) * 0x1d);
        doubled ^ ((b >> bit & 1) * a)
    })
}

/// The product of (x - 2⁰)(x - 2¹)…, without its first factor, which is 1.
fn divisor(degree: usize) -> Vec<u8> {
    let mut factors = vec![0; degree];
    factors[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for at in 0..degree {
            let next = factors.get(at + 1).copied().unwrap_or(0);
            factors[at] = multiply(factors[at], root) ^ next;
        }
        root = multiply(root, 2);
    }
    factors
}

fn remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut rest = vec![0; divisor.len()];
    for byte in data {
        let factor = byte ^ rest[0];
        rest.rotate_left(1);
        rest[divisor.len() - 1] = 0;
        for (rest, &divisor) in rest.iter_mut().zip(divisor) {
            *rest ^= multiply(divisor, factor);
        }
    }
    rest
}

struct Drawing {
    version: usize,
    code: Code,
    /// What finds and describes the code. No mask changes it.
    is_fixed: Vec<bool>,
}

impl Drawing {
    fn new(version: usize) -> Self {
        let size = 17 + 4 * version;
        let mut drawing = Self {
            version,
            code: Code {
                size,
                dark: vec![false; size * size],
            },
            is_fixed: vec![false; size * size],
        };
        for at in 0..size {
            drawing.fix(at, 6, at % 2 == 0);
            drawing.fix(6, at, at % 2 == 0);
        }
        for (x, y) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            drawing.square(x, y, 4, |ring| ring != 2 && ring != 4);
        }
        let marks = marks(version);
        let (first, last) = (marks.first().copied(), marks.last().copied());
        for &x in &marks {
            for &y in &marks {
                let (x_at, y_at) = (Some(x), Some(y));
                let is_corner = (x_at == first && (y_at == first || y_at == last))
                    || (x_at == last && y_at == first);
                if !is_corner {
                    drawing.square(x, y, 2, |ring| ring != 1);
                }
            }
        }
        // The place for them; what they say depends on the mask.
        drawing.describe(0);
        drawing
    }

    fn fix(&mut self, x: usize, y: usize, dark: bool) {
        let at = y * self.code.size + x;
        self.code.dark[at] = dark;
        self.is_fixed[at] = true;
    }

    /// Rings around a middle, as far as they are in the code.
    fn square(&mut self, x: usize, y: usize, rings: usize, is_dark: fn(usize) -> bool) {
        let last = self.code.size - 1;
        for to_y in y.saturating_sub(rings)..=(y + rings).min(last) {
            for to_x in x.saturating_sub(rings)..=(x + rings).min(last) {
                let ring = to_x.abs_diff(x).max(to_y.abs_diff(y));
                self.fix(to_x, to_y, is_dark(ring));
            }
        }
    }

    /// The level and the mask twice, and the version twice if the code is large.
    fn describe(&mut self, mask: usize) {
        let size = self.code.size;
        let bits = format_bits(mask);
        let is_dark = |bit: usize| bits >> bit & 1 == 1;
        for bit in 0..15 {
            // Around the first corner, past the line of dots.
            let (x, y) = match bit {
                0..=5 => (8, bit),
                6 | 7 => (8, bit + 1),
                8 => (7, 8),
                _ => (14 - bit, 8),
            };
            self.fix(x, y, is_dark(bit));
            let (x, y) = if bit < 8 {
                (size - 1 - bit, 8)
            } else {
                (8, size - 15 + bit)
            };
            self.fix(x, y, is_dark(bit));
        }
        self.fix(8, size - 8, true);
        if self.version >= 7 {
            let bits = version_bits(self.version);
            for bit in 0..18 {
                let (along, across) = (bit / 3, size - 11 + bit % 3);
                let is_dark = bits >> bit & 1 == 1;
                self.fix(across, along, is_dark);
                self.fix(along, across, is_dark);
            }
        }
    }

    /// Two columns at a time from the right, up and down in turn, past what is fixed.
    fn write(&mut self, bytes: &[u8]) {
        let size = self.code.size;
        let mut bits = bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1));
        let columns = (7..size).rev().step_by(2).chain([5, 3, 1]);
        for (n, right) in columns.enumerate() {
            for step in 0..size {
                let y = if n % 2 == 0 { size - 1 - step } else { step };
                for x in [right, right - 1] {
                    let at = y * size + x;
                    if !self.is_fixed[at] {
                        // A few squares can be left over.
                        self.code.dark[at] = bits.next().unwrap_or(false);
                    }
                }
            }
        }
    }

    fn masked(&mut self, mask: usize) -> Code {
        self.describe(mask);
        let mut code = self.code.clone();
        for y in 0..code.size {
            for x in 0..code.size {
                let at = y * code.size + x;
                code.dark[at] ^= !self.is_fixed[at] && is_turned(mask, x, y);
            }
        }
        code
    }
}

/// Where the middles of the small marks are, in both directions.
fn marks(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let count = version / 7 + 2;
    let step = (version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
    let last = version * 4 + 10;
    let others = (0..count - 1).rev().map(|n| last - n * step);
    [6].into_iter().chain(others).collect()
}

/// Whether the mask turns this square around (table 10).
fn is_turned(mask: usize, x: usize, y: usize) -> bool {
    0 == match mask {
        0 => (x + y) % 2,
        1 => y % 2,
        2 => x % 3,
        3 => (x + y) % 3,
        4 => (x / 3 + y / 2) % 2,
        5 => x * y % 2 + x * y % 3,
        6 => (x * y % 2 + x * y % 3) % 2,
        _ => ((x + y) % 2 + x * y % 3) % 2,
    }
}

/// Level M, which is written as 00, and the mask, with ten bits that correct them (annex C).
fn format_bits(mask: usize) -> usize {
    let rest = (0..10).fold(mask, |rest, _| (rest << 1) ^ ((rest >> 9) * 0x537));
    (mask << 10 | rest) ^ 0x5412
}

/// The version with twelve bits that correct it (annex D).
fn version_bits(version: usize) -> usize {
    let rest = (0..12).fold(version, |rest, _| (rest << 1) ^ ((rest >> 11) * 0x1f25));
    version << 12 | rest
}

/// How hard a code is to read: long runs, blocks, what looks like a corner, and much more of one
/// color than of the other (table 11).
fn penalty(code: &Code) -> usize {
    let size = code.size;
    let mut penalty = 0;
    for turned in [false, true] {
        for line in 0..size {
            let at = |along: usize| {
                let (x, y) = if turned { (line, along) } else { (along, line) };
                code.is_dark(x, y)
            };
            let mut run = 0;
            for along in 0..size {
                run = if along > 0 && at(along) == at(along - 1) {
                    run + 1
                } else {
                    1
                };
                penalty += match run {
                    5 => 3,
                    6.. => 1,
                    _ => 0,
                };
            }
            // Dark, light, three dark, light and dark, with four light ones on one side.
            const CORNER: [bool; 7] = [true, false, true, true, true, false, true];
            for start in 0..size - 6 {
                let is_corner = (0..7).all(|n| at(start + n) == CORNER[n]);
                // What is outside the code is light.
                let is_light = |from: usize| (from..from + 4).all(|n| n >= size || !at(n));
                let before = start < 4 || is_light(start - 4);
                let before = before && (0..start.min(4)).all(|n| !at(start - 1 - n));
                let sides = usize::from(before) + usize::from(is_light(start + 7));
                penalty += usize::from(is_corner) * sides * 40;
            }
        }
    }
    for y in 1..size {
        for x in 1..size {
            let is_dark = code.is_dark(x, y);
            let others = [(x - 1, y), (x, y - 1), (x - 1, y - 1)];
            let is_block = others.iter().all(|&(x, y)| code.is_dark(x, y) == is_dark);
            penalty += usize::from(is_block) * 3;
        }
    }
    let dark = code.dark.iter().filter(|&&dark| dark).count();
    let all = size * size;
    penalty + (dark * 20).abs_diff(all * 10) / all * 10
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads what is in a code, and checks what corrects errors. Where the marks are, the blocks and
    /// the masks come from the functions above, so it does not notice if those are wrong.
    fn read(code: &Code) -> Vec<u8> {
        let size = code.size;
        let version = (size - 17) / 4;
        let format = [0, 1, 2, 3, 4, 5, 7, 8].map(|y| (8, y)).into_iter();
        let format = format.chain([7, 5, 4, 3, 2, 1, 0].map(|x| (x, 8)));
        let bits = format.enumerate().fold(0, |bits, (n, (x, y))| {
            bits | usize::from(code.is_dark(x, y)) << n
        });
        let mask = (0..8).find(|&mask| FORMATS[mask] == bits).expect("a mask");
        let fixed = Drawing::new(version).is_fixed;
        let mut bits = Vec::new();
        let mut right = size - 1;
        let mut is_up = true;
        loop {
            for step in 0..size {
                let y = if is_up { size - 1 - step } else { step };
                for x in [right, right - 1] {
                    if !fixed[y * size + x] {
                        bits.push(code.is_dark(x, y) != is_turned(mask, x, y));
                    }
                }
            }
            is_up = !is_up;
            right = match right {
                1 => break,
                8 => 5,
                _ => right - 2,
            };
        }
        let bytes: Vec<u8> = bits
            .as_chunks::<8>()
            .0
            .iter()
            .map(|bits| bits.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit)))
            .collect();
        let (correction, count) = BLOCKS[version - 1];
        assert_eq!(bytes.len(), data_squares(version) / 8);
        let room = bytes.len() - correction * count;
        let mut blocks = vec![Vec::<u8>::new(); count];
        let (short, longer) = (room / count, room % count);
        let (data, more) = bytes.split_at(room);
        let (even, last) = data.split_at(short * count);
        for (at, &byte) in even.iter().enumerate() {
            blocks[at % count].push(byte);
        }
        for (at, &byte) in last.iter().enumerate() {
            blocks[count - longer + at].push(byte);
        }
        let mut data: Vec<u8> = Vec::new();
        for (n, block) in blocks.iter().enumerate() {
            data.extend(block);
            let more = more.iter().skip(n).step_by(count);
            let whole: Vec<u8> = block.iter().chain(more).copied().collect();
            // Every root of the divisor is one of the whole block too.
            let mut root = 1;
            for _ in 0..correction {
                let value = whole
                    .iter()
                    .fold(0, |value, byte| multiply(value, root) ^ byte);
                assert_eq!(value, 0);
                root = multiply(root, 2);
            }
        }
        let bit = |at: usize| usize::from(data[at / 8] >> (7 - at % 8) & 1);
        let number = |at: usize, count: usize| (at..at + count).fold(0, |n, at| n << 1 | bit(at));
        assert_eq!(number(0, 4), 0b0100);
        let length = length_bits(version);
        let text = (0..number(4, length)).map(|n| number(4 + length + 8 * n, 8) as u8);
        text.collect()
    }

    /// Table C.1 for level M.
    const FORMATS: [usize; 8] = [
        0x5412, 0x5125, 0x5e7c, 0x5b4b, 0x45f9, 0x40ce, 0x4f97, 0x4aa0,
    ];

    #[test]
    fn the_numbers_are_those_of_the_standard() {
        assert_eq!(std::array::from_fn(format_bits), FORMATS);
        let versions = [7, 8, 14, 20].map(version_bits);
        assert_eq!(versions, [0x07c94, 0x085bc, 0x0e60d, 0x149a6]);
        assert_eq!(marks(1), []);
        assert_eq!(marks(2), [6, 18]);
        assert_eq!(marks(7), [6, 22, 38]);
        assert_eq!(marks(15), [6, 26, 48, 70]);
        assert_eq!(marks(20), [6, 34, 62, 90]);
        // Table 7, in bytes at level M.
        let most = [
            14, 26, 42, 62, 84, 106, 122, 152, 180, 213, 251, 287, 331, 362, 412, 450, 504, 560,
            624, 666,
        ];
        assert_eq!(std::array::from_fn(|n| capacity(n + 1)), most);
        // Annex A: the divisor of degree 10, as powers of two.
        let mut powers = [0_u8; 256];
        let mut value = 1;
        for power in 0..255 {
            powers[usize::from(value)] = power;
            value = multiply(value, 2);
        }
        let factors = divisor(10);
        let factors: Vec<_> = factors.iter().map(|&f| powers[usize::from(f)]).collect();
        assert_eq!(factors, [251, 67, 46, 61, 118, 70, 64, 94, 32, 45]);
    }

    #[test]
    fn each_length_can_be_read() {
        let text: String = ('!'..='~').cycle().take(667).collect();
        let mut sizes = Vec::new();
        for length in (0..=666).step_by(7).chain([14, 15, 26, 27, 213, 214, 666]) {
            let text = &text[..length];
            let code = Code::new(text).expect("room");
            assert_eq!(read(&code), text.as_bytes(), "{length}");
            sizes.push(code.size);
        }
        sizes.sort_unstable();
        sizes.dedup();
        assert_eq!(sizes, (21..=97).step_by(4).collect::<Vec<_>>());
        assert_eq!(Code::new(&text), None);
        let text = "çay, 日本語";
        assert_eq!(read(&Code::new(text).expect("room")), text.as_bytes());
    }

    /// The reader above takes from the encoder where the marks are, so it would not notice if they
    /// were wrong. This is a number for every square of these codes, and `zbar` read all of them.
    #[test]
    fn the_codes_are_those_that_another_reader_has_read() {
        // Letters in order make every code much alike, and one mask is never taken then.
        let letters = (0..666_u32).scan(1_u32, |state, _| {
            *state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            Some(char::from(b'!' + (*state >> 16) as u8 % 94))
        });
        let all: String = letters.collect();
        let mut number = 0xcbf2_9ce4_8422_2325_u64;
        let mut masks = [false; 8];
        for version in 1..=LAST_VERSION {
            // The small ones are quick, and with these every mask is taken.
            for less in (0..10).step_by(if version < 7 { 1 } else { 9 }) {
                let code = Code::new(&all[..capacity(version) - less]).expect("room");
                let side = code.side();
                for at in 0..side * side {
                    let is_dark = code.is_dark_in_picture(at % side, at / side);
                    number = (number ^ u64::from(is_dark)).wrapping_mul(0x0100_0000_01b3);
                }
                let bits =
                    (0..3).fold(0, |bits, x| bits | usize::from(code.is_dark(4 - x, 8)) << x);
                masks[bits ^ 0b101] = true;
            }
        }
        assert_eq!(masks, [true; 8]);
        assert_eq!(number, 0xe103_b882_7e5c_3a82);
    }

    #[test]
    fn it_is_light_around_the_code() {
        let code = Code::new("x").expect("room");
        assert_eq!(code.side(), 21 + 8);
        for along in 0..code.side() {
            for edge in [0, 3, 25, 28] {
                assert!(!code.is_dark_in_picture(along, edge));
                assert!(!code.is_dark_in_picture(edge, along));
            }
        }
        // Three corners have a mark.
        for (x, y) in [(4, 4), (24, 4), (4, 24)] {
            assert!(code.is_dark_in_picture(x, y));
        }
    }

    #[test]
    fn what_is_hard_to_read_is_told_from_what_is_not() {
        let of = |size: usize, is_dark: fn(usize, usize) -> bool| {
            let squares = (0..size * size).map(|at| is_dark(at % size, at / size));
            penalty(&Code {
                size,
                dark: squares.collect(),
            })
        };
        // Neither runs nor blocks, and as many of each as can be.
        assert_eq!(of(21, |x, y| (x + y) % 2 == 0), 0);
        // 42 runs of 21, 400 blocks, and all of one color.
        assert_eq!(of(21, |_, _| true), 42 * (3 + 16) + 400 * 3 + 100);
        // One row looks like a corner, with light on both sides. The other lines are light but for
        // the columns that cross it.
        let corner = of(21, |x, y| y == 10 && [7, 9, 10, 11, 13].contains(&x));
        let dots = of(21, |x, y| y == 10 && [7, 9, 10, 12, 13].contains(&x));
        assert_eq!(corner, dots + 80);
    }

    #[test]
    fn what_it_says_is_not_in_the_debug_output() {
        let code = Code::new("gizli").expect("room");
        assert_eq!(format!("{code:?}"), "Code { size: 21, .. }");
    }
}
