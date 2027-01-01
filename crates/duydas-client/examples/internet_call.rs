//! One end of a call through a real server, without a sound card. Two of these on one machine, each in
//! a network of its own, measure a call over whatever is between them:
//! `.github/scripts/internet-call.sh` has them talk over made-up internet connections.
//!
//! What is said is a chirp about every second, at times that both ends know from the clock that they
//! share. So each can tell how long the other's took: from when it was said until the speakers play
//! it, without what the devices add.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::any::Any;
use std::process::ExitCode;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use duydas_client::Interrupt;
use duydas_client::calls::{Calls, News, State};
use duydas_client::gateway::Gateway;
use duydas_client::outbox::Outbox;
use duydas_client::secret::Secret;
use duydas_client::server::Server;
use duydas_client::session::{Session, Vault, VaultError};
use duydas_client::voice::{Config, Hears, Plays};
use duydas_net::tls::ClientConfig;

use chirp::{Chirps, Heard};

#[path = "mouth_to_ear/chirp.rs"]
#[allow(dead_code, reason = "the other example uses the rest")]
mod chirp;

const HELP: &str = "\
internet_call ADDRESS AUTHORITY NAME CHANNEL SECONDS [LIMIT]

Signs up as NAME at the server, whose certificate the one in the file AUTHORITY has signed, and talks
in the channel with this number. The password is in CALL_PASSWORD, and an invite into the channel
in CALL_INVITE. With a LIMIT in ms it fails unless there was voice nearly all the time and at the end,
more than half of the chirps were heard within that, and one of the last five.";

/// What the card takes and gives at a time: 10 ms.
const PIECE: usize = 480;
const LEVEL: f32 = 0.5;
/// How loud the own clock's chirps are in what was played, so that they are the loudest.
const MARK: f32 = 1.0;
const JOIN_WITHIN: Duration = Duration::from_secs(40);
/// Until the jitter buffer has come down.
const SETTLE: Duration = Duration::from_secs(5);

/// The session ends with the program.
struct Nowhere;

impl Vault for Nowhere {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(None)
    }

    fn save(&mut self, _: &[u8]) -> Result<(), VaultError> {
        Ok(())
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        Ok(())
    }
}

/// How many samples there were since 1970.
fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let micros = since.unwrap_or_default().as_micros();
    u64::try_from(micros * 48 / 1000).unwrap_or(u64::MAX)
}

/// Says chirps, and keeps what is played with a mark wherever the other end said one.
fn card(mut hears: Hears, mut plays: Plays, played: &Mutex<Vec<f32>>, stop: &Interrupt) {
    let mut position = now();
    let chirps = |level, position| Chirps::from(level, usize::try_from(position).unwrap_or(0));
    let mut said = chirps(LEVEL, position - PIECE as u64);
    let mut marks = chirps(MARK, position);
    while !stop.is_stopped() {
        let mut piece = [0.0; PIECE];
        plays(&mut piece);
        marks.add_to(&mut piece);
        played
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(&piece);
        let mut piece = [0.0; PIECE];
        said.add_to(&mut piece);
        hears(&piece);
        position += PIECE as u64;
        let ahead = position.saturating_sub(now());
        thread::sleep(Duration::from_micros(ahead * 1000 / 48));
    }
}

/// Ends the card's thread.
struct Card(Interrupt, Option<thread::JoinHandle<()>>);

impl Drop for Card {
    fn drop(&mut self) {
        self.0.stop();
        if let Some(thread) = self.1.take() {
            let _ = thread.join();
        }
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [address, authority, name, channel, seconds, limit @ ..] = &arguments[..] else {
        println!("{HELP}");
        return ExitCode::FAILURE;
    };
    let limit = limit.first().and_then(|limit| limit.parse().ok());
    match run(address, authority, name, channel, seconds, limit) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    address: &str,
    authority: &str,
    name: &str,
    channel_id: &str,
    seconds: &str,
    limit: Option<f64>,
) -> Result<(), String> {
    let number = |text: &str| {
        text.parse::<u64>()
            .map_err(|_| format!("{text}: no number"))
    };
    let (channel_id, seconds) = (number(channel_id)?, number(seconds)?);
    let secret = |name: &str| {
        std::env::var(name)
            .map(Secret::new)
            .map_err(|_| format!("no {name}"))
    };
    let authority = std::fs::read(authority).map_err(|error| error.to_string())?;
    let trust = Arc::new(ClientConfig::new(&authority).map_err(|error| error.to_string())?);
    let address = address.parse().map_err(|_| "no address of a server")?;
    let interrupt = Interrupt::new();
    let server = Server::new(address, trust, interrupt.clone());
    let (password, invite) = (secret("CALL_PASSWORD")?, secret("CALL_INVITE")?);
    let session = Session::sign_up(
        server,
        Box::new(Nowhere),
        name,
        &password,
        Some(&invite),
        "test",
    );
    let session = Arc::new(Mutex::new(session.map_err(|error| error.to_string())?));

    let played = Arc::new(Mutex::new(Vec::new()));
    let (tell, states) = channel();
    let its_played = Arc::clone(&played);
    let calls = Calls::on_devices(
        move |_, hears, plays| {
            let (stop, played) = (Interrupt::new(), Arc::clone(&its_played));
            let its_stop = stop.clone();
            let thread = thread::spawn(move || card(hears, plays, &played, &its_stop));
            Ok(Box::new(Card(stop, Some(thread))) as Box<dyn Any>)
        },
        move |news| {
            if let News::State(state) = news {
                let _ = tell.send(state);
            }
        },
    );
    let calls = Arc::new(calls.map_err(|error| error.to_string())?);
    let (its_calls, its_interrupt) = (Arc::clone(&calls), interrupt.clone());
    let gateway = thread::spawn(move || {
        Gateway::new(None, []).run(
            &session,
            &Outbox::default(),
            &its_calls,
            &its_interrupt,
            &mut |_| {},
        )
    });
    calls.join(channel_id, Config::default());
    let asked = Instant::now();
    while !matches!(states.recv_timeout(JOIN_WITHIN), Ok(State::In { .. })) {
        if asked.elapsed() > JOIN_WITHIN {
            return Err("it does not get into the call".to_owned());
        }
    }
    println!(
        "{name}: in the call after {} ms",
        asked.elapsed().as_millis()
    );
    thread::sleep(SETTLE);
    let begun = Instant::now();
    played
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    let end = begun + Duration::from_secs(seconds);
    while let Ok(state) = states.recv_timeout(end.saturating_duration_since(Instant::now())) {
        println!("{name}: {state:?} after {} ms", begun.elapsed().as_millis());
    }
    let length = || played.lock().unwrap_or_else(PoisonError::into_inner).len();
    let before = length();
    thread::sleep(Duration::from_millis(200));
    if length() == before {
        return Err("there was no voice at the end".to_owned());
    }
    let played = std::mem::take(&mut *played.lock().unwrap_or_else(PoisonError::into_inner));
    calls.leave();
    interrupt.stop();
    let _ = gateway.join();
    report(name, &played, seconds, limit)
}

fn report(name: &str, played: &[f32], seconds: u64, limit: Option<f64>) -> Result<(), String> {
    let came = Heard::new(played).latencies(Duration::from_millis(30));
    let marks: String = came
        .iter()
        .map(|it| if it.is_some() { '+' } else { '-' })
        .collect();
    let mut took: Vec<f64> = came
        .iter()
        .flatten()
        .map(|it| it.as_secs_f64() * 1000.0)
        .collect();
    took.sort_by(f64::total_cmp);
    let at = |percent: usize| {
        let place = (took.len() * percent).div_ceil(100).max(1) - 1;
        took.get(place).copied().unwrap_or(f64::NAN)
    };
    println!(
        "{name}: heard {} of {}, p50 {:.0} ms, p95 {:.0} ms {marks}",
        took.len(),
        came.len(),
        at(50),
        at(95),
    );
    if let Some(limit) = limit
        && took.iter().filter(|ms| **ms <= limit).count() * 2 <= came.len()
    {
        return Err(format!("too few were heard within {limit} ms"));
    }
    // There is a chirp each second, while the card runs, which it does not without a call.
    if limit.is_some() && (came.len() as u64) * 10 < seconds.saturating_sub(1) * 8 {
        return Err("there was no voice for some of the time".to_owned());
    }
    // So it has come back after whatever there was.
    if limit.is_some() && came.iter().rev().take(5).all(Option::is_none) {
        return Err("the last ones were not heard".to_owned());
    }
    Ok(())
}
