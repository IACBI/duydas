//! The messages of PostgreSQL's protocol 3.0, into bytes and out of them
//! (<https://www.postgresql.org/docs/current/protocol-message-formats.html>).

use crate::error::{DatabaseError, Error};

/// The first message's number for protocol 3.0, which every version speaks.
pub(crate) const VERSION: i32 = 196_608;
/// The number that asks for TLS, in a first message of its own.
pub(crate) const TLS: i32 = 80_877_103;

/// Text and binary, for what a value looks like. Here all are binary.
const BINARY: u16 = 1;

/// Writes a message, whose length comes in front of it. If its body cannot be written, a part of
/// it stays, and none of that may be sent.
pub(crate) fn message(
    out: &mut Vec<u8>,
    kind: Option<u8>,
    body: impl FnOnce(&mut Vec<u8>) -> Result<(), Error>,
) -> Result<(), Error> {
    out.extend(kind);
    // A message's length counts itself too.
    length(out, body, |length| length + 4)
}

/// Writes something behind its length, which `counts` may change.
pub(crate) fn length(
    out: &mut Vec<u8>,
    body: impl FnOnce(&mut Vec<u8>) -> Result<(), Error>,
    counts: impl FnOnce(usize) -> usize,
) -> Result<(), Error> {
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    body(out)?;
    let length = counts(out.len() - at - 4);
    let length = i32::try_from(length).map_err(|_| Error::TooLarge)?;
    out[at..at + 4].copy_from_slice(&length.to_be_bytes());
    Ok(())
}

pub(crate) fn int32(out: &mut Vec<u8>, number: i32) {
    out.extend_from_slice(&number.to_be_bytes());
}

fn int16(out: &mut Vec<u8>, number: u16) {
    out.extend_from_slice(&number.to_be_bytes());
}

/// Writes a string, which a zero ends.
pub(crate) fn string(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
    if text.contains('\0') {
        return Err(Error::Value("text cannot have a zero in it"));
    }
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Ok(())
}

pub(crate) fn startup(out: &mut Vec<u8>, settings: &[(&str, &str)]) -> Result<(), Error> {
    message(out, None, |out| {
        int32(out, VERSION);
        for (name, value) in settings {
            string(out, name)?;
            string(out, value)?;
        }
        out.push(0);
        Ok(())
    })
}

pub(crate) fn tls_request(out: &mut Vec<u8>) -> Result<(), Error> {
    message(out, None, |out| {
        int32(out, TLS);
        Ok(())
    })
}

pub(crate) fn query(out: &mut Vec<u8>, sql: &str) -> Result<(), Error> {
    message(out, Some(b'Q'), |out| string(out, sql))
}

/// Prepares a statement, whose values' types are up to the database, and asks what they are.
pub(crate) fn prepare(out: &mut Vec<u8>, name: &str, sql: &str) -> Result<(), Error> {
    message(out, Some(b'P'), |out| {
        string(out, name)?;
        string(out, sql)?;
        int16(out, 0);
        Ok(())
    })?;
    message(out, Some(b'D'), |out| {
        out.push(b'S');
        string(out, name)
    })
}

/// Gives a prepared statement its values, each with its length, and runs it.
pub(crate) fn execute(
    out: &mut Vec<u8>,
    name: &str,
    count: usize,
    values: impl FnOnce(&mut Vec<u8>) -> Result<(), Error>,
) -> Result<(), Error> {
    let count = u16::try_from(count).map_err(|_| Error::TooLarge)?;
    message(out, Some(b'B'), |out| {
        string(out, "")?;
        string(out, name)?;
        int16(out, 1);
        int16(out, BINARY);
        int16(out, count);
        values(out)?;
        int16(out, 1);
        int16(out, BINARY);
        Ok(())
    })?;
    message(out, Some(b'E'), |out| {
        string(out, "")?;
        // All rows.
        int32(out, 0);
        Ok(())
    })
}

/// Forgets a prepared statement.
pub(crate) fn forget(out: &mut Vec<u8>, name: &str) -> Result<(), Error> {
    message(out, Some(b'C'), |out| {
        out.push(b'S');
        string(out, name)
    })
}

pub(crate) fn sync(out: &mut Vec<u8>) -> Result<(), Error> {
    message(out, Some(b'S'), |_| Ok(()))
}

pub(crate) fn terminate(out: &mut Vec<u8>) -> Result<(), Error> {
    message(out, Some(b'X'), |_| Ok(()))
}

const SHORT: Error = Error::Protocol("a message that is too short");

/// Reads a message's body from its beginning.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn bytes(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let (bytes, rest) = self.0.split_at_checked(length).ok_or(SHORT)?;
        self.0 = rest;
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(SHORT)?;
        self.0 = rest;
        Ok(*bytes)
    }

    pub(crate) fn int32(&mut self) -> Result<i32, Error> {
        self.array().map(i32::from_be_bytes)
    }

    pub(crate) fn oid(&mut self) -> Result<u32, Error> {
        self.array().map(u32::from_be_bytes)
    }

    /// How many of something follow.
    pub(crate) fn count(&mut self) -> Result<usize, Error> {
        self.array().map(u16::from_be_bytes).map(usize::from)
    }

    pub(crate) fn string(&mut self) -> Result<&'a str, Error> {
        let end = self.0.iter().position(|byte| *byte == 0).ok_or(SHORT)?;
        let text = str::from_utf8(&self.0[..end]);
        self.0 = &self.0[end + 1..];
        text.map_err(|_| Error::Protocol("text that is not UTF-8"))
    }

    /// A value behind its length, or none.
    pub(crate) fn value(&mut self) -> Result<Option<&'a [u8]>, Error> {
        match self.int32()? {
            -1 => Ok(None),
            length => {
                let length = usize::try_from(length);
                let length = length.map_err(|_| Error::Protocol("a negative length"))?;
                self.bytes(length).map(Some)
            }
        }
    }

    pub(crate) fn end(self) -> Result<(), Error> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::Protocol("a message that is too long"))
        }
    }
}

/// Reads an error. The connection may not be in UTF-8 yet when it comes, so what is not is
/// replaced.
pub(crate) fn error(body: &[u8]) -> DatabaseError {
    let mut error = DatabaseError::default();
    let mut severity = String::new();
    for field in body.split(|byte| *byte == 0) {
        let Some((kind, text)) = field.split_first() else {
            break;
        };
        let text = String::from_utf8_lossy(text).into_owned();
        match kind {
            // V is S without a translation, and comes after it.
            b'S' | b'V' => severity = text,
            b'C' => error.code = text,
            b'M' => error.message = text,
            b'D' => error.detail = text,
            b'H' => error.hint = text,
            b't' => error.table = text,
            b'n' => error.constraint = text,
            _ => {}
        }
    }
    error.fatal = matches!(&*severity, "FATAL" | "PANIC");
    error
}

/// The types of a statement's values.
pub(crate) fn parameters(body: &[u8]) -> Result<Vec<u32>, Error> {
    let mut reader = Reader(body);
    let count = reader.count()?;
    let types = (0..count).map(|_| reader.oid()).collect::<Result<_, _>>()?;
    reader.end()?;
    Ok(types)
}

/// The types of a statement's columns.
pub(crate) fn columns(body: &[u8]) -> Result<Vec<u32>, Error> {
    let mut reader = Reader(body);
    let count = reader.count()?;
    let mut types = Vec::new();
    for _ in 0..count {
        reader.string()?;
        // The table and the number of the column in it.
        reader.bytes(6)?;
        types.push(reader.oid()?);
        // The type's size and modifier, and the format, which is not known yet.
        reader.bytes(8)?;
    }
    reader.end()?;
    Ok(types)
}

/// How many rows a statement touched, out of what it says when it is done.
pub(crate) fn affected(tag: &str) -> u64 {
    let last = tag.rsplit(' ').next();
    last.and_then(|count| count.parse().ok()).unwrap_or(0)
}
