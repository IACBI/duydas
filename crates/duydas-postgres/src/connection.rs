use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::error::{DatabaseError, Error};
use crate::message::{self, Reader};
use crate::scram;
use crate::socket::Wire;
use crate::value::{Param, Row, Rows};

/// How long after a statement's own time the database may take to say that it was cancelled.
const GRACE: Duration = Duration::from_secs(10);
/// How long a transaction may wait for its next statement. Its locks would stop others.
const IDLE_IN_TRANSACTION: Duration = Duration::from_secs(60);
/// How long looking whether the database said something may take, if it does not stop.
const LOOK: Duration = Duration::from_secs(1);
/// The most that a message may be longer than the rows a result may have.
const SLACK: usize = 64 * 1024;

const BY_HAND: Error =
    Error::Unsupported("a statement that begins or ends a transaction by itself");
const ORDER: Error = Error::Protocol("a message that does not belong there");

/// How far a transaction is kept apart from others
/// (<https://www.postgresql.org/docs/current/transaction-iso.html>).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// Each statement sees what was committed before it.
    ReadCommitted,
    /// All statements see what was committed before the first. If another transaction changed what
    /// this one changes too, it fails with a [conflict](Error::is_conflict).
    RepeatableRead,
    /// As if the transactions ran one after the other, or else it is a
    /// [conflict](Error::is_conflict).
    Serializable,
}

/// Where a command stands, which says whether the database has to be in a transaction after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Outside,
    Begin,
    Inside,
    /// A commit or a rollback.
    End,
}

impl Place {
    /// Refuses a statement that begins or ends a transaction by itself, by what the database says
    /// that it did. After some, such as `COMMIT AND CHAIN`, it is in a transaction as before, but in
    /// another one, and a rollback would not undo what the caller thinks.
    fn allows(self, tag: &str) -> Result<(), Error> {
        let controls = matches!(
            tag,
            "BEGIN" | "START TRANSACTION" | "COMMIT" | "ROLLBACK" | "PREPARE TRANSACTION"
        );
        if controls && matches!(self, Self::Outside | Self::Inside) {
            return Err(BY_HAND);
        }
        Ok(())
    }
}

/// A statement that the database has prepared.
#[derive(Debug, Clone)]
struct Statement {
    name: String,
    parameters: Arc<[u32]>,
    columns: Arc<[u32]>,
}

/// A connection to the database, which blocks its thread while it waits.
///
/// One statement at a time. Outside of a [transaction](Self::begin), each is one of its own.
#[derive(Debug)]
pub struct Connection {
    pub(crate) wire: Wire,
    out: Vec<u8>,
    body: Vec<u8>,
    /// By their text, of which there are as many as the program has.
    statements: HashMap<&'static str, Statement>,
    /// How many were prepared, so that no name is used twice.
    prepared: u64,
    /// The names of those that are of no use any more, which the database does not know yet.
    forgotten: Vec<String>,
    /// It is in a transaction, as the database said last.
    open: bool,
    /// Signing in or a command did not come to its end, so nobody knows what comes next.
    pub(crate) broken: bool,
    pub(crate) within: Duration,
    limit: usize,
    /// The first statement that failed since [`take_failure`](Self::take_failure): its SQLSTATE, if
    /// the database gave one, and what is for the log.
    failure: Option<(String, String)>,
}

impl Connection {
    /// Connects and signs in. Names without a schema are in `public` then.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn open(config: &Config) -> Result<Self, Error> {
        let until = after(config.connect_within);
        let mut connection = Self {
            wire: Wire::open(config, until)?,
            out: Vec::new(),
            body: Vec::new(),
            statements: HashMap::new(),
            prepared: 0,
            forgotten: Vec::new(),
            open: false,
            broken: true,
            within: config.statement_within.saturating_add(GRACE),
            limit: config.result,
            failure: None,
        };
        connection.sign_in(config, until)?;
        Ok(connection)
    }

    fn sign_in(&mut self, config: &Config, until: Instant) -> Result<(), Error> {
        if config.user.is_empty() || config.database.is_empty() {
            return Err(Error::Config("the user or the database is missing"));
        }
        let milliseconds = |time: Duration| {
            // Zero would mean that there is no limit, and the server takes no more than an i32.
            time.as_millis().clamp(1, i32::MAX as u128).to_string()
        };
        message::startup(
            &mut self.out,
            &[
                ("user", &config.user),
                ("database", &config.database),
                ("application_name", &config.application),
                ("client_encoding", "UTF8"),
                ("TimeZone", "UTC"),
                // Without the schema with the user's name, which would come first if there is one.
                ("search_path", "public"),
                ("statement_timeout", &milliseconds(config.statement_within)),
                ("lock_timeout", &milliseconds(config.lock_within)),
                (
                    "idle_in_transaction_session_timeout",
                    &milliseconds(IDLE_IN_TRANSACTION),
                ),
            ],
        )?;
        self.send(until)?;
        self.authenticate(config, until)?;
        // What the database says of itself, until it is ready.
        loop {
            match self.receive(until)? {
                b'K' => {}
                b'E' => return Err(self.error()),
                b'Z' => break,
                _ => return Err(ORDER),
            }
        }
        if self.in_transaction()? {
            return Err(ORDER);
        }
        self.broken = false;
        Ok(())
    }

    fn authenticate(&mut self, config: &Config, until: Instant) -> Result<(), Error> {
        // Either end of the exchange may only come in its place.
        let mut begun = None;
        let mut answered = None;
        let mut proven = false;
        loop {
            match self.receive(until)? {
                b'R' => {}
                b'E' => return Err(self.error()),
                _ => return Err(ORDER),
            }
            let mut reader = Reader(&self.body);
            let kind = reader.int32()?;
            let rest = || str::from_utf8(reader.0).map_err(|_| ORDER);
            let reply = match kind {
                0 if proven || config.password.is_none() && answered.is_none() => return Ok(()),
                0 => {
                    return Err(Error::Authentication(
                        "the database did not ask for the password that is set",
                    ));
                }
                3 | 5 => {
                    return Err(Error::Unsupported(
                        "signing in with a password in the clear or with MD5; use scram-sha-256",
                    ));
                }
                10 if begun.is_none() && answered.is_none() && !proven => {
                    if config.password.is_none() {
                        return Err(Error::Authentication("the database asks for a password"));
                    }
                    if !rest()?.split('\0').any(|name| name == scram::MECHANISM) {
                        return Err(Error::Unsupported("signing in without SCRAM-SHA-256"));
                    }
                    let (state, first) = scram::begin()?;
                    begun = Some(state);
                    Reply::First(first)
                }
                11 => {
                    let (Some(state), Some(password)) = (begun.take(), &config.password) else {
                        return Err(ORDER);
                    };
                    let (state, last) = state.answer(rest()?, password)?;
                    answered = Some(state);
                    Reply::Last(last)
                }
                12 => {
                    answered.take().ok_or(ORDER)?.check(rest()?)?;
                    proven = true;
                    continue;
                }
                _ => return Err(Error::Unsupported("this way of signing in")),
            };
            message::message(&mut self.out, Some(b'p'), |out| match &reply {
                Reply::First(first) => {
                    message::string(out, scram::MECHANISM)?;
                    message::length(
                        out,
                        |out| {
                            out.extend_from_slice(first.as_bytes());
                            Ok(())
                        },
                        |length| length,
                    )
                }
                Reply::Last(last) => {
                    out.extend_from_slice(last.as_bytes());
                    Ok(())
                }
            })?;
            self.send(until)?;
        }
    }

    /// Whether statements can be run. It may still fail with the next one.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.broken
    }

    /// Whether someone else can go on with it: it is open, and not within a transaction.
    pub(crate) fn is_free(&self) -> bool {
        !self.broken && !self.open
    }

    /// Looks whether the database has closed the connection, without asking it, and says whether
    /// statements can be run, as far as this end knows. That is for a connection that was not used
    /// for a while. One that was lost without a word is only noticed by the next statement.
    pub fn check(&mut self) -> bool {
        if !self.broken && self.look().is_err() {
            self.broken = true;
            self.wire.shut_down();
        }
        self.is_open()
    }

    fn look(&mut self) -> Result<(), Error> {
        let until = after(LOOK);
        // Something may have come with the last answer already.
        self.pass_over()?;
        while self.wire.poll()? {
            self.pass_over()?;
            if Instant::now() >= until {
                return Err(Error::TimedOut);
            }
        }
        Ok(())
    }

    /// Reads what is there already, before anything is asked. An answer among it would be taken for
    /// the next statement's. An error comes there before the database closes the connection.
    fn pass_over(&mut self) -> Result<(), Error> {
        while let Some(kind) = self.next()? {
            match kind {
                b'N' | b'A' => {}
                b'S' => self.setting()?,
                _ => return Err(ORDER),
            }
        }
        // The rest of one that may come at any time is still on its way.
        match self.wire.input().first() {
            None | Some(b'N' | b'A' | b'S') => Ok(()),
            Some(_) => Err(ORDER),
        }
    }

    /// Gives the socket up if the connection has failed. The database would otherwise keep the
    /// locks of an open transaction for as long as the caller keeps the connection.
    fn give_up<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if self.broken {
            self.wire.shut_down();
        }
        if let Err(error) = &result
            && self.failure.is_none()
            && !error.is_taken()
        {
            let code = error.database().map(|error| error.code().to_owned());
            self.failure = Some((code.unwrap_or_default(), error.for_log()));
        }
        result
    }

    /// Why a statement failed since this was asked last, for the log. Whoever ran it may have
    /// kept that to themselves.
    pub(crate) fn take_failure(&mut self) -> Option<(String, String)> {
        self.failure.take()
    }

    /// Whether a command may go out from here.
    fn enter(&mut self, place: Place) -> Result<(), Error> {
        if self.broken {
            return Err(Error::Closed);
        }
        self.broken = true;
        if self.open && matches!(place, Place::Outside | Place::Begin) {
            return Err(Error::Unsupported(
                "a transaction that was forgotten, neither ended nor dropped",
            ));
        }
        self.pass_over()?;
        self.broken = false;
        Ok(())
    }

    /// Runs a statement and gives its rows. It is not for `FETCH`, whose columns can be others each
    /// time.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn query(&mut self, sql: &'static str, values: &[Param<'_>]) -> Result<Rows, Error> {
        self.run(sql, values, Place::Outside)
    }

    /// Runs a statement and gives how many rows it touched.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn execute(&mut self, sql: &'static str, values: &[Param<'_>]) -> Result<u64, Error> {
        self.query(sql, values).map(|rows| rows.affected())
    }

    /// Runs a statement that gives one row or none, and reads that.
    ///
    /// # Errors
    ///
    /// See [`Error`]. It is [`Error::Count`] if there are more rows; the statement was carried out
    /// then all the same.
    pub fn query_optional<T>(
        &mut self,
        sql: &'static str,
        values: &[Param<'_>],
        read: impl FnOnce(Row<'_>) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        optional(&self.query(sql, values)?, read)
    }

    /// Runs several statements without values, with `;` between them, as one transaction. It is
    /// for changes to the tables. Each statement may take as long as one that is alone.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn batch(&mut self, sql: &'static str) -> Result<(), Error> {
        self.simple(sql, Place::Outside).map(|_| ())
    }

    /// Begins a transaction. It is rolled back when it is dropped, unless it was
    /// [committed](Transaction::commit). Dropping it then waits for the database.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn begin(&mut self, isolation: Isolation) -> Result<Transaction<'_>, Error> {
        self.simple(
            match isolation {
                Isolation::ReadCommitted => "BEGIN ISOLATION LEVEL READ COMMITTED",
                Isolation::RepeatableRead => "BEGIN ISOLATION LEVEL REPEATABLE READ",
                Isolation::Serializable => "BEGIN ISOLATION LEVEL SERIALIZABLE",
            },
            Place::Begin,
        )?;
        Ok(Transaction {
            connection: self,
            done: false,
        })
    }

    fn run(
        &mut self,
        sql: &'static str,
        values: &[Param<'_>],
        place: Place,
    ) -> Result<Rows, Error> {
        let result = self.run_through(sql, values, place);
        self.give_up(result)
    }

    fn run_through(
        &mut self,
        sql: &'static str,
        values: &[Param<'_>],
        place: Place,
    ) -> Result<Rows, Error> {
        self.enter(place)?;
        let until = after(self.within);
        let known = self.statements.get(sql).cloned();
        let was_known = known.is_some();
        let mut statement = match known {
            Some(statement) => statement,
            None => self.prepare(sql, until, place)?,
        };
        if let Err(error) = self.fill_in(&statement, values) {
            // The types are those of when it was prepared, and a column's may have changed since.
            if !(was_known && matches!(error, Error::Value(_))) {
                return Err(error);
            }
            self.forget(sql);
            statement = self.prepare(sql, until, place)?;
            self.fill_in(&statement, values)?;
        }
        self.broken = true;
        self.send(until)?;

        let mut rows = Rows {
            columns: statement.columns,
            ..Rows::default()
        };
        let mut done = false;
        let mut failed = None;
        loop {
            match self.receive(until)? {
                b'2' => {}
                b'I' => done = true,
                b'D' => self.row(&mut rows)?,
                b'C' => {
                    let tag = Reader(&self.body).string()?;
                    place.allows(tag)?;
                    rows.affected = message::affected(tag);
                    done = true;
                }
                b'E' => failed = Some(self.failure()?),
                b'Z' => break,
                b'G' | b'H' | b'W' => return Err(Error::Unsupported("COPY")),
                _ => return Err(ORDER),
            }
        }
        if !done && failed.is_none() {
            return Err(ORDER);
        }
        self.settle(place, failed.is_some())?;
        match failed {
            None => Ok(rows),
            Some(error) => {
                // Preparing it again may help: feature_not_supported is for a plan whose columns
                // have changed, invalid_sql_statement_name for one that is gone, and class 42 for
                // one that does not fit to its tables any more.
                let code = error.code();
                if matches!(code, "0A000" | "26000") || code.starts_with("42") {
                    self.forget(sql);
                }
                Err(Error::Database(error))
            }
        }
    }

    /// Has the database forget a statement, with the next one that is prepared.
    fn forget(&mut self, sql: &'static str) {
        let old = self.statements.remove(sql);
        self.forgotten.extend(old.map(|old| old.name));
    }

    /// Writes a statement's values, and that it is to run.
    fn fill_in(&mut self, statement: &Statement, values: &[Param<'_>]) -> Result<(), Error> {
        if statement.parameters.len() != values.len() {
            return Err(Error::Count);
        }
        self.out.clear();
        message::execute(&mut self.out, &statement.name, values.len(), |out| {
            let types = statement.parameters.iter();
            types
                .zip(values)
                .try_for_each(|(kind, value)| value.write(*kind, out))
        })?;
        message::sync(&mut self.out)
    }

    fn prepare(
        &mut self,
        sql: &'static str,
        until: Instant,
        place: Place,
    ) -> Result<Statement, Error> {
        self.prepared += 1;
        let name = format!("s{}", self.prepared);
        self.out.clear();
        for old in &self.forgotten {
            message::forget(&mut self.out, old)?;
        }
        message::prepare(&mut self.out, &name, sql)?;
        message::sync(&mut self.out)?;
        self.broken = true;
        self.send(until)?;
        let mut parameters = None;
        let mut columns = None;
        let mut failed = None;
        loop {
            match self.receive(until)? {
                b'1' | b'3' => {}
                b't' => parameters = Some(message::parameters(&self.body)?),
                b'T' => columns = Some(message::columns(&self.body)?),
                b'n' => columns = Some(Vec::new()),
                b'E' => failed = Some(self.failure()?),
                b'Z' => break,
                _ => return Err(ORDER),
            }
        }
        if failed.is_none() && (parameters.is_none() || columns.is_none()) {
            return Err(ORDER);
        }
        self.settle(place, failed.is_some())?;
        self.forgotten.clear();
        if let Some(error) = failed {
            return Err(Error::Database(error));
        }
        let statement = Statement {
            name,
            parameters: parameters.unwrap_or_default().into(),
            columns: columns.unwrap_or_default().into(),
        };
        self.statements.insert(sql, statement.clone());
        Ok(statement)
    }

    /// Runs statements in the simple protocol, and gives what the last one says.
    fn simple(&mut self, sql: &str, place: Place) -> Result<String, Error> {
        let result = self.simple_through(sql, place);
        self.give_up(result)
    }

    fn simple_through(&mut self, sql: &str, place: Place) -> Result<String, Error> {
        self.enter(place)?;
        self.out.clear();
        message::query(&mut self.out, sql)?;
        self.broken = true;
        // The database gives each of several statements the whole time, but holds their answers back
        // until the last one is done. A `;` within a text only makes this longer.
        let statements = u32::try_from(1 + sql.matches(';').count()).unwrap_or(u32::MAX);
        let until = after(self.within.saturating_mul(statements));
        self.send(until)?;
        let mut tag = String::new();
        let mut done = false;
        let mut failed = None;
        loop {
            match self.receive(until)? {
                b'T' | b'D' => {}
                b'I' => done = true,
                b'C' => {
                    done = true;
                    Reader(&self.body).string()?.clone_into(&mut tag);
                    place.allows(&tag)?;
                }
                b'E' => failed = Some(self.failure()?),
                b'Z' => break,
                b'G' | b'H' | b'W' => return Err(Error::Unsupported("COPY")),
                _ => return Err(ORDER),
            }
        }
        if !done && failed.is_none() {
            return Err(ORDER);
        }
        self.settle(place, failed.is_some())?;
        failed.map_or(Ok(tag), |error| Err(Error::Database(error)))
    }

    /// A command came to its end. The connection can go on if the database is in a transaction
    /// just when this end is.
    fn settle(&mut self, place: Place, failed: bool) -> Result<(), Error> {
        let expected = match place {
            Place::Outside | Place::End => false,
            Place::Begin => !failed,
            Place::Inside => true,
        };
        self.open = self.in_transaction()?;
        if self.open != expected {
            return Err(BY_HAND);
        }
        self.broken = false;
        Ok(())
    }

    /// Whether the database is in a transaction, maybe a failed one, as it says after each
    /// command.
    fn in_transaction(&self) -> Result<bool, Error> {
        match self.body[..] {
            [b'I'] => Ok(false),
            [b'T' | b'E'] => Ok(true),
            _ => Err(ORDER),
        }
    }

    /// Adds a row, whose values have to be as many as the columns, and whole.
    fn row(&mut self, rows: &mut Rows) -> Result<(), Error> {
        let mut reader = Reader(&self.body);
        if reader.count()? != rows.columns.len() {
            return Err(Error::Protocol("a row with other columns"));
        }
        let values = reader.0;
        for _ in 0..rows.columns.len() {
            reader.value()?;
        }
        reader.end()?;
        // Many rows can have hardly any values, or none.
        let places = (rows.starts.len() + 1) * size_of::<usize>();
        if rows.values.len() + values.len() + places > self.limit {
            return Err(Error::TooLarge);
        }
        rows.starts.push(rows.values.len());
        rows.values.extend_from_slice(values);
        Ok(())
    }

    fn error(&self) -> Error {
        Error::Database(Box::new(message::error(&self.body)))
    }

    /// The error that came, unless the database closes the connection with it.
    fn failure(&self) -> Result<Box<DatabaseError>, Error> {
        let error = message::error(&self.body);
        if error.is_fatal() {
            Err(Error::Database(Box::new(error)))
        } else {
            Ok(Box::new(error))
        }
    }

    fn send(&mut self, until: Instant) -> Result<(), Error> {
        let sent = self.wire.send(&self.out, until);
        self.out.clear();
        self.out.shrink_to(SLACK);
        sent
    }

    /// Waits for the next message, and leaves its body in `self.body`. What the database may say
    /// at any time is passed over.
    fn receive(&mut self, until: Instant) -> Result<u8, Error> {
        loop {
            match self.next()? {
                Some(b'N' | b'A') => {}
                Some(b'S') => self.setting()?,
                Some(kind) => return Ok(kind),
                None => self.wire.fill(until)?,
            }
        }
    }

    /// The next message, if all of it is there.
    fn next(&mut self) -> Result<Option<u8>, Error> {
        self.body.clear();
        self.body.shrink_to(SLACK);
        let input = self.wire.input();
        let Some(([kind, length @ ..], rest)) = input.split_first_chunk::<5>() else {
            return Ok(None);
        };
        let length = i32::from_be_bytes(*length);
        let length = usize::try_from(length).ok();
        let length = length.and_then(|length| length.checked_sub(4));
        let length = length.ok_or(Error::Protocol("a length that is none"))?;
        if length > self.limit.saturating_add(SLACK) {
            return Err(Error::TooLarge);
        }
        let Some(body) = rest.get(..length) else {
            return Ok(None);
        };
        self.body.extend_from_slice(body);
        let kind = *kind;
        self.wire.consume(5 + length);
        Ok(Some(kind))
    }

    /// The database says how one of its settings is.
    fn setting(&self) -> Result<(), Error> {
        let mut reader = Reader(&self.body);
        let (name, value) = (reader.string()?, reader.string()?);
        match (name, value) {
            ("server_encoding" | "client_encoding", "UTF8") => Ok(()),
            ("server_encoding" | "client_encoding", _) => {
                Err(Error::Unsupported("a database whose encoding is not UTF8"))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Connection {
    /// Says goodbye, so that the database does not log a lost connection.
    fn drop(&mut self) {
        if !self.broken {
            self.out.clear();
            if message::terminate(&mut self.out).is_ok() {
                let _ = self.send(after(Duration::from_secs(1)));
            }
        }
    }
}

enum Reply {
    First(String),
    Last(String),
}

pub(crate) fn after(time: Duration) -> Instant {
    let now = Instant::now();
    // A time that no clock knows is as good as a long one.
    now.checked_add(time)
        .unwrap_or_else(|| now + Duration::from_secs(365 * 24 * 60 * 60))
}

fn optional<T>(
    rows: &Rows,
    read: impl FnOnce(Row<'_>) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    if rows.len() > 1 {
        return Err(Error::Count);
    }
    rows.get(0).map(read).transpose()
}

/// Statements that are carried out together or not at all.
///
/// After the database refuses one of them, it refuses the others too, and only a rollback is left.
/// After [`Error::Value`] or [`Error::Count`] the transaction goes on, and who ignores them commits
/// the rest.
///
/// There are no savepoints: a statement that begins or ends a transaction by itself, or goes back to
/// a savepoint, closes the connection.
#[derive(Debug)]
pub struct Transaction<'a> {
    connection: &'a mut Connection,
    done: bool,
}

impl Transaction<'_> {
    /// Runs a statement and gives its rows.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn query(&mut self, sql: &'static str, values: &[Param<'_>]) -> Result<Rows, Error> {
        self.connection.run(sql, values, Place::Inside)
    }

    /// Runs a statement and gives how many rows it touched.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn execute(&mut self, sql: &'static str, values: &[Param<'_>]) -> Result<u64, Error> {
        self.query(sql, values).map(|rows| rows.affected())
    }

    /// Runs a statement that gives one row or none, and reads that.
    ///
    /// # Errors
    ///
    /// See [`Error`]. It is [`Error::Count`] if there are more rows.
    pub fn query_optional<T>(
        &mut self,
        sql: &'static str,
        values: &[Param<'_>],
        read: impl FnOnce(Row<'_>) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        optional(&self.query(sql, values)?, read)
    }

    /// Runs several statements without values, with `;` between them.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn batch(&mut self, sql: &'static str) -> Result<(), Error> {
        self.connection.simple(sql, Place::Inside).map(|_| ())
    }

    /// Commits it. Without an error it is committed, and survives a crash of the database, unless
    /// its settings give that up.
    ///
    /// # Errors
    ///
    /// See [`Error`]. It is [`Error::RolledBack`] if the database had refused a
    /// statement before. If the
    /// connection fails here, nobody knows whether it was committed.
    pub fn commit(mut self) -> Result<(), Error> {
        self.done = true;
        match &*self.connection.simple("COMMIT", Place::End)? {
            "COMMIT" => Ok(()),
            _ => Err(Error::RolledBack),
        }
    }

    /// Undoes what was done. Dropping it does the same, without an error.
    ///
    /// # Errors
    ///
    /// See [`Error`]. The database undoes it then too, once it notices.
    pub fn rollback(mut self) -> Result<(), Error> {
        self.done = true;
        self.connection.simple("ROLLBACK", Place::End).map(|_| ())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.done {
            // If it fails, or the connection had failed before, the socket is closed, and the
            // database undoes it then.
            let _ = self.connection.simple("ROLLBACK", Place::End);
        }
    }
}
