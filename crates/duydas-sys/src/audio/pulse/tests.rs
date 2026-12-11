//! What the shared tests (`audio::tests`) need of the sound server, and what only it does:
//! following the default, and losing a device that goes.

use std::time::{Duration, Instant};

use super::super::tests::{Route, or_skip, required};
use super::super::{Config, Direction, Error, OnInput, Stream, capture, play};
use super::wire::{Connection, LOAD_MODULE, SET_DEFAULT_SINK, SET_DEFAULT_SOURCE, UNLOAD_MODULE};

/// A playback stream fills what the server asks for first before it starts, so the first call
/// comes before `play` returns.
pub(in crate::audio) const FILLS_FIRST: bool = true;

/// What the server holds may drop below a call's worth just as it asks for more.
pub(in crate::audio) const MIN_BUFFER: Duration = Duration::from_millis(1);

/// The sink CI makes (`.github/scripts/linux-audio.sh`), which the tests play on and hear from
/// through its monitor.
const SINK: &str = "duydas_test";

/// Through the test sink where there is one, as in CI.
pub(in crate::audio) fn route() -> Option<Route> {
    let list = super::devices(Direction::Output).ok()?;
    list.iter().any(|device| device.id == SINK).then(|| Route {
        play_on: Some(SINK.into()),
        hear_from: Some(format!("{SINK}.monitor")),
    })
}

/// Starts hearing what the route plays, with `config`, which names `route.hear_from`.
pub(in crate::audio) fn hear(
    _route: &Route,
    config: &Config,
    on_input: OnInput,
) -> Result<Stream, Error> {
    super::capture(config, on_input).map(|inner| Stream { inner })
}

/// A sink loaded for a test, and unloaded after it.
struct NullSink {
    control: Connection,
    module: Option<u32>,
    name: String,
}

impl NullSink {
    fn load(name: &str) -> Option<Self> {
        let mut control = or_skip("sound server", Connection::open())?;
        let arguments = format!("sink_name={name} rate=48000 channels=2");
        let reply = control
            .call("LOAD_MODULE", LOAD_MODULE, |body| {
                body.string(Some("module-null-sink"))
                    .string(Some(&arguments));
            })
            .expect("a null sink");
        let module = reply.reader().u32().expect("its module");
        Some(Self {
            control,
            module: Some(module),
            name: name.into(),
        })
    }

    fn unload(&mut self) {
        if let Some(module) = self.module.take() {
            self.control
                .call("UNLOAD_MODULE", UNLOAD_MODULE, |body| {
                    body.u32(module);
                })
                .expect("the null sink unloaded");
        }
    }
}

impl Drop for NullSink {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            let _ = self.control.call("UNLOAD_MODULE", UNLOAD_MODULE, |body| {
                body.u32(module);
            });
        }
    }
}

/// The default for a direction, restored when dropped.
struct Default {
    control: Connection,
    direction: Direction,
    was: Option<String>,
}

impl Default {
    fn take(direction: Direction) -> Option<Self> {
        let mut control = or_skip("sound server", Connection::open())?;
        let was = super::ask_defaults(&mut control, direction).expect("the defaults");
        Some(Self {
            control,
            direction,
            was,
        })
    }

    fn set(&mut self, name: &str) {
        let command = match self.direction {
            Direction::Input => SET_DEFAULT_SOURCE,
            Direction::Output => SET_DEFAULT_SINK,
        };
        self.control
            .call("SET_DEFAULT", command, |body| {
                body.string(Some(name));
            })
            .expect("the default set");
    }
}

impl Drop for Default {
    fn drop(&mut self) {
        if let Some(was) = self.was.take() {
            let command = match self.direction {
                Direction::Input => SET_DEFAULT_SOURCE,
                Direction::Output => SET_DEFAULT_SINK,
            };
            let _ = self.control.call("SET_DEFAULT", command, |body| {
                body.string(Some(&was));
            });
        }
    }
}

/// Whether a test may load sinks and change the defaults: only on a server set up for the tests,
/// as CI's is, not on the desktop of whoever runs them.
fn changes_allowed() -> bool {
    let allowed = required();
    if !allowed {
        eprintln!("skipped: it would change the sound server's devices and defaults");
    }
    allowed
}

/// Waits up to `limit` for `done`.
fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// A stream on the default goes where the default goes, and keeps calling back there.
#[test]
fn a_stream_on_the_default_follows_it() {
    if !changes_allowed() {
        return;
    }
    for direction in [Direction::Output, Direction::Input] {
        let Some(sink) = NullSink::load("duydas_follow") else {
            return;
        };
        let Some(mut default) = Default::take(direction) else {
            return;
        };
        let target = match direction {
            Direction::Output => sink.name.clone(),
            Direction::Input => format!("{}.monitor", sink.name),
        };
        let config = Config {
            device: None,
            channels: 2,
        };
        // A sound card runs on its own clock. PulseAudio's null sink renders its monitor in blocks
        // of up to 2 s while nothing plays into it, and a new one starts with such a block, so
        // silence plays into it until it runs as a card would.
        let feed = play(
            &Config {
                device: Some(sink.name.clone()),
                channels: 2,
            },
            |samples| samples.fill(0.0),
        )
        .expect("silence on the null sink");
        let first = feed.stats().frames;
        assert!(
            until(Duration::from_secs(5), || feed.stats().frames
                > first + 4800),
            "the null sink does not run: {:?}",
            feed.stats(),
        );
        let stream = match direction {
            Direction::Output => play(&config, |samples| samples.fill(0.0)),
            Direction::Input => capture(&config, |_| {}),
        };
        let Some(stream) = or_skip("default device", stream) else {
            return;
        };
        default.set(&target);
        // The device a stream runs on changes before its move is counted.
        let moved = || stream.inner.device() == target && stream.stats().moves >= 1;
        assert!(
            until(Duration::from_secs(5), moved),
            "{direction:?} on {} rather than {target}: {:?}",
            stream.inner.device(),
            stream.stats(),
        );
        let frames = stream.stats().frames;
        assert!(
            until(Duration::from_secs(2), || stream.stats().frames
                > frames + 4800),
            "{direction:?} stopped calling back on the new default: {:?}",
            stream.stats(),
        );
        assert_eq!(stream.failed(), None);
        drop(stream);
        drop(default);
    }
}

/// Moves this process's streams of a direction to `device`, as a user would in a mixer.
fn move_ours(direction: Direction, device: &str) {
    let pactl = |arguments: &[&str]| {
        let output = std::process::Command::new("pactl")
            .args(arguments)
            .output()
            .expect("pactl");
        assert!(output.status.success(), "pactl {arguments:?}");
        String::from_utf8(output.stdout).expect("pactl's output")
    };
    let rows = |text: &str| -> Vec<Vec<String>> {
        text.lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    };
    let me = super::wire::program();
    let clients: Vec<String> = rows(&pactl(&["list", "short", "clients"]))
        .into_iter()
        .filter(|row| row.get(2) == Some(&me))
        .map(|row| row[0].clone())
        .collect();
    let (list, command) = match direction {
        Direction::Input => ("source-outputs", "move-source-output"),
        Direction::Output => ("sink-inputs", "move-sink-input"),
    };
    let streams = rows(&pactl(&["list", "short", list]));
    let ours: Vec<&Vec<String>> = streams
        .iter()
        .filter(|row| row.get(2).is_some_and(|client| clients.contains(client)))
        .collect();
    assert!(!ours.is_empty(), "no stream of ours among {streams:?}");
    for row in ours {
        pactl(&[command, &row[0], device]);
    }
}

/// A stream on the default that is moved elsewhere goes back to the default: by itself, as
/// neither server moves it back.
#[test]
fn a_stream_moved_off_the_default_goes_back() {
    if !changes_allowed() {
        return;
    }
    for direction in [Direction::Output, Direction::Input] {
        let Some(sink) = NullSink::load("duydas_aside") else {
            return;
        };
        let (aside, home) = match direction {
            Direction::Output => (sink.name.clone(), SINK.to_owned()),
            Direction::Input => (format!("{}.monitor", sink.name), format!("{SINK}.monitor")),
        };
        let config = Config {
            device: None,
            channels: 2,
        };
        let stream = match direction {
            Direction::Output => play(&config, |samples| samples.fill(0.0)),
            Direction::Input => capture(&config, |_| {}),
        };
        let Some(stream) = or_skip("default device", stream) else {
            return;
        };
        assert_eq!(
            stream.inner.device(),
            home,
            "{direction:?} not on the default"
        );
        move_ours(direction, &aside);
        let back = || stream.inner.device() == home && stream.stats().moves >= 2;
        assert!(
            until(Duration::from_secs(5), back),
            "{direction:?} on {} rather than back on {home}: {:?}",
            stream.inner.device(),
            stream.stats(),
        );
        let frames = stream.stats().frames;
        assert!(
            until(Duration::from_secs(2), || stream.stats().frames
                > frames + 4800),
            "{direction:?} stopped calling back once back: {:?}",
            stream.stats(),
        );
        assert_eq!(stream.failed(), None);
    }
}

/// A stream on a device named for it stays there; when the device goes, the stream says so.
#[test]
fn a_named_device_that_goes_is_lost() {
    if !changes_allowed() {
        return;
    }
    for direction in [Direction::Output, Direction::Input] {
        let Some(mut sink) = NullSink::load("duydas_lost") else {
            return;
        };
        let config = Config {
            device: Some(match direction {
                Direction::Output => sink.name.clone(),
                Direction::Input => format!("{}.monitor", sink.name),
            }),
            channels: 2,
        };
        let stream = match direction {
            Direction::Output => play(&config, |samples| samples.fill(0.0)),
            Direction::Input => capture(&config, |_| {}),
        }
        .expect("a stream on the null sink");
        sink.unload();
        assert!(
            until(Duration::from_secs(5), || stream.failed().is_some()),
            "{direction:?}: {:?}",
            stream.stats(),
        );
        assert_eq!(stream.failed(), Some(Error::Lost), "{direction:?}");
        let frames = stream.stats().frames;
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            stream.stats().frames,
            frames,
            "{direction:?} called back after"
        );
    }
}

/// The server is there where audio is required.
#[test]
fn the_sound_server_answers() {
    match Connection::open() {
        Ok(connection) => assert!(connection.version >= 13),
        Err(error) => assert!(!required(), "{error}"),
    }
}
