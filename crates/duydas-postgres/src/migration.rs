use std::fmt;

use duydas_sys::crypto;

use crate::connection::{Connection, Isolation, Transaction};
use crate::error::Error;

/// The lock that only one program at a time has while it changes the tables: "duydas" in ASCII.
const LOCK: i64 = 0x6475_7964_6173;

/// One change to the tables, which every database gets once.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// What it is about, for people.
    pub name: &'static str,
    /// Its statements, with `;` between them. They run as one transaction, so what PostgreSQL
    /// refuses to do in one, such as `CREATE INDEX CONCURRENTLY`, cannot be among them. Neither can
    /// `BEGIN` or `COMMIT`, which are errors. After a `COMMIT`, the database has kept the change by
    /// then, but not the note that it was made.
    /// Names without a schema are in `public`, and what is `SET` holds for this change only.
    pub sql: &'static str,
}

/// Why the tables could not be brought up to date. What was done before stays.
#[derive(Debug)]
#[non_exhaustive]
pub enum MigrationError {
    /// A statement or the connection failed. The number is the version that was being made, or none
    /// if it failed before that. Nothing of that version was kept, unless there was a `COMMIT` in
    /// it. If the connection was lost, all of it may have been, and the next try finds out.
    Failed(Option<usize>, Error),
    /// This version is another one than the database got, or the note that it got it is missing.
    Changed(usize),
    /// The database is at this version, which is newer than this program.
    Newer(usize),
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(None, error) => write!(f, "looking at the tables' version: {error}"),
            Self::Failed(Some(version), error) => {
                write!(f, "bringing the tables to version {version}: {error}")
            }
            Self::Changed(version) => write!(
                f,
                "version {version} of the tables is not the one that the database has a note of"
            ),
            Self::Newer(version) => write!(
                f,
                "the database's tables are at version {version}, which is newer than this program"
            ),
        }
    }
}

impl std::error::Error for MigrationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failed(_, error) => Some(error),
            Self::Changed(_) | Self::Newer(_) => None,
        }
    }
}

impl From<Error> for MigrationError {
    fn from(error: Error) -> Self {
        Self::Failed(None, error)
    }
}

/// Brings the tables up to date, and says how many changes were missing. The first of `migrations`
/// makes version 1 out of an empty database, the second version 2, and so on, so new ones go to the
/// end, and those that a database may have stay as they are.
///
/// Several programs can do it at once: each change is made by one of them, while the others wait.
/// It begins with the settings that the connection had when it was opened, and leaves them so
/// if it succeeds. After an error, the connection should not be used for anything else.
/// Changes may take long, so the connection should be one of its own, with more time for
/// [statements](crate::Config::statement_within) and [locks](crate::Config::lock_within) than
/// usual.
///
/// # Errors
///
/// See [`MigrationError`].
pub fn migrate(
    connection: &mut Connection,
    migrations: &[Migration],
) -> Result<usize, MigrationError> {
    let mut made = 0;
    loop {
        let mut transaction = connection.begin(Isolation::ReadCommitted)?;
        let at = version(&mut transaction, migrations)?;
        let Some(migration) = migrations.get(at) else {
            // The last change's settings go with this as well.
            transaction.commit()?;
            return Ok(made);
        };
        make(transaction, at + 1, migration)
            .map_err(|error| MigrationError::Failed(Some(at + 1), error))?;
        made += 1;
    }
}

/// How many changes [`migrate`] would make. It makes none, but waits for a program that is making
/// some.
///
/// # Errors
///
/// See [`MigrationError`].
pub fn missing(
    connection: &mut Connection,
    migrations: &[Migration],
) -> Result<usize, MigrationError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    let at = version(&mut transaction, migrations)?;
    transaction.rollback()?;
    Ok(migrations.len() - at)
}

/// Takes the lock, which the transaction's end gives back, and then looks at which version the
/// tables are.
fn version(
    transaction: &mut Transaction<'_>,
    migrations: &[Migration],
) -> Result<usize, MigrationError> {
    // What the change before has set, or the caller, must not decide where this one makes its
    // tables.
    transaction.batch("RESET ALL; RESET ROLE")?;
    transaction.query("SELECT pg_advisory_xact_lock($1)", &[LOCK.into()])?;
    transaction.batch(
        "CREATE TABLE IF NOT EXISTS public.duydas_migrations (
            version bigint PRIMARY KEY,
            name text NOT NULL,
            checksum bytea NOT NULL,
            made timestamptz NOT NULL DEFAULT now()
        )",
    )?;
    let rows = transaction.query(
        "SELECT version, checksum FROM public.duydas_migrations ORDER BY version",
        &[],
    )?;
    let mut last = 0;
    for row in rows.iter() {
        last = row.get::<i64>(0)?;
    }
    if let Ok(last) = usize::try_from(last)
        && last > migrations.len()
    {
        return Err(MigrationError::Newer(last));
    }
    for (row, version) in rows.iter().zip(1..) {
        let same = match migrations.get(version - 1) {
            Some(migration) if usize::try_from(row.get::<i64>(0)?) == Ok(version) => {
                row.get::<&[u8]>(1)? == checksum(migration)?
            }
            _ => false,
        };
        if !same {
            return Err(MigrationError::Changed(version));
        }
    }
    Ok(rows.len())
}

fn make(
    mut transaction: Transaction<'_>,
    version: usize,
    migration: &Migration,
) -> Result<(), Error> {
    transaction.batch(migration.sql)?;
    let version = i64::try_from(version).map_err(|_| Error::TooLarge)?;
    transaction.execute(
        "INSERT INTO public.duydas_migrations (version, name, checksum) VALUES ($1, $2, $3)",
        &[
            version.into(),
            migration.name.into(),
            checksum(migration)?[..].into(),
        ],
    )?;
    transaction.commit()
}

/// Of the statements only: another name changes nothing.
fn checksum(migration: &Migration) -> Result<[u8; 32], Error> {
    Ok(crypto::sha256(migration.sql.as_bytes())?)
}
