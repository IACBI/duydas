//! Pure domain logic shared by the Duydaş client and server. No I/O lives here, so everything is
//! unit- and property-testable.

mod content;
pub mod permissions;

pub use content::{ContentError, check_content};
