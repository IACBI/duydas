//! What someone who is signed in sees: their channels, and the messages of one of them.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;

use duydas_client::attached::UploadId;
use duydas_client::outbox::SendId;
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_i18n::{Key, LocalTime, Localizer, args, local_time};
use duydas_proto::requests::{Channel, HistoryMessage};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    ButtonStyle, ContainerStyle, Jump, Space, button, column, container, horizontal_rule, row,
    text, text_editor, virtual_list, wrap,
};
use duydas_toolkit::{Alignment, Element, Length, Padding, Theme, Weight};
use duydas_ui::tokens::{radius, space, text as type_scale};

use super::Message as AppMessage;
use super::icons;
use super::initial;
use super::manage::{self, Page, Pages, Place, in_row, labelled};
use crate::backend::{
    Account, Command, Draft, Event, Manage, Offline, Pending, Private, Refusal, State, Unsaved,
};

mod calls;
pub(crate) use calls::Loudness;
pub(crate) mod files;
mod pictures;
mod reactions;
#[cfg(test)]
pub(super) use reactions::name as emoji_name;

/// So many lines more than one the composer has before it scrolls, so that a large paste cannot squeeze
/// the messages away, and fewer while the chosen files are above it.
const MORE_LINES: f32 = 9.0;
const MORE_LINES_WITH_FILES: f32 = 4.0;

/// How tall a field with one line is, and with it the button beside it.
pub(super) const FIELD_HEIGHT: f32 = type_scale::BODY * 1.5 + 2.0 * space::MD;

/// The height of the buttons beside the title: with the same one for all, none moves when another
/// comes or goes.
const BESIDE_TITLE: f32 = 40.0;
/// How much of a message is above another one that answers it, in characters.
const LONGEST_QUOTE: usize = 80;
/// A channel's name with more characters is above the buttons and not beside them.
const LONGEST_BESIDE: usize = 30;
/// Longer lines of a message are hard to follow: about a hundred characters.
const WIDEST: f32 = 800.0;
/// The same above the composer, where the messages have to keep their room in a small window.
const LONGEST_ABOVE_COMPOSER: usize = 40;
const LONGEST_NAME_ABOVE_COMPOSER: usize = 16;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Show(u64),
    Edit(Action),
    Send,
    /// What is written next answers this message.
    Reply(u64),
    /// It answers none.
    NoReply,
    /// Goes to a message that is here.
    GoTo(u64),
    /// Leaves the search and shows this channel, at the message with this number if it is here.
    ShowAt(u64, u64),
    /// The message with the first number answers an older one with the second.
    LookUp(u64, u64),
    /// Opens or closes the choice of emoji below this message.
    Choose(u64),
    /// Takes one from there.
    Pick(u64, Emoji),
    /// Puts one under a message, or takes it back.
    React(u64, Emoji),
    /// The first message that is here has come into view.
    Older,
    Retry(SendId),
    Discard(SendId),
    /// The user wants to choose files for the message that they write.
    Attach,
    /// What came of that: none if they changed their mind, and `None` if there was no dialog.
    Chosen(Option<Private<Vec<PathBuf>>>),
    /// They dropped these on the window.
    Dropped(Private<Vec<PathBuf>>),
    Detach(UploadId),
    /// Saves the file with this number.
    Save(u64),
    StopSaving(u64),
    ShowInFolder(u64),
    Manage(manage::Message),
    /// Into the call of this channel.
    JoinCall(u64),
    /// Out of the call. If it is over already, the user has read why.
    LeaveCall,
    /// Turns the user's voice off, or on again.
    Mute,
    /// Opens or closes the list with how loud the user hears this person.
    ShowVolume(u64),
    /// They want to hear them this loud, in percent.
    Volume(u64, u16),
    /// Back to the messages.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Online,
    Offline(Offline),
}

/// Messages of one person that are less than this apart stand below one name.
const TOGETHER_MS: u64 = 5 * 60 * 1000;

/// Year, month and day.
type Day = (i32, u8, u8);

#[derive(Debug)]
pub(crate) enum Row {
    /// What is below it was written on that day. It is a row of its own, so that the messages stay
    /// where they are when it comes above one that is on the screen.
    Day {
        day: Day,
        /// The first message below it.
        sequence: u64,
    },
    Written(Written),
    Pending(Pending),
}

/// A message that the server has.
#[derive(Debug)]
pub(crate) struct Written {
    pub(crate) message: HistoryMessage,
    /// When it was written, as a clock here showed it.
    time: Option<LocalTime>,
    /// It goes on from the message above it, which says who wrote both.
    goes_on: bool,
}

impl From<HistoryMessage> for Written {
    fn from(message: HistoryMessage) -> Self {
        Self {
            time: local_time(message.created_at_ms),
            message,
            goes_on: false,
        }
    }
}

#[derive(Hash)]
enum RowKey {
    Day(u64),
    Written(u64),
    Pending(SendId),
}

impl Row {
    fn key(&self) -> RowKey {
        match self {
            Self::Day { sequence, .. } => RowKey::Day(*sequence),
            Self::Written(written) => RowKey::Written(written.message.sequence),
            Self::Pending(message) => RowKey::Pending(message.send_id),
        }
    }
}

/// An older message that another one answers.
#[derive(Debug)]
enum LookedUp {
    /// It is on its way.
    Asked,
    There(HistoryMessage),
    Gone,
}

/// The message that another one answers.
enum Answered<'a> {
    /// It is in the list.
    Here(&'a HistoryMessage),
    /// It is older than all in the list.
    Older(Option<&'a LookedUp>),
    /// It is deleted.
    Gone,
}

/// Something that happened without the user doing anything, or in place of what they wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Alert {
    NotTaken(Refusal),
    Left(String),
    /// The channel that the user made is shown.
    Opened(String),
    /// What is written next answers this message.
    Replying(u64),
    /// It is known by now what the message says that another one answers.
    LookedUp(u64),
    /// The user put it there, or took it back.
    Reacted(Emoji, bool),
    /// So many files go with the message that the user writes.
    Attached(usize),
    /// The message has to wait for its files.
    Attaching,
    NotChosen(files::NotChosen),
    /// The file with this name is saved, or why it is not.
    Saved(String, Option<Unsaved>),
    Call(calls::Told),
}

/// More channels than this have a list that makes only those in view, as making all of them with each
/// key and each move of the pointer takes too long.
const MOST_CHANNELS_AT_ONCE: usize = 100;

/// A row of that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    /// The channel with this id, and its place among them.
    Channel(u64, usize),
    Buttons,
}

pub(crate) struct Conversation {
    pub(crate) account: Account,
    status: Status,
    /// How many bytes a message may have, once the server said so.
    longest: Option<usize>,
    channels: Vec<Channel>,
    /// The rows of the list of very many channels, and how often they changed.
    side: Vec<Side>,
    side_revision: u64,
    has_long_side: bool,
    /// That of the last view. Several updates can come before the next one.
    had_long_side: Cell<bool>,
    /// This device or the server said which ones there are.
    is_known: bool,
    pub(crate) shown: Option<u64>,
    /// The messages of that channel with their dates, and then those of the user's that it has not
    /// yet.
    pub(crate) rows: Vec<Row>,
    /// The day of the last message here that has one.
    last_day: Option<Day>,
    /// There may be older ones, with smaller numbers than this. From there on none is missing.
    older: Option<u64>,
    /// Older ones are on their way.
    is_asking: bool,
    /// Of all channels.
    pending: Vec<Pending>,
    /// What the user began to write, for each channel.
    drafts: HashMap<u64, Content>,
    /// Which message that answers, for each channel.
    replies: HashMap<u64, u64>,
    /// Older messages of the channel that is shown.
    looked_up: HashMap<u64, LookedUp>,
    /// Below which message the user chooses an emoji.
    choosing: Option<u64>,
    reacting: Vec<reactions::Asked>,
    files: files::Files,
    pictures: pictures::Pictures,
    calls: calls::Calls,
    /// For the channel that is shown while there is none.
    nothing: Content,
    /// The last draft that could not be sent from here, where, and why.
    not_taken: Option<(u64, Refusal)>,
    /// The channel that was shown when the user was taken out of it, until another one is.
    left: Option<(u64, String)>,
    /// What a screen reader is still to be told.
    alerts: Vec<Alert>,
    /// Which of the refused messages it was told of.
    told: Vec<SendId>,
    /// Counts the changes to the rows.
    revision: u64,
    /// The first of the user's messages that wait goes on from the message above it.
    pending_goes_on: bool,
    /// Counts how often the list goes somewhere.
    jumps: u64,
    /// Counts how often the server had other logs than before.
    logs: u64,
    /// Where it goes, if not to its end.
    goes_to: Option<u64>,
    /// The same, once the messages of the channel are here.
    wanted: Option<u64>,
    /// Counts the channels that were shown. The keys go to the composer each time.
    visits: u64,
    /// What can be there in place of the messages.
    pages: Pages,
}

impl Conversation {
    pub(crate) fn new(account: Account) -> Self {
        Self {
            pages: Pages::new(account.server.clone()),
            account,
            status: Status::Connecting,
            longest: None,
            channels: Vec::new(),
            side: Vec::new(),
            side_revision: 0,
            has_long_side: false,
            had_long_side: Cell::new(false),
            is_known: false,
            shown: None,
            rows: Vec::new(),
            last_day: None,
            older: Some(u64::MAX),
            logs: 0,
            is_asking: false,
            pending: Vec::new(),
            drafts: HashMap::new(),
            replies: HashMap::new(),
            looked_up: HashMap::new(),
            choosing: None,
            reacting: Vec::new(),
            files: files::Files::default(),
            pictures: pictures::Pictures::default(),
            calls: calls::Calls::default(),
            nothing: Content::new(),
            not_taken: None,
            left: None,
            alerts: Vec::new(),
            told: Vec::new(),
            revision: 0,
            pending_goes_on: false,
            jumps: 0,
            goes_to: None,
            wanted: None,
            visits: 0,
        }
    }

    pub(crate) fn draft(&self) -> &Content {
        self.shown
            .and_then(|channel_id| self.drafts.get(&channel_id))
            .unwrap_or(&self.nothing)
    }

    /// How many messages the server does not have yet.
    pub(crate) fn unsent(&self) -> usize {
        let is_unsent = |message: &&Pending| !matches!(message.state, State::Written(_));
        self.pending.iter().filter(is_unsent).count()
    }

    /// Whether signing out loses something that nobody can bring back.
    pub(crate) fn would_lose(&self) -> bool {
        self.unsent() > 0 || self.has_recovery_codes()
    }

    pub(crate) fn may_have_new_password(&self) -> bool {
        self.pages.may_have_new_password()
    }

    /// Whether there are some that the user has not said to have saved.
    pub(crate) fn has_recovery_codes(&self) -> bool {
        self.pages.has_recovery_codes()
    }

    pub(crate) fn update(&mut self, message: Message) -> Option<Command> {
        self.settle_call_keys();
        match message {
            Message::Show(channel_id) => {
                self.close();
                self.wanted = None;
                self.show(Some(channel_id))
            }
            Message::Close => {
                if !self.pages.go_back() {
                    self.close();
                }
                None
            }
            Message::Manage(message) => {
                let place = Place {
                    shown: self.shown,
                    channels: &self.channels,
                };
                self.pages.update(message, place)
            }
            Message::Edit(action) => {
                self.not_taken = None;
                self.pages.keep_keys();
                if let Some(channel_id) = self.shown {
                    self.drafts.entry(channel_id).or_default().perform(action);
                }
                None
            }
            Message::Send => {
                self.wanted = None;
                self.send()
            }
            Message::Reply(sequence) => {
                let channel_id = self.shown?;
                self.written(sequence)?;
                self.replies.insert(channel_id, sequence);
                self.send_keys_to_composer();
                self.alerts.push(Alert::Replying(sequence));
                None
            }
            // The button that has the keys goes away.
            Message::NoReply => {
                self.replies.remove(&self.shown?);
                self.send_keys_to_composer();
                None
            }
            Message::GoTo(sequence) => {
                self.written(sequence)?;
                self.goes_to = Some(sequence);
                self.jumps += 1;
                self.pages.send_keys_to_message(sequence);
                None
            }
            Message::ShowAt(channel_id, sequence) => {
                self.close();
                self.wanted = Some(sequence);
                if self.shown == Some(channel_id) {
                    self.go_to_wanted();
                    return None;
                }
                self.show(Some(channel_id))
            }
            Message::LookUp(from, sequence) => {
                if self.looked_up.contains_key(&sequence) {
                    return None;
                }
                self.looked_up.insert(sequence, LookedUp::Asked);
                self.revision += 1;
                self.pages.send_keys_to_message(from);
                Some(Command::LookUp(sequence))
            }
            Message::Choose(sequence) => self.choose(sequence),
            Message::Pick(sequence, emoji) => self.pick(sequence, emoji),
            Message::React(sequence, emoji) => self.react(sequence, emoji),
            Message::Older => {
                let can_ask = self.older.is_some() && !self.is_asking && self.has_written();
                can_ask.then(|| {
                    self.is_asking = true;
                    Command::Older
                })
            }
            // The button that has the keys goes away.
            Message::Retry(send_id) => {
                self.send_keys_to_composer();
                Some(Command::Retry(send_id))
            }
            Message::Discard(send_id) => {
                self.send_keys_to_composer();
                Some(Command::Discard(send_id))
            }
            Message::Attach => {
                self.ask_for_files();
                None
            }
            Message::Chosen(paths) => self.chosen(paths.map(|paths| paths.0)),
            Message::Dropped(paths) => self.dropped(paths.0),
            Message::Detach(upload_id) => {
                self.detach(upload_id);
                None
            }
            Message::Save(file_id) => self.save(file_id),
            Message::StopSaving(file_id) => self.stop_saving(file_id),
            Message::ShowInFolder(file_id) => self.show_in_folder(file_id),
            Message::JoinCall(channel_id) => self.go_into_call(channel_id),
            Message::LeaveCall => self.leave_call(),
            Message::Mute => Some(self.mute()),
            Message::ShowVolume(user_id) => {
                self.show_volume(user_id);
                None
            }
            Message::Volume(user_id, percent) => self.set_volume(user_id, percent),
        }
    }

    /// An answer that is still on its way does not take them away from there.
    fn send_keys_to_composer(&mut self) {
        self.visits += 1;
        self.pages.keep_keys();
    }

    /// What had the keys goes away: they go to where the user does something else next.
    pub(crate) fn send_keys_back(&mut self) {
        if self.pages.page != Page::Messages {
            self.pages.send_keys_to_start();
        } else if self.shown.is_some() {
            self.send_keys_to_composer();
        } else {
            let first = self.channels.first().map(|channel| channel.id);
            self.pages.send_keys_to_channels(first);
        }
    }

    /// Brings the messages back, and the keys to the composer.
    fn close(&mut self) {
        if self.pages.page != Page::Messages {
            self.visits += 1;
            self.stop_choosing();
        }
        self.pages.close();
        self.stay();
        if self.shown.is_none() {
            let first = self.channels.first().map(|channel| channel.id);
            self.pages.send_keys_to_channels(first);
        }
    }

    /// The messages are on the screen again. Their list begins at its end then, and not at the last
    /// message that the user went to.
    pub(crate) fn stay(&mut self) {
        self.goes_to = None;
    }

    /// The list begins at the message that is wanted, if it is here. A channel that was not shown yet
    /// can be empty at first, and its messages come by themselves. Once there are some, the user may
    /// be reading, and is not taken elsewhere any more.
    fn go_to_wanted(&mut self) {
        let Some(wanted) = self.wanted else {
            return;
        };
        if self.written(wanted).is_some() {
            self.goes_to = Some(wanted);
            self.jumps += 1;
        } else if self.older.is_some() && !self.has_written() {
            return;
        }
        self.wanted = None;
    }

    /// Goes to the channel that the user has just made, once it is there.
    fn go_to_made(&mut self) -> Option<Command> {
        let made = self.pages.take_made(&self.channels)?;
        self.close();
        let command = self.show(Some(made));
        self.alerts.extend(self.title().map(Alert::Opened));
        command
    }

    fn send(&mut self) -> Option<Command> {
        let channel_id = self.shown?;
        if !self.are_files_ready(channel_id) {
            return None;
        }
        let mut content = self.draft().text().trim_end();
        if content.trim_start().is_empty() {
            if !self.has_files(channel_id) {
                return None;
            }
            content = "";
        }
        if self.longest.is_some_and(|longest| content.len() > longest) {
            self.do_not_take(channel_id, Refusal::TooLong);
            return None;
        }
        let content = content.to_owned();
        self.drafts.remove(&channel_id);
        // Sending shows the message, wherever the user had scrolled to.
        self.go_to_end();
        Some(Command::Send(Draft {
            channel_id,
            content,
            reply_to: self.replies.remove(&channel_id).unwrap_or_default(),
            logs: self.logs,
            files: self.take_files(channel_id),
        }))
    }

    pub(crate) fn go_to_end(&mut self) {
        self.goes_to = None;
        self.jumps += 1;
    }

    fn show(&mut self, channel_id: Option<u64>) -> Option<Command> {
        if self.shown == channel_id {
            return None;
        }
        self.shown = channel_id;
        self.visits += 1;
        self.not_taken = None;
        self.left = None;
        if channel_id.is_none() {
            self.wanted = None;
        }
        self.set_messages(Vec::new(), Some(u64::MAX));
        Some(Command::Show(channel_id))
    }

    /// What the thread with the session has to do about it.
    pub(crate) fn hear(&mut self, event: Event) -> Option<Command> {
        let asked = self.pages.asked_message();
        let command = self.take(event);
        if let Some(asked) = asked {
            self.settle_question(asked);
        }
        command
    }

    /// The question about a message, which had the keys, goes with it, and with the permission to
    /// delete it.
    fn settle_question(&mut self, asked: u64) {
        let still = self.pages.asked_message() == Some(asked);
        let can_delete = self.rows.iter().any(|row| match row {
            Row::Written(Written { message, .. }) => {
                message.sequence == asked && self.pages.may_delete(message.author_id)
            }
            Row::Day { .. } | Row::Pending(_) => false,
        });
        // Unless it did not work, or the answer came to another page.
        let is_gone = !can_delete && self.pages.page == Page::Messages;
        // Unless the user has gone on to something else meanwhile.
        let has_keys = self.pages.has_question_keys();
        if still && !can_delete {
            self.pages.stop_asking();
        }
        if is_gone && has_keys {
            self.visits += 1;
        }
    }

    fn take(&mut self, event: Event) -> Option<Command> {
        match event {
            Event::Online {
                longest,
                longest_file,
                user_id,
                most_in_call,
            } => {
                self.takes_files_of(longest_file);
                self.try_pictures_again();
                self.status = Status::Online;
                self.longest = Some(longest);
                return self.has_calls_for(most_in_call, user_id);
            }
            Event::Offline(offline) => {
                self.status = Status::Offline(offline);
                self.forget_calls();
            }
            Event::InCall {
                channel_id,
                members,
            } => return self.hear_members(channel_id, members),
            Event::Call(news) => return self.hear_call(news),
            Event::Left(channel_id) => self.forget_call(channel_id),
            Event::Channels(channels) => {
                // An empty list may only mean that nobody asked yet.
                self.is_known |= !channels.is_empty() || self.status == Status::Online;
                let title = self.title();
                if channels.iter().any(|channel| !self.is_in(channel.id)) {
                    self.try_pictures_again();
                }
                self.channels = channels;
                self.fill_side();
                // Someone who comes back into a channel does not find there what they left.
                let is_here = |id: &u64| self.channels.iter().any(|channel| channel.id == *id);
                self.drafts.retain(|id, _| is_here(id));
                self.replies.retain(|id, _| is_here(id));
                let here: Vec<u64> = self.channels.iter().map(|channel| channel.id).collect();
                self.keep_files_of(|id| here.contains(&id));
                self.pages.channels_are(&self.channels, self.shown);
                if let Some(command) = self.go_to_made() {
                    return Some(command);
                }
                match self.shown {
                    Some(shown) if self.is_in(shown) => {}
                    // Another one in its place would get what the user is just typing.
                    Some(shown) => {
                        let first = self.channels.first().map(|channel| channel.id);
                        self.pages.channel_left(shown, first);
                        let command = self.show(None);
                        self.left = title.clone().map(|title| (shown, title));
                        self.alerts.extend(title.map(Alert::Left));
                        return command;
                    }
                    None if self.left.is_none() => {
                        return self.show(self.channels.first().map(|channel| channel.id));
                    }
                    None => {}
                }
            }
            Event::Shown {
                channel_id,
                messages,
                older,
            } if self.shown == Some(channel_id) => {
                self.set_messages(messages, older);
                self.go_to_wanted();
            }
            Event::Message {
                channel_id,
                message,
                pending,
            } => {
                if let Some(pending) = pending {
                    self.set_pending(pending);
                }
                if self.shown == Some(channel_id) {
                    self.drop_pending_rows();
                    self.push_written(message.into());
                    self.add_pending_rows();
                }
            }
            Event::Dropped { channel_id, before } if self.shown == Some(channel_id) => {
                self.older = Some(before);
                let mut all = self.take_written();
                all.retain(|written| written.message.sequence >= before);
                self.set_written(all);
                self.choosing = self.choosing.filter(|sequence| *sequence >= before);
            }
            Event::Older {
                channel_id,
                messages,
                older,
            } if self.shown == Some(channel_id) => {
                self.is_asking = false;
                self.older = older;
                // The messages themselves count now.
                let is_older = |sequence| older.is_some_and(|before| sequence < before);
                self.looked_up.retain(|sequence, _| is_older(*sequence));
                let mut all: Vec<_> = messages.into_iter().map(Written::from).collect();
                all.extend(self.take_written());
                self.set_written(all);
                self.go_to_wanted();
            }
            Event::Deleted {
                channel_id,
                sequence,
            } => self.take_away(channel_id, sequence),
            Event::Reactions {
                channel_id,
                sequence,
                reactions,
            } if self.shown == Some(channel_id) => self.hear_reactions(sequence, reactions),
            Event::LookedUp {
                channel_id,
                sequence,
                message,
            } if self.shown == Some(channel_id) => {
                // It may have been deleted since the server read it, or the list began anew.
                if let Some(it @ LookedUp::Asked) = self.looked_up.get_mut(&sequence) {
                    *it = message.map_or(LookedUp::Gone, LookedUp::There);
                    self.revision += 1;
                    if self.pages.page == Page::Messages {
                        self.alerts.push(Alert::LookedUp(sequence));
                    }
                }
            }
            Event::NewLogs => {
                self.logs += 1;
                self.replies.clear();
                self.looked_up.clear();
                self.forget_reacting();
                self.forget_saves();
                self.forget_pictures();
                self.pages.forget_found();
                // The numbers are of other messages now.
                self.wanted = None;
            }
            Event::Missed(channel_id) => self.pages.found_may_be_gone(channel_id),
            Event::Pending(pending) => {
                self.set_pending(pending);
                self.drop_pending_rows();
                self.add_pending_rows();
            }
            Event::NotTaken(
                Draft {
                    channel_id,
                    mut content,
                    reply_to,
                    files,
                    ..
                },
                why,
            ) => {
                self.do_not_take(channel_id, why);
                self.give_back_files(channel_id, files);
                let draft = self.drafts.entry(channel_id).or_default();
                if !draft.is_empty() && !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(draft.text());
                *draft = Content::with_text(&content);
                if reply_to != 0 {
                    self.replies.entry(channel_id).or_insert(reply_to);
                }
            }
            Event::Attached {
                channel_id,
                files,
                not,
            } => self.attach(channel_id, files, not),
            Event::Saving { file_id, bytes } => self.hear_saving(file_id, bytes),
            Event::Saved(file_id, saved) => self.hear_saved(file_id, saved),
            Event::Picture(file_id, picture) => self.hear_picture(file_id, picture),
            Event::Me(me) => {
                self.pages.know(me);
                self.fill_side();
                // Only now it is known whether the last message is the user's own.
                self.drop_pending_rows();
                self.add_pending_rows();
                self.know_rights();
            }
            Event::Managed(what @ Manage::React { .. }, answer) => self.reacted(what, answer),
            Event::Managed(what, answer) => {
                // The live connection tells of it too, but it may be a moment later, or gone.
                if let (
                    Manage::DeleteMessage {
                        channel_id,
                        sequence,
                    },
                    Ok(_),
                ) = (&what, &answer)
                {
                    self.take_away(*channel_id, *sequence);
                }
                let place = Place {
                    shown: self.shown,
                    channels: &self.channels,
                };
                let command = self.pages.hear(what, answer, place);
                return command.or_else(|| self.go_to_made());
            }
            _ => {}
        }
        None
    }

    /// A message is deleted.
    fn take_away(&mut self, channel_id: u64, sequence: u64) {
        self.pages.found_is_deleted(channel_id, sequence);
        if self.shown == Some(channel_id) {
            if let Some(looked_up) = self.looked_up.get_mut(&sequence) {
                *looked_up = LookedUp::Gone;
            }
            let is_it = |row: &Row| matches!(row, Row::Written(written) if written.message.sequence == sequence);
            if self.rows.iter().any(is_it) {
                let mut all = self.take_written();
                all.retain(|written| written.message.sequence != sequence);
                self.set_written(all);
            }
            self.choosing = self.choosing.filter(|id| *id != sequence);
        }
    }

    fn set_messages(&mut self, messages: Vec<HistoryMessage>, older: Option<u64>) {
        self.older = older;
        self.set_written(messages.into_iter().map(Written::from).collect());
        self.is_asking = false;
        self.looked_up.clear();
        self.choosing = None;
        self.pages.forget_message();
        self.go_to_end();
    }

    fn take_written(&mut self) -> Vec<Written> {
        let rows = std::mem::take(&mut self.rows).into_iter();
        let written = rows.filter_map(|row| match row {
            Row::Written(written) => Some(written),
            Row::Day { .. } | Row::Pending(_) => None,
        });
        written.collect()
    }

    /// These are all that are here, from the oldest on.
    fn set_written(&mut self, all: Vec<Written>) {
        self.rows.clear();
        self.last_day = None;
        for written in all {
            self.push_written(written);
        }
        self.add_pending_rows();
    }

    /// Adds a message at the end, and its date if it is the first of its day. Nobody knows that of
    /// the very first one while there may be older ones.
    fn push_written(&mut self, mut written: Written) {
        let day = written.time.map(|time| (time.year, time.month, time.day));
        if let Some(day) = day.filter(|day| self.last_day != Some(*day)) {
            if self.last_day.is_some() || self.older.is_none() {
                let sequence = written.message.sequence;
                self.rows.push(Row::Day { day, sequence });
            }
            self.last_day = Some(day);
        }
        let message = &written.message;
        written.goes_on = message.reply_to == 0
            && self.rows.last().is_some_and(|row| match row {
                Row::Written(Written { message: above, .. }) => {
                    // The server's clock may have been set back.
                    let apart = message.created_at_ms.checked_sub(above.created_at_ms);
                    (above.author_id, &above.author_name)
                        == (message.author_id, &message.author_name)
                        && apart.is_some_and(|apart| apart < TOGETHER_MS)
                }
                Row::Day { .. } | Row::Pending(_) => false,
            });
        self.rows.push(Row::Written(written));
    }

    /// A message of the channel that is shown, if it is here.
    fn written(&self, sequence: u64) -> Option<&HistoryMessage> {
        let at = self.rows.partition_point(|row| match row {
            Row::Day {
                sequence: first, ..
            } => *first <= sequence,
            Row::Written(written) => written.message.sequence < sequence,
            Row::Pending(_) => false,
        });
        match self.rows.get(at) {
            Some(Row::Written(Written { message, .. })) if message.sequence == sequence => {
                Some(message)
            }
            _ => None,
        }
    }

    /// The message with this number, which another one answers.
    fn answered(&self, sequence: u64) -> Answered<'_> {
        if let Some(message) = self.written(sequence) {
            return Answered::Here(message);
        }
        if self.older.is_some_and(|before| sequence < before) {
            Answered::Older(self.looked_up.get(&sequence))
        } else {
            // From there on the list has no gaps.
            Answered::Gone
        }
    }

    /// Says what a message answers. `key` is for one of which it is known what it says.
    fn say_answered(&self, l: &Localizer, sequence: u64, key: Key) -> String {
        match self.answered(sequence) {
            Answered::Here(message) | Answered::Older(Some(LookedUp::There(message))) => {
                let mut author = author(l, message);
                let mut longest = LONGEST_QUOTE;
                if key == Key::Replying {
                    author = one_line(&author, LONGEST_NAME_ABOVE_COMPOSER);
                    longest = LONGEST_ABOVE_COMPOSER;
                }
                let start = one_line(&files::gist_of(message), longest);
                l.tr_args(
                    key,
                    &args!(author = author.as_str(), start = start.as_str()),
                )
            }
            Answered::Older(None | Some(LookedUp::Asked)) => l.tr(Key::AnswersOlder),
            Answered::Gone | Answered::Older(Some(LookedUp::Gone)) => l.tr(Key::AnswersDeleted),
        }
    }

    /// Whether a message that the server has is here.
    pub(crate) fn has_written(&self) -> bool {
        self.rows.iter().any(|row| matches!(row, Row::Written(_)))
    }

    fn drop_pending_rows(&mut self) {
        while let Some(Row::Pending(_)) = self.rows.last() {
            self.rows.pop();
        }
    }

    fn add_pending_rows(&mut self) {
        let shown = self.shown;
        // When it will have been written is not known. It is most likely now.
        self.pending_goes_on = self.rows.last().is_some_and(|row| match row {
            Row::Written(Written { message, .. }) => self.pages.is_me(message.author_id),
            Row::Day { .. } | Row::Pending(_) => false,
        });
        let here = self
            .pending
            .iter()
            .filter(|message| Some(message.channel_id) == shown);
        self.rows.extend(here.cloned().map(Row::Pending));
        self.revision += 1;
    }

    /// There is no connection yet, and no reason why there will be none.
    pub(crate) fn is_connecting(&self) -> bool {
        self.status == Status::Connecting
    }

    /// What is wrong with the connection, or that there is none yet.
    pub(crate) fn trouble(&self, l: &Localizer) -> Option<String> {
        Some(l.tr(match self.status {
            Status::Online => return None,
            Status::Connecting => Key::Connecting,
            Status::Offline(offline) => match offline {
                Offline::Unreachable => Key::OfflineUnreachable,
                Offline::NotTrusted => Key::OfflineNotTrusted,
                Offline::Refused => Key::OfflineRefused,
                Offline::NotDuydas => Key::OfflineNotDuydas,
                Offline::AppTooOld => Key::ErrorAppTooOld,
                Offline::ServerTooOld => Key::ErrorServerTooOld,
                Offline::Replaced => Key::OfflineReplaced,
            },
        }))
    }

    /// What a screen reader is to be told, once.
    pub(crate) fn take_alerts(&mut self, l: &Localizer) -> Vec<String> {
        let alerts = std::mem::take(&mut self.alerts);
        let say = |alert| match alert {
            Alert::NotTaken(why) => l.tr(not_taken(why)),
            Alert::Left(title) => has_left(l, &title),
            Alert::Opened(title) => title,
            Alert::Replying(sequence) => self.say_answered(l, sequence, Key::Replying),
            Alert::LookedUp(sequence) => self.say_answered(l, sequence, Key::Answers),
            Alert::Reacted(emoji, add) => {
                let key = if add {
                    Key::ReactionAdded
                } else {
                    Key::ReactionTakenBack
                };
                let name = reactions::name(l, emoji);
                l.tr_args(key, &args!(emoji = name.as_str()))
            }
            Alert::Attached(count) => {
                let count = i64::try_from(count).unwrap_or(i64::MAX);
                let shown = l.format_integer(count);
                l.tr_args(
                    Key::FilesAttached,
                    &args!(count = count, countText = shown.as_str()),
                )
            }
            Alert::Attaching => l.tr(Key::FilesAttaching),
            Alert::NotChosen(not) => self.say_not_chosen(l, &not),
            Alert::Saved(name, why) => match why {
                None => l.tr_args(Key::FileSavedName, &args!(name = name.as_str())),
                Some(why) => format!("{name}: {}", l.tr(files::unsaved(why))),
            },
            Alert::Call(told) => self.say_call(l, told),
        };
        let mut said: Vec<String> = alerts.into_iter().map(say).collect();
        // Only what the screen offers now. The others have their turn once this one is dealt with.
        let offered = self.offered().map(|(message, why)| {
            let what = format!("{} {}", l.tr(refused(why)), self.start_of(message));
            (message.send_id, what)
        });
        if let Some((send_id, what)) = offered
            && !self.told.contains(&send_id)
        {
            self.told.push(send_id);
            said.push(what);
        }
        said.extend(self.pages.take_alerts(l));
        said
    }

    fn is_in(&self, channel_id: u64) -> bool {
        self.channels.iter().any(|channel| channel.id == channel_id)
    }

    fn do_not_take(&mut self, channel_id: u64, why: Refusal) {
        self.not_taken = Some((channel_id, why));
        self.alerts.push(Alert::NotTaken(why));
    }

    fn set_pending(&mut self, pending: Vec<Pending>) {
        self.pending = pending;
        // One that is sent again may be refused again.
        let refused = self.pending.iter().filter(|message| is_refused(message));
        let refused: Vec<SendId> = refused.map(|message| message.send_id).collect();
        self.told.retain(|send_id| refused.contains(send_id));
    }

    /// The channel that is shown, as a heading says it.
    pub(crate) fn title(&self) -> Option<String> {
        let channel_id = self.shown?;
        let channel = self.channels.iter().find(|c| c.id == channel_id)?;
        Some(format!("#{}", channel.name))
    }

    /// What this channel is called, if the user is in it.
    pub(crate) fn channel_name(&self, channel_id: u64) -> Option<&str> {
        let channel = self.channels.iter().find(|c| c.id == channel_id)?;
        Some(&channel.name)
    }

    /// The page in place of the messages, as its heading says it.
    pub(crate) fn page(&self, l: &Localizer) -> Option<String> {
        let title = self.title().unwrap_or_default();
        self.pages.title(l, title.trim_start_matches('#'))
    }

    /// What the user wants to have on the clipboard.
    pub(crate) fn take_copy(&mut self) -> Option<String> {
        self.pages.take_copy()
    }

    /// The buttons for what the user may do on the server.
    pub(crate) fn buttons(&self, l: &Localizer) -> Option<Element<'_, AppMessage>> {
        self.pages.buttons(l)
    }

    pub(crate) fn account_buttons<'a>(&self, l: &Localizer) -> Vec<Element<'a, AppMessage>> {
        self.pages.account_buttons(l)
    }

    /// Whether the settings are in place of the messages.
    pub(crate) fn has_settings(&self) -> bool {
        self.pages.page == Page::Settings
    }

    /// Whether they are, or one of the pages that they lead to.
    pub(crate) fn is_in_settings(&self) -> bool {
        self.pages.page.section() == Page::Settings
    }

    /// For the button that opens them.
    pub(crate) fn settings_focus(&self) -> Option<u64> {
        self.pages.settings_focus()
    }

    pub(crate) fn settings<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        settings: Element<'a, AppMessage>,
    ) -> Element<'a, AppMessage> {
        self.begin_pictures();
        self.pages.settings(l, theme, settings)
    }

    /// A channel in the list of them, and who is in its call.
    fn channel_row<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        loudness: &'a [Loudness],
        channel: &Channel,
    ) -> Element<'a, AppMessage> {
        let is_open = matches!(self.pages.page, Page::Messages | Page::People);
        let is_shown = is_open && self.shown == Some(channel.id);
        let mut name = button(text(format!("#{}", channel.name)).width(Length::Fill))
            .style(if is_shown {
                ButtonStyle::RowOpen
            } else {
                ButtonStyle::Row
            })
            .on_press(AppMessage::Conversation(Message::Show(channel.id)))
            // Nobody wants to go through very many of them to get to what comes next.
            .in_row(self.has_long_side)
            .names_row(true)
            .width(Length::Fill)
            .padding(Padding::symmetric(space::SM, space::MD));
        if let Some(revision) = self.pages.channel_focus(channel.id) {
            name = name.focus(revision);
        }
        // Those in the call come and go, and with them what has the keys. So do the buttons of all
        // channels when there get to be very many of them. Enter does no harm at this one, but on a
        // page it would close that.
        let name = name.catch_focus(is_shown && self.pages.page == Page::Messages);
        let name = Element::from(name).key("name");
        let members = self.members_of(l, theme, channel.id, loudness);
        let all = [name].into_iter().chain(members);
        let all = column(all).spacing(space::XS).width(Length::Fill);
        all.into()
    }

    /// The channels, one below the other.
    pub(crate) fn list<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        loudness: &'a [Loudness],
    ) -> Element<'a, AppMessage> {
        let channels = self.channels.iter().map(|channel| {
            let row = self.channel_row(l, theme, loudness, channel);
            row.key(channel.id)
        });
        column(channels)
            .spacing(space::XS)
            .width(Length::Fill)
            .into()
    }

    fn fill_side(&mut self) {
        self.side_revision += 1;
        self.side.clear();
        if self.has_long_side {
            let channels = self.channels.iter().enumerate();
            let channels = channels.map(|(place, channel)| Side::Channel(channel.id, place));
            self.side.extend(channels);
            self.side
                .extend(self.pages.has_buttons().then_some(Side::Buttons));
        }
    }

    /// Goes over to the other list of channels once there are very many, or are not any more. What had
    /// the keys in the old one is gone then, so it is the one that was last on the screen unless the
    /// channel that is shown can take them: beside a page, an Enter there would close the page.
    pub(crate) fn settle_side(&mut self) {
        let can_take_keys = self.pages.page == Page::Messages && self.shown.is_some();
        let is_long = if can_take_keys {
            self.channels.len() > MOST_CHANNELS_AT_ONCE
        } else {
            self.had_long_side.get()
        };
        if is_long != self.has_long_side {
            self.has_long_side = is_long;
            self.pages.keep_side_keys();
            self.fill_side();
        }
    }

    /// If there are very many channels, a list of them that scrolls by itself, with the buttons below
    /// them.
    pub(crate) fn long_list<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        loudness: &'a [Loudness],
    ) -> Option<Element<'a, AppMessage>> {
        self.had_long_side.set(self.has_long_side);
        if !self.has_long_side {
            return None;
        }
        let row = move |side: &'a Side| match side {
            Side::Channel(_, place) => self.channel_row(l, theme, loudness, &self.channels[*place]),
            Side::Buttons => {
                let buttons = [horizontal_rule().into()]
                    .into_iter()
                    .chain(self.buttons(l));
                let buttons = column(buttons).spacing(space::SM).width(Length::Fill);
                let padding = Padding {
                    top: space::SM - space::XS,
                    ..Padding::default()
                };
                container(buttons).padding(padding).into()
            }
        };
        let key = |side: &Side| match side {
            Side::Channel(id, _) => Side::Channel(*id, 0),
            Side::Buttons => Side::Buttons,
        };
        let mut list = virtual_list(&self.side, key, row)
            .spacing(space::XS)
            .padding(Padding {
                top: 0.0,
                ..Padding::all(space::MD)
            })
            .estimate(type_scale::BODY * 1.5 + 2.0 * space::SM)
            .revision(self.side_revision)
            .browsable(true)
            .catch_focus(self.pages.page == Page::Messages && self.shown.is_some())
            .label(l.tr(Key::ChannelsHeading));
        // The one that is to get the keys may be out of view.
        if let Some((id, revision)) = self.pages.channel_with_keys() {
            list = list.jump(revision, Jump::to(&Side::Channel(id, 0)));
        }
        Some(list.into())
    }

    pub(crate) fn view<'a>(&'a self, l: &'a Localizer, theme: &Theme) -> Element<'a, AppMessage> {
        let theme = *theme;
        self.begin_pictures();
        if self.pages.page != Page::Messages {
            let place = Place {
                shown: self.shown,
                channels: &self.channels,
            };
            let title = self.title().unwrap_or_default();
            let channel = title.trim_start_matches('#');
            return self.pages.view(l, theme, place, channel).key("page");
        }
        let quiet = move |said: String| text(said).color(theme.text_muted);
        let mut parts: Vec<Element<'a, AppMessage>> = Vec::new();
        if let Some(title) = self.title() {
            // Beside the buttons a long name would take the room of the messages.
            let is_long = title.chars().count() > LONGEST_BESIDE;
            let title = text(title)
                .size(type_scale::TITLE)
                .heading(1)
                .weight(Weight::Semibold)
                .width(Length::Fill);
            let open = manage::Message::Open(Page::People);
            let people = icons::alone(&icons::PEOPLE, l.tr(Key::PeopleOpen))
                .width(BESIDE_TITLE)
                .height(BESIDE_TITLE)
                .style(ButtonStyle::Secondary)
                .on_press(AppMessage::Conversation(Message::Manage(open)))
                .padding(space::SM);
            let call = self.call_button(l).into_iter();
            let people = Element::from(people).key("people");
            let line = |parts: Vec<_>| {
                let line = row(parts).spacing(space::SM);
                Element::from(line.align_items(Alignment::Center))
            };
            let title = Element::from(title).key("name");
            if is_long {
                parts.push(title);
                // The button for the call comes and goes, and must not do so where the other one is.
                let all = [people].into_iter().chain(call);
                parts.push(line(all.collect()).key("buttons"));
            } else {
                let all = [title].into_iter().chain(call).chain([people]);
                parts.push(line(all.collect()).key("title"));
            }
        }
        if let Some(trouble) = self.trouble(l) {
            let is_waiting = self.status == Status::Connecting;
            let color = if is_waiting {
                theme.text_muted
            } else {
                theme.danger
            };
            parts.push(Element::from(text(trouble).color(color)).key("status"));
        }
        if self.shown.is_none() {
            let said = if self.is_known && self.pages.may(Permissions::MANAGE_CHANNELS) {
                Key::NoChannelsYet
            } else if self.is_known {
                Key::NoChannels
            } else {
                Key::ChannelLoading
            };
            if let Some((channel_id, title)) = &self.left {
                // They may be in it again by now.
                if !self.is_in(*channel_id) {
                    parts.push(Element::from(text(has_left(l, title))).key("left"));
                }
            } else if self.is_known || self.status == Status::Online {
                // Without a connection, what is said about that is enough.
                parts.push(text(l.tr(said)).into());
                if said == Key::NoChannelsYet {
                    let new = Message::Manage(manage::Message::Open(Page::NewChannel));
                    let new = button(text(l.tr(Key::ChannelNew)))
                        .on_press(AppMessage::Conversation(new))
                        .padding(space::MD);
                    parts.push(Element::from(new).key("new"));
                }
            }
            parts.extend(self.refused(l, theme));
        } else {
            if self.rows.is_empty() {
                let said = if self.older.is_some() {
                    Key::ChannelLoading
                } else {
                    Key::ChannelEmpty
                };
                let said = container(quiet(l.tr(said)))
                    .width(Length::Fill)
                    .height(Length::Fill);
                parts.push(Element::from(said).key("empty"));
            } else {
                parts.push(self.history(l, theme));
            }
            parts.extend(self.refused(l, theme));
            if let Some((channel_id, why)) = self.not_taken
                && self.shown == Some(channel_id)
            {
                let said = text(l.tr(not_taken(why))).color(theme.danger);
                parts.push(Element::from(said).key("not-taken"));
            }
            parts.extend(self.replying(l, theme));
            parts.extend(self.chosen_files(l, theme));
            parts.push(self.composer(l));
            let hint = if self.is_attaching() {
                Key::FilesAttaching
            } else {
                Key::ComposerHint
            };
            let hint = quiet(l.tr(hint)).size(type_scale::CAPTION);
            parts.push(Element::from(hint.width(Length::Fill)).key("hint"));
        }
        // An answer that came after the user had left its page.
        parts.extend(self.pages.outcome(l, theme));
        column(parts)
            .spacing(space::MD)
            .padding(space::XL)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn history<'a>(&'a self, l: &'a Localizer, theme: Theme) -> Element<'a, AppMessage> {
        // They are at the end, and there may be very many others.
        let pending = self.rows.iter().rev().map_while(|row| match row {
            Row::Pending(message) => Some(message.send_id),
            Row::Day { .. } | Row::Written(_) => None,
        });
        let first_pending = pending.last();
        let list = virtual_list(&self.rows, Row::key, move |row| {
            self.builds_row(row);
            let quiet = |said| text(said).size(type_scale::CAPTION).color(theme.text_muted);
            let (author, body, state) = match row {
                Row::Day {
                    day: (year, month, day),
                    ..
                } => {
                    let day = l.format_date(*year, *month, *day).unwrap_or_default();
                    // As wide as a message, with room for the ring around what has the focus.
                    return container(quiet(day).weight(Weight::Semibold))
                        .padding(space::SM)
                        .width(Length::Fill)
                        .into();
                }
                Row::Written(Written { message, .. }) => {
                    (author(l, message), &message.content, None)
                }
                Row::Pending(message) => {
                    let state = match message.state {
                        State::Waiting => {
                            let going = files::uploading(l, message);
                            let said = going.unwrap_or_else(|| l.tr(Key::MessageWaiting));
                            Some((said, theme.text_muted))
                        }
                        State::Refused(_) => Some((l.tr(Key::MessageNotSent), theme.danger)),
                        State::Written(_) => None,
                    };
                    (self.account.name.clone(), &message.content, state)
                }
            };
            let goes_on = match row {
                Row::Written(written) => written.goes_on,
                Row::Pending(message) if message.reply_to != 0 => false,
                Row::Pending(message) => {
                    first_pending != Some(message.send_id) || self.pending_goes_on
                }
                Row::Day { .. } => false,
            };
            // Whatever goes on is in line with what is above it.
            let beside = if goes_on {
                Space::new(initial::LARGE, 0.0).into()
            } else {
                let name = match row {
                    Row::Written(Written { message, .. }) => message.author_name.as_str(),
                    Row::Day { .. } | Row::Pending(_) => author.as_str(),
                };
                initial::initial(l, theme, name, initial::LARGE, false)
            };
            let head = text(author).size(type_scale::BODY).weight(Weight::Semibold);
            let time = match row {
                Row::Written(Written { time, .. }) => *time,
                Row::Day { .. } | Row::Pending(_) => None,
            };
            let time = time.and_then(|time| l.format_time(time.hour, time.minute));
            let time = time.map(quiet);
            let written = match row {
                Row::Written(Written { message, .. }) => Some(message),
                Row::Day { .. } | Row::Pending(_) => None,
            };
            let asked = self.pages.asked_message();
            let may_delete = |message: &&HistoryMessage| self.pages.may_delete(message.author_id);
            let deletable = written.filter(may_delete);
            let (asked, offered): (Option<&HistoryMessage>, _) = match deletable {
                Some(message) if asked == Some(message.sequence) => (deletable, None),
                _ => (None, deletable),
            };
            let reply = written.map(|message| {
                let reply = AppMessage::Conversation(Message::Reply(message.sequence));
                self.pages.reply_button(l, message, reply).key("reply")
            });
            let react = written.and_then(|message| self.choice_button(l, message));
            let react = react.map(|react| react.key("react"));
            let delete = offered.map(|message| self.pages.delete_button(l, message).key("delete"));
            // A long name takes more lines, and no room from the buttons.
            let buttons = reply.into_iter().chain(react).chain(delete);
            let files = match row {
                Row::Written(Written { message, .. }) => self.files_of(l, theme, message),
                Row::Pending(message) => self.unsent_files(l, theme, message),
                Row::Day { .. } => None,
            };
            let is_said = !body.is_empty() || files.is_none();
            let body = is_said.then(|| text(body.as_str()).size(type_scale::BODY).into());
            let question = asked.map(|message| self.pages.delete_question(l, message.sequence));
            let state =
                state.map(|(said, color)| text(said).size(type_scale::CAPTION).color(color));
            let reply_to = match row {
                Row::Written(Written { message, .. }) => message.reply_to,
                Row::Pending(message) => message.reply_to,
                Row::Day { .. } => 0,
            };
            let quote = (reply_to != 0).then(|| self.quote(l, theme, written, reply_to));
            // What is said comes first in what the row is called, whoever sees it or not.
            let (above, body) = if goes_on {
                let told = [head.unseen().into()].into_iter();
                let told = told
                    .chain(time.map(|time| time.unseen().into()))
                    .chain(body);
                let told = column(told).width(Length::Fill);
                let line = [told.into()].into_iter().chain(buttons);
                let line = duydas_toolkit::widgets::row(line).spacing(space::SM);
                (line.into(), None)
            } else {
                let head = [head.into()].into_iter().chain(time.map(Element::from));
                let head = duydas_toolkit::widgets::row(head)
                    .spacing(space::SM)
                    .align_items(Alignment::Center)
                    .width(Length::Fill);
                let head = [head.into()].into_iter().chain(buttons);
                let head = duydas_toolkit::widgets::row(head)
                    .spacing(space::SM)
                    .align_items(Alignment::Center);
                (Element::from(head), body)
            };
            let parts = [above].into_iter().chain(quote);
            let parts = parts.chain(body).chain(files);
            let parts = parts.chain(state.map(Element::from));
            let reactions = written.and_then(|message| self.reactions(l, &theme, message));
            let choice = written.and_then(|message| self.choice(l, message));
            let parts = parts.chain(reactions).chain(choice).chain(question);
            let style = ContainerStyle {
                radius: radius::SM,
                attended: Some(theme.surface),
                ..ContainerStyle::default()
            };
            let above = if goes_on { space::XS } else { space::SM };
            let parts = column(parts).width(Length::Fill);
            let parts = container(parts).width(Length::Fill).max_width(WIDEST);
            container(duydas_toolkit::widgets::row([beside, parts.into()]).spacing(space::MD))
                .padding(Padding {
                    top: above,
                    bottom: space::XS,
                    left: space::SM,
                    right: space::SM,
                })
                .width(Length::Fill)
                .style(style)
                .into()
        })
        .estimate(2.0 * type_scale::BODY * 1.5 + space::SM + space::XS)
        .revision(self.revision)
        .follow_end(true)
        .jump(
            self.jumps,
            self.goes_to
                .map_or_else(Jump::end, |sequence| Jump::to(&RowKey::Written(sequence))),
        )
        .on_reach_start(AppMessage::Conversation(Message::Older))
        // Tab reaches the history, and the arrow keys go from row to row, which is how
        // a screen reader reads it.
        .browsable(true)
        .label(l.tr(Key::MessageHistory));
        // Each channel begins at its end, and keeps its place whatever else is shown.
        Element::from(list).key(("history", self.shown))
    }

    /// Above a message: what it answers, and a button that leads there, or that has it come. `from`
    /// is the message, if the server has it yet.
    fn quote<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        from: Option<&HistoryMessage>,
        sequence: u64,
    ) -> Element<'a, AppMessage> {
        let said = self.say_answered(l, sequence, Key::Answers);
        let said = text(said).size(type_scale::CAPTION).color(theme.text_muted);
        let button = match (self.answered(sequence), from) {
            (Answered::Here(message), _) => {
                let label = labelled(l, Key::AnsweredGoToLabel, message);
                let button = in_row(l.tr(Key::AnsweredGoTo));
                let button = button.style(ButtonStyle::Text).label(label);
                Some(button.on_press(AppMessage::Conversation(Message::GoTo(sequence))))
            }
            (Answered::Older(looked_up @ (None | Some(LookedUp::Asked))), Some(from)) => {
                let label = labelled(l, Key::AnsweredShowLabel, from);
                let look_up = Message::LookUp(from.sequence, sequence);
                let look_up = looked_up.is_none().then_some(look_up);
                let button = in_row(l.tr(Key::AnsweredShow));
                let button = button.style(ButtonStyle::Text).label(label);
                Some(button.on_press_maybe(look_up.map(AppMessage::Conversation)))
            }
            _ => None,
        };
        let button = button.map(Element::from);
        // Right after the text, however wide the window is, and below it where there is no room.
        wrap([said.into()].into_iter().chain(button))
            .spacing(space::XS)
            .into()
    }

    /// Above the composer: what the message answers that is written there.
    fn replying<'a>(&self, l: &Localizer, theme: Theme) -> Option<Element<'a, AppMessage>> {
        let sequence = *self.replies.get(&self.shown?)?;
        let said = self.say_answered(l, sequence, Key::Replying);
        let label = l.tr_args(Key::CancelAsked, &args!(question = said.as_str()));
        let said = text(said).color(theme.text_muted).width(Length::Fill);
        let cancel = button(text(l.tr(Key::Cancel)))
            .style(ButtonStyle::Secondary)
            .on_press(AppMessage::Conversation(Message::NoReply))
            .padding(Padding::symmetric(space::SM, space::MD))
            .label(label);
        let line = row([said.into(), cancel.into()])
            .spacing(space::SM)
            .align_items(Alignment::Center);
        Some(Element::from(line).key("replying"))
    }

    /// The first message that the server does not take: one of this channel, or else one of
    /// another, as nothing says there that something is wrong.
    fn offered(&self) -> Option<(&Pending, Refusal)> {
        let is_here = |message: &&Pending| Some(message.channel_id) == self.shown;
        let mut refused = self.pending.iter().filter(|message| is_refused(message));
        let message = refused.clone().find(is_here).or_else(|| refused.next())?;
        match message.state {
            State::Refused(why) => Some((message, why)),
            _ => None,
        }
    }

    /// Enough of a message to know which one it is, and where it was to go if that is not here.
    fn start_of(&self, message: &Pending) -> String {
        let names = message.files.iter().map(|file| &*file.name);
        let content = files::gist(&message.content, names);
        let start: String = content.chars().take(80).collect();
        let is_it = |channel: &&Channel| channel.id == message.channel_id;
        match self.channels.iter().find(is_it) {
            Some(channel) if self.shown != Some(channel.id) => {
                format!("#{} · {start}", channel.name)
            }
            _ => start,
        }
    }

    /// The first message that the server does not take, and what the user can do.
    fn refused<'a>(&'a self, l: &Localizer, theme: Theme) -> Option<Element<'a, AppMessage>> {
        let (message, why) = self.offered()?;
        let why = l.tr(refused(why));
        let act = |key, act| {
            button(text(l.tr(key)))
                .style(ButtonStyle::Secondary)
                .on_press(AppMessage::Conversation(act))
                .padding(Padding::symmetric(space::SM, space::MD))
        };
        let retry = self
            .is_in(message.channel_id)
            .then(|| act(Key::MessageRetry, Message::Retry(message.send_id)).into());
        let discard = act(Key::MessageDiscard, Message::Discard(message.send_id)).into();
        let actions = row(retry.into_iter().chain([discard])).spacing(space::SM);
        let parts = column([
            text(why).color(theme.danger).into(),
            text(self.start_of(message)).color(theme.text_muted).into(),
            actions.into(),
        ])
        .spacing(space::XS)
        .width(Length::Fill);
        // Each has buttons of its own: a double click on one does not discard the next message too.
        Some(Element::from(parts).key(format!("refused {:?}", message.send_id)))
    }

    fn composer(&self, l: &Localizer) -> Element<'_, AppMessage> {
        let title = self.title().unwrap_or_default();
        let channel = title.trim_start_matches('#');
        let more = if self.has_chosen() {
            MORE_LINES_WITH_FILES
        } else {
            MORE_LINES
        };
        let editor = text_editor(self.draft())
            .placeholder(l.tr_args(Key::ComposerPlaceholder, &args!(channel = channel)))
            .on_action(|action| AppMessage::Conversation(Message::Edit(action)))
            .on_submit(AppMessage::Conversation(Message::Send))
            .size(type_scale::BODY)
            .padding(space::MD)
            .max_height(FIELD_HEIGHT + more * type_scale::BODY * 1.5)
            .focus(self.visits);
        let send = icons::alone(&icons::SEND, l.tr(Key::ComposerSend))
            .on_press(AppMessage::Conversation(Message::Send))
            .height(FIELD_HEIGHT)
            .padding(space::MD);
        // After the field, so that the messages stay one step before it for the keys.
        let attach = self.attach_button(l);
        let editor = Element::from(editor).key("editor");
        let send = Element::from(send).key("send");
        let composer = row([editor].into_iter().chain(attach).chain([send]))
            .spacing(space::SM)
            .align_items(Alignment::End)
            .width(Length::Fill);
        Element::from(composer).key("composer")
    }
}

/// What the author of a message is called.
pub(super) fn author(l: &Localizer, message: &HistoryMessage) -> String {
    if message.author_name.is_empty() {
        let number = message.author_id.to_string();
        return l.tr_args(Key::AuthorUnknown, &args!(number = number.as_str()));
    }
    message.author_name.clone()
}

/// The beginning of a message, in one line. It has at most `longest` UTF-16 units, as emoji are wide
/// and Windows counts so. What turns the direction of text is left out: it could turn what is around
/// it too, such as who wrote it.
pub(super) fn one_line(content: &str, longest: usize) -> String {
    let content = content.trim_start();
    let mut units = 0;
    let end = content.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > longest
    });
    let one = |c: char| if c.is_whitespace() { ' ' } else { c };
    let is_shown = |c: &char| {
        (c.is_whitespace() || !c.is_control())
            && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let start = end.map_or(content, |(at, _)| &content[..at]);
    let mut start: String = start.chars().filter(is_shown).map(one).collect();
    if end.is_some() {
        start.push('…');
    }
    start
}

fn has_left(l: &Localizer, title: &str) -> String {
    let channel = title.trim_start_matches('#');
    l.tr_args(Key::ChannelLeft, &args!(channel = channel))
}

fn is_refused(message: &Pending) -> bool {
    matches!(message.state, State::Refused(_))
}

/// Why the draft stays where it is.
fn not_taken(why: Refusal) -> Key {
    match why {
        Refusal::TooLong => Key::MessageTooLong,
        _ => Key::MessageNotSent,
    }
}

/// Why the server did not take a message.
fn refused(why: Refusal) -> Key {
    match why {
        Refusal::TooLong => Key::RefusedTooLong,
        Refusal::NotAllowed => Key::RefusedNotAllowed,
        Refusal::NoFiles => Key::RefusedNoFiles,
        Refusal::FileGone => Key::RefusedFileGone,
        Refusal::FileTooLong => Key::RefusedFileTooLong,
        Refusal::NoRoom => Key::RefusedNoRoom,
        Refusal::Other => Key::RefusedOther,
    }
}
