//! The Phase 0 shell on the in-house toolkit: localized copy, a language pick list that takes
//! effect at once, a history that scrolls, and a composer: Enter sends, Shift+Enter starts a
//! line, and input methods compose inline.
//!
//! cargo run --release -p duydas-toolkit --example shell

use std::fmt;

use duydas_i18n::{Key, Localizer, UiLocale, args};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    button, column, container, horizontal_rule, pick_list, row, text, text_editor, vertical_rule,
    virtual_list,
};
use duydas_toolkit::{Alignment, App, AppCx, Element, Length, Settings, Theme, Weight};

/// The composer's tallest before it scrolls, so a long paste cannot squeeze the history away.
const COMPOSER_MAX_HEIGHT: f32 = 240.0;

/// A language as the pick list shows it: in its own name.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Language(UiLocale);

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.autonym())
    }
}

struct Shell {
    l10n: Localizer,
    languages: Vec<Language>,
    /// The messages sent, with the ids the history keys its rows by.
    sent: Vec<(u64, String)>,
    next_id: u64,
    composer: Content,
}

#[derive(Debug, Clone)]
enum Message {
    Locale(UiLocale),
    Edit(Action),
    Send,
}

impl App for Shell {
    type Message = Message;

    fn update(&mut self, message: Message, cx: &mut AppCx<'_, Message>) {
        match message {
            Message::Locale(locale) => {
                self.l10n = Localizer::new(locale);
                cx.set_language(locale.tag());
                cx.set_title(self.l10n.tr(Key::AppName));
            }
            Message::Edit(action) => self.composer.perform(action),
            Message::Send => {
                let body = self.composer.text().trim();
                if !body.is_empty() {
                    self.sent.push((self.next_id, body.to_owned()));
                    self.next_id += 1;
                    self.composer = Content::new();
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        let header = column([
            text(l.tr(Key::WelcomeHeading))
                .size(30.0)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::AppTagline)).size(20.0).into(),
            text(l.tr(Key::WelcomeBody)).into(),
        ])
        .spacing(8.0);

        let count = i64::try_from(self.sent.len()).unwrap_or(i64::MAX);
        let count_args = args!(count = count, countText = l.format_integer(count));
        let theme = self.theme();
        // Only the messages in view are laid out, however long the history grows; it starts at
        // the newest and follows new ones while it is there.
        let history = Element::from(
            virtual_list(
                &self.sent,
                |(id, _)| *id,
                move |(_, body)| {
                    container(text(body.as_str()))
                        .padding(8.0)
                        .width(Length::Fill)
                        .background(theme.surface)
                        .into()
                },
            )
            .spacing(4.0)
            .estimate(40.0)
            // The history only grows, by sending: the next id counts its changes.
            .revision(self.next_id)
            .follow_end(true),
        )
        .key("history");

        let composer = row([
            text_editor(&self.composer)
                .placeholder(l.tr_args(Key::ComposerPlaceholder, &args!(channel = "general")))
                .on_action(Message::Edit)
                .on_submit(Message::Send)
                .padding(12.0)
                .max_height(COMPOSER_MAX_HEIGHT)
                .into(),
            button(text(l.tr(Key::ComposerSend)))
                .on_press(Message::Send)
                .padding(12.0)
                .into(),
        ])
        .spacing(8.0)
        .align_items(Alignment::End)
        .width(Length::Fill);

        let conversation = column([
            header.into(),
            horizontal_rule().into(),
            text(l.tr_args(Key::MessageCount, &count_args))
                .size(12.0)
                .into(),
            history,
            composer.into(),
            text(l.tr(Key::ComposerHint)).size(12.0).into(),
        ])
        .spacing(12.0)
        .padding(24.0)
        .width(Length::Fill)
        .height(Length::Fill);

        row([self.sidebar(), vertical_rule().into(), conversation.into()])
            .height(Length::Fill)
            .into()
    }

    fn theme(&self) -> Theme {
        Theme::DARK
    }
}

impl Shell {
    fn sidebar(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        let languages = pick_list(&self.languages, Some(Language(l.ui_locale())), |language| {
            Message::Locale(language.0)
        })
        .width(Length::Fill);
        let date = l.format_date(2026, 11, 21).unwrap_or_default();
        column([
            text(l.tr(Key::SettingsTitle))
                .size(20.0)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::SettingsLanguage)).size(12.0).into(),
            languages.into(),
            horizontal_rule().into(),
            text(l.tr(Key::SettingsPreviewHeading)).size(12.0).into(),
            text(l.tr_args(
                Key::SettingsPreviewNumber,
                &args!(value = l.format_integer(1_234_567)),
            ))
            .into(),
            text(l.tr_args(Key::SettingsPreviewDate, &args!(date = date))).into(),
            text(l.tr_args(
                Key::SettingsPreviewUppercase,
                &args!(text = l.uppercase("istanbul")),
            ))
            .into(),
        ])
        .spacing(8.0)
        .padding(24.0)
        .width(280.0)
        .height(Length::Fill)
        .into()
    }
}

fn main() -> Result<(), duydas_toolkit::Error> {
    let l10n = Localizer::system();
    let settings = Settings {
        title: l10n.tr(Key::AppName),
        language: Some(l10n.ui_locale().tag().to_owned()),
        ..Settings::default()
    };
    duydas_toolkit::run(
        settings,
        Shell {
            l10n,
            languages: UiLocale::selectable().into_iter().map(Language).collect(),
            sent: Vec::new(),
            next_id: 0,
            composer: Content::new(),
        },
    )?;
    Ok(())
}
