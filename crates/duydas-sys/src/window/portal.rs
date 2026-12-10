//! The desktop's preference for light or dark, from its settings portal
//! (`org.freedesktop.portal.Settings`), on a thread of its own: the portal may take long to
//! answer, or never do so.

use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::ColorScheme;
use crate::dbus::{self, BUS, Body, Connection, Target};

/// How long a window may wait for the preference before its first frame, counted from the
/// question: long enough for a portal that runs, too short to notice.
const PATIENCE: Duration = Duration::from_millis(100);

const SETTINGS: Target<'static> = Target {
    name: "org.freedesktop.portal.Desktop",
    path: "/org/freedesktop/portal/desktop",
    interface: "org.freedesktop.portal.Settings",
};
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

/// Follows the preference until dropped.
pub(super) struct Watcher {
    shared: Arc<Shared>,
    started: Instant,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    settled: Condvar,
}

#[derive(Default)]
struct State {
    /// The preference last heard.
    scheme: Option<ColorScheme>,
    /// The preference the window was last told.
    told: Option<ColorScheme>,
    /// The portal answered, or there is none.
    settled: bool,
    stopped: bool,
    /// The connection, to end it from another thread.
    stream: Option<UnixStream>,
    /// Wakes the window's loop.
    nudge: Option<Box<dyn Fn() + Send>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn heard(&self, scheme: Option<ColorScheme>) {
        let mut state = self.lock();
        state.scheme = scheme;
        state.settled = true;
        self.settled.notify_all();
        if state.scheme != state.told
            && let Some(nudge) = &state.nudge
        {
            nudge();
        }
    }
}

impl fmt::Debug for Watcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watcher").finish_non_exhaustive()
    }
}

impl Watcher {
    /// Asks the desktop. `nudge` runs on another thread when there is news to
    /// [take](Self::take).
    pub(super) fn start(nudge: impl Fn() + Send + 'static) -> Self {
        #[cfg(test)]
        if let Some(address) = tests::SESSION.take() {
            return Self::with(move || dbus::connect(&address), nudge);
        }
        // Tests do not depend on the desktop they run on.
        let session = || match cfg!(test) {
            true => Err(io::ErrorKind::NotFound.into()),
            false => dbus::session(),
        };
        Self::with(session, nudge)
    }

    fn with(
        connect: impl FnOnce() -> io::Result<UnixStream> + Send + 'static,
        nudge: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        shared.lock().nudge = Some(Box::new(nudge));
        let theirs = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("duydas-portal".into())
            .spawn(move || {
                // It only ends with an error: no bus, no portal, or the window is gone. The
                // preference last heard stays.
                let _ = watch(&theirs, connect);
                theirs.lock().settled = true;
                theirs.settled.notify_all();
            });
        if thread.is_err() {
            shared.lock().settled = true;
        }
        Self {
            shared,
            started: Instant::now(),
        }
    }

    /// The preference, waiting a little if the desktop has not answered yet. An answer that
    /// comes later is news.
    pub(super) fn first(&self) -> Option<ColorScheme> {
        let patience = PATIENCE.saturating_sub(self.started.elapsed());
        let (mut state, _) = self
            .shared
            .settled
            .wait_timeout_while(self.shared.lock(), patience, |state| !state.settled)
            .unwrap_or_else(PoisonError::into_inner);
        state.told = state.scheme;
        state.told
    }

    /// The preference, if it is not what the window was last told.
    pub(super) fn take(&self) -> Option<Option<ColorScheme>> {
        let mut state = self.shared.lock();
        let news = state.scheme != state.told;
        state.told = state.scheme;
        news.then_some(state.scheme)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.stopped = true;
        state.nudge = None;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn watch(shared: &Shared, connect: impl FnOnce() -> io::Result<UnixStream>) -> io::Result<()> {
    let stream = connect()?;
    {
        let mut state = shared.lock();
        if state.stopped {
            return Ok(());
        }
        state.stream = Some(stream.try_clone()?);
    }
    let mut bus = Connection::open(stream)?;
    // Listening first: no change is missed while the answer is on its way.
    let rule = format!(
        "type='signal',sender='{}',path='{}',interface='{}',member='SettingChanged',arg0='{NAMESPACE}'",
        SETTINGS.name, SETTINGS.path, SETTINGS.interface
    );
    bus.notify(BUS, "AddMatch", &Body::default().str(&rule))?;
    let question = Body::default().str(NAMESPACE).str(KEY);
    let asked = bus.call(SETTINGS, "ReadOne", &question)?;
    let mut asked_old = None;
    let mut changed_since = false;
    loop {
        let message = bus.receive()?;
        if message.is_signal(SETTINGS.interface, "SettingChanged") {
            if let Some(value) = changed(&message) {
                changed_since = true;
                shared.heard(scheme(value));
            }
            continue;
        }
        let Some(reply_to) = message.reply_to else {
            continue;
        };
        let old = asked_old == Some(reply_to);
        // An answer may be from before a change.
        if (reply_to != asked && !old) || changed_since {
            continue;
        }
        if message.kind == dbus::METHOD_RETURN {
            let value = message.body("v").and_then(|mut body| body.variant_u32());
            shared.heard(value.and_then(scheme));
        } else if !old && message.error.as_deref() == Some(UNKNOWN_METHOD) {
            // Portals before version 2 only have this one.
            asked_old = Some(bus.call(SETTINGS, "Read", &question)?);
        } else {
            // No portal yet, or one without the setting: a change is still heard.
            shared.heard(None);
        }
    }
}

const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// The new value, if the signal is about this setting.
fn changed(message: &dbus::Message) -> Option<u32> {
    let mut body = message.body("ssv")?;
    if (body.str()?, body.str()?) != (NAMESPACE, KEY) {
        return None;
    }
    body.variant_u32()
}

fn scheme(value: u32) -> Option<ColorScheme> {
    match value {
        1 => Some(ColorScheme::Dark),
        2 => Some(ColorScheme::Light),
        _ => None,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;
    use crate::dbus::tests::Bus;

    const LONG: Duration = Duration::from_secs(10);

    thread_local! {
        /// The session bus of the next window of the thread.
        pub(super) static SESSION: Cell<Option<String>> = const { Cell::new(None) };
    }

    /// A desktop that prefers dark until told otherwise, for the next window of the thread.
    pub(in crate::window) struct Desktop {
        values: Option<Sender<u32>>,
        thread: Option<thread::JoinHandle<()>>,
        _bus: Bus,
    }

    impl Desktop {
        /// None without `dbus-daemon`.
        pub(in crate::window) fn start() -> Option<Self> {
            let bus = Bus::start()?;
            let mut portal = bus.connect();
            portal.own(SETTINGS.name);
            let (values, changes) = channel();
            let thread = thread::spawn(move || {
                let call = portal.serve();
                portal
                    .answer(&call, Ok(&Body::default().variant(1, 1)))
                    .expect("answered");
                for value in changes {
                    change(&mut portal, NAMESPACE, KEY, value);
                }
            });
            SESSION.set(Some(bus.address.clone()));
            Some(Self {
                values: Some(values),
                thread: Some(thread),
                _bus: bus,
            })
        }

        /// What changes the preference to another: 0 for none, 1 for dark, 2 for light.
        pub(in crate::window) fn values(&self) -> Sender<u32> {
            self.values.clone().expect("a desktop")
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            self.values = None;
            if let Some(thread) = self.thread.take()
                && !thread::panicking()
            {
                thread.join().expect("the portal");
            }
        }
    }

    fn watcher(bus: &Bus) -> (Watcher, Receiver<()>) {
        let (send, news) = channel();
        let address = bus.address.clone();
        let watcher = Watcher::with(
            move || dbus::connect(&address),
            move || {
                let _ = send.send(());
            },
        );
        (watcher, news)
    }

    /// Waits for the preference to be this one.
    fn becomes(watcher: &Watcher, news: &Receiver<()>, expected: Option<ColorScheme>) {
        loop {
            news.recv_timeout(LONG).expect("news");
            if let Some(scheme) = watcher.take() {
                assert_eq!(scheme, expected);
                return;
            }
        }
    }

    fn change(portal: &mut Connection, namespace: &str, key: &str, value: u32) {
        let body = Body::default().str(namespace).str(key).variant(1, value);
        portal
            .emit(SETTINGS.path, SETTINGS.interface, "SettingChanged", &body)
            .expect("emitted");
    }

    #[test]
    fn the_portal_tells_and_keeps_telling() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(SETTINGS.name);
        let (watcher, news) = watcher(&bus);
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("ReadOne"));
        let mut asked = call.body("ss").expect("two names");
        assert_eq!((asked.str(), asked.str()), (Some(NAMESPACE), Some(KEY)));
        portal
            .answer(&call, Ok(&Body::default().variant(1, 1)))
            .expect("answered");
        becomes(&watcher, &news, Some(ColorScheme::Dark));
        assert_eq!(watcher.first(), Some(ColorScheme::Dark));
        assert_eq!(watcher.take(), None, "told already");
        change(&mut portal, NAMESPACE, "accent-color", 2);
        change(&mut portal, "org.gnome.other", KEY, 2);
        change(&mut portal, NAMESPACE, KEY, 1);
        change(&mut portal, NAMESPACE, KEY, 0);
        becomes(&watcher, &news, None);
        change(&mut portal, NAMESPACE, KEY, 2);
        becomes(&watcher, &news, Some(ColorScheme::Light));
    }

    #[test]
    fn changes_are_newer_than_answers() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(SETTINGS.name);
        let (watcher, news) = watcher(&bus);
        let call = portal.serve();
        change(&mut portal, NAMESPACE, KEY, 2);
        portal
            .answer(&call, Ok(&Body::default().variant(1, 1)))
            .expect("answered");
        becomes(&watcher, &news, Some(ColorScheme::Light));
        change(&mut portal, NAMESPACE, KEY, 0);
        becomes(&watcher, &news, None);
    }

    #[test]
    fn old_portals_are_asked_the_old_way() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(SETTINGS.name);
        let (watcher, news) = watcher(&bus);
        let call = portal.serve();
        portal.answer(&call, Err(UNKNOWN_METHOD)).expect("answered");
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("Read"));
        portal
            .answer(&call, Ok(&Body::default().variant(2, 2)))
            .expect("answered");
        becomes(&watcher, &news, Some(ColorScheme::Light));
    }

    #[test]
    fn a_portal_that_starts_later_is_heard() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let (watcher, news) = watcher(&bus);
        // The bus itself answers that there is no portal.
        let state = watcher.shared.lock();
        let (state, timeout) = watcher
            .shared
            .settled
            .wait_timeout_while(state, LONG, |state| !state.settled)
            .expect("not poisoned");
        assert!(!timeout.timed_out());
        drop(state);
        assert_eq!(watcher.first(), None);
        let mut portal = bus.connect();
        portal.own(SETTINGS.name);
        change(&mut portal, NAMESPACE, KEY, 1);
        becomes(&watcher, &news, Some(ColorScheme::Dark));
    }

    #[test]
    fn a_portal_that_never_answers_holds_nothing_up() {
        let (ours, theirs) = UnixStream::pair().expect("a pair");
        let start = Instant::now();
        let watcher = Watcher::with(move || Ok(ours), || {});
        assert_eq!(watcher.first(), None);
        assert!(start.elapsed() < LONG);
        let thread = Arc::downgrade(&watcher.shared);
        // Dropping it ends its thread, though the bus never said a word.
        drop(watcher);
        while thread.strong_count() > 0 {
            assert!(start.elapsed() < LONG, "the thread runs on");
            thread::sleep(Duration::from_millis(1));
        }
        drop(theirs);
    }

    #[test]
    fn without_a_bus_there_is_no_preference() {
        let watcher = Watcher::with(|| Err(io::ErrorKind::NotFound.into()), || {});
        assert_eq!(watcher.first(), None);
        assert_eq!(watcher.take(), None);
    }
}
