//! Voice: how audio travels between the people in a call (ADR 0044, step 7 of ADR 0021), how
//! it is protected on the way (SRTP, ADR 0050), how ICE finds and keeps a path for it, with its
//! STUN messages (ADR 0051, ADR 0052), how DTLS-SRTP authenticates the two ends and keys SRTP
//! (ADR 0053), how the transport carries all three on one port (ADR 0054), and what is done to
//! it: noise suppression (ADR 0046), echo cancellation (ADR 0047) and residual echo suppression
//! (ADR 0048). The media pipeline puts these together at the client of a call (ADR 0055).
//!
//! The modules are sans-IO: they take bytes, samples and times, and give bytes, samples and
//! decisions. Sockets, clocks and audio devices are the caller's.

pub mod dtls;
pub mod echo;
mod fft;
pub mod ice;
pub mod jitter;
pub mod media;
pub mod noise;
pub mod reception;
pub mod rtcp;
pub mod rtp;
pub mod srtp;
pub mod stun;
#[cfg(test)]
mod testing;
pub mod transport;
