//! What came while the user was not in the window, which the system tells them: one notice for all of
//! it, until they come back.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use duydas_i18n::{Key, Localizer, args};
use duydas_toolkit::Notice;

use crate::settings::Notices as Shown;

/// After a notice with a sound, for how long the next ones have none.
const PAUSE: Duration = Duration::from_secs(10);

/// So many messages are remembered, in case the last ones are deleted.
const REMEMBERED: usize = 100;

/// A message as a notice tells of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Item {
    pub(super) channel_id: u64,
    pub(super) sequence: u64,
    pub(super) author: String,
    /// `None` if nobody knows its name yet.
    pub(super) channel: Option<String>,
    pub(super) start: String,
    /// It answers one of the user's.
    pub(super) is_answer: bool,
}

/// What is another in a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Message,
    /// Only how many there are.
    Count,
}

#[derive(Debug, Default)]
pub(super) struct Notices {
    /// The window has the keyboard.
    is_focused: bool,
    /// What came, the newest last.
    items: VecDeque<Item>,
    /// How many messages came that are not in `items` any more.
    more: u32,
    /// When a notice last made a sound.
    sounded: Option<Instant>,
    /// The channel of the last notice, for as long as the user can still have chosen that.
    leads_to: Option<u64>,
}

impl Notices {
    /// Whether the notice is to go, as the user is here.
    pub(super) fn focus(&mut self, is_focused: bool) -> bool {
        self.is_focused = is_focused;
        is_focused && self.forget()
    }

    /// Whether there was one. The user may have chosen it just now.
    fn forget(&mut self) -> bool {
        let there_was = self.is_there();
        self.items.clear();
        self.more = 0;
        there_was
    }

    pub(super) fn is_there(&self) -> bool {
        self.count() > 0
    }

    /// Nobody is signed in any more, or the messages are others. Says whether the notice is to go.
    pub(super) fn clear(&mut self) -> bool {
        self.leads_to = None;
        self.forget()
    }

    /// Someone else wrote. Says whether the user is to be told of it.
    pub(super) fn arrived(&mut self, item: Item) -> bool {
        if self.is_focused {
            return false;
        }
        self.items.push_back(item);
        if self.items.len() > REMEMBERED {
            // Not the one that the notice shows.
            self.items.remove(usize::from(self.told() == Some(0)));
            self.more = self.more.saturating_add(1);
        }
        self.lead();
        true
    }

    /// Which one the notice shows: the newest answer to the user, or else the newest of all.
    fn told(&self) -> Option<usize> {
        let answer = self.items.iter().rposition(|item| item.is_answer);
        answer.or(self.items.len().checked_sub(1))
    }

    fn count(&self) -> u32 {
        let items = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        self.more.saturating_add(items)
    }

    fn lead(&mut self) {
        self.leads_to = self.told().map(|at| self.items[at].channel_id);
    }

    /// Nobody can read those that `is_gone` says any more. Says what changes in the notice with that.
    pub(super) fn take_back(&mut self, is_gone: impl Fn(&Item) -> bool) -> Option<Change> {
        let before = self.items.len();
        let is_other = self.told().is_some_and(|at| is_gone(&self.items[at]));
        self.items.retain(|item| !is_gone(item));
        if is_other {
            self.lead();
            return Some(Change::Message);
        }
        (self.items.len() < before).then_some(Change::Count)
    }

    /// The channel that the last notice was about, if the user can go there.
    pub(super) fn take_lead(&mut self) -> Option<u64> {
        self.leads_to.take()
    }

    /// Whether a notice at that time makes no sound. If it does, the next ones do not.
    pub(super) fn is_quiet(&mut self, now: Instant) -> bool {
        let is_quiet = self
            .sounded
            .is_some_and(|last| now.saturating_duration_since(last) < PAUSE);
        if !is_quiet {
            self.sounded = Some(now);
        }
        is_quiet
    }

    /// `None` if there is nothing to tell any more.
    pub(super) fn notice(&self, l: &Localizer, shown: Shown) -> Option<Notice> {
        if !self.is_there() || shown == Shown::Nothing {
            return None;
        }
        let count = i64::from(self.count());
        let count_text = l.format_integer(count);
        let new = l.tr_args(
            Key::NoticeCount,
            &args!(count = count, countText = count_text),
        );
        let told = self.told().filter(|_| shown == Shown::Text);
        let (title, text) = told.map_or_else(
            || (l.tr(Key::AppName), new.clone()),
            |at| {
                let item = &self.items[at];
                let text = if self.count() > 1 {
                    format!("{}\n{new}", item.start)
                } else {
                    item.start.clone()
                };
                (title(l, item), text)
            },
        );
        Some(Notice {
            title,
            text,
            count: self.count(),
            is_quiet: true,
            is_only_count: false,
        })
    }
}

fn title(l: &Localizer, item: &Item) -> String {
    let author = item.author.as_str();
    match (&item.channel, item.is_answer) {
        (Some(channel), is_answer) => {
            let key = if is_answer {
                Key::NoticeAnswer
            } else {
                Key::NoticeMessage
            };
            l.tr_args(key, &args!(author = author, channel = channel.as_str()))
        }
        (None, _) => author.to_owned(),
    }
}
