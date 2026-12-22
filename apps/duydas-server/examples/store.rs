//! Measures the server's store: messages written to one channel and to many, and reads from a
//! channel with 200,000 messages.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example store -- \
//!     localhost 5432 duydas duydas
//! ```
//!
//! It makes a database `duydas_store_example`, after dropping one of that name, and drops it if
//! nothing fails.

#![allow(clippy::print_stdout)]

use std::thread;
use std::time::{Duration, Instant};

use duydas_postgres::{Config, Connection, Host, Password, migrate};
use duydas_server::password::Stored;
use duydas_server::{account, store};

const TEXT: &str = "Yarın akşam sekizde sesli kanalda buluşalım mı? Yeni sürümü birlikte deneriz.";
const TIME: Duration = Duration::from_secs(4);
const WRITERS: usize = 16;

type Failure = Box<dyn std::error::Error + Send + Sync>;

fn tell(what: &str, mut times: Vec<Duration>, within: Duration) {
    times.sort();
    let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize].as_secs_f64() * 1e3;
    println!(
        "{what}: {:.0} a second, p50 {:.1} ms, p99 {:.1} ms",
        times.len() as f64 / within.as_secs_f64(),
        at(0.5),
        at(0.99)
    );
}

/// `WRITERS` connections write as fast as they can, each to one of `channels`.
fn write(config: &Config, author: i64, channels: &[i64], round: u8) -> Result<(), Failure> {
    let start = Instant::now();
    let times = thread::scope(|scope| {
        let threads: Vec<_> = (0..WRITERS)
            .map(|writer| {
                scope.spawn(move || -> Result<Vec<Duration>, Failure> {
                    let mut connection = Connection::open(config)?;
                    let mut times = Vec::new();
                    while start.elapsed() < TIME {
                        let mut id = [round; 16];
                        id[..8].copy_from_slice(&(times.len() as u64).to_be_bytes());
                        id[8] = writer as u8;
                        let channel = channels[writer % channels.len()];
                        let begin = Instant::now();
                        store::send_message(&mut connection, author, channel, id, TEXT, 8000)?;
                        times.push(begin.elapsed());
                    }
                    Ok(times)
                })
            })
            .collect();
        let results = threads.into_iter().map(|t| t.join().expect("no panic"));
        results.collect::<Result<Vec<_>, _>>()
    })?;
    let what = format!("{WRITERS} writers, {} channels", channels.len());
    tell(&what, times.concat(), start.elapsed());
    Ok(())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, user, database] = &arguments[..] else {
        return Err("host, port, user and database are needed".into());
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    config.password = std::env::var("DUYDAS_POSTGRES_PASSWORD")
        .ok()
        .map(Password::new);
    config.statement_within = Duration::from_secs(120);
    let mut maker = Connection::open(&config)?;
    maker.batch("DROP DATABASE IF EXISTS duydas_store_example WITH (FORCE)")?;
    maker.batch("CREATE DATABASE duydas_store_example")?;
    config.database = "duydas_store_example".to_owned();
    let mut connection = Connection::open(&config)?;
    migrate(&mut connection, store::MIGRATIONS)?;
    let nobody = Stored::new("none".to_owned());
    let author = account::create(&mut connection, "writer", &nobody)?;
    let channels = (0..WRITERS)
        .map(|_| store::create_channel(&mut connection, author, "kanal"))
        .collect::<Result<Vec<_>, _>>()?;
    write(&config, author, &channels, 1)?;
    write(&config, author, &channels[..1], 2)?;

    let long = store::create_channel(&mut connection, author, "uzun")?;
    connection.execute(
        "INSERT INTO events SELECT $1, n, 1 FROM generate_series(1, 200000) AS n",
        &[long.into()],
    )?;
    connection.execute(
        "INSERT INTO messages SELECT $1, n, $2, gen_random_uuid(), now(), $3
         FROM generate_series(1, 200000) AS n",
        &[long.into(), author.into(), TEXT.into()],
    )?;
    connection.batch("ANALYZE")?;
    let mut read = |what: &str, work: &mut dyn FnMut(&mut Connection, i64) -> Result<usize, _>| {
        let start = Instant::now();
        let mut times = Vec::new();
        for n in 0..1000_i64 {
            let begin = Instant::now();
            // From all over the channel.
            let rows = work(&mut connection, 60 + n * 7919 % 199_800)?;
            times.push(begin.elapsed());
            assert_eq!(rows, 50);
        }
        tell(what, times, start.elapsed());
        Ok::<(), store::StoreError>(())
    };
    read("50 events", &mut |c, at| {
        store::events_after(c, author, long, at, 50).map(|events| events.len())
    })?;
    read("50 messages of the history", &mut |c, at| {
        store::messages_before(c, author, long, at, 50).map(|messages| messages.len())
    })?;
    drop(connection);
    maker.batch("DROP DATABASE duydas_store_example WITH (FORCE)")?;
    Ok(())
}
