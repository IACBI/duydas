//! The search against a real PostgreSQL (ADR 0112), as in `store.rs`.

mod common;

use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use common::wire::{Browser, Reply, Running};
use common::{in_database, open, user};
use duydas_core::search::Query;
use duydas_postgres::{Connection, Isolation};
use duydas_proto::Message;
use duydas_proto::requests::{FoundMessages, FoundPlace, Search};
use duydas_proto::v1::{Error, ErrorCode};
use duydas_server::account::{self, Tokens};
use duydas_server::authenticator::Given;
use duydas_server::file::{self, Room};
use duydas_server::manage;
use duydas_server::password::Stored;
use duydas_server::search::{self, Found, Place};
use duydas_server::serve::Rules;
use duydas_server::store::{self, Draft, StoreError};

const LONGEST: usize = 16 * 1024;

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    duydas_sys::crypto::fill_random(&mut bytes).expect("random");
    bytes
}

/// Sends a message with a file of each of these names.
fn send(connection: &mut Connection, author: i64, channel: i64, text: &str, files: &[&str]) -> i64 {
    let mut ids = Vec::new();
    for name in files {
        let room = Room {
            longest: 10,
            all: 1 << 20,
        };
        let begun = file::begin(connection, author, random(), name, 0, room).expect("begun");
        ids.push(begun.file);
    }
    let draft = Draft {
        author,
        channel,
        send_id: random(),
        content: text,
        reply_to: None,
        files: &ids,
    };
    let (sent, _) = store::send(connection, draft, LONGEST).expect("sent");
    sent.sequence
}

fn find(
    connection: &mut Connection,
    user: i64,
    text: &str,
    channel: Option<i64>,
    before: Option<Place>,
    most: u32,
) -> Result<Vec<Found>, StoreError> {
    let query = Query::new(text).expect("a query");
    search::find(connection, user, &query, channel, before, most)
}

/// The channels and numbers of what is found.
fn found(connection: &mut Connection, user: i64, text: &str) -> Vec<(i64, i64)> {
    let found = find(connection, user, text, None, None, 100).expect("a page");
    let places = found.iter().map(|it| (it.place.1, it.place.2));
    places.collect()
}

#[test]
fn messages_are_found_by_their_words() {
    in_database!("duydas_q_words", |config| {
        let connection = &mut open(config);
        let (ada, bob) = (user(connection), user(connection));
        let one = store::create_channel(connection, ada, "genel").expect("a channel");
        let two = store::create_channel(connection, ada, "oyun").expect("a channel");
        store::add_member(connection, one, bob).expect("in");
        for text in [
            "Kitabı ISPARTA'da aldım",
            "今日のニュースを検索する",
            "'; DROP TABLE messages; -- \\ : & | ! <-> \0x",
        ] {
            let text = text.replace('\0', "");
            send(connection, ada, one, &text, &[]);
        }
        send(
            connection,
            ada,
            two,
            "kitap 索検",
            &["Fatura-Şubat.pdf", "it's.txt"],
        );

        assert_eq!(found(connection, ada, "kitap"), [(two, 1), (one, 1)]);
        assert_eq!(found(connection, ada, "ısparta kitap"), [(one, 1)]);
        assert_eq!(found(connection, ada, "検索"), [(one, 2)]);
        assert_eq!(found(connection, ada, "索"), [(two, 1), (one, 2)]);
        assert_eq!(found(connection, ada, "drop table"), [(one, 3)]);
        // Nor does what looks like that language mean anything in what people look for.
        for text in [
            "'; DROP: & !table | \\ (x) <-> \0",
            "drop:* & #1 '",
            "!drop <2> table",
        ] {
            let there = found(connection, ada, text);
            let expected = if text.contains(['1', '2']) {
                &[][..]
            } else {
                &[(one, 3)]
            };
            assert_eq!(there, expected, "{text:?}");
        }
        // The channel is among the words, but nobody can look for it like that.
        assert_eq!(found(connection, ada, &format!("#{one}")), []);
        assert_eq!(found(connection, ada, "şubat fatura"), [(two, 1)]);
        assert_eq!(found(connection, ada, "kitap ankara"), []);
        // The whole message comes along.
        let all = find(connection, ada, "fatura", Some(two), None, 5).expect("a page");
        let message = &all[0].message;
        assert_eq!(
            (&*message.content, message.author_id),
            ("kitap 索検", ada as u64)
        );
        let names: Vec<_> = message.files.iter().map(|file| &*file.name).collect();
        assert_eq!(names, ["Fatura-Şubat.pdf", "it's.txt"]);
        assert_eq!(message.author_name, common::name_of(connection, ada));

        // Only where they are, also if the newest messages are enough for a page.
        assert_eq!(found(connection, bob, "kitap"), [(one, 1)]);
        let newest = find(connection, bob, "kitap", None, None, 1).expect("a page");
        assert_eq!(newest[0].place.1, one);
        let newest = find(connection, ada, "kitap", Some(one), None, 1).expect("a page");
        assert_eq!(newest[0].place.1, one);
        let elsewhere = find(connection, bob, "kitap", Some(two), None, 5);
        assert!(matches!(elsewhere, Err(StoreError::NotAllowed)));
        let elsewhere = find(connection, ada, "kitap", Some(one), None, 5).expect("a page");
        assert_eq!(elsewhere.len(), 1);
        manage::remove_member(connection, bob, one, bob, &mut None).expect("out");
        assert_eq!(found(connection, bob, "kitap"), []);

        // What is deleted leaves no word behind.
        manage::delete_message(connection, ada, two, 1).expect("deleted");
        assert_eq!(found(connection, ada, "kitap"), [(one, 1)]);
        let left = "SELECT count(words) FROM messages";
        let left = connection.query_optional(left, &[], |row| row.get::<i64>(0));
        assert_eq!(left.expect("a number"), Some(3));
    });
}

/// Whatever is in a message, it is written, and found by what is in it.
#[test]
fn every_message_can_be_written() {
    in_database!("duydas_q_every", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let all: Vec<char> = ('\u{1}'..=char::MAX)
            .filter(|c| Query::new(&c.to_string()).is_ok())
            .collect();
        // A part of them, with a space after each.
        for part in all.chunks(3000).step_by(4) {
            let text: String = part.iter().flat_map(|c| [*c, ' ']).collect();
            let sent = send(connection, ada, channel, &text, &[]);
            for c in [part[0], part[part.len() / 2], part[part.len() - 1]] {
                let there = found(connection, ada, &c.to_string());
                assert!(there.contains(&(channel, sent)), "U+{:04X}", u32::from(c));
            }
        }
        // As many words as there can be.
        let many = "a b ".repeat(LONGEST / 4);
        let last = send(connection, ada, channel, &many, &[]);
        assert!(found(connection, ada, "a b").contains(&(channel, last)));
        let long = "ğ".repeat(LONGEST / 2);
        let last = send(connection, ada, channel, &long, &[]);
        assert_eq!(found(connection, ada, &"g".repeat(200)), [(channel, last)]);
        // A name after them, in a script where the places of the characters count.
        for many in ["a ".repeat(LONGEST / 2), "検 ".repeat(LONGEST / 4)] {
            let last = send(connection, ada, channel, &many, &["全文検索機能.txt"]);
            assert_eq!(found(connection, ada, "検索機能")[0], (channel, last));
        }
        // Its parts, but not one after the other.
        let apart = send(connection, ada, channel, "索機 機能 検索", &[]);
        assert!(!found(connection, ada, "検索機能").contains(&(channel, apart)));
    });
}

/// Among the newest messages, and among all of those before them.
#[test]
fn what_is_found_comes_in_pages() {
    in_database!("duydas_q_pages", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let mut channels = Vec::new();
        for name in ["bir", "iki"] {
            channels.push(store::create_channel(connection, ada, name).expect("a channel"));
        }
        // Every third has the word `sık`, every 2500th has `seyrek`, and always two were written at
        // the same time.
        let fill = "WITH new AS (
                 SELECT c.id, n, now() - interval '1 day' + n * interval '1 second' AS at,
                     concat('x', CASE WHEN n % 3 = 0 THEN ' sık' END,
                         CASE WHEN n % 2500 = 0 THEN ' seyrek' END) AS content
                 FROM channels AS c, generate_series(1::bigint, 12500) AS n
             ), event AS (
                 INSERT INTO events (channel_id, sequence, kind) SELECT id, n, 1 FROM new
             )
             INSERT INTO messages
                 (channel_id, sequence, author_id, send_id, created_at, content, words)
             SELECT id, n, $1, gen_random_uuid(), at, content,
                 concat('#', id, ' ', translate(content, 'ı', 'i'))::tsvector FROM new";
        connection.execute(fill, &[ada.into()]).expect("filled");
        connection.batch("ANALYZE messages").expect("known");
        let (one, two) = (channels[0], channels[1]);
        let frequent = (1..=12500 / 3)
            .rev()
            .flat_map(|n| [(two, 3 * n), (one, 3 * n)]);
        let rare = (1..=5)
            .rev()
            .flat_map(|n| [(two, 2500 * n), (one, 2500 * n)]);
        let expected: [(&str, Vec<(i64, i64)>); 2] = [
            // Further back than what is looked through first.
            ("sık", frequent.take(4200).collect()),
            ("seyrek", rare.collect()),
        ];
        for (word, expected) in expected {
            let (mut places, mut before) = (Vec::new(), None);
            let most = if word == "sık" { 700 } else { 7 };
            while places.len() < expected.len() {
                let page = find(connection, ada, word, None, before, most).expect("a page");
                assert!(!page.is_empty(), "{places:?}");
                before = page.last().map(|last| last.place);
                places.extend(page.iter().map(|it| (it.place.1, it.place.2)));
            }
            assert_eq!(places, expected, "{word}");
            if word == "seyrek" {
                let end = find(connection, ada, word, None, before, most).expect("a page");
                assert!(end.is_empty(), "it goes round in circles");
            }
        }
        let rest = find(connection, ada, "seyrek", Some(one), None, 7).expect("a page");
        let rest: Vec<_> = rest.iter().map(|it| it.place.2).collect();
        assert_eq!(rest, [12500, 10000, 7500, 5000, 2500]);
    });
}

/// A server from before there was a search.
#[test]
fn old_messages_are_filled_in() {
    in_database!("duydas_q_old", |config| {
        let connection = &mut open(config);
        let ada = user(connection);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for (text, files) in [
            ("en eski şey", &["Çiçek Bahçesi.jpg", "ikinci.png"][..]),
            ("silinen şey", &[]),
            ("satır\niki şey", &[]),
            ("?!", &[]),
            ("son şey", &[]),
        ] {
            send(connection, ada, channel, text, files);
        }
        manage::delete_message(connection, ada, channel, 2).expect("deleted");
        let old = "ALTER TABLE messages DROP COLUMN words; DROP INDEX messages_created_at_channel_id_sequence_idx";
        connection.batch(old).expect("as before");
        let mut updates = store::MIGRATIONS.iter();
        let update = updates.find(|update| update.sql.contains("words tsvector"));
        let update = update.expect("the update").sql;
        connection.batch(update).expect("the update");
        assert_eq!(found(connection, ada, "şey"), []);
        // The newest first.
        assert_eq!(search::fill_in(connection, 2).expect("filled in"), 2);
        assert_eq!(found(connection, ada, "şey"), [(channel, 5)]);
        assert_eq!(search::fill_in(connection, 100).expect("filled in"), 2);
        assert_eq!(search::fill_in(connection, 100).expect("filled in"), 0);
        let numbers = [5, 3, 1].map(|number| (channel, number));
        assert_eq!(found(connection, ada, "şey"), numbers);
        assert_eq!(found(connection, ada, "satir iki"), [(channel, 3)]);
        assert_eq!(found(connection, ada, "cicek ikinci"), [(channel, 1)]);
        assert_eq!(found(connection, ada, "silinen"), []);
        // It is the same as if they were sent now.
        let same = "SELECT count(*) FROM messages AS m JOIN messages AS n
             ON m.words = n.words AND n.sequence = m.sequence + 6";
        for (text, files) in [
            ("en eski şey", &["Çiçek Bahçesi.jpg", "ikinci.png"][..]),
            ("x", &[]),
            ("satır\niki şey", &[]),
            ("?!", &[]),
            ("son şey", &[]),
        ] {
            send(connection, ada, channel, text, files);
        }
        let same = connection.query_optional(same, &[], |row| row.get::<i64>(0));
        assert_eq!(same.expect("a number"), Some(4));
        // One without any word, alone.
        let forget = "UPDATE messages SET words = NULL WHERE sequence = 10";
        connection.batch(forget).expect("as before");
        assert_eq!(search::fill_in(connection, 100).expect("filled in"), 1);
        assert_eq!(search::fill_in(connection, 100).expect("filled in"), 0);
    });
}

fn ask(browser: &mut Browser, token: &str, search: &Search) -> Reply {
    let bearer = format!("Bearer {token}");
    let fields = [
        ("Content-Type", "application/x-protobuf"),
        ("Authorization", &*bearer),
    ];
    browser.say("POST", "/v1/search", &fields, &search.encode());
    browser.hear().expect("an answer")
}

fn session(connection: &mut Connection, name: &str) -> (i64, Tokens) {
    let password = Stored::new("none".to_owned());
    let user = account::create(connection, name, &password).expect("a user");
    let code = Given::new(String::new());
    let tokens = account::sign_in(connection, user, &password, None, &code, "test");
    (user, tokens.expect("a session").tokens)
}

/// Each user may look for ten things at once, and a hundred may wait.
#[test]
fn the_operator_hears_of_too_many_searches() {
    in_database!("duydas_q_busy", |config| {
        let connection = &mut open(config);
        // One address may not ask for so much at once.
        let rules = Rules {
            behind_proxy: true,
            ..Rules::default()
        };
        let server = Running::with(config, None, rules);
        let users: Vec<_> = (0..12)
            .map(|n| {
                let (user, tokens) = session(connection, &format!("user{n}"));
                store::create_channel(connection, user, "genel").expect("a channel");
                tokens
            })
            .collect();
        let mut held = connection.begin(Isolation::ReadCommitted).expect("begun");
        held.batch("LOCK TABLE messages IN ACCESS EXCLUSIVE MODE")
            .expect("locked");
        let search = Search {
            text: "x".to_owned(),
            ..Search::default()
        };
        let mut all = Vec::new();
        for n in 0..120 {
            let token = users[n % 12].access.text();
            let mut browser = Browser::new(server.address);
            let bearer = format!("Bearer {token}");
            let fields = [
                ("Content-Type", "application/x-protobuf"),
                ("Authorization", &*bearer),
                (
                    "X-Forwarded-For",
                    ["192.0.2.1", "192.0.2.2", "192.0.2.3"][n % 3],
                ),
            ];
            browser.say("POST", "/v1/search", &fields, &search.encode());
            all.push(browser);
        }
        let begun = Instant::now();
        while !server.is_busy.load(Ordering::Relaxed) {
            assert!(begun.elapsed() < common::PATIENCE, "nobody is told");
            thread::sleep(Duration::from_millis(20));
        }
        held.rollback().expect("the end");
        let mut answers = [0; 2];
        for mut browser in all {
            match browser.hear().expect("an answer").status {
                200 => answers[0] += 1,
                503 => answers[1] += 1,
                other => panic!("{other}"),
            }
        }
        assert_eq!(answers[0] + answers[1], 120);
        assert!(answers[0] >= 100 && answers[1] > 0, "{answers:?}");
    });
}

#[test]
fn people_search_over_https() {
    in_database!("duydas_q_https", |config| {
        let connection = &mut open(config);
        let (ada, ada_token) = session(connection, "ada");
        let (_, bob_token) = session(connection, "bob");
        let (ada_token, bob_token) = (ada_token.access.text(), bob_token.access.text());
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for n in 1..=30 {
            send(connection, ada, channel, &format!("haber {n}"), &[]);
        }
        let server = Running::with(config, None, Rules::default());
        let browser = &mut Browser::new(server.address);
        let news = |channel_id: i64, before: Option<FoundPlace>| Search {
            text: "Haber".to_owned(),
            channel_id: channel_id.cast_unsigned(),
            before,
        };
        let page = |reply: &Reply| {
            assert_eq!(reply.status, 200);
            FoundMessages::decode(&reply.body).expect("what was found")
        };
        let numbers = |page: &FoundMessages| {
            let all = page.messages.iter().map(|found| {
                assert_eq!(found.channel_id, channel.cast_unsigned());
                found.message.as_ref().expect("a message").sequence
            });
            all.collect::<Vec<_>>()
        };
        let begun = Instant::now();
        let first = page(&ask(browser, &ada_token, &news(0, None)));
        assert_eq!(numbers(&first), (6..=30).rev().collect::<Vec<_>>());
        assert_eq!(
            first.messages[0].message.as_ref().expect("one").content,
            "haber 30"
        );
        assert!(first.next.is_some());
        let last = page(&ask(browser, &ada_token, &news(channel, first.next)));
        assert_eq!(numbers(&last), [5, 4, 3, 2, 1]);
        assert_eq!(last.next, None);

        let refused = |reply: &Reply, status, code| {
            let error = Error::decode(&reply.body).expect("an error");
            assert_eq!((reply.status, error.code), (status, code));
        };
        assert_eq!(page(&ask(browser, &bob_token, &news(0, None))).messages, []);
        let not_there = ask(browser, &bob_token, &news(channel, None));
        refused(&not_there, 404, ErrorCode::NOT_ALLOWED);
        for text in ["".to_owned(), "?!".to_owned(), "a".repeat(201)] {
            let search = Search {
                text,
                ..Search::default()
            };
            refused(&ask(browser, &ada_token, &search), 400, ErrorCode::INVALID);
        }
        // Ten at once, and what made no sense did not count. On a busy computer there is time for
        // another one every two seconds.
        let mut searches = 2;
        let much = loop {
            let reply = ask(browser, &ada_token, &news(0, None));
            if reply.status != 200 {
                break reply;
            }
            searches += 1;
            let most = 10 + begun.elapsed().as_secs() / 2;
            assert!(searches <= most, "{searches} searches, and not {most}");
        };
        assert!(searches >= 10, "only {searches}");
        refused(&much, 429, ErrorCode::RATE_LIMITED);
        assert_eq!(ask(browser, &bob_token, &news(0, None)).status, 200);
        // After everything, and before it.
        let far = FoundPlace {
            created_at_us: u64::MAX,
            channel_id: u64::MAX,
            sequence: u64::MAX,
        };
        for place in [far.clone(), FoundPlace::default()] {
            let reply = ask(browser, &bob_token, &news(0, Some(place)));
            assert_eq!(page(&reply).messages, []);
        }
        std::thread::sleep(Duration::from_millis(2100));
        let all = page(&ask(browser, &ada_token, &news(0, Some(far))));
        assert_eq!(all.messages.len(), 25);
        std::thread::sleep(Duration::from_millis(2100));
        let none = ask(browser, &ada_token, &news(0, Some(FoundPlace::default())));
        assert_eq!(page(&none).messages, []);
        // Long ones do not all go into one answer, which says where to go on.
        for _ in 0..20 {
            send(
                connection,
                ada,
                channel,
                &format!("uzun {}", "x".repeat(16_000)),
                &[],
            );
        }
        let mut long = Search {
            text: "uzun".to_owned(),
            ..Search::default()
        };
        let mut there = Vec::new();
        for last in [false, true] {
            std::thread::sleep(Duration::from_millis(2100));
            let found = page(&ask(browser, &ada_token, &long));
            there.extend(numbers(&found));
            assert_eq!(found.next.is_none(), last);
            long.before = found.next;
        }
        assert_eq!(there, (31..=50).rev().collect::<Vec<_>>());
    });
}
