//! The client's SDK against the server over real sockets with TLS, and a real PostgreSQL
//! (ADR 0073), as in `store.rs`.

mod common;

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::wire::Running;
use common::{in_database, open, waiting};
use duydas_client::secret::Secret;
use duydas_client::server::{Error, Server};
use duydas_client::session::{Session, Vault, VaultError};
use duydas_client::{ConnectError, Interrupt};
use duydas_net::tls::{ClientConfig, ServerConfig};
use duydas_postgres::{Config, Isolation};
use duydas_proto::v1::ErrorCode;
use duydas_server::serve::Rules;
use duydas_server::{account, store};
use duydas_sys::crypto::issue::{Request, issue};

const RULES: Rules = Rules {
    sign_up: true,
    behind_proxy: false,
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

struct Site {
    running: Running,
    trust: Arc<ClientConfig>,
}

impl Site {
    fn new(config: &Config) -> Self {
        let own = issue(&Request::default(), None).expect("a certificate");
        let tls = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let trust = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
        Self {
            running: Running::with(config, Some(Arc::new(tls.expect("they fit"))), RULES),
            trust: Arc::new(trust),
        }
    }

    fn server(&self, interrupt: &Interrupt) -> Server {
        let address = format!("localhost:{}", self.running.address.port());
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
            "Dizüstü",
        )
    }

    fn sign_up(&self, vault: &Shared) -> Result<Session, Error> {
        let vault = Box::new(vault.clone());
        let password = Secret::new(FIRST.to_owned());
        Session::sign_up(
            self.server(&interrupt()),
            vault,
            "ada",
            &password,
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

fn interrupt() -> Interrupt {
    Interrupt::new().expect("a poller")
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
        let wrong = desk_session.change_password(&second, &second, "Masaüstü");
        let wrong = wrong.expect_err("the old one is wrong");
        assert_eq!(refused(&wrong), Some(ErrorCode::NOT_ALLOWED));
        desk_session
            .change_password(&first, &second, "Masaüstü")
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
            Session::sign_in(server, vault, "ada", &password, "Dizüstü").map(drop)
        });
        let locked = "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'
             AND datname = current_database()";
        waiting(config, locked);
        let start = Instant::now();
        stop.stop();
        let stopped = client.join().expect("no panic");
        assert!(
            matches!(stopped, Err(Error::Connect(ConnectError::Stopped))),
            "{stopped:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        held.rollback().expect("the end");
    });
}
