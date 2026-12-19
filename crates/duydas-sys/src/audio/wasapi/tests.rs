//! What the shared tests (`audio::tests`) need of WASAPI.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::super::tests::{Route, or_skip};
use super::super::{Config, Direction, Error, OnInput, Stream, devices};

/// A playback stream fills what it keeps queued through the callback before it starts, so the
/// first call comes before `play` returns.
pub(in crate::audio) const FILLS_FIRST: bool = true;

/// Half the 20 ms a stream asks the engine for.
pub(in crate::audio) const MIN_BUFFER: Duration = Duration::from_millis(10);

/// Through VB-CABLE where it is installed, as in CI, whose runners hear only silence through
/// loopback; otherwise through loopback of the default device for calls.
pub(in crate::audio) fn route() -> Option<Route> {
    let cable = |direction| {
        devices(direction)
            .ok()?
            .into_iter()
            .find(|device| device.name.contains("VB-Audio Virtual Cable"))
            .map(|device| device.id)
    };
    Some(match (cable(Direction::Output), cable(Direction::Input)) {
        (Some(into), Some(out_of)) => Route {
            play_on: Some(into),
            hear_from: Some(out_of),
        },
        _ => Route {
            play_on: None,
            hear_from: None,
        },
    })
}

/// Starts hearing what the route plays, with `config`, which names `route.hear_from`.
pub(in crate::audio) fn hear(
    route: &Route,
    config: &Config,
    on_input: OnInput,
) -> Result<Stream, Error> {
    match route.hear_from {
        Some(_) => super::capture(config, on_input),
        None => super::loopback(config, on_input),
    }
    .map(|inner| Stream { inner })
}

#[test]
fn playback_queues_a_period_and_a_little_more() {
    const MS: i64 = 10_000;
    for (buffer, period, expected) in [
        // The usual: two periods of 10 ms and what converting the rate adds.
        (1056, 10 * MS, 528),
        (960, 10 * MS, 528),
        // A short period: half the buffer.
        (960, 3 * MS, 480),
        // A long one: all there is.
        (960, 20 * MS, 960),
        (960, i64::MAX / 48_000, 960),
        (0, 10 * MS, 0),
    ] {
        assert_eq!(super::queue(buffer, period), expected, "{buffer} {period}");
    }
}

#[test]
fn playback_that_runs_dry_queues_more() {
    let piece = Arc::new(AtomicUsize::new(0));
    let mut calls = 0;
    let played = super::play(
        &Config::default(),
        Box::new({
            let piece = Arc::clone(&piece);
            move |out| {
                calls += 1;
                if calls == 10 {
                    piece.store(out.len(), Ordering::Relaxed);
                }
                if calls == 20 {
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
        }),
    );
    let Some(inner) = or_skip("output device", played) else {
        return;
    };
    let stream = Stream { inner };
    let before = stream.stats();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let after = loop {
        let stats = stream.stats();
        if stats.gaps > 0 && stats.buffer >= Duration::from_millis(20) {
            break stats;
        }
        assert!(std::time::Instant::now() < deadline, "{stats:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    // A busy machine may have run dry before it was asked, and an engine that takes 20 ms at a
    // time has the whole buffer filled from the start.
    if before.gaps == 0 && piece.load(Ordering::Relaxed) < 700 {
        assert!(before.buffer < after.buffer, "{before:?} {after:?}");
    }
    // And it goes on as before.
    while stream.stats().frames < after.frames + 10_000 {
        assert!(std::time::Instant::now() < deadline, "{:?}", stream.stats());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stream.stats().buffer, after.buffer);
    assert_eq!(stream.failed(), None);
}
