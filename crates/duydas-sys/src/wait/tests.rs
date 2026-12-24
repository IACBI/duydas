use super::*;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener};
use std::thread;
use std::time::Instant;

const LONG: Duration = Duration::from_secs(20);

fn pair() -> (Waiter, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let address = listener.local_addr().expect("an address");
    let socket = TcpStream::connect(address).expect("a connection");
    let (peer, _) = listener.accept().expect("a client");
    (Waiter::new(socket).expect("a waiter"), peer)
}

fn read(waiter: &Waiter, buffer: &mut [u8]) -> Option<usize> {
    match waiter.socket().read(buffer) {
        Ok(read) => Some(read),
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(error) => panic!("{error}"),
    }
}

/// Reads, and waits as often as needed. Says how often it waited.
fn next(waiter: &mut Waiter, buffer: &mut [u8]) -> (usize, usize) {
    let start = Instant::now();
    let mut waits = 0;
    loop {
        if let Some(read) = read(waiter, buffer) {
            return (read, waits);
        }
        assert!(start.elapsed() < LONG, "nothing came");
        waiter.wait(false, Some(LONG)).expect("a wait");
        waits += 1;
    }
}

/// Nothing ends a wait before its time.
fn sleeps(waiter: &mut Waiter) {
    // The first one may be for the room to write.
    waiter
        .wait(false, Some(Duration::from_millis(20)))
        .expect("a wait");
    let start = Instant::now();
    waiter
        .wait(false, Some(Duration::from_millis(200)))
        .expect("a wait");
    // Windows counts in ticks of up to 16 ms, and the one under way counts as a whole one.
    assert!(
        start.elapsed() >= Duration::from_millis(150),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn what_comes_and_the_end_are_noticed() {
    let (mut waiter, mut peer) = pair();
    let writer = thread::spawn(move || {
        for _ in 0..3 {
            thread::sleep(Duration::from_millis(30));
            peer.write_all(b"hello").expect("sent");
        }
        thread::sleep(Duration::from_millis(30));
        peer.shutdown(Shutdown::Write).expect("the end");
        peer
    });
    let mut buffer = [0; 2];
    let (mut all, mut waits) = (Vec::new(), 0);
    loop {
        let (read, waited) = next(&mut waiter, &mut buffer);
        waits += waited;
        all.extend_from_slice(&buffer[..read]);
        if read == 0 {
            break;
        }
    }
    assert_eq!(all, b"hellohellohello");
    // It slept, and did not ask all the time.
    assert!(waits < 20, "{waits} waits");
    drop(writer.join().expect("no panic"));
}

#[test]
fn a_connection_with_nothing_to_say_is_not_ready() {
    let (mut waiter, _peer) = pair();
    sleeps(&mut waiter);
}

#[test]
fn room_to_write_is_noticed() {
    let (mut waiter, mut peer) = pair();
    let piece = vec![7; 1 << 20];
    let mut sent = 0;
    while let Ok(written) = waiter.socket().write(&piece) {
        sent += written;
    }
    let reader = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        let mut left = sent;
        let mut buffer = vec![0; 1 << 20];
        while left > 0 {
            // What is written once there is room may be among it.
            left = left.saturating_sub(peer.read(&mut buffer).expect("more"));
        }
        peer
    });
    let start = Instant::now();
    loop {
        match waiter.socket().write(b"more") {
            Ok(_) => break,
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        }
        assert!(start.elapsed() < LONG, "no room");
        waiter.wait(true, Some(LONG)).expect("a wait");
    }
    assert!(start.elapsed() < Duration::from_secs(10));
    drop(reader.join().expect("no panic"));
}

#[test]
fn a_wake_ends_a_wait() {
    let (mut waiter, peer) = pair();
    let waker = waiter.waker();
    // Also one that comes before the wait.
    waker.wake().expect("a wake");
    let start = Instant::now();
    waiter.wait(false, Some(LONG)).expect("a wait");
    assert!(start.elapsed() < Duration::from_secs(10));
    // One wake is for one wait.
    sleeps(&mut waiter);

    let other = waker.clone();
    let ringer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        other.wake().expect("a wake");
    });
    let start = Instant::now();
    waiter.wait(false, None).expect("a wait");
    assert!(start.elapsed() < Duration::from_secs(10));
    ringer.join().expect("no panic");
    // What it woke may be gone.
    drop((waiter, peer));
    let _ = waker.wake();
}
