//! Saves files that others sent (ADR 0107).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use duydas_core::{piece_bytes, pieces};
use duydas_proto::v1::{self, ErrorCode};
use duydas_sys::downloads;
pub use duydas_sys::downloads::{folder, show};

use crate::Interrupt;
use crate::attached::shorten;
use crate::server::Error;
use crate::session::{Beside, Session};

#[cfg(test)]
mod tests;

/// The longest name of a saved file, in bytes, with room for a number, for the ending of one that is
/// not whole, and for what makes it harmless. No common file system takes more than 255.
const LONGEST_NAME: usize = 200;
/// How often a piece is asked for, with a wait in between that doubles.
const TRIES: u32 = 6;
const FIRST_WAIT: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });
/// The longest wait, whatever the server wants: somebody waits for the file.
const LONGEST_WAIT: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 60_000 });

/// Why a file was not saved. Nothing is left of it.
#[derive(Debug)]
#[non_exhaustive]
pub enum SaveError {
    /// The server does not give it, or not all of it.
    Asked(Error),
    /// It cannot be written.
    Disk(io::Error),
    /// The [`Interrupt`] ended it.
    Stopped,
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asked(error) => error.fmt(f),
            Self::Disk(error) => error.fmt(f),
            Self::Stopped => f.write_str("it was stopped"),
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Asked(error) => Some(error),
            Self::Disk(error) => Some(error),
            Self::Stopped => None,
        }
    }
}

impl From<io::Error> for SaveError {
    fn from(error: io::Error) -> Self {
        Self::Disk(error)
    }
}

/// Saves a file of a message in `folder`, such as [`downloads::folder`], and says where. No file
/// that is there is changed: if there is one with its name, it gets a number. `progress` hears how
/// many bytes are there.
///
/// The system is told that it came from someone else, and it has its name only once it is whole.
///
/// # Errors
///
/// See [`SaveError`]. It is given up once the same piece did not come six times.
pub fn download(
    session: &Arc<Mutex<Session>>,
    interrupt: &Interrupt,
    file: &v1::File,
    folder: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<PathBuf, SaveError> {
    let name = safe_name(&file.name);
    fs::create_dir_all(folder)?;
    let mut part = Part::new(folder, &name)?;
    let mut beside = Beside::new(session, interrupt);
    let mut there = 0;
    for number in 0..pieces(file.bytes) {
        let piece = piece(&mut beside, interrupt, file, number, TRIES)?;
        part.write(&piece)?;
        there += piece.len() as u64;
        progress(there);
    }
    if interrupt.is_stopped() {
        return Err(SaveError::Stopped);
    }
    Ok(part.finish(folder, &name)?)
}

/// Reads a file of a message without saving it. `goes_on` sees what is there after each piece, and
/// ends it with `false`, as if the [`Interrupt`] had done so.
///
/// # Errors
///
/// As [`download`], but never [`SaveError::Disk`]. Nobody asked for it, so it is given up once the
/// same piece did not come three times.
pub fn read(
    session: &Arc<Mutex<Session>>,
    interrupt: &Interrupt,
    file: &v1::File,
    goes_on: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<Vec<u8>, SaveError> {
    let mut beside = Beside::new(session, interrupt);
    let mut all = Vec::new();
    for number in 0..pieces(file.bytes) {
        all.extend(piece(&mut beside, interrupt, file, number, TRIES / 2)?);
        if !goes_on(&all) {
            return Err(SaveError::Stopped);
        }
    }
    if interrupt.is_stopped() {
        return Err(SaveError::Stopped);
    }
    Ok(all)
}

fn piece(
    beside: &mut Beside<'_>,
    interrupt: &Interrupt,
    file: &v1::File,
    number: u64,
    most: u32,
) -> Result<Vec<u8>, SaveError> {
    let mut wait = FIRST_WAIT;
    let mut tries = 1;
    loop {
        let asked = beside.ask(|server, token| server.piece(token, file.id, number));
        let (error, wanted) = match asked {
            Ok(piece) if Some(piece.len() as u64) == piece_bytes(file.bytes, number) => {
                return Ok(piece);
            }
            Ok(_) => return Err(SaveError::Asked(Error::NotDuydas(200))),
            Err(error) => {
                let wanted = match error {
                    Error::Connect(_) | Error::NoAnswer => None,
                    Error::Refused {
                        code: ErrorCode::INTERNAL | ErrorCode::RATE_LIMITED,
                        retry_after,
                    } => retry_after,
                    error => return Err(SaveError::Asked(error)),
                };
                (error, wanted)
            }
        };
        if interrupt.is_stopped() {
            return Err(SaveError::Stopped);
        }
        if tries == most {
            return Err(SaveError::Asked(error));
        }
        tries += 1;
        if !interrupt.pause(wait.max(wanted.unwrap_or_default()).min(LONGEST_WAIT)) {
            return Err(SaveError::Stopped);
        }
        wait *= 2;
    }
}

/// A file that is not whole yet. It is deleted if it never is.
struct Part {
    /// `None` once it has its name. The one from before may be another's from then on.
    path: Option<PathBuf>,
    /// Closed before the file gets its name, or is deleted.
    file: Option<File>,
}

impl Part {
    fn new(folder: &Path, name: &str) -> io::Result<Self> {
        let (path, file) = create(folder, |number| format!("{}.part", numbered(name, number)))?;
        Ok(Self {
            path: Some(path),
            file: Some(file),
        })
    }

    fn write(&mut self, piece: &[u8]) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.write_all(piece),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    fn finish(mut self, folder: &Path, name: &str) -> io::Result<PathBuf> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        let Some(part) = &self.path else {
            return Err(io::ErrorKind::NotFound.into());
        };
        // Some disks cannot keep that, such as those of cameras. The file is wanted all the same.
        let _ = downloads::mark(part);
        // An empty file has the name first, so that nothing that is there is written over.
        let (path, placeholder) = create(folder, |number| numbered(name, number))?;
        drop(placeholder);
        if let Err(error) = rename(part, &path) {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        self.path = None;
        Ok(path)
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

/// Windows' code for more than one thing that is in the way.
const ACCESS_DENIED: i32 = 5;

/// Renames a file, also if a virus scanner looks at one of the two at that moment, which on Windows
/// keeps others out.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const SHARING_VIOLATION: i32 = 32;
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && tries < 20
                    && matches!(
                        error.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION)
                    ) =>
            {
                tries += 1;
                thread::sleep(Duration::from_millis(100));
            }
            renamed => return renamed,
        }
    }
}

/// Makes a file with the first of these names that no other one has.
fn create(folder: &Path, name: impl Fn(u32) -> String) -> io::Result<(PathBuf, File)> {
    let mut denied = 0;
    for number in 0..10_000 {
        let path = folder.join(name(number));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            // Windows does not say of a folder that it is there, only that it may not be opened.
            Err(_) if fs::symlink_metadata(&path).is_ok() => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            // It says the same of a file that is just being deleted, and of a folder that may not be
            // written to.
            Err(error)
                if cfg!(windows) && denied < 20 && error.raw_os_error() == Some(ACCESS_DENIED) =>
            {
                denied += 1;
            }
            made => return made.map(|file| (path, file)),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// `a.txt`, `a (1).txt`, `a (2).txt` and so on.
fn numbered(name: &str, number: u32) -> String {
    if number == 0 {
        return name.to_owned();
    }
    // It does not begin with a dot.
    let at = name.rfind('.').unwrap_or(name.len());
    let (stem, ending) = name.split_at(at);
    format!("{stem} ({number}){ending}")
}

/// A name that is only a name on every system. Whoever sent the file chose it, or the server did.
fn safe_name(name: &str) -> String {
    let misleads = |c: char| {
        matches!(c, '\u{200b}'..='\u{200f}' | '\u{61c}' | '\u{feff}')
            || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}')
    };
    let shown = name.chars().filter(|c| !c.is_control() && !misleads(*c));
    let replaced: String = shown
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    // First, as what is cut off may be what kept the rest harmless.
    let replaced = shorten(&replaced, LONGEST_NAME);
    // Windows leaves out what is at the end, and others hide what begins with a dot.
    let is_edge = |c: char| c == '.' || c.is_whitespace();
    let trimmed = replaced.trim_end_matches(is_edge);
    let shown = trimmed.trim_start_matches(is_edge);
    let is_hidden = trimmed.trim_start().starts_with('.') && !shown.starts_with('_');
    let mut name = if is_hidden {
        format!("_{shown}")
    } else {
        shown.to_owned()
    };
    if name.is_empty() || name == "_" {
        "file".clone_into(&mut name);
    }
    if is_device(&name) {
        name.insert(0, '_');
    }
    // Windows does something with these as soon as it shows the folder that they are in.
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    let ending = ending.unwrap_or_default().to_ascii_lowercase();
    let acts = matches!(
        &*ending,
        "lnk" | "local" | "scf" | "url" | "library-ms" | "search-ms" | "searchconnector-ms"
    );
    if acts || ending.starts_with('{') || name.eq_ignore_ascii_case("desktop.ini") {
        name.push_str(".download");
    }
    name
}

/// Whether Windows has a device of that name, whatever its ending.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    if matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    let mut number = port.unwrap_or_default().chars();
    matches!(number.next(), Some('0'..='9' | '¹' | '²' | '³')) && number.next().is_none()
}
