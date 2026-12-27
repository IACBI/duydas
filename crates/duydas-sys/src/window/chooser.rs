//! The desktop's dialog for choosing files, from its portal (`org.freedesktop.portal.FileChooser`),
//! on a thread of its own, which waits for the user.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use crate::crypto::fill_random;
use crate::dbus::{self, BUS, Body, Connection, Message, Target};

const FILE_CHOOSER: Target<'static> = Target {
    name: "org.freedesktop.portal.Desktop",
    path: "/org/freedesktop/portal/desktop",
    interface: "org.freedesktop.portal.FileChooser",
};
const REQUEST: &str = "org.freedesktop.portal.Request";

/// What the user chose, or `None` if there is no such dialog.
pub(super) type Chosen = Option<Vec<PathBuf>>;

/// A dialog that is open until this is dropped, or the user is done.
pub(super) struct Chooser(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    chosen: Option<Chosen>,
    stopped: bool,
    /// The connection, to end it from another thread. The portal closes the dialog then.
    stream: Option<UnixStream>,
}

impl fmt::Debug for Chooser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chooser").finish_non_exhaustive()
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Chooser {
    /// Asks for the dialog. `parent` names the window as the portal wants it, or is empty. `nudge`
    /// runs on another thread once there is something to [take](Self::take).
    pub(super) fn open(
        title: &str,
        parent: String,
        nudge: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        #[cfg(test)]
        let session = {
            // Tests do not open anything on the desktop they run on.
            let address = tests::SESSION.take();
            move || match address {
                Some(address) => dbus::connect(&address),
                None => Err(io::ErrorKind::NotFound.into()),
            }
        };
        #[cfg(not(test))]
        let session = dbus::session;
        let state = Arc::new(Mutex::new(State::default()));
        let nudge = Arc::new(nudge);
        let (theirs, title) = (Arc::clone(&state), title.to_owned());
        let tell = Arc::clone(&nudge);
        let thread = thread::Builder::new()
            .name("duydas-files".into())
            .spawn(move || {
                let chosen = ask(&theirs, session, &title, &parent).unwrap_or(None);
                let mut state = lock(&theirs);
                state.stream = None;
                if !state.stopped {
                    state.chosen = Some(chosen);
                    drop(state);
                    tell();
                }
            });
        if thread.is_err() {
            lock(&state).chosen = Some(None);
            nudge();
        }
        Self(state)
    }

    /// What came of it, once there is something.
    pub(super) fn take(&self) -> Option<Chosen> {
        lock(&self.0).chosen.take()
    }
}

impl Drop for Chooser {
    fn drop(&mut self) {
        let mut state = lock(&self.0);
        state.stopped = true;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn ask(
    state: &Mutex<State>,
    connect: impl FnOnce() -> io::Result<UnixStream>,
    title: &str,
    parent: &str,
) -> io::Result<Chosen> {
    let stream = connect()?;
    {
        let mut state = lock(state);
        if state.stopped {
            return Ok(None);
        }
        state.stream = Some(stream.try_clone()?);
    }
    let (mut bus, name) = Connection::join(stream)?;
    let mut token = [0; 8];
    fill_random(&mut token).map_err(io::Error::other)?;
    let token = format!("duydas_{:016x}", u64::from_ne_bytes(token));
    // The path is known before the answer, so listening begins before the question: whoever has
    // nothing to ask the user answers at once.
    let sender = name.trim_start_matches(':').replace('.', "_");
    let path = format!("{}/request/{sender}/{token}", FILE_CHOOSER.path);
    listen(&mut bus, &path)?;
    // A portal that ends takes its dialog with it, and nobody answers any more.
    let rule = format!(
        "type='signal',sender='{}',interface='{}',member='NameOwnerChanged',arg0='{}'",
        BUS.name, BUS.interface, FILE_CHOOSER.name
    );
    bus.notify(BUS, "AddMatch", &Body::default().str(&rule))?;
    let question = Body::default()
        .str(parent)
        .str(title)
        .and("a{sv}", |options| {
            options.array("{sv}", |options| {
                options.structure(|option| {
                    option.str("handle_token");
                    option.variant("s", |value| value.str(&token));
                });
                options.structure(|option| {
                    option.str("multiple");
                    option.variant("b", |value| value.bool(true));
                });
            });
        });
    let asked = bus.call(FILE_CHOOSER, "OpenFile", &question)?;
    let mut old_path = None;
    loop {
        let message = bus.receive()?;
        if message.reply_to == Some(asked) {
            if message.kind != dbus::METHOD_RETURN {
                return Ok(None);
            }
            // Portals before version 0.9 make up a path of their own.
            let theirs = message.body("o").and_then(|mut body| body.str());
            if let Some(theirs) = theirs.filter(|theirs| *theirs != path) {
                listen(&mut bus, theirs)?;
                old_path = Some(theirs.to_owned());
            }
        } else if message.is_signal(REQUEST, "Response")
            && [Some(&*path), old_path.as_deref()].contains(&message.path.as_deref())
        {
            return Ok(answer(&message));
        } else if message.is_signal(BUS.interface, "NameOwnerChanged") && is_end(&message) {
            return Ok(None);
        }
    }
}

/// Whether the portal had an owner before, and not only has one now, as the question starts it.
fn is_end(message: &Message) -> bool {
    let end = || {
        let mut body = message.body("sss")?;
        let (name, before) = (body.str()?, body.str()?);
        Some(name == FILE_CHOOSER.name && !before.is_empty())
    };
    end().unwrap_or(false)
}

fn listen(bus: &mut Connection, path: &str) -> io::Result<()> {
    let rule = format!(
        "type='signal',sender='{}',path='{path}',interface='{REQUEST}',member='Response'",
        FILE_CHOOSER.name
    );
    bus.notify(BUS, "AddMatch", &Body::default().str(&rule))
}

fn answer(message: &Message) -> Chosen {
    let mut body = message.body("ua{sv}")?;
    match body.u32()? {
        0 => {}
        // The user changed their mind.
        1 => return Some(Vec::new()),
        _ => return None,
    }
    let end = body.array("{sv}")?;
    while body.at() < end {
        body.structure()?;
        let key = body.str()?;
        let kind = body.variant()?;
        if (key, kind) != ("uris", "as") {
            body.pass(kind)?;
            continue;
        }
        let end = body.array("s")?;
        let mut paths = Vec::new();
        while body.at() < end {
            paths.extend(path(body.str()?));
        }
        return Some(paths);
    }
    None
}

/// The paths in a list of addresses (`text/uri-list`, RFC 2483).
pub(super) fn paths(list: &[u8]) -> Vec<PathBuf> {
    let lines = list.split(|byte| *byte == b'\n');
    let lines = lines.filter_map(|line| std::str::from_utf8(line).ok());
    lines.filter_map(|line| path(line.trim())).collect()
}

/// The path in a `file://` address. Others cannot be opened here.
fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // Before the path may be the name of this device.
    let path = &rest[rest.find('/')?..];
    let bytes = dbus::unescape(path)?;
    (!bytes.contains(&0)).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::path::Path;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::dbus::tests::Bus;

    const LONG: Duration = Duration::from_secs(10);

    thread_local! {
        /// The session bus of the next dialog of the thread.
        pub(super) static SESSION: Cell<Option<String>> = const { Cell::new(None) };
    }

    fn open(bus: &Bus) -> (Chooser, Receiver<()>) {
        let (tell, news) = channel();
        SESSION.set(Some(bus.address.clone()));
        let nudge = move || {
            let _ = tell.send(());
        };
        (
            Chooser::open("Dosya ekle", "x11:1f".to_owned(), nudge),
            news,
        )
    }

    /// A portal that was asked, with the path and the sender of the request.
    fn asked(portal: &mut Connection) -> (Message, String, String) {
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("OpenFile"));
        let mut body = call.body("ssa{sv}").expect("its arguments");
        assert_eq!(
            (body.str(), body.str()),
            (Some("x11:1f"), Some("Dosya ekle"))
        );
        let end = body.array("{sv}").expect("options");
        let (mut token, mut multiple) = (None, None);
        while body.at() < end {
            body.structure().expect("an option");
            match (body.str().expect("a name"), body.variant().expect("a type")) {
                ("handle_token", "s") => token = body.str(),
                ("multiple", "b") => multiple = body.bool(),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(multiple, Some(true));
        let sender = call.sender.clone().expect("the bus says who");
        let own = sender.trim_start_matches(':').replace('.', "_");
        let token = token.expect("a token");
        let path = format!("/org/freedesktop/portal/desktop/request/{own}/{token}");
        (call, path, sender)
    }

    fn respond(portal: &mut Connection, path: &str, response: u32, uris: &[&str]) {
        let body = Body::default().u32(response).and("a{sv}", |results| {
            results.array("{sv}", |results| {
                results.structure(|result| {
                    result.str("choices");
                    result.variant("a(ss)", |value| value.array("(ss)", |_| {}));
                });
                results.structure(|result| {
                    result.str("uris");
                    result.variant("as", |value| {
                        value.array("s", |uri| uris.iter().for_each(|text| uri.str(text)));
                    });
                });
            });
        });
        portal
            .emit(path, REQUEST, "Response", &body)
            .expect("emitted");
    }

    fn reply(portal: &mut Connection, call: &Message, path: &str) {
        let path = Body::with("o", |w| w.path(path));
        portal.answer(call, Ok(&path)).expect("answered");
    }

    #[test]
    fn the_user_chooses_files() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(FILE_CHOOSER.name);
        let (chooser, news) = open(&bus);
        let (call, path, _) = asked(&mut portal);
        // Another program's dialog is none of this one's business.
        respond(
            &mut portal,
            "/org/freedesktop/portal/desktop/request/1/x",
            0,
            &[],
        );
        assert_eq!(chooser.take(), None);
        // Also before the call is answered.
        let uris = ["file:///ev/a%20b.txt", "file://pc/ev/%C5%9F", "https://x/y"];
        respond(&mut portal, &path, 0, &uris);
        reply(&mut portal, &call, &path);
        news.recv_timeout(LONG).expect("news");
        let paths = ["/ev/a b.txt", "/ev/ş"].map(PathBuf::from).to_vec();
        assert_eq!(chooser.take(), Some(Some(paths)));
        assert_eq!(chooser.take(), None);
    }

    #[test]
    fn the_user_changes_their_mind() {
        for (response, chosen) in [(1, Some(Vec::new())), (2, None)] {
            let Some(bus) = Bus::start() else {
                return;
            };
            let mut portal = bus.connect();
            portal.own(FILE_CHOOSER.name);
            let (chooser, news) = open(&bus);
            let (call, path, _) = asked(&mut portal);
            reply(&mut portal, &call, &path);
            respond(&mut portal, &path, response, &[]);
            news.recv_timeout(LONG).expect("news");
            assert_eq!(chooser.take(), Some(chosen));
        }
    }

    #[test]
    fn old_portals_make_up_the_path() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(FILE_CHOOSER.name);
        let (chooser, news) = open(&bus);
        let (call, ..) = asked(&mut portal);
        let path = "/org/freedesktop/portal/desktop/request/t42";
        reply(&mut portal, &call, path);
        // It listens for this one by the time it answers.
        let start = Instant::now();
        while news.try_recv().is_err() {
            assert!(start.elapsed() < LONG, "it does not listen");
            respond(&mut portal, path, 0, &["file:///a"]);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(chooser.take(), Some(Some(vec![PathBuf::from("/a")])));
    }

    #[test]
    fn a_desktop_without_the_dialog_is_told() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        let (chooser, news) = open(&bus);
        news.recv_timeout(LONG).expect("news");
        assert_eq!(chooser.take(), Some(None));
        // Nor is there one without a bus.
        let (tell, news) = channel();
        let nudge = move || {
            let _ = tell.send(());
        };
        let chooser = Chooser::open("x", String::new(), nudge);
        news.recv_timeout(LONG).expect("news");
        assert_eq!(chooser.take(), Some(None));
    }

    #[test]
    fn a_window_that_closes_takes_its_dialog_with_it() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(FILE_CHOOSER.name);
        let (chooser, news) = open(&bus);
        let (.., sender) = asked(&mut portal);
        let rule = format!("type='signal',member='NameOwnerChanged',arg0='{sender}'");
        portal
            .notify(BUS, "AddMatch", &Body::default().str(&rule))
            .expect("sent");
        // The bus has it once it answered something after it.
        let serial = portal.call(BUS, "GetId", &Body::default()).expect("sent");
        portal.reply(serial);
        drop(chooser);
        // The portal sees that whoever asked is gone.
        while !portal
            .receive()
            .expect("a message")
            .is_signal(BUS.interface, "NameOwnerChanged")
        {}
        // The thread ended without a word.
        assert_eq!(news.recv_timeout(LONG), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn a_portal_that_ends_takes_its_dialog_with_it() {
        let Some(bus) = Bus::start() else {
            return;
        };
        let mut portal = bus.connect();
        portal.own(FILE_CHOOSER.name);
        let (chooser, news) = open(&bus);
        let (call, path, _) = asked(&mut portal);
        reply(&mut portal, &call, &path);
        assert!(news.recv_timeout(Duration::from_millis(50)).is_err());
        drop(portal);
        news.recv_timeout(LONG).expect("news");
        assert_eq!(chooser.take(), Some(None));
    }

    #[test]
    fn addresses_are_paths() {
        assert_eq!(path("file:///a%2Fb").as_deref(), Some(Path::new("/a/b")));
        assert_eq!(path("file://"), None);
        assert_eq!(path("file:///a%0"), None);
        assert_eq!(path("file:///a%00b"), None);
        assert_eq!(path("trash:///a"), None);
        // One to a line, among comments and what is no path.
        let list = b"# x\r\nfile:///a%20b\r\n\r\nhttps://x/y\r\n\xff\r\nfile://pc/c\nfile:///d";
        assert_eq!(paths(list), ["/a b", "/c", "/d"].map(PathBuf::from));
    }
}
