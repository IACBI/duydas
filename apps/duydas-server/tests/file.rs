//! Files in messages against a real PostgreSQL (ADR 0106), as in `store.rs`.

mod common;

use std::sync::Barrier;
use std::thread;
use std::time::Duration;

use common::{in_database, open, waiting};
use duydas_core::permissions::Permissions;
use duydas_core::{ContentError, PIECE_BYTES};
use duydas_postgres::{Connection, Isolation, migrate};
use duydas_proto::v1::{EventKind, File};
use duydas_server::file::{self, FileError, MOST_WAITING, Room, UPLOAD_WITHIN, Upload};
use duydas_server::store::{self, Draft, Sent, StoreError};
use duydas_server::{ban, manage, role};

const PIECE: usize = PIECE_BYTES as usize;
const ROOM: Room = Room {
    longest: 4 << 20,
    all: 1 << 40,
};
const LONGEST: usize = 100;
const LOCKED: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";
const BOTH_LOCKED: &str = "SELECT count(*) - 1 FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

/// Something that is not the same in any two pieces.
fn content(bytes: usize) -> Vec<u8> {
    (0..bytes)
        .map(|at| (at * 7 / 5 + at / PIECE) as u8)
        .collect()
}

/// A user who is in a channel, without which nobody can send a file.
fn user(connection: &mut Connection) -> i64 {
    let user = common::user(connection);
    store::create_channel(connection, user, "own").expect("a channel");
    user
}

fn begin(
    connection: &mut Connection,
    user: i64,
    id: u8,
    name: &str,
    bytes: usize,
) -> Result<Upload, FileError> {
    file::begin(connection, user, [id; 16], name, bytes as u64, ROOM)
}

/// Uploads a whole file.
fn upload(connection: &mut Connection, user: i64, id: u8, name: &str, content: &[u8]) -> i64 {
    let begun = begin(connection, user, id, name, content.len()).expect("begun");
    for (number, piece) in content.chunks(PIECE).enumerate() {
        file::add_piece(connection, user, begun.file, number as i64, piece).expect("taken");
    }
    begun.file
}

fn send(
    connection: &mut Connection,
    author: i64,
    channel: i64,
    id: u8,
    content: &str,
    files: &[i64],
) -> Result<(Sent, Vec<File>), StoreError> {
    let draft = Draft {
        author,
        channel,
        send_id: [id; 16],
        content,
        reply_to: None,
        files,
    };
    store::send(connection, draft, LONGEST)
}

fn no_file<T: std::fmt::Debug>(result: Result<T, StoreError>) {
    assert!(matches!(result, Err(StoreError::NoFile)), "{result:?}");
}

fn not_allowed<T: std::fmt::Debug>(result: Result<T, FileError>) {
    assert!(matches!(result, Err(FileError::NotAllowed)), "{result:?}");
}

fn invalid<T: std::fmt::Debug>(result: Result<T, FileError>) {
    assert!(matches!(result, Err(FileError::Invalid)), "{result:?}");
}

fn count(connection: &mut Connection, sql: &'static str) -> i64 {
    let rows = connection.query(sql, &[]).expect("rows");
    rows.get(0).expect("a row").get(0).expect("a number")
}

const PIECES: &str = "SELECT count(*) FROM file_pieces";
const FILES: &str = "SELECT count(*) FROM files";

/// How much room is taken, which is what the files take together.
fn taken(connection: &mut Connection) -> i64 {
    let together = "SELECT coalesce(sum(room), 0)::bigint FROM files";
    let taken = count(connection, "SELECT taken FROM file_room");
    assert_eq!(taken, count(connection, together));
    taken
}

#[test]
fn a_file_comes_piece_by_piece_and_goes_the_same_way() {
    in_database!("duydas_f_pieces", |config| {
        let connection = &mut open(config);
        let [ada, bob] = [user(connection), user(connection)];
        let all = content(2 * PIECE + 5);
        let begun = begin(connection, ada, 1, "tatil 日本.png", all.len()).expect("begun");
        assert_eq!(begun.pieces, 0);
        let pieces: Vec<&[u8]> = all.chunks(PIECE).collect();
        let mut add = |user, number, piece: &[u8]| {
            file::add_piece(connection, user, begun.file, number, piece)
        };
        // In order, as long as they have to be, and only from whoever began.
        invalid(add(ada, 1, pieces[1]));
        invalid(add(ada, 0, &pieces[0][1..]));
        invalid(add(ada, -1, pieces[0]));
        not_allowed(add(bob, 0, pieces[0]));
        add(ada, 0, pieces[0]).expect("taken");
        // Once more, as its answer was lost. It is as it was.
        add(ada, 0, b"").expect("taken before");
        invalid(add(ada, 1, pieces[2]));

        // An app that was closed goes on where it was.
        let again = begin(connection, ada, 1, "başka ad", all.len()).expect("goes on");
        assert_eq!((again.file, again.pieces), (begun.file, 1));
        invalid(begin(connection, ada, 1, "tatil 日本.png", all.len() + 1));
        let other = begin(connection, bob, 1, "tatil 日本.png", all.len()).expect("another");
        assert_ne!(other.file, begun.file);

        for (number, piece) in [(1, pieces[1]), (2, pieces[2])] {
            file::add_piece(connection, ada, begun.file, number, piece).expect("taken");
        }
        invalid(file::add_piece(connection, ada, begun.file, 3, b"x"));
        invalid(file::add_piece(connection, ada, begun.file, 3, b""));
        for (number, piece) in (0..).zip(&pieces) {
            let there = file::piece(connection, ada, begun.file, number).expect("there");
            assert!(there == *piece, "{number}");
            // Nobody else gets it before it is in a message.
            not_allowed(file::piece(connection, bob, begun.file, number));
        }
        for number in [-1, 3, i64::MAX] {
            not_allowed(file::piece(connection, ada, begun.file, number));
        }
        not_allowed(file::piece(connection, ada, i64::MAX, 0));
        let name = "SELECT count(*) FROM files WHERE name = 'tatil 日本.png'";
        assert_eq!(count(connection, name), 2);
    });
}

#[test]
fn only_so_much_is_taken() {
    in_database!("duydas_f_room", |config| {
        let connection = &mut open(config);
        let [ada, bob] = [user(connection), user(connection)];
        for name in ["", "a/b", "a\nb", "..", " a"] {
            invalid(begin(connection, ada, 1, name, 1));
        }
        let long = file::begin(connection, ada, [1; 16], "a", ROOM.longest + 1, ROOM);
        assert!(matches!(long, Err(FileError::TooLong)), "{long:?}");
        let most = file::begin(
            connection,
            ada,
            [1; 16],
            "a",
            u64::MAX,
            Room {
                longest: u64::MAX,
                all: u64::MAX,
            },
        );
        assert!(matches!(most, Err(FileError::TooLong)), "{most:?}");
        let none = file::begin(
            connection,
            ada,
            [1; 16],
            "a",
            0,
            Room { longest: 0, ..ROOM },
        );
        assert!(matches!(none, Err(FileError::NoRole)), "{none:?}");

        // What is said to come counts, not only what is there.
        let small = Room {
            longest: 10_000,
            all: 15_000,
        };
        let mut begin_small = |user, id: u8, bytes| {
            file::begin(connection, user, [id; 16], "a", bytes, small).map(|upload| upload.pieces)
        };
        begin_small(ada, 1, 10_000).expect("room");
        let full = begin_small(bob, 1, 5001);
        assert!(matches!(full, Err(FileError::NoRoom)), "{full:?}");
        begin_small(bob, 1, 5000).expect("just fits");
        begin_small(ada, 1, 10_000).expect("it is there already");
        assert_eq!(taken(connection), 15_000);
        // One without content is not there for nothing.
        begin(connection, bob, 2, "a", 0).expect("room");
        assert_eq!(taken(connection), 15_000 + 4096);

        for id in 2..=MOST_WAITING as u8 {
            begin(connection, ada, id, "a", 0).expect("room");
        }
        let many = begin(connection, ada, 99, "a", 0);
        assert!(matches!(many, Err(FileError::TooMany)), "{many:?}");
        begin(connection, ada, 2, "a", 0).expect("it is there already");
        begin(connection, bob, 99, "a", 0).expect("that is someone else");

        // Those in messages do not count.
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let first = begin(connection, ada, 2, "a", 0).expect("there").file;
        send(connection, ada, channel, 1, "", &[first]).expect("sent");
        begin(connection, ada, 99, "a", 0).expect("room again");

        let stranger = common::user(connection);
        let no = begin(connection, stranger, 1, "a", 0);
        assert!(matches!(no, Err(FileError::NoRole)), "{no:?}");
        for permission in [Permissions::SEND_MESSAGES, Permissions::ATTACH_FILES] {
            role::set(connection, "everyone", permission).expect("set");
            let no = begin(connection, bob, 99, "a", 0);
            assert!(matches!(no, Err(FileError::NoRole)), "{no:?}");
        }
    });
}

/// Two that begin at the same time do not both get the last room.
#[test]
fn the_last_room_is_given_once() {
    in_database!("duydas_f_last", |config| {
        let connection = &mut open(config);
        // One user's uploads begin one after the other anyway.
        let users = [(); 4].map(|()| user(connection));
        let room = Room {
            longest: 10_000,
            all: 10_000,
        };
        for round in 0..20_u8 {
            let empty = "DELETE FROM files; UPDATE file_room SET taken = 0";
            connection.batch(empty).expect("none");
            let ready = &Barrier::new(4);
            let begun = thread::scope(|scope| {
                let all: Vec<_> = users
                    .into_iter()
                    .map(|user| {
                        scope.spawn(move || {
                            let connection = &mut open(config);
                            ready.wait();
                            file::begin(connection, user, [1; 16], "a", 6000, room).is_ok()
                        })
                    })
                    .collect();
                let all = all
                    .into_iter()
                    .map(|thread| thread.join().expect("no panic"));
                all.filter(|begun| *begun).count()
            });
            assert_eq!(begun, 1, "{round}");
        }
    });
}

#[test]
fn a_message_has_files() {
    in_database!("duydas_f_message", |config| {
        let connection = &mut open(config);
        let [ada, bob, cem] = [user(connection), user(connection), user(connection)];
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let other = store::create_channel(connection, ada, "öteki").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        let all = content(PIECE + 1);
        let long = upload(connection, ada, 1, "uzun.bin", &all);
        let short = upload(connection, ada, 2, "kısa.txt", b"selam");
        let empty = upload(connection, ada, 3, "boş", b"");
        let bobs = upload(connection, bob, 1, "bob", b"bob");
        let half = begin(connection, ada, 4, "yarım", PIECE + 1)
            .expect("begun")
            .file;
        file::add_piece(connection, ada, half, 0, &all[..PIECE]).expect("taken");

        for (n, files) in (1..).zip([
            vec![short, short],
            vec![short, bobs],
            vec![short, half],
            vec![short, i64::MAX],
            vec![0],
            vec![i64::MIN],
        ]) {
            no_file(send(connection, ada, channel, n, "x", &files));
        }
        let nothing = send(connection, ada, channel, 9, "", &[]);
        assert!(
            matches!(nothing, Err(StoreError::Content(ContentError::Empty))),
            "{nothing:?}"
        );
        let too_long = send(
            connection,
            ada,
            channel,
            9,
            &"x".repeat(LONGEST + 1),
            &[short],
        );
        assert!(
            matches!(too_long, Err(StoreError::Content(_))),
            "{too_long:?}"
        );

        // In the order that the author wants.
        let order = [short, long, empty];
        let (sent, files) = send(connection, ada, channel, 1, "", &order).expect("sent");
        assert_eq!((sent.sequence, sent.new), (1, true));
        let expected = [
            (short, "kısa.txt", 5),
            (long, "uzun.bin", PIECE + 1),
            (empty, "boş", 0),
        ];
        let expected = expected.map(|(id, name, bytes)| File {
            id: id.cast_unsigned(),
            name: name.to_owned(),
            bytes: bytes as u64,
        });
        assert_eq!(files, expected);
        // Once more, as the answer was lost.
        let (again, _) = send(connection, ada, channel, 1, "", &order).expect("sent before");
        assert_eq!((again.sequence, again.new), (1, false));
        // Each file is in one message.
        no_file(send(connection, ada, channel, 2, "x", &[long]));
        // It is told of all the same: whoever sent the message may not know that it arrived.
        let there = begin(connection, ada, 1, "uzun.bin", all.len()).expect("there");
        assert_eq!((there.file, there.pieces), (long, 2));
        not_allowed(file::add_piece(connection, ada, long, 0, &all[..PIECE]));
        send(connection, ada, channel, 2, "metin", &[]).expect("sent");
        let last = upload(connection, ada, 5, "son", b"son");
        send(connection, ada, channel, 3, "son", &[last]).expect("sent");

        // The history and the log say it. The tests of the gateway read the log for all.
        let history = store::messages_before(connection, bob, channel, i64::MAX, 50);
        let history = history.expect("read");
        let events = store::events_after(connection, bob, channel, 0, 50).expect("read");
        let of = |event: &duydas_proto::v1::Event| match &event.kind {
            Some(EventKind::MessageCreated(message)) => message.files.clone(),
            other => panic!("{other:?}"),
        };
        let last = File {
            id: last.cast_unsigned(),
            name: "son".to_owned(),
            bytes: 3,
        };
        let want = [expected.to_vec(), vec![], vec![last]];
        let read: Vec<_> = events.iter().map(of).collect();
        assert_eq!(read, want);
        let read: Vec<_> = history.iter().rev().map(|(_, m)| m.files.clone()).collect();
        assert_eq!(read, want);

        // Whoever is in the channel gets them, and nobody else.
        for (number, piece) in (0..).zip(all.chunks(PIECE)) {
            for user in [ada, bob] {
                let there = file::piece(connection, user, long, number).expect("there");
                assert!(there == piece);
            }
            not_allowed(file::piece(connection, cem, long, number));
        }
        store::add_member(connection, other, cem).expect("in");
        not_allowed(file::piece(connection, cem, long, 0));
        // Not even the author, once they are not in it any more.
        store::remove_member(connection, channel, ada).expect("out");
        not_allowed(file::piece(connection, ada, long, 0));
    });
}

#[test]
fn a_role_lets_users_send_files() {
    in_database!("duydas_f_role", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let file = upload(connection, ada, 1, "a", b"a");
        for (permissions, writes) in [
            (Permissions::SEND_MESSAGES, true),
            (Permissions::ATTACH_FILES, false),
        ] {
            role::set(connection, "everyone", permissions).expect("set");
            let no = send(connection, ada, channel, 1, "x", &[file]);
            assert!(matches!(no, Err(StoreError::NoRole)), "{no:?}");
            let id = 2 + u8::from(writes);
            let without = send(connection, ada, channel, id, "x", &[]);
            assert_eq!(without.is_ok(), writes, "{without:?}");
        }
        let both = Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
        role::set(connection, "everyone", both).expect("set");
        send(connection, ada, channel, 1, "x", &[file]).expect("sent");
    });
}

/// It waits for the first message, and then the file is in that one.
#[test]
fn a_file_cannot_get_into_two_messages_at_once() {
    in_database!("duydas_f_once", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let [first, second] = ["bir", "iki"]
            .map(|name| store::create_channel(connection, ada, name).expect("a channel"));
        let [a, b] = [1, 2].map(|id| upload(connection, ada, id, "a", b"a"));
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        other
            .batch("SELECT FROM files ORDER BY id FOR UPDATE")
            .expect("locked");
        thread::scope(|scope| {
            let sends = [(first, [a, b]), (second, [b, a])].map(|(channel, files)| {
                scope.spawn(move || {
                    let connection = &mut open(config);
                    send(connection, ada, channel, channel as u8, "x", &files)
                })
            });
            waiting(config, BOTH_LOCKED);
            other.commit().expect("released");
            let sent = sends.map(|send| send.join().expect("no panic"));
            assert_eq!(sent.iter().filter(|sent| sent.is_ok()).count(), 1);
            let not = sent.into_iter().find(Result::is_err).expect("one");
            no_file(not);
        });
    });
}

/// Whoever waits for one of them does not hold any that comes after it, or two could wait for each
/// other for ever.
#[test]
fn files_are_locked_in_the_order_of_their_numbers() {
    in_database!("duydas_f_order", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "bir").expect("a channel");
        let [a, b] = [1, 2].map(|id| upload(connection, ada, id, "a", b"a"));
        // The database finds it after the other one now.
        let later = "UPDATE files SET name = 'c' WHERE id = $1";
        connection.execute(later, &[a.into()]).expect("changed");
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT FROM files WHERE id = $1 FOR UPDATE NOWAIT";
        other.query(lock, &[a.into()]).expect("locked");
        thread::scope(|scope| {
            let sent = scope.spawn(|| {
                let connection = &mut open(config);
                // It finds them in the order in which they lie, as it may do at any time.
                let plan = "SET enable_indexscan = off; SET enable_bitmapscan = off;
                     SET enable_indexonlyscan = off";
                connection.batch(plan).expect("set");
                send(connection, ada, channel, 1, "x", &[b, a])
            });
            waiting(config, LOCKED);
            let is_free = other.query(lock, &[b.into()]).is_ok();
            drop(other);
            sent.join().expect("no panic").expect("sent");
            assert!(is_free);
        });
    });
}

#[test]
fn a_deleted_message_leaves_no_files() {
    in_database!("duydas_f_deleted", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let gone = upload(connection, ada, 1, "gizli.txt", &content(PIECE + 1));
        let stays = upload(connection, ada, 2, "kalır", b"stays");
        send(connection, ada, channel, 1, "x", &[gone]).expect("sent");
        send(connection, ada, channel, 2, "x", &[stays]).expect("sent");
        manage::delete_message(connection, ada, channel, 1).expect("deleted");
        // At once, also for the author, who can have a new one with the same number.
        not_allowed(file::piece(connection, ada, gone, 0));
        not_allowed(file::add_piece(connection, ada, gone, 0, b""));
        no_file(send(connection, ada, channel, 3, "x", &[gone]));
        let name = "SELECT count(*) FROM files WHERE name = 'gizli.txt'";
        assert_eq!(count(connection, name), 0);
        let anew = begin(connection, ada, 1, "yeni", 0).expect("begun");
        assert_ne!(anew.file, gone);

        assert_eq!(count(connection, PIECES), 3);
        assert!(!file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept"));
        assert_eq!(count(connection, PIECES), 1);
        assert_eq!(count(connection, FILES), 2);
        assert_eq!(
            file::piece(connection, ada, stays, 0).expect("there"),
            b"stays"
        );
    });
}

#[test]
fn an_upload_can_be_given_up() {
    in_database!("duydas_f_give_up", |config| {
        let connection = &mut open(config);
        let [ada, bob] = [user(connection), user(connection)];
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let half = begin(connection, ada, 1, "a", PIECE + 1)
            .expect("begun")
            .file;
        file::add_piece(connection, ada, half, 0, &content(PIECE)).expect("taken");
        let sent = upload(connection, ada, 2, "b", b"b");
        send(connection, ada, channel, 1, "x", &[sent]).expect("sent");
        not_allowed(file::give_up(connection, bob, half));
        // One in a message goes only with it.
        not_allowed(file::give_up(connection, ada, sent));
        file::give_up(connection, ada, half).expect("given up");
        not_allowed(file::give_up(connection, ada, half));
        not_allowed(file::add_piece(connection, ada, half, 1, b"x"));
        not_allowed(file::piece(connection, ada, half, 0));
        for id in 10..10 + MOST_WAITING as u8 {
            begin(connection, ada, id, "a", 0).expect("it does not count any more");
        }
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");
        assert_eq!(count(connection, PIECES), 1);
    });
}

#[test]
fn an_upload_ends_if_nothing_comes() {
    in_database!("duydas_f_sweep", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let sent = upload(connection, ada, 1, "a", b"a");
        send(connection, ada, channel, 1, "x", &[sent]).expect("sent");
        let old = upload(connection, ada, 2, "b", b"b");
        let goes_on = begin(connection, ada, 4, "d", 1).expect("begun").file;
        connection
            .batch("UPDATE files SET changed_at = now() - interval '25 hours'")
            .expect("older");
        // Only what comes makes it last, not the wish.
        begin(connection, ada, 2, "b", 1).expect("there");
        file::add_piece(connection, ada, goes_on, 0, b"d").expect("taken");
        let resumed = upload(connection, ada, 3, "c", b"c");
        let empty = begin(connection, ada, 5, "e", 0).expect("begun").file;
        let nothing = begin(connection, ada, 6, "f", 1).expect("begun").file;
        connection
            .batch("UPDATE files SET changed_at = changed_at - interval '61 minutes'")
            .expect("older");
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");
        for file in [sent, resumed, goes_on] {
            file::piece(connection, ada, file, 0).expect("there");
        }
        not_allowed(file::piece(connection, ada, old, 0));
        // One of which not even the first piece came is over sooner.
        not_allowed(file::add_piece(connection, ada, nothing, 0, b"f"));
        assert_eq!(count(connection, FILES), 4);
        assert_eq!(taken(connection), 4 * 4096);
        file::give_up(connection, ada, empty).expect("given up");
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");

        // Long ones go bit by bit.
        let sql = "INSERT INTO files (user_id, upload_id, name, bytes, room, pieces, is_gone)
                 SELECT id, gen_random_uuid(), '', 0, 0, 100, true FROM users;
             INSERT INTO file_pieces (file_id, number, content)
                 SELECT id, number, '' FROM files, generate_series(0, 99) AS number WHERE is_gone";
        connection.batch(sql).expect("written");
        assert!(file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept"));
        assert_eq!(count(connection, FILES), 4);
        assert!(!file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept"));
        assert_eq!(
            (count(connection, FILES), count(connection, PIECES)),
            (3, 3)
        );
        file::sweep(connection, Duration::ZERO, ROOM.longest).expect("swept");
        assert_eq!(
            (count(connection, FILES), count(connection, PIECES)),
            (1, 1)
        );
        assert_eq!(taken(connection), 4096);
    });
}

/// The operator allows less than before, or nothing at all.
#[test]
fn an_upload_that_is_too_long_by_now_ends() {
    in_database!("duydas_f_less", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let [long, short, empty] = [(1, 101), (2, 100), (3, 0)].map(|(id, bytes)| {
            let content = content(bytes);
            upload(connection, ada, id, "a", &content)
        });
        file::sweep(connection, UPLOAD_WITHIN, 100).expect("swept");
        not_allowed(file::piece(connection, ada, long, 0));
        file::piece(connection, ada, short, 0).expect("there");
        assert_eq!(count(connection, FILES), 2);
        file::sweep(connection, UPLOAD_WITHIN, 0).expect("swept");
        not_allowed(file::give_up(connection, ada, empty));
        assert_eq!((count(connection, FILES), taken(connection)), (0, 0));
    });
}

#[test]
fn whoever_is_taken_out_of_everything_has_no_uploads() {
    in_database!("duydas_f_out", |config| {
        let connection = &mut open(config);
        let [ada, bob, cem] = [user(connection), user(connection), user(connection)];
        let own = store::create_channel(connection, ada, "genel").expect("a channel");
        let sent = upload(connection, ada, 1, "a", b"a");
        send(connection, ada, own, 1, "x", &[sent]).expect("sent");
        for user in [ada, bob, cem] {
            upload(connection, user, 2, "b", b"b");
        }
        ban::ban(connection, ada).expect("banned");
        ban::remove(connection, bob).expect("removed");
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");
        let users = "SELECT count(*) FROM files WHERE user_id = (SELECT max(id) FROM users)";
        assert_eq!((count(connection, FILES), count(connection, users)), (2, 1));
        assert_eq!(taken(connection), 2 * 4096);
    });
}

/// The connection broke, and the app sends the piece once more before the server is done with it.
#[test]
fn a_piece_can_come_twice_at_once() {
    in_database!("duydas_f_twice", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let all = content(PIECE + 5);
        let begun = begin(connection, ada, 1, "a", all.len()).expect("begun");
        let mut other = open(config);
        let mut other = other.begin(Isolation::ReadCommitted).expect("begun");
        other.batch("SELECT FROM files FOR UPDATE").expect("locked");
        thread::scope(|scope| {
            let twice = [(); 2].map(|()| {
                let piece = &all[..PIECE];
                scope.spawn(|| file::add_piece(&mut open(config), ada, begun.file, 0, piece))
            });
            waiting(config, BOTH_LOCKED);
            other.commit().expect("released");
            for piece in twice {
                piece.join().expect("no panic").expect("taken");
            }
        });
        let upload = begin(connection, ada, 1, "a", all.len()).expect("goes on");
        assert_eq!(upload.pieces, 1);
        file::add_piece(connection, ada, begun.file, 1, &all[PIECE..]).expect("taken");
        for (number, piece) in all.chunks(PIECE).enumerate() {
            let there = file::piece(connection, ada, begun.file, number as i64);
            assert!(there.expect("there") == piece);
        }
    });
}

/// Both begin at once, and neither has been there before.
#[test]
fn an_upload_can_begin_twice_at_once() {
    in_database!("duydas_f_begins", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let mut other = open(config);
        let mut other = other.begin(Isolation::ReadCommitted).expect("begun");
        other.batch("SELECT FROM users FOR UPDATE").expect("locked");
        thread::scope(|scope| {
            let twice = [(); 2].map(|()| scope.spawn(|| begin(&mut open(config), ada, 1, "a", 5)));
            waiting(config, BOTH_LOCKED);
            other.commit().expect("released");
            let [one, two] = twice.map(|begun| begun.join().expect("no panic").expect("begun"));
            assert_eq!(one, two);
        });
        assert_eq!(count(connection, "SELECT count(*) FROM files"), 1);
    });
}

/// Both look for the message before either has written it, so the second finds its file taken.
#[test]
fn a_message_with_files_can_come_twice_at_once() {
    in_database!("duydas_f_sends", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let file = upload(connection, ada, 1, "a", b"a");
        let mut other = open(config);
        let mut other = other.begin(Isolation::ReadCommitted).expect("begun");
        other
            .batch("SELECT FROM channel_members FOR UPDATE")
            .expect("locked");
        thread::scope(|scope| {
            let twice = [(); 2]
                .map(|()| scope.spawn(|| send(&mut open(config), ada, channel, 1, "x", &[file])));
            waiting(config, BOTH_LOCKED);
            other.commit().expect("released");
            let twice = twice.map(|sent| sent.join().expect("no panic").expect("sent"));
            assert_eq!(twice.map(|(sent, _)| sent.sequence), [1, 1]);
        });
    });
}

/// Someone who is being taken out of everything begins an upload at that moment.
#[test]
fn an_upload_does_not_survive_its_user() {
    in_database!("duydas_f_survive", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let mut other = open(config);
        let mut going = other.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
        going.execute(lock, &[ada.into()]).expect("locked");
        thread::scope(|scope| {
            let begun = scope.spawn(|| begin(&mut open(config), ada, 1, "a", 1));
            waiting(config, LOCKED);
            let out = "DELETE FROM channel_members WHERE user_id = $1";
            going.execute(out, &[ada.into()]).expect("out");
            going.commit().expect("done");
            let begun = begun.join().expect("no panic");
            assert!(matches!(begun, Err(FileError::NoRole)), "{begun:?}");
        });
        assert_eq!((count(connection, FILES), taken(connection)), (0, 0));
    });
}

/// The room is still right if an upload begins while others are deleted.
#[test]
fn deleting_waits_for_an_upload_that_begins() {
    in_database!("duydas_f_counter", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let gone = upload(connection, ada, 1, "a", b"a");
        upload(connection, ada, 2, "b", &content(5000));
        file::give_up(connection, ada, gone).expect("given up");
        assert_eq!(taken(connection), 4096 + 5000);
        let mut other = open(config);
        let mut going = other.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM file_room FOR UPDATE";
        going.execute(lock, &[]).expect("locked");
        thread::scope(|scope| {
            let sweep = || file::sweep(&mut open(config), UPLOAD_WITHIN, ROOM.longest);
            let swept = scope.spawn(sweep);
            waiting(config, LOCKED);
            let begun = "INSERT INTO files (user_id, upload_id, name, bytes, room, changed_at)
                 VALUES ($1, gen_random_uuid(), 'c', 7000, 7000, clock_timestamp())";
            going.execute(begun, &[ada.into()]).expect("there");
            let more = "UPDATE file_room SET taken = taken + 7000";
            going.execute(more, &[]).expect("counted");
            going.commit().expect("done");
            swept.join().expect("no panic").expect("swept");
        });
        assert_eq!((count(connection, FILES), taken(connection)), (2, 12_000));
    });
}

/// What went on after the backup is not in it, and the content need not be in it at all.
#[test]
fn after_a_restored_backup_uploads_begin_anew() {
    in_database!("duydas_f_restored", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let [there, lost] = [1, 2].map(|id| {
            let content = content(5000);
            let file = upload(connection, ada, id, "a", &content);
            send(connection, ada, channel, id, "x", &[file]).expect("sent");
            file
        });
        let empty = upload(connection, ada, 3, "a", b"");
        send(connection, ada, channel, 3, "x", &[empty]).expect("sent");
        let half = begin(connection, ada, 4, "a", PIECE + 1)
            .expect("begun")
            .file;
        file::add_piece(connection, ada, half, 0, &content(PIECE)).expect("taken");
        assert_eq!(taken(connection), 2 * 5000 + 4096 + PIECE as i64 + 1);
        connection
            .execute("DELETE FROM file_pieces WHERE file_id = $1", &[lost.into()])
            .expect("not in the backup");
        store::new_log(connection).expect("other logs");
        file::piece(connection, ada, there, 0).expect("there");
        not_allowed(file::piece(connection, ada, lost, 0));
        let anew = begin(connection, ada, 4, "a", PIECE + 1).expect("begun");
        assert_eq!(anew.pieces, 0);
        assert_ne!(anew.file, half);
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");
        assert_eq!(taken(connection), 5000 + 4096 + PIECE as i64 + 1);
        // Deleting the message does not give back what the file did not take.
        manage::delete_message(connection, ada, channel, 2).expect("deleted");
        file::sweep(connection, UPLOAD_WITHIN, ROOM.longest).expect("swept");
        assert_eq!(taken(connection), 5000 + 4096 + PIECE as i64 + 1);
    });
}

/// Whoever may not write does not get to send files with the update.
#[test]
fn the_update_lets_those_send_files_who_may_write() {
    in_database!("duydas_f_update", |config| {
        let connection = &mut open(config);
        for (before, after) in [(2, 1026), (0, 0), (3, 1027), (1, 1)] {
            let old = "DROP SCHEMA public CASCADE; CREATE SCHEMA public";
            connection.batch(old).expect("empty");
            migrate(connection, &store::MIGRATIONS[..12]).expect("as before");
            let role = "UPDATE roles SET permissions = $1 WHERE is_everyone";
            connection
                .execute(role, &[i64::from(before).into()])
                .expect("set");
            let other = "INSERT INTO roles (name, permissions) VALUES ('yazar', 2)";
            connection.batch(other).expect("another role");
            assert_eq!(
                migrate(connection, &store::MIGRATIONS[..13]).expect("made"),
                1
            );
            let everyone = "SELECT permissions FROM roles WHERE is_everyone";
            assert_eq!(count(connection, everyone), after);
            let other = "SELECT permissions FROM roles WHERE NOT is_everyone";
            assert_eq!(count(connection, other), 2);
        }
    });
}
