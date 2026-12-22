use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::http::client::{self, Ask, Client};
use crate::http::{self, Misuse};

const KEY: [u8; 4] = [0x37, 0xFA, 0x21, 0x3D];

fn limits() -> Limits {
    Limits {
        message: 70_000,
        ..Limits::default()
    }
}

/// A frame as a peer sends it.
fn masked(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    frame(&mut out, 0, &[payload], None);
    let head = out.len() - payload.len();
    out[0] = first;
    out[1] |= 0x80;
    let mut payload = out.split_off(head);
    out.extend_from_slice(&KEY);
    for (at, byte) in payload.iter_mut().enumerate() {
        *byte ^= KEY[at % 4];
    }
    out.extend_from_slice(&payload);
    out
}

fn joined(frames: &[(u8, &[u8])]) -> Vec<u8> {
    let frames = frames.iter();
    frames.flat_map(|(first, p)| masked(*first, p)).collect()
}

/// What a server's end wrote, as frames.
fn frames(mut out: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut frames = Vec::new();
    while let [first, second, rest @ ..] = out {
        let (length, rest) = match second {
            126 => {
                let (length, rest) = rest.split_first_chunk().expect("a length");
                (usize::from(u16::from_be_bytes(*length)), rest)
            }
            127 => {
                let (length, rest) = rest.split_first_chunk().expect("a length");
                let length = u64::from_be_bytes(*length);
                (usize::try_from(length).expect("a length"), rest)
            }
            short => (usize::from(*short), rest),
        };
        let (payload, rest) = rest.split_at(length);
        frames.push((*first, payload.to_vec()));
        out = rest;
    }
    assert!(out.is_empty());
    frames
}

#[derive(Clone, PartialEq, Eq)]
struct Came {
    events: Vec<Event>,
    error: Option<Error>,
    /// What was written, besides pongs.
    out: Vec<(u8, Vec<u8>)>,
    pongs: Vec<Vec<u8>>,
    closes: bool,
}

impl fmt::Debug for Came {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {:?} {:?}", self.events, self.error, self.out)
    }
}

/// Gives a connection the input in pieces that end at `cuts`.
fn run(connection: &mut Connection, input: &[u8], cuts: impl IntoIterator<Item = usize>) -> Came {
    let now = Instant::now();
    let mut out = Vec::new();
    let mut events = Vec::new();
    let mut error = None;
    let mut from = 0;
    for cut in cuts.into_iter().chain([input.len()]) {
        loop {
            match connection.receive(&input[from..cut.max(from)], now, &mut out) {
                Ok((used, event)) => {
                    from += used;
                    let Some(event) = event else { break };
                    events.push(event);
                }
                Err(wrong) => {
                    assert_eq!(error.replace(wrong), None);
                    assert!(connection.closes());
                }
            }
        }
    }
    let (pongs, out) = frames(&out)
        .into_iter()
        .partition::<Vec<_>, _>(|(first, _)| *first == 0x8A);
    Came {
        events,
        error,
        out,
        pongs: pongs.into_iter().map(|(_, payload)| payload).collect(),
        closes: connection.closes(),
    }
}

/// What comes of the input, which has to be the same however it is cut.
fn came(input: &[u8]) -> Came {
    let run = |cuts: &mut dyn Iterator<Item = usize>| {
        run(&mut Connection::new(limits(), Instant::now()), input, cuts)
    };
    let whole = run(&mut std::iter::empty());
    // A long one is cut where something begins, and near its end.
    let cuts = (0..=input.len()).filter(|cut| *cut < 300 || input.len() - cut < 30);
    for cut in cuts {
        assert_eq!(run(&mut [cut].into_iter()), whole, "cut at {cut}");
    }
    assert_eq!(run(&mut (0..input.len())), whole, "a byte at a time");
    whole
}

fn refused(input: &[u8]) -> Option<Error> {
    let came = came(input);
    if let Some(error) = came.error {
        let code = error.code().0.to_be_bytes().to_vec();
        assert_eq!(came.out, [(0x88, code)]);
        assert!(came.closes);
    }
    came.error
}

fn text_event(text: &str) -> Event {
    Event::Text(text.to_owned())
}

#[test]
fn frames_are_as_in_the_standard() {
    // RFC 6455 §5.7.
    let hello = [
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    assert_eq!(masked(0x81, b"Hello"), hello);
    assert_eq!(came(&hello).events, [text_event("Hello")]);
    let mut out = Vec::new();
    text(&mut out, "Hello");
    assert_eq!(out, [0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]);
    out.clear();
    binary(&mut out, &[7; 256]);
    assert_eq!(out[..5], [0x82, 0x7E, 0x01, 0x00, 7]);
    out.clear();
    binary(&mut out, &[7; 65536]);
    assert_eq!(out[..11], [0x82, 0x7F, 0, 0, 0, 0, 0, 1, 0, 0, 7]);
    assert_eq!(out.len(), 10 + 65536);
}

#[test]
fn messages_of_every_length_arrive() {
    for length in [0, 1, 3, 4, 7, 8, 9, 125, 126, 127, 65535, 65536, 70_000] {
        let message: Vec<u8> = (0..length).map(|at| (at * 7 % 251) as u8).collect();
        let came = came(&masked(0x82, &message));
        assert!(came.events == [Event::Binary(message.clone())], "{length}");
        assert_eq!((came.error, came.closes), (None, false));
        assert!(came.out.is_empty());
        let mut out = Vec::new();
        binary(&mut out, &message);
        assert!(frames(&out) == [(0x82, message)], "{length}");
    }
}

#[test]
fn messages_arrive_whole() {
    let input = joined(&[
        (0x01, "Mer".as_bytes()),
        (0x89, b"1"),
        (
            0x00,
            "haba, Duyda\u{15F}"
                .as_bytes()
                .split_last()
                .expect("bytes")
                .1,
        ),
        (0x8A, b"nobody asked"),
        (0x00, b""),
        (0x89, b"2"),
        (0x80, &"\u{15F}".as_bytes()[1..]),
        (0x82, &[0xFF]),
        (0x80 | TEXT, b""),
    ]);
    let came = came(&input);
    let events = [
        text_event("Merhaba, Duyda\u{15F}"),
        Event::Binary(vec![0xFF]),
        text_event(""),
    ];
    assert!(came.events == events, "{came:?}");
    assert_eq!(came.pongs, [b"1", b"2"]);
}

#[test]
fn a_ping_is_answered_with_what_it_said() {
    let now = Instant::now();
    let mut connection = Connection::new(limits(), now);
    let mut out = Vec::new();
    for payload in [&b""[..], &[9; 125]] {
        out.clear();
        let received = connection.receive(&masked(0x89, payload), now, &mut out);
        assert_eq!(received, Ok((payload.len() + 6, None)));
        assert_eq!(frames(&out), [(0x8A, payload.to_vec())]);
    }
    // Also many at once.
    out.clear();
    let pings = masked(0x89, b"").repeat(1000);
    let received = connection.receive(&pings, now, &mut out);
    assert_eq!(received, Ok((pings.len(), None)));
    assert_eq!(out, [0x8A, 0].repeat(1000));
    // None after a close.
    out.clear();
    let input = joined(&[(0x89, b"a"), (0x88, b""), (0x89, b"b")]);
    connection.receive(&input, now, &mut out).expect("a close");
    assert_eq!(out, [0x8A, 1, b'a', 0x88, 0]);
}

#[test]
fn wrong_frames_close_the_connection() {
    let protocol = |input: &[u8]| {
        let refused = refused(input);
        assert!(matches!(refused, Some(Error::Protocol(_))), "{input:?}");
    };
    // Extensions, kinds that are none, and control frames in parts.
    for first in [
        0xC1, 0xA1, 0x91, 0x83, 0x87, 0x8B, 0x8F, 0x03, 0x08, 0x09, 0x0A,
    ] {
        protocol(&masked(first, b"a"));
    }
    // A control frame that is too long, without a mask, and lengths that are too long.
    protocol(&masked(0x89, &[0; 126]));
    protocol(&[0x81, 0x01, b'a']);
    protocol(&[0x82, 0xFE, 0, 125, 1, 2, 3, 4]);
    protocol(&[0x82, 0xFF, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 1, 2, 3, 4]);
    protocol(&[0x82, 0xFF, 0x80, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
    // Parts that do not follow each other.
    protocol(&masked(0x80, b"a"));
    protocol(&masked(0x00, b"a"));
    protocol(&joined(&[(0x01, b"a"), (0x81, b"b")]));
    protocol(&joined(&[(0x02, b"a"), (0x01, b"b")]));
    protocol(&joined(&[(0x02, b"a"), (0x80, b"b"), (0x80, b"c")]));

    // Text that is none, also if only its end is missing.
    for wrong in [&b"\xFF"[..], b"\xC0\x80", b"\xED\xA0\x80", b"a\xC5"] {
        assert_eq!(refused(&masked(0x81, wrong)), Some(Error::NotText));
    }

    // What was right before still counts, and what comes after is not read.
    let came = came(&joined(&[(0x81, b"a"), (0x83, b""), (0x81, b"b")]));
    assert!(came.events == [text_event("a")]);
}

#[test]
fn messages_have_a_limit() {
    let refused_big = |frames: &[(u8, &[u8])]| refused(&joined(frames)) == Some(Error::TooBig);
    let most = vec![b'a'; 70_000];
    assert!(refused_big(&[(0x82, &[&most[..], b"a"].concat())]));
    assert!(refused_big(&[(0x01, &most), (0x80, b"a")]));
    assert!(!refused_big(&[(0x01, &most), (0x89, b"a"), (0x80, b"")]));
    // The next message begins from nothing.
    assert!(!refused_big(&[(0x82, &most), (0x82, &most)]));
    // The head alone tells, before anything is kept.
    let head = [0x82, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    let head = [&head[..], &KEY].concat();
    assert_eq!(refused(&head), Some(Error::TooBig));
    let nothing = Limits {
        message: 0,
        ..limits()
    };
    let mut connection = Connection::new(nothing, Instant::now());
    let came = run(&mut connection, &joined(&[(0x82, b""), (0x82, b"a")]), []);
    assert!(came.events == [Event::Binary(Vec::new())]);
    assert_eq!(came.error, Some(Error::TooBig));
}

#[test]
fn a_peer_closes() {
    let with = |payload: &[u8]| {
        let came = came(&joined(&[(0x88, payload), (0x81, b"more")]));
        assert_eq!(came.events.len() + usize::from(came.error.is_some()), 1);
        assert!(came.closes);
        (came.events.into_iter().next(), came.error, came.out)
    };
    let closed = |code, reason: &str| {
        Some(Event::Close {
            code,
            reason: reason.to_owned(),
        })
    };
    let empty = vec![(0x88, Vec::new())];
    assert!(with(b"") == (closed(None, ""), None, empty));
    for code in [
        1000_u16, 1001, 1002, 1003, 1007, 1011, 1014, 3000, 3999, 4000, 4999,
    ] {
        // The code comes back, without the reason.
        let bytes = code.to_be_bytes();
        let reason = [&bytes, "güle güle".as_bytes()].concat();
        let answer = vec![(0x88, bytes.to_vec())];
        assert!(with(&reason) == (closed(Some(Code(code)), "güle güle"), None, answer));
    }
    let longest = [&[0x03, 0xE8][..], &[b'a'; 123]].concat();
    assert!(with(&longest).0 == closed(Some(Code::NORMAL), &"a".repeat(123)));

    for code in [
        0_u16, 999, 1004, 1005, 1006, 1015, 1016, 2000, 2999, 5000, 65535,
    ] {
        let (_, error, out) = with(&code.to_be_bytes());
        assert!(matches!(error, Some(Error::Protocol(_))), "{code}");
        assert_eq!(out, [(0x88, vec![0x03, 0xEA])]);
    }
    assert!(matches!(with(&[0x03]).1, Some(Error::Protocol(_))));
    assert_eq!(with(&[0x03, 0xE8, 0xFF]).1, Some(Error::NotText));
}

#[test]
fn the_server_closes() {
    let now = Instant::now();
    let mut connection = Connection::new(limits(), now);
    // In the middle of a message, and of a frame.
    let part = masked(0x01, b"abcdef");
    let mut out = Vec::new();
    let received = connection.receive(&part[..8], now, &mut out);
    assert_eq!(received, Ok((8, None)));
    connection.close(&mut out, Code::GOING_AWAY, "bye", now);
    assert_eq!(frames(&out), [(0x88, vec![0x03, 0xE9, b'b', b'y', b'e'])]);
    assert!(!connection.is_open() && !connection.closes());
    assert_eq!(connection.message.capacity(), 0);
    assert_eq!(connection.deadline(), Some(now + limits().close_within));

    // It says so once, and nothing else, whatever still comes.
    out.clear();
    connection.close(&mut out, Code::NORMAL, "", now);
    let big = vec![0xFF; 80_000];
    let input = joined(&[(0x00, &big), (0x89, b"a"), (0x80, b""), (0x81, &big)]);
    let input = [&part[8..], &input, &masked(0x02, &big)].concat();
    // A ping is answered until the peer's close.
    let came = run(&mut connection, &input, 0..200);
    assert!(came.events.is_empty() && came.pongs == [b"a"] && !came.closes);
    assert!(out.is_empty() && came.out.is_empty());
    assert_eq!(connection.message.capacity(), 0);
    assert_eq!(connection.deadline(), Some(now + limits().close_within));

    let came = run(&mut connection, &masked(0x88, &[0x03, 0xE8]), []);
    let (code, reason) = (Some(Code::NORMAL), String::new());
    assert!(came.events == [Event::Close { code, reason }]);
    assert!(came.closes && came.out.is_empty());
    assert_eq!(connection.deadline(), None);

    // What is wrong then ends it without a word.
    let mut connection = Connection::new(limits(), now);
    connection.close(&mut out, Code::NORMAL, "", now);
    let came = run(&mut connection, &masked(0x83, b""), []);
    assert!(came.error.is_some() && came.closes && came.out.is_empty());
}

#[test]
fn a_close_says_what_it_may() {
    let now = Instant::now();
    let close = |code, reason: &str| {
        let mut out = Vec::new();
        Connection::new(limits(), now).close(&mut out, Code(code), reason, now);
        let frames = frames(&out);
        assert_eq!((frames.len(), frames[0].0), (1, 0x88));
        frames[0].1.clone()
    };
    for code in [0, 999, 1004, 1005, 1006, 1015, 2000, 5000] {
        assert_eq!(close(code, ""), [0x03, 0xF3], "{code}");
    }
    assert_eq!(close(4000, ""), [0x0F, 0xA0]);
    // 123 bytes, or what is whole of them.
    assert_eq!(close(1000, &"a".repeat(200)).len(), 125);
    assert_eq!(close(1000, &"ş".repeat(100)).len(), 124);
}

#[test]
fn a_silent_peer_is_pinged_and_then_dropped() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut connection = Connection::new(limits(), start);
    let mut out = Vec::new();
    assert_eq!(connection.deadline(), Some(at(45)));
    // Anything tells that it is there, also a part of a frame. Nothing does not.
    let ping = masked(0x89, b"");
    connection.receive(&ping[..1], at(10), &mut out).expect("");
    assert_eq!(connection.deadline(), Some(at(55)));
    connection.receive(b"", at(20), &mut out).expect("");
    assert_eq!(connection.deadline(), Some(at(55)));

    connection.time_out(&mut out, at(55));
    assert_eq!(out, [0x89, 0]);
    assert!(connection.is_open());
    assert_eq!(connection.deadline(), Some(at(70)));
    connection.receive(&ping, at(60), &mut out).expect("a ping");
    assert_eq!(connection.deadline(), Some(at(105)));

    // The input had to wait: maybe the answer is there.
    connection.time_out(&mut out, at(105));
    connection.resumed(at(119));
    assert_eq!(connection.deadline(), Some(at(164)));

    out.clear();
    connection.time_out(&mut out, at(164));
    connection.time_out(&mut out, at(179));
    assert_eq!(out, [0x89, 0]);
    assert!(connection.closes() && !connection.is_open());
    assert_eq!(connection.deadline(), None);
    connection.resumed(at(180));
    assert!(connection.closes() && connection.deadline().is_none());

    // One that does not answer a close.
    let mut connection = Connection::new(limits(), start);
    connection.close(&mut out, Code::NORMAL, "", at(1));
    connection.receive(&ping, at(3), &mut out).expect("a ping");
    connection.resumed(at(3));
    assert_eq!(connection.deadline(), Some(at(6)));
    out.clear();
    connection.time_out(&mut out, at(6));
    assert!(out.is_empty() && connection.closes());

    let endless = Limits {
        ping_after: Duration::MAX,
        ..limits()
    };
    assert_eq!(Connection::new(endless, start).deadline(), None);
}

#[test]
fn what_people_write_is_not_told() {
    let now = Instant::now();
    let mut connection = Connection::new(limits(), now);
    let input = masked(0x01, b"wrote");
    connection.receive(&input, now, &mut Vec::new()).expect("");
    let outputs = [
        format!("{connection:?}"),
        format!("{:?}", text_event("wrote")),
        format!("{:?}", Event::Binary(b"wrote".to_vec())),
        format!(
            "{:?}",
            Event::Close {
                code: None,
                reason: "wrote".to_owned()
            }
        ),
    ];
    for output in outputs {
        // As text, or as bytes.
        let told = output.contains("wrote") || output.contains("119, 114");
        assert!(!told, "{output}");
        assert!(output.contains("5 bytes") || output.contains("message: 5"));
    }
}

/// Damaged input neither panics nor depends on how it is cut.
#[test]
fn damaged_input_is_read_the_same_however_it_is_cut() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    let mut errors = 0;
    for _ in 0..20_000 {
        let mut input = Vec::new();
        for _ in 0..=below(4) {
            let first = [0x81, 0x82, 0x01, 0x00, 0x80, 0x89, 0x8A, 0x88][below(8)];
            let length = [0, 2, 5, 30, 130][below(5)];
            input.extend(masked(first, &vec![b'a'; length]));
        }
        for _ in 0..below(3) {
            let at = below(input.len());
            input[at] = below(256) as u8;
        }
        let small = Limits {
            message: 150,
            ..Limits::default()
        };
        let connection = || Connection::new(small.clone(), Instant::now());
        let whole = run(&mut connection(), &input, []);
        errors += usize::from(whole.error.is_some());
        let mut cuts: Vec<_> = (0..below(6)).map(|_| below(input.len())).collect();
        cuts.sort_unstable();
        let cut = run(&mut connection(), &input, cuts.iter().copied());
        assert!(cut == whole, "{input:?} cut at {cuts:?}");
    }
    assert!((1000..19_000).contains(&errors), "{errors}");
}

fn date() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(784_111_777)
}

/// What a server answers to this request.
fn answered(request: &str) -> (Result<Accept, Refusal>, String) {
    let mut http = http::Connection::new(http::Limits::default());
    let request = request.replace('\n', "\r\n");
    let received = http.receive(request.as_bytes(), Instant::now());
    let Ok((_, Some(http::Event::Request(request)))) = received else {
        panic!("{received:?}");
    };
    let accepted = accept(&request);
    let refused = accepted.is_err();
    let mut out = Vec::new();
    match &accepted {
        Ok(accept) => accept.switch(&mut http, &mut out),
        Err(refusal) => refusal.respond(&mut http, &mut out, date()),
    }
    .expect("an answer");
    // What follows a refusal is not read as a request.
    assert_eq!(http.closes(), refused);
    let out = String::from_utf8(out).expect("text");
    (accepted, out.replace("\r\n", "\n"))
}

#[test]
fn a_websocket_begins_as_in_the_standard() {
    // RFC 6455 §1.3.
    let request = "GET /chat HTTP/1.1\nHost: server.example.com\nUpgrade: websocket\n\
                   Connection: Upgrade\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\n\
                   Origin: http://example.com\nSec-WebSocket-Protocol: chat, superchat\n\
                   Sec-WebSocket-Extensions: permessage-deflate\nSec-WebSocket-Version: 13\n\n";
    let (accepted, answer) = answered(request);
    assert!(accepted.is_ok());
    // Neither a protocol nor an extension is agreed on.
    assert_eq!(
        answer,
        "HTTP/1.1 101 Switching Protocols\nConnection: upgrade\nUpgrade: websocket\n\
         Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\n\n"
    );

    let refused = |from: &str, to: &str| {
        assert!(request.contains(from));
        let (accepted, answer) = answered(&request.replace(from, to));
        (accepted.expect_err("a refusal"), answer)
    };
    let wanted = "\nUpgrade: websocket\nSec-WebSocket-Version: 13\nContent-Length: 0\n\
                  Connection: close, upgrade\n\n";
    for (from, to, refusal) in [
        ("Upgrade: websocket\n", "", Refusal::NotAsked),
        ("Upgrade: websocket", "Upgrade: h2c", Refusal::NotAsked),
        ("Connection: Upgrade\n", "", Refusal::NotAsked),
        ("-Version: 13", "-Version: 8", Refusal::Version),
        ("-Version: 13", "-Version: 13, 8", Refusal::Version),
        ("Sec-WebSocket-Version: 13\n", "", Refusal::Version),
    ] {
        let (why, answer) = refused(from, to);
        assert_eq!(why, refusal, "{to:?}");
        assert!(answer.starts_with("HTTP/1.1 426 Upgrade Required\n"));
        assert!(answer.ends_with(wanted), "{answer}");
    }
    for (from, to) in [
        ("GET", "POST"),
        ("\n\n", "\nContent-Length: 1\n\na"),
        ("\n\n", "\nTransfer-Encoding: chunked\n\n"),
        ("ZQ==", "ZQ="),
        ("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\n", ""),
        (
            "Origin",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\nOrigin",
        ),
    ] {
        let (why, answer) = refused(from, to);
        assert_eq!(why, Refusal::Malformed, "{to:?}");
        assert!(answer.starts_with("HTTP/1.1 400 Bad Request\n"));
    }
}

/// What a client's end wrote: each frame without its mask, and its key.
fn unmasked(mut out: &[u8]) -> (Vec<u8>, Vec<[u8; 4]>) {
    let (mut frames, mut keys) = (Vec::new(), Vec::new());
    while !out.is_empty() {
        let (length, mut head) = Head::read(out, Side::Server)
            .expect("a frame")
            .expect("all of its head");
        let end = length + usize::try_from(head.length).expect("a length");
        let mut payload = out[length..end].to_vec();
        keys.push(head.key);
        unmask(&mut payload, &mut head.key);
        frame(&mut frames, 0, &[&payload], None);
        let start = frames.len() - payload.len() - (length - 4);
        frames[start] = out[0];
        out = &out[end..];
    }
    (frames, keys)
}

#[test]
fn a_client_masks_what_it_sends() {
    let now = Instant::now();
    let mut client = Connection::client(limits(), now);
    let mut all = Vec::new();
    for length in [0, 1, 5, 125, 126, 65535, 65536] {
        let message: Vec<u8> = (0..length).map(|at| (at % 251) as u8).collect();
        let mut out = Vec::new();
        assert_eq!(client.send_binary(&mut out, &message), Ok(()));
        let mut expected = Vec::new();
        binary(&mut expected, &message);
        let (frames, keys) = unmasked(&out);
        assert!(frames == expected, "{length}");
        // The payload is not in the clear.
        assert!(length < 5 || !out.ends_with(&message), "{length}");
        all.extend(keys);
        // A server's end reads it.
        let came = run(&mut Connection::new(limits(), now), &out, []);
        assert!(came.events == [Event::Binary(message)], "{length}");
    }
    let mut out = Vec::new();
    assert_eq!(client.send_text(&mut out, "Duyda\u{15F}"), Ok(()));
    let came = run(&mut Connection::new(limits(), now), &out, []);
    assert!(came.events == [text_event("Duyda\u{15F}")]);

    // Pongs, pings and closes too, each with a key of its own.
    out.clear();
    let ping = [0x89, 2, b'h', b'i'];
    assert_eq!(client.receive(&ping, now, &mut out), Ok((4, None)));
    client.time_out(&mut out, now);
    client.close(&mut out, Code::NORMAL, "bye", now);
    let (frames, keys) = unmasked(&out);
    let expected = b"\x8A\x02hi\x89\x00\x88\x05\x03\xE8bye";
    assert_eq!(frames, expected);
    all.extend(keys);
    assert_eq!(all.len(), 10);
    all.sort_unstable();
    all.dedup();
    assert!(all.len() >= 9, "the keys repeat");

    out.clear();
    assert_eq!(client.send_text(&mut out, "late"), Err(NotOpen));
    assert_eq!(client.send_binary(&mut out, b"late"), Err(NotOpen));
    assert!(out.is_empty());
}

#[test]
fn a_server_may_use_the_same_calls() {
    let mut server = Connection::new(limits(), Instant::now());
    let mut out = Vec::new();
    assert_eq!(server.send_text(&mut out, "Hello"), Ok(()));
    assert_eq!(server.send_binary(&mut out, b"a"), Ok(()));
    assert_eq!(out, b"\x81\x05Hello\x82\x01a");
}

#[test]
fn a_client_reads_what_a_server_sends() {
    let now = Instant::now();
    let read = |input: &[u8]| {
        let run = |cuts: &mut dyn Iterator<Item = usize>| {
            let mut client = Connection::client(limits(), now);
            let mut out = Vec::new();
            let mut events = Vec::new();
            let mut from = 0;
            for cut in cuts.chain([input.len()]) {
                loop {
                    match client.receive(&input[from..cut.max(from)], now, &mut out) {
                        Ok((used, Some(event))) => {
                            from += used;
                            events.push(Ok(event));
                        }
                        Ok((used, None)) => {
                            from += used;
                            break;
                        }
                        Err(error) => events.push(Err(error)),
                    }
                }
            }
            (events, unmasked(&out).0, client.closes())
        };
        let whole = run(&mut std::iter::empty());
        for cut in 0..=input.len() {
            assert!(run(&mut [cut].into_iter()) == whole, "cut at {cut}");
        }
        assert!(run(&mut (0..input.len())) == whole, "a byte at a time");
        whole
    };
    let mut input = Vec::new();
    text(&mut input, "Merhaba");
    input.extend_from_slice(b"\x02\x01a\x89\x01p\x80\x01b");
    input.extend_from_slice(b"\x88\x02\x03\xE9");
    let (events, out, closes) = read(&input);
    let end = Event::Close {
        code: Some(Code::GOING_AWAY),
        reason: String::new(),
    };
    assert!(
        events
            == [
                Ok(text_event("Merhaba")),
                Ok(Event::Binary(b"ab".to_vec())),
                Ok(end)
            ]
    );
    assert_eq!(out, b"\x8A\x01p\x88\x02\x03\xE9");
    assert!(closes);

    // A server does not mask, and has to keep to the rest as well.
    for input in [&masked(0x81, b"a")[..], &masked(0x89, b""), b"\x83\x00"] {
        let (events, out, closes) = read(input);
        assert!(matches!(events[..], [Err(Error::Protocol(_))]));
        assert_eq!(out, b"\x88\x02\x03\xEA");
        assert!(closes);
    }
    let (events, _, _) = read(b"\x81\x01\xFF");
    assert!(events == [Err(Error::NotText)]);
}

const ASK: Ask<'_> = Ask {
    method: "GET",
    host: "chat.example.com",
    target: "/gateway",
    fields: &[("Origin", "https://chat.example.com")],
};

#[test]
fn a_client_asks_for_a_websocket() {
    let now = Instant::now();
    let offer = Offer::new().expect("random bytes");
    assert_ne!(offer, Offer::new().expect("random bytes"));
    let mut http = Client::new(client::Limits::default());
    let mut out = Vec::new();
    assert_eq!(offer.request(&mut http, &mut out, now, &ASK), Ok(()));

    // This module's own server goes along with it.
    let mut server = http::Connection::new(http::Limits::default());
    let received = server.receive(&out, now).expect("a request");
    let Some(http::Event::Request(request)) = received.1 else {
        panic!("{received:?}");
    };
    assert_eq!(request.path, "/gateway");
    assert_eq!(
        request.fields.get("origin"),
        Some("https://chat.example.com")
    );
    let mut back = Vec::new();
    let accept = accept(&request).expect("a WebSocket");
    accept.switch(&mut server, &mut back).expect("an answer");
    text(&mut back, "first");
    let (used, event) = http.receive(&back, now).expect("an answer");
    let Some(client::Event::Switched(response)) = event else {
        panic!("{event:?}");
    };
    assert_eq!(offer.check(&response), Ok(()));
    let mut socket = Connection::client(limits(), now);
    let came = socket.receive(&back[used..], now, &mut out);
    assert_eq!(came, Ok((7, Some(text_event("first")))));

    // An answer to somebody else, or with what was not offered.
    let check = |fields: &str| {
        let mut http = Client::new(client::Limits::default());
        let asked = offer.request(&mut http, &mut Vec::new(), now, &ASK);
        asked.expect("a request");
        let input =
            format!("HTTP/1.1 101 \r\nConnection: upgrade\r\nUpgrade: websocket\r\n{fields}\r\n");
        match http.receive(input.as_bytes(), now) {
            Ok((_, Some(client::Event::Switched(response)))) => offer.check(&response),
            other => panic!("{other:?}"),
        }
    };
    let right = format!("Sec-WebSocket-Accept: {}\r\n", offer.answer);
    assert_eq!(check(&right), Ok(()));
    for wrong in [
        "",
        "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n",
        &right.repeat(2),
        &right.to_ascii_lowercase(),
    ] {
        assert_eq!(check(wrong), Err(Rejection::Answer), "{wrong:?}");
    }
    for more in ["Extensions: permessage-deflate", "Protocol: chat"] {
        let answer = format!("{right}Sec-WebSocket-{more}\r\n");
        assert_eq!(check(&answer), Err(Rejection::Unoffered), "{more}");
    }
}

#[test]
fn a_request_for_a_websocket_has_its_own_fields() {
    let offer = Offer {
        key: "dGhlIHNhbXBsZSBub25jZQ==".to_owned(),
        answer: String::new(),
    };
    let request = |ask: &Ask<'_>| {
        let mut http = Client::new(client::Limits::default());
        let mut out = Vec::new();
        let asked = offer.request(&mut http, &mut out, Instant::now(), ask);
        asked.map(|()| String::from_utf8(out).expect("text").replace("\r\n", "\n"))
    };
    assert_eq!(
        request(&ASK).as_deref(),
        Ok(
            "GET /gateway HTTP/1.1\nHost: chat.example.com\nOrigin: https://chat.example.com\n\
            Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\nSec-WebSocket-Version: 13\n\
            Connection: upgrade\nUpgrade: websocket\n\n"
        )
    );
    let post = Ask {
        method: "POST",
        ..ASK
    };
    assert_eq!(request(&post), Err(Misuse::Target));
    for name in ["Sec-WebSocket-Key", "sec-websocket-extensions"] {
        let fields = [(name, "a")];
        let ask = Ask {
            fields: &fields,
            ..ASK
        };
        assert_eq!(request(&ask), Err(Misuse::Field), "{name}");
    }
}
