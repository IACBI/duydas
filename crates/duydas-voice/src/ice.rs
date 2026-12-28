//! ICE (RFC 8445): finding the path voice takes between a client and the SFU, and keeping the
//! peer's consent to receive it (RFC 7675). ADR 0052.
//!
//! Duydaş's topology fixes the roles (RFC 8445 §6.1.1). The SFU, on a public address, runs a
//! lite agent, which is controlled: it answers checks and takes the pair the client nominates.
//! Each client runs a full agent, which controls: it checks pairs, nominates one, and then
//! keeps checking that the SFU still consents to receive. Voice is one data stream with one
//! component, RTP and RTCP sharing a port.
//!
//! Sans-IO: [`Agent`] takes packets and times, and gives packets to send, events, and the time
//! it next needs to be woken. Sockets and clocks are the caller's.

use std::collections::VecDeque;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use duydas_sys::crypto::{self, HmacSha1};

use crate::stun::{self, BINDING, Class, Message, Writer, code};

/// Ta, the pacing of new checks (RFC 8445 §14.2's default).
pub const TA: Duration = Duration::from_millis(50);

/// The retransmission timeout: RFC 8445 §14.3's floor, kept fixed, as that section lets an
/// agent choose. Its formula grows with the square of the pairs: six hosts against two would
/// take a check 142 s to fail, and a hundred pairs hours.
const RTO: Duration = Duration::from_millis(500);

/// Rc and Rm (RFC 8489 §6.2.1): a check is sent up to 7 times, and fails 16 RTOs after the
/// last, 39.5 s after the first for an RTO of 500 ms.
const SENDS: u32 = 7;
const LAST_WAIT: u32 = 16;

/// How long a full agent waits, once a pair works, for checks on better pairs to answer before
/// it nominates. Local policy (RFC 8445 §8.1.1): one RTO.
const NOMINATION_WAIT: Duration = RTO;

/// Consent checks go every 5 s, times a random factor from 0.8 to 1.2 (RFC 7675 §5.1).
const CONSENT_LEAST: Duration = Duration::from_secs(4);
const CONSENT_SPREAD: Duration = Duration::from_secs(2);

/// Consent lapses 30 s after the last answer (RFC 7675 §5.1).
const CONSENT_EXPIRY: Duration = Duration::from_secs(30);

/// Tr, after which a keepalive goes on a path nothing else was sent on (RFC 8445 §11).
const KEEPALIVE: Duration = Duration::from_secs(15);

/// How long a lite agent waits, from its creation, for a nomination: a little longer than an
/// unanswered check takes to fail.
const LITE_WAIT: Duration = Duration::from_secs(40);

/// How many of the latest checks a lite agent remembers, so that a replayed one does not pass
/// for the client still being there: 64 consent checks are 256 s or more. A recording longer
/// than that, replayed in a loop, is the transport's to catch (ADR 0052).
const HEARD: usize = 64;

/// RTP and RTCP share one component (RFC 8445 §5.1.1.1).
const COMPONENT: u32 = 1;

/// The characters ICE's credentials and foundations are made of (RFC 8839 §5.4).
const ICE_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The longest USERNAME, two username fragments and a colon (RFC 8489 §14.3).
const MAX_USERNAME: usize = 508;

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A username fragment or password outside RFC 8839's grammar, or two fragments too long
    /// to make a USERNAME together.
    Credentials,
    /// A candidate that cannot be used: no address, no port, a priority out of range, a bad
    /// foundation, or for a lite agent, two of one address family.
    Candidate,
    /// The peer's credentials and candidates were given twice.
    AlreadySet,
    /// The cryptography library failed.
    Crypto(crypto::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Credentials => f.write_str("ICE credentials outside RFC 8839's grammar"),
            Self::Candidate => f.write_str("an ICE candidate that cannot be used"),
            Self::AlreadySet => f.write_str("the peer's ICE credentials were already given"),
            Self::Crypto(error) => write!(f, "cryptography failed: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto(error) => Some(error),
            _ => None,
        }
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

/// An agent's username fragment and password, which its peer signs its checks with.
#[derive(Clone)]
pub struct Credentials {
    ufrag: String,
    password: String,
}

impl Credentials {
    /// New random credentials: a username fragment of 8 characters (48 bits) and a password of
    /// 24 (144 bits), above RFC 8445 §5.3's 24 and 128 bits.
    pub fn generate() -> Result<Self, Error> {
        let mut random = [0u8; 8 + 24];
        crypto::fill_random(&mut random)?;
        let encode = |bytes: &[u8]| -> String {
            bytes
                .iter()
                .map(|byte| char::from(ICE_CHARS[usize::from(byte & 63)]))
                .collect()
        };
        // Made apart, so that no buffer but the one wiped on drop ever holds the password.
        let made = Self {
            ufrag: encode(&random[..8]),
            password: encode(&random[8..]),
        };
        crypto::wipe(&mut random);
        Ok(made)
    }

    /// The peer's credentials, as signalled: a username fragment of 4 to 256 ICE characters
    /// and a password of 22 to 256 (RFC 8839 §5.4).
    pub fn new(ufrag: &str, password: &str) -> Result<Self, Error> {
        if !ice_chars(ufrag, 4, 256) || !ice_chars(password, 22, 256) {
            return Err(Error::Credentials);
        }
        Ok(Self {
            ufrag: ufrag.to_owned(),
            password: password.to_owned(),
        })
    }

    /// The username fragment.
    pub fn ufrag(&self) -> &str {
        &self.ufrag
    }

    /// The password. ICE's characters need nothing from OpaqueString (ADR 0051), so this is
    /// the HMAC key as it is.
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("ufrag", &self.ufrag)
            .field("password", &"<hidden>")
            .finish()
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        let mut password = std::mem::take(&mut self.password).into_bytes();
        crypto::wipe(&mut password);
    }
}

fn ice_chars(text: &str, least: usize, most: usize) -> bool {
    (least..=most).contains(&text.len()) && text.bytes().all(|byte| ICE_CHARS.contains(&byte))
}

/// The server's end of a tunnel: a connection that carries the datagrams where UDP is blocked (ADR
/// 0120). Like [`tunnel_client`] it stands for no address of a network, as `100::/64` is never
/// carried by one (RFC 6666).
pub const TUNNEL_SERVER: SocketAddr = tunnel(0);

/// The client's end of the tunnel with this number, which each tunnel of a server has to have for
/// itself.
pub const fn tunnel_client(number: u64) -> SocketAddr {
    tunnel(number.wrapping_add(1))
}

/// The number of the tunnel that this address is the client's end of.
pub fn tunnel_number(address: SocketAddr) -> Option<u64> {
    match address.ip() {
        IpAddr::V6(ip) if is_tunnel(address) => (ip.to_bits() as u64).checked_sub(1),
        _ => None,
    }
}

const fn tunnel(end: u64) -> SocketAddr {
    let ip = Ipv6Addr::from_bits((0x0100 << 112) | end as u128);
    SocketAddr::new(IpAddr::V6(ip), 9)
}

/// Whether an address is the end of a tunnel, and not one of a network.
pub fn is_tunnel(address: SocketAddr) -> bool {
    match address.ip() {
        IpAddr::V6(ip) => ip.to_bits() >> 64 == 0x0100 << 48,
        IpAddr::V4(_) => false,
    }
}

/// How a candidate was found (RFC 8445 §5.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An address of the host's own.
    Host,
    /// An address a STUN server saw the host's packets come from.
    ServerReflexive,
    /// An address the peer saw a check come from.
    PeerReflexive,
    /// An address on a TURN server, or the end of a tunnel ([`TUNNEL_SERVER`]).
    Relayed,
}

impl Kind {
    /// The type preference RFC 8445 §5.1.2.2 recommends.
    pub fn preference(self) -> u32 {
        match self {
            Self::Host => 126,
            Self::PeerReflexive => 110,
            Self::ServerReflexive => 100,
            Self::Relayed => 0,
        }
    }
}

/// A candidate, as it is signalled: component 1, over UDP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// How it was found.
    pub kind: Kind,
    /// Where it receives.
    pub address: SocketAddr,
    /// From 1 to 2³¹ − 1, the higher the better (RFC 8445 §5.1.2).
    pub priority: u32,
    /// The same for candidates found the same way from the same base IP address: 1 to 32 ICE
    /// characters (RFC 8839 §5.1).
    pub foundation: String,
}

/// A candidate's priority by RFC 8445 §5.1.2.1's formula, for component 1.
pub fn priority(kind: Kind, local_preference: u16) -> u32 {
    (kind.preference() << 24) | (u32::from(local_preference) << 8) | (256 - COMPONENT)
}

/// A pair's priority (RFC 8445 §6.1.2.3), from the controlling agent's candidate's priority
/// and the controlled agent's.
fn pair_priority(controlling: u32, controlled: u32) -> u64 {
    let (g, d) = (u64::from(controlling), u64::from(controlled));
    (g.min(d) << 32) + 2 * g.max(d) + u64::from(g > d)
}

/// Which kind of agent, which fixes its role (RFC 8445 §6.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A full agent, which controls: a client's.
    Full,
    /// A lite agent, which is controlled: the SFU's, on a public address.
    Lite,
}

/// Where ICE has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Looking for a path.
    Checking,
    /// A path is selected, and voice may go on it.
    Connected,
    /// No path was found. Final: a new attempt takes a new agent, with new credentials.
    Failed,
    /// The selected path lost the peer's consent. Final, as RFC 7675 §5.1 has these
    /// credentials never used on it again.
    Disconnected,
}

/// The two ends of a path: the local socket address to send from, and the peer's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Path {
    /// The local socket, a host candidate's address.
    pub local: SocketAddr,
    /// The peer's address.
    pub remote: SocketAddr,
}

/// A packet to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transmit {
    /// The local socket to send it from.
    pub local: SocketAddr,
    /// Where to send it.
    pub remote: SocketAddr,
    /// The STUN message.
    pub data: Vec<u8>,
}

/// Something the caller acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Voice goes on this path from now on. It comes once: the path does not change.
    Selected(Path),
    /// No path was found.
    Failed,
    /// The peer no longer consents, or no longer answers: nothing more may be sent to it.
    Disconnected,
}

/// What can be set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The most candidate pairs a full agent checks (RFC 8445 §6.1.2.5, which has it
    /// configurable). Lower-priority pairs are dropped.
    pub max_pairs: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { max_pairs: 100 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairState {
    Frozen,
    Waiting,
    InProgress,
    Succeeded,
    Failed,
}

/// A pair in the checklist: indexes of a host candidate and a remote candidate.
struct Pair {
    local: usize,
    remote: usize,
    priority: u64,
    state: PairState,
}

/// A valid pair (RFC 8445 §7.2.5.3.2): the pair data goes on, and the pair whose check found
/// it, which a nomination repeats (§8.1.1). They differ only when the peer saw the address of
/// another of the agent's hosts.
struct Valid {
    pair: usize,
    checked: usize,
    priority: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// A connectivity check on a pair, with the PRIORITY it carried.
    Check {
        pair: usize,
        nominate: bool,
        priority: u32,
    },
    /// A consent check on the selected path, sent once (RFC 7675 §5.1).
    Consent,
}

struct Transaction {
    id: [u8; 12],
    purpose: Purpose,
    path: Path,
    data: Vec<u8>,
    sent: u32,
    /// When it is sent again; none once sent for the last time, or cancelled.
    next: Option<Instant>,
    /// When it is given up: a check still running then fails.
    deadline: Instant,
}

struct Selected {
    path: Path,
    /// When the peer was last heard on it: an answer to a check for a full agent, a check for
    /// a lite one.
    heard: Instant,
    /// When something was last sent on it.
    sent: Instant,
    /// A full agent's next consent check.
    consent: Instant,
}

/// An ICE agent for one session: a client's full one, or the SFU's lite one for one client.
pub struct Agent {
    mode: Mode,
    max_pairs: usize,
    credentials: Credentials,
    key: HmacSha1,
    remote_ufrag: Option<String>,
    remote_key: Option<HmacSha1>,
    tiebreaker: u64,
    hosts: Vec<Candidate>,
    remotes: Vec<Candidate>,
    pairs: Vec<Pair>,
    valid: Vec<Valid>,
    transactions: Vec<Transaction>,
    /// The valid pair being nominated, and whether its check is still to be sent.
    nominating: Option<(usize, bool)>,
    first_valid: Option<Instant>,
    next_check: Instant,
    /// A lite agent's last moment to be nominated.
    lite_deadline: Instant,
    state: State,
    selected: Option<Selected>,
    /// A lite agent's latest checks on its selected path, by transaction id.
    heard: VecDeque<[u8; 12]>,
    /// Consent revoked from this side: checks get 403.
    revoked: bool,
    out: VecDeque<Transmit>,
    events: VecDeque<Event>,
}

impl Agent {
    /// A new agent with its own `credentials`, on `hosts`: one address per socket, the socket's
    /// own, or, behind a one-to-one NAT, the public address that reaches it. Packets for a host
    /// are passed to [`Agent::receive`] with that host as `local`.
    ///
    /// Choosing the hosts is the caller's: RFC 8445 §5.1.1.1 leaves out loopback, site-local and
    /// IPv4-compatible IPv6 addresses, and IPv4-mapped ones. A lite agent takes at most one of
    /// each address family (§5.2). Priorities go IPv6 first, with IPv4 mixed in (RFC 8421 §4),
    /// and otherwise in the order given. The end of a tunnel comes last, and beside the others.
    pub fn new(
        mode: Mode,
        credentials: Credentials,
        hosts: &[SocketAddr],
        config: Config,
        now: Instant,
    ) -> Result<Self, Error> {
        let hosts: Vec<SocketAddr> = hosts.iter().map(|&address| canonical(address)).collect();
        let unusable = |address: &SocketAddr| address.ip().is_unspecified() || address.port() == 0;
        if hosts.is_empty()
            || hosts.len() > usize::from(u16::MAX)
            || hosts.iter().any(unusable)
            || (1..hosts.len()).any(|i| hosts[..i].contains(&hosts[i]))
        {
            return Err(Error::Candidate);
        }
        let (tunnels, hosts): (Vec<_>, Vec<_>) =
            hosts.into_iter().partition(|address| is_tunnel(*address));
        let v6 = hosts.iter().filter(|address| address.is_ipv6()).count();
        if tunnels.len() > 1 || mode == Mode::Lite && (v6 > 1 || hosts.len() - v6 > 1) {
            return Err(Error::Candidate);
        }
        let mut tiebreaker = [0u8; 8];
        crypto::fill_random(&mut tiebreaker)?;
        let key = HmacSha1::new(credentials.password.as_bytes())?;
        let mut ips: Vec<IpAddr> = Vec::new();
        let hosts = intermingle(&hosts)
            .into_iter()
            .chain(tunnels)
            .enumerate()
            .map(|(rank, address)| {
                if !ips.contains(&address.ip()) {
                    ips.push(address.ip());
                }
                let foundation = ips.iter().position(|ip| *ip == address.ip()).unwrap_or(0) + 1;
                let kind = if is_tunnel(address) {
                    Kind::Relayed
                } else {
                    Kind::Host
                };
                Candidate {
                    kind,
                    address,
                    priority: priority(kind, u16::MAX - rank as u16),
                    foundation: foundation.to_string(),
                }
            })
            .collect();
        Ok(Self {
            mode,
            max_pairs: config.max_pairs,
            credentials,
            key,
            remote_ufrag: None,
            remote_key: None,
            tiebreaker: u64::from_be_bytes(tiebreaker),
            hosts,
            remotes: Vec::new(),
            pairs: Vec::new(),
            valid: Vec::new(),
            transactions: Vec::new(),
            nominating: None,
            first_valid: None,
            next_check: now,
            lite_deadline: now + LITE_WAIT,
            state: State::Checking,
            selected: None,
            heard: VecDeque::new(),
            revoked: false,
            out: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    /// Which kind of agent this is, which fixes its role.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The agent's own credentials, to signal to the peer.
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// The agent's host candidates, to signal to the peer.
    pub fn candidates(&self) -> &[Candidate] {
        &self.hosts
    }

    /// The peer's credentials and candidates, as signalled, all at once.
    ///
    /// A full agent pairs them with its own and starts checking. A lite agent learns its
    /// peer's addresses from the checks, and takes only the username fragment, so that it
    /// answers no one else's checks.
    pub fn set_remote(
        &mut self,
        credentials: &Credentials,
        candidates: &[Candidate],
        now: Instant,
    ) -> Result<(), Error> {
        if self.remote_ufrag.is_some() {
            return Err(Error::AlreadySet);
        }
        if self.credentials.ufrag.len() + 1 + credentials.ufrag.len() > MAX_USERNAME {
            return Err(Error::Credentials);
        }
        let mut remotes: Vec<Candidate> = Vec::new();
        for candidate in candidates {
            let address = canonical(candidate.address);
            if address.ip().is_unspecified()
                || address.port() == 0
                || !(1..=0x7FFF_FFFF).contains(&candidate.priority)
                || !ice_chars(&candidate.foundation, 1, 32)
            {
                return Err(Error::Candidate);
            }
            // Duplicates count once; the first is kept.
            if remotes.iter().all(|known| known.address != address) {
                remotes.push(Candidate {
                    address,
                    ..candidate.clone()
                });
            }
        }
        self.remote_ufrag = Some(credentials.ufrag.clone());
        if self.mode == Mode::Lite {
            return Ok(());
        }
        self.remote_key = Some(HmacSha1::new(credentials.password.as_bytes())?);
        self.remotes = remotes;
        self.form_checklist(now);
        self.drive(now);
        Ok(())
    }

    /// A STUN message that arrived on the socket at `local` from `remote`. Anything else, and
    /// what is not for this agent, is dropped, as STUN has it (RFC 8489 §6.3).
    pub fn receive(&mut self, now: Instant, local: SocketAddr, remote: SocketAddr, data: &[u8]) {
        // What fell due before the packet came, as an expiry, happens first: a late timer
        // must not let the packet revive what has lapsed.
        self.drive(now);
        let (local, remote) = (canonical(local), canonical(remote));
        let ended = matches!(self.state, State::Failed | State::Disconnected);
        if (ended && !self.revoked) || self.hosts.iter().all(|host| host.address != local) {
            return;
        }
        let Ok(message) = Message::parse(data) else {
            return;
        };
        if message.method() != BINDING || !message.fingerprinted() {
            return;
        }
        match message.class() {
            Class::Request => self.on_request(now, Path { local, remote }, &message),
            Class::Success | Class::Error if self.mode == Mode::Full && !ended => {
                self.on_response(now, Path { local, remote }, &message);
            }
            // Keepalives, and responses to a lite agent, which sends no requests.
            _ => {}
        }
        self.drive(now);
    }

    /// Does what is due by `now`: sends checks, retransmits, gives up, nominates, checks
    /// consent.
    pub fn handle_timeout(&mut self, now: Instant) {
        self.drive(now);
    }

    /// When [`handle_timeout`](Self::handle_timeout) is next due, if ever.
    pub fn poll_timeout(&self) -> Option<Instant> {
        // The SFU asks this for every packet that it passes on, so nothing is allocated here.
        let transactions = self.transactions.iter();
        let transactions = transactions
            .flat_map(|transaction| [transaction.next, Some(transaction.deadline)])
            .flatten()
            .min();
        let state = match (self.state, self.mode) {
            (State::Checking, Mode::Full) if self.remote_key.is_some() => {
                let has_check =
                    self.nominating.is_some_and(|(_, unsent)| unsent) || self.has_check();
                let first = self.first_valid.filter(|_| self.nominating.is_none());
                [
                    has_check.then_some(self.next_check),
                    first.map(|first| first + NOMINATION_WAIT),
                    None,
                ]
            }
            (State::Checking, Mode::Lite) => [Some(self.lite_deadline), None, None],
            (State::Connected, _) => {
                let selected = self.selected.as_ref();
                [
                    selected.map(|selected| selected.heard + CONSENT_EXPIRY),
                    selected.map(|selected| selected.sent + KEEPALIVE),
                    selected
                        .filter(|_| self.mode == Mode::Full)
                        .map(|selected| selected.consent),
                ]
            }
            _ => [None; 3],
        };
        state.into_iter().flatten().chain(transactions).min()
    }

    /// The next packet to send.
    pub fn poll_transmit(&mut self) -> Option<Transmit> {
        self.out.pop_front()
    }

    /// The next event.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Where ICE has got to.
    pub fn state(&self) -> State {
        self.state
    }

    /// Ends the peer's consent from this side (RFC 7675 §5.2): the SFU dropping a client, for
    /// one. It gives [`Event::Disconnected`]. Nothing more is sent but an authenticated 403 to
    /// each check the peer still sends, which stops it at once rather than 30 s later. Keeping
    /// the agent 6 s after this lets the client's next consent check get its 403. An agent
    /// already ended stays as it is.
    pub fn revoke(&mut self) {
        if !matches!(self.state, State::Failed | State::Disconnected) {
            self.finish(State::Disconnected);
            self.revoked = true;
        }
    }

    /// The path voice may go on: the selected one, while the peer consents.
    pub fn selected(&self) -> Option<Path> {
        match self.state {
            State::Connected => self.selected.as_ref().map(|selected| selected.path),
            _ => None,
        }
    }

    fn form_checklist(&mut self, now: Instant) {
        let mut pairs = Vec::new();
        for (local, host) in self.hosts.iter().enumerate() {
            for (remote, candidate) in self.remotes.iter().enumerate() {
                if host.address.is_ipv4() != candidate.address.is_ipv4()
                    || link_local(host.address) != link_local(candidate.address)
                    || is_tunnel(host.address) != is_tunnel(candidate.address)
                {
                    continue;
                }
                pairs.push(Pair {
                    local,
                    remote,
                    priority: pair_priority(host.priority, candidate.priority),
                    state: PairState::Frozen,
                });
            }
        }
        pairs.sort_by_key(|pair| std::cmp::Reverse(pair.priority));
        pairs.truncate(self.max_pairs);
        // For each foundation, the first pair waits and the rest stay frozen (§6.1.2.6).
        for i in 0..pairs.len() {
            if (0..i).all(|j| self.foundation(&pairs[j]) != self.foundation(&pairs[i])) {
                pairs[i].state = PairState::Waiting;
            }
        }
        self.pairs = pairs;
        self.next_check = now;
        if self.pairs.is_empty() {
            self.finish(State::Failed);
        }
    }

    fn foundation(&self, pair: &Pair) -> (&str, &str) {
        (
            &self.hosts[pair.local].foundation,
            &self.remotes[pair.remote].foundation,
        )
    }

    fn drive(&mut self, now: Instant) {
        if matches!(self.state, State::Failed | State::Disconnected) {
            return;
        }
        self.run_transactions(now);
        match self.state {
            State::Checking if self.mode == Mode::Full && self.remote_key.is_some() => {
                self.check(now);
            }
            State::Checking if self.mode == Mode::Lite && now >= self.lite_deadline => {
                self.finish(State::Failed);
            }
            State::Connected => self.keep(now),
            _ => {}
        }
    }

    /// Retransmits what is due, and gives up what has run out of time.
    fn run_transactions(&mut self, now: Instant) {
        let mut failed = Vec::new();
        let mut i = 0;
        while i < self.transactions.len() {
            let transaction = &mut self.transactions[i];
            if now >= transaction.deadline {
                let transaction = self.transactions.swap_remove(i);
                if let Purpose::Check { pair, nominate, .. } = transaction.purpose {
                    failed.push((pair, nominate));
                }
                continue;
            }
            if transaction.next.is_some_and(|next| now >= next) {
                transaction.sent += 1;
                transaction.next =
                    (transaction.sent < SENDS).then(|| now + RTO * (1 << (transaction.sent - 1)));
                let (path, data) = (transaction.path, transaction.data.clone());
                self.send(now, path, data);
            }
            i += 1;
        }
        for (pair, nominate) in failed {
            self.check_failed(pair, nominate);
        }
    }

    /// A full agent's checks: nominate when it is time, send the next check when Ta allows,
    /// and fail when nothing is left to try.
    fn check(&mut self, now: Instant) {
        if self.state != State::Checking {
            return;
        }
        if self.nominating.is_none() && !self.valid.is_empty() {
            let best = (0..self.valid.len())
                .max_by_key(|&i| self.valid[i].priority)
                .unwrap_or(0);
            let checked = self.pairs[self.valid[best].checked].priority;
            let pending_better = self.pairs.iter().any(|pair| {
                pair.priority > checked
                    && matches!(
                        pair.state,
                        PairState::Frozen | PairState::Waiting | PairState::InProgress
                    )
            });
            let waited = self
                .first_valid
                .is_some_and(|first| now >= first + NOMINATION_WAIT);
            if !pending_better || waited {
                self.nominating = Some((best, true));
            }
        }
        if now >= self.next_check {
            let next = match self.nominating {
                Some((valid, true)) => {
                    self.nominating = Some((valid, false));
                    Some((self.valid[valid].checked, true))
                }
                _ => self.next_pair().map(|pair| (pair, false)),
            };
            if let Some((pair, nominate)) = next {
                self.send_check(now, pair, nominate);
                self.next_check = now + TA;
            }
        }
        let open = self.pairs.iter().any(|pair| {
            matches!(
                pair.state,
                PairState::Frozen | PairState::Waiting | PairState::InProgress
            )
        });
        if self.state == State::Checking
            && self.valid.is_empty()
            && self.nominating.is_none()
            && !open
        {
            self.finish(State::Failed);
        }
    }

    /// Whether an ordinary check could be sent now.
    fn has_check(&self) -> bool {
        self.pairs.iter().any(|pair| match pair.state {
            PairState::Waiting => true,
            PairState::Frozen => self.unfreezable(pair),
            _ => false,
        })
    }

    fn unfreezable(&self, frozen: &Pair) -> bool {
        self.pairs.iter().all(|pair| {
            !matches!(pair.state, PairState::Waiting | PairState::InProgress)
                || self.foundation(pair) != self.foundation(frozen)
        })
    }

    /// The next ordinary check (RFC 8445 §6.1.4.2): the best waiting pair, after unfreezing,
    /// if none waits, a pair of each foundation that has none waiting or in progress.
    fn next_pair(&mut self) -> Option<usize> {
        if self
            .pairs
            .iter()
            .all(|pair| pair.state != PairState::Waiting)
        {
            for i in 0..self.pairs.len() {
                if self.pairs[i].state == PairState::Frozen && self.unfreezable(&self.pairs[i]) {
                    self.pairs[i].state = PairState::Waiting;
                }
            }
        }
        // The checklist is in order of priority.
        self.pairs
            .iter()
            .position(|pair| pair.state == PairState::Waiting)
    }

    fn send_check(&mut self, now: Instant, pair: usize, nominate: bool) {
        let host = &self.hosts[self.pairs[pair].local];
        let path = Path {
            local: host.address,
            remote: self.remotes[self.pairs[pair].remote].address,
        };
        // PRIORITY is the candidate's as if it were peer reflexive (RFC 8445 §7.1.1).
        let priority = (host.priority & 0x00FF_FFFF) | (Kind::PeerReflexive.preference() << 24);
        let Some(data) = self.request(priority, nominate) else {
            return;
        };
        if !nominate {
            self.pairs[pair].state = PairState::InProgress;
        }
        self.start(
            now,
            Purpose::Check {
                pair,
                nominate,
                priority,
            },
            path,
            data,
        );
    }

    /// A Binding request as a full agent sends it, under the peer's password, and its
    /// transaction id.
    fn request(&mut self, priority: u32, nominate: bool) -> Option<([u8; 12], Vec<u8>)> {
        let built = (|| {
            let id = stun::new_transaction()?;
            let (Some(ufrag), Some(key)) = (&self.remote_ufrag, &self.remote_key) else {
                return Err(stun::Error::Invalid);
            };
            let mut writer = Writer::new(Class::Request, BINDING, id)?;
            writer.username(&format!("{ufrag}:{}", self.credentials.ufrag))?;
            writer.priority(priority)?;
            writer.ice_controlling(self.tiebreaker)?;
            if nominate {
                writer.use_candidate()?;
            }
            Ok((id, writer.finish(Some(key))?))
        })();
        // Only the library's random generator or HMAC can fail here: nothing can be checked
        // without them.
        built
            .map_err(|_: stun::Error| self.finish(State::Failed))
            .ok()
    }

    fn start(
        &mut self,
        now: Instant,
        purpose: Purpose,
        path: Path,
        (id, data): ([u8; 12], Vec<u8>),
    ) {
        let (next, deadline) = match purpose {
            Purpose::Check { .. } => (
                Some(now + RTO),
                now + RTO * ((1 << (SENDS - 1)) - 1 + LAST_WAIT),
            ),
            Purpose::Consent => (None, now + CONSENT_EXPIRY),
        };
        self.send(now, path, data.clone());
        self.transactions.push(Transaction {
            id,
            purpose,
            path,
            data,
            sent: 1,
            next,
            deadline,
        });
    }

    fn check_failed(&mut self, pair: usize, nominate: bool) {
        if self.state != State::Checking {
            return;
        }
        self.pairs[pair].state = PairState::Failed;
        // A failed nomination fails the checklist (RFC 8445 §7.2.5.3.4).
        if nominate {
            self.finish(State::Failed);
        }
    }

    fn on_response(&mut self, now: Instant, path: Path, message: &Message<'_>) {
        let Some(at) = self
            .transactions
            .iter()
            .position(|transaction| transaction.id == message.transaction())
        else {
            return;
        };
        let Some(key) = &self.remote_key else {
            return;
        };
        // Unauthenticated responses are dropped (RFC 8489 §9.1.4); the transaction goes on.
        let Ok(response) = message.verify(key) else {
            return;
        };
        let symmetric = path == self.transactions[at].path;
        // An answer to a consent check from elsewhere is not the peer's on this path (RFC 7675
        // §5.1); the check still waits for that one.
        if !symmetric && self.transactions[at].purpose == Purpose::Consent {
            return;
        }
        let transaction = self.transactions.swap_remove(at);
        let success = response.class() == Class::Success && response.unknown_required().is_empty();
        match transaction.purpose {
            Purpose::Consent => {
                let Some(selected) = &mut self.selected else {
                    return;
                };
                if success {
                    selected.heard = now;
                } else if response.error_code() == Some(code::FORBIDDEN) {
                    // Consent revoked at once (RFC 7675 §5.2).
                    self.finish(State::Disconnected);
                }
            }
            Purpose::Check {
                pair,
                nominate,
                priority,
            } => {
                if self.state != State::Checking {
                    return;
                }
                // Role conflicts end in failure, as roles do not change (ADR 0052).
                let mapped = response.xor_mapped_address();
                match (symmetric && success, mapped) {
                    (true, Some(mapped)) => self.succeeded(now, pair, mapped, priority, nominate),
                    _ => self.check_failed(pair, nominate),
                }
            }
        }
    }

    /// A check that worked (RFC 8445 §7.2.5.3).
    fn succeeded(
        &mut self,
        now: Instant,
        pair: usize,
        mapped: SocketAddr,
        priority: u32,
        nominate: bool,
    ) {
        let remote = self.pairs[pair].remote;
        // The valid pair is the pair checked when the peer saw its own address; another pair
        // in the checklist when it saw that one's; and otherwise a pair with a peer-reflexive
        // local candidate, which sends from the checked pair's base.
        let (valid_pair, valid_priority) =
            match self.pairs.iter().position(|other| {
                self.hosts[other.local].address == mapped && other.remote == remote
            }) {
                Some(found) => (found, self.pairs[found].priority),
                None => (pair, pair_priority(priority, self.remotes[remote].priority)),
            };
        for done in [pair, valid_pair] {
            self.pairs[done].state = PairState::Succeeded;
            let foundation = self.foundation(&self.pairs[done]);
            let thawed: Vec<usize> = (0..self.pairs.len())
                .filter(|&i| {
                    self.pairs[i].state == PairState::Frozen
                        && self.foundation(&self.pairs[i]) == foundation
                })
                .collect();
            for i in thawed {
                self.pairs[i].state = PairState::Waiting;
            }
        }
        let index = match self.valid.iter().position(|valid| valid.pair == valid_pair) {
            Some(index) => index,
            None => {
                self.valid.push(Valid {
                    pair: valid_pair,
                    checked: pair,
                    priority: valid_priority,
                });
                self.valid.len() - 1
            }
        };
        self.first_valid.get_or_insert(now);
        if nominate {
            let pair = &self.pairs[self.valid[index].pair];
            let path = Path {
                local: self.hosts[pair.local].address,
                remote: self.remotes[pair.remote].address,
            };
            self.select(now, path);
        }
    }

    fn select(&mut self, now: Instant, path: Path) {
        let consent = now + consent_interval().unwrap_or(CONSENT_LEAST);
        self.selected = Some(Selected {
            path,
            heard: now,
            sent: now,
            consent,
        });
        self.state = State::Connected;
        self.events.push_back(Event::Selected(path));
        // Checks still running are cancelled (§8.1.2): not sent again, and, as the agent no
        // longer checks, not failed when they run out.
        for transaction in &mut self.transactions {
            if matches!(transaction.purpose, Purpose::Check { .. }) {
                transaction.next = None;
            }
        }
    }

    /// Consent and keepalives on the selected path.
    fn keep(&mut self, now: Instant) {
        let Some(selected) = &self.selected else {
            return;
        };
        if now >= selected.heard + CONSENT_EXPIRY {
            self.finish(State::Disconnected);
            return;
        }
        let path = selected.path;
        if self.mode == Mode::Full && now >= selected.consent {
            let local = self
                .hosts
                .iter()
                .find(|host| host.address == path.local)
                .map_or(0, |host| host.priority);
            let priority = (local & 0x00FF_FFFF) | (Kind::PeerReflexive.preference() << 24);
            let Some(request) = self.request(priority, false) else {
                return;
            };
            self.start(now, Purpose::Consent, path, request);
            let Some(interval) = consent_interval() else {
                self.finish(State::Failed);
                return;
            };
            if let Some(selected) = &mut self.selected {
                selected.consent = now + interval;
            }
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| now >= selected.sent + KEEPALIVE)
        {
            // A Binding indication with FINGERPRINT and nothing else (RFC 8445 §11).
            let indication = stun::new_transaction()
                .and_then(|id| Writer::new(Class::Indication, BINDING, id))
                .and_then(|writer| writer.finish(None));
            match indication {
                Ok(data) => self.send(now, path, data),
                Err(_) => self.finish(State::Failed),
            }
        }
    }

    /// A request, answered as RFC 8489 §6.3 and §9.1.3 and RFC 8445 §7.3 say.
    fn on_request(&mut self, now: Instant, path: Path, message: &Message<'_>) {
        let id = message.transaction();
        let Some(username) = message.username().filter(|_| message.has_integrity()) else {
            return self.reject(now, path, id, code::BAD_REQUEST, false);
        };
        if !self.ours(username) {
            return self.reject(now, path, id, code::UNAUTHENTICATED, false);
        }
        let Ok(request) = message.verify(&self.key) else {
            return self.reject(now, path, id, code::UNAUTHENTICATED, false);
        };
        if self.revoked {
            return self.reject(now, path, id, code::FORBIDDEN, true);
        }
        let unknown = request.unknown_required();
        if !unknown.is_empty() {
            let response = Writer::new(Class::Error, BINDING, id).and_then(|mut writer| {
                writer.error_code(code::UNKNOWN_ATTRIBUTE, "Unknown Attribute")?;
                writer.unknown_attributes(&unknown)?;
                writer.finish(Some(&self.key))
            });
            if let Ok(data) = response {
                self.send(now, path, data);
            }
            return;
        }
        // The roles are fixed, so this agent always keeps its own (ADR 0052).
        let conflict = match self.mode {
            Mode::Full => request.ice_controlling().is_some(),
            Mode::Lite => request.ice_controlled().is_some(),
        };
        if conflict {
            return self.reject(now, path, id, code::ROLE_CONFLICT, true);
        }
        let role = request.ice_controlling().is_some() || request.ice_controlled().is_some();
        if !role || request.priority().is_none() {
            return self.reject(now, path, id, code::BAD_REQUEST, true);
        }
        let response = Writer::new(Class::Success, BINDING, id).and_then(|mut writer| {
            writer.xor_mapped_address(path.remote)?;
            writer.finish(Some(&self.key))
        });
        let Ok(data) = response else {
            return;
        };
        self.send(now, path, data);
        if self.mode == Mode::Lite {
            self.accepted(now, path, id, request.use_candidate());
        }
    }

    /// Whether a USERNAME is this agent's fragment, then its peer's (RFC 8445 §7.3).
    fn ours(&self, username: &str) -> bool {
        let Some((own, peer)) = username.split_once(':') else {
            return false;
        };
        own == self.credentials.ufrag
            && !peer.is_empty()
            && self
                .remote_ufrag
                .as_deref()
                .is_none_or(|known| known == peer)
    }

    fn reject(&mut self, now: Instant, path: Path, id: [u8; 12], code: u16, authenticated: bool) {
        // Revoked, the agent answers only its peer, and only with 403.
        if self.revoked && code != code::FORBIDDEN {
            return;
        }
        let reason = match code {
            code::BAD_REQUEST => "Bad Request",
            code::UNAUTHENTICATED => "Unauthenticated",
            code::FORBIDDEN => "Forbidden",
            _ => "Role Conflict",
        };
        // Without integrity when the request could not be authenticated (RFC 8489 §9.1.3).
        let key = authenticated.then_some(&self.key);
        let response = Writer::new(Class::Error, BINDING, id).and_then(|mut writer| {
            writer.error_code(code, reason)?;
            writer.finish(key)
        });
        if let Ok(data) = response {
            self.send(now, path, data);
        }
    }

    /// A lite agent's accepted check. The first nomination selects its pair, and stands (RFC
    /// 8445 §7.3.2, §8.1.1, §8.2): a later one, perhaps replayed from another address, moves
    /// nothing. A check on the selected path shows the peer is still there, unless its
    /// transaction was heard before, as a replay's is.
    fn accepted(&mut self, now: Instant, path: Path, id: [u8; 12], nominated: bool) {
        match &mut self.selected {
            Some(selected) if selected.path == path => {
                if self.heard.contains(&id) {
                    return;
                }
                selected.heard = now;
            }
            None if nominated => self.select(now, path),
            _ => return,
        }
        if self.heard.len() == HEARD {
            self.heard.pop_front();
        }
        self.heard.push_back(id);
    }

    fn send(&mut self, now: Instant, path: Path, data: Vec<u8>) {
        if let Some(selected) = &mut self.selected
            && selected.path == path
        {
            selected.sent = now;
        }
        self.out.push_back(Transmit {
            local: path.local,
            remote: path.remote,
            data,
        });
    }

    /// Ends ICE: nothing more is sent, not even what was waiting to go.
    fn finish(&mut self, state: State) {
        self.state = state;
        self.transactions.clear();
        self.out.clear();
        self.events.push_back(match state {
            State::Disconnected => Event::Disconnected,
            _ => Event::Failed,
        });
    }
}

impl fmt::Debug for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Agent")
            .field("mode", &self.mode)
            .field("state", &self.state)
            .field("credentials", &self.credentials)
            .field("hosts", &self.hosts)
            .field("remotes", &self.remotes)
            .field("selected", &self.selected())
            .finish_non_exhaustive()
    }
}

/// A random interval of 4 to 6 s, for the next consent check.
fn consent_interval() -> Option<Duration> {
    let mut random = [0u8; 4];
    crypto::fill_random(&mut random).ok()?;
    let fraction = f64::from(u32::from_be_bytes(random)) / f64::from(u32::MAX);
    Some(CONSENT_LEAST + CONSENT_SPREAD.mul_f64(fraction))
}

/// An IPv4-mapped IPv6 address, as a dual-stack socket gives an IPv4 peer's, as IPv4. Native
/// IPv6 ones are kept whole: a link-local one needs its scope id to say which interface reaches
/// it.
pub fn canonical(address: SocketAddr) -> SocketAddr {
    match address {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(ip) => SocketAddr::new(IpAddr::V4(ip), v6.port()),
            None => address,
        },
        SocketAddr::V4(_) => address,
    }
}

fn link_local(address: SocketAddr) -> bool {
    match address.ip() {
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
        IpAddr::V4(_) => false,
    }
}

/// Hosts in order of preference: IPv6 first, an IPv4 one after every (N₄ + N₆) / N₄ IPv6 ones,
/// so that both families get checked early (RFC 8421 §4: two IPv4 and six IPv6 put the first
/// IPv4 one after four IPv6).
fn intermingle(hosts: &[SocketAddr]) -> Vec<SocketAddr> {
    let (v6, v4): (Vec<SocketAddr>, Vec<SocketAddr>) =
        hosts.iter().partition(|address| address.is_ipv6());
    if v4.is_empty() || v6.is_empty() {
        return hosts.to_vec();
    }
    let run = (v4.len() + v6.len()) / v4.len();
    let (mut v6, mut v4) = (v6.into_iter(), v4.into_iter());
    let mut ordered = Vec::with_capacity(hosts.len());
    loop {
        let before = ordered.len();
        ordered.extend(v6.by_ref().take(run));
        ordered.extend(v4.next());
        if ordered.len() == before {
            return ordered;
        }
    }
}

#[cfg(test)]
mod tests;
