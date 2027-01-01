use std::{fmt, io};

use duydas_net::tls::Failure;
use duydas_sys::crypto;

/// Why something did not work.
///
/// After [`Value`](Self::Value), [`Count`](Self::Count), [`RolledBack`](Self::RolledBack) and a
/// [`Database`](Self::Database) error that is not [fatal](DatabaseError::is_fatal), the connection
/// can still be used. After any other error of a statement it is closed. Then nobody knows whether
/// the statement was carried out if it was outside of a transaction, or was the commit, except for
/// [`Closed`](Self::Closed). An error of [`Row::get`](crate::Row::get) never closes the connection.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The database refused the statement, or the connection.
    Database(Box<DatabaseError>),
    /// The connection had failed before. Nothing was sent.
    Closed,
    /// The connection failed.
    Lost(io::Error),
    /// The handshake or a record of TLS was wrong.
    Tls(Failure),
    /// The database did not answer in time.
    TimedOut,
    /// It could not be agreed who is who.
    Authentication(&'static str),
    /// What came is not PostgreSQL's protocol, or does not fit to what was asked.
    Protocol(&'static str),
    /// The database, or the statement, wants something that is not there.
    Unsupported(&'static str),
    /// A message or a result is over the limit.
    TooLarge,
    /// A value does not fit its type in the database, or the other way around.
    Value(&'static str),
    /// There are more or fewer values, columns or rows than expected.
    Count,
    /// The transaction was not committed, as the database had refused one of its statements.
    RolledBack,
    /// The configuration cannot be used.
    Config(&'static str),
    /// The cryptography failed.
    Crypto(crypto::Error),
}

impl Error {
    /// The database's error, if it is one.
    #[must_use]
    pub fn database(&self) -> Option<&DatabaseError> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }

    /// Whether something is there already that can be there only once, which statements are run to
    /// find out. The database itself gives out what rows are known by, so that is never there already.
    /// Primary keys have the name that PostgreSQL gives them.
    pub(crate) fn is_taken(&self) -> bool {
        // unique_violation.
        self.database()
            .is_some_and(|error| error.code() == "23505" && !error.constraint().ends_with("_pkey"))
    }

    /// The error for a log, without what somebody may have sent.
    pub(crate) fn for_log(&self) -> String {
        match self.database() {
            Some(error) if !error.is_about_the_database() => {
                format!("the database: SQLSTATE {}", error.code())
            }
            _ => self.to_string(),
        }
    }

    /// Whether the transaction was given up only because another one was in its way. The same one
    /// may work if it is tried again from its beginning.
    #[must_use]
    pub fn is_conflict(&self) -> bool {
        // serialization_failure and deadlock_detected.
        self.database()
            .is_some_and(|error| matches!(error.code(), "40001" | "40P01"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => write!(f, "the database: {error}"),
            Self::Closed => f.write_str("the connection to the database is closed"),
            Self::Lost(error) => write!(f, "the connection to the database failed: {error}"),
            Self::Tls(failure) => write!(f, "TLS to the database: {failure}"),
            Self::TimedOut => f.write_str("the database did not answer in time"),
            Self::Authentication(what) => write!(f, "signing in to the database: {what}"),
            Self::Protocol(what) => write!(f, "what the database sent: {what}"),
            Self::Unsupported(what) => write!(f, "not supported: {what}"),
            Self::TooLarge => f.write_str("a message or a result is too large"),
            Self::Value(what) => write!(f, "a value: {what}"),
            Self::Count => f.write_str("the number of values, columns or rows is not right"),
            Self::RolledBack => f.write_str("the transaction had failed and was rolled back"),
            Self::Config(what) => write!(f, "the database's configuration: {what}"),
            Self::Crypto(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Lost(error) => Some(error),
            Self::Tls(error) => Some(error),
            Self::Crypto(error) => Some(error),
            _ => None,
        }
    }
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        Self::Crypto(error)
    }
}

/// What the database says of an error.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DatabaseError {
    pub(crate) fatal: bool,
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) detail: String,
    pub(crate) hint: String,
    pub(crate) table: String,
    pub(crate) constraint: String,
}

impl DatabaseError {
    /// The five characters of SQLSTATE, such as `23505` for a value that is there already.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// More about it. It often has values out of the rows, so it does not belong in a log, and
    /// neither `Debug` nor `Display` shows it.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    #[must_use]
    pub fn hint(&self) -> &str {
        &self.hint
    }

    /// Whether the message is of a kind that only tells of the database and of the statement, which
    /// never has values in it. Others can quote one.
    fn is_about_the_database(&self) -> bool {
        let class = self.code.get(..2).unwrap_or_default();
        // Connections, constraints, transactions, names, resources, locks, operators, the system and
        // what is broken inside.
        let kinds = [
            "08", "23", "25", "26", "3D", "3F", "40", "53", "55", "57", "58", "XX",
        ];
        // What may not be done or is not there. Others of their class and limits can quote a search.
        let codes = ["42501", "42P01", "42703", "42883"];
        kinds.contains(&class) || codes.contains(&self.code())
    }

    /// The table it is about. Empty for most errors.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The constraint that was violated. Empty for most errors.
    #[must_use]
    pub fn constraint(&self) -> &str {
        &self.constraint
    }

    /// Whether the database closed the connection with it.
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        self.fatal
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl fmt::Debug for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseError")
            .field("fatal", &self.fatal)
            .field("code", &self.code)
            .field("message", &self.message)
            .field("table", &self.table)
            .field("constraint", &self.constraint)
            .finish_non_exhaustive()
    }
}

impl std::error::Error for DatabaseError {}
