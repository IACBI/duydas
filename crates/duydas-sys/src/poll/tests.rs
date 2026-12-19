use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{Event, Events, Interest, Poller, millis};

const LONG: Duration = Duration::from_secs(10);
/// Long enough for an event that should not come to have come.
const SHORT: Duration = Duration::from_millis(60);

fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let near = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
    let (far, _) = listener.accept().expect("accept");
    for socket in [&near, &far] {
        socket.set_nonblocking(true).expect("non-blocking");
        socket.set_nodelay(true).expect("no delay");
    }
    (near, far)
}

/// Everything reported until `enough` says so.
fn until(poller: &Poller, enough: impl Fn(&[Event]) -> bool) -> Vec<Event> {
    let mut events = Events::with_capacity(16);
    let mut found = Vec::new();
    let start = Instant::now();
    while !enough(&found) {
        assert!(start.elapsed() < LONG, "only {found:?}");
        poller.wait(&mut events, Some(LONG)).expect("wait");
        found.extend(events.iter());
    }
    found
}

/// What is reported now, after letting go of what was found before the last change.
fn settled(poller: &Poller) -> Vec<Event> {
    let mut events = Events::with_capacity(16);
    for _ in 0..3 {
        poller.wait(&mut events, Some(SHORT)).expect("wait");
    }
    events.iter().collect()
}

/// Nothing ends a wait, not even for nothing.
fn sleeps(poller: &Poller) {
    let start = Instant::now();
    let mut events = Events::with_capacity(16);
    poller.wait(&mut events, Some(SHORT)).expect("wait");
    assert!(start.elapsed() > SHORT / 2, "{:?}", start.elapsed());
}

fn fill(mut socket: &TcpStream) {
    let start = Instant::now();
    let mut full: Option<Instant> = None;
    // Loopback moves what was written on, and makes room again for a while.
    loop {
        assert!(start.elapsed() < LONG, "never full");
        match socket.write(&[0; 65_536]) {
            Ok(1..) => full = None,
            Ok(0) => panic!("wrote nothing"),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::WouldBlock);
                if full.get_or_insert_with(Instant::now).elapsed() > SHORT {
                    return;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn drain(mut socket: &TcpStream) {
    let mut buffer = [0; 65_536];
    let start = Instant::now();
    let mut last = Instant::now();
    loop {
        assert!(start.elapsed() < LONG, "never empty");
        match socket.read(&mut buffer) {
            Ok(count) => {
                assert_ne!(count, 0);
                last = Instant::now();
            }
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::WouldBlock);
                if last.elapsed() > SHORT {
                    return;
                }
            }
        }
    }
}

#[test]
fn a_socket_is_readable_for_as_long_as_it_has_something() {
    let poller = Poller::new().expect("poller");
    let (mut near, far) = pair();
    poller.add(&far, 7, Interest::READ).expect("add");
    assert_eq!(settled(&poller), []);

    near.write_all(b"hello").expect("write");
    let readable = Event {
        key: 7,
        readable: true,
        writable: false,
    };
    assert_eq!(until(&poller, |found| !found.is_empty()), [readable]);
    // Not read, it is still readable.
    assert_eq!(settled(&poller), [readable]);
    drain(&far);
    assert_eq!(settled(&poller), []);
    near.write_all(b"again").expect("write");
    assert_eq!(until(&poller, |found| !found.is_empty()), [readable]);
}

#[test]
fn a_socket_is_writable_while_it_has_room() {
    let poller = Poller::new().expect("poller");
    let (near, far) = pair();
    poller.add(&near, 1, Interest::WRITE).expect("add");
    let writable = Event {
        key: 1,
        readable: false,
        writable: true,
    };
    assert_eq!(settled(&poller), [writable]);
    fill(&near);
    assert_eq!(settled(&poller), []);
    drain(&far);
    assert_eq!(settled(&poller), [writable]);
}

#[test]
fn what_is_waited_for_can_change() {
    let poller = Poller::new().expect("poller");
    let (near, mut far) = pair();
    far.write_all(b"hello").expect("write");
    let ready = |found: &[Event]| {
        (
            found.iter().any(|event| event.readable),
            found.iter().any(|event| event.writable),
        )
    };
    poller.add(&near, 3, Interest::NONE).expect("add");
    assert_eq!(settled(&poller), []);
    for (interest, expected) in [
        (Interest::READ, (true, false)),
        (Interest::WRITE, (false, true)),
        (Interest::BOTH, (true, true)),
        (Interest::NONE, (false, false)),
        (Interest::BOTH, (true, true)),
        (Interest::READ, (true, false)),
    ] {
        poller.modify(&near, 3, interest).expect("modify");
        let found = settled(&poller);
        assert_eq!(ready(&found), expected, "{interest:?}: {found:?}");
        assert!(found.iter().all(|event| event.key == 3), "{found:?}");
    }
}

#[test]
fn a_removed_or_closed_socket_is_not_reported() {
    let poller = Poller::new().expect("poller");
    let (near, mut far) = pair();
    let (closed, mut other) = pair();
    poller.add(&near, 1, Interest::BOTH).expect("add");
    poller.add(&closed, 2, Interest::BOTH).expect("add");
    until(&poller, |found| {
        [1, 2]
            .iter()
            .all(|key| found.iter().any(|event| event.key == *key))
    });
    poller.remove(&near).expect("remove");
    drop(closed);
    far.write_all(b"hello").expect("write");
    // Its peer may have reset it already.
    let _ = other.write_all(b"hello");
    assert_eq!(settled(&poller), []);
}

#[test]
fn a_listener_is_readable_when_a_connection_waits() {
    let poller = Poller::new().expect("poller");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("non-blocking");
    poller.add(&listener, 5, Interest::READ).expect("add");
    assert_eq!(settled(&poller), []);
    let _near = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
    let found = until(&poller, |found| !found.is_empty());
    assert!(found[0].key == 5 && found[0].readable, "{found:?}");
    listener.accept().expect("accept");
    assert_eq!(settled(&poller), []);
}

#[test]
fn a_udp_socket_is_readable_when_a_datagram_waits() {
    let poller = Poller::new().expect("poller");
    let near = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let far = UdpSocket::bind("127.0.0.1:0").expect("bind");
    near.set_nonblocking(true).expect("non-blocking");
    poller.add(&near, 5, Interest::READ).expect("add");
    far.send_to(b"hello", near.local_addr().expect("address"))
        .expect("send");
    let found = until(&poller, |found| !found.is_empty());
    assert!(found[0].key == 5 && found[0].readable, "{found:?}");
    near.recv_from(&mut [0; 16]).expect("receive");
    assert_eq!(settled(&poller), []);
}

#[test]
fn the_end_of_what_the_peer_sends_is_readable() {
    let poller = Poller::new().expect("poller");
    let (mut near, far) = pair();
    poller.add(&near, 1, Interest::READ).expect("add");
    far.shutdown(Shutdown::Write).expect("shut down");
    let found = until(&poller, |found| !found.is_empty());
    assert!(found[0].readable, "{found:?}");
    assert_eq!(near.read(&mut [0; 16]).expect("read"), 0);
    // It stays so, until who reads stops asking.
    assert!(settled(&poller)[0].readable);
    poller.modify(&near, 1, Interest::WRITE).expect("modify");
    let found = settled(&poller);
    assert!(found.iter().all(|event| !event.readable), "{found:?}");
    poller.modify(&near, 1, Interest::NONE).expect("modify");
    assert_eq!(settled(&poller), []);
}

#[test]
fn a_peer_that_stopped_sending_does_not_wake_who_only_writes() {
    let poller = Poller::new().expect("poller");
    let (near, far) = pair();
    fill(&near);
    poller.add(&near, 1, Interest::WRITE).expect("add");
    far.shutdown(Shutdown::Write).expect("shut down");
    // What tells so may make room too, as on macOS.
    fill(&near);
    assert_eq!(settled(&poller), []);
    sleeps(&poller);
}

#[test]
fn a_connection_that_was_reset_is_reported_to_who_reads_and_who_writes() {
    for interest in [Interest::READ, Interest::WRITE] {
        let poller = Poller::new().expect("poller");
        let (near, far) = pair();
        fill(&near);
        poller.add(&near, 1, interest).expect("add");
        assert_eq!(settled(&poller), []);
        // Closed with data it did not read, it resets the connection.
        drop(far);
        until(&poller, |found| {
            found.iter().any(|event| event.readable && event.writable)
        });
        let result = if interest.readable {
            (&near).read(&mut [0; 16])
        } else {
            (&near).write(&[0; 16])
        };
        assert_ne!(
            result.expect_err("reset").kind(),
            ErrorKind::WouldBlock,
            "{interest:?}"
        );
    }
}

#[test]
fn a_socket_that_waits_for_nothing_wakes_nobody_until_it_waits_again() {
    for reset in [false, true] {
        let poller = Poller::new().expect("poller");
        let (near, far) = pair();
        if reset {
            fill(&near);
        }
        poller.add(&near, 1, Interest::NONE).expect("add");
        if reset {
            drop(far);
        } else {
            far.shutdown(Shutdown::Write).expect("shut down");
        }
        sleeps(&poller);
        // As a loop does that sets it after every event.
        for _ in 0..3 {
            poller.modify(&near, 1, Interest::NONE).expect("modify");
            sleeps(&poller);
        }
        poller.modify(&near, 1, Interest::READ).expect("modify");
        assert!(until(&poller, |found| !found.is_empty())[0].readable);
        poller.modify(&near, 1, Interest::NONE).expect("modify");
        assert_eq!(settled(&poller), []);
        sleeps(&poller);
    }
}

#[test]
fn a_refused_datagram_is_told_once_and_the_socket_goes_on() {
    let poller = Poller::new().expect("poller");
    let near = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let far = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let address = far.local_addr().expect("address");
    near.connect(address).expect("connect");
    near.set_nonblocking(true).expect("non-blocking");
    poller.add(&near, 1, Interest::READ).expect("add");
    drop(far);
    near.send(b"hello").expect("send");
    assert!(until(&poller, |found| !found.is_empty())[0].readable);
    let error = near.recv(&mut [0; 16]).expect_err("refused");
    assert_ne!(error.kind(), ErrorKind::WouldBlock);
    assert_eq!(settled(&poller), []);
    sleeps(&poller);

    let far = UdpSocket::bind(address).expect("bind again");
    far.send_to(b"hello", near.local_addr().expect("address"))
        .expect("send");
    assert!(until(&poller, |found| !found.is_empty())[0].readable);
    assert_eq!(near.recv(&mut [0; 16]).expect("receive"), 5);
}

#[test]
fn more_sockets_than_there_is_room_for_come_in_turn() {
    let poller = Poller::new().expect("poller");
    let pairs: Vec<_> = (0..40).map(|_| pair()).collect();
    for (key, (near, far)) in pairs.iter().enumerate() {
        poller.add(far, key, Interest::READ).expect("add");
        let mut near = near;
        near.write_all(b"x").expect("write");
    }
    let mut events = Events::with_capacity(4);
    let mut seen = [false; 40];
    let start = Instant::now();
    while seen.contains(&false) {
        assert!(start.elapsed() < LONG, "{seen:?}");
        poller.wait(&mut events, Some(LONG)).expect("wait");
        assert!(events.iter().count() <= 4);
        for event in events.iter() {
            seen[event.key] = true;
        }
    }
}

#[test]
fn a_wait_forgets_what_the_one_before_found() {
    let poller = Poller::new().expect("poller");
    let pairs = [pair(), pair()];
    for (key, (near, far)) in pairs.iter().enumerate() {
        poller.add(far, key, Interest::READ).expect("add");
        let mut near = near;
        near.write_all(b"x").expect("write");
    }
    let mut events = Events::with_capacity(4);
    let start = Instant::now();
    while events.iter().count() < 2 {
        assert!(start.elapsed() < LONG, "{events:?}");
        poller.wait(&mut events, Some(LONG)).expect("wait");
    }
    // The last one first: what is found then is shorter, and begins otherwise.
    for (key, (_, far)) in pairs.iter().enumerate().rev() {
        drain(far);
        for _ in 0..3 {
            poller.wait(&mut events, Some(SHORT)).expect("wait");
        }
        assert!(events.iter().all(|event| event.key < key), "{events:?}");
    }
}

/// Windows reports it apart from the call's own failure. Elsewhere a socket may have two pollers.
#[cfg(windows)]
#[test]
fn a_registration_that_fails_is_told() {
    let (near, _far) = pair();
    let pollers = [(); 2].map(|()| Poller::new().expect("poller"));
    pollers[0].add(&near, 1, Interest::READ).expect("add");
    pollers[1]
        .add(&near, 1, Interest::READ)
        .expect_err("it has a poller");
}

#[test]
fn a_wait_ends_on_time_and_not_before() {
    let poller = Poller::new().expect("poller");
    let mut events = Events::with_capacity(4);
    for timeout in [Duration::ZERO, Duration::from_micros(1500), SHORT] {
        let start = Instant::now();
        poller.wait(&mut events, Some(timeout)).expect("wait");
        let took = start.elapsed();
        assert!(events.is_empty());
        // Windows counts in ticks of its clock, and may end one early.
        assert!(took + Duration::from_millis(16) > timeout, "{took:?}");
        assert!(took < timeout + Duration::from_secs(2), "{took:?}");
    }
}

#[test]
fn a_timeout_is_rounded_up_and_cut() {
    for (timeout, expected) in [
        (Duration::ZERO, 0),
        (Duration::from_nanos(1), 1),
        (Duration::from_millis(1), 1),
        (Duration::from_micros(1500), 2),
        (Duration::MAX, i32::MAX),
    ] {
        assert_eq!(millis(Some(timeout)), Some(expected));
    }
    assert_eq!(millis(None), None);
}

#[test]
fn a_wake_ends_the_wait_under_way_or_the_next_one() {
    let poller = Poller::new().expect("poller");
    let mut events = Events::with_capacity(4);
    for _ in 0..100 {
        poller.wake().expect("wake");
    }
    let start = Instant::now();
    poller.wait(&mut events, Some(LONG)).expect("wait");
    assert!(events.is_empty() && start.elapsed() < LONG / 2);
    // They were one.
    sleeps(&poller);

    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(SHORT);
            poller.wake().expect("wake");
        });
        let start = Instant::now();
        poller.wait(&mut events, Some(LONG)).expect("wait");
        assert!(events.is_empty() && start.elapsed() < LONG / 2);
    });
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(SHORT);
            poller.wake().expect("wake");
        });
        // For as long as it takes.
        poller.wait(&mut events, None).expect("wait");
    });
}

#[test]
fn no_wake_is_lost() {
    let poller = Arc::new(Poller::new().expect("poller"));
    let sent = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (poller, sent) = (Arc::clone(&poller), Arc::clone(&sent));
            thread::spawn(move || {
                for _ in 0..5_000 {
                    sent.fetch_add(1, Ordering::Relaxed);
                    poller.wake().expect("wake");
                }
            })
        })
        .collect();
    let mut events = Events::with_capacity(4);
    let start = Instant::now();
    // Were the last wake lost, the wait would last its whole time.
    while sent.load(Ordering::Relaxed) < 20_000 {
        poller.wait(&mut events, Some(LONG)).expect("wait");
    }
    assert!(start.elapsed() < LONG);
    for thread in threads {
        thread.join().expect("join");
    }
}

#[test]
fn the_key_of_wakes_is_refused() {
    let poller = Poller::new().expect("poller");
    let (near, _far) = pair();
    for result in [
        poller.add(&near, usize::MAX, Interest::READ),
        poller.modify(&near, usize::MAX, Interest::READ),
    ] {
        assert_eq!(result.expect_err("refused").kind(), ErrorKind::InvalidInput);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn diagnostic_half_close() {
    for shut in [false, true] {
        for refill in [false, true] {
            let poller = Poller::new().expect("poller");
            let (near, far) = pair();
            fill(&near);
            poller.add(&near, 1, Interest::WRITE).expect("add");
            if shut {
                far.shutdown(Shutdown::Write).expect("shut down");
            }
            if refill {
                fill(&near);
            }
            eprintln!("DIAG shut {shut} refill {refill}");
            let start = Instant::now();
            for _ in 0..8 {
                let mut events = Events::with_capacity(2);
                poller.wait(&mut events, Some(SHORT)).expect("wait");
                let waited = start.elapsed();
                let raw = format!("{:?}", events.buffer);
                let wrote = (&near).write(&[0; 65_536]).map_err(|error| error.kind());
                let small = (&near).write(&[0; 1]).map_err(|error| error.kind());
                eprintln!(
                    "DIAG {waited:?} {} raw {} wrote {wrote:?} then {small:?} error {:?}",
                    events.found.len(),
                    raw.replace('\n', " "),
                    near.take_error()
                );
            }
        }
    }
    panic!("a diagnostic");
}
