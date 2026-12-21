//! The HTTP request that a WebSocket begins with, and its answer (RFC 6455 §4.2).

use std::fmt;
use std::time::SystemTime;

use duydas_sys::crypto;

use crate::http::{self, Body, Misuse, Request, Status};

/// What the server's hash is made with, so that nothing answers by accident (RFC 6455 §1.3).
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Why a request does not become a WebSocket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// It does not ask for one.
    NotAsked,
    /// It asks for another version than 13.
    Version,
    /// It is not a `GET`, has a body, or its key is missing or malformed.
    Malformed,
    /// The answer could not be computed.
    Crypto(crypto::Error),
}

impl Refusal {
    /// Answers the request on its connection, which closes after it. A proxy may believe that there
    /// is a WebSocket now, and pass on without a look what are requests here.
    ///
    /// # Errors
    ///
    /// If it was answered before.
    pub fn respond(
        self,
        http: &mut http::Connection,
        out: &mut Vec<u8>,
        date: SystemTime,
    ) -> Result<(), Misuse> {
        // Which protocol the server wants instead, and in which version (RFC 9110 §15.5.22).
        let wanted = [("Upgrade", "websocket"), ("Sec-WebSocket-Version", "13")];
        let (status, fields) = match self {
            Self::NotAsked | Self::Version => (Status::UPGRADE_REQUIRED, &wanted[..]),
            Self::Malformed => (Status::BAD_REQUEST, &[][..]),
            Self::Crypto(_) => (Status::INTERNAL_SERVER_ERROR, &[][..]),
        };
        http.close_after_response();
        http.respond(out, date, status, fields, b"")
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAsked => f.write_str("the request does not ask for a WebSocket"),
            Self::Version => f.write_str("the request asks for another version of WebSocket"),
            Self::Malformed => f.write_str("the request for a WebSocket is malformed"),
            Self::Crypto(error) => write!(f, "the WebSocket cannot be answered: {error}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// The answer to a request for a WebSocket. It borrows nothing, so it can wait while another
/// thread finds out whether the peer may have one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accept {
    /// The hash of the peer's key, in Base64.
    key: String,
}

/// Looks at a request for a WebSocket. Whether the peer may have one is up to the service.
///
/// A web page can ask for one at any server, and the browser sends that server's cookies along.
/// So a service that knows peers by their cookies has to look at the `Origin` field too
/// (RFC 6455 §10.2).
///
/// # Errors
///
/// See [`Refusal`], which can answer the request.
pub fn accept(request: &Request<'_>) -> Result<Accept, Refusal> {
    if !request.offers("websocket") {
        return Err(Refusal::NotAsked);
    }
    if request.fields.get("sec-websocket-version") != Some("13") {
        return Err(Refusal::Version);
    }
    let key = request.fields.get("sec-websocket-key");
    let key = key.filter(|key| is_key(key.as_bytes()));
    let key = key.ok_or(Refusal::Malformed)?;
    if request.method != "GET" || request.body != Body::None {
        return Err(Refusal::Malformed);
    }
    let hash = crypto::sha1(format!("{key}{GUID}").as_bytes()).map_err(Refusal::Crypto)?;
    Ok(Accept { key: base64(&hash) })
}

impl Accept {
    /// Answers the request it was made from, on its connection. From then on a [`Connection`](super::Connection)
    /// gets what comes, also what came with the request.
    ///
    /// # Errors
    ///
    /// If the connection cannot switch, as the request was answered before.
    pub fn switch(&self, http: &mut http::Connection, out: &mut Vec<u8>) -> Result<(), Misuse> {
        http.switch(out, "websocket", &[("Sec-WebSocket-Accept", &self.key)])
    }
}

/// Whether it is Base64 of 16 bytes: 22 digits and the padding.
fn is_key(key: &[u8]) -> bool {
    key.len() == 24
        && key.strip_suffix(b"==").is_some_and(|digits| {
            digits
                .iter()
                .all(|digit| digit.is_ascii_alphanumeric() || matches!(digit, b'+' | b'/'))
        })
}

/// Base64 with padding (RFC 4648 §4).
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for digit in 0..4 {
            text.push(if digit <= chunk.len() {
                char::from(DIGITS[(bits >> (18 - 6 * digit)) as usize & 63])
            } else {
                '='
            });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_as_in_the_standard() {
        // RFC 4648 §10, and digits from the end of the alphabet.
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (&b"foo"[..2], "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0xFB, 0xEF, 0xFF], "++//"),
        ] {
            assert_eq!(base64(bytes), text);
        }
    }

    #[test]
    fn keys_are_sixteen_bytes() {
        assert!(is_key(b"dGhlIHNhbXBsZSBub25jZQ=="));
        assert!(is_key(b"++++////AAAAzzzz0000gg=="));
        for wrong in [
            "",
            "==",
            "dGhlIHNhbXBsZSBub25jZQ",
            "dGhlIHNhbXBsZSBub25jZQ=",
            "dGhlIHNhbXBsZSBub25jZWE=",
            "dGhlIHNhbXBsZSBub25jZWFh",
            "dGhlIHNhbXBsZSBub25jZWFhYQ==",
            "dGhlIHNhbXBsZSBub25jZ-==",
            "dGhlIHNhbXBsZSBub25j Q==",
            "=GhlIHNhbXBsZSBub25jZQ==",
        ] {
            assert!(!is_key(wrong.as_bytes()), "{wrong:?}");
        }
    }
}
