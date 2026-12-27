//! Finding messages by their words (ADR 0112). Which words those are is in
//! [`duydas_core::search`]. Here is how the database keeps them and looks for them.

use std::fmt::Write;
use std::time::{Duration, Instant, SystemTime};

use duydas_core::search::{Query, Term, Word, words};
use duydas_postgres::{Connection, Error, Isolation, Param, Transaction};
use duydas_proto::v1::MessageCreated;

use crate::file;
use crate::store::{self, StoreError};

/// Where a page of what was found ends: the time of its last message, its channel and its number.
/// The next one goes on with those before it.
pub type Place = (SystemTime, i64, i64);

/// The year 10000. The database has no much later times.
pub(crate) const LAST_TIME: Duration = Duration::from_secs(253_402_300_800);

/// How long the database may look for one page.
const WITHIN: Duration = Duration::from_secs(5);

/// A message that was found.
#[derive(Clone, Debug)]
pub struct Found {
    pub place: Place,
    pub message: MessageCreated,
}

/// The words of a message as the database reads them (`tsvector`), and one for its channel. No word
/// begins like that one.
pub(crate) fn vector<'a>(channel: i64, texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut vector = format!("'#{channel}'");
    for Word { text, position } in words(texts) {
        // There are no quotes in a word.
        let _ = write!(vector, " '{text}'");
        if let Some(position) = position {
            let _ = write!(vector, ":{position}");
        }
    }
    vector
}

/// The same, only in these channels.
fn sought_in(sought: &str, channels: &[i64]) -> String {
    let channels = channels.iter().map(|channel| format!("'#{channel}'"));
    let channels = channels.collect::<Vec<_>>().join(" | ");
    format!("({channels}) & {sought}")
}

/// What the database looks for (`tsquery`).
fn sought(query: &Query) -> String {
    let join = |parts: &[String], end: &str, between: &str| {
        let parts = parts.iter().map(|part| format!("'{part}'{end}"));
        parts.collect::<Vec<_>>().join(between)
    };
    let terms = query.terms().iter().map(|term| match term {
        Term::Begins(starts) => format!("({})", join(starts, ":*", " | ")),
        Term::Is(word) => format!("'{word}'"),
        Term::Follow(parts) => format!("({})", join(parts, "", " <-> ")),
    });
    terms.collect::<Vec<_>>().join(" & ")
}

macro_rules! columns {
    () => {
        "m.created_at, m.channel_id, m.sequence, m.author_id, m.created_at, m.content, m.send_id,
         (SELECT name FROM users WHERE id = m.author_id), m.reply_to"
    };
}

macro_rules! is_before {
    () => {
        "(m.created_at, m.channel_id, m.sequence) < ($3::timestamptz, $4::bigint, $5::bigint)"
    };
}

macro_rules! in_order {
    () => {
        " ORDER BY m.created_at DESC, m.channel_id DESC, m.sequence DESC LIMIT $6"
    };
}

/// The newest messages that have all of `query`, in one channel or in all that `user` is in, before
/// a [place](Place) or up to now. There are at most `most` of them.
///
/// # Errors
///
/// - [`StoreError::NotAllowed`] if `user` is not in that channel.
/// - [`StoreError::Database`] if the database fails.
pub fn find(
    connection: &mut Connection,
    user: i64,
    query: &Query,
    channel: Option<i64>,
    before: Option<Place>,
    most: u32,
) -> Result<Vec<Found>, StoreError> {
    // Whoever is taken out of a channel meanwhile finds nothing that came after that.
    let mut transaction = connection.begin(Isolation::RepeatableRead)?;
    let begun = Instant::now();
    limit(&mut transaction, WITHIN)?;
    let sql = "SELECT channel_id FROM channel_members
         WHERE user_id = $1 AND ($2::bigint IS NULL OR channel_id = $2)";
    let rows = transaction.query(sql, &[user.into(), channel.into()])?;
    let channels: Result<Vec<i64>, Error> = rows.iter().map(|row| row.get(0)).collect();
    let channels = channels?;
    drop(rows);
    if channels.is_empty() {
        return if channel.is_some() {
            Err(StoreError::NotAllowed)
        } else {
            Ok(Vec::new())
        };
    }
    // Always one place, as the database cannot begin there if there may be none.
    let last = SystemTime::UNIX_EPOCH + LAST_TIME;
    let (time, last_channel, sequence) = before.unwrap_or((last, 0, 0));
    let sought = sought(query);
    let sought_in = sought_in(&sought, &channels);
    let values = |sought| {
        [
            Param::from(sought),
            (&channels[..]).into(),
            time.into(),
            last_channel.into(),
            sequence.into(),
            i64::from(most).into(),
        ]
    };
    // The database cannot say well how many messages have a word that begins like this, and takes far
    // too long if it is wrong. What many have is among the newest ones, and there is no need to read
    // all of them. What is not there is rare, and the index of the words gives those few at once.
    let among_newest = concat!(
        "SELECT ",
        columns!(),
        " FROM (
             SELECT * FROM messages AS m WHERE ",
        is_before!(),
        " ORDER BY created_at DESC, channel_id DESC, sequence DESC LIMIT 10000
         ) AS m WHERE m.words @@ $1::text::tsquery AND m.channel_id = ANY ($2)",
        in_order!()
    );
    let mut rows = transaction.query(among_newest, &values(&sought))?;
    if rows.len() < most as usize {
        drop(rows);
        limit(&mut transaction, WITHIN.saturating_sub(begun.elapsed()))?;
        transaction.batch("SET LOCAL enable_indexscan = off; SET LOCAL enable_seqscan = off")?;
        // With the channels among the words, messages elsewhere are not even read, and how many
        // there are makes little difference to how long it takes. The sums keep the other indexes
        // out of it.
        let among_all = concat!(
            "SELECT ",
            columns!(),
            " FROM messages AS m WHERE m.words @@ $1::text::tsquery
                 AND m.channel_id + 0 = ANY ($2)
                 AND (m.created_at + interval '0', m.channel_id, m.sequence)
                     < ($3::timestamptz, $4::bigint, $5::bigint)",
            in_order!()
        );
        rows = transaction.query(among_all, &values(&sought_in))?;
    }
    let mut found = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        found.push(Found {
            place: (row.get(0)?, row.get(1)?, row.get(2)?),
            message: store::message(&row, 3)?,
        });
    }
    drop(rows);
    transaction.commit()?;
    let all = found.iter_mut().map(|it| {
        let (_, channel, sequence) = it.place;
        ((channel, sequence), &mut it.message)
    });
    file::add_to(connection, all)?;
    Ok(found)
}

/// Lets no statement of this transaction take longer.
fn limit(transaction: &mut Transaction<'_>, within: Duration) -> Result<(), Error> {
    // Without any time left it would be as long as they want.
    let within = within.as_millis().max(1).to_string();
    let sql = "SELECT set_config('statement_timeout', $1, true)";
    transaction.execute(sql, &[(&within).into()])?;
    Ok(())
}

/// Fills in the words of at most `most` messages that have none yet, the newest first, and says how
/// many there were. These are from before there was a search, or a change to the tables took their
/// words away because those are others now.
///
/// # Errors
///
/// If the database fails.
pub fn fill_in(connection: &mut Connection, most: u32) -> Result<usize, StoreError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // One that is just being deleted is left alone, and then has no text any more.
    let sql = "SELECT channel_id, sequence, content, (
             SELECT string_agg(name, '/' ORDER BY place) FROM files AS f
             WHERE f.channel_id = m.channel_id AND f.message = m.sequence
         ) FROM messages AS m WHERE words IS NULL AND content IS NOT NULL
         ORDER BY created_at DESC LIMIT $1 FOR NO KEY UPDATE SKIP LOCKED";
    let rows = transaction.query(sql, &[i64::from(most).into()])?;
    let (mut channels, mut numbers) = (Vec::<i64>::new(), Vec::<i64>::new());
    let mut vectors = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        // No name of a file has a slash.
        let names = row.get::<Option<String>>(3)?.unwrap_or_default();
        let content = row.get::<String>(2)?;
        let channel = row.get(0)?;
        channels.push(channel);
        numbers.push(row.get(1)?);
        let texts = std::iter::once(&*content).chain(names.split('/'));
        vectors.push(vector(channel, texts));
    }
    drop(rows);
    if !vectors.is_empty() {
        let sql = "UPDATE messages AS m SET words = new.words::tsvector
             FROM unnest($1::bigint[], $2::bigint[], string_to_array($3, E'\\n'))
                 AS new (channel_id, sequence, words)
             WHERE m.channel_id = new.channel_id AND m.sequence = new.sequence";
        let vectors = vectors.join("\n");
        let values = [
            Param::from(&channels[..]),
            Param::from(&numbers[..]),
            (&vectors).into(),
        ];
        transaction.execute(sql, &values)?;
    }
    transaction.commit()?;
    Ok(vectors.len())
}
