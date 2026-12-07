//! The Wayland wire protocol over the compositor's Unix socket: requests are encoded into a
//! buffer flushed with `sendmsg`, events are read with `recvmsg` and decoded by the signatures in
//! [`super::protocol`]. File descriptors travel as `SCM_RIGHTS` control messages.
//!
//! Objects are tracked by id with their interface and version, so every event can be decoded,
//! including those for objects the backend already destroyed: those are dropped once read,
//! with their descriptors. A client id is reused only after the server's `delete_id`.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_int;
use std::io;
use std::mem::size_of;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use super::protocol::{WL_DISPLAY, wl_display};
use super::sys;

/// libwayland's limit on one message, header included.
pub(super) const MAX_MESSAGE: usize = 4096;
/// libwayland's limit on descriptors in one `sendmsg`.
const MAX_FDS: usize = 28;
/// The display object, which every connection starts with.
pub(super) const DISPLAY: u32 = 1;
/// Ids from here up are allocated by the server.
const SERVER_IDS: u32 = 0xff00_0000;

/// A protocol interface: its name, the version this table describes, and its messages, in
/// opcode order.
#[derive(Debug)]
pub(crate) struct Interface {
    pub(crate) name: &'static str,
    pub(crate) version: u32,
    pub(crate) requests: &'static [Message],
    pub(crate) events: &'static [Message],
}

/// A request or event: its arguments as libwayland writes them (`i u f s o n a h`, `?` before
/// a nullable one), the version that added it, the interface of the object it creates, and
/// whether it destroys its object.
#[derive(Debug)]
pub(crate) struct Message {
    pub(crate) name: &'static str,
    pub(crate) signature: &'static str,
    pub(crate) since: u32,
    pub(crate) new: Option<&'static Interface>,
    pub(crate) destructor: bool,
}

impl Message {
    /// For the generated tables.
    pub(crate) const fn new(
        name: &'static str,
        signature: &'static str,
        since: u32,
        new: Option<&'static Interface>,
        destructor: bool,
    ) -> Self {
        Self {
            name,
            signature,
            since,
            new,
            destructor,
        }
    }
}

/// An argument of a request.
#[derive(Debug)]
pub(super) enum Arg<'a> {
    Int(i32),
    Uint(u32),
    /// Only the tests' virtual devices send these.
    #[cfg(test)]
    Fixed(f64),
    /// A string; `None` only where the protocol allows null. Text after a NUL is dropped.
    Str(Option<&'a str>),
    /// An object id; 0 only where the protocol allows null.
    Object(u32),
    /// The object the request creates: the connection allocates its id.
    New,
    Fd(OwnedFd),
}

/// An argument of an event.
#[derive(Debug)]
pub(super) enum Value {
    Int(i32),
    Uint(u32),
    /// 24.8 fixed point.
    Fixed(i32),
    Str(Option<String>),
    Object(u32),
    NewId(u32),
    Array(Vec<u8>),
    Fd(Option<OwnedFd>),
}

/// An event, decoded.
#[derive(Debug)]
pub(super) struct Event {
    pub(super) object: u32,
    pub(super) interface: &'static Interface,
    pub(super) opcode: u16,
    pub(super) args: Vec<Value>,
}

impl Event {
    /// Whether the event comes from an object of this interface.
    pub(super) fn is(&self, interface: &'static Interface) -> bool {
        std::ptr::eq(self.interface, interface)
    }

    pub(super) fn uint(&self, index: usize) -> u32 {
        match self.args.get(index) {
            Some(Value::Uint(v) | Value::Object(v) | Value::NewId(v)) => *v,
            _ => 0,
        }
    }

    pub(super) fn int(&self, index: usize) -> i32 {
        match self.args.get(index) {
            Some(Value::Int(v)) => *v,
            _ => 0,
        }
    }

    /// A fixed-point argument as a float.
    pub(super) fn fixed(&self, index: usize) -> f64 {
        match self.args.get(index) {
            Some(Value::Fixed(v)) => f64::from(*v) / 256.0,
            _ => 0.0,
        }
    }

    pub(super) fn string(&self, index: usize) -> Option<&str> {
        match self.args.get(index) {
            Some(Value::Str(s)) => s.as_deref(),
            _ => None,
        }
    }

    pub(super) fn array(&self, index: usize) -> &[u8] {
        match self.args.get(index) {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }

    /// Takes a descriptor argument; later calls get `None`.
    pub(super) fn take_fd(&mut self, index: usize) -> Option<OwnedFd> {
        match self.args.get_mut(index) {
            Some(Value::Fd(fd)) => fd.take(),
            _ => None,
        }
    }
}

/// Why the connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Failure {
    pub(super) call: &'static str,
    pub(super) code: u32,
}

#[derive(Debug, Clone, Copy)]
struct Object {
    interface: &'static Interface,
    version: u32,
    /// False once destroyed: its events are still read, then dropped.
    live: bool,
}

/// A connection to the compositor.
#[derive(Debug)]
pub(super) struct Connection {
    socket: OwnedFd,
    out: Vec<u8>,
    out_fds: VecDeque<OwnedFd>,
    input: Vec<u8>,
    /// How much of `input` is decoded.
    consumed: usize,
    fds: VecDeque<OwnedFd>,
    /// Client objects by id; index 0 is never used.
    client: Vec<Option<Object>>,
    server: HashMap<u32, Object>,
    free: Vec<u32>,
    /// The socket ended, for this reason: what was read before is still decoded, as it may
    /// hold the error that ended it.
    closed: Option<Failure>,
    failure: Option<Failure>,
}

impl Connection {
    /// Connects to the compositor `WAYLAND_DISPLAY` names, relative to `XDG_RUNTIME_DIR` unless it
    /// is a path. `WAYLAND_SOCKET` is not used: taking it means unsetting
    /// it for child processes, which a library cannot do safely while other threads run.
    pub(super) fn connect() -> Option<Self> {
        let display = std::env::var_os("WAYLAND_DISPLAY")?;
        let display = PathBuf::from(display);
        let path = if display.is_absolute() {
            display
        } else {
            PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display)
        };
        let stream = UnixStream::connect(path).ok()?;
        stream.set_nonblocking(true).ok()?;
        Some(Self::new(stream.into()))
    }

    /// A connection over a socket already open, non-blocking.
    pub(super) fn new(socket: OwnedFd) -> Self {
        let display = Object {
            interface: &WL_DISPLAY,
            version: 1,
            live: true,
        };
        Self {
            socket,
            out: Vec::with_capacity(MAX_MESSAGE),
            out_fds: VecDeque::new(),
            input: Vec::with_capacity(MAX_MESSAGE * 4),
            consumed: 0,
            fds: VecDeque::new(),
            client: vec![None, Some(display)],
            server: HashMap::new(),
            free: Vec::new(),
            closed: None,
            failure: None,
        }
    }

    /// The socket, for `poll`.
    pub(super) fn fd(&self) -> c_int {
        self.socket.as_raw_fd()
    }

    /// Why the connection ended, if it did. Nothing is sent or received after that.
    pub(super) fn failure(&self) -> Option<Failure> {
        self.failure
    }

    /// Why nothing can be sent any more, even if what was read is not all decoded.
    pub(super) fn broken(&self) -> Option<Failure> {
        self.failure.or(self.closed)
    }

    fn fail(&mut self, call: &'static str, code: u32) {
        if self.failure.is_none() {
            self.failure = Some(Failure { call, code });
        }
    }

    /// The socket ended: the connection fails once what was read is decoded.
    fn close(&mut self, call: &'static str, code: u32) {
        if self.closed.is_none() {
            self.closed = Some(Failure { call, code });
        }
    }

    /// Nothing complete is left to decode.
    fn drained(&mut self) -> Option<Event> {
        if let Some(Failure { call, code }) = self.closed {
            self.fail(call, code);
        }
        None
    }

    /// Whether requests wait to be sent.
    pub(super) fn has_output(&self) -> bool {
        !self.out.is_empty()
    }

    /// The version of a live object, or `None`.
    pub(super) fn version(&self, id: u32) -> Option<u32> {
        self.object(id).filter(|o| o.live).map(|o| o.version)
    }

    fn object(&self, id: u32) -> Option<&Object> {
        if id >= SERVER_IDS {
            self.server.get(&id)
        } else {
            self.client.get(usize::try_from(id).ok()?)?.as_ref()
        }
    }

    fn object_mut(&mut self, id: u32) -> Option<&mut Object> {
        if id >= SERVER_IDS {
            self.server.get_mut(&id)
        } else {
            self.client.get_mut(usize::try_from(id).ok()?)?.as_mut()
        }
    }

    fn allocate(&mut self, interface: &'static Interface, version: u32) -> u32 {
        let object = Some(Object {
            interface,
            version,
            live: true,
        });
        if let Some(id) = self.free.pop()
            && let Some(slot) = usize::try_from(id)
                .ok()
                .and_then(|i| self.client.get_mut(i))
        {
            *slot = object;
            return id;
        }
        self.client.push(object);
        u32::try_from(self.client.len() - 1).unwrap_or(u32::MAX)
    }

    /// Binds a global from `wl_registry.global`, at `version`. Returns the new object's id.
    pub(super) fn bind(
        &mut self,
        registry: u32,
        name: u32,
        interface: &'static Interface,
        version: u32,
    ) -> u32 {
        debug_assert!(
            version <= interface.version,
            "{} is known up to version {}",
            interface.name,
            interface.version
        );
        let id = self.allocate(interface, version);
        let start = self.begin(registry);
        put_u32(&mut self.out, name);
        put_string(&mut self.out, Some(interface.name));
        put_u32(&mut self.out, version);
        put_u32(&mut self.out, id);
        self.end(start, registry, 0);
        id
    }

    /// Sends a request to a live object. Returns the id of the object it creates, or 0.
    ///
    /// # Panics
    /// In debug builds, if the arguments do not match the request's signature or the object
    /// is older than the request: both are mistakes in the backend.
    pub(super) fn request<const N: usize>(
        &mut self,
        object: u32,
        opcode: u16,
        args: [Arg<'_>; N],
    ) -> u32 {
        let Some(&target) = self.object(object).filter(|o| o.live) else {
            debug_assert!(false, "request {opcode} to object {object}, which is gone");
            return 0;
        };
        let Some(message) = target.interface.requests.get(usize::from(opcode)) else {
            debug_assert!(false, "{} has no request {opcode}", target.interface.name);
            return 0;
        };
        debug_assert!(
            message.since <= target.version,
            "{}.{} needs version {}, the object has {}",
            target.interface.name,
            message.name,
            message.since,
            target.version
        );
        let mut kinds = message.signature.chars().filter(|&c| c != '?');
        let start = self.begin(object);
        let mut created = 0;
        for arg in args {
            let kind = kinds.next();
            match arg {
                Arg::Int(v) => {
                    debug_assert_eq!(kind, Some('i'));
                    self.out.extend_from_slice(&v.to_ne_bytes());
                }
                Arg::Uint(v) => {
                    debug_assert_eq!(kind, Some('u'));
                    put_u32(&mut self.out, v);
                }
                #[cfg(test)]
                Arg::Fixed(v) => {
                    debug_assert_eq!(kind, Some('f'));
                    let raw = (v * 256.0)
                        .round()
                        .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
                    #[allow(clippy::cast_possible_truncation, reason = "clamped to i32's range")]
                    self.out.extend_from_slice(&(raw as i32).to_ne_bytes());
                }
                Arg::Str(s) => {
                    debug_assert_eq!(kind, Some('s'));
                    put_string(&mut self.out, s);
                }
                Arg::Object(id) => {
                    debug_assert_eq!(kind, Some('o'));
                    put_u32(&mut self.out, id);
                }
                Arg::New => {
                    debug_assert_eq!(kind, Some('n'));
                    let interface = message.new.unwrap_or(target.interface);
                    created = self.allocate(interface, target.version);
                    put_u32(&mut self.out, created);
                }
                Arg::Fd(fd) => {
                    debug_assert_eq!(kind, Some('h'));
                    self.out_fds.push_back(fd);
                }
            }
        }
        debug_assert_eq!(kinds.next(), None, "{}: missing arguments", message.name);
        self.end(start, object, opcode);
        if message.destructor
            && let Some(target) = self.object_mut(object)
        {
            target.live = false;
        }
        created
    }

    fn begin(&mut self, object: u32) -> usize {
        let start = self.out.len();
        put_u32(&mut self.out, object);
        put_u32(&mut self.out, 0);
        start
    }

    /// Writes the message's size into its header. A message over the limit is dropped: the
    /// server would close the connection over it.
    fn end(&mut self, start: usize, object: u32, opcode: u16) {
        let size = self.out.len() - start;
        if size > MAX_MESSAGE {
            debug_assert!(false, "a request of {size} bytes to {object}");
            self.out.truncate(start);
            return;
        }
        let word = (u32::try_from(size).unwrap_or(0) << 16) | u32::from(opcode);
        self.out[start + 4..start + 8].copy_from_slice(&word.to_ne_bytes());
        if self.out.len() >= MAX_MESSAGE || self.out_fds.len() >= MAX_FDS {
            self.flush();
        }
    }

    /// Sends what is buffered, as far as the socket takes it. Returns true when all of it went.
    pub(super) fn flush(&mut self) -> bool {
        while !self.out.is_empty() && self.failure.is_none() && self.closed.is_none() {
            let count = self.out_fds.len().min(MAX_FDS);
            let mut control = [0_usize; 32];
            let control_len = if count == 0 {
                0
            } else {
                let fds: Vec<c_int> = self
                    .out_fds
                    .iter()
                    .take(count)
                    .map(AsRawFd::as_raw_fd)
                    .collect();
                write_rights(&mut control, &fds)
            };
            let mut iov = sys::iovec {
                iov_base: self.out.as_mut_ptr().cast(),
                // Descriptors must not come after the bytes that use them: while more are
                // left than one message carries, each batch goes with a single byte.
                iov_len: if self.out_fds.len() > count {
                    1
                } else {
                    self.out.len()
                },
            };
            let message = sys::msghdr {
                msg_name: std::ptr::null_mut(),
                msg_namelen: 0,
                msg_iov: &raw mut iov,
                msg_iovlen: 1,
                msg_control: if control_len == 0 {
                    std::ptr::null_mut()
                } else {
                    control.as_mut_ptr().cast()
                },
                msg_controllen: control_len,
                msg_flags: 0,
            };
            // SAFETY: the message points to the output buffer and the control array, both live
            // for the call with the lengths given.
            let sent = unsafe {
                sys::sendmsg(
                    self.fd(),
                    &raw const message,
                    sys::MSG_DONTWAIT | sys::MSG_NOSIGNAL,
                )
            };
            if sent < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return false,
                    _ => {
                        // The compositor may have said why before it closed the socket.
                        let mut budget = 64;
                        while budget > 0 && self.read() {
                            budget -= 1;
                        }
                        self.close("sendmsg", os_code(&error));
                        return false;
                    }
                }
            }
            let sent = usize::try_from(sent).unwrap_or(0);
            self.out.drain(..sent.min(self.out.len()));
            // Sent with the first byte, so they are the server's now.
            self.out_fds.drain(..count);
        }
        self.out.is_empty()
    }

    /// Reads what the socket has. Returns false when nothing was waiting.
    pub(super) fn read(&mut self) -> bool {
        if self.failure.is_some() || self.closed.is_some() {
            return false;
        }
        if self.consumed > 0 {
            self.input.drain(..self.consumed);
            self.consumed = 0;
        }
        let mut buffer = [0_u8; MAX_MESSAGE * 4];
        let mut control = [0_usize; 32];
        loop {
            let mut iov = sys::iovec {
                iov_base: buffer.as_mut_ptr().cast(),
                iov_len: buffer.len(),
            };
            let mut message = sys::msghdr {
                msg_name: std::ptr::null_mut(),
                msg_namelen: 0,
                msg_iov: &raw mut iov,
                msg_iovlen: 1,
                msg_control: control.as_mut_ptr().cast(),
                msg_controllen: size_of::<[usize; 32]>(),
                msg_flags: 0,
            };
            // SAFETY: the message points to the local buffers, live for the call with the
            // lengths given.
            let received = unsafe {
                sys::recvmsg(
                    self.fd(),
                    &raw mut message,
                    sys::MSG_DONTWAIT | sys::MSG_CMSG_CLOEXEC,
                )
            };
            if received < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return false,
                    _ => {
                        self.close("recvmsg", os_code(&error));
                        return false;
                    }
                }
            }
            for fd in read_rights(&control, message.msg_controllen) {
                // SAFETY: the kernel just installed this descriptor for this process; nothing
                // else owns it.
                self.fds.push_back(unsafe { OwnedFd::from_raw_fd(fd) });
            }
            if message.msg_flags & sys::MSG_CTRUNC != 0 {
                self.fail("recvmsg: descriptors dropped", 0);
                return false;
            }
            if received == 0 {
                self.close("wayland: the compositor closed the connection", 0);
                return false;
            }
            let received = usize::try_from(received).unwrap_or(0);
            self.input.extend_from_slice(&buffer[..received]);
            return true;
        }
    }

    /// The next complete event read, decoded. `wl_display` events are handled here: an error
    /// ends the connection, and `delete_id` frees an id for reuse.
    pub(super) fn next_event(&mut self) -> Option<Event> {
        loop {
            if self.failure.is_some() {
                return None;
            }
            let available = &self.input[self.consumed..];
            if available.len() < 8 {
                return self.drained();
            }
            let object = get_u32(available, 0);
            let word = get_u32(available, 4);
            let size = usize::try_from(word >> 16).unwrap_or(0);
            let opcode = u16::try_from(word & 0xffff).unwrap_or(0);
            if size < 8 || size % 4 != 0 || size > MAX_MESSAGE {
                self.fail("wayland: malformed event", word);
                return None;
            }
            if available.len() < size {
                return self.drained();
            }
            let Some(&target) = self.object(object) else {
                self.fail("wayland: event for an unknown object", object);
                return None;
            };
            let Some(message) = target.interface.events.get(usize::from(opcode)) else {
                self.fail("wayland: unknown event", object);
                return None;
            };
            let descriptors = message.signature.matches('h').count();
            if self.fds.len() < descriptors {
                // They may come with later bytes.
                return self.drained();
            }
            let body = available[8..size].to_vec();
            self.consumed += size;
            let Some(args) = self.decode(&body, message, target.version) else {
                self.fail("wayland: malformed event", object);
                return None;
            };
            let event = Event {
                object,
                interface: target.interface,
                opcode,
                args,
            };
            if object == DISPLAY {
                self.display_event(&event);
                continue;
            }
            if message.destructor
                && let Some(target) = self.object_mut(object)
            {
                target.live = false;
            }
            if target.live {
                return Some(event);
            }
        }
    }

    fn decode(&mut self, mut body: &[u8], message: &Message, version: u32) -> Option<Vec<Value>> {
        let mut args = Vec::new();
        let mut nullable = false;
        for kind in message.signature.chars() {
            if kind == '?' {
                nullable = true;
                continue;
            }
            let value = match kind {
                'h' => Value::Fd(Some(self.fds.pop_front()?)),
                'i' => Value::Int(i32::from_ne_bytes(take(&mut body, 4)?.try_into().ok()?)),
                'f' => Value::Fixed(i32::from_ne_bytes(take(&mut body, 4)?.try_into().ok()?)),
                'u' => Value::Uint(get_u32(take(&mut body, 4)?, 0)),
                'o' => {
                    let id = get_u32(take(&mut body, 4)?, 0);
                    if id == 0 && !nullable {
                        return None;
                    }
                    Value::Object(id)
                }
                'n' => {
                    let id = get_u32(take(&mut body, 4)?, 0);
                    if id < SERVER_IDS {
                        return None;
                    }
                    let interface = message.new?;
                    self.server.insert(
                        id,
                        Object {
                            interface,
                            version,
                            live: true,
                        },
                    );
                    Value::NewId(id)
                }
                's' => {
                    let length = usize::try_from(get_u32(take(&mut body, 4)?, 0)).ok()?;
                    if length == 0 {
                        if !nullable {
                            return None;
                        }
                        Value::Str(None)
                    } else {
                        let bytes = take(&mut body, padded(length.min(MAX_MESSAGE)))?;
                        let text = bytes.get(..length - 1)?;
                        if bytes.get(length - 1) != Some(&0) {
                            return None;
                        }
                        Value::Str(Some(String::from_utf8_lossy(text).into_owned()))
                    }
                }
                'a' => {
                    let length = usize::try_from(get_u32(take(&mut body, 4)?, 0)).ok()?;
                    let bytes = take(&mut body, padded(length.min(MAX_MESSAGE)))?;
                    Value::Array(bytes.get(..length)?.to_vec())
                }
                _ => return None,
            };
            nullable = false;
            args.push(value);
        }
        body.is_empty().then_some(args)
    }

    fn display_event(&mut self, event: &Event) {
        match event.opcode {
            wl_display::event::ERROR => self.fail("wayland: protocol error", event.uint(1)),
            wl_display::event::DELETE_ID => {
                let id = event.uint(0);
                if id < SERVER_IDS
                    && id > DISPLAY
                    && let Some(slot) = usize::try_from(id)
                        .ok()
                        .and_then(|i| self.client.get_mut(i))
                    && slot.take().is_some()
                {
                    self.free.push(id);
                }
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub(super) fn send_raw(&mut self, bytes: &[u8], fds: Vec<OwnedFd>) {
        self.out.extend_from_slice(bytes);
        self.out_fds.extend(fds);
    }

    #[cfg(test)]
    pub(super) fn take_raw(&mut self) -> (Vec<u8>, Vec<OwnedFd>) {
        let bytes = self.input.split_off(self.consumed);
        (bytes, self.fds.drain(..).collect())
    }
}

fn os_code(error: &io::Error) -> u32 {
    error
        .raw_os_error()
        .and_then(|c| u32::try_from(c).ok())
        .unwrap_or(0)
}

fn padded(length: usize) -> usize {
    length.div_ceil(4) * 4
}

fn take<'a>(body: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    if body.len() < length {
        return None;
    }
    let (head, tail) = body.split_at(length);
    *body = tail;
    Some(head)
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    let mut word = [0; 4];
    word.copy_from_slice(&bytes[at..at + 4]);
    u32::from_ne_bytes(word)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_ne_bytes());
}

fn put_string(out: &mut Vec<u8>, text: Option<&str>) {
    let Some(text) = text else {
        put_u32(out, 0);
        return;
    };
    let text = text.split('\0').next().unwrap_or_default();
    put_u32(out, u32::try_from(text.len() + 1).unwrap_or(0));
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    out.resize(out.len() + padded(text.len() + 1) - (text.len() + 1), 0);
}

/// The size of a control message header, aligned as `CMSG_ALIGN` does.
const fn header_len() -> usize {
    align(size_of::<usize>() + 2 * size_of::<c_int>())
}

const fn align(length: usize) -> usize {
    length.div_ceil(size_of::<usize>()) * size_of::<usize>()
}

/// Writes one `SCM_RIGHTS` control message carrying `fds` into `control`; returns its space.
fn write_rights(control: &mut [usize; 32], fds: &[c_int]) -> usize {
    let mut bytes = Vec::with_capacity(size_of::<[usize; 32]>());
    let length = header_len() + size_of_val(fds);
    bytes.extend_from_slice(&length.to_ne_bytes());
    bytes.extend_from_slice(&sys::SOL_SOCKET.to_ne_bytes());
    bytes.extend_from_slice(&sys::SCM_RIGHTS.to_ne_bytes());
    bytes.resize(header_len(), 0);
    for fd in fds {
        bytes.extend_from_slice(&fd.to_ne_bytes());
    }
    let space = align(length);
    bytes.resize(space, 0);
    for (word, chunk) in control.iter_mut().zip(bytes.chunks(size_of::<usize>())) {
        let mut raw = [0_u8; size_of::<usize>()];
        raw[..chunk.len()].copy_from_slice(chunk);
        *word = usize::from_ne_bytes(raw);
    }
    space
}

/// The descriptors in the `SCM_RIGHTS` messages of a received control buffer.
fn read_rights(control: &[usize; 32], length: usize) -> Vec<c_int> {
    let bytes: Vec<u8> = control.iter().flat_map(|w| w.to_ne_bytes()).collect();
    let bytes = &bytes[..length.min(bytes.len())];
    let mut fds = Vec::new();
    let mut at = 0;
    while at + header_len() <= bytes.len() {
        let mut word = [0_u8; size_of::<usize>()];
        word.copy_from_slice(&bytes[at..at + size_of::<usize>()]);
        let message_len = usize::from_ne_bytes(word);
        let level_at = at + size_of::<usize>();
        let level =
            c_int::from_ne_bytes(bytes[level_at..level_at + 4].try_into().unwrap_or([0; 4]));
        let kind = c_int::from_ne_bytes(
            bytes[level_at + 4..level_at + 8]
                .try_into()
                .unwrap_or([0; 4]),
        );
        if message_len < header_len() || at + message_len > bytes.len() {
            break;
        }
        if level == sys::SOL_SOCKET && kind == sys::SCM_RIGHTS {
            let carried = &bytes[at + header_len()..at + message_len];
            fds.extend(
                carried
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|fd| c_int::from_ne_bytes(*fd)),
            );
        }
        at += align(message_len);
    }
    fds
}
