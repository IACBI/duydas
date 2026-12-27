//! Looking for messages, and one of them among those around it.

use std::slice;

use duydas_proto::requests::{FoundMessage, FoundMessages, FoundPlace};

use duydas_toolkit::editor::Action;

use super::replies::is_row_in_view;
use super::*;
use crate::app::manage::SearchMessage;
use crate::backend::Private;

fn look_for(text: &str, channel_id: u64, before: Option<FoundPlace>) -> Manage {
    Manage::Search {
        text: Private(text.to_owned()),
        channel_id,
        before,
        turn: 0,
    }
}

fn place(sequence: u64) -> FoundPlace {
    FoundPlace {
        created_at_us: sequence * 1000,
        channel_id: 3,
        sequence,
    }
}

/// Messages by their channel and number, and where the server goes on.
fn found(messages: &[(u64, u64)], next: Option<FoundPlace>) -> Result<Managed, Unmanaged> {
    let one = |&(channel_id, sequence): &(u64, u64)| FoundMessage {
        channel_id,
        message: Some(super::super::written(sequence)),
    };
    let messages = messages.iter().map(one).collect();
    Ok(Managed::Found(FoundMessages { messages, next }))
}

fn around(channel_id: u64, sequence: u64) -> Manage {
    Manage::Around {
        channel_id,
        sequence,
        turn: 0,
    }
}

/// The newest one first, as the server says them.
fn those(sequences: Range<u64>) -> Result<Managed, Unmanaged> {
    let messages = sequences.rev().map(super::super::written).collect();
    Ok(Managed::Around(messages))
}

fn show(sequence: u64) -> String {
    let start = format!("text {sequence}");
    let start = duydas_i18n::args!(start = start.as_str());
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::SearchShowLabel, &start)
}

fn many(key: Key, count: i64) -> String {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let shown = l.format_integer(count);
    l.tr_args(
        key,
        &duydas_i18n::args!(count = count, countText = shown.as_str()),
    )
}

fn in_channel(key: Key, channel: &str) -> String {
    let channel = duydas_i18n::args!(channel = channel);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &channel)
}

/// What is said to be the message that was looked for.
fn marked(ui: &mut Ui) -> Vec<String> {
    let this = words(Key::SearchThis);
    let mut marked = Vec::new();
    walk(ui, |node| {
        if node.role == Role::ListItem
            && let Some((_, content)) = node.name.split_once(&this)
        {
            marked.push(content.trim_start_matches([' ', ',']).to_owned());
        }
        false
    });
    marked
}

/// The numbers of the messages in the list, from the top.
fn listed(ui: &mut Ui) -> Vec<u64> {
    let mut listed = Vec::new();
    walk(ui, |node| {
        let number = node.name.rsplit_once("text ").map(|(_, number)| number);
        if node.role == Role::ListItem {
            listed.extend(number.and_then(|number| number.parse::<u64>().ok()));
        }
        false
    });
    // The tree is gone through from its end.
    listed.reverse();
    listed
}

fn in_turn(what: Manage, now: u64) -> Manage {
    let mut what = what;
    if let Manage::Search { turn, .. } | Manage::Around { turn, .. } = &mut what {
        *turn = now;
    }
    what
}

/// Gives the keys to this button or field.
fn go_to(ui: &mut Ui, name: &str) {
    let mut found = None;
    let tree = tree(ui);
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        if node.name == name && matches!(node.role, Role::Button | Role::TextInput) {
            found = Some(id);
        }
        ids.extend(tree.children(id));
    }
    let id = found.expect("one with this name");
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Focus)));
    draw(ui);
    assert_eq!(focused(ui), name);
}

/// Someone who has just looked for "çay", with what the server says.
fn at_found(says: Result<Managed, Unmanaged>) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = at_with(Page::Search, Permissions::empty());
    type_text(&mut ui, "çay");
    press(&mut ui, KeyName::Enter, false);
    answer(&mut ui, look_for("çay", 0, None), says);
    ui.take_announcements();
    asked(&commands);
    (ui, commands)
}

#[test]
fn messages_are_looked_for_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            permit(&mut ui, Permissions::empty());
            ui.take_announcements();
            push(&mut ui, &l.tr(Key::SearchHeading));
            assert_eq!(ui.take_announcements(), [l.tr(Key::SearchHeading)]);
            assert_eq!(focused(&mut ui), l.tr(Key::SearchLabel));
            type_text(&mut ui, "çay 検索");
            press(&mut ui, KeyName::Enter, false);
            let first = look_for("çay 検索", 0, None);
            assert_eq!(
                asked(&commands),
                slice::from_ref(&first),
                "{locale:?} {size:?}"
            );
            assert!(is_in_tree(&mut ui, &l.tr(Key::ListLoading)));
            answer(&mut ui, first, found(&[(3, 9), (9, 4)], Some(place(4))));
            // Whoever goes on typing is not disturbed.
            assert_eq!(focused(&mut ui), l.tr(Key::SearchLabel));
            push(&mut ui, &l.tr(Key::SearchMore));
            let next = look_for("çay 検索", 0, Some(place(4)));
            assert_eq!(
                asked(&commands),
                slice::from_ref(&next),
                "{locale:?} {size:?}"
            );
            answer(&mut ui, next, found(&[(3, 2)], None));

            let start = duydas_i18n::args!(start = "text 4");
            push(&mut ui, &l.tr_args(Key::SearchShowLabel, &start));
            assert_eq!(asked(&commands), [around(9, 4)]);
            let channel = duydas_i18n::args!(channel = "oyun");
            let heading = l.tr_args(Key::SearchAroundHeading, &channel);
            assert_eq!(ui.take_announcements().last(), Some(&heading));
            answer(&mut ui, around(9, 4), those(1..9));
            push(&mut ui, &l.tr(Key::SearchBack));
            push(&mut ui, &l.tr(Key::PageClose));
            assert!(is_in_tree(&mut ui, &l.tr(Key::MessageHistory)));
        }
    }
}

#[test]
fn a_search_can_be_for_one_channel() {
    let (mut ui, commands) = at_with(Page::Search, Permissions::empty());
    type_text(&mut ui, "çay");
    choose(&mut ui, &in_channel(Key::SearchOnly, "genel"));
    push(&mut ui, &words(Key::SearchFind));
    assert_eq!(asked(&commands), [look_for("çay", 3, None)]);
    // It is about whichever is shown, and about all without one.
    say_to(&mut ui, conversation::Message::Show(9));
    open_page(&mut ui, Page::Search);
    push(&mut ui, &words(Key::SearchFind));
    assert_eq!(asked(&commands), [look_for("çay", 9, None)]);
    choose(&mut ui, &in_channel(Key::SearchOnly, "oyun"));
    push(&mut ui, &words(Key::SearchFind));
    assert_eq!(asked(&commands), [look_for("çay", 0, None)]);
}

#[test]
fn what_cannot_be_looked_for_is_said_at_once() {
    let (mut ui, commands) = at_with(Page::Search, Permissions::empty());
    for (typed, why) in [
        ("", Key::SearchNoWord),
        (" ?!… ", Key::SearchNoWord),
        (&*"uzun ".repeat(50), Key::SearchTooLong),
    ] {
        press(&mut ui, KeyName::Tab, false);
        let insert = Action::Insert(typed.to_owned());
        ui.update(manage_search(SearchMessage::Edit(insert)));
        ui.take_announcements();
        push(&mut ui, &words(Key::SearchFind));
        assert_eq!(ui.take_announcements(), [words(why)], "{typed:?}");
        assert_eq!(focused(&mut ui), words(Key::SearchLabel));
        assert_eq!(asked(&commands), []);
    }
}

fn manage_search(message: SearchMessage) -> Message {
    Message::Conversation(conversation::Message::Manage(Do::Search(message)))
}

#[test]
fn how_much_was_found_is_told() {
    let first = look_for("çay", 0, None);
    for (says, told) in [
        (found(&[], None), words(Key::SearchNone)),
        (found(&[(3, 9)], None), many(Key::SearchFound, 1)),
        (
            found(&[(3, 9), (3, 8)], Some(place(8))),
            many(Key::SearchFoundMore, 2),
        ),
        (Err(Unmanaged::Unreachable), words(Key::ListFailed)),
        (Err(Unmanaged::TooFast), words(Key::ManageTooFast)),
    ] {
        let (mut ui, commands) = at_with(Page::Search, Permissions::empty());
        type_text(&mut ui, "çay");
        press(&mut ui, KeyName::Enter, false);
        asked(&commands);
        let has_failed = says.is_err();
        answer(&mut ui, first.clone(), says);
        assert_eq!(ui.take_announcements(), [told]);
        let again = words(Key::TryAgain);
        assert_eq!(has_button(&mut ui, &again), has_failed);
        if has_failed {
            push(&mut ui, &again);
            assert_eq!(asked(&commands), slice::from_ref(&first));
            answer(&mut ui, first.clone(), found(&[(3, 9)], None));
            assert!(has_button(&mut ui, &show(9)));
        }
        // The page is left before the answer is there.
        press(&mut ui, KeyName::Enter, false);
        say_to(&mut ui, conversation::Message::Close);
        ui.take_announcements();
        answer(&mut ui, first.clone(), found(&[(3, 9)], None));
        answer(&mut ui, first.clone(), Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), [""; 0]);
        assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));
    }
}

#[test]
fn an_answer_to_an_earlier_search_does_not_count() {
    let (mut ui, commands) = at_found(found(&[(3, 9), (3, 8)], Some(place(8))));
    let more = words(Key::SearchMore);
    push(&mut ui, &more);
    // Once is enough.
    ui.update(manage_search(SearchMessage::More));
    assert_eq!(asked(&commands), [look_for("çay", 0, Some(place(8)))]);
    let field = Action::Insert(" kahve".to_owned());
    ui.update(manage_search(SearchMessage::Edit(field)));
    ui.update(manage_search(SearchMessage::Find));
    let both = look_for("çay kahve", 0, None);
    assert_eq!(asked(&commands), slice::from_ref(&both));
    for (what, says) in [
        (look_for("çay", 0, Some(place(8))), found(&[(3, 7)], None)),
        (look_for("çay", 0, None), found(&[(3, 9)], None)),
        (both.clone(), found(&[(3, 6)], Some(place(6)))),
        // Nor one that nobody asked for.
        (
            look_for("çay kahve", 0, Some(place(6))),
            found(&[(3, 5)], None),
        ),
        (both, found(&[(3, 4)], None)),
    ] {
        answer(&mut ui, what, says);
    }
    let here = |ui: &mut Ui| {
        let here = (1..10).filter(|&sequence| has_button(ui, &show(sequence)));
        here.collect::<Vec<_>>()
    };
    assert_eq!(here(&mut ui), [6]);
}

#[test]
fn more_is_found_page_by_page() {
    let (mut ui, commands) = at_found(found(&[(3, 9), (3, 8)], Some(place(8))));
    let more = words(Key::SearchMore);
    go_to(&mut ui, &more);
    push(&mut ui, &more);
    let next = look_for("çay", 0, Some(place(8)));
    answer(&mut ui, next.clone(), Err(Unmanaged::Unreachable));
    assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
    assert_eq!(focused(&mut ui), more);
    assert!(has_button(&mut ui, &show(9)), "what is there stays");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [next.clone(), next.clone()]);
    assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));
    answer(&mut ui, next, found(&[(3, 7), (3, 6)], Some(place(6))));
    assert_eq!(ui.take_announcements(), [many(Key::SearchMoreCame, 2)]);
    assert_eq!(focused(&mut ui), more);
    push(&mut ui, &more);
    let last = look_for("çay", 0, Some(place(6)));
    assert_eq!(asked(&commands), slice::from_ref(&last));
    answer(&mut ui, last, found(&[(3, 5)], None));
    assert!(!has_button(&mut ui, &more));
    // Near what came, where the same key once more does nothing.
    assert_eq!(focused(&mut ui), words(Key::SearchList));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands).len(), 0);
    for sequence in 5..10 {
        assert!(has_button(&mut ui, &show(sequence)), "{sequence}");
    }
}

#[test]
fn a_message_is_shown_among_those_around_it() {
    let (mut ui, commands) = at_found(found(&[(3, 90), (3, 50)], None));
    push(&mut ui, &show(50));
    assert_eq!(asked(&commands), [around(3, 50)]);
    assert_eq!(focused(&mut ui), words(Key::SearchBack));
    answer(&mut ui, around(3, 50), those(25..75));
    assert!(is_row_in_view(&mut ui, "text 50"));
    assert!(!is_row_in_view(&mut ui, "text 25"));
    assert_eq!(marked(&mut ui), ["text 50"]);
    let listed = listed(&mut ui);
    assert!(listed.len() > 2 && listed.is_sorted(), "{listed:?}");
    // Back where the user was.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), show(50));
    push(&mut ui, &show(90));
    answer(&mut ui, around(3, 50), those(25..75));
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    answer(&mut ui, around(3, 90), Err(Unmanaged::Unreachable));
    assert_eq!(
        ui.take_announcements().last(),
        Some(&words(Key::ListFailed))
    );
    asked(&commands);
    push(&mut ui, &words(Key::TryAgain));
    assert_eq!(asked(&commands), [around(3, 90)]);
    // It was deleted after it was found.
    answer(&mut ui, around(3, 90), those(85..90));
    assert!(is_in_tree(&mut ui, &words(Key::SearchGone)));
    assert_eq!(
        ui.take_announcements().last(),
        Some(&words(Key::SearchGone))
    );
}

#[test]
fn it_is_said_that_the_message_on_the_page_was_deleted() {
    let (mut ui, _commands) = at_found(found(&[(3, 50)], None));
    push(&mut ui, &show(50));
    answer(&mut ui, around(3, 50), those(25..75));
    ui.take_announcements();
    let deleted = |sequence| Event::Deleted {
        channel_id: 3,
        sequence,
    };
    hear(&mut ui, deleted(51));
    assert_eq!(ui.take_announcements(), [""; 0]);
    hear(&mut ui, deleted(50));
    assert_eq!(ui.take_announcements(), [words(Key::SearchGone)]);

    // Once, if the answer was faster.
    let (mut ui, _commands) = at_found(found(&[(3, 50)], None));
    push(&mut ui, &show(50));
    answer(&mut ui, around(3, 50), those(25..50));
    ui.take_announcements();
    hear(&mut ui, deleted(50));
    assert_eq!(ui.take_announcements(), [""; 0]);
}

#[test]
fn the_channel_of_a_message_is_opened_at_it() {
    let (mut ui, commands) = at_found(found(&[(9, 30), (3, 40)], None));
    push(&mut ui, &show(30));
    answer(&mut ui, around(9, 30), those(20..60));
    push(&mut ui, &in_channel(Key::SearchOpenChannel, "oyun"));
    let command = commands.try_iter().last();
    assert!(matches!(command, Some(Command::Show(Some(9)))));
    hear(&mut ui, shown(9, 1..100, false));
    assert!(is_row_in_view(&mut ui, "text 30"));
    // The next channel begins at its end again.
    say_to(&mut ui, conversation::Message::Show(3));
    hear(&mut ui, shown(3, 1..100, false));
    assert!(is_row_in_view(&mut ui, "text 99"));
    // So it does if the user did not wait for the other one.
    say_to(&mut ui, conversation::Message::ShowAt(9, 30));
    say_to(&mut ui, conversation::Message::Show(3));
    hear(&mut ui, shown(3, 1..100, false));
    assert!(is_row_in_view(&mut ui, "text 99"));

    // One that is shown already.
    open_page(&mut ui, Page::Search);
    push(&mut ui, &show(40));
    push(&mut ui, &in_channel(Key::SearchOpenChannel, "genel"));
    assert!(is_row_in_view(&mut ui, "text 40"));
    let composer = in_channel(Key::ComposerPlaceholder, "genel");
    assert_eq!(focused(&mut ui), composer);

    // In a channel that was not shown yet, nothing is here at first.
    say_to(&mut ui, conversation::Message::ShowAt(9, 40));
    let none = Event::Shown {
        channel_id: 9,
        messages: Vec::new(),
        older: Some(u64::MAX),
    };
    hear(&mut ui, none);
    let older = Event::Older {
        channel_id: 9,
        messages: (30..80).map(super::super::written).collect(),
        older: Some(30),
    };
    hear(&mut ui, older);
    assert!(is_row_in_view(&mut ui, "text 40"));

    // One that is older than all that are here.
    say_to(&mut ui, conversation::Message::ShowAt(9, 5));
    hear(&mut ui, shown(9, 50..100, true));
    assert!(is_row_in_view(&mut ui, "text 99"));
    // The user goes back that far, and stays where they are.
    let older = Event::Older {
        channel_id: 9,
        messages: (1..50).map(super::super::written).collect(),
        older: None,
    };
    hear(&mut ui, older);
    assert!(!is_row_in_view(&mut ui, "text 5"));
}

/// It can take long until the messages of a channel come.
#[test]
fn a_late_jump_takes_nobody_from_where_they_are() {
    let empty = || Event::Shown {
        channel_id: 9,
        messages: Vec::new(),
        older: Some(u64::MAX),
    };
    let older = |numbers: Range<u64>| Event::Older {
        channel_id: 9,
        older: Some(numbers.start),
        messages: numbers.map(super::super::written).collect(),
    };
    let at = |event: Event| {
        let (mut ui, _commands) = at_found(found(&[(9, 40)], None));
        say_to(&mut ui, conversation::Message::ShowAt(9, 40));
        hear(&mut ui, event);
        ui
    };
    // The end is there, and the user reads.
    let mut ui = at(shown(9, 60..100, true));
    super::turn(&mut ui, 5.0);
    let in_view = |ui: &mut Ui| {
        let is_it = |number: &u64| is_row_in_view(ui, &format!("text {number}"));
        (10..100).filter(is_it).collect::<Vec<_>>()
    };
    let before = in_view(&mut ui);
    hear(&mut ui, older(10..60));
    assert_eq!(in_view(&mut ui), before);

    // They have written something.
    let mut ui = at(empty());
    type_text(&mut ui, "selam");
    press(&mut ui, KeyName::Enter, false);
    hear(&mut ui, older(10..100));
    assert!(is_row_in_view(&mut ui, "text 99"));

    // The number is another message's.
    let mut ui = at(empty());
    hear(&mut ui, empty());
    hear(&mut ui, Event::NewLogs);
    hear(&mut ui, older(10..100));
    assert!(is_row_in_view(&mut ui, "text 99"));
}

#[test]
fn what_is_deleted_is_not_found_any_more() {
    let (mut ui, _commands) = at_found(found(&[(9, 5), (3, 5), (3, 4)], None));
    push(&mut ui, &show(4));
    answer(&mut ui, around(3, 4), those(3..8));
    let deleted = |channel_id, sequence| Event::Deleted {
        channel_id,
        sequence,
    };
    // One that was not found, but is around it.
    hear(&mut ui, deleted(3, 7));
    assert_eq!(listed(&mut ui), [3, 4, 5, 6]);
    // Also in a channel that is not shown.
    hear(&mut ui, deleted(9, 5));
    assert_eq!(marked(&mut ui), ["text 4"]);
    hear(&mut ui, deleted(3, 4));
    assert_eq!(marked(&mut ui), [""; 0]);
    assert!(is_in_tree(&mut ui, &words(Key::SearchGone)));
    push(&mut ui, &words(Key::SearchBack));
    assert!(!has_button(&mut ui, &show(4)));
    assert!(matches!(buttons(&tree(&mut ui), &show(5))[..], [_]));
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));

    // Its button had the keys.
    push(&mut ui, &show(5));
    push(&mut ui, &words(Key::SearchBack));
    assert_eq!(focused(&mut ui), show(5));
    hear(&mut ui, deleted(3, 5));
    // The field has them now, where a key does no harm.
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
    assert!(is_in_tree(&mut ui, &words(Key::SearchNone)));
}

#[test]
fn nothing_of_a_channel_stays_that_the_user_is_not_in() {
    let (mut ui, _commands) = at_found(found(&[(9, 5), (3, 4)], None));
    push(&mut ui, &show(5));
    answer(&mut ui, around(9, 5), those(3..6));
    ui.take_announcements();
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert_eq!(ui.take_announcements(), [words(Key::ManageNotAllowed)]);
    assert_eq!(marked(&mut ui), [""; 0]);
    assert!(!has_button(&mut ui, &show(5)));
    assert!(has_button(&mut ui, &show(4)));
}

/// The numbers are of other messages after a backup was restored.
#[test]
fn nothing_stays_with_other_logs() {
    // Nothing is said about a search that never was.
    let (mut ui, _commands) = at_with(Page::Search, Permissions::empty());
    ui.take_announcements();
    hear(&mut ui, Event::NewLogs);
    assert_eq!(ui.take_announcements(), [""; 0]);
    assert!(!is_in_tree(&mut ui, &words(Key::SearchAgain)));

    let (mut ui, commands) = at_found(found(&[(3, 5)], Some(place(5))));
    hear(&mut ui, Event::NewLogs);
    assert!(!has_button(&mut ui, &show(5)));
    assert!(!has_button(&mut ui, &words(Key::SearchMore)));
    // What was typed does.
    push(&mut ui, &words(Key::SearchFind));
    let first = in_turn(look_for("çay", 0, None), 1);
    assert_eq!(asked(&commands), slice::from_ref(&first));
    // Not an answer to the same from before.
    answer(&mut ui, look_for("çay", 0, None), found(&[(3, 6)], None));
    assert!(!has_button(&mut ui, &show(6)));
    answer(&mut ui, first, found(&[(3, 5)], None));
    push(&mut ui, &show(5));
    hear(&mut ui, Event::NewLogs);
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
    assert!(is_in_tree(&mut ui, &words(Key::SearchHeading)));
    // An answer from before it does not bring them back.
    answer(&mut ui, around(3, 5), those(3..6));
    answer(&mut ui, look_for("çay", 0, None), found(&[(3, 5)], None));
    assert!(!has_button(&mut ui, &show(5)));
}

/// Not only near the top: the list is made anew, and has only the rows around the view.
#[test]
fn whoever_comes_back_is_where_they_were() {
    let messages: Vec<_> = (1..=25).rev().map(|sequence| (3, sequence)).collect();
    let (mut ui, _commands) = at_found(found(&messages, Some(place(1))));
    for sequence in [1, 25, 12] {
        ui.update(manage_search(SearchMessage::Around(3, sequence)));
        answer(&mut ui, around(3, sequence), those(1..26));
        push(&mut ui, &words(Key::SearchBack));
        draw(&mut ui);
        assert_eq!(focused(&mut ui), show(sequence));
        assert!(is_row_in_view(&mut ui, &format!("text {sequence}")));
    }
    // What is looked for next begins at its top, with the keys where they are.
    go_to(&mut ui, &words(Key::SearchLabel));
    press(&mut ui, KeyName::Enter, false);
    answer(&mut ui, look_for("çay", 0, None), found(&messages, None));
    assert!(is_row_in_view(&mut ui, "text 25"));
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
}

/// The server had read the answer before it was deleted, or before the user left.
#[test]
fn what_went_away_meanwhile_does_not_come_back() {
    let (mut ui, _commands) = at_found(found(&[(3, 20), (9, 19)], Some(place(19))));
    let deleted = |sequence| Event::Deleted {
        channel_id: 3,
        sequence,
    };
    push(&mut ui, &words(Key::SearchMore));
    hear(&mut ui, deleted(9));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    let more = found(&[(3, 9), (9, 9), (3, 8)], None);
    answer(&mut ui, look_for("çay", 0, Some(place(19))), more);
    assert_eq!(ui.take_announcements(), [many(Key::SearchMoreCame, 1)]);
    assert_eq!(listed(&mut ui), [20, 8]);

    push(&mut ui, &show(8));
    hear(&mut ui, deleted(7));
    answer(&mut ui, around(3, 8), those(5..11));
    assert_eq!(listed(&mut ui), [5, 6, 8, 10]);

    push(&mut ui, &words(Key::SearchBack));
    push(&mut ui, &words(Key::SearchFind));
    hear(&mut ui, deleted(20));
    let first = found(&[(3, 20), (9, 19), (3, 8)], None);
    answer(&mut ui, look_for("çay", 0, None), first);
    assert_eq!(listed(&mut ui), [8]);
}

/// After a long time without a connection, nobody says what was deleted.
#[test]
fn what_may_be_deleted_is_looked_for_again() {
    let (mut ui, _commands) = at_found(found(&[(3, 5)], None));
    hear(&mut ui, Event::Missed(9));
    assert!(has_button(&mut ui, &show(5)));
    push(&mut ui, &show(5));
    answer(&mut ui, around(3, 5), those(3..8));
    ui.take_announcements();
    hear(&mut ui, Event::Missed(3));
    assert_eq!(ui.take_announcements(), [words(Key::SearchAgain)]);
    assert!(is_in_tree(&mut ui, &words(Key::SearchAgain)));
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
    assert_eq!(listed(&mut ui), [0; 0]);
    assert!(is_in_tree(&mut ui, &words(Key::SearchHeading)));

    // The same in the list.
    let (mut ui, _commands) = at_found(found(&[(3, 5)], None));
    hear(&mut ui, Event::Missed(3));
    assert_eq!(listed(&mut ui), [0; 0]);
    // Said once, however many channels there are.
    ui.take_announcements();
    hear(&mut ui, Event::Missed(9));
    assert_eq!(ui.take_announcements(), [""; 0]);
    push(&mut ui, &words(Key::SearchFind));
    assert!(!is_in_tree(&mut ui, &words(Key::SearchAgain)));

    // An answer that is on its way may have it too.
    hear(&mut ui, Event::Missed(3));
    let first = in_turn(look_for("çay", 0, None), 1);
    answer(&mut ui, first, found(&[(3, 5)], None));
    assert_eq!(listed(&mut ui), [0; 0]);
    let (mut ui, _commands) = at_found(found(&[(9, 20)], Some(place(19))));
    push(&mut ui, &words(Key::SearchMore));
    hear(&mut ui, Event::Missed(3));
    let next = look_for("çay", 0, Some(place(19)));
    answer(&mut ui, next, found(&[(3, 5)], None));
    assert_eq!(listed(&mut ui), [0; 0]);
}

/// Without the button to try again, it would be about nothing.
#[test]
fn a_failure_goes_with_its_search() {
    let (mut ui, _commands) = at_found(Err(Unmanaged::Unreachable));
    assert!(is_in_tree(&mut ui, &words(Key::ListFailed)));
    hear(&mut ui, Event::NewLogs);
    assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));
    assert!(is_in_tree(&mut ui, &words(Key::SearchAgain)));

    let (mut ui, _commands) = at_found(found(&[], None));
    say_to(&mut ui, conversation::Message::Show(9));
    open_page(&mut ui, Page::Search);
    ui.update(manage_search(SearchMessage::Only));
    ui.update(manage_search(SearchMessage::Find));
    let only = look_for("çay", 9, None);
    answer(&mut ui, only, Err(Unmanaged::NotAllowed));
    assert!(is_in_tree(&mut ui, &words(Key::SearchNotAllowed)));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert!(!is_in_tree(&mut ui, &words(Key::SearchNotAllowed)));
    assert!(is_in_tree(&mut ui, &words(Key::SearchAgain)));
}

/// The user has gone on, and the next space or Enter would press something else.
#[test]
fn the_keys_stay_where_the_user_is() {
    let field = words(Key::SearchLabel);
    let (mut ui, _commands) = at_found(found(&[(3, 9), (3, 8)], Some(place(8))));
    push(&mut ui, &show(9));
    push(&mut ui, &words(Key::SearchBack));
    push(&mut ui, &words(Key::SearchMore));
    go_to(&mut ui, &field);
    let more = found(&[(3, 7)], Some(place(7)));
    answer(&mut ui, look_for("çay", 0, Some(place(8))), more);
    assert_eq!(focused(&mut ui), field);
    let find = words(Key::SearchFind);
    go_to(&mut ui, &find);
    hear(
        &mut ui,
        Event::Deleted {
            channel_id: 3,
            sequence: 9,
        },
    );
    assert_eq!(focused(&mut ui), find);
    hear(&mut ui, Event::NewLogs);
    assert_eq!(focused(&mut ui), find);
}

/// An older server says so of a request that it does not know.
#[test]
fn a_server_that_cannot_search_is_said_to_be_old() {
    let (mut ui, _commands) = at_with(Page::Search, Permissions::empty());
    type_text(&mut ui, "çay");
    press(&mut ui, KeyName::Enter, false);
    answer(
        &mut ui,
        look_for("çay", 0, None),
        Err(Unmanaged::NotAllowed),
    );
    assert_eq!(ui.take_announcements(), [words(Key::SearchNotAllowed)]);
}

/// The box is about the channel that is shown now.
#[test]
fn it_is_said_what_the_list_is_of() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, _commands) = at_found(found(&[(3, 9)], None));
    let all = l.tr_args(Key::SearchForAll, &duydas_i18n::args!(text = "çay"));
    assert!(is_in_tree(&mut ui, &all));
    ui.update(manage_search(SearchMessage::Only));
    ui.update(manage_search(SearchMessage::Find));
    answer(&mut ui, look_for("çay", 3, None), found(&[(3, 9)], None));
    say_to(&mut ui, conversation::Message::Show(9));
    open_page(&mut ui, Page::Search);
    let one = duydas_i18n::args!(text = "çay", channel = "genel");
    assert!(is_in_tree(&mut ui, &l.tr_args(Key::SearchForIn, &one)));
    assert!(!is_in_tree(&mut ui, &all));
}

#[test]
fn a_search_in_a_channel_ends_with_it() {
    let (mut ui, commands) = at_found(found(&[(9, 9)], None));
    say_to(&mut ui, conversation::Message::Show(9));
    open_page(&mut ui, Page::Search);
    ui.update(manage_search(SearchMessage::Only));
    ui.update(manage_search(SearchMessage::Find));
    let only = look_for("çay", 9, None);
    assert_eq!(asked(&commands), slice::from_ref(&only));
    answer(&mut ui, only, found(&[(9, 8)], Some(place(8))));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert_eq!(listed(&mut ui), [0; 0]);
    assert!(!is_in_tree(&mut ui, &words(Key::ListLoading)));
    assert!(!has_button(&mut ui, &words(Key::SearchMore)));
    assert!(!has_button(&mut ui, &words(Key::TryAgain)));
}

/// A server that says the same again, and one that has nothing any more.
#[test]
fn a_page_without_anything_new_is_not_announced() {
    let (mut ui, _commands) = at_found(found(&[(3, 9), (3, 8)], Some(place(8))));
    push(&mut ui, &words(Key::SearchMore));
    let same = found(&[(3, 9), (3, 8)], Some(place(7)));
    answer(&mut ui, look_for("çay", 0, Some(place(8))), same);
    push(&mut ui, &words(Key::SearchMore));
    answer(
        &mut ui,
        look_for("çay", 0, Some(place(7))),
        found(&[], None),
    );
    assert_eq!(ui.take_announcements(), [""; 0]);
    assert_eq!(listed(&mut ui), [9, 8]);
}

#[test]
fn what_is_wrong_with_the_text_is_not_about_what_was_found() {
    let (mut ui, _commands) = at_found(Err(Unmanaged::Unreachable));
    let clear = |ui: &mut Ui| {
        for action in [Action::SelectAll, Action::Insert(String::new())] {
            ui.update(manage_search(SearchMessage::Edit(action)));
        }
        ui.update(manage_search(SearchMessage::Find));
    };
    clear(&mut ui);
    // Each says what it is about.
    assert!(is_in_tree(&mut ui, &words(Key::SearchNoWord)));
    assert!(is_in_tree(&mut ui, &words(Key::ListFailed)));
    push(&mut ui, &words(Key::TryAgain));
    clear(&mut ui);
    answer(&mut ui, look_for("çay", 0, None), found(&[(3, 9)], None));
    assert!(!is_in_tree(&mut ui, &words(Key::SearchNoWord)));
    assert!(has_button(&mut ui, &show(9)));
}

#[test]
fn what_is_typed_is_in_no_debug_output() {
    let edit = manage_search(SearchMessage::Edit(Action::Insert("gizli".to_owned())));
    let all = format!("{edit:?} {:?}", look_for("gizli", 0, None));
    assert!(!all.contains("gizli"), "{all}");
}
