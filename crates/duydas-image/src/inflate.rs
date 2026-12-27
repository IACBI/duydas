//! Zlib's format (RFC 1950) with DEFLATE in it (RFC 1951).

use std::sync::LazyLock;

use crate::Error;

#[cfg(test)]
mod tests;

/// The longest code of DEFLATE, in bits.
const LONGEST: usize = 15;
/// Codes up to this length are looked up at once.
const FAST: usize = 10;

/// In which order the lengths of the codes for lengths come.
const ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
/// The shortest match and how many further bits say more, for the symbols from 257 on.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];
/// The same for how far back it is.
const DISTANCES: [(u16, u8); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

/// Unpacks what has to give exactly `length` bytes. The memory for it is at first at most four times
/// that of `input`, and then grows with what comes out, so a wrong `length` costs little. It never has
/// more room than `length`.
pub(crate) fn zlib(input: &[u8], length: usize) -> Result<Vec<u8>, Error> {
    let [method, flags, rest @ ..] = input else {
        return Err(Error::CutOff);
    };
    let is_deflate = method & 15 == 8 && method >> 4 <= 7;
    let has_dictionary = flags & 0x20 != 0;
    if !is_deflate || has_dictionary || !u16::from_be_bytes([*method, *flags]).is_multiple_of(31) {
        return Err(Error::Damaged);
    }
    let mut bits = Bits::new(rest);
    // Pictures seldom pack better than this, and it grows if they do.
    let mut out = Vec::with_capacity(length.min(input.len().saturating_mul(4)));
    while !block(&mut bits, &mut out, length)? {}
    if out.len() != length {
        return Err(Error::Damaged);
    }
    let sum = bits.bytes(4)?.try_into().map_err(|_| Error::CutOff)?;
    if u32::from_be_bytes(sum) != adler32(&out) {
        return Err(Error::Damaged);
    }
    Ok(out)
}

pub(crate) fn adler32(data: &[u8]) -> u32 {
    const BASE: u32 = 65_521;
    let (mut a, mut b) = (1, 0);
    // So many bytes fit before `b` could overflow.
    for part in data.chunks(5552) {
        // Many at once, which the compiler makes vectors of. Each byte is in `b` as often as there
        // are bytes from it to the end.
        let (blocks, rest) = part.as_chunks::<32>();
        for block in blocks {
            let (mut sum, mut weighted) = (0, 0);
            for (byte, times) in block.iter().zip((1..=32).rev()) {
                sum += u32::from(*byte);
                weighted += u32::from(*byte) * times;
            }
            b += a * 32 + weighted;
            a += sum;
        }
        for byte in rest {
            a += u32::from(*byte);
            b += a;
        }
        a %= BASE;
        b %= BASE;
    }
    b << 16 | a
}

/// Reads bits, the lowest of each byte first.
struct Bits<'a> {
    input: &'a [u8],
    at: usize,
    buffer: u64,
    /// How many bits of the buffer count.
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            at: 0,
            buffer: 0,
            count: 0,
        }
    }

    /// Afterwards there are at least 56, unless the input is at its end.
    fn refill(&mut self) {
        if let Some(word) = self.input[self.at..].first_chunk() {
            // The bits above those that count come once more later, and are the same then.
            self.buffer |= u64::from_le_bytes(*word) << self.count;
            let whole = (63 - self.count) / 8;
            self.at += whole as usize;
            self.count += whole * 8;
            return;
        }
        while self.count <= 56
            && let Some(byte) = self.input.get(self.at)
        {
            self.buffer |= u64::from(*byte) << self.count;
            self.at += 1;
            self.count += 8;
        }
    }

    fn drop(&mut self, count: u32) -> Result<(), Error> {
        self.count = self.count.checked_sub(count).ok_or(Error::CutOff)?;
        self.buffer >>= count;
        Ok(())
    }

    /// At most 16.
    fn take(&mut self, count: u32) -> Result<usize, Error> {
        if self.count < count {
            self.refill();
        }
        let value = self.buffer & ((1 << count) - 1);
        self.drop(count)?;
        Ok(value as usize)
    }

    /// Whole bytes, from the next one that begins.
    fn bytes(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let start = self.at - (self.count / 8) as usize;
        (self.buffer, self.count) = (0, 0);
        let bytes = self.input[start..].get(..count).ok_or(Error::CutOff)?;
        self.at = start + count;
        Ok(bytes)
    }
}

/// A Huffman code.
struct Code {
    /// By the next bits: the symbol times 16 and the length of its code, or 0 for a longer one or
    /// none.
    fast: [u16; 1 << FAST],
    /// How many codes have each length.
    counts: [u16; LONGEST + 1],
    /// Ordered by the length of their codes, and then by themselves.
    symbols: [u16; 288],
}

impl Code {
    /// `lengths` has the length of each symbol's code, or 0 if there is none.
    fn new(lengths: &[u8]) -> Result<Self, Error> {
        let mut counts = [0; LONGEST + 1];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let mut left = 1_i32;
        let mut offsets = [0; LONGEST + 2];
        for (length, count) in counts.iter().enumerate().skip(1) {
            left = left * 2 - i32::from(*count);
            if left < 0 {
                return Err(Error::Damaged);
            }
            offsets[length + 1] = offsets[length] + usize::from(*count);
        }
        // A single code of one bit has no other half, and a block without matches has none for
        // distances.
        let only_one = counts[1] == offsets[LONGEST + 1] as u16;
        if left > 0 && !only_one {
            return Err(Error::Damaged);
        }
        let mut symbols = [0; 288];
        for (symbol, length) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
            let place = &mut offsets[usize::from(*length)];
            symbols[*place] = symbol as u16;
            *place += 1;
        }
        let mut fast = [0; 1 << FAST];
        let (mut code, mut place) = (0_u32, 0);
        for (length, count) in counts.iter().enumerate().take(FAST + 1).skip(1) {
            for _ in 0..*count {
                let first = (code.reverse_bits() >> (32 - length)) as usize;
                let entry = symbols[place] << 4 | length as u16;
                for slot in fast[first..].iter_mut().step_by(1 << length) {
                    *slot = entry;
                }
                (code, place) = (code + 1, place + 1);
            }
            code <<= 1;
        }
        Ok(Self {
            fast,
            counts,
            symbols,
        })
    }

    fn next(&self, bits: &mut Bits<'_>) -> Result<usize, Error> {
        if bits.count < LONGEST as u32 {
            bits.refill();
        }
        let entry = self.fast[bits.buffer as usize % (1 << FAST)];
        if entry != 0 {
            bits.drop(u32::from(entry & 15))?;
            return Ok(usize::from(entry >> 4));
        }
        let (mut code, mut first, mut place) = (0, 0, 0);
        for length in 1..=LONGEST {
            code |= (bits.buffer >> (length - 1)) as usize & 1;
            let count = usize::from(self.counts[length]);
            if code < first + count {
                bits.drop(length as u32)?;
                return Ok(usize::from(self.symbols[place + code - first]));
            }
            place += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        // Bits that are missing count as zeros, and there is always a code of zeros.
        Err(Error::Damaged)
    }
}

/// The codes of the blocks that bring none along. A block can have 10 bits and nothing in it, so a
/// file could ask for them a million times.
static FIXED: LazyLock<Result<(Code, Code), Error>> = LazyLock::new(|| {
    let mut lengths = [8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    Ok((Code::new(&lengths)?, Code::new(&[5; 32])?))
});

/// Unpacks one block, and says whether it was the last one.
fn block(bits: &mut Bits<'_>, out: &mut Vec<u8>, most: usize) -> Result<bool, Error> {
    let is_last = bits.take(1)? == 1;
    match bits.take(2)? {
        0 => {
            let &[a, b, c, d] = bits.bytes(4)? else {
                return Err(Error::CutOff);
            };
            let length = u16::from_le_bytes([a, b]);
            if length != !u16::from_le_bytes([c, d]) {
                return Err(Error::Damaged);
            }
            make_room(out, length.into(), most)?;
            out.extend_from_slice(bits.bytes(length.into())?);
        }
        1 => {
            let (literals, distances) = FIXED.as_ref().map_err(|error| *error)?;
            matches(bits, out, most, literals, distances)?;
        }
        2 => {
            let (literals, distances) = codes(bits)?;
            matches(bits, out, most, &literals, &distances)?;
        }
        _ => return Err(Error::Damaged),
    }
    Ok(is_last)
}

/// Reads the codes that a block brings along.
fn codes(bits: &mut Bits<'_>) -> Result<(Code, Code), Error> {
    let literals = bits.take(5)? + 257;
    let distances = bits.take(5)? + 1;
    let given = bits.take(4)? + 4;
    // There could be 32 distances, but the last two mean nothing, and zlib refuses them too.
    if literals > 257 + LENGTHS.len() || distances > DISTANCES.len() {
        return Err(Error::Damaged);
    }
    let mut lengths = [0; 19];
    for place in &ORDER[..given] {
        lengths[*place] = bits.take(3)? as u8;
    }
    let code = Code::new(&lengths)?;
    let mut lengths = [0; 320];
    let all = literals + distances;
    let mut at = 0;
    while at < all {
        let (length, times) = match code.next(bits)? {
            16 if at > 0 => (lengths[at - 1], 3 + bits.take(2)?),
            16 => return Err(Error::Damaged),
            17 => (0, 3 + bits.take(3)?),
            18 => (0, 11 + bits.take(7)?),
            length => (length as u8, 1),
        };
        if times > all - at {
            return Err(Error::Damaged);
        }
        lengths[at..at + times].fill(length);
        at += times;
    }
    // Without a code for its end, the block has none.
    if lengths[256] == 0 {
        return Err(Error::Damaged);
    }
    let literals_code = Code::new(&lengths[..literals])?;
    let distances_code = Code::new(&lengths[literals..all])?;
    Ok((literals_code, distances_code))
}

/// By itself, it would take up to twice as much as is needed.
fn make_room(out: &mut Vec<u8>, count: usize, most: usize) -> Result<(), Error> {
    let left = most - out.len();
    if count > left {
        return Err(Error::Damaged);
    }
    if count > out.capacity() - out.len() {
        out.reserve_exact(out.capacity().max(count).min(left));
    }
    Ok(())
}

fn matches(
    bits: &mut Bits<'_>,
    out: &mut Vec<u8>,
    most: usize,
    literals: &Code,
    distances: &Code,
) -> Result<(), Error> {
    loop {
        let symbol = literals.next(bits)?;
        if let Ok(byte) = u8::try_from(symbol) {
            make_room(out, 1, most)?;
            out.push(byte);
            continue;
        }
        if symbol == 256 {
            return Ok(());
        }
        let (length, more) = *LENGTHS.get(symbol - 257).ok_or(Error::Damaged)?;
        let length = usize::from(length) + bits.take(more.into())?;
        let symbol = distances.next(bits)?;
        let (distance, more) = *DISTANCES.get(symbol).ok_or(Error::Damaged)?;
        let distance = usize::from(distance) + bits.take(more.into())?;
        if distance > out.len() {
            return Err(Error::Damaged);
        }
        make_room(out, length, most)?;
        let start = out.len() - distance;
        // It may go on into what it writes itself. What is there doubles each time.
        let mut left = length;
        while left > 0 {
            let part = left.min(out.len() - start);
            out.extend_from_within(start..start + part);
            left -= part;
        }
    }
}
