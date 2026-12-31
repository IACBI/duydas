//! Clients and the server on a simulated network, with the real transports at both ends.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use duydas_voice::rtp::{Form, Header};
use duydas_voice::transport::State;

use super::*;

const HOST: &str = "203.0.113.5:3478";
const WAY: Duration = Duration::from_millis(20);
const FRAME: Duration = Duration::from_millis(20);

fn at(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

/// They take milliseconds to make.
fn certificates() -> &'static [Arc<Certificate>; 2] {
    static MADE: OnceLock<[Arc<Certificate>; 2]> = OnceLock::new();
    MADE.get_or_init(|| [(), ()].map(|()| Arc::new(Certificate::generate().expect("one"))))
}

/// SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % end
    }
}

struct Client {
    place: Place,
    address: SocketAddr,
    transport: Transport,
    sequence: u16,
    /// What it heard, as it came.
    voice: Vec<Vec<u8>>,
    reports: Vec<Vec<u8>>,
}

struct Datagram {
    at: Instant,
    from: SocketAddr,
    to: SocketAddr,
    data: Vec<u8>,
}

struct Net {
    start: Instant,
    now: Instant,
    sfu: Sfu,
    clients: BTreeMap<PeerId, Client>,
    flight: Vec<Datagram>,
    events: Vec<Event>,
    /// How many of a hundred datagrams are lost.
    loss: u64,
    random: Random,
    ports: u16,
    /// Whether the server's socket gives IPv4 addresses in IPv6, as one for both families does.
    is_mapped: bool,
    /// Clients send nothing but STUN.
    only_checks: bool,
}

fn options() -> Options {
    Options {
        hosts: vec![at(HOST)],
        most_in_room: 25,
        most: 100,
    }
}

impl Net {
    fn new(options: Options) -> Self {
        let now = Instant::now();
        Self {
            start: now,
            now,
            sfu: Sfu::new(Arc::clone(&certificates()[0]), options),
            clients: BTreeMap::new(),
            flight: Vec::new(),
            events: Vec::new(),
            loss: 0,
            random: Random(1),
            ports: 40_000,
            is_mapped: false,
            only_checks: false,
        }
    }

    fn try_join(&mut self, room: u64) -> Result<PeerId, JoinError> {
        self.ports += 1;
        self.join_from(room, SocketAddr::new(at("192.0.2.10:1").ip(), self.ports))
    }

    fn join(&mut self, room: u64) -> PeerId {
        self.try_join(room).expect("a place")
    }

    fn join_from(&mut self, room: u64, address: SocketAddr) -> Result<PeerId, JoinError> {
        let own = Credentials::generate().expect("credentials");
        let agent = Agent::new(Mode::Full, own, &[address], Config::default(), self.now)?;
        let mut transport = Transport::new(agent, Arc::clone(&certificates()[1]));
        let own = transport.agent().credentials().clone();
        let fingerprint = transport.fingerprint();
        let place = self.sfu.join(self.now, room, &own, &fingerprint)?;
        transport.set_remote(
            &place.credentials,
            &place.candidates,
            &place.fingerprint,
            self.now,
        )?;
        let id = place.peer;
        let client = Client {
            place,
            address,
            transport,
            sequence: 0,
            voice: Vec::new(),
            reports: Vec::new(),
        };
        self.clients.insert(id, client);
        Ok(id)
    }

    fn with_sfu(&mut self, act: impl FnOnce(&mut Sfu, Instant, &mut Vec<Datagram>)) {
        let mut sent = Vec::new();
        act(&mut self.sfu, self.now, &mut sent);
        self.post(sent);
        self.events
            .extend(std::iter::from_fn(|| self.sfu.poll_event()));
    }

    fn post(&mut self, sent: Vec<Datagram>) {
        for datagram in sent {
            if self.random.below(100) >= self.loss {
                self.flight.push(datagram);
            }
        }
    }

    fn leave(&mut self, id: PeerId) {
        self.with_sfu(|sfu, now, sent| sfu.leave(now, id, &mut into(sent, now)));
    }

    /// The client's program ends without a word.
    fn vanish(&mut self, id: PeerId) -> Client {
        self.clients.remove(&id).expect("a client")
    }

    /// Goes on for that long, a millisecond at a time.
    fn run(&mut self, time: Duration) {
        let end = self.now + time;
        while self.now < end {
            self.now += Duration::from_millis(1);
            let now = self.now;
            let (come, still) = self.flight.drain(..).partition(|it| it.at <= now);
            self.flight = still;
            for datagram in come {
                self.deliver(&datagram);
            }
            if self.sfu.poll_timeout().is_some_and(|at| at <= now) {
                self.with_sfu(|sfu, now, sent| sfu.handle_timeout(now, &mut into(sent, now)));
                let next = self.sfu.poll_timeout();
                assert!(next.is_none_or(|at| at > now), "it would never rest");
            }
            let mut sent = Vec::new();
            for client in self.clients.values_mut() {
                let transport = &mut client.transport;
                if transport.poll_timeout().is_some_and(|at| at <= now) {
                    transport.handle_timeout(now);
                }
                while let Some(it) = transport.poll_transmit() {
                    if !self.only_checks || Protocol::of(&it.data) == Some(Protocol::Stun) {
                        into(&mut sent, now)(it.local, it.remote, &it.data);
                    }
                }
            }
            self.post(sent);
        }
    }

    fn deliver(&mut self, it: &Datagram) {
        if it.to == at(HOST) {
            let from = if self.is_mapped {
                mapped(it.from)
            } else {
                it.from
            };
            self.with_sfu(|sfu, now, sent| {
                sfu.receive(now, it.to, from, &it.data, &mut into(sent, now));
            });
            return;
        }
        let mut clients = self.clients.values_mut();
        // The newest, if two were at the same address one after the other.
        let Some(client) = clients.rfind(|client| client.address == it.to) else {
            return;
        };
        match client.transport.receive(self.now, it.to, it.from, &it.data) {
            Some(Received::Rtp(packet)) => client.voice.push(packet.to_vec()),
            Some(Received::Rtcp(packet)) => client.reports.push(packet.to_vec()),
            None => {}
        }
    }

    /// Sends this as it is, whatever it says.
    fn send(&mut self, id: PeerId, packet: &[u8]) {
        let client = self.clients.get_mut(&id).expect("a client");
        let mut out = Vec::new();
        let sent = if Protocol::of(packet) == Some(Protocol::Rtcp) {
            client.transport.send_rtcp(self.now, packet, &mut out)
        } else {
            client.transport.send_rtp(self.now, packet, &mut out)
        };
        let path = sent.expect("connected");
        let mut sent = Vec::new();
        into(&mut sent, self.now)(path.local, path.remote, &out);
        self.post(sent);
    }

    /// A packet of voice, as a client makes it.
    fn voice(&mut self, id: PeerId) -> Vec<u8> {
        let client = self.clients.get_mut(&id).expect("a client");
        client.sequence += 1;
        voice(client.place.ssrc, client.sequence)
    }

    fn say(&mut self, id: PeerId) -> Vec<u8> {
        let packet = self.voice(id);
        self.send(id, &packet);
        packet
    }

    fn heard(&mut self, id: PeerId) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.clients.get_mut(&id).expect("a client").voice)
    }

    fn told(&mut self, id: PeerId) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.clients.get_mut(&id).expect("a client").reports)
    }

    /// That many clients in a room, all connected.
    fn room(&mut self, room: u64, count: usize) -> Vec<PeerId> {
        let ids: Vec<_> = (0..count).map(|_| self.join(room)).collect();
        self.run(Duration::from_millis(400));
        for id in &ids {
            assert!(self.events.contains(&Event::Connected(*id)));
            assert_eq!(self.clients[id].transport.state(), State::Connected);
        }
        self.events.clear();
        ids
    }

    fn is_empty(&self) -> bool {
        let sfu = &self.sfu;
        sfu.peers.is_empty()
            && sfu.rooms.is_empty()
            && sfu.fragments.is_empty()
            && sfu.paths.is_empty()
            && sfu.ssrcs.is_empty()
            && sfu.timers.is_empty()
            && sfu.ended.is_empty()
    }
}

fn into(sent: &mut Vec<Datagram>, now: Instant) -> impl Send + '_ {
    move |from, to, data: &[u8]| {
        sent.push(Datagram {
            at: now + WAY,
            from,
            to,
            data: data.to_vec(),
        });
    }
}

fn mapped(address: SocketAddr) -> SocketAddr {
    match address {
        SocketAddr::V4(it) => SocketAddr::new(it.ip().to_ipv6_mapped().into(), it.port()),
        SocketAddr::V6(_) => address,
    }
}

/// A check that nominates, as whoever knows the place's password can send it from any address.
fn forged(place: &Place, own: &Credentials) -> Vec<u8> {
    let transaction = stun::new_transaction().expect("one");
    let mut check = stun::Writer::new(stun::Class::Request, 1, transaction).expect("a check");
    let name = format!("{}:{}", place.credentials.ufrag(), own.ufrag());
    check.username(&name).expect("a name");
    check.priority(1).expect("a priority");
    check.ice_controlling(1).expect("a role");
    check.use_candidate().expect("a nomination");
    let key = crypto::HmacSha1::new(place.credentials.password().as_bytes()).expect("a key");
    check.finish(Some(&key)).expect("a message")
}

fn voice(ssrc: u32, sequence: u16) -> Vec<u8> {
    let header = Header {
        marker: sequence == 1,
        payload_type: PAYLOAD_TYPE,
        sequence,
        timestamp: u32::from(sequence) * 960,
        ssrc,
    };
    let mut packet = Vec::new();
    rtp::write(&header, &[], &[], Form::OneByte, &[7; 80], &mut packet).expect("a packet");
    packet
}

fn report(ssrc: u32) -> Vec<u8> {
    let mut packet = Vec::new();
    rtcp::write_receiver_report(&mut packet, ssrc, &[]).expect("a report");
    rtcp::write_cname(&mut packet, ssrc, "abc").expect("a name");
    packet
}

fn goodbye(ssrc: u32) -> Vec<u8> {
    let mut packet = Vec::new();
    rtcp::write_receiver_report(&mut packet, ssrc, &[]).expect("a report");
    rtcp::write_goodbye(&mut packet, &[ssrc], None).expect("a goodbye");
    packet
}

const SOON: Duration = Duration::from_millis(100);

#[test]
fn voice_goes_to_the_others_in_the_room() {
    let mut net = Net::new(options());
    let here = net.room(1, 3);
    let elsewhere = net.room(2, 2);
    let mut said = Vec::new();
    for _ in 0..50 {
        said.push(net.say(here[0]));
        net.run(FRAME);
    }
    net.run(SOON);
    assert_eq!(net.heard(here[1]), said);
    assert_eq!(net.heard(here[2]), said);
    for id in [here[0], elsewhere[0], elsewhere[1]] {
        assert_eq!(net.heard(id).len(), 0, "{id:?}");
    }
    let ssrc = net.clients[&here[1]].place.ssrc;
    net.send(here[1], &report(ssrc));
    net.run(SOON);
    assert_eq!(net.told(here[0]), [report(ssrc)]);
    assert_eq!(net.told(here[2]), [report(ssrc)]);
    assert_eq!(net.told(here[1]).len(), 0);
    assert_eq!(net.told(elsewhere[0]).len(), 0);
    assert_eq!(net.events, []);
}

/// What another client gets is what this one sent, so it may only be what a client sends.
#[test]
fn only_what_a_client_sends_is_passed_on() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let (own, other) = (
        net.clients[&ids[0]].place.ssrc,
        net.clients[&ids[1]].place.ssrc,
    );
    let changed = |at: usize, value: u8| {
        let mut packet = voice(own, 1);
        packet[at] = value;
        packet
    };
    let mut long = voice(own, 1);
    long.resize(LONGEST + 1, 7);
    let mut extended = voice(own, 1);
    extended[0] |= 0x10;
    extended.splice(12..12, [0xBE, 0xDE, 0, 1, 0x10, 5, 0, 0]);
    let mut contributing = voice(own, 1);
    contributing[0] |= 1;
    contributing.splice(12..12, other.to_be_bytes());
    let mut padded = voice(own, 1);
    padded[0] |= 0x20;
    padded.push(1);
    let mut receiver = Vec::new();
    rtcp::write_receiver_report(&mut receiver, other, &[]).expect("a report");
    let mut sender = Vec::new();
    let info = rtcp::SenderInfo {
        ntp: rtcp::NtpTime(1),
        rtp_timestamp: 1,
        packets: 1,
        octets: 1,
    };
    rtcp::write_sender_report(&mut sender, other, &info, &[]).expect("a report");
    let mut two = report(own);
    rtcp::write_goodbye(&mut two, &[other], None).expect("a goodbye");
    let mut endless = report(own);
    while endless.len() <= LONGEST {
        endless.extend(report(own));
    }
    let mut unknown = report(own);
    unknown.extend([0x80, 204, 0, 1, 0, 0, 0, 0]);
    let mut cut = report(own);
    cut.extend([0x80, 201, 0, 9]);
    let mut named = Vec::new();
    rtcp::write_receiver_report(&mut named, own, &[]).expect("a report");
    rtcp::write_cname(&mut named, other, "abc").expect("a name");
    // Things that a client can read, but never sends.
    let part = |first: u8, kind: u8, body: &[u8]| {
        let mut part = vec![first, kind, 0, body.len() as u8 / 4];
        part.extend(body);
        part
    };
    let own_name = own.to_be_bytes();
    let after = |start: &[u8], more: &[u8]| [start, more].concat();
    let extension = part(0x80, 201, &after(&own_name, &[7; 8]));
    let end_padding = part(0xA0, 201, &after(&own_name, &[0, 0, 0, 4]));
    let note = [7, 2, b'h', b'i', 0, 0, 0, 0];
    let note = after(
        &part(0x80, 201, &own_name),
        &part(0x81, 202, &after(&own_name, &note)),
    );
    let more = [1, 1, b'a', 7, 1, b'b', 0, 0];
    let more = after(
        &part(0x80, 201, &own_name),
        &part(0x81, 202, &after(&own_name, &more)),
    );
    let chunk = after(&own_name, &[1, 1, b'a', 0]);
    let two_chunks = after(
        &part(0x80, 201, &own_name),
        &part(0x82, 202, &after(&chunk, &chunk)),
    );
    let mut two_names = report(own);
    rtcp::write_cname(&mut two_names, own, "abc").expect("a name");
    let mut strange_name = Vec::new();
    rtcp::write_receiver_report(&mut strange_name, own, &[]).expect("a report");
    rtcp::write_cname(&mut strange_name, own, "a\n").expect("a name");
    let mut reason = report(own);
    rtcp::write_goodbye(&mut reason, &[own], Some("bye")).expect("a goodbye");
    let mut twice = report(own);
    rtcp::write_goodbye(&mut twice, &[own, own], None).expect("a goodbye");
    let mut after_the_end = goodbye(own);
    rtcp::write_goodbye(&mut after_the_end, &[own], None).expect("a goodbye");
    let mut only_goodbye = Vec::new();
    rtcp::write_goodbye(&mut only_goodbye, &[own], None).expect("a goodbye");
    let blocks = [rtcp::ReportBlock::default(); MAX_SOURCES + 1];
    let mut many_blocks = Vec::new();
    rtcp::write_receiver_report(&mut many_blocks, own, &blocks).expect("a report");
    // SRTCP would take the source for its keys from the middle of these.
    let nobody = after(&part(0x80, 202, &[]), &part(0x81, 203, &own_name));
    let nobodys_reason = part(0x80, 203, &[3, 1, 2, 3]);
    let refused = [
        extension,
        end_padding,
        note,
        more,
        two_chunks,
        two_names,
        strange_name,
        reason,
        twice,
        after_the_end,
        only_goodbye,
        many_blocks,
        nobody,
        nobodys_reason,
        voice(other, 1),
        changed(1, 0),
        voice(own, 1)[..12].to_vec(),
        long,
        extended,
        contributing,
        padded,
        receiver,
        sender,
        two,
        endless,
        unknown,
        cut,
        named,
    ];
    assert_eq!(refused.len(), 28);
    for (number, mut packet) in refused.into_iter().enumerate() {
        if Protocol::of(&packet) == Some(Protocol::Rtp) {
            // The client's own SRTP takes each number once.
            packet[3] = number as u8 + 1;
        }
        net.send(ids[0], &packet);
        net.run(SOON);
        assert_eq!(net.heard(ids[1]).len(), 0, "{number}");
        assert_eq!(net.told(ids[1]).len(), 0, "{number}");
    }
    // What is refused uses up nothing, also if it is much at once.
    for sequence in 100..300 {
        net.send(ids[0], &voice(other, sequence));
        net.send(ids[0], &report(other));
        let mut empty = voice(own, sequence);
        empty.truncate(12);
        net.send(ids[0], &empty);
    }
    net.send(ids[0], &voice(own, 1000));
    net.send(ids[0], &goodbye(own));
    net.run(SOON);
    assert_eq!(net.heard(ids[1]), [voice(own, 1000)]);
    assert_eq!(net.told(ids[1]), [goodbye(own)]);
}

/// Everything that a real client writes, and with as much in it as there can be.
#[test]
fn the_reports_of_a_client_are_passed_on() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let own = net.clients[&ids[0]].place.ssrc;
    let blocks = [rtcp::ReportBlock::default(); MAX_SOURCES];
    let info = rtcp::SenderInfo::default();
    let mut full = Vec::new();
    rtcp::write_sender_report(&mut full, own, &info, &blocks).expect("a report");
    rtcp::write_cname(&mut full, own, "abcdefghijklmn+/").expect("a name");
    let mut last = full.clone();
    rtcp::write_goodbye(&mut last, &[own], None).expect("a goodbye");
    for packet in [report(own), full, goodbye(own), last] {
        net.send(ids[0], &packet);
        net.run(SOON);
        assert_eq!(net.told(ids[1]), [packet]);
    }
}

#[test]
fn nobody_can_flood_the_others() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    // A second's worth at once, as after a stall, and then as always.
    for _ in 0..50 {
        net.say(ids[0]);
    }
    for _ in 0..100 {
        net.run(FRAME);
        net.say(ids[0]);
    }
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 150);
    // Many small ones.
    net.run(Duration::from_secs(3));
    for _ in 0..1000 {
        net.say(ids[0]);
    }
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 150);
    // A few long ones.
    net.run(Duration::from_secs(3));
    let mut long = net.voice(ids[0]);
    long.resize(LONGEST, 7);
    for sequence in 5000u16..5100 {
        long[2..4].copy_from_slice(&sequence.to_be_bytes());
        net.send(ids[0], &long);
    }
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 24_000 / LONGEST);
    // The long ones that were too much have not used up what is allowed of small ones.
    net.run(SOON);
    let own = net.clients[&ids[0]].place.ssrc;
    for sequence in 5100..5110 {
        net.send(ids[0], &voice(own, sequence));
    }
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 10);
    for _ in 0..100 {
        net.send(ids[0], &report(own));
    }
    net.run(SOON);
    assert_eq!(net.told(ids[1]).len(), 5);
    // The other one is not held back by it.
    let said = net.say(ids[1]);
    net.run(SOON);
    assert_eq!(net.heard(ids[0]), [said]);
}

/// Ten seconds of far too much. What comes through is what may come at once, and then so much each
/// second.
#[test]
fn a_flood_that_goes_on_is_cut_to_what_is_allowed() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let own = net.clients[&ids[0]].place.ssrc;
    net.run(Duration::from_secs(3));
    for _ in 0..1000 {
        net.say(ids[0]);
        net.say(ids[0]);
        net.send(ids[0], &report(own));
        net.run(Duration::from_millis(10));
    }
    net.run(SOON);
    let heard = net.heard(ids[1]).len();
    assert!((895..=901).contains(&heard), "{heard}");
    let told = net.told(ids[1]).len();
    assert!((14..=15).contains(&told), "{told}");
    net.run(Duration::from_secs(3));
    let mut long = net.voice(ids[0]);
    long.resize(LONGEST, 7);
    for sequence in 5000u16..6000 {
        long[2..4].copy_from_slice(&sequence.to_be_bytes());
        net.send(ids[0], &long);
        net.run(Duration::from_millis(10));
    }
    net.run(SOON);
    let heard = net.heard(ids[1]).len();
    assert!((118..=121).contains(&heard), "{heard}");
}

/// Whoever hears more than a thousand others under one key can hear no more of them. Then a new key
/// is needed, and it is said, or they would only hear nothing.
#[test]
fn whoever_has_heard_too_many_is_sent_for_new_keys() {
    let mut net = Net::new(options());
    let ids = net.room(1, 4);
    let now = net.now;
    let mut out = Vec::new();
    for ssrc in 1..=srtp::MAX_STREAMS as u32 {
        let transport = &mut net.sfu.peers.get_mut(&ids[1]).expect("there").transport;
        let sent = transport.send_rtp(now, &voice(ssrc, 1), &mut out);
        sent.expect("room for it");
        let transport = &mut net.sfu.peers.get_mut(&ids[2]).expect("there").transport;
        let sent = transport.send_rtcp(now, &report(ssrc), &mut out);
        sent.expect("room for it");
    }
    let said = net.say(ids[0]);
    net.run(SOON);
    assert_eq!(net.events, [Event::Gone(ids[1], Gone::KeysSpent)]);
    assert_eq!(net.heard(ids[1]).len(), 0);
    assert_eq!(net.heard(ids[2]), std::slice::from_ref(&said));
    assert_eq!(net.heard(ids[3]), [said]);
    net.events.clear();
    let own = net.clients[&ids[0]].place.ssrc;
    net.send(ids[0], &report(own));
    net.run(SOON);
    assert_eq!(net.events, [Event::Gone(ids[2], Gone::KeysSpent)]);
    assert_eq!(net.told(ids[3]), [report(own)]);
    net.run(Duration::from_secs(7));
    for id in [ids[1], ids[2]] {
        assert_eq!(net.clients[&id].transport.state(), State::Disconnected);
    }
}

#[test]
fn a_socket_for_both_families_will_do() {
    let mut net = Net::new(options());
    net.is_mapped = true;
    let ids = net.room(1, 2);
    let said = net.say(ids[0]);
    net.run(SOON);
    assert_eq!(net.heard(ids[1]), [said]);
}

/// The answer to the first check after it is lost.
#[test]
fn whoever_is_taken_out_hears_of_it_also_the_second_time() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let address = net.clients[&ids[0]].address;
    // Right after a check, so that it is as long as can be until the next two.
    while !net.flight.iter().any(|it| it.from == address) {
        net.run(Duration::from_millis(1));
    }
    net.run(2 * WAY);
    net.leave(ids[0]);
    let mut is_lost = false;
    for _ in 0..12_500 {
        let answers = net.flight.iter().filter(|it| it.to == address).count();
        if !is_lost && answers > 0 {
            net.flight.retain(|it| it.to != address);
            is_lost = true;
        }
        net.run(Duration::from_millis(1));
    }
    assert!(is_lost);
    assert_eq!(net.clients[&ids[0]].transport.state(), State::Disconnected);
}

#[test]
fn whoever_is_taken_out_neither_speaks_nor_hears() {
    let mut net = Net::new(options());
    let ids = net.room(1, 3);
    net.say(ids[0]);
    net.run(SOON);
    net.heard(ids[1]);
    net.leave(ids[0]);
    net.leave(ids[0]);
    net.say(ids[0]);
    let said = net.say(ids[1]);
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 0);
    assert_eq!(net.heard(ids[0]).len(), 0);
    assert_eq!(net.heard(ids[2]).last(), Some(&said));
    let ssrc = net.clients[&ids[0]].place.ssrc;
    assert_eq!(net.told(ids[1]), [goodbye(ssrc)]);
    // It hears of it with its next check.
    net.run(Duration::from_secs(7));
    assert_eq!(net.clients[&ids[0]].transport.state(), State::Disconnected);
    assert!(net.sfu.peers.contains_key(&ids[0]));
    net.run(Duration::from_secs(7));
    assert!(!net.sfu.peers.contains_key(&ids[0]));
    assert_eq!(net.sfu.peers.len(), 2);
    assert_eq!(net.events, []);
    net.leave(ids[0]);

    // Of one that never said a word nobody has to be told.
    net.leave(ids[2]);
    net.run(SOON);
    assert_eq!(net.told(ids[1]).len(), 0);
}

#[test]
fn whoever_vanishes_is_gone_after_a_while() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let client = net.vanish(ids[0]);
    let ssrc = net.clients[&ids[1]].place.ssrc;
    net.say(ids[1]);
    // It never said anything, so nobody has to be told.
    for _ in 0..8 {
        net.run(Duration::from_secs(5));
        net.send(ids[1], &report(ssrc));
    }
    assert_eq!(net.events, [Event::Gone(ids[0], Gone::Disconnected)]);
    assert_eq!(net.told(ids[1]).len(), 0);
    net.events.clear();

    // The same address again, for another client.
    let again = net.join_from(1, client.address).expect("a place");
    net.run(Duration::from_millis(400));
    assert_eq!(net.events, [Event::Connected(again)]);
    net.say(again);
    net.run(SOON);
    assert_eq!(net.heard(ids[1]).len(), 1);
    let gone = net.vanish(again).place.ssrc;
    for _ in 0..8 {
        net.run(Duration::from_secs(5));
        net.send(ids[1], &report(ssrc));
    }
    assert_eq!(net.told(ids[1]), [goodbye(gone)]);
}

#[test]
fn whoever_comes_back_from_the_same_address_is_heard() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    net.leave(ids[0]);
    let address = net.vanish(ids[0]).address;
    let again = net.join_from(1, address).expect("a place");
    net.run(Duration::from_millis(400));
    // Also in the moment in which the place from before is forgotten.
    for _ in 0..750 {
        net.say(again);
        net.run(FRAME);
    }
    net.run(SOON);
    assert_eq!(net.sfu.peers.len(), 2);
    assert_eq!(net.heard(ids[1]).len(), 750);
}

#[test]
fn whoever_never_comes_is_given_up() {
    let mut net = Net::new(options());
    let id = net.join(1);
    net.vanish(id);
    net.run(Duration::from_secs(39));
    assert_eq!(net.events, []);
    net.run(Duration::from_secs(2));
    let failed = Gone::Failed(Failure::NoPath);
    assert_eq!(net.events, [Event::Gone(id, failed)]);
    net.run(Duration::from_secs(14));
    assert!(net.is_empty(), "{:?}", net.sfu);
}

/// Someone who has a place at the server sends from an address that is another client's.
/// It answers each check, and does nothing else.
#[test]
fn whoever_does_not_finish_is_given_up() {
    let mut net = Net::new(options());
    let id = net.join(1);
    net.only_checks = true;
    net.run(Duration::from_secs(39));
    assert!(net.sfu.peers[&id].path.is_some());
    assert_eq!(net.events, []);
    net.run(Duration::from_secs(2));
    assert_eq!(net.events, [Event::Gone(id, Gone::TooSlow)]);
    // Those who are connected stay.
    let mut net = Net::new(options());
    net.room(1, 2);
    net.run(Duration::from_secs(60));
    assert_eq!(net.events, []);
}

#[test]
fn nobody_takes_the_address_of_another() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let address = net.clients[&ids[0]].address;
    // The answers go to the newest client there, as if it were that one's network.
    let thief = net.join_from(2, address).expect("a place");
    net.run(Duration::from_millis(100));
    net.vanish(thief);
    let said = net.say(ids[0]);
    net.run(SOON);
    assert_eq!(net.heard(ids[1]), [said]);
}

/// The same, but first. It costs one check with a forged address, and must not keep the other one
/// away.
#[test]
fn nobody_holds_an_address_against_its_owner() {
    let mut net = Net::new(options());
    let other = net.room(1, 1)[0];
    let address = at("192.0.2.77:5555");
    let own = Credentials::generate().expect("credentials");
    let place = net.sfu.join(net.now, 2, &own, &[9; FINGERPRINT]);
    let place = place.expect("a place");
    let send = |net: &mut Net| {
        let check = forged(&place, &own);
        net.with_sfu(|sfu, now, sent| {
            sfu.receive(now, at(HOST), address, &check, &mut into(sent, now));
        });
    };
    send(&mut net);
    assert_eq!(net.sfu.paths.len(), 2);
    net.run(SOON);
    let owner = net.join_from(1, address).expect("a place");
    // Until it has nominated the address, and again and again after that.
    net.run(Duration::from_millis(60));
    for _ in 0..340 {
        if net.sfu.peers[&owner].path.is_some() {
            send(&mut net);
        }
        net.run(Duration::from_millis(1));
    }
    // The forger's place is over, as it cannot be used any more.
    let forged = Event::Gone(place.peer, Gone::Disconnected);
    assert_eq!(net.events, [forged, Event::Connected(owner)]);
    let said = net.say(owner);
    net.run(SOON);
    assert_eq!(net.heard(other), [said]);
}

/// A check that is forged while the owner's handshake is under way takes the address. The owner does
/// not have to wait until the handshake is given up to hear of it.
#[test]
fn whoever_loses_their_address_hears_of_it_soon() {
    for wait in [0, 20, 45, 70] {
        let mut net = Net::new(options());
        let address = at("192.0.2.77:5555");
        let own = Credentials::generate().expect("credentials");
        let place = net.sfu.join(net.now, 2, &own, &[9; FINGERPRINT]);
        let place = place.expect("a place");
        let owner = net.join_from(1, address).expect("a place");
        while net.sfu.peers[&owner].path.is_none() {
            net.run(Duration::from_millis(1));
        }
        net.run(Duration::from_millis(wait));
        assert_eq!(net.events, [], "{wait}");
        let check = forged(&place, &own);
        net.with_sfu(|sfu, now, sent| {
            sfu.receive(now, at(HOST), address, &check, &mut into(sent, now));
        });
        assert_eq!(net.events, [Event::Gone(owner, Gone::Disconnected)]);
        net.run(Duration::from_secs(7));
        let state = net.clients[&owner].transport.state();
        assert!(
            matches!(state, State::Disconnected | State::Failed(_)),
            "{wait}: {state:?}"
        );
    }
}

#[test]
fn there_is_an_end_to_the_places() {
    let mut net = Net::new(Options {
        most_in_room: 2,
        most: 3,
        ..options()
    });
    let ids = net.room(1, 2);
    assert_eq!(net.try_join(1), Err(JoinError::RoomFull));
    net.join(2);
    assert_eq!(net.try_join(2), Err(JoinError::ServerFull));
    // Whoever leaves makes room at once, also if all of them come back.
    net.leave(ids[0]);
    let mut last = net.join(1);
    assert_eq!(net.try_join(2), Err(JoinError::ServerFull));
    // However often that is, no more of those who left are kept than there are places.
    for _ in 0..20 {
        net.leave(last);
        last = net.join(1);
        assert!(net.sfu.peers.len() <= 6, "{:?}", net.sfu);
    }
    let kept = |id| net.sfu.peers.contains_key(id);
    assert!(kept(&last) && kept(&ids[1]) && !kept(&ids[0]));
    net.run(Duration::from_secs(14));
    assert_eq!(net.sfu.peers.len(), 3);
}

#[test]
fn junk_changes_nothing() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let from = [net.clients[&ids[0]].address, at("198.51.100.7:9")];
    let fragment = net.clients[&ids[0]].place.credentials.ufrag().to_owned();
    for _ in 0..3000 {
        let length = net.random.below(200) as usize;
        let mut data: Vec<u8> = (0..length).map(|_| net.random.below(256) as u8).collect();
        match net.random.below(3) {
            0 => {}
            1 => {
                let transaction = stun::new_transaction().expect("one");
                let mut check =
                    stun::Writer::new(stun::Class::Request, 1, transaction).expect("a check");
                check.username(&format!("{fragment}:abcd")).expect("a name");
                data = check.finish(None).expect("a message");
            }
            _ => data.splice(..0, [0x80, 111]).for_each(drop),
        }
        let from = from[net.random.below(2) as usize];
        net.with_sfu(|sfu, now, sent| {
            sfu.receive(now, at(HOST), from, &data, &mut into(sent, now));
        });
    }
    let said = net.say(ids[0]);
    net.run(SOON);
    assert_eq!(net.heard(ids[1]), [said]);
    assert_eq!(net.events, []);
}

/// Clients come, speak, go and vanish as they like, on a network that loses some of it. Nobody
/// hears a room that they are not in, or anything that was not said there.
#[test]
fn rooms_stay_apart_whatever_happens() {
    // Without this, it could be that nobody ever heard anything.
    let mut heard = 0;
    for seed in 0..12 {
        let mut net = Net::new(options());
        net.random = Random(seed);
        net.loss = seed % 3 * 10;
        // Who is in which room, and what was said there.
        let mut rooms: BTreeMap<PeerId, u64> = BTreeMap::new();
        let mut said: BTreeMap<u64, Vec<Vec<u8>>> = BTreeMap::new();
        let mut check = |net: &mut Net, id: PeerId, room: u64, said: &[Vec<u8>]| {
            let own = net.clients[&id].place.ssrc;
            for packet in net.heard(id) {
                let ssrc = rtp::Packet::parse(&packet).expect("voice").header.ssrc;
                assert!(ssrc != own && said.contains(&packet), "{seed}: {room}");
                heard += 1;
            }
        };
        for _ in 0..600 {
            let room = net.random.below(3);
            let who = net.random.below(rooms.len().max(1) as u64) as usize;
            let who = rooms.keys().nth(who).copied();
            match (net.random.below(30), who) {
                (0..=2, _) => {
                    if let Ok(id) = net.try_join(room) {
                        rooms.insert(id, room);
                    }
                }
                (way @ (3 | 4), Some(id)) => {
                    let room = rooms.remove(&id).expect("a room");
                    check(&mut net, id, room, said.entry(room).or_default());
                    if way == 3 {
                        net.leave(id);
                    }
                    net.vanish(id);
                }
                (_, Some(id)) => {
                    if net.clients[&id].transport.state() == State::Connected {
                        let packet = net.say(id);
                        said.entry(rooms[&id]).or_default().push(packet);
                    }
                }
                (_, None) => {}
            }
            let time = net.random.below(60);
            net.run(Duration::from_millis(time));
        }
        net.run(SOON);
        for (id, room) in &rooms {
            check(&mut net, *id, *room, said.entry(*room).or_default());
        }
        for id in rooms.keys() {
            net.leave(*id);
        }
        net.clients.clear();
        net.run(Duration::from_secs(60));
        assert!(
            net.is_empty(),
            "{seed}: {:?} {:?}",
            net.sfu,
            net.now - net.start
        );
    }
    assert!(heard > 1500, "{heard}");
}

/// SRTP takes a source that has jumped far ahead for one from before, and nobody would hear it.
#[test]
fn whoever_said_much_unheard_gets_a_new_place_to_speak_again() {
    for (unheard, is_too_far) in [(UNHEARD - 1, false), (UNHEARD, true)] {
        let mut net = Net::new(options());
        let ids = net.room(1, 2);
        let may_speak = |net: &mut Net, may_speak| {
            let id = ids[0];
            net.with_sfu(|sfu, now, sent| {
                sfu.set_may_speak(now, id, may_speak, &mut into(sent, now));
            });
        };
        net.say(ids[0]);
        net.run(SOON);
        assert_eq!(net.heard(ids[1]).len(), 1);
        may_speak(&mut net, false);
        for n in 0..unheard {
            net.say(ids[0]);
            if n % 100 == 0 {
                net.run(Duration::from_millis(1));
            }
        }
        net.run(SOON);
        assert_eq!(net.heard(ids[1]).len(), 0);
        // It is said again and again that it may not.
        may_speak(&mut net, false);
        assert_eq!(net.events, []);
        may_speak(&mut net, true);
        if is_too_far {
            assert_eq!(net.events, [Event::Gone(ids[0], Gone::TooFarAhead)]);
            continue;
        }
        assert_eq!(net.events, []);
        let said = net.say(ids[0]);
        net.run(SOON);
        assert_eq!(net.heard(ids[1]), [said]);
    }
}

/// Nobody has heard it before, so nobody takes it for something old.
#[test]
fn whoever_was_never_heard_keeps_the_place() {
    let mut net = Net::new(options());
    let ids = net.room(1, 2);
    let peer = net.sfu.peers.get_mut(&ids[0]).expect("there");
    peer.may_speak = false;
    let now = net.now;
    let own = peer.ssrc;
    for n in 0..=UNHEARD {
        assert!(!peer.may_say(&voice(own, n as u16), now));
    }
    let id = ids[0];
    net.with_sfu(|sfu, now, sent| sfu.set_may_speak(now, id, true, &mut into(sent, now)));
    assert_eq!(net.events, []);
}
