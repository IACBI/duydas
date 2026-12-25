//! The app: its state, what changes it, and what it looks like.

use std::fmt;
use std::sync::mpsc::Sender;

use duydas_i18n::{Key, Localizer, UiLocale, args};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    ButtonStyle, ContainerStyle, Jump, PickList, Text, button, column, container, horizontal_rule,
    pick_list, row, scrollable, text, text_editor, vertical_rule, virtual_list,
};
use duydas_toolkit::{
    self as toolkit, Alignment, AppCx, ColorScheme, Element, Length, Settings, Theme, Weight,
};
use duydas_ui::tokens::{radius, space, text as type_scale};

use crate::backend::{Account, Command, Event, Problem};
use crate::perf::Probe;
use sign_in::Form;

mod sign_in;

/// Placeholder channel until Phase 1 brings real communities. Channel names are user data, not UI
/// copy, so this is not a localization concern.
const DEMO_CHANNEL: &str = "general";

/// Upper bound for the composer before it scrolls internally, so a large paste cannot squeeze
/// the history pane away.
const COMPOSER_MAX_HEIGHT: f32 = 240.0;

const SIDEBAR_WIDTH: f32 = 280.0;

pub(crate) struct App {
    l10n: Localizer,
    theme: Theme,
    languages: Vec<Language>,
    /// Starts the thread that has the session.
    connect: Option<Connect>,
    /// To that thread. `None` if there is none.
    commands: Option<Sender<Command>>,
    screen: Screen,
    composer: Content,
    sent: Vec<Sent>,
    /// The id of the next message sent, which also counts the changes to `sent`.
    next_id: u64,
    probe: Option<Probe>,
}

/// Starts what does the commands and sends [`Message::Backend`].
pub(crate) type Connect = Box<dyn FnOnce(toolkit::Sender<Message>) -> Option<Sender<Command>>>;

enum Screen {
    /// The session of the last start is being read.
    Opening,
    /// Another app of this user runs.
    AlreadyOpen,
    SignIn(Box<Form>),
    Conversation(Account),
    /// The system's store may ask the user first.
    SigningOut,
}

struct Sent {
    id: u64,
    body: String,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Language(UiLocale),
    ColorScheme(Option<ColorScheme>),
    Edit(Action),
    Send,
    SignIn(sign_in::Message),
    SignOut,
    Close,
    Backend(Event),
}

/// A language as the pick list shows it: by its own name.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Language(UiLocale);

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.autonym())
    }
}

impl App {
    pub(crate) fn new(l10n: Localizer, connect: Connect, probe: Option<Probe>) -> Self {
        Self {
            l10n,
            theme: duydas_ui::theme(None),
            languages: UiLocale::selectable().into_iter().map(Language).collect(),
            connect: Some(connect),
            commands: None,
            screen: Screen::Opening,
            composer: Content::new(),
            sent: Vec::new(),
            next_id: 0,
            probe,
        }
    }

    pub(crate) fn settings(&self) -> Settings {
        Settings {
            title: self.l10n.tr(Key::AppName),
            language: Some(self.l10n.ui_locale().tag().to_owned()),
            ..Settings::default()
        }
    }

    fn send(&mut self) {
        let body = self.composer.text().trim_end();
        if body.trim_start().is_empty() {
            return;
        }
        self.sent.push(Sent {
            id: self.next_id,
            body: body.to_owned(),
        });
        self.next_id += 1;
        self.composer = Content::new();
    }

    fn ask(&mut self, command: Command, cx: &mut AppCx<'_, Message>) {
        match &self.commands {
            // It takes none any more if another app runs, and tells that itself.
            Some(commands) => drop(commands.send(command)),
            None => self.hear(Event::SignedOut(Some(Problem::System)), cx),
        }
    }

    fn hear(&mut self, event: Event, cx: &mut AppCx<'_, Message>) {
        match event {
            Event::RunsAlready => {
                self.screen = Screen::AlreadyOpen;
                cx.announce(self.l10n.tr(Key::AlreadyOpenHeading));
            }
            Event::SignedIn(account) => {
                if let Screen::SignIn(form) = &mut self.screen
                    && form.is_unwanted()
                {
                    form.signed_in_late();
                    return self.ask(Command::SignOut, cx);
                }
                cx.announce(self.signed_in_as(&account));
                self.screen = Screen::Conversation(account);
            }
            Event::SignedOut(problem) => {
                // What was typed stays, if that is where the user is.
                if !matches!(self.screen, Screen::SignIn(_)) {
                    self.screen = Screen::SignIn(Box::new(Form::new()));
                    self.composer = Content::new();
                    self.sent.clear();
                }
                if let Screen::SignIn(form) = &mut self.screen {
                    form.answered(problem);
                    if let Some(trouble) = form.trouble(&self.l10n) {
                        cx.announce(trouble);
                    }
                }
            }
        }
    }

    fn sign_in(&mut self, message: sign_in::Message, cx: &mut AppCx<'_, Message>) {
        let Screen::SignIn(form) = &mut self.screen else {
            return;
        };
        let is_sent = matches!(message, sign_in::Message::Submit);
        if let Some(command) = form.update(message) {
            if is_sent {
                cx.announce(self.l10n.tr(Key::SigningIn));
            }
            self.ask(command, cx);
        } else if is_sent && let Some(trouble) = form.trouble(&self.l10n) {
            cx.announce(trouble);
        }
    }

    fn signed_in_as(&self, account: &Account) -> String {
        let account = args!(
            name = account.name.as_str(),
            server = account.server.as_str()
        );
        self.l10n.tr_args(Key::SignedInAs, &account)
    }

    fn languages(&self) -> PickList<'_, Language, Message> {
        let l = &self.l10n;
        pick_list(&self.languages, Some(Language(l.ui_locale())), |language| {
            Message::Language(language.0)
        })
        .label(l.tr(Key::SettingsLanguage))
        .width(Length::Fill)
    }

    fn caption(&self, key: Key) -> Text<'static> {
        text(self.l10n.tr(key))
            .size(type_scale::CAPTION)
            .color(self.theme.text_muted)
    }

    fn sidebar(&self, account: &Account) -> Element<'_, Message> {
        let l = &self.l10n;
        let sign_out = button(text(l.tr(Key::SignOut)))
            .style(ButtonStyle::Secondary)
            .on_press(Message::SignOut)
            .padding(space::SM);
        let not_kept = (!account.is_kept).then(|| self.caption(Key::SessionNotKept).into());
        let number = args!(value = l.format_integer(1_234_567));
        let date = args!(date = l.format_date(2026, 11, 21).unwrap_or_default());
        let uppercase = args!(text = l.uppercase("istanbul"));
        let rows = [
            text(self.signed_in_as(account)).into(),
            sign_out.into(),
            horizontal_rule().into(),
            text(l.tr(Key::SettingsTitle))
                .size(type_scale::TITLE)
                .heading(2)
                .weight(Weight::Semibold)
                .into(),
            self.caption(Key::SettingsLanguage).into(),
            self.languages().into(),
            horizontal_rule().into(),
            self.caption(Key::SettingsPreviewHeading).into(),
            text(l.tr_args(Key::SettingsPreviewNumber, &number)).into(),
            text(l.tr_args(Key::SettingsPreviewDate, &date)).into(),
            text(l.tr_args(Key::SettingsPreviewUppercase, &uppercase)).into(),
        ];
        column(rows.into_iter().chain(not_kept))
            .spacing(space::SM)
            .padding(space::XL)
            .width(SIDEBAR_WIDTH)
            .height(Length::Fill)
            .into()
    }

    /// A screen in the middle of the window, which scrolls if the window is too small.
    fn middle<'a>(&'a self, content: Element<'a, Message>) -> Element<'a, Message> {
        let l = &self.l10n;
        let languages = container(self.languages()).max_width(SIDEBAR_WIDTH);
        let content = column([
            text(l.tr(Key::WelcomeHeading))
                .size(type_scale::DISPLAY)
                .heading(1)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::AppTagline)).size(type_scale::TITLE).into(),
            content.key("content"),
            languages.into(),
        ])
        .spacing(space::LG)
        .padding(space::XL)
        .width(Length::Fill)
        .align_items(Alignment::Center);
        scrollable(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn already_open(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        column([
            text(l.tr(Key::AlreadyOpenHeading))
                .size(type_scale::TITLE)
                .heading(2)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::AlreadyOpenBody)).into(),
            button(text(l.tr(Key::CloseWindow)))
                .on_press(Message::Close)
                .padding(space::MD)
                .into(),
        ])
        .spacing(space::LG)
        .align_items(Alignment::Center)
        .into()
    }

    fn history(&self) -> Element<'_, Message> {
        let style = ContainerStyle {
            background: Some(self.theme.surface),
            radius: radius::SM,
            ..ContainerStyle::default()
        };
        let list = virtual_list(
            &self.sent,
            |sent| sent.id,
            move |sent| {
                container(text(sent.body.as_str()).size(type_scale::BODY))
                    .padding(space::SM)
                    .width(Length::Fill)
                    .style(style)
                    .into()
            },
        )
        .spacing(space::XS)
        .estimate(type_scale::BODY * 1.5 + 2.0 * space::SM)
        .revision(self.next_id)
        .follow_end(true)
        // Sending shows the message, wherever the user had scrolled to.
        .jump(self.next_id, Jump::end())
        // Tab reaches the history, and the arrow keys go from message to message, which is how
        // a screen reader reads it.
        .browsable(true)
        .label(self.l10n.tr(Key::MessageHistory));
        // The list keeps its scroll position whatever else the conversation shows.
        Element::from(list).key("history")
    }

    fn composer(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        let editor = text_editor(&self.composer)
            .placeholder(l.tr_args(Key::ComposerPlaceholder, &args!(channel = DEMO_CHANNEL)))
            .on_action(Message::Edit)
            .on_submit(Message::Send)
            .size(type_scale::BODY)
            .padding(space::MD)
            .max_height(COMPOSER_MAX_HEIGHT);
        let send = button(text(l.tr(Key::ComposerSend)))
            .on_press(Message::Send)
            .padding(space::MD);
        row([editor.into(), send.into()])
            .spacing(space::SM)
            .align_items(Alignment::End)
            .width(Length::Fill)
            .into()
    }

    fn conversation(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        let header = column([
            text(l.tr(Key::WelcomeHeading))
                .size(type_scale::DISPLAY)
                .heading(1)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::AppTagline)).size(type_scale::TITLE).into(),
            text(l.tr(Key::WelcomeBody)).into(),
        ])
        .spacing(space::SM);
        let count = i64::try_from(self.sent.len()).unwrap_or(i64::MAX);
        let count = args!(count = count, countText = l.format_integer(count));
        column([
            header.into(),
            horizontal_rule().into(),
            text(l.tr_args(Key::MessageCount, &count))
                .size(type_scale::CAPTION)
                .color(self.theme.text_muted)
                .into(),
            self.history(),
            self.composer(),
            self.caption(Key::ComposerHint).into(),
        ])
        .spacing(space::MD)
        .padding(space::XL)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

impl toolkit::App for App {
    type Message = Message;

    fn started(&mut self, cx: &mut AppCx<'_, Message>) {
        self.commands = self.connect.take().and_then(|connect| connect(cx.sender()));
        self.ask(Command::Resume, cx);
    }

    fn update(&mut self, message: Message, cx: &mut AppCx<'_, Message>) {
        match message {
            Message::Language(locale) => {
                // Rebuilding the localizer is the whole language switch: every view reads from
                // it. Text shaping and the title bar are the toolkit's.
                self.l10n = Localizer::new(locale);
                cx.set_language(locale.tag());
                cx.set_title(self.l10n.tr(Key::AppName));
            }
            Message::ColorScheme(scheme) => self.theme = duydas_ui::theme(scheme),
            Message::Edit(action) => self.composer.perform(action),
            Message::Send => self.send(),
            Message::SignIn(message) => self.sign_in(message, cx),
            Message::SignOut => {
                self.screen = Screen::SigningOut;
                self.ask(Command::SignOut, cx);
            }
            Message::Close => cx.exit(),
            Message::Backend(event) => self.hear(event, cx),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        match &self.screen {
            Screen::Opening => self.middle(self.caption(Key::Opening).into()),
            Screen::SigningOut => self.middle(self.caption(Key::SigningOut).into()),
            Screen::AlreadyOpen => self.middle(self.already_open()),
            Screen::SignIn(form) => self.middle(form.view(&self.l10n, &self.theme)),
            Screen::Conversation(account) => row([
                self.sidebar(account),
                vertical_rule().into(),
                self.conversation(),
            ])
            .height(Length::Fill)
            .into(),
        }
    }

    fn theme(&self) -> Theme {
        self.theme
    }

    fn color_scheme_changed(&self, scheme: Option<ColorScheme>) -> Option<Message> {
        Some(Message::ColorScheme(scheme))
    }

    fn first_frame_shown(&self) {
        if let Some(probe) = self.probe {
            probe.first_present();
        }
    }
}

#[cfg(test)]
mod tests;
