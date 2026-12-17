use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::*;
use crate::ice::Config;
use crate::rtcp;
use crate::rtp::{self, Form, Header};
use crate::testing::Rng;

const CLIENT: &str = "192.0.2.10:50000";
const SFU: &str = "203.0.113.5:3478";

fn at(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

/// Certificates take milliseconds to make; the tests share two.
fn certificates() -> &'static (Arc<Certificate>, Arc<Certificate>) {
    static CERTIFICATES: OnceLock<(Arc<Certificate>, Arc<Certificate>)> = OnceLock::new();
    CERTIFICATES.get_or_init(|| {
        let make = || Arc::new(Certificate::generate().expect("a certificate"));
        (make(), make())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Client,
    Sfu,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Client => Self::Sfu,
            Self::Sfu => Self::Client,
        }
    }
}

struct Datagram {
    at: Instant,
    to: Side,
    from: SocketAddr,
    data: Vec<u8>,
}

/// A client and the SFU on a network with 20 ms each way, which can lose datagrams, change
/// them, or be cut.
struct Net {
    start: Instant,
    now: Instant,
    client: Transport,
    sfu: Transport,
    delay: Duration,
    loss: f64,
    mutation: f64,
    cut: bool,
    /// Every DTLS datagram is lost.
    no_dtls: bool,
    /// What is lost or changed, drawn apart for each side and each kind of datagram. Consent
    /// checks go at random times, so a draw shared with them would make the handshake's losses
    /// differ from run to run.
    streams: [Rng; 6],
    flight: Vec<Datagram>,
    /// What each side sent, when, and what it was.
    sent: Vec<(Side, Duration, Protocol)>,
    /// The SFU's DTLS datagrams still to lose once it has connected.
    lose_sfu_last_flight: usize,
    received: Vec<(Side, Duration, Vec<u8>, bool)>,
    events: Vec<(Side, Duration, Event)>,
}

impl Net {
    fn new() -> Self {
        Self::with(certificates().1.fingerprint())
    }

    /// The client told `fingerprint` for the SFU's certificate.
    fn with(fingerprint: [u8; FINGERPRINT]) -> Self {
        let (client_certificate, sfu_certificate) = certificates();
        let start = Instant::now();
        let agent = |mode, host| {
            let credentials = Credentials::generate().expect("credentials");
            Agent::new(mode, credentials, &[at(host)], Config::default(), start).expect("an agent")
        };
        let mut client = Transport::new(agent(Mode::Full, CLIENT), client_certificate.clone());
        let mut sfu = Transport::new(agent(Mode::Lite, SFU), sfu_certificate.clone());
        let client_credentials = client.agent().credentials().clone();
        let sfu_credentials = sfu.agent().credentials().clone();
        let sfu_candidates = sfu.agent().candidates().to_vec();
        sfu.set_remote(&client_credentials, &[], &client.fingerprint(), start)
            .expect("set");
        client
            .set_remote(&sfu_credentials, &sfu_candidates, &fingerprint, start)
            .expect("set");
        Self {
            start,
            now: start,
            client,
            sfu,
            delay: Duration::from_millis(20),
            loss: 0.0,
            mutation: 0.0,
            cut: false,
            no_dtls: false,
            streams: streams(1),
            flight: Vec::new(),
            sent: Vec::new(),
            lose_sfu_last_flight: 0,
            received: Vec::new(),
            events: Vec::new(),
        }
    }

    fn side(&mut self, side: Side) -> &mut Transport {
        match side {
            Side::Client => &mut self.client,
            Side::Sfu => &mut self.sfu,
        }
    }

    fn elapsed(&self) -> Duration {
        self.now - self.start
    }

    /// Puts a datagram from `from` on the wire, unless it is lost.
    fn post(&mut self, from: Side, data: Vec<u8>) {
        if let Some(protocol) = Protocol::of(&data) {
            self.sent.push((from, self.elapsed(), protocol));
        }
        let kind = match Protocol::of(&data) {
            Some(Protocol::Stun) => 0,
            Some(Protocol::Dtls) => 1,
            _ => 2,
        };
        let stream = &mut self.streams[kind * 2 + usize::from(from == Side::Sfu)];
        let dtls = kind == 1;
        if self.cut || (self.no_dtls && dtls) || (self.loss > 0.0 && stream.unit() < self.loss) {
            return;
        }
        let data = if self.mutation > 0.0 && stream.unit() < self.mutation {
            stream.mutate(&data)
        } else {
            data
        };
        let address = match from {
            Side::Client => at(CLIENT),
            Side::Sfu => at(SFU),
        };
        self.flight.push(Datagram {
            at: self.now + self.delay,
            to: from.other(),
            from: address,
            data,
        });
    }

    fn collect(&mut self) {
        for side in [Side::Client, Side::Sfu] {
            while let Some(transmit) = self.side(side).poll_transmit() {
                let expected = match side {
                    Side::Client => (at(CLIENT), at(SFU)),
                    Side::Sfu => (at(SFU), at(CLIENT)),
                };
                assert_eq!((transmit.local, transmit.remote), expected);
                if side == Side::Sfu
                    && self.lose_sfu_last_flight > 0
                    && self.sfu.state() == State::Connected
                    && Protocol::of(&transmit.data) == Some(Protocol::Dtls)
                {
                    self.lose_sfu_last_flight -= 1;
                    self.sent.push((side, self.elapsed(), Protocol::Dtls));
                    continue;
                }
                self.post(side, transmit.data);
            }
            while let Some(event) = self.side(side).poll_event() {
                let elapsed = self.elapsed();
                self.events.push((side, elapsed, event));
            }
        }
    }

    /// Delivers `data` to `to` from `from` now, and keeps what opened.
    fn deliver(&mut self, to: Side, from: SocketAddr, data: &[u8]) -> bool {
        let local = match to {
            Side::Client => at(CLIENT),
            Side::Sfu => at(SFU),
        };
        let now = self.now;
        let opened = match self.side(to).receive(now, local, from, data) {
            Some(Received::Rtp(packet)) => Some((packet.to_vec(), true)),
            Some(Received::Rtcp(packet)) => Some((packet.to_vec(), false)),
            None => None,
        };
        let elapsed = self.elapsed();
        if let Some((packet, rtp)) = opened {
            self.received.push((to, elapsed, packet, rtp));
            return true;
        }
        false
    }

    fn run(&mut self, until: Duration) {
        let end = self.start + until;
        for _ in 0..1_000_000 {
            self.collect();
            let next = self
                .flight
                .iter()
                .map(|datagram| datagram.at)
                .chain(self.client.poll_timeout())
                .chain(self.sfu.poll_timeout())
                .min();
            let Some(next) = next.filter(|next| *next <= end) else {
                self.now = self.now.max(end);
                return;
            };
            self.now = self.now.max(next);
            let now = self.now;
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.flight)
                .into_iter()
                .partition(|datagram| datagram.at <= now);
            self.flight = later;
            for datagram in due {
                self.deliver(datagram.to, datagram.from, &datagram.data);
            }
            for side in [Side::Client, Side::Sfu] {
                if self
                    .side(side)
                    .poll_timeout()
                    .is_some_and(|time| time <= now)
                {
                    self.side(side).handle_timeout(now);
                }
            }
        }
        panic!("the network never settled");
    }

    fn first(&self, side: Side, event: Event) -> Option<Duration> {
        self.events
            .iter()
            .find(|(who, _, what)| *who == side && *what == event)
            .map(|(_, when, _)| *when)
    }

    /// Sends an RTP packet from `side`, numbered `sequence`, and gives the packet as it was.
    fn speak(&mut self, side: Side, sequence: u16) -> Result<Vec<u8>, Error> {
        let packet = rtp_packet(side, sequence);
        let mut out = Vec::new();
        let now = self.now;
        let path = self.side(side).send_rtp(now, &packet, &mut out)?;
        let expected = match side {
            Side::Client => (at(CLIENT), at(SFU)),
            Side::Sfu => (at(SFU), at(CLIENT)),
        };
        assert_eq!((path.local, path.remote), expected);
        self.post(side, out);
        Ok(packet)
    }
}

/// A call where the SFU's last flight is lost twice: the client sends its own again at 1.13 s,
/// which the SFU answers, and at 3.13 s, which is held and given back, with the network cut.
/// The SFU is connected and keeps its session; the client is still in the handshake. By then
/// the client sends in datagrams of 508 bytes (ADR 0053), so the flight is in several.
fn held_flight() -> (Net, Vec<Vec<u8>>) {
    let mut net = Net::new();
    net.lose_sfu_last_flight = 2;
    net.run(Duration::from_millis(3_140));
    let (held, flight) = std::mem::take(&mut net.flight)
        .into_iter()
        .partition(|datagram| {
            datagram.to == Side::Sfu && Protocol::of(&datagram.data) == Some(Protocol::Dtls)
        });
    net.flight = flight;
    let again: Vec<Vec<u8>> = held
        .into_iter()
        .map(|datagram: Datagram| datagram.data)
        .collect();
    assert!(!again.is_empty(), "the flight sent again");
    net.cut = true;
    (net, again)
}

/// How many DTLS datagrams `transport` has to send.
fn dtls_out(transport: &mut Transport) -> usize {
    std::iter::from_fn(|| transport.poll_transmit())
        .filter(|transmit| Protocol::of(&transmit.data) == Some(Protocol::Dtls))
        .count()
}

fn streams(seed: u64) -> [Rng; 6] {
    std::array::from_fn(|stream| Rng(seed.wrapping_mul(6) + stream as u64))
}

fn rtp_packet(side: Side, sequence: u16) -> Vec<u8> {
    let header = Header {
        marker: sequence == 0,
        payload_type: 111,
        sequence,
        timestamp: u32::from(sequence) * 960,
        ssrc: if side == Side::Client { 0x1111 } else { 0x2222 },
    };
    let payload = [sequence as u8; 40];
    let mut out = Vec::new();
    rtp::write(&header, &[], &[], Form::OneByte, &payload, &mut out).expect("a packet");
    out
}

fn rtcp_packet(ssrc: u32) -> Vec<u8> {
    let mut out = Vec::new();
    rtcp::write_receiver_report(&mut out, ssrc, &[]).expect("a report");
    rtcp::write_cname(&mut out, ssrc, "test").expect("a name");
    out
}

/// Connects a pair and gives it back, with nothing in flight.
fn connected() -> Net {
    let mut net = Net::new();
    net.run(Duration::from_secs(1));
    assert_eq!(net.client.state(), State::Connected);
    assert_eq!(net.sfu.state(), State::Connected);
    net
}

#[test]
fn datagrams_are_told_apart_by_their_first_byte() {
    assert_eq!(Protocol::of(&[]), None);
    for first in 0..=255u8 {
        let expected = match first {
            0..=3 => Some(Protocol::Stun),
            20..=63 => Some(Protocol::Dtls),
            128..=191 => Some(Protocol::Rtp),
            // RFC 9443's ZRTP, TURN channels, QUIC, and what it assigns to nothing.
            _ => None,
        };
        assert_eq!(Protocol::of(&[first, 0]), expected, "{first}");
        // A byte alone is neither RTP nor RTCP, whose kind is in the second.
        let alone = expected.filter(|protocol| *protocol != Protocol::Rtp);
        assert_eq!(Protocol::of(&[first]), alone, "{first}");
    }
    // RTP and RTCP by the second byte: RTCP's packet types are where the marker bit and an RTP
    // payload type from 64 to 95 would be.
    for second in 0..=255u8 {
        let expected = if (192..=223).contains(&second) {
            Protocol::Rtcp
        } else {
            Protocol::Rtp
        };
        assert_eq!(Protocol::of(&[0x80, second]), Some(expected), "{second}");
    }
    assert_eq!(
        Protocol::of(&rtp_packet(Side::Client, 0)),
        Some(Protocol::Rtp)
    );
    assert_eq!(Protocol::of(&rtcp_packet(1)), Some(Protocol::Rtcp));
}

#[test]
fn it_connects_and_voice_goes_both_ways() {
    let mut net = Net::new();
    net.run(Duration::from_secs(1));
    // ICE: a check and its answer, then, Ta after the check, the nomination and its answer: the
    // client selects the path at 90 ms. Then DTLS: the hello and the server's flight, then the
    // client's and the server's last, 80 ms more.
    let client = net
        .first(Side::Client, Event::Connected)
        .expect("the client connects");
    let sfu = net
        .first(Side::Sfu, Event::Connected)
        .expect("the SFU connects");
    assert_eq!(client, Duration::from_millis(170));
    assert_eq!(sfu, Duration::from_millis(150));
    assert_eq!(
        client - sfu,
        Duration::from_millis(20),
        "the SFU's last flight on its way"
    );
    assert_eq!(
        net.client.path(),
        Some(Path {
            local: at(CLIENT),
            remote: at(SFU)
        })
    );
    // The client's session went with its keys; the SFU keeps its own for now.
    assert!(net.client.session.is_none());
    assert!(net.sfu.session.is_some());
    assert_eq!(net.client.poll_event(), None);

    let mut said = Vec::new();
    for sequence in 0..50 {
        said.push((
            Side::Client,
            net.speak(Side::Client, sequence).expect("sent"),
        ));
        said.push((Side::Sfu, net.speak(Side::Sfu, sequence).expect("sent")));
    }
    let mut report = Vec::new();
    let reported = rtcp_packet(0x1111);
    net.client
        .send_rtcp(net.now, &reported, &mut report)
        .expect("sent");
    net.post(Side::Client, report);
    net.run(Duration::from_secs(2));
    for (from, packet) in &said {
        let heard = net
            .received
            .iter()
            .any(|(to, _, got, rtp)| *to == from.other() && got == packet && *rtp);
        assert!(heard, "{from:?}'s packet");
    }
    assert!(
        net.received
            .iter()
            .any(|(to, _, got, rtp)| *to == Side::Sfu && *got == reported && !rtp)
    );
    assert_eq!(net.received.len(), 101);
    // The client's first packet showed it had the keys: the SFU's session is gone.
    assert!(net.sfu.session.is_none());
}

#[test]
fn the_sfu_answers_until_the_client_shows_it_has_the_keys() {
    let mut net = Net::new();
    // The SFU's last flight is lost: the client sends its own again after a second, and the
    // SFU, connected, answers it again.
    net.lose_sfu_last_flight = 1;
    net.run(Duration::from_secs(3));
    let client = net
        .first(Side::Client, Event::Connected)
        .expect("the client connects");
    // The client's flight went at 130 ms, and again a second later.
    assert_eq!(client, Duration::from_millis(1_170));
    assert!(net.sfu.session.is_some());
    // Something that looks like SRTP but does not open leaves the session; a packet that opens
    // ends it.
    let mut forged = rtp_packet(Side::Client, 7);
    forged.extend_from_slice(&[0; 10]);
    assert!(!net.deliver(Side::Sfu, at(CLIENT), &forged));
    assert!(net.sfu.session.is_some());
    // RTCP counts as RTP does.
    let report = rtcp_packet(0x1111);
    let mut out = Vec::new();
    net.client
        .send_rtcp(net.now, &report, &mut out)
        .expect("sent");
    assert!(net.deliver(Side::Sfu, at(CLIENT), &out));
    assert!(net.sfu.session.is_none());
    // The SFU's RTCP opens at the client too.
    let report = rtcp_packet(0x2222);
    let mut out = Vec::new();
    net.sfu.send_rtcp(net.now, &report, &mut out).expect("sent");
    assert!(net.deliver(Side::Client, at(SFU), &out));
    assert_eq!(
        net.received
            .last()
            .map(|(_, _, got, rtp)| (got.clone(), *rtp)),
        Some((report, false))
    );
}

#[test]
fn only_the_selected_path_carries_dtls_and_voice() {
    let mut net = Net::new();
    let elsewhere = at("198.51.100.7:40000");
    // Run until the SFU has selected the path and waits for the hello.
    while net.sfu.session.is_none() {
        assert!(
            net.elapsed() < Duration::from_secs(5),
            "the SFU never started"
        );
        let step = net.elapsed() + Duration::from_millis(1);
        net.run(step);
    }
    let hello = loop {
        assert!(
            net.elapsed() < Duration::from_secs(5),
            "the client never said hello"
        );
        if let Some(transmit) = net.client.poll_transmit() {
            if Protocol::of(&transmit.data) == Some(Protocol::Dtls) {
                break transmit.data;
            }
            net.post(Side::Client, transmit.data);
            continue;
        }
        let step = net.elapsed() + Duration::from_millis(1);
        net.run(step);
        let hello = net
            .flight
            .iter()
            .position(|datagram| Protocol::of(&datagram.data) == Some(Protocol::Dtls));
        if let Some(index) = hello {
            break net.flight.remove(index).data;
        }
    };
    // ICE selected the path, but voice cannot go on it before the handshake is done.
    assert_eq!(net.sfu.path(), None);
    // The hello from another address, or to another local address, is not answered.
    net.deliver(Side::Sfu, elsewhere, &hello);
    net.sfu
        .receive(net.now, at("203.0.113.5:9999"), at(CLIENT), &hello);
    assert_eq!(net.sfu.poll_transmit(), None);
    // From the path, it is.
    net.deliver(Side::Sfu, at(CLIENT), &hello);
    assert!(net.sfu.poll_transmit().is_some());
    net.run(Duration::from_secs(2));
    assert_eq!(net.client.state(), State::Connected);

    // Voice that opens, but from elsewhere, is dropped, and so it is not taken from the path
    // after either: the copy changes nothing.
    let packet = rtp_packet(Side::Sfu, 3);
    let mut out = Vec::new();
    net.sfu.send_rtp(net.now, &packet, &mut out).expect("sent");
    assert!(!net.deliver(Side::Client, elsewhere, &out));
    assert!(net.deliver(Side::Client, at(SFU), &out));
    // A dual-stack socket gives the SFU's address as IPv4-mapped: the same path.
    let packet = rtp_packet(Side::Sfu, 4);
    let mut out = Vec::new();
    net.sfu.send_rtp(net.now, &packet, &mut out).expect("sent");
    assert!(net.deliver(Side::Client, at("[::ffff:203.0.113.5]:3478"), &out));
}

#[test]
fn replayed_and_changed_voice_is_dropped() {
    let mut net = connected();
    let packet = rtp_packet(Side::Client, 1);
    let mut out = Vec::new();
    net.client
        .send_rtp(net.now, &packet, &mut out)
        .expect("sent");
    let mut changed = out.clone();
    changed[20] ^= 1;
    assert!(!net.deliver(Side::Sfu, at(CLIENT), &changed));
    assert!(net.deliver(Side::Sfu, at(CLIENT), &out));
    assert!(!net.deliver(Side::Sfu, at(CLIENT), &out), "a replay");

    // A fatal alert in the clear, as anyone on the path could send it, while the SFU still
    // holds its session, changes nothing: the client's flight, sent again, is answered.
    let (mut net, again) = held_flight();
    let alert = [21, 0xFE, 0xFD, 0, 0, 0, 0, 0, 0, 0, 9, 0, 2, 2, 40];
    assert!(!net.deliver(Side::Sfu, at(CLIENT), &alert));
    assert_eq!(net.sfu.state(), State::Connected);
    assert!(net.sfu.session.is_some());
    assert_eq!(dtls_out(&mut net.sfu), 0);
    for datagram in &again {
        assert!(!net.deliver(Side::Sfu, at(CLIENT), datagram));
    }
    assert!(dtls_out(&mut net.sfu) > 0);
}

#[test]
fn voice_of_the_wrong_kind_or_too_early_is_refused() {
    let mut net = Net::new();
    let packet = rtp_packet(Side::Client, 0);
    let mut out = vec![9];
    assert_eq!(
        net.client.send_rtp(net.now, &packet, &mut out),
        Err(Error::NotConnected)
    );
    assert_eq!(
        net.client.send_rtcp(net.now, &rtcp_packet(1), &mut out),
        Err(Error::NotConnected)
    );
    assert_eq!(out, [9]);
    net.run(Duration::from_secs(1));
    // An RTP payload type of 72, with the marker bit, would be read as RTCP's 200.
    let mut rtcp_like = packet.clone();
    rtcp_like[1] = 0x80 | 72;
    assert_eq!(
        net.client.send_rtp(net.now, &rtcp_like, &mut out),
        Err(Error::Kind)
    );
    // Without the marker bit too: RFC 5761 §4 keeps those payload types from RTP.
    for payload_type in [64, 72, 95] {
        let mut kept = packet.clone();
        kept[1] = payload_type;
        assert_eq!(
            net.client.send_rtp(net.now, &kept, &mut out),
            Err(Error::Kind)
        );
    }
    // Each with a sequence number of its own: SRTP protects one only once.
    for (sequence, payload_type) in (10..).zip([63, 96, 0x80 | 96, 0x80 | 63]) {
        let mut fine = rtp_packet(Side::Client, sequence);
        fine[1] = payload_type;
        assert!(
            net.client.send_rtp(net.now, &fine, &mut Vec::new()).is_ok(),
            "{payload_type}"
        );
    }
    assert_eq!(
        net.client.send_rtp(net.now, &rtcp_packet(1), &mut out),
        Err(Error::Kind)
    );
    assert_eq!(
        net.client.send_rtcp(net.now, &packet, &mut out),
        Err(Error::Kind)
    );
    assert_eq!(
        net.client.send_rtp(net.now, &[], &mut out),
        Err(Error::Kind)
    );
    assert_eq!(
        net.client.send_rtp(net.now, &packet[..8], &mut out),
        Err(Error::Srtp(srtp::Error::Malformed))
    );
    assert_eq!(out, [9]);
    net.client
        .send_rtp(net.now, &packet, &mut out)
        .expect("sent");
    assert_eq!(out[0], 9, "written after what was there");
}

#[test]
fn another_certificate_fails_the_call() {
    let mut fingerprint = certificates().1.fingerprint();
    fingerprint[31] ^= 1;
    let mut net = Net::with(fingerprint);
    net.run(Duration::from_secs(5));
    let failure = Failure::Handshake(dtls::Failure::Fingerprint);
    assert_eq!(net.client.state(), State::Failed(failure));
    assert!(net.first(Side::Client, Event::Failed(failure)).is_some());
    assert_eq!(
        net.sfu.state(),
        State::Failed(Failure::Handshake(dtls::Failure::Alert))
    );
    assert_eq!(net.client.path(), None);
    let mut out = Vec::new();
    assert_eq!(
        net.client
            .send_rtp(net.now, &rtp_packet(Side::Client, 0), &mut out),
        Err(Error::NotConnected)
    );
    assert!(net.client.session.is_none() && net.sfu.session.is_none());
    // ICE stopped with the handshake: the client checks no more, and the SFU, which answers
    // checks with a 403 now, has nothing more to do either.
    net.run(Duration::from_secs(60));
    assert_eq!(net.client.poll_timeout(), None);
    assert_eq!(net.sfu.poll_timeout(), None);
    let late = net
        .sent
        .iter()
        .filter(|(_, when, _)| *when > Duration::from_secs(6))
        .count();
    assert_eq!(late, 0);
    // A failure is final: closing changes it to nothing else, and says nothing.
    net.client.close(net.now);
    net.sfu.close(net.now);
    assert_eq!(net.client.poll_event(), None);
    assert_eq!(net.sfu.poll_event(), None);
    assert!(matches!(net.client.state(), State::Failed(_)));
}

#[test]
fn a_peer_that_never_answers_fails_the_call() {
    let mut net = Net::new();
    net.cut = true;
    net.run(Duration::from_secs(60));
    // RFC 8489's seven sends of a check (ADR 0052), and the lite agent's 40 s.
    assert_eq!(
        net.first(Side::Client, Event::Failed(Failure::NoPath)),
        Some(Duration::from_millis(39_500))
    );
    assert_eq!(
        net.first(Side::Sfu, Event::Failed(Failure::NoPath)),
        Some(Duration::from_secs(40))
    );
    assert_eq!(net.client.poll_timeout(), None);
    assert_eq!(net.sfu.poll_timeout(), None);
}

#[test]
fn a_peer_that_answers_ice_but_not_dtls_is_given_up_on() {
    let mut net = Net::new();
    // Every DTLS datagram is lost: the client gives up after its seven sends, 123 s after its
    // hello, and the SFU as long after it selected the path and began to wait for one.
    net.no_dtls = true;
    net.run(Duration::from_secs(200));
    let selected = net
        .sent
        .iter()
        .find(|(side, _, protocol)| *side == Side::Client && *protocol == Protocol::Dtls)
        .map(|(_, when, _)| *when)
        .expect("a hello");
    let timeout = Failure::Handshake(dtls::Failure::Timeout);
    let client = net
        .first(Side::Client, Event::Failed(timeout))
        .expect("the client gives up");
    let sfu = net
        .first(Side::Sfu, Event::Failed(timeout))
        .expect("the SFU gives up");
    assert_eq!(client - selected, Duration::from_secs(123));
    // The SFU selected the path 20 ms before the client heard so.
    assert_eq!(
        sfu + Duration::from_millis(20),
        selected + Duration::from_secs(123)
    );
    let hellos = net
        .sent
        .iter()
        .filter(|(side, _, protocol)| *side == Side::Client && *protocol == Protocol::Dtls)
        .count();
    assert_eq!(hellos, 7);
}

#[test]
fn lost_consent_stops_voice() {
    let mut net = connected();
    net.speak(Side::Client, 0).expect("sent");
    net.run(Duration::from_secs(2));
    let packet = rtp_packet(Side::Sfu, 9);
    let mut late = Vec::new();
    net.sfu.send_rtp(net.now, &packet, &mut late).expect("sent");
    net.cut = true;
    net.run(Duration::from_secs(60));
    // The client's consent lapses 30 s after its last answer; the SFU lets a silent client go 30
    // s after its last check.
    let client = net
        .first(Side::Client, Event::Disconnected)
        .expect("the client stops");
    let sfu = net
        .first(Side::Sfu, Event::Disconnected)
        .expect("the SFU stops");
    // The cut came at 2 s, before the first consent check, 4 to 6 s after the path was
    // selected: the nomination is the last the client heard answered, at 90 ms, and the last
    // check the SFU heard, at 70 ms.
    assert_eq!(client, Duration::from_millis(30_090));
    assert_eq!(sfu, Duration::from_millis(30_070));
    assert_eq!(net.client.state(), State::Disconnected);
    assert_eq!(net.client.path(), None);
    assert_eq!(net.client.speak_error(net.now), Err(Error::NotConnected));
    // A packet that would have opened is no longer taken.
    assert!(!net.deliver(Side::Client, at(SFU), &late));
}

#[test]
fn a_lapse_takes_effect_before_what_comes_with_it() {
    let mut net = connected();
    let packet = rtp_packet(Side::Sfu, 1);
    let mut out = Vec::new();
    net.sfu.send_rtp(net.now, &packet, &mut out).expect("sent");
    // Nothing woke the client while its consent lapsed: a packet handed in after that, before
    // the timeout is handled, finds it lapsed and is not taken, nor is DTLS.
    net.now = net.start + Duration::from_secs(31);
    assert!(!net.deliver(Side::Client, at(SFU), &out));
    assert_eq!(net.client.state(), State::Disconnected);
    // Nor can voice be sent then, even with nothing else handed in since.
    let mut net = connected();
    net.now = net.start + Duration::from_secs(31);
    assert_eq!(net.client.speak_error(net.now), Err(Error::NotConnected));
    assert_eq!(net.client.state(), State::Disconnected);

    // The SFU keeps its session until the client's first packet, and answers the client's
    // last flight each time it comes again; once its consent lapsed, it does not.
    let (mut net, again) = held_flight();
    let answers: Vec<Duration> = net
        .sent
        .iter()
        .filter(|(side, _, protocol)| *side == Side::Sfu && *protocol == Protocol::Dtls)
        .map(|(_, when, _)| *when)
        .collect();
    assert!(
        answers.contains(&Duration::from_millis(1_150)),
        "{answers:?}"
    );
    // Its consent lapses at 30.07 s, 30 s after the nomination, the last check it heard.
    net.now = net.start + Duration::from_secs(31);
    for datagram in &again {
        assert!(!net.deliver(Side::Sfu, at(CLIENT), datagram));
    }
    assert_eq!(net.sfu.state(), State::Disconnected);
    assert_eq!(dtls_out(&mut net.sfu), 0);
}

#[test]
fn the_sfu_lets_a_silent_client_go() {
    // A client that sends nothing at all, though it keeps ICE's consent: the SFU waits 123 s
    // from connecting, as long as the client's handshake might still run.
    let mut net = connected();
    net.run(Duration::from_secs(200));
    let sfu = net
        .first(Side::Sfu, Event::Disconnected)
        .expect("the SFU stops");
    assert_eq!(sfu, Duration::from_millis(150) + Duration::from_secs(123));
    // Its next consent check gets a 403, and the client stops too.
    let client = net
        .first(Side::Client, Event::Disconnected)
        .expect("the client stops");
    assert!(
        client > sfu && client <= sfu + Duration::from_secs(6),
        "{client:?}"
    );

    // Once a packet opened, 30 s after the last, though ICE's consent holds.
    let mut net = connected();
    net.speak(Side::Client, 0).expect("sent");
    net.run(Duration::from_secs(100));
    let sfu = net
        .first(Side::Sfu, Event::Disconnected)
        .expect("the SFU stops");
    // Sent at 1 s, the packet opened at 1.02 s.
    assert_eq!(sfu, Duration::from_millis(1_020) + SILENCE);

    // A client that sends RTCP every 5 s, as RFC 3550 has it, keeps the call.
    let mut net = connected();
    for second in (0..200).step_by(5) {
        let report = rtcp_packet(0x1111);
        let mut out = Vec::new();
        net.client
            .send_rtcp(net.now, &report, &mut out)
            .expect("sent");
        net.post(Side::Client, out);
        net.run(Duration::from_secs(second + 5));
    }
    assert_eq!(net.sfu.state(), State::Connected);
    assert_eq!(net.client.state(), State::Connected);
}

#[test]
fn checks_that_come_before_signalling_wait_for_it() {
    let (client_certificate, sfu_certificate) = certificates();
    let start = Instant::now();
    let agent = |mode, host| {
        let credentials = Credentials::generate().expect("credentials");
        Agent::new(mode, credentials, &[at(host)], Config::default(), start).expect("an agent")
    };
    let mut client = Transport::new(agent(Mode::Full, CLIENT), client_certificate.clone());
    let mut sfu = Transport::new(agent(Mode::Lite, SFU), sfu_certificate.clone());
    let sfu_credentials = sfu.agent().credentials().clone();
    let sfu_candidates = sfu.agent().candidates().to_vec();
    client
        .set_remote(&sfu_credentials, &sfu_candidates, &sfu.fingerprint(), start)
        .expect("set");
    // The client's checks come straight; its signalling, through the server, comes a second
    // later. The SFU answers and selects the path, but starts no handshake without the
    // fingerprint.
    let mut now = start;
    for _ in 0..200 {
        while let Some(transmit) = client.poll_transmit() {
            sfu.receive(now, transmit.remote, transmit.local, &transmit.data);
        }
        while let Some(transmit) = sfu.poll_transmit() {
            client.receive(now, transmit.remote, transmit.local, &transmit.data);
        }
        now += Duration::from_millis(5);
        client.handle_timeout(now);
        sfu.handle_timeout(now);
    }
    assert!(sfu.agent().selected().is_some());
    assert_eq!(sfu.state(), State::Connecting);
    assert!(sfu.session.is_none());
    let client_credentials = client.agent().credentials().clone();
    sfu.set_remote(&client_credentials, &[], &client.fingerprint(), now)
        .expect("set");
    assert!(sfu.session.is_some());
    // Given twice, it is refused.
    assert_eq!(
        sfu.set_remote(&client_credentials, &[], &client.fingerprint(), now),
        Err(Error::Ice(ice::Error::AlreadySet))
    );
    // The client's hello went unanswered, and goes again: the call connects.
    for _ in 0..1_000 {
        while let Some(transmit) = client.poll_transmit() {
            sfu.receive(now, transmit.remote, transmit.local, &transmit.data);
        }
        while let Some(transmit) = sfu.poll_transmit() {
            client.receive(now, transmit.remote, transmit.local, &transmit.data);
        }
        now += Duration::from_millis(5);
        client.handle_timeout(now);
        sfu.handle_timeout(now);
    }
    assert_eq!(client.state(), State::Connected);
    assert_eq!(sfu.state(), State::Connected);
}

#[test]
fn a_session_takes_only_so_many_datagrams() {
    let mut net = Net::new();
    while net.sfu.session.is_none() {
        assert!(
            net.elapsed() < Duration::from_secs(5),
            "the SFU never started"
        );
        let step = net.elapsed() + Duration::from_millis(1);
        net.run(step);
    }
    // Hold the client's hello, and send it, as a peer spoofing the path could, with ever new
    // record numbers.
    let hello = loop {
        assert!(
            net.elapsed() < Duration::from_secs(5),
            "the client never said hello"
        );
        let index = net
            .flight
            .iter()
            .position(|datagram| Protocol::of(&datagram.data) == Some(Protocol::Dtls));
        if let Some(index) = index {
            break net.flight.remove(index).data;
        }
        let step = net.elapsed() + Duration::from_millis(1);
        net.run(step);
    };
    // Junk, which the session drops, does not count.
    for number in 0..100u8 {
        let junk = [
            23, 0xFE, 0xFD, 0, 1, 0, 0, 0, 0, 0, number, 0, 4, 1, 2, 3, 4,
        ];
        net.deliver(Side::Sfu, at(CLIENT), &junk);
        assert_eq!(dtls_out(&mut net.sfu), 0);
    }
    let mut answered = Vec::new();
    for number in 0..100u8 {
        let mut copy = hello.clone();
        copy[10] = number;
        net.deliver(Side::Sfu, at(CLIENT), &copy);
        answered.push(std::iter::from_fn(|| net.sfu.poll_transmit()).count());
    }
    // Each hello, new to the session, gets its flight again, one datagram of about 1 KiB:
    // the first 64 do, and no more.
    let cap = MAX_DTLS as usize;
    assert!(
        answered[..cap].iter().all(|&count| count == 1),
        "{answered:?}"
    );
    assert!(
        answered[cap..].iter().all(|&count| count == 0),
        "{answered:?}"
    );
}

#[test]
fn closing_ends_the_call_at_both_ends() {
    let mut net = connected();
    net.run(Duration::from_secs(2));
    net.sfu.close(net.now);
    let closed = net.elapsed();
    assert_eq!(net.sfu.state(), State::Disconnected);
    assert_eq!(net.sfu.poll_event(), Some(Event::Disconnected));
    assert_eq!(net.sfu.speak_error(net.now), Err(Error::NotConnected));
    net.run(Duration::from_secs(20));
    let client = net
        .first(Side::Client, Event::Disconnected)
        .expect("the client stops");
    // The checks go 4 to 6 s apart from the path's selection at 90 ms, each answered 40 ms
    // later; the first after the close is answered with the 403.
    assert_eq!(closed, Duration::from_secs(2));
    assert!(
        client >= Duration::from_millis(4_130) && client <= Duration::from_millis(6_130),
        "{client:?}"
    );
    // Closing again, or a closed client, changes nothing.
    net.sfu.close(net.now);
    net.client.close(net.now);
    assert_eq!(net.sfu.poll_event(), None);
    assert_eq!(net.client.poll_event(), None);
    assert_eq!(net.client.state(), State::Disconnected);
    // A client that closes before it sent its first check sends nothing.
    let mut net = Net::new();
    net.client.close(net.now);
    assert_eq!(net.client.state(), State::Disconnected);
    assert!(net.client.poll_transmit().is_none());
}

#[test]
fn it_connects_through_loss() {
    // 20% each way, as ICE's own test has it (ADR 0052): ICE's checks give up at 39.5 s, so
    // a call connects well before or not at all.
    for seed in 0..40u64 {
        let mut net = Net::new();
        net.streams = streams(seed.wrapping_mul(0x9E37_79B9) + 1);
        net.loss = 0.2;
        while net.elapsed() < Duration::from_secs(60)
            && (net.client.state() != State::Connected || net.sfu.state() != State::Connected)
        {
            let step = net.elapsed() + Duration::from_millis(100);
            net.run(step);
        }
        assert_eq!(net.client.state(), State::Connected, "seed {seed}");
        assert_eq!(net.sfu.state(), State::Connected, "seed {seed}");
        net.loss = 0.0;
        net.speak(Side::Client, 0).expect("sent");
        net.speak(Side::Sfu, 0).expect("sent");
        let heard = net.received.len();
        let step = net.elapsed() + Duration::from_secs(1);
        net.run(step);
        assert_eq!(net.received.len(), heard + 2, "seed {seed}");
    }
}

#[test]
fn changed_datagrams_never_panic_nor_open_as_voice() {
    let (mut connected, mut opened) = (0, 0);
    for seed in 0..100u64 {
        let mut net = Net::new();
        net.streams = streams(seed + 1);
        net.mutation = 0.2;
        net.run(Duration::from_secs(10));
        if net.client.state() == State::Connected && net.sfu.state() == State::Connected {
            connected += 1;
            for sequence in 0..20 {
                net.speak(Side::Client, sequence).expect("sent");
            }
            net.run(Duration::from_secs(11));
            // What opens was sent: a changed packet never does.
            for (_, _, got, _) in &net.received {
                let sent = (0..20).any(|sequence| *got == rtp_packet(Side::Client, sequence));
                assert!(sent, "seed {seed}");
            }
            opened += net.received.len();
        }
    }
    assert!(connected >= 50, "{connected} of 100 connected");
    // A fifth of them changed, most of the 20 packets of each call open.
    assert!(
        opened >= connected * 10,
        "{opened} opened in {connected} calls"
    );
}

impl Transport {
    /// What sending voice gives, without the voice.
    fn speak_error(&mut self, now: Instant) -> Result<Path, Error> {
        self.send_rtp(now, &rtp_packet(Side::Client, 0), &mut Vec::new())
    }
}
