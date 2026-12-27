//! What the user chose for the app on this device. It is a small file of lines, which has nothing
//! private and is there before anybody signs in.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use duydas_i18n::UiLocale;

/// Its name in the app's folder.
const NAME: &str = "settings.txt";
/// While it is being written.
const NEW: &str = "settings.new";
/// No file of ours is longer.
const LONGEST: u64 = 4096;

const LANGUAGE: &str = "language";
const NOTICES: &str = "notices";

/// What the system shows of new messages while the user is not in the app's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Notices {
    /// Who wrote, where, and the beginning of it.
    #[default]
    Text,
    /// Only how many there are, for whoever lets others see their screen.
    Count,
    Nothing,
}

impl Notices {
    pub(crate) const ALL: [Self; 3] = [Self::Text, Self::Count, Self::Nothing];

    /// In the file.
    const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Count => "count",
            Self::Nothing => "off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Settings {
    /// `None` for that of the system.
    pub(crate) language: Option<UiLocale>,
    pub(crate) notices: Notices,
}

impl Settings {
    /// What cannot be read is as if nobody had chosen anything.
    pub(crate) fn read(folder: Option<&Path>) -> Self {
        let read = |folder: &Path| -> io::Result<Vec<u8>> {
            let mut content = Vec::new();
            let file = File::open(folder.join(NAME))?;
            file.take(LONGEST).read_to_end(&mut content)?;
            Ok(content)
        };
        let content = folder.and_then(|folder| read(folder).ok());
        Self::parse(&String::from_utf8_lossy(&content.unwrap_or_default()))
    }

    /// A newer app may have written what this one does not know.
    fn parse(content: &str) -> Self {
        let mut settings = Self::default();
        for line in content.lines() {
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match name.trim() {
                LANGUAGE => {
                    let offered = |locale: &UiLocale| UiLocale::selectable().contains(locale);
                    settings.language = UiLocale::from_tag(value).filter(offered);
                }
                NOTICES => {
                    let chosen = Notices::ALL.into_iter().find(|it| it.name() == value);
                    settings.notices = chosen.unwrap_or_default();
                }
                _ => {}
            }
        }
        settings
    }

    /// The old file stays until the new one is there. Only one app at a time may do this in a folder.
    pub(crate) fn write(self, folder: &Path) -> io::Result<()> {
        let mut content = String::new();
        if let Some(language) = self.language {
            content += &format!("{LANGUAGE} = {}\n", language.tag());
        }
        content += &format!("{NOTICES} = {}\n", self.notices.name());
        let new = folder.join(NEW);
        let mut file = File::create(&new)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, folder.join(NAME))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_chosen_is_there_at_the_next_start() {
        let name = format!("duydas-settings-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).expect("a folder");
        assert_eq!(Settings::read(Some(&folder)), Settings::default());
        for (language, notices) in [
            (Some(UiLocale::TrTr), Notices::Count),
            (None, Notices::Nothing),
            (Some(UiLocale::JaJp), Notices::Text),
        ] {
            let settings = Settings { language, notices };
            settings.write(&folder).expect("written");
            assert_eq!(Settings::read(Some(&folder)), settings);
        }
        assert_eq!(fs::read_dir(&folder).expect("there").count(), 1);
        fs::remove_dir_all(&folder).expect("removed");
        assert_eq!(Settings::read(Some(&folder)), Settings::default());
        assert!(Settings::default().write(&folder).is_err());
        assert_eq!(Settings::read(None), Settings::default());
    }

    #[test]
    fn what_nobody_understands_changes_nothing() {
        let parse = Settings::parse;
        let expected = Settings {
            language: Some(UiLocale::TrTr),
            notices: Notices::Nothing,
        };
        assert_eq!(
            parse("colour = red\nnotices=off\r\n\n=\nlanguage = tr-TR \nx"),
            expected
        );
        assert_eq!(parse("notices = loud\nlanguage = tlh"), Settings::default());
        assert_eq!(parse("\u{FFFD}\0"), Settings::default());
    }
}
