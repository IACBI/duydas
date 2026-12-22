//! Both ends of an HTTP/1.1 connection (RFC 9110, RFC 9112; ADR 0059, ADR 0063).
//!
//! [`Connection`] is the server's: it takes the bytes that came and gives [`Event`]s, and writes
//! responses as bytes. It knows neither sockets nor clocks, so it runs over the
//! [event loop](crate::server), with or without TLS in between, and in tests without either.
//! [`client`] has the other end, which is made the same way.
//!
//! It is strict. Request smuggling lives on two programs that read the same bytes as different
//! requests. So what others may read in another way is refused where the standard allows it, and
//! the connection closed: both a length and a transfer coding, a length given twice, lines that
//! end in a bare line feed, folded lines. A client refuses the same of a response, and there more
//! than the standard does (ADR 0063).

use std::fmt;
use std::time::Duration;

pub use connection::{Connection, Event};
pub use request::{Body, Fields, Request, Version};

mod body;
pub mod client;
mod connection;
mod date;
mod request;
#[cfg(test)]
mod tests;

/// A response's status code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Status(pub u16);

impl Status {
    pub const OK: Self = Self(200);
    pub const CREATED: Self = Self(201);
    pub const ACCEPTED: Self = Self(202);
    pub const NO_CONTENT: Self = Self(204);
    pub const NOT_MODIFIED: Self = Self(304);
    pub const BAD_REQUEST: Self = Self(400);
    pub const UNAUTHORIZED: Self = Self(401);
    pub const FORBIDDEN: Self = Self(403);
    pub const NOT_FOUND: Self = Self(404);
    pub const METHOD_NOT_ALLOWED: Self = Self(405);
    pub const REQUEST_TIMEOUT: Self = Self(408);
    pub const CONFLICT: Self = Self(409);
    pub const CONTENT_TOO_LARGE: Self = Self(413);
    pub const URI_TOO_LONG: Self = Self(414);
    pub const UNSUPPORTED_MEDIA_TYPE: Self = Self(415);
    pub const EXPECTATION_FAILED: Self = Self(417);
    pub const UPGRADE_REQUIRED: Self = Self(426);
    pub const TOO_MANY_REQUESTS: Self = Self(429);
    pub const FIELDS_TOO_LARGE: Self = Self(431);
    pub const INTERNAL_SERVER_ERROR: Self = Self(500);
    pub const NOT_IMPLEMENTED: Self = Self(501);
    pub const SERVICE_UNAVAILABLE: Self = Self(503);
    pub const VERSION_NOT_SUPPORTED: Self = Self(505);

    /// What the code means, for a person who reads the response. Empty for a code that is not
    /// among the constants.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::OK => "OK",
            Self::CREATED => "Created",
            Self::ACCEPTED => "Accepted",
            Self::NO_CONTENT => "No Content",
            Self::NOT_MODIFIED => "Not Modified",
            Self::BAD_REQUEST => "Bad Request",
            Self::UNAUTHORIZED => "Unauthorized",
            Self::FORBIDDEN => "Forbidden",
            Self::NOT_FOUND => "Not Found",
            Self::METHOD_NOT_ALLOWED => "Method Not Allowed",
            Self::REQUEST_TIMEOUT => "Request Timeout",
            Self::CONFLICT => "Conflict",
            Self::CONTENT_TOO_LARGE => "Content Too Large",
            Self::URI_TOO_LONG => "URI Too Long",
            Self::UNSUPPORTED_MEDIA_TYPE => "Unsupported Media Type",
            Self::EXPECTATION_FAILED => "Expectation Failed",
            Self::UPGRADE_REQUIRED => "Upgrade Required",
            Self::TOO_MANY_REQUESTS => "Too Many Requests",
            Self::FIELDS_TOO_LARGE => "Request Header Fields Too Large",
            Self::INTERNAL_SERVER_ERROR => "Internal Server Error",
            Self::NOT_IMPLEMENTED => "Not Implemented",
            Self::SERVICE_UNAVAILABLE => "Service Unavailable",
            Self::VERSION_NOT_SUPPORTED => "HTTP Version Not Supported",
            _ => "",
        }
    }
}

/// Why a message was refused. The connection cannot go on after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// It is not HTTP, or can be read in more than one way. Says what is wrong.
    Malformed(&'static str),
    /// Its first line alone is over the limit of a head.
    TargetTooLong,
    /// Its head, or what comes with its body's chunks, is over a limit.
    FieldsTooLarge,
    /// Its body is over the limit.
    BodyTooLarge,
    /// It expects something other than `100-continue`.
    Expectation,
    /// It asks for a tunnel, or its body has another transfer coding before `chunked`.
    NotImplemented,
    /// It is neither HTTP/1.1 nor HTTP/1.0.
    Version,
}

impl Error {
    /// The status to answer a request with. For a response, it means nothing.
    #[must_use]
    pub fn status(self) -> Status {
        match self {
            Self::Malformed(_) => Status::BAD_REQUEST,
            Self::TargetTooLong => Status::URI_TOO_LONG,
            Self::FieldsTooLarge => Status::FIELDS_TOO_LARGE,
            Self::BodyTooLarge => Status::CONTENT_TOO_LARGE,
            Self::Expectation => Status::EXPECTATION_FAILED,
            Self::NotImplemented => Status::NOT_IMPLEMENTED,
            Self::Version => Status::VERSION_NOT_SUPPORTED,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed HTTP: {what}"),
            Self::TargetTooLong => f.write_str("the request's target is too long"),
            Self::FieldsTooLarge => f.write_str("the fields are too large"),
            Self::BodyTooLarge => f.write_str("the body is too large"),
            Self::Expectation => f.write_str("an expectation other than 100-continue"),
            Self::NotImplemented => f.write_str("a tunnel, or an unknown transfer coding"),
            Self::Version => f.write_str("a version of HTTP other than 1.1 and 1.0"),
        }
    }
}

impl std::error::Error for Error {}

/// A message that cannot be written. The call wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misuse {
    /// For a server, there is no request to answer, or it was answered. For a client, the one
    /// before is not done, none was begun, or the connection takes no more.
    NoRequest,
    /// The status is none of a final response, or the peer did not offer the protocol.
    Status,
    /// The method, the host or the target cannot be asked for.
    Target,
    /// A field's name or value has characters it may not have, such as the end of a line, or it
    /// is one that the connection writes itself or does not support.
    Field,
    /// The body is longer or shorter than was said, or may not be there.
    Length,
}

impl fmt::Display for Misuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoRequest => "there is no request to answer or to go on with, or another waits",
            Self::Status => "this status or protocol cannot answer the request",
            Self::Target => "a method, host or target that cannot be asked for",
            Self::Field => "a field that a message may not have",
            Self::Length => "the body does not have the length that was said",
        })
    }
}

impl std::error::Error for Misuse {}

/// What a [`Connection`] takes from its peer.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Bytes of a request's head. The connection needs as much input at once, so what carries it
    /// has to keep more ([`Options::unread`](crate::server::Options::unread)). As many again may
    /// come as a chunked body's extensions and trailers, which are thrown away.
    pub head: usize,
    /// Fields in a request's head.
    pub fields: usize,
    /// Bytes of a request's body. [`Connection::limit_body`] changes it for one request.
    pub body: u64,
    /// How long a request's head may take.
    pub head_within: Duration,
    /// How long a peer may take for each 16 KiB of a body, or for the last of it.
    pub body_within: Duration,
    /// How long a connection may wait for its next request.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            head: 16 * 1024,
            fields: 100,
            body: 1024 * 1024,
            head_within: Duration::from_secs(10),
            body_within: Duration::from_secs(30),
            idle: Duration::from_secs(75),
        }
    }
}

fn is(name: &str, other: &str) -> bool {
    name.eq_ignore_ascii_case(other)
}

fn put(out: &mut Vec<u8>, name: &str, value: &str) {
    for part in [name, ": ", value, "\r\n"] {
        out.extend_from_slice(part.as_bytes());
    }
}

/// Whether these can be a message's fields, `own` being those that the connection writes.
fn check(fields: &[(&str, &str)], own: &[&str]) -> Result<(), Misuse> {
    let right = fields.iter().all(|(name, value)| {
        request::is_token(name.as_bytes())
            && request::is_value(value.as_bytes())
            && !own.iter().any(|own| is(name, own))
    });
    if right { Ok(()) } else { Err(Misuse::Field) }
}

/// Writes some of a chunked body. An empty chunk would be the last, so nothing is written then.
fn chunk(out: &mut Vec<u8>, piece: &[u8]) {
    if !piece.is_empty() {
        out.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\r\n");
    }
}
