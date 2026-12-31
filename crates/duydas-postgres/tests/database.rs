//! Against a real database, which the environment names. `.github/scripts/postgres.sh` starts some
//! and runs these tests on them.
//!
//! - `DUYDAS_TEST_POSTGRES`: `host port user database`, where the host can be the folder of a Unix
//!   socket. Without it, these tests pass without doing anything.
//! - `DUYDAS_TEST_POSTGRES_PASSWORD`: that user's password, which the database has to ask for. The
//!   user has to be a superuser.
//! - `DUYDAS_TEST_POSTGRES_AUTHORITY`: a file with the authority of the database's certificate.
//!   With it, the connections use TLS.
//! - `DUYDAS_REQUIRE_POSTGRES`: if it is set, a missing `DUYDAS_TEST_POSTGRES` is a failure.
//!
//! They make and drop tables and a database, so they are not for one that is in use.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use duydas_net::base64;
use duydas_net::tls::ClientConfig;
use duydas_postgres::{
    Config, Connection, Error, Host, Isolation, Migration, MigrationError, Options, Param,
    Password, Pool, Refused, migrate,
};
use duydas_sys::crypto;

fn config() -> Option<Config> {
    let required = std::env::var_os("DUYDAS_REQUIRE_POSTGRES").is_some();
    let place = std::env::var("DUYDAS_TEST_POSTGRES");
    assert!(
        place.is_ok() || !required,
        "DUYDAS_TEST_POSTGRES is missing"
    );
    let place = place.ok()?;
    let parts: Vec<&str> = place.split(' ').collect();
    let [host, port, user, database] = parts[..] else {
        panic!("DUYDAS_TEST_POSTGRES is not four words");
    };
    let host = match host {
        #[cfg(unix)]
        path if path.starts_with('/') => Host::Unix(format!("{path}/.s.PGSQL.{port}").into()),
        name => Host::Tcp(name.to_owned(), port.parse().expect("a port")),
    };
    let mut config = Config::new(host, user, database);
    let password = std::env::var("DUYDAS_TEST_POSTGRES_PASSWORD");
    config.password = password.ok().map(Password::new);
    config.tls = std::env::var_os("DUYDAS_TEST_POSTGRES_AUTHORITY").map(|file| {
        let file = std::fs::read(file).expect("the authority's file");
        Arc::new(
            ClientConfig::new(&file)
                .expect("an authority")
                .for_postgresql()
                .expect("a protocol"),
        )
    });
    Some(config)
}

/// Runs a test on a connection of its own, if there is a database.
fn with(test: impl FnOnce(&mut Connection, &Config)) {
    if let Some(config) = config() {
        test(&mut open(&config), &config);
    }
}

fn open(config: &Config) -> Connection {
    Connection::open(config).expect("a connection")
}

fn code<T>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Database(error)) => error.code().to_owned(),
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("no error"),
    }
}

/// The only value of the only row.
macro_rules! one {
    ($connection:expr, $sql:expr, [$($value:expr),*], $type:ty) => {{
        let rows = $connection.query($sql, &[$($value.into()),*]).expect("rows");
        assert_eq!(rows.len(), 1);
        rows.get(0).expect("a row").get::<$type>(0).expect("a value")
    }};
}

#[test]
fn values_come_back() {
    with(|connection, _| {
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(one!(connection, "SELECT $1::bigint", [value], i64), value);
        }
        for value in [i32::MIN, -1, i32::MAX] {
            assert_eq!(one!(connection, "SELECT $1::integer", [value], i32), value);
            let wide = one!(connection, "SELECT $1::integer", [value], i64);
            assert_eq!(wide, i64::from(value));
        }
        for value in [i16::MIN, 7, i16::MAX] {
            assert_eq!(one!(connection, "SELECT $1::smallint", [value], i16), value);
            let wide = one!(connection, "SELECT $1::smallint", [value], i32);
            assert_eq!(wide, i32::from(value));
        }
        for value in [true, false] {
            assert_eq!(one!(connection, "SELECT $1::boolean", [value], bool), value);
        }
        for value in [0.0, -1.5, f64::MAX, f64::INFINITY] {
            let sql = "SELECT $1::double precision";
            assert_eq!(
                one!(connection, sql, [value], f64).to_bits(),
                value.to_bits()
            );
        }
        let long = "ğ".repeat(1_000_000);
        for value in [
            "",
            "Merhaba Duydaş",
            "'; DROP TABLE a; --",
            "日本語\n\u{1F600}",
            &long,
        ] {
            assert!(one!(connection, "SELECT $1::text", [value], String) == value);
            assert!(one!(connection, "SELECT $1::varchar", [value], String) == value);
        }
        // What the database sees is the same text.
        let length = one!(connection, "SELECT length($1)", ["Duydaş"], i32);
        assert_eq!(length, 6);
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(
            one!(connection, "SELECT $1::bytea", [&bytes], Vec<u8>),
            bytes
        );
        let id = *b"0123456789abcdef";
        assert_eq!(one!(connection, "SELECT $1::uuid", [id], [u8; 16]), id);
        let text = one!(connection, "SELECT $1::uuid::text", [id], String);
        assert_eq!(text, "30313233-3435-3637-3839-616263646566");
        for value in [&[][..], &[1], &[-5, i64::MAX, 0]] {
            let back = one!(connection, "SELECT $1::bigint[]", [value], Vec<i64>);
            assert_eq!(back, value);
        }
        let sql = "SELECT count(*) FROM generate_series(1, 10) AS n WHERE n = ANY($1::bigint[])";
        assert_eq!(one!(connection, sql, [&[2_i64, 4, 11][..]], i64), 2);
    });
}

#[test]
fn times_come_back() {
    with(|connection, _| {
        let at = |seconds, micros: u32| UNIX_EPOCH + Duration::new(seconds, micros * 1000);
        for (time, text) in [
            (at(0, 0), "1970-01-01 00:00:00+00"),
            (at(946_684_800, 0), "2000-01-01 00:00:00+00"),
            (at(946_684_799, 999_999), "1999-12-31 23:59:59.999999+00"),
            (at(1_797_897_600, 123_456), "2026-12-22 00:00:00.123456+00"),
            (
                UNIX_EPOCH - Duration::from_secs(86_400),
                "1969-12-31 00:00:00+00",
            ),
        ] {
            let sql = "SELECT $1::timestamptz::text";
            assert_eq!(one!(connection, sql, [time], String), text);
            let back = one!(connection, "SELECT $1::timestamptz", [time], SystemTime);
            assert_eq!(back, time);
        }
        // Cut to microseconds, before 2000 too, where rounding to zero would go up.
        let time = UNIX_EPOCH + Duration::new(946_684_799, 999_999_500);
        let back = one!(connection, "SELECT $1::timestamptz", [time], SystemTime);
        assert_eq!(back, at(946_684_799, 999_999));
        let now = one!(connection, "SELECT now()", [], SystemTime);
        let apart = now.duration_since(SystemTime::now());
        let apart = apart.unwrap_or_else(|before| before.duration());
        assert!(apart < Duration::from_secs(60), "{apart:?}");
        let rows = connection.query("SELECT 'infinity'::timestamptz", &[]);
        let rows = rows.expect("a row");
        let time = rows.get(0).expect("a row").get::<SystemTime>(0);
        assert!(matches!(time, Err(Error::Value(_))));
    });
}

#[test]
fn values_have_to_fit() {
    with(|connection, _| {
        let none = one!(
            connection,
            "SELECT $1::text",
            [None::<&str>],
            Option<String>
        );
        assert_eq!(none, None);
        let some = one!(connection, "SELECT $1::text", [Some("a")], Option<String>);
        assert_eq!(some.as_deref(), Some("a"));

        let wrong: [(&'static str, Param<'_>); 5] = [
            ("SELECT $1::integer", (i64::from(i32::MAX) + 1).into()),
            ("SELECT $1::smallint", 40_000.into()),
            ("SELECT $1::text", 1.into()),
            ("SELECT $1::bigint", "1".into()),
            ("SELECT $1::text", "a\0b".into()),
        ];
        for (sql, value) in wrong {
            let failed = connection.query(sql, &[value]);
            assert!(matches!(failed, Err(Error::Value(_))), "{sql} {failed:?}");
        }
        for values in [&[][..], &[1.into(), 2.into()]] {
            let failed = connection.query("SELECT $1::bigint", values);
            assert!(matches!(failed, Err(Error::Count)));
        }
        let rows = connection.query("SELECT 1::bigint, NULL::bigint", &[]);
        let rows = rows.expect("a row");
        let row = rows.get(0).expect("a row");
        assert!(matches!(row.get::<i32>(0), Err(Error::Value(_))));
        assert!(matches!(row.get::<&str>(0), Err(Error::Value(_))));
        assert!(matches!(row.get::<&[u8]>(0), Err(Error::Value(_))));
        assert!(matches!(row.get::<i64>(1), Err(Error::Value(_))));
        assert_eq!(row.get::<Option<i64>>(1).expect("nothing"), None);
        assert!(matches!(row.get::<i64>(2), Err(Error::Count)));
        assert!(rows.get(1).is_none());
        // None of that hurt the connection.
        assert_eq!(one!(connection, "SELECT 1", [], i32), 1);
    });
}

#[test]
fn rows_are_counted_and_read() {
    with(|connection, _| {
        let create = "CREATE TEMP TABLE people (id bigint PRIMARY KEY, name text NOT NULL)";
        connection.batch(create).expect("a table");
        let insert = "INSERT INTO people SELECT n, 'person ' || n FROM generate_series(1, $1) AS n";
        assert_eq!(
            connection.execute(insert, &[1000.into()]).expect("rows"),
            1000
        );
        let rows = connection.query("SELECT id, name FROM people ORDER BY id", &[]);
        let rows = rows.expect("rows");
        assert_eq!((rows.len(), rows.affected()), (1000, 1000));
        for (row, id) in rows.iter().zip(1_i64..) {
            assert_eq!(row.get::<i64>(0).expect("a number"), id);
            assert_eq!(row.get::<&str>(1).expect("a name"), format!("person {id}"));
        }
        let update = "UPDATE people SET name = $1 WHERE id <= $2";
        let changed = connection.execute(update, &["x".into(), 10.into()]);
        assert_eq!(changed.expect("rows"), 10);
        let name = "SELECT name FROM people WHERE id = $1";
        let mut find = |id: i64| {
            let found = connection.query_optional(name, &[id.into()], |row| row.get::<String>(0));
            found.expect("an answer")
        };
        assert_eq!(find(1).as_deref(), Some("x"));
        assert_eq!(find(1001), None);
        let more = connection.query_optional("SELECT id FROM people", &[], |row| row.get::<i64>(0));
        assert!(matches!(more, Err(Error::Count)));
        let deleted = connection.execute("DELETE FROM people WHERE id > 990", &[]);
        assert_eq!(deleted.expect("rows"), 10);
        assert_eq!(connection.execute("", &[]).expect("nothing"), 0);
    });
}

#[test]
fn the_databases_errors_are_told() {
    with(|connection, _| {
        let create = "CREATE TEMP TABLE users (email text CONSTRAINT one_each UNIQUE)";
        connection.batch(create).expect("a table");
        let insert = "INSERT INTO users VALUES ($1)";
        let values = ["someone@example.com".into()];
        connection.execute(insert, &values).expect("a row");
        let Err(error) = connection.execute(insert, &values) else {
            panic!("it is there twice");
        };
        let told = error.database().expect("the database's error");
        assert_eq!((told.code(), told.constraint()), ("23505", "one_each"));
        assert_eq!(told.table(), "users");
        assert!(told.detail().contains("someone@example.com") && !told.is_fatal());
        // The value is in the detail, and stays there.
        assert!(!format!("{error} {error:?}").contains("someone"));

        assert_eq!(code(connection.query("SELECT FROM WHERE", &[])), "42601");
        assert_eq!(
            code(connection.query("SELECT * FROM nothing", &[])),
            "42P01"
        );
        assert_eq!(code(connection.batch("SELECT 1; SELECT 1/0")), "22012");
        assert_eq!(code(connection.query("SELECT 1; SELECT 2", &[])), "42601");
        assert_eq!(one!(connection, "SELECT count(*) FROM users", [], i64), 1);
    });
}

#[test]
fn transactions_are_whole() {
    with(|connection, config| {
        connection
            .batch("CREATE TABLE IF NOT EXISTS duydas_whole (n bigint); TRUNCATE duydas_whole")
            .expect("a table");
        let insert = "INSERT INTO duydas_whole VALUES ($1)";
        let count = "SELECT count(*) FROM duydas_whole";
        let mut other = open(config);

        let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        transaction.execute(insert, &[1.into()]).expect("a row");
        assert_eq!(one!(transaction, count, [], i64), 1);
        assert_eq!(one!(other, count, [], i64), 0);
        transaction.commit().expect("a commit");
        assert_eq!(one!(other, count, [], i64), 1);

        // Dropped, rolled back, and failed.
        let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        transaction.execute(insert, &[2.into()]).expect("a row");
        drop(transaction);
        let mut transaction = connection.begin(Isolation::Serializable).expect("one");
        transaction.execute(insert, &[3.into()]).expect("a row");
        transaction.rollback().expect("a rollback");
        let mut transaction = connection.begin(Isolation::RepeatableRead).expect("one");
        transaction.execute(insert, &[4.into()]).expect("a row");
        assert_eq!(code(transaction.query("SELECT 1/0", &[])), "22012");
        assert_eq!(code(transaction.query("SELECT 1", &[])), "25P02");
        assert!(matches!(transaction.commit(), Err(Error::RolledBack)));
        assert!(connection.is_open());
        assert_eq!(one!(connection, count, [], i64), 1);
        connection
            .batch("DROP TABLE duydas_whole")
            .expect("no table");
    });
}

#[test]
fn isolation_is_as_asked() {
    with(|connection, _| {
        for (isolation, name) in [
            (Isolation::ReadCommitted, "read committed"),
            (Isolation::RepeatableRead, "repeatable read"),
            (Isolation::Serializable, "serializable"),
        ] {
            let mut transaction = connection.begin(isolation).expect("a transaction");
            let sql = "SELECT current_setting('transaction_isolation')";
            assert_eq!(one!(transaction, sql, [], String), name);
        }
    });
}

#[test]
fn conflicts_are_told_apart() {
    with(|connection, config| {
        connection
            .batch(
                "DROP TABLE IF EXISTS duydas_conflict; CREATE TABLE duydas_conflict (n bigint);
                 INSERT INTO duydas_conflict VALUES (1)",
            )
            .expect("a table");
        let mut other = open(config);
        let mut transaction = connection.begin(Isolation::RepeatableRead).expect("one");
        let read = "SELECT n FROM duydas_conflict";
        assert_eq!(one!(transaction, read, [], i64), 1);
        let update = "UPDATE duydas_conflict SET n = n + 1";
        other.execute(update, &[]).expect("an update");
        let error = transaction.execute(update, &[]).expect_err("a conflict");
        assert!(error.is_conflict(), "{error}");
        drop(transaction);
        assert_eq!(connection.execute(update, &[]).expect("an update"), 1);
        let error = connection.query("SELECT 1/0", &[]).expect_err("an error");
        assert!(!error.is_conflict());
        connection
            .batch("DROP TABLE duydas_conflict")
            .expect("no table");
    });
}

/// The transaction has to be the one that `begin` made.
#[test]
fn a_statement_cannot_begin_or_end_a_transaction() {
    with(|_, config| {
        for sql in ["BEGIN", "START TRANSACTION"] {
            let mut connection = open(config);
            let failed = connection.execute(sql, &[]);
            assert!(matches!(failed, Err(Error::Unsupported(_))), "{failed:?}");
            assert!(!connection.is_open());
            assert!(matches!(
                connection.query("SELECT 1", &[]),
                Err(Error::Closed)
            ));
        }
        for sql in ["COMMIT", "ROLLBACK"] {
            let mut connection = open(config);
            let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
            let failed = transaction.execute(sql, &[]);
            assert!(matches!(failed, Err(Error::Unsupported(_))), "{failed:?}");
            assert!(matches!(transaction.commit(), Err(Error::Closed)));
            let mut transaction = open(config);
            let mut transaction = transaction.begin(Isolation::ReadCommitted).expect("one");
            assert!(matches!(transaction.batch(sql), Err(Error::Unsupported(_))));
        }
        // The database is where it was after these, but not in the same transaction.
        for sql in ["COMMIT AND CHAIN", "ROLLBACK AND CHAIN", "BEGIN"] {
            let mut connection = open(config);
            let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
            let failed = transaction.execute(sql, &[]);
            assert!(
                matches!(failed, Err(Error::Unsupported(_))),
                "{sql} {failed:?}"
            );
            drop(transaction);
            assert!(!connection.is_open());
        }
        for sql in ["COMMIT", "ROLLBACK", "BEGIN; SELECT 1; COMMIT"] {
            let mut connection = open(config);
            let failed = connection.batch(sql);
            assert!(
                matches!(failed, Err(Error::Unsupported(_))),
                "{sql} {failed:?}"
            );
            assert!(!connection.is_open());
        }
        let mut connection = open(config);
        let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
        let failed = transaction.batch("COMMIT; BEGIN");
        assert!(matches!(failed, Err(Error::Unsupported(_))), "{failed:?}");
        let mut connection = open(config);
        let failed = connection.batch("COPY (SELECT 1) TO STDOUT");
        assert!(matches!(failed, Err(Error::Unsupported("COPY"))));
        let mut connection = open(config);
        let failed = connection.query("COPY (SELECT 1) TO STDOUT", &[]);
        assert!(
            matches!(failed, Err(Error::Unsupported("COPY"))),
            "{failed:?}"
        );
    });
}

#[test]
fn a_statement_has_its_time() {
    let Some(mut config) = config() else { return };
    config.statement_within = Duration::from_secs(1);
    config.lock_within = Duration::from_millis(100);
    let mut connection = open(&config);
    let started = Instant::now();
    assert_eq!(code(connection.query("SELECT pg_sleep(30)", &[])), "57014");
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(900) && took < Duration::from_secs(10));

    let lock = "SELECT pg_advisory_xact_lock(7163)";
    let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
    transaction.query(lock, &[]).expect("a lock");
    let mut other = open(&config);
    assert_eq!(code(other.query(lock, &[])), "55P03");
    assert!(other.is_open());
}

#[test]
fn a_connection_that_the_database_closed_is_noticed() {
    with(|connection, config| {
        let mut other = open(config);
        assert!(other.check());
        let id = one!(other, "SELECT pg_backend_pid()", [], i32);
        assert!(other.check());
        let end = "SELECT pg_terminate_backend($1)";
        assert!(one!(connection, end, [id], bool));
        thread::sleep(Duration::from_millis(300));
        assert!(!other.check() && !other.is_open());
        assert!(matches!(other.query("SELECT 1", &[]), Err(Error::Closed)));

        // In the middle of a statement.
        let mut other = open(config);
        let id = one!(other, "SELECT pg_backend_pid()", [], i32);
        let thread = thread::spawn(move || {
            let failed = other.query("SELECT pg_sleep(30)", &[]);
            (failed.expect_err("an error"), other.is_open())
        });
        thread::sleep(Duration::from_millis(300));
        assert!(one!(connection, end, [id], bool));
        let (error, is_open) = thread.join().expect("the thread");
        let error = error.database().expect("the database's error");
        assert!(error.code() == "57P01" && error.is_fatal() && !is_open);
    });
}

#[test]
fn a_result_has_a_limit() {
    let Some(mut config) = config() else { return };
    config.result = 1_000_000;
    let mut connection = open(&config);
    let sql = "SELECT repeat('x', $1) FROM generate_series(1, $2)";
    let rows = connection.query(sql, &[100_000.into(), 9.into()]);
    assert_eq!(rows.expect("rows").len(), 9);
    // The last has nearly only rows.
    for (length, count) in [(100_000, 11), (3_000_000, 1), (0, 200_000)] {
        let mut connection = open(&config);
        let failed = connection.query(sql, &[length.into(), count.into()]);
        assert!(matches!(failed, Err(Error::TooLarge)), "{length} {count}");
        assert!(!connection.is_open());
    }
}

/// The locks of a transaction whose connection failed do not stay, though someone keeps it.
#[test]
fn a_failed_transaction_gives_its_locks_back() {
    let Some(mut config) = config() else { return };
    config.result = 1000;
    config.lock_within = Duration::from_secs(10);
    let lock = "SELECT pg_advisory_xact_lock(7164)";
    let mut kept = open(&config);
    let mut transaction = kept.begin(Isolation::ReadCommitted).expect("one");
    transaction.query(lock, &[]).expect("a lock");
    let large = transaction.query("SELECT repeat('x', 5000)", &[]);
    assert!(matches!(large, Err(Error::TooLarge)), "{large:?}");
    drop(transaction);
    open(&config).query(lock, &[]).expect("the lock is free");
    assert!(!kept.is_open());
}

/// A prepared statement whose columns change is refused once, and then prepared again.
#[test]
fn a_changed_table_heals() {
    with(|connection, _| {
        let create = "CREATE TEMP TABLE changing (a bigint); INSERT INTO changing VALUES (1)";
        connection.batch(create).expect("a table");
        let read = "SELECT * FROM changing";
        assert_eq!(connection.query(read, &[]).expect("a row").len(), 1);
        let alter = "ALTER TABLE changing ADD COLUMN b text DEFAULT 'new'";
        connection.batch(alter).expect("a column");
        assert_eq!(code(connection.query(read, &[])), "0A000");
        let rows = connection.query(read, &[]).expect("a row");
        assert_eq!(
            rows.get(0).expect("a row").get::<&str>(1).expect("b"),
            "new"
        );
        let sql = "SELECT count(*) FROM pg_prepared_statements WHERE statement = $1";
        assert_eq!(one!(connection, sql, [read], i64), 1);
    });
}

/// The types of a statement's values are those of when it was prepared.
#[test]
fn a_changed_column_heals() {
    with(|connection, _| {
        let create = "CREATE TEMP TABLE turning (a integer, b text)";
        connection.batch(create).expect("a table");
        let (number, text) = (
            "INSERT INTO turning (a) VALUES ($1)",
            "INSERT INTO turning (b) VALUES ($1)",
        );
        let large = 5_000_000_000_i64;
        connection.execute(number, &[1.into()]).expect("a row");
        connection.execute(text, &["a".into()]).expect("a row");
        let failed = connection.execute(number, &[large.into()]);
        assert!(matches!(failed, Err(Error::Value(_))), "{failed:?}");
        connection
            .batch(
                "DELETE FROM turning; ALTER TABLE turning ALTER a TYPE bigint,
                 ALTER b TYPE uuid USING b::uuid",
            )
            .expect("other types");
        assert_eq!(
            connection.execute(number, &[large.into()]).expect("a row"),
            1
        );
        let id = [7; 16];
        assert_eq!(connection.execute(text, &[id.into()]).expect("a row"), 1);
        // A comparison that has no sense any more is refused by the database, once.
        let find = "SELECT count(*) FROM turning WHERE b = $1";
        let none = [None::<&str>.into()];
        connection.query(find, &none).expect("a row");
        connection
            .batch("ALTER TABLE turning ALTER b TYPE text")
            .expect("another type");
        assert_eq!(code(connection.query(find, &none)), "42883");
        assert_eq!(connection.query(find, &none).expect("a row").len(), 1);
    });
}

/// A transaction that is neither ended nor dropped would take in what comes after it.
#[test]
fn a_forgotten_transaction_is_noticed() {
    with(|_, config| {
        for begin in [true, false] {
            let mut connection = open(config);
            std::mem::forget(connection.begin(Isolation::ReadCommitted).expect("one"));
            let failed = if begin {
                connection.begin(Isolation::ReadCommitted).map(|_| ())
            } else {
                connection.batch("SELECT 1")
            };
            assert!(matches!(failed, Err(Error::Unsupported(_))), "{failed:?}");
            assert!(!connection.is_open());
        }
    });
}

/// What the database says without being asked does not disturb.
#[test]
fn notices_are_passed_over() {
    with(|connection, _| {
        connection.batch("LISTEN duydas_test").expect("to listen");
        connection
            .batch("DO $$ BEGIN RAISE WARNING 'careful'; END $$; NOTIFY duydas_test, 'hello'")
            .expect("a warning");
        assert!(connection.check());
        let set = "SELECT set_config('TimeZone', 'Asia/Tokyo', false)";
        assert_eq!(one!(connection, set, [], String), "Asia/Tokyo");
        assert_eq!(one!(connection, "SELECT 1", [], i32), 1);
    });
}

#[test]
fn signing_in_can_fail() {
    let Some(config) = config() else { return };
    let mut wrong = config.clone();
    let mut other = [0; 18];
    crypto::fill_random(&mut other).expect("random bytes");
    wrong.password = Some(Password::new(base64::encode(&other)));
    assert_eq!(code(Connection::open(&wrong)), "28P01");
    wrong.password = None;
    assert!(matches!(
        Connection::open(&wrong),
        Err(Error::Authentication(_))
    ));
    let mut wrong = config.clone();
    wrong.database = "nothing".to_owned();
    assert_eq!(code(Connection::open(&wrong)), "3D000");
    wrong.database = String::new();
    assert!(matches!(Connection::open(&wrong), Err(Error::Config(_))));

    // A database in another encoding would refuse some of what people write.
    let mut connection = open(&config);
    connection
        .batch("DROP DATABASE IF EXISTS duydas_latin")
        .expect("none");
    connection
        .batch("CREATE DATABASE duydas_latin ENCODING 'LATIN1' LOCALE 'C' TEMPLATE template0")
        .expect("a database");
    let mut latin = config.clone();
    latin.database = "duydas_latin".to_owned();
    assert!(matches!(
        Connection::open(&latin),
        Err(Error::Unsupported(_))
    ));
    thread::sleep(Duration::from_millis(100));
    connection
        .batch("DROP DATABASE duydas_latin")
        .expect("none");
}

#[test]
fn many_connections_work_side_by_side() {
    let Some(config) = config() else { return };
    let table = "DROP TABLE IF EXISTS duydas_order;
         CREATE TABLE duydas_order (channel bigint PRIMARY KEY, last bigint NOT NULL);
         CREATE TABLE IF NOT EXISTS duydas_log (channel bigint, at bigint, PRIMARY KEY (channel, at));
         TRUNCATE duydas_log; INSERT INTO duydas_order VALUES (1, 0)";
    let mut connection = open(&config);
    connection.batch(table).expect("the tables");
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let mut connection = open(&config);
                for _ in 0..50 {
                    let mut transaction = connection.begin(Isolation::ReadCommitted).expect("one");
                    let next =
                        "UPDATE duydas_order SET last = last + 1 WHERE channel = $1 RETURNING last";
                    let at = one!(transaction, next, [1], i64);
                    let insert = "INSERT INTO duydas_log VALUES ($1, $2)";
                    transaction
                        .execute(insert, &[1.into(), at.into()])
                        .expect("a row");
                    transaction.commit().expect("a commit");
                }
            });
        }
    });
    let sql = "SELECT count(*) = 400 AND min(at) = 1 AND max(at) = 400 FROM duydas_log";
    assert!(one!(connection, sql, [], bool));
    connection
        .batch("DROP TABLE duydas_order, duydas_log")
        .expect("no tables");
}

/// Runs a test in a database of its own, whose tables no other test brings up to date.
macro_rules! in_database {
    ($name:literal, |$open:ident| $test:block) => {
        with(|connection, config| {
            let drop = concat!("DROP DATABASE IF EXISTS ", $name, " WITH (FORCE)");
            connection.batch(drop).expect("none");
            let create = concat!("CREATE DATABASE ", $name);
            connection.batch(create).expect("a database");
            let mut own = config.clone();
            own.database = $name.to_owned();
            let $open = |change: fn(&mut Config)| {
                let mut config = own.clone();
                change(&mut config);
                open(&config)
            };
            $test
            connection.batch(drop).expect("none");
        });
    };
}

const FIRST: Migration = Migration {
    name: "people",
    sql: "CREATE TABLE people (id bigint PRIMARY KEY);
        INSERT INTO people VALUES (1), (2);",
};
const SECOND: Migration = Migration {
    name: "names",
    sql: "ALTER TABLE people ADD name text NOT NULL DEFAULT 'biri'",
};

#[test]
fn tables_are_brought_up_to_date() {
    in_database!("duydas_m_up", |open| {
        let mut connection = open(|_| {});
        assert!(matches!(migrate(&mut connection, &[]), Ok(0)));
        assert!(matches!(migrate(&mut connection, &[FIRST]), Ok(1)));
        assert!(matches!(migrate(&mut connection, &[FIRST]), Ok(0)));
        assert!(matches!(
            migrate(&mut open(|_| {}), &[FIRST, SECOND]),
            Ok(1)
        ));
        assert!(matches!(migrate(&mut connection, &[FIRST, SECOND]), Ok(0)));
        let people = "SELECT count(*) FROM people WHERE name = 'biri'";
        assert_eq!(one!(connection, people, [], i64), 2);
        let names = "SELECT string_agg(version || ' ' || name, ', ' ORDER BY version)
            FROM duydas_migrations";
        let names = one!(connection, names, [], String);
        assert_eq!(names, "1 people, 2 names");
        // Another name changes nothing, and other statements do.
        let renamed = Migration {
            name: "persons",
            ..FIRST
        };
        let same = migrate(&mut connection, &[renamed, SECOND]);
        assert!(matches!(same, Ok(0)), "{same:?}");
        let other = Migration {
            sql: "CREATE TABLE people (id bigint)",
            ..FIRST
        };
        let changed = migrate(&mut connection, &[other, SECOND]);
        assert!(matches!(changed, Err(MigrationError::Changed(1))));
        let changed = migrate(&mut connection, &[FIRST, other]);
        assert!(matches!(changed, Err(MigrationError::Changed(2))));
        // A program that is older than the tables.
        let newer = migrate(&mut connection, &[FIRST]);
        assert!(matches!(newer, Err(MigrationError::Newer(2))));
        // One that is missing in the middle.
        connection
            .execute("DELETE FROM duydas_migrations WHERE version = 1", &[])
            .expect("deleted");
        let missing = migrate(&mut connection, &[FIRST, SECOND]);
        assert!(matches!(missing, Err(MigrationError::Changed(1))));
        let newer = migrate(&mut connection, &[FIRST]);
        assert!(matches!(newer, Err(MigrationError::Newer(2))));
        // Also if the two do the same.
        let missing = migrate(&mut connection, &[SECOND, SECOND]);
        assert!(matches!(missing, Err(MigrationError::Changed(1))));
        assert!(connection.is_open());
    });
}

#[test]
fn a_change_that_fails_leaves_nothing() {
    in_database!("duydas_m_fail", |open| {
        let mut connection = open(|_| {});
        let wrong = Migration {
            name: "wrong",
            sql: "CREATE TABLE half (id bigint); INSERT INTO people VALUES (1)",
        };
        let failed = migrate(&mut connection, &[FIRST, wrong]);
        let Err(MigrationError::Failed(Some(2), error)) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(code(Err::<(), _>(error)), "23505");
        let half = "SELECT to_regclass('half') IS NULL";
        assert!(one!(connection, half, [], bool));
        // The first one stays, and the second can be put right.
        assert!(matches!(migrate(&mut connection, &[FIRST, SECOND]), Ok(1)));
        // One that ends the transaction by itself has escaped from it by the time that is noticed.
        let escape = Migration {
            name: "escape",
            sql: "CREATE TABLE stays (id bigint); COMMIT",
        };
        let failed = migrate(&mut connection, &[FIRST, SECOND, escape]);
        assert!(
            matches!(
                failed,
                Err(MigrationError::Failed(Some(3), Error::Unsupported(_)))
            ),
            "{failed:?}"
        );
        assert!(!connection.is_open());
        let stays = "SELECT to_regclass('stays') IS NOT NULL";
        assert!(one!(open(|_| {}), stays, [], bool));
        let count = "SELECT count(*) FROM duydas_migrations";
        assert_eq!(one!(open(|_| {}), count, [], i64), 2);
    });
}

/// Several servers that start at once make each change only once.
#[test]
fn only_one_makes_each_change() {
    in_database!("duydas_m_race", |open| {
        let slow = Migration {
            name: "slow",
            sql: "CREATE TABLE once (id bigint); SELECT pg_sleep(0.1)",
        };
        let patient = |config: &mut Config| config.lock_within = Duration::from_secs(60);
        let connections: Vec<_> = (0..6).map(|_| open(patient)).collect();
        let made: usize = thread::scope(|scope| {
            let threads: Vec<_> = connections
                .into_iter()
                .map(|mut connection| {
                    scope.spawn(move || migrate(&mut connection, &[slow, FIRST, SECOND]))
                })
                .collect();
            let made = |thread: thread::ScopedJoinHandle<'_, _>| thread.join().expect("no panic");
            threads
                .into_iter()
                .map(|thread| made(thread).expect("up to date"))
                .sum()
        });
        assert_eq!(made, 3);
        let mut connection = open(|_| {});
        assert_eq!(one!(connection, "SELECT count(*) FROM people", [], i64), 2);
    });
}

/// Whoever holds the lock is waited for, but not for ever.
#[test]
fn the_wait_for_another_program_has_a_limit() {
    in_database!("duydas_m_waits_for", |open| {
        let mut other = open(|_| {});
        let mut transaction = other.begin(Isolation::ReadCommitted).expect("one");
        // "duydas" in ASCII, which must stay the same in all versions.
        let lock = 0x6475_7964_6173_i64;
        transaction
            .query("SELECT pg_advisory_xact_lock($1)", &[lock.into()])
            .expect("the lock");
        let mut connection = open(|config| config.lock_within = Duration::from_millis(300));
        let failed = migrate(&mut connection, &[FIRST]);
        let Err(MigrationError::Failed(None, error)) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(code(Err::<(), _>(error)), "55P03");
        transaction.rollback().expect("undone");
        assert!(matches!(migrate(&mut connection, &[FIRST]), Ok(1)));
    });
}

/// What a change sets ends with it, and the notes are always in the same place.
#[test]
fn a_change_does_not_set_anything_for_the_next() {
    in_database!("duydas_m_set", |open| {
        // A schema with the user's name would come first in PostgreSQL's own search path.
        let changes = [
            Migration {
                name: "schemas",
                sql: "CREATE SCHEMA duydas; CREATE SCHEMA other;
                    SET search_path TO other, public; CREATE TABLE in_other (id bigint);
                    SET lock_timeout TO 1; SET statement_timeout TO 1234",
            },
            Migration {
                name: "nowhere",
                sql: "SELECT set_config('search_path', '', false);
                    CREATE TABLE other.also (id bigint); SET ROLE pg_write_all_data",
            },
            FIRST,
            Migration {
                name: "last",
                sql: "SET statement_timeout TO 1234",
            },
        ];
        let mut connection = open(|_| {});
        let made = migrate(&mut connection, &changes);
        assert!(matches!(made, Ok(4)), "{made:?}");
        let places = "SELECT string_agg(schemaname || '.' || tablename, ' ')
            FROM pg_tables WHERE schemaname IN ('public', 'other', 'duydas')";
        let places = one!(connection, places, [], String);
        let mut places: Vec<&str> = places.split(' ').collect();
        places.sort_unstable();
        let right = [
            "other.also",
            "other.in_other",
            "public.duydas_migrations",
            "public.people",
        ];
        assert_eq!(places, right);
        let setting = one!(connection, "SHOW statement_timeout", [], String);
        assert_eq!(setting, "30s");
        let setting = one!(connection, "SHOW search_path", [], String);
        assert_eq!(setting, "public");
        // A new connection finds the same.
        let made = migrate(&mut open(|_| {}), &changes);
        assert!(matches!(made, Ok(0)), "{made:?}");
    });
}

/// Jobs go on while the database ends the connections under them.
#[test]
fn a_pool_outlives_its_connections() {
    let Some(mut config) = config() else { return };
    config.application = "duydas-pool-test".to_owned();
    open(&config)
        .batch(
            "DROP TABLE IF EXISTS pooled;
             CREATE TABLE pooled (id bigint PRIMARY KEY, times bigint NOT NULL);
             INSERT INTO pooled VALUES (1, 0)",
        )
        .expect("a table");
    let options = Options {
        connections: 4,
        ..Options::default()
    };
    let pool = Pool::new(config.clone(), options, |_| {}).expect("threads");
    config.application = "duydas-pool-test-end".to_owned();
    let mut other = open(&config);
    let (tell, told) = std::sync::mpsc::channel();
    let add = "UPDATE pooled SET times = times + 1 WHERE id = 1";
    let mut refusals = Vec::new();
    for round in 0..5 {
        for _ in 0..40 {
            let tell = tell.clone();
            pool.run(move |connection| {
                let done = connection.map(|connection| connection.execute(add, &[]).is_ok());
                tell.send(done).expect("someone");
            })
            .unwrap_or_else(|refused| refusals.push(refused));
        }
        if round < 4 {
            other
                .query(
                    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                     WHERE application_name = 'duydas-pool-test'",
                    &[],
                )
                .expect("ended");
        }
    }
    let answers: Vec<Result<bool, Refused>> = (refusals.len()..200)
        .map(|_| told.recv_timeout(Duration::from_secs(20)).expect("one"))
        .collect();
    // Each end catches at most one job on each of the four connections. Such a statement may have
    // been carried out, though nobody could say so any more.
    let sure = answers.iter().filter(|done| **done == Ok(true)).count();
    let unsure = answers.iter().filter(|done| **done == Ok(false)).count();
    assert!(unsure <= 4 * 4, "{unsure}");
    // If all four were caught while they signed in, or the disk is slow, jobs are refused. Those are
    // not carried out.
    refusals.extend(answers.iter().filter_map(|done| done.err()));
    let right = [Refused::Down, Refused::Late];
    assert!(
        refusals.iter().all(|refused| right.contains(refused)),
        "{refusals:?}"
    );
    let times = one!(other, "SELECT times FROM pooled", [], i64);
    let count = |jobs: usize| i64::try_from(jobs).expect("few");
    let possible = count(sure)..=count(sure + unsure);
    assert!(possible.contains(&times), "{times} of {possible:?}");
}
