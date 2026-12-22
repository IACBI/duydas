//! Duydaş networking, without third-party crates (ADR 0021).
//!
//! [`server`] is the event loop that the server stands on: one thread that serves thousands of
//! connections (ADR 0058). [`http`] is either end of an HTTP/1.1 connection, which takes bytes and
//! gives bytes (ADR 0059, ADR 0063). [`websocket`] takes over from it, for what goes both ways
//! (ADR 0060, ADR 0063). [`tls`] goes under both (ADR 0061).

pub mod base64;
pub mod http;
pub mod server;
pub mod tls;
pub mod websocket;
