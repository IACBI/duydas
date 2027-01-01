//! The app without a window, on a font of boxes.

use std::ops::Range;
use std::sync::mpsc::{Receiver, channel};

use duydas_client::secret::Secret;
use duydas_proto::requests::{Channel, HistoryMessage};
use duydas_render::Scene;
use duydas_sys::access::{self, Node, NodeId, Role};
use duydas_sys::window::{
    Cursor, Event as WindowEvent, ImeEvent, Key as KeyName, KeyEvent, Modifiers, PointerButton,
    TouchPhase,
};
use duydas_text::font::Font;
use duydas_text::testing::boxes;
use duydas_toolkit::{App as _, Fonts, UserInterface};

use super::conversation::Row;
use super::sign_in::Field;
use super::*;
use crate::backend::{Draft, Offline, Pending, Refusal, State};
use crate::settings::Brightness;
use duydas_i18n::local_time;
use duydas_toolkit::editor::{Action, Unit};
use duydas_ui::Palette;
use std::time::{Duration, Instant};

mod running;

/// What the settings ask for at the start, and the least the user can resize the window to.
const SIZES: [(u32, u32); 2] = [(1100, 720), (640, 480)];

type Ui = UserInterface<App>;

/// The app as it starts, and what it asks the thread with the session.
fn open(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    let keys = vec![Held::F(8), Held::RightControl, Held::ScrollLock];
    open_with(
        Kept::default(),
        held::Choice::Keys(keys),
        locale,
        size,
        scale,
    )
}

fn open_with(
    kept: Kept,
    keys: held::Choice,
    locale: UiLocale,
    size: (u32, u32),
    scale: f32,
) -> (Ui, Receiver<Command>) {
    let font = Font::from_data(boxes(), 0).expect("the box font parses");
    let fonts = Fonts::new(vec![font], Vec::new());
    let (sender, commands) = channel();
    let connect: Connect = Box::new(|_| {
        // The test may have ended the other side.
        let send: Commands = Box::new(move |command| drop(sender.send(command)));
        Some(send)
    });
    let app = App::new(Localizer::new(locale), kept, keys, connect, None);
    let mut ui = Ui::new(app, fonts, size, scale);
    ui.set_language(locale.tag());
    draw(&mut ui);
    assert!(matches!(commands.try_recv(), Ok(Command::Resume)));
    (ui, commands)
}

/// The app after someone signed in who is in two channels, with a message in the first.
fn start(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    signed_in(open(locale, size, scale))
}

fn signed_in((mut ui, commands): (Ui, Receiver<Command>)) -> (Ui, Receiver<Command>) {
    hear(&mut ui, Event::SignedIn(account()));
    hear(
        &mut ui,
        Event::Channels(vec![channel_of(3, "genel"), channel_of(9, "oyun")]),
    );
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(3)))));
    hear(&mut ui, online());
    hear(&mut ui, shown(3, 7..8, true));
    (ui, commands)
}

fn online() -> Event {
    Event::Online {
        longest: 100,
        longest_file: 1 << 20,
        user_id: 1,
        most_in_call: 0,
    }
}

fn channel_of(id: u64, name: &str) -> Channel {
    Channel {
        id,
        name: name.to_owned(),
    }
}

fn written(sequence: u64) -> HistoryMessage {
    HistoryMessage {
        sequence,
        author_id: sequence % 3,
        created_at_ms: sequence,
        content: format!("text {sequence}"),
        send_id: vec![0; 16],
        author_name: format!("ğ{}", sequence % 3),
        reply_to: 0,
        reactions: Vec::new(),
        files: Vec::new(),
    }
}

fn shown(channel_id: u64, sequences: Range<u64>, has_older: bool) -> Event {
    Event::Shown {
        channel_id,
        older: has_older.then_some(sequences.start),
        messages: sequences.map(written).collect(),
    }
}

fn pending(channel_id: u64, content: &str, state: State) -> Pending {
    Pending {
        send_id: [content.len() as u8; 16],
        channel_id,
        content: content.to_owned(),
        reply_to: 0,
        files: Vec::new(),
        uploaded: 0,
        state,
    }
}

fn account() -> Account {
    Account {
        name: "ada".to_owned(),
        server: "https://chat.example.org".to_owned(),
        is_kept: true,
    }
}

fn hear(ui: &mut Ui, event: Event) {
    ui.update(Message::Backend(event));
    draw(ui);
}

fn draw(ui: &mut Ui) {
    ui.draw(&mut Scene::new());
}

fn move_to(ui: &mut Ui, (x, y): (i32, i32)) {
    ui.event(WindowEvent::PointerMoved { x, y });
}

fn click(ui: &mut Ui, (x, y): (i32, i32)) {
    move_to(ui, (x, y));
    for pressed in [true, false] {
        ui.event(WindowEvent::PointerButton {
            button: PointerButton::Left,
            pressed,
            x,
            y,
        });
    }
    draw(ui);
}

/// The first point, of these, where the pointer has this cursor.
fn find(ui: &mut Ui, cursor: Cursor, points: impl IntoIterator<Item = (i32, i32)>) -> (i32, i32) {
    let found = points.into_iter().find(|&point| {
        move_to(ui, point);
        ui.cursor() == cursor
    });
    found.unwrap_or_else(|| panic!("no {cursor:?}"))
}

fn press(ui: &mut Ui, key: KeyName, shift: bool) {
    for pressed in [true, false] {
        ui.event(WindowEvent::Key(KeyEvent {
            key,
            scancode: 28,
            pressed,
            repeat: false,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
        }));
    }
    draw(ui);
}

fn type_text(ui: &mut Ui, text: &str) {
    for c in text.chars() {
        ui.event(WindowEvent::Char(c));
    }
    draw(ui);
}

fn conversation(ui: &Ui) -> &Conversation {
    match &ui.app().screen {
        Screen::Conversation(conversation) => conversation,
        _ => panic!("no conversation"),
    }
}

fn rows(ui: &Ui) -> Vec<&str> {
    let rows = conversation(ui).rows.iter().filter_map(|row| match row {
        Row::Day { .. } => None,
        Row::Written(written) => Some(written.message.content.as_str()),
        Row::Pending(message) => Some(message.content.as_str()),
    });
    rows.collect()
}

fn say_to(ui: &mut Ui, message: conversation::Message) {
    ui.update(Message::Conversation(message));
    draw(ui);
}

/// What was sent, and where.
fn sent(commands: &Receiver<Command>) -> Vec<(u64, String)> {
    let sent = commands.try_iter().filter_map(|command| match command {
        Command::Send(draft) => Some((draft.channel_id, draft.content)),
        _ => None,
    });
    sent.collect()
}

#[test]
fn messages_are_sent_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let (mut ui, commands) = start(locale, size, scale);
            let (width, height) = (size.0 as i32, size.1 as i32);
            // The composer has the keys from the start.
            type_text(&mut ui, "Merhaba, ｄünya 世界 😀");
            press(&mut ui, KeyName::Enter, false);
            let hello = (3, "Merhaba, ｄünya 世界 😀".to_owned());
            assert_eq!(sent(&commands), [hello], "{locale:?} {size:?}");
            assert_eq!(conversation(&ui).draft().text(), "", "{locale:?} {size:?}");
            // The button is to the right of the composer.
            let x = if scale > 1.0 { 900 } else { 400 };
            let composer = find(&mut ui, Cursor::Text, (0..height).rev().map(|y| (x, y)));
            click(&mut ui, composer);
            type_text(&mut ui, "ikinci");
            let send = find(
                &mut ui,
                Cursor::Pointer,
                (0..width).rev().map(|x| (x, composer.1)),
            );
            click(&mut ui, send);
            assert_eq!(sent(&commands).len(), 1, "{locale:?} {size:?}");
        }
    }
}

#[test]
fn blank_messages_are_not_sent() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "   ");
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&commands).is_empty());
    type_text(&mut ui, "x ");
    press(&mut ui, KeyName::Enter, false);
    // Indented as typed, without the spaces at the end.
    assert_eq!(sent(&commands), [(3, "   x".to_owned())]);
}

#[test]
fn enter_with_shift_starts_a_line_and_enter_while_composing_sends_nothing() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "a");
    press(&mut ui, KeyName::Enter, true);
    ui.event(WindowEvent::Ime(ImeEvent::Start));
    ui.event(WindowEvent::Ime(ImeEvent::Preedit {
        text: "にほん".into(),
        cursor: None,
    }));
    press(&mut ui, KeyName::ImeProcess, false);
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&commands).is_empty());
    ui.event(WindowEvent::Ime(ImeEvent::Commit("日本".into())));
    ui.event(WindowEvent::Ime(ImeEvent::End));
    draw(&mut ui);
    assert_eq!(conversation(&ui).draft().text(), "a\n日本");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(3, "a\n日本".to_owned())]);
}

#[test]
fn a_message_that_cannot_be_sent_stays_where_it_was_typed() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    // The server counts bytes, and these have two each.
    type_text(&mut ui, &"ğ".repeat(51));
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert!(sent(&commands).is_empty());
    let said = say(Key::MessageTooLong).expect("words");
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
    in_tree(&mut ui, &said);
    press(&mut ui, KeyName::Backspace, false);
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(3, "ğ".repeat(50))]);

    // One that could not even be kept comes back, before what was typed since.
    type_text(&mut ui, "sonra");
    hear(&mut ui, not_taken(3, "önce", Refusal::TooLong));
    assert_eq!(conversation(&ui).draft().text(), "önce\nsonra");
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
    // One of another channel is not said to be too long here.
    say_to(&mut ui, conversation::Message::Edit(Action::SelectAll));
    hear(&mut ui, not_taken(9, "orada", Refusal::Other));
    assert!(!is_in_tree(&mut ui, &said));
    let not_sent = say(Key::MessageNotSent).expect("words");
    assert!(!is_in_tree(&mut ui, &not_sent));
    assert_eq!(ui.take_announcements(), [not_sent]);
}

#[test]
fn each_channel_has_its_messages_and_its_draft() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "taslak");
    ui.take_announcements();
    say_to(&mut ui, conversation::Message::Show(9));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(9)))));
    assert_eq!(ui.take_announcements(), ["#oyun"]);
    assert!(rows(&ui).is_empty(), "not those of the other channel");
    // What still comes for the other one is not shown here.
    hear(&mut ui, shown(3, 1..5, false));
    hear(&mut ui, message(3, 8, None));
    hear(&mut ui, shown(9, 1..3, false));
    assert_eq!(rows(&ui), ["text 1", "text 2"]);
    // The composer has the keys again.
    type_text(&mut ui, "burada");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(sent(&commands), [(9, "burada".to_owned())]);
    say_to(&mut ui, conversation::Message::Show(3));
    assert_eq!(conversation(&ui).draft().text(), "taslak");
    // The one that is shown already is not asked for again.
    commands.try_iter().count();
    say_to(&mut ui, conversation::Message::Show(3));
    assert!(commands.try_recv().is_err());
}

/// The middle of what a screen reader finds under this name.
fn middle(ui: &mut Ui, name: &str) -> (i32, i32) {
    let bounds = in_tree(ui, name).bounds;
    let middle = |start: i32, length: u32| start + length.cast_signed() / 2;
    (
        middle(bounds.x, bounds.width),
        middle(bounds.y, bounds.height),
    )
}

/// Whether that is on the screen, below the title and above the composer.
fn is_in_view(ui: &mut Ui, content: &str) -> bool {
    walk(ui, |node| node.name.ends_with(content)).is_some_and(|node| !node.offscreen)
}

#[test]
fn a_channel_that_is_chosen_has_the_keys_and_begins_at_its_end() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let place = middle(&mut ui, "#oyun");
    click(&mut ui, place);
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(9)))));
    type_text(&mut ui, "hemen");
    assert_eq!(conversation(&ui).draft().text(), "hemen");
    // First what is here already, which is nothing, and then the newest page.
    hear(&mut ui, shown(9, 0..0, true));
    let Event::Shown { messages, .. } = shown(9, 51..101, true) else {
        unreachable!()
    };
    hear(
        &mut ui,
        Event::Older {
            channel_id: 9,
            messages,
            older: Some(1),
        },
    );
    assert!(is_in_view(&mut ui, "text 100"));
    assert!(!is_in_view(&mut ui, "text 51"));
    // Back in a channel that was scrolled up, its end is there again.
    say_to(&mut ui, conversation::Message::Show(3));
    hear(&mut ui, shown(3, 1..101, false));
    assert!(is_in_view(&mut ui, "text 100"));
}

fn scroll_up_to(ui: &mut Ui, content: &str) {
    for _ in 0..100 {
        if is_in_view(ui, content) {
            return;
        }
        scroll_up(ui, &Localizer::new(UiLocale::SHIPPED[0]));
    }
    panic!("{content} does not come into view");
}

fn scroll_up(ui: &mut Ui, l: &Localizer) {
    let list = in_tree(ui, &l.tr(Key::MessageHistory)).bounds;
    let (x, y) = (list.x + 20, list.y + 20);
    move_to(ui, (x, y));
    ui.event(WindowEvent::Wheel {
        dx: 0.0,
        dy: 3.0,
        x,
        y,
    });
    draw(ui);
}

#[test]
fn a_channel_that_begins_anew_is_shown_at_its_end() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..101, false));
    scroll_up_to(&mut ui, "text 51");
    // The server had it loaded anew, so the place is not there any more.
    hear(&mut ui, shown(3, 51..201, true));
    assert!(is_in_view(&mut ui, "text 200"));
    assert!(!is_in_view(&mut ui, "text 51"));
}

#[test]
fn the_newest_messages_come_above_one_that_waits() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 0..0, true));
    hear(
        &mut ui,
        Event::Pending(vec![pending(3, "bekler", State::Waiting)]),
    );
    let Event::Shown { messages, .. } = shown(3, 51..101, true) else {
        unreachable!()
    };
    hear(
        &mut ui,
        Event::Older {
            channel_id: 3,
            messages,
            older: Some(1),
        },
    );
    // Its words come last in its row, and so do its state's.
    let waits = say(Key::MessageWaiting).expect("words");
    assert!(is_in_view(&mut ui, &waits));
    assert!(is_in_view(&mut ui, "text 100"));
    assert!(!is_in_view(&mut ui, "text 51"));
}

#[test]
fn older_messages_leave_the_place_alone() {
    const DAY: u64 = 24 * 60 * 60 * 1000;
    let page = |sequences: Range<u64>, day: u64| {
        let of_day = |sequence| HistoryMessage {
            created_at_ms: (10 + day) * DAY + sequence,
            ..written(sequence)
        };
        sequences.map(of_day).collect::<Vec<_>>()
    };
    // Of the same day, of another one, and that there are none: the last two bring a date.
    for older in [page(1..51, 9), page(1..51, 3), Vec::new()] {
        for is_at_the_top in [false, true] {
            let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
            let channel_id = 3;
            hear(
                &mut ui,
                Event::Shown {
                    channel_id,
                    messages: page(51..101, 9),
                    older: Some(1),
                },
            );
            scroll_up_to(&mut ui, "text 51");
            if is_at_the_top {
                for _ in 0..5 {
                    scroll_up(&mut ui, &Localizer::new(UiLocale::SHIPPED[0]));
                }
            }
            assert!(commands.try_iter().any(|c| matches!(c, Command::Older)));
            let place = |ui: &mut Ui| {
                let node = walk(ui, |node| node.name.ends_with("text 52"));
                node.expect("there").bounds
            };
            let before = place(&mut ui);
            let messages = older.clone();
            hear(
                &mut ui,
                Event::Older {
                    channel_id,
                    messages,
                    older: None,
                },
            );
            assert_eq!(place(&mut ui), before, "{} older", older.len());
            assert!(commands.try_iter().all(|c| !matches!(c, Command::Older)));
        }
    }
}

fn not_taken(channel_id: u64, content: &str, why: Refusal) -> Event {
    let content = content.to_owned();
    Event::NotTaken(
        Draft {
            channel_id,
            content,
            reply_to: 0,
            logs: 0,
            files: Vec::new(),
        },
        why,
    )
}

/// The rows from top to bottom: each message by its content alone, and each date.
fn history(ui: &mut Ui, dates: &[String]) -> Vec<String> {
    let mut rows = Vec::new();
    walk(ui, |node| {
        let at = node.name.rfind("text ");
        // The buttons on a message are called after it.
        if node.role == Role::Button {
            return false;
        }
        if at.is_some() || dates.contains(&node.name) {
            rows.push((node.bounds.y, node.name[at.unwrap_or(0)..].to_owned()));
        }
        false
    });
    rows.sort();
    rows.into_iter().map(|(_, row)| row).collect()
}

#[test]
fn a_message_has_its_time_and_each_day_its_date() {
    // Five past an hour in UTC, and so five past or 20, 35 or 50 past it anywhere. What is a
    // minute later is of the same day everywhere, and what is two days later is not.
    const FIRST: u64 = 1_798_200_300_000;
    const MINUTE: u64 = 60_000;
    const TWO_DAYS: u64 = 2 * 24 * 60 * MINUTE;
    let at = |sequence, created_at_ms| HistoryMessage {
        created_at_ms,
        ..written(sequence)
    };
    let has = |ui: &mut Ui, content: &str, time: &str| {
        let row = names(ui).into_iter().find(|name| name.ends_with(content));
        assert!(row.expect("there").contains(time), "{content}: {time}");
    };
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let time = |ms| {
            let time = local_time(ms).expect("a time");
            l.format_time(time.hour, time.minute).expect("in words")
        };
        let days = [FIRST, FIRST + TWO_DAYS, FIRST + 2 * TWO_DAYS].map(|ms| {
            let day = local_time(ms).expect("a time");
            l.format_date(day.year, day.month, day.day)
                .expect("in words")
        });
        // Tall enough for all of them.
        let (mut ui, _commands) = start(locale, (SIZES[1].0, 1200), 1.0);
        let channel_id = 3;
        // No clock shows the time of the second one.
        let messages = vec![
            at(5, FIRST + MINUTE),
            at(6, u64::MAX),
            at(7, FIRST + MINUTE),
            at(8, FIRST + TWO_DAYS),
        ];
        hear(
            &mut ui,
            Event::Shown {
                channel_id,
                messages,
                older: Some(1),
            },
        );
        let live = |ui: &mut Ui, sequence, ms| {
            let message = at(sequence, ms);
            hear(
                ui,
                Event::Message {
                    channel_id,
                    message,
                    pending: None,
                },
            );
        };
        live(&mut ui, 9, FIRST + TWO_DAYS + MINUTE);
        has(&mut ui, "text 5", &time(FIRST + MINUTE));
        has(&mut ui, "text 9", &time(FIRST + TWO_DAYS + MINUTE));
        // Nobody knows yet whether the first one is the first of its day.
        let second = days[1].as_str();
        let mut expected = vec!["text 5", "text 6", "text 7", second, "text 8", "text 9"];
        assert_eq!(history(&mut ui, &days), expected);
        // Another day comes while the channel is on the screen.
        live(&mut ui, 10, FIRST + 2 * TWO_DAYS);
        expected.extend([days[2].as_str(), "text 10"]);
        assert_eq!(history(&mut ui, &days), expected);
        // There is an older one of that day, and nothing before it.
        hear(
            &mut ui,
            Event::Older {
                channel_id,
                messages: vec![at(4, FIRST)],
                older: None,
            },
        );
        // They came above what is on the screen.
        for _ in 0..5 {
            scroll_up(&mut ui, &l);
        }
        expected.splice(..0, [days[0].as_str(), "text 4"]);
        assert_eq!(history(&mut ui, &days), expected);
        // What is deleted goes, and its date too if it was the only one of that day.
        for sequence in [6, 10, 77] {
            hear(
                &mut ui,
                Event::Deleted {
                    channel_id,
                    sequence,
                },
            );
        }
        hear(
            &mut ui,
            Event::Deleted {
                channel_id: 9,
                sequence: 5,
            },
        );
        expected.retain(|row| ![days[2].as_str(), "text 10", "text 6"].contains(row));
        assert_eq!(history(&mut ui, &days), expected);
        // Nobody knows yet when the server will have this one.
        let waits = pending(3, "yolda", State::Waiting);
        hear(&mut ui, Event::Pending(vec![waits]));
        // It stays when another one goes.
        hear(
            &mut ui,
            Event::Deleted {
                channel_id,
                sequence: 9,
            },
        );
        let row = names(&mut ui).into_iter().find(|n| n.contains("yolda"));
        assert!(!row.expect("there").contains(':'));
    }
}

fn message(channel_id: u64, sequence: u64, pending: Option<Vec<Pending>>) -> Event {
    Event::Message {
        channel_id,
        message: written(sequence),
        pending,
    }
}

#[test]
fn what_is_not_there_yet_comes_after_what_is() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let elsewhere = pending(9, "öteki", State::Waiting);
    let first = pending(3, "bir", State::Waiting);
    let second = pending(3, "iki!", State::Waiting);
    hear(
        &mut ui,
        Event::Pending(vec![elsewhere.clone(), first.clone(), second.clone()]),
    );
    assert_eq!(rows(&ui), ["text 7", "bir", "iki!"]);
    hear(&mut ui, message(3, 8, None));
    assert_eq!(rows(&ui), ["text 7", "text 8", "bir", "iki!"]);
    // The first of them came back.
    hear(&mut ui, message(3, 9, Some(vec![elsewhere, second])));
    assert_eq!(rows(&ui), ["text 7", "text 8", "text 9", "iki!"]);
    // Older ones are asked for once.
    commands.try_iter().count();
    say_to(&mut ui, conversation::Message::Older);
    say_to(&mut ui, conversation::Message::Older);
    assert!(matches!(commands.try_recv(), Ok(Command::Older)));
    assert!(commands.try_recv().is_err());
    let older = |sequences: Range<u64>, has_older: bool| Event::Older {
        channel_id: 3,
        older: has_older.then_some(sequences.start),
        messages: sequences.map(written).collect(),
    };
    hear(&mut ui, older(5..7, true));
    assert_eq!(rows(&ui)[..3], ["text 5", "text 6", "text 7"]);
    say_to(&mut ui, conversation::Message::Older);
    assert!(matches!(commands.try_recv(), Ok(Command::Older)));
    hear(&mut ui, older(1..5, false));
    assert_eq!(rows(&ui)[0], "text 1");
    say_to(&mut ui, conversation::Message::Older);
    assert!(commands.try_recv().is_err(), "there are no older ones");
}

/// Very many messages came to the channel that is shown. Whoever reads the last ones sees nothing
/// of it, and the older ones come again.
#[test]
fn messages_that_are_dropped_come_again_when_someone_scrolls_to_them() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, shown(3, 1..101, false));
    hear(
        &mut ui,
        Event::Pending(vec![pending(3, "yolda", State::Waiting)]),
    );
    let last = |ui: &mut Ui| walk(ui, |node| node.name.ends_with("text 100"));
    let seen = last(&mut ui).expect("in view").bounds;
    commands.try_iter().count();
    let dropped = |channel_id, before| Event::Dropped { channel_id, before };
    hear(&mut ui, dropped(9, 90));
    assert_eq!(rows(&ui).len(), 101);
    hear(&mut ui, dropped(3, 51));
    let all = rows(&ui);
    assert_eq!((all.len(), &*all[0], &*all[50]), (51, "text 51", "yolda"));
    assert_eq!(last(&mut ui).expect("in view").bounds, seen);
    scroll_up_to(&mut ui, "text 51");
    assert!(commands.try_iter().any(|c| matches!(c, Command::Older)));
    let older = Event::Older {
        channel_id: 3,
        messages: (1..51).map(written).collect(),
        older: None,
    };
    hear(&mut ui, older);
    assert_eq!(rows(&ui)[..2], ["text 1", "text 2"]);
}

#[test]
fn a_message_that_the_server_refuses_can_be_sent_again_or_deleted() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    for (refusal, why) in [
        (Refusal::TooLong, Key::RefusedTooLong),
        (Refusal::NotAllowed, Key::RefusedNotAllowed),
        (Refusal::Other, Key::RefusedOther),
    ] {
        let refused = pending(3, "hayır", State::Refused(refusal));
        hear(&mut ui, Event::Pending(Vec::new()));
        ui.take_announcements();
        hear(&mut ui, Event::Pending(vec![refused.clone()]));
        hear(&mut ui, Event::Pending(vec![refused.clone()]));
        let said = [format!("{} hayır", say(why).expect("words"))];
        assert_eq!(ui.take_announcements(), said, "once");
        for key in [why, Key::MessageRetry, Key::MessageDiscard] {
            let node = in_tree(&mut ui, &say(key).expect("words"));
            assert!(!node.offscreen, "{key:?}");
        }
        let row = names(&mut ui).into_iter().find(|n| n.contains("ada"));
        let not_sent = say(Key::MessageNotSent).expect("words");
        assert!(row.is_some_and(|row| row.contains("hayır") && row.contains(&not_sent)));
        for (key, is_retry) in [(Key::MessageRetry, true), (Key::MessageDiscard, false)] {
            let button = middle(&mut ui, &say(key).expect("words"));
            click(&mut ui, button);
            let command = commands.try_recv();
            assert!(
                matches!(command, Ok(Command::Retry(id)) if is_retry && id == refused.send_id)
                    || matches!(command, Ok(Command::Discard(id)) if !is_retry && id == refused.send_id)
            );
            // The keys are in the composer again, and not with a button that goes away.
            hear(&mut ui, Event::Pending(Vec::new()));
            type_text(&mut ui, "x");
            assert_eq!(conversation(&ui).draft().text(), "x");
            press(&mut ui, KeyName::Backspace, false);
            hear(&mut ui, Event::Pending(vec![refused.clone()]));
        }
    }
}

/// The next one comes to where the first one was.
#[test]
fn a_double_click_does_not_discard_two_messages() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    let refused = |content| pending(3, content, State::Refused(Refusal::Other));
    let (first, second) = (refused("bir"), refused("dört"));
    assert_ne!(first.send_id, second.send_id);
    // On a very busy computer the two can be too far apart to be one.
    loop {
        hear(&mut ui, Event::Pending(vec![first.clone(), second.clone()]));
        commands.try_iter().count();
        let button = middle(&mut ui, &say(Key::MessageDiscard).expect("words"));
        let begun = Instant::now();
        click(&mut ui, button);
        hear(&mut ui, Event::Pending(vec![second.clone()]));
        click(&mut ui, button);
        if begun.elapsed() < Duration::from_millis(400) {
            break;
        }
    }
    let discarded: Vec<_> = commands.try_iter().collect();
    assert!(
        matches!(&discarded[..], [Command::Discard(id)] if *id == first.send_id),
        "{discarded:?}"
    );
}

/// Nothing else shows it, and signing out would ask about it for ever.
#[test]
fn a_message_for_a_channel_that_is_gone_can_be_deleted() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    let refused = pending(12, "geç kaldı", State::Refused(Refusal::NotAllowed));
    hear(&mut ui, Event::Pending(vec![refused.clone()]));
    let retry = say(Key::MessageRetry).expect("words");
    let discard = say(Key::MessageDiscard).expect("words");
    for channels in [vec![channel_of(3, "genel")], Vec::new()] {
        hear(&mut ui, Event::Channels(channels));
        commands.try_iter().count();
        assert!(!is_in_tree(&mut ui, &retry), "it would be refused again");
        let button = middle(&mut ui, &discard);
        click(&mut ui, button);
        let command = commands.try_recv();
        assert!(matches!(command, Ok(Command::Discard(id)) if id == refused.send_id));
    }
}

#[test]
fn a_message_that_was_refused_elsewhere_says_where_it_was_to_go() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    let why = say(Key::RefusedNotAllowed).expect("words");
    let refused = |channel_id, content| {
        let state = State::Refused(Refusal::NotAllowed);
        pending(channel_id, content, state)
    };
    let (there, here) = (refused(9, "orada"), refused(3, "burada!"));
    ui.take_announcements();
    hear(&mut ui, Event::Pending(vec![there.clone()]));
    assert!(is_in_tree(&mut ui, "#oyun · orada"));
    let said = [format!("{why} #oyun · orada")];
    assert_eq!(ui.take_announcements(), said);
    // One of this channel comes first, and the other has its turn again after it.
    hear(&mut ui, Event::Pending(vec![there.clone(), here]));
    assert!(is_in_tree(&mut ui, "burada!"));
    assert!(!is_in_tree(&mut ui, "#oyun · orada"));
    assert_eq!(ui.take_announcements(), [format!("{why} burada!")]);
    hear(&mut ui, Event::Pending(vec![there.clone()]));
    assert!(is_in_tree(&mut ui, "#oyun · orada"));
    assert!(ui.take_announcements().is_empty(), "it was said already");
    // Sent again and refused again, it is news.
    let button = middle(&mut ui, &say(Key::MessageRetry).expect("words"));
    click(&mut ui, button);
    let command = commands.try_recv();
    assert!(matches!(command, Ok(Command::Retry(id)) if id == there.send_id));
    hear(
        &mut ui,
        Event::Pending(vec![pending(9, "orada", State::Waiting)]),
    );
    hear(&mut ui, Event::Pending(vec![there]));
    assert_eq!(ui.take_announcements(), said);
}

#[test]
fn signing_out_asks_first_if_something_would_be_lost() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let waiting = |count: usize| {
        let waiting = (1..=count).map(|n| pending(9, &"x".repeat(n), State::Waiting));
        // The server has this one already.
        let written = pending(3, "yazıldı", State::Written(8));
        Event::Pending(waiting.chain([written]).collect())
    };
    hear(&mut ui, waiting(2));
    ui.take_announcements();
    ui.update(Message::SignOut);
    assert!(commands.try_recv().is_err());
    let said = ui.take_announcements();
    assert!(said.len() == 1 && said[0].contains('2'), "{said:?}");
    ui.update(Message::Stay);
    assert_eq!(rows(&ui), ["text 7", "yazıldı"]);
    // They want to all the same.
    ui.update(Message::SignOut);
    ui.update(Message::SignOut);
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    assert!(matches!(ui.app().screen, Screen::SigningOut));

    // Or the messages are sent before they decide.
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, waiting(1));
    ui.update(Message::SignOut);
    hear(&mut ui, waiting(1));
    assert!(commands.try_recv().is_err());
    hear(&mut ui, waiting(0));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
}

#[test]
fn the_app_says_whether_the_server_is_there() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    ui.take_announcements();
    let mut said = Vec::new();
    for offline in [
        Offline::Unreachable,
        Offline::NotTrusted,
        Offline::Refused,
        Offline::NotDuydas,
        Offline::AppTooOld,
        Offline::ServerTooOld,
        Offline::Replaced,
    ] {
        // Each new attempt says the same, which is heard once.
        hear(&mut ui, Event::Offline(offline));
        hear(&mut ui, Event::Offline(offline));
        let now = ui.take_announcements();
        assert_eq!(now.len(), 1, "{offline:?}");
        assert!(!in_tree(&mut ui, &now[0]).offscreen);
        said.extend(now);
    }
    hear(&mut ui, online());
    assert_eq!(ui.take_announcements(), Vec::from_iter(say(Key::Online)));
    let count = said.len();
    said.sort();
    said.dedup();
    assert_eq!(said.len(), count, "each has words of its own");
}

#[test]
fn channels_come_and_go() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedIn(account()));
    // Nothing is kept here, and nobody asked the server yet.
    hear(&mut ui, Event::Channels(Vec::new()));
    let none = say(Key::NoChannels).expect("words");
    assert!(!is_in_tree(&mut ui, &none));
    hear(&mut ui, online());
    hear(&mut ui, Event::Channels(Vec::new()));
    assert!(is_in_tree(&mut ui, &none));
    assert!(commands.try_recv().is_err());
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(9)))));
    // Another one before it changes nothing for the user.
    hear(
        &mut ui,
        Event::Channels(vec![channel_of(3, "genel"), channel_of(9, "oyunlar")]),
    );
    assert!(commands.try_recv().is_err());
    assert_eq!(conversation(&ui).title().as_deref(), Some("#oyunlar"));

    // What is being typed must not go to another channel when this one is gone.
    type_text(&mut ui, "sadece oyuna ");
    ui.take_announcements();
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(None))));
    let left = Localizer::new(UiLocale::SHIPPED[0]);
    let left = left.tr_args(Key::ChannelLeft, &args!(channel = "oyunlar"));
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&left));
    type_text(&mut ui, "gizli");
    press(&mut ui, KeyName::Enter, false);
    assert!(commands.try_recv().is_err());
    hear(&mut ui, Event::Channels(vec![channel_of(3, "genel")]));
    assert!(is_in_tree(&mut ui, &left));
    say_to(&mut ui, conversation::Message::Show(3));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(Some(3)))));
    assert!(!is_in_tree(&mut ui, &left));
    assert_eq!(conversation(&ui).draft().text(), "");
    // Taken out and let in again, nothing is wrong any more, but the user chooses.
    hear(&mut ui, Event::Channels(vec![channel_of(9, "oyun")]));
    assert!(matches!(commands.try_recv(), Ok(Command::Show(None))));
    let left = Localizer::new(UiLocale::SHIPPED[0]);
    let left = left.tr_args(Key::ChannelLeft, &args!(channel = "genel"));
    assert!(is_in_tree(&mut ui, &left));
    hear(
        &mut ui,
        Event::Channels(vec![channel_of(3, "genel"), channel_of(9, "oyun")]),
    );
    assert!(!is_in_tree(&mut ui, &left));
    assert!(!is_in_tree(&mut ui, &none));
    assert!(commands.try_recv().is_err());
    // Back in the other one, what was typed for those who were in it then is not there either.
    say_to(&mut ui, conversation::Message::Show(9));
    assert_eq!(conversation(&ui).draft().text(), "");
}

#[test]
fn an_author_without_a_name_has_a_number() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    let mut nameless = written(8);
    nameless.author_name.clear();
    nameless.author_id = 1_234_567;
    hear(
        &mut ui,
        Event::Message {
            channel_id: 3,
            message: nameless,
            pending: None,
        },
    );
    let row = names(&mut ui).into_iter().find(|n| n.contains("text 8"));
    assert!(row.is_some_and(|row| row.contains("User 1234567")));
}

#[test]
fn the_language_changes_at_once_and_keeps_the_draft() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "taslak");
    ui.update(manage::manage(manage::Message::Open(
        manage::Page::Settings,
    )));
    let label = say(Key::SettingsLanguage).expect("words");
    let is_picker = |node: &Node| node.role == Role::ComboBox && node.name == label;
    let place = walk(&mut ui, is_picker).expect("the list").bounds;
    click(&mut ui, (place.x + 5, place.y + 5));
    press(&mut ui, KeyName::ArrowDown, false);
    press(&mut ui, KeyName::Enter, false);
    let app = ui.app();
    assert_eq!(app.l10n.ui_locale(), app.languages[1].0);
    assert_eq!(conversation(&ui).draft().text(), "taslak");
    assert_eq!(ui.take_title(), Some(ui.app().l10n.tr(Key::AppName)));
}

#[test]
fn the_theme_follows_the_system() {
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    assert_eq!(ui.app().theme(), Theme::DARK);
    for (scheme, theme) in [
        (Some(ColorScheme::Light), Theme::LIGHT),
        (None, Theme::DARK),
        (Some(ColorScheme::Light), Theme::LIGHT),
        (Some(ColorScheme::Dark), Theme::DARK),
    ] {
        ui.event(WindowEvent::ColorSchemeChanged(scheme));
        assert_eq!(ui.app().theme(), theme, "{scheme:?}");
    }
}

#[test]
fn whoever_chooses_a_theme_keeps_it_whatever_the_system_says() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    commands.try_iter().count();
    let choose = |ui: &mut Ui, palette, brightness| {
        let appearance = Appearance {
            palette,
            brightness,
            ..Appearance::default()
        };
        ui.update(Message::Appearance(appearance));
        draw(ui);
        let kept = commands.try_iter().last();
        let is_kept = matches!(kept, Some(Command::Keep(it)) if it.appearance == appearance);
        assert!(is_kept, "{palette:?} {brightness:?}");
    };
    let say = |ui: &mut Ui, scheme| {
        ui.event(WindowEvent::ColorSchemeChanged(Some(scheme)));
        ui.app().theme()
    };
    choose(&mut ui, Palette::Sea, Brightness::System);
    for (scheme, is_dark) in [(ColorScheme::Light, false), (ColorScheme::Dark, true)] {
        assert_eq!(say(&mut ui, scheme), Palette::Sea.theme(is_dark));
    }
    for (brightness, is_dark) in [(Brightness::Light, false), (Brightness::Dark, true)] {
        choose(&mut ui, Palette::Forest, brightness);
        for scheme in [ColorScheme::Light, ColorScheme::Dark] {
            assert_eq!(say(&mut ui, scheme), Palette::Forest.theme(is_dark));
        }
    }
    // What the system said last is not forgotten meanwhile.
    say(&mut ui, ColorScheme::Light);
    choose(&mut ui, Palette::Amber, Brightness::System);
    assert_eq!(ui.app().theme(), Theme::LIGHT);
}

#[test]
fn the_app_starts_with_the_theme_that_was_chosen() {
    let appearance = Appearance {
        palette: Palette::Lavender,
        brightness: Brightness::Light,
        moves: false,
    };
    let kept = Kept {
        appearance,
        ..Kept::default()
    };
    let keys = held::Choice::Keys(Vec::new());
    let (mut ui, _commands) = open_with(kept, keys, UiLocale::SHIPPED[0], SIZES[0], 1.0);
    assert_eq!(ui.app().theme(), Palette::Lavender.theme(false));
    // Neither the logo nor the ears ask for a frame.
    assert_eq!(ui.next_frame(), None);
    ui.update(Message::Appearance(Appearance::default()));
    draw(&mut ui);
    assert!(ui.next_frame().is_some());
}

/// Nobody can follow a line across a whole wide window.
#[test]
fn lines_of_messages_do_not_get_longer_with_the_window() {
    let content = "kelime ".repeat(80).trim_end().to_owned();
    let height = |width: u32| {
        let (mut ui, _commands) = start(UiLocale::SHIPPED[0], (width, 900), 1.0);
        let messages = vec![HistoryMessage {
            content: content.clone(),
            ..written(7)
        }];
        let shown = Event::Shown {
            channel_id: 3,
            older: None,
            messages,
        };
        hear(&mut ui, shown);
        let row = walk(&mut ui, |node| node.name.contains("kelime kelime"));
        row.expect("the message").bounds.height
    };
    // More lines in a narrow window, and as many in a very wide one as in a wide one.
    let (narrow, wide, wider) = (height(900), height(1600), height(2800));
    assert!(narrow > wide && wide == wider, "{narrow} {wide} {wider}");
}

/// In a window with room for them, the first screens are around its middle.
#[test]
fn the_first_screens_are_in_the_middle() {
    let (mut ui, _commands) = open(UiLocale::SHIPPED[0], (1280, 1000), 1.0);
    let heading = say(Key::WelcomeHeading).expect("words");
    let top = in_tree(&mut ui, &heading).bounds.y;
    assert!((250..500).contains(&top), "{top}");
    hear(&mut ui, Event::SignedOut(None));
    let form = in_tree(&mut ui, &heading).bounds.y;
    assert!(form > 100 && form < top, "{form}");
}

fn form(ui: &Ui) -> &Form {
    match &ui.app().screen {
        Screen::SignIn(form) => form,
        _ => panic!("not signing in"),
    }
}

/// What the app says is wrong, in English.
fn trouble(ui: &Ui) -> Option<String> {
    form(ui).trouble(&Localizer::new(UiLocale::SHIPPED[0]))
}

fn say(key: Key) -> Option<String> {
    Some(Localizer::new(UiLocale::SHIPPED[0]).tr(key))
}

fn tab(ui: &mut Ui) {
    press(ui, KeyName::Tab, false);
}

/// The screen for signing in, with the address and the name typed into it.
fn signing_in(locale: UiLocale, size: (u32, u32), scale: f32) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = open(locale, size, scale);
    hear(&mut ui, Event::SignedOut(None));
    // The first field has the keys already.
    type_text(&mut ui, "chat.example.org");
    tab(&mut ui);
    type_text(&mut ui, " Ada ");
    tab(&mut ui);
    (ui, commands)
}

#[test]
fn someone_signs_in_with_the_keyboard_in_every_language_and_size() {
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let (mut ui, commands) = signing_in(locale, size, scale);
            type_text(&mut ui, "geheim");
            press(&mut ui, KeyName::Enter, false);
            let Ok(Command::SignIn(wanted)) = commands.try_recv() else {
                panic!("{locale:?} {size:?}: {:?}", trouble(&ui));
            };
            assert_eq!(wanted.address.to_string(), "https://chat.example.org");
            assert_eq!(wanted.name, "ada");
            assert!(wanted.password == Secret::new("geheim".to_owned()));
            assert!(!wanted.is_new && !wanted.interrupt.is_stopped());
            hear(&mut ui, Event::SignedIn(account()));
            assert!(matches!(ui.app().screen, Screen::Conversation(_)));
        }
    }
}

#[test]
fn what_is_wrong_in_the_form_is_said_where_it_is_corrected() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::SignedOut(None));
    let submit = |ui: &mut Ui| {
        ui.take_announcements();
        press(ui, KeyName::Enter, false);
        let trouble = trouble(ui);
        let said = trouble.clone().or(say(Key::SigningIn));
        assert_eq!(ui.take_announcements(), Vec::from_iter(said));
        trouble
    };
    assert_eq!(submit(&mut ui), say(Key::AddressMissing));
    type_text(&mut ui, "chat.example.org/x");
    assert_eq!(submit(&mut ui), say(Key::AddressWrong));
    press(&mut ui, KeyName::Backspace, false);
    press(&mut ui, KeyName::Backspace, false);
    // The field with what is wrong has the keys each time.
    assert_eq!(submit(&mut ui), say(Key::UserNameWrong));
    type_text(&mut ui, "ada");
    assert_eq!(submit(&mut ui), say(Key::PasswordMissing));
    type_text(&mut ui, "kısa");
    ui.update(Message::SignIn(sign_in::Message::New(true)));
    let short = submit(&mut ui).expect("it is too short");
    assert!(short.contains("15"), "{short}");
    assert!(commands.try_recv().is_err(), "nothing was asked");
    type_text(&mut ui, " bir parola değil");
    assert_eq!(submit(&mut ui), None);
    match commands.try_recv() {
        Ok(Command::SignIn(wanted)) => assert!(wanted.is_new),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_wait_for_the_server_can_be_ended() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    let Ok(Command::SignIn(wanted)) = commands.try_recv() else {
        panic!("not sent");
    };
    // Neither what is typed nor another Enter does anything meanwhile.
    type_text(&mut ui, "x");
    ui.update(Message::SignIn(sign_in::Message::Submit));
    assert!(commands.try_recv().is_err());
    // The only button that works is the one that ends it.
    tab(&mut ui);
    tab(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    assert!(wanted.interrupt.is_stopped());
    // It shows that it was pressed, as the answer may take a moment.
    assert!(in_tree(&mut ui, &say(Key::Cancel).expect("words")).disabled);
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);
    // The keys are where they were, and so is what was typed.
    type_text(&mut ui, "2");
    press(&mut ui, KeyName::Enter, false);
    match commands.try_recv() {
        Ok(Command::SignIn(wanted)) => {
            assert!(wanted.password == Secret::new("geheim2".to_owned()));
            assert!(!wanted.interrupt.is_stopped());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_that_nobody_waits_for_signs_nobody_in() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);

    // If it was for a new account, that is there now.
    ui.update(Message::SignIn(sign_in::Message::New(true)));
    type_text(&mut ui, " ve daha uzun");
    ui.update(Message::SignIn(sign_in::Message::Submit));
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), say(Key::ErrorMayHaveAccount));

    // That session took the place of the old one, so there is no old one to try again.
    hear(&mut ui, Event::SignedOut(Some(Problem::StoreClosed)));
    ui.update(Message::SignIn(sign_in::Message::New(false)));
    ui.update(Message::SignIn(sign_in::Message::Submit));
    commands.try_recv().expect("sent");
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    hear(&mut ui, Event::SignedOut(None));
    assert_eq!(trouble(&ui), None);
}

/// Whoever uses the keyboard is still at the button that they pressed.
#[test]
fn the_keyboard_stays_at_the_button_for_the_other_form() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "uzun bir parola işte");
    for _ in 0..3 {
        tab(&mut ui);
    }
    let button = ui.focused();
    assert!(button.is_some());
    for is_new in [true, false, true] {
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(form(&ui).is_new(), is_new);
        assert_eq!(ui.focused(), button);
    }
    // Also after it was sent to the field that is only in one of them.
    ui.update(Message::SignIn(sign_in::Message::Submit));
    assert!(matches!(commands.try_recv(), Ok(Command::SignIn(_))));
    hear(&mut ui, Event::SignedOut(Some(Problem::InviteNotValid)));
    let invite = ui.focused();
    assert!(invite.is_some() && invite != button);
    tab(&mut ui);
    tab(&mut ui);
    for is_new in [false, true] {
        assert_eq!(ui.focused(), button);
        press(&mut ui, KeyName::Enter, false);
        assert_eq!(form(&ui).is_new(), is_new);
    }
    assert_eq!(ui.focused(), button);
}

/// When the user ends the wait, the last field has the keyboard again, if it is still there.
#[test]
fn the_keyboard_does_not_go_to_a_field_of_the_other_form() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "uzun bir parola işte");
    let password = ui.focused();
    ui.update(Message::SignIn(sign_in::Message::New(true)));
    tab(&mut ui);
    tab(&mut ui);
    type_text(&mut ui, "duydas_i_0");
    ui.update(Message::SignIn(sign_in::Message::New(false)));
    ui.update(Message::SignIn(sign_in::Message::Submit));
    assert!(matches!(commands.try_recv(), Ok(Command::SignIn(_))));
    ui.update(Message::SignIn(sign_in::Message::Cancel));
    hear(&mut ui, Event::SignedOut(None));
    assert!(password.is_some());
    assert_eq!(ui.focused(), password);
}

#[test]
fn an_invite_goes_with_a_new_account_only() {
    for (is_new, typed, sent) in [
        (true, " duydas_i_0 ", Some("duydas_i_0")),
        (true, "  ", None),
        (false, "duydas_i_0", None),
    ] {
        let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        type_text(&mut ui, "uzun bir parola işte");
        ui.update(Message::SignIn(sign_in::Message::New(true)));
        // Past the button that shows the password.
        tab(&mut ui);
        tab(&mut ui);
        type_text(&mut ui, typed);
        press(&mut ui, KeyName::Enter, false);
        ui.update(Message::SignIn(sign_in::Message::Cancel));
        let Ok(Command::SignIn(mut wanted)) = commands.try_recv() else {
            panic!("{:?}", trouble(&ui));
        };
        if !is_new {
            hear(&mut ui, Event::SignedOut(Some(Problem::InviteNotValid)));
            assert_eq!(form(&ui).focused(), Some(Field::Invite));
            ui.update(Message::SignIn(sign_in::Message::New(false)));
            ui.update(Message::SignIn(sign_in::Message::Submit));
            let Ok(Command::SignIn(again)) = commands.try_recv() else {
                panic!("{:?}", trouble(&ui));
            };
            wanted = again;
        }
        assert_eq!(wanted.is_new, is_new);
        assert!(wanted.invite == sent.map(|code| Secret::new(code.to_owned())));
    }
}

/// What was sent to sign in.
fn wanted(ui: &Ui, commands: &Receiver<Command>) -> Box<crate::backend::SignIn> {
    match commands.try_recv() {
        Ok(Command::SignIn(wanted)) => wanted,
        other => panic!("{other:?} {:?}", trouble(ui)),
    }
}

#[test]
fn a_code_is_asked_for_once_the_server_wants_one() {
    let code = |text: &str| Some(Secret::new(text.to_owned()));
    for locale in UiLocale::selectable() {
        for (size, scale) in [(SIZES[0], 1.0), (SIZES[1], 1.0), ((1280, 960), 2.0)] {
            let (mut ui, commands) = signing_in(locale, size, scale);
            let label = Localizer::new(locale).tr(Key::Code);
            assert!(!is_in_tree(&mut ui, &label));
            type_text(&mut ui, "geheim");
            press(&mut ui, KeyName::Enter, false);
            assert!(wanted(&ui, &commands).code.is_none());
            ui.take_announcements();
            hear(&mut ui, Event::SignedOut(Some(Problem::CodeNeeded)));
            let said = Localizer::new(locale).tr(Key::ErrorCodeNeeded);
            assert_eq!(ui.take_announcements(), std::slice::from_ref(&said));
            assert!(is_in_view(&mut ui, &said), "{locale:?} {size:?}");
            // It may have been turned off meanwhile, so the server decides. The keys are in the new
            // field.
            press(&mut ui, KeyName::Enter, false);
            assert!(wanted(&ui, &commands).code.is_none());
            hear(&mut ui, Event::SignedOut(Some(Problem::CodeNeeded)));
            type_text(&mut ui, " 123 456 ");
            press(&mut ui, KeyName::Enter, false);
            let sent = wanted(&ui, &commands);
            assert!(sent.code == code("123 456"));
            assert!(sent.password == Secret::new("geheim".to_owned()));
            // The next one is another, and the password need not be typed again.
            hear(&mut ui, Event::SignedOut(Some(Problem::CodeWrong)));
            type_text(&mut ui, "654321");
            press(&mut ui, KeyName::Enter, false);
            assert!(wanted(&ui, &commands).code == code("654321"));
            // One that did not get to the server is still good.
            hear(&mut ui, Event::SignedOut(Some(Problem::Unreachable)));
            ui.update(Message::SignIn(sign_in::Message::Submit));
            assert!(wanted(&ui, &commands).code == code("654321"));
            // One that the server may have taken is not.
            for problem in [Some(Problem::NoAnswer), Some(Problem::ServerFailed), None] {
                hear(&mut ui, Event::SignedOut(problem));
                ui.update(Message::SignIn(sign_in::Message::Submit));
                assert!(wanted(&ui, &commands).code.is_none(), "{problem:?}");
                let edit = Action::Insert("111111".to_owned());
                hear(&mut ui, Event::SignedOut(Some(Problem::Unreachable)));
                let edit = sign_in::Message::Edit(Field::Code, edit);
                ui.update(Message::SignIn(edit));
                ui.update(Message::SignIn(sign_in::Message::Submit));
                assert!(wanted(&ui, &commands).code == code("111111"));
            }
        }
    }
}

#[test]
fn another_account_may_need_no_code() {
    let edit = |field, action| Message::SignIn(sign_in::Message::Edit(field, action));
    let x = || Action::Insert("x".to_owned());
    let back = || Action::Delete {
        forward: false,
        unit: Unit::Grapheme,
    };
    for (changes, stays) in [
        (vec![edit(Field::Address, x())], false),
        // The first one is a space, which is not sent.
        (vec![edit(Field::Name, back())], true),
        (vec![edit(Field::Name, back()); 2], false),
        (vec![edit(Field::Password, x())], true),
        (vec![Message::SignIn(sign_in::Message::New(true))], false),
    ] {
        let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        type_text(&mut ui, "uzun bir parola işte");
        press(&mut ui, KeyName::Enter, false);
        commands.try_recv().expect("sent");
        hear(&mut ui, Event::SignedOut(Some(Problem::CodeNeeded)));
        type_text(&mut ui, "123456");
        let case = format!("{changes:?}");
        for change in changes {
            ui.update(change);
        }
        assert_eq!(trouble(&ui).is_some(), stays, "{case}");
        let label = say(Key::Code).expect("words");
        assert_eq!(is_in_tree(&mut ui, &label), stays, "{case}");
        ui.update(Message::SignIn(sign_in::Message::Submit));
        assert_eq!(wanted(&ui, &commands).code.is_some(), stays, "{case}");
    }
}

/// The thread with the session ends at once if another app runs, and tells that itself.
#[test]
fn a_thread_that_is_over_is_no_problem_of_its_own() {
    let (mut ui, commands) = signing_in(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    drop(commands);
    type_text(&mut ui, "geheim");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(trouble(&ui), None);
    hear(&mut ui, Event::RunsAlready);
    assert!(matches!(ui.app().screen, Screen::AlreadyOpen));
}

/// What is wrong is in view in the smallest window too, wherever the user was before.
#[test]
fn what_is_wrong_is_in_view() {
    for problem in [
        Problem::NotTrusted,
        Problem::NameTaken,
        Problem::Unauthorized,
        Problem::Banned,
        Problem::SignUpClosed,
        Problem::InviteNotValid,
        Problem::ServerFailed,
        Problem::StoreClosed,
    ] {
        for is_new in [false, true] {
            // The part of the text that shows, and all of it in a window with room.
            let [shown, all] = [SIZES[1], (SIZES[1].0, 3000)].map(|size| {
                let (mut ui, _commands) = signing_in(UiLocale::SHIPPED[0], size, 1.0);
                ui.update(Message::SignIn(sign_in::Message::New(is_new)));
                hear(&mut ui, Event::SignedOut(Some(problem)));
                draw(&mut ui);
                let said = trouble(&ui).expect("words");
                let node = in_tree(&mut ui, &said);
                (!node.offscreen).then_some(node.bounds.height)
            });
            assert!(all.is_some_and(|height| height > 0));
            assert_eq!(shown, all, "{problem:?} {is_new}");
        }
    }
}

/// What has these words, as a screen reader sees it.
fn in_tree(ui: &mut Ui, name: &str) -> Node {
    search(ui, name).unwrap_or_else(|| panic!("not in the tree: {name}"))
}

/// Of everything a screen reader finds.
fn names(ui: &mut Ui) -> Vec<String> {
    let mut names = Vec::new();
    walk(ui, |node| {
        names.push(node.name.clone());
        false
    });
    names
}

fn is_in_tree(ui: &mut Ui, name: &str) -> bool {
    search(ui, name).is_some()
}

fn search(ui: &mut Ui, name: &str) -> Option<Node> {
    walk(ui, |node| node.name == name)
}

/// The first node that is it.
fn walk(ui: &mut Ui, mut is_it: impl FnMut(&Node) -> bool) -> Option<Node> {
    ui.event(WindowEvent::Access(access::Event::Activated));
    ui.draw(&mut Scene::new());
    let tree = ui.take_access_tree().expect("a tree");
    let mut ids = vec![NodeId::WINDOW];
    while let Some(id) = ids.pop() {
        let node = tree.get(id).expect("a node");
        if is_it(node) {
            return Some(node.clone());
        }
        ids.extend(tree.children(id));
    }
    None
}

#[test]
fn what_the_store_did_not_do_can_be_tried_again() {
    for (problem, key) in [
        (Problem::StoreClosed, Key::ErrorStoreClosed),
        (Problem::NotForgotten, Key::ErrorNotForgotten),
    ] {
        let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
        hear(&mut ui, Event::SignedOut(Some(problem)));
        assert_eq!(trouble(&ui), say(key));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        let asked = commands.try_recv().expect("asked");
        match problem {
            Problem::StoreClosed => assert!(matches!(asked, Command::Resume)),
            _ => assert!(matches!(asked, Command::Forget)),
        }
        // Nothing overtakes the answer.
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        ui.update(Message::SignIn(sign_in::Message::Submit));
        assert!(commands.try_recv().is_err());
        // Nothing else can be asked meanwhile.
        assert!(in_tree(&mut ui, &say(Key::TryAgain).expect("words")).disabled);
        // It did not work, and whatever else the user does here, they can still try again.
        hear(&mut ui, Event::SignedOut(Some(problem)));
        ui.update(Message::SignIn(sign_in::Message::New(true)));
        ui.update(Message::SignIn(sign_in::Message::Submit));
        assert_eq!(trouble(&ui), say(Key::AddressMissing));
        hear(&mut ui, Event::SignedOut(Some(Problem::Unreachable)));
        assert_eq!(trouble(&ui), say(Key::ErrorUnreachable));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        commands.try_recv().expect("asked once more");
        // Something else is wrong now, which does not mean that the store did it.
        hear(&mut ui, Event::SignedOut(Some(Problem::System)));
        assert_eq!(trouble(&ui), say(Key::ErrorSystem));
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        commands.try_recv().expect("asked a third time");
        // Now it did, and there is nothing left to try.
        hear(&mut ui, Event::SignedOut(None));
        assert_eq!(trouble(&ui), None);
        ui.update(Message::SignIn(sign_in::Message::TryAgain));
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn signing_out_leaves_nothing_on_the_screen() {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    type_text(&mut ui, "taslak");
    ui.update(Message::SignOut);
    assert!(matches!(commands.try_recv(), Ok(Command::SignOut)));
    draw(&mut ui);
    assert!(matches!(ui.app().screen, Screen::SigningOut));
    // What came just before does not bring anything back.
    hear(&mut ui, message(3, 8, None));
    hear(&mut ui, Event::SignedOut(None));
    hear(&mut ui, Event::SignedIn(account()));
    assert!(rows(&ui).is_empty());
    assert_eq!(conversation(&ui).draft().text(), "");
}

#[test]
fn a_second_app_only_says_that_there_is_one() {
    let (mut ui, commands) = open(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    hear(&mut ui, Event::RunsAlready);
    let heading = say(Key::AlreadyOpenHeading).expect("a text");
    assert_eq!(ui.take_announcements(), [heading]);
    // The button closes it.
    tab(&mut ui);
    press(&mut ui, KeyName::Enter, false);
    assert!(ui.take_exit());
    assert!(commands.try_recv().is_err());
}

/// Every reason is said in every language, and where the user can correct something, the keys go
/// there.
#[test]
fn every_problem_has_words() {
    let problems = [
        (Problem::Unauthorized, Some(Field::Password)),
        (Problem::NameTaken, Some(Field::Name)),
        (Problem::Banned, None),
        (Problem::CodeNeeded, Some(Field::Code)),
        (Problem::CodeWrong, Some(Field::Code)),
        (Problem::CodesPaused, Some(Field::Code)),
        (Problem::SignUpClosed, Some(Field::Invite)),
        (Problem::InviteNotValid, Some(Field::Invite)),
        (Problem::TooMany(None), None),
        (Problem::TooMany(Some(30)), None),
        (Problem::AppTooOld, None),
        (Problem::ServerTooOld, None),
        (Problem::ServerFailed, None),
        (Problem::MayHaveAccount, None),
        (Problem::SessionOver, None),
        (Problem::NotDuydas, Some(Field::Address)),
        (Problem::Unreachable, Some(Field::Address)),
        (Problem::NotTrusted, Some(Field::Address)),
        (Problem::NoAnswer, None),
        (Problem::StoreClosed, None),
        (Problem::NotForgotten, None),
        (Problem::System, None),
    ];
    let (mut ui, _commands) = signing_in(UiLocale::SHIPPED[0], SIZES[1], 1.0);
    let mut said = Vec::new();
    for (problem, field) in problems {
        // A new form, as what the store did not do would stay in this one.
        ui.update(Message::SignOut);
        hear(&mut ui, Event::SignedOut(None));
        ui.update(Message::SignIn(sign_in::Message::New(true)));
        hear(&mut ui, Event::SignedOut(Some(problem)));
        said.push(trouble(&ui).expect("words"));
        if let Some(field) = field {
            assert_eq!(form(&ui).focused(), Some(field), "{problem:?}");
        }
    }
    let count = said.len();
    said.sort();
    said.dedup();
    assert_eq!(said.len(), count, "each has its own");
    assert!(said.iter().any(|text| text.contains("30")));
}
