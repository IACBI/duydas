//! DTLS-SRTP (RFC 5764): the handshake that authenticates the two ends of a call by their
//! certificates' fingerprints and agrees on SRTP's keys, on `duydas_sys::crypto::dtls`. ADR 0053.
//!
//! Duydaş's topology fixes the roles, as it does ICE's: the client is the DTLS client, which
//! says hello first (RFC 5763's `setup:active`), and the SFU the server (`passive`). Each end
//! makes a [`Certificate`] and tells the other its [`fingerprint`](Certificate::fingerprint) over
//! the signalling channel, which TLS to the server is to protect; a handshake with any other
//! certificate fails. WebRTC's requirements of RFC 8827 §6.5 hold: DTLS 1.2 with
//! `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` on P-256, and SRTP with
//! `SRTP_AES128_CM_HMAC_SHA1_80` ([`Profile::Aes128CmHmacSha1_80`]), with no MKI.
//!
//! Sans-IO: [`Session`] takes the DTLS datagrams and times, and gives datagrams to send, the
//! time it next needs to be woken and, once connected, the SRTP contexts for each direction.
//! Telling DTLS from STUN and SRTP on the shared port (RFC 7983) is the caller's.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_sys::crypto::{self, dtls};

pub use duydas_sys::crypto::dtls::{Certificate, FINGERPRINT, Failure, MTU, Role, State};

use crate::srtp::{self, Inbound, Outbound, Profile};

#[cfg(test)]
mod tests;

/// The SRTP profile every session agrees on.
pub const PROFILE: Profile = Profile::Aes128CmHmacSha1_80;

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// SRTP's contexts were asked for before the handshake was done, or after the session
    /// closed or failed.
    NotConnected,
    /// SRTP's contexts were already given: a second pair would use the same keys again.
    Taken,
    /// The cryptography library failed.
    Crypto(crypto::Error),
    /// The keys did not make SRTP contexts.
    Srtp(srtp::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("the DTLS handshake is not done"),
            Self::Taken => f.write_str("the SRTP contexts were already given"),
            Self::Crypto(error) => write!(f, "cryptography failed: {error}"),
            Self::Srtp(error) => write!(f, "SRTP failed: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto(error) => Some(error),
            Self::Srtp(error) => Some(error),
            Self::NotConnected | Self::Taken => None,
        }
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

impl From<srtp::Error> for Error {
    fn from(error: srtp::Error) -> Self {
        Self::Srtp(error)
    }
}

/// One end of a call's DTLS-SRTP handshake.
pub struct Session {
    dtls: dtls::Dtls,
    role: Role,
    /// Times are given to the library as milliseconds since this.
    epoch: Instant,
    taken: bool,
}

impl Session {
    /// A session as `role`, with this end's `certificate`, taking only a peer whose
    /// certificate's SHA-256 is `fingerprint`. A client sends its hello at once.
    ///
    /// The certificate may serve many sessions; RFC 8827 §6.5 has a new one made for each call
    /// by default, so that calls cannot be linked by it.
    pub fn new(
        role: Role,
        certificate: Arc<Certificate>,
        fingerprint: &[u8; FINGERPRINT],
        now: Instant,
    ) -> Result<Self, Error> {
        Ok(Self {
            dtls: dtls::Dtls::new(role, certificate, fingerprint, 0)?,
            role,
            epoch: now,
            taken: false,
        })
    }

    /// Which end of the handshake this is.
    pub fn role(&self) -> Role {
        self.role
    }

    /// Takes a DTLS datagram that came from the peer, on the path ICE selected.
    pub fn receive(&mut self, now: Instant, datagram: &[u8]) {
        let now = self.millis(now);
        self.dtls.receive(now, datagram);
    }

    /// Does what is due by `now`: sends the last flight again, or gives up.
    pub fn handle_timeout(&mut self, now: Instant) {
        let now = self.millis(now);
        self.dtls.handle_timeout(now);
    }

    /// When [`handle_timeout`](Self::handle_timeout) is next due, if ever.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.dtls
            .deadline()
            .map(|millis| self.epoch + Duration::from_millis(millis))
    }

    /// The next datagram to send to the peer, at most [`MTU`] bytes.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        self.dtls.poll_transmit()
    }

    /// Where the handshake is.
    pub fn state(&self) -> State {
        self.dtls.state()
    }

    /// SRTP's contexts, once connected: this end's [`Outbound`], for what it sends, and its
    /// [`Inbound`], for what the peer sends. Each direction has its own key and salt, the
    /// client's or the server's (RFC 5764 §4.2). They are given once.
    pub fn srtp(&mut self) -> Result<(Outbound, Inbound), Error> {
        if self.taken {
            return Err(Error::Taken);
        }
        if self.dtls.state() != State::Connected {
            return Err(Error::NotConnected);
        }
        let keys = self.dtls.keying_material()?;
        let ((key, salt), (peer_key, peer_salt)) = match self.role {
            Role::Client => (
                (keys.client_key(), keys.client_salt()),
                (keys.server_key(), keys.server_salt()),
            ),
            Role::Server => (
                (keys.server_key(), keys.server_salt()),
                (keys.client_key(), keys.client_salt()),
            ),
        };
        let outbound = Outbound::new(PROFILE, key, salt)?;
        let inbound = Inbound::new(PROFILE, peer_key, peer_salt)?;
        self.taken = true;
        Ok((outbound, inbound))
    }

    /// Ends the session; a connected one tells the peer, whose session closes too.
    pub fn close(&mut self, now: Instant) {
        let now = self.millis(now);
        self.dtls.close(now);
    }

    fn millis(&self, now: Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.epoch).as_millis();
        u64::try_from(elapsed).unwrap_or(u64::MAX)
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("role", &self.role)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}
