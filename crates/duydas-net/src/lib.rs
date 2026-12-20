//! Duydaş networking, without third-party crates (ADR 0021).
//!
//! [`server`] is the event loop that the server stands on: one thread that serves thousands of
//! connections (ADR 0058).

pub mod server;
