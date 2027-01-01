//! Calls: who is in one, the user's own, and the devices for it.

use duydas_client::calls::held::Why as NoKey;
use duydas_client::calls::{News, State as At, Talk, Why};
use duydas_client::voice::{Config, Connected, Device};
use duydas_proto::v1::{CallMember, ErrorCode};

use super::*;
use crate::app::conversation::Message as Say;

fn has_calls(most_in_call: u32) -> Event {
    Event::Online {
        longest: 100,
        longest_file: 0,
        user_id: 1,
        most_in_call,
    }
}

/// Someone who may join calls on a server that has some, in the first channel.
fn at_calls_in(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(locale, size, scale);
    permit(&mut ui, Permissions::CONNECT);
    hear(&mut ui, has_calls(25));
    ui.take_announcements();
    commands.try_iter().count();
    (ui, commands)
}

fn at_calls() -> (Ui, Receiver<Command>) {
    at_calls_in(UiLocale::SHIPPED[0], SIZES[0], 1.0)
}

/// The same, in the call of that channel.
fn in_call() -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = at_calls();
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, At::In { channel_id: 3 });
    ui.take_announcements();
    commands.try_iter().count();
    (ui, commands)
}

fn is(ui: &mut Ui, state: At) {
    hear(ui, Event::Call(News::State(state)));
}

fn over(why: Why) -> At {
    At::Out { why: Some(why) }
}

/// Of each: their number, which is that of their source too, whether they are muted, and whether they
/// may speak.
fn members(channel_id: u64, all: &[(u64, bool, bool)]) -> Event {
    let member = |&(id, muted, may_speak): &(u64, bool, bool)| CallMember {
        user_id: id,
        name: format!("ğ{id}"),
        ssrc: u32::try_from(id).expect("small"),
        muted,
        may_speak,
    };
    Event::InCall {
        channel_id,
        members: all.iter().map(member).collect(),
    }
}

fn of(channel: &str, key: Key) -> String {
    let channel = duydas_i18n::args!(channel = channel);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &channel)
}

fn device(id: &str, name: &str, default: bool) -> Device {
    Device {
        id: id.to_owned(),
        name: name.to_owned(),
        default,
    }
}

fn joined(commands: &Receiver<Command>) -> Option<(u64, Config)> {
    commands.try_iter().find_map(|command| match command {
        Command::JoinCall(channel_id, devices, Talk::Open) => Some((channel_id, devices)),
        _ => None,
    })
}

#[test]
fn a_call_is_joined_and_left_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let place = format!("{locale:?} {size:?}");
            let (mut ui, commands) = at_calls_in(locale, size, scale);
            let join = middle(&mut ui, &l.tr(Key::CallJoin));
            click(&mut ui, join);
            assert_eq!(joined(&commands), Some((3, Config::default())), "{place}");
            let channel = duydas_i18n::args!(channel = "genel");
            let joining = l.tr_args(Key::CallJoining, &channel);
            assert_eq!(
                ui.take_announcements(),
                std::slice::from_ref(&joining),
                "{place}"
            );
            assert!(!in_tree(&mut ui, &joining).offscreen, "{place}");
            assert!(!is_in_tree(&mut ui, &l.tr(Key::CallJoin)), "{place}");

            is(&mut ui, At::In { channel_id: 3 });
            let there = l.tr_args(Key::CallIn, &channel);
            assert_eq!(
                ui.take_announcements(),
                std::slice::from_ref(&there),
                "{place}"
            );
            for said in [&there, &l.tr(Key::CallMute), &l.tr(Key::CallLeave)] {
                assert!(!in_tree(&mut ui, said).offscreen, "{place} {said}");
            }
            // The keys went to where the user can do something about their voice.
            press(&mut ui, KeyName::Enter, false);
            assert!(matches!(commands.try_recv(), Ok(Command::Mute(true))));
            assert_eq!(ui.take_announcements(), [l.tr(Key::CallMutedNow)]);
            assert_eq!(focused(&mut ui), l.tr(Key::CallUnmute), "{place}");
            press(&mut ui, KeyName::Enter, false);
            assert!(matches!(commands.try_recv(), Ok(Command::Mute(false))));
            assert_eq!(ui.take_announcements(), [l.tr(Key::CallHeardNow)]);

            let leave = middle(&mut ui, &l.tr(Key::CallLeave));
            click(&mut ui, leave);
            assert!(matches!(commands.try_recv(), Ok(Command::LeaveCall)));
            assert_eq!(ui.take_announcements(), [l.tr(Key::CallLeft)], "{place}");
            assert!(!is_in_tree(&mut ui, &there), "{place}");
            // And the keys are back where messages are written.
            type_text(&mut ui, "a");
            assert_eq!(conversation(&ui).draft().text(), "a", "{place}");
        }
    }
}

#[test]
fn only_who_may_join_a_call_can() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let join = words(Key::CallJoin);
    let microphone = words(Key::SettingsMicrophone);
    permit(&mut ui, Permissions::CONNECT);
    assert!(!has_button(&mut ui, &join), "the server has none");
    push(&mut ui, &words(Key::SettingsTitle));
    assert!(!is_in_tree(&mut ui, &microphone));
    hear(&mut ui, has_calls(2));
    assert!(is_in_tree(&mut ui, &microphone));
    push(&mut ui, &words(Key::PageClose));
    assert!(has_button(&mut ui, &join));
    permit(&mut ui, Permissions::SPEAK);
    assert!(!has_button(&mut ui, &join));
    permit(&mut ui, Permissions::CONNECT);
    hear(&mut ui, Event::Offline(Offline::Unreachable));
    assert!(!has_button(&mut ui, &join), "nobody would hear of it");
}

/// It is there on every page, and beside the messages of other channels.
#[test]
fn a_call_goes_on_wherever_the_user_looks() {
    let (mut ui, commands) = in_call();
    let there = of("genel", Key::CallIn);
    say_to(&mut ui, Say::Show(9));
    assert!(is_in_tree(&mut ui, &there));
    open_page(&mut ui, Page::People);
    assert!(is_in_tree(&mut ui, &there));
    say_to(&mut ui, Say::Close);
    // From there the user can go into another one, and what is said of the first is late.
    commands.try_iter().count();
    push(&mut ui, &words(Key::CallJoin));
    assert_eq!(joined(&commands), Some((9, Config::default())));
    let joining = of("oyun", Key::CallJoining);
    is(&mut ui, At::In { channel_id: 3 });
    assert!(is_in_tree(&mut ui, &joining));
    is(&mut ui, At::Out { why: None });
    is(&mut ui, At::Joining { channel_id: 9 });
    is(&mut ui, At::In { channel_id: 9 });
    assert!(is_in_tree(&mut ui, &of("oyun", Key::CallIn)));
    push(&mut ui, &words(Key::CallLeave));
    ui.take_announcements();
    is(&mut ui, over(Why::NoWay));
    is(&mut ui, At::In { channel_id: 9 });
    assert!(!is_in_tree(&mut ui, &of("oyun", Key::CallIn)));
    assert!(ui.take_announcements().is_empty(), "they have left it");
}

/// Also if they did something with the call while they were asked, or with a message before.
#[test]
fn whoever_stays_goes_on_where_they_write() {
    let (mut ui, commands) = at_calls();
    hear(
        &mut ui,
        Event::Pending(vec![pending(9, "a", State::Waiting)]),
    );
    say_to(&mut ui, Say::Show(9));
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, At::In { channel_id: 9 });
    let broken = News::Devices {
        microphone: false,
        speakers: true,
    };
    hear(&mut ui, Event::Call(broken));
    open_page(&mut ui, Page::People);
    say_to(&mut ui, Say::Show(3));
    // Nothing is shown now, and the list of channels is where they go on.
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    commands.try_iter().count();
    want_out(&mut ui);
    push(&mut ui, &words(Key::CallReconnect));
    assert_eq!(joined(&commands), Some((9, Config::default())));
    push(&mut ui, &words(Key::Cancel));
    assert_eq!(focused(&mut ui), "#oyun");
}

/// It broke just as the user went on to another one, which is what they see soon after.
#[test]
fn a_late_end_does_not_take_the_keys() {
    let (mut ui, commands) = in_call();
    say_to(&mut ui, Say::Show(9));
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, over(Why::NoWay));
    is(&mut ui, At::Joining { channel_id: 9 });
    assert_eq!(focused(&mut ui), words(Key::CallMute));
    is(&mut ui, At::In { channel_id: 9 });
    commands.try_iter().count();
    press(&mut ui, KeyName::Enter, false);
    assert!(matches!(commands.try_recv(), Ok(Command::Mute(true))));
}

/// They want to sign out, and are asked first. Meanwhile the others hear them.
#[test]
fn whoever_is_about_to_leave_can_still_mute_themselves() {
    let (mut ui, commands) = in_call();
    let waiting = pending(3, "bekleyen", State::Waiting);
    hear(&mut ui, Event::Pending(vec![waiting]));
    want_out(&mut ui);
    assert!(has_button(&mut ui, &words(Key::SignOutAnyway)));
    // The keys are on the question, and not on the microphone. And back they go to the messages.
    for draft in ["a", "aa"] {
        assert_eq!(focused(&mut ui), words(Key::Cancel));
        press(&mut ui, KeyName::Enter, false);
        type_text(&mut ui, "a");
        assert_eq!(conversation(&ui).draft().text(), draft);
        want_out(&mut ui);
    }
    // From another page they go back to that page.
    press(&mut ui, KeyName::Enter, false);
    open_page(&mut ui, Page::Search);
    want_out(&mut ui);
    assert_eq!(focused(&mut ui), words(Key::Cancel));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
    want_out(&mut ui);
    assert_eq!(focused(&mut ui), words(Key::Cancel));
    commands.try_iter().count();
    push(&mut ui, &words(Key::CallMute));
    assert!(matches!(commands.try_recv(), Ok(Command::Mute(true))));
    push(&mut ui, &words(Key::CallLeave));
    assert!(matches!(commands.try_recv(), Ok(Command::LeaveCall)));
    assert!(!has_button(&mut ui, &words(Key::CallUnmute)));
    assert!(has_button(&mut ui, &words(Key::SignOutAnyway)));
    assert_eq!(focused(&mut ui), words(Key::Cancel));
}

/// As if they had been asked on this page.
fn want_out(ui: &mut Ui) {
    ui.update(Message::SignOut);
    draw(ui);
}

/// The button is there, so that is where they come back to.
#[test]
fn whoever_stays_is_in_the_settings_again() {
    let (mut ui, commands) = in_call();
    let waiting = pending(3, "bekleyen", State::Waiting);
    hear(&mut ui, Event::Pending(vec![waiting]));
    commands.try_iter().count();
    push(&mut ui, &words(Key::SettingsTitle));
    push(&mut ui, &words(Key::SignOut));
    // The call goes on, and what is done about it does not take the keys from the question.
    push(&mut ui, &words(Key::CallMute));
    assert!(matches!(commands.try_recv(), Ok(Command::Mute(true))));
    let broken = News::Devices {
        microphone: false,
        speakers: true,
    };
    hear(&mut ui, Event::Call(broken));
    push(&mut ui, &words(Key::CallReconnect));
    assert!(joined(&commands).is_some());
    is(&mut ui, At::In { channel_id: 3 });
    assert_eq!(focused(&mut ui), words(Key::Cancel));
    press(&mut ui, KeyName::Enter, false);
    assert!(
        commands
            .try_iter()
            .all(|it| !matches!(it, Command::Mute(_)))
    );
    assert!(has_button(&mut ui, &words(Key::SignOut)));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    push(&mut ui, &words(Key::PageClose));
    type_text(&mut ui, "a");
    assert_eq!(conversation(&ui).draft().text(), "a");
}

/// All that can be wrong with a call at once, in the smallest window, and a session that is not kept.
#[test]
fn a_call_leaves_room_for_the_channels_and_the_settings() {
    for locale in UiLocale::selectable() {
        let l = Localizer::new(locale);
        let (mut ui, _commands) = open(locale, SIZES[1], 1.0);
        let account = Account {
            is_kept: false,
            ..account()
        };
        hear(&mut ui, Event::SignedIn(account));
        let long = "ç".repeat(100);
        hear(&mut ui, Event::Channels(vec![channel_of(3, &long)]));
        hear(&mut ui, has_calls(25));
        permit(&mut ui, Permissions::CONNECT);
        ui.update(Message::Talk(Talks::Held(Some(Held::F(8)))));
        push(&mut ui, &l.tr(Key::CallJoin));
        is(&mut ui, At::In { channel_id: 3 });
        let broken = News::Devices {
            microphone: false,
            speakers: false,
        };
        hear(&mut ui, Event::Call(broken));
        hear(&mut ui, Event::Call(News::NoKey(NoKey::Unsupported)));
        assert!(is_in_view(&mut ui, &l.tr(Key::SettingsTitle)), "{locale:?}");
        let mut seen = Vec::new();
        for _ in 0..20 {
            press(&mut ui, KeyName::Tab, false);
            // The page's heading is called the same as the button that leads to it.
            let tree = tree(&mut ui);
            let node = tree.focus().and_then(|id| tree.get(id)).expect("a focus");
            assert!(!node.offscreen, "{locale:?}: {}", node.name);
            seen.push(node.name.clone());
        }
        for key in [
            Key::CallMute,
            Key::CallLeave,
            Key::CallReconnect,
            Key::SettingsTitle,
        ] {
            assert!(seen.contains(&l.tr(key)), "{locale:?}: {key:?} in {seen:?}");
        }
        assert!(seen.contains(&format!("#{long}")));
        // What is wrong is above the buttons, and can be read without a pointer.
        let broken = l.tr(Key::CallMicrophoneBroken);
        push_focus(&mut ui, &l.tr(Key::CallMute));
        press(&mut ui, KeyName::Home, false);
        assert!(is_in_view(&mut ui, &broken), "{locale:?}");
    }
}

/// Goes on with Tab until this has the keys.
fn push_focus(ui: &mut Ui, name: &str) {
    for _ in 0..40 {
        if focused(ui) == name {
            return;
        }
        press(ui, KeyName::Tab, false);
    }
    panic!("{name} never has the keys");
}

fn point(ui: &mut Ui, (x, y): (i32, i32), pressed: bool) {
    move_to(ui, (x, y));
    ui.event(WindowEvent::PointerButton {
        button: PointerButton::Left,
        pressed,
        x,
        y,
    });
    draw(ui);
}

/// Someone presses "Mute", or twice to join. None of it may open the microphone.
#[test]
fn no_press_that_comes_late_opens_the_microphone() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let elsewhere = over(Why::Refused(ErrorCode::CALL_ELSEWHERE));
    let in_call_with = |works| {
        let (mut ui, commands) = in_call();
        let news = News::Devices {
            microphone: works,
            speakers: works,
        };
        hear(&mut ui, Event::Call(news));
        (ui, commands)
    };
    for (key, works) in [Key::CallMute, Key::CallLeave]
        .into_iter()
        .flat_map(|key| [(key, true), (key, false)])
    {
        // The call ends just before the press, or in the middle of it.
        let (mut ui, commands) = in_call_with(works);
        let at = middle(&mut ui, &l.tr(key));
        is(&mut ui, elsewhere.clone());
        click(&mut ui, at);
        assert_eq!(joined(&commands), None, "{key:?} {works}");
        let (mut ui, commands) = in_call_with(works);
        let at = middle(&mut ui, &l.tr(key));
        point(&mut ui, at, true);
        is(&mut ui, elsewhere.clone());
        point(&mut ui, at, false);
        assert_eq!(joined(&commands), None, "{key:?}");
        // The same with the keys, wherever they were.
        let (mut ui, commands) = in_call();
        push(&mut ui, &l.tr(Key::CallMute));
        push(&mut ui, &l.tr(Key::CallUnmute));
        if key == Key::CallLeave {
            press(&mut ui, KeyName::Tab, false);
        }
        assert_eq!(focused(&mut ui), l.tr(key));
        is(&mut ui, elsewhere.clone());
        assert_eq!(focused(&mut ui), l.tr(Key::CallClose), "{key:?}");
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(joined(&commands), None, "{key:?}");
    }

    // Who is muted stays so in the next call, and is told.
    let (mut ui, commands) = in_call();
    push(&mut ui, &l.tr(Key::CallMute));
    push(&mut ui, &l.tr(Key::CallLeave));
    ui.take_announcements();
    commands.try_iter().count();
    push(&mut ui, &l.tr(Key::CallJoin));
    let joining = format!(
        "{} {}",
        of("genel", Key::CallJoining),
        l.tr(Key::CallMutedNow)
    );
    assert_eq!(ui.take_announcements(), [joining]);
    assert_eq!(focused(&mut ui), l.tr(Key::CallLeave));
    press(&mut ui, KeyName::Enter, false);
    let is_opened = |command| matches!(command, Command::Mute(false));
    assert!(!commands.try_iter().any(is_opened));
}

/// Each time that the user goes into a call, and not when its buttons are there anew.
#[test]
fn the_keys_go_to_the_call_once() {
    let (mut ui, commands) = in_call();
    assert_eq!(focused(&mut ui), words(Key::CallMute));
    open_page(&mut ui, Page::Search);
    type_text(&mut ui, "a");
    is(&mut ui, At::Joining { channel_id: 3 });
    is(&mut ui, At::In { channel_id: 3 });
    type_text(&mut ui, "b");
    is(&mut ui, over(Why::NoWay));
    type_text(&mut ui, "c");
    assert_eq!(focused(&mut ui), words(Key::SearchLabel));
    // What the user does with the call takes the keys to where they do something else next.
    for page in [Page::People, Page::Invites, Page::Search] {
        say_to(&mut ui, Say::Close);
        push(&mut ui, &words(Key::CallJoin));
        open_page(&mut ui, page);
        commands.try_iter().count();
        let start = focused(&mut ui);
        let leave = middle(&mut ui, &words(Key::CallLeave));
        click(&mut ui, leave);
        assert!(
            commands
                .try_iter()
                .any(|it| matches!(it, Command::LeaveCall))
        );
        assert!(!start.is_empty(), "{page:?}");
        assert_eq!(focused(&mut ui), start, "{page:?}");
    }
    // Also if there is no channel any more.
    say_to(&mut ui, Say::Close);
    push(&mut ui, &words(Key::CallJoin));
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    is(&mut ui, over(Why::Refused(ErrorCode::NOT_ALLOWED)));
    assert_eq!(focused(&mut ui), words(Key::CallClose));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), "#oyun");
}

/// The end of the call before is told late, and the user closes what it says of the next one.
#[test]
fn no_call_goes_on_that_is_not_shown() {
    let (mut ui, commands) = in_call();
    say_to(&mut ui, Say::Show(9));
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, over(Why::NoWay));
    commands.try_iter().count();
    push(&mut ui, &words(Key::CallClose));
    assert!(matches!(commands.try_recv(), Ok(Command::LeaveCall)));
    // If they do not, it is shown that they are in it.
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, over(Why::NoWay));
    is(&mut ui, At::Joining { channel_id: 9 });
    is(&mut ui, At::In { channel_id: 9 });
    assert!(has_button(&mut ui, &words(Key::CallMute)));
}

#[test]
fn a_long_name_leaves_room_for_the_rest() {
    for locale in UiLocale::selectable() {
        let l = Localizer::new(locale);
        let (mut ui, _commands) = at_calls_in(locale, SIZES[1], 1.0);
        let channels = vec![channel_of(3, &"語".repeat(100)), channel_of(9, "oyun")];
        hear(&mut ui, Event::Channels(channels));
        push(&mut ui, &l.tr(Key::CallJoin));
        is(&mut ui, At::In { channel_id: 3 });
        hear(
            &mut ui,
            Event::Call(News::Devices {
                microphone: false,
                speakers: false,
            }),
        );
        for key in [
            Key::CallMute,
            Key::CallLeave,
            Key::CallReconnect,
            Key::PeopleOpen,
        ] {
            assert!(
                !in_tree(&mut ui, &l.tr(key)).offscreen,
                "{locale:?} {key:?}"
            );
        }
        // Beside the buttons it would have a narrow column with many lines.
        let title = in_tree(&mut ui, &format!("#{}", "語".repeat(100))).bounds;
        let people = in_tree(&mut ui, &l.tr(Key::PeopleOpen)).bounds;
        assert!(
            people.y >= title.y + title.height.cast_signed(),
            "{locale:?}"
        );
        // The button to join comes back when the call is over, and not under the pointer.
        is(&mut ui, over(Why::NoWay));
        let now = in_tree(&mut ui, &l.tr(Key::PeopleOpen)).bounds;
        assert!(has_button(&mut ui, &l.tr(Key::CallJoin)));
        assert_eq!((now.x, now.y), (people.x, people.y), "{locale:?}");
        let attach = in_tree(&mut ui, &l.tr(Key::ComposerSend));
        assert!(!attach.offscreen, "{locale:?}");
        type_text(&mut ui, "");
        let channel = duydas_i18n::args!(channel = "語".repeat(100));
        let composer = in_tree(&mut ui, &l.tr_args(Key::ComposerPlaceholder, &channel));
        assert!(
            !composer.offscreen && composer.bounds.height > 20,
            "{locale:?}"
        );
    }
}

#[test]
fn everyone_sees_who_is_in_a_call_and_who_speaks() {
    let (mut ui, _commands) = at_calls();
    let speaking = |id| named(Key::CallSpeaking, &format!("ğ{id}"));
    let muted = |id| named(Key::CallMuted, &format!("ğ{id}"));
    // In the user's own call each name but theirs is a button.
    hear(&mut ui, members(9, &[(4, false, true), (5, true, true)]));
    assert!(is_in_tree(&mut ui, "ğ4") && is_in_tree(&mut ui, &muted(5)));
    hear(&mut ui, members(3, &[(6, false, true)]));
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, At::In { channel_id: 3 });
    ui.take_announcements();
    // Those who were there before are not news, and nor is a call elsewhere.
    let all = [(6, false, true), (1, false, true)];
    hear(&mut ui, members(3, &all));
    hear(&mut ui, members(9, &[(4, false, true)]));
    assert!(ui.take_announcements().is_empty());
    hear(&mut ui, members(3, &[all[0], all[1], (7, false, false)]));
    let came = named(Key::CallCame, "ğ7");
    assert_eq!(ui.take_announcements(), [came]);
    // The server does not pass on what this one says. A source of nobody's is one who has just left.
    assert!(is_in_tree(&mut ui, &change(&muted(7))));
    hear(&mut ui, Event::Call(News::Speaking(vec![1, 4, 7, 99])));
    assert!(is_in_tree(&mut ui, &speaking(1)));
    assert!(is_in_tree(&mut ui, &change("ğ6")));
    let quiet = picture(&mut ui);
    // The sources of another call have nothing to do with those of this one.
    assert!(is_in_tree(&mut ui, "ğ4") && !is_in_tree(&mut ui, &speaking(4)));
    assert!(is_in_tree(&mut ui, &change(&muted(7))));
    hear(&mut ui, Event::Call(News::Speaking(vec![6])));
    assert!(!is_in_tree(&mut ui, &speaking(1)));
    // It is seen, but a reader that is at the name does not say it anew each time.
    assert!(is_in_tree(&mut ui, &change("ğ6")));
    hear(&mut ui, Event::Call(News::Speaking(vec![1, 6])));
    // One more has a ring around the disc.
    let ring = ui.app().theme().primary;
    let ring = u32::from(ring.r) << 16 | u32::from(ring.g) << 8 | u32::from(ring.b);
    let rings = |all: &[u32]| all.iter().filter(|it| *it & 0xff_ffff == ring).count();
    assert!(rings(&picture(&mut ui)) > rings(&quiet) + 10);
    hear(&mut ui, Event::Call(News::Speaking(vec![1, 99])));
    assert_eq!(picture(&mut ui), quiet);
    hear(&mut ui, Event::Call(News::Speaking(vec![6])));
    hear(&mut ui, members(3, &[all[1]]));
    let went = ["ğ6", "ğ7"].map(|name| named(Key::CallWent, name));
    assert_eq!(ui.take_announcements(), went);
    // Without a connection nobody knows, and with the next one the server says it anew.
    hear(&mut ui, Event::Offline(Offline::Unreachable));
    assert!(!is_in_tree(&mut ui, "ğ4"));
    hear(&mut ui, members(9, &[(4, false, true)]));
    hear(&mut ui, has_calls(25));
    assert!(!is_in_tree(&mut ui, "ğ4"));
    hear(&mut ui, members(9, &[(4, false, true)]));
    hear(&mut ui, members(9, &[]));
    assert!(!is_in_tree(&mut ui, "ğ4"));
}

#[test]
fn whoever_can_only_listen_is_told_so() {
    let (mut ui, _commands) = in_call();
    let only = words(Key::CallListenOnly);
    hear(&mut ui, members(3, &[(1, false, true), (6, false, false)]));
    assert!(!is_in_tree(&mut ui, &only));
    assert!(ui.take_announcements().is_empty());
    let listens = members(3, &[(1, false, false)]);
    hear(&mut ui, listens.clone());
    assert!(is_in_tree(&mut ui, &only));
    let went = named(Key::CallWent, "ğ6");
    assert_eq!(ui.take_announcements(), [went, only.clone()]);
    hear(&mut ui, listens.clone());
    assert!(ui.take_announcements().is_empty(), "once");
    push(&mut ui, &words(Key::CallMute));
    ui.take_announcements();
    push(&mut ui, &words(Key::CallUnmute));
    let heard = format!("{} {only}", words(Key::CallHeardNow));
    assert_eq!(ui.take_announcements(), [heard]);
    // The others may hear them from then on, whether they think of it or not.
    let speaks = |ui: &mut Ui| {
        hear(ui, members(3, &[(1, false, true)]));
        hear(ui, members(3, &[(1, false, true)]));
        let [said] = &ui.take_announcements()[..] else {
            panic!("once")
        };
        said.clone()
    };
    let may = words(Key::CallMaySpeak);
    let heard = format!("{may} {}", words(Key::CallHeardNow));
    assert_eq!(speaks(&mut ui), heard);
    hear(&mut ui, listens.clone());
    push(&mut ui, &words(Key::CallMute));
    ui.take_announcements();
    let muted = format!("{may} {}", words(Key::CallMutedNow));
    assert_eq!(speaks(&mut ui), muted);
    hear(&mut ui, listens.clone());
    ui.take_announcements();
    hear(&mut ui, members(3, &[]));
    assert!(ui.take_announcements().is_empty(), "they are not there");
    // Whether the list comes before the voice gets there, or after.
    let (mut ui, _commands) = at_calls();
    push(&mut ui, &words(Key::CallJoin));
    hear(&mut ui, listens);
    ui.take_announcements();
    is(&mut ui, At::In { channel_id: 3 });
    assert_eq!(
        ui.take_announcements(),
        [format!("{} {only}", of("genel", Key::CallIn))]
    );
}

/// The server does not tell someone who is not in a channel that its call is over.
#[test]
fn nobody_stays_in_the_call_of_a_channel_that_was_left() {
    let (mut ui, _commands) = at_calls();
    hear(&mut ui, members(9, &[(4, false, true)]));
    hear(&mut ui, Event::Left(9));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    // Who is in it now may be told before the list has the channel again.
    hear(&mut ui, members(3, &[(5, false, true)]));
    let both = vec![channel_of(3, "genel"), channel_of(9, "oyun")];
    hear(&mut ui, Event::Channels(both));
    assert!(!is_in_tree(&mut ui, "ğ4"));
    assert!(is_in_tree(&mut ui, "ğ5"));
}

/// They are in it with their phone.
#[test]
fn a_call_on_another_device_is_quiet_here() {
    let (mut ui, _commands) = at_calls();
    let all = [(1, false, true), (6, false, true)];
    hear(&mut ui, members(3, &all[..1]));
    hear(&mut ui, members(3, &all));
    assert!(ui.take_announcements().is_empty());
    // Also if they are in another one here.
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, At::In { channel_id: 3 });
    ui.take_announcements();
    hear(&mut ui, members(9, &all[..1]));
    hear(&mut ui, members(9, &all));
    assert!(ui.take_announcements().is_empty());
}

/// What was so while the call went on is not said of its end.
#[test]
fn the_end_is_told_without_the_rest() {
    let (mut ui, _commands) = in_call();
    push(&mut ui, &words(Key::CallMute));
    hear(&mut ui, members(3, &[(1, true, false)]));
    hear(&mut ui, Event::Call(News::Speaking(vec![1])));
    ui.take_announcements();
    is(&mut ui, over(Why::NoWay));
    let said = ui.take_announcements().join(" ");
    for key in [Key::CallMutedNow, Key::CallListenOnly] {
        assert!(!said.is_empty() && !said.contains(&words(key)), "{said}");
        assert!(!is_in_tree(&mut ui, &words(key)));
    }
    push(&mut ui, &words(Key::CallClose));
    assert!(ui.take_announcements().is_empty(), "it was over already");
}

/// It may be told again where the user is, and who spoke before the call broke does not go on.
#[test]
fn a_call_that_comes_back_begins_anew() {
    let (mut ui, _commands) = in_call();
    hear(&mut ui, members(3, &[(1, false, true)]));
    hear(&mut ui, Event::Call(News::Speaking(vec![1])));
    let speaks = named(Key::CallSpeaking, "ğ1");
    ui.take_announcements();
    is(&mut ui, At::In { channel_id: 3 });
    assert!(ui.take_announcements().is_empty());
    assert!(is_in_tree(&mut ui, &speaks));
    is(&mut ui, At::Joining { channel_id: 3 });
    is(&mut ui, At::In { channel_id: 3 });
    assert_eq!(ui.take_announcements().len(), 2);
    assert!(!is_in_tree(&mut ui, &speaks));
}

#[test]
fn it_is_said_why_a_call_is_over() {
    use ErrorCode as Code;
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, commands) = in_call();
    for (why, key) in [
        (Why::Refused(Code::NOT_ALLOWED), Key::CallErrorNotAllowed),
        (Why::Refused(Code::TOO_MANY), Key::CallErrorFull),
        (Why::Refused(Code::RATE_LIMITED), Key::CallErrorTooFast),
        (Why::Refused(Code::CALL_ELSEWHERE), Key::CallErrorElsewhere),
        (Why::Refused(Code::CALL_NO_VOICE), Key::CallErrorNoVoice),
        (Why::Refused(Code::INTERNAL), Key::CallErrorOther),
        (Why::Microphone, Key::CallErrorMicrophone),
        (Why::Speakers, Key::CallErrorSpeakers),
        (Why::NoWay, Key::CallErrorNoWay),
        (Why::Offline, Key::CallErrorOffline),
        (Why::System, Key::CallErrorOther),
    ] {
        ui.take_announcements();
        is(&mut ui, over(why));
        assert_eq!(ui.take_announcements(), [l.tr(key)], "{why:?}");
        assert!(is_in_tree(&mut ui, &l.tr(key)), "{why:?}");
        assert!(!has_button(&mut ui, &words(Key::CallMute)));
        push(&mut ui, &words(Key::CallJoinAgain));
        assert_eq!(joined(&commands), Some((3, Config::default())));
    }
    is(&mut ui, over(Why::NoWay));
    push(&mut ui, &words(Key::CallClose));
    assert!(!is_in_tree(&mut ui, &words(Key::CallErrorNoWay)));
    assert!(
        ui.take_announcements()
            .contains(&words(Key::CallErrorNoWay))
    );
    type_text(&mut ui, "a");
    assert_eq!(conversation(&ui).draft().text(), "a");

    // Whoever was taken out of the channel cannot go back into its call.
    push(&mut ui, &words(Key::CallJoin));
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    is(&mut ui, over(Why::Refused(Code::NOT_ALLOWED)));
    assert!(is_in_tree(&mut ui, &words(Key::CallErrorNotAllowed)));
    assert!(!has_button(&mut ui, &words(Key::CallJoinAgain)));
    push(&mut ui, &words(Key::CallClose));
}

#[test]
fn a_device_that_stops_working_is_told_of() {
    let (mut ui, commands) = in_call();
    let works = |microphone, speakers| {
        Event::Call(News::Devices {
            microphone,
            speakers,
        })
    };
    let there = of("genel", Key::CallIn);
    let [microphone, speakers] = [Key::CallMicrophoneBroken, Key::CallSpeakersBroken].map(words);
    hear(&mut ui, works(false, true));
    assert_eq!(ui.take_announcements(), [format!("{there} {microphone}")]);
    assert!(matches!(commands.try_recv(), Ok(Command::LookForDevices)));
    assert!(is_in_tree(&mut ui, &microphone) && !is_in_tree(&mut ui, &speakers));
    hear(&mut ui, works(false, false));
    assert!(is_in_tree(&mut ui, &microphone) && is_in_tree(&mut ui, &speakers));
    commands.try_iter().count();
    push(&mut ui, &words(Key::CallReconnect));
    assert_eq!(joined(&commands), Some((3, Config::default())));
    is(&mut ui, At::In { channel_id: 3 });
    assert!(!is_in_tree(&mut ui, &microphone) && !is_in_tree(&mut ui, &speakers));
    ui.take_announcements();
    commands.try_iter().count();
    hear(&mut ui, works(true, false));
    hear(&mut ui, works(true, false));
    let broken = format!("{there} {speakers}");
    assert_eq!(ui.take_announcements(), [broken], "once");
    hear(&mut ui, works(true, true));
    assert_eq!(ui.take_announcements(), [words(Key::CallSpeakersWork)]);
    assert_eq!(commands.try_iter().count(), 2, "other devices are there");
    // One at a time, and what still does not work.
    hear(&mut ui, works(false, false));
    ui.take_announcements();
    hear(&mut ui, works(true, false));
    let again = words(Key::CallMicrophoneWorks);
    assert_eq!(ui.take_announcements(), [format!("{again} {speakers}")]);
    hear(&mut ui, works(false, true));
    let again = words(Key::CallSpeakersWork);
    assert_eq!(ui.take_announcements(), [format!("{again} {microphone}")]);
    push(&mut ui, &words(Key::CallMute));
    assert_eq!(ui.take_announcements(), [words(Key::CallMutedNow)]);
    push(&mut ui, &words(Key::CallUnmute));
    let heard = words(Key::CallHeardNow);
    assert_eq!(ui.take_announcements(), [format!("{heard} {microphone}")]);
    hear(&mut ui, works(false, false));
    ui.take_announcements();
    hear(&mut ui, works(true, true));
    assert_eq!(ui.take_announcements(), [words(Key::CallDevicesWork)]);
    // Of a call that is not there yet nothing is told.
    is(&mut ui, At::Joining { channel_id: 3 });
    ui.take_announcements();
    hear(&mut ui, works(true, false));
    assert!(ui.take_announcements().is_empty());
    is(&mut ui, At::In { channel_id: 3 });
    assert!(!is_in_tree(&mut ui, &speakers));
    assert!(!has_button(&mut ui, &words(Key::CallReconnect)));
}

/// The names in one of the lists, and which one is chosen.
fn listed(ui: &Ui) -> [Vec<(Option<String>, String)>; 2] {
    let app = ui.app();
    [&app.microphones, &app.speakers].map(|choices| {
        let choice = |choice: &Choice| (choice.id.clone(), choice.name.clone());
        choices.iter().map(choice).collect()
    })
}

#[test]
fn the_user_chooses_their_devices() {
    let (mut ui, commands) = at_calls();
    let default = words(Key::DeviceDefault);
    let only_default = [(None, default.clone())];
    assert_eq!(listed(&ui), [only_default.clone(), only_default.clone()]);
    // Whoever comes back to the window may have connected one.
    ui.event(WindowEvent::Focused(false));
    ui.event(WindowEvent::Focused(true));
    draw(&mut ui);
    let looks = commands.try_iter();
    let looks = looks.filter(|command| matches!(command, Command::LookForDevices));
    assert_eq!(looks.count(), 1);
    let connected = Connected {
        microphones: Some(vec![
            device("m1", "Laptop", true),
            device("m2", "Kulaklık", false),
        ]),
        speakers: Some(vec![device("s1", "Monitör", false)]),
    };
    hear(&mut ui, Event::Connected(connected.clone()));
    let some = |id: &str, name: &str| (Some(id.to_owned()), name.to_owned());
    let laptop = (None, named(Key::DeviceDefaultNamed, "Laptop"));
    let microphones = vec![laptop, some("m1", "Laptop"), some("m2", "Kulaklık")];
    let speakers = vec![(None, default), some("s1", "Monitör")];
    assert_eq!(listed(&ui), [microphones.clone(), speakers.clone()]);

    let choose = |ui: &mut Ui, message| {
        ui.update(message);
        draw(ui);
    };
    choose(&mut ui, Message::Microphone(Some("m2".to_owned())));
    let mut devices = Config {
        microphone: Some("m2".to_owned()),
        speakers: None,
    };
    let kept = commands.try_iter().find_map(|command| match command {
        Command::Keep(kept) => Some(kept.devices),
        _ => None,
    });
    assert_eq!(kept.as_ref(), Some(&devices));
    assert_eq!(listed(&ui), [microphones, speakers.clone()]);
    push(&mut ui, &words(Key::SettingsTitle));
    assert!(is_in_tree(&mut ui, &words(Key::SettingsMicrophone)));
    push(&mut ui, &words(Key::PageClose));
    push(&mut ui, &words(Key::CallJoin));
    assert_eq!(joined(&commands), Some((3, devices.clone())));
    // A call goes on with others at once, unless they are the same.
    is(&mut ui, At::In { channel_id: 3 });
    choose(&mut ui, Message::Speakers(Some("s1".to_owned())));
    devices.speakers = Some("s1".to_owned());
    assert_eq!(joined(&commands), Some((3, devices.clone())));
    choose(&mut ui, Message::Speakers(Some("s1".to_owned())));
    assert_eq!(joined(&commands), None);
    is(&mut ui, over(Why::NoWay));
    choose(&mut ui, Message::Speakers(None));
    assert_eq!(joined(&commands), None, "there is no call");
    // On the way into one the old ones would be opened.
    push(&mut ui, &words(Key::CallJoin));
    commands.try_iter().count();
    choose(&mut ui, Message::Speakers(Some("s1".to_owned())));
    assert_eq!(joined(&commands), Some((3, devices.clone())));

    // It is not forgotten while it is away, and it is said that something else is used.
    let gone = Connected {
        microphones: Some(vec![device("m1", "Laptop", true)]),
        ..connected.clone()
    };
    hear(&mut ui, Event::Connected(gone));
    let [microphones, _] = listed(&ui);
    assert_eq!(microphones[2..], [some("m2", &words(Key::DeviceAway))]);
    ui.update(Message::Language(UiLocale::TrTr));
    let away = Localizer::new(UiLocale::TrTr).tr(Key::DeviceAway);
    assert_eq!(listed(&ui)[0][2..], [some("m2", &away)]);
    // The system may not say what is connected.
    hear(&mut ui, Event::Connected(Connected::default()));
    let chosen = Localizer::new(UiLocale::TrTr).tr(Key::DeviceChosen);
    assert_eq!(listed(&ui)[0][1..], [some("m2", &chosen)]);
    hear(&mut ui, Event::Connected(connected));
    assert_eq!(listed(&ui)[0][2..], [some("m2", "Kulaklık")]);
}

/// The list of how to talk, and what is chosen in it.
fn ways_to_talk(ui: &Ui) -> (Vec<String>, Option<String>) {
    let app = ui.app();
    let chosen = app.talks.iter().find(|it| it.0 == app.kept.talk);
    (
        app.talks.iter().map(|it| it.1.clone()).collect(),
        chosen.map(|it| it.1.clone()),
    )
}

fn with_key(key: Key, name: &str) -> String {
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &duydas_i18n::args!(key = name))
}

fn holding(key: Option<Held>) -> Talk {
    Talk::Held {
        key,
        purpose: words(Key::TalkPurpose),
    }
}

fn choose(ui: &mut Ui, talk: Talks) {
    ui.update(Message::Talk(talk));
    draw(ui);
}

fn news(ui: &mut Ui, news: News) {
    hear(ui, Event::Call(news));
}

/// How the user is to be heard in the call that they join or are in, as it was told last.
fn told_to_talk(commands: &Receiver<Command>) -> Option<Talk> {
    let talk = |command| match command {
        Command::JoinCall(_, _, talk) | Command::Talk(talk) => Some(talk),
        _ => None,
    };
    commands.try_iter().filter_map(talk).last()
}

#[test]
fn the_user_chooses_a_key_to_talk() {
    let (mut ui, commands) = at_calls();
    let always = words(Key::TalkAlways);
    let hold = |name: &str| with_key(Key::TalkHold, name);
    let right = words(Key::KeyRightControl);
    let all = vec![
        always.clone(),
        hold("F8"),
        hold(&right),
        hold(&words(Key::KeyScrollLock)),
    ];
    assert_eq!(ways_to_talk(&ui), (all.clone(), Some(always)));
    push(&mut ui, &words(Key::SettingsTitle));
    assert!(is_in_tree(&mut ui, &words(Key::SettingsTalk)));
    push(&mut ui, &words(Key::PageClose));
    ui.take_announcements();

    choose(&mut ui, Talks::Held(Some(Held::F(8))));
    assert_eq!(ways_to_talk(&ui), (all, Some(hold("F8"))));
    assert!(ui.take_announcements().is_empty(), "they are in no call");
    let kept = commands.try_iter().find_map(|command| match command {
        Command::Keep(kept) => Some(kept.talk),
        _ => None,
    });
    assert_eq!(kept, Some(Talks::Held(Some(Held::F(8)))));

    push(&mut ui, &words(Key::CallJoin));
    assert_eq!(told_to_talk(&commands), Some(holding(Some(Held::F(8)))));
    news(&mut ui, News::Key(None));
    ui.take_announcements();
    is(&mut ui, At::In { channel_id: 3 });
    // It is said once, and seen for as long as it is so.
    let how = with_key(Key::CallHoldKey, "F8");
    let there = of("genel", Key::CallIn);
    assert_eq!(ui.take_announcements(), [format!("{there} {how}")]);
    assert!(!in_tree(&mut ui, &how).offscreen);
    let talking = words(Key::CallTalking);
    for _ in 0..2 {
        news(&mut ui, News::Talks(true));
        assert!(is_in_tree(&mut ui, &talking) && !is_in_tree(&mut ui, &how));
        news(&mut ui, News::Talks(false));
        assert!(!is_in_tree(&mut ui, &talking) && is_in_tree(&mut ui, &how));
    }
    assert!(
        ui.take_announcements().is_empty(),
        "it would talk over them"
    );

    // Whoever is muted is not heard with the key either.
    push(&mut ui, &words(Key::CallMute));
    news(&mut ui, News::Talks(true));
    assert!(!is_in_tree(&mut ui, &talking) && !is_in_tree(&mut ui, &how));
    assert_eq!(ui.take_announcements(), [words(Key::CallMutedNow)]);
    news(&mut ui, News::Talks(false));
    push(&mut ui, &words(Key::CallUnmute));
    assert_eq!(ui.take_announcements(), [how]);

    // Another choice counts in the call that they are in.
    commands.try_iter().count();
    choose(&mut ui, Talks::Held(Some(Held::RightControl)));
    let other = holding(Some(Held::RightControl));
    assert_eq!(told_to_talk(&commands), Some(other));
    assert_eq!(
        ui.take_announcements(),
        [with_key(Key::CallHoldKey, &right)]
    );
    choose(&mut ui, Talks::Always);
    assert_eq!(told_to_talk(&commands), Some(Talk::Open));
    assert_eq!(ui.take_announcements(), [words(Key::CallHeardNow)]);
    assert!(!is_in_tree(&mut ui, &with_key(Key::CallHoldKey, &right)));
    // And the same one again changes nothing.
    choose(&mut ui, Talks::Always);
    assert_eq!(told_to_talk(&commands), None);
}

#[test]
fn it_is_said_why_a_key_does_not_work() {
    let (mut ui, commands) = at_calls();
    choose(&mut ui, Talks::Held(Some(Held::F(8))));
    for (why, said) in [
        (NoKey::NoKey, Key::CallKeyNone),
        (NoKey::Taken, Key::CallKeyTaken),
        (NoKey::Unsupported, Key::CallKeyUnsupported),
    ] {
        let (said, how) = (words(said), with_key(Key::CallHoldKey, "F8"));
        push(&mut ui, &words(Key::CallJoin));
        ui.take_announcements();
        // Before they are there it is not said, but is then.
        news(&mut ui, News::NoKey(why));
        assert!(ui.take_announcements().is_empty());
        is(&mut ui, At::In { channel_id: 3 });
        let there = of("genel", Key::CallIn);
        assert_eq!(ui.take_announcements(), [format!("{there} {said}")]);
        assert!(is_in_tree(&mut ui, &said) && !is_in_tree(&mut ui, &how));
        // They can have it tried again.
        commands.try_iter().count();
        push(&mut ui, &words(Key::CallReconnect));
        assert_eq!(told_to_talk(&commands), Some(holding(Some(Held::F(8)))));
        news(&mut ui, News::Key(None));
        is(&mut ui, At::In { channel_id: 3 });
        assert!(!is_in_tree(&mut ui, &said) && is_in_tree(&mut ui, &how));
        ui.take_announcements();
        news(&mut ui, News::NoKey(why));
        assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
        // It is still so in another language.
        ui.update(Message::Language(UiLocale::TrTr));
        draw(&mut ui);
        assert!(has_button(
            &mut ui,
            &Localizer::new(UiLocale::TrTr).tr(Key::CallReconnect)
        ));
        ui.update(Message::Language(UiLocale::SHIPPED[0]));
        draw(&mut ui);
        assert!(is_in_tree(&mut ui, &said));
        assert!(ui.take_announcements().is_empty());
        // Whoever needs none has no trouble with it, also if that comes late.
        choose(&mut ui, Talks::Always);
        news(&mut ui, News::NoKey(why));
        assert!(!is_in_tree(&mut ui, &said));
        assert!(!has_button(&mut ui, &words(Key::CallReconnect)));
        choose(&mut ui, Talks::Held(Some(Held::F(8))));
        assert!(!is_in_tree(&mut ui, &said) && is_in_tree(&mut ui, &how));
        push(&mut ui, &words(Key::CallLeave));
    }
}

/// What is said in one place is not denied in another.
#[test]
fn a_key_does_not_help_without_a_microphone() {
    let (mut ui, _commands) = at_calls();
    choose(&mut ui, Talks::Held(Some(Held::F(8))));
    push(&mut ui, &words(Key::CallJoin));
    is(&mut ui, At::In { channel_id: 3 });
    news(&mut ui, News::Talks(true));
    let (how, talking) = (with_key(Key::CallHoldKey, "F8"), words(Key::CallTalking));
    for works in [false, true] {
        let devices = News::Devices {
            microphone: works,
            speakers: true,
        };
        news(&mut ui, devices);
        assert_eq!(is_in_tree(&mut ui, &talking), works);
        assert!(!is_in_tree(&mut ui, &how));
    }
    // Whoever is muted learns of a lost key when it matters.
    push(&mut ui, &words(Key::CallMute));
    ui.take_announcements();
    news(&mut ui, News::NoKey(NoKey::Unsupported));
    let said = words(Key::CallKeyUnsupported);
    assert!(is_in_tree(&mut ui, &said));
    assert!(ui.take_announcements().is_empty());
    push(&mut ui, &words(Key::CallUnmute));
    assert_eq!(ui.take_announcements(), [said]);
}

/// The end of the call before can come late, when they are on the way into another.
#[test]
fn a_choice_after_the_end_counts_too() {
    let (mut ui, commands) = at_calls();
    push(&mut ui, &words(Key::CallJoin));
    let why = Some(Why::Offline);
    is(&mut ui, At::Out { why });
    commands.try_iter().count();
    choose(&mut ui, Talks::Held(Some(Held::F(8))));
    assert_eq!(told_to_talk(&commands), Some(holding(Some(Held::F(8)))));
}

/// On Wayland the desktop asks for the key, and tells what it is called.
#[test]
fn the_system_can_have_the_key() {
    let kept = Kept {
        // From when they used another desktop.
        talk: Talks::Held(Some(Held::F(8))),
        ..Kept::default()
    };
    let locale = UiLocale::SHIPPED[0];
    let system = held::Choice::System;
    let (mut ui, commands) = signed_in(open_with(kept, system, locale, SIZES[0], 1.0));
    permit(&mut ui, Permissions::CONNECT);
    hear(&mut ui, has_calls(25));
    let only = words(Key::TalkHoldSystem);
    let all = vec![words(Key::TalkAlways), only.clone()];
    assert_eq!(ways_to_talk(&ui), (all.clone(), Some(only.clone())));
    commands.try_iter().count();
    push(&mut ui, &words(Key::CallJoin));
    assert_eq!(told_to_talk(&commands), Some(holding(Some(Held::F(8)))));
    news(&mut ui, News::Key(None));
    is(&mut ui, At::In { channel_id: 3 });
    // Nobody knows yet which one it is.
    assert!(is_in_tree(&mut ui, &words(Key::CallHoldSystemKey)));
    ui.take_announcements();
    let how = with_key(Key::CallHoldKey, "Super+K");
    for said in [std::slice::from_ref(&how), &[]] {
        news(&mut ui, News::Key(Some("Super+K".to_owned())));
        assert!(is_in_tree(&mut ui, &how));
        assert_eq!(ui.take_announcements(), said, "it is said once");
    }
    // The name is still known in another language, and what the desktop is told is in that.
    ui.update(Message::Language(UiLocale::TrTr));
    draw(&mut ui);
    let l = Localizer::new(UiLocale::TrTr);
    let how = l.tr_args(Key::CallHoldKey, &duydas_i18n::args!(key = "Super+K"));
    assert!(is_in_tree(&mut ui, &how));
    let purpose = l.tr(Key::TalkPurpose);
    let key = Some(Held::F(8));
    assert_eq!(told_to_talk(&commands), Some(Talk::Held { key, purpose }));
    ui.update(Message::Language(locale));
    news(&mut ui, News::Key(Some(String::new())));
    assert!(is_in_tree(&mut ui, &words(Key::CallHoldSystemKey)));
    choose(&mut ui, Talks::Always);
    ui.take_announcements();
    news(&mut ui, News::Key(Some("Super+L".to_owned())));
    assert!(ui.take_announcements().is_empty(), "it came late");
    choose(&mut ui, Talks::Held(None));
    assert_eq!(told_to_talk(&commands), Some(holding(None)));
    assert_eq!(ways_to_talk(&ui), (all, Some(only)));
}

/// It is not as if they had chosen the open microphone.
#[test]
fn a_key_that_is_not_here_stays_chosen() {
    for talk in [Talks::Held(None), Talks::Held(Some(Held::F(24)))] {
        let kept = Kept {
            talk,
            ..Kept::default()
        };
        let keys = held::Choice::Keys(vec![Held::F(8)]);
        let locale = UiLocale::SHIPPED[0];
        let (mut ui, commands) = signed_in(open_with(kept, keys, locale, SIZES[0], 1.0));
        permit(&mut ui, Permissions::CONNECT);
        hear(&mut ui, has_calls(25));
        let (all, chosen) = ways_to_talk(&ui);
        assert_eq!((all.len(), chosen), (3, Some(words(Key::TalkNoKey))));
        commands.try_iter().count();
        push(&mut ui, &words(Key::CallJoin));
        assert!(matches!(told_to_talk(&commands), Some(Talk::Held { .. })));
        choose(&mut ui, Talks::Held(Some(Held::F(8))));
        assert_eq!(ways_to_talk(&ui).0.len(), 2, "it cannot be chosen again");
    }
}

/// All that is drawn.
pub(super) fn picture(ui: &mut Ui) -> Vec<u32> {
    use duydas_render::{Canvas, Color, Renderer};
    let mut canvas = Canvas::new(SIZES[0].0, SIZES[0].1, Color::WHITE).expect("a canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    Renderer::new().render(&mut scene, &mut canvas, Color::WHITE);
    canvas.pixels().to_vec()
}

fn change(name: &str) -> String {
    let member = duydas_i18n::args!(member = name);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::CallVolumeChange, &member)
}

fn at_volume(name: &str, percent: &str) -> String {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let volume = match percent {
        "0" => l.tr(Key::CallVolumeNone),
        _ => l.tr_args(
            Key::CallVolumePercent,
            &duydas_i18n::args!(percent = percent),
        ),
    };
    let both = duydas_i18n::args!(member = name, volume = volume);
    l.tr_args(Key::CallMemberVolume, &both)
}

fn volume_of(name: &str) -> String {
    named(Key::CallVolumeOf, name)
}

/// What the call was told of the volumes, each time.
fn told_volumes(commands: &Receiver<Command>) -> Vec<Vec<(u32, f32)>> {
    let volumes = |command| match command {
        Command::Volumes(volumes) => Some(volumes),
        _ => None,
    };
    commands.try_iter().filter_map(volumes).collect()
}

fn hear_at(ui: &mut Ui, user_id: u64, percent: u16) {
    say_to(ui, Say::Volume(user_id, percent));
}

#[test]
fn each_person_has_a_volume() {
    let (mut ui, commands) = at_calls();
    let three = [(1, false, true), (5, false, true), (6, true, true)];
    hear(&mut ui, members(3, &three));
    // From outside there is nothing to hear.
    assert!(is_in_tree(&mut ui, "ğ5") && !has_button(&mut ui, &change("ğ5")));
    push(&mut ui, &words(Key::CallJoin));
    assert!(!has_button(&mut ui, &change("ğ5")));
    is(&mut ui, At::In { channel_id: 3 });
    assert!(!has_button(&mut ui, &change("ğ1")), "it is the user");
    let list = volume_of("ğ5");
    assert!(!is_in_tree(&mut ui, &list));
    push(&mut ui, &change("ğ5"));
    assert!(is_in_tree(&mut ui, &list));
    push(&mut ui, &change("ğ5"));
    assert!(!is_in_tree(&mut ui, &list));
    push(&mut ui, &change("ğ5"));
    let muted = named(Key::CallMuted, "ğ6");
    push(&mut ui, &change(&muted));
    assert!(!is_in_tree(&mut ui, &list), "one is enough");
    assert!(is_in_tree(&mut ui, &volume_of("ğ6")));

    commands.try_iter().count();
    hear_at(&mut ui, 5, 150);
    let all: Vec<_> = commands.try_iter().collect();
    let kept = all.iter().find_map(|command| match command {
        Command::Keep(kept) => Some(kept.volumes.of(5)),
        _ => None,
    });
    assert_eq!(kept, Some(150));
    let told = |command: &Command| matches!(command, Command::Volumes(it) if *it == [(5, 1.5)]);
    assert!(all.iter().any(told));
    assert!(has_button(&mut ui, &change(&at_volume("ğ5", "150"))));
    hear_at(&mut ui, 6, 0);
    assert_eq!(told_volumes(&commands), [[(5, 1.5), (6, 0.0)]]);
    assert!(has_button(&mut ui, &change(&at_volume(&muted, "0"))));
    // Nothing new is nothing to tell.
    hear(&mut ui, members(3, &three));
    assert!(told_volumes(&commands).is_empty());

    // Who comes back has another source.
    hear(&mut ui, members(3, &three[..2]));
    assert_eq!(told_volumes(&commands), [[(5, 1.5)]]);
    let Event::InCall {
        channel_id,
        mut members,
    } = members(3, &three)
    else {
        unreachable!()
    };
    members[2].ssrc = 60;
    hear(
        &mut ui,
        Event::InCall {
            channel_id,
            members,
        },
    );
    assert_eq!(told_volumes(&commands), [[(5, 1.5), (60, 0.0)]]);
    hear_at(&mut ui, 5, 100);
    hear_at(&mut ui, 6, 100);
    assert_eq!(told_volumes(&commands), [vec![(60, 0.0)], vec![]]);
    assert!(has_button(&mut ui, &change("ğ5")));
}

#[test]
fn the_keys_are_enough_for_a_volume() {
    let (mut ui, commands) = in_call();
    let two = [(1, false, true), (5, false, true)];
    hear(&mut ui, members(3, &two));
    push(&mut ui, &change("ğ5"));
    let list = volume_of("ğ5");
    assert_eq!(focused(&mut ui), list);
    commands.try_iter().count();
    // It opens at 100 %, and what is above that is 75 %.
    press(&mut ui, KeyName::Enter, false);
    press(&mut ui, KeyName::ArrowUp, false);
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(told_volumes(&commands), [[(5, 0.75)]]);
    assert_eq!(in_tree(&mut ui, &list).value.as_deref(), Some("75%"));
    assert_eq!(focused(&mut ui), list);
    assert!(has_button(&mut ui, &change(&at_volume("ğ5", "75"))));

    // A press closes it. A screen reader's does not take the keys to the name by itself.
    let name = change(&at_volume("ğ5", "75"));
    push(&mut ui, &name);
    assert!(!is_in_tree(&mut ui, &list));
    assert_eq!(focused(&mut ui), name);
    push(&mut ui, &name);
    assert_eq!(focused(&mut ui), list);

    // The keys do not get lost with whoever goes, and the list does not come back with them. An Enter
    // that was meant for it does not send what was begun.
    say_to(&mut ui, Say::Edit(Action::Insert("a".to_owned())));
    commands.try_iter().count();
    hear(&mut ui, members(3, &two[..1]));
    assert_eq!(focused(&mut ui), "#genel");
    press(&mut ui, KeyName::Enter, false);
    let sent = |command: Command| matches!(command, Command::Send(_));
    assert!(!commands.try_iter().any(sent));
    assert_eq!(conversation(&ui).draft().text(), "a");
    hear(&mut ui, members(3, &two));
    assert!(!is_in_tree(&mut ui, &list));
    push(&mut ui, &change(&at_volume("ğ5", "75")));
    assert_eq!(focused(&mut ui), list);
    // The same if the connection breaks.
    hear(&mut ui, Event::Offline(Offline::Unreachable));
    assert_eq!(focused(&mut ui), "#genel");
    push(&mut ui, &words(Key::CallMute));
    hear(&mut ui, has_calls(25));
    hear(&mut ui, members(3, &two));
    assert!(!is_in_tree(&mut ui, &list));
    push(&mut ui, &change(&at_volume("ğ5", "75")));
    is(&mut ui, At::Joining { channel_id: 3 });
    assert!(!is_in_tree(&mut ui, &list));
    is(&mut ui, At::In { channel_id: 3 });
    assert!(!is_in_tree(&mut ui, &list));
}

/// With very many channels, those out of view are not there. What comes back does not take the keys
/// from where the user has gone since.
#[test]
fn a_volume_that_comes_into_view_leaves_the_keys_where_they_are() {
    for closes in [false, true] {
        let (mut ui, _commands) = in_call();
        permit(&mut ui, Permissions::SEND_MESSAGES);
        let channels = (3..1000).map(|id| channel_of(id, &format!("k{id}")));
        hear(&mut ui, Event::Channels(channels.collect()));
        hear(&mut ui, members(3, &[(1, false, true), (5, false, true)]));
        let name = change("ğ5");
        push(&mut ui, &name);
        if closes {
            push(&mut ui, &name);
        }
        let (x, y) = middle(&mut ui, &name);
        let wheel = |ui: &mut Ui, dy| {
            ui.event(WindowEvent::Wheel { dx: 0.0, dy, x, y });
            draw(ui);
        };
        say_to(&mut ui, Say::Choose(7));
        let there = focused(&mut ui);
        assert!(![volume_of("ğ5"), name.clone(), String::new()].contains(&there));
        wheel(&mut ui, -100.0);
        assert!(!has_button(&mut ui, &name));
        wheel(&mut ui, 100.0);
        assert!(has_button(&mut ui, &name));
        assert_eq!(focused(&mut ui), there);
    }
}

/// The list of the channels is made anew when there get to be very many, or are not any more.
#[test]
fn the_keys_stay_where_they_are_when_the_list_is_another_one() {
    let many = |count: u64| {
        let channels = (1..=count).map(|id| channel_of(id, &format!("k{id}")));
        Event::Channels(channels.collect())
    };
    for closes in [false, true] {
        let (mut ui, _commands) = in_call();
        hear(&mut ui, many(100));
        hear(&mut ui, members(3, &[(1, false, true), (5, false, true)]));
        push(&mut ui, &change("ğ5"));
        if closes {
            push(&mut ui, &change("ğ5"));
        }
        let mute = words(Key::CallMute);
        while focused(&mut ui) != mute {
            press(&mut ui, KeyName::Tab, false);
        }
        for count in [101, 100] {
            hear(&mut ui, many(count));
            assert_eq!(focused(&mut ui), mute, "{count}");
        }
    }

    // What had the keys is gone, and an Enter does not go to the call's channel.
    for (before, after) in [(100, 101), (101, 100)] {
        let (mut ui, commands) = in_call();
        hear(&mut ui, many(before));
        say_to(&mut ui, Say::Show(9));
        while !focused(&mut ui).starts_with("#k") && focused(&mut ui) != "Channels" {
            press(&mut ui, KeyName::Tab, false);
        }
        if before == 101 {
            press(&mut ui, KeyName::ArrowDown, false);
        }
        assert_ne!(focused(&mut ui), "#k9");
        hear(&mut ui, many(after));
        assert_eq!(focused(&mut ui), "#k9");
        commands.try_iter().count();
        press(&mut ui, KeyName::Enter, false);
        assert!(commands.try_recv().is_err());
    }
}

/// They may be typing, and a space would press the button of the call's channel.
#[test]
fn someone_who_is_taken_out_does_not_get_to_the_calls_channel() {
    for is_on_page in [false, true] {
        let (mut ui, commands) = in_call();
        say_to(&mut ui, Say::Show(9));
        if is_on_page {
            permit(&mut ui, Permissions::MANAGE_CHANNELS);
            open_page(&mut ui, Page::People);
        }
        type_text(&mut ui, "a");
        hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
        commands.try_iter().count();
        for key in [KeyName::Space, KeyName::Enter] {
            press(&mut ui, key, false);
        }
        assert!(commands.try_recv().is_err());
        assert_eq!(conversation(&ui).shown, None);
        assert_eq!(focused(&mut ui), "");
    }
}

#[test]
fn a_volume_can_be_set_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let place = format!("{locale:?} {size:?}");
            let (mut ui, commands) = at_calls_in(locale, size, scale);
            push(&mut ui, &l.tr(Key::CallJoin));
            is(&mut ui, At::In { channel_id: 3 });
            hear(&mut ui, members(3, &[(1, false, true), (5, false, true)]));
            let member = duydas_i18n::args!(member = "ğ5");
            push(&mut ui, &l.tr_args(Key::CallVolumeChange, &member));
            commands.try_iter().count();
            for key in [KeyName::Enter, KeyName::Home, KeyName::Enter] {
                press(&mut ui, key, false);
            }
            assert_eq!(told_volumes(&commands), [[(5, 0.0)]], "{place}");
            let name = duydas_i18n::args!(name = "ğ5");
            let list = in_tree(&mut ui, &l.tr_args(Key::CallVolumeOf, &name));
            assert!(!list.offscreen, "{place}");
            assert_eq!(list.value, Some(l.tr(Key::CallVolumeNone)), "{place}");
            // What is shown goes along with the language.
            let other = UiLocale::selectable().into_iter().find(|it| *it != locale);
            let other = other.expect("another");
            ui.update(Message::Language(other));
            draw(&mut ui);
            let l = Localizer::new(other);
            let list = in_tree(&mut ui, &l.tr_args(Key::CallVolumeOf, &name));
            assert_eq!(list.value, Some(l.tr(Key::CallVolumeNone)), "{place}");
        }
    }
}

#[test]
fn volumes_are_kept_until_the_user_signs_out() {
    let (mut ui, commands) = in_call();
    let two = members(3, &[(1, false, true), (5, false, true)]);
    hear(&mut ui, two.clone());
    hear_at(&mut ui, 5, 50);
    commands.try_iter().count();
    // The session may end by itself, and they come back.
    let here = conversation(&ui).account.clone();
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    hear(&mut ui, Event::SignedIn(here.clone()));
    hear(&mut ui, two.clone());
    assert_eq!(told_volumes(&commands), [[(5, 0.5)]]);
    // The same number is someone else on another server, and whom another user of this one does not
    // hear is nobody's business.
    let elsewhere = Account {
        server: "https://elsewhere.example".to_owned(),
        ..here.clone()
    };
    let other = Account {
        name: "bora".to_owned(),
        ..here.clone()
    };
    for someone in [elsewhere, other] {
        hear(&mut ui, Event::SignedIn(someone));
        hear(&mut ui, two.clone());
        assert!(told_volumes(&commands).is_empty());
    }

    hear(&mut ui, Event::SignedIn(here.clone()));
    let kept = |commands: &Receiver<Command>| {
        let kept = |command| match command {
            Command::Keep(kept) => Some(kept.volumes),
            _ => None,
        };
        commands.try_iter().filter_map(kept).last()
    };
    hear_at(&mut ui, 5, 50);
    assert_eq!(kept(&commands).map(|it| it.of(5)), Some(50));
    ui.update(Message::SignOut);
    assert_eq!(kept(&commands), Some(Volumes::default()));

    // What is not to be there at the next start is not written.
    let passing = Account {
        is_kept: false,
        ..here
    };
    hear(&mut ui, Event::SignedIn(passing));
    hear_at(&mut ui, 5, 50);
    assert_eq!(conversation(&ui).volumes().of(5), 50);
    assert_eq!(kept(&commands), None);
    // Nor with another setting, there or after it.
    let locale = Message::Language(UiLocale::SHIPPED[0]);
    ui.update(locale.clone());
    assert_eq!(kept(&commands), Some(Volumes::default()));
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    ui.update(locale);
    assert_eq!(kept(&commands), Some(Volumes::default()));
}
