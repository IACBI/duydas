//! Streams on the real devices. Where a machine has none, as CI runners without a virtual
//! device, they say so and pass, unless `DUYDAS_REQUIRE_AUDIO` is set.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::{Config, Direction, Error, RATE, capture, devices, play};
use super::loopback;

/// Whether a missing device fails the test rather than skips it.
fn required() -> bool {
    std::env::var_os("DUYDAS_REQUIRE_AUDIO").is_some()
}

/// The result, or None to skip where the machine has no such device.
fn or_skip<T>(what: &str, result: Result<T, Error>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(Error::NoDevice) if !required() => {
            eprintln!("skipped: no {what} on this machine");
            None
        }
        Err(Error::Denied) if !required() => {
            eprintln!("skipped: the privacy settings keep tests from the {what}");
            None
        }
        Err(error) => panic!("{what}: {error}"),
    }
}

/// How strong a frequency is in a signal, by Goertzel's algorithm.
fn power(samples: &[f32], frequency: f32) -> f32 {
    let step = TAU * frequency / RATE as f32;
    let coefficient = 2.0 * step.cos();
    let (mut before, mut last) = (0.0f32, 0.0f32);
    for &sample in samples {
        let next = sample + coefficient * last - before;
        before = last;
        last = next;
    }
    (last * last + before * before - coefficient * last * before) / samples.len() as f32
}

#[test]
fn goertzel_finds_a_tone() {
    let tone: Vec<f32> = (0..4800)
        .map(|i| (TAU * 997.0 * i as f32 / RATE as f32).sin())
        .collect();
    assert!(power(&tone, 997.0) > 1000.0 * power(&tone, 1500.0));
}

#[test]
fn devices_are_listed_with_names() {
    for direction in [Direction::Input, Direction::Output] {
        let Some(list) = or_skip("audio device", devices(direction)) else {
            return;
        };
        if list.is_empty() {
            assert!(!required(), "no {direction:?} device");
            eprintln!("skipped: no {direction:?} device on this machine");
            continue;
        }
        for device in &list {
            assert!(
                !device.id.is_empty() && !device.name.is_empty(),
                "{device:?}"
            );
        }
        let defaults = list.iter().filter(|device| device.default).count();
        assert!(defaults <= 1, "{list:#?}");
    }
}

#[test]
fn a_device_that_is_not_there_is_refused() {
    let config = Config {
        device: Some("{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}".into()),
        channels: 1,
    };
    let refused = play(&config, |_| {});
    assert_eq!(refused.err(), Some(Error::NoDevice));
}

#[test]
fn only_mono_and_stereo_are_opened() {
    let config = Config {
        device: None,
        channels: 3,
    };
    assert_eq!(play(&config, |_| {}).err(), Some(Error::Unsupported));
}

/// What a stream on the default output heard through loopback: interleaved stereo.
struct Heard(Arc<Mutex<Vec<f32>>>);

impl Heard {
    fn len(&self) -> usize {
        self.0.lock().expect("heard").len()
    }
}

fn listen() -> (Heard, super::Stream) {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let listener = loopback(
        &Config {
            device: None,
            channels: 2,
        },
        Box::new({
            let heard = Arc::clone(&heard);
            move |samples: &[f32]| heard.lock().expect("heard").extend_from_slice(samples)
        }),
    )
    .expect("loopback of the device played to");
    (Heard(heard), listener)
}

/// Tones played quietly on the default device for calls come back through loopback, each in its
/// channel and at its pitch, at the rate asked for: the samples went through the engine in the
/// format asked for.
#[test]
fn tones_played_are_heard_back() {
    const LEFT: f32 = 997.0;
    const RIGHT: f32 = 1499.0;
    for channels in [1u16, 2] {
        let config = Config {
            device: None,
            channels,
        };
        // Mono goes to both sides; stereo has a tone of its own on each.
        let tones = if channels == 1 {
            [LEFT, LEFT]
        } else {
            [LEFT, RIGHT]
        };
        let mut phases = [0.0f32; 2];
        let player = play(&config, move |out| {
            for frame in out.chunks_exact_mut(usize::from(channels)) {
                for (side, sample) in frame.iter_mut().enumerate() {
                    // Quiet: about -26 dBFS, should anyone be listening.
                    *sample = 0.05 * phases[side].sin();
                }
                for (phase, tone) in phases.iter_mut().zip(tones) {
                    *phase = (*phase + TAU * tone / RATE as f32) % TAU;
                }
            }
        });
        let Some(player) = or_skip("output device", player) else {
            return;
        };
        let (heard, listener) = listen();
        // A format the engine misread on both sides would still sound right through loopback;
        // the wall clock would not agree.
        std::thread::sleep(Duration::from_millis(200));
        let (first, from) = (heard.len(), Instant::now());
        std::thread::sleep(Duration::from_millis(800));
        let rate = (heard.len() - first) as f64 / 2.0 / from.elapsed().as_secs_f64();
        assert!(
            (rate - f64::from(RATE)).abs() < f64::from(RATE) / 20.0,
            "{channels} channels: {rate:.0} frames a second"
        );
        drop(listener);
        let stats = player.stats();
        drop(player);
        let heard = heard.0.lock().expect("heard");
        // The last part, past any start-up silence.
        let tail = &heard[heard.len() - RATE as usize / 5 * 2..];
        for (side, tone) in tones.into_iter().enumerate() {
            let samples: Vec<f32> = tail.iter().skip(side).step_by(2).copied().collect();
            let at_tone = power(&samples, tone);
            let loudest = samples
                .iter()
                .fold(0.0f32, |max, sample| max.max(sample.abs()));
            let others = [440.0, LEFT, RIGHT, 3000.0]
                .into_iter()
                .filter(|&f| f != tone);
            for other in others {
                assert!(
                    at_tone > 100.0 * power(&samples, other),
                    "{channels} channels, side {side}: {at_tone} at {tone} Hz, {} at {other} Hz, \
                     loudest sample {loudest}",
                    power(&samples, other)
                );
            }
        }
        assert!(
            stats.frames > 0 && stats.buffer >= Duration::from_millis(10),
            "{stats:?}"
        );
        eprintln!("{channels} channels: {rate:.0} frames a second, {stats:?}");
    }
}

/// Where VB-CABLE is installed, as in CI, a tone played into the cable comes out of it: a
/// stream on a named output and one on a named input, end to end through a driver.
#[test]
fn a_tone_crosses_a_virtual_cable() {
    const TONE: f32 = 997.0;
    let cable = |direction| {
        devices(direction)
            .ok()?
            .into_iter()
            .find(|device| device.name.contains("VB-Audio Virtual Cable"))
    };
    let (Some(into), Some(out_of)) = (cable(Direction::Output), cable(Direction::Input)) else {
        return eprintln!("skipped: no VB-CABLE on this machine");
    };
    let mut phase = 0.0f32;
    let _player = play(
        &Config {
            device: Some(into.id),
            channels: 1,
        },
        move |out| {
            for sample in out {
                *sample = 0.05 * phase.sin();
                phase = (phase + TAU * TONE / RATE as f32) % TAU;
            }
        },
    )
    .expect("the cable's input");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let listener = capture(
        &Config {
            device: Some(out_of.id),
            channels: 1,
        },
        {
            let heard = Arc::clone(&heard);
            move |samples| heard.lock().expect("heard").extend_from_slice(samples)
        },
    )
    .expect("the cable's output");
    let deadline = Instant::now() + Duration::from_secs(5);
    while heard.lock().expect("heard").len() < RATE as usize && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(listener);
    let heard = heard.lock().expect("heard");
    assert!(
        heard.len() >= RATE as usize,
        "{} samples in 5 s",
        heard.len()
    );
    let tail = &heard[heard.len() - RATE as usize / 5..];
    let loudest = tail
        .iter()
        .fold(0.0f32, |max, sample| max.max(sample.abs()));
    let at_tone = power(tail, TONE);
    for other in [440.0, 3000.0] {
        assert!(
            at_tone > 100.0 * power(tail, other),
            "{at_tone} at the tone, {} at {other} Hz, loudest sample {loudest}",
            power(tail, other)
        );
    }
}

#[test]
fn a_microphone_is_heard() {
    let (frames, got) = channel();
    let Some(stream) = or_skip(
        "input device",
        capture(&Config::default(), move |samples| {
            let _ = frames.send(samples.len());
        }),
    ) else {
        return;
    };
    let mut total = 0;
    let deadline = Instant::now() + Duration::from_secs(2);
    while total < RATE as usize / 10 && Instant::now() < deadline {
        total += got.recv_timeout(Duration::from_millis(500)).unwrap_or(0);
    }
    assert!(total >= RATE as usize / 10, "{total} samples in 2 s");
    assert_eq!(stream.failed(), None);
}

/// A stream on a device named by its id runs as one on the default does.
#[test]
fn a_device_named_by_its_id_plays() {
    let Some(list) = or_skip("output device", devices(Direction::Output)) else {
        return;
    };
    let Some(device) = list.into_iter().find(|device| device.default) else {
        assert!(!required(), "no default output device");
        return eprintln!("skipped: no default output device");
    };
    let calls = Arc::new(AtomicU64::new(0));
    let stream = play(
        &Config {
            device: Some(device.id),
            channels: 2,
        },
        {
            let calls = Arc::clone(&calls);
            move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            }
        },
    )
    .expect("the default device, by its id");
    let deadline = Instant::now() + Duration::from_secs(2);
    // The first call fills the buffer before the device starts; the rest come as it plays.
    while calls.load(Ordering::Relaxed) < 5 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(calls.load(Ordering::Relaxed) >= 5, "{:?}", stream.stats());
    assert_eq!(stream.failed(), None);
}

/// Dropping a stream waits for a callback under way, and none comes after.
#[test]
fn a_stream_stops_when_dropped() {
    let calls = Arc::new(AtomicU64::new(0));
    let (entered, under_way) = channel();
    let (finish, finished) = channel::<()>();
    let Some(stream) = or_skip(
        "output device",
        play(&Config::default(), {
            let calls = Arc::clone(&calls);
            move |_| {
                // The fourth call comes once the device runs, and waits to be let go.
                if calls.fetch_add(1, Ordering::SeqCst) == 3 {
                    let _ = entered.send(());
                    let _ = finished.recv_timeout(Duration::from_secs(5));
                }
            }
        }),
    ) else {
        return;
    };
    under_way
        .recv_timeout(Duration::from_secs(2))
        .expect("a call once the device runs");
    let stop = Arc::clone(&stream.inner.stop);
    let (dropped, done) = channel();
    let dropper = std::thread::spawn({
        let calls = Arc::clone(&calls);
        move || {
            drop(stream);
            let _ = dropped.send(calls.load(Ordering::SeqCst));
        }
    });
    // The drop has begun once it has set stop; it then waits for the callback.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !stop.is_set() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(stop.is_set(), "the drop began");
    assert!(
        done.recv_timeout(Duration::from_millis(100)).is_err(),
        "the drop waits for the callback"
    );
    finish.send(()).expect("the callback waits");
    let made = done
        .recv_timeout(Duration::from_secs(2))
        .expect("the drop returns once the callback has");
    dropper.join().expect("dropper");
    assert_eq!(made, 4, "calls when the drop returned");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(Ordering::SeqCst), made, "called after the drop");
}

/// A callback may drop its own stream: the drop returns, and no call comes after it.
fn drops_itself(open: impl FnOnce(Box<dyn FnMut() + Send>) -> Result<super::super::Stream, Error>) {
    let slot = Arc::new(Mutex::new(None::<super::super::Stream>));
    let calls = Arc::new(AtomicU64::new(0));
    // The calls made when the drop returned, once it has.
    let at_drop = Arc::new(Mutex::new(None));
    let stream = open(Box::new({
        let (slot, calls, at_drop) = (Arc::clone(&slot), Arc::clone(&calls), Arc::clone(&at_drop));
        move || {
            let made = calls.fetch_add(1, Ordering::SeqCst) + 1;
            // Slower than the device, so that capture has more packets waiting at the drop.
            std::thread::sleep(Duration::from_millis(25));
            // Out of the lock first: the stream's drop ends this thread's last borrow of it.
            let stream = slot.lock().expect("slot").take();
            if let Some(stream) = stream {
                drop(stream);
                *at_drop.lock().expect("at drop") = Some(made);
            }
        }
    }));
    let Some(stream) = or_skip("device", stream) else {
        return;
    };
    *slot.lock().expect("slot") = Some(stream);
    let deadline = Instant::now() + Duration::from_secs(2);
    while at_drop.lock().expect("at drop").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let made = at_drop
        .lock()
        .expect("at drop")
        .expect("the drop returned in the callback");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(Ordering::SeqCst), made, "called after the drop");
}

#[test]
fn a_callback_can_drop_its_own_stream() {
    drops_itself(|mut hook| play(&Config::default(), move |_| hook()));
    // Where the drop falls in a capture pass is up to timing: one at the end of a pass would
    // stop even without the check between packets, so it is tried a few times.
    for _ in 0..3 {
        drops_itself(|mut hook| capture(&Config::default(), move |_| hook()));
    }
}

/// A callback slower than the device still lets the stream stop, and the stream counts what it
/// lost.
#[test]
fn a_slow_callback_loses_audio_but_stops() {
    let slow = |_: usize| std::thread::sleep(Duration::from_millis(30));
    let Some(input) = or_skip(
        "input device",
        capture(&Config::default(), move |samples| slow(samples.len())),
    ) else {
        return;
    };
    let Some(output) = or_skip(
        "output device",
        play(&Config::default(), move |samples| slow(samples.len())),
    ) else {
        return;
    };
    std::thread::sleep(Duration::from_millis(500));
    let (heard, played) = (input.stats(), output.stats());
    for stream in [input, output] {
        let from = Instant::now();
        drop(stream);
        assert!(
            from.elapsed() < Duration::from_millis(500),
            "{:?} to stop",
            from.elapsed()
        );
    }
    assert!(heard.gaps > 0, "{heard:?}");
    assert!(played.gaps > 0, "{played:?}");
}

#[test]
fn a_callback_that_panics_stops_its_stream() {
    // The first call fills the buffer before the device starts: the start fails.
    match play(&Config::default(), |_| panic!("on purpose, at the start")) {
        Err(Error::NoDevice) if !required() => return eprintln!("skipped: no output device"),
        refused => assert_eq!(refused.err(), Some(Error::Panicked)),
    }
    // A later one stops the stream, which says why.
    let mut calls = 0;
    let stream = play(&Config::default(), move |_| {
        calls += 1;
        assert!(calls < 3, "on purpose, later");
    })
    .expect("started");
    let deadline = Instant::now() + Duration::from_secs(2);
    while stream.failed().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(stream.failed(), Some(Error::Panicked));
}
