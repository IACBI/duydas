//! The gateway over real sockets, against a real PostgreSQL (ADR 0070), as in `store.rs`.

mod common;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::wire::{Running, Status, Wire};
use common::{PATIENCE, in_database, name_of, open, reply, user, waiting};
use duydas_net::tls::{ClientConfig, ServerConfig};
use duydas_net::websocket::Code;
use duydas_postgres::{Connection, Isolation};
use duydas_proto::close;
use duydas_proto::v1::{
    ChannelPosition, ClientFrameKind, Error, ErrorCode, EventKind, File, FileId, Hello, Renew,
    SendMessage, ServerFrameKind,
};
use duydas_server::account::{self, Attempt, Token, Tokens};
use duydas_server::authenticator::Given;
use duydas_server::file::{self, Room};
use duydas_server::password::Stored;
use duydas_server::serve::{GATEWAY, News, Rules};
use duydas_server::store;
use duydas_server::store::{Draft, LogId};
use duydas_sys::crypto::issue::{Request, issue};

fn hello(log: LogId, positions: &[(i64, u64)]) -> ClientFrameKind {
    let positions = positions
        .iter()
        .map(|&(channel, sequence)| ChannelPosition {
            channel_id: channel.cast_unsigned(),
            sequence,
        });
    ClientFrameKind::Hello(Hello {
        newest_version: 1,
        oldest_version: 1,
        client_version: "test".to_owned(),
        positions: positions.collect(),
        log_id: log.to_vec(),
    })
}

fn message(channel: i64, send_id: u128, content: &str) -> ClientFrameKind {
    ClientFrameKind::SendMessage(SendMessage {
        channel_id: channel.cast_unsigned(),
        send_id: send_id.to_be_bytes().to_vec(),
        content: content.to_owned(),
        reply_to: 0,
        files: Vec::new(),
    })
}

/// Writes that many messages past the gateway.
fn fill(connection: &mut Connection, channel: i64, author: i64, count: i64, content: &str) {
    let mut transaction = connection.begin(Isolation::ReadCommitted).expect("begun");
    let begin = "UPDATE channels SET last_sequence = last_sequence + $2 WHERE id = $1
         RETURNING last_sequence - $2";
    let row = transaction.query_optional(begin, &[channel.into(), count.into()], |row| row.get(0));
    let after: i64 = row.expect("changed").expect("a channel");
    let (first, last) = (after + 1, after + count);
    let events = "INSERT INTO events SELECT $1, n, 1 FROM generate_series($2::bigint, $3) AS n";
    let values = [channel.into(), first.into(), last.into()];
    transaction.execute(events, &values).expect("written");
    let messages = "INSERT INTO messages SELECT $1, n, $4, gen_random_uuid(), now(), $5
         FROM generate_series($2::bigint, $3) AS n";
    let values = [
        channel.into(),
        first.into(),
        last.into(),
        author.into(),
        content.into(),
    ];
    transaction.execute(messages, &values).expect("written");
    transaction.commit().expect("done");
}

fn sign_in(connection: &mut Connection, user: i64) -> Tokens {
    let none = Stored::new("none".to_owned());
    let begun =
        account::sign_in(connection, user, &none, None, &Given::none(), "test").expect("signed in");
    begun.tokens
}

fn connect(server: &Running, token: &Token, positions: &[(i64, u64)]) -> Wire {
    let mut wire = Wire::open(server.address, None, GATEWAY, Some(&token.text())).expect("open");
    wire.send(hello(server.log, positions)).expect("sent");
    let ready = wire.next().expect("ready");
    assert!(matches!(ready, ServerFrameKind::Ready(_)), "{ready:?}");
    wire
}

fn resync(wire: &mut Wire) -> (i64, u64) {
    match wire.next() {
        Ok(ServerFrameKind::Resync(at)) => (at.channel_id.cast_signed(), at.sequence),
        other => panic!("{other:?}"),
    }
}

/// The sequence and the content of the next message.
fn event(wire: &mut Wire) -> (u64, String) {
    let (sequence, content, _) = named(wire);
    (sequence, content)
}

/// The same, and what its author is called.
fn named(wire: &mut Wire) -> (u64, String, String) {
    match wire.next() {
        Ok(ServerFrameKind::Event(event)) => match event.kind {
            Some(EventKind::MessageCreated(m)) => (event.sequence, m.content, m.author_name),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn error(wire: &mut Wire) -> Error {
    match wire.next() {
        Ok(ServerFrameKind::Error(error)) => error,
        other => panic!("{other:?}"),
    }
}

/// Those who come after it was renewed get the new one, and nobody has to leave.
#[test]
fn a_certificate_can_be_renewed() {
    in_database!("duydas_g_renewed", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let sessions = [(); 2].map(|()| sign_in(database, ada).access.text());
        let made = || {
            let own = issue(&Request::default(), None).expect("a certificate");
            let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
            let trust = ClientConfig::new(own.certificate.as_bytes()).expect("trust");
            (Arc::new(tls.expect("an identity")), Arc::new(trust))
        };
        let ((old, trust_old), (new, trust_new)) = (made(), made());
        let running = Running::new(config, Some(old));
        let enter = |trust, token: &str| {
            let wire = Wire::open(running.address, Some(trust), GATEWAY, Some(token));
            let mut wire = wire.expect("let in");
            wire.send(hello(running.log, &[])).expect("sent");
            assert!(matches!(wire.next(), Ok(ServerFrameKind::Ready(_))));
            wire
        };
        let mut before = enter(&trust_old, &sessions[0]);
        assert_eq!(resync(&mut before), (channel, 0));
        running.tell(News::certificate(new));
        // The event loop has taken the certificate by the second answer.
        for id in 1..=2 {
            before.send(message(channel, id, "selam")).expect("sent");
            assert!(matches!(before.next(), Ok(ServerFrameKind::MessageSent(_))));
            event(&mut before);
        }
        enter(&trust_new, &sessions[1]);
    });
}

#[test]
fn a_message_goes_to_everyone_in_the_channel() {
    in_database!("duydas_g_message", |config| {
        let database = &mut open(config);
        let (ada, bora, cem) = (user(database), user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let name = name_of(database, ada);
        let tokens = [ada, bora, cem].map(|user| sign_in(database, user));
        let own = issue(&Request::default(), None).expect("a certificate");
        let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let tls = Arc::new(tls.expect("an identity"));
        let trust = Arc::new(ClientConfig::new(own.certificate.as_bytes()).expect("trust"));
        for secure in [false, true] {
            let tls = secure.then(|| Arc::clone(&tls));
            let mut running = Running::new(config, tls);
            let [mut first, mut second, mut stranger] = tokens.each_ref().map(|tokens| {
                let trust = secure.then_some(&trust);
                let token = tokens.access.text();
                Wire::open(running.address, trust, GATEWAY, Some(&token)).expect("open")
            });
            let at = u64::from(secure) * 2;
            for (wire, user) in [(&mut first, ada), (&mut second, bora), (&mut stranger, cem)] {
                wire.send(hello(running.log, &[])).expect("sent");
                match wire.next() {
                    Ok(ServerFrameKind::Ready(ready)) => {
                        assert_eq!(ready.user_id, user.cast_unsigned());
                    }
                    other => panic!("{other:?}"),
                }
                if user != cem {
                    assert_eq!(resync(wire), (channel, at));
                }
            }
            let id = u128::from(secure);
            first.send(message(channel, id, "selam 👋")).expect("sent");
            match first.next() {
                Ok(ServerFrameKind::MessageSent(sent)) => {
                    assert_eq!(sent.sequence, at + 1);
                    assert_eq!(sent.send_id, id.to_be_bytes());
                }
                other => panic!("{other:?}"),
            }
            let selam = (at + 1, "selam 👋".to_owned(), name.clone());
            assert_eq!(named(&mut first), selam);
            assert_eq!(named(&mut second), selam);
            stranger.send(message(channel, 7, "ben de")).expect("sent");
            assert_eq!(error(&mut stranger).code, ErrorCode::NOT_ALLOWED);
            // Whoever was away gets what they missed.
            drop(second);
            first
                .send(message(channel, id + 10, "orada mısın?"))
                .expect("sent");
            assert!(matches!(first.next(), Ok(ServerFrameKind::MessageSent(_))));
            if !secure {
                let mut second =
                    connect(&running, &tokens[1].access, &[(channel, at + 1), (99, 1)]);
                assert!(matches!(second.next(), Ok(ServerFrameKind::ChannelGone(_))));
                let missed = (at + 2, "orada mısın?".to_owned(), name.clone());
                assert_eq!(named(&mut second), missed);
            }
            running.stop(vec![first, stranger]);
        }
    });
}

#[test]
fn what_a_message_answers_goes_to_everyone() {
    in_database!("duydas_g_replies", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let mut wire = connect(&server, &tokens.access, &[]);
        resync(&mut wire);
        let reply = |send_id, reply_to| {
            let ClientFrameKind::SendMessage(message) = message(channel, send_id, "x") else {
                unreachable!("it is one");
            };
            ClientFrameKind::SendMessage(SendMessage {
                reply_to,
                ..message
            })
        };
        for (send_id, reply_to) in [(1, 0), (2, 1), (3, 1)] {
            wire.send(reply(send_id, reply_to)).expect("sent");
            let answer = wire.next();
            let sent = matches!(answer, Ok(ServerFrameKind::MessageSent(_)));
            assert!(sent, "{answer:?}");
            let Ok(ServerFrameKind::Event(event)) = wire.next() else {
                panic!("no event");
            };
            let Some(EventKind::MessageCreated(message)) = event.kind else {
                panic!("no message");
            };
            assert_eq!(
                (event.sequence, message.reply_to),
                (send_id as u64, reply_to)
            );
        }
        for reply_to in [4, i64::MAX as u64 + 1, u64::MAX] {
            wire.send(reply(4, reply_to)).expect("sent");
            assert_eq!(error(&mut wire).code, ErrorCode::INVALID);
        }
        // Whoever comes later reads the same in the log.
        let mut late = connect(&server, &tokens.access, &[(channel, 1)]);
        for sequence in [2, 3] {
            let Ok(ServerFrameKind::Event(event)) = late.next() else {
                panic!("no event");
            };
            let Some(EventKind::MessageCreated(message)) = event.kind else {
                panic!("no message");
            };
            assert_eq!((event.sequence, message.reply_to), (sequence, 1));
        }
    });
}

#[test]
fn what_cannot_be_a_message() {
    in_database!("duydas_g_wrong", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let mut wire = connect(&server, &tokens.access, &[]);
        resync(&mut wire);
        for (content, code) in [
            ("  ".to_owned(), ErrorCode::INVALID),
            ("a\0".to_owned(), ErrorCode::INVALID),
            ("x".repeat(16 * 1024 + 1), ErrorCode::TOO_LONG),
        ] {
            wire.send(message(channel, 1, &content)).expect("sent");
            let error = error(&mut wire);
            assert_eq!((error.code, error.send_id.is_some()), (code, true));
        }
        // The same message twice is one, and the longest there may be.
        let longest = "x".repeat(16 * 1024);
        for n in 0..2 {
            wire.send(message(channel, 2, &longest)).expect("sent");
            match wire.next() {
                Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 1),
                other => panic!("{other:?}"),
            }
            if n == 0 {
                assert_eq!(event(&mut wire), (1, longest.clone()));
            }
        }
        let mut out = Vec::new();
        wire.websocket.send_text(&mut out, "selam").expect("open");
        wire.socket.write_all(&out).expect("sent");
        assert_eq!(wire.closed(), Some(Code::UNSUPPORTED_DATA.0));
    });
}

#[test]
fn only_a_good_token_opens_a_connection() {
    in_database!("duydas_g_token", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let ask = |path: &str, token: Option<&str>| {
            Wire::open(server.address, None, path, token)
                .err()
                .map(|status| status.0)
        };
        let good = tokens.access.text();
        assert_eq!(ask(GATEWAY, None), Some(401));
        assert_eq!(ask(GATEWAY, Some("x")), Some(401));
        assert_eq!(ask(GATEWAY, Some(&tokens.refresh.text())), Some(401));
        assert_eq!(
            ask(GATEWAY, Some(&good.replace(&good[60..70], "0000000000"))),
            Some(401)
        );
        assert_eq!(ask("/v1/gateway/", Some(&good)), Some(404));
        assert_eq!(ask("/", Some(&good)), Some(404));
        assert_eq!(ask(GATEWAY, Some(&good)), None);
        let mut plain = TcpStream::connect(server.address).expect("a connection");
        let request = format!("GET {GATEWAY} HTTP/1.1\r\nHost: x\r\n\r\n");
        plain.write_all(request.as_bytes()).expect("sent");
        let mut answer = String::new();
        plain.read_to_string(&mut answer).expect("an answer");
        assert!(answer.starts_with("HTTP/1.1 426 "), "{answer}");
        // Refreshed, so the one from before does not open anything any more.
        account::refresh(database, &tokens.refresh, &Attempt::new([1; 16])).expect("new ones");
        assert_eq!(ask(GATEWAY, Some(&good)), Some(401));
    });
}

#[test]
fn a_connection_ends_with_its_token() {
    in_database!("duydas_g_ends", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        database
            .batch("UPDATE sessions SET access_until = now() + interval '2 seconds'")
            .expect("sooner");
        let server = Running::new(config, None);
        let start = Instant::now();
        let mut wire = connect(&server, &tokens.access, &[]);
        assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));
        let after = start.elapsed().as_secs_f64();
        assert!((1.0..6.0).contains(&after), "{after} s");
    });
}

#[test]
fn a_database_that_is_away_is_not_a_wrong_token() {
    in_database!("duydas_g_away", |config| {
        let tokens = {
            let database = &mut open(config);
            let ada = user(database);
            sign_in(database, ada)
        };
        let mut away = config.clone();
        away.database = "duydas_g_no_such_database".to_owned();
        let server = Running::with_log(&away, [7; 16], None, Rules::default());
        let token = tokens.access.text();
        let status = Wire::open(server.address, None, GATEWAY, Some(&token)).err();
        assert_eq!(status, Some(Status(503)));
    });
}

#[test]
fn who_may_read_can_change_while_they_are_connected() {
    in_database!("duydas_g_change", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let (first, second) = (sign_in(database, ada), sign_in(database, bora));
        let server = Running::new(config, None);
        let mut ada_here = connect(&server, &first.access, &[]);
        resync(&mut ada_here);
        let mut bora_here = connect(&server, &second.access, &[]);
        store::add_member(database, channel, bora).expect("added");
        server.tell(News::changed(bora));
        assert_eq!(resync(&mut bora_here), (channel, 0));
        ada_here
            .send(message(channel, 1, "hoş geldin"))
            .expect("sent");
        assert_eq!(event(&mut bora_here), (1, "hoş geldin".to_owned()));
        store::remove_member(database, channel, bora).expect("removed");
        server.tell(News::changed(bora));
        assert!(matches!(
            bora_here.next(),
            Ok(ServerFrameKind::ChannelGone(_))
        ));

        // A new token of the same session keeps the connection, one of another session ends it.
        let next = account::refresh(database, &second.refresh, &Attempt::new([1; 16]));
        let next = next.expect("new ones");
        let renew = |token: &Token| {
            let access_token = token.text();
            ClientFrameKind::Renew(Renew { access_token })
        };
        bora_here.send(renew(&next.access)).expect("sent");
        bora_here
            .send(message(channel, 2, "hâlâ burada mıyım?"))
            .expect("sent");
        assert_eq!(error(&mut bora_here).code, ErrorCode::NOT_ALLOWED);
        bora_here.send(renew(&first.access)).expect("sent");
        assert_eq!(bora_here.closed(), Some(close::UNAUTHORIZED));

        // One connection for each session.
        let mut again = connect(&server, &first.access, &[]);
        assert_eq!(ada_here.closed(), Some(close::REPLACED));
        resync(&mut again);
        let session = first.access.session();
        account::sign_out(database, session).expect("signed out");
        server.tell(News::ended(vec![session]));
        assert_eq!(again.closed(), Some(close::UNAUTHORIZED));
        // Nobody told that this one ended, only that something changed.
        let third = sign_in(database, ada);
        let mut here = connect(&server, &third.access, &[]);
        account::sign_out(database, third.access.session()).expect("signed out");
        server.tell(News::changed(ada));
        assert_eq!(here.closed(), Some(close::UNAUTHORIZED));
    });
}

/// It takes nothing while far more is written than waits for it, and then gets all of it.
#[test]
fn a_client_that_does_not_read_gets_everything_later() {
    in_database!("duydas_g_slow", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let tokens = sign_in(database, bora);
        let server = Running::new(config, None);
        let mut slow = connect(&server, &tokens.access, &[]);
        resync(&mut slow);
        let writer = sign_in(database, ada);
        let mut writer = connect(&server, &writer.access, &[]);
        resync(&mut writer);
        let content = "x".repeat(16 * 1024);
        fill(database, channel, ada, 900, &content);
        // The gateway finds them when the next one comes through it.
        writer.send(message(channel, 1, "son")).expect("sent");
        while event_or_sent(&mut writer) != Some(901) {}
        for n in 1..=900 {
            let (sequence, text) = event(&mut slow);
            assert_eq!((sequence, text.len()), (n, content.len()));
        }
        assert_eq!(event(&mut slow), (901, "son".to_owned()));
    });
}

/// What waits for a client is limited, so it gets little of a channel that it may not read any
/// more.
#[test]
fn a_client_that_does_not_read_loses_access_all_the_same() {
    in_database!("duydas_g_lost", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        fill(database, channel, ada, 990, &"x".repeat(16 * 1024));
        let tokens = sign_in(database, bora);
        let server = Running::new(config, None);
        for told in [true, false] {
            let mut slow = connect(&server, &tokens.access, &[(channel, 0)]);
            thread::sleep(Duration::from_secs(1));
            store::remove_member(database, channel, bora).expect("removed");
            if told {
                server.tell(News::changed(bora));
            }
            let mut got = 0;
            while let Ok(ServerFrameKind::Event(event)) = slow.next() {
                got += 1;
                assert_eq!(event.sequence, got);
            }
            assert!((1..990).contains(&got), "{got}");
            // It was sent away from the channel, not from the server.
            slow.send(message(channel, 1, "x")).expect("sent");
            assert_eq!(error(&mut slow).code, ErrorCode::NOT_ALLOWED);
            store::add_member(database, channel, bora).expect("added");
        }
    });
}

/// It takes a little now and then, so it is never idle. Its session is over, so it has to go.
#[test]
fn a_client_cannot_stay_by_reading_slowly() {
    in_database!("duydas_g_stay", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        fill(database, channel, ada, 990, &"x".repeat(16 * 1024));
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let mut wire = connect(&server, &tokens.access, &[(channel, 0)]);
        thread::sleep(Duration::from_secs(1));
        server.tell(News::ended(vec![tokens.access.session()]));
        let start = Instant::now();
        let renew = || {
            let access_token = tokens.access.text();
            ClientFrameKind::Renew(Renew { access_token })
        };
        // The system still has a lot for it to read, but does not take what it writes any more.
        while wire.send(renew()).is_ok() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it is still there"
            );
            let _ = wire.socket.read(&mut [0; 1024]);
            thread::sleep(Duration::from_millis(50));
        }
        assert!(start.elapsed() > Duration::from_secs(5));
    });
}

/// The rules of the protocol let nobody do this, but what came early must not get stuck.
#[test]
fn a_client_may_speak_before_it_has_the_answer() {
    in_database!("duydas_g_early", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let server = Running::new(config, None);
        let token = tokens.access.text();
        let early = Some(hello(LogId::default(), &[]));
        let wire = Wire::open_and_say(server.address, None, GATEWAY, Some(&token), early);
        let ready = wire.expect("open").next();
        assert!(matches!(ready, Ok(ServerFrameKind::Ready(_))), "{ready:?}");
    });
}

/// Several channels, in which more is missing than is read at once.
#[test]
fn a_client_that_was_away_gets_what_it_missed() {
    in_database!("duydas_g_missed", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let tokens = sign_in(database, ada);
        let mut channels = Vec::new();
        for name in ["bir", "iki", "üç"] {
            let channel = store::create_channel(database, ada, name).expect("a channel");
            fill(database, channel, ada, 40, name);
            channels.push(channel);
        }
        // One of a kind that this server does not know.
        let of_another_kind = "WITH next AS (
                 UPDATE channels SET last_sequence = last_sequence + 1 WHERE id = $1
                 RETURNING last_sequence
             ) INSERT INTO events SELECT $1, last_sequence, 99 FROM next";
        let server = Running::new(config, None);
        let at: Vec<(i64, u64)> = channels.iter().map(|channel| (*channel, 0)).collect();
        let mut wire = connect(&server, &tokens.access, &at);
        let mut has: BTreeMap<i64, u64> = at.into_iter().collect();
        while has.values().any(|at| *at < 40) {
            let Ok(ServerFrameKind::Event(event)) = wire.next() else {
                panic!("no event");
            };
            let at = has
                .get_mut(&event.channel_id.cast_signed())
                .expect("one of them");
            *at += 1;
            assert_eq!(event.sequence, *at);
        }
        // The same id again, with other words. What was written counts.
        reply(database, ada, channels[0], [5; 16], "ilk", Some(7), 100).expect("sent");
        let again = u128::from_be_bytes([5; 16]);
        wire.send(message(channels[0], again, "sonraki"))
            .expect("sent");
        match wire.next() {
            Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 41),
            other => panic!("{other:?}"),
        }
        // It was written past the gateway, which found it in the log.
        let Ok(ServerFrameKind::Event(from_log)) = wire.next() else {
            panic!("no event");
        };
        let Some(EventKind::MessageCreated(first)) = from_log.kind else {
            panic!("no message");
        };
        assert_eq!((from_log.sequence, first.content.as_str()), (41, "ilk"));
        assert_eq!(first.author_name, name_of(database, ada));
        assert_eq!(first.reply_to, 7);
        database
            .execute(of_another_kind, &[channels[0].into()])
            .expect("written");
        wire.send(message(channels[0], 6, "son")).expect("sent");
        match wire.next() {
            Ok(ServerFrameKind::MessageSent(sent)) => assert_eq!(sent.sequence, 43),
            other => panic!("{other:?}"),
        }
        match wire.next() {
            Ok(ServerFrameKind::Event(event)) => {
                assert_eq!((event.sequence, event.kind), (42, None));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(event(&mut wire), (43, "son".to_owned()));
    });
}

/// Its token is still being looked at. It is told to come back, not that the token is wrong.
#[test]
fn a_client_that_is_not_in_yet_is_told_that_the_server_stops() {
    in_database!("duydas_g_stops", |config| {
        let database = &mut open(config);
        let ada = user(database);
        let token = sign_in(database, ada).access.text();
        let server = Running::new(config, None);
        let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
        locked
            .batch("LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE")
            .expect("locked");
        thread::scope(|scope| {
            let asks = || Wire::open(server.address, None, GATEWAY, Some(&token)).err();
            let client = scope.spawn(asks);
            let waits = "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            waiting(config, waits);
            server.handle.stop();
            assert_eq!(client.join().expect("no panic"), Some(Status(503)));
        });
        locked.commit().expect("done");
    });
}

/// A connection breaks while its commit is under way. Nobody waits for it any more, and later it
/// goes through.
#[test]
fn a_commit_that_comes_late_is_told() {
    in_database!("duydas_g_late", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("added");
        let tokens = [ada, bora].map(|user| sign_in(database, user));
        let server = Running::new(config, None);
        let [mut writer, mut reader] = tokens.each_ref().map(|tokens| {
            let mut wire = connect(&server, &tokens.access, &[]);
            resync(&mut wire);
            wire
        });
        let mut other = open(config);
        let mut late = other.begin(Isolation::ReadCommitted).expect("begun");
        for (sql, values) in [
            (
                "UPDATE channels SET last_sequence = 2 WHERE id = $1",
                &[channel.into()][..],
            ),
            (
                "INSERT INTO events VALUES ($1, 1, 1), ($1, 2, 3)",
                &[channel.into()],
            ),
            (
                "INSERT INTO messages VALUES ($1, 1, $2, gen_random_uuid(), now(), 'geç')",
                &[channel.into(), ada.into()],
            ),
            (
                "INSERT INTO reactions (channel_id, message, emoji, user_id)
                 VALUES ($1, 1, '❤️', $2)",
                &[channel.into(), ada.into()],
            ),
            (
                "INSERT INTO reaction_events (channel_id, sequence, message, emoji, user_id)
                 VALUES ($1, 2, 1, '❤️', $2)",
                &[channel.into(), ada.into()],
            ),
        ] {
            late.execute(sql, values).expect("written");
        }
        writer.send(message(channel, 1, "x")).expect("sent");
        let waits = "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        waiting(config, waits);
        let cut = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        database.query(cut, &[]).expect("cut");
        assert_eq!(error(&mut writer).code, ErrorCode::INTERNAL);
        // The gateway looks at the log, and has to wait for it.
        waiting(config, waits);
        late.commit().expect("done");
        for wire in [&mut reader, &mut writer] {
            assert_eq!(event(wire), (1, "geç".to_owned()));
            let Ok(ServerFrameKind::Event(event)) = wire.next() else {
                panic!("no event");
            };
            let Some(EventKind::ReactionChanged(change)) = event.kind else {
                panic!("{:?}", event.kind);
            };
            assert_eq!((event.sequence, change.sequence, change.count), (2, 1, 1));
            assert!(change.added);
        }
    });
}

fn event_or_sent(wire: &mut Wire) -> Option<u64> {
    match wire.next() {
        Ok(ServerFrameKind::Event(event)) => Some(event.sequence),
        Ok(ServerFrameKind::MessageSent(_)) => None,
        other => panic!("{other:?}"),
    }
}

/// Clients that write, read and connect anew, while the connections to the database are cut. Each
/// message is there once, and everyone has all of them in the same order.
#[test]
fn nothing_is_lost_when_connections_break() {
    const WRITERS: usize = 6;
    const EACH: u128 = 25;
    in_database!("duydas_g_breaks", |config| {
        let database = &mut open(config);
        let users: Vec<i64> = (0..WRITERS).map(|_| user(database)).collect();
        let channel = store::create_channel(database, users[0], "genel").expect("a channel");
        for &user in &users[1..] {
            store::add_member(database, channel, user).expect("added");
        }
        let tokens: Vec<Tokens> = users.iter().map(|&user| sign_in(database, user)).collect();
        let server = &Running::new(config, None);
        let logs: Vec<BTreeMap<u64, String>> = thread::scope(|scope| {
            let clients: Vec<_> = tokens
                .iter()
                .zip(0_u128..)
                .map(|(tokens, who)| {
                    scope.spawn(move || write_and_read(server, &tokens.access, channel, who, EACH))
                })
                .collect();
            let cut = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                 WHERE datname = current_database() AND pid <> pg_backend_pid()";
            // A client reads after three steps in a row. On a busy computer they may never fit between
            // two cuts, so these get rarer.
            let mut pause = Duration::from_millis(400);
            while clients.iter().any(|client| !client.is_finished()) {
                thread::sleep(pause);
                pause = pause.mul_f64(1.05);
                database.query(cut, &[]).expect("cut");
            }
            let logs = clients
                .into_iter()
                .map(|client| client.join().expect("no panic"));
            logs.collect()
        });
        let all = WRITERS * EACH as usize;
        assert_eq!(logs[0].len(), all);
        assert!(logs[0].keys().copied().eq(1..=all as u64));
        assert!(logs.iter().all(|log| *log == logs[0]));
    });
}

/// Writes `each` messages, each until it has the answer, and reads until it has everyone's.
fn write_and_read(
    server: &Running,
    token: &Token,
    channel: i64,
    who: u128,
    each: u128,
) -> BTreeMap<u64, String> {
    let all = 6 * each as usize;
    let mut log = BTreeMap::new();
    let mut written = 0;
    let start = Instant::now();
    'connect: while written < each || log.len() < all {
        assert!(
            start.elapsed() < PATIENCE,
            "{written} written, {} read",
            log.len()
        );
        let Ok(mut wire) = Wire::open(server.address, None, GATEWAY, Some(&token.text())) else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        let at = log.len() as u64;
        if wire.send(hello(server.log, &[(channel, at)])).is_err() {
            continue;
        }
        let id = |n: u128| (who + 1) << 64 | n;
        let mut asked = None;
        while written < each || log.len() < all {
            if written < each && asked != Some(written) {
                asked = Some(written);
                let content = format!("{who} {written}");
                if wire.send(message(channel, id(written), &content)).is_err() {
                    continue 'connect;
                }
            }
            match wire.next() {
                Ok(ServerFrameKind::Event(event)) => {
                    assert_eq!(event.sequence, log.len() as u64 + 1);
                    let Some(EventKind::MessageCreated(message)) = event.kind else {
                        panic!("an event without a kind");
                    };
                    log.insert(event.sequence, message.content);
                }
                Ok(ServerFrameKind::MessageSent(sent)) => {
                    assert_eq!(sent.send_id, id(written).to_be_bytes());
                    written += 1;
                }
                Ok(ServerFrameKind::Error(error)) => {
                    let wait = error.retry_after_ms.expect("a wait");
                    thread::sleep(Duration::from_millis(u64::from(wait).min(250)));
                    asked = None;
                }
                Ok(ServerFrameKind::Ready(_)) => {}
                Ok(other) => panic!("{other:?}"),
                Err(_) => continue 'connect,
            }
        }
    }
    log
}

#[test]
fn a_message_comes_with_its_files() {
    in_database!("duydas_g_files", |config| {
        let database = &mut open(config);
        let (ada, bora) = (user(database), user(database));
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        store::add_member(database, channel, bora).expect("in");
        // The first server on a database names the logs, and uploads from before that are over.
        store::log_id(database).expect("a name");
        let mut upload = |id: u8| {
            let room = Room::default();
            let name = format!("{id}.txt");
            let upload = file::begin(database, ada, [id; 16], &name, 1, room).expect("begun");
            file::add_piece(database, ada, upload.file, 0, b"x").expect("taken");
            File {
                id: upload.file.cast_unsigned(),
                name,
                bytes: 1,
            }
        };
        let [first, second, third] = [1, 2, 3].map(&mut upload);
        let ids = |files: &[&File]| files.iter().map(|file| FileId { id: file.id }).collect();
        let sends = |id: u8, files: &[&File]| {
            ClientFrameKind::SendMessage(SendMessage {
                channel_id: channel.cast_unsigned(),
                send_id: vec![id; 16],
                files: ids(files),
                ..SendMessage::default()
            })
        };
        let rules = Rules {
            room: Room {
                longest: 12_345,
                ..Room::default()
            },
            ..Rules::default()
        };
        let server = Running::with(config, None, rules);
        let tokens = [sign_in(database, ada), sign_in(database, bora)];
        let [mut here, mut there] = tokens.map(|tokens| {
            let token = tokens.access.text();
            let mut wire = Wire::open(server.address, None, GATEWAY, Some(&token)).expect("let in");
            wire.send(hello([0; 16], &[])).expect("sent");
            match wire.next() {
                Ok(ServerFrameKind::Ready(ready)) => assert_eq!(ready.max_file_bytes, 12_345),
                other => panic!("{other:?}"),
            }
            assert_eq!(resync(&mut wire), (channel, 0));
            wire
        });
        let files = |wire: &mut Wire| match wire.next() {
            Ok(ServerFrameKind::Event(event)) => match event.kind {
                Some(EventKind::MessageCreated(message)) => message.files,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        here.send(sends(1, &[&second, &first])).expect("sent");
        let sent = here.next();
        assert!(
            matches!(sent, Ok(ServerFrameKind::MessageSent(_))),
            "{sent:?}"
        );
        for wire in [&mut here, &mut there] {
            assert_eq!(files(wire), [second.clone(), first.clone()]);
        }
        here.send(sends(2, &[&first])).expect("sent");
        let refused = error(&mut here);
        assert_eq!(refused.code, ErrorCode::FILE_GONE);
        assert_eq!(refused.send_id, Some(vec![2; 16]));

        // One that the gateway was not told of is read from the log before the next.
        let draft = Draft {
            author: ada,
            channel,
            send_id: [3; 16],
            content: "x",
            reply_to: None,
            files: &[third.id.cast_signed()],
        };
        store::send(database, draft, 100).expect("sent");
        there.send(message(channel, 4, "sonraki")).expect("sent");
        assert_eq!(files(&mut here), [third]);
        assert_eq!(files(&mut here), []);
    });
}
