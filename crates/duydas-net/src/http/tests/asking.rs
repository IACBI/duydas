//! The client's end.

use super::super::client::{Ask, Client, Error, Event, Limits, Response};
use super::*;

fn client() -> Client {
    Client::new(Limits::default())
}

fn ask<'a>(method: &'a str, target: &'a str) -> Ask<'a> {
    Ask {
        method,
        host: "chat.example.com",
        target,
        fields: &[],
    }
}

/// A client that waits for the response to a request of this method.
fn asked(method: &str) -> Client {
    let mut client = client();
    let asked = client.request(&mut Vec::new(), Instant::now(), &ask(method, "/"), b"");
    asked.expect("a request");
    client
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Came {
    Response(u16, Vec<(String, Vec<u8>)>, Body),
    Body(Vec<u8>),
    End,
    Switched,
    Failed(Error),
}

fn head(response: &Response<'_>) -> Came {
    let fields = response.fields.iter();
    let fields = fields.map(|(name, value)| (name.to_owned(), value.to_vec()));
    Came::Response(response.status.0, fields.collect(), response.body)
}

/// Gives a client the input in pieces that end at `cuts`, and then the end. Says what came, and
/// how much was not used.
fn run(
    client: &mut Client,
    input: &[u8],
    cuts: impl IntoIterator<Item = usize>,
) -> (Vec<Came>, usize) {
    let now = Instant::now();
    let mut came = Vec::new();
    let mut from = 0;
    for cut in cuts.into_iter().chain([input.len()]) {
        loop {
            let event = match client.receive(&input[from..cut.max(from)], now) {
                Ok((used, event)) => {
                    from += used;
                    event
                }
                Err(error) => {
                    assert!(client.closes());
                    assert_eq!(client.receive(b"more", now), Err(error));
                    assert_eq!(client.end_of_input(true), Err(error));
                    came.push(Came::Failed(error));
                    return (came, 0);
                }
            };
            match event {
                Some(Event::Response(response)) => came.push(head(&response)),
                Some(Event::Body(piece)) => {
                    assert!(!piece.is_empty());
                    if let Some(Came::Body(body)) = came.last_mut() {
                        body.extend_from_slice(piece);
                    } else {
                        came.push(Came::Body(piece.to_vec()));
                    }
                }
                Some(Event::End) => came.push(Came::End),
                Some(Event::Switched(_)) => came.push(Came::Switched),
                None => break,
            }
        }
    }
    match client.end_of_input(true) {
        Ok(Some(_)) => came.push(Came::End),
        Ok(None) => {}
        Err(error) => came.push(Came::Failed(error)),
    }
    (came, input.len() - from)
}

/// What comes of the input, which has to be the same however it is cut.
fn answer(method: &str, input: impl AsRef<[u8]>) -> Vec<Came> {
    let input = input.as_ref();
    let whole = run(&mut asked(method), input, []);
    for cut in 0..=input.len() {
        assert_eq!(run(&mut asked(method), input, [cut]), whole, "cut at {cut}");
    }
    let bytes = run(&mut asked(method), input, 0..input.len());
    assert_eq!(bytes, whole, "a byte at a time");
    assert_eq!(whole.1, 0);
    whole.0
}

fn failure(input: impl AsRef<[u8]>) -> Option<Error> {
    match answer("GET", input).last() {
        Some(Came::Failed(error)) => Some(*error),
        _ => None,
    }
}

fn malformed(what: &'static str) -> Option<Error> {
    Some(Error::Response(super::Error::Malformed(what)))
}

#[test]
fn requests_are_written() {
    let now = Instant::now();
    let write = |ask: &Ask<'_>, body: &[u8]| {
        let mut out = Vec::new();
        client()
            .request(&mut out, now, ask, body)
            .map(|()| text(&out))
    };
    let host = "Host: chat.example.com\n";
    assert_eq!(
        write(&ask("GET", "/a%20b?c=d"), b""),
        Ok(format!("GET /a%20b?c=d HTTP/1.1\n{host}\n"))
    );
    let fields = [("Accept", "application/json"), ("X-Empty", "")];
    let with = Ask {
        fields: &fields,
        ..ask("DELETE", "/")
    };
    assert_eq!(
        write(&with, b""),
        Ok(format!(
            "DELETE / HTTP/1.1\n{host}Accept: application/json\nX-Empty: \n\n"
        ))
    );
    for method in ["POST", "PUT", "PATCH"] {
        assert_eq!(
            write(&ask(method, "/"), b""),
            Ok(format!("{method} / HTTP/1.1\n{host}Content-Length: 0\n\n"))
        );
    }
    assert_eq!(
        write(&ask("POST", "/"), b"hello"),
        Ok(format!("POST / HTTP/1.1\n{host}Content-Length: 5\n\nhello"))
    );
    assert!(write(&ask("OPTIONS", "*"), b"").is_ok());

    for (method, target) in [
        ("", "/"),
        ("G T", "/"),
        ("GET\r\n", "/"),
        ("CONNECT", "/"),
        ("CONNECT", "a:443"),
        ("GET", ""),
        ("GET", "a"),
        ("GET", "*"),
        ("GET", "http://a/"),
        ("GET", "/a b"),
        ("GET", "/a#b"),
        ("GET", "/%2"),
        ("GET", "/ü"),
        ("GET", "/ HTTP/1.1\r\nA: b"),
    ] {
        let written = write(&ask(method, target), b"");
        assert_eq!(written, Err(Misuse::Target), "{method} {target}");
    }
    for host in [
        "",
        ":80",
        "a b",
        "a/",
        "user@a",
        "a\r\nB: c",
        "[::1",
        "a:b",
        "ü",
    ] {
        let ask = Ask {
            host,
            ..ask("GET", "/")
        };
        assert_eq!(write(&ask, b""), Err(Misuse::Target), "{host}");
    }
    for host in ["a", "a:8443", "192.0.2.7", "[::1]", "[::1]:8443"] {
        let ask = Ask {
            host,
            ..ask("GET", "/")
        };
        assert!(write(&ask, b"").is_ok(), "{host}");
    }
    for field in [
        ("Host", "b"),
        ("host", "b"),
        ("Content-Length", "1"),
        ("Transfer-Encoding", "chunked"),
        ("Connection", "close"),
        ("Upgrade", "h2c"),
        ("Expect", "100-continue"),
        ("", "a"),
        ("A ", "b"),
        ("A", "b\r\nC: d"),
        ("A", "b\nC: d"),
    ] {
        let fields = [field];
        let ask = Ask {
            fields: &fields,
            ..ask("GET", "/")
        };
        assert_eq!(write(&ask, b""), Err(Misuse::Field), "{field:?}");
    }
}

#[test]
fn a_body_may_come_in_pieces() {
    let now = Instant::now();
    let mut client = client();
    let mut out = Vec::new();
    assert_eq!(client.body(&mut out, b"x"), Err(Misuse::NoRequest));
    assert_eq!(client.finish(&mut out, now), Err(Misuse::NoRequest));
    let begun = client.begin(&mut out, now, &ask("POST", "/"), None);
    assert_eq!(begun, Ok(()));
    assert!(client.wants_body());
    let again = client.begin(&mut out, now, &ask("POST", "/"), None);
    assert_eq!(again, Err(Misuse::NoRequest));
    for piece in [&b"hello"[..], b"", &[b'x'; 17]] {
        assert_eq!(client.body(&mut out, piece), Ok(()));
    }
    assert_eq!(client.deadline(), None);
    assert_eq!(client.finish(&mut out, now), Ok(()));
    assert!(!client.wants_body());
    assert_eq!(client.finish(&mut out, now), Err(Misuse::NoRequest));
    assert!(
        text(&out)
            .ends_with("\nTransfer-Encoding: chunked\n\n5\nhello\n11\nxxxxxxxxxxxxxxxxx\n0\n\n")
    );

    let begin = |length| {
        let mut client = self::client();
        let begun = client.begin(&mut Vec::new(), now, &ask("POST", "/"), Some(length));
        begun.expect("a request");
        client
    };
    let mut long = begin(2);
    assert_eq!(long.body(&mut out, b"abc"), Err(Misuse::Length));
    assert_eq!(long.body(&mut out, b"ab"), Ok(()));
    assert!(!long.wants_body());
    assert_eq!(long.finish(&mut out, now), Ok(()));
    let mut short = begin(2);
    assert_eq!(short.body(&mut out, b"a"), Ok(()));
    assert_eq!(short.finish(&mut out, now), Err(Misuse::Length));
    assert!(short.closes());
}

#[test]
fn responses_end_where_they_say() {
    let field = |name: &str, value: &str| (name.to_owned(), value.as_bytes().to_vec());
    let length = field("Content-Length", "5");
    let hello = || Came::Body(b"hello".to_vec());
    assert_eq!(
        answer("GET", "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"),
        [
            Came::Response(200, vec![length.clone()], Body::Length(5)),
            hello(),
            Came::End
        ]
    );
    assert_eq!(
        answer(
            "GET",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2;a\r\nhe\r\n3\r\nllo\r\n0\r\nA: b\r\n\r\n"
        ),
        [
            Came::Response(
                200,
                vec![field("Transfer-Encoding", "chunked")],
                Body::Chunked
            ),
            hello(),
            Came::End
        ]
    );
    // Without either, the connection's end is the response's.
    for version in ["1.0", "1.1"] {
        assert_eq!(
            answer("GET", format!("HTTP/{version} 200 OK\r\n\r\nhello")),
            [
                Came::Response(200, vec![], Body::UntilClose),
                hello(),
                Came::End
            ]
        );
    }
    // These have no body, whatever they say.
    for (method, status) in [("HEAD", 200), ("GET", 204), ("GET", 304)] {
        let input = format!("HTTP/1.1 {status} \r\nContent-Length: 5\r\n\r\n");
        assert_eq!(
            answer(method, input),
            [
                Came::Response(status, vec![length.clone()], Body::None),
                Came::End
            ]
        );
    }
    // So nobody has to know how it would be coded, but it still has to be clear.
    for (method, status) in [("HEAD", 200), ("GET", 304)] {
        let head = format!("HTTP/1.1 {status} \r\nTransfer-Encoding: gzip, chunked\r\n");
        let came = answer(method, format!("{head}\r\n"));
        assert!(matches!(
            came[..],
            [Came::Response(_, _, Body::None), Came::End]
        ));
        let came = answer(method, format!("{head}Content-Length: 5\r\n\r\n"));
        assert!(matches!(came[..], [Came::Failed(Error::Response(_))]));
    }
    assert_eq!(
        failure("HTTP/1.1 200 \r\nTransfer-Encoding: gzip, chunked\r\n\r\n"),
        Some(Error::Response(super::Error::NotImplemented))
    );
    // Responses before the real one do not count.
    let input = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: a\r\n\r\nHTTP/1.1 404\r\nContent-Length: 0\r\n\r\n";
    let none = field("Content-Length", "0");
    assert_eq!(
        answer("GET", input),
        [Came::Response(404, vec![none], Body::None), Came::End]
    );
    let interim = |count| "HTTP/1.1 100 \r\n\r\n".repeat(count) + "HTTP/1.1 204 \r\n\r\n";
    assert_eq!(failure(interim(16)), None);
    assert_eq!(
        failure(interim(17)),
        malformed("too many interim responses")
    );
}

#[test]
fn what_can_be_read_in_two_ways_is_an_error() {
    let ok = "HTTP/1.1 200 OK\r\n";
    for (input, what) in [
        (
            format!("{ok}Content-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n"),
            "both a length and a transfer coding",
        ),
        (
            format!("{ok}Content-Length: 5\r\nContent-Length: 5\r\n\r\n"),
            "more than one length",
        ),
        (
            format!("{ok}Content-Length: 5, 5\r\n\r\n"),
            "a length that is none",
        ),
        (
            format!("{ok}Content-Length: +5\r\n\r\n"),
            "a length that is none",
        ),
        (
            format!("{ok}Transfer-Encoding: chunked, gzip\r\n\r\n"),
            "a body without an end",
        ),
        (
            "HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned(),
            "a transfer coding in HTTP/1.0",
        ),
        (format!("{ok}A: b\r\n c\r\n\r\n"), "a field that is none"),
        (format!("{ok}A : b\r\n\r\n"), "a field that is none"),
        (
            "HTTP/1.1 200 OK\nA: b\n\n".to_owned(),
            "a line that ends in a bare line feed",
        ),
        (
            format!("{ok}Transfer-Encoding: chunked\r\n\r\n1\r\nab\r\n"),
            "a chunk longer than its size",
        ),
    ] {
        assert_eq!(failure(&input), malformed(what), "{input:?}");
    }
    for line in [
        "",
        "HTTP/1.1",
        "HTTP/1.1 ",
        "HTTP/1.1 20",
        "HTTP/1.1 2000",
        "HTTP/1.1 600 No",
        "HTTP/1.1 099 No",
        "HTTP/1.1 2x0 No",
        "HTTP/1.1  200 OK",
        "HTTP/1.1\t200 OK",
        "http/1.1 200 OK",
        "ICY 200 OK",
        "GET / HTTP/1.1",
        "HTTP/1.1 200 O\0K",
    ] {
        let failed = failure(format!("{line}\r\nContent-Length: 0\r\n\r\n"));
        assert!(
            matches!(failed, Some(Error::Response(super::Error::Malformed(_)))),
            "{line:?} {failed:?}"
        );
    }
    assert_eq!(
        failure("HTTP/2.0 200 OK\r\n\r\n"),
        Some(Error::Response(super::Error::Version))
    );
}

#[test]
fn limits_count_to_the_byte() {
    let now = Instant::now();
    let limits = Limits {
        head: 60,
        fields: 2,
        body: 5,
        ..Limits::default()
    };
    let give = |input: &str| {
        let mut client = Client::new(limits.clone());
        let asked = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
        asked.expect("a request");
        match run(&mut client, input.as_bytes(), []).0.pop() {
            Some(Came::Failed(Error::Response(error))) => Some(error),
            _ => None,
        }
    };
    // 60 bytes with 17 of the first line, 2 of the last, and "A: " and an end around the value.
    let long = |length| format!("HTTP/1.1 204 No\r\nA: {}\r\n\r\n", "x".repeat(length));
    assert_eq!(long(36).len(), 60);
    assert_eq!(give(&long(36)), None);
    let too_large = Some(super::Error::FieldsTooLarge);
    assert_eq!(give(&long(37)), too_large);
    assert_eq!(give(&"x".repeat(61)), too_large);
    assert_eq!(give("HTTP/1.1 204 \r\nA: b\r\nC: d\r\n\r\n"), None);
    assert_eq!(
        give("HTTP/1.1 204 \r\nA: b\r\nC: d\r\nE: f\r\n\r\n"),
        too_large
    );
    let too_long = Some(super::Error::BodyTooLarge);
    for (head, five, six) in [
        ("Content-Length: 5\r\n", "hello", None),
        ("", "hello", Some("hello!")),
        (
            "Transfer-Encoding: chunked\r\n",
            "5\r\nhello\r\n0\r\n\r\n",
            Some("5\r\nhello\r\n1\r\n!\r\n0\r\n\r\n"),
        ),
    ] {
        let head = format!("HTTP/1.1 200 \r\n{head}\r\n");
        assert_eq!(give(&format!("{head}{five}")), None);
        if let Some(six) = six {
            assert_eq!(give(&format!("{head}{six}")), too_long);
        }
    }
    let six = "HTTP/1.1 200 \r\nContent-Length: 6\r\n\r\nhello!";
    assert_eq!(give(six), too_long);
    let mut client = Client::new(limits);
    client
        .request(&mut Vec::new(), now, &ask("GET", "/"), b"")
        .expect("a request");
    let (used, response) = client.receive(six.as_bytes(), now).expect("a head");
    assert!(matches!(response, Some(Event::Response(_))));
    client.limit_body(6);
    let body = client.receive(&six.as_bytes()[used..], now);
    assert_eq!(body, Ok((6, Some(Event::Body(b"hello!")))));
}

/// One response after the other, as long as both sides agree to go on.
#[test]
fn a_connection_is_used_again() {
    let now = Instant::now();
    let good = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
    let mut kept = client();
    for _ in 0..3 {
        assert!(kept.is_idle());
        let asked = kept.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
        assert_eq!(asked, Ok(()));
        assert!(!kept.is_idle());
        let too_soon = kept.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
        assert_eq!(too_soon, Err(Misuse::NoRequest));
        let mut rest = good.as_bytes();
        loop {
            let (used, event) = kept.receive(rest, now).expect("a response");
            rest = &rest[used..];
            if event == Some(Event::End) {
                break;
            }
            assert!(event.is_some());
        }
    }
    assert_eq!(kept.receive(b"", now), Ok((0, None)));
    // Nobody asked for this.
    assert_eq!(kept.receive(b"H", now), Err(Error::Unasked));
    assert!(kept.closes());

    // It is told at once, before the next request could take it for its answer.
    let mut client = asked("GET");
    let two = b"HTTP/1.1 204 \r\n\r\nHTTP/1.1 200 \r\n\r\n";
    let (used, _) = client.receive(two, now).expect("a head");
    let end = client.receive(&two[used..], now);
    assert_eq!(end, Ok((0, Some(Event::End))));
    assert!(client.closes() && !client.is_idle());
    let next = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
    assert_eq!(next, Err(Misuse::NoRequest));
    assert_eq!(client.receive(&two[used..], now), Err(Error::Unasked));

    let two = good.repeat(2);
    assert_eq!(
        run(&mut asked("GET"), two.as_bytes(), []).0.last(),
        Some(&Came::Failed(Error::Unasked))
    );

    for input in [
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: x, Close\r\n\r\n",
        "HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n",
    ] {
        let mut client = asked("GET");
        let (used, _) = client.receive(input.as_bytes(), now).expect("a head");
        assert_eq!(used, input.len());
        assert!(!client.closes());
        assert_eq!(client.receive(b"", now), Ok((0, Some(Event::End))));
        assert!(client.closes(), "{input:?}");
        // What still comes is thrown away.
        assert_eq!(client.receive(b"more", now), Ok((4, None)));
        let asked = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
        assert_eq!(asked, Err(Misuse::NoRequest));
    }
}

/// What counts for one response begins anew with the next.
#[test]
fn each_request_begins_anew() {
    let now = Instant::now();
    let answer = "HTTP/1.1 100 \r\n\r\n".repeat(16) + "HTTP/1.1 204 \r\n\r\n";
    let mut client = client();
    for _ in 0..2 {
        let asked = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
        asked.expect("a request");
        let (used, event) = client.receive(answer.as_bytes(), now).expect("a response");
        assert_eq!(used, answer.len());
        assert!(matches!(event, Some(Event::Response(_))));
        assert_eq!(client.receive(b"", now), Ok((0, Some(Event::End))));
    }
    // The server closed it in the meantime, so this request can be sent again.
    let asked = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
    asked.expect("a request");
    assert_eq!(client.end_of_input(false), Err(Error::NoResponse));
}

#[test]
fn an_answer_may_come_before_the_request_is_done() {
    let now = Instant::now();
    let mut client = client();
    let mut out = Vec::new();
    let begun = client.begin(&mut out, now, &ask("POST", "/"), Some(100));
    begun.expect("a request");
    client.body(&mut out, b"some").expect("a body");
    let length = out.len();
    let input = b"HTTP/1.1 413 \r\nContent-Length: 0\r\n\r\n";
    let (used, event) = client.receive(input, now).expect("a response");
    assert_eq!(used, input.len());
    let Some(Event::Response(response)) = event else {
        panic!("{event:?}");
    };
    assert_eq!(response.status, Status::CONTENT_TOO_LARGE);
    assert!(!client.wants_body());
    assert_eq!(client.body(&mut out, &[0; 1000]), Ok(()));
    assert_eq!(client.finish(&mut out, now), Ok(()));
    assert_eq!(out.len(), length);
    assert_eq!(client.receive(b"", now), Ok((0, Some(Event::End))));
    assert!(client.closes());
}

#[test]
fn a_connection_may_end() {
    let end = |input: &str, said: bool| {
        let mut client = asked("GET");
        let mut rest = input.as_bytes();
        while let Ok((used, Some(_))) = client.receive(rest, Instant::now()) {
            rest = &rest[used..];
            if rest.is_empty() {
                break;
            }
        }
        let end = client.end_of_input(said);
        assert!(client.closes());
        end
    };
    let ok = "HTTP/1.1 200 OK\r\n";
    for said in [true, false] {
        assert_eq!(end("", said), Err(Error::NoResponse));
        for input in [
            "H".to_owned(),
            ok.to_owned(),
            "HTTP/1.1 100 \r\n\r\n".to_owned(),
            format!("{ok}Content-Length: 5\r\n\r\n"),
            format!("{ok}Content-Length: 5\r\n\r\nhell"),
            format!("{ok}Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n"),
            format!("{ok}Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n"),
        ] {
            assert_eq!(end(&input, said), Err(Error::CutOff), "{input:?}");
        }
        // It was whole, though nobody had asked for its end.
        let whole = format!("{ok}Content-Length: 5\r\n\r\nhello");
        assert_eq!(end(&whole, said), Ok(Some(Event::End)));
    }
    // Anyone could have cut this one.
    let open = format!("{ok}\r\nhello");
    assert_eq!(end(&open, true), Ok(Some(Event::End)));
    assert_eq!(end(&open, false), Err(Error::CutOff));

    let mut idle = client();
    assert_eq!(idle.end_of_input(false), Ok(None));
    assert!(idle.closes());
}

#[test]
fn a_server_has_its_time() {
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let mut client = client();
    assert_eq!(client.deadline(), None);
    let mut out = Vec::new();
    client
        .request(&mut out, start, &ask("GET", "/"), b"")
        .expect("a request");
    assert_eq!(client.deadline(), Some(at(30)));
    // Neither a part nor a response that is not the real one gives it more.
    client
        .receive(b"HTTP/1.1 100 \r\n\r\nHTTP", at(20))
        .expect("some");
    assert_eq!(client.deadline(), Some(at(30)));
    let mut late = asked("GET");
    assert_eq!(late.time_out(), Err(Error::TooSlow));
    assert!(late.closes());
    assert_eq!(late.receive(b"", start), Err(Error::TooSlow));

    let rest = b"HTTP/1.1 200 \r\nContent-Length: 40000\r\n\r\n";
    client.receive(rest, at(25)).expect("a head");
    assert_eq!(client.deadline(), Some(at(55)));
    client
        .receive(&vec![0; WINDOW - 1], at(50))
        .expect("a body");
    assert_eq!(client.deadline(), Some(at(55)));
    client.receive(b"x", at(54)).expect("a body");
    assert_eq!(client.deadline(), Some(at(84)));
    client
        .receive(&vec![0; 40_000 - WINDOW], at(60))
        .expect("a body");
    let end = client.receive(b"", at(61));
    assert_eq!(end, Ok((0, Some(Event::End))));
    // Then it waits for the next request, whose sending has no deadline.
    assert_eq!(client.deadline(), Some(at(121)));
    let begun = client.begin(&mut out, at(69), &ask("POST", "/"), None);
    begun.expect("a request");
    assert_eq!(client.deadline(), None);
    client.finish(&mut out, at(70)).expect("an end");
    client
        .receive(b"HTTP/1.1 204 \r\n\r\n", at(71))
        .expect("a head");
    client.receive(b"", at(72)).expect("an end");
    assert_eq!(client.deadline(), Some(at(132)));
    // At that time it is too late for one more.
    let mut idle = asked("GET");
    idle.receive(b"HTTP/1.1 204 \r\n\r\n", start)
        .expect("a head");
    idle.receive(b"", start).expect("an end");
    assert_eq!(idle.time_out(), Ok(()));
    assert!(idle.closes());
    let late = client.request(&mut out, at(132), &ask("GET", "/"), b"");
    assert_eq!(late, Err(Misuse::NoRequest));
    assert!(client.closes());
    assert_eq!(client.time_out(), Ok(()));
    assert!(client.closes());
    assert_eq!(client.deadline(), None);
}

#[test]
fn another_protocol_can_take_over() {
    let now = Instant::now();
    let offer = || {
        let mut client = client();
        let mut out = Vec::new();
        let asked = client.upgrade(&mut out, now, &ask("GET", "/"), "websocket");
        asked.expect("a request");
        assert!(text(&out).ends_with("\nConnection: upgrade\nUpgrade: websocket\n\n"));
        client
    };
    let switch =
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: WebSocket\r\n\r\n";
    let input = format!("{switch}\x01\x02");
    let mut client = offer();
    let (used, event) = client.receive(input.as_bytes(), now).expect("a response");
    assert_eq!(used, switch.len());
    assert!(matches!(event, Some(Event::Switched(_))));
    // What follows is not HTTP's.
    assert_eq!(client.receive(b"\x01\x02", now), Ok((0, None)));
    assert_eq!(client.deadline(), None);
    assert!(!client.closes() && !client.is_idle());
    assert_eq!(client.end_of_input(true), Ok(None));

    let wrong = Err(Error::Response(super::Error::Malformed(
        "a protocol that was not offered",
    )));
    for input in [
        switch.replace("WebSocket", "h2c"),
        switch.replace("WebSocket", "WebSocket, h2c"),
        switch.replace("Upgrade: WebSocket\r\n", ""),
        switch.replace("Connection: Upgrade\r\n", ""),
        switch.replace("1.1", "1.0"),
    ] {
        assert_eq!(offer().receive(input.as_bytes(), now), wrong, "{input:?}");
    }
    let mut plain = asked("GET");
    assert_eq!(plain.receive(switch.as_bytes(), now), wrong);

    // The server may also just answer, and the connection goes on.
    let mut client = offer();
    let input = "HTTP/1.1 401 \r\nContent-Length: 0\r\n\r\n";
    let (_, event) = client.receive(input.as_bytes(), now).expect("a response");
    assert!(matches!(event, Some(Event::Response(_))));
    assert_eq!(client.receive(b"", now), Ok((0, Some(Event::End))));
    let asked = client.request(&mut Vec::new(), now, &ask("GET", "/"), b"");
    assert_eq!(asked, Ok(()));
    assert_eq!(client.receive(switch.as_bytes(), now), wrong);

    let mut client = self::client();
    let bad = client.upgrade(&mut Vec::new(), now, &ask("GET", "/"), "a\r\nb");
    assert_eq!(bad, Err(Misuse::Field));
    assert!(client.is_idle());
}

/// What neither a query, a value nor a body may do is to come into a log.
#[test]
fn nothing_secret_is_shown() {
    let fields = [("Authorization", "secret")];
    let ask = Ask {
        fields: &fields,
        ..ask("GET", "/path?token=secret")
    };
    let shown = format!("{ask:?}");
    assert!(shown.contains("/path") && shown.contains("Authorization"));
    assert!(!shown.contains("secret"));
    let mut client = asked("GET");
    let input = b"HTTP/1.1 200 \r\nSet-Cookie: secret\r\n\r\nsecret";
    let (used, event) = client.receive(input, Instant::now()).expect("a head");
    let shown = format!("{event:?}");
    assert!(shown.contains("Set-Cookie") && !shown.contains("secret"));
    let body = client.receive(&input[used..], Instant::now());
    assert_eq!(format!("{body:?}"), "Ok((6, Some(Body(6 bytes))))");
}

/// Both ends understand each other.
#[test]
fn a_client_and_a_server_talk() {
    let now = Instant::now();
    let mut client = client();
    let mut server = connection();
    for length in [0, 1, 5000, 100_000] {
        let body: Vec<u8> = (0..length).map(|at| at as u8).collect();
        for chunked in [false, true] {
            let mut out = Vec::new();
            if chunked {
                let begun = client.begin(&mut out, now, &ask("PUT", "/a?b"), None);
                begun.expect("a request");
                for piece in body.chunks(3000) {
                    client.body(&mut out, piece).expect("a piece");
                }
                client.finish(&mut out, now).expect("an end");
            } else {
                let asked = client.request(&mut out, now, &ask("PUT", "/a?b"), &body);
                asked.expect("a request");
            }
            let mut got = Vec::new();
            let mut rest = &out[..];
            let mut back = Vec::new();
            loop {
                let (used, event) = server.receive(rest, now).expect("a request");
                rest = &rest[used..];
                match event.expect("an event") {
                    super::Event::Request(request) => {
                        assert_eq!((request.path, request.query), ("/a", Some("b")));
                        assert_eq!(request.host, "chat.example.com");
                    }
                    super::Event::Body(piece) => got.extend_from_slice(piece),
                    super::Event::End => break,
                }
            }
            assert!(got == body && rest.is_empty());
            let length = (!chunked).then_some(body.len() as u64);
            let begun = server.begin(&mut back, date(), Status::OK, &[], length);
            begun.expect("a response");
            for piece in body.chunks(7000) {
                server.body(&mut back, piece).expect("a piece");
            }
            server.finish(&mut back).expect("an end");
            let mut got = Vec::new();
            let mut rest = &back[..];
            loop {
                let (used, event) = client.receive(rest, now).expect("a response");
                rest = &rest[used..];
                match event.expect("an event") {
                    Event::Response(response) => assert_eq!(response.status, Status::OK),
                    Event::Body(piece) => got.extend_from_slice(piece),
                    Event::End => break,
                    Event::Switched(_) => panic!("nothing was offered"),
                }
            }
            assert!(got == body && rest.is_empty() && client.is_idle());
        }
    }
}

#[test]
fn damaged_responses_are_read_the_same_however_they_are_cut() {
    let whole = [
        "HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\nHTTP/1.1 200",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;a=b\r\nhello\r\n1\r\n!\r\n0\r\nA: b\r\n\r\n",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
        "HTTP/1.0 200 OK\r\n\r\nuntil the end",
        "HTTP/1.1 101 \r\nConnection: upgrade\r\nUpgrade: a\r\n\r\nother",
    ];
    let telling = b"\r\n\r\n\t :;,0159aF%/?*\0\x7f\xff";
    let mut rng = Rng(63);
    let (mut failed, mut read) = (0, 0);
    for _ in 0..20_000 {
        let mut input = whole[rng.below(whole.len())].as_bytes().to_vec();
        for _ in 0..rng.below(4) {
            let at = rng.below(input.len());
            match rng.below(4) {
                0 => input[at] = telling[rng.below(telling.len())],
                1 => input.insert(at, telling[rng.below(telling.len())]),
                2 if input.len() > 1 => drop(input.remove(at)),
                _ => input.truncate(at + 1),
            }
        }
        let offer = || {
            let mut client = client();
            let asked = client.upgrade(&mut Vec::new(), Instant::now(), &ask("GET", "/"), "a");
            asked.expect("a request");
            client
        };
        let at_once = run(&mut offer(), &input, []);
        let mut cuts: Vec<usize> = (0..rng.below(6)).map(|_| rng.below(input.len())).collect();
        cuts.sort_unstable();
        let cut = run(&mut offer(), &input, cuts.iter().copied());
        assert_eq!(cut, at_once, "\"{}\" cut at {cuts:?}", input.escape_ascii());
        match at_once.0.last() {
            Some(Came::Failed(_)) => failed += 1,
            Some(Came::End | Came::Switched) => read += 1,
            _ => {}
        }
    }
    assert!(failed > 2000 && read > 2000, "{failed} {read}");
}
