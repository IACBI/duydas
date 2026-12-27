//! What came while the user was not in the window, which the system tells them: one notice for all of
//! it, until they come back.

use std::time::{Duration, Instant};

use duydas_i18n::{Key, Localizer, args};
use duydas_toolkit::Notice;

use crate::settings::Notices as Shown;

/// After a notice with a sound, for how long the next ones have none.
const PAUSE: Duration = Duration::from_secs(10);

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

#[derive(Debug, Default)]
pub(super) struct Notices {
    /// The window has the keyboard.
    is_focused: bool,
    /// What the notice says. An answer to the user makes room only for another one.
    told: Option<Item>,
    /// How many messages there are, with that one.
    count: u32,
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
        self.told = None;
        std::mem::take(&mut self.count) > 0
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
        self.count = self.count.saturating_add(1);
        let is_kept = self.told.as_ref().is_some_and(|told| told.is_answer) && !item.is_answer;
        if !is_kept {
            self.leads_to = Some(item.channel_id);
            self.told = Some(item);
        }
        true
    }

    /// Nobody can read what `is_gone` says any more. Says whether the notice changes with that.
    pub(super) fn take_back(&mut self, is_gone: impl Fn(&Item) -> bool) -> bool {
        if !self.told.as_ref().is_some_and(is_gone) {
            return false;
        }
        (self.told, self.leads_to) = (None, None);
        self.count = self.count.saturating_sub(1);
        true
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
    pub(super) fn notice(&self, l: &Localizer, shown: Shown, is_quiet: bool) -> Option<Notice> {
        if self.count == 0 || shown == Shown::Nothing {
            return None;
        }
        let count = i64::from(self.count);
        let count_text = l.format_integer(count);
        let new = l.tr_args(
            Key::NoticeCount,
            &args!(count = count, countText = count_text),
        );
        let told = self.told.as_ref().filter(|_| shown == Shown::Text);
        let (title, text) = told.map_or_else(
            || (l.tr(Key::AppName), new.clone()),
            |item| {
                let text = if self.count > 1 {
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
            count: self.count,
            is_quiet,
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
