//! A small server for the tests, which keeps what is written in memory. It lets everyone in who
//! signs in, and has one user at a time.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duydas_net::{http, websocket};
use duydas_proto::Message;
use duydas_proto::requests::{Channel, Channels, HistoryMessage, Messages, Tokens};
use duydas_proto::v1::{
    self, ChannelGone, ClientFrame, ClientFrameKind, ErrorCode, Event, EventKind, Hello,
    MessageCreated, MessageSent, Ready, Resync, SendMessage, ServerFrame, ServerFrameKind,
};

/// Who signs in.
const USER: u64 = 1;

pub(crate) struct Chat {
    pub(crate) address: String,
    data: Arc<Mutex<Data>>,
}

#[derive(Default)]
struct Data {
    /// What the user calls themselves.
    name: String,
    rooms: Vec<Room>,
    /// The live connections.
    lines: Vec<TcpStream>,
    /// What the next message gets instead of being written.
    refusal: Option<ErrorCode>,
    /// The session does not hold any more.
    is_over: bool,
    /// So many requests for messages fail.
    failures: usize,
    /// How long the answer about the channels is on its way.
    slowness: Duration,
    /// The name of the logs is made of this.
    log: u8,
    /// Nobody gets an answer to anything.
    is_shut: bool,
    /// Whoever writes hears that it is written before they get the message.
    answers_first: bool,
    asked: Vec<String>,
    /// What everyone gets after that answer.
    held: Vec<u8>,
}

struct Room {
    id: u64,
    name: String,
    messages: Vec<HistoryMessage>,
}

impl Chat {
    /// With these channels, and so many messages of someone else in each.
    pub(crate) fn new(rooms: &[(u64, &str, u64)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let chat = Self {
            address,
            data: Arc::default(),
        };
        for (id, name, count) in rooms {
            chat.open(*id, name);
            for n in 1..=*count {
                chat.write(*id, "bora", &format!("{name} {n}"));
            }
        }
        let data = Arc::clone(&chat.data);
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let data = Arc::clone(&data);
                std::thread::spawn(move || serve(stream, &data));
            }
        });
        chat
    }

    /// Lets the user into one more channel.
    pub(crate) fn open(&self, id: u64, name: &str) {
        let mut data = lock(&self.data);
        data.rooms.push(Room {
            id,
            name: name.to_owned(),
            messages: Vec::new(),
        });
        data.tell(ServerFrameKind::Resync(Resync {
            channel_id: id,
            sequence: 0,
        }));
    }

    /// Someone else writes.
    pub(crate) fn write(&self, channel_id: u64, author: &str, content: &str) {
        let message = HistoryMessage {
            author_id: 2,
            content: content.to_owned(),
            send_id: vec![0; 16],
            author_name: author.to_owned(),
            ..HistoryMessage::default()
        };
        lock(&self.data).write(channel_id, message);
    }

    /// The user is not in the channel any more.
    #[allow(dead_code)]
    pub(crate) fn close(&self, channel_id: u64) {
        let mut data = lock(&self.data);
        data.rooms.retain(|room| room.id != channel_id);
        data.tell(ServerFrameKind::ChannelGone(ChannelGone { channel_id }));
    }

    #[allow(dead_code)]
    pub(crate) fn refuse(&self, code: ErrorCode) {
        lock(&self.data).refusal = Some(code);
    }

    /// Ends the session, and all connections with it.
    #[allow(dead_code)]
    pub(crate) fn end(&self) {
        let mut data = lock(&self.data);
        data.is_over = true;
        data.cut();
    }

    #[allow(dead_code)]
    pub(crate) fn cut(&self) {
        lock(&self.data).cut();
    }

    /// Has an older state again, of which the channel has these messages of someone else.
    #[allow(dead_code)]
    pub(crate) fn restore(&self, channel_id: u64, contents: &[&str]) {
        let mut data = lock(&self.data);
        data.log += 1;
        data.cut();
        let mut rooms = data.rooms.iter_mut();
        let room = rooms.find(|room| room.id == channel_id);
        room.expect("there is one").messages.clear();
        for content in contents {
            let message = HistoryMessage {
                author_id: 2,
                content: (*content).to_owned(),
                send_id: vec![0; 16],
                ..HistoryMessage::default()
            };
            data.write(channel_id, message);
        }
    }

    /// So many requests for messages fail.
    #[allow(dead_code)]
    pub(crate) fn fail(&self, count: usize) {
        lock(&self.data).failures = count;
    }

    /// As if the server were not there, or as if it were back.
    #[allow(dead_code)]
    pub(crate) fn shut(&self, is_shut: bool) {
        let mut data = lock(&self.data);
        data.is_shut = is_shut;
        data.cut();
    }

    /// The answer about the channels takes so long from now on.
    #[allow(dead_code)]
    pub(crate) fn slow_down(&self, slowness: Duration) {
        lock(&self.data).slowness = slowness;
    }

    /// Whether somebody hears what is written.
    #[allow(dead_code)]
    pub(crate) fn is_heard(&self) -> bool {
        !lock(&self.data).lines.is_empty()
    }

    /// The method and the target of each request.
    #[allow(dead_code)]
    pub(crate) fn asked(&self) -> Vec<String> {
        lock(&self.data).asked.clone()
    }

    #[allow(dead_code)]
    pub(crate) fn answer_first(&self) {
        lock(&self.data).answers_first = true;
    }

    #[allow(dead_code)]
    pub(crate) fn rename(&self, channel_id: u64, name: &str) {
        let mut data = lock(&self.data);
        name.clone_into(&mut data.room(channel_id).expect("it is there").name);
    }

    /// What is written in a channel, the oldest first.
    #[allow(dead_code)]
    pub(crate) fn contents(&self, channel_id: u64) -> Vec<String> {
        let mut data = lock(&self.data);
        let room = data.room(channel_id).expect("it is there");
        room.messages.iter().map(|m| m.content.clone()).collect()
    }
}

impl Data {
    fn room(&mut self, id: u64) -> Option<&mut Room> {
        self.rooms.iter_mut().find(|room| room.id == id)
    }

    fn write(&mut self, channel_id: u64, mut message: HistoryMessage) -> u64 {
        let room = self.room(channel_id).expect("it is there");
        message.sequence = room.messages.len() as u64 + 1;
        message.created_at_ms = 1_798_000_000_000 + message.sequence;
        room.messages.push(message.clone());
        let sequence = message.sequence;
        self.tell(event(channel_id, message));
        sequence
    }

    fn tell(&mut self, kind: ServerFrameKind) {
        let bytes = frame(kind);
        if self.answers_first {
            self.held.extend(bytes);
        } else {
            self.tell_bytes(&bytes);
        }
    }

    fn tell_bytes(&mut self, bytes: &[u8]) {
        self.lines.retain_mut(|line| line.write_all(bytes).is_ok());
    }

    fn cut(&mut self) {
        for line in self.lines.drain(..) {
            let _ = line.shutdown(Shutdown::Both);
        }
    }
}

fn lock(data: &Mutex<Data>) -> MutexGuard<'_, Data> {
    data.lock().unwrap_or_else(PoisonError::into_inner)
}

fn event(channel_id: u64, message: HistoryMessage) -> ServerFrameKind {
    ServerFrameKind::Event(Event {
        channel_id,
        sequence: message.sequence,
        kind: Some(EventKind::MessageCreated(MessageCreated {
            author_id: message.author_id,
            created_at_ms: message.created_at_ms,
            content: message.content,
            send_id: message.send_id,
            author_name: message.author_name,
        })),
    })
}

fn frame(kind: ServerFrameKind) -> Vec<u8> {
    let mut out = Vec::new();
    websocket::binary(&mut out, &ServerFrame { kind: Some(kind) }.encode());
    out
}

/// One connection.
fn serve(mut stream: TcpStream, data: &Mutex<Data>) {
    let mut input = Vec::new();
    while let Some((head, body)) = request(&mut stream, &mut input) {
        let line = head.lines().next().expect("a line");
        let asked = line.trim_end_matches(" HTTP/1.1").to_owned();
        let (channels, slowness) = {
            let mut data = lock(data);
            if data.is_shut {
                return;
            }
            // Together, so that whoever sees the request knows that the answer to it is made.
            data.asked.push(asked.clone());
            let channel = |room: &Room| Channel {
                id: room.id,
                name: room.name.clone(),
            };
            (data.rooms.iter().map(channel).collect(), data.slowness)
        };
        let answer = match asked.split_once(' ').expect("a target") {
            ("POST", "/v1/sessions" | "/v1/accounts") => {
                // Both have the name first.
                let wanted = duydas_proto::requests::SignIn::decode(&body);
                lock(data).name = wanted.expect("a sign-in").name;
                lock(data).is_over = false;
                answer(200, &tokens())
            }
            ("DELETE", _) => answer(204, &Channels::default()),
            _ if lock(data).is_over => {
                let error = v1::Error {
                    code: ErrorCode::UNAUTHORIZED,
                    ..v1::Error::default()
                };
                answer(401, &error)
            }
            ("POST", _) => answer(200, &tokens()),
            ("GET", "/v1/gateway") => return talk(stream, &head, data),
            ("GET", "/v1/channels") => {
                std::thread::sleep(slowness);
                answer(200, &Channels { channels })
            }
            (_, target) => {
                let mut data = lock(data);
                let has_failed = data.failures > 0;
                data.failures = data.failures.saturating_sub(1);
                match page(&mut data, target) {
                    _ if has_failed => {
                        let error = v1::Error {
                            code: ErrorCode::INTERNAL,
                            ..v1::Error::default()
                        };
                        answer(500, &error)
                    }
                    Some(page) => answer(200, &page),
                    None => {
                        let error = v1::Error {
                            code: ErrorCode::NOT_ALLOWED,
                            ..v1::Error::default()
                        };
                        answer(404, &error)
                    }
                }
            }
        };
        if stream.write_all(&answer).is_err() {
            return;
        }
    }
}

fn tokens() -> Tokens {
    Tokens {
        access_token: "duydas_a_1".to_owned(),
        refresh_token: "duydas_r_1".to_owned(),
        access_for_ms: 900_000,
    }
}

/// `/v1/channels/3/messages?limit=50&before=7`
fn page(data: &mut Data, target: &str) -> Option<Messages> {
    let (path, query) = target.split_once('?').expect("a query");
    let id = path.split('/').nth(3).and_then(|id| id.parse().ok());
    let number = |name: &str| {
        let field = query.split('&').find_map(|field| field.strip_prefix(name));
        field.map(|number| number.parse::<u64>().expect("a number"))
    };
    let before = number("before=").unwrap_or(u64::MAX);
    let limit = usize::try_from(number("limit=").expect("a limit")).expect("a small one");
    let room = data.room(id.expect("a channel"))?;
    let older = room.messages.iter().rev().filter(|m| m.sequence < before);
    let messages: Vec<_> = older.take(limit).cloned().collect();
    Some(Messages {
        more: messages.last().is_some_and(|message| message.sequence > 1),
        messages,
    })
}

fn answer(status: u16, body: &impl Message) -> Vec<u8> {
    let body = if status == 204 {
        Vec::new()
    } else {
        body.encode()
    };
    let head = match status {
        204 => "HTTP/1.1 204 No Content\r\n\r\n".to_owned(),
        _ => format!(
            "HTTP/1.1 {status} x\r\nContent-Type: application/x-protobuf\r\n\
             Content-Length: {}\r\n\r\n",
            body.len()
        ),
    };
    [head.as_bytes(), &body].concat()
}

/// The head and the body of the next request.
fn request(stream: &mut TcpStream, input: &mut Vec<u8>) -> Option<(String, Vec<u8>)> {
    loop {
        if let Some(end) = input.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let head = String::from_utf8(input[..end].to_vec()).expect("text");
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(": ")?;
                let is_length = name.eq_ignore_ascii_case("content-length");
                is_length.then(|| value.parse::<usize>().expect("a length"))
            });
            let whole = end + 4 + length.unwrap_or(0);
            if input.len() >= whole {
                let body = input[end + 4..whole].to_vec();
                input.drain(..whole);
                return Some((head, body));
            }
        }
        if !more(stream, input) {
            return None;
        }
    }
}

fn more(stream: &mut TcpStream, input: &mut Vec<u8>) -> bool {
    let mut some = [0; 4096];
    let read = stream.read(&mut some).unwrap_or(0);
    input.extend_from_slice(&some[..read]);
    read > 0
}

/// A live connection.
fn talk(mut stream: TcpStream, head: &str, data: &Mutex<Data>) {
    let mut http = http::Connection::new(http::Limits::default());
    let head = format!("{head}\r\n\r\n");
    let mut out = Vec::new();
    let accept = match http.receive(head.as_bytes(), Instant::now()) {
        Ok((_, Some(http::Event::Request(request)))) => websocket::accept(&request),
        other => panic!("{other:?}"),
    };
    let accept = accept.expect("a WebSocket");
    accept.switch(&mut http, &mut out).expect("it switches");
    let mut websocket = websocket::Connection::new(websocket::Limits::default(), Instant::now());
    let mut input = Vec::new();
    loop {
        // Each answer goes out whole, between those that other threads send.
        let mut data = lock(data);
        if stream.write_all(&out).is_err() {
            return;
        }
        out.clear();
        let received = websocket.receive(&input, Instant::now(), &mut out);
        let (used, event) = received.expect("the protocol");
        input.drain(..used);
        match event {
            Some(websocket::Event::Binary(bytes)) => {
                match ClientFrame::decode(&bytes).expect("a frame").kind {
                    Some(ClientFrameKind::Hello(hello)) => {
                        out.extend(welcome(&mut data, &hello));
                        data.lines.push(stream.try_clone().expect("a copy"));
                    }
                    Some(ClientFrameKind::SendMessage(message)) => {
                        let answer = frame(take(&mut data, message));
                        if data.answers_first {
                            let _ = stream.write_all(&answer);
                            let events = std::mem::take(&mut data.held);
                            data.tell_bytes(&events);
                        } else {
                            out.extend(answer);
                        }
                    }
                    _ => {}
                }
            }
            Some(_) => return,
            None => {
                drop(data);
                if out.is_empty() && !more(&mut stream, &mut input) {
                    return;
                }
            }
        }
    }
}

/// What a client gets first: what it missed, or where it is to begin.
fn welcome(data: &mut Data, hello: &Hello) -> Vec<u8> {
    let mut out = frame(ServerFrameKind::Ready(Ready {
        protocol_version: hello.newest_version,
        server_version: "test".to_owned(),
        user_id: USER,
        max_content_bytes: 4000,
        log_id: vec![data.log; 16],
    }));
    for known in &hello.positions {
        if !data.rooms.iter().any(|room| room.id == known.channel_id) {
            let channel_id = known.channel_id;
            out.extend(frame(ServerFrameKind::ChannelGone(ChannelGone {
                channel_id,
            })));
        }
    }
    for room in &data.rooms {
        let mut known = hello.positions.iter();
        let known = known.find(|at| at.channel_id == room.id && hello.log_id == [data.log; 16]);
        match known {
            Some(at) => {
                let missed = room.messages.iter().filter(|m| m.sequence > at.sequence);
                for message in missed {
                    out.extend(frame(event(room.id, message.clone())));
                }
            }
            None => out.extend(frame(ServerFrameKind::Resync(Resync {
                channel_id: room.id,
                sequence: room.messages.len() as u64,
            }))),
        }
    }
    out
}

/// Writes a message, unless it is there already, and answers it.
fn take(data: &mut Data, message: SendMessage) -> ServerFrameKind {
    let SendMessage {
        channel_id,
        send_id,
        content,
    } = message;
    let refusal = match data.room(channel_id) {
        Some(_) => data.refusal.take(),
        None => Some(ErrorCode::NOT_ALLOWED),
    };
    if let Some(code) = refusal {
        return ServerFrameKind::Error(v1::Error {
            code,
            send_id: Some(send_id),
            retry_after_ms: None,
        });
    }
    let author_name = data.name.clone();
    let room = data.room(channel_id).expect("it is there");
    let written = room.messages.iter().find(|m| m.send_id == send_id);
    let sequence = match written.map(|message| message.sequence) {
        Some(sequence) => sequence,
        None => data.write(
            channel_id,
            HistoryMessage {
                author_id: USER,
                content,
                send_id: send_id.clone(),
                author_name,
                ..HistoryMessage::default()
            },
        ),
    };
    ServerFrameKind::MessageSent(MessageSent {
        send_id,
        channel_id,
        sequence,
        created_at_ms: 1_798_000_000_000 + sequence,
    })
}
