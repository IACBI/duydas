//! The PulseAudio native protocol, which PulseAudio serves and PipeWire serves too, through
//! pipewire-pulse: frames, tagstructs, and a connection that has said who it is (ADR 0043).
//!
//! Written from PulseAudio's sources (pulsecore/pstream.c, tagstruct.c, protocol-native.c and
//! pulse/introspect.c, stream.c). Everything read is checked: what breaks the protocol ends the
//! connection.

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::super::Error;

/// The protocol version spoken: PulseAudio 15's and pipewire-pulse's.
pub(super) const VERSION: u32 = 35;
/// The oldest version taken: 13 brought the property lists streams are named with.
const OLDEST: u32 = 13;
const VERSION_MASK: u32 = 0xFFFF;

pub(super) const ERROR: u32 = 0;
pub(super) const REPLY: u32 = 2;
pub(super) const CREATE_PLAYBACK_STREAM: u32 = 3;
pub(super) const CREATE_RECORD_STREAM: u32 = 5;
const AUTH: u32 = 8;
const SET_CLIENT_NAME: u32 = 9;
pub(super) const LOOKUP_SINK: u32 = 10;
pub(super) const LOOKUP_SOURCE: u32 = 11;
pub(super) const GET_SERVER_INFO: u32 = 20;
pub(super) const GET_SINK_INFO_LIST: u32 = 22;
pub(super) const GET_SOURCE_INFO_LIST: u32 = 24;
pub(super) const SUBSCRIBE: u32 = 35;
#[cfg(test)]
pub(super) const SET_DEFAULT_SINK: u32 = 44;
#[cfg(test)]
pub(super) const SET_DEFAULT_SOURCE: u32 = 45;
#[cfg(test)]
pub(super) const LOAD_MODULE: u32 = 51;
#[cfg(test)]
pub(super) const UNLOAD_MODULE: u32 = 52;
pub(super) const REQUEST: u32 = 61;
pub(super) const OVERFLOW: u32 = 62;
pub(super) const UNDERFLOW: u32 = 63;
pub(super) const PLAYBACK_STREAM_KILLED: u32 = 64;
pub(super) const RECORD_STREAM_KILLED: u32 = 65;
pub(super) const SUBSCRIBE_EVENT: u32 = 66;
pub(super) const PLAYBACK_STREAM_SUSPENDED: u32 = 76;
pub(super) const RECORD_STREAM_SUSPENDED: u32 = 77;
pub(super) const PLAYBACK_STREAM_MOVED: u32 = 78;
pub(super) const RECORD_STREAM_MOVED: u32 = 79;
pub(super) const PLAYBACK_BUFFER_ATTR_CHANGED: u32 = 94;

/// Error codes (pulse/def.h).
pub(super) const ERR_ACCESS: u32 = 1;
pub(super) const ERR_INVALID: u32 = 3;
pub(super) const ERR_NOENTITY: u32 = 5;
pub(super) const ERR_CONNECTIONREFUSED: u32 = 6;
pub(super) const ERR_KILLED: u32 = 12;
pub(super) const ERR_VERSION: u32 = 17;
pub(super) const ERR_NOTSUPPORTED: u32 = 19;
pub(super) const ERR_BUSY: u32 = 26;

pub(super) const INVALID_INDEX: u32 = u32::MAX;
pub(super) const SAMPLE_FLOAT32LE: u8 = 5;
pub(super) const POSITION_MONO: u8 = 0;
pub(super) const POSITION_FRONT_LEFT: u8 = 1;
pub(super) const POSITION_FRONT_RIGHT: u8 = 2;
pub(super) const VOLUME_NORM: u32 = 0x1_0000;

pub(super) const SUBSCRIPTION_MASK_SINK: u32 = 0x0001;
pub(super) const SUBSCRIPTION_MASK_SOURCE: u32 = 0x0002;
pub(super) const SUBSCRIPTION_MASK_SERVER: u32 = 0x0080;
pub(super) const EVENT_FACILITY_MASK: u32 = 0x000F;
pub(super) const EVENT_SINK: u32 = 0x0000;
pub(super) const EVENT_SOURCE: u32 = 0x0001;
pub(super) const EVENT_SERVER: u32 = 0x0007;
pub(super) const EVENT_TYPE_MASK: u32 = 0x0030;
pub(super) const EVENT_REMOVE: u32 = 0x0020;

const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_U32: u8 = b'L';
const TAG_U8: u8 = b'B';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_ARBITRARY: u8 = b'x';
const TAG_TRUE: u8 = b'1';
const TAG_FALSE: u8 = b'0';
const TAG_USEC: u8 = b'U';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_PROPLIST: u8 = b'P';
const TAG_VOLUME: u8 = b'V';
const TAG_FORMAT_INFO: u8 = b'f';

/// A frame's header: length, channel, a 64-bit offset and flags, each big-endian.
pub(super) const HEADER: usize = 20;
/// The channel of packets, as opposed to a stream's audio.
pub(super) const PACKET: u32 = u32::MAX;
/// Flags in the top byte say the data is in shared memory, which this client never offers.
const SHM_FLAGS: u32 = 0xFF00_0000;
/// The largest frame taken: a list of devices is the largest thing asked for.
const MAX_FRAME: usize = 4 << 20;
/// How long the server has to answer a request.
pub(super) const ANSWER: Duration = Duration::from_secs(5);
const COOKIE: usize = 256;

/// Something the server sent that breaks the protocol.
pub(super) fn broken() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "the sound server broke the protocol",
    )
}

/// Reads a tagstruct, checking each value's type.
#[derive(Debug, Clone)]
pub(super) struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Fails unless everything was read.
    pub(super) fn end(&self) -> io::Result<()> {
        if self.data.is_empty() {
            Ok(())
        } else {
            Err(broken())
        }
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.data.len() < n {
            return Err(broken());
        }
        let (head, rest) = self.data.split_at(n);
        self.data = rest;
        Ok(head)
    }

    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn tag(&mut self, tag: u8) -> io::Result<()> {
        if self.byte()? == tag {
            Ok(())
        } else {
            Err(broken())
        }
    }

    fn raw_u32(&mut self) -> io::Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn raw_u64(&mut self) -> io::Result<u64> {
        Ok((u64::from(self.raw_u32()?) << 32) | u64::from(self.raw_u32()?))
    }

    pub(super) fn u32(&mut self) -> io::Result<u32> {
        self.tag(TAG_U32)?;
        self.raw_u32()
    }

    pub(super) fn u8(&mut self) -> io::Result<u8> {
        self.tag(TAG_U8)?;
        self.byte()
    }

    pub(super) fn usec(&mut self) -> io::Result<u64> {
        self.tag(TAG_USEC)?;
        self.raw_u64()
    }

    pub(super) fn bool(&mut self) -> io::Result<bool> {
        match self.byte()? {
            TAG_TRUE => Ok(true),
            TAG_FALSE => Ok(false),
            _ => Err(broken()),
        }
    }

    /// A string, or `None` for the protocol's null string.
    pub(super) fn string(&mut self) -> io::Result<Option<String>> {
        match self.byte()? {
            TAG_STRING_NULL => Ok(None),
            TAG_STRING => {
                let end = self.data.iter().position(|&b| b == 0).ok_or_else(broken)?;
                let text = self.take(end)?;
                self.take(1)?;
                Ok(Some(String::from_utf8_lossy(text).into_owned()))
            }
            _ => Err(broken()),
        }
    }

    /// Format, channels and rate.
    pub(super) fn sample_spec(&mut self) -> io::Result<(u8, u8, u32)> {
        self.tag(TAG_SAMPLE_SPEC)?;
        Ok((self.byte()?, self.byte()?, self.raw_u32()?))
    }

    pub(super) fn channel_map(&mut self) -> io::Result<&'a [u8]> {
        self.tag(TAG_CHANNEL_MAP)?;
        let n = self.byte()?;
        self.take(usize::from(n))
    }

    pub(super) fn cvolume(&mut self) -> io::Result<()> {
        self.tag(TAG_CVOLUME)?;
        let n = self.byte()?;
        self.take(usize::from(n) * 4).map(drop)
    }

    pub(super) fn volume(&mut self) -> io::Result<u32> {
        self.tag(TAG_VOLUME)?;
        self.raw_u32()
    }

    fn arbitrary(&mut self) -> io::Result<&'a [u8]> {
        self.tag(TAG_ARBITRARY)?;
        let n = self.raw_u32()? as usize;
        self.take(n)
    }

    /// A property list, read past: nothing here needs one's values.
    pub(super) fn proplist(&mut self) -> io::Result<()> {
        self.tag(TAG_PROPLIST)?;
        while self.string()?.is_some() {
            let length = self.u32()?;
            if self.arbitrary()?.len() != length as usize {
                return Err(broken());
            }
        }
        Ok(())
    }

    pub(super) fn format_info(&mut self) -> io::Result<()> {
        self.tag(TAG_FORMAT_INFO)?;
        self.u8()?;
        self.proplist()
    }
}

/// Writes a tagstruct.
#[derive(Debug, Default)]
pub(super) struct Builder(Vec<u8>);

impl Builder {
    pub(super) fn u32(&mut self, value: u32) -> &mut Self {
        self.0.push(TAG_U32);
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(super) fn u8(&mut self, value: u8) -> &mut Self {
        self.0.extend_from_slice(&[TAG_U8, value]);
        self
    }

    pub(super) fn bool(&mut self, value: bool) -> &mut Self {
        self.0.push(if value { TAG_TRUE } else { TAG_FALSE });
        self
    }

    pub(super) fn string(&mut self, value: Option<&str>) -> &mut Self {
        match value {
            Some(text) => {
                self.0.push(TAG_STRING);
                // A NUL would end the string early; none of ours has one.
                self.0.extend(text.bytes().filter(|&b| b != 0));
                self.0.push(0);
            }
            None => self.0.push(TAG_STRING_NULL),
        }
        self
    }

    pub(super) fn sample_spec(&mut self, format: u8, channels: u8, rate: u32) -> &mut Self {
        self.0
            .extend_from_slice(&[TAG_SAMPLE_SPEC, format, channels]);
        self.0.extend_from_slice(&rate.to_be_bytes());
        self
    }

    pub(super) fn channel_map(&mut self, positions: &[u8]) -> &mut Self {
        self.0.push(TAG_CHANNEL_MAP);
        self.0.push(positions.len() as u8);
        self.0.extend_from_slice(positions);
        self
    }

    pub(super) fn cvolume(&mut self, channels: u8, volume: u32) -> &mut Self {
        self.0.extend_from_slice(&[TAG_CVOLUME, channels]);
        for _ in 0..channels {
            self.0.extend_from_slice(&volume.to_be_bytes());
        }
        self
    }

    fn arbitrary(&mut self, data: &[u8]) -> &mut Self {
        self.0.push(TAG_ARBITRARY);
        self.0.extend_from_slice(&(data.len() as u32).to_be_bytes());
        self.0.extend_from_slice(data);
        self
    }

    /// A property list of strings, which the protocol stores with their NUL.
    pub(super) fn proplist(&mut self, properties: &[(&str, &str)]) -> &mut Self {
        self.0.push(TAG_PROPLIST);
        for (key, value) in properties {
            let mut stored: Vec<u8> = value.bytes().filter(|&b| b != 0).collect();
            stored.push(0);
            self.string(Some(key))
                .u32(stored.len() as u32)
                .arbitrary(&stored);
        }
        self.string(None)
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A frame's header.
pub(super) fn header(length: usize, channel: u32) -> [u8; HEADER] {
    let mut header = [0; HEADER];
    header[..4].copy_from_slice(&(length as u32).to_be_bytes());
    header[4..8].copy_from_slice(&channel.to_be_bytes());
    // The offset and the flags stay 0: no seek, relative to where the stream is.
    header
}

/// What a frame holds.
#[derive(Debug)]
pub(super) enum Frame<'a> {
    /// A command or a reply: its command, its tag, and the rest.
    Packet(u32, u32, Reader<'a>),
    /// Audio for a stream, by its channel.
    Audio(u32, &'a [u8]),
}

/// A connection to the sound server.
#[derive(Debug)]
pub(super) struct Connection {
    socket: UnixStream,
    /// How long a wait for a frame lasts at most.
    wait: Duration,
    /// The PulseAudio cookie the handshake sends.
    cookie: [u8; COOKIE],
    /// The version both sides speak.
    pub(super) version: u32,
    next_tag: u32,
    input: Vec<u8>,
    /// Where the unread frames in `input` start and end.
    start: usize,
    end: usize,
    output: Vec<u8>,
}

/// An error of the server's, or of the connection.
pub(super) fn failure(call: &'static str, error: &io::Error) -> Error {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NoDevice,
        ErrorKind::PermissionDenied => Error::Denied,
        _ => Error::Os {
            call,
            code: error.raw_os_error().unwrap_or(-1),
        },
    }
}

/// What a code the server answered with means.
pub(super) fn refusal(call: &'static str, code: u32) -> Error {
    match code {
        ERR_ACCESS => Error::Denied,
        ERR_NOENTITY | ERR_CONNECTIONREFUSED => Error::NoDevice,
        ERR_KILLED => Error::Lost,
        ERR_BUSY => Error::Busy,
        ERR_VERSION | ERR_NOTSUPPORTED => Error::Unsupported,
        code => Error::Os {
            call,
            code: code.cast_signed(),
        },
    }
}

/// The server's socket: `PULSE_SERVER` when it names a local one, otherwise the user's runtime
/// directory's.
fn address() -> Option<PathBuf> {
    match std::env::var("PULSE_SERVER") {
        Ok(servers) if !servers.trim().is_empty() => {
            local_server(&servers, machine_id().as_deref())
        }
        _ => runtime_dir().map(|dir| dir.join("native")),
    }
}

/// The first local socket in a `PULSE_SERVER` list that is for this machine; servers over the
/// network are not used.
pub(super) fn local_server(servers: &str, machine: Option<&str>) -> Option<PathBuf> {
    servers.split_whitespace().find_map(|server| {
        // "{machine id}" limits a server to one machine (pulsecore/parseaddr.c).
        let server = match server.strip_prefix('{') {
            Some(rest) => {
                let (id, rest) = rest.split_once('}')?;
                (Some(id) == machine).then_some(rest)?
            }
            None => server,
        };
        let path = server.strip_prefix("unix:").unwrap_or(server);
        path.starts_with('/').then(|| PathBuf::from(path))
    })
}

/// The machine's id as PulseAudio reads it (`pa_machine_id`): systemd's or D-Bus's, or else the
/// host's name.
fn machine_id() -> Option<String> {
    let first_line = |path| {
        let text = std::fs::read_to_string(path).ok()?;
        let line = text.lines().next()?.trim().to_owned();
        (!line.is_empty()).then_some(line)
    };
    first_line("/etc/machine-id")
        .or_else(|| first_line("/var/lib/dbus/machine-id"))
        .or_else(|| first_line("/proc/sys/kernel/hostname"))
}

fn runtime_dir() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    var("PULSE_RUNTIME_PATH")
        .or_else(|| var("XDG_RUNTIME_DIR").map(|dir| dir.join("pulse")))
        .or_else(|| {
            let uid = std::fs::metadata("/proc/self").ok()?.uid();
            Some(PathBuf::from(format!("/run/user/{uid}/pulse")))
        })
}

/// The cookie PulseAudio checks unless it trusts the user already; PipeWire does not check it.
fn cookie() -> [u8; COOKIE] {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    let candidates = [
        std::env::var_os("PULSE_COOKIE").map(PathBuf::from),
        config.map(|dir| dir.join("pulse/cookie")),
        home.map(|home| home.join(".pulse-cookie")),
    ];
    let mut cookie = [0; COOKIE];
    for path in candidates.into_iter().flatten() {
        if read_cookie(&path, &mut cookie).is_ok() {
            break;
        }
    }
    cookie
}

fn read_cookie(path: &Path, cookie: &mut [u8; COOKIE]) -> io::Result<()> {
    std::fs::File::open(path)?.read_exact(cookie)
}

/// What the program is called, for the server's list of clients.
pub(super) fn program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.file_stem()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "duydas".to_owned())
}

impl Connection {
    /// Connects to the user's sound server and says who this is.
    pub(super) fn open() -> Result<Self, Error> {
        let mut connection = Self::connect()?;
        connection.handshake()?;
        Ok(connection)
    }

    /// Connects to the user's sound server, which waits to hear who this is (`handshake`).
    pub(super) fn connect() -> Result<Self, Error> {
        let path = address().ok_or(Error::NoDevice)?;
        let socket = UnixStream::connect(path).map_err(|error| failure("connect", &error))?;
        let timeouts = socket
            .set_read_timeout(Some(ANSWER))
            .and_then(|()| socket.set_write_timeout(Some(ANSWER)));
        timeouts.map_err(|error| failure("setsockopt", &error))?;
        Ok(Self {
            socket,
            // Read here, where a drop does not wait: a file can block as a socket shut down
            // cannot.
            cookie: cookie(),
            wait: ANSWER,
            version: VERSION,
            next_tag: 0,
            input: vec![0; 64 << 10],
            start: 0,
            end: 0,
            output: Vec::new(),
        })
    }

    /// Says who this is, and settles the version both sides speak.
    pub(super) fn handshake(&mut self) -> Result<(), Error> {
        // The server learns the user from the socket's credentials, which Linux adds as it has
        // asked for them; PulseAudio also takes the cookie, and the flags offer no shared memory,
        // so audio comes inline.
        let cookie = self.cookie;
        let mut auth = || {
            self.call("AUTH", AUTH, |body| {
                body.u32(VERSION).arbitrary(&cookie);
            })
        };
        // PulseAudio may read AUTH before it has asked Linux for the sender's credentials. It
        // refuses then, but keeps the connection and has them for the next try.
        let reply = match auth() {
            Err(Error::Denied) => auth()?,
            reply => reply?,
        };
        let server = reply
            .reader()
            .u32()
            .map_err(|error| failure("AUTH", &error))?
            & VERSION_MASK;
        self.version = server.min(VERSION);
        if self.version < OLDEST {
            return Err(Error::Unsupported);
        }
        let (name, pid) = (program(), std::process::id().to_string());
        self.call("SET_CLIENT_NAME", SET_CLIENT_NAME, |body| {
            body.proplist(&[
                ("application.name", &name),
                ("application.process.binary", &name),
                ("application.process.id", &pid),
            ]);
        })?;
        Ok(())
    }

    /// Another handle to the socket, to shut it down from another thread.
    pub(super) fn handle(&self) -> io::Result<UnixStream> {
        self.socket.try_clone()
    }

    pub(super) fn set_read_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.wait = timeout.max(Duration::from_millis(1));
        self.socket.set_read_timeout(Some(self.wait))
    }

    /// Sends a command, and returns its tag, by which its reply comes.
    pub(super) fn send(
        &mut self,
        command: u32,
        body: impl FnOnce(&mut Builder),
    ) -> io::Result<u32> {
        let tag = self.next_tag;
        // Tag u32::MAX marks what the server sends unasked.
        self.next_tag = self.next_tag.wrapping_add(1) % u32::MAX;
        let mut packet = Builder(std::mem::take(&mut self.output));
        packet.0.clear();
        packet.0.extend_from_slice(&[0; HEADER]);
        packet.u32(command).u32(tag);
        body(&mut packet);
        let length = packet.0.len() - HEADER;
        packet.0[..HEADER].copy_from_slice(&header(length, PACKET));
        let sent = self.socket.write_all(&packet.0);
        self.output = packet.0;
        sent.map(|()| tag)
    }

    /// Sends audio for a stream: `data` is the stream's samples as bytes.
    pub(super) fn send_audio(&mut self, channel: u32, data: &[u8]) -> io::Result<()> {
        self.output.clear();
        self.output.extend_from_slice(&header(data.len(), channel));
        self.output.extend_from_slice(data);
        self.socket.write_all(&self.output)
    }

    /// Sends a command and waits for its reply, ignoring what else comes meanwhile.
    pub(super) fn call(
        &mut self,
        call: &'static str,
        command: u32,
        body: impl FnOnce(&mut Builder),
    ) -> Result<Reply, Error> {
        let tag = self
            .send(command, body)
            .map_err(|error| failure(call, &error))?;
        // What else comes counts against the wait too.
        let until = Instant::now() + ANSWER;
        loop {
            let frame = self
                .complete_by(until)
                .and_then(|range| self.parse(range))
                .map_err(|error| failure(call, &error))?;
            match frame {
                Frame::Packet(REPLY, got, reader) if got == tag => {
                    return Ok(Reply(reader.data.to_vec()));
                }
                Frame::Packet(ERROR, got, mut reader) if got == tag => {
                    let code = reader.u32().map_err(|error| failure(call, &error))?;
                    return Err(refusal(call, code));
                }
                _ => {}
            }
        }
    }

    /// The next frame, waiting for it as long as the read timeout lets, in all: a frame that
    /// comes a little at a time is kept for the next call.
    pub(super) fn frame(&mut self) -> io::Result<Frame<'_>> {
        let range = self.complete_by(Instant::now() + self.wait)?;
        self.parse(range)
    }

    /// The bounds of the next whole frame, read by `until` at the latest.
    fn complete_by(&mut self, until: Instant) -> io::Result<(usize, usize)> {
        let mut shortened = false;
        let complete = loop {
            match self.complete() {
                Ok(Some(range)) => break Ok(range),
                Ok(None) => {}
                Err(error) => break Err(error),
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(ErrorKind::TimedOut.into());
            }
            if left < self.wait {
                if let Err(error) = self.socket.set_read_timeout(Some(left)) {
                    break Err(error);
                }
                shortened = true;
            }
            match self.fill() {
                // A wait on a socket with a timeout is cut short by a stop and a resume of the
                // process (signal(7)); it goes on for what is left.
                Err(error) if error.kind() != ErrorKind::Interrupted => break Err(error),
                _ => {}
            }
        };
        if shortened {
            self.socket.set_read_timeout(Some(self.wait))?;
        }
        complete
    }

    /// The next frame if one has come, without waiting.
    pub(super) fn try_frame(&mut self) -> io::Result<Option<Frame<'_>>> {
        if self.complete()?.is_none() {
            self.socket.set_nonblocking(true)?;
            let filled = self.fill();
            self.socket.set_nonblocking(false)?;
            match filled {
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                {
                    return Ok(None);
                }
                filled => filled?,
            }
        }
        match self.complete()? {
            Some(range) => self.parse(range).map(Some),
            None => Ok(None),
        }
    }

    /// The bounds of the first whole frame read, if there is one; a frame's header, if it says
    /// what this client cannot take, ends the connection.
    fn complete(&mut self) -> io::Result<Option<(usize, usize)>> {
        let have = &self.input[self.start..self.end];
        if have.len() < HEADER {
            return Ok(None);
        }
        let word =
            |at: usize| u32::from_be_bytes([have[at], have[at + 1], have[at + 2], have[at + 3]]);
        let length = word(0) as usize;
        if length > MAX_FRAME || word(16) & SHM_FLAGS != 0 {
            return Err(broken());
        }
        if have.len() < HEADER + length {
            return Ok(None);
        }
        Ok(Some((self.start, self.start + HEADER + length)))
    }

    fn parse(&mut self, (from, to): (usize, usize)) -> io::Result<Frame<'_>> {
        self.start = to;
        let frame = &self.input[from..to];
        let channel = u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]);
        let payload = &frame[HEADER..];
        if channel != PACKET {
            return Ok(Frame::Audio(channel, payload));
        }
        let mut reader = Reader::new(payload);
        let command = reader.u32()?;
        let tag = reader.u32()?;
        Ok(Frame::Packet(command, tag, reader))
    }

    /// Reads what has come, making room first.
    fn fill(&mut self) -> io::Result<()> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.start > 0 {
            self.input.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        // A frame's header says how much room it needs.
        if self.end >= HEADER {
            let length =
                u32::from_be_bytes([self.input[0], self.input[1], self.input[2], self.input[3]])
                    as usize;
            let needed = (HEADER + length).min(HEADER + MAX_FRAME);
            if needed > self.input.len() {
                self.input.resize(needed, 0);
            }
        }
        match self.socket.read(&mut self.input[self.end..]) {
            Ok(0) => Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the sound server closed the connection",
            )),
            Ok(n) => {
                self.end += n;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// A reply's values.
#[derive(Debug)]
pub(super) struct Reply(Vec<u8>);

impl Reply {
    pub(super) fn reader(&self) -> Reader<'_> {
        Reader::new(&self.0)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A sink or a source, as `GET_SINK_INFO_LIST` and `GET_SOURCE_INFO_LIST` describe them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Info {
    pub(super) name: String,
    pub(super) description: String,
    /// For a source, whether it is a sink's monitor.
    pub(super) monitor: bool,
}

/// Reads a list of sinks (`source` false) or sources, which the server sends one after another,
/// each with the fields its version has (pulse/introspect.c).
pub(super) fn infos(data: &[u8], version: u32, source: bool) -> io::Result<Vec<Info>> {
    let mut reader = Reader::new(data);
    let mut list = Vec::new();
    while !reader.is_empty() {
        let r = &mut reader;
        r.u32()?;
        let name = r.string()?.ok_or_else(broken)?;
        let description = r.string()?;
        r.sample_spec()?;
        r.channel_map()?;
        r.u32()?;
        r.cvolume()?;
        r.bool()?;
        // A sink's monitor source; a source's sink, if it is a monitor.
        let monitor = r.u32()?;
        r.string()?;
        r.usec()?;
        r.string()?;
        r.u32()?;
        if version >= 13 {
            r.proplist()?;
            r.usec()?;
        }
        if version >= 15 {
            r.volume()?;
            r.u32()?;
            r.u32()?;
            r.u32()?;
        }
        if version >= 16 {
            let ports = r.u32()?;
            for _ in 0..ports {
                r.string()?;
                r.string()?;
                r.u32()?;
                if version >= 24 {
                    r.u32()?;
                }
                if version >= 34 {
                    r.string()?;
                    r.u32()?;
                }
            }
            r.string()?;
        }
        if version >= if source { 22 } else { 21 } {
            let formats = r.u8()?;
            for _ in 0..formats {
                r.format_info()?;
            }
        }
        list.push(Info {
            description: description.unwrap_or_else(|| name.clone()),
            name,
            monitor: source && monitor != INVALID_INDEX,
        });
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_back_as_written() {
        let mut body = Builder::default();
        body.u32(0xDEAD_BEEF)
            .u8(7)
            .bool(true)
            .bool(false)
            .string(Some("ses"))
            .string(None)
            .sample_spec(SAMPLE_FLOAT32LE, 2, 48_000)
            .channel_map(&[POSITION_FRONT_LEFT, POSITION_FRONT_RIGHT])
            .cvolume(2, VOLUME_NORM)
            .proplist(&[("media.name", "Ses"), ("a.b", "")]);
        let mut reader = Reader::new(body.bytes());
        assert_eq!(reader.u32().expect("read back"), 0xDEAD_BEEF);
        assert_eq!(reader.u8().expect("read back"), 7);
        assert!(reader.bool().expect("read back"));
        assert!(!reader.bool().expect("read back"));
        assert_eq!(reader.string().expect("read back").as_deref(), Some("ses"));
        assert_eq!(reader.string().expect("read back"), None);
        assert_eq!(
            reader.sample_spec().expect("read back"),
            (SAMPLE_FLOAT32LE, 2, 48_000)
        );
        assert_eq!(reader.channel_map().expect("read back"), &[1, 2]);
        reader.cvolume().expect("read back");
        reader.proplist().expect("read back");
        reader.end().expect("read back");
    }

    #[test]
    fn values_of_the_wrong_type_or_cut_short_are_refused() {
        let mut body = Builder::default();
        body.u8(1);
        assert!(Reader::new(body.bytes()).u32().is_err());
        assert!(Reader::new(&body.bytes()[..1]).u8().is_err());
        assert!(Reader::new(b"tno end").string().is_err());
        assert!(Reader::new(&[TAG_CHANNEL_MAP, 3, 1]).channel_map().is_err());
        // A property whose length disagrees with its data.
        let mut list = vec![TAG_PROPLIST];
        list.extend_from_slice(b"tk\0L\0\0\0\x05x\0\0\0\x01a");
        assert!(Reader::new(&list).proplist().is_err());
        assert!(Reader::new(&[TAG_U8, 1]).end().is_err());
    }

    #[test]
    fn headers_carry_length_and_channel() {
        let header = header(0x0102, PACKET);
        assert_eq!(&header[..8], &[0, 0, 1, 2, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert!(header[8..].iter().all(|&b| b == 0));
    }

    #[test]
    fn only_local_servers_are_used() {
        let path =
            |servers| local_server(servers, Some("abc")).map(|path| path.display().to_string());
        assert_eq!(
            path("unix:/run/user/1000/pulse/native").as_deref(),
            Some("/run/user/1000/pulse/native")
        );
        assert_eq!(path("/tmp/pulse").as_deref(), Some("/tmp/pulse"));
        assert_eq!(path("tcp:host:4713 {abc}unix:/a").as_deref(), Some("/a"));
        assert_eq!(path("host tcp6:[::1]"), None);
        assert_eq!(path("{abc"), None);
        assert_eq!(path("{xyz}unix:/b {abc}/c").as_deref(), Some("/c"));
        assert_eq!(local_server("{abc}/a", None), None);
    }

    /// Two sinks (`source` false) or two sources, the second a sink's monitor, as a server at
    /// `version` describes them.
    fn described(version: u32, source: bool) -> Vec<u8> {
        let mut body = Builder::default();
        for index in [0u32, 1] {
            let monitor = source && index == 1;
            let name = if monitor { "out.monitor" } else { "out" };
            body.u32(index)
                .string(Some(name))
                .string(Some("Speakers"))
                .sample_spec(SAMPLE_FLOAT32LE, 2, 48_000)
                .channel_map(&[POSITION_FRONT_LEFT, POSITION_FRONT_RIGHT])
                .u32(3)
                .cvolume(2, VOLUME_NORM)
                .bool(false)
                .u32(if monitor { 0 } else { INVALID_INDEX })
                .string(if monitor { Some("out") } else { None });
            usec(&mut body, 0);
            body.string(Some("module-null-sink.c")).u32(0);
            if version >= 13 {
                body.proplist(&[("device.class", "abstract")]);
                usec(&mut body, 0);
            }
            if version >= 15 {
                body.0.push(TAG_VOLUME);
                body.0.extend_from_slice(&VOLUME_NORM.to_be_bytes());
                body.u32(0).u32(VOLUME_NORM + 1).u32(INVALID_INDEX);
            }
            if version >= 16 {
                body.u32(1)
                    .string(Some("analog"))
                    .string(Some("Analog"))
                    .u32(9);
                if version >= 24 {
                    body.u32(0);
                }
                if version >= 34 {
                    body.string(None).u32(0);
                }
                body.string(Some("analog"));
            }
            if version >= if source { 22 } else { 21 } {
                body.u8(1);
                body.0.extend_from_slice(&[TAG_FORMAT_INFO, TAG_U8, 1]);
                body.proplist(&[]);
            }
        }
        body.0
    }

    fn usec(body: &mut Builder, value: u64) {
        body.0.push(TAG_USEC);
        body.0.extend_from_slice(&value.to_be_bytes());
    }

    #[test]
    fn devices_are_read_at_each_version() {
        for version in [13, 15, 16, 21, 22, 24, 34, 35] {
            for source in [false, true] {
                let list = infos(&described(version, source), version, source);
                let list = list.unwrap_or_else(|error| panic!("{version} {source}: {error}"));
                let names: Vec<_> = list.iter().map(|info| info.name.as_str()).collect();
                assert_eq!(names, ["out", if source { "out.monitor" } else { "out" }]);
                assert_eq!(list[0].description, "Speakers");
                let monitors: Vec<_> = list.iter().map(|info| info.monitor).collect();
                assert_eq!(monitors, [false, source], "{version}");
            }
        }
        // At 21, sinks have formats and sources do not: read as the other kind, a list breaks.
        assert!(infos(&described(21, false), 21, true).is_err());
        let cut = described(35, false);
        assert!(infos(&cut[..cut.len() - 1], 35, false).is_err());
    }
}
