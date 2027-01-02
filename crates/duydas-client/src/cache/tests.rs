use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use duydas_proto::v1::MessageCreated;

use super::journal::HEAD;
use super::*;
use crate::attached::Attached;

fn journal(cache: &Cache) -> &Journal {
    let file = cache.file.as_ref().expect("it has a folder");
    file.journal.as_ref().expect("it is kept")
}

fn file_length(cache: &Cache) -> u64 {
    journal(cache).length
}

/// A folder that is gone after the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("duydas-cache-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn open(&self, key: &Key) -> Cache {
        Cache::open(&self.0, key).expect("it opens")
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.0.join(key.folder().expect("a name")).join(FILE)
    }

    /// What is in it, but for the lock.
    fn content(&self) -> Vec<OsString> {
        let entries = fs::read_dir(&self.0).expect("there");
        let mut names: Vec<_> = entries
            .map(|entry| entry.expect("one").file_name())
            .collect();
        names.retain(|name| name != LOCK);
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key(number: u8) -> Key {
    Key::from_bytes([number; Key::LENGTH])
}

fn resync(channel_id: u64, sequence: u64) -> Update {
    Update::Resync {
        channel_id,
        sequence,
    }
}

fn event(channel_id: u64, sequence: u64) -> Update {
    let message = message(sequence);
    Update::Message {
        channel_id,
        sequence,
        message: MessageCreated {
            author_id: message.author_id,
            created_at_ms: message.created_at_ms,
            content: message.content,
            send_id: message.send_id,
            author_name: message.author_name,
            reply_to: message.reply_to,
            files: message.files,
        },
    }
}

fn deleted(channel_id: u64, sequence: u64, message: u64) -> Update {
    Update::Deleted {
        channel_id,
        sequence,
        message,
    }
}

fn reacted(sequence: u64, message: u64, emoji: &str, count: u32, mine: Option<bool>) -> Update {
    reacted_in(3, sequence, message, emoji, count, mine)
}

fn reacted_in(
    channel_id: u64,
    sequence: u64,
    message: u64,
    emoji: &str,
    count: u32,
    mine: Option<bool>,
) -> Update {
    Update::Reacted {
        channel_id,
        sequence,
        message,
        emoji: emoji.to_owned(),
        count,
        mine,
    }
}

/// What is under a message, by the emoji.
fn under(cache: &Cache, message: u64) -> Vec<(String, u32, bool)> {
    under_in(cache, 3, message)
}

fn under_in(cache: &Cache, channel_id: u64, message: u64) -> Vec<(String, u32, bool)> {
    let timeline = cache.timeline(channel_id).expect("it is known");
    let message = timeline.messages().find(|m| m.sequence == message);
    sorted(&message.expect("it is here").reactions)
}

fn sorted(reactions: &[Reaction]) -> Vec<(String, u32, bool)> {
    let of = |r: &Reaction| (r.emoji.clone(), r.count, r.mine);
    let mut all: Vec<_> = reactions.iter().map(of).collect();
    all.sort();
    all
}

fn message(sequence: u64) -> HistoryMessage {
    HistoryMessage {
        sequence,
        author_id: sequence % 3 + 1,
        created_at_ms: 1_000_000 + sequence,
        content: format!("text {sequence}"),
        send_id: vec![7; 16],
        author_name: format!("ğ{}", sequence % 3 + 1),
        reply_to: sequence / 2,
        reactions: Vec::new(),
        // Not the first ones, as that changes how others take the timeline.
        files: (0..if sequence > 30 { sequence % 3 } else { 0 })
            .map(|n| duydas_proto::v1::File {
                id: sequence * 10 + n,
                name: format!("resim {n}.png"),
                bytes: sequence,
            })
            .collect(),
    }
}

/// What the server gives for `before`, if it has all from 1 on.
fn page(before: u64, count: u64) -> Messages {
    let first = before.saturating_sub(count).max(1);
    Messages {
        messages: (first..before).rev().map(message).collect(),
        more: first > 1,
    }
}

/// A file that goes with a message. The first one is there already.
fn attached(number: u64) -> Attached {
    Attached {
        upload_id: [number as u8 + 1; 16],
        path: format!("/ev/tatil {number}.png").into(),
        name: format!("tatil {number}.png"),
        bytes: number << 33,
        changed_ns: number + 5,
        file_id: if number == 0 { 9 } else { 0 },
    }
}

fn unsent(number: u8, content: &str) -> Unsent {
    Unsent {
        send_id: [number; 16],
        channel_id: 3,
        content: content.to_owned(),
        reply_to: u64::from(number) * 7,
        files: (0..u64::from(number % 3)).map(attached).collect(),
        refused: None,
    }
}

fn channel(id: u64) -> Channel {
    Channel {
        id,
        name: format!("channel {id}"),
    }
}

type State = (
    Vec<Channel>,
    BTreeMap<u64, Timeline>,
    Vec<Unsent>,
    Option<LogId>,
);

fn state(cache: &Cache) -> State {
    let Cache {
        log_id,
        channels,
        timelines,
        unsent,
        ..
    } = cache;
    (channels.clone(), timelines.clone(), unsent.clone(), *log_id)
}

fn sequences(cache: &Cache, channel_id: u64) -> Vec<u64> {
    let timeline = cache.timeline(channel_id).expect("it is known");
    timeline.messages().map(|m| m.sequence).collect()
}

#[test]
fn it_is_there_after_the_app_ended() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    assert!(cache.is_kept());
    assert_eq!(state(&cache), State::default());
    cache.set_channels(vec![channel(3), channel(4)]);
    cache.apply(&resync(3, 5));
    cache.apply(&resync(4, 0));
    cache.apply(&event(3, 6));
    cache.apply(&event(4, 1));
    cache.apply(&event(3, 7));
    assert_eq!(cache.add_older(3, 6, &page(6, 2)), Added::All);
    let refused = Unsent {
        refused: Some(ErrorCode::NOT_ALLOWED),
        ..unsent(2, "b")
    };
    cache.set_unsent(&[unsent(1, "a"), refused.clone()]);
    let before = state(&cache);
    drop(cache);

    let mut cache = folder.open(&key(1));
    assert!(state(&cache) == before);
    assert_eq!(cache.channels(), [channel(3), channel(4)]);
    assert_eq!(sequences(&cache, 3), [4, 5, 6, 7]);
    let timeline = cache.timeline(3).expect("it is known");
    assert!(
        timeline
            .messages()
            .eq(&(4..=7).map(message).collect::<Vec<_>>())
    );
    assert_eq!(timeline.older(), Some(4));
    assert_eq!(cache.timeline(4).expect("it is known").older(), None);
    assert!(cache.positions().eq([(3, 7), (4, 1)]));
    assert_eq!(cache.unsent(), [unsent(1, "a"), refused]);

    cache.apply(&Update::Gone { channel_id: 3 });
    cache.apply(&event(4, 2));
    drop(cache);
    let cache = folder.open(&key(1));
    assert_eq!(cache.channels(), [channel(4)]);
    assert!(cache.positions().eq([(4, 2)]));
}

fn numbers(cache: &Cache, channel_id: u64) -> Vec<u64> {
    let timeline = cache.timeline(channel_id).expect("it is known");
    timeline
        .messages()
        .map(|message| message.sequence)
        .collect()
}

/// Neither the disk nor an answer that was asked for before brings it back.
#[test]
fn a_deleted_message_does_not_come_back() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.apply(&resync(3, 10));
    for sequence in 11..=13 {
        cache.apply(&event(3, sequence));
    }
    cache.apply(&deleted(3, 14, 12));
    // One that is not here yet, and one that was gone before it came.
    cache.apply(&deleted(3, 15, 9));
    cache.apply(&deleted(3, 16, 16));
    assert_eq!(numbers(&cache, 3), [11, 13]);
    assert_eq!(cache.add_older(3, 11, &page(11, 3)), Added::All);
    assert_eq!(numbers(&cache, 3), [8, 10, 11, 13]);
    drop(cache);
    let mut cache = folder.open(&key(1));
    assert_eq!(numbers(&cache, 3), [8, 10, 11, 13]);
    assert!(cache.positions().eq([(3, 16)]));
    // From the disk alone, and as the last of all.
    for (sequence, message) in [(17, 8), (18, 13), (19, 10), (20, 11)] {
        cache.apply(&deleted(3, sequence, message));
    }
    drop(cache);
    let cache = folder.open(&key(1));
    assert_eq!(numbers(&cache, 3), Vec::<u64>::new());
    let timeline = cache.timeline(3).expect("it is known");
    assert_eq!((timeline.position, timeline.older()), (20, Some(8)));
}

/// Whatever comes first, a page with older messages or the news about them, the last news count.
#[test]
fn reactions_are_as_the_server_told_last() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    let is = |emoji: &str, count, mine| (emoji.to_owned(), count, mine);
    cache.apply(&resync(3, 10));
    cache.apply(&event(3, 11));
    assert_eq!(cache.timelines[&3].left_out_by, "");
    cache.apply(&reacted(12, 11, "a", 1, None));
    assert_eq!(cache.timelines[&3].left_out_by, VERSION);
    cache.apply(&reacted(13, 11, "b", 1, Some(true)));
    cache.apply(&reacted(14, 11, "b", 2, None));
    assert_eq!(under(&cache, 11), [is("a", 1, false), is("b", 2, true)]);
    cache.apply(&reacted(15, 11, "a", 0, None));
    cache.apply(&reacted(16, 11, "b", 1, Some(false)));
    // One for nothing is no harm.
    cache.apply(&reacted(17, 11, "c", 0, Some(false)));
    assert_eq!(under(&cache, 11), [is("b", 1, false)]);
    // No page will bring this one, as it would be here already.
    cache.apply(&reacted(18, 12, "a", 1, None));
    assert!(cache.reacted.is_empty());

    // These are not here yet. The page was read before.
    cache.apply(&reacted(19, 9, "a", 3, Some(true)));
    cache.apply(&reacted(20, 9, "a", 4, None));
    cache.apply(&reacted(21, 9, "b", 0, None));
    cache.apply(&reacted(22, 9, "c", 2, Some(true)));
    cache.apply(&reacted(23, 9, "c", 1, Some(false)));
    cache.apply(&reacted(24, 8, "a", 1, None));
    let mut page = page(11, 2);
    let reaction = |emoji: &str, count, mine| Reaction {
        emoji: emoji.to_owned(),
        count,
        mine,
    };
    page.messages[1].reactions = vec![
        reaction("a", 2, false),
        reaction("b", 1, false),
        reaction("d", 5, true),
    ];
    assert_eq!(cache.add_older(3, 11, &page), Added::All);
    let all = [is("a", 4, true), is("c", 1, false), is("d", 5, true)];
    assert_eq!(under(&cache, 9), all);
    assert_eq!(under(&cache, 10), []);
    assert!(cache.reacted.is_empty());
    let before = state(&cache);
    drop(cache);
    let cache = folder.open(&key(1));
    assert!(state(&cache) == before);
    assert_eq!(under(&cache, 9), all);
    assert_eq!(under(&cache, 11), [is("b", 1, false)]);
}

/// What was missed can be newer than what was told.
#[test]
fn reactions_from_before_a_gap_do_not_count() {
    for is_gone in [false, true] {
        let mut cache = Cache::in_memory();
        cache.apply(&resync(3, 10));
        cache.apply(&resync(4, 10));
        cache.apply(&reacted(11, 9, "a", 1, Some(true)));
        cache.apply(&deleted(3, 12, 8));
        cache.apply(&deleted(4, 11, 8));
        if is_gone {
            cache.apply(&Update::Gone { channel_id: 3 });
            assert!(cache.reacted.is_empty());
        }
        cache.apply(&resync(3, 100));
        assert!(cache.reacted.is_empty());
        assert!(cache.deleted.iter().eq(&[(4, 8)]));
        let mut page = page(101, 95);
        let place = page.messages.iter().position(|m| m.sequence == 9);
        page.messages[place.expect("one")].reactions = vec![Reaction {
            emoji: "a".to_owned(),
            count: 3,
            mine: false,
        }];
        assert_eq!(cache.add_older(3, 101, &page), Added::All);
        assert_eq!(under(&cache, 9), [("a".to_owned(), 3, false)]);
        // A version of before there were reactions would leave them out.
        assert_eq!(cache.timelines[&3].left_out_by, VERSION);
    }
}

/// A channel drops its old messages at every hundredth, which many channels never get to.
#[test]
fn many_short_channels_do_not_keep_everything() {
    let kept = |cache: &Cache| {
        let timelines = cache.timelines.values();
        let of = |t: &Timeline| (t.messages.len(), t.messages.capacity());
        timelines
            .map(of)
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
    };
    let mut cache = Cache::in_memory();
    for channel_id in 1..=5000 {
        cache.apply(&resync(channel_id, 0));
        for sequence in 1..IN_A_RECORD as u64 {
            cache.apply(&event(channel_id, sequence));
        }
    }
    let (messages, room) = kept(&cache);
    assert!(messages <= 2 * OF_ALL, "{messages}");
    assert!(room <= 6 * OF_ALL, "{room}");
    // The one that somebody looks at stays whole. Of another one, not even the last message stays if
    // it alone is too long: a server could fill the memory with one in each channel.
    let mut cache = Cache::in_memory();
    cache.apply(&resync(1, 0));
    cache.apply(&resync(2, 0));
    cache.show(Some(1));
    let mut long = event(2, 1);
    if let Update::Message { message, .. } = &mut long {
        message.content = "x".repeat(TEXT);
    }
    cache.apply(&event(1, 1));
    cache.apply(&event(1, 2));
    cache.apply(&long);
    cache.apply(&event(2, 2));
    assert_eq!(sequences(&cache, 1), [1, 2]);
    assert_eq!(sequences(&cache, 2), [2]);
    // The server still has it.
    assert_eq!(cache.timelines[&2].older(), Some(2));
}

/// Nor do pages that come after the user has looked at another channel.
#[test]
fn late_pages_do_not_fill_the_memory() {
    let mut cache = Cache::in_memory();
    let channels = 2000;
    for channel_id in 1..=channels {
        cache.apply(&resync(channel_id, 100));
    }
    for channel_id in 1..=channels {
        let mut late = page(101, 99);
        for message in &mut late.messages {
            message.content = "x".repeat(50_000);
        }
        assert_eq!(cache.add_older(channel_id, 101, &late), Added::All);
        let all = cache.timelines.values().flat_map(|t| &t.messages);
        let text: usize = all.map(text_of).sum();
        assert!(text <= 2 * TEXT, "{text}");
    }
}

/// A server can have thousands of channels, each with one very long message.
#[test]
fn one_long_message_in_each_channel_does_not_fill_the_memory() {
    let mut cache = Cache::in_memory();
    let channels = 2000;
    for channel_id in 1..=channels {
        cache.apply(&resync(channel_id, 0));
    }
    for channel_id in 1..=channels {
        let mut long = event(channel_id, 1);
        if let Update::Message { message, .. } = &mut long {
            message.content = "x".repeat(200_000);
        }
        cache.apply(&long);
        let all = cache.timelines.values().flat_map(|t| &t.messages);
        let text: usize = all.map(text_of).sum();
        assert!(text <= 2 * TEXT, "{text}");
    }
}

/// Nor by deleting them. The channel whose deletions are forgotten takes no page that was asked for
/// before.
#[test]
fn only_so_many_deletions_are_remembered() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 100));
    cache.apply(&resync(4, 100));
    cache.apply(&deleted(4, 101, 9));
    for number in 1..=10 * MOST_REMEMBERED as u64 {
        cache.apply(&deleted(3, 100 + number, number));
        assert!(cache.deleted.len() <= MOST_REMEMBERED);
    }
    assert_eq!(cache.add_older(3, 101, &page(101, 95)), Added::AskAgain);
    // The other channel still knows of its own.
    assert_eq!(cache.add_older(4, 101, &page(101, 101)), Added::All);
    assert!(!sequences(&cache, 4).contains(&9));
}

/// What was remembered of reactions would be older than the page that comes after it.
#[test]
fn a_page_is_not_changed_by_older_reactions() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 100));
    cache.apply(&reacted(101, 99, "a", 1, None));
    let most = MOST_REMEMBERED as u64;
    for number in 1..=most {
        cache.apply(&deleted(3, 101 + number, number));
    }
    assert!(!cache.distrusted.contains(&3));
    // Again the same one, for which there is a place.
    cache.apply(&deleted(3, 102 + most, 1));
    assert!(!cache.distrusted.contains(&3));
    cache.apply(&deleted(3, 103 + most, most + 1));
    assert!(cache.distrusted.contains(&3));
    cache.apply(&reacted(104 + most, 99, "a", 0, None));
    assert_eq!(cache.add_older(3, 101, &page(101, 5)), Added::AskAgain);
    assert_eq!(cache.add_older(3, 101, &page(101, 5)), Added::All);
    let messages = &cache.timelines[&3].messages;
    assert_eq!(messages.len(), 5);
    assert!(messages.iter().all(|m| m.reactions.is_empty()));
}

/// Nobody can fill the memory by reacting to old messages. A page that was asked for before that may
/// be too old then, and the next one is not.
#[test]
fn only_so_many_reactions_are_remembered() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 1000));
    cache.apply(&resync(4, 1000));
    cache.apply(&deleted(4, 1001, 9));
    let most = MOST_REMEMBERED as u64;
    for number in 1..most {
        // The same message more than once counts once.
        cache.apply(&reacted(999 + 2 * number, number, "a", 1, None));
        cache.apply(&reacted(1000 + 2 * number, number, "b", 1, None));
    }
    assert_eq!(cache.reacted.len(), MOST_REMEMBERED - 1);
    let next = 999 + 2 * most;
    cache.apply(&reacted(next, 100, "a", 1, None));
    cache.apply(&reacted(next + 1, 100, "b", 1, None));
    assert_eq!(cache.reacted.len(), MOST_REMEMBERED);
    cache.apply(&reacted(next + 2, 101, "a", 1, None));
    cache.apply(&reacted(next + 3, 102, "a", 1, None));
    assert!(cache.reacted.is_empty());
    let page = page(1001, 50);
    assert_eq!(cache.add_older(3, 1001, &page), Added::AskAgain);
    assert_eq!(cache.timeline(3).expect("it is known").older(), Some(1001));
    cache.apply(&reacted(next + 4, 990, "a", 2, None));
    assert_eq!(cache.add_older(3, 1001, &page), Added::All);
    assert_eq!(under(&cache, 990), [("a".to_owned(), 2, false)]);
    let other = cache.add_older(4, 1001, &page);
    assert_eq!(other, Added::All, "the other one is as before");
    // After a new beginning, a page can only have been asked for after it.
    for number in 1..=most + 1 {
        cache.apply(&reacted(next + 4 + number, number, "a", 1, None));
    }
    assert!(cache.distrusted.contains(&3));
    cache.apply(&resync(3, 2000));
    assert_eq!(cache.add_older(3, 2001, &self::page(2001, 50)), Added::All);
    for number in 1..=most + 1 {
        cache.apply(&reacted(2000 + number, number, "a", 1, None));
    }
    assert!(cache.distrusted.contains(&3));
    cache.apply(&Update::NewLog { log_id: [1; 16] });
    assert!(cache.distrusted.is_empty());
}

/// Each change under a message is told and written with all of its emojis.
#[test]
fn a_message_has_only_so_many_reactions() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 10));
    cache.apply(&event(3, 11));
    let most = MOST_REACTIONS as u64;
    // One that is here, and one that is not yet.
    for (message, before) in [(11, 11), (5, 11 + most + 2)] {
        for number in 1..=most + 1 {
            let emoji = &format!("{number:03}");
            cache.apply(&reacted(before + number, message, emoji, 1, None));
        }
        // What is there still changes.
        cache.apply(&reacted(before + most + 2, message, "001", 7, None));
    }
    assert_eq!(cache.reacted[&(3, 5)].len(), MOST_REACTIONS);
    let page = page(11, 10);
    assert_eq!(cache.add_older(3, 11, &page), Added::All);
    for message in [11, 5] {
        let there = under(&cache, message);
        assert_eq!(there.len(), MOST_REACTIONS);
        assert_eq!(there[0], ("001".to_owned(), 7, false));
    }
}

/// Someone who fills it in one channel does no harm to the others.
#[test]
fn the_channel_with_the_most_reactions_pays() {
    let mut cache = Cache::in_memory();
    for channel in [3, 4] {
        cache.apply(&resync(channel, 1000));
    }
    let most = MOST_REMEMBERED as u64;
    cache.apply(&reacted_in(4, 1001, 990, "a", 1, None));
    for number in 1..most {
        cache.apply(&reacted(1000 + number, number, "a", 1, None));
    }
    assert!(cache.distrusted.is_empty());
    cache.apply(&reacted_in(4, 1002, 991, "b", 2, None));
    assert_eq!(cache.distrusted, BTreeSet::from([3]));
    assert_eq!(cache.add_older(4, 1001, &page(1001, 50)), Added::All);
    let (first, second) = (under_in(&cache, 4, 990), under_in(&cache, 4, 991));
    assert_eq!(first, [("a".to_owned(), 1, false)]);
    assert_eq!(second, [("b".to_owned(), 2, false)]);
    assert_eq!(cache.add_older(3, 1001, &page(1001, 50)), Added::AskAgain);
    assert_eq!(cache.add_older(3, 1001, &page(1001, 50)), Added::All);
}

/// The file can have messages that the memory dropped, if it could not be written anew. When they
/// come once more, they may have other reactions.
#[test]
fn messages_that_come_again_have_their_new_reactions() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.apply(&resync(3, 10));
    assert_eq!(cache.add_older(3, 11, &page(11, 10)), Added::All);
    let timeline = cache.timelines.get_mut(&3).expect("it is known");
    assert!(timeline.trim(Most {
        messages: 5,
        text: usize::MAX,
    }));
    let mut page = page(6, 5);
    let reaction = Reaction {
        emoji: "a".to_owned(),
        count: 2,
        mine: true,
    };
    page.messages[2].reactions = vec![reaction];
    assert_eq!(cache.add_older(3, 6, &page), Added::All);
    let before = state(&cache);
    drop(cache);
    let cache = folder.open(&key(1));
    assert!(state(&cache) == before);
    assert_eq!(under(&cache, 3), [("a".to_owned(), 2, true)]);
}

/// An app of before there were deletions reads past them, and writes down that it did. It takes a
/// file from which something was left out by another version for none.
#[test]
fn a_version_that_knows_no_deletions_loads_the_channel_anew() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 10));
    cache.apply(&event(3, 11));
    assert_eq!(cache.timelines[&3].left_out_by, "");
    cache.apply(&deleted(3, 12, 11));
    assert_eq!(cache.timelines[&3].left_out_by, VERSION);
}

#[test]
fn deletions_do_not_fill_the_memory() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 10));
    for sequence in 11..=20_000 {
        // Messages that are deleted at once, some that are here, and events of nothing.
        cache.apply(&match sequence % 100 {
            0 => deleted(3, sequence, sequence - 1),
            1..=9 => deleted(3, sequence, sequence),
            _ => event(3, sequence),
        });
    }
    assert!(cache.deleted.is_empty());
    let left = numbers(&cache, 3).len();
    assert!((1..=OF_ONE).contains(&left), "{left}");

    // Those that a page may still have are known until it is there.
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 10));
    cache.apply(&resync(4, 10));
    for channel in [3, 4] {
        cache.apply(&deleted(channel, 11, 9));
    }
    assert_eq!(cache.add_older(3, 11, &page(11, 3)), Added::All);
    assert_eq!(numbers(&cache, 3), [8, 10]);
    assert!(cache.deleted.iter().eq(&[(4, 9)]));
}

/// The numbers of the old logs say nothing about the new ones.
#[test]
fn new_logs_have_all_their_messages() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 10));
    cache.apply(&deleted(3, 11, 5));
    cache.apply(&Update::NewLog { log_id: [2; 16] });
    cache.apply(&resync(3, 10));
    assert_eq!(cache.add_older(3, 11, &page(11, 10)), Added::All);
    assert_eq!(numbers(&cache, 3).len(), 10);
}

/// The same steps in the same random order, with the app ending between them.
#[test]
fn whatever_happens_the_file_has_what_the_memory_has() {
    let written = random_steps(false);
    // Three channels with up to 600 messages of some 60 bytes, twice, and a little more.
    assert!(written < 400_000, "{written}");
}

/// The file has more than the memory then.
#[test]
fn it_does_so_too_if_it_cannot_always_be_written_anew() {
    random_steps(true);
}

/// Gives how long the file was at most.
fn random_steps(rewrites_fail: bool) -> u64 {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let folder = Folder::new();
    let key = key(1);
    let (mut cache, mut written, mut starts) = (folder.open(&key), 0, 0);
    let mut outbox: Vec<Unsent> = Vec::new();
    // What the server's logs have no message for, and where they are.
    let mut gone: BTreeSet<(u64, u64)> = BTreeSet::new();
    // Pages that are on their way, with what the server read them before, and without what was gone
    // then.
    let mut asked: BTreeMap<u64, Asked> = BTreeMap::new();
    // What is under the messages.
    let mut under = Under::new();
    let (mut late, mut refused) = (0, 0);
    let mut brought_back = 0;
    let mut ends: BTreeMap<u64, u64> = BTreeMap::new();
    // A folder in its place keeps the new file from being made.
    let new = folder.file(&key).with_extension("new");
    for step in 0..8000 {
        if rewrites_fail && random(40) == 0 {
            let _ = fs::create_dir(&new);
        } else if random(40) == 0 {
            let _ = fs::remove_dir(&new);
        }
        let channel_id = 1 + random(3);
        let position = cache.timeline(channel_id).map(|t| t.position);
        match random(100) {
            0..70 => {
                if let Some(position) = position {
                    // Many at once, or nothing would ever be too long.
                    for sequence in position + 1..=position + random(12) {
                        if random(8) == 0 {
                            let floor = cache.timeline(channel_id).map_or(0, |t| t.floor);
                            let below = [sequence, floor + 5][random(2) as usize].min(sequence);
                            let message = below - random(below.min(100));
                            let name = ["a", "b"][random(2) as usize];
                            let there = under.entry((channel_id, message)).or_default();
                            let one = there.entry(name).or_default();
                            // Someone else, or the user, who can only do the other thing.
                            let mine = (random(3) == 0).then_some(!one.1);
                            match mine {
                                Some(true) => *one = (one.0 + 1, true),
                                Some(false) => *one = (one.0 - 1, false),
                                None if one.0 > u32::from(one.1) && random(2) == 0 => one.0 -= 1,
                                None => one.0 += 1,
                            }
                            let count = one.0;
                            cache.apply(&Update::Reacted {
                                channel_id,
                                sequence,
                                message,
                                emoji: name.to_owned(),
                                count,
                                mine,
                            });
                            gone.insert((channel_id, sequence));
                        } else if random(8) == 0 {
                            // Often one that the next page would have.
                            let floor = cache.timeline(channel_id).map_or(0, |t| t.floor);
                            let below = [sequence, floor.max(1)][random(2) as usize];
                            let message = below - random(below.min(100));
                            cache.apply(&deleted(channel_id, sequence, message));
                            gone.extend([(channel_id, sequence), (channel_id, message)]);
                        } else {
                            cache.apply(&event(channel_id, sequence));
                        }
                    }
                }
            }
            70..76 => {
                let older = cache.timeline(channel_id).and_then(Timeline::older);
                if let Some(before) = older.filter(|_| !asked.contains_key(&channel_id)) {
                    asked.insert(channel_id, (before, gone.clone(), under.clone()));
                    if random(2) == 0 {
                        continue;
                    }
                }
                if let Some((before, gone_then, under_then)) = asked.remove(&channel_id) {
                    let mut page = page(before, 1 + random(100));
                    page.messages
                        .retain(|m| !gone_then.contains(&(channel_id, m.sequence)));
                    for message in &mut page.messages {
                        message.reactions = there_is(&under_then, channel_id, message.sequence);
                    }
                    // The server gives none only if there are no more.
                    if !page.messages.is_empty() || !page.more {
                        let is_trusted = !cache.distrusted.contains(&channel_id);
                        let expected = match (older == Some(before), is_trusted) {
                            (false, _) => Added::DoesNotFit,
                            (true, false) => Added::AskAgain,
                            (true, true) => Added::All,
                        };
                        let added = cache.add_older(channel_id, before, &page);
                        assert_eq!(added, expected, "{step}");
                        refused += u32::from(!is_trusted);
                        let mut there = page.messages.iter();
                        let is_late = there.any(|m| gone.contains(&(channel_id, m.sequence)));
                        brought_back += u32::from(added == Added::All && is_late);
                        let is_old = |m: &HistoryMessage| {
                            m.reactions != there_is(&under, channel_id, m.sequence)
                        };
                        late += u32::from(added == Added::All && page.messages.iter().any(is_old));
                    }
                }
            }
            76 if random(8) == 0 => {
                cache.apply(&Update::NewLog {
                    log_id: [random(200) as u8; 16],
                });
                (gone, asked, ends) = Default::default();
                under.clear();
            }
            76 => {
                let end = ends.get(&channel_id).copied().unwrap_or(0);
                let missed = random(50);
                for _ in 0..missed.min(end) {
                    // Some of what was missed were reactions.
                    let message = end - random(end.min(100));
                    let there = under.entry((channel_id, message)).or_default();
                    let mine = random(2) == 0;
                    there.insert(["a", "b"][random(2) as usize], (1 + random(3) as u32, mine));
                }
                cache.apply(&resync(channel_id, end + missed));
            }
            77 if random(4) == 0 => cache.apply(&Update::Gone { channel_id }),
            77..80 => cache.show([None, Some(channel_id)][random(2) as usize]),
            80..98 => {
                match random(4) {
                    0 | 1 => outbox.push(unsent(random(200) as u8, "text")),
                    2 if !outbox.is_empty() => {
                        outbox.remove(random(outbox.len() as u64) as usize);
                    }
                    _ if !outbox.is_empty() => {
                        let place = random(outbox.len() as u64) as usize;
                        let mut message = outbox.remove(place);
                        message.refused = [None, Some(ErrorCode::INVALID)][random(2) as usize];
                        let place = [place, outbox.len()][random(2) as usize];
                        outbox.insert(place, message);
                    }
                    _ => {}
                }
                let mut seen = Vec::new();
                outbox.retain(|m| !seen.contains(&m.send_id) && (seen.push(m.send_id), true).1);
                cache.set_unsent(&outbox);
                assert_eq!(cache.unsent(), outbox);
            }
            _ => {
                let before = state(&cache);
                written = written.max(file_length(&cache));
                drop(cache);
                cache = folder.open(&key);
                starts += 1;
                asked.clear();
                for (channel_id, timeline) in &before.1 {
                    let now = cache.timeline(*channel_id).expect("it is known");
                    let skipped = timeline.messages.len() - now.messages.len();
                    assert!(
                        now.messages().eq(timeline.messages().skip(skipped)),
                        "{step}"
                    );
                    assert_eq!(now.position, timeline.position, "{step}");
                    let is_shorter = skipped > 0 && now.messages.len() == OF_ONE;
                    assert!(is_shorter || now == timeline, "{step}");
                }
                assert_eq!(cache.timelines.len(), before.1.len());
                assert_eq!(cache.unsent, before.2, "{step}");
                assert_eq!(cache.log_id(), before.3, "{step}");
            }
        }
        assert!(cache.reacted.len() <= MOST_REMEMBERED);
        for (channel_id, timeline) in &cache.timelines {
            let all = timeline.floor + 1..=timeline.position;
            let there = all.filter(|sequence| !gone.contains(&(*channel_id, *sequence)));
            let here = timeline.messages().map(|message| message.sequence);
            assert!(here.eq(there), "{step}");
            for message in timeline.messages() {
                let expected = there_is(&under, *channel_id, message.sequence);
                assert_eq!(sorted(&message.reactions), sorted(&expected), "{step}");
            }
            ends.insert(*channel_id, timeline.position);
        }
    }
    assert!(starts > 50, "{starts}");
    assert!(brought_back > 3, "{brought_back}");
    assert!(late > 3, "{late}");
    assert!(refused > 3, "{refused}");
    written
}

/// Before which message a page was asked for, with what was gone and what was under the messages then.
type Asked = (u64, BTreeSet<(u64, u64)>, Under);

/// How many put which emoji under a message, and whether the user is one of them.
type Under = BTreeMap<(u64, u64), BTreeMap<&'static str, (u32, bool)>>;

fn there_is(under: &Under, channel_id: u64, message: u64) -> Vec<Reaction> {
    let there = under.get(&(channel_id, message)).into_iter().flatten();
    let there = there.filter(|(_, (count, _))| *count > 0);
    let there = there.map(|(emoji, (count, mine))| Reaction {
        emoji: (*emoji).to_owned(),
        count: *count,
        mine: *mine,
    });
    there.collect()
}

/// What is still to be sent goes to the new ones and answers nothing there, and the names are asked
/// for anyway.
#[test]
fn nothing_stays_of_the_logs_from_before() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    assert_eq!(cache.log_id(), None);
    cache.apply(&Update::NewLog { log_id: [1; 16] });
    cache.set_channels(vec![channel(3), channel(4)]);
    cache.set_unsent(&[unsent(1, "bekler")]);
    for channel_id in [3, 4] {
        cache.apply(&resync(channel_id, 10));
        cache.apply(&event(channel_id, 11));
    }
    drop(cache);
    let mut cache = folder.open(&key(1));
    assert_eq!(cache.log_id(), Some([1; 16]));
    assert_eq!(cache.positions().collect::<Vec<_>>(), [(3, 11), (4, 11)]);
    // The same name once more changes nothing about it.
    cache.apply(&Update::NewLog { log_id: [1; 16] });
    assert_eq!(cache.unsent(), [unsent(1, "bekler")]);
    cache.apply(&resync(3, 11));
    cache.apply(&resync(4, 11));
    cache.apply(&reacted(12, 5, "a", 1, None));
    cache.apply(&deleted(4, 12, 5));
    assert_eq!((cache.reacted.len(), cache.deleted.len()), (1, 1));
    cache.apply(&Update::NewLog { log_id: [2; 16] });
    assert_eq!((cache.reacted.len(), cache.deleted.len()), (0, 0));
    let check = |cache: &Cache| {
        assert_eq!(cache.log_id(), Some([2; 16]));
        assert_eq!(cache.positions().count(), 0);
        assert_eq!(cache.channels().len(), 2);
        let mut message = unsent(1, "bekler");
        message.reply_to = 0;
        // The server's files may be others too.
        message.files[0].file_id = 0;
        assert_eq!(cache.unsent(), [message]);
    };
    check(&cache);
    drop(cache);
    check(&folder.open(&key(1)));
}

#[test]
fn a_file_that_was_cut_off_has_what_came_before() {
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    let mut states = vec![(file_length(&cache), state(&cache))];
    cache.set_channels(vec![channel(3)]);
    states.push((file_length(&cache), state(&cache)));
    cache.apply(&resync(3, 5));
    states.push((file_length(&cache), state(&cache)));
    cache.apply(&event(3, 6));
    states.push((file_length(&cache), state(&cache)));
    cache.set_unsent(&[unsent(1, "a")]);
    states.push((file_length(&cache), state(&cache)));
    drop(cache);
    let path = folder.file(&key);
    let whole = fs::read(&path).expect("it is there");
    assert_eq!(states.last().expect("one").0, whole.len() as u64);
    for end in 0..=whole.len() {
        fs::write(&path, &whole[..end]).expect("written");
        let mut cache = folder.open(&key);
        let there = states.iter().rfind(|(length, _)| *length <= end as u64);
        let there = there.map(|(_, state)| state.clone()).unwrap_or_default();
        assert!(state(&cache) == there, "{end}");
        if end % 7 != 0 {
            continue;
        }
        // It goes on from there.
        cache.apply(&resync(9, 1));
        let before = state(&cache);
        drop(cache);
        assert!(state(&folder.open(&key)) == before, "{end}");
    }
    // One that is damaged ends there too, wherever that is.
    for place in (0..whole.len()).step_by(3) {
        let mut damaged = whole.clone();
        damaged[place] ^= 1;
        fs::write(&path, &damaged).expect("written");
        let there = states.iter().rfind(|(length, _)| *length <= place as u64);
        let there = there.map(|(_, state)| state.clone()).unwrap_or_default();
        assert!(state(&folder.open(&key)) == there, "{place}");
    }
}

#[test]
fn nobody_reads_it_without_the_key() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.set_channels(vec![channel(3)]);
    cache.apply(&resync(3, 0));
    cache.apply(&event(3, 1));
    drop(cache);
    let path = folder.file(&key(1));
    let bytes = fs::read(&path).expect("it is there");
    for text in ["text 1", "channel 3"] {
        assert!(
            !bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        );
    }
    // Under another key it is nothing, and is in the way of nobody.
    let other = folder.file(&key(2));
    fs::create_dir_all(other.parent().expect("a folder")).expect("made");
    fs::write(&other, &bytes).expect("written");
    let cache = folder.open(&key(2));
    assert_eq!(state(&cache), State::default());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| fs::metadata(path).expect("there").permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().expect("a folder")), 0o700);
    }
}

/// The same content twice does not look the same: neither the key nor a nonce comes again.
#[test]
fn nothing_is_sealed_the_same_way_twice() {
    let folder = Folder::new();
    let key = key(1);
    let mut sealed = Vec::new();
    let path = folder.file(&key);
    drop(folder.open(&key));
    let empty = fs::read(&path).expect("it is there");
    for _ in 0..3 {
        // As after a crash that lost the last record.
        fs::write(&path, &empty).expect("written");
        let mut cache = folder.open(&key);
        cache.set_channels(vec![channel(3)]);
        drop(cache);
        let bytes = fs::read(&path).expect("it is there");
        assert_eq!(bytes[..empty.len()], empty);
        sealed.push(bytes[empty.len()..].to_vec());
    }
    assert!(sealed[0] != sealed[1] && sealed[1] != sealed[2] && sealed[0] != sealed[2]);
    let nonce = |bytes: &[u8]| bytes[4..12].to_vec();
    assert_ne!(nonce(&sealed[0]), nonce(&sealed[1]));
    // Nor does it while the file stays open, where only the place is another one.
    let mut cache = folder.open(&key);
    let mut ends = vec![file_length(&cache)];
    for list in [vec![channel(8)], vec![channel(9)], vec![channel(8)]] {
        cache.set_channels(list);
        ends.push(file_length(&cache));
    }
    drop(cache);
    let bytes = fs::read(&path).expect("it is there");
    let sealed = |number: usize| {
        let place = |end: u64| usize::try_from(end).expect("it is short");
        let record = &bytes[place(ends[number])..place(ends[number + 1])];
        // Without the tag, which depends on the one before.
        record[12..record.len() - 16].to_vec()
    };
    assert_eq!(sealed(0).len(), sealed(2).len());
    assert_ne!(sealed(0), sealed(2));
}

#[test]
fn only_one_app_has_it() {
    let folder = Folder::new();
    let cache = folder.open(&key(1));
    let second = Cache::open(&folder.0, &key(1));
    assert!(matches!(second, Err(Error::InUse)), "{second:?}");
    folder.open(&key(2));
    // What is open is not swept away.
    folder.open(&key(3)).sweep().expect("swept");
    assert!(folder.file(&key(1)).exists());
    assert!(!folder.file(&key(2)).exists());
    drop(cache);
    folder.open(&key(1));
}

#[test]
fn only_one_app_has_a_session() {
    let folder = Folder::new();
    let first = OnlyApp::new(&folder.0).expect("the first one");
    assert!(matches!(OnlyApp::new(&folder.0), Err(Error::InUse)));
    // Its file is none of those that are swept away.
    folder.open(&key(1)).sweep().expect("swept");
    drop(first);
    OnlyApp::new(&folder.0).expect("the next one");
}

#[test]
fn the_end_of_the_session_leaves_nothing() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.set_channels(vec![channel(3)]);
    cache.apply(&resync(3, 1));
    cache.set_unsent(&[unsent(1, "a")]);
    cache.clear().expect("cleared");
    assert_eq!(state(&cache), State::default());
    assert!(!cache.is_kept());
    assert_eq!(folder.content(), [""; 0]);
    // It goes on in memory, and has nothing more to clear.
    cache.apply(&resync(3, 1));
    cache.clear().expect("cleared");
    assert_eq!(folder.content(), [""; 0]);
}

#[test]
fn what_others_left_behind_is_swept_away() {
    let folder = Folder::new();
    Cache::in_memory().sweep().expect("nothing to do");
    drop((folder.open(&key(1)), folder.open(&key(2))));
    // Nothing that is not its own.
    fs::create_dir(folder.0.join("settings")).expect("made");
    fs::write(folder.0.join("0".repeat(32)), "a file").expect("written");
    let mut cache = folder.open(&key(1));
    cache.sweep().expect("swept");
    assert!(folder.file(&key(1)).exists());
    assert!(!folder.file(&key(2)).parent().expect("a folder").exists());
    cache.clear().expect("cleared");
    let left = [OsString::from("0".repeat(32)), "settings".into()];
    assert_eq!(folder.content(), left);
}

/// Such as when the disk is full. Here one record is longer than any may be.
#[test]
fn it_goes_on_without_a_file_that_cannot_be_written() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.apply(&resync(3, 0));
    cache.set_unsent(&[unsent(1, &"x".repeat(17 << 20))]);
    assert!(!cache.is_kept());
    cache.apply(&event(3, 1));
    assert_eq!(sequences(&cache, 3), [1]);
    assert_eq!(cache.unsent().len(), 1);
    // The session is in use all the same.
    let second = Cache::open(&folder.0, &key(1));
    assert!(matches!(second, Err(Error::InUse)), "{second:?}");
    // What is old is not taken for new at the next start.
    assert!(!folder.file(&key(1)).exists());
    drop(cache);
    assert_eq!(state(&folder.open(&key(1))), State::default());
}

/// Older messages are at their place, though the file still has some of them.
#[test]
fn older_messages_come_back_after_the_memory_dropped_them() {
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    cache.apply(&resync(3, 0));
    cache.show(Some(3));
    for sequence in 1..=510 {
        cache.apply(&event(3, sequence));
    }
    drop(cache);
    fs::create_dir(folder.file(&key).with_extension("new")).expect("made");
    let mut cache = folder.open(&key);
    assert!(sequences(&cache, 3).into_iter().eq(11..=510));
    assert_eq!(cache.add_older(3, 11, &page(11, 5)), Added::All);
    let before = state(&cache);
    assert!(sequences(&cache, 3).into_iter().eq(6..=510));
    drop(cache);
    let mut cache = folder.open(&key);
    assert!(sequences(&cache, 3).into_iter().eq(11..=510));
    assert_eq!(cache.add_older(3, 11, &page(11, 5)), Added::All);
    assert_eq!(state(&cache), before);
}

/// Nothing builds upon a record that cannot be read, and what is added later takes its place.
#[test]
fn a_record_that_cannot_be_read_ends_the_file() {
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    cache.apply(&resync(3, 0));
    let before = state(&cache);
    let file = cache.file.as_mut().expect("it has a folder");
    let journal = file.journal.as_mut().expect("it is kept");
    journal.add(&[0xff; 9], false).expect("added");
    cache.apply(&event(3, 1));
    drop(cache);
    let mut cache = folder.open(&key);
    assert_eq!(state(&cache), before);
    cache.apply(&event(3, 1));
    cache.apply(&event(3, 2));
    drop(cache);
    assert_eq!(sequences(&folder.open(&key), 3), [1, 2]);
}

#[test]
fn a_file_that_could_not_be_made_leaves_nothing() {
    let folder = Folder::new();
    let key = key(1);
    drop(folder.open(&key));
    let path = folder.file(&key);
    let before = fs::read(&path).expect("it is there");
    let long = std::iter::once(vec![0; 17 << 20]);
    assert!(Journal::create(&path, &key, long).is_err());
    assert!(!path.with_extension("new").exists());
    assert_eq!(fs::read(&path).expect("it is there"), before);
}

/// Signing out does not wait for another app before the messages are gone.
#[test]
fn the_file_goes_before_the_folder_can() {
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    let path = folder.file(&key);
    let other = alone(&folder.0).expect("locked");
    std::thread::scope(|scope| {
        let clearing = scope.spawn(|| cache.clear());
        let until = Instant::now() + Duration::from_secs(10);
        while path.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let is_gone = !path.exists();
        drop(other);
        clearing.join().expect("no panic").expect("cleared");
        assert!(is_gone);
    });
}

/// One app may open while another one deletes what was left behind.
#[test]
fn sweeping_takes_nothing_from_one_that_opens() {
    let folder = Folder::new();
    std::thread::scope(|scope| {
        let sweeping = scope.spawn(|| {
            let cache = folder.open(&key(1));
            for _ in 0..200 {
                cache.sweep().expect("swept");
            }
        });
        while !sweeping.is_finished() {
            let cache = folder.open(&key(2));
            assert!(cache.is_kept());
            assert!(folder.file(&key(2)).exists());
        }
    });
}

/// Nor is anything lost if only the space for a second file is missing. Here a folder is in its
/// place.
#[test]
fn the_file_goes_on_if_it_cannot_be_written_anew() {
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    let new = folder.file(&key).with_extension("new");
    fs::create_dir(&new).expect("made");
    cache.apply(&resync(3, 0));
    for sequence in 1..=1200 {
        cache.apply(&event(3, sequence));
    }
    cache.set_unsent(&[unsent(1, "a")]);
    assert!(cache.is_kept());
    let before = state(&cache);
    drop(cache);
    // Also at the start, and when its end is damaged besides.
    let path = folder.file(&key);
    let mut bytes = fs::read(&path).expect("it is there");
    bytes.extend_from_slice(b"half a record");
    fs::write(&path, &bytes).expect("written");
    let cache = folder.open(&key);
    assert!(cache.is_kept());
    assert_eq!(cache.unsent(), [unsent(1, "a")]);
    assert_eq!(sequences(&cache, 3).last(), Some(&1200));
    assert_eq!(state(&cache).0, before.0);
    // It is written anew as soon as that is possible, at a start too.
    let long = file_length(&cache);
    drop(cache);
    fs::remove_dir(&new).expect("removed");
    let mut cache = folder.open(&key);
    assert!(file_length(&cache) < long / 2);
    let long = file_length(&cache) * 5 / 2 + ROOM;
    for sequence in 1201..=3000 {
        cache.apply(&event(3, sequence));
    }
    assert!(file_length(&cache) < long);
    let before = state(&cache);
    drop(cache);
    let cache = folder.open(&key);
    assert_eq!(cache.unsent, before.2);
    assert_eq!(sequences(&cache, 3).last(), Some(&3000));
}

/// Such as one that looks for viruses. It keeps the file from being replaced and deleted.
#[cfg(windows)]
#[test]
fn another_program_may_have_the_file_open() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const READ_AND_WRITE: u32 = 1 | 2;
    let folder = Folder::new();
    let key = key(1);
    let mut cache = folder.open(&key);
    let path = folder.file(&key);
    let mut options = fs::OpenOptions::new();
    let other = options.read(true).share_mode(READ_AND_WRITE).open(&path);
    cache.apply(&resync(3, 0));
    for sequence in 1..=1200 {
        cache.apply(&event(3, sequence));
    }
    assert!(cache.is_kept());
    cache.set_unsent(&[unsent(1, "a")]);
    drop(cache);
    let mut cache = folder.open(&key);
    assert_eq!(cache.unsent(), [unsent(1, "a")]);
    // What the user takes back does not come again, even if the file stays.
    cache.set_unsent(&[unsent(2, &"x".repeat(17 << 20))]);
    assert!(!cache.is_kept());
    assert_eq!(fs::metadata(&path).expect("it is there").len(), 0);
    drop((cache, other));
    assert_eq!(state(&folder.open(&key)), State::default());
}

/// After a file was written anew, a channel is in several records.
#[test]
fn damage_in_between_leaves_no_gap() {
    let folder = Folder::new();
    let key = key(1);
    drop(folder.open(&key));
    let mut cache = Cache::in_memory();
    cache.set_channels(vec![channel(3)]);
    cache.apply(&resync(3, 7));
    for sequence in 8..=457 {
        cache.apply(&event(3, sequence));
    }
    cache.set_unsent(&[unsent(1, "a")]);
    let path = folder.file(&key);
    let length = Journal::create(&path, &key, cache.records())
        .expect("made")
        .length;
    let whole = fs::read(&path).expect("it is there");
    assert_eq!(whole.len() as u64, length);
    assert_eq!(state(&folder.open(&key)), state(&cache));
    let mut ends = std::collections::BTreeSet::new();
    for place in (HEAD..whole.len()).step_by(151) {
        let mut damaged = whole.clone();
        damaged[place] ^= 1;
        for bytes in [&whole[..place], &damaged] {
            fs::write(&path, bytes).expect("written");
            let cache = folder.open(&key);
            // What nobody else has comes first.
            assert_eq!(cache.unsent().is_empty(), place < HEAD + 100, "{place}");
            let Some(timeline) = cache.timeline(3) else {
                continue;
            };
            let all: Vec<_> = (8..=timeline.position).collect();
            assert_eq!(sequences(&cache, 3), all, "{place}");
            assert_eq!(timeline.older(), Some(8));
            ends.insert(timeline.position);
        }
    }
    assert!(ends.iter().eq(&[107, 207, 307, 407]), "{ends:?}");
}

/// Records of one copy of the file do not fit into another one, though the key is the same.
#[test]
fn a_record_fits_only_after_the_one_before_it() {
    let folder = Folder::new();
    let key = key(1);
    let path = folder.file(&key);
    let mut cache = folder.open(&key);
    cache.apply(&resync(3, 0));
    drop(cache);
    let start = fs::read(&path).expect("it is there");
    let mut copies = [1, 2].map(|channel_id| {
        fs::write(&path, &start).expect("written");
        let mut cache = folder.open(&key);
        cache.apply(&resync(channel_id, 5));
        let end = usize::try_from(file_length(&cache)).expect("it is short");
        cache.apply(&event(3, 1));
        drop(cache);
        (fs::read(&path).expect("it is there"), end)
    });
    let (other, from) = copies[1].clone();
    let (first, end) = &mut copies[0];
    first.truncate(*end);
    first.extend_from_slice(&other[from..]);
    fs::write(&path, first).expect("written");
    let cache = folder.open(&key);
    assert!(cache.positions().eq([(1, 5), (3, 0)]));
}

#[test]
fn a_channel_that_is_gone_is_told_once() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.set_channels((1..=100).map(channel).collect());
    let length = file_length(&cache);
    cache.apply(&Update::Gone { channel_id: 500 });
    assert_eq!(file_length(&cache), length, "nothing changed");
    // It was in the list only.
    cache.apply(&Update::Gone { channel_id: 7 });
    let added = file_length(&cache) - length;
    assert!(added < 50, "not the whole list: {added}");
    drop(cache);
    let cache = folder.open(&key(1));
    assert!(
        cache
            .channels()
            .iter()
            .map(|c| c.id)
            .eq((1..=6).chain(8..=100))
    );
}

/// Only what moves is written, however much waits behind it.
#[test]
fn a_message_that_is_sent_again_moves_alone() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    let mut all: Vec<_> = (0..200).map(|n| unsent(n, &"x".repeat(1000))).collect();
    cache.set_unsent(&all);
    let length = file_length(&cache);
    let mut first = all.remove(0);
    first.refused = Some(ErrorCode::INVALID);
    all.push(first);
    all[70].refused = Some(ErrorCode::TOO_LONG);
    cache.set_unsent(&all);
    let added = file_length(&cache) - length;
    assert!((2000..3000).contains(&added), "{added}");
    drop(cache);
    assert_eq!(folder.open(&key(1)).unsent(), all);
}

#[test]
fn older_messages_have_to_fit() {
    let mut cache = Cache::in_memory();
    assert!(!cache.is_kept());
    assert_eq!(
        cache.add_older(3, 8, &page(8, 2)),
        Added::DoesNotFit,
        "nothing is known"
    );
    cache.apply(&resync(3, 7));
    let wrong = [
        page(7, 2),
        page(9, 2),
        Messages {
            messages: Vec::new(),
            more: true,
        },
        Messages {
            messages: vec![message(6), message(7)],
            more: true,
        },
        Messages {
            messages: vec![message(0)],
            more: false,
        },
    ];
    assert_eq!(
        cache.add_older(3, 7, &wrong[0]),
        Added::DoesNotFit,
        "for something else"
    );
    for page in &wrong[1..] {
        assert_eq!(
            cache.add_older(3, 8, page),
            Added::DoesNotFit,
            "{:?}",
            page.more
        );
    }
    assert_eq!(sequences(&cache, 3), [0; 0]);
    assert_eq!(cache.add_older(3, 8, &page(8, 5)), Added::All);
    assert_eq!(
        cache.add_older(3, 8, &page(8, 5)),
        Added::DoesNotFit,
        "it is there already"
    );
    assert_eq!(sequences(&cache, 3), [3, 4, 5, 6, 7]);
    assert_eq!(cache.add_older(3, 3, &page(3, 5)), Added::All);
    let timeline = cache.timeline(3).expect("it is known");
    assert_eq!(timeline.older(), None);
    assert_eq!(timeline.left_out_by, "");
    // What this version is not told of may be something that another one shows.
    cache.apply(&resync(3, 7));
    let mut holes = page(8, 7);
    holes.messages.remove(3);
    assert_eq!(cache.add_older(3, 8, &holes), Added::All);
    assert_eq!(sequences(&cache, 3), [1, 2, 3, 5, 6, 7]);
    let timeline = cache.timeline(3).expect("it is known");
    assert_eq!(timeline.left_out_by, VERSION);
    // A server may say anything.
    cache.apply(&resync(3, u64::MAX));
    let timeline = cache.timeline(3).expect("it is known");
    assert_eq!(timeline.older(), Some(u64::MAX));
}

#[test]
fn only_so_much_is_kept() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 0));
    cache.apply(&resync(4, 0));
    cache.show(Some(4));
    for sequence in 1..=1000 {
        cache.apply(&event(3, sequence));
        cache.apply(&event(4, sequence));
    }
    let length = |cache: &Cache, channel_id| sequences(cache, channel_id).len();
    assert!((OF_ONE..OF_ONE + IN_A_RECORD).contains(&length(&cache, 3)));
    assert_eq!(length(&cache, 4), 1000);
    cache.show(Some(4));
    assert_eq!(length(&cache, 4), 1000);
    cache.show(None);
    assert_eq!(length(&cache, 4), OF_ONE);
    let older = cache.timeline(4).expect("it is known").older();
    assert_eq!(older, Some(1001 - OF_ONE as u64));

    let most = |messages, text| Most { messages, text };
    let timeline = &cache.timelines[&4];
    let text = |of: HistoryMessage| {
        let files = of
            .files
            .iter()
            .map(|file| size_of_val(file) + file.name.len());
        let reactions = of
            .reactions
            .iter()
            .map(|one| size_of_val(one) + one.emoji.len());
        let who = of.author_name.len() + of.send_id.len();
        of.content.len() + who + files.chain(reactions).sum::<usize>()
    };
    let last_two = text(message(999)) + text(message(1000));
    assert!(last_two > text(message(999)) + message(1000).content.len());
    assert_eq!(timeline.too_many(most(10, usize::MAX)), OF_ONE - 10);
    assert_eq!(timeline.too_many(most(10, last_two)), OF_ONE - 2);
    assert_eq!(timeline.too_many(most(10, last_two - 1)), OF_ONE - 1);
    assert_eq!(timeline.too_many(most(0, 0)), OF_ONE);
    assert_eq!(Timeline::default().too_many(most(0, 0)), 0);
}

/// Writing the file anew drops what is too much, but not of the channel that the user looks at.
#[test]
fn the_shown_channel_stays_whole_when_the_file_is_written_anew() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.apply(&resync(3, 0));
    cache.apply(&resync(4, 0));
    cache.show(Some(4));
    for sequence in 1..=OF_ONE as u64 + 50 {
        for channel_id in [4, 3] {
            let mut event = event(channel_id, sequence);
            if let Update::Message { message, .. } = &mut event {
                message.files.clear();
            }
            cache.apply(&event);
        }
    }
    assert_eq!(
        sequences(&cache, 3).len(),
        OF_ONE + 50,
        "not a round number"
    );
    let mut length = file_length(&cache);
    for number in 0.. {
        cache.set_channels(vec![channel(number)]);
        let now = file_length(&cache);
        if now < length {
            break;
        }
        length = now;
    }
    assert_eq!(sequences(&cache, 3).len(), OF_ONE);
    assert_eq!(sequences(&cache, 4).len(), OF_ONE + 50);
    // The file has as much as the memory, and at the next start nobody looks at one yet.
    let first = |cache: &Cache| sequences(cache, 4)[0];
    assert_eq!(first(&cache), 1);
    drop(cache);
    assert_eq!(first(&folder.open(&key(1))), 51);
}

/// Also without a file, whose rewriting would drop what is too much.
#[test]
fn many_channels_have_less_each() {
    let mut cache = Cache::in_memory();
    let channels = 4 * (OF_ALL / OF_ONE) as u64;
    for channel_id in 1..=channels {
        cache.apply(&resync(channel_id, 0));
    }
    for sequence in 1..=OF_ONE as u64 {
        cache.apply(&event(1, sequence));
    }
    assert_eq!(sequences(&cache, 1).len(), OF_ONE / 4);
}

/// An event that this version left out may be one that the next version shows.
#[test]
fn another_version_loads_anew_what_this_one_left_out() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    for channel_id in [3, 4] {
        cache.apply(&resync(channel_id, 0));
        cache.apply(&event(channel_id, 1));
    }
    cache.apply(&Update::Unknown {
        channel_id: 3,
        sequence: 2,
    });
    let left_out_by = |cache: &Cache, channel_id| cache.timelines[&channel_id].left_out_by.clone();
    assert_eq!(left_out_by(&cache, 3), VERSION);
    assert_eq!(left_out_by(&cache, 4), "");
    drop(cache);
    let mut cache = folder.open(&key(1));
    assert!(cache.positions().eq([(3, 2), (4, 1)]), "it is the same one");
    assert_eq!(left_out_by(&cache, 3), VERSION);
    let timeline = cache.timelines.get_mut(&3).expect("it is known");
    timeline.left_out_by = "0.0.0".to_owned();
    let record = timeline.record(3, false, Vec::new());
    cache.keep(&record, false);
    drop(cache);
    for _ in 0..2 {
        assert!(folder.open(&key(1)).positions().eq([(4, 1)]));
    }
}

/// A version that does not know files would leave them out when it writes the file anew.
#[test]
fn another_version_loads_messages_with_files_anew() {
    let file = duydas_proto::v1::File {
        id: 1,
        name: "a".to_owned(),
        bytes: 1,
    };
    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 0));
    cache.apply(&event(3, 1));
    assert_eq!(cache.timelines[&3].left_out_by, "");
    let mut with = event(3, 2);
    if let Update::Message { message, .. } = &mut with {
        message.files.push(file.clone());
    }
    cache.apply(&with);
    assert_eq!(cache.timelines[&3].left_out_by, VERSION);

    let mut cache = Cache::in_memory();
    cache.apply(&resync(3, 5));
    let mut page = page(6, 5);
    page.messages[2].files = vec![file];
    assert_eq!(cache.add_older(3, 6, &page), Added::All);
    assert_eq!(cache.timelines[&3].left_out_by, VERSION);
}

/// What goes through the outbox comes back from the disk as it was.
#[test]
fn it_keeps_the_outbox() {
    let folder = Folder::new();
    let outbox = Outbox::default();
    let mut cache = folder.open(&key(1));
    for content in ["a", "b", "c"] {
        outbox.add(3, content.to_owned()).expect("random");
        cache.keep_unsent(&outbox);
    }
    outbox.remove(&outbox.messages()[1].send_id);
    cache.keep_unsent(&outbox);
    let length = file_length(&cache);
    cache.keep_unsent(&outbox);
    assert_eq!(file_length(&cache), length, "nothing changed");
    drop(cache);
    let kept = Outbox::new(folder.open(&key(1)).unsent().iter().cloned());
    assert_eq!(kept.messages(), outbox.messages());
}

#[test]
fn the_folder_is_the_users_own() {
    let absolute = std::env::temp_dir();
    let all = |_: &str| Some(absolute.clone().into_os_string());
    let found = folder_from(all).expect("one");
    assert!(found.starts_with(&absolute) && found != absolute);
    assert_eq!(folder_from(|_| None), None);
    assert_eq!(folder_from(|_| Some("relative".into())), None);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = |name: &str| (name == "HOME").then(|| "/home/ada".into());
        let expected = Path::new("/home/ada/.local/share/duydas");
        assert_eq!(folder_from(home).as_deref(), Some(expected));
    }
}

/// A channel that is never left does not grow for ever. What went comes from the server again.
#[test]
fn a_shown_channel_drops_older_messages_after_very_many_new_ones() {
    let folder = Folder::new();
    let mut cache = folder.open(&key(1));
    cache.apply(&resync(4, 3000));
    cache.show(Some(4));
    // Whoever reads older messages keeps them, however many they are.
    for before in (501..=3001).rev().step_by(100) {
        assert_eq!(cache.add_older(4, before, &page(before, 100)), Added::All);
    }
    let many = OF_SHOWN.messages as u64;
    for sequence in 3001..3000 + many {
        cache.apply(&event(4, sequence));
    }
    assert_eq!(sequences(&cache, 4)[0], 401);
    // A reaction or a deletion drops nothing, as only a message tells the interface of that.
    cache.apply(&deleted(4, 3000 + many, 3001));
    assert_eq!(sequences(&cache, 4)[0], 401);
    cache.apply(&event(4, 3001 + many));
    let all = sequences(&cache, 4);
    assert_eq!(all.len(), OF_SHOWN.messages);
    let first = all[0];
    let timeline = cache.timeline(4).expect("it is known");
    assert_eq!(timeline.older(), Some(first));
    assert!(timeline.messages.capacity() <= 2 * all.len());
    assert_eq!(cache.add_older(4, 401, &page(401, 100)), Added::DoesNotFit);
    assert_eq!(cache.add_older(4, first, &page(first, 100)), Added::All);
    assert_eq!(sequences(&cache, 4)[0], first - 100);
    // It counts from there on, and from the start if the user comes back.
    cache.apply(&event(4, 3002 + many));
    assert_eq!(sequences(&cache, 4)[0], first - 100);
    assert_eq!(cache.came_here.messages, 1);
    cache.show(Some(4));
    assert_eq!(cache.came_here.messages, 1);
    cache.show(None);
    cache.show(Some(4));
    assert_eq!(cache.came_here.messages, 0);
    let before = state(&cache);
    drop(cache);
    assert_eq!(state(&folder.open(&key(1))), before);
}

#[test]
fn a_shown_channel_drops_older_messages_after_very_much_text() {
    let mut cache = Cache::in_memory();
    cache.apply(&resync(4, 0));
    cache.show(Some(4));
    let long = |sequence| {
        let mut event = event(4, sequence);
        if let Update::Message { message, .. } = &mut event {
            message.content = "a".repeat(1 << 20);
        }
        event
    };
    let most = (OF_SHOWN.text >> 20) as u64;
    (1..most).for_each(|sequence| cache.apply(&long(sequence)));
    assert_eq!(sequences(&cache, 4).len() as u64, most - 1);
    cache.apply(&long(most));
    // With the names it is a bit more than that.
    assert_eq!(sequences(&cache, 4), (2..=most).collect::<Vec<_>>());
}

#[test]
fn nothing_of_it_is_shown() {
    let folder = Folder::new();
    let mut cache = folder.open(&Key::from_bytes([0xab; 32]));
    cache.apply(&resync(3, 0));
    cache.apply(&event(3, 1));
    cache.set_channels(vec![channel(3)]);
    cache.set_unsent(&[unsent(1, "hidden")]);
    let shown = format!("{cache:?} {:?}", Key::from_bytes([0xab; 32]));
    for secret in ["text", "hidden", "channel 3", "abab", "171"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}
