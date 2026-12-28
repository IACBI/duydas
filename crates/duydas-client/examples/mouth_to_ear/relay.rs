//! A stand-in for the SFU, for tests and measurements: it ends each client's ICE, DTLS and SRTP
//! and passes every packet on to the other clients, after a delay and with losses.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use duydas_client::voice::{Identity, Place};
use duydas_voice::dtls::Certificate;
use duydas_voice::ice::{Agent, Config, Credentials, Mode};
use duydas_voice::transport::{Received, Transport};

/// What the network between two clients does to a packet.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Network {
    /// How long it takes one way.
    pub(crate) delay: Duration,
    /// The share it loses, from 0 to 1.
    pub(crate) loss: f64,
    /// How many speakers each client is to the others: the same voice, under as many SSRCs.
    pub(crate) speakers: u32,
}

/// The relay, which runs until it is dropped.
pub(crate) struct Relay {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// The relay's end for one client.
struct Leg {
    socket: UdpSocket,
    local: SocketAddr,
    transport: Transport,
    /// What the client sends as.
    ssrc: u32,
    /// What is on its way to the client, and when it arrives.
    flight: VecDeque<(Instant, Packet)>,
}

#[derive(Clone)]
enum Packet {
    Rtp(Vec<u8>),
    Rtcp(Vec<u8>),
}

impl Packet {
    /// The packet as `speakers` sources send it. Reports are the first one's only.
    fn copies(&self, speakers: u32) -> impl Iterator<Item = Self> + '_ {
        let count = if matches!(self, Self::Rtp(_)) {
            speakers
        } else {
            1
        };
        (0..count).map(|speaker| {
            let mut copy = self.clone();
            // The SSRC is the fixed header's third word (RFC 3550 §5.1).
            if let Self::Rtp(data) = &mut copy
                && let Some(ssrc) = data.get_mut(8..12)
            {
                ssrc[3] ^= speaker as u8;
            }
            copy
        })
    }
}

impl Relay {
    /// Starts a relay on the loopback interface for `clients`, and gives what each is to
    /// connect to.
    pub(crate) fn start(clients: &[&Identity], network: Network) -> (Self, Vec<Place>) {
        let mut legs: Vec<Leg> = clients
            .iter()
            .zip(1..)
            .map(|(client, ssrc)| Leg::new(client, ssrc << 8))
            .collect();
        let places = legs.iter().map(Leg::place).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                let mut random = 1;
                while !stop.load(Ordering::Relaxed) {
                    for index in 0..legs.len() {
                        for packet in legs[index].turn() {
                            if unit(&mut random) < network.loss {
                                continue;
                            }
                            let arrives = Instant::now() + network.delay;
                            for (other, leg) in legs.iter_mut().enumerate() {
                                if other != index {
                                    let copies = packet.copies(network.speakers);
                                    leg.flight.extend(copies.map(|copy| (arrives, copy)));
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_micros(500));
                }
            }
        });
        let relay = Self {
            stop,
            thread: Some(thread),
        };
        (relay, places)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Leg {
    fn new(client: &Identity, ssrc: u32) -> Self {
        let now = Instant::now();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        socket.set_nonblocking(true).expect("non-blocking");
        let local = socket.local_addr().expect("its address");
        let credentials = Credentials::generate().expect("credentials");
        let agent = Agent::new(Mode::Lite, credentials, &[local], Config::default(), now)
            .expect("an agent");
        let certificate = Arc::new(Certificate::generate().expect("a certificate"));
        let mut transport = Transport::new(agent, certificate);
        transport
            .set_remote(client.credentials(), &[], &client.fingerprint(), now)
            .expect("the client");
        Self {
            socket,
            local,
            transport,
            ssrc,
            flight: VecDeque::new(),
        }
    }

    fn place(&self) -> Place {
        Place {
            credentials: self.transport.agent().credentials().clone(),
            candidates: self.transport.agent().candidates().to_vec(),
            fingerprint: self.transport.fingerprint(),
            ssrc: self.ssrc,
            tunnel: None,
        }
    }

    /// Sends what is due, and gives what the client sent.
    fn turn(&mut self) -> Vec<Packet> {
        let now = Instant::now();
        let mut came = Vec::new();
        let mut buffer = [0; 2048];
        while let Ok((length, from)) = self.socket.recv_from(&mut buffer) {
            match self
                .transport
                .receive(now, self.local, from, &buffer[..length])
            {
                Some(Received::Rtp(packet)) => came.push(Packet::Rtp(packet.to_vec())),
                Some(Received::Rtcp(packet)) => came.push(Packet::Rtcp(packet.to_vec())),
                None => {}
            }
        }
        if self.transport.poll_timeout().is_some_and(|at| at <= now) {
            self.transport.handle_timeout(now);
        }
        while let Some(datagram) = self.transport.poll_transmit() {
            let _ = self.socket.send_to(&datagram.data, datagram.remote);
        }
        while self.flight.front().is_some_and(|(at, _)| *at <= now) {
            let (_, packet) = self.flight.pop_front().expect("a packet");
            let mut out = Vec::new();
            let sent = match &packet {
                Packet::Rtp(packet) => self.transport.send_rtp(now, packet, &mut out),
                Packet::Rtcp(packet) => self.transport.send_rtcp(now, packet, &mut out),
            };
            if let Ok(path) = sent {
                let _ = self.socket.send_to(&out, path.remote);
            }
        }
        came
    }
}

/// A number from 0 to 1 (SplitMix64).
fn unit(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}
