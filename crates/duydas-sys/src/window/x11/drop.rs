//! Files that the user drops on the window, by the protocol XDND, version 5
//! (<https://www.freedesktop.org/wiki/Specifications/XDND/>).
//!
//! The program that the files come from asks with messages whether the window takes them, and has
//! them as a selection of their own.

use std::cell::Cell;
use std::ffi::c_long;
use std::time::Instant;

use super::super::Event;
use super::super::chooser;
use super::conn::Conn;
use super::ffi::{self, Atom, Window, XClientMessageEvent, XEvent};
use super::{CLIPBOARD_TIMEOUT, Conversion, Inner};

const VERSION: u8 = 5;
/// Before this one, messages had other meanings.
const OLDEST: u8 = 3;
/// The most kinds that a program offers its files as.
const KINDS_LIMIT: usize = 4 * 1024;

#[derive(Debug, Clone, Copy)]
struct Atoms {
    aware: Atom,
    selection: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop: Atom,
    finished: Atom,
    type_list: Atom,
    copy: Atom,
    uri_list: Atom,
}

/// Something that is held over the window.
#[derive(Debug, Clone, Copy)]
struct Drag {
    source: Window,
    has_files: bool,
}

#[derive(Debug)]
pub(super) struct Drops {
    atoms: Atoms,
    are_taken: Cell<bool>,
    drag: Cell<Option<Drag>>,
    /// Where the files are written, another one than the time before: a program that is too late
    /// does not write into what the next one hands over.
    replies: Cell<[Atom; 2]>,
}

impl Drops {
    pub(super) fn new(conn: &Conn) -> Self {
        Self {
            atoms: Atoms {
                aware: conn.intern(c"XdndAware"),
                selection: conn.intern(c"XdndSelection"),
                enter: conn.intern(c"XdndEnter"),
                position: conn.intern(c"XdndPosition"),
                status: conn.intern(c"XdndStatus"),
                leave: conn.intern(c"XdndLeave"),
                drop: conn.intern(c"XdndDrop"),
                finished: conn.intern(c"XdndFinished"),
                type_list: conn.intern(c"XdndTypeList"),
                copy: conn.intern(c"XdndActionCopy"),
                uri_list: conn.intern(c"text/uri-list"),
            },
            are_taken: Cell::new(false),
            drag: Cell::new(None),
            replies: Cell::new(
                [c"_DUYDAS_DROP_A", c"_DUYDAS_DROP_B"].map(|name| conn.intern(name)),
            ),
        }
    }
}

impl Inner {
    pub(super) fn take_files(&self, take: bool) {
        let aware = self.drops.atoms.aware;
        self.drops.are_taken.set(take);
        if take {
            self.conn
                .set_longs(self.window, aware, ffi::XA_ATOM, &[VERSION.into()]);
        } else {
            self.conn.delete_property(self.window, aware);
        }
    }

    /// A message to the window that is not about the window itself.
    pub(super) fn drop_message(&self, message: &XClientMessageEvent) {
        let atoms = self.drops.atoms;
        if message.format != 32 {
            return;
        }
        // Xlib widens what is 32 bits long as if it had a sign.
        let data = message.data.map(|long| long as u32);
        let source = Window::from(data[0]);
        if message.message_type == atoms.enter {
            let [_, about, kinds @ ..] = data;
            let version = about.to_be_bytes()[0];
            let has_files = if about & 1 == 0 {
                kinds.contains(&(atoms.uri_list as u32))
            } else {
                let all = self
                    .conn
                    .get_property(source, atoms.type_list, false, KINDS_LIMIT);
                all.is_some_and(|all| all.longs.contains(&atoms.uri_list))
            };
            self.drops
                .drag
                .set((version >= OLDEST).then_some(Drag { source, has_files }));
            return;
        }
        let Some(drag) = self.drops.drag.get().filter(|drag| drag.source == source) else {
            return;
        };
        let is_taken = drag.has_files && self.drops.are_taken.get() && self.visible.get();
        let action = if is_taken { atoms.copy } else { ffi::NONE };
        if message.message_type == atoms.position {
            // Without a rectangle, it asks again wherever the pointer goes.
            let answer = [c_long::from(is_taken), 0, 0, action as c_long];
            self.answer_drag(source, atoms.status, answer);
        } else if message.message_type == atoms.leave {
            self.drops.drag.set(None);
        } else if message.message_type == atoms.drop {
            self.drops.drag.set(None);
            let files = is_taken.then(|| self.dropped(data[2].into()));
            let files = files.unwrap_or_default();
            let is_taken = !files.is_empty();
            let action = if is_taken { action } else { ffi::NONE };
            let answer = [c_long::from(is_taken), action as c_long, 0, 0];
            self.answer_drag(source, atoms.finished, answer);
            if is_taken {
                self.push(Event::FilesDropped(files));
            }
        }
    }

    fn answer_drag(&self, source: Window, message_type: Atom, [a, b, c, d]: [c_long; 4]) {
        let mut event = XEvent::zeroed();
        event.client = XClientMessageEvent {
            type_: ffi::CLIENT_MESSAGE,
            serial: 0,
            send_event: ffi::TRUE,
            display: self.conn.dpy,
            window: source,
            message_type,
            format: 32,
            data: [self.window as c_long, a, b, c, d],
        };
        self.conn.send_event(source, 0, &mut event);
    }

    /// Reads the files. `time` is that of the drop, by which the other program finds them.
    fn dropped(&self, time: ffi::Time) -> Vec<std::path::PathBuf> {
        let atoms = self.drops.atoms;
        let deadline = Instant::now() + CLIPBOARD_TIMEOUT;
        // On the window itself: some programs know what was dropped by the window that asks.
        let (from, to) = (atoms.selection, self.window);
        let [reply, other] = self.drops.replies.get();
        self.drops.replies.set([other, reply]);
        match self.convert(from, atoms.uri_list, (to, reply), time, deadline) {
            Conversion::Read(kind, list) if kind == atoms.uri_list => chooser::paths(&list),
            _ => Vec::new(),
        }
    }
}
