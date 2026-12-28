//! A key that the desktop asks the user for, from its portal
//! (`org.freedesktop.portal.GlobalShortcuts`), on a thread of its own, which waits for the desktop.

use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::super::{Event, Key, Tell, Why};
use crate::crypto::fill_random;
use crate::dbus::{self, BUS, Body, Connection, Message, Target};

const SHORTCUTS: Target<'static> = Target {
    name: "org.freedesktop.portal.Desktop",
    path: "/org/freedesktop/portal/desktop",
    interface: "org.freedesktop.portal.GlobalShortcuts",
};
const REGISTRY: Target<'static> = Target {
    interface: "org.freedesktop.host.portal.Registry",
    ..SHORTCUTS
};
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

/// The name of the app's `.desktop` file, which its windows have too.
const APP_ID: &str = "duydas";
/// What the desktop keeps the user's key under.
const ID: &str = "push-to-talk";
/// Shortcuts, each with a name and what there is to say about it.
const LIST: &str = "a(sa{sv})";

/// How long a key counts as held without a word from the desktop. GNOME does not say that it came up
/// if another modifier is held by then than when it went down, and nobody is to be heard for the rest
/// of the call because of that.
const LONGEST_PRESS: Duration = Duration::from_secs(60);

/// Held until this is dropped.
pub(in crate::held) struct Shortcut(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    stopped: bool,
    /// The connection, to end it from another thread. The portal forgets the session then.
    stream: Option<UnixStream>,
}

impl fmt::Debug for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shortcut").finish_non_exhaustive()
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shortcut {
    pub(super) fn start(key: Option<Key>, purpose: &str, tell: Tell) -> Self {
        // Tests do not ask anything of the desktop they run on.
        let session = || match cfg!(test) {
            true => Err(io::ErrorKind::NotFound.into()),
            false => dbus::session(),
        };
        Self::with(session, key, purpose, LONGEST_PRESS, tell)
    }

    fn with(
        connect: impl FnOnce() -> io::Result<UnixStream> + Send + 'static,
        key: Option<Key>,
        purpose: &str,
        longest: Duration,
        tell: Tell,
    ) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let tell = Arc::new(Mutex::new(tell));
        let say = |tell: &Mutex<Tell>, event| {
            let mut tell = tell.lock().unwrap_or_else(PoisonError::into_inner);
            tell(event);
        };
        let thread = thread::Builder::new().name("duydas-key".into()).spawn({
            let (state, tell, purpose) =
                (Arc::clone(&state), Arc::clone(&tell), purpose.to_owned());
            move || {
                let mut heard = |event| say(&tell, event);
                let end = watch(&state, connect, key, &purpose, longest, &mut heard);
                if !lock(&state).stopped {
                    heard(Event::Lost(end.unwrap_or(Why::Unsupported)));
                }
            }
        });
        if thread.is_err() {
            say(&tell, Event::Lost(Why::Unsupported));
        }
        Self(state)
    }
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        let mut state = lock(&self.0);
        state.stopped = true;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Says why it is over, or fails if the connection does.
fn watch(
    state: &Mutex<State>,
    connect: impl FnOnce() -> io::Result<UnixStream>,
    key: Option<Key>,
    purpose: &str,
    longest: Duration,
    tell: &mut impl FnMut(Event),
) -> io::Result<Why> {
    let stream = connect()?;
    {
        let mut state = lock(state);
        if state.stopped {
            return Ok(Why::Unsupported);
        }
        state.stream = Some(stream.try_clone()?);
    }
    let (bus, name) = Connection::join(stream)?;
    let mut portal = Portal {
        bus,
        sender: name.trim_start_matches(':').replace('.', "_"),
    };
    // A portal that ends takes the session with it.
    portal.listen(&format!(
        "sender='{}',interface='{}',member='NameOwnerChanged',arg0='{}'",
        BUS.name, BUS.interface, SHORTCUTS.name
    ))?;
    // Newer portals want to know which app it is. Others do not know this method, and those that do
    // refuse it if the app is not installed. Whether that matters is seen with the next question.
    let app = Body::default()
        .str(APP_ID)
        .and("a{sv}", |none| none.array("{sv}", |_| {}));
    portal.bus.notify(REGISTRY, "Register", &app)?;

    let session_token = token()?;
    let session = portal.ask(
        "CreateSession",
        Body::default(),
        &[("session_handle_token", &session_token)],
    )?;
    let session = session.ok().and_then(|answer| session_of(&answer));
    let Some(session) = session else {
        return Ok(Why::Unsupported);
    };
    portal.listen(&format!(
        "sender='{}',path='{session}',interface='{SESSION}',member='Closed'",
        SHORTCUTS.name
    ))?;
    portal.listen(&format!(
        "sender='{}',path='{}',interface='{}',arg0path='{session}'",
        SHORTCUTS.name, SHORTCUTS.path, SHORTCUTS.interface
    ))?;

    let question = Body::with("o", |body| body.path(&session))
        .and(LIST, |list| {
            list.array("(sa{sv})", |list| {
                list.structure(|shortcut| {
                    shortcut.str(ID);
                    shortcut.array("{sv}", |options| {
                        options.structure(|option| {
                            option.str("description");
                            option.variant("s", |value| value.str(purpose));
                        });
                        // The others have no name that every desktop knows.
                        if let Some(Key::F(number)) = key {
                            options.structure(|option| {
                                option.str("preferred_trigger");
                                option.variant("s", |value| value.str(&format!("F{number}")));
                            });
                        }
                    });
                });
            });
        })
        .str("");
    let answer = match portal.ask("BindShortcuts", question, &[])? {
        Ok(answer) => answer,
        Err(why) => return Ok(why),
    };
    let Some(trigger) = answered(&answer) else {
        return Ok(Why::NoKey);
    };
    tell(Event::Named(trigger));

    // Until when the key counts as held, if it is.
    let mut held: Option<Instant> = None;
    loop {
        let left = held.map(|end| end.saturating_duration_since(Instant::now()));
        // It is not waited for nothing, and other messages must not put it off either.
        if left == Some(Duration::ZERO) {
            held = None;
            tell(Event::Held(false));
            continue;
        }
        portal.bus.wait_at_most(left)?;
        let message = match portal.bus.receive() {
            // If that was within a message, the next one makes no sense, and all of this ends.
            Err(error) if held.is_some() && error.kind() == io::ErrorKind::WouldBlock => {
                held = Some(Instant::now());
                continue;
            }
            message => message?,
        };
        if portal.is_end(&message) || message.is_signal(SESSION, "Closed") {
            return Ok(Why::Unsupported);
        }
        let now = if message.is_signal(SHORTCUTS.interface, "Activated") {
            is_ours(&message, &session).then_some(true)
        } else if message.is_signal(SHORTCUTS.interface, "Deactivated") {
            is_ours(&message, &session).then_some(false)
        } else if message.is_signal(SHORTCUTS.interface, "ShortcutsChanged") {
            changed(&message, &session).map(|trigger| {
                // Without a name if the user took it away.
                tell(Event::Named(trigger.unwrap_or_default()));
                // Nobody may tell any more that the key from before comes up.
                false
            })
        } else {
            None
        };
        if let Some(now) = now {
            // Some desktops say it again while the key repeats.
            let is_news = now != held.is_some();
            held = now.then(|| Instant::now() + longest);
            if is_news {
                tell(Event::Held(now));
            }
        }
    }
}

struct Portal {
    bus: Connection,
    /// The connection's name, as the portal has it in its paths.
    sender: String,
}

impl Portal {
    fn listen(&mut self, rule: &str) -> io::Result<()> {
        let rule = Body::default().str(&format!("type='signal',{rule}"));
        self.bus.notify(BUS, "AddMatch", &rule)
    }

    /// Asks with these options at the end, and waits for the answer. There is [`Why::NoKey`] in its
    /// place if the user did not want to.
    fn ask(
        &mut self,
        member: &str,
        question: Body,
        options: &[(&str, &str)],
    ) -> io::Result<Result<Message, Why>> {
        let token = token()?;
        // Before the question, so that no answer comes too early.
        let path = format!("{}/request/{}/{token}", SHORTCUTS.path, self.sender);
        self.listen(&format!(
            "sender='{}',path='{path}',interface='{REQUEST}',member='Response'",
            SHORTCUTS.name
        ))?;
        let question = question.and("a{sv}", |all| {
            all.array("{sv}", |all| {
                for (name, value) in [("handle_token", &*token)].iter().chain(options) {
                    all.structure(|option| {
                        option.str(name);
                        option.variant("s", |it| it.str(value));
                    });
                }
            });
        });
        let asked = self.bus.call(SHORTCUTS, member, &question)?;
        loop {
            let message = self.bus.receive()?;
            let is_refused = message.reply_to == Some(asked) && message.kind != dbus::METHOD_RETURN;
            let is_closed = message.is_signal(SESSION, "Closed");
            if is_refused || is_closed || self.is_end(&message) {
                return Ok(Err(Why::Unsupported));
            }
            if message.is_signal(REQUEST, "Response") && message.path.as_ref() == Some(&path) {
                let code = message.body("ua{sv}").and_then(|mut body| body.u32());
                return Ok(match code {
                    Some(0) => Ok(message),
                    Some(1) => Err(Why::NoKey),
                    _ => Err(Why::Unsupported),
                });
            }
        }
    }

    /// Whether the portal had an owner before, and not only has one now, as the question starts it.
    fn is_end(&self, message: &Message) -> bool {
        let end = || {
            let mut body = message.body("sss")?;
            let (name, before) = (body.str()?, body.str()?);
            Some(name == SHORTCUTS.name && !before.is_empty())
        };
        message.is_signal(BUS.interface, "NameOwnerChanged") && end().unwrap_or(false)
    }
}

fn token() -> io::Result<String> {
    let mut token = [0; 8];
    fill_random(&mut token).map_err(io::Error::other)?;
    Ok(format!("duydas_{:016x}", u64::from_ne_bytes(token)))
}

/// It is a path, but the portals give it as a string.
fn session_of(answer: &Message) -> Option<String> {
    let mut body = answer.body("ua{sv}")?;
    body.u32()?;
    let end = body.array("{sv}")?;
    while body.at() < end {
        body.structure()?;
        let (name, kind) = (body.str()?, body.variant()?);
        if name == "session_handle" && ["s", "o"].contains(&kind) {
            return body.str().map(str::to_owned);
        }
        body.pass(kind)?;
    }
    None
}

/// What the desktop calls the user's key, if they have one now.
fn answered(answer: &Message) -> Option<String> {
    let mut body = answer.body("ua{sv}")?;
    body.u32()?;
    let end = body.array("{sv}")?;
    while body.at() < end {
        body.structure()?;
        let (name, kind) = (body.str()?, body.variant()?);
        if (name, kind) == ("shortcuts", LIST) {
            return trigger(&mut body);
        }
        body.pass(kind)?;
    }
    None
}

/// Whether it is about this session, and then what the desktop calls the key, if it says that.
fn changed(message: &Message, session: &str) -> Option<Option<String>> {
    let mut body = message.body("oa(sa{sv})")?;
    (body.str()? == session).then(|| trigger(&mut body))
}

/// Out of a list of shortcuts, which may have none. The text can be empty.
fn trigger(body: &mut dbus::Reader<'_>) -> Option<String> {
    let end = body.array("(sa{sv})")?;
    while body.at() < end {
        body.structure()?;
        let is_ours = body.str()? == ID;
        let mut trigger = String::new();
        let options = body.array("{sv}")?;
        while body.at() < options {
            body.structure()?;
            let (name, kind) = (body.str()?, body.variant()?);
            if (name, kind) == ("trigger_description", "s") {
                body.str()?.clone_into(&mut trigger);
            } else {
                body.pass(kind)?;
            }
        }
        if is_ours {
            return Some(trigger);
        }
    }
    None
}

fn is_ours(message: &Message, session: &str) -> bool {
    let ours = || {
        let mut body = message.body("osta{sv}")?;
        Some(body.str()? == session && body.str()? == ID)
    };
    ours().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};

    use super::*;
    use crate::dbus::tests::Bus;
    use crate::dbus::{Reader, Writer};

    const LONG: Duration = Duration::from_secs(10);
    const THEIR_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_1/x";

    fn start(bus: &Bus, key: Option<Key>) -> (Shortcut, Receiver<Event>) {
        start_with(bus, key, LONGEST_PRESS)
    }

    fn start_with(bus: &Bus, key: Option<Key>, longest: Duration) -> (Shortcut, Receiver<Event>) {
        let (say, told) = channel();
        let tell = Box::new(move |event| {
            let _ = say.send(event);
        });
        let address = bus.address.clone();
        let connect = move || dbus::connect(&address);
        (Shortcut::with(connect, key, "Konuş", longest, tell), told)
    }

    /// The options that a question ends with.
    fn options(body: &mut Reader<'_>) -> Vec<(String, String)> {
        let end = body.array("{sv}").expect("options");
        let mut all = Vec::new();
        while body.at() < end {
            body.structure().expect("an option");
            let name = body.str().expect("a name").to_owned();
            assert_eq!(body.variant(), Some("s"));
            all.push((name, body.str().expect("a value").to_owned()));
        }
        all
    }

    fn token_of(options: &[(String, String)]) -> &str {
        &options
            .iter()
            .find(|it| it.0 == "handle_token")
            .expect("one")
            .1
    }

    /// Answers a question as portals do: at once with where the answer will be, and then there.
    fn respond(
        portal: &mut Connection,
        call: &Message,
        token: &str,
        code: u32,
        results: impl FnOnce(&mut Writer),
    ) {
        let sender = call.sender.as_deref().expect("the bus says who");
        let own = sender.trim_start_matches(':').replace('.', "_");
        let path = format!("{}/request/{own}/{token}", SHORTCUTS.path);
        let handle = Body::with("o", |body| body.path(&path));
        portal.answer(call, Ok(&handle)).expect("answered");
        let body = Body::default()
            .u32(code)
            .and("a{sv}", |all| all.array("{sv}", results));
        portal.emit_to(sender, &path, (REQUEST, "Response"), &body);
    }

    /// The user's key for each of these.
    fn shortcuts(list: &mut Writer, all: &[(&str, &str)]) {
        list.array("(sa{sv})", |list| {
            for (id, trigger) in all {
                list.structure(|shortcut| {
                    shortcut.str(id);
                    shortcut.array("{sv}", |options| {
                        for (name, value) in
                            [("description", "x"), ("trigger_description", trigger)]
                        {
                            options.structure(|option| {
                                option.str(name);
                                option.variant("s", |it| it.str(value));
                            });
                        }
                    });
                });
            }
        });
    }

    /// Lets the app register, and gives it a session.
    fn give_session(portal: &mut Connection) -> String {
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("Register"));
        assert_eq!(call.interface.as_deref(), Some(REGISTRY.interface));
        let mut body = call.body("sa{sv}").expect("its arguments");
        assert_eq!(body.str(), Some("duydas"));
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("CreateSession"));
        let mut body = call.body("a{sv}").expect("its arguments");
        let options = options(&mut body);
        assert!(options.iter().any(|it| it.0 == "session_handle_token"));
        respond(portal, &call, token_of(&options), 0, |results| {
            results.structure(|result| {
                result.str("later");
                result.variant("u", |it| it.u32(1));
            });
            results.structure(|result| {
                result.str("session_handle");
                result.variant("s", |it| it.str(THEIR_SESSION));
            });
        });
        call.sender.clone().expect("the bus says who")
    }

    /// What the app wants to have, with the token for the answer.
    fn wanted(portal: &mut Connection) -> (Message, Vec<(String, String)>, String) {
        let call = portal.serve();
        assert_eq!(call.member.as_deref(), Some("BindShortcuts"));
        let mut body = call.body("oa(sa{sv})sa{sv}").expect("its arguments");
        assert_eq!(body.str(), Some(THEIR_SESSION));
        let end = body.array("(sa{sv})").expect("shortcuts");
        body.structure().expect("one");
        assert_eq!(body.str(), Some(ID));
        let about = options(&mut body);
        assert_eq!(body.at(), end, "only one");
        assert_eq!(body.str(), Some(""));
        let token = token_of(&options(&mut body)).to_owned();
        (call, about, token)
    }

    fn give_key(portal: &mut Connection, all: &[(&str, &str)]) {
        let (call, _, token) = wanted(portal);
        respond(portal, &call, &token, 0, |results| {
            results.structure(|result| {
                result.str("shortcuts");
                result.variant(LIST, |it| shortcuts(it, all));
            });
        });
    }

    fn pressed(portal: &mut Connection, app: &str, member: &str, session: &str, id: &str) {
        // A time, which has eight bytes, as `t` and as `d` have.
        let body = Body::with("os", |body| {
            body.path(session);
            body.str(id);
        });
        let body = body.and("t", |body| body.f64(0.0));
        let body = body.and("a{sv}", |none| none.array("{sv}", |_| {}));
        portal.emit_to(app, SHORTCUTS.path, (SHORTCUTS.interface, member), &body);
    }

    fn portal(bus: &Bus) -> Connection {
        let mut portal = bus.connect();
        portal.own(SHORTCUTS.name);
        portal
    }

    #[test]
    fn the_desktop_tells_of_its_key() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        let mut portal = portal(&bus);
        let (shortcut, told) = start(&bus, Some(Key::F(8)));
        let app = give_session(&mut portal);
        let (call, about, token) = wanted(&mut portal);
        let about: Vec<_> = about.iter().map(|it| (&*it.0, &*it.1)).collect();
        let expected = [("description", "Konuş"), ("preferred_trigger", "F8")];
        assert_eq!(about, expected);
        respond(&mut portal, &call, &token, 0, |results| {
            results.structure(|result| {
                result.str("shortcuts");
                let all = [("another", "A"), (ID, "Ctrl+Boşluk")];
                result.variant(LIST, |it| shortcuts(it, &all));
            });
        });
        let named = |name: &str| Ok(Event::Named(name.to_owned()));
        assert_eq!(told.recv_timeout(LONG), named("Ctrl+Boşluk"));

        // Neither what is not ours, nor what is not new.
        pressed(&mut portal, &app, "Activated", "/another", ID);
        pressed(&mut portal, &app, "Activated", THEIR_SESSION, "another");
        pressed(&mut portal, &app, "Deactivated", THEIR_SESSION, ID);
        for _ in 0..3 {
            pressed(&mut portal, &app, "Activated", THEIR_SESSION, ID);
        }
        pressed(&mut portal, &app, "Deactivated", THEIR_SESSION, "another");
        pressed(&mut portal, &app, "Deactivated", THEIR_SESSION, ID);
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(false)));

        let changed = |session: &str, all: &[(&str, &str)]| {
            Body::with("o", |body| body.path(session)).and(LIST, |list| shortcuts(list, all))
        };
        let signal = (SHORTCUTS.interface, "ShortcutsChanged");
        let f9 = changed(THEIR_SESSION, &[(ID, "F9")]);
        portal.emit_to(&app, SHORTCUTS.path, signal, &f9);
        assert_eq!(told.recv_timeout(LONG), named("F9"));

        // The user changes the key, or takes it away, while they hold it.
        for (all, name) in [(&[(ID, "F10")][..], "F10"), (&[], "")] {
            pressed(&mut portal, &app, "Activated", THEIR_SESSION, ID);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
            let another = changed("/another", &[(ID, "F11")]);
            portal.emit_to(&app, SHORTCUTS.path, signal, &another);
            portal.emit_to(&app, SHORTCUTS.path, signal, &changed(THEIR_SESSION, all));
            assert_eq!(told.recv_timeout(LONG), named(name));
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(false)));
        }
        drop(shortcut);
        let end = told.recv_timeout(LONG);
        assert_eq!(end, Err(RecvTimeoutError::Disconnected), "it says no more");
    }

    #[test]
    fn a_key_that_never_comes_up_does_not_count_for_ever() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        let longest = Duration::from_millis(500);
        let mut portal = portal(&bus);
        let (_shortcut, told) = start_with(&bus, None, longest);
        let app = give_session(&mut portal);
        give_key(&mut portal, &[(ID, "F8")]);
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Named("F8".to_owned())));
        for _ in 0..2 {
            pressed(&mut portal, &app, "Activated", THEIR_SESSION, ID);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
            let start = Instant::now();
            // What is not about the key gives it no more time.
            pressed(&mut portal, &app, "Activated", THEIR_SESSION, "another");
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(false)));
            assert!(start.elapsed() > longest / 2, "it is held until then");
        }
        // A key that is up can stay that for as long as it wants.
        assert_eq!(
            told.recv_timeout(longest * 2),
            Err(RecvTimeoutError::Timeout)
        );
        pressed(&mut portal, &app, "Activated", THEIR_SESSION, ID);
        assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
    }

    #[test]
    fn it_is_said_why_there_is_no_key() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        let lost = |why| Ok(Event::Lost(why));
        // Nobody is there.
        let (_shortcut, told) = start(&bus, None);
        assert_eq!(told.recv_timeout(LONG), lost(Why::Unsupported));

        // It does not know the app, or has no such thing.
        let mut portal = portal(&bus);
        let (_shortcut, told) = start(&bus, None);
        portal.serve();
        let call = portal.serve();
        let refusal = "org.freedesktop.portal.Error.NotAllowed";
        portal.answer(&call, Err(refusal)).expect("answered");
        assert_eq!(told.recv_timeout(LONG), lost(Why::Unsupported));

        // The user closes the dialog, or it fails.
        for (code, why) in [(1, Why::NoKey), (2, Why::Unsupported)] {
            let (_shortcut, told) = start(&bus, None);
            give_session(&mut portal);
            let (call, about, token) = wanted(&mut portal);
            assert_eq!(about.len(), 1, "no key to offer");
            respond(&mut portal, &call, &token, code, |_| {});
            assert_eq!(told.recv_timeout(LONG), lost(why));
        }
        // The session ends while the user is asked.
        let (_shortcut, told) = start(&bus, None);
        let app = give_session(&mut portal);
        wanted(&mut portal);
        let details = Body::with("a{sv}", |none| none.array("{sv}", |_| {}));
        portal.emit_to(&app, THEIR_SESSION, (SESSION, "Closed"), &details);
        assert_eq!(told.recv_timeout(LONG), lost(Why::Unsupported));
        // They leave it without a key.
        let (_shortcut, told) = start(&bus, Some(Key::RightControl));
        give_session(&mut portal);
        give_key(&mut portal, &[("another", "F9")]);
        assert_eq!(told.recv_timeout(LONG), lost(Why::NoKey));
    }

    #[test]
    fn a_session_that_ends_takes_the_key_with_it() {
        let Some(bus) = Bus::without_services() else {
            return;
        };
        for is_portal_gone in [false, true] {
            let mut portal = portal(&bus);
            let (_shortcut, told) = start(&bus, None);
            let app = give_session(&mut portal);
            give_key(&mut portal, &[(ID, "")]);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Named(String::new())));
            pressed(&mut portal, &app, "Activated", THEIR_SESSION, ID);
            assert_eq!(told.recv_timeout(LONG), Ok(Event::Held(true)));
            if is_portal_gone {
                drop(portal);
            } else {
                let details = Body::with("a{sv}", |none| none.array("{sv}", |_| {}));
                portal.emit_to(&app, THEIR_SESSION, (SESSION, "Closed"), &details);
            }
            let lost = Ok(Event::Lost(Why::Unsupported));
            assert_eq!(told.recv_timeout(LONG), lost);
        }
    }

    #[test]
    fn a_bus_that_never_answers_holds_nothing_up() {
        let (ours, theirs) = UnixStream::pair().expect("a pair");
        let (say, told) = channel();
        let tell = Box::new(move |event| {
            let _ = say.send(event);
        });
        let shortcut = Shortcut::with(move || Ok(ours), None, "", LONGEST_PRESS, tell);
        assert!(told.recv_timeout(Duration::from_millis(50)).is_err());
        drop(shortcut);
        let end = told.recv_timeout(LONG);
        assert_eq!(end, Err(RecvTimeoutError::Disconnected));
        drop(theirs);
    }
}
