//! Measures files in the database (ADR 0106): how long a piece takes to be written and read, and
//! what others who write messages notice of it while four people upload.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example files -- \
//!     localhost 5432 duydas duydas
//! ```
//!
//! It makes a database `duydas_files_example`, after dropping one of that name, and drops it if
//! nothing fails.

#![allow(clippy::print_stdout)]

use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use duydas_core::PIECE_BYTES;
use duydas_postgres::{Config, Connection, Host, Password, migrate};
use duydas_server::file::{self, Room};
use duydas_server::password::Stored;
use duydas_server::{account, store};

type Failure = Box<dyn Error + Send + Sync>;

const PIECES: usize = 100;
const BYTES: u64 = PIECES as u64 * PIECE_BYTES;
const UPLOADERS: u8 = 4;
const MESSAGES: u64 = 300;
const PAUSE: Duration = Duration::from_millis(20);

fn tell(what: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let at = |part: usize| times[(times.len() - 1) * part / 100].as_secs_f64() * 1000.0;
    println!("  {what}: median {:.1} ms, p99 {:.1} ms", at(50), at(99));
}

/// Something that the database cannot make smaller, even if it tried.
fn noise() -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let next = |_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    };
    (0..PIECE_BYTES / 8).flat_map(next).collect()
}

fn upload(connection: &mut Connection, user: i64, id: [u8; 16]) -> Result<i64, Failure> {
    let file = file::begin(connection, user, id, "file.bin", BYTES, Room::default())?;
    Ok(file.file)
}

fn messages(
    connection: &mut Connection,
    user: i64,
    channel: i64,
    first: u64,
) -> Result<Vec<Duration>, Failure> {
    let mut times = Vec::new();
    for n in first..first + MESSAGES {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&n.to_le_bytes());
        let start = Instant::now();
        store::send_message(connection, user, channel, id, "Merhaba, nasılsın?", 100)?;
        times.push(start.elapsed());
        thread::sleep(PAUSE);
    }
    Ok(times)
}

fn measure(config: &Config) -> Result<(), Failure> {
    let connection = &mut Connection::open(config)?;
    migrate(connection, store::MIGRATIONS)?;
    let mut user = |name: &str| account::create(connection, name, &Stored::new("none".to_owned()));
    let writer = user("writer")?;
    let uploaders: Vec<i64> = (0..UPLOADERS)
        .map(|n| user(&format!("uploader{n}")))
        .collect::<Result<_, _>>()?;
    let channel = store::create_channel(connection, writer, "channel")?;
    for &user in &uploaders {
        store::add_member(connection, channel, user)?;
    }
    let piece = &noise();

    println!(
        "{PIECES} pieces of {} KiB, one after the other",
        PIECE_BYTES / 1024
    );
    let file = upload(connection, writer, [0; 16])?;
    let (mut written, mut read) = (Vec::new(), Vec::new());
    for number in 0..PIECES as i64 {
        let start = Instant::now();
        file::add_piece(connection, writer, file, number, piece)?;
        written.push(start.elapsed());
    }
    for number in 0..PIECES as i64 {
        let start = Instant::now();
        let there = file::piece(connection, writer, file, number)?;
        read.push(start.elapsed());
        assert_eq!(there.len(), piece.len());
    }
    tell("written", written);
    tell("read", read);

    println!("A message to the database");
    tell("alone", messages(connection, writer, channel, 0)?);
    let done = &AtomicBool::new(false);
    let (times, uploaded) = thread::scope(|scope| {
        let threads: Vec<_> = uploaders
            .iter()
            .map(|&user| {
                scope.spawn(move || -> Result<u64, Failure> {
                    let connection = &mut Connection::open(config)?;
                    let mut pieces = 0;
                    for id in 0..=u8::MAX {
                        let file = upload(connection, user, [id; 16])?;
                        for number in 0..PIECES as i64 {
                            if done.load(Ordering::Relaxed) {
                                return Ok(pieces);
                            }
                            file::add_piece(connection, user, file, number, piece)?;
                            pieces += 1;
                        }
                    }
                    Ok(pieces)
                })
            })
            .collect();
        let start = Instant::now();
        let times = messages(connection, writer, channel, MESSAGES);
        let took = start.elapsed().as_secs_f64();
        done.store(true, Ordering::Relaxed);
        let pieces = threads.into_iter().map(|t| t.join().expect("no panic"));
        let pieces: Result<u64, Failure> = pieces.sum();
        times.and_then(|times| Ok((times, (pieces? * PIECE_BYTES) as f64 / took)))
    })?;
    tell("while four upload", times);
    println!("  they uploaded {:.0} MB a second", uploaded / 1e6);
    Ok(())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, user, database] = &arguments[..] else {
        return Err("the arguments are: host port user database".into());
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    let password = std::env::var("DUYDAS_POSTGRES_PASSWORD");
    config.password = password.ok().map(Password::new);
    let maker = &mut Connection::open(&config)?;
    maker.batch("DROP DATABASE IF EXISTS duydas_files_example WITH (FORCE)")?;
    maker.batch("CREATE DATABASE duydas_files_example")?;
    config.database = "duydas_files_example".to_owned();
    measure(&config)?;
    maker.batch("DROP DATABASE duydas_files_example WITH (FORCE)")?;
    Ok(())
}
