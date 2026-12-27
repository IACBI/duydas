use super::*;
use duydas_net::websocket::Limits;
use duydas_proto::Message as _;
use duydas_proto::v1::{ClientFrame, ClientFrameKind};

const LONGEST: u32 = 10;

fn add(outbox: &Outbox, channel_id: u64, content: &str) -> SendId {
    outbox.add(channel_id, content.to_owned()).expect("random")
}

/// What is sent now.
fn sends(outbox: &Outbox, now: Instant) -> Vec<String> {
    let mut sent = Vec::new();
    while let Next::Send(message) = outbox.next(LONGEST, now) {
        sent.push(message.content);
    }
    sent
}

fn after(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn a_channel_has_one_on_its_way() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a1");
    add(&outbox, 1, "a2");
    add(&outbox, 2, "b1");
    assert_eq!(sends(&outbox, now), ["a1", "b1"]);
    let until = Some(now + ANSWER_WITHIN);
    assert_eq!(outbox.next(LONGEST, now), Next::Wait(until));
    // An answer for another channel is none.
    assert!(!outbox.written(&first, 2));
    assert_eq!(sends(&outbox, now), [""; 0]);
    assert!(outbox.written(&first, 1));
    assert!(!outbox.written(&first, 1));
    assert_eq!(sends(&outbox, now), ["a2"]);
}

#[test]
fn only_so_many_are_on_their_way() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 0, "0");
    for channel in 1..20 {
        add(&outbox, channel, &channel.to_string());
    }
    assert_eq!(sends(&outbox, now).len(), AT_ONCE);
    assert!(outbox.written(&first, 0));
    assert_eq!(sends(&outbox, now), ["8"]);
}

#[test]
fn an_answer_that_does_not_come_is_not_waited_for_without_an_end() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    add(&outbox, 1, "a");
    assert_eq!(sends(&outbox, now), ["a"]);
    let later = now + ANSWER_WITHIN;
    let before = later.checked_sub(Duration::from_millis(1)).expect("later");
    assert_eq!(outbox.next(LONGEST, before), Next::Wait(Some(later)));
    assert_eq!(outbox.next(LONGEST, later), Next::Overdue);
    // The others get their turn on the next connection.
    add(&outbox, 2, "b");
    for entry in &mut outbox.lock().all {
        entry.asked = None;
    }
    assert_eq!(sends(&outbox, later), ["b"]);
    assert_eq!(sends(&outbox, later + FIRST_WAIT), ["a"]);
}

#[test]
fn whoever_sends_too_much_waits_in_all_channels() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a");
    assert_eq!(sends(&outbox, now), ["a"]);
    let wanted = Some(Duration::from_millis(300));
    assert_eq!(
        outbox.failed(&first, ErrorCode::RATE_LIMITED, wanted, now),
        None
    );
    add(&outbox, 2, "b");
    let until = after(now, 300);
    assert_eq!(outbox.next(LONGEST, now), Next::Wait(Some(until)));
    assert_eq!(sends(&outbox, after(now, 299)), [""; 0]);
    assert_eq!(sends(&outbox, until), ["a", "b"]);
}

/// The server says how long, but not that there is no wait at all, and not less than before.
#[test]
fn nobody_is_asked_again_without_a_pause() {
    let (outbox, mut now) = (Outbox::default(), Instant::now());
    let ids = [add(&outbox, 1, "a"), add(&outbox, 2, "b")];
    let limited = |id: &SendId, wanted: Option<u64>, now| {
        let wanted = wanted.map(Duration::from_millis);
        let code = ErrorCode::RATE_LIMITED;
        assert_eq!(outbox.failed(id, code, wanted, now), None);
    };
    assert_eq!(sends(&outbox, now), ["a", "b"]);
    limited(&ids[0], None, now);
    limited(&ids[1], Some(0), now);
    now += FIRST_WAIT;
    for wait in [
        200, 400, 800, 1600, 3200, 6400, 12_800, 25_600, 51_200, 51_200,
    ] {
        assert_eq!(sends(&outbox, now), ["a", "b"]);
        limited(&ids[0], Some(0), now);
        limited(&ids[1], Some(0), now);
        assert_eq!(sends(&outbox, after(now, wait - 1)), [""; 0]);
        now = after(now, wait);
    }
    assert_eq!(sends(&outbox, now), ["a", "b"]);
    assert!(outbox.written(&ids[0], 1));
    limited(&ids[1], Some(0), now);
    assert_eq!(sends(&outbox, after(now, 99)), [""; 0]);
    assert_eq!(sends(&outbox, after(now, 100)), ["b"]);
}

/// Nothing that the server says of a message counts if it was not asked.
#[test]
fn an_answer_that_nobody_asked_for_changes_nothing() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a");
    let hour = Some(Duration::from_secs(3600));
    let codes = [ErrorCode::RATE_LIMITED, ErrorCode::INTERNAL, ErrorCode(99)];
    for code in codes {
        assert_eq!(outbox.failed(&first, code, hour, now), None);
    }
    assert_eq!(sends(&outbox, now), ["a"]);
    let refused = outbox.failed(&first, ErrorCode::NOT_ALLOWED, None, now);
    assert_eq!(refused, Some(first));
    for code in codes {
        assert_eq!(outbox.failed(&first, code, hour, now), None);
    }
    assert_eq!(outbox.messages()[0].refused, Some(ErrorCode::NOT_ALLOWED));
    add(&outbox, 1, "b");
    assert_eq!(sends(&outbox, now), ["b"]);
}

/// The server may take less than it did when it wrote the message.
#[test]
fn what_may_be_written_is_not_refused_without_asking() {
    let now = Instant::now();
    let outbox = Outbox::default();
    let id = add(&outbox, 1, "ten bytes.");
    assert_eq!(sends(&outbox, now), ["ten bytes."]);
    // The answer is lost with the connection, or the app ends too.
    outbox.lock().all[0].asked = None;
    let kept = Outbox::new(outbox.messages());
    for outbox in [outbox, kept] {
        let Next::Send(_) = outbox.next(5, now) else {
            panic!("it is not sent");
        };
        let refused = outbox.failed(&id, ErrorCode::TOO_LONG, None, now);
        assert_eq!(refused, Some(id));
        assert!(outbox.retry(&id));
        assert!(matches!(outbox.next(5, now), Next::Send(_)));
        assert!(outbox.written(&id, 1));
    }
}

/// It would end the connection each time, whatever the server says that it takes.
#[test]
fn what_fits_into_no_frame_is_not_sent() {
    let now = Instant::now();
    let outbox = Outbox::default();
    outbox
        .add(u64::MAX, "x".repeat(MOST_BYTES))
        .expect("random");
    let Next::Send(message) = outbox.next(u32::MAX, now) else {
        panic!("it is not sent");
    };
    let kind = Some(ClientFrameKind::SendMessage(message));
    let frame = ClientFrame { kind }.encode();
    assert!(frame.len() <= Limits::default().message, "{}", frame.len());

    let long = "x".repeat(MOST_BYTES + 1);
    assert!(matches!(outbox.add(1, long.clone()), Err(Error::TooLong)));
    assert_eq!(outbox.messages().len(), 1);
    // Nor one that was there already, from another version.
    let long = Unsent {
        content: long,
        ..outbox.messages().remove(0)
    };
    let refused = Next::NotSent(long.send_id, ErrorCode::TOO_LONG);
    assert_eq!(Outbox::new([long]).next(u32::MAX, now), refused);
}

#[test]
fn what_a_message_answers_goes_with_it() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    outbox.reply(1, "a".to_owned(), 41, None).expect("random");
    add(&outbox, 2, "b");
    // Also after the app ended before it was sent.
    let outbox = Outbox::new(outbox.messages());
    for (content, reply_to) in [("a", 41), ("b", 0)] {
        let Next::Send(message) = outbox.next(LONGEST, now) else {
            panic!("it is not sent");
        };
        assert_eq!((&*message.content, message.reply_to), (content, reply_to));
    }
}

/// The user may answer something in the moment when the server says that it has others.
#[test]
fn what_is_answered_belongs_to_the_logs_it_is_from() {
    let outbox = Outbox::default();
    let reply = |log_id: Option<u8>| {
        let log_id = log_id.map(|log_id| [log_id; 16]);
        let send_id = outbox.reply(1, "a".to_owned(), 41, log_id);
        let message = outbox.remove(&send_id.expect("random"));
        message.expect("it is there").reply_to
    };
    // The connection has not found out yet which ones the server has.
    assert_eq!([reply(None), reply(Some(4))], [41, 41]);
    outbox.forget_answered([5; 16]);
    assert_eq!([reply(None), reply(Some(4)), reply(Some(5))], [0, 0, 41]);
}

/// The one after it does not overtake it, and other channels go on.
#[test]
fn a_server_that_failed_is_asked_again_and_again_later() {
    let (outbox, mut now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a1");
    add(&outbox, 1, "a2");
    assert_eq!(sends(&outbox, now), ["a1"]);
    for wait in [1, 2, 4, 8, 16, 32, 60, 60] {
        let internal = ErrorCode::INTERNAL;
        assert_eq!(outbox.failed(&first, internal, None, now), None);
        add(&outbox, 100 + wait, "b");
        assert_eq!(sends(&outbox, now).last().expect("one"), "b");
        let again = now + Duration::from_secs(wait);
        assert_eq!(sends(&outbox, after(now, wait * 1000 - 1)).len(), 0);
        assert_eq!(sends(&outbox, again), ["a1"]);
        for message in outbox.messages() {
            if message.channel_id > 100 {
                outbox.remove(&message.send_id);
            }
        }
        now = again;
    }
    // The server knows better how long it needs.
    let wanted = Some(Duration::from_secs(90));
    outbox.failed(&first, ErrorCode::INTERNAL, wanted, now);
    let until = now + Duration::from_secs(90);
    assert_eq!(outbox.next(LONGEST, now), Next::Wait(Some(until)));
}

#[test]
fn what_is_refused_stays_until_someone_decides() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a1");
    let long = add(&outbox, 1, "eleven byte");
    let last = add(&outbox, 1, "ten bytes.");
    assert!(!outbox.retry(&first), "it was not refused");
    assert_eq!(sends(&outbox, now), ["a1"]);
    // A code of a later version is a refusal too.
    let code = ErrorCode(99);
    assert_eq!(outbox.failed(&first, code, None, now), Some(first));
    let refused = Next::NotSent(long, ErrorCode::TOO_LONG);
    assert_eq!(outbox.next(LONGEST, now), refused);
    assert_eq!(sends(&outbox, now), ["ten bytes."]);
    assert!(outbox.written(&last, 1));
    assert_eq!(outbox.next(LONGEST, now), Next::Wait(None));

    let codes = |outbox: &Outbox| -> Vec<_> {
        let messages = outbox.messages();
        messages.iter().map(|m| (m.send_id, m.refused)).collect()
    };
    let too_long = (long, Some(ErrorCode::TOO_LONG));
    assert_eq!(codes(&outbox), [(first, Some(code)), too_long]);
    assert!(outbox.retry(&first));
    assert_eq!(codes(&outbox), [too_long, (first, None)]);
    assert_eq!(sends(&outbox, now), ["a1"]);
    let gone = outbox.remove(&long).expect("it is there");
    assert_eq!(gone.content, "eleven byte");
    assert_eq!(outbox.remove(&long), None);
}

#[test]
fn an_answer_for_nothing_is_no_harm() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = add(&outbox, 1, "a");
    let other = [7; 16];
    for id in [&other[..], &[], &first[..15]] {
        assert!(!outbox.written(id, 1));
        assert_eq!(outbox.failed(id, ErrorCode::INVALID, None, now), None);
    }
    assert_eq!(sends(&outbox, now), ["a"]);
}

#[test]
fn what_was_there_before_goes_first() {
    let now = Instant::now();
    let before = Outbox::default();
    add(&before, 1, "a1");
    add(&before, 1, "a2");
    let outbox = Outbox::new(before.messages());
    let last = add(&outbox, 1, "a3");
    for content in ["a1", "a2", "a3"] {
        assert_eq!(sends(&outbox, now), [content]);
        assert!(outbox.written(&outbox.messages()[0].send_id, 1));
    }
    assert_eq!(outbox.messages(), []);
    assert!(outbox.remove(&last).is_none());
}

#[test]
fn the_text_is_not_shown() {
    let outbox = Outbox::default();
    add(&outbox, 1, "hidden");
    let shown = format!("{outbox:?} {:?}", outbox.messages());
    assert!(!shown.contains("hidden"), "{shown}");
}
