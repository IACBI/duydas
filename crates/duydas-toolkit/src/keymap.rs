//! What the keys of text editors do, by the system's conventions.

use crate::event::{Key, KeyEvent};

/// Whose conventions the keys of text editors follow. The default is this system's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Keymap {
    /// Windows and Linux: shortcuts and words go with Control.
    Pc,
    /// macOS: shortcuts and lines go with Command, words with Option.
    Mac,
}

impl Default for Keymap {
    fn default() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Pc
        }
    }
}

/// What a key press asks an editor to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    /// Submits or starts a new line; always a new line when `newline` is set.
    Enter {
        newline: bool,
    },
    /// Deletes the selection or, when nothing is selected, as far as `extent`.
    Delete {
        forward: bool,
        extent: Extent,
    },
    /// Moves the caret, and the selection's end with it when `extend` is set.
    Move {
        motion: Motion,
        extend: bool,
    },
    /// Scrolls, leaving the caret where it is.
    Scroll(Scroll),
}

/// How far a deletion goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Extent {
    Grapheme,
    Word,
    /// To the end of the line on screen.
    Line,
    Paragraph,
}

/// Where the caret goes. Left and right are on screen, backward and forward in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    Left,
    Right,
    Backward,
    Forward,
    WordLeft,
    WordRight,
    LineLeft,
    LineRight,
    LineStart,
    LineEnd,
    ParagraphStart,
    ParagraphEnd,
    /// The paragraph's start or, from there, the start of the one before.
    ParagraphBackward,
    /// The paragraph's end or, from there, the end of the one after.
    ParagraphForward,
    Up,
    Down,
    PageUp,
    PageDown,
    TextStart,
    TextEnd,
}

impl Motion {
    /// Whether the caret keeps its column.
    pub(crate) fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down | Self::PageUp | Self::PageDown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scroll {
    Start,
    End,
    PageUp,
    PageDown,
}

impl Keymap {
    /// What a key press does; none if it is nothing to an editor.
    pub(crate) fn command(self, key: &KeyEvent) -> Option<Command> {
        match self {
            Self::Pc => pc(key),
            Self::Mac => mac(key),
        }
    }
}

fn pc(key: &KeyEvent) -> Option<Command> {
    let m = key.modifiers;
    if m.logo || (m.alt && !m.control) {
        return None;
    }
    // AltGr reports Control and Alt together: it types, it is not a shortcut.
    let ctrl = m.control && !m.alt;
    let shift_alone = m.shift && !m.control;
    let go = |motion| Command::Move {
        motion,
        extend: m.shift,
    };
    let delete = |forward| Command::Delete {
        forward,
        extent: if ctrl { Extent::Word } else { Extent::Grapheme },
    };
    Some(match key.key {
        Key::Character('a') if ctrl => Command::SelectAll,
        Key::Character('c') if ctrl => Command::Copy,
        Key::Insert if ctrl && !m.shift => Command::Copy,
        Key::Character('x') if ctrl => Command::Cut,
        Key::Delete if shift_alone => Command::Cut,
        Key::Character('v') if ctrl => Command::Paste,
        Key::Insert if shift_alone => Command::Paste,
        Key::Character('z') if ctrl && m.shift => Command::Redo,
        Key::Character('z') if ctrl => Command::Undo,
        Key::Character('y') if ctrl => Command::Redo,
        Key::Enter if !ctrl => Command::Enter { newline: m.shift },
        Key::Backspace => delete(false),
        Key::Delete => delete(true),
        Key::ArrowLeft if ctrl => go(Motion::WordLeft),
        Key::ArrowRight if ctrl => go(Motion::WordRight),
        Key::ArrowLeft => go(Motion::Left),
        Key::ArrowRight => go(Motion::Right),
        Key::ArrowUp => go(Motion::Up),
        Key::ArrowDown => go(Motion::Down),
        Key::PageUp => go(Motion::PageUp),
        Key::PageDown => go(Motion::PageDown),
        Key::Home if ctrl => go(Motion::TextStart),
        Key::End if ctrl => go(Motion::TextEnd),
        Key::Home => go(Motion::LineStart),
        Key::End => go(Motion::LineEnd),
        _ => return None,
    })
}

/// The shortcuts of macOS's Edit menu and of its standard key bindings.
fn mac(key: &KeyEvent) -> Option<Command> {
    let m = key.modifiers;
    let go = |motion| Command::Move {
        motion,
        extend: m.shift,
    };
    let delete = |forward, extent| Command::Delete { forward, extent };
    Some(match (m.logo, m.alt, m.control) {
        (false, false, false) => match key.key {
            Key::Enter => Command::Enter { newline: m.shift },
            Key::Backspace => delete(false, Extent::Grapheme),
            Key::Delete => delete(true, Extent::Grapheme),
            Key::ArrowLeft => go(Motion::Left),
            Key::ArrowRight => go(Motion::Right),
            Key::ArrowUp => go(Motion::Up),
            Key::ArrowDown => go(Motion::Down),
            Key::PageUp if m.shift => go(Motion::PageUp),
            Key::PageDown if m.shift => go(Motion::PageDown),
            Key::Home if m.shift => go(Motion::TextStart),
            Key::End if m.shift => go(Motion::TextEnd),
            Key::PageUp => Command::Scroll(Scroll::PageUp),
            Key::PageDown => Command::Scroll(Scroll::PageDown),
            Key::Home => Command::Scroll(Scroll::Start),
            Key::End => Command::Scroll(Scroll::End),
            _ => return None,
        },
        // Command
        (true, false, false) => match key.key {
            Key::Character('a') if !m.shift => Command::SelectAll,
            Key::Character('c') if !m.shift => Command::Copy,
            Key::Character('x') if !m.shift => Command::Cut,
            Key::Character('v') => Command::Paste,
            Key::Character('z') if m.shift => Command::Redo,
            Key::Character('z') => Command::Undo,
            Key::Backspace => delete(false, Extent::Line),
            Key::Delete => delete(true, Extent::Line),
            Key::ArrowLeft => go(Motion::LineLeft),
            Key::ArrowRight => go(Motion::LineRight),
            Key::ArrowUp => go(Motion::TextStart),
            Key::ArrowDown => go(Motion::TextEnd),
            _ => return None,
        },
        // Paste and Match Style: all pasting is plain here.
        (true, true, false) if m.shift && key.key == Key::Character('v') => Command::Paste,
        // Option
        (false, true, false) => match key.key {
            Key::Enter => Command::Enter { newline: true },
            Key::Backspace => delete(false, Extent::Word),
            Key::Delete => delete(true, Extent::Word),
            Key::ArrowLeft => go(Motion::WordLeft),
            Key::ArrowRight => go(Motion::WordRight),
            Key::ArrowUp => go(Motion::ParagraphBackward),
            Key::ArrowDown => go(Motion::ParagraphForward),
            Key::PageUp => go(Motion::PageUp),
            Key::PageDown => go(Motion::PageDown),
            _ => return None,
        },
        // Control, which has Emacs's keys.
        (false, false, true) => match key.key {
            Key::Character('a') => go(Motion::ParagraphStart),
            Key::Character('e') => go(Motion::ParagraphEnd),
            Key::Character('b') => go(Motion::Backward),
            Key::Character('f') => go(Motion::Forward),
            Key::Character('p') => go(Motion::Up),
            Key::Character('n') => go(Motion::Down),
            Key::Character('v') => go(Motion::PageDown),
            Key::Backspace => delete(false, Extent::Grapheme),
            Key::Character('h') if !m.shift => delete(false, Extent::Grapheme),
            Key::Character('d') if !m.shift => delete(true, Extent::Grapheme),
            Key::Character('k') if !m.shift => delete(true, Extent::Paragraph),
            _ => return None,
        },
        _ => return None,
    })
}
