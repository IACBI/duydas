use duydas_sys::crypto::issue::{Issued, Request, issue};

use super::*;

const WITHIN: Duration = Duration::from_secs(10);

fn own() -> Issued {
    issue(&Request::default(), None).expect("a certificate")
}

fn pair(now: Instant) -> (Stream, Stream, Vec<u8>) {
    let own = own();
    let server = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
    let server = Arc::new(server.expect("an identity"));
    let client = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
    let mut hello = Vec::new();
    let date = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let client = Stream::client(
        &Arc::new(client),
        "localhost",
        date,
        now,
        WITHIN,
        &mut hello,
    );
    let server = Stream::server(&server, now, WITHIN).expect("a server");
    (client.expect("a client"), server, hello)
}

fn connected() -> (Stream, Stream) {
    let now = Instant::now();
    let (mut client, mut server, hello) = pair(now);
    for stream in [&client, &server] {
        assert_eq!(stream.deadline(), Some(now + WITHIN));
        assert!(!stream.is_open());
    }
    let (mut answer, mut end) = (Vec::new(), Vec::new());
    server.receive(&hello, &mut answer);
    assert_eq!(server.deadline(), Some(now + WITHIN));
    client.receive(&answer, &mut end);
    server.receive(&end, &mut Vec::new());
    for stream in [&client, &server] {
        assert_eq!(stream.deadline(), None);
        assert!(stream.is_open() && !stream.has_ended());
        assert_eq!((stream.failure(), stream.input()), (None, &b""[..]));
    }
    (client, server)
}

fn sent(stream: &mut Stream, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    stream.send(data, &mut out).expect("an open stream");
    out
}

#[test]
fn input_waits_until_it_is_used() {
    let (mut client, server) = connected();
    for (mut from, mut to) in [(Stream::plain(), Stream::plain()), {
        let first = sent(&mut client, b"");
        assert_eq!(first, b"");
        (client, server)
    }] {
        let mut out = Vec::new();
        to.receive(&sent(&mut from, b"abcdef"), &mut out);
        assert_eq!(to.input(), b"abcdef");
        to.consume(2);
        assert_eq!(to.input(), b"cdef");
        to.receive(&sent(&mut from, b"ghi"), &mut out);
        assert_eq!(to.input(), b"cdefghi");
        to.consume(6);
        assert_eq!(to.input(), b"i");
        to.consume(1);
        assert_eq!((to.input(), to.input.capacity()), (&b""[..], 0));
        assert_eq!(out, b"");
    }
}

#[test]
fn an_end_is_told_from_a_cut() {
    let (mut client, mut server) = connected();
    let mut last = sent(&mut client, b"the last");
    client.close(&mut last);
    let mut out = Vec::new();
    server.receive(&last[..last.len() - 1], &mut out);
    assert!(!server.has_ended());
    server.receive(&last[last.len() - 1..], &mut out);
    assert!(server.has_ended() && server.is_open());
    assert_eq!(server.input(), b"the last");
    assert_eq!(server.failure(), None);
    assert_eq!(client.send(b"more", &mut out), Err(NotOpen));
    assert!(!client.is_open());
    // What the other end still says is received.
    client.receive(&sent(&mut server, b"an answer"), &mut out);
    assert_eq!(client.input(), b"an answer");

    let mut plain = Stream::plain();
    plain.close(&mut out);
    assert_eq!(plain.send(b"more", &mut out), Err(NotOpen));
    assert!(!plain.is_open() && !plain.has_ended());
    assert_eq!((plain.deadline(), plain.failure()), (None, None));
    assert_eq!(out, b"");
}

#[test]
fn what_came_before_a_failure_counts() {
    let (mut client, mut server) = connected();
    let mut input = sent(&mut client, b"good");
    input.extend(sent(&mut client, b"bad"));
    *input.last_mut().expect("a byte") ^= 1;
    let mut out = Vec::new();
    server.receive(&input, &mut out);
    assert_eq!(server.input(), b"good");
    assert!(server.failure().is_some() && !server.is_open());
    assert_eq!(server.send(b"more", &mut Vec::new()), Err(NotOpen));
    // The peer is told.
    client.receive(&out, &mut Vec::new());
    assert_eq!(client.failure(), Some(Failure::Alert));
}

#[test]
fn a_handshake_that_fails_has_no_deadline() {
    let (_, mut server, _) = pair(Instant::now());
    server.receive(b"GET / HTTP/1.1\r\n\r\n", &mut Vec::new());
    assert!(server.failure().is_some());
    assert_eq!(server.deadline(), None);
}

#[test]
fn what_came_stays_out_of_debug_output() {
    let mut stream = Stream::plain();
    stream.receive(b"abc", &mut Vec::new());
    let shown = format!("{stream:?}");
    assert!(
        shown.contains("3 bytes") && !shown.contains("97"),
        "{shown}"
    );
}
