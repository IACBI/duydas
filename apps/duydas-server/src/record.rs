//! The record of what someone did to someone else (ADR 0092): who took a message, a channel, a role
//! or the whole server from whom, and who gave it.
//!
//! It is written in the transaction that does it, so nothing is done without it, and nothing is in
//! it that was not done.

use duydas_postgres::{Connection, Error, Isolation, Transaction};
use duydas_proto::requests::Act;

use crate::store::milliseconds;

/// How long it is kept.
pub const KEPT_FOR_DAYS: i32 = 365;

/// In place of a number that is not there.
const NONE: i64 = 0;

/// What was done to a user.
#[derive(Clone, Copy, Debug)]
pub(crate) enum What<'a> {
    DeletedMessage { channel: i64, message: i64 },
    TookIn { channel: i64 },
    TookOut { channel: i64 },
    GaveRole(&'a str),
    TookRole(&'a str),
    Removed,
    Banned,
    LetBack,
}

/// Writes down what was done, by a user or, if there is none, by the operator.
pub(crate) fn note(
    transaction: &mut Transaction<'_>,
    by: Option<i64>,
    user: i64,
    what: What<'_>,
) -> Result<(), Error> {
    let (act, channel, message, role) = match what {
        What::DeletedMessage { channel, message } => (Act::DELETED_MESSAGE, channel, message, ""),
        What::TookIn { channel } => (Act::TOOK_IN, channel, NONE, ""),
        What::TookOut { channel } => (Act::TOOK_OUT, channel, NONE, ""),
        What::GaveRole(role) => (Act::GAVE_ROLE, NONE, NONE, role),
        What::TookRole(role) => (Act::TOOK_ROLE, NONE, NONE, role),
        What::Removed => (Act::REMOVED, NONE, NONE, ""),
        What::Banned => (Act::BANNED, NONE, NONE, ""),
        What::LetBack => (Act::LET_BACK, NONE, NONE, ""),
    };
    let sql = "INSERT INTO moderation (done_by, act, user_id, channel_id, message, role)
         VALUES (nullif($1, 0), $2, $3, nullif($4, 0), nullif($5, 0), nullif($6, ''))";
    let values = [
        by.unwrap_or(NONE).into(),
        act.0.into(),
        user.into(),
        channel.into(),
        message.into(),
        role.into(),
    ];
    transaction.execute(sql, &values)?;
    Ok(())
}

/// One thing that was done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    /// When, in milliseconds since 1970.
    pub at_ms: u64,
    /// The same in UTC, to be read by people.
    pub at: String,
    /// Who did it, or `None` if it was the operator.
    pub by: Option<String>,
    pub act: Act,
    pub user: i64,
    pub name: String,
    /// The number and the name of the channel, if it was about one.
    pub channel: Option<(i64, String)>,
    /// The number of the message in it, if it was about one.
    pub message: Option<i64>,
    pub role: Option<String>,
}

/// The newest entries before the one with this number, the newest first. Who may ask for this is
/// not looked at here.
///
/// # Errors
///
/// If the database fails.
pub fn list(connection: &mut Connection, before: i64, most: u32) -> Result<Vec<Entry>, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    list_in(&mut transaction, before, most)
}

pub(crate) fn list_in(
    transaction: &mut Transaction<'_>,
    before: i64,
    most: u32,
) -> Result<Vec<Entry>, Error> {
    let sql = "SELECT m.id, at, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
             (SELECT name FROM users WHERE users.id = done_by), act, user_id,
             (SELECT name FROM users WHERE users.id = user_id), channel_id,
             (SELECT name FROM channels WHERE channels.id = channel_id), message, role
         FROM moderation m WHERE m.id < $1 ORDER BY m.id DESC LIMIT $2";
    let rows = transaction.query(sql, &[before.into(), i64::from(most).into()])?;
    let entries = rows.iter().map(|row| {
        let channel: (Option<i64>, Option<String>) = (row.get(7)?, row.get(8)?);
        Ok(Entry {
            id: row.get(0)?,
            at_ms: milliseconds(row.get(1)?),
            at: row.get(2)?,
            by: row.get(3)?,
            act: Act(row.get(4)?),
            user: row.get(5)?,
            name: row.get(6)?,
            channel: channel.0.zip(channel.1),
            message: row.get(9)?,
            role: row.get(10)?,
        })
    });
    entries.collect()
}

/// How many entries are taken away with one statement, and how often in a row.
const CLEARED_AT_ONCE: i64 = 5000;
const CLEARED_TIMES: usize = 20;

/// Takes away what is older than [`KEPT_FOR_DAYS`], and says how much.
///
/// # Errors
///
/// If the database fails.
pub fn clear(connection: &mut Connection) -> Result<u64, Error> {
    // A statement has only a few seconds. What is left over has its turn an hour later. The index
    // is of use only with a time that stays the same for the whole statement.
    let sql = "DELETE FROM moderation WHERE id IN (
             SELECT id FROM moderation
             WHERE at < statement_timestamp() - $1::integer * interval '1 day'
             ORDER BY at LIMIT $2)";
    let mut cleared = 0;
    for _ in 0..CLEARED_TIMES {
        let some = connection.execute(sql, &[KEPT_FOR_DAYS.into(), CLEARED_AT_ONCE.into()])?;
        cleared += some;
        if some < CLEARED_AT_ONCE as u64 {
            break;
        }
    }
    Ok(cleared)
}
