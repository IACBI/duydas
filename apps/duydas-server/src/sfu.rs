//! The part of the server that passes voice on (ADR 0114): a selective forwarding unit, which ends
//! each client's transport and sends what one says to the others in the same room.
//!
//! It knows neither sockets nor clocks. It is told what came and what time it is, and gives each
//! datagram to a function that sends it. Who may be in which room is decided elsewhere, before
//! [`Sfu::join`], and whoever may not any more is taken out with [`Sfu::leave`].

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_sys::crypto;
use duydas_voice::dtls::{Certificate, FINGERPRINT};
use duydas_voice::ice::{self, Agent, Candidate, Config, Credentials, Mode, Path};
use duydas_voice::media::PAYLOAD_TYPE;
use duydas_voice::transport::{self, Failure, Protocol, Received, Transport};
use duydas_voice::{rtcp, rtp, stun};

#[cfg(test)]
mod tests;

/// A client looks after 6 s at most whether it is still wanted. One that has left is told so for
/// this long, also if the first time is lost (RFC 7675 §5.2).
const TOLD: Duration = Duration::from_secs(13);
/// An RTP header without contributing sources, extensions or padding: only the version is set.
const PLAIN: u8 = 0x80;
/// The longest packet that is passed on. SRTP, UDP and IP come on top, and it is still not cut on
/// any usual network.
const LONGEST: usize = 1200;
/// A client sends 50 packets a second. After a stall in the network, more can come at once.
const PACKETS: Allowance = Allowance::new(75, Duration::from_secs(2));
/// Bytes in a second. At 32 kb/s, a client sends about 4,600 with the headers.
const BYTES: Allowance = Allowance::new(12_000, Duration::from_secs(2));
/// A client reports about every four seconds, and once more when it goes.
const REPORTS: Allowance = Allowance::new(1, Duration::from_secs(5));

/// How much may come in a second, and for how many seconds at once.
#[derive(Clone, Copy)]
struct Allowance {
    each: Duration,
    ahead: Duration,
}

impl Allowance {
    const fn new(a_second: u32, ahead: Duration) -> Self {
        Self {
            each: Duration::from_nanos(1_000_000_000 / a_second as u64),
            ahead,
        }
    }

    /// Takes this many if they are allowed. `until` is when all that was taken is allowed again.
    fn take(self, count: usize, until: &mut Instant, now: Instant) -> bool {
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let after = (*until).max(now) + self.each * count;
        let is_allowed = after <= now + self.ahead;
        if is_allowed {
            *until = after;
        }
        is_allowed
    }
}

/// One client's place in one room. No other gets the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerId(u64);

/// What a client is told, so that it finds the server and knows itself.
#[derive(Debug)]
pub struct Place {
    pub peer: PeerId,
    /// The source that the client has to send its voice as. What it sends as another one is not
    /// passed on.
    pub ssrc: u32,
    pub credentials: Credentials,
    pub candidates: Vec<Candidate>,
    pub fingerprint: [u8; FINGERPRINT],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// Voice goes both ways from now on.
    Connected(PeerId),
    /// The client did not come, or is gone. It is not in the room any more. This does not come for
    /// one that was taken out with [`Sfu::leave`].
    Gone(PeerId, Gone),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// It never got through.
    Failed(Failure),
    /// It said nothing for a while, or stopped.
    Disconnected,
}

#[derive(Debug, PartialEq)]
pub enum JoinError {
    /// As many are in the room as may be.
    RoomFull,
    /// As many are on the server as may be.
    ServerFull,
    /// The client's own part cannot be used, or the cryptography library failed.
    Transport(transport::Error),
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RoomFull => f.write_str("the room is full"),
            Self::ServerFull => f.write_str("the server has no more places for voice"),
            Self::Transport(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for JoinError {}

impl From<transport::Error> for JoinError {
    fn from(error: transport::Error) -> Self {
        Self::Transport(error)
    }
}

impl From<ice::Error> for JoinError {
    fn from(error: ice::Error) -> Self {
        Self::Transport(error.into())
    }
}

impl From<crypto::Error> for JoinError {
    fn from(error: crypto::Error) -> Self {
        ice::Error::from(error).into()
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Where clients reach the server: at most one address of each family. Behind a NAT these are
    /// the addresses outside, and the caller knows which socket each one belongs to.
    pub hosts: Vec<SocketAddr>,
    pub most_in_room: usize,
    /// Also counts those that left a moment ago.
    pub most: usize,
}

struct Peer {
    /// None once it is out of the room.
    room: Option<u64>,
    ssrc: u32,
    transport: Transport,
    fragment: String,
    path: Option<Path>,
    /// Whether the others have heard of it, and are to be told when it goes.
    is_known: bool,
    /// When it is next to be looked after, as it is in [`Sfu::timers`].
    due: Option<Instant>,
    /// When it is forgotten, once it is out of the room.
    forget_at: Option<Instant>,
    packets: Instant,
    bytes: Instant,
    reports: Instant,
}

/// See the module. A datagram that is to be sent goes to a function, with the host that it is sent
/// from and the address that it goes to.
pub struct Sfu {
    options: Options,
    certificate: Arc<Certificate>,
    peers: HashMap<PeerId, Peer>,
    last: u64,
    rooms: HashMap<u64, Vec<PeerId>>,
    /// Whose checks these are, before their address is known.
    fragments: HashMap<String, PeerId>,
    paths: HashMap<Path, PeerId>,
    ssrcs: HashSet<u32>,
    timers: BTreeSet<(Instant, PeerId)>,
    /// Those whose transport has ended, and whose room does not know yet.
    ended: Vec<(PeerId, Gone)>,
    events: VecDeque<Event>,
    /// Kept so that passing voice on allocates nothing.
    packet: Vec<u8>,
    protected: Vec<u8>,
    others: Vec<PeerId>,
}

impl fmt::Debug for Sfu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sfu")
            .field("peers", &self.peers.len())
            .field("rooms", &self.rooms.len())
            .finish_non_exhaustive()
    }
}

/// Sends a datagram from this host to this address.
pub trait Send: FnMut(SocketAddr, SocketAddr, &[u8]) {}
impl<F: FnMut(SocketAddr, SocketAddr, &[u8])> Send for F {}

impl Sfu {
    pub fn new(certificate: Arc<Certificate>, options: Options) -> Self {
        Self {
            options,
            certificate,
            peers: HashMap::new(),
            last: 0,
            rooms: HashMap::new(),
            fragments: HashMap::new(),
            paths: HashMap::new(),
            ssrcs: HashSet::new(),
            timers: BTreeSet::new(),
            ended: Vec::new(),
            events: VecDeque::new(),
            packet: Vec::new(),
            protected: Vec::new(),
            others: Vec::new(),
        }
    }

    /// Makes a place in the room for a client with these credentials and this certificate.
    pub fn join(
        &mut self,
        now: Instant,
        room: u64,
        client: &Credentials,
        fingerprint: &[u8; FINGERPRINT],
    ) -> Result<Place, JoinError> {
        if self.peers.len() >= self.options.most {
            return Err(JoinError::ServerFull);
        }
        let there = self.rooms.get(&room).map_or(0, Vec::len);
        if there >= self.options.most_in_room {
            return Err(JoinError::RoomFull);
        }
        let credentials = loop {
            let credentials = Credentials::generate()?;
            if !self.fragments.contains_key(credentials.ufrag()) {
                break credentials;
            }
        };
        let ssrc = self.unused_ssrc()?;
        let hosts = &self.options.hosts;
        let config = Config::default();
        let agent = Agent::new(Mode::Lite, credentials.clone(), hosts, config, now)?;
        let candidates = agent.candidates().to_vec();
        let mut transport = Transport::new(agent, Arc::clone(&self.certificate));
        // The client finds the server, so its own candidates are not needed.
        transport.set_remote(client, &[], fingerprint, now)?;

        self.last += 1;
        let id = PeerId(self.last);
        let fragment = credentials.ufrag().to_owned();
        self.fragments.insert(fragment.clone(), id);
        self.ssrcs.insert(ssrc);
        self.rooms.entry(room).or_default().push(id);
        let peer = Peer {
            room: Some(room),
            ssrc,
            transport,
            fragment,
            path: None,
            is_known: false,
            due: None,
            forget_at: None,
            packets: now,
            bytes: now,
            reports: now,
        };
        self.peers.insert(id, peer);
        self.set_timer(id);
        Ok(Place {
            peer: id,
            ssrc,
            credentials,
            candidates,
            fingerprint: self.certificate.fingerprint(),
        })
    }

    fn unused_ssrc(&self) -> Result<u32, crypto::Error> {
        loop {
            let mut random = [0; 4];
            crypto::fill_random(&mut random)?;
            let ssrc = u32::from_be_bytes(random);
            if ssrc != 0 && !self.ssrcs.contains(&ssrc) {
                return Ok(ssrc);
            }
        }
    }

    /// Takes a client out of its room. Nothing that it says is passed on any more, and it hears
    /// nothing.
    pub fn leave(&mut self, now: Instant, id: PeerId, send: &mut impl Send) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        peer.transport.close(now);
        self.take_out(now, id, send);
        self.settle(id, send);
        self.finish(now, send);
    }

    /// A datagram came to this host from this address.
    pub fn receive(
        &mut self,
        now: Instant,
        host: SocketAddr,
        from: SocketAddr,
        data: &[u8],
        send: &mut impl Send,
    ) {
        let path = Path {
            local: host,
            remote: from,
        };
        let Some(id) = self.whose(path, data) else {
            return;
        };
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        self.packet.clear();
        let is_voice = match peer.transport.receive(now, host, from, data) {
            Some(Received::Rtp(packet)) => {
                self.packet.extend_from_slice(packet);
                Some(true)
            }
            Some(Received::Rtcp(packet)) => {
                self.packet.extend_from_slice(packet);
                Some(false)
            }
            None => None,
        };
        let is_fine = match is_voice {
            Some(true) => peer.may_say(&self.packet, now),
            Some(false) => peer.may_report(&self.packet, now),
            None => false,
        };
        self.learn_path(id);
        self.settle(id, send);
        if is_fine {
            if let Some(peer) = self.peers.get_mut(&id) {
                peer.is_known = true;
            }
            self.pass_on(now, id, is_voice == Some(true), send);
        }
        self.finish(now, send);
    }

    /// Whose datagram it is, by the name in a check and by the address otherwise.
    fn whose(&self, path: Path, data: &[u8]) -> Option<PeerId> {
        if Protocol::of(data)? != Protocol::Stun {
            return self.paths.get(&path).copied();
        }
        let message = stun::Message::parse(data).ok()?;
        let (fragment, _) = message.username()?.split_once(':')?;
        self.fragments.get(fragment).copied()
    }

    /// Voice carries no name. So the address counts from which a client has proved itself.
    fn learn_path(&mut self, id: PeerId) {
        let Some(peer) = self.peers.get(&id) else {
            return;
        };
        let Some(path) = peer.transport.agent().selected() else {
            return;
        };
        if self.paths.get(&path) == Some(&id) {
            return;
        }
        // One client cannot take the address of another one that is still there. The next check,
        // some seconds later, looks again.
        let owner = self
            .paths
            .get(&path)
            .and_then(|owner| self.peers.get(owner));
        if owner.is_some_and(|owner| owner.room.is_some()) {
            return;
        }
        self.paths.insert(path, id);
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.path = Some(path);
        }
    }

    /// Sends the packet to all others in the room.
    fn pass_on(&mut self, now: Instant, from: PeerId, is_voice: bool, send: &mut impl Send) {
        let room = self.peers.get(&from).and_then(|peer| peer.room);
        let Some(room) = room.and_then(|room| self.rooms.get(&room)) else {
            return;
        };
        let mut others = std::mem::take(&mut self.others);
        others.clear();
        others.extend(room.iter().filter(|id| **id != from));
        for id in others.drain(..) {
            let Some(peer) = self.peers.get_mut(&id) else {
                continue;
            };
            self.protected.clear();
            let out = &mut self.protected;
            let sent = if is_voice {
                peer.transport.send_rtp(now, &self.packet, out)
            } else {
                peer.transport.send_rtcp(now, &self.packet, out)
            };
            // One that is not connected yet misses it.
            if let Ok(path) = sent {
                send(path.local, path.remote, &self.protected);
            }
            self.settle(id, send);
        }
        self.others = others;
    }

    /// Does what is due by `now`.
    pub fn handle_timeout(&mut self, now: Instant, send: &mut impl Send) {
        let due = self.timers.iter().take_while(|(at, _)| *at <= now);
        let due: Vec<_> = due.map(|(_, id)| *id).collect();
        for id in due {
            let Some(peer) = self.peers.get_mut(&id) else {
                continue;
            };
            if peer.forget_at.is_some_and(|at| at <= now) {
                self.forget(id);
                continue;
            }
            peer.transport.handle_timeout(now);
            self.settle(id, send);
        }
        self.finish(now, send);
    }

    /// When [`handle_timeout`](Self::handle_timeout) is next due, if ever.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.timers.first().map(|(at, _)| *at)
    }

    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Takes in what a transport has to say after each time it was used.
    fn settle(&mut self, id: PeerId, send: &mut impl Send) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        while let Some(datagram) = peer.transport.poll_transmit() {
            send(datagram.local, datagram.remote, &datagram.data);
        }
        while let Some(event) = peer.transport.poll_event() {
            match event {
                transport::Event::Connected => self.events.push_back(Event::Connected(id)),
                transport::Event::Failed(why) => self.ended.push((id, Gone::Failed(why))),
                transport::Event::Disconnected => self.ended.push((id, Gone::Disconnected)),
            }
        }
        self.set_timer(id);
    }

    /// Takes those out of their rooms whose transports have ended. To tell the others can end
    /// theirs too.
    fn finish(&mut self, now: Instant, send: &mut impl Send) {
        while let Some((id, why)) = self.ended.pop() {
            if self.take_out(now, id, send) {
                self.events.push_back(Event::Gone(id, why));
            }
        }
    }

    /// Whether it was in its room until now.
    fn take_out(&mut self, now: Instant, id: PeerId, send: &mut impl Send) -> bool {
        let Some(peer) = self.peers.get_mut(&id) else {
            return false;
        };
        let Some(room) = peer.room else {
            return false;
        };
        if peer.is_known {
            // Without this, the others would wait for more of its voice.
            self.packet.clear();
            let _ = rtcp::write_receiver_report(&mut self.packet, peer.ssrc, &[]);
            let _ = rtcp::write_goodbye(&mut self.packet, &[peer.ssrc], None);
            self.pass_on(now, id, false, send);
        }

        if let Some(there) = self.rooms.get_mut(&room) {
            there.retain(|other| *other != id);
            if there.is_empty() {
                self.rooms.remove(&room);
            }
        }
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.room = None;
            peer.forget_at = Some(now + TOLD);
        }
        self.set_timer(id);
        true
    }

    fn forget(&mut self, id: PeerId) {
        let Some(peer) = self.peers.remove(&id) else {
            return;
        };
        if let Some(due) = peer.due {
            self.timers.remove(&(due, id));
        }
        self.fragments.remove(&peer.fragment);
        self.ssrcs.remove(&peer.ssrc);
        if let Some(path) = peer.path
            && self.paths.get(&path) == Some(&id)
        {
            self.paths.remove(&path);
        }
    }

    fn set_timer(&mut self, id: PeerId) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        let due = [peer.transport.poll_timeout(), peer.forget_at];
        let due = due.into_iter().flatten().min();
        if due == peer.due {
            return;
        }
        if let Some(before) = std::mem::replace(&mut peer.due, due) {
            self.timers.remove(&(before, id));
        }
        self.timers.extend(due.map(|due| (due, id)));
    }
}

impl Peer {
    /// Whether this is voice as a client of Duydaş sends it. The others get it as it is, so nothing
    /// is in it that they do not expect, and it is of the client that it says it is of.
    fn may_say(&mut self, packet: &[u8], now: Instant) -> bool {
        let is_plain = packet.first() == Some(&PLAIN) && packet.len() <= LONGEST;
        let is_voice = is_plain
            && rtp::Packet::parse(packet).is_ok_and(|it| {
                it.header.payload_type == PAYLOAD_TYPE
                    && it.header.ssrc == self.ssrc
                    && !it.payload.is_empty()
            });
        is_voice
            && PACKETS.take(1, &mut self.packets, now)
            && BYTES.take(packet.len(), &mut self.bytes, now)
    }

    /// Whether these are reports about what this client sent and heard, and not in another's name.
    fn may_report(&mut self, packet: &[u8], now: Instant) -> bool {
        let own = self.ssrc;
        let is_own = packet.len() <= LONGEST
            && rtcp::packets(packet).all(|it| match it {
                Ok(
                    rtcp::Packet::SenderReport { ssrc, .. }
                    | rtcp::Packet::ReceiverReport { ssrc, .. },
                ) => ssrc == own,
                Ok(rtcp::Packet::SourceDescription(mut chunks)) => {
                    chunks.all(|(ssrc, _)| ssrc == own)
                }
                Ok(rtcp::Packet::Goodbye { mut sources, .. }) => sources.all(|ssrc| ssrc == own),
                Ok(rtcp::Packet::Other { .. }) | Err(_) => false,
            });
        is_own && REPORTS.take(1, &mut self.reports, now)
    }
}
