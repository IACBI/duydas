//! The clipboard through `wl_data_device`: offers the compositor announces, read through a pipe;
//! the window's own text offered through a `wl_data_source`.

use std::collections::HashMap;
use std::ffi::c_int;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::Error;
use super::drop::Drag;
use super::protocol::*;
use super::wire::{self, Arg};
use super::{Inner, os, sys};

/// Text types, best first. Text from other toolkits comes as one of these.
const TEXT_TYPES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
];
/// A paste blocks the window: it ends after this, however the owner paces it, as on X11.
const PASTE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a program reading the clipboard may pause before it is given up on.
const SEND_TIMEOUT_MS: c_int = 10_000;
/// `PIPE_BUF`: what a writable pipe takes at once.
const PIPE_CHUNK: usize = 4096;
/// The most replaced sources kept for a compositor that does not cancel them.
const MAX_REPLACED: usize = 4;
/// The most clipboard text read.
const PASTE_LIMIT: usize = 64 << 20;

#[derive(Debug, Default)]
pub(super) struct Clipboard {
    pub(super) device: u32,
    /// Offers the compositor made, with the types each was announced as.
    pub(super) offers: HashMap<u32, Vec<String>>,
    /// The offer that is the clipboard, if any.
    selection: u32,
    /// The window's own source, and its text, while it owns the clipboard.
    source: Option<(u32, Arc<str>)>,
    /// Sources the window replaced, until the compositor cancels them: it may have asked for
    /// their text already.
    pub(super) replaced: Vec<(u32, Arc<str>)>,
    /// Files can be dropped on the window.
    pub(super) takes_files: bool,
    pub(super) drag: Option<Drag>,
    /// What a source of the window's own was told after its files were dropped, in the test.
    #[cfg(test)]
    pub(super) is_finished: bool,
}

/// Writes the clipboard to a reader, until it stops reading for a while.
fn send(mut pipe: File, mut text: &[u8]) {
    while !text.is_empty() {
        let mut poll = [sys::pollfd {
            fd: pipe.as_raw_fd(),
            events: sys::POLLOUT,
            revents: 0,
        }];
        // SAFETY: the array holds one live pollfd struct, as the count says.
        match unsafe { sys::poll(poll.as_mut_ptr(), 1, SEND_TIMEOUT_MS) } {
            0 => return,
            ready if ready < 0 => {
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    return;
                }
                continue;
            }
            _ => {}
        }
        // A pipe that polls writable has room for this much, so the write does not block.
        let chunk = text.len().min(PIPE_CHUNK);
        match pipe.write(&text[..chunk]) {
            Ok(0) => return,
            Ok(written) => text = &text[written..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

impl Inner {
    /// Makes the data device once the seat and the manager are known.
    pub(super) fn create_data_device(&self) {
        let globals = self.globals.get();
        if globals.data_device_manager == 0
            || globals.seat == 0
            || self.clipboard.borrow().device != 0
        {
            return;
        }
        let device = self.request(
            globals.data_device_manager,
            wl_data_device_manager::GET_DATA_DEVICE,
            [Arg::New, Arg::Object(globals.seat)],
        );
        self.clipboard.borrow_mut().device = device;
    }

    pub(super) fn clipboard_event(&self, event: &mut wire::Event) {
        if event.is(&WL_DATA_SOURCE) {
            self.source_event(event);
            return;
        }
        let mut clipboard = self.clipboard.borrow_mut();
        if event.is(&WL_DATA_OFFER) {
            if event.opcode == wl_data_offer::event::OFFER
                && let Some(types) = clipboard.offers.get_mut(&event.object)
                && let Some(mime) = event.string(0)
                && types.len() < 64
            {
                types.push(mime.to_owned());
            } else if event.opcode == wl_data_offer::event::ACTION {
                drop(clipboard);
                self.drag_action(event);
            }
            return;
        }
        if event.object != clipboard.device {
            return;
        }
        match event.opcode {
            wl_data_device::event::DATA_OFFER => {
                clipboard.offers.insert(event.uint(0), Vec::new());
            }
            wl_data_device::event::SELECTION => {
                let offer = event.uint(0);
                let old = std::mem::replace(&mut clipboard.selection, offer);
                drop(clipboard);
                if old != 0 && old != offer {
                    self.destroy_offer(old);
                }
            }
            wl_data_device::event::ENTER => {
                drop(clipboard);
                self.drag_enters(event);
            }
            wl_data_device::event::LEAVE => {
                drop(clipboard);
                self.drag_leaves();
            }
            wl_data_device::event::DROP => {
                drop(clipboard);
                self.dropped();
            }
            _ => {}
        }
    }

    pub(super) fn destroy_offer(&self, offer: u32) {
        if self.clipboard.borrow_mut().offers.remove(&offer).is_some() {
            self.request(offer, wl_data_offer::DESTROY, []);
        }
    }

    fn source_event(&self, event: &mut wire::Event) {
        let clipboard = self.clipboard.borrow();
        let Some((source, text)) = clipboard
            .source
            .iter()
            .chain(&clipboard.replaced)
            .find(|(id, _)| *id == event.object)
        else {
            return;
        };
        let (source, text) = (*source, Arc::clone(text));
        drop(clipboard);
        match event.opcode {
            wl_data_source::event::SEND => {
                let Some(fd) = event.take_fd(1) else {
                    return;
                };
                // The reader may be slow, or this very window, reading in its loop: the text
                // goes from a thread of its own. Rust ignores SIGPIPE, so a reader that leaves
                // ends the write with an error.
                let spawned = std::thread::Builder::new()
                    .name("duydas-clipboard".to_owned())
                    .spawn(move || send(File::from(fd), text.as_bytes()));
                drop(spawned);
            }
            wl_data_source::event::CANCELLED => {
                let mut clipboard = self.clipboard.borrow_mut();
                clipboard.source.take_if(|(id, _)| *id == source);
                clipboard.replaced.retain(|(id, _)| *id != source);
                drop(clipboard);
                self.request(source, wl_data_source::DESTROY, []);
            }
            #[cfg(test)]
            wl_data_source::event::DND_FINISHED => {
                self.clipboard.borrow_mut().is_finished = true;
            }
            _ => {}
        }
    }

    pub(super) fn set_clipboard_text(&self, text: &str) -> Result<(), Error> {
        let manager = self.globals.get().data_device_manager;
        let device = self.clipboard.borrow().device;
        if manager == 0 || device == 0 {
            return Err(os("wl_data_device_manager", 0));
        }
        let serial = self.input_serial.get();
        if serial == 0 {
            // The compositor takes it only as the answer to the user's input.
            return Err(os("wl_data_device.set_selection", 0));
        }
        // A fresh source each time: a source is offered once.
        let source = self.request(
            manager,
            wl_data_device_manager::CREATE_DATA_SOURCE,
            [Arg::New],
        );
        for mime in TEXT_TYPES {
            self.request(source, wl_data_source::OFFER, [Arg::Str(Some(mime))]);
        }
        self.request(
            device,
            wl_data_device::SET_SELECTION,
            [Arg::Object(source), Arg::Uint(serial)],
        );
        let mut conn = self.conn.borrow_mut();
        conn.flush();
        if let Some(failure) = conn.broken() {
            return Err(os(failure.call, failure.code));
        }
        drop(conn);
        let mut clipboard = self.clipboard.borrow_mut();
        if let Some(old) = clipboard.source.replace((source, Arc::from(text))) {
            clipboard.replaced.push(old);
        }
        let oldest =
            (clipboard.replaced.len() > MAX_REPLACED).then(|| clipboard.replaced.remove(0));
        drop(clipboard);
        if let Some((oldest, _)) = oldest {
            self.request(oldest, wl_data_source::DESTROY, []);
        }
        Ok(())
    }

    pub(super) fn clipboard_text(&self) -> Option<String> {
        let clipboard = self.clipboard.borrow();
        if let Some((_, text)) = &clipboard.source {
            return Some(text.to_string());
        }
        let offer = clipboard.selection;
        let types = clipboard.offers.get(&offer)?;
        let mime = TEXT_TYPES.iter().find(|t| types.iter().any(|m| m == *t))?;
        drop(clipboard);
        let bytes = self.receive(offer, mime)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Reads an offer through a pipe. Events that arrive meanwhile wait for the loop, but
    /// pings are answered and the window's own source serves, so neither the compositor nor
    /// a paste from this window stalls.
    pub(super) fn receive(&self, offer: u32, mime: &str) -> Option<Vec<u8>> {
        // Blocking, as the writer's end is shared with the writer: poll says when to read.
        let (mut read, write) = std::io::pipe().ok()?;
        self.request(
            offer,
            wl_data_offer::RECEIVE,
            [Arg::Str(Some(mime)), Arg::Fd(write.into())],
        );
        let deadline = Instant::now() + PASTE_TIMEOUT;
        let mut bytes = Vec::new();
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            let mut poll = [
                sys::pollfd {
                    fd: read.as_raw_fd(),
                    events: sys::POLLIN,
                    revents: 0,
                },
                sys::pollfd {
                    fd: self.conn.borrow().fd(),
                    events: sys::POLLIN
                        | if self.conn.borrow().has_output() {
                            sys::POLLOUT
                        } else {
                            0
                        },
                    revents: 0,
                },
            ];
            let ms = c_int::try_from(left.as_millis().max(1)).unwrap_or(c_int::MAX);
            // SAFETY: the array holds two live pollfd structs, as the count says.
            if unsafe { sys::poll(poll.as_mut_ptr(), 2, ms) } < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            if poll[1].revents != 0 {
                self.serve_during_paste(poll[1].revents);
                if self.conn.borrow().failure().is_some() {
                    return None;
                }
            }
            if poll[0].revents != 0 {
                let mut chunk = [0_u8; 64 * 1024];
                match read.read(&mut chunk) {
                    Ok(0) => return Some(bytes),
                    Ok(n) if bytes.len() + n <= PASTE_LIMIT => bytes.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    _ => return None,
                }
            }
        }
    }

    fn serve_during_paste(&self, revents: i16) {
        if revents & sys::POLLOUT != 0 {
            self.conn.borrow_mut().flush();
        }
        if revents & (sys::POLLIN | sys::POLLERR | sys::POLLHUP) != 0 {
            let mut conn = self.conn.borrow_mut();
            let mut budget = super::MAX_READS;
            while budget > 0 && conn.read() {
                budget -= 1;
            }
        }
        loop {
            let event = self.conn.borrow_mut().next_event();
            let Some(mut event) = event else {
                break;
            };
            if event.is(&XDG_WM_BASE) && event.opcode == xdg_wm_base::event::PING {
                self.request(event.object, xdg_wm_base::PONG, [Arg::Uint(event.uint(0))]);
            } else if event.is(&WL_DATA_SOURCE) {
                self.source_event(&mut event);
            } else if event.is(&WL_CALLBACK) || event.is(&WL_BUFFER) {
                // Their ids may be another object's by the time the loop would handle them.
                self.handle(event);
            } else {
                self.deferred.borrow_mut().push_back(event);
            }
        }
        self.conn.borrow_mut().flush();
    }

    pub(super) fn clipboard_teardown(&self) {
        let mut own = self.clipboard.borrow_mut();
        let takes_files = own.takes_files;
        let empty = Clipboard {
            takes_files,
            ..Clipboard::default()
        };
        let mut clipboard = std::mem::replace(&mut *own, empty);
        drop(own);
        for (source, _) in clipboard.source.take().iter().chain(&clipboard.replaced) {
            self.request(*source, wl_data_source::DESTROY, []);
        }
        for offer in clipboard.offers.into_keys() {
            self.request(offer, wl_data_offer::DESTROY, []);
        }
        if clipboard.device != 0
            && self
                .conn
                .borrow()
                .version(clipboard.device)
                .is_some_and(|v| v >= 2)
        {
            self.request(clipboard.device, wl_data_device::RELEASE, []);
        }
    }
}
