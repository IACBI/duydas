//! What it costs the server to pass voice on (ADR 0114): `cargo run --release -p duydas-server
//! --example voice`. Rooms of several sizes, in which some speak without a pause, for ten seconds of
//! talk. Only the work of the server's part is timed. Sending takes the system some time on top,
//! which is timed apart, on the loopback interface.

#![allow(clippy::print_stdout)]

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_server::sfu::{Options, Sfu};
use duydas_voice::dtls::Certificate;
use duydas_voice::ice::{Agent, Config, Credentials, Mode};
use duydas_voice::media::PAYLOAD_TYPE;
use duydas_voice::rtcp;
use duydas_voice::rtp::{self, Form, Header};
use duydas_voice::transport::{State, Transport};

const HOST: ([u8; 4], u16) = ([203, 0, 113, 5], 3478);
const FRAME: Duration = Duration::from_millis(20);
const FRAMES: u16 = 500;

struct Client {
    ssrc: u32,
    address: SocketAddr,
    transport: Transport,
}

type Datagram = (SocketAddr, SocketAddr, Vec<u8>);

fn main() {
    println!("| In the room | Speaking | Of one core | For each packet sent | Joining |");
    println!("|---|---|---|---|---|");
    for (size, speaking) in [(5, 5), (25, 3), (25, 25), (100, 3)] {
        measure(size, speaking);
    }
    sending();
}

fn measure(size: u16, speaking: usize) {
    let host = SocketAddr::from(HOST);
    let certificate = || Arc::new(Certificate::generate().expect("a certificate"));
    let own = certificate();
    let options = Options {
        hosts: vec![host],
        most_in_room: usize::from(size),
        most: usize::from(size),
    };
    let mut sfu = Sfu::new(certificate(), options);
    let mut clients: HashMap<SocketAddr, Client> = HashMap::new();
    let start = Instant::now();
    let mut joining = Duration::ZERO;
    for number in 0..size {
        let address = SocketAddr::from(([192, 0, 2, 10], 40_000 + number));
        let credentials = Credentials::generate().expect("credentials");
        let agent = Agent::new(
            Mode::Full,
            credentials,
            &[address],
            Config::default(),
            start,
        );
        let mut transport = Transport::new(agent.expect("an agent"), Arc::clone(&own));
        let from = Instant::now();
        let place = sfu
            .join(
                start,
                1,
                transport.agent().credentials(),
                &transport.fingerprint(),
            )
            .expect("a place");
        joining += from.elapsed();
        transport
            .set_remote(
                &place.credentials,
                &place.candidates,
                &place.fingerprint,
                start,
            )
            .expect("the server");
        let client = Client {
            ssrc: place.ssrc,
            address,
            transport,
        };
        clients.insert(address, client);
    }

    // A network without delay, until all are connected.
    let mut now = start;
    while clients
        .values()
        .any(|client| client.transport.state() != State::Connected)
    {
        now += Duration::from_millis(5);
        assert!(now - start < Duration::from_secs(5), "they do not connect");
        for client in clients.values_mut() {
            client.transport.handle_timeout(now);
        }
        loop {
            let mut to_server = Vec::new();
            for client in clients.values_mut() {
                while let Some(it) = client.transport.poll_transmit() {
                    to_server.push((it.local, it.data));
                }
            }
            if to_server.is_empty() {
                break;
            }
            let mut to_clients: Vec<Datagram> = Vec::new();
            let mut send = |from, to, data: &[u8]| to_clients.push((from, to, data.to_vec()));
            let from = Instant::now();
            for (address, data) in to_server {
                sfu.receive(now, host, address, &data, &mut send);
            }
            joining += from.elapsed();
            for (from, to, data) in to_clients {
                let client = clients.get_mut(&to).expect("a client");
                let _ = client.transport.receive(now, to, from, &data);
            }
        }
    }

    // As every client does within seconds. The server then keeps nothing of the handshake any more.
    for client in clients.values_mut() {
        let (mut report, mut out) = (Vec::new(), Vec::new());
        rtcp::write_receiver_report(&mut report, client.ssrc, &[]).expect("a report");
        let sent = client.transport.send_rtcp(now, &report, &mut out);
        sent.expect("connected");
        sfu.receive(now, host, client.address, &out, &mut |_, _, _: &[u8]| {});
    }

    let speakers: Vec<SocketAddr> = clients.keys().copied().take(speaking).collect();
    let mut busy = Duration::ZERO;
    let mut sent = 0u32;
    for sequence in 1..=FRAMES {
        now += FRAME;
        let mut said = Vec::new();
        for address in &speakers {
            let client = clients.get_mut(address).expect("a client");
            let header = Header {
                marker: false,
                payload_type: PAYLOAD_TYPE,
                sequence,
                timestamp: u32::from(sequence) * 960,
                ssrc: client.ssrc,
            };
            let (mut packet, mut out) = (Vec::new(), Vec::new());
            rtp::write(&header, &[], &[], Form::OneByte, &[7; 80], &mut packet).expect("a packet");
            client
                .transport
                .send_rtp(now, &packet, &mut out)
                .expect("connected");
            said.push((client.address, out));
        }
        let from = Instant::now();
        for (address, data) in &said {
            sfu.receive(now, host, *address, data, &mut |_, _, _: &[u8]| sent += 1);
        }
        busy += from.elapsed();
        // Their checks, without which the server would let them go.
        for client in clients.values_mut() {
            client.transport.handle_timeout(now);
            while let Some(it) = client.transport.poll_transmit() {
                let mut back: Vec<Datagram> = Vec::new();
                let mut send = |from, to, data: &[u8]| back.push((from, to, data.to_vec()));
                sfu.receive(now, host, it.local, &it.data, &mut send);
                for (from, to, data) in back {
                    let _ = client.transport.receive(now, to, from, &data);
                }
            }
        }
    }
    let expected = u32::from(FRAMES) * speaking as u32 * u32::from(size - 1);
    assert_eq!(sent, expected, "none is lost");
    println!(
        "| {size} | {speaking} | {:.2}% | {:.2} µs | {:.1} ms |",
        busy.as_secs_f64() / (FRAME * u32::from(FRAMES)).as_secs_f64() * 100.0,
        busy.as_secs_f64() * 1e6 / f64::from(sent),
        joining.as_secs_f64() * 1e3 / f64::from(size),
    );
}

fn sending() {
    let socket = || UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
    let (one, other) = (socket(), socket());
    let to = other.local_addr().expect("its address");
    other
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("a timeout");
    let (data, mut buffer) = ([7; 102], [0; 200]);
    let mut busy = Duration::ZERO;
    for _ in 0..20_000 {
        let from = Instant::now();
        one.send_to(&data, to).expect("sent");
        busy += from.elapsed();
        other.recv_from(&mut buffer).expect("received");
    }
    println!(
        "\nSending a packet on a socket: {:.1} µs",
        busy.as_secs_f64() * 1e6 / 20_000.0
    );
}
