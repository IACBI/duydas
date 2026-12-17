//! The transport: one UDP port carrying a call's STUN, DTLS and SRTP, told apart by their first
//! byte (RFC 7983, as RFC 9443 updates it), and the order in which ICE (ADR 0052), the DTLS-SRTP
//! handshake (ADR 0053) and SRTP (ADR 0050) take their turns on it, for one peer. ADR 0054.
//!
//! - ICE finds a path. Once one is selected, the DTLS handshake runs on it: the client, ICE's
//!   controlling agent, is the DTLS client and says hello; the SFU waits for it.
//! - When the handshake is done, SRTP's contexts are made from its keys, and
//!   [`Event::Connected`] says voice may go. The client drops its DTLS session then: nothing
//!   it needs comes after. The SFU keeps its own until a packet of the client's opens under the
//!   keys, which shows that the client has them; until then the client may send its last
//!   flight again, and need the answer again.
//! - DTLS, RTP and RTCP are taken only from the selected path, and voice goes only on it, while
//!   the peer consents (RFC 7675). STUN goes to the ICE agent from anywhere, as ICE needs.
//! - The SFU ends the call when no packet of the client's has opened for [`SILENCE`], or, before
//!   the first, for as long as the client's handshake may still run. A client sends RTCP every
//!   few seconds, and a replayed loop of its consent checks, which could fool ICE, cannot make
//!   packets that open.
//!
//! Sans-IO, as the parts are: [`Transport`] takes datagrams, with the local socket address they
//! came in on and the address they came from, and the time. It gives STUN and DTLS datagrams to
//! send, the time it next needs to be woken, events, and the RTP and RTCP packets that opened.
//! Voice to send is protected by [`Transport::send_rtp`] and [`Transport::send_rtcp`], which say
//! where it goes. Sockets, clocks and signalling are the caller's; so is telling one peer's
//! datagrams from another's on an SFU's shared port.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::dtls::{self, Certificate, FINGERPRINT, Role, Session};
use crate::ice::{self, Agent, Candidate, Credentials, Mode, Path, canonical};
use crate::srtp::{self, Inbound, Outbound};

#[cfg(test)]
mod tests;

/// How long the SFU waits for a packet of the client's to open before it ends the call: as long
/// as ICE waits for a client's consent check (ADR 0052).
pub const SILENCE: Duration = Duration::from_secs(30);

/// How long the SFU waits for the client's first packet. The client may still be in the
/// handshake, sending its last flight again until the SFU's answer comes, for up to 123 s
/// after it first sent it (ADR 0053); the SFU connects only once a copy has come.
const HANDSHAKE: Duration = Duration::from_secs(123);

/// The most DTLS datagrams a session answers. A handshake needs well under 64: each end sends
/// each of its flights seven times at most, and answers no more often than the other sends.
/// The cap bounds what a peer that spoofs datagrams from the path can make the SFU's session
/// send. Only datagrams that get an answer count, so junk, which a session drops, cannot use
/// the cap up.
const MAX_DTLS: u32 = 64;

/// What a datagram on the shared port is, by its first byte (RFC 9443 §3), and for RTP and
/// RTCP by their second (RFC 5761 §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// STUN, for ICE: a first byte from 0 to 3.
    Stun,
    /// DTLS: from 20 to 63.
    Dtls,
    /// SRTP: from 128 to 191, and a second byte, the marker bit and payload type, outside 192
    /// to 223.
    Rtp,
    /// SRTCP: from 128 to 191, and a second byte, the packet type, from 192 to 223, where an
    /// RTP payload type from 64 to 95 would be, which RFC 5761 §4 keeps from RTP.
    Rtcp,
}

impl Protocol {
    /// What `datagram` is, or `None` for what Duydaş does not use: ZRTP, TURN channels, QUIC,
    /// and values RFC 9443 assigns to nothing, which it drops. Duydaş drops them all, and a
    /// datagram too short to tell RTP from RTCP.
    pub fn of(datagram: &[u8]) -> Option<Self> {
        match *datagram {
            [0..=3, ..] => Some(Self::Stun),
            [20..=63, ..] => Some(Self::Dtls),
            [128..=191, 192..=223, ..] => Some(Self::Rtcp),
            [128..=191, _, ..] => Some(Self::Rtp),
            _ => None,
        }
    }
}

/// Why a call could not be connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// ICE found no path.
    NoPath,
    /// The DTLS handshake failed. A peer that closes it before it is done counts as having
    /// sent an alert.
    Handshake(dtls::Failure),
    /// The cryptography library failed to start the handshake or to make SRTP's contexts.
    Crypto,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPath => f.write_str("ICE found no path to the peer"),
            Self::Handshake(failure) => write!(f, "the DTLS handshake failed: {failure}"),
            Self::Crypto => f.write_str("the cryptography library failed"),
        }
    }
}

/// Where the transport has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// ICE is looking for a path, or the DTLS handshake is running on it.
    Connecting,
    /// Voice may go.
    Connected,
    /// The call could not be connected. Final.
    Failed(Failure),
    /// The peer no longer consents or answers, [`Transport::close`] was called, or, on the SFU,
    /// no packet of the client's opened for [`SILENCE`] (for 123 s before the first): nothing
    /// more goes to the peer, and nothing more from it is taken. Final.
    Disconnected,
}

/// Something the caller acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Voice may go, on [`Transport::path`]. It comes once.
    Connected,
    /// The call could not be connected.
    Failed(Failure),
    /// The peer no longer consents or answers, or the transport was closed, or, on the SFU,
    /// the client went silent.
    Disconnected,
}

/// A datagram to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transmit {
    /// The local socket to send it from.
    pub local: SocketAddr,
    /// Where to send it.
    pub remote: SocketAddr,
    /// The STUN message or DTLS datagram.
    pub data: Vec<u8>,
}

/// A packet of the peer's that opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received<'a> {
    /// An RTP packet.
    Rtp(&'a [u8]),
    /// An RTCP compound packet.
    Rtcp(&'a [u8]),
}

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Voice cannot go: the transport is not connected, or no longer is.
    NotConnected,
    /// The packet is not of its kind on the shared port: RTP with a payload type from 64 to 95,
    /// which RFC 5761 §4 keeps from RTP, as with the marker bit it would be taken for RTCP; or
    /// RTCP whose packet type is not from 192 to 223.
    Kind,
    /// The peer's credentials or candidates were refused, or `set_remote` was called twice.
    Ice(ice::Error),
    /// SRTP refused the packet.
    Srtp(srtp::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("the transport is not connected"),
            Self::Kind => f.write_str("the packet is not of its kind on the shared port"),
            Self::Ice(error) => write!(f, "ICE: {error}"),
            Self::Srtp(error) => write!(f, "SRTP: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ice(error) => Some(error),
            Self::Srtp(error) => Some(error),
            Self::NotConnected | Self::Kind => None,
        }
    }
}

impl From<ice::Error> for Error {
    fn from(error: ice::Error) -> Self {
        Self::Ice(error)
    }
}

impl From<srtp::Error> for Error {
    fn from(error: srtp::Error) -> Self {
        Self::Srtp(error)
    }
}

/// One end of a call's transport, to one peer.
pub struct Transport {
    agent: Agent,
    role: Role,
    certificate: Arc<Certificate>,
    remote_fingerprint: Option<[u8; FINGERPRINT]>,
    /// Whether the handshake was started, on the selected path.
    started: bool,
    session: Option<Session>,
    /// DTLS datagrams the session answered.
    dtls_answered: u32,
    outbound: Option<Outbound>,
    inbound: Option<Inbound>,
    /// On the SFU, once connected: when a packet of the client's last opened, or, before the
    /// first, when the SFU connected.
    heard: Option<Instant>,
    /// Whether a packet of the peer's has opened.
    proven: bool,
    state: State,
    out: VecDeque<Transmit>,
    events: VecDeque<Event>,
    opened: Vec<u8>,
}

impl Transport {
    /// A transport on `agent`, which fixes the role: a full agent's end is the DTLS client, a
    /// lite agent's the server. The agent is new: the peer's credentials are given through
    /// [`set_remote`](Self::set_remote). `certificate` is this end's, whose fingerprint the
    /// peer is told.
    pub fn new(agent: Agent, certificate: Arc<Certificate>) -> Self {
        let role = match agent.mode() {
            Mode::Full => Role::Client,
            Mode::Lite => Role::Server,
        };
        Self {
            agent,
            role,
            certificate,
            remote_fingerprint: None,
            started: false,
            session: None,
            dtls_answered: 0,
            outbound: None,
            inbound: None,
            heard: None,
            proven: false,
            state: State::Connecting,
            out: VecDeque::new(),
            events: VecDeque::new(),
            opened: Vec::new(),
        }
    }

    /// The ICE agent, whose credentials and candidates are signalled to the peer.
    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// This end's certificate's fingerprint, to signal to the peer.
    pub fn fingerprint(&self) -> [u8; FINGERPRINT] {
        self.certificate.fingerprint()
    }

    /// Which end of the DTLS handshake this is.
    pub fn role(&self) -> Role {
        self.role
    }

    /// What signalling gave of the peer: its ICE credentials and candidates, and its
    /// certificate's fingerprint, all at once. ICE starts here.
    ///
    /// The SFU's agent answers checks before this, and may select the client's path: the
    /// client's checks can come before its signalling does. The handshake then starts here.
    pub fn set_remote(
        &mut self,
        credentials: &Credentials,
        candidates: &[Candidate],
        fingerprint: &[u8; FINGERPRINT],
        now: Instant,
    ) -> Result<(), Error> {
        self.agent.set_remote(credentials, candidates, now)?;
        self.remote_fingerprint = Some(*fingerprint);
        self.advance(now);
        Ok(())
    }

    /// A datagram that arrived on the socket at `local` from `remote`. An RTP or RTCP packet of
    /// the peer's that opens is given back; everything else is taken in, or dropped.
    pub fn receive(
        &mut self,
        now: Instant,
        local: SocketAddr,
        remote: SocketAddr,
        data: &[u8],
    ) -> Option<Received<'_>> {
        let path = Path {
            local: canonical(local),
            remote: canonical(remote),
        };
        let protocol = Protocol::of(data)?;
        // Timers fall due first, as the agent's do: consent that lapsed must not let a datagram
        // in.
        self.lapse(now);
        match protocol {
            Protocol::Stun => {
                self.agent.receive(now, path.local, path.remote, data);
                self.advance(now);
                None
            }
            Protocol::Dtls => {
                if self.agent.selected() == Some(path)
                    && self.dtls_answered < MAX_DTLS
                    && let Some(session) = &mut self.session
                {
                    session.receive(now, data);
                    let before = self.out.len();
                    self.advance(now);
                    if self.out.len() > before {
                        self.dtls_answered += 1;
                    }
                }
                None
            }
            Protocol::Rtp | Protocol::Rtcp => self.open(now, protocol, path, data),
        }
    }

    /// Does what is due by `now`: ICE's checks, consent and keepalives, the handshake's
    /// retransmissions, and on the SFU the end of a silent client's call.
    pub fn handle_timeout(&mut self, now: Instant) {
        if let Some(session) = &mut self.session {
            session.handle_timeout(now);
        }
        self.lapse(now);
    }

    /// When [`handle_timeout`](Self::handle_timeout) is next due, if ever.
    pub fn poll_timeout(&self) -> Option<Instant> {
        let session = self.session.as_ref().and_then(Session::poll_timeout);
        [self.agent.poll_timeout(), session, self.silence()]
            .into_iter()
            .flatten()
            .min()
    }

    /// The next STUN or DTLS datagram to send.
    pub fn poll_transmit(&mut self) -> Option<Transmit> {
        self.out.pop_front()
    }

    /// The next event.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Where the transport has got to.
    pub fn state(&self) -> State {
        self.state
    }

    /// The path voice goes on, once connected and while the peer consents.
    pub fn path(&self) -> Option<Path> {
        match self.state {
            State::Connected => self.agent.selected(),
            _ => None,
        }
    }

    /// Writes the RTP `packet` protected after what `out` holds, and gives the path to send it
    /// on. On an error `out` is as it was. What fell due by `now` happens first, so that voice
    /// does not go after consent lapsed.
    ///
    /// The SFU's last DTLS flight should go before its first voice: [`poll_transmit`] is to be
    /// drained first, or the client, not yet connected, drops the voice. What fell due may
    /// queue datagrams and events too, so both are to be drained after sending as well.
    ///
    /// [`poll_transmit`]: Self::poll_transmit
    pub fn send_rtp(
        &mut self,
        now: Instant,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<Path, Error> {
        let rtp =
            Protocol::of(packet) == Some(Protocol::Rtp) && !(64..=95).contains(&(packet[1] & 0x7F));
        if !rtp {
            return Err(Error::Kind);
        }
        let (path, outbound) = self.sending(now)?;
        outbound.protect_rtp(packet, out)?;
        Ok(path)
    }

    /// Writes the RTCP compound `packet` protected after what `out` holds, and gives the path
    /// to send it on, as [`send_rtp`](Self::send_rtp) does.
    pub fn send_rtcp(
        &mut self,
        now: Instant,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<Path, Error> {
        if Protocol::of(packet) != Some(Protocol::Rtcp) {
            return Err(Error::Kind);
        }
        let (path, outbound) = self.sending(now)?;
        outbound.protect_rtcp(packet, out)?;
        Ok(path)
    }

    /// Ends the call from this side, revoking ICE's consent (RFC 7675 §5.2). On the SFU, the
    /// client's next consent check, at most 6 s away, is answered with a 403 that stops it at
    /// once, so the transport is to be kept that long. A client that closes just stops
    /// checking. It gives [`Event::Disconnected`] unless the transport had already ended.
    pub fn close(&mut self, now: Instant) {
        self.agent.revoke();
        self.advance(now);
    }

    fn sending(&mut self, now: Instant) -> Result<(Path, &mut Outbound), Error> {
        self.lapse(now);
        let path = self.path().ok_or(Error::NotConnected)?;
        let outbound = self.outbound.as_mut().ok_or(Error::NotConnected)?;
        Ok((path, outbound))
    }

    /// When the SFU ends a silent client's call.
    fn silence(&self) -> Option<Instant> {
        let wait = if self.proven { SILENCE } else { HANDSHAKE };
        // Only the SFU hears.
        match self.state {
            State::Connected => self.heard.map(|heard| heard + wait),
            _ => None,
        }
    }

    /// Does what fell due by `now`, short of the session's retransmissions.
    fn lapse(&mut self, now: Instant) {
        self.agent.handle_timeout(now);
        if self.silence().is_some_and(|silence| now >= silence) {
            self.agent.revoke();
        }
        self.advance(now);
    }

    fn open(
        &mut self,
        now: Instant,
        protocol: Protocol,
        path: Path,
        data: &[u8],
    ) -> Option<Received<'_>> {
        if self.path() != Some(path) {
            return None;
        }
        let inbound = self.inbound.as_mut()?;
        self.opened.clear();
        let opened = match protocol {
            Protocol::Rtp => inbound.unprotect_rtp(data, &mut self.opened),
            _ => inbound.unprotect_rtcp(data, &mut self.opened),
        };
        opened.ok()?;
        // The client has the keys, so it has the SFU's last flight: the session is done.
        self.session = None;
        self.proven = true;
        if self.role == Role::Server {
            self.heard = Some(now);
        }
        Some(match protocol {
            Protocol::Rtp => Received::Rtp(&self.opened),
            _ => Received::Rtcp(&self.opened),
        })
    }

    /// Takes in what the agent and the session have to say.
    fn advance(&mut self, now: Instant) {
        while let Some(event) = self.agent.poll_event() {
            match event {
                // The handshake starts below, once the fingerprint is known too.
                ice::Event::Selected(_) => {}
                ice::Event::Failed if !self.started => self.fail(Failure::NoPath),
                // ICE can fail on a selected path only when the cryptography library does.
                ice::Event::Failed | ice::Event::Disconnected => self.end(),
            }
        }
        while let Some(transmit) = self.agent.poll_transmit() {
            self.out.push_back(Transmit {
                local: transmit.local,
                remote: transmit.remote,
                data: transmit.data,
            });
        }
        if !self.started
            && self.state == State::Connecting
            && self.agent.selected().is_some()
            && let Some(fingerprint) = self.remote_fingerprint
        {
            self.started = true;
            match Session::new(self.role, self.certificate.clone(), &fingerprint, now) {
                Ok(session) => self.session = Some(session),
                Err(_) => self.fail(Failure::Crypto),
            }
        }
        let Some(session) = &mut self.session else {
            return;
        };
        if let Some(path) = self.agent.selected() {
            while let Some(data) = session.poll_transmit() {
                self.out.push_back(Transmit {
                    local: path.local,
                    remote: path.remote,
                    data,
                });
            }
        }
        match session.state() {
            dtls::State::Connected if self.outbound.is_none() => match session.srtp() {
                Ok((outbound, inbound)) => {
                    self.outbound = Some(outbound);
                    self.inbound = Some(inbound);
                    self.state = State::Connected;
                    self.events.push_back(Event::Connected);
                    match self.role {
                        Role::Client => self.session = None,
                        Role::Server => self.heard = Some(now),
                    }
                }
                Err(_) => self.fail(Failure::Crypto),
            },
            dtls::State::Failed(failure) if self.outbound.is_none() => {
                self.fail(Failure::Handshake(failure));
            }
            // A close_notify in the datagram that finished the handshake: the keys went with it.
            dtls::State::Closed if self.outbound.is_none() => {
                self.fail(Failure::Handshake(dtls::Failure::Alert));
            }
            // Only the SFU's session lives on after the handshake, until the client's first
            // packet. Should the client close it, or end it with an alert, the keys are taken
            // and it has nothing more to send on it.
            dtls::State::Failed(_) | dtls::State::Closed => self.session = None,
            dtls::State::Handshaking | dtls::State::Connected => {}
        }
    }

    /// The call could not be connected: ICE stops too, and on the SFU answers the client's next
    /// check with a 403, so that neither end keeps checking.
    fn fail(&mut self, failure: Failure) {
        if self.state == State::Connecting {
            self.state = State::Failed(failure);
            self.events.push_back(Event::Failed(failure));
        }
        self.session = None;
        self.agent.revoke();
        // The agent's own Disconnected says nothing more.
        while self.agent.poll_event().is_some() {}
        // Checks and answers not yet sent are stale, as the agent's own are once it ends. A
        // fatal alert the session queued still goes.
        self.out
            .retain(|transmit| Protocol::of(&transmit.data) != Some(Protocol::Stun));
    }

    fn end(&mut self) {
        if matches!(self.state, State::Connecting | State::Connected) {
            self.state = State::Disconnected;
            self.events.push_back(Event::Disconnected);
        }
        self.session = None;
        self.outbound = None;
        self.inbound = None;
        // Nothing queued before the end goes after it. The agent's answers from now on, a 403
        // to each check, are queued after this.
        self.out.clear();
    }
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field("role", &self.role)
            .field("state", &self.state)
            .field("agent", &self.agent)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}
