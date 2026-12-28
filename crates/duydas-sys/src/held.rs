//! Whether one key is held down, whichever program has the keyboard, for push-to-talk (ADR 0118).
//!
//! Nothing here can tell what is typed. Only keys that write nothing can be asked for, and the
//! systems are asked in the way that tells the least.

use std::fmt;
use std::str::FromStr;

#[cfg(any(windows, target_os = "linux"))]
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
#[cfg(any(windows, target_os = "linux"))]
use std::thread;
#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;

#[cfg(target_os = "macos")]
#[path = "held/macos.rs"]
mod imp;

#[cfg(target_os = "linux")]
#[path = "held/linux.rs"]
mod imp;

#[cfg(windows)]
#[path = "held/windows.rs"]
mod imp;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    use super::{Choice, Event, Key, Tell, Why};

    #[derive(Debug)]
    pub(super) struct Watch;

    impl Watch {
        pub(super) fn start(_: Option<Key>, _: &str, mut tell: Tell) -> Self {
            tell(Event::Lost(Why::Unsupported));
            Self
        }
    }

    pub(super) fn choice() -> Choice {
        Choice::Keys(Vec::new())
    }
}

/// How often the key is looked at where the system does not tell.
#[cfg(any(windows, target_os = "linux"))]
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// A key that writes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Key {
    /// F1 to F24. There are no others.
    F(u8),
    /// The right Ctrl key.
    RightControl,
    /// Scroll Lock.
    ScrollLock,
}

const RIGHT_CONTROL: &str = "right-ctrl";
const SCROLL_LOCK: &str = "scroll-lock";

impl fmt::Display for Key {
    /// The same in every language, for files.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::F(number) => write!(f, "f{number}"),
            Self::RightControl => f.write_str(RIGHT_CONTROL),
            Self::ScrollLock => f.write_str(SCROLL_LOCK),
        }
    }
}

/// No key has this name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchKey;

impl fmt::Display for NoSuchKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no such key")
    }
}

impl std::error::Error for NoSuchKey {}

impl FromStr for Key {
    type Err = NoSuchKey;

    /// From what [`Display`](fmt::Display) writes.
    fn from_str(name: &str) -> Result<Self, NoSuchKey> {
        let all = (1..=24).map(Self::F);
        let mut all = all.chain([Self::RightControl, Self::ScrollLock]);
        all.find(|key| key.to_string() == name).ok_or(NoSuchKey)
    }
}

/// Who decides on the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The app does, among these.
    Keys(Vec<Key>),
    /// The system asks the user itself.
    System,
}

/// Who decides on the key here.
#[must_use]
pub fn choice() -> Choice {
    imp::choice()
}

/// What a [`Watch`] tells.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The key went down (true) or came up. At first it is up.
    Held(bool),
    /// What the system calls the key, where it asks the user for it. It is empty if the system does not
    /// say, or if there is none any more.
    Named(String),
    /// The key cannot be watched, or not any more. Nothing comes after this.
    Lost(Why),
}

/// Why a key cannot be watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// None was chosen, or none that there is here.
    NoKey,
    /// It belongs to another program.
    Taken,
    /// The system has no way to do it, or does not let the app.
    Unsupported,
}

type Tell = Box<dyn FnMut(Event) + Send>;

/// Watches one key until it is dropped.
#[derive(Debug)]
pub struct Watch {
    _imp: imp::Watch,
}

impl Watch {
    /// Watches this key. Where the system decides on it, that is only what the user is offered, and
    /// `purpose` tells them what it is for, in their language.
    ///
    /// `tell` is called on another thread and has to return at once. What was on its way when this is
    /// dropped may still come.
    ///
    /// On macOS, [`window::run`](crate::window::run) has to run for anything to come.
    pub fn start(
        key: Option<Key>,
        purpose: &str,
        tell: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        Self {
            _imp: imp::Watch::start(key, purpose, Box::new(tell)),
        }
    }
}

/// Looks at a key again and again, on a thread of its own, until this is dropped.
#[cfg(any(windows, target_os = "linux"))]
#[derive(Debug)]
struct Looking {
    /// Its end is what the thread waits for between two looks.
    _until: Sender<()>,
}

#[cfg(any(windows, target_os = "linux"))]
impl Looking {
    /// `open` gives what says whether the key is down, on that thread.
    fn start<L: FnMut() -> bool>(
        open: impl FnOnce() -> Result<L, Why> + Send + 'static,
        tell: Tell,
    ) -> Self {
        let (until, stopped) = channel();
        let tell = std::sync::Arc::new(std::sync::Mutex::new(tell));
        let theirs = std::sync::Arc::clone(&tell);
        let say = |tell: &std::sync::Mutex<Tell>, event| {
            let mut tell = tell
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tell(event);
        };
        let thread = thread::Builder::new()
            .name("duydas-key".into())
            .spawn(move || {
                let mut is_down = match open() {
                    Ok(is_down) => is_down,
                    Err(why) => return say(&theirs, Event::Lost(why)),
                };
                let mut was_down = false;
                loop {
                    let now = is_down();
                    if now != was_down {
                        was_down = now;
                        say(&theirs, Event::Held(now));
                    }
                    match stopped.recv_timeout(LOOK_EVERY) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            });
        if thread.is_err() {
            say(&tell, Event::Lost(Why::Unsupported));
        }
        Self { _until: until }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_by_their_names() {
        for (key, name) in [
            (Key::F(1), "f1"),
            (Key::F(24), "f24"),
            (Key::RightControl, "right-ctrl"),
            (Key::ScrollLock, "scroll-lock"),
        ] {
            assert_eq!(key.to_string(), name);
            assert_eq!(name.parse(), Ok(key));
        }
        for name in ["", "f0", "f25", "f01", "F1", "f+1", "a", "ctrl"] {
            assert_eq!(name.parse::<Key>(), Err(NoSuchKey), "{name}");
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_change_is_told_once_and_nothing_after_the_end() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        const LONG: Duration = Duration::from_secs(10);
        let down = Arc::new(AtomicBool::new(false));
        let (say, told) = mpsc::channel();
        let theirs = Arc::clone(&down);
        let tell = Box::new(move |event| {
            let _ = say.send(event);
        });
        let watch = Looking::start(move || Ok(move || theirs.load(Ordering::SeqCst)), tell);
        assert!(told.recv_timeout(LOOK_EVERY * 5).is_err(), "it is up");
        for now in [true, false, true] {
            down.store(now, Ordering::SeqCst);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(now)));
        }
        assert!(told.recv_timeout(LOOK_EVERY * 5).is_err(), "only once");
        drop(watch);
        // The thread is gone, and what it told with it.
        assert_eq!(
            told.recv_timeout(LONG),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );

        let (say, told) = mpsc::channel();
        let tell = Box::new(move |event| {
            let _ = say.send(event);
        });
        let none = || Err::<fn() -> bool, _>(Why::NoKey);
        let _watch = Looking::start(none, tell);
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Lost(Why::NoKey)));
    }
}
