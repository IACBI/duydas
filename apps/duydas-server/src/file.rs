//! Files in messages (ADR 0106): they are uploaded piece by piece, and are in the database like the
//! messages. Whoever may read a message may read its files, and nobody else.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use duydas_core::permissions::Permissions;
use duydas_core::{PIECE_BYTES, check_file_name, piece_bytes};
use duydas_postgres::{Connection, Error, Isolation, Param, Row, Transaction};
use duydas_proto::v1::{File, MessageCreated};

use crate::{ban, role};

/// The most files of one user that are in no message.
pub const MOST_WAITING: i64 = 20;
/// After so long an upload to which nothing came is over.
pub const UPLOAD_WITHIN: Duration = Duration::from_secs(24 * 60 * 60);
/// The same if not even its first piece came. It takes room that others may need.
const BEGIN_WITHIN: Duration = Duration::from_secs(60 * 60);
/// A file takes at least so much of the room, for its rows. Otherwise there could be empty ones
/// without an end.
const LEAST_ROOM: i64 = 4096;
/// So many pieces are deleted at once, which is 16 MiB. The database has other things to do.
const SWEEP: i64 = 64;

/// How much the server takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The longest file, or 0 for none at all.
    pub longest: u64,
    /// All files together.
    pub all: u64,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            longest: 25 << 20,
            all: 10 << 30,
        }
    }
}

/// Why a file was not taken or given.
#[derive(Debug)]
#[non_exhaustive]
pub enum FileError {
    /// It is not there, or not for this user.
    NotAllowed,
    /// No role of the user lets them send files.
    NoRole,
    /// The name, the number of a piece or its length makes no sense.
    Invalid,
    /// It is longer than the server takes.
    TooLong,
    /// The user has too many that are in no message.
    TooMany,
    /// All files together would be more than the server has room for.
    NoRoom,
    /// The database failed.
    Database(Error),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAllowed => f.write_str("not allowed, or there is no such file"),
            Self::NoRole => f.write_str("no role of the user allows this"),
            Self::Invalid => f.write_str("the name or the piece cannot be one"),
            Self::TooLong => f.write_str("the file is too long"),
            Self::TooMany => f.write_str("the user has too many files that are in no message"),
            Self::NoRoom => f.write_str("there is no room for the file"),
            Self::Database(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<Error> for FileError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// An upload that has begun: the file's number, and how many of its pieces are there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Upload {
    pub file: i64,
    pub pieces: i64,
}

/// Begins to upload a file, or says how far the upload with this `upload_id` is. That does not make
/// it last longer: only its pieces do. It is said of a file in a message too, as whoever sent that
/// may not have heard of it.
///
/// # Errors
///
/// - [`FileError::NoRole`] if no role lets the user send files, they are in no channel, or the server
///   takes none.
/// - [`FileError::Invalid`] if the name cannot be one, or the upload is of a file with another
///   length.
/// - [`FileError::TooLong`], [`FileError::TooMany`] and [`FileError::NoRoom`] if it does not fit.
/// - [`FileError::Database`] if the database fails.
pub fn begin(
    connection: &mut Connection,
    user: i64,
    upload_id: [u8; 16],
    name: &str,
    bytes: u64,
    room: Room,
) -> Result<Upload, FileError> {
    check_file_name(name).map_err(|_| FileError::Invalid)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Whoever is just being taken out of everything begins nothing that would stay behind. And if the
    // same upload comes twice, the second one finds the first.
    ban::lock(&mut transaction, user)?;
    may_send(&mut transaction, user)?;
    if room.longest == 0 {
        return Err(FileError::NoRole);
    }
    if bytes > room.longest {
        return Err(FileError::TooLong);
    }
    let length = i64::try_from(bytes).map_err(|_| FileError::TooLong)?;
    if let Some(upload) = before(&mut transaction, user, upload_id, length)? {
        return Ok(upload);
    }
    // One of these at a time, so that several together are not more than there is room for.
    let sql = "SELECT taken FROM file_room FOR UPDATE";
    let taken: Option<i64> = transaction.query_optional(sql, &[], |row| row.get(0))?;
    let taken = taken.ok_or(Error::Count)?;
    let sql = "SELECT count(*) FROM files WHERE user_id = $1 AND message IS NULL AND NOT is_gone";
    let waiting: Option<i64> = transaction.query_optional(sql, &[user.into()], |row| row.get(0))?;
    if waiting.ok_or(Error::Count)? >= MOST_WAITING {
        return Err(FileError::TooMany);
    }
    let needs = length.max(LEAST_ROOM);
    let taken = taken.checked_add(needs).ok_or(FileError::NoRoom)?;
    if taken.cast_unsigned() > room.all {
        return Err(FileError::NoRoom);
    }
    let sql = "UPDATE file_room SET taken = $1";
    transaction.execute(sql, &[taken.into()])?;
    let sql = "INSERT INTO files (user_id, upload_id, name, bytes, room, changed_at)
         VALUES ($1, $2, $3, $4, $5, clock_timestamp()) RETURNING id";
    let values = [
        user.into(),
        upload_id.into(),
        name.into(),
        length.into(),
        needs.into(),
    ];
    let file: Option<i64> = transaction.query_optional(sql, &values, |row| row.get(0))?;
    let file = file.ok_or(Error::Count)?;
    transaction.commit()?;
    Ok(Upload { file, pieces: 0 })
}

/// Whether the user may send files, which is nothing for someone who is in no channel.
fn may_send(transaction: &mut Transaction<'_>, user: i64) -> Result<(), FileError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM channel_members WHERE user_id = $1)";
    let is_member = transaction.query_optional(sql, &[user.into()], |row| row.get(0))?;
    let needed = Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
    let is_allowed = role::of_user(transaction, user)?.allows(needed);
    if is_allowed && is_member == Some(true) {
        Ok(())
    } else {
        Err(FileError::NoRole)
    }
}

/// The upload with this `upload_id`, if it has begun.
fn before(
    transaction: &mut Transaction<'_>,
    user: i64,
    upload_id: [u8; 16],
    length: i64,
) -> Result<Option<Upload>, FileError> {
    let sql = "SELECT id, pieces, bytes FROM files
         WHERE user_id = $1 AND upload_id = $2";
    let before = transaction.query_optional(sql, &[user.into(), upload_id.into()], |row| {
        let upload = Upload {
            file: row.get(0)?,
            pieces: row.get(1)?,
        };
        Ok((upload, row.get::<i64>(2)?))
    })?;
    match before {
        Some((_, before)) if before != length => Err(FileError::Invalid),
        before => Ok(before.map(|(upload, _)| upload)),
    }
}

/// Takes the next piece of an upload. One that is there already is not looked at.
///
/// # Errors
///
/// - [`FileError::NotAllowed`] if it is not an upload of this user that goes on.
/// - [`FileError::Invalid`] if the piece before it is missing, or its length is another than it has
///   to be.
/// - [`FileError::Database`] if the database fails.
pub fn add_piece(
    connection: &mut Connection,
    user: i64,
    file: i64,
    number: i64,
    content: &[u8],
) -> Result<(), FileError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Otherwise one who may not any more could keep the room for long, a piece at a time.
    may_send(&mut transaction, user)?;
    let sql = "SELECT bytes, pieces FROM files
         WHERE id = $1 AND user_id = $2 AND message IS NULL AND NOT is_gone
         FOR NO KEY UPDATE";
    let there = transaction.query_optional(sql, &[file.into(), user.into()], |row| {
        Ok((row.get::<i64>(0)?, row.get::<i64>(1)?))
    })?;
    let (bytes, pieces) = there.ok_or(FileError::NotAllowed)?;
    if (0..pieces).contains(&number) {
        return Ok(());
    }
    let length = piece_bytes(bytes.cast_unsigned(), number.cast_unsigned());
    if number != pieces || length != Some(content.len() as u64) {
        return Err(FileError::Invalid);
    }
    let sql = "INSERT INTO file_pieces (file_id, number, content) VALUES ($1, $2, $3)";
    transaction.execute(sql, &[file.into(), number.into(), content.into()])?;
    let sql = "UPDATE files SET pieces = pieces + 1, changed_at = clock_timestamp() WHERE id = $1";
    transaction.execute(sql, &[file.into()])?;
    transaction.commit()?;
    Ok(())
}

/// Ends an upload that the user does not want any more, or a file of theirs that is in no message.
///
/// # Errors
///
/// - [`FileError::NotAllowed`] if there is no such one of this user.
/// - [`FileError::Database`] if the database fails.
pub fn give_up(connection: &mut Connection, user: i64, file: i64) -> Result<(), FileError> {
    let sql = "UPDATE files SET is_gone = true, name = '', upload_id = gen_random_uuid()
         WHERE id = $1 AND user_id = $2 AND message IS NULL AND NOT is_gone";
    if connection.execute(sql, &[file.into(), user.into()])? == 0 {
        return Err(FileError::NotAllowed);
    }
    Ok(())
}

/// Ends all uploads of someone who is taken out of everything.
pub(crate) fn give_up_all(transaction: &mut Transaction<'_>, user: i64) -> Result<(), Error> {
    // In the order of `lock`, for the same reason.
    let sql = "WITH waiting AS MATERIALIZED (
             SELECT id FROM files WHERE user_id = $1 AND message IS NULL AND NOT is_gone
             ORDER BY id FOR UPDATE
         )
         UPDATE files SET is_gone = true, name = '', upload_id = gen_random_uuid()
         WHERE id IN (SELECT id FROM waiting)";
    transaction.execute(sql, &[user.into()])?;
    Ok(())
}

/// Ends all uploads, as after a restored backup: they went on since it was made, and it need not
/// have their pieces. Files whose content it does not have take no room any more.
pub(crate) fn begin_anew(transaction: &mut Transaction<'_>) -> Result<(), Error> {
    for sql in [
        "UPDATE files SET is_gone = true, name = '', upload_id = gen_random_uuid()
         WHERE message IS NULL AND NOT is_gone",
        "UPDATE files SET room = 0 WHERE bytes > 0 AND NOT EXISTS (
             SELECT 1 FROM file_pieces WHERE file_id = files.id AND number = 0
         )",
        "INSERT INTO file_room (taken) SELECT coalesce(sum(room), 0) FROM files
         ON CONFLICT (single) DO UPDATE SET taken = excluded.taken",
    ] {
        transaction.execute(sql, &[])?;
    }
    Ok(())
}

/// A piece of a file: for whoever may read the message that it is in, and before that for its
/// author.
///
/// # Errors
///
/// - [`FileError::NotAllowed`] if it is not for this user, or there is none.
/// - [`FileError::Database`] if the database fails.
pub fn piece(
    connection: &mut Connection,
    user: i64,
    file: i64,
    number: i64,
) -> Result<Vec<u8>, FileError> {
    let sql = "SELECT content FROM file_pieces WHERE file_id = $1 AND number = $2 AND EXISTS (
             SELECT 1 FROM files
             WHERE id = $1 AND NOT is_gone AND CASE
                 WHEN message IS NULL THEN user_id = $3
                 ELSE EXISTS (
                     SELECT 1 FROM channel_members
                     WHERE channel_members.channel_id = files.channel_id
                         AND channel_members.user_id = $3
                 )
             END
         )";
    let values = [file.into(), number.into(), user.into()];
    let piece = connection.query_optional(sql, &values, |row| row.get(0))?;
    piece.ok_or(FileError::NotAllowed)
}

/// These files, in this order, if they are the user's, are there as a whole and in no message. They
/// stay so until the end of the transaction.
pub(crate) fn lock(
    transaction: &mut Transaction<'_>,
    user: i64,
    files: &[i64],
) -> Result<Option<Vec<File>>, Error> {
    // The order is the same for all who do this, so that none waits for another in a circle.
    let sql = "SELECT id, name, bytes FROM files
         WHERE id = ANY ($1) AND user_id = $2 AND message IS NULL AND NOT is_gone
             AND pieces = (bytes + $3 - 1) / $3
         ORDER BY id FOR UPDATE";
    let values = [
        Param::from(files),
        user.into(),
        PIECE_BYTES.cast_signed().into(),
    ];
    let rows = transaction.query(sql, &values)?;
    let there = rows
        .iter()
        .map(|row| file(&row, 0).map(|file| (file.id, file)));
    let mut there: HashMap<u64, File> = there.collect::<Result<_, Error>>()?;
    // One that is named twice is missing the second time.
    let files = files.iter().map(|id| there.remove(&id.cast_unsigned()));
    Ok(files.collect())
}

/// Puts files that are locked into a message.
pub(crate) fn attach(
    transaction: &mut Transaction<'_>,
    files: &[i64],
    (channel, message): (i64, i64),
) -> Result<(), Error> {
    let sql = "UPDATE files SET channel_id = $2, message = $3, place = array_position($1, id)
         WHERE id = ANY ($1)";
    let values = [Param::from(files), channel.into(), message.into()];
    transaction.execute(sql, &values)?;
    Ok(())
}

/// Takes the files out of a message that is deleted. Nobody gets them from then on. Their pieces
/// go later, as that can take a while.
pub(crate) fn detach(
    transaction: &mut Transaction<'_>,
    (channel, message): (i64, i64),
) -> Result<(), Error> {
    let sql = "UPDATE files SET channel_id = NULL, message = NULL, place = NULL, is_gone = true,
             name = '', upload_id = gen_random_uuid()
         WHERE channel_id = $1 AND message = $2";
    transaction.execute(sql, &[channel.into(), message.into()])?;
    Ok(())
}

fn file(row: &Row<'_>, at: usize) -> Result<File, Error> {
    Ok(File {
        id: row.get::<i64>(at)?.cast_unsigned(),
        name: row.get(at + 1)?,
        bytes: row.get::<i64>(at + 2)?.cast_unsigned(),
    })
}

/// Puts into messages of a channel which files they have.
pub(crate) fn add_to<'a>(
    connection: &mut Connection,
    messages: impl Iterator<Item = ((i64, i64), &'a mut MessageCreated)>,
) -> Result<(), Error> {
    let mut messages: HashMap<(i64, i64), &mut MessageCreated> = messages.collect();
    if messages.is_empty() {
        return Ok(());
    }
    let (channels, numbers): (Vec<i64>, Vec<i64>) = messages.keys().copied().unzip();
    let sql = "SELECT f.channel_id, f.message, f.id, f.name, f.bytes
         FROM unnest($1::bigint[], $2::bigint[]) AS m (channel_id, sequence)
         JOIN files AS f ON f.channel_id = m.channel_id AND f.message = m.sequence
         ORDER BY f.place";
    let values = [Param::from(&channels[..]), Param::from(&numbers[..])];
    let rows = connection.query(sql, &values)?;
    for row in rows.iter() {
        if let Some(message) = messages.get_mut(&(row.get(0)?, row.get(1)?)) {
            message.files.push(file(&row, 2)?);
        }
    }
    Ok(())
}

/// Ends the uploads to which nothing came for so long, or that are longer than the server takes by
/// now, and deletes some of what nobody gets any more. Says whether there may be more of it.
///
/// # Errors
///
/// If the database fails.
pub fn sweep(connection: &mut Connection, within: Duration, longest: u64) -> Result<bool, Error> {
    // One that is on its way into a message right now is left alone.
    let sql = "WITH old AS MATERIALIZED (
             SELECT id FROM files
             WHERE message IS NULL AND NOT is_gone AND (
                 $3::bigint = 0 OR bytes > $3::bigint
                 OR changed_at < clock_timestamp() - interval '1 second' * CASE
                     WHEN pieces = 0 AND bytes > 0 THEN least($1::float8, $2::float8)
                     ELSE $1::float8
                 END
             )
             ORDER BY id FOR UPDATE SKIP LOCKED
         )
         UPDATE files SET is_gone = true, name = '', upload_id = gen_random_uuid()
         WHERE id IN (SELECT id FROM old)";
    let values = [
        within.as_secs_f64().into(),
        BEGIN_WITHIN.as_secs_f64().into(),
        i64::try_from(longest).unwrap_or(i64::MAX).into(),
    ];
    connection.execute(sql, &values)?;
    let sql = "DELETE FROM file_pieces WHERE (file_id, number) IN (
             SELECT file_id, number FROM file_pieces JOIN files ON files.id = file_id
             WHERE is_gone LIMIT $1
         )";
    let pieces = connection.execute(sql, &[SWEEP.into()])?;
    let sql = "WITH gone AS (
             DELETE FROM files WHERE is_gone AND NOT EXISTS (
                 SELECT 1 FROM file_pieces WHERE file_id = files.id
             ) RETURNING room
         )
         UPDATE file_room SET taken = taken - (SELECT sum(room) FROM gone)
         WHERE EXISTS (SELECT 1 FROM gone)";
    connection.execute(sql, &[])?;
    Ok(pieces == SWEEP.cast_unsigned())
}
