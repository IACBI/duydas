//! What a connection writes, and when it closes.

use super::*;

#[test]
fn responses_are_framed() {
    let mut connection = asked(&get(""));
    let mut out = Vec::new();
    let fields = [("Content-Type", "text/plain"), ("X", "")];
    connection
        .respond(&mut out, date(), Status::OK, &fields, b"hello")
        .expect("a response");
    assert_eq!(
        text(&out),
        "HTTP/1.1 200 OK\nDate: Sun, 06 Nov 1994 08:49:37 GMT\nContent-Type: text/plain\nX: \n\
         Content-Length: 5\n\nhello"
    );
    assert!(!connection.closes());

    // In pieces, with the length told before, and without.
    let pieces = |request: &str, length: Option<u64>| {
        let mut connection = asked(request);
        let mut out = Vec::new();
        connection
            .begin(&mut out, date(), Status(299), &[], length)
            .expect("a response");
        for piece in [&b"hello"[..], b"", b" world, how are you?"] {
            connection.body(&mut out, piece).expect("a piece");
        }
        connection.finish(&mut out).expect("an end");
        let text = text(&out);
        let start = "HTTP/1.1 299 \nDate: Sun, 06 Nov 1994 08:49:37 GMT\n";
        let rest = text.strip_prefix(start).expect("a start").to_owned();
        (rest, connection.closes())
    };
    let get = get("");
    let last = super::get("Connection: x, Close\r\n");
    let head = get.replace("GET", "HEAD");
    let old = "GET / HTTP/1.0\r\n\r\n";
    let chunks = "5\nhello\n14\n world, how are you?\n0\n\n";
    let whole = "hello world, how are you?";
    let chunked = "Transfer-Encoding: chunked\n";
    let close = "Connection: close\n";
    for (request, length, response, closes) in [
        (
            &get[..],
            Some(25),
            format!("Content-Length: 25\n\n{whole}"),
            false,
        ),
        (&get, None, format!("{chunked}\n{chunks}"), false),
        (&last, None, format!("{chunked}{close}\n{chunks}"), true),
        (
            old,
            Some(25),
            format!("Content-Length: 25\n{close}\n{whole}"),
            true,
        ),
        (old, None, format!("{close}\n{whole}"), true),
        (&head, Some(25), "Content-Length: 25\n\n".to_owned(), false),
        (&head, None, "\n".to_owned(), false),
    ] {
        let wanted = (response, closes);
        assert_eq!(pieces(request, length), wanted, "{request:?} {length:?}");
    }
}

#[test]
fn some_responses_have_no_body() {
    for (method, status, body, fields) in [
        ("HEAD", Status::OK, &b"hello"[..], "Content-Length: 5\n"),
        ("GET", Status::NO_CONTENT, b"", ""),
        ("GET", Status::NOT_MODIFIED, b"", ""),
        ("HEAD", Status::NO_CONTENT, b"", ""),
    ] {
        let mut connection = asked(&get("").replace("GET", method));
        let mut out = Vec::new();
        connection
            .respond(&mut out, date(), status, &[], body)
            .expect("a response");
        let text = text(&out);
        let end = format!("08:49:37 GMT\n{fields}\n");
        assert!(text.ends_with(&end), "{text}");
        assert!(!connection.closes());
        let next = run(&mut connection, get("").as_bytes(), []);
        assert_eq!(next.len(), 2);
    }
    // Nor do they have one in pieces.
    let mut connection = asked(&get(""));
    let mut out = Vec::new();
    let begun = connection.begin(&mut out, date(), Status::NO_CONTENT, &[], None);
    assert_eq!(begun, Ok(()));
    assert!(!text(&out).contains("Transfer-Encoding"));
    assert!(!connection.wants_body());
    assert_eq!(connection.body(&mut out, b"a"), Err(Misuse::Length));
    assert_eq!(connection.finish(&mut out), Ok(()));

    // This one has to say so.
    let reset = Status(205);
    let mut connection = asked(&get(""));
    assert_eq!(
        respond(&mut connection, reset, &[], b"a"),
        Err(Misuse::Length)
    );
    out.clear();
    let begun = connection.begin(&mut out, date(), reset, &[], None);
    assert_eq!(begun, Ok(()));
    assert!(text(&out).contains("\nContent-Length: 0\n"));
    assert_eq!(connection.body(&mut out, b"a"), Err(Misuse::Length));
}

#[test]
fn the_server_closes_after_a_response() {
    let mut connection = asked(&get(""));
    connection.close_after_response();
    assert!(connection.waits());
    let mut out = Vec::new();
    connection
        .respond(&mut out, date(), Status::OK, &[], b"")
        .expect("a response");
    assert!(text(&out).contains("\nConnection: close\n"));
    assert!(connection.closes());
}

#[test]
fn it_says_whether_a_body_is_wanted() {
    let get = get("");
    for (request, length, wanted) in [
        (&get[..], None, true),
        (&get, Some(1), true),
        (&get, Some(0), false),
        ("GET / HTTP/1.0\r\n\r\n", None, true),
        (&get.replace("GET", "HEAD"), None, false),
        (&get.replace("GET", "HEAD"), Some(1), false),
    ] {
        let mut connection = asked(request);
        assert!(!connection.wants_body());
        let mut out = Vec::new();
        connection
            .begin(&mut out, date(), Status::OK, &[], length)
            .expect("a response");
        assert_eq!(connection.wants_body(), wanted, "{request:?} {length:?}");
    }
}

/// Answers with a whole response, of which nothing may be there if it is refused.
fn respond(
    connection: &mut Connection,
    status: Status,
    fields: &[(&str, &str)],
    body: &[u8],
) -> Result<(), Misuse> {
    let mut out = Vec::new();
    let result = connection.respond(&mut out, date(), status, fields, body);
    assert_eq!(out.is_empty(), result.is_err());
    result
}

#[test]
fn a_wrong_response_is_not_begun() {
    let ok = Status::OK;
    let none = Err(Misuse::NoRequest);
    assert_eq!(respond(&mut connection(), ok, &[], b""), none);
    let mut connection = asked(&get(""));
    for (name, value) in [
        ("", "a"),
        ("a b", "c"),
        ("a:", "b"),
        ("a\r\nb", "c"),
        ("a", "b\r\nSet-Cookie: c"),
        ("a", "b\nc"),
        ("a", "b\0"),
        ("Content-Length", "1"),
        ("transfer-encoding", "chunked"),
        ("CONNECTION", "close"),
        ("Date", "now"),
    ] {
        let result = respond(&mut connection, ok, &[("x", "y"), (name, value)], b"");
        assert_eq!(result, Err(Misuse::Field), "{name:?}: {value:?}");
    }
    for status in [0, 100, 101, 199, 600, 1000] {
        let result = respond(&mut connection, Status(status), &[], b"");
        assert_eq!(result, Err(Misuse::Status), "{status}");
    }
    for status in [Status::NO_CONTENT, Status::NOT_MODIFIED] {
        let result = respond(&mut connection, status, &[], b"a");
        assert_eq!(result, Err(Misuse::Length));
    }
    let mut out = Vec::new();
    assert_eq!(connection.body(&mut out, b"a"), none);
    assert_eq!(connection.finish(&mut out), none);
    // After all that it can still be answered, but only once.
    assert_eq!(respond(&mut connection, ok, &[], b"a"), Ok(()));
    assert_eq!(respond(&mut connection, ok, &[], b"a"), none);

    // Longer than it said, and shorter.
    let mut connection = asked(&get(""));
    let begun = connection.begin(&mut out, date(), ok, &[], Some(5));
    assert_eq!(begun, Ok(()));
    assert_eq!(respond(&mut connection, ok, &[], b""), none);
    out.clear();
    assert_eq!(connection.body(&mut out, b"hello!"), Err(Misuse::Length));
    assert!(out.is_empty());
    assert_eq!(connection.body(&mut out, b"hell"), Ok(()));
    assert_eq!(connection.finish(&mut out), Err(Misuse::Length));
    assert!(connection.closes());
}

#[test]
fn an_answer_before_the_bodys_end_closes_the_connection() {
    let now = Instant::now();
    for (fields, body) in [
        ("Content-Length: 5\r\n", "he"),
        ("Transfer-Encoding: chunked\r\n", "2\r\nhe\r\n"),
    ] {
        let mut connection = asked_in_part(fields, body);
        let mut out = Vec::new();
        connection
            .respond(&mut out, date(), Status::FORBIDDEN, &[], b"no")
            .expect("a response");
        assert!(text(&out).contains("\nConnection: close\n"));
        assert!(connection.closes());
        // What comes is the body's, and must not be read as a request.
        let rest = get("");
        let thrown_away = Ok((rest.len(), None));
        assert_eq!(connection.receive(rest.as_bytes(), now), thrown_away);
        assert_eq!(connection.deadline(now), None);
    }
    // The rest comes while the response is written.
    let mut connection = asked_in_part("Content-Length: 5\r\n", "he");
    let mut out = Vec::new();
    let begun = connection.begin(&mut out, date(), Status::OK, &[], None);
    assert_eq!(begun, Ok(()));
    assert!(text(&out).contains("\nConnection: close\n"));
    let rest = connection.receive(b"llo", now);
    assert_eq!(rest, Ok((3, Some(Event::Body(b"llo")))));
    assert_eq!(connection.receive(b"", now), Ok((0, Some(Event::End))));
    assert!(!connection.closes());
    assert_eq!(connection.finish(&mut out), Ok(()));
    assert!(connection.closes());
}

#[test]
fn a_peer_that_waits_is_told_to_go_on() {
    let proceed = |connection: &mut Connection| {
        let mut out = Vec::new();
        connection.proceed(&mut out);
        text(&out)
    };
    let wait = "Content-Length: 5\r\nExpect: 100-Continue\r\n";
    let mut connection = asked_in_part(wait, "");
    assert_eq!(proceed(&mut connection), "HTTP/1.1 100 Continue\n\n");
    assert_eq!(proceed(&mut connection), "", "once");
    assert_eq!(run(&mut connection, b"hello", []).len(), 2);

    assert_eq!(proceed(&mut asked_in_part(wait, "he")), "", "it goes on");
    assert_eq!(proceed(&mut asked_in_part("Content-Length: 5\r\n", "")), "");
    let without = get("Expect: 100-continue\r\n");
    let mut connection = super::connection();
    let head = connection.receive(without.as_bytes(), Instant::now());
    assert!(matches!(head, Ok((_, Some(Event::Request(_))))));
    assert_eq!(proceed(&mut connection), "", "there is no body");
    let old = "POST / HTTP/1.0\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n";
    let mut connection = super::connection();
    assert_eq!(run(&mut connection, old.as_bytes(), []).len(), 1);
    assert_eq!(proceed(&mut connection), "");

    // A final response instead.
    let mut connection = asked_in_part(wait, "");
    let mut out = Vec::new();
    connection
        .begin(&mut out, date(), Status::OK, &[], Some(0))
        .expect("a response");
    assert_eq!(proceed(&mut connection), "");
    let mut connection = asked_in_part(wait, "");
    assert_eq!(
        respond(&mut connection, Status::FORBIDDEN, &[], b""),
        Ok(())
    );
    assert_eq!(proceed(&mut connection), "");
    let mut connection = asked_in_part(wait, "");
    connection.refuse(&mut out, date(), Status::FORBIDDEN);
    assert_eq!(proceed(&mut connection), "");

    // It was refused.
    let input = "Expect: 100-continue\r\nTransfer-Encoding: chunked\r\n";
    let mut connection = asked_in_part(input, "");
    let received = connection.receive(b"ffffffffff\r\n", Instant::now());
    assert_eq!(received, Err(Error::BodyTooLarge));
    assert_eq!(proceed(&mut connection), "");

    // It would be refused anyway.
    let mut connection = asked_in_part(wait, "");
    connection.limit_body(4);
    assert_eq!(proceed(&mut connection), "");
}

/// Switches to another protocol, and gives the response.
fn switch(input: &str, protocol: &str, fields: &[(&str, &str)]) -> Result<String, Misuse> {
    let now = Instant::now();
    let mut connection = connection();
    let (used, event) = connection
        .receive(input.as_bytes(), now)
        .expect("a request");
    let Some(Event::Request(request)) = event else {
        panic!("{event:?}");
    };
    let mut out = Vec::new();
    assert_eq!(
        request.offers(protocol),
        input.contains("Upgrade\r\nUpgrade: other/1")
            && protocol == "websocket"
            && !input.contains("HTTP/1.0")
    );
    let result = connection.switch(&mut out, protocol, fields);
    assert_eq!(out.is_empty(), result.is_err());
    result?;
    // What follows is not HTTP, and is left for the other protocol.
    let rest = &input.as_bytes()[used..];
    assert_eq!(connection.receive(rest, now), Ok((0, None)));
    assert_eq!(connection.deadline(now), None);
    let mut more = Vec::new();
    connection.end_of_input();
    assert!(!connection.closes());
    connection.refuse(&mut more, date(), Status::BAD_REQUEST);
    assert!(more.is_empty());
    Ok(text(&out))
}

#[test]
fn another_protocol_takes_over() {
    let fields = "Connection: keep-alive, Upgrade\r\nUpgrade: other/1, WebSocket\r\n";
    let input = get(fields) + "\0binary";
    let response = "HTTP/1.1 101 Switching Protocols\nConnection: upgrade\nUpgrade: websocket\n\
                    X: y\n\n";
    let switched = switch(&input, "websocket", &[("X", "y")]);
    assert_eq!(switched.as_deref(), Ok(response));
    assert_eq!(switch(&input, "other", &[]), Err(Misuse::Status));
    for field in [("Upgrade", "x"), ("A", "b\r\n"), ("Connection", "close")] {
        let result = switch(&input, "websocket", &[field]);
        assert_eq!(result, Err(Misuse::Field), "{field:?}");
    }
    for input in [
        get(""),
        get("Upgrade: websocket\r\n"),
        get("Connection: upgrade\r\n"),
        get(fields).replace("HTTP/1.1", "HTTP/1.0"),
        post(&format!("{fields}Content-Length: 1\r\n"), ""),
    ] {
        let result = switch(&input, "websocket", &[]);
        assert!(result.is_err(), "{input:?}");
    }
    // Nor with a body that has come, or when the next request does not offer it.
    let mut out = Vec::new();
    let mut connection = asked(&post(&format!("{fields}Content-Length: 1\r\n"), "a"));
    let result = connection.switch(&mut out, "websocket", &[]);
    assert_eq!(result, Err(Misuse::Status));
    let mut connection = asked(&input[..input.len() - "\0binary".len()]);
    assert_eq!(respond(&mut connection, Status::OK, &[], b""), Ok(()));
    assert_eq!(run(&mut connection, b"", []), []);
    let next = get("");
    let (used, _) = connection
        .receive(next.as_bytes(), Instant::now())
        .expect("a request");
    assert_eq!(used, next.len());
    let result = connection.switch(&mut out, "websocket", &[]);
    assert_eq!(result, Err(Misuse::Status));
    // It may take a while to decide.
    let mut connection = asked(&input);
    assert!(connection.waits());
    let result = connection.switch(&mut out, "websocket", &[]);
    assert_eq!(result, Ok(()));

    // A peer is told which protocol it has to offer.
    let mut connection = asked(&get(""));
    let mut out = Vec::new();
    let fields = [("Upgrade", "websocket")];
    connection
        .respond(&mut out, date(), Status::UPGRADE_REQUIRED, &fields, b"")
        .expect("a response");
    assert!(text(&out).contains("\nConnection: upgrade\n"));
}

#[test]
fn errors_are_answered_and_close_the_connection() {
    let mut connection = connection();
    let error = connection
        .receive(b"nonsense\r\n\r\n", Instant::now())
        .expect_err("an error");
    let mut out = Vec::new();
    connection.refuse(&mut out, date(), error.status());
    assert_eq!(
        text(&out),
        "HTTP/1.1 400 Bad Request\nDate: Sun, 06 Nov 1994 08:49:37 GMT\nContent-Length: 0\n\
         Connection: close\n\n"
    );
    assert!(connection.closes());
    out.clear();
    connection.refuse(&mut out, date(), Status::BAD_REQUEST);
    assert!(out.is_empty(), "once");

    // Not into the middle of a response.
    let mut connection = asked(&get(""));
    connection
        .begin(&mut out, date(), Status::OK, &[], Some(5))
        .expect("a response");
    out.clear();
    connection.refuse(&mut out, date(), Status::INTERNAL_SERVER_ERROR);
    assert!(out.is_empty());
    assert!(connection.closes());
    // Nor does the peer get an end that would make it look whole.
    assert_eq!(connection.body(&mut out, b"hello"), Err(Misuse::NoRequest));
    assert_eq!(connection.finish(&mut out), Err(Misuse::NoRequest));

    // Nothing was asked.
    for mut connection in [super::connection(), {
        let mut connection = asked(&get(""));
        assert_eq!(respond(&mut connection, Status::OK, &[], b""), Ok(()));
        run(&mut connection, b"", []);
        connection
    }] {
        connection.refuse(&mut out, date(), Status::INTERNAL_SERVER_ERROR);
        assert!(out.is_empty());
        assert!(connection.closes());
    }

    for status in [100, 200, 204, 399, 600] {
        let mut connection = asked(&get(""));
        out.clear();
        connection.refuse(&mut out, date(), Status(status));
        assert!(text(&out).starts_with("HTTP/1.1 500 "), "{status}");
    }
}
