//! What the tests that need a database share.

#![allow(
    dead_code,
    unused_imports,
    unused_macros,
    reason = "each test program uses a part"
)]

pub(crate) mod codes;
pub(crate) mod wire;

use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use duydas_core::permissions::Permissions;
use duydas_postgres::{Config, Connection, Host, Password};
use duydas_server::account;
use duydas_server::password::Stored;
use duydas_server::store::{self, Draft, Sent, StoreError};

/// More than a busy computer needs, so that a test fails and does not hang.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

/// What everyone may do until someone decides otherwise.
pub(crate) const AT_FIRST: Permissions = Permissions::from_bits_retain(
    Permissions::SEND_MESSAGES.bits()
        | Permissions::ATTACH_FILES.bits()
        | Permissions::CONNECT.bits()
        | Permissions::SPEAK.bits(),
);

pub(crate) fn config() -> Option<Config> {
    let place = std::env::var("DUYDAS_TEST_POSTGRES");
    assert!(
        place.is_ok() || std::env::var_os("DUYDAS_REQUIRE_POSTGRES").is_none(),
        "DUYDAS_TEST_POSTGRES is missing"
    );
    let place = place.ok()?;
    let parts: Vec<&str> = place.split(' ').collect();
    let [host, port, user, database] = parts[..] else {
        panic!("DUYDAS_TEST_POSTGRES is not four words");
    };
    let port = port.parse().expect("a port");
    let mut config = Config::new(Host::Tcp(host.to_owned(), port), user, database);
    let password = std::env::var("DUYDAS_TEST_POSTGRES_PASSWORD");
    config.password = password.ok().map(Password::new);
    Some(config)
}

pub(crate) fn open(config: &Config) -> Connection {
    Connection::open(config).expect("a connection")
}

/// Runs a test in a database of its own, which has the server's tables.
macro_rules! in_database {
    ($name:literal, |$config:ident| $test:block) => {
        if let Some(mut $config) = $crate::common::config() {
            // Dropping a database can take long, as it writes everything to the disk.
            let mut slow = $config.clone();
            slow.statement_within = $crate::common::PATIENCE;
            let mut maker = $crate::common::open(&slow);
            let drop = concat!("DROP DATABASE IF EXISTS ", $name, " WITH (FORCE)");
            maker.batch(drop).expect("none");
            let create = concat!("CREATE DATABASE ", $name);
            maker.batch(create).expect("a database");
            $config.database = $name.to_owned();
            let made = duydas_postgres::migrate(&mut $crate::common::open(&$config), duydas_server::store::MIGRATIONS).expect("the tables");
            assert_eq!(made, duydas_server::store::MIGRATIONS.len());
            let $config = &$config;
            $test
            maker.batch(drop).expect("none");
        }
    };
}

/// Waits until someone waits for a lock in the database, whom `sql` counts.
pub(crate) fn waiting(config: &Config, sql: &'static str) {
    let watcher = &mut open(config);
    let start = Instant::now();
    while start.elapsed() < PATIENCE {
        let rows = watcher.query(sql, &[]).expect("rows");
        if rows.get(0).expect("a row").get::<i64>(0).expect("a number") > 0 {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("nobody waited");
}

pub(crate) use in_database;

/// Has each change of who is in a channel fail when it is committed.
pub(crate) const NO_COMMIT: &str = "CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql
         AS 'BEGIN RAISE EXCEPTION ''not now''; END';
     CREATE CONSTRAINT TRIGGER late AFTER INSERT OR DELETE ON channel_members
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail()";

/// A user of whom only the number matters.
pub(crate) fn name_of(connection: &mut Connection, user: i64) -> String {
    let sql = "SELECT name FROM users WHERE id = $1";
    let rows = connection.query(sql, &[user.into()]).expect("rows");
    rows.get(0).expect("a row").get(0).expect("a name")
}

pub(crate) fn user(connection: &mut Connection) -> i64 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("user-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    account::create(connection, &name, &Stored::new("none".to_owned())).expect("a user")
}

/// Sends a message that may answer another one.
pub(crate) fn reply(
    connection: &mut Connection,
    author: i64,
    channel: i64,
    send_id: [u8; 16],
    content: &str,
    reply_to: Option<i64>,
    longest: usize,
) -> Result<Sent, StoreError> {
    let draft = Draft {
        author,
        channel,
        send_id,
        content,
        reply_to,
        files: &[],
    };
    store::send(connection, draft, longest).map(|(sent, _)| sent)
}
