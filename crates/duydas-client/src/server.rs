//! What can be asked of a server over HTTPS (ADR 0071).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_core::{PIECE_BYTES, pieces};
use duydas_net::http::client::{self, Ask, Client, Event};
use duydas_net::http::{Misuse, Status};
use duydas_net::tls::ClientConfig;
use duydas_net::websocket::Offer;
use duydas_proto::Message;
use duydas_proto::requests::{
    ChangePassword, Channel, Channels, FoundMessage, FoundMessages, FoundPlace, HistoryMessage,
    Invites, Messages, NewFile, Reaction, Record, Refresh, Search, SignIn, SignUp, Tokens, Upload,
};
use duydas_proto::v1::{self, ErrorCode};
use duydas_sys::crypto::{self, wipe};

use crate::address::Address;
use crate::attached::Attached;
use crate::gateway::{self, LONGEST_EMOJI, LONGEST_NAME, MOST_CHANNELS, MOST_REACTIONS};
use crate::secret::{Secret, append, wipe_text};
use crate::session::VaultError;
use crate::wire::{ConnectError, Interrupt, Wire};

#[cfg(test)]
mod tests;

const PROTOBUF: &str = "application/x-protobuf";
const BYTES: &str = "application/octet-stream";
/// How long a piece of a file may take, as it is far longer than other requests: this is enough for
/// 20 kbit/s.
const PIECE_WITHIN: Duration = Duration::from_secs(120);
/// The most messages that a page of the history has.
pub const LONGEST_PAGE: u32 = 100;
/// The server goes on with the protocol that it was offered.
const SWITCHED: Status = Status(101);
/// Bytes of the longest answer that is only tokens or an error, and by far.
const SHORT: u64 = 16 * 1024;
/// Bytes of the longest page of the history. The server ends one at 256 KiB of text.
const PAGE: u64 = 384 * 1024;
/// Bytes of the longest list of channels, which is about ten thousand of them.
const LIST: u64 = 1024 * 1024;
/// Bytes of the longest list of invites. Each user can make a hundred, each for a hundred channels,
/// and an administrator who cannot see them cannot take them back.
const INVITES: u64 = 16 * 1024 * 1024;
/// More invites than this are not read.
pub(crate) const MOST_INVITES: usize = 10_000;
/// No token is longer, by far.
const LONGEST_TOKEN: usize = 512;
/// The longest wait that a server can ask for: a wrong number must not silence the client for days.
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);

/// Why there is no answer to a request, or not the one that was wanted.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// There is no connection, so the server was not asked.
    Connect(ConnectError),
    /// The server was asked, or may have been, and nobody knows whether it did it. That is also so
    /// if [`Interrupt::stop`] ended the wait for the answer.
    NoAnswer,
    /// The server says no, or, with [`ErrorCode::INTERNAL`], does not know itself whether it did it.
    Refused {
        /// Why.
        code: ErrorCode,
        /// How long to wait before asking again.
        retry_after: Option<Duration>,
    },
    /// The answer is not one that a Duydaş server gives, so there is probably something else at
    /// this address. The number is HTTP's status.
    NotDuydas(u16),
    /// The session is over: the user has to sign in again.
    SignedOut,
    /// The system gives no random numbers.
    Random(crypto::Error),
    /// The session could not be taken out of the vault.
    Vault(VaultError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(error) => error.fmt(f),
            Self::NoAnswer => f.write_str("the connection ended before the answer came"),
            Self::Refused { code, .. } => write!(f, "the server refused with {code:?}"),
            Self::NotDuydas(status) => {
                write!(
                    f,
                    "this does not answer like a Duydaş server (status {status})"
                )
            }
            Self::SignedOut => f.write_str("the session is over"),
            Self::Random(error) => write!(f, "random numbers: {error}"),
            Self::Vault(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) => Some(error),
            Self::Random(error) => Some(error),
            Self::Vault(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConnectError> for Error {
    fn from(error: ConnectError) -> Self {
        Self::Connect(error)
    }
}

/// Whether a request may go out a second time by itself, if the first went to a connection that
/// the server had just closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Again {
    /// Doing it twice is like doing it once.
    Harmless,
    /// It gets a new connection each time, so that this cannot happen.
    Never,
}

/// A server that is asked for things, one after the other. It keeps its connection for the next
/// request, and makes a new one when that is needed.
#[derive(Debug)]
pub struct Server {
    address: Address,
    trust: Arc<ClientConfig>,
    interrupt: Interrupt,
    line: Option<Line>,
    /// How long an answer may take.
    answer_within: Duration,
}

#[derive(Debug)]
struct Line {
    wire: Wire,
    http: Client,
}

struct Answer {
    status: Status,
    /// The body has the type of the server's own answers.
    protobuf: bool,
    /// It has that of a piece of a file.
    is_piece: bool,
    retry_after: Option<Duration>,
    body: Vec<u8>,
}

impl Drop for Answer {
    fn drop(&mut self) {
        // It may be tokens.
        wipe(&mut self.body);
    }
}

/// How asking over one connection failed.
enum Trouble {
    /// The connection had been closed, so most likely nobody saw the request.
    Unseen,
    Lost,
    /// What came is not HTTP as a server writes it.
    Nonsense(u16),
}

impl Server {
    /// The server at this address. Nothing is sent before something is asked. `trust` says whose
    /// certificates count, and `interrupt` ends what is being waited for.
    #[must_use]
    pub fn new(address: Address, trust: Arc<ClientConfig>, interrupt: Interrupt) -> Self {
        Self {
            address,
            trust,
            interrupt,
            line: None,
            answer_within: client::Limits::default().answer_within,
        }
    }

    /// Where it is, and whom to trust for its certificate.
    pub(crate) fn origin(&self) -> (Address, Arc<ClientConfig>) {
        (self.address.clone(), Arc::clone(&self.trust))
    }

    /// Where it is.
    #[must_use]
    pub fn address(&self) -> &Address {
        &self.address
    }

    pub(crate) fn sign_up(
        &mut self,
        name: &str,
        password: &Secret,
        invite: Option<&Secret>,
        device: &str,
    ) -> Result<Tokens, Error> {
        let mut body = SignUp {
            name: name.to_owned(),
            password: password.text().to_owned(),
            device: device.to_owned(),
            invite: invite.map_or(String::new(), |code| code.text().to_owned()),
        };
        let answer = self.post("/v1/accounts", None, &body, Again::Never);
        wipe_text(&mut body.password);
        wipe_text(&mut body.invite);
        tokens(&answer?)
    }

    pub(crate) fn sign_in(
        &mut self,
        name: &str,
        password: &Secret,
        code: Option<&Secret>,
        device: &str,
    ) -> Result<Tokens, Error> {
        let mut body = SignIn {
            name: name.to_owned(),
            password: password.text().to_owned(),
            device: device.to_owned(),
            code: code.map_or(String::new(), |code| code.text().to_owned()),
        };
        let answer = self.post("/v1/sessions", None, &body, Again::Never);
        wipe_text(&mut body.password);
        wipe_text(&mut body.code);
        tokens(&answer?)
    }

    /// With the same attempt, this gives the same tokens however often it is asked.
    pub(crate) fn refresh(&mut self, token: &Secret, attempt: &[u8; 16]) -> Result<Tokens, Error> {
        let mut body = Refresh {
            refresh_token: token.text().to_owned(),
            attempt: attempt.to_vec(),
        };
        let answer = self.post("/v1/sessions/refresh", None, &body, Again::Harmless);
        wipe_text(&mut body.refresh_token);
        wipe(&mut body.attempt);
        tokens(&answer?)
    }

    pub(crate) fn change_password(
        &mut self,
        token: &Secret,
        old: &Secret,
        new: &Secret,
        code: Option<&Secret>,
        device: &str,
    ) -> Result<Tokens, Error> {
        let mut body = ChangePassword {
            old_password: old.text().to_owned(),
            new_password: new.text().to_owned(),
            device: device.to_owned(),
            code: code.map_or(String::new(), |code| code.text().to_owned()),
        };
        let answer = self.post("/v1/password", Some(token), &body, Again::Never);
        wipe_text(&mut body.old_password);
        wipe_text(&mut body.new_password);
        wipe_text(&mut body.code);
        tokens(&answer?)
    }

    pub(crate) fn sign_out(&mut self, token: &Secret) -> Result<(), Error> {
        let path = "/v1/sessions/current";
        done(&self.ask("DELETE", path, Some(token), None, SHORT, Again::Harmless)?)
    }

    pub(crate) fn channels(&mut self, token: &Secret) -> Result<Channels, Error> {
        let answer = self.ask(
            "GET",
            "/v1/channels",
            Some(token),
            None,
            LIST,
            Again::Harmless,
        )?;
        let channels: Channels = read(&answer)?;
        let is_one = |channel: &Channel| channel.id != 0 && channel.name.len() <= LONGEST_NAME;
        let all = &channels.channels;
        let ordered = all.is_sorted_by(|a, b| a.id < b.id);
        if ordered && all.len() <= MOST_CHANNELS && all.iter().all(is_one) {
            Ok(channels)
        } else {
            Err(Error::NotDuydas(answer.status.0))
        }
    }

    pub(crate) fn history(
        &mut self,
        token: &Secret,
        channel: u64,
        before: Option<u64>,
        limit: u32,
    ) -> Result<Messages, Error> {
        let limit = limit.clamp(1, LONGEST_PAGE);
        let mut path = format!("/v1/channels/{channel}/messages?limit={limit}");
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        let answer = self.ask("GET", &path, Some(token), None, PAGE, Again::Harmless)?;
        let page: Messages = read(&answer)?;
        // Whoever pages back goes on from the last one, and would do so for ever otherwise.
        let messages = &page.messages;
        let fits = messages.len() <= limit as usize
            && messages.is_sorted_by(|a, b| a.sequence > b.sequence)
            // This is also what says that no message has the number 0.
            && messages.iter().all(can_be)
            && messages
                .first()
                .is_none_or(|first| before.is_none_or(|before| first.sequence < before))
            && !(page.more && messages.is_empty());
        if fits {
            Ok(page)
        } else {
            Err(Error::NotDuydas(answer.status.0))
        }
    }

    pub(crate) fn search(
        &mut self,
        token: &Secret,
        search: &Search,
    ) -> Result<FoundMessages, Error> {
        let mut body = search.encode();
        let sent = Some((PROTOBUF, &body[..]));
        let answer = self.ask(
            "POST",
            "/v1/search",
            Some(token),
            sent,
            PAGE,
            Again::Harmless,
        );
        wipe(&mut body);
        let answer = answer?;
        let page: FoundMessages = read(&answer)?;
        let place = |place: &FoundPlace| (place.created_at_us, place.channel_id, place.sequence);
        let goes_on = |next: &FoundPlace| {
            !page.messages.is_empty()
                && search
                    .before
                    .as_ref()
                    .is_none_or(|before| place(next) < place(before))
        };
        let is_one = |found: &FoundMessage| {
            let message = found.message.as_ref();
            found.channel_id != 0
                && (search.channel_id == 0 || search.channel_id == found.channel_id)
                && message.is_some_and(can_be)
        };
        let mut numbers = BTreeSet::new();
        let mut is_new = |found: &FoundMessage| {
            let number = found.message.as_ref().map(|message| message.sequence);
            numbers.insert((found.channel_id, number))
        };
        // As for the messages of a channel: whoever goes on does not go round in circles.
        let mut messages = page.messages.iter();
        if page.messages.len() <= LONGEST_PAGE as usize
            && messages.all(|found| is_one(found) && is_new(found))
            && page.next.as_ref().is_none_or(goes_on)
        {
            Ok(page)
        } else {
            Err(Error::NotDuydas(answer.status.0))
        }
    }

    pub(crate) fn record(
        &mut self,
        token: &Secret,
        before: Option<u64>,
        most: u32,
    ) -> Result<Record, Error> {
        let most = most.clamp(1, LONGEST_PAGE);
        let mut path = format!("/v1/record?limit={most}");
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        let answer = self.ask("GET", &path, Some(token), None, LIST, Again::Harmless)?;
        let page: Record = read(&answer)?;
        // As for the messages: whoever pages back does not go round in circles.
        let entries = &page.entries;
        let fits = entries.len() <= most as usize
            && entries.is_sorted_by(|a, b| a.id > b.id)
            && entries
                .first()
                .is_none_or(|first| before.is_none_or(|before| first.id < before))
            && !(page.more && entries.is_empty());
        if fits {
            Ok(page)
        } else {
            Err(Error::NotDuydas(answer.status.0))
        }
    }

    pub(crate) fn invites(&mut self, token: &Secret) -> Result<Invites, Error> {
        let path = "/v1/invites";
        let answer = self.ask("GET", path, Some(token), None, INVITES, Again::Harmless)?;
        // `Invites.invites` is field 1.
        if duydas_proto::count(&answer.body, 1) > MOST_INVITES {
            return Err(Error::NotDuydas(answer.status.0));
        }
        read(&answer)
    }

    /// Reads something that is a list, or as short as a list may be.
    pub(crate) fn get<M: Message>(&mut self, token: &Secret, path: &str) -> Result<M, Error> {
        read(&self.ask("GET", path, Some(token), None, LIST, Again::Harmless)?)
    }

    /// Makes something, and gives what the server says of it. It goes out only once, or there could
    /// be two.
    pub(crate) fn make<M: Message>(
        &mut self,
        token: &Secret,
        path: &str,
        new: &impl Message,
    ) -> Result<M, Error> {
        read(&self.post(path, Some(token), new, Again::Never)?)
    }

    /// Has something done to which there is nothing to say.
    pub(crate) fn do_with(
        &mut self,
        method: &str,
        token: &Secret,
        path: &str,
        body: &impl Message,
        again: Again,
    ) -> Result<(), Error> {
        let mut body = body.encode();
        let answer = self.ask(
            method,
            path,
            Some(token),
            Some((PROTOBUF, &body)),
            SHORT,
            again,
        );
        wipe(&mut body);
        done(&answer?)
    }

    /// Has something be so, which may be so already.
    pub(crate) fn put(&mut self, token: &Secret, path: &str) -> Result<(), Error> {
        done(&self.ask(
            "PUT",
            path,
            Some(token),
            Some((PROTOBUF, &[])),
            SHORT,
            Again::Harmless,
        )?)
    }

    pub(crate) fn remove(&mut self, token: &Secret, path: &str) -> Result<(), Error> {
        done(&self.ask("DELETE", path, Some(token), None, SHORT, Again::Never)?)
    }

    fn post(
        &mut self,
        path: &str,
        token: Option<&Secret>,
        body: &impl Message,
        again: Again,
    ) -> Result<Answer, Error> {
        let mut body = body.encode();
        let answer = self.ask("POST", path, token, Some((PROTOBUF, &body)), SHORT, again);
        wipe(&mut body);
        answer
    }

    /// Begins with a file, or goes on with it.
    pub(crate) fn new_file(&mut self, token: &Secret, file: &Attached) -> Result<Upload, Error> {
        let new = NewFile {
            upload_id: file.upload_id.to_vec(),
            name: file.name.clone(),
            bytes: file.bytes,
        };
        let upload: Upload = read(&self.post("/v1/files", Some(token), &new, Again::Harmless)?)?;
        // The message would seem to have a file that is not there.
        if upload.file_id == 0 || upload.pieces > pieces(file.bytes) {
            return Err(Error::NotDuydas(200));
        }
        Ok(upload)
    }

    pub(crate) fn add_piece(
        &mut self,
        token: &Secret,
        file_id: u64,
        number: u64,
        piece: &[u8],
    ) -> Result<(), Error> {
        let path = format!("/v1/files/{file_id}/pieces/{number}");
        let body = Some((BYTES, piece));
        done(&self.ask("PUT", &path, Some(token), body, SHORT, Again::Harmless)?)
    }

    pub(crate) fn piece(
        &mut self,
        token: &Secret,
        file_id: u64,
        number: u64,
    ) -> Result<Vec<u8>, Error> {
        let path = format!("/v1/files/{file_id}/pieces/{number}");
        let harmless = Again::Harmless;
        let mut answer = self.ask("GET", &path, Some(token), None, PIECE_BYTES, harmless)?;
        if !answer.is_piece {
            return Err(Error::NotDuydas(answer.status.0));
        }
        Ok(std::mem::take(&mut answer.body))
    }

    pub(crate) fn give_up_file(&mut self, token: &Secret, file_id: u64) -> Result<(), Error> {
        let path = format!("/v1/files/{file_id}");
        done(&self.ask("DELETE", &path, Some(token), None, SHORT, Again::Harmless)?)
    }

    /// The same server, for connections that something else ends and that carry files.
    pub(crate) fn for_files(&self, interrupt: &Interrupt) -> Self {
        Self {
            answer_within: PIECE_WITHIN,
            ..self.another(interrupt)
        }
    }

    /// The same server, for connections that something else ends.
    pub(crate) fn another(&self, interrupt: &Interrupt) -> Self {
        let (address, trust) = self.origin();
        Self::new(address, trust, interrupt.clone())
    }

    /// A new connection that the server made a WebSocket of, for the user's messages.
    pub(crate) fn gateway(&self, token: &Secret) -> Result<Wire, Error> {
        self.websocket("/v1/gateway", token)
    }

    /// The same for the voice of the one call that the ticket is for.
    pub(crate) fn voice(&self, ticket: &Secret) -> Result<Wire, Error> {
        self.websocket("/v1/voice", ticket)
    }

    fn websocket(&self, target: &str, token: &Secret) -> Result<Wire, Error> {
        let offer = Offer::new().map_err(Error::Random)?;
        let host = self.address.host();
        let bearer = Secret::new(format!("Bearer {}", token.text()));
        let ask = Ask {
            method: "GET",
            host: &host,
            target,
            fields: &[("Authorization", bearer.text())],
        };
        let mut line = self.line()?;
        let mut out = Vec::with_capacity(4096);
        let written = offer.request(&mut line.http, &mut out, Instant::now(), &ask);
        if let Err(misuse) = written {
            debug_assert!(false, "{misuse}");
            return Err(Error::NoAnswer);
        }
        line.wire.send(&out);
        wipe(&mut out);
        let answer = line.answer(SHORT, Some(&offer)).map_err(failure)?;
        match answer.status {
            SWITCHED => Ok(line.wire),
            Status(status @ 200..300) => Err(Error::NotDuydas(status)),
            _ => Err(refusal(&answer)),
        }
    }

    fn line(&self) -> Result<Line, ConnectError> {
        Ok(Line {
            wire: Wire::open(&self.address, &self.trust, &self.interrupt)?,
            http: Client::new(client::Limits {
                answer_within: self.answer_within,
                ..client::Limits::default()
            }),
        })
    }

    /// Asks, with a type and a body, and gives the answer if it is one of success. A body of more than `longest` bytes is
    /// not read: a small one can take far more room once it is decoded.
    fn ask(
        &mut self,
        method: &str,
        path: &str,
        token: Option<&Secret>,
        body: Option<(&str, &[u8])>,
        longest: u64,
        again: Again,
    ) -> Result<Answer, Error> {
        let host = self.address.host();
        let bearer = token.map(|token| Secret::new(format!("Bearer {}", token.text())));
        let mut fields = vec![("Accept", PROTOBUF)];
        if let Some(bearer) = &bearer {
            fields.push(("Authorization", bearer.text()));
        }
        if let Some((kind, _)) = body {
            fields.push(("Content-Type", kind));
        }
        let body = body.map(|(_, body)| body);
        let ask = Ask {
            method,
            host: &host,
            target: path,
            fields: &fields,
        };
        let kept = match again {
            Again::Harmless => self
                .line
                .take()
                .and_then(|line| line.still_good(Instant::now())),
            Again::Never => {
                self.line = None;
                None
            }
        };
        let used_before = kept.is_some();
        let mut result = self.over(kept, &ask, body, longest)?;
        if used_before && matches!(result, Err(Trouble::Unseen)) {
            // Whatever keeps the second from going out, the first one did.
            result = self
                .over(None, &ask, body, longest)
                .unwrap_or(Err(Trouble::Lost));
        }
        let answer = result.map_err(failure)?;
        if (200..300).contains(&answer.status.0) {
            Ok(answer)
        } else {
            Err(refusal(&answer))
        }
    }

    /// Asks over this connection, or over a new one, and keeps it if it can be used again.
    fn over(
        &mut self,
        line: Option<Line>,
        ask: &Ask<'_>,
        body: Option<&[u8]>,
        longest: u64,
    ) -> Result<Result<Answer, Trouble>, ConnectError> {
        let mut line = match line {
            Some(line) => line,
            None => self.line()?,
        };
        let answer = line.ask(ask, body, longest);
        if answer.is_ok() && line.http.is_idle() && !line.http.closes() && !line.wire.has_ended() {
            self.line = Some(line);
        }
        Ok(answer)
    }
}

impl Line {
    /// The connection, unless the server closed it since the last answer, or sent something that
    /// nobody asked for, or it is too old to be sure.
    fn still_good(mut self, now: Instant) -> Option<Self> {
        let young = self.http.deadline().is_none_or(|until| until > now);
        (young && self.wire.is_quiet()).then_some(self)
    }

    fn ask(&mut self, ask: &Ask<'_>, body: Option<&[u8]>, longest: u64) -> Result<Answer, Trouble> {
        let mut out = Vec::with_capacity(4096 + body.map_or(0, <[u8]>::len));
        let now = Instant::now();
        let written = self
            .http
            .request(&mut out, now, ask, body.unwrap_or_default());
        match written {
            Ok(()) => {}
            // It has been idle for too long, just now.
            Err(Misuse::NoRequest) => return Err(Trouble::Unseen),
            Err(misuse) => {
                debug_assert!(false, "{misuse}");
                return Err(Trouble::Lost);
            }
        }
        self.wire.send(&out);
        wipe(&mut out);
        self.answer(longest, None)
    }

    /// With an offer, the server may go along with it. Then the answer has the status 101 and
    /// nothing else, and what comes after it is left where it is.
    fn answer(&mut self, longest: u64, offer: Option<&Offer>) -> Result<Answer, Trouble> {
        let mut answer = Answer {
            status: Status(0),
            protobuf: false,
            is_piece: false,
            retry_after: None,
            body: Vec::new(),
        };
        loop {
            let received = self.http.receive(self.wire.input(), Instant::now());
            let (used, event) = received.map_err(|error| trouble(error, answer.status))?;
            let (mut done, mut waits, mut limited) = (false, false, false);
            match event {
                Some(Event::Response(response)) => {
                    answer.status = response.status;
                    let kind = response.fields.get("content-type");
                    answer.protobuf = kind.is_some_and(|kind| is(kind, PROTOBUF));
                    answer.is_piece = kind.is_some_and(|kind| is(kind, BYTES));
                    answer.retry_after = response
                        .fields
                        .get("retry-after")
                        .and_then(|seconds| seconds.parse().ok())
                        .map(|seconds| Duration::from_secs(seconds).min(LONGEST_WAIT));
                    if !answer.protobuf && !(200..300).contains(&answer.status.0) {
                        // Someone else's page, however long, whose status says all.
                        return Ok(answer);
                    }
                    limited = true;
                }
                Some(Event::Body(piece)) => append(&mut answer.body, piece),
                Some(Event::End) => done = true,
                Some(Event::Switched(response)) => {
                    if offer.is_none_or(|offer| offer.check(&response).is_err()) {
                        return Err(Trouble::Nonsense(SWITCHED.0));
                    }
                    answer.status = SWITCHED;
                    self.wire.consume(used);
                    return Ok(answer);
                }
                None => waits = true,
            }
            self.wire.consume(used);
            if limited {
                self.http.limit_body(longest);
            }
            if waits && self.wire.has_ended() {
                let end = self.http.end_of_input(self.wire.said_so());
                done = end
                    .map_err(|error| trouble(error, answer.status))?
                    .is_some();
                if !done {
                    return Err(Trouble::Lost);
                }
            } else if waits {
                match self.wire.read(self.http.deadline()) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => return Err(Trouble::Lost),
                }
            }
            if done {
                return Ok(answer);
            }
        }
    }
}

fn failure(trouble: Trouble) -> Error {
    match trouble {
        Trouble::Unseen | Trouble::Lost => Error::NoAnswer,
        Trouble::Nonsense(status) => Error::NotDuydas(status),
    }
}

fn trouble(error: client::Error, status: Status) -> Trouble {
    match error {
        client::Error::NoResponse => Trouble::Unseen,
        client::Error::Response(_) | client::Error::Unasked => Trouble::Nonsense(status.0),
        _ => Trouble::Lost,
    }
}

/// Whether this is that type, whatever parameters follow it.
fn is(kind: &str, wanted: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default();
    kind.trim().eq_ignore_ascii_case(wanted)
}

/// What an answer other than success means. Something between the client and the server may have
/// given it, such as a proxy that asks for a password of its own. Only the server itself can say
/// that a token does not hold, or the user would be signed out for that.
fn refusal(answer: &Answer) -> Error {
    if answer.protobuf
        && let Ok(error) = v1::Error::decode(&answer.body)
    {
        let wait = error
            .retry_after_ms
            .map(|ms| Duration::from_millis(ms.into()));
        return Error::Refused {
            code: error.code,
            retry_after: wait
                .map(|wait| wait.min(LONGEST_WAIT))
                .or(answer.retry_after),
        };
    }
    let code = match answer.status {
        Status::TOO_MANY_REQUESTS => ErrorCode::RATE_LIMITED,
        Status(500..=599) => ErrorCode::INTERNAL,
        status => return Error::NotDuydas(status.0),
    };
    Error::Refused {
        code,
        retry_after: answer.retry_after,
    }
}

fn can_be(m: &HistoryMessage) -> bool {
    are_reactions(&m.reactions)
        && gateway::can_be(m.sequence, m.reply_to, &m.author_name, &m.send_id, &m.files)
}

/// The server gives each emoji once, in the order of their bytes, and only those that someone put
/// there. The app finds them by the emoji.
fn are_reactions(reactions: &[Reaction]) -> bool {
    reactions.len() <= MOST_REACTIONS
        && reactions.is_sorted_by(|a, b| a.emoji < b.emoji)
        && reactions
            .iter()
            .all(|r| (1..=LONGEST_EMOJI).contains(&r.emoji.len()) && r.count > 0)
}

fn done(answer: &Answer) -> Result<(), Error> {
    match answer.status {
        Status::NO_CONTENT => Ok(()),
        status => Err(Error::NotDuydas(status.0)),
    }
}

fn read<M: Message>(answer: &Answer) -> Result<M, Error> {
    let not = || Error::NotDuydas(answer.status.0);
    if !answer.protobuf {
        return Err(not());
    }
    M::decode(&answer.body).map_err(|_| not())
}

/// Whether a server can mean this as a token, and it can be sent as one.
pub(crate) fn is_token(text: &str) -> bool {
    (1..=LONGEST_TOKEN).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

fn tokens(answer: &Answer) -> Result<Tokens, Error> {
    let mut tokens: Tokens = read(answer)?;
    if is_token(&tokens.access_token) && is_token(&tokens.refresh_token) {
        return Ok(tokens);
    }
    wipe_text(&mut tokens.access_token);
    wipe_text(&mut tokens.refresh_token);
    Err(Error::NotDuydas(answer.status.0))
}
