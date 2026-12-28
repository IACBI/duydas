//! What the user chose for the app on this device. It is a small file of lines, which has nothing
//! private and is there before anybody signs in.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use duydas_client::calls::held::Key;
use duydas_client::voice::Config;
use duydas_i18n::UiLocale;

/// Its name in the app's folder.
const NAME: &str = "settings.txt";
/// While it is being written.
const NEW: &str = "settings.new";
/// No file of ours is longer.
const LONGEST: u64 = 4096;

const LANGUAGE: &str = "language";
const NOTICES: &str = "notices";
const MICROPHONE: &str = "microphone";
const SPEAKERS: &str = "speakers";
const TALK: &str = "talk";

/// The systems have shorter names for their devices.
const LONGEST_DEVICE: usize = 1024;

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

/// When the others in a call hear the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Talk {
    #[default]
    Always,
    /// While they hold this key. `None` if the system asks them for it, or if this app does not know
    /// the one that they chose.
    Held(Option<Key>),
}

impl Talk {
    const ALWAYS: &str = "always";
    /// For a key that has no name here.
    const KEY: &str = "key";

    fn name(self) -> String {
        match self {
            Self::Always => Self::ALWAYS.to_owned(),
            Self::Held(None) => Self::KEY.to_owned(),
            Self::Held(Some(key)) => key.to_string(),
        }
    }

    /// Whoever chose a key is not to be heard without one, whatever this app knows of it.
    fn from_name(name: &str) -> Self {
        match name {
            "" | Self::ALWAYS => Self::Always,
            key => Self::Held(key.parse().ok()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Settings {
    /// `None` for that of the system.
    pub(crate) language: Option<UiLocale>,
    pub(crate) notices: Notices,
    /// Those for calls.
    pub(crate) devices: Config,
    pub(crate) talk: Talk,
}

/// One that does not fit into a line is as if nobody had chosen it at the next start.
fn is_kept(device: &str) -> bool {
    let is_line = !device.contains(char::is_control) && device.trim() == device;
    is_line && (1..=LONGEST_DEVICE).contains(&device.len())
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
        let device = |id: &str| is_kept(id).then(|| id.to_owned());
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
                MICROPHONE => settings.devices.microphone = device(value),
                SPEAKERS => settings.devices.speakers = device(value),
                TALK => settings.talk = Talk::from_name(value),
                _ => {}
            }
        }
        settings
    }

    /// The old file stays until the new one is there. Only one app at a time may do this in a folder.
    pub(crate) fn write(&self, folder: &Path) -> io::Result<()> {
        let mut content = String::new();
        if let Some(language) = self.language {
            content += &format!("{LANGUAGE} = {}\n", language.tag());
        }
        content += &format!("{NOTICES} = {}\n", self.notices.name());
        for (name, device) in [
            (MICROPHONE, &self.devices.microphone),
            (SPEAKERS, &self.devices.speakers),
        ] {
            if let Some(id) = device.as_deref().filter(|id| is_kept(id)) {
                content += &format!("{name} = {id}\n");
            }
        }
        content += &format!("{TALK} = {}\n", self.talk.name());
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
        for (language, notices, talk) in [
            (Some(UiLocale::TrTr), Notices::Count, Talk::Held(None)),
            (None, Notices::Nothing, Talk::Always),
            (
                Some(UiLocale::JaJp),
                Notices::Text,
                Talk::Held(Some(Key::RightControl)),
            ),
        ] {
            let settings = Settings {
                language,
                notices,
                devices: Config {
                    microphone: language.map(|_| "{0.0.1}.{a=b} ğ #1".to_owned()),
                    speakers: Some("x".repeat(LONGEST_DEVICE)),
                },
                talk,
            };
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
            ..Settings::default()
        };
        assert_eq!(
            parse("colour = red\nnotices=off\r\n\n=\nlanguage = tr-TR \nx"),
            expected
        );
        assert_eq!(parse("notices = loud\nlanguage = tlh"), Settings::default());
        assert_eq!(parse("\u{FFFD}\0"), Settings::default());
        assert_eq!(parse("microphone =\nspeakers = "), Settings::default());
    }

    /// A newer app may have keys that this one does not know.
    #[test]
    fn whoever_chose_a_key_is_not_heard_without_one() {
        for (content, talk) in [
            ("talk = f8", Talk::Held(Some(Key::F(8)))),
            ("talk = f99", Talk::Held(None)),
            ("talk = mouse-4", Talk::Held(None)),
            ("talk = always", Talk::Always),
            ("talk =", Talk::Always),
            ("", Talk::Always),
        ] {
            assert_eq!(Settings::parse(content).talk, talk, "{content}");
        }
    }

    /// Whatever a driver calls its device, it cannot write other settings.
    #[test]
    fn a_device_that_does_not_fit_into_a_line_is_not_kept() {
        let folder = std::env::temp_dir().join(format!("duydas-device-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        for id in [
            "a\nnotices = off",
            " a",
            "",
            &"x".repeat(LONGEST_DEVICE + 1),
        ] {
            let mut settings = Settings::default();
            settings.devices.microphone = Some(id.to_owned());
            settings.write(&folder).expect("written");
            assert_eq!(Settings::read(Some(&folder)), Settings::default(), "{id:?}");
        }
        fs::remove_dir_all(&folder).expect("removed");
    }
}
