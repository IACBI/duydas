use super::*;

/// How much of the picture that a test makes there is.
const WIDTH: u32 = 21;
const HEIGHT: u32 = 13;

/// Something that looks the same each time and like nothing in particular.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut all = kind.to_vec();
    all.extend_from_slice(data);
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(&all);
    chunk.extend_from_slice(&crc32(&all).to_be_bytes());
    chunk
}

fn header(width: u32, height: u32, [depth, kind, interlace]: [u8; 3]) -> Vec<u8> {
    let mut data = width.to_be_bytes().to_vec();
    data.extend_from_slice(&height.to_be_bytes());
    data.extend_from_slice(&[depth, kind, 0, 0, interlace]);
    chunk(b"IHDR", &data)
}

fn file(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut file = SIGNATURE.to_vec();
    file.extend(chunks.concat());
    file
}

/// Zlib's format without packing anything.
fn stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut parts = data.chunks(65_535).peekable();
    while let Some(part) = parts.next() {
        out.push(u8::from(parts.peek().is_none()));
        let length = part.len() as u16;
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(!length).to_le_bytes());
        out.extend_from_slice(part);
    }
    let sum = inflate::adler32(data);
    out.extend_from_slice(&sum.to_be_bytes());
    out
}

/// One of every kind and depth, as the header has them, with how many channels it has.
const KINDS: [([u8; 2], usize); 15] = [
    ([1, 0], 1),
    ([2, 0], 1),
    ([4, 0], 1),
    ([8, 0], 1),
    ([16, 0], 1),
    ([8, 2], 3),
    ([16, 2], 3),
    ([1, 3], 1),
    ([2, 3], 1),
    ([4, 3], 1),
    ([8, 3], 1),
    ([8, 4], 2),
    ([16, 4], 2),
    ([8, 6], 4),
    ([16, 6], 4),
];

/// Packs lines with filters in turn. `value` gives a channel of the pixel that is so far across and
/// down.
fn lines(
    (width, height): (u32, u32),
    depth: u8,
    channels: usize,
    filters: impl Iterator<Item = u8>,
    value: impl Fn(u32, u32, usize) -> u16,
) -> Vec<u8> {
    let bits = usize::from(depth) * channels;
    let length = (width as usize * bits).div_ceil(8);
    let back = bits.div_ceil(8);
    let mut above = vec![0; length];
    let mut out = Vec::new();
    for (y, filter) in (0..height).zip(filters) {
        let mut line = vec![0_u8; length];
        for x in 0..width {
            for channel in 0..channels {
                let at = (x as usize * channels + channel) * usize::from(depth);
                let value = value(x, y, channel);
                if depth == 16 {
                    line[at / 8..][..2].copy_from_slice(&value.to_be_bytes());
                } else {
                    line[at / 8] |= (value as u8) << (8 - usize::from(depth) - at % 8);
                }
            }
        }
        out.push(filter);
        for at in 0..length {
            let left = if at < back { 0 } else { line[at - back] };
            let corner = if at < back { 0 } else { above[at - back] };
            let up = above[at];
            let guess = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                _ => {
                    // As the standard has it.
                    let [a, b, c] = [left, up, corner].map(i32::from);
                    let p = a + b - c;
                    let near = [(p - a).abs(), (p - b).abs(), (p - c).abs()];
                    let least = near.into_iter().min().expect("three");
                    [left, up, corner][near.iter().position(|n| *n == least).expect("one")]
                }
            };
            out.push(line[at].wrapping_sub(guess));
        }
        above = line;
    }
    out
}

/// A picture of this kind with these pixels, once as it is and once interlaced.
fn encoded(
    size: (u32, u32),
    kind: [u8; 2],
    channels: usize,
    more: &[Vec<u8>],
    value: impl Fn(u32, u32, usize) -> u16,
) -> [Vec<u8>; 2] {
    encoded_from(0, size, kind, channels, more, value)
}

/// The same with this filter for the first line, and the others after it.
fn encoded_from(
    first: usize,
    (width, height): (u32, u32),
    [depth, kind]: [u8; 2],
    channels: usize,
    more: &[Vec<u8>],
    value: impl Fn(u32, u32, usize) -> u16,
) -> [Vec<u8>; 2] {
    let filters = || (0..5).cycle().skip(first);
    let whole = lines((width, height), depth, channels, filters(), &value);
    let mut interlaced = Vec::new();
    for [left, top, across, down] in PASSES {
        let size = (
            width.saturating_sub(left).div_ceil(across),
            height.saturating_sub(top).div_ceil(down),
        );
        if size.0 > 0 {
            let value = |x, y, channel| value(left + x * across, top + y * down, channel);
            // They do not all begin with the same filter.
            let filters = filters().skip(left as usize + top as usize);
            interlaced.extend(lines(size, depth, channels, filters, value));
        }
    }
    [(0, whole), (1, interlaced)].map(|(interlace, lines)| {
        let packed = stored(&lines);
        // In parts, of which one is empty.
        let (first, second) = packed.split_at(packed.len() / 3);
        let mut chunks = vec![header(width, height, [depth, kind, interlace])];
        chunks.extend_from_slice(more);
        chunks.push(chunk(b"IDAT", first));
        chunks.push(chunk(b"IDAT", &[]));
        chunks.push(chunk(b"IDAT", second));
        chunks.push(chunk(b"IEND", &[]));
        file(&chunks)
    })
}

fn color(number: u16) -> [u8; 3] {
    let number = number as u8;
    [number.wrapping_mul(7), 255 - number, number ^ 0x55]
}

fn palette(colors: u16) -> Vec<u8> {
    chunk(b"PLTE", &(0..colors).flat_map(color).collect::<Vec<_>>())
}

#[test]
fn every_kind_of_pixel_is_decoded() {
    for size in [(WIDTH, HEIGHT), (1, 1), (3, 2), (5, 9), (300, 1), (1, 70)] {
        for ([depth, kind], channels) in KINDS {
            let mut random = Random(0x1234_5678_9abc_def0);
            let count = size.0 as usize * size.1 as usize * channels;
            let mask = u16::MAX >> (16 - depth);
            let values: Vec<_> = (0..count).map(|_| random.next() as u16 & mask).collect();
            let value =
                |x: u32, y: u32, channel| values[(y * size.0 + x) as usize * channels + channel];
            let to_8 = |value: u16| {
                let most = f64::from(mask);
                (f64::from(value) * 255.0 / most).round() as u8
            };
            let more = [vec![], vec![palette(1 << depth.min(8))]][usize::from(kind == 3)].clone();
            let files = |first| encoded_from(first, size, [depth, kind], channels, &more, value);
            for (at, file) in (0..5).flat_map(files).enumerate() {
                let file = &file[..];
                let what = format!("{size:?}, {depth} bits of kind {kind}, {at}");
                assert_eq!(super::size(file), Ok(size), "{what}");
                let picture = decode(file, size.0 * size.1).expect(&what);
                assert_eq!((picture.width, picture.height), size, "{what}");
                let expected = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
                let expected = expected.map(|(x, y)| {
                    let at = |channel| value(x, y, channel);
                    match kind {
                        0 => [to_8(at(0)), to_8(at(0)), to_8(at(0)), 255],
                        2 => [to_8(at(0)), to_8(at(1)), to_8(at(2)), 255],
                        3 => {
                            let [red, green, blue] = color(at(0));
                            [red, green, blue, 255]
                        }
                        4 => [to_8(at(0)), to_8(at(0)), to_8(at(0)), to_8(at(1))],
                        _ => [to_8(at(0)), to_8(at(1)), to_8(at(2)), to_8(at(3))],
                    }
                });
                let expected: Vec<_> = expected.collect();
                assert!(picture.rgba.as_chunks::<4>().0 == expected, "{what}");
            }
        }
    }
}

fn gradient(x: u32, y: u32, _: usize) -> u16 {
    (x + y) as u16
}

#[test]
fn one_color_can_be_clear() {
    let transparent = |kind, channels, clear: &[u8]| {
        let more = [chunk(b"tRNS", clear)];
        let [file, _] = encoded((4, 1), kind, channels, &more, gradient);
        let picture = decode(&file, 4).expect("a picture");
        let alpha = picture.rgba.as_chunks::<4>().0.iter().map(|pixel| pixel[3]);
        alpha.collect::<Vec<_>>()
    };
    let second = [255, 0, 255, 255];
    assert_eq!(transparent([2, 0], 1, &[0, 1]), second);
    assert_eq!(transparent([8, 0], 1, &[0, 1]), second);
    assert_eq!(transparent([16, 0], 1, &[0, 1]), second);
    assert_eq!(transparent([8, 2], 3, &[0, 1, 0, 1, 0, 1]), second);
    assert_eq!(transparent([16, 2], 3, &[0, 1, 0, 1, 0, 1]), second);
    // All of the color has to be the same, and all of its bits, but only those that there are.
    assert_eq!(transparent([8, 2], 3, &[0, 1, 0, 1, 0, 2]), [255; 4]);
    assert_eq!(transparent([16, 0], 1, &[1, 1]), [255; 4]);
    assert_eq!(transparent([2, 0], 1, &[1, 5]), second);
    // Alpha that is there already counts.
    let own = transparent([8, 6], 4, &[]);
    assert_eq!(own, [0, 1, 2, 3]);
}

#[test]
fn a_palette_has_alpha_and_black_for_what_is_missing() {
    let more = [palette(2), chunk(b"tRNS", &[9])];
    let [file, _] = encoded((4, 1), [2, 3], 1, &more, gradient);
    let picture = decode(&file, 4).expect("a picture");
    let [zero, one] = [0, 1].map(color);
    let expected = [
        [zero[0], zero[1], zero[2], 9],
        [one[0], one[1], one[2], 255],
        [0, 0, 0, 255],
        [0, 0, 0, 255],
    ];
    assert_eq!(picture.rgba.as_chunks::<4>().0, expected);
}

/// A picture of gray pixels with these chunks between the header and the data, and after the data.
fn with(before: &[Vec<u8>], after: &[Vec<u8>]) -> Result<Picture, Error> {
    let data = chunk(b"IDAT", &stored(&[0, 7]));
    let mut chunks = vec![header(1, 1, [8, 0, 0])];
    chunks.extend_from_slice(before);
    chunks.push(data);
    chunks.extend_from_slice(after);
    decode(&file(&chunks), 100)
}

#[test]
fn chunks_have_an_order() {
    let end = chunk(b"IEND", &[]);
    let text = chunk(b"tEXt", b"Title\0one");
    let good = with(&[], std::slice::from_ref(&end)).expect("a picture");
    assert_eq!(good.rgba, [7, 7, 7, 255]);
    let both = [text.clone(), end.clone()];
    assert_eq!(with(std::slice::from_ref(&text), &both).as_ref(), Ok(&good));
    // A palette is only a proposal here, and whatever follows the end does not count.
    let more = [end.clone(), vec![1, 2, 3]];
    assert_eq!(with(&[palette(3)], &more).as_ref(), Ok(&good));
    assert_eq!(with(&[palette(257)], &more).as_ref(), Ok(&good));
    // What is clear has to be known before the data.
    let clear = chunk(b"tRNS", &[0, 7]);
    let late = with(&[], &[clear.clone(), end.clone()]);
    assert_eq!(late.as_ref(), Ok(&good));
    let early = with(&[clear], std::slice::from_ref(&end)).expect("a picture");
    assert_eq!(early.rgba, [7, 7, 7, 0]);
    // Nobody needs the text, so nobody cares whether it is right.
    let mut wrong = text.clone();
    wrong[9] ^= 1;
    assert_eq!(with(&[wrong], std::slice::from_ref(&end)), Ok(good));

    assert_eq!(with(&[], &[]), Err(Error::CutOff));
    let more = [text, chunk(b"IDAT", &[]), end.clone()];
    assert_eq!(with(&[], &more), Err(Error::Damaged));
    let ends = std::slice::from_ref(&end);
    assert_eq!(with(&[header(1, 1, [8, 0, 0])], ends), Err(Error::Damaged));
    assert_eq!(with(&[chunk(b"NEWc", &[])], ends), Err(Error::Unknown));
    assert_eq!(with(&[chunk(b"tRNS", &[1])], ends), Err(Error::Damaged));
    assert_eq!(with(ends, ends), Err(Error::Damaged), "no data");

    let paletted = |before: &[Vec<u8>]| {
        let mut chunks = vec![header(1, 1, [8, 3, 0])];
        chunks.extend_from_slice(before);
        chunks.extend([chunk(b"IDAT", &stored(&[0, 0])), end.clone()]);
        decode(&file(&chunks), 100).map(|_| ())
    };
    assert_eq!(paletted(&[palette(256)]), Ok(()));
    for wrong in [
        vec![],
        vec![palette(0)],
        vec![palette(257)],
        vec![palette(2), palette(2)],
        vec![palette(0), palette(2)],
        vec![chunk(b"PLTE", &[1, 2, 3, 4])],
    ] {
        assert_eq!(paletted(&wrong), Err(Error::Damaged));
    }
}

#[test]
fn a_header_that_cannot_be_is_refused() {
    let read = |chunk: Vec<u8>| size(&file(&[chunk]));
    assert_eq!(read(header(7, 9, [8, 6, 1])), Ok((7, 9)));
    for (width, height) in [(0, 1), (1, 0), (1 << 31, 1), (1, u32::MAX)] {
        let read = read(header(width, height, [8, 0, 0]));
        assert_eq!(read, Err(Error::Damaged));
    }
    for depth in 0..=32 {
        for kind in 0..=8 {
            let is_kind = KINDS.iter().any(|(both, _)| *both == [depth, kind]);
            let read = read(header(1, 1, [depth, kind, 0]));
            assert_eq!(read.is_ok(), is_kind, "{depth} bits of kind {kind}");
        }
    }
    for place in 10..13 {
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0];
        data[place] = 2;
        assert_eq!(read(chunk(b"IHDR", &data)), Err(Error::Unknown));
    }
    assert_eq!(read(chunk(b"IHDR", &[1; 12])), Err(Error::Damaged));
    assert_eq!(read(chunk(b"IHDR", &[1; 14])), Err(Error::Damaged));
    let mut data = vec![0, 0, 0, 1, 0, 0, 0, 1, 8];
    data.extend([0; 4]);
    assert_eq!(read(chunk(b"IHDR", &data)), Ok((1, 1)));
    assert_eq!(read(chunk(b"IHDr", &data)), Err(Error::Damaged));
    assert!(is_png(&SIGNATURE));
    for other in [&b""[..], b"\x89PNG", b"GIF89a.........."] {
        assert!(!is_png(other));
    }
    assert_eq!(size(b"\x89PNG"), Err(Error::CutOff));
    assert_eq!(size(b"GIF89a.........."), Err(Error::Unknown));
}

/// A small file can say that it is huge. That is known before any memory is taken.
#[test]
fn too_many_pixels_are_refused_at_once() {
    let huge = file(&[header(i32::MAX as u32, i32::MAX as u32, [16, 6, 1])]);
    assert_eq!(decode(&huge, u32::MAX), Err(Error::TooLarge));
    let [good, _] = encoded((6, 5), [8, 0], 1, &[], gradient);
    assert!(decode(&good, 30).is_ok());
    assert_eq!(decode(&good, 29), Err(Error::TooLarge));
    // And one with less data than it says is only found out when that is over.
    let chunks = [
        header(10_000, 10_000, [16, 6, 0]),
        chunk(b"IDAT", &stored(&[0; 100])),
        chunk(b"IEND", &[]),
    ];
    assert_eq!(decode(&file(&chunks), u32::MAX), Err(Error::Damaged));
}

/// On a computer with addresses of 32 bits, there is no room for some that have few enough pixels.
#[test]
fn a_size_has_to_fit_into_memory() {
    assert_eq!(in_memory(5), Ok(5));
    let most = isize::MAX as u64;
    assert_eq!(in_memory(most), Ok(isize::MAX as usize));
    assert_eq!(in_memory(most + 1), Err(Error::TooLarge));
}

#[test]
fn a_filter_that_does_not_exist_is_refused() {
    let picture = |filter| {
        let data = chunk(b"IDAT", &stored(&[0, 1, filter, 1]));
        let chunks = [header(1, 2, [8, 0, 0]), data, chunk(b"IEND", &[])];
        decode(&file(&chunks), 100)
    };
    assert!(picture(4).is_ok());
    assert_eq!(picture(5), Err(Error::Damaged));
}

/// No file is so broken that something else than an error comes of it. None of these gives another
/// picture after a change in one place, as none has a chunk that could be passed over.
#[test]
fn a_damaged_file_gives_an_error() {
    let mut random = Random(0xfeed_beef_cafe_0001);
    for ([depth, kind], channels) in KINDS {
        let more = [vec![], vec![palette(2)]][usize::from(kind == 3)].clone();
        let size = (WIDTH, HEIGHT);
        for file in encoded(size, [depth, kind], channels, &more, |x, _, _| {
            (x % 2) as u16
        }) {
            let good = decode(&file, u32::MAX).expect("a picture");
            for end in 0..file.len() {
                assert_eq!(decode(&file[..end], u32::MAX), Err(Error::CutOff), "{end}");
            }
            for _ in 0..200 {
                let mut file = file.clone();
                let place = random.below(file.len());
                file[place] ^= 1 << random.below(8);
                let picture = decode(&file, 1 << 20);
                assert!(picture.is_err(), "{place} of {kind}: {picture:?}, {good:?}");
            }
            // With checksums that are right, the numbers themselves are looked at.
            for _ in 0..200 {
                let mut file = file.clone();
                for _ in 0..1 + random.below(3) {
                    let place = 8 + random.below(file.len() - 8);
                    file[place] = random.next() as u8;
                }
                let _ = decode(&mended(&file), 1 << 16);
            }
        }
    }
}

/// The same with the right checksum for each chunk that is whole.
fn mended(file: &[u8]) -> Vec<u8> {
    let mut out = file.to_vec();
    let mut at = 8;
    while let Some(length) = out.get(at..at + 4) {
        let length = u32::from_be_bytes(length.try_into().expect("four")) as usize;
        let end = at + 8 + length;
        if end + 4 > out.len() {
            break;
        }
        let sum = crc32(&out[at + 4..end]);
        out[end..end + 4].copy_from_slice(&sum.to_be_bytes());
        at = end + 4;
    }
    out
}

#[test]
fn the_checksum_is_the_known_one() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(b""), 0);
    // As in every PNG.
    assert_eq!(crc32(b"IEND"), 0xae42_6082);
}
