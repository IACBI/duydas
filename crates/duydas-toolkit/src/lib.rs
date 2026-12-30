//! Duydaş's in-house widget toolkit (ADR 0031): Elm-style apps, layout, widgets, event
//! routing and the update loop, on the in-house window layer, renderer and text stack.
//!
//! An [`App`] has an update and a view. The view is a tree of [`Element`]s built again for
//! each event and frame; what must outlive it (scroll offsets, presses) lives in state the
//! toolkit keeps by widget [`Id`]. Layout is in logical pixels, drawing snaps to physical ones.
//! [`run`] opens a window; [`UserInterface`] runs the same logic without one.

mod access;
mod alarm;
mod app;
mod drawing;
pub mod editor;
mod emoji;
mod event;
mod fade;
mod fonts;
mod geometry;
mod glide;
mod heights;
mod id;
mod keymap;
mod layout;
mod store;
mod text;
mod theme;
mod touch;
mod ui;
mod widget;
pub mod widgets;

#[cfg(test)]
mod tests;

pub use access::AccessCx;
pub use app::{App, AppCx, Error, Sender, Settings, run};
pub use drawing::{Drawing, Part, Sketch, places};
pub use duydas_render::{Color, Image, MAX_DIMENSION};
pub use duydas_sys::access::{
    Action as AccessAction, Node as AccessNode, NodeId as AccessId, Role, Tree as AccessTree,
};
pub use duydas_sys::window::{ColorScheme, Notice};
pub use duydas_text::layout::{Align, LineHeight};
pub use duydas_text::next_grapheme_boundary;
pub use event::{Event, ImeEvent, Key, KeyEvent, Modifiers, PointerButton, Status};
pub use fonts::{Fonts, FontsError};
pub use geometry::{Padding, Point, Rect, Size};
pub use id::Id;
pub use keymap::Keymap;
pub use layout::{Alignment, Interest, Length, Limits, Node, Sizing};
pub use text::{Paragraph, TextStats, TextStyle, Weight};
pub use theme::{Theme, contrast_ratio, mix};
pub use ui::{UiStats, UserInterface};
pub use widget::{DrawCx, Element, EventCx, LayoutCx, OverlayCx, Stamp, Widget};
