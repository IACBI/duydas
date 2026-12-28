//! Mouth-to-ear latency, and what a call costs, on this machine's audio devices (ADR 0056):
//! `cargo run --release -p duydas-client --example mouth_to_ear -- --help`.
//!
//! Two calls run here, through a stand-in for the SFU on the loopback interface. Chirps are
//! played on the output device; the input device has to hear it, through the air or a virtual
//! cable. The first call sends what its microphone hears, the second plays it, and so each
//! chirp is heard twice. The time between is what a call adds between a mouth and an ear: the
//! capture buffer, the media, the network and the playback buffer, and the way from the output
//! device to the input device once.
//!
//! What is heard stays in memory, and is gone when the program ends.

#![allow(clippy::print_stdout, reason = "a benchmark reports on stdout")]

use std::process::ExitCode;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use duydas_client::voice::{Call, Config, DeviceStats, Event, Identity, Stats};
use duydas_sys::audio::{self, Direction};

use chirp::{Chirps, Heard};
use relay::{Network, Relay};

mod chirp;
mod relay;

/// No call is faster than this, the network aside: it fills a frame of 20 ms, holds back 10 to
/// suppress noise, and has a frame waiting to be played.
const SOONEST: Duration = Duration::from_millis(50);
/// How loud the chirps are played: what the call brings of them adds to that.
const LEVEL: f32 = 0.5;
/// Chirps that come back this much quieter, 20 dB, are too faint: the call's come quieter by as
/// much again.
const FAINT: f32 = 0.1;

const HELP: &str = "\
Measures the mouth-to-ear latency of a call on this machine's audio devices. It plays chirps
for as long as it runs, and the input device has to hear the output device: turn the speakers
up, or use a virtual cable.

  --list          lists the devices, and does nothing else
  --output NAME   the device to play on, by a part of its name (the default one for calls)
  --input NAME    the device to hear with, the same way
  --calls N       how many calls to make, one after another (10): how the devices' pieces meet
                  the call's frames differs between calls, and hardly within one
  --seconds N     how long to measure each (5)
  --delay MS      how long the network takes one way (20)
  --loss PERCENT  how much it loses (1)
  --speakers N    how many speak to the second call at once, 1 to 16 (1)
  --volume V      how loud the second call plays, 0 to 0.8 (0.4): the chirps it
                  brings have to come quieter than they first were
  --cost          measures what a call costs instead: everyone speaks all along, the second
                  call too, and nothing is timed
  --limit MS      fails unless more than half of the chirps are heard again within this";

struct Options {
    output: Option<String>,
    input: Option<String>,
    calls: u32,
    seconds: u32,
    delay: u32,
    loss: f64,
    speakers: u32,
    volume: f32,
    cost: bool,
    limit: Option<u32>,
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("--list") => list(),
        _ => options(&arguments).and_then(|options| measure(&options)),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn options(arguments: &[String]) -> Result<Options, String> {
    fn number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
        value
            .parse()
            .map_err(|_| format!("{name} takes a number, not {value}"))
    }
    let mut options = Options {
        output: None,
        input: None,
        calls: 10,
        seconds: 5,
        delay: 20,
        loss: 1.0,
        speakers: 1,
        volume: 0.4,
        cost: false,
        limit: None,
    };
    let mut arguments = arguments.iter();
    while let Some(name) = arguments.next() {
        if name == "--cost" {
            options.cost = true;
            continue;
        }
        let value = arguments
            .next()
            .ok_or_else(|| format!("{name} is not known, or lacks its value; see --help"))?;
        match name.as_str() {
            "--output" => options.output = Some(find(Direction::Output, value)?),
            "--input" => options.input = Some(find(Direction::Input, value)?),
            "--calls" => options.calls = number(name, value)?,
            "--seconds" => options.seconds = number(name, value)?,
            "--delay" => options.delay = number(name, value)?,
            "--loss" => options.loss = number(name, value)?,
            "--speakers" => options.speakers = number(name, value)?,
            "--volume" => options.volume = number(name, value)?,
            "--limit" => options.limit = Some(number(name, value)?),
            _ => return Err(format!("{name} is not known; see --help")),
        }
    }
    options.speakers = options.speakers.clamp(1, 16);
    options.calls = options.calls.clamp(1, 1000);
    options.seconds = options.seconds.clamp(5, 600);
    options.volume = options.volume.clamp(0.0, 0.8);
    Ok(options)
}

fn find(direction: Direction, name: &str) -> Result<String, String> {
    let devices = audio::devices(direction).map_err(|error| error.to_string())?;
    devices
        .into_iter()
        .find(|device| device.name.contains(name))
        .map(|device| device.id)
        .ok_or_else(|| format!("no device has {name} in its name; see --list"))
}

fn list() -> Result<(), String> {
    for (direction, title) in [(Direction::Output, "Output"), (Direction::Input, "Input")] {
        println!("{title}:");
        for device in audio::devices(direction).map_err(|error| error.to_string())? {
            let default = if device.default { " (default)" } else { "" };
            println!("  {}{default}", device.name);
        }
    }
    Ok(())
}

fn measure(options: &Options) -> Result<(), String> {
    println!(
        "from {} to {}",
        name(Direction::Output, options.output.as_ref()),
        name(Direction::Input, options.input.as_ref())
    );
    println!(
        "{} ms each way, {} % lost, {} speaking",
        options.delay, options.loss, options.speakers
    );
    let (mut expected, mut came) = (0, Vec::new());
    for number in 1..=options.calls {
        print!("call {number}: ");
        let (chirps, latencies) = run(options)?;
        expected += chirps;
        came.extend(latencies);
    }
    if options.cost {
        return Ok(());
    }
    came.sort_by(f64::total_cmp);
    println!(
        "chirps to hear at least {expected}, through the calls {}",
        came.len()
    );
    if let (Some(p50), Some(p95), Some(least), Some(most)) = (
        percentile(&came, 50),
        percentile(&came, 95),
        came.first(),
        came.last(),
    ) {
        println!("mouth to ear: p50 {p50:.1} ms, p95 {p95:.1} ms ({least:.1} to {most:.1})");
    }
    if let Some(limit) = options.limit {
        let in_time = came.iter().filter(|&&ms| ms <= f64::from(limit)).count();
        if in_time * 2 <= expected {
            return Err(format!(
                "only {in_time} of {expected} chirps were heard again within {limit} ms"
            ));
        }
    }
    Ok(())
}

/// The smallest that so many percent of `sorted` are not above.
fn percentile(sorted: &[f64], percent: usize) -> Option<f64> {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

/// Why the chirps may not have been heard, by how loud the input device was.
fn not_heard(samples: &[f32]) -> String {
    let power = samples.iter().map(|sample| sample * sample).sum::<f32>();
    let level = 10.0 * (power / samples.len().max(1) as f32).log10();
    let why = if samples.is_empty() {
        "The input device gave nothing.".to_owned()
    } else if power == 0.0 {
        "The input device gave only silence: is it muted, or kept from programs?".to_owned()
    } else {
        format!(
            "The input device gave {level:.0} dB on average. Are the speakers loud enough, and the \
             microphone near them? Headphones cannot be heard, and a microphone with noise removal \
             takes the chirps out."
        )
    };
    format!(
        "the chirps were not heard.\n{why}\n--list shows the devices; --output and --input choose them."
    )
}

/// The name of the device that `id` names, or of the default one.
fn name(direction: Direction, id: Option<&String>) -> String {
    audio::devices(direction)
        .unwrap_or_default()
        .into_iter()
        .find(|device| id.map_or(device.default, |id| device.id == *id))
        .map_or_else(|| "the default device".to_owned(), |device| device.name)
}

/// What was heard, and when: the callbacks share it, and neither allocates.
struct Recording {
    samples: Vec<f32>,
    /// How many samples there were after each piece, and when it came.
    pieces: Vec<(usize, Instant)>,
    /// When each chirp was handed to the device.
    played: Vec<Instant>,
}

impl Recording {
    fn hear(&mut self, samples: &[f32]) {
        let room = self.samples.capacity() - self.samples.len();
        self.samples
            .extend_from_slice(&samples[..samples.len().min(room)]);
        if self.pieces.len() < self.pieces.capacity() {
            self.pieces.push((self.samples.len(), Instant::now()));
        }
    }

    fn play(&mut self) {
        if self.played.len() < self.played.capacity() {
            self.played.push(Instant::now());
        }
    }

    /// How long the devices alone take, in ms: from handing a chirp to the output device to
    /// getting it from the input device. Both their buffers are in it, and the way between.
    fn straight(&self, starts: &[usize]) -> Option<f64> {
        let mut took: Vec<f64> = starts
            .iter()
            .filter_map(|start| {
                let (_, heard) = self.pieces.iter().find(|(end, _)| end > start)?;
                let played = self.played.iter().rfind(|played| *played <= heard)?;
                Some((*heard - *played).as_secs_f64() * 1000.0)
            })
            .collect();
        took.sort_by(f64::total_cmp);
        percentile(&took, 50)
    }
}

fn lock(recording: &Mutex<Recording>) -> MutexGuard<'_, Recording> {
    recording.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes one call, and gives how many chirps there were to be heard again, and how long those
/// that were took, in ms and sorted.
fn run(options: &Options) -> Result<(usize, Vec<f64>), String> {
    let identity = || Identity::new().map_err(|error| error.to_string());
    let who = [identity()?, identity()?];
    let network = Network {
        delay: Duration::from_millis(options.delay.into()),
        loss: options.loss / 100.0,
        speakers: options.speakers,
    };
    let (_relay, places) = Relay::start(&[&who[0], &who[1]], network);
    let call = |muted, at: usize| {
        let config = Config {
            microphone: options.input.clone(),
            speakers: options.output.clone(),
        };
        let (tell, events) = channel();
        let tell = move |event| {
            let _ = tell.send(event);
        };
        Call::start(&config, muted, &who[at], &places[at], tell)
            .map(|call| (call, events))
            .map_err(|error| error.to_string())
    };
    let (mouth, mouth_events) = call(false, 0)?;
    let (ear, ear_events) = call(!options.cost, 1)?;
    // The speakers say the same, so their voices add up.
    ear.set_volume(options.volume / options.speakers as f32);
    if options.cost {
        // Both send what the chirps are, and nothing comes around again.
        mouth.set_volume(0.0);
        ear.set_volume(0.0);
    }
    for events in [&mouth_events, &ear_events] {
        match events.recv_timeout(Duration::from_secs(20)) {
            Ok(Event::Connected) => {}
            other => return Err(format!("the call did not connect: {other:?}")),
        }
    }

    let stream = |device: &Option<String>| audio::Config {
        device: device.clone(),
        channels: 1,
    };
    let seconds = options.seconds as usize;
    let recording = Arc::new(Mutex::new(Recording {
        samples: Vec::with_capacity((seconds + 10) * 48_000),
        pieces: Vec::with_capacity((seconds + 10) * 1000),
        played: Vec::with_capacity(seconds + 10),
    }));
    let listener = audio::capture(&stream(&options.input), {
        let recording = Arc::clone(&recording);
        move |samples| lock(&recording).hear(samples)
    })
    .map_err(|error| error.to_string())?;
    let mut chirps = if options.cost {
        Chirps::unbroken(LEVEL)
    } else {
        Chirps::new(LEVEL)
    };
    let player = audio::play(&stream(&options.output), {
        let recording = Arc::clone(&recording);
        move |out| {
            if chirps.add_to(out) {
                lock(&recording).play();
            }
        }
    })
    .map_err(|error| error.to_string())?;

    // Until the streams have settled and the jitter buffer has come down.
    thread::sleep(Duration::from_secs(3));
    {
        let mut recording = lock(&recording);
        recording.samples.clear();
        recording.pieces.clear();
    }
    let before = ear.stats().ok_or("the call ended")?;
    thread::sleep(Duration::from_secs(options.seconds.into()));
    let after = ear.stats().ok_or("the call ended")?;
    let sent = mouth.stats().ok_or("the call ended")?;
    let gaps = listener.stats().gaps + player.stats().gaps;
    drop((listener, player));
    drop((mouth, ear));

    let recording = lock(&recording);
    let busy = after.busy.saturating_sub(before.busy).as_secs_f64();
    let cost = 100.0 * busy / f64::from(options.seconds);
    if options.cost {
        println!("the playing call's voice thread took {cost:.2} % of one core");
        troubles(&sent, &after, gaps);
        return Ok((0, Vec::new()));
    }
    let heard = Heard::new(&recording.samples);
    let level = heard.level().ok_or_else(|| not_heard(&recording.samples))?;
    let mut came: Vec<f64> = heard
        .latencies(Duration::from_millis(u64::from(options.delay)) + SOONEST)
        .iter()
        .flatten()
        .map(|latency| latency.as_secs_f64() * 1000.0)
        .collect();
    came.sort_by(f64::total_cmp);
    println!(
        "{} chirps, p50 {:.1} ms ({:.0} ms straight), at {:.1} dB; voice thread {cost:.2} %",
        came.len(),
        percentile(&came, 50).unwrap_or(f64::NAN),
        recording.straight(&heard.starts()).unwrap_or(f64::NAN),
        20.0 * level.log10(),
    );
    if level < FAINT * LEVEL {
        println!(
            "  the chirps came faintly: the call's may be missed, or noise taken for them. Turn the \
             output device up, and try --volume 0.8."
        );
    }
    troubles(&sent, &after, gaps);
    Ok((heard.expected(), came))
}

/// What went wrong in a call, if anything did.
fn troubles(sent: &Stats, played: &Stats, gaps: u64) {
    let device = |name: &str, stats: &DeviceStats| {
        if stats.stream.gaps > 0 || stats.failed.is_some() {
            println!("  {name}: {} gaps, {:?}", stats.stream.gaps, stats.failed);
        }
    };
    device("the sending call's microphone", &sent.microphone);
    device("the playing call's speakers", &played.speakers);
    if gaps > 0 {
        println!("  what played the chirps and heard them: {gaps} gaps");
    }
    if played.underruns > 0 {
        println!(
            "  the playing call: {} underruns, {} ms further ahead",
            played.underruns,
            played.margin.as_millis()
        );
    }
    if !sent.lost.is_zero() || sent.dropped + played.dropped > 0 {
        println!(
            "  behind: {} ms of the microphone lost, {} datagrams dropped",
            sent.lost.as_millis(),
            sent.dropped + played.dropped
        );
    }
}
