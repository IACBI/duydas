//! Invites (ADR 0085): with the code of one, somebody may make an account on a server that does not
//! let everyone do so.

use std::fmt;

use duydas_postgres::{Connection, Error, Isolation, Transaction};
use duydas_sys::crypto;

const PREFIX: &str = "duydas_i_";
/// Too many to guess, and still short enough to be typed from paper.
const BYTES: usize = 16;

/// The most accounts that one invite is good for.
pub const MOST_USES: i32 = 1_000;
/// The most days that one holds.
pub const MOST_DAYS: i32 = 365;

/// Why there is no invite.
#[derive(Debug)]
pub enum InviteError {
    /// It can only be for 1 to [`MOST_USES`] accounts.
    Uses,
    /// It can only hold for 1 to [`MOST_DAYS`] days.
    Days,
    /// There is no channel with this number.
    NoChannel(i64),
    /// The system gave no random numbers, or has no hashes.
    Crypto(crypto::Error),
    /// The database failed.
    Database(Error),
}

impl fmt::Display for InviteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uses => write!(f, "an invite is for 1 to {MOST_USES} accounts"),
            Self::Days => write!(f, "an invite holds for 1 to {MOST_DAYS} days"),
            Self::NoChannel(channel) => write!(f, "there is no channel {channel}"),
            Self::Crypto(error) => error.fmt(f),
            Self::Database(error) => write!(f, "the database: {error}"),
        }
    }
}

impl std::error::Error for InviteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Uses | Self::Days | Self::NoChannel(_) => None,
            Self::Crypto(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

impl From<Error> for InviteError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl From<crypto::Error> for InviteError {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

/// The code of an invite. Whoever has it can make an account.
pub struct Code([u8; BYTES]);

impl Code {
    fn random() -> Result<Self, crypto::Error> {
        let mut code = Self([0; BYTES]);
        crypto::fill_random(&mut code.0)?;
        Ok(code)
    }

    /// The code in `text`, if it looks like one. People copy them with spaces around them, and some
    /// keyboards begin with a capital letter.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (prefix, digits) = text.split_at_checked(PREFIX.len())?;
        if !prefix.eq_ignore_ascii_case(PREFIX) || digits.len() != 2 * BYTES {
            return None;
        }
        let mut code = Self([0; BYTES]);
        let digit = |byte: u8| char::from(byte).to_digit(16);
        for (byte, pair) in code.0.iter_mut().zip(digits.as_bytes().as_chunks().0) {
            let [high, low] = *pair;
            *byte = u8::try_from(digit(high)? << 4 | digit(low)?).ok()?;
        }
        Some(code)
    }

    /// The text to give to whoever is invited. It is a secret.
    #[must_use]
    pub fn text(&self) -> String {
        let mut text = PREFIX.to_owned();
        for byte in self.0 {
            for half in [byte >> 4, byte & 15] {
                text.push(char::from(b"0123456789abcdef"[usize::from(half)]));
            }
        }
        text
    }

    /// The code is random and long, so it needs neither salt nor cost.
    fn hash(&self) -> Result<[u8; 32], crypto::Error> {
        crypto::sha256(&self.0)
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(..)")
    }
}

/// An invite that still holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    /// Its number, by which it is taken back.
    pub id: i64,
    /// For how many accounts it is still good.
    pub uses_left: i32,
    /// Until when it holds, in UTC, to be read by people.
    pub until: String,
    /// The channels that the new users are in at once.
    pub channels: Vec<i64>,
}

/// Makes an invite for so many accounts and days, whose users are in these channels at once. Who
/// may ask for this is not looked at here.
///
/// # Errors
///
/// - [`InviteError::Uses`], [`InviteError::Days`] or [`InviteError::NoChannel`] if it cannot be so.
/// - [`InviteError::Crypto`] or [`InviteError::Database`] if those fail.
pub fn create(
    connection: &mut Connection,
    uses: i32,
    days: i32,
    channels: &[i64],
) -> Result<Code, InviteError> {
    if !(1..=MOST_USES).contains(&uses) {
        return Err(InviteError::Uses);
    }
    if !(1..=MOST_DAYS).contains(&days) {
        return Err(InviteError::Days);
    }
    let code = Code::random()?;
    let hash = code.hash()?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "INSERT INTO invites (code_hash, until, uses_left)
         VALUES ($1, clock_timestamp() + $2::integer * interval '1 day', $3) RETURNING id";
    let values = [hash.as_slice().into(), days.into(), uses.into()];
    let id: Option<i64> = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let id = id.ok_or(Error::Count)?;
    for &channel in channels {
        let sql = "SELECT id FROM channels WHERE id = $1";
        let there: Option<i64> =
            transaction.query_optional(sql, &[channel.into()], |row| row.get(0))?;
        if there.is_none() {
            return Err(InviteError::NoChannel(channel));
        }
        let sql = "INSERT INTO invite_channels (invite_id, channel_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING";
        transaction.execute(sql, &[id.into(), channel.into()])?;
    }
    transaction.commit()?;
    Ok(code)
}

/// The invites that still hold, the oldest first.
///
/// # Errors
///
/// If the database fails.
pub fn list(connection: &mut Connection) -> Result<Vec<Invite>, InviteError> {
    let sql = "SELECT id, uses_left, to_char(until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
             ARRAY(SELECT channel_id FROM invite_channels WHERE invite_id = id ORDER BY channel_id)
         FROM invites WHERE uses_left > 0 AND until > clock_timestamp() ORDER BY id";
    let rows = connection.query(sql, &[])?;
    let invites = rows.iter().map(|row| {
        Ok(Invite {
            id: row.get(0)?,
            uses_left: row.get(1)?,
            until: row.get(2)?,
            channels: row.get(3)?,
        })
    });
    Ok(invites.collect::<Result<_, Error>>()?)
}

/// Takes an invite back, and says whether there was one. Whoever used it before stays.
///
/// # Errors
///
/// If the database fails.
pub fn remove(connection: &mut Connection, id: i64) -> Result<bool, InviteError> {
    let sql = "DELETE FROM invites WHERE id = $1";
    Ok(connection.execute(sql, &[id.into()])? > 0)
}

/// Takes away the invites that nobody can use any more, and says how many.
///
/// # Errors
///
/// If the database fails.
pub fn clear(connection: &mut Connection) -> Result<u64, InviteError> {
    let sql = "DELETE FROM invites WHERE uses_left = 0 OR until <= clock_timestamp()";
    Ok(connection.execute(sql, &[])?)
}

/// Whether the code is good for an account right now.
///
/// # Errors
///
/// - [`InviteError::Crypto`] or [`InviteError::Database`] if those fail.
pub fn holds(connection: &mut Connection, code: &Code) -> Result<bool, InviteError> {
    let hash = code.hash()?;
    let sql = "SELECT id FROM invites
         WHERE code_hash = $1 AND uses_left > 0 AND until > clock_timestamp()";
    let id: Option<i64> =
        connection.query_optional(sql, &[hash.as_slice().into()], |row| row.get(0))?;
    Ok(id.is_some())
}

/// Takes one account from an invite, if the transaction is committed. Gives its number, or `None`
/// if it does not hold. Others who use the same one wait until then.
pub(crate) fn take(
    transaction: &mut Transaction<'_>,
    code: &Code,
) -> Result<Option<i64>, InviteError> {
    let hash = code.hash()?;
    let sql = "UPDATE invites SET uses_left = uses_left - 1
         WHERE code_hash = $1 AND uses_left > 0 AND until > clock_timestamp() RETURNING id";
    Ok(transaction.query_optional(sql, &[hash.as_slice().into()], |row| row.get(0))?)
}

/// Takes the new user into the channels that the invite is for.
pub(crate) fn join(transaction: &mut Transaction<'_>, invite: i64, user: i64) -> Result<(), Error> {
    let sql = "INSERT INTO channel_members (channel_id, user_id)
         SELECT channel_id, $2 FROM invite_channels WHERE invite_id = $1";
    transaction.execute(sql, &[invite.into(), user.into()])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_as_people_give_it() {
        let code = Code([0x0a, 0xff, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
        let text = code.text();
        assert_eq!(text, "duydas_i_0aff0102030405060708090a0b0c0d0e");
        for given in [text.clone(), format!(" {text}\n"), text.to_uppercase()] {
            assert_eq!(Code::parse(&given).expect("a code").0, code.0, "{given}");
        }
        let longer = format!("{text}0");
        let other = text.replace("_i_", "_r_");
        let sign = text.replace("0aff", "+aff");
        for wrong in [
            "",
            "duydas_i_",
            &text[1..],
            &text[..40],
            &longer,
            &other,
            &sign,
        ] {
            assert!(Code::parse(wrong).is_none(), "{wrong}");
        }
        assert!(Code::parse("duydas_ış0aff0102030405060708090a0b0c0d0e").is_none());
        assert_eq!(format!("{code:?}"), "Code(..)");
    }
}
