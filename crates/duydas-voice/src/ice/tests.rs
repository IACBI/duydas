use std::net::SocketAddrV6;

use super::*;
use crate::testing::Rng;

// RFC 7675's and RFC 8445's numbers, written out rather than taken from the code under test.
const SECOND: Duration = Duration::from_secs(1);
/// Consent checks every 4 to 6 s, lapsing 30 s after the last answer (RFC 7675 §5.1).
const CONSENT_FIRST: Duration = Duration::from_secs(4);
const CONSENT_LAST: Duration = Duration::from_secs(6);
const CONSENT_LAPSE: Duration = Duration::from_secs(30);
/// Tr (RFC 8445 §11).
const TR: Duration = Duration::from_secs(15);

fn at(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

const CLIENT_V4: &str = "192.168.1.2:5000";
const CLIENT_V6: &str = "[2001:db8::2]:5000";
/// What the client's IPv4 host looks like from outside, when it is behind a NAT.
const NAT_V4: &str = "203.0.113.7:61000";
const SFU_V4: &str = "198.51.100.1:3478";
const SFU_V6: &str = "[2001:db8:1::1]:3478";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Client,
    Sfu,
}

struct Packet {
    at: Instant,
    to: Side,
    local: SocketAddr,
    remote: SocketAddr,
    data: Vec<u8>,
}

/// A client and the SFU, and the network between them: a delay each way, random loss, a NAT
/// in front of the client's IPv4 host if asked, and links that can be cut.
struct Net {
    start: Instant,
    now: Instant,
    client: Agent,
    sfu: Agent,
    nat: bool,
    /// Where the client has sent from behind the NAT, which it lets answers come back from.
    opened: Vec<SocketAddr>,
    delay: Duration,
    /// The delay each way over IPv6, if not the same.
    v6_delay: Option<Duration>,
    loss: f64,
    rng: Rng,
    v6_down: bool,
    /// Nothing gets through but what a tunnel carries.
    udp_down: bool,
    /// When the tunnel is there.
    tunnel_from: Duration,
    to_sfu_down: bool,
    to_client_down: bool,
    flight: Vec<Packet>,
    sent: Vec<(Duration, Side, Transmit)>,
    events: Vec<(Duration, Side, Event)>,
}

impl Net {
    fn new(client_hosts: &[&str], sfu_hosts: &[&str], nat: bool) -> Self {
        let start = Instant::now();
        let client_hosts: Vec<SocketAddr> = client_hosts.iter().map(|text| at(text)).collect();
        let sfu_hosts: Vec<SocketAddr> = sfu_hosts.iter().map(|text| at(text)).collect();
        let client = Agent::new(
            Mode::Full,
            Credentials::generate().expect("credentials"),
            &client_hosts,
            Config::default(),
            start,
        )
        .expect("a client");
        let sfu = Agent::new(
            Mode::Lite,
            Credentials::generate().expect("credentials"),
            &sfu_hosts,
            Config::default(),
            start,
        )
        .expect("an SFU");
        Self {
            start,
            now: start,
            client,
            sfu,
            nat,
            opened: Vec::new(),
            delay: Duration::from_millis(20),
            v6_delay: None,
            loss: 0.0,
            rng: Rng(1),
            v6_down: false,
            udp_down: false,
            tunnel_from: Duration::ZERO,
            to_sfu_down: false,
            to_client_down: false,
            flight: Vec::new(),
            sent: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Each side learns the other's credentials and candidates, as signalling would give them.
    fn signal(&mut self) {
        let client = self.client.credentials().clone();
        self.sfu.set_remote(&client, &[], self.now).expect("set");
        let sfu = self.sfu.credentials().clone();
        let candidates = self.sfu.candidates().to_vec();
        self.client
            .set_remote(&sfu, &candidates, self.now)
            .expect("set");
    }

    /// Nothing reaches the client from now on, not even what is on its way already.
    fn cut_client_off(&mut self) {
        self.to_client_down = true;
        self.flight.retain(|packet| packet.to != Side::Client);
    }

    fn elapsed(&self) -> Duration {
        self.now - self.start
    }

    fn collect(&mut self) {
        while let Some(transmit) = self.client.poll_transmit() {
            self.route(Side::Client, transmit);
        }
        while let Some(transmit) = self.sfu.poll_transmit() {
            self.route(Side::Sfu, transmit);
        }
        while let Some(event) = self.client.poll_event() {
            self.events.push((self.elapsed(), Side::Client, event));
        }
        while let Some(event) = self.sfu.poll_event() {
            self.events.push((self.elapsed(), Side::Sfu, event));
        }
    }

    fn route(&mut self, from: Side, transmit: Transmit) {
        self.sent.push((self.elapsed(), from, transmit.clone()));
        let lost = self.loss > 0.0 && self.rng.unit() < self.loss;
        let down = match from {
            Side::Client => self.to_sfu_down,
            Side::Sfu => self.to_client_down,
        };
        let blocked = if is_tunnel(transmit.remote) {
            self.elapsed() < self.tunnel_from
        } else {
            self.udp_down || (self.v6_down && transmit.remote.is_ipv6())
        };
        if lost || down || blocked {
            return;
        }
        let delay = match self.v6_delay {
            Some(delay) if transmit.remote.is_ipv6() => delay,
            _ => self.delay,
        };
        let packet = match from {
            Side::Client => {
                let mut source = transmit.local;
                if self.nat && source.is_ipv4() {
                    source = at(NAT_V4);
                    if !self.opened.contains(&transmit.remote) {
                        self.opened.push(transmit.remote);
                    }
                }
                Packet {
                    at: self.now + delay,
                    to: Side::Sfu,
                    local: transmit.remote,
                    remote: source,
                    data: transmit.data,
                }
            }
            Side::Sfu => {
                let mut destination = transmit.remote;
                if self.nat && destination == at(NAT_V4) {
                    if !self.opened.contains(&transmit.local) {
                        return;
                    }
                    destination = at(CLIENT_V4);
                } else if self.nat && destination.is_ipv4() {
                    return;
                }
                Packet {
                    at: self.now + delay,
                    to: Side::Client,
                    local: destination,
                    remote: transmit.local,
                    data: transmit.data,
                }
            }
        };
        self.flight.push(packet);
    }

    /// Runs the two agents and the network until `until` after the start.
    fn run(&mut self, until: Duration) {
        let until = self.start + until;
        let mut still = 0;
        for _ in 0..1_000_000 {
            self.collect();
            let next = [
                self.client.poll_timeout(),
                self.sfu.poll_timeout(),
                self.flight.iter().map(|packet| packet.at).min(),
            ]
            .into_iter()
            .flatten()
            .min();
            let Some(next) = next.filter(|&next| next <= until) else {
                self.now = until;
                return;
            };
            // An agent that keeps asking for the time it was just given never settles.
            still = if next <= self.now { still + 1 } else { 0 };
            assert!(
                still < 1000,
                "woken again and again at {:?}",
                self.elapsed()
            );
            self.now = self.now.max(next);
            let now = self.now;
            let mut due: Vec<Packet> = Vec::new();
            let mut i = 0;
            while i < self.flight.len() {
                if self.flight[i].at <= now {
                    due.push(self.flight.remove(i));
                } else {
                    i += 1;
                }
            }
            for packet in due {
                let agent = match packet.to {
                    Side::Client => &mut self.client,
                    Side::Sfu => &mut self.sfu,
                };
                agent.receive(now, packet.local, packet.remote, &packet.data);
            }
            if self.client.poll_timeout().is_some_and(|due| due <= now) {
                self.client.handle_timeout(now);
            }
            if self.sfu.poll_timeout().is_some_and(|due| due <= now) {
                self.sfu.handle_timeout(now);
            }
        }
        panic!("the agents never settled");
    }

    fn first(&self, side: Side, event: Event) -> Option<Duration> {
        self.events
            .iter()
            .find(|(_, from, seen)| *from == side && *seen == event)
            .map(|(time, ..)| *time)
    }

    /// The requests a side sent, and whether each nominates.
    fn requests(&self, side: Side) -> Vec<(Duration, Transmit, bool)> {
        let password = match side {
            Side::Client => self.sfu.credentials().password(),
            Side::Sfu => self.client.credentials().password(),
        };
        let key = HmacSha1::new(password.as_bytes()).expect("a key");
        self.sent
            .iter()
            .filter(|(_, from, _)| *from == side)
            .filter_map(|(time, _, transmit)| {
                let message = Message::parse(&transmit.data).ok()?;
                let nominates = message
                    .verify(&key)
                    .is_ok_and(|request| request.use_candidate());
                (message.class() == Class::Request).then(|| (*time, transmit.clone(), nominates))
            })
            .collect()
    }
}

fn path(local: &str, remote: &str) -> Path {
    Path {
        local: at(local),
        remote: at(remote),
    }
}

#[test]
fn priorities_follow_rfc_8445s_formula() {
    assert_eq!(priority(Kind::Host, 65535), 2_130_706_431);
    assert_eq!(priority(Kind::PeerReflexive, 65535), 1_862_270_975);
    assert_eq!(priority(Kind::ServerReflexive, 0), 1_677_721_855);
    assert_eq!(priority(Kind::Relayed, 1), 511);
    // 2³² MIN(G, D) + 2 MAX(G, D) + (G > D ? 1 : 0).
    assert_eq!(pair_priority(2, 1), (1 << 32) + 4 + 1);
    assert_eq!(pair_priority(1, 2), (1 << 32) + 4);
    assert_eq!(pair_priority(7, 7), (7 << 32) + 14);
    let most: u32 = 0x7FFF_FFFF;
    let wide = u64::from(most);
    assert_eq!(pair_priority(most, most), (wide << 32) + 2 * wide);
}

#[test]
fn hosts_go_ipv6_first_with_ipv4_mixed_in() {
    let mut hosts: Vec<SocketAddr> = (1..=6)
        .map(|i| at(&format!("[2001:db8::{i}]:5000")))
        .collect();
    hosts.insert(2, at("192.0.2.1:5000"));
    hosts.push(at("192.0.2.2:5000"));
    let agent = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &hosts,
        Config::default(),
        Instant::now(),
    )
    .expect("an agent");
    let families: String = agent
        .candidates()
        .iter()
        .map(|candidate| {
            if candidate.address.is_ipv6() {
                '6'
            } else {
                '4'
            }
        })
        .collect();
    // RFC 8421 §4: with two IPv4 and six IPv6, an IPv4 one after four IPv6.
    assert_eq!(families, "66664664");
    let order: Vec<SocketAddr> = agent.candidates().iter().map(|c| c.address).collect();
    assert_eq!(order[0], at("[2001:db8::1]:5000"));
    assert_eq!(order[4], at("192.0.2.1:5000"));
    for (rank, candidate) in agent.candidates().iter().enumerate() {
        assert_eq!(candidate.kind, Kind::Host);
        assert_eq!(
            candidate.priority,
            priority(Kind::Host, 65535 - rank as u16)
        );
    }
    // One family, in the order given; the same IP address, the same foundation.
    let agent = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[
            at("192.0.2.1:5000"),
            at("192.0.2.2:5000"),
            at("192.0.2.1:5001"),
        ],
        Config::default(),
        Instant::now(),
    )
    .expect("an agent");
    let foundations: Vec<&str> = agent
        .candidates()
        .iter()
        .map(|candidate| candidate.foundation.as_str())
        .collect();
    assert_eq!(foundations, ["1", "2", "1"]);
    assert_eq!(
        intermingle(&[
            at("[::1]:1"),
            at("192.0.2.1:1"),
            at("192.0.2.2:1"),
            at("192.0.2.3:1")
        ])
        .iter()
        .map(|address| address.is_ipv6())
        .collect::<Vec<_>>(),
        [true, false, false, false]
    );
}

#[test]
fn credentials_follow_rfc_8839() {
    let a = Credentials::generate().expect("credentials");
    let b = Credentials::generate().expect("credentials");
    assert_eq!((a.ufrag().len(), a.password().len()), (8, 24));
    assert!(ice_chars(a.ufrag(), 4, 256) && ice_chars(a.password(), 22, 256));
    assert_ne!((a.ufrag(), a.password()), (b.ufrag(), b.password()));
    // Six bits a character: all 64 turn up in 6,400 of them, but for a chance of about e⁻¹⁰⁰.
    let mut seen = [false; 256];
    for _ in 0..200 {
        let made = Credentials::generate().expect("credentials");
        for byte in made.ufrag().bytes().chain(made.password().bytes()) {
            seen[usize::from(byte)] = true;
        }
    }
    assert!(ICE_CHARS.iter().all(|&byte| seen[usize::from(byte)]));
    assert!(Credentials::new("abcd", &"p".repeat(22)).is_ok());
    assert!(Credentials::new(&"u".repeat(256), &"p+/9".repeat(64)).is_ok());
    for (ufrag, password) in [
        ("abc", "p".repeat(22)),
        (&"u".repeat(257) as &str, "p".repeat(22)),
        ("abcd", "p".repeat(21)),
        ("abcd", "p".repeat(257)),
        ("ab:d", "p".repeat(22)),
        ("abcd", format!("{}=", "p".repeat(22))),
        ("abçd", "p".repeat(22)),
    ] {
        assert_eq!(
            Credentials::new(ufrag, &password).err(),
            Some(Error::Credentials),
            "{ufrag}"
        );
    }
    let shown = format!("{a:?}");
    assert!(
        shown.contains(a.ufrag()) && !shown.contains(a.password()),
        "{shown}"
    );
}

#[test]
fn unusable_hosts_and_candidates_are_refused() {
    let new = |mode, hosts: &[&str]| {
        let hosts: Vec<SocketAddr> = hosts.iter().map(|text| at(text)).collect();
        Agent::new(
            mode,
            Credentials::generate().expect("credentials"),
            &hosts,
            Config::default(),
            Instant::now(),
        )
        .err()
    };
    for hosts in [
        &[][..],
        &["0.0.0.0:5000"],
        &["[::]:5000"],
        &["192.0.2.1:0"],
        &["192.0.2.1:5000", "192.0.2.1:5000"],
        // The same address, once mapped.
        &["192.0.2.1:5000", "[::ffff:192.0.2.1]:5000"],
    ] {
        assert_eq!(new(Mode::Full, hosts), Some(Error::Candidate), "{hosts:?}");
    }
    assert_eq!(
        new(Mode::Lite, &["192.0.2.1:5000", "192.0.2.2:5000"]),
        Some(Error::Candidate)
    );
    let both = ["192.0.2.1:5000", "[2001:db8::1]:5000"];
    assert_eq!(new(Mode::Lite, &both), None);
    // The end of a tunnel comes beside them, and there is only one.
    let tunnels = [TUNNEL_SERVER, tunnel_client(7)].map(|it| it.to_string());
    let [server, client] = tunnels.each_ref().map(|it| &**it);
    assert_eq!(new(Mode::Lite, &[both[0], both[1], server]), None);
    for mode in [Mode::Lite, Mode::Full] {
        assert_eq!(new(mode, &[server, client]), Some(Error::Candidate));
    }

    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    let sfu = net.sfu.credentials().clone();
    let good = net.sfu.candidates()[0].clone();
    for bad in [
        Candidate {
            priority: 0,
            ..good.clone()
        },
        Candidate {
            priority: 1 << 31,
            ..good.clone()
        },
        Candidate {
            foundation: String::new(),
            ..good.clone()
        },
        Candidate {
            foundation: "f".repeat(33),
            ..good.clone()
        },
        Candidate {
            foundation: "a b".into(),
            ..good.clone()
        },
        Candidate {
            address: at("198.51.100.1:0"),
            ..good.clone()
        },
        Candidate {
            address: at("0.0.0.0:3478"),
            ..good.clone()
        },
    ] {
        assert_eq!(
            net.client
                .set_remote(&sfu, std::slice::from_ref(&bad), net.now),
            Err(Error::Candidate),
            "{bad:?}"
        );
    }
    net.client
        .set_remote(&sfu, std::slice::from_ref(&good), net.now)
        .expect("set");
    assert_eq!(
        net.client.set_remote(&sfu, &[good], net.now),
        Err(Error::AlreadySet)
    );

    // Two username fragments too long to make a USERNAME together.
    let long = Credentials::new(&"u".repeat(256), &"p".repeat(22)).expect("credentials");
    let mut agent = Agent::new(
        Mode::Full,
        long.clone(),
        &[at(CLIENT_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("an agent");
    assert_eq!(
        agent.set_remote(&long, &[], Instant::now()),
        Err(Error::Credentials)
    );
}

#[test]
fn it_connects_directly() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    assert_eq!(net.client.state(), State::Checking);
    assert_eq!(net.client.selected(), None);
    net.signal();
    net.run(Duration::from_secs(1));
    let expected = path(CLIENT_V4, SFU_V4);
    assert_eq!(net.client.state(), State::Connected);
    assert_eq!(net.client.selected(), Some(expected));
    assert_eq!(net.sfu.selected(), Some(path(SFU_V4, CLIENT_V4)));
    // One check, a round trip of 40 ms, then its nomination at the next Ta, and its round trip.
    let connected = net
        .first(Side::Client, Event::Selected(expected))
        .expect("selected");
    assert_eq!(connected, TA + Duration::from_millis(40));
    assert_eq!(
        net.first(Side::Sfu, Event::Selected(path(SFU_V4, CLIENT_V4))),
        Some(TA + Duration::from_millis(20))
    );
    // Without a NAT, the valid pair is the pair checked, at its own priority.
    assert_eq!(net.client.valid.len(), 1);
    assert_eq!(net.client.valid[0].priority, net.client.pairs[0].priority);
    let requests = net.requests(Side::Client);
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests.iter().filter(|(.., nominates)| *nominates).count(),
        1
    );
    assert!(net.requests(Side::Sfu).is_empty());
}

#[test]
fn it_connects_through_a_nat() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], true);
    net.signal();
    net.run(Duration::from_secs(1));
    // The client sends from its host; the SFU sees the NAT's address, and answers there.
    assert_eq!(net.client.selected(), Some(path(CLIENT_V4, SFU_V4)));
    assert_eq!(net.sfu.selected(), Some(path(SFU_V4, NAT_V4)));
    // The valid pair has a peer-reflexive local candidate, priced at the PRIORITY sent.
    let client = &net.client;
    assert_eq!(client.valid.len(), 1);
    let sent = priority(Kind::PeerReflexive, 65535);
    assert_eq!(
        client.valid[0].priority,
        pair_priority(sent, client.remotes[0].priority)
    );
}

#[test]
fn ipv6_is_preferred_and_ipv4_is_the_fallback() {
    let mut net = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
    net.signal();
    net.run(Duration::from_secs(1));
    assert_eq!(net.client.selected(), Some(path(CLIENT_V6, SFU_V6)));
    assert_eq!(net.sfu.selected(), Some(path(SFU_V6, CLIENT_V6)));

    let mut net = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
    net.v6_down = true;
    net.signal();
    net.run(Duration::from_secs(2));
    assert_eq!(net.client.selected(), Some(path(CLIENT_V4, SFU_V4)));
    // IPv4 works from 90 ms, and is nominated once IPv6 has had its wait.
    let connected = net
        .first(Side::Client, Event::Selected(path(CLIENT_V4, SFU_V4)))
        .expect("selected");
    assert_eq!(connected, Duration::from_millis(90 + 500 + 40));
    // The IPv6 check, cancelled, goes no more: from then on only consent checks, on the path.
    net.run(Duration::from_secs(20));
    let after: Vec<Transmit> = net
        .requests(Side::Client)
        .into_iter()
        .filter(|(time, ..)| *time > connected)
        .map(|(_, transmit, _)| transmit)
        .collect();
    assert!(after.len() >= 3);
    assert!(after.iter().all(|transmit| transmit.remote == at(SFU_V4)));
}

#[test]
fn checks_are_paced_by_ta_and_frozen_by_foundation() {
    // Three hosts, two on one IP address: their pairs share a foundation, and the second waits
    // frozen until the first is done.
    let mut net = Net::new(
        &[CLIENT_V4, "192.168.1.2:5001", "192.168.7.9:5000"],
        &[SFU_V4],
        false,
    );
    net.to_sfu_down = true;
    net.signal();
    net.run(Duration::from_secs(45));
    let firsts: Vec<(Duration, SocketAddr)> = {
        let mut seen: Vec<[u8; 12]> = Vec::new();
        net.requests(Side::Client)
            .into_iter()
            .filter_map(|(time, transmit, _)| {
                let id = Message::parse(&transmit.data).ok()?.transaction();
                (!seen.contains(&id)).then(|| {
                    seen.push(id);
                    (time, transmit.local)
                })
            })
            .collect()
    };
    assert_eq!(firsts.len(), 3);
    assert_eq!(firsts[0], (Duration::ZERO, at(CLIENT_V4)));
    assert_eq!(firsts[1], (TA, at("192.168.7.9:5000")));
    // Unfrozen when the first pair of its foundation failed, 39.5 s on.
    assert_eq!(
        firsts[2],
        (Duration::from_millis(39_500), at("192.168.1.2:5001"))
    );
    for pair in firsts.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= TA);
    }
}

#[test]
fn a_check_is_sent_seven_times_and_fails_after_39_5_s() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    net.to_sfu_down = true;
    net.signal();
    net.run(Duration::from_secs(60));
    let times: Vec<u64> = net
        .requests(Side::Client)
        .iter()
        .map(|(time, ..)| time.as_millis() as u64)
        .collect();
    assert_eq!(times, [0, 500, 1500, 3500, 7500, 15_500, 31_500]);
    assert_eq!(net.client.state(), State::Failed);
    assert_eq!(
        net.first(Side::Client, Event::Failed),
        Some(Duration::from_millis(39_500))
    );
    assert_eq!(net.client.poll_timeout(), None);
    // The SFU, never nominated, gives up at 40 s.
    assert_eq!(net.first(Side::Sfu, Event::Failed), Some(40 * SECOND));
    assert_eq!(net.sfu.state(), State::Failed);
}

#[test]
fn it_connects_through_heavy_loss() {
    for seed in 0..40 {
        let mut net = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
        net.loss = 0.2;
        net.rng = Rng(seed);
        net.signal();
        net.run(Duration::from_secs(40));
        assert_eq!(net.client.state(), State::Connected, "seed {seed}");
        let path = net.client.selected().expect("a path");
        let seen = net.sfu.selected().expect("a path");
        assert_eq!(path.remote, seen.local, "seed {seed}");
    }
}

#[test]
fn consent_is_kept_and_then_lost() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], true);
    net.signal();
    net.run(Duration::from_secs(120));
    assert_eq!(net.client.state(), State::Connected);
    assert_eq!(net.sfu.state(), State::Connected);
    let consent: Vec<Duration> = net
        .requests(Side::Client)
        .iter()
        .skip(2)
        .map(|(time, ..)| *time)
        .collect();
    assert!(consent.len() >= 19, "{}", consent.len());
    for pair in consent.windows(2) {
        let gap = pair[1] - pair[0];
        assert!((CONSENT_FIRST..=CONSENT_LAST).contains(&gap), "{gap:?}");
    }
    // Consent checks are ICE checks: they carry the PRIORITY a peer-reflexive candidate would
    // have, the controlling role, and no nomination.
    let key = HmacSha1::new(net.sfu.credentials().password().as_bytes()).expect("a key");
    for (_, transmit, nominates) in net.requests(Side::Client).iter().skip(2) {
        let message = Message::parse(&transmit.data).expect("a request");
        let request = message.verify(&key).expect("verified");
        assert_eq!(
            request.priority(),
            Some(priority(Kind::PeerReflexive, 65535))
        );
        assert!(request.ice_controlling().is_some() && !nominates);
    }
    // Consent checks keep the NAT open, and no keepalives are needed.
    assert!(net.sent.iter().all(|(_, _, transmit)| {
        Message::parse(&transmit.data).is_ok_and(|message| message.class() != Class::Indication)
    }));

    net.cut_client_off();
    let cut = net.elapsed();
    net.run(Duration::from_secs(200));
    assert_eq!(net.client.state(), State::Disconnected);
    assert_eq!(net.client.selected(), None);
    let lost = net.first(Side::Client, Event::Disconnected).expect("lost");
    // 30 s after the last answer, which came within one consent interval of the cut.
    assert!(lost >= cut + CONSENT_LAPSE - CONSENT_LAST, "{lost:?}");
    assert!(lost <= cut + CONSENT_LAPSE, "{lost:?}");
    // Nothing more goes out.
    assert!(
        net.sent
            .iter()
            .all(|(time, from, _)| *from != Side::Client || *time <= lost)
    );
    assert_eq!(net.client.poll_timeout(), None);
    // The SFU still hears the client's checks until it stops; it is the client that left.
    assert_eq!(net.sfu.state(), State::Disconnected);
}

#[test]
fn the_sfu_keeps_its_path_alive_and_lets_a_silent_client_go() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    net.signal();
    net.run(Duration::from_secs(1));
    net.to_sfu_down = true;
    let cut = net.elapsed();
    net.run(Duration::from_secs(60));
    let heard = cut.saturating_sub(CONSENT_LAST);
    let lost = net.first(Side::Sfu, Event::Disconnected).expect("lost");
    assert!(
        lost >= heard + CONSENT_LAPSE && lost <= cut + CONSENT_LAPSE,
        "{lost:?}"
    );
    // With nothing to answer, it sent one keepalive, 15 s after its last answer.
    let indications: Vec<Duration> = net
        .sent
        .iter()
        .filter(|(_, from, transmit)| {
            *from == Side::Sfu
                && Message::parse(&transmit.data)
                    .is_ok_and(|message| message.class() == Class::Indication)
        })
        .map(|(time, ..)| *time)
        .collect();
    assert_eq!(indications.len(), 1);
    let answered = net
        .sent
        .iter()
        .filter(|(time, from, _)| *from == Side::Sfu && *time < indications[0])
        .map(|(time, ..)| *time)
        .max()
        .expect("an answer");
    assert_eq!(indications[0], answered + TR);
    let data = &net
        .sent
        .iter()
        .find(|(time, ..)| *time == indications[0])
        .expect("sent")
        .2
        .data;
    // A header and FINGERPRINT, and nothing else.
    assert_eq!(data.len(), stun::HEADER + 8);
}

/// A request to `agent`, from a peer with `ufrag`, signed with `password`.
fn request_to(
    agent: &Agent,
    peer: &str,
    password: Option<&str>,
    build: impl FnOnce(&mut Writer),
) -> Vec<u8> {
    let mut writer = Writer::new(
        Class::Request,
        BINDING,
        stun::new_transaction().expect("an id"),
    )
    .expect("a writer");
    writer
        .username(&format!("{}:{peer}", agent.credentials().ufrag()))
        .expect("fits");
    build(&mut writer);
    let key = password.map(|password| HmacSha1::new(password.as_bytes()).expect("a key"));
    writer.finish(key.as_ref()).expect("a message")
}

fn answer(agent: &mut Agent, local: &str, remote: &str, data: &[u8]) -> Vec<Transmit> {
    answer_at(agent, Instant::now(), local, remote, data)
}

fn answer_at(
    agent: &mut Agent,
    now: Instant,
    local: &str,
    remote: &str,
    data: &[u8],
) -> Vec<Transmit> {
    agent.receive(now, at(local), at(remote), data);
    std::iter::from_fn(|| agent.poll_transmit()).collect()
}

/// `data` with its FINGERPRINT taken off, and the header's length to match.
fn unfingerprinted(data: &[u8]) -> Vec<u8> {
    let mut data = data[..data.len() - 8].to_vec();
    let length = (data.len() - stun::HEADER) as u16;
    data[2..4].copy_from_slice(&length.to_be_bytes());
    data
}

/// A password that is not the agent's.
fn another_password() -> String {
    Credentials::generate()
        .expect("credentials")
        .password()
        .to_owned()
}

fn lite() -> Agent {
    Agent::new(
        Mode::Lite,
        Credentials::generate().expect("credentials"),
        &[at(SFU_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("an SFU")
}

#[test]
fn requests_are_answered_as_rfc_8489_says() {
    let mut sfu = lite();
    let password = sfu.credentials().password().to_owned();
    let key = HmacSha1::new(password.as_bytes()).expect("a key");
    let check = |writer: &mut Writer| {
        writer
            .priority(priority(Kind::PeerReflexive, 65535))
            .expect("fits");
        writer.ice_controlling(7).expect("fits");
    };

    let good = request_to(&sfu, "peer", Some(&password), check);
    let answers = answer(&mut sfu, SFU_V4, NAT_V4, &good);
    assert_eq!(answers.len(), 1);
    assert_eq!(
        (answers[0].local, answers[0].remote),
        (at(SFU_V4), at(NAT_V4))
    );
    let message = Message::parse(&answers[0].data).expect("a response");
    let response = message.verify(&key).expect("verified");
    assert_eq!(response.class(), Class::Success);
    assert_eq!(
        response.transaction(),
        Message::parse(&good).expect("a request").transaction()
    );
    assert_eq!(response.xor_mapped_address(), Some(at(NAT_V4)));
    // No SOFTWARE, so as not to tell which version answers.
    assert_eq!(response.software(), None);

    let error = |agent: &mut Agent, data: &[u8]| -> (u16, bool) {
        let answers = answer(agent, SFU_V4, NAT_V4, data);
        assert_eq!(answers.len(), 1);
        let message = Message::parse(&answers[0].data).expect("a response");
        assert!(message.fingerprinted());
        match message.verify(&key) {
            Ok(response) => (response.error_code().expect("an error"), true),
            Err(_) => {
                assert!(!message.has_integrity());
                let raw = &answers[0].data;
                let at = stun::HEADER + 4;
                (
                    u16::from(raw[at + 2] & 7) * 100 + u16::from(raw[at + 3]),
                    false,
                )
            }
        }
    };
    let cases: Vec<(&str, Vec<u8>, (u16, bool))> = vec![
        (
            "no MESSAGE-INTEGRITY",
            request_to(&sfu, "peer", None, check),
            (400, false),
        ),
        (
            "no USERNAME",
            {
                let mut writer = Writer::new(Class::Request, BINDING, [1; 12]).expect("a writer");
                check(&mut writer);
                writer.finish(Some(&key)).expect("a message")
            },
            (400, false),
        ),
        (
            "another agent's fragment",
            {
                let mut writer = Writer::new(Class::Request, BINDING, [2; 12]).expect("a writer");
                writer.username("someone:peer").expect("fits");
                check(&mut writer);
                writer.finish(Some(&key)).expect("a message")
            },
            (401, false),
        ),
        (
            "no peer fragment",
            {
                let mut writer = Writer::new(Class::Request, BINDING, [3; 12]).expect("a writer");
                writer
                    .username(&format!("{}:", sfu.credentials().ufrag()))
                    .expect("fits");
                check(&mut writer);
                writer.finish(Some(&key)).expect("a message")
            },
            (401, false),
        ),
        (
            "the wrong password",
            request_to(&sfu, "peer", Some(&another_password()), check),
            (401, false),
        ),
        (
            "an attribute to understand",
            request_to(&sfu, "peer", Some(&password), |writer| {
                check(writer);
                writer.attribute(0x7001, b"x").expect("fits");
            }),
            (420, true),
        ),
        (
            "the controlled role",
            request_to(&sfu, "peer", Some(&password), |writer| {
                writer.priority(1).expect("fits");
                writer.ice_controlled(7).expect("fits");
            }),
            (487, true),
        ),
        (
            "no PRIORITY",
            request_to(&sfu, "peer", Some(&password), |writer| {
                writer.ice_controlling(7).expect("fits");
            }),
            (400, true),
        ),
        (
            "no role",
            request_to(&sfu, "peer", Some(&password), |writer| {
                writer.priority(1).expect("fits");
            }),
            (400, true),
        ),
    ];
    for (name, data, expected) in cases {
        assert_eq!(error(&mut sfu, &data), expected, "{name}");
    }
    let data = request_to(&sfu, "peer", Some(&password), |writer| {
        check(writer);
        writer.attribute(0x7001, b"x").expect("fits");
        writer.attribute(0x7002, b"y").expect("fits");
    });
    let answers = answer(&mut sfu, SFU_V4, NAT_V4, &data);
    let message = Message::parse(&answers[0].data).expect("a response");
    let unknown: Vec<u16> = message
        .verify(&key)
        .expect("verified")
        .unknown_attributes()
        .collect();
    assert_eq!(unknown, [0x7001, 0x7002]);

    // Dropped without an answer: no FINGERPRINT, an indication, a response, another method,
    // another socket's address, and what is not STUN.
    let mut unfingerprinted = good.clone();
    unfingerprinted.truncate(unfingerprinted.len() - 8);
    let length = (unfingerprinted.len() - stun::HEADER) as u16;
    unfingerprinted[2..4].copy_from_slice(&length.to_be_bytes());
    let other_method = {
        let mut writer = Writer::new(Class::Request, 0x003, [6; 12]).expect("a writer");
        writer
            .username(&format!("{}:peer", sfu.credentials().ufrag()))
            .expect("fits");
        check(&mut writer);
        writer.finish(Some(&key)).expect("a message")
    };
    for (name, data, local) in [
        ("no FINGERPRINT", unfingerprinted, SFU_V4),
        (
            "an indication",
            {
                Writer::new(Class::Indication, BINDING, [4; 12])
                    .expect("a writer")
                    .finish(None)
                    .expect("a message")
            },
            SFU_V4,
        ),
        (
            "a response",
            {
                Writer::new(Class::Success, BINDING, [5; 12])
                    .expect("a writer")
                    .finish(Some(&key))
                    .expect("a message")
            },
            SFU_V4,
        ),
        ("another method", other_method, SFU_V4),
        ("another socket", good.clone(), "198.51.100.2:3478"),
        (
            "RTP",
            vec![0x80, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1],
            SFU_V4,
        ),
    ] {
        assert!(answer(&mut sfu, local, NAT_V4, &data).is_empty(), "{name}");
    }

    // A dual-stack socket's IPv4-mapped addresses are IPv4 ones.
    let answers = answer(
        &mut sfu,
        "[::ffff:198.51.100.1]:3478",
        "[::ffff:203.0.113.7]:61000",
        &good,
    );
    assert_eq!(
        (answers[0].local, answers[0].remote),
        (at(SFU_V4), at(NAT_V4))
    );
    let message = Message::parse(&answers[0].data).expect("a response");
    let mapped = message.verify(&key).expect("verified").xor_mapped_address();
    assert_eq!(mapped, Some(at(NAT_V4)));

    // Once the peer is known, its fragment must match.
    let peer = Credentials::new("peer", &"p".repeat(22)).expect("credentials");
    sfu.set_remote(&peer, &[], Instant::now()).expect("set");
    assert!(answer(&mut sfu, SFU_V4, NAT_V4, &good).len() == 1);
    let stranger = request_to(&sfu, "stranger", Some(&password), check);
    assert_eq!(error(&mut sfu, &stranger), (401, false));

    // A full agent answers too, and keeps its controlling role.
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(SFU_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    let password = client.credentials().password().to_owned();
    let key = HmacSha1::new(password.as_bytes()).expect("a key");
    let conflict = request_to(&client, "peer", Some(&password), check);
    let answers = answer(&mut client, SFU_V4, NAT_V4, &conflict);
    let message = Message::parse(&answers[0].data).expect("a response");
    assert_eq!(
        message.verify(&key).expect("verified").error_code(),
        Some(487)
    );
    let controlled = request_to(&client, "peer", Some(&password), |writer| {
        writer.priority(1).expect("fits");
        writer.ice_controlled(7).expect("fits");
        writer.use_candidate().expect("fits");
    });
    let answers = answer(&mut client, SFU_V4, NAT_V4, &controlled);
    let message = Message::parse(&answers[0].data).expect("a response");
    assert_eq!(
        message.verify(&key).expect("verified").class(),
        Class::Success
    );
    // A full agent is never nominated.
    assert_eq!(client.state(), State::Checking);
}

#[test]
fn the_sfus_first_nomination_stands() {
    // Dual stack, as the SFU will be: a replay could come in over either family.
    let mut sfu = Agent::new(
        Mode::Lite,
        Credentials::generate().expect("credentials"),
        &[at(SFU_V4), at(SFU_V6)],
        Config::default(),
        Instant::now(),
    )
    .expect("an SFU");
    let password = sfu.credentials().password().to_owned();
    let nominate = |sfu: &Agent, priority: u32| {
        request_to(sfu, "peer", Some(&password), |writer| {
            writer.priority(priority).expect("fits");
            writer.ice_controlling(7).expect("fits");
            writer.use_candidate().expect("fits");
        })
    };
    let first = "203.0.113.7:1000";
    // A check without USE-CANDIDATE selects nothing.
    let plain = request_to(&sfu, "peer", Some(&password), |writer| {
        writer.priority(1_000_000_000).expect("fits");
        writer.ice_controlling(7).expect("fits");
    });
    answer(&mut sfu, SFU_V4, first, &plain);
    assert_eq!(sfu.selected(), None);
    let nomination = nominate(&sfu, 100);
    answer(&mut sfu, SFU_V4, first, &nomination);
    assert_eq!(sfu.selected(), Some(path(SFU_V4, first)));
    // The same nomination again, sent again by the client or replayed from elsewhere, and a
    // better one from elsewhere: answered, but the path stays, and no event comes.
    for (data, from) in [
        (nomination.clone(), first),
        (nomination.clone(), "[2001:db8:dead::1]:9"),
        (nomination, "203.0.113.66:2000"),
        (nominate(&sfu, 2_000_000_000), "203.0.113.66:2000"),
    ] {
        let local = if from.starts_with('[') {
            SFU_V6
        } else {
            SFU_V4
        };
        assert_eq!(answer(&mut sfu, local, from, &data).len(), 1, "{from}");
        assert_eq!(sfu.selected(), Some(path(SFU_V4, first)), "{from}");
    }
    let events: Vec<Event> = std::iter::from_fn(|| sfu.poll_event()).collect();
    assert_eq!(events, [Event::Selected(path(SFU_V4, first))]);
}

/// Builds a response to a check, under a password.
type Respond = Box<dyn Fn(&Transmit, &str) -> Vec<u8>>;

/// A client with one pair, its first check sent, and the SFU's password.
fn checking() -> (Agent, Transmit, String) {
    let sfu = lite();
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    client
        .set_remote(sfu.credentials(), sfu.candidates(), Instant::now())
        .expect("set");
    let check = client.poll_transmit().expect("a check");
    (client, check, sfu.credentials().password().to_owned())
}

fn respond(check: &Transmit, password: &str, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let id = Message::parse(&check.data).expect("a check").transaction();
    let mut writer = Writer::new(Class::Success, BINDING, id).expect("a writer");
    build(&mut writer);
    let key = HmacSha1::new(password.as_bytes()).expect("a key");
    writer.finish(Some(&key)).expect("a message")
}

#[test]
fn responses_are_checked() {
    let mapped = |writer: &mut Writer| {
        writer.xor_mapped_address(at(NAT_V4)).expect("fits");
    };
    // Dropped, and the check goes on: another password, another transaction, a response to
    // another socket, a response without FINGERPRINT.
    let (mut client, check, password) = checking();
    let unanswered = client.poll_timeout();
    for (data, local) in [
        (respond(&check, &another_password(), mapped), CLIENT_V4),
        (
            {
                let mut writer = Writer::new(Class::Success, BINDING, [9; 12]).expect("a writer");
                mapped(&mut writer);
                writer
                    .finish(Some(&HmacSha1::new(password.as_bytes()).expect("a key")))
                    .expect("a message")
            },
            CLIENT_V4,
        ),
        (respond(&check, &password, mapped), "192.168.1.3:5000"),
        (
            unfingerprinted(&respond(&check, &password, mapped)),
            CLIENT_V4,
        ),
    ] {
        client.receive(Instant::now(), at(local), check.remote, &data);
        assert_eq!(client.state(), State::Checking);
        assert_eq!(client.poll_timeout(), unanswered);
    }
    // Failed: an answer from elsewhere, an error, a role conflict, no mapped address, an
    // attribute to understand.
    let failures: [(&str, Respond, &str); 5] = [
        (
            "not symmetric",
            Box::new(move |c: &Transmit, p: &str| respond(c, p, mapped)),
            "198.51.100.9:3478",
        ),
        (
            "an error",
            Box::new(|c: &Transmit, p: &str| {
                let id = Message::parse(&c.data).expect("a check").transaction();
                let mut writer = Writer::new(Class::Error, BINDING, id).expect("a writer");
                writer.error_code(code::SERVER_ERROR, "").expect("fits");
                writer
                    .finish(Some(&HmacSha1::new(p.as_bytes()).expect("a key")))
                    .expect("a message")
            }),
            SFU_V4,
        ),
        (
            "a role conflict",
            Box::new(|c: &Transmit, p: &str| {
                let id = Message::parse(&c.data).expect("a check").transaction();
                let mut writer = Writer::new(Class::Error, BINDING, id).expect("a writer");
                writer.error_code(code::ROLE_CONFLICT, "").expect("fits");
                writer
                    .finish(Some(&HmacSha1::new(p.as_bytes()).expect("a key")))
                    .expect("a message")
            }),
            SFU_V4,
        ),
        (
            "no mapped address",
            Box::new(|c: &Transmit, p: &str| respond(c, p, |_| {})),
            SFU_V4,
        ),
        (
            "an attribute to understand",
            Box::new(move |c: &Transmit, p: &str| {
                respond(c, p, |writer| {
                    mapped(writer);
                    writer.attribute(0x7001, b"x").expect("fits");
                })
            }),
            SFU_V4,
        ),
    ];
    for (name, build, from) in failures {
        let (mut client, check, password) = checking();
        client.receive(
            Instant::now(),
            check.local,
            at(from),
            &build(&check, &password),
        );
        assert_eq!(client.state(), State::Failed, "{name}");
        assert_eq!(client.poll_event(), Some(Event::Failed), "{name}");
        assert_eq!(client.poll_transmit(), None, "{name}");
    }
}

#[test]
fn a_success_unfreezes_its_foundation() {
    // Four remote candidates: the first two share a foundation, so the second starts frozen.
    let sfu = lite();
    let remote = |port: u16, priority: u32, foundation: &str| Candidate {
        kind: Kind::Host,
        address: SocketAddr::new(at(SFU_V4).ip(), port),
        priority,
        foundation: foundation.into(),
    };
    let remotes = [
        remote(4000, 4000, "a"),
        remote(3000, 3000, "a"),
        remote(2000, 2000, "b"),
        remote(1000, 1000, "c"),
    ];
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    let start = Instant::now();
    client
        .set_remote(sfu.credentials(), &remotes, start)
        .expect("set");
    let first = client.poll_transmit().expect("a check");
    assert_eq!(first.remote.port(), 4000);
    client.handle_timeout(start + TA);
    assert_eq!(client.poll_transmit().expect("a check").remote.port(), 2000);
    // The first succeeds: its nomination goes at the next Ta, and then the pair it thawed,
    // ahead of the lower one that was waiting.
    let password = sfu.credentials().password().to_owned();
    let data = respond(&first, &password, |writer| {
        writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
    });
    client.receive(start + TA, first.local, first.remote, &data);
    client.handle_timeout(start + TA * 2);
    assert_eq!(
        client.poll_transmit().expect("a nomination").remote.port(),
        4000
    );
    client.handle_timeout(start + TA * 3);
    assert_eq!(client.poll_transmit().expect("a check").remote.port(), 3000);
    client.handle_timeout(start + TA * 4);
    assert_eq!(client.poll_transmit().expect("a check").remote.port(), 1000);
}

#[test]
fn a_failed_nomination_fails_ice() {
    let mapped = |writer: &mut Writer| {
        writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
    };
    for refused in [true, false] {
        let (mut client, check, password) = checking();
        let now = Instant::now();
        client.receive(
            now,
            check.local,
            check.remote,
            &respond(&check, &password, mapped),
        );
        let (time, nomination) = loop {
            let time = client.poll_timeout().expect("a check due");
            client.handle_timeout(time);
            if let Some(transmit) = client.poll_transmit() {
                break (time, transmit);
            }
        };
        let key = HmacSha1::new(password.as_bytes()).expect("a key");
        let request = Message::parse(&nomination.data).expect("a request");
        assert!(request.verify(&key).expect("verified").use_candidate());
        if refused {
            let mut writer =
                Writer::new(Class::Error, BINDING, request.transaction()).expect("a writer");
            writer.error_code(code::BAD_REQUEST, "").expect("fits");
            let data = writer.finish(Some(&key)).expect("a message");
            // Its retransmission is queued, and then the refusal comes: neither goes.
            let later = time + Duration::from_millis(500);
            client.handle_timeout(later);
            assert_eq!(client.out.len(), 1);
            client.receive(later, nomination.local, nomination.remote, &data);
            assert_eq!(client.poll_transmit(), None);
        } else {
            // Unanswered, it is sent seven times and then runs out.
            let mut sends = 1;
            while let Some(due) = client.poll_timeout() {
                client.handle_timeout(due);
                sends += std::iter::from_fn(|| client.poll_transmit()).count();
            }
            assert_eq!(sends, 7);
        }
        assert_eq!(client.state(), State::Failed, "refused {refused}");
        assert_eq!(client.poll_event(), Some(Event::Failed));
    }
}

#[test]
fn forbidden_revokes_consent_at_once() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    net.signal();
    net.to_client_down = true;
    net.run(Duration::from_secs(1));
    // Answer the check and the nomination by hand, then the first consent check with 403.
    let password = net.sfu.credentials().password().to_owned();
    let mapped = |writer: &mut Writer| {
        writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
    };
    for (_, check, _) in net.requests(Side::Client).into_iter().take(1) {
        net.client.receive(
            net.now,
            check.local,
            check.remote,
            &respond(&check, &password, mapped),
        );
    }
    net.run(Duration::from_secs(2));
    let nomination = net
        .requests(Side::Client)
        .into_iter()
        .find(|(.., n)| *n)
        .expect("sent");
    net.client.receive(
        net.now,
        nomination.1.local,
        nomination.1.remote,
        &respond(&nomination.1, &password, mapped),
    );
    assert_eq!(net.client.state(), State::Connected);
    net.run(Duration::from_secs(8));
    let consent = net
        .requests(Side::Client)
        .last()
        .expect("consent")
        .1
        .clone();
    let id = Message::parse(&consent.data)
        .expect("a check")
        .transaction();
    let mut writer = Writer::new(Class::Error, BINDING, id).expect("a writer");
    writer
        .error_code(code::FORBIDDEN, "Forbidden")
        .expect("fits");
    let key = HmacSha1::new(password.as_bytes()).expect("a key");
    let data = writer.finish(Some(&key)).expect("a message");
    net.client
        .receive(net.now, consent.local, consent.remote, &data);
    assert_eq!(net.client.state(), State::Disconnected);
    assert_eq!(net.client.selected(), None);
    assert!(
        net.first(Side::Client, Event::Selected(path(CLIENT_V4, SFU_V4)))
            .is_some()
    );
    assert_eq!(net.client.poll_event(), Some(Event::Disconnected));
    assert_eq!(net.client.poll_transmit(), None);
}

#[test]
fn the_checklist_pairs_like_with_like() {
    // An IPv6 link-local host pairs with no global address, and an IPv4 host with no IPv6
    // candidate: nothing to check fails at once.
    let mut net = Net::new(&["[fe80::2]:5000"], &[SFU_V6], false);
    net.signal();
    assert_eq!(net.client.state(), State::Failed);
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V6], false);
    net.signal();
    assert_eq!(net.client.state(), State::Failed);

    // Pairs beyond the limit are dropped, the lowest first.
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4), at("192.168.7.9:5000")],
        Config { max_pairs: 1 },
        Instant::now(),
    )
    .expect("a client");
    let sfu = lite();
    client
        .set_remote(sfu.credentials(), sfu.candidates(), Instant::now())
        .expect("set");
    assert_eq!(client.pairs.len(), 1);
    assert_eq!(client.hosts[client.pairs[0].local].address, at(CLIENT_V4));

    // Duplicate remote candidates count once.
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4)],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    let twice = [sfu.candidates()[0].clone(), sfu.candidates()[0].clone()];
    client
        .set_remote(sfu.credentials(), &twice, Instant::now())
        .expect("set");
    assert_eq!(client.pairs.len(), 1);
}

#[test]
fn bytes_changed_at_random_never_panic() {
    let mut net = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
    net.signal();
    net.run(Duration::from_secs(12));
    let samples: Vec<(Side, Transmit)> = net
        .sent
        .iter()
        .map(|(_, from, transmit)| (*from, transmit.clone()))
        .collect();
    let mut rng = Rng(3);
    let mut fresh = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
    fresh.signal();
    for round in 0..20_000 {
        let (from, transmit) = &samples[round % samples.len()];
        let data = rng.mutate(&transmit.data);
        let now = net.now;
        for agents in [&mut net, &mut fresh] {
            match from {
                Side::Client => agents
                    .sfu
                    .receive(now, transmit.remote, transmit.local, &data),
                Side::Sfu => agents
                    .client
                    .receive(now, transmit.remote, transmit.local, &data),
            }
            agents.collect();
        }
    }
    // Changed messages never pass for the real ones: the connection holds.
    assert_eq!(net.client.state(), State::Connected);
    assert_eq!(net.sfu.state(), State::Connected);
}

#[test]
fn errors_say_what_happened() {
    assert_eq!(
        Error::from(crypto::Error::BadTag),
        Error::Crypto(crypto::Error::BadTag)
    );
    for error in [
        Error::Credentials,
        Error::Candidate,
        Error::AlreadySet,
        Error::Crypto(crypto::Error::BadTag),
    ] {
        assert!(!error.to_string().is_empty());
    }
    let agent = lite();
    let shown = format!("{agent:?}");
    assert!(!shown.contains(agent.credentials().password()), "{shown}");
}

#[test]
fn a_better_pair_that_answers_in_time_is_the_one_nominated() {
    // IPv6 is slower, 140 ms each way, but answers within its wait: both pairs are valid, and
    // the better is nominated.
    let mut net = Net::new(&[CLIENT_V4, CLIENT_V6], &[SFU_V4, SFU_V6], true);
    net.v6_delay = Some(Duration::from_millis(140));
    net.signal();
    net.run(Duration::from_secs(2));
    assert_eq!(net.client.valid.len(), 2);
    let expected = path(CLIENT_V6, SFU_V6);
    assert_eq!(net.client.selected(), Some(expected));
    // Answered at 280 ms; nominated then, as Ta has long passed; and answered 280 ms later.
    assert_eq!(
        net.first(Side::Client, Event::Selected(expected)),
        Some(Duration::from_millis(560))
    );
}

#[test]
fn consent_answers_from_elsewhere_count_for_nothing() {
    // Answers the SFU's password verifies, but from another address: a success does not keep
    // consent, a 403 does not end it, and neither stops the real answer from counting.
    let forged = |net: &Net, check: &Transmit, forbidden: bool| {
        let password = net.sfu.credentials().password().to_owned();
        if !forbidden {
            return respond(check, &password, |writer| {
                writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
            });
        }
        let id = Message::parse(&check.data).expect("a check").transaction();
        let mut writer = Writer::new(Class::Error, BINDING, id).expect("a writer");
        writer
            .error_code(code::FORBIDDEN, "Forbidden")
            .expect("fits");
        let key = HmacSha1::new(password.as_bytes()).expect("a key");
        writer.finish(Some(&key)).expect("a message")
    };
    let elsewhere = at("198.51.100.9:3478");
    for forbidden in [false, true] {
        let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
        net.signal();
        net.run(SECOND);
        assert_eq!(net.client.state(), State::Connected);
        // The SFU's own answers stop when the forged ones are successes.
        net.to_client_down = !forbidden;
        let mut answered = 2;
        let step = Duration::from_millis(10);
        let mut time = SECOND;
        while time < 40 * SECOND {
            time += step;
            net.run(time);
            let requests = net.requests(Side::Client);
            // Forged before the SFU's answer, 40 ms away, comes in.
            for (_, check, _) in requests.iter().skip(answered) {
                let data = forged(&net, check, forbidden);
                net.client.receive(net.now, check.local, elsewhere, &data);
            }
            answered = requests.len();
        }
        // The check and the nomination, then a consent check at least every 6 s until 30 s.
        assert!(answered >= 2 + 4, "consent checks were sent");
        let lost = net.first(Side::Client, Event::Disconnected);
        if forbidden {
            assert_eq!(lost, None);
            assert_eq!(net.client.state(), State::Connected);
        } else {
            // Consent lapsed 30 s after the nomination's answer, the last from the SFU itself.
            assert_eq!(lost, Some(Duration::from_millis(90) + CONSENT_LAPSE));
        }
    }
}

#[test]
fn a_response_on_another_socket_fails_the_pair() {
    let sfu = lite();
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4), at("192.168.7.9:5000")],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    client
        .set_remote(sfu.credentials(), sfu.candidates(), Instant::now())
        .expect("set");
    let check = client.poll_transmit().expect("a check");
    assert_eq!(check.local, at(CLIENT_V4));
    let data = respond(&check, sfu.credentials().password(), |writer| {
        writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
    });
    // From the right address, but to the other socket: not symmetric (RFC 8445 §7.2.5.2.1).
    client.receive(Instant::now(), at("192.168.7.9:5000"), check.remote, &data);
    assert_eq!(client.pairs[0].state, PairState::Failed);
    assert!(client.valid.is_empty());
    assert_eq!(client.state(), State::Checking);
}

#[test]
fn a_replayed_check_does_not_keep_the_sfu_listening() {
    let mut sfu = lite();
    let password = sfu.credentials().password().to_owned();
    let start = Instant::now();
    let first = "203.0.113.7:1000";
    let check = |nominate: bool| {
        request_to(&sfu, "peer", Some(&password), |writer| {
            writer.priority(100).expect("fits");
            writer.ice_controlling(7).expect("fits");
            if nominate {
                writer.use_candidate().expect("fits");
            }
        })
    };
    let (nomination, later, latest, other) =
        (check(true), check(false), check(false), check(false));
    answer_at(&mut sfu, start, SFU_V4, first, &nomination);
    assert_eq!(sfu.selected(), Some(path(SFU_V4, first)));
    // Heard at 9 and 10 s; the first of those replayed at 20 s, and a new check from another
    // address at 25 s, are answered but show nothing.
    answer_at(&mut sfu, start + 9 * SECOND, SFU_V4, first, &later);
    answer_at(&mut sfu, start + 10 * SECOND, SFU_V4, first, &latest);
    assert_eq!(
        answer_at(&mut sfu, start + 20 * SECOND, SFU_V4, first, &later).len(),
        1
    );
    let elsewhere = "203.0.113.66:2000";
    assert_eq!(
        answer_at(&mut sfu, start + 25 * SECOND, SFU_V4, elsewhere, &other).len(),
        1
    );
    sfu.handle_timeout(start + 40 * SECOND - Duration::from_millis(1));
    assert_eq!(sfu.state(), State::Connected);
    sfu.handle_timeout(start + 40 * SECOND);
    assert_eq!(sfu.state(), State::Disconnected);
}

#[test]
fn the_sfu_can_revoke_consent() {
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    net.signal();
    net.run(SECOND);
    net.sfu.revoke();
    assert_eq!(net.sfu.state(), State::Disconnected);
    assert_eq!(net.sfu.selected(), None);
    net.run(10 * SECOND);
    // The client's first consent check, 4 to 6 s after it connected, gets a 403, and the
    // client stops there and then.
    let lost = net.first(Side::Client, Event::Disconnected).expect("lost");
    let first = net.requests(Side::Client)[2].0;
    assert_eq!(lost, first + Duration::from_millis(40));
    assert!(lost <= Duration::from_millis(90) + CONSENT_LAST + Duration::from_millis(40));
    assert!(net.first(Side::Sfu, Event::Disconnected).is_some());
    // After the revocation, the SFU sent only that 403.
    let key = HmacSha1::new(net.sfu.credentials().password().as_bytes()).expect("a key");
    let after: Vec<&Transmit> = net
        .sent
        .iter()
        .filter(|(time, from, _)| *from == Side::Sfu && *time >= SECOND)
        .map(|(_, _, transmit)| transmit)
        .collect();
    assert_eq!(after.len(), 1);
    let message = Message::parse(&after[0].data).expect("a response");
    assert_eq!(
        message.verify(&key).expect("verified").error_code(),
        Some(403)
    );
    // Anyone else gets nothing: no 400 without integrity, no 401 under another password.
    let unsigned = request_to(&net.sfu, "peer", None, |_| {});
    let other = request_to(&net.sfu, "peer", Some(&another_password()), |_| {});
    for data in [unsigned, other] {
        assert!(answer(&mut net.sfu, SFU_V4, "203.0.113.66:2000", &data).is_empty());
    }
    // Revoking again, or revoking an agent that has ended, changes nothing.
    net.sfu.revoke();
    assert_eq!(net.sfu.poll_event(), None);
    let mut lapsed = lite();
    lapsed.handle_timeout(Instant::now() + 41 * SECOND);
    assert_eq!(lapsed.state(), State::Failed);
    lapsed.revoke();
    let password = lapsed.credentials().password().to_owned();
    let check = request_to(&lapsed, "peer", Some(&password), |writer| {
        writer.priority(1).expect("fits");
        writer.ice_controlling(7).expect("fits");
    });
    assert!(answer(&mut lapsed, SFU_V4, CLIENT_V4, &check).is_empty());
}

#[test]
fn every_check_keeps_the_500_ms_rto() {
    // Four pairs of four foundations, none answered: each check goes at 0, 0.5, 1.5, 3.5, 7.5,
    // 15.5 and 31.5 s after its first, and ICE fails 39.5 s after the last first one.
    let mut net = Net::new(
        &[
            CLIENT_V4,
            "192.168.7.9:5000",
            CLIENT_V6,
            "[2001:db8::3]:5000",
        ],
        &[SFU_V4, SFU_V6],
        false,
    );
    net.to_sfu_down = true;
    net.signal();
    net.run(60 * SECOND);
    let mut checks: Vec<([u8; 12], Vec<Duration>)> = Vec::new();
    for (time, transmit, _) in net.requests(Side::Client) {
        let id = Message::parse(&transmit.data)
            .expect("a check")
            .transaction();
        match checks.iter_mut().find(|(known, _)| *known == id) {
            Some((_, times)) => times.push(time),
            None => checks.push((id, vec![time])),
        }
    }
    assert_eq!(checks.len(), 4);
    for (i, (_, times)) in checks.iter().enumerate() {
        let offsets: Vec<u64> = times
            .iter()
            .map(|t| (*t - times[0]).as_millis() as u64)
            .collect();
        assert_eq!(offsets, [0, 500, 1500, 3500, 7500, 15_500, 31_500]);
        assert_eq!(times[0], TA * i as u32);
    }
    assert_eq!(
        net.first(Side::Client, Event::Failed),
        Some(TA * 3 + Duration::from_millis(39_500))
    );
}

#[test]
fn the_nomination_repeats_the_check_that_found_the_pair() {
    // The SFU saw the check from one socket as coming from the other host (RFC 8445
    // §7.2.5.3.2): the valid pair is the other host's, but the nomination goes as the check
    // went (§8.1.1), and the valid pair is what is selected.
    let sfu = lite();
    let other = "192.168.7.9:5000";
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[at(CLIENT_V4), at(other)],
        Config::default(),
        Instant::now(),
    )
    .expect("a client");
    let start = Instant::now();
    client
        .set_remote(sfu.credentials(), sfu.candidates(), start)
        .expect("set");
    let check = client.poll_transmit().expect("a check");
    assert_eq!(check.local, at(CLIENT_V4));
    let data = respond(&check, sfu.credentials().password(), |writer| {
        writer.xor_mapped_address(at(other)).expect("fits");
    });
    client.receive(start, check.local, check.remote, &data);
    assert_eq!(client.valid.len(), 1);
    client.handle_timeout(start + TA);
    let nomination = client.poll_transmit().expect("a nomination");
    assert_eq!(nomination.local, at(CLIENT_V4));
    let key = HmacSha1::new(sfu.credentials().password().as_bytes()).expect("a key");
    let message = Message::parse(&nomination.data).expect("a check");
    assert!(message.verify(&key).expect("verified").use_candidate());
    let data = respond(&nomination, sfu.credentials().password(), |writer| {
        writer.xor_mapped_address(at(other)).expect("fits");
    });
    client.receive(start + TA, nomination.local, nomination.remote, &data);
    assert_eq!(client.selected(), Some(path(other, SFU_V4)));
}

#[test]
fn a_late_packet_does_not_revive_a_lapsed_path() {
    // The caller's timer is late: the packet comes in first, after consent has lapsed.
    let mut net = Net::new(&[CLIENT_V4], &[SFU_V4], false);
    net.signal();
    net.run(SECOND);
    net.to_client_down = true;
    net.run(30 * SECOND);
    assert_eq!(net.client.state(), State::Connected);
    // The last consent check is still waiting for its answer, which comes after the lapse.
    let (_, check, _) = net.requests(Side::Client).pop().expect("a consent check");
    let data = respond(&check, net.sfu.credentials().password(), |writer| {
        writer.xor_mapped_address(at(CLIENT_V4)).expect("fits");
    });
    let lapsed = net.start + Duration::from_millis(90) + CONSENT_LAPSE + Duration::from_millis(1);
    net.client.receive(lapsed, check.local, check.remote, &data);
    assert_eq!(net.client.state(), State::Disconnected);
    // The same for the SFU and a check from its client.
    let mut sfu = lite();
    let password = sfu.credentials().password().to_owned();
    let check = |nominate: bool| {
        request_to(&sfu, "peer", Some(&password), |writer| {
            writer.priority(100).expect("fits");
            writer.ice_controlling(7).expect("fits");
            if nominate {
                writer.use_candidate().expect("fits");
            }
        })
    };
    let (nomination, later) = (check(true), check(false));
    let start = Instant::now();
    answer_at(&mut sfu, start, SFU_V4, CLIENT_V4, &nomination);
    assert_eq!(sfu.state(), State::Connected);
    let lapsed = start + CONSENT_LAPSE + Duration::from_millis(1);
    assert!(answer_at(&mut sfu, lapsed, SFU_V4, CLIENT_V4, &later).is_empty());
    assert_eq!(sfu.state(), State::Disconnected);
}

#[test]
fn link_local_addresses_keep_their_interface() {
    // Two interfaces' link-local addresses differ only by scope id: two hosts, and each
    // answered from its own.
    let on = |scope: u32| {
        SocketAddr::V6(SocketAddrV6::new(
            "fe80::2".parse().expect("an IP"),
            5000,
            0,
            scope,
        ))
    };
    let peer = SocketAddr::V6(SocketAddrV6::new(
        "fe80::9".parse().expect("an IP"),
        3478,
        0,
        3,
    ));
    let mut client = Agent::new(
        Mode::Full,
        Credentials::generate().expect("credentials"),
        &[on(3), on(4)],
        Config::default(),
        Instant::now(),
    )
    .expect("two hosts");
    assert_eq!(client.candidates()[0].address, on(3));
    assert_eq!(client.candidates()[1].address, on(4));
    let sfu = Agent::new(
        Mode::Lite,
        Credentials::generate().expect("credentials"),
        &[peer],
        Config::default(),
        Instant::now(),
    )
    .expect("an SFU");
    client
        .set_remote(sfu.credentials(), sfu.candidates(), Instant::now())
        .expect("set");
    let check = client.poll_transmit().expect("a check");
    assert_eq!(check.remote, peer);
    assert!([on(3), on(4)].contains(&check.local));
}

#[test]
fn a_tunnel_has_addresses_that_no_network_has() {
    assert!(is_tunnel(TUNNEL_SERVER));
    assert_eq!(tunnel_number(TUNNEL_SERVER), None);
    for number in [0, 1, 77, u64::MAX - 1] {
        let end = tunnel_client(number);
        assert!(is_tunnel(end) && end != TUNNEL_SERVER);
        assert_eq!(tunnel_number(end), Some(number));
    }
    // The next network after 100::/64, and others.
    for other in [
        "[100:0:0:1::1]:9",
        "[::1]:9",
        "[2001:db8::1]:9",
        "0.0.0.1:9",
    ] {
        assert!(!is_tunnel(at(other)), "{other}");
        assert_eq!(tunnel_number(at(other)), None);
    }
}

/// A client and the SFU that have a tunnel too, as they name its ends.
fn with_tunnel() -> (Net, Path) {
    let (client, server) = (tunnel_client(0), TUNNEL_SERVER);
    let net = Net::new(
        &[&client.to_string(), CLIENT_V4, CLIENT_V6],
        &[&server.to_string(), SFU_V4, SFU_V6],
        true,
    );
    let tunnel = Path {
        local: client,
        remote: server,
    };
    (net, tunnel)
}

#[test]
fn a_tunnel_comes_after_all_other_ways() {
    let (mut net, tunnel) = with_tunnel();
    let hosts = net.client.candidates();
    let kinds: Vec<Kind> = hosts.iter().map(|it| it.kind).collect();
    assert_eq!(kinds, [Kind::Host, Kind::Host, Kind::Relayed]);
    assert_eq!(hosts[2].address, tunnel.local);
    assert!(hosts[2].priority < hosts[1].priority);
    net.signal();
    // Its ends pair with each other only.
    let ends = net.client.pairs.iter().map(|pair| {
        let local = net.client.hosts[pair.local].address;
        (local, net.client.remotes[pair.remote].address)
    });
    let ends: Vec<_> = ends
        .filter(|it| is_tunnel(it.0) || is_tunnel(it.1))
        .collect();
    assert_eq!(ends, [(tunnel.local, tunnel.remote)]);

    // It answers long before, and is not taken.
    net.delay = Duration::from_millis(100);
    net.v6_delay = Some(Duration::from_millis(1));
    net.v6_down = true;
    net.run(Duration::from_secs(5));
    assert_eq!(net.client.selected(), Some(path(CLIENT_V4, SFU_V4)));
}

#[test]
fn a_tunnel_is_taken_where_udp_is_blocked() {
    let (mut net, tunnel) = with_tunnel();
    net.udp_down = true;
    // The client opens it only once nothing else worked for a while.
    net.tunnel_from = Duration::from_millis(1200);
    net.signal();
    net.run(Duration::from_secs(60));
    assert_eq!(net.client.selected(), Some(tunnel));
    let back = Path {
        local: tunnel.remote,
        remote: tunnel.local,
    };
    assert_eq!(net.sfu.selected(), Some(back));
    let connected = net.first(Side::Client, Event::Selected(tunnel));
    let connected = connected.expect("selected");
    assert!(connected < Duration::from_millis(2500), "{connected:?}");
    assert_eq!(net.client.state(), State::Connected);
}
