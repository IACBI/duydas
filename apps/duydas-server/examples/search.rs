//! Measures the search (ADR 0112): how long the words of old messages take to be filled in, how long
//! searches take among many messages, and what whoever writes one notices of the words.
//!
//! ```text
//! DUYDAS_POSTGRES_PASSWORD=... cargo run --release -p duydas-server --example search -- \
//!     localhost 5432 duydas duydas 1000000
//! ```
//!
//! The last argument is the number of messages. It makes a database `duydas_search_example`, after
//! dropping one of that name, and drops it if nothing fails.

#![allow(clippy::print_stdout)]

use std::error::Error;
use std::time::{Duration, Instant};

use duydas_core::search::Query;
use duydas_postgres::{Config, Connection, Host, Password, migrate};
use duydas_server::password::Stored;
use duydas_server::{account, search, store};

type Failure = Box<dyn Error + Send + Sync>;

const CHANNELS: usize = 20;
/// Different words. People use a few of them all the time, and most of them hardly ever.
const WORDS: f64 = 50_000.0;
const PAGE: u32 = 26;

struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// The word with this number, from syllables as in Turkish.
    fn word(mut number: usize) -> String {
        let mut word = String::new();
        loop {
            word.push(char::from(b"bcdfghklmnprstvyz"[number % 17]));
            word.push(['a', 'e', 'ı', 'i', 'o', 'u', 'ü'][number / 17 % 7]);
            number /= 119;
            if number == 0 {
                return word + "k";
            }
        }
    }

    fn message(&mut self) -> String {
        let mut words = Vec::new();
        for _ in 0..3 + self.next() % 18 {
            let part = (self.next() % 1_000_000) as f64 / 1e6;
            words.push(Self::word(WORDS.powf(part) as usize));
        }
        if self.next().is_multiple_of(4) {
            // Some of the characters are far more common than others, too.
            let mut some = |most: u64| (self.next() % most * (self.next() % most) / most) as u32;
            let text = (0..12).map(|_| char::from_u32(0x4e00 + some(2000)).expect("a character"));
            words.push(text.collect());
        }
        words.join(" ")
    }
}

fn tell(what: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let at = |part: usize| times[(times.len() - 1) * part / 100].as_secs_f64() * 1000.0;
    println!("  {what}: median {:.1} ms, p99 {:.1} ms", at(50), at(99));
}

fn fill(
    connection: &mut Connection,
    author: i64,
    channels: &[i64],
    most: usize,
) -> Result<(), Failure> {
    let noise = &mut Noise(0x9e37_79b9_7f4a_7c15);
    for (at, channel) in channels.iter().enumerate() {
        let many = most / channels.len();
        for first in (0..many).step_by(10_000) {
            let texts: Vec<String> = (0..10_000.min(many - first))
                .map(|_| noise.message())
                .collect();
            let texts = texts.join("\n");
            // As if all channels were in use at the same time.
            let sql = "WITH new AS (
                     SELECT content, $3::bigint + n AS sequence
                     FROM unnest(string_to_array($2, E'\\n')) WITH ORDINALITY AS t (content, n)
                 ), event AS (
                     INSERT INTO events (channel_id, sequence, kind) SELECT $1, sequence, 1 FROM new
                 )
                 INSERT INTO messages (channel_id, sequence, author_id, send_id, created_at, content)
                 SELECT $1, sequence, $4, gen_random_uuid(),
                     now() - interval '365 days' + sequence * interval '1 minute'
                         + $5::bigint * interval '1 second',
                     content
                 FROM new";
            let values = [
                (*channel).into(),
                (&texts).into(),
                (first as i64).into(),
                author.into(),
                (at as i64).into(),
            ];
            connection.execute(sql, &values)?;
        }
        let sql = "UPDATE channels SET last_sequence = $2 WHERE id = $1";
        connection.execute(sql, &[(*channel).into(), (many as i64).into()])?;
    }
    Ok(())
}

fn send(connection: &mut Connection, author: i64, channel: i64) -> Result<Vec<Duration>, Failure> {
    let noise = &mut Noise(0x2545_f491_4f6c_dd1d);
    let mut times = Vec::new();
    for _ in 0..1000 {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&noise.next().to_le_bytes());
        id[8..].copy_from_slice(&noise.next().to_le_bytes());
        let text = noise.message();
        let start = Instant::now();
        store::send_message(connection, author, channel, id, &text, 16_384)?;
        times.push(start.elapsed());
    }
    Ok(times)
}

fn measure(config: &Config, most: usize) -> Result<(), Failure> {
    let connection = &mut Connection::open(config)?;
    migrate(connection, store::MIGRATIONS)?;
    let mut user = |name: &str| account::create(connection, name, &Stored::new("none".to_owned()));
    let (writer, reader, alone) = (user("writer")?, user("reader")?, user("alone")?);
    let mut channels = Vec::new();
    for n in 0..CHANNELS {
        let channel = store::create_channel(connection, writer, &format!("channel{n}"))?;
        // One is not theirs.
        if n > 0 {
            store::add_member(connection, channel, reader)?;
        }
        channels.push(channel);
    }
    store::create_channel(connection, alone, "empty")?;
    fill(connection, writer, &channels, most)?;
    connection.batch("VACUUM ANALYZE")?;

    let start = Instant::now();
    let mut times = Vec::new();
    loop {
        let began = Instant::now();
        if search::fill_in(connection, 500)? == 0 {
            break;
        }
        times.push(began.elapsed());
    }
    println!(
        "{most} messages, whose words are filled in {:.0} s",
        start.elapsed().as_secs_f64()
    );
    tell("500 of them", times);
    connection.batch("VACUUM ANALYZE")?;
    let sizes = "SELECT pg_table_size('messages'), pg_relation_size('messages_words_idx')";
    let sizes = connection.query_optional(sizes, &[], |row| {
        Ok((row.get::<i64>(0)?, row.get::<i64>(1)?))
    })?;
    let (table, index) = sizes.unwrap_or_default();
    println!(
        "  the table has {} MB, the index of the words {} MB",
        table >> 20,
        index >> 20
    );

    println!("A page of {PAGE} messages from {} channels", CHANNELS - 1);
    let rare = Noise::word(40_000);
    let common = Noise::word(1);
    let both = format!("{} {}", Noise::word(2), Noise::word(30));
    for (what, text) in [
        ("a rare word", &*rare),
        ("the most common word", &common),
        ("two common words", &both),
        ("the first two letters of many words", "ba"),
        ("one Chinese character", "一"),
        ("two of them", "一丁"),
        ("four of them", "一丁丂七"),
        ("what is not there", "wwwwww"),
    ] {
        let query = Query::new(text)?;
        let (mut first, mut next, mut hits) = (Vec::new(), Vec::new(), 0);
        for _ in 0..30 {
            let start = Instant::now();
            let found = search::find(connection, reader, &query, None, None, PAGE)?;
            first.push(start.elapsed());
            hits = found.len();
            if let Some(last) = found.last() {
                let start = Instant::now();
                search::find(connection, reader, &query, None, Some(last.place), PAGE)?;
                next.push(start.elapsed());
            }
        }
        tell(&format!("{what} ({hits})"), first);
        if !next.is_empty() {
            tell("  and the next page", next);
        }
    }
    println!("For someone in an empty channel, as nobody may learn what others write");
    for (what, text) in [
        ("the most common word", &*common),
        ("a rare word", &rare),
        ("the first two letters of many words", "ba"),
        ("what is not there", "wwwwww"),
    ] {
        let query = Query::new(text)?;
        let mut times = Vec::new();
        for _ in 0..30 {
            let start = Instant::now();
            let found = search::find(connection, alone, &query, None, None, PAGE)?;
            times.push(start.elapsed());
            assert!(found.is_empty(), "it is not theirs");
        }
        tell(what, times);
    }
    println!("A message to the database");
    tell("with its words", send(connection, writer, channels[1])?);
    Ok(())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, user, database, most] = &arguments[..] else {
        return Err("the arguments are: host port user database messages".into());
    };
    let mut config = Config::new(Host::Tcp(host.clone(), port.parse()?), user, database);
    config.statement_within = Duration::from_secs(600);
    let password = std::env::var("DUYDAS_POSTGRES_PASSWORD");
    config.password = password.ok().map(Password::new);
    let maker = &mut Connection::open(&config)?;
    maker.batch("DROP DATABASE IF EXISTS duydas_search_example WITH (FORCE)")?;
    maker.batch("CREATE DATABASE duydas_search_example")?;
    config.database = "duydas_search_example".to_owned();
    measure(&config, most.parse()?)?;
    if std::env::var_os("KEEP").is_none() {
        maker.batch("DROP DATABASE duydas_search_example WITH (FORCE)")?;
    }
    Ok(())
}
