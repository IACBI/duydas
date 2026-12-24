//! The program as an operator starts it (ADR 0072), against a real PostgreSQL, as in `store.rs`.

mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Instant;

use common::wire::{Browser, Reply, Wire};
use common::{PATIENCE, open};
use duydas_postgres::{Config, Connection, Host};
use duydas_proto::Message;
use duydas_proto::requests::{SignIn, SignUp, Tokens};
use duydas_proto::v1::{ClientFrameKind, EventKind, Hello, SendMessage, ServerFrameKind};
use duydas_server::serve::GATEWAY;

const PASSWORD: &str = "bir uzun parola, evet";
const OTHER: &str = "başka bir uzun parola";

/// A database without the server's tables, or `None` where there is none to test with.
fn empty_database(name: &'static str, make: [&'static str; 2]) -> Option<Config> {
    let mut config = common::config()?;
    config.statement_within = PATIENCE;
    let maker = &mut open(&config);
    for sql in make {
        maker.batch(sql).expect("a database");
    }
    config.database = name.to_owned();
    Some(config)
}

macro_rules! empty_database {
    ($name:literal) => {
        empty_database(
            $name,
            [
                concat!("DROP DATABASE IF EXISTS ", $name, " WITH (FORCE)"),
                concat!("CREATE DATABASE ", $name),
            ],
        )
    };
}

/// The program, with what it needs to find the database.
fn program(config: &Config) -> Command {
    let (host, port) = match &config.host {
        Host::Tcp(host, port) => (host, port),
        #[cfg(unix)]
        Host::Unix(_) => panic!("not over TCP"),
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_duydas-server"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("DUYDAS_") {
            command.env_remove(name);
        }
    }
    command
        .env("DUYDAS_LISTEN", "127.0.0.1:0")
        .env("DUYDAS_DATABASE_HOST", host)
        .env("DUYDAS_DATABASE_PORT", port.to_string())
        .env("DUYDAS_DATABASE_NAME", &config.database)
        .env("DUYDAS_DATABASE_USER", &config.user)
        .env("DUYDAS_DATABASE_CONNECTIONS", "18")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(password) = std::env::var_os("DUYDAS_TEST_POSTGRES_PASSWORD") {
        command.env("DUYDAS_DATABASE_PASSWORD", password);
    }
    command
}

fn run(config: &Config, words: &[&str], input: &str) -> Output {
    let mut child = program(config).args(words).spawn().expect("started");
    // One that does not ask for anything may be gone already.
    let _ = child
        .stdin
        .take()
        .expect("its input")
        .write_all(input.as_bytes());
    child.wait_with_output().expect("ended")
}

/// Does something that works, and gives what it says.
fn done(config: &Config, words: &[&str], input: &str) -> String {
    let output = run(config, words, input);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{words:?}: {said}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// Does something that does not work, and gives the reason.
fn refused(config: &Config, words: &[&str], input: &str) -> String {
    let output = run(config, words, input);
    assert_eq!(output.status.code(), Some(1), "{words:?}");
    assert!(output.stdout.is_empty(), "{words:?}");
    String::from_utf8(output.stderr).expect("UTF-8")
}

struct Serving {
    child: Child,
    log: Receiver<String>,
    address: SocketAddr,
}

impl Serving {
    fn new(command: &mut Command) -> Self {
        let mut child = command.arg("serve").spawn().expect("started");
        let lines = BufReader::new(child.stderr.take().expect("its log")).lines();
        let (tell, log) = channel();
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        let mut serving = Self {
            child,
            log,
            address: SocketAddr::from(([0; 4], 0)),
        };
        let line = serving.says("serving on http://");
        let address = line.rsplit("//").next().expect("an address");
        serving.address = address.parse().expect("an address");
        serving
    }

    /// Waits for a line with this in the log.
    fn says(&self, part: &str) -> String {
        let begun = Instant::now();
        let mut said = Vec::new();
        while let Some(left) = PATIENCE.checked_sub(begun.elapsed()) {
            match self.log.recv_timeout(left) {
                Ok(line) if line.contains(part) => return line,
                Ok(line) => said.push(line),
                Err(_) => break,
            }
        }
        panic!("no \"{part}\" in {said:#?}");
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn post(browser: &mut Browser, path: &str, fields: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut all = vec![("Content-Type", "application/x-protobuf")];
    all.extend(fields);
    browser.say("POST", path, &all, body);
    browser.hear().expect("an answer")
}

fn sign_in(address: SocketAddr, name: &str, password: &str) -> Reply {
    let body = SignIn {
        name: name.to_owned(),
        password: password.to_owned(),
        device: "Masaüstü".to_owned(),
    };
    post(
        &mut Browser::new(address),
        "/v1/sessions",
        &[],
        &body.encode(),
    )
}

/// Signs in, and connects to the gateway.
fn connect(address: SocketAddr, name: &str) -> Wire {
    let reply = sign_in(address, name, PASSWORD);
    assert_eq!(reply.status, 200);
    let tokens = Tokens::decode(&reply.body).expect("tokens");
    let wire = Wire::open(address, None, GATEWAY, Some(&tokens.access_token));
    let mut wire = wire.expect("let in");
    let hello = Hello {
        newest_version: 1,
        oldest_version: 1,
        ..Hello::default()
    };
    wire.send(ClientFrameKind::Hello(hello)).expect("sent");
    wire
}

fn write(wire: &mut Wire, channel: u64, send_id: u8, content: &str) {
    let message = SendMessage {
        channel_id: channel,
        send_id: vec![send_id; 16],
        content: content.to_owned(),
    };
    wire.send(ClientFrameKind::SendMessage(message))
        .expect("sent");
}

/// Reads on until a message with this comes. Gives the others that came before.
fn hear(wire: &mut Wire, content: &str) -> Vec<String> {
    let mut before = Vec::new();
    loop {
        let Some(EventKind::MessageCreated(message)) = event(wire.next().expect("connected"))
        else {
            continue;
        };
        if message.content == content {
            return before;
        }
        before.push(message.content);
    }
}

fn event(frame: ServerFrameKind) -> Option<EventKind> {
    match frame {
        ServerFrameKind::Event(event) => event.kind,
        _ => None,
    }
}

/// Waits until the server has heard of all changes.
fn heard(config: &Config) {
    let (connection, begun) = (&mut open(config), Instant::now());
    while !duydas_server::store::changed_users(connection)
        .expect("read")
        .is_empty()
    {
        assert!(begun.elapsed() < PATIENCE, "the server does not look");
        thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn an_operator_starts_a_server_and_lets_people_in() {
    let Some(config) = &empty_database!("duydas_p_operator") else {
        return;
    };
    let typed = &format!("{PASSWORD}\n");
    assert!(refused(config, &["user", "add", "ada"], typed).contains("start the server"));

    let server = Serving::new(&mut program(config));
    for name in ["ada", "bob"] {
        done(config, &["user", "add", name], typed);
    }
    assert!(refused(config, &["user", "add", "ada"], typed).contains("already"));
    assert!(refused(config, &["user", "add", "Ada"], typed).contains("name"));
    assert!(refused(config, &["user", "add", "cem"], "kısa\n").contains("characters"));
    assert!(refused(config, &["user", "add", "cem"], "").contains("characters"));
    assert_eq!(done(config, &["user", "list"], ""), "ada\nbob\n");

    let channel = done(config, &["channel", "add", "Genel sohbet", "ada"], "");
    let channel = channel.trim();
    let number: u64 = channel.parse().expect("a number");
    assert!(refused(config, &["channel", "add", "a\nb", "ada"], "").contains("control"));
    assert!(refused(config, &["channel", "add", "a", "cem"], "").contains("no user cem"));
    assert!(refused(config, &["channel", "join", "999", "bob"], "").contains("no channel 999"));
    assert!(refused(config, &["channel", "members", "999"], "").contains("no channel 999"));
    let list = format!("{channel}\t1\tGenel sohbet\n");
    assert_eq!(done(config, &["channel", "list"], ""), list);

    // Someone who is connected already gets the channel, and loses it again.
    heard(config);
    let (mut ada, mut bob) = (
        connect(server.address, "ada"),
        connect(server.address, "bob"),
    );
    write(&mut ada, number, 1, "yalnız");
    hear(&mut ada, "yalnız");
    assert_eq!(
        done(config, &["channel", "join", channel, "bob"], ""),
        "done\n"
    );
    assert!(done(config, &["channel", "join", channel, "bob"], "").contains("already"));
    assert_eq!(
        done(config, &["channel", "members", channel], ""),
        "ada\nbob\n"
    );
    heard(config);
    // The gateway reads what bob may see once it has heard of it.
    thread::sleep(std::time::Duration::from_millis(500));
    write(&mut ada, number, 2, "hoş geldin");
    hear(&mut bob, "hoş geldin");

    // The database's connections break, also the one that looks for changes.
    let connection = &mut open(config);
    let sql = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname = current_database() AND application_name = 'duydas-server'";
    connection.query(sql, &[]).expect("ended");
    assert_eq!(
        done(config, &["channel", "leave", channel, "bob"], ""),
        "done\n"
    );
    assert!(done(config, &["channel", "leave", channel, "bob"], "").contains("not in"));
    heard(config);
    write(&mut ada, number, 3, "gizli");
    hear(&mut ada, "gizli");

    // A new password ends the sessions, and nothing of the channel came until then.
    done(config, &["user", "password", "bob"], &format!("{OTHER}\n"));
    loop {
        match bob.next() {
            Ok(frame) => assert!(event(frame).is_none(), "bob is not in the channel"),
            Err(code) => {
                assert!(code.is_some_and(|code| code.0 == 4001), "{code:?}");
                break;
            }
        }
    }
    assert_eq!(sign_in(server.address, "bob", PASSWORD).status, 401);
    assert_eq!(sign_in(server.address, "bob", OTHER).status, 200);
    assert!(refused(config, &["user", "password", "cem"], typed).contains("no user cem"));
}

#[test]
fn a_second_server_does_not_start() {
    let Some(config) = &empty_database!("duydas_p_second") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    // Not even for the time until it notices that it is not alone.
    let said = refused(config, &["serve"], "");
    assert!(
        said.contains("another server") && !said.contains("serving"),
        "{said}"
    );
    assert_eq!(sign_in(server.address, "ada", PASSWORD).status, 401);
    // The next one can come once the first is gone, however it went.
    drop(server);
    Serving::new(&mut program(config));
}

/// Whether the server ended by itself, as another one took over.
fn is_replaced(mut server: Serving) {
    server.says("another server is running on this database");
    assert_eq!(server.child.wait().expect("ended").code(), Some(1));
}

/// Waits for the lock as another server does, and breaks the connection that has it.
fn take_lock(config: &Config) -> Connection {
    let (mut other, connection) = (open(config), &mut open(config));
    let waiting = thread::spawn(move || {
        let sql = "SELECT pg_advisory_lock(x'6475796461732073'::bigint)";
        other.batch(sql).expect("the lock");
        other
    });
    let sql = "SELECT pg_terminate_backend(l.pid) FROM pg_locks l
         JOIN pg_database d ON d.oid = l.database AND d.datname = current_database()
         WHERE l.locktype = 'advisory' AND l.granted AND EXISTS
             (SELECT FROM pg_locks w WHERE w.locktype = 'advisory' AND NOT w.granted
              AND w.database = l.database)";
    let begun = Instant::now();
    while !waiting.is_finished() {
        assert!(begun.elapsed() < PATIENCE, "the lock is not free");
        connection.query(sql, &[]).expect("ended");
        thread::sleep(std::time::Duration::from_millis(50));
    }
    waiting.join().expect("the lock")
}

#[test]
fn a_server_whose_lock_was_taken_leaves_the_notes_and_stops() {
    let Some(config) = &empty_database!("duydas_p_replaced") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    done(config, &["user", "add", "ada"], &format!("{PASSWORD}\n"));
    heard(config);

    let (other, connection) = (take_lock(config), &mut open(config));

    done(config, &["channel", "add", "Genel", "ada"], "");
    server.says("this one will stop");
    is_replaced(server);
    let notes = duydas_server::store::changed_users(connection).expect("read");
    assert_eq!(notes.len(), 1, "the other one has not heard of it");
    drop(other);
}

/// The other one took a note away, and then went.
#[test]
fn a_server_that_has_the_lock_again_looks_at_everyone() {
    let Some(config) = &empty_database!("duydas_p_again") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    let typed = &format!("{PASSWORD}\n");
    for name in ["ada", "bob"] {
        done(config, &["user", "add", name], typed);
    }
    let channel = done(config, &["channel", "add", "Genel", "ada"], "");
    done(config, &["channel", "join", channel.trim(), "bob"], "");
    heard(config);
    let mut bob = connect(server.address, "bob");

    let (other, connection) = (take_lock(config), &mut open(config));
    server.says("this one will stop");
    // As one step, or this server hears of it.
    let sql = "WITH gone AS (DELETE FROM channel_members
             WHERE user_id = (SELECT id FROM users WHERE name = 'bob') RETURNING 1)
         SELECT count(*) FROM gone";
    connection.query(sql, &[]).expect("out");
    drop(other);
    server.says("no other server is running");
    loop {
        match bob.next().expect("a frame") {
            ServerFrameKind::ChannelGone(gone) => {
                assert_eq!(gone.channel_id.to_string(), channel.trim());
                break;
            }
            frame => assert!(event(frame).is_none(), "bob is not in the channel"),
        }
    }
}

/// As after a failure of its machine or the network, when nothing tells the database.
#[cfg(unix)]
#[test]
fn a_server_that_is_silent_loses_the_lock() {
    let Some(config) = &empty_database!("duydas_p_silent") else {
        return;
    };
    let first = Serving::new(&mut program(config));
    let id = first.child.id().to_string();
    let signal = |name: &str| {
        let sent = Command::new("kill").args([name, &id]).status();
        assert!(sent.expect("kill").success());
    };
    signal("-STOP");
    let _second = Serving::new(&mut program(config));
    signal("-CONT");
    is_replaced(first);
}

/// So that the older version can go on if an upgrade has a mistake in its settings.
#[test]
fn an_address_that_is_taken_leaves_the_tables_alone() {
    let Some(config) = &empty_database!("duydas_p_taken") else {
        return;
    };
    let taken = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = taken.local_addr().expect("an address").to_string();
    let output = program(config)
        .env("DUYDAS_LISTEN", address)
        .arg("serve")
        .output()
        .expect("ended");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot listen"));
    assert!(refused(config, &["user", "list"], "").contains("not up to date"));
}

#[test]
fn the_settings_decide_who_comes_in() {
    let Some(config) = &empty_database!("duydas_p_settings") else {
        return;
    };
    let body = SignUp {
        name: "ada".to_owned(),
        password: PASSWORD.to_owned(),
        device: "Masaüstü".to_owned(),
    };
    let ask = |server: &Serving, fields: &[(&str, &str)]| {
        let browser = &mut Browser::new(server.address);
        post(browser, "/v1/accounts", fields, &body.encode()).status
    };
    let server = Serving::new(&mut program(config));
    assert_eq!(ask(&server, &[]), 403);
    assert_eq!(ask(&server, &[("X-Forwarded-For", "192.0.2.1")]), 403);
    server.says("set DUYDAS_BEHIND_PROXY=yes");
    drop(server);
    let open = program(config)
        .env("DUYDAS_SIGN_UP", "yes")
        .env("DUYDAS_BEHIND_PROXY", "yes")
        .env("DUYDAS_SIGNUP", "no")
        .stderr(Stdio::piped())
        .args(["user", "list"])
        .output()
        .expect("ended");
    assert!(String::from_utf8_lossy(&open.stderr).contains("no setting DUYDAS_SIGNUP"));
    let server = Serving::new(
        program(config)
            .env("DUYDAS_SIGN_UP", "yes")
            .env("DUYDAS_BEHIND_PROXY", "yes"),
    );
    assert_eq!(ask(&server, &[("X-Forwarded-For", "192.0.2.1")]), 200);
    assert_eq!(ask(&server, &[]), 409);
    server.says("without a readable X-Forwarded-For");
}

#[cfg(unix)]
#[test]
fn it_stops_when_it_is_asked_to() {
    let Some(config) = &empty_database!("duydas_p_stop") else {
        return;
    };
    let mut server = Serving::new(&mut program(config));
    done(config, &["user", "add", "ada"], &format!("{PASSWORD}\n"));
    let mut ada = connect(server.address, "ada");
    let id = server.child.id().to_string();
    let asked = Command::new("kill").args(["-TERM", &id]).status();
    assert!(asked.expect("kill").success());
    server.says("stopping");
    assert_eq!(ada.closed(), Some(1001));
    drop(ada);
    server.says("stopped");
    assert!(server.child.wait().expect("ended").success());
}

/// While it waits for the lock, which another one has.
#[cfg(unix)]
#[test]
fn it_stops_while_it_is_starting() {
    let Some(config) = &empty_database!("duydas_p_early") else {
        return;
    };
    let connection = &mut open(config);
    let sql = "SELECT pg_advisory_lock(x'6475796461732073'::bigint)";
    connection.batch(sql).expect("the lock");
    let child = program(config).arg("serve").spawn().expect("started");
    let sql = "SELECT pid FROM pg_stat_activity
         WHERE datname = current_database() AND application_name = 'duydas-server'";
    let begun = Instant::now();
    while connection.query(sql, &[]).expect("read").is_empty() {
        assert!(begun.elapsed() < PATIENCE, "it does not connect");
        thread::sleep(std::time::Duration::from_millis(20));
    }
    let id = child.id().to_string();
    let asked = Command::new("kill").args(["-TERM", &id]).status();
    assert!(asked.expect("kill").success());
    let output = child.wait_with_output().expect("ended");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(
        said.contains("stopped") && !said.contains("another"),
        "{said}"
    );
}

#[test]
fn what_is_wrong_is_said_at_once() {
    let program = || Command::new(env!("CARGO_BIN_EXE_duydas-server"));
    let help = program().arg("help").output().expect("ended");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("channel join"));
    let nothing = program().output().expect("ended");
    assert_eq!(nothing.status.code(), Some(2));
    let open = program()
        .env("DUYDAS_LISTEN", "0.0.0.0:0")
        .env("DUYDAS_DATABASE_PASSWORD", "geheim")
        .arg("serve")
        .output()
        .expect("ended");
    assert_eq!(open.status.code(), Some(1));
    let said = String::from_utf8_lossy(&open.stderr);
    assert!(said.contains("reached from elsewhere") && !said.contains("geheim"));
}
