//! The Secret Service of the desktop, such as GNOME Keyring, KWallet or KeePassXC, over the
//! session bus: <https://specifications.freedesktop.org/secret-service/>.
//!
//! Secrets go over the bus as they are. Its socket is the user's own, and whoever may listen there
//! may also ask the service for them. The specification's own encryption is against copies in
//! memory and swap, not against a listener.

use std::io;
use std::time::{Duration, Instant};

use super::Error;
use crate::dbus::{self, BUS, Body, Connection, Message, Target, Writer};

const SERVICE: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
const SERVICE_INTERFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// What the service gives in the place of a path that it does not have.
const NONE: &str = "/";
/// How long everything takes at most that does not wait for the user. The service may have to
/// start first.
const PATIENCE: Duration = Duration::from_secs(25);
/// How long the user has for each question.
const TO_ANSWER: Duration = Duration::from_secs(120);

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::System(match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                "no answer from the service in time".to_owned()
            }
            _ => error.to_string(),
        })
    }
}

fn nonsense() -> Error {
    Error::System("an answer that is not the Secret Service's".to_owned())
}

fn refusal(name: &str) -> Error {
    match name {
        "org.freedesktop.Secret.Error.IsLocked" => Error::Refused,
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner" => Error::Missing,
        name if name.starts_with("org.freedesktop.DBus.Error.Spawn.") => Error::Missing,
        name => Error::System(name.to_owned()),
    }
}

fn paths(paths: &[&str]) -> Body {
    Body::with("ao", |w| {
        w.array("o", |w| paths.iter().for_each(|path| w.path(path)));
    })
}

/// A connection that the service knows. It is kept, as some services remember for each connection
/// what the user allowed.
#[derive(Debug)]
struct Link {
    bus: Connection,
    /// The service's own name on the bus, which is another one when it starts anew.
    owner: String,
    session: String,
}

#[derive(Debug)]
pub(super) struct Place {
    service: String,
    account: String,
    link: Option<Link>,
    /// The user did not want to open the store. It is not asked about again: each refresh of a
    /// token would do so.
    refused: bool,
    /// How long the user has for each question.
    to_answer: Duration,
    /// A bus of the test's own.
    #[cfg(test)]
    pub(super) bus: Option<String>,
}

impl Place {
    pub(super) fn new(service: &str, account: &str) -> Self {
        Self {
            service: service.to_owned(),
            account: account.to_owned(),
            link: None,
            refused: false,
            to_answer: TO_ANSWER,
            #[cfg(test)]
            bus: None,
        }
    }

    pub(super) fn may_ask_again(&mut self) {
        self.refused = false;
    }

    pub(super) fn load(&mut self) -> Result<Option<Vec<u8>>, Error> {
        self.with(|store| {
            let Some(collection) = store.default_collection()? else {
                return Ok(None);
            };
            match store.items(&collection)?.first() {
                Some(item) => store.secret(item).map(Some),
                None => Ok(None),
            }
        })
    }

    pub(super) fn save(&mut self, secret: &[u8]) -> Result<(), Error> {
        self.with(|store| {
            let collection = match store.default_collection()? {
                Some(collection) => collection,
                None => store.create_collection()?,
            };
            // One that is there gets the new secret. To create it anew in its place is an action
            // that some services ask the user about.
            let items = store.items(&collection)?;
            let Some((item, others)) = items.split_first() else {
                store.create_item(&collection, secret)?;
                let made = !store.search(&collection)?.is_empty();
                return made.then_some(()).ok_or_else(nonsense);
            };
            store.set_secret(item, secret)?;
            // Two apps may have made one each, or the database was put together from two. The
            // next time, one with an old secret might be the first.
            for other in others {
                store.delete(other)?;
            }
            Ok(())
        })
    }

    pub(super) fn clear(&mut self) -> Result<(), Error> {
        self.with(|store| {
            let Some(collection) = store.default_collection()? else {
                return Ok(());
            };
            for item in store.items(&collection)? {
                store.delete(&item)?;
            }
            Ok(())
        })
    }

    /// Does something that may be done twice: the service may have started anew since the last
    /// time, which only shows once it is asked.
    fn with<T>(&mut self, ask: impl Fn(&mut Store<'_>) -> Result<T, Error>) -> Result<T, Error> {
        if let Some(link) = self.link.take() {
            let mut timed_out = false;
            let result = self.over(link, &ask, &mut timed_out);
            if matches!(result, Ok(_) | Err(Error::Refused)) || timed_out {
                return result;
            }
        }
        let link = self.open()?;
        self.over(link, &ask, &mut false)
    }

    /// Keeps the connection if it is still good.
    fn over<T>(
        &mut self,
        link: Link,
        ask: impl Fn(&mut Store<'_>) -> Result<T, Error>,
        timed_out: &mut bool,
    ) -> Result<T, Error> {
        let mut store = Store {
            place: self,
            link,
            until: Instant::now() + PATIENCE,
            timed_out: false,
            leaves_question: false,
        };
        let result = ask(&mut store);
        *timed_out = store.timed_out;
        let is_good = matches!(result, Ok(_) | Err(Error::Refused)) && !store.leaves_question;
        let link = store.link;
        self.link = is_good.then_some(link);
        result
    }

    fn open(&mut self) -> Result<Link, Error> {
        #[cfg(test)]
        let stream = match &self.bus {
            Some(address) => dbus::connect(address),
            None => dbus::session(),
        };
        #[cfg(not(test))]
        let stream = dbus::session();
        let stream = stream.map_err(|_| Error::Missing)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let (bus, _) = Connection::join(stream)?;
        let mut store = Store {
            place: self,
            link: Link {
                bus,
                owner: String::new(),
                session: String::new(),
            },
            until: Instant::now() + PATIENCE,
            timed_out: false,
            leaves_question: false,
        };
        // Only the bus knows whose name this is, and anyone can answer a call to someone else.
        let owner = match store.owner() {
            Err(Error::Missing) => {
                let start = Body::default().str(SERVICE).u32(0);
                store.call(BUS, "StartServiceByName", &start)?;
                store.owner()?
            }
            owner => owner?,
        };
        let from_service = format!("type='signal',sender='{owner}',interface='{PROMPT}'");
        // Its name goes away with it.
        let end = format!(
            "type='signal',sender='{0}',interface='{0}',member='NameOwnerChanged',arg0='{owner}'",
            BUS.name
        );
        for rule in [from_service, end] {
            store.call(BUS, "AddMatch", &Body::default().str(&rule))?;
        }
        store.link.owner = owner;
        let plain = Body::default()
            .str("plain")
            .and("v", |w| w.variant("s", |w| w.str("")));
        let answer = store.service("OpenSession", &plain)?;
        let mut body = answer.body("vo").ok_or_else(nonsense)?;
        body.pass("v").ok_or_else(nonsense)?;
        store.link.session = body.str().ok_or_else(nonsense)?.to_owned();
        Ok(store.link)
    }
}

/// The service, during one thing it is asked for.
struct Store<'a> {
    place: &'a mut Place,
    link: Link,
    until: Instant,
    /// Something did not come in time.
    timed_out: bool,
    /// The service made a question that nobody was shown. It keeps that for as long as there is a
    /// connection. To dismiss it would bring down GNOME Keyring before version 51, and later ones
    /// while another program asks.
    leaves_question: bool,
}

impl Store<'_> {
    fn receive(&mut self) -> Result<Message, Error> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.timed_out = true;
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        self.link.bus.wait_at_most(left)?;
        let received = self.link.bus.receive_one().inspect_err(|error| {
            let kind = error.kind();
            self.timed_out = matches!(kind, io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut);
        });
        // One that is too large is nobody's answer.
        let message = received?.unwrap_or_default();
        if message.is_signal(BUS.interface, "NameOwnerChanged")
            && message.sender.as_deref() == Some(BUS.name)
        {
            return Err(Error::System("the service went away".to_owned()));
        }
        Ok(message)
    }

    /// The name that the service has for itself.
    fn owner(&mut self) -> Result<String, Error> {
        let answer = self.call(BUS, "GetNameOwner", &Body::default().str(SERVICE))?;
        let owner = answer.body("s").and_then(|mut body| body.str());
        Ok(owner.ok_or_else(nonsense)?.to_owned())
    }

    /// Calls someone by the name that they have for themselves, and waits for the answer. It counts
    /// only from there, or from the bus, which answers for those who cannot.
    fn call(&mut self, target: Target<'_>, member: &str, body: &Body) -> Result<Message, Error> {
        let serial = self.link.bus.call(target, member, body)?;
        loop {
            let message = self.receive()?;
            let sender = message.sender.as_deref();
            let counts = sender == Some(target.name) || sender == Some(BUS.name);
            if message.reply_to != Some(serial) || !counts {
                continue;
            }
            return match message.kind {
                dbus::METHOD_RETURN => Ok(message),
                _ => Err(refusal(message.error.as_deref().unwrap_or_default())),
            };
        }
    }

    fn ask(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        body: &Body,
    ) -> Result<Message, Error> {
        let owner = self.link.owner.clone();
        let target = Target {
            name: &owner,
            path,
            interface,
        };
        self.call(target, member, body)
    }

    fn service(&mut self, member: &str, body: &Body) -> Result<Message, Error> {
        self.ask(PATH, SERVICE_INTERFACE, member, body)
    }

    fn default_collection(&mut self) -> Result<Option<String>, Error> {
        let answer = self.service("ReadAlias", &Body::default().str("default"))?;
        let path = answer.body("o").and_then(|mut body| body.str());
        let path = path.ok_or_else(nonsense)?;
        Ok((path != NONE).then(|| path.to_owned()))
    }

    fn create_collection(&mut self) -> Result<String, Error> {
        let body = Body::with("a{sv}s", |w| {
            w.array("{sv}", |w| {
                w.structure(|w| {
                    w.str("org.freedesktop.Secret.Collection.Label");
                    w.variant("s", |w| w.str("Default"));
                });
            });
            w.str("default");
        });
        let answer = self.service("CreateCollection", &body)?;
        self.finish(&answer)?;
        self.default_collection()?.ok_or(Error::Missing)
    }

    /// The items of this place, opened.
    fn items(&mut self, collection: &str) -> Result<Vec<String>, Error> {
        if self.is_locked(collection)? {
            if self.place.refused {
                return Err(Error::Refused);
            }
            self.unlock(&[collection])?;
            if self.is_locked(collection)? {
                // What it finds then may be nothing, although there is something.
                return Err(Error::Refused);
            }
        }
        let items = self.search(collection)?;
        if !items.is_empty() {
            // Some services lock each item for itself.
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            self.unlock(&items)?;
        }
        Ok(items)
    }

    fn is_locked(&mut self, collection: &str) -> Result<bool, Error> {
        let property = Body::default().str(COLLECTION).str("Locked");
        let answer = self.ask(collection, PROPERTIES, "Get", &property)?;
        let mut body = answer.body("v").ok_or_else(nonsense)?;
        let is_bool = body.variant() == Some("b");
        let locked = is_bool.then(|| body.bool()).flatten();
        locked.ok_or_else(nonsense)
    }

    fn search(&mut self, collection: &str) -> Result<Vec<String>, Error> {
        let (service, account) = (&self.place.service, &self.place.account);
        let body = Body::with("a{ss}", |w| attributes(w, service, account));
        let answer = self.ask(collection, COLLECTION, "SearchItems", &body)?;
        let mut body = answer.body("ao").ok_or_else(nonsense)?;
        let end = body.array("o").ok_or_else(nonsense)?;
        let mut items = Vec::new();
        while body.at() < end {
            items.push(body.str().ok_or_else(nonsense)?.to_owned());
        }
        Ok(items)
    }

    fn unlock(&mut self, objects: &[&str]) -> Result<(), Error> {
        let answer = self.service("Unlock", &paths(objects))?;
        let mut body = answer.body("aoo").ok_or_else(nonsense)?;
        body.pass("ao").ok_or_else(nonsense)?;
        let prompt = body.str().ok_or_else(nonsense)?;
        self.prompt(prompt)
    }

    /// Sees to the prompt of an answer with an object and a prompt.
    fn finish(&mut self, answer: &Message) -> Result<(), Error> {
        let mut body = answer.body("oo").ok_or_else(nonsense)?;
        body.pass("o").ok_or_else(nonsense)?;
        self.prompt(body.str().ok_or_else(nonsense)?)
    }

    /// Has the service ask the user what it needs to, and waits for that.
    fn prompt(&mut self, prompt: &str) -> Result<(), Error> {
        if prompt == NONE {
            return Ok(());
        }
        let owner = self.link.owner.clone();
        let target = Target {
            name: &owner,
            path: prompt,
            interface: PROMPT,
        };
        if self.place.refused {
            self.leaves_question = true;
            return Err(Error::Refused);
        }
        // No window of the app's to show it with.
        let no_window = Body::default().str("");
        let serial = self.link.bus.call(target, "Prompt", &no_window)?;
        self.until = Instant::now() + self.place.to_answer;
        let dismissed = loop {
            let message = match self.receive() {
                Ok(message) => message,
                Err(error) => {
                    if self.timed_out {
                        // Nobody is there to answer it.
                        self.place.refused = true;
                    }
                    return Err(error);
                }
            };
            let sender = message.sender.as_deref();
            let from_service = sender == Some(&*owner);
            if message.kind == dbus::ERROR
                && message.reply_to == Some(serial)
                && (from_service || sender == Some(BUS.name))
            {
                return Err(refusal(message.error.as_deref().unwrap_or_default()));
            }
            if message.is_signal(PROMPT, "Completed")
                && message.path.as_deref() == Some(prompt)
                && from_service
            {
                let mut body = message.body("bv").ok_or_else(nonsense)?;
                break body.bool().ok_or_else(nonsense)?;
            }
        };
        self.until = Instant::now() + PATIENCE;
        if dismissed {
            self.place.refused = true;
            return Err(Error::Refused);
        }
        Ok(())
    }

    fn secret(&mut self, item: &str) -> Result<Vec<u8>, Error> {
        let session = Body::with("o", |w| w.path(&self.link.session));
        let mut answer = self.ask(item, ITEM, "GetSecret", &session)?;
        let secret = answer.body("(oayays)").and_then(|mut body| {
            body.structure()?;
            body.str()?;
            // The parameters, which this kind of session does not have.
            body.bytes()?;
            body.bytes().map(<[u8]>::to_vec)
        });
        answer.wipe();
        secret.ok_or_else(nonsense)
    }

    fn set_secret(&mut self, item: &str, secret: &[u8]) -> Result<(), Error> {
        let mut body = Body::with("(oayays)", |w| write_secret(w, &self.link.session, secret));
        let result = self.ask(item, ITEM, "SetSecret", &body);
        body.wipe();
        result.map(drop)
    }

    fn create_item(&mut self, collection: &str, secret: &[u8]) -> Result<(), Error> {
        let (service, account) = (&self.place.service, &self.place.account);
        let mut body = Body::with("a{sv}(oayays)b", |w| {
            w.array("{sv}", |w| {
                w.structure(|w| {
                    w.str("org.freedesktop.Secret.Item.Label");
                    w.variant("s", |w| w.str(service));
                });
                w.structure(|w| {
                    w.str("org.freedesktop.Secret.Item.Attributes");
                    w.variant("a{ss}", |w| attributes(w, service, account));
                });
            });
            write_secret(w, &self.link.session, secret);
            w.bool(true);
        });
        let answer = self.ask(collection, COLLECTION, "CreateItem", &body);
        body.wipe();
        self.finish(&answer?)
    }

    fn delete(&mut self, item: &str) -> Result<(), Error> {
        let answer = self.ask(item, ITEM, "Delete", &Body::default())?;
        let prompt = answer.body("o").and_then(|mut body| body.str());
        self.prompt(prompt.ok_or_else(nonsense)?)
    }
}

/// What the item is found by.
fn attributes(w: &mut Writer, service: &str, account: &str) {
    w.array("{ss}", |w| {
        for (name, value) in [("service", service), ("account", account)] {
            w.structure(|w| {
                w.str(name);
                w.str(value);
            });
        }
    });
}

fn write_secret(w: &mut Writer, session: &str, secret: &[u8]) {
    // Enough for what follows, also after this. If it had to move, a copy would stay behind.
    w.reserve(session.len() + secret.len() + 128);
    let start = w.start();
    w.structure(|w| {
        w.path(session);
        w.bytes(&[]);
        w.bytes(secret);
        w.str("text/plain; charset=utf8");
    });
    debug_assert_eq!(w.start(), start);
}

#[cfg(test)]
mod tests;
