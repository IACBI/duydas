use std::ffi::{CStr, c_char, c_void};
use std::slice;
use std::sync::Mutex;
use std::time::Duration;

use super::super::issue::{Issued, Kind, Request, issue};
use super::*;

/// 2026-12-22 12:00:00 UTC.
const NOW: u64 = 1_797_940_800;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn authority() -> Issued {
    let request = Request {
        kind: Kind::Authority,
        subject: "Root",
        ..Request::default()
    };
    issue(&request, None).expect("an authority")
}

fn server_config(chain: &str, key: &str) -> Arc<ServerConfig> {
    Arc::new(ServerConfig::new(chain.as_bytes(), key.as_bytes()).expect("a server's identity"))
}

fn trusting(authority: &str) -> Arc<ClientConfig> {
    Arc::new(ClientConfig::new(authority.as_bytes()).expect("authorities"))
}

/// Two sessions with nothing between them.
struct Pair {
    client: Tls,
    server: Tls,
}

/// What each end got.
#[derive(Debug, Default, PartialEq, Eq)]
struct Got {
    client: Vec<u8>,
    server: Vec<u8>,
}

impl Pair {
    /// For a server with `request`'s certificate, from an authority that the client trusts.
    fn with(request: &Request<'_>, host: &str, now: u64) -> Self {
        let root = authority();
        let own = issue(request, Some(&root)).expect("a certificate");
        Self {
            client: Tls::client(&trusting(&root.certificate), host, at(now)).expect("a client"),
            server: Tls::server(&server_config(&own.certificate, &own.key)).expect("a server"),
        }
    }

    fn new() -> Self {
        Self::with(&Request::default(), "localhost", NOW)
    }

    fn connected() -> Self {
        let mut pair = Self::new();
        assert_eq!(pair.run(usize::MAX), Got::default());
        assert_eq!(pair.states(), (State::Connected, State::Connected));
        pair
    }

    /// Carries what the ends say to each other, in pieces of at most `piece` bytes, until they
    /// are silent.
    fn run(&mut self, piece: usize) -> Got {
        let mut got = Got::default();
        let mut to_server = Vec::new();
        self.client.receive(&[], &mut got.client, &mut to_server);
        while !to_server.is_empty() {
            let mut to_client = Vec::new();
            for input in to_server.chunks(piece) {
                self.server.receive(input, &mut got.server, &mut to_client);
            }
            to_server.clear();
            for input in to_client.chunks(piece) {
                self.client.receive(input, &mut got.client, &mut to_server);
            }
        }
        got
    }

    fn states(&self) -> (State, State) {
        (self.client.state(), self.server.state())
    }
}

fn sealed(tls: &mut Tls, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    tls.send(data, &mut out).expect("an open session");
    out
}

fn opened(tls: &mut Tls, input: &[u8]) -> Vec<u8> {
    let (mut data, mut out) = (Vec::new(), Vec::new());
    tls.receive(input, &mut data, &mut out);
    data
}

fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at * 7 + at / 251) as u8).collect()
}

#[test]
fn data_goes_both_ways() {
    let mut pair = Pair::connected();
    // Empty, small, around the size of a record here, and several records.
    for length in [0, 1, 15, 16, 17, 8175, 8176, 8192, 8193, 16_384, 200_000] {
        let data = bytes(length);
        let sent = sealed(&mut pair.client, &data);
        assert_eq!(opened(&mut pair.server, &sent), data, "{length}");
        let sent = sealed(&mut pair.server, &data);
        assert_eq!(opened(&mut pair.client, &sent), data, "{length}");
        // What goes out is not much more than what went in.
        assert!(sent.len() <= length + 40 * (length / 8000 + 1), "{length}");
    }
    // What is said is not to be seen.
    let sent = sealed(&mut pair.client, &[b'a'; 100]);
    assert!(!sent.windows(4).any(|bytes| bytes == b"aaaa"));
    assert_eq!(pair.states(), (State::Connected, State::Connected));
}

#[test]
fn it_does_not_matter_how_input_is_cut() {
    for piece in [1, 2, 3, 5, 7, 100, 1000] {
        let mut pair = Pair::new();
        pair.run(piece);
        assert_eq!(pair.states(), (State::Connected, State::Connected));
        let data = bytes(20_000);
        let sent = sealed(&mut pair.client, &data);
        let mut got = Vec::new();
        for input in sent.chunks(piece) {
            pair.server.receive(input, &mut got, &mut Vec::new());
        }
        assert_eq!(got, data, "{piece}");
    }
}

#[test]
fn data_may_come_with_the_end_of_the_handshake() {
    let mut pair = Pair::new();
    let (mut hello, mut answer, mut end) = (Vec::new(), Vec::new(), Vec::new());
    let mut got = Vec::new();
    pair.client.receive(&[], &mut got, &mut hello);
    assert_eq!(pair.client.send(b"early", &mut hello), Err(NotOpen));
    pair.server.receive(&hello, &mut got, &mut answer);
    pair.client.receive(&answer, &mut got, &mut end);
    assert_eq!(pair.states(), (State::Connected, State::Handshaking));
    pair.client.send(b"a request", &mut end).expect("open");
    pair.server.receive(&end, &mut got, &mut Vec::new());
    assert_eq!(got, b"a request");
    assert_eq!(pair.server.state(), State::Connected);
}

#[test]
fn an_end_says_when_it_is_done() {
    let mut pair = Pair::connected();
    let mut out = sealed(&mut pair.client, b"the last");
    pair.client.close(&mut out);
    let length = out.len();
    // Only once, and nothing after it.
    pair.client.close(&mut out);
    assert_eq!(pair.client.send(b"more", &mut out), Err(NotOpen));
    assert_eq!(out.len(), length);
    assert_eq!(opened(&mut pair.server, &out), b"the last");
    assert_eq!(pair.server.state(), State::Ended);
    // The other way stays open.
    let sent = sealed(&mut pair.server, b"an answer");
    assert_eq!(opened(&mut pair.client, &sent), b"an answer");
    let mut end = Vec::new();
    pair.server.close(&mut end);
    opened(&mut pair.client, &end);
    assert_eq!(pair.client.state(), State::Ended);
    // What comes after the end does not count.
    assert_eq!(opened(&mut pair.client, &sent), b"");
    assert_eq!(pair.client.state(), State::Ended);
    // Before the handshake is done, there is nothing to end.
    let mut early = Pair::new();
    let mut out = Vec::new();
    early.client.close(&mut out);
    assert_eq!(out, b"");
}

/// The handshake with a server that has `request`'s certificate, up to how it ends.
fn refused(request: &Request<'_>, host: &str, now: u64) -> Option<Failure> {
    let mut pair = Pair::with(request, host, now);
    pair.run(usize::MAX);
    match pair.states() {
        (State::Connected, State::Connected) => None,
        (State::Failed(failure), server) => {
            // The server is told, but with an alert in the clear, as the library's client sends it
            // here, which its server does not take for one.
            assert!(matches!(server, State::Failed(_)), "{server:?}");
            Some(failure)
        }
        states => panic!("{states:?}"),
    }
}

#[test]
fn a_certificate_has_to_be_for_the_host() {
    let four: IpAddr = "192.0.2.7".parse().expect("an address");
    let six: IpAddr = "2001:db8::7".parse().expect("an address");
    let named = |name| Request {
        name: Some(name),
        ..Request::default()
    };
    let addressed = |address| Request {
        name: None,
        address: Some(address),
        ..Request::default()
    };
    let named_and_addressed = Request {
        address: Some(four),
        ..named("chat.example.com")
    };
    for (request, host, takes) in [
        (named("chat.example.com"), "chat.example.com", true),
        (named("chat.example.com"), "Chat.Example.COM.", true),
        (named("chat.example.com"), "example.com", false),
        (named("chat.example.com"), "a.chat.example.com", false),
        (named("chat.example.com"), "chat.example.org", false),
        (named("*.example.com"), "chat.example.com", true),
        (named("*.example.com"), "example.com", false),
        (named("*.example.com"), "a.chat.example.com", false),
        (addressed(four), "192.0.2.7", true),
        (addressed(four), "192.0.2.8", false),
        (addressed(six), "2001:db8:0:0::7", true),
        (addressed(six), "2001:db8::8", false),
        // One that has both, the address behind the name.
        (named_and_addressed.clone(), "192.0.2.7", true),
        (named_and_addressed.clone(), "chat.example.com", true),
        (named_and_addressed, "192.0.2.8", false),
        // An address is not a name, nor a name an address.
        (named("192.0.2.7"), "192.0.2.7", false),
        (addressed(four), "localhost", false),
        // The common name does not count, whether there are other names or not.
        (named("chat.example.com"), "Test", false),
        (
            Request {
                name: None,
                subject: "chat.example.com",
                ..Request::default()
            },
            "chat.example.com",
            false,
        ),
    ] {
        let failure = refused(&request, host, NOW);
        let expected = if takes {
            None
        } else {
            Some(Failure::WrongName)
        };
        assert_eq!(failure, expected, "{request:?} for {host}");
    }
}

#[test]
fn a_certificate_has_to_hold_now() {
    let request = Request {
        from: "20261222120000",
        until: "20270322115959",
        ..Request::default()
    };
    let until = NOW + 90 * 86_400 - 1;
    for (now, failure) in [
        (0, Some(Failure::NotYetValid)),
        (NOW - 1, Some(Failure::NotYetValid)),
        (NOW, None),
        (until, None),
        (until + 1, Some(Failure::Expired)),
        (u64::from(u32::MAX), Some(Failure::Expired)),
    ] {
        assert_eq!(refused(&request, "localhost", now), failure, "{now}");
    }
}

#[test]
fn a_certificate_has_to_come_from_an_authority() {
    let root = authority();
    let between = |kind, until| {
        let request = Request {
            kind,
            bits: 384,
            subject: "Between",
            until,
            ..Request::default()
        };
        issue(&request, Some(&root)).expect("an intermediate")
    };
    let good = between(Kind::Authority, "20991231235959");
    let old = between(Kind::Authority, "20200101000000");
    let not_one = between(Kind::Server, "20991231235959");
    let own = |issuer: &Issued| {
        let own = issue(&Request::default(), Some(issuer)).expect("a certificate");
        let chain = format!("{}{}", own.certificate, issuer.certificate);
        (own, chain)
    };
    let run = |chain: &str, key: &str, trusted: &str| {
        let mut pair = Pair {
            client: Tls::client(&trusting(trusted), "localhost", at(NOW)).expect("a client"),
            server: Tls::server(&server_config(chain, key)).expect("a server"),
        };
        pair.run(usize::MAX);
        pair.client.state()
    };
    let failed = State::Failed;

    let (leaf, chain) = own(&good);
    assert_eq!(run(&chain, &leaf.key, &root.certificate), State::Connected);
    // Without the one between, or for one who trusts another with the same name.
    let alone = run(&leaf.certificate, &leaf.key, &root.certificate);
    assert_eq!(alone, failed(Failure::Untrusted));
    let other = authority();
    let elsewhere = run(&chain, &leaf.key, &other.certificate);
    assert_eq!(elsewhere, failed(Failure::Untrusted));
    // Several may be trusted.
    let both = format!("{}{}", other.certificate, root.certificate);
    assert_eq!(run(&chain, &leaf.key, &both), State::Connected);

    let (leaf, chain) = own(&old);
    let state = run(&chain, &leaf.key, &root.certificate);
    assert_eq!(state, failed(Failure::Expired));
    // A server's certificate cannot make others.
    let (leaf, chain) = own(&not_one);
    let state = run(&chain, &leaf.key, &root.certificate);
    assert_eq!(state, failed(Failure::Untrusted));

    // One that signed itself, and is trusted as it is.
    let alone = issue(&Request::default(), None).expect("a certificate");
    let state = run(&alone.certificate, &alone.key, &alone.certificate);
    assert_eq!(state, State::Connected);
    let state = run(&alone.certificate, &alone.key, &root.certificate);
    assert_eq!(state, failed(Failure::Untrusted));
}

const REFUSED: i32 = -0x2700;

/// The library's flags for a chain that is refused, or its error.
fn check(roots: &str, chain: &str, name: &str) -> Result<(), (i32, u32)> {
    let config = trusting(roots);
    assert_eq!(config.skipped(), 0);
    let tls = Tls::client(&config, name, at(NOW)).expect("a client");
    let (name, chain) = (
        host_name(name).expect("a name"),
        terminated(chain.as_bytes()),
    );
    let mut flags = 0;
    // SAFETY: the session and its configuration are alive and nobody else's; the name ends
    // with a NUL, the chain is readable for its length, and neither is kept; the glue writes
    // the flags through a pointer to a local.
    let result = unsafe {
        ffi::duydas_tls_check(
            tls.raw.as_ptr(),
            config.config.0.as_ptr(),
            name.as_ptr(),
            chain.as_ptr(),
            chain.len(),
            &raw mut flags,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err((result, flags))
    }
}

/// The chains that public authorities have are of RSA, for the most part. These were made with
/// OpenSSL, and their keys thrown away.
#[test]
fn chains_of_rsa_are_checked() {
    const ROOT: &str = include_str!("chains/root.crt");
    const MIDDLE: &str = include_str!("chains/middle.crt");
    const LEAF: &str = include_str!("chains/leaf.crt");
    const RSA_LEAF: &str = include_str!("chains/rsaleaf.crt");
    const OLD: &str = include_str!("chains/old.crt");
    const WEAK: &str = include_str!("chains/weak.crt");
    const WEAK_LEAF: &str = include_str!("chains/weakleaf.crt");

    const NAME: &str = "chat.example.com";
    let chain = format!("{LEAF}{MIDDLE}");
    // Signed with SHA-512, SHA-384 and SHA-256.
    assert_eq!(check(ROOT, &chain, NAME), Ok(()));
    assert_eq!(check(ROOT, RSA_LEAF, NAME), Ok(()));
    assert_eq!(check(ROOT, &chain, "example.com"), Err((REFUSED, 0x04)));
    assert_eq!(check(ROOT, LEAF, NAME), Err((REFUSED, 0x08)));
    assert_eq!(check(WEAK, &chain, NAME), Err((REFUSED, 0x08)));
    // SHA-1, and a key of 1024 bits.
    let (_, flags) = check(ROOT, OLD, NAME).expect_err("SHA-1");
    assert_eq!(flags & 0x4000, 0x4000);
    let (_, flags) = check(WEAK, WEAK_LEAF, NAME).expect_err("1024 bits");
    assert_eq!(flags & 0x01_0000, 0x01_0000);
    // A signature that is not the authority's: the last characters are of it.
    let end = LEAF
        .rfind("=\n-----END")
        .unwrap_or_else(|| LEAF.rfind("\n-----END").expect("PEM"));
    let place = end - 40;
    let other = if LEAF.as_bytes()[place] == b'A' {
        "B"
    } else {
        "A"
    };
    let changed = format!("{}{other}{}{MIDDLE}", &LEAF[..place], &LEAF[place + 1..]);
    assert_eq!(check(ROOT, &changed, NAME), Err((REFUSED, 0x08)));
}

#[test]
fn a_server_may_have_a_key_on_p_384() {
    let request = Request {
        bits: 384,
        ..Request::default()
    };
    assert_eq!(refused(&request, "localhost", NOW), None);
}

/// A server that sends a certificate it has no key for cannot finish the handshake.
#[test]
fn an_identity_has_to_fit_together() {
    let root = authority();
    let own = issue(&Request::default(), Some(&root)).expect("a certificate");
    let other = issue(&Request::default(), Some(&root)).expect("a certificate");
    let refused = |chain: &str, key: &str| {
        ServerConfig::new(chain.as_bytes(), key.as_bytes()).expect_err("a refusal")
    };
    assert_eq!(refused("", &own.key), IdentityError::Chain);
    assert_eq!(refused("nothing", &own.key), IdentityError::Chain);
    let broken = own.certificate.replacen("MII", "MIJ", 1);
    assert_eq!(refused(&broken, &own.key), IdentityError::Chain);
    let half = format!("{}{broken}", own.certificate);
    assert_eq!(refused(&half, &own.key), IdentityError::Chain);
    assert_eq!(refused(&own.certificate, ""), IdentityError::Key);
    assert_eq!(
        refused(&own.certificate, &own.certificate),
        IdentityError::Key
    );
    assert_eq!(
        refused(&own.certificate, &other.key),
        IdentityError::NotItsKey
    );
    let request = Request {
        kind: Kind::Client,
        ..Request::default()
    };
    let client = issue(&request, Some(&root)).expect("a certificate");
    assert_eq!(
        refused(&client.certificate, &client.key),
        IdentityError::NotForServers
    );
    assert_eq!(
        refused(&root.certificate, &root.key),
        IdentityError::NotForServers
    );
    let long = format!("{}{}", own.certificate, root.certificate.repeat(30));
    assert_eq!(refused(&long, &own.key), IdentityError::ChainTooLong);
}

/// The longest chain that is taken does get through.
#[test]
fn a_chain_that_is_taken_can_be_sent() {
    let root = authority();
    let own = issue(&Request::default(), Some(&root)).expect("a certificate");
    let trusted = trusting(&root.certificate);
    let mut most = 0;
    for count in 0..40 {
        let chain = format!("{}{}", own.certificate, root.certificate.repeat(count));
        let Ok(config) = ServerConfig::new(chain.as_bytes(), own.key.as_bytes()) else {
            break;
        };
        most = count;
        let mut pair = Pair {
            client: Tls::client(&trusted, "localhost", at(NOW)).expect("a client"),
            server: Tls::server(&Arc::new(config)).expect("a server"),
        };
        pair.run(usize::MAX);
        assert_eq!(pair.server.state(), State::Connected, "{count}");
    }
    let taken = most * (root.certificate.len() - 60) * 3 / 4;
    assert!((7000..8192).contains(&taken));
}

#[test]
fn authorities_that_cannot_be_read_are_passed_over() {
    let root = authority();
    let broken = authority().certificate.replacen("MII", "MIJ", 1);
    let some = format!("{broken}{}", root.certificate);
    let config = ClientConfig::new(some.as_bytes()).expect("one of them");
    assert_eq!(config.skipped(), 1);
    assert!(ClientConfig::new(b"").is_err());
    assert!(ClientConfig::new(broken.as_bytes()).is_err());
}

#[test]
fn hosts_are_names_or_addresses() {
    let config = trusting(&authority().certificate);
    let long = "a.".repeat(127);
    for host in ["localhost", "192.0.2.7", "::1", &long[..253]] {
        Tls::client(&config, host, at(NOW)).unwrap_or_else(|error| panic!("{host}: {error}"));
    }
    let label = "a".repeat(64);
    let too_long = format!("{long}aa");
    for host in [
        "",
        ".",
        "a..b",
        ".a",
        "a b",
        "a\0b",
        "a/b",
        "a_b.example",
        "192.0.2.7..",
        "a:1",
        "[::1]",
        "ü.example",
        &label,
        &too_long,
    ] {
        let error = Tls::client(&config, host, at(NOW)).expect_err(host);
        assert_eq!(error, Error::InvalidArgument, "{host}");
    }
}

/// Every bit of a record counts, and so do its place and its being there.
#[test]
fn records_that_were_changed_are_refused() {
    for change in 0..8 {
        let mut pair = Pair::connected();
        let first = sealed(&mut pair.client, b"the first");
        let second = sealed(&mut pair.client, b"the second");
        let mut both = [&first[..], &second].concat();
        let last = both.len() - 1;
        let expected: &[u8] = match change {
            0..=3 => {
                // Where the second begins, its length, its text and its tag.
                let at = [first.len(), first.len() + 4, first.len() + 6, last][change];
                both[at] ^= 1;
                b"the first"
            }
            4 => {
                both = [&second[..], &first].concat();
                b""
            }
            5 => {
                both = [&first[..], &first].concat();
                b"the first"
            }
            6 => {
                both = second.clone();
                b""
            }
            _ => {
                // What a client sent, back to it.
                assert_eq!(opened(&mut pair.client, &first), b"");
                assert!(matches!(pair.client.state(), State::Failed(_)));
                continue;
            }
        };
        let (mut data, mut out) = (Vec::new(), Vec::new());
        pair.server.receive(&both, &mut data, &mut out);
        // A longer length would have to be waited for.
        if change != 1 {
            assert!(
                matches!(pair.server.state(), State::Failed(_)),
                "{change}: {:?}",
                pair.server
            );
            assert_eq!(pair.server.send(b"more", &mut out), Err(NotOpen));
            assert_eq!(opened(&mut pair.server, &first), b"");
        }
        assert_eq!(data, expected, "{change}");
    }
}

/// Whatever a handshake is made of, one byte that was changed never lets it be done with both
/// ends content, nor makes them panic.
#[test]
fn a_changed_handshake_fails() {
    let root = authority();
    let own = issue(&Request::default(), Some(&root)).expect("a certificate");
    let server = server_config(&own.certificate, &own.key);
    let trusted = trusting(&root.certificate);
    let mut place = 0;
    for flight in 0..3 {
        let mut at_byte = 0;
        loop {
            let mut client = Tls::client(&trusted, "localhost", at(NOW)).expect("a client");
            let mut server = Tls::server(&server).expect("a server");
            let mut data = Vec::new();
            let mut flights: [Vec<u8>; 3] = Default::default();
            let mut length = 0;
            for turn in 0..3 {
                let input = match turn {
                    0 => Vec::new(),
                    _ => std::mem::take(&mut flights[turn - 1]),
                };
                let end = if turn == 1 { &mut server } else { &mut client };
                end.receive(&input, &mut data, &mut flights[turn]);
                if turn == flight {
                    length = flights[turn].len();
                    if let Some(byte) = flights[turn].get_mut(at_byte) {
                        *byte ^= 1 << (at_byte % 8);
                    }
                }
            }
            server.receive(&flights[2], &mut data, &mut Vec::new());
            if at_byte >= length {
                break;
            }
            // The record's version is not looked at in the first hello, as RFC 8446 has it, nor
            // is what a change cipher spec record has for one.
            let open = client.state() == State::Connected && server.state() == State::Connected;
            assert!(!open || at_byte < 3, "flight {flight}, byte {at_byte}");
            assert_eq!(data, b"");
            place += 1;
            at_byte += if length > 400 { 7 } else { 1 };
        }
    }
    assert!(place > 300, "{place}");
}

#[test]
fn others_than_tls_1_3_are_refused() {
    let server = || Pair::new().server;
    for input in [
        &b"GET / HTTP/1.1\r\nHost: a\r\n\r\n"[..],
        &[0; 100],
        &[0xFF; 100],
        // A record longer than any may be.
        &[&[0x16, 3, 1, 0xFF, 0xFF][..], &[1; 200]].concat(),
    ] {
        let mut server = server();
        assert_eq!(opened(&mut server, input), b"");
        assert!(matches!(server.state(), State::Failed(_)), "{server:?}");
    }
    // A hello that does not say that it knows TLS 1.3 (the extension's number is another).
    let mut hello = Vec::new();
    let mut pair = Pair::new();
    pair.client.receive(&[], &mut Vec::new(), &mut hello);
    let versions = [0, 43, 0, 3, 2, 3, 4];
    let place = hello.windows(7).position(|bytes| bytes == versions);
    hello[place.expect("the versions") + 1] = 0xFF;
    assert_eq!(opened(&mut pair.server, &hello), b"");
    assert_eq!(pair.server.state(), State::Failed(Failure::Version));

    // Random bytes, in records that look right.
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..300 {
        let mut input = vec![0x16, 3, 1, 0, 200];
        for _ in 0..200 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            input.push((seed >> 40) as u8);
        }
        // A client hello by its header.
        input[5..9].copy_from_slice(&[1, 0, 0, 196]);
        let mut server = server();
        assert_eq!(opened(&mut server, &input), b"");
        assert!(matches!(server.state(), State::Failed(_)), "{server:?}");
    }
}

/// The hello offers what it should and nothing else, and names the host, unless it is an address.
#[test]
fn the_hello_says_what_is_offered() {
    let config = trusting(&authority().certificate);
    let hello = |host: &str| {
        let mut out = Vec::new();
        let mut client = Tls::client(&config, host, at(NOW)).expect("a client");
        client.receive(&[], &mut Vec::new(), &mut out);
        out
    };
    let named = hello("chat.example.com");
    // One handshake record with a client hello: version, random, session, suites.
    assert_eq!((named[0], named[5]), (0x16, 1));
    let suites = 5 + 4 + 2 + 32 + 1 + 32;
    assert_eq!(named[suites - 33], 32, "a session ID, for middleboxes");
    // The one suite, and the value that says it knows of secure renegotiation (RFC 5746), which
    // the library always adds.
    assert_eq!(named[suites..suites + 8], [0, 4, 0x13, 0x01, 0, 0xFF, 1, 0]);

    let mut extensions = std::collections::BTreeMap::new();
    let mut rest = &named[suites + 10..];
    while let [a, b, c, d, more @ ..] = rest {
        let length = usize::from(u16::from_be_bytes([*c, *d]));
        extensions.insert(u16::from_be_bytes([*a, *b]), more[..length].to_vec());
        rest = &more[length..];
    }
    assert_eq!(extensions[&43], [2, 3, 4], "TLS 1.3 only");
    assert_eq!(extensions[&10], [0, 4, 0, 0x1D, 0, 0x17], "the groups");
    assert_eq!(extensions[&16], b"\0\x09\x08http/1.1");
    assert_eq!(extensions[&0], b"\0\x13\0\0\x10chat.example.com");
    // No resumption and no early data.
    for absent in [35, 41, 42, 45] {
        assert!(!extensions.contains_key(&absent), "{absent}");
    }
    let signatures = [0, 16, 4, 3, 5, 3, 8, 4, 8, 5, 8, 6, 4, 1, 5, 1, 6, 1];
    assert_eq!(extensions[&13], signatures, "ECDSA, RSA-PSS and PKCS #1");
    for host in ["192.0.2.7", "192.0.2.7."] {
        let addressed = hello(host);
        assert!(!addressed.windows(9).any(|bytes| bytes == b"192.0.2.7"));
    }
}

#[test]
fn a_client_can_speak_postgresql() {
    let root = authority();
    let config = ClientConfig::new(root.certificate.as_bytes()).expect("authorities");
    assert!(!config.is_for_postgresql());
    let config = config.for_postgresql().expect("a protocol");
    assert!(config.is_for_postgresql());
    let mut client = Tls::client(&Arc::new(config), "localhost", at(NOW)).expect("a client");
    let mut hello = Vec::new();
    client.receive(&[], &mut Vec::new(), &mut hello);
    let names = b"\0\x10\0\x0D\0\x0B\x0Apostgresql";
    assert!(hello.windows(names.len()).any(|bytes| bytes == names));
    assert!(!hello.windows(4).any(|bytes| bytes == b"http"));

    // A server of HTTP does not take it for one of its own.
    let own = issue(&Request::default(), Some(&root)).expect("a certificate");
    let server = server_config(&own.certificate, &own.key);
    let mut server = Tls::server(&server).expect("a server");
    assert_eq!(opened(&mut server, &hello), b"");
    assert!(matches!(server.state(), State::Failed(_)), "{server:?}");
}

#[test]
fn a_key_is_not_used_for_too_long() {
    let mut pair = Pair::connected();
    // SAFETY: the session is alive and this value's alone.
    unsafe { ffi::duydas_tls_wear(pair.client.raw.as_ptr(), (1 << 34) - 4) };
    // Four blocks, with which it has sent as much as it may.
    let sent = sealed(&mut pair.client, &[7; 32]);
    assert_eq!(opened(&mut pair.server, &sent), [7; 32]);
    let mut out = Vec::new();
    assert_eq!(pair.client.send(b"more", &mut out), Err(NotOpen));
    assert_eq!(pair.client.state(), State::Failed(Failure::Worn));
    assert_eq!(opened(&mut pair.server, &out), b"");
    assert_eq!(pair.server.state(), State::Ended, "it is told");

    // A message for which there is not enough left is not begun, and one that fits is not cut.
    for length in [8_000, 20_000, 65_535, 1_000_000] {
        let mut pair = Pair::connected();
        let blocks = length as u64 / 16 + 2 * (length as u64 / 8000 + 1);
        // SAFETY: as above.
        unsafe { ffi::duydas_tls_wear(pair.client.raw.as_ptr(), (1 << 34) - blocks) };
        let data = bytes(length + 16);
        let mut out = Vec::new();
        pair.client.send(&data[..length], &mut out).expect("room");
        assert_eq!(opened(&mut pair.server, &out), data[..length], "{length}");
        let mut pair = Pair::connected();
        // SAFETY: as above.
        unsafe { ffi::duydas_tls_wear(pair.client.raw.as_ptr(), (1 << 34) - blocks) };
        let mut out = Vec::new();
        assert_eq!(pair.client.send(&data, &mut out), Err(NotOpen));
        assert_eq!(opened(&mut pair.server, &out), b"", "{length}");
        assert_eq!(pair.server.state(), State::Ended);
    }
}

/// Whoever is on the way can write this, as nothing is sealed yet.
#[test]
fn an_end_in_the_handshake_is_no_proper_one() {
    const END: [u8; 7] = [0x15, 3, 3, 0, 2, 1, 0];
    let mut pair = Pair::new();
    let mut hello = Vec::new();
    pair.client.receive(&[], &mut Vec::new(), &mut hello);
    for tls in [&mut pair.client, &mut pair.server] {
        assert_eq!(opened(tls, &END), b"");
        assert_eq!(tls.state(), State::Failed(Failure::Alert));
        assert_eq!(tls.send(b"data", &mut Vec::new()), Err(NotOpen));
    }
}

/// An authority may have an old certificate and a new one, for the same key.
#[test]
fn an_authority_may_have_been_renewed() {
    const OLD: &str = include_str!("chains/renewed-old.crt");
    const NEW: &str = include_str!("chains/renewed-new.crt");
    const LEAF: &str = include_str!("chains/renewed-leaf.crt");
    let other = authority().certificate.clone();
    for roots in [
        [OLD, NEW, &other].concat(),
        [NEW, OLD, &other].concat(),
        [&other, OLD, NEW].concat(),
    ] {
        assert_eq!(check(&roots, LEAF, "chat.example.com"), Ok(()));
        // Its second name.
        assert_eq!(check(&roots, LEAF, "192.0.2.7"), Ok(()));
    }
    const EXPIRED: u32 = 1;
    let alone = check(OLD, LEAF, "chat.example.com");
    assert_eq!(alone, Err((REFUSED, EXPIRED)));
}

/// An authority for something else, as mail, does not vouch for servers.
#[test]
fn an_authority_has_to_be_one_for_servers() {
    const ROOT: &str = include_str!("chains/renewed-new.crt");
    const FOR_MAIL: &str = include_str!("chains/mail.crt");
    const FROM_MAIL: &str = include_str!("chains/mail-leaf.crt");
    const USAGE: u32 = 0x1000;
    let chain = format!("{FROM_MAIL}{FOR_MAIL}");
    let state = check(ROOT, &chain, "chat.example.com");
    assert_eq!(state, Err((REFUSED, USAGE)));
}

#[test]
fn sessions_of_one_config_run_on_many_threads() {
    let root = authority();
    let own = issue(&Request::default(), Some(&root)).expect("a certificate");
    let server = server_config(&own.certificate, &own.key);
    let trusted = trusting(&root.certificate);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..10 {
                    let mut pair = Pair {
                        client: Tls::client(&trusted, "localhost", at(NOW)).expect("a client"),
                        server: Tls::server(&server).expect("a server"),
                    };
                    pair.run(usize::MAX);
                    let sent = sealed(&mut pair.client, b"from a thread");
                    assert_eq!(opened(&mut pair.server, &sent), b"from a thread");
                }
            });
        }
    });
}

#[test]
fn times_are_those_of_the_calendar() {
    for (seconds, expected) in [
        (0, [1970, 1, 1, 0, 0, 0]),
        (NOW, [2026, 12, 22, 12, 0, 0]),
        (951_782_399, [2000, 2, 28, 23, 59, 59]),
        (951_782_400, [2000, 2, 29, 0, 0, 0]),
        (951_868_800, [2000, 3, 1, 0, 0, 0]),
        (1_709_164_800, [2024, 2, 29, 0, 0, 0]),
        (1_735_689_599, [2024, 12, 31, 23, 59, 59]),
        (4_107_542_400, [2100, 3, 1, 0, 0, 0]),
        (253_402_300_799, [9999, 12, 31, 23, 59, 59]),
        (253_402_400_000, [9999, 12, 31, 23, 59, 59]),
    ] {
        assert_eq!(civil(super::seconds(at(seconds))), expected, "{seconds}");
    }
    assert_eq!(super::seconds(UNIX_EPOCH - Duration::from_secs(9)), 0);
}

/// The certificates in PEM, in DER.
fn der(pem: &str) -> Vec<Vec<u8>> {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pem.split("-----BEGIN CERTIFICATE-----")
        .skip(1)
        .map(|text| {
            let text = text.split("-----END").next().expect("an end");
            let (mut bytes, mut bits, mut count) = (Vec::new(), 0_u32, 0);
            for byte in text.bytes() {
                if let Some(digit) = DIGITS.iter().position(|&digit| digit == byte) {
                    bits = bits << 6 | digit as u32;
                    count += 6;
                    if count >= 8 {
                        count -= 8;
                        bytes.push((bits >> count) as u8);
                    }
                }
            }
            bytes
        })
        .collect()
}

/// The certificates, the name and the time.
type Question = (Vec<Vec<u8>>, Option<String>, i64);

/// What a stand-in for the system is asked, and answers.
struct Asked {
    answer: i32,
    seen: Mutex<Vec<Question>>,
}

unsafe extern "C" fn answer(
    context: *const c_void,
    certificates: *const *const u8,
    lengths: *const usize,
    count: usize,
    name: *const c_char,
    seconds: i64,
) -> i32 {
    // SAFETY: the test gives an `Asked` that outlives the sessions.
    let asked = unsafe { &*context.cast::<Asked>() };
    let name = (!name.is_null()).then(|| {
        // SAFETY: the glue gives null or a name that ends with a NUL.
        let name = unsafe { CStr::from_ptr(name) };
        name.to_str().expect("a name").to_owned()
    });
    let mut seen = asked.seen.lock().expect("nobody failed");
    // SAFETY: the glue gives `count` certificates.
    let starts = unsafe { slice::from_raw_parts(certificates, count) };
    // SAFETY: and as many lengths.
    let lengths = unsafe { slice::from_raw_parts(lengths, count) };
    let given = starts.iter().zip(lengths).map(|(&start, &length)| {
        // SAFETY: each is readable for its length.
        unsafe { slice::from_raw_parts(start, length) }.to_vec()
    });
    seen.push((given.collect(), name, seconds));
    asked.answer
}

#[test]
fn what_the_system_says_counts() {
    let root = authority();
    let address: IpAddr = "192.0.2.7".parse().expect("an address");
    let request = Request {
        name: Some("chat.example.com"),
        address: Some(address),
        ..Request::default()
    };
    let own = issue(&request, Some(&root)).expect("a certificate");
    let chain = format!("{}{}", own.certificate, root.certificate);
    let server = server_config(&chain, &own.key);
    let ask = |says: i32, host: &str| {
        let asked = Asked {
            answer: says,
            seen: Mutex::default(),
        };
        // SAFETY: `answer` takes an `Asked`, which outlives the configuration and is locked.
        let config = unsafe { Config::asking(answer, ptr::from_ref(&asked).cast()) };
        let config = Arc::new(ClientConfig {
            config: config.expect("a client's side"),
            postgresql: false,
            skipped: 0,
            #[cfg(any(windows, target_os = "macos"))]
            _anchors: None,
        });
        let mut pair = Pair {
            client: Tls::client(&config, host, at(NOW)).expect("a client"),
            server: Tls::server(&server).expect("a server"),
        };
        pair.run(usize::MAX);
        let state = pair.client.state();
        drop((pair, config));
        (state, asked.seen.into_inner().expect("nobody failed"))
    };
    let once = |name: Option<&str>| vec![(der(&chain), name.map(str::to_owned), NOW.cast_signed())];
    let name = "chat.example.com";
    assert_eq!(ask(0, name), (State::Connected, once(Some(name))));
    assert_eq!(ask(0, "192.0.2.7"), (State::Connected, once(None)));
    for (says, failure) in [
        (1, Failure::Untrusted),
        (2, Failure::WrongName),
        (3, Failure::Expired),
        (4, Failure::NotYetValid),
        (5, Failure::Unfit),
        (10, Failure::Revoked),
    ] {
        assert_eq!(ask(says, name), (State::Failed(failure), once(Some(name))));
    }
    // It cannot say, or says what nobody knows.
    for says in [-1, 6, 99] {
        let (state, _) = ask(says, name);
        assert!(matches!(state, State::Failed(Failure::Other(_))), "{says}");
    }
    // Whatever it says, the certificate has to be for the host.
    for host in ["example.com", "192.0.2.8"] {
        assert_eq!(ask(0, host).0, State::Failed(Failure::WrongName), "{host}");
    }
}

/// Certificates that the system judges.
#[cfg(any(windows, target_os = "macos"))]
mod judged {
    use super::*;

    /// A server's certificate may not hold for too long on macOS.
    const FROM: &str = "20261201000000";
    const UNTIL: &str = "20270601000000";

    fn believing(roots: &str) -> Arc<ClientConfig> {
        Arc::new(ClientConfig::judged(Some(der(roots))).expect("a client's side"))
    }

    fn run(client: &Arc<ClientConfig>, host: &str, now: u64, chain: &str, key: &str) -> State {
        let mut pair = Pair {
            client: Tls::client(client, host, at(now)).expect("a client"),
            server: Tls::server(&server_config(chain, key)).expect("a server"),
        };
        pair.run(usize::MAX);
        let state = pair.client.state();
        let connected = pair.states() == (State::Connected, State::Connected);
        assert_eq!(connected, state == State::Connected);
        state
    }

    #[test]
    fn a_server_is_checked_in_every_way() {
        let root = authority();
        let request = Request {
            kind: Kind::Authority,
            subject: "Between",
            ..Request::default()
        };
        let between = issue(&request, Some(&root)).expect("an intermediate");
        let address: IpAddr = "192.0.2.7".parse().expect("an address");
        let request = Request {
            name: Some("chat.example.com"),
            address: Some(address),
            from: FROM,
            until: UNTIL,
            ..Request::default()
        };
        let own = issue(&request, Some(&between)).expect("a certificate");
        let whole = format!("{}{}", own.certificate, between.certificate);
        let client = believing(&root.certificate);
        let (from, until) = (1_796_083_200, 1_811_808_000);
        for (host, now, failure) in [
            ("chat.example.com", NOW, None),
            ("192.0.2.7", NOW, None),
            ("chat.example.com", from, None),
            ("chat.example.com", until, None),
            ("example.com", NOW, Some(Failure::WrongName)),
            ("192.0.2.8", NOW, Some(Failure::WrongName)),
            ("chat.example.com", from - 1, Some(Failure::NotYetValid)),
            ("chat.example.com", until + 1, Some(Failure::Expired)),
        ] {
            let state = run(&client, host, now, &whole, &own.key);
            let expected = failure.map_or(State::Connected, State::Failed);
            assert_eq!(state, expected, "{host} at {now}");
        }
        let name = "chat.example.com";
        // The system on its own, without what `tls.c` looks at as well. Both have one word for
        // too early and too late.
        for (host, now, verdict) in [
            (Some(name), NOW, 0),
            (None, NOW, 0),
            (Some("example.com"), NOW, 2),
            (Some(name), from - 1, 3),
            (Some(name), until + 1, 3),
        ] {
            let judged = judge(&root.certificate, &whole, host, now);
            assert_eq!(judged, verdict, "{host:?} at {now}");
        }
        let untrusted = State::Failed(Failure::Untrusted);
        // Without the one between, for one who trusts another, and for this machine.
        let state = run(&client, name, NOW, &own.certificate, &own.key);
        assert_eq!(state, untrusted);
        let other = believing(&authority().certificate);
        assert_eq!(run(&other, name, NOW, &whole, &own.key), untrusted);
        let system = Arc::new(ClientConfig::system().expect("the system"));
        assert_eq!(run(&system, name, NOW, &whole, &own.key), untrusted);
    }

    /// What it sends besides its own chain does not matter.
    #[test]
    fn a_server_may_send_too_much() {
        let root = authority();
        let request = Request {
            from: FROM,
            until: UNTIL,
            ..Request::default()
        };
        let own = issue(&request, Some(&root)).expect("a certificate");
        let client = believing(&root.certificate);
        let request = Request {
            kind: Kind::Authority,
            subject: "Another",
            ..Request::default()
        };
        let another = issue(&request, None).expect("an authority");
        let others = another.certificate.repeat(15);
        let chain = format!("{}{others}", own.certificate);
        let state = run(&client, "localhost", NOW, &chain, &own.key);
        assert_eq!(state, State::Connected);
    }

    fn judge(roots: &str, chain: &str, name: Option<&str>, now: u64) -> i32 {
        let anchors = der(roots);
        let chain = der(chain);
        let starts: Vec<_> = chain.iter().map(|one| one.as_ptr()).collect();
        let lengths: Vec<_> = chain.iter().map(Vec::len).collect();
        let name = name.map(|name| CString::new(name).expect("a name"));
        // SAFETY: the context points to anchors, there is a length for each of the certificates,
        // the name is null or ends with a NUL, and all of them outlive the call.
        unsafe {
            system::judge(
                ptr::from_ref(&anchors).cast(),
                starts.as_ptr(),
                lengths.as_ptr(),
                chain.len(),
                name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
                now.cast_signed(),
            )
        }
    }

    /// Three chains made alike, so what the second and the third are refused for is the
    /// intermediate: one is for mail, and one is signed with SHA-1.
    #[test]
    fn an_unfit_authority_does_not_vouch_for_servers() {
        let root = include_str!("chains/judged-root.crt");
        let judge = |chain| judge(root, chain, Some("chat.example.com"), NOW);
        assert_eq!(judge(include_str!("chains/judged-good.crt")), 0);
        for chain in [
            include_str!("chains/judged-mail.crt"),
            include_str!("chains/judged-weak.crt"),
        ] {
            // Untrusted or unfit, as the system sees it.
            assert!(matches!(judge(chain), 1 | 5));
        }
    }

    /// Certificates that hold for 20 years are too long for macOS.
    #[cfg(windows)]
    #[test]
    fn windows_finds_its_way() {
        let old = include_str!("chains/renewed-old.crt");
        let new = include_str!("chains/renewed-new.crt");
        let leaf = include_str!("chains/renewed-leaf.crt");
        let name = Some("chat.example.com");
        for roots in [[old, new].concat(), [new, old].concat()] {
            assert_eq!(judge(&roots, leaf, name, NOW), 0);
            // The old one among those the server sends.
            assert_eq!(judge(&roots, &[leaf, old].concat(), name, NOW), 0);
            assert_eq!(judge(&roots, leaf, None, NOW), 0);
            assert_eq!(judge(&roots, leaf, Some("example.com"), NOW), 2);
        }
        assert_eq!(judge(old, leaf, name, NOW), 3);
        assert_eq!(judge(new, "", name, NOW), -1);
    }
}

/// Needs the system's own authorities, and on Windows perhaps the network to fetch one, so CI asks
/// for it by name. The certificates are those that `letsencrypt.org` sent on 2026-12-22.
#[test]
#[ignore = "needs the system's authorities"]
fn the_system_trusts_a_public_server() {
    const CHAIN: &str = include_str!("chains/public.crt");
    let config = Arc::new(ClientConfig::system().expect("the system's trust"));
    let tls = Tls::client(&config, "letsencrypt.org", at(NOW)).expect("a client");
    let check = |tls: &Tls, name: &str| {
        let (name, chain) = (
            host_name(name).expect("a name"),
            terminated(CHAIN.as_bytes()),
        );
        let mut flags = 0;
        // SAFETY: as in `check`.
        let result = unsafe {
            ffi::duydas_tls_check(
                tls.raw.as_ptr(),
                config.config.0.as_ptr(),
                name.as_ptr(),
                chain.as_ptr(),
                chain.len(),
                &raw mut flags,
            )
        };
        (result, flags)
    };
    assert_eq!(check(&tls, "letsencrypt.org"), (0, 0));
    let tls = Tls::client(&config, "example.com", at(NOW)).expect("a client");
    assert_eq!(check(&tls, "example.com"), (REFUSED, 4));
}
