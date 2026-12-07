//! Typed text: key presses through the input method, and its compositions.
//!
//! AppKit hands a key press to the input method, which answers by calling the view
//! (`NSTextInputClient`) before the call returns. What it says is held until then, so the key
//! event, which depends on it, reaches the handler first.

use std::cell::{Cell, RefCell};

use super::super::{Event, ImeEvent, Key, KeyEvent, Rect};
use super::Inner;
use super::appkit::{NSArray, NSEvent, NSPoint, NSRange, NSRect, NSSize};
use super::keys;

#[derive(Debug)]
pub(super) struct Text {
    allowed: Cell<bool>,
    /// The text cursor, in physical pixels.
    area: Cell<Option<Rect>>,
    /// The text being composed.
    marked: RefCell<String>,
    /// The selected part of it, in UTF-16 units.
    selected: Cell<NSRange>,
    /// The input method is being told to forget the composition: what it answers is old.
    discarding: Cell<bool>,
    /// What the key being handled typed so far.
    held: RefCell<Option<Vec<Event>>>,
    /// The input method left the key being handled to the app.
    passed_on: Cell<bool>,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            allowed: Cell::new(true),
            area: Cell::new(None),
            marked: RefCell::new(String::new()),
            selected: Cell::new(NSRange::NONE),
            discarding: Cell::new(false),
            held: RefCell::new(None),
            passed_on: Cell::new(false),
        }
    }
}

impl Text {
    pub(super) fn composing(&self) -> bool {
        !self.marked.borrow().is_empty()
    }

    /// A key press is with the input method: events wait for its answer.
    pub(super) fn holding(&self) -> bool {
        self.held.borrow().is_some()
    }

    /// The input method left a key to the app, as a command such as "insert a newline".
    pub(super) fn pass_on(&self) {
        self.passed_on.set(true);
    }

    pub(super) fn marked_range(&self) -> NSRange {
        if !self.composing() {
            return NSRange::NONE;
        }
        NSRange {
            location: 0,
            length: self.marked.borrow().encode_utf16().count(),
        }
    }

    pub(super) fn selected_range(&self) -> NSRange {
        if self.composing() {
            return self.selected.get();
        }
        // The text cursor. Where it is in the text only matters to input methods that read it.
        NSRange {
            location: 0,
            length: 0,
        }
    }
}

impl Inner {
    pub(super) fn key_down(&self, event: &NSEvent) {
        let key = keys::key_event(event, true);
        if self.system_shortcut(key) {
            return;
        }
        let composing = self.text.composing();
        if !self.text.allowed.get() {
            self.push(Event::Key(key));
            if !key.modifiers.control && !key.modifiers.logo {
                let text = event.characters().map_or(String::new(), |s| s.text());
                for c in keys::typed(&text) {
                    self.push(Event::Char(c));
                }
            }
            return;
        }
        *self.text.held.borrow_mut() = Some(Vec::new());
        self.text.passed_on.set(false);
        self.view.interpret_key_events(&NSArray::of_event(event));
        let typed = self.text.held.take().unwrap_or_default();
        let still_composing = self.text.composing();
        if composing && !still_composing && self.text.passed_on.get() {
            // The key ended the composition and then did its usual work, as Enter does with
            // Korean input.
            self.extend(typed);
            self.push(Event::Key(key));
            return;
        }
        let consumed = composing || still_composing;
        self.push(Event::Key(KeyEvent {
            key: if consumed { Key::ImeProcess } else { key.key },
            ..key
        }));
        self.extend(typed);
    }

    /// Shortcuts every app has, which its menu would handle.
    fn system_shortcut(&self, key: KeyEvent) -> bool {
        let m = key.modifiers;
        if !m.logo || m.shift || m.alt {
            return false;
        }
        let action: &dyn Fn() = match (m.control, key.key) {
            (false, Key::Character('q' | 'w')) => &|| self.push(Event::CloseRequested),
            (false, Key::Character('h')) => &|| self.app.hide(None),
            (false, Key::Character('m')) => &|| self.window.miniaturize(None),
            (true, Key::Character('f')) => &|| self.window.toggle_full_screen(None),
            (true, Key::Space) => &|| self.app.order_front_character_palette(None),
            _ => return false,
        };
        if !key.repeat {
            action();
        }
        true
    }

    fn push_text(&self, event: Event) {
        let mut held = self.text.held.borrow_mut();
        if let Some(held) = &mut *held {
            held.push(event);
        } else {
            drop(held);
            self.push(event);
        }
    }

    /// The input method typed text, which ends a composition.
    pub(super) fn insert_text(&self, text: &str) {
        if self.text.discarding.get() {
            return;
        }
        if self.text.marked.take().is_empty() {
            for c in keys::typed(text) {
                self.push_text(Event::Char(c));
            }
            return;
        }
        if !text.is_empty() {
            self.push_text(Event::Ime(ImeEvent::Commit(text.to_owned())));
        }
        self.push_text(Event::Ime(ImeEvent::End));
    }

    /// The composition changed.
    pub(super) fn set_marked_text(&self, text: String, selected: NSRange) {
        if self.text.discarding.get() || !self.text.allowed.get() {
            return;
        }
        if text.is_empty() {
            self.insert_text("");
            return;
        }
        let cursor = byte_offset(&text, selected.location);
        self.text.selected.set(selected);
        if self.text.marked.replace(text.clone()).is_empty() {
            self.push_text(Event::Ime(ImeEvent::Start));
        }
        self.push_text(Event::Ime(ImeEvent::Preedit { text, cursor }));
    }

    /// The composition ends, with its text as it is.
    pub(super) fn unmark_text(&self) {
        let text = self.text.marked.borrow().clone();
        if !text.is_empty() {
            self.insert_text(&text);
        }
    }

    /// Ends a composition from this side, keeping its text.
    pub(super) fn finish_composition(&self) {
        if !self.text.composing() {
            return;
        }
        // First, while the view still has the text AppKit may ask it about.
        if let Some(context) = self.view.input_context() {
            self.text.discarding.set(true);
            context.discard_marked_text();
            self.text.discarding.set(false);
        }
        self.unmark_text();
    }

    pub(super) fn set_ime_allowed(&self, allowed: bool) {
        self.text.allowed.set(allowed);
        if !allowed {
            self.finish_composition();
        }
    }

    pub(super) fn set_ime_cursor_area(&self, area: Rect) {
        if self.text.area.replace(Some(area)) != Some(area)
            && let Some(context) = self.view.input_context()
        {
            context.invalidate_character_coordinates();
        }
    }

    /// Where the text cursor is on the screen.
    pub(super) fn ime_rect(&self) -> NSRect {
        let area = self.text.area.get().unwrap_or_default();
        let scale = self.scale.get();
        let rect = NSRect {
            origin: NSPoint {
                x: f64::from(area.x) / scale,
                y: f64::from(area.y) / scale,
            },
            size: NSSize {
                width: f64::from(area.width) / scale,
                height: f64::from(area.height) / scale,
            },
        };
        self.window
            .rect_to_screen(self.view.rect_to_window(rect, None))
    }
}

/// The byte offset of a UTF-16 offset; none if it is past the end or inside a character.
fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut seen = 0;
    for (offset, c) in text.char_indices() {
        if seen == units {
            return Some(offset);
        }
        seen += c.len_utf16();
    }
    (seen == units).then_some(text.len())
}

#[cfg(test)]
mod tests {
    use super::byte_offset;

    #[test]
    fn offsets_convert_to_bytes() {
        let text = "aş😀b";
        let offsets: Vec<_> = (0..=6).map(|units| byte_offset(text, units)).collect();
        assert_eq!(
            offsets,
            [Some(0), Some(1), Some(3), None, Some(7), Some(8), None]
        );
        assert_eq!(byte_offset("", 0), Some(0));
    }
}
