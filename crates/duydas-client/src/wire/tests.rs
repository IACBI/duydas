use super::*;
use crate::stand_in::{Reply, StandIn, nobody, written};
use std::net::{Ipv4Addr, TcpListener};

fn open(server: &StandIn, address: &str) -> Result<Wire, ConnectError> {
    let interrupt = Interrupt::new().expect("a poller");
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
    let interrupt = Interrupt::new().expect("a poller");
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
    let interrupt = Interrupt::new().expect("a poller");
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
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let server = StandIn::new(|_, _| Reply::Nothing);
    let mut wire = open(&server, &format!("http://localhost:{port}")).expect("a connection");
    let (_silent, _) = listener.accept().expect("the client");
    // In pieces: Windows takes any one of them whole, as long as there is room for its first byte.
    for _ in 0..64 {
        wire.send(&vec![0; 1 << 20]);
    }
    let start = Instant::now();
    let until = start + Duration::from_secs(30);
    assert_eq!(wire.read(Some(until)), Err(Broken::Stuck));
    assert!(start.elapsed() < Duration::from_secs(15));
}
