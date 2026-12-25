//! Editable text: what a [text editor](crate::widgets::text_editor) shows, its selection and
//! its undo history.
//!
//! The app owns a [`Content`] for each field and applies the [`Action`]s the editor publishes,
//! in its update, with [`Content::perform`]. Keeping the text, the selection and the history
//! together means none of them can disagree with the others, whatever the app does between
//! two events: it can clear a draft after sending it, keep one per conversation, or refuse an
//! edit.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

use duydas_sys::crypto::wipe;
pub use duydas_text::layout::{Affinity, Position};
use duydas_text::{
    is_grapheme_boundary, is_word, next_grapheme_boundary, next_word_boundary,
    prev_grapheme_boundary, prev_word_boundary,
};

/// The selected part of the text: from where the selection started (the anchor) to where the
/// caret is (the focus). Empty when both are at one offset, which is just a caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Selection {
    /// Where the selection started; it stays put while Shift and an arrow key extend it.
    pub anchor: Position,
    /// Where the caret is.
    pub focus: Position,
}

impl Selection {
    /// From `anchor` to `focus`.
    pub const fn new(anchor: Position, focus: Position) -> Self {
        Self { anchor, focus }
    }

    /// A caret at `position`, selecting nothing.
    pub const fn caret(position: Position) -> Self {
        Self::new(position, position)
    }

    /// The selected bytes, start first.
    pub fn range(&self) -> Range<usize> {
        let (a, b) = (self.anchor.index, self.focus.index);
        a.min(b)..a.max(b)
    }

    /// Whether nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.anchor.index == self.focus.index
    }
}

/// How much a deletion removes when nothing is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    /// One grapheme cluster: what a user sees as one character.
    Grapheme,
    /// To the start of the word before the caret, or of the word after the one it is in,
    /// spaces between included.
    Word,
}

/// A change to a [`Content`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// Moves the caret or changes the selection. Offsets are moved back to the start of their
    /// grapheme cluster and kept within the text.
    Select(Selection),
    /// Selects all the text.
    SelectAll,
    /// Replaces the selection with typed text. Typing one character after another makes one
    /// undo step a word at a time. Line breaks become `\n`, and control characters other than
    /// tabs and line breaks are dropped.
    Insert(String),
    /// Replaces the selection with text pasted, or committed by an input method: one undo step
    /// of its own, however short. Cleaned as [`Insert`](Self::Insert) cleans it.
    Paste(String),
    /// Deletes the selection or, when it is empty, a unit before the caret (Backspace) or after
    /// it (Delete).
    Delete {
        /// After the caret rather than before.
        forward: bool,
        /// How much to delete when nothing is selected.
        unit: Unit,
    },
    /// Deletes the selection or, when it is empty, the text between the caret and this byte
    /// offset, which is moved back to the start of its grapheme cluster and kept within the
    /// text.
    DeleteTo(usize),
    /// Takes back the last edit.
    Undo,
    /// Makes the last edit undone again.
    Redo,
}

/// Edits kept for undo; older ones are forgotten.
const HISTORY: usize = 200;

/// Text with a selection and an undo history.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Content {
    text: String,
    selection: Selection,
    history: History,
    secret: bool,
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut content = f.debug_struct("Content");
        if !self.secret {
            content
                .field("text", &self.text)
                .field("selection", &self.selection)
                .field("history", &self.history);
        }
        content.field("secret", &self.secret).finish()
    }
}

impl Drop for Content {
    fn drop(&mut self) {
        if self.secret {
            forget(std::mem::take(&mut self.text));
        }
    }
}

/// Wipes the text from memory.
fn forget(text: String) {
    wipe(&mut text.into_bytes());
}

impl Content {
    /// Empty content.
    pub fn new() -> Self {
        Self::default()
    }

    /// `text`, cleaned as an [`Action::Insert`] cleans it, with the caret at its end and no
    /// history.
    pub fn with_text(text: &str) -> Self {
        let text = clean(text).into_owned();
        let end = Position::new(text.len());
        Self {
            text,
            selection: Selection::caret(end),
            history: History::default(),
            secret: false,
        }
    }

    /// Empty content for a secret, such as a password. It never goes to the clipboard or to an
    /// input method. Editors show a dot for each character of it, and give screen readers the
    /// dots too, unless the user has it [revealed](crate::widgets::TextEditor::reveal). There is
    /// no undo, as the history would keep what was deleted, and the text is wiped from memory
    /// when it changes and when it goes. What is typed still passes through events and
    /// [`Action`]s, which are not wiped.
    pub fn secret() -> Self {
        let mut content = Self::default();
        content.secret = true;
        content
    }

    /// Whether it is [for a secret](Self::secret).
    pub fn is_secret(&self) -> bool {
        self.secret
    }

    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether there is no text.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The selection.
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The selected text.
    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.range()]
    }

    /// Applies an action. Every action is safe to apply to any content: offsets past the text
    /// or inside a grapheme cluster are corrected, never trusted.
    pub fn perform(&mut self, action: Action) {
        match action {
            Action::Select(selection) => {
                self.selection =
                    Selection::new(self.tidy(selection.anchor), self.tidy(selection.focus));
                self.history.open = false;
            }
            Action::SelectAll => {
                self.selection = Selection::new(Position::new(0), Position::new(self.text.len()));
                self.history.open = false;
            }
            Action::Insert(ref text) | Action::Paste(ref text) => {
                let text = clean(text);
                let range = self.selection.range();
                if text.is_empty() && range.is_empty() {
                    return;
                }
                let typed = matches!(action, Action::Insert(_))
                    && !text.is_empty()
                    && next_grapheme_boundary(&text, 0) == text.len();
                let kind = if typed { Kind::Typing } else { Kind::Other };
                self.replace(range, &text, kind);
            }
            Action::Delete { forward, unit } => {
                let at = self.selection.focus.index;
                self.delete(match (forward, unit) {
                    (false, Unit::Grapheme) => prev_grapheme_boundary(&self.text, at)..at,
                    (true, Unit::Grapheme) => at..next_grapheme_boundary(&self.text, at),
                    (false, Unit::Word) => word_before(&self.text, at)..at,
                    (true, Unit::Word) => at..word_after(&self.text, at),
                });
            }
            Action::DeleteTo(index) => {
                let at = self.selection.focus.index;
                let to = floor_grapheme(&self.text, index);
                self.delete(at.min(to)..at.max(to));
            }
            Action::Undo => {
                if let Some(step) = self.history.undo.pop() {
                    let end = step.at + step.inserted.len();
                    self.text.replace_range(step.at..end, &step.removed);
                    self.selection = step.before;
                    self.history.redo.push(step);
                }
                self.history.open = false;
            }
            Action::Redo => {
                if let Some(step) = self.history.redo.pop() {
                    let end = step.at + step.removed.len();
                    self.text.replace_range(step.at..end, &step.inserted);
                    self.selection = step.after;
                    self.history.undo.push(step);
                }
                self.history.open = false;
            }
        }
    }

    /// Deletes the selection or, when it is empty, `range`.
    fn delete(&mut self, range: Range<usize>) {
        let selected = self.selection.range();
        let (range, kind) = if selected.is_empty() {
            (range, Kind::Deleting)
        } else {
            (selected, Kind::Other)
        };
        if !range.is_empty() {
            self.replace(range, "", kind);
        }
    }

    /// Replaces `range` (at grapheme boundaries) with `text`, leaves the caret after it, and
    /// records the edit.
    fn replace(&mut self, range: Range<usize>, text: &str, kind: Kind) {
        if self.secret {
            // In one of its own length: a string that grows leaves copies behind.
            let (head, tail) = (&self.text[..range.start], &self.text[range.end..]);
            let new = [head, text, tail].concat();
            forget(std::mem::replace(&mut self.text, new));
            let end = ceil_grapheme(&self.text, range.start + text.len());
            self.selection = Selection::caret(Position::new(end));
            return;
        }
        let before = self.selection;
        let removed = self.text[range.clone()].to_owned();
        self.text.replace_range(range.clone(), text);
        // A combining mark after the edit joins the last inserted character's cluster: the caret
        // goes past it, never between them.
        let end = ceil_grapheme(&self.text, range.start + text.len());
        self.selection = Selection::caret(Position::new(end));
        self.history.record(Step {
            at: range.start,
            removed,
            inserted: text.to_owned(),
            before,
            after: self.selection,
            kind,
        });
    }

    /// `position` within the text, at the start of its grapheme cluster.
    fn tidy(&self, position: Position) -> Position {
        Position {
            index: floor_grapheme(&self.text, position.index),
            affinity: position.affinity,
        }
    }
}

/// What an edit was, for grouping edits into undo steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// One grapheme typed.
    Typing,
    /// One unit deleted with nothing selected.
    Deleting,
    /// Anything else: a paste, a commit, a deleted selection, several characters at once.
    Other,
}

/// One undo step: `removed` at `at` was replaced by `inserted`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
    kind: Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The last step may grow: nothing but typing or deleting next to it happened since.
    open: bool,
}

impl History {
    /// Records an edit, merging it into the last step when it continues it: typing goes on
    /// where it stopped (a word at a time: a space after a word starts a new step), or
    /// Backspace or Delete go on from where the last one left the caret.
    fn record(&mut self, step: Step) {
        self.redo.clear();
        let open = std::mem::replace(&mut self.open, step.kind != Kind::Other);
        if open
            && let Some(last) = self.undo.last_mut()
            && last.kind == step.kind
            && last.after == step.before
        {
            match step.kind {
                Kind::Typing
                    if step.removed.is_empty()
                        && step.at == last.at + last.inserted.len()
                        && !starts_word_gap(&last.inserted, &step.inserted) =>
                {
                    last.inserted.push_str(&step.inserted);
                    last.after = step.after;
                    return;
                }
                // Backspace: the new deletion ends where the last one started.
                Kind::Deleting if step.at + step.removed.len() == last.at => {
                    last.removed.insert_str(0, &step.removed);
                    last.at = step.at;
                    last.after = step.after;
                    return;
                }
                // Delete: the new deletion starts where the last one did.
                Kind::Deleting if step.at == last.at => {
                    last.removed.push_str(&step.removed);
                    last.after = step.after;
                    return;
                }
                _ => {}
            }
        }
        self.undo.push(step);
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
    }
}

/// Whether typing `next` after `typed` starts the gap after a word.
fn starts_word_gap(typed: &str, next: &str) -> bool {
    let space = |c: char| c.is_whitespace();
    next.chars().all(space) && typed.chars().next_back().is_some_and(|c| !space(c))
}

/// `text` as content holds it: CR LF and CR become LF, and control characters other than tab
/// and LF go.
pub(crate) fn clean(text: &str) -> Cow<'_, str> {
    let keep = |c: char| !c.is_control() || c == '\t' || c == '\n';
    if text.chars().all(keep) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            c if keep(c) => out.push(c),
            _ => {}
        }
    }
    Cow::Owned(out)
}

/// What is shown for each grapheme cluster of a secret.
const DOT: &str = "\u{2022}";

/// What is shown for a secret.
pub(crate) fn mask(text: &str) -> String {
    DOT.repeat(masked(text, text.len()) / DOT.len())
}

/// Where `index` in a secret is in what is shown for it.
pub(crate) fn masked(text: &str, index: usize) -> usize {
    let (mut at, mut dots) = (0, 0);
    while at < index.min(text.len()) {
        at = next_grapheme_boundary(text, at);
        dots += 1;
    }
    dots * DOT.len()
}

/// Where in a secret `index` in what is shown for it is.
pub(crate) fn unmasked(text: &str, index: usize) -> usize {
    (0..index / DOT.len()).fold(0, |at, _| next_grapheme_boundary(text, at))
}

/// `index` within `text`, moved back to the start of its grapheme cluster.
pub(crate) fn floor_grapheme(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    if is_grapheme_boundary(text, index) {
        index
    } else {
        prev_grapheme_boundary(text, index)
    }
}

/// `index` within `text`, moved on to the end of its grapheme cluster.
pub(crate) fn ceil_grapheme(text: &str, index: usize) -> usize {
    let floor = floor_grapheme(text, index);
    if floor == index.min(text.len()) {
        floor
    } else {
        next_grapheme_boundary(text, floor)
    }
}

/// Whether the text is only whitespace (line breaks included).
fn blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// Where Ctrl+Left goes from `index`: the start of the word before it, past the spaces between.
pub(crate) fn word_before(text: &str, index: usize) -> usize {
    let mut at = floor_grapheme(text, index);
    while at > 0 {
        let start = prev_word_boundary(text, at);
        let gap = blank(&text[start..at]);
        at = start;
        if !gap {
            break;
        }
    }
    floor_grapheme(text, at)
}

/// Where Ctrl+Right goes from `index`: the start of the word after the one it is in, past the
/// spaces between.
pub(crate) fn word_after(text: &str, index: usize) -> usize {
    let mut at = next_word_boundary(text, floor_grapheme(text, index));
    while at < text.len() {
        let end = next_word_boundary(text, at);
        if !blank(&text[at..end]) {
            break;
        }
        at = end;
    }
    ceil_grapheme(text, at)
}

/// Where Option+Left goes from `index` on macOS: the start of the word before it, past whatever
/// between is no word.
pub(crate) fn word_start_before(text: &str, index: usize) -> usize {
    let mut at = floor_grapheme(text, index);
    while at > 0 {
        let start = prev_word_boundary(text, at);
        let word = is_word(&text[start..at]);
        at = start;
        if word {
            break;
        }
    }
    floor_grapheme(text, at)
}

/// Where Option+Right goes from `index` on macOS: the end of the word after it, past whatever
/// between is no word.
pub(crate) fn word_end_after(text: &str, index: usize) -> usize {
    let mut at = floor_grapheme(text, index);
    while at < text.len() {
        let end = next_word_boundary(text, at);
        let word = is_word(&text[at..end]);
        at = end;
        if word {
            break;
        }
    }
    ceil_grapheme(text, at)
}

/// The word segment at `index`, for a double click: the segment after it, unless that is not
/// a word and the one before it is, so a click past a word's last letter selects the word.
pub(crate) fn word_at(text: &str, index: usize) -> Range<usize> {
    let index = floor_grapheme(text, index);
    let after = segment_at(text, index);
    if index > 0 && !is_word(&text[after.clone()]) {
        let before = segment_at(text, prev_grapheme_boundary(text, index));
        if is_word(&text[before.clone()]) {
            return before;
        }
    }
    after
}

/// The word segment (a word, a run of spaces, a symbol) that holds the grapheme at `index`.
pub(crate) fn segment_at(text: &str, index: usize) -> Range<usize> {
    let at = floor_grapheme(text, index);
    let end = next_word_boundary(text, at);
    let start = prev_word_boundary(text, end);
    floor_grapheme(text, start.min(at))..ceil_grapheme(text, end)
}

/// The paragraph at `index`, for a triple click: from the paragraph break (a line feed or
/// U+2029) before it to the one after it, neither included.
pub(crate) fn paragraph_at(text: &str, index: usize) -> Range<usize> {
    const BREAKS: [char; 2] = ['\n', '\u{2029}'];
    let index = floor_grapheme(text, index);
    let start = text[..index]
        .char_indices()
        .rfind(|&(_, c)| BREAKS.contains(&c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[index..].find(BREAKS).map_or(text.len(), |i| index + i);
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(text: &str, anchor: usize, focus: usize) -> Content {
        let mut content = Content::with_text(text);
        content.perform(Action::Select(Selection::new(
            Position::new(anchor),
            Position::new(focus),
        )));
        content
    }

    fn typed(content: &mut Content, text: &str) {
        for c in text.chars() {
            content.perform(Action::Insert(c.to_string()));
        }
    }

    fn backspace(content: &mut Content, unit: Unit) {
        content.perform(Action::Delete {
            forward: false,
            unit,
        });
    }

    #[test]
    fn inserting_replaces_the_selection_and_leaves_the_caret_after() {
        let mut c = content("merhaba dünya", 8, 14);
        c.perform(Action::Insert("evren".into()));
        assert_eq!(c.text(), "merhaba evren");
        assert_eq!(c.selection(), Selection::caret(Position::new(13)));
        // Backwards selections are the same range.
        let mut c = content("abcdef", 4, 1);
        assert_eq!(c.selected_text(), "bcd");
        c.perform(Action::Insert(String::new()));
        assert_eq!(c.text(), "aef");
    }

    #[test]
    fn the_caret_never_lands_inside_a_grapheme_after_an_edit() {
        // "a" typed before a combining accent joins its cluster: the caret goes past both, and
        // Backspace takes the whole cluster.
        let mut c = content("\u{301}x", 0, 0);
        c.perform(Action::Insert("a".into()));
        assert_eq!(c.text(), "a\u{301}x");
        assert_eq!(c.selection(), Selection::caret(Position::new(3)));
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "x");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "a\u{301}x");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "\u{301}x");
    }

    #[test]
    fn a_paste_is_a_step_of_its_own_however_short() {
        let mut c = Content::new();
        c.perform(Action::Insert("a".into()));
        c.perform(Action::Paste("b".into()));
        c.perform(Action::Insert("c".into()));
        c.perform(Action::Paste("d\r\n".into()));
        assert_eq!(c.text(), "abcd\n");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "abc");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "ab");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "a");
    }

    #[test]
    fn a_paragraph_ends_at_a_line_feed_or_a_paragraph_separator() {
        let text = "one\u{2029}two\nsix";
        assert_eq!(paragraph_at(text, 1), 0..3);
        assert_eq!(paragraph_at(text, 7), 6..9);
        assert_eq!(paragraph_at(text, 11), 10..13);
    }

    #[test]
    fn inserted_text_is_cleaned() {
        let mut c = Content::new();
        c.perform(Action::Insert("a\r\nb\rc\nd\te\u{0}f\u{1b}".into()));
        assert_eq!(c.text(), "a\nb\nc\nd\tef");
        assert_eq!(Content::with_text("x\r\ny").text(), "x\ny");
        // Nothing left to insert and nothing selected: no edit, no undo step.
        c.perform(Action::Insert("\u{7}".into()));
        c.perform(Action::Undo);
        assert_eq!(c.text(), "");
    }

    #[test]
    fn deleting_takes_whole_graphemes() {
        // A family emoji is one grapheme of five characters; "e" with a combining acute is one
        // of two.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let text = format!("e\u{301}{family}x");
        let mut c = Content::with_text(&text);
        c.perform(Action::Select(Selection::caret(Position::new(
            text.len() - 1,
        ))));
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "e\u{301}x");
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "x");
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "x", "nothing before the caret");
        c.perform(Action::Delete {
            forward: true,
            unit: Unit::Grapheme,
        });
        assert_eq!(c.text(), "");
    }

    #[test]
    fn word_deletion_and_movement_skip_the_spaces_between() {
        let text = "Kaç kişi?  geldi";
        let end = text.len();
        // "Kaç" is 4 bytes and "kişi" 5: "?" sits at 10, "geldi" starts at 13.
        assert_eq!(word_before(text, end), 13);
        assert_eq!(
            word_before(text, 13),
            10,
            "past the spaces, onto the question mark"
        );
        assert_eq!(word_before(text, 10), 5);
        assert_eq!(word_before(text, 5), 0);
        assert_eq!(word_after(text, 0), 5);
        assert_eq!(word_after(text, 5), 10);
        assert_eq!(word_after(text, 10), 13);
        assert_eq!(word_after(text, 13), end);
        let mut c = Content::with_text(text);
        backspace(&mut c, Unit::Word);
        assert_eq!(c.text(), "Kaç kişi?  ");
        c.perform(Action::Select(Selection::caret(Position::new(0))));
        c.perform(Action::Delete {
            forward: true,
            unit: Unit::Word,
        });
        assert_eq!(c.text(), "kişi?  ");
    }

    #[test]
    fn words_on_macos_end_at_their_last_letter() {
        let text = "Kaç kişi?  geldi!";
        let end = text.len();
        assert_eq!(word_end_after(text, 0), 4);
        assert_eq!(word_end_after(text, 2), 4, "from inside it");
        assert_eq!(word_end_after(text, 4), 10);
        assert_eq!(word_end_after(text, 10), end - 1, "past the question mark");
        assert_eq!(word_end_after(text, end - 1), end, "no word after it");
        assert_eq!(word_end_after(text, end), end);
        assert_eq!(word_start_before(text, end), 13);
        assert_eq!(word_start_before(text, 13), 5, "past the question mark");
        assert_eq!(word_start_before(text, 7), 5, "from inside it");
        assert_eq!(word_start_before(text, 5), 0);
        assert_eq!(word_start_before(text, 0), 0);
        assert_eq!(word_start_before("...", 3), 0, "no word before it");
    }

    #[test]
    fn deleting_to_an_offset_goes_either_way() {
        let mut c = content("one two three", 7, 7);
        c.perform(Action::DeleteTo(4));
        assert_eq!(c.text(), "one  three");
        c.perform(Action::DeleteTo(usize::MAX));
        assert_eq!(c.text(), "one ");
        c.perform(Action::DeleteTo(4));
        assert_eq!(c.text(), "one ", "nothing between");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "one two three", "one step");
        assert_eq!(c.selection(), Selection::caret(Position::new(7)));
        // A selection goes instead, and offsets inside a grapheme move to its start.
        let mut c = content("abc", 0, 1);
        c.perform(Action::DeleteTo(3));
        assert_eq!(c.text(), "bc");
        let mut c = content("xe\u{301}y", 4, 4);
        c.perform(Action::DeleteTo(2));
        assert_eq!(c.text(), "xy");
    }

    #[test]
    fn a_click_past_a_word_selects_the_word() {
        let text = "bir iki  üç";
        assert_eq!(word_at(text, 0), 0..3);
        assert_eq!(word_at(text, 3), 0..3, "just after the word");
        assert_eq!(word_at(text, 4), 4..7);
        assert_eq!(word_at(text, 8), 7..9, "between spaces, the spaces");
        assert_eq!(word_at(text, text.len()), 9..text.len());
        assert_eq!(paragraph_at("ab\ncd\nef", 4), 3..5);
        assert_eq!(paragraph_at("ab\ncd", 2), 0..2);
        assert_eq!(paragraph_at("ab\n", 3), 3..3);
    }

    #[test]
    fn selections_are_kept_inside_the_text_at_grapheme_boundaries() {
        let mut c = Content::with_text("a\u{1f44d}b");
        c.perform(Action::Select(Selection::new(
            Position::new(3),
            Position::upstream(99),
        )));
        assert_eq!(c.selection().anchor, Position::new(1), "inside the emoji");
        assert_eq!(c.selection().focus, Position::upstream(6));
        c.perform(Action::SelectAll);
        assert_eq!(c.selected_text(), "a\u{1f44d}b");
    }

    #[test]
    fn typing_undoes_a_word_at_a_time() {
        let mut c = Content::new();
        typed(&mut c, "merhaba güzel dünya");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "merhaba güzel");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "merhaba");
        c.perform(Action::Redo);
        assert_eq!(c.text(), "merhaba güzel");
        assert_eq!(c.selection(), Selection::caret(Position::new(14)));
        c.perform(Action::Undo);
        c.perform(Action::Undo);
        assert_eq!(c.text(), "");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "", "nothing more to undo");
    }

    #[test]
    fn moving_the_caret_ends_a_typing_step() {
        let mut c = Content::new();
        typed(&mut c, "ab");
        c.perform(Action::Select(Selection::caret(Position::new(1))));
        c.perform(Action::Select(Selection::caret(Position::new(2))));
        typed(&mut c, "cd");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "ab");
        assert_eq!(c.selection(), Selection::caret(Position::new(2)));
    }

    #[test]
    fn typing_over_a_selection_is_one_step_and_restores_it() {
        let mut c = content("eski metin", 0, 4);
        typed(&mut c, "yeni");
        assert_eq!(c.text(), "yeni metin");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "eski metin");
        assert_eq!(
            c.selection(),
            Selection::new(Position::new(0), Position::new(4))
        );
    }

    #[test]
    fn backspace_and_delete_runs_undo_at_once() {
        let mut c = content("abcdef", 3, 3);
        backspace(&mut c, Unit::Grapheme);
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "adef");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "abcdef");
        assert_eq!(c.selection(), Selection::caret(Position::new(3)));
        let forward = Action::Delete {
            forward: true,
            unit: Unit::Grapheme,
        };
        c.perform(forward.clone());
        c.perform(forward);
        assert_eq!(c.text(), "abcf");
        c.perform(Action::Undo);
        assert_eq!(c.text(), "abcdef");
    }

    #[test]
    fn a_new_edit_drops_what_was_undone() {
        let mut c = Content::new();
        c.perform(Action::Insert("bir".into()));
        c.perform(Action::Insert(" iki".into()));
        c.perform(Action::Undo);
        c.perform(Action::Insert("!".into()));
        c.perform(Action::Redo);
        assert_eq!(c.text(), "bir!");
    }

    #[test]
    fn a_secret_has_no_history_and_does_not_show_itself() {
        let mut c = Content::secret();
        typed(&mut c, "gizli söz");
        backspace(&mut c, Unit::Grapheme);
        assert_eq!(c.text(), "gizli sö");
        assert_eq!(c.selection(), Selection::caret(Position::new(9)));
        assert_eq!(c.history, History::default());
        c.perform(Action::Undo);
        c.perform(Action::Redo);
        assert_eq!(c.text(), "gizli sö");
        assert_eq!(format!("{c:?}"), "Content { secret: true }");
        assert!(format!("{:?}", Content::with_text("açık")).contains("açık"));
        assert!(c.clone().is_secret());
    }

    #[test]
    fn a_secret_shows_a_dot_for_each_character() {
        // Two characters of several bytes, one of them of several code points.
        let text = "aé👨\u{200d}👩\u{200d}👧b";
        assert_eq!(mask(text), "••••");
        let ends = [0, 1, 3, text.len() - 1, text.len()];
        for (dots, end) in ends.into_iter().enumerate() {
            assert_eq!(masked(text, end), dots * 3);
            assert_eq!(unmasked(text, dots * 3), end);
        }
        assert_eq!(unmasked(text, 100), text.len());
        assert_eq!(masked("", 0), 0);
    }

    #[test]
    fn history_is_bounded() {
        let mut c = Content::new();
        for _ in 0..HISTORY + 50 {
            c.perform(Action::Insert("ab".into()));
        }
        for _ in 0..HISTORY + 50 {
            c.perform(Action::Undo);
        }
        assert_eq!(c.text().len(), 2 * 50, "the oldest edits are forgotten");
    }
}
