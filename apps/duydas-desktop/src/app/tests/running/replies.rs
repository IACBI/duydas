//! Messages that answer others.

use super::*;

/// What a screen reader calls the button that answers a message of [`shown`].
fn reply_button(l: &Localizer, sequence: u64) -> String {
    let start = format!("text {sequence}");
    l.tr_args(
        Key::MessageReplyLabel,
        &duydas_i18n::args!(start = start.as_str()),
    )
}

/// What a screen reader calls a button beside a quote, which is about the message with this text.
fn beside(l: &Localizer, key: Key, content: &str) -> String {
    l.tr_args(key, &duydas_i18n::args!(start = content))
}

/// What is said of the message that another one answers.
fn of(l: &Localizer, key: Key, author: &str, start: &str) -> String {
    l.tr_args(key, &duydas_i18n::args!(author = author, start = start))
}

fn english() -> Localizer {
    Localizer::new(UiLocale::SHIPPED[0])
}

fn answers(sequence: u64, reply_to: u64) -> HistoryMessage {
    HistoryMessage {
        reply_to,
        ..written(sequence)
    }
}

/// The channel with these messages, each with what it answers.
fn channel_with(messages: &[(u64, u64)], has_older: bool) -> Event {
    Event::Shown {
        channel_id: 3,
        messages: messages.iter().map(|&(n, to)| answers(n, to)).collect(),
        older: has_older.then_some(messages[0].0),
    }
}

fn gone(sequence: u64) -> Event {
    Event::Deleted {
        channel_id: 3,
        sequence,
    }
}

fn looked_up(sequence: u64, content: Option<&str>) -> Event {
    let message = content.map(|content| HistoryMessage {
        content: content.to_owned(),
        ..written(sequence)
    });
    Event::LookedUp {
        channel_id: 3,
        sequence,
        message,
    }
}

/// Which messages were to be looked up.
fn looks(commands: &Receiver<Command>) -> Vec<u64> {
    let looks = commands.try_iter().filter_map(|command| match command {
        Command::LookUp(sequence) => Some(sequence),
        _ => None,
    });
    looks.collect()
}

/// What was sent, and what it answers.
fn replies(commands: &Receiver<Command>) -> Vec<(u64, String, u64)> {
    let sent = commands.try_iter().filter_map(|command| match command {
        Command::Send(draft) => Some((draft.channel_id, draft.content, draft.reply_to)),
        _ => None,
    });
    sent.collect()
}

/// Whether all of that is on the screen.
fn is_seen(ui: &mut Ui, name: &str) -> bool {
    walk(ui, |node| node.name == name).is_some_and(|node| !node.offscreen)
}

#[test]
fn a_message_is_answered_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            hear(&mut ui, shown(3, 1..7, false));
            ui.take_announcements();
            push(&mut ui, &reply_button(&l, 5));
            let to = of(&l, Key::Replying, "ğ2", "text 5");
            assert_eq!(ui.take_announcements(), std::slice::from_ref(&to));
            assert!(is_seen(&mut ui, &to), "{locale:?} {size:?}");
            // The keys are in the composer.
            type_text(&mut ui, "evet");
            press(&mut ui, KeyName::Enter, false);
            let sent = replies(&commands);
            assert_eq!(sent, [(3, "evet".to_owned(), 5)], "{locale:?} {size:?}");
            assert!(!is_in_tree(&mut ui, &to));

            let reply = Pending {
                reply_to: 5,
                ..pending(3, "evet", State::Waiting)
            };
            hear(&mut ui, Event::Pending(vec![reply]));
            let quote = of(&l, Key::Answers, "ğ2", "text 5");
            assert!(has_line(&mut ui, &quote, "evet"));
            // The next one is a message like any other.
            type_text(&mut ui, "tamam");
            press(&mut ui, KeyName::Enter, false);
            assert_eq!(replies(&commands), [(3, "tamam".to_owned(), 0)]);
        }
    }
}

#[test]
fn a_finger_on_a_message_shows_its_buttons_before_it_presses_them() {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..80, false));
    let (x, y) = middle(&mut ui, &reply_button(l, 77));
    let to = of(l, Key::Replying, "ğ2", "text 77");
    let mut tap = |x| {
        for phase in [TouchPhase::Down, TouchPhase::Up] {
            ui.event(WindowEvent::Touch {
                phase,
                x,
                y,
                time: 0,
            });
        }
        draw(&mut ui);
        is_in_tree(&mut ui, &to)
    };
    // Beside the button, and then on it.
    assert!(!tap(x - 100));
    assert!(tap(x));

    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..80, false));
    let mut finger = |phase, y| {
        ui.event(WindowEvent::Touch {
            phase,
            x,
            y,
            time: 0,
        })
    };
    finger(TouchPhase::Down, y);
    finger(TouchPhase::Up, y);
    assert!(!is_in_tree(&mut ui, &to), "nobody saw it");
    assert!(is_row_in_view(&mut ui, "text 79"));
    let mut finger = |phase, y| {
        ui.event(WindowEvent::Touch {
            phase,
            x,
            y,
            time: 0,
        })
    };
    finger(TouchPhase::Down, y - 200);
    finger(TouchPhase::Moved, y - 100);
    finger(TouchPhase::Up, y);
    draw(&mut ui);
    assert!(!is_row_in_view(&mut ui, "text 79"), "it scrolls");
}

/// Whether a message that ends with this is in view. The buttons beside others may say the same.
pub(super) fn is_row_in_view(ui: &mut Ui, content: &str) -> bool {
    let is_it = |node: &Node| node.role == Role::ListItem && node.name.ends_with(content);
    walk(ui, is_it).is_some_and(|node| !node.offscreen)
}

/// Whether a row says what it answers, and then this.
fn has_line(ui: &mut Ui, quote: &str, content: &str) -> bool {
    walk(ui, |node| {
        let quoted = node.name.find(quote);
        let content = node.name.rfind(content);
        node.role == Role::ListItem && quoted.is_some_and(|at| content.is_some_and(|c| c > at))
    })
    .is_some()
}

#[test]
fn what_is_answered_can_be_taken_back_and_belongs_to_its_channel() {
    let l = &english();
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..7, false));
    push(&mut ui, &reply_button(l, 2));
    let second = of(l, Key::Replying, "ğ2", "text 2");
    // The button that takes it back is right before the composer, which gets the keys then.
    press(&mut ui, KeyName::Tab, true);
    assert_eq!(focused(&mut ui), cancel(&second));
    press(&mut ui, KeyName::Enter, false);
    assert!(!is_in_tree(&mut ui, &second));
    type_text(&mut ui, "bir");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(replies(&commands), [(3, "bir".to_owned(), 0)]);

    // The last one that was chosen counts.
    push(&mut ui, &reply_button(l, 2));
    push(&mut ui, &reply_button(l, 4));
    type_text(&mut ui, "iki");
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    let fourth = of(l, Key::Replying, "ğ1", "text 4");
    assert!(!is_in_tree(&mut ui, &fourth));
    // Taking back one is not taking back all.
    push(&mut ui, &reply_button(l, 5));
    push(&mut ui, &cancel(&of(l, Key::Replying, "ğ2", "text 5")));
    type_text(&mut ui, "üç");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, "#genel");
    hear(&mut ui, shown(3, 1..7, false));
    assert!(is_in_tree(&mut ui, &fourth));
    press(&mut ui, KeyName::Enter, false);
    let sent = replies(&commands);
    assert_eq!(sent, [(9, "üç".to_owned(), 0), (3, "iki".to_owned(), 4)]);

    // Nothing of it is left once the user is not in the channel any more.
    push(&mut ui, &reply_button(l, 4));
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    let both = vec![channel_of(3, "genel"), channel_of(9, "oyun")];
    hear(&mut ui, Event::Channels(both));
    push(&mut ui, "#genel");
    hear(&mut ui, shown(3, 1..7, false));
    assert!(!is_in_tree(&mut ui, &fourth));
    // Also if they looked at another one when they were taken out.
    push(&mut ui, &reply_button(l, 4));
    type_text(&mut ui, "dört");
    push(&mut ui, "#oyun");
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    let both = vec![channel_of(3, "genel"), channel_of(9, "oyun")];
    hear(&mut ui, Event::Channels(both));
    push(&mut ui, "#genel");
    hear(&mut ui, shown(3, 1..7, false));
    assert!(!is_in_tree(&mut ui, &fourth));
    assert_eq!(conversation(&ui).draft().text(), "");
    // A message that has just gone cannot be answered any more.
    say_to(&mut ui, conversation::Message::Reply(8));
    assert!(!is_in_tree(&mut ui, &l.tr(Key::AnswersDeleted)));
}

/// The text that was deleted is nowhere on the screen any more.
#[test]
fn a_message_that_is_deleted_is_not_quoted() {
    let l = &english();
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, channel_with(&[(1, 0), (2, 1), (4, 3)], false));
    let deleted = l.tr(Key::AnswersDeleted);
    assert!(has_line(
        &mut ui,
        &of(l, Key::Answers, "ğ1", "text 1"),
        "text 2"
    ));
    assert!(has_line(&mut ui, &deleted, "text 4"));
    let go = beside(l, Key::AnsweredGoToLabel, "text 1");
    assert_eq!(buttons(&tree(&mut ui), &go).len(), 1);

    push(&mut ui, &reply_button(l, 1));
    hear(&mut ui, gone(1));
    assert!(has_line(&mut ui, &deleted, "text 2"));
    assert!(names(&mut ui).iter().all(|name| !name.contains("text 1")));
    assert!(!has_button(&mut ui, &go));
    // Above the composer too. Who began to write can still send it.
    assert!(is_in_tree(&mut ui, &deleted));
    type_text(&mut ui, "olsun");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(replies(&commands), [(3, "olsun".to_owned(), 1)]);
}

#[test]
fn an_older_message_is_looked_up_when_the_user_wants_it() {
    let l = &english();
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let (older, deleted) = (l.tr(Key::AnswersOlder), l.tr(Key::AnswersDeleted));
    let show = |sequence: u64| beside(l, Key::AnsweredShowLabel, &format!("text {sequence}"));
    let channel = channel_with(&[(51, 7), (52, 7)], true);
    hear(&mut ui, channel.clone());
    commands.try_iter().count();
    ui.take_announcements();
    assert!(has_line(&mut ui, &older, "text 51"));
    // One that still waits cannot name the message that it stands above.
    let waits = Pending {
        reply_to: 7,
        ..pending(3, "bekliyor", State::Waiting)
    };
    hear(&mut ui, Event::Pending(vec![waits]));
    assert!(has_line(&mut ui, &older, "bekliyor"));
    assert!(!has_button(
        &mut ui,
        &beside(l, Key::AnsweredShowLabel, "bekliyor")
    ));
    hear(&mut ui, Event::Pending(Vec::new()));
    let ask = conversation::Message::LookUp(51, 7);
    say_to(&mut ui, ask.clone());
    assert_eq!(focused(&mut ui), reply_button(l, 51));
    // It is asked for once, for all that answer it.
    for sequence in [51, 52] {
        let there = buttons(&tree(&mut ui), &show(sequence));
        assert!(matches!(there[..], [(_, false)]), "{there:?}");
    }
    say_to(&mut ui, ask.clone());
    assert_eq!(looks(&commands), [7]);
    hear(&mut ui, looked_up(7, Some("en\neski")));
    let quote = of(l, Key::Answers, "ğ1", "en eski");
    assert!(has_line(&mut ui, &quote, "text 51"));
    assert!(has_line(&mut ui, &quote, "text 52"));
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&quote));
    assert!(!has_button(&mut ui, &show(51)));

    // Someone deletes it, while it is only there, and while it is on its way.
    hear(&mut ui, gone(7));
    assert!(has_line(&mut ui, &deleted, "text 51"));
    for answer in [Some("eski"), None] {
        hear(&mut ui, channel.clone());
        assert!(has_line(&mut ui, &older, "text 51"));
        say_to(&mut ui, ask.clone());
        assert_eq!(looks(&commands), [7]);
        if answer.is_some() {
            hear(&mut ui, gone(7));
        }
        hear(&mut ui, looked_up(7, answer));
        assert!(has_line(&mut ui, &deleted, "text 51"), "{answer:?}");
    }
    // What nobody waits for any more changes nothing.
    hear(&mut ui, channel);
    hear(&mut ui, looked_up(7, Some("eski")));
    assert!(has_line(&mut ui, &older, "text 51"));
    // Once the user has read back to it, the message itself counts.
    hear(
        &mut ui,
        Event::Older {
            channel_id: 3,
            messages: (1..51).map(written).collect(),
            older: None,
        },
    );
    assert!(has_line(
        &mut ui,
        &of(l, Key::Answers, "ğ1", "text 7"),
        "text 51"
    ));
}

#[test]
fn a_quote_leads_to_its_message() {
    let l = &english();
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let mut messages: Vec<_> = (1..101).map(|sequence| (sequence, 0)).collect();
    messages[99].1 = 30;
    hear(&mut ui, channel_with(&messages, false));
    assert!(!is_row_in_view(&mut ui, "text 30"));
    let go = beside(l, Key::AnsweredGoToLabel, "text 30");
    push(&mut ui, &go);
    assert!(is_row_in_view(&mut ui, "text 30"));
    // The button that had the keys is out of view.
    assert_eq!(focused(&mut ui), reply_button(l, 30));
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "o zaman");
    assert_eq!(conversation(&ui).draft().text(), "o zaman");
    assert!(is_row_in_view(&mut ui, "text 30"));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(replies(&commands), [(3, "o zaman".to_owned(), 30)]);
    assert!(is_row_in_view(&mut ui, "text 100"), "sending shows the end");

    // The keys go on from that message.
    push(&mut ui, &go);
    press(&mut ui, KeyName::Tab, true);
    assert!(focused(&mut ui).ends_with("text 30"));
    press(&mut ui, KeyName::ArrowDown, false);
    assert!(focused(&mut ui).ends_with("text 31"));

    // Whoever comes back from somewhere else is at the end again.
    let people = l.tr(Key::PeopleOpen);
    push(&mut ui, &people);
    push(&mut ui, &l.tr(Key::PageClose));
    assert!(is_row_in_view(&mut ui, "text 100"));
    push(&mut ui, &go);
    hear(
        &mut ui,
        Event::Pending(vec![pending(9, "x", State::Waiting)]),
    );
    ui.update(Message::SignOut);
    draw(&mut ui);
    ui.update(Message::Stay);
    draw(&mut ui);
    assert!(is_row_in_view(&mut ui, "text 100"));

    // If the messages are others by the time that the keys would go to one, they do not.
    ui.update(Message::Conversation(conversation::Message::GoTo(50)));
    ui.update(Message::Backend(Event::NewLogs));
    hear(&mut ui, shown(3, 0..0, true));
    let older = Event::Older {
        channel_id: 3,
        messages: (1..51).map(written).collect(),
        older: None,
    };
    hear(&mut ui, older);
    assert!(is_row_in_view(&mut ui, "text 50"));
    assert_ne!(focused(&mut ui), reply_button(l, 50));
}

/// It is the oldest one that is here, and others have been deleted at the top before.
#[test]
fn what_is_deleted_at_the_top_is_not_older() {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let messages = [(31, 0), (33, 31), (34, 32), (35, 30)];
    hear(&mut ui, channel_with(&messages, true));
    hear(&mut ui, gone(31));
    let (older, deleted) = (l.tr(Key::AnswersOlder), l.tr(Key::AnswersDeleted));
    assert!(has_line(&mut ui, &deleted, "text 33"));
    assert!(has_line(&mut ui, &deleted, "text 34"));
    assert!(has_line(&mut ui, &older, "text 35"));
}

#[test]
fn what_nobody_waits_for_any_more_is_not_said() {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let channel = channel_with(&[(51, 7), (52, 8)], true);
    hear(&mut ui, channel.clone());
    say_to(&mut ui, conversation::Message::LookUp(51, 7));
    ui.take_announcements();
    // It is from another channel.
    let mut other = looked_up(7, Some("başka"));
    if let Event::LookedUp { channel_id, .. } = &mut other {
        *channel_id = 9;
    }
    hear(&mut ui, other);
    assert!(has_line(&mut ui, &l.tr(Key::AnswersOlder), "text 51"));
    // The user has gone on to another page, and finds it when they come back.
    push(&mut ui, &l.tr(Key::PeopleOpen));
    ui.take_announcements();
    hear(&mut ui, looked_up(7, Some("eski")));
    assert_eq!(ui.take_announcements(), [""; 0]);
    push(&mut ui, &l.tr(Key::PageClose));
    let quote = of(l, Key::Answers, "ğ1", "eski");
    assert!(has_line(&mut ui, &quote, "text 51"));
    // The message itself has come meanwhile.
    say_to(&mut ui, conversation::Message::LookUp(52, 8));
    let older = Event::Older {
        channel_id: 3,
        messages: (1..51).map(written).collect(),
        older: None,
    };
    hear(&mut ui, older);
    ui.take_announcements();
    hear(&mut ui, looked_up(8, Some("eski")));
    assert_eq!(ui.take_announcements(), [""; 0]);
}

#[test]
fn a_draft_that_comes_back_still_answers_its_message() {
    let l = &english();
    let not_taken = |reply_to| {
        Event::NotTaken(
            Draft {
                channel_id: 3,
                content: "uzun".to_owned(),
                reply_to,
                logs: 0,
                files: Vec::new(),
            },
            Refusal::Other,
        )
    };
    let bar = |sequence: u64| {
        let author = format!("ğ{}", sequence % 3);
        of(l, Key::Replying, &author, &format!("text {sequence}"))
    };
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..7, false));
    hear(&mut ui, not_taken(0));
    assert!(!is_in_tree(&mut ui, &l.tr(Key::AnswersDeleted)));
    push(&mut ui, &reply_button(l, 2));
    // The one that the user has chosen meanwhile counts.
    hear(&mut ui, not_taken(4));
    assert!(is_in_tree(&mut ui, &bar(2)));
    push(&mut ui, &cancel(&bar(2)));
    hear(&mut ui, not_taken(4));
    assert!(is_in_tree(&mut ui, &bar(4)));

    // One that is too long for the server does not even leave.
    type_text(&mut ui, &"x".repeat(200));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(replies(&commands), []);
    assert!(is_in_tree(&mut ui, &bar(4)));

    // In other logs that number may be another message.
    hear(&mut ui, Event::NewLogs);
    assert!(!is_in_tree(&mut ui, &bar(4)));
    // The thread with the session may not know yet that the user has heard of them.
    say_to(&mut ui, conversation::Message::Edit(Action::SelectAll));
    type_text(&mut ui, "son");
    press(&mut ui, KeyName::Enter, false);
    let logs = commands.try_iter().find_map(|command| match command {
        Command::Send(draft) => Some(draft.logs),
        _ => None,
    });
    assert_eq!(logs, Some(1));
}

#[test]
fn a_quote_is_one_line_and_no_more_than_a_beginning() {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let long = format!("  a\r\n\tb{}", "ğ".repeat(100));
    let first = HistoryMessage {
        content: long,
        author_name: String::new(),
        ..written(1)
    };
    hear(
        &mut ui,
        Event::Shown {
            channel_id: 3,
            messages: vec![first, answers(2, 1)],
            older: None,
        },
    );
    let author = l.tr_args(Key::AuthorUnknown, &duydas_i18n::args!(number = "1"));
    let start = format!("a   b{}…", "ğ".repeat(75));
    let quote = of(l, Key::Answers, &author, &start);
    assert!(has_line(&mut ui, &quote, "text 2"));
    // Above the composer there is less room.
    say_to(&mut ui, conversation::Message::Reply(1));
    let start = format!("a   b{}…", "ğ".repeat(35));
    assert!(is_seen(&mut ui, &of(l, Key::Replying, &author, &start)));
}

/// Someone who has just agreed that message 99 is deleted, and the answer to that.
fn deleting() -> (Ui, impl Fn(&mut Ui, Result<Managed, Unmanaged>)) {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, ALL);
    let messages: Vec<_> = (1..101)
        .map(|n| (n, if n == 100 { 30 } else { 0 }))
        .collect();
    hear(&mut ui, channel_with(&messages, false));
    push(&mut ui, &beside(l, Key::MessageDeleteLabel, "text 99"));
    push(&mut ui, &l.tr(Key::MessageDelete));
    let what = Manage::DeleteMessage {
        channel_id: 3,
        sequence: 99,
    };
    (ui, move |ui, how| answer(ui, what.clone(), how))
}

#[test]
fn a_late_answer_does_not_take_the_keys_from_what_the_user_went_on_to() {
    let l = &english();
    for answer in [Ok(Managed::Done), Err(Unmanaged::NotAllowed)] {
        let (mut ui, hears) = deleting();
        push(&mut ui, &reply_button(l, 98));
        let composer = focused(&mut ui);
        assert!(composer.contains("#genel"), "{composer}");
        hears(&mut ui, answer.clone());
        assert_eq!(focused(&mut ui), composer);

        let (mut ui, hears) = deleting();
        push(&mut ui, &beside(l, Key::AnsweredGoToLabel, "text 30"));
        assert_eq!(focused(&mut ui), reply_button(l, 30));
        hears(&mut ui, answer);
        assert_eq!(focused(&mut ui), reply_button(l, 30));
        // Nor when the message comes into view that it was about.
        press(&mut ui, KeyName::Tab, true);
        press(&mut ui, KeyName::End, false);
        let row = focused(&mut ui);
        assert!(row.ends_with("text 100"), "{row}");
    }
}

/// It is where the arrow keys go on.
#[test]
fn the_list_has_the_keys_when_someone_deletes_what_had_them() {
    let l = &english();
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(
        &mut ui,
        channel_with(&[(1, 0), (2, 0), (3, 2), (4, 1)], false),
    );
    let go = beside(l, Key::AnsweredGoToLabel, "text 2");
    say_to(&mut ui, conversation::Message::GoTo(3));
    press(&mut ui, KeyName::Tab, false);
    assert_eq!(focused(&mut ui), go);
    hear(&mut ui, gone(2));
    let row = focused(&mut ui);
    assert!(row.ends_with("text 3"), "{row}");

    // The message itself goes away: the next one is where the user is then.
    push(&mut ui, &beside(l, Key::AnsweredGoToLabel, "text 1"));
    assert_eq!(focused(&mut ui), reply_button(l, 1));
    hear(&mut ui, gone(1));
    let row = focused(&mut ui);
    assert!(row.ends_with("text 3"), "{row}");
}

#[test]
fn a_long_name_leaves_room_for_the_buttons_and_the_messages() {
    for locale in UiLocale::SHIPPED {
        let l = &Localizer::new(locale);
        let (mut ui, _commands) = start(locale, SIZES[1], 1.0);
        permit(&mut ui, ALL);
        let bounds = [2, 32].map(|length| {
            let message = HistoryMessage {
                author_name: "m".repeat(length),
                ..written(2)
            };
            let event = Event::Shown {
                channel_id: 3,
                messages: vec![message],
                older: None,
            };
            hear(&mut ui, event);
            let delete = beside(l, Key::MessageDeleteLabel, "text 2");
            let sizes = [reply_button(l, 2), delete].map(|name| {
                let node = in_tree(&mut ui, &name);
                assert!(!node.offscreen, "{locale:?} {name}");
                (node.bounds.width, node.bounds.height)
            });
            push(&mut ui, &reply_button(l, 2));
            let history = in_tree(&mut ui, &l.tr(Key::MessageHistory)).bounds;
            // The name is cut there.
            let author = if length > 16 {
                format!("{}…", "m".repeat(16))
            } else {
                "m".repeat(length)
            };
            let bar = of(l, Key::Replying, &author, "text 2");
            let bar = duydas_i18n::args!(question = bar.as_str());
            push(&mut ui, &l.tr_args(Key::CancelAsked, &bar));
            (sizes, history.height)
        });
        assert_eq!(bounds[0].0, bounds[1].0, "{locale:?}");
        assert!(bounds[1].1 >= 200, "{locale:?} {bounds:?}");
    }
}
