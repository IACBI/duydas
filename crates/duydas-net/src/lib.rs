//! Duydaş networking, without third-party crates (ADR 0021).
//!
//! [`server`] is the event loop that the server stands on: one thread that serves thousands of
//! connections (ADR 0058). [`http`] is a server's end of an HTTP/1.1 connection, which takes
//! bytes and gives bytes (ADR 0059).

pub mod http;
pub mod server;
