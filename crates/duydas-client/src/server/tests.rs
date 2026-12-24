use super::*;
use crate::stand_in::{Reply, StandIn, answer, refuse, written};
use duydas_proto::requests::{Channel, HistoryMessage};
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
    };
    Messages {
        messages: sequences.iter().map(message).collect(),
        more,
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
    let replies: [Case; 6] = [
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
    let lost = server.sign_in("ada", &password, "laptop");
    assert!(matches!(lost, Err(Error::NoAnswer)), "{lost:?}");
    let connections: Vec<usize> = stand_in.lines().iter().map(|line| line.0).collect();
    assert_eq!(connections, [0, 1]);
}

#[test]
fn an_answer_nobody_asked_for_is_not_taken() {
    let other = Channels {
        channels: vec![Channel {
            id: 1,
            name: "someone else's".to_owned(),
        }],
    };
    let stand_in = StandIn::new(move |_, _| {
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
    assert_eq!(connections, [0, 1]);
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
fn a_token_that_cannot_be_sent_is_not_taken() {
    for bad in ["", "a b", "a\r\nX: y", &"a".repeat(513)] {
        let tokens = Tokens {
            access_token: bad.to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 1000,
        };
        let stand_in = StandIn::new(move |_, _| answer(200, &tokens));
        let password = Secret::new("correct horse battery".to_owned());
        let refused = stand_in.server().sign_in("ada", &password, "laptop");
        assert!(matches!(refused, Err(Error::NotDuydas(200))), "{refused:?}");
    }
}
