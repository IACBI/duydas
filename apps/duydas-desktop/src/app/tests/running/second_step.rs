//! The page for codes from an authenticator app.

use super::super::super::manage::StepMessage;
use super::*;

const KEY: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const SHOWN: &str = "ABCD EFGH IJKL MNOP QRST UVWX YZ23 4567";

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn begin(password: &str) -> Manage {
    Manage::NewAuthenticator(secret(password))
}

fn confirm(code: &str) -> Manage {
    Manage::ConfirmAuthenticator(secret(code))
}

fn turn_off(password: &str, code: &str) -> Manage {
    Manage::RemoveAuthenticator {
        password: secret(password),
        code: secret(code),
    }
}

fn key() -> Result<Managed, Unmanaged> {
    Ok(Managed::Authenticator(secret(KEY)))
}

fn codes() -> Result<Managed, Unmanaged> {
    let codes = ["aaaa-1111", "bbbb-2222"].map(secret);
    Ok(Managed::RecoveryCodes(codes.into()))
}

fn me(has_authenticator: bool) -> Event {
    Event::Me(Me {
        user_id: 1,
        name: "ada".to_owned(),
        permissions: 0,
        has_authenticator,
    })
}

/// Someone without any role, with the page open.
fn at_step(is_on: bool) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, me(is_on));
    ui.take_announcements();
    push(&mut ui, &words(Key::SettingsTitle));
    ui.take_announcements();
    push(&mut ui, &words(Key::SecondStepHeading));
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepHeading)]);
    (ui, commands)
}

/// With the key for the app on the page.
fn with_key() -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = at_step(false);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [begin("geheim")]);
    answer(&mut ui, begin("geheim"), key());
    (ui, commands)
}

fn step(ui: &mut Ui, message: StepMessage) {
    say_to(ui, conversation::Message::Manage(Do::Step(message)));
}

#[test]
fn it_is_turned_on_and_off_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            hear(&mut ui, me(false));
            push(&mut ui, &l.tr(Key::SettingsTitle));
            ui.take_announcements();
            push(&mut ui, &l.tr(Key::SecondStepHeading));
            type_text(&mut ui, "geheim");
            push(&mut ui, &l.tr(Key::SecondStepBegin));
            assert_eq!(asked(&commands), [begin("geheim")], "{locale:?} {size:?}");
            ui.take_announcements();
            answer(&mut ui, begin("geheim"), key());
            let said = [l.tr(Key::SecondStepKeyHint)];
            assert_eq!(ui.take_announcements(), said);
            assert!(is_in_tree(&mut ui, SHOWN));
            let picture = in_tree(&mut ui, &l.tr(Key::SecondStepPicture));
            assert!(!picture.offscreen && picture.role == Role::Image);
            let turn_on = in_tree(&mut ui, &l.tr(Key::SecondStepTurnOn));
            // The longer words of the pseudo-locale can be scrolled to.
            let is_shipped = UiLocale::SHIPPED.contains(&locale);
            let copy = in_tree(&mut ui, &l.tr(Key::CopyKey));
            // Not only its upper edge. Where it is can make it a pixel taller.
            let is_whole = turn_on.bounds.height + 1 >= copy.bounds.height;
            let is_there = !turn_on.offscreen && is_whole;
            assert!(is_there || !is_shipped, "{locale:?} {size:?}");
            push(&mut ui, &l.tr(Key::CopyKey));
            assert_eq!(clipboard(&mut ui).as_deref(), Some(KEY));
            type_text(&mut ui, " 123456 ");
            push(&mut ui, &l.tr(Key::SecondStepTurnOn));
            assert_eq!(asked(&commands), [confirm("123456")]);
            ui.take_announcements();
            answer(&mut ui, confirm("123456"), codes());
            let said = [l.tr(Key::SecondStepCodesHint)];
            assert_eq!(ui.take_announcements(), said);
            for code in ["aaaa-1111", "bbbb-2222"] {
                assert!(is_in_tree(&mut ui, code), "{code}");
            }
            push(&mut ui, &l.tr(Key::CopyRecoveryCodes));
            let copied = clipboard(&mut ui);
            assert_eq!(copied.as_deref(), Some("aaaa-1111\nbbbb-2222"));
            push(&mut ui, &l.tr(Key::SecondStepNoted));
            assert!(!is_in_tree(&mut ui, "aaaa-1111"));
            assert!(is_in_tree(&mut ui, &l.tr(Key::SecondStepIsOn)));

            step(&mut ui, StepMessage::Password(insert("geheim")));
            step(&mut ui, StepMessage::Code(insert("aaaa-1111")));
            push(&mut ui, &l.tr(Key::SecondStepTurnOff));
            let off = turn_off("geheim", "aaaa-1111");
            assert_eq!(asked(&commands), std::slice::from_ref(&off));
            ui.take_announcements();
            answer(&mut ui, off, Ok(Managed::Done));
            assert_eq!(ui.take_announcements(), [l.tr(Key::SecondStepOff)]);
            assert!(is_in_tree(&mut ui, &l.tr(Key::SecondStepAbout)));
            assert!(has_button(&mut ui, &l.tr(Key::SecondStepBegin)));
        }
    }
}

fn insert(text: &str) -> Action {
    Action::Insert(text.to_owned())
}

#[test]
fn the_keyboard_is_enough_for_it() {
    let (mut ui, commands) = at_step(false);
    // Nothing is asked without a password, and it is said why.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(ui.take_announcements(), [words(Key::PasswordMissing)]);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    // Once.
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [begin("geheim")]);
    answer(&mut ui, begin("geheim"), key());
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(ui.take_announcements(), [words(Key::CodeMissing)]);
    type_text(&mut ui, "123456");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [confirm("123456")]);
    answer(&mut ui, confirm("123456"), codes());
    // Another Enter does not hide what cannot be shown again.
    assert_eq!(focused(&mut ui), words(Key::CopyRecoveryCodes));
    press(&mut ui, KeyName::Enter, false);
    assert!(is_in_tree(&mut ui, "aaaa-1111"));
    push(&mut ui, &words(Key::SecondStepNoted));
    assert_eq!(focused(&mut ui), words(Key::PageCloseToSettings));

    open_page(&mut ui, Page::SecondStep);
    ui.take_announcements();
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    // The field with what is missing has the keys.
    assert_eq!(ui.take_announcements(), [words(Key::CodeMissing)]);
    type_text(&mut ui, "654321");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [turn_off("geheim", "654321")]);
}

/// They cannot be asked for again.
#[test]
fn the_recovery_codes_stay_until_the_user_has_them() {
    let (mut ui, commands) = with_key();
    type_text(&mut ui, "123456");
    press(&mut ui, KeyName::Enter, false);
    asked(&commands);
    push(&mut ui, &words(Key::PageCloseToSettings));
    ui.take_announcements();
    answer(&mut ui, confirm("123456"), codes());
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepCodesReady)]);
    assert!(is_in_tree(&mut ui, &words(Key::SecondStepCodesReady)));
    assert!(!is_in_tree(&mut ui, "aaaa-1111"));
    for _ in 0..2 {
        open_page(&mut ui, Page::SecondStep);
        assert!(is_in_tree(&mut ui, "aaaa-1111"));
        assert_eq!(focused(&mut ui), words(Key::CopyRecoveryCodes));
        // The server says it again.
        hear(&mut ui, me(true));
        assert!(is_in_tree(&mut ui, "aaaa-1111"));
        push(&mut ui, &words(Key::PageCloseToSettings));
    }
    open_page(&mut ui, Page::SecondStep);
    step(&mut ui, StepMessage::Noted);
    open_page(&mut ui, Page::SecondStep);
    assert!(!is_in_tree(&mut ui, "aaaa-1111"));
    let copy = Do::Copy(Copied::RecoveryCodes);
    say_to(&mut ui, conversation::Message::Manage(copy));
    assert_eq!(clipboard(&mut ui), None);
}

#[test]
fn what_was_typed_and_the_key_go_with_the_page() {
    let (mut ui, commands) = with_key();
    type_text(&mut ui, "1");
    push(&mut ui, &words(Key::Cancel));
    assert!(!is_in_tree(&mut ui, SHOWN));
    assert_eq!(focused(&mut ui), words(Key::Password));
    // The password is gone too.
    press(&mut ui, KeyName::Enter, false);
    assert!(asked(&commands).is_empty());

    let (mut ui, commands) = with_key();
    type_text(&mut ui, "123456");
    push(&mut ui, &words(Key::PageCloseToSettings));
    open_page(&mut ui, Page::SecondStep);
    assert!(!is_in_tree(&mut ui, SHOWN));
    let copy = Do::Copy(Copied::Key);
    say_to(&mut ui, conversation::Message::Manage(copy));
    assert_eq!(clipboard(&mut ui), None);
    // One that comes after the page was left does not wait there.
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    ui.take_announcements();
    answer(&mut ui, begin("geheim"), key());
    assert!(ui.take_announcements().is_empty());
    open_page(&mut ui, Page::SecondStep);
    assert!(!is_in_tree(&mut ui, SHOWN));
    asked(&commands);
}

#[test]
fn what_is_wrong_with_it_is_said_where_it_is_corrected() {
    let gone = Unmanaged::NotAllowed;
    // The answer, the words for it, and what Enter sends after something was typed then.
    let (mut ui, commands) = at_step(false);
    type_text(&mut ui, "geheim");
    for (why, said) in [
        (gone, Key::SecondStepPasswordWrong),
        (Unmanaged::Unreachable, Key::ManageUnreachable),
        (Unmanaged::MayBeDone, Key::ManageMayBeDone),
        (Unmanaged::TooFast, Key::ManageTooFast),
    ] {
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(asked(&commands).len(), 1);
        ui.take_announcements();
        answer(&mut ui, begin("geheim"), Err(why));
        assert_eq!(ui.take_announcements(), [words(said)]);
        assert!(is_in_tree(&mut ui, &words(said)));
    }

    let (mut ui, commands) = with_key();
    for code in ["111111", "222222"] {
        type_text(&mut ui, code);
        press(&mut ui, KeyName::Enter, false);
        // Not both one after the other.
        assert_eq!(asked(&commands), [confirm(code)]);
        ui.take_announcements();
        answer(&mut ui, confirm(code), Err(Unmanaged::CodeWrong));
        assert_eq!(ui.take_announcements(), [words(Key::ErrorCodeWrong)]);
        assert!(is_in_tree(&mut ui, SHOWN));
    }
    // With a connection that failed, the same code is good for another try.
    type_text(&mut ui, "333333");
    for _ in 0..2 {
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(asked(&commands), [confirm("333333")]);
        answer(&mut ui, confirm("333333"), Err(Unmanaged::Unreachable));
    }

    let (mut ui, commands) = at_step(true);
    type_text(&mut ui, "geheim");
    step(&mut ui, StepMessage::Code(insert("111111")));
    step(&mut ui, StepMessage::TurnOff);
    for (why, said, typed, sent) in [
        (
            Unmanaged::CodeWrong,
            Key::ErrorCodeWrong,
            "222222",
            ("geheim", "222222"),
        ),
        (
            Unmanaged::CodesPaused,
            Key::ErrorCodesPaused,
            "333333",
            ("geheim", "333333"),
        ),
        (
            gone,
            Key::SecondStepPasswordWrong,
            "!",
            ("geheim!", "333333"),
        ),
    ] {
        asked(&commands);
        ui.take_announcements();
        answer(&mut ui, turn_off("geheim", "111111"), Err(why));
        assert_eq!(ui.take_announcements(), [words(said)]);
        type_text(&mut ui, typed);
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(asked(&commands), [turn_off(sent.0, sent.1)], "{why:?}");
    }
}

/// Then the key does not hold any more, or the recovery codes are lost.
#[test]
fn a_key_that_may_have_been_used_is_not_shown() {
    for (why, said) in [
        (Unmanaged::NotAllowed, Key::SecondStepKeyGone),
        (Unmanaged::MayBeDone, Key::SecondStepMayBeOn),
    ] {
        let (mut ui, _commands) = with_key();
        type_text(&mut ui, "123456");
        press(&mut ui, KeyName::Enter, false);
        ui.take_announcements();
        answer(&mut ui, confirm("123456"), Err(why));
        assert_eq!(ui.take_announcements(), [words(said)]);
        assert!(!is_in_tree(&mut ui, SHOWN), "{why:?}");
        assert!(is_in_tree(&mut ui, &words(Key::SecondStepAbout)));
        // What the server says then is on the page.
        hear(&mut ui, me(true));
        assert_eq!(ui.take_announcements(), [words(Key::SecondStepIsOn)]);
        assert!(is_in_tree(&mut ui, &words(Key::SecondStepIsOn)));
        let is_lost = why == Unmanaged::MayBeDone;
        assert_eq!(is_in_tree(&mut ui, &words(said)), is_lost);
        // The keys are where they can turn it off, if nobody has typed since.
        let has_keys = focused(&mut ui) == words(Key::Password);
        assert_eq!(has_keys, is_lost);
    }
    let (mut ui, _commands) = with_key();
    answer(&mut ui, confirm("123456"), Err(Unmanaged::MayBeDone));
    type_text(&mut ui, "gehe");
    hear(&mut ui, me(true));
    assert_ne!(focused(&mut ui), words(Key::Password));
}

/// Otherwise they learn it when they need one.
#[test]
fn whoever_did_not_get_the_recovery_codes_is_told_until_there_are_others() {
    let lost = words(Key::SecondStepMayBeOn);
    let (mut ui, commands) = with_key();
    type_text(&mut ui, "123456");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    answer(&mut ui, confirm("123456"), Err(Unmanaged::MayBeDone));
    assert!(is_in_tree(&mut ui, &lost));
    hear(&mut ui, me(true));
    for _ in 0..2 {
        open_page(&mut ui, Page::SecondStep);
        assert!(is_in_tree(&mut ui, &lost));
        push(&mut ui, &words(Key::PageCloseToSettings));
        assert!(!is_in_tree(&mut ui, &lost));
    }
    open_page(&mut ui, Page::SecondStep);
    asked(&commands);
    answer(&mut ui, turn_off("geheim", "1"), Ok(Managed::Done));
    assert_eq!(focused(&mut ui), words(Key::Password));
    answer(&mut ui, confirm("123456"), codes());
    push(&mut ui, &words(Key::SecondStepNoted));
    open_page(&mut ui, Page::SecondStep);
    assert!(is_in_tree(&mut ui, &words(Key::SecondStepIsOn)));
    assert!(!is_in_tree(&mut ui, &lost));

    // Nothing is lost if it may have been turned off.
    let (mut ui, _commands) = at_step(true);
    answer(&mut ui, turn_off("geheim", "1"), Err(Unmanaged::MayBeDone));
    hear(&mut ui, me(true));
    open_page(&mut ui, Page::SecondStep);
    assert!(!is_in_tree(&mut ui, &lost));

    // It was not turned on after all, and later it is from somewhere else.
    let (mut ui, _commands) = with_key();
    answer(&mut ui, confirm("123456"), Err(Unmanaged::MayBeDone));
    hear(&mut ui, me(false));
    hear(&mut ui, me(true));
    assert!(!is_in_tree(&mut ui, &lost));
}

#[test]
fn a_refusal_that_comes_too_late_does_not_disturb() {
    let (mut ui, _commands) = with_key();
    type_text(&mut ui, "111111");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    open_page(&mut ui, Page::SecondStep);
    ui.take_announcements();
    answer(&mut ui, confirm("111111"), Err(Unmanaged::CodeWrong));
    assert!(ui.take_announcements().is_empty());
    assert!(!is_in_tree(&mut ui, &words(Key::ErrorCodeWrong)));
    // The button works again.
    assert!(has_button(&mut ui, &words(Key::SecondStepBegin)));

    // On another page the keys stay where they are.
    let (mut ui, _commands) = at_step(false);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    let before = focused(&mut ui);
    answer(&mut ui, begin("geheim"), Err(Unmanaged::NotAllowed));
    assert_eq!(focused(&mut ui), before);
}

#[test]
fn nobody_can_read_the_password_or_finds_it_later() {
    for is_on in [false, true] {
        let (mut ui, _commands) = at_step(is_on);
        let field = in_tree(&mut ui, &words(Key::Password));
        assert!(field.protected && field.role == Role::TextInput);
        for what in [begin("geheim"), confirm("geheim"), turn_off("geheim", "1")] {
            let empty = match &what {
                Manage::NewAuthenticator(_) => begin(""),
                Manage::ConfirmAuthenticator(_) => confirm(""),
                _ => turn_off("", ""),
            };
            assert_eq!(what.without_secrets(), empty);
        }
    }
    // What was typed is still there after the keys were sent there once, and they stay.
    let (mut ui, _commands) = at_step(false);
    type_text(&mut ui, "geh");
    hear(&mut ui, me(false));
    type_text(&mut ui, "eim");
    assert_eq!(focused(&mut ui), words(Key::Password));
}

#[test]
fn a_change_on_another_device_is_seen() {
    let (mut ui, commands) = at_step(false);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    ui.take_announcements();
    let why = Unmanaged::HasAuthenticator;
    answer(&mut ui, begin("geheim"), Err(why));
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepIsOn)]);
    assert!(has_button(&mut ui, &words(Key::SecondStepTurnOff)));
    hear(&mut ui, me(true));
    assert!(ui.take_announcements().is_empty());
    assert!(has_button(&mut ui, &words(Key::SecondStepTurnOff)));
    asked(&commands);
    // The password that was typed for something else is not sent for this.
    step(&mut ui, StepMessage::TurnOff);
    assert!(asked(&commands).is_empty());
    // Whoever types is left alone if nothing changed.
    type_text(&mut ui, "geheim");
    hear(&mut ui, me(true));
    type_text(&mut ui, "2");
    step(&mut ui, StepMessage::Code(insert("1")));
    step(&mut ui, StepMessage::TurnOff);
    assert_eq!(asked(&commands), [turn_off("geheim2", "1")]);

    // And off again over there.
    let (mut ui, _commands) = at_step(false);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    answer(&mut ui, begin("geheim"), Err(why));
    assert!(names(&mut ui).contains(&words(Key::SecondStepIsOn)));
    hear(&mut ui, me(false));
    assert!(!names(&mut ui).contains(&words(Key::SecondStepIsOn)));
}

/// Then there is nothing any more that the recovery codes are for.
#[test]
fn what_is_turned_off_on_another_device_is_off_here() {
    for is_on_page in [true, false] {
        let (mut ui, _commands) = with_key();
        answer(&mut ui, confirm("123456"), codes());
        if !is_on_page {
            push(&mut ui, &words(Key::PageCloseToSettings));
        }
        hear(&mut ui, me(true));
        ui.take_announcements();
        hear(&mut ui, me(false));
        assert!(!is_in_tree(&mut ui, "aaaa-1111"));
        let ready = words(Key::SecondStepCodesReady);
        assert!(!is_in_tree(&mut ui, &ready));
        if is_on_page {
            assert_eq!(ui.take_announcements(), [words(Key::SecondStepOff)]);
            assert_eq!(focused(&mut ui), words(Key::PageCloseToSettings));
        } else {
            assert!(ui.take_announcements().is_empty());
            open_page(&mut ui, Page::SecondStep);
        }
        assert!(has_button(&mut ui, &words(Key::SecondStepBegin)));
    }

    // Nor does it say where the codes are if they came to another page.
    let (mut ui, _commands) = with_key();
    push(&mut ui, &words(Key::PageCloseToSettings));
    answer(&mut ui, confirm("123456"), codes());
    let ready = words(Key::SecondStepCodesReady);
    assert!(is_in_tree(&mut ui, &ready));
    hear(&mut ui, me(false));
    assert!(!is_in_tree(&mut ui, &ready));

    // The settings say what came of it only while it is so.
    let (mut ui, commands) = at_step(true);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Tab, false);
    type_text(&mut ui, "123456");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    answer(&mut ui, asked(&commands).remove(0), Ok(Managed::Done));
    let off = words(Key::SecondStepOff);
    assert!(is_in_tree(&mut ui, &off));
    hear(&mut ui, me(true));
    assert!(!is_in_tree(&mut ui, &off));

    // Whoever was typing the code does not press a button with it.
    let (mut ui, commands) = at_step(true);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    ui.take_announcements();
    hear(&mut ui, me(false));
    assert_eq!(ui.take_announcements(), [words(Key::SecondStepOff)]);
    press(&mut ui, KeyName::Enter, false);
    assert!(has_button(&mut ui, &words(Key::SecondStepBegin)));
    assert!(asked(&commands).is_empty());
}

#[test]
fn a_key_from_before_the_page_was_left_is_not_shown_in_it() {
    let (mut ui, commands) = at_step(false);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    push(&mut ui, &words(Key::PageCloseToSettings));
    open_page(&mut ui, Page::SecondStep);
    ui.take_announcements();
    // Nothing is wrong while the answer is on its way.
    press(&mut ui, KeyName::Enter, false);
    assert!(ui.take_announcements().is_empty());
    type_text(&mut ui, "anders");
    answer(&mut ui, begin("geheim"), key());
    assert!(!is_in_tree(&mut ui, SHOWN));
    asked(&commands);
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [begin("anders")]);
    answer(&mut ui, begin("anders"), key());
    assert!(is_in_tree(&mut ui, SHOWN));
}

#[test]
fn a_code_of_nothing_but_hyphens_is_none() {
    let (mut ui, commands) = with_key();
    type_text(&mut ui, " - -");
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(ui.take_announcements(), [words(Key::CodeMissing)]);
    assert!(asked(&commands).is_empty());
}

#[test]
fn signing_out_asks_before_the_recovery_codes_are_lost() {
    let (mut ui, commands) = with_key();
    let ten: Vec<_> = (0..10).map(|n| secret(&format!("aaaa-{n:04}"))).collect();
    answer(&mut ui, confirm("123456"), Ok(Managed::RecoveryCodes(ten)));
    // What has the keys is in sight also in a small window.
    let copy = in_tree(&mut ui, &words(Key::CopyRecoveryCodes));
    assert!(!copy.offscreen);
    asked(&commands);
    ui.take_announcements();
    ui.update(Message::SignOut);
    assert!(commands.try_recv().is_err());
    assert_eq!(ui.take_announcements(), [words(Key::SignOutCodes)]);
    assert!(is_in_tree(&mut ui, &words(Key::SignOutCodes)));
    // News from the server does not decide it.
    hear(&mut ui, me(true));
    assert!(commands.try_recv().is_err());
    ui.update(Message::Stay);
    assert!(is_in_tree(&mut ui, "aaaa-0009"));
    push(&mut ui, &words(Key::SecondStepNoted));
    ui.update(Message::SignOut);
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));

    // They come while the user is asked about a message, and that is sent then.
    let (mut ui, commands) = with_key();
    let unsent = pending(3, "x", State::Waiting);
    hear(&mut ui, Event::Pending(vec![unsent]));
    ui.update(Message::SignOut);
    ui.take_announcements();
    answer(&mut ui, confirm("123456"), codes());
    assert!(ui.take_announcements().contains(&words(Key::SignOutCodes)));
    asked(&commands);
    hear(&mut ui, Event::Pending(Vec::new()));
    assert!(commands.try_recv().is_err());
    assert!(is_in_tree(&mut ui, &words(Key::SignOutCodes)));
}

#[test]
fn nothing_of_it_is_in_the_debug_output_or_outlasts_the_session() {
    let events = [
        Event::Managed(begin("geheim"), key()),
        Event::Managed(turn_off("geheim", "geheim"), codes()),
        Event::Managed(confirm("geheim"), codes()),
    ];
    let all = format!("{events:?}");
    for secret in ["geheim", KEY, "aaaa"] {
        assert!(!all.contains(secret), "{all}");
    }
    let (mut ui, _commands) = with_key();
    answer(&mut ui, confirm("123456"), codes());
    // They would be lost, so it is asked.
    ui.update(Message::SignOut);
    ui.update(Message::SignOut);
    hear(&mut ui, Event::SignedOut(None));
    hear(&mut ui, Event::SignedIn(account()));
    // An app that does not know the user yet cannot say whether it is on.
    push(&mut ui, &words(Key::SettingsTitle));
    assert!(!has_button(&mut ui, &words(Key::SecondStepHeading)));
    hear(&mut ui, me(true));
    push(&mut ui, &words(Key::SecondStepHeading));
    assert!(!is_in_tree(&mut ui, "aaaa-1111"));
}

#[test]
fn these_buttons_begin_with_what_they_show() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        for called in [Key::CopyKey, Key::CopyRecoveryCodes] {
            let called = l.tr(called);
            assert!(called.starts_with(&l.tr(Key::Copy)), "{called:?}");
        }
    }
}
