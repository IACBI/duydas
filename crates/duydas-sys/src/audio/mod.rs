//! Audio capture and playback, at 48 kHz in 32-bit float samples (ADR 0043).
//!
//! A stream runs on a thread of its own and calls back with each piece of audio as the device
//! takes or gives it. The callback runs where a late answer is heard as a gap: it must not
//! block, allocate much or wait on locks that other threads hold for long.
//!
//! The system converts between this format and the device's, so every device looks the same
//! here. A stream on the default device follows the default when the user changes it, or when
//! the device goes.

use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

#[cfg(target_os = "macos")]
mod coreaudio;
#[cfg(target_os = "macos")]
use coreaudio as imp;
#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
use wasapi as imp;

#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "linux")]
use pulse as imp;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
use unsupported as imp;

#[cfg(all(test, any(windows, target_os = "macos", target_os = "linux")))]
mod tests;

/// Samples per second, per channel, of every stream.
pub const RATE: u32 = 48_000;

/// Which way audio goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// From a microphone or another input.
    Input,
    /// To speakers or headphones.
    Output,
}

/// A device that can take or give audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// What names the device to [`Config::device`]; it stays the same across restarts.
    pub id: String,
    /// What the user calls it, in the system's language.
    pub name: String,
    /// Whether it is the default device for calls.
    pub default: bool,
}

/// What a stream is opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The device, by [`Device::id`]; `None` for the default device for calls, which the
    /// stream follows as it changes.
    pub device: Option<String>,
    /// 1 for mono, 2 for stereo; samples are interleaved.
    pub channels: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device: None,
            channels: 1,
        }
    }
}

/// Why audio could not be had.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Not on this system yet.
    Unsupported,
    /// No such device, or none at all; or the system's audio service is not running.
    NoDevice,
    /// Another program holds the device for itself.
    Busy,
    /// The device went: unplugged, or turned off.
    Lost,
    /// The system's privacy settings keep this program from the device, as they can the
    /// microphone.
    Denied,
    /// The callback panicked, and the stream stopped. Where panics abort, as in Duydaş's release
    /// builds, the process ends instead.
    Panicked,
    /// The system refused, for another reason.
    Os {
        /// What was called.
        call: &'static str,
        /// The code it gave.
        code: i32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("audio is not supported on this system yet"),
            Self::NoDevice => f.write_str("no audio device"),
            Self::Busy => f.write_str("another program holds the audio device"),
            Self::Lost => f.write_str("the audio device went"),
            Self::Denied => {
                f.write_str("the system's privacy settings do not allow this audio device")
            }
            Self::Panicked => f.write_str("the audio callback panicked"),
            Self::Os { call, code } => write!(f, "{call} failed: 0x{code:08x}"),
        }
    }
}

impl std::error::Error for Error {}

/// The devices that can go this way, as they are now.
pub fn devices(direction: Direction) -> Result<Vec<Device>, Error> {
    imp::devices(direction)
}

/// Starts taking audio from a device: `on_input` gets each piece as it comes, as interleaved
/// samples. Returns once the device runs.
pub fn capture(
    config: &Config,
    on_input: impl FnMut(&[f32]) + Send + 'static,
) -> Result<Stream, Error> {
    check(config)?;
    imp::capture(config, Box::new(on_input)).map(|inner| Stream { inner })
}

/// Starts giving audio to a device: `on_output` fills each piece the device asks for, as
/// interleaved samples, which come as silence. Returns once the device runs.
pub fn play(
    config: &Config,
    on_output: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream, Error> {
    check(config)?;
    imp::play(config, Box::new(on_output)).map(|inner| Stream { inner })
}

fn check(config: &Config) -> Result<(), Error> {
    match config.channels {
        1 | 2 => Ok(()),
        _ => Err(Error::Unsupported),
    }
}

/// A running stream. It stops when dropped, once its callback has returned; a callback that
/// drops its own stream ends it when it returns. On macOS a stream dropped in any stream's
/// callback is not waited for either: streams on one device call back on one thread, which must
/// not wait for itself. That stream then stops on its own, and a call of its own under way may end
/// after the drop returns.
#[derive(Debug)]
pub struct Stream {
    inner: imp::Stream,
}

impl Stream {
    /// How things stand.
    pub fn stats(&self) -> Stats {
        self.inner.status().stats()
    }

    /// Why the stream does not run now, if it does not: it may run again, on another default
    /// device or, on Windows, on its own.
    pub fn failed(&self) -> Option<Error> {
        self.inner.status().failed()
    }
}

/// How a stream stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames passed to or from the callback: one sample per channel each.
    pub frames: u64,
    /// Times the device lost audio between two pieces: it ran ahead of the callback.
    pub gaps: u64,
    /// Times the stream moved to another device.
    pub moves: u32,
    /// The most audio that waits in the system's buffer for the stream. On Windows it grows
    /// when playback first runs dry.
    pub buffer: Duration,
}

/// What a stream's thread tells the stream.
#[derive(Debug, Default)]
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(dead_code)
)]
pub(crate) struct Status {
    frames: AtomicU64,
    gaps: AtomicU64,
    moves: AtomicU32,
    buffer: AtomicU64,
    failed: Mutex<Option<Error>>,
}

#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(dead_code)
)]
impl Status {
    fn stats(&self) -> Stats {
        Stats {
            frames: self.frames.load(Ordering::Relaxed),
            gaps: self.gaps.load(Ordering::Relaxed),
            moves: self.moves.load(Ordering::Relaxed),
            buffer: Duration::from_nanos(self.buffer.load(Ordering::Relaxed)),
        }
    }

    fn failed(&self) -> Option<Error> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_failed(&self, error: Option<Error>) {
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    fn add_frames(&self, frames: u64) {
        self.frames.fetch_add(frames, Ordering::Relaxed);
    }

    fn add_gap(&self) {
        self.gaps.fetch_add(1, Ordering::Relaxed);
    }

    fn add_move(&self) {
        self.moves.fetch_add(1, Ordering::Relaxed);
    }

    fn set_buffer(&self, buffer: Duration) {
        let nanos = u64::try_from(buffer.as_nanos()).unwrap_or(u64::MAX);
        self.buffer.store(nanos, Ordering::Relaxed);
    }
}

/// What a capture stream calls.
pub(crate) type OnInput = Box<dyn FnMut(&[f32]) + Send>;
/// What a playback stream calls.
pub(crate) type OnOutput = Box<dyn FnMut(&mut [f32]) + Send>;
