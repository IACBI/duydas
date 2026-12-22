//! Values, from Rust to the database and back, in its binary format.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::Error;
use crate::message::{self, Reader};

/// The numbers of the types, from PostgreSQL's `pg_type.dat`.
mod oid {
    pub(super) const BOOL: u32 = 16;
    pub(super) const BYTEA: u32 = 17;
    pub(super) const NAME: u32 = 19;
    pub(super) const INT8: u32 = 20;
    pub(super) const INT2: u32 = 21;
    pub(super) const INT4: u32 = 23;
    pub(super) const TEXT: u32 = 25;
    pub(super) const FLOAT8: u32 = 701;
    pub(super) const VARCHAR: u32 = 1043;
    pub(super) const TIMESTAMPTZ: u32 = 1184;
    pub(super) const UUID: u32 = 2950;
    pub(super) const INT8_ARRAY: u32 = 1016;
}

/// From 1970 to 2000, where PostgreSQL's time begins.
const EPOCH: Duration = Duration::from_secs(946_684_800);

const TYPE: Error = Error::Value("its type is another one in the database");

/// A value for a statement, for `$1` and so on. Most are made with `into()`.
#[derive(Clone, Copy, PartialEq)]
pub enum Param<'a> {
    Null,
    Bool(bool),
    /// For `smallint`, `integer` and `bigint`, as far as it fits.
    Int(i64),
    Float(f64),
    Text(&'a str),
    Bytes(&'a [u8]),
    Uuid([u8; 16]),
    /// For `timestamptz`, cut to microseconds.
    Time(SystemTime),
    /// For `bigint[]`, as in `= ANY($1)`.
    Ints(&'a [i64]),
}

impl fmt::Debug for Param<'_> {
    /// Without the value, which may be anything that a person wrote.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Null => "Null",
            Self::Bool(_) => "Bool(..)",
            Self::Int(_) => "Int(..)",
            Self::Float(_) => "Float(..)",
            Self::Text(_) => "Text(..)",
            Self::Bytes(_) => "Bytes(..)",
            Self::Uuid(_) => "Uuid(..)",
            Self::Time(_) => "Time(..)",
            Self::Ints(_) => "Ints(..)",
        })
    }
}

macro_rules! from {
    ($($type:ty => $value:ident => $param:expr;)*) => {$(
        impl<'a> From<$type> for Param<'a> {
            fn from($value: $type) -> Self {
                $param
            }
        }
    )*};
}

from! {
    bool => value => Self::Bool(value);
    i16 => value => Self::Int(value.into());
    i32 => value => Self::Int(value.into());
    i64 => value => Self::Int(value);
    f64 => value => Self::Float(value);
    &'a str => value => Self::Text(value);
    &'a String => value => Self::Text(value);
    &'a [u8] => value => Self::Bytes(value);
    &'a Vec<u8> => value => Self::Bytes(value);
    [u8; 16] => value => Self::Uuid(value);
    SystemTime => value => Self::Time(value);
    &'a [i64] => value => Self::Ints(value);
}

impl<'a, T: Into<Param<'a>>> From<Option<T>> for Param<'a> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

impl Param<'_> {
    /// Writes the value behind its length, for a type.
    pub(crate) fn write(&self, kind: u32, out: &mut Vec<u8>) -> Result<(), Error> {
        if matches!(self, Self::Null) {
            message::int32(out, -1);
            return Ok(());
        }
        message::length(out, |out| self.body(kind, out), |length| length)
    }

    fn body(&self, kind: u32, out: &mut Vec<u8>) -> Result<(), Error> {
        const RANGE: Error = Error::Value("a number is too large for its column");
        match (*self, kind) {
            (Self::Bool(value), oid::BOOL) => out.push(value.into()),
            (Self::Int(value), oid::INT8) => out.extend_from_slice(&value.to_be_bytes()),
            (Self::Int(value), oid::INT4) => {
                let value = i32::try_from(value).map_err(|_| RANGE)?;
                out.extend_from_slice(&value.to_be_bytes());
            }
            (Self::Int(value), oid::INT2) => {
                let value = i16::try_from(value).map_err(|_| RANGE)?;
                out.extend_from_slice(&value.to_be_bytes());
            }
            (Self::Float(value), oid::FLOAT8) => out.extend_from_slice(&value.to_be_bytes()),
            (Self::Text(value), oid::TEXT | oid::VARCHAR | oid::NAME) => {
                if value.contains('\0') {
                    return Err(Error::Value("text cannot have a zero in it"));
                }
                out.extend_from_slice(value.as_bytes());
            }
            (Self::Bytes(value), oid::BYTEA) => out.extend_from_slice(value),
            (Self::Uuid(value), oid::UUID) => out.extend_from_slice(&value),
            (Self::Time(value), oid::TIMESTAMPTZ) => {
                out.extend_from_slice(&microseconds(value)?.to_be_bytes());
            }
            (Self::Ints(values), oid::INT8_ARRAY) => ints(values, out)?,
            _ => return Err(TYPE),
        }
        Ok(())
    }
}

/// Since 2000, rounded down.
fn microseconds(time: SystemTime) -> Result<i64, Error> {
    const RANGE: Error = Error::Value("a time is too far away");
    match time.duration_since(UNIX_EPOCH + EPOCH) {
        Ok(after) => {
            let after = i64::try_from(after.as_micros()).ok();
            // The largest is `infinity`.
            after.filter(|time| *time < i64::MAX).ok_or(RANGE)
        }
        Err(before) => {
            let before = before.duration().as_nanos().div_ceil(1000);
            i64::try_from(before).map(|time| -time).map_err(|_| RANGE)
        }
    }
}

/// An array with one dimension, which begins at 1, or none if there is nothing in it.
fn ints(values: &[i64], out: &mut Vec<u8>) -> Result<(), Error> {
    let count = i32::try_from(values.len()).map_err(|_| Error::TooLarge)?;
    message::int32(out, i32::from(count > 0));
    // None of them is null.
    message::int32(out, 0);
    out.extend_from_slice(&oid::INT8.to_be_bytes());
    if count > 0 {
        message::int32(out, count);
        message::int32(out, 1);
    }
    for value in values {
        message::int32(out, 8);
        out.extend_from_slice(&value.to_be_bytes());
    }
    Ok(())
}

/// What a column's value can be read as.
///
/// A time that [`SystemTime`] cannot have is an error: `infinity`, and before 1601 on Windows.
pub trait FromSql<'a>: Sized {
    /// Reads a value of the type with this number. There is none if it is null.
    ///
    /// # Errors
    ///
    /// If it is null, of another type, or does not fit.
    fn read(kind: u32, value: Option<&'a [u8]>) -> Result<Self, Error>;
}

fn some<T>(value: Option<T>) -> Result<T, Error> {
    value.ok_or(Error::Value("it is null"))
}

fn array<const N: usize>(value: Option<&[u8]>) -> Result<[u8; N], Error> {
    let value = some(value)?.try_into();
    value.map_err(|_| Error::Protocol("a value of the wrong size"))
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Option<T> {
    fn read(kind: u32, value: Option<&'a [u8]>) -> Result<Self, Error> {
        value.map(|value| T::read(kind, Some(value))).transpose()
    }
}

impl FromSql<'_> for bool {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::BOOL => array(value).map(|[value]| value != 0),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for i64 {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::INT8 => array(value).map(i64::from_be_bytes),
            oid::INT4 => array(value).map(|value| i32::from_be_bytes(value).into()),
            oid::INT2 => array(value).map(|value| i16::from_be_bytes(value).into()),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for i32 {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::INT4 => array(value).map(i32::from_be_bytes),
            oid::INT2 => array(value).map(|value| i16::from_be_bytes(value).into()),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for i16 {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::INT2 => array(value).map(i16::from_be_bytes),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for f64 {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::FLOAT8 => array(value).map(f64::from_be_bytes),
            _ => Err(TYPE),
        }
    }
}

impl<'a> FromSql<'a> for &'a str {
    fn read(kind: u32, value: Option<&'a [u8]>) -> Result<Self, Error> {
        match kind {
            oid::TEXT | oid::VARCHAR | oid::NAME => {
                let text = str::from_utf8(some(value)?);
                text.map_err(|_| Error::Protocol("text that is not UTF-8"))
            }
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for String {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        <&str>::read(kind, value).map(str::to_owned)
    }
}

impl<'a> FromSql<'a> for &'a [u8] {
    fn read(kind: u32, value: Option<&'a [u8]>) -> Result<Self, Error> {
        match kind {
            oid::BYTEA => some(value),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for Vec<u8> {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        <&[u8]>::read(kind, value).map(<[u8]>::to_vec)
    }
}

impl FromSql<'_> for [u8; 16] {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        match kind {
            oid::UUID => array(value),
            _ => Err(TYPE),
        }
    }
}

impl FromSql<'_> for SystemTime {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        if kind != oid::TIMESTAMPTZ {
            return Err(TYPE);
        }
        let time = array(value).map(i64::from_be_bytes)?;
        let epoch = UNIX_EPOCH + EPOCH;
        let away = Duration::from_micros(time.unsigned_abs());
        let time = match time {
            // `infinity` and `-infinity`.
            i64::MAX | i64::MIN => None,
            0.. => epoch.checked_add(away),
            _ => epoch.checked_sub(away),
        };
        time.ok_or(Error::Value("a time is too far away"))
    }
}

impl FromSql<'_> for Vec<i64> {
    fn read(kind: u32, value: Option<&[u8]>) -> Result<Self, Error> {
        if kind != oid::INT8_ARRAY {
            return Err(TYPE);
        }
        let mut reader = Reader(some(value)?);
        let dimensions = reader.int32()?;
        // Whether there are nulls, and the type of what is in it.
        reader.bytes(8)?;
        let count = match dimensions {
            0 => 0,
            1 => {
                let count = reader.int32()?;
                reader.int32()?;
                count
            }
            _ => return Err(Error::Value("an array has more than one dimension")),
        };
        let values = (0..count).map(|_| i64::read(oid::INT8, reader.value()?));
        let values = values.collect::<Result<_, _>>()?;
        reader.end()?;
        Ok(values)
    }
}

/// What a statement gave.
#[derive(Clone, Default)]
pub struct Rows {
    pub(crate) columns: Arc<[u32]>,
    /// The values of all rows, each behind its length.
    pub(crate) values: Vec<u8>,
    /// Where each row begins in them.
    pub(crate) starts: Vec<usize>,
    pub(crate) affected: u64,
}

impl fmt::Debug for Rows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rows")
            .field("columns", &self.columns.len())
            .field("rows", &self.starts.len())
            .field("affected", &self.affected)
            .finish_non_exhaustive()
    }
}

impl Rows {
    #[must_use]
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// How many rows the statement inserted, updated, deleted or gave.
    #[must_use]
    pub fn affected(&self) -> u64 {
        self.affected
    }

    #[must_use]
    pub fn get(&self, row: usize) -> Option<Row<'_>> {
        self.starts.get(row).map(|start| self.row(*start))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_>> {
        self.starts.iter().map(|start| self.row(*start))
    }

    fn row(&self, start: usize) -> Row<'_> {
        Row {
            columns: &self.columns,
            values: &self.values[start..],
        }
    }
}

/// One row.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    columns: &'a [u32],
    values: &'a [u8],
}

impl fmt::Debug for Row<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Row")
            .field("columns", &self.columns.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Row<'a> {
    /// The value of a column, of which the first is 0.
    ///
    /// # Errors
    ///
    /// If there is no such column, or it cannot be read as this.
    pub fn get<T: FromSql<'a>>(&self, column: usize) -> Result<T, Error> {
        let kind = *self.columns.get(column).ok_or(Error::Count)?;
        let mut reader = Reader(self.values);
        for _ in 0..column {
            reader.value()?;
        }
        T::read(kind, reader.value()?)
    }
}
