//! What the server keeps in the database: channels, who is in them, their messages and their
//! event logs (ADR 0067).
//!
//! Each function does one thing as a whole or not at all, on a connection that a job of the
//! [`Pool`](duydas_postgres::Pool) got.
//!
//! Those that act for a user look themselves whether the user may. A channel that is not there
//! and one that the user is not in give the same answer.

use std::collections::HashMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use duydas_core::permissions::Permissions;
use duydas_core::{ChannelNameError, ContentError, Emoji, check_channel_name, check_content};
use duydas_postgres::{Connection, Error, Isolation, Migration, Param, Row, Rows, Transaction};
use duydas_proto::requests::Reaction;
use duydas_proto::v1::{Event, EventKind, File, MessageCreated, MessageDeleted, ReactionChanged};

use crate::ban;
use crate::file;
use crate::gateway::Voice;
use crate::record::{self, What};
use crate::role;
use crate::search;

/// The server's tables, for [`migrate`](duydas_postgres::migrate).
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        name: "channels, their members, messages and events",
        sql: include_str!("store/001_channels.sql"),
    },
    Migration {
        name: "accounts and sessions",
        sql: include_str!("store/002_accounts.sql"),
    },
    Migration {
        name: "users whose access was changed",
        sql: include_str!("store/003_changed_users.sql"),
    },
    Migration {
        name: "the name of the logs",
        sql: include_str!("store/004_logs.sql"),
    },
    Migration {
        name: "invites",
        sql: include_str!("store/005_invites.sql"),
    },
    Migration {
        name: "roles",
        sql: include_str!("store/006_roles.sql"),
    },
    Migration {
        name: "who made an invite or a channel",
        sql: include_str!("store/007_makers.sql"),
    },
    Migration {
        name: "deleted messages",
        sql: include_str!("store/008_deletions.sql"),
    },
    Migration {
        name: "bans and the record of moderation",
        sql: include_str!("store/009_moderation.sql"),
    },
    Migration {
        name: "authenticators",
        sql: include_str!("store/010_authenticators.sql"),
    },
    Migration {
        name: "replies",
        sql: include_str!("store/011_replies.sql"),
    },
    Migration {
        name: "reactions",
        sql: include_str!("store/012_reactions.sql"),
    },
    Migration {
        name: "files",
        sql: include_str!("store/013_files.sql"),
    },
    Migration {
        name: "words of messages",
        sql: include_str!("store/014_words.sql"),
    },
    Migration {
        name: "calls",
        sql: include_str!("store/015_calls.sql"),
    },
];

/// The name of the server's event logs. Positions in them mean something only together with it.
pub type LogId = [u8; 16];

/// The kinds of events in the log. The numbers are in the database and never change.
const MESSAGE_CREATED: i16 = 1;
const MESSAGE_DELETED: i16 = 2;
const REACTION_CHANGED: i16 = 3;

/// What [`events`] reads of the event `e`, its message `m` and its reaction `r`.
macro_rules! event_columns {
    () => {
        "e.sequence, e.kind, m.author_id, m.created_at, m.content, m.send_id,
             (SELECT name FROM users WHERE id = m.author_id), m.reply_to,
             CASE WHEN e.kind = 2 THEN (
                 SELECT message FROM deletions
                 WHERE channel_id = e.channel_id AND sequence = e.sequence
             ) END,
             r.message, r.emoji, r.user_id, r.has"
    };
}

/// The reaction `r` that the event `e` is about, and whether it is there now.
macro_rules! join_reaction {
    () => {
        "LEFT JOIN LATERAL (
             SELECT i.message, i.emoji, i.user_id, EXISTS (
                 SELECT 1 FROM reactions
                 WHERE channel_id = i.channel_id AND message = i.message AND emoji = i.emoji
                     AND user_id = i.user_id
             ) AS has
             FROM reaction_events AS i
             WHERE e.kind = 3 AND i.channel_id = e.channel_id AND i.sequence = e.sequence
             LIMIT 1
         ) AS r ON true "
    };
}

/// The most events or messages that are read at once. More would make a large answer of long
/// messages, and the database would rather read a whole channel than look for each.
pub const LONGEST_PAGE: u32 = 200;

/// Why something was not done.
#[derive(Debug)]
#[non_exhaustive]
pub enum StoreError {
    /// The user may not do this, or there is no such thing.
    NotAllowed,
    /// The user is in the channel, but has no role that lets them do this.
    NoRole,
    /// The user is banned, and is in no channel until they are let back.
    Banned,
    /// The message cannot be one.
    Content(ContentError),
    /// There never was a message with the number that this one answers.
    NothingToAnswer,
    /// Not all of the files are the author's, there as a whole, and in no message.
    NoFile,
    /// The channel's name cannot be one.
    ChannelName(ChannelNameError),
    /// The database did not do it, or the connection broke. If it broke while a change was being
    /// committed, nobody knows whether the change was made.
    Database(Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAllowed => f.write_str("not allowed, or there is no such thing"),
            Self::NoRole => f.write_str("no role of the user allows this"),
            Self::Banned => f.write_str("the user is banned"),
            Self::NothingToAnswer => f.write_str("there is no such message to answer"),
            Self::NoFile => f.write_str("a file is not there, or in a message already"),
            Self::Content(error) => error.fmt(f),
            Self::ChannelName(error) => error.fmt(f),
            Self::Database(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotAllowed
            | Self::NoRole
            | Self::Banned
            | Self::NothingToAnswer
            | Self::NoFile => None,
            Self::Content(error) => Some(error),
            Self::ChannelName(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

impl From<Error> for StoreError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// A message that is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub channel: i64,
    pub sequence: i64,
    pub created_at_ms: u64,
    /// Whether this call wrote it. If not, an earlier one did, with the same `send_id`.
    pub new: bool,
    /// What the author is called now.
    pub author_name: String,
}

/// A message to be written.
#[derive(Clone, Copy)]
pub struct Draft<'a> {
    pub author: i64,
    pub channel: i64,
    pub send_id: [u8; 16],
    pub content: &'a str,
    /// The message of the same channel that this one answers. That may be deleted by now.
    pub reply_to: Option<i64>,
    /// What the author uploaded for it. With files the content may be empty.
    pub files: &'a [i64],
}

impl fmt::Debug for Draft<'_> {
    /// Without what people write.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("author", &self.author)
            .field("channel", &self.channel)
            .field("content", &format_args!("{} bytes", self.content.len()))
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

/// Writes a message and its entry in the channel's log, and gives it the channel's next number.
///
/// For each author and `send_id` there is one message. If there is one already, this gives that
/// one, whatever channel, content and `longest` this call names, and even if the author has left
/// the channel since.
///
/// # Errors
///
/// - [`StoreError::Content`] if `content` cannot be a message of at most `longest` bytes.
/// - [`StoreError::NotAllowed`] if the author is not in the channel.
/// - [`StoreError::NoRole`] if no role lets the author write.
/// - [`StoreError::Database`] if the database fails.
pub fn send_message(
    connection: &mut Connection,
    author: i64,
    channel: i64,
    send_id: [u8; 16],
    content: &str,
    longest: usize,
) -> Result<Sent, StoreError> {
    let draft = Draft {
        author,
        channel,
        send_id,
        content,
        reply_to: None,
        files: &[],
    };
    send(connection, draft, longest).map(|(sent, _)| sent)
}

/// Like [`send_message`], for one that can answer another one and have files. This gives those too,
/// if it wrote the message.
///
/// # Errors
///
/// - Those of [`send_message`]. If there are files, [`StoreError::NoRole`] also if no role lets the
///   author send any.
/// - [`StoreError::NothingToAnswer`] if there never was the message that this one answers.
/// - [`StoreError::NoFile`] if one of the files cannot be in it.
pub fn send(
    connection: &mut Connection,
    draft: Draft<'_>,
    longest: usize,
) -> Result<(Sent, Vec<File>), StoreError> {
    let Draft {
        author,
        channel,
        send_id,
        content,
        reply_to,
        files,
    } = draft;
    loop {
        // It is undone wherever this returns without a commit.
        let mut transaction = connection.begin(Isolation::ReadCommitted)?;
        if let Some(sent) = sent_before(&mut transaction, author, send_id)? {
            return Ok((sent, Vec::new()));
        }
        match check_content(content, longest) {
            Err(ContentError::Empty) if !files.is_empty() => {}
            checked => checked.map_err(StoreError::Content)?,
        }
        // Whoever takes the author out of the channel waits until this is done, or this waits and
        // then finds nothing. Of several connections of one author, only one at a time gets this
        // lock. With one that they can share (FOR SHARE), they could keep the other out for ever.
        let member = "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2
             FOR NO KEY UPDATE";
        let is_member = !transaction
            .query(member, &[channel.into(), author.into()])?
            .is_empty();
        let needed = if files.is_empty() {
            Permissions::SEND_MESSAGES
        } else {
            Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES
        };
        let refused = if !is_member {
            Some(StoreError::NotAllowed)
        } else if !role::of_user(&mut transaction, author)?.allows(needed) {
            Some(StoreError::NoRole)
        } else {
            None
        };
        if let Some(refused) = refused {
            // It may have been written by another connection, and the author taken out or their
            // role taken, since this looked.
            let sent = sent_before(&mut transaction, author, send_id)?.ok_or(refused)?;
            return Ok((sent, Vec::new()));
        }
        // Rows of messages never go, so it is still there when this one is written.
        let answered = "SELECT 1 FROM messages WHERE channel_id = $1 AND sequence = $2";
        if let Some(message) = reply_to
            && transaction
                .query(answered, &[channel.into(), message.into()])?
                .is_empty()
        {
            // As above, another connection may have written it.
            let sent = sent_before(&mut transaction, author, send_id)?
                .ok_or(StoreError::NothingToAnswer)?;
            return Ok((sent, Vec::new()));
        }
        let there = if files.is_empty() {
            Some(Vec::new())
        } else {
            file::lock(&mut transaction, author, files)?
        };
        let Some(there) = there else {
            // If another connection wrote it, the files are in it.
            let sent = sent_before(&mut transaction, author, send_id)?;
            return Ok((sent.ok_or(StoreError::NoFile)?, Vec::new()));
        };
        let names = there.iter().map(|file| &*file.name);
        let words = search::vector(channel, std::iter::once(content).chain(names));
        // The channel's row stays locked until the end, so the next number is given out only once
        // this one is there for all to see, and is given out again if this fails. It is one
        // statement, as others wait for the lock. The time is not `now()`, which is when the
        // transaction began, perhaps before the message that this one waited for.
        let write = "WITH next AS (
                 UPDATE channels SET last_sequence = last_sequence + 1 WHERE id = $1
                 RETURNING last_sequence
             ), event AS (
                 INSERT INTO events (channel_id, sequence, kind)
                 SELECT $1, last_sequence, $2 FROM next
             )
             INSERT INTO messages
                 (channel_id, sequence, author_id, send_id, created_at, content, reply_to, words)
             SELECT $1, last_sequence, $3, $4, clock_timestamp(), $5, $6, $7::text::tsvector
             FROM next
             ON CONFLICT (author_id, send_id) DO NOTHING
             RETURNING sequence, created_at, (SELECT name FROM users WHERE id = $3)";
        let values = [
            channel.into(),
            MESSAGE_CREATED.into(),
            author.into(),
            send_id.into(),
            content.into(),
            reply_to.into(),
            (&words).into(),
        ];
        let written = transaction.query_optional(write, &values, |row| {
            Ok(Sent {
                channel,
                sequence: row.get(0)?,
                created_at_ms: milliseconds(row.get(1)?),
                new: true,
                author_name: row.get(2)?,
            })
        })?;
        if let Some(sent) = written {
            if !files.is_empty() {
                file::attach(&mut transaction, files, (channel, sent.sequence))?;
            }
            transaction.commit()?;
            return Ok((sent, there));
        }
        // Another connection wrote it since this looked, and it is there now.
    }
}

fn sent_before(
    transaction: &mut Transaction<'_>,
    author: i64,
    send_id: [u8; 16],
) -> Result<Option<Sent>, Error> {
    transaction.query_optional(
        "SELECT channel_id, sequence, created_at, (SELECT name FROM users WHERE id = $1)
         FROM messages WHERE author_id = $1 AND send_id = $2",
        &[author.into(), send_id.into()],
        |row| {
            Ok(Sent {
                channel: row.get(0)?,
                sequence: row.get(1)?,
                created_at_ms: milliseconds(row.get(2)?),
                new: false,
                author_name: row.get(3)?,
            })
        },
    )
}

/// The channels that `user` is in, by their number, with the last sequence of each.
///
/// # Errors
///
/// If the database fails.
pub fn channels(connection: &mut Connection, user: i64) -> Result<Vec<(i64, i64)>, StoreError> {
    let rows = connection.query(
        "SELECT id, last_sequence FROM channels
         JOIN channel_members ON channel_id = id WHERE user_id = $1 ORDER BY id",
        &[user.into()],
    )?;
    let channels: Result<_, Error> = rows
        .iter()
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .collect();
    Ok(channels?)
}

/// What users may do in the calls of channels. Each is asked for with a number, the user and the
/// channel. Those who may not join are left out.
pub(crate) fn who_may_join(
    connection: &mut Connection,
    places: &[(u64, i64, i64)],
) -> Result<HashMap<u64, Voice>, Error> {
    let sql = concat!(
        "SELECT p.number, u.name, (",
        role::permissions_of!("p.user_id"),
        ") FROM unnest($1::bigint[], $2::bigint[], $3::bigint[]) AS p (number, user_id, channel_id)
         JOIN channel_members AS m ON m.user_id = p.user_id AND m.channel_id = p.channel_id
         JOIN users AS u ON u.id = p.user_id"
    );
    let numbers: Vec<i64> = places.iter().map(|it| it.0.cast_signed()).collect();
    let users: Vec<i64> = places.iter().map(|it| it.1).collect();
    let channels: Vec<i64> = places.iter().map(|it| it.2).collect();
    let values = [
        Param::from(&numbers[..]),
        Param::from(&users[..]),
        Param::from(&channels[..]),
    ];
    let mut may = HashMap::new();
    for row in connection.query(sql, &values)?.iter() {
        let permissions = role::of_bits(row.get(2)?);
        if permissions.contains(Permissions::CONNECT) {
            let voice = Voice {
                name: row.get(1)?,
                may_speak: permissions.contains(Permissions::SPEAK),
            };
            may.insert(row.get::<i64>(0)?.cast_unsigned(), voice);
        }
    }
    Ok(may)
}

/// The channels that `user` is in, by their number, with the name of each.
///
/// # Errors
///
/// If the database fails.
pub fn channel_names(
    connection: &mut Connection,
    user: i64,
) -> Result<Vec<(i64, String)>, StoreError> {
    let rows = connection.query(
        "SELECT id, name FROM channels
         JOIN channel_members ON channel_id = id WHERE user_id = $1 ORDER BY id",
        &[user.into()],
    )?;
    let channels: Result<_, Error> = rows
        .iter()
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .collect();
    Ok(channels?)
}

/// Up to `most` events of a channel after `after`, the oldest first. `most` is taken as at least 1
/// and at most [`LONGEST_PAGE`].
///
/// # Errors
///
/// - [`StoreError::NotAllowed`] if `user` is not in the channel.
/// - [`StoreError::Database`] if the database fails.
pub fn events_after(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    after: i64,
    most: u32,
) -> Result<Vec<Event>, StoreError> {
    // The log has no gaps, so where the page ends is known. With a limit alone, or with a plain
    // join, the database may read the rest of the channel, which gives the same answer.
    let after = after.max(0);
    let end = after.saturating_add(i64::from(most.clamp(1, LONGEST_PAGE)));
    // A member gets at least one row, without an event if there is none.
    let rows = connection.query(
        concat!(
            "SELECT ",
            event_columns!(),
            "
         FROM channel_members AS c
         LEFT JOIN events AS e
             ON e.channel_id = c.channel_id AND e.sequence > $3 AND e.sequence <= $4
         LEFT JOIN LATERAL (
             SELECT * FROM messages
             WHERE channel_id = c.channel_id AND sequence = e.sequence AND content IS NOT NULL
             LIMIT 1
         ) AS m ON true ",
            join_reaction!(),
            "WHERE c.channel_id = $1 AND c.user_id = $2 ORDER BY e.sequence"
        ),
        &[channel.into(), user.into(), after.into(), end.into()],
    )?;
    if rows.is_empty() {
        return Err(StoreError::NotAllowed);
    }
    let mut events = events(channel, &rows)?;
    drop(rows);
    count_reactions(connection, channel, (after, end), &mut events)?;
    add_files(connection, channel, &mut events)?;
    Ok(events)
}

/// The last number of a channel, and what comes after `after`, if that is there. It is for the
/// server itself, which passes the events on to those who may read them. `None` if there is no
/// such channel.
///
/// It waits for those who are writing to the channel. One of them may be a connection that broke
/// during its commit, which can still go through.
///
/// # Errors
///
/// If the database fails.
pub(crate) fn log_after(
    connection: &mut Connection,
    channel: i64,
    after: Option<i64>,
    most: u32,
) -> Result<Option<(i64, Vec<Event>)>, StoreError> {
    // A writer changes this row, and so keeps this lock out until its end.
    let last = "SELECT last_sequence FROM channels WHERE id = $1 FOR SHARE";
    let last: Option<i64> = connection.query_optional(last, &[channel.into()], |row| row.get(0))?;
    let Some(last) = last else {
        return Ok(None);
    };
    let Some(after) = after else {
        return Ok(Some((last, Vec::new())));
    };
    let end = after.saturating_add(i64::from(most.clamp(1, LONGEST_PAGE)));
    let rows = connection.query(
        concat!(
            "SELECT ",
            event_columns!(),
            "
         FROM events AS e
         LEFT JOIN LATERAL (
             SELECT * FROM messages
             WHERE channel_id = e.channel_id AND sequence = e.sequence AND content IS NOT NULL
             LIMIT 1
         ) AS m ON true ",
            join_reaction!(),
            "WHERE e.channel_id = $1 AND e.sequence > $2 AND e.sequence <= $3
             ORDER BY e.sequence"
        ),
        &[channel.into(), after.into(), end.into()],
    )?;
    let mut events = events(channel, &rows)?;
    drop(rows);
    count_reactions(connection, channel, (after, end), &mut events)?;
    add_files(connection, channel, &mut events)?;
    Ok(Some((last, events)))
}

fn add_files(
    connection: &mut Connection,
    channel: i64,
    events: &mut [Event],
) -> Result<(), StoreError> {
    let created = events.iter_mut().filter_map(|event| match &mut event.kind {
        Some(EventKind::MessageCreated(message)) => {
            Some(((channel, event.sequence.cast_signed()), message))
        }
        _ => None,
    });
    Ok(file::add_to(connection, created)?)
}

fn events(channel: i64, rows: &Rows) -> Result<Vec<Event>, StoreError> {
    let mut events = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        let Some(sequence) = row.get::<Option<i64>>(0)? else {
            break;
        };
        let there = row.get::<Option<i64>>(2)?.is_some();
        let kind = match row.get::<i16>(1)? {
            MESSAGE_CREATED if there => Some(EventKind::MessageCreated(message(&row, 2)?)),
            MESSAGE_CREATED => Some(deleted(sequence)),
            MESSAGE_DELETED => row.get::<Option<i64>>(8)?.map(deleted),
            REACTION_CHANGED if row.get::<Option<i64>>(9)?.is_some() => {
                Some(EventKind::ReactionChanged(ReactionChanged {
                    sequence: row.get::<i64>(9)?.cast_unsigned(),
                    emoji: row.get(10)?,
                    // `count_reactions` knows.
                    count: 0,
                    user_id: row.get::<i64>(11)?.cast_unsigned(),
                    added: row.get(12)?,
                }))
            }
            // One that a newer server wrote goes out as one that the client does not know. It must
            // not keep the client from those after it.
            _ => None,
        };
        events.push(Event {
            channel_id: channel as u64,
            sequence: sequence as u64,
            kind,
        });
    }
    Ok(events)
}

fn deleted(message: i64) -> EventKind {
    EventKind::MessageDeleted(MessageDeleted {
        sequence: message.cast_unsigned(),
    })
}

/// What everyone in the channel hears of a deleted message.
pub(crate) fn deletion(channel: i64, sequence: i64, message: i64) -> Event {
    Event {
        channel_id: channel.cast_unsigned(),
        sequence: sequence.cast_unsigned(),
        kind: Some(deleted(message)),
    }
}

/// Takes the text of a message away and writes that to the channel's log. This gives the number of
/// that event, or `None` if the message is not there or was deleted already. Who may do this is not
/// looked at here.
pub(crate) fn delete_message(
    transaction: &mut Transaction<'_>,
    by: i64,
    channel: i64,
    message: i64,
) -> Result<Option<i64>, Error> {
    // Whoever asks for it again and again does not hold up those who write.
    let there = "SELECT 1 FROM messages
         WHERE channel_id = $1 AND sequence = $2 AND content IS NOT NULL";
    if transaction
        .query(there, &[channel.into(), message.into()])?
        .is_empty()
    {
        return Ok(None);
    }
    // As for a message, the channel's row is locked first, and until the end. Someone who sends the
    // message once more has that one, and waits for the message's.
    let lock = "SELECT 1 FROM channels WHERE id = $1 FOR NO KEY UPDATE";
    transaction.query(lock, &[channel.into()])?;
    let sql = "UPDATE messages
         SET content = NULL, reply_to = NULL, words = NULL, deleted_at = clock_timestamp(), deleted_by = $3
         WHERE channel_id = $1 AND sequence = $2 AND content IS NOT NULL";
    if transaction.execute(sql, &[channel.into(), message.into(), by.into()])? == 0 {
        return Ok(None);
    }
    let sql = "DELETE FROM reactions WHERE channel_id = $1 AND message = $2";
    transaction.execute(sql, &[channel.into(), message.into()])?;
    file::detach(transaction, (channel, message))?;
    let sql = "WITH next AS (
             UPDATE channels SET last_sequence = last_sequence + 1 WHERE id = $1
             RETURNING last_sequence
         ), event AS (
             INSERT INTO events (channel_id, sequence, kind)
             SELECT $1, last_sequence, $2 FROM next
         )
         INSERT INTO deletions (channel_id, sequence, message)
         SELECT $1, last_sequence, $3 FROM next RETURNING sequence";
    let values = [channel.into(), MESSAGE_DELETED.into(), message.into()];
    let sequence = transaction.query_optional(sql, &values, |row| row.get(0))?;
    Ok(Some(sequence.ok_or(Error::Count)?))
}

/// Puts into the events after one number up to another how many reactions there are now. Each kind is
/// counted once, however many of the events are about it: many people may have put the same emoji
/// under the same message.
fn count_reactions(
    connection: &mut Connection,
    channel: i64,
    (after, end): (i64, i64),
    events: &mut [Event],
) -> Result<(), StoreError> {
    let changed = events.iter_mut().filter_map(|event| match &mut event.kind {
        Some(EventKind::ReactionChanged(changed)) => Some(changed),
        _ => None,
    });
    let mut changed = changed.peekable();
    if changed.peek().is_none() {
        return Ok(());
    }
    let sql = "SELECT i.message, i.emoji, (
             SELECT count(*) FROM reactions
             WHERE channel_id = $1 AND message = i.message AND emoji = i.emoji
         ) FROM (
             SELECT DISTINCT message, emoji FROM reaction_events
             WHERE channel_id = $1 AND sequence > $2 AND sequence <= $3
         ) AS i";
    let rows = connection.query(sql, &[channel.into(), after.into(), end.into()])?;
    let count = |row: Row<'_>| {
        let message = row.get::<i64>(0)?.cast_unsigned();
        Ok(((message, row.get::<String>(1)?), how_many(row.get(2)?)))
    };
    let counts: Result<HashMap<_, _>, Error> = rows.iter().map(count).collect();
    let counts = counts?;
    for changed in changed {
        let key = (changed.sequence, std::mem::take(&mut changed.emoji));
        changed.count = counts.get(&key).copied().unwrap_or(0);
        changed.emoji = key.1;
    }
    Ok(())
}

fn how_many(count: i64) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Puts a reaction of `user` under a message, or takes it back, and writes that to the channel's
/// log. This gives the event, or `None` if it was so already or the message is not there. Who may do
/// this is not looked at here.
pub(crate) fn change_reaction(
    transaction: &mut Transaction<'_>,
    user: i64,
    (channel, message): (i64, i64),
    emoji: Emoji,
    add: bool,
) -> Result<Option<Event>, Error> {
    let emoji = emoji.as_str();
    let values = [channel.into(), message.into(), emoji.into(), user.into()];
    // Whoever asks for the same again and again does not hold up those who write.
    let there = "SELECT 1 FROM reactions
         WHERE channel_id = $1 AND message = $2 AND emoji = $3 AND user_id = $4";
    if transaction.query(there, &values)?.is_empty() != add {
        return Ok(None);
    }
    // As for a deletion, the channel's row is locked first, and until the end. So none comes under a
    // message that is just being deleted, and nobody else changes how many there are.
    let lock = "SELECT 1 FROM channels WHERE id = $1 FOR NO KEY UPDATE";
    transaction.query(lock, &[channel.into()])?;
    let sql = if add {
        "INSERT INTO reactions (channel_id, message, emoji, user_id)
             SELECT channel_id, sequence, $3, $4 FROM messages
             WHERE channel_id = $1 AND sequence = $2 AND content IS NOT NULL
             ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM reactions
             WHERE channel_id = $1 AND message = $2 AND emoji = $3 AND user_id = $4"
    };
    if transaction.execute(sql, &values)? == 0 {
        return Ok(None);
    }
    let sql = "WITH next AS (
             UPDATE channels SET last_sequence = last_sequence + 1 WHERE id = $1
             RETURNING last_sequence
         ), event AS (
             INSERT INTO events (channel_id, sequence, kind)
             SELECT $1, last_sequence, $5 FROM next
         )
         INSERT INTO reaction_events (channel_id, sequence, message, emoji, user_id)
         SELECT $1, last_sequence, $2, $3, $4 FROM next
         RETURNING sequence, (
             SELECT count(*) FROM reactions
             WHERE channel_id = $1 AND message = $2 AND emoji = $3
         )";
    let values = [
        channel.into(),
        message.into(),
        emoji.into(),
        user.into(),
        REACTION_CHANGED.into(),
    ];
    let written =
        transaction.query_optional(sql, &values, |row| Ok((row.get::<i64>(0)?, row.get(1)?)))?;
    let (sequence, count) = written.ok_or(Error::Count)?;
    let changed = ReactionChanged {
        sequence: message.cast_unsigned(),
        emoji: emoji.to_owned(),
        count: how_many(count),
        user_id: user.cast_unsigned(),
        added: add,
    };
    Ok(Some(Event {
        channel_id: channel.cast_unsigned(),
        sequence: sequence.cast_unsigned(),
        kind: Some(EventKind::ReactionChanged(changed)),
    }))
}

/// The reactions to the messages of a channel from one number to another, each with its message.
///
/// # Errors
///
/// - [`StoreError::NotAllowed`] if the user is not in the channel.
/// - [`StoreError::Database`] if the database fails.
pub fn reactions(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    (first, last): (i64, i64),
) -> Result<Vec<(i64, Reaction)>, StoreError> {
    // A member gets at least one row, without a reaction if there is none.
    let sql = "SELECT r.message, r.emoji, r.count, r.mine FROM channel_members AS c
         LEFT JOIN LATERAL (
             SELECT message, emoji, count(*) AS count, bool_or(user_id = $2) AS mine
             FROM reactions
             WHERE channel_id = $1 AND message >= $3 AND message <= $4
             GROUP BY message, emoji
         ) AS r ON true
         WHERE c.channel_id = $1 AND c.user_id = $2
         ORDER BY r.message, r.emoji COLLATE \"C\"";
    let values = [channel.into(), user.into(), first.into(), last.into()];
    let rows = connection.query(sql, &values)?;
    if rows.is_empty() {
        return Err(StoreError::NotAllowed);
    }
    let reaction = |row: Row<'_>| {
        let Some(message) = row.get::<Option<i64>>(0)? else {
            return Ok(None);
        };
        let reaction = Reaction {
            emoji: row.get(1)?,
            count: how_many(row.get(2)?),
            mine: row.get(3)?,
        };
        Ok(Some((message, reaction)))
    };
    let all = rows.iter().filter_map(|row| reaction(row).transpose());
    all.collect()
}

/// Up to `most` messages of a channel before `before`, the newest first, each with its sequence.
/// `most` is taken as at least 1 and at most [`LONGEST_PAGE`].
///
/// # Errors
///
/// - [`StoreError::NotAllowed`] if `user` is not in the channel.
/// - [`StoreError::Database`] if the database fails.
pub fn messages_before(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    before: i64,
    most: u32,
) -> Result<Vec<(i64, MessageCreated)>, StoreError> {
    // The `SELECT` hides the number from the planner. If it knows nothing about the table yet, as
    // after a restored backup, it would otherwise read the whole history before `before`.
    let rows = connection.query(
        "SELECT m.sequence, m.author_id, m.created_at, m.content, m.send_id,
             (SELECT name FROM users WHERE id = m.author_id), m.reply_to
         FROM channel_members AS c
         LEFT JOIN LATERAL (
             SELECT * FROM messages
             WHERE channel_id = c.channel_id AND sequence < $3 AND content IS NOT NULL
             ORDER BY sequence DESC LIMIT (SELECT $4::bigint)
         ) AS m ON true
         WHERE c.channel_id = $1 AND c.user_id = $2 ORDER BY m.sequence DESC",
        &[
            channel.into(),
            user.into(),
            before.into(),
            i64::from(most.clamp(1, LONGEST_PAGE)).into(),
        ],
    )?;
    if rows.is_empty() {
        return Err(StoreError::NotAllowed);
    }
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        let Some(sequence) = row.get::<Option<i64>>(0)? else {
            break;
        };
        messages.push((sequence, message(&row, 1)?));
    }
    drop(rows);
    let all = messages.iter_mut();
    let all = all.map(|(at, message)| ((channel, *at), message));
    file::add_to(connection, all)?;
    Ok(messages)
}

/// The author, the time, the content, the `send_id`, the author's name and what it answers, from
/// the column `at` on.
pub(crate) fn message(row: &Row<'_>, at: usize) -> Result<MessageCreated, Error> {
    Ok(MessageCreated {
        author_id: row.get::<i64>(at)? as u64,
        created_at_ms: milliseconds(row.get(at + 1)?),
        content: row.get(at + 2)?,
        send_id: row.get::<[u8; 16]>(at + 3)?.to_vec(),
        author_name: row.get(at + 4)?,
        reply_to: row.get::<Option<i64>>(at + 5)?.unwrap_or(0).cast_unsigned(),
        // They are in a table of their own.
        files: Vec::new(),
    })
}

pub(crate) fn milliseconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// All channels by their number, with the name of each and how many users are in it.
///
/// # Errors
///
/// If the database fails.
pub fn all_channels(connection: &mut Connection) -> Result<Vec<(i64, String, i64)>, StoreError> {
    let rows = connection.query(
        "SELECT id, name, (SELECT count(*) FROM channel_members WHERE channel_id = id)
         FROM channels ORDER BY id",
        &[],
    )?;
    let channels: Result<_, Error> = rows
        .iter()
        .map(|row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .collect();
    Ok(channels?)
}

/// The names of the users who are in a channel, or `None` if there is no such channel.
///
/// # Errors
///
/// If the database fails.
pub fn member_names(
    connection: &mut Connection,
    channel: i64,
) -> Result<Option<Vec<String>>, StoreError> {
    // One row without a name if nobody is in it.
    let rows = connection.query(
        "SELECT users.name FROM channels
         LEFT JOIN channel_members ON channel_id = channels.id
         LEFT JOIN users ON users.id = user_id
         WHERE channels.id = $1 ORDER BY users.name",
        &[channel.into()],
    )?;
    if rows.is_empty() {
        return Ok(None);
    }
    let names: Result<Vec<Option<String>>, Error> = rows.iter().map(|row| row.get(0)).collect();
    Ok(Some(names?.into_iter().flatten().collect()))
}

/// The users whose channels or sessions were changed by something else than the running server,
/// with a count to give to [`forget_change`].
///
/// # Errors
///
/// If the database fails.
pub fn changed_users(connection: &mut Connection) -> Result<Vec<(i64, i64)>, StoreError> {
    let rows = connection.query("SELECT user_id, changes FROM changed_users", &[])?;
    let changed: Result<_, Error> = rows
        .iter()
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .collect();
    Ok(changed?)
}

/// The server has heard of this user's changes up to `changes`. If there was another since, it
/// will be told again.
///
/// # Errors
///
/// If the database fails.
pub fn forget_change(
    connection: &mut Connection,
    user: i64,
    changes: i64,
) -> Result<(), StoreError> {
    connection.execute(
        "DELETE FROM changed_users WHERE user_id = $1 AND changes = $2",
        &[user.into(), changes.into()],
    )?;
    Ok(())
}

/// The name of the logs, which is a new one if a backup was restored since this was last asked.
/// It is asked before the server serves.
///
/// # Errors
///
/// If the database fails.
pub fn log_id(connection: &mut Connection) -> Result<LogId, StoreError> {
    let place = place(connection)?;
    let sql = "SELECT id FROM logs WHERE place = $1";
    match connection.query_optional(sql, &[place.as_str().into()], |row| row.get(0))? {
        Some(id) => Ok(id),
        None => new_log(connection),
    }
}

/// Whether `id` is still the name of the logs, and the database is where it was then. Without any
/// name, such as while a backup is being put back, nobody can tell, and it is `None`.
///
/// # Errors
///
/// If the database fails.
pub fn is_log(connection: &mut Connection, id: LogId) -> Result<Option<bool>, StoreError> {
    let place = place(connection)?;
    let sql = "SELECT id = $1 AND place = $2 FROM logs";
    let params = &[id.into(), place.as_str().into()];
    Ok(connection.query_optional(sql, params, |row| row.get(0))?)
}

/// Where the database is: the cluster and its timeline, which is another one after a recovery to a
/// point in time, the database, and the table, which a restored dump has made again.
fn place(connection: &mut Connection) -> Result<String, Error> {
    let sql = "SELECT concat_ws('/',
             (SELECT system_identifier FROM pg_control_system()),
             left(pg_walfile_name(pg_current_wal_lsn()), 8),
             (SELECT oid FROM pg_database WHERE datname = current_database()),
             'logs'::regclass::oid)";
    let place = connection.query_optional(sql, &[], |row| row.get(0))?;
    place.ok_or(Error::Count)
}

/// Gives the logs a new name. Clients load everything anew then, and uploads that were under way
/// are over. For a backup that nobody can tell from the database it was made of.
///
/// # Errors
///
/// If the database fails.
pub fn new_log(connection: &mut Connection) -> Result<LogId, StoreError> {
    let place = place(connection)?;
    let sql = "INSERT INTO logs (id, place) VALUES (gen_random_uuid(), $1)
         ON CONFLICT (single) DO UPDATE SET id = excluded.id, place = excluded.place
         RETURNING id";
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    file::begin_anew(&mut transaction)?;
    let id = transaction.query_optional(sql, &[place.as_str().into()], |row| row.get(0))?;
    let id = id.ok_or(Error::Count)?;
    transaction.commit()?;
    Ok(id)
}

/// Makes a channel with `user` in it, and gives its number.
///
/// This, [`add_member`] and [`remove_member`] leave a note for the running server, which
/// [`changed_users`] gives.
///
/// # Errors
///
/// - [`StoreError::ChannelName`] if it cannot be one.
/// - [`StoreError::Banned`] if the user is banned.
/// - [`StoreError::Database`] if the database fails, also because there is no such user.
pub fn create_channel(
    connection: &mut Connection,
    user: i64,
    name: &str,
) -> Result<i64, StoreError> {
    check_channel_name(name).map_err(StoreError::ChannelName)?;
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    if ban::lock(&mut transaction, user)? == Some(true) {
        return Err(StoreError::Banned);
    }
    let sql = "INSERT INTO channels (name) VALUES ($1) RETURNING id";
    let id: Option<i64> = transaction.query_optional(sql, &[name.into()], |row| row.get(0))?;
    let id = id.ok_or(Error::Count)?;
    transaction.execute(
        "INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2)",
        &[id.into(), user.into()],
    )?;
    note_change(&mut transaction, user)?;
    record::note(&mut transaction, None, user, What::TookIn { channel: id })?;
    transaction.commit()?;
    Ok(id)
}

/// Takes `user` into a channel, and says whether that changed anything. Who may ask for this is
/// not looked at here.
///
/// # Errors
///
/// - [`StoreError::Banned`] if the user is banned.
/// - [`StoreError::Database`] if the database fails, also because there is no such user or channel.
pub fn add_member(
    connection: &mut Connection,
    channel: i64,
    user: i64,
) -> Result<bool, StoreError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    if ban::lock(&mut transaction, user)? == Some(true) {
        return Err(StoreError::Banned);
    }
    let added = transaction.execute(
        "INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        &[channel.into(), user.into()],
    )?;
    if added > 0 {
        note_change(&mut transaction, user)?;
        record::note(&mut transaction, None, user, What::TookIn { channel })?;
    }
    transaction.commit()?;
    Ok(added > 0)
}

/// Takes `user` out of a channel, and says whether that changed anything. Once this returns, the
/// user can write nothing more there. Who may ask for this is not looked at here.
///
/// # Errors
///
/// If the database fails.
pub fn remove_member(
    connection: &mut Connection,
    channel: i64,
    user: i64,
) -> Result<bool, StoreError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let removed = transaction.execute(
        "DELETE FROM channel_members WHERE channel_id = $1 AND user_id = $2",
        &[channel.into(), user.into()],
    )?;
    if removed > 0 {
        note_change(&mut transaction, user)?;
        record::note(&mut transaction, None, user, What::TookOut { channel })?;
    }
    transaction.commit()?;
    Ok(removed > 0)
}

/// Lets the running server know, once the transaction is committed, that it has to look at this
/// user again.
pub(crate) fn note_change(transaction: &mut Transaction<'_>, user: i64) -> Result<(), Error> {
    let sql = "INSERT INTO changed_users (user_id) VALUES ($1)
         ON CONFLICT (user_id) DO UPDATE SET changes = changed_users.changes + 1";
    transaction.execute(sql, &[user.into()])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::MIGRATIONS;

    /// The database has a note of each text, so it has to be the same wherever it was built.
    #[test]
    fn the_tables_have_the_same_text_everywhere() {
        for migration in MIGRATIONS {
            assert!(migration.sql.is_ascii() && !migration.sql.contains('\r'));
        }
    }
}
