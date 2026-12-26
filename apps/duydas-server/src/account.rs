//! Accounts and sessions (ADR 0069).
//!
//! A session begins when someone signs in, and has two tokens. The access token goes with every
//! request and holds for [`ACCESS_FOR`]. The refresh token gets two new ones, and holds for
//! [`REFRESH_FOR`]. The database has only their hashes.
//!
//! Passwords come here as what [`Passwords`](crate::password::Passwords) made of them, as that
//! takes too long to hold a connection meanwhile.

use std::fmt;
use std::time::Duration;

use duydas_core::{DeviceNameError, NameError, check_device_name, check_user_name};
use duydas_postgres::{Connection, Error, Isolation, Row, Transaction};
use duydas_sys::crypto::{self, HmacSha256};

use crate::authenticator::{self, Given, Refusal};
use crate::invite::{self, Code, InviteError};
use crate::password::Stored;
use crate::store::note_change;

/// How long an access token holds.
pub const ACCESS_FOR: Duration = Duration::from_secs(15 * 60);
/// How long a refresh token holds, and so how long a session lasts that nobody uses.
pub const REFRESH_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The most sessions of one user. One more ends the one that was not refreshed for longest.
pub const MOST_SESSIONS: i64 = 100;

/// A session's number. Whoever knows it can end the session with a made-up refresh token, so it is
/// not shown.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId([u8; 16]);

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionId(..)")
    }
}

/// A random number that the client chooses for each refresh, and sends again if it has to repeat
/// it. See [`refresh`]. It is a secret: with the refresh token, it gives the next tokens.
pub struct Attempt([u8; 16]);

impl Attempt {
    /// Takes over what the client sent.
    #[must_use]
    pub fn new(number: [u8; 16]) -> Self {
        Self(number)
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

impl fmt::Debug for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Attempt(..)")
    }
}

const SECRET: usize = 32;

/// Why something was not done.
#[derive(Debug)]
#[non_exhaustive]
pub enum AccountError {
    /// The name cannot be a user's.
    Name(NameError),
    /// Someone has the name.
    NameTaken,
    /// The invite does not hold, or not any more.
    Invite,
    /// The device's name cannot be one.
    Device(DeviceNameError),
    /// The token is for something else, or does not hold any more.
    Refused,
    /// Another text is stored for the password than the one it was checked against: it was changed,
    /// or made anew at another cost. The caller reads it and checks the password again.
    Changed,
    /// The refresh token is not the session's present one. It was used before, or made up by
    /// someone who had a token. The session is over, and its live connections have to end.
    Reused(SessionId),
    /// The user is banned (ADR 0092).
    Banned,
    /// The password was right, but the code for the second step was not (ADR 0094).
    Code(Refusal),
    /// The user has an authenticator already, and has to turn it off before there can be another.
    HasAuthenticator,
    /// There is no randomness, or the hash function failed.
    Crypto(crypto::Error),
    /// The database did not do it, or the connection broke. If it broke while a change was being
    /// committed, nobody knows whether the change was made.
    Database(Error),
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(error) => error.fmt(f),
            Self::NameTaken => f.write_str("the name is taken"),
            Self::Invite => f.write_str("the invite does not hold"),
            Self::Device(error) => error.fmt(f),
            Self::Refused => f.write_str("the token does not hold"),
            Self::Changed => f.write_str("the password was changed meanwhile"),
            Self::Banned => f.write_str("the user is banned"),
            Self::Code(refusal) => refusal.fmt(f),
            Self::HasAuthenticator => f.write_str("there is an authenticator already"),
            Self::Reused(_) => f.write_str("the refresh token is not the present one"),
            Self::Crypto(error) => error.fmt(f),
            Self::Database(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AccountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Name(error) => Some(error),
            Self::Crypto(error) => Some(error),
            Self::Database(error) => Some(error),
            Self::Device(error) => Some(error),
            Self::NameTaken
            | Self::Invite
            | Self::Refused
            | Self::Changed
            | Self::Banned
            | Self::Code(_)
            | Self::HasAuthenticator
            | Self::Reused(_) => None,
        }
    }
}

impl From<InviteError> for AccountError {
    fn from(error: InviteError) -> Self {
        match error {
            InviteError::Uses | InviteError::Days | InviteError::NoChannel(_) => Self::Invite,
            InviteError::Crypto(error) => Self::Crypto(error),
            InviteError::Database(error) => Self::Database(error),
        }
    }
}

impl From<Error> for AccountError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl From<crypto::Error> for AccountError {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

/// What a token is for. It is in the text, so that one is not taken for the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It goes with every request.
    Access,
    /// It gets new tokens.
    Refresh,
}

impl Kind {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Access => "duydas_a_",
            Self::Refresh => "duydas_r_",
        }
    }
}

/// A token: the session's number, and a secret. Whoever has it can act for the user.
pub struct Token {
    kind: Kind,
    session: SessionId,
    secret: [u8; SECRET],
}

impl Token {
    fn random(kind: Kind, session: SessionId) -> Result<Self, crypto::Error> {
        let mut token = Self {
            kind,
            session,
            secret: [0; SECRET],
        };
        crypto::fill_random(&mut token.secret)?;
        Ok(token)
    }

    /// The token in `text`, if it looks like one of this kind.
    #[must_use]
    pub fn parse(kind: Kind, text: &str) -> Option<Self> {
        let digits = text.strip_prefix(kind.prefix())?.as_bytes();
        let mut token = Self {
            kind,
            session: SessionId([0; 16]),
            secret: [0; SECRET],
        };
        if digits.len() != 2 * (16 + SECRET) {
            return None;
        }
        let bytes = token.session.0.iter_mut().chain(&mut token.secret);
        for (byte, pair) in bytes.zip(digits.as_chunks().0) {
            let [high, low] = *pair;
            *byte = digit(high)? << 4 | digit(low)?;
        }
        Some(token)
    }

    /// The text that the client gets. It is a secret.
    #[must_use]
    pub fn text(&self) -> String {
        let mut text = String::with_capacity(9 + 2 * (16 + SECRET));
        text.push_str(self.kind.prefix());
        for byte in self.session.0.iter().chain(&self.secret) {
            for half in [byte >> 4, byte & 15] {
                text.push(char::from(b"0123456789abcdef"[usize::from(half)]));
            }
        }
        text
    }

    /// The session it is for, or was for.
    #[must_use]
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// The token that comes after this one. Only who has this one and the attempt can tell it.
    fn next(&self, kind: Kind, attempt: &Attempt) -> Result<Self, crypto::Error> {
        let key = HmacSha256::new(&self.secret)?;
        Ok(Self {
            kind,
            session: self.session,
            secret: key.tag(&[kind.prefix().as_bytes(), &attempt.0])?,
        })
    }

    /// The secret is random and as long as the hash, so it needs neither salt nor cost.
    fn hash(&self) -> Result<[u8; 32], crypto::Error> {
        crypto::sha256(&self.secret)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        crypto::wipe(&mut self.secret);
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({:?}, ..)", self.kind)
    }
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// What a client gets when it signs in, and each time it refreshes.
#[derive(Debug)]
pub struct Tokens {
    /// It goes with every request, for [`ACCESS_FOR`] from when it was made.
    pub access: Token,
    /// It gets the next two, within [`REFRESH_FOR`]. See [`refresh`].
    pub refresh: Token,
}

/// A session that has begun.
#[derive(Debug)]
pub struct Begun {
    /// What the client gets.
    pub tokens: Tokens,
    /// The user's sessions that ended. Their live connections have to end too.
    pub ended: Vec<SessionId>,
}

/// Adds a user, and gives their number.
///
/// # Errors
///
/// - [`AccountError::Name`] if the name cannot be one, and [`AccountError::NameTaken`] if someone
///   has it.
/// - [`AccountError::Database`] if the database fails.
pub fn create(
    connection: &mut Connection,
    name: &str,
    password: &Stored,
) -> Result<i64, AccountError> {
    check_user_name(name).map_err(AccountError::Name)?;
    let sql = "INSERT INTO users (name, password) VALUES ($1, $2)
         ON CONFLICT (name) DO NOTHING RETURNING id";
    let values = [name.into(), password.as_str().into()];
    connection
        .query_optional(sql, &values, |row| row.get(0))?
        .ok_or(AccountError::NameTaken)
}

/// Adds a user and begins their first session, or does neither. With an invite, the user is in its
/// channels, and it is good for one account less. Whether it takes one is not looked at here.
///
/// # Errors
///
/// As [`create`], [`AccountError::Device`] if the device's name cannot be one, and
/// [`AccountError::Invite`] if the invite does not hold. With one, a name that is taken is
/// only told if it does.
pub fn sign_up(
    connection: &mut Connection,
    name: &str,
    password: &Stored,
    device: &str,
    invite: Option<&Code>,
) -> Result<Begun, AccountError> {
    check_user_name(name).map_err(AccountError::Name)?;
    check_device_name(device).map_err(AccountError::Device)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let invite = match invite {
        Some(code) => Some(invite::take(&mut transaction, code)?.ok_or(AccountError::Invite)?),
        None => None,
    };
    let sql = "INSERT INTO users (name, password) VALUES ($1, $2)
         ON CONFLICT (name) DO NOTHING RETURNING id";
    let values = [name.into(), password.as_str().into()];
    let user = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let user = user.ok_or(AccountError::NameTaken)?;
    if let Some(invite) = invite {
        invite::join(&mut transaction, invite, user)?;
    }
    let begun = begin(&mut transaction, user, device, 0)?;
    transaction.commit()?;
    Ok(begun)
}

/// The number of the user with this name, and what is stored for their password.
///
/// If there is none, the password still has to be checked against something, or the time tells
/// whether the name is there: see [`Passwords::check`](crate::password::Passwords::check).
///
/// # Errors
///
/// If the database fails.
pub fn password_of(
    connection: &mut Connection,
    name: &str,
) -> Result<Option<(i64, Stored)>, AccountError> {
    if check_user_name(name).is_err() {
        return Ok(None);
    }
    let sql = "SELECT id, password FROM users WHERE name = $1";
    let read = |row: Row<'_>| Ok((row.get(0)?, Stored::new(row.get(1)?)));
    Ok(connection.query_optional(sql, &[name.into()], read)?)
}

/// What is stored for the password of the user with this number.
///
/// # Errors
///
/// - [`AccountError::Refused`] if there is no such user.
/// - [`AccountError::Database`] if the database fails.
pub fn password_of_user(connection: &mut Connection, user: i64) -> Result<Stored, AccountError> {
    let sql = "SELECT password FROM users WHERE id = $1";
    let read = |row: Row<'_>| Ok(Stored::new(row.get(0)?));
    connection
        .query_optional(sql, &[user.into()], read)?
        .ok_or(AccountError::Refused)
}

/// Begins a session for a user whose password was right.
///
/// `checked` is what the password was checked against, and `renewed` what the check gave to store
/// from now on. `code` is for the second step, if the user has one. `device` is what the user knows
/// the session by.
///
/// # Errors
///
/// - [`AccountError::Device`] if the device's name cannot be one.
/// - [`AccountError::Changed`] if something else is stored by now.
/// - [`AccountError::Banned`] if the user is.
/// - [`AccountError::Code`] if the user needs a code and this is not one.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn sign_in(
    connection: &mut Connection,
    user: i64,
    checked: &Stored,
    renewed: Option<&Stored>,
    code: &Given,
    device: &str,
) -> Result<Begun, AccountError> {
    check_device_name(device).map_err(AccountError::Device)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // The user's row is locked, so that a change of the password either ends this session too, or
    // is seen here. Only one at a time gets this lock: with one that is shared, someone who signs
    // in all the time could keep the change out.
    let sql = "SELECT banned_at IS NOT NULL FROM users WHERE id = $1 AND password = $2
         FOR NO KEY UPDATE";
    let values = [user.into(), checked.as_str().into()];
    let is_banned = transaction.query_optional(sql, &values, |row| row.get(0))?;
    if is_banned.ok_or(AccountError::Changed)? {
        return Err(AccountError::Banned);
    }
    let mut transaction = authenticator::passed(transaction, user, code)?;
    if let Some(renewed) = renewed {
        let sql = "UPDATE users SET password = $2 WHERE id = $1";
        transaction.execute(sql, &[user.into(), renewed.as_str().into()])?;
    }
    let begun = begin(&mut transaction, user, device, MOST_SESSIONS - 1)?;
    transaction.commit()?;
    Ok(begun)
}

/// Stores a new password, ends all sessions of the user, and begins a new one for the device that
/// the password was changed on.
///
/// `checked` is what the old password was checked against, and `code` is for the second step, if the
/// user has one.
///
/// # Errors
///
/// - [`AccountError::Device`] if the device's name cannot be one.
/// - [`AccountError::Changed`] if something else is stored by now, or the user is banned.
/// - [`AccountError::Code`] if the user needs a code and this is not one.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn change_password(
    connection: &mut Connection,
    user: i64,
    checked: &Stored,
    new: &Stored,
    code: &Given,
    device: &str,
) -> Result<Begun, AccountError> {
    check_device_name(device).map_err(AccountError::Device)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Someone who was banned since the old one was checked gets no session here.
    let sql = "SELECT 1 FROM users WHERE id = $1 AND password = $2 AND banned_at IS NULL
         FOR NO KEY UPDATE";
    let rows = transaction.query(sql, &[user.into(), checked.as_str().into()])?;
    if rows.is_empty() {
        return Err(AccountError::Changed);
    }
    drop(rows);
    let mut transaction = authenticator::passed(transaction, user, code)?;
    let sql = "UPDATE users SET password = $2 WHERE id = $1";
    transaction.execute(sql, &[user.into(), new.as_str().into()])?;
    authenticator::drop_unshown(&mut transaction, user)?;
    let begun = begin(&mut transaction, user, device, 0)?;
    transaction.commit()?;
    Ok(begun)
}

/// The number of the user with this name.
///
/// # Errors
///
/// If the database fails.
pub fn user_named(connection: &mut Connection, name: &str) -> Result<Option<i64>, AccountError> {
    let sql = "SELECT id FROM users WHERE name = $1";
    Ok(connection.query_optional(sql, &[name.into()], |row| row.get(0))?)
}

/// The names of all users.
///
/// # Errors
///
/// If the database fails.
pub fn user_names(connection: &mut Connection) -> Result<Vec<String>, AccountError> {
    let rows = connection.query("SELECT name FROM users ORDER BY name", &[])?;
    let names: Result<_, Error> = rows.iter().map(|row| row.get(0)).collect();
    Ok(names?)
}

/// Gives a user another password without asking for the old one, and ends all their sessions. That
/// is for the operator. The running server is left a note, which
/// [`changed_users`](crate::store::changed_users) gives.
///
/// # Errors
///
/// - [`AccountError::Refused`] if there is no such user.
/// - [`AccountError::Database`] if the database fails.
pub fn set_password(
    connection: &mut Connection,
    user: i64,
    new: &Stored,
) -> Result<(), AccountError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "UPDATE users SET password = $2 WHERE id = $1";
    if transaction.execute(sql, &[user.into(), new.as_str().into()])? == 0 {
        return Err(AccountError::Refused);
    }
    // The user's row is locked by now, so no session begins until this is done.
    let sql = "DELETE FROM sessions WHERE user_id = $1";
    transaction.execute(sql, &[user.into()])?;
    authenticator::drop_unshown(&mut transaction, user)?;
    note_change(&mut transaction, user)?;
    transaction.commit()?;
    Ok(())
}

/// Takes away the sessions that ran out, and says how many. Nobody can use them any more.
///
/// # Errors
///
/// If the database fails.
pub fn clear_sessions(connection: &mut Connection) -> Result<u64, AccountError> {
    // Without waiting for those that someone else has locked, as a sign-in locks a user's sessions
    // in another order. What is left goes the next time.
    let sql = "DELETE FROM sessions WHERE id IN (
         SELECT id FROM sessions WHERE refresh_until <= clock_timestamp()
         FOR UPDATE SKIP LOCKED)";
    Ok(connection.execute(sql, &[])?)
}

/// Begins a session, and ends the others of the user but for the `keep` that were refreshed last.
/// The user's row is locked, so nobody else does this meanwhile, and the statements here see the
/// sessions that began while the lock was waited for.
fn begin(
    transaction: &mut Transaction<'_>,
    user: i64,
    device: &str,
    keep: i64,
) -> Result<Begun, AccountError> {
    // One of them may be refreshed right now. The next statement has to see that, or it takes a
    // session for the oldest that is not any more.
    let sql = "SELECT id FROM sessions WHERE user_id = $1 FOR UPDATE";
    transaction.query(sql, &[user.into()])?;
    let sql = "DELETE FROM sessions
         WHERE user_id = $1 AND (refresh_until <= clock_timestamp() OR id IN (
             SELECT id FROM sessions WHERE user_id = $1
             ORDER BY refresh_until DESC, id OFFSET $2::bigint))
         RETURNING id";
    let rows = transaction.query(sql, &[user.into(), keep.into()])?;
    let ended: Result<_, Error> = rows.iter().map(|row| row.get(0).map(SessionId)).collect();
    let ended = ended?;
    let mut session = SessionId([0; 16]);
    crypto::fill_random(&mut session.0)?;
    let tokens = Tokens {
        access: Token::random(Kind::Access, session)?,
        refresh: Token::random(Kind::Refresh, session)?,
    };
    let sql = "INSERT INTO sessions
             (id, user_id, device, access_hash, access_until, refresh_hash, refresh_until)
         VALUES ($1, $2, $3, $4, clock_timestamp() + $5 * interval '1 second',
             $6, clock_timestamp() + $7 * interval '1 second')";
    let access = tokens.access.hash()?;
    let refresh = tokens.refresh.hash()?;
    let values = [
        session.0.into(),
        user.into(),
        device.into(),
        access.as_slice().into(),
        ACCESS_FOR.as_secs_f64().into(),
        refresh.as_slice().into(),
        REFRESH_FOR.as_secs_f64().into(),
    ];
    transaction.execute(sql, &values)?;
    Ok(Begun { tokens, ended })
}

/// Whom an access token is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    /// The user's number.
    pub user: i64,
    /// How much longer the token holds.
    pub holds_for: Duration,
}

/// The user that an access token is for.
///
/// # Errors
///
/// - [`AccountError::Refused`] if it does not hold, or not any more.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn user_of(connection: &mut Connection, access: &Token) -> Result<Access, AccountError> {
    if access.kind != Kind::Access {
        return Err(AccountError::Refused);
    }
    let hash = access.hash()?;
    let sql = "SELECT user_id,
             greatest(extract(epoch FROM access_until - clock_timestamp()), 0)::double precision
         FROM sessions
         WHERE id = $1 AND access_hash = $2 AND access_until > clock_timestamp()";
    let values = [access.session.0.into(), hash.as_slice().into()];
    connection
        .query_optional(sql, &values, |row| {
            Ok(Access {
                user: row.get(0)?,
                holds_for: Duration::try_from_secs_f64(row.get(1)?).unwrap_or_default(),
            })
        })?
        .ok_or(AccountError::Refused)
}

/// Whether a session goes on.
///
/// # Errors
///
/// If the database fails.
pub fn is_open(connection: &mut Connection, session: SessionId) -> Result<bool, AccountError> {
    let sql = "SELECT 1 FROM sessions WHERE id = $1 AND refresh_until > clock_timestamp()";
    Ok(!connection.query(sql, &[session.0.into()])?.is_empty())
}

/// Gives a session new tokens. The ones from before do not hold any more.
///
/// The answer may not arrive, so the client can ask again with the same token and the same
/// `attempt`, also at the same time: it gets the same tokens, until it refreshes with the new one.
/// They do not hold longer for it, so the access token may have run out by then, and the client
/// refreshes with the new one at once. With another attempt, a token that was used before ends the
/// session, as two have it. So a client saves the attempt before it asks, and forgets it only when it has
/// saved the new tokens.
///
/// # Errors
///
/// - [`AccountError::Refused`] if there is no such session, or not any more.
/// - [`AccountError::Reused`] if the token is not the session's present one.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn refresh(
    connection: &mut Connection,
    refresh: &Token,
    attempt: &Attempt,
) -> Result<Tokens, AccountError> {
    if refresh.kind != Kind::Refresh {
        return Err(AccountError::Refused);
    }
    let session = refresh.session;
    let used = refresh.hash()?;
    let tokens = Tokens {
        access: refresh.next(Kind::Access, attempt)?,
        refresh: refresh.next(Kind::Refresh, attempt)?,
    };
    let access = tokens.access.hash()?;
    let next = tokens.refresh.hash()?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let sql = "SELECT refresh_hash = $2, refresh_hash = $3, refresh_until > clock_timestamp()
         FROM sessions WHERE id = $1 FOR UPDATE";
    let values = [
        session.0.into(),
        used.as_slice().into(),
        next.as_slice().into(),
    ];
    let read = |row: Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    let found = transaction.query_optional(sql, &values, read)?;
    let (present, repeated, holds): (bool, bool, bool) = found.ok_or(AccountError::Refused)?;
    if !holds || !(present || repeated) {
        // Only someone who had a token of this session knows its number.
        transaction.execute("DELETE FROM sessions WHERE id = $1", &[session.0.into()])?;
        transaction.commit()?;
        return Err(if present || repeated {
            AccountError::Refused
        } else {
            AccountError::Reused(session)
        });
    }
    if present {
        let sql = "UPDATE sessions SET
                 access_hash = $2, access_until = clock_timestamp() + $3 * interval '1 second',
                 refresh_hash = $4, refresh_until = clock_timestamp() + $5 * interval '1 second'
             WHERE id = $1";
        let values = [
            session.0.into(),
            access.as_slice().into(),
            ACCESS_FOR.as_secs_f64().into(),
            next.as_slice().into(),
            REFRESH_FOR.as_secs_f64().into(),
        ];
        transaction.execute(sql, &values)?;
    }
    transaction.commit()?;
    Ok(tokens)
}

/// Ends a session, whose number comes from a token that [`user_of`] took. Whether it was still
/// there.
///
/// # Errors
///
/// If the database fails.
pub fn sign_out(connection: &mut Connection, session: SessionId) -> Result<bool, AccountError> {
    let sql = "DELETE FROM sessions WHERE id = $1";
    Ok(connection.execute(sql, &[session.0.into()])? > 0)
}
