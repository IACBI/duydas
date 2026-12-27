//! Files that go with a message, and those of others.

use super::*;
use crate::app::conversation::Message as Say;
use crate::backend::{Private, Unattachable, Unsaved};
use duydas_client::attached::Attached;
use duydas_client::outbox::SendId;
use duydas_core::MOST_FILES;
use duydas_proto::v1::File;
use std::path::PathBuf;

fn may() -> Permissions {
    Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES
}

fn chosen(n: u8, name: &str, bytes: u64) -> Attached {
    Attached {
        upload_id: [n; 16],
        path: PathBuf::from(name),
        name: name.to_owned(),
        bytes,
        changed_ns: 1,
        file_id: 0,
    }
}

fn attached(channel_id: u64, files: &[Attached], not: &[(&str, Unattachable)]) -> Event {
    let not = not
        .iter()
        .map(|(name, why)| (Private((*name).to_owned()), *why));
    Event::Attached {
        channel_id,
        files: files.to_vec(),
        not: not.collect(),
    }
}

/// Someone who may send files, in a channel.
fn at_files() -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, may());
    ui.take_announcements();
    commands.try_iter().count();
    (ui, commands)
}

/// The channel with one message that has these files, by number.
fn with_files(files: &[(u64, &str, u64)], content: &str) -> Event {
    let files = files.iter().map(|&(id, name, bytes)| File {
        id,
        name: name.to_owned(),
        bytes,
    });
    let message = HistoryMessage {
        files: files.collect(),
        content: content.to_owned(),
        ..written(5)
    };
    Event::Shown {
        channel_id: 3,
        messages: vec![message],
        older: None,
    }
}

/// The next message: its text, and the names of its files.
fn sent_with(commands: &Receiver<Command>) -> Option<(u64, String, Vec<String>)> {
    commands.try_iter().find_map(|command| match command {
        Command::Send(draft) => {
            let names = draft.files.into_iter().map(|file| file.name);
            Some((draft.channel_id, draft.content, names.collect()))
        }
        _ => None,
    })
}

fn remove(name: &str) -> String {
    named(Key::FileDetachLabel, name)
}

#[test]
fn chosen_files_go_with_the_next_message_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, commands) = start(locale, size, scale);
            permit(&mut ui, may());
            commands.try_iter().count();
            let attach = l.tr(Key::ComposerAttach);
            let button = middle(&mut ui, &attach);
            click(&mut ui, button);
            assert_eq!(ui.take_choose_files(), Some(attach), "{locale:?} {size:?}");
            let paths = vec![PathBuf::from("a.txt"), PathBuf::from("b")];
            ui.event(WindowEvent::FilesChosen(Some(paths.clone())));
            let asked = commands.try_iter().next();
            assert!(
                matches!(&asked, Some(Command::Attach { channel_id: 3, paths: all }) if all.0 == paths),
                "{asked:?}"
            );
            let files = [chosen(1, "a.txt", 5), chosen(2, "b", 2048)];
            hear(&mut ui, attached(3, &files, &[]));
            for file in &files {
                let name = duydas_i18n::args!(name = file.name.as_str());
                let remove = in_tree(&mut ui, &l.tr_args(Key::FileDetachLabel, &name));
                assert!(!remove.offscreen, "{locale:?} {size:?}");
            }
            // The keys are where the message is written, and it needs no text.
            press(&mut ui, KeyName::Enter, false);
            let expected = (3, String::new(), vec!["a.txt".to_owned(), "b".to_owned()]);
            assert_eq!(sent_with(&commands), Some(expected), "{locale:?} {size:?}");
            // They went with that one.
            press(&mut ui, KeyName::Enter, false);
            assert_eq!(sent_with(&commands), None);
        }
    }
}

#[test]
fn only_who_may_send_files_can_choose_some() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let attach = words(Key::ComposerAttach);
    for (own, is_offered) in [
        (Permissions::SEND_MESSAGES, false),
        (Permissions::ATTACH_FILES, false),
        (may(), true),
    ] {
        permit(&mut ui, own);
        assert_eq!(has_button(&mut ui, &attach), is_offered, "{own:?}");
    }
    let none = Event::Online {
        longest: 100,
        longest_file: 0,
    };
    hear(&mut ui, none);
    assert!(!has_button(&mut ui, &attach), "the server takes none");
    drop(commands);
}

#[test]
fn whoever_chooses_nothing_sends_nothing() {
    let (mut ui, commands) = at_files();
    say_to(&mut ui, Say::Attach);
    assert!(ui.take_choose_files().is_some());
    // It is open already.
    say_to(&mut ui, Say::Attach);
    assert_eq!(ui.take_choose_files(), None);
    ui.event(WindowEvent::FilesChosen(Some(Vec::new())));
    draw(&mut ui);
    // It does not come back by itself.
    assert_eq!(ui.take_choose_files(), None);
    assert!(commands.try_recv().is_err());
    assert!(ui.take_announcements().is_empty());
    // Nobody asked for these.
    ui.event(WindowEvent::FilesChosen(Some(vec![PathBuf::from("a")])));
    assert!(commands.try_recv().is_err());

    say_to(&mut ui, Say::Attach);
    assert!(ui.take_choose_files().is_some());
    ui.event(WindowEvent::FilesChosen(None));
    draw(&mut ui);
    let said = words(Key::AttachNoDialog);
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
    assert!(is_in_tree(&mut ui, &said));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent_with(&commands), None);
}

#[test]
fn what_cannot_go_is_said_once_for_each_reason() {
    let (mut ui, commands) = at_files();
    let mut files: Vec<_> = (0..12).map(|n| chosen(n, &format!("f{n}"), 1)).collect();
    // As long as it may be.
    files[0].bytes = 1 << 20;
    files.push(chosen(20, "film.mkv", (1 << 20) + 1));
    files.push(chosen(21, "film 2.mkv", 1 << 30));
    let not = [
        ("resimler", Unattachable::NotAFile),
        ("belgeler", Unattachable::NotAFile),
        ("gizli.txt", Unattachable::Unreadable),
    ];
    hear(&mut ui, attached(3, &files, &not));
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let too_long = duydas_i18n::args!(name = "film.mkv", size = "1 MB");
    let expected = [
        l.tr_args(
            Key::FilesAttached,
            &duydas_i18n::args!(count = 10, countText = "10"),
        ),
        named(Key::AttachNotAFile, "resimler"),
        named(Key::AttachUnreadable, "gizli.txt"),
        l.tr_args(Key::AttachTooMany, &duydas_i18n::args!(countText = "10")),
        l.tr_args(Key::AttachTooLong, &too_long),
    ];
    assert_eq!(ui.take_announcements(), expected);
    for line in &expected[1..] {
        assert!(is_in_tree(&mut ui, line), "{line}");
    }
    // What is chosen next says how it is now.
    let (id, _) = buttons(&tree(&mut ui), &remove("f0"))[0];
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Focus)));
    draw(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    assert!(!is_in_tree(&mut ui, &expected[1]));
    assert!(!has_button(&mut ui, &remove("f0")));
    // The keys went to where the message is written.
    type_text(&mut ui, "bak");
    press(&mut ui, KeyName::Enter, false);
    let (_, content, names) = sent_with(&commands).expect("sent");
    assert_eq!((&*content, names.len()), ("bak", MOST_FILES - 1));
    // Only what is new counts, and nothing is not said to be added.
    for (n, count) in [(30, 2), (32, 1), (33, 0)] {
        let files: Vec<_> = (n..n + count).map(|n| chosen(n, "a", 1)).collect();
        hear(&mut ui, attached(3, &files, &not[..1]));
        let added = duydas_i18n::args!(count = i64::from(count), countText = count.to_string());
        let added = (count > 0).then(|| l.tr_args(Key::FilesAttached, &added));
        let expected: Vec<_> = added.into_iter().chain([expected[1].clone()]).collect();
        assert_eq!(ui.take_announcements(), expected);
    }
}

#[test]
fn files_stay_with_their_channel() {
    let (mut ui, commands) = at_files();
    say_to(&mut ui, Say::Attach);
    say_to(&mut ui, Say::Show(9));
    commands.try_iter().count();
    ui.event(WindowEvent::FilesChosen(Some(vec![PathBuf::from("a")])));
    let asked = commands.try_iter().next();
    assert!(
        matches!(asked, Some(Command::Attach { channel_id: 3, .. })),
        "{asked:?}"
    );
    hear(&mut ui, attached(3, &[chosen(1, "a", 1)], &[]));
    assert!(!has_button(&mut ui, &remove("a")));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent_with(&commands), None);
    say_to(&mut ui, Say::Show(3));
    assert!(has_button(&mut ui, &remove("a")));
    // Someone who comes back into the channel does not find them.
    let others = Event::Channels(vec![channel_of(9, "oyun")]);
    hear(&mut ui, others);
    let both = Event::Channels(vec![channel_of(3, "genel"), channel_of(9, "oyun")]);
    hear(&mut ui, both);
    say_to(&mut ui, Say::Show(3));
    assert!(!has_button(&mut ui, &remove("a")));
    // Nor are they told of those of a channel that is gone.
    ui.take_announcements();
    hear(&mut ui, attached(7, &[chosen(1, "a", 1)], &[]));
    assert!(ui.take_announcements().is_empty());
    let with_it = Event::Channels(vec![channel_of(3, "genel"), channel_of(7, "yeni")]);
    hear(&mut ui, with_it);
    say_to(&mut ui, Say::Show(7));
    assert!(!has_button(&mut ui, &remove("a")));
}

#[test]
fn files_come_back_with_a_message_that_could_not_be_kept() {
    let (mut ui, commands) = at_files();
    hear(&mut ui, attached(3, &[chosen(2, "sonra", 1)], &[]));
    type_text(&mut ui, "taslak");
    for (content, files, expected) in [
        ("", vec![chosen(1, "önce", 1)], "taslak"),
        ("eski", Vec::new(), "eski\ntaslak"),
    ] {
        let draft = Draft {
            channel_id: 3,
            content: content.to_owned(),
            reply_to: 0,
            logs: 0,
            files,
        };
        hear(&mut ui, Event::NotTaken(draft, Refusal::Other));
        assert_eq!(conversation(&ui).draft().text(), expected);
    }
    press(&mut ui, KeyName::Enter, false);
    let (_, _, names) = sent_with(&commands).expect("sent");
    assert_eq!(names, ["önce", "sonra"]);
}

#[test]
fn a_file_is_saved_and_shown() {
    let (mut ui, commands) = at_files();
    hear(
        &mut ui,
        with_files(&[(7, "kitap.pdf", 3 << 20), (8, "b", 1)], ""),
    );
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let of = |key, name| named(key, name);
    push(&mut ui, &of(Key::FileSaveLabel, "kitap.pdf"));
    let asked = commands.try_iter().next();
    assert!(
        matches!(&asked, Some(Command::Save { file, logs: 0 }) if (file.id, file.bytes) == (7, 3 << 20)),
        "{asked:?}"
    );
    hear(&mut ui, saving(7, 1 << 20));
    let progress = duydas_i18n::args!(done = "1 MB", size = "3 MB");
    let progress = l.tr_args(Key::FileSaving, &progress);
    assert!(has_row_with(&mut ui, &progress));
    // The other one is not touched, and what nobody saves is not shown as saved.
    hear(&mut ui, saving(8, 1));
    assert!(has_button(&mut ui, &of(Key::FileSaveLabel, "b")));
    ui.take_announcements();
    // It takes longer than two clicks.
    std::thread::sleep(Duration::from_millis(510));

    let path = PathBuf::from("/home/ada/kitap.pdf");
    hear(&mut ui, Event::Saved(7, Ok(Private(path.clone()))));
    let said = of(Key::FileSavedName, "kitap.pdf");
    assert_eq!(ui.take_announcements(), [said]);
    let show = of(Key::FileShowLabel, "kitap.pdf");
    // The second click of two that were meant to save it.
    push(&mut ui, &show);
    assert!(commands.try_recv().is_err());
    std::thread::sleep(Duration::from_millis(510));
    push(&mut ui, &show);
    let asked = commands.try_iter().next();
    assert!(
        matches!(&asked, Some(Command::ShowInFolder(shown)) if shown.0 == path),
        "{asked:?}"
    );
    // It is not saved twice, whatever comes first.
    say_to(&mut ui, Say::Save(7));
    assert!(commands.try_recv().is_err());
    // After a while in another channel, it is still known.
    say_to(&mut ui, Say::Show(9));
    say_to(&mut ui, Say::Show(3));
    hear(&mut ui, with_files(&[(7, "kitap.pdf", 3 << 20)], ""));
    assert!(has_button(&mut ui, &show));
    // The logs are others, and so is the file with this number.
    hear(&mut ui, Event::NewLogs);
    assert!(has_button(&mut ui, &of(Key::FileSaveLabel, "kitap.pdf")));
}

fn saving(file_id: u64, bytes: u64) -> Event {
    Event::Saving { file_id, bytes }
}

/// Whether a row says this, among other things.
fn has_row_with(ui: &mut Ui, what: &str) -> bool {
    walk(ui, |node| {
        node.role == Role::ListItem && node.name.contains(what)
    })
    .is_some()
}

#[test]
fn saving_can_be_stopped_and_tried_again() {
    let (mut ui, commands) = at_files();
    hear(&mut ui, with_files(&[(7, "a.txt", 10)], "bak"));
    let save = named(Key::FileSaveLabel, "a.txt");
    let stop = named(Key::FileStopLabel, "a.txt");
    push(&mut ui, &save);
    commands.try_iter().count();
    push(&mut ui, &stop);
    assert!(commands.try_recv().is_err(), "that was a double click");
    std::thread::sleep(Duration::from_millis(510));
    push(&mut ui, &stop);
    assert!(matches!(commands.try_recv(), Ok(Command::StopSaving(7))));
    push(&mut ui, &save);
    assert!(commands.try_recv().is_err(), "that was a double click");
    // What comes late changes nothing.
    hear(&mut ui, saving(7, 5));
    hear(&mut ui, Event::Saved(7, Err(Unsaved::Failed)));
    assert!(ui.take_announcements().is_empty());
    for why in [
        Unsaved::Gone,
        Unsaved::Disk,
        Unsaved::Unreachable,
        Unsaved::Failed,
    ] {
        push(&mut ui, &save);
        assert!(
            commands.try_recv().is_err(),
            "{why:?}: the button was another"
        );
        std::thread::sleep(Duration::from_millis(510));
        push(&mut ui, &save);
        assert!(
            matches!(commands.try_recv(), Ok(Command::Save { .. })),
            "{why:?}"
        );
        hear(&mut ui, Event::Saved(7, Err(why)));
        let said = ui.take_announcements().join("");
        let said = said.strip_prefix("a.txt: ").expect("which one").to_owned();
        assert!(has_row_with(&mut ui, &said), "{why:?}: {said}");
    }
}

/// The keys stay on the button, whatever it does next.
#[test]
fn a_file_is_saved_with_the_keyboard() {
    let (mut ui, commands) = at_files();
    hear(&mut ui, with_files(&[(7, "a.txt", 10)], "bak"));
    let save = named(Key::FileSaveLabel, "a.txt");
    let (id, _) = buttons(&tree(&mut ui), &save)[0];
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Focus)));
    draw(&mut ui);
    assert_eq!(focused(&mut ui), save);
    press(&mut ui, KeyName::Enter, false);
    assert!(matches!(commands.try_recv(), Ok(Command::Save { .. })));
    assert_eq!(focused(&mut ui), named(Key::FileStopLabel, "a.txt"));
    hear(
        &mut ui,
        Event::Saved(7, Ok(Private(PathBuf::from("a.txt")))),
    );
    assert_eq!(focused(&mut ui), named(Key::FileShowLabel, "a.txt"));
}

#[test]
fn a_message_that_says_nothing_is_called_by_its_file() {
    let (mut ui, _commands) = at_files();
    hear(&mut ui, with_files(&[(7, "a.txt", 10), (8, "b", 1)], ""));
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let start = duydas_i18n::args!(start = "a.txt");
    push(&mut ui, &l.tr_args(Key::MessageReplyLabel, &start));
    let args = duydas_i18n::args!(author = "ğ2", start = "a.txt");
    let answers = l.tr_args(Key::Replying, &args);
    assert!(is_in_tree(&mut ui, &answers), "{:?}", names(&mut ui));

    // The same for one that the server does not take.
    let refused = with(State::Refused(Refusal::FileGone), 0);
    hear(&mut ui, Event::Pending(vec![refused]));
    assert!(is_in_tree(&mut ui, "a.txt"));
    assert!(is_in_tree(&mut ui, &words(Key::RefusedFileGone)));
}

/// A message without text that waits, with two files of which so many bytes are there.
fn with(state: State, uploaded: u64) -> Pending {
    Pending {
        send_id: SendId::default(),
        files: vec![chosen(1, "a.txt", 1 << 20), chosen(2, "b", 1 << 20)],
        uploaded,
        ..pending(3, "", state)
    }
}

#[test]
fn a_message_says_how_far_its_files_are() {
    let (mut ui, _commands) = at_files();
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    for (bytes, said) in [(0, "0 B"), (512 * 1024, "512 KB")] {
        hear(&mut ui, Event::Pending(vec![with(State::Waiting, bytes)]));
        let args = duydas_i18n::args!(done = said, size = "2 MB");
        let said = l.tr_args(Key::FilesUploading, &args);
        assert!(has_row_with(&mut ui, &said), "{said}");
        assert!(has_row_with(&mut ui, "a.txt"));
    }
    let mut whole = with(State::Waiting, 2 << 20);
    whole.files.iter_mut().for_each(|file| file.file_id = 5);
    hear(&mut ui, Event::Pending(vec![whole]));
    assert!(has_row_with(&mut ui, &words(Key::MessageWaiting)));
    hear(&mut ui, Event::Pending(vec![with(State::Written(9), 0)]));
    assert!(!has_row_with(&mut ui, &words(Key::MessageWaiting)));
}

#[test]
fn many_files_with_long_names_leave_room_for_the_rest() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let l = Localizer::new(locale);
            let (mut ui, _commands) = start(locale, size, scale);
            permit(&mut ui, may());
            hear(&mut ui, with_files(&[], "selam"));
            let name = |n: usize| format!("{n} {}.pdf", "ab ".repeat(80));
            let files = (0..MOST_FILES).map(|n| chosen(n as u8, &name(n), 5));
            let files: Vec<_> = files.collect();
            let not = [("bir klasor", Unattachable::NotAFile)];
            hear(&mut ui, attached(3, &files, &not));
            let what = format!("{locale:?} {size:?}");
            for button in [Key::ComposerSend, Key::ComposerAttach] {
                let node = in_tree(&mut ui, &l.tr(button));
                let bounds = node.bounds;
                assert!(!node.offscreen && bounds.height > 10, "{what}: {bounds:?}");
                assert!(
                    bounds.y + bounds.height as i32 <= size.1 as i32,
                    "{what}: {bounds:?}"
                );
            }
            let row = walk(&mut ui, |node| {
                node.role == Role::ListItem && node.name.contains("selam")
            });
            assert!(row.is_some_and(|row| !row.offscreen), "{what}");
            // Each of them can be reached, with the keyboard too.
            for n in 0..MOST_FILES {
                let name = name(n);
                let label = duydas_i18n::args!(name = name.as_str());
                let label = l.tr_args(Key::FileDetachLabel, &label);
                let node = in_tree(&mut ui, &label);
                assert!(node.bounds.width > 10, "{what}: {:?}", node.bounds);
                let (id, _) = buttons(&tree(&mut ui), &label)[0];
                ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Focus)));
                draw(&mut ui);
                let node = in_tree(&mut ui, &label);
                assert!(!node.offscreen, "{what}: {n}");
            }
        }
    }
}

#[test]
fn a_message_waits_for_its_files() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, commands) = at_files();
    let choose = |ui: &mut Ui| {
        push(ui, &l.tr(Key::ComposerAttach));
        assert!(ui.take_choose_files().is_some());
        ui.event(WindowEvent::FilesChosen(Some(vec![PathBuf::from("a")])));
        draw(ui);
    };
    choose(&mut ui);
    choose(&mut ui);
    type_text(&mut ui, "burada");
    let adding = l.tr(Key::FilesAttaching);
    for n in 1..=2 {
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(sent_with(&commands), None);
        assert_eq!(ui.take_announcements(), std::slice::from_ref(&adding));
        assert!(walk(&mut ui, |node| node.name == adding).is_some());
        hear(&mut ui, attached(3, &[chosen(n, "a", 5)], &[]));
        ui.take_announcements();
    }
    assert!(walk(&mut ui, |node| node.name == adding).is_none());
    press(&mut ui, KeyName::Enter, false);
    let names = vec!["a".to_owned(), "a".to_owned()];
    assert_eq!(sent_with(&commands), Some((3, "burada".to_owned(), names)));
}

#[test]
fn files_that_came_back_can_be_too_many() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, commands) = at_files();
    let some = |from: u8, count: u8| -> Vec<_> {
        (from..from + count).map(|n| chosen(n, "a", 5)).collect()
    };
    hear(&mut ui, attached(3, &some(0, 5), &[]));
    let draft = Draft {
        channel_id: 3,
        content: String::new(),
        reply_to: 0,
        logs: 0,
        files: some(5, 6),
    };
    hear(&mut ui, Event::NotTaken(draft, Refusal::Other));
    hear(&mut ui, attached(3, &some(20, 1), &[]));
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent_with(&commands), None);
    let most = l.format_integer(MOST_FILES as i64);
    let args = duydas_i18n::args!(countText = most.as_str());
    assert_eq!(
        ui.take_announcements(),
        [l.tr_args(Key::AttachTooMany, &args)]
    );
    let remove = named(Key::FileDetachLabel, "a");
    let all = buttons(&tree(&mut ui), &remove);
    assert_eq!(all.len(), 11, "the one more did not go with them");
    let (id, _) = all[0];
    ui.event(WindowEvent::Access(access::Event::Action(id, Asked::Press)));
    draw(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    let sent = sent_with(&commands).expect("sent");
    assert_eq!(sent.2.len(), MOST_FILES);
}

/// Where nothing keeps the user from it, they can do something else while the dialog is open.
#[test]
fn files_for_another_channel_are_not_said_here() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, _commands) = at_files();
    let not = [("k", Unattachable::NotAFile)];
    hear(&mut ui, attached(9, &[chosen(1, "a", 5)], &not));
    assert_eq!(ui.take_announcements(), Vec::<String>::new());
    let remove = named(Key::FileDetachLabel, "a");
    assert!(walk(&mut ui, |node| node.name == remove).is_none());
    let args = duydas_i18n::args!(name = "k");
    let said = l.tr_args(Key::AttachNotAFile, &args);
    assert!(walk(&mut ui, |node| node.name == said).is_none());
    say_to(&mut ui, Say::Show(9));
    assert!(walk(&mut ui, |node| node.name == remove).is_some());
    assert!(walk(&mut ui, |node| node.name == said).is_some());
}

#[test]
fn files_are_dropped_where_they_can_be_sent() {
    let l = Localizer::new(UiLocale::SHIPPED[0]);
    let (mut ui, commands) = at_files();
    let takes = |ui: &Ui| ui.app().takes_files().is_some();
    let drop = |ui: &mut Ui| {
        ui.event(WindowEvent::FilesDropped(vec![PathBuf::from("a")]));
        draw(ui);
        commands.try_iter().next()
    };
    assert!(takes(&ui));
    let field = focused(&mut ui);
    let attach = buttons(&tree(&mut ui), &l.tr(Key::ComposerAttach));
    let focus = access::Event::Action(attach[0].0, Asked::Focus);
    ui.event(WindowEvent::Access(focus));
    draw(&mut ui);
    assert_ne!(focused(&mut ui), field);
    let asked = drop(&mut ui);
    assert!(
        matches!(&asked, Some(Command::Attach { channel_id: 3, paths }) if paths.0 == [PathBuf::from("a")]),
        "{asked:?}"
    );
    assert_eq!(focused(&mut ui), field);
    // Over a page, nobody would see where they go.
    open_page(&mut ui, Page::People);
    commands.try_iter().count();
    assert!(!takes(&ui));
    assert!(drop(&mut ui).is_none());
    say_to(&mut ui, Say::Close);
    assert!(takes(&ui));
    // They may have been on their way when the right was lost.
    permit(&mut ui, Permissions::SEND_MESSAGES);
    commands.try_iter().count();
    assert!(!takes(&ui));
    assert!(drop(&mut ui).is_none());
}
