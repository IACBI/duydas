//! Files in the messages, and beside the message that the user writes (ADR 0108).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use duydas_client::attached::{Attached, UploadId};
use duydas_core::permissions::Permissions;
use duydas_core::{MOST_FILES, shown_file_name};
use duydas_i18n::{Key, Localizer, args};
use duydas_proto::requests::HistoryMessage;
use duydas_proto::v1::File;
use duydas_toolkit::widgets::{
    ButtonStyle, button, column, container, row, scrollable, text, wrap,
};
use duydas_toolkit::{Alignment, Element, Length, Padding, Theme};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::manage::{Page, in_row};
use super::{Alert, Conversation, Message, Row};
use crate::app::icons;
use crate::backend::{Command, Pending, Private, State, Unattachable, Unsaved};

/// The button of a file does something else after each press, and the second click of two that
/// belong together is not meant for that.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// The chosen files scroll beyond this height, so that the messages and the composer keep their room
/// in a small window.
const CHOSEN_MAX_HEIGHT: f32 = 120.0;

/// So many characters of the name of a chosen file are there, half of them of its end, which tells
/// what it is. With more, there is no room for its button in a small window.
const CHOSEN_NAME: usize = 24;

/// Wide characters go on in another line beyond this, also so that the button has room.
const CHOSEN_NAME_WIDTH: f32 = 240.0;

/// How wide the line with a file is at most.
const FILE_WIDTH: f32 = 480.0;

/// A message waits so long for files that are still looked at. They go with the next one then.
const LONGEST_LOOK: Duration = Duration::from_secs(10);

/// What the conversation knows of files.
#[derive(Default)]
pub(super) struct Files {
    /// The longest one that the server takes, once it said so. 0 if it takes none.
    longest: Option<u64>,
    /// Those that go with the next message, for each channel.
    chosen: HashMap<u64, Vec<Attached>>,
    /// How often files are looked at now for each channel, and since when.
    looks: HashMap<u64, (usize, Instant)>,
    /// The dialog is to be opened.
    is_asked: bool,
    /// Where the files go that the user chooses in the dialog.
    channel_id: Option<u64>,
    /// Where files were chosen that cannot be sent, and why.
    not_chosen: Option<(u64, Vec<NotChosen>)>,
    /// What became of those that the user wanted to save, by their number.
    saves: HashMap<u64, Save>,
}

/// Why something does not go with the next message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NotChosen {
    /// The file with this name.
    File(String, Unattachable),
    /// The file with this name is longer than the server takes.
    TooLong(String),
    TooMany,
    /// The system did not open its dialog.
    NoDialog,
}

impl NotChosen {
    fn is_like(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(_, one), Self::File(_, other)) => one == other,
            (one, other) => std::mem::discriminant(one) == std::mem::discriminant(other),
        }
    }

    fn say(&self, l: &Localizer, longest: u64) -> String {
        let named = |key, name: &str| l.tr_args(key, &args!(name = name));
        match self {
            Self::File(name, Unattachable::NotAFile) => named(Key::AttachNotAFile, name),
            Self::File(name, Unattachable::Unreadable) => named(Key::AttachUnreadable, name),
            Self::TooLong(name) => {
                let longest = size(l, longest);
                let args = args!(name = name.as_str(), size = longest.as_str());
                l.tr_args(Key::AttachTooLong, &args)
            }
            Self::TooMany => {
                let most = l.format_integer(MOST_FILES as i64);
                l.tr_args(Key::AttachTooMany, &args!(countText = most.as_str()))
            }
            Self::NoDialog => l.tr(Key::AttachNoDialog),
        }
    }
}

/// A file that the user wanted to save.
struct Save {
    name: String,
    how: Saving,
    /// Since when.
    since: Instant,
}

enum Saving {
    /// So many bytes are there.
    Going(u64),
    Stopped,
    There(PathBuf),
    Not(Unsaved),
}

impl Save {
    fn new(name: String, how: Saving) -> Self {
        Self {
            name,
            how,
            since: Instant::now(),
        }
    }

    fn is_just_so(&self) -> bool {
        self.since.elapsed() < DOUBLE_CLICK
    }
}

impl Conversation {
    fn may_attach(&self) -> bool {
        let needed = Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
        self.files.longest != Some(0) && self.pages.may(needed)
    }

    pub(super) fn takes_files_of(&mut self, longest: u64) {
        self.files.longest = Some(longest);
    }

    /// The user wants to choose files.
    pub(super) fn ask_for_files(&mut self) {
        // If the dialog is open already, they go here now.
        self.files.channel_id = self.shown;
        self.files.is_asked = self.shown.is_some();
    }

    /// Whether the dialog is to be opened, once.
    pub(crate) fn take_asks_for_files(&mut self) -> bool {
        std::mem::take(&mut self.files.is_asked)
    }

    pub(super) fn chosen(&mut self, paths: Option<Vec<PathBuf>>) -> Option<Command> {
        let channel_id = self.files.channel_id.take()?;
        self.send_keys_to_composer();
        let Some(paths) = paths else {
            self.do_not_choose(channel_id, vec![NotChosen::NoDialog]);
            return None;
        };
        self.look_at(channel_id, paths)
    }

    /// Whether files can be dropped on the window: where the button for them is.
    pub(crate) fn takes_files(&self) -> bool {
        self.shown.is_some() && self.pages.page == Page::Messages && self.may_attach()
    }

    pub(super) fn dropped(&mut self, paths: Vec<PathBuf>) -> Option<Command> {
        let channel_id = self.shown.filter(|_| self.takes_files())?;
        self.send_keys_to_composer();
        self.look_at(channel_id, paths)
    }

    fn look_at(&mut self, channel_id: u64, paths: Vec<PathBuf>) -> Option<Command> {
        if paths.is_empty() {
            return None;
        }
        let look = self.files.looks.entry(channel_id);
        let (count, since) = look.or_insert_with(|| (0, Instant::now()));
        *count += 1;
        *since = Instant::now();
        let paths = Private(paths);
        Some(Command::Attach { channel_id, paths })
    }

    /// Files are looked at that go with the message of the channel that is shown.
    pub(super) fn is_attaching(&self) -> bool {
        let shown = self.shown.as_ref();
        shown.is_some_and(|id| self.files.looks.contains_key(id))
    }

    /// Whether the message can go now. If not, it says why.
    pub(super) fn are_files_ready(&mut self, channel_id: u64) -> bool {
        let look = self.files.looks.get(&channel_id);
        if look.is_some_and(|(_, since)| since.elapsed() < LONGEST_LOOK) {
            self.alerts.push(Alert::Attaching);
            return false;
        }
        // Those of a message that could not be sent came back to others.
        let chosen = self.files.chosen.get(&channel_id);
        if chosen.is_some_and(|chosen| chosen.len() > MOST_FILES) {
            self.do_not_choose(channel_id, vec![NotChosen::TooMany]);
            return false;
        }
        true
    }

    /// These were looked at, and are there.
    pub(super) fn attach(
        &mut self,
        channel_id: u64,
        files: Vec<Attached>,
        not: Vec<(Private<String>, Unattachable)>,
    ) {
        if let Some((count, _)) = self.files.looks.get_mut(&channel_id) {
            *count -= 1;
            if *count == 0 {
                self.files.looks.remove(&channel_id);
            }
        }
        if !self.is_in(channel_id) {
            return;
        }
        let not = not.into_iter();
        let mut not: Vec<_> = not
            .map(|(name, why)| NotChosen::File(name.0, why))
            .collect();
        let chosen = self.files.chosen.entry(channel_id).or_default();
        let before = chosen.len();
        for file in files {
            if self.files.longest.is_some_and(|most| file.bytes > most) {
                not.push(NotChosen::TooLong(file.name));
            } else if chosen.len() >= MOST_FILES {
                not.push(NotChosen::TooMany);
            } else {
                chosen.push(file);
            }
        }
        let added = chosen.len() - before;
        if added > 0 && self.shown == Some(channel_id) {
            self.alerts.push(Alert::Attached(added));
        }
        self.do_not_choose(channel_id, not);
    }

    /// One of a kind is enough to say.
    fn do_not_choose(&mut self, channel_id: u64, all: Vec<NotChosen>) {
        let mut kinds: Vec<NotChosen> = Vec::new();
        for not in all {
            if !kinds.iter().any(|kind| kind.is_like(&not)) {
                kinds.push(not);
            }
        }
        // In another channel it is on the screen once the user is there again.
        if self.shown == Some(channel_id) {
            let alerts = kinds.iter().cloned().map(Alert::NotChosen);
            self.alerts.extend(alerts);
        }
        self.files.not_chosen = (!kinds.is_empty()).then_some((channel_id, kinds));
    }

    pub(super) fn say_not_chosen(&self, l: &Localizer, not: &NotChosen) -> String {
        not.say(l, self.files.longest.unwrap_or_default())
    }

    /// The user does not want to send this one after all.
    pub(super) fn detach(&mut self, upload_id: UploadId) {
        let channel_id = self.shown.unwrap_or_default();
        if let Some(chosen) = self.files.chosen.get_mut(&channel_id) {
            chosen.retain(|file| file.upload_id != upload_id);
        }
        self.files.not_chosen = None;
        // The button that has the keys goes away.
        self.send_keys_to_composer();
    }

    /// Those that go with the message that is sent now.
    pub(super) fn take_files(&mut self, channel_id: u64) -> Vec<Attached> {
        self.files.not_chosen = None;
        self.files.chosen.remove(&channel_id).unwrap_or_default()
    }

    pub(super) fn has_files(&self, channel_id: u64) -> bool {
        let chosen = self.files.chosen.get(&channel_id);
        chosen.is_some_and(|chosen| !chosen.is_empty())
    }

    /// Those of a message that could not be sent come before the ones that were chosen since.
    pub(super) fn give_back_files(&mut self, channel_id: u64, mut files: Vec<Attached>) {
        if !files.is_empty() {
            let chosen = self.files.chosen.entry(channel_id).or_default();
            files.append(chosen);
            *chosen = files;
        }
    }

    /// Only those of the channels in which the user is stay.
    pub(super) fn keep_files_of(&mut self, is_here: impl Fn(u64) -> bool) {
        self.files.chosen.retain(|id, _| is_here(*id));
        self.files.looks.retain(|id, _| is_here(*id));
        self.files.channel_id = self.files.channel_id.filter(|id| is_here(*id));
    }

    /// The files with the numbers from before may be others now.
    pub(super) fn forget_saves(&mut self) {
        self.files.saves.clear();
        self.revision += 1;
    }

    pub(super) fn save(&mut self, file_id: u64) -> Option<Command> {
        if let Some(save) = self.files.saves.get(&file_id)
            && (save.is_just_so() || !matches!(save.how, Saving::Not(_) | Saving::Stopped))
        {
            return None;
        }
        let written = self.rows.iter().filter_map(|row| match row {
            Row::Written(written) => Some(&written.message),
            Row::Day { .. } | Row::Pending(_) => None,
        });
        let mut files = written.flat_map(|message| &message.files);
        let file = files.find(|file| file.id == file_id)?.clone();
        let save = Save::new(shown_file_name(&file.name).into_owned(), Saving::Going(0));
        self.files.saves.insert(file_id, save);
        self.revision += 1;
        let logs = self.logs;
        Some(Command::Save { file, logs })
    }

    pub(super) fn stop_saving(&mut self, file_id: u64) -> Option<Command> {
        let save = self.files.saves.get_mut(&file_id)?;
        if save.is_just_so() || !matches!(save.how, Saving::Going(_)) {
            return None;
        }
        *save = Save::new(std::mem::take(&mut save.name), Saving::Stopped);
        self.revision += 1;
        Some(Command::StopSaving(file_id))
    }

    pub(super) fn show_in_folder(&self, file_id: u64) -> Option<Command> {
        let save = self.files.saves.get(&file_id)?;
        match &save.how {
            Saving::There(path) if !save.is_just_so() => {
                Some(Command::ShowInFolder(Private(path.clone())))
            }
            _ => None,
        }
    }

    pub(super) fn hear_saving(&mut self, file_id: u64, bytes: u64) {
        if let Some(save) = self.files.saves.get_mut(&file_id)
            && let Saving::Going(there) = &mut save.how
        {
            *there = bytes;
            self.revision += 1;
        }
    }

    pub(super) fn hear_saved(&mut self, file_id: u64, saved: Result<Private<PathBuf>, Unsaved>) {
        // Otherwise the user has stopped it, or the number is that of another file by now.
        if let Some(save) = self.files.saves.get_mut(&file_id)
            && matches!(save.how, Saving::Going(_))
        {
            let why = saved.as_ref().err().copied();
            self.alerts.push(Alert::Saved(save.name.clone(), why));
            let how = saved.map_or_else(Saving::Not, |path| Saving::There(path.0));
            *save = Save::new(std::mem::take(&mut save.name), how);
            self.revision += 1;
        }
    }

    /// Below what is written in a message: its files, and what the user can do with them.
    pub(super) fn files_of<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        message: &'a HistoryMessage,
    ) -> Option<Element<'a, AppMessage>> {
        let files = message.files.iter();
        let files = files.map(|file| self.file(l, theme, file).key(file.id));
        listed(files)
    }

    fn file<'a>(&self, l: &Localizer, theme: Theme, file: &'a File) -> Element<'a, AppMessage> {
        let id = file.id;
        let save = self.files.saves.get(&id);
        let (key, label, message) = match save.map(|save| &save.how) {
            None | Some(Saving::Not(_) | Saving::Stopped) => {
                (Key::FileSave, Key::FileSaveLabel, Message::Save(id))
            }
            Some(Saving::Going(_)) => (Key::FileStop, Key::FileStopLabel, Message::StopSaving(id)),
            Some(Saving::There(_)) => {
                (Key::FileShow, Key::FileShowLabel, Message::ShowInFolder(id))
            }
        };
        // It stays the same one whatever it does, and keeps the keys.
        let name = shown_file_name(&file.name);
        let button = in_row(l.tr(key))
            .style(ButtonStyle::Text)
            .label(l.tr_args(label, &args!(name = &*name)))
            .on_press(AppMessage::Conversation(message));
        let all = size(l, file.bytes);
        let (said, color) = match save.map(|save| &save.how) {
            None | Some(Saving::Stopped) => (all, theme.text_muted),
            Some(Saving::Going(there)) => {
                let there = size(l, *there);
                let args = args!(done = there.as_str(), size = all.as_str());
                (l.tr_args(Key::FileSaving, &args), theme.text_muted)
            }
            Some(Saving::There(_)) => {
                let args = args!(size = all.as_str());
                (l.tr_args(Key::FileSaved, &args), theme.text_muted)
            }
            Some(Saving::Not(why)) => (l.tr(unsaved(*why)), theme.danger),
        };
        let line = [named(name, said, color), button.into()];
        let line = row(line).spacing(space::SM).align_items(Alignment::Center);
        // In a wide window the button would be far away from the name.
        let line = container(line).width(Length::Fill).max_width(FILE_WIDTH);
        // The same without a picture, so that the line stays the same one when that comes.
        let all = [line.into()].into_iter().chain(self.picture_of(file));
        column(all).spacing(space::XS).into()
    }

    /// The same for a message that the server does not have yet.
    pub(super) fn unsent_files<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        message: &'a Pending,
    ) -> Option<Element<'a, AppMessage>> {
        let files = message.files.iter();
        listed(files.map(|file| named(&file.name, size(l, file.bytes), theme.text_muted)))
    }

    /// Files that were chosen, or cannot be, are above the composer.
    pub(super) fn has_chosen(&self) -> bool {
        let chosen = self.shown.and_then(|id| self.files.chosen.get(&id));
        let not = self.files.not_chosen.as_ref().map(|(id, _)| *id);
        chosen.is_some_and(|it| !it.is_empty()) || (not.is_some() && not == self.shown)
    }

    /// Beside the composer: what is chosen, and what cannot be.
    pub(super) fn chosen_files<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
    ) -> Option<Element<'a, AppMessage>> {
        let chosen = self.shown.and_then(|id| self.files.chosen.get(&id));
        let chosen = chosen.filter(|chosen| !chosen.is_empty());
        let chosen = chosen.map(|chosen| {
            let one = |file: &'a Attached| {
                let bytes = size(l, file.bytes);
                let name = both_ends(&file.name, CHOSEN_NAME / 2);
                let args = args!(name = name.as_str(), size = bytes.as_str());
                let detach = Message::Detach(file.upload_id);
                let remove = button(icons::beside(&icons::CLOSE))
                    .tip(l.tr(Key::FileDetach))
                    .style(ButtonStyle::Text)
                    .on_press(AppMessage::Conversation(detach))
                    .padding(Padding::symmetric(space::XS, space::SM))
                    .label(l.tr_args(Key::FileDetachLabel, &args!(name = file.name.as_str())));
                let said = text(l.tr_args(Key::FileNamed, &args)).size(type_scale::CAPTION);
                let said = container(said).max_width(CHOSEN_NAME_WIDTH);
                let line = row([said.into(), remove.into()]).align_items(Alignment::Center);
                Element::from(line).key(format!("{:?}", file.upload_id))
            };
            Element::from(wrap(chosen.iter().map(one)).spacing(space::SM)).key("files")
        });
        let not = self.files.not_chosen.as_ref();
        let not = not.filter(|(channel_id, _)| self.shown == Some(*channel_id));
        let not = not.map(|(_, all)| {
            let lines = all.iter().map(|not| {
                let said = self.say_not_chosen(l, not);
                text(said).color(theme.danger).into()
            });
            Element::from(column(lines)).key("not-chosen")
        });
        // First why something is missing there, where it is in view.
        let all: Vec<_> = not.into_iter().chain(chosen).collect();
        (!all.is_empty()).then(|| {
            let all = scrollable(column(all).spacing(space::XS));
            let all = all.width(Length::Fill).height(Length::Shrink);
            let all = container(all).max_height(CHOSEN_MAX_HEIGHT);
            Element::from(all).key("files")
        })
    }

    pub(super) fn attach_button<'a>(&self, l: &Localizer) -> Option<Element<'a, AppMessage>> {
        self.may_attach().then(|| {
            let attach = icons::alone(&icons::ATTACH, l.tr(Key::ComposerAttach))
                .style(ButtonStyle::Row)
                .on_press(AppMessage::Conversation(Message::Attach))
                .padding(space::MD);
            Element::from(attach).key("attach")
        })
    }
}

fn listed<'a>(
    files: impl Iterator<Item = Element<'a, AppMessage>>,
) -> Option<Element<'a, AppMessage>> {
    let files: Vec<_> = files.collect();
    (!files.is_empty()).then(|| {
        let padding = Padding {
            top: space::XS,
            ..Padding::ZERO
        };
        let files = column(files).spacing(space::XS).padding(padding);
        Element::from(files).key("files")
    })
}

/// The name of a file, and something quieter below it.
fn named<'a>(
    name: impl Into<Cow<'a, str>>,
    said: String,
    color: duydas_toolkit::Color,
) -> Element<'a, AppMessage> {
    column([
        text(name).size(type_scale::BODY).into(),
        text(said).size(type_scale::CAPTION).color(color).into(),
    ])
    .width(Length::Fill)
    .into()
}

/// A name, or so many characters of its beginning and of its end if it has more.
fn both_ends(name: &str, count: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 2 * count {
        return name.to_owned();
    }
    let (start, end) = (&chars[..count], &chars[chars.len() - count..]);
    start.iter().chain(&['…']).chain(end).collect()
}

/// How far the files of a message are, while they are uploaded.
pub(super) fn uploading(l: &Localizer, message: &Pending) -> Option<String> {
    let is_going =
        message.state == State::Waiting && message.files.iter().any(|file| file.file_id == 0);
    is_going.then(|| {
        let all = message.files.iter().map(|file| file.bytes);
        let all = size(l, all.fold(0, u64::saturating_add));
        let there = size(l, message.uploaded);
        l.tr_args(
            Key::FilesUploading,
            &args!(done = there.as_str(), size = all.as_str()),
        )
    })
}

pub(super) fn unsaved(why: Unsaved) -> Key {
    match why {
        Unsaved::Gone => Key::FileNotSavedGone,
        Unsaved::Disk => Key::FileNotSavedDisk,
        Unsaved::Unreachable => Key::FileNotSavedUnreachable,
        Unsaved::Failed => Key::FileNotSavedOther,
    }
}

/// What a message says, or the name of its first file if it says nothing.
pub(crate) fn gist<'a>(content: &'a str, mut names: impl Iterator<Item = &'a str>) -> Cow<'a, str> {
    if content.trim_start().is_empty()
        && let Some(name) = names.next()
    {
        shown_file_name(name)
    } else {
        content.into()
    }
}

pub(crate) fn gist_of(message: &HistoryMessage) -> Cow<'_, str> {
    let names = message.files.iter().map(|file| &*file.name);
    gist(&message.content, names)
}

/// A number of bytes as people say it.
pub(crate) fn size(l: &Localizer, bytes: u64) -> String {
    const UNITS: [Key; 3] = [Key::SizeKilobytes, Key::SizeMegabytes, Key::SizeGigabytes];
    let say = |key, tenths: u64| {
        // No comma where it makes no difference.
        let tenths = if tenths < 100 {
            tenths
        } else {
            (tenths + 5) / 10 * 10
        };
        let value = l.format_tenths(i64::try_from(tenths).unwrap_or(i64::MAX));
        l.tr_args(key, &args!(value = value.as_str()))
    };
    if bytes < 1024 {
        return say(Key::SizeBytes, bytes * 10);
    }
    let mut unit = 1024_u64;
    let mut last = (UNITS[0], 0);
    for key in UNITS {
        // Rounded, so that it does not say 1024 of one where it could say 1 of the next.
        last = (key, tenths_of(bytes, unit));
        if last.1 < 10_235 {
            break;
        }
        unit *= 1024;
    }
    say(last.0, last.1)
}

fn tenths_of(bytes: u64, unit: u64) -> u64 {
    let tenths = (u128::from(bytes) * 10 + u128::from(unit) / 2) / u128::from(unit);
    u64::try_from(tenths).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use duydas_i18n::UiLocale;

    use super::*;

    #[test]
    fn a_long_name_has_its_beginning_and_its_end() {
        assert_eq!(both_ends("ğabcd.", 3), "ğabcd.");
        assert_eq!(both_ends("ğabcdeş", 3), "ğab…deş");
    }

    #[test]
    fn a_size_is_short_and_near() {
        let l = Localizer::new(UiLocale::SHIPPED[0]);
        for (bytes, said) in [
            (0, "0 B"),
            (1, "1 B"),
            (1023, "1,023 B"),
            (1024, "1 KB"),
            (1536, "1.5 KB"),
            (10 * 1024 - 1, "10 KB"),
            (10 * 1024 + 700, "11 KB"),
            (1023 * 1024, "1,023 KB"),
            ((1 << 20) - 1, "1 MB"),
            (25 << 20, "25 MB"),
            ((1 << 30) - 1, "1 GB"),
            (3 << 39, "1,536 GB"),
        ] {
            assert_eq!(size(&l, bytes), said, "{bytes}");
        }
        size(&l, u64::MAX);
    }
}
