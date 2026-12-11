//! RTP packets (RFC 3550 §5.1), with header extensions in RFC 8285's one-byte and two-byte
//! forms, and RFC 6464's audio level.

use std::fmt;

/// The fixed header's length.
const FIXED: usize = 12;
/// RFC 8285's one-byte form.
const ONE_BYTE: u16 = 0xBEDE;
/// RFC 8285's two-byte form, whose low four bits are the application's.
const TWO_BYTE: u16 = 0x1000;

/// Why bytes are not an RTP packet, or values cannot be written as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The bytes end before the header says they do.
    Short,
    /// The version is not 2.
    Version,
    /// The padding count is zero, or more than the payload holds.
    Padding,
    /// A header extension element runs past its block, or does not fit the form asked for.
    Extension,
    /// More than 15 contributing sources.
    Sources,
    /// A payload type over 127, or one of 64 to 95, which RTCP's packet types would be taken
    /// for on a port both share (RFC 5761 §4).
    PayloadType,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Short => "the packet is shorter than its header says",
            Self::Version => "not RTP version 2",
            Self::Padding => "the padding does not fit the packet",
            Self::Extension => "a header extension does not fit",
            Self::Sources => "more than 15 contributing sources",
            Self::PayloadType => "a payload type over 127, or one RTCP's types collide with",
        })
    }
}

impl std::error::Error for Error {}

/// The fixed fields of a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    /// For audio, the first packet of a talkspurt (RFC 3551 §4.1).
    pub marker: bool,
    pub payload_type: u8,
    pub sequence: u16,
    /// When the payload's first sample was taken, in the payload format's clock.
    pub timestamp: u32,
    /// The synchronization source.
    pub ssrc: u32,
}

/// A packet read from bytes, which it borrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    pub header: Header,
    csrcs: &'a [u8],
    extension: Option<(u16, &'a [u8])>,
    pub payload: &'a [u8],
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

impl<'a> Packet<'a> {
    /// Reads a packet. Header extension elements are checked here, so that reading them later
    /// cannot fail.
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < FIXED {
            return Err(Error::Short);
        }
        if data[0] >> 6 != 2 {
            return Err(Error::Version);
        }
        let padded = data[0] & 0x20 != 0;
        let extended = data[0] & 0x10 != 0;
        let count = usize::from(data[0] & 0x0F);
        let header = Header {
            marker: data[1] & 0x80 != 0,
            payload_type: data[1] & 0x7F,
            sequence: u16::from_be_bytes([data[2], data[3]]),
            timestamp: word(data, 4),
            ssrc: word(data, 8),
        };
        let mut at = FIXED + 4 * count;
        let csrcs = data.get(FIXED..at).ok_or(Error::Short)?;
        let extension = if extended {
            let head = data.get(at..at + 4).ok_or(Error::Short)?;
            let profile = u16::from_be_bytes([head[0], head[1]]);
            let length = 4 * usize::from(u16::from_be_bytes([head[2], head[3]]));
            let block = data.get(at + 4..at + 4 + length).ok_or(Error::Short)?;
            at += 4 + length;
            let mut elements = Extensions::new(profile, block);
            elements.by_ref().for_each(drop);
            if elements.malformed {
                return Err(Error::Extension);
            }
            Some((profile, block))
        } else {
            None
        };
        let mut end = data.len();
        if padded {
            let padding = usize::from(data[end - 1]);
            if padding == 0 || padding > end - at {
                return Err(Error::Padding);
            }
            end -= padding;
        }
        Ok(Self {
            header,
            csrcs,
            extension,
            payload: &data[at..end],
        })
    }

    /// The contributing sources.
    pub fn csrcs(&self) -> impl Iterator<Item = u32> + 'a {
        self.csrcs
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| u32::from_be_bytes(*bytes))
    }

    /// The header extension's profile and block, in whatever form.
    pub fn extension_block(&self) -> Option<(u16, &'a [u8])> {
        self.extension
    }

    /// The header extension's form, if it is one of RFC 8285's.
    pub fn form(&self) -> Option<Form> {
        match kind(self.extension?.0) {
            Kind::One => Some(Form::OneByte),
            Kind::Two => Some(Form::TwoByte {
                app_bits: (self.extension?.0 & 0x0F) as u8,
            }),
            Kind::Other => None,
        }
    }

    /// The header extension's elements, if it is in one of RFC 8285's forms.
    pub fn extensions(&self) -> Extensions<'a> {
        match self.extension {
            Some((profile, block)) => Extensions::new(profile, block),
            None => Extensions::new(0, &[]),
        }
    }

    /// The value of the header extension element `id`.
    pub fn extension(&self, id: u8) -> Option<&'a [u8]> {
        self.extensions()
            .find(|&(element, _)| element == id)
            .map(|(_, value)| value)
    }
}

/// How a header extension's elements are laid out (RFC 8285 §4.2, §4.3). A stream keeps to
/// one form, unless both ends agreed to mix them (`a=extmap-allow-mixed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Ids 1 to 14, values of 1 to 16 bytes.
    OneByte,
    /// Ids 1 to 255, values of up to 255 bytes; the profile's low four bits are the
    /// application's (`appbits`, RFC 8285 §4.3).
    TwoByte { app_bits: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    One,
    Two,
    /// A profile that is not RFC 8285's: no elements are read from it.
    Other,
}

fn kind(profile: u16) -> Kind {
    if profile == ONE_BYTE {
        Kind::One
    } else if profile & 0xFFF0 == TWO_BYTE {
        Kind::Two
    } else {
        Kind::Other
    }
}

/// The elements of a header extension block: their ids and values.
#[derive(Debug, Clone)]
pub struct Extensions<'a> {
    kind: Kind,
    data: &'a [u8],
    malformed: bool,
}

impl<'a> Extensions<'a> {
    fn new(profile: u16, data: &'a [u8]) -> Self {
        Self {
            kind: kind(profile),
            data,
            malformed: false,
        }
    }

    fn fail(&mut self) -> Option<(u8, &'a [u8])> {
        self.malformed = true;
        self.data = &[];
        None
    }
}

impl<'a> Iterator for Extensions<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (&first, rest) = self.data.split_first()?;
            // A zero byte between elements is padding, in both forms.
            if first == 0 {
                self.data = rest;
                continue;
            }
            let (id, length, rest) = match self.kind {
                Kind::Other => return None,
                Kind::One => {
                    let id = first >> 4;
                    // Id 15, and id 0 with a length, end the block: only the elements before
                    // them count (RFC 8285 §4.2).
                    if id == 15 || id == 0 {
                        self.data = &[];
                        return None;
                    }
                    (id, usize::from(first & 0x0F) + 1, rest)
                }
                Kind::Two => {
                    let Some((&length, rest)) = rest.split_first() else {
                        return self.fail();
                    };
                    (first, usize::from(length), rest)
                }
            };
            if rest.len() < length {
                return self.fail();
            }
            let (value, after) = rest.split_at(length);
            self.data = after;
            return Some((id, value));
        }
    }
}

/// Writes a packet after what `out` holds, its header extension elements in `form`. On an
/// error `out` is as it was.
pub fn write(
    header: &Header,
    csrcs: &[u32],
    extensions: &[(u8, &[u8])],
    form: Form,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    if csrcs.len() > 15 {
        return Err(Error::Sources);
    }
    if header.payload_type > 127 || (64..=95).contains(&header.payload_type) {
        return Err(Error::PayloadType);
    }
    let one = form == Form::OneByte;
    let fits = |&(id, value): &(u8, &[u8])| {
        if one {
            (1..=14).contains(&id) && (1..=16).contains(&value.len())
        } else {
            id != 0 && value.len() <= 255
        }
    };
    if !extensions.iter().all(fits) {
        return Err(Error::Extension);
    }
    let start = out.len();
    // The two-byte form's block carries its application bits, which may mean something even
    // with no elements, zero included: it is written whenever that form is asked for.
    let block = !extensions.is_empty() || matches!(form, Form::TwoByte { .. });
    let extended = if block { 0x10 } else { 0 };
    out.push(0x80 | extended | csrcs.len() as u8);
    out.push(u8::from(header.marker) << 7 | header.payload_type);
    out.extend_from_slice(&header.sequence.to_be_bytes());
    out.extend_from_slice(&header.timestamp.to_be_bytes());
    out.extend_from_slice(&header.ssrc.to_be_bytes());
    for csrc in csrcs {
        out.extend_from_slice(&csrc.to_be_bytes());
    }
    if block {
        let profile = match form {
            Form::OneByte => ONE_BYTE,
            Form::TwoByte { app_bits } => TWO_BYTE | u16::from(app_bits & 0x0F),
        };
        out.extend_from_slice(&profile.to_be_bytes());
        let length_at = out.len();
        out.extend_from_slice(&[0, 0]);
        let body = out.len();
        for (id, value) in extensions {
            if one {
                out.push(id << 4 | (value.len() - 1) as u8);
            } else {
                out.push(*id);
                out.push(value.len() as u8);
            }
            out.extend_from_slice(value);
        }
        while !(out.len() - body).is_multiple_of(4) {
            out.push(0);
        }
        let Ok(words) = u16::try_from((out.len() - body) / 4) else {
            out.truncate(start);
            return Err(Error::Extension);
        };
        out[length_at..length_at + 2].copy_from_slice(&words.to_be_bytes());
    }
    out.extend_from_slice(payload);
    Ok(())
}

/// RFC 6464's audio level: whether the sender judged it a voice, and its level in −dBov, from
/// 0, the loudest, to 127, silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioLevel {
    pub voice: bool,
    pub level: u8,
}

impl AudioLevel {
    /// Reads the extension element's value, which is one byte.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let &[byte] = value else {
            return None;
        };
        Some(Self {
            voice: byte & 0x80 != 0,
            level: byte & 0x7F,
        })
    }

    /// The extension element's value.
    pub fn to_byte(self) -> u8 {
        u8::from(self.voice) << 7 | self.level.min(127)
    }

    /// The level of samples at full scale 1.0, from their root mean square (RFC 6465 §4).
    pub fn of(samples: &[f32], voice: bool) -> Self {
        let energy: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        let mean = if samples.is_empty() {
            0.0
        } else {
            energy / samples.len() as f64
        };
        // −10·log10 of the mean square is −20·log10 of its root.
        let level = if mean > 0.0 {
            (-10.0 * mean.log10()).round().clamp(0.0, 127.0) as u8
        } else {
            127
        };
        Self { voice, level }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Header extension elements, and the form to write them in.
    type Case<'a> = (&'a [(u8, &'a [u8])], Form);

    fn header() -> Header {
        Header {
            marker: true,
            payload_type: 111,
            sequence: 0xFFFE,
            timestamp: 0x1234_5678,
            ssrc: 0xDEAD_BEEF,
        }
    }

    #[test]
    fn packets_read_back_as_written() {
        let level = [AudioLevel {
            voice: true,
            level: 30,
        }
        .to_byte()];
        let cases: [Case<'_>; 4] = [
            (&[], Form::OneByte),
            (&[(1, &level), (3, b"abcdefghijklmnop")], Form::OneByte),
            (&[(1, &level), (3, b"abc")], Form::TwoByte { app_bits: 5 }),
            (
                &[(1, &level), (200, b"two-byte"), (7, b"")],
                Form::TwoByte { app_bits: 0 },
            ),
        ];
        for (extensions, form) in cases {
            let mut out = vec![9];
            write(&header(), &[1, 2], extensions, form, b"payload", &mut out).expect("written");
            assert_eq!(out[0], 9, "what was there stays");
            let packet = Packet::parse(&out[1..]).expect("read back");
            assert_eq!(packet.header, header());
            assert_eq!(packet.csrcs().collect::<Vec<_>>(), [1, 2]);
            assert_eq!(packet.payload, b"payload");
            assert_eq!(packet.extensions().collect::<Vec<_>>(), extensions);
            if !extensions.is_empty() {
                assert_eq!(packet.form(), Some(form));
                let level = packet.extension(1).and_then(AudioLevel::parse);
                assert_eq!(
                    level,
                    Some(AudioLevel {
                        voice: true,
                        level: 30
                    })
                );
            }
        }
    }

    #[test]
    fn each_form_is_written_as_asked() {
        let mut one = Vec::new();
        write(&header(), &[], &[(1, b"x")], Form::OneByte, b"", &mut one).expect("written");
        // The profile, a length of one word, and one element of one byte padded to the word.
        assert_eq!(&one[12..], &[0xBE, 0xDE, 0, 1, 0x10, b'x', 0, 0]);
        let mut two = Vec::new();
        write(
            &header(),
            &[],
            &[(1, b"x")],
            Form::TwoByte { app_bits: 0 },
            b"",
            &mut two,
        )
        .expect("written");
        assert_eq!(&two[12..], &[0x10, 0x00, 0, 1, 1, 1, b'x', 0]);
        // What the one-byte form cannot hold.
        for element in [(15, &b"x"[..]), (0, b"x"), (1, b""), (1, &[0; 17])] {
            let mut kept = vec![1];
            assert_eq!(
                write(&header(), &[], &[element], Form::OneByte, b"", &mut kept),
                Err(Error::Extension),
                "{element:?}"
            );
            assert_eq!(kept, [1]);
        }
    }

    #[test]
    fn application_bits_alone_are_written() {
        for app_bits in [0, 5] {
            let mut out = Vec::new();
            let form = Form::TwoByte { app_bits };
            write(&header(), &[], &[], form, b"p", &mut out).expect("written");
            let packet = Packet::parse(&out).expect("read back");
            assert_eq!(packet.form(), Some(form));
            assert_eq!(packet.extensions().count(), 0);
            assert_eq!(packet.payload, b"p");
        }
        // The one-byte form has nothing to carry without elements.
        let mut out = Vec::new();
        write(&header(), &[], &[], Form::OneByte, b"p", &mut out).expect("written");
        assert_eq!(Packet::parse(&out).expect("read back").form(), None);
    }

    #[test]
    fn padding_is_left_out_of_the_payload() {
        let mut out = Vec::new();
        write(&header(), &[], &[], Form::OneByte, b"abc", &mut out).expect("written");
        out[0] |= 0x20;
        out.extend_from_slice(&[0, 0, 3]);
        assert_eq!(Packet::parse(&out).expect("padded").payload, b"abc");
        let last = out.len() - 1;
        out[last] = 0;
        assert_eq!(Packet::parse(&out), Err(Error::Padding));
        out[last] = 7;
        assert_eq!(Packet::parse(&out), Err(Error::Padding));
    }

    #[test]
    fn one_byte_elements_stop_at_id_15_and_at_id_0_with_a_length() {
        let mut out = Vec::new();
        let elements: &[(u8, &[u8])] = &[(1, b"a"), (2, b"b")];
        write(&header(), &[], elements, Form::OneByte, b"", &mut out).expect("written");
        // The second element's id becomes 15, then 0 with a length of six: it and what
        // follows are not read, and the packet still is.
        for byte in [0xF0, 0x05] {
            let mut changed = out.clone();
            changed[18] = byte;
            let packet = Packet::parse(&changed).expect("read");
            assert_eq!(packet.extensions().collect::<Vec<_>>(), [(1, &b"a"[..])]);
        }
    }

    #[test]
    fn bad_packets_are_refused() {
        let mut out = Vec::new();
        write(
            &header(),
            &[7],
            &[(1, b"abcd")],
            Form::OneByte,
            b"",
            &mut out,
        )
        .expect("written");
        for end in 0..out.len() {
            assert!(Packet::parse(&out[..end]).is_err(), "cut at {end}");
        }
        let mut version = out.clone();
        version[0] &= 0x3F;
        assert_eq!(Packet::parse(&version), Err(Error::Version));
        // An element that claims more than its block holds.
        let mut long = out.clone();
        long[20] = 0x1F;
        assert_eq!(Packet::parse(&long), Err(Error::Extension));
        let mut sink = Vec::new();
        assert_eq!(
            write(&header(), &[0; 16], &[], Form::OneByte, b"", &mut sink),
            Err(Error::Sources)
        );
        for payload_type in [128, 64, 72, 95] {
            let typed = Header {
                payload_type,
                ..header()
            };
            assert_eq!(
                write(&typed, &[], &[], Form::OneByte, b"", &mut sink),
                Err(Error::PayloadType),
                "{payload_type}"
            );
        }
        for element in [(0, &b"x"[..]), (1, &[0; 256])] {
            assert_eq!(
                write(
                    &header(),
                    &[],
                    &[element],
                    Form::TwoByte { app_bits: 0 },
                    b"",
                    &mut sink
                ),
                Err(Error::Extension)
            );
        }
        assert!(sink.is_empty());
    }

    #[test]
    fn any_bytes_are_read_or_refused() {
        let mut rng = crate::testing::Rng(7);
        let mut seeds = Vec::new();
        let cases: [Case<'_>; 3] = [
            (&[], Form::OneByte),
            (&[(1, b"ab"), (2, b"c")], Form::OneByte),
            (&[(20, b"two-byte")], Form::TwoByte { app_bits: 0 }),
        ];
        for (extensions, form) in cases {
            let mut out = Vec::new();
            write(&header(), &[3, 4], extensions, form, b"payload", &mut out).expect("written");
            seeds.push(out);
        }
        let mut rewritten = 0;
        for _ in 0..50_000 {
            let seed = &seeds[(rng.next() % seeds.len() as u64) as usize];
            let data = rng.mutate(seed);
            let Ok(packet) = Packet::parse(&data) else {
                continue;
            };
            // Types that collide with RTCP's are read, as another sender's choice, but not
            // written.
            if (64..=95).contains(&packet.header.payload_type) {
                continue;
            }
            // Without an extension, or with one in RFC 8285's forms, what was read writes
            // back to bytes that read the same.
            let form = match (packet.extension_block(), packet.form()) {
                (None, _) => Form::OneByte,
                (Some(_), Some(form)) => form,
                (Some(_), None) => continue,
            };
            let csrcs: Vec<u32> = packet.csrcs().collect();
            let elements: Vec<(u8, &[u8])> = packet.extensions().collect();
            let mut again = Vec::new();
            write(
                &packet.header,
                &csrcs,
                &elements,
                form,
                packet.payload,
                &mut again,
            )
            .expect("what was read can be written");
            let back = Packet::parse(&again).expect("written packets read back");
            assert_eq!(back.header, packet.header);
            // A one-byte block with no elements is not written; a two-byte one always is.
            let two = matches!(packet.form(), Some(Form::TwoByte { .. }));
            if !elements.is_empty() || two {
                assert_eq!(back.form(), packet.form());
            }
            assert_eq!(back.csrcs().collect::<Vec<_>>(), csrcs);
            assert_eq!(back.payload, packet.payload);
            assert_eq!(back.extensions().collect::<Vec<_>>(), elements);
            rewritten += 1;
        }
        assert!(rewritten > 1_000, "only {rewritten} packets parsed");
    }

    #[test]
    fn audio_levels_follow_rfc_6465() {
        assert_eq!(AudioLevel::of(&[0.0; 960], false).level, 127);
        assert_eq!(AudioLevel::of(&[1.0; 960], true).level, 0);
        // A full-scale sine's mean square is a half: 3 dB down.
        let sine: Vec<f32> = (0..960)
            .map(|i| (i as f32 * std::f32::consts::TAU / 48.0).sin())
            .collect();
        assert_eq!(AudioLevel::of(&sine, true).level, 3);
        assert_eq!(
            AudioLevel {
                voice: true,
                level: 200
            }
            .to_byte(),
            0xFF
        );
        assert_eq!(AudioLevel::parse(&[0x80, 0x01]), None, "one byte only");
        assert_eq!(AudioLevel::parse(&[]), None);
    }
}
