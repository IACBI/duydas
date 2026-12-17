use super::*;

/// A small deterministic generator for loss and changes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn chance(&mut self, p: f64) -> bool {
        (self.next() % 1_000_000) as f64 / 1_000_000.0 < p
    }
}

/// Two sessions and the network between them: a delay each way, random loss, and a record of
/// what went.
struct Pair {
    client: Dtls,
    server: Dtls,
    now: u64,
    delay: u64,
    loss: f64,
    rng: Rng,
    /// Datagrams on their way: when they arrive, whether to the server, the bytes.
    flight: Vec<(u64, bool, Vec<u8>)>,
    /// What each end sent: when, whether from the client, the bytes.
    sent: Vec<(u64, bool, Vec<u8>)>,
}

fn certificate() -> Arc<Certificate> {
    Arc::new(Certificate::generate().expect("a certificate"))
}

impl Pair {
    fn new() -> Self {
        let (ours, theirs) = (certificate(), certificate());
        Self::with(
            ours.clone(),
            theirs.fingerprint(),
            theirs,
            ours.fingerprint(),
        )
    }

    /// The client with `client`, expecting `server_print`; the server with `server`,
    /// expecting `client_print`.
    fn with(
        client: Arc<Certificate>,
        server_print: [u8; FINGERPRINT],
        server: Arc<Certificate>,
        client_print: [u8; FINGERPRINT],
    ) -> Self {
        Self {
            client: Dtls::new(Role::Client, client, &server_print, 0).expect("a client"),
            server: Dtls::new(Role::Server, server, &client_print, 0).expect("a server"),
            now: 0,
            delay: 20,
            loss: 0.0,
            rng: Rng(0x9E37_79B9_7F4A_7C15),
            flight: Vec::new(),
            sent: Vec::new(),
        }
    }

    fn collect(&mut self) {
        for from_client in [true, false] {
            loop {
                let datagram = if from_client {
                    self.client.poll_transmit()
                } else {
                    self.server.poll_transmit()
                };
                let Some(datagram) = datagram else {
                    break;
                };
                assert!(datagram.len() <= MTU, "{} bytes", datagram.len());
                assert_whole_records(&datagram);
                self.sent.push((self.now, from_client, datagram.clone()));
                if !self.rng.chance(self.loss) {
                    self.flight
                        .push((self.now + self.delay, from_client, datagram));
                }
            }
        }
    }

    /// Runs until `until`, waking each side when it asks and delivering what arrives.
    fn run(&mut self, until: u64) {
        for _ in 0..100_000 {
            self.collect();
            let next = [
                self.client.deadline(),
                self.server.deadline(),
                self.flight.iter().map(|(at, ..)| *at).min(),
            ]
            .into_iter()
            .flatten()
            .min();
            let Some(next) = next.filter(|next| *next <= until) else {
                self.now = until;
                return;
            };
            self.now = self.now.max(next);
            let now = self.now;
            let (due, later): (Vec<_>, Vec<_>) =
                self.flight.drain(..).partition(|(at, ..)| *at <= now);
            self.flight = later;
            for (_, to_server, datagram) in due {
                if to_server {
                    self.server.receive(now, &datagram);
                } else {
                    self.client.receive(now, &datagram);
                }
            }
            self.client.handle_timeout(now);
            self.server.handle_timeout(now);
        }
        panic!("the sessions never settled");
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex digits"))
        .collect()
}

/// The exporter's output for one master secret and pair of randoms, as an implementation of
/// RFC 5246 §5's PRF apart from Mbed TLS gives it (one that gives the PRF test vector with
/// "test label" circulated for TLS 1.2): what a peer on another library computes.
#[test]
fn the_exporter_is_rfc_5705s_with_the_dtls_srtp_label() {
    init().expect("the library");
    let master: Vec<u8> = (0..48).collect();
    let client_random: Vec<u8> = (100..132).collect();
    let server_random: Vec<u8> = (200..232).collect();
    let mut out = [0; KeyingMaterial::LENGTH];
    // SAFETY: the master secret is 48 readable bytes, each random 32, and out is writable for
    // the length given.
    let status = unsafe {
        ffi::duydas_dtls_srtp_exporter(
            master.as_ptr(),
            client_random.as_ptr(),
            server_random.as_ptr(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(
        out.to_vec(),
        hex(
            "105dc06ac8aadfff02e28eb5dfbf7f7f0e72f907a6828d441cf25749c90b9d55\
             25d0237f0e7d8b3353287a1b1676bf21cda33c6c103305ffeca472a1"
        )
    );
}

/// A datagram is whole DTLS records: each a 13-byte header, whose last two bytes give the length
/// of what follows, and nothing after the last.
fn assert_whole_records(datagram: &[u8]) {
    let mut at = 0;
    while at < datagram.len() {
        assert!(at + 13 <= datagram.len(), "a header cut short at {at}");
        assert!(
            (20..=23).contains(&datagram[at]),
            "content type {}",
            datagram[at]
        );
        assert_eq!(datagram[at + 1..at + 3], [0xFE, 0xFD], "DTLS 1.2");
        at += 13 + usize::from(u16::from_be_bytes([datagram[at + 11], datagram[at + 12]]));
    }
    assert_eq!(at, datagram.len());
}

/// The random a ClientHello or ServerHello carries, if `datagram` begins with one: after the
/// record's header (13 bytes), the handshake's (12) and the version (2).
fn hello_random(datagram: &[u8], kind: u8) -> Option<[u8; 32]> {
    (datagram.len() >= 59 && datagram[0] == 22 && datagram[13] == kind)
        .then(|| datagram[27..59].try_into().expect("32 bytes"))
}

#[test]
fn the_exporter_takes_the_randoms_of_the_hellos() {
    let mut pair = Pair::new();
    pair.run(1_000);
    let client_hello = pair
        .sent
        .iter()
        .find_map(|(_, from_client, datagram)| {
            from_client.then(|| hello_random(datagram, 1)).flatten()
        })
        .expect("a ClientHello");
    let server_hello = pair
        .sent
        .iter()
        .find_map(|(_, from_client, datagram)| {
            (!from_client).then(|| hello_random(datagram, 2)).flatten()
        })
        .expect("a ServerHello");
    assert_ne!(client_hello, server_hello);
    for session in [&pair.client, &pair.server] {
        let (mut client, mut server) = ([0; 32], [0; 32]);
        // SAFETY: the session is alive, and each random is 32 writable bytes.
        unsafe {
            ffi::duydas_dtls_randoms(
                session.raw.as_ptr(),
                client.as_mut_ptr(),
                server.as_mut_ptr(),
            );
        }
        assert_eq!(client, client_hello);
        assert_eq!(server, server_hello);
    }
}

#[test]
fn certificates_are_new_each_time_and_say_nothing() {
    let (a, b) = (certificate(), certificate());
    assert_ne!(a.fingerprint(), b.fingerprint());
    assert_ne!(a.der(), b.der());
    for certificate in [&a, &b] {
        let der = certificate.der();
        // A DER SEQUENCE, of a few hundred bytes: a P-256 key and its signature.
        assert_eq!(der[0], 0x30);
        assert!((250..600).contains(&der.len()), "{} bytes", der.len());
        // The only name in it is "WebRTC", as issuer and subject.
        let text = String::from_utf8_lossy(der);
        assert_eq!(text.matches("WebRTC").count(), 2);
        // Version 3, then a serial number of 16 bytes, positive and with its top bit after the
        // sign's set: 127 random bits.
        let version = [0xA0, 3, 2, 1, 2, 2, 16];
        let at = der
            .windows(version.len())
            .position(|window| window == version)
            .expect("version 3 and a 16-byte serial number")
            + version.len();
        assert_eq!(der[at] & 0xC0, 0x40, "{:#04x}", der[at]);
    }
}

#[test]
fn both_ends_connect_and_agree_on_the_keys() {
    let mut pair = Pair::new();
    assert_eq!(pair.client.state(), State::Handshaking);
    assert_eq!(pair.server.state(), State::Handshaking);
    // The client has said hello; the server waits for one as long as a client would say it.
    assert_eq!(pair.server.deadline(), Some(123_000));
    assert_eq!(pair.client.deadline(), Some(1_000));
    assert!(matches!(
        pair.client.keying_material(),
        Err(Error::Other(_))
    ));
    pair.run(1_000);
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    // Two round trips of 40 ms: hello, then the client's keys and Finished.
    let last = pair.sent.iter().map(|(at, ..)| *at).max().expect("sent");
    assert_eq!(last, 60);
    assert_eq!(pair.client.deadline(), None);
    assert_eq!(pair.server.deadline(), None);
    let (client, server) = (
        pair.client.keying_material().expect("keys"),
        pair.server.keying_material().expect("keys"),
    );
    assert_eq!(client.bytes, server.bytes);
    assert_eq!(client.client_key().len(), 16);
    assert_eq!(client.client_salt().len(), 14);
    assert_ne!(client.client_key(), client.server_key());
    assert_ne!(client.client_salt(), client.server_salt());
    assert_eq!(
        [
            client.client_key(),
            client.server_key(),
            client.client_salt(),
            client.server_salt()
        ]
        .concat(),
        client.bytes
    );
    // Another handshake, with the same certificates, agrees on other keys.
    let mut again = Pair::with(
        pair.client._certificate.clone(),
        pair.server._certificate.fingerprint(),
        pair.server._certificate.clone(),
        pair.client._certificate.fingerprint(),
    );
    again.run(1_000);
    assert_ne!(
        again.client.keying_material().expect("keys").bytes,
        client.bytes
    );
}

#[test]
fn a_certificate_with_another_fingerprint_is_refused() {
    let (client, server, stranger) = (certificate(), certificate(), certificate());
    // The client expects another server.
    let mut pair = Pair::with(
        client.clone(),
        stranger.fingerprint(),
        server.clone(),
        client.fingerprint(),
    );
    pair.run(5_000);
    assert_eq!(pair.client.state(), State::Failed(Failure::Fingerprint));
    assert_eq!(pair.server.state(), State::Failed(Failure::Alert));
    assert!(pair.client.keying_material().is_err());
    // Failed, neither waits for anything, nor sends anything more.
    assert_eq!(pair.client.deadline(), None);
    assert_eq!(pair.server.deadline(), None);
    let sent = pair.sent.len();
    pair.run(200_000);
    assert_eq!(pair.sent.len(), sent);
    // The server expects another client.
    let mut pair = Pair::with(
        client.clone(),
        server.fingerprint(),
        server,
        stranger.fingerprint(),
    );
    pair.run(5_000);
    assert_eq!(pair.server.state(), State::Failed(Failure::Fingerprint));
    assert_eq!(pair.client.state(), State::Failed(Failure::Alert));
    // One bit off is another fingerprint.
    let server = certificate();
    let mut print = server.fingerprint();
    print[31] ^= 1;
    let mut pair = Pair::with(client.clone(), print, server, client.fingerprint());
    pair.run(5_000);
    assert_eq!(pair.client.state(), State::Failed(Failure::Fingerprint));
}

#[test]
fn a_silent_peer_is_given_up_on_after_doubling_waits() {
    let client = certificate();
    let mut session =
        Dtls::new(Role::Client, client, &certificate().fingerprint(), 0).expect("a client");
    let mut sends = Vec::new();
    let mut now: u64 = 0;
    for _ in 0..100 {
        while session.poll_transmit().is_some() {
            sends.push(now);
        }
        let Some(deadline) = session.deadline() else {
            break;
        };
        session.handle_timeout(now.saturating_sub(500));
        session.receive(now.saturating_sub(500), &[22; 30]);
        assert!(
            session.poll_transmit().is_none(),
            "nothing at {now} ms less 500"
        );
        assert_eq!(session.deadline(), Some(deadline));
        now = deadline;
        session.handle_timeout(now);
    }
    // RFC 6347 §4.2.4.1: one second, doubled each time, up to 60 s. Times that go back change
    // nothing.
    assert_eq!(sends, [0, 1_000, 3_000, 7_000, 15_000, 31_000, 63_000]);
    assert_eq!(session.deadline(), None);
    assert_eq!(now, 123_000);
    assert_eq!(session.state(), State::Failed(Failure::Timeout));
    assert_eq!(session.poll_transmit(), None);
}

#[test]
fn lost_datagrams_are_sent_again() {
    for seed in 1..=30_u64 {
        let mut pair = Pair::new();
        pair.loss = 0.3;
        pair.rng = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
        pair.run(130_000);
        assert_eq!(pair.client.state(), State::Connected, "seed {seed}");
        assert_eq!(pair.server.state(), State::Connected, "seed {seed}");
        assert_eq!(
            pair.client.keying_material().expect("keys").bytes,
            pair.server.keying_material().expect("keys").bytes,
            "seed {seed}"
        );
    }
}

#[test]
fn the_servers_lost_finished_is_sent_again() {
    // The server's last flight, its Finished, is lost: the server is done, but the client
    // sends its own flight again after a second, and the server answers it with its last
    // flight again.
    let mut pair = Pair::new();
    let mut dropped = false;
    for _ in 0..2_000 {
        pair.collect();
        if !dropped && pair.server.state() == State::Connected {
            let before = pair.flight.len();
            pair.flight.retain(|(_, to_server, _)| *to_server);
            dropped = pair.flight.len() < before;
        }
        let now = pair.now + 1;
        pair.now = now;
        let (due, later): (Vec<_>, Vec<_>) = pair.flight.drain(..).partition(|(at, ..)| *at <= now);
        pair.flight = later;
        for (_, to_server, datagram) in due {
            if to_server {
                pair.server.receive(now, &datagram);
            } else {
                pair.client.receive(now, &datagram);
            }
        }
        pair.client.handle_timeout(now);
        pair.server.handle_timeout(now);
        if pair.client.state() == State::Connected {
            break;
        }
        // The client has its master secret by now, but no keys until it has the server's
        // Finished.
        if dropped {
            assert_eq!(pair.client.state(), State::Handshaking);
            assert!(pair.client.keying_material().is_err());
        }
    }
    assert!(dropped);
    // The server's Finished, twice: once lost, once again for the client's flight again.
    let finished = pair
        .sent
        .iter()
        .filter(|(_, from_client, _)| !from_client)
        .count();
    assert_eq!(
        finished, 3,
        "the server's hello flight and its Finished twice"
    );
    assert_eq!(pair.server.state(), State::Connected);
    assert_eq!(pair.client.state(), State::Connected);
    // The client waited for its one-second timer.
    assert!(pair.now > 1_000, "{} ms", pair.now);
    assert_eq!(
        pair.client.keying_material().expect("keys").bytes,
        pair.server.keying_material().expect("keys").bytes
    );
}

#[test]
fn datagrams_twice_or_out_of_order_change_nothing() {
    let mut pair = Pair::new();
    for _ in 0..200 {
        pair.collect();
        // Every datagram arrives twice, and each batch backwards.
        let mut batch = std::mem::take(&mut pair.flight);
        batch.reverse();
        let doubled: Vec<_> = batch.iter().chain(batch.iter()).cloned().collect();
        pair.now += 20;
        let now = pair.now;
        for (_, to_server, datagram) in doubled {
            if to_server {
                pair.server.receive(now, &datagram);
            } else {
                pair.client.receive(now, &datagram);
            }
        }
        pair.client.handle_timeout(now);
        pair.server.handle_timeout(now);
    }
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    assert_eq!(
        pair.client.keying_material().expect("keys").bytes,
        pair.server.keying_material().expect("keys").bytes
    );
}

#[test]
fn close_notify_closes_the_peer() {
    let mut pair = Pair::new();
    pair.run(1_000);
    pair.client.close(pair.now);
    assert_eq!(pair.client.state(), State::Closed);
    assert_eq!(pair.client.deadline(), None);
    pair.run(2_000);
    assert_eq!(pair.server.state(), State::Closed);
    // Closed, a session takes nothing more and sends nothing more.
    assert!(pair.client.keying_material().is_err());
    pair.server.close(pair.now);
    assert_eq!(pair.server.poll_transmit(), None);
}

#[test]
fn changed_datagrams_never_panic_nor_agree_on_wrong_keys() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut connected = 0;
    for round in 0..200 {
        let mut pair = Pair::new();
        pair.rng = Rng(round + 1);
        for _ in 0..300 {
            pair.collect();
            for (_, _, datagram) in &mut pair.flight {
                if rng.chance(0.3) && !datagram.is_empty() {
                    match rng.next() % 3 {
                        0 => {
                            let at = (rng.next() as usize) % datagram.len();
                            datagram[at] ^= 1 << (rng.next() % 8);
                        }
                        1 => datagram.truncate((rng.next() as usize) % datagram.len()),
                        _ => datagram.extend((0..rng.next() % 40).map(|i| i as u8)),
                    }
                }
            }
            let next = [pair.client.deadline(), pair.server.deadline()]
                .into_iter()
                .flatten()
                .chain(pair.flight.iter().map(|(at, ..)| *at))
                .min();
            let Some(next) = next else {
                break;
            };
            pair.now = pair.now.max(next);
            let now = pair.now;
            let (due, later): (Vec<_>, Vec<_>) =
                pair.flight.drain(..).partition(|(at, ..)| *at <= now);
            pair.flight = later;
            for (_, to_server, datagram) in due {
                if to_server {
                    pair.server.receive(now, &datagram);
                } else {
                    pair.client.receive(now, &datagram);
                }
            }
            pair.client.handle_timeout(now);
            pair.server.handle_timeout(now);
        }
        if pair.client.state() == State::Connected && pair.server.state() == State::Connected {
            assert_eq!(
                pair.client.keying_material().expect("keys").bytes,
                pair.server.keying_material().expect("keys").bytes,
                "round {round}"
            );
            connected += 1;
        }
    }
    // About half the rounds connect despite the changes: the check above is not vacuous.
    assert!(connected >= 50, "{connected} of 200 connected");
    // Garbage alone, of every length, also before the ClientHello: none of it is a reason to
    // fail, and the handshake goes on in its first round trips.
    let mut pair = Pair::new();
    for length in [0, 1, 13, 25, 100, MTU, 5_000] {
        let junk: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
        pair.server.receive(0, &junk);
        pair.client.receive(0, &junk);
        // Records' first bytes, but nothing after them that makes sense.
        let mut record = junk.clone();
        if let Some(first) = record.first_mut() {
            *first = 22;
        }
        pair.server.receive(0, &record);
        pair.client.receive(0, &record);
    }
    pair.run(1_000);
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    assert_eq!(pair.sent.len(), 4, "no retransmission was needed");
    // Connected, too, garbage changes nothing: records that are not the peer's are dropped.
    let keys = pair.client.keying_material().expect("keys").bytes;
    for length in [0, 1, 13, 25, 100, MTU, 5_000] {
        for first in [20, 21, 22, 23, 47] {
            let mut junk: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            if let Some(byte) = junk.first_mut() {
                *byte = first;
            }
            pair.server.receive(pair.now, &junk);
            pair.client.receive(pair.now, &junk);
        }
    }
    pair.run(2_000);
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    assert_eq!(pair.client.keying_material().expect("keys").bytes, keys);
    assert_eq!(pair.server.keying_material().expect("keys").bytes, keys);
}

/// What a certificate and a handshake cost, both ends together, with no network delay.
/// `cargo test -p duydas-sys --release --lib crypto::dtls -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a test"]
fn cost() {
    let measure = |name: &str, runs: usize, run: &mut dyn FnMut()| {
        let mut times: Vec<_> = (0..runs)
            .map(|_| {
                let start = std::time::Instant::now();
                run();
                start.elapsed()
            })
            .collect();
        times.sort();
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        eprintln!("{name}: median {:?}, p99 {:?}", at(0.5), at(0.99));
    };
    measure("a certificate", 200, &mut || {
        certificate();
    });
    let (client, server) = (certificate(), certificate());
    measure("a handshake, both ends", 200, &mut || {
        let mut client =
            Dtls::new(Role::Client, client.clone(), &server.fingerprint(), 0).expect("a client");
        let mut server =
            Dtls::new(Role::Server, server.clone(), &client_print(&client), 0).expect("a server");
        loop {
            let mut moved = false;
            while let Some(datagram) = client.poll_transmit() {
                server.receive(0, &datagram);
                moved = true;
            }
            while let Some(datagram) = server.poll_transmit() {
                client.receive(0, &datagram);
                moved = true;
            }
            if !moved {
                break;
            }
        }
        assert_eq!(client.state(), State::Connected);
        assert_eq!(server.state(), State::Connected);
    });
}

fn client_print(session: &Dtls) -> [u8; FINGERPRINT] {
    session._certificate.fingerprint()
}

/// A ClientHello from `certificate`'s client, as it goes on the wire.
fn client_hello(certificate: Arc<Certificate>) -> Vec<u8> {
    let mut client = Dtls::new(Role::Client, certificate, &[0; FINGERPRINT], 0).expect("a client");
    client.poll_transmit().expect("a hello")
}

#[test]
fn a_hello_the_server_cannot_take_does_not_end_it() {
    let mut pair = Pair::new();
    let mut hello = client_hello(certificate());
    // DTLS 1.0's version: the library answers with a fatal alert, which the server drops.
    hello[25..27].copy_from_slice(&[0xFE, 0xFF]);
    pair.server.receive(0, &hello);
    // And one cut short inside its own fragment.
    let mut short = client_hello(certificate());
    short.truncate(60);
    pair.server.receive(0, &short);
    assert_eq!(pair.server.poll_transmit(), None);
    assert_eq!(pair.server.state(), State::Handshaking);
    pair.run(1_000);
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    assert_eq!(pair.sent.len(), 4, "no retransmission was needed");
}

#[test]
fn an_answer_handed_in_late_is_still_read() {
    let (ours, theirs) = (certificate(), certificate());
    let mut client =
        Dtls::new(Role::Client, ours.clone(), &theirs.fingerprint(), 0).expect("a client");
    let mut server = Dtls::new(Role::Server, theirs, &ours.fingerprint(), 0).expect("a server");
    let hello = client.poll_transmit().expect("a hello");
    server.receive(0, &hello);
    let mut answer = Vec::new();
    while let Some(datagram) = server.poll_transmit() {
        answer.push(datagram);
    }
    // The client's timers run out, unanswered, to the last: the answer comes at that
    // deadline, before the timeout is handled, and is read rather than given up on.
    let mut now = 0;
    for _ in 0..100 {
        let Some(deadline) = client.deadline() else {
            break;
        };
        if deadline == 123_000 {
            now = deadline;
            break;
        }
        client.handle_timeout(deadline);
        while client.poll_transmit().is_some() {}
    }
    assert_eq!(now, 123_000);
    for datagram in &answer {
        client.receive(now, datagram);
    }
    let flight: Vec<_> = std::iter::from_fn(|| client.poll_transmit()).collect();
    assert_eq!(
        flight.first().map(|datagram| datagram[13]),
        Some(11),
        "a Certificate"
    );
    client.handle_timeout(now);
    assert_eq!(client.state(), State::Handshaking);
    for datagram in &flight {
        server.receive(now, datagram);
    }
    while let Some(datagram) = server.poll_transmit() {
        client.receive(now, &datagram);
    }
    assert_eq!(client.state(), State::Connected);
    assert_eq!(server.state(), State::Connected);
}

#[test]
fn a_server_never_greeted_gives_up() {
    let (ours, theirs) = (certificate(), certificate());
    let mut server = Dtls::new(Role::Server, ours, &theirs.fingerprint(), 0).expect("a server");
    assert_eq!(server.deadline(), Some(123_000));
    // Garbage on the way does not move it.
    server.receive(60_000, &[22; 40]);
    server.receive(60_000, &client_hello(theirs)[..50]);
    assert_eq!(server.deadline(), Some(123_000));
    server.handle_timeout(122_999);
    assert_eq!(server.state(), State::Handshaking);
    server.handle_timeout(123_000);
    assert_eq!(server.state(), State::Failed(Failure::Timeout));
    assert_eq!(server.deadline(), None);
    assert_eq!(server.poll_transmit(), None);
}

#[test]
fn sessions_on_many_threads_share_certificates() {
    let (client, server) = (certificate(), certificate());
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (client, server) = (client.clone(), server.clone());
            std::thread::spawn(move || {
                for _ in 0..5 {
                    let mut pair = Pair::with(
                        client.clone(),
                        server.fingerprint(),
                        server.clone(),
                        client.fingerprint(),
                    );
                    pair.run(1_000);
                    assert_eq!(pair.client.state(), State::Connected);
                    assert_eq!(
                        pair.client.keying_material().expect("keys").bytes,
                        pair.server.keying_material().expect("keys").bytes
                    );
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("the thread finished");
    }
}

#[test]
fn an_answer_handed_in_late_times_its_own_flight_from_then() {
    let (ours, theirs) = (certificate(), certificate());
    let mut client =
        Dtls::new(Role::Client, ours.clone(), &theirs.fingerprint(), 0).expect("a client");
    let mut server = Dtls::new(Role::Server, theirs, &ours.fingerprint(), 0).expect("a server");
    server.receive(0, &client.poll_transmit().expect("a hello"));
    // The answer is handed in at 2.5 s, a second and a half after the first deadline.
    assert_eq!(client.deadline(), Some(1_000));
    while let Some(datagram) = server.poll_transmit() {
        client.receive(2_500, &datagram);
    }
    let flight: Vec<_> = std::iter::from_fn(|| client.poll_transmit()).collect();
    assert_eq!(
        flight.first().map(|datagram| datagram[13]),
        Some(11),
        "a Certificate"
    );
    // The new flight waits its full second from when it went, and goes once.
    assert_eq!(client.deadline(), Some(3_500));
    client.handle_timeout(2_500);
    assert_eq!(client.poll_transmit(), None);
}
