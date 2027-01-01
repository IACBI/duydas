use std::io::Read as _;
use std::net::{Ipv4Addr, TcpListener};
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

/// However late whoever drops it gets to run on after the wake.
#[test]
fn one_that_is_dropped_ends_whatever_wakes_it() {
    let (tell, told) = channel();
    let tell = Mutex::new(tell);
    let server = StandIn::new(move |_, _| {
        let tell = tell.lock().expect("no panic").clone();
        Reply::Talk(Box::new(move |talk| {
            let mut send = talk.sender();
            let is_over = Arc::new(Mutex::new(false));
            let its_end = Arc::clone(&is_over);
            // Wakes the tunnel's thread again and again, without a word from its other end.
            let thread = thread::spawn(move || {
                while !*its_end.lock().expect("no panic") {
                    send(b"more");
                    thread::sleep(Duration::from_millis(5));
                }
            });
            // Until it is closed.
            while talk.datagram().is_some() {}
            let _ = tell.send(());
            *is_over.lock().expect("no panic") = true;
            thread.join().expect("no panic");
        }))
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), b"more");
    // Dropping gets no further than to the wake.
    let state = Arc::clone(&way.line.state);
    let held = lock(&state);
    let line = way.line;
    let dropping = thread::spawn(move || drop(line));
    assert_eq!(told.recv_timeout(SOON), Ok(()), "it stays open");
    drop(held);
    dropping.join().expect("no panic");
}

/// The system says nothing if the network forgets a connection.
#[test]
fn one_that_is_silent_is_replaced() {
    let server = server(|before, talk| {
        talk.raw(&[before as u8]);
        talk.sleep();
    });
    let mut way = way(&server);
    way.open();
    let start = Instant::now();
    assert_eq!([way.next(), way.next()], [[0], [1]]);
    assert!(start.elapsed() >= PING_AFTER + ANSWER_WITHIN);
    way.end();
}

/// A part of a frame that waits here says nothing about the server, however often voice is sent.
#[test]
fn one_that_stops_within_a_frame_is_replaced() {
    let server = server(|before, talk| {
        talk.raw(&[before as u8]);
        talk.bytes(&[0x82]);
        talk.sleep();
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), [0]);
    let start = Instant::now();
    let next = loop {
        way.line.send(b"voice");
        if let Ok(datagram) = way.came.recv_timeout(Duration::from_millis(20)) {
            break datagram.data;
        }
        assert!(start.elapsed() < SOON, "it stays");
    };
    assert_eq!(next, [1]);
    way.end();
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
fn what_comes_wakes_the_voice_thread() {
    let server = server(|_, talk| {
        talk.raw(b"open");
        while let Some(data) = talk.datagram() {
            talk.raw(&data);
        }
    });
    let mut way = way(&server);
    way.open();
    assert_eq!(way.next(), b"open");
    // Whatever came before is used up.
    thread::park_timeout(Duration::ZERO);
    way.line.send(b"echo");
    let start = Instant::now();
    thread::park_timeout(SOON);
    assert!(start.elapsed() < SOON / 2);
    assert_eq!(way.next(), b"echo");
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

fn runner(
    address: Address,
    trust: Arc<ClientConfig>,
    interrupt: Interrupt,
    waiting: Receiver<Vec<u8>>,
) -> Runner {
    Runner {
        server: Server::new(address, trust, interrupt.clone()),
        ticket: Secret::default(),
        interrupt,
        state: Arc::default(),
        waiting,
        came: sync_channel(1).0,
        shared: shared(),
        voice: thread::current(),
    }
}

/// A server that asks without an end and takes little of the answers is left at once, and not only
/// when it takes nothing for a while.
#[test]
fn only_so_many_answers_wait_for_the_server() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let address: Address = format!("http://127.0.0.1:{port}").parse().expect("one");
    let trust = StandIn::new(|_, _| Reply::Nothing).trust();
    let interrupt = Interrupt::new();
    let mut wire = Wire::open(&address, &trust, &interrupt).expect("a connection");
    let (_queue, waiting) = sync_channel(1);
    let runner = runner(address, trust, interrupt, waiting);
    while wire.unsent() <= MOST_UNSENT {
        wire.send(&vec![0; 256 * 1024]);
    }
    let start = Instant::now();
    runner.carry(&mut wire);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn voice_is_dropped_while_the_line_is_stuck() {
    // The system takes the connection, and nobody listens to it.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let address: Address = format!("http://127.0.0.1:{port}").parse().expect("one");
    let trust = StandIn::new(|_, _| Reply::Nothing).trust();
    let interrupt = Interrupt::new();
    let mut wire = Wire::open(&address, &trust, &interrupt).expect("a connection");
    let most = 20_000;
    let (queue, waiting) = sync_channel(most);
    for _ in 0..most {
        queue.try_send(vec![0; 1000]).expect("room");
    }
    drop(queue);
    let runner = runner(address, trust, interrupt, waiting);
    runner.carry(&mut wire);
    // The first went out, and the rest is gone, except for one more datagram and the close.
    let (mut peer, _) = listener.accept().expect("a connection");
    peer.set_read_timeout(Some(SOON)).expect("a timeout");
    peer.read_exact(&mut [0; 1000]).expect("a datagram");
    let unsent = wire.unsent();
    assert!(unsent < UNSENT + 1100, "{unsent}");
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
