use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread::{self, JoinHandle};

use super::*;
use crate::calls::{self, Why};
use crate::outbox::New;
use crate::session::{Memory, lock};
use crate::stand_in::{Asked, Reply, StandIn, Talk, answer, nobody, refuse, written};
use crate::voice;
use duydas_proto::requests::Tokens;
use duydas_proto::v1::ServerFrameKind as Frame;
use duydas_proto::v1::{
    self, CallEnded, CallJoined, CallMember, CallState, ChannelGone, Event, JoinCall, LeaveCall,
    MessageDeleted, MessageSent, ReactionChanged, Ready, Resync, SendMessage,
};

const QUARTER: u32 = 15 * 60 * 1000;
const PATIENCE: Duration = Duration::from_secs(20);

/// So that nobody waits for long.
fn quick() -> Pace {
    Pace {
        ready: PATIENCE,
        first_wait: Duration::from_millis(1),
        longest_wait: Duration::from_millis(5),
        good_after: PATIENCE,
        next_token: Duration::from_millis(20),
        replaced_within: PATIENCE,
        websocket: Limits::default(),
    }
}

fn tokens(number: usize, access_for_ms: u32) -> Tokens {
    Tokens {
        access_token: format!("duydas_a_{number}"),
        refresh_token: format!("duydas_r_{number}"),
        access_for_ms,
    }
}

fn talk(talk: impl FnOnce(&mut Talk<'_>) + 'static) -> Reply {
    Reply::Talk(Box::new(talk))
}

/// A server whose tokens hold for a quarter of an hour, with this at the gateway. The first number
/// says how many came to the gateway before.
fn gateway(reply: impl Fn(usize, &Asked) -> Reply + Send + Sync + 'static) -> StandIn {
    let came = Mutex::new(0);
    StandIn::new(move |before, asked| {
        if asked.line != "GET /v1/gateway" {
            return answer(200, &tokens(before, QUARTER));
        }
        let mut came = came.lock().expect("no panic");
        *came += 1;
        reply(*came - 1, asked)
    })
}

fn ready() -> Frame {
    Frame::Ready(Ready {
        protocol_version: PROTOCOL_VERSION,
        server_version: "test".to_owned(),
        user_id: 7,
        max_content_bytes: 4000,
        max_file_bytes: 1 << 20,
        log_id: LOG.to_vec(),
        max_in_call: 0,
    })
}

fn ready_for_calls() -> Frame {
    match ready() {
        Frame::Ready(ready) => Frame::Ready(Ready {
            max_in_call: 25,
            ..ready
        }),
        other => other,
    }
}

fn message(content: &str) -> MessageCreated {
    MessageCreated {
        author_id: 9,
        created_at_ms: 5,
        content: content.to_owned(),
        send_id: vec![1; 16],
        author_name: "ada".to_owned(),
        reply_to: 0,
        files: Vec::new(),
    }
}

fn event(channel_id: u64, sequence: u64) -> Frame {
    Frame::Event(Event {
        channel_id,
        sequence,
        kind: Some(EventKind::MessageCreated(message(&sequence.to_string()))),
    })
}

fn resync(channel_id: u64, sequence: u64) -> Frame {
    Frame::Resync(Resync {
        channel_id,
        sequence,
    })
}

const LOG: LogId = [4; 16];

const ONLINE: Update = Update::Online {
    user_id: 7,
    max_content_bytes: 4000,
    max_file_bytes: 1 << 20,
    max_in_call: 0,
};

fn told(channel_id: u64, sequence: u64) -> Update {
    Update::Message {
        channel_id,
        sequence,
        message: message(&sequence.to_string()),
    }
}

fn deleted(channel_id: u64, sequence: u64, message: u64) -> Frame {
    Frame::Event(Event {
        channel_id,
        sequence,
        kind: Some(EventKind::MessageDeleted(MessageDeleted {
            sequence: message,
        })),
    })
}

/// User 7 is the one of [`ONLINE`].
fn reacted(
    sequence: u64,
    message: u64,
    emoji: &str,
    (count, user_id, added): (u32, u64, bool),
) -> Frame {
    Frame::Event(Event {
        channel_id: 3,
        sequence,
        kind: Some(EventKind::ReactionChanged(ReactionChanged {
            sequence: message,
            emoji: emoji.to_owned(),
            count,
            user_id,
            added,
        })),
    })
}

/// A client that runs.
struct Client {
    session: Arc<Mutex<Session>>,
    outbox: Outbox,
    calls: Arc<Calls>,
    /// What the calls tell.
    states: Receiver<calls::State>,
    interrupt: Interrupt,
    updates: Receiver<Update>,
    thread: JoinHandle<(Gateway, End)>,
}

impl Client {
    fn start(stand_in: &StandIn, positions: &[(u64, u64)], pace: Pace) -> Self {
        let password = Secret::new("correct horse battery".to_owned());
        let vault = Box::new(Memory::default());
        let session = Session::sign_in(stand_in.server(), vault, "ada", &password, None, "laptop");
        let session = Arc::new(Mutex::new(session.expect("a session")));
        let mut gateway = Gateway::new(Some(LOG), positions.iter().copied());
        gateway.pace = pace;
        let (interrupt, outbox) = (Interrupt::new(), Outbox::default());
        let (tell, updates) = mpsc::channel();
        let (its_session, its_interrupt) = (Arc::clone(&session), interrupt.clone());
        let its_outbox = outbox.clone();
        let (tell_state, states) = mpsc::channel();
        let calls = Calls::new(move |news| {
            if let calls::News::State(state) = news {
                let _ = tell_state.send(state);
            }
        });
        let calls = Arc::new(calls.expect("a thread"));
        let its_calls = Arc::clone(&calls);
        let thread = thread::spawn(move || {
            let mut tell = |update| {
                let _ = tell.send(update);
            };
            let end = gateway.run(
                &its_session,
                &its_outbox,
                &its_calls,
                &its_interrupt,
                &mut tell,
            );
            (gateway, end)
        });
        Self {
            session,
            outbox,
            calls,
            states,
            interrupt,
            updates,
            thread,
        }
    }

    fn next(&self) -> Update {
        self.updates.recv_timeout(PATIENCE).expect("an update")
    }

    /// Why there is no connection, which is the next thing told.
    fn lost(&self) -> (Reason, Duration) {
        match self.next() {
            Update::Offline { reason, retry_in } => (reason, retry_in),
            other => panic!("{other:?}"),
        }
    }

    fn stop(self) -> Vec<(u64, u64)> {
        self.interrupt.stop();
        let (gateway, end) = self.thread.join().expect("no panic");
        assert_eq!(end, End::Stopped);
        gateway.positions().collect()
    }
}

/// What the client asks for a place with, which is the next thing it says.
fn asked_in(talk: &mut Talk<'_>) -> JoinCall {
    match talk.next() {
        Some(ClientFrameKind::JoinCall(join)) => join,
        other => panic!("{other:?}"),
    }
}

/// A connection of its own knows nothing of what was asked for on the one before.
#[test]
fn calls_are_asked_for_on_each_connection() {
    let stand_in = gateway(|before, _| {
        talk(move |talk| {
            talk.hello();
            talk.say(ready_for_calls());
            let join = asked_in(talk);
            assert_eq!((join.channel_id, join.muted), (3, true));
            let ended = |join_id, code| {
                Frame::CallEnded(CallEnded {
                    join_id,
                    code,
                    retry_after_ms: None,
                })
            };
            if before == 0 {
                return;
            }
            assert_eq!(join.join_id, 2);
            talk.say(Frame::CallState(CallState {
                channel_id: 3,
                members: vec![CallMember::default()],
            }));
            talk.say(ended(1, ErrorCode::CALL_ELSEWHERE));
            // A fingerprint that is none, so no device is opened for it.
            talk.say(Frame::CallJoined(CallJoined {
                join_id: 2,
                fingerprint: vec![1],
                ..CallJoined::default()
            }));
            let leave = LeaveCall { join_id: 2 };
            assert_eq!(talk.next(), Some(ClientFrameKind::LeaveCall(leave)));
            let join = asked_in(talk);
            talk.say(ended(join.join_id, ErrorCode::NOT_ALLOWED));
            // What is to be said at once goes at once.
            let join_id = asked_in(talk).join_id;
            let leave = LeaveCall { join_id };
            assert_eq!(talk.next(), Some(ClientFrameKind::LeaveCall(leave)));
            assert_eq!(asked_in(talk).join_id, join_id + 1);
            let too_many = vec![CallMember::default(); 26];
            talk.say(Frame::CallState(CallState {
                channel_id: 3,
                members: too_many,
            }));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let join = || client.calls.join(3, voice::Config::default());
    let state = || client.states.recv_timeout(PATIENCE).expect("a state");
    client.calls.set_muted(true);
    join();
    assert_eq!(state(), calls::State::Joining { channel_id: 3 });
    let online = Update::Online {
        user_id: 7,
        max_content_bytes: 4000,
        max_file_bytes: 1 << 20,
        max_in_call: 25,
    };
    assert_eq!(client.next(), online);
    client.lost();
    assert_eq!(client.next(), online);
    let in_call = Update::InCall {
        channel_id: 3,
        members: vec![CallMember::default()],
    };
    assert_eq!(client.next(), in_call);
    let why = Some(Why::System);
    assert_eq!(state(), calls::State::Out { why });
    join();
    assert_eq!(state(), calls::State::Joining { channel_id: 3 });
    let why = Some(Why::Refused(ErrorCode::NOT_ALLOWED));
    assert_eq!(state(), calls::State::Out { why });
    join();
    join();
    assert_eq!(state(), calls::State::Joining { channel_id: 3 });
    assert_eq!(client.lost().0, Reason::NotDuydas);
    // Nobody waits in vain for a gateway that does not run any more.
    client.interrupt.stop();
    let why = Some(Why::Offline);
    assert_eq!(state(), calls::State::Out { why });
    client.stop();
}

/// Whatever the server says of how many there can be. An empty entry has two bytes.
#[test]
fn calls_do_not_have_more_people_than_there_can_be() {
    let stand_in = gateway(|before, _| {
        talk(move |talk| {
            talk.hello();
            let Frame::Ready(ready) = ready() else {
                panic!("it is that");
            };
            talk.say(Frame::Ready(Ready {
                max_in_call: u32::MAX,
                ..ready
            }));
            let state = |channel_id, count| {
                let members = vec![CallMember::default(); count];
                Frame::CallState(CallState {
                    channel_id,
                    members,
                })
            };
            if before == 0 {
                talk.say(state(1, MOST_IN_CALL + 1));
                return listen(talk);
            }
            if before == 1 {
                for length in [LONGEST_NAME, LONGEST_NAME + 1] {
                    let mut frame = state(1, 1);
                    if let Frame::CallState(state) = &mut frame {
                        state.members[0].name = "a".repeat(length);
                    }
                    talk.say(frame);
                }
                return listen(talk);
            }
            // One that is over, or told of again, does not count twice.
            for _ in 0..3 {
                talk.say(state(1, MOST_IN_CALL));
            }
            talk.say(state(2, MOST_IN_CALL));
            talk.say(state(2, 0));
            let calls = (MOST_IN_CALLS / MOST_IN_CALL) as u64;
            for channel_id in 3..=calls + 1 {
                talk.say(state(channel_id, MOST_IN_CALL));
            }
            talk.say(state(2, 1));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let is_online = |update| matches!(update, Update::Online { .. });
    assert!(is_online(client.next()));
    assert_eq!(client.lost().0, Reason::NotDuydas);
    assert!(is_online(client.next()));
    assert!(matches!(client.next(), Update::InCall { .. }));
    assert_eq!(client.lost().0, Reason::NotDuydas);
    assert!(is_online(client.next()));
    let told = 3 + 2 + MOST_IN_CALLS / MOST_IN_CALL - 1;
    for _ in 0..told {
        assert!(matches!(client.next(), Update::InCall { .. }));
    }
    assert_eq!(client.lost().0, Reason::NotDuydas);
    client.stop();
}

/// Nothing else happens that would have the client look for the second one.
#[test]
fn all_that_waits_for_the_server_goes_at_once() {
    let (say, said) = std::sync::mpsc::channel();
    let stand_in = gateway(move |_, _| {
        let say = say.clone();
        talk(move |talk| {
            talk.hello();
            talk.say(ready_for_calls());
            for _ in 0..3 {
                let _ = say.send(talk.next());
            }
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], Pace::default());
    assert!(matches!(client.next(), Update::Online { .. }));
    let leave = |join_id| ClientFrameKind::LeaveCall(LeaveCall { join_id });
    // It is said to be online before the calls hear of it.
    while !client.calls.say_together((1..=3).map(leave).collect()) {
        std::thread::sleep(Duration::from_millis(1));
    }
    for join_id in 1..=3 {
        assert_eq!(said.recv_timeout(PATIENCE), Ok(Some(leave(join_id))));
    }
    client.stop();
}

/// Until the client leaves.
fn listen(talk: &mut Talk<'_>) {
    while talk.next().is_some() {}
}

#[test]
fn positions_do_not_outlive_the_logs_they_are_in() {
    const OTHER: LogId = [5; 16];
    let stand_in = gateway(|before, _| {
        talk(move |talk| {
            let hello = talk.hello();
            let positions: Vec<_> = hello.positions.iter().map(|at| at.sequence).collect();
            let Frame::Ready(mut ready) = ready() else {
                unreachable!()
            };
            ready.log_id = OTHER.to_vec();
            if before == 0 {
                assert_eq!((hello.log_id, positions), (LOG.to_vec(), vec![11, 2]));
                talk.say(Frame::Ready(ready));
                talk.say(resync(3, 5));
                return;
            }
            assert_eq!((hello.log_id, positions), (OTHER.to_vec(), vec![5]));
            talk.say(Frame::Ready(ready));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[(3, 11), (4, 2)], quick());
    assert_eq!(client.next(), Update::NewLog { log_id: OTHER });
    assert_eq!(client.next(), ONLINE);
    let resync = Update::Resync {
        channel_id: 3,
        sequence: 5,
    };
    assert_eq!(client.next(), resync);
    client.lost();
    assert_eq!(client.next(), ONLINE, "the logs are the same as before");
    assert_eq!(client.stop(), [(3, 5)]);
}

#[test]
fn what_happens_is_told_in_order() {
    let stand_in = gateway(|_, asked| {
        assert_eq!(asked.token(), Some("duydas_a_0"));
        talk(|talk| {
            let hello = talk.hello();
            assert_eq!((hello.newest_version, hello.oldest_version), (1, 1));
            assert_eq!(hello.client_version, env!("CARGO_PKG_VERSION"));
            assert_eq!(
                hello.positions,
                [
                    ChannelPosition {
                        channel_id: 3,
                        sequence: 11
                    },
                    ChannelPosition {
                        channel_id: 4,
                        sequence: 2
                    }
                ]
            );
            talk.say(ready());
            talk.say(event(3, 12));
            talk.say(resync(5, 40));
            talk.say(event(5, 41));
            talk.say(event(3, 13));
            talk.say(Frame::ChannelGone(ChannelGone { channel_id: 4 }));
            // A channel that comes back, and something of a later version.
            talk.say(resync(4, 0));
            talk.say(Frame::Event(Event {
                channel_id: 4,
                sequence: 1,
                kind: None,
            }));
            talk.raw(&[]);
            talk.say(Frame::MessageSent(MessageSent {
                sequence: 1,
                ..MessageSent::default()
            }));
            talk.say(Frame::Error(v1::Error {
                code: ErrorCode::TOO_LONG,
                send_id: Some(vec![1; 16]),
                retry_after_ms: None,
            }));
            talk.say(event(4, 2));
            talk.say(deleted(4, 3, 1));
            // One that was gone before it was read.
            talk.say(deleted(4, 4, 4));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[(4, 2), (3, 11)], quick());
    for update in [
        ONLINE,
        told(3, 12),
        Update::Resync {
            channel_id: 5,
            sequence: 40,
        },
        told(5, 41),
        told(3, 13),
        Update::Gone { channel_id: 4 },
        Update::Resync {
            channel_id: 4,
            sequence: 0,
        },
        Update::Unknown {
            channel_id: 4,
            sequence: 1,
        },
        told(4, 2),
        Update::Deleted {
            channel_id: 4,
            sequence: 3,
            message: 1,
        },
        Update::Deleted {
            channel_id: 4,
            sequence: 4,
            message: 4,
        },
    ] {
        assert_eq!(client.next(), update);
    }
    assert_eq!(client.stop(), [(3, 13), (4, 4), (5, 41)]);
}

/// Only what the user did, perhaps on another device, says whether theirs is there.
#[test]
fn reactions_are_told_with_whose_they_are() {
    let longest = "a".repeat(64);
    let emoji = longest.clone();
    let stand_in = gateway(move |_, _| {
        let emoji = emoji.clone();
        talk(move |talk| {
            talk.hello();
            talk.say(ready());
            talk.say(reacted(12, 11, "a", (2, 8, true)));
            talk.say(reacted(13, 11, "a", (3, 7, true)));
            talk.say(reacted(14, 1, "a", (0, 7, false)));
            talk.say(reacted(15, 1, &emoji, (1, 8, true)));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[(3, 11)], quick());
    assert_eq!(client.next(), ONLINE);
    for (sequence, message, emoji, count, mine) in [
        (12, 11, "a", 2, None),
        (13, 11, "a", 3, Some(true)),
        (14, 1, "a", 0, Some(false)),
        (15, 1, &*longest, 1, None),
    ] {
        let told = Update::Reacted {
            channel_id: 3,
            sequence,
            message,
            emoji: emoji.to_owned(),
            count,
            mine,
        };
        assert_eq!(client.next(), told);
    }
    assert_eq!(client.stop(), [(3, 15)]);
}

#[test]
fn after_a_break_it_goes_on_from_where_it_was() {
    let stand_in = gateway(|came, _| {
        talk(move |talk| {
            let sequence = 11 + came as u64;
            assert_eq!(talk.hello().positions[0].sequence, sequence);
            talk.say(ready());
            talk.say(event(3, sequence + 1));
            // And then nothing: the connection is cut.
        })
    });
    let client = Client::start(&stand_in, &[(3, 11)], quick());
    for sequence in 12..20 {
        assert_eq!(client.next(), ONLINE);
        assert_eq!(client.next(), told(3, sequence));
        assert_eq!(client.lost().0, Reason::Unreachable);
    }
    client.stop();
}

/// What the server says of a channel counts for the next connection too.
#[test]
fn it_asks_for_what_it_has_and_nothing_else() {
    let stand_in = gateway(|came, _| {
        talk(move |talk| {
            let positions = talk.hello().positions;
            talk.say(ready());
            if came == 0 {
                talk.say(resync(3, 40));
                talk.say(event(3, 41));
                talk.say(Frame::ChannelGone(ChannelGone { channel_id: 4 }));
            } else {
                let at = |sequence| ChannelPosition {
                    channel_id: 3,
                    sequence,
                };
                assert_eq!(positions, [at(41)]);
                talk.say(event(3, 42));
                listen(talk);
            }
        })
    });
    let client = Client::start(&stand_in, &[(3, 11), (4, 2)], quick());
    assert_eq!(client.next(), ONLINE);
    assert!(matches!(client.next(), Update::Resync { .. }));
    assert_eq!(client.next(), told(3, 41));
    assert_eq!(client.next(), Update::Gone { channel_id: 4 });
    assert_eq!(client.lost().0, Reason::Unreachable);
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.next(), told(3, 42));
    assert_eq!(client.stop(), [(3, 42)]);
}

/// Whoever says something that cannot be is not followed any further, and nothing of it is told.
#[test]
fn a_server_that_makes_no_sense_is_left() {
    type Say = fn(&mut Talk<'_>);
    let cases: [(bool, Say); 25] = [
        // Nothing can be deleted before it is there.
        (true, |talk| talk.say(deleted(3, 12, 13))),
        (true, |talk| talk.say(deleted(3, 12, 0))),
        (true, |talk| talk.say(event(3, 13))),
        (true, |talk| talk.say(event(3, 11))),
        (true, |talk| talk.say(event(3, 0))),
        (true, |talk| talk.say(event(8, 1))),
        (true, |talk| talk.say(ready())),
        (true, |talk| talk.text("hello")),
        (true, |talk| talk.raw(&[0xff])),
        (true, |talk| {
            talk.say(Frame::MessageSent(MessageSent::default()));
        }),
        (false, |talk| {
            talk.say(Frame::Error(v1::Error {
                send_id: Some(vec![1; 16]),
                ..v1::Error::default()
            }));
        }),
        (false, |talk| {
            talk.say(Frame::Ready(Ready {
                protocol_version: PROTOCOL_VERSION,
                log_id: LOG.to_vec(),
                ..Ready::default()
            }));
        }),
        (false, |talk| {
            // The logs have no name.
            talk.say(Frame::Ready(Ready {
                protocol_version: PROTOCOL_VERSION,
                max_content_bytes: 4000,
                log_id: vec![4; 15],
                ..Ready::default()
            }));
        }),
        (true, |talk| talk.say(changed(|m| m.reply_to = 12))),
        // More than there can be of a message, in little space.
        (true, |talk| {
            talk.say(changed(|m| m.files = vec![File::default(); 11]))
        }),
        (true, |talk| {
            talk.say(changed(|m| m.author_name = "a".repeat(1025)))
        }),
        (true, |talk| talk.say(changed(|m| m.send_id = vec![1; 65]))),
        // Reactions to what comes later, to nothing, without an emoji, and with a very long one.
        (true, |talk| talk.say(reacted(12, 12, "a", (1, 8, true)))),
        (true, |talk| talk.say(reacted(12, 0, "a", (1, 8, true)))),
        (true, |talk| talk.say(reacted(12, 1, "", (1, 8, true)))),
        (true, |talk| {
            talk.say(reacted(12, 1, &"a".repeat(65), (1, 8, true)))
        }),
        (false, |talk| talk.say(event(3, 12))),
        (false, |talk| talk.say(resync(3, 12))),
        (false, |talk| talk.raw(&[])),
        (false, |talk| {
            talk.say(Frame::Ready(Ready {
                protocol_version: 2,
                max_content_bytes: 4000,
                log_id: LOG.to_vec(),
                ..Ready::default()
            }));
        }),
    ];
    for (number, (is_ready, say)) in cases.into_iter().enumerate() {
        let stand_in = gateway(move |_, _| {
            talk(move |talk| {
                assert_eq!(talk.hello().positions[0].sequence, 11, "{number}");
                if is_ready {
                    talk.say(ready());
                }
                say(talk);
                // If that was taken, this is told.
                talk.say(if is_ready { event(3, 12) } else { ready() });
                listen(talk);
            })
        });
        let client = Client::start(&stand_in, &[(3, 11)], quick());
        for _ in 0..2 {
            if is_ready {
                assert_eq!(client.next(), ONLINE, "{number}");
            }
            assert_eq!(client.lost().0, Reason::NotDuydas, "{number}");
        }
        assert_eq!(client.stop(), [(3, 11)]);
    }
}

/// The twelfth event of a channel, a message that answers the twelfth.
fn changed(change: fn(&mut MessageCreated)) -> Frame {
    let mut frame = event(3, 12);
    if let Frame::Event(event) = &mut frame
        && let Some(EventKind::MessageCreated(message)) = &mut event.kind
    {
        change(message);
    }
    frame
}

/// The next thing that the client says, which is a message.
fn sent(talk: &mut Talk<'_>) -> SendMessage {
    match talk.next() {
        Some(ClientFrameKind::SendMessage(message)) => message,
        other => panic!("{other:?}"),
    }
}

fn has(message: &SendMessage, sequence: u64) -> Frame {
    Frame::MessageSent(MessageSent {
        send_id: message.send_id.clone(),
        channel_id: message.channel_id,
        sequence,
        created_at_ms: 5,
    })
}

fn back(message: &SendMessage, author_id: u64, sequence: u64) -> Frame {
    Frame::Event(Event {
        channel_id: message.channel_id,
        sequence,
        kind: Some(EventKind::MessageCreated(MessageCreated {
            author_id,
            created_at_ms: 5,
            content: message.content.clone(),
            send_id: message.send_id.clone(),
            author_name: "ada".to_owned(),
            reply_to: 0,
            files: Vec::new(),
        })),
    })
}

#[test]
fn what_the_user_writes_is_sent_at_once() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            for sequence in 1..=3 {
                let message = sent(talk);
                assert_eq!(message.content, sequence.to_string());
                talk.say(has(&message, sequence));
            }
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    for sequence in 1..=3 {
        // The connection waits for something to come, and has to be woken.
        thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        let send_id = client.outbox.add(3, sequence.to_string()).expect("random");
        let told = Update::Sent {
            send_id,
            channel_id: 3,
            sequence,
            created_at_ms: 5,
        };
        assert_eq!(client.next(), told);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(client.outbox.messages(), []);
    client.stop();
}

/// The answer got lost, so nobody knows. It is asked again with the same send_id, and the one after
/// it waits until then.
#[test]
fn a_message_is_asked_for_until_it_is_answered() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let all = Arc::clone(&asked);
    let stand_in = gateway(move |came, _| {
        let all = Arc::clone(&all);
        talk(move |talk| {
            talk.hello();
            talk.say(ready());
            let message = sent(talk);
            assert_eq!(message.content, "first");
            all.lock().expect("no panic").push(message.send_id.clone());
            if came == 2 {
                talk.say(has(&message, 1));
                let message = sent(talk);
                assert_eq!(message.content, "second");
                talk.say(has(&message, 2));
                listen(talk);
            }
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let first = client.outbox.add(3, "first".to_owned()).expect("random");
    client.outbox.add(3, "second".to_owned()).expect("random");
    for _ in 0..2 {
        assert_eq!(client.next(), ONLINE);
        assert_eq!(client.lost().0, Reason::Unreachable);
    }
    assert_eq!(client.next(), ONLINE);
    for number in [1, 2] {
        let update = client.next();
        assert!(matches!(update, Update::Sent { sequence, .. } if sequence == number));
    }
    assert_eq!(*asked.lock().expect("no panic"), [first; 3]);
    client.stop();
}

/// The number may be that of another message by now.
#[test]
fn what_is_still_to_be_sent_answers_nothing_in_other_logs() {
    let (tell, heard) = mpsc::channel();
    let stand_in = gateway(move |came, _| {
        let tell = tell.clone();
        talk(move |talk| {
            talk.hello();
            let Frame::Ready(mut ready) = ready() else {
                unreachable!()
            };
            // The third time they are those of the second.
            if came > 0 {
                ready.log_id = vec![5; 16];
            }
            talk.say(Frame::Ready(ready));
            let message = sent(talk);
            let _ = tell.send((message.content, message.reply_to));
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let reply = New {
        channel_id: 3,
        content: "x".to_owned(),
        reply_to: 7,
        ..New::default()
    };
    client.outbox.send(reply).expect("random");
    assert_eq!(client.next(), ONLINE);
    client.lost();
    assert_eq!(client.next(), Update::NewLog { log_id: [5; 16] });
    // It is so before the app hears of it and keeps what waits.
    assert_eq!(client.outbox.messages()[0].reply_to, 0);
    assert_eq!(client.next(), ONLINE);
    client.lost();
    assert_eq!(client.next(), ONLINE);
    let sent: Vec<_> = heard.iter().take(3).collect();
    let x = |reply_to| ("x".to_owned(), reply_to);
    assert_eq!(sent, [x(7), x(0), x(0)]);
    client.stop();
}

/// The message itself says that it is written, if it is the user's own.
#[test]
fn a_message_that_comes_back_is_not_sent_again() {
    let stand_in = gateway(|came, _| {
        talk(move |talk| {
            talk.hello();
            talk.say(ready());
            let message = sent(talk);
            if came == 0 {
                // Someone else used its send_id, and it came back in another channel.
                assert_eq!(message.content, "mine");
                talk.say(back(&message, 9, 12));
                let elsewhere = SendMessage {
                    channel_id: 4,
                    ..message
                };
                talk.say(back(&elsewhere, 7, 3));
                talk.say(has(&elsewhere, 3));
                return;
            }
            if came == 1 {
                assert_eq!(message.content, "mine");
                talk.say(back(&message, 7, 13));
                // The answer comes too, and is not needed any more.
                talk.say(has(&message, 13));
                let message = sent(talk);
                assert_eq!(message.content, "next");
                talk.say(has(&message, 14));
            }
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[(3, 11), (4, 2)], quick());
    let mine = client.outbox.add(3, "mine".to_owned()).expect("random");
    let next = client.outbox.add(3, "next".to_owned()).expect("random");
    assert_eq!(client.next(), ONLINE);
    for _ in 0..2 {
        assert!(matches!(client.next(), Update::Message { .. }));
    }
    assert_eq!(client.lost().0, Reason::Unreachable);
    assert_eq!(client.next(), ONLINE);
    let Update::Message { message, .. } = client.next() else {
        panic!("no message");
    };
    assert_eq!(message.send_id, mine);
    assert!(matches!(client.next(), Update::Sent { send_id, .. } if send_id == next));
    client.stop();
}

/// The connection waits for something to come, and has to be woken by each of these.
#[test]
fn what_the_user_decides_counts_at_once() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            let message = sent(talk);
            talk.say(Frame::Error(v1::Error {
                code: ErrorCode::NOT_ALLOWED,
                send_id: Some(message.send_id),
                retry_after_ms: None,
            }));
            // It is sent once more, and this time there is no answer.
            assert_eq!(sent(talk).content, "a");
            talk.say(resync(3, 40));
            let message = sent(talk);
            assert_eq!(message.content, "b");
            talk.say(has(&message, 1));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    let first = client.outbox.add(3, "a".to_owned()).expect("random");
    assert!(matches!(client.next(), Update::NotSent { .. }));
    let still = Duration::from_millis(50);
    thread::sleep(still);
    assert!(client.outbox.retry(&first));
    assert!(matches!(client.next(), Update::Resync { .. }));
    client.outbox.add(3, "b".to_owned()).expect("random");
    thread::sleep(still);
    let start = Instant::now();
    assert!(client.outbox.remove(&first).is_some());
    assert!(matches!(client.next(), Update::Sent { .. }));
    // Later, the time for an answer to the first one wakes it too.
    assert!(start.elapsed() < Duration::from_secs(2));
    client.stop();
}

/// A server that never answers a message is asked on a new connection.
#[test]
fn an_answer_that_does_not_come_ends_the_connection() {
    let stand_in = gateway(|came, _| {
        talk(move |talk| {
            talk.hello();
            talk.say(ready());
            let message = sent(talk);
            if came > 0 {
                talk.say(has(&message, 1));
            }
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    client.outbox.add(3, "a".to_owned()).expect("random");
    assert_eq!(client.lost().0, Reason::Unreachable);
    assert_eq!(client.next(), ONLINE);
    assert!(matches!(client.next(), Update::Sent { .. }));
    client.stop();
}

#[test]
fn what_the_server_does_not_take_is_told() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            let message = sent(talk);
            talk.say(Frame::Error(v1::Error {
                code: ErrorCode::NOT_ALLOWED,
                send_id: Some(message.send_id),
                retry_after_ms: None,
            }));
            // What is too long for it does not even come.
            let message = sent(talk);
            assert_eq!(message.content, "short");
            talk.say(has(&message, 1));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let add = |content: String| client.outbox.add(3, content).expect("random");
    let ids = [add("no".to_owned()), add("x".repeat(4001))];
    add("short".to_owned());
    assert_eq!(client.next(), ONLINE);
    for (send_id, code) in ids
        .into_iter()
        .zip([ErrorCode::NOT_ALLOWED, ErrorCode::TOO_LONG])
    {
        assert_eq!(client.next(), Update::NotSent { send_id, code });
    }
    assert!(matches!(client.next(), Update::Sent { .. }));
    let kept: Vec<_> = client.outbox.messages();
    assert_eq!([kept[0].send_id, kept[1].send_id], ids);
    client.stop();
}

#[test]
fn an_error_of_the_connections_own_ends_it() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(Frame::Error(v1::Error {
                code: ErrorCode::CLIENT_TOO_OLD,
                send_id: None,
                retry_after_ms: Some(70_000),
            }));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let refused = Reason::Refused(ErrorCode::CLIENT_TOO_OLD);
    let (reason, retry_in) = client.lost();
    let on_top = Duration::from_millis(5);
    assert_eq!(reason, refused);
    let wanted = Duration::from_secs(70);
    assert!(
        (wanted..=wanted + on_top).contains(&retry_in),
        "{retry_in:?}"
    );
    assert!(retry_in > wanted, "all of them would come at once");
    // Not even such a wait is waited for once it is stopped.
    client.stop();
}

#[test]
fn what_is_no_gateway_is_tried_again() {
    let stand_in = gateway(|came, _| {
        match came {
        0 => refuse(503, ErrorCode::INTERNAL, None),
        1 => Reply::Say(written(200, "text/html", "", b"<html>")),
        2 => Reply::Say(written(502, "text/html", "", b"<html>")),
        3 => Reply::Say(b"HTTP/1.1 101 x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n".to_vec()),
        4 => Reply::Cut(Vec::new()),
        5 => refuse(429, ErrorCode::RATE_LIMITED, Some(30)),
        _ => talk(|talk| {
            talk.hello();
            talk.say(ready());
            listen(talk);
        }),
    }
    });
    let client = Client::start(&stand_in, &[], quick());
    for reason in [
        Reason::Refused(ErrorCode::INTERNAL),
        Reason::NotDuydas,
        Reason::Refused(ErrorCode::INTERNAL),
        Reason::NotDuydas,
        Reason::Unreachable,
    ] {
        assert_eq!(client.lost().0, reason);
    }
    let limited = Reason::Refused(ErrorCode::RATE_LIMITED);
    let (reason, retry_in) = client.lost();
    assert_eq!(reason, limited);
    assert!(retry_in >= Duration::from_millis(30));
    assert_eq!(client.next(), ONLINE);
    client.stop();
}

/// The tokens run out at once until the client has come to the gateway. After that, `refresh` says
/// what it gets, for the first time, the second and so on.
fn renewing(
    refresh: impl Fn(usize) -> Reply + Send + Sync + 'static,
    reply: impl Fn(&Asked) -> Reply + Send + Sync + 'static,
) -> StandIn {
    let refreshes = Mutex::new(None);
    StandIn::new(move |_, asked| {
        let mut refreshes = refreshes.lock().expect("no panic");
        match (&*asked.line, &mut *refreshes) {
            ("POST /v1/sessions/refresh", Some(count)) => {
                *count += 1;
                refresh(*count)
            }
            ("GET /v1/gateway", _) => {
                refreshes.get_or_insert(0);
                reply(asked)
            }
            // A slow machine may be here before it connects, or even twice.
            _ => answer(200, &tokens(0, 100)),
        }
    })
}

#[test]
fn a_connection_outlives_its_token() {
    let refresh = |count| match count {
        // The server has trouble, and the connection goes on all the same.
        1 | 2 => refuse(503, ErrorCode::INTERNAL, None),
        _ => answer(200, &tokens(count, if count < 5 { 100 } else { QUARTER })),
    };
    let stand_in = renewing(refresh, |_| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            for number in 3..=5 {
                let Some(ClientFrameKind::Renew(renew)) = talk.next() else {
                    panic!("no token");
                };
                assert_eq!(renew.access_token, format!("duydas_a_{number}"));
            }
            talk.say(resync(3, 1));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    assert!(matches!(client.next(), Update::Resync { .. }));
    client.stop();
}

#[test]
fn a_token_that_does_not_hold_is_replaced() {
    let stand_in = gateway(|came, asked| {
        let token = asked.token().expect("a token").to_owned();
        match came {
            // The clock of whoever slept does not say that it ran out.
            0 => refuse(401, ErrorCode::UNAUTHORIZED, None),
            1 => {
                assert_eq!(token, "duydas_a_2");
                talk(|talk| {
                    talk.hello();
                    talk.say(ready());
                    talk.close(close::UNAUTHORIZED);
                })
            }
            _ => {
                assert_eq!(token, "duydas_a_4");
                talk(|talk| {
                    talk.hello();
                    talk.say(ready());
                    listen(talk);
                })
            }
        }
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.lost().0, Reason::Closed(Some(close::UNAUTHORIZED)));
    assert_eq!(client.next(), ONLINE);
    client.stop();
}

/// A server that takes no token at all is not asked without a pause.
#[test]
fn a_new_token_is_tried_once() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all = Arc::clone(&seen);
    let stand_in = gateway(move |_, asked| {
        let token = asked.token().expect("a token").to_owned();
        all.lock().expect("no panic").push(token);
        refuse(401, ErrorCode::UNAUTHORIZED, None)
    });
    let client = Client::start(&stand_in, &[], quick());
    for _ in 0..3 {
        assert_eq!(client.lost().0, Reason::Refused(ErrorCode::UNAUTHORIZED));
    }
    client.stop();
    let mut seen = seen.lock().expect("no panic").clone();
    let tries = seen.len();
    assert!(tries >= 4, "{tries}");
    seen.dedup();
    assert_eq!(seen.len(), tries, "one that was refused came again");
}

#[test]
fn nobody_gets_a_second_token_before_it_says_who_it_is() {
    let refreshes = Arc::new(Mutex::new(0));
    let count = Arc::clone(&refreshes);
    let stand_in = renewing(
        move |number| {
            *count.lock().expect("no panic") = number;
            answer(200, &tokens(number, QUARTER))
        },
        move |_| {
            let refreshes = Arc::clone(&refreshes);
            talk(move |talk| {
                talk.hello();
                // The token has run out by then.
                thread::sleep(Duration::from_millis(300));
                assert_eq!(*refreshes.lock().expect("no panic"), 0);
                talk.say(ready());
                assert!(matches!(talk.next(), Some(ClientFrameKind::Renew(_))));
                talk.say(resync(3, 1));
                listen(talk);
            })
        },
    );
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    assert!(matches!(client.next(), Update::Resync { .. }));
    client.stop();
}

/// It is the newest token that does not hold, not the one that the connection began with.
#[test]
fn a_renewed_token_that_does_not_hold_is_replaced() {
    let refresh = |count| answer(200, &tokens(count, QUARTER));
    let came = Mutex::new(0);
    let stand_in = renewing(refresh, move |asked| {
        let mut came = came.lock().expect("no panic");
        *came += 1;
        if *came == 1 {
            return talk(|talk| {
                talk.hello();
                talk.say(ready());
                assert!(matches!(talk.next(), Some(ClientFrameKind::Renew(_))));
                talk.close(close::UNAUTHORIZED);
            });
        }
        assert_eq!(asked.token(), Some("duydas_a_2"));
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.lost().0, Reason::Closed(Some(close::UNAUTHORIZED)));
    assert_eq!(client.next(), ONLINE);
    client.stop();
}

#[test]
fn a_session_that_is_over_ends_it() {
    // When it connects, and while it is connected.
    for connects in [false, true] {
        let over = || refuse(401, ErrorCode::UNAUTHORIZED, None);
        let stand_in = if connects {
            renewing(
                move |_| over(),
                |_| {
                    talk(|talk| {
                        talk.hello();
                        talk.say(ready());
                        listen(talk);
                    })
                },
            )
        } else {
            StandIn::new(move |_, asked| match &*asked.line {
                "POST /v1/sessions" => answer(200, &tokens(0, 0)),
                _ => over(),
            })
        };
        let client = Client::start(&stand_in, &[(3, 11)], quick());
        if connects {
            assert_eq!(client.next(), ONLINE);
        }
        let last = client.updates.recv_timeout(PATIENCE);
        assert_eq!(last, Err(RecvTimeoutError::Disconnected));
        let (gateway, end) = client.thread.join().expect("no panic");
        assert_eq!(end, End::SignedOut);
        assert_eq!(gateway.positions().collect::<Vec<_>>(), [(3, 11)]);
        assert!(lock(&client.session).is_over());
    }
}

/// Once may be a connection of its own that came late. But two apps with one session would throw
/// each other out without an end.
#[test]
fn whoever_was_replaced_twice_does_not_come_back() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            talk.close(close::REPLACED);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let replaced = Reason::Closed(Some(close::REPLACED));
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.lost().0, replaced);
    assert_eq!(client.next(), ONLINE);
    let last = client.updates.recv_timeout(PATIENCE);
    assert_eq!(last, Err(RecvTimeoutError::Disconnected));
    let (_, end) = client.thread.join().expect("no panic");
    assert_eq!(end, End::Replaced);
    assert!(!lock(&client.session).is_over());

    // Not if the last time is long ago.
    let pace = Pace {
        replaced_within: Duration::ZERO,
        ..quick()
    };
    let client = Client::start(&stand_in, &[], pace);
    for _ in 0..4 {
        assert_eq!(client.next(), ONLINE);
        assert_eq!(client.lost().0, replaced);
    }
    client.stop();
}

/// Whoever reads a long history has the session meanwhile, and a new token may take its time.
#[test]
fn nothing_waits_for_the_session() {
    let stand_in = renewing(
        |_| Reply::Nothing,
        |_| {
            talk(|talk| {
                talk.hello();
                talk.say(ready());
                // The token runs out in this time.
                thread::sleep(Duration::from_millis(200));
                talk.say(resync(3, 1));
                thread::sleep(Duration::from_millis(200));
                talk.say(resync(4, 1));
                listen(talk);
            })
        },
    );
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    let session = Arc::clone(&client.session);
    let session = lock(&session);
    assert!(matches!(
        client.next(),
        Update::Resync { channel_id: 3, .. }
    ));
    drop(session);
    // Now it asks, and gets no answer.
    assert!(matches!(
        client.next(),
        Update::Resync { channel_id: 4, .. }
    ));
    client.stop();

    // Nor does a stop, also before there is a connection.
    let stand_in = StandIn::new(|_, asked| match &*asked.line {
        "POST /v1/sessions" => answer(200, &tokens(0, 0)),
        _ => Reply::Nothing,
    });
    let client = Client::start(&stand_in, &[], quick());
    let session = Arc::clone(&client.session);
    let start = Instant::now();
    let session = lock(&session);
    client.stop();
    drop(session);
    assert!(start.elapsed() < Duration::from_secs(10));
}

/// A server in trouble is not asked for a token again and again without a pause.
#[test]
fn a_token_that_does_not_come_is_asked_for_with_pauses() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let times = Arc::clone(&asked);
    let stand_in = renewing(
        move |count| {
            times.lock().expect("no panic").push(Instant::now());
            // The second time it says itself how long it needs.
            refuse(503, ErrorCode::INTERNAL, (count == 2).then_some(300))
        },
        |_| {
            talk(|talk| {
                talk.hello();
                talk.say(ready());
                listen(talk);
            })
        },
    );
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    let start = Instant::now();
    while asked.lock().expect("no panic").len() < 4 {
        assert!(start.elapsed() < PATIENCE);
        thread::sleep(Duration::from_millis(5));
    }
    client.stop();
    let asked = asked.lock().expect("no panic");
    let pause = |number: usize| asked[number + 1] - asked[number];
    // Each is measured where it arrives, so the way there may have been longer the time before.
    assert!(pause(0) >= Duration::from_millis(10), "{:?}", pause(0));
    assert!(pause(1) >= Duration::from_millis(250), "{:?}", pause(1));
}

/// The connection broke while a token was asked for, and that failed too. By the time of the next
/// connection, that is old.
#[test]
fn a_failure_counts_once() {
    let (asked, was_asked) = mpsc::channel();
    let was_asked = Arc::new(Mutex::new(was_asked));
    let stand_in = renewing(
        move |count| {
            if count > 1 {
                return answer(200, &tokens(count, QUARTER));
            }
            asked.send(()).expect("someone waits");
            thread::sleep(Duration::from_millis(50));
            refuse(503, ErrorCode::INTERNAL, Some(60_000))
        },
        move |asked| {
            let first = asked.token() == Some("duydas_a_0");
            let was_asked = Arc::clone(&was_asked);
            talk(move |talk| {
                talk.hello();
                talk.say(ready());
                if first {
                    let was_asked = was_asked.lock().expect("no panic");
                    was_asked.recv_timeout(PATIENCE).expect("a renewal");
                } else {
                    listen(talk);
                }
            })
        },
    );
    let pace = Pace {
        first_wait: Duration::from_secs(2),
        longest_wait: Duration::from_secs(2),
        ..quick()
    };
    let client = Client::start(&stand_in, &[], pace);
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.lost().0, Reason::Unreachable);
    assert_eq!(client.next(), ONLINE);
    client.stop();
}

#[test]
fn a_server_does_not_keep_anyone_away_for_ever() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(Frame::Error(v1::Error {
                code: ErrorCode::INTERNAL,
                send_id: None,
                retry_after_ms: Some(u32::MAX),
            }));
            listen(talk);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    let (_, retry_in) = client.lost();
    assert!(
        retry_in < LONGEST_WAIT + Duration::from_secs(1),
        "{retry_in:?}"
    );
    client.stop();
}

/// The server looks at the first ones only, and does not take a greeting of any length.
#[test]
fn a_greeting_has_an_end() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            assert_eq!(talk.hello().positions.len(), POSITIONS);
            talk.say(ready());
            for channel_id in 1201..=1500 {
                talk.say(resync(channel_id, 1));
            }
            // One that is there already, and one too many for anyone.
            talk.say(resync(1500, 2));
            talk.say(resync(1501, 1));
            listen(talk);
        })
    });
    let positions: Vec<_> = (1..=1200).map(|channel| (channel, 1)).collect();
    let client = Client::start(&stand_in, &positions, quick());
    assert_eq!(client.next(), ONLINE);
    for _ in 1201..=1501 {
        assert!(matches!(client.next(), Update::Resync { .. }));
    }
    assert_eq!(client.lost().0, Reason::NotDuydas);
    assert_eq!(client.stop().len(), 1500);
}

#[test]
fn a_server_that_says_nothing_is_left() {
    let silent = || {
        gateway(|_, _| {
            talk(|talk| {
                talk.hello();
                // It takes everything and answers nothing, not even pings.
                talk.sleep();
            })
        })
    };
    let stand_in = silent();
    let pace = Pace {
        ready: Duration::from_millis(50),
        ..quick()
    };
    let client = Client::start(&stand_in, &[], pace);
    assert_eq!(client.lost().0, Reason::NotDuydas);
    client.stop();

    // The beginning of a frame is no sign of life for longer than anything else.
    let cut_short = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.bytes(&[0x82]);
            talk.sleep();
        })
    });
    for stand_in in [silent(), cut_short] {
        let mut pace = quick();
        pace.websocket.ping_after = Duration::from_millis(30);
        pace.websocket.answer_within = Duration::from_millis(30);
        let client = Client::start(&stand_in, &[], pace);
        assert_eq!(client.lost().0, Reason::Unreachable);
        client.stop();
    }
}

/// Every ping is answered, but not for a server that hardly takes the answers.
#[test]
fn a_server_that_only_asks_is_left() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            talk.flood([0x89, 0]);
        })
    });
    let client = Client::start(&stand_in, &[], quick());
    assert_eq!(client.next(), ONLINE);
    assert_eq!(client.lost().0, Reason::Unreachable);
    client.stop();
}

/// However little it takes at a time, and however often.
#[test]
fn only_so_much_waits_for_the_server() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let address = format!("http://localhost:{port}").parse().expect("one");
    let trust = StandIn::new(|_, _| Reply::Nothing).trust();
    let mut wire = Wire::open(&address, &trust, &Interrupt::new()).expect("a connection");
    let server = Server::new(address, trust, Interrupt::new());
    let mut line = Line {
        server: &server,
        websocket: Connection::client(Limits::default(), Instant::now()),
        wire: &mut wire,
        token: Secret::default(),
        out: Vec::new(),
    };
    assert_eq!(line.wait(Some(Instant::now())), Ok(false));
    while line.wire.unsent() <= MOST_UNSENT {
        line.wire.send(&vec![0; 256 * 1024]);
    }
    let left = Err(Reason::Unreachable.into());
    assert_eq!(line.wait(Some(Instant::now())), left);
}

/// One that answers pings is there, however little happens.
#[test]
fn a_quiet_server_is_not_left() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
            listen(talk);
        })
    });
    let mut pace = quick();
    pace.websocket.ping_after = Duration::from_millis(20);
    pace.websocket.answer_within = Duration::from_secs(1);
    let client = Client::start(&stand_in, &[], pace);
    assert_eq!(client.next(), ONLINE);
    let more = client.updates.recv_timeout(Duration::from_millis(1500));
    assert_eq!(more, Err(RecvTimeoutError::Timeout));
    client.stop();
}

#[test]
fn a_stop_ends_only_this() {
    // While it listens, and while nobody answers.
    for answers in [true, false] {
        let stand_in = StandIn::new(move |_, asked| match &*asked.line {
            "GET /v1/gateway" if answers => talk(|talk| {
                talk.hello();
                talk.say(ready());
                listen(talk);
            }),
            "GET /v1/gateway" => Reply::Nothing,
            "DELETE /v1/sessions/current" => answer(204, &Tokens::default()),
            _ => answer(200, &tokens(0, QUARTER)),
        });
        let client = Client::start(&stand_in, &[], quick());
        if answers {
            assert_eq!(client.next(), ONLINE);
        } else {
            while stand_in.lines().len() < 2 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let session = Arc::clone(&client.session);
        client.interrupt.stop();
        let (_, end) = client.thread.join().expect("no panic");
        assert_eq!(end, End::Stopped);
        // It did not lose the connection, so it does not say so.
        assert_eq!(client.updates.try_recv(), Err(TryRecvError::Disconnected));
        lock(&session).sign_out().expect("the session goes on");
    }
}

/// Also if it lets the client in and leaves it at once.
#[test]
fn a_server_that_is_away_is_waited_for_longer_each_time() {
    for lets_in in [false, true] {
        let stand_in = gateway(move |_, _| {
            if !lets_in {
                return Reply::Cut(Vec::new());
            }
            talk(|talk| {
                talk.hello();
                talk.say(ready());
            })
        });
        let pace = Pace {
            first_wait: Duration::from_millis(8),
            longest_wait: Duration::from_millis(64),
            ..quick()
        };
        let client = Client::start(&stand_in, &[], pace);
        for failures in 0..6 {
            if lets_in {
                assert_eq!(client.next(), ONLINE);
            }
            let longest = Duration::from_millis(8 << failures.min(3));
            let (reason, retry_in) = client.lost();
            assert_eq!(reason, Reason::Unreachable);
            assert!((longest / 4..=longest).contains(&retry_in), "{retry_in:?}");
        }
        client.stop();
    }
}

#[test]
fn after_a_good_connection_the_waits_begin_anew() {
    let stand_in = gateway(|_, _| {
        talk(|talk| {
            talk.hello();
            talk.say(ready());
        })
    });
    let pace = Pace {
        first_wait: Duration::from_millis(2),
        longest_wait: PATIENCE,
        good_after: Duration::ZERO,
        ..quick()
    };
    let client = Client::start(&stand_in, &[], pace);
    for _ in 0..12 {
        assert_eq!(client.next(), ONLINE);
        let (_, retry_in) = client.lost();
        assert!(retry_in <= Duration::from_millis(2), "{retry_in:?}");
    }
    client.stop();
}

#[test]
fn the_waits_have_their_limits() {
    let pace = Pace::default();
    let seconds = |failures, chance| pace.wait(failures, chance).as_secs_f64();
    for (failures, longest) in [(0, 2.0), (1, 4.0), (4, 32.0), (5, 60.0), (u32::MAX, 60.0)] {
        assert!((seconds(failures, u32::MAX) - longest).abs() < 1e-6);
        assert!((seconds(failures, 0) - longest / 4.0).abs() < 1e-6);
    }
}

#[test]
fn why_there_is_no_connection_is_told_apart() {
    let port = nobody().port();
    let address: crate::address::Address = format!("http://127.0.0.1:{port}").parse().expect("one");
    let stand_in = StandIn::with(true, |_, _| answer(200, &tokens(0, QUARTER)));
    let reason = |server: crate::server::Server| {
        let token = Secret::new("duydas_a_0".to_owned());
        match Over::from(server.gateway(&token).expect_err("no gateway")) {
            Over::Lost(reason, _) => reason,
            end => panic!("{end:?}"),
        }
    };
    let away = crate::server::Server::new(address, stand_in.trust(), Interrupt::new());
    assert_eq!(reason(away), Reason::Unreachable);
    // Someone else's certificate.
    let other = StandIn::with(true, |_, _| Reply::Nothing);
    let wrong = crate::server::Server::new(stand_in.address(), other.trust(), Interrupt::new());
    assert_eq!(reason(wrong), Reason::Untrusted);
    assert_eq!(reason(stand_in.server()), Reason::NotDuydas);
}
