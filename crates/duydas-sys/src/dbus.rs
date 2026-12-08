//! A small D-Bus client, for what the app asks of the Linux desktop (ADR 0040): connecting to
//! the session bus, calling methods, and receiving replies and signals.
//!
//! Everything read is checked: a message that breaks the protocol ends the connection.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;

/// The largest message taken, far above what the app asks for.
const MAX_MESSAGE: usize = 1 << 20;
/// The longest line taken while authenticating.
const MAX_LINE: usize = 4096;
/// How many variants may hold each other.
const MAX_NESTING: usize = 8;

pub(crate) const METHOD_CALL: u8 = 1;
pub(crate) const METHOD_RETURN: u8 = 2;
#[cfg(test)]
pub(crate) const ERROR: u8 = 3;
pub(crate) const SIGNAL: u8 = 4;

/// Set on calls whose reply nobody waits for.
const NO_REPLY_EXPECTED: u8 = 1;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
#[cfg(test)]
const FIELD_SENDER: u8 = 7;
const FIELD_SIGNATURE: u8 = 8;

/// The bus itself.
pub(crate) const BUS: Target<'static> = Target {
    name: "org.freedesktop.DBus",
    path: "/org/freedesktop/DBus",
    interface: "org.freedesktop.DBus",
};

/// An interface of an object of a program on the bus.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target<'a> {
    pub(crate) name: &'a str,
    pub(crate) path: &'a str,
    pub(crate) interface: &'a str,
}

/// Connects to the user's session bus, without authenticating yet.
pub(crate) fn session() -> io::Result<UnixStream> {
    match std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(address) if !address.is_empty() => connect(&address),
        _ => {
            let dir = std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|dir| Path::new(dir).is_absolute())
                .ok_or(io::ErrorKind::NotFound)?;
            UnixStream::connect(Path::new(&dir).join("bus"))
        }
    }
}

/// Connects to the first of a list of addresses that answers.
pub(crate) fn connect(addresses: &str) -> io::Result<UnixStream> {
    let mut failure = io::ErrorKind::NotFound.into();
    for address in addresses.split(';') {
        let Some(options) = address.strip_prefix("unix:") else {
            continue;
        };
        for option in options.split(',') {
            let socket = match option.split_once('=') {
                Some(("path", path)) => unescape(path)
                    .and_then(|path| SocketAddr::from_pathname(OsStr::from_bytes(&path)).ok()),
                Some(("abstract", name)) => {
                    unescape(name).and_then(|name| SocketAddr::from_abstract_name(name).ok())
                }
                _ => None,
            };
            let Some(socket) = socket else {
                continue;
            };
            match UnixStream::connect_addr(&socket) {
                Ok(stream) => return Ok(stream),
                Err(error) => failure = error,
            }
        }
    }
    Err(failure)
}

/// Undoes the `%xx` escapes of an address.
fn unescape(value: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let [high, low, tail @ ..] = rest else {
            return None;
        };
        let digit = |b: u8| char::from(b).to_digit(16);
        bytes.push(u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()?);
        rest = tail;
    }
    Some(bytes)
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// A connection to a bus that knows this program.
#[derive(Debug)]
pub(crate) struct Connection {
    stream: UnixStream,
    serial: u32,
}

impl Connection {
    /// Authenticates and joins the bus. The reply to joining arrives as a message like others.
    pub(crate) fn open(mut stream: UnixStream) -> io::Result<Self> {
        // The kernel tells the bus who this is, so no user name is sent.
        stream.write_all(b"\0AUTH EXTERNAL\r\nDATA\r\n")?;
        loop {
            let line = read_line(&mut stream)?;
            if line.starts_with(b"OK") {
                break;
            }
            if !line.starts_with(b"DATA") {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        stream.write_all(b"BEGIN\r\n")?;
        let mut connection = Self { stream, serial: 0 };
        connection.call(BUS, "Hello", &Body::default())?;
        Ok(connection)
    }

    /// Calls a method and returns the call's serial, which its reply carries.
    pub(crate) fn call(
        &mut self,
        target: Target<'_>,
        member: &str,
        body: &Body,
    ) -> io::Result<u32> {
        self.send(METHOD_CALL, 0, &call_fields(target, member), body)
    }

    /// Calls a method nobody waits for.
    pub(crate) fn notify(
        &mut self,
        target: Target<'_>,
        member: &str,
        body: &Body,
    ) -> io::Result<()> {
        let fields = call_fields(target, member);
        self.send(METHOD_CALL, NO_REPLY_EXPECTED, &fields, body)?;
        Ok(())
    }

    fn send(
        &mut self,
        kind: u8,
        flags: u8,
        fields: &[(u8, Field<'_>)],
        body: &Body,
    ) -> io::Result<u32> {
        // Serials are never zero.
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        let bytes = encode(kind, flags, self.serial, fields, body)?;
        self.stream.write_all(&bytes)?;
        Ok(self.serial)
    }

    /// The next message, waiting for it.
    pub(crate) fn receive(&mut self) -> io::Result<Message> {
        let mut bytes = vec![0; 16];
        self.stream.read_exact(&mut bytes)?;
        let start = Start::parse(&bytes).ok_or_else(invalid)?;
        bytes.resize(start.total, 0);
        self.stream.read_exact(&mut bytes[16..])?;
        Message::parse(&start, &bytes).ok_or_else(invalid)
    }
}

/// One line the bus sent while authenticating, without its end.
fn read_line(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    // A byte at a time: what follows the line is not read.
    while !line.ends_with(b"\r\n") {
        if line.len() == MAX_LINE {
            return Err(invalid());
        }
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    Ok(line)
}

#[derive(Debug, Clone, Copy)]
enum Field<'a> {
    Path(&'a str),
    Str(&'a str),
    Signature(&'a str),
    #[cfg(test)]
    U32(u32),
}

fn call_fields<'a>(target: Target<'a>, member: &'a str) -> [(u8, Field<'a>); 4] {
    [
        (FIELD_PATH, Field::Path(target.path)),
        (FIELD_INTERFACE, Field::Str(target.interface)),
        (FIELD_MEMBER, Field::Str(member)),
        (FIELD_DESTINATION, Field::Str(target.name)),
    ]
}

/// The arguments of a message.
#[derive(Debug, Default)]
pub(crate) struct Body {
    signature: String,
    data: Vec<u8>,
}

impl Body {
    pub(crate) fn str(mut self, text: &str) -> Self {
        self.signature.push('s');
        put_str(&mut self.data, text);
        self
    }

    #[cfg(test)]
    pub(crate) fn u32(mut self, value: u32) -> Self {
        self.signature.push('u');
        put_u32(&mut self.data, value);
        self
    }

    /// A number inside as many variants as `depth`.
    #[cfg(test)]
    pub(crate) fn variant(mut self, depth: usize, value: u32) -> Self {
        self.signature.push('v');
        for level in 1..=depth {
            put_signature(&mut self.data, if level == depth { "u" } else { "v" });
        }
        put_u32(&mut self.data, value);
        self
    }
}

fn pad(data: &mut Vec<u8>, to: usize) {
    data.resize(data.len().next_multiple_of(to), 0);
}

fn put_u32(data: &mut Vec<u8>, value: u32) {
    pad(data, 4);
    data.extend(value.to_le_bytes());
}

fn put_str(data: &mut Vec<u8>, text: &str) {
    // A message too long to send is refused as a whole, by `encode`.
    put_u32(data, u32::try_from(text.len()).unwrap_or(u32::MAX));
    data.extend(text.as_bytes());
    data.push(0);
}

fn put_signature(data: &mut Vec<u8>, signature: &str) {
    data.push(u8::try_from(signature.len()).unwrap_or(u8::MAX));
    data.extend(signature.as_bytes());
    data.push(0);
}

fn encode(
    kind: u8,
    flags: u8,
    serial: u32,
    fields: &[(u8, Field<'_>)],
    body: &Body,
) -> io::Result<Vec<u8>> {
    if body.data.len() > MAX_MESSAGE || body.signature.len() > 255 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut data = vec![b'l', kind, flags, 1];
    put_u32(
        &mut data,
        u32::try_from(body.data.len()).unwrap_or(u32::MAX),
    );
    put_u32(&mut data, serial);
    // The length of the fields, known once they are written.
    put_u32(&mut data, 0);
    let signature = (!body.signature.is_empty())
        .then_some((FIELD_SIGNATURE, Field::Signature(&body.signature)));
    for (code, field) in fields.iter().copied().chain(signature) {
        pad(&mut data, 8);
        data.push(code);
        match field {
            Field::Path(text) => {
                put_signature(&mut data, "o");
                put_str(&mut data, text);
            }
            Field::Str(text) => {
                put_signature(&mut data, "s");
                put_str(&mut data, text);
            }
            Field::Signature(text) => {
                put_signature(&mut data, "g");
                put_signature(&mut data, text);
            }
            #[cfg(test)]
            Field::U32(value) => {
                put_signature(&mut data, "u");
                put_u32(&mut data, value);
            }
        }
    }
    let length = u32::try_from(data.len() - 16).unwrap_or(u32::MAX);
    data[12..16].copy_from_slice(&length.to_le_bytes());
    pad(&mut data, 8);
    data.extend(&body.data);
    Ok(data)
}

/// What a message's first 16 bytes say.
#[derive(Debug)]
struct Start {
    big_endian: bool,
    kind: u8,
    /// Where the header's fields end.
    fields: usize,
    /// Where the body starts.
    body: usize,
    /// The message's length.
    total: usize,
}

impl Start {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let big_endian = match bytes.first()? {
            b'l' => false,
            b'B' => true,
            _ => return None,
        };
        let mut reader = Reader {
            data: bytes,
            at: 1,
            big_endian,
        };
        let kind = reader.u8()?;
        let _flags = reader.u8()?;
        if reader.u8()? != 1 {
            return None;
        }
        let body_length = usize::try_from(reader.u32()?).ok()?;
        let _serial = reader.u32()?;
        let fields_length = usize::try_from(reader.u32()?).ok()?;
        if body_length > MAX_MESSAGE || fields_length > MAX_MESSAGE {
            return None;
        }
        let fields = 16 + fields_length;
        let body = fields.next_multiple_of(8);
        Some(Self {
            big_endian,
            kind,
            fields,
            body,
            total: body + body_length,
        })
    }
}

/// A message from the bus.
#[derive(Debug, Default)]
pub(crate) struct Message {
    pub(crate) kind: u8,
    /// The serial of the call this answers.
    pub(crate) reply_to: Option<u32>,
    pub(crate) interface: Option<String>,
    pub(crate) member: Option<String>,
    pub(crate) error: Option<String>,
    #[cfg(test)]
    pub(crate) sender: Option<String>,
    #[cfg(test)]
    pub(crate) serial: u32,
    signature: String,
    body: Vec<u8>,
    big_endian: bool,
}

impl Message {
    fn parse(start: &Start, bytes: &[u8]) -> Option<Self> {
        let mut message = Self {
            kind: start.kind,
            big_endian: start.big_endian,
            body: bytes.get(start.body..start.total)?.to_vec(),
            ..Self::default()
        };
        let mut reader = Reader {
            data: bytes.get(..start.fields)?,
            at: 16,
            big_endian: start.big_endian,
        };
        #[cfg(test)]
        {
            let mut reader = Reader { at: 8, ..reader };
            message.serial = reader.u32()?;
        }
        while reader.at < start.fields {
            reader.align(8)?;
            let code = reader.u8()?;
            match (code, reader.signature()?) {
                (FIELD_INTERFACE, "s") => message.interface = Some(reader.str()?.to_owned()),
                (FIELD_MEMBER, "s") => message.member = Some(reader.str()?.to_owned()),
                (FIELD_ERROR_NAME, "s") => message.error = Some(reader.str()?.to_owned()),
                #[cfg(test)]
                (FIELD_SENDER, "s") => message.sender = Some(reader.str()?.to_owned()),
                (FIELD_REPLY_SERIAL, "u") => message.reply_to = Some(reader.u32()?),
                (FIELD_SIGNATURE, "g") => reader.signature()?.clone_into(&mut message.signature),
                // Fields of no interest, and those of protocols to come.
                (_, kind) => reader.skip(kind)?,
            }
        }
        Some(message)
    }

    /// The arguments, if their types are these.
    pub(crate) fn body(&self, signature: &str) -> Option<Reader<'_>> {
        (self.signature == signature).then_some(Reader {
            data: &self.body,
            at: 0,
            big_endian: self.big_endian,
        })
    }

    pub(crate) fn is_signal(&self, interface: &str, member: &str) -> bool {
        self.kind == SIGNAL
            && self.interface.as_deref() == Some(interface)
            && self.member.as_deref() == Some(member)
    }
}

/// Reads values in order. Positions count from the start of the message or of its body, which
/// is aligned for every type.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    big_endian: bool,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(length)?;
        let bytes = self.data.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    fn align(&mut self, to: usize) -> Option<()> {
        self.take(self.at.next_multiple_of(to) - self.at)?;
        Some(())
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.align(4)?;
        let bytes = self.take(4)?.try_into().ok()?;
        Some(if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }

    pub(crate) fn str(&mut self) -> Option<&'a str> {
        let length = usize::try_from(self.u32()?).ok()?;
        self.text(length)
    }

    fn signature(&mut self) -> Option<&'a str> {
        let length = usize::from(self.u8()?);
        self.text(length)
    }

    /// Text of this many bytes, and the NUL after it.
    fn text(&mut self, length: usize) -> Option<&'a str> {
        let bytes = self.take(length)?;
        if self.u8()? != 0 {
            return None;
        }
        str::from_utf8(bytes).ok()
    }

    /// A number in a variant, or in a variant in a variant and so on.
    pub(crate) fn variant_u32(&mut self) -> Option<u32> {
        for _ in 0..MAX_NESTING {
            match self.signature()? {
                "u" => return self.u32(),
                "v" => {}
                _ => return None,
            }
        }
        None
    }

    /// Passes a value of a basic type, as every header field has.
    fn skip(&mut self, kind: &str) -> Option<()> {
        let size = match kind {
            "s" | "o" => {
                self.str()?;
                return Some(());
            }
            "g" => {
                self.signature()?;
                return Some(());
            }
            "y" => 1,
            "n" | "q" => 2,
            "b" | "i" | "u" | "h" => 4,
            "x" | "t" | "d" => 8,
            _ => return None,
        };
        self.align(size)?;
        self.take(size)?;
        Some(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
