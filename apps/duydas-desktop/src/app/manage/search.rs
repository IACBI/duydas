//! Looking for messages by their words (ADR 0113), and one that was found among those around it.

use std::collections::BTreeSet;
use std::fmt;

use duydas_core::search::Query;
use duydas_i18n::{Key, Localizer, args, local_time};
use duydas_proto::requests::{Channel, FoundMessage, FoundMessages, FoundPlace, HistoryMessage};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    ButtonStyle, ContainerStyle, Jump, button, checkbox, column, container, row, text, virtual_list,
};
use duydas_toolkit::{Alignment, Element, Length, Theme, Weight};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::moderation::{in_row, labelled, two_lines, when};
use super::{Keys, List, Message, Outcome, Page, Pages, Place, act, card, failed, manage, quiet};
use crate::app::conversation::{self, author, files::gist_of, one_line};
use crate::backend::{Command, Manage, Managed, Private, Unmanaged};

/// How much of a message is in the list, in characters.
const LONGEST_START: usize = 300;
/// So much of it is kept, in bytes. The rest is asked for with those around it.
const KEPT: usize = 2000;
/// How much of what was looked for is above the list.
const LONGEST_TEXT: usize = 60;

const MARK_WIDTH: f32 = 2.0;

#[derive(Clone)]
pub(crate) enum SearchMessage {
    Edit(Action),
    /// Only in the channel that is shown, or in all.
    Only,
    Find,
    /// Those after the last one here.
    More,
    /// The one with this number in this channel, and those around it.
    Around(u64, u64),
    /// Back to what was found.
    Back,
}

impl fmt::Debug for SearchMessage {
    /// Without what is typed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Edit(_) => f.write_str("Edit(..)"),
            Self::Only => f.write_str("Only"),
            Self::Find => f.write_str("Find"),
            Self::More => f.write_str("More"),
            Self::Around(channel, sequence) => write!(f, "Around({channel}, {sequence})"),
            Self::Back => f.write_str("Back"),
        }
    }
}

/// A message that was found, and those around it.
struct Around {
    channel_id: u64,
    /// The name that it had then, without the leading #.
    channel: String,
    sequence: u64,
    /// The oldest one first.
    messages: List<HistoryMessage>,
}

/// What these pages show.
pub(super) struct Search {
    typed: Content,
    is_only: bool,
    /// The first page of what is in the list, or will be.
    asked: Option<Manage>,
    /// The name of the channel that it is only for, as it was then.
    only: Option<String>,
    found: List<(u64, HistoryMessage)>,
    /// Where the server goes on.
    next: Option<FoundPlace>,
    /// Those are on their way.
    is_going_on: bool,
    /// A screen reader is still to be told of so many that came. The first ones are `true`.
    came: Option<(usize, bool)>,
    around: Option<Around>,
    /// A screen reader is still to be told that the message there is deleted.
    is_gone_untold: bool,
    /// What was looked for last does not hold any more. It is said while nothing else is asked.
    is_old: bool,
    /// A screen reader is still to be told so.
    is_old_untold: bool,
    /// Counts how often the list around a message goes to it.
    jumps: u64,
    /// Channels and numbers of what was deleted since the first search. An answer that was on its way
    /// then may still have it.
    gone: BTreeSet<(u64, u64)>,
    /// Counts the logs that these numbers were of.
    turn: u64,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            typed: Content::new(),
            is_only: false,
            asked: None,
            only: None,
            found: List::Loading,
            next: None,
            is_going_on: false,
            came: None,
            around: None,
            is_gone_untold: false,
            is_old: false,
            is_old_untold: false,
            jumps: 0,
            gone: BTreeSet::new(),
            turn: 0,
        }
    }

    /// The channel of the message that the page is about.
    pub(super) fn channel(&self) -> &str {
        self.around.as_ref().map_or("", |around| &around.channel)
    }
}

impl Pages {
    pub(super) fn update_search(
        &mut self,
        message: SearchMessage,
        place: Place<'_>,
    ) -> Option<Command> {
        match message {
            SearchMessage::Edit(action) => {
                self.search.typed.perform(action);
                self.keys.0 = Keys::Stay;
                None
            }
            SearchMessage::Only => {
                self.search.is_only = !self.search.is_only;
                None
            }
            SearchMessage::Find => self.search_for(place),
            SearchMessage::More => {
                let before = self.search.next.clone()?;
                if self.search.is_going_on {
                    return None;
                }
                self.search.is_going_on = true;
                self.outcome = None;
                let first = self.search.asked.clone()?;
                Some(Command::Manage(after(first, before)))
            }
            SearchMessage::Around(channel_id, sequence) => {
                let around = Around {
                    channel_id,
                    channel: place.name_of(channel_id)?,
                    sequence,
                    messages: List::Loading,
                };
                self.search.around = Some(around);
                self.search.jumps += 1;
                self.outcome = None;
                self.page = Page::Found;
                self.send_keys(Keys::Close);
                self.load_search()
            }
            SearchMessage::Back => {
                self.back_to_found();
                None
            }
        }
    }

    fn search_for(&mut self, place: Place<'_>) -> Option<Command> {
        // Line breaks are as good as spaces here.
        let typed = self.search.typed.text().to_owned();
        if let Err(why) = Query::new(&typed) {
            self.tell(Outcome::Search(why));
            self.send_keys(Keys::Field);
            return None;
        }
        let only = place.shown.filter(|_| self.search.is_only);
        let first = Manage::Search {
            text: Private(typed),
            channel_id: only.unwrap_or(0),
            before: None,
            turn: self.search.turn,
        };
        self.outcome = None;
        if matches!(self.keys.0, Keys::Found(..)) {
            self.keep_keys();
        }
        self.search.only = only.and_then(|only| place.name_of(only));
        self.search.asked = Some(first.clone());
        self.search.found = List::Loading;
        self.search.next = None;
        self.search.is_going_on = false;
        self.revision += 1;
        Some(Command::Manage(first))
    }

    /// Asks once more for what did not come.
    pub(super) fn load_search(&mut self) -> Option<Command> {
        if self.page == Page::Found {
            let around = self.search.around.as_mut()?;
            around.messages = List::Loading;
            return Some(Command::Manage(Manage::Around {
                channel_id: around.channel_id,
                sequence: around.sequence,
                turn: self.search.turn,
            }));
        }
        let first = self.search.asked.clone()?;
        if !matches!(self.search.found, List::Failed) {
            return None;
        }
        self.outcome = None;
        self.search.found = List::Loading;
        Some(Command::Manage(first))
    }

    /// Takes the answer, if it is to one of these. The user may have looked for something else
    /// meanwhile.
    pub(super) fn hear_search(
        &mut self,
        what: &Manage,
        answer: Result<Managed, Unmanaged>,
        place: Place<'_>,
    ) {
        match what {
            Manage::Search { before: None, .. } if self.search.asked.as_ref() == Some(what) => {
                if !matches!(self.search.found, List::Loading) {
                    return;
                }
                self.search.found = match answer {
                    Ok(Managed::Found(found)) => {
                        // What was wrong with a later one was said, and is not about these.
                        if matches!(self.outcome, Some(Outcome::Search(_))) {
                            self.outcome = None;
                        }
                        let messages = self.take_found(found, place);
                        self.search.came = Some((messages.len(), true));
                        List::Here(messages)
                    }
                    answer => {
                        self.not_found(what, answer);
                        List::Failed
                    }
                };
            }
            Manage::Search {
                before: Some(before),
                ..
            } => {
                let first = self.search.asked.clone();
                let is_next = first.is_some_and(|first| after(first, before.clone()) == *what)
                    && self.search.next.as_ref() == Some(before);
                if !is_next || !std::mem::take(&mut self.search.is_going_on) {
                    return;
                }
                match answer {
                    Ok(Managed::Found(found)) => {
                        let mut messages = self.take_found(found, place);
                        if let List::Here(all) = &mut self.search.found {
                            // Each is once in the list, whatever the server says.
                            let there: BTreeSet<_> =
                                all.iter().map(|(of, it)| (*of, it.sequence)).collect();
                            messages.retain(|(of, it)| !there.contains(&(*of, it.sequence)));
                            self.search.came = Some((messages.len(), false));
                            all.append(&mut messages);
                        }
                    }
                    answer => self.not_found(what, answer),
                }
            }
            Manage::Around {
                channel_id,
                sequence,
                turn,
            } if *turn == self.search.turn => {
                let asked = self.search.around.as_mut();
                let Some(around) = asked.filter(|around| {
                    (around.channel_id, around.sequence) == (*channel_id, *sequence)
                        && matches!(around.messages, List::Loading)
                }) else {
                    return;
                };
                around.messages = match answer {
                    Ok(Managed::Around(mut messages)) => {
                        messages.reverse();
                        let gone = &self.search.gone;
                        messages.retain(|it| !gone.contains(&(*channel_id, it.sequence)));
                        List::Here(messages)
                    }
                    _ => List::Failed,
                };
                let has_failed = matches!(around.messages, List::Failed);
                self.search.is_gone_untold =
                    !has_failed && !around.messages.has(|it| it.sequence == *sequence);
                self.search.jumps += 1;
                self.is_failure_untold |= self.page == Page::Found && has_failed;
            }
            _ => return,
        }
        self.revision += 1;
    }

    /// Without what was deleted or taken from the user since the server read it.
    fn take_found(&mut self, found: FoundMessages, place: Place<'_>) -> Vec<(u64, HistoryMessage)> {
        self.search.next = found.next;
        let messages = found.messages.into_iter();
        let one = |found: FoundMessage| Some((found.channel_id, start_of(found.message?)));
        let gone = &self.search.gone;
        let is_there = |(channel_id, message): &(u64, HistoryMessage)| {
            !gone.contains(&(*channel_id, message.sequence))
                && place.channels.iter().any(|it| it.id == *channel_id)
        };
        messages.filter_map(one).filter(is_there).collect()
    }

    /// Elsewhere it would seem to be about what is done there.
    fn not_found(&mut self, what: &Manage, answer: Result<Managed, Unmanaged>) {
        if self.page == Page::Search {
            let why = answer.err().unwrap_or(Unmanaged::Failed);
            self.tell(Outcome::Not(what.clone(), why));
        }
    }

    /// Nobody comes back to it other than from the list.
    pub(super) fn leave_around(&mut self) {
        self.search.around = None;
    }

    /// Back to the list, where the user was in it.
    fn back_to_found(&mut self) {
        let was = self.search.around.take();
        if self.page != Page::Found {
            return;
        }
        self.page = Page::Search;
        let is_there = was.as_ref().is_some_and(|was| {
            let is_it = |(channel_id, message): &(u64, HistoryMessage)| {
                (*channel_id, message.sequence) == (was.channel_id, was.sequence)
            };
            self.search.found.has(is_it)
        });
        self.send_keys(match was.filter(|_| is_there) {
            Some(was) => Keys::Found(was.channel_id, was.sequence),
            None => Keys::Field,
        });
    }

    /// Takes away what the user may not see any more, or nobody.
    fn keep_found(&mut self, is_kept: impl Fn(u64, u64) -> bool) {
        let mut is_changed = false;
        if let List::Here(found) = &mut self.search.found {
            let before = found.len();
            found.retain(|(channel_id, message)| is_kept(*channel_id, message.sequence));
            is_changed = found.len() < before;
        }
        if let Some(around) = &mut self.search.around
            && let List::Here(messages) = &mut around.messages
        {
            let (before, channel_id) = (messages.len(), around.channel_id);
            messages.retain(|message| is_kept(channel_id, message.sequence));
            is_changed |= messages.len() < before;
        }
        if is_changed {
            self.revision += 1;
        }
    }

    /// The user is in these channels.
    pub(super) fn search_in(&mut self, channels: &[Channel]) {
        let is_in = |channel_id| channels.iter().any(|channel| channel.id == channel_id);
        self.keep_found(|channel_id, _| is_in(channel_id));
        if let Some(Manage::Search { channel_id, .. }) = self.search.asked
            && channel_id != 0
            && !is_in(channel_id)
        {
            // There is nothing more to be found there.
            self.forget_failure();
            self.search.is_old = true;
            self.search.is_old_untold = true;
            self.search.asked = None;
            self.search.found = List::Loading;
            self.search.next = None;
            self.search.is_going_on = false;
        }
        let around = self.search.around.as_ref();
        if around.is_some_and(|around| !is_in(around.channel_id)) {
            self.search.around = None;
            self.is_loss_untold |= self.page == Page::Found;
            self.leave_found();
        }
    }

    /// The message is not there any more that the page is about. The user may be elsewhere in the
    /// window, so the keys stay where they are, and the field takes them if that goes away.
    fn leave_found(&mut self) {
        if self.page == Page::Found {
            self.page = Page::Search;
            self.keep_keys();
        }
    }

    pub(in super::super) fn found_is_deleted(&mut self, channel_id: u64, sequence: u64) {
        if self.search.asked.is_some() {
            self.search.gone.insert((channel_id, sequence));
        }
        let around = self.search.around.as_ref();
        // The answer may have come without it already.
        self.search.is_gone_untold |= around.is_some_and(|around| {
            (around.channel_id, around.sequence) == (channel_id, sequence)
                && around.messages.has(|it| it.sequence == sequence)
        });
        self.keep_found(|of, number| (of, number) != (channel_id, sequence));
    }

    /// Something may be deleted there, and nobody says what.
    pub(in super::super) fn found_may_be_gone(&mut self, channel_id: u64) {
        let around = self.search.around.as_ref();
        let is_around = around.is_some_and(|around| around.channel_id == channel_id);
        let is_asked = matches!(self.search.asked, Some(Manage::Search { channel_id: of, .. })
            if of == 0 || of == channel_id);
        let is_coming = matches!(self.search.found, List::Loading) || self.search.is_going_on;
        let is_found = self.search.found.has(|(of, _)| *of == channel_id);
        if is_around || is_found || (is_asked && is_coming) {
            self.forget_found();
        }
    }

    /// What is said of a search that is forgotten.
    fn forget_failure(&mut self) {
        if matches!(self.outcome, Some(Outcome::Not(Manage::Search { .. }, _))) {
            self.outcome = None;
        }
    }

    /// The numbers can be of other messages now. It is not looked for again by itself, as this can
    /// come for each channel, and the server allows only so many searches.
    pub(in super::super) fn forget_found(&mut self) {
        self.forget_failure();
        let was_asked = self.search.asked.is_some();
        self.search = Search {
            is_old: self.search.is_old || was_asked,
            is_old_untold: self.search.is_old_untold || was_asked,
            typed: std::mem::take(&mut self.search.typed),
            is_only: self.search.is_only,
            turn: self.search.turn + 1,
            ..Search::new()
        };
        if matches!(self.keys.0, Keys::Found(..)) {
            self.keep_keys();
        }
        self.leave_found();
        self.revision += 1;
    }

    /// What a screen reader is to be told of what came.
    pub(super) fn take_found_came(&mut self, l: &Localizer) -> Option<String> {
        if std::mem::take(&mut self.search.is_gone_untold) && self.page == Page::Found {
            return Some(l.tr(Key::SearchGone));
        }
        if std::mem::take(&mut self.search.is_old_untold) && self.page == Page::Search {
            return Some(l.tr(Key::SearchAgain));
        }
        let (came, is_first) = self.search.came.take()?;
        if self.page != Page::Search {
            return None;
        }
        if came == 0 {
            let is_empty = !self.search.found.has(|_| true) && self.search.next.is_none();
            return is_empty.then(|| l.tr(Key::SearchNone));
        }
        let key = if !is_first {
            Key::SearchMoreCame
        } else if self.search.next.is_some() {
            Key::SearchFoundMore
        } else {
            Key::SearchFound
        };
        let count = i64::try_from(came).unwrap_or(i64::MAX);
        let shown = l.format_integer(count);
        Some(l.tr_args(key, &args!(count = count, countText = shown)))
    }

    pub(super) fn search_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        place: Place<'a>,
    ) -> Vec<Element<'a, AppMessage>> {
        let send = |message| Message::Search(message);
        let field = self.input(
            l,
            Key::SearchLabel,
            &self.search.typed,
            |action| Message::Search(SearchMessage::Edit(action)),
            send(SearchMessage::Find),
        );
        let find = act(
            l.tr(Key::SearchFind),
            ButtonStyle::Primary,
            Some(send(SearchMessage::Find)),
        );
        let line = row([field, Element::from(find).key("find")])
            .spacing(space::SM)
            .align_items(Alignment::Center);
        let mut parts = vec![
            quiet(l.tr(Key::SearchHint), theme).key("label"),
            Element::from(line).key("search"),
        ];
        if let Some(channel) = place.shown.and_then(|shown| place.name_of(shown)) {
            let only = l.tr_args(Key::SearchOnly, &args!(channel = channel.as_str()));
            let only = checkbox(only, self.search.is_only)
                .on_toggle_maybe(Some(manage(send(SearchMessage::Only))));
            parts.push(Element::from(only).key("only"));
        }
        let outcome = self.outcome(l, theme);
        let is_told = matches!(self.outcome, Some(Outcome::Not(Manage::Search { .. }, _)));
        parts.extend(outcome);
        let Some(Manage::Search { text: asked, .. }) = &self.search.asked else {
            if self.search.is_old {
                parts.push(quiet(l.tr(Key::SearchAgain), theme).key("again"));
            }
            return parts;
        };
        // The field and the box can say something else by now.
        let asked = one_line(&asked.0, LONGEST_TEXT);
        parts.push(
            quiet(
                match &self.search.only {
                    Some(channel) => l.tr_args(
                        Key::SearchForIn,
                        &args!(text = asked.as_str(), channel = channel.as_str()),
                    ),
                    None => l.tr_args(Key::SearchForAll, &args!(text = asked.as_str())),
                },
                theme,
            )
            .key("asked"),
        );
        match &self.search.found {
            List::Loading => parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading")),
            List::Failed if is_told => {
                let again = Some(Message::Reload);
                let again = act(l.tr(Key::TryAgain), ButtonStyle::Secondary, again);
                parts.push(Element::from(again).key("again"));
            }
            List::Failed => parts.push(failed(l, theme)),
            List::Here(found) if found.is_empty() && self.search.next.is_none() => {
                parts.push(text(l.tr(Key::SearchNone)).into());
            }
            List::Here(found) => {
                let list = virtual_list(
                    found,
                    |(channel_id, message)| (*channel_id, message.sequence),
                    move |(channel_id, message)| {
                        self.found_row(l, theme, place, *channel_id, message)
                    },
                )
                .spacing(space::XS)
                .estimate(two_lines())
                .revision(self.revision)
                .browsable(true)
                .catch_focus(true)
                .label(l.tr(Key::SearchList));
                // The row has to be there for its button to take the keys.
                let list = match self.keys {
                    (Keys::Found(channel_id, sequence), revision) => {
                        list.jump(revision, Jump::to(&(channel_id, sequence)))
                    }
                    _ => list,
                };
                parts.push(Element::from(list).key("found"));
                if self.search.next.is_some() {
                    // Another press does nothing until the answer is there. If the button could not
                    // be pressed, it would lose the keys, and to give them back would take them from
                    // where the user has gone meanwhile.
                    let more = Some(send(SearchMessage::More));
                    let more = act(l.tr(Key::SearchMore), ButtonStyle::Secondary, more);
                    parts.push(Element::from(more).key("more"));
                }
            }
        }
        parts
    }

    fn found_row<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        place: Place<'_>,
        channel_id: u64,
        message: &HistoryMessage,
    ) -> Element<'a, AppMessage> {
        let channel = place.name_of(channel_id).unwrap_or_default();
        let time = when(l, local_time(message.created_at_ms));
        let head = [author(l, message), format!("#{channel}"), time].join(" · ");
        let head = text(head)
            .size(type_scale::CAPTION)
            .color(theme.text_muted)
            .weight(Weight::Semibold)
            .width(Length::Fill);
        let around = SearchMessage::Around(channel_id, message.sequence);
        let show = in_row(l.tr(Key::SearchShow))
            .on_press(manage(Message::Search(around)))
            .label(labelled(l, Key::SearchShowLabel, message));
        let show = self.with_keys(show, Keys::Found(channel_id, message.sequence));
        let head = row([head.into(), show])
            .spacing(space::SM)
            .align_items(Alignment::Center);
        let start = one_line(gist_of(message), LONGEST_START);
        let lines = column([head.into(), text(start).size(type_scale::BODY).into()]);
        container(lines)
            .padding(space::SM)
            .width(Length::Fill)
            .style(card(theme))
            .into()
    }

    /// The message that was found, among those around it.
    pub(super) fn found_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        let Some(around) = &self.search.around else {
            return Vec::new();
        };
        let (channel_id, sequence) = (around.channel_id, around.sequence);
        let back = act(
            l.tr(Key::SearchBack),
            ButtonStyle::Secondary,
            Some(Message::Search(SearchMessage::Back)),
        );
        let channel = args!(channel = around.channel.as_str());
        let open = button(text(l.tr_args(Key::SearchOpenChannel, &channel)))
            .style(ButtonStyle::Secondary)
            .on_press(AppMessage::Conversation(conversation::Message::ShowAt(
                channel_id, sequence,
            )))
            .padding(space::SM);
        let buttons = row([
            self.with_keys(back, Keys::Close),
            Element::from(open).key("open"),
        ])
        .spacing(space::SM);
        let mut parts = vec![Element::from(buttons).key("back")];
        let messages = match &around.messages {
            List::Loading => {
                parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading"));
                return parts;
            }
            List::Failed => {
                parts.push(failed(l, theme));
                return parts;
            }
            List::Here(messages) => messages,
        };
        if !messages.iter().any(|message| message.sequence == sequence) {
            parts.push(quiet(l.tr(Key::SearchGone), theme).key("gone"));
        }
        let list = virtual_list(
            messages,
            |message| message.sequence,
            move |message| around_row(l, theme, message, message.sequence == sequence),
        )
        .spacing(space::XS)
        .estimate(two_lines())
        .revision(self.revision)
        .jump(self.search.jumps, Jump::to(&sequence))
        .browsable(true)
        .label(l.tr(Key::MessageHistory));
        parts.push(Element::from(list).key(("around", channel_id, sequence)));
        parts
    }
}

/// As much of a message as is in the list, so that many pages do not take much room.
fn start_of(mut message: HistoryMessage) -> HistoryMessage {
    let end = message.content.floor_char_boundary(KEPT);
    message.content.truncate(end);
    message.content.shrink_to_fit();
    message.send_id = Vec::new();
    message.reactions = Vec::new();
    message
}

/// The same search, from that place on.
fn after(first: Manage, place: FoundPlace) -> Manage {
    match first {
        Manage::Search {
            text,
            channel_id,
            turn,
            ..
        } => Manage::Search {
            text,
            channel_id,
            before: Some(place),
            turn,
        },
        other => other,
    }
}

fn around_row<'a>(
    l: &Localizer,
    theme: Theme,
    message: &HistoryMessage,
    is_it: bool,
) -> Element<'a, AppMessage> {
    let time = when(l, local_time(message.created_at_ms));
    let head = text([author(l, message), time].join(" · "))
        .size(type_scale::CAPTION)
        .color(theme.text_muted)
        .weight(Weight::Semibold);
    // Nobody has to tell colors apart to see which one it is.
    let mark = is_it.then(|| quiet(l.tr(Key::SearchThis), theme));
    let content = (!message.content.is_empty())
        .then(|| text(message.content.clone()).size(type_scale::BODY).into());
    let names = message
        .files
        .iter()
        .map(|file| quiet(file.name.clone(), theme));
    let lines = [head.into()].into_iter().chain(mark);
    let lines = lines.chain(content).chain(names);
    let style = ContainerStyle {
        border: is_it.then_some((theme.primary, MARK_WIDTH)),
        ..card(theme)
    };
    container(column(lines))
        .padding(space::SM)
        .width(Length::Fill)
        .style(style)
        .into()
}
