//! What the user chose for the app on this device. It is a small file of lines, which is there before
//! anybody signs in. Nothing in it is private but the volumes, which are only there for a session that
//! is kept too, and go when the user signs out.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use duydas_client::calls::held::Key;
use duydas_client::voice::Config;
use duydas_i18n::UiLocale;
use duydas_toolkit::{ColorScheme, Theme};
use duydas_ui::Palette;

use crate::app::logo::{Look, Movement, Shape, Tint};

/// Its name in the app's folder.
const NAME: &str = "settings.txt";
/// While it is being written.
const NEW: &str = "settings.new";
/// No file of ours is longer.
const LONGEST: u64 = 16 * 1024;

const LANGUAGE: &str = "language";
const NOTICES: &str = "notices";
const MICROPHONE: &str = "microphone";
const SPEAKERS: &str = "speakers";
const TALK: &str = "talk";
const LOGO: &str = "logo";
const THEME: &str = "theme";
const BRIGHTNESS: &str = "brightness";
const MOTION: &str = "motion";
/// The server and the user that the volumes are for, and then one for each person.
const VOLUMES_FOR: &str = "volumes-for";
const VOLUME: &str = "volume";

/// The systems have shorter names for their devices.
const LONGEST_DEVICE: usize = 1024;

/// More than that and the first ones are forgotten.
const MOST_VOLUMES: usize = 200;
const LONGEST_OWNER: usize = 2048;

/// How loud a user hears others on their server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Volumes {
    /// The server, a space, and the user's name.
    owner: String,
    /// Their numbers there and the volumes in percent. Whoever is not here is heard as they come.
    all: Vec<(u64, u16)>,
}

impl Volumes {
    pub(crate) const AS_IT_COMES: u16 = 100;
    /// What there is to choose from, in percent.
    pub(crate) const STEPS: [u16; 7] = [0, 25, 50, 75, Self::AS_IT_COMES, 150, 200];

    /// Those of this user, if these are theirs, and otherwise none yet.
    pub(crate) fn for_user(&self, server: &str, name: &str) -> Self {
        let owner = format!("{server} {name}");
        if self.owner == owner {
            self.clone()
        } else {
            Self {
                owner,
                all: Vec::new(),
            }
        }
    }

    pub(crate) fn of(&self, user_id: u64) -> u16 {
        let its = self.all.iter().find(|(id, _)| *id == user_id);
        its.map_or(Self::AS_IT_COMES, |(_, percent)| *percent)
    }

    pub(crate) fn set(&mut self, user_id: u64, percent: u16) {
        self.all.retain(|(id, _)| *id != user_id);
        if percent != Self::AS_IT_COMES && Self::STEPS.contains(&percent) {
            if self.all.len() == MOST_VOLUMES {
                self.all.remove(0);
            }
            self.all.push((user_id, percent));
        }
    }
}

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

/// Whether the app is dark or light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Brightness {
    /// As the user set it in the system.
    #[default]
    System,
    Light,
    Dark,
}

impl Brightness {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    const fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

const fn palette_name(palette: Palette) -> &'static str {
    match palette {
        Palette::Amber => "amber",
        Palette::Sea => "sea",
        Palette::Forest => "forest",
        Palette::Lavender => "lavender",
        Palette::Contrast => "contrast",
    }
}

/// How the app looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Appearance {
    pub(crate) palette: Palette,
    pub(crate) brightness: Brightness,
    /// Things move by themselves, where the system lets them.
    pub(crate) moves: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            palette: Palette::default(),
            brightness: Brightness::default(),
            moves: true,
        }
    }
}

impl Appearance {
    /// The colors, with what the user set in the system. The app is dark unless they want it light.
    pub(crate) fn theme(self, system: Option<ColorScheme>) -> Theme {
        let is_dark = match self.brightness {
            Brightness::System => system != Some(ColorScheme::Light),
            Brightness::Light => false,
            Brightness::Dark => true,
        };
        self.palette.theme(is_dark)
    }
}

const fn motion_name(moves: bool) -> &'static str {
    if moves { "system" } else { "off" }
}

const fn shape_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Fold => "fold",
        Shape::Line => "line",
    }
}

const fn tint_name(tint: Tint) -> &'static str {
    match tint {
        Tint::Turquoise => "turquoise",
        Tint::Amber => "amber",
        Tint::Pomegranate => "pomegranate",
        Tint::Olive => "olive",
    }
}

const fn movement_name(movement: Option<Movement>) -> &'static str {
    match movement {
        None => "changing",
        Some(Movement::Wave) => "wave",
        Some(Movement::Curl) => "curl",
        Some(Movement::Drops) => "drops",
    }
}

/// Its three words, in any order, each of which is as if nobody had chosen it if it is not known.
fn look(value: &str) -> Look {
    let is_there = |name: &str| value.split_whitespace().any(|it| it == name);
    let shape = Shape::ALL.into_iter().find(|it| is_there(shape_name(*it)));
    let tint = Tint::ALL.into_iter().find(|it| is_there(tint_name(*it)));
    let movements = Movement::ALL.map(Some).into_iter();
    let movement = movements
        .flatten()
        .find(|it| is_there(movement_name(Some(*it))));
    Look {
        shape: shape.unwrap_or_default(),
        tint: tint.unwrap_or_default(),
        movement,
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
    /// The logo in the app.
    pub(crate) logo: Look,
    pub(crate) appearance: Appearance,
    pub(crate) volumes: Volumes,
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
                LOGO => settings.logo = look(value),
                THEME => {
                    let chosen = Palette::ALL
                        .into_iter()
                        .find(|it| palette_name(*it) == value);
                    settings.appearance.palette = chosen.unwrap_or_default();
                }
                BRIGHTNESS => {
                    let chosen = Brightness::ALL.into_iter().find(|it| it.name() == value);
                    settings.appearance.brightness = chosen.unwrap_or_default();
                }
                MOTION => settings.appearance.moves = value != motion_name(false),
                VOLUMES_FOR => {
                    settings.volumes = Volumes {
                        owner: value.to_owned(),
                        all: Vec::new(),
                    }
                }
                VOLUME => {
                    if let Some((user_id, percent)) = value.split_once(' ')
                        && let (Ok(user_id), Ok(percent)) = (user_id.parse(), percent.parse())
                    {
                        settings.volumes.set(user_id, percent);
                    }
                }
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
        let Look {
            shape,
            tint,
            movement,
        } = self.logo;
        let (shape, tint) = (shape_name(shape), tint_name(tint));
        content += &format!("{LOGO} = {shape} {tint} {}\n", movement_name(movement));
        let Appearance {
            palette,
            brightness,
            moves,
        } = self.appearance;
        for (name, value) in [
            (THEME, palette_name(palette)),
            (BRIGHTNESS, brightness.name()),
            (MOTION, motion_name(moves)),
        ] {
            content += &format!("{name} = {value}\n");
        }
        // Last, as there may be many.
        let Volumes { owner, all } = &self.volumes;
        if !all.is_empty() && !owner.contains(char::is_control) && owner.len() <= LONGEST_OWNER {
            content += &format!("{VOLUMES_FOR} = {owner}\n");
            for (user_id, percent) in all {
                content += &format!("{VOLUME} = {user_id} {percent}\n");
            }
        }
        let new = folder.join(NEW);
        let mut file = only_mine(&new)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, folder.join(NAME))
    }
}

/// A new file that no other user of the machine can read. On Windows the folder of the user's own sees
/// to that.
fn only_mine(path: &Path) -> io::Result<File> {
    // One that is there would keep who can read it.
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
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
        let look = |shape, tint, movement| Look {
            shape,
            tint,
            movement,
        };
        let appearance = |palette, brightness, moves| Appearance {
            palette,
            brightness,
            moves,
        };
        for (language, notices, talk, logo, appearance) in [
            (
                Some(UiLocale::TrTr),
                Notices::Count,
                Talk::Held(None),
                look(Shape::Line, Tint::Amber, Some(Movement::Curl)),
                appearance(Palette::Sea, Brightness::Dark, false),
            ),
            (
                None,
                Notices::Nothing,
                Talk::Always,
                look(Shape::Fold, Tint::Olive, Some(Movement::Drops)),
                appearance(Palette::Contrast, Brightness::Light, true),
            ),
            (
                Some(UiLocale::JaJp),
                Notices::Text,
                Talk::Held(Some(Key::RightControl)),
                look(Shape::Line, Tint::Pomegranate, None),
                appearance(Palette::Lavender, Brightness::System, false),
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
                logo,
                appearance,
                volumes: Volumes {
                    owner: "https://duydas.example:8443 ada lovelace".to_owned(),
                    all: vec![(u64::MAX, 0), (7, 200)],
                },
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
        assert_eq!(parse("logo = cube wave"), {
            let mut settings = Settings::default();
            settings.logo.movement = Some(Movement::Wave);
            settings
        });
        assert_eq!(parse("microphone =\nspeakers = "), Settings::default());
        let unknown = "theme = plaid\nbrightness = dim\nmotion = wild";
        assert_eq!(parse(unknown), Settings::default());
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

    /// It says whom the user talks with.
    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let folder = std::env::temp_dir().join(format!("duydas-mine-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        for name in [NAME, NEW] {
            // From an app before this, or one that ended while it wrote.
            fs::write(folder.join(name), "").expect("written");
            let all = fs::Permissions::from_mode(0o644);
            fs::set_permissions(folder.join(name), all).expect("set");
        }
        Settings::default().write(&folder).expect("written");
        let mode = fs::metadata(folder.join(NAME)).expect("there");
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(&folder).expect("removed");
    }

    #[test]
    fn volumes_are_for_one_user_and_in_bounds() {
        let content = "volumes-for = https://a ada\nvolume = 7 50\nvolume = 8 0\nvolume = 7 25\n\
            volume = 9 201\nvolume = 9 33\nvolume = 10 100\nvolume = 11 -5\nvolume = x 5\nvolume = 12\n";
        let volumes = Settings::parse(content).volumes;
        assert_eq!(volumes.for_user("https://a", "ada"), volumes);
        for (server, name) in [("https://b", "ada"), ("https://a", "bora")] {
            assert!(volumes.for_user(server, name).all.is_empty());
        }
        assert_eq!(volumes.all, [(8, 0), (7, 25)]);
        assert_eq!([7, 8, 9].map(|id| volumes.of(id)), [25, 0, 100]);
        // Those of another one that is named later are their own.
        let other = Settings::parse(&format!("{content}volumes-for = https://b ada")).volumes;
        let nobody = Volumes::default();
        assert_eq!(other, nobody.for_user("https://b", "ada"));

        // The first ones go, and all that are kept fit into the file.
        let mut volumes = nobody.for_user(&"s".repeat(LONGEST_OWNER - 2), "a");
        for id in 0..=MOST_VOLUMES as u64 {
            volumes.set(u64::MAX - id, 150);
        }
        assert_eq!(volumes.all.len(), MOST_VOLUMES);
        assert_eq!((volumes.of(u64::MAX), volumes.of(u64::MAX - 1)), (100, 150));
        let device = Some("x".repeat(LONGEST_DEVICE));
        let settings = Settings {
            devices: Config {
                microphone: device.clone(),
                speakers: device,
            },
            volumes,
            ..Settings::default()
        };
        let folder = std::env::temp_dir().join(format!("duydas-volumes-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        settings.write(&folder).expect("written");
        assert_eq!(Settings::read(Some(&folder)), settings);
        // None are kept without anyone in them, so nothing says where the user was.
        let none = Settings {
            volumes: nobody.for_user("https://a", "ada"),
            ..Settings::default()
        };
        none.write(&folder).expect("written");
        assert_eq!(Settings::read(Some(&folder)), Settings::default());
        fs::remove_dir_all(&folder).expect("removed");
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
