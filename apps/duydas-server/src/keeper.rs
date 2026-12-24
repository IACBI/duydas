//! What the running server looks after besides its clients (ADR 0072): that it is the only one on
//! its database, what operators' commands changed there, and sessions that ran out.

use std::thread;
use std::time::{Duration, Instant};

use duydas_postgres::{Config, Connection, Error, MigrationError, migrate};

use crate::account::{self, AccountError};
use crate::store::{self, MIGRATIONS, StoreError};

/// The lock that the one server has: "duydas s" in ASCII. Making the tables has another.
const LOCK: i64 = 0x6475_7964_6173_2073;
/// How long the lock of a server that has just ended may stay.
const LOCK_WITHIN: Duration = Duration::from_secs(15);
const LOCK_AGAIN: Duration = Duration::from_millis(250);
/// How long a change to the tables may take, and wait for others. Nobody is served meanwhile.
const MIGRATE_WITHIN: Duration = Duration::from_secs(60 * 60);

/// Why the server does not start.
#[derive(Debug)]
pub(crate) enum BeginError {
    /// Another one is there.
    NotAlone,
    Database(Error),
    Tables(MigrationError),
}

impl std::fmt::Display for BeginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAlone => f.write_str("another server is running on this database"),
            Self::Database(error) => write!(f, "the database: {error}"),
            Self::Tables(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BeginError {}

impl From<Error> for BeginError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// A connection of its own, whose lock says that a server is there.
#[derive(Debug)]
pub(crate) struct Keeper {
    config: Config,
    connection: Option<Connection>,
    alone: bool,
}

impl Keeper {
    /// Makes sure that no other server is there, and brings the tables up to date. Says how many
    /// changes that took.
    ///
    /// The lock comes first, so that the tables do not change under a server that is running.
    pub(crate) fn begin(config: &Config) -> Result<(Self, usize), BeginError> {
        let mut keeper = Self {
            config: config.clone(),
            connection: None,
            alone: false,
        };
        let begun = Instant::now();
        loop {
            keeper.connect()?;
            if keeper.alone {
                break;
            }
            if begun.elapsed() > LOCK_WITHIN {
                return Err(BeginError::NotAlone);
            }
            thread::sleep(LOCK_AGAIN);
        }
        let mut patient = config.clone();
        patient.statement_within = MIGRATE_WITHIN;
        patient.lock_within = MIGRATE_WITHIN;
        let made =
            migrate(&mut Connection::open(&patient)?, MIGRATIONS).map_err(BeginError::Tables)?;
        Ok((keeper, made))
    }

    /// Connects anew if the connection was lost, and takes the lock again, which was lost with it.
    fn connect(&mut self) -> Result<&mut Connection, Error> {
        if self.connection.as_ref().is_none_or(|open| !open.is_open()) {
            self.alone = false;
            self.connection = None;
            self.connection = Some(Connection::open(&self.config)?);
        }
        let Some(connection) = &mut self.connection else {
            return Err(Error::Closed);
        };
        if !self.alone {
            let sql = "SELECT pg_try_advisory_lock($1)";
            self.alone = connection
                .query_optional(sql, &[LOCK.into()], |row| row.get(0))?
                .unwrap_or(false);
        }
        Ok(connection)
    }

    /// Whether this server has the lock. It may not have it for a while after the connection was
    /// lost, until the database notices that, or because another server took it.
    pub(crate) fn is_alone(&self) -> bool {
        self.alone
    }

    /// Gives `tell` the users that something else changed, and then takes the notes away. If that
    /// fails, they are told again.
    pub(crate) fn look(&mut self, mut tell: impl FnMut(i64)) -> Result<(), StoreError> {
        let connection = self.connect()?;
        for (user, changes) in store::changed_users(connection)? {
            tell(user);
            store::forget_change(connection, user, changes)?;
        }
        Ok(())
    }

    /// Takes away the sessions that ran out.
    pub(crate) fn clear(&mut self) -> Result<u64, AccountError> {
        account::clear_sessions(self.connect()?)
    }
}
