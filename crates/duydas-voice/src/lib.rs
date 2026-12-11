//! Voice: how audio travels between the people in a call (ADR 0044, step 7 of ADR 0021).
//!
//! The modules are sans-IO: they take bytes and times, and give bytes and decisions. Sockets,
//! clocks and audio devices are the caller's.

pub mod jitter;
pub mod reception;
pub mod rtcp;
pub mod rtp;
#[cfg(test)]
mod testing;
