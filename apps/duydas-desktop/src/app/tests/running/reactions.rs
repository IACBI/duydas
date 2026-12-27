//! Emoji under messages.

use super::*;
use duydas_core::Emoji;
use duydas_proto::requests::Reaction;

const SEND: Permissions = Permissions::SEND_MESSAGES;

fn emoji(says: &str) -> Emoji {
    Emoji::new(says).expect("one of ours")
}

fn reaction(says: &str, count: u32, mine: bool) -> Reaction {
    Reaction {
        emoji: says.to_owned(),
        count,
        mine,
    }
}

/// The channel with six messages, of which the fifth has these.
fn at_reactions(reactions: &[Reaction], own: Permissions) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, channel_with(reactions));
    permit(&mut ui, own);
    ui.take_announcements();
    commands.try_iter().count();
    (ui, commands)
}

fn channel_with(reactions: &[Reaction]) -> Event {
    let mut messages: Vec<_> = (1..7).map(written).collect();
    messages[4].reactions = reactions.to_vec();
    Event::Shown {
        channel_id: 3,
        messages,
        older: None,
    }
}

fn now(sequence: u64, reactions: &[Reaction]) -> Event {
    Event::Reactions {
        channel_id: 3,
        sequence,
        reactions: reactions.to_vec(),
    }
}

fn react(says: &str, add: bool) -> Manage {
    Manage::React {
        channel_id: 3,
        sequence: 5,
        emoji: emoji(says),
        add,
    }
}

fn choice(l: &Localizer, sequence: u64) -> String {
    let start = format!("text {sequence}");
    l.tr_args(
        Key::MessageReactLabel,
        &duydas_i18n::args!(start = start.as_str()),
    )
}

fn open_invites() -> conversation::Message {
    conversation::Message::Manage(manage::Message::Open(manage::Page::Invites))
}

fn english() -> Localizer {
    Localizer::new(UiLocale::SHIPPED[0])
}

/// The buttons that are on or off: what each is called, whether it is on, and whether it can be
/// pressed.
fn turns(ui: &mut Ui) -> Vec<(String, bool, bool)> {
    let tree = tree(ui);
    let mut turns = Vec::new();
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        if node.role == Role::CheckBox {
            turns.push((
                node.name.clone(),
                node.checked == Some(true),
                !node.disabled,
            ));
        }
        ids.extend(tree.children(id).iter().rev());
    }
    turns
}

fn called(ui: &mut Ui) -> Vec<String> {
    turns(ui).into_iter().map(|(name, ..)| name).collect()
}

#[test]
fn an_emoji_is_put_under_a_message_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            hear(&mut ui, channel_with(&[]));
            permit(&mut ui, SEND);
            ui.take_announcements();
            push(&mut ui, &choice(&l, 5));
            let all = turns(&mut ui);
            assert_eq!(all.len(), Emoji::all().count(), "{locale:?} {size:?}");
            assert!(all.iter().all(|(_, is_on, can)| !is_on && *can));
            // The keys go to the first, and it is on the screen.
            assert_eq!(focused(&mut ui), l.tr(Key::EmojiThumbsUp));
            let first = l.tr(Key::EmojiThumbsUp);
            assert!(!in_tree(&mut ui, &first).offscreen, "{locale:?} {size:?}");
            push(&mut ui, &l.tr(Key::EmojiHeart));
            assert_eq!(asked(&commands), [react("❤\u{fe0f}", true)]);
            assert!(turns(&mut ui).is_empty(), "the choice is closed");
            assert_eq!(focused(&mut ui), choice(&l, 5));

            answer(&mut ui, react("❤\u{fe0f}", true), Ok(Managed::Done));
            let heart = l.tr(Key::EmojiHeart);
            let name = duydas_i18n::args!(emoji = heart.as_str());
            let said = l.tr_args(Key::ReactionAdded, &name);
            assert_eq!(ui.take_announcements(), [said]);
            hear(&mut ui, now(5, &[reaction("❤\u{fe0f}", 1, true)]));
            let chip = duydas_i18n::args!(emoji = heart.as_str(), count = 1_i64);
            let chip = l.tr_args(Key::Reaction, &chip);
            assert_eq!(turns(&mut ui), [(chip, true, true)]);
        }
    }
}

#[test]
fn a_press_on_one_that_is_there_joins_it_or_takes_it_back() {
    let there = [reaction("👍", 3, true), reaction("🎉", 1, false)];
    let (mut ui, commands) = at_reactions(&there, SEND);
    let both = [
        ("Thumbs up 3".to_owned(), true, true),
        ("Party 1".to_owned(), false, true),
    ];
    assert_eq!(turns(&mut ui), both);
    push(&mut ui, "Party 1");
    assert_eq!(asked(&commands), [react("🎉", true)]);
    push(&mut ui, "Thumbs up 3");
    assert_eq!(asked(&commands), [react("👍", false)]);
    // Until there is an answer another press would do the same again. Others go on.
    push(&mut ui, "Thumbs up 3");
    assert_eq!(asked(&commands), []);
    answer(&mut ui, react("🎉", true), Ok(Managed::Done));
    push(&mut ui, "Thumbs up 3");
    assert_eq!(asked(&commands), []);
    ui.take_announcements();
    answer(&mut ui, react("👍", false), Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), ["Taken back: Thumbs up"]);
    hear(&mut ui, now(5, &[reaction("👍", 2, false)]));
    push(&mut ui, "Thumbs up 2");
    assert_eq!(asked(&commands), [react("👍", true)]);

    // The choice shows what is the user's, and takes it back too.
    hear(&mut ui, now(5, &there));
    push(&mut ui, &choice(&english(), 5));
    let on = turns(&mut ui).into_iter().filter(|(_, is_on, _)| *is_on);
    let on: Vec<_> = on.map(|(name, ..)| name).collect();
    assert_eq!(on, ["Thumbs up 3", "Thumbs up"]);
    answer(&mut ui, react("👍", true), Ok(Managed::Done));
    push(&mut ui, "Thumbs up");
    assert_eq!(asked(&commands), [react("👍", false)]);
}

/// The live connection can be a moment later than the answer, or gone.
#[test]
fn what_the_user_did_is_shown_once_it_is_answered() {
    let (mut ui, commands) = at_reactions(&[reaction("👍", 3, false)], SEND);
    let go = |ui: &mut Ui, name: &str, what: Manage| {
        push(ui, name);
        assert_eq!(asked(&commands), std::slice::from_ref(&what));
        answer(ui, what, Ok(Managed::Done));
    };
    go(&mut ui, "Thumbs up 3", react("👍", true));
    assert_eq!(turns(&mut ui), [("Thumbs up 4".to_owned(), true, true)]);
    go(&mut ui, "Thumbs up 4", react("👍", false));
    assert_eq!(turns(&mut ui), [("Thumbs up 3".to_owned(), false, true)]);
    // One that was not there, and that nobody else has.
    push(&mut ui, &choice(&english(), 5));
    go(&mut ui, "Fire", react("🔥", true));
    assert_eq!(called(&mut ui), ["Thumbs up 3", "Fire 1"]);
    go(&mut ui, "Fire 1", react("🔥", false));
    assert_eq!(called(&mut ui), ["Thumbs up 3"]);
    // The live connection knows how it is with everyone's.
    hear(&mut ui, now(5, &[reaction("👍", 7, true)]));
    assert_eq!(turns(&mut ui), [("Thumbs up 7".to_owned(), true, true)]);

    // Nothing is counted twice, whatever else happened between that and the answer.
    push(&mut ui, "Thumbs up 7");
    hear(&mut ui, now(5, &[reaction("👍", 6, false)]));
    hear(&mut ui, now(5, &[reaction("👍", 8, true)]));
    answer(&mut ui, react("👍", false), Ok(Managed::Done));
    assert_eq!(called(&mut ui), ["Thumbs up 8"]);
    // What others do meanwhile is not taken for it.
    push(&mut ui, "Thumbs up 8");
    hear(&mut ui, now(5, &[reaction("👍", 9, true)]));
    hear(&mut ui, now(4, &[reaction("🎉", 1, false)]));
    answer(&mut ui, react("👍", false), Ok(Managed::Done));
    assert_eq!(called(&mut ui), ["Party 1", "Thumbs up 8"]);

    // The number may be that of another message by now.
    push(&mut ui, "Thumbs up 8");
    hear(&mut ui, Event::NewLogs);
    answer(&mut ui, react("👍", true), Ok(Managed::Done));
    assert_eq!(turns(&mut ui)[1], ("Thumbs up 8".to_owned(), false, true));
    // Another channel has messages with these numbers too.
    push(&mut ui, "Thumbs up 8");
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    answer(&mut ui, react("👍", true), Ok(Managed::Done));
    assert_eq!(called(&mut ui), [""; 0]);
}

#[test]
fn a_channel_that_was_shown_again_has_the_right_count() {
    let (mut ui, commands) = at_reactions(&[reaction("👍", 3, false)], SEND);
    let away_and_back = |ui: &mut Ui, meanwhile: Event, then: &[Reaction]| {
        push(ui, "#oyun");
        hear(ui, shown(9, 1..7, false));
        hear(ui, meanwhile);
        push(ui, "#genel");
        hear(ui, channel_with(then));
    };
    // It was loaded with what the user did in it.
    push(&mut ui, "Thumbs up 3");
    let with_mine = reaction("👍", 4, true);
    away_and_back(&mut ui, now(5, &[]), std::slice::from_ref(&with_mine));
    answer(&mut ui, react("👍", true), Ok(Managed::Done));
    assert_eq!(called(&mut ui), ["Thumbs up 4"]);
    // It was loaded before that, and the message of the other channel has the same number.
    push(&mut ui, "Thumbs up 4");
    let elsewhere = Event::Reactions {
        channel_id: 9,
        sequence: 5,
        reactions: vec![reaction("👍", 1, false)],
    };
    away_and_back(&mut ui, elsewhere, &[with_mine]);
    answer(&mut ui, react("👍", false), Ok(Managed::Done));
    assert_eq!(called(&mut ui), ["Thumbs up 3"]);
    drop(commands);
}

#[test]
fn what_the_user_put_there_looks_different() {
    use duydas_render::{Canvas, Color, Renderer, Scene};
    let drawn = |mine| {
        let (mut ui, _commands) = at_reactions(&[reaction("👍", 3, mine)], SEND);
        let mut scene = Scene::new();
        ui.draw(&mut scene);
        let black = Color::rgb(0, 0, 0);
        let (width, height) = SIZES[0];
        let mut canvas = Canvas::new(width, height, black).expect("canvas");
        Renderer::new().render(&mut scene, &mut canvas, black);
        let gold = duydas_toolkit::Theme::DARK.primary;
        let gold = u32::from_be_bytes([0, gold.r, gold.g, gold.b]);
        let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        all.filter(|&(x, y)| canvas.pixel(x, y) == Some(gold))
            .count()
    };
    // The button to send has the color too.
    assert!(drawn(true) > drawn(false));
}

#[test]
fn the_same_emoji_can_be_on_its_way_to_several_messages() {
    let (mut ui, commands) = at_reactions(&[], SEND);
    let fire = |channel_id, sequence| Manage::React {
        channel_id,
        sequence,
        emoji: emoji("🔥"),
        add: true,
    };
    let pick = |ui: &mut Ui, sequence| {
        push(ui, &choice(&english(), sequence));
        push(ui, "Fire");
        asked(&commands)
    };
    assert_eq!(pick(&mut ui, 5), [fire(3, 5)]);
    assert_eq!(pick(&mut ui, 5), []);
    assert_eq!(pick(&mut ui, 4), [fire(3, 4)]);
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    assert_eq!(pick(&mut ui, 5), [fire(9, 5)]);
}

/// Tab goes on from there, also if the keys did not open it.
#[test]
fn tab_goes_through_the_choice_however_it_was_opened() {
    let l = english();
    let expected: Vec<_> = Emoji::all()
        .map(|emoji| conversation::emoji_name(&l, emoji))
        .collect();
    let opened: [fn(&mut Ui, &str); 2] = [push, click_on];
    for open in opened {
        let (mut ui, _commands) = at_reactions(&[], SEND);
        open(&mut ui, &choice(&l, 5));
        let mut there = vec![focused(&mut ui)];
        for _ in 1..expected.len() {
            press(&mut ui, KeyName::Tab, false);
            there.push(focused(&mut ui));
        }
        assert_eq!(there, expected);
        // Closed again, the keys are where it was opened.
        open(&mut ui, &choice(&l, 5));
        assert_eq!(called(&mut ui), [""; 0]);
        assert_eq!(focused(&mut ui), choice(&l, 5));
    }
}

/// Whoever goes through the messages with the arrow keys hears it, but not what could be put there.
#[test]
fn a_message_is_called_after_what_is_under_it_too() {
    let there = [reaction("👍", 3, true), reaction("🎉", 1, false)];
    let (mut ui, _commands) = at_reactions(&there, SEND);
    let row = |ui: &mut Ui| {
        let is_it =
            |node: &access::Node| node.role == Role::ListItem && node.name.contains("text 5");
        walk(ui, is_it).expect("the message").name
    };
    assert!(row(&mut ui).ends_with("text 5 👍 3 🎉 1"));
    push(&mut ui, &choice(&english(), 5));
    assert!(row(&mut ui).ends_with("text 5 👍 3 🎉 1"));
}

#[test]
fn what_is_under_a_message_has_one_order() {
    let there = [
        reaction("🦀", 2, false),
        reaction("❌", 1, false),
        reaction("🐧", 9, true),
        reaction("👍", 1, false),
    ];
    let (mut ui, commands) = at_reactions(&there, SEND);
    // A newer server may know more. Nobody can press those here.
    let all = [
        ("Thumbs up 1".to_owned(), false, true),
        ("Cross mark 1".to_owned(), false, true),
        ("🐧 9".to_owned(), true, false),
        ("🦀 2".to_owned(), false, false),
    ];
    assert_eq!(turns(&mut ui), all);
    click_on(&mut ui, "🦀 2");
    assert_eq!(asked(&commands), []);
}

fn click_on(ui: &mut Ui, name: &str) {
    let point = middle(ui, name);
    click(ui, point);
}

#[test]
fn whoever_may_not_write_can_only_take_theirs_back() {
    let there = [reaction("👍", 3, true), reaction("🎉", 1, false)];
    let (mut ui, commands) = at_reactions(&there, SEND);
    push(&mut ui, &choice(&english(), 5));
    // Rights that are the same do not close it.
    permit(&mut ui, SEND);
    assert_eq!(turns(&mut ui).len(), 2 + Emoji::all().count());
    permit(&mut ui, Permissions::empty());
    let both = [
        ("Thumbs up 3".to_owned(), true, true),
        ("Party 1".to_owned(), false, false),
    ];
    assert_eq!(turns(&mut ui), both);
    assert!(!has_button(&mut ui, &choice(&english(), 5)));
    click_on(&mut ui, "Party 1");
    assert_eq!(asked(&commands), []);
    push(&mut ui, "Thumbs up 3");
    assert_eq!(asked(&commands), [react("👍", false)]);
    // It does not open again by itself.
    permit(&mut ui, SEND);
    assert_eq!(turns(&mut ui).len(), 2);
}

#[test]
fn the_choice_closes_with_its_button_and_goes_with_its_message() {
    let l = &english();
    let (mut ui, commands) = at_reactions(&[], SEND);
    let count = Emoji::all().count();
    push(&mut ui, &choice(l, 5));
    push(&mut ui, &choice(l, 5));
    assert_eq!(called(&mut ui), [""; 0]);
    // There is one at a time.
    push(&mut ui, &choice(l, 5));
    push(&mut ui, &choice(l, 4));
    assert_eq!(turns(&mut ui).len(), count);
    push(&mut ui, "Fire");
    let fire = Manage::React {
        channel_id: 3,
        sequence: 4,
        emoji: emoji("🔥"),
        add: true,
    };
    assert_eq!(asked(&commands), [fire]);

    let gone = |sequence| Event::Deleted {
        channel_id: 3,
        sequence,
    };
    push(&mut ui, &choice(l, 5));
    hear(&mut ui, gone(3));
    assert_eq!(turns(&mut ui).len(), count);
    hear(&mut ui, gone(5));
    assert_eq!(turns(&mut ui).len(), 0);
    push(&mut ui, &choice(l, 6));
    say_to(&mut ui, open_invites());
    push(&mut ui, &words(Key::PageClose));
    assert_eq!(turns(&mut ui).len(), 0);
    push(&mut ui, &choice(l, 6));
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    assert_eq!(turns(&mut ui).len(), 0);
    push(&mut ui, &choice(l, 6));
    assert_eq!(turns(&mut ui).len(), count);
    hear(&mut ui, shown(9, 1..7, false));
    assert_eq!(turns(&mut ui).len(), 0, "the channel began anew");
}

#[test]
fn what_comes_for_others_changes_nothing_here() {
    let there = [reaction("👍", 3, true)];
    let (mut ui, _commands) = at_reactions(&there, SEND);
    // Of another channel, and of a message that is not here.
    let other = Event::Reactions {
        channel_id: 9,
        sequence: 5,
        reactions: Vec::new(),
    };
    hear(&mut ui, other);
    hear(&mut ui, now(77, &[reaction("🎉", 1, false)]));
    assert_eq!(called(&mut ui), ["Thumbs up 3"]);
    hear(&mut ui, now(6, &[reaction("🎉", 1, false)]));
    assert_eq!(called(&mut ui), ["Thumbs up 3", "Party 1"]);
    hear(&mut ui, now(5, &[]));
    assert_eq!(called(&mut ui), ["Party 1"]);
}

#[test]
fn what_did_not_work_is_told_and_can_be_tried_again() {
    let (mut ui, commands) = at_reactions(&[reaction("👍", 3, false)], SEND);
    let mut before = None;
    for (why, key) in [
        (Unmanaged::NotAllowed, Key::ReactionNotAllowed),
        (Unmanaged::TooFast, Key::ManageTooFast),
        (Unmanaged::Unreachable, Key::ManageUnreachable),
        (Unmanaged::MayBeDone, Key::ManageMayBeDone),
        (Unmanaged::Failed, Key::ManageFailed),
    ] {
        push(&mut ui, "Thumbs up 3");
        assert_eq!(asked(&commands), [react("👍", true)], "{why:?}");
        // What did not work before is not said of this one.
        if let Some(before) = before.replace(words(key)) {
            assert!(!is_in_tree(&mut ui, &before), "{before}");
        }
        answer(&mut ui, react("👍", true), Err(why));
        assert_eq!(ui.take_announcements(), [words(key)]);
        assert!(is_in_tree(&mut ui, &words(key)), "{why:?}");
    }
}

/// It would seem to be about what is done there.
#[test]
fn what_did_not_work_is_told_in_other_words_on_a_page() {
    let (mut ui, _commands) = at_reactions(&[reaction("👍", 3, false)], SEND);
    push(&mut ui, "Thumbs up 3");
    say_to(&mut ui, open_invites());
    ui.take_announcements();
    answer(&mut ui, react("👍", true), Err(Unmanaged::MayBeDone));
    assert_eq!(ui.take_announcements(), [words(Key::ReactionUncertain)]);
    assert!(is_in_tree(&mut ui, &words(Key::ReactionUncertain)));
}

/// It is not for the user to wait for, and what they type is theirs.
#[test]
fn an_answer_does_not_take_the_keys() {
    let (mut ui, commands) = at_reactions(&[reaction("👍", 3, false)], SEND);
    push(&mut ui, "Thumbs up 3");
    say_to(&mut ui, conversation::Message::Edit(Action::SelectAll));
    let composer = find(&mut ui, Cursor::Text, (0..720).rev().map(|y| (400, y)));
    click(&mut ui, composer);
    type_text(&mut ui, "ev");
    answer(&mut ui, react("👍", true), Err(Unmanaged::Unreachable));
    type_text(&mut ui, "et");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(3, "evet".to_owned())]);
}

/// The button is gone with the last who had it there, and with it what had the keys.
#[test]
fn the_keys_are_somewhere_after_the_last_one_took_it_back() {
    let (mut ui, commands) = at_reactions(&[reaction("👍", 1, true)], SEND);
    // Up to the message, and past its buttons "Reply" and "React".
    press(&mut ui, KeyName::Tab, true);
    press(&mut ui, KeyName::End, false);
    press(&mut ui, KeyName::ArrowUp, false);
    for _ in 0..3 {
        press(&mut ui, KeyName::Tab, false);
    }
    assert_eq!(focused(&mut ui), "Thumbs up 1");
    press(&mut ui, KeyName::Space, false);
    assert_eq!(asked(&commands), [react("👍", false)]);
    hear(&mut ui, now(5, &[]));
    answer(&mut ui, react("👍", false), Ok(Managed::Done));
    assert!(focused(&mut ui).ends_with("text 5"));
    press(&mut ui, KeyName::ArrowDown, false);
    assert!(focused(&mut ui).ends_with("text 6"));
}

/// The messages of another channel have the same numbers.
#[test]
fn the_keys_do_not_go_to_the_same_number_in_another_channel() {
    let (mut ui, _commands) = at_reactions(&[], SEND);
    push(&mut ui, &choice(&english(), 5));
    push(&mut ui, "Fire");
    push(&mut ui, "#oyun");
    hear(&mut ui, shown(9, 1..7, false));
    type_text(&mut ui, "a");
    assert_eq!(conversation(&ui).draft().text(), "a");
}

#[test]
fn every_emoji_has_a_name_of_its_own() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let mut names: Vec<_> = Emoji::all()
            .map(|emoji| conversation::emoji_name(&l, emoji))
            .collect();
        for (name, emoji) in names.iter().zip(Emoji::all()) {
            assert!(!name.is_empty() && name != emoji.as_str(), "{emoji:?}");
        }
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Emoji::all().count(), "{locale:?}");
    }
}
