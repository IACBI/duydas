//! Deleting messages, removing people and banning them, and the record.

use std::time::{Duration, Instant};

use duydas_proto::requests::{Act, Ban, Bans, Entry, Record};

use super::*;

const MESSAGES: Permissions = Permissions::MANAGE_MESSAGES;
const KICK: Permissions = Permissions::KICK_MEMBERS;
const BAN: Permissions = Permissions::BAN_MEMBERS;

fn delete(sequence: u64) -> Manage {
    Manage::DeleteMessage {
        channel_id: 3,
        sequence,
    }
}

/// What a screen reader calls the button on one of the messages of [`shown`].
fn delete_button(sequence: u64) -> String {
    let start = format!("text {sequence}");
    let start = duydas_i18n::args!(start = start.as_str());
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::MessageDeleteLabel, &start)
}

/// Someone with these permissions, and messages of three people. Each third one is of the user.
fn at_messages(permissions: Permissions) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, permissions);
    hear(&mut ui, shown(3, 1..7, false));
    ui.take_announcements();
    asked(&commands);
    (ui, commands)
}

fn insert(text: &str) -> Action {
    Action::Insert(text.to_owned())
}

fn out_of_server(user_id: u64, name: &str) -> Manage {
    let name = name.to_owned();
    Manage::RemoveUser { user_id, name }
}

fn ban(user_id: u64, name: &str) -> Manage {
    let name = name.to_owned();
    Manage::Ban { user_id, name }
}

fn let_back(user_id: u64, name: &str) -> Manage {
    let name = name.to_owned();
    Manage::LetBack { user_id, name }
}

/// Those in the channel, seen by someone with these permissions.
fn at_people(permissions: Permissions) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = at_with(Page::People, permissions);
    let who = people(&[(1, "ada"), (2, "bora"), (4, "cem")]);
    answer(&mut ui, Manage::Members(3), Ok(who));
    asked(&commands);
    (ui, commands)
}

fn bans(names: &[(u64, &str, &str)], more: bool) -> Result<Managed, Unmanaged> {
    let ban = |&(user_id, name, by): &(u64, &str, &str)| Ban {
        user_id,
        name: name.to_owned(),
        // Noon, so that it is the same day in most time zones.
        at_ms: 1_798_804_800_000,
        by: by.to_owned(),
    };
    let bans = names.iter().map(ban).collect();
    Ok(Managed::Bans(Bans { bans, more }))
}

fn entry(id: u64, act: Act) -> Entry {
    Entry {
        id,
        at_ms: 1_798_804_800_000,
        by: "ada".to_owned(),
        act,
        user_id: 2,
        name: "bora".to_owned(),
        channel_name: "genel".to_owned(),
        role_name: "davetçi".to_owned(),
        ..Entry::default()
    }
}

fn record(ids: impl IntoIterator<Item = u64>, more: bool) -> Result<Managed, Unmanaged> {
    let entries = ids.into_iter().map(|id| entry(id, Act::BANNED)).collect();
    Ok(Managed::Record(Record { entries, more }))
}

#[test]
fn a_message_can_be_deleted_by_its_author_and_by_those_who_may() {
    let offered = |ui: &mut Ui| {
        let offered = (1..7).filter(|&sequence| has_button(ui, &delete_button(sequence)));
        offered.collect::<Vec<_>>()
    };
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..7, false));
    assert_eq!(offered(&mut ui), [0; 0], "the app does not know who it is");
    for (permissions, may) in [
        (Permissions::empty(), vec![1, 4]),
        (KICK | BAN, vec![1, 4]),
        (MESSAGES, vec![1, 2, 3, 4, 5, 6]),
        (ALL, vec![1, 2, 3, 4, 5, 6]),
    ] {
        permit(&mut ui, permissions);
        assert_eq!(offered(&mut ui), may, "{permissions:?}");
    }
    // What a row is called does not say it, as it is the same in all of them.
    let is_called = |ui: &mut Ui, end: &str| {
        walk(ui, |node| {
            node.role == Role::ListItem && node.name.ends_with(end)
        })
        .is_some()
    };
    assert!(is_called(&mut ui, "text 2"));
    let row = walk(&mut ui, |node| {
        node.role == Role::ListItem && node.name.ends_with("text 2")
    });
    assert!(
        !row.expect("a row")
            .name
            .contains(&words(Key::MessageDelete))
    );
    // What the server does not have yet is not there to be deleted.
    hear(
        &mut ui,
        Event::Pending(vec![pending(3, "text 9", State::Waiting)]),
    );
    assert!(!has_button(&mut ui, &delete_button(9)));
}

#[test]
fn a_message_is_deleted_only_after_a_question() {
    let (mut ui, commands) = at_messages(MESSAGES);
    let ask = words(Key::MessageDeleteAsk);
    push(&mut ui, &delete_button(2));
    assert_eq!(focused(&mut ui), cancel(&ask));
    push(&mut ui, &cancel(&ask));
    assert_eq!(focused(&mut ui), delete_button(2));
    assert!(!is_in_tree(&mut ui, &cancel(&ask)));
    assert_eq!(asked(&commands), []);

    push(&mut ui, &delete_button(2));
    push(&mut ui, &words(Key::MessageDelete));
    assert_eq!(asked(&commands), [delete(2)]);
    // Nothing else is changed until the answer is there.
    let more = buttons(&tree(&mut ui), &delete_button(3));
    assert!(matches!(more[..], [(_, false)]), "{more:?}");
    answer(&mut ui, delete(2), Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), [words(Key::MessageDeleted)]);
    let left = ["text 1", "text 3", "text 4", "text 5", "text 6"];
    assert_eq!(rows(&ui), left);
    // The next key is for the next message.
    type_text(&mut ui, "tamam");
    assert_eq!(conversation(&ui).draft().text(), "tamam");
    // The live connection tells of it too.
    let gone = |sequence| Event::Deleted {
        channel_id: 3,
        sequence,
    };
    hear(&mut ui, gone(2));
    assert_eq!(rows(&ui), left);

    // One that did not work stays, with the reason.
    push(&mut ui, &delete_button(3));
    push(&mut ui, &words(Key::MessageDelete));
    answer(&mut ui, delete(3), Err(Unmanaged::NotAllowed));
    let why = words(Key::MessageDeleteNotAllowed);
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&why));
    assert!(is_in_tree(&mut ui, &why));
    assert_eq!(focused(&mut ui), delete_button(3));
    assert_eq!(rows(&ui), left);
}

#[test]
fn a_question_about_a_message_goes_with_it() {
    let ask = words(Key::MessageDeleteAsk);
    let gone = |sequence| Event::Deleted {
        channel_id: 3,
        sequence,
    };
    let me = |permissions: Permissions| {
        Event::Me(Me {
            user_id: 1,
            name: "ada".to_owned(),
            permissions: permissions.bits(),
            has_authenticator: false,
        })
    };
    for (event, stays) in [
        (gone(2), false),
        (gone(3), true),
        (shown(3, 4..9, true), false),
        (shown(3, 1..9, true), true),
        (me(Permissions::empty()), false),
        (me(ALL), true),
        (message(3, 7, None), true),
    ] {
        let (mut ui, commands) = at_messages(MESSAGES);
        push(&mut ui, &delete_button(2));
        hear(&mut ui, event.clone());
        assert_eq!(is_in_tree(&mut ui, &cancel(&ask)), stays, "{event:?}");
        type_text(&mut ui, "a");
        let typed = if stays { "" } else { "a" };
        assert_eq!(conversation(&ui).draft().text(), typed, "{event:?}");
        assert_eq!(asked(&commands), [], "{event:?}");
    }
    // Once it is gone, nothing that comes later has to do with it.
    let (mut ui, _commands) = at_messages(MESSAGES);
    push(&mut ui, &delete_button(2));
    hear(&mut ui, gone(2));
    press(&mut ui, KeyName::Tab, true);
    let there = focused(&mut ui);
    hear(&mut ui, message(3, 7, None));
    assert_eq!(focused(&mut ui), there);
    // It is about this channel, and about the messages.
    let (mut ui, _commands) = at_messages(MESSAGES);
    push(&mut ui, &delete_button(2));
    push(&mut ui, "#oyun");
    push(&mut ui, "#genel");
    hear(&mut ui, shown(3, 1..7, false));
    assert!(!is_in_tree(&mut ui, &cancel(&ask)));
    push(&mut ui, &delete_button(2));
    open_page(&mut ui, Page::People);
    answer(&mut ui, Manage::Members(3), Ok(people(&[(2, "bora")])));
    push(&mut ui, &words(Key::PageClose));
    assert!(!is_in_tree(&mut ui, &cancel(&ask)));
}

/// Nobody has read by then what the button does that came to where the first click was.
#[test]
fn a_double_click_does_not_answer_the_question_it_brings() {
    let of = |key: Key| named(key, "bora");
    let people_page = |size, own| {
        let (mut ui, commands) = start(UiLocale::SHIPPED[0], size, 1.0);
        permit(&mut ui, own);
        open_page(&mut ui, Page::People);
        let who = people(&[(1, "ada"), (2, "bora"), (4, "cem")]);
        answer(&mut ui, Manage::Members(3), Ok(who));
        asked(&commands);
        (ui, commands)
    };
    // On a very busy computer the two can be too far apart to be one.
    let double_click = |size, own, before: &[&str], name: &str| loop {
        let (mut ui, commands) = people_page(size, own);
        for before in before {
            push(&mut ui, before);
        }
        let point = middle(&mut ui, name);
        let begun = Instant::now();
        click(&mut ui, point);
        click(&mut ui, point);
        if begun.elapsed() < Duration::from_millis(400) {
            break (ui, commands);
        }
    };
    let choose = of(Key::PersonRemoveLabel);
    let (server, ban) = (words(Key::PersonOutOfServer), words(Key::PersonBan));
    for size in SIZES {
        for (own, first) in [
            (KICK | BAN, &choose),
            (ALL, &choose),
            (KICK, &of(Key::PersonOutOfServerLabel)),
            (BAN, &of(Key::PersonBanLabel)),
        ] {
            let (_, commands) = double_click(size, own, &[], first);
            assert_eq!(asked(&commands), [], "{size:?} {own:?} {first}");
        }
        for own in [KICK | BAN, ALL] {
            for (verb, ask) in [
                (&server, Key::PersonOutOfServerAsk),
                (&ban, Key::PersonBanAsk),
            ] {
                let (mut ui, commands) = double_click(size, own, &[&choose], verb);
                assert_eq!(asked(&commands), [], "{size:?} {own:?} {verb}");
                assert!(has_row(&mut ui, &of(ask)), "{size:?} {own:?} {verb}");
                // Nor does the next Enter answer it.
                press(&mut ui, KeyName::Enter, false);
                assert_eq!(asked(&commands), [], "{size:?} {own:?} {verb}");
                // Whoever has read it can click it.
                let (mut ui, commands) = people_page(size, own);
                push(&mut ui, &choose);
                push(&mut ui, verb);
                let point = middle(&mut ui, verb);
                click(&mut ui, point);
                assert_eq!(asked(&commands).len(), 1, "{size:?} {own:?} {verb}");
            }
        }
    }
}

/// At the smallest size of the window they are as wide as at a large one, in each language.
#[test]
fn all_buttons_of_a_question_can_be_seen() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let bora = duydas_i18n::args!(name = "bora");
        let cancel = |ask: String| {
            let question = duydas_i18n::args!(question = ask.as_str());
            l.tr_args(Key::CancelAsked, &question)
        };
        let widths = SIZES.map(|size| {
            let (mut ui, _commands) = start(locale, size, 1.0);
            permit(&mut ui, ALL);
            let mut widths = Vec::new();
            let mut look = |ui: &mut Ui, names: &[String]| {
                for name in names {
                    let node = in_tree(ui, name);
                    let end = node.bounds.x + node.bounds.width.cast_signed();
                    assert!(!node.offscreen, "{locale:?} {size:?} {name}");
                    assert!(end < size.0.cast_signed(), "{locale:?} {size:?} {name}");
                    widths.push((name.clone(), node.bounds.width));
                }
            };
            hear(&mut ui, shown(3, 1..7, false));
            let text_6 = duydas_i18n::args!(start = "text 6");
            push(&mut ui, &l.tr_args(Key::MessageDeleteLabel, &text_6));
            let asked = cancel(l.tr(Key::MessageDeleteAsk));
            look(&mut ui, &[l.tr(Key::MessageDelete), asked]);
            open_page(&mut ui, Page::People);
            answer(&mut ui, Manage::Members(3), Ok(people(&[(2, "bora")])));
            push(&mut ui, &l.tr_args(Key::PersonRemoveLabel, &bora));
            let mut names = Vec::from(
                [
                    Key::PersonOutOfChannel,
                    Key::PersonOutOfServer,
                    Key::PersonBan,
                ]
                .map(|key| l.tr(key)),
            );
            names.push(cancel(l.tr_args(Key::PersonChoose, &bora)));
            look(&mut ui, &names);
            push(&mut ui, &l.tr(Key::PersonBan));
            let asked = cancel(l.tr_args(Key::PersonBanAsk, &bora));
            look(&mut ui, &[l.tr(Key::PersonBan), asked]);
            widths
        });
        assert_eq!(widths[0], widths[1], "{locale:?}");
    }
}

/// The rows below it move, although the messages are the same.
#[test]
fn a_question_has_room_between_the_messages() {
    let (mut ui, _commands) = at_messages(ALL);
    push(&mut ui, &delete_button(2));
    let ask = in_tree(&mut ui, &cancel(&words(Key::MessageDeleteAsk))).bounds;
    let next = in_tree(&mut ui, &delete_button(3)).bounds;
    assert!(
        ask.y + ask.height.cast_signed() < next.y,
        "{ask:?} {next:?}"
    );
}

/// A page was closed before its list was there.
#[test]
fn a_late_list_leaves_the_question_about_a_message() {
    let ask = words(Key::MessageDeleteAsk);
    for (page, list, came) in [
        (Page::Bans, Manage::Bans, bans(&[], false)),
        (Page::Record, Manage::Record(None), record([1], false)),
        (Page::People, Manage::Members(3), Ok(people(&[]))),
        (Page::Invites, Manage::Invites, Err(Unmanaged::Unreachable)),
        (Page::Roles, Manage::Roles, Err(Unmanaged::Unreachable)),
    ] {
        let (mut ui, _commands) = at_messages(ALL);
        open_page(&mut ui, page);
        push(&mut ui, &words(Key::PageClose));
        push(&mut ui, &delete_button(2));
        answer(&mut ui, list, came);
        assert!(is_in_tree(&mut ui, &cancel(&ask)), "{page:?}");
        assert_eq!(focused(&mut ui), cancel(&ask), "{page:?}");
    }
}

/// Messages and people have small numbers, and the same ones in each channel.
#[test]
fn the_keys_do_not_go_to_a_button_of_the_same_number() {
    let (mut ui, _commands) = at_messages(ALL);
    push(&mut ui, &delete_button(2));
    push(&mut ui, &cancel(&words(Key::MessageDeleteAsk)));
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    assert!(has_button(&mut ui, &delete_button(2)));
    type_text(&mut ui, "a ");
    assert_eq!(conversation(&ui).draft().text(), "a ");

    let (mut ui, _commands) = at_people(ALL);
    hear(&mut ui, shown(3, 4..7, true));
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    push(&mut ui, &cancel(&named(Key::PersonChoose, "bora")));
    push(&mut ui, &words(Key::PageClose));
    hear(&mut ui, shown(3, 1..7, false));
    type_text(&mut ui, "a");
    assert_eq!(conversation(&ui).draft().text(), "a");
}

/// The answer can take long, and the user has gone on.
#[test]
fn an_answer_does_not_take_the_keys_from_whoever_types() {
    let (mut ui, _commands) = at_messages(ALL);
    push(&mut ui, &delete_button(2));
    push(&mut ui, &words(Key::MessageDelete));
    say_to(&mut ui, conversation::Message::Edit(insert("a")));
    // The message has another name once the question is gone.
    let before = tree(&mut ui).focus();
    assert!(before.is_some());
    answer(&mut ui, delete(2), Err(Unmanaged::Unreachable));
    assert_eq!(tree(&mut ui).focus(), before);
    assert_ne!(focused(&mut ui), delete_button(2));

    let (mut ui, _commands) = at_people(ALL);
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    push(&mut ui, &words(Key::PersonBan));
    push(&mut ui, &words(Key::PersonBan));
    let typed = manage::Message::Person(insert("c"));
    say_to(&mut ui, conversation::Message::Manage(typed));
    type_text(&mut ui, "e");
    let before = focused(&mut ui);
    assert_ne!(
        before,
        words(Key::PersonName),
        "nothing has the keys but the page"
    );
    answer(&mut ui, ban(2, "bora"), Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), before);

    // Whoever typed while they were asked is not typing any more.
    let (mut ui, commands) = at_messages(ALL);
    push(&mut ui, &delete_button(2));
    say_to(&mut ui, conversation::Message::Edit(insert("a")));
    push(&mut ui, &words(Key::MessageDelete));
    assert_eq!(asked(&commands), [delete(2)]);
    answer(&mut ui, delete(2), Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), delete_button(2));
    let (mut ui, _commands) = at_people(ALL);
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    push(&mut ui, &words(Key::PersonBan));
    let typed = manage::Message::Person(insert("c"));
    say_to(&mut ui, conversation::Message::Manage(typed));
    push(&mut ui, &words(Key::PersonBan));
    answer(&mut ui, ban(2, "bora"), Err(Unmanaged::Unreachable));
    let button = named(Key::PersonRemoveLabel, "bora");
    assert_eq!(focused(&mut ui), button);

    // Whoever may only ban has no field on that page.
    let (mut ui, _commands) = at_people(KICK | BAN);
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    push(&mut ui, &words(Key::PersonBan));
    push(&mut ui, &words(Key::PersonBan));
    answer(&mut ui, ban(2, "bora"), Ok(Managed::Done));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
}

/// With the keys the way from the messages to the composer is one step, and from a message its
/// buttons are the next ones.
#[test]
fn the_buttons_on_messages_are_not_in_the_way() {
    let (mut ui, _commands) = at_messages(ALL);
    let back = |ui: &mut Ui| {
        press(ui, KeyName::Tab, true);
        focused(ui)
    };
    assert_eq!(back(&mut ui), words(Key::MessageHistory));
    press(&mut ui, KeyName::End, false);
    assert!(focused(&mut ui).ends_with("text 6"));
    press(&mut ui, KeyName::ArrowUp, false);
    tab(&mut ui);
    let start = duydas_i18n::args!(start = "text 5");
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    for button in [Key::MessageReplyLabel, Key::MessageReactLabel] {
        assert_eq!(focused(&mut ui), l.tr_args(button, &start));
        tab(&mut ui);
    }
    assert_eq!(focused(&mut ui), delete_button(5));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), cancel(&words(Key::MessageDeleteAsk)));
    // It asks for one thing at a time.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), delete_button(5));
}

#[test]
fn what_is_offered_next_to_a_person_is_what_one_may_do() {
    let chooses = named(Key::PersonChoose, "bora");
    let remove_label = named(Key::PersonRemoveLabel, "bora");
    let channels = Permissions::MANAGE_CHANNELS;
    let kick_label = named(Key::PersonOutOfServerLabel, "bora");
    let ban_label = named(Key::PersonBanLabel, "bora");
    let [out, server, off] = [
        named(Key::PersonRemoveAsk, "bora"),
        named(Key::PersonOutOfServerAsk, "bora"),
        named(Key::PersonBanAsk, "bora"),
    ];
    for (own, button, question, verb) in [
        (channels, &remove_label, &out, Key::PersonRemove),
        (KICK, &kick_label, &server, Key::PersonOutOfServer),
        (BAN, &ban_label, &off, Key::PersonBan),
    ] {
        let (mut ui, commands) = at_people(own);
        push(&mut ui, button);
        assert_eq!(focused(&mut ui), cancel(question), "{own:?}");
        push(&mut ui, &words(verb));
        assert_eq!(asked(&commands).len(), 1, "{own:?}");
    }
    for (own, choices) in [
        (channels | KICK, [true, true, false]),
        (channels | BAN, [true, false, true]),
        (KICK | BAN, [false, true, true]),
        (ALL, [true, true, true]),
    ] {
        let (mut ui, _commands) = at_people(own);
        push(&mut ui, &remove_label);
        assert_eq!(focused(&mut ui), cancel(&chooses));
        let offered = [
            Key::PersonOutOfChannel,
            Key::PersonOutOfServer,
            Key::PersonBan,
        ];
        let offered = offered.map(|key| has_button(&mut ui, &words(key)));
        assert_eq!(offered, choices, "{own:?}");
    }
    // Nobody does it to themselves, and without a permission there is nothing to do.
    let (mut ui, _commands) = at_people(KICK | BAN);
    assert!(!has_button(&mut ui, &named(Key::PersonRemoveLabel, "ada")));
    assert!(has_button(&mut ui, &words(Key::ChannelLeave)));
    let (mut ui, _commands) = at_people(MESSAGES);
    assert!(!has_button(&mut ui, &remove_label));
}

#[test]
fn someone_is_banned_only_after_two_questions() {
    for (verb, ask, request, done) in [
        (
            Key::PersonOutOfServer,
            Key::PersonOutOfServerAsk,
            out_of_server(2, "bora"),
            Key::PersonOutOfServerDone,
        ),
        (
            Key::PersonBan,
            Key::PersonBanAsk,
            ban(2, "bora"),
            Key::PersonBanned,
        ),
    ] {
        let (mut ui, commands) = at_people(ALL);
        let begin = named(Key::PersonRemoveLabel, "bora");
        push(&mut ui, &begin);
        push(&mut ui, &words(verb));
        assert_eq!(asked(&commands), []);
        let question = named(ask, "bora");
        assert!(has_row(&mut ui, &question));
        assert_eq!(focused(&mut ui), cancel(&question));
        // Whoever cancels begins anew the next time.
        push(&mut ui, &cancel(&question));
        assert_eq!(focused(&mut ui), begin);
        push(&mut ui, &begin);
        assert!(has_row(&mut ui, &named(Key::PersonChoose, "bora")));
        push(&mut ui, &words(verb));
        push(&mut ui, &words(verb));
        assert_eq!(asked(&commands), std::slice::from_ref(&request));

        answer(&mut ui, request.clone(), Err(Unmanaged::NotAllowed));
        let no = named(Key::PersonServerNotAllowed, "bora");
        assert_eq!(ui.take_announcements(), [no]);
        assert_eq!(focused(&mut ui), begin);
        assert_eq!(asked(&commands), [Manage::Members(3)]);

        push(&mut ui, &begin);
        push(&mut ui, &words(verb));
        push(&mut ui, &words(verb));
        asked(&commands);
        answer(&mut ui, request, Ok(Managed::Done));
        assert_eq!(ui.take_announcements(), [named(done, "bora")]);
        assert!(!has_button(&mut ui, &begin));
        assert!(has_row(&mut ui, "cem"));
        assert_eq!(focused(&mut ui), words(Key::PersonName));
        assert_eq!(asked(&commands), [Manage::Members(3)]);
        // The next one is asked about from the beginning.
        push(&mut ui, &named(Key::PersonRemoveLabel, "cem"));
        assert!(has_row(&mut ui, &named(Key::PersonChoose, "cem")));
    }
}

/// The question would offer what is not allowed any more.
#[test]
fn a_choice_does_not_outlast_the_permission() {
    let begin = named(Key::PersonRemoveLabel, "bora");
    let question = cancel(&named(Key::PersonChoose, "bora"));
    for (now, stays) in [
        (KICK | Permissions::MANAGE_CHANNELS, false),
        (Permissions::empty(), false),
        (KICK | BAN | MESSAGES | Permissions::MANAGE_CHANNELS, true),
    ] {
        let (mut ui, _commands) = at_people(KICK | BAN | Permissions::MANAGE_CHANNELS);
        push(&mut ui, &begin);
        permit(&mut ui, now);
        assert_eq!(is_in_tree(&mut ui, &question), stays, "{now:?}");
        let place = if stays {
            question.clone()
        } else {
            words(Key::PageClose)
        };
        assert_eq!(focused(&mut ui), place, "{now:?}");
    }
    // The question about oneself has nothing to do with that.
    let (mut ui, _commands) = at_people(KICK | BAN);
    push(&mut ui, &words(Key::ChannelLeave));
    permit(&mut ui, KICK);
    assert!(is_in_tree(&mut ui, &cancel(&words(Key::ChannelLeaveAsk))));
}

#[test]
fn whoever_is_banned_can_be_let_back() {
    let (mut ui, commands) = at_with(Page::Bans, BAN);
    assert_eq!(asked(&commands), [Manage::Bans]);
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    let who = [(2, "bora", "ada"), (4, "cem", "")];
    answer(&mut ui, Manage::Bans, bans(&who, false));
    assert!(!is_in_tree(&mut ui, &words(Key::BansMore)));
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let date = l.format_date(2027, 1, 1).expect("a date");
    let by = duydas_i18n::args!(name = "ada", date = date.as_str());
    let by = l.tr_args(Key::BanBy, &by);
    assert!(
        has_row(&mut ui, &format!("bora {by}")),
        "{:?}",
        names(&mut ui)
    );
    let by = l.tr_args(
        Key::BanByOperator,
        &duydas_i18n::args!(date = date.as_str()),
    );
    assert!(has_row(&mut ui, &format!("cem {by}")));

    let begin = named(Key::BanLiftLabel, "bora");
    let question = named(Key::BanLiftAsk, "bora");
    push(&mut ui, &begin);
    assert_eq!(focused(&mut ui), cancel(&question));
    push(&mut ui, &cancel(&question));
    assert_eq!(focused(&mut ui), begin);
    push(&mut ui, &begin);
    push(&mut ui, &words(Key::BanLift));
    assert_eq!(asked(&commands), [let_back(2, "bora")]);
    answer(&mut ui, let_back(2, "bora"), Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), [named(Key::BanLifted, "bora")]);
    assert_eq!(asked(&commands), [Manage::Bans]);
    assert!(!has_button(&mut ui, &begin));
    assert_eq!(focused(&mut ui), words(Key::PageClose));

    // Someone else was faster.
    push(&mut ui, &named(Key::BanLiftLabel, "cem"));
    answer(&mut ui, Manage::Bans, bans(&[], false));
    assert!(is_in_tree(&mut ui, &words(Key::BansNone)));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    answer(&mut ui, Manage::Bans, bans(&who, true));
    assert!(is_in_tree(&mut ui, &words(Key::BansMore)));
}

#[test]
fn the_record_is_read_page_by_page() {
    let (mut ui, commands) = at_with(Page::Record, ALL);
    assert_eq!(asked(&commands), [Manage::Record(None)]);
    let more = words(Key::RecordMore);
    answer(&mut ui, Manage::Record(None), record(6..9, false));
    assert!(!has_button(&mut ui, &more));
    answer(&mut ui, Manage::Record(None), record([9, 8, 7], true));
    push(&mut ui, &more);
    assert_eq!(asked(&commands), [Manage::Record(Some(7))]);
    // Once is enough.
    assert!(matches!(buttons(&tree(&mut ui), &more)[..], [(_, false)]));
    answer(
        &mut ui,
        Manage::Record(Some(7)),
        Err(Unmanaged::Unreachable),
    );
    assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
    assert_eq!(focused(&mut ui), more);
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [Manage::Record(Some(7))]);
    assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));
    answer(&mut ui, Manage::Record(Some(7)), record([6, 5], true));
    let came = |count: i64| {
        let l = Localizer::new(UiLocale::SHIPPED[0]);
        let shown = l.format_integer(count);
        l.tr_args(
            Key::RecordOlder,
            &duydas_i18n::args!(count = count, countText = shown),
        )
    };
    assert_eq!(ui.take_announcements(), [came(2)]);
    assert_eq!(focused(&mut ui), more);
    push(&mut ui, &more);
    assert_eq!(asked(&commands), [Manage::Record(Some(5))]);
    // The list was asked for anew meanwhile, so this does not fit.
    answer(&mut ui, Manage::Record(None), record([10, 9], true));
    answer(&mut ui, Manage::Record(Some(5)), record([4], false));
    assert_eq!(ui.take_announcements(), [""; 0]);
    push(&mut ui, &more);
    assert_eq!(asked(&commands), [Manage::Record(Some(9))]);
    answer(&mut ui, Manage::Record(Some(9)), record([8], false));
    assert_eq!(ui.take_announcements(), [came(1)]);
    assert!(!has_button(&mut ui, &more));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
}

/// The button was pressed twice, or the list came anew, before the older ones were there.
#[test]
fn older_entries_that_were_not_asked_for_now_do_not_count() {
    let more = words(Key::RecordMore);
    let (mut ui, commands) = at_with(Page::Record, ALL);
    let entries = |ui: &mut Ui| {
        let mut count = 0;
        walk(ui, |node| {
            count += usize::from(node.role == Role::ListItem);
            false
        });
        count
    };
    answer(&mut ui, Manage::Record(None), record([9, 8, 7], true));
    push(&mut ui, &more);
    asked(&commands);
    // The button that had the keys was off until now.
    answer(&mut ui, Manage::Record(None), record([9, 8, 7], true));
    assert_eq!(focused(&mut ui), more);
    answer(&mut ui, Manage::Record(Some(7)), record([6], true));
    assert_eq!(entries(&mut ui), 3);

    // There is no such button without a list.
    push(&mut ui, &more);
    answer(&mut ui, Manage::Record(None), Err(Unmanaged::Failed));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    answer(&mut ui, Manage::Record(None), record([9, 8, 7], true));

    push(&mut ui, &more);
    answer(&mut ui, Manage::Record(None), record([11, 10], true));
    push(&mut ui, &more);
    asked(&commands);
    answer(&mut ui, Manage::Record(Some(7)), record([6], true));
    assert_eq!(entries(&mut ui), 2);
    assert!(matches!(buttons(&tree(&mut ui), &more)[..], [(_, false)]));
    answer(&mut ui, Manage::Record(Some(10)), record([9], false));
    assert_eq!(entries(&mut ui), 3);
}

/// The last entries can have become too old, and the page may be gone.
#[test]
fn older_entries_that_do_not_come_are_not_told_about() {
    let asks = || {
        let (mut ui, commands) = at_with(Page::Record, ALL);
        answer(&mut ui, Manage::Record(None), record([9, 8, 7], true));
        push(&mut ui, &words(Key::RecordMore));
        ui.take_announcements();
        asked(&commands);
        ui
    };
    let older = Manage::Record(Some(7));
    let mut ui = asks();
    answer(&mut ui, older.clone(), record([], false));
    assert_eq!(ui.take_announcements(), [""; 0]);
    assert!(!has_button(&mut ui, &words(Key::RecordMore)));
    assert_eq!(focused(&mut ui), words(Key::PageClose));

    let failed = || Err(Unmanaged::MayBeDone);
    for given in [failed(), record([6], true)] {
        let mut ui = asks();
        push(&mut ui, &words(Key::PageClose));
        ui.take_announcements();
        answer(&mut ui, older.clone(), given.clone());
        assert_eq!(ui.take_announcements(), [""; 0], "{given:?}");
        assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));

        let mut ui = asks();
        permit(&mut ui, BAN);
        ui.take_announcements();
        let keys = focused(&mut ui);
        answer(&mut ui, older.clone(), given.clone());
        assert_eq!(ui.take_announcements(), [""; 0], "{given:?}");
        assert_eq!(focused(&mut ui), keys);
    }

    // Whoever is on another page by then keeps the keys, also when these were the last ones.
    let mut ui = asks();
    open_page(&mut ui, Page::People);
    let keys = focused(&mut ui);
    assert_ne!(keys, words(Key::PageClose));
    answer(&mut ui, older, record([6], false));
    assert_eq!(focused(&mut ui), keys);
}

#[test]
fn the_record_says_what_was_done_in_every_language() {
    let all = [
        (Act::DELETED_MESSAGE, true, false),
        (Act::TOOK_IN, true, false),
        (Act::TOOK_OUT, true, false),
        (Act::GAVE_ROLE, false, true),
        (Act::TOOK_ROLE, false, true),
        (Act::REMOVED, false, false),
        (Act::BANNED, false, false),
        (Act::LET_BACK, false, false),
        // Of a newer server.
        (Act(99), false, false),
    ];
    for locale in UiLocale::selectable() {
        let l = Localizer::new(locale);
        let (mut ui, _commands) = start(locale, (1280, 960), 1.0);
        permit(&mut ui, ALL);
        open_page(&mut ui, Page::Record);
        let mut entries: Vec<Entry> = (1..)
            .zip(all)
            .map(|(id, (act, ..))| entry(id, act))
            .collect();
        entries.reverse();
        entries[0].by = String::new();
        let page = Record {
            entries,
            more: false,
        };
        answer(&mut ui, Manage::Record(None), Ok(Managed::Record(page)));
        let mut said = Vec::new();
        for (place, (_, in_channel, of_role)) in (1..).zip(all.into_iter().rev()) {
            let row = walk(&mut ui, |node| {
                node.role == Role::ListItem && node.position == Some((place, 9))
            });
            let row = row.expect("a row").name;
            let by = if place == 1 {
                l.tr(Key::RecordOperator)
            } else {
                "ada".to_owned()
            };
            assert!(row.contains(&by) && row.contains("bora"), "{row}");
            assert_eq!(row.contains("#genel"), in_channel, "{row}");
            assert_eq!(row.contains("davetçi"), of_role, "{row}");
            assert!(row.contains("2027"), "{row}");
            said.push(row.replace(&by, ""));
        }
        said.sort();
        said.dedup();
        assert_eq!(said.len(), all.len(), "each has its own words");
    }
}

#[test]
fn the_pages_are_for_those_who_may() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    for (own, may) in [
        (Permissions::empty(), [false, false]),
        (KICK | MESSAGES, [false, false]),
        (BAN, [true, false]),
        (ALL, [true, true]),
    ] {
        permit(&mut ui, own);
        let offered = [Key::BansHeading, Key::RecordHeading];
        let offered = offered.map(|key| has_button(&mut ui, &words(key)));
        assert_eq!(offered, may, "{own:?}");
    }
    asked(&commands);
    let but_not_ban = KICK | MESSAGES | Permissions::MANAGE_ROLES;
    for (page, own, less) in [
        (Page::Bans, BAN, but_not_ban),
        (Page::Record, ALL, but_not_ban | BAN),
    ] {
        let (mut ui, _commands) = at_with(page, own);
        answer(&mut ui, Manage::Bans, bans(&[(2, "bora", "")], true));
        answer(&mut ui, Manage::Record(None), record([2, 1], true));
        let said = names(&mut ui).join(" ");
        assert!(said.contains("bora"), "{said}");
        ui.take_announcements();
        permit(&mut ui, less);
        // The names are gone too.
        let said = names(&mut ui).join(" ");
        assert!(!said.contains("bora"), "{said}");
        let lost = words(Key::ManageNotAllowed);
        assert!(is_in_tree(&mut ui, &lost));
        assert_eq!(ui.take_announcements(), [lost]);
    }
}

#[test]
fn a_list_that_does_not_come_can_be_asked_for_once_more() {
    for (page, list) in [
        (Page::Bans, Manage::Bans),
        (Page::Record, Manage::Record(None)),
    ] {
        let (mut ui, commands) = at_with(page, ALL);
        asked(&commands);
        answer(&mut ui, list.clone(), Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
        push(&mut ui, &words(Key::TryAgain));
        assert_eq!(asked(&commands), std::slice::from_ref(&list));
        // Told only to those who look at it.
        push(&mut ui, &words(Key::PageClose));
        ui.take_announcements();
        answer(&mut ui, list, Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), [""; 0]);
    }
    let (mut ui, _commands) = at_with(Page::Record, ALL);
    answer(&mut ui, Manage::Record(None), record([], false));
    assert!(is_in_tree(&mut ui, &words(Key::RecordNone)));
}

#[test]
fn these_buttons_are_called_what_they_show() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let person = duydas_i18n::args!(name = "bora");
        let start = duydas_i18n::args!(start = "selam");
        for (shown, called) in [
            (
                Key::PersonOutOfServer,
                l.tr_args(Key::PersonOutOfServerLabel, &person),
            ),
            (Key::PersonBan, l.tr_args(Key::PersonBanLabel, &person)),
            (Key::BanLift, l.tr_args(Key::BanLiftLabel, &person)),
            (
                Key::MessageDelete,
                l.tr_args(Key::MessageDeleteLabel, &start),
            ),
        ] {
            let shown = l.tr(shown);
            assert!(called.starts_with(&shown), "{called:?}, {shown:?}");
        }
    }
}

#[test]
fn whatever_did_not_work_here_has_words() {
    let whys = [
        Unmanaged::NotAllowed,
        Unmanaged::TooFast,
        Unmanaged::Unreachable,
        Unmanaged::MayBeDone,
        Unmanaged::Failed,
    ];
    for (page, what) in [
        (Page::Messages, delete(2)),
        (Page::People, out_of_server(2, "bora")),
        (Page::People, ban(2, "bora")),
        (Page::Bans, let_back(2, "bora")),
    ] {
        let (mut ui, _commands) = at_messages(ALL);
        if page != Page::Messages {
            open_page(&mut ui, page);
            ui.take_announcements();
        }
        let mut said = Vec::new();
        for why in whys {
            answer(&mut ui, what.clone(), Err(why));
            let [told] = &ui.take_announcements()[..] else {
                panic!("{what:?} {why:?}");
            };
            assert!(is_in_tree(&mut ui, told), "{what:?} {why:?}");
            said.push(told.clone());
        }
        said.sort();
        said.dedup();
        assert_eq!(said.len(), whys.len(), "{what:?}");
    }
}

#[test]
fn these_pages_can_be_drawn_everywhere() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            permit(&mut ui, ALL);
            hear(&mut ui, shown(3, 1..7, false));
            let start = duydas_i18n::args!(start = "text 2");
            push(&mut ui, &l.tr_args(Key::MessageDeleteLabel, &start));
            push(&mut ui, &l.tr(Key::MessageDelete));
            assert_eq!(asked(&commands), [delete(2)], "{locale:?} {size:?}");
            answer(&mut ui, delete(2), Ok(Managed::Done));

            push(&mut ui, &l.tr(Key::PeopleOpen));
            answer(&mut ui, Manage::Members(3), Ok(people(&[(2, "bora")])));
            let bora = duydas_i18n::args!(name = "bora");
            push(&mut ui, &l.tr_args(Key::PersonRemoveLabel, &bora));
            push(&mut ui, &l.tr(Key::PersonBan));
            push(&mut ui, &l.tr(Key::PersonBan));
            let wanted = [Manage::Members(3), ban(2, "bora")];
            assert_eq!(asked(&commands), wanted, "{locale:?} {size:?}");
            answer(&mut ui, ban(2, "bora"), Ok(Managed::Done));

            push(&mut ui, &l.tr(Key::BansHeading));
            answer(&mut ui, Manage::Bans, bans(&[(2, "bora", "ada")], true));
            push(&mut ui, &l.tr_args(Key::BanLiftLabel, &bora));
            push(&mut ui, &l.tr(Key::BanLift));
            push(&mut ui, &l.tr(Key::RecordHeading));
            answer(&mut ui, Manage::Record(None), record([2, 1], true));
            push(&mut ui, &l.tr(Key::RecordMore));
            let last = asked(&commands).pop();
            assert_eq!(last, Some(Manage::Record(Some(1))));
        }
    }
}
