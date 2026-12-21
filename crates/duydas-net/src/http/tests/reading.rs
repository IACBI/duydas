//! What a connection reads, and what it refuses.

use super::*;

#[test]
fn a_request_is_read() {
    let came = came(
        "GET /pub/WWW/?q=now&x=%C3%A7 HTTP/1.1\r\nHost: www.example.org:8080\r\n\
         accept: text/html, */*;q=0.8\r\nX-Empty:\r\nX-Space: \t a b \t \r\nX-Bytes: \u{e7}\r\n\r\n",
    );
    let field = |name: &str, value: &str| (name.to_owned(), value.as_bytes().to_vec());
    let request = Came::Request {
        line: "GET /pub/WWW/ Some(\"q=now&x=%C3%A7\") Http11".to_owned(),
        host: "www.example.org:8080".to_owned(),
        fields: vec![
            field("Host", "www.example.org:8080"),
            field("accept", "text/html, */*;q=0.8"),
            field("X-Empty", ""),
            field("X-Space", "a b"),
            field("X-Bytes", "\u{e7}"),
        ],
        body: Body::None,
    };
    assert_eq!(came, [request, Came::End]);
}

#[test]
fn fields_are_found_by_name() {
    let head = get("One: 1\r\nTWO: 2\r\ntwo: 3\r\nList: a, B ,,c\r\nlist: d\r\nBytes: \u{e7}\r\n");
    let mut connection = connection();
    let (_, event) = connection
        .receive(head.as_bytes(), Instant::now())
        .expect("a request");
    let Some(Event::Request(Request { fields, .. })) = event else {
        panic!("{event:?}");
    };
    assert_eq!(fields.get("one"), Some("1"));
    assert_eq!(fields.get("two"), None, "which of them?");
    assert_eq!(fields.all("Two").collect::<Vec<_>>(), [b"2", b"3"]);
    assert_eq!(fields.get("bytes"), None);
    assert_eq!(fields.get("three"), None);
    for entry in ["a", "b", "C", "d"] {
        assert!(fields.lists("list", entry), "{entry}");
    }
    assert!(!fields.lists("list", ""));
    assert!(!fields.lists("list", "a, B"));
    // A log of a request must not have its secrets.
    let names = r#"["Host", "One", "TWO", "two", "List", "list", "Bytes"]"#;
    assert_eq!(format!("{fields:?}"), names);
    let secret = "GET /?token=secret HTTP/1.1\r\nHost: a\r\nCookie: secret\r\n\r\n";
    let mut connection = super::connection();
    let event = connection.receive(secret.as_bytes(), Instant::now());
    assert!(!format!("{event:?}").contains("secret"), "{event:?}");
    let body = format!("{:?}", Event::Body(b"password"));
    assert_eq!(body, "Body(8 bytes)");
}

#[test]
fn targets_have_four_forms() {
    let target = |line: &str| {
        let mut came = came(format!("{line} HTTP/1.1\r\nHost: field\r\n\r\n"));
        match came.swap_remove(0) {
            Came::Request { line, host, .. } => Ok((line, host)),
            Came::Refused(error) => Err(error),
            other => panic!("{other:?}"),
        }
    };
    for (line, read, host) in [
        ("GET /", "GET / None", "field"),
        ("GET /?", "GET / Some(\"\")", "field"),
        ("GET /a?b?c=/", "GET /a Some(\"b?c=/\")", "field"),
        ("GET //a/../b;c=1,2:@", "GET //a/../b;c=1,2:@ None", "field"),
        ("OPTIONS *", "OPTIONS * None", "field"),
        // Not in the standard, but browsers leave them as they are.
        ("GET /a|[b]^", "GET /a|[b]^ None", "field"),
        ("GET /?a[]={b|c}^`", "GET / Some(\"a[]={b|c}^`\")", "field"),
        ("GET http://target/a?b", "GET /a Some(\"b\")", "target"),
        ("GET HTTPS://target:1", "GET / None", "target:1"),
        ("GET http://[::1]:80?b", "GET / Some(\"b\")", "[::1]:80"),
        ("OPTIONS http://target", "OPTIONS * None", "target"),
    ] {
        let read = (format!("{read} Http11"), host.to_owned());
        assert_eq!(target(line), Ok(read), "{line}");
    }
    for line in [
        "GET *",
        "GET a",
        "GET target:80",
        "GET ftp://target/",
        "GET http:///a",
        "GET http://user@target/",
        "GET /a#b",
        "GET /%",
        "GET /%2",
        "GET /%zz",
        "GET /a\\b",
        "GET /<a>",
        "GET /\"",
        "GET /{}",
        "GET /?%",
        "GET /?<a>",
        "GET /?\"",
        "GET /?a#b",
    ] {
        let wrong = Error::Malformed("a target that is none");
        assert_eq!(target(line), Err(wrong), "{line}");
    }
    assert_eq!(target("CONNECT target:443"), Err(Error::NotImplemented));
}

#[test]
fn what_is_not_http_is_refused() {
    for input in [
        "GET /\r\n\r\n",
        "GET / HTTP/1.1 \r\nHost: a\r\n\r\n",
        "GET  / HTTP/1.1\r\nHost: a\r\n\r\n",
        " GET / HTTP/1.1\r\nHost: a\r\n\r\n",
        "GET\t/ HTTP/1.1\r\nHost: a\r\n\r\n",
        "GET /a b HTTP/1.1\r\nHost: a\r\n\r\n",
        "G(T / HTTP/1.1\r\nHost: a\r\n\r\n",
        "GET / http/1.1\r\nHost: a\r\n\r\n",
        "GET / HTTP/1\r\nHost: a\r\n\r\n",
        "GET / HTTP/1.10\r\nHost: a\r\n\r\n",
        "GET / HTTP/+1.1\r\nHost: a\r\n\r\n",
        "GET /\u{e7} HTTP/1.1\r\nHost: a\r\n\r\n",
        "\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n",
        // Lines that others might end elsewhere.
        "GET / HTTP/1.1\nHost: a\n\n",
        "GET / HTTP/1.1\r\nHost: a\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\n\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA: b\rC: d\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA: b\0\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA: b\u{7f}\r\n\r\n",
        // Folded lines, and whitespace before the fields.
        "GET / HTTP/1.1\r\nHost: a\r\nA: b\r\n c: d\r\n\r\n",
        "GET / HTTP/1.1\r\n Host: a\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\n\tA: b\r\n\r\n",
        // Names that are none.
        "GET / HTTP/1.1\r\nHost : a\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA\t: b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\n: b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nA[]: b\r\n\r\n",
        // Hosts.
        "GET / HTTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\nhost: a\r\n\r\n",
        "GET / HTTP/1.0\r\nHost: a\r\nhost: a\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a/b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: user@a\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a:b\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a:1:2\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: [::1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: []\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: [::1]a\r\n\r\n",
        // The target's host counts, but the field's has to be one.
        "GET http://a/ HTTP/1.1\r\nHost: b c\r\n\r\n",
    ] {
        let error = refused(input);
        let malformed = matches!(error, Some(Error::Malformed(_)));
        assert!(malformed, "{input:?}: {error:?}");
    }
    for version in ["HTTP/2.0", "HTTP/0.9", "HTTP/3.1"] {
        let error = refused(format!("PRI * {version}\r\n\r\n"));
        assert_eq!(error, Some(Error::Version));
    }
    // An older peer's, and a newer one's after an empty line.
    for (input, closes) in [
        ("GET / HTTP/1.0\r\n\r\n", true),
        ("\r\nGET / HTTP/1.2\r\nHost:\r\n\r\n", false),
    ] {
        assert_eq!(came(input).len(), 2, "{input}");
        let mut connection = connection();
        run(&mut connection, input.as_bytes(), []);
        assert_eq!(connection.closes(), closes, "{input}");
    }
}

#[test]
fn a_body_has_one_length() {
    for (fields, status) in [
        ("Content-Length: 1\r\nContent-Length: 1\r\n", 400),
        ("Content-Length: 1\r\ncontent-length: 2\r\n", 400),
        ("Content-Length: 1, 1\r\n", 400),
        ("Content-Length:\r\n", 400),
        ("Content-Length: +1\r\n", 400),
        ("Content-Length: -1\r\n", 400),
        ("Content-Length: 0x1\r\n", 400),
        ("Content-Length: 1 1\r\n", 400),
        ("Content-Length: 1\r\nTransfer-Encoding: chunked\r\n", 400),
        ("Transfer-Encoding: chunked\r\nContent-Length: 0\r\n", 400),
        ("Transfer-Encoding:\r\n", 400),
        ("Transfer-Encoding: ,\r\n", 400),
        ("Transfer-Encoding: gzip\r\n", 400),
        ("Transfer-Encoding: chunked, gzip\r\n", 400),
        ("Transfer-Encoding: chunked, chunked\r\n", 400),
        (
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
            400,
        ),
        (
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: identity\r\n",
            400,
        ),
        ("Transfer-Encoding: xchunked\r\n", 400),
        ("Transfer-Encoding: \"chunked\"\r\n", 400),
        ("Transfer-Encoding: chunked;a=b\r\n", 400),
        ("Transfer-Encoding: \u{b}chunked\r\n", 400),
        ("Transfer-Encoding : chunked\r\n", 400),
        ("Transfer-Encoding: gzip, chunked\r\n", 501),
        (
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n",
            501,
        ),
        ("Content-Length: 1048577\r\n", 413),
        ("Content-Length: 18446744073709551615\r\n", 413),
        ("Content-Length: 18446744073709551616\r\n", 413),
        ("Content-Length: 99999999999999999999999\r\n", 413),
        ("Expect: 200-ok\r\n", 417),
        ("Expect: 100-continue, more\r\n", 417),
    ] {
        let refused = refused(post(fields, "1\r\na\r\n0\r\n\r\n"));
        let refused = refused.map(|error| error.status().0);
        assert_eq!(refused, Some(status), "{fields:?}");
    }
    let old = "POST / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert_eq!(refused(old).map(Error::status), Some(Status::BAD_REQUEST));

    for (fields, body) in [
        ("Content-Length: 5\r\n", "hello"),
        ("Content-Length: 0005\r\n", "hello"),
        ("Transfer-Encoding: Chunked\r\n", "5\r\nhello\r\n0\r\n\r\n"),
        (
            "Transfer-Encoding: , chunked,\r\n",
            "5\r\nhello\r\n0\r\n\r\n",
        ),
    ] {
        // What follows is the next request, and none of the body.
        let came = came(post(fields, body) + &get(""));
        assert_eq!(came.len(), 5, "{fields}: {came:?}");
        assert_eq!(came[1], Came::Body(b"hello".to_vec()));
        assert_eq!(came[2], Came::End);
        assert_eq!(came[4], Came::End);
    }
    for fields in ["", "Content-Length: 0\r\n"] {
        assert_eq!(came(post(fields, "") + &get("")).len(), 4);
    }
}

#[test]
fn chunks_are_joined() {
    let chunked = |body: &str| came(post("Transfer-Encoding: chunked\r\n", body)).split_off(1);
    for body in [
        "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
        "B\r\nhello world\r\n000\r\n\r\n",
        "000000000000000b\r\nhello world\r\n0\r\n\r\n",
        "5;a=b;c\r\nhello\r\n6 ; d=\"e;f\"\r\n world\r\n0;g\r\nTrailer: thrown\r\nAway:\r\n\r\n",
    ] {
        let hello = Came::Body(b"hello world".to_vec());
        assert_eq!(chunked(body), [hello, Came::End], "{body:?}");
    }
    assert_eq!(chunked("0\r\n\r\n"), [Came::End]);
    for body in [
        "\r\nhello",
        ";a\r\nhello",
        " 5\r\nhello",
        "5 \r\nhello",
        "0x5\r\nhello",
        "+5\r\nhello",
        "-1\r\nhello",
        "5\nhello",
        "5 a\r\nhello",
        "5;a\rb\r\nhello",
        "5;a\0\r\nhello",
        "g\r\nhello",
        "00000000000000005\r\nhello",
        "5\r\nhello world\r\n0\r\n\r\n",
        "5\r\nhello\n0\r\n\r\n",
        "5\r\nhello\r\r\n",
        "0\r\nTrailer\r\n\r\n",
        "0\r\nA: b\r\n c: d\r\n\r\n",
        "0\r\nA: b\n\r\n",
    ] {
        let refused = chunked(body).pop();
        let malformed = matches!(refused, Some(Came::Refused(Error::Malformed(_))));
        assert!(malformed, "{body:?}: {refused:?}");
    }
    for size in ["100001", "ffffffffffffffff", "8000000000000000"] {
        let refused = chunked(&format!("{size}\r\nhello"));
        assert_eq!(refused, [Came::Refused(Error::BodyTooLarge)], "{size}");
    }
}

#[test]
fn limits_are_exact() {
    let limits = Limits {
        head: 200,
        fields: 3,
        body: 10,
        ..Limits::default()
    };
    let end = |input: &str| {
        let whole = run(&mut Connection::new(limits.clone()), input.as_bytes(), []);
        let cuts = 0..input.len();
        let bytes = run(&mut Connection::new(limits.clone()), input.as_bytes(), cuts);
        assert_eq!(whole, bytes);
        whole.last().cloned()
    };
    let head = |length: usize| {
        let empty = get("A: \r\n").len();
        get(&format!("A: {}\r\n", "x".repeat(length - empty)))
    };
    let too_large = Some(Came::Refused(Error::FieldsTooLarge));
    assert_eq!(head(200).len(), 200);
    assert_eq!(end(&head(200)), Some(Came::End));
    assert_eq!(end(&head(201)), too_large);
    // Before the end is there, which may never come.
    assert_eq!(end(&"x".repeat(200)), None);
    let long = Some(Came::Refused(Error::TargetTooLong));
    assert_eq!(end(&"x".repeat(201)), long);
    assert_eq!(end(&format!("GET /{}", "x".repeat(300))), long);
    let line = format!("GET /{} HTTP/1.1\r\n", "x".repeat(184));
    assert_eq!(line.len(), 200);
    assert_eq!(end(&format!("{line}Host: a\r\n\r\n")), too_large);
    // What is wrong beyond the limit is not looked at, so it does not matter when it comes.
    assert_eq!(end(&format!("{}\n", head(300))), too_large);
    assert_eq!(end(&get(&format!("A: {}\n", "x".repeat(300)))), too_large);
    assert_eq!(end(&get("A: 1\r\nB: 2\r\n")), Some(Came::End));
    assert_eq!(end(&get("A: 1\r\nB: 2\r\nC: 3\r\n")), too_large);

    let over = Some(Came::Refused(Error::BodyTooLarge));
    let length = |length: usize| {
        let body = "x".repeat(length);
        end(&post(&format!("Content-Length: {length}\r\n"), &body))
    };
    assert_eq!(length(10), Some(Came::End));
    assert_eq!(length(11), over);
    let chunked = |body: &str| end(&post("Transfer-Encoding: chunked\r\n", body));
    let two = |second: &str| format!("5\r\nhello\r\n{second}\r\n0\r\n\r\n");
    assert_eq!(chunked(&two("5\r\nhello")), Some(Came::End));
    assert_eq!(chunked(&two("6\r\nhello!")), over);

    // Extensions and trailers have as much as a head, together.
    let extra = |extension: usize, trailer: usize| {
        chunked(&format!(
            "1;{}\r\na\r\n0\r\nA:{}\r\n\r\n",
            "x".repeat(extension - 1),
            "y".repeat(trailer - 2)
        ))
    };
    assert_eq!(extra(100, 100), Some(Came::End));
    assert_eq!(extra(101, 100), too_large);
    assert_eq!(extra(100, 101), too_large);
    let many = "1;xx\r\na\r\n".repeat(10);
    assert_eq!(chunked(&format!("{many}0\r\n\r\n")), Some(Came::End));
    assert_eq!(chunked(&format!("1;{}", "x".repeat(300))), too_large);
    assert_eq!(chunked(&format!("0\r\n{}", "x".repeat(300))), too_large);
    assert_eq!(
        chunked(&format!("0\r\n{}", "A: b\r\n".repeat(51))),
        too_large
    );
    assert_eq!(chunked(&format!("z{}\r\n", "x".repeat(300))), too_large);
    assert_eq!(chunked(&format!("0\r\n{}\n", "x".repeat(300))), too_large);

    // As much as there is.
    let endless = Limits {
        head: usize::MAX,
        body: u64::MAX,
        ..limits.clone()
    };
    let input = post("Transfer-Encoding: chunked\r\n", "1\r\na\r\n0\r\n\r\n");
    let came = run(&mut Connection::new(endless), input.as_bytes(), []);
    assert_eq!(came.len(), 3);
}

#[test]
fn a_request_can_have_its_own_limit() {
    let now = Instant::now();
    let mut connection = asked_in_part("Content-Length: 1000000\r\n", "");
    connection.limit_body(999_999);
    assert_eq!(connection.receive(b"", now), Err(Error::BodyTooLarge));

    let long = post("Content-Length: 2000000\r\n", "");
    let mut connection = super::connection();
    connection.receive(long.as_bytes(), now).expect("a head");
    connection.limit_body(2_000_000);
    let body = vec![0; 2_000_000];
    let (used, _) = connection.receive(&body, now).expect("a body");
    assert_eq!(used, body.len());
    assert_eq!(connection.receive(b"", now), Ok((0, Some(Event::End))));

    // It may even come late, in the middle of a chunk.
    let mut connection = asked_in_part("Transfer-Encoding: chunked\r\n", "5\r\nhe");
    connection.limit_body(2);
    assert_eq!(connection.receive(b"llo", now), Err(Error::BodyTooLarge));
}

#[test]
fn a_refused_request_stays_refused() {
    let now = Instant::now();
    let mut connection = asked_in_part("Transfer-Encoding: chunked\r\n", "");
    let wrong = Err(Error::Malformed("a chunk without a size"));
    assert_eq!(connection.receive(b"zz\r\n", now), wrong);
    // This would be right without what came before.
    assert_eq!(connection.receive(b"5\r\nhello\r\n", now), wrong);
    let mut out = Vec::new();
    connection.refuse(&mut out, date(), Status::BAD_REQUEST);
    assert!(text(&out).starts_with("HTTP/1.1 400 "));
    assert_eq!(connection.receive(b"more", now), Ok((4, None)));
}
