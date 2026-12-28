use std::sync::mpsc::{RecvTimeoutError, channel};

use super::*;
use crate::stand_in::{Asked, Reply, StandIn, Talk, refuse};
use crate::voice::tests::shared;

const SOON: Duration = Duration::from_secs(10);

/// A server that has this conversation with each tunnel, by how many there were before it.
fn server(talk: impl Fn(usize, &mut Talk<'_>) + Send + Sync + 'static) -> StandIn {
    let talk = Arc::new(talk);
    StandIn::with(true, move |before, _: &Asked| {
        let talk = Arc::clone(&talk);
        Reply::Talk(Box::new(move |it| talk(before, it)))
    })
}

/// A tunnel to it, with what comes and how much of that was dropped.
struct Way {
    line: Line,
    came: Receiver<Datagram>,
    queue: SyncSender<Datagram>,
    shared: Arc<Shared>,
}

fn way(server: &StandIn) -> Way {
    let line = Line::new(Tunnel {
        address: server.address(),
        trust: server.trust(),
        ticket: Secret::new("duydas_v_1".to_owned()),
    });
    let (queue, came) = sync_channel(4);
    Way {
        line,
        came,
        queue,
        shared: shared(),
    }
}

impl Way {
    fn open(&mut self) {
        let (queue, shared) = (self.queue.clone(), Arc::clone(&self.shared));
        self.line.open(queue, shared, thread::current());
    }

    fn next(&self) -> Vec<u8> {
        let datagram = self.came.recv_timeout(SOON).expect("a datagram");
        assert_eq!((datagram.local, datagram.from), (HERE, TUNNEL_SERVER));
        datagram.data
    }

    /// Drops the tunnel, and waits until its thread has ended.
    fn end(self) {
        let Self {
            line, came, queue, ..
        } = self;
        drop((line, queue));
        let start = Instant::now();
        while came.recv_timeout(SOON) != Err(RecvTimeoutError::Disconnected) {
            assert!(start.elapsed() < SOON);
        }
    }
}

impl PartialEq for Datagram {
    fn eq(&self, other: &Self) -> bool {
        (self.local, self.from, &self.data) == (other.local, other.from, &other.data)
    }
}

impl std::fmt::Debug for Datagram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Datagram({:?})", self.data)
    }
}

#[test]
fn datagrams_go_both_ways_and_none_is_lost_at_either_end() {
    let (tell, told) = channel();
    let server = server(move |_, talk| {
        while let Some(data) = talk.datagram() {
            if data == b"echo" {
                talk.raw(&data);
            }
            let _ = tell.send(Some(data));
        }
        let _ = tell.send(None);
    });
    let mut way = way(&server);
    // It waits until the tunnel is opened, and connected.
    way.line.send(b"first");
    assert!(!way.line.is_opened());
    way.open();
    assert!(way.line.is_opened());
    way.line.send(b"echo");
    assert_eq!(way.next(), b"echo");
    assert_eq!(server.lines(), [(0, "GET /v1/voice".to_owned())]);
    let ticket = server.asked.lock().expect("no panic")[0]
        .token()
        .map(str::to_owned);
    assert_eq!(ticket.as_deref(), Some("duydas_v_1"));
    // What was said last arrives too, and then it ends in good order.
    way.line.send(b"goodbye");
    way.end();
    let mut all = Vec::new();
    while let Some(data) = told.recv_timeout(SOON).expect("the end") {
        all.push(data);
    }
    assert_eq!(all, [&b"first"[..], b"echo", b"goodbye"]);
}

#[test]
fn one_that_breaks_is_opened_again_without_what_is_too_late() {
    let (tell, told) = channel();
    let (go_on, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let server = server(move |before, talk| {
        if before == 0 {
            talk.raw(b"open");
            assert_eq!(talk.datagram().as_deref(), Some(&b"end"[..]));
            return;
        }
        // Not before the test sent something while there was no connection.
        talk.raw(b"again");
        let _ = wait.lock().expect("no panic").recv();
        while let Some(data) = talk.datagram() {
            let _ = tell.send(data);
        }
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), b"open");
    way.line.send(b"end");
    let start = Instant::now();
    while lock(&way.line.state).nudge.is_some() {
        assert!(start.elapsed() < SOON);
        thread::yield_now();
    }
    way.line.send(b"late");
    assert_eq!(way.next(), b"again");
    assert!(start.elapsed() >= AGAIN, "it leaves the server some time");
    way.line.send(b"now");
    go_on.send(()).expect("sent");
    assert_eq!(told.recv_timeout(SOON).expect("a datagram"), b"now");
    let tokens = server.asked.lock().expect("no panic");
    assert!(
        tokens
            .iter()
            .all(|asked| asked.token() == Some("duydas_v_1"))
    );
    drop(tokens);
    way.end();
}

#[test]
fn a_ticket_that_is_no_good_is_not_shown_again() {
    let server = StandIn::new(|_, _| refuse(401, ErrorCode::UNAUTHORIZED, None));
    let mut way = way(&server);
    way.open();
    // The thread has ended, though the tunnel is still there.
    let Way {
        line, came, queue, ..
    } = way;
    drop(queue);
    let ended = came.recv_timeout(SOON);
    assert_eq!(ended, Err(RecvTimeoutError::Disconnected));
    line.send(b"nobody hears this");
    assert_eq!(server.lines().len(), 1);
}

#[test]
fn a_server_that_wants_time_gets_it() {
    let server = StandIn::new(|before, _| match before {
        0 => refuse(429, ErrorCode::RATE_LIMITED, Some(1500)),
        _ => Reply::Talk(Box::new(|talk| {
            talk.raw(b"open");
            talk.sleep();
        })),
    });
    let mut way = way(&server);
    let start = Instant::now();
    way.open();
    assert_eq!(way.next(), b"open");
    assert!(start.elapsed() >= Duration::from_millis(1500));
    way.end();
}

/// Whether it is still connecting, or waits to do so again.
#[test]
fn one_that_is_not_open_ends_at_once() {
    let silent = StandIn::new(|_, _| Reply::Nothing);
    let down = StandIn::new(|_, _| Reply::Last(Vec::new()));
    for server in [silent, down] {
        let mut way = way(&server);
        way.open();
        let start = Instant::now();
        while server.lines().is_empty() {
            assert!(start.elapsed() < SOON);
            thread::yield_now();
        }
        thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        way.end();
        assert!(start.elapsed() < AGAIN / 2, "{:?}", start.elapsed());
    }
    // Nor does one that was never opened ask anybody.
    let server = StandIn::new(|_, _| Reply::Nothing);
    way(&server).end();
    assert_eq!(server.lines(), []);
}

#[test]
fn voice_is_dropped_while_the_line_is_stuck() {
    let (go_on, wait) = channel::<()>();
    let (tell, told) = channel();
    let wait = Mutex::new(wait);
    let server = server(move |_, talk| {
        talk.raw(b"open");
        // Takes nothing.
        let _ = wait.lock().expect("no panic").recv();
        while let Some(data) = talk.datagram() {
            let _ = tell.send(data);
        }
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), b"open");
    // What the server's system takes for it differs, so this is far more than that.
    let most = 16_000u32;
    for number in 0..most {
        let mut data = vec![0; 1000];
        data[..4].copy_from_slice(&number.to_be_bytes());
        way.line.send(&data);
        if number % 32 == 0 {
            thread::sleep(Duration::from_micros(200));
        }
    }
    go_on.send(()).expect("sent");
    // The first that is sent once there is room arrives.
    let mut came = Vec::new();
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < SOON, "nothing gets through any more");
        way.line.send(b"now");
        match told.recv_timeout(Duration::from_millis(20)) {
            Ok(data) if data == b"now" => break,
            Ok(data) => came.push(data),
            Err(_) => {}
        }
    }
    assert!(came.len() < most as usize, "all of it was kept");
    assert!(came.is_sorted(), "they are in order");
    way.end();
}

/// The voice thread may be behind, or gone.
#[test]
fn what_does_not_fit_the_queue_is_counted() {
    let server = server(|_, talk| {
        for number in 0..6 {
            talk.raw(&[number]);
        }
        talk.sleep();
    });
    let mut way = way(&server);
    way.open();
    let start = Instant::now();
    while way.shared.dropped.load(Ordering::Relaxed) < 2 {
        assert!(start.elapsed() < SOON);
        thread::yield_now();
    }
    assert_eq!([(); 4].map(|()| way.next()), [[0], [1], [2], [3]]);
    way.end();
}

/// Neither a text nor a datagram that is too long is one, and only the second ends the tunnel.
#[test]
fn what_is_no_datagram_is_not_handed_over() {
    let server = server(|before, talk| {
        if before == 0 {
            talk.text("hello");
            talk.raw(b"one");
            talk.raw(&[0; LONGEST + 1]);
        } else {
            talk.raw(b"two");
        }
        talk.sleep();
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), b"one");
    assert_eq!(way.next(), b"two");
    way.end();
}
