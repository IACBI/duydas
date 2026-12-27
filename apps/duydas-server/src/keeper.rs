//! What the running server looks after besides its clients (ADR 0072): that it is the only one on
//! its database, what operators' commands changed there, and sessions that ran out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use duydas_postgres::{Config, Connection, Error, MigrationError, migrate};

use crate::account::{self, AccountError};
use crate::file;
use crate::invite;
use crate::record;
use crate::search;
use crate::store::{self, LogId, MIGRATIONS, StoreError};

/// The lock that the one server has: "duydas s" in ASCII. Making the tables has another.
const LOCK: i64 = 0x6475_7964_6173_2073;
/// If nothing comes from the server for so long, the database ends the connection, and with it the
/// lock. Otherwise it would keep them for hours after the server's machine or the network failed.
const QUIET: &str = "SET idle_session_timeout = '20s'";
/// While the tables are changed nothing comes from the server. Then the systems keep the connection
/// alive, and the database's notices within half a minute if the server's is gone.
const ALIVE: &str = "SET tcp_keepalives_idle = 10; SET tcp_keepalives_interval = 5;
     SET tcp_keepalives_count = 3";
/// How long a statement on the connection with the lock may take.
const STATEMENT_WITHIN: Duration = Duration::from_secs(5);
/// How long the lock of a server that is gone may stay: longer than its last statement and
/// [`QUIET`] together.
const LOCK_WITHIN: Duration = Duration::from_secs(30);
const LOCK_AGAIN: Duration = Duration::from_millis(250);
/// How long words are filled in, before the server looks for changes again.
const FILL_FOR: Duration = Duration::from_millis(500);
/// How long a change to the tables may take, and wait for others. Nobody is served meanwhile.
const MIGRATE_WITHIN: Duration = Duration::from_secs(60 * 60);

/// Why the server does not start.
#[derive(Debug)]
pub(crate) enum BeginError {
    /// Another one is there.
    NotAlone,
    /// It was asked to stop meanwhile.
    Stopped,
    Database(Error),
    Tables(MigrationError),
    Store(StoreError),
}

impl std::fmt::Display for BeginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAlone => f.write_str("another server is running on this database"),
            Self::Stopped => f.write_str("asked to stop"),
            Self::Database(error) => write!(f, "the database: {error}"),
            Self::Tables(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BeginError {}

impl From<Error> for BeginError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Whether no server is running on the database, nor starts as long as this connection is open.
fn is_free(connection: &mut Connection) -> Result<bool, Error> {
    let sql = "SELECT pg_try_advisory_lock($1)";
    let is_free = connection.query_optional(sql, &[LOCK.into()], |row| row.get(0))?;
    Ok(is_free.unwrap_or(false))
}

/// Makes the changes to the tables that are missing, and says how many. Whoever calls it has the
/// lock.
fn bring_up_to_date(config: &Config) -> Result<(Connection, usize), BeginError> {
    let mut patient = config.clone();
    patient.statement_within = MIGRATE_WITHIN;
    patient.lock_within = MIGRATE_WITHIN;
    let mut patient = Connection::open(&patient)?;
    let made = migrate(&mut patient, MIGRATIONS).map_err(BeginError::Tables)?;
    Ok((patient, made))
}

/// Gives the logs another name, unless a server is running, which has told its clients the old one.
/// A backup may be from before an upgrade, and no server may serve it with the old name.
pub(crate) fn rename_logs(config: &Config) -> Result<(), BeginError> {
    let connection = &mut Connection::open(config)?;
    connection.batch(ALIVE)?;
    if !is_free(connection)? {
        return Err(BeginError::NotAlone);
    }
    let (mut patient, _) = bring_up_to_date(config)?;
    store::new_log(&mut patient).map_err(BeginError::Store)?;
    Ok(())
}

/// What there is once no other server is there and the tables are up to date.
pub(crate) struct Begun {
    pub(crate) keeper: Keeper,
    /// How many changes the tables needed.
    pub(crate) made: usize,
    pub(crate) log: LogId,
}

/// A connection of its own, whose lock says that a server is there.
#[derive(Debug)]
pub(crate) struct Keeper {
    config: Config,
    connection: Option<Connection>,
    alone: bool,
    /// Since when this server is connected, and someone else has the lock.
    other_since: Option<Instant>,
    /// Whether the database has just said so for longer than this server's own old connection can
    /// have it. If it does not answer, nobody knows.
    replaced: bool,
    /// What this server told its clients.
    log: LogId,
    /// Whether these are not the logs any more that it told its clients of.
    restored: bool,
    /// Whether the lock was away. The server that had it may have taken notes away.
    missed: bool,
    /// How many messages get their words at once.
    fills: u32,
}

/// The most of them.
const FILLS: u32 = 100;

impl Keeper {
    /// Makes sure that no other server is there, and brings the tables up to date.
    ///
    /// The lock comes first, so that the tables do not change under a server that is running.
    /// `asked` says that the server should stop. Once the tables are being changed, it is too late.
    pub(crate) fn begin(config: &Config, asked: &AtomicBool) -> Result<Begun, BeginError> {
        let mut keeper = Self {
            log: [0; 16],
            restored: false,
            config: config.clone(),
            connection: None,
            alone: false,
            other_since: None,
            replaced: false,
            missed: false,
            fills: FILLS,
        };
        keeper.config.statement_within = STATEMENT_WITHIN;
        loop {
            keeper.connect()?;
            if asked.load(Ordering::Relaxed) {
                return Err(BeginError::Stopped);
            }
            if keeper.alone {
                break;
            }
            if keeper.is_replaced() {
                return Err(BeginError::NotAlone);
            }
            thread::sleep(LOCK_AGAIN);
        }
        // Nothing comes from this connection while the tables are changed.
        if let Some(connection) = &mut keeper.connection {
            connection.batch("SET idle_session_timeout = 0")?;
        }
        let (mut patient, made) = bring_up_to_date(config)?;
        let log = store::log_id(&mut patient).map_err(BeginError::Store)?;
        keeper.log = log;
        if let Some(connection) = &mut keeper.connection {
            connection.batch(QUIET)?;
        }
        // Nobody is connected to this server yet.
        keeper.missed = false;
        Ok(Begun { keeper, made, log })
    }

    /// Connects anew if the connection was lost, and takes the lock again, which was lost with it.
    fn connect(&mut self) -> Result<&mut Connection, Error> {
        self.replaced = false;
        if self.connection.as_ref().is_none_or(|open| !open.is_open()) {
            self.alone = false;
            self.other_since = None;
            self.connection = None;
            let mut connection = Connection::open(&self.config)?;
            connection.batch(ALIVE)?;
            connection.batch(QUIET)?;
            self.connection = Some(connection);
        }
        let Some(connection) = &mut self.connection else {
            return Err(Error::Closed);
        };
        if !self.alone {
            self.alone = is_free(connection)?;
            if self.alone {
                self.other_since = None;
                self.missed = true;
            } else {
                let since = self.other_since.get_or_insert_with(Instant::now);
                self.replaced = since.elapsed() > LOCK_WITHIN;
            }
        }
        Ok(connection)
    }

    /// Whether this server has the lock. It may not have it for a while after the connection was
    /// lost, until the database notices that.
    pub(crate) fn is_alone(&self) -> bool {
        self.alone
    }

    /// Whether another server took the lock: this one's old connection cannot have it any more.
    pub(crate) fn is_replaced(&self) -> bool {
        self.replaced
    }

    /// Whether a backup was restored under this server. Its clients may go on from a position in
    /// logs that are not there any more.
    pub(crate) fn is_restored(&self) -> bool {
        self.restored
    }

    /// Whether another server may have heard of changes that this one did not, since this was asked
    /// last.
    pub(crate) fn has_missed(&mut self) -> bool {
        std::mem::take(&mut self.missed)
    }

    /// Gives `tell` the users that something else changed, and then takes the notes away. If that
    /// fails, they are told again. Without the lock the notes stay, for the server that has it.
    pub(crate) fn look(&mut self, mut tell: impl FnMut(i64)) -> Result<(), StoreError> {
        self.connect()?;
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        if store::is_log(connection, self.log)? == Some(false) {
            self.restored = true;
            return Ok(());
        }
        for (user, changes) in store::changed_users(connection)? {
            tell(user);
            if self.alone {
                store::forget_change(connection, user, changes)?;
            }
        }
        Ok(())
    }

    /// Deletes files that nobody gets any more, a few at a time, and ends uploads that are old or
    /// longer than `longest`. Without the lock another server does it.
    pub(crate) fn sweep(&mut self, longest: u64) -> Result<(), Error> {
        if !self.alone {
            return Ok(());
        }
        file::sweep(self.connect()?, file::UPLOAD_WITHIN, longest)?;
        Ok(())
    }

    /// Fills in the words of messages that have none, for a moment at a time.
    pub(crate) fn fill_in(&mut self) -> Result<(), StoreError> {
        if !self.alone {
            return Ok(());
        }
        let start = Instant::now();
        loop {
            let at_once = self.fills;
            // If it does not work with so many, they may take longer than a statement may.
            self.fills = (at_once / 2).max(1);
            let filled = search::fill_in(self.connect()?, at_once)?;
            self.fills = (at_once * 2).min(FILLS);
            if filled < at_once as usize || start.elapsed() >= FILL_FOR {
                return Ok(());
            }
        }
    }

    /// Takes away the sessions and invites that ran out, and the oldest of the record.
    pub(crate) fn clear(&mut self) -> Result<(), AccountError> {
        account::clear_sessions(self.connect()?)?;
        invite::clear(self.connect()?)?;
        record::clear(self.connect()?)?;
        Ok(())
    }
}
