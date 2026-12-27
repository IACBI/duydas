//! The emoji under the messages (ADR 0104).

use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_i18n::{Key, Localizer, args};
use duydas_proto::requests::{HistoryMessage, Reaction};
use duydas_toolkit::widgets::{Button, ButtonStyle, Text, button, container, text, wrap};
use duydas_toolkit::{Element, Padding, Theme};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::{Alert, Conversation, Message, Row, Written};
use crate::backend::{Command, Manage, Managed, Unmanaged};

/// One that is on its way to the server.
pub(super) struct Asked {
    channel_id: u64,
    sequence: u64,
    emoji: Emoji,
    add: bool,
    /// The live connection told of it already, or the message is not there any more.
    is_known: bool,
}

impl Asked {
    fn is(&self, channel_id: u64, sequence: u64, emoji: Emoji) -> bool {
        (self.channel_id, self.sequence, self.emoji) == (channel_id, sequence, emoji)
    }
}

fn is_mine(reactions: &[Reaction], emoji: Emoji) -> bool {
    let mut reactions = reactions.iter();
    reactions.any(|one| one.mine && one.emoji == emoji.as_str())
}

impl Conversation {
    fn may_react(&self) -> bool {
        self.pages.may(Permissions::SEND_MESSAGES)
    }

    /// Opens the choice of emoji below a message, or closes it.
    pub(super) fn choose(&mut self, sequence: u64) -> Option<Command> {
        if self.choosing.take() == Some(sequence) {
            self.pages.send_keys_to_choice(sequence);
        } else if self.written(sequence).is_some() {
            self.choosing = Some(sequence);
            self.pages.send_keys_to_emoji(sequence);
        }
        self.revision += 1;
        None
    }

    /// Puts it there or takes it back, and closes the choice, where the button was.
    pub(super) fn pick(&mut self, sequence: u64, emoji: Emoji) -> Option<Command> {
        self.choosing = None;
        self.revision += 1;
        self.pages.send_keys_to_choice(sequence);
        self.react(sequence, emoji)
    }

    pub(super) fn react(&mut self, sequence: u64, emoji: Emoji) -> Option<Command> {
        let channel_id = self.shown?;
        let add = !is_mine(&self.written(sequence)?.reactions, emoji);
        // What the user sees is from before that.
        let mut reacting = self.reacting.iter();
        if reacting.any(|one| one.is(channel_id, sequence, emoji)) {
            return None;
        }
        self.reacting.push(Asked {
            channel_id,
            sequence,
            emoji,
            add,
            is_known: false,
        });
        self.pages.forget_outcome();
        Some(Command::Manage(Manage::React {
            channel_id,
            sequence,
            emoji,
            add,
        }))
    }

    /// The server's answer. How it is now comes over the live connection too, which may be a moment
    /// later, or gone.
    pub(super) fn reacted(&mut self, what: Manage, answer: Result<Managed, Unmanaged>) {
        let Manage::React {
            channel_id,
            sequence,
            emoji,
            add,
        } = what
        else {
            return;
        };
        let mut reacting = self.reacting.iter();
        let at = reacting.position(|one| one.is(channel_id, sequence, emoji));
        let is_known = at.is_none_or(|at| self.reacting.swap_remove(at).is_known);
        match answer {
            Ok(_) => {
                if !is_known && self.shown == Some(channel_id) {
                    self.count_mine(sequence, emoji, add);
                }
                self.alerts.push(Alert::Reacted(emoji, add));
            }
            Err(why) => self.pages.not_done(what, why),
        }
    }

    /// Shows what the user changed, until the live connection says how it is with everyone's.
    fn count_mine(&mut self, sequence: u64, emoji: Emoji, add: bool) {
        let Some(message) = self.written(sequence) else {
            return;
        };
        let mut reactions = message.reactions.clone();
        if is_mine(&reactions, emoji) == add {
            return;
        }
        let there = reactions.iter_mut().find(|one| one.emoji == emoji.as_str());
        match there {
            Some(one) => {
                one.mine = add;
                one.count = if add {
                    one.count.saturating_add(1)
                } else {
                    one.count.saturating_sub(1)
                };
            }
            None => reactions.push(Reaction {
                emoji: emoji.as_str().to_owned(),
                count: 1,
                mine: true,
            }),
        }
        reactions.retain(|one| one.count > 0);
        self.set_reactions(sequence, reactions);
    }

    /// The messages with the numbers from before may be others now.
    pub(super) fn forget_reacting(&mut self) {
        self.reacting.iter_mut().for_each(|one| one.is_known = true);
    }

    /// What the live connection says is under a message of the channel that is shown.
    pub(super) fn hear_reactions(&mut self, sequence: u64, reactions: Vec<Reaction>) {
        let shown = self.shown;
        for one in &mut self.reacting {
            if (Some(one.channel_id), one.sequence) == (shown, sequence) {
                one.is_known |= is_mine(&reactions, one.emoji) == one.add;
            }
        }
        self.set_reactions(sequence, reactions);
    }

    /// Closes the choice if there is one.
    pub(super) fn stop_choosing(&mut self) {
        if self.choosing.take().is_some() {
            self.pages.forget_message();
            self.revision += 1;
        }
    }

    /// Whoever may not write any more does not find the choice open once they may again.
    pub(super) fn know_rights(&mut self) {
        if !self.may_react() {
            self.stop_choosing();
        }
    }

    fn set_reactions(&mut self, sequence: u64, reactions: Vec<Reaction>) {
        let message = self.rows.iter_mut().rev().find_map(|row| match row {
            Row::Written(Written { message, .. }) if message.sequence == sequence => Some(message),
            _ => None,
        });
        if let Some(message) = message {
            message.reactions = reactions;
            self.revision += 1;
        }
    }

    /// The button on a message that opens the choice.
    pub(super) fn choice_button<'a>(
        &self,
        l: &Localizer,
        message: &HistoryMessage,
    ) -> Option<Element<'a, AppMessage>> {
        let choose = AppMessage::Conversation(Message::Choose(message.sequence));
        self.may_react()
            .then(|| self.pages.choice_button(l, message, choose))
    }

    /// The choice, while it is open below this message.
    pub(super) fn choice<'a>(
        &self,
        l: &Localizer,
        message: &HistoryMessage,
    ) -> Option<Element<'a, AppMessage>> {
        let sequence = message.sequence;
        if self.choosing != Some(sequence) || !self.may_react() {
            return None;
        }
        let one = |emoji: Emoji| {
            let is_mine = is_mine(&message.reactions, emoji);
            let pick = AppMessage::Conversation(Message::Pick(sequence, emoji));
            let button = turned(text(emoji.as_str()), is_mine)
                .label(name(l, emoji))
                .on_press(pick);
            self.pages.emoji_button(sequence, emoji, button)
        };
        Some(below(Emoji::all().map(one)).key("choice"))
    }

    /// What there is under a message, each with how many people put it there.
    pub(super) fn reactions<'a>(
        &self,
        l: &Localizer,
        theme: &Theme,
        message: &HistoryMessage,
    ) -> Option<Element<'a, AppMessage>> {
        if message.reactions.is_empty() {
            return None;
        }
        // The order in which they came is not the same after the messages were loaded anew.
        let mut all: Vec<_> = message
            .reactions
            .iter()
            .map(|one| (Emoji::new(&one.emoji), one))
            .collect();
        all.sort_by_key(|(known, one)| (known.is_none(), *known, one.emoji.as_str()));
        let one = |(known, one): (Option<Emoji>, &Reaction)| {
            let called = known.map_or_else(|| one.emoji.clone(), |emoji| name(l, emoji));
            let says = |key, emoji: &str| {
                l.tr_args(key, &args!(emoji = emoji, count = i64::from(one.count)))
            };
            // Whoever may not write any more can still take back what they put there.
            let can = known.filter(|_| one.mine || self.may_react());
            let press =
                can.map(|emoji| AppMessage::Conversation(Message::React(message.sequence, emoji)));
            let mut said = text(says(Key::Reaction, &one.emoji));
            if press.is_none() {
                // The number is there to be read, also by those who cannot press it.
                said = said.color(theme.text);
            }
            let button = turned(said, one.mine)
                .names_row(true)
                .label(says(Key::Reaction, &called))
                .on_press_maybe(press);
            Element::from(button).key(one.emoji.clone())
        };
        Some(below(all.into_iter().map(one)).key("reactions"))
    }
}

/// Below a message, a little apart from it.
fn below<'a>(
    buttons: impl IntoIterator<Item = Element<'a, AppMessage>>,
) -> Element<'a, AppMessage> {
    let padding = Padding {
        top: space::XS,
        ..Padding::ZERO
    };
    container(wrap(buttons).spacing(space::XS))
        .padding(padding)
        .into()
}

/// A button with an emoji, which stands out if it is the user's.
fn turned<'a>(says: Text<'a>, is_mine: bool) -> Button<'a, AppMessage> {
    button(says.size(type_scale::BODY))
        .style(if is_mine {
            ButtonStyle::Chosen
        } else {
            ButtonStyle::Secondary
        })
        .padding(Padding::symmetric(space::XS, space::SM))
        .in_row(true)
        .checked(is_mine)
}

/// What a screen reader calls it.
pub(in super::super) fn name(l: &Localizer, emoji: Emoji) -> String {
    l.tr(match emoji.as_str() {
        "👍" => Key::EmojiThumbsUp,
        "👎" => Key::EmojiThumbsDown,
        "❤\u{fe0f}" => Key::EmojiHeart,
        "😂" => Key::EmojiTearsOfJoy,
        "🎉" => Key::EmojiParty,
        "😮" => Key::EmojiSurprised,
        "😢" => Key::EmojiCrying,
        "🙏" => Key::EmojiFoldedHands,
        "🔥" => Key::EmojiFire,
        "👀" => Key::EmojiEyes,
        "✅" => Key::EmojiCheckMark,
        "❌" => Key::EmojiCrossMark,
        other => return other.to_owned(),
    })
}
