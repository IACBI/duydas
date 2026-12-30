//! What the system tells the user while they are not in the window.

use duydas_toolkit::Notice;

use super::replies::is_row_in_view;

use super::*;

fn arrived(channel_id: u64, sequence: u64, is_answer: bool) -> Event {
    Event::Arrived {
        channel_id,
        message: written(sequence),
        is_answer,
    }
}

fn deleted(channel_id: u64, sequence: u64) -> Event {
    Event::Deleted {
        channel_id,
        sequence,
    }
}

/// The user goes to another window, or comes back.
fn focus(ui: &mut Ui, is_focused: bool) {
    ui.event(WindowEvent::Focused(is_focused));
    draw(ui);
}

/// The user is in another window.
fn away() -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    focus(&mut ui, true);
    focus(&mut ui, false);
    assert_eq!(ui.take_notice(), None);
    commands.try_iter().count();
    (ui, commands)
}

/// The notice there is now, if it changed, with the lines in it.
fn told(ui: &mut Ui) -> Option<Option<(String, String, u32)>> {
    let notice = ui.take_notice()?;
    Some(notice.map(|it| (it.title, it.text, it.count)))
}

fn is(title: &str, text: &str, count: u32) -> Option<Option<(String, String, u32)>> {
    Some(Some((title.to_owned(), text.to_owned(), count)))
}

fn sounds(ui: &mut Ui) -> bool {
    let notice = ui.take_notice().flatten().expect("a notice");
    !notice.is_quiet
}

#[test]
fn whoever_is_away_is_told_what_came() {
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    assert_eq!(told(&mut ui), is("ğ2 (#genel)", "text 8", 1));
    // The newest one, and how many there are.
    hear(&mut ui, arrived(9, 1, false));
    let both = "text 1\n2 new messages";
    assert_eq!(told(&mut ui), is("ğ1 (#oyun)", both, 2));
    // One answers the user, which others do not push out, only another answer.
    hear(&mut ui, arrived(3, 9, true));
    let answer = "text 9\n3 new messages";
    let title = "ğ0 replied to you (#genel)";
    assert_eq!(told(&mut ui), is(title, answer, 3));
    hear(&mut ui, arrived(3, 10, false));
    let answer = "text 9\n4 new messages";
    assert_eq!(told(&mut ui), is(title, answer, 4));
    hear(&mut ui, arrived(9, 2, true));
    let answer = "text 2\n5 new messages";
    assert_eq!(told(&mut ui), is("ğ2 replied to you (#oyun)", answer, 5));

    // It goes when they come back, and what comes then is on the screen.
    focus(&mut ui, true);
    assert_eq!(told(&mut ui), Some(None));
    hear(&mut ui, arrived(3, 11, true));
    assert_eq!(told(&mut ui), None);
    focus(&mut ui, false);
    assert_eq!(told(&mut ui), None);
    focus(&mut ui, true);
    assert_eq!(told(&mut ui), None, "there was none");
    // All of it was seen.
    focus(&mut ui, false);
    hear(&mut ui, arrived(3, 12, false));
    assert_eq!(told(&mut ui), is("ğ0 (#genel)", "text 12", 1));
}

/// Nobody has looked at a window that never had the keyboard.
#[test]
fn an_app_that_starts_in_the_background_tells_too() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, arrived(3, 8, false));
    assert_eq!(told(&mut ui), is("ğ2 (#genel)", "text 8", 1));
}

#[test]
fn only_the_first_of_many_makes_a_sound() {
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    assert!(sounds(&mut ui));
    hear(&mut ui, arrived(3, 9, true));
    assert!(!sounds(&mut ui));
    // Also if the user was here in between.
    focus(&mut ui, true);
    focus(&mut ui, false);
    ui.take_notice();
    hear(&mut ui, arrived(3, 10, false));
    assert!(!sounds(&mut ui));

    // Several can come before the system hears of the first.
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    hear(&mut ui, arrived(3, 9, false));
    hear(&mut ui, deleted(3, 9));
    assert!(sounds(&mut ui));
    hear(&mut ui, arrived(3, 10, false));
    hear(&mut ui, arrived(3, 11, false));
    assert!(!sounds(&mut ui));

    let mut notices = super::super::super::notices::Notices::default();
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    assert!(!notices.is_quiet(start));
    assert!(notices.is_quiet(after(9)));
    // The quiet ones do not put it off.
    assert!(!notices.is_quiet(after(10)));
    assert!(notices.is_quiet(after(19)));
}

#[test]
fn what_nobody_can_read_any_more_is_not_told() {
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    ui.take_notice();
    // Still away.
    focus(&mut ui, false);
    assert_eq!(told(&mut ui), None);
    // The number is that of another message there.
    hear(&mut ui, deleted(9, 8));
    assert_eq!(told(&mut ui), None);
    hear(&mut ui, deleted(3, 8));
    assert_eq!(told(&mut ui), Some(None));

    hear(&mut ui, arrived(3, 9, true));
    hear(&mut ui, arrived(3, 10, false));
    ui.take_notice();
    hear(&mut ui, deleted(3, 9));
    let notice = ui.take_notice().flatten().expect("the other one is new");
    let expected = Notice {
        title: "ğ1 (#genel)".to_owned(),
        text: "text 10".to_owned(),
        count: 1,
        is_quiet: true,
        is_only_count: false,
    };
    assert_eq!(notice, expected);

    // Someone took the user out of the channel.
    hear(&mut ui, arrived(9, 1, false));
    ui.take_notice();
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert_eq!(told(&mut ui), is("ğ1 (#genel)", "text 10", 1));
    // One that the notice only counts.
    hear(&mut ui, arrived(3, 11, false));
    ui.take_notice();
    hear(&mut ui, deleted(3, 10));
    assert_eq!(told(&mut ui), is("ğ2 (#genel)", "text 11", 1));
    // They came into a channel, and the list is from before that.
    hear(&mut ui, arrived(4, 1, false));
    ui.take_notice();
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert_eq!(told(&mut ui), None);
    // The logs are others.
    hear(&mut ui, Event::NewLogs);
    assert_eq!(told(&mut ui), Some(None));

    hear(&mut ui, arrived(3, 11, false));
    ui.take_notice();
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(told(&mut ui), Some(None));
    // It was on its way.
    hear(&mut ui, arrived(3, 12, false));
    assert_eq!(told(&mut ui), None);
}

#[test]
fn a_notice_leads_to_its_channel() {
    let (mut ui, commands) = away();
    let shown = |commands: &Receiver<Command>| match commands.try_iter().last() {
        Some(Command::Show(channel_id)) => channel_id,
        _ => None,
    };
    let choose = |ui: &mut Ui| {
        // The window comes to the front first.
        focus(ui, true);
        ui.event(WindowEvent::NoticeChosen);
        draw(ui);
    };
    hear(&mut ui, arrived(9, 1, false));
    choose(&mut ui);
    assert_eq!(shown(&commands), Some(9));
    assert_eq!(told(&mut ui), Some(None));
    // Only once.
    say_to(&mut ui, conversation::Message::Show(3));
    commands.try_iter().count();
    ui.event(WindowEvent::NoticeChosen);
    assert_eq!(shown(&commands), None);

    // It is gone together with the channel.
    focus(&mut ui, false);
    hear(&mut ui, arrived(9, 2, false));
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    choose(&mut ui);
    assert_eq!(shown(&commands), None);

    // So it is with a message that was deleted, and with a session that ended.
    let both = vec![channel_of(3, "genel"), channel_of(9, "oyun")];
    for ends in [
        &[deleted(9, 4)][..],
        &[Event::SignedOut(None), Event::SignedIn(account())],
    ] {
        hear(&mut ui, Event::Channels(both.clone()));
        say_to(&mut ui, conversation::Message::Show(3));
        focus(&mut ui, false);
        hear(&mut ui, arrived(9, 4, false));
        ends.iter().for_each(|event| hear(&mut ui, event.clone()));
        hear(&mut ui, Event::Channels(both.clone()));
        commands.try_iter().count();
        choose(&mut ui);
        assert_eq!(shown(&commands), None);
    }

    // The one before is still there.
    say_to(&mut ui, conversation::Message::Show(3));
    focus(&mut ui, false);
    hear(&mut ui, arrived(9, 5, false));
    hear(&mut ui, arrived(3, 5, false));
    hear(&mut ui, deleted(3, 5));
    commands.try_iter().count();
    choose(&mut ui);
    assert_eq!(shown(&commands), Some(9));

    // Of a channel that is not in the list yet, there is nothing to show.
    focus(&mut ui, false);
    hear(&mut ui, arrived(4, 1, false));
    commands.try_iter().count();
    choose(&mut ui);
    assert_eq!(shown(&commands), None);

    // From a page, it leads back to the messages, also of the channel from before.
    open_page(&mut ui, Page::Password);
    focus(&mut ui, false);
    hear(&mut ui, arrived(3, 13, false));
    choose(&mut ui);
    assert_eq!(conversation(&ui).page(&ui.app().l10n), None);
}

/// They are shown only once.
#[test]
fn a_notice_does_not_take_recovery_codes_away() {
    let (mut ui, commands) = away();
    hear(
        &mut ui,
        Event::Managed(
            Manage::ConfirmAuthenticator(Secret::default()),
            Ok(Managed::RecoveryCodes(vec![Secret::new("abcd".to_owned())])),
        ),
    );
    assert!(conversation(&ui).has_recovery_codes());
    commands.try_iter().count();
    hear(&mut ui, arrived(9, 1, false));
    ui.event(WindowEvent::NoticeChosen);
    draw(&mut ui);
    assert!(conversation(&ui).has_recovery_codes());
    assert_eq!(commands.try_iter().count(), 0);
}

#[test]
fn the_user_says_what_notices_show() {
    let (mut ui, commands) = away();
    let kept = |commands: &Receiver<Command>| match commands.try_iter().last() {
        Some(Command::Keep(kept)) => Some(kept),
        _ => None,
    };
    let choose = |ui: &mut Ui, shown| {
        ui.update(Message::Notices(shown));
        draw(ui);
    };
    choose(&mut ui, Shown::Count);
    let expected = Kept {
        notices: Shown::Count,
        language: None,
        ..Kept::default()
    };
    assert_eq!(kept(&commands), Some(expected));
    hear(&mut ui, arrived(3, 8, true));
    assert_eq!(told(&mut ui), is("Duydaş", "1 new message", 1));
    hear(&mut ui, arrived(3, 9, false));
    assert_eq!(told(&mut ui), is("Duydaş", "2 new messages", 2));

    // It holds for the notice that is there, as the list can be used without the keyboard.
    choose(&mut ui, Shown::Text);
    let text = "text 8\n2 new messages";
    assert_eq!(told(&mut ui), is("ğ2 replied to you (#genel)", text, 2));
    commands.try_iter().count();
    ui.update(Message::Language(UiLocale::TrTr));
    let expected = Kept {
        notices: Shown::Text,
        language: Some(UiLocale::TrTr),
        ..Kept::default()
    };
    assert_eq!(kept(&commands), Some(expected));
    let text = "text 8\n2 yeni mesaj";
    assert_eq!(told(&mut ui), is("ğ2 size yanıt verdi (#genel)", text, 2));
    choose(&mut ui, Shown::Nothing);
    assert_eq!(told(&mut ui), Some(None));
    choose(&mut ui, Shown::Count);
    assert_eq!(told(&mut ui), None);
    choose(&mut ui, Shown::Nothing);
    hear(&mut ui, arrived(3, 10, true));
    assert_eq!(told(&mut ui), None);

    // In the language that the user reads, which is kept too.
    ui.update(Message::Language(UiLocale::TrTr));
    choose(&mut ui, Shown::Text);
    let expected = Kept {
        notices: Shown::Text,
        language: Some(UiLocale::TrTr),
        ..Kept::default()
    };
    assert_eq!(kept(&commands), Some(expected));
    hear(&mut ui, arrived(3, 11, true));
    let title = "ğ2 size yanıt verdi (#genel)";
    assert_eq!(told(&mut ui), is(title, "text 11", 1));
    let l = Localizer::new(UiLocale::TrTr);
    push(&mut ui, &l.tr(Key::SettingsTitle));
    let list = l.tr(Key::SettingsNotices);
    assert_eq!(
        in_tree(&mut ui, &list).value.as_deref(),
        Some("Adlar ve mesaj metni")
    );
}

#[test]
fn many_messages_are_counted_and_not_all_kept() {
    let (mut ui, commands) = away();
    hear(&mut ui, arrived(9, 1, true));
    for sequence in 1..=250 {
        hear(&mut ui, arrived(3, sequence, false));
    }
    let title = "ğ1 replied to you (#oyun)";
    let text = "text 1\n251 new messages";
    assert_eq!(told(&mut ui), is(title, text, 251));
    for sequence in 150..=250 {
        hear(&mut ui, deleted(3, sequence));
    }
    let text = "text 1\n152 new messages";
    assert_eq!(told(&mut ui), is(title, text, 152));
    // What the others were is forgotten.
    hear(&mut ui, deleted(9, 1));
    assert_eq!(told(&mut ui), is("Duydaş", "151 new messages", 151));
    commands.try_iter().count();
    focus(&mut ui, true);
    ui.event(WindowEvent::NoticeChosen);
    assert_eq!(commands.try_iter().count(), 0);
    // So is how many they were.
    assert_eq!(told(&mut ui), Some(None));
    focus(&mut ui, false);
    hear(&mut ui, arrived(3, 251, false));
    assert_eq!(told(&mut ui).flatten().map(|(.., count)| count), Some(1));
}

/// Some systems would show all of it once more.
#[test]
fn a_notice_says_when_only_its_number_is_another() {
    let (mut ui, _commands) = away();
    let is_only_count = |ui: &mut Ui| ui.take_notice().flatten().map(|it| it.is_only_count);
    for sequence in 8..=10 {
        hear(&mut ui, arrived(3, sequence, false));
    }
    assert_eq!(is_only_count(&mut ui), Some(false));
    hear(&mut ui, deleted(3, 8));
    assert_eq!(is_only_count(&mut ui), Some(true));
    hear(&mut ui, deleted(3, 10));
    assert_eq!(is_only_count(&mut ui), Some(false));
    // The message before it did not get to the system yet.
    hear(&mut ui, arrived(3, 11, false));
    hear(&mut ui, deleted(3, 9));
    assert_eq!(is_only_count(&mut ui), Some(false));
}

#[test]
fn a_sound_that_nobody_heard_is_made_up_for() {
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    hear(&mut ui, deleted(3, 8));
    assert_eq!(told(&mut ui), Some(None));
    hear(&mut ui, arrived(3, 9, false));
    assert!(sounds(&mut ui));
    hear(&mut ui, arrived(3, 10, false));
    assert!(!sounds(&mut ui));
}

/// They were taken in and out again before the list with it came.
#[test]
fn the_notice_goes_with_a_channel_that_was_in_no_list() {
    let (mut ui, _commands) = away();
    hear(&mut ui, arrived(4, 1, false));
    assert!(sounds(&mut ui));
    hear(&mut ui, Event::Left(4));
    assert_eq!(told(&mut ui), Some(None));
}

#[test]
fn a_notice_says_something_short_of_everything() {
    let (mut ui, _commands) = away();
    let tell = |ui: &mut Ui, message| {
        let event = Event::Arrived {
            channel_id: 4,
            message,
            is_answer: true,
        };
        hear(ui, event);
        let notice = ui.take_notice().flatten().expect("a notice");
        focus(ui, true);
        focus(ui, false);
        ui.take_notice();
        (notice.title, notice.text)
    };
    // Of a channel that is so new that nobody knows its name.
    let long = HistoryMessage {
        content: format!("\n a\nb {}", "ğ".repeat(500)),
        author_name: format!("x\n{}", "y".repeat(100)),
        ..written(1)
    };
    let (title, text) = tell(&mut ui, long);
    assert_eq!(title, format!("x {}…", "y".repeat(30)));
    assert_eq!(text, format!("a b {}…", "ğ".repeat(146)));
    // The rest of the title would be read from the right after this.
    let turned = HistoryMessage {
        content: "\u{202e}gpj\u{202c}\u{7}.exe\u{2066}".to_owned(),
        author_name: "\u{202e}ada".to_owned(),
        ..written(1)
    };
    let expected = ("ada".to_owned(), "gpj.exe".to_owned());
    assert_eq!(tell(&mut ui, turned), expected);
    // Windows counts UTF-16 units, and has room for 255 of them with the number of messages.
    let emoji = HistoryMessage {
        content: "😀".repeat(100),
        ..written(1)
    };
    let (_, text) = tell(&mut ui, emoji);
    assert_eq!(text, format!("{}…", "😀".repeat(75)));
    let nameless = HistoryMessage {
        content: String::new(),
        author_name: String::new(),
        author_id: 77,
        files: vec![duydas_proto::v1::File {
            id: 5,
            name: "a.png".to_owned(),
            bytes: 9,
        }],
        ..written(1)
    };
    assert_eq!(
        tell(&mut ui, nameless),
        ("User 77".to_owned(), "a.png".to_owned())
    );
}

/// As with a screen reader, which presses buttons of a window that has no keyboard.
#[test]
fn signing_out_takes_the_notice_back_at_once() {
    let (mut ui, commands) = away();
    hear(&mut ui, arrived(3, 8, false));
    ui.take_notice();
    ui.update(Message::SignOut);
    assert_eq!(told(&mut ui), Some(None));
    let last = commands.try_iter().last();
    assert!(matches!(last, Some(Command::SignOut)));
}

/// The user had scrolled up in the channel that is shown.
#[test]
fn a_notice_leads_to_the_end_of_its_channel() {
    let (mut ui, _commands) = away();
    hear(&mut ui, shown(3, 1..101, false));
    say_to(&mut ui, conversation::Message::GoTo(30));
    assert!(!is_row_in_view(&mut ui, "text 100"));
    hear(&mut ui, arrived(3, 100, false));
    ui.event(WindowEvent::NoticeChosen);
    draw(&mut ui);
    assert!(is_row_in_view(&mut ui, "text 100"));
}
