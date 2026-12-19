//! What waiting on many sockets costs (ADR 0057): with this many idle connections (10 000, or the
//! first argument), how long an echo over one more takes, and a wake from another thread.
//!
//! Each connection is two sockets of this process: on Linux and macOS, raise `ulimit -n` to
//! more than twice as many.

#![allow(clippy::print_stdout, reason = "a command-line example")]

use std::error::Error;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use duydas_sys::poll::{Events, Interest, Poller};

const ROUNDS: usize = 20_000;

fn main() -> Result<(), Box<dyn Error>> {
    let idle = match std::env::args().nth(1) {
        Some(count) => count.parse()?,
        None => 10_000,
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let poller = Poller::new()?;

    let connect = || -> std::io::Result<(TcpStream, TcpStream)> {
        let near = TcpStream::connect(listener.local_addr()?)?;
        let (far, _) = listener.accept()?;
        for socket in [&near, &far] {
            socket.set_nodelay(true)?;
        }
        far.set_nonblocking(true)?;
        Ok((near, far))
    };
    let pairs = (0..idle)
        .map(|_| connect())
        .collect::<Result<Vec<_>, _>>()?;
    let start = Instant::now();
    for (key, (_, far)) in pairs.iter().enumerate() {
        poller.add(far, key, Interest::READ)?;
    }
    let each = start.elapsed() / idle.max(1) as u32;
    println!("{idle} idle connections, added in {each:?} each");

    let (mut near, mut far) = connect()?;
    poller.add(&far, idle, Interest::READ)?;
    let client = thread::spawn(move || -> std::io::Result<Vec<Duration>> {
        let mut times = Vec::with_capacity(ROUNDS);
        for _ in 0..ROUNDS {
            let start = Instant::now();
            near.write_all(&[1; 64])?;
            near.read_exact(&mut [0; 64])?;
            times.push(start.elapsed());
        }
        Ok(times)
    });
    let mut events = Events::with_capacity(1024);
    let (mut waits, mut spurious) = (0, 0);
    let mut buffer = [0; 64];
    let mut echoed = 0;
    while echoed < ROUNDS * 64 {
        poller.wait(&mut events, Some(Duration::from_secs(5)))?;
        waits += 1;
        for event in events.iter() {
            assert_eq!(event.key, idle, "an idle connection woke");
            match far.read(&mut buffer) {
                Ok(0) => return Err("the client left".into()),
                Ok(count) => {
                    far.write_all(&buffer[..count])?;
                    echoed += count;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => spurious += 1,
                Err(error) => return Err(error.into()),
            }
        }
    }
    let times = client.join().map_err(|_| "the client panicked")??;
    report("echo", times);
    println!("  {waits} waits for {ROUNDS} echoes, {spurious} with nothing to read");

    // The client is gone: its end would be reported by every wait.
    drop(far);

    let (woken, times) = mpsc::channel();
    let (next, go) = mpsc::channel();
    thread::scope(|scope| -> Result<(), Box<dyn Error>> {
        let poller = &poller;
        scope.spawn(move || {
            for () in go {
                // Until the other thread waits.
                thread::sleep(Duration::from_micros(200));
                let _ = woken.send(Instant::now());
                let _ = poller.wake();
            }
        });
        let mut took = Vec::new();
        for _ in 0..1_000 {
            next.send(())?;
            // A wait may return early.
            let (sent, now) = loop {
                poller.wait(&mut events, None)?;
                let now = Instant::now();
                if let Ok(sent) = times.try_recv() {
                    break (sent, now);
                }
            };
            took.push(now.duration_since(sent));
        }
        drop(next);
        report("wake", took);
        Ok(())
    })?;

    // Closed with something unread, a connection is reset, and leaves no port waiting.
    for (near, far) in pairs {
        (&near).write_all(&[0])?;
        while far.peek(&mut [0]).is_err() {
            thread::yield_now();
        }
        drop(far);
    }
    Ok(())
}

fn report(what: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    println!("{what}: p50 {:?}, p99 {:?}", at(50), at(99));
}
