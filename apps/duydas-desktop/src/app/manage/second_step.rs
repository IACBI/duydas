//! Codes from an authenticator app as the second step of signing in (ADR 0094): turning it on, the
//! recovery codes, and turning it off.

use duydas_client::secret::Secret;
use duydas_i18n::{Key, Localizer};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{ButtonStyle, column, container, row, squares, text};
use duydas_toolkit::{Alignment, Element, Length, Theme};
use duydas_ui::qr::Code;
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::{Copied, FORM_WIDTH, Keys, Message, Outcome, Page, Pages, act, card, quiet};
use crate::backend::{Command, Manage, Managed, Unmanaged};

/// How long a side of the picture is at most.
const PICTURE: f32 = 212.0;

#[derive(Debug, Clone)]
pub(crate) enum StepMessage {
    Password(Action),
    Code(Action),
    /// Asks for a key for the app.
    Begin,
    /// Does not turn it on after all.
    Undo,
    TurnOn,
    TurnOff,
    /// The user has the recovery codes.
    Noted,
}

pub(super) struct SecondStep {
    password: Content,
    code: Content,
    /// For the user's app, until a code from it turns it on.
    key: Option<Secret>,
    /// The same for its camera.
    picture: Option<Code>,
    /// The user asked for one and is still here.
    awaits_key: bool,
    /// The server cannot show them again, so they stay until the user has them.
    codes: Vec<Secret>,
    /// If it is on, they were lost on the way. The user has to know that also when they come back.
    lacks_codes: bool,
    /// Nobody knows what became of the last request, and the server is asked.
    is_unclear: bool,
}

impl SecondStep {
    pub(super) fn new() -> Self {
        Self {
            password: Content::secret(),
            code: Content::secret(),
            key: None,
            picture: None,
            awaits_key: false,
            codes: Vec::new(),
            lacks_codes: false,
            is_unclear: false,
        }
    }

    /// The user goes to another page. Nothing that they typed waits for whoever comes next.
    pub(super) fn leave(&mut self) {
        let codes = std::mem::take(&mut self.codes);
        *self = Self {
            codes,
            lacks_codes: self.lacks_codes,
            is_unclear: self.is_unclear,
            ..Self::new()
        };
    }

    pub(super) fn has_codes(&self) -> bool {
        !self.codes.is_empty()
    }

    pub(super) fn key(&self) -> Option<String> {
        self.key.as_ref().map(|key| key.text().to_owned())
    }

    /// One in each line.
    pub(super) fn codes(&self) -> Option<String> {
        let codes: Vec<_> = self.codes.iter().map(Secret::text).collect();
        (!codes.is_empty()).then(|| codes.join("\n"))
    }
}

impl Pages {
    pub(super) fn has_step(&self) -> bool {
        self.me.as_ref().is_some_and(|me| me.has_authenticator)
    }

    pub(super) fn step_is(&self) -> Key {
        if self.has_step() {
            Key::SecondStepIsOn
        } else {
            Key::SecondStepOff
        }
    }

    pub(in crate::app) fn has_recovery_codes(&self) -> bool {
        self.step.has_codes()
    }

    pub(super) fn update_step(&mut self, message: StepMessage) -> Option<Command> {
        let sends = matches!(
            message,
            StepMessage::Begin | StepMessage::TurnOn | StepMessage::TurnOff
        );
        if sends && self.is_waiting {
            return None;
        }
        match message {
            StepMessage::Password(action) => {
                self.step.password.perform(action);
                self.keys.0 = Keys::Stay;
            }
            StepMessage::Code(action) => {
                self.step.code.perform(action);
                self.keys.0 = Keys::Stay;
            }
            StepMessage::Begin => {
                let password = self.password()?;
                self.step.awaits_key = true;
                return self.change(Manage::NewAuthenticator(password));
            }
            StepMessage::Undo => {
                self.step.leave();
                self.outcome = None;
                self.send_keys(Keys::Field);
            }
            StepMessage::TurnOn => {
                let code = self.code_or(Keys::Field)?;
                return self.change(Manage::ConfirmAuthenticator(code));
            }
            StepMessage::TurnOff => {
                let password = self.password()?;
                let code = self.code_or(Keys::Code)?;
                return self.change(Manage::RemoveAuthenticator { password, code });
            }
            StepMessage::Noted => {
                self.step.codes = Vec::new();
                self.outcome = None;
                self.send_keys(Keys::Close);
            }
        }
        None
    }

    /// What the user typed, or else they are told that it is missing.
    fn password(&mut self) -> Option<Secret> {
        let password = self.step.password.text();
        if password.is_empty() {
            self.tell(Outcome::NoPassword);
            self.send_keys(Keys::Field);
            return None;
        }
        Some(Secret::new(password.to_owned()))
    }

    fn code_or(&mut self, field: Keys) -> Option<Secret> {
        let code = self.step.code.text().trim();
        if is_blank(code) {
            self.tell(Outcome::NoCode);
            self.send_keys(field);
            return None;
        }
        Some(Secret::new(code.to_owned()))
    }

    /// The server says whether it is on. It may have been changed on another device.
    pub(super) fn know_step(&mut self, is_on: bool) {
        let was_unclear = std::mem::take(&mut self.step.is_unclear);
        self.step.lacks_codes &= is_on;
        if self.has_step() == is_on {
            return;
        }
        self.code_field_changes(is_on);
        if is_on && matches!(self.outcome, Some(Outcome::StepOff)) {
            self.outcome = None;
        }
        if !is_on {
            // They went with it.
            self.step.codes = Vec::new();
            let says_on = matches!(
                self.outcome,
                Some(Outcome::StepOn | Outcome::Not(_, Unmanaged::HasAuthenticator))
            );
            if says_on {
                self.outcome = None;
            }
        }
        if self.page == Page::SecondStep {
            self.step.leave();
            // What it was about is not on the page any more.
            self.outcome = None;
            self.is_step_untold = true;
            // It came of what the user did, and they have not typed since.
            if was_unclear && matches!(self.keys.0, Keys::Field | Keys::Code) {
                self.send_keys(Keys::Field);
            } else {
                self.send_keys_away();
            }
        }
    }

    pub(super) fn set_has_step(&mut self, is_on: bool) {
        if let Some(me) = &mut self.me {
            me.has_authenticator = is_on;
        }
    }

    fn set_step(&mut self, is_on: bool) {
        self.set_has_step(is_on);
        self.step.lacks_codes = false;
        self.step.is_unclear = false;
        self.step.leave();
    }

    pub(super) fn step_done(&mut self, done: Managed) {
        match done {
            Managed::Authenticator(key) => {
                // Whoever left the page has to begin anew, also if they are back.
                if !self.step.awaits_key {
                    return;
                }
                self.step.leave();
                let name = self.me.as_ref().map_or("", |me| &me.name);
                self.step.picture = Code::new(otpauth(&self.server, name, &key).text());
                self.step.key = Some(key);
                self.send_keys(Keys::Field);
                self.tell(Outcome::KeyMade);
            }
            Managed::RecoveryCodes(codes) => {
                self.set_step(true);
                self.step.codes = codes;
                // Not the button that hides them: Enter may be pressed once more.
                self.send_keys_on(Page::SecondStep, Keys::RecoveryCodes);
                self.tell(Outcome::StepOn);
            }
            _ => {
                self.set_step(false);
                self.send_keys_on(Page::SecondStep, Keys::Field);
                self.tell(Outcome::StepOff);
            }
        }
    }

    /// Whether there is anything to say about it.
    pub(super) fn step_not_done(&mut self, what: &Manage, why: Unmanaged) -> bool {
        let is_code = matches!(why, Unmanaged::CodeWrong | Unmanaged::CodesPaused);
        let is_unclear = why == Unmanaged::MayBeDone;
        if is_code || is_unclear {
            // None is taken twice, and the next one is another.
            self.step.code = Content::secret();
        }
        let is_first = matches!(what, Manage::ConfirmAuthenticator(_));
        // The user has left the page, and there it begins anew.
        if is_code && is_first && self.step.key.is_none() {
            return false;
        }
        if is_unclear && !matches!(what, Manage::NewAuthenticator(_)) {
            self.step.is_unclear = true;
            self.step.lacks_codes = is_first;
        }
        if why == Unmanaged::HasAuthenticator {
            self.set_step(true);
        }
        let is_key_gone = matches!(why, Unmanaged::NotAllowed | Unmanaged::MayBeDone);
        if is_first && is_key_gone {
            self.step.leave();
        }
        let is_beside = matches!(what, Manage::RemoveAuthenticator { .. });
        let field = if is_code && is_beside {
            Keys::Code
        } else {
            Keys::Field
        };
        self.send_keys_on(Page::SecondStep, field);
        true
    }

    pub(super) fn step_page<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        let (name, parts) = if self.step.has_codes() {
            ("codes", self.recovery_codes(l, theme))
        } else if self.has_step() {
            ("on", self.step_on(l, theme))
        } else if let Some(key) = &self.step.key {
            ("key", self.step_key(l, theme, key))
        } else {
            ("off", self.step_off(l, theme))
        };
        let form = column(parts).spacing(space::SM).width(Length::Fill);
        vec![Element::from(container(form).max_width(FORM_WIDTH)).key(name)]
    }

    fn step_off<'a>(&'a self, l: &Localizer, theme: Theme) -> Vec<Element<'a, AppMessage>> {
        let mut parts = vec![text(l.tr(Key::SecondStepAbout)).into()];
        parts.extend(self.password_field(l, theme, StepMessage::Begin));
        parts.extend(self.outcome(l, theme));
        parts.push(self.step_button(l, Key::SecondStepBegin, StepMessage::Begin));
        parts
    }

    fn step_key<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        key: &'a Secret,
    ) -> Vec<Element<'a, AppMessage>> {
        let copy = act(
            l.tr(Key::Copy),
            ButtonStyle::Secondary,
            Some(Message::Copy(Copied::Key)),
        );
        let written = column([
            quiet(l.tr(Key::SecondStepKey), theme),
            text(grouped(key.text()))
                .secret()
                .width(Length::Fill)
                .into(),
            copy.label(l.tr(Key::CopyKey)).into(),
        ])
        .spacing(space::SM)
        .width(Length::Fill);
        let picture = self.step.picture.as_ref().map(|code| {
            squares(code.side(), PICTURE, |x, y| code.is_dark_in_picture(x, y))
                .label(l.tr(Key::SecondStepPicture))
                .into()
        });
        // Beside each other, so that less of the page has to be scrolled in a small window.
        let both = row(picture.into_iter().chain([written.into()]))
            .spacing(space::MD)
            .align_items(Alignment::Center);
        let mut parts = vec![text(l.tr(Key::SecondStepKeyHint)).into(), both.into()];
        let mut below = Vec::from(self.code_field(l, theme, Keys::Field, StepMessage::TurnOn));
        below.extend(self.outcome(l, theme));
        let undo = (!self.is_waiting).then_some(Message::Step(StepMessage::Undo));
        let undo = act(l.tr(Key::Cancel), ButtonStyle::Text, undo);
        let buttons = row([
            self.step_button(l, Key::SecondStepTurnOn, StepMessage::TurnOn),
            undo.into(),
        ]);
        below.push(Element::from(buttons.spacing(space::SM)).key("buttons"));
        // The field has the keys, and the button is to be in sight with it.
        let below = column(below).spacing(space::SM).width(Length::Fill);
        parts.push(container(below).whole(true).into());
        parts
    }

    fn recovery_codes<'a>(&'a self, l: &Localizer, theme: Theme) -> Vec<Element<'a, AppMessage>> {
        let codes = self.step.codes.iter().map(|code| {
            text(code.text())
                .secret()
                .size(type_scale::BODY)
                .width(Length::Fill)
                .into()
        });
        let codes = column(codes).spacing(space::XS).width(Length::Fill);
        let codes = container(codes)
            .padding(space::MD)
            .width(Length::Fill)
            .style(card(theme));
        let copy = act(
            l.tr(Key::Copy),
            ButtonStyle::Secondary,
            Some(Message::Copy(Copied::RecoveryCodes)),
        )
        .label(l.tr(Key::CopyRecoveryCodes));
        let noted = act(
            l.tr(Key::SecondStepNoted),
            ButtonStyle::Primary,
            Some(Message::Step(StepMessage::Noted)),
        );
        let mut parts = vec![
            text(l.tr(Key::SecondStepCodesHint)).into(),
            Element::from(codes).key("codes"),
        ];
        parts.extend(self.outcome(l, theme));
        let buttons = row([
            self.with_keys(copy, Keys::RecoveryCodes).key("copy"),
            Element::from(noted).key("noted"),
        ]);
        parts.push(Element::from(buttons.spacing(space::SM)).key("buttons"));
        parts
    }

    fn step_on<'a>(&'a self, l: &Localizer, theme: Theme) -> Vec<Element<'a, AppMessage>> {
        let mut parts = vec![
            text(l.tr(Key::SecondStepIsOn)).into(),
            quiet(l.tr(Key::SecondStepOnHint), theme),
        ];
        if self.step.lacks_codes {
            let lost = text(l.tr(Key::SecondStepMayBeOn)).color(theme.danger);
            parts.push(Element::from(lost).key("lost"));
        }
        parts.extend(self.password_field(l, theme, StepMessage::TurnOff));
        parts.extend(self.code_field(l, theme, Keys::Code, StepMessage::TurnOff));
        parts.push(quiet(l.tr(Key::CodeHint), theme).key("hint"));
        parts.extend(self.outcome(l, theme));
        parts.push(self.step_button(l, Key::SecondStepTurnOff, StepMessage::TurnOff));
        parts
    }

    fn password_field<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        submit: StepMessage,
    ) -> [Element<'a, AppMessage>; 2] {
        let edit = |action| Message::Step(StepMessage::Password(action));
        let content = &self.step.password;
        let submit = Message::Step(submit);
        let field = self.field(l, Key::Password, content, Keys::Field, edit, submit);
        [quiet(l.tr(Key::Password), theme), field.key("password")]
    }

    fn code_field<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        whose: Keys,
        submit: StepMessage,
    ) -> [Element<'a, AppMessage>; 2] {
        let edit = |action| Message::Step(StepMessage::Code(action));
        let submit = Message::Step(submit);
        let field = self.field(l, Key::Code, &self.step.code, whose, edit, submit);
        [quiet(l.tr(Key::Code), theme), field.key("code")]
    }

    fn step_button<'a>(
        &self,
        l: &Localizer,
        key: Key,
        message: StepMessage,
    ) -> Element<'a, AppMessage> {
        let style = if matches!(message, StepMessage::TurnOff) {
            ButtonStyle::Danger
        } else {
            ButtonStyle::Primary
        };
        let message = (!self.is_waiting).then_some(Message::Step(message));
        Element::from(act(l.tr(key), style, message)).key("go")
    }
}

/// What the app takes from the picture, in the form that Google Authenticator brought in and others
/// read too. It shows the server's name with the code, as someone can have accounts on several.
fn otpauth(server: &str, user: &str, key: &Secret) -> Secret {
    let host = server.split_once("://").map_or(server, |(_, host)| host);
    // Without the port. A colon would end the name, and only an IPv6 address has more of them.
    let host = match host.split_once(']') {
        Some((address, _)) => address.trim_start_matches('[').replace(':', "-"),
        None => host.split(':').next().unwrap_or(host).to_owned(),
    };
    let (host, user) = (encoded(&host), encoded(user));
    // In one piece: a string that grows leaves what it had behind.
    let parts = [
        "otpauth://totp/",
        &host,
        ":",
        &user,
        "?secret=",
        key.text(),
        "&issuer=",
        &host,
    ];
    Secret::new(parts.concat())
}

/// With `%` and two digits for what means something in an address (RFC 3986).
fn encoded(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The server leaves out what people put between the digits, so nothing would be left of this.
pub(in crate::app) fn is_blank(code: &str) -> bool {
    code.chars().all(|c| c.is_whitespace() || c == '-')
}

/// In fours, as someone types it into a phone. Apps leave the spaces out.
fn grouped(key: &str) -> String {
    let mut shown = String::with_capacity(key.len() * 5 / 4);
    for (at, c) in key.chars().enumerate() {
        if at > 0 && at % 4 == 0 {
            shown.push(' ');
        }
        shown.push(c);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_of_this_key_and_user() {
        let mut pages = Pages::new("https://chat.example.org:8443".to_owned());
        pages.know(duydas_proto::requests::Me {
            user_id: 1,
            name: "ada".to_owned(),
            permissions: 0,
            has_authenticator: false,
        });
        pages.step.awaits_key = true;
        let key = Secret::new("ABCD2345".to_owned());
        pages.step_done(Managed::Authenticator(key));
        let said = "otpauth://totp/chat.example.org:ada?secret=ABCD2345&issuer=chat.example.org";
        assert!(pages.step.picture == Code::new(said));
        pages.close();
        assert!(pages.step.picture.is_none());
    }

    #[test]
    fn the_picture_says_what_apps_expect() {
        let of = |server| {
            let key = Secret::new("ABCD2345".to_owned());
            otpauth(server, "ada.b-c", &key).text().to_owned()
        };
        assert_eq!(
            of("https://chat.example.org"),
            "otpauth://totp/chat.example.org:ada.b-c?secret=ABCD2345&issuer=chat.example.org"
        );
        assert_eq!(of("https://chat.example.org:8443"), of("chat.example.org"));
        let local = of("http://127.0.0.1:8080");
        assert!(local.ends_with("&issuer=127.0.0.1"), "{local}");
        for v6 in ["https://[2001:db8::1]", "https://[2001:db8::1]:8443"] {
            assert_eq!(
                of(v6),
                "otpauth://totp/2001-db8--1:ada.b-c?secret=ABCD2345&issuer=2001-db8--1"
            );
        }
    }

    /// Otherwise it could end the name, or add something of its own.
    #[test]
    fn what_means_something_in_an_address_is_encoded() {
        let key = Secret::new("ABCD2345".to_owned());
        assert_eq!(
            otpauth("https://a&b", "a b:c?d=\u{e9}%", &key).text(),
            "otpauth://totp/a%26b:a%20b%3Ac%3Fd%3D%C3%A9%25?secret=ABCD2345&issuer=a%26b"
        );
    }

    /// What went wrong is kept until the next request, and that may be a long time.
    #[test]
    fn what_went_wrong_is_kept_without_the_password() {
        let mut pages = Pages::new("https://chat.example.org".to_owned());
        let what = || Manage::NewAuthenticator(Secret::new("geheim".to_owned()));
        let place = super::super::Place {
            shown: None,
            channels: &[],
        };
        pages.hear(what(), Err(Unmanaged::NotAllowed), place);
        let kept = Outcome::Not(what().without_secrets(), Unmanaged::NotAllowed);
        assert!(pages.outcome == Some(kept));
    }
}
