//! The connection: requests out of bytes, and responses into bytes.

use std::fmt;
use std::io::Write;
use std::mem;
use std::time::{Duration, Instant, SystemTime};

use super::request::{self, Body, Request, Version};
use super::{Error, Limits, Status, date};

/// Bytes of a body that renew its time.
pub(super) const WINDOW: usize = 16 * 1024;
/// The most digits of a chunk's size. No `u64` has more, and leading zeros are of no use.
const DIGITS: usize = 16;

/// What came from the peer.
///
/// Each request is one `Request`, as many `Body`s as it takes, and one `End`. There is no `End` if
/// the request is refused, or answered when the connection closes after it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    /// A request's head. Nothing else comes of the connection until it is answered, besides its
    /// body.
    Request(Request<'a>),
    /// Some of the body, never empty.
    Body(&'a [u8]),
    /// The request is complete.
    End,
}

impl fmt::Debug for Event<'_> {
    /// Without a body's bytes: they may be secrets, such as a password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(request) => f.debug_tuple("Request").field(request).finish(),
            Self::Body(piece) => write!(f, "Body({} bytes)", piece.len()),
            Self::End => f.write_str("End"),
        }
    }
}

/// A response that cannot be written. The call wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misuse {
    /// There is no request to answer, or it was answered.
    NoRequest,
    /// The status is none of a final response, or the peer did not offer the protocol.
    Status,
    /// A field's name or value has characters it may not have, such as the end of a line, or it
    /// is one that the connection writes itself.
    Field,
    /// The body is longer or shorter than was said, or may not be there.
    Length,
}

impl fmt::Display for Misuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoRequest => "there is no request to answer",
            Self::Status => "this status or protocol cannot answer the request",
            Self::Field => "a field that a response may not have",
            Self::Length => "the body does not have the length that was said",
        })
    }
}

impl std::error::Error for Misuse {}

/// What is read next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Head,
    /// So much of a body, whose length the head said.
    Length(u64),
    /// The line with a chunk's size.
    Size,
    /// So much of a chunk.
    Chunk(u64),
    /// The end of the line after a chunk.
    ChunkEnd,
    Trailers,
    /// The request is complete. The next one waits for the response.
    Done,
    /// Nothing more: what comes is thrown away.
    Closed,
    /// What comes belongs to another protocol.
    Switched,
}

/// How a response's body is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writing {
    /// No response was begun.
    Nothing,
    /// So much is missing.
    Length(u64),
    Chunked,
    /// The connection's end is the body's.
    UntilClose,
    /// The response has no body, but says what it would have.
    Unsent,
}

/// Looks for the ends of lines, once at each byte, however few come at a time.
#[derive(Debug, Clone, Copy, Default)]
struct Scan {
    /// Where the line begins that is looked at.
    line: usize,
    looked: usize,
}

impl Scan {
    /// The next line, without its end, and where the one after begins.
    fn line<'a>(&mut self, input: &'a [u8]) -> Result<Option<(&'a [u8], usize)>, Error> {
        let new = &input[self.looked..];
        let Some(feed) = new.iter().position(|byte| *byte == b'\n') else {
            self.looked = input.len();
            return Ok(None);
        };
        let feed = self.looked + feed;
        let line = input[self.line..feed]
            .strip_suffix(b"\r")
            .ok_or(Error::Malformed("a line that ends in a bare line feed"))?;
        self.line = feed + 1;
        self.looked = feed + 1;
        Ok(Some((line, feed + 1)))
    }

    /// Where a section of lines ends, with the empty line.
    fn section(&mut self, input: &[u8]) -> Result<Option<usize>, Error> {
        while let Some((line, next)) = self.line(input)? {
            if line.is_empty() {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }
}

/// A server's end of a connection.
///
/// Whoever runs it gives it what came, with [`receive`](Self::receive), and hands on what the
/// other methods write. When [`closes`](Self::closes) says so, the connection is to be closed
/// after that. A response can be written in one call or in pieces, at any time after the request:
/// another request comes only after that, so input may have to wait meanwhile.
#[derive(Debug)]
pub struct Connection {
    limits: Limits,
    reading: Reading,
    writing: Writing,
    scan: Scan,
    /// An empty line came before the request.
    skipped: bool,
    /// Something of the next request came.
    started: bool,
    /// There was a request before this one.
    reused: bool,
    /// The connection closes after this request.
    last: bool,
    /// The request was answered, though its end was not told yet.
    answered: bool,
    /// The response gets no body, as the request was a `HEAD`.
    bodiless: bool,
    version: Version,
    /// The peer waits to be told to send the body.
    proceed: bool,
    /// The protocols that the peer offers to go on with, separated by commas.
    offered: String,
    /// Why the request was refused.
    failed: Option<Error>,
    /// What the body may still have.
    body: u64,
    /// What chunks' extensions and trailers may still have.
    extra: usize,
    /// What came of the body since its time was renewed.
    window: usize,
    /// When the peer has to have sent what is waited for.
    until: Option<Instant>,
}

impl Connection {
    /// A connection that was just made.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            reading: Reading::Head,
            writing: Writing::Nothing,
            scan: Scan::default(),
            skipped: false,
            started: false,
            reused: false,
            last: false,
            answered: false,
            bodiless: false,
            version: Version::Http11,
            proceed: false,
            offered: String::new(),
            failed: None,
            body: 0,
            extra: 0,
            window: 0,
            until: None,
        }
    }

    /// Takes input. Says how much of it was used, and what came. Without an event, there is none
    /// before more input comes, or before the request is answered: what was not used is to be
    /// given again, in front of what comes next.
    ///
    /// # Errors
    ///
    /// When the request has to be refused. [`Self::refuse`] answers it, and the connection can
    /// only be closed.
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
        self.failed = received.err();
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
                Reading::Head => {
                    if !self.skipped && rest.starts_with(b"\r\n") {
                        self.skipped = true;
                        self.scan = Scan::default();
                        used += 2;
                        continue;
                    }
                    // Maybe half of such a line, and nothing of a request.
                    if !self.skipped && rest == b"\r" {
                        return Ok((used, None));
                    }
                    let Some((head, request)) = self.head(rest, now)? else {
                        return Ok((used, None));
                    };
                    return Ok((used + head, Some(Event::Request(request))));
                }
                Reading::Length(left) => {
                    if left == 0 {
                        return Ok((used, Some(self.end())));
                    }
                    let Some(piece) = self.piece(rest, left, now)? else {
                        return Ok((used, None));
                    };
                    self.reading = Reading::Length(left - piece.len() as u64);
                    return Ok((used + piece.len(), Some(Event::Body(piece))));
                }
                Reading::Size => {
                    let most = self.extra.saturating_add(DIGITS + 2);
                    let Some((line, next)) = self.line(rest, most)? else {
                        return Ok((used, None));
                    };
                    let size = self.size(line)?;
                    self.reading = if size == 0 {
                        Reading::Trailers
                    } else {
                        Reading::Chunk(size)
                    };
                    used += next;
                }
                Reading::Chunk(0) => self.reading = Reading::ChunkEnd,
                Reading::Chunk(left) => {
                    let Some(piece) = self.piece(rest, left, now)? else {
                        return Ok((used, None));
                    };
                    self.reading = Reading::Chunk(left - piece.len() as u64);
                    return Ok((used + piece.len(), Some(Event::Body(piece))));
                }
                Reading::ChunkEnd => match rest {
                    [b'\r', b'\n', ..] => {
                        self.reading = Reading::Size;
                        used += 2;
                    }
                    [] | [b'\r'] => return Ok((used, None)),
                    _ => return Err(Error::Malformed("a chunk longer than its size")),
                },
                Reading::Trailers => {
                    let most = self.extra.saturating_add(2);
                    let Some((line, next)) = self.line(rest, most)? else {
                        return Ok((used, None));
                    };
                    used += next;
                    if line.is_empty() {
                        return Ok((used, Some(self.end())));
                    }
                    self.spend(line.len())?;
                    request::trailer(line)?;
                }
                Reading::Done | Reading::Switched => return Ok((used, None)),
                Reading::Closed => return Ok((input.len(), None)),
            }
        }
    }

    /// The line that a body's chunks are at, which may be so long with its end.
    fn line<'a>(
        &mut self,
        input: &'a [u8],
        most: usize,
    ) -> Result<Option<(&'a [u8], usize)>, Error> {
        let line = self.scan.line(&input[..input.len().min(most)])?;
        if line.is_some() {
            self.scan = Scan::default();
        } else if input.len() >= most {
            return Err(Error::FieldsTooLarge);
        }
        Ok(line)
    }

    /// Reads a request's head, if all of it is there. Says how long it is.
    fn head<'a>(
        &mut self,
        input: &'a [u8],
        now: Instant,
    ) -> Result<Option<(usize, Request<'a>)>, Error> {
        if input.is_empty() {
            return Ok(None);
        }
        if !self.started {
            self.started = true;
            // The first request's time began with the connection.
            if self.reused || self.until.is_none() {
                self.until = after(now, self.limits.head_within);
            }
        }
        let most = self.limits.head;
        let seen = &input[..input.len().min(most)];
        let Some(end) = self.scan.section(seen)? else {
            return if input.len() <= most {
                Ok(None)
            } else if seen.contains(&b'\n') {
                Err(Error::FieldsTooLarge)
            } else {
                Err(Error::TargetTooLong)
            };
        };
        self.scan = Scan::default();
        let (request, wishes) = request::parse(&input[..end], &self.limits)?;
        self.version = request.version;
        self.bodiless = request.method == "HEAD";
        self.last |= wishes.close;
        self.proceed = wishes.proceed;
        if wishes.upgrade {
            for protocol in request.offered() {
                self.offered.push_str(protocol);
                self.offered.push(',');
            }
        }
        self.body = self.limits.body;
        self.extra = self.limits.head;
        self.window = 0;
        self.until = after(now, self.limits.body_within);
        self.reading = match request.body {
            Body::None => Reading::Length(0),
            Body::Length(length) => Reading::Length(length),
            Body::Chunked => Reading::Size,
        };
        Ok(Some((end, request)))
    }

    /// What is there of the body, up to `left` bytes.
    fn piece<'a>(
        &mut self,
        input: &'a [u8],
        left: u64,
        now: Instant,
    ) -> Result<Option<&'a [u8]>, Error> {
        if left > self.body {
            return Err(Error::BodyTooLarge);
        }
        let length = usize::try_from(left).map_or(input.len(), |left| left.min(input.len()));
        if length == 0 {
            return Ok(None);
        }
        // The peer did not wait to be told.
        self.proceed = false;
        self.body -= length as u64;
        self.window += length;
        if self.window >= WINDOW {
            self.window = 0;
            self.until = after(now, self.limits.body_within);
        }
        Ok(Some(&input[..length]))
    }

    /// Reads a chunk's size, and throws its extensions away.
    fn size(&mut self, line: &[u8]) -> Result<u64, Error> {
        let digits = line.iter().take_while(|byte| byte.is_ascii_hexdigit());
        let (digits, extensions) = line.split_at(digits.count());
        let size = std::str::from_utf8(digits)
            .ok()
            .filter(|digits| digits.len() <= DIGITS)
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .ok_or(Error::Malformed("a chunk without a size"))?;
        self.spend(extensions.len())?;
        let space = extensions.iter().take_while(|b| matches!(b, b' ' | b'\t'));
        match extensions.get(space.count()) {
            None if extensions.is_empty() => {}
            Some(b';') if request::is_value(extensions) => {}
            _ => return Err(Error::Malformed("a chunk without a size")),
        }
        if size > self.body {
            return Err(Error::BodyTooLarge);
        }
        Ok(size)
    }

    fn spend(&mut self, length: usize) -> Result<(), Error> {
        self.extra = self
            .extra
            .checked_sub(length)
            .ok_or(Error::FieldsTooLarge)?;
        Ok(())
    }

    fn end(&mut self) -> Event<'static> {
        self.reading = Reading::Done;
        self.proceed = false;
        self.until = None;
        if self.answered {
            self.next();
        }
        Event::End
    }

    /// Sets the limit of this request's body, instead of [`Limits::body`]. It counts for what did
    /// not come yet, so it is to be called at once when the request came.
    pub fn limit_body(&mut self, limit: u64) {
        self.body = limit;
    }

    /// Tells a peer that waits for it to send the body. It is to be called for every request
    /// whose body is wanted, and does nothing if the peer does not wait.
    pub fn proceed(&mut self, out: &mut Vec<u8>) {
        // A body that is refused anyway is not asked for.
        let refused = self.failed.is_some()
            || matches!(self.reading, Reading::Length(length) if length > self.body);
        if mem::take(&mut self.proceed) && !refused {
            out.extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
    }

    /// Answers the request with a whole response. `date` is now. If the rest of the request is
    /// still to come, the connection closes, as it may be long.
    ///
    /// The connection itself says how long the body is, when the response was made, and whether
    /// the connection goes on, so `fields` may not.
    ///
    /// # Errors
    ///
    /// See [`Misuse`].
    pub fn respond(
        &mut self,
        out: &mut Vec<u8>,
        date: SystemTime,
        status: Status,
        fields: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(), Misuse> {
        self.begin(out, date, status, fields, Some(body.len() as u64))?;
        if !self.bodiless {
            out.extend_from_slice(body);
        }
        self.writing = Writing::Length(0);
        self.finish(out)
    }

    /// Begins a response whose body comes in pieces, of this length together if it is known.
    ///
    /// [`Self::wants_body`] says whether they are sent at all.
    ///
    /// # Errors
    ///
    /// See [`Misuse`].
    pub fn begin(
        &mut self,
        out: &mut Vec<u8>,
        date: SystemTime,
        status: Status,
        fields: &[(&str, &str)],
        length: Option<u64>,
    ) -> Result<(), Misuse> {
        if self.writing != Writing::Nothing
            || self.answered
            || matches!(
                self.reading,
                Reading::Head | Reading::Closed | Reading::Switched
            )
        {
            return Err(Misuse::NoRequest);
        }
        if !(200..=599).contains(&status.0) {
            return Err(Misuse::Status);
        }
        let empty = matches!(status, Status::NO_CONTENT | Status::NOT_MODIFIED);
        let reset = status == Status(205);
        if (empty || reset) && length.is_some_and(|length| length > 0) {
            return Err(Misuse::Length);
        }
        let length = if reset { Some(0) } else { length };
        check(fields)?;

        let whole = matches!(self.reading, Reading::Done | Reading::Length(0));
        self.last |= !whole;
        self.proceed = false;
        self.writing = match length {
            _ if empty => Writing::Length(0),
            _ if self.bodiless => Writing::Unsent,
            Some(length) => Writing::Length(length),
            None if self.version == Version::Http11 => Writing::Chunked,
            None => Writing::UntilClose,
        };
        start(out, status);
        out.extend_from_slice(b"Date: ");
        date::write(out, date);
        out.extend_from_slice(b"\r\n");
        for (name, value) in fields {
            put(out, name, value);
        }
        if let Some(length) = length.filter(|_| !empty) {
            put(out, "Content-Length", &length.to_string());
        } else if self.writing == Writing::Chunked {
            put(out, "Transfer-Encoding", "chunked");
        }
        let upgrade = fields.iter().any(|(name, _)| is(name, "upgrade"));
        match (self.last, upgrade) {
            (true, true) => put(out, "Connection", "close, upgrade"),
            (true, false) => put(out, "Connection", "close"),
            (false, true) => put(out, "Connection", "upgrade"),
            (false, false) => {}
        }
        out.extend_from_slice(b"\r\n");
        Ok(())
    }

    /// Whether a response was begun whose body is sent. It is not for a `HEAD` request, so there is
    /// no use in making it: [`Self::body`] writes nothing then, however much it gets.
    #[must_use]
    pub fn wants_body(&self) -> bool {
        match self.writing {
            Writing::Nothing | Writing::Unsent => false,
            Writing::Length(left) => left > 0,
            Writing::Chunked | Writing::UntilClose => true,
        }
    }

    /// The connection closes after the response to this request, which says so if it was not begun
    /// yet.
    pub fn close_after_response(&mut self) {
        self.last = true;
    }

    /// Writes some of the response's body.
    ///
    /// # Errors
    ///
    /// If no response was begun, or it is longer than was said.
    pub fn body(&mut self, out: &mut Vec<u8>, piece: &[u8]) -> Result<(), Misuse> {
        match &mut self.writing {
            Writing::Nothing => return Err(Misuse::NoRequest),
            Writing::Length(left) => {
                *left = left.checked_sub(piece.len() as u64).ok_or(Misuse::Length)?;
                out.extend_from_slice(piece);
            }
            Writing::Chunked => {
                // An empty chunk would be the last.
                if !piece.is_empty() {
                    // Writing to a `Vec` does not fail.
                    let _ = write!(out, "{:x}\r\n", piece.len());
                    out.extend_from_slice(piece);
                    out.extend_from_slice(b"\r\n");
                }
            }
            Writing::UntilClose => out.extend_from_slice(piece),
            Writing::Unsent => {}
        }
        Ok(())
    }

    /// Ends the response. The next request can come, or the connection closes.
    ///
    /// # Errors
    ///
    /// If no response was begun, or it is shorter than was said. Then the connection closes, as
    /// nothing else would tell the peer.
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), Misuse> {
        let result = match self.writing {
            Writing::Nothing => return Err(Misuse::NoRequest),
            Writing::Length(1..) => Err(Misuse::Length),
            Writing::Chunked => {
                out.extend_from_slice(b"0\r\n\r\n");
                Ok(())
            }
            Writing::Length(0) | Writing::UntilClose | Writing::Unsent => Ok(()),
        };
        self.writing = Writing::Nothing;
        self.last |= result.is_err();
        self.answered = true;
        if self.last {
            self.shut();
        } else if self.reading == Reading::Done {
            self.next();
        } else {
            // Nothing is missing of the request, and its end is still to be told.
            self.until = None;
        }
        result
    }

    /// Reads and writes nothing more, so that a response which was cut off does not get an end.
    fn shut(&mut self) {
        self.reading = Reading::Closed;
        self.writing = Writing::Nothing;
        self.proceed = false;
        self.offered = String::new();
        self.failed = None;
    }

    fn next(&mut self) {
        self.reading = Reading::Head;
        self.skipped = false;
        self.started = false;
        self.reused = true;
        self.answered = false;
        self.offered = String::new();
        self.until = None;
    }

    /// Goes on with another protocol, which the peer [offered](Request::offers), now or after the
    /// request's end. What came after the request belongs to it: [`Self::receive`] uses nothing
    /// more.
    ///
    /// # Errors
    ///
    /// See [`Misuse`]. A request with a body cannot be answered so.
    pub fn switch(
        &mut self,
        out: &mut Vec<u8>,
        protocol: &str,
        fields: &[(&str, &str)],
    ) -> Result<(), Misuse> {
        if self.writing != Writing::Nothing
            || self.answered
            || !matches!(self.reading, Reading::Done | Reading::Length(0))
        {
            return Err(Misuse::NoRequest);
        }
        let mut offered = self.offered.split_terminator(',');
        if !offered.any(|offered| is(offered, protocol)) {
            return Err(Misuse::Status);
        }
        check(fields)?;
        if fields.iter().any(|(name, _)| is(name, "upgrade")) {
            return Err(Misuse::Field);
        }
        start(out, Status(101));
        put(out, "Connection", "upgrade");
        put(out, "Upgrade", protocol);
        for (name, value) in fields {
            put(out, name, value);
        }
        out.extend_from_slice(b"\r\n");
        self.reading = Reading::Switched;
        self.offered = String::new();
        self.until = None;
        Ok(())
    }

    /// Answers with an error if no response was begun, and closes the connection. It answers also
    /// what could not be read as a request. A status that is no error, from 400 to 599, becomes
    /// 500.
    ///
    /// If nothing of a request came, it says nothing: a proxy could take it for the answer to the
    /// next request that it sends.
    pub fn refuse(&mut self, out: &mut Vec<u8>, date: SystemTime, status: Status) {
        let idle = self.reading == Reading::Head && !self.started;
        if self.writing == Writing::Nothing
            && !self.answered
            && !idle
            && !matches!(self.reading, Reading::Closed | Reading::Switched)
        {
            let is_error = (400..=599).contains(&status.0);
            start(
                out,
                if is_error {
                    status
                } else {
                    Status::INTERNAL_SERVER_ERROR
                },
            );
            out.extend_from_slice(b"Date: ");
            date::write(out, date);
            out.extend_from_slice(b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        self.shut();
    }

    /// The peer sends nothing more. The connection closes, at once or, if a request is complete,
    /// after its response.
    pub fn end_of_input(&mut self) {
        match self.reading {
            Reading::Done | Reading::Length(0) if !self.answered => self.last = true,
            Reading::Switched => {}
            _ => self.shut(),
        }
    }

    /// When the peer has to have sent what is waited for. `None` while a complete request waits
    /// for its response. It may change with every call, so it is to be asked after each.
    ///
    /// It counts the time in which the input has to wait, too.
    pub fn deadline(&mut self, now: Instant) -> Option<Instant> {
        // An answered request without a body may still be here, if nobody asked for its end.
        let idle = self.reading == Reading::Head || self.answered;
        if idle && self.until.is_none() {
            let wait = if self.reused || self.answered {
                self.limits.idle
            } else {
                self.limits.head_within
            };
            self.until = after(now, wait);
        }
        match self.reading {
            Reading::Length(0) if self.answered => self.until,
            Reading::Done | Reading::Length(0) | Reading::Closed | Reading::Switched => None,
            _ => self.until,
        }
    }

    /// The [deadline](Self::deadline) has come. Tells the peer, if it had begun with a request,
    /// and closes the connection.
    pub fn time_out(&mut self, out: &mut Vec<u8>, date: SystemTime) {
        self.refuse(out, date, Status::REQUEST_TIMEOUT);
    }

    /// Whether a complete request waits for its response, so that no input is used.
    #[must_use]
    pub fn waits(&self) -> bool {
        self.reading == Reading::Done
    }

    /// Whether the connection is to be closed, after what was written.
    #[must_use]
    pub fn closes(&self) -> bool {
        self.reading == Reading::Closed
    }
}

fn after(now: Instant, duration: Duration) -> Option<Instant> {
    now.checked_add(duration)
}

fn is(name: &str, other: &str) -> bool {
    name.eq_ignore_ascii_case(other)
}

/// Whether these can be a response's fields.
fn check(fields: &[(&str, &str)]) -> Result<(), Misuse> {
    const OWN: [&str; 4] = ["connection", "content-length", "date", "transfer-encoding"];
    let right = fields.iter().all(|(name, value)| {
        request::is_token(name.as_bytes())
            && request::is_value(value.as_bytes())
            && !OWN.iter().any(|own| is(name, own))
    });
    if right { Ok(()) } else { Err(Misuse::Field) }
}

fn start(out: &mut Vec<u8>, status: Status) {
    let reason = match status {
        Status(101) => "Switching Protocols",
        status => status.reason(),
    };
    // Writing to a `Vec` does not fail.
    let _ = write!(out, "HTTP/1.1 {:03} {reason}\r\n", status.0);
}

fn put(out: &mut Vec<u8>, name: &str, value: &str) {
    for part in [name, ": ", value, "\r\n"] {
        out.extend_from_slice(part.as_bytes());
    }
}
