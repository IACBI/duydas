//! What the user is told outside of the window on Linux, through the desktop's notifications
//! (`org.freedesktop.Notifications`). One thread writes to the bus and waits for its answers,
//! another one reads, so the window waits for neither.

use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use super::{NextNotice, Notice};
use crate::dbus::{self, BUS, Body, Connection, Incoming, Message, Target};

const NOTIFICATIONS: Target<'static> = Target {
    name: "org.freedesktop.Notifications",
    path: "/org/freedesktop/Notifications",
    interface: "org.freedesktop.Notifications",
};

/// How long the window's end waits for the last notification to be taken back.
const END: Duration = Duration::from_millis(500);

/// The user chose the notification. With this, the desktop lets the window come to the front.
pub(super) type Chosen = Option<String>;

/// The notifications of a window, of which there is one at a time.
pub(super) struct Notices {
    /// `None` only while this is dropped.
    to: Option<Sender<()>>,
    /// Hangs up once the last one is taken back.
    end: Receiver<()>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Nothing piles up here if the desktop is slow.
    next: NextNotice,
    /// The notification that is there. 0 is none.
    shown: u32,
    /// The one that the user may still choose, also from the desktop's list of old ones.
    last: u32,
    /// The call whose answer is awaited.
    asked: Option<u32>,
    token: Chosen,
    chosen: Option<Chosen>,
    /// The connection, to end it from another thread.
    stream: Option<UnixStream>,
    /// The window goes.
    is_over: bool,
}

impl State {
    /// Ends the connection, and with it the thread that reads.
    fn hang_up(&mut self) {
        (self.shown, self.last, self.asked, self.token) = (0, 0, None, None);
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl fmt::Debug for Notices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notices").finish_non_exhaustive()
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Notices {
    /// Starts without a word to the desktop. `app` is the app's name for the user. `nudge` runs on
    /// another thread once there is something to [take](Self::take).
    pub(super) fn start(app: &str, nudge: impl Fn() + Clone + Send + 'static) -> Self {
        #[cfg(test)]
        let session = {
            // Tests do not show anything on the desktop they run on.
            let address = tests::SESSION.take();
            move || match &address {
                Some(address) => dbus::connect(address),
                None => Err(io::ErrorKind::NotFound.into()),
            }
        };
        #[cfg(not(test))]
        let session = dbus::session;
        let (to, notices) = channel();
        let (ending, end) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let (theirs, app) = (Arc::clone(&state), app.to_owned());
        // Without the thread, nobody is told anything.
        let _ = thread::Builder::new()
            .name("duydas-notices".into())
            .spawn(move || {
                run(&notices, &app, &theirs, session, nudge);
                drop(ending);
            });
        Self {
            to: Some(to),
            end,
            state,
        }
    }

    pub(super) fn tell(&self, notice: Option<Notice>) {
        let is_known = lock(&self.state).next.put(notice);
        if let Some(to) = self.to.as_ref().filter(|_| !is_known) {
            let _ = to.send(());
        }
    }

    /// Whether the user chose the notification since the last call.
    pub(super) fn take(&self) -> Option<Chosen> {
        lock(&self.state).chosen.take()
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        // Nobody is told of what still waits.
        let mut state = lock(&self.state);
        state.is_over = true;
        state.next = NextNotice::default();
        drop(state);
        self.to = None;
        let _ = self.end.recv_timeout(END);
        // The desktop may not answer. Both threads end with the connection.
        lock(&self.state).hang_up();
    }
}

fn run(
    notices: &Receiver<()>,
    app: &str,
    state: &Arc<Mutex<State>>,
    connect: impl Fn() -> io::Result<UnixStream>,
    nudge: impl Fn() + Clone + Send + 'static,
) {
    let mut desktop = None;
    while notices.recv().is_ok() {
        let Some(mut notice) = lock(state).next.take() else {
            continue;
        };
        // The desktop's notifications may start later than the app, or anew.
        if desktop.is_none() && notice.is_some() {
            let opened = connect().and_then(|bus| Desktop::open(bus, state, nudge.clone()));
            desktop = opened.map_err(|_| lock(state).hang_up()).ok();
            // That may have taken long, and the user may be back by now.
            let mut state = lock(state);
            if desktop.is_none() || state.is_over {
                continue;
            }
            state.next.put_back(notice);
            notice = state.next.take().flatten();
        }
        // Some desktops show the whole of it once more.
        if notice.as_ref().is_some_and(|notice| notice.is_only_count) {
            continue;
        }
        if let Some(it) = &mut desktop
            && it.tell(app, notice.as_ref()).is_err()
        {
            lock(state).hang_up();
            desktop = None;
        }
    }
    if let Some(mut desktop) = desktop {
        let _ = desktop.tell(app, None);
    }
}

struct Desktop {
    bus: Connection,
    state: Arc<Mutex<State>>,
    /// Something comes for each answer.
    answers: Receiver<()>,
    /// It takes `<` and `&` for markup.
    has_markup: bool,
}

impl Desktop {
    fn open(
        stream: UnixStream,
        state: &Arc<Mutex<State>>,
        nudge: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let mut shared = lock(state);
        if shared.is_over {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        shared.stream = Some(stream.try_clone()?);
        drop(shared);
        let (mut bus, _) = Connection::join(stream)?;
        let rule = format!(
            "type='signal',sender='{}',interface='{}'",
            NOTIFICATIONS.name, NOTIFICATIONS.interface
        );
        bus.notify(BUS, "AddMatch", &Body::default().str(&rule))?;
        let asked = bus.call(NOTIFICATIONS, "GetCapabilities", &Body::default())?;
        let has_markup = loop {
            let message = bus.receive()?;
            if message.reply_to == Some(asked) {
                // Whoever does not know this must not guess: a message could be taken for markup.
                let known = (message.kind == dbus::METHOD_RETURN).then(|| has_markup(&message));
                break known.flatten().ok_or(io::ErrorKind::InvalidData)?;
            }
        };
        let (answered, answers) = channel();
        let (incoming, theirs) = (bus.incoming()?, Arc::clone(state));
        thread::Builder::new()
            .name("duydas-noticed".into())
            .spawn(move || read(incoming, &theirs, &answered, nudge))?;
        Ok(Self {
            bus,
            state: Arc::clone(state),
            answers,
            has_markup,
        })
    }

    fn tell(&mut self, app: &str, notice: Option<&Notice>) -> io::Result<()> {
        let Some(notice) = notice else {
            let mut state = lock(&self.state);
            (state.last, state.token) = (0, None);
            let shown = std::mem::take(&mut state.shown);
            drop(state);
            if shown != 0 {
                let body = Body::default().u32(shown);
                self.bus.notify(NOTIFICATIONS, "CloseNotification", &body)?;
            }
            return Ok(());
        };
        let text = if self.has_markup {
            let text = notice.text.replace('&', "&amp;");
            text.replace('<', "&lt;").replace('>', "&gt;")
        } else {
            notice.text.clone()
        };
        let mut state = lock(&self.state);
        state.asked = Some(self.bus.next_serial());
        let shown = state.shown;
        drop(state);
        let body = Body::default()
            .str(app)
            .u32(shown)
            // No icon.
            .str("")
            .str(&notice.title)
            .str(&text)
            .and("as", |actions| {
                actions.array("s", |action| {
                    // The click on the notification itself, and its name where it is a button.
                    action.str("default");
                    action.str(app);
                });
            })
            .and("a{sv}", |hints| {
                hints.array("{sv}", |hints| {
                    hints.structure(|hint| {
                        hint.str("category");
                        hint.variant("s", |value| value.str("im.received"));
                    });
                    if notice.is_quiet {
                        hints.structure(|hint| {
                            hint.str("suppress-sound");
                            hint.variant("b", |value| value.bool(true));
                        });
                    }
                });
            })
            // For as long as the desktop likes.
            .and("i", |time| time.i32(-1));
        self.bus.call(NOTIFICATIONS, "Notify", &body)?;
        // The next one has to name this one, to take its place.
        let answer = self.answers.recv();
        answer.map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

fn has_markup(message: &Message) -> Option<bool> {
    let mut body = message.body("as")?;
    let end = body.array("s")?;
    let mut has_markup = false;
    while body.at() < end {
        has_markup |= body.str()? == "body-markup";
    }
    Some(has_markup)
}

fn read(mut incoming: Incoming, state: &Mutex<State>, answered: &Sender<()>, nudge: impl Fn()) {
    while let Ok(message) = incoming.receive() {
        let mut state = lock(state);
        if message.reply_to.is_some() {
            if message.reply_to != state.asked {
                continue;
            }
            state.asked = None;
            // After an error, the one before is still there.
            let id = (message.kind == dbus::METHOD_RETURN)
                .then(|| message.body("u").and_then(|mut body| body.u32()));
            if let Some(id) = id.flatten() {
                // The user may just be choosing the one that it takes the place of.
                state.token = state.token.take().filter(|_| state.last == id);
                (state.shown, state.last) = (id, id);
            }
            drop(state);
            if answered.send(()).is_err() {
                return;
            }
        } else if message.is_signal(NOTIFICATIONS.interface, "NotificationClosed") {
            let id = message.body("uu").and_then(|mut body| body.u32());
            if id == Some(state.shown) {
                state.shown = 0;
            }
        } else if message.is_signal(NOTIFICATIONS.interface, "ActivationToken") {
            // Comes right before the choice.
            if let Some(token) = about(&message, state.last) {
                state.token = Some(token.to_owned());
            }
        } else if message.is_signal(NOTIFICATIONS.interface, "ActionInvoked")
            && about(&message, state.last).is_some()
        {
            let token = state.token.take();
            state.chosen = Some(token);
            drop(state);
            nudge();
        }
    }
}

/// What a signal says of our notification. Others are none of our business.
fn about(message: &Message, ours: u32) -> Option<&str> {
    let mut body = message.body("us")?;
    let id = body.u32()?;
    (id == ours && ours != 0).then(|| body.str())?
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::dbus::tests::Bus;

    const LONG: Duration = Duration::from_secs(10);

    thread_local! {
        /// The session bus of the next window of the thread.
        pub(super) static SESSION: Cell<Option<String>> = const { Cell::new(None) };
    }

    /// A desktop whose user chooses the first notification, for the next window of the thread.
    pub(in crate::window) struct Desktop {
        thread: thread::JoinHandle<u32>,
        _bus: Bus,
    }

    impl Desktop {
        /// The choice comes with this token. None without `dbus-daemon`.
        pub(in crate::window) fn start(token: String) -> Option<Self> {
            let bus = Bus::start()?;
            let mut desktop = desktop(&bus);
            let thread = thread::spawn(move || {
                capabilities(&mut desktop, &["actions"]);
                notified(&mut desktop, 7);
                let about = |text: &str| Body::default().u32(7).str(text);
                emit(&mut desktop, "ActivationToken", &about(&token));
                emit(&mut desktop, "ActionInvoked", &about("default"));
                closed(&mut desktop)
            });
            SESSION.set(Some(bus.address.clone()));
            Some(Self { thread, _bus: bus })
        }

        /// The window took its notification back.
        pub(in crate::window) fn end(self) {
            assert_eq!(self.thread.join().expect("the desktop"), 7);
        }
    }

    /// Notifies, and ends once the user chose that.
    #[derive(Default)]
    pub(in crate::window) struct Noticed {
        is_told: bool,
    }

    impl crate::window::Handler for Noticed {
        fn event(&mut self, cx: &mut crate::window::Context, event: crate::window::Event) {
            if event == crate::window::Event::NoticeChosen {
                // What the backend did with the token is sent before the end.
                cx.exit();
            } else if !std::mem::replace(&mut self.is_told, true) {
                cx.notify(notice("Ayşe", false).as_ref());
            }
        }
    }

    fn start(bus: &Bus) -> (Notices, Receiver<()>) {
        let (tell, news) = channel();
        SESSION.set(Some(bus.address.clone()));
        let nudge = move || {
            let _ = tell.send(());
        };
        (Notices::start("Duydaş", nudge), news)
    }

    fn notice(title: &str, is_quiet: bool) -> Option<Notice> {
        Some(Notice {
            title: title.to_owned(),
            text: "1 < 2 & <b>3</b>".to_owned(),
            count: 1,
            is_quiet,
            is_only_count: false,
        })
    }

    fn desktop(bus: &Bus) -> Connection {
        let mut desktop = bus.connect();
        desktop.own(NOTIFICATIONS.name);
        desktop
    }

    fn capabilities(desktop: &mut Connection, names: &[&str]) {
        let call = desktop.serve();
        assert_eq!(call.member.as_deref(), Some("GetCapabilities"));
        let names = Body::with("as", |w| {
            w.array("s", |w| names.iter().for_each(|name| w.str(name)));
        });
        desktop.answer(&call, Ok(&names)).expect("answered");
    }

    /// The next notification: the one that it replaces, its title, text, and whether it is quiet.
    fn notified(desktop: &mut Connection, id: u32) -> (u32, String, String, bool) {
        let call = desktop.serve();
        assert_eq!(call.member.as_deref(), Some("Notify"));
        let mut body = call.body("susssasa{sv}i").expect("its arguments");
        assert_eq!(body.str(), Some("Duydaş"));
        let replaces = body.u32().expect("an id");
        assert_eq!(body.str(), Some(""));
        let [title, text] = [(); 2].map(|()| body.str().expect("a text").to_owned());
        let end = body.array("s").expect("actions");
        assert_eq!((body.str(), body.str()), (Some("default"), Some("Duydaş")));
        assert_eq!(body.at(), end);
        let end = body.array("{sv}").expect("hints");
        let mut is_quiet = false;
        while body.at() < end {
            body.structure().expect("a hint");
            match (body.str().expect("a name"), body.variant().expect("a type")) {
                ("category", "s") => assert_eq!(body.str(), Some("im.received")),
                ("suppress-sound", "b") => is_quiet = body.bool().expect("a value"),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(body.i32(), Some(-1));
        let answer = Body::default().u32(id);
        desktop.answer(&call, Ok(&answer)).expect("answered");
        (replaces, title, text, is_quiet)
    }

    fn emit(desktop: &mut Connection, member: &str, body: &Body) {
        desktop
            .emit(NOTIFICATIONS.path, NOTIFICATIONS.interface, member, body)
            .expect("emitted");
    }

    fn closed(desktop: &mut Connection) -> u32 {
        let call = desktop.serve();
        assert_eq!(call.member.as_deref(), Some("CloseNotification"));
        assert!(!call.wants_reply);
        let id = call.body("u").and_then(|mut body| body.u32());
        id.expect("an id")
    }

    #[test]
    fn the_newest_notice_takes_the_place_of_the_last() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, news) = start(&bus);
        // Nothing to take back, so nobody is asked.
        notices.tell(None);
        notices.tell(notice("Ayşe", false));
        capabilities(&mut desktop, &["actions", "body", "body-markup"]);
        let escaped = "1 &lt; 2 &amp; &lt;b&gt;3&lt;/b&gt;";
        let first = (0, "Ayşe".to_owned(), escaped.to_owned(), false);
        assert_eq!(notified(&mut desktop, 7), first);
        notices.tell(notice("Can", true));
        let second = (7, "Can".to_owned(), escaped.to_owned(), true);
        assert_eq!(notified(&mut desktop, 7), second);
        notices.tell(None);
        assert_eq!(closed(&mut desktop), 7);
        // The next one is a new one, and the window's end takes it along.
        notices.tell(notice("Ece", false));
        assert_eq!(notified(&mut desktop, 8).0, 0);
        drop(notices);
        assert_eq!(closed(&mut desktop), 8);
        assert!(news.try_recv().is_err());
    }

    #[test]
    fn the_user_chooses_the_notice() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        capabilities(&mut desktop, &["body"]);
        // Without markup, everything is text.
        assert_eq!(notified(&mut desktop, 7).2, "1 < 2 & <b>3</b>");
        let about = |id: u32, text: &str| Body::default().u32(id).str(text);
        // Of another program.
        emit(&mut desktop, "ActivationToken", &about(6, "x"));
        emit(&mut desktop, "ActionInvoked", &about(6, "default"));
        emit(&mut desktop, "ActivationToken", &about(7, "token"));
        emit(&mut desktop, "ActionInvoked", &about(7, "default"));
        news.recv_timeout(LONG).expect("news");
        assert_eq!(notices.take(), Some(Some("token".to_owned())));
        assert_eq!(notices.take(), None);
        // From the list of old ones, and by a desktop that has no tokens.
        emit(
            &mut desktop,
            "NotificationClosed",
            &Body::default().u32(7).u32(1),
        );
        emit(&mut desktop, "ActionInvoked", &about(7, "default"));
        news.recv_timeout(LONG).expect("news");
        assert_eq!(notices.take(), Some(None));
        // What is closed cannot be replaced, nor taken back.
        notices.tell(notice("Can", false));
        assert_eq!(notified(&mut desktop, 9).0, 0);
        emit(
            &mut desktop,
            "NotificationClosed",
            &Body::default().u32(9).u32(2),
        );
        emit(&mut desktop, "ActionInvoked", &about(9, "default"));
        news.recv_timeout(LONG).expect("news");
        notices.tell(None);
        notices.tell(notice("Ece", false));
        assert_eq!(notified(&mut desktop, 10).0, 0);
    }

    /// The desktop may take long to start. The user came back meanwhile, or wants no text any more.
    #[test]
    fn only_what_holds_by_then_is_told() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, _news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        let asked = desktop.serve();
        assert_eq!(asked.member.as_deref(), Some("GetCapabilities"));
        notices.tell(None);
        notices.tell(notice("Can", true));
        let names = Body::with("as", |w| {
            w.array("s", |w| w.str("body"));
        });
        desktop.answer(&asked, Ok(&names)).expect("answered");
        // With the sound that nobody heard.
        let (_, title, _, is_quiet) = notified(&mut desktop, 7);
        assert_eq!((title.as_str(), is_quiet), ("Can", false));
        // Nothing is shown again for its number.
        let fewer = notice("Can", true).map(|notice| Notice {
            is_only_count: true,
            ..notice
        });
        notices.tell(fewer);
        notices.tell(None);
        assert_eq!(closed(&mut desktop), 7);
    }

    #[test]
    fn nothing_is_told_once_the_window_goes() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, _news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        let asked = desktop.serve();
        let state = Arc::clone(&notices.state);
        let end = thread::spawn(move || drop(notices));
        while !lock(&state).is_over {
            thread::yield_now();
        }
        let names = Body::with("as", |w| w.array("s", |_| {}));
        desktop.answer(&asked, Ok(&names)).expect("answered");
        end.join().expect("the end");
        // This is of the next one.
        let (notices, _news) = start(&bus);
        notices.tell(notice("Can", false));
        capabilities(&mut desktop, &[]);
        assert_eq!(notified(&mut desktop, 7).1, "Can");
    }

    /// Such as one that starts later than the app.
    #[test]
    fn nothing_is_told_until_the_desktop_says_what_it_can() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        let asked = desktop.serve();
        assert_eq!(asked.member.as_deref(), Some("GetCapabilities"));
        let error = "org.freedesktop.DBus.Error.NoReply";
        desktop.answer(&asked, Err(error)).expect("answered");
        // Once the connection is given up, the next one is tried on another.
        notices.tell(notice("Can", false));
        capabilities(&mut desktop, &["body-markup"]);
        let (_, title, text, _) = notified(&mut desktop, 7);
        assert_eq!((title.as_str(), text.contains('<')), ("Can", false));
        // One that is refused leaves the one before.
        notices.tell(notice("Deniz", false));
        let refused = desktop.serve();
        assert_eq!(refused.member.as_deref(), Some("Notify"));
        desktop.answer(&refused, Err(error)).expect("answered");
        let about = |id: u32, text: &str| Body::default().u32(id).str(text);
        emit(&mut desktop, "ActionInvoked", &about(7, "default"));
        news.recv_timeout(LONG).expect("news");
        assert_eq!(notices.take(), Some(None));
        // The user chooses it while the next one takes its place.
        notices.tell(notice("Ece", false));
        let asked = desktop.serve();
        assert_eq!(asked.member.as_deref(), Some("Notify"));
        emit(&mut desktop, "ActivationToken", &about(7, "token"));
        let answer = Body::default().u32(7);
        desktop.answer(&asked, Ok(&answer)).expect("answered");
        emit(&mut desktop, "ActionInvoked", &about(7, "default"));
        news.recv_timeout(LONG).expect("news");
        assert_eq!(notices.take(), Some(Some("token".to_owned())));
        drop(notices);
        assert_eq!(closed(&mut desktop), 7);
    }

    #[test]
    fn a_desktop_without_notifications_is_no_trouble() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        let (notices, _news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        notices.tell(notice("Can", false));
        drop(notices);
        // Nor is one without a bus.
        let notices = Notices::start("Duydaş", || {});
        notices.tell(notice("Ayşe", false));
        let start = std::time::Instant::now();
        drop(notices);
        assert!(start.elapsed() < END);
    }

    #[test]
    fn a_desktop_that_does_not_answer_holds_nobody_up() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut desktop = desktop(&bus);
        let (notices, news) = start(&bus);
        notices.tell(notice("Ayşe", false));
        capabilities(&mut desktop, &[]);
        assert_eq!(desktop.serve().member.as_deref(), Some("Notify"));
        // What comes meanwhile does not pile up.
        for _ in 0..100 {
            notices.tell(notice("Can", false));
        }
        notices.tell(notice("Deniz", true));
        let next = lock(&notices.state).next.take().flatten();
        assert_eq!(next, notice("Deniz", false));
        drop(notices);
        // Both threads are over.
        let end = news.recv_timeout(LONG);
        assert_eq!(end, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }
}
