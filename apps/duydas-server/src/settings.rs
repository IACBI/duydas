//! What the operator sets (ADR 0072): `DUYDAS_...` in the environment, or in a file of
//! `NAME=value` lines. The environment comes first.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use duydas_net::tls::ClientConfig;
use duydas_postgres::{Config, Host, Password};
use duydas_sys::crypto::wipe;

use crate::file::Room;
use crate::serve::Rules;

const PREFIX: &str = "DUYDAS_";

const LISTEN: &str = "DUYDAS_LISTEN";
const TLS_CERTIFICATE: &str = "DUYDAS_TLS_CERTIFICATE";
const TLS_KEY: &str = "DUYDAS_TLS_KEY";
const BEHIND_PROXY: &str = "DUYDAS_BEHIND_PROXY";
const SIGN_UP: &str = "DUYDAS_SIGN_UP";
const LARGEST_FILE: &str = "DUYDAS_LARGEST_FILE_MB";
const ALL_FILES: &str = "DUYDAS_ALL_FILES_MB";
const DATABASE_HOST: &str = "DUYDAS_DATABASE_HOST";
const DATABASE_PORT: &str = "DUYDAS_DATABASE_PORT";
const DATABASE_NAME: &str = "DUYDAS_DATABASE_NAME";
const DATABASE_USER: &str = "DUYDAS_DATABASE_USER";
const DATABASE_PASSWORD: &str = "DUYDAS_DATABASE_PASSWORD";
const DATABASE_PASSWORD_FILE: &str = "DUYDAS_DATABASE_PASSWORD_FILE";
const DATABASE_TLS: &str = "DUYDAS_DATABASE_TLS";
const DATABASE_AUTHORITY: &str = "DUYDAS_DATABASE_AUTHORITY";
const DATABASE_CONNECTIONS: &str = "DUYDAS_DATABASE_CONNECTIONS";

const NAMES: [&str; 16] = [
    LISTEN,
    TLS_CERTIFICATE,
    TLS_KEY,
    BEHIND_PROXY,
    SIGN_UP,
    LARGEST_FILE,
    ALL_FILES,
    DATABASE_HOST,
    DATABASE_PORT,
    DATABASE_NAME,
    DATABASE_USER,
    DATABASE_PASSWORD,
    DATABASE_PASSWORD_FILE,
    DATABASE_TLS,
    DATABASE_AUTHORITY,
    DATABASE_CONNECTIONS,
];

/// The gateway and the requests use so many of the pool's connections at once.
const FEWEST_CONNECTIONS: usize = 18;
const MOST_CONNECTIONS: usize = 1000;

/// In MB of 1,048,576 bytes, here and in the settings.
const MB: u64 = 1 << 20;
const LARGEST_MOST: u64 = 10_000;
const ALL_MOST: u64 = 100_000_000;

/// What is wrong with the settings, for the operator. It never says what a password is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SettingsError(String);

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingsError {}

fn wrong<T>(what: impl Into<String>) -> Result<T, SettingsError> {
    Err(SettingsError(what.into()))
}

/// The files that the server's certificate and its key are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdentityFiles {
    pub(crate) chain: PathBuf,
    pub(crate) key: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Settings {
    pub(crate) listen: Vec<SocketAddr>,
    pub(crate) tls: Option<IdentityFiles>,
    pub(crate) rules: Rules,
    pub(crate) database: Config,
    /// How many connections the pool has.
    pub(crate) connections: usize,
    /// Names in the environment that begin like a setting and are none. A container's
    /// surroundings may put some there, so they are no error.
    pub(crate) unknown: Vec<String>,
}

impl Settings {
    /// # Errors
    ///
    /// If a file cannot be read, or something is missing, unknown or contradicts something else.
    pub(crate) fn read(
        file: Option<&Path>,
        environment: impl Iterator<Item = (OsString, OsString)>,
    ) -> Result<Self, SettingsError> {
        let mut values = match file {
            None => Values::default(),
            Some(path) => {
                let mut bytes = read(path)?;
                let read = match std::str::from_utf8(&bytes) {
                    Ok(text) => lines(text),
                    Err(_) => wrong("it is not UTF-8"),
                };
                // The database's password may be in it.
                wipe(&mut bytes);
                read.map_err(|SettingsError(why)| {
                    SettingsError(format!("{}, {why}", path.display()))
                })?
            }
        };
        let (mut over, mut unknown) = (Values::default(), Vec::new());
        for (name, value) in environment {
            let Some(name) = name.to_str().filter(|name| name.starts_with(PREFIX)) else {
                continue;
            };
            let Some(known) = NAMES.into_iter().find(|known| *known == name) else {
                unknown.push(name.to_owned());
                continue;
            };
            let Ok(value) = value.into_string() else {
                return wrong(format!("{known} is not UTF-8"));
            };
            // An empty one is how a container's settings leave something out.
            if !value.is_empty() {
                over.insert(known, value);
            }
        }
        // The password has two names, and one takes the place of the other as well.
        let passwords = [DATABASE_PASSWORD, DATABASE_PASSWORD_FILE];
        if passwords.iter().any(|name| over.0.contains_key(name)) {
            for name in passwords {
                drop(values.take(name).map(Password::new));
            }
        }
        while let Some((name, value)) = over.0.pop_first() {
            values.insert(name, value);
        }
        let mut settings = Self::new(&mut values)?;
        settings.unknown = unknown;
        Ok(settings)
    }

    fn new(values: &mut Values) -> Result<Self, SettingsError> {
        let listen = values.take(LISTEN).map_or_else(
            || Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 8080))]),
            |list| list.split(',').map(address).collect(),
        )?;
        let tls = match (values.take(TLS_CERTIFICATE), values.take(TLS_KEY)) {
            (None, None) => None,
            (Some(chain), Some(key)) => Some(IdentityFiles {
                chain: chain.into(),
                key: key.into(),
            }),
            (Some(_), None) => return wrong(format!("{TLS_CERTIFICATE} needs {TLS_KEY}")),
            (None, Some(_)) => return wrong(format!("{TLS_KEY} needs {TLS_CERTIFICATE}")),
        };
        let mut room = Room::default();
        if let Some(largest) = values.number(LARGEST_FILE, 0, LARGEST_MOST)? {
            room.longest = largest * MB;
        }
        if let Some(all) = values.number(ALL_FILES, 0, ALL_MOST)? {
            room.all = all * MB;
        }
        let rules = Rules {
            room,
            sign_up: values.yes_or_no(SIGN_UP)?.unwrap_or(false),
            behind_proxy: values.yes_or_no(BEHIND_PROXY)?.unwrap_or(false),
        };
        let open = listen
            .iter()
            .find(|address| !address.ip().to_canonical().is_loopback());
        if let Some(address) = open
            && tls.is_none()
            && !rules.behind_proxy
        {
            return wrong(format!(
                "{address} can be reached from elsewhere, so it needs {TLS_CERTIFICATE} and \
                 {TLS_KEY}, or {BEHIND_PROXY}=yes if only a proxy that has TLS can reach it"
            ));
        }
        let connections = values
            .number(DATABASE_CONNECTIONS, FEWEST_CONNECTIONS, MOST_CONNECTIONS)?
            .unwrap_or(20);
        Ok(Self {
            listen,
            tls,
            rules,
            database: database(values)?,
            connections,
            unknown: Vec::new(),
        })
    }
}

fn address(text: &str) -> Result<SocketAddr, SettingsError> {
    let text = text.trim();
    text.parse().or_else(|_| {
        wrong(format!(
            "{LISTEN} has \"{text}\", which is not an address with a port, such as 127.0.0.1:8080 \
             or [::1]:8080"
        ))
    })
}

fn database(values: &mut Values) -> Result<Config, SettingsError> {
    let host = values
        .take(DATABASE_HOST)
        .unwrap_or_else(|| "localhost".to_owned());
    let port = values.number(DATABASE_PORT, 1, u16::MAX)?.unwrap_or(5432);
    let name = values
        .take(DATABASE_NAME)
        .unwrap_or_else(|| "duydas".to_owned());
    let user = values
        .take(DATABASE_USER)
        .unwrap_or_else(|| "duydas".to_owned());
    let password = match (
        values.take(DATABASE_PASSWORD),
        values.take(DATABASE_PASSWORD_FILE),
    ) {
        (Some(password), None) => Some(Password::new(password)),
        (None, Some(path)) => Some(password_in(Path::new(&path))?),
        (None, None) => None,
        (Some(password), Some(_)) => {
            drop(Password::new(password));
            return wrong(format!(
                "{DATABASE_PASSWORD} and {DATABASE_PASSWORD_FILE} are both there"
            ));
        }
    };
    let authority = values.take(DATABASE_AUTHORITY);
    let tls = values.yes_or_no(DATABASE_TLS)?;
    if tls == Some(false) && authority.is_some() {
        return wrong(format!("{DATABASE_AUTHORITY} is for {DATABASE_TLS}=yes"));
    }
    let socket = host.starts_with('/');
    if socket && (tls == Some(true) || authority.is_some()) {
        return wrong(format!("{DATABASE_HOST} is a socket, which has no TLS"));
    }
    if !socket && password.is_none() {
        return wrong(format!(
            "{DATABASE_PASSWORD_FILE} or {DATABASE_PASSWORD} is missing"
        ));
    }
    let bare: Result<std::net::IpAddr, _> = host.parse();
    let here = socket || host == "localhost" || bare.is_ok_and(|address| address.is_loopback());
    let tls = tls.unwrap_or(authority.is_some() || !here);
    let mut config = Config::new(place(host, port)?, &user, &name);
    config.application = "duydas-server".to_owned();
    config.password = password;
    if tls {
        config.tls = Some(Arc::new(trust(authority.as_deref().map(Path::new))?));
    }
    Ok(config)
}

#[cfg(unix)]
fn place(host: String, port: u16) -> Result<Host, SettingsError> {
    Ok(if host.starts_with('/') {
        Host::Unix(Path::new(&host).join(format!(".s.PGSQL.{port}")))
    } else {
        Host::Tcp(host, port)
    })
}

#[cfg(not(unix))]
fn place(host: String, port: u16) -> Result<Host, SettingsError> {
    if host.starts_with('/') {
        return wrong(format!("{DATABASE_HOST} cannot be a socket on this system"));
    }
    Ok(Host::Tcp(host, port))
}

/// Whom to trust with the database's certificate: this authority, or those of the system.
fn trust(authority: Option<&Path>) -> Result<ClientConfig, SettingsError> {
    let trusted = match authority {
        Some(path) => ClientConfig::new(&read(path)?)
            .map_err(|error| SettingsError(format!("{}: {error}", path.display())))?,
        None => ClientConfig::system()
            .map_err(|error| SettingsError(format!("the system's authorities: {error}")))?,
    };
    trusted
        .for_postgresql()
        .map_err(|error| SettingsError(format!("TLS for the database: {error}")))
}

fn read(path: &Path) -> Result<Vec<u8>, SettingsError> {
    fs::read(path).map_err(|error| SettingsError(format!("{}: {error}", path.display())))
}

/// The first line of the file, which has to be the only one.
fn password_in(path: &Path) -> Result<Password, SettingsError> {
    let mut bytes = read(path)?;
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let one = !line.is_empty() && !line.contains(&b'\n');
    let password = one
        .then(|| std::str::from_utf8(line).ok())
        .flatten()
        .map(|line| Password::new(line.to_owned()));
    wipe(&mut bytes);
    password.ok_or_else(|| {
        SettingsError(format!(
            "{} does not have one line with a password",
            path.display()
        ))
    })
}

/// Those that are left, by their name.
#[derive(Default)]
struct Values(BTreeMap<&'static str, String>);

impl Drop for Values {
    fn drop(&mut self) {
        // This one wipes it.
        drop(self.take(DATABASE_PASSWORD).map(Password::new));
    }
}

impl Values {
    /// Says whether there was one with this name, which the new one takes the place of.
    fn insert(&mut self, name: &'static str, value: String) -> bool {
        self.0.insert(name, value).map(Password::new).is_some()
    }

    fn take(&mut self, name: &str) -> Option<String> {
        self.0.remove(name)
    }

    fn yes_or_no(&mut self, name: &str) -> Result<Option<bool>, SettingsError> {
        match self.take(name).as_deref() {
            None => Ok(None),
            Some("yes") => Ok(Some(true)),
            Some("no") => Ok(Some(false)),
            Some(_) => wrong(format!("{name} is neither yes nor no")),
        }
    }

    fn number<T>(&mut self, name: &str, least: T, most: T) -> Result<Option<T>, SettingsError>
    where
        T: Copy + PartialOrd + fmt::Display + std::str::FromStr,
    {
        let Some(text) = self.take(name) else {
            return Ok(None);
        };
        match text.parse() {
            Ok(number) if (least..=most).contains(&number) => Ok(Some(number)),
            _ => wrong(format!("{name} is not a number from {least} to {most}")),
        }
    }
}

/// The settings in a file. Errors begin with the line's number, and do not show the line, as it
/// may have a password.
fn lines(text: &str) -> Result<Values, SettingsError> {
    let mut values = Values::default();
    for (n, line) in (1..).zip(text.lines()) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return wrong(format!("line {n}: there is no NAME=value"));
        };
        let (name, value) = (name.trim(), value.trim());
        let Some(known) = NAMES.into_iter().find(|known| *known == name) else {
            return wrong(format!("line {n}: there is no such setting"));
        };
        // Some programs that read such files take quotes away, and others do not.
        if value.starts_with(['"', '\'']) {
            return wrong(format!("line {n}: values are written without quotes"));
        }
        if value.is_empty() {
            continue;
        }
        if values.insert(known, value.to_owned()) {
            return wrong(format!("line {n}: {known} is there twice"));
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests;
