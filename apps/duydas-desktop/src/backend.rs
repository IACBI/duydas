//! What waits for the network, the disk or the system's store for secrets: the session, on a
//! thread of its own. The interface sends [`Command`]s and gets [`Event`]s.

use std::io;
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
    /// The connection broke, and nobody knows whether the server did it.
    NoAnswer,
    /// The session of the last start could not be read. It may be there still.
    StoreClosed,
    /// The session is over here, but it may still be in the system's store.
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
    let (sender, commands) = mpsc::channel();
    std::thread::Builder::new()
        .name("session".to_owned())
        .spawn(move || run(keeping, &commands, &tell))?;
    Ok(sender)
}

fn run(keeping: Keeping, commands: &Receiver<Command>, tell: &impl Fn(Event)) {
    let folder = match keeping {
        Keeping::InTheSystem => cache::folder(),
        Keeping::Nothing => None,
    };
    let _only = match folder.as_deref().map(OnlyApp::new) {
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
            Command::SignOut => {
                // Whether the server knows is not the user's concern: it is over here.
                let ended = session.take().map(|mut session| session.sign_out());
                let is_left = matches!(ended, Some(Err(Error::Vault(_))));
                Event::SignedOut(is_left.then_some(Problem::NotForgotten))
            }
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
    ask(server, keeping.vault(), &name, &password, device())
        .map_err(|error| (!interrupt.is_stopped()).then(|| Problem::from(&error)))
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
        let interrupt = Interrupt::new();
        let wanted = SignIn {
            address,
            name: "ada".to_owned(),
            password: Secret::new("correct horse battery".to_owned()),
            is_new: false,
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
    fn a_wait_that_the_user_ends_is_no_problem() {
        let (address, asked) = server(None);
        let (commands, events) = backend();
        let (command, interrupt) = sign_in(address);
        commands.send(command).expect("it runs");
        asked.recv_timeout(PATIENCE).expect("asked");
        interrupt.stop();
        assert_eq!(events.recv_timeout(PATIENCE), Ok(Event::SignedOut(None)));
    }
}
