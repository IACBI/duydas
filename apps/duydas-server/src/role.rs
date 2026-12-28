//! Roles (ADR 0086): what users may do, beside which channels they are in.

use std::fmt;

use duydas_core::permissions::Permissions;
use duydas_core::{RoleNameError, check_role_name};
use duydas_postgres::{Connection, Error, Isolation, Transaction};

use crate::ban;
use crate::record::{self, What};

/// The permissions that this version of the server looks at. A role cannot have others, as whoever
/// gave them would think that they do something.
pub const IN_USE: Permissions = Permissions::from_bits_retain(
    Permissions::SEND_MESSAGES.bits()
        | Permissions::MANAGE_MESSAGES.bits()
        | Permissions::MANAGE_CHANNELS.bits()
        | Permissions::MANAGE_ROLES.bits()
        | Permissions::KICK_MEMBERS.bits()
        | Permissions::BAN_MEMBERS.bits()
        | Permissions::CREATE_INVITES.bits()
        | Permissions::ATTACH_FILES.bits()
        | Permissions::CONNECT.bits()
        | Permissions::SPEAK.bits()
        | Permissions::ADMINISTRATOR.bits(),
);

/// The query for the bits of what a user may do, with the text for their number. For someone who is
/// banned that is nothing, not even what everyone may.
macro_rules! permissions_of {
    ($user:literal) => {
        concat!(
            "SELECT coalesce(bit_or(permissions), 0) FROM roles
             WHERE (is_everyone OR id IN (SELECT role_id FROM user_roles WHERE user_id = ",
            $user,
            ")) AND NOT EXISTS (
                 SELECT 1 FROM users AS banned WHERE banned_at IS NOT NULL AND banned.id = ",
            $user,
            ")"
        )
    };
}
pub(crate) use permissions_of;

/// What the bits of [`permissions_of`] allow.
pub(crate) fn of_bits(bits: i64) -> Permissions {
    Permissions::effective([&Permissions::from_bits_truncate(bits.cast_unsigned())])
}

/// What a user may do: what their roles let them do together. Whoever does something for a user asks
/// in the transaction that does it, after it has the lock on their membership of the channel, if it
/// is about one.
pub(crate) fn of_user(transaction: &mut Transaction<'_>, user: i64) -> Result<Permissions, Error> {
    let sql = permissions_of!("$1");
    let bits = transaction.query_optional(sql, &[user.into()], |row| row.get(0))?;
    Ok(of_bits(bits.ok_or(Error::Count)?))
}

/// What each of two users may do at the same moment, as [`of_user`].
pub(crate) fn of_both(
    transaction: &mut Transaction<'_>,
    one: i64,
    other: i64,
) -> Result<[Permissions; 2], Error> {
    let sql = concat!(
        "SELECT (",
        permissions_of!("$1"),
        "), (",
        permissions_of!("$2"),
        ")"
    );
    let bits = transaction.query_optional(sql, &[one.into(), other.into()], |row| {
        Ok([row.get(0)?, row.get(1)?])
    })?;
    Ok(bits.ok_or(Error::Count)?.map(of_bits))
}

/// Why a role was not changed.
#[derive(Debug)]
pub enum RoleError {
    /// The name cannot be one.
    Name(RoleNameError),
    /// There is a role with this name already.
    NameTaken,
    /// There is no role with this name.
    None(String),
    /// Everyone has this role: it cannot be removed, given or taken.
    Everyone,
    /// Everyone would be an administrator, also of what later versions bring.
    AllAdministrators,
    /// This version of the server does not ask roles for these permissions.
    NotInUse(Permissions),
    /// The user is banned, and has no role until they are let back.
    Banned,
    /// The database failed.
    Database(Error),
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(error) => error.fmt(f),
            Self::NameTaken => f.write_str("there is a role with this name already"),
            Self::None(name) => write!(f, "there is no role {name}"),
            Self::Everyone => f.write_str("everyone has this role, always"),
            Self::AllAdministrators => f.write_str("not everyone can be an administrator"),
            Self::NotInUse(permissions) => {
                let names: Vec<_> = permissions.names().collect();
                let names = names.join(" and ");
                write!(
                    f,
                    "a role cannot have {names} in this version of the server"
                )
            }
            Self::Banned => f.write_str("the user is banned"),
            Self::Database(error) => write!(f, "the database: {error}"),
        }
    }
}

impl std::error::Error for RoleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Name(error) => Some(error),
            Self::Database(error) => Some(error),
            Self::NameTaken
            | Self::None(_)
            | Self::Everyone
            | Self::AllAdministrators
            | Self::Banned
            | Self::NotInUse(_) => None,
        }
    }
}

impl From<Error> for RoleError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// A role, and how many have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub name: String,
    pub permissions: Permissions,
    pub users: i64,
}

/// The bits to store, if a role can have them.
pub(crate) fn stored(permissions: Permissions) -> Result<i64, RoleError> {
    let unused = permissions - IN_USE;
    if unused.is_empty() {
        Ok(permissions.bits().cast_signed())
    } else {
        Err(RoleError::NotInUse(unused))
    }
}

/// Whether a role can have this name, apart from whether another one has it.
pub(crate) fn check_name(name: &str) -> Result<(), RoleError> {
    check_role_name(name).map_err(RoleError::Name)?;
    // One that differs from that of everyone only in case would be taken for it.
    if name.to_lowercase() == "everyone" {
        return Err(RoleError::NameTaken);
    }
    Ok(())
}

/// Makes a role that nobody has yet. Who may ask for this and what follows is not looked at here.
///
/// # Errors
///
/// - [`RoleError::Name`], [`RoleError::NameTaken`] or [`RoleError::NotInUse`] if it cannot be so.
/// - [`RoleError::Database`] if the database fails.
pub fn create(
    connection: &mut Connection,
    name: &str,
    permissions: Permissions,
) -> Result<(), RoleError> {
    check_name(name)?;
    let sql = "INSERT INTO roles (name, permissions) VALUES ($1, $2) ON CONFLICT DO NOTHING";
    let made = connection.execute(sql, &[name.into(), stored(permissions)?.into()])?;
    (made > 0).then_some(()).ok_or(RoleError::NameTaken)
}

/// Gives a role other permissions, also the one that everyone has.
///
/// # Errors
///
/// - [`RoleError::None`], [`RoleError::AllAdministrators`] or [`RoleError::NotInUse`] if it cannot
///   be so.
/// - [`RoleError::Database`] if the database fails.
pub fn set(
    connection: &mut Connection,
    name: &str,
    permissions: Permissions,
) -> Result<(), RoleError> {
    let permissions = stored(permissions)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "UPDATE roles SET permissions = $2 WHERE name = $1 RETURNING is_everyone";
    let values = [name.into(), permissions.into()];
    let is_everyone = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let administrator = Permissions::ADMINISTRATOR.bits().cast_signed();
    if is_everyone.ok_or_else(|| RoleError::None(name.to_owned()))?
        && permissions & administrator != 0
    {
        return Err(RoleError::AllAdministrators);
    }
    Ok(transaction.commit()?)
}

/// Removes a role, also from those who have it.
///
/// # Errors
///
/// - [`RoleError::None`] or [`RoleError::Everyone`] if that cannot be.
/// - [`RoleError::Database`] if the database fails.
pub fn remove(connection: &mut Connection, name: &str) -> Result<(), RoleError> {
    let sql = "DELETE FROM roles WHERE name = $1 AND NOT is_everyone";
    if connection.execute(sql, &[name.into()])? > 0 {
        return Ok(());
    }
    // If it is there all the same, it is that of everyone.
    let sql = "SELECT 1 FROM roles WHERE name = $1";
    let is_there = !connection.query(sql, &[name.into()])?.is_empty();
    Err(if is_there {
        RoleError::Everyone
    } else {
        RoleError::None(name.to_owned())
    })
}

/// Gives a user a role, and says whether that changed anything.
///
/// # Errors
///
/// - [`RoleError::None`], [`RoleError::Everyone`] or [`RoleError::Banned`] if that cannot be.
/// - [`RoleError::Database`] if the database fails, also because there is no such user.
pub fn give(connection: &mut Connection, name: &str, user: i64) -> Result<bool, RoleError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let id = lookup(&mut transaction, name)?;
    if ban::lock(&mut transaction, user)? == Some(true) {
        return Err(RoleError::Banned);
    }
    let sql = "INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";
    let given = transaction.execute(sql, &[user.into(), id.into()])?;
    if given > 0 {
        record::note(&mut transaction, None, user, What::GaveRole(name))?;
    }
    transaction.commit()?;
    Ok(given > 0)
}

/// Takes a role from a user, and says whether that changed anything.
///
/// # Errors
///
/// As [`give`].
pub fn take(connection: &mut Connection, name: &str, user: i64) -> Result<bool, RoleError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let id = lookup(&mut transaction, name)?;
    let sql = "DELETE FROM user_roles WHERE user_id = $1 AND role_id = $2";
    let taken = transaction.execute(sql, &[user.into(), id.into()])?;
    if taken > 0 {
        record::note(&mut transaction, None, user, What::TookRole(name))?;
    }
    transaction.commit()?;
    Ok(taken > 0)
}

/// The names of those who have a role.
///
/// # Errors
///
/// - [`RoleError::None`] or [`RoleError::Everyone`] if that cannot be.
/// - [`RoleError::Database`] if the database fails.
pub fn members(connection: &mut Connection, name: &str) -> Result<Vec<String>, RoleError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let id = lookup(&mut transaction, name)?;
    let sql = "SELECT name FROM users JOIN user_roles ON user_id = id
         WHERE role_id = $1 ORDER BY name";
    let rows = transaction.query(sql, &[id.into()])?;
    Ok(rows
        .iter()
        .map(|row| row.get(0))
        .collect::<Result<_, Error>>()?)
}

/// The number of a role that not everyone has. It stays there until the transaction ends.
fn lookup(transaction: &mut Transaction<'_>, name: &str) -> Result<i64, RoleError> {
    let sql = "SELECT id, is_everyone FROM roles WHERE name = $1 FOR KEY SHARE";
    match transaction.query_optional(sql, &[name.into()], |row| Ok((row.get(0)?, row.get(1)?)))? {
        None => Err(RoleError::None(name.to_owned())),
        Some((_, true)) => Err(RoleError::Everyone),
        Some((id, false)) => Ok(id),
    }
}

/// All roles, first the one that everyone has, then the oldest.
///
/// # Errors
///
/// If the database fails.
pub fn list(connection: &mut Connection) -> Result<Vec<Role>, RoleError> {
    let sql = "SELECT name, permissions, CASE WHEN is_everyone THEN (
                 SELECT count(*) FROM users WHERE banned_at IS NULL)
             ELSE (SELECT count(*) FROM user_roles WHERE role_id = id) END
         FROM roles ORDER BY is_everyone DESC, id";
    let rows = connection.query(sql, &[])?;
    let roles = rows.iter().map(|row| {
        Ok(Role {
            name: row.get(0)?,
            permissions: Permissions::from_bits_retain(row.get::<i64>(1)?.cast_unsigned()),
            users: row.get(2)?,
        })
    });
    Ok(roles.collect::<Result<_, Error>>()?)
}
