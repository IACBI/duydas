use super::*;
use crate::stand_in::{Reply, StandIn, answer, refuse, written};
use duydas_proto::requests::{Channel, Entry};
use duydas_proto::v1::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::thread;

fn token() -> Secret {
    Secret::new("duydas_a_1".to_owned())
}

fn channels() -> Channels {
    Channels {
        channels: vec![
            Channel {
                id: 3,
                name: "genel".to_owned(),
            },
            Channel {
                id: 7,
                name: "oyun".to_owned(),
            },
        ],
    }
}

fn page(sequences: &[u64], more: bool) -> Messages {
    let message = |&sequence| HistoryMessage {
        sequence,
        author_id: 1,
        created_at_ms: 1,
        content: "selam".to_owned(),
        send_id: vec![1; 16],
        author_name: "ada".to_owned(),
        reply_to: 0,
        reactions: Vec::new(),
        files: Vec::new(),
    };
    Messages {
        messages: sequences.iter().map(message).collect(),
        more,
    }
}

/// Whoever pages back would do so for ever with some of these.
#[test]
fn a_page_of_the_record_goes_back() {
    let record = |ids: &[u64], more| Record {
        entries: ids
            .iter()
            .map(|&id| Entry {
                id,
                ..Entry::default()
            })
            .collect(),
        more,
    };
    for (page, before, fits) in [
        (record(&[], false), None, true),
        (record(&[9, 7], true), None, true),
        (record(&[9, 7], true), Some(10), true),
        (record(&[9, 7], true), Some(9), false),
        (record(&[7, 9], true), None, false),
        (record(&[7, 7], true), None, false),
        (record(&[], true), Some(9), false),
        (record(&[9, 8, 7, 6], false), None, false),
    ] {
        let sent = page.clone();
        let stand_in = StandIn::new(move |_, _| answer(200, &sent));
        let got = stand_in.server().record(&token(), before, 3);
        match got {
            Ok(got) => assert!(fits && got == page, "{page:?}"),
            Err(error) => assert!(
                !fits && matches!(error, Error::NotDuydas(200)),
                "{page:?} {error:?}"
            ),
        }
    }
    let stand_in = StandIn::new(move |_, _| answer(200, &record(&[], false)));
    for most in [0, 1000] {
        let page = stand_in.server().record(&token(), None, most);
        page.expect("an answer");
    }
    let lines: Vec<_> = stand_in.lines().into_iter().map(|(_, line)| line).collect();
    let wanted = ["GET /v1/record?limit=1", "GET /v1/record?limit=100"];
    assert_eq!(lines, wanted);
}

/// Whoever goes on after a page does not get the same ones for ever.
#[test]
fn a_page_of_what_was_found_goes_on_further_back() {
    let place = |(created_at_us, channel_id, sequence)| FoundPlace {
        created_at_us,
        channel_id,
        sequence,
    };
    let found = |channel_id, sequence, reply_to| {
        let mut messages = page(&[sequence], false).messages;
        messages[0].reply_to = reply_to;
        FoundMessage {
            channel_id,
            message: messages.pop(),
        }
    };
    let nothing = FoundMessage {
        channel_id: 3,
        message: None,
    };
    let one = || vec![found(3, 9, 0)];
    let many = |count| (1..=count).map(|number| found(3, number, 0)).collect();
    for (messages, before, next, fits) in [
        (vec![], None, None, true),
        (vec![], Some((5, 3, 9)), None, true),
        (one(), None, None, true),
        (one(), None, Some((5, 3, 9)), true),
        (one(), Some((5, 3, 9)), Some((4, 7, 10)), true),
        (one(), Some((5, 3, 9)), Some((5, 2, 10)), true),
        (one(), Some((5, 3, 9)), Some((5, 3, 8)), true),
        (one(), Some((5, 3, 9)), Some((5, 3, 9)), false),
        (one(), Some((5, 3, 9)), Some((6, 1, 1)), false),
        (vec![], None, Some((5, 3, 9)), false),
        (vec![nothing], None, None, false),
        (vec![found(0, 9, 0)], None, None, false),
        (vec![found(3, 9, 9)], None, None, false),
        (vec![found(3, 0, 0)], None, None, false),
        // Of another channel, and twice the same.
        (vec![found(7, 9, 0)], None, None, false),
        (vec![found(3, 9, 0), found(3, 9, 0)], None, None, false),
        (vec![found(3, 9, 0), found(3, 8, 0)], None, None, true),
        // As many as a page has at most, and one more.
        (many(100), None, None, true),
        (many(101), None, None, false),
    ] {
        let page = FoundMessages {
            messages,
            next: next.map(place),
        };
        let sent = page.clone();
        let stand_in = StandIn::new(move |_, _| answer(200, &sent));
        let search = Search {
            text: "selam".to_owned(),
            channel_id: 3,
            before: before.map(place),
        };
        match stand_in.server().search(&token(), &search) {
            Ok(got) => assert!(fits && got == page, "{page:?}"),
            Err(error) => assert!(
                !fits && matches!(error, Error::NotDuydas(200)),
                "{page:?} {error:?}"
            ),
        }
        // The address, which proxies write down, says nothing of what is looked for.
        let lines = stand_in.lines();
        assert!(
            lines.iter().all(|(_, line)| line == "POST /v1/search"),
            "{lines:?}"
        );
    }
}

/// It would lead nowhere, or in a circle.
#[test]
fn a_message_answers_one_before_it() {
    for (sequence, reply_to, fits) in [
        (9, 0, true),
        (9, 8, true),
        (9, 9, false),
        (9, u64::MAX, false),
        (0, 0, false),
    ] {
        let mut page = page(&[sequence], false);
        page.messages[0].reply_to = reply_to;
        let stand_in = StandIn::new(move |_, _| answer(200, &page));
        let got = stand_in.server().history(&token(), 3, None, 50);
        assert_eq!(got.is_ok(), fits, "{sequence} {reply_to} {got:?}");
    }
}

/// A name or a file that says nothing costs little on the way here, and more in memory.
#[test]
fn messages_do_not_have_more_than_there_can_be() {
    let answers = |change: &dyn Fn(&mut HistoryMessage)| {
        let mut messages = page(&[9], false);
        change(&mut messages.messages[0]);
        let found = FoundMessages {
            messages: vec![FoundMessage {
                channel_id: 3,
                message: Some(messages.messages[0].clone()),
            }],
            next: None,
        };
        let stand_in = StandIn::new(move |_, _| answer(200, &messages));
        let history = stand_in.server().history(&token(), 3, None, 50);
        let stand_in = StandIn::new(move |_, _| answer(200, &found));
        let search = stand_in.server().search(&token(), &Search::default());
        [history.is_ok(), search.is_ok()]
    };
    for (more, fits) in [(0, true), (1, false)] {
        let fits = [fits; 2];
        let files = |m: &mut HistoryMessage| m.files = vec![File::default(); 10 + more];
        assert_eq!(answers(&files), fits);
        let name = |m: &mut HistoryMessage| m.author_name = "a".repeat(1024 + more);
        assert_eq!(answers(&name), fits);
        let send_id = |m: &mut HistoryMessage| m.send_id = vec![1; 64 + more];
        assert_eq!(answers(&send_id), fits);
        let reactions = |m: &mut HistoryMessage| {
            let reaction = |number| Reaction {
                emoji: format!("{number:03}"),
                count: 1,
                mine: false,
            };
            m.reactions = (0..100 + more).map(reaction).collect();
        };
        assert_eq!(answers(&reactions), fits);
    }
}

/// The app finds them by the emoji, so two of the same would be one too many for ever.
#[test]
fn a_page_has_each_reaction_once() {
    let longest = "b".repeat(64);
    let too_long = "b".repeat(65);
    for (reactions, fits) in [
        (&[("a", 1), (&*longest, 2)][..], true),
        (&[("a", 1), ("a", 1)], false),
        (&[("b", 1), ("a", 1)], false),
        (&[("a", 0)], false),
        (&[("", 1)], false),
        (&[(&*too_long, 1)], false),
    ] {
        let mut page = page(&[9, 8], false);
        let reaction = |(emoji, count): &(&str, u32)| Reaction {
            emoji: (*emoji).to_owned(),
            count: *count,
            mine: false,
        };
        page.messages[1].reactions = reactions.iter().map(reaction).collect();
        let stand_in = StandIn::new(move |_, _| answer(200, &page));
        let got = stand_in.server().history(&token(), 3, None, 50);
        assert_eq!(got.is_ok(), fits, "{reactions:?}");
    }
}

#[test]
fn requests_share_a_connection_and_are_well_formed() {
    let stand_in = StandIn::with(true, |before, _| match before {
        0 => answer(200, &channels()),
        _ => answer(200, &page(&[9, 8], true)),
    });
    let mut server = stand_in.server();
    assert_eq!(server.channels(&token()).expect("an answer"), channels());
    let history = server.history(&token(), 3, Some(10), 1000);
    assert_eq!(history.expect("an answer"), page(&[9, 8], true));
    assert_eq!(
        stand_in.lines(),
        [
            (0, "GET /v1/channels".to_owned()),
            (
                0,
                "GET /v1/channels/3/messages?limit=100&before=10".to_owned()
            ),
        ]
    );
    let asked = stand_in.asked.lock().expect("no panic");
    assert_eq!(asked[0].token(), Some("duydas_a_1"));
    let host = format!("Host: localhost:{}", stand_in.port);
    assert!(asked[0].head.lines().any(|line| line == host));
    assert!(!asked[0].head.contains("Transfer-Encoding"));
}

#[test]
fn what_a_refusal_means() {
    type Case = (fn() -> Reply, Option<ErrorCode>, Option<u64>);
    let replies: [Case; 8] = [
        (
            || refuse(401, ErrorCode::UNAUTHORIZED, None),
            Some(ErrorCode::UNAUTHORIZED),
            None,
        ),
        (
            || refuse(429, ErrorCode::RATE_LIMITED, Some(1500)),
            Some(ErrorCode::RATE_LIMITED),
            Some(1500),
        ),
        // A wrong number does not silence the client for weeks.
        (
            || refuse(503, ErrorCode::INTERNAL, Some(u32::MAX)),
            Some(ErrorCode::INTERNAL),
            Some(3_600_000),
        ),
        (
            || {
                Reply::Say(written(
                    502,
                    "text/html",
                    "Retry-After: 7\r\n",
                    b"<p>no</p>",
                ))
            },
            Some(ErrorCode::INTERNAL),
            Some(7000),
        ),
        (
            || Reply::Say(written(429, "text/html", "Retry-After: 99999999\r\n", b"")),
            Some(ErrorCode::RATE_LIMITED),
            Some(3_600_000),
        ),
        // However long the page is, or whether it comes at all.
        (
            || {
                let mut page = written(504, "text/html", "", &vec![b' '; 2 << 20]);
                page.truncate(1000);
                Reply::Say(page)
            },
            Some(ErrorCode::INTERNAL),
            None,
        ),
        // Only the server itself can say that a token does not hold.
        (
            || Reply::Say(written(401, "text/html", "", b"<p>log in</p>")),
            None,
            None,
        ),
        (
            || {
                Reply::Say(written(
                    302,
                    "text/html",
                    "Location: https://example.org/\r\n",
                    b"",
                ))
            },
            None,
            None,
        ),
    ];
    for (index, (reply, code, wait)) in replies.into_iter().enumerate() {
        let stand_in = StandIn::new(move |_, _| reply());
        match (stand_in.server().channels(&token()), code) {
            (
                Err(Error::Refused {
                    code: got,
                    retry_after,
                }),
                Some(code),
            ) => {
                assert_eq!(got, code, "{index}");
                assert_eq!(retry_after, wait.map(Duration::from_millis), "{index}");
            }
            (Err(Error::NotDuydas(_)), None) => {}
            (other, _) => panic!("{index}: {other:?}"),
        }
    }
}

#[test]
fn a_connection_that_was_closed_meanwhile_is_no_trouble() {
    // It closes after each answer without saying so before.
    let stand_in =
        StandIn::new(|_, _| Reply::Last(written(200, PROTOBUF, "", &channels().encode())));
    let mut server = stand_in.server();
    for _ in 0..3 {
        assert_eq!(server.channels(&token()).expect("an answer"), channels());
        thread::sleep(Duration::from_millis(20));
    }
    let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
    assert_eq!(connections, [0, 1, 2]);
}

#[test]
fn only_what_does_no_harm_is_asked_twice() {
    // The second request over a connection meets its end.
    let closes = |before: usize, _: &_| match before {
        1 => Reply::Last(Vec::new()),
        _ => answer(200, &channels()),
    };
    let stand_in = StandIn::new(closes);
    let mut server = stand_in.server();
    server.channels(&token()).expect("an answer");
    server.channels(&token()).expect("an answer");
    let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
    assert_eq!(connections, [0, 0, 1]);

    // On a new connection it is not tried again: the server did get it.
    let stand_in = StandIn::new(|_, _| Reply::Last(Vec::new()));
    let lost = stand_in.server().channels(&token());
    assert!(matches!(lost, Err(Error::NoAnswer)), "{lost:?}");
    assert_eq!(stand_in.lines().len(), 1);

    // A password always goes over a new connection, and once.
    let stand_in = StandIn::new(closes);
    let mut server = stand_in.server();
    server.channels(&token()).expect("an answer");
    let password = Secret::new("correct horse battery".to_owned());
    let lost = server.sign_in("ada", &password, None, "laptop");
    assert!(matches!(lost, Err(Error::NoAnswer)), "{lost:?}");
    let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
    assert_eq!(connections, [0, 1]);
}

#[test]
fn an_answer_nobody_asked_for_is_not_taken() {
    // Also a long one, whose first piece says nothing yet.
    for (secure, length) in [(false, 10), (true, 10), (true, 5_000), (true, 100_000)] {
        let other = Channels {
            channels: vec![Channel {
                id: 1,
                name: "x".repeat(length),
            }],
        };
        let stand_in = StandIn::with(secure, move |_, _| {
            Reply::Later(
                written(200, PROTOBUF, "", &channels().encode()),
                written(200, PROTOBUF, "", &other.encode()),
            )
        });
        let mut server = stand_in.server();
        server.channels(&token()).expect("an answer");
        thread::sleep(Duration::from_millis(300));
        assert_eq!(server.channels(&token()).expect("an answer"), channels());
        let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
        assert_eq!(connections, [0, 1], "{length}");
    }
}

#[test]
fn a_part_of_an_answer_nobody_asked_for_is_noticed() {
    let other = Channels {
        channels: vec![Channel {
            id: 1,
            name: "x".to_owned(),
        }],
    };
    for (length, at_once) in [(3, false), (3, true), (60, false), (60, true)] {
        let other = other.encode();
        let stand_in = StandIn::with(true, move |before, _| {
            let good = written(200, PROTOBUF, "", &channels().encode());
            let other = written(200, PROTOBUF, "", &other);
            match before {
                0 => Reply::Part(good, other, length, at_once),
                _ => Reply::Say(good),
            }
        });
        let mut server = stand_in.server();
        server.channels(&token()).expect("an answer");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(server.channels(&token()).expect("an answer"), channels());
        let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
        assert_eq!(connections, [0, 1], "{length} {at_once}");
    }
}

#[test]
fn nothing_is_asked_after_a_stop() {
    let stand_in = StandIn::new(|_, _| answer(200, &channels()));
    let interrupt = Interrupt::new();
    let mut server = Server::new(stand_in.address(), stand_in.trust(), interrupt.clone());
    server.channels(&token()).expect("an answer");
    interrupt.stop();
    let stopped = server.channels(&token());
    assert!(
        matches!(stopped, Err(Error::Connect(ConnectError::Stopped))),
        "{stopped:?}"
    );
    assert_eq!(stand_in.lines().len(), 1);
}

#[test]
fn a_second_try_does_not_make_the_first_undone() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a client");
        // Nobody gets in after this one.
        drop(listener);
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).expect("a request") > 0);
        let answer = written(200, PROTOBUF, "", &channels().encode());
        socket.write_all(&answer).expect("sent");
        socket.read(&mut buffer).expect("a second request")
    });
    let trust = StandIn::new(|_, _| Reply::Nothing).trust();
    let address = Address::insecure("127.0.0.1", port);
    let mut server = Server::new(address, trust, Interrupt::new());
    server.channels(&token()).expect("an answer");
    let lost = server.sign_out(&token());
    assert!(peer.join().expect("no panic") > 0);
    assert!(matches!(lost, Err(Error::NoAnswer)), "{lost:?}");
}

#[test]
fn an_answer_that_is_not_whole_is_none() {
    let whole = written(200, PROTOBUF, "", &channels().encode());
    for end in 1..whole.len() {
        let part = whole[..end].to_vec();
        let stand_in = StandIn::new(move |_, _| Reply::Last(part.clone()));
        let cut = stand_in.server().channels(&token());
        assert!(matches!(cut, Err(Error::NoAnswer)), "{end}: {cut:?}");
    }
}

#[test]
fn an_answer_that_makes_no_sense_is_not_used() {
    let twice = Channels {
        channels: vec![
            channels().channels[0].clone(),
            channels().channels[0].clone(),
        ],
    };
    for body in [twice.encode(), vec![0xff; 5]] {
        let stand_in =
            StandIn::new(move |_, _| Reply::Say(written(200, PROTOBUF, "", &body.clone())));
        let refused = stand_in.server().channels(&token());
        assert!(matches!(refused, Err(Error::NotDuydas(200))), "{refused:?}");
    }
    let stand_in = StandIn::new(|_, _| Reply::Say(written(200, "text/html", "", b"")));
    let refused = stand_in.server().channels(&token());
    assert!(matches!(refused, Err(Error::NotDuydas(200))), "{refused:?}");
    let stand_in = StandIn::new(|_, _| Reply::Last(b"SSH-2.0-OpenSSH_9.9\r\n\r\n".to_vec()));
    let refused = stand_in.server().channels(&token());
    assert!(matches!(refused, Err(Error::NotDuydas(_))), "{refused:?}");

    for (sequences, more, fits) in [
        (&[9, 8, 5][..], true, true),
        (&[], false, true),
        // Paging back would not come to an end with these.
        (&[], true, false),
        (&[10, 9], true, false),
        (&[8, 9], true, false),
        (&[9, 9], true, false),
        (&[9, 0], true, false),
        (&[9, 8, 7, 6], true, false),
    ] {
        let reply = page(sequences, more);
        let stand_in = StandIn::new(move |_, _| answer(200, &reply));
        let got = stand_in.server().history(&token(), 3, Some(10), 3);
        assert_eq!(got.is_ok(), fits, "{sequences:?}: {got:?}");
    }
}

#[test]
fn a_file_that_was_begun_has_a_number_and_no_more_pieces_than_it_can() {
    let file = Attached {
        upload_id: [1; 16],
        path: "a".into(),
        name: "a".to_owned(),
        bytes: 1,
        changed_ns: 0,
        file_id: 0,
    };
    for (file_id, pieces, fits) in [(5, 0, true), (5, 1, true), (5, 2, false), (0, 0, false)] {
        let stand_in = StandIn::new(move |_, _| answer(200, &Upload { file_id, pieces }));
        let got = stand_in.server().new_file(&token(), &file);
        assert_eq!(got.is_ok(), fits, "{file_id} {pieces}: {got:?}");
    }
}

#[test]
fn a_token_that_cannot_be_sent_is_not_taken() {
    for bad in ["", "a b", "a\r\nX: y", &"a".repeat(513)] {
        let tokens = Tokens {
            access_token: bad.to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 1000,
        };
        let stand_in = StandIn::new(move |_, _| answer(200, &tokens));
        let password = Secret::new("correct horse battery".to_owned());
        let refused = stand_in.server().sign_in("ada", &password, None, "laptop");
        assert!(matches!(refused, Err(Error::NotDuydas(200))), "{refused:?}");
    }
}

#[test]
fn an_answer_without_a_length_ends_when_the_server_says_so() {
    let head = format!("HTTP/1.1 200 x\r\nContent-Type: {PROTOBUF}\r\n\r\n");
    let whole = [head.as_bytes(), &channels().encode()].concat();
    let ended = whole.clone();
    let stand_in = StandIn::with(true, move |_, _| Reply::Last(ended.clone()));
    let got = stand_in.server().channels(&token());
    assert_eq!(got.expect("an answer"), channels());
    // Without its word, someone on the way may have cut off the rest.
    let stand_in = StandIn::with(true, move |_, _| Reply::Cut(whole.clone()));
    let cut = stand_in.server().channels(&token());
    assert!(matches!(cut, Err(Error::NoAnswer)), "{cut:?}");
}

#[test]
fn an_answer_that_is_too_long_is_not_read() {
    // Good in every other way: 100 messages, and 100 times the same tokens.
    let page = |length: usize| Messages {
        messages: (1..=100)
            .rev()
            .map(|sequence| HistoryMessage {
                sequence,
                author_id: 1,
                created_at_ms: 1,
                content: "x".repeat(length),
                send_id: vec![1; 16],
                author_name: "x".repeat(32),
                reply_to: 0,
                reactions: Vec::new(),
                files: Vec::new(),
            })
            .collect(),
        more: true,
    };
    for (length, fits) in [(3_800, true), (4_000, false)] {
        let page = page(length);
        assert_eq!(page.encoded_len() as u64 <= PAGE, fits);
        let stand_in = StandIn::new(move |_, _| answer(200, &page));
        let got = stand_in.server().history(&token(), 3, None, 100);
        match got {
            Ok(_) => assert!(fits),
            Err(error) => assert!(!fits && matches!(error, Error::NotDuydas(200)), "{error:?}"),
        }
    }
    let tokens = Tokens {
        access_token: "a".repeat(200),
        refresh_token: "r".repeat(200),
        access_for_ms: 1,
    };
    for (times, fits) in [(1, true), (100, false)] {
        let tokens = tokens.encode().repeat(times);
        let stand_in = StandIn::new(move |_, _| Reply::Say(written(200, PROTOBUF, "", &tokens)));
        let got = stand_in.server().refresh(&token(), &[1; 16]).map(drop);
        match got {
            Ok(()) => assert!(fits),
            Err(error) => assert!(!fits && matches!(error, Error::NotDuydas(200)), "{error:?}"),
        }
    }
}

#[test]
fn an_old_connection_is_not_used_again() {
    let stand_in = StandIn::new(|_, _| answer(200, &channels()));
    let mut server = stand_in.server();
    server.channels(&token()).expect("an answer");
    let line = server.line.take().expect("it is kept");
    let line = line.still_good(Instant::now()).expect("it is new");
    let later = Instant::now() + Duration::from_secs(61);
    assert!(line.still_good(later).is_none());
}

#[test]
fn whoever_stops_does_not_know_what_was_done() {
    let stand_in = StandIn::new(|_, _| Reply::Nothing);
    let interrupt = Interrupt::new();
    let mut server = Server::new(stand_in.address(), stand_in.trust(), interrupt.clone());
    let password = Secret::new("correct horse battery".to_owned());
    let client = thread::spawn(move || {
        let first = server.sign_in("ada", &password, None, "laptop").map(drop);
        (
            first,
            server.sign_in("ada", &password, None, "laptop").map(drop),
        )
    });
    while stand_in.lines().is_empty() {
        thread::sleep(Duration::from_millis(5));
    }
    interrupt.stop();
    let (asked, not_asked) = client.join().expect("no panic");
    assert!(matches!(asked, Err(Error::NoAnswer)), "{asked:?}");
    let stopped = matches!(not_asked, Err(Error::Connect(ConnectError::Stopped)));
    assert!(stopped, "{not_asked:?}");
    assert_eq!(stand_in.lines().len(), 1);
}
