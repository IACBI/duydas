use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::mpsc::RecvTimeoutError;
use std::thread::{self, JoinHandle};

use super::*;

/// Longer than anything here takes, even on a busy machine.
const LONG: Duration = Duration::from_secs(20);

/// What a test hears of the service.
#[derive(Debug)]
enum Said {
    Connected(Id),
    Closed(Id, Closed),
    Room(Id),
    /// Everything was sent, except for so many bytes.
    Sent(usize),
    /// Whether as many bytes fit.
    Fits(bool),
    /// A message came for a connection that is not there.
    Missing(Id),
}

#[derive(Debug, Default)]
struct Talk {
    /// Bytes still to be streamed, the last one the end of the line.
    stream: usize,
    /// It is closed neither when the peer stops sending nor when the server stops.
    hold: bool,
    /// It goes on later after every call, whether it used anything or not.
    lazy: bool,
}

/// Obeys lines of text.
struct Lines {
    said: Sender<Said>,
    /// Messages for no connection.
    counted: usize,
    /// Calls with input.
    inputs: usize,
}

impl Lines {
    fn stream(talk: &mut Talk, link: &mut Link<'_>) {
        while talk.stream > 0 {
            let mut piece = vec![b'x'; talk.stream.min(10_000)];
            if piece.len() == talk.stream {
                piece[talk.stream - 1] = b'\n';
            }
            if link.send(&piece).is_err() {
                return;
            }
            talk.stream -= piece.len();
        }
    }
}

impl Service for Lines {
    type Connection = Talk;
    type Message = (Option<Id>, String);

    fn connected(&mut self, link: &mut Link<'_>, _peer: SocketAddr) -> Option<Talk> {
        let _ = self.said.send(Said::Connected(link.id()));
        Some(Talk::default())
    }

    fn input(&mut self, talk: &mut Talk, link: &mut Link<'_>, input: &[u8]) -> usize {
        self.inputs += 1;
        let mut used = 0;
        while let Some(end) = input[used..].iter().position(|byte| *byte == b'\n') {
            let line = std::str::from_utf8(&input[used..used + end]).expect("text");
            used += end + 1;
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let number = || rest.parse::<u64>().expect("a number");
            let at = |ms| Some(link.now() + Duration::from_millis(ms));
            match word {
                "echo" => link.send(format!("{rest}\n").as_bytes()).expect("room"),
                "tick" => link.set_timer(at(number())),
                "untick" => link.set_timer(None),
                "pause" => {
                    link.set_timer(at(number()));
                    link.pause();
                    return used;
                }
                "yield" => {
                    link.pause();
                    link.resume();
                    return used;
                }
                "stream" => {
                    talk.stream = number() as usize + 1;
                    Self::stream(talk, link);
                }
                "fit" => {
                    let fits = link.send(&vec![b'x'; number() as usize]).is_ok();
                    let _ = self.said.send(Said::Fits(fits));
                }
                "told" => {
                    link.send(&vec![b'x'; number() as usize]).expect("room");
                    link.tell_when_sent();
                }
                "flush" => {
                    link.send(b"now\n").expect("room");
                    let _ = self.said.send(Said::Sent(link.unsent()));
                    link.flush();
                    let _ = self.said.send(Said::Sent(link.unsent()));
                }
                "hold" => talk.hold = true,
                "lazy" => talk.lazy = true,
                "quit" => {
                    link.send(b"bye\n").expect("room");
                    link.close();
                    link.send(b"not sent").expect("ignored");
                    return used;
                }
                "abort" => {
                    link.abort();
                    return used;
                }
                _ => panic!("what is {line}?"),
            }
        }
        if talk.lazy {
            link.pause();
            link.resume();
        }
        used
    }

    fn ended(&mut self, talk: &mut Talk, link: &mut Link<'_>) {
        if !talk.hold {
            link.close();
        }
    }

    fn timer(&mut self, _talk: &mut Talk, link: &mut Link<'_>) {
        link.send(b"tick\n").expect("room");
        link.resume();
    }

    fn room(&mut self, talk: &mut Talk, link: &mut Link<'_>) {
        let _ = self.said.send(Said::Room(link.id()));
        Self::stream(talk, link);
    }

    fn sent(&mut self, _talk: &mut Talk, link: &mut Link<'_>) {
        let _ = self.said.send(Said::Sent(link.unsent()));
        link.send(b"sent\n").expect("room");
    }

    fn message(&mut self, connections: &mut Connections<'_, Talk>, message: Self::Message) {
        let (Some(id), text) = message else {
            self.counted += 1;
            return;
        };
        match connections.get(id) {
            Some((_, mut link)) => link.send(text.as_bytes()).expect("room"),
            None => self.said.send(Said::Missing(id)).expect("a test"),
        }
    }

    fn stopping(&mut self, talk: &mut Talk, link: &mut Link<'_>) {
        if !talk.hold {
            link.close();
        }
    }

    fn closed(&mut self, id: Id, _talk: Talk, why: Closed) {
        let _ = self.said.send(Said::Closed(id, why));
    }
}

fn server(options: Options) -> (Server<Lines>, SocketAddr, Receiver<Said>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a listener");
    let address = listener.local_addr().expect("its address");
    let (said, heard) = channel();
    let service = Lines {
        said,
        counted: 0,
        inputs: 0,
    };
    let server = Server::new(vec![listener], service, options).expect("a server");
    (server, address, heard)
}

fn connect(address: SocketAddr) -> Peer {
    let socket = TcpStream::connect(address).expect("a connection");
    socket.set_read_timeout(Some(LONG)).expect("a timeout");
    socket.set_write_timeout(Some(LONG)).expect("a timeout");
    Peer(BufReader::new(socket))
}

struct Running {
    address: SocketAddr,
    handle: Handle<(Option<Id>, String)>,
    said: Receiver<Said>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(options: Options) -> Self {
        let (server, address, said) = server(options);
        let handle = server.handle();
        let thread = thread::spawn(move || {
            server.run().expect("the server runs");
        });
        Self {
            address,
            handle,
            said,
            thread: Some(thread),
        }
    }

    fn connect(&self) -> Peer {
        connect(self.address)
    }

    fn connect_named(&self) -> (Peer, Id) {
        let peer = self.connect();
        match self.said() {
            Said::Connected(id) => (peer, id),
            other => panic!("{other:?}"),
        }
    }

    fn said(&self) -> Said {
        self.said.recv_timeout(LONG).expect("the service said it")
    }

    /// The next connection that closed, and why.
    fn closed(&self) -> (Id, Closed) {
        loop {
            if let Said::Closed(id, why) = self.said() {
                return (id, why);
            }
        }
    }

    fn stop(mut self) {
        self.handle.stop();
        let thread = self.thread.take().expect("once");
        thread.join().expect("it ended well");
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.handle.stop();
        if let Some(thread) = self.thread.take()
            && !thread::panicking()
        {
            thread.join().expect("it ended well");
        }
    }
}

struct Peer(BufReader<TcpStream>);

impl Peer {
    fn say(&mut self, text: &str) {
        self.0
            .get_mut()
            .write_all(text.as_bytes())
            .expect("written");
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).expect("a line");
        line.trim_end_matches('\n').to_owned()
    }

    fn rest(&mut self) -> Vec<u8> {
        let mut rest = Vec::new();
        self.0.read_to_end(&mut rest).expect("the end");
        rest
    }

    fn finish(&self) {
        self.0
            .get_ref()
            .shutdown(Shutdown::Write)
            .expect("shut down");
    }
}

fn small() -> Options {
    Options {
        unread: 1000,
        unsent: 100_000,
        ..Options::default()
    }
}

#[test]
fn connections_are_served_at_the_same_time() {
    let server = Running::start(Options::default());
    let (mut a, first) = server.connect_named();
    let (mut b, second) = server.connect_named();
    assert_ne!(first, second);
    a.say("echo one\necho t");
    b.say("echo two\n");
    assert_eq!(b.line(), "two");
    assert_eq!(a.line(), "one");
    // The rest of a message comes later, and in pieces.
    a.say("hr");
    b.say("echo four\n");
    assert_eq!(b.line(), "four");
    a.say("ee\n");
    assert_eq!(a.line(), "three");
    drop((a, b));
    server.stop();
}

#[test]
fn a_peer_that_is_done_gets_everything_still() {
    let server = Running::start(Options::default());
    let (mut peer, id) = server.connect_named();
    peer.say("stream 900000\n");
    peer.finish();
    let rest = peer.rest();
    assert_eq!(rest.len(), 900_001);
    let (closed, why) = server.closed();
    assert_eq!(closed, id);
    assert!(matches!(why, Closed::Finished), "{why:?}");
}

#[test]
fn what_was_sent_arrives_before_the_connection_closes() {
    let server = Running::start(Options::default());
    let (mut peer, _) = server.connect_named();
    // It goes on sending, which nobody reads: that must not cost it the end.
    let mut other = peer.0.get_ref().try_clone().expect("a clone");
    peer.say("stream 900000\nquit\n");
    let flood = thread::spawn(move || {
        for _ in 0..100 {
            if other.write_all(&[b'y'; 10_000]).is_err() {
                return;
            }
        }
        let _ = other.shutdown(Shutdown::Write);
    });
    let rest = peer.rest();
    assert_eq!(rest.len(), 900_005);
    assert!(rest.ends_with(b"\nbye\n"));
    flood.join().expect("flooded");
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::Finished), "{why:?}");
}

#[test]
fn timers_come_when_set_and_not_when_taken_back() {
    let server = Running::start(Options::default());
    let mut peer = server.connect();
    let start = Instant::now();
    peer.say("tick 50\n");
    assert_eq!(peer.line(), "tick");
    assert!(start.elapsed() >= Duration::from_millis(50));
    // Only the last one set counts.
    let start = Instant::now();
    peer.say("tick 5\ntick 10000\ntick 80\n");
    assert_eq!(peer.line(), "tick");
    assert!(start.elapsed() >= Duration::from_millis(80));
    peer.say("tick 10\nuntick\n");
    thread::sleep(Duration::from_millis(100));
    peer.say("echo still here\n");
    assert_eq!(peer.line(), "still here");
}

#[test]
fn a_paused_connection_is_not_read_until_it_goes_on() {
    let server = Running::start(small());
    let mut peer = server.connect();
    // What is left of this read comes again by itself, though nothing new arrives.
    peer.say("pause 100\necho later\npause 1\necho last\n");
    assert_eq!(peer.line(), "tick");
    assert_eq!(peer.line(), "later");
    assert_eq!(peer.line(), "tick");
    assert_eq!(peer.line(), "last");
    // Also when it goes on before the service has returned.
    peer.say("yield\necho one\nyield\necho two\n");
    assert_eq!(peer.line(), "one");
    assert_eq!(peer.line(), "two");
    // While it is paused, more than may wait can be there without harm.
    let many = "echo x\n".repeat(1000);
    peer.say(&format!("pause 50\n{many}"));
    assert_eq!(peer.line(), "tick");
    for _ in 0..1000 {
        assert_eq!(peer.line(), "x");
    }
}

#[test]
fn input_that_is_too_long_ends_the_connection() {
    let server = Running::start(small());
    let (mut peer, _) = server.connect_named();
    peer.say(&format!("echo {}\n", "x".repeat(900)));
    assert_eq!(peer.line().len(), 900);
    peer.say(&"x".repeat(1000));
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::TooMuchInput), "{why:?}");
}

#[test]
fn output_has_a_limit_and_room_is_told() {
    let server = Running::start(small());
    let (mut peer, id) = server.connect_named();
    // As much as may wait fits, and not a byte more.
    for (length, fits) in [(100_000, true), (100_001, false)] {
        peer.say(&format!("fit {length}\n"));
        let said = server.said();
        assert!(
            matches!(said, Said::Fits(really) if really == fits),
            "{length}"
        );
    }
    let mut filled = vec![0; 100_000];
    peer.0.read_exact(&mut filled).expect("what fit");
    // Much more than fits, in pieces, as the peer takes them.
    peer.say("stream 5000000\n");
    let mut line = String::new();
    peer.0.read_line(&mut line).expect("a line");
    assert_eq!(line.len(), 5_000_001);
    let mut rooms = 0;
    while let Ok(said) = server.said.try_recv() {
        assert!(matches!(said, Said::Room(which) if which == id), "{said:?}");
        rooms += 1;
    }
    // A call fills the queue at most twice, as it is written once to make room. The first call is
    // the one with the input.
    assert!(rooms >= 5_000_000 / 200_000 - 1, "told {rooms} times");
}

#[test]
fn a_service_is_told_once_that_everything_was_sent() {
    let server = Running::start(Options {
        unsent: 50_000_000,
        ..Options::default()
    });
    let (mut peer, _) = server.connect_named();
    // Also if there is nothing, and if it asks when it goes on after a pause.
    for ask in ["told 0\n", "yield\ntold 0\n"] {
        peer.say(ask);
        assert_eq!(peer.line(), "sent");
        assert!(matches!(server.said(), Said::Sent(0)));
    }
    peer.say("told 50000000\n");
    let early = server.said.recv_timeout(Duration::from_millis(200));
    assert!(matches!(early, Err(RecvTimeoutError::Timeout)), "{early:?}");
    assert_eq!(peer.line().len(), 50_000_000 + "sent".len());
    assert!(matches!(server.said(), Said::Sent(0)));
    // What was asked once is not told again, nor when it closes.
    peer.say("echo hello\ntold 100\nquit\n");
    assert_eq!(peer.line(), "hello");
    assert!(peer.rest().ends_with(b"bye\n"));
    drop(peer);
    let said = server.said();
    assert!(
        matches!(said, Said::Closed(_, Closed::Finished)),
        "{said:?}"
    );
}

#[test]
fn a_service_can_have_it_sent_before_its_turn_is_over() {
    let server = Running::start(Options::default());
    let (mut peer, _) = server.connect_named();
    peer.say("flush\n");
    assert!(matches!(server.said(), Said::Sent(4)));
    assert!(matches!(server.said(), Said::Sent(0)));
    assert_eq!(peer.line(), "now");
}

#[test]
fn a_peer_that_takes_nothing_is_dropped_and_holds_up_nobody() {
    let server = Running::start(Options {
        stalled: Duration::from_millis(400),
        ..small()
    });
    let (mut stuck, id) = server.connect_named();
    // More than the system takes off the server's hands by itself.
    stuck.say("stream 100000000\n");
    let mut other = server.connect();
    other.say("echo hello\n");
    assert_eq!(other.line(), "hello");
    let (closed, why) = server.closed();
    assert_eq!(closed, id);
    assert!(matches!(why, Closed::TimedOut), "{why:?}");
    other.say("echo still\n");
    assert_eq!(other.line(), "still");
}

#[test]
fn a_peer_that_takes_little_by_little_is_kept() {
    let server = Running::start(Options {
        unsent: 10_000_000,
        stalled: Duration::from_secs(1),
        ..Options::default()
    });
    let (mut slow, id) = server.connect_named();
    slow.say("stream 40000000\n");
    let mut buffer = vec![0; 1_000_000];
    // Longer than it may stall, and something waits all the while, but it takes some of it.
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(100));
        slow.0.read_exact(&mut buffer).expect("more");
    }
    let rest = slow.line();
    assert_eq!(rest.len(), 15_000_000);
    // Once it has everything, it may be silent for as long as it likes.
    thread::sleep(Duration::from_millis(1200));
    slow.say("echo hello\n");
    assert_eq!(slow.line(), "hello");
    while let Ok(said) = server.said.try_recv() {
        assert!(matches!(said, Said::Room(which) if which == id), "{said:?}");
    }
}

#[test]
fn a_peer_that_does_not_close_is_dropped() {
    let server = Running::start(Options {
        close_within: Duration::from_millis(200),
        ..Options::default()
    });
    let mut peer = server.connect();
    peer.say("quit\n");
    assert_eq!(peer.line(), "bye");
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::TimedOut), "{why:?}");
}

#[test]
fn an_aborted_connection_is_gone_at_once() {
    let server = Running::start(Options::default());
    let mut peer = server.connect();
    peer.say("abort\n");
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::Aborted), "{why:?}");
}

#[test]
fn a_peer_that_only_reads_is_served_on() {
    let server = Running::start(Options {
        close_within: Duration::from_millis(200),
        ..Options::default()
    });
    let (mut peer, id) = server.connect_named();
    peer.say("hold\ntick 100\n");
    peer.finish();
    assert_eq!(peer.line(), "tick");
    let late = (Some(id), "late\n".to_owned());
    server.handle.send(late).expect("it runs");
    assert_eq!(peer.line(), "late");
}

#[test]
fn messages_reach_connections_in_order() {
    let server = Running::start(Options::default());
    let (mut peer, id) = server.connect_named();
    // More than are taken in one turn.
    for number in 0..3000 {
        let message = (Some(id), format!("{number}\n"));
        server.handle.send(message).expect("it runs");
    }
    for number in 0..3000 {
        assert_eq!(peer.line(), number.to_string());
    }
    peer.say("quit\n");
    assert_eq!(peer.rest(), b"bye\n");
    drop(peer);
    server.closed();
    // To one that is gone, it goes nowhere.
    let lost = (Some(id), "lost\n".to_owned());
    server.handle.send(lost).expect("it runs");
    let mut peer = server.connect();
    peer.say("echo hello\n");
    assert_eq!(peer.line(), "hello");
}

#[test]
fn connections_past_the_limit_wait_until_others_close() {
    let server = Running::start(Options {
        connections: 2,
        ..Options::default()
    });
    let (first, id) = server.connect_named();
    let _second = server.connect_named();
    let mut third = server.connect();
    third.say("echo hello\n");
    let none = server.said.recv_timeout(Duration::from_millis(200));
    assert!(matches!(none, Err(RecvTimeoutError::Timeout)), "{none:?}");
    drop(first);
    assert_eq!(server.closed().0, id);
    assert_eq!(third.line(), "hello");
}

#[test]
fn a_flood_does_not_hold_up_the_others() {
    let server = Running::start(Options::default());
    let flooded = server.connect();
    let mut socket = flooded.0.get_ref().try_clone().expect("a clone");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flood = thread::spawn({
        let stop = Arc::clone(&stop);
        let lines = "untick\n".repeat(10_000);
        move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                socket.write_all(lines.as_bytes()).expect("written");
            }
        }
    });
    let mut other = server.connect();
    let start = Instant::now();
    for _ in 0..50 {
        other.say("echo hello\n");
        assert_eq!(other.line(), "hello");
    }
    let took = start.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    flood.join().expect("flooded");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn stopping_lets_connections_finish_and_gives_up_on_the_rest() {
    let server = Running::start(Options {
        close_within: Duration::from_secs(2),
        ..Options::default()
    });
    let (mut polite, first) = server.connect_named();
    let (rude, second) = server.connect_named();
    polite.say("stream 500000\n");
    assert_eq!(polite.line().len(), 500_000);
    let start = Instant::now();
    server.handle.stop();
    server.handle.stop();
    assert!(polite.rest().is_empty());
    drop(polite);
    let (id, why) = server.closed();
    assert!(id == first && matches!(why, Closed::Finished), "{why:?}");
    let (id, why) = server.closed();
    assert_eq!(id, second);
    assert!(matches!(why, Closed::TimedOut | Closed::Stopped), "{why:?}");
    assert!(start.elapsed() >= Duration::from_secs(2));
    drop(rude);
    // The service is gone with the server, and so is who it would tell.
    assert!(server.said.recv_timeout(LONG).is_err());
    let handle = server.handle.clone();
    server.stop();
    let late = (None, "late".to_owned());
    assert_eq!(handle.send(late.clone()), Err(late));
}

#[test]
fn many_connections_come_and_go() {
    let server = Running::start(Options::default());
    let mut peers: Vec<Peer> = (0..200).map(|_| server.connect()).collect();
    for (number, peer) in peers.iter_mut().enumerate() {
        peer.say(&format!("tick 3600000\necho {number}\n"));
    }
    for (number, peer) in peers.iter_mut().enumerate() {
        assert_eq!(peer.line(), number.to_string());
    }
    drop(peers);
    let mut gone: Vec<Id> = (0..200).map(|_| server.closed().0).collect();
    gone.sort();
    gone.dedup();
    assert_eq!(gone.len(), 200, "each closed once");
}

#[test]
fn a_closing_connection_takes_no_messages() {
    let server = Running::start(Options::default());
    let (mut peer, id) = server.connect_named();
    peer.say("quit\n");
    assert_eq!(peer.line(), "bye");
    let late = (Some(id), "late\n".to_owned());
    server.handle.send(late).expect("it runs");
    let said = server.said();
    assert!(
        matches!(said, Said::Missing(which) if which == id),
        "{said:?}"
    );
    assert!(peer.rest().is_empty());
}

#[test]
fn messages_that_wait_are_all_taken_before_the_server_stops() {
    let (server, _, _said) = server(Options::default());
    let handle = server.handle();
    // Three turns' worth, and one wake for them all.
    for _ in 0..3 * MESSAGES {
        handle.send((None, String::new())).expect("it is there");
    }
    handle.stop();
    let service = server.run().expect("it runs");
    assert_eq!(service.counted, 3 * MESSAGES);
}

#[test]
fn a_connection_that_stays_open_is_dropped_when_the_server_stops() {
    let server = Running::start(Options {
        close_within: Duration::from_millis(200),
        ..Options::default()
    });
    let (mut peer, _) = server.connect_named();
    peer.say("hold\necho held\n");
    assert_eq!(peer.line(), "held");
    let start = Instant::now();
    server.handle.stop();
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::Stopped), "{why:?}");
    assert!(start.elapsed() >= Duration::from_millis(200));
}

/// Whether the server comes to rest: it takes hardly a turn in 100 ms. One that is kept awake
/// takes thousands, and a machine that is busy may need some time first.
fn rests(server: &mut Server<Lines>) -> bool {
    (0..50).any(|_| {
        let handle = server.handle();
        let before = server.service.counted;
        let alarm = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            handle.send((None, String::new())).expect("it is there");
        });
        let mut turns = 0;
        while server.service.counted == before {
            assert!(server.turn().expect("it runs"));
            turns += 1;
        }
        alarm.join().expect("it rang");
        turns <= 2
    })
}

#[test]
fn what_cannot_go_on_does_not_keep_the_loop_awake() {
    let (mut server, address, said) = server(Options {
        connections: 4,
        ..small()
    });
    // All are there before the first turn, which must not take more than it may.
    let mut peers: Vec<Peer> = (0..6).map(|_| connect(address)).collect();
    let many = "echo x\n".repeat(100);
    peers[0].say(&format!("pause 3600000\n{many}"));
    peers[1].say("hold\n");
    peers[1].finish();
    peers[2].say("stream 100000000\n");
    peers[3].say("quit\n");
    peers[4].say("echo no\n");
    assert!(rests(&mut server));
    // More for the one that is paused.
    peers[0].say(&many);
    assert!(rests(&mut server));
    let connected = said
        .try_iter()
        .filter(|said| matches!(said, Said::Connected(_)));
    assert_eq!(connected.count(), 4);
}

#[test]
fn nothing_is_left_of_a_connection_that_is_gone() {
    let (mut server, address, said) = server(small());
    let mut peer = connect(address);
    peer.say("tick 3600000\nstream 100000000\n");
    assert!(rests(&mut server));
    let Ok(Said::Connected(Id(id))) = said.try_recv() else {
        panic!("not connected");
    };
    let guard = server.slots[&id].io.guard.expect("output waits");
    // A time from before the peer last took something, which came in the same turn.
    server.time(guard - Duration::from_millis(1), id, Kind::Guard);
    assert!(server.slots.contains_key(&id));
    // The system may still have room that it did not tell of, but not for ever.
    for _ in 0..1000 {
        let Some(slot) = server.slots.get(&id) else {
            break;
        };
        let guard = slot.io.guard;
        server.core.now = Instant::now();
        server.core.turn += 1;
        match guard {
            Some(guard) => server.time(guard, id, Kind::Guard),
            // The system took all there was, and the service has not been asked for more yet.
            None => server.settle(id),
        }
    }
    assert!(server.slots.is_empty());
    assert_eq!(server.core.timers.next(), None);
    server.settle(id);
    server.time(guard, id, Kind::Service);
}

#[test]
fn a_connection_gets_one_call_for_room_a_turn() {
    let (mut server, address, said) = server(Options {
        unsent: 20_000,
        ..Options::default()
    });
    let mut peer = connect(address);
    // It takes all it can, and has something to say all the while.
    let mut other = peer.0.get_ref().try_clone().expect("a clone");
    peer.say("stream 50000000\n");
    let chatter = thread::spawn(move || {
        for _ in 0..20_000 {
            other.write_all(b"untick\n").expect("written");
        }
    });
    let reader = thread::spawn(move || {
        assert_eq!(peer.line().len(), 50_000_000);
        chatter.join().expect("it talked");
    });
    let mut rooms = 0;
    loop {
        assert!(server.turn().expect("it runs"));
        assert!(server.again.len() <= 1, "it waits for its turn once");
        let said: Vec<Said> = said.try_iter().collect();
        let now = said.iter().filter(|said| matches!(said, Said::Room(_)));
        let now = now.count();
        assert!(now <= 1, "{now} calls in a turn");
        rooms += now;
        if said.iter().any(|said| matches!(said, Said::Closed(..))) {
            break;
        }
    }
    assert!(rooms > 100, "{rooms}");
    reader.join().expect("it got all");
}

#[test]
fn what_a_service_puts_off_is_neither_lost_nor_too_much() {
    // Less than one read brings, and as much.
    for unread in [1000, 64 * 1024] {
        let server = Running::start(Options {
            unread,
            ..Options::default()
        });
        let mut peer = server.connect();
        let mut other = peer.0.get_ref().try_clone().expect("a clone");
        // Much more than may wait, and then the end.
        let sender = thread::spawn(move || {
            let lines = "yield\necho hello\n".repeat(20_000);
            other.write_all(lines.as_bytes()).expect("written");
            other.shutdown(Shutdown::Write).expect("shut down");
        });
        let rest = peer.rest();
        assert_eq!(rest.len(), 20_000 * "hello\n".len());
        sender.join().expect("it sent");
    }
}

#[test]
fn a_slow_peer_gets_everything_before_the_connection_closes() {
    let server = Running::start(Options {
        unsent: 50_000_000,
        close_within: Duration::from_secs(1),
        ..Options::default()
    });
    let (mut slow, _) = server.connect_named();
    // Two seconds in all. The system holds some megabytes of it, so that the last is written
    // well before it is read.
    slow.say("stream 40000000\nquit\n");
    let mut buffer = vec![0; 1_000_000];
    for _ in 0..40 {
        thread::sleep(Duration::from_millis(50));
        slow.0.read_exact(&mut buffer).expect("more");
    }
    assert_eq!(slow.rest(), b"\nbye\n");
    drop(slow);
    let (_, why) = server.closed();
    // It may need longer than it may linger for what the system held.
    assert!(
        matches!(why, Closed::Finished | Closed::TimedOut),
        "{why:?}"
    );
}

#[test]
fn a_burst_is_not_refused_to_a_peer_that_takes_it() {
    let (mut server, address, said) = server(small());
    let mut peer = connect(address);
    let id = loop {
        assert!(server.turn().expect("it runs"));
        if let Ok(Said::Connected(id)) = said.try_recv() {
            break id;
        }
    };
    let handle = server.handle();
    // Twice what may wait, all in one turn.
    for number in 0..200 {
        let text = format!("{number:999}\n");
        handle.send((Some(id), text)).expect("it is there");
    }
    let running = thread::spawn(move || server.run().expect("it runs"));
    for number in 0..200 {
        assert_eq!(peer.line().trim_start(), number.to_string());
    }
    drop(peer);
    handle.stop();
    running.join().expect("it ended well");
}

#[test]
fn a_peer_that_took_something_is_kept_though_no_event_said_so() {
    let (mut server, address, said) = server(small());
    let mut peer = connect(address);
    peer.say("stream 100000000\n");
    assert!(rests(&mut server));
    let Ok(Said::Connected(Id(id))) = said.try_recv() else {
        panic!("not connected");
    };
    let guard = server.slots[&id].io.guard.expect("output waits");
    // The system has room again, and no turn has looked since.
    // All of what it holds, as it may not say so for less.
    let patience = Some(Duration::from_millis(200));
    peer.0.get_ref().set_read_timeout(patience).expect("set");
    let taken = std::io::copy(&mut peer.0, &mut std::io::sink());
    assert!(taken.is_err(), "there is more to come");
    server.core.now = Instant::now();
    server.core.turn += 1;
    server.time(guard, id, Kind::Guard);
    assert!(server.slots.contains_key(&id));
}

#[test]
fn limits_of_time_can_be_endless() {
    let server = Running::start(Options {
        stalled: Duration::MAX,
        close_within: Duration::MAX,
        ..small()
    });
    let mut peer = server.connect();
    peer.say("stream 100000000\n");
    peer.0.read_exact(&mut [0]).expect("some");
    server.handle.stop();
    drop(peer);
    let (_, why) = server.closed();
    assert!(
        matches!(why, Closed::Failed(_) | Closed::Finished),
        "{why:?}"
    );
}

#[test]
fn a_connection_that_closes_is_not_kept_for_ever() {
    let server = Running::start(Options {
        unsent: 100_000_000,
        finish_within: Duration::from_millis(400),
        ..Options::default()
    });
    let (mut slow, _) = server.connect_named();
    slow.say("stream 80000000\nquit\n");
    // It takes some all the time, but would need four seconds for all.
    let mut buffer = vec![0; 1_000_000];
    let mut taken = 0;
    while slow.0.read_exact(&mut buffer).is_ok() {
        taken += 1;
        thread::sleep(Duration::from_millis(50));
    }
    assert!(taken < 80, "it got all");
    let (_, why) = server.closed();
    assert!(matches!(why, Closed::TimedOut), "{why:?}");
}

#[test]
fn half_a_message_waits_for_the_rest_though_the_service_goes_on() {
    let (mut server, address, _said) = server(small());
    let mut peer = connect(address);
    peer.say("lazy\n");
    assert!(rests(&mut server));
    // The second time there is something in front of what comes.
    for more in ["echo a", "b"] {
        let before = server.service.inputs;
        peer.say(more);
        assert!(rests(&mut server));
        assert_eq!(server.service.inputs, before + 1);
    }
    let handle = server.handle();
    let running = thread::spawn(move || server.run().expect("it runs"));
    peer.say("c\necho no en");
    assert_eq!(peer.line(), "abc");
    peer.finish();
    assert_eq!(peer.rest(), b"");
    handle.stop();
    running.join().expect("it ended well");
}

#[test]
fn a_timer_that_changed_in_its_turn_does_not_fire() {
    let (mut server, address, said) = server(small());
    let mut peer = connect(address);
    peer.say("tick 3600000\n");
    assert!(rests(&mut server));
    let Ok(Said::Connected(Id(id))) = said.try_recv() else {
        panic!("not connected");
    };
    let timer = server.slots[&id].io.timer;
    let before = timer.expect("it is set") - Duration::from_millis(1);
    server.time(before, id, Kind::Service);
    assert_eq!(server.slots[&id].io.timer, timer);
    assert_eq!(server.core.timers.next(), timer);
    peer.say("echo first\n");
    let handle = server.handle();
    let running = thread::spawn(move || server.run().expect("it runs"));
    assert_eq!(peer.line(), "first", "not a tick");
    drop(peer);
    handle.stop();
    running.join().expect("it ended well");
}
