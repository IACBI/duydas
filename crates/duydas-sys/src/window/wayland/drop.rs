//! Files that the user drops on the window, through `wl_data_device`.

use super::super::{Event, chooser};
use super::protocol::*;
use super::wire::Arg;
use super::{Inner, wire};

const FILES: &str = "text/uri-list";
/// `wl_data_device_manager.dnd_action.copy`.
const COPY: u32 = 1;
/// The first version of an offer with actions.
const WITH_ACTIONS: u32 = 3;

/// Something that is held over the window. Its offer stays until it leaves, also if the window does
/// not take it: some compositors end the drag for all windows when an offer goes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Drag {
    offer: u32,
    /// Of its coming over the window.
    serial: u32,
    has_files: bool,
    /// What the compositor was told.
    is_taken: bool,
    /// What the compositor would do with it, 0 for nothing.
    action: u32,
}

impl Inner {
    pub(super) fn take_files(&self, take: bool) {
        self.clipboard.borrow_mut().takes_files = take;
        self.answer_drag();
    }

    /// Something is held over the window.
    pub(super) fn drag_enters(&self, event: &wire::Event) {
        let (serial, offer) = (event.uint(0), event.uint(4));
        // The title bar that the window draws itself takes nothing.
        let is_inside = event.uint(1) == self.surface;
        self.drag_leaves();
        let mut clipboard = self.clipboard.borrow_mut();
        let Some(kinds) = clipboard.offers.get(&offer) else {
            return;
        };
        let has_files = is_inside && kinds.iter().any(|kind| kind == FILES);
        clipboard.drag = Some(Drag {
            offer,
            serial,
            has_files,
            is_taken: false,
            action: 0,
        });
        drop(clipboard);
        self.answer_drag();
    }

    /// Tells the compositor whether the window takes what is held over it, if that is something else
    /// than before. At first it does not.
    fn answer_drag(&self) {
        let mut clipboard = self.clipboard.borrow_mut();
        let takes_files = clipboard.takes_files;
        let Some(drag) = &mut clipboard.drag else {
            return;
        };
        let is_taken = drag.has_files && takes_files;
        if std::mem::replace(&mut drag.is_taken, is_taken) == is_taken {
            return;
        }
        let Drag { offer, serial, .. } = *drag;
        drop(clipboard);
        let kind = is_taken.then_some(FILES);
        let accepted = [Arg::Uint(serial), Arg::Str(kind)];
        self.request(offer, wl_data_offer::ACCEPT, accepted);
        if self.has_actions(offer) {
            let action = if is_taken { COPY } else { 0 };
            let actions = [Arg::Uint(action), Arg::Uint(action)];
            self.request(offer, wl_data_offer::SET_ACTIONS, actions);
        }
    }

    fn has_actions(&self, offer: u32) -> bool {
        let version = self.conn.borrow().version(offer);
        version.is_some_and(|version| version >= WITH_ACTIONS)
    }

    /// What happens to an offer if it is dropped.
    pub(super) fn drag_action(&self, event: &wire::Event) {
        if let Some(drag) = &mut self.clipboard.borrow_mut().drag
            && drag.offer == event.object
        {
            drag.action = event.uint(0);
        }
    }

    pub(super) fn drag_leaves(&self) {
        let drag = self.clipboard.borrow_mut().drag.take();
        if let Some(drag) = drag {
            self.destroy_offer(drag.offer);
        }
    }

    pub(super) fn dropped(&self) {
        let drag = self.clipboard.borrow_mut().drag.take();
        let Some(drag) = drag else {
            return;
        };
        let Drag { offer, action, .. } = drag;
        let does_nothing = self.has_actions(offer) && action != COPY;
        if !drag.is_taken || does_nothing || !self.visible.get() {
            self.destroy_offer(offer);
            return;
        }
        let list = self.receive(offer, FILES);
        let files = list.map(|list| chooser::paths(&list)).unwrap_or_default();
        // Destroyed without this, it tells the other program that nothing was taken.
        if !files.is_empty() && self.has_actions(offer) {
            self.request(offer, wl_data_offer::FINISH, []);
        }
        self.destroy_offer(offer);
        if !files.is_empty() {
            self.push(Event::FilesDropped(files));
        }
    }
}
