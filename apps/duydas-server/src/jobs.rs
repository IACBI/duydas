//! The gateway's jobs, as the database does them.

use duydas_core::ContentError;
use duydas_postgres::Connection;
use duydas_proto::v1::{ErrorCode, Event, EventKind, MessageCreated};

use crate::account::{self, Access, AccountError, SessionId, Token};
use crate::gateway::{Done, Failure, Job, LONGEST_CONTENT, PAGE, Pages, Unwritten, Write};
use crate::store::{self, Draft, Sent, StoreError};

pub(crate) fn perform<C: Copy>(job: Job<C>, database: &mut Connection) -> Done<C> {
    match job {
        Job::Look { connection, token } => Done::Looked {
            connection,
            session: token.session(),
            result: look(database, &token),
        },
        Job::List {
            connection,
            user,
            session,
        } => Done::Listed {
            connection,
            result: list(database, user, session),
        },
        Job::CatchUp {
            connection,
            user,
            from,
        } => Done::CaughtUp {
            connection,
            result: catch_up(database, user, from),
        },
        Job::Tail { channel, after } => Done::Tailed {
            channel,
            after,
            result: store::log_after(database, channel, after, PAGE).map_err(unknown),
        },
        Job::Write(write) => {
            let result = send(database, &write);
            write.done(result)
        }
        Job::Join {
            connection,
            number,
            user,
            channel,
        } => Done::MayJoin {
            connection,
            number,
            result: store::who_may_join(database, &[(number, user, channel)])
                .map(|mut may| may.remove(&number))
                .map_err(unknown),
        },
        Job::Called { places } => Done::Called {
            result: store::who_may_join(database, &places)
                .map(|mut may| {
                    let numbers = places.iter().map(|(number, ..)| *number);
                    numbers.map(|it| (it, may.remove(&it))).collect()
                })
                .map_err(unknown),
        },
    }
}

fn unknown<E>(_: E) -> Failure {
    Failure::Unknown
}

fn look(database: &mut Connection, token: &Token) -> Result<Option<Access>, Failure> {
    match account::user_of(database, token) {
        Ok(access) => Ok(Some(access)),
        Err(AccountError::Refused) => Ok(None),
        Err(error) => Err(unknown(error)),
    }
}

fn list(
    database: &mut Connection,
    user: i64,
    session: SessionId,
) -> Result<Option<Vec<(i64, i64)>>, Failure> {
    if !account::is_open(database, session).map_err(unknown)? {
        return Ok(None);
    }
    store::channels(database, user).map(Some).map_err(unknown)
}

fn catch_up(database: &mut Connection, user: i64, from: Vec<(i64, i64)>) -> Result<Pages, Failure> {
    let mut left = PAGE;
    let mut read = Vec::new();
    for (channel, after) in from {
        if left == 0 {
            break;
        }
        let events = match store::events_after(database, user, channel, after, left) {
            Ok(events) => Some(events),
            Err(StoreError::NotAllowed) => None,
            Err(error) => return Err(unknown(error)),
        };
        left -= events.as_ref().map_or(0, |events| events.len() as u32);
        read.push((channel, events));
    }
    Ok(read)
}

fn send<C>(
    database: &mut Connection,
    write: &Write<C>,
) -> Result<(Sent, Option<Event>), Unwritten> {
    let draft = Draft {
        author: write.user,
        channel: write.channel,
        send_id: write.send_id,
        content: &write.content,
        reply_to: write.reply_to,
        files: &write.files,
    };
    let sent = store::send(database, draft, LONGEST_CONTENT);
    let (sent, files) = sent.map_err(|error| match error {
        StoreError::NotAllowed => Unwritten::Refused(ErrorCode::NOT_ALLOWED),
        StoreError::NoRole => Unwritten::NoRole,
        StoreError::Content(ContentError::TooLong) => Unwritten::Refused(ErrorCode::TOO_LONG),
        StoreError::Content(_) | StoreError::ChannelName(_) | StoreError::NothingToAnswer => {
            Unwritten::Refused(ErrorCode::INVALID)
        }
        StoreError::NoFile => Unwritten::Refused(ErrorCode::FILE_GONE),
        // Whoever is banned is in no channel, so that is what it says.
        StoreError::Banned => Unwritten::Refused(ErrorCode::NOT_ALLOWED),
        StoreError::Database(_) => Unwritten::Failed(Failure::Unknown),
    })?;
    let event = sent.new.then(|| Event {
        channel_id: sent.channel.cast_unsigned(),
        sequence: sent.sequence.cast_unsigned(),
        kind: Some(EventKind::MessageCreated(MessageCreated {
            author_id: write.user.cast_unsigned(),
            created_at_ms: sent.created_at_ms,
            content: write.content.clone(),
            send_id: write.send_id.to_vec(),
            author_name: sent.author_name.clone(),
            reply_to: write.reply_to.unwrap_or(0).cast_unsigned(),
            files,
        })),
    });
    Ok((sent, event))
}
