//! The events widgets see.

use duydas_sys::access::Action;
pub use duydas_sys::window::{ImeEvent, Key, KeyEvent, Modifiers, PointerButton};

use crate::geometry::Point;

/// An input event, in logical pixels.
///
/// Pointer positions are in window coordinates; inside a scrollable,
/// [`EventCx::pointer`](crate::EventCx::pointer) gives the position in the content's
/// coordinates, which is what a widget compares with its bounds.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The pointer moved. Reaches the widget that captured the pointer; other widgets learn
    /// about hover through [`DrawCx::is_hovered`](crate::DrawCx::is_hovered).
    PointerMoved {
        /// Where the pointer is.
        position: Point,
    },
    /// A button went down over the widget.
    PointerPressed {
        /// Which button.
        button: PointerButton,
        /// Where the pointer is.
        position: Point,
    },
    /// A button went up. Reaches the widget that captured the pointer, wherever the pointer is.
    PointerReleased {
        /// Which button.
        button: PointerButton,
        /// Where the pointer is.
        position: Point,
    },
    /// The widget lost the pointer it had captured without a release: another window took it,
    /// the window lost focus, or the system cancelled the drag. Not a click.
    PointerCancelled,
    /// The wheel turned over the widget. Scrollables take what they can of
    /// [`EventCx::wheel`](crate::EventCx::wheel) and leave the rest to the scrollables around
    /// them.
    Wheel {
        /// Where the pointer is.
        position: Point,
    },
    /// A key went down or up while the widget had focus. Keys the input method consumed never
    /// arrive.
    Key(KeyEvent),
    /// A key went down or up while the widget is the root of the open pop-up: it comes before
    /// the focused widget sees the key as [`Key`](Self::Key), and only if the pop-up ignores it
    /// does the focused widget get it. A menu moves its highlight with it; widgets that act
    /// on keys only with focus ignore it.
    PopupKey(KeyEvent),
    /// Text typed while the widget had focus.
    Char(char),
    /// Input method activity for the widget that owns the composition: the one that had focus
    /// when it started, until it ends, even if focus has moved since.
    Ime(ImeEvent),
    /// The clipboard's text, for the focused widget that asked for it with
    /// [`EventCx::request_paste`](crate::EventCx::request_paste). Empty when the clipboard holds
    /// no text.
    Paste(String),
    /// The clipboard now holds this text, which the widget cut with
    /// [`EventCx::cut`](crate::EventCx::cut): the widget removes it now, and only now, so a
    /// clipboard another program keeps locked loses no text.
    Cut(String),
    /// The view is drawn as this widget laid it out, which it asked to hear of with
    /// [`LayoutCx::tell_when_drawn`](crate::LayoutCx::tell_when_drawn).
    Drawn,
    /// Assistive technology asks the widget for something. If no widget takes it, asking for
    /// focus gives it to a focusable widget, and asking to be revealed scrolls it into view.
    Access(Action),
}

/// Whether a widget handled an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not handled: the event goes on to other widgets.
    Ignored,
    /// Handled: no other widget sees it.
    Captured,
}

impl Status {
    /// Whether the event was handled.
    pub fn is_captured(self) -> bool {
        self == Self::Captured
    }
}
