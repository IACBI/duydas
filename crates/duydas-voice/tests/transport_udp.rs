//! The transport over real UDP sockets on the loopback interface: ICE, the DTLS-SRTP handshake
//! and SRTP, end to end, as the simulated network in the unit tests cannot show.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use duydas_voice::dtls::Certificate;
use duydas_voice::ice::{Agent, Config, Credentials, Mode};
use duydas_voice::rtp::{self, Form, Header};
use duydas_voice::transport::{Received, State, Transport};

struct End {
    socket: UdpSocket,
    transport: Transport,
    heard: Vec<Vec<u8>>,
}

impl End {
    fn new(mode: Mode, now: Instant) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket");
        socket.set_nonblocking(true).expect("non-blocking");
        let host = socket.local_addr().expect("its address");
        let credentials = Credentials::generate().expect("credentials");
        let agent =
            Agent::new(mode, credentials, &[host], Config::default(), now).expect("an agent");
        let certificate = Arc::new(Certificate::generate().expect("a certificate"));
        Self {
            socket,
            transport: Transport::new(agent, certificate),
            heard: Vec::new(),
        }
    }

    fn host(&self) -> SocketAddr {
        self.socket.local_addr().expect("its address")
    }

    /// Sends what is due, and takes what came.
    fn turn(&mut self, now: Instant) {
        if self
            .transport
            .poll_timeout()
            .is_some_and(|time| time <= now)
        {
            self.transport.handle_timeout(now);
        }
        while let Some(transmit) = self.transport.poll_transmit() {
            assert_eq!(transmit.local, self.host());
            self.socket
                .send_to(&transmit.data, transmit.remote)
                .expect("sent");
        }
        let mut buffer = [0; 1500];
        loop {
            match self.socket.recv_from(&mut buffer) {
                Ok((length, from)) => {
                    let local = self.host();
                    if let Some(Received::Rtp(packet)) =
                        self.transport
                            .receive(Instant::now(), local, from, &buffer[..length])
                    {
                        self.heard.push(packet.to_vec());
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                // Windows reports an ICMP port unreachable from an earlier send this way.
                Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                Err(error) => panic!("receiving failed: {error}"),
            }
        }
    }

    fn speak(&mut self, sequence: u16, ssrc: u32) -> Vec<u8> {
        let header = Header {
            marker: false,
            payload_type: 111,
            sequence,
            timestamp: u32::from(sequence) * 960,
            ssrc,
        };
        let mut packet = Vec::new();
        rtp::write(
            &header,
            &[],
            &[],
            Form::OneByte,
            &[sequence as u8; 60],
            &mut packet,
        )
        .expect("a packet");
        let mut out = Vec::new();
        let path = self
            .transport
            .send_rtp(Instant::now(), &packet, &mut out)
            .expect("protected");
        assert_eq!(path.local, self.host());
        self.socket.send_to(&out, path.remote).expect("sent");
        packet
    }
}

#[test]
fn a_call_connects_and_carries_voice_over_udp() {
    let start = Instant::now();
    let mut client = End::new(Mode::Full, start);
    let mut sfu = End::new(Mode::Lite, start);
    let (client_credentials, sfu_credentials) = (
        client.transport.agent().credentials().clone(),
        sfu.transport.agent().credentials().clone(),
    );
    let sfu_candidates = sfu.transport.agent().candidates().to_vec();
    let (client_print, sfu_print) = (client.transport.fingerprint(), sfu.transport.fingerprint());
    sfu.transport
        .set_remote(&client_credentials, &[], &client_print, start)
        .expect("set");
    client
        .transport
        .set_remote(&sfu_credentials, &sfu_candidates, &sfu_print, start)
        .expect("set");

    let connected = |end: &End| end.transport.state() == State::Connected;
    while !(connected(&client) && connected(&sfu)) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{client:?}",
            client = client.transport
        );
        let now = Instant::now();
        client.turn(now);
        sfu.turn(now);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        client
            .transport
            .path()
            .map(|path| (path.local, path.remote)),
        Some((client.host(), sfu.host()))
    );

    let mut said = (Vec::new(), Vec::new());
    for sequence in 0..50 {
        said.0.push(client.speak(sequence, 0x1111));
        said.1.push(sfu.speak(sequence, 0x2222));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while (sfu.heard.len() < 50 || client.heard.len() < 50) && Instant::now() < deadline {
        let now = Instant::now();
        client.turn(now);
        sfu.turn(now);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Loopback loses nothing and keeps the order.
    assert_eq!(sfu.heard, said.0);
    assert_eq!(client.heard, said.1);
}
