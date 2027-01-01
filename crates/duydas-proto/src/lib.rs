//! Duydaş wire protocol.
//!
//! The schema lives in `proto/duydas/`. `cargo xtask proto-gen` makes the types in [`v1`],
//! [`requests`] and [`device`] from it, and they are committed, so building needs neither the generator nor `protoc` (ADR 0066).

pub mod device;
pub mod requests;
pub mod v1;
mod wire;

#[doc(hidden)]
pub use wire::Value;
pub use wire::{DecodeError, Message, count};

/// Protocol major version spoken by this build. Clients and servers support version skew of
/// one release (N-1); see `docs/architecture.md`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Codes with which the gateway closes a WebSocket, beside those of the standard. After 1001
/// (the server stops) and 1013 (it cannot go on right now) the client connects again, a little
/// later each time. After 1002, 1003, 1007 and 1009 it sent something wrong, and after 1008 it
/// went on sending although it was told to wait. Connecting again does not help by itself then,
/// unless 1002 came because no `Hello` arrived in time.
pub mod close {
    /// The access token ran out, or the session is over. The client refreshes its tokens, and
    /// connects again if it gets new ones.
    pub const UNAUTHORIZED: u16 = 4001;
    /// The same session has connected anew. Once, that may be a connection that the client had
    /// given up, and whose request came late. A client that hears it again soon after runs twice,
    /// and must not connect again by itself: both would close each other for ever.
    pub const REPLACED: u16 = 4002;
}

#[cfg(test)]
mod tests;
