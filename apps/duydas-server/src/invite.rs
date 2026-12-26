//! Invites (ADR 0085): with the code of one, somebody may make an account on a server that does not
//! let everyone do so.

use std::collections::BTreeSet;
use std::fmt;

use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Error, Isolation, Transaction};
use duydas_sys::crypto;

use crate::role::{self, permissions_of};
use crate::store::milliseconds;

const PREFIX: &str = "duydas_i_";
/// Too many to guess, and still short enough to be typed from paper.
const BYTES: usize = 16;

/// In place of a user's number, which none has.
const NOBODY: i64 = 0;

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
        // Were it to grow, it would leave pieces of itself behind.
        let mut text = String::with_capacity(PREFIX.len() + 2 * BYTES);
        text.push_str(PREFIX);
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

/// Numbers of channels, each once, as a text that the database makes a list of.
pub(crate) struct Ids(BTreeSet<i64>);

impl Ids {
    pub(crate) fn new(ids: &[i64]) -> Self {
        Self(ids.iter().copied().collect())
    }

    pub(crate) fn len(&self) -> i64 {
        self.0.len() as i64
    }

    pub(crate) fn text(&self) -> String {
        let ids: Vec<_> = self.0.iter().map(i64::to_string).collect();
        ids.join(",")
    }
}

/// An invite that has not run out and is not used up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    /// Its number, by which it is taken back.
    pub id: i64,
    /// For how many accounts it is still good.
    pub uses_left: i32,
    /// Until when it holds, in UTC, to be read by people.
    pub until: String,
    /// The same in milliseconds since 1970.
    pub until_ms: u64,
    /// Who made it in the app, or `None` if it was the operator.
    pub made_by: Option<String>,
    /// Whether it is good for anything now, which it is not while its maker may not invite.
    pub holds: bool,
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
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let (_, code) = make(&mut transaction, None, uses, days, &Ids::new(channels))?;
    transaction.commit()?;
    Ok(code)
}

/// The same, for a user if it is one who made it. Gives its number too.
pub(crate) fn make(
    transaction: &mut Transaction<'_>,
    made_by: Option<i64>,
    uses: i32,
    days: i32,
    channels: &Ids,
) -> Result<(i64, Code), InviteError> {
    if !(1..=MOST_USES).contains(&uses) {
        return Err(InviteError::Uses);
    }
    if !(1..=MOST_DAYS).contains(&days) {
        return Err(InviteError::Days);
    }
    let code = Code::random()?;
    let hash = code.hash()?;
    let sql = "INSERT INTO invites (code_hash, until, uses_left, made_by)
         VALUES ($1, clock_timestamp() + $2::integer * interval '1 day', $3, nullif($4, 0))
         RETURNING id";
    let values = [
        hash.as_slice().into(),
        days.into(),
        uses.into(),
        made_by.unwrap_or(NOBODY).into(),
    ];
    let id: Option<i64> = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let id = id.ok_or(Error::Count)?;
    let channels = channels.text();
    let sql = "SELECT named FROM unnest(string_to_array($1, ',')::bigint[]) AS named
         WHERE NOT EXISTS (SELECT 1 FROM channels WHERE id = named) ORDER BY named LIMIT 1";
    let none = transaction.query_optional(sql, &[channels.as_str().into()], |row| row.get(0))?;
    if let Some(none) = none {
        return Err(InviteError::NoChannel(none));
    }
    let sql = "INSERT INTO invite_channels (invite_id, channel_id)
         SELECT $1, unnest(string_to_array($2, ',')::bigint[])";
    transaction.execute(sql, &[id.into(), channels.as_str().into()])?;
    Ok((id, code))
}

/// The invites that did not run out and are not used up, the oldest first.
///
/// # Errors
///
/// If the database fails.
pub fn list(connection: &mut Connection) -> Result<Vec<Invite>, InviteError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    list_of(&mut transaction, None)
}

/// The same, but only those that this user made, if it is one.
pub(crate) fn list_of(
    transaction: &mut Transaction<'_>,
    made_by: Option<i64>,
) -> Result<Vec<Invite>, InviteError> {
    let sql = concat!(
        "SELECT id, uses_left, to_char(until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
             until, (SELECT name FROM users WHERE users.id = made_by), (",
        permissions_of!("made_by"),
        "), ARRAY(SELECT channel_id FROM invite_channels WHERE invite_id = invites.id
                  ORDER BY channel_id)
         FROM invites WHERE uses_left > 0 AND until > clock_timestamp() AND $1::bigint IN (made_by, 0)
         ORDER BY id"
    );
    let rows = transaction.query(sql, &[made_by.unwrap_or(NOBODY).into()])?;
    let invites = rows.iter().map(|row| {
        let made_by: Option<String> = row.get(4)?;
        let permissions = role::of_bits(row.get(5)?);
        Ok(Invite {
            id: row.get(0)?,
            uses_left: row.get(1)?,
            until: row.get(2)?,
            until_ms: milliseconds(row.get(3)?),
            holds: made_by.is_none() || permissions.allows(Permissions::CREATE_INVITES),
            made_by,
            channels: row.get(6)?,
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
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let removed = remove_of(&mut transaction, None, id)?;
    transaction.commit()?;
    Ok(removed)
}

/// The same, but only one that this user made, if it is one.
pub(crate) fn remove_of(
    transaction: &mut Transaction<'_>,
    made_by: Option<i64>,
    id: i64,
) -> Result<bool, InviteError> {
    let sql = "DELETE FROM invites WHERE id = $1 AND $2::bigint IN (made_by, 0)";
    let values = [id.into(), made_by.unwrap_or(NOBODY).into()];
    Ok(transaction.execute(sql, &values)? > 0)
}

/// Takes away the invites that nobody can use any more, and says how many.
///
/// # Errors
///
/// If the database fails.
pub fn clear(connection: &mut Connection) -> Result<u64, InviteError> {
    // Not those that someone else is just taking away: the two could wait for each other.
    let sql = "DELETE FROM invites WHERE id IN (
             SELECT id FROM invites WHERE uses_left = 0 OR until <= clock_timestamp()
             FOR UPDATE SKIP LOCKED)";
    Ok(connection.execute(sql, &[])?)
}

/// Whether the code is good for an account right now.
///
/// # Errors
///
/// - [`InviteError::Crypto`] or [`InviteError::Database`] if those fail.
pub fn holds(connection: &mut Connection, code: &Code) -> Result<bool, InviteError> {
    let hash = code.hash()?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "SELECT made_by FROM invites
         WHERE code_hash = $1 AND uses_left > 0 AND until > clock_timestamp()";
    let made_by = transaction.query_optional(sql, &[hash.as_slice().into()], |row| row.get(0))?;
    match made_by {
        Some(made_by) => Ok(may_invite(&mut transaction, made_by)?),
        None => Ok(false),
    }
}

/// Whether the invites of this user are good for anything, or those of the operator. Otherwise
/// someone whose role was taken could still let people in, or themselves with another account.
fn may_invite(transaction: &mut Transaction<'_>, made_by: Option<i64>) -> Result<bool, Error> {
    made_by.map_or(Ok(true), |user| {
        Ok(role::of_user(transaction, user)?.allows(Permissions::CREATE_INVITES))
    })
}

/// Takes one account from an invite, if the transaction is committed. Gives its number, or `None`
/// if it does not hold, and then the transaction is not to be committed. Others who use the same
/// one wait until it is over.
pub(crate) fn take(
    transaction: &mut Transaction<'_>,
    code: &Code,
) -> Result<Option<i64>, InviteError> {
    let hash = code.hash()?;
    let sql = "UPDATE invites SET uses_left = uses_left - 1
         WHERE code_hash = $1 AND uses_left > 0 AND until > clock_timestamp() RETURNING id, made_by";
    let values = [hash.as_slice().into()];
    let taken = transaction.query_optional(sql, &values, |row| Ok((row.get(0)?, row.get(1)?)))?;
    let Some((id, made_by)) = taken else {
        return Ok(None);
    };
    Ok(may_invite(transaction, made_by)?.then_some(id))
}

/// Takes the new user into the channels that the invite is for, as far as whoever made it is still
/// in them.
pub(crate) fn join(transaction: &mut Transaction<'_>, invite: i64, user: i64) -> Result<(), Error> {
    // Whoever takes the maker out waits until this is done, or this waits and then goes without.
    // Only one at a time gets this lock, or many new users could keep the other out for ever.
    let sql = "SELECT 1 FROM channel_members JOIN invite_channels USING (channel_id)
             JOIN invites ON id = invite_id
         WHERE id = $1 AND user_id = made_by ORDER BY channel_id
         FOR NO KEY UPDATE OF channel_members";
    transaction.query(sql, &[invite.into()])?;
    let sql = "INSERT INTO channel_members (channel_id, user_id)
         SELECT channel_id, $2 FROM invite_channels JOIN invites ON id = invite_id
         WHERE id = $1 AND (made_by IS NULL OR EXISTS (
             SELECT 1 FROM channel_members
             WHERE channel_members.channel_id = invite_channels.channel_id AND user_id = made_by))";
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
        assert_eq!(text.capacity(), text.len(), "it did not grow");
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
