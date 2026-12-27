//! Pure domain logic shared by the Duydaş client and server. No I/O lives here, so everything is
//! unit- and property-testable.

mod account;
mod channel;
mod content;
mod emoji;
pub mod permissions;
mod role;

pub use account::{
    DeviceNameError, LONGEST_PASSWORD, NameError, PasswordError, SHORTEST_PASSWORD,
    check_device_name, check_password, check_user_name,
};
pub use channel::{ChannelNameError, check_channel_name};
pub use content::{ContentError, check_content};
pub use emoji::Emoji;
pub use role::{RoleNameError, check_role_name};
