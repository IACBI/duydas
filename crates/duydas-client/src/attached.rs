//! Files that go with a message: they are uploaded before it is sent (ADR 0107).

use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use duydas_core::{PIECE_BYTES, check_file_name, piece_bytes, pieces};
use duydas_proto::v1::ErrorCode;
use duydas_sys::crypto::{self, fill_random};

use crate::Interrupt;
use crate::outbox::{NextUpload, Outbox, SendId};
use crate::server::Error;
use crate::session::{Beside, Session};
use crate::wire::Bell;

#[cfg(test)]
mod tests;

/// Tells an upload from all others. The server goes on with it if it comes once more.
pub type UploadId = [u8; 16];

/// A file on this device that goes with a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Attached {
    /// Which upload it is.
    pub upload_id: UploadId,
    /// Where it is.
    pub path: PathBuf,
    /// What the others see as its name.
    pub name: String,
    /// How long it is.
    pub bytes: u64,
    /// When it was changed last, in nanoseconds since 1970, or 0 if the system does not say. If that
    /// or the length is another later, it is not the file that the user chose.
    pub changed_ns: u64,
    /// Its number on the server once all of it is there, or 0.
    pub file_id: u64,
}

impl fmt::Debug for Attached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attached")
            .field("bytes", &self.bytes)
            .field("file_id", &self.file_id)
            .finish_non_exhaustive()
    }
}

/// Why something cannot go with a message.
#[derive(Debug)]
#[non_exhaustive]
pub enum AttachError {
    /// It is a folder or a device.
    NotAFile,
    /// Its path is no text, so that it could not be found again after a start.
    Path,
    /// The system does not give it.
    Unreadable(io::Error),
    /// The system has no random bytes.
    Random(crypto::Error),
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile => f.write_str("this is no file"),
            Self::Path => f.write_str("the file's path is no text"),
            Self::Unreadable(error) => error.fmt(f),
            Self::Random(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AttachError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotAFile | Self::Path => None,
            Self::Unreadable(error) => Some(error),
            Self::Random(error) => Some(error),
        }
    }
}

impl Attached {
    /// The file at `path` as it is now.
    ///
    /// # Errors
    ///
    /// See [`AttachError`].
    pub fn new(path: &Path) -> Result<Self, AttachError> {
        let path = std::path::absolute(path).map_err(AttachError::Unreadable)?;
        if path.to_str().is_none() {
            return Err(AttachError::Path);
        }
        let there = fs::metadata(&path).map_err(AttachError::Unreadable)?;
        if !there.is_file() {
            return Err(AttachError::NotAFile);
        }
        // So that the user hears at once if they may not read it.
        File::open(&path).map_err(AttachError::Unreadable)?;
        let name = path.file_name().and_then(|name| name.to_str());
        Ok(Self {
            upload_id: new_id().map_err(AttachError::Random)?,
            name: sent_name(name.unwrap_or_default()),
            bytes: there.len(),
            changed_ns: changed_ns(&there),
            file_id: 0,
            path,
        })
    }

    /// Takes the file as it is now, if it is there. What the server has of it before counts only if
    /// it was not changed.
    pub(crate) fn look_again(&mut self) {
        self.file_id = 0;
        let Ok(there) = fs::metadata(&self.path) else {
            return;
        };
        if there.is_file()
            && !self.is(&there)
            && let Ok(upload_id) = new_id()
        {
            self.upload_id = upload_id;
            self.bytes = there.len();
            self.changed_ns = changed_ns(&there);
        }
    }

    fn is(&self, there: &Metadata) -> bool {
        there.is_file() && there.len() == self.bytes && changed_ns(there) == self.changed_ns
    }

    /// Opens it if it is still the one that the user chose.
    fn open(&self) -> Option<File> {
        // Something else than a file could keep whoever opens it waiting.
        let there = fs::metadata(&self.path).ok()?;
        self.is(&there).then(|| File::open(&self.path).ok())?
    }

    /// Reads the piece with this number, unless the file is another by now.
    fn read(&self, file: &mut File, number: u64, piece: &mut Vec<u8>) -> Option<()> {
        let length = piece_bytes(self.bytes, number)?;
        piece.resize(usize::try_from(length).ok()?, 0);
        file.seek(SeekFrom::Start(number * PIECE_BYTES)).ok()?;
        file.read_exact(piece).ok()?;
        self.is(&file.metadata().ok()?).then_some(())
    }
}

fn new_id() -> Result<UploadId, crypto::Error> {
    let mut id = UploadId::default();
    fill_random(&mut id)?;
    Ok(id)
}

fn changed_ns(there: &Metadata) -> u64 {
    let changed = there.modified().ok();
    let since = changed.and_then(|changed| changed.duration_since(UNIX_EPOCH).ok());
    since.map_or(0, |since| u64::try_from(since.as_nanos()).unwrap_or(0))
}

/// The nearest name that the server takes. Some systems allow almost anything.
fn sent_name(name: &str) -> String {
    let is_taken = |c: &char| {
        let mut with = String::from("a");
        with.push(*c);
        with.push('a');
        check_file_name(&with).is_ok()
    };
    let cleaned: String = name.chars().filter(is_taken).collect();
    let short = shorten(cleaned.trim(), 255);
    if check_file_name(&short).is_ok() {
        short
    } else {
        "file".to_owned()
    }
}

/// The name in at most so many bytes, with its ending.
pub(crate) fn shorten(name: &str, most: usize) -> String {
    if name.len() <= most {
        return name.to_owned();
    }
    let ending = name.rfind('.').map_or("", |dot| &name[dot..]);
    let ending = if ending.len() <= 32 { ending } else { "" };
    let stem = &name[..name.len() - ending.len()];
    let stem = &stem[..stem.floor_char_boundary(most - ending.len())];
    format!("{}{ending}", stem.trim_end())
}

/// Why a file is not on the server.
enum Fault {
    /// The one on this device is not there any more, or is another.
    Changed,
    /// The server has ended the upload.
    Gone,
    /// The user does not want to send it any more.
    NotWanted,
    Asked(Error),
}

/// Uploads the files of the messages in the outbox, until `interrupt` stops it or the session is
/// over, and says whether it is over. `changed` is called whenever the outbox can tell something new
/// of them: how much is there, or that one is refused.
///
/// What was uploaded in part when the app ended or the connection broke goes on from there.
pub fn upload(
    session: &Arc<Mutex<Session>>,
    outbox: &Outbox,
    interrupt: &Interrupt,
    changed: &mut dyn FnMut(),
) -> bool {
    let bell = Bell::new(interrupt);
    outbox.uploads_with(bell.clone());
    let mut beside = Beside::new(session, interrupt);
    let mut piece = Vec::new();
    loop {
        let now = Instant::now();
        match outbox.next_upload(now) {
            _ if interrupt.is_stopped() => return false,
            NextUpload::Wait(until) => {
                bell.wait(until.map(|until| until.saturating_duration_since(now)));
            }
            NextUpload::GiveUp(file_id) => {
                let asked = beside.ask(|server, token| server.give_up_file(token, file_id));
                match asked {
                    Err(Error::SignedOut) => return true,
                    Err(error) if refusal(&error).0.is_none() => {
                        outbox.give_up_failed(file_id, Instant::now());
                    }
                    // Whatever else is in its way, the server deletes it after a day.
                    _ => {}
                }
            }
            NextUpload::Upload(send_id, file) => {
                let went = one(&mut beside, outbox, &send_id, &file, &mut piece, changed);
                match went {
                    Ok(()) | Err(Fault::NotWanted) => {}
                    Err(Fault::Changed) => {
                        let gone = Some(ErrorCode::FILE_GONE);
                        outbox.upload_failed(&send_id, &file, gone, None, Instant::now());
                    }
                    Err(Fault::Gone) => outbox.upload_gone(&send_id, &file),
                    Err(Fault::Asked(Error::SignedOut)) => return true,
                    Err(Fault::Asked(error)) => {
                        let (code, wanted) = refusal(&error);
                        outbox.upload_failed(&send_id, &file, code, wanted, Instant::now());
                    }
                }
                changed();
            }
        }
    }
}

/// The code if there is no point in asking again, and how long the server wants to be left alone.
fn refusal(error: &Error) -> (Option<ErrorCode>, Option<Duration>) {
    match error {
        Error::Refused {
            code: ErrorCode::INTERNAL | ErrorCode::RATE_LIMITED,
            retry_after,
        } => (None, *retry_after),
        // The session says if it is over. If not, the next token may hold.
        Error::Refused {
            code: ErrorCode::UNAUTHORIZED,
            ..
        } => (None, None),
        Error::Refused { code, .. } => (Some(*code), None),
        _ => (None, None),
    }
}

fn one(
    beside: &mut Beside<'_>,
    outbox: &Outbox,
    send_id: &SendId,
    file: &Attached,
    piece: &mut Vec<u8>,
    changed: &mut dyn FnMut(),
) -> Result<(), Fault> {
    let mut content = file.open().ok_or(Fault::Changed)?;
    let begun = beside.ask(|server, token| server.new_file(token, file));
    let begun = begun.map_err(Fault::Asked)?;
    for number in begun.pieces..=pieces(file.bytes) {
        let there = (number * PIECE_BYTES).min(file.bytes);
        if !outbox.uploading(send_id, file, begun.file_id, there) {
            return Err(Fault::NotWanted);
        }
        changed();
        if number == pieces(file.bytes) {
            break;
        }
        file.read(&mut content, number, piece)
            .ok_or(Fault::Changed)?;
        let sent =
            beside.ask(|server, token| server.add_piece(token, begun.file_id, number, piece));
        sent.map_err(|error| match error {
            Error::Refused {
                code: ErrorCode::NOT_ALLOWED | ErrorCode::INVALID,
                ..
            } => Fault::Gone,
            error => Fault::Asked(error),
        })?;
    }
    outbox.uploaded(send_id, file, begun.file_id);
    Ok(())
}
