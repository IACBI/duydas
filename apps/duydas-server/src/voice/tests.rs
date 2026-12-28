//! Real clients over real sockets, on the loopback interface.

use std::sync::mpsc;

use duydas_voice::ice::{self, Agent, Config, Mode};
use duydas_voice::media::PAYLOAD_TYPE;
use duydas_voice::rtp::{Form, Header};
use duydas_voice::transport::{Received, State, Transport};
use duydas_voice::{rtcp, rtp};

use super::*;

/// Much longer than anything takes, also on a machine that is busy.
const PATIENCE: Duration = Duration::from_secs(30);

struct Client {
    place: Place,
    socket: UdpSocket,
    address: SocketAddr,
    transport: Transport,
    voice: Vec<Vec<u8>>,
    reports: Vec<Vec<u8>>,
    /// Its place has a tunnel, and there is no other way.
    tunnel: Option<u64>,
}

impl Client {
    /// What came through the tunnel, and what is to go through it.
    fn work_through(&mut self, came: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let (now, from) = (Instant::now(), TUNNEL_SERVER);
        for data in came {
            match self.transport.receive(now, self.address, from, data) {
                Some(Received::Rtp(packet)) => self.voice.push(packet.to_vec()),
                Some(Received::Rtcp(packet)) => self.reports.push(packet.to_vec()),
                None => {}
            }
        }
        self.transport.handle_timeout(now);
        let mut out = Vec::new();
        while let Some(it) = self.transport.poll_transmit() {
            assert_eq!(it.remote, TUNNEL_SERVER);
            out.push(it.data);
        }
        out
    }

    fn work(&mut self) {
        if self.tunnel.is_some() {
            return;
        }
        let mut buffer = [0; 2048];
        while let Ok((length, from)) = self.socket.recv_from(&mut buffer) {
            let data = &buffer[..length];
            let now = Instant::now();
            match self.transport.receive(now, self.address, from, data) {
                Some(Received::Rtp(packet)) => self.voice.push(packet.to_vec()),
                Some(Received::Rtcp(packet)) => self.reports.push(packet.to_vec()),
                None => {}
            }
        }
        self.transport.handle_timeout(Instant::now());
        while let Some(it) = self.transport.poll_transmit() {
            let _ = self.socket.send_to(&it.data, it.remote);
        }
    }

    fn say(&mut self, sequence: u16) -> Vec<u8> {
        let (packet, out, path) = self.speak(sequence);
        self.socket.send_to(&out, path.remote).expect("sent");
        packet
    }

    /// The same without sending it: what it is, protected too, and where to.
    fn speak(&mut self, sequence: u16) -> (Vec<u8>, Vec<u8>, ice::Path) {
        let header = Header {
            marker: false,
            payload_type: PAYLOAD_TYPE,
            sequence,
            timestamp: u32::from(sequence) * 960,
            ssrc: self.place.ssrc,
        };
        let mut packet = Vec::new();
        rtp::write(&header, &[], &[], Form::OneByte, &[7; 80], &mut packet).expect("a packet");
        let mut out = Vec::new();
        let sent = self.transport.send_rtp(Instant::now(), &packet, &mut out);
        let path = sent.expect("connected");
        (packet, out, path)
    }
}

struct World {
    /// Those who join now may.
    may_speak: bool,
    voice: Option<Voice>,
    told: Receiver<News>,
    news: Vec<News>,
    clients: Vec<Client>,
}

/// Addresses on this machine that are free now, one for each of these.
fn free(local: &[&str]) -> Vec<SocketAddr> {
    let first = UdpSocket::bind((local[0], 0)).expect("a port");
    let port = first.local_addr().expect("an address").port();
    let ips = local.iter().map(|ip| ip.parse().expect("an address"));
    ips.map(|ip| SocketAddr::new(ip, port)).collect()
}

impl World {
    fn new(addresses: &Addresses, most_in_call: u32) -> Self {
        let sockets = Sockets::open(addresses).expect("sockets");
        let calls = Calls {
            sockets,
            most_in_call,
            most: 10,
        };
        let (tell, told) = mpsc::channel();
        let voice = Voice::start(calls, move |news| {
            // The test may be over.
            let _ = tell.send(news);
        });
        Self {
            may_speak: true,
            voice: Some(voice.expect("a thread")),
            told,
            news: Vec::new(),
            clients: Vec::new(),
        }
    }

    fn local(most_in_call: u32) -> Self {
        let public = free(&["127.0.0.1"]);
        let local = None;
        Self::new(&Addresses { public, local }, most_in_call)
    }

    fn command(&self, command: Command) {
        self.voice.as_ref().expect("it runs").command(command);
    }

    /// Lets everything go on until this is so.
    fn wait(&mut self, what: &str, mut is_so: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            for client in &mut self.clients {
                client.work();
            }
            self.news.extend(self.told.try_iter());
            self.tunnel();
            if is_so(self) {
                return;
            }
            let news = &self.news;
            assert!(start.elapsed() < PATIENCE, "still not {what}: {news:?}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        self.wait("later", |_| Instant::now() > end);
    }

    /// Carries what goes through tunnels, as the event loop does.
    fn tunnel(&mut self) {
        let mut out = Vec::new();
        for client in &mut self.clients {
            let Some(number) = client.tunnel else {
                continue;
            };
            let came = self.news.iter().filter_map(|it| match it {
                News::Tunnel(to, datagram) if *to == number => Some(datagram.data().to_vec()),
                _ => None,
            });
            let came: Vec<_> = came.collect();
            let datagrams = client.work_through(&came).into_iter();
            out.extend(datagrams.map(|data| Command::Tunnelled(number, data)));
        }
        self.news.retain(|it| !matches!(it, News::Tunnel(..)));
        for command in out {
            self.command(command);
        }
    }

    fn ask(&mut self, number: u64, room: u64, from: &str) -> Result<Client, JoinError> {
        self.ask_with(number, room, from, false)
    }

    fn ask_with(
        &mut self,
        number: u64,
        room: u64,
        from: &str,
        tunnel: bool,
    ) -> Result<Client, JoinError> {
        let socket = UdpSocket::bind((from, 0)).expect("a port");
        socket.set_nonblocking(true).expect("set");
        let address = if tunnel {
            tunnel_client(0)
        } else {
            socket.local_addr().expect("an address")
        };
        let own = Credentials::generate().expect("credentials");
        let now = Instant::now();
        let agent = Agent::new(Mode::Full, own.clone(), &[address], Config::default(), now);
        let certificate = Arc::new(Certificate::generate().expect("a certificate"));
        let mut transport = Transport::new(agent.expect("an agent"), certificate);
        self.command(Command::Join {
            number,
            room,
            client: own,
            fingerprint: transport.fingerprint(),
            may_speak: self.may_speak,
        });
        let mut joined = None;
        self.wait("answered", |world| {
            let at = world
                .news
                .iter()
                .position(|it| matches!(it, News::Joined(..)));
            joined = at.map(|at| world.news.remove(at));
            joined.is_some()
        });
        let Some(News::Joined(answered, result)) = joined else {
            unreachable!()
        };
        assert_eq!(answered, number);
        let place = (*result)?;
        let given = transport.set_remote(
            &place.credentials,
            &place.candidates,
            &place.fingerprint,
            Instant::now(),
        );
        given.expect("a way to the server");
        Ok(Client {
            place,
            socket,
            address,
            transport,
            voice: Vec::new(),
            reports: Vec::new(),
            tunnel: tunnel.then_some(number),
        })
    }

    /// The client's place in `clients`, once it is connected.
    fn join(&mut self, number: u64, room: u64, from: &str) -> usize {
        let client = self.ask(number, room, from).expect("a place");
        self.come_in(number, client)
    }

    fn come_in(&mut self, number: u64, client: Client) -> usize {
        self.clients.push(client);
        let at = self.clients.len() - 1;
        self.wait("connected", |world| {
            world.clients[at].transport.state() == State::Connected
                && world.heard(|it| matches!(it, News::Connected(n) if *n == number))
        });
        at
    }

    fn heard(&self, is_it: impl Fn(&News) -> bool) -> bool {
        self.news.iter().any(is_it)
    }
}

#[test]
fn a_call_over_real_sockets() {
    let mut world = World::local(3);
    let [ada, bora, can] =
        [(1, 7), (2, 7), (3, 8)].map(|(n, room)| world.join(n, room, "127.0.0.1"));
    let mut said = world.clients[ada].say(1);
    world.wait("heard", |world| world.clients[bora].voice == [said.clone()]);

    // Whoever may not speak is not heard, and still hears.
    world.command(Command::MaySpeak(1, false));
    said = world.clients[bora].say(1);
    world.wait("heard", |world| world.clients[ada].voice == [said.clone()]);
    world.clients[ada].say(2);
    // It would be there by then.
    world.wait_for(Duration::from_millis(300));
    assert_eq!(world.clients[bora].voice.len(), 1);
    world.command(Command::MaySpeak(1, true));
    world.wait_for(Duration::from_millis(300));
    said = world.clients[ada].say(3);
    world.wait("heard", |world| {
        world.clients[bora].voice.last() == Some(&said)
    });
    // Someone may not from the beginning.
    world.may_speak = false;
    let silent = world.join(4, 7, "127.0.0.1");
    world.clients[silent].say(1);
    world.wait_for(Duration::from_millis(300));
    assert_eq!(world.clients[bora].voice.len(), 2);

    // The others are told that someone goes, and so is that one's program.
    world.command(Command::Leave(1));
    let gone = world.clients[ada].place.ssrc;
    world.wait("told", |world| {
        let reports = world.clients[bora].reports.iter();
        let mut parts = reports.flat_map(|packet| rtcp::packets(packet));
        parts.any(|part| match part {
            Ok(rtcp::Packet::Goodbye { sources, .. }) => sources.eq([gone]),
            _ => false,
        })
    });
    world.wait("stopped", |world| {
        world.clients[ada].transport.state() == State::Disconnected
    });
    assert!(!world.heard(|it| matches!(it, News::Gone(_))));
    // Meanwhile it was time to look who may still be there.
    world.wait("a time to look", |world| {
        world.heard(|it| matches!(it, News::Look))
    });
    assert_eq!(world.clients[can].voice.len(), 0);

    // When the thread ends, it says so.
    world.voice = None;
    assert!(matches!(world.told.iter().last(), Some(News::Over)));
}

/// Nothing else would wake it.
#[test]
fn it_ends_with_nobody_there() {
    let mut world = World::local(3);
    world.voice = None;
    assert!(matches!(world.told.iter().last(), Some(News::Over)));
}

#[test]
fn a_full_server_is_full() {
    let mut world = World::local(3);
    for number in 1..=10 {
        world.ask(number, number, "127.0.0.1").expect("a place");
    }
    let refused = world.ask(11, 11, "127.0.0.1").err();
    assert_eq!(refused, Some(JoinError::ServerFull));
    world.command(Command::Leave(1));
    world.ask(12, 12, "127.0.0.1").expect("a place");
}

/// On a machine with several addresses the system could answer from another one than a client asked.
#[test]
fn it_listens_at_its_own_address() {
    let port = free(&["0.0.0.0"])[0].port();
    // The second is for documentation (RFC 5737), so no machine has it.
    for (public, local) in [("127.0.0.1", "127.0.0.1"), ("203.0.113.7", "0.0.0.0")] {
        let public = vec![SocketAddr::new(public.parse().expect("one"), port)];
        let sockets = Sockets::open(&Addresses {
            public,
            local: None,
        });
        let sockets = sockets.expect("a socket");
        let address = sockets.0[0].socket.local_addr().expect("an address");
        assert_eq!(address.to_string(), format!("{local}:{port}"));
    }
}

#[test]
fn whoever_vanishes_is_gone() {
    let mut world = World::local(3);
    world.join(1, 7, "127.0.0.1");
    let mut one = world.clients.pop().expect("a client");
    one.say(1);
    // Its port is closed, and Windows tells the server's socket so with an error.
    drop(one);
    world.join(2, 7, "127.0.0.1");
    let start = Instant::now();
    while !world.heard(|it| matches!(it, News::Gone(1))) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{:?}",
            world.news
        );
        world.clients[0].work();
        world.news.extend(world.told.try_iter());
        thread::sleep(Duration::from_millis(5));
    }
    // All the while it was looked who may still be there.
    let looks = world.news.iter().filter(|it| matches!(it, News::Look));
    assert!(looks.count() >= 3, "{:?}", world.news);
    let [again, two] = [world.join(3, 7, "127.0.0.1"), 0];
    let said = world.clients[again].say(1);
    world.wait("heard", |world| {
        world.clients[two].voice.last() == Some(&said)
    });
}

#[test]
fn a_full_call_is_full() {
    let mut world = World::local(1);
    world.join(1, 7, "127.0.0.1");
    let refused = world.ask(2, 7, "127.0.0.1").err();
    assert_eq!(refused, Some(JoinError::RoomFull));
    world.join(3, 8, "127.0.0.1");
    // Nobody is there under this number.
    world.command(Command::Leave(2));
    world.command(Command::MaySpeak(2, false));
    world.command(Command::Leave(1));
    world.join(4, 7, "127.0.0.1");
}

/// On Linux one socket serves both, as it takes IPv4 too.
#[test]
fn both_families_are_served() {
    if UdpSocket::bind("[::1]:0").is_err() {
        eprintln!("this machine has no IPv6");
        return;
    }
    let local = free(&["0.0.0.0", "::"]);
    let port = local[0].port();
    let public = ["127.0.0.1", "::1"].map(|ip| SocketAddr::new(ip.parse().expect("one"), port));
    let public = public.to_vec();
    let local = Some(local);
    let mut world = World::new(&Addresses { public, local }, 3);
    let four = world.join(1, 7, "127.0.0.1");
    let six = world.join(2, 7, "::1");
    let said = world.clients[four].say(1);
    world.wait("heard", |world| world.clients[six].voice == [said.clone()]);
    let said = world.clients[six].say(1);
    world.wait("heard", |world| world.clients[four].voice == [said.clone()]);
}

#[test]
fn an_address_in_use_is_named() {
    let taken = UdpSocket::bind("127.0.0.1:0").expect("a port");
    let address = taken.local_addr().expect("an address");
    let addresses = Addresses {
        public: vec![address],
        local: Some(vec![address]),
    };
    let (which, error) = Sockets::open(&addresses).expect_err("it is taken");
    assert_eq!(which, address);
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
}

#[test]
fn a_call_with_someone_in_a_tunnel() {
    let mut world = World::local(3);
    let ada = world.join(1, 7, "127.0.0.1");
    let [bora, can] = [2, 3].map(|number| {
        let client = world.ask_with(number, 7, "127.0.0.1", true);
        world.come_in(number, client.expect("a place"))
    });
    let said = world.clients[ada].say(1);
    world.wait("heard", |world| {
        [bora, can]
            .iter()
            .all(|&at| world.clients[at].voice == [said.clone()])
    });
    let (said, out, path) = world.clients[bora].speak(1);
    assert_eq!(path.remote, TUNNEL_SERVER);
    // Through the tunnel of someone else it is nobody's.
    world.command(Command::Tunnelled(3, out.clone()));
    world.wait_for(Duration::from_millis(300));
    assert_eq!(world.clients[ada].voice.len(), 0);
    world.command(Command::Tunnelled(2, out));
    world.wait("heard", |world| world.clients[ada].voice == [said.clone()]);
    world.wait("heard", |world| {
        world.clients[can].voice.last() == Some(&said)
    });
    world.command(Command::Leave(2));
    world.wait("stopped", |world| {
        world.clients[bora].transport.state() == State::Disconnected
    });
}

#[test]
fn only_so_much_waits_for_the_event_loop() {
    let waiting = Arc::default();
    let datagram = || Datagram::new(b"voice", &waiting);
    let mut all: Vec<_> = (0..MOST_WAITING)
        .map(|_| datagram().expect("room"))
        .collect();
    assert!(datagram().is_none());
    all.pop();
    all.push(datagram().expect("room again"));
    assert!(datagram().is_none());
    drop(all);
    assert_eq!(waiting.load(Ordering::Relaxed), 0);
}
