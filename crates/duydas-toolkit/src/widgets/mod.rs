//! The built-in widgets.

use crate::fade::Fade;
use crate::geometry::Rect;
use crate::layout::Node;
use crate::theme::mix;
use crate::widget::DrawCx;

mod button;
mod checkbox;
mod container;
mod flex;
mod icon;
mod pick_list;
mod picture;
mod rule;
mod scrollable;
mod space;
mod squares;
mod text;
mod text_editor;
mod virtual_list;
mod wrap;

pub use button::{Button, ButtonStyle, button};
pub use checkbox::{Checkbox, checkbox};
pub use container::{Container, ContainerStyle, container};
pub use flex::{Flex, column, row};
pub use icon::{Icon, icon};
pub use pick_list::{PickList, pick_list};
pub use picture::{Picture, picture};
pub use rule::{Rule, horizontal_rule, vertical_rule};
pub use scrollable::{Scrollable, scrollable};
pub use space::{Space, horizontal_space};
pub use squares::{Squares, squares};
pub use text::{Text, text};
pub use text_editor::{TextEditor, text_editor, text_input};
pub use virtual_list::{Jump, VirtualList, virtual_list};
pub use wrap::{Wrap, wrap};

/// The width of a scroll bar's thumb, and while someone turns to it.
const THUMB: f32 = 4.0;
const WIDE_THUMB: f32 = 7.0;

/// Where the thumb of a scroll bar is in a track this long, and its length, which is at least `least`.
/// The view shows `viewport` of `content`, which is longer, from `offset` on.
fn place_thumb(track: f32, least: f32, viewport: f64, content: f64, offset: f64) -> (f32, f32) {
    // A short track keeps room for the thumb to move.
    let length = ((viewport * viewport / content) as f32)
        .max(least.min(track / 2.0))
        .min(track);
    let most = (content - viewport).max(0.0);
    let along = if most > 0.0 {
        (offset / most).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    (along * (track - length), length)
}

/// Draws the thumb of a scroll bar, in the middle of `room`. It is thin until someone turns to it.
fn draw_thumb(cx: &mut DrawCx<'_>, node: &Node, room: Rect, hover: Option<&Fade>) {
    let is_held = cx.is_captured(node);
    let is_used = is_held || cx.is_hovered(node);
    let much = match hover {
        Some(hover) => hover.amount(cx, is_used, is_held),
        None => f32::from(u8::from(is_used)),
    };
    let width = THUMB + (WIDE_THUMB - THUMB) * much;
    let thumb = Rect {
        x: room.x + (room.width - width) / 2.0,
        width,
        ..room
    };
    let theme = *cx.theme();
    let color = mix(theme.scrollbar, theme.text, 0.3 * much);
    cx.fill_rounded(thumb, width / 2.0, color);
}
