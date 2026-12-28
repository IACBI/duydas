//! A call's media at the client: what the microphone hears, made into RTP packets, and the
//! packets of the others in the call, made into what the speakers play (ADR 0055).
//!
//! [`Media`] puts the parts together, sans-IO, for one call:
//!
//! - **Out:** each 10 ms the microphone gives goes through the echo canceller (ADR 0047) and
//!   the noise suppressor, which turns down the echo left too (ADR 0046, ADR 0048). Each 20 ms
//!   is encoded with Opus (ADR 0045), in-band forward error correction and DTX on, and written
//!   as an RTP packet (ADR 0044) for the transport to protect and send (ADR 0054).
//! - **In:** each source the SFU forwards, told apart by its SSRC, has its reception statistics,
//!   its jitter buffer and its Opus decoder. Each 20 ms the speakers need, every source gives a
//!   frame, decoded, recovered from the next packet's redundancy, or concealed, and the frames
//!   are mixed. What is mixed is what the echo canceller is told is played.
//! - **Reports:** RTCP's sender or receiver report with the canonical name goes about every
//!   four seconds (RFC 3550 §6.3), so that the SFU hears the client even while it is muted
//!   (ADR 0054). Reports from the others give the round trip and the loss they see, which
//!   tunes how much redundancy Opus sends.
//!
//! The caller moves audio between the devices and this, at the devices' pace, and packets
//! between this and the transport.

use std::fmt;
use std::time::{Duration, Instant};

use duydas_sys::crypto;
use duydas_sys::opus::{self, Application, Channels, Decoder, Encoder, Signal};

use crate::echo::EchoCanceller;
use crate::jitter::{self, JitterBuffer, Playout};
use crate::noise::{self, NoiseSuppressor};
use crate::reception::Reception;
use crate::rtcp::{self, NtpTime, ReportBlock, SenderInfo};
use crate::rtp::{self, Form, Header};

#[cfg(test)]
mod tests;

/// The sample rate of everything here: the devices', the processing's and Opus's.
pub const RATE: u32 = 48_000;
/// What the microphone is taken in: 10 ms.
pub const HOP: usize = 480;
/// What a packet carries and the speakers are given: 20 ms.
pub const FRAME: usize = 960;
/// The RTP payload type of Opus: 111, which browsers offer for it. It is a dynamic one, so the
/// two ends agree on it (RFC 7587 §7).
pub const PAYLOAD_TYPE: u8 = 111;
/// The most sources played at once, each with a decoder. When all are taken, a new source takes
/// the place of the one whose voice paused longest, if it paused for [`IDLE`] or more.
pub const MAX_SOURCES: usize = 16;

/// How loud one source can be made: twice as loud as it comes, or 6 dB.
pub const MOST_SOURCE_VOLUME: f32 = 2.0;

/// Opus's bitrate: within the 28 to 40 kb/s RFC 7587 §3.1.1 gives for fullband speech. libopus
/// takes the redundancy for lost packets out of it.
const BITRATE: u32 = 32_000;
/// The share of packets taken to be lost while no report counts: enough for Opus to send some
/// redundancy from the start, and after the reports stop.
const INITIAL_LOSS: u8 = 5;
/// RTCP's least interval, halved for the first report (RFC 3550 §6.2).
const REPORT_INTERVAL: Duration = Duration::from_secs(5);
/// A source whose voice has not come for this long has gone, or is muted, and its decoder is
/// freed: five report intervals and more (RFC 3550 §6.3.5), as long as the SFU waits for a
/// silent client (ADR 0054). Its reports do not keep it.
const SOURCE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a source's voice has paused before a new source may take its place.
pub const IDLE: Duration = Duration::from_secs(2);
/// How long a source that said goodbye is remembered, so that its packets still on the way do
/// not bring it back.
const GONE: Duration = Duration::from_secs(5);
/// How long each one's report on this stream counts: the most any of them says is lost sizes
/// Opus's redundancy, so that one listener's clean path does not undo another's losses.
const LOSS_WINDOW: Duration = Duration::from_secs(10);
/// The longest Opus packet of one frame: its table-of-contents byte and a frame of at most
/// 1275 bytes (RFC 6716 §3.2.1, §3.4).
const MAX_PAYLOAD: usize = 1 + 1275;
/// What the processing holds a sample before it is encoded: the noise suppressor's delay.
const PROCESSING: Duration = Duration::from_millis((noise::DELAY * 1000 / RATE as usize) as u64);

/// A frame at -50 dBFS or above is someone's voice: what is left of a room's noise once it is suppressed
/// is below. This is its mean square.
const LOUD: f32 = 1e-5;
/// Someone still speaks for so long after such a frame, as there are pauses between words.
const BETWEEN_WORDS: Duration = Duration::from_millis(300);

/// Why the media could not be set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Opus refused.
    Opus(opus::Error),
    /// No random numbers for the stream's identifiers.
    Random(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Opus(error) => write!(f, "Opus: {error}"),
            Self::Random(error) => write!(f, "random numbers: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Opus(error) => Some(error),
            Self::Random(error) => Some(error),
        }
    }
}

impl From<opus::Error> for Error {
    fn from(error: opus::Error) -> Self {
        Self::Opus(error)
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        Self::Random(error)
    }
}

/// How the call's own stream is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// RTP packets sent.
    pub packets: u32,
    /// Their payloads' bytes.
    pub octets: u32,
    /// The round trip the latest report on this stream showed.
    pub round_trip: Option<Duration>,
    /// The share of this stream's packets lost, in 1/256: the most that any report in the last
    /// 10 s said.
    pub fraction_lost: Option<u8>,
}

/// How one source is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceStats {
    /// Its synchronization source.
    pub ssrc: u32,
    /// Packets lost; duplicates count against it.
    pub lost: i64,
    /// The interarrival jitter.
    pub jitter: Duration,
    /// What the jitter buffer holds.
    pub buffered: Duration,
    /// What the jitter buffer did.
    pub playout: jitter::Stats,
}

/// The microphone's side.
struct Sender {
    echo: EchoCanceller,
    noise: NoiseSuppressor,
    encoder: Encoder,
    estimate: [f32; HOP],
    hop: [f32; HOP],
    frame: [f32; FRAME],
    filled: usize,
    sequence: u16,
    /// The next frame's timestamp.
    timestamp: u32,
    /// The next packet sent starts a talkspurt: the first, and the first after a pause.
    marker: bool,
    muted: bool,
    /// The frame before was not encoded for being muted: what Opus holds of before is stale.
    resumed: bool,
    /// The loss Opus was last told, in percent.
    loss: u8,
    packets: u32,
    octets: u32,
    /// Whether a packet went since the last report, and in the interval before it: a sender
    /// report goes while either did (RFC 3550 §6.3.8).
    sent: bool,
    sent_before: bool,
    /// The last frame's timestamp and when it was complete.
    framed: Option<(u32, Instant)>,
    /// When there was voice last.
    loud: Option<Instant>,
    encoded: [u8; MAX_PAYLOAD],
    packet: Vec<u8>,
}

/// One of the others.
struct Source {
    ssrc: u32,
    reception: Reception,
    jitter: JitterBuffer,
    decoder: Decoder,
    /// When its last packet came.
    heard: Instant,
    /// Whether a packet came since the last report: a report has a block only on those.
    fresh: bool,
    /// When a frame of it with voice was played last.
    loud: Option<Instant>,
}

/// A call's media at the client.
pub struct Media {
    ssrc: u32,
    cname: String,
    sender: Sender,
    sources: Vec<Source>,
    mix: [f32; FRAME],
    decoded: [f32; FRAME],
    volume: f32,
    /// How loud these sources are played before they are mixed. The others are played as they come.
    source_volumes: Vec<(u32, f32)>,
    /// The wall clock at an instant, for RTCP's NTP times.
    anchor: Instant,
    unix: Duration,
    next_report: Instant,
    /// SplitMix64, seeded from the cryptography library, for when reports go.
    random: u64,
    round_trip: Option<Duration>,
    /// Each one's latest report on this stream: who, the loss, and when.
    losses: [Option<(u32, u8, Instant)>; MAX_SOURCES],
    /// Sources that said goodbye, and when.
    gone: [Option<(u32, Instant)>; MAX_SOURCES],
    blocks: [ReportBlock; MAX_SOURCES],
}

impl fmt::Debug for Media {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Media")
            .field("ssrc", &self.ssrc)
            .field("muted", &self.sender.muted)
            .field("sources", &self.sources.len())
            .finish_non_exhaustive()
    }
}

impl Media {
    /// The media of a call that starts `now`, when the wall clock reads `unix` since the Unix
    /// epoch. The stream's SSRC, first sequence number and first timestamp are random
    /// (RFC 3550 §5.1). So is its canonical name: 96 bits in Base64 (RFC 7022 §4.2, §5), new
    /// for each call (§4.1). These do not link one call to another.
    pub fn new(now: Instant, unix: Duration) -> Result<Self, Error> {
        let mut random = [0u8; 4 + 2 + 4 + 12 + 8];
        crypto::fill_random(&mut random)?;
        let ssrc = u32::from_be_bytes([random[0], random[1], random[2], random[3]]);
        let sequence = u16::from_be_bytes([random[4], random[5]]);
        let timestamp = u32::from_be_bytes([random[6], random[7], random[8], random[9]]);
        let cname = base64(&random[10..22]);
        let mut seed = [0u8; 8];
        seed.copy_from_slice(&random[22..]);

        let mut encoder = Encoder::new(Channels::Mono, Application::Voip)?;
        encoder.set_bitrate(BITRATE)?;
        encoder.set_signal(Signal::Voice)?;
        encoder.set_inband_fec(true)?;
        encoder.set_packet_loss(INITIAL_LOSS)?;
        encoder.set_dtx(true)?;

        let mut media = Self {
            ssrc,
            cname,
            sender: Sender {
                echo: EchoCanceller::new(),
                noise: NoiseSuppressor::new(),
                encoder,
                estimate: [0.0; HOP],
                hop: [0.0; HOP],
                frame: [0.0; FRAME],
                filled: 0,
                sequence,
                timestamp,
                marker: true,
                muted: false,
                resumed: false,
                loss: INITIAL_LOSS,
                packets: 0,
                octets: 0,
                sent: false,
                sent_before: false,
                framed: None,
                loud: None,
                encoded: [0; MAX_PAYLOAD],
                packet: Vec::with_capacity(12 + MAX_PAYLOAD),
            },
            sources: Vec::new(),
            mix: [0.0; FRAME],
            decoded: [0.0; FRAME],
            volume: 1.0,
            source_volumes: Vec::new(),
            anchor: now,
            unix,
            next_report: now,
            random: u64::from_le_bytes(seed),
            round_trip: None,
            losses: [None; MAX_SOURCES],
            gone: [None; MAX_SOURCES],
            blocks: [ReportBlock::default(); MAX_SOURCES],
        };
        media.next_report = now + media.interval(REPORT_INTERVAL / 2);
        Ok(media)
    }

    /// The stream's synchronization source.
    pub fn ssrc(&self) -> u32 {
        self.ssrc
    }

    /// Makes it this one, such as one that a server gave. Only before anything is sent.
    pub fn set_ssrc(&mut self, ssrc: u32) {
        self.ssrc = ssrc;
    }

    /// The canonical name the reports carry.
    pub fn cname(&self) -> &str {
        &self.cname
    }

    /// Stops sending voice, or starts again. The caller still gives the microphone's hops, so
    /// that the echo canceller goes on learning; reports go on. Nothing taken in while muted is
    /// sent after.
    pub fn set_muted(&mut self, muted: bool) {
        self.sender.muted = muted;
    }

    /// Whether voice is not sent.
    pub fn muted(&self) -> bool {
        self.sender.muted
    }

    /// Sets how loud the others are played, from 0 for silence to 1 for as they come. Anything
    /// beyond is taken for the nearer of the two, and NaN for silence.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
    }

    /// Sets how loud each of these sources is played, whether it is there already or comes later, from
    /// 0 for silence over 1 for as it comes to [`MOST_SOURCE_VOLUME`]. All others are played as they
    /// come. Anything beyond is taken for the nearer of the two ends, and NaN for silence.
    pub fn set_source_volumes(&mut self, mut volumes: Vec<(u32, f32)>) {
        for (_, volume) in &mut volumes {
            *volume = if volume.is_nan() {
                0.0
            } else {
                volume.clamp(0.0, MOST_SOURCE_VOLUME)
            };
        }
        self.source_volumes = volumes;
    }

    /// Takes 10 ms the microphone captured, and gives the RTP packet to send, unprotected, once
    /// 20 ms are encoded; none in a pause (DTX) or while muted.
    ///
    /// Every 10 ms the device captures is to be given, in order: a hop of zeros for each one
    /// the device lost, which keeps the echo canceller's count exact (ADR 0047).
    pub fn capture(&mut self, hop: &[f32; HOP], now: Instant) -> Option<&[u8]> {
        let sender = &mut self.sender;
        sender.hop = *hop;
        sender
            .echo
            .process_with_estimate(&mut sender.hop, &mut sender.estimate);
        // Muted, the suppressor is given silence: what it holds is heard after unmuting.
        if sender.muted {
            sender.hop.fill(0.0);
        }
        sender
            .noise
            .process_with_echo(&mut sender.hop, &sender.estimate);
        sender.frame[sender.filled..sender.filled + HOP].copy_from_slice(&sender.hop);
        sender.filled += HOP;
        if sender.filled < FRAME {
            return None;
        }
        sender.filled = 0;
        let timestamp = sender.timestamp;
        sender.timestamp = timestamp.wrapping_add(FRAME as u32);
        sender.framed = Some((timestamp, now));
        if sender.muted {
            sender.marker = true;
            sender.resumed = true;
            sender.loud = None;
            return None;
        }
        // Reports stop counting with time, not only when the next comes.
        let loss = loss_percent(&self.losses, now);
        if loss != sender.loss && sender.encoder.set_packet_loss(loss).is_ok() {
            sender.loss = loss;
        }
        if sender.resumed {
            sender.resumed = false;
            // What it holds is from before muting, maybe minutes ago.
            let _ = sender.encoder.reset();
        }
        let length = match sender.encoder.encode(&sender.frame, &mut sender.encoded) {
            // With DTX, a packet of two bytes or fewer stands for a pause and need not go.
            Ok(length) if length > 2 => length,
            _ => {
                sender.marker = true;
                return None;
            }
        };
        if is_loud(&sender.frame) {
            sender.loud = Some(now);
        }
        let header = Header {
            marker: sender.marker,
            payload_type: PAYLOAD_TYPE,
            sequence: sender.sequence,
            timestamp,
            ssrc: self.ssrc,
        };
        sender.packet.clear();
        rtp::write(
            &header,
            &[],
            &[],
            Form::OneByte,
            &sender.encoded[..length],
            &mut sender.packet,
        )
        .ok()?;
        sender.sequence = sender.sequence.wrapping_add(1);
        sender.marker = false;
        sender.packets = sender.packets.wrapping_add(1);
        sender.octets = sender.octets.wrapping_add(length as u32);
        sender.sent = true;
        Some(&sender.packet)
    }

    /// Takes an RTP packet the transport opened. Packets of another payload type, with the
    /// stream's own SSRC, of a source that said goodbye in the last 5 s, or of a new source
    /// when [`MAX_SOURCES`] are taken and none has paused, are dropped.
    pub fn receive_rtp(&mut self, data: &[u8], now: Instant) {
        let Ok(packet) = rtp::Packet::parse(data) else {
            return;
        };
        let header = packet.header;
        if header.payload_type != PAYLOAD_TYPE
            || header.ssrc == self.ssrc
            || packet.payload.is_empty()
        {
            return;
        }
        let index = match self.sources.iter().position(|s| s.ssrc == header.ssrc) {
            Some(index) => index,
            None => {
                if self.gone.iter().flatten().any(|&(ssrc, at)| {
                    ssrc == header.ssrc && now.saturating_duration_since(at) < GONE
                }) {
                    return;
                }
                let place = if self.sources.len() < MAX_SOURCES {
                    None
                } else {
                    let (index, paused) = self
                        .sources
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, source)| source.heard)
                        .expect("sources");
                    if now.saturating_duration_since(paused.heard) < IDLE {
                        return;
                    }
                    Some(index)
                };
                let Ok(decoder) = Decoder::new(Channels::Mono) else {
                    return;
                };
                let source = Source {
                    ssrc: header.ssrc,
                    reception: Reception::new(header.ssrc, RATE),
                    jitter: JitterBuffer::new(jitter::Config::default()),
                    decoder,
                    heard: now,
                    fresh: false,
                    loud: None,
                };
                match place {
                    Some(index) => {
                        self.sources[index] = source;
                        index
                    }
                    None => {
                        self.sources.push(source);
                        self.sources.len() - 1
                    }
                }
            }
        };
        let source = &mut self.sources[index];
        // The jitter buffer follows the timestamps, a jump in them included (ADR 0044): a
        // restart of the sequence numbers alone leaves what it holds good.
        if source
            .reception
            .receive(header.sequence, header.timestamp, now)
            .is_none()
        {
            return;
        }
        source.jitter.push(header.timestamp, packet.payload, now);
        source.heard = now;
        source.fresh = true;
    }

    /// Takes an RTCP compound packet the transport opened: sender reports give the times
    /// that reports on their sources echo, reports on this stream give the round trip and the
    /// loss, and goodbyes end their sources.
    ///
    /// Each one's report on this stream counts for 10 s, and the most any says is lost sizes
    /// the redundancy: an SFU that forwards every listener's reports gets no flapping from it.
    pub fn receive_rtcp(&mut self, data: &[u8], now: Instant) {
        for packet in rtcp::packets(data) {
            let Ok(packet) = packet else {
                break;
            };
            match packet {
                rtcp::Packet::SenderReport {
                    ssrc,
                    info,
                    reports,
                    ..
                } => {
                    if let Some(source) = self.sources.iter_mut().find(|s| s.ssrc == ssrc) {
                        source.reception.sender_report(info.ntp, now);
                    }
                    self.reported(ssrc, reports, now);
                }
                rtcp::Packet::ReceiverReport { ssrc, reports, .. } => {
                    self.reported(ssrc, reports, now);
                }
                rtcp::Packet::Goodbye { sources, .. } => {
                    for ssrc in sources {
                        // Remembered whether or not it was playing: the goodbye may have come
                        // before its first packet, or after it gave up its place.
                        if let Some(index) = self.sources.iter().position(|s| s.ssrc == ssrc) {
                            self.sources.swap_remove(index);
                        }
                        let slot = self
                            .gone
                            .iter_mut()
                            .min_by_key(|slot| slot.map(|(_, at)| at))
                            .expect("slots");
                        *slot = Some((ssrc, now));
                    }
                }
                _ => {}
            }
        }
    }

    fn reported(&mut self, reporter: u32, reports: rtcp::Reports<'_>, now: Instant) {
        let ntp = self.ntp(now);
        let Some(block) = reports.filter(|block| block.ssrc == self.ssrc).last() else {
            return;
        };
        if let Some(round_trip) = block.round_trip(ntp) {
            self.round_trip = Some(round_trip);
        }
        // The reporter's own slot, else a free one, else the oldest.
        let slot = match self
            .losses
            .iter()
            .position(|slot| slot.is_some_and(|(ssrc, ..)| ssrc == reporter))
        {
            Some(index) => &mut self.losses[index],
            None => self
                .losses
                .iter_mut()
                .min_by_key(|slot| slot.map(|(.., at)| at))
                .expect("slots"),
        };
        *slot = Some((reporter, block.fraction_lost, now));
    }

    /// Gives the next 20 ms for the speakers: every source's frame, mixed. To be called each
    /// time the device needs 20 ms, silence included, in order: the echo canceller is told
    /// that this is played, and the jitter buffers that it is each frame's turn.
    pub fn play(&mut self, now: Instant) -> &[f32; FRAME] {
        self.sources
            .retain(|source| now.saturating_duration_since(source.heard) < SOURCE_TIMEOUT);
        self.mix.fill(0.0);
        let pcm = &mut self.decoded;
        for source in &mut self.sources {
            let decoded = match source.jitter.pop(now) {
                Playout::Silence => continue,
                Playout::Frame(packet) => source.decoder.decode(packet, pcm),
                Playout::Recover(next) => source.decoder.recover(next, pcm),
                Playout::Conceal => source.decoder.conceal(pcm),
            };
            // Only 20 ms frames are sent; anything else, or a packet that does not decode,
            // is concealed.
            if decoded != Ok(FRAME) && source.decoder.conceal(pcm) != Ok(FRAME) {
                continue;
            }
            // They speak also if the user does not hear them.
            if is_loud(pcm) {
                source.loud = Some(now);
            }
            let mut volumes = self.source_volumes.iter();
            let volume = volumes.find(|(ssrc, _)| *ssrc == source.ssrc);
            let volume = volume.map_or(1.0, |(_, volume)| *volume);
            for (mixed, sample) in self.mix.iter_mut().zip(pcm.iter()) {
                *mixed += sample * volume;
            }
        }
        for sample in &mut self.mix {
            *sample = sample.clamp(-1.0, 1.0) * self.volume;
        }
        // At the volume played: a change of it is then no change of the echo's way.
        self.sender.echo.render(&self.mix);
        &self.mix
    }

    /// When the next report is due.
    pub fn poll_timeout(&self) -> Instant {
        self.next_report
    }

    /// Writes the RTCP compound packet to send after what `out` holds, if one is due by
    /// `now`, unprotected; true if it did.
    pub fn poll_report(&mut self, now: Instant, out: &mut Vec<u8>) -> bool {
        if now < self.next_report {
            return false;
        }
        self.report(now, out);
        self.next_report = now + self.interval(REPORT_INTERVAL);
        true
    }

    /// Writes a report and a goodbye after what `out` holds, for when the call ends
    /// (RFC 3550 §6.6). Nothing is to be sent after it.
    pub fn goodbye(&mut self, now: Instant, out: &mut Vec<u8>) {
        self.report(now, out);
        // A goodbye of one source and no reason always fits.
        let _ = rtcp::write_goodbye(out, &[self.ssrc], None);
    }

    /// How the stream is doing, `now`.
    pub fn stats(&self, now: Instant) -> Stats {
        Stats {
            packets: self.sender.packets,
            octets: self.sender.octets,
            round_trip: self.round_trip,
            fraction_lost: worst_loss(&self.losses, now),
        }
    }

    /// The sources of all who speak `now`, this end's own among them.
    pub fn speaking(&self, now: Instant) -> impl Iterator<Item = u32> + '_ {
        let own = (self.ssrc, self.sender.loud);
        let others = self.sources.iter().map(|source| (source.ssrc, source.loud));
        let speaks = move |loud: Option<Instant>| {
            loud.is_some_and(|at| now.saturating_duration_since(at) < BETWEEN_WORDS)
        };
        std::iter::once(own)
            .chain(others)
            .filter(move |&(_, loud)| speaks(loud))
            .map(|(ssrc, _)| ssrc)
    }

    /// How each source is doing.
    pub fn sources(&self) -> impl Iterator<Item = SourceStats> + '_ {
        self.sources.iter().map(|source| SourceStats {
            ssrc: source.ssrc,
            lost: source.reception.lost(),
            jitter: source.reception.jitter_time(),
            buffered: source.jitter.buffered(),
            playout: source.jitter.stats(),
        })
    }

    /// A sender report while voice went in this interval or the one before, a receiver report
    /// otherwise, with a block on each source heard since the last (RFC 3550 §6.4), then the
    /// canonical name.
    fn report(&mut self, now: Instant, out: &mut Vec<u8>) {
        let mut count = 0;
        for source in self.sources.iter_mut().filter(|source| source.fresh) {
            source.fresh = false;
            self.blocks[count] = source.reception.report(now);
            count += 1;
        }
        let blocks = &self.blocks[..count];
        // At most MAX_SOURCES blocks, which a report holds, and a name of 16 characters.
        let _ = if self.sender.sent || self.sender.sent_before {
            let ntp = self.ntp(now);
            let rtp_timestamp = self.sender.framed.map_or(0, |(timestamp, at)| {
                // The frame's first sample was taken a frame and the processing before it was
                // complete.
                let since =
                    now.saturating_duration_since(at) + Duration::from_millis(20) + PROCESSING;
                let units = since.as_nanos() * u128::from(RATE) / 1_000_000_000;
                timestamp.wrapping_add(units as u32)
            });
            let info = SenderInfo {
                ntp,
                rtp_timestamp,
                packets: self.sender.packets,
                octets: self.sender.octets,
            };
            rtcp::write_sender_report(out, self.ssrc, &info, blocks)
        } else {
            rtcp::write_receiver_report(out, self.ssrc, blocks)
        };
        let _ = rtcp::write_cname(out, self.ssrc, &self.cname);
        self.sender.sent_before = self.sender.sent;
        self.sender.sent = false;
    }

    /// The time between reports: `minimum` times a random factor from 0.5 to 1.5, over
    /// e − 3/2, as RFC 3550 §6.3.1 has it. The division makes up for timer reconsideration,
    /// left out here, so the mean is 4.1 s and not 5.
    fn interval(&mut self, minimum: Duration) -> Duration {
        self.random = self.random.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let unit = (z >> 11) as f64 / (1u64 << 53) as f64;
        minimum.mul_f64((0.5 + unit) / (std::f64::consts::E - 1.5))
    }

    fn ntp(&self, now: Instant) -> NtpTime {
        NtpTime::from_unix(self.unix + now.saturating_duration_since(self.anchor))
    }
}

fn is_loud(frame: &[f32; FRAME]) -> bool {
    let sum: f32 = frame.iter().map(|sample| sample * sample).sum();
    sum >= LOUD * FRAME as f32
}

/// The most that a report in the last 10 s said was lost of the stream, in 1/256.
fn worst_loss(losses: &[Option<(u32, u8, Instant)>], now: Instant) -> Option<u8> {
    losses
        .iter()
        .flatten()
        .filter(|(.., at)| now.saturating_duration_since(*at) < LOSS_WINDOW)
        .map(|&(_, lost, _)| lost)
        .max()
}

/// The loss Opus is to size its redundancy for, in percent: the worst reported, and at least
/// 1% so that some goes even while none is lost; while no report counts, 5%.
fn loss_percent(losses: &[Option<(u32, u8, Instant)>], now: Instant) -> u8 {
    worst_loss(losses, now).map_or(INITIAL_LOSS, |lost| {
        (u16::from(lost) * 100).div_ceil(256).max(1) as u8
    })
}

/// `bytes` in Base64, with padding (RFC 4648 §4).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, &byte)| {
            word | u32::from(byte) << (16 - 8 * i)
        });
        for i in 0..4 {
            text.push(if i <= chunk.len() {
                char::from(ALPHABET[(word >> (18 - 6 * i)) as usize & 63])
            } else {
                '='
            });
        }
    }
    text
}
