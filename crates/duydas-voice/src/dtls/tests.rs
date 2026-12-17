use super::*;
use crate::rtp::{self, Form, Header};

/// Two sessions and the network between them: `delay` each way, nothing lost.
struct Pair {
    client: Session,
    server: Session,
    now: Instant,
    /// Datagrams on their way: when they arrive, whether to the server, the bytes.
    flight: Vec<(Instant, bool, Vec<u8>)>,
}

const DELAY: Duration = Duration::from_millis(15);

fn certificate() -> Arc<Certificate> {
    Arc::new(Certificate::generate().expect("a certificate"))
}

impl Pair {
    fn new() -> Self {
        let (client, server) = (certificate(), certificate());
        let now = Instant::now();
        Self {
            client: Session::new(Role::Client, client.clone(), &server.fingerprint(), now)
                .expect("a client"),
            server: Session::new(Role::Server, server, &client.fingerprint(), now)
                .expect("a server"),
            now,
            flight: Vec::new(),
        }
    }

    /// Runs until nothing is on its way and neither side waits for anything before `until`.
    fn run(&mut self, until: Instant) {
        loop {
            while let Some(datagram) = self.client.poll_transmit() {
                self.flight.push((self.now + DELAY, true, datagram));
            }
            while let Some(datagram) = self.server.poll_transmit() {
                self.flight.push((self.now + DELAY, false, datagram));
            }
            let next = [self.client.poll_timeout(), self.server.poll_timeout()]
                .into_iter()
                .flatten()
                .chain(self.flight.iter().map(|(at, ..)| *at))
                .min();
            let Some(next) = next.filter(|next| *next <= until) else {
                return;
            };
            self.now = self.now.max(next);
            let now = self.now;
            let (due, later): (Vec<_>, Vec<_>) =
                self.flight.drain(..).partition(|(at, ..)| *at <= now);
            self.flight = later;
            for (_, to_server, datagram) in due {
                if to_server {
                    self.server.receive(now, &datagram);
                } else {
                    self.client.receive(now, &datagram);
                }
            }
            self.client.handle_timeout(now);
            self.server.handle_timeout(now);
        }
    }
}

fn rtp(sequence: u16, ssrc: u32) -> Vec<u8> {
    let header = Header {
        marker: false,
        payload_type: 111,
        sequence,
        timestamp: u32::from(sequence) * 960,
        ssrc,
    };
    let mut out = Vec::new();
    rtp::write(&header, &[], &[], Form::OneByte, &[0x5a; 80], &mut out).expect("written");
    out
}

/// Protects `packet` with `sender` and opens it with `receiver`.
fn carried(
    sender: &mut Outbound,
    receiver: &mut Inbound,
    packet: &[u8],
) -> Result<(), srtp::Error> {
    let (mut protected, mut opened) = (Vec::new(), Vec::new());
    sender.protect_rtp(packet, &mut protected)?;
    assert_ne!(protected[12..], packet[12..], "encrypted");
    receiver.unprotect_rtp(&protected, &mut opened)?;
    assert_eq!(opened, packet);
    Ok(())
}

#[test]
fn the_handshake_gives_each_end_the_others_keys() {
    let mut pair = Pair::new();
    assert_eq!(pair.client.role(), Role::Client);
    assert_eq!(pair.server.role(), Role::Server);
    assert_eq!(pair.client.srtp().err(), Some(Error::NotConnected));
    // The client's first retransmission is due a second after it said hello.
    assert_eq!(
        pair.client.poll_timeout(),
        Some(pair.now + Duration::from_secs(1))
    );
    assert_eq!(
        pair.server.poll_timeout(),
        Some(pair.now + Duration::from_secs(123))
    );
    let start = pair.now;
    pair.run(start + Duration::from_secs(5));
    assert_eq!(pair.client.state(), State::Connected);
    assert_eq!(pair.server.state(), State::Connected);
    // Two round trips.
    assert_eq!(pair.now, start + 4 * DELAY);
    assert_eq!(pair.client.poll_timeout(), None);
    let (mut client_out, mut client_in) = pair.client.srtp().expect("the client's contexts");
    let (mut server_out, mut server_in) = pair.server.srtp().expect("the server's contexts");
    assert_eq!(client_out.profile(), Profile::Aes128CmHmacSha1_80);
    for sequence in 0..50 {
        carried(&mut client_out, &mut server_in, &rtp(sequence, 0x1111))
            .expect("the server opens the client's packets");
        carried(&mut server_out, &mut client_in, &rtp(sequence, 0x2222))
            .expect("the client opens the server's packets");
    }
    // Each direction has its own key: what an end sends, it cannot open itself.
    let (mut own, mut opened) = (Vec::new(), Vec::new());
    client_out
        .protect_rtp(&rtp(100, 0x1111), &mut own)
        .expect("protected");
    assert_eq!(
        client_in.unprotect_rtp(&own, &mut opened),
        Err(srtp::Error::Authentication)
    );
}

#[test]
fn the_contexts_are_given_once() {
    let mut pair = Pair::new();
    let start = pair.now;
    pair.run(start + Duration::from_secs(5));
    let first = pair.client.srtp();
    assert!(first.is_ok());
    assert_eq!(pair.client.srtp().err(), Some(Error::Taken));
    // Closed, a session gives nothing.
    pair.server.close(pair.now);
    assert_eq!(pair.server.state(), State::Closed);
    assert_eq!(pair.server.srtp().err(), Some(Error::NotConnected));
    let now = pair.now;
    pair.run(now + Duration::from_secs(1));
    assert_eq!(pair.client.state(), State::Closed);
    assert_eq!(pair.client.srtp().err(), Some(Error::Taken));
}

#[test]
fn another_certificate_is_refused_and_gives_no_keys() {
    let (client, server, stranger) = (certificate(), certificate(), certificate());
    let now = Instant::now();
    let mut pair = Pair {
        client: Session::new(Role::Client, client.clone(), &stranger.fingerprint(), now)
            .expect("a client"),
        server: Session::new(Role::Server, server, &client.fingerprint(), now).expect("a server"),
        now,
        flight: Vec::new(),
    };
    pair.run(now + Duration::from_secs(5));
    assert_eq!(pair.client.state(), State::Failed(Failure::Fingerprint));
    assert!(matches!(pair.server.state(), State::Failed(_)));
    assert_eq!(pair.client.srtp().err(), Some(Error::NotConnected));
    assert_eq!(pair.server.srtp().err(), Some(Error::NotConnected));
}

#[test]
fn times_before_the_first_are_taken_as_it() {
    let now = Instant::now();
    let later = now + Duration::from_secs(3);
    let mut session = Session::new(
        Role::Client,
        certificate(),
        &certificate().fingerprint(),
        later,
    )
    .expect("a client");
    assert_eq!(session.poll_timeout(), Some(later + Duration::from_secs(1)));
    session.handle_timeout(now);
    assert_eq!(session.poll_timeout(), Some(later + Duration::from_secs(1)));
    assert!(session.poll_transmit().is_some());
    assert!(session.poll_transmit().is_none());
    // At the deadline, and not a moment before, the hello goes again.
    session.handle_timeout(later + Duration::from_millis(999));
    assert!(session.poll_transmit().is_none());
    session.handle_timeout(later + Duration::from_secs(1));
    assert!(session.poll_transmit().is_some());
    assert_eq!(session.poll_timeout(), Some(later + Duration::from_secs(3)));
}
