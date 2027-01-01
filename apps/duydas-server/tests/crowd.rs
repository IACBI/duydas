//! How many connections one address may have, and who gives way when there are many. This needs no
//! database, as nobody gets that far.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::server::Handle;
use duydas_postgres::{Config, Host, Options, Pool};
use duydas_server::password::Passwords;
use duydas_server::serve::{Database, News, Notice, Rules, server};
use duydas_server::store::LogId;

/// All the connections that there can be. An address gets an eighth. They are few, as the system
/// lends each a port that it keeps for a while after, and the other tests need some too.
const ALL: usize = 40;

fn start(rules: Rules) -> (SocketAddr, Handle<News>, Receiver<usize>) {
    let nowhere = Config::new(Host::Tcp("127.0.0.1".to_owned(), 1), "nobody", "nothing");
    let options = Options {
        connections: 1,
        ..Options::default()
    };
    let pool = Pool::new(nowhere, options, |_| {}).expect("a pool");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let address = listener.local_addr().expect("an address");
    let log = LogId::default();
    let (crowded, told) = channel();
    let tell = move |notice: Notice<'_>| {
        if let Notice::CrowdedAddress(most) = notice {
            let _ = crowded.send(most);
        }
    };
    let passwords = Passwords::new(1, 4).expect("threads");
    let database = Database { pool, log };
    let server = server(vec![listener], database, passwords, None, rules, None, tell);
    let server = server.expect("a server");
    let handle = server.handle();
    thread::spawn(move || drop(server.run()));
    (address, handle, told)
}

/// A connection, if the server answers on it.
fn visit(address: SocketAddr) -> Option<TcpStream> {
    let mut socket = TcpStream::connect(address).expect("a connection");
    let patience = Some(Duration::from_secs(20));
    socket.set_read_timeout(patience).expect("a timeout");
    let asked = socket.write_all(b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n");
    let mut answer = [0; 512];
    match asked.and_then(|()| socket.read(&mut answer)) {
        Ok(0) => None,
        Ok(_) => Some(socket),
        Err(error) => {
            // The server closed it before it read what was sent.
            let gone = [
                ErrorKind::ConnectionReset,
                ErrorKind::ConnectionAborted,
                ErrorKind::BrokenPipe,
            ];
            assert!(gone.contains(&error.kind()), "{error}");
            None
        }
    }
}

#[test]
fn no_address_gets_all_the_connections() {
    let (address, handle, told) = start(Rules {
        connections: Some(ALL),
        ..Rules::default()
    });
    let mut here = Vec::new();
    while let Some(socket) = visit(address) {
        here.push(socket);
        assert!(here.len() < ALL, "nobody is refused");
    }
    assert_eq!(here.len(), ALL / 8);
    assert_eq!(told.recv(), Ok(ALL / 8));
    assert!(visit(address).is_none());
    // Whoever goes makes room, once the server has noticed.
    here.pop();
    assert!((0..100).any(|_| {
        thread::sleep(Duration::from_millis(20));
        visit(address).is_some()
    }));
    handle.stop();
}

/// Whether the server has closed it.
fn is_closed(socket: &mut TcpStream) -> bool {
    socket.set_nonblocking(true).expect("set");
    match socket.read(&mut [0; 512]) {
        Ok(count) => count == 0,
        Err(error) => error.kind() != ErrorKind::WouldBlock,
    }
}

/// Whoever fills the server closes their own connections, and others still get in. All of them have
/// the proxy's address, so that none is refused for it.
#[test]
fn the_oldest_strangers_give_way() {
    let rules = Rules {
        behind_proxy: true,
        connections: Some(ALL),
        ..Rules::default()
    };
    let (address, handle, _told) = start(rules);
    let mut here: Vec<_> = (0..5 * ALL).map_while(|_| visit(address)).collect();
    assert_eq!(here.len(), 5 * ALL, "nobody is refused");
    let patience = Instant::now() + Duration::from_secs(20);
    let most = ALL - ALL / 8;
    while here.iter_mut().map(is_closed).filter(|it| !it).count() > most {
        assert!(Instant::now() < patience, "the oldest stay");
        thread::sleep(Duration::from_millis(20));
    }
    // Not many more than it has to, and not the last ones.
    let (old, new) = here.split_at_mut(5 * ALL - most);
    assert!(old.iter_mut().all(is_closed));
    assert!(!new[most / 8..].iter_mut().any(is_closed));
    handle.stop();
}

/// Those that only wait go first, and whoever is sending a request can finish it. But nobody can
/// fill the server with beginnings of requests.
#[test]
fn requests_under_way_go_last() {
    let rules = || Rules {
        behind_proxy: true,
        connections: Some(ALL),
        ..Rules::default()
    };
    let begin = |address| {
        let mut socket = TcpStream::connect(address).expect("taken");
        let begin = b"POST /v1/sessions HTTP/1.1\r\nHost: x\r\n\
            Content-Type: application/x-protobuf\r\nContent-Length: 100\r\n\r\nbegin";
        socket.write_all(begin).expect("sent");
        socket
    };
    let (address, handle, _told) = start(rules());
    let mut first = begin(address);
    // Of this one not even the header is there.
    let mut second = TcpStream::connect(address).expect("taken");
    let part = b"POST /v1/sessions HTTP/1.1\r\nHo";
    second.write_all(part).expect("sent");
    // It has come before the others do.
    thread::sleep(Duration::from_millis(200));
    let here: Vec<_> = (0..5 * ALL).map_while(|_| visit(address)).collect();
    assert_eq!(here.len(), 5 * ALL);
    assert!(!is_closed(&mut first));
    assert!(!is_closed(&mut second));
    handle.stop();

    let (address, handle, _told) = start(rules());
    let begun: Vec<_> = (0..5 * ALL).map(|_| begin(address)).collect();
    assert!(visit(address).is_some());
    drop(begun);
    handle.stop();
}

/// Nor can the last one keep the last place by asking all the time.
#[test]
fn the_last_place_is_free_after_an_answer() {
    let rules = Rules {
        behind_proxy: true,
        connections: Some(1),
        ..Rules::default()
    };
    let (address, handle, _told) = start(rules);
    for path in ["/nothing", "/v1/gateway", "/v1/channels"] {
        let mut socket = TcpStream::connect(address).expect("taken");
        let patience = Some(Duration::from_secs(5));
        socket.set_read_timeout(patience).expect("set");
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
        socket.write_all(request.as_bytes()).expect("sent");
        let mut answer = Vec::new();
        // It ends, as the server closes it.
        socket.read_to_end(&mut answer).expect(path);
        assert!(answer.starts_with(b"HTTP/1.1 4"), "{path}");
    }
    handle.stop();
}

/// Nor can anyone do so by reading no answers, or by never closing their end.
#[test]
fn strangers_who_do_not_take_their_answers_give_way() {
    // Each costs the server some work until the system takes no more answers for it.
    const FEW: usize = 16;
    let many = b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n".repeat(20_000);
    let last = b"GET /nothing HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec();
    for (requests, goes_on) in [(many, true), (last, false)] {
        let rules = Rules {
            behind_proxy: true,
            connections: Some(FEW),
            ..Rules::default()
        };
        let (address, handle, _told) = start(rules);
        let ask = || {
            let mut socket = TcpStream::connect(address).expect("taken");
            let patience = Some(Duration::from_millis(50));
            socket.set_write_timeout(patience).expect("set");
            // Until the server reads no more of them, as nobody takes the answers.
            while socket.write_all(&requests).is_ok() && goes_on {}
            socket
        };
        let all: Vec<_> = (0..FEW - 1).map(|_| ask()).collect();
        thread::sleep(Duration::from_millis(200));
        let begun = Instant::now();
        // They stay as well.
        let here: Vec<_> = (0..FEW).map_while(|_| visit(address)).collect();
        assert_eq!(here.len(), FEW);
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "{:?}",
            begun.elapsed()
        );
        drop(all);
        handle.stop();
    }
}

/// All of them have the proxy's address.
#[test]
fn a_proxy_may_have_them_all() {
    let rules = Rules {
        behind_proxy: true,
        connections: Some(ALL),
        ..Rules::default()
    };
    let (address, handle, told) = start(rules);
    let here: Vec<_> = (0..ALL).map_while(|_| visit(address)).collect();
    assert_eq!(here.len(), ALL);
    assert!(told.try_recv().is_err());
    handle.stop();
}
