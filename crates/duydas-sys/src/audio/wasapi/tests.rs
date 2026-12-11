//! What the shared tests (`audio::tests`) need of WASAPI.

use std::time::Duration;

use super::super::tests::Route;
use super::super::{Config, Direction, Error, OnInput, Stream, devices};

/// A playback stream fills the engine's buffer through the callback before it starts, so the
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
