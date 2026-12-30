//! Removing people from the server and banning them, who is banned, and the record of what was done to
//! others.

use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_i18n::{Key, LocalTime, Localizer, args, local_time};
use duydas_proto::requests::{Act, Ban, Entry, HistoryMessage, Member};
use duydas_toolkit::widgets::{
    Button, ButtonStyle, button, column, container, row, text, virtual_list,
};
use duydas_toolkit::{Alignment, Drawing, Element, Length, Padding, Theme};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::{Keys, List, Message, Outcome, Page, Pages, act, card, failed, manage, quiet};
use crate::app::conversation::files::gist_of;
use crate::app::{icons, initial};
use crate::backend::{Command, Manage, Managed, Unmanaged};

/// Makes the button as high as what is easy to hit, and no higher.
const BUTTON_PADDING: f32 = 3.0;

/// What can be done to someone in the list of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Out {
    /// Out of this channel.
    Channel,
    /// Out of all channels, without their roles and invites.
    Server,
    /// The same, and they cannot sign in any more.
    Ban,
}

impl Out {
    const ALL: [(Self, Permissions); 3] = [
        (Self::Channel, Permissions::MANAGE_CHANNELS),
        (Self::Server, Permissions::KICK_MEMBERS),
        (Self::Ban, Permissions::BAN_MEMBERS),
    ];

    /// The button that does it.
    fn verb(self) -> Key {
        match self {
            Self::Channel => Key::PersonOutOfChannel,
            Self::Server => Key::PersonOutOfServer,
            Self::Ban => Key::PersonBan,
        }
    }
}

/// A small button on a message.
pub(crate) fn in_row<'a>(says: String) -> Button<'a, AppMessage> {
    small(button(text(says).size(type_scale::CAPTION)))
}

/// One that each message has, so that an icon is enough.
fn icon_in_row<'a>(icon: &'static Drawing, says: String) -> Button<'a, AppMessage> {
    small(button(icons::beside(icon)).tip(says))
}

fn small(button: Button<'_, AppMessage>) -> Button<'_, AppMessage> {
    button
        .style(ButtonStyle::Quiet)
        .padding(Padding::symmetric(BUTTON_PADDING, space::XS))
        .in_row(true)
}

/// What a button does, and enough of the message to know to which one.
pub(crate) fn labelled(l: &Localizer, key: Key, message: &HistoryMessage) -> String {
    let start: String = gist_of(message).chars().take(40).collect();
    l.tr_args(key, &args!(start = start.as_str()))
}

/// What these pages show.
pub(super) struct Moderation {
    /// What the user is asked about the person on the page of a channel, if they had to choose.
    pub(super) out: Option<Out>,
    bans: List<Ban>,
    /// There are more than the server says.
    has_more_bans: bool,
    record: List<Entry>,
    /// The server has older entries.
    has_more: bool,
    /// They are on their way.
    is_asked: bool,
    /// How many came, until a screen reader is told.
    came: Option<usize>,
}

impl Moderation {
    pub(super) fn new() -> Self {
        Self {
            out: None,
            bans: List::Loading,
            has_more_bans: false,
            record: List::Loading,
            has_more: false,
            is_asked: false,
            came: None,
        }
    }
}

impl Pages {
    /// What the user may do to this person, as far as the app knows.
    pub(super) fn outs(&self, user_id: u64) -> Vec<Out> {
        if self.is_me(user_id) {
            return Vec::new();
        }
        let may = Out::ALL.iter().filter(|(_, needed)| self.may(*needed));
        may.map(|(out, _)| *out).collect()
    }

    /// The user chose what to do, and is asked once more.
    pub(super) fn choose_out(&mut self, out: Out) {
        self.moderation.out = Some(out);
        self.revision += 1;
        self.send_keys(Keys::Keep);
    }

    /// Does it to the person that the user was asked about.
    pub(super) fn take_out_of_server(&mut self, out: Out, user_id: u64) -> Option<Command> {
        let name = self.name_of(user_id)?;
        self.change(match out {
            Out::Channel => return None,
            Out::Server => Manage::RemoveUser { user_id, name },
            Out::Ban => Manage::Ban { user_id, name },
        })
    }

    pub(super) fn let_back(&mut self, user_id: u64) -> Option<Command> {
        let List::Here(bans) = &self.moderation.bans else {
            return None;
        };
        let ban = bans.iter().find(|ban| ban.user_id == user_id)?;
        let name = ban.name.clone();
        self.change(Manage::LetBack { user_id, name })
    }

    /// Whether the user may delete a message of this author, as far as the app knows.
    pub(in super::super) fn may_delete(&self, author_id: u64) -> bool {
        self.is_me(author_id) || self.may(Permissions::MANAGE_MESSAGES)
    }

    /// The message that the user is asked about, unless a page is in its place.
    pub(in super::super) fn asked_message(&self) -> Option<u64> {
        self.asked.filter(|_| self.page == Page::Messages)
    }

    /// The button on a message that asks whether to delete it.
    pub(in super::super) fn delete_button<'a>(
        &self,
        l: &Localizer,
        message: &HistoryMessage,
    ) -> Element<'a, AppMessage> {
        let id = message.sequence;
        let ask = (!self.is_waiting).then(|| manage(Message::Ask(id)));
        let label = labelled(l, Key::MessageDeleteLabel, message);
        let delete = icon_in_row(&icons::DELETE, l.tr(Key::MessageDelete)).on_press_maybe(ask);
        self.with_keys(delete.label(label), Keys::Ask(id))
    }

    /// The button on a message that answers it.
    pub(in super::super) fn reply_button<'a>(
        &self,
        l: &Localizer,
        message: &HistoryMessage,
        reply: AppMessage,
    ) -> Element<'a, AppMessage> {
        let label = labelled(l, Key::MessageReplyLabel, message);
        let button = icon_in_row(&icons::REPLY, l.tr(Key::MessageReply)).on_press(reply);
        self.with_keys(button.label(label), Keys::Reply(message.sequence))
    }

    /// The button on a message that opens the choice of emoji.
    pub(in super::super) fn choice_button<'a>(
        &self,
        l: &Localizer,
        message: &HistoryMessage,
        choose: AppMessage,
    ) -> Element<'a, AppMessage> {
        let label = labelled(l, Key::MessageReactLabel, message);
        let button = icon_in_row(&icons::REACT, l.tr(Key::MessageReact)).on_press(choose);
        self.with_keys(button.label(label), Keys::Choice(message.sequence))
    }

    /// One of the choice.
    pub(in super::super) fn emoji_button<'a>(
        &self,
        sequence: u64,
        emoji: Emoji,
        button: Button<'a, AppMessage>,
    ) -> Element<'a, AppMessage> {
        if Emoji::all().next() == Some(emoji) {
            self.with_keys(button, Keys::Emoji(sequence))
        } else {
            button.into()
        }
    }

    pub(in super::super) fn delete_question<'a>(
        &self,
        l: &Localizer,
        sequence: u64,
    ) -> Element<'a, AppMessage> {
        let delete = Message::DeleteWritten(sequence);
        self.question(l, l.tr(Key::MessageDeleteAsk), Key::MessageDelete, delete)
    }

    pub(super) fn has_ban(&self, user_id: u64) -> bool {
        self.moderation.bans.has(|ban| ban.user_id == user_id)
    }

    /// Has the list of the page come. The one that is there stays until then.
    pub(super) fn load_moderation(&mut self) -> Option<Command> {
        match self.page {
            Page::Bans => {
                if !matches!(self.moderation.bans, List::Here(_)) {
                    self.moderation.bans = List::Loading;
                }
                Some(Command::Manage(Manage::Bans))
            }
            Page::Record => {
                if !matches!(self.moderation.record, List::Here(_)) {
                    self.moderation.record = List::Loading;
                }
                Some(Command::Manage(Manage::Record(None)))
            }
            _ => None,
        }
    }

    pub(super) fn load_older(&mut self) -> Option<Command> {
        let List::Here(entries) = &self.moderation.record else {
            return None;
        };
        let before = entries.last().map(|entry| entry.id)?;
        if self.moderation.is_asked || !self.moderation.has_more {
            return None;
        }
        self.moderation.is_asked = true;
        self.outcome = None;
        Some(Command::Manage(Manage::Record(Some(before))))
    }

    /// Takes a list, if this is one of these.
    pub(super) fn hear_moderation(
        &mut self,
        what: &Manage,
        answer: &mut Result<Managed, Unmanaged>,
    ) {
        let page = match what {
            Manage::Bans => {
                self.moderation.bans = match answer {
                    Ok(Managed::Bans(bans)) => {
                        self.moderation.has_more_bans = bans.more;
                        List::Here(std::mem::take(&mut bans.bans))
                    }
                    _ => List::Failed,
                };
                Page::Bans
            }
            Manage::Record(None) => {
                // Older ones that are on their way do not fit any more.
                let was_asked = std::mem::take(&mut self.moderation.is_asked);
                self.moderation.record = match answer {
                    Ok(Managed::Record(record)) => {
                        self.moderation.has_more = record.more;
                        List::Here(std::mem::take(&mut record.entries))
                    }
                    _ => List::Failed,
                };
                if was_asked && self.sees_record() {
                    let is_here = matches!(self.moderation.record, List::Here(_));
                    let has_more = is_here && self.moderation.has_more;
                    self.send_keys(if has_more { Keys::More } else { Keys::Close });
                }
                Page::Record
            }
            Manage::Record(Some(before)) => {
                self.hear_older(*before, answer);
                return;
            }
            _ => return,
        };
        self.revision += 1;
        let has_failed = match page {
            Page::Bans => matches!(self.moderation.bans, List::Failed),
            _ => matches!(self.moderation.record, List::Failed),
        };
        self.is_failure_untold = self.page == page && self.may_see() && has_failed;
    }

    fn hear_older(&mut self, before: u64, answer: &mut Result<Managed, Unmanaged>) {
        let moderation = &mut self.moderation;
        let List::Here(entries) = &mut moderation.record else {
            return;
        };
        if !moderation.is_asked || entries.last().is_none_or(|last| last.id != before) {
            return;
        }
        moderation.is_asked = false;
        match answer {
            Ok(Managed::Record(record)) => {
                moderation.has_more = record.more;
                let came = record.entries.len();
                entries.append(&mut record.entries);
                let to = if record.more { Keys::More } else { Keys::Close };
                self.revision += 1;
                if self.sees_record() {
                    // The last ones can have become too old meanwhile.
                    self.moderation.came = (came > 0).then_some(came);
                    self.send_keys(to);
                }
            }
            Err(why) if self.sees_record() => {
                let why = *why;
                self.send_keys(Keys::More);
                self.tell(Outcome::Not(Manage::Record(Some(before)), why));
            }
            _ => {}
        }
    }

    fn sees_record(&self) -> bool {
        self.page == Page::Record && self.may_see()
    }

    /// What a screen reader is to be told of older entries.
    pub(super) fn take_came(&mut self, l: &Localizer) -> Option<String> {
        let came = i64::try_from(self.moderation.came.take()?).unwrap_or(i64::MAX);
        let shown = l.format_integer(came);
        let came = args!(count = came, countText = shown);
        self.sees_record()
            .then(|| l.tr_args(Key::RecordOlder, &came))
    }

    pub(super) fn moderation_done(&mut self, what: Manage, shown: Option<u64>) -> Option<Command> {
        let (user_id, outcome) = match what {
            Manage::RemoveUser { user_id, name } => (user_id, Outcome::OutOfServer(name)),
            Manage::Ban { user_id, name } => (user_id, Outcome::Banned(name)),
            Manage::LetBack { user_id, name } => {
                self.asked = None;
                if let List::Here(bans) = &mut self.moderation.bans {
                    bans.retain(|ban| ban.user_id != user_id);
                }
                self.revision += 1;
                self.send_keys_on(Page::Bans, Keys::Close);
                self.tell(Outcome::LetBack(name));
                return self.load_moderation();
            }
            _ => return None,
        };
        self.asked = None;
        self.moderation.out = None;
        // They are in no channel any more, whichever one is on the page by now.
        if let List::Here(members) = &mut self.people.1 {
            members.retain(|member| member.user_id != user_id);
        }
        self.revision += 1;
        if self.page == Page::People {
            // The user may be typing the next name by now.
            self.send_keys_to_start();
        }
        self.tell(outcome);
        self.load(shown)
    }

    /// The button that begins it, next to someone in the list.
    pub(super) fn out_button<'a>(
        &self,
        l: &Localizer,
        id: u64,
        name: &str,
        outs: &[Out],
    ) -> Option<Element<'a, AppMessage>> {
        let (shown, label) = match outs {
            [] => return None,
            [Out::Server] => (Key::PersonOutOfServer, Key::PersonOutOfServerLabel),
            [Out::Ban] => (Key::PersonBan, Key::PersonBanLabel),
            _ => (Key::PersonRemove, Key::PersonRemoveLabel),
        };
        let ask = (!self.is_waiting).then_some(Message::Ask(id));
        let label = l.tr_args(label, &args!(name = name));
        let button = act(l.tr(shown), ButtonStyle::Text, ask).label(label);
        Some(self.with_keys(button, Keys::Ask(id)))
    }

    /// Asks what is to be done to someone, and then whether it really is.
    pub(super) fn out_question<'a>(
        &self,
        l: &Localizer,
        member: &Member,
        outs: &[Out],
    ) -> Element<'a, AppMessage> {
        let id = member.user_id;
        let named = |key| l.tr_args(key, &args!(name = member.name.as_str()));
        let only = match outs {
            [out] => Some(*out),
            _ => self.moderation.out,
        };
        let Some(out) = only else {
            // Only the first is done at once: it is the least, and easy to put right.
            let choices = outs.iter().map(|out| match out {
                Out::Channel => (out.verb(), Message::RemovePerson(id)),
                Out::Server | Out::Ban => (out.verb(), Message::Choose(*out)),
            });
            // Its buttons are others than those of the question that comes after it.
            return self.ask(l, named(Key::PersonChoose), choices).key("choice");
        };
        let (ask, verb, message) = match out {
            Out::Channel => (
                Key::PersonRemoveAsk,
                Key::PersonRemove,
                Message::RemovePerson(id),
            ),
            Out::Server => (
                Key::PersonOutOfServerAsk,
                out.verb(),
                Message::TakeOut(out, id),
            ),
            Out::Ban => (Key::PersonBanAsk, out.verb(), Message::TakeOut(out, id)),
        };
        self.question(l, named(ask), verb, message)
    }

    pub(super) fn bans_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        if !self.may_see() {
            return vec![quiet(l.tr(Key::ManageNotAllowed), theme).key("not-allowed")];
        }
        let mut parts = vec![quiet(l.tr(Key::BansHint), theme).key("about")];
        if self.moderation.has_more_bans && matches!(self.moderation.bans, List::Here(_)) {
            parts.push(quiet(l.tr(Key::BansMore), theme).key("more"));
        }
        parts.extend(self.outcome(l, theme));
        parts.push(match &self.moderation.bans {
            List::Loading => quiet(l.tr(Key::ListLoading), theme).key("loading"),
            List::Failed => failed(l, theme),
            List::Here(bans) if bans.is_empty() => quiet(l.tr(Key::BansNone), theme).key("none"),
            List::Here(bans) => {
                let list = virtual_list(
                    bans,
                    |ban| ban.user_id,
                    move |ban| self.ban_row(l, theme, ban),
                )
                .spacing(space::XS)
                .estimate(two_lines())
                .revision(self.revision)
                .browsable(true)
                .label(l.tr(Key::BansHeading));
                Element::from(list).key("bans")
            }
        });
        parts
    }

    fn ban_row<'a>(&self, l: &Localizer, theme: Theme, ban: &'a Ban) -> Element<'a, AppMessage> {
        let id = ban.user_id;
        let named = |key| l.tr_args(key, &args!(name = ban.name.as_str()));
        let date = local_time(ban.at_ms).and_then(|at| l.format_date(at.year, at.month, at.day));
        let date = date.unwrap_or_default();
        let by = if ban.by.is_empty() {
            l.tr_args(Key::BanByOperator, &args!(date = date.as_str()))
        } else {
            let by = args!(name = ban.by.as_str(), date = date.as_str());
            l.tr_args(Key::BanBy, &by)
        };
        let who = column([
            text(ban.name.as_str()).size(type_scale::BODY).into(),
            quiet(by, theme),
        ])
        .width(Length::Fill);
        let content: Element<'a, AppMessage> = if self.asked == Some(id) {
            let ask = self.question(
                l,
                named(Key::BanLiftAsk),
                Key::BanLift,
                Message::LetBack(id),
            );
            column([who.into(), ask]).spacing(space::SM).into()
        } else {
            let ask = (!self.is_waiting).then_some(Message::Ask(id));
            let lift = act(l.tr(Key::BanLift), ButtonStyle::Text, ask);
            let lift = lift.label(named(Key::BanLiftLabel));
            let disc = initial::initial(l, theme, &ban.name, initial::MEDIUM, false);
            row([disc, who.into(), self.with_keys(lift, Keys::Ask(id))])
                .spacing(space::SM)
                .align_items(Alignment::Center)
                .into()
        };
        container(content)
            .padding(space::SM)
            .width(Length::Fill)
            .style(card(theme))
            .into()
    }

    pub(super) fn record_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        if !self.may_see() {
            return vec![quiet(l.tr(Key::ManageNotAllowed), theme).key("not-allowed")];
        }
        let mut parts = vec![quiet(l.tr(Key::RecordHint), theme).key("about")];
        parts.extend(self.outcome(l, theme));
        match &self.moderation.record {
            List::Loading => parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading")),
            List::Failed => parts.push(failed(l, theme)),
            List::Here(entries) if entries.is_empty() => {
                parts.push(quiet(l.tr(Key::RecordNone), theme).key("none"));
            }
            List::Here(entries) => {
                let list = virtual_list(
                    entries,
                    |entry| entry.id,
                    move |entry| {
                        let lines = [
                            text(said(l, entry)).size(type_scale::BODY).into(),
                            quiet(when(l, local_time(entry.at_ms)), theme),
                        ];
                        container(column(lines))
                            .padding(space::SM)
                            .width(Length::Fill)
                            .style(card(theme))
                            .into()
                    },
                )
                .spacing(space::XS)
                .estimate(two_lines())
                .revision(self.revision)
                .browsable(true)
                .label(l.tr(Key::RecordHeading));
                parts.push(Element::from(list).key("record"));
                if self.moderation.has_more {
                    let older = (!self.moderation.is_asked).then_some(Message::Older);
                    let older = act(l.tr(Key::RecordMore), ButtonStyle::Secondary, older);
                    parts.push(self.with_keys(older, Keys::More).key("more"));
                }
            }
        }
        parts
    }
}

/// About how tall a row with a line and a small one is.
pub(super) fn two_lines() -> f32 {
    (type_scale::BODY + type_scale::CAPTION) * 1.5 + 2.0 * space::SM
}

pub(super) fn when(l: &Localizer, at: Option<LocalTime>) -> String {
    let date = at.and_then(|at| l.format_date(at.year, at.month, at.day));
    let time = at.and_then(|at| l.format_time(at.hour, at.minute));
    let both: Vec<String> = [date, time].into_iter().flatten().collect();
    both.join(" · ")
}

/// What was done, in one sentence.
fn said(l: &Localizer, entry: &Entry) -> String {
    let operator;
    let by = if entry.by.is_empty() {
        operator = l.tr(Key::RecordOperator);
        operator.as_str()
    } else {
        entry.by.as_str()
    };
    let name = entry.name.as_str();
    let plain = |key| l.tr_args(key, &args!(by = by, name = name));
    let channel = |key| {
        let channel = entry.channel_name.as_str();
        l.tr_args(key, &args!(by = by, name = name, channel = channel))
    };
    let role = |key| {
        let role = entry.role_name.as_str();
        l.tr_args(key, &args!(by = by, name = name, role = role))
    };
    match entry.act {
        Act::DELETED_MESSAGE => channel(Key::RecordDeleted),
        Act::TOOK_IN => channel(Key::RecordTookIn),
        Act::TOOK_OUT => channel(Key::RecordTookOut),
        Act::GAVE_ROLE => role(Key::RecordGaveRole),
        Act::TOOK_ROLE => role(Key::RecordTookRole),
        Act::REMOVED => plain(Key::RecordRemoved),
        Act::BANNED => plain(Key::RecordBanned),
        Act::LET_BACK => plain(Key::RecordLetBack),
        _ => plain(Key::RecordOther),
    }
}
