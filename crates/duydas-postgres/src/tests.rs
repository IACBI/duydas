//! Against a database that a thread plays, for what a real one does not do. The real one is in
//! `tests/database.rs`.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, Instant};

use duydas_net::base64;
use duydas_net::tls::ClientConfig;
use duydas_sys::crypto::{self, HmacSha256};

use crate::message::{TLS, VERSION};
use crate::{Config, Connection, Error, Host, Isolation, Password, Rows};

/// Another one each time the tests run.
static PASSWORD: LazyLock<String> = LazyLock::new(random);

/// Good enough for tests: the standard library makes each hasher with other keys.
fn random() -> String {
    format!("{:016x}", RandomState::new().build_hasher().finish())
}

pub(crate) const READY: &[u8] = b"Z\0\0\0\x05I";
pub(crate) const IN_TRANSACTION: &[u8] = b"Z\0\0\0\x05T";
const TEXT: u32 = 25;

/// The database's end of a connection.
pub(crate) struct Peer {
    pub(crate) socket: TcpStream,
    /// How many bytes go at once.
    pub(crate) piece: usize,
}

impl Peer {
    /// The client's next message, or none at the connection's end.
    pub(crate) fn next(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut kind = [0];
        match self.socket.read(&mut kind) {
            Ok(1) => Some((kind[0], self.first())),
            Ok(_) => None,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => None,
            Err(error) => panic!("{error}"),
        }
    }

    /// The body of a message without a kind.
    pub(crate) fn first(&mut self) -> Vec<u8> {
        let mut length = [0; 4];
        self.socket.read_exact(&mut length).expect("a length");
        let mut body = vec![0; u32::from_be_bytes(length) as usize - 4];
        self.socket.read_exact(&mut body).expect("a body");
        body
    }

    pub(crate) fn expect(&mut self, kinds: &str) -> Vec<Vec<u8>> {
        let next = |kind| {
            let (got, body) = self.next().expect("a message");
            assert_eq!(char::from(got), kind);
            body
        };
        kinds.chars().map(next).collect()
    }

    /// Says whether the client still listens. It may have had enough already.
    pub(crate) fn say(&mut self, bytes: &[u8]) -> bool {
        let mut pieces = bytes.chunks(self.piece);
        pieces.all(|piece| self.socket.write_all(piece).is_ok())
    }

    /// Lets the client in without a password.
    pub(crate) fn greet(&mut self) {
        assert_eq!(self.first()[..4], VERSION.to_be_bytes());
        self.say(&welcome());
    }

    /// Answers the preparation of a statement without values and with columns of text.
    fn prepare(&mut self, columns: u16) {
        self.expect("PDS");
        self.say(
            &[
                message(b'1', b""),
                message(b't', b"\0\0"),
                described(columns),
            ]
            .concat(),
        );
        self.say(READY);
    }

    pub(crate) fn ended(&mut self) -> bool {
        self.next().is_none()
    }
}

pub(crate) fn welcome() -> Vec<u8> {
    [sign_in(0, b""), READY.to_vec()].concat()
}

pub(crate) fn message(kind: u8, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len() + 4).expect("a length");
    [&[kind][..], &length.to_be_bytes(), body].concat()
}

fn sign_in(kind: u32, body: &[u8]) -> Vec<u8> {
    message(b'R', &[&kind.to_be_bytes(), body].concat())
}

fn described(columns: u16) -> Vec<u8> {
    let mut body = columns.to_be_bytes().to_vec();
    for _ in 0..columns {
        body.extend_from_slice(b"name\0\0\0\0\0\0\0");
        body.extend_from_slice(&TEXT.to_be_bytes());
        body.extend_from_slice(b"\xFF\xFF\xFF\xFF\xFF\xFF\0\0");
    }
    message(b'T', &body)
}

fn row(values: &[&str]) -> Vec<u8> {
    let mut body = u16::try_from(values.len())
        .expect("few")
        .to_be_bytes()
        .to_vec();
    for value in values {
        body.extend_from_slice(&u32::try_from(value.len()).expect("short").to_be_bytes());
        body.extend_from_slice(value.as_bytes());
    }
    message(b'D', &body)
}

pub(crate) fn failure(severity: &str, code: &str) -> Vec<u8> {
    violation(severity, code, "")
}

/// An error about a constraint.
pub(crate) fn violation(severity: &str, code: &str, constraint: &str) -> Vec<u8> {
    let body = format!("S{severity}\0V{severity}\0C{code}\0Mit failed\0Dsecret\0n{constraint}\0\0");
    message(b'E', body.as_bytes())
}

/// Has a thread play the database, and gives what the client's side came to.
fn play<T>(
    piece: usize,
    database: impl FnOnce(&mut Peer) + Send + 'static,
    client: impl FnOnce(Config) -> T,
) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let thread = thread::spawn(move || {
        let (socket, _) = listener.accept().expect("a client");
        socket.set_nodelay(true).expect("no delay");
        let limit = Some(Duration::from_secs(20));
        socket.set_read_timeout(limit).expect("a limit");
        database(&mut Peer { socket, piece });
    });
    let host = Host::Tcp("127.0.0.1".to_owned(), port);
    let result = client(Config::new(host, "someone", "duydas"));
    thread.join().expect("the database");
    result
}

/// Opens a connection to a database that lets anyone in and then does this.
fn with<T>(
    database: impl FnOnce(&mut Peer) + Send + 'static,
    client: impl FnOnce(&mut Connection) -> T,
) -> T {
    let database = |peer: &mut Peer| {
        peer.greet();
        database(peer);
    };
    play(usize::MAX, database, |config| {
        client(&mut Connection::open(&config).expect("a connection"))
    })
}

fn open_error(database: impl FnOnce(&mut Peer) + Send + 'static, signs_in: bool) -> Error {
    play(usize::MAX, database, |mut config| {
        config.password = signs_in.then(|| Password::new(PASSWORD.clone()));
        Connection::open(&config).expect_err("no connection")
    })
}

/// What a server does with SCRAM-SHA-256, for a password. It says whether the client knows it.
struct Scram {
    first: String,
    challenge: String,
    salted: [u8; 32],
}

impl Scram {
    fn begin(peer: &mut Peer, password: &str) -> Self {
        peer.first();
        peer.say(&sign_in(10, b"SCRAM-SHA-256-PLUS\0SCRAM-SHA-256\0\0"));
        let body = peer.expect("p").remove(0);
        let name = b"SCRAM-SHA-256\0";
        assert_eq!(body[..name.len()], name[..]);
        let first = String::from_utf8(body[name.len() + 4..].to_vec()).expect("text");
        let nonce = first.strip_prefix("n,,n=,r=").expect("a nonce").to_owned();
        let salt = random();
        Self {
            first: format!("n=,r={nonce}"),
            challenge: format!("r={nonce}more,s={},i=4096", base64::encode(salt.as_bytes())),
            salted: crypto::pbkdf2_sha256(password.as_bytes(), salt.as_bytes(), 4096)
                .expect("a key"),
        }
    }

    /// Challenges the client, checks its answer, and gives the server's proof.
    fn finish(self, peer: &mut Peer) -> String {
        peer.say(&sign_in(11, self.challenge.as_bytes()));
        let last = String::from_utf8(peer.expect("p").remove(0)).expect("text");
        let (bare, proof) = last.split_once(",p=").expect("a proof");
        let talk = format!("{},{},{bare}", self.first, self.challenge);
        let tag = |key: &[u8], text: &[u8]| {
            HmacSha256::new(key)
                .and_then(|key| key.tag(&[text]))
                .expect("a tag")
        };
        let key = tag(&self.salted, b"Client Key");
        let stored = crypto::sha256(&key).expect("a hash");
        let signature = tag(&stored, talk.as_bytes());
        let expected: Vec<u8> = key.iter().zip(signature).map(|(a, b)| a ^ b).collect();
        assert_eq!(base64::decode(proof), Some(expected), "the client's proof");
        let key = tag(&self.salted, b"Server Key");
        format!("v={}", base64::encode(&tag(&key, talk.as_bytes())))
    }
}

fn texts(rows: &Rows) -> Vec<&str> {
    let texts = rows.iter().map(|row| row.get::<&str>(0));
    texts.collect::<Result<_, _>>().expect("text")
}

#[test]
fn it_works_however_the_bytes_come() {
    for piece in [1, 2, 7, usize::MAX] {
        let database = |peer: &mut Peer| {
            let scram = Scram::begin(peer, &PASSWORD);
            let proof = scram.finish(peer);
            peer.say(&[sign_in(12, proof.as_bytes()), sign_in(0, b"")].concat());
            peer.say(&message(b'S', b"server_encoding\0UTF8\0"));
            peer.say(&message(b'K', &[0; 8]));
            peer.say(READY);
            peer.prepare(1);
            for _ in 0..2 {
                peer.expect("BES");
                let notice = message(b'N', b"SWARNING\0\0");
                let done = message(b'C', b"SELECT 2\0");
                let two = [row(&["one"]), notice, row(&["zwei"]), done];
                peer.say(&[message(b'2', b""), two.concat(), READY.to_vec()].concat());
            }
            peer.expect("X");
            assert!(peer.ended());
        };
        play(piece, database, |mut config| {
            config.password = Some(Password::new(PASSWORD.clone()));
            let mut connection = Connection::open(&config).expect("a connection");
            // Prepared once, and used twice.
            for _ in 0..2 {
                let rows = connection.query("SELECT name", &[]).expect("rows");
                assert_eq!((texts(&rows), rows.affected()), (vec!["one", "zwei"], 2));
            }
        });
    }
}

#[test]
fn the_first_message_has_the_settings() {
    let database = |peer: &mut Peer| {
        let first = peer.first();
        assert_eq!(first[..4], VERSION.to_be_bytes());
        let text = String::from_utf8(first[4..].to_vec()).expect("text");
        let expected = [
            "user",
            "someone",
            "database",
            "duydas",
            "application_name",
            "duydas",
            "client_encoding",
            "UTF8",
            "TimeZone",
            "UTC",
            "search_path",
            "public",
            "statement_timeout",
            "1500",
            "lock_timeout",
            "1",
            "idle_in_transaction_session_timeout",
            "60000",
            "",
            "",
        ];
        assert_eq!(text.split('\0').collect::<Vec<_>>(), expected);
        peer.say(&failure("FATAL", "53300"));
    };
    let error = play(usize::MAX, database, |mut config| {
        config.statement_within = Duration::from_millis(1500);
        // Zero would switch it off.
        config.lock_within = Duration::ZERO;
        Connection::open(&config).expect_err("no connection")
    });
    let told = error.database().expect("the database's error");
    assert!(told.code() == "53300" && told.is_fatal() && told.detail() == "secret");
    assert!(!format!("{error} {error:?}").contains("secret"));
}

/// A zero would end the name, and what follows would be a setting of its own.
#[test]
fn a_name_cannot_bring_settings() {
    for user in ["a\0role\0admin", ""] {
        let database = |peer: &mut Peer| assert!(peer.ended());
        let error = play(usize::MAX, database, |mut config| {
            config.user = user.to_owned();
            Connection::open(&config).expect_err("no connection")
        });
        assert!(
            matches!(error, Error::Value(_) | Error::Config(_)),
            "{error}"
        );
    }
}

/// Whoever answers in the database's place does not know the password, and is found out.
#[test]
fn a_server_has_to_prove_itself() {
    // It lets the client in at once, after its first message, or after its last.
    let refused = |error: &Error| matches!(error, Error::Authentication(_));
    let at_once = |peer: &mut Peer| {
        peer.first();
        peer.say(&[sign_in(0, b""), READY.to_vec()].concat());
        assert!(peer.ended());
    };
    assert!(refused(&open_error(at_once, true)));
    let after_first = |peer: &mut Peer| {
        Scram::begin(peer, &PASSWORD);
        peer.say(&[sign_in(0, b""), READY.to_vec()].concat());
        assert!(peer.ended());
    };
    assert!(refused(&open_error(after_first, true)));
    let after_last = |peer: &mut Peer| {
        Scram::begin(peer, &PASSWORD).finish(peer);
        peer.say(&[sign_in(0, b""), READY.to_vec()].concat());
        assert!(peer.ended());
    };
    assert!(refused(&open_error(after_last, true)));
    let wrong_proof = |peer: &mut Peer| {
        Scram::begin(peer, &PASSWORD).finish(peer);
        let proof = format!("v={}", base64::encode(&[7; 32]));
        peer.say(&[sign_in(12, proof.as_bytes()), sign_in(0, b"")].concat());
        assert!(peer.ended());
    };
    assert!(refused(&open_error(wrong_proof, true)));
}

/// A password goes to nobody who asks for it in a way that would show it.
#[test]
fn a_password_is_not_shown() {
    for ask in [
        sign_in(3, b""),
        sign_in(5, b"salt"),
        sign_in(7, b""),
        sign_in(10, b"SCRAM-SHA-256-PLUS\0\0"),
        sign_in(10, b"PLAIN\0\0"),
    ] {
        let database = move |peer: &mut Peer| {
            peer.first();
            peer.say(&ask);
            assert!(peer.ended());
        };
        assert!(matches!(open_error(database, true), Error::Unsupported(_)));
    }
    let asks = |peer: &mut Peer| {
        peer.first();
        peer.say(&sign_in(10, b"SCRAM-SHA-256\0\0"));
        assert!(peer.ended());
    };
    assert!(matches!(open_error(asks, false), Error::Authentication(_)));
}

#[test]
fn signing_in_has_its_order() {
    for wrong in [
        // The end of an exchange that never began, or a part of it twice.
        sign_in(11, b"r=a,s=c2FsdA==,i=4096"),
        sign_in(12, b"v=AAAA"),
        READY.to_vec(),
        row(&["a"]),
        message(b'R', b"\0\0"),
    ] {
        let database = move |peer: &mut Peer| {
            peer.first();
            peer.say(&wrong);
            assert!(peer.ended());
        };
        assert!(matches!(open_error(database, true), Error::Protocol(_)));
    }
    let twice = |peer: &mut Peer| {
        Scram::begin(peer, &PASSWORD);
        peer.say(&sign_in(10, b"SCRAM-SHA-256\0\0"));
        assert!(peer.ended());
    };
    assert!(matches!(open_error(twice, true), Error::Unsupported(_)));
    for (after, unsupported) in [
        (message(b'S', b"server_encoding\0SQL_ASCII\0"), true),
        (message(b'S', b"client_encoding\0LATIN1\0"), true),
        (IN_TRANSACTION.to_vec(), false),
        (row(&["a"]), false),
    ] {
        let database = move |peer: &mut Peer| {
            peer.first();
            peer.say(&[sign_in(0, b""), after, READY.to_vec()].concat());
            assert!(peer.ended());
        };
        let error = open_error(database, false);
        assert_eq!(
            matches!(error, Error::Unsupported(_)),
            unsupported,
            "{error}"
        );
    }
}

fn tls() -> Arc<ClientConfig> {
    let authority = include_bytes!("../../duydas-sys/src/crypto/tls/chains/judged-root.crt");
    let config = ClientConfig::new(authority).expect("an authority");
    Arc::new(config.for_postgresql().expect("a protocol"))
}

/// Without TLS on the other side, nothing goes there, not even who wants in.
#[test]
fn tls_is_not_given_up() {
    let answer = |answer: &'static [u8]| {
        let database = move |peer: &mut Peer| {
            assert_eq!(peer.first(), TLS.to_be_bytes());
            peer.say(answer);
            // At most a TLS handshake follows, which begins with its own kind.
            let mut rest = Vec::new();
            let _ = peer.socket.read_to_end(&mut rest);
            assert!(rest.is_empty() || rest[0] == 0x16 || rest[0] == 0x15);
            assert!(!rest.windows(7).any(|bytes| bytes == b"someone"));
        };
        play(usize::MAX, database, |mut config| {
            config.tls = Some(tls());
            Connection::open(&config).expect_err("no connection")
        })
    };
    assert!(matches!(answer(b"N"), Error::Unsupported(_)));
    assert!(matches!(answer(b"E"), Error::Protocol(_)));
    // What someone put behind the answer is not taken for the database's (CVE-2021-23222).
    let injected = [&b"S"[..], &sign_in(0, b""), READY].concat();
    assert!(matches!(answer(injected.leak()), Error::Tls(_)));
}

#[test]
fn tls_has_to_be_for_postgresql() {
    let database = |peer: &mut Peer| assert!(peer.ended());
    let error = play(usize::MAX, database, |mut config| {
        let authority = include_bytes!("../../duydas-sys/src/crypto/tls/chains/judged-root.crt");
        config.tls = Some(Arc::new(
            ClientConfig::new(authority).expect("an authority"),
        ));
        Connection::open(&config).expect_err("no connection")
    });
    assert!(matches!(error, Error::Config(_)), "{error}");
}

/// What does not fit to the protocol ends the connection, and does not become a result.
#[test]
fn nonsense_ends_the_connection() {
    let done = message(b'C', b"SELECT 1\0");
    let too_long = [&b"D"[..], &i32::MAX.to_be_bytes()].concat();
    for (answer, large) in [
        (b"D\0\0\0\x03".to_vec(), false),
        (b"D\xFF\xFF\xFF\xFF".to_vec(), false),
        (too_long, true),
        (row(&["a", "b"]), false),
        (row(&[]), false),
        (message(b'D', b"\0\x01\0\0\0\x05a"), false),
        (message(b'D', b"\0\x01\xFF\xFF\xFF\xFE"), false),
        (message(b'D', b"\0\0\0\0\0\x01a"), false),
        (message(b'D', b"\0\x01\0\0\0\x01ab"), false),
        (message(b'D', b"\0"), false),
        (message(b'C', b"SELECT 1"), false),
        (message(b'?', b""), false),
        (sign_in(0, b""), false),
        ([&done[..], b"Z\0\0\0\x05?"].concat(), false),
        // Ready, without having done anything.
        (READY.to_vec(), false),
        ([&done[..], b"Z\0\0\0\x04"].concat(), false),
        (message(b'S', b"name"), false),
    ] {
        let shown = answer.clone();
        let database = move |peer: &mut Peer| {
            peer.prepare(1);
            peer.expect("BES");
            peer.say(&answer);
            assert!(peer.ended());
        };
        with(database, |connection| {
            let error = connection.query("SELECT 1", &[]).expect_err("an error");
            let expected = match error {
                Error::TooLarge => large,
                Error::Protocol(_) => !large,
                _ => false,
            };
            assert!(expected, "{shown:?} {error}");
            assert!(!connection.is_open() && !connection.check());
            assert!(matches!(
                connection.query("SELECT 1", &[]),
                Err(Error::Closed)
            ));
            assert!(matches!(connection.batch("SELECT 1"), Err(Error::Closed)));
            let begun = connection.begin(Isolation::Serializable);
            assert!(matches!(begun, Err(Error::Closed)));
        });
    }
}

#[test]
fn a_preparation_has_to_be_whole() {
    for answer in [
        [message(b'1', b""), described(1)].concat(),
        [message(b'1', b""), message(b't', b"\0\0")].concat(),
        message(b't', b"\0\x01"),
        message(b't', b"\xFF\xFF"),
        message(b't', b"\0\0\0"),
        message(b'T', b"\0\x01name\0"),
        message(b'T', b"\0\x01name"),
    ] {
        let database = move |peer: &mut Peer| {
            peer.expect("PDS");
            peer.say(&[answer, READY.to_vec()].concat());
            assert!(peer.ended());
        };
        with(database, |connection| {
            let failed = connection.query("SELECT 1", &[]);
            assert!(matches!(failed, Err(Error::Protocol(_))), "{failed:?}");
            assert!(!connection.is_open());
        });
    }
}

#[test]
fn a_silent_database_is_given_up() {
    let silent = |peer: &mut Peer| {
        peer.first();
        assert!(peer.ended());
    };
    let started = Instant::now();
    let error = play(usize::MAX, silent, |mut config| {
        config.connect_within = Duration::from_millis(200);
        Connection::open(&config).expect_err("no connection")
    });
    assert!(matches!(error, Error::TimedOut), "{error}");

    // The time is the whole statement's: a byte now and then does not make it longer.
    let slow = |peer: &mut Peer| {
        peer.expect("PDS");
        for byte in message(b'N', &[b'x'; 2000]) {
            if !peer.say(&[byte]) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    with(slow, |connection| {
        connection.within = Duration::from_millis(300);
        let failed = connection.query("SELECT 1", &[]);
        assert!(matches!(failed, Err(Error::TimedOut)), "{failed:?}");
        assert!(!connection.is_open());
        assert!(started.elapsed() < Duration::from_secs(15));
    });
}

/// Whether it is in a transaction has to be what this end thinks, after everything.
#[test]
fn a_transaction_that_vanished_is_noticed() {
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        peer.say(&[message(b'C', b"BEGIN\0"), IN_TRANSACTION.to_vec()].concat());
        peer.expect("Q");
        peer.say(&[message(b'C', b"SET\0"), READY.to_vec()].concat());
        assert!(peer.ended());
    };
    with(database, |connection| {
        let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        assert!(matches!(
            transaction.batch("SET a"),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(transaction.commit(), Err(Error::Closed)));
    });
    // It says that it is ready, and not that it did anything.
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        peer.say(READY);
        assert!(peer.ended());
    };
    with(database, |connection| {
        assert!(matches!(connection.batch("SET a"), Err(Error::Protocol(_))));
        assert!(!connection.is_open());
    });
}

/// Several statements at once have the time of one each.
#[test]
fn a_batch_has_time_for_each() {
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        thread::sleep(Duration::from_millis(1600));
        // PostgreSQL holds the answers back until all are there.
        let done = message(b'C', b"ALTER TABLE\0").repeat(4);
        peer.say(&[&done, READY].concat());
        peer.expect("X");
    };
    with(database, |connection| {
        connection.within = Duration::from_secs(1);
        connection
            .batch("ALTER a; ALTER b; ALTER c; ALTER d")
            .expect("all of them");
    });
}

/// A commit without an answer is neither done nor undone, and must not look like either.
#[test]
fn a_lost_commit_is_told() {
    let database = |peer: &mut Peer| {
        assert_eq!(
            peer.expect("Q")[0],
            b"BEGIN ISOLATION LEVEL READ COMMITTED\0"
        );
        peer.say(&[message(b'C', b"BEGIN\0"), IN_TRANSACTION.to_vec()].concat());
        assert_eq!(peer.expect("Q")[0], b"COMMIT\0");
    };
    with(database, |connection| {
        let transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        assert!(matches!(transaction.commit(), Err(Error::Lost(_))));
        assert!(!connection.is_open());
    });
    // The database says that it did something else.
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        peer.say(&[message(b'C', b"BEGIN\0"), IN_TRANSACTION.to_vec()].concat());
        peer.expect("Q");
        peer.say(&[message(b'C', b"ROLLBACK\0"), READY.to_vec()].concat());
        peer.expect("X");
    };
    with(database, |connection| {
        let transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        assert!(matches!(transaction.commit(), Err(Error::RolledBack)));
        assert!(connection.is_open());
    });
}

/// A statement that the database cannot use any more is prepared under another name, and the old
/// one is given back, once.
#[test]
fn a_useless_statement_is_given_back() {
    let database = |peer: &mut Peer| {
        peer.prepare(1);
        peer.expect("BES");
        peer.say(&[failure("ERROR", "0A000"), READY.to_vec()].concat());
        let old = peer.expect("C").remove(0);
        let new = peer.expect("PDS").remove(0);
        assert_eq!(old, b"Ss1\0");
        assert!(new.starts_with(b"s2\0"));
        let answers = [
            message(b'3', b""),
            message(b'1', b""),
            message(b't', b"\0\0"),
        ];
        peer.say(&[answers.concat(), described(1), READY.to_vec()].concat());
        peer.expect("BES");
        let done = message(b'C', b"SELECT 1\0");
        peer.say(&[row(&["a"]), done.clone(), READY.to_vec()].concat());
        peer.prepare(1);
        peer.expect("BES");
        peer.say(&[row(&["b"]), done, READY.to_vec()].concat());
        peer.expect("X");
    };
    with(database, |connection| {
        let mut read = |sql| connection.query(sql, &[]).map(|rows| texts(&rows).concat());
        let error = read("SELECT * FROM a").expect_err("an error");
        assert_eq!(error.database().expect("the database's").code(), "0A000");
        assert_eq!(read("SELECT * FROM a").expect("a row"), "a");
        assert_eq!(read("SELECT * FROM b").expect("a row"), "b");
    });
}

/// A notice that came together with an answer is nothing to worry about.
#[test]
fn a_notice_behind_an_answer_is_fine() {
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        let notice = message(b'N', b"SWARNING\0\0");
        peer.say(&[message(b'C', b"SET\0"), READY.to_vec(), notice].concat());
        peer.expect("X");
    };
    with(database, |connection| {
        connection.batch("SET a").expect("done");
        assert!(connection.check());
    });
}

/// The rest of a notice may still be on its way.
#[test]
fn half_a_notice_is_fine() {
    let (tell, told) = std::sync::mpsc::channel();
    let database = move |peer: &mut Peer| {
        peer.expect("Q");
        let notice = message(b'N', b"SWARNING\0\0");
        let (first, rest) = notice.split_at(7);
        peer.say(&[&message(b'C', b"SET\0"), READY, first].concat());
        told.recv().expect("the client");
        peer.say(rest);
        peer.expect("Q");
        peer.say(&[message(b'C', b"SET\0"), READY.to_vec()].concat());
        peer.expect("X");
    };
    with(database, |connection| {
        connection.batch("SET a").expect("done");
        thread::sleep(Duration::from_millis(50));
        assert!(connection.check());
        tell.send(()).expect("the database");
        connection.batch("SET b").expect("done");
    });
    // Half of anything else is not.
    let database = |peer: &mut Peer| {
        peer.expect("Q");
        let (done, answer) = (message(b'C', b"SET\0"), row(&["a"]));
        peer.say(&[&done, READY, &answer[..7]].concat());
        assert!(peer.ended());
    };
    with(database, |connection| {
        connection.batch("SET a").expect("done");
        thread::sleep(Duration::from_millis(50));
        let _ = connection.wire.poll();
        assert!(matches!(connection.batch("SET b"), Err(Error::Protocol(_))));
    });
}

/// The database has to notice that the connection failed, even if the caller keeps it.
#[test]
fn a_failed_connection_is_closed_at_once() {
    let (tell, told) = std::sync::mpsc::channel();
    let database = move |peer: &mut Peer| {
        peer.expect("Q");
        peer.say(&message(b'?', b""));
        assert!(peer.ended());
        tell.send(()).expect("the client");
    };
    with(database, |connection| {
        assert!(connection.batch("SET a").is_err());
        let noticed = told.recv_timeout(Duration::from_secs(10));
        noticed.expect("the database noticed");
    });
}

/// One answer too many, which came with the one before, is not the next statement's.
#[test]
fn an_answer_too_many_is_not_the_next() {
    let database = |peer: &mut Peer| {
        peer.prepare(1);
        peer.expect("BES");
        let answer = |text| [row(&[text]), message(b'C', b"SELECT 1\0"), READY.to_vec()].concat();
        peer.say(&[answer("mine"), answer("another")].concat());
        assert!(peer.ended());
    };
    with(database, |connection| {
        let rows = connection.query("SELECT a", &[]).expect("a row");
        assert_eq!(texts(&rows), ["mine"]);
        // On a slow machine the second one is still on its way without this.
        thread::sleep(Duration::from_millis(100));
        let _ = connection.wire.poll();
        let failed = connection.query("SELECT a", &[]);
        assert!(matches!(failed, Err(Error::Protocol(_))), "{failed:?}");
        assert!(!connection.is_open());
    });
}

/// A database that never stops talking gets no more than a moment, and no memory.
#[test]
fn a_talkative_database_is_given_up() {
    let database = |peer: &mut Peer| {
        let notices = message(b'N', &[b'x'; 1000]).repeat(1000);
        while peer.say(&notices) {}
    };
    with(database, |connection| {
        let started = Instant::now();
        // It may stop for a moment, and then all is well.
        while connection.check() && started.elapsed() < Duration::from_secs(2) {
            assert!(connection.wire.input().len() < 100_000);
        }
        assert!(started.elapsed() < Duration::from_secs(12));
        connection.broken = true;
    });
}

/// What comes without a question would be taken for the next one's answer.
#[test]
fn an_unasked_answer_is_noticed() {
    let (tell, told) = std::sync::mpsc::channel();
    let database = move |peer: &mut Peer| {
        peer.say(&message(b'N', b"SWARNING\0\0"));
        tell.send(()).expect("the client");
        // The client looks now, and says so by asking something.
        peer.expect("Q");
        peer.say(&[message(b'C', b"SET\0"), READY.to_vec(), READY.to_vec()].concat());
        tell.send(()).expect("the client");
        assert!(peer.ended());
        tell.send(()).expect("the client");
    };
    with(database, |connection| {
        told.recv().expect("the database");
        thread::sleep(Duration::from_millis(50));
        assert!(connection.check());
        connection.batch("SET a").expect("done");
        told.recv().expect("the database");
        thread::sleep(Duration::from_millis(50));
        assert!(!connection.check() && !connection.is_open());
        // It is closed at once, and not when the caller lets go of it.
        let noticed = told.recv_timeout(Duration::from_secs(10));
        noticed.expect("the database noticed");
    });
}
