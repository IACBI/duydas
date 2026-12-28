//! SRTP and SRTCP (RFC 3711): RTP and RTCP packets encrypted and authenticated, with the
//! profiles DTLS-SRTP negotiates (RFC 5764, RFC 7714), on the cryptography of
//! `duydas_sys::crypto` (ADR 0049).
//!
//! A master key protects one direction: [`Outbound`] protects what this side sends, and
//! [`Inbound`] checks and opens what the other side sends. For every RTP source each keeps the
//! highest packet index it has seen and a window of the [`WINDOW`] indices ending at it, so that
//! no index is protected twice, which would reuse a key stream, and none is accepted twice,
//! which would let a replay through (RFC 3711 §3.3.2). For RTCP the receiver keeps the same, and
//! the sender each source's next index.
//!
//! Keys are derived as DTLS-SRTP derives them: with the AES-CM PRF and a key derivation rate of
//! zero (RFC 5764 §4.1.2), so once, when the context is made. RTP header extensions travel in the
//! clear, authenticated (RFC 6904's encryption of them is not used). There is no MKI.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;

use duydas_sys::crypto::{self, AesCtr, AesGcm, HmacSha1};

#[cfg(test)]
mod tests;

/// How many indices a context remembers for each source, the highest among them. RFC 3711 asks
/// for at least 64.
pub const WINDOW: u64 = 128;

/// The most sources a context keeps, for RTP and for RTCP each. Sources are never forgotten
/// while the key lives: forgetting one would let an old packet of it in again, or, when
/// sending, reuse its key stream.
pub const MAX_STREAMS: usize = 1024;

/// The longest packet taken, protected or not: no UDP payload is longer.
pub const MAX_PACKET: usize = 65_535;

/// An SRTP packet index is 48 bits: the rollover counter, then the sequence number.
const RTP_INDICES: u64 = 1 << 48;
/// An SRTCP index is 31 bits.
const RTCP_INDICES: u64 = 1 << 31;
/// The SRTCP E flag: the packet is encrypted.
const ENCRYPTED: u32 = 1 << 31;
/// An RTCP packet's first header: its first word, then the sender's SSRC.
const RTCP_HEADER: usize = 8;

/// A protection profile: which transforms protect the packets, and how long keys and tags are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    /// AES-128 in counter mode, with HMAC-SHA-1 tags cut to 80 bits (RFC 3711 §5). WebRTC
    /// requires it (RFC 8827 §6.5).
    Aes128CmHmacSha1_80,
    /// AES-128-GCM (RFC 7714).
    AeadAes128Gcm,
    /// AES-256-GCM (RFC 7714).
    AeadAes256Gcm,
}

impl Profile {
    /// Every profile, the preferred first: the GCM ones authenticate and encrypt in one pass,
    /// with a longer tag.
    pub const ALL: [Self; 3] = [
        Self::AeadAes128Gcm,
        Self::AeadAes256Gcm,
        Self::Aes128CmHmacSha1_80,
    ];

    /// The profile DTLS-SRTP's `use_srtp` extension names with `id` (RFC 5764 §4.1.2,
    /// RFC 7714 §14.2), if it is one of these.
    pub fn from_id(id: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|profile| profile.id() == id)
    }

    /// The profile's number in DTLS-SRTP's `use_srtp` extension.
    pub fn id(self) -> u16 {
        match self {
            Self::Aes128CmHmacSha1_80 => 0x0001,
            Self::AeadAes128Gcm => 0x0007,
            Self::AeadAes256Gcm => 0x0008,
        }
    }

    /// The master key's length in bytes.
    pub fn key_length(self) -> usize {
        match self {
            Self::Aes128CmHmacSha1_80 | Self::AeadAes128Gcm => 16,
            Self::AeadAes256Gcm => 32,
        }
    }

    /// The master salt's length in bytes.
    pub fn salt_length(self) -> usize {
        match self {
            Self::Aes128CmHmacSha1_80 => 14,
            Self::AeadAes128Gcm | Self::AeadAes256Gcm => 12,
        }
    }

    /// The bytes protecting adds to an RTP packet: the tag.
    pub fn rtp_overhead(self) -> usize {
        self.tag()
    }

    /// The bytes protecting adds to an RTCP packet: the tag, the E flag and the SRTCP index.
    pub fn rtcp_overhead(self) -> usize {
        self.tag() + 4
    }

    /// The most packets of each kind, RTP then RTCP, that one master key may protect or open,
    /// whatever their sources: RFC 5764 §4.1.2 and §4.4 for AES-CM, RFC 7714 §12 for GCM. Past
    /// them, a key MUST NOT be used either way.
    pub fn lifetime(self) -> (u64, u64) {
        match self {
            Self::Aes128CmHmacSha1_80 => (1 << 31, 1 << 31),
            Self::AeadAes128Gcm | Self::AeadAes256Gcm => (1 << 48, 1 << 31),
        }
    }

    fn tag(self) -> usize {
        match self {
            Self::Aes128CmHmacSha1_80 => 10,
            Self::AeadAes128Gcm | Self::AeadAes256Gcm => AesGcm::TAG,
        }
    }
}

/// Why a packet was not protected or not accepted, or a context not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The master key or salt is not the length the profile takes.
    KeyLength,
    /// Not a packet SRTP takes: shorter than its header (and tag), not version 2, longer than
    /// [`MAX_PACKET`], or one that protecting would take past it. Also an SRTCP packet sent
    /// unencrypted, which Duydaş's peers never send.
    Malformed,
    /// The tag does not match: the packet was changed, or protected under another key.
    Authentication,
    /// The packet's index was taken before, or is older than [`WINDOW`] allows. Received, it is
    /// a replay or a copy; sent, protecting it would reuse a key stream.
    Replayed,
    /// The key has processed all the packets its profile allows ([`Profile::lifetime`]), or a
    /// source's index would pass 2^48 for RTP or 2^31 for RTCP (RFC 3711 §3.3.1, §9.2): a new
    /// key is needed.
    KeyExhausted,
    /// More sources than [`MAX_STREAMS`].
    TooManyStreams,
    /// The cryptography library failed.
    Crypto(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyLength => f.write_str("the master key or salt is the wrong length"),
            Self::Malformed => f.write_str("not a packet SRTP takes"),
            Self::Authentication => f.write_str("the authentication tag does not match"),
            Self::Replayed => f.write_str("the packet index was taken before, or is too old"),
            Self::KeyExhausted => f.write_str("the key has protected all the packets it may"),
            Self::TooManyStreams => f.write_str("too many sources under one key"),
            Self::Crypto(error) => write!(f, "cryptography: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto(error) => Some(error),
            _ => None,
        }
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        match error {
            crypto::Error::BadTag => Self::Authentication,
            other => Self::Crypto(other),
        }
    }
}

/// Bytes wiped when dropped: derived keys on their way into the library, and session salts.
struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

/// The session keys of one kind of packet, RTP or RTCP, derived from the master key.
enum Transform {
    CmHmac {
        cipher: AesCtr,
        auth: HmacSha1,
        salt: Secret<14>,
    },
    Gcm {
        cipher: AesGcm,
        salt: Secret<12>,
    },
}

/// The labels of RFC 3711 §4.3: the first of RTP's three keys, and of RTCP's.
const RTP_LABELS: u8 = 0x00;
const RTCP_LABELS: u8 = 0x03;

/// Which kind of packet a transform works on, which decides what its tag covers besides the
/// packet: RTP's rollover counter, or RTCP's E flag and index, which go in the packet.
#[derive(Clone, Copy)]
enum Kind {
    Rtp,
    Rtcp,
}

impl Kind {
    /// The bytes after the encrypted part, which the tag covers: RTCP's E flag and index.
    fn trailer(self, index: u64) -> ([u8; 4], usize) {
        match self {
            Self::Rtp => ([0; 4], 0),
            Self::Rtcp => ((ENCRYPTED | index as u32).to_be_bytes(), 4),
        }
    }

    /// What HMAC covers after the packet: RTP's rollover counter (RFC 3711 §4.2).
    fn rollover(self, index: u64) -> ([u8; 4], usize) {
        match self {
            Self::Rtp => (((index >> 16) as u32).to_be_bytes(), 4),
            Self::Rtcp => ([0; 4], 0),
        }
    }
}

impl Transform {
    /// Derives the encryption key, the authentication key (for HMAC) and the salt, labelled
    /// `labels`, `labels + 1` and `labels + 2`.
    fn derive(profile: Profile, key: &[u8], salt: &[u8], labels: u8) -> Result<Self, Error> {
        let prf = AesCtr::new(key)?;
        Ok(match profile {
            Profile::Aes128CmHmacSha1_80 => {
                let mut encryption = Secret([0; 16]);
                prf_into(&prf, salt, labels, &mut encryption.0)?;
                let mut authentication = Secret([0; 20]);
                prf_into(&prf, salt, labels + 1, &mut authentication.0)?;
                let mut session_salt = Secret([0; 14]);
                prf_into(&prf, salt, labels + 2, &mut session_salt.0)?;
                Self::CmHmac {
                    cipher: AesCtr::new(&encryption.0)?,
                    auth: HmacSha1::new(&authentication.0)?,
                    salt: session_salt,
                }
            }
            Profile::AeadAes128Gcm | Profile::AeadAes256Gcm => {
                let mut encryption = Secret([0; 32]);
                let encryption = &mut encryption.0[..profile.key_length()];
                prf_into(&prf, salt, labels, encryption)?;
                let mut session_salt = Secret([0; 12]);
                prf_into(&prf, salt, labels + 2, &mut session_salt.0)?;
                Self::Gcm {
                    cipher: AesGcm::new(encryption)?,
                    salt: session_salt,
                }
            }
        })
    }

    /// Encrypts `packet` after its first `clear` bytes into `out`, after what it holds, and
    /// authenticates the whole. `index` is the packet's: 48 bits for RTP, 31 for RTCP.
    fn seal(
        &self,
        kind: Kind,
        packet: &[u8],
        clear: usize,
        ssrc: u32,
        index: u64,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let (trailer, length) = kind.trailer(index);
        let trailer = &trailer[..length];
        let (roc, length) = kind.rollover(index);
        let roc = &roc[..length];
        let start = out.len();
        let (header, plaintext) = packet.split_at(clear);
        out.extend_from_slice(header);
        match self {
            Self::CmHmac { cipher, auth, salt } => {
                out.resize(start + packet.len(), 0);
                cipher.apply(
                    &cm_counter(&salt.0, ssrc, index),
                    plaintext,
                    &mut out[start + clear..],
                )?;
                out.extend_from_slice(trailer);
                let tag = auth.tag(&[&out[start..], roc])?;
                out.extend_from_slice(&tag[..Profile::Aes128CmHmacSha1_80.tag()]);
            }
            Self::Gcm { cipher, salt } => {
                out.resize(start + packet.len() + AesGcm::TAG, 0);
                let mut aad = [0; RTCP_HEADER + 4];
                let aad: &[u8] = if trailer.is_empty() {
                    header
                } else {
                    aad[..clear].copy_from_slice(header);
                    aad[clear..].copy_from_slice(trailer);
                    &aad
                };
                cipher.seal(
                    &gcm_nonce(&salt.0, ssrc, index),
                    aad,
                    plaintext,
                    &mut out[start + clear..],
                )?;
                out.extend_from_slice(trailer);
            }
        }
        Ok(())
    }

    /// Checks `packet`'s tag and decrypts it into `out`, after what it holds: its first `clear`
    /// bytes as they are, then the plaintext. The caller has checked that it is long enough.
    fn open(
        &self,
        kind: Kind,
        packet: &[u8],
        clear: usize,
        ssrc: u32,
        index: u64,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let (_, trailer) = kind.trailer(index);
        let (roc, length) = kind.rollover(index);
        let roc = &roc[..length];
        let start = out.len();
        match self {
            Self::CmHmac { cipher, auth, salt } => {
                let tag_at = packet.len() - Profile::Aes128CmHmacSha1_80.tag();
                let (authenticated, tag) = packet.split_at(tag_at);
                auth.verify(&[authenticated, roc], tag)?;
                let ciphertext = &authenticated[clear..authenticated.len() - trailer];
                out.extend_from_slice(&packet[..clear]);
                out.resize(start + clear + ciphertext.len(), 0);
                cipher.apply(
                    &cm_counter(&salt.0, ssrc, index),
                    ciphertext,
                    &mut out[start + clear..],
                )?;
            }
            Self::Gcm { cipher, salt } => {
                let (rest, trailer) = packet.split_at(packet.len() - trailer);
                let (header, ciphertext) = rest.split_at(clear);
                let mut aad = [0; RTCP_HEADER + 4];
                let aad: &[u8] = if trailer.is_empty() {
                    header
                } else {
                    aad[..clear].copy_from_slice(header);
                    aad[clear..].copy_from_slice(trailer);
                    &aad
                };
                out.extend_from_slice(header);
                out.resize(start + clear + ciphertext.len() - AesGcm::TAG, 0);
                cipher.open(
                    &gcm_nonce(&salt.0, ssrc, index),
                    aad,
                    ciphertext,
                    &mut out[start + clear..],
                )?;
            }
        }
        Ok(())
    }
}

/// The AES-CM PRF (RFC 3711 §4.3.3), keyed by the master key, with a key derivation rate of
/// zero: the master salt with `label` in its eighth byte, then two zero bytes for the counter.
///
/// GCM's master salt is 96 bits, but the PRF takes 112 (RFC 6188 §3); the 96 come first and
/// zeros after them, as libsrtp, and so browsers, derive them.
fn prf_into(prf: &AesCtr, salt: &[u8], label: u8, out: &mut [u8]) -> Result<(), Error> {
    let mut block = [0; 16];
    block[..salt.len()].copy_from_slice(salt);
    block[7] ^= label;
    let zeros = [0; 32];
    prf.apply(&block, &zeros[..out.len()], out)?;
    Ok(())
}

/// AES-CM's first counter block (RFC 3711 §4.1.1): the session salt at 2^16, XORed with the
/// SSRC at 2^64 and the 48-bit index at 2^16, so that the low 16 bits count the packet's blocks.
fn cm_counter(salt: &[u8; 14], ssrc: u32, index: u64) -> [u8; 16] {
    let mut block = [0; 16];
    block[..14].copy_from_slice(salt);
    xor(&mut block[4..8], &ssrc.to_be_bytes());
    xor(&mut block[8..14], &index.to_be_bytes()[2..]);
    block
}

/// AES-GCM's nonce (RFC 7714 §8.1, §9.1): two zero bytes, the SSRC and the 48-bit index (for
/// SRTCP, two zero bytes and the 31-bit index), with the session salt over them.
fn gcm_nonce(salt: &[u8; 12], ssrc: u32, index: u64) -> [u8; 12] {
    let mut nonce = *salt;
    xor(&mut nonce[2..6], &ssrc.to_be_bytes());
    xor(&mut nonce[6..12], &index.to_be_bytes()[2..]);
    nonce
}

fn xor(into: &mut [u8], from: &[u8]) {
    for (a, b) in into.iter_mut().zip(from) {
        *a ^= b;
    }
}

/// A source's packets so far: the highest index, and which of the [`WINDOW`] indices ending at
/// it have been seen.
#[derive(Debug, Clone, Copy)]
struct Window {
    highest: u64,
    /// Bit `k` is the index `highest - k`.
    seen: u128,
}

impl Window {
    fn new(index: u64) -> Self {
        Self {
            highest: index,
            seen: 1,
        }
    }

    /// RFC 3711 §3.3.1: the index whose sequence number is `sequence` and which is nearest the
    /// highest, if it is one a key may protect. None is below zero, which a sequence number just
    /// under the first one's, across the wrap, would give.
    fn estimate(&self, sequence: u16) -> Result<u64, Error> {
        // As the low 16 bits of the highest index are its sequence number, the difference is
        // the step to the nearest index, either way. Exactly 2^15 is either: Appendix A takes it
        // as ahead while the highest is in the lower half of its round, and as behind after.
        let highest = self.highest as u16;
        let step = match sequence.wrapping_sub(highest) as i16 {
            i16::MIN if highest < 0x8000 => 0x8000,
            step => i64::from(step),
        };
        let index = self
            .highest
            .checked_add_signed(step)
            .ok_or(Error::Replayed)?;
        if index >= RTP_INDICES {
            return Err(Error::KeyExhausted);
        }
        Ok(index)
    }

    /// Whether `index` is new: ahead of the highest, or in the window and not seen.
    fn check(&self, index: u64) -> Result<(), Error> {
        let Some(back) = self.highest.checked_sub(index) else {
            return Ok(());
        };
        if back >= WINDOW || self.seen >> back & 1 == 1 {
            return Err(Error::Replayed);
        }
        Ok(())
    }

    /// Records `index`, which [`Self::check`] passed.
    fn record(&mut self, index: u64) {
        match self.highest.checked_sub(index) {
            Some(back) => self.seen |= 1 << back,
            None => {
                let ahead = index - self.highest;
                self.seen = if ahead >= WINDOW {
                    0
                } else {
                    self.seen << ahead
                };
                self.seen |= 1;
                self.highest = index;
            }
        }
    }
}

/// Records `index` for `ssrc`, starting its window if it has none.
fn record(streams: &mut HashMap<u32, Window>, ssrc: u32, index: u64) {
    match streams.entry(ssrc) {
        Entry::Occupied(mut entry) => entry.get_mut().record(index),
        Entry::Vacant(entry) => {
            entry.insert(Window::new(index));
        }
    }
}

/// The index of an RTP packet from `ssrc` with `sequence`, if it is new for its source. A
/// source not seen yet starts with a rollover counter of zero (RFC 3711 §3.3.1).
fn rtp_index(streams: &HashMap<u32, Window>, ssrc: u32, sequence: u16) -> Result<u64, Error> {
    match streams.get(&ssrc) {
        Some(window) => {
            let index = window.estimate(sequence)?;
            window.check(index)?;
            Ok(index)
        }
        None if streams.len() >= MAX_STREAMS => Err(Error::TooManyStreams),
        None => Ok(u64::from(sequence)),
    }
}

/// An RTP packet's header length, with its contributing sources and extension, and its
/// sequence number and SSRC.
fn rtp_header(packet: &[u8]) -> Result<(usize, u16, u32), Error> {
    if packet.len() < 12 || packet.len() > MAX_PACKET || packet[0] >> 6 != 2 {
        return Err(Error::Malformed);
    }
    let mut length = 12 + 4 * usize::from(packet[0] & 0x0F);
    if packet[0] & 0x10 != 0 {
        let words = packet.get(length + 2..length + 4).ok_or(Error::Malformed)?;
        length += 4 + 4 * usize::from(u16::from_be_bytes([words[0], words[1]]));
    }
    if length > packet.len() {
        return Err(Error::Malformed);
    }
    let sequence = u16::from_be_bytes([packet[2], packet[3]]);
    let ssrc = u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]);
    Ok((length, sequence, ssrc))
}

/// An RTCP compound packet's first sender SSRC, whose context protects the whole.
fn rtcp_ssrc(packet: &[u8]) -> Result<u32, Error> {
    if packet.len() < RTCP_HEADER || packet.len() > MAX_PACKET || packet[0] >> 6 != 2 {
        return Err(Error::Malformed);
    }
    Ok(u32::from_be_bytes([
        packet[4], packet[5], packet[6], packet[7],
    ]))
}

/// The keys of both kinds of packet under one master key.
struct Keys {
    profile: Profile,
    rtp: Transform,
    rtcp: Transform,
    /// The packets of each kind processed so far, against [`Profile::lifetime`].
    rtp_packets: u64,
    rtcp_packets: u64,
}

impl Keys {
    fn new(profile: Profile, key: &[u8], salt: &[u8]) -> Result<Self, Error> {
        if key.len() != profile.key_length() || salt.len() != profile.salt_length() {
            return Err(Error::KeyLength);
        }
        Ok(Self {
            profile,
            rtp: Transform::derive(profile, key, salt, RTP_LABELS)?,
            rtcp: Transform::derive(profile, key, salt, RTCP_LABELS)?,
            rtp_packets: 0,
            rtcp_packets: 0,
        })
    }

    /// Whether the key may process another packet of `kind`.
    fn check_lifetime(&self, kind: Kind) -> Result<(), Error> {
        let (rtp, rtcp) = self.profile.lifetime();
        let spent = match kind {
            Kind::Rtp => self.rtp_packets >= rtp,
            Kind::Rtcp => self.rtcp_packets >= rtcp,
        };
        if spent {
            return Err(Error::KeyExhausted);
        }
        Ok(())
    }

    /// Counts a packet of `kind` processed.
    fn spend(&mut self, kind: Kind) {
        match kind {
            Kind::Rtp => self.rtp_packets += 1,
            Kind::Rtcp => self.rtcp_packets += 1,
        }
    }
}

/// Protects the RTP and RTCP packets this side sends, under one master key.
pub struct Outbound {
    keys: Keys,
    rtp: HashMap<u32, Window>,
    /// Each source's next SRTCP index.
    rtcp: HashMap<u32, u32>,
}

impl Outbound {
    /// A context for `profile`'s master key and salt, as DTLS-SRTP exports them for this side
    /// (RFC 5764 §4.2).
    pub fn new(profile: Profile, key: &[u8], salt: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            keys: Keys::new(profile, key, salt)?,
            rtp: HashMap::new(),
            rtcp: HashMap::new(),
        })
    }

    /// The profile the context protects with.
    pub fn profile(&self) -> Profile {
        self.keys.profile
    }

    /// Writes `packet` protected after what `out` holds: its header, its payload encrypted and
    /// the tag, [`Profile::rtp_overhead`] longer. On an error `out` is as it was.
    ///
    /// Its index is reckoned from its sequence number, as the receiver will (RFC 3711 §3.3.1),
    /// so a source's sequence numbers must not jump by 2^15 or more. One already protected, or
    /// [`WINDOW`] or more behind the highest, is [`Error::Replayed`]: protecting it again would
    /// reuse its key stream, which for GCM gives away the key's authentication too.
    pub fn protect_rtp(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let (header, sequence, ssrc) = rtp_header(packet)?;
        if packet.len() + self.keys.profile.rtp_overhead() > MAX_PACKET {
            return Err(Error::Malformed);
        }
        self.keys.check_lifetime(Kind::Rtp)?;
        let index = rtp_index(&self.rtp, ssrc, sequence)?;
        let start = out.len();
        let sealed = self
            .keys
            .rtp
            .seal(Kind::Rtp, packet, header, ssrc, index, out);
        if let Err(error) = sealed {
            out.truncate(start);
            return Err(error);
        }
        record(&mut self.rtp, ssrc, index);
        self.keys.spend(Kind::Rtp);
        Ok(())
    }

    /// Writes the RTCP compound `packet` protected after what `out` holds: its first eight
    /// bytes, the rest encrypted, then the E flag and SRTCP index and the tag where the profile
    /// puts them, [`Profile::rtcp_overhead`] longer. On an error `out` is as it was.
    pub fn protect_rtcp(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let ssrc = rtcp_ssrc(packet)?;
        if packet.len() + self.keys.profile.rtcp_overhead() > MAX_PACKET {
            return Err(Error::Malformed);
        }
        self.keys.check_lifetime(Kind::Rtcp)?;
        let index = match self.rtcp.get(&ssrc) {
            Some(&next) => next,
            None if self.rtcp.len() >= MAX_STREAMS => return Err(Error::TooManyStreams),
            None => 0,
        };
        if u64::from(index) >= RTCP_INDICES {
            return Err(Error::KeyExhausted);
        }
        let start = out.len();
        let sealed =
            self.keys
                .rtcp
                .seal(Kind::Rtcp, packet, RTCP_HEADER, ssrc, u64::from(index), out);
        if let Err(error) = sealed {
            out.truncate(start);
            return Err(error);
        }
        self.rtcp.insert(ssrc, index + 1);
        self.keys.spend(Kind::Rtcp);
        Ok(())
    }
}

impl fmt::Debug for Outbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outbound")
            .field("profile", &self.keys.profile)
            .field("rtp_sources", &self.rtp.len())
            .field("rtcp_sources", &self.rtcp.len())
            .finish_non_exhaustive()
    }
}

/// Checks and opens the RTP and RTCP packets the other side sends, under one master key.
pub struct Inbound {
    keys: Keys,
    rtp: HashMap<u32, Window>,
    rtcp: HashMap<u32, Window>,
}

impl Inbound {
    /// A context for `profile`'s master key and salt, as DTLS-SRTP exports them for the other
    /// side (RFC 5764 §4.2).
    pub fn new(profile: Profile, key: &[u8], salt: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            keys: Keys::new(profile, key, salt)?,
            rtp: HashMap::new(),
            rtcp: HashMap::new(),
        })
    }

    /// The profile the context checks for.
    pub fn profile(&self) -> Profile {
        self.keys.profile
    }

    /// Checks the SRTP `packet` and writes the RTP packet it holds after what `out` holds. On an
    /// error `out` is as it was, and the context too: a packet counts only once it is
    /// authenticated.
    pub fn unprotect_rtp(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let (header, sequence, ssrc) = rtp_header(packet)?;
        if packet.len() < header + self.keys.profile.rtp_overhead() {
            return Err(Error::Malformed);
        }
        self.keys.check_lifetime(Kind::Rtp)?;
        let mut index = rtp_index(&self.rtp, ssrc, sequence)?;
        let start = out.len();
        let keys = &self.keys.rtp;
        let mut opened = keys.open(Kind::Rtp, packet, header, ssrc, index, out);
        // The source may have begun just before its sequence number went round, and those packets
        // were lost. Without this, none of its packets would ever be taken.
        if opened == Err(Error::Authentication)
            && sequence < 0x8000
            && !self.rtp.contains_key(&ssrc)
        {
            out.truncate(start);
            index += 1 << 16;
            opened = keys.open(Kind::Rtp, packet, header, ssrc, index, out);
        }
        if let Err(error) = opened {
            out.truncate(start);
            return Err(error);
        }
        record(&mut self.rtp, ssrc, index);
        self.keys.spend(Kind::Rtp);
        Ok(())
    }

    /// Checks the SRTCP `packet` and writes the RTCP compound packet it holds after what `out`
    /// holds. On an error `out` is as it was, and the context too.
    pub fn unprotect_rtcp(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let ssrc = rtcp_ssrc(packet)?;
        let profile = self.keys.profile;
        if packet.len() < RTCP_HEADER + profile.rtcp_overhead() {
            return Err(Error::Malformed);
        }
        // The E flag and index come last for GCM, and before the tag for HMAC.
        let at = match profile {
            Profile::Aes128CmHmacSha1_80 => packet.len() - profile.rtcp_overhead(),
            Profile::AeadAes128Gcm | Profile::AeadAes256Gcm => packet.len() - 4,
        };
        let word = u32::from_be_bytes([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]]);
        if word & ENCRYPTED == 0 {
            return Err(Error::Malformed);
        }
        let index = u64::from(word & !ENCRYPTED);
        self.keys.check_lifetime(Kind::Rtcp)?;
        match self.rtcp.get(&ssrc) {
            Some(window) => window.check(index)?,
            None if self.rtcp.len() >= MAX_STREAMS => return Err(Error::TooManyStreams),
            None => {}
        }
        let start = out.len();
        let opened = self
            .keys
            .rtcp
            .open(Kind::Rtcp, packet, RTCP_HEADER, ssrc, index, out);
        if let Err(error) = opened {
            out.truncate(start);
            return Err(error);
        }
        record(&mut self.rtcp, ssrc, index);
        self.keys.spend(Kind::Rtcp);
        Ok(())
    }
}

impl fmt::Debug for Inbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inbound")
            .field("profile", &self.keys.profile)
            .field("rtp_sources", &self.rtp.len())
            .field("rtcp_sources", &self.rtcp.len())
            .finish_non_exhaustive()
    }
}
