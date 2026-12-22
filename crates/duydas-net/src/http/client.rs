//! A client's end of an HTTP/1.1 connection (ADR 0063): requests into bytes, and responses out of
//! bytes.
//!
//! It is as strict as the server's end: a response that could be read in two ways is an error. It
//! follows no redirect, keeps no cookies and asks for no compression.

use std::fmt;
use std::io::Write;
use std::time::{Duration, Instant};

use super::body::{Incoming, Piece, Scan};
use super::request::{self, Body, Fields, Version};
use super::{Misuse, Status, is, put};

/// The most responses that only say that the real one will come (RFC 9110 §15.2).
const INTERIM: u8 = 16;

/// What a [`Client`] takes from a server, and how long it waits for it.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Bytes of a response's head. As many again may come as a chunked body's extensions and
    /// trailers, which are thrown away.
    pub head: usize,
    /// Fields in a response's head.
    pub fields: usize,
    /// Bytes of a response's body. [`Client::limit_body`] changes it for one response.
    pub body: u64,
    /// How long after a request its response's head may take.
    pub answer_within: Duration,
    /// How long a server may take for each 16 KiB of a body, or for the last of it.
    pub body_within: Duration,
    /// How long a connection is kept for the next request. It has to be shorter than servers keep
    /// theirs, which is 75 seconds here and with nginx, or the request may meet a closed one.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            head: 16 * 1024,
            fields: 100,
            body: 1024 * 1024,
            answer_within: Duration::from_secs(30),
            body_within: Duration::from_secs(30),
            idle: Duration::from_secs(60),
        }
    }
}

/// Why there is no response, or no whole one. The connection cannot go on after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// It is not HTTP, can be read in more than one way, or is over a limit.
    Response(super::Error),
    /// Something came that no request asked for.
    Unasked,
    /// The connection ended before anything of the response came. On a connection that was used
    /// before, the server may just have closed it, and never seen the request. So one that does no
    /// harm if it is done twice can be sent again, on a new connection.
    NoResponse,
    /// The connection ended in the middle of the response.
    CutOff,
    /// The server took too long.
    TooSlow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Response(error) => write!(f, "the server's response: {error}"),
            Self::Unasked => f.write_str("the server sent something that was not asked for"),
            Self::NoResponse => f.write_str("the server closed the connection without a response"),
            Self::CutOff => f.write_str("the connection ended in the middle of the response"),
            Self::TooSlow => f.write_str("the server took too long"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Response(error) => Some(error),
            _ => None,
        }
    }
}

impl From<super::Error> for Error {
    fn from(error: super::Error) -> Self {
        Self::Response(match error {
            // A status line has no target.
            super::Error::TargetTooLong => super::Error::FieldsTooLarge,
            error => error,
        })
    }
}

/// What to ask a server for.
#[derive(Clone, Copy)]
pub struct Ask<'a> {
    pub method: &'a str,
    /// The server's name or address, and its port if that is not the usual one. An IPv6 address is
    /// in brackets.
    pub host: &'a str,
    /// The path, which begins with `/`, and maybe `?` and a query. What a URL may not have is
    /// percent-encoded. `OPTIONS` may also ask for `*`.
    pub target: &'a str,
    /// More fields. The connection itself writes `Host`, `Connection`, `Upgrade` and what frames
    /// the message, and has no support for `Expect`.
    pub fields: &'a [(&'a str, &'a str)],
}

impl fmt::Debug for Ask<'_> {
    /// Without the query and the values, which may be secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.target.split('?').next();
        let names = self.fields.iter().map(|(name, _)| name);
        f.debug_struct("Ask")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("path", &path.unwrap_or_default())
            .field("fields", &names.collect::<Vec<_>>())
            .finish()
    }
}

/// A response's head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response<'a> {
    pub status: Status,
    pub version: Version,
    pub fields: Fields<'a>,
    /// What comes of a body. There is none for a `HEAD` request, even if the fields give a length.
    pub body: Body,
}

/// What came from the server.
///
/// Each request gets one `Response`, as many `Body`s as there are, and one `End`, or one
/// `Switched` and nothing else.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    Response(Response<'a>),
    /// Some of the body, never empty.
    Body(&'a [u8]),
    /// The response is complete.
    End,
    /// The server goes on with the protocol that was [offered](Client::upgrade). What comes from
    /// now on belongs to it: [`Client::receive`] uses nothing more.
    Switched(Response<'a>),
}

impl fmt::Debug for Event<'_> {
    /// Without a body's bytes: they may be secrets, such as a token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Response(response) => f.debug_tuple("Response").field(response).finish(),
            Self::Body(piece) => write!(f, "Body({} bytes)", piece.len()),
            Self::End => f.write_str("End"),
            Self::Switched(response) => f.debug_tuple("Switched").field(response).finish(),
        }
    }
}

/// What is read next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// Nothing: there is no request to answer.
    Idle,
    Head,
    Body,
    /// Nothing more: what comes is thrown away.
    Closed,
    /// What comes belongs to another protocol.
    Switched,
}

/// How a request's body is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writing {
    /// No request was begun, or it is complete.
    Nothing,
    /// So much is missing.
    Length(u64),
    Chunked,
    /// The response came before the body was complete, so the rest is not sent.
    Unsent,
}

/// A client's end of a connection.
///
/// Whoever runs it hands on what [`request`](Self::request) and the other methods write, and gives
/// it what came, with [`receive`](Self::receive). It takes one request at a time, the next one
/// after the response's end. When [`closes`](Self::closes) says so, the connection is to be closed.
///
/// Before the next request, `receive` has to get what came in the meantime: only then can it tell
/// that nobody asked for that. Afterwards it is taken for the answer.
#[derive(Debug)]
pub struct Client {
    limits: Limits,
    reading: Reading,
    writing: Writing,
    scan: Scan,
    body: Incoming,
    /// The response gets no body, as the request is a `HEAD`.
    bodiless: bool,
    /// The protocol that the request offers.
    offered: Option<String>,
    /// How many responses came that only say that the real one will come.
    interim: u8,
    /// Something of the response came.
    started: bool,
    /// The connection closes after this response.
    last: bool,
    failed: Option<Error>,
    until: Option<Instant>,
}

impl Client {
    /// A connection that was just made.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            body: Incoming::new(Body::None, limits.body, limits.head),
            limits,
            reading: Reading::Idle,
            writing: Writing::Nothing,
            scan: Scan::default(),
            bodiless: false,
            offered: None,
            interim: 0,
            started: false,
            last: false,
            failed: None,
            until: None,
        }
    }

    /// Writes a whole request.
    ///
    /// # Errors
    ///
    /// See [`Misuse`].
    pub fn request(
        &mut self,
        out: &mut Vec<u8>,
        now: Instant,
        ask: &Ask<'_>,
        body: &[u8],
    ) -> Result<(), Misuse> {
        self.begin(out, now, ask, Some(body.len() as u64))?;
        self.body(out, body)?;
        self.finish(out, now)
    }

    /// Begins a request whose body comes in pieces, of this length together if it is known.
    ///
    /// Until it is [finished](Self::finish) there is no [deadline](Self::deadline), unless the
    /// response comes before that: whether the server takes it is up to whoever sends.
    ///
    /// # Errors
    ///
    /// See [`Misuse`].
    pub fn begin(
        &mut self,
        out: &mut Vec<u8>,
        now: Instant,
        ask: &Ask<'_>,
        length: Option<u64>,
    ) -> Result<(), Misuse> {
        self.start(out, now, ask, length, None)
    }

    /// Writes a request without a body that offers to go on with another protocol. The server may
    /// also answer it as any other request.
    ///
    /// # Errors
    ///
    /// See [`Misuse`].
    pub fn upgrade(
        &mut self,
        out: &mut Vec<u8>,
        now: Instant,
        ask: &Ask<'_>,
        protocol: &str,
    ) -> Result<(), Misuse> {
        if !request::is_token(protocol.as_bytes()) {
            return Err(Misuse::Field);
        }
        self.start(out, now, ask, Some(0), Some(protocol))?;
        self.finish(out, now)
    }

    fn start(
        &mut self,
        out: &mut Vec<u8>,
        now: Instant,
        ask: &Ask<'_>,
        length: Option<u64>,
        offered: Option<&str>,
    ) -> Result<(), Misuse> {
        const OWN: [&str; 6] = [
            "connection",
            "content-length",
            "expect",
            "host",
            "transfer-encoding",
            "upgrade",
        ];
        if self.reading == Reading::Idle && self.until.is_some_and(|until| until <= now) {
            // The server may be about to close it.
            self.shut();
        }
        if self.reading != Reading::Idle {
            return Err(Misuse::NoRequest);
        }
        if !request::is_askable(ask.method, ask.host, ask.target) {
            return Err(Misuse::Target);
        }
        super::check(ask.fields, &OWN)?;

        // Writing to a `Vec` does not fail.
        let _ = write!(out, "{} {} HTTP/1.1\r\n", ask.method, ask.target);
        put(out, "Host", ask.host);
        for (name, value) in ask.fields {
            put(out, name, value);
        }
        // A server may want to know that there is none where one is usual (RFC 9110 §8.6).
        let usual = matches!(ask.method, "POST" | "PUT" | "PATCH");
        match length {
            Some(0) if !usual => {}
            Some(length) => put(out, "Content-Length", &length.to_string()),
            None => put(out, "Transfer-Encoding", "chunked"),
        }
        if let Some(protocol) = offered {
            put(out, "Connection", "upgrade");
            put(out, "Upgrade", protocol);
        }
        out.extend_from_slice(b"\r\n");

        self.writing = length.map_or(Writing::Chunked, Writing::Length);
        self.reading = Reading::Head;
        self.bodiless = ask.method == "HEAD";
        self.offered = offered.map(str::to_owned);
        self.interim = 0;
        self.started = false;
        self.until = None;
        Ok(())
    }

    /// Whether the request's body is still wanted. It is not if the response came before it was
    /// complete. Until that response ends, [`Self::body`] writes nothing, however much it gets.
    #[must_use]
    pub fn wants_body(&self) -> bool {
        match self.writing {
            Writing::Nothing | Writing::Unsent => false,
            Writing::Length(left) => left > 0,
            Writing::Chunked => true,
        }
    }

    /// Writes some of the request's body.
    ///
    /// # Errors
    ///
    /// If no request was begun, or it is longer than was said.
    pub fn body(&mut self, out: &mut Vec<u8>, piece: &[u8]) -> Result<(), Misuse> {
        match &mut self.writing {
            Writing::Nothing => return Err(Misuse::NoRequest),
            Writing::Length(left) => {
                *left = left.checked_sub(piece.len() as u64).ok_or(Misuse::Length)?;
                out.extend_from_slice(piece);
            }
            Writing::Chunked => super::chunk(out, piece),
            Writing::Unsent => {}
        }
        Ok(())
    }

    /// Ends the request. The response has its time from now on.
    ///
    /// # Errors
    ///
    /// If no request was begun, or it is shorter than was said. Then the connection closes.
    pub fn finish(&mut self, out: &mut Vec<u8>, now: Instant) -> Result<(), Misuse> {
        match self.writing {
            Writing::Nothing => return Err(Misuse::NoRequest),
            Writing::Length(1..) => {
                self.shut();
                return Err(Misuse::Length);
            }
            Writing::Chunked => out.extend_from_slice(b"0\r\n\r\n"),
            Writing::Length(0) | Writing::Unsent => {}
        }
        self.writing = Writing::Nothing;
        if self.reading == Reading::Head {
            self.until = now.checked_add(self.limits.answer_within);
        }
        Ok(())
    }

    /// Takes input. Says how much of it was used, and what came. Without an event, there is none
    /// before more input comes: what was not used is to be given again, in front of what comes
    /// next.
    ///
    /// # Errors
    ///
    /// See [`Error`]. The connection [closes](Self::closes) then, and gives the same error again.
    ///
    /// # Panics
    ///
    /// It may, if input that was not used is not given again.
    pub fn receive<'a>(
        &mut self,
        input: &'a [u8],
        now: Instant,
    ) -> Result<(usize, Option<Event<'a>>), Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let received = self.read(input, now);
        if let Err(error) = received {
            self.fail(error);
        }
        received
    }

    fn read<'a>(
        &mut self,
        input: &'a [u8],
        now: Instant,
    ) -> Result<(usize, Option<Event<'a>>), Error> {
        let mut used = 0;
        loop {
            let rest = &input[used..];
            match self.reading {
                Reading::Idle if rest.is_empty() => return Ok((used, None)),
                Reading::Idle => return Err(Error::Unasked),
                Reading::Head => {
                    self.started |= !rest.is_empty();
                    let Some(length) = self.scan.head(rest, self.limits.head)? else {
                        return Ok((used, None));
                    };
                    used += length;
                    if let Some(event) = self.head(&rest[..length], now)? {
                        return Ok((used, Some(event)));
                    }
                }
                Reading::Body => {
                    let (read, piece) = self.body.read(rest)?;
                    used += read;
                    let event = match piece {
                        None => return Ok((used, None)),
                        Some(Piece::End) => self.end(now, used == input.len()),
                        Some(Piece::Some(piece)) => {
                            if self.body.renews() {
                                self.until = now.checked_add(self.limits.body_within);
                            }
                            Event::Body(piece)
                        }
                    };
                    return Ok((used, Some(event)));
                }
                Reading::Closed => return Ok((input.len(), None)),
                Reading::Switched => return Ok((used, None)),
            }
        }
    }

    /// Reads a response's head. Gives nothing if another one follows.
    fn head<'a>(&mut self, head: &'a [u8], now: Instant) -> Result<Option<Event<'a>>, Error> {
        let (mut response, framed) = parse(head, self.limits.fields)?;
        let status = response.status.0;
        // RFC 9112 §6.3. Whatever codings such a response names, there is nothing to decode.
        let bodiless = self.bodiless || matches!(status, 0..=199 | 204 | 304);
        let framed = match framed {
            Err(super::Error::NotImplemented) if bodiless => None,
            framed => framed?,
        };
        if status == 101 {
            let offered = self.offered.take();
            let goes_on = response.version == Version::Http11
                && response.fields.lists("connection", "upgrade")
                && response
                    .fields
                    .get("upgrade")
                    .is_some_and(|protocol| offered.is_some_and(|offered| is(&offered, protocol)));
            if !goes_on {
                return Err(super::Error::Malformed("a protocol that was not offered").into());
            }
            self.reading = Reading::Switched;
            self.until = None;
            return Ok(Some(Event::Switched(response)));
        }
        if status < 200 {
            self.interim += 1;
            if self.interim > INTERIM {
                return Err(super::Error::Malformed("too many interim responses").into());
            }
            return Ok(None);
        }
        response.body = match framed {
            _ if bodiless => Body::None,
            Some(Body::Length(0)) => Body::None,
            Some(body) => body,
            None => Body::UntilClose,
        };
        self.last |= response.version == Version::Http10
            || response.fields.lists("connection", "close")
            || response.body == Body::UntilClose;
        if self.writing != Writing::Nothing {
            // The server did not wait for all of the request, and may not read the rest.
            self.writing = Writing::Unsent;
            self.last = true;
        }
        self.body = Incoming::new(response.body, self.limits.body, self.limits.head);
        self.reading = Reading::Body;
        self.until = now.checked_add(self.limits.body_within);
        Ok(Some(Event::Response(response)))
    }

    /// The response is complete. `alone` is whether nothing follows it.
    fn end(&mut self, now: Instant, alone: bool) -> Event<'static> {
        if self.last {
            self.shut();
        } else if !alone {
            // This response is good, but what follows must not become the answer to the next
            // request (RFC 9112 §9.2).
            self.fail(Error::Unasked);
        } else {
            self.reading = Reading::Idle;
            self.until = now.checked_add(self.limits.idle);
        }
        Event::End
    }

    /// Sets the limit of this response's body, instead of [`Limits::body`]. It counts for what did
    /// not come yet, so it is to be called at once when the response came.
    pub fn limit_body(&mut self, limit: u64) {
        self.body.limit(limit);
    }

    /// The server sends nothing more. Some responses end so, with an [`Event::End`]. A connection
    /// that was reset, or that takes no more of a request, has ended too, and nobody said so.
    ///
    /// `said` is whether the server itself said that this is the end, which with TLS is
    /// [`Stream::has_ended`](crate::tls::Stream::has_ended). Otherwise anyone on the way may have
    /// cut the connection, and nobody can tell whether such a response is whole. Without TLS,
    /// nobody can tell either way: with `true`, the response counts as whole.
    ///
    /// # Errors
    ///
    /// If a response is missing, or not whole.
    pub fn end_of_input(&mut self, said: bool) -> Result<Option<Event<'static>>, Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let error = match self.reading {
            Reading::Body if self.body.is_whole() || said && self.body.ends_with_connection() => {
                self.shut();
                return Ok(Some(Event::End));
            }
            Reading::Head if !self.started => Error::NoResponse,
            Reading::Head | Reading::Body => Error::CutOff,
            Reading::Idle | Reading::Closed => {
                self.shut();
                return Ok(None);
            }
            Reading::Switched => return Ok(None),
        };
        self.fail(error);
        Err(error)
    }

    /// When [`time_out`](Self::time_out) is to be called. It may change with every call, so it is
    /// to be asked after each.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }

    /// The [deadline](Self::deadline) has come. The connection closes.
    ///
    /// # Errors
    ///
    /// If a response is missing, or not whole.
    pub fn time_out(&mut self) -> Result<(), Error> {
        match self.reading {
            Reading::Head | Reading::Body => {
                self.fail(Error::TooSlow);
                Err(Error::TooSlow)
            }
            Reading::Switched => Ok(()),
            Reading::Idle | Reading::Closed => {
                self.shut();
                Ok(())
            }
        }
    }

    /// Whether a request may be sent.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.reading == Reading::Idle
    }

    /// Whether the connection is to be closed.
    #[must_use]
    pub fn closes(&self) -> bool {
        self.reading == Reading::Closed
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error);
        self.shut();
    }

    fn shut(&mut self) {
        self.reading = Reading::Closed;
        self.writing = Writing::Nothing;
        self.offered = None;
        self.until = None;
    }
}

/// How the fields frame a body, if they do.
type Framed = Result<Option<Body>, super::Error>;

/// Reads a head, which ends with its empty line.
fn parse(head: &[u8], most: usize) -> Result<(Response<'_>, Framed), super::Error> {
    let (line, fields) = request::first_line(head)?;
    let (version, status) = status_line(line)?;
    let framing = request::framing(&fields, most, |_, _| Ok(()))?;
    let framed = framing.length(&fields, version);
    let response = Response {
        status,
        version,
        fields,
        body: Body::None,
    };
    Ok((response, framed))
}

/// Reads a status line. What it says of the reason is for nobody, and may be left out with the
/// space before it, as some servers do.
fn status_line(line: &[u8]) -> Result<(Version, Status), super::Error> {
    const WRONG: super::Error = super::Error::Malformed("not a status line");
    let (version, rest) = line.split_first_chunk::<8>().ok_or(WRONG)?;
    let version = request::version(version)?.ok_or(WRONG)?;
    let ([b' ', code @ ..], reason) = rest.split_first_chunk::<4>().ok_or(WRONG)? else {
        return Err(WRONG);
    };
    let is_code = matches!(code, [b'1'..=b'5', b'0'..=b'9', b'0'..=b'9']);
    let is_reason = reason.is_empty() || reason[0] == b' ' && request::is_value(reason);
    if !is_code || !is_reason {
        return Err(WRONG);
    }
    let digit = |at: usize| u16::from(code[at] - b'0');
    Ok((version, Status(digit(0) * 100 + digit(1) * 10 + digit(2))))
}
