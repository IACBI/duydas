//! The page for another password.

use super::super::super::manage::{PasswordMessage, StepMessage};
use super::*;

const NEW: &str = "neun Pferde im Regen";

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn change(old: &str, new: &str, code: Option<&str>) -> Manage {
    Manage::ChangePassword {
        old: secret(old),
        new: secret(new),
        code: code.map(secret),
    }
}

fn me(has_authenticator: bool) -> Event {
    Event::Me(Me {
        user_id: 1,
        name: "ada".to_owned(),
        permissions: 0,
        has_authenticator,
    })
}

/// Someone without any role, with the page open in the smallest window.
fn at_password(has_authenticator: bool) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    hear(&mut ui, me(has_authenticator));
    ui.take_announcements();
    push(&mut ui, &words(Key::SettingsTitle));
    ui.take_announcements();
    push(&mut ui, &words(Key::PasswordChangeHeading));
    assert_eq!(ui.take_announcements(), [words(Key::PasswordChangeHeading)]);
    (ui, commands)
}

fn put(ui: &mut Ui, message: PasswordMessage) {
    say_to(ui, conversation::Message::Manage(Do::Password(message)));
}

fn insert(text: &str) -> Action {
    Action::Insert(text.to_owned())
}

fn fill(ui: &mut Ui, old: &str, new: &str, code: &str) {
    put(ui, PasswordMessage::Old(insert(old)));
    put(ui, PasswordMessage::New(insert(new)));
    put(ui, PasswordMessage::Code(insert(code)));
}

fn too_short() -> String {
    let count = i64::try_from(duydas_core::SHORTEST_PASSWORD).expect("a small number");
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    l.tr_args(Key::PasswordTooShort, &duydas_i18n::args!(count = count))
}

#[test]
fn it_is_changed_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            for has_step in [false, true] {
                let l = Localizer::new(locale);
                let (mut ui, commands) = start(locale, size, scale);
                hear(&mut ui, me(has_step));
                push(&mut ui, &l.tr(Key::SettingsTitle));
                ui.take_announcements();
                push(&mut ui, &l.tr(Key::PasswordChangeHeading));
                assert_eq!(is_in_tree(&mut ui, &l.tr(Key::Code)), has_step);
                let go = in_tree(&mut ui, &l.tr(Key::PasswordChange));
                // With a code it is just below the smallest window, and comes with the last field.
                let is_shipped = UiLocale::SHIPPED.contains(&locale) && !has_step;
                assert!(!go.offscreen || !is_shipped, "{locale:?} {size:?}");
                fill(&mut ui, " geheim ", NEW, " 123 456 ");
                push(&mut ui, &l.tr(Key::PasswordChange));
                let code = has_step.then_some("123 456");
                let wanted = change(" geheim ", NEW, code);
                assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
                ui.take_announcements();
                answer(&mut ui, wanted, Ok(Managed::Done));
                assert_eq!(ui.take_announcements(), [l.tr(Key::PasswordChanged)]);
                assert!(is_in_view(&mut ui, &l.tr(Key::PasswordChanged)));
                assert_eq!(focused(&mut ui), l.tr(Key::PageCloseToSettings));
                assert!(!is_in_tree(&mut ui, &l.tr(Key::PasswordNew)));
                // Whoever is asked whether they want to sign out comes back to it.
                hear(
                    &mut ui,
                    Event::Pending(vec![pending(3, "a", State::Waiting)]),
                );
                push(&mut ui, &l.tr(Key::SettingsTitle));
                ui.take_announcements();
                push(&mut ui, &l.tr(Key::SignOut));
                push(&mut ui, &l.tr(Key::Cancel));
                assert_eq!(focused(&mut ui), l.tr(Key::PageClose));
                // There may be another one, and nothing is left in the fields.
                push(&mut ui, &l.tr(Key::PageClose));
                push(&mut ui, &l.tr(Key::SettingsTitle));
                ui.take_announcements();
                push(&mut ui, &l.tr(Key::PasswordChangeHeading));
                ui.take_announcements();
                push(&mut ui, &l.tr(Key::PasswordChange));
                assert!(asked(&commands).is_empty());
                let missing = l.tr(Key::PasswordMissing);
                assert_eq!(ui.take_announcements(), [missing]);
            }
        }
    }
}

#[test]
fn what_is_missing_or_wrong_is_said_before_anything_is_sent() {
    let (mut ui, commands) = at_password(true);
    for (typed, said, field) in [
        ("", words(Key::PasswordMissing), Key::PasswordOld),
        ("geheim", too_short(), Key::PasswordNew),
        ("neun Pferde", too_short(), Key::PasswordNew),
    ] {
        if !typed.is_empty() {
            type_text(&mut ui, typed);
        }
        ui.take_announcements();
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(
            ui.take_announcements(),
            std::slice::from_ref(&said),
            "{typed:?}"
        );
        assert_eq!(focused(&mut ui), words(field), "{typed:?}");
        assert!(is_whole_in_view(&mut ui, &words(field), &said), "{typed:?}");
        assert!(asked(&commands).is_empty());
    }
    type_text(&mut ui, " im Regen");
    put(&mut ui, PasswordMessage::Code(insert(" - ")));
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    // Once.
    press(&mut ui, KeyName::Enter, false);
    // The operator may have turned the codes off, and the app does not know.
    let wanted = change("geheim", NEW, None);
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    answer(&mut ui, wanted, Err(Unmanaged::CodeNeeded));
    let said = words(Key::ErrorCodeNeeded);
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
    assert!(is_whole_in_view(&mut ui, &words(Key::Code), &said));
    type_text(&mut ui, "123456");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [change("geheim", NEW, Some("123456"))]);

    let long = "x".repeat(duydas_core::LONGEST_PASSWORD + 1);
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, &long, NEW, "");
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    let wrong = words(Key::PasswordOldWrong);
    assert_eq!(ui.take_announcements(), [wrong]);
    assert!(asked(&commands).is_empty());
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", &long, "");
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(ui.take_announcements(), [words(Key::PasswordTooLong)]);
    assert!(asked(&commands).is_empty());
    assert!(is_in_tree(&mut ui, &hint()));
}

fn hint() -> String {
    let count = i64::try_from(duydas_core::SHORTEST_PASSWORD).expect("a small number");
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    l.tr_args(Key::PasswordHint, &duydas_i18n::args!(count = count))
}

/// Unless what is wrong says the same.
#[test]
fn a_new_account_has_the_hint_beside_what_is_wrong() {
    let long = "x".repeat(duydas_core::LONGEST_PASSWORD + 1);
    let wrongs = [("x", false), (long.as_str(), true)];
    for (password, has_hint) in wrongs {
        let (mut ui, _commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        hear(&mut ui, Event::SignedOut(None));
        push(&mut ui, &words(Key::GoToSignUp));
        assert!(is_in_tree(&mut ui, &hint()));
        for (field, text) in [
            (Field::Address, "https://chat.example"),
            (Field::Name, "ada"),
            (Field::Password, password),
        ] {
            let edit = sign_in::Message::Edit(field, insert(text));
            ui.update(Message::SignIn(edit));
        }
        ui.take_announcements();
        ui.update(Message::SignIn(sign_in::Message::Submit));
        draw(&mut ui);
        let wrong = if has_hint {
            words(Key::PasswordTooLong)
        } else {
            too_short()
        };
        assert_eq!(ui.take_announcements(), [wrong]);
        assert_eq!(is_in_tree(&mut ui, &hint()), has_hint);
    }
}

/// The field and what is said below it, down to the last line.
fn is_whole_in_view(ui: &mut Ui, field: &str, said: &str) -> bool {
    let bottom = |node: &access::Node| node.bounds.y + node.bounds.height.cast_signed();
    let field = in_tree(ui, field);
    let said = in_tree(ui, said);
    let is_below = said.bounds.y >= bottom(&field) && said.bounds.y < bottom(&field) + 20;
    !field.offscreen && is_below && bottom(&said) <= 480
}

#[test]
fn what_the_server_refuses_can_be_corrected() {
    for (why, said, field) in [
        (
            Unmanaged::NotAllowed,
            Key::PasswordOldWrong,
            Key::PasswordOld,
        ),
        (Unmanaged::TooFast, Key::ManageTooFast, Key::PasswordOld),
        (Unmanaged::Failed, Key::ManageFailed, Key::PasswordOld),
        (Unmanaged::CodeWrong, Key::ErrorCodeWrong, Key::Code),
        (Unmanaged::CodesPaused, Key::ErrorCodesPaused, Key::Code),
        (
            Unmanaged::MayBeDone,
            Key::PasswordMayBeChanged,
            Key::PasswordOld,
        ),
    ] {
        for locale in UiLocale::SHIPPED {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, SIZES[1], 1.0);
            hear(&mut ui, me(true));
            push(&mut ui, &l.tr(Key::SettingsTitle));
            ui.take_announcements();
            push(&mut ui, &l.tr(Key::PasswordChangeHeading));
            fill(&mut ui, "geheim", NEW, "111111");
            press(&mut ui, KeyName::Enter, false);
            let sent = change("geheim", NEW, Some("111111"));
            assert_eq!(asked(&commands), std::slice::from_ref(&sent));
            // What is typed now would not be in it.
            fill(&mut ui, "x", "x", "x");
            ui.take_announcements();
            answer(&mut ui, sent.clone(), Err(why));
            assert_eq!(ui.take_announcements(), [l.tr(said)], "{why:?}");
            assert_eq!(focused(&mut ui), l.tr(field), "{why:?}");
            let is_there = is_whole_in_view(&mut ui, &l.tr(field), &l.tr(said));
            assert!(is_there, "{locale:?} {why:?}");
            // The passwords stay, and a code that the server has seen does not.
            put(&mut ui, PasswordMessage::Code(insert("2")));
            press(&mut ui, KeyName::Enter, false);
            let is_code_left = field == Key::PasswordOld && why != Unmanaged::MayBeDone;
            let code = if is_code_left { "1111112" } else { "2" };
            let again = change("geheim", NEW, Some(code));
            assert_eq!(asked(&commands), [again], "{why:?}");
        }
    }
}

/// The app may not know yet that a code is needed.
#[test]
fn the_field_for_the_code_comes_and_goes() {
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", NEW, "");
    press(&mut ui, KeyName::Enter, false);
    let wanted = change("geheim", NEW, None);
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    ui.take_announcements();
    answer(&mut ui, wanted, Err(Unmanaged::CodeNeeded));
    assert_eq!(ui.take_announcements(), [words(Key::ErrorCodeNeeded)]);
    assert_eq!(focused(&mut ui), words(Key::Code));
    // The window is the smallest one, and the button is in it.
    let button = in_tree(&mut ui, &words(Key::PasswordChange));
    assert!(!button.offscreen && button.bounds.height >= 38);
    // It was turned off again elsewhere. What was typed besides stays.
    hear(&mut ui, me(false));
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepOff)]);
    assert!(!is_in_tree(&mut ui, &words(Key::Code)));
    assert!(!is_in_tree(&mut ui, &words(Key::ErrorCodeNeeded)));
    assert_eq!(focused(&mut ui), words(Key::PasswordOld));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [change("geheim", NEW, None)]);

    // It is turned on elsewhere while someone types, who goes on.
    let (mut ui, commands) = at_password(false);
    type_text(&mut ui, "geh");
    hear(&mut ui, me(true));
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepIsOn)]);
    assert!(is_in_tree(&mut ui, &words(Key::Code)));
    type_text(&mut ui, "eim");
    // And off while the server looks at a code: there is no field for another one.
    put(&mut ui, PasswordMessage::New(insert(NEW)));
    put(&mut ui, PasswordMessage::Code(insert("111111")));
    press(&mut ui, KeyName::Enter, false);
    let wanted = change("geheim", NEW, Some("111111"));
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    hear(&mut ui, me(false));
    ui.take_announcements();
    answer(&mut ui, wanted, Err(Unmanaged::CodeWrong));
    assert_eq!(ui.take_announcements(), [words(Key::PasswordNotChanged)]);
    assert_eq!(focused(&mut ui), words(Key::PasswordOld));
}

/// The answer to what was sent before must not send the keys into the field for the code, where a
/// password could be read.
#[test]
fn an_answer_that_comes_late_leaves_a_new_beginning_alone() {
    for why in [
        Unmanaged::CodeWrong,
        Unmanaged::CodeNeeded,
        Unmanaged::NotAllowed,
    ] {
        let (mut ui, commands) = at_password(why == Unmanaged::CodeWrong);
        fill(&mut ui, "geheim", NEW, "111111");
        press(&mut ui, KeyName::Enter, false);
        let wanted = asked(&commands).remove(0);
        push(&mut ui, &words(Key::PageCloseToSettings));
        open_page(&mut ui, Page::Password);
        type_text(&mut ui, "geh");
        ui.take_announcements();
        // Only one is asked for at a time, and nothing is wrong with that.
        press(&mut ui, KeyName::Enter, false);
        assert!(asked(&commands).is_empty() && ui.take_announcements().is_empty());
        answer(&mut ui, wanted, Err(why));
        let told = ui.take_announcements();
        assert_eq!(told[0], words(Key::PasswordNotChanged), "{why:?}");
        type_text(&mut ui, "eim");
        assert_eq!(focused(&mut ui), words(Key::PasswordOld), "{why:?}");
        put(&mut ui, PasswordMessage::New(insert(NEW)));
        put(&mut ui, PasswordMessage::Code(insert("222222")));
        press(&mut ui, KeyName::Enter, false);
        let code = (why != Unmanaged::NotAllowed).then_some("222222");
        assert_eq!(asked(&commands), [change("geheim", NEW, code)], "{why:?}");
    }
}

/// It is of no use any more, and must not come back with the field.
#[test]
fn a_code_goes_with_its_field() {
    let (mut ui, commands) = at_password(true);
    fill(&mut ui, "geheim", NEW, "111111");
    hear(&mut ui, me(false));
    hear(&mut ui, me(true));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [change("geheim", NEW, None)]);
}

/// The server has to say first who they are, and whether they need codes.
#[test]
fn the_page_is_offered_once_the_user_is_known() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let name = words(Key::PasswordChangeHeading);
    push(&mut ui, &words(Key::SettingsTitle));
    assert!(!is_in_tree(&mut ui, &name));
    hear(&mut ui, me(false));
    assert!(is_in_tree(&mut ui, &name));
}

/// That page has fields and a button to close it too.
#[test]
fn the_answer_does_not_move_the_keys_on_another_page() {
    for result in [Ok(Managed::Done), Err(Unmanaged::NotAllowed)] {
        let (mut ui, commands) = at_password(false);
        fill(&mut ui, "geheim", NEW, "");
        press(&mut ui, KeyName::Enter, false);
        let wanted = asked(&commands).remove(0);
        open_page(&mut ui, Page::SecondStep);
        press(&mut ui, KeyName::Tab, false);
        let before = focused(&mut ui);
        assert!(before != words(Key::Password) && before != words(Key::PageCloseToSettings));
        answer(&mut ui, wanted, result);
        assert_eq!(focused(&mut ui), before);
    }
}

/// The page about it changes under the user, who is told so and keeps the keys on it.
#[test]
fn that_a_code_is_needed_is_told_on_the_page_about_codes() {
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", NEW, "");
    press(&mut ui, KeyName::Enter, false);
    let wanted = asked(&commands).remove(0);
    open_page(&mut ui, Page::SecondStep);
    ui.take_announcements();
    answer(&mut ui, wanted, Err(Unmanaged::CodeNeeded));
    let told = [words(Key::PasswordNotChanged), words(Key::SecondStepIsOn)];
    assert_eq!(ui.take_announcements(), told);
    assert!(is_in_tree(&mut ui, &words(Key::SecondStepTurnOff)));
    hear(&mut ui, me(true));
    assert!(ui.take_announcements().is_empty());
}

/// It tells that two-step sign-in is on, and nothing else about it.
#[test]
fn that_a_code_is_needed_does_not_hide_that_recovery_codes_were_lost() {
    let (mut ui, commands) = at_password(false);
    let confirm = Manage::ConfirmAuthenticator(secret("123456"));
    answer(&mut ui, confirm, Err(Unmanaged::MayBeDone));
    fill(&mut ui, "geheim", NEW, "");
    press(&mut ui, KeyName::Enter, false);
    let wanted = asked(&commands).remove(0);
    answer(&mut ui, wanted, Err(Unmanaged::CodeNeeded));
    hear(&mut ui, me(true));
    open_page(&mut ui, Page::SecondStep);
    assert!(is_in_tree(&mut ui, &words(Key::SecondStepMayBeOn)));
}

#[test]
fn only_the_new_password_can_be_shown_and_nothing_stays() {
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", NEW, "");
    for key in [Key::PasswordOld, Key::PasswordNew] {
        let field = in_tree(&mut ui, &words(key));
        assert!(field.protected && field.role == Role::TextInput);
    }
    push(&mut ui, &words(Key::PasswordShow));
    assert!(in_tree(&mut ui, &words(Key::PasswordOld)).protected);
    assert!(!in_tree(&mut ui, &words(Key::PasswordNew)).protected);
    push(&mut ui, &words(Key::PasswordHide));
    assert!(in_tree(&mut ui, &words(Key::PasswordNew)).protected);
    push(&mut ui, &words(Key::PasswordShow));

    // Whoever comes to the page next finds neither.
    push(&mut ui, &words(Key::PageCloseToSettings));
    open_page(&mut ui, Page::Password);
    assert!(in_tree(&mut ui, &words(Key::PasswordNew)).protected);
    press(&mut ui, KeyName::Enter, false);
    assert!(asked(&commands).is_empty());
    let empty = Manage::ChangePassword {
        old: secret(""),
        new: secret(""),
        code: None,
    };
    let full = change("geheim", NEW, Some("abcd"));
    let told = format!("{full:?}");
    assert!(
        ["geheim", NEW, "abcd"]
            .iter()
            .all(|part| !told.contains(part))
    );
    assert_eq!(full.without_secrets(), empty);
}

/// That is what the other devices show then.
#[test]
fn whose_session_is_over_only_types_the_password() {
    let (mut ui, commands) = at_password(false);
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    assert_eq!(ui.take_announcements(), [words(Key::ErrorSessionOver)]);
    assert_eq!(focused(&mut ui), words(Key::Password));
    type_text(&mut ui, NEW);
    press(&mut ui, KeyName::Enter, false);
    let sent = commands.try_iter().last();
    let Some(Command::SignIn(wanted)) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(wanted.address.to_string(), "https://chat.example.org");
    assert_eq!(wanted.name, "ada");
    assert!(wanted.password == secret(NEW));

    // It may be the new one already.
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", NEW, "");
    press(&mut ui, KeyName::Enter, false);
    let wanted = asked(&commands).remove(0);
    answer(&mut ui, wanted, Err(Unmanaged::MayBeDone));
    push(&mut ui, &words(Key::PageCloseToSettings));
    ui.take_announcements();
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    let told = ui.take_announcements();
    assert_eq!(told, [words(Key::ErrorSessionOverPassword)]);
    assert!(is_in_view(&mut ui, &told[0]));
    // Someone else has nothing to do with that.
    let name = sign_in::Message::Edit(sign_in::Field::Name, insert("x"));
    ui.update(Message::SignIn(name));
    assert!(!is_in_tree(&mut ui, &told[0]));

    // Unless the server said something clear since: then the session was still there.
    let (mut ui, commands) = at_password(false);
    fill(&mut ui, "geheim", NEW, "");
    for why in [Unmanaged::MayBeDone, Unmanaged::NotAllowed] {
        press(&mut ui, KeyName::Enter, false);
        let wanted = asked(&commands).remove(0);
        answer(&mut ui, wanted, Err(why));
    }
    ui.take_announcements();
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    assert_eq!(ui.take_announcements(), [words(Key::ErrorSessionOver)]);
    // It is not said that the server ended it.
    let (mut ui, _commands) = at_password(false);
    hear(&mut ui, Event::SignedOut(Some(Problem::NotForgotten)));
    assert!(!is_in_tree(&mut ui, "ada"));
    assert_eq!(focused(&mut ui), words(Key::ServerAddress));

    // Whoever signs out themselves leaves nothing behind.
    let (mut ui, commands) = at_password(false);
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(focused(&mut ui), words(Key::ServerAddress));
    type_text(&mut ui, "x");
    press(&mut ui, KeyName::Enter, false);
    assert!(!matches!(
        commands.try_iter().last(),
        Some(Command::SignIn(_))
    ));
    // Also if the server is faster than they are.
    let (mut ui, _commands) = at_password(false);
    let unsent = pending(3, "x", State::Waiting);
    hear(&mut ui, Event::Pending(vec![unsent]));
    ui.update(Message::SignOut);
    hear(&mut ui, Event::SignedOut(Some(Problem::SessionOver)));
    assert_eq!(
        ui.take_announcements().pop(),
        Some(words(Key::ErrorSessionOver))
    );
    assert_eq!(written(&mut ui, Key::ServerAddress), "");
    assert_eq!(written(&mut ui, Key::UserName), "");
}

fn written(ui: &mut Ui, field: Key) -> String {
    let text = in_tree(ui, &words(field)).text.expect("a field");
    text.layout.text().to_owned()
}

/// A recovery code is as good as a password. The memory of what was typed before, which can bring
/// it back, is there for other texts only.
#[test]
fn a_code_can_be_read_but_is_kept_like_a_password() {
    let (mut password, _commands) = at_password(true);
    let (mut step, _commands) = at_password(true);
    open_page(&mut step, Page::SecondStep);
    let (mut sign_in, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut sign_in, Event::SignedOut(Some(Problem::CodeNeeded)));
    for (ui, edit) in [
        (
            &mut password,
            (|ui, action| put(ui, PasswordMessage::Code(action))) as fn(&mut Ui, Action),
        ),
        (&mut step, |ui, action| {
            let edit = Do::Step(StepMessage::Code(action));
            say_to(ui, conversation::Message::Manage(edit));
        }),
        (&mut sign_in, |ui, action| {
            let edit = sign_in::Message::Edit(sign_in::Field::Code, action);
            ui.update(Message::SignIn(edit));
        }),
    ] {
        edit(ui, insert("abcd"));
        let field = in_tree(ui, &words(Key::Code));
        assert!(!field.protected);
        edit(ui, Action::Undo);
        assert_eq!(written(ui, Key::Code), "abcd");
    }
}

/// The answer may come when the user is somewhere else.
#[test]
fn the_answer_is_told_on_another_page_too() {
    for (result, said) in [
        (Ok(Managed::Done), Key::PasswordChanged),
        (Err(Unmanaged::MayBeDone), Key::PasswordMayBeChanged),
        (Err(Unmanaged::NotAllowed), Key::PasswordNotChanged),
        (Err(Unmanaged::CodeNeeded), Key::PasswordNotChanged),
    ] {
        let (mut ui, commands) = at_password(false);
        fill(&mut ui, "geheim", NEW, "");
        press(&mut ui, KeyName::Enter, false);
        push(&mut ui, &words(Key::PageCloseToSettings));
        let before = focused(&mut ui);
        ui.take_announcements();
        asked(&commands);
        answer(&mut ui, change("geheim", NEW, None), result);
        assert_eq!(ui.take_announcements(), [words(said)]);
        assert!(is_in_tree(&mut ui, &words(said)));
        assert_eq!(focused(&mut ui), before);
    }
}
