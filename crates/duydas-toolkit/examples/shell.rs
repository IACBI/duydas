//! The Phase 0 shell on the in-house toolkit: localized copy, a language switch that takes
//! effect at once, and a history that scrolls. The composer arrives with text editing, so Send
//! posts sample messages for now.
//!
//! cargo run --release -p duydas-toolkit --example shell

use duydas_i18n::{Key, Localizer, UiLocale, args};
use duydas_toolkit::widgets::{
    ButtonStyle, button, column, container, horizontal_rule, row, scrollable, text, vertical_rule,
};
use duydas_toolkit::{App, AppCx, Element, Length, Settings, Theme, Weight};

/// Sample messages: user data, not UI copy, so not localized.
const SAMPLES: [&str; 4] = [
    "Yarın İstanbul'daki toplantıya ılık bir çay ve şişli bir dosyayla geliyorum.",
    "明日の会議は十時からです。資料を共有しますね。",
    "Pushed the fix; the scroll offset now snaps to whole pixels.",
    "Iğdır'dan Ünye'ye: ÇĞİÖŞÜ çğıöşü — ok?",
];
const MAX_MESSAGES: usize = 200;

struct Shell {
    l10n: Localizer,
    sent: Vec<&'static str>,
    /// Sends so far, to cycle through the samples.
    sends: usize,
}

#[derive(Debug, Clone)]
enum Message {
    Locale(UiLocale),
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
            Message::Send => {
                if self.sent.len() == MAX_MESSAGES {
                    self.sent.remove(0);
                }
                self.sent.push(SAMPLES[self.sends % SAMPLES.len()]);
                self.sends += 1;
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
        let history = Element::from(scrollable(
            column(self.sent.iter().map(|m| {
                container(text(*m))
                    .padding(8.0)
                    .width(Length::Fill)
                    .background(theme.surface)
                    .into()
            }))
            .spacing(4.0)
            .width(Length::Fill),
        ))
        .key("history");

        let composer = row([
            container(
                text(l.tr_args(Key::ComposerPlaceholder, &args!(channel = "general")))
                    .color(theme.text_muted),
            )
            .padding(12.0)
            .width(Length::Fill)
            .background(theme.surface)
            .into(),
            button(text(l.tr(Key::ComposerSend)))
                .on_press(Message::Send)
                .padding(12.0)
                .into(),
        ])
        .spacing(8.0)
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
        let current = l.ui_locale();
        let languages = column(UiLocale::selectable().into_iter().map(|locale| {
            let style = if locale == current {
                ButtonStyle::Primary
            } else {
                ButtonStyle::Secondary
            };
            button(text(locale.autonym()))
                .style(style)
                .width(Length::Fill)
                .on_press(Message::Locale(locale))
                .into()
        }))
        .spacing(4.0)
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
            sent: Vec::new(),
            sends: 0,
        },
    )?;
    Ok(())
}
