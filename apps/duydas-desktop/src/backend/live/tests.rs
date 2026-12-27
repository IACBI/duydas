use std::cell::RefCell;
use std::path::PathBuf;

use duydas_client::secret::Secret;
use duydas_client::server::Server;
use duydas_client::session::{Vault, VaultError};
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;

use super::*;
use crate::chat::{CODE, Chat};

const PASSWORD: &str = "correct horse battery";

const PATIENCE: Duration = Duration::from_secs(30);

/// Keeps the session from one start to the next.
#[derive(Default, Clone)]
struct Kept(Arc<Mutex<Option<Vec<u8>>>>);

impl Vault for Kept {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(self.0.lock().expect("no panic").clone())
    }

    fn save(&mut self, content: &[u8]) -> Result<(), VaultError> {
        *self.0.lock().expect("no panic") = Some(content.to_vec());
        Ok(())
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        *self.0.lock().expect("no panic") = None;
        Ok(())
    }
}

/// The live part, whose news the test hands on one by one.
struct Hands {
    live: Live,
    news: Receiver<Work>,
    told: RefCell<Vec<Event>>,
}

impl Hands {
    fn sign_in(chat: &Chat) -> Self {
        Self::start(signed_in(chat, Kept::default()), None)
    }

    fn start(session: Session, base: Option<&Path>) -> Self {
        let (work, news) = channel();
        let told = RefCell::new(Vec::new());
        let tell = |event| told.borrow_mut().push(event);
        let live = Live::start(1, session, base, &work, &tell).expect("threads");
        Self { live, news, told }
    }

    /// Hands on what comes, and tells what the interface hears of it, until that came.
    fn until(&mut self, is_it: impl Fn(&News) -> bool) -> Vec<Event> {
        loop {
            let news = self.next();
            let is_last = is_it(&news);
            let events = self.hear(news);
            if is_last {
                return events;
            }
        }
    }

    fn next(&self) -> News {
        match self.news.recv_timeout(PATIENCE) {
            Ok(Work::News(1, news)) => news,
            Ok(_) => panic!("only news come here"),
            Err(error) => panic!("{error}"),
        }
    }

    fn hear(&mut self, news: News) -> Vec<Event> {
        self.act(|live, tell| assert_eq!(live.hear(news, &tell), None))
    }

    fn act(&mut self, act: impl FnOnce(&mut Live, &dyn Fn(Event))) -> Vec<Event> {
        let told = &self.told;
        act(&mut self.live, &|event| told.borrow_mut().push(event));
        self.told.take()
    }

    /// Hands on what comes until the interface knows of these channels, and no others.
    fn until_in(&mut self, names: &[&str]) {
        let is_told = |event: &Event| match event {
            Event::Channels(told) => told
                .iter()
                .map(|channel| &*channel.name)
                .eq(names.iter().copied()),
            _ => false,
        };
        loop {
            let news = self.next();
            if self.hear(news).iter().any(is_told) {
                return;
            }
        }
    }

    /// Nothing is asked for any more, but perhaps what the user may do.
    fn has_no_question(&self) -> bool {
        self.live.asked.iter().all(|asked| asked.ask == Ask::Me)
    }

    /// Online, with the channel shown and its messages there.
    fn until_shown(&mut self, channel_id: u64) {
        self.until(|news| matches!(news, News::Channels(Ok(_))));
        self.act(|live, tell| live.show(Some(channel_id), &tell));
        self.until(|news| matches!(news, News::Older { page: Ok(_), .. }));
    }
}

fn draft(channel_id: u64, content: &str) -> Draft {
    let content = content.to_owned();
    Draft {
        channel_id,
        content,
        reply_to: 0,
        logs: 0,
    }
}

/// The channels, as the interface was told last.
fn channels(events: &[Event]) -> Vec<&str> {
    let last = events.iter().rev().find_map(|event| match event {
        Event::Channels(channels) => Some(channels),
        _ => None,
    });
    let last = last.expect("told of the channels");
    last.iter().map(|channel| &*channel.name).collect()
}

fn signed_in(chat: &Chat, vault: Kept) -> Session {
    let address = chat.address.parse().expect("an address");
    let server = Server::new(
        address,
        crate::backend::trust().expect("trust"),
        Interrupt::new(),
    );
    let password = Secret::new(PASSWORD.to_owned());
    Session::sign_in(server, Box::new(vault), "ada", &password, None, "test").expect("signed in")
}

/// What is not there yet, as the interface was told last.
fn pending(events: &[Event]) -> Option<Vec<(String, State)>> {
    let last = events.iter().rev().find_map(|event| match event {
        Event::Pending(pending) => Some(pending),
        Event::Message { pending, .. } => pending.as_ref(),
        _ => None,
    })?;
    let last = last.iter().map(|p| (p.content.clone(), p.state));
    Some(last.collect())
}

#[test]
fn a_message_stays_until_it_comes_back_in_its_place() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.answer_first();
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let events = hands.act(|live, tell| live.send(draft(3, "selam"), &tell));
    let waits = vec![("selam".to_owned(), State::Waiting)];
    assert_eq!(pending(&events), Some(waits));
    let events = hands.until(|news| matches!(news, News::Update(Update::Sent { .. })));
    let written = vec![("selam".to_owned(), State::Written(3))];
    assert_eq!(pending(&events), Some(written));
    let events = hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    let [
        Event::Message {
            message, pending, ..
        },
    ] = &*events
    else {
        panic!("{events:?}");
    };
    assert_eq!((&*message.content, pending), ("selam", &Some(Vec::new())));
}

#[test]
fn a_message_stays_if_the_server_is_faster_than_the_app() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.answer_first();
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let send_id = hands.live.outbox.add(3, "selam".to_owned()).expect("taken");
    let until = Instant::now() + PATIENCE;
    while !hands.live.outbox.messages().is_empty() {
        assert!(Instant::now() < until, "never written");
        std::thread::sleep(Duration::from_millis(1));
    }
    // It is written, and the app has not heard of it.
    let events = hands.act(|live, tell| live.taken(send_id, draft(3, "selam"), &tell));
    let waits = vec![("selam".to_owned(), State::Waiting)];
    assert_eq!(pending(&events), Some(waits));
    // Whatever else comes before the news, it stays.
    let events = hands.act(|live, tell| live.tell_pending(None, &tell));
    assert_eq!(pending(&events), None);
    hands.act(|live, tell| live.discard(&send_id, &tell));
    assert_eq!(hands.live.pending.len(), 1);
    let events = hands.until(|news| matches!(news, News::Update(Update::Sent { .. })));
    let written = vec![("selam".to_owned(), State::Written(3))];
    assert_eq!(pending(&events), Some(written));
    let events = hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    assert_eq!(pending(&events), Some(Vec::new()));
}

#[test]
fn what_is_known_of_a_written_message_is_brought_up_to_date() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let answer = Draft {
        reply_to: 1,
        ..draft(3, "selam")
    };
    // The outbox does not have it any more: the server was faster.
    let events = hands.act(|live, tell| live.taken([7; 16], answer, &tell));
    assert!(matches!(&*events, [Event::Pending(all)] if all[0].reply_to == 1));
    // It was refused before, and the user had it sent again.
    hands.live.pending[0].state = State::Refused(Refusal::Other);
    let events = hands.act(|live, tell| live.retry(&[7; 16], &tell));
    let waits = vec![("selam".to_owned(), State::Waiting)];
    assert_eq!(pending(&events), Some(waits));
    // The number is that of another message in other logs.
    let new_log = Update::NewLog { log_id: [9; 16] };
    let events = hands.hear(News::Update(new_log));
    let told = events.iter().find_map(|event| match event {
        Event::Pending(all) => Some(all),
        _ => None,
    });
    assert_eq!(told.expect("told")[0].reply_to, 0);
}

#[test]
fn what_failed_is_asked_for_again_and_less_often_each_time() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until(|news| matches!(news, News::Channels(Ok(_))));
    assert_eq!(hands.live.again_at(), None);
    chat.fail(2);
    hands.act(|live, tell| live.show(Some(3), &tell));
    for pause in [AGAIN, 2 * AGAIN] {
        assert_eq!(hands.live.pause, pause);
        hands.until(|news| matches!(news, News::Older { page: Err(_), .. }));
        let at = hands.live.again_at().expect("again");
        assert!(at <= Instant::now() + pause);
        // It is not asked for twice.
        hands.live.older();
        assert_eq!(hands.live.asked.len(), 1);
        hands.live.ask_again();
        assert_eq!(hands.live.again_at(), None);
    }
    let events = hands.until(|news| matches!(news, News::Older { .. }));
    assert!(matches!(&*events, [Event::Older { messages, .. }] if messages.len() == 2));
    assert_eq!(hands.live.pause, AGAIN);
    assert!(hands.has_no_question());
}

#[test]
fn a_new_connection_brings_the_names_and_what_failed() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until(|news| matches!(news, News::Channels(Ok(_))));
    chat.fail(1);
    hands.act(|live, tell| live.show(Some(3), &tell));
    hands.until(|news| matches!(news, News::Older { page: Err(_), .. }));
    chat.rename(3, "sohbet");
    chat.cut();
    hands.until(|news| matches!(news, News::Update(Update::Online { .. })));
    assert_eq!(hands.live.again_at(), None);
    let mut events = hands.until(|news| matches!(news, News::Channels(_)));
    events.extend(hands.until(|news| matches!(news, News::Older { .. })));
    let name = events.iter().find_map(|event| match event {
        Event::Channels(channels) => channels.first().map(|channel| &*channel.name),
        _ => None,
    });
    assert_eq!(name, Some("sohbet"));
    assert!(matches!(events.last(), Some(Event::Older { messages, .. }) if messages.len() == 2));
}

#[test]
fn a_channel_that_is_gone_is_not_shown_any_more() {
    let chat = Chat::new(&[(3, "genel", 60), (9, "oyun", 1)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    chat.close(3);
    let events = hands.until(|news| matches!(news, News::Update(Update::Gone { .. })));
    assert!(matches!(&*events, [Event::Channels(channels)] if channels.len() == 1));
    hands.live.older();
    assert_eq!(hands.live.shown, None);
    assert!(hands.has_no_question());
}

#[test]
fn what_was_not_sent_is_there_at_the_next_start() {
    let name = format!("duydas-unsent-{}", std::process::id());
    let folder: PathBuf = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).expect("a folder");
    let chat = Chat::new(&[(3, "genel", 2)]);
    let kept = Kept::default();
    let mut hands = Hands::start(signed_in(&chat, kept.clone()), Some(&folder));
    hands.until_shown(3);
    chat.shut(true);
    hands.until(|news| matches!(news, News::Update(Update::Offline { .. })));
    for text in ["bir", "iki"] {
        hands.act(|live, tell| live.send(draft(3, text), &tell));
    }
    let expected: &[&[&str]] = &[&["bir", "iki"], &["iki"], &[]];
    for expected in expected {
        // As if the app had ended just now.
        hands.live.stop();
        drop(hands);
        let trust = crate::backend::trust().expect("trust");
        let session = Session::resume(Box::new(kept.clone()), trust, Interrupt::new());
        let session = session.expect("it opens").expect("there");
        hands = Hands::start(session, Some(&folder));
        let events = hands.told.take();
        let there = pending(&events).unwrap_or_default();
        let there: Vec<_> = there.iter().map(|(text, _)| &**text).collect();
        assert_eq!(there, *expected);
        // Without a connection, what was read is there too.
        let events = hands.act(|live, tell| live.show(Some(3), &tell));
        assert!(matches!(&*events, [Event::Shown { messages, .. }] if messages.len() == 2));
        if let Some(first) = hands.live.pending.first().map(|p| p.send_id) {
            hands.act(|live, tell| live.discard(&first, &tell));
        }
    }
    assert_eq!(hands.live.sign_out(), None);
    std::fs::remove_dir_all(&folder).expect("removed");
}

#[test]
fn nothing_goes_on_after_the_end() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    hands.live.stop();
    hands.until(|news| matches!(news, News::Ended(End::Stopped)));
}

/// As after the first sign-in, when the server only says where each channel begins.
#[test]
fn a_channel_with_a_new_message_or_two_gets_its_older_ones_too() {
    let chat = Chat::new(&[(3, "genel", 2), (9, "oyun", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    chat.write(9, "bora", "yeni");
    hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    let events = hands.act(|live, tell| live.show(Some(9), &tell));
    assert!(matches!(&*events, [Event::Shown { messages, .. }] if messages.len() == 1));
    let events = hands.until(|news| matches!(news, News::Older { .. }));
    let [
        Event::Older {
            messages, older, ..
        },
    ] = &*events
    else {
        panic!("{events:?}");
    };
    assert_eq!((messages.len(), *older), (50, Some(messages[0].sequence)));
}

/// So a reply there answers an older message, and not one that is deleted.
#[test]
fn a_channel_that_nobody_knows_yet_may_have_older_messages() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    let events = hands.act(|live, tell| live.show(Some(3), &tell));
    let older = events.iter().find_map(|event| match event {
        Event::Shown { older, .. } => Some(*older),
        _ => None,
    });
    assert_eq!(older, Some(Some(u64::MAX)), "{events:?}");
}

#[test]
fn what_changed_while_the_channels_were_asked_for_is_not_missed() {
    let chat = Chat::new(&[(3, "genel", 2), (9, "oyun", 1)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    chat.slow_down(Duration::from_millis(1500));
    let asked = || {
        let is_it = |line: &String| line.ends_with("/v1/channels");
        chat.asked().iter().filter(|line| is_it(line)).count()
    };
    let before = asked();
    chat.open(12, "yeni");
    // The first answer is on its way, and knows nothing of what comes now.
    hands.until(|news| matches!(news, News::Update(Update::Resync { .. })));
    while asked() == before {
        std::thread::sleep(Duration::from_millis(5));
    }
    chat.open(13, "daha yeni");
    chat.close(9);
    let events = hands.until(|news| matches!(news, News::Channels(_)));
    assert_eq!(channels(&events), ["genel", "yeni"]);
    let events = hands.until(|news| matches!(news, News::Channels(_)));
    assert_eq!(channels(&events), ["genel", "yeni", "daha yeni"]);
    assert!(hands.has_no_question());
    assert_eq!(asked(), before + 2);
}

/// The interface waits for an answer, and has to hear that it can ask again.
#[test]
fn older_messages_that_do_not_fit_any_more_leave_what_is_there() {
    let chat = Chat::new(&[(3, "genel", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    // The channel began anew since this was asked for.
    let events = hands.hear(News::Older {
        channel_id: 3,
        before: 40,
        page: Ok(Messages::default()),
    });
    let [
        Event::Shown {
            channel_id: 3,
            messages,
            older: Some(_),
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(messages.len(), 50);
}

/// So many reactions to messages that are not here came that the app does not remember them all. It
/// asks once more, and the user stays where they are.
#[test]
fn older_messages_that_may_be_too_old_are_asked_for_again() {
    let chat = Chat::new(&[(3, "genel", 1100)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    for number in 1..=1001 {
        hands.hear(News::Update(Update::Reacted {
            channel_id: 3,
            sequence: 1100 + number,
            message: number,
            emoji: "👍".to_owned(),
            count: 1,
            mine: None,
        }));
    }
    hands.live.older();
    let is_it = |news: &News| matches!(news, News::Older { page: Ok(_), .. });
    let events = hands.until(is_it);
    assert!(events.is_empty(), "{events:?}");
    let events = hands.until(is_it);
    let [Event::Older { messages, .. }] = &*events else {
        panic!("{events:?}");
    };
    assert_eq!((messages.len(), messages[0].sequence), (50, 1001));
    assert!(hands.has_no_question());
}

/// What the interface hears of a message that it wanted to have looked up.
fn looked_up(events: &[Event]) -> Option<(u64, Option<&str>)> {
    events.iter().find_map(|event| match event {
        Event::LookedUp {
            channel_id: 3,
            sequence,
            message,
        } => Some((*sequence, message.as_ref().map(|m| &*m.content))),
        _ => None,
    })
}

#[test]
fn an_older_message_is_looked_up_by_its_number() {
    let chat = Chat::new(&[(3, "genel", 80), (9, "oyun", 1)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    chat.delete(3, 8);
    hands.until(|news| matches!(news, News::Update(Update::Deleted { .. })));
    let is_it = |news: &News| matches!(news, News::LookedUp { .. });
    let content = chat.content(3, 7);
    // Before the one that is gone there is another one, which is not it.
    for (sequence, there) in [(7, Some(&*content)), (8, None), (0, None), (u64::MAX, None)] {
        hands.live.look_up(sequence);
        let events = hands.until(is_it);
        assert_eq!(looked_up(&events), Some((sequence, there)));
        assert!(hands.has_no_question());
    }

    // It is asked for again if it did not work, as long as the user looks at the channel.
    chat.fail(1);
    hands.live.look_up(7);
    hands.live.look_up(7);
    assert_eq!(looked_up(&hands.until(is_it)), None);
    assert!(hands.live.again_at().is_some());
    hands.live.ask_again();
    assert_eq!(looked_up(&hands.until(is_it)), Some((7, Some(&*content))));
    chat.fail(1);
    hands.live.look_up(7);
    hands.until(is_it);
    hands.act(|live, tell| live.show(Some(9), &tell));
    assert!(!hands.live.asked.iter().any(|asked| asked.has_failed));
    // An answer for a channel that the user has left is not told.
    chat.slow_down(Duration::from_millis(200));
    hands.act(|live, tell| live.show(Some(3), &tell));
    hands.live.look_up(7);
    hands.act(|live, tell| live.show(Some(9), &tell));
    assert_eq!(looked_up(&hands.until(is_it)), None);
    assert!(hands.has_no_question());
}

/// The server had read it before.
#[test]
fn what_was_deleted_while_it_was_looked_up_does_not_come() {
    let chat = Chat::new(&[(3, "genel", 80), (9, "oyun", 1)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let since = hands.live.changes;
    let look_up = |hands: &mut Hands| {
        let ask = Ask::LookUp {
            channel_id: 3,
            sequence: 7,
            since: hands.live.changes,
        };
        hands.live.asked.push(Asked {
            ask,
            has_failed: false,
        });
    };
    let old = || News::LookedUp {
        channel_id: 3,
        sequence: 7,
        since,
        page: Ok(Messages {
            messages: vec![HistoryMessage {
                sequence: 7,
                content: "eski".to_owned(),
                ..HistoryMessage::default()
            }],
            more: true,
        }),
    };
    let is_asked = |hands: &Hands| {
        let is_look_up = |asked: &Asked| matches!(asked.ask, Ask::LookUp { .. });
        hands.live.asked.iter().any(is_look_up)
    };
    look_up(&mut hands);
    hands.act(|live, tell| live.show(Some(9), &tell));
    chat.delete(3, 7);
    hands.until(|news| matches!(news, News::Update(Update::Deleted { .. })));
    assert!(!is_asked(&hands));
    hands.act(|live, tell| live.show(Some(3), &tell));
    // The user wants it once more, and the first answer comes only now.
    look_up(&mut hands);
    assert_eq!(looked_up(&hands.hear(old())), None);
    assert!(is_asked(&hands));
    // The deletion of another one changes nothing about it.
    chat.delete(3, 8);
    hands.until(|news| matches!(news, News::Update(Update::Deleted { .. })));
    assert!(is_asked(&hands));

    let log_id = [9; 16];
    hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    assert!(!is_asked(&hands));

    // What the user asks for says as of when.
    assert_ne!(hands.live.changes, 0);
    hands.live.look_up(7);
    let ask = Ask::LookUp {
        channel_id: 3,
        sequence: 7,
        since: hands.live.changes,
    };
    assert!(hands.live.asked.iter().any(|asked| asked.ask == ask));
}

/// The interface hears of other logs only after the user has answered something.
#[test]
fn a_reply_from_before_other_logs_answers_nothing() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let before = hands.live.logs;
    let log_id = [9; 16];
    hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    let reply = |content: &str, logs| Draft {
        reply_to: 2,
        logs,
        ..draft(3, content)
    };
    for (logs, expected) in [(before, 0), (before + 1, 2)] {
        let long = "x".repeat(70_000);
        let events = hands.act(|live, tell| live.send(reply(&long, logs), &tell));
        let [Event::NotTaken(back, Refusal::TooLong)] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(back.reply_to, expected);
    }
    let events = hands.act(|live, tell| live.send(reply("evet", before), &tell));
    let answers = events.iter().find_map(|event| match event {
        Event::Pending(pending) => pending.last().map(|message| message.reply_to),
        _ => None,
    });
    assert_eq!(answers, Some(0));
}

#[test]
fn a_reply_says_what_it_answers_all_the_way() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let reply = Draft {
        reply_to: 2,
        logs: hands.live.logs,
        ..draft(3, "evet")
    };
    let events = hands.act(|live, tell| live.send(reply, &tell));
    let waits = events.iter().any(|event| match event {
        Event::Pending(pending) => pending.iter().any(|message| message.reply_to == 2),
        _ => false,
    });
    assert!(waits, "{events:?}");
    let is_message = |news: &News| matches!(news, News::Update(Update::Message { .. }));
    chat.reply(3, "bora", "hayır", 1);
    let mut events = hands.until(is_message);
    events.extend(hands.until(is_message));
    let came = events.iter().filter_map(|event| match event {
        Event::Message { message, .. } => Some((&*message.content, message.reply_to)),
        _ => None,
    });
    let mut came: Vec<_> = came.collect();
    came.sort_unstable();
    assert_eq!(came, [("evet", 2), ("hayır", 1)]);
}

/// The server has as many messages as before, so only the name of the logs tells that they are
/// others.
#[test]
fn a_server_whose_backup_was_restored_is_read_anew() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    chat.restore(3, &["başka 1", "başka 2"]);
    let mut events = hands.until(|news| matches!(news, News::Update(Update::NewLog { .. })));
    // What the user was about to answer is forgotten when no old message is there any more.
    assert!(matches!(events[..], [.., Event::NewLogs]), "{events:?}");
    let empty = events
        .iter()
        .any(|event| matches!(event, Event::Shown { messages, .. } if messages.is_empty()));
    assert!(empty, "{events:?}");
    events = hands.until(|news| matches!(news, News::Older { page: Ok(_), .. }));
    let older = events.iter().find_map(|event| match event {
        Event::Older { messages, .. } => Some(messages),
        _ => None,
    });
    let contents: Vec<_> = older
        .expect("they came")
        .iter()
        .map(|m| &m.content)
        .collect();
    assert_eq!(contents, ["başka 1", "başka 2"]);
}

/// Nobody knows any more whether the server has it.
#[test]
fn what_was_written_into_other_logs_is_not_shown_as_written() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.answer_first();
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    hands.act(|live, tell| live.send(draft(3, "selam"), &tell));
    let events = hands.until(|news| matches!(news, News::Update(Update::Sent { .. })));
    let written = vec![("selam".to_owned(), State::Written(3))];
    assert_eq!(pending(&events), Some(written));
    let log_id = [9; 16];
    let events = hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    assert_eq!(pending(&events), Some(Vec::new()));
}

/// The server should hear first of all that the session is over.
#[test]
fn nothing_is_asked_for_after_signing_out() {
    let chat = Chat::new(&[(3, "genel", 200), (9, "oyun", 200)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    // Signing out does not wait for it.
    chat.slow_down(PATIENCE);
    hands.live.ask(Ask::Channels);
    for before in 1..20 {
        hands.live.ask(Ask::Older {
            channel_id: 9,
            before,
        });
    }
    hands.live.manage(Manage::CreateChannel("yeni".to_owned()));
    assert_eq!(hands.live.sign_out(), None);
    let is_told = |line: &String| line.starts_with("DELETE");
    let until = Instant::now() + PATIENCE;
    while !chat.asked().iter().any(is_told) {
        assert!(Instant::now() < until, "{:?}", chat.asked());
        std::thread::sleep(Duration::from_millis(5));
    }
    let asked = chat.asked();
    let pages = asked.iter().filter(|line| line.contains("/9/messages"));
    assert_eq!(pages.count(), 0, "{asked:?}");
    let made = asked
        .iter()
        .any(|line| line.starts_with("POST") && line.contains("/v1/channels"));
    assert!(!made, "{asked:?}");
}

#[test]
fn nothing_that_was_written_is_in_the_debug_output() {
    let draft = draft(3, "gizli");
    let pending = Pending {
        send_id: SendId::default(),
        channel_id: 3,
        content: "gizli".to_owned(),
        state: State::Waiting,
        reply_to: 0,
    };
    let all = format!("{:?} {pending:?}", Event::NotTaken(draft, Refusal::Other));
    assert!(!all.contains("gizli"), "{all}");
}

const MANAGE_CHANNELS: u64 = 1 << 5;
const CREATE_INVITES: u64 = 1 << 9;

impl Hands {
    /// Asks for that, and hands on what comes until its answer is there.
    fn manage(&mut self, what: &Manage) -> Result<Managed, Unmanaged> {
        self.live.manage(what.clone());
        let events = self.until(|news| matches!(news, News::Managed(..)));
        match events.into_iter().last() {
            Some(Event::Managed(asked, answer)) => {
                // The secrets are not needed any more.
                assert_eq!(asked, what.clone().without_secrets());
                answer
            }
            other => panic!("{other:?}"),
        }
    }

    /// What the user may do, once the server said so.
    fn permissions(&mut self) -> u64 {
        let events = self.until(|news| matches!(news, News::Me(Ok(_))));
        match events.last() {
            Some(Event::Me(me)) => me.permissions,
            other => panic!("{other:?}"),
        }
    }
}

fn add(channel_id: u64, name: &str) -> Manage {
    let name = name.to_owned();
    Manage::AddMember { channel_id, name }
}

#[test]
fn the_server_does_what_the_user_asks_for() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.permit(MANAGE_CHANNELS | CREATE_INVITES);
    let mut hands = Hands::sign_in(&chat);
    assert_eq!(hands.permissions(), MANAGE_CHANNELS | CREATE_INVITES);

    let made = hands.manage(&Manage::CreateChannel("yeni".to_owned()));
    assert_eq!(made, Ok(Managed::Channel(4)));
    hands.until_in(&["genel", "yeni"]);
    assert_eq!(hands.manage(&add(4, "cem")), Ok(Managed::Done));
    assert_eq!(chat.members(4), [4]);
    assert_eq!(hands.manage(&add(4, "zeki")), Err(Unmanaged::NoSuchUser));
    let Ok(Managed::Members(members)) = hands.manage(&Manage::Members(4)) else {
        panic!("no list");
    };
    let names: Vec<_> = members.iter().map(|member| &*member.name).collect();
    assert_eq!(names, ["ada", "cem"]);
    let remove = Manage::RemoveMember {
        channel_id: 4,
        user_id: 4,
        name: "cem".to_owned(),
    };
    assert_eq!(hands.manage(&remove), Ok(Managed::Done));
    assert_eq!(chat.members(4), []);

    let invite = Manage::CreateInvite {
        accounts: 5,
        days: 30,
        channels: vec![3, 4],
    };
    let code = Secret::new("duydas_i_1".to_owned());
    assert_eq!(hands.manage(&invite), Ok(Managed::Invite(code)));
    let Ok(Managed::Invites(invites)) = hands.manage(&Manage::Invites) else {
        panic!("no list");
    };
    assert_eq!(invites, chat.invites());
    assert_eq!(
        (invites[0].accounts_left, invites[0].channels.len()),
        (5, 2)
    );
    assert_eq!(hands.manage(&Manage::RemoveInvite(1)), Ok(Managed::Done));
    assert_eq!(chat.invites(), []);

    let leave = Manage::Leave {
        channel_id: 4,
        user_id: 1,
    };
    assert_eq!(hands.manage(&leave), Ok(Managed::Done));
    hands.until_in(&["genel"]);
}

/// The app offers what the user may do as far as it knows, so it has to look again.
#[test]
fn whoever_may_not_do_it_any_more_is_told_what_they_may() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.permit(MANAGE_CHANNELS);
    let mut hands = Hands::sign_in(&chat);
    assert_eq!(hands.permissions(), MANAGE_CHANNELS);
    chat.permit(0);
    assert_eq!(hands.manage(&add(3, "cem")), Err(Unmanaged::NotAllowed));
    assert_eq!(hands.permissions(), 0);
    // A new connection tells it too.
    chat.permit(CREATE_INVITES);
    chat.cut();
    assert_eq!(hands.permissions(), CREATE_INVITES);
}

/// It may have been done, and would be there twice if it were asked for again.
#[test]
fn what_got_no_answer_is_not_asked_for_again() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.permit(MANAGE_CHANNELS | CREATE_INVITES);
    let mut hands = Hands::sign_in(&chat);
    hands.permissions();
    chat.mute();
    let create = Manage::CreateChannel("yeni".to_owned());
    assert_eq!(hands.manage(&create), Err(Unmanaged::MayBeDone));
    // The channels are asked for, which shows what became of it.
    hands.until_in(&["genel", "yeni"]);
    chat.mute();
    let invite = Manage::CreateInvite {
        accounts: 1,
        days: 1,
        channels: Vec::new(),
    };
    assert_eq!(hands.manage(&invite), Err(Unmanaged::MayBeDone));
    assert_eq!(chat.invites().len(), 1);
    let is_create = |line: &&String| *line == "POST /v1/channels";
    assert_eq!(chat.asked().iter().filter(is_create).count(), 1);
}

/// Servers of before there were roles do not know the request, and will not learn it.
#[test]
fn an_older_server_is_not_asked_again_who_the_user_is() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.forget_roles();
    let mut hands = Hands::sign_in(&chat);
    let events = hands.until(|news| matches!(news, News::Me(_)));
    assert!(!events.iter().any(|event| matches!(event, Event::Me(_))));
    assert_eq!(hands.live.again_at(), None);
    assert!(!hands.live.asked.iter().any(|asked| asked.ask == Ask::Me));
    // One that only failed is asked again.
    hands.live.ask(Ask::Me);
    hands.hear(News::Me(Err(Error::NoAnswer)));
    assert!(hands.live.again_at().is_some());
}

/// The user has just been told to look whether it is on.
#[test]
fn what_failed_before_does_not_wait_once_the_server_answers() {
    let secret = |text: &str| Secret::new(text.to_owned());
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until(|news| matches!(news, News::Me(Ok(_))));
    for answer in [Ok(Managed::Done), Err(Error::NoAnswer)] {
        hands.live.ask(Ask::Me);
        // Something in between, such as the page of a hotel, and not a server that is too old.
        hands.hear(News::Me(Err(Error::NotDuydas(200))));
        assert!(hands.live.again_at().is_some());
        let confirm = Manage::ConfirmAuthenticator(secret("123456"));
        hands.hear(News::Managed(confirm, answer));
        assert_eq!(hands.live.again_at(), None);
        assert!(hands.live.asked.iter().all(|asked| !asked.has_failed));
        hands.until(|news| matches!(news, News::Me(Ok(_))));
    }
}

/// Whoever opens a page again and again must not hold up everything else.
#[test]
fn a_list_is_asked_for_once_at_a_time() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.permissions();
    chat.permit(Permissions::ADMINISTRATOR.bits());
    chat.role(2, "kapı", 0, &[]);
    let is_list = |line: &&String| {
        let lists = [
            "/members",
            "/invites",
            "/roles",
            "/bans",
            "/record?limit=50",
        ];
        lists.iter().any(|list| line.ends_with(list))
    };
    for round in 1..=2 {
        for _ in 0..5 {
            hands.live.manage(Manage::Members(3));
            hands.live.manage(Manage::Invites);
            hands.live.manage(Manage::Roles);
            hands.live.manage(Manage::RoleMembers(2));
            hands.live.manage(Manage::Bans);
            hands.live.manage(Manage::Record(None));
        }
        // It is asked last, so all before it are over then.
        let last = Manage::RemoveInvite(77);
        hands.live.manage(last.clone());
        hands.until(|news| matches!(news, News::Managed(what, _) if *what == last));
        assert_eq!(chat.asked().iter().filter(is_list).count(), 6 * round);
    }
}

#[test]
fn nothing_is_said_not_to_be_done_that_may_have_been() {
    let refused = |code| Error::Refused {
        code,
        retry_after: None,
    };
    for (error, why) in [
        (refused(ErrorCode::NOT_ALLOWED), Unmanaged::NotAllowed),
        (refused(ErrorCode::NO_SUCH_USER), Unmanaged::NoSuchUser),
        (refused(ErrorCode::TOO_MANY), Unmanaged::TooMany),
        (refused(ErrorCode::RATE_LIMITED), Unmanaged::TooFast),
        (refused(ErrorCode::CODE_WRONG), Unmanaged::CodeWrong),
        (refused(ErrorCode::CODES_PAUSED), Unmanaged::CodesPaused),
        (
            refused(ErrorCode::HAS_AUTHENTICATOR),
            Unmanaged::HasAuthenticator,
        ),
        (refused(ErrorCode::INVALID), Unmanaged::Failed),
        (refused(ErrorCode::INTERNAL), Unmanaged::MayBeDone),
        (Error::NoAnswer, Unmanaged::MayBeDone),
        // An answer that cannot be read, from the server or something before it.
        (Error::NotDuydas(0), Unmanaged::MayBeDone),
        (Error::NotDuydas(200), Unmanaged::MayBeDone),
        (Error::NotDuydas(502), Unmanaged::MayBeDone),
        (Error::NotDuydas(302), Unmanaged::Failed),
        (Error::NotDuydas(404), Unmanaged::Failed),
    ] {
        assert_eq!(Unmanaged::from(&error), why, "{error:?}");
    }
}

#[test]
fn any_answer_can_say_that_the_session_is_over() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    for news in [
        News::Ended(End::SignedOut),
        News::Channels(Err(Error::SignedOut)),
        News::Me(Err(Error::SignedOut)),
        News::Managed(Manage::Invites, Err(Error::SignedOut)),
        News::Older {
            channel_id: 3,
            before: 1,
            page: Err(Error::SignedOut),
        },
        News::LookedUp {
            channel_id: 3,
            sequence: 1,
            since: 0,
            page: Err(Error::SignedOut),
        },
    ] {
        let what = format!("{news:?}");
        let end = hands.live.hear(news, &|event| panic!("{event:?}"));
        assert_eq!(end, Some(Problem::SessionOver), "{what}");
    }
}

/// The live connection may be gone, and would not tell of it.
#[test]
fn after_a_change_the_channels_are_asked_for() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let create = || Manage::CreateChannel("yeni".to_owned());
    let not_allowed = Error::Refused {
        code: ErrorCode::NOT_ALLOWED,
        retry_after: None,
    };
    for (what, answer, asks) in [
        (create(), Ok(Managed::Channel(12)), true),
        (create(), Err(Error::NoAnswer), true),
        (create(), Err(not_allowed), true),
        (create(), Err(Error::NotDuydas(404)), false),
        (Manage::Invites, Ok(Managed::Invites(Vec::new())), false),
    ] {
        let case = format!("{what:?} {answer:?}");
        hands.live.asked.clear();
        hands.hear(News::Managed(what, answer));
        let mut asked = hands.live.asked.iter();
        assert_eq!(asked.any(|a| a.ask == Ask::Channels), asks, "{case}");
    }
    // What failed before does not wait, as the server is there.
    hands.live.ask(Ask::Channels);
    hands.hear(News::Channels(Err(Error::NoAnswer)));
    assert!(hands.live.again_at().is_some());
    hands.hear(News::Managed(create(), Ok(Managed::Channel(12))));
    assert_eq!(hands.live.again_at(), None);
}

/// The server read the page before the deletion, and it comes here after it.
#[test]
fn a_late_page_does_not_bring_a_deleted_message_back() {
    let chat = Chat::new(&[(3, "genel", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until(|news| matches!(news, News::Channels(Ok(_))));
    hands.act(|live, tell| live.show(Some(3), &tell));
    let mut others = Vec::new();
    let page = loop {
        match hands.next() {
            page @ News::Older { page: Ok(_), .. } => break page,
            other => others.push(other),
        }
    };
    for news in others {
        hands.hear(news);
    }
    chat.delete(3, 58);
    hands.until(|news| matches!(news, News::Update(Update::Deleted { message: 58, .. })));
    let events = hands.hear(page);
    let [Event::Older { messages, .. }] = &*events else {
        panic!("{events:?}");
    };
    let told = messages.iter().map(|m| m.sequence);
    assert!(told.eq((11..=60).filter(|sequence| *sequence != 58)));
    // It is one less than a window may need.
    let older = Ask::Older {
        channel_id: 3,
        before: 11,
    };
    assert!(hands.live.asked.iter().any(|asked| asked.ask == older));
}

/// Otherwise nothing would ask for older ones when all that is on the screen is deleted.
#[test]
fn older_messages_take_the_place_of_deleted_ones() {
    let chat = Chat::new(&[(3, "genel", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let older = Ask::Older {
        channel_id: 3,
        before: 11,
    };
    let is_asked = |hands: &Hands| hands.live.asked.iter().any(|asked| asked.ask == older);
    assert!(!is_asked(&hands));
    chat.delete(3, 60);
    hands.until(|news| matches!(news, News::Update(Update::Deleted { .. })));
    assert!(is_asked(&hands));
}

/// Someone else was faster than its event.
#[test]
fn an_own_message_that_comes_as_a_deleted_one_waits_no_more() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.answer_first();
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    hands.act(|live, tell| live.send(draft(3, "selam"), &tell));
    let events = hands.until(|news| matches!(news, News::Update(Update::Sent { .. })));
    let written = vec![("selam".to_owned(), State::Written(3))];
    assert_eq!(pending(&events), Some(written));
    let events = hands.hear(News::Update(Update::Deleted {
        channel_id: 3,
        sequence: 3,
        message: 3,
    }));
    assert_eq!(pending(&events), Some(Vec::new()));
}

/// Also one that was deleted while the app was away.
#[test]
fn a_deleted_message_leaves_the_screen() {
    let chat = Chat::new(&[(3, "genel", 3), (9, "oyun", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let deleted = |events: &[Event]| -> Vec<(u64, u64)> {
        let of = events.iter().filter_map(|event| match event {
            Event::Deleted {
                channel_id,
                sequence,
            } => Some((*channel_id, *sequence)),
            _ => None,
        });
        of.collect()
    };
    let mut until = |chat_channel: u64, message: u64| {
        let is_it = |news: &News| {
            matches!(news, News::Update(Update::Deleted { channel_id, message: m, .. })
                if (*channel_id, *m) == (chat_channel, message))
        };
        deleted(&hands.until(is_it))
    };
    chat.delete(3, 2);
    assert_eq!(until(3, 2), [(3, 2)]);
    // Nobody looks at that one.
    chat.delete(9, 1);
    assert_eq!(until(9, 1), []);
    chat.cut();
    chat.delete(3, 1);
    assert_eq!(until(3, 1), [(3, 1)]);
    let left = hands.live.cache.timeline(3).expect("it is known");
    assert!(left.messages().map(|m| m.sequence).eq([3]));
}

#[test]
fn roles_are_made_and_given_and_taken() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.permit(Permissions::ADMINISTRATOR.bits());
    // One that only a newer server knows. It is sent all the same, and this one refuses it.
    let unknown = Permissions::from_bits_retain(1 << 40);
    chat.role(1, "everyone", 2, &[1, 2, 4, 5]);
    let mut hands = Hands::sign_in(&chat);
    let create = |name: &str| Manage::CreateRole {
        name: name.to_owned(),
        permissions: Permissions::CREATE_INVITES,
    };
    assert_eq!(hands.manage(&create("kapı")), Ok(Managed::Done));
    assert_eq!(chat.roles()[1].1, Permissions::CREATE_INVITES.bits());
    assert_eq!(hands.manage(&create("kapı")), Err(Unmanaged::NameTaken));
    let change = |role_id, name: &str, permissions| Manage::ChangeRole {
        role_id,
        name: name.to_owned(),
        permissions,
    };
    let invites = Permissions::CREATE_INVITES;
    assert_eq!(
        hands.manage(&change(2, "kapı", invites | unknown)),
        Err(Unmanaged::Failed)
    );
    assert_eq!(
        hands.manage(&change(2, "everyone", invites)),
        Err(Unmanaged::NameTaken)
    );
    assert_eq!(
        hands.manage(&change(2, "davetçi", invites)),
        Ok(Managed::Done)
    );
    assert_eq!(
        hands.manage(&change(1, "everyone", invites)),
        Ok(Managed::Done)
    );
    let give = |name: &str| Manage::GiveRole {
        role_id: 2,
        name: name.to_owned(),
    };
    assert_eq!(hands.manage(&give("cem")), Ok(Managed::Done));
    assert_eq!(hands.manage(&give("nobody")), Err(Unmanaged::NoSuchUser));
    assert_eq!(
        chat.roles()[1],
        ("davetçi".to_owned(), invites.bits(), vec![4])
    );

    let Ok(Managed::Roles(roles)) = hands.manage(&Manage::Roles) else {
        panic!("no roles");
    };
    let roles: Vec<_> = roles
        .iter()
        .map(|r| (r.id, r.is_everyone, r.users))
        .collect();
    assert_eq!(roles, [(1, true, 4), (2, false, 1)]);
    let Ok(Managed::Members(members)) = hands.manage(&Manage::RoleMembers(2)) else {
        panic!("nobody");
    };
    assert_eq!(members[0].name, "cem");
    let take = Manage::TakeRole {
        role_id: 2,
        user_id: 4,
        name: "cem".to_owned(),
    };
    assert_eq!(hands.manage(&take), Ok(Managed::Done));
    assert_eq!(chat.roles()[1].2, Vec::<u64>::new());
    assert_eq!(hands.manage(&Manage::RemoveRole(2)), Ok(Managed::Done));
    assert_eq!(chat.roles().len(), 1);
    assert_eq!(hands.manage(&give("cem")), Err(Unmanaged::NotAllowed));
}

#[test]
fn messages_are_deleted_and_people_removed_and_banned() {
    let chat = Chat::new(&[(3, "genel", 3)]);
    let mut hands = Hands::sign_in(&chat);
    let delete = |sequence| Manage::DeleteMessage {
        channel_id: 3,
        sequence,
    };
    let bora = || "bora".to_owned();
    let remove = |user_id| Manage::RemoveUser {
        user_id,
        name: bora(),
    };
    let ban = Manage::Ban {
        user_id: 2,
        name: bora(),
    };
    let let_back = Manage::LetBack {
        user_id: 2,
        name: bora(),
    };
    for what in [
        delete(1),
        remove(2),
        ban.clone(),
        let_back.clone(),
        Manage::Bans,
        Manage::Record(None),
    ] {
        assert_eq!(hands.manage(&what), Err(Unmanaged::NotAllowed), "{what:?}");
    }
    chat.permit(Permissions::ADMINISTRATOR.bits());
    assert_eq!(hands.manage(&delete(2)), Ok(Managed::Done));
    assert_eq!(chat.contents(3), ["genel 1", "genel 3"]);
    assert_eq!(hands.manage(&delete(2)), Ok(Managed::Done));
    assert_eq!(hands.manage(&delete(77)), Err(Unmanaged::NotAllowed));

    for (name, id) in [("bora", 2), ("cem", 4)] {
        assert_eq!(hands.manage(&add(3, name)), Ok(Managed::Done));
        assert!(chat.members(3).contains(&id));
    }
    assert_eq!(hands.manage(&remove(4)), Ok(Managed::Done));
    assert_eq!(chat.members(3), [2]);
    assert_eq!(hands.manage(&remove(77)), Err(Unmanaged::NotAllowed));
    assert_eq!(hands.manage(&ban), Ok(Managed::Done));
    assert_eq!(chat.members(3), [0; 0]);
    let banned = |hands: &mut Hands| {
        let Ok(Managed::Bans(bans)) = hands.manage(&Manage::Bans) else {
            panic!("no bans");
        };
        let bans = bans.bans.into_iter().map(|ban| (ban.user_id, ban.name));
        bans.collect::<Vec<_>>()
    };
    assert_eq!(banned(&mut hands), [(2, bora())]);
    assert_eq!(hands.manage(&let_back), Ok(Managed::Done));
    assert_eq!(banned(&mut hands), []);

    let record = |hands: &mut Hands, before| {
        let Ok(Managed::Record(record)) = hands.manage(&Manage::Record(before)) else {
            panic!("no record");
        };
        let entries = record.entries.iter().map(|entry| entry.id);
        (entries.collect::<Vec<_>>(), record.more)
    };
    assert_eq!(record(&mut hands, None), (vec![4, 3, 2, 1], false));
    assert_eq!(record(&mut hands, Some(3)), (vec![2, 1], false));
}

/// An emoji, how many people put it there, and whether the user did.
type Under<'a> = (&'a str, u32, bool);

/// What the interface hears of what is under a message, with the channel and its number.
fn under(events: &[Event]) -> Vec<(u64, u64, Vec<Under<'_>>)> {
    let under = events.iter().filter_map(|event| match event {
        Event::Reactions {
            channel_id,
            sequence,
            reactions,
        } => {
            let reactions = reactions.iter();
            let reactions = reactions.map(|one| (&*one.emoji, one.count, one.mine));
            Some((*channel_id, *sequence, reactions.collect()))
        }
        _ => None,
    });
    under.collect()
}

#[test]
fn reactions_are_told_where_the_user_looks() {
    let chat = Chat::new(&[(3, "genel", 80), (9, "oyun", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let is_it = |news: &News| matches!(news, News::Update(Update::Reacted { .. }));
    chat.react(3, 79, "👍", true);
    let events = hands.until(is_it);
    assert_eq!(under(&events), [(3, 79, vec![("👍", 1, false)])]);
    let own = |emoji, add| Manage::React {
        channel_id: 3,
        sequence: 79,
        emoji: Emoji::new(emoji).expect("one of ours"),
        add,
    };
    let add = own("👍", true);
    assert_eq!(hands.manage(&add), Err(Unmanaged::NotAllowed));
    chat.permit(Permissions::SEND_MESSAGES.bits());
    // It comes over the live connection too, before the answer or after it.
    let done = |hands: &mut Hands, what: &Manage| {
        hands.live.manage(what.clone());
        let (mut is_answered, mut is_told, mut events) = (false, false, Vec::new());
        while !(is_answered && is_told) {
            let news = hands.next();
            is_answered |= matches!(news, News::Managed(..));
            is_told |= is_it(&news);
            events.extend(hands.hear(news));
        }
        let answer = Event::Managed(what.clone(), Ok(Managed::Done));
        assert!(events.contains(&answer), "{events:?}");
        events
    };
    let events = done(&mut hands, &add);
    assert_eq!(under(&events), [(3, 79, vec![("👍", 2, true)])]);
    assert_eq!(chat.reactions(3, 79), [("👍".to_owned(), 2, true)]);
    let events = done(&mut hands, &own("🎉", true));
    let both = vec![("👍", 2, true), ("🎉", 1, true)];
    assert_eq!(under(&events), [(3, 79, both)]);
    let events = done(&mut hands, &own("👍", false));
    let both = vec![("👍", 1, false), ("🎉", 1, true)];
    assert_eq!(under(&events), [(3, 79, both)]);

    // Nothing is told of a message that is not here, or of a channel that is not shown.
    for (channel_id, sequence) in [(3, 5), (9, 1)] {
        chat.react(channel_id, sequence, "👍", true);
        assert_eq!(under(&hands.until(is_it)), []);
    }
    // But it is there once the user looks.
    hands.act(|live, tell| live.show(Some(9), &tell));
    let events = hands.until(|news| matches!(news, News::Older { page: Ok(_), .. }));
    let shown = events.iter().find_map(|event| match event {
        Event::Shown { messages, .. } | Event::Older { messages, .. } => {
            Some(&messages[0].reactions)
        }
        _ => None,
    });
    let one = shown.and_then(|reactions| reactions.first());
    assert_eq!(one.map(|one| (&*one.emoji, one.count)), Some(("👍", 1)));
    // Nor is it told of a message that is here, once they look elsewhere.
    hands.act(|live, tell| live.show(Some(3), &tell));
    chat.react(9, 1, "🎉", true);
    assert_eq!(under(&hands.until(is_it)), []);
}

/// The user may have had the role, and the app offers what they may do.
#[test]
fn after_a_role_was_changed_the_app_looks_what_the_user_may_do() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.permissions();
    let change = Manage::ChangeRole {
        role_id: 2,
        name: "a".to_owned(),
        permissions: Permissions::empty(),
    };
    let take = Manage::TakeRole {
        role_id: 2,
        user_id: 1,
        name: "ada".to_owned(),
    };
    let give = Manage::GiveRole {
        role_id: 2,
        name: "cem".to_owned(),
    };
    let done = || Ok(Managed::Done);
    for (what, answer, asks) in [
        (change, done(), true),
        (Manage::RemoveRole(2), done(), true),
        (take.clone(), done(), true),
        (take.clone(), Err(Error::NoAnswer), true),
        (take, Err(Error::NotDuydas(404)), false),
        // Nobody can give themselves a role.
        (give, done(), false),
    ] {
        let case = format!("{what:?} {answer:?}");
        hands.live.asked.clear();
        hands.hear(News::Managed(what, answer));
        let mut asked = hands.live.asked.iter();
        assert_eq!(asked.any(|a| a.ask == Ask::Me), asks, "{case}");
    }
}

#[test]
fn an_authenticator_is_turned_on_and_off() {
    let secret = |text: &str| Secret::new(text.to_owned());
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    let has_one = |hands: &mut Hands| {
        let events = hands.until(|news| matches!(news, News::Me(Ok(_))));
        matches!(events.last(), Some(Event::Me(me)) if me.has_authenticator)
    };
    assert!(!has_one(&mut hands));
    let begin = |password| Manage::NewAuthenticator(secret(password));
    let confirm = |code| Manage::ConfirmAuthenticator(secret(code));
    let refused = hands.manage(&begin("yanlış"));
    assert_eq!(refused, Err(Unmanaged::NotAllowed));
    let Ok(Managed::Authenticator(key)) = hands.manage(&begin(PASSWORD)) else {
        panic!("no key");
    };
    assert_eq!(key.text().len(), 32);
    assert_eq!(hands.manage(&confirm("000000")), Err(Unmanaged::CodeWrong));
    let Ok(Managed::RecoveryCodes(codes)) = hands.manage(&confirm(CODE)) else {
        panic!("no codes");
    };
    assert_eq!(codes.len(), 2);
    // The app hears from the server how it is now.
    while !has_one(&mut hands) {}
    let refused = hands.manage(&begin(PASSWORD));
    assert_eq!(refused, Err(Unmanaged::HasAuthenticator));
    let remove = |password, code| Manage::RemoveAuthenticator {
        password: secret(password),
        code: secret(code),
    };
    for (password, code, answer) in [
        ("yanlış", CODE, Err(Unmanaged::NotAllowed)),
        (PASSWORD, "000000", Err(Unmanaged::CodeWrong)),
        (PASSWORD, CODE, Ok(Managed::Done)),
    ] {
        assert_eq!(hands.manage(&remove(password, code)), answer);
    }
    while has_one(&mut hands) {}
}

#[test]
fn the_app_stays_signed_in_with_another_password() {
    const NEW: &str = "neun Pferde im Regen";
    let secret = |text: &str| Secret::new(text.to_owned());
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    let is_online = |news: &News| matches!(news, News::Update(Update::Online { .. }));
    hands.until(is_online);
    let change = |old, new, code: Option<&str>| Manage::ChangePassword {
        old: secret(old),
        new: secret(new),
        code: code.map(secret),
    };
    let refused = hands.manage(&change("yanlış", NEW, None));
    assert_eq!(refused, Err(Unmanaged::NotAllowed));
    let changed = hands.manage(&change(PASSWORD, NEW, None));
    assert_eq!(changed, Ok(Managed::Done));
    // The live connection comes back by itself.
    hands.until(is_online);
    chat.needs_code();
    for (old, code, answer) in [
        (NEW, None, Err(Unmanaged::CodeNeeded)),
        (NEW, Some("000000"), Err(Unmanaged::CodeWrong)),
        (PASSWORD, Some(CODE), Err(Unmanaged::NotAllowed)),
        (NEW, Some(CODE), Ok(Managed::Done)),
    ] {
        assert_eq!(hands.manage(&change(old, PASSWORD, code)), answer);
    }
}

/// What the user sees has to be how it is, also when nobody knows whether it was done.
#[test]
fn after_a_change_of_the_second_step_the_app_looks_whether_it_is_on() {
    let secret = || Secret::new("x".to_owned());
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.permissions();
    let refused = |code| {
        Err(Error::Refused {
            code,
            retry_after: None,
        })
    };
    let begin = || Manage::NewAuthenticator(secret());
    let confirm = || Manage::ConfirmAuthenticator(secret());
    let remove = || Manage::RemoveAuthenticator {
        password: secret(),
        code: secret(),
    };
    let change = || Manage::ChangePassword {
        old: secret(),
        new: secret(),
        code: None,
    };
    for (what, answer, asks) in [
        (begin(), Ok(Managed::Authenticator(secret())), false),
        (begin(), Err(Error::NoAnswer), false),
        (begin(), refused(ErrorCode::HAS_AUTHENTICATOR), true),
        (confirm(), Ok(Managed::RecoveryCodes(Vec::new())), true),
        (confirm(), Err(Error::NoAnswer), true),
        (confirm(), refused(ErrorCode::CODE_WRONG), false),
        (remove(), Ok(Managed::Done), true),
        (remove(), Err(Error::NoAnswer), true),
        (remove(), refused(ErrorCode::NOT_ALLOWED), true),
        (change(), Ok(Managed::Done), true),
        (change(), Err(Error::NoAnswer), true),
        (change(), refused(ErrorCode::CODE_WRONG), false),
        (change(), refused(ErrorCode::CODE_NEEDED), true),
        (change(), refused(ErrorCode::NOT_ALLOWED), true),
    ] {
        let case = format!("{what:?} {answer:?}");
        hands.live.asked.clear();
        hands.hear(News::Managed(what, answer));
        let mut asked = hands.live.asked.iter();
        assert_eq!(asked.any(|a| a.ask == Ask::Me), asks, "{case}");
    }
}
