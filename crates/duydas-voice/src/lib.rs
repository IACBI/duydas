//! Voice: how audio travels between the people in a call (ADR 0044, step 7 of ADR 0021), and
//! what is done to it on the way (ADR 0046).
//!
//! The modules are sans-IO: they take bytes, samples and times, and give bytes, samples and
//! decisions. Sockets, clocks and audio devices are the caller's.

mod fft;
pub mod jitter;
pub mod noise;
pub mod reception;
pub mod rtcp;
pub mod rtp;
#[cfg(test)]
mod testing;
