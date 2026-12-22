//! A blocking connection to the database, with TLS or without.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::tls::{ClientConfig, Stream};

use crate::config::{Config, Host};
use crate::error::Error;
use crate::message;

/// What is read at once.
const PIECE: usize = 16 * 1024;

#[derive(Debug)]
enum Socket {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

/// Calls the method of whichever socket it is.
macro_rules! socket {
    ($socket:expr, $name:ident => $call:expr) => {
        match $socket {
            Socket::Tcp($name) => $call,
            #[cfg(unix)]
            Socket::Unix($name) => $call,
        }
    };
}

impl Socket {
    fn connect(host: &Host, until: Instant) -> Result<Self, Error> {
        match host {
            Host::Tcp(name, port) => {
                let addresses = (&**name, *port).to_socket_addrs().map_err(Error::Lost)?;
                tcp(&addresses.collect::<Vec<_>>(), until).map(Self::Tcp)
            }
            #[cfg(unix)]
            Host::Unix(path) => UnixStream::connect(path)
                .map(Self::Unix)
                .map_err(Error::Lost),
        }
    }
}

/// Connects to the first address that answers. One that does not leaves time for the others.
fn tcp(addresses: &[SocketAddr], until: Instant) -> Result<TcpStream, Error> {
    let mut failure = Error::Config("the database's host has no address");
    for (address, others) in addresses.iter().zip((1..=addresses.len() as u32).rev()) {
        let connected = TcpStream::connect_timeout(address, left(until)? / others);
        match connected.and_then(|socket| socket.set_nodelay(true).map(|()| socket)) {
            Ok(socket) => return Ok(socket),
            Err(error) => failure = lost(error),
        }
    }
    Err(failure)
}

/// How long it is until then, which is never nothing: a socket takes that for forever.
fn left(until: Instant) -> Result<Duration, Error> {
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(Error::TimedOut)
    } else {
        Ok(left)
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn lost(error: io::Error) -> Error {
    if is_timeout(&error) {
        Error::TimedOut
    } else {
        Error::Lost(error)
    }
}

/// A connection, whose messages are in the clear on this side.
#[derive(Debug)]
pub(crate) struct Wire {
    socket: Socket,
    stream: Stream,
    /// What goes to the database, as it goes there.
    out: Vec<u8>,
}

impl Wire {
    pub(crate) fn open(config: &Config, until: Instant) -> Result<Self, Error> {
        let mut wire = Self {
            socket: Socket::connect(&config.host, until)?,
            stream: Stream::plain(),
            out: Vec::new(),
        };
        if let Some(tls) = &config.tls {
            #[cfg_attr(not(unix), allow(irrefutable_let_patterns))]
            let Host::Tcp(name, _) = &config.host else {
                return Err(Error::Config("there is no TLS over a Unix socket"));
            };
            if !tls.is_for_postgresql() {
                // Older versions would take it, and one update of the database later none would.
                return Err(Error::Config("the TLS configuration is not for PostgreSQL"));
            }
            wire.secure(tls, name, until)?;
        }
        Ok(wire)
    }

    /// Asks for TLS, and shakes hands.
    fn secure(&mut self, tls: &Arc<ClientConfig>, name: &str, until: Instant) -> Result<(), Error> {
        message::tls_request(&mut self.out)?;
        self.flush(until)?;
        // One byte and no more. What someone else put behind it has to meet the handshake, and not
        // to pass for the database's (CVE-2021-23222).
        let mut answer = [0];
        if self.read(&mut answer, until)? == 0 {
            return Err(Error::Lost(ErrorKind::UnexpectedEof.into()));
        }
        match answer[0] {
            b'S' => {}
            b'N' => return Err(Error::Unsupported("the database has no TLS")),
            _ => return Err(Error::Protocol("neither yes nor no to TLS")),
        }
        let (time, now) = (SystemTime::now(), Instant::now());
        self.stream = Stream::client(tls, name, time, now, left(until)?, &mut self.out)?;
        while !self.stream.is_open() {
            self.flush(until)?;
            self.fill(until)?;
        }
        Ok(())
    }

    /// What came and was not used yet.
    pub(crate) fn input(&self) -> &[u8] {
        self.stream.input()
    }

    pub(crate) fn consume(&mut self, bytes: usize) {
        self.stream.consume(bytes);
    }

    pub(crate) fn send(&mut self, data: &[u8], until: Instant) -> Result<(), Error> {
        let sent = self.stream.send(data, &mut self.out);
        sent.map_err(|_| Error::Lost(ErrorKind::NotConnected.into()))?;
        self.flush(until)
    }

    fn flush(&mut self, until: Instant) -> Result<(), Error> {
        let mut sent = 0;
        while sent < self.out.len() {
            let left = Some(left(until)?);
            let written = socket!(&mut self.socket, socket => {
                socket.set_write_timeout(left).and_then(|()| socket.write(&self.out[sent..]))
            });
            match written {
                Ok(0) => return Err(Error::Lost(ErrorKind::WriteZero.into())),
                Ok(written) => sent += written,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(lost(error)),
            }
        }
        self.out.clear();
        self.out.shrink_to(PIECE);
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8], until: Instant) -> Result<usize, Error> {
        loop {
            let left = Some(left(until)?);
            let read = socket!(&mut self.socket, socket => {
                socket.set_read_timeout(left).and_then(|()| socket.read(buffer))
            });
            match read {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                read => return read.map_err(lost),
            }
        }
    }

    /// Waits for more input.
    pub(crate) fn fill(&mut self, until: Instant) -> Result<(), Error> {
        self.live()?;
        let mut buffer = [0; PIECE];
        let read = self.read(&mut buffer, until)?;
        let came = self.came(&buffer[..read]);
        // If TLS failed, the other end gets to know why.
        let sent = self.flush(until);
        came.and(sent)
    }

    /// Ends the connection, so that the database notices, though this value may live on.
    pub(crate) fn shut_down(&mut self) {
        // It fails if the connection is gone already.
        let _ = socket!(&self.socket, socket => socket.shutdown(Shutdown::Both));
    }

    /// Takes what is there already. Says whether something was.
    pub(crate) fn poll(&mut self) -> Result<bool, Error> {
        self.live()?;
        let mut buffer = [0; PIECE];
        let read = socket!(&mut self.socket, socket => {
            socket.set_nonblocking(true).and_then(|()| {
                let read = socket.read(&mut buffer);
                socket.set_nonblocking(false)?;
                read
            })
        });
        match read {
            Ok(read) => self.came(&buffer[..read]).map(|()| true),
            Err(error) if is_timeout(&error) => Ok(false),
            Err(error) => Err(Error::Lost(error)),
        }
    }

    fn came(&mut self, data: &[u8]) -> Result<(), Error> {
        let before = self.stream.input().len();
        self.stream.receive(data, &mut self.out);
        // What came before the end still counts. The next one finds that it ended.
        if self.stream.input().len() > before {
            return Ok(());
        }
        self.live()?;
        if data.is_empty() {
            return Err(Error::Lost(ErrorKind::UnexpectedEof.into()));
        }
        Ok(())
    }

    /// Fails if TLS has said that nothing more comes.
    fn live(&self) -> Result<(), Error> {
        if let Some(failure) = self.stream.failure() {
            Err(Error::Tls(failure))
        } else if self.stream.has_ended() {
            Err(Error::Lost(ErrorKind::UnexpectedEof.into()))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use duydas_net::tls::ServerConfig;
    use duydas_sys::crypto::issue::{Request, issue};

    use super::*;

    /// The first address may be one that nobody answers from, as with a broken IPv6.
    #[test]
    fn an_address_leaves_time_for_the_next() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let good = listener.local_addr().expect("an address");
        // For documentation only (RFC 5737), so that it leads nowhere.
        let silent = SocketAddr::from(([192, 0, 2, 1], 5432));
        let until = Instant::now() + Duration::from_secs(4);
        let socket = tcp(&[silent, good], until).expect("a connection");
        assert_eq!(socket.peer_addr().expect("an address"), good);
        let none = tcp(&[], until);
        assert!(matches!(none, Err(Error::Config(_))), "{none:?}");
    }

    /// The database's log should say why nobody comes in.
    #[test]
    fn a_refused_certificate_is_told() {
        let own = issue(&Request::default(), None).expect("a certificate");
        let other = issue(&Request::default(), None).expect("a certificate");
        let server = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let server = Arc::new(server.expect("an identity"));
        let client = ClientConfig::new(other.certificate.as_bytes()).expect("an authority");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let until = Instant::now() + Duration::from_secs(20);
        let thread = thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("a client");
            socket.read_exact(&mut [0; 8]).expect("a request for TLS");
            socket.write_all(b"S").expect("sent");
            let within = left(until).expect("time");
            let mut stream = Stream::server(&server, Instant::now(), within).expect("one");
            let mut buffer = [0; PIECE];
            while stream.failure().is_none() {
                let read = socket.read(&mut buffer).expect("input");
                assert!(read > 0, "it left without a word");
                let mut out = Vec::new();
                stream.receive(&buffer[..read], &mut out);
                socket.write_all(&out).expect("sent");
            }
        });
        let mut wire = Wire {
            socket: Socket::connect(&Host::Tcp("127.0.0.1".to_owned(), port), until).expect("one"),
            stream: Stream::plain(),
            out: Vec::new(),
        };
        let refused = wire.secure(&Arc::new(client), "localhost", until);
        assert!(matches!(refused, Err(Error::Tls(_))), "{refused:?}");
        drop(wire);
        // The alert goes in the clear, which the server here does not take for one. That something
        // came is what counts.
        thread.join().expect("the database");
    }

    /// A database that is shut down says so and closes in one go. That it said so may not be lost.
    #[test]
    fn last_words_count() {
        let own = issue(&Request::default(), None).expect("a certificate");
        let server = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let server = Arc::new(server.expect("an identity"));
        // Its name for the protocol is HTTP's, as the server here knows no other.
        let client = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let until = Instant::now() + Duration::from_secs(20);
        let thread = thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("a client");
            socket.read_exact(&mut [0; 8]).expect("a request for TLS");
            socket.write_all(b"S").expect("sent");
            let now = Instant::now();
            let mut stream = Stream::server(&server, now, left(until).expect("time")).expect("one");
            let mut buffer = [0; PIECE];
            while !stream.is_open() {
                let read = socket.read(&mut buffer).expect("input");
                assert!(read > 0);
                let mut out = Vec::new();
                stream.receive(&buffer[..read], &mut out);
                socket.write_all(&out).expect("sent");
            }
            let mut out = Vec::new();
            stream.send(b"last words", &mut out).expect("open");
            stream.close(&mut out);
            socket.write_all(&out).expect("sent");
            // Not closed before the other side is, so that only TLS says that it is the end.
            while socket.read(&mut buffer).is_ok_and(|read| read > 0) {}
        });
        let host = Host::Tcp("127.0.0.1".to_owned(), port);
        let mut wire = Wire {
            socket: Socket::connect(&host, until).expect("a connection"),
            stream: Stream::plain(),
            out: Vec::new(),
        };
        let secured = wire.secure(&Arc::new(client), "localhost", until);
        secured.expect("a session");
        while wire.input().len() < 10 {
            wire.fill(until).expect("the last words");
        }
        assert_eq!(wire.input(), b"last words");
        let until = Instant::now() + Duration::from_secs(1);
        let ended = wire.fill(until);
        assert!(matches!(ended, Err(Error::Lost(_))), "{ended:?}");
        drop(wire);
        thread.join().expect("the database");
    }
}
