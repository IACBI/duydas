//! What users do to run the server from the app (ADR 0087): channels, who is in them, invites,
//! deleting messages (ADR 0091), in [`roles`] who may do what, and in [`users`] removing and banning
//! (ADR 0092).
//!
//! Each function looks itself whether the user may, in the transaction that does it. Whoever's
//! channels change gets a note for the gateway in the same one, as with the operator's commands.
//!
//! Those that change them set `changed` to whose they are, so that the gateway can be told at once.
//! That is before the commit, so also if nobody knows whether it went through.

pub mod roles;
pub mod users;

use std::fmt;

use duydas_core::permissions::Permissions;
use duydas_core::{ChannelNameError, Emoji, check_channel_name};
use duydas_postgres::{Connection, Error, Isolation, Transaction};
use duydas_proto::v1::Event;

use crate::ban;
use crate::invite::{self, Code, Ids, Invite, InviteError};
use crate::record::{self, What};
use crate::role::{self, RoleError};
use crate::store::{self, note_change};

/// The most channels that there are for one to be made in the app. The gateway looks at so many of
/// a client (ADR 0070).
pub const MOST_CHANNELS: i64 = 1_000;
/// The most channels that one user makes, or one alone could use up all of the above.
pub const MOST_MADE: i64 = 100;
/// The most invites of one user that have not run out and are not used up.
pub const MOST_INVITES: i64 = 100;
/// The most channels that an invite names.
pub const MOST_IN_INVITE: usize = 100;

/// Why something was not done.
#[derive(Debug)]
pub enum ManageError {
    /// No role of the user allows this.
    NoRole,
    /// There is no such channel or invite, or it is not the user's to see.
    NotThere,
    /// Nobody has this name.
    NoUser,
    /// There are too many already.
    TooMany,
    /// There is one with this name already.
    NameTaken,
    /// The channel's name cannot be one.
    ChannelName(ChannelNameError),
    /// The invite cannot be so, or was not made.
    Invite(InviteError),
    /// The role cannot be so.
    Role(RoleError),
    /// The database failed. If that was while a change was being committed, nobody knows whether it
    /// was made.
    Database(Error),
}

impl fmt::Display for ManageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRole => f.write_str("no role of the user allows this"),
            Self::NotThere => f.write_str("there is no such thing for this user"),
            Self::NoUser => f.write_str("nobody has this name"),
            Self::TooMany => f.write_str("there are too many already"),
            Self::NameTaken => f.write_str("there is one with this name already"),
            Self::ChannelName(error) => error.fmt(f),
            Self::Invite(error) => error.fmt(f),
            Self::Role(error) => error.fmt(f),
            Self::Database(error) => write!(f, "the database: {error}"),
        }
    }
}

impl std::error::Error for ManageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoRole | Self::NotThere | Self::NoUser | Self::TooMany | Self::NameTaken => None,
            Self::ChannelName(error) => Some(error),
            Self::Invite(error) => Some(error),
            Self::Role(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

impl From<Error> for ManageError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl From<InviteError> for ManageError {
    fn from(error: InviteError) -> Self {
        match error {
            InviteError::Database(error) => Self::Database(error),
            error => Self::Invite(error),
        }
    }
}

impl From<RoleError> for ManageError {
    fn from(error: RoleError) -> Self {
        match error {
            RoleError::Database(error) => Self::Database(error),
            RoleError::NameTaken => Self::NameTaken,
            error => Self::Role(error),
        }
    }
}

/// A user as they see themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    pub name: String,
    pub permissions: Permissions,
    pub has_authenticator: bool,
}

/// The user's name, and what they may do.
///
/// # Errors
///
/// If the database fails.
pub fn me(connection: &mut Connection, user: i64) -> Result<Me, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "SELECT name, EXISTS (
             SELECT 1 FROM authenticators WHERE user_id = users.id AND is_on
         ) FROM users WHERE id = $1";
    let read = |row: duydas_postgres::Row<'_>| Ok((row.get(0)?, row.get(1)?));
    let found = transaction.query_optional(sql, &[user.into()], read)?;
    let (name, has_authenticator) = found.ok_or(Error::Count)?;
    let permissions = role::of_user(&mut transaction, user)?;
    Ok(Me {
        name,
        permissions,
        has_authenticator,
    })
}

/// Makes a channel with `user` in it, and gives its number.
///
/// # Errors
///
/// - [`ManageError::NoRole`], [`ManageError::ChannelName`] or [`ManageError::TooMany`].
/// - [`ManageError::Database`] if the database fails.
pub fn create_channel(
    connection: &mut Connection,
    user: i64,
    name: &str,
    changed: &mut Option<i64>,
) -> Result<i64, ManageError> {
    check_channel_name(name).map_err(ManageError::ChannelName)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs_to_make(&mut transaction, user, Permissions::MANAGE_CHANNELS)?;
    let sql = "SELECT count(*) FROM channels WHERE made_by = $1";
    let by_user = count(&mut transaction, sql, Some(user))?;
    let there = count(&mut transaction, "SELECT count(*) FROM channels", None)?;
    if by_user >= MOST_MADE || there >= MOST_CHANNELS {
        return Err(ManageError::TooMany);
    }
    let sql = "INSERT INTO channels (name, made_by) VALUES ($1, $2) RETURNING id";
    let values = [name.into(), user.into()];
    let id: Option<i64> = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let id = id.ok_or(Error::Count)?;
    join(&mut transaction, id, user, changed)?;
    transaction.commit()?;
    Ok(id)
}

/// Who is in a channel, by name: the number and the name of each. Whoever is in it may know.
///
/// # Errors
///
/// - [`ManageError::NotThere`] if `user` is not in the channel.
/// - [`ManageError::Database`] if the database fails.
pub fn members(
    connection: &mut Connection,
    user: i64,
    channel: i64,
) -> Result<Vec<(i64, String)>, ManageError> {
    let sql = "SELECT id, name FROM users JOIN channel_members ON user_id = id
         WHERE channel_id = $1
           AND EXISTS (SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)
         ORDER BY name";
    let rows = connection.query(sql, &[channel.into(), user.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    let members: Result<_, Error> = rows
        .iter()
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .collect();
    Ok(members?)
}

/// Takes whoever has this name into a channel that `user` is in, and says whether they were not in
/// it before.
///
/// # Errors
///
/// - [`ManageError::NotThere`], [`ManageError::NoRole`] or [`ManageError::NoUser`].
/// - [`ManageError::Database`] if the database fails.
pub fn add_member(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    name: &str,
    changed: &mut Option<i64>,
) -> Result<bool, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Without a lock first, or those who may not do this could hold up others.
    let sql = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2";
    if transaction
        .query(sql, &[channel.into(), user.into()])?
        .is_empty()
    {
        return Err(ManageError::NotThere);
    }
    needs(&mut transaction, user, Permissions::MANAGE_CHANNELS)?;
    // First the user and then who is in a channel, as when someone is banned.
    let new = user_named(&mut transaction, name)?;
    // As when they write: whoever takes the user out waits until this is done, or this waits and
    // then finds nothing. Only one at a time gets this lock, or they could keep the other out for
    // ever.
    let sql = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2
         FOR NO KEY UPDATE";
    let rows = transaction.query(sql, &[channel.into(), user.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    needs(&mut transaction, user, Permissions::MANAGE_CHANNELS)?;
    let joined = join(&mut transaction, channel, new, changed)?;
    // Whoever is in it already, as the user is, does not join.
    if joined {
        record::note(&mut transaction, Some(user), new, What::TookIn { channel })?;
    }
    transaction.commit()?;
    Ok(joined)
}

/// Takes `member` out of a channel that `user` is in, and says whether they were in it. They have to
/// be allowed less than `user` is. Anyone may leave by themselves. Once this returns, whoever is out
/// can write nothing more there.
///
/// # Errors
///
/// - [`ManageError::NotThere`] or [`ManageError::NoRole`].
/// - [`ManageError::Database`] if the database fails.
pub fn remove_member(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    member: i64,
    changed: &mut Option<i64>,
) -> Result<bool, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Without a lock first, or those who may not do this could hold up the member's messages.
    may_take_out(&mut transaction, user, channel, member)?;
    // Whoever is being taken out at the same time takes nobody else out. In this order, neither
    // waits for the other for ever.
    let sql = "SELECT user_id FROM channel_members WHERE channel_id = $1 AND user_id IN ($2, $3)
         ORDER BY user_id FOR UPDATE";
    let rows = transaction.query(sql, &[channel.into(), user.into(), member.into()])?;
    let there: Result<Vec<i64>, Error> = rows.iter().map(|row| row.get(0)).collect();
    may_take_out(&mut transaction, user, channel, member)?;
    if !there?.contains(&member) {
        // They may have come in meanwhile. To take them out would be a lock out of that order.
        return Ok(false);
    }
    let sql = "DELETE FROM channel_members WHERE channel_id = $1 AND user_id = $2";
    transaction.execute(sql, &[channel.into(), member.into()])?;
    *changed = Some(member);
    note_change(&mut transaction, member)?;
    if member != user {
        record::note(
            &mut transaction,
            Some(user),
            member,
            What::TookOut { channel },
        )?;
    }
    transaction.commit()?;
    Ok(true)
}

fn may_take_out(
    transaction: &mut Transaction<'_>,
    user: i64,
    channel: i64,
    member: i64,
) -> Result<(), ManageError> {
    let sql = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2";
    let rows = transaction.query(sql, &[channel.into(), user.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    if member == user {
        return Ok(());
    }
    let [own, theirs] = role::of_both(transaction, user, member)?;
    let may = own.allows(Permissions::MANAGE_CHANNELS) && own.is_above(theirs);
    may.then_some(()).ok_or(ManageError::NoRole)
}

/// Deletes a message in a channel that `user` is in, and gives the number of the event that says so,
/// or `None` if it was deleted before. Everyone may delete their own. For those of others `user` has
/// to be allowed more than the author.
///
/// If the database fails, nobody knows whether there is such an event.
///
/// # Errors
///
/// - [`ManageError::NotThere`] or [`ManageError::NoRole`].
/// - [`ManageError::Database`] if the database fails.
pub fn delete_message(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    message: i64,
) -> Result<Option<i64>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // As when they write: whoever takes the user out waits until this is done, or this waits and
    // then finds nothing.
    let sql = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2
         FOR NO KEY UPDATE";
    let rows = transaction.query(sql, &[channel.into(), user.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    let sql = "SELECT author_id FROM messages WHERE channel_id = $1 AND sequence = $2";
    let values = [channel.into(), message.into()];
    let author = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let author: i64 = author.ok_or(ManageError::NotThere)?;
    if author != user {
        let [own, theirs] = role::of_both(&mut transaction, user, author)?;
        if !own.allows(Permissions::MANAGE_MESSAGES) || !own.is_above(theirs) {
            return Err(ManageError::NoRole);
        }
    }
    let event = store::delete_message(&mut transaction, user, channel, message)?;
    if event.is_some() && author != user {
        let deleted = What::DeletedMessage { channel, message };
        record::note(&mut transaction, Some(user), author, deleted)?;
    }
    transaction.commit()?;
    Ok(event)
}

/// Puts an emoji of `user` under a message in a channel that they are in, or takes it back, and gives
/// the event that says so, or `None` if it was so already. Whoever may not write can only take back.
///
/// If the database fails, nobody knows whether there is such an event.
///
/// # Errors
///
/// - [`ManageError::NotThere`] or [`ManageError::NoRole`].
/// - [`ManageError::Database`] if the database fails.
pub fn react(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    message: i64,
    emoji: Emoji,
    add: bool,
) -> Result<Option<Event>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // As for a deletion.
    let sql = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2
         FOR NO KEY UPDATE";
    let rows = transaction.query(sql, &[channel.into(), user.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    let sql = "SELECT 1 FROM messages
         WHERE channel_id = $1 AND sequence = $2 AND content IS NOT NULL";
    let rows = transaction.query(sql, &[channel.into(), message.into()])?;
    if rows.is_empty() {
        return Err(ManageError::NotThere);
    }
    if add && !role::of_user(&mut transaction, user)?.allows(Permissions::SEND_MESSAGES) {
        return Err(ManageError::NoRole);
    }
    let event = store::change_reaction(&mut transaction, user, (channel, message), emoji, add)?;
    transaction.commit()?;
    Ok(event)
}

/// Makes an invite to channels that `user` is in, and gives its number and code.
///
/// # Errors
///
/// - [`ManageError::NotThere`], [`ManageError::NoRole`], [`ManageError::TooMany`] or
///   [`ManageError::Invite`].
/// - [`ManageError::Database`] if the database fails.
pub fn create_invite(
    connection: &mut Connection,
    user: i64,
    uses: i32,
    days: i32,
    channels: &[i64],
) -> Result<(i64, Code), ManageError> {
    if channels.len() > MOST_IN_INVITE {
        return Err(ManageError::TooMany);
    }
    let channels = Ids::new(channels);
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    needs_to_make(&mut transaction, user, Permissions::CREATE_INVITES)?;
    let sql = "SELECT count(*) FROM invites
         WHERE made_by = $1 AND uses_left > 0 AND until > clock_timestamp()";
    if count(&mut transaction, sql, Some(user))? >= MOST_INVITES {
        return Err(ManageError::TooMany);
    }
    // One statement, as there may be many. Whether the user leaves one meanwhile does not matter:
    // it is looked at again when the invite is used.
    let sql = "SELECT count(*) FROM channel_members
         WHERE user_id = $1 AND channel_id = ANY (string_to_array($2, ',')::bigint[])";
    let named = channels.text();
    let values = [user.into(), named.as_str().into()];
    let is_in: Option<i64> = transaction.query_optional(sql, &values, |row| row.get(0))?;
    if is_in != Some(channels.len()) {
        return Err(ManageError::NotThere);
    }
    let made = invite::make(&mut transaction, Some(user), uses, days, &channels)?;
    transaction.commit()?;
    Ok(made)
}

/// The invites that `user` made, as far as they did not run out and are not used up, and those of all
/// for an administrator.
///
/// # Errors
///
/// If the database fails.
pub fn invites(connection: &mut Connection, user: i64) -> Result<Vec<Invite>, ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let whose = whose(&mut transaction, user)?;
    Ok(invite::list_of(&mut transaction, whose)?)
}

/// Takes an invite back that `user` made, or any for an administrator.
///
/// # Errors
///
/// - [`ManageError::NotThere`] if there is none.
/// - [`ManageError::Database`] if the database fails.
pub fn remove_invite(connection: &mut Connection, user: i64, id: i64) -> Result<(), ManageError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let whose = whose(&mut transaction, user)?;
    if !invite::remove_of(&mut transaction, whose, id)? {
        return Err(ManageError::NotThere);
    }
    Ok(transaction.commit()?)
}

/// Whose invites the user may see and take back: their own, or `None` for those of all.
fn whose(transaction: &mut Transaction<'_>, user: i64) -> Result<Option<i64>, Error> {
    let permissions = role::of_user(transaction, user)?;
    Ok((!permissions.allows(Permissions::ADMINISTRATOR)).then_some(user))
}

/// The user with this name, who is not banned before the transaction ends. Someone who is counts as
/// nobody.
fn user_named(transaction: &mut Transaction<'_>, name: &str) -> Result<i64, ManageError> {
    let sql = "SELECT id FROM users WHERE name = $1";
    let id = transaction.query_optional(sql, &[name.into()], |row| row.get(0))?;
    let id = id.ok_or(ManageError::NoUser)?;
    match ban::lock(transaction, id)? {
        Some(false) => Ok(id),
        Some(true) | None => Err(ManageError::NoUser),
    }
}

fn needs(
    transaction: &mut Transaction<'_>,
    user: i64,
    permission: Permissions,
) -> Result<(), ManageError> {
    let has = role::of_user(transaction, user)?.allows(permission);
    has.then_some(()).ok_or(ManageError::NoRole)
}

/// The same for something that is taken away when the user is removed or banned. Whoever does that
/// waits until this is done and takes it away too, or this waits and finds no permission.
fn needs_to_make(
    transaction: &mut Transaction<'_>,
    user: i64,
    permission: Permissions,
) -> Result<(), ManageError> {
    ban::lock(transaction, user)?;
    needs(transaction, user, permission)
}

fn count(
    transaction: &mut Transaction<'_>,
    sql: &'static str,
    user: Option<i64>,
) -> Result<i64, ManageError> {
    let values = user.map(Into::into);
    let count = transaction.query_optional(sql, values.as_slice(), |row| row.get(0))?;
    Ok(count.ok_or(Error::Count)?)
}

/// Whether the user was not in the channel before.
fn join(
    transaction: &mut Transaction<'_>,
    channel: i64,
    user: i64,
    changed: &mut Option<i64>,
) -> Result<bool, Error> {
    let sql =
        "INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";
    let joined = transaction.execute(sql, &[channel.into(), user.into()])? > 0;
    if joined {
        *changed = Some(user);
        note_change(transaction, user)?;
    }
    Ok(joined)
}
