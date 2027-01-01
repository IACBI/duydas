use super::*;
use crate::stand_in::{Reply, StandIn, nobody, written};
use duydas_net::tls::ServerConfig;
use duydas_sys::crypto::issue::{Request, issue};
use std::net::{Ipv4Addr, TcpListener};

fn open(server: &StandIn, address: &str) -> Result<Wire, ConnectError> {
    let interrupt = Interrupt::new();
    Wire::open(
        &address.parse().expect("an address"),
        &server.trust(),
        &interrupt,
    )
}

#[test]
fn addresses_are_tried_in_turns() {
    let four = |last| SocketAddr::from(([192, 0, 2, last], 443));
    let six = |last| SocketAddr::from(([0x2001, 0xdb8, 0, 0, 0, 0, 0, last], 443));
    assert_eq!(
        in_turns(vec![six(1), six(2), six(3), four(1), four(2)]),
        [six(1), four(1), six(2), four(2), six(3)]
    );
    assert_eq!(
        in_turns(vec![four(1), four(2), six(1)]),
        [four(1), six(1), four(2)]
    );
    assert_eq!(in_turns(Vec::new()), []);
}

#[test]
fn only_the_right_server_is_talked_to() {
    let server = StandIn::with(true, |_, _| Reply::Last(b"hello".to_vec()));
    let mut wire = open(&server, &server.address().to_string()).expect("a connection");
    wire.send(b"GET / HTTP/1.1\r\n\r\n");
    while !wire.has_ended() {
        assert_eq!(wire.read(None), Ok(true));
    }
    assert_eq!(wire.input(), b"hello");
    assert!(wire.said_so());

    // The certificate is for `localhost`.
    let named = open(&server, &format!("127.0.0.1:{}", server.port));
    assert!(
        matches!(named, Err(ConnectError::Tls(Failure::WrongName))),
        "{named:?}"
    );
    let other = StandIn::with(true, |_, _| Reply::Nothing);
    let interrupt = Interrupt::new();
    let untrusted = Wire::open(&server.address(), &other.trust(), &interrupt);
    assert!(
        matches!(untrusted, Err(ConnectError::Tls(Failure::Untrusted))),
        "{untrusted:?}"
    );
    // Nobody says anything secret to a server that does not speak TLS.
    let plain = StandIn::new(|_, _| Reply::Nothing);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a client");
        let _ = socket.write_all(&written(400, "text/html", "", b"speak HTTP"));
        let _ = socket.read(&mut [0; 4096]);
    });
    let spoken = open(&plain, &format!("https://localhost:{port}"));
    assert!(matches!(spoken, Err(ConnectError::Tls(_))), "{spoken:?}");
}

#[test]
fn a_server_that_is_not_there_is_told() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let gone = open(&server, &format!("http://127.0.0.1:{}", nobody().port()));
    assert!(matches!(gone, Err(ConnectError::Network(_))), "{gone:?}");
    // RFC 6761 keeps this name for things that do not exist.
    let unknown = open(&server, "https://duydas.invalid");
    assert!(matches!(unknown, Err(ConnectError::Name(_))), "{unknown:?}");
}

#[test]
fn a_stop_ends_every_wait() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let interrupt = Interrupt::new();
    let mut wire =
        Wire::open(&server.address(), &server.trust(), &interrupt).expect("a connection");
    let other = interrupt.clone();
    let start = Instant::now();
    let stopper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        other.stop();
    });
    assert_eq!(wire.read(None), Err(Broken::Stopped));
    assert!(start.elapsed() < Duration::from_secs(5));
    stopper.join().expect("no panic");
    // It stays that way.
    assert_eq!(wire.read(None), Err(Broken::Stopped));
    let again = Wire::open(&server.address(), &server.trust(), &interrupt);
    assert!(matches!(again, Err(ConnectError::Stopped)), "{again:?}");
}

#[test]
fn a_wait_has_an_end() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let mut wire = open(&server, &server.address().to_string()).expect("a connection");
    let start = Instant::now();
    let until = start + Duration::from_millis(100);
    assert_eq!(wire.read(Some(until)), Ok(false));
    assert!(Instant::now() >= until);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_server_that_takes_nothing_is_given_up() {
    // One that is silent, and one that has much to say itself.
    for talks in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let server = StandIn::new(|_, _| Reply::Nothing);
        let mut wire = open(&server, &format!("http://localhost:{port}")).expect("a connection");
        let (mut client, _) = listener.accept().expect("the client");
        let over = Arc::new(AtomicBool::new(false));
        let is_over = Arc::clone(&over);
        let talk = thread::spawn(move || {
            while talks && !is_over.load(Ordering::Acquire) {
                let _ = client.write_all(b"more");
                thread::sleep(Duration::from_millis(1));
            }
            client
        });
        let start = Instant::now();
        let end = loop {
            // In pieces: Windows takes any one of them whole, as long as there is room for its
            // first byte. And again and again: it makes more room when it likes.
            while wire.unsent() == 0 {
                wire.send(&vec![0; 256 * 1024]);
            }
            match wire.read(Some(Instant::now() + Duration::from_millis(50))) {
                Ok(true) => wire.consume(wire.input().len()),
                Ok(false) if start.elapsed() < Duration::from_secs(30) => {}
                end => break end,
            }
        };
        assert_eq!(end, Err(Broken::Stuck));
        assert!(start.elapsed() >= STUCK_AFTER / 2);
        over.store(true, Ordering::Release);
        talk.join().expect("no panic");
    }
}

#[test]
fn a_nudge_ends_one_wait() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let mut wire = Wire::open(&server.address(), &server.trust(), &Interrupt::new()).expect("one");
    let far = Instant::now() + Duration::from_secs(20);
    // Before the wait and during it.
    for wait in [0, 50] {
        let nudge = wire.nudge();
        let thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(wait));
            nudge.wake();
        });
        assert_eq!(wire.read(Some(far)), Ok(false));
        assert!(Instant::now() < far);
        thread.join().expect("no panic");
    }
    let soon = Instant::now() + Duration::from_millis(50);
    assert_eq!(wire.read(Some(soon)), Ok(false));
    assert!(Instant::now() >= soon);
    // One for a connection that is gone does nothing.
    let nudge = wire.nudge();
    drop(wire);
    nudge.wake();
}

#[test]
fn a_stop_reaches_everyone_who_waits() {
    let server = StandIn::new(|_, _| Reply::Nothing);
    let interrupt = Interrupt::new();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let mut wire =
                Wire::open(&server.address(), &server.trust(), &interrupt).expect("a connection");
            thread::spawn(move || wire.read(None))
        })
        .collect();
    // One that is gone is none of them.
    drop(Wire::open(&server.address(), &server.trust(), &interrupt));
    assert_eq!(interrupt.waiting().wakers.len(), 4);
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    interrupt.stop();
    for thread in threads {
        assert_eq!(thread.join().expect("no panic"), Err(Broken::Stopped));
    }
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(interrupt.waiting().wakers.is_empty());
}

#[test]
fn a_server_that_never_pauses_does_not_get_past_the_time() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let sender = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a client");
        // A record that TLS 1.3 passes over, without end.
        let flood = [0x14, 3, 3, 0, 1, 1].repeat(4096);
        while socket.write_all(&flood).is_ok() {}
    });
    let server = StandIn::with(true, |_, _| Reply::Nothing);
    let address = format!("https://localhost:{port}").parse();
    let start = Instant::now();
    let endless = Wire::open_within(
        &address.expect("an address"),
        &server.trust(),
        &Interrupt::new(),
        Duration::from_secs(2),
    );
    assert!(
        matches!(endless, Err(ConnectError::TimedOut)),
        "{endless:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(15));
    sender.join().expect("no panic");
}

#[test]
fn a_password_does_not_leave_the_machine_without_tls() {
    let here = SocketAddr::from(([127, 0, 0, 1], 80));
    let six = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 80));
    let elsewhere = SocketAddr::from(([192, 0, 2, 1], 80));
    let left = only_here(vec![elsewhere, six, here]).expect("two");
    assert_eq!(left, [six, here]);
    let none = only_here(vec![elsewhere]);
    assert!(matches!(none, Err(ConnectError::NotHere)), "{none:?}");
    let server = StandIn::new(|_, _| Reply::Nothing);
    let address = Address::insecure("192.0.2.1", 80);
    let refused = Wire::open(&address, &server.trust(), &Interrupt::new());
    assert!(matches!(refused, Err(ConnectError::NotHere)), "{refused:?}");
}

#[test]
fn an_address_that_leads_nowhere_costs_little() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let good = listener.local_addr().expect("an address");
    // For documentation only (RFC 5737): nobody is there, and most often nobody says so.
    let silent = SocketAddr::from(([192, 0, 2, 1], 443));
    let start = Instant::now();
    let socket = race(
        vec![silent, good],
        &Interrupt::new(),
        start + CONNECT_WITHIN,
    );
    assert_eq!(
        socket
            .expect("a connection")
            .peer_addr()
            .expect("an address"),
        good
    );
    assert!(start.elapsed() < Duration::from_secs(5));

    // One that says no is not waited for. Windows itself takes two seconds to hear it.
    if cfg!(not(windows)) {
        let mut addresses: Vec<_> = (0..9).map(|_| nobody()).collect();
        addresses.push(good);
        let start = Instant::now();
        race(addresses, &Interrupt::new(), start + CONNECT_WITHIN).expect("a connection");
        assert!(start.elapsed() < NEXT_AFTER * 4, "{:?}", start.elapsed());
    }
    let interrupt = Interrupt::new();
    interrupt.stop();
    let stopped = race(vec![silent], &interrupt, start + CONNECT_WITHIN);
    assert!(matches!(stopped, Err(ConnectError::Stopped)), "{stopped:?}");
}

#[test]
fn a_server_that_takes_its_time_gets_all() {
    const ALL: usize = 32 << 20;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let taker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("the client");
        let mut buffer = vec![0; 1 << 20];
        let mut left = ALL;
        // For longer than it may take nothing, all in all.
        while left > 0 {
            thread::sleep(Duration::from_millis(40));
            left -= socket.read(&mut buffer).expect("more");
        }
        socket.write_all(b"thanks").expect("sent");
        let _ = socket.read(&mut buffer);
    });
    let server = StandIn::new(|_, _| Reply::Nothing);
    let mut wire = open(&server, &format!("http://127.0.0.1:{port}")).expect("a connection");
    for _ in 0..32 {
        wire.send(&vec![0; ALL / 32]);
    }
    // It must be woken once there is room, and not only look again when the time is over.
    if wire.stuck.is_some() {
        wire.stuck = Some(Instant::now() + Duration::from_secs(60));
    }
    let until = Instant::now() + Duration::from_secs(30);
    assert_eq!(wire.read(Some(until)), Ok(true));
    assert_eq!(wire.input(), b"thanks");
    drop(wire);
    taker.join().expect("no panic");
}

/// A server that always leaves a little of what waits for it would have all that it took stay here.
#[test]
fn what_was_sent_does_not_stay() {
    // The system takes the connection, and nobody reads.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let server = StandIn::new(|_, _| Reply::Nothing);
    let mut wire = open(&server, &format!("http://127.0.0.1:{port}")).expect("a connection");
    let content: Vec<u8> = (0..100).collect();
    for (gone, left) in [(0, 100), (49, 100), (50, 50), (99, 1)] {
        // The system may still find room for a little after it had none.
        let is_full = (0..100).any(|_| {
            (wire.out, wire.gone, wire.stuck) = (Vec::new(), 0, None);
            while wire.stuck.is_none() {
                wire.send(&vec![0; 256 * 1024]);
            }
            (wire.out, wire.gone) = (content.clone(), gone);
            wire.flush();
            wire.unsent() == 100 - gone
        });
        assert!(is_full, "the system always takes more");
        assert_eq!(wire.out.len(), left);
        assert_eq!(wire.out[wire.gone..], content[gone..]);
    }
}

#[test]
fn the_server_is_told_of_the_end() {
    let own = issue(&Request::default(), None).expect("a certificate");
    let config = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
    let config = Arc::new(config.expect("they fit"));
    let trust = Arc::new(ClientConfig::new(own.certificate.as_bytes()).expect("an authority"));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a client");
        let mut stream =
            Stream::server(&config, Instant::now(), CONNECT_WITHIN).expect("a session");
        let mut buffer = [0; 4096];
        loop {
            let read = socket.read(&mut buffer).unwrap_or(0);
            let mut out = Vec::new();
            stream.receive(&buffer[..read], &mut out);
            let _ = socket.write_all(&out);
            if read == 0 || stream.has_ended() {
                return stream.has_ended();
            }
        }
    });
    let address = format!("https://localhost:{port}").parse();
    let address = address.expect("an address");
    drop(Wire::open(&address, &trust, &Interrupt::new()).expect("a connection"));
    assert!(peer.join().expect("no panic"));
}

#[test]
fn records_are_followed_however_they_come() {
    let mut all = Vec::new();
    let mut ends = Vec::new();
    for length in [1usize, 0, 300, 16_401] {
        all.extend([0x17, 3, 3]);
        all.extend(u16::try_from(length).expect("it fits").to_be_bytes());
        all.resize(all.len() + length, 0xff);
        ends.push(all.len());
    }
    for piece in [1, 2, 5, 7, 1024] {
        let mut records = Records::default();
        assert!(records.are_whole());
        let mut passed = 0;
        for part in all.chunks(piece) {
            records.pass(part);
            passed += part.len();
            assert_eq!(records.are_whole(), ends.contains(&passed), "{passed}");
        }
    }
}
