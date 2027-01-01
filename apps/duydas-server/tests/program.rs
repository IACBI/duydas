//! The program as an operator starts it (ADR 0072), against a real PostgreSQL, as in `store.rs`.

mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use common::wire::{Browser, Reply, Wire};
use common::{PATIENCE, open};
use duydas_postgres::{Config, Connection, Host};
use duydas_proto::Message;
use duydas_proto::requests::{SignIn, SignUp, Tokens};
use duydas_proto::v1::{
    ChannelPosition, ClientFrameKind, ErrorCode, EventKind, Hello, SendMessage, ServerFrameKind,
};
use duydas_server::account::{self, AccountError, Attempt, Token};
use duydas_server::authenticator::Given;
use duydas_server::file::{self, Room};
use duydas_server::manage;
use duydas_server::serve::GATEWAY;
use duydas_server::store::{self, Draft};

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
    with_settings(Command::new(env!("CARGO_BIN_EXE_duydas-server")), config)
}

fn with_settings(mut command: Command, config: &Config) -> Command {
    let (host, port) = match &config.host {
        Host::Tcp(host, port) => (host, port),
        #[cfg(unix)]
        Host::Unix(_) => panic!("not over TCP"),
    };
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
    /// What it said before it served.
    before: Vec<String>,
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
            before: Vec::new(),
            address: SocketAddr::from(([0; 4], 0)),
        };
        let (line, before) = serving.waits_for("serving on http://");
        serving.before = before;
        let address = line.rsplit("//").next().expect("an address");
        serving.address = address.parse().expect("an address");
        serving
    }

    /// Waits for a line with this in the log.
    fn says(&self, part: &str) -> String {
        self.waits_for(part).0
    }

    /// That line, and those before it.
    fn waits_for(&self, part: &str) -> (String, Vec<String>) {
        let begun = Instant::now();
        let mut said = Vec::new();
        while let Some(left) = PATIENCE.checked_sub(begun.elapsed()) {
            match self.log.recv_timeout(left) {
                Ok(line) if line.contains(part) => return (line, said),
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
        code: String::new(),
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
    greet(address, name, Hello::default())
}

fn greet(address: SocketAddr, name: &str, hello: Hello) -> Wire {
    let reply = sign_in(address, name, PASSWORD);
    assert_eq!(reply.status, 200);
    let tokens = Tokens::decode(&reply.body).expect("tokens");
    greet_with(address, &tokens.access_token, hello)
}

fn greet_with(address: SocketAddr, token: &str, hello: Hello) -> Wire {
    let wire = Wire::open(address, None, GATEWAY, Some(token));
    let mut wire = wire.expect("let in");
    let hello = Hello {
        newest_version: 1,
        oldest_version: 1,
        ..hello
    };
    wire.send(ClientFrameKind::Hello(hello)).expect("sent");
    wire
}

fn write(wire: &mut Wire, channel: u64, send_id: u8, content: &str) {
    let message = SendMessage {
        channel_id: channel,
        send_id: vec![send_id; 16],
        content: content.to_owned(),
        reply_to: 0,
        files: Vec::new(),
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

/// Reads on until the server has said where a channel begins for this client. What was written before
/// that is in the history, and does not come as an event.
fn settle(wire: &mut Wire) {
    while !matches!(wire.next().expect("connected"), ServerFrameKind::Resync(_)) {}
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
    settle(&mut ada);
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

/// Messages from before there was a search are found once the server ran for a while.
#[test]
fn a_server_prepares_old_messages_for_the_search() {
    let Some(config) = &empty_database!("duydas_p_words") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    let connection = &mut open(config);
    let user = common::user(connection);
    let channel = store::create_channel(connection, user, "genel").expect("a channel");
    for id in 1..=250 {
        store::send_message(connection, user, channel, [id; 16], "eski", 100).expect("sent");
    }
    let forget = "UPDATE messages SET words = NULL";
    connection.batch(forget).expect("as before");
    let (left, begun) = (
        "SELECT count(*) - count(words) FROM messages",
        Instant::now(),
    );
    let mut left = || connection.query_optional(left, &[], |row| row.get::<i64>(0));
    while left().expect("a number") != Some(0) {
        assert!(begun.elapsed() < PATIENCE, "it does not");
        thread::sleep(Duration::from_millis(50));
    }
    let query = duydas_core::search::Query::new("eski").expect("a word");
    let found = duydas_server::search::find(connection, user, &query, None, None, 1000);
    assert_eq!(found.expect("found").len(), 250);
    drop(server);
}

#[test]
fn an_operator_invites_people() {
    let Some(config) = &empty_database!("duydas_p_invite") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    done(config, &["user", "add", "ada"], &format!("{PASSWORD}\n"));
    let channel = done(config, &["channel", "add", "Genel", "ada"], "");
    let channel = channel.trim();
    let code = done(config, &["invite", "add", "2", "7", channel], "");
    let list = done(config, &["invite", "list"], "");
    let row: Vec<&str> = list.trim_end().split('\t').collect();
    let [number, "2", until, channels, "-"] = row[..] else {
        panic!("{list}");
    };
    assert!(until.ends_with(" UTC") && channels == channel, "{list}");
    assert!(refused(config, &["invite", "add", "0", "7"], "").contains("1 to 1000 accounts"));
    assert!(refused(config, &["invite", "add", "1", "366"], "").contains("1 to 365 days"));
    assert!(refused(config, &["invite", "add", "1", "1", "99"], "").contains("no channel 99"));

    let sign_up = |name: &str| {
        let body = SignUp {
            name: name.to_owned(),
            password: PASSWORD.to_owned(),
            device: "Dizüstü".to_owned(),
            invite: code.clone(),
        };
        let browser = &mut Browser::new(server.address);
        post(browser, "/v1/accounts", &[], &body.encode()).status
    };
    assert_eq!(sign_up("bob"), 200);
    assert_eq!(
        done(config, &["channel", "members", channel], ""),
        "ada\nbob\n"
    );
    assert_eq!(done(config, &["invite", "remove", number], ""), "done\n");
    assert!(refused(config, &["invite", "remove", number], "").contains("no invite"));
    assert_eq!(sign_up("cem"), 403);
    assert_eq!(done(config, &["invite", "list"], ""), "");

    // One that a user made says by whom it is, and when it is good for nothing.
    let database = &mut open(config);
    let ada = account::user_named(database, "ada").expect("read");
    let ada = ada.expect("the user");
    done(config, &["role", "add", "Davet", "create-invites"], "");
    done(config, &["role", "give", "Davet", "ada"], "");
    manage::create_invite(database, ada, 1, 1, &[]).expect("made");
    let list = done(config, &["invite", "list"], "");
    assert!(list.ends_with("\tada\n"), "{list}");
    done(config, &["role", "take", "Davet", "ada"], "");
    let list = done(config, &["invite", "list"], "");
    assert!(list.ends_with("\tada, who may not invite now\n"), "{list}");
    let number = list.split('\t').next().expect("a number");
    done(config, &["invite", "remove", number], "");

    // The server takes away what ran out, first when it starts.
    drop(server);
    done(config, &["invite", "add", "1", "1"], "");
    let late = "UPDATE invites SET until = clock_timestamp()";
    assert_eq!(database.execute(late, &[]).expect("late"), 1);
    let _server = Serving::new(&mut program(config));
    let begun = Instant::now();
    let left = "SELECT count(*) FROM invites";
    let mut count = || database.query_optional(left, &[], |row| row.get::<i64>(0));
    while count().expect("read") != Some(0) {
        assert!(begun.elapsed() < PATIENCE, "it is still there");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn what_is_too_old_goes_once_the_server_runs() {
    let Some(config) = &empty_database!("duydas_p_old") else {
        return;
    };
    // It makes the tables.
    drop(Serving::new(&mut program(config)));
    done(config, &["user", "add", "ada"], &format!("{PASSWORD}\n"));
    let connection = &mut open(config);
    let some = "INSERT INTO moderation (at, act, user_id)
         SELECT now() - n * interval '1 day', 6, id FROM users, unnest(ARRAY[1, 400]) n";
    connection.batch(some).expect("written down");
    let _server = Serving::new(&mut program(config));
    let start = Instant::now();
    while done(config, &["record"], "").lines().count() != 1 {
        assert!(start.elapsed() < PATIENCE, "it is still there");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_operator_lets_someone_in_who_lost_their_phone() {
    let Some(config) = &empty_database!("duydas_p_codes") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    done(config, &["user", "add", "ada"], &format!("{PASSWORD}\n"));
    let drop = |name: &str| done(config, &["user", "drop-authenticator", name], "");
    assert!(drop("ada").contains("needs no code"));
    let on = "INSERT INTO authenticators (user_id, secret, is_on)
         SELECT id, decode(repeat('ab', 20), 'hex'), true FROM users";
    open(config).batch(on).expect("on");
    assert_eq!(sign_in(server.address, "ada", PASSWORD).status, 403);
    assert_eq!(drop("ada"), "done\n");
    assert_eq!(sign_in(server.address, "ada", PASSWORD).status, 200);
    let nobody = ["user", "drop-authenticator", "cem"];
    assert!(refused(config, &nobody, "").contains("no user cem"));
}

#[test]
fn an_operator_removes_and_bans_people() {
    let Some(config) = &empty_database!("duydas_p_bans") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    for name in ["ada", "bob"] {
        done(config, &["user", "add", name], &format!("{PASSWORD}\n"));
    }
    let channel = done(config, &["channel", "add", "Genel", "ada"], "");
    let channel = channel.trim();
    let join = ["channel", "join", channel, "bob"];
    done(config, &join, "");
    let user = |rest: &[&str]| done(config, &[&["user"], rest].concat(), "");
    assert_eq!(user(&["remove", "bob"]), "done\n");
    done(config, &join, "");
    let mut bob = connect(server.address, "bob");
    assert_eq!(user(&["banned"]), "");
    assert_eq!(user(&["ban", "bob"]), "done\n");
    // The server that runs ends the connection.
    while bob.next().is_ok() {}
    assert!(user(&["ban", "bob"]).contains("already"));
    assert!(user(&["remove", "bob"]).contains("nothing"));
    assert_eq!(sign_in(server.address, "bob", PASSWORD).status, 403);
    let banned = user(&["banned"]);
    assert!(
        banned.starts_with("bob\t20") && banned.ends_with(" UTC\t-\n"),
        "{banned}"
    );
    assert!(refused(config, &join, "").contains("banned"));
    assert!(refused(config, &["channel", "add", "Oyun", "bob"], "").contains("banned"));
    done(
        config,
        &["role", "add", "Kapı", "ban-members", "kick-members"],
        "",
    );
    let give = ["role", "give", "Kapı", "bob"];
    assert!(refused(config, &give, "").contains("banned"));
    assert_eq!(user(&["unban", "bob"]), "done\n");
    assert!(user(&["unban", "bob"]).contains("not banned"));
    assert_eq!(sign_in(server.address, "bob", PASSWORD).status, 200);
    done(config, &give, "");
    assert!(refused(config, &["user", "ban", "cem"], "").contains("no user cem"));

    let said = done(config, &["record"], "");
    let said: Vec<Vec<&str>> = said
        .lines()
        .map(|line| line.split('\t').collect())
        .collect();
    let of_channel = format!("{channel} Genel");
    let expected = [
        ["gave a role to", "Kapı"],
        ["let back", ""],
        ["banned", ""],
        ["took into a channel", &of_channel],
        ["removed", ""],
        ["took into a channel", &of_channel],
    ];
    let Some((first, said)) = said.split_last() else {
        panic!("no record");
    };
    // Whoever makes a channel is in it.
    assert_eq!(first[1..], ["-", "took into a channel", "ada", &of_channel]);
    assert_eq!(said.len(), expected.len(), "{said:?}");
    for (line, [what, about]) in said.iter().zip(expected) {
        assert!(line[0].starts_with("20") && line[0].ends_with(" UTC"));
        assert_eq!(line[1..], ["-", what, "bob", about]);
    }
    let one = done(config, &["record", "1"], "");
    assert_eq!(one.lines().count(), 1);
    let deleted = "INSERT INTO moderation (act, user_id, channel_id, message)
         SELECT 1, user_id, channel_id, 7 FROM channel_members LIMIT 1";
    open(config).batch(deleted).expect("written down");
    let one = done(config, &["record", "1"], "");
    assert!(
        one.ends_with(&format!("\t{of_channel}, message 7\n")),
        "{one}"
    );
    let wrong = run(config, &["record", "0"], "");
    assert_eq!(wrong.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("from 1 to"));
}

#[test]
fn an_operator_decides_who_writes() {
    let Some(config) = &empty_database!("duydas_p_roles") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    for name in ["ada", "bob"] {
        done(config, &["user", "add", name], &format!("{PASSWORD}\n"));
    }
    let channel = done(config, &["channel", "add", "Duyurular", "ada"], "");
    done(config, &["channel", "join", channel.trim(), "bob"], "");
    let role = |rest: &[&str]| done(config, &[&["role"], rest].concat(), "");
    assert_eq!(
        role(&["list"]),
        "2\tsend-messages connect speak attach-files\teveryone\n"
    );
    assert_eq!(role(&["set", "everyone", "none"]), "done\n");
    assert_eq!(role(&["add", "Çay ekibi", "send-messages"]), "done\n");
    assert_eq!(role(&["give", "Çay ekibi", "ada"]), "done\n");
    assert!(role(&["give", "Çay ekibi", "ada"]).contains("already"));
    assert_eq!(
        role(&["list"]),
        "2\tnone\teveryone\n1\tsend-messages\tÇay ekibi\n"
    );
    assert_eq!(role(&["members", "Çay ekibi"]), "ada\n");

    // The server that runs already goes by it.
    let channel_id = channel.trim().parse().expect("a number");
    let say = |wire: &mut Wire, id: u8| {
        wire.send(ClientFrameKind::SendMessage(SendMessage {
            channel_id,
            send_id: vec![id; 16],
            content: "çay hazır".to_owned(),
            reply_to: 0,
            files: Vec::new(),
        }))
        .expect("sent");
        loop {
            match wire.next().expect("a frame") {
                ServerFrameKind::MessageSent(_) => return None,
                ServerFrameKind::Error(error) => return Some(error.code),
                _ => {}
            }
        }
    };
    let (ada, bob) = &mut (
        connect(server.address, "ada"),
        connect(server.address, "bob"),
    );
    assert_eq!(say(ada, 1), None);
    assert_eq!(say(bob, 2), Some(ErrorCode::NOT_ALLOWED));
    assert_eq!(role(&["take", "Çay ekibi", "ada"]), "done\n");
    assert_eq!(say(ada, 3), Some(ErrorCode::NOT_ALLOWED));

    let no = |rest: &[&str]| refused(config, &[&["role"], rest].concat(), "");
    assert!(no(&["add", "Çay ekibi", "none"]).contains("already"));
    assert!(no(&["add", "a", "view-channel"]).contains("cannot have view-channel"));
    assert!(no(&["set", "everyone", "administrator"]).contains("not everyone can be"));
    assert!(no(&["give", "everyone", "ada"]).contains("everyone has this role"));
    assert!(no(&["members", "everyone"]).contains("everyone has this role"));
    assert!(no(&["members", "Kahve"]).contains("no role Kahve"));
    assert!(no(&["give", "Çay ekibi", "cem"]).contains("no user cem"));
    assert_eq!(role(&["remove", "Çay ekibi"]), "done\n");
    assert!(no(&["remove", "Çay ekibi"]).contains("no role Çay ekibi"));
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
fn is_replaced(server: Serving) {
    gives_up(server, "another server is running on this database");
}

fn gives_up(mut server: Serving, why: &str) {
    server.says(why);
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
        invite: String::new(),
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
fn what_the_database_cannot_do_is_in_the_log() {
    let Some(config) = &empty_database!("duydas_p_trouble") else {
        return;
    };
    let server = Serving::new(&mut program(config));
    let connection = &mut open(config);
    connection
        .batch("ALTER TABLE users RENAME TO people")
        .expect("renamed");
    assert_eq!(sign_in(server.address, "ada", PASSWORD).status, 503);
    let said = server.says("did not do what somebody asked for");
    assert!(said.contains("42P01"), "{said}");
    assert!(!said.contains(PASSWORD), "{said}");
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

#[test]
fn voice_is_where_the_settings_say() {
    let Some(config) = empty_database!("duydas_p_voice") else {
        return;
    };
    let taken = UdpSocket::bind("127.0.0.1:0").expect("a port");
    let address = taken.local_addr().expect("an address").to_string();
    let with = |words: &[&str]| {
        let mut command = program(&config);
        command
            .args(words)
            .env("DUYDAS_VOICE_ADDRESS", &address)
            .env("DUYDAS_VOICE_LISTEN", &address);
        command
    };
    let output = with(&["serve"]).output().expect("started");
    let said = String::from_utf8_lossy(&output.stderr);
    let why = format!("cannot listen on {address} over UDP for voice");
    assert!(!output.status.success() && said.contains(&why), "{said}");
    assert!(refused(&config, &["user", "list"], "").contains("not up to date"));

    drop(taken);
    let server = Serving::new(&mut with(&[]));
    server.says(&format!("voice at {address}, over UDP"));
    let again = UdpSocket::bind(&address).expect_err("the server has it");
    assert_eq!(again.kind(), std::io::ErrorKind::AddrInUse);
}

/// The server, with room for 300 open files.
#[cfg(unix)]
fn with_few_files() -> Command {
    let mut command = Command::new("sh");
    let script = "ulimit -S -n 100 && ulimit -H -n 300 && exec \"$0\" \"$@\"";
    command.args(["-c", script, env!("CARGO_BIN_EXE_duydas-server")]);
    command
}

#[cfg(unix)]
#[test]
fn an_address_gets_only_a_part_of_the_connections() {
    let Some(config) = empty_database!("duydas_p_crowd") else {
        return;
    };
    let server = Serving::new(&mut with_settings(with_few_files(), &config));
    // An eighth of the 217 that there can be.
    let mut clients: Vec<_> = (0..28).map(|_| Browser::new(server.address)).collect();
    for client in &mut clients {
        client.say("GET", "/nothing", &[], b"");
        assert_eq!(client.hear().expect("an answer").status, 404);
    }
    let mut next = std::net::TcpStream::connect(server.address).expect("the system takes it");
    next.set_read_timeout(Some(PATIENCE)).expect("a limit");
    // It is closed, and not left waiting.
    match std::io::Read::read(&mut next, &mut [0; 12]) {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
    server.says("DUYDAS_BEHIND_PROXY=yes");
}

/// Each client is an open file, and systems begin with room for few, such as 1024.
#[cfg(unix)]
#[test]
fn clients_do_not_take_all_the_files_that_the_system_allows() {
    use std::io::Read as _;
    use std::net::TcpStream;
    use std::time::Duration;

    let Some(config) = empty_database!("duydas_p_full") else {
        return;
    };
    // One address gets all of them only if it is a proxy's.
    let server =
        Serving::new(with_settings(with_few_files(), &config).env("DUYDAS_BEHIND_PROXY", "yes"));
    // Of the 300, 64 are for itself, 18 for the database and one is where it listens. They are
    // signed in, as others would make room.
    done(&config, &["user", "add", "ada"], PASSWORD);
    let reply = sign_in(server.address, "ada", PASSWORD);
    let token = Tokens::decode(&reply.body).expect("tokens").access_token;
    let connect = |_| greet_with(server.address, &token, Hello::default());
    let mut clients: Vec<_> = (0..217).map(connect).collect();
    for client in &mut clients {
        assert!(matches!(client.next(), Ok(ServerFrameKind::Ready(_))));
    }
    let is_told = |line: &String| line.contains("only 217 clients");
    assert!(server.before.iter().any(is_told), "{:?}", server.before);
    // One more waits until another one leaves, though there are files left.
    let mut next = TcpStream::connect(server.address).expect("the system takes it");
    next.write_all(b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n")
        .expect("asked");
    let mut answer = [0; 12];
    next.set_read_timeout(Some(Duration::from_secs(1)))
        .expect("a limit");
    let early = next.read(&mut answer).expect_err("it is not its turn");
    assert_eq!(early.kind(), std::io::ErrorKind::WouldBlock);
    clients.pop();
    next.set_read_timeout(Some(PATIENCE)).expect("a limit");
    next.read_exact(&mut answer).expect("an answer");
    assert_eq!(&answer, b"HTTP/1.1 404");
    // With as many as there can be, it gets to its database again. A place is free after each
    // answer.
    let ends = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
                WHERE datname = current_database() AND pid <> pg_backend_pid()";
    open(&config).batch(ends).expect("ended");
    // Only the database knows that there is no such user.
    let body = SignIn {
        name: "nobody".to_owned(),
        password: PASSWORD.to_owned(),
        device: "test".to_owned(),
        code: String::new(),
    };
    let begun = Instant::now();
    loop {
        let mut browser = Browser::new(server.address);
        match post(&mut browser, "/v1/sessions", &[], &body.encode()).status {
            401 => break,
            status => assert!(begun.elapsed() < PATIENCE, "{status}"),
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// The database's own programs, in the container that it runs in.
fn tool(container: &str, config: &Config, words: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("docker")
        .args(["exec", "-i", "-e", "PGPASSWORD", container])
        .args(words)
        .args([
            "-h",
            "localhost",
            "-U",
            &config.user,
            "-d",
            &config.database,
        ])
        .env(
            "PGPASSWORD",
            std::env::var_os("DUYDAS_TEST_POSTGRES_PASSWORD").unwrap_or_default(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("docker is there");
    child
        .stdin
        .take()
        .expect("its input")
        .write_all(input)
        .expect("taken");
    let output = child.wait_with_output().expect("it ran");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{words:?}: {said}");
    output.stdout
}

/// Connects as Ada with a position, and gives the name of the logs and what comes first.
fn read_on(server: &Serving, log_id: &[u8], channel_id: u64, sequence: u64) -> (Vec<u8>, String) {
    let hello = Hello {
        positions: vec![ChannelPosition {
            channel_id,
            sequence,
        }],
        log_id: log_id.to_vec(),
        ..Hello::default()
    };
    let mut wire = greet(server.address, "ada", hello);
    let Ok(ServerFrameKind::Ready(ready)) = wire.next() else {
        panic!("not ready");
    };
    let first = match wire.next().expect("connected") {
        ServerFrameKind::Resync(resync) => format!("all to {}", resync.sequence),
        other => match event(other) {
            Some(EventKind::MessageCreated(message)) => message.content,
            _ => panic!("neither"),
        },
    };
    (ready.log_id, first)
}

/// The content of files goes a while after their message, and an upload that the server does not take
/// any more goes too.
#[test]
fn a_running_server_deletes_what_is_left_of_files() {
    let Some(config) = &empty_database!("duydas_p_files") else {
        return;
    };
    drop(Serving::new(&mut program(config)));
    let typed = &format!("{PASSWORD}\n");
    done(config, &["user", "add", "ada"], typed);
    done(config, &["channel", "add", "genel", "ada"], "");
    let database = &mut open(config);
    let ids = database.query("SELECT u.id, c.id FROM users u, channels c", &[]);
    let ids = ids.expect("rows");
    let ids = ids.get(0).expect("a row");
    let [ada, channel] = [0, 1].map(|at| ids.get::<i64>(at).expect("a number"));
    let mut upload = |id: u8, content: &[u8]| {
        let bytes = content.len() as u64;
        let begun = file::begin(database, ada, [id; 16], "a", bytes, Room::default());
        let file = begun.expect("begun").file;
        file::add_piece(database, ada, file, 0, content).expect("taken");
        file
    };
    let megabyte = 1 << 20;
    let [gone, stays] = [upload(1, b"gone"), upload(2, b"stays")];
    let long = file::begin(database, ada, [3; 16], "a", megabyte + 1, Room::default());
    long.expect("begun");
    let mut command = program(config);
    command.env("DUYDAS_LARGEST_FILE_MB", "1");
    let _server = Serving::new(&mut command);
    for (id, file) in [(1, gone), (2, stays)] {
        let draft = Draft {
            author: ada,
            channel,
            send_id: [id; 16],
            content: "",
            reply_to: None,
            files: &[file],
        };
        store::send(database, draft, 100).expect("sent");
    }
    manage::delete_message(database, ada, channel, 1).expect("deleted");
    let begun = Instant::now();
    let left = "SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM file_pieces)";
    loop {
        let rows = database.query(left, &[]).expect("rows");
        let row = rows.get(0).expect("a row");
        if [0, 1].map(|at| row.get::<i64>(at).expect("a number")) == [1, 1] {
            break;
        }
        assert!(
            begun.elapsed() < PATIENCE,
            "the server does not delete them"
        );
        thread::sleep(std::time::Duration::from_millis(50));
    }
    let there = file::piece(database, ada, stays, 0).expect("there");
    assert_eq!(there, b"stays");
}

/// With `pg_dump` and `pg_restore` where the environment names the database's container, or else
/// with the database's own way to copy one.
#[test]
fn a_backup_that_is_restored_has_other_logs() {
    let Some(config) = &empty_database!("duydas_p_restored") else {
        return;
    };
    let maker = &mut open(&Config {
        statement_within: PATIENCE,
        ..common::config().expect("there is one")
    });
    maker
        .batch("DROP DATABASE IF EXISTS duydas_p_restored_2")
        .expect("none");
    let container = std::env::var("DUYDAS_TEST_POSTGRES_CONTAINER").ok();
    let typed = &format!("{PASSWORD}\n");

    let server = Serving::new(&mut program(config));
    done(config, &["user", "add", "ada"], typed);
    let channel = done(config, &["channel", "add", "genel", "ada"], "");
    let channel: u64 = channel.trim().parse().expect("a number");
    heard(config);
    let say = |server: &Serving, texts: &[&str], first: u8| {
        let wire = &mut connect(server.address, "ada");
        settle(wire);
        for (text, number) in texts.iter().zip(first..) {
            write(wire, channel, number, text);
            hear(wire, text);
        }
    };
    say(&server, &["bir", "iki"], 1);
    let (old, first) = read_on(&server, &[], channel, 1);
    assert_eq!(first, "all to 2", "it did not say which logs");
    assert_eq!(
        read_on(&server, &old, channel, 1),
        (old.clone(), "iki".to_owned())
    );
    drop(server);
    let tokens = {
        // It is closed again, as a database in use cannot be copied.
        let database = &mut open(config);
        let ada = account::password_of(database, "ada").expect("read");
        let (ada, stored) = ada.expect("there is one");
        let begun = account::sign_in(database, ada, &stored, None, &Given::none(), "test");
        begun.expect("signed in").tokens
    };

    let dump = container.as_deref().map(|container| {
        let words = ["pg_dump", "--format=custom"];
        tool(container, config, &words, &[])
    });
    if dump.is_none() {
        maker
            .batch("CREATE DATABASE duydas_p_restored_2 TEMPLATE duydas_p_restored")
            .expect("a copy");
    }
    let renewed = |token: &Token, attempt| {
        account::refresh(&mut open(config), token, &Attempt::new([attempt; 16]))
    };
    let later = renewed(&tokens.refresh, 1).expect("it is the session's");
    // The same database goes on as before, and what is written now will be lost.
    let server = Serving::new(&mut program(config));
    say(&server, &["üç"], 3);
    assert_eq!(
        read_on(&server, &old, channel, 2),
        (old.clone(), "üç".to_owned())
    );
    drop(server);

    let mut restore = || {
        maker
            .batch("DROP DATABASE duydas_p_restored WITH (FORCE)")
            .expect("lost");
        if let (Some(container), Some(dump)) = (&container, &dump) {
            maker
                .batch("CREATE DATABASE duydas_p_restored")
                .expect("a database");
            tool(container, config, &["pg_restore", "--exit-on-error"], dump);
        } else {
            maker
                .batch("CREATE DATABASE duydas_p_restored TEMPLATE duydas_p_restored_2")
                .expect("restored");
        }
    };
    restore();
    // The backup does not know a token that came after it.
    assert!(matches!(
        renewed(&later.refresh, 2),
        Err(AccountError::Reused(_))
    ));
    let server = Serving::new(&mut program(config));
    // By now the logs have grown past where the client was.
    say(&server, &["başka", "dört"], 4);
    let (new, first) = read_on(&server, &old, channel, 3);
    assert_ne!(new, old);
    assert_eq!(first, "all to 4", "its third message is not the one of now");
    assert_eq!(
        read_on(&server, &new, channel, 3),
        (new.clone(), "dört".to_owned())
    );

    // Files that were put back look like the database they are of, so the operator says it.
    assert!(refused(config, &["restored"], "").contains("stop it first"));
    drop(server);
    done(config, &["restored"], "");
    let server = Serving::new(&mut program(config));
    let (newest, first) = read_on(&server, &new, channel, 3);
    assert!(newest != new && newest != old);
    assert_eq!(first, "all to 4");

    // Its clients would go on from where they were in the logs that are gone.
    restore();
    gives_up(server, "a backup was restored");
    let server = Serving::new(&mut program(config));
    let (last, first) = read_on(&server, &newest, channel, 1);
    assert!(![&old, &new, &newest].contains(&&last));
    assert_eq!(first, "all to 2");
    drop(server);

    // One from before an upgrade: no server may serve it with its old name.
    open(config)
        .batch(
            "DROP TABLE file_pieces, files, file_room, reactions, reaction_events, logs, invites, invite_channels, roles, user_roles, deletions,
                 moderation, recovery_codes, authenticators;
             ALTER TABLE users DROP COLUMN banned_at, DROP COLUMN banned_by;
             ALTER TABLE channels DROP COLUMN made_by;
             ALTER TABLE messages DROP COLUMN deleted_at, DROP COLUMN deleted_by,
                 DROP COLUMN reply_to, DROP COLUMN words, ALTER COLUMN content SET NOT NULL;
             DROP INDEX messages_created_at_channel_id_sequence_idx;
             DELETE FROM public.duydas_migrations WHERE version >= 4",
        )
        .expect("older");
    done(config, &["restored"], "");
}
