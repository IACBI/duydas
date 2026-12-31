//! How many connections one address may have. This needs no database, as nobody gets that far.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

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
