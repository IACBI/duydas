//! Measures what the server will ask of the database: a message and its entry in the channel's
//! event log, committed together, a page of messages, and one large result.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-postgres --example postgres -- \
//!     localhost 5432 duydas duydas [authority.pem]
//! ```
//!
//! It makes a schema `duydas_example`, and removes it if nothing fails.

#![allow(clippy::print_stdout)]

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use duydas_net::tls::ClientConfig;
use duydas_postgres::{Config, Connection, Error, Host, Isolation, Password};

const TABLES: &str = "
    DROP SCHEMA IF EXISTS duydas_example CASCADE;
    CREATE SCHEMA duydas_example;
    CREATE TABLE duydas_example.channels (id bigint PRIMARY KEY, last bigint NOT NULL);
    CREATE TABLE duydas_example.messages (
        channel bigint NOT NULL, id bigint NOT NULL, author bigint NOT NULL,
        sent timestamptz NOT NULL, content text NOT NULL, PRIMARY KEY (channel, id)
    );
    CREATE TABLE duydas_example.events (
        channel bigint NOT NULL, at bigint NOT NULL, kind smallint NOT NULL,
        body bytea NOT NULL, PRIMARY KEY (channel, at)
    );
    INSERT INTO duydas_example.channels SELECT n, 0 FROM generate_series(1, 64) AS n;
";
const TEXT: &str = "Yarın akşam sekizde sesli kanalda buluşalım mı? Yeni sürümü birlikte deneriz.";

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Writes a message as the server will, and gives its number in the channel.
fn write(connection: &mut Connection, channel: i64) -> Result<i64, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let next = "UPDATE duydas_example.channels SET last = last + 1 WHERE id = $1 RETURNING last";
    let at = transaction.query_optional(next, &[channel.into()], |row| row.get::<i64>(0))?;
    let at = at.ok_or(Error::Count)?;
    transaction.execute(
        "INSERT INTO duydas_example.messages VALUES ($1, $2, $3, $4, $5)",
        &[
            channel.into(),
            at.into(),
            7_i64.into(),
            SystemTime::now().into(),
            TEXT.into(),
        ],
    )?;
    transaction.execute(
        "INSERT INTO duydas_example.events VALUES ($1, $2, 1, $3)",
        &[channel.into(), at.into(), TEXT.as_bytes().into()],
    )?;
    transaction.commit()?;
    Ok(at)
}

fn page(connection: &mut Connection, channel: i64) -> Result<usize, Error> {
    let rows = connection.query(
        "SELECT id, author, sent, content FROM duydas_example.messages
         WHERE channel = $1 ORDER BY id DESC LIMIT 50",
        &[channel.into()],
    )?;
    let mut read = 0;
    for row in rows.iter() {
        let _: (i64, i64) = (row.get(0)?, row.get(1)?);
        let _: SystemTime = row.get(2)?;
        read += row.get::<&str>(3)?.len();
    }
    Ok(read)
}

/// Does something on several connections for a while, each on its own channels.
fn measure(
    name: &str,
    config: &Config,
    connections: usize,
    act: impl Fn(&mut Connection, i64) -> Result<(), Error> + Sync,
) -> Result<(), Failure> {
    const FOR: Duration = Duration::from_secs(4);
    let run = |first: usize| -> Result<Vec<Duration>, Error> {
        let mut connection = Connection::open(config)?;
        let mut times = Vec::new();
        let end = Instant::now() + FOR;
        for channel in (first..64).step_by(connections).cycle() {
            let started = Instant::now();
            if started >= end {
                break;
            }
            act(&mut connection, channel as i64 + 1)?;
            times.push(started.elapsed());
        }
        Ok(times)
    };
    let mut times = thread::scope(|scope| {
        let threads: Vec<_> = (0..connections)
            .map(|first| scope.spawn(move || run(first)))
            .collect();
        let mut times = Vec::new();
        for thread in threads {
            times.extend(thread.join().map_err(|_| "a thread failed")??);
        }
        Ok::<_, Failure>(times)
    })?;
    times.sort_unstable();
    let at = |share: usize| {
        times
            .get(times.len() * share / 100)
            .copied()
            .unwrap_or_default()
    };
    println!(
        "{name}, {connections:2} connections: {:6.0} a second, p50 {:5.2} ms, p99 {:5.2} ms",
        times.len() as f64 / FOR.as_secs_f64(),
        at(50).as_secs_f64() * 1e3,
        at(99).as_secs_f64() * 1e3,
    );
    Ok(())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, user, database, authority @ ..] = &arguments[..] else {
        return Err("host, port, user and database are missing".into());
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    let password = std::env::var("DUYDAS_POSTGRES_PASSWORD");
    config.password = password.ok().map(Password::new);
    if let Some(file) = authority.first() {
        let authority = ClientConfig::new(&std::fs::read(file)?)?;
        config.tls = Some(Arc::new(authority.for_postgresql()?));
    }

    let started = Instant::now();
    let mut connection = Connection::open(&config)?;
    println!(
        "connected in {:.1} ms",
        started.elapsed().as_secs_f64() * 1e3
    );
    connection.batch(TABLES)?;
    for connections in [1, 4, 16] {
        measure("message", &config, connections, |connection, channel| {
            write(connection, channel).map(|_| ())
        })?;
    }
    for connections in [1, 4] {
        measure("page   ", &config, connections, |connection, channel| {
            page(connection, channel).map(|_| ())
        })?;
    }
    let started = Instant::now();
    let rows = connection.query(
        "SELECT n, $1::text FROM generate_series(1, 500000) AS n",
        &[TEXT.into()],
    )?;
    let took = started.elapsed().as_secs_f64() * 1e3;
    println!("{} rows in one result: {took:.0} ms", rows.len());
    connection.batch("DROP SCHEMA duydas_example CASCADE")?;
    Ok(())
}
