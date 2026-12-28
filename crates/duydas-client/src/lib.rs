//! Headless client SDK.
//!
//! - [`address`], [`server`] and [`session`]: a server is found, asked, and kept signed in to
//!   (ADR 0073). The calls wait for the network, so they belong on a thread of their own, and
//!   [`Interrupt`] ends the wait from any other.
//! - A session also runs the server: channels, invites and roles, as far as the user may (ADRs 0087
//!   and 0088).
//! - [`gateway`] stays connected to a server and tells what happens there (ADR 0075).
//! - [`outbox`] has what is still to be sent, and sends it until it is written (ADR 0076).
//! - [`attached`] uploads the files that go with a message, and [`download`] saves those of others
//!   (ADR 0107).
//! - [`cache`] has the last messages after a start too, also without the network (ADR 0077).
//! - [`keychain`] keeps the session in the system's store for secrets (ADR 0074).
//! - [`calls`] gets the user into a call and back into it (ADR 0116), and [`voice`] runs it: the
//!   devices, the sockets and the thread between them (ADR 0056).
//!
//! The SDK does not know the user interface, so it is testable without a window.

pub mod address;
pub mod attached;
mod authenticator;
pub mod cache;
pub mod calls;
pub mod download;
pub mod gateway;
pub mod keychain;
mod manage;
pub mod outbox;
pub mod secret;
pub mod server;
pub mod session;
#[cfg(test)]
mod stand_in;
pub mod voice;
mod wire;

pub use wire::{ConnectError, Interrupt};

// The tests share the examples' stand-in SFU, which names this crate from outside.
#[cfg(test)]
extern crate self as duydas_client;
