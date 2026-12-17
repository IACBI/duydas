//! STUN messages (RFC 8489), as ICE's connectivity checks use them (RFC 8445 §7.2, §7.3, §16):
//! Binding requests, responses and indications, authenticated with short-term credentials
//! (MESSAGE-INTEGRITY, HMAC-SHA-1) and marked with FINGERPRINT, so that they can share a port
//! with DTLS and SRTP (RFC 7983).
//!
//! [`Message::parse`] reads a message and checks its structure and fingerprint. The caller then
//! checks it with [`Message::verify`], under the password the username names for a request, or
//! the one the request went out under for a response; only a [`Verified`] message's attributes
//! can be read. [`Writer`] builds one. Long-term credentials, which only TURN needs, and
//! MESSAGE-INTEGRITY-SHA256, which ICE does not use, are not here (ADR 0051).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use duydas_sys::crypto::{self, HmacSha1};

#[cfg(test)]
mod tests;

/// The fixed value in every message's header since RFC 5389.
pub const MAGIC_COOKIE: u32 = 0x2112_A442;

/// The Binding method, the only one ICE uses.
pub const BINDING: u16 = 0x001;

/// A message's header: its type, length, magic cookie and transaction id.
pub const HEADER: usize = 20;

/// XORed into FINGERPRINT's CRC-32, so that a CRC another protocol carries is not taken for one.
const FINGERPRINT_XOR: u32 = 0x5354_554E;

/// The most bytes of attributes the header's length counts, in whole words.
const MAX_BODY: usize = 0xFFFC;

/// What [`Writer::finish`] appends: MESSAGE-INTEGRITY and FINGERPRINT with their headers.
const TRAILER: usize = 24 + 8;

/// USERNAME holds fewer than 509 bytes; SOFTWARE and an error's reason fewer than 128
/// characters (RFC 8489 §14.3, §14.8, §14.14).
const MAX_USERNAME: usize = 508;
const MAX_CHARACTERS: usize = 127;

/// Attribute types (RFC 8489 §18.3, RFC 8445 §16.1). Types below 0x8000 must be understood:
/// a message carrying one that is not cannot be processed.
pub mod attribute {
    pub const MAPPED_ADDRESS: u16 = 0x0001;
    pub const USERNAME: u16 = 0x0006;
    pub const MESSAGE_INTEGRITY: u16 = 0x0008;
    pub const ERROR_CODE: u16 = 0x0009;
    pub const UNKNOWN_ATTRIBUTES: u16 = 0x000A;
    pub const XOR_MAPPED_ADDRESS: u16 = 0x0020;
    pub const PRIORITY: u16 = 0x0024;
    pub const USE_CANDIDATE: u16 = 0x0025;
    pub const SOFTWARE: u16 = 0x8022;
    pub const FINGERPRINT: u16 = 0x8028;
    pub const ICE_CONTROLLED: u16 = 0x8029;
    pub const ICE_CONTROLLING: u16 = 0x802A;

    /// The types this module knows, which [`super::Writer::attribute`] does not write.
    pub(super) const KNOWN: [u16; 12] = [
        MAPPED_ADDRESS,
        USERNAME,
        MESSAGE_INTEGRITY,
        ERROR_CODE,
        UNKNOWN_ATTRIBUTES,
        XOR_MAPPED_ADDRESS,
        PRIORITY,
        USE_CANDIDATE,
        SOFTWARE,
        FINGERPRINT,
        ICE_CONTROLLED,
        ICE_CONTROLLING,
    ];

    /// Those of the types that must be understood which this module understands. It does not
    /// read MAPPED-ADDRESS, which RFC 8489 §14.1 has servers send only to RFC 3489's clients,
    /// whose messages have no magic cookie; it is understood so that a response carrying it
    /// anyway is not dropped.
    pub(super) const UNDERSTOOD: [u16; 8] = [
        MAPPED_ADDRESS,
        USERNAME,
        MESSAGE_INTEGRITY,
        ERROR_CODE,
        UNKNOWN_ATTRIBUTES,
        XOR_MAPPED_ADDRESS,
        PRIORITY,
        USE_CANDIDATE,
    ];
}

/// Error codes that ICE sends or acts on (RFC 8489 §14.8, RFC 8445 §16.2, RFC 7675 §5.2).
pub mod code {
    pub const BAD_REQUEST: u16 = 400;
    pub const UNAUTHENTICATED: u16 = 401;
    /// Revokes consent at once (RFC 7675 §5.2).
    pub const FORBIDDEN: u16 = 403;
    pub const UNKNOWN_ATTRIBUTE: u16 = 420;
    pub const ROLE_CONFLICT: u16 = 487;
    pub const SERVER_ERROR: u16 = 500;
}

/// What a message is (RFC 8489 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Request,
    Indication,
    Success,
    Error,
}

/// Why bytes are not a STUN message this module takes, or values cannot be written as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a STUN message: shorter than the header, with either of the first two bits set, without
    /// the magic cookie, or with a length that is not the rest of the bytes in whole words. Over a
    /// shared port, such bytes are another protocol's.
    NotStun,
    /// An attribute runs past the message, one this module knows is not in its form, or
    /// FINGERPRINT is not the last.
    Attribute,
    /// FINGERPRINT does not match the message, or one being verified has none.
    Fingerprint,
    /// MESSAGE-INTEGRITY is missing, or does not match under the key.
    Integrity,
    /// A value that cannot be written: a method over 12 bits, an error code outside 300 to 699,
    /// text over its limit, or more attributes than a message holds.
    Invalid,
    /// The cryptography library failed.
    Crypto(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotStun => f.write_str("not a STUN message"),
            Self::Attribute => f.write_str("an attribute is malformed or out of place"),
            Self::Fingerprint => f.write_str("the fingerprint does not match"),
            Self::Integrity => f.write_str("message integrity is missing or does not match"),
            Self::Invalid => f.write_str("a value that a STUN message cannot hold"),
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
            crypto::Error::BadTag => Self::Integrity,
            error => Self::Crypto(error),
        }
    }
}

/// A new transaction id: 96 bits from the library's random generator, as RFC 8489 §5 requires
/// them to be cryptographically random.
pub fn new_transaction() -> Result<[u8; 12], Error> {
    let mut transaction = [0; 12];
    crypto::fill_random(&mut transaction)?;
    Ok(transaction)
}

/// A message read from bytes, which it borrows, whose integrity is not yet known.
///
/// Before [`Message::verify`], only what is needed to choose a key and route the message can be
/// read: the header, the username, and whether the message is fingerprinted and has integrity.
/// Everything else is on [`Verified`], so that nothing a forger wrote is acted on.
#[derive(Clone, Copy)]
pub struct Message<'a> {
    data: &'a [u8],
    class: Class,
    method: u16,
    /// Where the attributes that count end.
    covered: usize,
    /// Where MESSAGE-INTEGRITY starts, if there is one.
    integrity: Option<usize>,
    fingerprinted: bool,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

impl<'a> Message<'a> {
    /// Reads a message, and checks its FINGERPRINT if it has one. The values of the attributes
    /// this module reads are checked here, so that reading them later cannot fail.
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < HEADER || data[0] & 0xC0 != 0 || u32_at(data, 4) != MAGIC_COOKIE {
            return Err(Error::NotStun);
        }
        let length = usize::from(u16_at(data, 2));
        // The walk below indexes each attribute's 4-byte header unchecked: it relies on the
        // attributes being whole words, so that one always fits where the last one ended.
        if !length.is_multiple_of(4) || HEADER + length != data.len() {
            return Err(Error::NotStun);
        }
        let kind = u16_at(data, 0);
        let class = match (kind >> 7 & 0b10) | (kind >> 4 & 0b01) {
            0b00 => Class::Request,
            0b01 => Class::Indication,
            0b10 => Class::Success,
            _ => Class::Error,
        };
        let method = (kind & 0x000F) | (kind >> 1 & 0x0070) | (kind >> 2 & 0x0F80);

        let mut integrity = None;
        let mut fingerprint = None;
        let mut at = HEADER;
        while at < data.len() {
            if fingerprint.is_some() {
                return Err(Error::Attribute);
            }
            let kind = u16_at(data, at);
            let length = usize::from(u16_at(data, at + 2));
            let next = at + 4 + length.next_multiple_of(4);
            if next > data.len() {
                return Err(Error::Attribute);
            }
            let value = &data[at + 4..at + 4 + length];
            match kind {
                attribute::FINGERPRINT if length == 4 => fingerprint = Some(at),
                attribute::FINGERPRINT => return Err(Error::Attribute),
                _ if integrity.is_some() => {}
                attribute::MESSAGE_INTEGRITY if length == HmacSha1::TAG => integrity = Some(at),
                attribute::MESSAGE_INTEGRITY => return Err(Error::Attribute),
                _ => check(kind, value)?,
            }
            at = next;
        }
        if let Some(at) = fingerprint
            && crc32(&data[..at]) ^ FINGERPRINT_XOR != u32_at(data, at + 4)
        {
            return Err(Error::Fingerprint);
        }
        Ok(Self {
            data,
            class,
            method,
            covered: integrity.or(fingerprint).unwrap_or(data.len()),
            integrity,
            fingerprinted: fingerprint.is_some(),
        })
    }

    pub fn class(&self) -> Class {
        self.class
    }

    /// The method, 12 bits: [`BINDING`] for ICE.
    pub fn method(&self) -> u16 {
        self.method
    }

    pub fn transaction(&self) -> [u8; 12] {
        let mut transaction = [0; 12];
        transaction.copy_from_slice(&self.data[8..HEADER]);
        transaction
    }

    /// Whether the message ends with a FINGERPRINT, which matched.
    pub fn fingerprinted(&self) -> bool {
        self.fingerprinted
    }

    /// Whether the message carries MESSAGE-INTEGRITY, matching or not.
    pub fn has_integrity(&self) -> bool {
        self.integrity.is_some()
    }

    /// USERNAME, unauthenticated: only for choosing the key to verify the message under.
    pub fn username(&self) -> Option<&'a str> {
        self.find(attribute::USERNAME).map(text)
    }

    /// Checks the message as ICE takes it: it must end with FINGERPRINT (RFC 8445 §7.2.4, §7.3),
    /// or [`Error::Fingerprint`]; and its MESSAGE-INTEGRITY must match under `key`, the HMAC key
    /// made from the password (RFC 8489 §9.1.1), compared in constant time, or
    /// [`Error::Integrity`].
    pub fn verify(&self, key: &HmacSha1) -> Result<Verified<'a>, Error> {
        if !self.fingerprinted {
            return Err(Error::Fingerprint);
        }
        let at = self.integrity.ok_or(Error::Integrity)?;
        // The HMAC is over the message up to MESSAGE-INTEGRITY, with the header's length counting
        // up to MESSAGE-INTEGRITY's end (RFC 8489 §14.5), whatever comes after it.
        let mut header = [0; HEADER];
        header.copy_from_slice(&self.data[..HEADER]);
        let length =
            u16::try_from(at + 4 + HmacSha1::TAG - HEADER).map_err(|_| Error::Attribute)?;
        header[2..4].copy_from_slice(&length.to_be_bytes());
        let tag = &self.data[at + 4..at + 4 + HmacSha1::TAG];
        key.verify(&[&header, &self.data[HEADER..at]], tag)?;
        Ok(Verified { message: *self })
    }

    fn attributes(&self) -> Attributes<'a> {
        Attributes {
            data: &self.data[HEADER..self.covered],
        }
    }

    fn find(&self, kind: u16) -> Option<&'a [u8]> {
        self.attributes()
            .find(|&(found, _)| found == kind)
            .map(|(_, value)| value)
    }
}

impl fmt::Debug for Message<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("class", &self.class)
            .field("method", &self.method)
            .field("length", &self.data.len())
            .field("integrity", &self.integrity.is_some())
            .field("fingerprinted", &self.fingerprinted)
            .finish()
    }
}

/// A message whose FINGERPRINT and MESSAGE-INTEGRITY matched, from [`Message::verify`].
///
/// Only the attributes before MESSAGE-INTEGRITY count: RFC 8489 §9 has the ones after it
/// ignored, but for MESSAGE-INTEGRITY-SHA256 and FINGERPRINT, and this module does not read
/// MESSAGE-INTEGRITY-SHA256. Of an attribute that appears twice, the first counts (RFC 8489
/// §14).
#[derive(Debug, Clone, Copy)]
pub struct Verified<'a> {
    message: Message<'a>,
}

impl<'a> Verified<'a> {
    pub fn class(&self) -> Class {
        self.message.class
    }

    /// The method, 12 bits: [`BINDING`] for ICE.
    pub fn method(&self) -> u16 {
        self.message.method
    }

    pub fn transaction(&self) -> [u8; 12] {
        self.message.transaction()
    }

    /// The attributes that count, as types and values, in order.
    pub fn attributes(&self) -> Attributes<'a> {
        self.message.attributes()
    }

    /// The types of the attributes that must be understood and are not (RFC 8489 §6.3), each
    /// once, in order: a request with any is answered with error 420, listing them, and any
    /// other message is dropped.
    pub fn unknown_required(&self) -> Vec<u16> {
        let mut unknown = Vec::new();
        for (kind, _) in self.attributes() {
            if kind < 0x8000 && !attribute::UNDERSTOOD.contains(&kind) && !unknown.contains(&kind) {
                unknown.push(kind);
            }
        }
        unknown
    }

    fn find(&self, kind: u16) -> Option<&'a [u8]> {
        self.message.find(kind)
    }

    pub fn username(&self) -> Option<&'a str> {
        self.message.username()
    }

    /// SOFTWARE, if it is UTF-8: it is for diagnostics only, so a malformed one does not cost
    /// the message.
    pub fn software(&self) -> Option<&'a str> {
        std::str::from_utf8(self.find(attribute::SOFTWARE)?).ok()
    }

    /// XOR-MAPPED-ADDRESS: where the request that this responds to came from. None for a family
    /// other than IPv4 and IPv6, which RFC 8489 §6.3.3 has ignored.
    pub fn xor_mapped_address(&self) -> Option<SocketAddr> {
        let value = self.find(attribute::XOR_MAPPED_ADDRESS)?;
        address(value, &self.message.data[4..HEADER])
    }

    /// PRIORITY: the priority of the peer-reflexive candidate a check may discover.
    pub fn priority(&self) -> Option<u32> {
        self.find(attribute::PRIORITY).map(|value| u32_at(value, 0))
    }

    /// USE-CANDIDATE: the controlling agent nominates the pair this check is on.
    pub fn use_candidate(&self) -> bool {
        self.find(attribute::USE_CANDIDATE).is_some()
    }

    /// ICE-CONTROLLING's tiebreaker: the sender believes it is the controlling agent.
    pub fn ice_controlling(&self) -> Option<u64> {
        self.find(attribute::ICE_CONTROLLING).map(u64_of)
    }

    /// ICE-CONTROLLED's tiebreaker: the sender believes it is the controlled agent.
    pub fn ice_controlled(&self) -> Option<u64> {
        self.find(attribute::ICE_CONTROLLED).map(u64_of)
    }

    /// ERROR-CODE's code, 300 to 699. Its reserved bits are ignored, as RFC 8489 §14.8 says.
    pub fn error_code(&self) -> Option<u16> {
        let value = self.find(attribute::ERROR_CODE)?;
        Some(u16::from(value[2] & 0x07) * 100 + u16::from(value[3]))
    }

    /// ERROR-CODE's reason, if it is UTF-8: like SOFTWARE, it is for diagnostics only.
    pub fn error_reason(&self) -> Option<&'a str> {
        std::str::from_utf8(&self.find(attribute::ERROR_CODE)?[4..]).ok()
    }

    /// UNKNOWN-ATTRIBUTES: the types an error 420 says were not understood.
    pub fn unknown_attributes(&self) -> impl Iterator<Item = u16> + 'a {
        self.find(attribute::UNKNOWN_ATTRIBUTES)
            .unwrap_or(&[])
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_be_bytes(pair))
    }
}

/// Text that [`check`] found to be UTF-8.
fn text(value: &[u8]) -> &str {
    std::str::from_utf8(value).unwrap_or_default()
}

fn u64_of(value: &[u8]) -> u64 {
    u64::from_be_bytes(value.try_into().unwrap_or_default())
}

/// Whether a value is in the form its type takes, for the types this module reads.
fn check(kind: u16, value: &[u8]) -> Result<(), Error> {
    let fits = match kind {
        attribute::MAPPED_ADDRESS | attribute::XOR_MAPPED_ADDRESS => match value {
            [_, 0x01, ..] => value.len() == 8,
            [_, 0x02, ..] => value.len() == 20,
            // Another family: ignored when read (RFC 8489 §6.3.3).
            _ => value.len() >= 4,
        },
        attribute::USERNAME => std::str::from_utf8(value).is_ok(),
        attribute::ERROR_CODE => {
            value.len() >= 4 && (3..=6).contains(&(value[2] & 0x07)) && value[3] < 100
        }
        attribute::UNKNOWN_ATTRIBUTES => value.len().is_multiple_of(2),
        attribute::PRIORITY => value.len() == 4,
        attribute::USE_CANDIDATE => value.is_empty(),
        attribute::ICE_CONTROLLED | attribute::ICE_CONTROLLING => value.len() == 8,
        _ => true,
    };
    if fits { Ok(()) } else { Err(Error::Attribute) }
}

/// A transport address from XOR-MAPPED-ADDRESS, XORed with `mask`: the magic cookie and the
/// transaction id.
fn address(value: &[u8], mask: &[u8]) -> Option<SocketAddr> {
    let port = u16_at(value, 2) ^ u16_at(mask, 0);
    let ip = match value[1] {
        0x01 => {
            let mut octets = [0; 4];
            for (octet, (byte, mask)) in octets.iter_mut().zip(value[4..8].iter().zip(mask)) {
                *octet = byte ^ mask;
            }
            IpAddr::V4(Ipv4Addr::from(octets))
        }
        0x02 => {
            let mut octets = [0; 16];
            for (octet, (byte, mask)) in octets.iter_mut().zip(value[4..20].iter().zip(mask)) {
                *octet = byte ^ mask;
            }
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// The attributes of a [`Verified`] message, as types and values without padding.
#[derive(Debug, Clone)]
pub struct Attributes<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for Attributes<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        // Message::parse checked that every attribute fits.
        let (head, rest) = self.data.split_at_checked(4)?;
        let length = usize::from(u16_at(head, 2));
        let value = rest.get(..length)?;
        self.data = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((u16_at(head, 0), value))
    }
}

/// Builds a message. Padding is zeros, as RFC 8489 §14 requires. [`Writer::finish`] adds
/// MESSAGE-INTEGRITY, if a key is given, and FINGERPRINT, which ICE requires (RFC 8445 §7.2.4).
pub struct Writer {
    data: Vec<u8>,
}

impl Writer {
    /// A message of `class` and `method` (12 bits), with `transaction` as its id: a new one from
    /// [`new_transaction`] for a request or indication, the request's for a response.
    pub fn new(class: Class, method: u16, transaction: [u8; 12]) -> Result<Self, Error> {
        if method >= 0x1000 {
            return Err(Error::Invalid);
        }
        let class = match class {
            Class::Request => 0x0000,
            Class::Indication => 0x0010,
            Class::Success => 0x0100,
            Class::Error => 0x0110,
        };
        let kind = (method & 0x000F) | (method & 0x0070) << 1 | (method & 0x0F80) << 2 | class;
        let mut data = Vec::with_capacity(128);
        data.extend_from_slice(&kind.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        data.extend_from_slice(&transaction);
        Ok(Self { data })
    }

    /// Adds an attribute of a type this module does not know. Those it knows have their own
    /// methods, which keep their values in form, and [`Writer::finish`] adds MESSAGE-INTEGRITY
    /// and FINGERPRINT.
    pub fn attribute(&mut self, kind: u16, value: &[u8]) -> Result<(), Error> {
        if attribute::KNOWN.contains(&kind) {
            return Err(Error::Invalid);
        }
        self.push(kind, value)
    }

    fn push(&mut self, kind: u16, value: &[u8]) -> Result<(), Error> {
        let length = u16::try_from(value.len()).map_err(|_| Error::Invalid)?;
        let padded = value.len().next_multiple_of(4);
        // Room is kept for what finish adds, so that it cannot fail for length.
        if self.data.len() - HEADER + 4 + padded > MAX_BODY - TRAILER {
            return Err(Error::Invalid);
        }
        self.data.extend_from_slice(&kind.to_be_bytes());
        self.data.extend_from_slice(&length.to_be_bytes());
        self.data.extend_from_slice(value);
        self.data.resize(self.data.len() + padded - value.len(), 0);
        Ok(())
    }

    /// USERNAME: for ICE, the peer's username fragment, a colon, and this agent's.
    pub fn username(&mut self, username: &str) -> Result<(), Error> {
        if username.len() > MAX_USERNAME {
            return Err(Error::Invalid);
        }
        self.push(attribute::USERNAME, username.as_bytes())
    }

    pub fn software(&mut self, software: &str) -> Result<(), Error> {
        if software.chars().count() > MAX_CHARACTERS {
            return Err(Error::Invalid);
        }
        self.push(attribute::SOFTWARE, software.as_bytes())
    }

    /// XOR-MAPPED-ADDRESS: where the request came from. An IPv4 address that a dual-stack
    /// socket reports as IPv4-mapped IPv6 goes out as IPv4, as it came.
    pub fn xor_mapped_address(&mut self, address: SocketAddr) -> Result<(), Error> {
        let address = SocketAddr::new(address.ip().to_canonical(), address.port());
        let mut value = Vec::with_capacity(20);
        let mask = &self.data[4..HEADER];
        value.push(0);
        value.push(if address.is_ipv4() { 0x01 } else { 0x02 });
        value.extend_from_slice(&(address.port() ^ u16_at(mask, 0)).to_be_bytes());
        let octets = match address.ip() {
            IpAddr::V4(ip) => ip.octets().to_vec(),
            IpAddr::V6(ip) => ip.octets().to_vec(),
        };
        value.extend(octets.iter().zip(mask).map(|(byte, mask)| byte ^ mask));
        self.push(attribute::XOR_MAPPED_ADDRESS, &value)
    }

    pub fn priority(&mut self, priority: u32) -> Result<(), Error> {
        self.push(attribute::PRIORITY, &priority.to_be_bytes())
    }

    pub fn use_candidate(&mut self) -> Result<(), Error> {
        self.push(attribute::USE_CANDIDATE, &[])
    }

    pub fn ice_controlling(&mut self, tiebreaker: u64) -> Result<(), Error> {
        self.push(attribute::ICE_CONTROLLING, &tiebreaker.to_be_bytes())
    }

    pub fn ice_controlled(&mut self, tiebreaker: u64) -> Result<(), Error> {
        self.push(attribute::ICE_CONTROLLED, &tiebreaker.to_be_bytes())
    }

    /// ERROR-CODE: a code from 300 to 699, and a reason of fewer than 128 characters.
    pub fn error_code(&mut self, code: u16, reason: &str) -> Result<(), Error> {
        if !(300..700).contains(&code) || reason.chars().count() > MAX_CHARACTERS {
            return Err(Error::Invalid);
        }
        let mut value = vec![0, 0, (code / 100) as u8, (code % 100) as u8];
        value.extend_from_slice(reason.as_bytes());
        self.push(attribute::ERROR_CODE, &value)
    }

    /// UNKNOWN-ATTRIBUTES, for an error 420.
    pub fn unknown_attributes(&mut self, kinds: &[u16]) -> Result<(), Error> {
        let value: Vec<u8> = kinds.iter().flat_map(|kind| kind.to_be_bytes()).collect();
        self.push(attribute::UNKNOWN_ATTRIBUTES, &value)
    }

    fn set_length(&mut self, end: usize) {
        // push keeps room for what finish adds, so every message stays within MAX_BODY.
        debug_assert!(end - HEADER <= MAX_BODY);
        let length = (end - HEADER) as u16;
        self.data[2..4].copy_from_slice(&length.to_be_bytes());
    }

    /// The message: with MESSAGE-INTEGRITY under `integrity`, the HMAC key made from the password,
    /// if one is given; and then FINGERPRINT.
    pub fn finish(mut self, integrity: Option<&HmacSha1>) -> Result<Vec<u8>, Error> {
        if let Some(key) = integrity {
            let end = self.data.len() + 4 + HmacSha1::TAG;
            self.set_length(end);
            let tag = key.tag(&[&self.data])?;
            self.data
                .extend_from_slice(&attribute::MESSAGE_INTEGRITY.to_be_bytes());
            self.data
                .extend_from_slice(&(HmacSha1::TAG as u16).to_be_bytes());
            self.data.extend_from_slice(&tag);
        }
        let end = self.data.len() + 8;
        self.set_length(end);
        let fingerprint = crc32(&self.data) ^ FINGERPRINT_XOR;
        self.data
            .extend_from_slice(&attribute::FINGERPRINT.to_be_bytes());
        self.data.extend_from_slice(&4u16.to_be_bytes());
        self.data.extend_from_slice(&fingerprint.to_be_bytes());
        Ok(self.data)
    }
}

impl fmt::Debug for Writer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer")
            .field("length", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// CRC-32 as ITU-T V.42 and RFC 1952 define it, which FINGERPRINT uses: the reflected polynomial
/// 0xEDB88320, starting from and finished with all ones.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                0xEDB8_8320 ^ crc >> 1
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[byte] = crc;
        byte += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc: u32, &byte| {
        CRC_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ crc >> 8
    })
}
