use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::body::WINDOW;
use super::*;

mod asking;
mod reading;
mod writing;

/// What came of some input, with nothing borrowed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Came {
    Request {
        line: String,
        host: String,
        fields: Vec<(String, Vec<u8>)>,
        body: Body,
    },
    Body(Vec<u8>),
    End,
    Refused(Error),
}

fn connection() -> Connection {
    Connection::new(Limits::default())
}

fn date() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(784_111_777)
}

/// Gives a connection the input in pieces that end at `cuts`, and answers every request at its
/// end. Pieces of one body are joined.
fn run(
    connection: &mut Connection,
    input: &[u8],
    cuts: impl IntoIterator<Item = usize>,
) -> Vec<Came> {
    let now = Instant::now();
    let mut came = Vec::new();
    let mut from = 0;
    for cut in cuts.into_iter().chain([input.len()]) {
        loop {
            let (used, event) = match connection.receive(&input[from..cut.max(from)], now) {
                Ok(received) => received,
                Err(error) => {
                    came.push(Came::Refused(error));
                    return came;
                }
            };
            from += used;
            assert!(from <= input.len());
            match event {
                Some(Event::Request(request)) => came.push(Came::Request {
                    line: format!(
                        "{} {} {:?} {:?}",
                        request.method, request.path, request.query, request.version
                    ),
                    host: request.host.to_owned(),
                    fields: request
                        .fields
                        .iter()
                        .map(|(name, value)| (name.to_owned(), value.to_vec()))
                        .collect(),
                    body: request.body,
                }),
                Some(Event::Body(piece)) => {
                    assert!(!piece.is_empty());
                    if let Some(Came::Body(body)) = came.last_mut() {
                        body.extend_from_slice(piece);
                    } else {
                        came.push(Came::Body(piece.to_vec()));
                    }
                }
                Some(Event::End) => {
                    came.push(Came::End);
                    connection
                        .respond(&mut Vec::new(), date(), Status::OK, &[], b"")
                        .expect("a response");
                }
                None => break,
            }
        }
    }
    came
}

/// What comes of the input, which has to be the same however it is cut.
fn came(input: impl AsRef<[u8]>) -> Vec<Came> {
    let input = input.as_ref();
    let whole = run(&mut connection(), input, []);
    for cut in 0..=input.len() {
        assert_eq!(run(&mut connection(), input, [cut]), whole, "cut at {cut}");
    }
    let bytes = run(&mut connection(), input, 0..input.len());
    assert_eq!(bytes, whole, "a byte at a time");
    whole
}

/// Why the first request was refused, if it was: what follows it may be nonsense too.
fn refused(input: impl AsRef<[u8]>) -> Option<Error> {
    came(input)
        .into_iter()
        .take_while(|came| *came != Came::End)
        .find_map(|came| match came {
            Came::Refused(error) => Some(error),
            _ => None,
        })
}

fn get(fields: &str) -> String {
    format!("GET / HTTP/1.1\r\nHost: a\r\n{fields}\r\n")
}

fn post(fields: &str, body: &str) -> String {
    format!("POST / HTTP/1.1\r\nHost: a\r\n{fields}\r\n{body}")
}

/// What was written, as text with LF for CR LF.
fn text(out: &[u8]) -> String {
    let text = std::str::from_utf8(out).expect("text");
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
    text.replace("\r\n", "\n")
}

/// A connection that got this whole request, and is to answer it.
fn asked(input: &str) -> Connection {
    let mut connection = connection();
    let mut rest = input.as_bytes();
    loop {
        let received = connection.receive(rest, Instant::now());
        let (used, event) = received.expect("a request");
        rest = &rest[used..];
        match event {
            Some(Event::End) => return connection,
            Some(_) => {}
            None => panic!("there is no end in {input:?}"),
        }
    }
}

/// A connection that got a head and some of the body.
fn asked_in_part(fields: &str, body: &str) -> Connection {
    let mut connection = connection();
    let came = run(&mut connection, post(fields, body).as_bytes(), []);
    assert!(matches!(came[0], Came::Request { .. }));
    assert!(!came.contains(&Came::End));
    connection
}

#[test]
fn dates_are_written() {
    let date = |seconds: u64| {
        let mut out = Vec::new();
        date::write(&mut out, UNIX_EPOCH + Duration::from_secs(seconds));
        String::from_utf8(out).expect("text")
    };
    // From `date -u`.
    for (seconds, text) in [
        (0, "Thu, 01 Jan 1970 00:00:00 GMT"),
        (784_111_777, "Sun, 06 Nov 1994 08:49:37 GMT"),
        (951_782_399, "Mon, 28 Feb 2000 23:59:59 GMT"),
        (951_782_400, "Tue, 29 Feb 2000 00:00:00 GMT"),
        (951_868_800, "Wed, 01 Mar 2000 00:00:00 GMT"),
        (1_798_761_599, "Thu, 31 Dec 2026 23:59:59 GMT"),
        (1_798_761_600, "Fri, 01 Jan 2027 00:00:00 GMT"),
        (4_107_542_400, "Mon, 01 Mar 2100 00:00:00 GMT"),
        (253_402_300_799, "Fri, 31 Dec 9999 23:59:59 GMT"),
        (253_402_300_800, "Fri, 31 Dec 9999 23:59:59 GMT"),
    ] {
        assert_eq!(date(seconds), text);
    }
    let mut out = Vec::new();
    date::write(&mut out, UNIX_EPOCH - Duration::from_secs(1));
    assert_eq!(out, b"Thu, 01 Jan 1970 00:00:00 GMT");
}

#[test]
fn requests_wait_for_their_turn() {
    let now = Instant::now();
    let mut connection = connection();
    let input = get("") + &post("Content-Length: 2\r\n", "hi") + &get("");
    let mut rest = input.as_bytes();
    let mut heads = 0;
    let mut ends = 0;
    let mut out = Vec::new();
    while ends < 3 {
        let (used, event) = connection.receive(rest, now).expect("a request");
        rest = &rest[used..];
        let mut respond = || connection.respond(&mut out, date(), Status::OK, &[], b"");
        match event {
            Some(Event::Request(_)) => {
                heads += 1;
                // It may be answered before its end was told.
                if heads == 1 {
                    assert_eq!(respond(), Ok(()));
                    assert_eq!(respond(), Err(Misuse::NoRequest));
                    assert!(!connection.waits());
                }
            }
            Some(Event::Body(body)) => assert_eq!(body, b"hi"),
            Some(Event::End) => {
                ends += 1;
                if ends > 1 {
                    assert!(connection.waits());
                    assert_eq!(connection.receive(rest, now), Ok((0, None)));
                    let response = connection.respond(&mut out, date(), Status::OK, &[], b"");
                    assert_eq!(response, Ok(()));
                }
                assert!(!connection.waits());
            }
            None => panic!("after {heads} requests"),
        }
    }
    assert_eq!((heads, rest.len()), (3, 0));
    assert!(!connection.closes());
}

#[test]
fn a_peer_has_its_time() {
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let time_out = |connection: &mut Connection| {
        let mut out = Vec::new();
        connection.time_out(&mut out, date());
        assert!(connection.closes());
        text(&out).lines().next().map(str::to_owned)
    };
    let late = Some("HTTP/1.1 408 Request Timeout".to_owned());

    // The first request's time begins with the connection, however little comes.
    let mut slow = connection();
    assert_eq!(slow.deadline(start), Some(at(10)));
    assert_eq!(slow.deadline(at(1)), Some(at(10)));
    slow.receive(b"G", at(9)).expect("some");
    assert_eq!(slow.deadline(at(9)), Some(at(10)));
    assert_eq!(time_out(&mut slow), late);
    let mut silent = connection();
    assert_eq!(silent.deadline(start), Some(at(10)));
    assert_eq!(time_out(&mut silent), None);

    // A body gets more with every 16 KiB, and not with less.
    let mut long = connection();
    let head = post("Content-Length: 100000\r\n", "");
    long.receive(head.as_bytes(), start).expect("a head");
    assert_eq!(long.deadline(start), Some(at(30)));
    let some = vec![0; WINDOW - 1];
    long.receive(&some, at(20)).expect("some");
    assert_eq!(long.deadline(at(20)), Some(at(30)));
    long.receive(b"x", at(25)).expect("some");
    assert_eq!(long.deadline(at(25)), Some(at(55)));
    long.receive(b"x", at(26)).expect("some");
    assert_eq!(long.deadline(at(26)), Some(at(55)));
    assert_eq!(time_out(&mut long), late);

    // The service has as long as it needs. Then the next request may take its time, but not once
    // it has begun.
    let mut kept = connection();
    kept.receive(get("").as_bytes(), start).expect("a head");
    assert_eq!(kept.deadline(start), None);
    kept.receive(b"", start).expect("the end");
    assert_eq!(kept.deadline(start), None);
    kept.respond(&mut Vec::new(), date(), Status::OK, &[], b"")
        .expect("a response");
    assert_eq!(kept.deadline(at(100)), Some(at(175)));
    assert_eq!(kept.deadline(at(101)), Some(at(175)));
    kept.receive(b"GET", at(170)).expect("some");
    assert_eq!(kept.deadline(at(170)), Some(at(180)));
    kept.receive(b"GET ", at(175)).expect("some");
    assert_eq!(kept.deadline(at(175)), Some(at(180)));

    // A request may be answered before its end is told, and nobody may ask for that.
    let mut answered = connection();
    let input = get("");
    let head = answered
        .receive(input.as_bytes(), start)
        .expect("a request");
    assert_eq!(head.0, input.len());
    assert_eq!(answered.deadline(start), None);
    let mut out = Vec::new();
    answered
        .respond(&mut out, date(), Status::OK, &[], b"")
        .expect("a response");
    assert_eq!(answered.deadline(at(40)), Some(at(40 + 75)));
    assert_eq!(time_out(&mut answered), None);
    assert!(answered.closes());

    // An empty line is nothing of a request, also half of it.
    for parts in [&["\r\n"][..], &["\r", "\r\n"]] {
        let mut idle = connection();
        run(&mut idle, get("").as_bytes(), []);
        assert_eq!(idle.deadline(start), Some(at(75)));
        for part in parts {
            idle.receive(part.as_bytes(), at(1)).expect("nothing");
            assert_eq!(idle.deadline(at(1)), Some(at(75)), "{part:?}");
        }
        assert_eq!(time_out(&mut idle), None);
    }

    let endless = Limits {
        head_within: Duration::MAX,
        ..Limits::default()
    };
    assert_eq!(Connection::new(endless).deadline(start), None);
}

#[test]
fn the_end_of_input_closes_after_the_answer() {
    // Nothing is complete.
    for input in ["", "GET / HT", &post("Content-Length: 5\r\n", "he")] {
        let mut connection = connection();
        run(&mut connection, input.as_bytes(), []);
        connection.end_of_input();
        assert!(connection.closes(), "{input:?}");
    }
    let mut connection = asked(&get(""));
    connection.end_of_input();
    assert!(!connection.closes());
    let mut out = Vec::new();
    connection
        .respond(&mut out, date(), Status::OK, &[], b"")
        .expect("a response");
    assert!(text(&out).contains("\nConnection: close\n"));
    assert!(connection.closes());
}

/// SplitMix64, so that a failure can be repeated.
struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) as usize % limit
    }
}

#[test]
fn damaged_input_is_read_the_same_however_it_is_cut() {
    let whole = [
        get("Connection: keep-alive, x\r\nUpgrade: websocket\r\n"),
        post("Content-Length: 12\r\n", "GET / HTTP/1"),
        post(
            "Transfer-Encoding: chunked\r\nExpect: 100-continue\r\n",
            "5;a=b\r\nhello\r\n1\r\n!\r\n0\r\nA: b\r\n\r\n",
        ),
        "OPTIONS * HTTP/1.1\r\nHost: [::1]:80\r\n\r\n".to_owned(),
        "GET http://a:1/b?c HTTP/1.0\r\n\r\n".to_owned(),
    ];
    let telling = b"\r\n\r\n\t :;,0159aF%/?*\0\x7f\xff";
    let mut rng = Rng(59);
    let (mut refused, mut read) = (0, 0);
    for _ in 0..20_000 {
        let mut input = Vec::new();
        for _ in 0..=rng.below(3) {
            input.extend_from_slice(whole[rng.below(whole.len())].as_bytes());
        }
        for _ in 0..rng.below(4) {
            let at = rng.below(input.len());
            match rng.below(4) {
                0 => input[at] = telling[rng.below(telling.len())],
                1 => input.insert(at, telling[rng.below(telling.len())]),
                2 if input.len() > 1 => drop(input.remove(at)),
                _ => input.truncate(at + 1),
            }
        }
        let at_once = run(&mut connection(), &input, []);
        let mut cuts: Vec<usize> = (0..rng.below(6)).map(|_| rng.below(input.len())).collect();
        cuts.sort_unstable();
        let cut = run(&mut connection(), &input, cuts.iter().copied());
        assert_eq!(cut, at_once, "\"{}\" cut at {cuts:?}", input.escape_ascii());
        match at_once.last() {
            Some(Came::Refused(_)) => refused += 1,
            Some(Came::End) => read += 1,
            _ => {}
        }
    }
    assert!(refused > 2000 && read > 2000, "{refused} {read}");
}
