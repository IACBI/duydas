//! TLS 1.3 (RFC 8446) under a protocol (ADR 0061).
//!
//! A [`Stream`] stands between the connection and the protocol, such as
//! [HTTP](crate::http::Connection): it takes the bytes that came and keeps the protocol's
//! [input](Stream::input), and it seals what the protocol writes. One without TLS passes both on
//! as they are, for a server behind a reverse proxy, so that a service is written once.
//!
//! It knows neither sockets nor clocks. The cryptography is Mbed TLS's.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub use duydas_sys::crypto::Error;
pub use duydas_sys::crypto::tls::{
    ClientConfig, Failure, IdentityError, NotOpen, ServerConfig, SystemError,
};
use duydas_sys::crypto::tls::{State, Tls};

#[cfg(test)]
mod tests;

/// One end of a connection, with TLS or without.
pub struct Stream {
    tls: Option<Tls>,
    /// What came and was opened, and how much of it was used.
    input: Vec<u8>,
    used: usize,
    /// When the handshake has to be done.
    until: Option<Instant>,
    closed: bool,
}

impl fmt::Debug for Stream {
    /// Without what the peer sent: it may be secret, such as a token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream")
            .field("tls", &self.tls)
            .field("input", &format_args!("{} bytes", self.input.len()))
            .field("used", &self.used)
            .field("until", &self.until)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Stream {
    fn new(tls: Option<Tls>, until: Option<Instant>) -> Self {
        Self {
            tls,
            input: Vec::new(),
            used: 0,
            until,
            closed: false,
        }
    }

    /// Without TLS.
    #[must_use]
    pub fn plain() -> Self {
        Self::new(None, None)
    }

    /// A server's end, whose client has to be done with the handshake `within` a time.
    ///
    /// # Errors
    ///
    /// If there is no memory for it.
    pub fn server(
        config: &Arc<ServerConfig>,
        now: Instant,
        within: Duration,
    ) -> Result<Self, Error> {
        let tls = Tls::server(config)?;
        Ok(Self::new(Some(tls), now.checked_add(within)))
    }

    /// A client's end, whose server has to be done with the handshake `within` a time. The
    /// server's certificate has to be for `host`, a name or an address, and hold at `date`. The
    /// hello goes into `out`.
    ///
    /// # Errors
    ///
    /// If `host` is neither a name nor an address, or there is no memory.
    pub fn client(
        config: &Arc<ClientConfig>,
        host: &str,
        date: SystemTime,
        now: Instant,
        within: Duration,
        out: &mut Vec<u8>,
    ) -> Result<Self, Error> {
        let mut tls = Tls::client(config, host, date)?;
        tls.receive(&[], &mut Vec::new(), out);
        Ok(Self::new(Some(tls), now.checked_add(within)))
    }

    /// Takes all of `input`. What is in it for the protocol comes behind what [waits for
    /// it](Self::input), and is never longer. What is to be sent for TLS itself goes into `out`,
    /// even when the stream [failed](Self::failure).
    ///
    /// Nothing limits what waits, so nothing more is to be read from the peer while the protocol
    /// takes nothing.
    pub fn receive(&mut self, input: &[u8], out: &mut Vec<u8>) {
        if self.used > 0 {
            self.input.drain(..self.used);
            self.used = 0;
        }
        match &mut self.tls {
            None => self.input.extend_from_slice(input),
            Some(tls) => {
                tls.receive(input, &mut self.input, out);
                if tls.state() != State::Handshaking {
                    self.until = None;
                }
            }
        }
    }

    /// What came for the protocol and was not [used](Self::consume).
    #[must_use]
    pub fn input(&self) -> &[u8] {
        &self.input[self.used..]
    }

    /// The protocol used the first bytes of the [input](Self::input).
    pub fn consume(&mut self, bytes: usize) {
        self.used = self.input.len().min(self.used + bytes);
        if self.used == self.input.len() {
            self.used = 0;
            // An idle connection keeps nothing.
            self.input = Vec::new();
        }
    }

    /// Writes `data` into `out` as it goes to the peer. All of that has to be sent, and in this
    /// order: with TLS, the peer can read nothing after a gap.
    ///
    /// # Errors
    ///
    /// If the stream is not [open](Self::is_open). When its key has [worn](Failure::Worn) out just
    /// now, nothing of `data` is sealed, but what is in `out` has to be sent.
    pub fn send(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), NotOpen> {
        if self.closed {
            return Err(NotOpen);
        }
        match &mut self.tls {
            None => {
                out.extend_from_slice(data);
                Ok(())
            }
            Some(tls) => tls.send(data, out),
        }
    }

    /// Nothing more will be sent, which the peer is told, with TLS. The connection below is to be
    /// closed after that.
    pub fn close(&mut self, out: &mut Vec<u8>) {
        self.closed = true;
        if let Some(tls) = &mut self.tls {
            tls.close(out);
        }
    }

    /// Whether the protocol can send: the handshake is done, and nothing failed or was
    /// [closed](Self::close).
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.closed
            && self
                .tls
                .as_ref()
                .is_none_or(|tls| matches!(tls.state(), State::Connected | State::Ended))
    }

    /// Whether the peer said, with TLS, that it will send nothing more. If the connection ends
    /// without that, someone may have cut off what the peer sent last.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.tls
            .as_ref()
            .is_some_and(|tls| tls.state() == State::Ended)
    }

    /// Why TLS failed, if it did. The connection below is to be closed, after what was written.
    /// What the peer sent before still counts.
    #[must_use]
    pub fn failure(&self) -> Option<Failure> {
        match self.tls.as_ref()?.state() {
            State::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    /// When the connection is to be dropped, as the handshake is not done.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }
}
