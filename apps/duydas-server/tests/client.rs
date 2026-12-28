//! The client's SDK against the server over real sockets with TLS, and a real PostgreSQL
//! (ADR 0073), as in `store.rs`.

mod common;

use common::codes::code;

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use common::wire::Running;
use common::{PATIENCE, in_database, open, waiting};
use duydas_client::Interrupt;
use duydas_client::attached::{Attached, upload};
use duydas_client::cache::{Added, Cache};
use duydas_client::calls::{self, Calls, State, Why};
use duydas_client::download::download;
use duydas_client::gateway::{End, Gateway, Reason, Update};
use duydas_client::outbox::{New, Outbox};
use duydas_client::secret::Secret;
use duydas_client::server::{Error, Server};
use duydas_client::session::{Session, Vault, VaultError};
use duydas_client::voice::{self, Hears, Plays};
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_net::tls::{ClientConfig, ServerConfig};
use duydas_postgres::{Config, Connection, Isolation};
use duydas_proto::requests::Act;
use duydas_proto::v1::ErrorCode;
use duydas_server::file::Room;
use duydas_server::serve::{News, Rules};
use duydas_server::{account, invite, role, store};
use duydas_sys::crypto::issue::{Request, issue};

const ROOM: Room = Room {
    longest: 1 << 20,
    all: 1 << 30,
};
const RULES: Rules = Rules {
    sign_up: true,
    behind_proxy: false,
    room: ROOM,
};
const FIRST: &str = "bir uzun parola, evet";
const SECOND: &str = "başka bir uzun parola";

/// A vault that outlives the session.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Kept>>);

#[derive(Default)]
struct Kept {
    content: Option<Vec<u8>>,
    /// The app crashes after so many more are saved: nothing that comes later is.
    left: Option<usize>,
}

impl Shared {
    fn is_empty(&self) -> bool {
        self.0.lock().expect("no panic").content.is_none()
    }

    fn crash_after(&self, saves: Option<usize>) {
        self.0.lock().expect("no panic").left = saves;
    }
}

impl Vault for Shared {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(self.0.lock().expect("no panic").content.clone())
    }

    fn save(&mut self, content: &[u8]) -> Result<(), VaultError> {
        let mut kept = self.0.lock().expect("no panic");
        match &mut kept.left {
            Some(0) => return Ok(()),
            Some(left) => *left -= 1,
            None => {}
        }
        kept.content = Some(content.to_vec());
        Ok(())
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        self.0.lock().expect("no panic").content = None;
        Ok(())
    }
}

/// Passes on what comes, until it is told to cut all connections.
struct Between {
    port: u16,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl Between {
    fn new(server: SocketAddr) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let all = Arc::clone(&sockets);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(server) = TcpStream::connect(server) else {
                    return;
                };
                let clone = |socket: &TcpStream| socket.try_clone().expect("a socket");
                let ways = [
                    (clone(&client), clone(&server)),
                    (clone(&server), clone(&client)),
                ];
                all.lock().expect("no panic").extend([client, server]);
                for (mut from, mut to) in ways {
                    thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                        let _ = to.shutdown(Shutdown::Write);
                    });
                }
            }
        });
        Self { port, sockets }
    }

    fn cut(&self) {
        for socket in self.sockets.lock().expect("no panic").drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

struct Site {
    running: Running,
    between: Between,
    trust: Arc<ClientConfig>,
}

impl Site {
    fn new(config: &Config) -> Self {
        Self::with(|tls| Running::with_voice(config, tls, RULES))
    }

    /// One whose voice cannot be reached over UDP: at the address that the clients are told, nobody
    /// answers.
    fn without_udp(config: &Config) -> (Self, UdpSocket) {
        let [silent, free] = [(); 2].map(|()| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
            let address = socket.local_addr().expect("an address");
            (socket, address)
        });
        drop(free.0);
        let site = Self::with(|tls| Running::with_voice_at(config, tls, RULES, silent.1, free.1));
        (site, silent.0)
    }

    fn with(run: impl FnOnce(Option<Arc<ServerConfig>>) -> Running) -> Self {
        let own = issue(&Request::default(), None).expect("a certificate");
        let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let trust = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
        let tls = Some(Arc::new(tls.expect("they fit")));
        let running = run(tls);
        Self {
            between: Between::new(running.address),
            running,
            trust: Arc::new(trust),
        }
    }

    fn server(&self, interrupt: &Interrupt) -> Server {
        let address = format!("localhost:{}", self.between.port);
        let address = address.parse().expect("an address");
        Server::new(address, Arc::clone(&self.trust), interrupt.clone())
    }

    fn sign_in(&self, vault: &Shared, password: &str) -> Result<Session, Error> {
        let vault = Box::new(vault.clone());
        let password = Secret::new(password.to_owned());
        Session::sign_in(
            self.server(&interrupt()),
            vault,
            "ada",
            &password,
            None,
            "Dizüstü",
        )
    }

    /// With the password that they signed up with.
    fn sign_in_first(&self, vault: &Shared, name: &str) -> Result<Session, Error> {
        let vault = Box::new(vault.clone());
        let password = Secret::new(FIRST.to_owned());
        Session::sign_in(
            self.server(&interrupt()),
            vault,
            name,
            &password,
            None,
            "Tablet",
        )
    }

    fn sign_up(&self, vault: &Shared) -> Result<Session, Error> {
        self.sign_up_with(vault, "ada", None)
    }

    fn sign_up_with(
        &self,
        vault: &Shared,
        name: &str,
        invite: Option<String>,
    ) -> Result<Session, Error> {
        let vault = Box::new(vault.clone());
        let password = Secret::new(FIRST.to_owned());
        Session::sign_up(
            self.server(&interrupt()),
            vault,
            name,
            &password,
            invite.map(Secret::new).as_ref(),
            "Masaüstü",
        )
    }

    fn resume(&self, vault: &Shared) -> Session {
        let vault = Box::new(vault.clone());
        Session::resume(vault, Arc::clone(&self.trust), interrupt())
            .expect("a vault")
            .expect("a session")
    }
}

/// The user joins none.
fn no_calls() -> Calls {
    Calls::new(|_| {}).expect("a thread")
}

fn interrupt() -> Interrupt {
    Interrupt::new()
}

fn refused(error: &Error) -> Option<ErrorCode> {
    match error {
        Error::Refused { code, .. } => Some(*code),
        _ => None,
    }
}

#[test]
fn someone_signs_up_reads_and_comes_back() {
    in_database!("duydas_client_reads", |config| {
        let site = Site::new(config);
        let vault = Shared::default();
        let mut session = site.sign_up(&vault).expect("a user");
        assert!(session.channels().expect("an answer").channels.is_empty());
        let taken = site.sign_up(&Shared::default()).expect_err("it is taken");
        assert_eq!(refused(&taken), Some(ErrorCode::NAME_TAKEN));

        let database = &mut open(config);
        let user = account::password_of(database, "ada")
            .expect("read")
            .expect("a user")
            .0;
        let channel = store::create_channel(database, user, "genel").expect("a channel");
        let id = u64::try_from(channel).expect("a number");
        let empty = session.history(id, None, 100).expect("an answer");
        assert_eq!((empty.messages, empty.more), (Vec::new(), false));
        for number in 0..250_u8 {
            let content = format!("ileti {number}");
            store::send_message(database, user, channel, [number; 16], &content, 100)
                .expect("sent");
        }
        let channels = session.channels().expect("an answer").channels;
        assert_eq!(channels.len(), 1);
        assert_eq!((channels[0].id, &*channels[0].name), (id, "genel"));

        // Page by page, back to the beginning.
        let (mut all, mut before) = (Vec::new(), None);
        loop {
            let page = session.history(id, before, 100).expect("a page");
            before = page.messages.last().map(|last| last.sequence);
            all.extend(page.messages);
            if !page.more {
                break;
            }
        }
        let read: Vec<&str> = all.iter().rev().map(|message| &*message.content).collect();
        let said: Vec<String> = (0..250).map(|number| format!("ileti {number}")).collect();
        assert_eq!(read, said);
        let nowhere = session.history(id + 1, None, 10).expect_err("none");
        assert_eq!(refused(&nowhere), Some(ErrorCode::NOT_ALLOWED));
        drop(session);

        let mut session = site.resume(&vault);
        assert_eq!(session.user(), "ada");
        assert_eq!(session.channels().expect("an answer").channels.len(), 1);
        session.sign_out().expect("the server knows");
        assert!(vault.is_empty());
    });
}

#[test]
fn someone_signs_up_with_an_invite() {
    in_database!("duydas_client_invite", |config| {
        let site = Site::new(config);
        drop(site.sign_up(&Shared::default()).expect("a user"));
        let database = &mut open(config);
        let ada = account::user_named(database, "ada").expect("read");
        let ada = ada.expect("the user");
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let code = invite::create(database, 1, 1, &[channel]).expect("an invite");
        let vault = Shared::default();
        let sign_up = |name| site.sign_up_with(&vault, name, Some(code.text()));
        let mut session = sign_up("bob").expect("a user");
        assert_eq!(session.channels().expect("an answer").channels.len(), 1);
        let late = sign_up("cem").expect_err("it is used up");
        assert_eq!(refused(&late), Some(ErrorCode::INVITE_NOT_VALID));
    });
}

#[test]
fn a_server_is_run_from_the_client() {
    in_database!("duydas_client_manage", |config| {
        let site = Site::new(config);
        let mut ada = site.sign_up(&Shared::default()).expect("a user");
        let bob = site.sign_up_with(&Shared::default(), "bob", None);
        let mut bob = bob.expect("a user");
        let me = ada.me().expect("me");
        assert_eq!(me.name, "ada");
        let no = ada.create_channel("Genel").expect_err("no role");
        assert_eq!(refused(&no), Some(ErrorCode::NOT_ALLOWED));

        let database = &mut open(config);
        role::create(database, "yönetici", Permissions::ADMINISTRATOR).expect("a role");
        role::give(database, "yönetici", me.user_id.cast_signed()).expect("given");
        let all = ada.me().expect("me").permissions;
        assert_eq!(all, Permissions::all().bits());
        let channel = ada.create_channel("Genel").expect("made");
        assert_eq!(channel.name, "Genel");
        let nobody = ada.add_member(channel.id, "cem").expect_err("nobody");
        assert_eq!(refused(&nobody), Some(ErrorCode::NO_SUCH_USER));
        for _ in 0..2 {
            ada.add_member(channel.id, "bob").expect("added");
        }
        let members = bob.members(channel.id).expect("read");
        let names: Vec<_> = members.iter().map(|member| &*member.name).collect();
        assert_eq!(names, ["ada", "bob"]);

        let doors = Permissions::CREATE_INVITES;
        let role = ada.create_role("Kapıcı", doors).expect("made");
        ada.give_role(role.id, "bob").expect("given");
        let holders = ada.role_members(role.id).expect("read");
        assert_eq!(holders[0].name, "bob");
        let (invite, code) = bob.create_invite(1, 7, &[channel.id]).expect("made");
        let code = code.text().to_owned();
        let cem = site.sign_up_with(&Shared::default(), "cem", Some(code));
        let mut cem = cem.expect("a user");
        let theirs = cem.channels().expect("read").channels;
        assert_eq!(theirs, std::slice::from_ref(&channel));
        assert_eq!(bob.invites().expect("read"), [], "it is used up");
        let late = bob.remove_invite(invite);
        late.expect("it can still be taken back");

        let bob_id = holders[0].user_id.cast_signed();
        write(&site, database, bob_id, channel.id.cast_signed(), "metin");
        let heart = Emoji::new("❤\u{fe0f}").expect("one of them");
        for (add, left) in [(true, 1), (false, 0), (true, 1)] {
            for _ in 0..2 {
                bob.react(channel.id, 1, heart, add).expect("done");
            }
            let page = bob.history(channel.id, None, 50).expect("read");
            let there = &page.messages[0].reactions;
            assert_eq!(there.len(), left);
            assert!(there.iter().all(|r| r.emoji == heart.as_str() && r.mine));
        }
        for _ in 0..2 {
            ada.delete_message(channel.id, 1).expect("deleted");
        }
        let gone = bob.react(channel.id, 1, heart, true).expect_err("gone");
        assert_eq!(refused(&gone), Some(ErrorCode::NOT_ALLOWED));
        let left = bob.history(channel.id, None, 50).expect("read");
        assert_eq!((left.messages, left.more), (Vec::new(), false));
        let none = bob.delete_message(channel.id, 9).expect_err("none");
        assert_eq!(refused(&none), Some(ErrorCode::NOT_ALLOWED));

        let more = doors | Permissions::MANAGE_CHANNELS;
        ada.change_role(role.id, "Kapı", more).expect("changed");
        let roles = ada.roles().expect("read");
        let changed = roles.iter().find(|other| other.id == role.id);
        let changed = changed.expect("it is there");
        assert_eq!(
            (&*changed.name, changed.permissions, changed.users),
            ("Kapı", more.bits(), 1)
        );
        let cem_id = cem.me().expect("me").user_id;
        bob.remove_member(channel.id, cem_id).expect("removed");
        assert_eq!(cem.channels().expect("read").channels, []);
        let bob_id = holders[0].user_id;
        ada.take_role(role.id, bob_id).expect("taken");
        let no = bob.create_invite(1, 7, &[]).expect_err("no role");
        assert_eq!(refused(&no), Some(ErrorCode::NOT_ALLOWED));
        ada.give_role(role.id, "cem").expect("given");
        ada.remove_user(cem_id).expect("removed");
        assert_eq!(ada.role_members(role.id).expect("read"), []);
        ada.remove_role(role.id).expect("removed");

        for _ in 0..2 {
            ada.ban(cem_id).expect("banned");
        }
        let bans = ada.bans().expect("read");
        assert_eq!(
            (bans.bans.len(), &*bans.bans[0].name, bans.more),
            (1, "cem", false)
        );
        let banned = site
            .sign_in_first(&Shared::default(), "cem")
            .expect_err("banned");
        assert_eq!(refused(&banned), Some(ErrorCode::BANNED));
        ada.let_back(cem_id).expect("back");
        site.sign_in_first(&Shared::default(), "cem")
            .expect("signed in");
        let record = ada.record(None, 2).expect("read");
        let acts: Vec<_> = record.entries.iter().map(|entry| entry.act).collect();
        assert_eq!(
            (acts, record.more),
            (vec![Act::LET_BACK, Act::BANNED], true)
        );
        let older = ada.record(Some(record.entries[1].id), 1).expect("read");
        assert_eq!(older.entries[0].act, Act::REMOVED);
        let no = bob.record(None, 1).expect_err("not for bob");
        assert_eq!(refused(&no), Some(ErrorCode::NOT_ALLOWED));
        assert_eq!(ada.roles().expect("read").len(), 2);
    });
}

#[test]
fn an_authenticator_is_used_from_the_client() {
    in_database!("duydas_k_codes", |config| {
        let site = Site::new(config);
        let database = &mut open(config);
        let mut ada = site.sign_up(&Shared::default()).expect("a user");
        let text = |text: &str| Secret::new(text.to_owned());
        let first = text(FIRST);
        let secret = ada.new_authenticator(&first).expect("a secret");
        let now = text(&code(database, secret.text(), 0));
        let codes = ada.confirm_authenticator(&now).expect("codes");
        assert!(ada.me().expect("me").has_authenticator);
        let no = site.sign_in(&Shared::default(), FIRST).expect_err("a code");
        assert_eq!(refused(&no), Some(ErrorCode::CODE_NEEDED));
        let next = text(&code(database, secret.text(), 1));
        let vault = Box::new(Shared::default());
        let server = site.server(&interrupt());
        let there = Session::sign_in(server, vault, "ada", &first, Some(&next), "Tablet");
        drop(there.expect("signed in"));
        let second = text(SECOND);
        ada.change_password(&first, &second, Some(&codes[0]), "Dizüstü")
            .expect("changed");
        ada.remove_authenticator(&second, &codes[1])
            .expect("removed");
        site.sign_in(&Shared::default(), SECOND)
            .expect("without a code");
    });
}

#[test]
fn a_session_lasts_until_it_is_ended() {
    in_database!("duydas_client_ends", |config| {
        let site = Site::new(config);
        let (desk, lap) = (Shared::default(), Shared::default());
        let mut desk_session = site.sign_up(&desk).expect("a user");
        let wrong = site.sign_in(&lap, SECOND).expect_err("a wrong password");
        assert_eq!(refused(&wrong), Some(ErrorCode::UNAUTHORIZED));
        let mut lap_session = site.sign_in(&lap, FIRST).expect("a session");

        // The app crashes when the server has given new tokens, but before they are saved.
        desk.crash_after(Some(1));
        drop(desk_session);
        desk_session = site.resume(&desk);
        desk_session.channels().expect("an answer");
        drop(desk_session);
        desk.crash_after(None);
        desk_session = site.resume(&desk);
        desk_session.channels().expect("the same tokens again");

        // The access tokens run out while the session has no idea.
        let sql = "UPDATE sessions SET access_until = now() - interval '1 second'";
        open(config).batch(sql).expect("they ran out");
        desk_session.channels().expect("a new token");
        lap_session.channels().expect("a new token");

        let (first, second) = (
            Secret::new(FIRST.to_owned()),
            Secret::new(SECOND.to_owned()),
        );
        let wrong = desk_session.change_password(&second, &second, None, "Masaüstü");
        let wrong = wrong.expect_err("the old one is wrong");
        assert_eq!(refused(&wrong), Some(ErrorCode::NOT_ALLOWED));
        desk_session
            .change_password(&first, &second, None, "Masaüstü")
            .expect("the right one");
        desk_session.channels().expect("this one goes on");
        let over = lap_session.channels().expect_err("the other one ended");
        assert!(matches!(over, Error::SignedOut), "{over:?}");
        assert!(lap.is_empty());
        site.sign_in(&lap, SECOND).expect("the new password");
    });
}

#[test]
fn a_wait_for_the_server_can_be_ended() {
    in_database!("duydas_client_stops", |config| {
        let site = Site::new(config);
        site.sign_up(&Shared::default()).expect("a user");
        let interrupt = interrupt();
        let mut server_that_waits = open(config);
        // Whoever signs in waits for the user's row.
        let mut held = server_that_waits
            .begin(Isolation::ReadCommitted)
            .expect("a transaction");
        held.query("SELECT 1 FROM users FOR UPDATE", &[])
            .expect("the lock");
        let (stop, server) = (interrupt.clone(), site.server(&interrupt));
        let client = thread::spawn(move || {
            let vault = Box::new(Shared::default());
            let password = Secret::new(FIRST.to_owned());
            Session::sign_in(server, vault, "ada", &password, None, "Dizüstü").map(drop)
        });
        let locked = "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'
             AND datname = current_database()";
        waiting(config, locked);
        let start = Instant::now();
        stop.stop();
        let stopped = client.join().expect("no panic");
        // The server is at it already, so nobody knows what becomes of it.
        assert!(matches!(stopped, Err(Error::NoAnswer)), "{stopped:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
        held.rollback().expect("the end");
    });
}

/// Writes a message as someone else's client would, and tells the gateway to look.
fn write(site: &Site, database: &mut Connection, author: i64, channel: i64, text: &str) {
    let mut send_id = [0; 16];
    duydas_sys::crypto::fill_random(&mut send_id).expect("random");
    store::send_message(database, author, channel, send_id, text, 4000).expect("sent");
    site.running.tell(News::changed(author));
}

/// The connection is cut twice and the token does not hold any more, while messages are written.
/// Whoever listens still gets each once and in order.
#[test]
fn someone_who_listens_misses_nothing() {
    in_database!("duydas_client_listens", |config| {
        let site = Site::new(config);
        let session = site.sign_up(&Shared::default()).expect("a user");
        let database = &mut open(config);
        let ada = account::password_of(database, "ada")
            .expect("read")
            .expect("a user")
            .0;
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let id = u64::try_from(channel).expect("a number");
        for number in 0..60 {
            let send_id = [number; 16];
            let text = format!("önce {number}");
            store::send_message(database, ada, channel, send_id, &text, 4000).expect("sent");
        }

        let session = Arc::new(Mutex::new(session));
        let interrupt = interrupt();
        let (tell, updates) = mpsc::channel();
        let (its_session, its_interrupt) = (Arc::clone(&session), interrupt.clone());
        let log = store::log_id(database).expect("a name");
        let client = thread::spawn(move || {
            // It has the first ten.
            let mut gateway = Gateway::new(Some(log), [(id, 10)]);
            let end = gateway.run(
                &its_session,
                &Outbox::default(),
                &no_calls(),
                &its_interrupt,
                &mut |update| {
                    let _ = tell.send(update);
                },
            );
            (gateway.positions().collect::<BTreeMap<_, _>>(), end)
        });
        let next = || updates.recv_timeout(common::PATIENCE).expect("an update");
        assert!(matches!(next(), Update::Online { user_id, .. } if user_id == ada.cast_unsigned()));
        let mut at = 10;
        let mut hears = |until: u64, breaks: &mut u32| {
            while at < until {
                match next() {
                    Update::Message {
                        channel_id,
                        sequence,
                        message,
                    } => {
                        at += 1;
                        assert_eq!((channel_id, sequence), (id, at));
                        assert_eq!(message.author_id, ada.cast_unsigned());
                        let word = if at <= 60 { "önce" } else { "sonra" };
                        assert_eq!(message.content, format!("{word} {}", at - 1));
                    }
                    Update::Offline { reason, .. } => {
                        assert_eq!(reason, Reason::Unreachable);
                        *breaks += 1;
                    }
                    Update::Online { .. } => {}
                    other => panic!("{other:?}"),
                }
            }
        };
        let mut breaks = 0;
        hears(60, &mut breaks);
        assert_eq!(breaks, 0);
        for number in 60..90 {
            if number % 20 == 5 {
                // It is back since the last time.
                hears(number, &mut breaks);
                // The one it comes back with does not hold any more.
                let sql = "UPDATE sessions SET access_until = now() - interval '1 second'";
                open(config).batch(sql).expect("they ran out");
                site.between.cut();
            }
            write(&site, database, ada, channel, &format!("sonra {number}"));
        }
        hears(90, &mut breaks);
        assert!(breaks >= 2, "{breaks}");
        site.between.cut();
        while !matches!(next(), Update::Online { .. }) {}

        // A new channel, and one that is taken away.
        let other = store::create_channel(database, ada, "yeni").expect("a channel");
        site.running.tell(News::changed(ada));
        let other = u64::try_from(other).expect("a number");
        let new = Update::Resync {
            channel_id: other,
            sequence: 0,
        };
        while next() != new {}
        store::remove_member(database, channel, ada).expect("out");
        site.running.tell(News::changed(ada));
        while next() != (Update::Gone { channel_id: id }) {}

        // The session goes on after the gateway, and ends it if it ends itself.
        assert!(!client.is_finished());
        session
            .lock()
            .expect("no panic")
            .sign_out()
            .expect("the server knows");
        let (positions, end) = client.join().expect("no panic");
        assert_eq!(end, End::SignedOut);
        assert_eq!(positions, BTreeMap::from([(other, 0)]));
    });
}

/// The connection is cut while messages are on their way, and the user writes more than the server
/// takes at once. Each message is written once, and each channel has them in order.
#[test]
fn whatever_is_written_arrives_once() {
    in_database!("duydas_client_writes", |config| {
        let site = Site::new(config);
        let session = site.sign_up(&Shared::default()).expect("a user");
        let database = &mut open(config);
        let ada = account::password_of(database, "ada")
            .expect("read")
            .expect("a user")
            .0;
        let channels = ["bir", "iki"].map(|name| {
            let channel = store::create_channel(database, ada, name).expect("a channel");
            u64::try_from(channel).expect("a number")
        });

        let (session, interrupt) = (Arc::new(Mutex::new(session)), interrupt());
        let outbox = Outbox::default();
        let (tell, updates) = mpsc::channel();
        let (its_session, its_interrupt) = (Arc::clone(&session), interrupt.clone());
        let its_outbox = outbox.clone();
        let client = thread::spawn(move || {
            let mut tell = |update| {
                let _ = tell.send(update);
            };
            let calls = no_calls();
            Gateway::new(None, []).run(&its_session, &its_outbox, &calls, &its_interrupt, &mut tell)
        });
        for number in 0..16 {
            for channel in channels {
                outbox.add(channel, number.to_string()).expect("random");
            }
        }
        let start = Instant::now();
        // The next one is on its way as soon as one is written.
        let mut cut_at = vec![9, 18, 27];
        let (mut is_cut, mut is_online) = (false, false);
        while is_cut || !cut_at.is_empty() || !outbox.messages().is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "it takes for ever"
            );
            if is_online
                && !is_cut
                && cut_at
                    .pop_if(|left| outbox.messages().len() <= *left)
                    .is_some()
            {
                site.between.cut();
                is_cut = true;
            }
            match updates.recv_timeout(Duration::from_millis(5)) {
                Ok(Update::Online { .. }) => is_online = true,
                Ok(Update::Offline { reason, .. }) => {
                    assert_eq!(reason, Reason::Unreachable);
                    (is_online, is_cut) = (false, false);
                }
                Ok(Update::NotSent { code, .. }) => panic!("{code:?}"),
                _ => {}
            }
        }
        let mut session = session.lock().expect("no panic");
        for channel in channels {
            let messages = session.history(channel, None, 100).expect("the history");
            let contents: Vec<_> = messages
                .messages
                .iter()
                .rev()
                .map(|m| m.content.clone())
                .collect();
            let expected: Vec<_> = (0..16).map(|number| number.to_string()).collect();
            assert_eq!(contents, expected);
        }
        drop(session);
        interrupt.stop();
        assert_eq!(client.join().expect("no panic"), End::Stopped);
    });
}

/// A user of the app in a call, on a sound card that is only played.
struct Caller {
    calls: Arc<Calls>,
    states: mpsc::Receiver<State>,
    updates: mpsc::Receiver<Update>,
    /// The loudest that the speakers played, as bits.
    loudest: Arc<AtomicU32>,
    interrupt: Interrupt,
    thread: thread::JoinHandle<End>,
}

/// Calls both every 10 ms until it is dropped. What is said is one short sweep after the other, which
/// is not taken for noise.
struct Card(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);

impl Card {
    fn new(mut hears: Hears, mut plays: Plays, loudest: Arc<AtomicU32>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let its_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let (mut next, mut at) = (Instant::now(), 0u32);
            while !its_stop.load(Ordering::Relaxed) {
                let mut piece = [0.0f32; 480];
                plays(&mut piece);
                let peak = piece.iter().fold(0.0f32, |most, it| most.max(it.abs()));
                if peak > f32::from_bits(loudest.load(Ordering::Relaxed)) {
                    loudest.store(peak.to_bits(), Ordering::Relaxed);
                }
                for sample in &mut piece {
                    let time = (at % 14_400) as f32 / 48_000.0;
                    let sweep = std::f32::consts::TAU * (400.0 + 5_000.0 * time) * time;
                    *sample = if time < 0.15 { 0.3 * sweep.sin() } else { 0.0 };
                    at += 1;
                }
                hears(&piece);
                next += Duration::from_millis(10);
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Self(stop, Some(thread))
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        if let Some(thread) = self.1.take() {
            thread.join().expect("the card");
        }
    }
}

impl Caller {
    fn new(session: Session) -> Self {
        let loudest = Arc::new(AtomicU32::new(0));
        let (tell, states) = mpsc::channel();
        let its_loudest = Arc::clone(&loudest);
        let calls = Calls::on_devices(
            move |_, hears, plays| Ok(Box::new(Card::new(hears, plays, Arc::clone(&its_loudest)))),
            move |news| {
                if let calls::News::State(state) = news {
                    let _ = tell.send(state);
                }
            },
        );
        let calls = Arc::new(calls.expect("a thread"));
        let (tell, updates) = mpsc::channel();
        let interrupt = interrupt();
        let (its_calls, its_interrupt) = (Arc::clone(&calls), interrupt.clone());
        let thread = thread::spawn(move || {
            let (session, outbox) = (Arc::new(Mutex::new(session)), Outbox::default());
            let mut tell = |update| {
                let _ = tell.send(update);
            };
            Gateway::new(None, []).run(&session, &outbox, &its_calls, &its_interrupt, &mut tell)
        });
        Self {
            calls,
            states,
            updates,
            loudest,
            interrupt,
            thread,
        }
    }

    fn state(&self) -> State {
        self.states.recv_timeout(PATIENCE).expect("a state")
    }

    /// Goes on until these are in the call, with whether they are muted.
    fn sees(&self, expected: &[(&str, bool)]) {
        loop {
            let update = self.updates.recv_timeout(PATIENCE);
            if let Update::InCall { members, .. } = update.expect("an update") {
                let members = members.iter().map(|it| (&*it.name, it.muted));
                if members.eq(expected.iter().copied()) {
                    return;
                }
            }
        }
    }

    /// Hears someone from now on.
    fn hears(&self) {
        self.loudest.store(0, Ordering::Relaxed);
        let start = Instant::now();
        while f32::from_bits(self.loudest.load(Ordering::Relaxed)) < 0.05 {
            assert!(start.elapsed() < PATIENCE, "it hears nobody");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(self) {
        self.interrupt.stop();
        assert_eq!(self.thread.join().expect("no panic"), End::Stopped);
    }
}

#[test]
fn people_talk_to_each_other() {
    in_database!("duydas_client_calls", |config| {
        talk(&Site::new(config), config);
    });
}

#[test]
fn people_talk_to_each_other_without_udp() {
    in_database!("duydas_client_tunnel", |config| {
        let (site, _silent) = Site::without_udp(config);
        talk(&site, config);
    });
}

fn talk(site: &Site, config: &Config) {
    let sessions = ["ada", "bora"].map(|name| {
        let session = site.sign_up_with(&Shared::default(), name, None);
        session.expect("a user")
    });
    let database = &mut open(config);
    let [ada_id, bora_id] = ["ada", "bora"].map(|name| {
        let user = account::password_of(database, name).expect("read");
        user.expect("a user").0
    });
    let id = store::create_channel(database, ada_id, "genel").expect("a channel");
    store::add_member(database, id, bora_id).expect("in it");
    let channel_id = u64::try_from(id).expect("a number");
    let [ada, bora] = sessions.map(Caller::new);
    for caller in [&ada, &bora] {
        caller.calls.join(channel_id, voice::Config::default());
        assert_eq!(caller.state(), State::Joining { channel_id });
        assert_eq!(caller.state(), State::In { channel_id });
    }
    ada.hears();
    bora.hears();
    bora.calls.set_muted(true);
    ada.sees(&[("ada", false), ("bora", true)]);
    bora.calls.set_muted(false);
    ada.sees(&[("ada", false), ("bora", false)]);

    // Both come back by themselves.
    site.between.cut();
    for caller in [&ada, &bora] {
        assert_eq!(caller.state(), State::Joining { channel_id });
        assert_eq!(caller.state(), State::In { channel_id });
    }
    ada.hears();
    bora.hears();

    assert!(store::remove_member(database, id, bora_id).expect("out of it"));
    site.running.tell(News::changed(bora_id));
    let why = Some(Why::Refused(ErrorCode::NOT_ALLOWED));
    assert_eq!(bora.state(), State::Out { why });
    ada.sees(&[("ada", false)]);
    ada.calls.leave();
    assert_eq!(ada.state(), State::Out { why: None });
    ada.sees(&[]);
    ada.stop();
    bora.stop();
}

/// The connection is cut again and again while files are uploaded. The message arrives once with all
/// of them, and whoever saves them gets what was sent.
#[test]
fn files_go_with_a_message() {
    in_database!("duydas_client_files", |config| {
        let site = Site::new(config);
        let session = site.sign_up(&Shared::default()).expect("a user");
        let database = &mut open(config);
        let ada = account::password_of(database, "ada")
            .expect("read")
            .expect("a user")
            .0;
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let id = u64::try_from(channel).expect("a number");
        let folder = std::env::temp_dir().join(format!("duydas-e2e-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).expect("a folder");
        let contents = [1_000_000, 300_000, 0].map(|bytes: usize| {
            let all = (0..bytes).map(|at| (at * 7 / 5 + at / 1000) as u8);
            all.collect::<Vec<_>>()
        });
        let files = ["büyük.bin", "日本.png", "boş"].iter().zip(&contents);
        let files = files.map(|(name, content)| {
            let path = folder.join(name);
            std::fs::write(&path, content).expect("written");
            Attached::new(&path).expect("a file")
        });

        let outbox = Outbox::default();
        let new = New {
            channel_id: id,
            files: files.collect(),
            ..New::default()
        };
        let send_id = outbox.send(new).expect("random");
        // As an app has it that ended before it heard anything of its files or its message.
        let unheard = Outbox::new(outbox.messages());
        let session = Arc::new(Mutex::new(session));
        let go = |outbox: &Outbox, most_cuts: u32| {
            let interrupt = interrupt();
            thread::scope(|scope| {
                let gateway = scope.spawn(|| {
                    let mut gateway = Gateway::new(None, []);
                    gateway.run(&session, outbox, &no_calls(), &interrupt, &mut |_| {})
                });
                let uploads = scope.spawn(|| {
                    let mut cuts = 0;
                    let mut there = 0;
                    let is_over = upload(&session, outbox, &interrupt, &mut || {
                        let now = outbox.uploaded_bytes(&send_id);
                        if now > there && cuts < most_cuts {
                            site.between.cut();
                            cuts += 1;
                        }
                        there = now;
                    });
                    (is_over, cuts)
                });
                let start = Instant::now();
                while !outbox.messages().is_empty() {
                    let messages = outbox.messages();
                    assert!(messages.iter().all(|m| m.refused.is_none()), "{messages:?}");
                    assert!(start.elapsed() < common::PATIENCE, "it takes for ever");
                    thread::sleep(Duration::from_millis(5));
                }
                interrupt.stop();
                assert_eq!(gateway.join().expect("no panic"), End::Stopped);
                assert_eq!(uploads.join().expect("no panic"), (false, most_cuts));
            })
        };
        go(&outbox, 3);
        go(&unheard, 0);

        let history = session.lock().expect("no panic").history(id, None, 10);
        let history = history.expect("the history").messages;
        assert_eq!(history.len(), 1);
        let interrupt = Interrupt::new();
        for (file, content) in history[0].files.iter().zip(&contents) {
            let mut there = 0;
            let progress = &mut |bytes| there = bytes;
            let saved = download(&session, &interrupt, file, &folder, progress).expect("saved");
            // The one that was sent has the name already.
            let name = saved.file_name().and_then(|name| name.to_str());
            assert!(name.expect("text").contains(" (1)"), "{name:?}");
            assert!(&std::fs::read(&saved).expect("there") == content);
            assert_eq!(there, content.len() as u64);
        }
        std::fs::remove_dir_all(&folder).expect("removed");
    });
}

/// The app ends while messages are read and written. After the next start, only what came
/// meanwhile is asked for, and what was not sent goes. Signing out leaves nothing behind.
#[test]
fn the_app_goes_on_where_it_was() {
    in_database!("duydas_client_cache", |config| {
        let site = Site::new(config);
        let vault = Shared::default();
        let mut session = site.sign_up(&vault).expect("a user");
        let database = &mut open(config);
        let ada = account::password_of(database, "ada")
            .expect("read")
            .expect("a user")
            .0;
        let channel = store::create_channel(database, ada, "genel").expect("a channel");
        let id = u64::try_from(channel).expect("a number");
        for number in 1..=30 {
            write(&site, database, ada, channel, &number.to_string());
        }
        let folder = std::env::temp_dir().join(format!("duydas-e2e-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);

        let key = session.cache_key().expect("it is kept").clone();
        let mut cache = Cache::open(&folder, &key).expect("a cache");
        cache.set_channels(session.channels().expect("the channels").channels);
        let session = Arc::new(Mutex::new(session));
        run(&session, &mut cache, &Outbox::default(), |cache, update| {
            assert!(!matches!(update, Update::Message { .. }), "{update:?}");
            cache.timeline(id).is_none()
        });
        let timeline = cache.timeline(id).expect("the gateway told");
        assert_eq!(timeline.messages().len(), 0);
        let before = timeline.older().expect("there are some");
        let page = session
            .lock()
            .expect("no panic")
            .history(id, Some(before), 10);
        let page = page.expect("a page");
        assert_eq!(cache.add_older(id, before, &page), Added::All);
        let outbox = Outbox::default();
        outbox.add(id, "32".to_owned()).expect("random");
        cache.keep_unsent(&outbox);
        // The app ends here, before anything is sent.
        drop((cache, session));
        write(&site, database, ada, channel, "31");

        let session = site.resume(&vault);
        assert!(session.cache_key() == Some(&key));
        let mut cache = Cache::open(&folder, &key).expect("a cache");
        cache.sweep().expect("swept");
        assert_eq!(cache.channels()[0].name, "genel");
        let outbox = Outbox::new(cache.unsent().iter().cloned());
        let session = Arc::new(Mutex::new(session));
        run(&session, &mut cache, &outbox, |cache, update| {
            assert!(!matches!(update, Update::Resync { .. }), "{update:?}");
            !cache.unsent().is_empty()
                || cache.timeline(id).expect("it is known").messages().len() < 12
        });
        let messages = cache.timeline(id).expect("it is known").messages();
        let contents: Vec<_> = messages.map(|m| m.content.clone()).collect();
        let expected: Vec<_> = (21..=32).map(|number| number.to_string()).collect();
        assert_eq!(contents, expected);

        let mut session = session.lock().expect("no panic");
        session.sign_out().expect("signed out");
        assert!(session.cache_key().is_none());
        cache.clear().expect("cleared");
        let left = std::fs::read_dir(&folder).expect("there");
        let left: Vec<_> = left.map(|entry| entry.expect("one").file_name()).collect();
        assert_eq!(left, ["lock"]);
        std::fs::remove_dir_all(&folder).expect("removed");
    });
}

/// Is connected as long as `goes_on` says after an update, as the app would be.
fn run(
    session: &Arc<Mutex<Session>>,
    cache: &mut Cache,
    outbox: &Outbox,
    mut goes_on: impl FnMut(&Cache, &Update) -> bool,
) {
    let interrupt = interrupt();
    let mut gateway = Gateway::new(cache.log_id(), cache.positions());
    let end = gateway.run(session, outbox, &no_calls(), &interrupt, &mut |update| {
        cache.apply(&update);
        cache.keep_unsent(outbox);
        if !goes_on(cache, &update) {
            interrupt.stop();
        }
    });
    assert_eq!(end, End::Stopped);
    let positions = |all: &mut dyn Iterator<Item = (u64, u64)>| all.collect::<BTreeMap<_, _>>();
    assert_eq!(
        positions(&mut gateway.positions()),
        positions(&mut cache.positions())
    );
}
