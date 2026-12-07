//! Input methods through `zwp_text_input_v3`: the compositor passes the text input to IBus or
//! fcitx5, which send back preedit and committed text. Keys the input method uses never reach
//! the window.

use super::super::{Event, ImeEvent, Rect};
use super::Inner;
use super::protocol::*;
use super::wire::{self, Arg};

#[derive(Debug, Default)]
pub(super) struct TextInput {
    id: u32,
    /// The compositor's text-input focus is on the window.
    entered: bool,
    /// The backend sent `enable` and not `disable` since.
    enabled: bool,
    /// How many times `commit` was sent, as `done` counts them, and at the last `enable`.
    commits: u32,
    enabled_at: u32,
    /// The app allows input methods.
    pub(super) allowed: bool,
    /// The text cursor, in physical pixels.
    area: Option<Rect>,
    /// What the batch until `done` set.
    pending_preedit: Option<(String, i32)>,
    pending_commit: Option<String>,
    /// The composition shown.
    preedit: String,
    composing: bool,
}

impl TextInput {
    pub(super) fn new() -> Self {
        Self {
            allowed: true,
            ..Self::default()
        }
    }
}

/// The byte offset of a preedit cursor, if it is one inside the text.
fn cursor(text: &str, begin: i32) -> Option<usize> {
    let at = usize::try_from(begin).ok()?;
    (at <= text.len() && text.is_char_boundary(at)).then_some(at)
}

impl Inner {
    /// Makes the text input once the seat and the manager are known.
    pub(super) fn create_text_input(&self) {
        let globals = self.globals.get();
        if globals.text_input_manager == 0 || globals.seat == 0 || self.text_input.borrow().id != 0
        {
            return;
        }
        let id = self.request(
            globals.text_input_manager,
            zwp_text_input_manager_v3::GET_TEXT_INPUT,
            [Arg::New, Arg::Object(globals.seat)],
        );
        self.text_input.borrow_mut().id = id;
    }

    pub(super) fn text_input_event(&self, event: &wire::Event) {
        let mut input = self.text_input.borrow_mut();
        if event.object != input.id {
            return;
        }
        match event.opcode {
            zwp_text_input_v3::event::ENTER => {
                if event.uint(0) == self.surface {
                    input.entered = true;
                    drop(input);
                    self.sync_text_input();
                }
            }
            zwp_text_input_v3::event::LEAVE => {
                if event.uint(0) == self.surface {
                    input.entered = false;
                    // Leaving disables the text input on the compositor's side.
                    input.enabled = false;
                    input.pending_preedit = None;
                    input.pending_commit = None;
                    input.preedit.clear();
                    let ended = std::mem::take(&mut input.composing);
                    drop(input);
                    if ended {
                        self.push(Event::Ime(ImeEvent::End));
                    }
                }
            }
            zwp_text_input_v3::event::PREEDIT_STRING => {
                let text = event.string(0).unwrap_or_default().to_owned();
                input.pending_preedit = Some((text, event.int(1)));
            }
            zwp_text_input_v3::event::COMMIT_STRING => {
                input.pending_commit = event.string(0).map(str::to_owned);
            }
            zwp_text_input_v3::event::DONE => {
                let commit = input.pending_commit.take();
                let preedit = input.pending_preedit.take();
                let stale = event.uint(0).wrapping_sub(input.enabled_at) > u32::MAX / 2;
                if !input.enabled || stale {
                    // From before the app disallowed input methods, whose text it kept.
                    return;
                }
                // The protocol's order: the old preedit goes, the commit goes in, the new
                // preedit is shown. A batch without a preedit leaves none.
                let mut events = Vec::new();
                if let Some(text) = commit.filter(|t| !t.is_empty()) {
                    events.push(ImeEvent::Commit(text));
                }
                let (text, begin) = preedit.unwrap_or_default();
                if text.is_empty() {
                    if std::mem::take(&mut input.composing) {
                        events.push(ImeEvent::End);
                    }
                    input.preedit.clear();
                } else {
                    if !std::mem::replace(&mut input.composing, true) {
                        events.push(ImeEvent::Start);
                    }
                    let cursor = cursor(&text, begin);
                    input.preedit.clone_from(&text);
                    events.push(ImeEvent::Preedit { text, cursor });
                }
                drop(input);
                for event in events {
                    self.push(Event::Ime(event));
                }
            }
            _ => {}
        }
    }

    /// Enables the text input while the app allows input methods and the compositor's
    /// text-input focus is on the window, and disables it otherwise.
    pub(super) fn sync_text_input(&self) {
        let mut input = self.text_input.borrow_mut();
        if input.id == 0 {
            return;
        }
        let wanted = input.allowed && input.entered;
        let id = input.id;
        if wanted && !input.enabled {
            input.enabled = true;
            input.enabled_at = input.commits.wrapping_add(1);
            input.pending_preedit = None;
            input.pending_commit = None;
            let area = input.area;
            drop(input);
            self.request(id, zwp_text_input_v3::ENABLE, []);
            self.request(
                id,
                zwp_text_input_v3::SET_CONTENT_TYPE,
                [
                    Arg::Uint(zwp_text_input_v3::CONTENT_HINT_NONE),
                    Arg::Uint(zwp_text_input_v3::CONTENT_PURPOSE_NORMAL),
                ],
            );
            if let Some(area) = area {
                self.send_cursor_rectangle(id, area);
            }
            self.commit_text_input(id);
        } else if !wanted && input.enabled {
            input.enabled = false;
            drop(input);
            self.request(id, zwp_text_input_v3::DISABLE, []);
            self.commit_text_input(id);
        }
    }

    fn commit_text_input(&self, id: u32) {
        self.request(id, zwp_text_input_v3::COMMIT, []);
        let mut input = self.text_input.borrow_mut();
        input.commits = input.commits.wrapping_add(1);
    }

    fn send_cursor_rectangle(&self, id: u32, area: Rect) {
        // Surface-local logical coordinates.
        let scale = self.scale.get().max(f32::EPSILON);
        let to = |v: f32| v.round() as i32;
        let args = [
            Arg::Int(to(area.x as f32 / scale)),
            Arg::Int(to(area.y as f32 / scale)),
            Arg::Int(to(area.width as f32 / scale).max(1)),
            Arg::Int(to(area.height as f32 / scale).max(1)),
        ];
        self.request(id, zwp_text_input_v3::SET_CURSOR_RECTANGLE, args);
    }

    pub(super) fn set_ime_allowed(&self, allowed: bool) {
        let mut input = self.text_input.borrow_mut();
        if std::mem::replace(&mut input.allowed, allowed) == allowed {
            return;
        }
        if !allowed && std::mem::take(&mut input.composing) {
            // Keep what the user typed: it arrives after the current event.
            let text = std::mem::take(&mut input.preedit);
            drop(input);
            if !text.is_empty() {
                self.push(Event::Ime(ImeEvent::Commit(text)));
            }
            self.push(Event::Ime(ImeEvent::End));
        } else {
            drop(input);
        }
        self.sync_text_input();
    }

    pub(super) fn set_ime_cursor_area(&self, area: Rect) {
        let mut input = self.text_input.borrow_mut();
        if input.area == Some(area) {
            return;
        }
        input.area = Some(area);
        let (id, enabled) = (input.id, input.enabled);
        drop(input);
        if enabled {
            self.send_cursor_rectangle(id, area);
            self.commit_text_input(id);
        }
    }

    /// A new scale moves the cursor area in logical coordinates.
    pub(super) fn rescale_text_input(&self) {
        let input = self.text_input.borrow();
        let (id, enabled, area) = (input.id, input.enabled, input.area);
        drop(input);
        if enabled && let Some(area) = area {
            self.send_cursor_rectangle(id, area);
            self.commit_text_input(id);
        }
    }

    /// The window or its seat goes: the next text input starts over.
    pub(super) fn text_input_teardown(&self) {
        let mut input = self.text_input.borrow_mut();
        let old = std::mem::take(&mut *input);
        input.allowed = old.allowed;
        input.area = old.area;
        drop(input);
        if old.composing {
            self.push(Event::Ime(ImeEvent::End));
        }
        if old.id != 0 {
            self.request(old.id, zwp_text_input_v3::DESTROY, []);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cursor;

    #[test]
    fn preedit_cursors_are_byte_offsets_inside_the_text() {
        assert_eq!(cursor("かな", 3), Some(3));
        assert_eq!(cursor("かな", 6), Some(6));
        assert_eq!(cursor("かな", 1), None, "inside a character");
        assert_eq!(cursor("かな", 7), None);
        assert_eq!(cursor("かな", -1), None, "the input method hides it");
    }
}
