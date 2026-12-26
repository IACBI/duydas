//! Removing and banning users in the app, and the record of it (ADR 0092).

use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Isolation, Transaction};

use super::{ManageError, needs, roles};
use crate::ban::{self, Ban};
use crate::record::{self, Entry};
use crate::role;

/// How many of those who are banned the app gets, the last ones.
pub const MOST_BANS: u32 = 1000;

/// Takes a user out of all channels, and takes their roles and invites. They have to be allowed less
/// than `user` is.
///
/// # Errors
///
/// - [`ManageError::NoRole`], or [`ManageError::NotThere`] if there is no such user, or they are
///   banned.
/// - [`ManageError::Database`] if the database fails.
pub fn remove(
    connection: &mut Connection,
    user: i64,
    member: i64,
    changed: &mut Option<i64>,
) -> Result<(), ManageError> {
    let (mut transaction, is_banned) = begin(connection, user, member, Permissions::KICK_MEMBERS)?;
    if is_banned {
        return Err(ManageError::NotThere);
    }
    *changed = Some(member);
    ban::remove_in(&mut transaction, Some(user), member)?;
    Ok(transaction.commit()?)
}

/// The same, and they cannot sign in any more. It says whether they were not banned before.
///
/// # Errors
///
/// - [`ManageError::NoRole`] or [`ManageError::NotThere`].
/// - [`ManageError::Database`] if the database fails.
pub fn ban(
    connection: &mut Connection,
    user: i64,
    member: i64,
    changed: &mut Option<i64>,
) -> Result<bool, ManageError> {
    let (mut transaction, is_banned) = begin(connection, user, member, Permissions::BAN_MEMBERS)?;
    if is_banned {
        return Ok(false);
    }
    *changed = Some(member);
    ban::ban_in(&mut transaction, Some(user), member)?;
    transaction.commit()?;
    Ok(true)
}

/// Lets a banned user sign in again, and says whether they were banned.
///
/// # Errors
///
/// - [`ManageError::NoRole`] or [`ManageError::NotThere`].
/// - [`ManageError::Database`] if the database fails.
pub fn let_back(connection: &mut Connection, user: i64, member: i64) -> Result<bool, ManageError> {
    let (mut transaction, is_banned) = begin(connection, user, member, Permissions::BAN_MEMBERS)?;
    if !is_banned {
        return Ok(false);
    }
    ban::let_back_in(&mut transaction, Some(user), member)?;
    transaction.commit()?;
    Ok(true)
}

/// Those who are banned, the last one first, but not more than [`MOST_BANS`]. It says too whether
/// there are more.
///
/// # Errors
///
/// - [`ManageError::NoRole`] if `user` may not ban.
/// - [`ManageError::Database`] if the database fails.
pub fn bans(connection: &mut Connection, user: i64) -> Result<(Vec<Ban>, bool), ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs(&mut transaction, user, Permissions::BAN_MEMBERS)?;
    let mut bans = ban::list_in(&mut transaction, i64::from(MOST_BANS) + 1)?;
    let more = bans.len() > MOST_BANS as usize;
    bans.truncate(MOST_BANS as usize);
    Ok((bans, more))
}

/// The newest entries of the record before the one with this number, the newest first.
///
/// # Errors
///
/// - [`ManageError::NoRole`] if `user` is not an administrator.
/// - [`ManageError::Database`] if the database fails.
pub fn record(
    connection: &mut Connection,
    user: i64,
    before: i64,
    most: u32,
) -> Result<Vec<Entry>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs(&mut transaction, user, Permissions::ADMINISTRATOR)?;
    Ok(record::list_in(&mut transaction, before, most)?)
}

/// Begins to do something to `member`, if `user` has the permission for it and is above them, and
/// says whether they are banned. Roles do not change in the app until it is done, so neither do two
/// do it to each other.
fn begin(
    connection: &mut Connection,
    user: i64,
    member: i64,
    permission: Permissions,
) -> Result<(Transaction<'_>, bool), ManageError> {
    let mut transaction = roles::begin(connection, user, permission)?;
    // Before the lock too, or those who may not do this could hold up others.
    is_above(&mut transaction, user, member, permission)?;
    let is_banned = ban::lock(&mut transaction, member)?.ok_or(ManageError::NotThere)?;
    // The operator may have given them a role while the lock was waited for.
    is_above(&mut transaction, user, member, permission)?;
    Ok((transaction, is_banned))
}

fn is_above(
    transaction: &mut Transaction<'_>,
    user: i64,
    member: i64,
    permission: Permissions,
) -> Result<(), ManageError> {
    let [own, theirs] = role::of_both(transaction, user, member)?;
    if own.allows(permission) && own.is_above(theirs) {
        Ok(())
    } else {
        Err(ManageError::NoRole)
    }
}
