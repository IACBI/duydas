//! Headless client SDK.
//!
//! [`voice`] runs a call: the devices, the sockets and the thread between them (ADR 0056).
//!
//! Phase 1 adds the gateway connection state machine, the durable outbox, REST calls and the
//! local SQLite cache. The SDK talks to the UI only through bounded channels, so it is testable
//! without a window.

pub mod voice;

// The tests share the examples' stand-in SFU, which names this crate from outside.
#[cfg(test)]
extern crate self as duydas_client;
