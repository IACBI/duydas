use std::iter::repeat_n;

use super::*;

#[test]
fn the_checksum_is_the_known_one() {
    assert_eq!(adler32(b""), 1);
    assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    // As the standard has it, for what does and does not fill whole blocks.
    let data: Vec<_> = (0..12_000_u32).map(|n| ((n * n) >> 3) as u8).collect();
    for length in (0..70).chain([5551, 5552, 5553, 11_104, 12_000]) {
        let (mut a, mut b) = (1, 0);
        for byte in &data[..length] {
            a = (a + u32::from(*byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        assert_eq!(adler32(&data[..length]), b << 16 | a, "{length}");
    }
    // The sums do not overflow.
    assert_eq!(adler32(&[255; 100_000]), 0x149a_302c);
}

/// The same numbers each time, as in the program that made the files.
fn random(mut state: u64) -> impl FnMut() -> u64 {
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

fn words() -> Vec<u8> {
    const WORDS: [&str; 8] = [
        "red ",
        "green ",
        "blue ",
        "alpha ",
        "gamma\n",
        "0123456789",
        "zz",
        ".",
    ];
    let mut random = random(1);
    let mut out = Vec::new();
    while out.len() < 6000 {
        out.extend_from_slice(WORDS[random() as usize % 8].as_bytes());
    }
    out
}

fn runs() -> Vec<u8> {
    let mut random = random(2);
    let mut out = Vec::new();
    while out.len() < 6000 {
        let value = random();
        let end = out.len() + 1 + (value >> 8) as usize % 700;
        out.resize(end, value as u8);
    }
    out
}

/// Each value half as often as the one before it, so that the codes are of many lengths.
fn skewed() -> Vec<u8> {
    let mut random = random(3);
    let values = (0..3000).map(|_| (random() | 1 << 40).trailing_zeros() + 1);
    values.map(|value| (value * 7) as u8).collect()
}

/// The end is as far from the start as it may be.
fn far() -> Vec<u8> {
    let mut start: Vec<_> = (0..=255).collect();
    start.extend_from_slice(b"the start of it all");
    let mut out = start.clone();
    out.resize(32_768, 0);
    out.extend(start);
    out
}

/// What zlib-ng packed, with codes of the block's own and with the fixed ones, only by repeating
/// the last byte, and without any matches.
#[test]
fn what_zlib_packs_is_unpacked() {
    let short = words()[..1500].to_vec();
    let files: [(&str, &[u8], Vec<u8>); 5] = [
        ("words", include_bytes!("streams/words.zz"), words()),
        ("fixed", include_bytes!("streams/words-fixed.zz"), short),
        ("runs", include_bytes!("streams/runs.zz"), runs()),
        ("skewed", include_bytes!("streams/skewed.zz"), skewed()),
        ("far", include_bytes!("streams/far.zz"), far()),
    ];
    for (name, packed, expected) in files {
        let length = expected.len();
        let unpacked = zlib(packed, length).expect(name);
        assert!(unpacked == expected, "{name}");
        assert_eq!(unpacked.capacity(), length, "{name}");
        // What follows does not count.
        assert!(zlib(&[packed, &[1, 2, 3]].concat(), length).is_ok());
        for wrong in [0, length - 1, length + 1, usize::MAX] {
            assert_eq!(zlib(packed, wrong), Err(Error::Damaged), "{name}, {wrong}");
        }
        for end in 0..packed.len() {
            let cut = zlib(&packed[..end], length);
            assert_eq!(cut, Err(Error::CutOff), "{name}, {end}");
        }
        for place in 0..packed.len() {
            let mut packed = packed.to_vec();
            packed[place] ^= 1 << (place % 8);
            // It may be another way to write the same.
            let unpacked = zlib(&packed, length);
            assert!(
                unpacked.is_err() || unpacked == Ok(expected.clone()),
                "{name}, {place}"
            );
        }
    }
}

/// Writes bits as [`Bits`] reads them.
#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    count: usize,
}

impl Writer {
    /// A number, its lowest bit first.
    fn number(mut self, value: usize, bits: usize) -> Self {
        for bit in 0..bits {
            if self.count.is_multiple_of(8) {
                self.out.push(0);
            }
            let last = self.out.len() - 1;
            self.out[last] |= ((value >> bit & 1) as u8) << (self.count % 8);
            self.count += 1;
        }
        self
    }

    /// A code, its highest bit first.
    fn code(self, code: usize, bits: usize) -> Self {
        self.number(code.reverse_bits() >> (usize::BITS as usize - bits), bits)
    }

    /// The start of the last block with codes of its own. Only the numbers from 0 to 15 have codes
    /// for lengths, of 4 bits each.
    fn own(literals: usize, distances: usize) -> Self {
        let start = Self::default().number(1, 1).number(2, 2);
        let mut start = start.number(literals - 257, 5).number(distances - 1, 5);
        start = start.number(15, 4);
        for symbol in ORDER {
            start = start.number(if symbol < 16 { 4 } else { 0 }, 3);
        }
        start
    }

    fn lengths(self, lengths: &[usize]) -> Self {
        lengths
            .iter()
            .fold(self, |all, length| all.code(*length, 4))
    }

    fn unpack(self, expected: &[u8]) -> Result<(), Error> {
        let mut packed = vec![0x78, 0x01];
        packed.extend(self.out);
        packed.extend(adler32(expected).to_be_bytes());
        // So that the end is not what is missing.
        packed.extend([0; 16]);
        let out = zlib(&packed, expected.len())?;
        assert_eq!(out, expected);
        Ok(())
    }
}

/// The last block with the fixed codes, `a` in it already.
fn fixed() -> Writer {
    let start = Writer::default().number(1, 1).number(1, 2);
    start.code(0x30 + usize::from(b'a'), 8)
}

const END: (usize, usize) = (0, 7);

#[test]
fn matches_stay_within_what_there_is() {
    // The code of 3 is the shortest match's.
    let three = |distance, more, bits| {
        let all = fixed().code(1, 7).code(distance, 5).number(more, bits);
        all.code(END.0, END.1)
    };
    assert_eq!(three(0, 0, 0).unpack(b"aaaa"), Ok(()));
    assert_eq!(three(1, 0, 0).unpack(b"aaaa"), Err(Error::Damaged));
    assert_eq!(three(29, 8191, 13).unpack(b"aaaa"), Err(Error::Damaged));
    // There are codes for these, but they mean nothing.
    assert_eq!(three(30, 0, 0).unpack(b"aaaa"), Err(Error::Damaged));
    assert_eq!(three(31, 0, 0).unpack(b"aaaa"), Err(Error::Damaged));
    for symbol in [286, 287] {
        let wrong = fixed().code(0xc0 + symbol - 280, 8).code(0, 5);
        let wrong = wrong.code(END.0, END.1).unpack(&[b'a'; 259]);
        assert_eq!(wrong, Err(Error::Damaged), "{symbol}");
    }
    for symbol in [30, 31] {
        // Far enough in that it could be one.
        let long = (0..128).fold(fixed(), |all, _| all.code(0xc0 + 5, 8).code(0, 5));
        let wrong = long.code(1, 7).code(symbol, 5).number(0, 13);
        let wrong = wrong.code(END.0, END.1);
        let wrong = wrong.unpack(&[b'a'; 1 + 128 * 258 + 3]);
        assert_eq!(wrong, Err(Error::Damaged), "{symbol}");
    }
    // Both ways to write a match of 258, the second one with further bits.
    let longest = fixed().code(0xc0 + 5, 8).code(0, 5).code(END.0, END.1);
    assert_eq!(longest.unpack(&[b'a'; 259]), Ok(()));
    let longest = fixed().code(0xc0 + 4, 8).number(31, 5).code(0, 5);
    let longest = longest.code(END.0, END.1);
    assert_eq!(longest.unpack(&[b'a'; 259]), Ok(()));
}

/// Each length and each distance, with the least and the most that its further bits can say.
#[test]
fn matches_are_as_long_and_as_far_as_they_say() {
    let mut random = random(5);
    let start: Vec<_> = (0..32_768).map(|_| random() as u8).collect();
    let mut all = Writer::default().number(0, 8);
    all = all
        .number(start.len(), 16)
        .number(!start.len() & 0xffff, 16);
    for byte in &start {
        all = all.number(usize::from(*byte), 8);
    }
    all = all.number(1, 1).number(1, 2);
    let mut expected = start;
    // As the standard lists them: how many symbols have one number of further bits.
    let mut lengths = vec![];
    let mut next = 3;
    for (symbols, bits) in [(8, 0), (4, 1), (4, 2), (4, 3), (4, 4), (4, 5)] {
        for _ in 0..symbols {
            lengths.push((next, bits));
            next += 1 << bits;
        }
    }
    lengths.push((258, 0));
    let mut distances = vec![];
    next = 1;
    for symbol in 0..30_usize {
        let bits = (symbol / 2).saturating_sub(1);
        distances.push((next, bits));
        next += 1 << bits;
    }
    assert_eq!((lengths.len(), next), (29, 32_769));
    let pairs = (0..29).map(|at| (at, at)).chain((0..30).map(|at| (0, at)));
    for ((length, distance), is_most) in pairs.flat_map(|pair| [(pair, false), (pair, true)]) {
        let symbol = 257 + length;
        all = if symbol < 280 {
            all.code(symbol - 256, 7)
        } else {
            all.code(0xc0 + symbol - 280, 8)
        };
        let ((length, bits), (distance, more)) = (lengths[length], distances[distance]);
        let most = |bits: usize| if is_most { (1 << bits) - 1 } else { 0 };
        all = all.number(most(bits), bits);
        all = all.code(symbol_of(distance, &distances), 5);
        all = all.number(most(more), more);
        for _ in 0..length + most(bits) {
            expected.push(expected[expected.len() - distance - most(more)]);
        }
    }
    assert_eq!(all.code(END.0, END.1).unpack(&expected), Ok(()));
}

fn symbol_of(distance: usize, distances: &[(usize, usize)]) -> usize {
    let mut symbols = distances.iter();
    symbols.position(|(d, _)| *d == distance).expect("one")
}

#[test]
fn blocks_that_cannot_be_are_refused() {
    let stored = |length: usize, inverse: usize| {
        let start = Writer::default().number(1, 1).number(0, 7);
        let start = start.number(length, 16).number(inverse, 16);
        start.number(usize::from(b'a'), 8)
    };
    assert_eq!(stored(1, 0xfffe).unpack(b"a"), Ok(()));
    assert_eq!(stored(1, 0xffff).unpack(b"a"), Err(Error::Damaged));
    assert_eq!(stored(2, 0xfffd).unpack(b"a"), Err(Error::Damaged));
    let third = Writer::default().number(1, 1).number(3, 2);
    assert_eq!(third.unpack(b""), Err(Error::Damaged));
    // Several blocks, one of them empty and one not beginning with a byte.
    let several = Writer::default().number(0, 3).number(0, 5);
    let several = several.number(0, 16).number(0xffff, 16);
    let several = several.number(0, 1).number(1, 2).code(0x30 + 97, 8);
    let several = several.code(END.0, END.1).number(1, 1).number(1, 2);
    let several = several.code(1, 7).code(0, 5).code(END.0, END.1);
    assert_eq!(several.unpack(b"aaaa"), Ok(()));
}

#[test]
fn codes_that_cannot_be_are_refused() {
    // `a` has the code 0 and the end has 1.
    let mut lengths = [0; 258];
    (lengths[97], lengths[256]) = (1, 1);
    let write = |lengths: &[usize], rest: usize, bits: usize| {
        let all = Writer::own(257, lengths.len() - 257).lengths(lengths);
        all.number(rest, bits)
    };
    assert_eq!(write(&lengths, 0b10, 2).unpack(b"a"), Ok(()));
    // One distance, whose code has one bit.
    lengths[257] = 1;
    assert_eq!(write(&lengths, 0b10, 2).unpack(b"a"), Ok(()));
    // One of two bits leaves too much open, and three of one bit are too many.
    lengths[257] = 2;
    assert_eq!(write(&lengths, 0b10, 2).unpack(b"a"), Err(Error::Damaged));
    lengths[257] = 0;
    lengths[98] = 1;
    assert_eq!(write(&lengths, 0b10, 2).unpack(b"a"), Err(Error::Damaged));
    lengths[98] = 0;
    // It never ends.
    (lengths[98], lengths[256]) = (1, 0);
    let endless = write(&lengths, 0b10, 2).unpack(&[b'a'; 1000]);
    assert_eq!(endless, Err(Error::Damaged));
    // Only the end, and then a code that there is not.
    (lengths[97], lengths[98], lengths[256]) = (0, 0, 1);
    assert_eq!(write(&lengths, 0, 1).unpack(b""), Ok(()));
    assert_eq!(write(&lengths, 1, 1).unpack(b""), Err(Error::Damaged));
    // A match without any code for a distance.
    let mut lengths = [0; 259];
    (lengths[97], lengths[256], lengths[257]) = (1, 2, 2);
    let all = Writer::own(258, 1).lengths(&lengths);
    let all = all.code(0, 1).code(3, 2).code(0, 1).code(2, 2);
    assert_eq!(all.unpack(b"aaaa"), Err(Error::Damaged));
    // More symbols than have a meaning.
    for (literals, distances) in [(287, 1), (288, 1), (257, 31), (257, 32)] {
        let mut lengths = vec![0; literals + distances];
        (lengths[97], lengths[256]) = (1, 1);
        let all = Writer::own(literals, distances).lengths(&lengths);
        assert_eq!(all.number(0b10, 2).unpack(b"a"), Err(Error::Damaged));
    }
    for (literals, distances) in [(286, 1), (257, 30)] {
        let mut lengths = vec![0; literals + distances];
        (lengths[97], lengths[256]) = (1, 1);
        let all = Writer::own(literals, distances).lengths(&lengths);
        assert_eq!(all.number(0b10, 2).unpack(b"a"), Ok(()));
    }
}

/// `a` has 1 bit, `b` has 2 and so on. Two have 15: `o`, which has fourteen ones and a zero, and
/// the end.
#[test]
fn codes_of_every_length_are_found() {
    let mut lengths = [0; 258];
    for (length, place) in (1..=LONGEST).zip(97..) {
        lengths[place] = length;
    }
    lengths[256] = LONGEST;
    let all = Writer::own(257, 1).lengths(&lengths);
    let mut letters: Vec<_> = (0..LONGEST).collect();
    // The longest one after any number of the shortest, so with any number of bits at hand.
    for shortest in 0..64 {
        letters.extend(repeat_n(0, shortest));
        letters.push(LONGEST - 1);
    }
    let all = letters.iter().fold(all, |all, letter| {
        // As many ones as there are letters before it, and a zero.
        all.code(((1 << letter) - 1) << 1, letter + 1)
    });
    let expected: Vec<_> = letters.iter().map(|letter| b'a' + *letter as u8).collect();
    let all = all.code((1 << LONGEST) - 1, LONGEST);
    assert_eq!(all.unpack(&expected), Ok(()));
}

/// Nothing comes out of them, so only the length of the file limits how many there are.
#[test]
fn a_million_empty_blocks_take_no_time() {
    let mut packed = vec![0x78, 0x01];
    // Four blocks have 10 bits each: that it is not the last one, its kind, and the end.
    let four = (0..4).fold(Writer::default(), |all, _| {
        all.number(0, 1).number(1, 2).code(END.0, END.1)
    });
    packed.extend(four.out.repeat(250_000));
    packed.extend([0x03, 0, 0, 0, 0, 1]);
    let start = std::time::Instant::now();
    assert_eq!(zlib(&packed, 0), Ok(vec![]));
    // It is far less than that. With the codes made anew each time, it was far more.
    let took = start.elapsed();
    assert!(took.as_secs() < 10, "{took:?}");
}

/// Also before it is known that the whole is too long.
#[test]
fn there_is_never_more_than_was_asked_for() {
    for packed in [
        &include_bytes!("streams/words.zz")[..],
        include_bytes!("streams/runs.zz"),
        include_bytes!("streams/skewed.zz"),
    ] {
        for most in [0, 1, 100, 1000] {
            let (mut bits, mut out) = (Bits::new(&packed[2..]), Vec::new());
            let end = loop {
                match block(&mut bits, &mut out, most) {
                    Ok(false) => {}
                    end => break end,
                }
            };
            assert_eq!(end, Err(Error::Damaged));
            assert!(out.len() <= most && out.capacity() <= most, "{most}");
        }
    }
    // Nor for a block that is not packed.
    let packed = [1, 3, 0, 0xfc, 0xff, 1, 2, 3];
    for (most, expected) in [(2, Err(Error::Damaged)), (3, Ok(true))] {
        let mut out = Vec::new();
        assert_eq!(block(&mut Bits::new(&packed), &mut out, most), expected);
        assert_eq!(out.len(), [0, 3][usize::from(expected.is_ok())]);
    }
}

/// The start of the last block with codes of its own, where 1, 16, 17 and 18 have codes of 2 bits
/// for lengths, in this order.
fn repeating() -> Writer {
    let start = Writer::default().number(1, 1).number(2, 2);
    let mut start = start.number(0, 5).number(0, 5).number(15, 4);
    for symbol in ORDER {
        start = start.number(if matches!(symbol, 1 | 16..=18) { 2 } else { 0 }, 3);
    }
    start
}

#[test]
fn lengths_repeat_only_as_often_as_there_are_any() {
    let zeros = |all: Writer, times: usize| all.code(3, 2).number(times - 11, 7);
    // 255 zeros, two of one bit for 255 and 256, and nothing for a distance.
    let start = || zeros(zeros(repeating(), 138), 117);
    let good = start().code(0, 2).code(0, 2).code(2, 2).number(0, 3);
    assert_eq!(
        good.unpack(b""),
        Err(Error::Damaged),
        "three zeros, not one"
    );
    let good = zeros(zeros(repeating(), 138), 114).code(2, 2).number(0, 3);
    let good = good.code(0, 2).code(0, 2).code(0, 2);
    assert_eq!(good.code(0, 1).code(1, 1).unpack(&[255]), Ok(()));
    // Again what was before it, three times: 255, 256 and the distance, but there is one too many.
    let again = |start: Writer| start.code(1, 2).number(0, 2);
    let all = again(start().code(0, 2)).code(0, 1).code(1, 1);
    assert_eq!(all.unpack(&[255]), Err(Error::Damaged));
    let start = zeros(zeros(repeating(), 138), 116);
    let all = again(start.code(0, 2));
    assert_eq!(
        all.unpack(b""),
        Err(Error::Damaged),
        "three codes of one bit"
    );
    // There is nothing before the first one.
    assert_eq!(again(repeating()).unpack(b""), Err(Error::Damaged));
}

#[test]
fn the_header_is_looked_at() {
    let good = [0x78, 0x01, 0x03, 0, 0, 0, 0, 1];
    assert_eq!(zlib(&good, 0), Ok(vec![]));
    for (method, flags) in [
        (0x78, 0x02),
        // Another method, a window that is too large, and a dictionary, with the right checksum.
        (0x79, 0x18),
        (0x88, 0x1c),
        (0x78, 0x20),
    ] {
        let mut bad = good;
        (bad[0], bad[1]) = (method, flags);
        assert_eq!(zlib(&bad, 0), Err(Error::Damaged), "{method:x}");
        let checks = u16::from_be_bytes([method, flags]).is_multiple_of(31);
        assert_eq!(checks, flags != 0x02, "{method:x}");
    }
}

/// Whatever it is, it comes to an end.
#[test]
fn noise_does_no_harm() {
    let mut random = random(4);
    for _ in 0..20_000 {
        let mut input = vec![0x78, 0x01];
        let length = random() as usize % 200;
        input.extend((0..length).map(|_| random() as u8));
        // Mostly blocks that are packed.
        input.push(0);
        input[2] = input[2] & !6 | [2, 4, 4, 4][random() as usize % 4];
        assert!(zlib(&input, random() as usize % 1000).is_err());
    }
}
