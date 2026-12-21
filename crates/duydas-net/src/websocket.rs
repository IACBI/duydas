//! A server's end of a WebSocket (RFC 6455; ADR 0060).
//!
//! It begins as an HTTP request: [`accept`] looks at that, and [`Accept::switch`] answers it on
//! the [HTTP connection](crate::http::Connection). From then on [`Connection`] takes the bytes
//! that came and gives [`Event`]s. Like the HTTP connection, it knows neither sockets nor clocks.
//!
//! What a server sends is the same for every peer, so a message for many is written once, with
//! [`text`] or [`binary`], and sent to each whose connection [is open](Connection::is_open).
//!
//! Extensions, such as compression, and subprotocols are not offered.

use std::fmt;
use std::mem;
use std::time::{Duration, Instant};

pub use handshake::{Accept, Refusal, accept};

mod handshake;
#[cfg(test)]
mod tests;

const CONTINUATION: u8 = 0x0;
const TEXT: u8 = 0x1;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
const PONG: u8 = 0xA;

/// The most that a ping, a pong or a close may carry.
const CONTROL: usize = 125;

/// Why a WebSocket closes (RFC 6455 §7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Code(pub u16);

impl Code {
    /// It has done what it was for.
    pub const NORMAL: Self = Self(1000);
    /// The server stops, or the peer leaves.
    pub const GOING_AWAY: Self = Self(1001);
    /// What came is not the protocol.
    pub const PROTOCOL_ERROR: Self = Self(1002);
    /// It is text where only binary messages are taken, for example.
    pub const UNSUPPORTED_DATA: Self = Self(1003);
    /// A text that is not UTF-8.
    pub const INVALID_DATA: Self = Self(1007);
    /// The service does not allow it.
    pub const POLICY_VIOLATION: Self = Self(1008);
    pub const TOO_BIG: Self = Self(1009);
    pub const INTERNAL_ERROR: Self = Self(1011);
    /// The server restarts, or has too much to do: the peer may try again later.
    pub const TRY_AGAIN_LATER: Self = Self(1013);

    /// Whether a close may carry it. 1004 to 1006 and 1015 stand for things that are not sent,
    /// and from 3000 on they are up to applications.
    fn is_sendable(self) -> bool {
        matches!(self.0, 1000..=1003 | 1007..=1014 | 3000..=4999)
    }
}

/// What may come from a peer, and when.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Bytes of a message, all its frames together.
    pub message: usize,
    /// How long a peer may be silent until it is pinged. Proxies drop connections on which
    /// nothing happens, nginx after 60 seconds.
    pub ping_after: Duration,
    /// How long after a ping something has to come.
    pub answer_within: Duration,
    /// How long after the server's close the peer's has to come.
    pub close_within: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            message: 64 * 1024,
            ping_after: Duration::from_secs(45),
            answer_within: Duration::from_secs(15),
            close_within: Duration::from_secs(5),
        }
    }
}

/// What came from the peer.
#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    Text(String),
    Binary(Vec<u8>),
    /// The peer closed the WebSocket, or agreed that it closes. Nothing comes after it.
    Close {
        code: Option<Code>,
        /// Meant for whoever looks for an error, not for users.
        reason: String,
    },
}

impl fmt::Debug for Event {
    /// Without what people wrote.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Binary(bytes) => write!(f, "Binary({} bytes)", bytes.len()),
            Self::Close { code, reason } => {
                write!(f, "Close({code:?}, {} bytes)", reason.len())
            }
        }
    }
}

/// What the peer did wrong. The connection closes after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// It is not the protocol. Says what is wrong.
    Protocol(&'static str),
    /// A text, or the reason of a close, is not UTF-8.
    NotText,
    /// A message is over the limit.
    TooBig,
}

impl Error {
    /// What the peer is told.
    #[must_use]
    pub fn code(self) -> Code {
        match self {
            Self::Protocol(_) => Code::PROTOCOL_ERROR,
            Self::NotText => Code::INVALID_DATA,
            Self::TooBig => Code::TOO_BIG,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(what) => write!(f, "not a WebSocket's frame: {what}"),
            Self::NotText => f.write_str("a text that is not UTF-8"),
            Self::TooBig => f.write_str("the message is too big"),
        }
    }
}

impl std::error::Error for Error {}

/// Writes a message of text. It may be sent on connections that [are open](Connection::is_open).
pub fn text(out: &mut Vec<u8>, text: &str) {
    frame(out, TEXT, &[text.as_bytes()]);
}

/// Writes a message of bytes. It may be sent on connections that [are open](Connection::is_open).
pub fn binary(out: &mut Vec<u8>, bytes: &[u8]) {
    frame(out, BINARY, &[bytes]);
}

/// Writes a frame that is a whole message, or a ping, a pong or a close.
fn frame(out: &mut Vec<u8>, kind: u8, parts: &[&[u8]]) {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    out.reserve(length + 10);
    out.push(0x80 | kind);
    match (u8::try_from(length), u16::try_from(length)) {
        (Ok(length @ ..=125), _) => out.push(length),
        (_, Ok(length)) => {
            out.push(126);
            out.extend_from_slice(&length.to_be_bytes());
        }
        _ => {
            out.push(127);
            out.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    for part in parts {
        out.extend_from_slice(part);
    }
}

/// What a frame begins with.
#[derive(Debug, Clone, Copy)]
struct Head {
    /// It is the last of its message.
    last: bool,
    kind: u8,
    length: u64,
    key: [u8; 4],
}

impl Head {
    fn is_control(self) -> bool {
        self.kind >= CLOSE
    }

    /// Reads it, if all of it is there. Says how long it is.
    fn read(input: &[u8]) -> Result<Option<(usize, Self)>, Error> {
        let [first, second, rest @ ..] = input else {
            return Ok(None);
        };
        let last = first & 0x80 != 0;
        let kind = first & 0x0F;
        if first & 0x70 != 0 {
            return Err(Error::Protocol("an extension that was not agreed on"));
        }
        if !matches!(kind, CONTINUATION | TEXT | BINARY | CLOSE | PING | PONG) {
            return Err(Error::Protocol("a frame of an unknown kind"));
        }
        if second & 0x80 == 0 {
            return Err(Error::Protocol("a frame without a mask"));
        }
        let short = second & 0x7F;
        if kind >= CLOSE && (!last || usize::from(short) > CONTROL) {
            return Err(Error::Protocol(
                "a ping, pong or close in parts or too long",
            ));
        }
        let (length, rest) = match short {
            126 => {
                let Some((bytes, rest)) = rest.split_first_chunk() else {
                    return Ok(None);
                };
                let length = u64::from(u16::from_be_bytes(*bytes));
                (Some(length).filter(|length| *length > 125), rest)
            }
            127 => {
                let Some((bytes, rest)) = rest.split_first_chunk() else {
                    return Ok(None);
                };
                let length = u64::from_be_bytes(*bytes);
                let range = u64::from(u16::MAX) + 1..1 << 63;
                (Some(length).filter(|length| range.contains(length)), rest)
            }
            short => (Some(u64::from(short)), rest),
        };
        let length = length.ok_or(Error::Protocol("a length in more bytes than it takes"))?;
        let Some((key, rest)) = rest.split_first_chunk() else {
            return Ok(None);
        };
        let head = Self {
            last,
            kind,
            length,
            key: *key,
        };
        Ok(Some((input.len() - rest.len(), head)))
    }
}

/// Takes the mask off, or puts it on. Turns the key to where the next byte needs it.
fn unmask(bytes: &mut [u8], key: &mut [u8; 4]) {
    let [a, b, c, d] = *key;
    let wide = u64::from_ne_bytes([a, b, c, d, a, b, c, d]);
    let length = bytes.len();
    let (chunks, rest) = bytes.as_chunks_mut::<8>();
    for chunk in chunks {
        *chunk = (u64::from_ne_bytes(*chunk) ^ wide).to_ne_bytes();
    }
    for (byte, mask) in rest.iter_mut().zip(key.iter().cycle()) {
        *byte ^= mask;
    }
    key.rotate_left(length % 4);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    /// The peer was pinged, and nothing came since.
    Pinged,
    /// The server sent its close, and waits for the peer's.
    Closing,
    Closed,
}

/// A server's end of a WebSocket.
///
/// Whoever runs it gives it what came, with [`receive`](Self::receive), and hands on what that and
/// the other methods write: it answers pings and closes by itself. When [`closes`](Self::closes)
/// says so, the connection below is to be closed after that.
pub struct Connection {
    limits: Limits,
    state: State,
    /// The frame that is being read, whose length is what is missing of it.
    frame: Option<Head>,
    /// The kind of the message that is being read, if its first frame came.
    kind: Option<u8>,
    message: Vec<u8>,
    /// What came of a ping, a pong or a close, which may come between a message's frames.
    control: Vec<u8>,
    until: Option<Instant>,
}

impl fmt::Debug for Connection {
    /// Without what people wrote.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("state", &self.state)
            .field("message", &self.message.len())
            .field("until", &self.until)
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// A WebSocket that was just accepted.
    #[must_use]
    pub fn new(limits: Limits, now: Instant) -> Self {
        let mut connection = Self {
            limits,
            state: State::Open,
            frame: None,
            kind: None,
            message: Vec::new(),
            control: Vec::new(),
            until: None,
        };
        connection.resumed(now);
        connection
    }

    /// Takes input. Says how much of it was used, and what came. Without an event, there is none
    /// before more input comes: what was not used, a few bytes at most, is to be given again, in
    /// front of what comes next.
    ///
    /// Answers to the peer go into `out`: a pong for each ping, which is shorter than that, and one
    /// close.
    ///
    /// # Errors
    ///
    /// When the peer did something wrong. It is told, and the connection [closes](Self::closes).
    pub fn receive(
        &mut self,
        input: &[u8],
        now: Instant,
        out: &mut Vec<u8>,
    ) -> Result<(usize, Option<Event>), Error> {
        if !input.is_empty() {
            self.resumed(now);
        }
        let received = self.read(input, out);
        if let Err(error) = received {
            if self.is_open() {
                close(out, Some(error.code()), "");
            }
            self.shut();
        }
        received
    }

    fn read(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<(usize, Option<Event>), Error> {
        let mut used = 0;
        loop {
            if self.state == State::Closed {
                return Ok((input.len(), None));
            }
            let rest = &input[used..];
            let Some(mut head) = self.frame else {
                let Some((length, head)) = Head::read(rest)? else {
                    return Ok((used, None));
                };
                self.begin(head)?;
                self.frame = Some(head);
                used += length;
                continue;
            };
            let length = usize::try_from(head.length).map_or(rest.len(), |l| l.min(rest.len()));
            let target = if head.is_control() {
                Some(&mut self.control)
            } else if self.state == State::Closing {
                None
            } else {
                Some(&mut self.message)
            };
            if let Some(target) = target {
                let from = target.len();
                target.extend_from_slice(&rest[..length]);
                unmask(&mut target[from..], &mut head.key);
            }
            used += length;
            head.length -= length as u64;
            if head.length > 0 {
                self.frame = Some(head);
                return Ok((used, None));
            }
            self.frame = None;
            if let Some(event) = self.end(head, out)? {
                return Ok((used, Some(event)));
            }
        }
    }

    /// A frame begins: whether it may come now, and is not too long.
    fn begin(&mut self, head: Head) -> Result<(), Error> {
        if head.is_control() {
            return Ok(());
        }
        match (head.kind, self.kind) {
            (CONTINUATION, None) => {
                return Err(Error::Protocol("the middle of a message that never began"));
            }
            (CONTINUATION, Some(_)) => {}
            (_, Some(_)) => return Err(Error::Protocol("a message inside another")),
            (kind, None) => self.kind = Some(kind),
        }
        let room = self.limits.message.saturating_sub(self.message.len());
        // Of what comes after the server's close, nothing is kept.
        if self.state != State::Closing && head.length > room as u64 {
            return Err(Error::TooBig);
        }
        Ok(())
    }

    /// A frame is complete.
    fn end(&mut self, head: Head, out: &mut Vec<u8>) -> Result<Option<Event>, Error> {
        match head.kind {
            PING => {
                let ping = mem::take(&mut self.control);
                frame(out, PONG, &[&ping]);
            }
            PONG => self.control = Vec::new(),
            CLOSE => {
                let (code, reason) = closing(&self.control)?;
                if self.is_open() {
                    close(out, code, "");
                }
                self.shut();
                return Ok(Some(Event::Close { code, reason }));
            }
            _ if !head.last => {}
            _ => {
                let kind = self.kind.take();
                let message = mem::take(&mut self.message);
                return match kind {
                    _ if self.state == State::Closing => Ok(None),
                    Some(TEXT) => match String::from_utf8(message) {
                        Ok(text) => Ok(Some(Event::Text(text))),
                        Err(_) => Err(Error::NotText),
                    },
                    _ => Ok(Some(Event::Binary(message))),
                };
            }
        }
        Ok(None)
    }

    /// Whether messages may be sent: neither side has closed the WebSocket.
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Open | State::Pinged)
    }

    /// Closes the WebSocket, if it is open. The peer is to answer, which is the last
    /// [`Event::Close`]; its messages are thrown away until then.
    ///
    /// Of the reason, the first 123 bytes are sent. A code that may not be sent becomes 1011.
    pub fn close(&mut self, out: &mut Vec<u8>, code: Code, reason: &str, now: Instant) {
        if !self.is_open() {
            return;
        }
        let code = if code.is_sendable() {
            code
        } else {
            Code::INTERNAL_ERROR
        };
        close(out, Some(code), reason);
        self.state = State::Closing;
        self.message = Vec::new();
        self.until = now.checked_add(self.limits.close_within);
    }

    /// When [`time_out`](Self::time_out) is to be called. It changes with everything that comes,
    /// so it is to be asked after each call.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }

    /// The [deadline](Self::deadline) has come. Pings a peer that was silent, and closes the
    /// connection if it does not answer.
    ///
    /// While output still waits for an open connection's peer, [`resumed`](Self::resumed) is to be
    /// called instead: a ping would wait behind it, and a peer on a slow line could not answer in
    /// time. Whether it takes anything at all is up to whoever sends.
    pub fn time_out(&mut self, out: &mut Vec<u8>, now: Instant) {
        if self.state == State::Open {
            frame(out, PING, &[]);
            self.state = State::Pinged;
            self.until = now.checked_add(self.limits.answer_within);
        } else {
            self.shut();
        }
    }

    /// Begins the peer's time anew. It is for whoever let the input wait, so that the peer does
    /// not seem silent though its answer is there, and for when [output waits](Self::time_out).
    pub fn resumed(&mut self, now: Instant) {
        if self.is_open() {
            self.state = State::Open;
            self.until = now.checked_add(self.limits.ping_after);
        }
    }

    /// Whether the connection below is to be closed, after what was written.
    #[must_use]
    pub fn closes(&self) -> bool {
        self.state == State::Closed
    }

    fn shut(&mut self) {
        self.state = State::Closed;
        self.message = Vec::new();
        self.control = Vec::new();
        self.until = None;
    }
}

/// Writes a close.
fn close(out: &mut Vec<u8>, code: Option<Code>, reason: &str) {
    let Some(code) = code else {
        frame(out, CLOSE, &[]);
        return;
    };
    let reason = &reason[..reason.floor_char_boundary(CONTROL - 2)];
    frame(out, CLOSE, &[&code.0.to_be_bytes(), reason.as_bytes()]);
}

/// What the peer's close says.
fn closing(close: &[u8]) -> Result<(Option<Code>, String), Error> {
    let Some((code, reason)) = close.split_first_chunk() else {
        return if close.is_empty() {
            Ok((None, String::new()))
        } else {
            Err(Error::Protocol("half a code in a close"))
        };
    };
    let code = Code(u16::from_be_bytes(*code));
    if !code.is_sendable() {
        return Err(Error::Protocol("a code that no close may have"));
    }
    match std::str::from_utf8(reason) {
        Ok(reason) => Ok((Some(code), reason.to_owned())),
        Err(_) => Err(Error::NotText),
    }
}
