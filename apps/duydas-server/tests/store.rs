//! Against a real database, which the environment names as for the tests of `duydas-postgres`
//! (see `crates/duydas-postgres/tests/database.rs`), but only over TCP and without TLS. Without
//! one, they pass without doing anything. Each makes a database of its own, and drops it if it
//! passes.

mod common;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Barrier, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{PATIENCE, in_database, name_of, open, user, waiting};
use duydas_core::ContentError;
use duydas_postgres::{Config, Connection, Isolation, migrate};
use duydas_proto::v1::{Event, EventKind};
use duydas_server::manage;
use duydas_server::store::{self, MIGRATIONS, StoreError};

const ALL: u32 = store::LONGEST_PAGE;
const LONGEST: usize = 8000;

fn text(event: &Event) -> &str {
    match &event.kind {
        Some(EventKind::MessageCreated(message)) => &message.content,
        _ => panic!("no message"),
    }
}

fn not_allowed<T: std::fmt::Debug>(result: Result<T, StoreError>) {
    assert!(matches!(result, Err(StoreError::NotAllowed)), "{result:?}");
}

/// Asserts that the channel has the events 1 to `last`, each with a message, and nothing else.
fn is_whole(connection: &mut Connection, channel: i64, last: i64) {
    let sql = "SELECT count(*), count(m.sequence), coalesce(min(e.sequence), 1),
             coalesce(max(e.sequence), 0), (SELECT last_sequence FROM channels WHERE id = $1),
             (SELECT count(*) FROM messages WHERE channel_id = $1)
         FROM events AS e LEFT JOIN messages AS m USING (channel_id, sequence)
         WHERE channel_id = $1";
    let rows = connection.query(sql, &[channel.into()]).expect("rows");
    let row = rows.get(0).expect("a row");
    let numbers: Vec<i64> = (0..6).map(|at| row.get(at).expect("a number")).collect();
    assert_eq!(numbers, [last, last, 1, last, last, last]);
}

#[test]
fn a_message_is_written_and_read_again() {
    in_database!("duydas_s_written", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let other = store::create_channel(connection, ada, "genel").expect("a channel");
        let before = SystemTime::now();
        let content = "'; DROP TABLE messages; -- ğ 日本 🎉\n";
        let sent =
            store::send_message(connection, ada, channel, [7; 16], content, LONGEST).expect("sent");
        assert_eq!((sent.channel, sent.sequence, sent.new), (channel, 1, true));
        assert_eq!(sent.author_name, name_of(connection, ada));
        // The database's clock, which here is the same computer's, or a container's on it.
        let before = before
            .duration_since(UNIX_EPOCH)
            .expect("a time")
            .as_millis() as u64;
        assert!(sent.created_at_ms.abs_diff(before) < 60_000);
        let second =
            store::send_message(connection, ada, channel, [8; 16], "iki", LONGEST).expect("sent");
        assert_eq!(second.sequence, 2);
        assert!(second.created_at_ms >= sent.created_at_ms);
        // Each channel counts for itself.
        let elsewhere =
            store::send_message(connection, ada, other, [9; 16], "bir", LONGEST).expect("sent");
        assert_eq!(elsewhere.sequence, 1);

        let events = store::events_after(connection, ada, channel, 0, ALL).expect("events");
        let places: Vec<_> = events.iter().map(|e| (e.channel_id, e.sequence)).collect();
        assert_eq!(places, [(channel as u64, 1), (channel as u64, 2)]);
        let Some(EventKind::MessageCreated(message)) = &events[0].kind else {
            panic!("no message");
        };
        assert_eq!(message.author_id, ada as u64);
        assert_eq!(message.created_at_ms, sent.created_at_ms);
        assert_eq!(message.content, content);
        assert_eq!(message.send_id, [7; 16]);
        assert_eq!(message.author_name, sent.author_name);
        let history = store::messages_before(connection, ada, channel, i64::MAX, ALL);
        let history = history.expect("messages");
        assert_eq!((history.len(), history[0].0, history[1].0), (2, 2, 1));
        assert_eq!(&history[1].1, message);
        assert_eq!(
            store::channels(connection, ada).expect("channels"),
            [(channel, 2), (other, 1)]
        );
    });
}

#[test]
fn a_log_is_read_in_parts() {
    in_database!("duydas_s_parts", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let nothing = store::events_after(connection, ada, channel, 0, ALL).expect("events");
        assert_eq!(nothing, []);
        let nothing = store::messages_before(connection, ada, channel, i64::MAX, ALL);
        assert_eq!(nothing.expect("messages"), []);
        for n in 1..=7_u8 {
            store::send_message(connection, ada, channel, [n; 16], &n.to_string(), LONGEST)
                .expect("sent");
        }
        let mut after = |after, most| {
            let events = store::events_after(connection, ada, channel, after, most);
            let events = events.expect("events");
            events
                .iter()
                .map(|e| text(e).to_owned())
                .collect::<String>()
        };
        assert_eq!(after(0, 3), "123");
        assert_eq!(after(3, 3), "456");
        assert_eq!(after(6, 3), "7");
        assert_eq!(after(7, 3), "");
        assert_eq!(after(1000, 3), "");
        assert_eq!(after(i64::MAX, 3), "");
        assert_eq!(after(-5, 1), "1");
        assert_eq!(after(0, 0), "1");
        let mut before = |before, most| {
            let messages = store::messages_before(connection, ada, channel, before, most);
            let messages = messages.expect("messages");
            messages
                .iter()
                .map(|(_, m)| m.content.as_str())
                .collect::<String>()
        };
        assert_eq!(before(i64::MAX, 3), "765");
        assert_eq!(before(5, 3), "432");
        assert_eq!(before(2, 3), "1");
        assert_eq!(before(1, 3), "");
        assert_eq!(before(i64::MAX, 0), "7");
        // A kind of event that only a newer server knows keeps its place.
        connection
            .batch(
                "UPDATE channels SET last_sequence = 8;
                 INSERT INTO events SELECT id, 8, 77 FROM channels",
            )
            .expect("an event");
        let events = store::events_after(connection, ada, channel, 6, ALL).expect("events");
        assert_eq!((events.len(), events[1].sequence), (2, 8));
        assert_eq!(events[1].kind, None);
    });
}

/// The database reads a table that it knows to be short from its start, whatever the numbers are.
#[test]
fn the_order_is_not_that_of_the_table() {
    in_database!("duydas_s_order", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        connection
            .batch(
                "UPDATE channels SET last_sequence = 5;
                 INSERT INTO events SELECT id, 6 - n, 1 FROM channels, generate_series(1, 5) AS n;
                 INSERT INTO messages SELECT channels.id, 6 - n, users.id, gen_random_uuid(), now(), 'x'
                 FROM channels, users, generate_series(1, 5) AS n;
                 ANALYZE",
            )
            .expect("messages");
        let events = store::events_after(connection, ada, channel, 0, ALL).expect("events");
        let numbers: Vec<_> = events.iter().map(|e| e.sequence).collect();
        assert_eq!(numbers, [1, 2, 3, 4, 5]);
        let history = store::messages_before(connection, ada, channel, i64::MAX, ALL);
        let numbers: Vec<_> = history.expect("messages").iter().map(|m| m.0).collect();
        assert_eq!(numbers, [5, 4, 3, 2, 1]);
    });
}

#[test]
fn only_members_read_and_write() {
    in_database!("duydas_s_members", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let bora = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::send_message(connection, ada, channel, [1; 16], "bir", LONGEST).expect("sent");
        // A channel that is there and one that is not look the same from outside.
        for place in [channel, channel + 1, 0, -1, i64::MAX] {
            not_allowed(store::send_message(
                connection, bora, place, [2; 16], "x", LONGEST,
            ));
            not_allowed(store::events_after(connection, bora, place, 0, ALL));
            not_allowed(store::messages_before(
                connection,
                bora,
                place,
                i64::MAX,
                ALL,
            ));
        }
        assert_eq!(store::channels(connection, bora).expect("channels"), []);
        is_whole(connection, channel, 1);

        assert!(store::add_member(connection, channel, bora).expect("in"));
        assert!(!store::add_member(connection, channel, bora).expect("in already"));
        let sent =
            store::send_message(connection, bora, channel, [2; 16], "iki", LONGEST).expect("sent");
        let events = store::events_after(connection, bora, channel, 0, ALL).expect("events");
        assert_eq!(events.len(), 2);

        assert!(store::remove_member(connection, channel, bora).expect("out"));
        assert!(!store::remove_member(connection, channel, bora).expect("out already"));
        not_allowed(store::send_message(
            connection, bora, channel, [3; 16], "üç", LONGEST,
        ));
        not_allowed(store::events_after(connection, bora, channel, 0, ALL));
        not_allowed(store::messages_before(
            connection,
            bora,
            channel,
            i64::MAX,
            ALL,
        ));
        // What was written before is still answered with where it is.
        let again =
            store::send_message(connection, bora, channel, [2; 16], "iki", LONGEST).expect("sent");
        assert_eq!((again.sequence, again.new), (sent.sequence, false));
        is_whole(connection, channel, 2);
        // The connection is as good as before after every refusal.
        assert!(connection.is_open());
        store::send_message(connection, ada, channel, [4; 16], "dört", LONGEST).expect("sent");
        is_whole(connection, channel, 3);
    });
}

/// What each message of a channel answers, by its number, from its events and from its history.
fn answers(connection: &mut Connection, user: i64, channel: i64) -> Vec<(u64, u64)> {
    let events = store::events_after(connection, user, channel, 0, ALL).expect("events");
    let events = events.iter().filter_map(|event| match &event.kind {
        Some(EventKind::MessageCreated(message)) => Some((event.sequence, message.reply_to)),
        _ => None,
    });
    let events: Vec<_> = events.collect();
    let history = store::messages_before(connection, user, channel, i64::MAX, ALL);
    let history = history.expect("messages");
    let history = history.iter().rev();
    let history = history.map(|(sequence, message)| (sequence.cast_unsigned(), message.reply_to));
    assert_eq!(events, history.collect::<Vec<_>>());
    events
}

#[test]
fn a_message_can_answer_another_one() {
    in_database!("duydas_s_replies", |config| {
        let connection = &mut open(config);
        let [ada, bora] = [user(connection), user(connection)];
        let other = store::create_channel(connection, ada, "genel").expect("a channel");
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bora).expect("in");
        let mut reply = |author, channel, id, to| {
            store::send_reply(connection, author, channel, [id; 16], "x", to, LONGEST)
        };
        for (author, id, to) in [(ada, 1, None), (bora, 2, Some(1)), (ada, 3, Some(2))] {
            let sent = reply(author, channel, id, to).expect("sent");
            assert_eq!(sent.sequence, i64::from(id));
        }
        // Neither itself nor one to come, and none of another channel.
        for (place, to) in [
            (channel, 4),
            (channel, 0),
            (channel, -1),
            (channel, i64::MAX),
            (other, 1),
        ] {
            let no = reply(ada, place, 4, Some(to));
            assert!(matches!(no, Err(StoreError::NothingToAnswer)), "{no:?}");
        }
        // Whoever is not in the channel does not learn what is in it.
        for to in [1, 9] {
            not_allowed(reply(bora, other, 5, Some(to)));
        }
        // What was written counts, whatever it is said to answer now.
        for to in [None, Some(2), Some(9)] {
            let again = reply(bora, channel, 2, to).expect("sent before");
            assert_eq!((again.sequence, again.new), (2, false));
        }
        is_whole(connection, channel, 3);
        assert_eq!(answers(connection, ada, channel), [(1, 0), (2, 1), (3, 2)]);

        // One that is deleted can be answered, as the author may not know of it yet. It does not
        // say any more what it answered itself.
        let deleted = manage::delete_message(connection, bora, channel, 2);
        assert_eq!(deleted.expect("their own"), Some(4));
        let late = store::send_reply(connection, ada, channel, [6; 16], "x", Some(2), LONGEST);
        assert_eq!(late.expect("sent").sequence, 5);
        // An entry of the log that is no message cannot.
        let no = store::send_reply(connection, ada, channel, [7; 16], "x", Some(4), LONGEST);
        assert!(matches!(no, Err(StoreError::NothingToAnswer)), "{no:?}");
        assert_eq!(answers(connection, ada, channel), [(1, 0), (3, 2), (5, 2)]);
        // An app that does not have the message asks for the page that ends with it.
        for (answered, there) in [(1, 1), (2, 1), (3, 3)] {
            let page = store::messages_before(connection, ada, channel, answered + 1, 1);
            let numbers = page
                .expect("messages")
                .iter()
                .map(|m| m.0)
                .collect::<Vec<_>>();
            assert_eq!(numbers, [there]);
        }
        let sql = "SELECT reply_to FROM messages WHERE sequence = 2";
        let rows = connection.query(sql, &[]).expect("rows");
        let left: Option<i64> = rows.get(0).expect("a row").get(0).expect("a number");
        assert_eq!(left, None);

        // The database itself does not take what cannot be.
        for (sql, code) in [
            (
                "UPDATE messages SET reply_to = 3 WHERE sequence = 3",
                "23514",
            ),
            (
                "UPDATE messages SET reply_to = 1 WHERE sequence = 2",
                "23514",
            ),
            (
                "UPDATE messages SET reply_to = 0 WHERE sequence = 3",
                "23503",
            ),
        ] {
            let error = connection.batch(sql).expect_err(sql);
            assert!(error.to_string().contains(code), "{sql}: {error}");
        }
    });
}

/// Whoever reads gets the author's name, not their own, also after the author has left.
#[test]
fn a_message_has_its_authors_name() {
    in_database!("duydas_s_names", |config| {
        let connection = &mut open(config);
        let [ada, bora] = [user(connection), user(connection)];
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bora).expect("in");
        for (author, id) in [(ada, 1), (bora, 2)] {
            store::send_message(connection, author, channel, [id; 16], "x", LONGEST).expect("sent");
        }
        assert!(store::remove_member(connection, channel, ada).expect("out"));
        let names = [ada, bora].map(|user| name_of(connection, user));
        let events = store::events_after(connection, bora, channel, 0, ALL).expect("events");
        let of_events = events.iter().map(|event| match &event.kind {
            Some(EventKind::MessageCreated(message)) => message.author_name.as_str(),
            _ => panic!("no message"),
        });
        assert_eq!(of_events.collect::<Vec<_>>(), names);
        let history = store::messages_before(connection, bora, channel, i64::MAX, ALL);
        let history = history.expect("messages");
        let of_history = history.iter().rev().map(|(_, m)| m.author_name.as_str());
        assert_eq!(of_history.collect::<Vec<_>>(), names);
    });
}

#[test]
fn a_message_sent_again_is_written_once() {
    in_database!("duydas_s_again", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let bora = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let other = store::create_channel(connection, ada, "öteki").expect("a channel");
        store::add_member(connection, channel, bora).expect("in");
        let first =
            store::send_message(connection, ada, channel, [1; 16], "bir", LONGEST).expect("sent");
        for (place, content) in [
            (channel, "bir"),
            (channel, "başka"),
            (other, "bir"),
            (99, "bir"),
        ] {
            let again = store::send_message(connection, ada, place, [1; 16], content, LONGEST);
            let again = again.expect("sent");
            assert!(!again.new);
            assert_eq!(again.author_name, first.author_name);
            assert_eq!(
                (again.channel, again.sequence, again.created_at_ms),
                (first.channel, first.sequence, first.created_at_ms)
            );
        }
        // The same bytes from someone else are another message.
        let others =
            store::send_message(connection, bora, channel, [1; 16], "bir", LONGEST).expect("sent");
        assert_eq!((others.sequence, others.new), (2, true));
        is_whole(connection, channel, 2);
        is_whole(connection, other, 0);
    });
}

#[test]
fn the_same_message_from_many_connections_is_written_once() {
    in_database!("duydas_s_race", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channels =
            ["a", "b"].map(|name| store::create_channel(connection, ada, name).expect("one"));
        let barrier = Barrier::new(6);
        // Opened first, as a thread that fails would leave the others waiting.
        let mut connections: Vec<_> = (0..6).map(|_| open(config)).collect();
        let mut results = thread::scope(|scope| {
            let threads: Vec<_> = connections
                .iter_mut()
                .enumerate()
                .map(|(n, connection)| {
                    let barrier = &barrier;
                    scope.spawn(move || {
                        (0..40_u8)
                            .map(|round| {
                                barrier.wait();
                                // To two channels at once, so that no lock of a channel orders them.
                                store::send_message(
                                    connection,
                                    ada,
                                    channels[n % 2],
                                    [round; 16],
                                    "bir",
                                    LONGEST,
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let all = threads.into_iter().map(|t| t.join().expect("no panic"));
            all.collect::<Vec<_>>()
        });
        for _ in 0..40 {
            let round: Vec<_> = results
                .iter_mut()
                .map(|r| r.pop().expect("one").expect("sent"))
                .collect();
            assert_eq!(round.iter().filter(|sent| sent.new).count(), 1);
            let places: BTreeSet<_> = round.iter().map(|s| (s.channel, s.sequence)).collect();
            assert_eq!(places.len(), 1);
        }
        let last = store::channels(connection, ada).expect("channels");
        assert_eq!(last[0].1 + last[1].1, 40);
        for (channel, last) in last {
            is_whole(connection, channel, last);
        }
    });
}

#[test]
fn a_reader_never_sees_a_gap() {
    in_database!("duydas_s_gaps", |config| {
        const WRITERS: u8 = 6;
        const EACH: u8 = 60;
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let total = usize::from(WRITERS) * usize::from(EACH);
        thread::scope(|scope| {
            for writer in 0..WRITERS {
                scope.spawn(move || {
                    let connection = &mut open(config);
                    for n in 0..EACH {
                        let mut id = [writer; 16];
                        id[0] = n;
                        store::send_message(connection, ada, channel, id, "x", LONGEST)
                            .expect("sent");
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(move || {
                    let connection = &mut open(config);
                    let (mut seen, mut time) = (0, 0);
                    let start = Instant::now();
                    while seen < total as i64 {
                        assert!(start.elapsed() < PATIENCE, "{seen} of {total}");
                        let events = store::events_after(connection, ada, channel, seen, 7);
                        for event in events.expect("events") {
                            seen += 1;
                            assert_eq!(event.sequence, seen as u64);
                            // The times go the same way as the numbers.
                            let Some(EventKind::MessageCreated(message)) = event.kind else {
                                panic!("no message");
                            };
                            assert!(message.created_at_ms >= time);
                            time = message.created_at_ms;
                        }
                    }
                });
            }
        });
        is_whole(connection, channel, total as i64);
    });
}

#[test]
fn who_is_taken_out_writes_nothing_more() {
    in_database!("duydas_s_out", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let bora = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for round in 0..20_u8 {
            store::add_member(connection, channel, bora).expect("in");
            let (began, has_begun) = mpsc::channel();
            thread::scope(|scope| {
                let writer = scope.spawn(move || {
                    let connection = &mut open(config);
                    let mut last = 0;
                    for n in 0..u32::MAX {
                        let mut id = [round; 16];
                        id[..4].copy_from_slice(&n.to_be_bytes());
                        match store::send_message(connection, bora, channel, id, "x", LONGEST) {
                            Ok(sent) => {
                                last = sent.sequence;
                                let _ = began.send(());
                            }
                            Err(StoreError::NotAllowed) => return last,
                            Err(error) => panic!("{error}"),
                        }
                    }
                    panic!("never taken out");
                });
                // At another point of the writer's work each time.
                has_begun.recv().expect("a message");
                thread::sleep(Duration::from_millis(u64::from(round)));
                assert!(store::remove_member(connection, channel, bora).expect("out"));
                let at = store::channels(connection, ada).expect("channels")[0].1;
                let last = writer.join().expect("no panic");
                let end = store::channels(connection, ada).expect("channels")[0].1;
                assert_eq!(at, end, "written after the removal");
                assert!(0 < last && last <= end);
            });
        }
        let last = store::channels(connection, ada).expect("channels")[0].1;
        is_whole(connection, channel, last);
    });
}

/// While a message that was sent again waits for whoever has the author's row, which is what `lock`
/// does, the first try is written. That is the answer, whatever the second one is refused for.
fn is_written_meanwhile(config: &Config, lock: &'static str, reply_to: Option<i64>) {
    let connection = &mut open(config);
    let ada = user(connection);
    let channel = store::create_channel(connection, ada, "genel").expect("a channel");
    let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
    other.batch(lock).expect("locked");
    thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let connection = &mut open(config);
            store::send_reply(connection, ada, channel, [1; 16], "bir", reply_to, LONGEST)
        });
        waiting(
            config,
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        );
        other
            .batch(
                "UPDATE channels SET last_sequence = 1;
                 INSERT INTO events SELECT id, 1, 1 FROM channels;
                 INSERT INTO messages SELECT channels.id, 1, users.id,
                     '01010101-0101-0101-0101-010101010101', now(), 'bir'
                 FROM channels, users",
            )
            .expect("written");
        other.commit().expect("done");
        let sent = writer.join().expect("no panic").expect("sent");
        assert_eq!((sent.channel, sent.sequence, sent.new), (channel, 1, false));
    });
    is_whole(connection, channel, 1);
}

#[test]
fn what_is_written_is_never_refused() {
    in_database!("duydas_s_late", |config| {
        is_written_meanwhile(config, "DELETE FROM channel_members", None);
    });
    in_database!("duydas_s_late_reply", |config| {
        let lock = "SELECT 1 FROM channel_members FOR UPDATE";
        is_written_meanwhile(config, lock, Some(9));
    });
}

#[test]
fn a_message_that_was_not_finished_leaves_nothing() {
    in_database!("duydas_s_broken", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::send_message(connection, ada, channel, [1; 16], "bir", LONGEST).expect("sent");
        // The database refuses it at the message, when the number is raised and the event is made.
        connection
            .batch("ALTER TABLE messages ADD CHECK (content <> 'iki')")
            .expect("a rule");
        let refused = store::send_message(connection, ada, channel, [2; 16], "iki", LONGEST);
        assert!(
            matches!(refused, Err(StoreError::Database(_))),
            "{refused:?}"
        );
        is_whole(connection, channel, 1);
        // The channel is locked by someone else, and the writer's connection is ended while it
        // waits.
        let mut lock = connection.begin(Isolation::ReadCommitted).expect("begun");
        lock.batch("SELECT 1 FROM channels FOR UPDATE")
            .expect("locked");
        thread::scope(|scope| {
            let writer = scope.spawn(move || {
                let connection = &mut open(config);
                let sent = store::send_message(connection, ada, channel, [3; 16], "üç", LONGEST);
                (sent, connection.is_open())
            });
            waiting(
                config,
                "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            );
            let (sent, open) = writer.join().expect("no panic");
            assert!(matches!(sent, Err(StoreError::Database(_))) && !open);
        });
        lock.rollback().expect("undone");
        is_whole(connection, channel, 1);
        let sent =
            store::send_message(connection, ada, channel, [3; 16], "üç", LONGEST).expect("sent");
        assert_eq!((sent.sequence, sent.new), (2, true));
        is_whole(connection, channel, 2);
    });
}

#[test]
fn a_user_has_to_be_there() {
    in_database!("duydas_s_nobody", |config| {
        let connection = &mut open(config);
        let made = store::create_channel(connection, 99, "genel");
        assert!(matches!(made, Err(StoreError::Database(_))), "{made:?}");
        let rows = connection
            .query("SELECT 1 FROM channels", &[])
            .expect("rows");
        assert!(rows.is_empty());
        assert_eq!(store::channels(connection, 99).expect("channels"), []);
        assert_eq!(migrate(connection, MIGRATIONS).expect("up to date"), 0);
    });
}

#[test]
fn a_message_that_cannot_be_one_is_refused() {
    in_database!("duydas_s_content", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for (content, reason) in [
            ("  \n", ContentError::Empty),
            ("a\0", ContentError::Character),
            ("dokuz ba", ContentError::TooLong),
        ] {
            let refused = store::send_message(connection, ada, channel, [1; 16], content, 7);
            assert!(
                matches!(refused, Err(StoreError::Content(error)) if error == reason),
                "{refused:?}"
            );
        }
        is_whole(connection, channel, 0);
        let sent = store::send_message(connection, ada, channel, [1; 16], "yedi ba", 7);
        assert!(sent.expect("sent").new);
        // One that is written stays an answer if the limit is lowered later.
        let again = store::send_message(connection, ada, channel, [1; 16], "yedi ba", 3);
        assert_eq!(again.expect("sent").sequence, 1);
        is_whole(connection, channel, 1);
    });
}

#[test]
fn someone_who_never_stops_writing_can_be_taken_out() {
    in_database!("duydas_s_flood", |config| {
        const WRITERS: usize = 8;
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let (began, has_begun) = mpsc::channel();
        let stop = &AtomicBool::new(false);
        thread::scope(|scope| {
            for writer in 0..WRITERS {
                let began = began.clone();
                scope.spawn(move || {
                    let connection = &mut open(config);
                    for n in 0..u32::MAX {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut id = [writer as u8; 16];
                        id[..4].copy_from_slice(&n.to_be_bytes());
                        match store::send_message(connection, ada, channel, id, "x", LONGEST) {
                            Ok(_) => _ = began.send(()),
                            Err(StoreError::NotAllowed) => return,
                            Err(error) => panic!("{error}"),
                        }
                    }
                });
            }
            let begun = (0..3 * WRITERS).all(|_| has_begun.recv_timeout(PATIENCE).is_ok());
            let removed = store::remove_member(connection, channel, ada);
            // Otherwise the writers would go on for ever, and this would not fail.
            stop.store(!begun || !matches!(removed, Ok(true)), Ordering::Relaxed);
            assert!(begun, "too few messages");
            assert!(removed.expect("out"));
        });
        let last = connection
            .query("SELECT last_sequence FROM channels", &[])
            .expect("rows");
        let last: i64 = last.get(0).expect("a row").get(0).expect("a number");
        is_whole(connection, channel, last);
    });
}

#[test]
fn an_event_whose_message_is_gone_keeps_nobody_from_the_next() {
    in_database!("duydas_s_gone", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for n in 1..=3_u8 {
            store::send_message(connection, ada, channel, [n; 16], "x", LONGEST).expect("sent");
        }
        connection
            .batch("DELETE FROM messages WHERE sequence = 2")
            .expect("deleted");
        let events = store::events_after(connection, ada, channel, 0, ALL).expect("events");
        let there: Vec<_> = events
            .iter()
            .map(|e| match &e.kind {
                Some(EventKind::MessageDeleted(deleted)) => (e.sequence, Some(deleted.sequence)),
                Some(EventKind::MessageCreated(_)) => (e.sequence, None),
                _ => panic!("neither"),
            })
            .collect();
        assert_eq!(there, [(1, None), (2, Some(2)), (3, None)]);
        let history = store::messages_before(connection, ada, channel, i64::MAX, ALL);
        let numbers: Vec<_> = history.expect("messages").iter().map(|m| m.0).collect();
        assert_eq!(numbers, [3, 1]);
    });
}

/// How many entries of indexes and rows of tables the database has read for events and messages.
fn read(connection: &mut Connection) -> i64 {
    // What this connection has read is counted once it says so.
    connection
        .batch("SELECT pg_stat_force_next_flush()")
        .expect("counted");
    let sql = "SELECT (SELECT sum(idx_tup_read) FROM pg_stat_user_indexes
                 WHERE relname IN ('events', 'messages', 'deletions', 'reaction_events', 'reactions'))::bigint
             + (SELECT sum(seq_tup_read) FROM pg_stat_user_tables
                 WHERE relname IN ('events', 'messages', 'deletions', 'reaction_events', 'reactions'))::bigint";
    let rows = connection.query(sql, &[]).expect("rows");
    rows.get(0).expect("a row").get(0).expect("a number")
}

/// The answers would be the same if the database read all of the channel each time.
#[test]
fn no_more_is_read_than_is_asked_for() {
    in_database!("duydas_s_page", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        connection
            .batch(
                "ALTER TABLE events SET (autovacuum_enabled = false);
                 ALTER TABLE messages SET (autovacuum_enabled = false);
                 UPDATE channels SET last_sequence = 30000;
                 INSERT INTO events
                     SELECT id, n, CASE WHEN n > 29000 THEN 2 WHEN n > 28000 THEN 3 ELSE 1 END
                 FROM channels, generate_series(1, 30000) AS n;
                 INSERT INTO deletions SELECT id, n, 1 FROM channels, generate_series(29001, 30000) AS n;
                 INSERT INTO messages SELECT channels.id, n, users.id, gen_random_uuid(), now(), 'x'
                 FROM channels, users, generate_series(1, 29000) AS n;
                 ALTER TABLE reactions SET (autovacuum_enabled = false);
                 ALTER TABLE reaction_events SET (autovacuum_enabled = false);
                 INSERT INTO reactions SELECT channels.id, n, 'a', users.id
                 FROM channels, users, generate_series(1, 29000) AS n;
                 INSERT INTO reaction_events SELECT channels.id, n, n - 28000, 'a', users.id
                 FROM channels, users, generate_series(28001, 29000) AS n",
            )
            .expect("messages");
        // Without knowing anything about the tables, as after a restored backup, and with.
        for known in [false, true] {
            if known {
                connection.batch("ANALYZE").expect("known");
            }
            for plans in [
                "SET plan_cache_mode = force_custom_plan",
                "SET plan_cache_mode = force_generic_plan",
            ] {
                connection.batch(plans).expect("set");
                for most in [1, 50, u32::MAX] {
                    let rows = most.min(ALL) as i64;
                    let before = read(connection);
                    let events = store::events_after(connection, ada, channel, 9000, most);
                    assert_eq!(events.expect("events").len() as i64, rows);
                    let between = read(connection);
                    let messages = store::messages_before(connection, ada, channel, 28_000, most);
                    assert_eq!(messages.expect("messages").len() as i64, rows);
                    let after = read(connection);
                    let what = format!("{plans}, known: {known}, {most} asked for");
                    let deletions = store::events_after(connection, ada, channel, 29_000, most);
                    assert_eq!(deletions.expect("events").len() as i64, rows);
                    let last = read(connection);
                    assert_eq!(last - after, 2 * rows, "{what}: with what they are about");
                    // Whose it is and how many there are is looked up too, each on its own.
                    let changes = store::events_after(connection, ada, channel, 28_000, most);
                    assert_eq!(changes.expect("events").len() as i64, rows);
                    let then = read(connection);
                    // Such an event has no message of its own, but here there is one.
                    assert_eq!(then - last, 6 * rows, "{what}: with the reactions");
                    let between_two = (20_001, 20_000 + rows);
                    let there = store::reactions(connection, ada, channel, between_two);
                    assert_eq!(there.expect("reactions").len() as i64, rows);
                    assert_eq!(read(connection) - then, rows, "{what}: for a page");
                    // An event is read together with its message.
                    assert_eq!(
                        [between - before, after - between],
                        [2 * rows, rows],
                        "{what}"
                    );
                }
            }
        }
    });
}

/// A thousand people put the same emoji under the same message. They are
/// not counted anew for each event.
#[test]
fn reactions_are_counted_once_for_all_events() {
    in_database!("duydas_s_counted", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::send_message(connection, ada, channel, [1; 16], "x", LONGEST).expect("sent");
        connection
            .batch(
                "INSERT INTO users (name, password)
                     SELECT 'u' || n, 'x' FROM generate_series(1, 999) AS n;
                 INSERT INTO reactions SELECT channels.id, 1, 'a', users.id FROM channels, users;
                 INSERT INTO events SELECT id, n, 3 FROM channels, generate_series(2, 1001) AS n;
                 INSERT INTO reaction_events
                     SELECT channels.id, 1 + row_number() OVER (), 1, 'a', users.id
                     FROM channels, users;
                 UPDATE channels SET last_sequence = 1001;
                 ANALYZE",
            )
            .expect("reactions");
        let before = read(connection);
        let events = store::events_after(connection, ada, channel, 1, ALL).expect("events");
        let after = read(connection);
        assert_eq!(events.len(), ALL as usize);
        assert!(events.iter().all(|event| matches!(
            &event.kind,
            Some(EventKind::ReactionChanged(changed)) if changed.count == 1000 && changed.added
        )));
        // Few for each event, and once all who put it there.
        let most = 1000 + 10 * i64::from(ALL);
        assert!(after - before <= most, "{}", after - before);
    });
}

#[test]
fn the_logs_keep_their_name_until_they_are_copied() {
    in_database!("duydas_s_named", |config| {
        let name = |config| store::log_id(&mut open(config)).expect("a name");
        let first = name(config);
        open(config).batch("VACUUM FULL logs").expect("done");
        assert_eq!(name(config), first);

        // What `pg_restore --clean` does: the same rows in a table that is made anew.
        let again = "ALTER TABLE logs RENAME TO before; \
                     CREATE TABLE logs (LIKE before INCLUDING ALL); \
                     INSERT INTO logs SELECT * FROM before; DROP TABLE before";
        open(config).batch(again).expect("made anew");
        let restored = name(config);
        assert_ne!(restored, first);
        let first = restored;

        let maker = &mut open(&common::config().expect("there is one"));
        maker
            .batch("DROP DATABASE IF EXISTS duydas_s_named_2")
            .expect("none");
        maker
            .batch("CREATE DATABASE duydas_s_named_2 TEMPLATE duydas_s_named")
            .expect("a copy");
        let mut copy = config.clone();
        copy.database = "duydas_s_named_2".to_owned();
        let second = name(&copy);
        assert_ne!(second, first);
        assert_eq!(name(&copy), second);
        assert_eq!(name(config), first);
        let third = store::new_log(&mut open(&copy)).expect("another");
        assert_ne!(third, second);
        assert_eq!(name(&copy), third);
        maker.batch("DROP DATABASE duydas_s_named_2").expect("gone");
    });
}
