//! The pages for running the server.

use duydas_core::permissions::Permissions;
use duydas_proto::requests::{ChannelId, Invite, Me, Member};
use duydas_render::{Canvas, Renderer};
use duydas_sys::access::{Action as Asked, Tree};
use duydas_sys::window::Event as WindowEvent;

use super::super::manage::{Copied, Message as Do, Page};
use super::*;
use crate::backend::{Manage, Managed, Unmanaged};

mod calls;
mod files;
mod logo;
mod moderation;
mod notices;
mod password;
mod reactions;
mod replies;
mod roles;
mod search;
mod second_step;

const ALL: Permissions = Permissions::ADMINISTRATOR;

/// What a screen reader calls the button that takes nothing away.
fn cancel(question: &str) -> String {
    let question = duydas_i18n::args!(question = question);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::CancelAsked, &question)
}

fn permit(ui: &mut Ui, permissions: Permissions) {
    let me = Me {
        user_id: 1,
        name: "ada".to_owned(),
        permissions: permissions.bits(),
        ..Me::default()
    };
    hear(ui, Event::Me(me));
}

fn open_page(ui: &mut Ui, page: Page) {
    say_to(ui, conversation::Message::Manage(Do::Open(page)));
}

/// Someone who may do everything about channels and invites, with that page open.
fn at(page: Page) -> (Ui, Receiver<Command>) {
    at_with(
        page,
        Permissions::MANAGE_CHANNELS | Permissions::CREATE_INVITES,
    )
}

fn at_with(page: Page, permissions: Permissions) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, permissions);
    open_page(&mut ui, page);
    ui.take_announcements();
    (ui, commands)
}

fn tree(ui: &mut Ui) -> Tree {
    ui.event(WindowEvent::Access(access::Event::Activated));
    ui.draw(&mut Scene::new());
    ui.take_access_tree().expect("a tree")
}

/// What has the keys, as a screen reader says it.
fn focused(ui: &mut Ui) -> String {
    let tree = tree(ui);
    let node = tree.focus().and_then(|id| tree.get(id));
    node.map(|node| node.name.clone()).unwrap_or_default()
}

/// All buttons and check boxes with this name.
fn buttons(tree: &Tree, name: &str) -> Vec<(NodeId, bool)> {
    let mut found = Vec::new();
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        if matches!(node.role, Role::Button | Role::CheckBox) && node.name == name {
            found.push((id, !node.disabled));
        }
        ids.extend(tree.children(id));
    }
    found
}

fn has_button(ui: &mut Ui, name: &str) -> bool {
    !buttons(&tree(ui), name).is_empty()
}

/// Whether a person is in the list, or a question about them: a row is one item, which says all that
/// is in it.
fn has_row(ui: &mut Ui, start: &str) -> bool {
    walk(ui, |node| {
        node.role == Role::ListItem && node.name.starts_with(start)
    })
    .is_some()
}

fn choose(ui: &mut Ui, channel: &str) {
    let tree = tree(ui);
    let found = buttons(&tree, channel).into_iter().map(|(id, _)| id);
    let is_box = |id: &NodeId| {
        tree.get(*id)
            .is_some_and(|node| node.role == Role::CheckBox)
    };
    let id = found.into_iter().find(is_box).expect("a check box");
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Press)));
    draw(ui);
}

/// Presses the only button with this name, wherever it is.
fn push(ui: &mut Ui, name: &str) {
    let found = buttons(&tree(ui), name);
    let [(id, true)] = found[..] else {
        panic!("{name}: {found:?} in {:?}", names(ui));
    };
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Press)));
    draw(ui);
}

/// What the server was asked for.
fn asked(commands: &Receiver<Command>) -> Vec<Manage> {
    let asked = commands.try_iter().filter_map(|command| match command {
        Command::Manage(what) => Some(what),
        _ => None,
    });
    asked.collect()
}

fn answer(ui: &mut Ui, what: Manage, answer: Result<Managed, Unmanaged>) {
    hear(ui, Event::Managed(what, answer));
}

fn words(key: Key) -> String {
    say(key).expect("words")
}

fn named(key: Key, name: &str) -> String {
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &duydas_i18n::args!(name = name))
}

fn people(names: &[(u64, &str)]) -> Managed {
    let member = |&(user_id, name): &(u64, &str)| Member {
        user_id,
        name: name.to_owned(),
    };
    Managed::Members(names.iter().map(member).collect())
}

fn invite(id: u64, made_by: &str, channels: &[u64]) -> Invite {
    Invite {
        id,
        accounts_left: 1,
        // Noon, so that it is the same day in most time zones.
        until_ms: 1_798_804_800_000,
        channels: channels.iter().map(|&id| ChannelId { id }).collect(),
        made_by: made_by.to_owned(),
        holds: true,
    }
}

fn add(name: &str) -> Manage {
    let name = name.to_owned();
    Manage::AddMember {
        channel_id: 3,
        name,
    }
}

fn create_invite(accounts: u32, days: u32, channels: &[u64]) -> Manage {
    Manage::CreateInvite {
        accounts,
        days,
        channels: channels.to_vec(),
    }
}

fn remove(user_id: u64, name: &str) -> Manage {
    Manage::RemoveMember {
        channel_id: 3,
        user_id,
        name: name.to_owned(),
    }
}

/// The words about someone and the channel "genel".
fn in_genel(key: Key, name: &str) -> String {
    let who = duydas_i18n::args!(name = name, channel = "genel");
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &who)
}

/// Turns the wheel over the page, and draws it.
fn turn(ui: &mut Ui, notches: f32) {
    let (x, y) = (700, 500);
    ui.event(WindowEvent::Wheel {
        dx: 0.0,
        dy: notches,
        x,
        y,
    });
    draw(ui);
}

#[test]
fn only_what_the_user_may_do_is_offered() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let offered = |ui: &mut Ui| {
        [Key::ChannelNew, Key::InvitesHeading, Key::PeopleOpen]
            .map(|key| has_button(ui, &words(key)))
    };
    // An older server never says what the user may do.
    assert_eq!(offered(&mut ui), [false, false, true]);
    for (permissions, may) in [
        (Permissions::empty(), [false, false, true]),
        (Permissions::MANAGE_CHANNELS, [true, false, true]),
        (Permissions::CREATE_INVITES, [false, true, true]),
        (Permissions::MANAGE_ROLES, [false, false, true]),
        (ALL, [true, true, true]),
    ] {
        permit(&mut ui, permissions);
        assert_eq!(offered(&mut ui), may, "{permissions:?}");
    }
    // Nobody is in a channel: whoever can make one is told so.
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    hear(&mut ui, online());
    hear(&mut ui, Event::Channels(Vec::new()));
    assert!(is_in_tree(&mut ui, &words(Key::NoChannels)));
    permit(&mut ui, ALL);
    assert!(is_in_tree(&mut ui, &words(Key::NoChannelsYet)));
}

/// By the keyboard, and by the buttons as a screen reader presses them, which has to work also
/// where they are not on the screen.
#[test]
fn the_server_is_run_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            permit(&mut ui, ALL);
            ui.take_announcements();

            push(&mut ui, &l.tr(Key::ChannelNew));
            assert_eq!(ui.take_announcements(), [l.tr(Key::ChannelNew)]);
            type_text(&mut ui, " yeni ");
            press(&mut ui, KeyName::Enter, false);
            let create = Manage::CreateChannel("yeni".to_owned());
            assert_eq!(asked(&commands), [create], "{locale:?} {size:?}");
            answer(
                &mut ui,
                Manage::CreateChannel("yeni".to_owned()),
                Err(Unmanaged::Failed),
            );

            push(&mut ui, &l.tr(Key::PageClose));
            push(&mut ui, &l.tr(Key::PeopleOpen));
            let title = l.tr_args(Key::PeopleHeading, &duydas_i18n::args!(channel = "genel"));
            assert_eq!(ui.take_announcements().last(), Some(&title));
            answer(
                &mut ui,
                Manage::Members(3),
                Ok(people(&[(1, "ada"), (2, "bora")])),
            );
            type_text(&mut ui, "Cem");
            push(&mut ui, &l.tr(Key::PersonAdd));
            assert_eq!(asked(&commands), [Manage::Members(3), add("cem")]);
            answer(&mut ui, add("cem"), Ok(Managed::Done));
            let button = l.tr_args(Key::PersonRemoveLabel, &duydas_i18n::args!(name = "bora"));
            push(&mut ui, &button);
            // Whoever may do more than that chooses first.
            push(&mut ui, &l.tr(Key::PersonOutOfChannel));
            assert_eq!(asked(&commands), [Manage::Members(3), remove(2, "bora")]);
            answer(&mut ui, remove(2, "bora"), Ok(Managed::Done));

            push(&mut ui, &l.tr(Key::InvitesHeading));
            answer(
                &mut ui,
                Manage::Invites,
                Ok(Managed::Invites(vec![invite(1, "ada", &[9])])),
            );
            choose(&mut ui, "#oyun");
            push(&mut ui, &l.tr(Key::InviteCreate));
            asked(&commands);
            let code = Secret::new("duydas_i_geheim".to_owned());
            answer(
                &mut ui,
                create_invite(1, 7, &[3, 9]),
                Ok(Managed::Invite(code)),
            );
            assert!(is_in_tree(&mut ui, "duydas_i_geheim"));
            push(&mut ui, &l.tr(Key::CopyAddress));
            push(&mut ui, &l.tr(Key::CopyCode));
            push(&mut ui, &l.tr(Key::InviteDone));
            let label = duydas_i18n::args!(invite = "#oyun");
            let label = l.tr_args(Key::InviteRemoveLabel, &label);
            push(&mut ui, &label);
            push(&mut ui, &l.tr(Key::InviteRemove));
            assert_eq!(asked(&commands), [Manage::Invites, Manage::RemoveInvite(1)]);
        }
    }
}

/// Speech input presses a button by the words on it, and goes by what assistive technology calls it.
#[test]
fn what_a_button_is_called_begins_with_what_it_shows() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let person = duydas_i18n::args!(name = "bora");
        let invite = duydas_i18n::args!(invite = "#oyun");
        let start = duydas_i18n::args!(start = "selam");
        let question = duydas_i18n::args!(question = "selam");
        let file = duydas_i18n::args!(name = "a.txt");
        for (shown, called) in [
            (Key::Copy, l.tr(Key::CopyAddress)),
            (Key::Copy, l.tr(Key::CopyCode)),
            (
                Key::PersonRemove,
                l.tr_args(Key::PersonRemoveLabel, &person),
            ),
            (
                Key::InviteRemove,
                l.tr_args(Key::InviteRemoveLabel, &invite),
            ),
            (Key::MessageReply, l.tr_args(Key::MessageReplyLabel, &start)),
            (Key::MessageReact, l.tr_args(Key::MessageReactLabel, &start)),
            (Key::Cancel, l.tr_args(Key::CancelAsked, &question)),
            (Key::AnsweredGoTo, l.tr_args(Key::AnsweredGoToLabel, &start)),
            (Key::AnsweredShow, l.tr_args(Key::AnsweredShowLabel, &start)),
            (Key::SearchShow, l.tr_args(Key::SearchShowLabel, &start)),
            (Key::FileDetach, l.tr_args(Key::FileDetachLabel, &file)),
            (Key::FileSave, l.tr_args(Key::FileSaveLabel, &file)),
            (Key::FileStop, l.tr_args(Key::FileStopLabel, &file)),
            (Key::FileShow, l.tr_args(Key::FileShowLabel, &file)),
        ] {
            let shown = l.tr(shown);
            assert!(called.starts_with(&shown), "{called:?}, {shown:?}");
        }
    }
}

#[test]
fn a_channel_that_was_made_opens_once_it_is_there() {
    let (mut ui, commands) = at(Page::NewChannel);
    for wrong in ["", "   "] {
        type_text(&mut ui, wrong);
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(ui.take_announcements(), [words(Key::ChannelNameWrong)]);
        assert!(is_in_tree(&mut ui, &words(Key::ChannelNameWrong)));
    }
    type_text(&mut ui, "yeni");
    push(&mut ui, &words(Key::ChannelCreate));
    // If it did not work, the user goes on with the name.
    let create = Manage::CreateChannel("yeni".to_owned());
    assert_eq!(asked(&commands), std::slice::from_ref(&create));
    answer(&mut ui, create.clone(), Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), words(Key::ChannelName));
    assert_eq!(ui.take_announcements(), [words(Key::ManageUnreachable)]);
    push(&mut ui, &words(Key::ChannelCreate));
    // It can be pressed again only once the channel is there.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), std::slice::from_ref(&create));
    answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
    assert!(commands.try_recv().is_err());
    let made = duydas_i18n::args!(channel = "yeni");
    let made = Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::ChannelMade, &made);
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&made));
    assert!(is_in_tree(&mut ui, &made));
    assert!(matches!(
        buttons(&tree(&mut ui), &words(Key::ChannelCreate))[..],
        [(_, false)]
    ));
    // Nor is another one made, or the empty name complained about, until it opens.
    for more in ["", "ikinci"] {
        type_text(&mut ui, more);
        press(&mut ui, KeyName::Enter, false);
        assert!(asked(&commands).is_empty() && ui.take_announcements().is_empty());
    }
    let with_new = || {
        let channels = [(3, "genel"), (9, "oyun"), (12, "yeni")];
        Event::Channels(channels.map(|(id, name)| channel_of(id, name)).to_vec())
    };
    hear(&mut ui, with_new());
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(12)))));
    assert_eq!(ui.take_announcements(), ["#yeni"]);
    type_text(&mut ui, "burada");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(12, "burada".to_owned())]);

    // The server takes no tabs, and nobody would see why.
    let (mut ui, commands) = at(Page::NewChannel);
    ui.set_keymap(duydas_toolkit::Keymap::Pc);
    press(&mut ui, KeyName::Insert, true);
    ui.paste_with(|| Some("\tyeni\tkanal\n".to_owned()));
    draw(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    let pasted = Manage::CreateChannel("yeni kanal".to_owned());
    assert_eq!(asked(&commands), [pasted]);

    // What was typed while the answer was on its way is not lost.
    let (mut ui, commands) = at(Page::NewChannel);
    type_text(&mut ui, "yeni");
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "ler");
    answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
    open_page(&mut ui, Page::NewChannel);
    asked(&commands);
    press(&mut ui, KeyName::Enter, false);
    let other = Manage::CreateChannel("yeniler".to_owned());
    assert_eq!(asked(&commands), [other]);

    // The next one starts with an empty name.
    let (mut ui, commands) = at(Page::NewChannel);
    type_text(&mut ui, "yeni");
    press(&mut ui, KeyName::Enter, false);
    answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
    open_page(&mut ui, Page::NewChannel);
    asked(&commands);
    type_text(&mut ui, "ikinci");
    press(&mut ui, KeyName::Enter, false);
    let second = Manage::CreateChannel("ikinci".to_owned());
    assert_eq!(asked(&commands), [second]);

    // The live connection may tell of it first.
    let (mut ui, commands) = at(Page::NewChannel);
    hear(&mut ui, with_new());
    answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(12)))));

    // Whoever went on to something else stays there.
    for leaves_first in [true, false] {
        let (mut ui, commands) = at(Page::NewChannel);
        if !leaves_first {
            answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
        }
        push(&mut ui, &words(Key::PageClose));
        if leaves_first {
            answer(&mut ui, create.clone(), Ok(Managed::Channel(12)));
        }
        hear(&mut ui, with_new());
        assert!(commands.try_recv().is_err());
        assert_eq!(conversation(&ui).title().as_deref(), Some("#genel"));
    }
}

#[test]
fn what_is_typed_while_the_server_works_stays() {
    let (mut ui, commands) = at(Page::People);
    answer(&mut ui, Manage::Members(3), Ok(people(&[(1, "ada")])));
    type_text(&mut ui, "bora");
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "2");
    answer(&mut ui, add("bora"), Ok(Managed::Done));
    assert_eq!(
        ui.take_announcements(),
        [in_genel(Key::PersonAdded, "bora")]
    );
    // The keys are in the field still.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(
        asked(&commands),
        [
            Manage::Members(3),
            add("bora"),
            Manage::Members(3),
            add("bora2")
        ]
    );
    // And what was added is not there twice.
    answer(&mut ui, add("bora2"), Ok(Managed::Done));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [Manage::Members(3)]);
}

#[test]
fn nobody_is_asked_for_a_name_that_nobody_can_have() {
    let (mut ui, commands) = at(Page::People);
    asked(&commands);
    let long = "ç".repeat(100);
    type_text(&mut ui, &long);
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), []);
    let unknown = named(Key::PersonUnknown, &long[..80]);
    assert_eq!(ui.take_announcements(), [unknown]);
}

#[test]
fn someone_is_taken_out_only_after_a_question() {
    let (mut ui, commands) = at(Page::People);
    let here = || Ok(people(&[(1, "ada"), (2, "bora"), (4, "cem")]));
    answer(&mut ui, Manage::Members(3), here());
    asked(&commands);
    let button = named(Key::PersonRemoveLabel, "bora");
    push(&mut ui, &button);
    assert!(has_row(&mut ui, &named(Key::PersonRemoveAsk, "bora")));
    // Enter, pressed by mistake, keeps them.
    assert_eq!(
        focused(&mut ui),
        cancel(&named(Key::PersonRemoveAsk, "bora"))
    );
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(focused(&mut ui), button);
    assert_eq!(asked(&commands), []);

    push(&mut ui, &button);
    push(&mut ui, &words(Key::PersonRemove));
    assert_eq!(asked(&commands), [remove(2, "bora")]);
    // Nothing else is asked for meanwhile.
    let cem = named(Key::PersonRemoveLabel, "cem");
    assert!(matches!(buttons(&tree(&mut ui), &cem)[..], [(_, false)]));
    say_to(&mut ui, conversation::Message::Manage(Do::RemovePerson(4)));
    assert_eq!(asked(&commands), []);
    answer(&mut ui, remove(2, "bora"), Ok(Managed::Done));
    assert_eq!(
        ui.take_announcements(),
        [in_genel(Key::PersonRemoved, "bora")]
    );
    assert!(!has_row(&mut ui, "bora") && has_row(&mut ui, "cem"));
    assert_eq!(focused(&mut ui), words(Key::PersonName));

    // The question goes away also if it did not work, and the button has the keys again.
    push(&mut ui, &cem);
    push(&mut ui, &words(Key::PersonRemove));
    answer(&mut ui, remove(4, "cem"), Err(Unmanaged::NotAllowed));
    assert_eq!(
        ui.take_announcements(),
        [named(Key::PersonNotAllowed, "cem")]
    );
    assert_eq!(focused(&mut ui), cem);
}

#[test]
fn someone_without_permissions_sees_who_is_there_and_can_leave() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, Permissions::empty());
    push(&mut ui, &words(Key::PeopleOpen));
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    answer(
        &mut ui,
        Manage::Members(3),
        Ok(people(&[(1, "ada"), (2, "bora")])),
    );
    assert!(has_row(&mut ui, "bora"));
    for name in [named(Key::PersonRemoveLabel, "bora"), words(Key::PersonAdd)] {
        assert!(!has_button(&mut ui, &name), "{name}");
    }
    assert!(!is_in_tree(&mut ui, &words(Key::PersonName)));
    push(&mut ui, &words(Key::ChannelLeave));
    assert!(has_row(&mut ui, &words(Key::ChannelLeaveAsk)));
    push(&mut ui, &words(Key::ChannelLeave));
    let leave = Manage::Leave {
        channel_id: 3,
        user_id: 1,
    };
    assert_eq!(asked(&commands), [Manage::Members(3), leave.clone()]);
    // The page goes with the channel, and one cannot leave twice meanwhile.
    answer(&mut ui, leave, Ok(Managed::Done));
    assert!(!has_button(&mut ui, &words(Key::ChannelLeave)));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    assert!(!is_in_tree(&mut ui, &words(Key::PageClose)));
    assert!(!has_button(&mut ui, &words(Key::PeopleOpen)));
    // There is no composer, so the keys are where the user goes on.
    assert_eq!(focused(&mut ui), "#oyun");
}

#[test]
fn a_list_that_does_not_come_can_be_asked_for_again() {
    let bora = named(Key::PersonRemoveLabel, "bora");
    let nobody = words(Key::InvitesNone);
    for (page, list, here, sign) in [
        (
            Page::People,
            Manage::Members(3),
            people(&[(2, "bora")]),
            &bora,
        ),
        (
            Page::Invites,
            Manage::Invites,
            Managed::Invites(Vec::new()),
            &nobody,
        ),
    ] {
        let (mut ui, commands) = at(page);
        answer(&mut ui, list.clone(), Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
        assert!(is_in_tree(&mut ui, &words(Key::ListFailed)));
        hear(&mut ui, online());
        assert!(ui.take_announcements().is_empty(), "once");
        push(&mut ui, &words(Key::TryAgain));
        assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
        assert_eq!(focused(&mut ui), words(Key::PageClose));
        assert_eq!(asked(&commands), [list.clone(), list.clone()]);
        answer(&mut ui, list, Ok(here));
        assert!(is_in_tree(&mut ui, sign));
        assert!(!is_in_tree(&mut ui, &words(Key::ListFailed)));
    }
}

#[test]
fn each_channel_has_its_people() {
    let (mut ui, commands) = at(Page::People);
    answer(&mut ui, Manage::Members(3), Ok(people(&[(2, "bora")])));
    // A channel in the list brings its messages.
    say_to(&mut ui, conversation::Message::Show(9));
    assert!(!is_in_tree(&mut ui, &words(Key::PageClose)));
    push(&mut ui, &words(Key::PeopleOpen));
    assert_eq!(asked(&commands), [Manage::Members(3), Manage::Members(9)]);
    assert!(!has_row(&mut ui, "bora"));
    // A late answer is not taken for one about this channel.
    answer(&mut ui, Manage::Members(3), Ok(people(&[(2, "bora")])));
    assert!(!has_row(&mut ui, "bora"));
    answer(&mut ui, Manage::Members(9), Ok(people(&[(4, "cem")])));
    assert!(has_row(&mut ui, "cem"));
    // The same channel brings the messages too, and the keys to the composer.
    say_to(&mut ui, conversation::Message::Show(9));
    type_text(&mut ui, "burada");
    assert_eq!(conversation(&ui).draft().text(), "burada");
}

/// What the app wants on the clipboard.
fn clipboard(ui: &mut Ui) -> Option<String> {
    let mut written = None;
    ui.write_clipboard_with(|text| {
        written = Some(text.to_owned());
        true
    });
    written
}

#[test]
fn the_code_of_an_invite_is_there_once() {
    let (mut ui, commands) = at(Page::Invites);
    answer(&mut ui, Manage::Invites, Ok(Managed::Invites(Vec::new())));
    // The channel that was shown is chosen.
    for (message, wanted) in [
        (None, create_invite(1, 7, &[3])),
        (Some(Do::Accounts(25)), create_invite(25, 7, &[3])),
        (Some(Do::Days(90)), create_invite(25, 90, &[3])),
        (Some(Do::Into(9)), create_invite(25, 90, &[3, 9])),
        (Some(Do::Into(3)), create_invite(25, 90, &[9])),
        (Some(Do::Into(9)), create_invite(25, 90, &[])),
    ] {
        if let Some(message) = message {
            say_to(&mut ui, conversation::Message::Manage(message));
        }
        asked(&commands);
        push(&mut ui, &words(Key::InviteCreate));
        assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
        answer(&mut ui, wanted, Err(Unmanaged::Failed));
        assert_eq!(focused(&mut ui), words(Key::InviteCreate));
    }
    assert!(is_in_tree(&mut ui, &words(Key::InviteNoChannel)));
    push(&mut ui, &words(Key::InviteCreate));
    ui.take_announcements();
    let made = || Ok(Managed::Invite(Secret::new("duydas_i_geheim".to_owned())));
    answer(&mut ui, create_invite(25, 90, &[]), made());
    assert_eq!(ui.take_announcements(), [words(Key::InviteMade)]);
    assert_eq!(focused(&mut ui), words(Key::InviteDone));
    // The new one is in the list, once it came.
    assert_eq!(asked(&commands).last(), Some(&Manage::Invites));
    assert_eq!(clipboard(&mut ui), None);
    // Another program may keep the clipboard, and the code is only here.
    push(&mut ui, &words(Key::CopyCode));
    ui.write_clipboard_with(|_| false);
    assert_eq!(ui.take_announcements(), [words(Key::NotCopied)]);
    assert!(is_in_tree(&mut ui, &words(Key::NotCopied)));
    push(&mut ui, &words(Key::CopyAddress));
    assert!(ui.take_announcements().is_empty(), "not before it is there");
    assert_eq!(
        clipboard(&mut ui).as_deref(),
        Some("https://chat.example.org")
    );
    push(&mut ui, &words(Key::CopyCode));
    assert_eq!(clipboard(&mut ui).as_deref(), Some("duydas_i_geheim"));
    assert_eq!(
        ui.take_announcements(),
        [words(Key::Copied), words(Key::Copied)]
    );
    // It is still there after a look at the messages, but gone for good after that button.
    push(&mut ui, &words(Key::PageClose));
    assert!(!is_in_tree(&mut ui, "duydas_i_geheim"));
    open_page(&mut ui, Page::Invites);
    assert!(is_in_tree(&mut ui, "duydas_i_geheim"));
    push(&mut ui, &words(Key::InviteDone));
    assert!(!is_in_tree(&mut ui, "duydas_i_geheim"));
    assert_eq!(focused(&mut ui), words(Key::InviteCreate));
    say_to(
        &mut ui,
        conversation::Message::Manage(Do::Copy(Copied::Code)),
    );
    assert_eq!(clipboard(&mut ui), None);

    // Whoever does not wait for it finds it there.
    push(&mut ui, &words(Key::InviteCreate));
    push(&mut ui, &words(Key::PageClose));
    ui.take_announcements();
    answer(&mut ui, create_invite(25, 90, &[]), made());
    assert_eq!(ui.take_announcements(), [words(Key::InviteReady)]);
    assert!(is_in_tree(&mut ui, &words(Key::InviteReady)));
    open_page(&mut ui, Page::Invites);
    assert!(is_in_tree(&mut ui, "duydas_i_geheim"));
    let event = Event::Managed(create_invite(1, 7, &[]), made());
    assert!(!format!("{event:?}").contains("geheim"));
}

#[test]
fn an_invite_is_only_into_channels_that_the_user_is_in() {
    let (mut ui, commands) = at(Page::Invites);
    say_to(&mut ui, conversation::Message::Manage(Do::Into(9)));
    asked(&commands);
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    push(&mut ui, &words(Key::InviteCreate));
    assert_eq!(asked(&commands), [create_invite(1, 7, &[3])]);
}

/// Very many channels have a list that makes only those in view. It looks the same.
#[test]
fn very_many_channels_are_made_as_they_come_into_view() {
    let many = |count: u64| {
        let channels = (1..=count).map(|id| channel_of(id, &format!("k{id}")));
        Event::Channels(channels.collect())
    };
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, Permissions::CREATE_INVITES);
    let button =
        |ui: &mut Ui, name: &str| walk(ui, |node| node.role == Role::Button && node.name == name);
    let places = |ui: &mut Ui| {
        let heading = walk(ui, |node| {
            node.role == Role::Heading(2) && node.name == "Channels"
        });
        let channels = ["#k1", "#k2", "#k7"].map(|name| button(ui, name));
        let all = [heading].into_iter().chain(channels);
        all.map(|node| node.expect("in view").bounds)
            .collect::<Vec<_>>()
    };
    hear(&mut ui, many(100));
    let before = places(&mut ui);
    hear(&mut ui, many(1000));
    assert_eq!(places(&mut ui), before);
    let made = names(&mut ui);
    let made = made.iter().filter(|name| name.starts_with("#k")).count();
    assert!((20..100).contains(&made), "{made}");

    // All of them can be reached, and so can the buttons below them.
    let list = walk(&mut ui, |node| {
        node.role == Role::List && node.name == "Channels"
    });
    let list = list.expect("the list").bounds;
    let (x, y) = (list.x + 20, list.y + 60);
    move_to(&mut ui, (x, y));
    for _ in 0..1000 {
        let dy = -3.0;
        ui.event(WindowEvent::Wheel { dx: 0.0, dy, x, y });
        draw(&mut ui);
    }
    for name in [Key::SearchHeading, Key::InvitesHeading] {
        assert!(!button(&mut ui, &words(name)).expect("below").offscreen);
    }
    commands.try_iter().count();
    push(&mut ui, "#k1000");
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(1000)))));
    // The user is taken out of it. Once they go on, the keys are at the first one, far above.
    hear(&mut ui, Event::Left(1000));
    hear(&mut ui, many(999));
    assert!(button(&mut ui, "#k1").is_none_or(|first| first.offscreen));
    open_page(&mut ui, Page::Search);
    say_to(&mut ui, conversation::Message::Close);
    assert_eq!(focused(&mut ui), "#k1");
    assert!(!button(&mut ui, "#k1").expect("made").offscreen);
}

/// Beside a page, or when no channel is shown, nothing could take the keys. So the list stays as it is
/// until the user is back at the messages of a channel.
#[test]
fn the_keys_stay_at_a_channel_beside_a_page() {
    // The one that is shown is taken away from the user who is at no page.
    let many = |count: u64, page| {
        let left = (page == Page::Messages).then_some(3);
        let ids = (1..).filter(|id| Some(*id) != left);
        let channels = ids.map(|id| channel_of(id, &format!("k{id}")));
        Event::Channels(channels.take(count as usize).collect())
    };
    let pages = [
        Page::Search,
        Page::NewChannel,
        Page::Invites,
        Page::Roles,
        Page::Bans,
        Page::Record,
        Page::Settings,
        Page::People,
        Page::Messages,
    ];
    for page in pages {
        for (before, after) in [(100, 101), (101, 100)] {
            let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
            permit(&mut ui, Permissions::ADMINISTRATOR);
            hear(&mut ui, many(before, Page::Search));
            open_page(&mut ui, page);
            hear(&mut ui, many(before, page));
            assert_eq!(conversation(&ui).shown.is_none(), page == Page::Messages);
            let is_long = |ui: &mut Ui| {
                walk(ui, |node| {
                    node.role == Role::List && node.name == "Channels"
                })
                .is_some()
            };
            assert_eq!(is_long(&mut ui), before == 101, "{page:?}");
            for _ in 0..200 {
                if ["#k2", "Channels"].contains(&&*focused(&mut ui)) {
                    break;
                }
                press(&mut ui, KeyName::Tab, false);
            }
            if before == 101 {
                press(&mut ui, KeyName::ArrowDown, false);
            }
            let at = focused(&mut ui);
            assert!(at.starts_with("#k"), "{page:?}: {at}");
            hear(&mut ui, many(after, page));
            assert_eq!(focused(&mut ui), at, "{page:?}");
            press(&mut ui, KeyName::ArrowDown, false);
            press(&mut ui, KeyName::ArrowUp, false);
            assert_eq!(focused(&mut ui), at, "{page:?}");

            say_to(&mut ui, conversation::Message::Show(5));
            assert_eq!(is_long(&mut ui), after == 101, "{page:?}");
            assert_ne!(focused(&mut ui), "", "{page:?}");
        }
    }
}

/// The list would be another one, but before it is drawn nothing can take the keys any more.
#[test]
fn the_keys_stay_at_a_channel_whatever_comes_before_the_next_frame() {
    let without = |gone: Option<u64>, count: usize| {
        let ids = (1..).filter(|id| Some(*id) != gone);
        let channels = ids.map(|id| channel_of(id, &format!("k{id}")));
        Message::Backend(Event::Channels(channels.take(count).collect()))
    };
    let open = || Message::Conversation(conversation::Message::Manage(Do::Open(Page::Settings)));
    for (before, after) in [(100, 101), (101, 100)] {
        // A page that opens gets the keys itself.
        let close = Some(words(Key::PageClose));
        for (next, to) in [
            (without(Some(3), before), None),
            (without(Some(3), after), None),
            (open(), close),
        ] {
            let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
            ui.update(without(None, before));
            draw(&mut ui);
            while !["#k2", "Channels"].contains(&&*focused(&mut ui)) {
                press(&mut ui, KeyName::Tab, false);
            }
            for _ in 0..5 * usize::from(before == 101) {
                press(&mut ui, KeyName::ArrowDown, false);
            }
            let at = focused(&mut ui);
            assert!(at.starts_with("#k") && at != "#k3", "{at}");
            ui.update(without(None, after));
            ui.update(next);
            draw(&mut ui);
            assert_eq!(focused(&mut ui), to.unwrap_or(at));
        }
    }
}

/// Whoever goes through the channels with the keys is still there when the list becomes another one.
#[test]
fn the_keys_stay_at_the_channels_when_there_are_very_many() {
    let many = |count: u64| {
        let channels = (1..=count).map(|id| channel_of(id, &format!("k{id}")));
        Event::Channels(channels.collect())
    };
    // The one that is shown gets the keys, or if it is out of view, the list.
    for (shown, at) in [(3, "#k3"), (90, "Channels")] {
        let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        hear(&mut ui, many(100));
        say_to(&mut ui, conversation::Message::Show(shown));
        while focused(&mut ui) != "#k7" {
            press(&mut ui, KeyName::Tab, false);
        }
        hear(&mut ui, many(101));
        assert_eq!(focused(&mut ui), at);
        press(&mut ui, KeyName::ArrowDown, false);
        assert!(focused(&mut ui).starts_with("#k"));
        hear(&mut ui, many(100));
        let name = format!("#k{shown}");
        assert_eq!(focused(&mut ui), name);
        let button = walk(&mut ui, |node| {
            node.role == Role::Button && node.name == name
        });
        assert!(!button.expect("it has the keys").offscreen);
        // An Enter that was meant for another one changes nothing.
        commands.try_iter().count();
        press(&mut ui, KeyName::Enter, false);
        assert!(commands.try_recv().is_err());
    }
}

/// Each of them leads into many channels, and the page is made anew with every move of the pointer.
#[test]
fn only_the_invites_near_the_view_are_made() {
    let (mut ui, _commands) = at(Page::Invites);
    let all = (1..=1000).map(|id| invite(id, "cem", &[3, 9])).collect();
    answer(&mut ui, Manage::Invites, Ok(Managed::Invites(all)));
    let made = buttons(&tree(&mut ui), &take_back("#genel, #oyun")).len();
    assert!((2..40).contains(&made), "{made}");
}

fn take_back(into: &str) -> String {
    let label = duydas_i18n::args!(invite = into);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::InviteRemoveLabel, &label)
}

#[test]
fn invites_say_what_they_are_good_for_and_can_be_taken_back() {
    let (mut ui, commands) = at(Page::Invites);
    let mut lost = invite(4, "cem", &[3, 77, 78]);
    lost.accounts_left = 5;
    lost.holds = false;
    let mine = invite(1, "ada", &[3, 9]);
    let good = Managed::Invites(vec![mine.clone()]);
    answer(&mut ui, Manage::Invites, Ok(good));
    assert!(!is_in_tree(&mut ui, &words(Key::InviteHoldsNot)));
    let all = vec![mine, invite(2, "", &[]), lost];
    answer(&mut ui, Manage::Invites, Ok(Managed::Invites(all)));
    for said in [
        "#genel, #oyun".to_owned(),
        "For one more person, until January 1, 2027".to_owned(),
        words(Key::InviteIntoNone),
        words(Key::InviteByOperator),
        "#genel, 2 more channels".to_owned(),
        "For 5 more people, until January 1, 2027".to_owned(),
        named(Key::InviteBy, "cem"),
        words(Key::InviteHoldsNot),
    ] {
        assert!(is_in_tree(&mut ui, &said), "{said} in {:?}", names(&mut ui));
    }
    assert!(
        !is_in_tree(&mut ui, &named(Key::InviteBy, "ada")),
        "of oneself"
    );
    asked(&commands);
    let first = take_back("#genel, #oyun");
    push(&mut ui, &first);
    let ask = {
        let label = duydas_i18n::args!(invite = "#genel, #oyun");
        cancel(&Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::InviteRemoveAsk, &label))
    };
    assert_eq!(focused(&mut ui), ask);
    push(&mut ui, &ask);
    assert_eq!(focused(&mut ui), first);
    assert_eq!(asked(&commands), []);
    push(&mut ui, &first);
    push(&mut ui, &words(Key::InviteRemove));
    assert_eq!(asked(&commands), [Manage::RemoveInvite(1)]);
    ui.take_announcements();
    answer(&mut ui, Manage::RemoveInvite(1), Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), [words(Key::InviteRemoved)]);
    assert!(!has_button(&mut ui, &first));
    assert_eq!(focused(&mut ui), words(Key::InviteCreate));
}

#[test]
fn whatever_did_not_work_has_words() {
    let whys = [
        Unmanaged::NotAllowed,
        Unmanaged::NoSuchUser,
        Unmanaged::TooMany,
        Unmanaged::TooFast,
        Unmanaged::Unreachable,
        Unmanaged::MayBeDone,
        Unmanaged::Failed,
    ];
    for (page, what) in [
        (Page::NewChannel, Manage::CreateChannel("yeni".to_owned())),
        (Page::People, add("bora")),
        (Page::People, remove(2, "bora")),
        (Page::Invites, create_invite(1, 7, &[3])),
        (Page::Invites, Manage::RemoveInvite(1)),
    ] {
        let (mut ui, _commands) = at(page);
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
        // Only someone who is added can be unknown.
        let own = whys.len() - usize::from(!matches!(what, Manage::AddMember { .. }));
        assert_eq!(said.len(), own, "{what:?}");
    }
}

/// The list shows whether it was done, or who is not there any more.
#[test]
fn a_list_that_may_be_out_of_date_is_asked_for_again() {
    for (why, again) in [
        (Unmanaged::MayBeDone, true),
        (Unmanaged::NotAllowed, true),
        (Unmanaged::Unreachable, false),
        (Unmanaged::NoSuchUser, false),
    ] {
        for (page, what, list) in [
            (Page::People, add("bora"), Manage::Members(3)),
            (Page::Invites, create_invite(1, 7, &[3]), Manage::Invites),
        ] {
            let (mut ui, commands) = at(page);
            asked(&commands);
            answer(&mut ui, what, Err(why));
            let wanted = if again { vec![list] } else { Vec::new() };
            assert_eq!(asked(&commands), wanted, "{why:?}");
        }
    }
}

/// The same answer of the server has another reason for each request.
#[test]
fn the_words_fit_what_was_tried() {
    let bora = named(Key::PersonNotAllowed, "bora");
    for (what, why, said) in [
        (
            add("bora"),
            Unmanaged::NotAllowed,
            words(Key::ManageNotAllowed),
        ),
        (remove(2, "bora"), Unmanaged::NotAllowed, bora),
        (
            create_invite(1, 7, &[3]),
            Unmanaged::NotAllowed,
            words(Key::InviteNotAllowed),
        ),
        (
            Manage::RemoveInvite(1),
            Unmanaged::NotAllowed,
            words(Key::InviteGone),
        ),
        (
            create_invite(1, 7, &[3]),
            Unmanaged::TooMany,
            words(Key::InvitesTooMany),
        ),
        (add("bora"), Unmanaged::TooMany, words(Key::ChannelsTooMany)),
    ] {
        let (mut ui, _commands) = at(Page::Invites);
        answer(&mut ui, what, Err(why));
        assert_eq!(ui.take_announcements(), [said]);
    }
}

/// Whoever left the page does not see the list, and need not hear of it.
#[test]
fn a_list_that_does_not_come_is_told_only_on_its_page() {
    for (page, list) in [
        (Page::People, Manage::Members(3)),
        (Page::Invites, Manage::Invites),
    ] {
        let (mut ui, _commands) = at(page);
        push(&mut ui, &words(Key::PageClose));
        ui.take_announcements();
        answer(&mut ui, list, Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), Vec::<String>::new());
    }
}

#[test]
fn an_answer_after_the_page_was_left_is_told_if_it_matters() {
    let (mut ui, commands) = at(Page::People);
    answer(&mut ui, Manage::Members(3), Ok(people(&[(1, "ada")])));
    type_text(&mut ui, "bora");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageClose));
    asked(&commands);
    type_text(&mut ui, "mesaj");
    ui.take_announcements();
    let failed = named(Key::PersonUnknown, "bora");
    answer(&mut ui, add("bora"), Err(Unmanaged::NoSuchUser));
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&failed));
    assert!(is_in_tree(&mut ui, &failed));
    // The keys stay where the user types, and nothing is asked for.
    type_text(&mut ui, "!");
    assert_eq!(conversation(&ui).draft().text(), "mesaj!");
    assert_eq!(asked(&commands), []);
    say_to(&mut ui, conversation::Message::Show(3));
    assert!(!is_in_tree(&mut ui, &failed));
    // What worked is only told.
    let added = in_genel(Key::PersonAdded, "bora");
    answer(&mut ui, add("bora"), Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&added));
    assert!(!is_in_tree(&mut ui, &added));
    type_text(&mut ui, "?");
    assert_eq!(conversation(&ui).draft().text(), "mesaj!?");
}

#[test]
fn whoever_signs_out_leaves_no_page_and_no_code() {
    let (mut ui, _commands) = at(Page::Invites);
    let code = Secret::new("duydas_i_geheim".to_owned());
    answer(
        &mut ui,
        create_invite(1, 7, &[3]),
        Ok(Managed::Invite(code)),
    );
    ui.update(Message::SignOut);
    hear(&mut ui, Event::SignedOut(None));
    hear(&mut ui, Event::SignedIn(account()));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert!(!is_in_tree(&mut ui, "duydas_i_geheim"));
    assert!(!has_button(&mut ui, &words(Key::InvitesHeading)));
    permit(&mut ui, ALL);
    open_page(&mut ui, Page::Invites);
    assert!(!is_in_tree(&mut ui, "duydas_i_geheim"));
}

/// Whoever is typing must not open a question, or a channel, with the next Enter.
#[test]
fn a_button_that_comes_into_view_again_leaves_the_keys_alone() {
    let (mut ui, commands) = at(Page::People);
    let names: Vec<(u64, String)> = (2..200).map(|id| (id, format!("u{id:03}"))).collect();
    let names: Vec<(u64, &str)> = names.iter().map(|(id, name)| (*id, &**name)).collect();
    answer(&mut ui, Manage::Members(3), Ok(people(&names)));
    let button = named(Key::PersonRemoveLabel, "u003");
    let field = middle(&mut ui, &words(Key::PersonName));
    for clicks in [false, true] {
        push(&mut ui, &button);
        push(&mut ui, &cancel(&named(Key::PersonRemoveAsk, "u003")));
        assert_eq!(focused(&mut ui), button);
        if clicks {
            click(&mut ui, field);
            type_text(&mut ui, "ce");
        }
        for notches in [-50.0, 50.0] {
            turn(&mut ui, notches);
        }
        assert!(has_button(&mut ui, &button), "in view again");
        assert_ne!(focused(&mut ui), button);
    }
    type_text(&mut ui, "m");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [Manage::Members(3), add("cem")]);

    // Nor does one that was not in view when it was to get them.
    answer(&mut ui, add("cem"), Err(Unmanaged::Failed));
    push(&mut ui, &button);
    push(&mut ui, &words(Key::PersonRemove));
    turn(&mut ui, -50.0);
    answer(&mut ui, remove(3, "u003"), Err(Unmanaged::Failed));
    click(&mut ui, field);
    type_text(&mut ui, "x");
    turn(&mut ui, 50.0);
    assert_eq!(focused(&mut ui), words(Key::PersonName));
}

#[test]
fn an_invite_leads_into_the_channel_that_is_shown_unless_others_are_chosen() {
    let (mut ui, commands) = at(Page::Invites);
    let made = || Ok(Managed::Invite(Secret::new("duydas_i_geheim".to_owned())));
    let wanted = |ui: &mut Ui| {
        asked(&commands);
        push(ui, &words(Key::InviteCreate));
        match asked(&commands).pop() {
            Some(Manage::CreateInvite { channels, .. }) => channels,
            other => panic!("{other:?}"),
        }
    };
    let go = |ui: &mut Ui, channel| {
        say_to(ui, conversation::Message::Show(channel));
        open_page(ui, Page::Invites);
    };
    assert_eq!(wanted(&mut ui), [3]);
    answer(&mut ui, create_invite(1, 7, &[3]), made());
    push(&mut ui, &words(Key::InviteDone));
    go(&mut ui, 9);
    assert_eq!(wanted(&mut ui), [9]);
    answer(&mut ui, create_invite(1, 7, &[9]), Err(Unmanaged::Failed));
    // What was chosen stays until the invite is made, also if that is nothing.
    choose(&mut ui, "#oyun");
    go(&mut ui, 3);
    assert_eq!(wanted(&mut ui), Vec::<u64>::new());
    answer(&mut ui, create_invite(1, 7, &[]), made());
    push(&mut ui, &words(Key::InviteDone));
    assert_eq!(wanted(&mut ui), [3]);
}

#[test]
fn the_keys_are_somewhere_also_when_their_place_is_gone() {
    // The user may not add anyone any more.
    let (mut ui, _commands) = at(Page::People);
    answer(
        &mut ui,
        Manage::Members(3),
        Ok(people(&[(1, "ada"), (2, "bora")])),
    );
    type_text(&mut ui, "cem");
    press(&mut ui, KeyName::Enter, false);
    answer(&mut ui, add("cem"), Err(Unmanaged::NotAllowed));
    assert_eq!(focused(&mut ui), words(Key::PersonName));
    // Nothing moves if they still may, or never could.
    permit(&mut ui, ALL);
    assert_eq!(focused(&mut ui), words(Key::PersonName));
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    permit(&mut ui, Permissions::empty());
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    assert!(!has_row(&mut ui, &named(Key::PersonRemoveAsk, "bora")));

    // There is no channel, and so no composer.
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    hear(&mut ui, online());
    hear(&mut ui, Event::Channels(Vec::new()));
    permit(&mut ui, ALL);
    push(&mut ui, &words(Key::InvitesHeading));
    push(&mut ui, &words(Key::PageClose));
    assert_eq!(focused(&mut ui), words(Key::SearchHeading));
}

/// The keys went to the first channel once, and are not to follow whichever is first later.
#[test]
fn a_channel_that_comes_first_does_not_take_the_keys_from_the_composer() {
    let (mut ui, commands) = at(Page::People);
    answer(
        &mut ui,
        Manage::Members(3),
        Ok(people(&[(1, "ada"), (2, "bora")])),
    );
    let leave = Manage::Leave {
        channel_id: 3,
        user_id: 1,
    };
    answer(&mut ui, leave, Ok(Managed::Done));
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    assert_eq!(focused(&mut ui), "#oyun");
    hear(
        &mut ui,
        Event::Channels(vec![channel_of(5, "bir"), channel_of(9, "oyun")]),
    );
    assert_eq!(focused(&mut ui), "#oyun");
    push(&mut ui, "#oyun");
    type_text(&mut ui, "mer");
    hear(
        &mut ui,
        Event::Channels(vec![
            channel_of(4, "ada"),
            channel_of(5, "bir"),
            channel_of(9, "oyun"),
        ]),
    );
    type_text(&mut ui, "haba");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(9, "merhaba".to_owned())]);
}

/// Whoever is taken out by others may be typing a name, and Enter would open another channel.
#[test]
fn someone_who_is_taken_out_does_not_get_to_another_channel() {
    let (mut ui, commands) = at(Page::People);
    type_text(&mut ui, "ce");
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    commands.try_iter().count();
    press(&mut ui, KeyName::Enter, false);
    assert!(commands.try_recv().is_err());
    assert_eq!(conversation(&ui).shown, None);
}

#[test]
fn what_was_done_in_another_channel_says_which() {
    for (what, key) in [
        (add("bora"), Key::PersonAdded),
        (remove(2, "bora"), Key::PersonRemoved),
    ] {
        let (mut ui, _commands) = at(Page::People);
        say_to(&mut ui, conversation::Message::Show(9));
        open_page(&mut ui, Page::People);
        answer(&mut ui, Manage::Members(9), Ok(people(&[(2, "bora")])));
        ui.take_announcements();
        answer(&mut ui, what, Ok(Managed::Done));
        assert_eq!(ui.take_announcements(), [in_genel(key, "bora")]);
        assert!(has_row(&mut ui, "bora"), "still in this one");
    }
}

/// The pointer leaves the keys on the button, which cannot be pressed until the answer is there.
#[test]
fn after_a_click_that_did_not_work_the_field_has_the_keys_again() {
    let name = || "yeni".to_owned();
    for (page, field, button, what) in [
        (
            Page::NewChannel,
            Key::ChannelName,
            Key::ChannelCreate,
            Manage::CreateChannel(name()),
        ),
        (Page::People, Key::PersonName, Key::PersonAdd, add(&name())),
    ] {
        let (mut ui, commands) = at(page);
        type_text(&mut ui, &name());
        asked(&commands);
        let button = middle(&mut ui, &words(button));
        click(&mut ui, button);
        assert_eq!(asked(&commands), std::slice::from_ref(&what));
        assert_ne!(focused(&mut ui), words(field));
        answer(&mut ui, what, Err(Unmanaged::Failed));
        assert_eq!(focused(&mut ui), words(field));
    }
}

/// The question was about what was on the page then.
#[test]
fn a_question_goes_with_its_page() {
    let (mut ui, _commands) = at(Page::People);
    answer(
        &mut ui,
        Manage::Members(3),
        Ok(people(&[(1, "ada"), (2, "bora")])),
    );
    let ask = named(Key::PersonRemoveAsk, "bora");
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    assert!(has_row(&mut ui, &ask));
    push(&mut ui, &words(Key::PageClose));
    open_page(&mut ui, Page::People);
    assert!(has_row(&mut ui, "bora") && !has_row(&mut ui, &ask));
}

/// Then only the operator can bring anyone back into it.
#[test]
fn the_last_one_in_a_channel_is_told_so() {
    let (mut ui, _commands) = at(Page::People);
    for (members, ask) in [
        (&[(1, "ada")][..], Key::ChannelLeaveLastAsk),
        (&[(1, "ada"), (2, "bora")][..], Key::ChannelLeaveAsk),
    ] {
        answer(&mut ui, Manage::Members(3), Ok(people(members)));
        push(&mut ui, &words(Key::ChannelLeave));
        assert!(has_row(&mut ui, &words(ask)));
        push(&mut ui, &cancel(&words(ask)));
    }
}

/// Otherwise nothing would have the keys.
#[test]
fn what_is_gone_from_a_new_list_does_not_keep_the_keys() {
    let (mut ui, _commands) = at(Page::People);
    let button = named(Key::PersonRemoveLabel, "bora");
    for list in [Ok(people(&[(1, "ada")])), Err(Unmanaged::Failed)] {
        answer(
            &mut ui,
            Manage::Members(3),
            Ok(people(&[(1, "ada"), (2, "bora")])),
        );
        push(&mut ui, &button);
        push(&mut ui, &words(Key::PersonRemove));
        answer(&mut ui, remove(2, "bora"), Err(Unmanaged::MayBeDone));
        assert_eq!(focused(&mut ui), button);
        answer(&mut ui, Manage::Members(3), list);
        assert_eq!(focused(&mut ui), words(Key::PersonName));
    }
    let (mut ui, _commands) = at(Page::Invites);
    let there = Managed::Invites(vec![invite(1, "ada", &[9])]);
    answer(&mut ui, Manage::Invites, Ok(there));
    let label = duydas_i18n::args!(invite = "#oyun");
    let label = Localizer::new(UiLocale::SHIPPED[0]).tr_args(Key::InviteRemoveLabel, &label);
    push(&mut ui, &label);
    push(&mut ui, &words(Key::InviteRemove));
    answer(&mut ui, Manage::RemoveInvite(1), Err(Unmanaged::NotAllowed));
    assert_eq!(focused(&mut ui), label);
    answer(&mut ui, Manage::Invites, Ok(Managed::Invites(Vec::new())));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
}

/// A question about an invite has nothing to do with who may make channels.
#[test]
fn a_question_stays_when_another_right_is_lost() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let invites = Permissions::CREATE_INVITES;
    permit(&mut ui, invites | Permissions::MANAGE_CHANNELS);
    open_page(&mut ui, Page::Invites);
    let there = Managed::Invites(vec![invite(1, "ada", &[9])]);
    answer(&mut ui, Manage::Invites, Ok(there));
    let label = duydas_i18n::args!(invite = "#oyun");
    let of = |key| Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &label);
    push(&mut ui, &of(Key::InviteRemoveLabel));
    permit(&mut ui, invites);
    assert_eq!(focused(&mut ui), cancel(&of(Key::InviteRemoveAsk)));
}

/// Whoever types a name when the field goes away must press nothing with the next Enter.
#[test]
fn a_field_that_goes_away_sends_the_keys_nowhere() {
    // Also whoever is just about to begin.
    for typed in ["ce", ""] {
        let (mut ui, commands) = at(Page::People);
        type_text(&mut ui, typed);
        permit(&mut ui, Permissions::empty());
        asked(&commands);
        type_text(&mut ui, "m");
        press(&mut ui, KeyName::Enter, false);
        assert!(has_button(&mut ui, &words(Key::PageClose)), "still open");
        assert_eq!(asked(&commands), []);
    }
}

/// The list may come while the user reads the question.
#[test]
fn a_question_stays_when_the_list_still_has_what_it_is_about() {
    let (mut ui, _commands) = at(Page::People);
    let there = || Ok(people(&[(1, "ada"), (77, "bora")]));
    answer(&mut ui, Manage::Members(3), there());
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    let ask = focused(&mut ui);
    assert_eq!(ask, cancel(&named(Key::PersonRemoveAsk, "bora")));
    answer(&mut ui, Manage::Members(3), there());
    assert_eq!(focused(&mut ui), ask);

    let (mut ui, _commands) = at(Page::Invites);
    let there = || Ok(Managed::Invites(vec![invite(77, "ada", &[9])]));
    answer(&mut ui, Manage::Invites, there());
    let label = duydas_i18n::args!(invite = "#oyun");
    let of = |key| Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &label);
    push(&mut ui, &of(Key::InviteRemoveLabel));
    let ask = cancel(&of(Key::InviteRemoveAsk));
    assert_eq!(focused(&mut ui), ask);
    answer(&mut ui, Manage::Invites, there());
    assert_eq!(focused(&mut ui), ask);
}

/// Being taken out of a channel later is not the leaving from before.
#[test]
fn a_channel_that_was_left_from_another_one_is_forgotten() {
    let (mut ui, _commands) = at(Page::People);
    let leave = Manage::Leave {
        channel_id: 3,
        user_id: 1,
    };
    answer(&mut ui, leave, Ok(Managed::Done));
    let show = |id| conversation::Message::Show(id);
    say_to(&mut ui, show(9));
    let both = || vec![channel_of(3, "genel"), channel_of(9, "oyun")];
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    hear(&mut ui, Event::Channels(both()));
    say_to(&mut ui, show(3));
    open_page(&mut ui, Page::People);
    type_text(&mut ui, "ce");
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(conversation(&ui).shown, None);
}

/// A message by its number, who wrote it, when in minutes, and what it answers.
fn said_by(sequence: u64, author_id: u64, minutes: u64, reply_to: u64) -> HistoryMessage {
    HistoryMessage {
        author_id,
        author_name: format!("ğ{author_id}"),
        created_at_ms: minutes * 60_000,
        reply_to,
        ..written(sequence)
    }
}

/// The rows of the messages from the top on, with what each is called and how tall it is.
fn message_rows(ui: &mut Ui) -> Vec<(String, u32)> {
    let mut rows = Vec::new();
    walk(ui, |node| {
        if node.role == Role::ListItem {
            rows.push((node.bounds.y, node.name.clone(), node.bounds.height));
        }
        false
    });
    rows.sort();
    let rows = rows
        .into_iter()
        .filter(|(_, name, _)| name.contains("text "));
    rows.map(|(_, name, height)| (name, height)).collect()
}

/// Which rows of messages have no name above them, by how tall they are.
fn have_no_name(ui: &mut Ui) -> Vec<bool> {
    // Between the two, for one line on the box font.
    let rows = message_rows(ui).into_iter();
    rows.map(|(_, height)| height < 54).collect()
}

/// Which rows of messages have nothing where the disc of whoever wrote them would be.
fn have_no_disc(ui: &mut Ui, (width, height): (u32, u32)) -> Vec<bool> {
    let mut rows = Vec::new();
    walk(ui, |node| {
        if node.role == Role::ListItem && node.name.contains("text ") {
            rows.push(node.bounds);
        }
        false
    });
    rows.sort_by_key(|it| it.y);
    let behind = ui.background();
    let mut canvas = Canvas::new(width, height, behind).expect("a canvas");
    let mut scene = Scene::new();
    ui.draw(&mut scene);
    Renderer::new().render(&mut scene, &mut canvas, behind);
    let at = |x: i32, y: i32| canvas.pixel(x as u32, y as u32);
    let is_empty = |row: duydas_sys::window::Rect| {
        let xs = row.x + 1..row.x + 8 + initial::LARGE as i32;
        // One row begins where another ends.
        let mut ys = row.y + 2..row.y + row.height as i32 - 2;
        ys.all(|y| xs.clone().all(|x| at(x, y) == at(row.x + 1, row.y + 2)))
    };
    rows.into_iter().map(is_empty).collect()
}

/// The same of these messages, which are shown then. All of them are called after whoever wrote them
/// and when.
fn below_a_name(ui: &mut Ui, messages: &[HistoryMessage]) -> Vec<bool> {
    let shown = Event::Shown {
        channel_id: 3,
        older: None,
        messages: messages.to_vec(),
    };
    hear(ui, shown);
    let rows = message_rows(ui);
    assert_eq!(rows.len(), messages.len());
    for ((name, _), message) in rows.iter().zip(messages) {
        assert!(name.starts_with(&message.author_name), "{name}");
        let at = duydas_i18n::local_time(message.created_at_ms).expect("a time");
        let l = Localizer::new(UiLocale::SHIPPED[0]);
        let time = l.format_time(at.hour, at.minute).expect("a time");
        assert!(name.contains(&time), "{name}: {time}");
    }
    have_no_name(ui)
}

#[test]
fn what_one_person_writes_in_a_row_stands_below_one_name() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], (1100, 1600), 1.0);
    let noon = 24 * 60 + 12 * 60;
    let all = |all: &[(u64, u64, u64)]| {
        let of = |(at, &(author, minutes, reply_to)): (usize, &(u64, u64, u64))| {
            said_by(at as u64 + 1, author, minutes, reply_to)
        };
        all.iter().enumerate().map(of).collect::<Vec<_>>()
    };
    let messages = all(&[
        (1, noon, 0),
        (1, noon + 1, 0),
        (1, noon + 5, 0),
        // Someone else, and the first one again.
        (2, noon + 5, 0),
        (1, noon + 5, 0),
        // Not soon enough.
        (1, noon + 10, 0),
        (1, noon + 11, 0),
        // The server's clock was set back.
        (1, noon - 19, 0),
        (1, noon - 18, 0),
    ]);
    let expected = [false, true, true, false, false, false, true, false, true];
    assert_eq!(below_a_name(&mut ui, &messages), expected);
    assert_eq!(have_no_disc(&mut ui, (1100, 1600)), expected);
    // An answer says whose it is, and what comes after it goes on.
    let answer = all(&[(1, noon, 0), (1, noon, 1), (1, noon, 0)]);
    assert_eq!(below_a_name(&mut ui, &answer), [false, false, true]);
    // What it answers makes it taller, so its height is that of one that nothing stands above.
    let heights = |ui: &mut Ui| -> Vec<u32> {
        let rows = message_rows(ui).into_iter();
        rows.map(|(_, height)| height).collect()
    };
    below_a_name(&mut ui, &all(&[(1, noon, 1), (1, noon, 0), (1, noon, 1)]));
    let rows = heights(&mut ui);
    // A row may begin between two pixels.
    assert!(rows[0].abs_diff(rows[2]) <= 1, "{rows:?}");
    let waits = |reply_to, content| Pending {
        reply_to,
        ..pending(3, content, State::Waiting)
    };
    let waiting = vec![
        waits(1, "text a"),
        waits(0, "text ab"),
        waits(1, "text abc"),
    ];
    hear(&mut ui, Event::Pending(waiting));
    let rows = heights(&mut ui);
    assert!(rows[4] + 10 < rows[3], "{rows:?}");
    assert!(rows[3].abs_diff(rows[5]) <= 1, "{rows:?}");
    hear(&mut ui, Event::Pending(Vec::new()));
    // A minute later it is another day, once in 24 hours wherever this runs.
    let quarters = (0..96).map(|quarter| noon + quarter * 15);
    let across = quarters.filter(|&at| {
        let two = all(&[(1, at - 1, 0), (1, at, 0)]);
        below_a_name(&mut ui, &two) == [false, false]
    });
    assert_eq!(across.count(), 1);
}

/// What was above a message goes away, or comes, and it is told anew whose it is.
#[test]
fn a_message_has_its_name_again_when_the_one_above_it_goes() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], (1100, 1600), 1.0);
    let noon = 36 * 60;
    let of = |sequence| said_by(sequence, 1, noon, 0);
    assert_eq!(
        below_a_name(&mut ui, &[of(4), of(5), of(6)]),
        [false, true, true]
    );
    let gone = Event::Deleted {
        channel_id: 3,
        sequence: 4,
    };
    hear(&mut ui, gone);
    assert_eq!(have_no_name(&mut ui), [false, true]);
    let shown = Event::Shown {
        channel_id: 3,
        older: Some(5),
        messages: vec![of(5), of(6)],
    };
    hear(&mut ui, shown);
    let older = Event::Older {
        channel_id: 3,
        messages: vec![of(3)],
        older: None,
    };
    hear(&mut ui, older);
    assert_eq!(have_no_name(&mut ui), [false, true, true]);
}

/// The messages that are here already come before it is known who the user is.
#[test]
fn what_waits_goes_on_from_the_users_own_message() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], (1100, 1600), 1.0);
    let named = below_a_name(&mut ui, &[said_by(1, 1, 36 * 60, 0)]);
    assert_eq!(named, [false]);
    let waiting = |content| pending(3, content, State::Waiting);
    hear(
        &mut ui,
        Event::Pending(vec![waiting("text a"), waiting("text ab")]),
    );
    assert_eq!(have_no_name(&mut ui), [false, false, true]);
    permit(&mut ui, Permissions::empty());
    assert_eq!(have_no_name(&mut ui), [false, true, true]);
    // Below somebody else's it has a name of its own.
    let shown = Event::Shown {
        channel_id: 3,
        older: None,
        messages: vec![said_by(1, 2, 36 * 60, 0)],
    };
    hear(&mut ui, shown);
    assert_eq!(have_no_name(&mut ui), [false, false, true]);
}

/// Before the server told who the user is, there is nothing else that could take the keys.
#[test]
fn the_keys_are_somewhere_also_without_any_channel_or_connection() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    hear(&mut ui, Event::Channels(Vec::new()));
    push(&mut ui, &words(Key::SettingsTitle));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    push(&mut ui, &words(Key::PageClose));
    assert_eq!(focused(&mut ui), words(Key::SettingsTitle));
    // They stay there when more is known.
    permit(&mut ui, ALL);
    assert_eq!(focused(&mut ui), words(Key::SettingsTitle));
}

/// The settings get longer once there is a connection. Enter is not to sign out anyone who does not
/// see the button any more.
#[test]
fn the_button_that_signs_out_stays_in_view_with_the_keys() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    push(&mut ui, &words(Key::SettingsTitle));
    let sign_out = words(Key::SignOut);
    let mut steps = 0;
    while focused(&mut ui) != sign_out {
        press(&mut ui, KeyName::Tab, false);
        steps += 1;
        assert!(steps < 40, "it never has the keys");
    }
    assert!(is_in_view(&mut ui, &sign_out));
    let online = Event::Online {
        longest: 100,
        longest_file: 0,
        user_id: 1,
        most_in_call: 25,
    };
    hear(&mut ui, online);
    permit(&mut ui, ALL);
    assert_eq!(focused(&mut ui), sign_out);
    assert!(is_in_view(&mut ui, &sign_out));
}

/// Without scrolling, in the window that the app opens at first: the button that sends a form.
#[test]
fn the_button_of_a_form_is_seen_whole() {
    let last_wrong = [None, Some(Problem::Unauthorized), Some(Problem::CodeNeeded)];
    for locale in UiLocale::selectable() {
        let l = Localizer::new(locale);
        for (is_new, wrong) in [
            (false, last_wrong[0]),
            (false, last_wrong[1]),
            (false, last_wrong[2]),
            (true, None),
        ] {
            let (mut ui, _commands) = open(locale, SIZES[0], 1.0);
            hear(&mut ui, Event::SignedOut(wrong));
            let mut name = l.tr(Key::SignIn);
            if is_new {
                push(&mut ui, &l.tr(Key::GoToSignUp));
                name = l.tr(Key::SignUp);
            }
            let tree = tree(&mut ui);
            let [(id, _)] = buttons(&tree, &name)[..] else {
                panic!("{name}");
            };
            let node = tree.get(id).expect("a node");
            assert!(!node.offscreen, "{locale:?} {wrong:?}");
            let bounds = node.bounds;
            // Text with room around it: 23 + 2 * 12.
            assert!(
                bounds.height >= 46 && bounds.y >= 0,
                "{locale:?} {wrong:?}: {bounds:?}"
            );
            let bottom = bounds.y + bounds.height.cast_signed();
            assert!(
                bottom <= SIZES[0].1.cast_signed(),
                "{locale:?} {wrong:?}: {bounds:?}"
            );
        }
    }
}

/// Whether this button has the color of what cannot be put right.
fn is_red(ui: &mut Ui, name: &str) -> bool {
    let tree = tree(ui);
    let [(id, _)] = buttons(&tree, name)[..] else {
        panic!("{name}");
    };
    let bounds = tree.get(id).expect("a node").bounds;
    // Inside its edge, and left of its text.
    let (x, y) = (bounds.x + 5, bounds.y + bounds.height.cast_signed() / 2);
    let at = y.cast_unsigned() * SIZES[0].0 + x.cast_unsigned();
    let danger = Theme::DARK.danger;
    let danger = u32::from(danger.r) << 16 | u32::from(danger.g) << 8 | u32::from(danger.b);
    calls::picture(ui)[at as usize] & 0x00ff_ffff == danger
}

/// The button that takes something away does not look like the one that sends a message.
#[test]
fn what_takes_something_away_is_red() {
    let (mut ui, _commands) = at_with(Page::People, ALL);
    let all = people(&[(1, "ada"), (2, "bora")]);
    answer(&mut ui, Manage::Members(3), Ok(all));
    push(&mut ui, &named(Key::PersonRemoveLabel, "bora"));
    // Nothing is decided yet.
    let ban = words(Key::PersonBan);
    assert!(!is_red(&mut ui, &ban));
    push(&mut ui, &ban);
    assert!(is_red(&mut ui, &ban));

    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let waits = pending(3, "text", State::Waiting);
    hear(&mut ui, Event::Pending(vec![waits]));
    ui.update(Message::SignOut);
    draw(&mut ui);
    assert!(is_red(&mut ui, &words(Key::SignOutAnyway)));
}

/// Whoever is signing out is not welcomed.
#[test]
fn only_who_comes_is_welcomed() {
    let welcome = words(Key::WelcomeHeading);
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    assert!(is_in_tree(&mut ui, &welcome));
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let waits = pending(3, "text", State::Waiting);
    hear(&mut ui, Event::Pending(vec![waits]));
    ui.update(Message::SignOut);
    assert!(is_in_tree(&mut ui, &words(Key::SignOutAnyway)));
    assert!(!is_in_tree(&mut ui, &welcome));
    ui.update(Message::SignOut);
    assert!(is_in_tree(&mut ui, &words(Key::SigningOut)));
    assert!(!is_in_tree(&mut ui, &welcome));
}

/// What says that a channel can be made has the button for it beside it.
#[test]
fn whoever_has_no_channel_can_make_one_right_there() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    hear(&mut ui, online());
    hear(&mut ui, Event::Channels(Vec::new()));
    let new = words(Key::ChannelNew);
    let count = |ui: &mut Ui| buttons(&tree(ui), &new).len();
    assert_eq!(count(&mut ui), 0);
    permit(&mut ui, ALL);
    assert_eq!(count(&mut ui), 2, "one beside the channels, and one here");
    let tree = tree(&mut ui);
    let bounds = |(id, _): (NodeId, bool)| tree.get(id).expect("a node").bounds;
    let here = buttons(&tree, &new)
        .into_iter()
        .map(bounds)
        .max_by_key(|it| it.x);
    let here = here.expect("a button");
    click(&mut ui, (here.x + 5, here.y + 5));
    assert!(is_in_tree(&mut ui, &words(Key::ChannelNewHint)));
}

/// The button beside the pages that is marked is the one that led to the page.
#[test]
fn pages_belong_to_the_button_that_leads_to_them() {
    for (page, section) in [
        (Page::Password, Page::Settings),
        (Page::SecondStep, Page::Settings),
        (Page::RoleForm(None), Page::Roles),
        (Page::RolePeople(5), Page::Roles),
        (Page::Found, Page::Search),
        (Page::Bans, Page::Bans),
    ] {
        assert_eq!(page.section(), section);
    }
    // It has the bar at its start, and no other has.
    let buttons = [Key::SettingsTitle, Key::RolesHeading, Key::BansHeading];
    for (page, marked) in [
        (Page::Messages, None),
        (Page::Password, Some(Key::SettingsTitle)),
        (Page::RoleForm(None), Some(Key::RolesHeading)),
        (Page::Bans, Some(Key::BansHeading)),
    ] {
        let (mut ui, _commands) = at_with(page, ALL);
        let pixels = calls::picture(&mut ui);
        for button in buttons {
            let (id, _) = buttons_named(&mut ui, button);
            let bounds = tree(&mut ui).get(id).expect("a node").bounds;
            let (x, y) = (bounds.x + 1, bounds.y + bounds.height.cast_signed() / 2);
            let at = y.cast_unsigned() * SIZES[0].0 + x.cast_unsigned();
            let is_marked = pixels[at as usize] & 0x00ff_ffff == 0x00f2_a93b;
            assert_eq!(is_marked, marked == Some(button), "{page:?}: {button:?}");
        }
    }
}

/// The first of the buttons that are called this.
fn buttons_named(ui: &mut Ui, key: Key) -> (NodeId, bool) {
    buttons(&tree(ui), &words(key))[0]
}

/// Those pages are opened from the settings.
#[test]
fn the_pages_about_the_account_lead_back_to_the_settings() {
    for page in [Page::Password, Page::SecondStep] {
        let (mut ui, _commands) = at(Page::Settings);
        open_page(&mut ui, page);
        ui.take_announcements();
        push(&mut ui, &words(Key::PageCloseToSettings));
        assert_eq!(ui.take_announcements(), [words(Key::SettingsTitle)]);
        assert_eq!(focused(&mut ui), words(Key::PageClose));
        push(&mut ui, &words(Key::PageClose));
        type_text(&mut ui, "a");
        assert_eq!(conversation(&ui).draft().text(), "a");
    }
}
