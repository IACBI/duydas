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
use duydas_voice::media::{MAX_SOURCES, PAYLOAD_TYPE};
use duydas_voice::transport::{self, Failure, Protocol, Received, State, Transport};
use duydas_voice::{rtcp, rtp, srtp, stun};

#[cfg(test)]
mod tests;

/// A client looks after 6 s at most whether it is still wanted. One that has left is told so for
/// this long, also if the first time is lost (RFC 7675 §5.2).
const TOLD: Duration = Duration::from_secs(13);
/// How long a client has until its handshake is done. By itself, one that answers checks and nothing
/// else would keep its place for two minutes.
const CONNECT_WITHIN: Duration = Duration::from_secs(40);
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

/// So many packets may go by unheard before a client is heard again. SRTP takes a jump of 2^15 for
/// voice from before, and drops it (ADR 0050). Those that got lost on the way here are
/// not counted, so there is room for a third of them.
const UNHEARD: u32 = 20_000;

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

    /// When all that was taken is allowed again, which is `until` before this many more are taken.
    /// None if they are too many.
    fn take(self, count: usize, until: Instant, now: Instant) -> Option<Instant> {
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let after = until.max(now) + self.each * count;
        (after <= now + self.ahead).then_some(after)
    }
}

/// One client's place in one room. No other gets the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerId(u64);

#[cfg(test)]
impl PeerId {
    pub(crate) fn for_tests(number: u64) -> Self {
        Self(number)
    }
}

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
    /// It has a way to the server, and did not finish the handshake in time.
    TooSlow,
    /// It said nothing for a while, stopped, or lost its address to another one before it was
    /// connected.
    Disconnected,
    /// Its keys have protected as many packets, or the voice of as many others, as they may. With
    /// a new place it gets new ones.
    KeysSpent,
    /// It may speak again, but has said so much meanwhile that those who heard it before would take
    /// its voice for something old. With a new place it begins anew.
    TooFarAhead,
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
    /// In all rooms together.
    pub most: usize,
}

struct Peer {
    /// None once it is out of the room.
    room: Option<u64>,
    ssrc: u32,
    may_speak: bool,
    /// How much it has said that nobody heard, as it may not speak, since something of it was
    /// passed on. None if nothing was.
    unheard: Option<u32>,
    transport: Transport,
    fragment: String,
    /// The address that was found to be its own. It may have lost it to another one since.
    path: Option<Path>,
    /// Whether the others have heard of it, and are to be told when it goes.
    is_known: bool,
    /// When it is next to be looked after, as it is in [`Sfu::timers`].
    due: Option<Instant>,
    /// When it is given up, unless it is connected by then.
    connect_by: Option<Instant>,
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
    /// Those whose transport has ended, and whose room does not know yet. The last one counts.
    ended: Vec<(PeerId, Gone)>,
    events: VecDeque<Event>,
    /// These are kept, or each packet would allocate them anew.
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

/// Sends a datagram from this host to this address. IPv4 addresses are never given in IPv6, so that is
/// for whoever has one socket for both.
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
    ///
    /// If the client had a place before, it is to [`leave`](Self::leave) that one first. Until then
    /// its address belongs to the old place, and nothing comes through to the new one.
    pub fn join(
        &mut self,
        now: Instant,
        room: u64,
        client: &Credentials,
        fingerprint: &[u8; FINGERPRINT],
    ) -> Result<Place, JoinError> {
        if self.in_rooms() >= self.options.most {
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
            may_speak: true,
            unheard: None,
            transport,
            fragment,
            path: None,
            is_known: false,
            due: None,
            connect_by: Some(now + CONNECT_WITHIN),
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

    fn in_rooms(&self) -> usize {
        self.rooms.values().map(Vec::len).sum()
    }

    /// Whether this client's voice is passed on. It is from the beginning.
    pub fn set_may_speak(
        &mut self,
        now: Instant,
        id: PeerId,
        may_speak: bool,
        send: &mut impl Send,
    ) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        peer.may_speak = may_speak;
        if may_speak && peer.unheard.is_some_and(|unheard| unheard >= UNHEARD) {
            peer.transport.close(now);
            self.settle(id, send);
            self.ended.push((id, Gone::TooFarAhead));
            self.finish(now, send);
        }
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
        // As ICE knows them, also if a socket for both families gives an IPv4 address in IPv6.
        let (host, from) = (ice::canonical(host), ice::canonical(from));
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
        self.learn_path(now, id, send);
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

    /// Voice carries no name. So the address counts from which a client has sent a check with its
    /// password. That can be forged by someone who has a place too, so it is not proof that they are
    /// there. Only the handshake is.
    fn learn_path(&mut self, now: Instant, id: PeerId, send: &mut impl Send) {
        let Some(peer) = self.peers.get(&id) else {
            return;
        };
        // ICE stays with what it has chosen. Whoever has lost the address does not get it back, or
        // someone who keeps sending checks from there would take it again and again.
        if peer.path.is_some() {
            return;
        }
        let Some(path) = peer.transport.agent().selected() else {
            return;
        };
        // One client cannot take the address of another one that is connected and still there. The
        // next check looks again.
        let owner = self
            .paths
            .get(&path)
            .and_then(|owner| self.peers.get(owner));
        if owner.is_some_and(|it| it.room.is_some() && it.transport.state() == State::Connected) {
            return;
        }
        let before = self.paths.insert(path, id);
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.path = Some(path);
        }
        // The one before does not get it back. Its handshake would go on without an answer for two
        // minutes, and it can join anew at once.
        if let Some(before) = before
            && let Some(peer) = self.peers.get_mut(&before)
        {
            peer.transport.close(now);
            self.settle(before, send);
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
            let is_spent = match sent {
                Ok(path) => {
                    send(path.local, path.remote, &self.protected);
                    false
                }
                Err(transport::Error::Srtp(why)) => {
                    matches!(why, srtp::Error::TooManyStreams | srtp::Error::KeyExhausted)
                }
                Err(_) => false,
            };
            if is_spent {
                peer.transport.close(now);
            }
            self.settle(id, send);
            if is_spent {
                self.ended.push((id, Gone::KeysSpent));
            }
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
            let is_late = peer.connect_by.is_some_and(|at| at <= now)
                && peer.transport.state() == State::Connecting;
            if is_late {
                peer.connect_by = None;
                peer.transport.close(now);
            }
            self.settle(id, send);
            if is_late {
                self.ended.push((id, Gone::TooSlow));
            }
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
                transport::Event::Connected => {
                    peer.connect_by = None;
                    self.events.push_back(Event::Connected(id));
                }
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
            peer.connect_by = None;
            peer.forget_at = Some(now + TOLD);
        }
        self.set_timer(id);
        // Or someone who joins and leaves all the time would fill the memory. Whoever is forgotten too
        // early finds out by themselves.
        if self.peers.len() - self.in_rooms() > self.options.most {
            let gone = self.peers.iter();
            let gone = gone.filter_map(|(id, peer)| Some((peer.forget_at?, *id)));
            if let Some((_, first)) = gone.min() {
                self.forget(first);
            }
        }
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
        let due = [
            peer.transport.poll_timeout(),
            peer.connect_by,
            peer.forget_at,
        ];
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
        if is_voice && !self.may_speak {
            self.unheard = self.unheard.map(|unheard| unheard.saturating_add(1));
            return false;
        }
        let packets = PACKETS.take(1, self.packets, now);
        let bytes = BYTES.take(packet.len(), self.bytes, now);
        let (true, Some(packets), Some(bytes)) = (is_voice, packets, bytes) else {
            return false;
        };
        (self.packets, self.bytes) = (packets, bytes);
        self.unheard = Some(0);
        true
    }

    /// Whether this is a report as a client of Duydaş sends it, and not in another's name.
    fn may_report(&mut self, packet: &[u8], now: Instant) -> bool {
        let reports = REPORTS.take(1, self.reports, now);
        let (true, Some(reports)) = (is_report_of(self.ssrc, packet), reports) else {
            return false;
        };
        self.reports = reports;
        true
    }
}

/// Whether this is what `Media` writes: a report, then its own name, then at the end of the call a
/// goodbye. The report has to come first, as SRTCP takes the source for its keys from there. Each
/// new one takes up a place under the key of everyone who hears it, and they never get it back.
fn is_report_of(own: u32, packet: &[u8]) -> bool {
    let mut parts = rtcp::packets(packet);
    let is_report = match parts.next() {
        Some(Ok(
            rtcp::Packet::SenderReport {
                ssrc,
                reports,
                extension,
                ..
            }
            | rtcp::Packet::ReceiverReport {
                ssrc,
                reports,
                extension,
            },
        )) => ssrc == own && extension.is_empty() && reports.count() <= MAX_SOURCES,
        _ => false,
    };
    let mut next = parts.next();
    if let Some(Ok(rtcp::Packet::SourceDescription(mut chunks))) = next {
        let Some((ssrc, mut items)) = chunks.next() else {
            return false;
        };
        let is_name = items.next().is_some_and(|(kind, name)| {
            kind == rtcp::CNAME && name.iter().all(u8::is_ascii_graphic)
        });
        if ssrc != own || !is_name || items.next().is_some() || chunks.next().is_some() {
            return false;
        }
        next = parts.next();
    }
    let is_end = match next {
        None => true,
        Some(Ok(rtcp::Packet::Goodbye { sources, reason })) => {
            reason.is_none() && sources.eq([own]) && parts.next().is_none()
        }
        Some(_) => false,
    };
    is_report && is_end && !is_padded(packet)
}

/// Whether a part of these reports, which can be read, has padding.
fn is_padded(mut packet: &[u8]) -> bool {
    while let [first, _, high, low, ..] = *packet {
        if first & 0x20 != 0 {
            return true;
        }
        let length = 4 * (usize::from(u16::from_be_bytes([high, low])) + 1);
        packet = packet.get(length..).unwrap_or_default();
    }
    false
}
