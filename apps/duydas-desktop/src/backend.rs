//! What waits for the network, the disk or the system's store for secrets: the session, on a
//! thread of its own. The interface sends [`Command`]s and gets [`Event`]s.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use duydas_client::address::Address;
use duydas_client::cache::{self, OnlyApp};
use duydas_client::keychain::Keychain;
use duydas_client::secret::Secret;
use duydas_client::server::{Error, Server};
use duydas_client::session::{Memory, Session, Vault, VaultError};
use duydas_client::{ConnectError, Interrupt};
use duydas_net::tls::{ClientConfig, Failure};
use duydas_proto::v1::ErrorCode;

/// Set to anything, the app keeps nothing on this device: the session ends with it, and it runs
/// beside others.
const TEMPORARY: &str = "DUYDAS_TEMPORARY";

#[derive(Debug)]
pub(crate) enum Command {
    /// Goes on with the session of the last start, if there is one.
    Resume,
    SignIn(Box<SignIn>),
    SignOut,
    /// Tries once more to take what is left of a session out of the system's store.
    Forget,
}

#[derive(Debug)]
pub(crate) struct SignIn {
    pub(crate) address: Address,
    pub(crate) name: String,
    pub(crate) password: Secret,
    /// Makes the account first.
    pub(crate) is_new: bool,
    /// Ends the wait for the server.
    pub(crate) interrupt: Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// Another app of the same user runs. This one does nothing.
    RunsAlready,
    SignedIn(Account),
    /// Nobody is signed in, and why, if someone was or wanted to be.
    SignedOut(Option<Problem>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) name: String,
    pub(crate) server: String,
    /// It is where [`Keeping`] says. If not, the next start does not go on with it.
    pub(crate) is_kept: bool,
}

/// Why it did not work, as far as the user can do something about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    /// The name or the password is wrong.
    Unauthorized,
    NameTaken,
    /// The server does not let people sign up by themselves.
    SignUpClosed,
    /// Too many attempts. The seconds to wait, if the server said so.
    TooMany(Option<u64>),
    AppTooOld,
    ServerTooOld,
    /// The server failed, or gave an answer that makes no sense here.
    ServerFailed,
    /// Something else is at this address.
    NotDuydas,
    /// There is no connection, so nothing was sent.
    Unreachable,
    /// The server could not show that it is the one with this name. Nothing was sent.
    NotTrusted,
    /// The connection broke before the server answered.
    NoAnswer,
    /// Nobody knows whether the server made the account.
    MayHaveAccount,
    /// The session of the last start could not be read. It may be there still.
    StoreClosed,
    /// The user signed out, but the session may still be in the system's store.
    NotForgotten,
    /// This system does not do what the app needs.
    System,
}

impl From<&Error> for Problem {
    fn from(error: &Error) -> Self {
        match error {
            Error::Connect(ConnectError::Tls(
                Failure::Untrusted
                | Failure::WrongName
                | Failure::Expired
                | Failure::NotYetValid
                | Failure::Revoked
                | Failure::Unfit,
            )) => Self::NotTrusted,
            Error::Connect(ConnectError::Crypto(_)) | Error::Random(_) => Self::System,
            Error::Connect(_) => Self::Unreachable,
            Error::NoAnswer => Self::NoAnswer,
            Error::NotDuydas(_) => Self::NotDuydas,
            Error::Refused { code, retry_after } => match *code {
                ErrorCode::UNAUTHORIZED => Self::Unauthorized,
                ErrorCode::NAME_TAKEN => Self::NameTaken,
                ErrorCode::NOT_ALLOWED => Self::SignUpClosed,
                ErrorCode::RATE_LIMITED => {
                    // A part of a second is one more to wait.
                    let seconds =
                        |wait: Duration| wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
                    Self::TooMany(retry_after.map(seconds))
                }
                ErrorCode::CLIENT_TOO_OLD => Self::AppTooOld,
                ErrorCode::SERVER_TOO_OLD => Self::ServerTooOld,
                _ => Self::ServerFailed,
            },
            _ => Self::ServerFailed,
        }
    }
}

/// Where the session is kept between two starts.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Keeping {
    InTheSystem,
    /// Nowhere.
    Nothing,
}

impl Keeping {
    pub(crate) fn from_env() -> Self {
        if std::env::var_os(TEMPORARY).is_some() {
            Self::Nothing
        } else {
            Self::InTheSystem
        }
    }

    fn vault(self) -> Box<dyn Vault> {
        match self {
            Self::InTheSystem => Box::<Keychain>::default(),
            Self::Nothing => Box::<Memory>::default(),
        }
    }
}

/// Starts the thread. It ends when the sender is gone.
pub(crate) fn start(
    keeping: Keeping,
    tell: impl Fn(Event) + Send + 'static,
) -> io::Result<Sender<Command>> {
    let folder = match keeping {
        Keeping::InTheSystem => cache::folder(),
        Keeping::Nothing => None,
    };
    start_in(folder, keeping, tell)
}

fn start_in(
    folder: Option<PathBuf>,
    keeping: Keeping,
    tell: impl Fn(Event) + Send + 'static,
) -> io::Result<Sender<Command>> {
    let (sender, commands) = mpsc::channel();
    std::thread::Builder::new()
        .name("session".to_owned())
        .spawn(move || run(folder.as_deref(), keeping, &commands, &tell))?;
    Ok(sender)
}

fn run(
    folder: Option<&Path>,
    keeping: Keeping,
    commands: &Receiver<Command>,
    tell: &impl Fn(Event),
) {
    let _only = match folder.map(OnlyApp::new) {
        Some(Err(cache::Error::InUse)) => return tell(Event::RunsAlready),
        Some(Ok(only)) => Some(only),
        // A folder that cannot be written to does not keep anybody from signing in.
        Some(Err(_)) | None => None,
    };
    let mut session = None;
    for command in commands {
        tell(match command {
            Command::Resume => match resume(keeping) {
                Ok(resumed) => {
                    session = resumed;
                    session.as_ref().map_or(Event::SignedOut(None), signed_in)
                }
                Err(problem) => Event::SignedOut(Some(problem)),
            },
            Command::SignIn(wanted) => match sign_in(keeping, *wanted) {
                Ok(new) => signed_in(session.insert(new)),
                Err(problem) => Event::SignedOut(problem),
            },
            Command::SignOut => Event::SignedOut(session.take().and_then(sign_out)),
            Command::Forget => {
                let is_left = keeping.vault().clear().is_err();
                Event::SignedOut(is_left.then_some(Problem::NotForgotten))
            }
        });
    }
}

fn signed_in(session: &Session) -> Event {
    let address = session.address();
    Event::SignedIn(Account {
        name: session.user().to_owned(),
        server: address.to_string(),
        is_kept: session.is_kept(),
    })
}

fn trust() -> Result<Arc<ClientConfig>, Problem> {
    let system = ClientConfig::system().map_err(|_| Problem::System)?;
    Ok(Arc::new(system))
}

fn resume(keeping: Keeping) -> Result<Option<Session>, Problem> {
    match Session::resume(keeping.vault(), trust()?, Interrupt::new()) {
        Ok(session) => Ok(session),
        Err(VaultError::Missing) => Ok(None),
        Err(_) => Err(Problem::StoreClosed),
    }
}

/// If there is no problem, the user did not want to wait any longer.
fn sign_in(keeping: Keeping, wanted: SignIn) -> Result<Session, Option<Problem>> {
    let SignIn {
        address,
        name,
        password,
        is_new,
        interrupt,
    } = wanted;
    let server = Server::new(address, trust()?, interrupt.clone());
    let ask = if is_new {
        Session::sign_up
    } else {
        Session::sign_in
    };
    match ask(server, keeping.vault(), &name, &password, device()) {
        Ok(mut session) => {
            // What ends this wait must not end what the session asks later, such as to sign out.
            session.use_interrupt(&Interrupt::new());
            if interrupt.is_stopped() {
                Err(sign_out(session).or(is_new.then_some(Problem::MayHaveAccount)))
            } else {
                Ok(session)
            }
        }
        Err(
            Error::NoAnswer
            | Error::Refused {
                code: ErrorCode::INTERNAL,
                ..
            },
        ) if is_new => Err(Some(Problem::MayHaveAccount)),
        Err(_) if interrupt.is_stopped() => Err(None),
        Err(error) => Err(Some(Problem::from(&error))),
    }
}

/// The session is gone from here when this returns, whether or not the app ends then. The server
/// is told meanwhile, as that may take long. If it cannot be told, the session ends there by
/// itself, and nobody has its tokens any more.
fn sign_out(mut session: Session) -> Option<Problem> {
    let is_left = session.forget().is_err();
    let _ = std::thread::Builder::new()
        .name("sign-out".to_owned())
        .spawn(move || session.tell_server());
    is_left.then_some(Problem::NotForgotten)
}

/// What the user will know the session by. The computer's own name could tell more than they want
/// the server to know.
fn device() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use duydas_proto::Message;
    use duydas_proto::requests::Tokens;
    use duydas_proto::v1;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(30);

    /// The thread, and what it tells.
    fn backend() -> (Sender<Command>, Receiver<Event>) {
        let (tell, events) = mpsc::channel();
        let commands = start(Keeping::Nothing, move |event| {
            let _ = tell.send(event);
        });
        (commands.expect("a thread"), events)
    }

    /// A server that gives this answer to each request, or none, and closes the connection.
    /// Gives its address, and a word for each request that came.
    fn server(answer: Option<Vec<u8>>) -> (Address, Receiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let (came, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for mut stream in listener.incoming().map_while(Result::ok) {
                let mut some = [0; 4096];
                if stream.read(&mut some).unwrap_or(0) == 0 {
                    continue;
                }
                let _ = came.send(());
                match &answer {
                    Some(answer) => drop(stream.write_all(answer)),
                    None => open.push(stream),
                }
            }
        });
        (address.parse().expect("an address"), asked)
    }

    fn answer(status: u16, body: &impl Message) -> Option<Vec<u8>> {
        let body = body.encode();
        let head = format!(
            "HTTP/1.1 {status} x\r\nContent-Type: application/x-protobuf\r\n\
             Connection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        Some([head.as_bytes(), &body].concat())
    }

    fn sign_in(address: Address) -> (Command, Interrupt) {
        ask(address, false)
    }

    fn ask(address: Address, is_new: bool) -> (Command, Interrupt) {
        let interrupt = Interrupt::new();
        let wanted = SignIn {
            address,
            name: "ada".to_owned(),
            password: Secret::new("correct horse battery".to_owned()),
            is_new,
            interrupt: interrupt.clone(),
        };
        (Command::SignIn(Box::new(wanted)), interrupt)
    }

    #[test]
    fn someone_signs_in_and_out() {
        let tokens = Tokens {
            access_token: "duydas_a_1".to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 900_000,
        };
        let (address, asked) = server(answer(200, &tokens));
        let (commands, events) = backend();
        commands.send(Command::Resume).expect("it runs");
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        commands.send(sign_in(address.clone()).0).expect("it runs");
        let account = Account {
            name: "ada".to_owned(),
            server: address.to_string(),
            is_kept: true,
        };
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedIn(account)));
        asked.recv_timeout(PATIENCE).expect("asked for a session");
        // The server's odd answer does not keep anybody signed in.
        commands.send(Command::SignOut).expect("it runs");
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        asked.recv_timeout(PATIENCE).expect("told that it is over");
    }

    #[test]
    fn why_nobody_is_signed_in_is_told() {
        let refusal = |code, retry_after_ms| v1::Error {
            code,
            retry_after_ms,
            ..v1::Error::default()
        };
        let closed = TcpListener::bind("127.0.0.1:0").expect("a port");
        let nobody = format!("http://{}", closed.local_addr().expect("its address"));
        drop(closed);
        let unauthorized = answer(401, &refusal(ErrorCode::UNAUTHORIZED, None));
        let too_many = answer(429, &refusal(ErrorCode::RATE_LIMITED, Some(1500)));
        let page = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nhi";
        let (commands, events) = backend();
        for (address, problem) in [
            (nobody.parse().expect("an address"), Problem::Unreachable),
            (server(unauthorized).0, Problem::Unauthorized),
            (server(too_many).0, Problem::TooMany(Some(2))),
            (server(Some(page.to_vec())).0, Problem::NotDuydas),
        ] {
            commands.send(sign_in(address).0).expect("it runs");
            let told = events.recv_timeout(PATIENCE);
            assert_eq!(told, Ok(Event::SignedOut(Some(problem))));
        }
    }

    #[test]
    fn a_wait_that_the_user_ends_is_no_problem_but_may_leave_an_account() {
        for (is_new, problem) in [(false, None), (true, Some(Problem::MayHaveAccount))] {
            let (address, asked) = server(None);
            let (commands, events) = backend();
            let (command, interrupt) = ask(address, is_new);
            commands.send(command).expect("it runs");
            asked.recv_timeout(PATIENCE).expect("asked");
            interrupt.stop();
            let told = events.recv_timeout(PATIENCE);
            assert_eq!(told, Ok(Event::SignedOut(problem)));
        }
    }

    #[test]
    fn nobody_says_that_there_is_no_account_if_there_may_be_one() {
        let failed = v1::Error {
            code: ErrorCode::INTERNAL,
            ..v1::Error::default()
        };
        for answer in [answer(500, &failed), Some(Vec::new())] {
            for (is_new, problem) in [(true, Problem::MayHaveAccount), (false, Problem::NoAnswer)] {
                let problem = match (&answer, is_new) {
                    (Some(answer), false) if !answer.is_empty() => Problem::ServerFailed,
                    _ => problem,
                };
                let (commands, events) = backend();
                let command = ask(server(answer.clone()).0, is_new).0;
                commands.send(command).expect("it runs");
                let told = events.recv_timeout(PATIENCE);
                assert_eq!(told, Ok(Event::SignedOut(Some(problem))));
            }
        }
    }

    #[test]
    fn signing_out_does_not_wait_for_the_server() {
        let tokens = Tokens {
            access_token: "duydas_a_1".to_owned(),
            refresh_token: "duydas_r_1".to_owned(),
            access_for_ms: 900_000,
        };
        let session = answer(200, &tokens).expect("an answer");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let (came, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for (n, stream) in listener.incoming().map_while(Result::ok).enumerate() {
                let mut stream = stream;
                let mut some = [0; 4096];
                let read = stream.read(&mut some).unwrap_or(0);
                let _ = came.send(some[..read].starts_with(b"DELETE"));
                if n == 0 {
                    let _ = stream.write_all(&session);
                } else {
                    open.push(stream);
                }
            }
        });
        let (commands, events) = backend();
        let (command, interrupt) = sign_in(address.parse().expect("an address"));
        commands.send(command).expect("it runs");
        let told = events.recv_timeout(PATIENCE);
        assert!(matches!(told, Ok(Event::SignedIn(_))), "{told:?}");
        // Too late to end the wait, which must not keep the server from being told.
        interrupt.stop();
        commands.send(Command::SignOut).expect("it runs");
        // Well before the client gives up on a server, which it does after 30 seconds.
        let told = events.recv_timeout(Duration::from_secs(10));
        assert_eq!(told, Ok(Event::SignedOut(None)));
        assert_eq!(asked.recv_timeout(PATIENCE), Ok(false));
        assert_eq!(asked.recv_timeout(PATIENCE), Ok(true));
    }

    #[test]
    fn a_second_app_does_nothing_and_the_first_keeps_others_out() {
        let name = format!("duydas-app-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let begin = || {
            let (tell, events) = mpsc::channel();
            let commands = start_in(Some(folder.clone()), Keeping::Nothing, move |event| {
                let _ = tell.send(event);
            });
            let commands = commands.expect("a thread");
            // The thread may be over already.
            let _ = commands.send(Command::Resume);
            (commands, events)
        };
        let (first, events) = begin();
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        let (_second, others) = begin();
        assert_eq!(others.recv_timeout(PATIENCE), Ok(Event::RunsAlready));
        assert!(others.recv_timeout(PATIENCE).is_err(), "its thread is over");
        drop(first);
        assert!(events.recv_timeout(PATIENCE).is_err(), "its thread is over");
        let (_third, events) = begin();
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
        drop(_third);
        let _ = events.recv_timeout(PATIENCE);
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
