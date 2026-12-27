//! Removing users from the server, and banning them (ADR 0092). What is here does not look at who
//! may do it: these are the operator's commands, and the parts of those in the app
//! ([`manage::users`](crate::manage::users)).
//!
//! The account always stays, as its messages are signed with it.

use duydas_postgres::{Connection, Error, Isolation, Transaction};

use crate::file;
use crate::record::{self, What};
use crate::store::{milliseconds, note_change};

/// Someone who is banned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ban {
    pub user: i64,
    pub name: String,
    /// Since when, in milliseconds since 1970.
    pub at_ms: u64,
    /// The same in UTC, to be read by people.
    pub at: String,
    /// By whom, or `None` if it was the operator.
    pub by: Option<String>,
}

/// Takes a user out of all channels, and takes their roles and invites. They can still sign in, and
/// wait to be taken into a channel again. This says whether they had any of that.
///
/// # Errors
///
/// If the database fails.
pub fn remove(connection: &mut Connection, user: i64) -> Result<bool, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let took =
        lock(&mut transaction, user)? == Some(false) && remove_in(&mut transaction, None, user)?;
    transaction.commit()?;
    Ok(took)
}

/// The same, and they cannot sign in any more. This says whether they are banned now and were not
/// before.
///
/// # Errors
///
/// If the database fails.
pub fn ban(connection: &mut Connection, user: i64) -> Result<bool, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let is_new = lock(&mut transaction, user)? == Some(false);
    if is_new {
        ban_in(&mut transaction, None, user)?;
        transaction.commit()?;
    }
    Ok(is_new)
}

/// Lets a banned user sign in again, with the password they had. They are in no channel and have no
/// role. This says whether they were banned.
///
/// # Errors
///
/// If the database fails.
pub fn let_back(connection: &mut Connection, user: i64) -> Result<bool, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let was = lock(&mut transaction, user)? == Some(true);
    if was {
        let_back_in(&mut transaction, None, user)?;
        transaction.commit()?;
    }
    Ok(was)
}

/// Everyone who is banned, the last one first.
///
/// # Errors
///
/// If the database fails.
pub fn list(connection: &mut Connection) -> Result<Vec<Ban>, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    list_in(&mut transaction, i64::MAX)
}

/// Whether the user is banned, or `None` if there is no such user. Until the transaction ends, that
/// stays so, they do not sign in, and nobody takes them into a channel or gives them a role: whoever
/// does one of these has this lock, which only one at a time gets.
pub(crate) fn lock(transaction: &mut Transaction<'_>, user: i64) -> Result<Option<bool>, Error> {
    let sql = "SELECT banned_at IS NOT NULL FROM users WHERE id = $1 FOR NO KEY UPDATE";
    transaction.query_optional(sql, &[user.into()], |row| row.get(0))
}

/// The user has to be locked with [`lock`]. This says whether there was something to take away.
pub(crate) fn remove_in(
    transaction: &mut Transaction<'_>,
    by: Option<i64>,
    user: i64,
) -> Result<bool, Error> {
    let took = take_all(transaction, user)?;
    if took {
        note_change(transaction, user)?;
        record::note(transaction, by, user, What::Removed)?;
    }
    Ok(took)
}

/// The user has to be locked with [`lock`].
pub(crate) fn ban_in(
    transaction: &mut Transaction<'_>,
    by: Option<i64>,
    user: i64,
) -> Result<(), Error> {
    let sql = "UPDATE users SET banned_at = clock_timestamp(), banned_by = nullif($2, 0)
         WHERE id = $1";
    transaction.execute(sql, &[user.into(), by.unwrap_or(0).into()])?;
    take_all(transaction, user)?;
    let sql = "DELETE FROM sessions WHERE user_id = $1";
    transaction.execute(sql, &[user.into()])?;
    note_change(transaction, user)?;
    record::note(transaction, by, user, What::Banned)
}

/// The user has to be locked with [`lock`].
pub(crate) fn let_back_in(
    transaction: &mut Transaction<'_>,
    by: Option<i64>,
    user: i64,
) -> Result<(), Error> {
    let sql = "UPDATE users SET banned_at = NULL, banned_by = NULL WHERE id = $1";
    transaction.execute(sql, &[user.into()])?;
    record::note(transaction, by, user, What::LetBack)
}

/// At most so many, the last one first.
pub(crate) fn list_in(transaction: &mut Transaction<'_>, most: i64) -> Result<Vec<Ban>, Error> {
    let sql =
        "SELECT id, name, banned_at, to_char(banned_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
             (SELECT name FROM users AS others WHERE others.id = users.banned_by)
         FROM users WHERE banned_at IS NOT NULL ORDER BY banned_at DESC, id LIMIT $1";
    let rows = transaction.query(sql, &[most.into()])?;
    let bans = rows.iter().map(|row| {
        Ok(Ban {
            user: row.get(0)?,
            name: row.get(1)?,
            at_ms: milliseconds(row.get(2)?),
            at: row.get(3)?,
            by: row.get(4)?,
        })
    });
    bans.collect()
}

/// Whether there was something.
fn take_all(transaction: &mut Transaction<'_>, user: i64) -> Result<bool, Error> {
    let mut took = 0;
    // First the invites and then the channels, as whoever signs up with one locks them.
    for sql in [
        "DELETE FROM invites WHERE made_by = $1",
        "DELETE FROM channel_members WHERE user_id = $1",
        "DELETE FROM user_roles WHERE user_id = $1",
    ] {
        took += transaction.execute(sql, &[user.into()])?;
    }
    file::give_up_all(transaction, user)?;
    Ok(took > 0)
}
