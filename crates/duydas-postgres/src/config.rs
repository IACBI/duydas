use std::fmt;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use duydas_net::tls::ClientConfig;
use duydas_sys::crypto;

/// Where the database is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// A name or an address, and a port, which is usually 5432. With TLS, the server's certificate
    /// has to be for this name.
    Tcp(String, u16),
    /// The socket's own path, such as `/var/run/postgresql/.s.PGSQL.5432`.
    #[cfg(unix)]
    Unix(PathBuf),
}

/// A password, which is wiped from memory when it is dropped.
#[derive(Clone)]
pub struct Password(String);

impl Password {
    #[must_use]
    pub fn new(password: String) -> Self {
        Self(password)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        crypto::wipe(&mut bytes);
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(..)")
    }
}

/// How to reach the database, and how long to wait for it.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: Host,
    pub user: String,
    pub database: String,
    /// It has to be ASCII. It is never sent, and only used with a database that asks for it with
    /// SCRAM-SHA-256. One that does not ask is refused, as it may not be the right one. With `None`,
    /// a database that asks for no password is accepted, and has proven nothing.
    pub password: Option<Password>,
    /// Whom to trust, for TLS, in a configuration that is
    /// [for PostgreSQL](ClientConfig::for_postgresql). With `None` there is no TLS, and everything
    /// can be read on the way: that is for a database on this machine, or on a network that nobody
    /// else is on. Over a Unix socket there is none, and asking for it is an error.
    pub tls: Option<Arc<ClientConfig>>,
    /// What the database's log and `pg_stat_activity` call this program.
    pub application: String,
    /// How long connecting and signing in may take. It does not cut short what the system does by
    /// itself: looking up the name, connecting to a Unix socket, and judging the certificate, if
    /// that is left to the system. Nor does it the proof of the password, which takes longer the
    /// more iterations the database asks for.
    pub connect_within: Duration,
    /// How long a statement may take, but at least a millisecond. The database cancels it then,
    /// and if it does not answer 10 seconds later either, the connection is given up.
    pub statement_within: Duration,
    /// How long a statement may wait for a lock, but at least a millisecond.
    pub lock_within: Duration,
    /// The most memory, in bytes, that a statement's rows may take together.
    pub result: usize,
}

impl Config {
    #[must_use]
    pub fn new(host: Host, user: &str, database: &str) -> Self {
        Self {
            host,
            user: user.to_owned(),
            database: database.to_owned(),
            password: None,
            tls: None,
            application: "duydas".to_owned(),
            connect_within: Duration::from_secs(10),
            statement_within: Duration::from_secs(30),
            lock_within: Duration::from_secs(10),
            result: 64 * 1024 * 1024,
        }
    }
}
