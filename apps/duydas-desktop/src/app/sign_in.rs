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
use duydas_toolkit::{Alignment, Element, Length, Theme, Weight};
use duydas_ui::tokens::{radius, space, text as type_scale};

use super::Message as AppMessage;
use crate::backend::{Command, Problem, SignIn};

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
}

/// What has to be put right before it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wrong {
    Address(AddressError),
    Name,
    NoPassword,
    Password(PasswordError),
    Problem(Problem),
}

impl Wrong {
    /// Where the user corrects it.
    fn field(self) -> Option<Field> {
        Some(match self {
            Self::Address(_)
            | Self::Problem(Problem::NotDuydas | Problem::Unreachable | Problem::NotTrusted) => {
                Field::Address
            }
            Self::Name | Self::Problem(Problem::NameTaken) => Field::Name,
            Self::NoPassword | Self::Password(_) | Self::Problem(Problem::Unauthorized) => {
                Field::Password
            }
            Self::Problem(_) => return None,
        })
    }

    fn text(self, l: &Localizer, is_new: bool) -> String {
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
            Self::Problem(problem) => match problem {
                Problem::Unauthorized => Key::ErrorUnauthorized,
                Problem::NameTaken => Key::ErrorNameTaken,
                Problem::SignUpClosed => Key::ErrorSignUpClosed,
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
                Problem::NoAnswer if is_new => Key::ErrorNoAnswerSignUp,
                Problem::NoAnswer => Key::ErrorNoAnswer,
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
    is_revealed: bool,
    is_new: bool,
    wrong: Option<Wrong>,
    /// Where the keyboard is to go, and how often it was sent somewhere.
    focus: (Field, u64),
    /// The field that the user was in last.
    last: Field,
    waiting: Option<Waiting>,
}

impl Form {
    pub(super) fn new() -> Self {
        Self {
            address: Content::new(),
            name: Content::new(),
            password: Content::secret(),
            is_revealed: false,
            is_new: false,
            wrong: None,
            focus: (Field::Address, 0),
            last: Field::Address,
            waiting: None,
        }
    }

    /// Gives what is to be done, if anything.
    pub(super) fn update(&mut self, message: Message) -> Option<Command> {
        match message {
            // One that was on its way when the form was sent would not be in what was sent.
            Message::Edit(field, action) if self.waiting.is_none() => {
                self.last = field;
                self.content(field).perform(action);
            }
            Message::Edit(..) => {}
            Message::Reveal(is_revealed) => self.is_revealed = is_revealed,
            Message::New(is_new) if self.waiting.is_none() => {
                self.is_new = is_new;
                self.wrong = None;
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
        self.waiting = None;
        self.refuse(problem.map(Wrong::Problem));
    }

    /// The user ended the wait, but the answer had come already.
    pub(super) fn is_unwanted(&self) -> bool {
        matches!(&self.waiting, Some(Waiting::Server(interrupt)) if interrupt.is_stopped())
    }

    fn refuse(&mut self, wrong: Option<Wrong>) {
        self.wrong = wrong;
        // The fields took no keys during the wait. Where nothing is to be corrected, the last
        // one has them again.
        let field = wrong.and_then(Wrong::field).unwrap_or(self.last);
        self.focus = (field, self.focus.1 + 1);
    }

    /// What is wrong, for a screen reader to say.
    pub(super) fn trouble(&self, l: &Localizer) -> Option<String> {
        self.wrong.map(|wrong| wrong.text(l, self.is_new))
    }

    #[cfg(test)]
    pub(super) fn focused(&self) -> Field {
        self.focus.0
    }

    fn content(&mut self, field: Field) -> &mut Content {
        match field {
            Field::Address => &mut self.address,
            Field::Name => &mut self.name,
            Field::Password => &mut self.password,
        }
    }

    fn wanted(&self) -> Result<SignIn, Wrong> {
        let address: Address = self.address.text().parse().map_err(Wrong::Address)?;
        // As phones and some people begin a name with a capital letter.
        let name = self.name.text().trim().to_ascii_lowercase();
        check_user_name(&name).map_err(|_| Wrong::Name)?;
        let password = self.password.text();
        if password.is_empty() {
            return Err(Wrong::NoPassword);
        }
        if self.is_new {
            check_password(password).map_err(Wrong::Password)?;
        }
        Ok(SignIn {
            address,
            name,
            password: Secret::new(password.to_owned()),
            is_new: self.is_new,
            interrupt: Interrupt::new(),
        })
    }

    /// What can be tried once more without the form.
    fn again(&self) -> Option<Command> {
        match self.wrong.filter(|_| self.waiting.is_none()) {
            Some(Wrong::Problem(Problem::StoreClosed)) => Some(Command::Resume),
            Some(Wrong::Problem(Problem::NotForgotten)) => Some(Command::Forget),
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
        let caption = |key| {
            text(l.tr(key))
                .size(type_scale::CAPTION)
                .color(theme.text_muted)
        };
        let input = |field, content, label| -> TextEditor<'a, AppMessage> {
            let input = text_input(content)
                .label(l.tr(label))
                .size(type_scale::BODY)
                .padding(space::MD);
            let input = if self.focus.0 == field {
                input.focus(self.focus.1)
            } else {
                input
            };
            if is_waiting {
                return input;
            }
            input
                .on_action(move |action| AppMessage::SignIn(Message::Edit(field, action)))
                .on_submit(AppMessage::SignIn(Message::Submit))
        };
        let address = input(Field::Address, &self.address, Key::ServerAddress)
            .placeholder(l.tr(Key::ServerAddressExample));
        let name = input(Field::Name, &self.name, Key::UserName);
        let password =
            input(Field::Password, &self.password, Key::Password).reveal(self.is_revealed);
        let reveal = if self.is_revealed {
            Key::PasswordHide
        } else {
            Key::PasswordShow
        };
        let reveal = button(text(l.tr(reveal)))
            .style(ButtonStyle::Text)
            .on_press(AppMessage::SignIn(Message::Reveal(!self.is_revealed)))
            .padding(space::MD);
        let mut form = column([
            text(l.tr(action))
                .size(type_scale::TITLE)
                .heading(2)
                .weight(Weight::Semibold)
                .into(),
            Element::from(field(caption(Key::ServerAddress), address)).key("address"),
            Element::from(field(caption(Key::UserName), name)).key("name"),
            Element::from(field(
                caption(Key::Password),
                row([password.into(), reveal.into()])
                    .spacing(space::XS)
                    .align_items(Alignment::Center),
            ))
            .key("password"),
        ])
        .spacing(space::LG)
        .width(Length::Fill);
        if self.is_new {
            let shortest = i64::try_from(SHORTEST_PASSWORD).unwrap_or(i64::MAX);
            let hint = l.tr_args(Key::PasswordHint, &args!(count = shortest));
            let hint = text(hint).size(type_scale::CAPTION).color(theme.text_muted);
            form = form.push(Element::from(hint).key("hint"));
        }
        if let Some(trouble) = self.trouble(l) {
            form = form.push(Element::from(text(trouble).color(theme.danger)).key("trouble"));
        }
        if self.again().is_some() {
            let again = button(text(l.tr(Key::TryAgain)))
                .style(ButtonStyle::Secondary)
                .on_press(AppMessage::SignIn(Message::TryAgain))
                .padding(space::MD);
            form = form.push(Element::from(again).key("again"));
        }
        let is_asking = matches!(self.waiting, Some(Waiting::Server(_)));
        let submit = if is_asking { Key::SigningIn } else { action };
        let submit = button(text(l.tr(submit)))
            .on_press_maybe((!is_waiting).then_some(AppMessage::SignIn(Message::Submit)))
            .padding(space::MD);
        let (other, press) = match (is_asking, self.is_new) {
            (true, _) => (Key::Cancel, Message::Cancel),
            (false, true) => (Key::GoToSignIn, Message::New(false)),
            (false, false) => (Key::GoToSignUp, Message::New(true)),
        };
        let other = button(text(l.tr(other)))
            .style(ButtonStyle::Text)
            .on_press_maybe((is_asking || !is_waiting).then_some(AppMessage::SignIn(press)))
            .padding(space::MD);
        let form = form.push(
            Element::from(
                row([submit.into(), other.into()])
                    .spacing(space::SM)
                    .align_items(Alignment::Center),
            )
            .key("buttons"),
        );
        container(form)
            .padding(space::XL)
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

/// A field below what it is for.
fn field<'a>(
    caption: impl Into<Element<'a, AppMessage>>,
    input: impl Into<Element<'a, AppMessage>>,
) -> duydas_toolkit::widgets::Flex<'a, AppMessage> {
    column([caption.into(), input.into()])
        .spacing(space::XS)
        .width(Length::Fill)
}
