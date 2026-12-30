//! The built-in widgets.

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
pub use space::{Space, horizontal_space, vertical_space};
pub use squares::{Squares, squares};
pub use text::{Text, text};
pub use text_editor::{TextEditor, text_editor, text_input};
pub use virtual_list::{Jump, VirtualList, virtual_list};
pub use wrap::{Wrap, wrap};
