//! The page for another password.

use duydas_client::secret::Secret;
use duydas_core::{LONGEST_PASSWORD, PasswordError, SHORTEST_PASSWORD, check_password};
use duydas_i18n::{Key, Localizer, args};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{ButtonStyle, column, container, row, text, text_input};
use duydas_toolkit::{Alignment, Element, Length, Theme};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::{FORM_WIDTH, Keys, Message, Outcome, Page, Pages, act, is_blank, manage, quiet};
use crate::app::icons;
use crate::backend::{Command, Manage, Unmanaged};

#[derive(Debug, Clone)]
pub(crate) enum PasswordMessage {
    Old(Action),
    New(Action),
    Code(Action),
    Reveal(bool),
    Change,
}

pub(super) struct NewPassword {
    old: Content,
    new: Content,
    code: Content,
    /// Nobody types it twice, so they can look at it.
    is_revealed: bool,
    /// What is in the fields was sent. Not so if the page was left since.
    awaits_answer: bool,
}

impl NewPassword {
    pub(super) fn new() -> Self {
        Self {
            old: Content::secret(),
            new: Content::secret(),
            code: Content::secret(),
            is_revealed: false,
            awaits_answer: false,
        }
    }
}

impl Pages {
    pub(super) fn update_password(&mut self, message: PasswordMessage) -> Option<Command> {
        let content = match &message {
            PasswordMessage::Old(_) => &mut self.password.old,
            PasswordMessage::New(_) => &mut self.password.new,
            _ => &mut self.password.code,
        };
        match message {
            // It would not be in what was sent, and the answer may send the keys somewhere else.
            PasswordMessage::Old(_) | PasswordMessage::New(_) | PasswordMessage::Code(_)
                if self.is_waiting && self.password.awaits_answer => {}
            PasswordMessage::Old(action)
            | PasswordMessage::New(action)
            | PasswordMessage::Code(action) => {
                content.perform(action);
                self.keys.0 = Keys::Stay;
            }
            PasswordMessage::Reveal(is_revealed) => self.password.is_revealed = is_revealed,
            PasswordMessage::Change if self.is_waiting => {}
            PasswordMessage::Change => match self.wanted() {
                Ok(change) => {
                    self.password.awaits_answer = true;
                    return self.change(change);
                }
                Err((why, field)) => {
                    self.tell(why);
                    self.send_keys(field);
                }
            },
        }
        None
    }

    /// What the user typed, or else what is wrong with it and where.
    fn wanted(&self) -> Result<Manage, (Outcome, Keys)> {
        let form = &self.password;
        let secret = |content: &Content| Secret::new(content.text().to_owned());
        if form.old.text().is_empty() {
            return Err((Outcome::NoPassword, Keys::Field));
        }
        // No password is that long, so the server would not even look at it.
        if form.old.text().len() > LONGEST_PASSWORD {
            let what = Manage::ChangePassword {
                old: Secret::default(),
                new: Secret::default(),
                code: None,
            };
            return Err((Outcome::Not(what, Unmanaged::NotAllowed), Keys::Field));
        }
        check_password(form.new.text())
            .map_err(|why| (Outcome::NewPassword(why), Keys::NewPassword))?;
        // The operator may have turned it off without the app knowing, so an empty field is sent too.
        let code = Some(form.code.text().trim()).filter(|code| self.has_step() && !is_blank(code));
        Ok(Manage::ChangePassword {
            old: secret(&form.old),
            new: secret(&form.new),
            code: code.map(|code| Secret::new(code.to_owned())),
        })
    }

    pub(in crate::app) fn may_have_new_password(&self) -> bool {
        self.may_have_new_password
    }

    /// The field for the code comes or goes, because two-step sign-in was turned on or off.
    pub(super) fn code_field_changes(&mut self, is_there: bool) {
        self.password.code = Content::secret();
        if self.page != Page::Password {
            return;
        }
        self.is_step_untold = true;
        if is_there {
            return;
        }
        if self.keys.0 == Keys::Code {
            self.send_keys(Keys::Field);
        }
        let is_about_it = matches!(
            self.outcome,
            Some(Outcome::Not(
                _,
                Unmanaged::CodeNeeded | Unmanaged::CodeWrong | Unmanaged::CodesPaused
            ))
        );
        if is_about_it {
            self.outcome = None;
        }
    }

    pub(super) fn password_done(&mut self) {
        self.password = NewPassword::new();
        self.may_have_new_password = false;
        self.send_keys_on(Page::Password, Keys::Close);
        self.tell(Outcome::PasswordChanged);
    }

    /// Gives what is said about it, if that is not only why.
    pub(super) fn password_not_done(&mut self, why: Unmanaged) -> Option<Outcome> {
        let is_code = matches!(
            why,
            Unmanaged::CodeNeeded | Unmanaged::CodeWrong | Unmanaged::CodesPaused
        );
        let is_unclear = why == Unmanaged::MayBeDone;
        // The session holds if the server refuses something, so the password is the old one.
        let is_clear = is_code || why == Unmanaged::NotAllowed;
        self.may_have_new_password = is_unclear || (self.may_have_new_password && !is_clear);
        if why == Unmanaged::CodeNeeded {
            // It was turned on elsewhere.
            self.know_step(true);
            self.set_has_step(true);
            // What is said below tells it too.
            if self.page == Page::Password {
                self.is_step_untold = false;
            }
        }
        // The user is somewhere else by now, or began anew.
        if !std::mem::take(&mut self.password.awaits_answer) {
            return (!is_unclear).then_some(Outcome::PasswordNotChanged);
        }
        if is_code || is_unclear {
            // None is taken twice, and the next one is another.
            self.password.code = Content::secret();
        }
        if is_code && !self.has_step() {
            // It was turned off meanwhile, and the field is gone.
            self.send_keys(Keys::Field);
            return Some(Outcome::PasswordNotChanged);
        }
        self.send_keys(if is_code { Keys::Code } else { Keys::Field });
        None
    }

    /// Whoever is sent to a field sees why, also in a small window: it is said right below.
    fn is_said_at(&self) -> Keys {
        match &self.outcome {
            Some(Outcome::NewPassword(_)) => Keys::NewPassword,
            Some(Outcome::Not(
                _,
                Unmanaged::CodeNeeded | Unmanaged::CodeWrong | Unmanaged::CodesPaused,
            )) if self.has_step() => Keys::Code,
            _ => Keys::Field,
        }
    }

    pub(super) fn password_page<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        if matches!(self.outcome, Some(Outcome::PasswordChanged)) {
            return self.outcome(l, theme).into_iter().collect();
        }
        let form = &self.password;
        let submit = || Message::Password(PasswordMessage::Change);
        let old = self.field(
            l,
            Key::PasswordOld,
            &form.old,
            Keys::Field,
            |action| Message::Password(PasswordMessage::Old(action)),
            submit(),
        );
        let new = text_input(&form.new)
            .label(l.tr(Key::PasswordNew))
            .size(type_scale::BODY)
            .padding(space::MD)
            .reveal(form.is_revealed)
            .on_action(|action| manage(Message::Password(PasswordMessage::New(action))))
            .on_submit(manage(submit()));
        let new = match self.focus(Keys::NewPassword) {
            Some(revision) => new.focus(revision),
            None => new,
        };
        let reveal = Message::Password(PasswordMessage::Reveal(!form.is_revealed));
        let reveal = icons::reveal(l, form.is_revealed, manage(reveal));
        let new = row([new.into(), reveal.into()])
            .spacing(space::XS)
            .align_items(Alignment::Center);
        let shortest = i64::try_from(SHORTEST_PASSWORD).unwrap_or(i64::MAX);
        let hint = l.tr_args(Key::PasswordHint, &args!(count = shortest));
        let group = |field, name: &'static str, mut parts: Vec<Element<'a, AppMessage>>| {
            let said = (self.is_said_at() == field).then(|| self.outcome(l, theme));
            let is_short = matches!(
                self.outcome,
                Some(Outcome::NewPassword(PasswordError::TooShort))
            );
            if said.is_some() && is_short && field == Keys::NewPassword {
                // It says the same as the hint.
                parts.remove(2);
            }
            // Right below the field, and above the hint.
            parts.splice(2..2, said.flatten());
            let parts = column(parts).spacing(space::SM).width(Length::Fill);
            Element::from(container(parts).whole(true)).key(name)
        };
        let change = act(
            l.tr(Key::PasswordChange),
            ButtonStyle::Primary,
            (!self.is_waiting).then(submit),
        );
        let change = Element::from(change).key("go");
        let old = vec![quiet(l.tr(Key::PasswordOld), theme), old.key("field")];
        let mut new = vec![
            quiet(l.tr(Key::PasswordNew), theme),
            Element::from(new).key("field"),
            quiet(hint, theme).key("hint"),
        ];
        // The button is in sight together with the last field.
        let code = if self.has_step() {
            let code = self.field(
                l,
                Key::Code,
                &form.code,
                Keys::Code,
                |action| Message::Password(PasswordMessage::Code(action)),
                submit(),
            );
            Some(vec![
                quiet(l.tr(Key::Code), theme),
                code.key("field"),
                quiet(l.tr(Key::CodeHint), theme).key("hint"),
                change,
            ])
        } else {
            new.push(change);
            None
        };
        let mut parts = vec![
            text(l.tr(Key::PasswordChangeAbout)).into(),
            group(Keys::Field, "old", old),
            group(Keys::NewPassword, "new", new),
        ];
        parts.extend(code.map(|code| group(Keys::Code, "code", code)));
        let form = column(parts).spacing(space::SM).width(Length::Fill);
        vec![container(form).max_width(FORM_WIDTH).into()]
    }
}

pub(super) fn is_wrong_with_it(l: &Localizer, why: PasswordError) -> String {
    match why {
        PasswordError::TooShort => {
            let shortest = i64::try_from(SHORTEST_PASSWORD).unwrap_or(i64::MAX);
            l.tr_args(Key::PasswordTooShort, &args!(count = shortest))
        }
        PasswordError::TooLong => l.tr(Key::PasswordTooLong),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sentence can be on the page for a long time.
    #[test]
    fn nothing_that_was_typed_is_kept_once_it_is_changed() {
        let mut pages = Pages::new("https://chat.example.org".to_owned());
        pages.page = Page::Password;
        let insert = || Action::Insert("neun Pferde im Regen".to_owned());
        pages.update_password(PasswordMessage::Old(insert()));
        pages.update_password(PasswordMessage::New(insert()));
        assert!(pages.update_password(PasswordMessage::Change).is_some());
        pages.password_done();
        let form = &pages.password;
        for content in [&form.old, &form.new, &form.code] {
            assert!(content.text().is_empty() && content.is_secret());
        }
    }
}
