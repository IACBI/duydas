//! Duydaş wire protocol.
//!
//! The schema lives in `proto/duydas/v1/`. `cargo xtask proto-gen` makes the types in [`v1`] from
//! it, and they are committed, so building needs neither the generator nor `protoc` (ADR 0066).

pub mod v1;
mod wire;

#[doc(hidden)]
pub use wire::Value;
pub use wire::{DecodeError, Message};

/// Protocol major version spoken by this build. Clients and servers support version skew of
/// one release (N-1); see `docs/architecture.md`.
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests;
