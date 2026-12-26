//! Roles in the app (ADR 0088). Nobody gives anyone more than they have themselves, and who is an
//! administrator is only for the operator to say.

use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Error, Isolation, Transaction};

use super::{ManageError, count, needs, user_named};
use crate::record::{self, What};
use crate::role::{self, RoleError};

/// The most roles that there are for one to be made in the app.
pub const MOST_ROLES: i64 = 100;

/// A role as those see it who give roles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub id: i64,
    pub name: String,
    pub permissions: Permissions,
    pub is_everyone: bool,
    pub users: i64,
}

/// All roles, first the one that everyone has, then the oldest.
///
/// # Errors
///
/// - [`ManageError::NoRole`] if `user` may not give roles.
/// - [`ManageError::Database`] if the database fails.
pub fn list(connection: &mut Connection, user: i64) -> Result<Vec<Role>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs(&mut transaction, user, Permissions::MANAGE_ROLES)?;
    let sql = "SELECT id, name, permissions, is_everyone,
             CASE WHEN is_everyone THEN (
                 SELECT count(*) FROM users WHERE banned_at IS NULL)
             ELSE (SELECT count(*) FROM user_roles WHERE role_id = id) END
         FROM roles ORDER BY is_everyone DESC, id";
    let rows = transaction.query(sql, &[])?;
    let roles = rows.iter().map(|row| {
        Ok(Role {
            id: row.get(0)?,
            name: row.get(1)?,
            permissions: Permissions::from_bits_truncate(row.get::<i64>(2)?.cast_unsigned()),
            is_everyone: row.get(3)?,
            users: row.get(4)?,
        })
    });
    Ok(roles.collect::<Result<_, Error>>()?)
}

/// Makes a role that nobody has yet, and gives its number. Only an administrator may.
///
/// # Errors
///
/// - [`ManageError::NoRole`], also if it would make administrators, [`ManageError::NameTaken`],
///   [`ManageError::TooMany`] or [`ManageError::Role`].
/// - [`ManageError::Database`] if the database fails.
pub fn create(
    connection: &mut Connection,
    user: i64,
    name: &str,
    permissions: Permissions,
) -> Result<i64, ManageError> {
    let mut transaction = begin(connection, user, Permissions::ADMINISTRATOR)?;
    let bits = role::stored(permissions)?;
    not_administrators(permissions)?;
    role::check_name(name)?;
    if count(&mut transaction, "SELECT count(*) FROM roles", None)? >= MOST_ROLES {
        return Err(ManageError::TooMany);
    }
    let sql = "INSERT INTO roles (name, permissions) VALUES ($1, $2)
         ON CONFLICT DO NOTHING RETURNING id";
    let id = transaction.query_optional(sql, &[name.into(), bits.into()], |row| row.get(0))?;
    let id = id.ok_or(ManageError::NameTaken)?;
    transaction.commit()?;
    Ok(id)
}

/// Gives a role another name and other permissions. That of everyone keeps its name. Only an
/// administrator may.
///
/// # Errors
///
/// - [`ManageError::NotThere`], [`ManageError::NoRole`], also if it is or would be one of
///   administrators, [`ManageError::NameTaken`] or [`ManageError::Role`].
/// - [`ManageError::Database`] if the database fails.
pub fn change(
    connection: &mut Connection,
    user: i64,
    role: i64,
    name: &str,
    permissions: Permissions,
) -> Result<(), ManageError> {
    let mut transaction = begin(connection, user, Permissions::ADMINISTRATOR)?;
    let found = lock(&mut transaction, role)?;
    let bits = role::stored(permissions)?;
    not_administrators(found.permissions | permissions)?;
    if name != found.name {
        if found.is_everyone {
            return Err(RoleError::Everyone.into());
        }
        role::check_name(name)?;
    }
    let sql = "UPDATE roles SET name = $2, permissions = $3 WHERE id = $1";
    let changed = transaction.execute(sql, &[role.into(), name.into(), bits.into()]);
    changed.map_err(|error| match error.database() {
        Some(why) if why.code() == "23505" => ManageError::NameTaken,
        _ => error.into(),
    })?;
    Ok(transaction.commit()?)
}

/// Removes a role, also from those who have it. Only an administrator may.
///
/// # Errors
///
/// - [`ManageError::NotThere`], [`ManageError::NoRole`], also if it is one of administrators, or
///   [`ManageError::Role`] if it is that of everyone.
/// - [`ManageError::Database`] if the database fails.
pub fn remove(connection: &mut Connection, user: i64, role: i64) -> Result<(), ManageError> {
    let mut transaction = begin(connection, user, Permissions::ADMINISTRATOR)?;
    let found = lock(&mut transaction, role)?.of_some()?;
    not_administrators(found.permissions)?;
    transaction.execute("DELETE FROM roles WHERE id = $1", &[role.into()])?;
    Ok(transaction.commit()?)
}

/// Who has a role, by name: the number and the name of each.
///
/// # Errors
///
/// - [`ManageError::NoRole`] if `user` may not give roles, [`ManageError::NotThere`], or
///   [`ManageError::Role`] if it is that of everyone.
/// - [`ManageError::Database`] if the database fails.
pub fn members(
    connection: &mut Connection,
    user: i64,
    role: i64,
) -> Result<Vec<(i64, String)>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs(&mut transaction, user, Permissions::MANAGE_ROLES)?;
    find(&mut transaction, role, FIND)?.of_some()?;
    let sql = "SELECT id, name FROM users JOIN user_roles ON user_id = id
         WHERE role_id = $1 ORDER BY name";
    let rows = transaction.query(sql, &[role.into()])?;
    let members = rows.iter().map(|row| Ok((row.get(0)?, row.get(1)?)));
    Ok(members.collect::<Result<_, Error>>()?)
}

/// Gives a role to whoever has this name, and says whether they did not have it. With it they have
/// to be allowed less than `user` is.
///
/// # Errors
///
/// - [`ManageError::NoRole`], [`ManageError::NotThere`], [`ManageError::NoUser`], or
///   [`ManageError::Role`] if it is that of everyone.
/// - [`ManageError::Database`] if the database fails.
pub fn give(
    connection: &mut Connection,
    user: i64,
    role: i64,
    name: &str,
) -> Result<bool, ManageError> {
    let mut transaction = begin(connection, user, Permissions::MANAGE_ROLES)?;
    let found = lock(&mut transaction, role)?.of_some()?;
    let member = user_named(&mut transaction, name)?;
    let [own, theirs] = role::of_both(&mut transaction, user, member)?;
    // Read anew, since the operator's commands do not wait for the lock. The role alone does not
    // say it: one could give several, which together are too much.
    let after = Permissions::effective([&theirs, &found.permissions]);
    if !own.allows(Permissions::MANAGE_ROLES) || !own.is_above(after) {
        return Err(ManageError::NoRole);
    }
    let sql = "INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";
    let given = transaction.execute(sql, &[member.into(), role.into()])?;
    if given > 0 {
        record::note(
            &mut transaction,
            Some(user),
            member,
            What::GaveRole(&found.name),
        )?;
    }
    transaction.commit()?;
    Ok(given > 0)
}

/// Takes a role from `member`, and says whether they had it. They have to be allowed less than
/// `user` is, or be `user`. That of administrators stays.
///
/// # Errors
///
/// - [`ManageError::NoRole`], [`ManageError::NotThere`], or [`ManageError::Role`] if it is that of
///   everyone.
/// - [`ManageError::Database`] if the database fails.
pub fn take(
    connection: &mut Connection,
    user: i64,
    role: i64,
    member: i64,
) -> Result<bool, ManageError> {
    let mut transaction = begin(connection, user, Permissions::MANAGE_ROLES)?;
    let found = lock(&mut transaction, role)?.of_some()?;
    not_administrators(found.permissions)?;
    let [own, theirs] = role::of_both(&mut transaction, user, member)?;
    let is_above = member == user || own.is_above(theirs);
    if !own.allows(Permissions::MANAGE_ROLES) || !is_above {
        return Err(ManageError::NoRole);
    }
    let sql = "DELETE FROM user_roles WHERE user_id = $1 AND role_id = $2";
    let taken = transaction.execute(sql, &[member.into(), role.into()])?;
    // What someone does to themselves is nobody else's business.
    if taken > 0 && member != user {
        record::note(
            &mut transaction,
            Some(user),
            member,
            What::TookRole(&found.name),
        )?;
    }
    transaction.commit()?;
    Ok(taken > 0)
}

/// Begins to change something, if `user` has the permission for it. Only one at a time does so in the
/// app. So what is looked at here stays so until it is done, except for what the operator does
/// meanwhile.
pub(super) fn begin(
    connection: &mut Connection,
    user: i64,
    permission: Permissions,
) -> Result<Transaction<'_>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Without the lock first, or those who may not do this could hold up those who may.
    needs(&mut transaction, user, permission)?;
    transaction.query("SELECT 1 FROM roles WHERE is_everyone FOR UPDATE", &[])?;
    needs(&mut transaction, user, permission)?;
    Ok(transaction)
}

const FIND: &str = "SELECT name, permissions, is_everyone FROM roles WHERE id = $1";

struct Found {
    name: String,
    /// Also those that this version does not know.
    permissions: Permissions,
    is_everyone: bool,
}

impl Found {
    /// Itself, if it is not the one that everyone has.
    fn of_some(self) -> Result<Self, RoleError> {
        if self.is_everyone {
            return Err(RoleError::Everyone);
        }
        Ok(self)
    }
}

/// The role, which the operator then neither changes nor removes before this is done.
fn lock(transaction: &mut Transaction<'_>, role: i64) -> Result<Found, ManageError> {
    let sql = "SELECT name, permissions, is_everyone FROM roles WHERE id = $1 FOR UPDATE";
    find(transaction, role, sql)
}

fn find(
    transaction: &mut Transaction<'_>,
    role: i64,
    sql: &'static str,
) -> Result<Found, ManageError> {
    let found = transaction.query_optional(sql, &[role.into()], |row| {
        Ok(Found {
            name: row.get(0)?,
            permissions: Permissions::from_bits_retain(row.get::<i64>(1)?.cast_unsigned()),
            is_everyone: row.get(2)?,
        })
    })?;
    found.ok_or(ManageError::NotThere)
}

/// Nor may the role have what only a newer version knows, as nobody here can say what it allows.
fn not_administrators(permissions: Permissions) -> Result<(), ManageError> {
    let known = Permissions::from_bits(permissions.bits());
    if known.is_none_or(|known| known.contains(Permissions::ADMINISTRATOR)) {
        return Err(ManageError::NoRole);
    }
    Ok(())
}
