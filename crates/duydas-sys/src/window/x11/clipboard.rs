//! The CLIPBOARD selection, as ICCCM describes it: answering other clients' requests while the
//! window owns it, incrementally (INCR) for text too large for one request.
//!
//! Reading the selection waits for the owner's reply inside the backend's event loop (see
//! `Inner::clipboard_text` in the module above), which feeds requests that arrive meanwhile
//! to [`Clipboard::answer`].

use std::ffi::c_ulong;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::conn::Conn;
use super::ffi::{self, Atom, Time, Window, XEvent};

/// The atoms selections use.
#[derive(Debug, Clone, Copy)]
pub(super) struct Atoms {
    pub(super) clipboard: Atom,
    pub(super) targets: Atom,
    pub(super) timestamp: Atom,
    pub(super) multiple: Atom,
    pub(super) utf8_string: Atom,
    pub(super) text: Atom,
    pub(super) incr: Atom,
    pub(super) atom_pair: Atom,
    /// The property on our window that replies are written to.
    pub(super) reply: Atom,
    pub(super) clipboard_manager: Atom,
    pub(super) save_targets: Atom,
}

impl Atoms {
    pub(super) fn new(conn: &Conn) -> Self {
        Self {
            clipboard: conn.intern(c"CLIPBOARD"),
            targets: conn.intern(c"TARGETS"),
            timestamp: conn.intern(c"TIMESTAMP"),
            multiple: conn.intern(c"MULTIPLE"),
            utf8_string: conn.intern(c"UTF8_STRING"),
            text: conn.intern(c"TEXT"),
            incr: conn.intern(c"INCR"),
            atom_pair: conn.intern(c"ATOM_PAIR"),
            reply: conn.intern(c"_DUYDAS_SELECTION"),
            clipboard_manager: conn.intern(c"CLIPBOARD_MANAGER"),
            save_targets: conn.intern(c"SAVE_TARGETS"),
        }
    }
}

/// An incremental transfer to another client: a chunk each time it deletes the property.
#[derive(Debug)]
struct Transfer {
    requestor: Window,
    property: Atom,
    type_: Atom,
    data: Rc<[u8]>,
    sent: usize,
    last: Instant,
}

/// How long an incremental transfer may wait for the requestor before it is dropped.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5);

/// What the window offers as the clipboard, and the transfers under way.
#[derive(Debug, Default)]
pub(super) struct Clipboard {
    /// The text, as UTF-8, while the window owns the selection, and when it took it.
    owned: Option<(Rc<[u8]>, Time)>,
    transfers: Vec<Transfer>,
    /// Larger replies go incrementally; set below the request limit in tests.
    pub(super) incr_above: Option<usize>,
    /// The window's own events are selected already; other requestors' are only for INCR.
    pub(super) window: Window,
    /// How long an incremental transfer may wait for its requestor; shorter in tests.
    pub(super) transfer_timeout: Duration,
}

impl Clipboard {
    pub(super) fn new(window: Window) -> Self {
        Self {
            window,
            transfer_timeout: TRANSFER_TIMEOUT,
            ..Self::default()
        }
    }

    pub(super) fn own(&mut self, text: &str, time: Time) {
        self.owned = Some((Rc::from(text.as_bytes()), time));
    }

    pub(super) fn owns(&self) -> bool {
        self.owned.is_some()
    }

    pub(super) fn owned_text(&self) -> Option<String> {
        self.owned
            .as_ref()
            .map(|(bytes, _)| String::from_utf8_lossy(bytes).into_owned())
    }

    /// Another client took the selection.
    pub(super) fn lost(&mut self) {
        self.owned = None;
    }

    /// Whether the window watches this one's properties anyway: its own, and the roots', which tell
    /// of a new scale and of input methods. A connection has one set of events per window, so
    /// letting go after a transfer would end that too.
    fn is_watched(&self, conn: &Conn, requestor: Window) -> bool {
        [self.window, conn.root, conn.first_root()].contains(&requestor)
    }

    /// Stops watching a requestor once no transfer to it is left.
    pub(super) fn release(&self, conn: &Conn, requestor: Window) {
        if !self.is_watched(conn, requestor)
            && !self.transfers.iter().any(|t| t.requestor == requestor)
        {
            conn.select_input(requestor, 0);
        }
    }

    fn limit(&self, conn: &Conn) -> usize {
        self.incr_above
            .unwrap_or_else(|| conn.max_request_bytes())
            .max(1)
    }

    /// Answers a SelectionRequest and tells the requestor.
    pub(super) fn answer(
        &mut self,
        conn: &Conn,
        atoms: &Atoms,
        window: Window,
        request: &ffi::XSelectionRequestEvent,
    ) {
        // Obsolete clients give no property: the target is the property then.
        let property = if request.property == ffi::NONE {
            request.target
        } else {
            request.property
        };
        let mut granted = false;
        // MULTIPLE lists its conversions in the property: without one there is no list.
        let malformed = request.target == atoms.multiple && request.property == ffi::NONE;
        if request.selection == atoms.clipboard
            && !malformed
            && request.owner == window
            && let Some((data, since)) = self.owned.clone()
            && at_or_after(request.time, since)
        {
            granted = if request.target == atoms.multiple {
                self.answer_multiple(conn, atoms, request.requestor, property, &data, since)
            } else {
                self.convert(
                    conn,
                    atoms,
                    request.requestor,
                    request.target,
                    property,
                    &data,
                    since,
                )
            };
        }
        let mut reply = XEvent::zeroed();
        reply.selection = ffi::XSelectionEvent {
            type_: ffi::SELECTION_NOTIFY,
            serial: 0,
            send_event: ffi::TRUE,
            display: conn.dpy,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if granted { property } else { ffi::NONE },
            time: request.time,
        };
        conn.send_event(request.requestor, 0, &mut reply);
    }

    /// Writes the selection as `target` to the requestor's property; false if it cannot.
    #[allow(clippy::too_many_arguments, reason = "the parts of one conversion")]
    fn convert(
        &mut self,
        conn: &Conn,
        atoms: &Atoms,
        requestor: Window,
        target: Atom,
        property: Atom,
        data: &Rc<[u8]>,
        since: Time,
    ) -> bool {
        if target == atoms.targets {
            let mut offered = vec![
                atoms.targets,
                atoms.timestamp,
                atoms.multiple,
                atoms.utf8_string,
                atoms.text,
            ];
            if latin1(data).is_some() {
                offered.push(ffi::XA_STRING);
            }
            conn.set_longs(requestor, property, ffi::XA_ATOM, &offered);
            return true;
        }
        if target == atoms.timestamp {
            conn.set_longs(requestor, property, ffi::XA_INTEGER, &[since]);
            return true;
        }
        if target == atoms.utf8_string || target == atoms.text {
            self.send(
                conn,
                atoms,
                requestor,
                property,
                atoms.utf8_string,
                Rc::clone(data),
            );
            return true;
        }
        if target == ffi::XA_STRING {
            // STRING is Latin-1: only text it can hold.
            if let Some(latin1) = latin1(data) {
                self.send(
                    conn,
                    atoms,
                    requestor,
                    property,
                    ffi::XA_STRING,
                    Rc::from(latin1),
                );
                return true;
            }
        }
        false
    }

    /// MULTIPLE: the requestor's property lists target and property pairs; each is converted,
    /// and the target of one that fails is replaced by None, as ICCCM says.
    fn answer_multiple(
        &mut self,
        conn: &Conn,
        atoms: &Atoms,
        requestor: Window,
        property: Atom,
        data: &Rc<[u8]>,
        since: Time,
    ) -> bool {
        let Some(list) = conn.get_property(requestor, property, false, 1 << 16) else {
            return false;
        };
        if list.format != 32 || list.longs.len() % 2 != 0 || list.remaining != 0 {
            return false;
        }
        let mut pairs = list.longs;
        for pair in pairs.chunks_mut(2) {
            let (target, target_property) = (pair[0], pair[1]);
            // A pair writing into the list itself would overwrite the answer.
            if target == atoms.multiple
                || target_property == ffi::NONE
                || target_property == property
                || !self.convert(conn, atoms, requestor, target, target_property, data, since)
            {
                pair[0] = ffi::NONE;
            }
        }
        conn.set_longs(requestor, property, atoms.atom_pair, &pairs);
        true
    }

    fn send(
        &mut self,
        conn: &Conn,
        atoms: &Atoms,
        requestor: Window,
        property: Atom,
        type_: Atom,
        data: Rc<[u8]>,
    ) {
        if data.len() <= self.limit(conn) {
            conn.set_bytes(requestor, property, type_, &data, false);
            return;
        }
        // Watch the requestor's property before announcing the transfer, so no deletion is
        // missed.
        if !self.is_watched(conn, requestor) {
            conn.select_input(requestor, ffi::PROPERTY_CHANGE_MASK);
        }
        let size = c_ulong::try_from(data.len()).unwrap_or(c_ulong::MAX);
        conn.set_longs(requestor, property, atoms.incr, &[size]);
        self.transfers
            .retain(|t| t.requestor != requestor || t.property != property);
        self.transfers.push(Transfer {
            requestor,
            property,
            type_,
            data,
            sent: 0,
            last: Instant::now(),
        });
    }

    /// A property changed on some window: the next chunk of a transfer, if a requestor took
    /// the last one.
    pub(super) fn property_changed(&mut self, conn: &Conn, event: &ffi::XPropertyEvent) {
        let now = Instant::now();
        self.expire_at(conn, now);
        if event.state != ffi::PROPERTY_DELETE {
            return;
        }
        let limit = self.limit(conn);
        let Some(at) = self
            .transfers
            .iter()
            .position(|t| t.requestor == event.window && t.property == event.atom)
        else {
            return;
        };
        let transfer = &mut self.transfers[at];
        let end = transfer.data.len().min(transfer.sent + limit);
        let chunk = &transfer.data[transfer.sent..end];
        conn.set_bytes(
            transfer.requestor,
            transfer.property,
            transfer.type_,
            chunk,
            false,
        );
        transfer.last = now;
        if chunk.is_empty() {
            // The empty chunk ends the transfer.
            let requestor = transfer.requestor;
            self.transfers.swap_remove(at);
            self.release(conn, requestor);
        } else {
            transfer.sent = end;
        }
    }
}

impl Clipboard {
    /// Drops the transfers whose requestor stopped taking chunks: it may have gone.
    pub(super) fn expire(&mut self, conn: &Conn) {
        if !self.transfers.is_empty() {
            self.expire_at(conn, Instant::now());
        }
    }

    fn expire_at(&mut self, conn: &Conn, now: Instant) {
        for requestor in self.take_expired(now) {
            self.release(conn, requestor);
        }
    }

    /// Removes the transfers that waited too long by `now`; their requestors.
    fn take_expired(&mut self, now: Instant) -> Vec<Window> {
        let timeout = self.transfer_timeout;
        let expired: Vec<Window> = self
            .transfers
            .iter()
            .filter(|t| now.duration_since(t.last) >= self.transfer_timeout)
            .map(|t| t.requestor)
            .collect();
        self.transfers
            .retain(|t| now.duration_since(t.last) < timeout);
        expired
    }

    /// How many incremental transfers are under way.
    #[cfg(test)]
    pub(super) fn transfer_count(&self) -> usize {
        self.transfers.len()
    }

    /// When the next transfer expires, if one is under way.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.transfers
            .iter()
            .map(|t| t.last + self.transfer_timeout)
            .min()
    }
}

/// UTF-8 text as ICCCM's STRING, if it fits: Latin-1's printable characters, tab and newline.
fn latin1(utf8: &[u8]) -> Option<Vec<u8>> {
    String::from_utf8_lossy(utf8)
        .chars()
        .map(|c| {
            let byte = u8::try_from(u32::from(c)).ok()?;
            let printable = matches!(byte, b'\t' | b'\n' | 0x20..=0x7e | 0xa0..=0xff);
            printable.then_some(byte)
        })
        .collect()
}

/// Whether a server time is at or after another. X times are 32-bit milliseconds that wrap
/// every 49.7 days; CurrentTime stands for now.
fn at_or_after(time: Time, since: Time) -> bool {
    const LOW: Time = 0xFFFF_FFFF;
    time == ffi::CURRENT_TIME || (time & LOW).wrapping_sub(since & LOW) & LOW < 0x8000_0000
}

/// The text of a reply property: UTF-8, or Latin-1 for STRING.
pub(super) fn decode(type_: Atom, utf8_string: Atom, bytes: &[u8]) -> Option<String> {
    if type_ == utf8_string {
        Some(String::from_utf8_lossy(bytes).into_owned())
    } else if type_ == ffi::XA_STRING {
        Some(bytes.iter().map(|&b| char::from(b)).collect())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_compare_across_the_wrap() {
        assert!(at_or_after(10, 10));
        assert!(at_or_after(11, 10));
        assert!(!at_or_after(9, 10));
        assert!(at_or_after(5, 0xFFFF_FFF0), "just after the wrap");
        assert!(!at_or_after(0xFFFF_FFF0, 5), "just before the wrap");
        assert!(at_or_after(ffi::CURRENT_TIME, 1234));
        assert!(at_or_after(10 + 0x7FFF_FFFF, 10), "half the range ahead");
        assert!(
            !at_or_after(10 + 0x8000_0000, 10),
            "more than half ahead is behind"
        );
    }

    #[test]
    fn stalled_transfers_expire() {
        let start = Instant::now();
        let transfer = |requestor, last| Transfer {
            requestor,
            property: 1,
            type_: 2,
            data: Rc::from(&b"text"[..]),
            sent: 0,
            last,
        };
        let mut clipboard = Clipboard::new(1);
        assert_eq!(clipboard.deadline(), None);
        clipboard.transfers.push(transfer(7, start));
        clipboard
            .transfers
            .push(transfer(8, start + Duration::from_secs(1)));
        assert_eq!(clipboard.deadline(), Some(start + TRANSFER_TIMEOUT));
        assert!(
            clipboard
                .take_expired(start + TRANSFER_TIMEOUT - Duration::from_millis(1))
                .is_empty()
        );
        assert_eq!(clipboard.take_expired(start + TRANSFER_TIMEOUT), [7]);
        assert_eq!(
            clipboard.deadline(),
            Some(start + Duration::from_secs(1) + TRANSFER_TIMEOUT)
        );
        assert_eq!(clipboard.transfers.len(), 1);
    }

    #[test]
    fn only_latin1_text_is_a_string() {
        assert_eq!(latin1("cç".as_bytes()).as_deref(), Some(&[0x63, 0xe7][..]));
        assert_eq!(latin1("ğ".as_bytes()), None);
        assert_eq!(latin1(b"a\tb\n").as_deref(), Some(&b"a\tb\n"[..]));
        assert_eq!(latin1(b"a\r\n"), None, "no carriage returns");
        assert_eq!(latin1("\u{85}".as_bytes()), None, "no C1 controls");
    }

    #[test]
    fn replies_decode_by_type() {
        let utf8 = 99;
        assert_eq!(
            decode(utf8, utf8, "İğ東".as_bytes()).as_deref(),
            Some("İğ東")
        );
        assert_eq!(
            decode(ffi::XA_STRING, utf8, &[0x63, 0xe7]).as_deref(),
            Some("cç")
        );
        assert_eq!(decode(7, utf8, b"x"), None);
    }
}
