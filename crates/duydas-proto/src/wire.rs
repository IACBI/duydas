//! Protobuf's binary format, as far as the schema uses it: varints and length-delimited fields.

use std::fmt;

/// Why bytes are not a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// They end in the middle of a field.
    Truncated,
    /// A number is longer than it can be.
    Number,
    /// A field has a number that no field can have, or a type that does not exist or that
    /// Duydaş's schema never uses (groups).
    Field,
    /// A string is not UTF-8.
    Text,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "the message ends in the middle of a field",
            Self::Number => "a number in the message is longer than it can be",
            Self::Field => "the message has a field that cannot be",
            Self::Text => "a string in the message is not UTF-8",
        })
    }
}

impl std::error::Error for DecodeError {}

/// A message of the schema, which can be written as bytes and read from them.
pub trait Message: Default {
    /// How many bytes [`Message::encode`] gives.
    fn encoded_len(&self) -> usize;

    /// Appends the message to `out`.
    fn encode_to(&self, out: &mut Vec<u8>);

    /// Takes in one field. One that the message does not know, or knows with another encoding,
    /// is left out.
    #[doc(hidden)]
    fn merge_field(&mut self, number: u32, value: Value<'_>) -> Result<(), DecodeError>;

    /// The message as bytes.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_len());
        self.encode_to(&mut out);
        out
    }

    /// Reads a message. Fields that this version does not know are dropped.
    ///
    /// What it takes in memory can be many times the length of `bytes`, as an empty entry of a
    /// list takes only two of them: whoever reads from a stranger limits the length first.
    ///
    /// # Errors
    ///
    /// If `bytes` are not Protobuf, or have a group in them.
    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut message = Self::default();
        message.merge(bytes)?;
        Ok(message)
    }

    /// Takes in the fields in `bytes`, over those it has.
    #[doc(hidden)]
    fn merge(&mut self, mut bytes: &[u8]) -> Result<(), DecodeError> {
        while !bytes.is_empty() {
            let (number, value) = field(&mut bytes)?;
            self.merge_field(number, value)?;
        }
        Ok(())
    }
}

/// How many entries a list has in a message that is still in bytes, by the number of its field. An
/// empty entry takes only two bytes there, and much more once it is read. Counts up to where the bytes
/// are no message any more.
#[must_use]
pub fn count(mut bytes: &[u8], list: u32) -> usize {
    let numbers = std::iter::from_fn(|| {
        let has_more = !bytes.is_empty();
        has_more.then(|| field(&mut bytes).ok()).flatten()
    });
    numbers.filter(|(number, _)| *number == list).count()
}

/// What a field holds.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    /// 32 or 64 bits, which no field of the schema is.
    Fixed,
}

fn field<'a>(bytes: &mut &'a [u8]) -> Result<(u32, Value<'a>), DecodeError> {
    let tag = u32::try_from(varint(bytes, 5)?).map_err(|_| DecodeError::Field)?;
    let number = tag >> 3;
    if number == 0 {
        return Err(DecodeError::Field);
    }
    let value = match tag & 7 {
        0 => Value::Varint(varint(bytes, 10)?),
        1 => take(bytes, 8).map(|_| Value::Fixed)?,
        2 => {
            let len = varint(bytes, 5)?;
            Value::Bytes(take(bytes, len)?)
        }
        5 => take(bytes, 4).map(|_| Value::Fixed)?,
        _ => return Err(DecodeError::Field),
    };
    Ok((number, value))
}

fn take<'a>(bytes: &mut &'a [u8], len: u64) -> Result<&'a [u8], DecodeError> {
    let (taken, rest) = usize::try_from(len)
        .ok()
        .and_then(|len| bytes.split_at_checked(len))
        .ok_or(DecodeError::Truncated)?;
    *bytes = rest;
    Ok(taken)
}

/// Reads a number of at most `longest` bytes: 10 for 64 bits, and 5 for tags and lengths, which
/// have 32.
fn varint(bytes: &mut &[u8], longest: u32) -> Result<u64, DecodeError> {
    let mut value = 0;
    for shift in (0..longest).map(|index| index * 7) {
        let (&byte, rest) = bytes.split_first().ok_or(DecodeError::Truncated)?;
        *bytes = rest;
        // The tenth byte has room for one bit.
        if shift == 63 && byte > 1 {
            return Err(DecodeError::Number);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(DecodeError::Number)
}

fn varint_len(value: u64) -> usize {
    (64 - (value | 1).leading_zeros() as usize).div_ceil(7)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub(crate) fn text(bytes: &[u8]) -> Result<String, DecodeError> {
    str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| DecodeError::Text)
}

pub(crate) fn number_len(field: u32, value: u64) -> usize {
    varint_len(u64::from(field) << 3) + varint_len(value)
}

pub(crate) fn put_number(out: &mut Vec<u8>, field: u32, value: u64) {
    put_varint(out, u64::from(field) << 3);
    put_varint(out, value);
}

pub(crate) fn bytes_len(field: u32, len: usize) -> usize {
    number_len(field, len as u64) + len
}

pub(crate) fn put_bytes(out: &mut Vec<u8>, field: u32, value: &[u8]) {
    put_varint(out, u64::from(field) << 3 | 2);
    put_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

pub(crate) fn message_len(field: u32, value: &impl Message) -> usize {
    bytes_len(field, value.encoded_len())
}

pub(crate) fn put_message(out: &mut Vec<u8>, field: u32, value: &impl Message) {
    put_varint(out, u64::from(field) << 3 | 2);
    put_varint(out, value.encoded_len() as u64);
    value.encode_to(out);
}

/// Stands in for what a debug output must not show.
pub(crate) struct Redacted(pub(crate) usize);

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}
