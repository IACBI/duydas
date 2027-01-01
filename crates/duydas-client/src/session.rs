//! A signed-in user: the tokens, and what can be asked with them (ADR 0069).

use std::fmt;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use duydas_core::check_user_name;
use duydas_net::tls::ClientConfig;
use duydas_proto::requests::{Channels, FoundMessages, FoundPlace, Messages, Search, Tokens};
use duydas_proto::v1::ErrorCode;
use duydas_sys::crypto::{fill_random, wipe};

use crate::address::Address;
use crate::cache::Key;
use crate::secret::{Secret, wipe_text};
use crate::server::{Error, Server};
use crate::wire::{ConnectError, Interrupt, LOOK_EVERY};

#[cfg(test)]
mod tests;

/// An access token is not used any more when it has so little time left: the request has to get
/// there too.
const MARGIN: Duration = Duration::from_secs(60);
/// The first line of what is saved.
const VERSION: &str = "duydas 1";

/// Where a session is kept while the app does not run, such as the system's store for secrets.
/// It keeps one thing, up to 2 KiB, and nobody else can read it.
pub trait Vault: Send {
    /// What was saved last. `None` if there is nothing.
    ///
    /// # Errors
    ///
    /// If nobody knows whether there is something.
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError>;

    /// Puts this in the place of what is there. It is there for good when this returns.
    ///
    /// # Errors
    ///
    /// If it could not be saved. What was there before may still be.
    fn save(&mut self, content: &[u8]) -> Result<(), VaultError>;

    /// If the user did not want to open the vault, they may be asked once more: what comes next is
    /// something that they want themselves.
    fn may_ask_again(&mut self) {}

    /// Forgets what is there. It is no error if there is nothing.
    ///
    /// # Errors
    ///
    /// If it may still be there.
    fn clear(&mut self) -> Result<(), VaultError>;
}

/// Why the vault did not do what it was asked for. It has nothing secret in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VaultError {
    /// This system has none, or none that runs now.
    Missing,
    /// It is locked, and the user did not open it.
    Refused,
    /// For another reason, in the system's own words.
    Other(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("there is no store for secrets"),
            Self::Refused => f.write_str("the store for secrets is locked"),
            Self::Other(reason) => write!(f, "the store for secrets: {reason}"),
        }
    }
}

impl std::error::Error for VaultError {}

/// A vault that forgets everything when the app ends, for a system without a store for secrets.
#[derive(Default)]
pub struct Memory(Option<Vec<u8>>);

impl fmt::Debug for Memory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Memory").finish_non_exhaustive()
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

impl Vault for Memory {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(self.0.clone())
    }

    fn save(&mut self, content: &[u8]) -> Result<(), VaultError> {
        self.clear()?;
        self.0 = Some(content.to_vec());
        Ok(())
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        if let Some(mut content) = self.0.take() {
            wipe(&mut content);
        }
        Ok(())
    }
}

/// What is saved of a session.
struct Saved {
    address: Address,
    user: String,
    refresh: Secret,
    /// The number of a refresh whose answer has not come yet.
    attempt: Option<[u8; 16]>,
    /// Opens the [`Cache`](crate::cache::Cache).
    key: Key,
}

impl Saved {
    fn write(&self) -> Secret {
        let mut text = String::with_capacity(2048);
        for line in [
            VERSION,
            &self.address.to_string(),
            &self.user,
            self.refresh.text(),
        ] {
            text.push_str(line);
            text.push('\n');
        }
        let attempt = self.attempt.as_ref().map_or(&[][..], |attempt| attempt);
        for bytes in [attempt, self.key.bytes()] {
            for byte in bytes {
                for digit in [byte >> 4, byte & 15] {
                    text.push(char::from(b"0123456789abcdef"[usize::from(digit)]));
                }
            }
            text.push('\n');
        }
        Secret::new(text)
    }

    /// `None` if this is not what [`write`](Self::write) gives.
    fn read(content: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(content).ok()?;
        let mut lines = text.strip_suffix('\n')?.split('\n');
        if lines.next()? != VERSION {
            return None;
        }
        let address = lines.next()?.parse().ok()?;
        let user = lines.next()?;
        check_user_name(user).ok()?;
        let token = lines.next()?;
        let attempt = lines.next()?;
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let attempt = if attempt.is_empty() {
            None
        } else {
            Some(hexadecimal(attempt)?)
        };
        let key = Key::from_bytes(hexadecimal(lines.next()?)?);
        lines.next().is_none().then(|| Self {
            address,
            user: user.to_owned(),
            refresh: Secret::new(token.to_owned()),
            attempt,
            key,
        })
    }
}

impl Saved {
    fn forget_attempt(&mut self) {
        // In its place, not a copy of it.
        if let Some(attempt) = &mut self.attempt {
            wipe(attempt);
        }
        self.attempt = None;
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.forget_attempt();
    }
}

/// How long an access token is used that holds for so long: up to a minute before its end, or half
/// of the time if that is longer.
fn used_for(holds: Duration) -> Duration {
    holds.saturating_sub(MARGIN).max(holds / 2)
}

fn hexadecimal<const LENGTH: usize>(text: &str) -> Option<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    if pairs.len() != bytes.len() {
        return None;
    }
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        let digit = |digit: u8| char::from(digit).to_digit(16);
        *byte = u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()?;
    }
    Some(bytes)
}

/// A signed-in user on a server.
///
/// It keeps itself alive: when the access token has run out, or the server says that it does not
/// hold, it gets new tokens before it goes on. What it needs for that is in the [`Vault`] before
/// the server is asked, so neither a lost answer nor a crash ends the session.
///
/// Only one may use what is in a vault. If two did, both would refresh with the same token, and
/// the server ends a session for that.
pub struct Session {
    server: Server,
    vault: Box<dyn Vault>,
    saved: Saved,
    access: Option<Token>,
    /// The vault has what is needed to go on.
    kept: bool,
    /// It may have something, whether or not that is still good.
    may_be_kept: bool,
    /// It had this session once, and so it has the key of the cache.
    has_key: bool,
    /// The user signed out here, so nothing of it goes into the vault any more.
    forgotten: bool,
    over: bool,
}

struct Token {
    token: Secret,
    until: Instant,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("server", &self.server)
            .field("user", &self.saved.user)
            .field("kept", &self.kept)
            .field("over", &self.over)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Signs in with a password, and with a code if the server asked for one. `device` is what the
    /// user will know the session by.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `UNAUTHORIZED` if the name or the password is wrong. If they are
    /// right, it can be with `BANNED`, or about the code: `CODE_NEEDED`, `CODE_WRONG` or
    /// `CODES_PAUSED`.
    pub fn sign_in(
        mut server: Server,
        vault: Box<dyn Vault>,
        name: &str,
        password: &Secret,
        code: Option<&Secret>,
        device: &str,
    ) -> Result<Self, Error> {
        let asked = Instant::now();
        let key = Key::random().map_err(Error::Random)?;
        let tokens = server.sign_in(name, password, code, device)?;
        Ok(Self::begin(server, vault, name, key, tokens, asked))
    }

    /// Makes a user and signs in. With the code of an invite, the user is in its channels.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NAME_TAKEN`, with `NOT_ALLOWED` if the server does not let people
    /// sign up without an invite, or with `INVITE_NOT_VALID`. After [`Error::NoAnswer`] the user
    /// may be there: signing in tells.
    pub fn sign_up(
        mut server: Server,
        vault: Box<dyn Vault>,
        name: &str,
        password: &Secret,
        invite: Option<&Secret>,
        device: &str,
    ) -> Result<Self, Error> {
        let asked = Instant::now();
        let key = Key::random().map_err(Error::Random)?;
        let tokens = server.sign_up(name, password, invite, device)?;
        Ok(Self::begin(server, vault, name, key, tokens, asked))
    }

    fn begin(
        server: Server,
        vault: Box<dyn Vault>,
        name: &str,
        key: Key,
        tokens: Tokens,
        asked: Instant,
    ) -> Self {
        let mut session = Self {
            saved: Saved {
                address: server.address().clone(),
                user: name.to_owned(),
                refresh: Secret::default(),
                attempt: None,
                key,
            },
            server,
            vault,
            access: None,
            kept: false,
            may_be_kept: false,
            has_key: false,
            forgotten: false,
            over: false,
        };
        session.take(tokens, asked);
        if !session.kept {
            // Or the next start would go on with whoever was signed in before.
            let _ = session.vault.clear();
        }
        session
    }

    /// Goes on with what the vault has, without asking the server yet. `None` if there is nothing
    /// that this version can read.
    ///
    /// # Errors
    ///
    /// If the vault cannot be read. The session may still be there, such as when the user has not
    /// unlocked the store yet.
    pub fn resume(
        mut vault: Box<dyn Vault>,
        trust: Arc<ClientConfig>,
        interrupt: Interrupt,
    ) -> Result<Option<Self>, VaultError> {
        let Some(mut content) = vault.load()? else {
            return Ok(None);
        };
        let saved = Saved::read(&content);
        wipe(&mut content);
        Ok(saved.map(|saved| Self {
            server: Server::new(saved.address.clone(), trust, interrupt),
            vault,
            saved,
            access: None,
            kept: true,
            may_be_kept: true,
            has_key: true,
            forgotten: false,
            over: false,
        }))
    }

    /// The name that the user signed in with.
    #[must_use]
    pub fn user(&self) -> &str {
        &self.saved.user
    }

    /// Where the server is.
    #[must_use]
    pub fn address(&self) -> &Address {
        self.server.address()
    }

    /// Whether the vault has the session. If not, the user has to sign in again after the app
    /// ended.
    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.kept
    }

    /// Opens the session's [`Cache`](crate::cache::Cache). `None` if the vault never had the
    /// session, as nobody could open the cache after the app ended, or if the session is over. It
    /// stays if only the last change could not be saved.
    #[must_use]
    pub fn cache_key(&self) -> Option<&Key> {
        (self.has_key && !self.is_over()).then_some(&self.saved.key)
    }

    /// Whether the session is over, so that the user has to sign in again. If the vault could not
    /// be cleared then, [`sign_out`](Self::sign_out) tries once more and tells.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.over || self.forgotten
    }

    /// From now on, this ends what the session waits for, and no other does.
    pub fn use_interrupt(&mut self, interrupt: &Interrupt) {
        self.server = self.server.another(interrupt);
    }

    /// The channels the user is in, by their number.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn channels(&mut self) -> Result<Channels, Error> {
        self.with_token(Server::channels)
    }

    /// The last messages of a channel before that sequence, or its last ones, the newest first.
    /// There are at most [`LONGEST_PAGE`](crate::server::LONGEST_PAGE), and fewer if they are long.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn history(
        &mut self,
        channel: u64,
        before: Option<u64>,
        limit: u32,
    ) -> Result<Messages, Error> {
        self.with_token(|server, token| server.history(token, channel, before, limit))
    }

    /// Messages that have all words of `text`, the newest first, in one channel or in all that the
    /// user is in. `before` is where the page before this one says that it goes on.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn search(
        &mut self,
        text: &str,
        channel: Option<u64>,
        before: Option<FoundPlace>,
    ) -> Result<FoundMessages, Error> {
        let mut search = Search {
            text: text.to_owned(),
            channel_id: channel.unwrap_or_default(),
            before,
        };
        let found = self.with_token(|server, token| server.search(token, &search));
        wipe_text(&mut search.text);
        found
    }

    /// Changes the password. All other sessions of the user end, and this one goes on.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NOT_ALLOWED` if the old password is wrong, or about the code as in
    /// [`Self::sign_in`]. After
    /// [`Error::NoAnswer`] it may have been changed. Then the session is over at the next request,
    /// and the user signs in with the new one.
    pub fn change_password(
        &mut self,
        old: &Secret,
        new: &Secret,
        code: Option<&Secret>,
        device: &str,
    ) -> Result<(), Error> {
        let asked = Instant::now();
        let tokens =
            self.with_token(|server, token| server.change_password(token, old, new, code, device))?;
        self.take(tokens, asked);
        Ok(())
    }

    /// Signs out. Whatever the server says, the session is forgotten here, and is
    /// [over](Self::is_over).
    ///
    /// # Errors
    ///
    /// [`Error::Vault`] if what is in the vault could not be cleared. The others mean that the
    /// server does not know, such as because it could not be reached. The session ends there by
    /// itself when its time is over.
    pub fn sign_out(&mut self) -> Result<(), Error> {
        let forgotten = self.forget();
        let told = self.tell_server();
        forgotten.map_err(Error::Vault)?;
        told
    }

    /// The first half of [`sign_out`](Self::sign_out), which needs no network: this device forgets
    /// the session. It comes before the server is told, as the app may end while that waits, and
    /// the next start must not go on with the session then.
    ///
    /// # Errors
    ///
    /// If it may still be in the vault.
    pub fn forget(&mut self) -> Result<(), VaultError> {
        self.forgotten = true;
        self.kept = false;
        self.saved.key = Key::from_bytes([0; Key::LENGTH]);
        self.vault.may_ask_again();
        self.clear()
    }

    /// The second half, after [`forget`](Self::forget). It does not touch the vault, which may
    /// have another session by then.
    ///
    /// # Errors
    ///
    /// The server does not know, as with [`sign_out`](Self::sign_out).
    pub fn tell_server(&mut self) -> Result<(), Error> {
        let told = self.with_token(Server::sign_out);
        let _ = self.end();
        match told {
            // It was over already.
            Err(Error::SignedOut) => Ok(()),
            told => told,
        }
    }

    /// Asks something with an access token that holds.
    pub(crate) fn with_token<T>(
        &mut self,
        mut ask: impl FnMut(&mut Server, &Secret) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // After a refresh whose answer had been lost, the first token may be too old already. So
        // there are two refreshes.
        let mut refreshes = 0;
        loop {
            if !self.has_access(Instant::now()) {
                refreshes += 1;
            }
            let token = self.access_token()?;
            match ask(&mut self.server, &token) {
                Err(Error::Refused {
                    code: ErrorCode::UNAUTHORIZED,
                    ..
                }) if refreshes < 2 => self.access = None,
                answer => return answer,
            }
        }
    }

    fn has_access(&self, now: Instant) -> bool {
        self.access
            .as_ref()
            .is_some_and(|access| access.until > now)
    }

    /// The server, for a connection beside the session's own.
    pub(crate) fn server(&self, interrupt: &Interrupt) -> Server {
        self.server.another(interrupt)
    }

    /// The server, for a connection beside the session's own that carries files.
    fn server_for_files(&self, interrupt: &Interrupt) -> Server {
        self.server.for_files(interrupt)
    }

    /// An access token as [`access_token`](Self::access_token) gives it, and how long it is used.
    pub(crate) fn access(&mut self) -> Result<(Secret, Instant), Error> {
        // Whoever waited for the session while the user signed out gets none.
        if self.is_over() {
            return Err(Error::SignedOut);
        }
        let token = self.access_token()?;
        let until = self.access.as_ref().map(|access| access.until);
        Ok((token, until.unwrap_or_else(Instant::now)))
    }

    /// The server says that this token does not hold. It is not used again.
    pub(crate) fn refused(&mut self, token: &Secret) {
        if self
            .access
            .as_ref()
            .is_some_and(|access| access.token == *token)
        {
            self.access = None;
        }
    }

    /// An access token, a new one if the last has less than a minute left. It may have run out
    /// already if it comes from a refresh that had to be repeated.
    ///
    /// # Errors
    ///
    /// If a new one is needed and the server gives none. [`Error::SignedOut`] if it says that the
    /// session is over.
    pub fn access_token(&mut self) -> Result<Secret, Error> {
        let now = Instant::now();
        match &self.access {
            Some(access) if access.until > now => Ok(access.token.clone()),
            _ => self.refresh(),
        }
    }

    fn refresh(&mut self) -> Result<Secret, Error> {
        if self.over {
            return Err(Error::SignedOut);
        }
        let attempt = match self.saved.attempt {
            // An answer was lost: the same number gets the same tokens.
            Some(attempt) => attempt,
            None => {
                let mut attempt = [0; 16];
                fill_random(&mut attempt).map_err(Error::Random)?;
                self.saved.attempt = Some(attempt);
                attempt
            }
        };
        // If this fails, the app goes on, and only a crash before the next refresh signs out.
        self.save();
        let asked = Instant::now();
        match self.server.refresh(&self.saved.refresh, &attempt) {
            Ok(tokens) => {
                let access = Secret::new(tokens.access_token.clone());
                self.take(tokens, asked);
                Ok(access)
            }
            Err(Error::Refused {
                code: ErrorCode::UNAUTHORIZED,
                ..
            }) => {
                // If this fails, what stays in the vault opens no session any more. At the next
                // start the server says that again.
                let _ = self.end();
                Err(Error::SignedOut)
            }
            Err(error) => Err(error),
        }
    }

    /// Goes on with these tokens, which were asked for at that time.
    fn take(&mut self, tokens: Tokens, asked: Instant) {
        let Tokens {
            access_token,
            refresh_token,
            access_for_ms,
        } = tokens;
        let used = used_for(Duration::from_millis(access_for_ms.into()));
        self.access = asked.checked_add(used).map(|until| Token {
            token: Secret::new(access_token),
            until,
        });
        self.saved.refresh = Secret::new(refresh_token);
        self.saved.forget_attempt();
        self.save();
    }

    fn save(&mut self) {
        if self.forgotten {
            return;
        }
        let content = self.saved.write();
        let saved = self.vault.save(content.text().as_bytes());
        self.kept = saved.is_ok();
        self.has_key |= self.kept;
        // Without a store, nothing was saved either.
        self.may_be_kept |= saved != Err(VaultError::Missing);
    }

    fn end(&mut self) -> Result<(), VaultError> {
        self.over = true;
        self.access = None;
        self.saved.refresh = Secret::default();
        self.saved.forget_attempt();
        self.saved.key = Key::from_bytes([0; Key::LENGTH]);
        self.kept = false;
        if self.forgotten { Ok(()) } else { self.clear() }
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        match self.vault.clear() {
            Err(VaultError::Missing) if !self.may_be_kept => Ok(()),
            cleared => cleared,
        }
    }
}

/// Something that asks the server for files over a connection of its own. What the session itself is
/// asked for meanwhile does not wait for them, only for a new token now and then.
pub(crate) struct Beside<'a> {
    session: &'a Arc<Mutex<Session>>,
    interrupt: &'a Interrupt,
    open: Option<Access>,
    /// The server refused this one, and the session does not know yet.
    refused: Option<Secret>,
}

impl<'a> Beside<'a> {
    pub(crate) fn new(session: &'a Arc<Mutex<Session>>, interrupt: &'a Interrupt) -> Self {
        Self {
            session,
            interrupt,
            open: None,
            refused: None,
        }
    }

    /// Asks with an access token that holds.
    pub(crate) fn ask<T>(
        &mut self,
        mut ask: impl FnMut(&mut Server, &Secret) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut refusals = 0;
        loop {
            let open = match self.open.take() {
                Some(open) if open.until > Instant::now() => open,
                before => {
                    let access = self.access()?;
                    // The connection stays, if there is one.
                    let server = before.map_or(access.server, |before| before.server);
                    Access { server, ..access }
                }
            };
            let Access {
                server,
                token,
                until,
            } = self.open.insert(open);
            match ask(server, token) {
                Err(Error::Refused {
                    code: ErrorCode::UNAUTHORIZED,
                    retry_after,
                }) => {
                    self.refused = Some(token.clone());
                    *until = Instant::now();
                    // As with the session itself, the second may be too old already.
                    refusals += 1;
                    if refusals > 2 {
                        let code = ErrorCode::UNAUTHORIZED;
                        return Err(Error::Refused { code, retry_after });
                    }
                }
                answer => return answer,
            }
        }
    }

    /// Gets a token from the session. A stop does not wait for it.
    fn access(&mut self) -> Result<Access, Error> {
        let (refused, server) = (self.refused.take(), Session::server_for_files);
        let coming = ask_for_access(self.session, self.interrupt, refused, server, || ());
        loop {
            if self.interrupt.is_stopped() {
                return Err(Error::Connect(ConnectError::Stopped));
            }
            match coming.recv_timeout(LOOK_EVERY) {
                Ok(access) => return access,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Error::NoAnswer),
            }
        }
    }
}

/// What a connection beside the session's own needs.
pub(crate) struct Access {
    pub(crate) server: Server,
    pub(crate) token: Secret,
    pub(crate) until: Instant,
}

/// Asks the session for a token on a thread of its own: somebody else may have the session, and a new
/// token takes a request. First the session hears which one the server `refused`. `then` is called once
/// the answer is there. None comes after a stop.
pub(crate) fn ask_for_access(
    session: &Arc<Mutex<Session>>,
    interrupt: &Interrupt,
    refused: Option<Secret>,
    server: fn(&Session, &Interrupt) -> Server,
    then: impl FnOnce() + Send + 'static,
) -> Receiver<Result<Access, Error>> {
    let (give, coming) = mpsc::channel();
    let (session, interrupt) = (Arc::clone(session), interrupt.clone());
    let ask = move || {
        let mut session = lock(&session);
        if interrupt.is_stopped() {
            return;
        }
        if let Some(refused) = refused {
            session.refused(&refused);
        }
        let access = session.access().map(|(token, until)| Access {
            server: server(&session, &interrupt),
            token,
            until,
        });
        drop(session);
        // Nobody may be there any more, and the session has it all the same.
        let _ = give.send(access);
        then();
    };
    // Without a thread, the sender is gone, which counts like an answer that did not come.
    let _ = thread::Builder::new().name("token".to_owned()).spawn(ask);
    coming
}

pub(crate) fn lock(session: &Mutex<Session>) -> MutexGuard<'_, Session> {
    // A session saves before it asks, so whoever panicked with it left nothing half done.
    session.lock().unwrap_or_else(PoisonError::into_inner)
}
