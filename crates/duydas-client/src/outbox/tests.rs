use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use duydas_net::websocket::Limits;
use duydas_proto::Message as _;
use duydas_proto::v1::{ClientFrame, ClientFrameKind};

const LONGEST: u32 = 10;

fn add(outbox: &Outbox, channel_id: u64, content: &str) -> SendId {
    outbox.add(channel_id, content.to_owned()).expect("random")
}

fn reply(channel_id: u64, content: &str, reply_to: u64, log_id: Option<LogId>) -> New {
    New {
        channel_id,
        content: content.to_owned(),
        reply_to,
        log_id,
        files: Vec::new(),
    }
}

/// A file that the server has under this number, or not yet.
fn file(file_id: u64) -> Attached {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    Attached {
        upload_id: u128::from(number).to_ne_bytes(),
        path: "a".into(),
        name: "a".to_owned(),
        bytes: 100,
        changed_ns: 1,
        file_id,
    }
}

fn with_files(outbox: &Outbox, channel_id: u64, files: Vec<Attached>) -> SendId {
    let new = New {
        channel_id,
        files,
        ..New::default()
    };
    outbox.send(new).expect("random")
}

/// What is to be uploaded now.
fn upload(outbox: &Outbox, now: Instant) -> Option<(SendId, Attached)> {
    match outbox.next_upload(now) {
        NextUpload::Upload(send_id, file) => Some((send_id, file)),
        _ => None,
    }
}

/// What the server is told now that nobody wants.
fn given_up(outbox: &Outbox, now: Instant) -> Vec<u64> {
    let mut all = Vec::new();
    while let NextUpload::GiveUp(file_id) = outbox.next_upload(now) {
        all.push(file_id);
    }
    all.sort_unstable();
    all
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
    let mut new = reply(u64::MAX, &"x".repeat(MOST_BYTES), u64::MAX, None);
    new.files = (0..MOST_FILES).map(|_| file(u64::MAX)).collect();
    outbox.send(new).expect("random");
    let Next::Send(message) = outbox.next(u32::MAX, now) else {
        panic!("it is not sent");
    };
    let kind = Some(ClientFrameKind::SendMessage(message));
    let frame = ClientFrame { kind }.encode();
    assert!(frame.len() <= Limits::default().message, "{}", frame.len());

    let long = "x".repeat(MOST_BYTES + 1);
    assert!(matches!(outbox.add(1, long.clone()), Err(Error::TooLong)));
    let mut new = reply(1, "x", 0, None);
    new.files = (0..=MOST_FILES).map(|_| file(0)).collect();
    assert!(matches!(outbox.send(new), Err(Error::TooManyFiles)));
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
    outbox.send(reply(1, "a", 41, None)).expect("random");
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
    let answers = |log_id: Option<u8>| {
        let log_id = log_id.map(|log_id| [log_id; 16]);
        let send_id = outbox.send(reply(1, "a", 41, log_id));
        let message = outbox.remove(&send_id.expect("random"));
        message.expect("it is there").reply_to
    };
    // The connection has not found out yet which ones the server has.
    assert_eq!([answers(None), answers(Some(4))], [41, 41]);
    outbox.forget_answered([5; 16]);
    assert_eq!(
        [answers(None), answers(Some(4)), answers(Some(5))],
        [0, 0, 41]
    );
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

/// The server names its logs in the moment when an upload ends. The number is of another file then.
#[test]
fn numbers_of_other_logs_do_not_count() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(0)]);
    let (_, file) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&send_id, &file, 7, 100));
    outbox.forget_answered(LogId::default());
    outbox.uploaded(&send_id, &file, 7);
    assert_eq!(outbox.messages()[0].files[0].file_id, 0);
    assert!(!outbox.uploading(&send_id, &file, 7, 100));
    // It begins again, and gives up nothing that is not its own.
    assert_eq!(upload(&outbox, now), Some((send_id, file.clone())));
    assert!(outbox.uploading(&send_id, &file, 8, 100));
    outbox.uploaded(&send_id, &file, 8);
    assert_eq!(outbox.messages()[0].files[0].file_id, 8);
}

/// The message comes too late, and the server has deleted its files.
#[test]
fn files_that_are_gone_go_once_more() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(0)]);
    for (number, is_told) in [(7, false), (8, true), (9, false), (10, true)] {
        let (_, file) = upload(&outbox, now).expect("an upload");
        assert!(outbox.uploading(&send_id, &file, number, 100));
        outbox.uploaded(&send_id, &file, number);
        assert!(matches!(outbox.next(LONGEST, now), Next::Send(_)));
        let told = outbox.failed(&send_id, ErrorCode::FILE_GONE, None, now);
        assert_eq!(told, is_told.then_some(send_id));
        if is_told {
            assert_eq!(outbox.messages()[0].refused, Some(ErrorCode::FILE_GONE));
            assert_eq!(upload(&outbox, now), None);
            // Whoever sends it again wants all of that again.
            assert!(outbox.retry(&send_id));
        }
    }
}

/// Otherwise the waits of a long upload would grow, though it gets on.
#[test]
fn an_upload_that_gets_on_waits_as_at_first() {
    let (outbox, mut now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(0)]);
    let (_, file) = upload(&outbox, now).expect("an upload");
    let mut there = 0;
    for (gets_on, seconds) in [(false, 1), (false, 2), (false, 4), (true, 1), (false, 2)] {
        there += u64::from(gets_on);
        assert!(outbox.uploading(&send_id, &file, 7, there));
        outbox.upload_failed(&send_id, &file, None, None, now);
        now += Duration::from_secs(seconds);
        assert_eq!(upload(&outbox, now - Duration::from_millis(1)), None);
        assert_eq!(upload(&outbox, now), Some((send_id, file.clone())));
    }
}

/// Or several messages with a part of their files there would take all the places that the server has
/// for these, and none of them could ever go.
#[test]
fn the_files_of_one_message_come_before_those_of_the_next() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(0), file(0)]);
    let second = with_files(&outbox, 2, vec![file(0)]);
    // Nothing of the first one is there, so the next one may go before it.
    let (send_id, one) = upload(&outbox, now).expect("an upload");
    assert_eq!(send_id, first);
    outbox.upload_failed(&first, &one, None, None, now);
    assert_eq!(upload(&outbox, now).expect("an upload").0, second);
    let later = now + LONGEST_WAIT;
    let (send_id, one) = upload(&outbox, later).expect("an upload");
    assert_eq!(send_id, first);
    assert!(outbox.uploading(&first, &one, 7, 3));
    outbox.upload_failed(&first, &one, None, None, later);
    let NextUpload::Wait(Some(until)) = outbox.next_upload(later) else {
        panic!("the second one goes");
    };
    // Also between its files.
    let (_, one) = upload(&outbox, until).expect("an upload");
    assert!(outbox.uploading(&first, &one, 7, 3));
    outbox.uploaded(&first, &one, 7);
    let (send_id, other) = upload(&outbox, until).expect("an upload");
    assert_eq!(send_id, first);
    outbox.upload_failed(&first, &other, None, None, until);
    assert!(matches!(
        outbox.next_upload(until),
        NextUpload::Wait(Some(_))
    ));
    // One that is refused holds up nobody.
    let gone = Some(ErrorCode::FILE_GONE);
    outbox.upload_failed(&first, &other, gone, None, until);
    assert_eq!(upload(&outbox, until).expect("an upload").0, second);
}

/// As after they were refused and are tried again: all the places that the server has are taken by parts
/// of messages.
#[test]
fn parts_of_messages_make_room_for_each_other() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(1), file(0)]);
    let second = with_files(&outbox, 2, vec![file(2), file(0)]);
    let third = with_files(&outbox, 3, vec![file(3), file(4), file(0)]);
    let (send_id, one) = upload(&outbox, now).expect("an upload");
    assert_eq!(send_id, first);
    let too_many = Some(ErrorCode::TOO_MANY);
    outbox.upload_failed(&first, &one, too_many, None, now);
    assert_eq!(given_up(&outbox, now), [3, 4]);
    // The others wait for the first, which gets its turn again.
    let NextUpload::Wait(Some(later)) = outbox.next_upload(now) else {
        panic!("another one goes");
    };
    let (send_id, one) = upload(&outbox, later).expect("an upload");
    assert_eq!(send_id, first);
    assert!(outbox.uploading(&first, &one, 5, 100));
    outbox.uploaded(&first, &one, 5);
    let (send_id, one) = upload(&outbox, later).expect("an upload");
    assert_eq!(send_id, second);
    // The first one goes now, so this one only waits.
    outbox.upload_failed(&second, &one, too_many, None, later);
    assert_eq!(given_up(&outbox, later), [0; 0]);
    let refused = outbox.messages().iter().any(|m| m.refused.is_some());
    assert!(!refused);
    assert!(outbox.messages().iter().any(|m| m.send_id == third));
}

/// As where something before the server takes no large pieces.
#[test]
fn an_upload_that_never_works_does_not_keep_the_others() {
    let (outbox, mut now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(0)]);
    let second = with_files(&outbox, 2, vec![file(0)]);
    let (_, one) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&first, &one, 5, 0));
    for _ in 0..PATIENCE {
        let (send_id, one) = upload(&outbox, now).expect("an upload");
        assert_eq!(send_id, first);
        outbox.upload_failed(&first, &one, None, None, now);
        if let NextUpload::Wait(Some(later)) = outbox.next_upload(now) {
            now = later;
        }
    }
    let (send_id, one) = upload(&outbox, now).expect("an upload");
    assert_eq!(send_id, second);
    assert!(outbox.uploading(&second, &one, 6, 100));
    outbox.uploaded(&second, &one, 6);
}

/// A part of a file that is changed since then takes a place as well.
#[test]
fn a_message_waits_for_the_place_of_an_old_part() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(0)]);
    let second = with_files(&outbox, 2, vec![file(0)]);
    let (_, one) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&first, &one, 5, 100));
    outbox.upload_failed(&first, &one, Some(ErrorCode::FILE_GONE), None, now);
    let (send_id, one) = upload(&outbox, now).expect("an upload");
    assert_eq!(send_id, second);
    assert!(outbox.retry(&first));
    outbox.upload_failed(&second, &one, Some(ErrorCode::TOO_MANY), None, now);
    assert!(outbox.messages().iter().all(|m| m.refused.is_none()));
}

/// The server could not be told yet that nobody wants the files of the second message.
#[test]
fn a_message_waits_until_the_server_knows_what_was_given_up() {
    let (outbox, mut now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(1), file(0)]);
    with_files(&outbox, 2, vec![file(2), file(0)]);
    for _ in 0..2 {
        let (send_id, one) = upload(&outbox, now).expect("an upload");
        assert_eq!(send_id, first);
        outbox.upload_failed(&first, &one, Some(ErrorCode::TOO_MANY), None, now);
        assert!(outbox.messages().iter().all(|m| m.refused.is_none()));
        if let NextUpload::GiveUp(file_id) = outbox.next_upload(now) {
            outbox.give_up_failed(file_id, now);
        }
        now += Duration::from_secs(5);
    }
}

/// The server knows an upload that goes on by its id, and gives it the number that it had.
#[test]
fn an_upload_that_goes_on_is_not_given_up_any_more() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(1), file(0)]);
    let second = with_files(&outbox, 2, vec![file(2), file(0)]);
    let (_, one) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&first, &one, 7, 100));
    outbox.upload_failed(&first, &one, None, None, now);
    // The second one has to go for it, and the server cannot be told.
    outbox.upload_failed(&first, &one, Some(ErrorCode::TOO_MANY), None, now);
    let NextUpload::GiveUp(file_id) = outbox.next_upload(now) else {
        panic!("nothing is given up");
    };
    outbox.give_up_failed(file_id, now);
    let later = now + LONGEST_WAIT - Duration::from_secs(1);
    let (send_id, one) = upload(&outbox, later).expect("an upload");
    assert_eq!(send_id, first);
    outbox.uploaded(&first, &one, 7);
    let (send_id, one) = upload(&outbox, later).expect("an upload");
    assert_eq!(send_id, second);
    assert!(outbox.uploading(&second, &one, file_id, 100));
    assert_eq!(given_up(&outbox, later + LONGEST_WAIT), [0; 0]);
}

/// The server has only so many files of a user that are in no message.
#[test]
fn too_many_files_wait_for_those_before() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let own = file(8);
    let first = with_files(&outbox, 1, vec![file(7)]);
    let second = with_files(&outbox, 1, vec![file(0)]);
    let (_, file) = upload(&outbox, now).expect("an upload");
    let too_many = Some(ErrorCode::TOO_MANY);
    outbox.upload_failed(&second, &file, too_many, None, now);
    assert_eq!(outbox.messages()[1].refused, None);
    // Once those are gone, it is something else that takes the room.
    assert!(outbox.written(&first, 1));
    outbox.upload_failed(&second, &file, too_many, None, now);
    assert_eq!(outbox.messages()[0].refused, too_many);
    // Its own never go before it does.
    let third = with_files(&outbox, 1, vec![own, file.clone()]);
    outbox.upload_failed(&third, &file, too_many, None, now);
    assert_eq!(outbox.messages()[1].refused, too_many);
}

/// Such a message was not sent before the app ended, so nothing has to be found out.
#[test]
fn what_waited_for_its_files_is_refused_without_asking() {
    let now = Instant::now();
    let before = Outbox::default();
    for file_id in [7, 0] {
        let new = New {
            channel_id: 1,
            content: "longer than it takes".to_owned(),
            files: vec![file(file_id)],
            ..New::default()
        };
        before.send(new).expect("random");
    }
    let outbox = Outbox::new(before.messages());
    let send_id = outbox.messages()[1].send_id;
    let (_, file) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&send_id, &file, 8, 100));
    outbox.uploaded(&send_id, &file, 8);
    assert!(matches!(outbox.next(LONGEST, now), Next::Send(_)));
    assert!(outbox.written(&outbox.messages()[0].send_id, 1));
    let not_sent = Next::NotSent(send_id, ErrorCode::TOO_LONG);
    assert_eq!(outbox.next(LONGEST, now), not_sent);
}

#[test]
fn all_files_of_a_removed_message_are_given_up() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(7), file(0)]);
    let (_, going) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&send_id, &going, 8, 10));
    outbox.remove(&send_id).expect("there");
    assert_eq!(given_up(&outbox, now), [7, 8]);
}

/// There is nothing to wait for once the files are of logs that are gone.
#[test]
fn files_of_other_logs_are_not_given_up() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(7)]);
    outbox.remove(&send_id).expect("there");
    assert_eq!(outbox.next_upload(now), NextUpload::GiveUp(7));
    outbox.give_up_failed(7, now);
    outbox.forget_answered(LogId::default());
    assert_eq!(outbox.next_upload(now), NextUpload::Wait(None));
}

#[test]
fn what_is_uploaded_cannot_fail_any_more() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let send_id = with_files(&outbox, 1, vec![file(0)]);
    let (_, file) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&send_id, &file, 7, 100));
    outbox.uploaded(&send_id, &file, 7);
    outbox.upload_failed(&send_id, &file, Some(ErrorCode::FILE_GONE), None, now);
    assert_eq!(outbox.messages()[0].refused, None);
}

#[test]
fn what_is_given_up_is_told_later_if_need_be() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let first = with_files(&outbox, 1, vec![file(7), file(0)]);
    let (_, going) = upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&first, &going, 8, 10));
    outbox.remove(&first).expect("there");
    // It hears of that, and does not have it given up twice.
    assert!(!outbox.uploading(&first, &going, 8, 20));
    assert_eq!(outbox.next_upload(now), NextUpload::GiveUp(8));
    outbox.give_up_failed(8, now);
    let later = now + LONGEST_WAIT;
    assert_eq!(outbox.next_upload(now), NextUpload::Wait(Some(later)));
    // Uploads do not wait for that.
    let second = with_files(&outbox, 1, vec![file(0)]);
    assert_eq!(upload(&outbox, now).map(|(id, _)| id), Some(second));
    assert_eq!(outbox.next_upload(later), NextUpload::GiveUp(8));
    assert_eq!(outbox.next_upload(later), NextUpload::GiveUp(7));
    outbox.remove(&second).expect("there");
    assert_eq!(outbox.next_upload(later), NextUpload::Wait(None));
}

/// Nobody makes such a message, but it does not keep the uploads busy for ever.
#[test]
fn the_same_file_twice_is_uploaded_once() {
    let (outbox, now) = (Outbox::default(), Instant::now());
    let twice = file(0);
    let send_id = with_files(&outbox, 1, vec![twice.clone(), twice.clone()]);
    upload(&outbox, now).expect("an upload");
    assert!(outbox.uploading(&send_id, &twice, 7, 100));
    outbox.uploaded(&send_id, &twice, 7);
    assert_eq!(outbox.next_upload(now), NextUpload::Wait(None));
}
