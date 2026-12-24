//! Against a service that the tests play, on a real bus.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;
use crate::dbus::tests::Bus;

const SESSION: &str = "/org/freedesktop/secrets/session/1";
const MAIN: &str = "/org/freedesktop/secrets/collection/main";
const QUESTION: &str = "/org/freedesktop/secrets/prompt/1";

/// What the service has, and how it behaves.
#[derive(Debug, Default)]
struct Played {
    collection: bool,
    /// The secrets, by the number in the item's path, with their accounts.
    items: Vec<(u32, String, Vec<u8>)>,
    locked: bool,
    /// Asks for everything that changes something, as KeePassXC does.
    asks: bool,
    /// What the user answers.
    dismisses: bool,
    /// The question stays open.
    ignores: bool,
    /// Each item is locked for itself, and opened without a question.
    locks_items: bool,
    /// How long it looks for items.
    searches_for: Duration,
    /// The name of whoever asked for the last question.
    asked_by: String,
    /// Asks before it opens an item for a connection that it does not know, as KeePassXC does.
    asks_each_connection: bool,
    known: Vec<String>,
    /// Goes away with the next call.
    leaves: bool,
    /// Goes away when it is to ask.
    leaves_the_question: bool,
    /// Says that it opened or made something, and did not.
    pretends: bool,
    /// What was called, but for the beginning of each connection.
    calls: Vec<String>,
}

type Shared = Arc<Mutex<Played>>;

fn text<'a>(body: &mut crate::dbus::Reader<'a>, wanted: &str) -> Option<&'a str> {
    let end = body.array("{ss}")?;
    let mut found = None;
    while body.at() < end {
        body.structure()?;
        let (name, value) = (body.str()?, body.str()?);
        if name == wanted {
            found = Some(value);
        }
    }
    found
}

fn secret(body: &mut crate::dbus::Reader<'_>) -> Option<Vec<u8>> {
    body.structure()?;
    assert_eq!(body.str()?, SESSION);
    assert_eq!(body.bytes()?, b"");
    let secret = body.bytes()?.to_vec();
    assert_eq!(body.str()?, "text/plain; charset=utf8");
    Some(secret)
}

fn path(number: u32) -> String {
    format!("{MAIN}/{number}")
}

fn two(first: &str, second: &str) -> Body {
    Body::with("oo", |w| {
        w.path(first);
        w.path(second);
    })
}

/// What a call does and what it is answered with, or the name of an error.
fn respond(played: &mut Played, call: &Message, after: &mut Vec<Body>) -> Result<Body, String> {
    let locked = || Err("org.freedesktop.Secret.Error.IsLocked".to_owned());
    let object = call.path.clone().expect("a path");
    let member = call.member.clone().expect("a member");
    if member != "OpenSession" && member != "Get" {
        played.calls.push(member.clone());
    }
    let number = object
        .strip_prefix(&format!("{MAIN}/"))
        .and_then(|number| number.parse::<u32>().ok());
    Ok(match member.as_str() {
        "OpenSession" => {
            let mut body = call.body("sv").expect("its types");
            assert_eq!(body.str(), Some("plain"));
            Body::with("vo", |w| {
                w.variant("s", |w| w.str(""));
                w.path(SESSION);
            })
        }
        "Get" => {
            assert_eq!(object, MAIN);
            let mut body = call.body("ss").expect("its types");
            assert_eq!(body.str(), Some("org.freedesktop.Secret.Collection"));
            assert_eq!(body.str(), Some("Locked"));
            Body::with("v", |w| w.variant("b", |w| w.bool(played.locked)))
        }
        "ReadAlias" => {
            let mut body = call.body("s").expect("its types");
            assert_eq!(body.str(), Some("default"));
            let path = if played.collection { MAIN } else { NONE };
            Body::with("o", |w| w.path(path))
        }
        "CreateCollection" => {
            call.body("a{sv}s").expect("its types");
            // Only after the user said so.
            two(NONE, QUESTION)
        }
        "Unlock" => {
            let mut body = call.body("ao").expect("its types");
            let end = body.array("o").expect("an array");
            let mut objects = Vec::new();
            while body.at() < end {
                objects.push(body.str().expect("a path"));
            }
            if !played.locked && objects.iter().any(|object| *object != MAIN) {
                played.locks_items = false;
            }
            let sender = call.sender.as_ref().expect("a sender");
            let unknown = played.asks_each_connection
                && !played.known.contains(sender)
                && objects.iter().any(|object| *object != MAIN);
            let asks = (played.locked && !played.pretends) || unknown;
            let prompt = if asks { QUESTION } else { NONE };
            Body::with("aoo", |w| {
                w.array("o", |w| {
                    if !asks {
                        objects.iter().for_each(|object| w.path(object));
                    }
                });
                w.path(prompt);
            })
        }
        "SearchItems" => {
            assert_eq!(object, MAIN);
            thread::sleep(played.searches_for);
            // As with a database that is not even read yet.
            assert!(!played.locked);
            let mut body = call.body("a{ss}").expect("its types");
            let account = text(&mut body, "account").expect("an account").to_owned();
            Body::with("ao", |w| {
                w.array("o", |w| {
                    for (number, _, _) in played.items.iter().filter(|item| item.1 == account) {
                        w.path(&path(*number));
                    }
                });
            })
        }
        "GetSecret" if played.locked || played.locks_items => return locked(),
        "GetSecret" => {
            let item = played.items.iter().find(|item| Some(item.0) == number);
            let Some(item) = item else {
                return Err("org.freedesktop.Secret.Error.NoSuchObject".to_owned());
            };
            Body::with("(oayays)", |w| write_secret(w, SESSION, &item.2))
        }
        "SetSecret" => {
            let mut body = call.body("(oayays)").expect("its types");
            let secret = secret(&mut body).expect("a secret");
            let item = played.items.iter_mut().find(|item| Some(item.0) == number);
            item.expect("it is there").2 = secret;
            Body::default()
        }
        "CreateItem" => {
            let mut body = call.body("a{sv}(oayays)b").expect("its types");
            let end = body.array("{sv}").expect("an array");
            let mut account = None;
            while body.at() < end {
                body.structure().expect("an entry");
                let name = body.str().expect("a name");
                let kind = body.variant().expect("a variant");
                if name.ends_with(".Attributes") {
                    assert_eq!(kind, "a{ss}");
                    account = text(&mut body, "account").map(ToOwned::to_owned);
                } else {
                    body.pass(kind).expect("a value");
                }
            }
            let secret = secret(&mut body).expect("a secret");
            assert_eq!(body.bool(), Some(true));
            if played.asks && played.dismisses {
                two(NONE, QUESTION)
            } else {
                let number = 1 + played.items.len() as u32;
                let account = account.expect("an account");
                if !played.pretends {
                    played.items.push((number, account, secret));
                }
                if played.asks {
                    two(NONE, QUESTION)
                } else {
                    two(&path(number), NONE)
                }
            }
        }
        "Delete" => {
            if !(played.asks && played.dismisses) {
                played.items.retain(|item| Some(item.0) != number);
            }
            let prompt = if played.asks { QUESTION } else { NONE };
            Body::with("o", |w| w.path(prompt))
        }
        "Prompt" => {
            assert_eq!(object, QUESTION);
            played.asked_by = call.sender.clone().expect("a sender");
            if !played.dismisses && !played.ignores {
                played.locked = false;
                played.collection = true;
                let asker = played.asked_by.clone();
                played.known.push(asker);
            }
            if !played.ignores {
                after.push(Body::with("bv", |w| {
                    w.bool(played.dismisses);
                    w.variant("s", |w| w.str(""));
                }));
            }
            Body::default()
        }
        member => panic!("{member}"),
    })
}

/// A service on this bus, for as long as the bus is there.
fn play(bus: &Bus, played: Played) -> Shared {
    let (mut service, mut stranger) = (bus.connect(), bus.connect());
    let shared = Arc::new(Mutex::new(played));
    let mine = Arc::clone(&shared);
    let (ready, is_ready) = mpsc::channel();
    thread::spawn(move || {
        service.own(SERVICE);
        ready.send(()).expect("the test waits");
        while let Ok(message) = service.receive() {
            if message.kind != dbus::METHOD_CALL {
                continue;
            }
            let is = |member| message.member.as_deref() == Some(member);
            {
                let mut played = mine.lock().expect("no panic");
                if is("Prompt") && played.leaves_the_question {
                    // It says that it asks, and then it is gone.
                    played.calls.push("Prompt".to_owned());
                    let nothing = Body::default();
                    service.answer(&message, Ok(&nothing)).expect("sent");
                    return;
                }
                if played.leaves {
                    return;
                }
            }
            // Anyone can answer a call on the bus. This one is always first.
            let answer = match is("OpenSession") {
                true => Body::with("vo", |w| {
                    w.variant("s", |w| w.str(""));
                    w.path(QUESTION);
                }),
                false => two(NONE, NONE),
            };
            stranger.answer(&message, Ok(&answer)).expect("sent");
            let serial = stranger.call(BUS, "GetId", &Body::default());
            stranger.reply(serial.expect("sent"));
            let mut after = Vec::new();
            let answer = respond(&mut mine.lock().expect("no panic"), &message, &mut after);
            // The signal first: a service may answer the call only afterwards.
            for body in after {
                // What the user says to another question does not count for this one.
                let name = mine.lock().expect("no panic").asked_by.clone();
                let other = Body::with("bv", |w| {
                    w.bool(true);
                    w.variant("s", |w| w.str(""));
                });
                let another = "/org/freedesktop/secrets/prompt/2";
                service.emit_to(&name, another, (PROMPT, "Completed"), &other);
                service
                    .emit(QUESTION, PROMPT, "Completed", &body)
                    .expect("sent");
            }
            let answer = answer.as_ref().map_err(String::as_str);
            service.answer(&message, answer).expect("sent");
        }
    });
    is_ready.recv().expect("it runs");
    shared
}

fn place(bus: &Bus) -> Place {
    let mut place = Place::new("Duydaş", "session");
    place.bus = Some(bus.address.clone());
    place
}

fn calls(shared: &Shared) -> Vec<String> {
    std::mem::take(&mut shared.lock().expect("no panic").calls)
}

#[test]
fn a_secret_is_kept_changed_and_deleted() {
    let Some(bus) = Bus::start() else { return };
    let mut played = Played {
        collection: true,
        ..Played::default()
    };
    played
        .items
        .push((1, "someone else".to_owned(), b"theirs".to_vec()));
    let shared = play(&bus, played);
    let mut place = place(&bus);
    assert_eq!(place.load(), Ok(None));
    place.save(b"first").expect("saved");
    assert_eq!(place.load(), Ok(Some(b"first".to_vec())));
    calls(&shared);
    place.save("ikinci ş".as_bytes()).expect("saved");
    // The same item, with other content.
    let last = calls(&shared).pop();
    assert_eq!(last.as_deref(), Some("SetSecret"));
    assert_eq!(place.load(), Ok(Some("ikinci ş".as_bytes().to_vec())));
    place.clear().expect("deleted");
    assert_eq!(place.load(), Ok(None));
    place.clear().expect("there is nothing");
    let left = &shared.lock().expect("no panic").items;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].2, b"theirs");
}

#[test]
fn a_new_store_is_made_only_to_save() {
    let Some(bus) = Bus::start() else { return };
    let shared = play(&bus, Played::default());
    let mut place = place(&bus);
    assert_eq!(place.load(), Ok(None));
    place.clear().expect("there is nothing");
    // Nobody was asked anything.
    assert_eq!(calls(&shared), ["ReadAlias", "ReadAlias"]);
    place.save(b"first").expect("saved");
    assert!(calls(&shared).contains(&"CreateCollection".to_owned()));
    assert_eq!(place.load(), Ok(Some(b"first".to_vec())));
}

#[test]
fn a_locked_store_is_opened_by_the_user() {
    let Some(bus) = Bus::start() else { return };
    let shared = play(
        &bus,
        Played {
            collection: true,
            locked: true,
            items: vec![(1, "session".to_owned(), b"mine".to_vec())],
            ..Played::default()
        },
    );
    let mut place = place(&bus);
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
    let prompts = |calls: Vec<String>| calls.iter().filter(|call| *call == "Prompt").count();
    assert_eq!(prompts(calls(&shared)), 1);
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
    assert_eq!(prompts(calls(&shared)), 0);
}

#[test]
fn whoever_said_no_is_not_asked_again() {
    let Some(bus) = Bus::start() else { return };
    let shared = play(
        &bus,
        Played {
            collection: true,
            locked: true,
            dismisses: true,
            items: vec![(1, "session".to_owned(), b"mine".to_vec())],
            ..Played::default()
        },
    );
    let mut place = place(&bus);
    assert_eq!(place.load(), Err(Error::Refused));
    assert_eq!(place.save(b"new"), Err(Error::Refused));
    let count = |calls: &[String], member| calls.iter().filter(|call| *call == member).count();
    let so_far = calls(&shared);
    assert_eq!(count(&so_far, "Prompt"), 1);
    // The service was not even asked to open it, which would have made another question.
    assert_eq!(count(&so_far, "Unlock"), 1);
    // Whoever signs out wants it gone, and is asked once more.
    place.may_ask_again();
    assert_eq!(place.clear(), Err(Error::Refused));
    assert_eq!(count(&calls(&shared), "Prompt"), 1);
    assert_eq!(place.load(), Err(Error::Refused));
    assert_eq!(count(&calls(&shared), "Prompt"), 0);
    // But what the user opens by other means is used.
    shared.lock().expect("no panic").locked = false;
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
}

#[test]
fn a_service_that_asks_each_time_works_too() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        asks: true,
        ..Played::default()
    };
    let shared = play(&bus, played);
    let mut place = place(&bus);
    place.save(b"first").expect("saved");
    assert_eq!(place.load(), Ok(Some(b"first".to_vec())));
    place.clear().expect("deleted");
    assert_eq!(place.load(), Ok(None));
    place.save(b"second").expect("saved");
    shared.lock().expect("no panic").dismisses = true;
    assert_eq!(place.clear(), Err(Error::Refused));
    assert_eq!(place.load(), Ok(Some(b"second".to_vec())));
}

/// The service keeps a question until it is answered or the connection ends.
#[test]
fn no_question_stays_that_nobody_is_shown() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        asks: true,
        dismisses: true,
        ..Played::default()
    };
    let shared = play(&bus, played);
    let mut place = place(&bus);
    assert_eq!(place.save(b"first"), Err(Error::Refused));
    assert!(place.link.is_some(), "this one was answered");
    assert_eq!(place.save(b"first"), Err(Error::Refused));
    assert!(place.link.is_none());
    let calls = calls(&shared);
    let count = |member| calls.iter().filter(|call| *call == member).count();
    assert_eq!((count("CreateItem"), count("Prompt")), (2, 1));
}

#[test]
fn nothing_is_saved_that_the_user_does_not_want() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        asks: true,
        dismisses: true,
        ..Played::default()
    };
    let shared = play(&bus, played);
    assert_eq!(place(&bus).save(b"first"), Err(Error::Refused));
    assert!(shared.lock().expect("no panic").items.is_empty());
}

#[test]
fn an_item_that_is_locked_for_itself_is_opened() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        locks_items: true,
        items: vec![(1, "session".to_owned(), b"mine".to_vec())],
        ..Played::default()
    };
    play(&bus, played);
    assert_eq!(place(&bus).load(), Ok(Some(b"mine".to_vec())));
}

#[test]
fn whoever_was_let_in_is_not_asked_about_again() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        asks_each_connection: true,
        items: vec![(1, "session".to_owned(), b"mine".to_vec())],
        ..Played::default()
    };
    let shared = play(&bus, played);
    let mut place = place(&bus);
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
    assert!(calls(&shared).contains(&"Prompt".to_owned()));
    place.save(b"second").expect("saved");
    place.save(b"third").expect("saved");
    assert_eq!(place.load(), Ok(Some(b"third".to_vec())));
    assert!(!calls(&shared).contains(&"Prompt".to_owned()));
}

#[test]
fn a_service_may_start_anew() {
    let Some(bus) = Bus::start() else { return };
    let with = |secret: &[u8]| Played {
        collection: true,
        items: vec![(1, "session".to_owned(), secret.to_vec())],
        ..Played::default()
    };
    let first = play(&bus, with(b"before"));
    let mut place = place(&bus);
    assert_eq!(place.load(), Ok(Some(b"before".to_vec())));
    // It waits until the name is free.
    play(&bus, with(b"after"));
    assert_eq!(place.load(), Ok(Some(b"before".to_vec())));
    first.lock().expect("no panic").leaves = true;
    assert_eq!(place.load(), Ok(Some(b"after".to_vec())));
}

/// That was not the user's answer, so the next service may ask.
#[test]
fn a_question_that_went_away_is_asked_again() {
    let Some(bus) = Bus::start() else { return };
    let with = |leaves_the_question| Played {
        collection: true,
        locked: true,
        leaves_the_question,
        items: vec![(1, "session".to_owned(), b"mine".to_vec())],
        ..Played::default()
    };
    play(&bus, with(true));
    let mut place = place(&bus);
    let start = Instant::now();
    assert!(matches!(place.load(), Err(Error::System(_))));
    assert!(start.elapsed() < Duration::from_secs(20));
    play(&bus, with(false));
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
}

/// Otherwise a store that is locked would look like an empty one.
#[test]
fn a_service_that_did_not_open_it_is_noticed() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        locked: true,
        pretends: true,
        items: vec![(1, "session".to_owned(), b"mine".to_vec())],
        ..Played::default()
    };
    play(&bus, played);
    assert_eq!(place(&bus).load(), Err(Error::Refused));
}

#[test]
fn a_service_that_did_not_save_it_is_noticed() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        pretends: true,
        ..Played::default()
    };
    play(&bus, played);
    assert_eq!(place(&bus).save(b"mine"), Err(nonsense()));
}

#[test]
fn no_old_secret_stays_beside_the_new_one() {
    let Some(bus) = Bus::start() else { return };
    let item = |number, secret: &[u8]| (number, "session".to_owned(), secret.to_vec());
    let played = Played {
        collection: true,
        items: vec![item(1, b"one"), item(2, b"another"), item(3, b"a third")],
        ..Played::default()
    };
    let shared = play(&bus, played);
    place(&bus).save(b"new").expect("saved");
    let left = &shared.lock().expect("no panic").items;
    assert_eq!(*left, [item(1, b"new")]);
}

#[test]
fn no_copy_of_a_secret_stays_behind() {
    for length in 0..super::super::LONGEST {
        let secret = vec![b'x'; length];
        Body::with("(oayays)b", |w| {
            // It looks at itself, up to its end.
            write_secret(w, SESSION, &secret);
            let start = w.start();
            w.bool(true);
            assert_eq!(w.start(), start, "{length}");
        });
    }
}

#[test]
fn the_service_has_its_time_after_the_users() {
    let Some(bus) = Bus::start() else { return };
    let played = Played {
        collection: true,
        locked: true,
        searches_for: Duration::from_millis(1500),
        items: vec![(1, "session".to_owned(), b"mine".to_vec())],
        ..Played::default()
    };
    play(&bus, played);
    let mut place = place(&bus);
    place.to_answer = Duration::from_secs(1);
    assert_eq!(place.load(), Ok(Some(b"mine".to_vec())));
}

#[test]
fn an_answer_that_only_someone_else_gives_does_not_count() {
    let Some(bus) = Bus::start() else { return };
    let shared = play(
        &bus,
        Played {
            collection: true,
            locked: true,
            ignores: true,
            ..Played::default()
        },
    );
    let mut place = place(&bus);
    place.to_answer = Duration::from_secs(2);
    let client = thread::spawn(move || {
        let start = Instant::now();
        let result = place.load();
        (place, result, start.elapsed())
    });
    while !shared
        .lock()
        .expect("no panic")
        .calls
        .contains(&"Prompt".to_owned())
    {
        thread::sleep(Duration::from_millis(5));
    }
    let mut other = bus.connect();
    let body = Body::with("bv", |w| {
        w.bool(false);
        w.variant("s", |w| w.str(""));
    });
    other
        .emit(QUESTION, PROMPT, "Completed", &body)
        .expect("sent");
    let name = shared.lock().expect("no panic").asked_by.clone();
    other.emit_to(&name, QUESTION, (PROMPT, "Completed"), &body);
    let (mut place, result, took) = client.join().expect("no panic");
    assert!(matches!(result, Err(Error::System(_))), "{result:?}");
    let waited = Duration::from_secs(1)..Duration::from_secs(15);
    assert!(waited.contains(&took), "{took:?}");
    // Nobody is there to answer, so nobody is asked again.
    assert_eq!(place.load(), Err(Error::Refused));
}

#[test]
fn a_system_without_a_service_says_so() {
    let Some(bus) = Bus::without_services() else {
        return;
    };
    let mut nobody = place(&bus);
    assert_eq!(nobody.load(), Err(Error::Missing));
    assert_eq!(nobody.save(b"x"), Err(Error::Missing));
    nobody.bus = Some("unix:path=/nowhere/at/all".to_owned());
    assert_eq!(nobody.load(), Err(Error::Missing));
    // One that is installed but does not start.
    let failed = "org.freedesktop.DBus.Error.Spawn.ChildExited";
    assert_eq!(refusal(failed), Error::Missing);
}
