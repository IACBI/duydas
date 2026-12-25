//! A file of records, each encrypted, to which more are added at its end.
//!
//! It begins with [`MAGIC`] and a random number of its own, from which and the user's key its key
//! is made. Each record has its length in four bytes, the lowest first, then eight bytes that are
//! random for each time that the file was opened, and is sealed with AES-256-GCM. The nonce is
//! those eight and its place in the file, and it is bound to the tag of the one before it. So
//! records cannot be left out, moved or taken from another file or another copy of this one. Only
//! the last ones can be missing.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use duydas_sys::crypto::{AesGcm, HmacSha256, fill_random, wipe};

use super::{Error, Key};

const MAGIC: [u8; 8] = *b"DUYDAS\x00\x01";
/// The number of its own after the magic.
const NUMBER: usize = 16;
pub(super) const HEAD: usize = MAGIC.len() + NUMBER;
/// The random part of a nonce.
const RUN: usize = 8;
/// What a record takes in the file beside its content.
pub(super) const AROUND: usize = 4 + RUN + AesGcm::TAG;
/// The longest record, sealed. A damaged length would have it take any amount of memory.
const LONGEST: usize = 16 << 20;
/// A file that is longer was not written by this.
const LONGEST_FILE: u64 = 1 << 30;

pub(super) struct Journal {
    path: PathBuf,
    file: File,
    cipher: AesGcm,
    /// How many records it has. If anything went wrong with one, the whole file is given up.
    records: u32,
    /// The tag of the last record, which the next one is sealed with. So each fits only after the
    /// one before it.
    last: Tag,
    /// The system may lose the last records in a crash. Those that take their places are not
    /// sealed under the same nonces, thanks to this.
    run: [u8; RUN],
    pub(super) length: u64,
}

type Tag = [u8; AesGcm::TAG];

/// What was in a file.
pub(super) struct Found {
    journal: Journal,
    /// What was in the records, up to the first that is damaged or missing.
    pub(super) records: Vec<Vec<u8>>,
    /// The length of the file before each record, and the last tag there.
    places: Vec<(u64, Tag)>,
}

impl Found {
    /// The file with only so many of its records, to which others can be added.
    pub(super) fn first(self, count: usize) -> Result<Journal, Error> {
        let mut journal = self.journal;
        if let Some((length, last)) = self.places.get(count) {
            journal.records = number_of(count)?;
            journal.length = *length;
            journal.last = *last;
        }
        if journal.file.metadata()?.len() != journal.length {
            journal.file.set_len(journal.length)?;
            journal.file.sync_all()?;
        }
        journal.file.seek(SeekFrom::End(0))?;
        Ok(journal)
    }
}

impl Journal {
    /// Makes the file, in place of any that is there, with these records.
    pub(super) fn create(
        path: &Path,
        key: &Key,
        records: impl Iterator<Item = Vec<u8>>,
    ) -> Result<Self, Error> {
        let journal = Self::prepare(path, key, records)?;
        fs::rename(new_path(path), path)?;
        sync_folder(path)?;
        Ok(journal)
    }

    /// Puts one with only these records in its place. After a crash either the old one or the new
    /// one is there. If the system does not let that be done, gives the old one back if it can go
    /// on.
    pub(super) fn rewrite(
        self,
        key: &Key,
        records: impl Iterator<Item = Vec<u8>>,
    ) -> Result<Self, Option<Self>> {
        let new = match Self::prepare(&self.path, key, records) {
            Ok(new) => new,
            Err(_) => return Err(Some(self)),
        };
        // Windows does not let a file that is open be replaced everywhere.
        drop(self.file);
        if fs::rename(new_path(&self.path), &self.path).is_ok() {
            // Nobody knows which of them would be there after a crash otherwise.
            return sync_folder(&self.path).map(|()| new).map_err(|_| None);
        }
        drop(new);
        let _ = fs::remove_file(new_path(&self.path));
        let open = || {
            let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
            file.seek(SeekFrom::End(0)).map(|length| (file, length))
        };
        match open() {
            Ok((file, length)) if length == self.length => Err(Some(Self { file, ..self })),
            _ => Err(None),
        }
    }

    /// Writes what [`rewrite`](Self::rewrite) puts in its place.
    fn prepare(
        path: &Path,
        key: &Key,
        records: impl Iterator<Item = Vec<u8>>,
    ) -> Result<Self, Error> {
        let mut number = [0; NUMBER];
        fill_random(&mut number)?;
        let new = new_path(path);
        // One that a crash left behind has other rights, maybe.
        match fs::remove_file(&new) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let mut journal = Self {
            path: path.to_owned(),
            file: only_mine()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&new)?,
            cipher: cipher(key, &number)?,
            records: 0,
            last: Tag::default(),
            run: run()?,
            length: HEAD as u64,
        };
        if let Err(error) = journal.fill(&number, records) {
            drop(journal);
            let _ = fs::remove_file(&new);
            return Err(error);
        }
        Ok(journal)
    }

    fn fill(
        &mut self,
        number: &[u8; NUMBER],
        records: impl Iterator<Item = Vec<u8>>,
    ) -> Result<(), Error> {
        let mut out = Vec::with_capacity(64 * 1024);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(number);
        for record in records {
            self.seal(&record, &mut out)?;
            if out.len() >= 1 << 20 {
                self.file.write_all(&out)?;
                out.clear();
            }
        }
        self.file.write_all(&out)?;
        self.file.sync_all()?;
        Ok(())
    }

    /// Reads the file. `None` if there is none, or if it is not one that this key opens.
    pub(super) fn read(path: &Path, key: &Key) -> Result<Option<Found>, Error> {
        let mut file = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if file.metadata()?.len() > LONGEST_FILE {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let Some((magic, rest)) = bytes.split_first_chunk() else {
            return Ok(None);
        };
        let Some((number, mut rest)) = rest.split_first_chunk() else {
            return Ok(None);
        };
        if *magic != MAGIC {
            return Ok(None);
        }
        let mut journal = Self {
            path: path.to_owned(),
            file,
            cipher: cipher(key, number)?,
            records: 0,
            last: Tag::default(),
            run: run()?,
            length: HEAD as u64,
        };
        let (mut records, mut places) = (Vec::new(), Vec::new());
        while let Some((record, tag)) = journal.open(&mut rest) {
            places.push((journal.length, journal.last));
            journal.length += (AROUND + record.len()) as u64;
            journal.last = tag;
            journal.records = number_of(places.len())?;
            records.push(record);
        }
        Ok(Some(Found {
            journal,
            records,
            places,
        }))
    }

    /// Adds a record at the end. With `lasts` it is on the disk when this returns, and not only
    /// with the system.
    ///
    /// After an error the file must not be added to any more.
    pub(super) fn add(&mut self, record: &[u8], lasts: bool) -> Result<(), Error> {
        let mut out = Vec::new();
        self.seal(record, &mut out)?;
        self.file.write_all(&out)?;
        if lasts {
            self.file.sync_data()?;
        }
        Ok(())
    }

    fn seal(&mut self, record: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let sealed = record.len() + AesGcm::TAG;
        let length = self.length + (AROUND + record.len()) as u64;
        // Nobody would read it.
        if sealed > LONGEST || length > LONGEST_FILE {
            return Err(Error::Io(io::ErrorKind::FileTooLarge.into()));
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "it is no longer than LONGEST"
        )]
        out.extend_from_slice(&(sealed as u32).to_le_bytes());
        out.extend_from_slice(&self.run);
        let start = out.len();
        out.resize(start + sealed, 0);
        let nonce = nonce(self.run, self.records);
        // Before it is used: it must not come again even if the rest fails.
        self.records = number_of(self.records as usize + 1)?;
        self.cipher
            .seal(&nonce, &self.last, record, &mut out[start..])?;
        self.last.copy_from_slice(&out[start + record.len()..]);
        self.length = length;
        Ok(())
    }

    /// The next record, if it is whole, and its tag.
    fn open(&self, rest: &mut &[u8]) -> Option<(Vec<u8>, Tag)> {
        let (length, after) = rest.split_first_chunk::<4>()?;
        let length = u32::from_le_bytes(*length) as usize;
        if !(AesGcm::TAG..=LONGEST).contains(&length) {
            return None;
        }
        let (run, after) = after.split_first_chunk()?;
        let (sealed, after) = after.split_at_checked(length)?;
        let mut opened = vec![0; length - AesGcm::TAG];
        self.cipher
            .open(&nonce(*run, self.records), &self.last, sealed, &mut opened)
            .ok()?;
        *rest = after;
        Some((opened, *sealed.last_chunk()?))
    }
}

fn new_path(path: &Path) -> PathBuf {
    path.with_extension("new")
}

/// Deletes the file, and what a crash may have left beside it. If the system does not let it be
/// deleted, it is empty at least.
pub(super) fn delete(path: &Path) -> io::Result<()> {
    for path in [path, &new_path(path)] {
        let _ = OpenOptions::new().write(true).truncate(true).open(path);
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn number_of(record: usize) -> Result<u32, Error> {
    u32::try_from(record).map_err(|_| Error::Io(io::ErrorKind::FileTooLarge.into()))
}

fn run() -> Result<[u8; RUN], Error> {
    let mut run = [0; RUN];
    fill_random(&mut run)?;
    Ok(run)
}

fn nonce(run: [u8; RUN], record: u32) -> [u8; AesGcm::NONCE] {
    let mut nonce = [0; AesGcm::NONCE];
    nonce[..RUN].copy_from_slice(&run);
    nonce[RUN..].copy_from_slice(&record.to_be_bytes());
    nonce
}

/// Each file has a key of its own, so that the nonces can begin anew.
fn cipher(key: &Key, number: &[u8; NUMBER]) -> Result<AesGcm, Error> {
    let mut own = HmacSha256::new(key.bytes())?.tag(&[b"file", number])?;
    let cipher = AesGcm::new(&own);
    wipe(&mut own);
    Ok(cipher?)
}

/// Files that no other user of the machine can read. On Windows the folder of the user's own sees
/// to that.
pub(super) fn only_mine() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    #[cfg(not(unix))]
    let _ = &mut options;
    options
}

/// Has the new name last. Windows does that by itself.
fn sync_folder(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        File::open(folder)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
