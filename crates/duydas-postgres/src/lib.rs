//! A PostgreSQL client, without third-party crates (ADR 0021, ADR 0064).
//!
//! A [`Connection`] blocks its thread, so it belongs on one of its own, away from the server's
//! event loop. A [`Pool`] has several, and does the jobs it is given on them. [`migrate`] brings the
//! tables up to date first. Each statement is prepared once and used again, and values go to the database
//! apart from it. Its text is a `&'static str`, part of the program: what a person wrote cannot become
//! part of a statement by mistake.
//!
//! ```no_run
//! use duydas_postgres::{Config, Connection, Error, Host, Isolation};
//!
//! fn rename(connection: &mut Connection, channel: i64, name: &str) -> Result<bool, Error> {
//!     let mut transaction = connection.begin(Isolation::ReadCommitted)?;
//!     let changed = transaction.execute(
//!         "UPDATE channels SET name = $2 WHERE id = $1",
//!         &[channel.into(), name.into()],
//!     )?;
//!     transaction.commit()?;
//!     Ok(changed == 1)
//! }
//!
//! let host = Host::Tcp("localhost".to_owned(), 5432);
//! let mut connection = Connection::open(&Config::new(host, "duydas", "duydas"))?;
//! rename(&mut connection, 1, "genel")?;
//! # Ok::<(), Error>(())
//! ```

pub use config::{Config, Host, Password};
pub use connection::{Connection, Isolation, Transaction};
pub use error::{DatabaseError, Error};
pub use migration::{Migration, MigrationError, migrate, missing};
pub use pool::{News, Options, Pool, Refused};
pub use value::{FromSql, Param, Row, Rows};

mod config;
mod connection;
mod error;
mod message;
mod migration;
mod pool;
#[cfg(test)]
mod pool_tests;
mod scram;
mod socket;
#[cfg(test)]
mod tests;
mod value;
