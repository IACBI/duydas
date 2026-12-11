//! RTCP (RFC 3550 §6): sender and receiver reports, source descriptions and goodbyes, read from
//! compound packets and written into them.

use std::fmt;
use std::time::Duration;

pub const SENDER_REPORT: u8 = 200;
pub const RECEIVER_REPORT: u8 = 201;
pub const SOURCE_DESCRIPTION: u8 = 202;
pub const GOODBYE: u8 = 203;
/// SDES item: the canonical name, which ties a participant's sources together.
pub const CNAME: u8 = 1;

/// A report block's length.
const BLOCK: usize = 24;
/// What the five-bit count field can hold.
const MAX_COUNT: usize = 31;
/// Seconds from the NTP epoch, 1900, to the Unix epoch.
const NTP_UNIX: u64 = 2_208_988_800;

/// Why bytes are not an RTCP packet, or values cannot be written as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The bytes end before a header or a field says they do.
    Short,
    /// The version is not 2.
    Version,
    /// Padding in a packet other than the last, or more than the packet holds.
    Padding,
    /// More than 31 report blocks or sources in one packet.
    TooMany,
    /// A text over 255 bytes.
    TooLong,
    /// Bytes where the packet's type has none: after a goodbye's reason or the last chunk of a
    /// source description, or not zero where a chunk ends.
    Layout,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Short => "the packet is shorter than it says",
            Self::Version => "not RTCP version 2",
            Self::Padding => "the padding does not fit the packet",
            Self::TooMany => "more than 31 entries in one packet",
            Self::TooLong => "a text over 255 bytes",
            Self::Layout => "bytes the packet's type does not have room for",
        })
    }
}

impl std::error::Error for Error {}

/// A time in NTP's format: seconds since 1900 in the high 32 bits, and their fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct NtpTime(pub u64);

impl NtpTime {
    /// From the time since the Unix epoch.
    pub fn from_unix(since: Duration) -> Self {
        // NTP's seconds wrap in 2036, as the era bits that would count the wraps are not sent.
        let seconds = since.as_secs().wrapping_add(NTP_UNIX) & 0xFFFF_FFFF;
        let fraction = (u64::from(since.subsec_nanos()) << 32) / 1_000_000_000;
        Self(seconds << 32 | fraction)
    }

    /// The middle 32 bits, which reports echo: seconds and fraction in 1/65536 s.
    pub fn middle(self) -> u32 {
        (self.0 >> 16) as u32
    }
}

/// What a sender report says of the sender's own stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SenderInfo {
    /// When the report was sent.
    pub ntp: NtpTime,
    /// The same moment in the stream's RTP clock.
    pub rtp_timestamp: u32,
    pub packets: u32,
    pub octets: u32,
}

/// What a receiver reports of one source (RFC 3550 §6.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReportBlock {
    pub ssrc: u32,
    /// The share of packets lost since the last report, in 1/256.
    pub fraction_lost: u8,
    /// Packets lost in all, which duplicates can make negative; 24 bits on the wire.
    pub cumulative_lost: i32,
    /// The highest sequence number received, extended by the times it wrapped.
    pub highest_sequence: u32,
    /// The interarrival jitter, in RTP timestamp units.
    pub jitter: u32,
    /// The middle of the last sender report's NTP time, or 0 if none came.
    pub last_sr: u32,
    /// Since that report, in 1/65536 s.
    pub delay_since_last_sr: u32,
}

impl ReportBlock {
    /// The round trip the block shows to the sender it reports on, whose clock `now` is in:
    /// the time since the sender's report, less what the receiver held it (§6.4.1).
    pub fn round_trip(&self, now: NtpTime) -> Option<Duration> {
        if self.last_sr == 0 {
            return None;
        }
        let units = now
            .middle()
            .wrapping_sub(self.last_sr)
            .wrapping_sub(self.delay_since_last_sr);
        // Clocks that disagree make it negative.
        if units > u32::MAX / 2 {
            return None;
        }
        Some(Duration::from_nanos(
            (u64::from(units) * 1_000_000_000) >> 16,
        ))
    }

    fn read(data: &[u8]) -> Self {
        let lost = u32::from_be_bytes([0, data[5], data[6], data[7]]);
        Self {
            ssrc: word(data, 0),
            fraction_lost: data[4],
            // Sign-extended from 24 bits.
            cumulative_lost: ((lost << 8) as i32) >> 8,
            highest_sequence: word(data, 8),
            jitter: word(data, 12),
            last_sr: word(data, 16),
            delay_since_last_sr: word(data, 20),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let lost = self.cumulative_lost.clamp(-0x80_0000, 0x7F_FFFF) as u32 & 0xFF_FFFF;
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.push(self.fraction_lost);
        out.extend_from_slice(&lost.to_be_bytes()[1..]);
        for value in [
            self.highest_sequence,
            self.jitter,
            self.last_sr,
            self.delay_since_last_sr,
        ] {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// One packet of a compound packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet<'a> {
    SenderReport {
        ssrc: u32,
        info: SenderInfo,
        reports: Reports<'a>,
        /// What follows the report blocks: a profile's extension (§6.4.3), most often empty.
        extension: &'a [u8],
    },
    ReceiverReport {
        ssrc: u32,
        reports: Reports<'a>,
        /// What follows the report blocks: a profile's extension (§6.4.3), most often empty.
        extension: &'a [u8],
    },
    SourceDescription(Chunks<'a>),
    Goodbye {
        sources: Sources<'a>,
        reason: Option<&'a [u8]>,
    },
    /// A type read as no more than its header: APP, feedback, extended reports.
    Other {
        packet_type: u8,
        count: u8,
        body: &'a [u8],
    },
}

/// The report blocks of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reports<'a>(&'a [u8]);

impl Iterator for Reports<'_> {
    type Item = ReportBlock;

    fn next(&mut self) -> Option<ReportBlock> {
        let block = self.0.get(..BLOCK)?;
        self.0 = &self.0[BLOCK..];
        Some(ReportBlock::read(block))
    }
}

/// The sources a goodbye names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sources<'a>(&'a [u8]);

impl Iterator for Sources<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let bytes = self.0.get(..4)?;
        self.0 = &self.0[4..];
        Some(word(bytes, 0))
    }
}

/// The chunks of a source description: a source and its items each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunks<'a> {
    data: &'a [u8],
    left: usize,
}

/// A source's items: their types and values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Items<'a>(&'a [u8]);

impl<'a> Iterator for Chunks<'a> {
    type Item = (u32, Items<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        // Checked when the packet was read.
        let (ssrc, items, rest) = chunk(self.data).ok()?;
        self.data = rest;
        self.left -= 1;
        Some((ssrc, Items(items)))
    }
}

impl<'a> Iterator for Items<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (&kind, rest) = self.0.split_first()?;
        if kind == 0 {
            return None;
        }
        let length = usize::from(*rest.first()?);
        let value = rest.get(1..1 + length)?;
        self.0 = &rest[1 + length..];
        Some((kind, value))
    }
}

/// Splits a source description's chunk off `data`: its source, its items, and what follows.
fn chunk(data: &[u8]) -> Result<(u32, &[u8], &[u8]), Error> {
    let ssrc = word(data.get(..4).ok_or(Error::Short)?, 0);
    let mut at = 4;
    // Items up to the zero type that ends the list.
    loop {
        let kind = *data.get(at).ok_or(Error::Short)?;
        if kind == 0 {
            break;
        }
        let length = usize::from(*data.get(at + 1).ok_or(Error::Short)?);
        at += 2 + length;
    }
    let items = data.get(4..at).ok_or(Error::Short)?;
    // The end, and the padding to the next word, are zeros (§6.5).
    let end = (at + 4) & !3;
    let tail = data.get(at..end).ok_or(Error::Short)?;
    if tail.iter().any(|&byte| byte != 0) {
        return Err(Error::Layout);
    }
    Ok((ssrc, items, &data[end..]))
}

/// The packets of a compound packet, in order; it ends after the first that cannot be read.
pub fn packets(data: &[u8]) -> Packets<'_> {
    Packets { data }
}

/// The packets of a compound packet.
#[derive(Debug, Clone)]
pub struct Packets<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for Packets<'a> {
    type Item = Result<Packet<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.data.is_empty() {
            return None;
        }
        let read = self.read();
        if read.is_err() {
            self.data = &[];
        }
        Some(read)
    }
}

impl<'a> Packets<'a> {
    fn read(&mut self) -> Result<Packet<'a>, Error> {
        let data = self.data;
        let head = data.get(..4).ok_or(Error::Short)?;
        if head[0] >> 6 != 2 {
            return Err(Error::Version);
        }
        let padded = head[0] & 0x20 != 0;
        let count = head[0] & 0x1F;
        let packet_type = head[1];
        let length = 4 * (usize::from(u16::from_be_bytes([head[2], head[3]])) + 1);
        let packet = data.get(..length).ok_or(Error::Short)?;
        self.data = &data[length..];
        let mut body = &packet[4..];
        if padded {
            // Only the last packet of a compound packet may be padded (RFC 3550 §6.4.1).
            let padding = usize::from(*body.last().ok_or(Error::Padding)?);
            // It counts whole words, as the packet's length does.
            if !self.data.is_empty()
                || padding == 0
                || !padding.is_multiple_of(4)
                || padding > body.len()
            {
                return Err(Error::Padding);
            }
            body = &body[..body.len() - padding];
        }
        let blocks = usize::from(count) * BLOCK;
        Ok(match packet_type {
            SENDER_REPORT => {
                let fixed = body.get(..24).ok_or(Error::Short)?;
                let reports = body.get(24..24 + blocks).ok_or(Error::Short)?;
                Packet::SenderReport {
                    ssrc: word(fixed, 0),
                    info: SenderInfo {
                        ntp: NtpTime(u64::from(word(fixed, 4)) << 32 | u64::from(word(fixed, 8))),
                        rtp_timestamp: word(fixed, 12),
                        packets: word(fixed, 16),
                        octets: word(fixed, 20),
                    },
                    reports: Reports(reports),
                    extension: &body[24 + blocks..],
                }
            }
            RECEIVER_REPORT => Packet::ReceiverReport {
                ssrc: word(body.get(..4).ok_or(Error::Short)?, 0),
                reports: Reports(body.get(4..4 + blocks).ok_or(Error::Short)?),
                extension: &body[4 + blocks..],
            },
            SOURCE_DESCRIPTION => {
                let mut rest = body;
                for _ in 0..count {
                    rest = chunk(rest)?.2;
                }
                if !rest.is_empty() {
                    return Err(Error::Layout);
                }
                Packet::SourceDescription(Chunks {
                    data: body,
                    left: usize::from(count),
                })
            }
            GOODBYE => {
                let sources = body.get(..4 * usize::from(count)).ok_or(Error::Short)?;
                let rest = &body[sources.len()..];
                let reason = match rest.split_first() {
                    None => None,
                    Some((&length, text)) => {
                        let length = usize::from(length);
                        let reason = text.get(..length).ok_or(Error::Short)?;
                        // The reason is padded with zeros to the next word, and nothing follows
                        // (§6.6).
                        let padding = &text[length..];
                        if rest.len() != (1 + length + 3) & !3 || padding.iter().any(|&b| b != 0) {
                            return Err(Error::Layout);
                        }
                        (length > 0).then_some(reason)
                    }
                };
                Packet::Goodbye {
                    sources: Sources(sources),
                    reason,
                }
            }
            _ => Packet::Other {
                packet_type,
                count,
                body,
            },
        })
    }
}

/// Writes a packet's header with a placeholder length, returning where it starts.
fn begin(out: &mut Vec<u8>, count: usize, packet_type: u8) -> usize {
    let start = out.len();
    out.extend_from_slice(&[0x80 | count as u8, packet_type, 0, 0]);
    start
}

/// Pads the packet begun at `start` to a word and sets its length.
fn finish(out: &mut Vec<u8>, start: usize) {
    while !(out.len() - start).is_multiple_of(4) {
        out.push(0);
    }
    let words = ((out.len() - start) / 4 - 1) as u16;
    out[start + 2..start + 4].copy_from_slice(&words.to_be_bytes());
}

/// Writes a sender report after what `out` holds.
pub fn write_sender_report(
    out: &mut Vec<u8>,
    ssrc: u32,
    info: &SenderInfo,
    reports: &[ReportBlock],
) -> Result<(), Error> {
    if reports.len() > MAX_COUNT {
        return Err(Error::TooMany);
    }
    let start = begin(out, reports.len(), SENDER_REPORT);
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&info.ntp.0.to_be_bytes());
    for value in [info.rtp_timestamp, info.packets, info.octets] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    reports.iter().for_each(|report| report.write(out));
    finish(out, start);
    Ok(())
}

/// Writes a receiver report after what `out` holds.
pub fn write_receiver_report(
    out: &mut Vec<u8>,
    ssrc: u32,
    reports: &[ReportBlock],
) -> Result<(), Error> {
    if reports.len() > MAX_COUNT {
        return Err(Error::TooMany);
    }
    let start = begin(out, reports.len(), RECEIVER_REPORT);
    out.extend_from_slice(&ssrc.to_be_bytes());
    reports.iter().for_each(|report| report.write(out));
    finish(out, start);
    Ok(())
}

/// Writes a source description of one source with its canonical name, which every compound
/// packet carries (§6.1). Text in RTCP is UTF-8 (§6.5).
pub fn write_cname(out: &mut Vec<u8>, ssrc: u32, cname: &str) -> Result<(), Error> {
    let length = u8::try_from(cname.len()).map_err(|_| Error::TooLong)?;
    let start = begin(out, 1, SOURCE_DESCRIPTION);
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&[CNAME, length]);
    out.extend_from_slice(cname.as_bytes());
    // The zero that ends the items, then padding to a word.
    out.push(0);
    finish(out, start);
    Ok(())
}

/// Writes a goodbye from `sources`, with an optional reason.
pub fn write_goodbye(
    out: &mut Vec<u8>,
    sources: &[u32],
    reason: Option<&str>,
) -> Result<(), Error> {
    if sources.len() > MAX_COUNT {
        return Err(Error::TooMany);
    }
    let reason = reason.unwrap_or_default().as_bytes();
    let length = u8::try_from(reason.len()).map_err(|_| Error::TooLong)?;
    let start = begin(out, sources.len(), GOODBYE);
    for source in sources {
        out.extend_from_slice(&source.to_be_bytes());
    }
    if length > 0 {
        out.push(length);
        out.extend_from_slice(reason);
    }
    finish(out, start);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(ssrc: u32, lost: i32) -> ReportBlock {
        ReportBlock {
            ssrc,
            fraction_lost: 12,
            cumulative_lost: lost,
            highest_sequence: 0x0001_0005,
            jitter: 77,
            last_sr: 0x1234_5678,
            delay_since_last_sr: 0x0001_0000,
        }
    }

    #[test]
    fn a_compound_packet_reads_back_as_written() {
        let info = SenderInfo {
            ntp: NtpTime(0x0102_0304_0506_0708),
            rtp_timestamp: 9,
            packets: 10,
            octets: 11,
        };
        let mut out = Vec::new();
        write_sender_report(&mut out, 1, &info, &[block(2, -5), block(3, 1 << 20)]).expect("sr");
        write_cname(&mut out, 1, "duydas@example").expect("sdes");
        write_receiver_report(&mut out, 1, &[]).expect("rr");
        write_goodbye(&mut out, &[1, 4], Some("left")).expect("bye");
        assert_eq!(out.len() % 4, 0);
        let packets: Vec<_> = packets(&out).collect::<Result<_, _>>().expect("read back");
        assert_eq!(packets.len(), 4);
        let Packet::SenderReport {
            ssrc,
            info: got,
            reports,
            extension: &[],
        } = packets[0]
        else {
            panic!("not a sender report: {:?}", packets[0]);
        };
        assert_eq!((ssrc, got), (1, info));
        assert_eq!(
            reports.collect::<Vec<_>>(),
            [block(2, -5), block(3, 1 << 20)]
        );
        let Packet::SourceDescription(mut chunks) = packets[1] else {
            panic!("not a source description");
        };
        let (source, items) = chunks.next().expect("a chunk");
        assert_eq!(source, 1);
        assert_eq!(items.collect::<Vec<_>>(), [(CNAME, &b"duydas@example"[..])]);
        assert!(chunks.next().is_none());
        assert!(
            matches!(packets[2], Packet::ReceiverReport { ssrc: 1, reports, extension: &[] } if reports.count() == 0)
        );
        let Packet::Goodbye { sources, reason } = packets[3] else {
            panic!("not a goodbye");
        };
        assert_eq!(sources.collect::<Vec<_>>(), [1, 4]);
        assert_eq!(reason, Some(&b"left"[..]));
    }

    #[test]
    fn cumulative_loss_keeps_its_sign_and_is_clamped() {
        let mut out = Vec::new();
        let blocks = [block(1, -1), block(2, i32::MAX), block(3, i32::MIN)];
        write_receiver_report(&mut out, 0, &blocks).expect("rr");
        let Some(Ok(Packet::ReceiverReport { reports, .. })) = packets(&out).next() else {
            panic!("not a receiver report");
        };
        let lost: Vec<i32> = reports.map(|report| report.cumulative_lost).collect();
        assert_eq!(lost, [-1, 0x7F_FFFF, -0x80_0000]);
    }

    #[test]
    fn round_trips_come_from_the_echoed_report() {
        let sent = NtpTime::from_unix(Duration::from_secs(1_700_000_000));
        let now = NtpTime::from_unix(Duration::from_millis(1_700_000_000_250));
        let report = ReportBlock {
            last_sr: sent.middle(),
            // Held 100 ms by the receiver.
            delay_since_last_sr: 6554,
            ..ReportBlock::default()
        };
        let rtt = report.round_trip(now).expect("a round trip");
        assert!(
            rtt.abs_diff(Duration::from_millis(150)) < Duration::from_millis(1),
            "{rtt:?}"
        );
        assert_eq!(ReportBlock::default().round_trip(now), None);
        let early = ReportBlock {
            delay_since_last_sr: 65536,
            ..report
        };
        assert_eq!(
            early.round_trip(now),
            None,
            "held longer than the whole trip"
        );
    }

    #[test]
    fn bad_packets_are_refused() {
        let mut out = Vec::new();
        write_receiver_report(&mut out, 5, &[block(1, 0)]).expect("rr");
        write_cname(&mut out, 5, "x").expect("sdes");
        for end in 1..out.len() {
            let read: Result<Vec<_>, _> = packets(&out[..end]).collect();
            // A cut at a packet's end leaves whole packets.
            assert!(read.is_err() || end == 32, "cut at {end}");
        }
        let mut version = out.clone();
        version[0] &= 0x3F;
        assert_eq!(packets(&version).next(), Some(Err(Error::Version)));
        // Padding on the first of two packets.
        let mut padded = out.clone();
        padded[0] |= 0x20;
        assert_eq!(packets(&padded).next(), Some(Err(Error::Padding)));
        // A report count past the packet.
        let mut counted = out.clone();
        counted[0] = 0x82;
        assert_eq!(packets(&counted).next(), Some(Err(Error::Short)));
        let mut sink = Vec::new();
        assert_eq!(
            write_receiver_report(&mut sink, 0, &[block(0, 0); 32]),
            Err(Error::TooMany)
        );
        assert_eq!(
            write_cname(&mut sink, 0, &"a".repeat(256)),
            Err(Error::TooLong)
        );
        assert!(sink.is_empty());
    }

    #[test]
    fn bytes_out_of_place_are_refused() {
        // Padding of one byte: it must count whole words.
        let odd = [0xA0, 201, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1];
        assert_eq!(packets(&odd).next(), Some(Err(Error::Padding)));
        let mut words = odd;
        words[11] = 4;
        assert!(matches!(
            packets(&words).next(),
            Some(Ok(Packet::ReceiverReport { ssrc: 1, .. }))
        ));
        // A chunk whose end is not zeros.
        let mut sdes = Vec::new();
        write_cname(&mut sdes, 5, "ab").expect("sdes");
        let last = sdes.len() - 1;
        sdes[last] = 0xFF;
        assert_eq!(packets(&sdes).next(), Some(Err(Error::Layout)));
        // A word after a goodbye's reason.
        let mut bye = Vec::new();
        write_goodbye(&mut bye, &[1], Some("x")).expect("bye");
        let mut longer = bye.clone();
        longer.extend_from_slice(&[0; 4]);
        longer[3] += 1;
        assert_eq!(packets(&longer).next(), Some(Err(Error::Layout)));
        // Padding after a goodbye's reason that is not zeros.
        let last = bye.len() - 1;
        bye[last] = 0xFF;
        assert_eq!(packets(&bye).next(), Some(Err(Error::Layout)));
    }

    #[test]
    fn a_profile_extension_after_the_reports_is_kept() {
        let data = [0x80, 201, 0, 2, 0, 0, 0, 1, 0xDE, 0xAD, 0xBE, 0xEF];
        assert!(matches!(
            packets(&data).next(),
            Some(Ok(Packet::ReceiverReport { ssrc: 1, reports, extension: [0xDE, 0xAD, 0xBE, 0xEF] }))
                if reports.count() == 0
        ));
    }

    #[test]
    fn any_bytes_are_read_or_refused() {
        let mut rng = crate::testing::Rng(11);
        let mut seed = Vec::new();
        let info = SenderInfo::default();
        write_sender_report(&mut seed, 1, &info, &[block(2, 3)]).expect("sr");
        write_cname(&mut seed, 1, "name").expect("sdes");
        write_goodbye(&mut seed, &[1], Some("bye")).expect("bye");
        for _ in 0..50_000 {
            let data = rng.mutate(&seed);
            for packet in packets(&data) {
                // Reading every part of what parsed must not fail either.
                match packet {
                    Ok(
                        Packet::SenderReport { reports, .. }
                        | Packet::ReceiverReport { reports, .. },
                    ) => {
                        reports.for_each(drop);
                    }
                    Ok(Packet::SourceDescription(chunks)) => {
                        chunks.for_each(|(_, items)| items.for_each(drop));
                    }
                    Ok(Packet::Goodbye { sources, .. }) => sources.for_each(drop),
                    Ok(Packet::Other { .. }) | Err(_) => {}
                }
            }
        }
    }

    #[test]
    fn ntp_time_counts_from_1900() {
        let time = NtpTime::from_unix(Duration::new(0, 500_000_000));
        assert_eq!(time.0 >> 32, NTP_UNIX);
        assert_eq!(time.0 & 0xFFFF_FFFF, 1 << 31);
        assert_eq!(time.middle(), ((NTP_UNIX as u32) << 16) | 0x8000);
        // Far times wrap, as NTP's seconds do, rather than overflow.
        let _ = NtpTime::from_unix(Duration::MAX);
    }
}
