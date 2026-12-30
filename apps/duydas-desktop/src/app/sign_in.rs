//! The form that someone signs in with, or makes an account with.

use duydas_client::Interrupt;
use duydas_client::address::{Address, AddressError};
use duydas_client::secret::Secret;
use duydas_core::{PasswordError, SHORTEST_PASSWORD, check_password, check_user_name};
use duydas_i18n::{Key, Localizer, args};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    ButtonStyle, ContainerStyle, TextEditor, button, column, container, row, text, text_input,
};
use duydas_toolkit::{Alignment, Element, Length, Padding, Theme, Weight};
use duydas_ui::tokens::{radius, space, text as type_scale};

use super::Message as AppMessage;
use super::icons;
use super::manage::is_blank;
use crate::backend::{Account, Command, Problem, SignIn};

const WIDTH: f32 = 400.0;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Edit(Field, Action),
    /// Shows the password, or hides it.
    Reveal(bool),
    /// Whether the account is still to be made.
    New(bool),
    Submit,
    Cancel,
    TryAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Address,
    Name,
    Password,
    /// Only if the server asked for it.
    Code,
    /// Only for a new account.
    Invite,
}

/// What has to be put right before it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wrong {
    Address(AddressError),
    Name,
    NoPassword,
    Password(PasswordError),
    /// The session is over, and nobody knows whether the password is a new one.
    MayHaveNewPassword,
    Problem(Problem),
}

impl Wrong {
    fn is_over(self) -> bool {
        matches!(
            self,
            Self::MayHaveNewPassword | Self::Problem(Problem::SessionOver)
        )
    }

    /// Where the user corrects it. What is said about it is there too, or below all of them.
    fn field(self, is_new: bool) -> Field {
        match self {
            Self::Problem(Problem::SignUpClosed | Problem::InviteNotValid) if is_new => {
                Field::Invite
            }
            Self::Address(_)
            | Self::Problem(Problem::NotDuydas | Problem::Unreachable | Problem::NotTrusted) => {
                Field::Address
            }
            Self::Name | Self::Problem(Problem::NameTaken) => Field::Name,
            Self::Problem(Problem::CodeNeeded | Problem::CodeWrong | Problem::CodesPaused) => {
                Field::Code
            }
            Self::NoPassword | Self::Password(_) | Self::MayHaveNewPassword | Self::Problem(_) => {
                Field::Password
            }
        }
    }

    fn text(self, l: &Localizer) -> String {
        let shortest = i64::try_from(SHORTEST_PASSWORD).unwrap_or(i64::MAX);
        l.tr(match self {
            Self::Address(error) => match error {
                AddressError::Empty => Key::AddressMissing,
                AddressError::NotAscii => Key::AddressNotAscii,
                AddressError::Port => Key::AddressPortWrong,
                AddressError::Insecure => Key::AddressInsecure,
                _ => Key::AddressWrong,
            },
            Self::Name => Key::UserNameWrong,
            Self::NoPassword => Key::PasswordMissing,
            Self::Password(PasswordError::TooShort) => {
                return l.tr_args(Key::PasswordTooShort, &args!(count = shortest));
            }
            Self::Password(PasswordError::TooLong) => Key::PasswordTooLong,
            Self::MayHaveNewPassword => Key::ErrorSessionOverPassword,
            Self::Problem(problem) => match problem {
                Problem::Unauthorized => Key::ErrorUnauthorized,
                Problem::NameTaken => Key::ErrorNameTaken,
                Problem::Banned => Key::ErrorBanned,
                Problem::CodeNeeded => Key::ErrorCodeNeeded,
                Problem::CodeWrong => Key::ErrorCodeWrong,
                Problem::CodesPaused => Key::ErrorCodesPaused,
                Problem::SignUpClosed => Key::ErrorSignUpClosed,
                Problem::InviteNotValid => Key::ErrorInviteNotValid,
                Problem::TooMany(None) => Key::ErrorTooMany,
                Problem::TooMany(Some(seconds)) => {
                    let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
                    return l.tr_args(Key::ErrorTooManySeconds, &args!(count = seconds));
                }
                Problem::AppTooOld => Key::ErrorAppTooOld,
                Problem::ServerTooOld => Key::ErrorServerTooOld,
                Problem::ServerFailed => Key::ErrorServerFailed,
                Problem::NotDuydas => Key::ErrorNotDuydas,
                Problem::Unreachable => Key::ErrorUnreachable,
                Problem::NotTrusted => Key::ErrorNotTrusted,
                Problem::MayHaveAccount => Key::ErrorMayHaveAccount,
                Problem::NoAnswer => Key::ErrorNoAnswer,
                Problem::SessionOver => Key::ErrorSessionOver,
                Problem::StoreClosed => Key::ErrorStoreClosed,
                Problem::NotForgotten => Key::ErrorNotForgotten,
                Problem::System => Key::ErrorSystem,
            },
        })
    }
}

/// What the form waits for. It takes no input meanwhile, so nothing overtakes the answer.
enum Waiting {
    /// The server. The user may end that.
    Server(Interrupt),
    /// The system's store for secrets.
    Store,
}

pub(super) struct Form {
    address: Content,
    name: Content,
    password: Content,
    code: Content,
    /// The account with this address and name needs one.
    needs_code: bool,
    invite: Content,
    is_revealed: bool,
    is_new: bool,
    wrong: Option<Wrong>,
    /// What the system's store did not do. Unlike what is wrong in the form, it stays until it was
    /// tried again: the session is still there otherwise, and nobody would know.
    store: Option<Problem>,
    /// Where the keyboard is to go, if anywhere, and how often it was sent somewhere.
    focus: (Option<Field>, u64),
    /// The field that the user was in last.
    last: Field,
    /// How often one of them became longer or shorter.
    typed: u64,
    waiting: Option<Waiting>,
    /// The user was signed in after they had ended the wait.
    is_signed_in: bool,
}

impl Form {
    pub(super) fn new() -> Self {
        Self {
            address: Content::new(),
            name: Content::new(),
            password: Content::secret(),
            code: Content::secret(),
            needs_code: false,
            invite: Content::new(),
            is_revealed: false,
            is_new: false,
            wrong: None,
            store: None,
            focus: (Some(Field::Address), 0),
            last: Field::Address,
            typed: 0,
            waiting: None,
            is_signed_in: false,
        }
    }

    /// For someone whose session the server ended: only the password is missing.
    pub(super) fn come_back(account: &Account, may_have_new_password: bool) -> Self {
        let wrong = if may_have_new_password {
            Wrong::MayHaveNewPassword
        } else {
            Wrong::Problem(Problem::SessionOver)
        };
        let mut form = Self::new();
        form.address = Content::with_text(&account.server);
        form.name = Content::with_text(&account.name);
        form.last = Field::Password;
        form.refuse(Some(wrong));
        form
    }

    pub(super) fn typed(&self) -> u64 {
        self.typed
    }

    /// Gives what is to be done, if anything.
    pub(super) fn update(&mut self, message: Message) -> Option<Command> {
        match message {
            // One that was on its way when the form was sent would not be in what was sent.
            Message::Edit(field, action) if self.waiting.is_none() => {
                self.last = field;
                let before = self.account();
                let length = self.content(field).text().len();
                self.content(field).perform(action);
                self.typed += u64::from(self.content(field).text().len() != length);
                if self.account() != before {
                    self.ask_no_code();
                    // That was the other one's.
                    self.wrong = self.wrong.filter(|wrong| !wrong.is_over());
                }
            }
            Message::Edit(..) => {}
            Message::Reveal(is_revealed) => self.is_revealed = is_revealed,
            Message::New(is_new) if self.waiting.is_none() => {
                self.is_new = is_new;
                self.wrong = None;
                self.ask_no_code();
                // The keyboard stays with the button. A field that is new in the form would take
                // it otherwise if it was sent there before.
                self.focus.0 = None;
                if !is_new && self.last == Field::Invite {
                    self.last = Field::Password;
                }
            }
            Message::Submit if self.waiting.is_none() => match self.wanted() {
                Ok(wanted) => {
                    self.wrong = None;
                    self.waiting = Some(Waiting::Server(wanted.interrupt.clone()));
                    return Some(Command::SignIn(Box::new(wanted)));
                }
                Err(wrong) => self.refuse(Some(wrong)),
            },
            Message::New(_) | Message::Submit => {}
            // The answer that it was stopped ends the wait.
            Message::Cancel => {
                if let Some(Waiting::Server(interrupt)) = &self.waiting {
                    interrupt.stop();
                }
            }
            Message::TryAgain => {
                if let Some(again) = self.again() {
                    self.waiting = Some(Waiting::Store);
                    return Some(again);
                }
            }
        }
        None
    }

    /// The user is not signed in, for this reason if there is one.
    pub(super) fn answered(&mut self, problem: Option<Problem>) {
        let is_late = self.is_unwanted();
        let waited = self.waiting.take();
        let is_stores = matches!(problem, Some(Problem::StoreClosed | Problem::NotForgotten));
        // Either way, what the store had is gone: it did what was asked, or a new session took the
        // place of the old one before that was signed out again.
        let is_store_done = matches!(waited, Some(Waiting::Store)) && problem.is_none();
        let was_signed_in = is_late && self.is_signed_in;
        if is_store_done || was_signed_in {
            self.store = None;
        }
        if is_stores {
            self.store = problem;
            self.refuse(None);
        } else {
            let made = was_signed_in && self.is_new;
            let problem = problem.or(made.then_some(Problem::MayHaveAccount));
            let wrong = problem.map(Wrong::Problem);
            if wrong.is_some_and(|wrong| wrong.field(self.is_new) == Field::Code) {
                self.needs_code = true;
            }
            // None is taken twice. What did not get to the server is still good.
            let may_be_used = matches!(
                problem,
                None | Some(
                    Problem::CodeNeeded
                        | Problem::CodeWrong
                        | Problem::CodesPaused
                        | Problem::NoAnswer
                        | Problem::ServerFailed
                )
            );
            if may_be_used {
                self.code = Content::secret();
            }
            self.refuse(wrong);
        }
        self.is_signed_in = false;
    }

    /// Whether the user ended the wait. The answer that they are signed in came all the same.
    pub(super) fn is_unwanted(&self) -> bool {
        matches!(&self.waiting, Some(Waiting::Server(interrupt)) if interrupt.is_stopped())
    }

    /// They are being signed out again. What comes next is the [answer](Self::answered) to that.
    pub(super) fn signed_in_late(&mut self) {
        self.is_signed_in = true;
    }

    fn refuse(&mut self, wrong: Option<Wrong>) {
        self.wrong = wrong;
        // The fields took no keys during the wait. Where nothing is to be corrected, the last
        // one has them again.
        let field = wrong.map_or(self.last, |wrong| wrong.field(self.is_new));
        self.focus = (Some(field), self.focus.1 + 1);
    }

    /// What is wrong, for a screen reader to say.
    pub(super) fn trouble(&self, l: &Localizer) -> Option<String> {
        let store = self.store.map(Wrong::Problem);
        self.wrong.or(store).map(|wrong| wrong.text(l))
    }

    #[cfg(test)]
    pub(super) fn focused(&self) -> Option<Field> {
        self.focus.0
    }

    #[cfg(test)]
    pub(super) fn is_new(&self) -> bool {
        self.is_new
    }

    /// Whose session is asked for.
    fn account(&self) -> (String, String) {
        (self.address.text().trim().to_owned(), self.typed_name())
    }

    fn typed_name(&self) -> String {
        self.name.text().trim().to_ascii_lowercase()
    }

    /// Another account may need none.
    fn ask_no_code(&mut self) {
        self.needs_code = false;
        self.code = Content::secret();
        if self.last == Field::Code {
            self.last = Field::Password;
        }
        if self
            .wrong
            .is_some_and(|wrong| wrong.field(self.is_new) == Field::Code)
        {
            self.wrong = None;
        }
    }

    fn content(&mut self, field: Field) -> &mut Content {
        match field {
            Field::Address => &mut self.address,
            Field::Name => &mut self.name,
            Field::Password => &mut self.password,
            Field::Code => &mut self.code,
            Field::Invite => &mut self.invite,
        }
    }

    fn wanted(&self) -> Result<SignIn, Wrong> {
        let address: Address = self.address.text().parse().map_err(Wrong::Address)?;
        // As phones and some people begin a name with a capital letter.
        let name = self.typed_name();
        check_user_name(&name).map_err(|_| Wrong::Name)?;
        let password = self.password.text();
        if password.is_empty() {
            return Err(Wrong::NoPassword);
        }
        match check_password(password) {
            // Another server may have had other rules for one that is there already.
            Err(PasswordError::TooShort) if !self.is_new => {}
            checked => checked.map_err(Wrong::Password)?,
        }
        // Without one the server says again that it needs one, unless that was turned off meanwhile.
        let code = Some(self.code.text().trim()).filter(|code| self.needs_code && !is_blank(code));
        let invite = Some(self.invite.text().trim()).filter(|code| self.is_new && !code.is_empty());
        Ok(SignIn {
            address,
            name,
            password: Secret::new(password.to_owned()),
            code: code.map(|code| Secret::new(code.to_owned())),
            is_new: self.is_new,
            invite: invite.map(|code| Secret::new(code.to_owned())),
            interrupt: Interrupt::new(),
        })
    }

    /// What can be tried once more without the form.
    fn again(&self) -> Option<Command> {
        match self.store.filter(|_| self.waiting.is_none()) {
            Some(Problem::StoreClosed) => Some(Command::Resume),
            Some(Problem::NotForgotten) => Some(Command::Forget),
            _ => None,
        }
    }

    pub(super) fn view<'a>(&'a self, l: &Localizer, theme: &Theme) -> Element<'a, AppMessage> {
        let is_waiting = self.waiting.is_some();
        let action = if self.is_new {
            Key::SignUp
        } else {
            Key::SignIn
        };
        let quiet = |said| -> Element<'a, AppMessage> {
            text(said)
                .size(type_scale::CAPTION)
                .color(theme.text_muted)
                .into()
        };
        let trouble = |wrong: Wrong| -> Element<'a, AppMessage> {
            // That a code is needed is nothing that the user did wrong.
            let is_wrong = wrong != Wrong::Problem(Problem::CodeNeeded);
            let color = if is_wrong { theme.danger } else { theme.text };
            text(wrong.text(l)).color(color).into()
        };
        let input = |field, content, label| -> TextEditor<'a, AppMessage> {
            let input = text_input(content)
                .label(l.tr(label))
                .size(type_scale::BODY)
                .padding(space::MD);
            let input = if self.focus.0 == Some(field) {
                input.focus(self.focus.1)
            } else {
                input
            };
            // A recovery code is as good as a password, but whoever types a code has to see it.
            let input = input.reveal(field == Field::Code);
            if is_waiting {
                return input;
            }
            input
                .on_action(move |action| AppMessage::SignIn(Message::Edit(field, action)))
                .on_submit(AppMessage::SignIn(Message::Submit))
        };
        // A field with what it is for, and what is wrong with it: in a small window too, whoever
        // is sent there sees why.
        let group = |field, name: &'static str, mut parts: Vec<Element<'a, AppMessage>>| {
            let wrong = self.wrong.filter(|wrong| wrong.field(self.is_new) == field);
            if wrong == Some(Wrong::Password(PasswordError::TooShort)) {
                // It says the same.
                parts.truncate(2);
            }
            // Right below the field, and above the hint.
            let at = if field == Field::Address {
                parts.len()
            } else {
                2
            };
            parts.splice(at..at, wrong.map(|wrong| trouble(wrong).key("trouble")));
            let parts = column(parts).spacing(space::XS).width(Length::Fill);
            Element::from(container(parts).width(Length::Fill).whole(true)).key(name)
        };
        let address = input(Field::Address, &self.address, Key::ServerAddress)
            .placeholder(l.tr(Key::ServerAddressExample));
        let mut first = Vec::new();
        if let Some(problem) = self.store {
            let again = button(text(l.tr(Key::TryAgain)))
                .style(ButtonStyle::Secondary)
                .on_press_maybe((!is_waiting).then_some(AppMessage::SignIn(Message::TryAgain)))
                .padding(space::MD);
            first.push(trouble(Wrong::Problem(problem)).key("store"));
            first.push(Element::from(again).key("again"));
        }
        first.push(quiet(l.tr(Key::ServerAddress)));
        first.push(Element::from(address).key("field"));
        let name = input(Field::Name, &self.name, Key::UserName);
        let password =
            input(Field::Password, &self.password, Key::Password).reveal(self.is_revealed);
        let reveal = AppMessage::SignIn(Message::Reveal(!self.is_revealed));
        let reveal = icons::reveal(l, self.is_revealed, reveal);
        let password = row([password.into(), reveal.into()])
            .spacing(space::XS)
            .align_items(Alignment::Center);
        let mut last = vec![
            quiet(l.tr(Key::Password)),
            Element::from(password).key("field"),
        ];
        if self.is_new {
            let shortest = i64::try_from(SHORTEST_PASSWORD).unwrap_or(i64::MAX);
            let hint = l.tr_args(Key::PasswordHint, &args!(count = shortest));
            last.push(quiet(hint).key("hint"));
        }
        let code = self.needs_code.then(|| {
            let field = input(Field::Code, &self.code, Key::Code);
            let parts = vec![
                quiet(l.tr(Key::Code)),
                Element::from(field).key("field"),
                quiet(l.tr(Key::CodeHint)).key("hint"),
            ];
            group(Field::Code, "code", parts)
        });
        let invite = self.is_new.then(|| {
            let field = input(Field::Invite, &self.invite, Key::InviteCode);
            let parts = vec![
                quiet(l.tr(Key::InviteCode)),
                Element::from(field).key("field"),
                quiet(l.tr(Key::InviteHint)).key("hint"),
            ];
            group(Field::Invite, "invite", parts)
        });
        let asking = match &self.waiting {
            Some(Waiting::Server(interrupt)) => Some(!interrupt.is_stopped()),
            _ => None,
        };
        let submit = if asking.is_some() {
            Key::SigningIn
        } else {
            action
        };
        let submit = button(text(l.tr(submit)))
            .on_press_maybe((!is_waiting).then_some(AppMessage::SignIn(Message::Submit)))
            .padding(space::MD);
        let (other, press) = match (asking, self.is_new) {
            (Some(can_be_ended), _) => (Key::Cancel, can_be_ended.then_some(Message::Cancel)),
            (None, true) => (Key::GoToSignIn, Some(Message::New(false))),
            (None, false) => (Key::GoToSignUp, Some(Message::New(true))),
        };
        let is_blocked = is_waiting && asking.is_none();
        let other = button(text(l.tr(other)))
            .style(ButtonStyle::Text)
            .on_press_maybe(press.filter(|_| !is_blocked).map(AppMessage::SignIn))
            .padding(space::MD);
        let mut form = vec![
            text(l.tr(action))
                .size(type_scale::TITLE)
                .heading(2)
                .weight(Weight::Semibold)
                .into(),
            group(Field::Address, "address", first),
            group(
                Field::Name,
                "name",
                vec![quiet(l.tr(Key::UserName)), Element::from(name).key("field")],
            ),
            group(Field::Password, "password", last),
        ];
        form.extend(code);
        form.extend(invite);
        let buttons = row([submit.into(), other.into()])
            .spacing(space::SM)
            .align_items(Alignment::Center);
        // With a name they stay the same ones, and keep the focus, when a field comes above them.
        form.push(Element::from(buttons).key("buttons"));
        container(column(form).spacing(space::MD).width(Length::Fill))
            .padding(Padding::symmetric(space::LG, space::XL))
            .width(Length::Fill)
            .max_width(WIDTH)
            .style(ContainerStyle {
                background: Some(theme.surface),
                border: Some((theme.border, 1.0)),
                radius: radius::MD,
                ..ContainerStyle::default()
            })
            .into()
    }
}
