use std::cell::RefCell;
use std::path::PathBuf;

use duydas_client::secret::Secret;
use duydas_client::server::Server;
use duydas_client::session::{Vault, VaultError};
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_proto::v1::MessageCreated;

use super::super::pictures::{png, png_with};
use super::super::{Command, Keeping, Unattachable, Worker};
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
        files: Vec::new(),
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
    let is_told = matches!(&*events, [Event::Left(3), Event::Channels(it)] if it.len() == 1);
    assert!(is_told, "{events:?}");
    hands.live.older();
    assert_eq!(hands.live.shown, None);
    assert!(hands.has_no_question());
}

/// All channels are told again each time one goes, so this may not happen for nothing.
#[test]
fn a_channel_that_was_never_there_does_not_go() {
    let chat = Chat::new(&[(3, "genel", 2)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_in(&["genel"]);
    let mut gone = |channel_id| hands.hear(News::Update(Update::Gone { channel_id }));
    assert_eq!(gone(77), []);
    let left = Event::Left(3);
    assert!(gone(3).contains(&left));
    assert_eq!(gone(3), []);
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

#[test]
fn a_server_that_says_too_much_has_to_wait() {
    let chat = Chat::new(&[(3, "genel", 2), (9, "oyun", 0)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    // All that comes with a new connection is heard once this is.
    chat.write(9, "bora", "ilk");
    hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    let count = 3 * MOST_UPDATES;
    for n in 0..count {
        chat.write(9, "bora", &n.to_string());
    }
    let waiting = |hands: &Hands| hands.live.updates.lock().unwrap_or_default();
    let start = Instant::now();
    while waiting(&hands) < MOST_UPDATES && start.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(1));
    }
    // It would go on now if it could.
    std::thread::sleep(Duration::from_millis(100));
    let is_message =
        |work: &Work| matches!(work, Work::News(1, News::Update(Update::Message { .. })));
    assert_eq!(
        hands.news.try_iter().filter(is_message).count(),
        MOST_UPDATES
    );
    // They were not heard, only counted.
    for _ in 0..MOST_UPDATES {
        hands.live.updates.take();
    }
    // None is lost.
    for n in MOST_UPDATES..count {
        match hands.next() {
            News::Update(Update::Message { message, .. }) => {
                assert_eq!(message.content, n.to_string());
            }
            other => panic!("{other:?}"),
        }
        hands.live.updates.take();
    }
}

#[test]
fn a_server_that_has_to_wait_does_not_hold_up_the_end() {
    let chat = Chat::new(&[(3, "genel", 2), (9, "oyun", 0)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    for n in 0..2 * MOST_UPDATES {
        chat.write(9, "bora", &n.to_string());
    }
    let start = Instant::now();
    while hands.live.updates.lock().is_some_and(|n| n < MOST_UPDATES) && start.elapsed() < PATIENCE
    {
        std::thread::sleep(Duration::from_millis(1));
    }
    hands.live.stop();
    while !matches!(hands.next(), News::Ended(End::Stopped)) {}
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
    let events = hands.until(|news| matches!(news, News::Update(Update::Resync { .. })));
    let is_told = |event: &Event| matches!(event, Event::Missed(12));
    assert!(events.iter().any(is_told));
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

#[test]
fn what_a_shown_channel_drops_is_told_and_comes_again() {
    let chat = Chat::new(&[(3, "genel", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let position = hands.live.cache.positions().find(|(id, _)| *id == 3);
    let position = position.expect("it is known").1;
    let user_id = hands.live.user_id.expect("signed in");
    // The last one answers the first one, which is the user's and is dropped then.
    let message = |sequence| Update::Message {
        channel_id: 3,
        sequence,
        message: MessageCreated {
            author_id: user_id + u64::from(sequence > position + 1),
            content: "a".repeat((4 << 20) + 1),
            reply_to: if sequence == position + 8 {
                position + 1
            } else {
                0
            },
            ..MessageCreated::default()
        },
    };
    let mut events = Vec::new();
    for sequence in position + 1..=position + 8 {
        assert!(!events.iter().any(|e| matches!(e, Event::Dropped { .. })));
        // The user wants older ones just before.
        if sequence == position + 8 {
            assert!(hands.has_no_question());
            hands.live.older();
            assert!(!hands.has_no_question());
        }
        events = hands.hear(News::Update(message(sequence)));
    }
    let [
        Event::Dropped {
            channel_id: 3,
            before,
        },
        Event::Message { message, .. },
        Event::Arrived {
            is_answer: true, ..
        },
    ] = &events[..]
    else {
        panic!("not told");
    };
    assert_eq!(message.sequence, position + 8);
    assert_eq!(hands.live.older_than(3), Some(*before));
    assert!((position + 2..position + 8).contains(before), "{before}");

    // What they get is what comes before the first one now, and they stay where they are.
    let before = *before;
    let is_it = |news: &News| matches!(news, News::Older { before: of, .. } if *of == before);
    let events = hands.until(is_it);
    let [Event::Older { messages, .. }] = &*events else {
        panic!("{events:?}");
    };
    assert!(messages.iter().all(|message| message.sequence < before));
    assert!(hands.has_no_question());
}

/// The channel can come to begin again where it did, and the window waits for an answer.
#[test]
fn a_question_that_is_over_does_not_stand_for_another_one() {
    let chat = Chat::new(&[(3, "genel", 60)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    hands.live.older();
    hands.live.asked[0].is_over = true;
    hands.live.older();
    let is_it = |news: &News| matches!(news, News::Older { .. });
    assert!(hands.until(is_it).is_empty());
    let events = hands.until(is_it);
    assert!(matches!(&*events, [Event::Older { older: None, .. }]));
    assert!(hands.has_no_question());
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
            is_over: false,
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
        files: Vec::new(),
        uploaded: 0,
    };
    let path = || Private(PathBuf::from("gizli"));
    let not = vec![(Private("gizli".to_owned()), Unattachable::NotAFile)];
    let events = [
        Event::NotTaken(draft, Refusal::Other),
        Event::Attached {
            channel_id: 3,
            files: Vec::new(),
            not,
        },
        Event::Saved(7, Ok(path())),
    ];
    let commands = [
        super::super::Command::Attach {
            channel_id: 3,
            paths: Private(vec![path().0]),
        },
        super::super::Command::ShowInFolder(path()),
    ];
    let news = News::Saved(7, Ok(path()));
    let all = format!("{events:?} {commands:?} {news:?} {pending:?}");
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

/// What is asked for a search, and for the messages around one that it found.
#[test]
fn messages_are_found_and_read_with_those_around_them() {
    let chat = Chat::new(&[(3, "genel", 60), (9, "oyun", 60)]);
    let mut hands = Hands::sign_in(&chat);
    let mut search = |text: &str, channel_id, before| {
        let text = Private(text.to_owned());
        let found = hands.manage(&Manage::Search {
            text,
            channel_id,
            before,
            turn: 0,
        });
        let Ok(Managed::Found(found)) = found else {
            panic!("{found:?}");
        };
        let of = |found: &duydas_proto::requests::FoundMessage| {
            (
                found.channel_id,
                found.message.as_ref().map(|it| it.sequence),
            )
        };
        (
            found.messages.iter().map(of).collect::<Vec<_>>(),
            found.next,
        )
    };
    let sevens = (vec![(3, Some(7))], None);
    assert_eq!(search("genel 7", 0, None), sevens);
    assert_eq!(search("7", 3, None), sevens);
    assert_eq!(search("7", 0, None).0.len(), 2);
    let (mut all, mut before) = (Vec::new(), None);
    for _ in 0..3 {
        let (mut page, next) = search("genel", 0, before);
        all.append(&mut page);
        before = next;
    }
    let every: Vec<_> = (1..=60).rev().map(|number| (3, Some(number))).collect();
    assert_eq!((all, before), (every, None));

    let mut around = |channel_id, sequence| {
        let messages = hands.manage(&Manage::Around {
            channel_id,
            sequence,
            turn: 0,
        });
        messages.map(|messages| match messages {
            Managed::Around(messages) => messages.iter().map(|it| it.sequence).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        })
    };
    let numbers = |from: u64, to: u64| Ok((from..=to).rev().collect::<Vec<_>>());
    assert_eq!(around(9, 30), numbers(5, 55));
    assert_eq!(around(9, 2), numbers(1, 27));
    assert_eq!(around(9, 60), numbers(35, 60));
    assert_eq!(around(9, u64::MAX), numbers(36, 60));
    assert_eq!(around(4, 1), Err(Unmanaged::NotAllowed));

    // Reactions have numbers too: here 40 of them, before the next message.
    for n in 0..40 {
        chat.react(9, 60, "👍", n % 2 == 0);
    }
    chat.write(9, "bora", "yeni");
    let with_new = || {
        let mut messages = numbers(35, 60)?;
        messages.insert(0, 101);
        Ok(messages)
    };
    assert_eq!(around(9, 60), with_new());
    // Nothing is missing if the server says less at once, as it does of long messages.
    chat.say_at_most(4);
    assert_eq!(around(9, 60), with_new());
    assert_eq!(around(9, 30), numbers(5, 55));
    chat.delete(9, 30);
    let without = |messages: Vec<u64>| messages.into_iter().filter(|n| *n != 30).collect();
    assert_eq!(around(9, 30), numbers(5, 55).map(without));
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
        News::UploadsOver,
        News::Saved(7, Err(SaveError::Asked(Error::SignedOut))),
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

#[test]
fn whatever_others_write_is_told() {
    let chat = Chat::new(&[(3, "genel", 2), (9, "oyun", 1)]);
    let mut hands = Hands::sign_in(&chat);
    hands.until_shown(3);
    let until = Instant::now() + PATIENCE;
    while !chat.is_heard() {
        assert!(Instant::now() < until, "nobody listens");
        std::thread::sleep(Duration::from_millis(5));
    }
    chat.write_as_user(3, "benden");
    chat.write_as_user(9, "benden");
    chat.write_as_user(9, "sil");
    chat.reply(3, "bora", "bana", 3);
    chat.reply(9, "bora", "bana", 2);
    // To someone else.
    chat.reply(3, "bora", "ona", 1);
    // That one is not there any more.
    chat.delete(9, 3);
    chat.reply(9, "cem", "kime?", 3);
    let long = format!("  {}", "ü".repeat(600));
    chat.write(9, "cem", &long);
    chat.write(3, "cem", "hiç");
    chat.write(9, "cem", "son");
    let is_last = |news: &News| matches!(news, News::Update(Update::Message { message, .. }) if message.content == "son");
    let mut events = Vec::new();
    let mut is_over = false;
    while !is_over {
        let news = hands.next();
        is_over = is_last(&news);
        events.extend(hands.hear(news));
    }
    let mut on_screen = 0;
    let mut told = Vec::new();
    for event in &events {
        match event {
            Event::Message { .. } => on_screen += 1,
            Event::Arrived {
                channel_id,
                message,
                is_answer,
            } => told.push((*channel_id, &*message.content, *is_answer)),
            _ => {}
        }
    }
    let of = |channel: u64| {
        let of = told.iter().filter(|(id, ..)| *id == channel);
        of.map(|(_, content, is_answer)| (*content, *is_answer))
            .collect::<Vec<_>>()
    };
    assert_eq!(of(3), [("bana", true), ("ona", false), ("hiç", false)]);
    let start = "ü".repeat(500);
    let of_9 = [
        ("bana", true),
        ("kime?", false),
        (&*start, false),
        ("son", false),
    ];
    assert_eq!(of(9), of_9);
    assert_eq!(on_screen, 4, "only of the channel that is shown");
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
    // Nobody looks at that one, but a notice may tell of it.
    chat.delete(9, 1);
    assert_eq!(until(9, 1), [(9, 1)]);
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

/// A folder of its own, which is gone at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("duydas-app-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).expect("a folder");
        Self(folder)
    }

    fn write(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, content).expect("written");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The draft with these files, as the interface has it after they were looked at.
fn with_files(paths: &[PathBuf]) -> Draft {
    let Event::Attached { files, not, .. } = super::super::attach(3, paths) else {
        panic!("another event");
    };
    assert_eq!(not, []);
    Draft {
        files,
        ..draft(3, "")
    }
}

/// A server that takes files, with someone in a channel.
fn at_files(longest: u64) -> (Chat, Hands) {
    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.take_files_of(longest);
    let mut hands = Hands::sign_in(&chat);
    let online = hands.until(|news| matches!(news, News::Update(Update::Online { .. })));
    let is_told = |event: &Event| matches!(event, Event::Online { longest_file, .. } if *longest_file == longest);
    assert!(online.iter().any(is_told), "{online:?}");
    hands.until_shown(3);
    (chat, hands)
}

impl Hands {
    /// Hands on what comes until the interface hears of so many saves, and gives their results.
    fn until_saved(
        &mut self,
        count: usize,
        mut see: impl FnMut(&Event),
    ) -> Vec<(u64, Result<PathBuf, Unsaved>)> {
        let mut saved = Vec::new();
        while saved.len() < count {
            let news = self.next();
            for event in self.hear(news) {
                see(&event);
                if let Event::Saved(file_id, how) = event {
                    saved.push((file_id, how.map(|path| path.0)));
                }
            }
        }
        saved
    }

    fn save(&mut self, file: &v1::File) -> Vec<Event> {
        let file = file.clone();
        self.act(|live, tell| live.save(file, live.logs, &tell))
    }
}

#[test]
fn files_are_sent_and_saved() {
    let folder = Folder::new("files");
    let (chat, mut hands) = at_files(1 << 20);
    let long: Vec<u8> = (0..700_000_usize).map(|at| (at / 7) as u8).collect();
    let paths = [folder.write("büyük.bin", &long), folder.write("boş", b"")];
    hands.live.saves_to = Some(folder.0.clone());
    // Once the message is written, nothing more is told of its files.
    chat.hold(true);
    let mut events = hands.act(|live, tell| live.send(with_files(&paths), &tell));
    let is_there = |event: &Event| match event {
        Event::Pending(all) => all.first().is_some_and(|first| first.uploaded == 700_000),
        _ => false,
    };
    while !events.iter().any(is_there) {
        let news = hands.next();
        events.extend(hands.hear(news));
    }
    chat.hold(false);
    let mut is_written = false;
    while !is_written {
        let news = hands.next();
        is_written = matches!(news, News::Update(Update::Message { .. }));
        events.extend(hands.hear(news));
    }
    let uploaded = events.iter().filter_map(|event| match event {
        Event::Pending(pending) => pending.first().map(|message| message.uploaded),
        _ => None,
    });
    let uploaded: Vec<u64> = uploaded.collect();
    assert_eq!(uploaded.first(), Some(&0));
    assert!(uploaded.is_sorted(), "{uploaded:?}");
    assert_eq!(uploaded.last(), Some(&700_000), "{uploaded:?}");
    let files = events.iter().find_map(|event| match event {
        Event::Message { message, .. } => Some(message.files.clone()),
        _ => None,
    });
    let files = files.expect("the message");
    assert_eq!(files, chat.files(3, 3));
    let names: Vec<_> = files.iter().map(|file| (&*file.name, file.bytes)).collect();
    assert_eq!(names, [("büyük.bin", 700_000), ("boş", 0)]);

    for file in &files {
        assert_eq!(hands.save(file), []);
    }
    // Once is enough.
    hands.save(&files[0]);
    // Stopping another one changes nothing.
    hands.live.stop_saving(files[1].id + 50);
    let mut saving = Vec::new();
    let saved = hands.until_saved(2, |event| {
        if let Event::Saving { file_id, bytes } = event {
            saving.push((*file_id, *bytes));
        }
    });
    let of_the_long_one = |bytes| (files[0].id, bytes);
    assert_eq!(saving, [262_144, 524_288, 700_000].map(of_the_long_one));
    for (file, content) in saved.iter().zip([&long[..], b""]) {
        let (_, Ok(path)) = file else {
            panic!("{file:?}");
        };
        assert!(!paths.contains(path));
        assert!(std::fs::read(path).expect("there") == content);
    }
    assert!(hands.live.saving.is_none() && hands.live.saves.is_empty());
    // One that the server does not have, and one for which there is no place.
    let gone = v1::File {
        id: 9,
        ..files[0].clone()
    };
    hands.save(&gone);
    assert_eq!(hands.until_saved(1, |_| {}), [(9, Err(Unsaved::Gone))]);
    hands.live.saves_to = Some(paths[0].clone());
    hands.save(&files[1]);
    assert_eq!(
        hands.until_saved(1, |_| {}),
        [(files[1].id, Err(Unsaved::Disk))]
    );
}

#[test]
fn a_file_that_nobody_wants_any_more_is_not_saved() {
    let folder = Folder::new("stop");
    let (chat, mut hands) = at_files(1 << 20);
    let paths = ["a", "b", "c"].map(|name| folder.write(name, name.as_bytes()));
    hands.act(|live, tell| live.send(with_files(&paths), &tell));
    hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    let files = chat.files(3, 3);
    let into = folder.0.join("in");
    hands.live.saves_to = Some(into.clone());
    let there = || {
        let all = std::fs::read_dir(&into).into_iter().flatten().flatten();
        let mut names: Vec<_> = all.map(|entry| entry.file_name()).collect();
        names.sort();
        names
    };
    chat.slow_down(Duration::from_millis(300));
    for file in &files {
        hands.save(file);
    }
    // One is on its way, and another has not begun. The first is wanted again at once.
    hands.live.stop_saving(files[0].id);
    hands.live.stop_saving(files[1].id);
    hands.save(&files[0]);
    let saved = hands.until_saved(2, |_| {});
    let ids: Vec<_> = saved.iter().map(|(id, how)| (*id, how.is_ok())).collect();
    assert_eq!(ids, [(files[2].id, true), (files[0].id, true)]);
    assert_eq!(there(), ["a", "c"]);
    // With other logs, none of them is what the user wanted.
    for file in &files {
        hands.save(file);
    }
    let log_id = [9; 16];
    hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    // Nor what the user asked for before they saw them.
    let file = files[2].clone();
    hands.act(|live, tell| live.save(file, live.logs - 1, &tell));
    assert!(hands.live.saves.is_empty());
    let last = |news: &News| matches!(news, News::Saved(_, Err(SaveError::Stopped)));
    let events = hands.until(last);
    let is_saved = |event: &Event| matches!(event, Event::Saved(..));
    assert!(!events.iter().any(is_saved), "{events:?}");
    assert!(hands.live.saving.is_none());
    assert_eq!(there(), ["a", "c"]);
}

#[test]
fn it_may_be_too_late_to_stop_a_save() {
    let folder = Folder::new("late");
    let (_chat, mut hands) = at_files(100);
    hands.live.saves_to = Some(folder.0.clone());
    let stop = Interrupt::new();
    hands.live.saving = Some((7, stop.clone()));
    let hear = |hands: &mut Hands, news| hands.hear(news);
    let going = || News::Saving {
        file_id: 7,
        bytes: 1,
    };
    assert_eq!(hear(&mut hands, going()).len(), 1);
    stop.stop();
    // The user may want it once more by now, or another file that has its number.
    assert_eq!(hear(&mut hands, going()), []);
    let there = News::Saved(7, Ok(Private(PathBuf::from("a"))));
    assert_eq!(hear(&mut hands, there), []);
    assert!(hands.live.saving.is_none());
}

impl Hands {
    fn want(&mut self, files: &[v1::File]) {
        let files = files.to_vec();
        let told = self.act(|live, tell| live.want_pictures(files, live.logs, &tell));
        assert_eq!(told, []);
    }

    /// The next picture that comes, with its size and first pixel.
    fn picture(&mut self) -> (u64, Result<(u32, u32, u32), NoPicture>) {
        loop {
            let news = self.next();
            for event in self.hear(news) {
                if let Event::Picture(file_id, picture) = event {
                    let seen = picture.map(|it| (it.width(), it.height(), it.pixels()[0]));
                    return (file_id, seen);
                }
            }
        }
    }
}

/// Someone in a channel where these files were sent.
fn at_pictures(name: &str, files: &[(&str, &[u8])]) -> (Chat, Hands, Vec<v1::File>) {
    let folder = Folder::new(name);
    let (chat, mut hands) = at_files(16 << 20);
    let paths: Vec<_> = files
        .iter()
        .map(|(name, it)| folder.write(name, it))
        .collect();
    hands.act(|live, tell| live.send(with_files(&paths), &tell));
    hands.until(|news| matches!(news, News::Update(Update::Message { .. })));
    let files = chat.files(3, 3);
    (chat, hands, files)
}

#[test]
fn a_picture_comes_as_small_as_it_is_shown() {
    let red = [255, 0, 0, 255];
    // Two pieces, of which the first says how large they are.
    let huge = png_with(4097, 4096, &[0; 300_000]);
    let long = png_with(16_385, 1, &[0; 300_000]);
    let tall = png_with(1, 16_385, &[0; 300_000]);
    let mut damaged = png(4, 4, red);
    let last = damaged.len() - 20;
    damaged[last] ^= 1;
    let (chat, mut hands, files) = at_pictures(
        "pictures",
        &[
            ("small.png", &png(4, 2, red)),
            ("wide.png", &png(1440, 100, red)),
            ("high.png", &png(100, 960, red)),
            ("thin.png", &png(2000, 1, red)),
            ("text.png", b"no picture"),
            ("huge.png", &huge),
            ("long.png", &long),
            ("tall.png", &tall),
            ("damaged.png", &damaged),
        ],
    );
    let red = 0xffff_0000;
    let expected = [
        Ok((4, 2, red)),
        Ok((720, 50, red)),
        Ok((50, 480, red)),
        Ok((720, 1, red)),
        Err(NoPicture::Not),
        Err(NoPicture::Not),
        Err(NoPicture::Not),
        Err(NoPicture::Not),
        Err(NoPicture::Not),
    ];
    hands.want(&files);
    for (file, expected) in files.iter().zip(expected) {
        assert_eq!(hands.picture(), (file.id, expected), "{}", file.name);
    }
    assert!(hands.live.picture.is_none() && hands.live.pictures.is_empty());
    // Nobody waited for the rest of those that are too large.
    let asked = |file: &v1::File, piece| {
        let target = format!("/v1/files/{}/pieces/{piece}", file.id);
        let asked = chat.asked();
        asked
            .iter()
            .filter(|it| **it == format!("GET {target}"))
            .count()
    };
    for file in &files[5..8] {
        assert_eq!((asked(file, 0), asked(file, 1)), (1, 0), "{}", file.name);
    }
    let gone = v1::File {
        id: 99,
        ..files[0].clone()
    };
    hands.want(&[gone]);
    assert_eq!(hands.picture(), (99, Err(NoPicture::NotNow)));
}

#[test]
fn only_pictures_that_are_still_wanted_come() {
    let one = png(1, 1, [0, 0, 0, 255]);
    let names = ["a.png", "b.png", "c.png"];
    let (chat, mut hands, files) = at_pictures("wanted", &names.map(|name| (name, &one[..])));
    let [a, b, c] = &files[..] else {
        panic!("{files:?}");
    };
    chat.slow_down(Duration::from_millis(300));
    let going = |hands: &Hands| hands.live.picture.as_ref().map(|it| it.file.id);
    // The one that is on its way goes on if it is still wanted, wherever it is.
    hands.want(&[a.clone(), b.clone()]);
    hands.want(&[c.clone(), a.clone()]);
    assert_eq!(hands.picture().0, a.id);
    assert_eq!(hands.picture().0, c.id);
    assert_eq!(going(&hands), None, "nobody wants the other one any more");
    // This one is not, and then it is again.
    hands.want(std::slice::from_ref(a));
    hands.want(std::slice::from_ref(b));
    hands.want(&[a.clone(), b.clone()]);
    assert_eq!(hands.picture().0, a.id);
    assert_eq!(hands.picture().0, b.id);
    hands.want(std::slice::from_ref(a));
    hands.want(std::slice::from_ref(b));
    assert_eq!(hands.picture().0, b.id);
    // One that is on its way goes on when the connection comes back.
    hands.want(std::slice::from_ref(a));
    let online = Update::Online {
        user_id: 1,
        max_content_bytes: 100,
        max_file_bytes: 16 << 20,
        max_in_call: 0,
    };
    hands.act(|live, tell| live.update(online, &tell));
    assert!(
        hands
            .live
            .picture
            .as_ref()
            .is_some_and(|it| !it.stop.is_stopped())
    );
    // If it still fails, that may be from before, and it is tried once more.
    let late = |hands: &mut Hands| hands.hear(News::Picture(a.id, Some(Err(NoPicture::NotNow))));
    let is_picture = |event: &Event| matches!(event, Event::Picture(..));
    assert!(!late(&mut hands).iter().any(is_picture));
    assert_eq!(going(&hands), Some(a.id));
    let told = late(&mut hands);
    assert!(
        matches!(told[..], [Event::Picture(id, Err(NoPicture::NotNow))] if id == a.id),
        "{told:?}"
    );
    // With other logs, the numbers are those of other files.
    hands.want(&[a.clone(), b.clone()]);
    let log_id = [9; 16];
    hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    let old = files.clone();
    hands.act(|live, tell| live.want_pictures(old, live.logs - 1, &tell));
    // It was too late to stop that one.
    assert!(!late(&mut hands).iter().any(is_picture));
    let events = hands.until(|news| matches!(news, News::Picture(..)));
    let is_picture = |event: &Event| matches!(event, Event::Picture(..));
    assert!(!events.iter().any(is_picture), "{events:?}");
    assert_eq!(going(&hands), None);
    // Nor does anything go on once the user has signed out.
    hands.want(std::slice::from_ref(a));
    hands.live.stop();
    let picture = hands.live.picture.as_ref();
    assert!(picture.is_some_and(|it| it.stop.is_stopped()));
}

#[test]
fn a_picture_tells_too_that_the_session_is_over() {
    let one = png(1, 1, [0, 0, 0, 255]);
    let (_chat, mut hands, _) = at_pictures("over", &[("a.png", &one)]);
    let news = News::Picture(1, Some(Err(NoPicture::SignedOut)));
    let over = hands.live.hear(news, &|_| {});
    assert_eq!(over, Some(Problem::SessionOver));
}

#[test]
fn files_are_looked_at_on_another_thread() {
    let folder = Folder::new("looked-at");
    let (_chat, mut hands) = at_files(100);
    let paths = Private(vec![folder.write("a.txt", b"abc")]);
    hands.act(|live, tell| live.attach(3, paths, &tell));
    let events = hands.until(|news| matches!(news, News::Attached(_)));
    let last = events.last();
    let Some(Event::Attached {
        channel_id,
        files,
        not,
    }) = last
    else {
        panic!("{events:?}");
    };
    assert_eq!((*channel_id, files.len(), not.len()), (3, 1, 0));
}

#[test]
fn what_the_server_says_of_files_is_told_as_it_is() {
    let folder = Folder::new("refused");
    let (_chat, mut hands) = at_files(3);
    let paths = [folder.write("a", b"1234")];
    hands.act(|live, tell| live.send(with_files(&paths), &tell));
    let state = loop {
        let news = hands.next();
        let told = pending(&hands.hear(news));
        if let Some((_, state @ State::Refused(_))) = told.and_then(|mut all| all.pop()) {
            break state;
        }
    };
    assert_eq!(state, State::Refused(Refusal::FileTooLong));
    // Why it was refused does not change with the logs, whatever it says of its files then.
    hands.live.pending[0].state = State::Refused(Refusal::NoRoom);
    let log_id = [9; 16];
    hands.act(|live, tell| live.update(Update::NewLog { log_id }, &tell));
    let state = hands.live.pending[0].state;
    assert_eq!(state, State::Refused(Refusal::NoRoom));

    let mut unsent = hands.live.outbox.messages().remove(0);
    for (code, before, after) in [
        (ErrorCode::TOO_LONG, Refusal::FileTooLong, Refusal::TooLong),
        (
            ErrorCode::NOT_ALLOWED,
            Refusal::NoFiles,
            Refusal::NotAllowed,
        ),
        (ErrorCode::FILE_GONE, Refusal::FileGone, Refusal::FileGone),
        (ErrorCode::NO_ROOM, Refusal::NoRoom, Refusal::NoRoom),
        (ErrorCode::INVALID, Refusal::Other, Refusal::Other),
    ] {
        for (file_id, expected) in [(0, before), (5, after)] {
            unsent.files[0].file_id = file_id;
            assert_eq!(Refusal::of(code, &unsent), expected, "{code:?} {file_id}");
        }
    }
    // Of these two, the last one is still to be sent.
    let mut second = unsent.files[0].clone();
    second.file_id = 0;
    unsent.files.push(second);
    let refused = Refusal::of(ErrorCode::NO_ROOM, &unsent);
    assert_eq!(refused, Refusal::NoRoom);
    let refused = Refusal::of(ErrorCode::NOT_ALLOWED, &unsent);
    assert_eq!(refused, Refusal::NoFiles);
}

#[test]
fn what_cannot_be_sent_is_known_at_once() {
    let folder = Folder::new("attach");
    let paths = [
        folder.write("a.txt", b"abc"),
        folder.0.clone(),
        folder.0.join("yok"),
    ];
    let Event::Attached {
        channel_id,
        files,
        not,
    } = super::super::attach(3, &paths)
    else {
        panic!("another event");
    };
    assert_eq!(channel_id, 3);
    let files: Vec<_> = files.iter().map(|file| (&*file.name, file.bytes)).collect();
    assert_eq!(files, [("a.txt", 3)]);
    let own = folder.0.file_name().expect("a name").to_string_lossy();
    let expected = [
        (Private(own.into_owned()), Unattachable::NotAFile),
        (Private("yok".to_owned()), Unattachable::Unreadable),
    ];
    assert_eq!(not, expected);
}

/// What the user presses gets to the microphone, or to its end. The devices are only played.
#[test]
fn the_microphone_does_what_the_user_wants() {
    use duydas_client::calls::{News as Call, State as At, Talk, held};
    use duydas_client::voice::Config;

    /// Tells when it is released.
    struct Open(Sender<Option<Config>>);
    impl Drop for Open {
        fn drop(&mut self) {
            let _ = self.0.send(None);
        }
    }

    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.take_calls_of(7);
    let nobody = std::net::UdpSocket::bind(("127.0.0.1", 0)).expect("a port");
    chat.give_places_at(nobody.local_addr().expect("bound").port());
    let (work, news) = channel();
    let (say, opened) = channel();
    let tell = |_| {};
    let session = signed_in(&chat, Kept::default());
    let live = Live::start_with(1, session, None, &work, &tell, |tell| {
        Calls::on_devices(
            move |config, _, _| {
                let _ = say.send(Some(config.clone()));
                Ok(Box::new(Open(say.clone())))
            },
            tell,
        )
    });
    let mut worker = Worker {
        folder: None,
        keeping: Keeping::Nothing,
        own: &work,
        tell: &tell,
        number: 1,
        live: Some(live.expect("threads")),
    };
    let mut all = Vec::new();
    let mut is_asked = |what: &str| {
        all.push(what.to_owned());
        let begun = Instant::now();
        while chat.in_calls() != all {
            assert!(
                begun.elapsed() < PATIENCE,
                "{all:?}, but {:?}",
                chat.in_calls()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let devices = Config {
        microphone: Some("m".to_owned()),
        speakers: Some("s".to_owned()),
    };
    worker.run(Command::Mute(true));
    worker.run(Command::JoinCall(3, devices.clone(), Talk::Open));
    is_asked("joins 3, muted");
    assert_eq!(opened.recv_timeout(PATIENCE), Ok(Some(devices)));
    worker.run(Command::Mute(false));
    is_asked("muted: false");
    worker.run(Command::LeaveCall);
    is_asked("leaves");
    assert_eq!(opened.recv_timeout(PATIENCE), Ok(None));

    // How the others hear them comes first, so that the microphone is not open until then.
    let on_the_way = |news: &Receiver<Work>| {
        let call = |work| match work {
            Work::News(_, News::Call(Call::State(At::Joining { .. }))) => Some("joins"),
            Work::News(_, News::Call(Call::Key(None))) => Some("looks at a key"),
            _ => None,
        };
        news.try_iter().filter_map(call).collect::<Vec<_>>()
    };
    assert_eq!(on_the_way(&news), ["joins"]);
    let held = |number| Talk::Held {
        key: Some(held::Key::F(number)),
        purpose: "talk".to_owned(),
    };
    worker.run(Command::JoinCall(3, Config::default(), held(8)));
    is_asked("joins 3");
    assert_eq!(on_the_way(&news), ["looks at a key", "joins"]);
    worker.run(Command::Talk(held(9)));
    worker.run(Command::Mute(true));
    is_asked("muted: true");
    assert_eq!(on_the_way(&news), ["looks at a key"]);
    let default = Ok(Some(Config::default()));
    assert_eq!(opened.recv_timeout(PATIENCE), default);
    worker.run(Command::SignOut);
    assert_eq!(opened.recv_timeout(PATIENCE), Ok(None));
}

/// All the way to the server and back. It refuses, so that no microphone is opened here.
#[test]
fn the_server_is_asked_for_a_place_in_a_call() {
    use duydas_client::calls::{News as Call, State as At, Why};
    use duydas_client::voice::Config;

    let chat = Chat::new(&[(3, "genel", 2)]);
    chat.take_calls_of(7);
    chat.call(3, &["bora", "cem"]);
    let mut hands = Hands::sign_in(&chat);
    let told = hands.until(|news| matches!(news, News::Update(Update::Online { .. })));
    let is_told = |event: &Event| {
        matches!(
            event,
            Event::Online {
                user_id: 1,
                most_in_call: 7,
                ..
            }
        )
    };
    assert!(told.iter().any(is_told), "{told:?}");
    let told = hands.until(|news| matches!(news, News::Update(Update::InCall { .. })));
    let [
        Event::InCall {
            channel_id: 3,
            members,
        },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    let members: Vec<_> = members.iter().map(|it| (&*it.name, it.muted)).collect();
    assert_eq!(members, [("bora", false), ("cem", true)]);

    hands.live.calls.join(3, Config::default());
    let is_out = |news: &News| matches!(news, News::Call(Call::State(At::Out { .. })));
    let told = hands.until(is_out);
    let full = Why::Refused(ErrorCode::TOO_MANY);
    let out = Event::Call(Call::State(At::Out { why: Some(full) }));
    assert_eq!(told, [out]);
    assert_eq!(chat.joins(), [3]);

    // Whoever asks again meanwhile gets a newer answer.
    hands.live.look_for_devices();
    hands.live.look_for_devices();
    for _ in 0..2 {
        let told = hands.until(|news| matches!(news, News::Connected(_)));
        assert!(matches!(told.last(), Some(Event::Connected(_))));
    }
    assert_eq!(hands.live.looks, None);
}
