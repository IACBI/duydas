//! A small server for the tests, which keeps what is written in memory. It lets everyone in who
//! signs in, and has one user at a time.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duydas_core::permissions::Permissions;
use duydas_core::{Emoji, piece_bytes, pieces};
use duydas_net::{http, websocket};
use duydas_proto::Message;
use duydas_proto::requests::{
    Act, Authenticator, Ban, Bans, ChangePassword, Channel, ChannelId, Channels,
    ConfirmAuthenticator, Entry, FoundMessage, FoundMessages, FoundPlace, HistoryMessage, Invite,
    Invites, MadeInvite, Me, Member, Members, Messages, NewAuthenticator, NewChannel, NewFile,
    NewInvite, NewMember, NewRole, Reaction, Record, RecoveryCode, RecoveryCodes,
    RemoveAuthenticator, Role, Roles, Search, Tokens, Upload,
};
use duydas_proto::v1::{
    self, Address, CallEnded, CallJoined, CallMember, CallState, ChannelGone, ClientFrame,
    ClientFrameKind, ErrorCode, Event, EventKind, Hello, MessageCreated, MessageDeleted,
    MessageSent, ReactionChanged, Ready, Resync, SendMessage, ServerFrame, ServerFrameKind,
};

/// Who signs in.
const USER: u64 = 1;
/// Who else has an account.
const OTHERS: [(u64, &str); 3] = [(2, "bora"), (4, "cem"), (5, "deniz")];
/// So many messages are found at once.
const FOUND: usize = 25;
/// What the user's authenticator app always shows.
pub(crate) const CODE: &str = "123456";

pub(crate) struct Chat {
    pub(crate) address: String,
    data: Arc<Mutex<Data>>,
}

#[derive(Default)]
struct Data {
    /// What the user calls themselves.
    name: String,
    password: String,
    /// Whether they need a code, or only have a key for one.
    authenticator: Option<bool>,
    /// What they may do.
    permissions: u64,
    /// It is one of before there were roles.
    is_old: bool,
    invites: Vec<Invite>,
    /// With the ids of those who have each, the user too.
    roles: Vec<(Role, Vec<u64>)>,
    bans: Vec<Ban>,
    /// What was done to others, the oldest first.
    record: Vec<Entry>,
    /// The next change gets no answer, although it is made.
    is_mute: bool,
    rooms: Vec<Room>,
    /// The live connections.
    lines: Vec<TcpStream>,
    /// What the next message gets instead of being written.
    refusal: Option<ErrorCode>,
    /// The session does not hold any more.
    is_over: bool,
    /// So many requests for messages fail.
    failures: usize,
    /// So many messages are in an answer at most, if it is not 0.
    most: usize,
    /// How long the answer about the channels is on its way.
    slowness: Duration,
    /// The name of the logs is made of this.
    log: u8,
    /// Nobody gets an answer to anything.
    is_shut: bool,
    /// Whoever writes hears that it is written before they get the message.
    answers_first: bool,
    /// Nothing that comes over a live connection is looked at yet.
    is_held: bool,
    asked: Vec<String>,
    /// What everyone gets after that answer.
    held: Vec<u8>,
    /// The longest file that it takes.
    longest_file: u64,
    files: Vec<Stored>,
    /// So many can be in a call.
    most_in_call: u32,
    /// Who joins gets a place, at this port of this machine. Nobody answers there: that needs what a
    /// real server has. Without one all calls are full.
    voice_port: Option<u16>,
    /// Who is in the call of each channel.
    calls: Vec<CallState>,
    /// For which channels the user asked to join.
    joins: Vec<u64>,
    /// What was asked for in calls, in words.
    in_calls: Vec<String>,
}

/// A file, whether all of it is there or not.
struct Stored {
    upload_id: Vec<u8>,
    file: v1::File,
    pieces: Vec<Vec<u8>>,
}

impl Stored {
    fn is_whole(&self) -> bool {
        self.pieces.len() as u64 == pieces(self.file.bytes)
    }
}

struct Room {
    id: u64,
    name: String,
    messages: Vec<HistoryMessage>,
    /// All that happened, as whoever was away hears it.
    log: Vec<ServerFrameKind>,
    /// Of [`OTHERS`].
    members: Vec<u64>,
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
        data.open(id, name, vec![2]);
    }

    /// The user signs in with [`CODE`] from now on.
    #[allow(dead_code, reason = "not all tests with this server need it")]
    pub(crate) fn needs_code(&self) {
        lock(&self.data).authenticator = Some(true);
    }

    /// It takes files of up to so many bytes. Whoever is connected already does not hear of it.
    #[allow(dead_code)]
    pub(crate) fn take_files_of(&self, longest: u64) {
        lock(&self.data).longest_file = longest;
    }

    /// It has calls, of so many. Whoever is connected already does not hear of it.
    #[allow(dead_code)]
    pub(crate) fn take_calls_of(&self, most: u32) {
        lock(&self.data).most_in_call = most;
    }

    /// These are in the call of that channel now, the second one muted.
    #[allow(dead_code)]
    pub(crate) fn call(&self, channel_id: u64, names: &[&str]) {
        let member = |(at, name): (usize, &&str)| CallMember {
            user_id: 10 + at as u64,
            name: (*name).to_owned(),
            ssrc: 1 + u32::try_from(at).expect("few"),
            muted: at == 1,
            may_speak: true,
        };
        let state = CallState {
            channel_id,
            members: names.iter().enumerate().map(member).collect(),
        };
        let mut data = lock(&self.data);
        data.calls.retain(|call| call.channel_id != channel_id);
        data.calls.push(state.clone());
        data.tell(ServerFrameKind::CallState(state));
    }

    /// See [`Data::voice_port`].
    #[allow(dead_code)]
    pub(crate) fn give_places_at(&self, port: u16) {
        lock(&self.data).voice_port = Some(port);
    }

    /// What the user did in calls, from the first on.
    #[allow(dead_code)]
    pub(crate) fn in_calls(&self) -> Vec<String> {
        lock(&self.data).in_calls.clone()
    }

    /// The channels whose calls the user wanted to join.
    #[allow(dead_code)]
    pub(crate) fn joins(&self) -> Vec<u64> {
        lock(&self.data).joins.clone()
    }

    /// The files of a message of that channel.
    #[allow(dead_code)]
    pub(crate) fn files(&self, channel_id: u64, sequence: u64) -> Vec<v1::File> {
        let mut data = lock(&self.data);
        let room = data.room(channel_id).expect("it is there");
        let mut messages = room.messages.iter();
        let message = messages.find(|message| message.sequence == sequence);
        message.expect("it is there").files.clone()
    }

    /// The user has these permissions from now on. Nothing tells them.
    #[allow(dead_code)]
    pub(crate) fn permit(&self, permissions: u64) {
        lock(&self.data).permissions = permissions;
    }

    /// It answers as one of before there were roles.
    #[allow(dead_code)]
    pub(crate) fn forget_roles(&self) {
        lock(&self.data).is_old = true;
    }

    /// The next change is made, but its answer does not come.
    #[allow(dead_code)]
    pub(crate) fn mute(&self) {
        lock(&self.data).is_mute = true;
    }

    /// Who else is in a channel.
    #[allow(dead_code)]
    pub(crate) fn members(&self, channel_id: u64) -> Vec<u64> {
        let mut data = lock(&self.data);
        data.room(channel_id).expect("it is there").members.clone()
    }

    /// Makes a role that these have.
    #[allow(dead_code)]
    pub(crate) fn role(&self, id: u64, name: &str, permissions: u64, users: &[u64]) {
        let role = Role {
            id,
            name: name.to_owned(),
            permissions,
            is_everyone: name == "everyone",
            users: 0,
        };
        lock(&self.data).roles.push((role, users.to_vec()));
    }

    /// What each role is called and allows, and who has it.
    #[allow(dead_code)]
    pub(crate) fn roles(&self) -> Vec<(String, u64, Vec<u64>)> {
        let data = lock(&self.data);
        let roles = data.roles.iter();
        roles
            .map(|(role, users)| (role.name.clone(), role.permissions, users.clone()))
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) fn invites(&self) -> Vec<Invite> {
        lock(&self.data).invites.clone()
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

    /// The user writes with another app.
    #[allow(dead_code)]
    pub(crate) fn write_as_user(&self, channel_id: u64, content: &str) {
        let message = HistoryMessage {
            author_id: USER,
            content: content.to_owned(),
            send_id: vec![1; 16],
            author_name: "ada".to_owned(),
            ..HistoryMessage::default()
        };
        lock(&self.data).write(channel_id, message);
    }

    /// Someone else answers a message.
    #[allow(dead_code)]
    pub(crate) fn reply(&self, channel_id: u64, author: &str, content: &str, reply_to: u64) {
        let message = HistoryMessage {
            author_id: 2,
            content: content.to_owned(),
            send_id: vec![0; 16],
            author_name: author.to_owned(),
            reply_to,
            ..HistoryMessage::default()
        };
        lock(&self.data).write(channel_id, message);
    }

    /// What a message says.
    #[allow(dead_code)]
    pub(crate) fn content(&self, channel_id: u64, sequence: u64) -> String {
        let mut data = lock(&self.data);
        let room = data.room(channel_id).expect("there is one");
        let message = room.messages.iter().find(|m| m.sequence == sequence);
        message.expect("it is there").content.clone()
    }

    /// Someone deletes a message.
    #[allow(dead_code)]
    pub(crate) fn delete(&self, channel_id: u64, sequence: u64) {
        lock(&self.data).delete(channel_id, sequence);
    }

    /// Someone else puts an emoji under a message, or takes it back.
    #[allow(dead_code)]
    pub(crate) fn react(&self, channel_id: u64, sequence: u64, emoji: &str, added: bool) {
        lock(&self.data).react(channel_id, sequence, emoji, (2, added));
    }

    /// What is under a message: each emoji, how many put it there, and whether the user did.
    #[allow(dead_code)]
    pub(crate) fn reactions(&self, channel_id: u64, sequence: u64) -> Vec<(String, u32, bool)> {
        let mut data = lock(&self.data);
        let room = data.room(channel_id).expect("there is one");
        let message = room.messages.iter().find(|m| m.sequence == sequence);
        let reactions = message.expect("it is there").reactions.iter();
        reactions
            .map(|one| (one.emoji.clone(), one.count, one.mine))
            .collect()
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
        let room = room.expect("there is one");
        room.messages.clear();
        room.log.clear();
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

    #[allow(dead_code)]
    pub(crate) fn say_at_most(&self, most: usize) {
        lock(&self.data).most = most;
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

    /// What comes over live connections waits, such as new messages, until this is over.
    #[allow(dead_code)]
    pub(crate) fn hold(&self, is_held: bool) {
        lock(&self.data).is_held = is_held;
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

    /// The messages that answer another one, each with that one.
    #[allow(dead_code)]
    pub(crate) fn answers(&self, channel_id: u64) -> Vec<(u64, u64)> {
        let mut data = lock(&self.data);
        let room = data.room(channel_id).expect("it is there");
        let answers = room.messages.iter().filter(|m| m.reply_to != 0);
        answers.map(|m| (m.sequence, m.reply_to)).collect()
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

    fn open(&mut self, id: u64, name: &str, members: Vec<u64>) {
        self.rooms.push(Room {
            id,
            name: name.to_owned(),
            messages: Vec::new(),
            log: Vec::new(),
            members,
        });
        self.tell(ServerFrameKind::Resync(Resync {
            channel_id: id,
            sequence: 0,
        }));
    }

    fn write(&mut self, channel_id: u64, mut message: HistoryMessage) -> u64 {
        let room = self.room(channel_id).expect("it is there");
        message.sequence = room.log.len() as u64 + 1;
        message.created_at_ms = 1_798_000_000_000 + message.sequence;
        room.messages.push(message.clone());
        let sequence = message.sequence;
        let written = event(channel_id, message);
        room.log.push(written.clone());
        self.tell(written);
        sequence
    }

    fn delete(&mut self, channel_id: u64, message: u64) {
        let room = self.room(channel_id).expect("it is there");
        room.messages.retain(|other| other.sequence != message);
        let at = |sequence| {
            ServerFrameKind::Event(Event {
                channel_id,
                sequence,
                kind: Some(EventKind::MessageDeleted(MessageDeleted {
                    sequence: message,
                })),
            })
        };
        room.log[message as usize - 1] = at(message);
        let deleted = at(room.log.len() as u64 + 1);
        room.log.push(deleted.clone());
        self.tell(deleted);
    }

    /// By a user, who has it there afterwards or not. Whether they did before is only known of the
    /// one who signs in.
    fn react(&mut self, channel_id: u64, sequence: u64, emoji: &str, by: (u64, bool)) {
        let (user_id, added) = by;
        let room = self.room(channel_id).expect("it is there");
        let mut messages = room.messages.iter_mut();
        let message = messages.find(|m| m.sequence == sequence);
        let reactions = &mut message.expect("it is there").reactions;
        let at = reactions.iter().position(|one| one.emoji == emoji);
        let at = at.unwrap_or_else(|| {
            reactions.push(Reaction {
                emoji: emoji.to_owned(),
                ..Reaction::default()
            });
            reactions.len() - 1
        });
        let one = &mut reactions[at];
        if user_id == USER && one.mine == added {
            reactions.retain(|one| one.count > 0);
            return;
        }
        one.mine = if user_id == USER { added } else { one.mine };
        one.count = if added { one.count + 1 } else { one.count - 1 };
        let count = one.count;
        reactions.retain(|one| one.count > 0);
        let changed = ServerFrameKind::Event(Event {
            channel_id,
            sequence: room.log.len() as u64 + 1,
            kind: Some(EventKind::ReactionChanged(ReactionChanged {
                sequence,
                emoji: emoji.to_owned(),
                count,
                user_id,
                added,
            })),
        });
        room.log.push(changed.clone());
        self.tell(changed);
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
            reply_to: message.reply_to,
            files: message.files,
        })),
    })
}

/// The answer to whoever joins a call.
fn place(join_id: u64, port: Option<u16>) -> ServerFrameKind {
    let Some(port) = port else {
        return ServerFrameKind::CallEnded(CallEnded {
            join_id,
            code: ErrorCode::TOO_MANY,
            retry_after_ms: None,
        });
    };
    ServerFrameKind::CallJoined(CallJoined {
        join_id,
        ssrc: 9,
        ice_username: "abcd".to_owned(),
        ice_password: "0123456789012345678901".to_owned(),
        fingerprint: vec![1; 32],
        addresses: vec![Address {
            ip: vec![127, 0, 0, 1],
            port: port.into(),
        }],
        ticket: String::new(),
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
        let (method, target) = asked.split_once(' ').expect("a target");
        if method == "GET" && target.contains("/pieces/") {
            std::thread::sleep(slowness);
        }
        let managed = {
            let mut data = lock(data);
            let is_over = data.is_over;
            let managed = (!is_over).then(|| {
                manage(&mut data, method, target, &body)
                    .or_else(|| store(&mut data, method, target, &body))
            });
            let managed = managed.flatten();
            if managed.is_some() && method != "GET" && std::mem::take(&mut data.is_mute) {
                return;
            }
            managed
        };
        if let Some(managed) = managed {
            let answer = managed.unwrap_or_else(|code| {
                let error = v1::Error {
                    code,
                    ..v1::Error::default()
                };
                answer(403, &error)
            });
            if stream.write_all(&answer).is_err() {
                return;
            }
            continue;
        }
        let answer = match (method, target) {
            ("POST", "/v1/sessions" | "/v1/accounts") => {
                // Both have the name first.
                let wanted = duydas_proto::requests::SignIn::decode(&body);
                let wanted = wanted.expect("a sign-in");
                let mut data = lock(data);
                let refused = match &*wanted.code {
                    CODE => None,
                    _ if data.authenticator != Some(true) => None,
                    "" => Some(ErrorCode::CODE_NEEDED),
                    _ => Some(ErrorCode::CODE_WRONG),
                };
                if let Some(code) = refused {
                    let error = v1::Error {
                        code,
                        ..v1::Error::default()
                    };
                    answer(403, &error)
                } else {
                    data.name = wanted.name;
                    data.password = wanted.password;
                    data.is_over = false;
                    answer(200, &tokens())
                }
            }
            ("DELETE", _) => answer(204, &Channels::default()),
            _ if lock(data).is_over => {
                let error = v1::Error {
                    code: ErrorCode::UNAUTHORIZED,
                    ..v1::Error::default()
                };
                answer(401, &error)
            }
            ("POST", "/v1/search") => {
                let search = Search::decode(&body).expect("a search");
                answer(200, &found(&lock(data), &search))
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

/// Files, as the real one has them (ADR 0106). `None` if it is not about that.
fn store(
    data: &mut Data,
    method: &str,
    target: &str,
    body: &[u8],
) -> Option<Result<Vec<u8>, ErrorCode>> {
    let path: Vec<&str> = target
        .strip_prefix("/v1/files")?
        .split('/')
        .skip(1)
        .collect();
    if let ("POST", []) = (method, &path[..]) {
        let NewFile {
            upload_id,
            name,
            bytes,
        } = NewFile::decode(body).expect("a file");
        if bytes > data.longest_file {
            return Some(Err(ErrorCode::TOO_LONG));
        }
        let there = data.files.iter().position(|f| f.upload_id == upload_id);
        let at = there.unwrap_or_else(|| {
            let id = 100 + data.files.len() as u64;
            data.files.push(Stored {
                upload_id,
                file: v1::File { id, name, bytes },
                pieces: Vec::new(),
            });
            data.files.len() - 1
        });
        return Some(Ok(answer(
            200,
            &Upload {
                file_id: data.files[at].file.id,
                pieces: data.files[at].pieces.len() as u64,
            },
        )));
    }
    let at = data.files.iter().position(|f| f.file.id == number(path[0]));
    let Some(at) = at else {
        return Some(Err(ErrorCode::NOT_ALLOWED));
    };
    let stored = &mut data.files[at];
    Some(match (method, &path[1..]) {
        ("DELETE", []) => {
            data.files.remove(at);
            Ok(answer(204, &Channels::default()))
        }
        ("PUT", ["pieces", n]) => {
            let is_next = number(n) == stored.pieces.len() as u64;
            if is_next && piece_bytes(stored.file.bytes, number(n)) == Some(body.len() as u64) {
                stored.pieces.push(body.to_vec());
                Ok(answer(204, &Channels::default()))
            } else {
                Err(ErrorCode::INVALID)
            }
        }
        ("GET", ["pieces", n]) => match stored.pieces.get(number(n) as usize) {
            Some(piece) => {
                let head = format!(
                    "HTTP/1.1 200 x\r\nContent-Type: application/octet-stream\r\n\
                     Content-Length: {}\r\n\r\n",
                    piece.len()
                );
                Ok([head.as_bytes(), piece].concat())
            }
            None => Err(ErrorCode::NOT_ALLOWED),
        },
        other => panic!("{other:?}"),
    })
}

fn tokens() -> Tokens {
    Tokens {
        access_token: "duydas_a_1".to_owned(),
        refresh_token: "duydas_r_1".to_owned(),
        access_for_ms: 900_000,
    }
}

/// Running the server, as the real one lets users do it (ADR 0087). `None` if it is not about that.
fn manage(
    data: &mut Data,
    method: &str,
    target: &str,
    body: &[u8],
) -> Option<Result<Vec<u8>, ErrorCode>> {
    let path: Vec<&str> = target.trim_start_matches('/').split('/').collect();
    let empty = || answer(204, &Channels::default());
    let done = match (method, &path[..]) {
        (_, ["v1", "me"]) if data.is_old => Err(ErrorCode::NOT_ALLOWED),
        ("GET", ["v1", "me"]) => Ok(answer(
            200,
            &Me {
                user_id: USER,
                name: data.name.clone(),
                permissions: data.permissions,
                has_authenticator: data.authenticator == Some(true),
            },
        )),
        ("POST", ["v1", "channels"]) => needs(data, MANAGE_CHANNELS).map(|()| {
            let name = NewChannel::decode(body).expect("a channel").name;
            let id = data.rooms.iter().map(|room| room.id).max().unwrap_or(0) + 1;
            data.open(id, &name, Vec::new());
            answer(200, &Channel { id, name })
        }),
        (_, ["v1", "channels", channel, "members", member @ ..]) => {
            let channel_id = number(channel);
            let may = needs(data, MANAGE_CHANNELS);
            let is_own = matches!(member, [user] if number(user) == USER);
            let name = data.name.clone();
            let Some(room) = data.room(channel_id) else {
                return Some(Err(ErrorCode::NOT_ALLOWED));
            };
            match (method, member) {
                ("GET", []) => {
                    let others = OTHERS.iter().filter(|(id, _)| room.members.contains(id));
                    let others = others.map(|(id, name)| (*id, (*name).to_owned()));
                    let mut members: Vec<_> = others.chain([(USER, name)]).collect();
                    members.sort_by(|a, b| a.1.cmp(&b.1));
                    let member = |(user_id, name)| Member { user_id, name };
                    let members = members.into_iter().map(member).collect();
                    Ok(answer(200, &Members { members }))
                }
                ("POST", []) => may.and_then(|()| {
                    let name = NewMember::decode(body).expect("a name").name;
                    let of = OTHERS.iter().find(|(_, other)| *other == name);
                    let (id, _) = of.ok_or(ErrorCode::NO_SUCH_USER)?;
                    if !room.members.contains(id) {
                        room.members.push(*id);
                    }
                    Ok(empty())
                }),
                ("DELETE", _) if is_own => {
                    data.rooms.retain(|room| room.id != channel_id);
                    data.tell(ServerFrameKind::ChannelGone(ChannelGone { channel_id }));
                    Ok(empty())
                }
                ("DELETE", [user]) => may.map(|()| {
                    let user = number(user);
                    room.members.retain(|id| *id != user);
                    empty()
                }),
                _ => return None,
            }
        }
        ("GET", ["v1", "invites"]) => {
            let invites = data.invites.clone();
            Ok(answer(200, &Invites { invites }))
        }
        ("POST", ["v1", "invites"]) => needs(data, CREATE_INVITES).map(|()| {
            let new = NewInvite::decode(body).expect("an invite");
            let id = data.invites.last().map_or(1, |invite| invite.id + 1);
            let channels = new.channels.iter().map(|c| ChannelId { id: c.id });
            data.invites.push(Invite {
                id,
                accounts_left: new.accounts,
                until_ms: 1_798_000_000_000 + u64::from(new.days) * 86_400_000,
                channels: channels.collect(),
                made_by: data.name.clone(),
                holds: true,
            });
            let code = format!("duydas_i_{id}");
            answer(200, &MadeInvite { id, code })
        }),
        ("DELETE", ["v1", "invites", id]) => {
            let id = number(id);
            data.invites.retain(|invite| invite.id != id);
            Ok(empty())
        }
        (_, ["v1", "roles", of @ ..]) => roles(data, method, of, body),
        ("POST", ["v1", "authenticator", what @ ..]) => authenticator(data, what, body),
        ("POST", ["v1", "password"]) => change_password(data, body),
        (
            _,
            [
                "v1",
                "channels",
                channel,
                "messages",
                message,
                "reactions",
                emoji,
            ],
        ) => react(data, method, (number(channel), number(message)), emoji),
        ("DELETE", ["v1", "channels", _, "messages", _]) | (_, ["v1", "users" | "bans", ..]) => {
            moderate(data, method, &path[1..])
        }
        ("GET", ["v1", last]) if last.starts_with("record?") => {
            needs(data, ADMINISTRATOR).map(|()| answer(200, &record(data, target)))
        }
        _ => return None,
    };
    Some(done)
}

/// As the server does, it ends the live connection too.
fn change_password(data: &mut Data, body: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let wanted = ChangePassword::decode(body).expect("a change");
    if wanted.old_password != data.password {
        return Err(ErrorCode::NOT_ALLOWED);
    }
    match (data.authenticator, &*wanted.code) {
        (Some(true), "") => return Err(ErrorCode::CODE_NEEDED),
        (Some(true), code) if code != CODE => return Err(ErrorCode::CODE_WRONG),
        _ => {}
    }
    data.password = wanted.new_password;
    for line in data.lines.drain(..) {
        let _ = line.shutdown(std::net::Shutdown::Both);
    }
    Ok(answer(200, &tokens()))
}

fn authenticator(data: &mut Data, what: &[&str], body: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let is_right = |password: &str| {
        let is_right = password == data.password;
        is_right.then_some(()).ok_or(ErrorCode::NOT_ALLOWED)
    };
    let holds = |code: &str| (code == CODE).then_some(()).ok_or(ErrorCode::CODE_WRONG);
    match (what, data.authenticator) {
        ([], is_on) => {
            is_right(&NewAuthenticator::decode(body).expect("a password").password)?;
            if is_on == Some(true) {
                return Err(ErrorCode::HAS_AUTHENTICATOR);
            }
            data.authenticator = Some(false);
            let secret = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".to_owned();
            Ok(answer(200, &Authenticator { secret }))
        }
        (["confirm"], Some(false)) => {
            holds(&ConfirmAuthenticator::decode(body).expect("a code").code)?;
            data.authenticator = Some(true);
            let codes = ["aaaa-1111", "bbbb-2222"].map(|code| RecoveryCode {
                code: code.to_owned(),
            });
            let codes = codes.into();
            Ok(answer(200, &RecoveryCodes { codes }))
        }
        (["remove"], Some(true)) => {
            let given = RemoveAuthenticator::decode(body).expect("a password and a code");
            is_right(&given.password)?;
            holds(&given.code)?;
            data.authenticator = None;
            Ok(answer(204, &Channels::default()))
        }
        _ => Err(ErrorCode::NOT_ALLOWED),
    }
}

const SEND_MESSAGES: u64 = Permissions::SEND_MESSAGES.bits();
const MANAGE_MESSAGES: u64 = Permissions::MANAGE_MESSAGES.bits();
const MANAGE_CHANNELS: u64 = Permissions::MANAGE_CHANNELS.bits();
const MANAGE_ROLES: u64 = Permissions::MANAGE_ROLES.bits();
const KICK_MEMBERS: u64 = Permissions::KICK_MEMBERS.bits();
const BAN_MEMBERS: u64 = Permissions::BAN_MEMBERS.bits();
const CREATE_INVITES: u64 = Permissions::CREATE_INVITES.bits();
const ADMINISTRATOR: u64 = Permissions::ADMINISTRATOR.bits();

fn needs(data: &Data, permission: u64) -> Result<(), ErrorCode> {
    let may = data.permissions & (permission | ADMINISTRATOR) != 0;
    may.then_some(()).ok_or(ErrorCode::NOT_ALLOWED)
}

fn number(text: &str) -> u64 {
    text.parse().expect("a number")
}

/// What a role can have, as the real server has it. That of everyone keeps its name.
fn check_role(
    roles: &[(Role, Vec<u64>)],
    own: Option<&Role>,
    new: &NewRole,
) -> Result<(), ErrorCode> {
    let moderation = MANAGE_MESSAGES | KICK_MEMBERS | BAN_MEMBERS;
    let known = SEND_MESSAGES | MANAGE_CHANNELS | MANAGE_ROLES | CREATE_INVITES | moderation;
    if new.permissions & ADMINISTRATOR != 0 {
        return Err(ErrorCode::NOT_ALLOWED);
    }
    let is_renamed = own.is_none_or(|own| own.name != new.name);
    if new.permissions & !known != 0 || (is_renamed && own.is_some_and(|own| own.is_everyone)) {
        return Err(ErrorCode::INVALID);
    }
    let is_taken = roles.iter().any(|(role, _)| role.name == new.name);
    if is_renamed && is_taken {
        return Err(ErrorCode::NAME_TAKEN);
    }
    Ok(())
}

/// Nobody gives or takes the role that everyone has, or removes it.
fn of_some(role: &Role) -> Result<(), ErrorCode> {
    let is_of_some = !role.is_everyone;
    is_of_some.then_some(()).ok_or(ErrorCode::INVALID)
}

/// Whether one user is above another is for the real server to say.
fn roles(data: &mut Data, method: &str, of: &[&str], body: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let empty = || answer(204, &Channels::default());
    needs(data, MANAGE_ROLES)?;
    let name_of = |id: u64| match OTHERS.iter().find(|(other, _)| *other == id) {
        Some((_, name)) => (*name).to_owned(),
        None => data.name.clone(),
    };
    let changed = || NewRole::decode(body).expect("a role");
    let at = |id: &str| {
        let id = number(id);
        let at = data.roles.iter().position(|(role, _)| role.id == id);
        at.ok_or(ErrorCode::NOT_ALLOWED)
    };
    match (method, of) {
        ("GET", []) => {
            let roles = data.roles.iter().map(|(role, users)| Role {
                users: u64::try_from(users.len()).expect("few"),
                ..role.clone()
            });
            let roles = roles.collect();
            Ok(answer(200, &Roles { roles }))
        }
        ("POST", []) => {
            needs(data, ADMINISTRATOR)?;
            let new = changed();
            check_role(&data.roles, None, &new)?;
            let role = Role {
                id: data
                    .roles
                    .iter()
                    .map(|(role, _)| role.id)
                    .max()
                    .unwrap_or(0)
                    + 1,
                name: new.name,
                permissions: new.permissions,
                ..Role::default()
            };
            let made = answer(200, &role);
            data.roles.push((role, Vec::new()));
            Ok(made)
        }
        ("PUT", [id]) => {
            needs(data, ADMINISTRATOR)?;
            let at = at(id)?;
            let new = changed();
            let own = &data.roles[at].0;
            check_role(&data.roles, Some(own), &new)?;
            if own.permissions & ADMINISTRATOR != 0 {
                return Err(ErrorCode::NOT_ALLOWED);
            }
            let role = &mut data.roles[at].0;
            (role.name, role.permissions) = (new.name, new.permissions);
            Ok(empty())
        }
        ("DELETE", [id]) => {
            needs(data, ADMINISTRATOR)?;
            let at = at(id)?;
            of_some(&data.roles[at].0)?;
            if data.roles[at].0.permissions & ADMINISTRATOR != 0 {
                return Err(ErrorCode::NOT_ALLOWED);
            }
            data.roles.remove(at);
            Ok(empty())
        }
        ("GET", [id, "members"]) => {
            let (role, users) = &data.roles[at(id)?];
            of_some(role)?;
            let users = users.iter();
            let members = users.map(|&user_id| Member {
                user_id,
                name: name_of(user_id),
            });
            let mut members: Vec<_> = members.collect();
            members.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(answer(200, &Members { members }))
        }
        ("POST", [id, "members"]) => {
            let at = at(id)?;
            of_some(&data.roles[at].0)?;
            let name = NewMember::decode(body).expect("a name").name;
            let user = OTHERS.iter().find(|(_, other)| *other == name);
            let (user, _) = user.ok_or(ErrorCode::NO_SUCH_USER)?;
            let users = &mut data.roles[at].1;
            if !users.contains(user) {
                users.push(*user);
            }
            Ok(empty())
        }
        ("DELETE", [id, "members", user]) => {
            let (at, user) = (at(id)?, number(user));
            of_some(&data.roles[at].0)?;
            data.roles[at].1.retain(|id| *id != user);
            Ok(empty())
        }
        _ => Err(ErrorCode::NOT_ALLOWED),
    }
}

/// Reactions (ADR 0100). Whoever may not write can still take theirs back.
fn react(
    data: &mut Data,
    method: &str,
    (channel, message): (u64, u64),
    emoji: &str,
) -> Result<Vec<u8>, ErrorCode> {
    let emoji = Emoji::from_path(emoji).ok_or(ErrorCode::INVALID)?;
    let add = method == "PUT";
    if add {
        needs(data, SEND_MESSAGES)?;
    }
    let room = data.room(channel).ok_or(ErrorCode::NOT_ALLOWED)?;
    if !room.messages.iter().any(|m| m.sequence == message) {
        return Err(ErrorCode::NOT_ALLOWED);
    }
    data.react(channel, message, emoji.as_str(), (USER, add));
    Ok(answer(204, &Channels::default()))
}

/// Deleting messages, removing and banning (ADRs 0091 and 0092).
fn moderate(data: &mut Data, method: &str, of: &[&str]) -> Result<Vec<u8>, ErrorCode> {
    let empty = || answer(204, &Channels::default());
    if let [_, channel, _, message] = of {
        let (channel, message) = (number(channel), number(message));
        let room = data.room(channel).ok_or(ErrorCode::NOT_ALLOWED)?;
        let deleted = MessageDeleted { sequence: message };
        let deleted = Some(EventKind::MessageDeleted(deleted));
        let mut log = room.log.iter();
        // It may have been deleted before.
        if log.any(|frame| matches!(frame, ServerFrameKind::Event(event) if event.kind == deleted))
        {
            return Ok(empty());
        }
        let mut messages = room.messages.iter();
        let found = messages.find(|other| other.sequence == message);
        let author = found.ok_or(ErrorCode::NOT_ALLOWED)?.author_name.clone();
        if author != data.name {
            needs(data, MANAGE_MESSAGES)?;
            let channel_name = data.room(channel).map(|room| room.name.clone());
            let entry = Entry {
                act: Act::DELETED_MESSAGE,
                name: author,
                channel_id: channel,
                channel_name: channel_name.unwrap_or_default(),
                message,
                ..Entry::default()
            };
            write_down(data, entry);
        }
        data.delete(channel, message);
        return Ok(empty());
    }
    let is_ban = of[0] == "bans";
    needs(data, if is_ban { BAN_MEMBERS } else { KICK_MEMBERS })?;
    let [_, user] = of else {
        let bans = data.bans.clone();
        return Ok(answer(200, &Bans { bans, more: false }));
    };
    let user = OTHERS.iter().find(|(id, _)| *id == number(user));
    let &(user_id, name) = user.ok_or(ErrorCode::NOT_ALLOWED)?;
    data.bans.retain(|ban| ban.user_id != user_id);
    let act = match (is_ban, method) {
        (true, "DELETE") => Act::LET_BACK,
        (true, _) => {
            data.bans.push(Ban {
                user_id,
                name: name.to_owned(),
                at_ms: 1_798_000_000_000,
                by: data.name.clone(),
            });
            Act::BANNED
        }
        (false, _) => Act::REMOVED,
    };
    if act != Act::LET_BACK {
        for room in &mut data.rooms {
            room.members.retain(|id| *id != user_id);
        }
    }
    let entry = Entry {
        act,
        user_id,
        name: name.to_owned(),
        ..Entry::default()
    };
    write_down(data, entry);
    Ok(empty())
}

fn write_down(data: &mut Data, entry: Entry) {
    let entry = Entry {
        id: data.record.len() as u64 + 1,
        at_ms: 1_798_000_000_000,
        by: data.name.clone(),
        ..entry
    };
    data.record.push(entry);
}

/// `/v1/record?limit=50&before=7`
fn record(data: &Data, target: &str) -> Record {
    let (_, query) = target.split_once('?').expect("a query");
    let field = |name: &str| {
        let field = query.split('&').find_map(|field| field.strip_prefix(name));
        field.map(number)
    };
    let before = field("before=").unwrap_or(u64::MAX);
    let limit = usize::try_from(field("limit=").expect("a limit")).expect("a small one");
    let older = data.record.iter().rev().filter(|entry| entry.id < before);
    let more = older.clone().count() > limit;
    let entries = older.take(limit).cloned().collect();
    Record { entries, more }
}

/// Messages with words that begin like all of these, as the real one finds them (ADR 0112).
fn found(data: &Data, search: &Search) -> FoundMessages {
    let has_all = |message: &HistoryMessage| {
        let mut wanted = search.text.split_whitespace();
        wanted.all(|word| {
            let mut words = message.content.split_whitespace();
            words.any(|one| one.starts_with(word))
        })
    };
    let place = |channel_id: u64, message: &HistoryMessage| {
        (message.created_at_ms * 1000, channel_id, message.sequence)
    };
    let mut all = Vec::new();
    for room in &data.rooms {
        if search.channel_id == 0 || search.channel_id == room.id {
            let there = room.messages.iter().filter(|message| has_all(message));
            all.extend(there.map(|message| (place(room.id, message), message)));
        }
    }
    all.sort_by_key(|(place, _)| std::cmp::Reverse(*place));
    if let Some(before) = &search.before {
        let before = (before.created_at_us, before.channel_id, before.sequence);
        all.retain(|(place, _)| *place < before);
    }
    let more = all.len() > FOUND;
    all.truncate(FOUND);
    let next = all.last().filter(|_| more).map(|(place, _)| FoundPlace {
        created_at_us: place.0,
        channel_id: place.1,
        sequence: place.2,
    });
    let one = |((_, channel_id, _), message): (_, &HistoryMessage)| FoundMessage {
        channel_id,
        message: Some(message.clone()),
    };
    let messages = all.into_iter().map(one).collect();
    FoundMessages { messages, next }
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
    let limit = if data.most == 0 {
        limit
    } else {
        limit.min(data.most)
    };
    let room = data.room(id.expect("a channel"))?;
    let older = room.messages.iter().rev().filter(|m| m.sequence < before);
    let more = older.clone().count() > limit;
    let messages = older.take(limit).cloned().collect();
    Some(Messages { messages, more })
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
        while lock(data).is_held {
            std::thread::sleep(Duration::from_millis(1));
        }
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
                    Some(ClientFrameKind::JoinCall(join)) => {
                        data.joins.push(join.channel_id);
                        let how = if join.muted { ", muted" } else { "" };
                        (data.in_calls).push(format!("joins {}{how}", join.channel_id));
                        out.extend(frame(place(join.join_id, data.voice_port)));
                    }
                    Some(ClientFrameKind::SetMuted(mute)) => {
                        data.in_calls.push(format!("muted: {}", mute.muted));
                    }
                    Some(ClientFrameKind::LeaveCall(_)) => data.in_calls.push("leaves".to_owned()),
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
        max_file_bytes: data.longest_file,
        max_in_call: data.most_in_call,
    }));
    for call in &data.calls {
        out.extend(frame(ServerFrameKind::CallState(call.clone())));
    }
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
                for missed in room.log.iter().skip(at.sequence as usize) {
                    out.extend(frame(missed.clone()));
                }
            }
            None => out.extend(frame(ServerFrameKind::Resync(Resync {
                channel_id: room.id,
                sequence: room.log.len() as u64,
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
        reply_to,
        files,
    } = message;
    let there = files.iter().map(|wanted| {
        let mut files = data.files.iter();
        let stored = files.find(|stored| stored.file.id == wanted.id);
        stored
            .filter(|stored| stored.is_whole())
            .map(|stored| stored.file.clone())
    });
    let files: Option<Vec<_>> = there.collect();
    let refusal = match data.room(channel_id) {
        Some(_) if files.is_none() => Some(ErrorCode::FILE_GONE),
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
                reply_to,
                files: files.unwrap_or_default(),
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
