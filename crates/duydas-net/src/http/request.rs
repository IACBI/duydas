//! Reading a request's head (RFC 9112 §2 to §6).

use std::fmt;

use super::Error;

/// The version of HTTP that a message came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    Http10,
    /// Or a later 1.x, which is read as it.
    Http11,
}

/// What a message's head says of its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// There is none.
    None,
    /// It has so many bytes.
    Length(u64),
    /// Its length is not known yet.
    Chunked,
    /// It ends with the connection. Only a response's can.
    UntilClose,
}

/// A request's head.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    /// `GET`, for example. It is case-sensitive.
    pub method: &'a str,
    /// Begins with `/`, or is `*` for an `OPTIONS` request on the whole server. It is as the peer
    /// sent it, so anything in it may be percent-encoded, with two hexadecimal digits after each
    /// `%`.
    pub path: &'a str,
    /// What follows the first `?`, as the peer sent it.
    pub query: Option<&'a str>,
    /// The host the peer wanted, and maybe a port. Empty if it said none.
    pub host: &'a str,
    pub version: Version,
    pub fields: Fields<'a>,
    pub body: Body,
}

impl<'a> Request<'a> {
    /// Whether the peer offers to go on with this protocol on the connection.
    #[must_use]
    pub fn offers(&self, protocol: &str) -> bool {
        self.offered()
            .any(|offered| offered.eq_ignore_ascii_case(protocol))
    }

    pub(super) fn offered(&self) -> impl Iterator<Item = &'a str> {
        let does = self.version == Version::Http11 && self.fields.lists("connection", "upgrade");
        self.fields
            .all("upgrade")
            .filter(move |_| does)
            .flat_map(entries)
            .filter_map(|protocol| std::str::from_utf8(protocol).ok())
    }
}

impl fmt::Debug for Request<'_> {
    /// Without the query, which may have secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("host", &self.host)
            .field("version", &self.version)
            .field("fields", &self.fields)
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

/// The fields of a message's head.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fields<'a> {
    /// Lines that were looked at, each with its end.
    lines: &'a [u8],
}

impl<'a> Fields<'a> {
    /// Every field's name, as the peer wrote it, and value, in order. A value may have bytes
    /// that are not text.
    pub fn iter(&self) -> impl Iterator<Item = (&'a str, &'a [u8])> + use<'a> {
        lines(self.lines).filter_map(split)
    }

    /// The values of every field of this name, whatever its case.
    pub fn all(&self, name: &str) -> impl Iterator<Item = &'a [u8]> {
        self.iter()
            .filter(move |(other, _)| other.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// The value of the only field of this name. `None` also if there are several, as it is not
    /// clear then which of them counts, or if the value is not ASCII.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&'a str> {
        let mut values = self.all(name);
        let value = values.next()?;
        if values.next().is_some() || !value.is_ascii() {
            return None;
        }
        std::str::from_utf8(value).ok()
    }

    /// Whether the fields of this name, which hold comma-separated lists, have this entry,
    /// whatever its case.
    #[must_use]
    pub fn lists(&self, name: &str, entry: &str) -> bool {
        self.all(name)
            .flat_map(entries)
            .any(|other| other.eq_ignore_ascii_case(entry.as_bytes()))
    }
}

impl fmt::Debug for Fields<'_> {
    /// Without the values: they may be secrets, such as `Authorization`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(name, _)| name))
            .finish()
    }
}

/// What the connection needs to know of a request, besides the request itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Wishes {
    /// The peer sends nothing after it.
    pub(super) close: bool,
    /// The peer waits to be told to send the body.
    pub(super) proceed: bool,
    /// The peer may offer other protocols.
    pub(super) upgrade: bool,
}

/// Reads a head, which ends with its empty line.
pub(super) fn parse<'a>(head: &'a [u8], most: usize) -> Result<(Request<'a>, Wishes), Error> {
    let (line, fields) = first_line(head)?;
    let (method, target, version) = request_line(line)?;

    let mut host = None;
    let mut upgrade = false;
    let framing = framing(&fields, most, |name, value| {
        if name.eq_ignore_ascii_case("host") {
            let value = Some(value).filter(|value| is_host(value));
            let value = value.and_then(|value| std::str::from_utf8(value).ok());
            let value = value.ok_or(Error::Malformed("a host that is none"))?;
            if host.replace(value).is_some() {
                return Err(Error::Malformed("more than one host"));
            }
        }
        upgrade |= name.eq_ignore_ascii_case("upgrade");
        Ok(())
    })?;
    if version == Version::Http11 && host.is_none() {
        return Err(Error::Malformed("no host"));
    }
    let body = match framing.length(&fields, version)? {
        None | Some(Body::Length(0)) => Body::None,
        Some(body) => body,
    };

    let mut proceed = false;
    if version == Version::Http11 {
        for entry in fields.all("expect").flat_map(entries) {
            if !entry.eq_ignore_ascii_case(b"100-continue") {
                return Err(Error::Expectation);
            }
            proceed = body != Body::None;
        }
    }

    let target = self::target(method, target)?;
    let request = Request {
        method,
        path: target.path,
        query: target.query,
        // The target's host counts if it has one (RFC 9112 §3.2.2).
        host: target.host.or(host).unwrap_or_default(),
        version,
        fields,
        body,
    };
    let wishes = Wishes {
        close: version == Version::Http10 || fields.lists("connection", "close"),
        proceed,
        upgrade: upgrade && body == Body::None,
    };
    Ok((request, wishes))
}

/// A head's first line, and its fields.
pub(super) fn first_line(head: &[u8]) -> Result<(&[u8], Fields<'_>), Error> {
    const WRONG: Error = Error::Malformed("no first line");
    let end = head.windows(2).position(|end| end == b"\r\n");
    let end = end.ok_or(WRONG)?;
    // An empty line alone is no head.
    let lines = head.get(end + 2..head.len() - 2).ok_or(WRONG)?;
    Ok((&head[..end], Fields { lines }))
}

/// What a head's fields say of where the body ends.
pub(super) struct Framing {
    length: Option<u64>,
    coded: bool,
}

/// Looks at every field of a head, and shows each to `also`.
pub(super) fn framing<'a>(
    fields: &Fields<'a>,
    most: usize,
    mut also: impl FnMut(&'a str, &'a [u8]) -> Result<(), Error>,
) -> Result<Framing, Error> {
    let mut count = 0;
    let mut length = None;
    let mut coded = false;
    for line in lines(fields.lines) {
        count += 1;
        if count > most {
            return Err(Error::FieldsTooLarge);
        }
        let (name, value) = field(line)?;
        if name.eq_ignore_ascii_case("content-length") {
            if length.replace(decimal(value)?).is_some() {
                return Err(Error::Malformed("more than one length"));
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            coded = true;
        }
        also(name, value)?;
    }
    Ok(Framing { length, coded })
}

impl Framing {
    /// How the body is framed, if the fields say so.
    pub(super) fn length(
        &self,
        fields: &Fields<'_>,
        version: Version,
    ) -> Result<Option<Body>, Error> {
        if !self.coded {
            return Ok(self.length.map(Body::Length));
        }
        if version == Version::Http10 {
            return Err(Error::Malformed("a transfer coding in HTTP/1.0"));
        }
        if self.length.is_some() {
            return Err(Error::Malformed("both a length and a transfer coding"));
        }
        chunked(fields)?;
        Ok(Some(Body::Chunked))
    }
}

/// Whether the body is only chunked, which is the one transfer coding known here.
fn chunked(fields: &Fields<'_>) -> Result<(), Error> {
    let is_chunked = |coding: &[u8]| coding.eq_ignore_ascii_case(b"chunked");
    let count = || fields.all("transfer-encoding").flat_map(entries);
    if !count().last().is_some_and(is_chunked) {
        return Err(Error::Malformed("a body without an end"));
    }
    match (count().count(), count().filter(|c| is_chunked(c)).count()) {
        (1, 1) => Ok(()),
        (_, 1) => Err(Error::NotImplemented),
        _ => Err(Error::Malformed("chunked more than once")),
    }
}

/// Looks at a line of a trailer section, which is thrown away.
pub(super) fn trailer(line: &[u8]) -> Result<(), Error> {
    field(line).map(drop)
}

fn request_line(line: &[u8]) -> Result<(&str, &str, Version), Error> {
    const WRONG: Error = Error::Malformed("not a request line");
    let line = std::str::from_utf8(line).map_err(|_| WRONG)?;
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(WRONG);
    };
    if !is_token(method.as_bytes()) {
        return Err(Error::Malformed("a method that is none"));
    }
    let version = self::version(version.as_bytes())?.ok_or(WRONG)?;
    Ok((method, target, version))
}

/// The version that is written so. `None` if it is none.
pub(super) fn version(version: &[u8]) -> Result<Option<Version>, Error> {
    match version {
        b"HTTP/1.0" => Ok(Some(Version::Http10)),
        [b'H', b'T', b'T', b'P', b'/', b'1', b'.', b'1'..=b'9'] => Ok(Some(Version::Http11)),
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit() =>
        {
            Err(Error::Version)
        }
        _ => Ok(None),
    }
}

struct Target<'a> {
    host: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
}

/// Reads a request's target in each of its forms (RFC 9112 §3.2).
fn target<'a>(method: &str, target: &'a str) -> Result<Target<'a>, Error> {
    const WRONG: Error = Error::Malformed("a target that is none");
    if method == "CONNECT" {
        return Err(Error::NotImplemented);
    }
    if target == "*" && method == "OPTIONS" {
        return Ok(Target {
            host: None,
            path: target,
            query: None,
        });
    }
    let (host, rest) = if target.starts_with('/') {
        (None, target)
    } else {
        let (scheme, rest) = target.split_once("://").ok_or(WRONG)?;
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(WRONG);
        }
        let (host, rest) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        if host.is_empty() || !is_host(host.as_bytes()) {
            return Err(WRONG);
        }
        (Some(host), rest)
    };
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    if !is_path(path.as_bytes()) || !is_query(query.unwrap_or_default().as_bytes()) {
        return Err(WRONG);
    }
    let path = match path {
        "" if method == "OPTIONS" && query.is_none() => "*",
        "" => "/",
        path => path,
    };
    Ok(Target { host, path, query })
}

/// The lines of a section, each of which ends with CR LF.
fn lines(section: &[u8]) -> impl Iterator<Item = &[u8]> {
    // Only line feeds that end a line are there: whoever found the section's end looked.
    section
        .split_inclusive(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r\n").unwrap_or(line))
}

/// Reads a field's line. Whitespace before the colon or in front of the name, which would
/// continue the line before, is an error, as it is no part of a name.
fn field(line: &[u8]) -> Result<(&str, &[u8]), Error> {
    const WRONG: Error = Error::Malformed("a field that is none");
    let (name, value) = split(line).ok_or(WRONG)?;
    if !is_token(name.as_bytes()) || !is_value(value) {
        return Err(WRONG);
    }
    Ok((name, value))
}

/// A field's name and value, which are looked at only once, when the head is read.
fn split(line: &[u8]) -> Option<(&str, &[u8])> {
    let colon = line.iter().position(|byte| *byte == b':')?;
    let name = std::str::from_utf8(&line[..colon]).ok()?;
    Some((name, trim(&line[colon + 1..])))
}

/// The entries of a comma-separated list. Empty ones do not count (RFC 9110 §5.6.1).
fn entries(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    list.split(|byte| *byte == b',')
        .map(trim)
        .filter(|entry| !entry.is_empty())
}

fn trim(mut value: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] | [rest @ .., b' ' | b'\t'] = value {
        value = rest;
    }
    value
}

/// Whether a client may ask for this at this host.
pub(super) fn is_askable(method: &str, host: &str, target: &str) -> bool {
    is_token(method.as_bytes())
        && !host.is_empty()
        && !host.starts_with(':')
        && is_host(host.as_bytes())
        && (target.starts_with('/') || target == "*")
        && self::target(method, target).is_ok()
}

/// Digits and nothing else: no sign, and no list of lengths that are the same.
fn decimal(value: &[u8]) -> Result<u64, Error> {
    const WRONG: Error = Error::Malformed("a length that is none");
    if value.is_empty() {
        return Err(WRONG);
    }
    value.iter().try_fold(0_u64, |number, digit| {
        if !digit.is_ascii_digit() {
            return Err(WRONG);
        }
        number
            .checked_mul(10)
            .and_then(|number| number.checked_add(u64::from(digit - b'0')))
            .ok_or(Error::BodyTooLarge)
    })
}

pub(super) fn is_token(name: &[u8]) -> bool {
    !name.is_empty()
        && name.iter().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Without control characters, among which are the ends of lines. It may have whitespace around
/// it.
pub(super) fn is_value(value: &[u8]) -> bool {
    value
        .iter()
        .all(|byte| *byte == b'\t' || (*byte >= b' ' && *byte != 0x7F))
}

/// A host's name or address, and maybe a port (RFC 3986 §3.2). It may be empty.
fn is_host(host: &[u8]) -> bool {
    let is_port = |rest: &[u8]| match rest {
        [] => true,
        [b':', port @ ..] => port.iter().all(u8::is_ascii_digit),
        _ => false,
    };
    if let [b'[', rest @ ..] = host {
        let Some(end) = rest.iter().position(|byte| *byte == b']') else {
            return false;
        };
        let address = &rest[..end];
        return !address.is_empty()
            && address
                .iter()
                .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'))
            && is_port(&rest[end + 1..]);
    }
    let end = host.iter().position(|byte| *byte == b':');
    let (name, port) = host.split_at(end.unwrap_or(host.len()));
    is_encoded(name, |_| false) && is_port(port)
}

/// What a path may have (RFC 3986 §3.3), and what browsers send in it all the same.
fn is_path(path: &[u8]) -> bool {
    is_encoded(path, |byte| {
        matches!(byte, b'/' | b':' | b'@' | b'[' | b']' | b'^' | b'|')
    })
}

/// What a query may have (RFC 3986 §3.4), and what browsers send in it all the same.
fn is_query(query: &[u8]) -> bool {
    is_encoded(query, |byte| {
        matches!(byte, b'/' | b'?' | b':' | b'@')
            || matches!(byte, b'[' | b']' | b'^' | b'|' | b'{' | b'}' | b'`' | b'\\')
    })
}

/// Unreserved characters, subordinate delimiters, percent-encoded bytes and some more.
fn is_encoded(mut text: &[u8], more: impl Fn(u8) -> bool) -> bool {
    while let [byte, rest @ ..] = text {
        text = match (byte, rest) {
            (b'%', [a, b, rest @ ..]) if a.is_ascii_hexdigit() && b.is_ascii_hexdigit() => rest,
            (b'-' | b'.' | b'_' | b'~', _) => rest,
            (b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=', _) => {
                rest
            }
            (byte, _) if byte.is_ascii_alphanumeric() || more(*byte) => rest,
            _ => return false,
        };
    }
    true
}
