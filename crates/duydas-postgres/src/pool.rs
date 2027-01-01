use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{fmt, io, mem};

use crate::config::Config;
use crate::connection::{Connection, after};
use crate::error::Error;

/// How long a thread rests after it could not connect. It doubles each time, up to the longest.
const REST: Duration = Duration::from_millis(100);
const LONGEST_REST: Duration = Duration::from_secs(5);
/// What a connection is tried with.
const TRY: &str = "SELECT 1";

type Job = Box<dyn FnOnce(Result<&mut Connection, Refused>) + Send>;

/// Why a job did not get a connection. The database was not asked for anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refused {
    /// Too many others wait already.
    Full,
    /// It had to wait too long for its turn.
    Late,
    /// No connection can be made. The pool goes on trying.
    Down,
    /// The pool was dropped.
    Closed,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "too much waits for the database",
            Self::Late => "the wait for the database was too long",
            Self::Down => "the database cannot be reached",
            Self::Closed => "the connections to the database are closed",
        })
    }
}

impl std::error::Error for Refused {}

/// What a [`Pool`] has to say about its connections, for the program's log.
#[derive(Debug)]
#[non_exhaustive]
pub enum News<'a> {
    /// A connection could not be made. It is told again only if the reason changes, or after
    /// [`Connected`](Self::Connected).
    #[non_exhaustive]
    Failed {
        error: &'a Error,
        /// How many others there are. With none, and none on its way, every job is refused.
        left: usize,
    },
    /// A connection could be made after one had failed.
    Connected,
    /// A statement of a job failed, but not because something was there already. It is told for
    /// each such job, with its first error.
    #[non_exhaustive]
    Trouble {
        /// The SQLSTATE, or nothing if it did not come from the database.
        code: &'a str,
        error: &'a str,
    },
    /// A job was refused, as it had waited too long ([`Refused::Late`]).
    Late,
}

/// How much a [`Pool`] takes on.
#[derive(Debug, Clone)]
pub struct Options {
    /// How many connections there are, and threads, but at least one. The database's own limit is
    /// `max_connections`.
    pub connections: usize,
    /// How many jobs may wait for a connection, but at least one.
    pub queue: usize,
    /// How long a job may wait for a connection. One that waited longer is refused when its turn
    /// comes, and not before.
    pub wait_within: Duration,
    /// After how long without a job a connection is tried. That usually finds one that was lost
    /// without a word before a job does, and keeps routers on the way from forgetting it. It is not
    /// done more often than every 0.1 seconds.
    pub try_after: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connections: 16,
            queue: 1024,
            wait_within: Duration::from_secs(10),
            try_after: Duration::from_secs(30),
        }
    }
}

/// Connections with a thread each, which do the jobs that others give them.
///
/// ```no_run
/// use duydas_postgres::{Config, Host, Options, Pool};
///
/// let host = Host::Tcp("localhost".to_owned(), 5432);
/// let config = Config::new(host, "duydas", "duydas");
/// let pool = Pool::new(config, Options::default(), |news| eprintln!("{news:?}"))?;
/// let (tell, told) = std::sync::mpsc::channel();
/// let asked = pool.run(move |connection| {
///     let answer = match connection {
///         Ok(connection) => connection
///             .execute("DELETE FROM sessions WHERE ends < now()", &[])
///             .map_err(|error| error.to_string()),
///         Err(refused) => Err(refused.to_string()),
///     };
///     let _ = tell.send(answer);
/// });
/// if asked.is_ok() {
///     println!("{:?}", told.recv());
/// }
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// Dropping it refuses the jobs that wait, for which it calls them on the thread that drops it, and
/// then waits for those that run, and for threads that are connecting.
pub struct Pool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Pool {
    /// How many connections it has when all are there ([`Options::connections`]).
    #[must_use]
    pub fn connections(&self) -> usize {
        self.shared.options.connections.max(1)
    }

    /// Starts the threads, which connect by themselves, and again whenever a connection is lost.
    /// Jobs can be given at once. Whether the database can be reached is told to `tell`, on one of
    /// the threads. It has to return quickly, as threads that connect wait for it, and must not
    /// drop the pool, which would wait for that thread's own news.
    ///
    /// # Errors
    ///
    /// The system's, if it gives no thread.
    pub fn new(
        config: Config,
        options: Options,
        tell: impl FnMut(News<'_>) + Send + 'static,
    ) -> io::Result<Self> {
        let connections = options.connections.max(1);
        let mut pool = Self {
            shared: Arc::new(Shared {
                config,
                options,
                state: Mutex::new(State {
                    jobs: VecDeque::new(),
                    connected: 0,
                    hopeful: connections,
                    down: false,
                    returns: 0,
                    closing: false,
                }),
                work: Condvar::new(),
                rested: Condvar::new(),
                teller: Mutex::new(Teller {
                    tell: Box::new(tell),
                    told: None,
                }),
            }),
            threads: Vec::new(),
        };
        for _ in 0..connections {
            let shared = Arc::clone(&pool.shared);
            let thread = thread::Builder::new().name("postgres".to_owned());
            pool.threads.push(thread.spawn(move || shared.work())?);
        }
        Ok(pool)
    }

    /// Gives a job to the next connection that is free. This never waits, so the server's event
    /// loop can call it.
    ///
    /// The job is called exactly once, on another thread, with a connection or with why there is
    /// none. It hears [`Refused::Closed`] on the thread that drops the pool. Jobs are taken in
    /// the order in which they were given, but run side by side: what has to
    /// come after something else is given once that is done.
    ///
    /// The connection is for the next job as well. One that is left closed or within a transaction
    /// is replaced, and so is that of a job that panics, but settings made with `SET`, for example,
    /// would stay.
    ///
    /// # Errors
    ///
    /// [`Refused::Full`] or [`Refused::Down`]. The job is dropped then, and not called.
    pub fn run(
        &self,
        job: impl FnOnce(Result<&mut Connection, Refused>) + Send + 'static,
    ) -> Result<(), Refused> {
        let mut state = lock(&self.shared.state);
        if state.down {
            return Err(Refused::Down);
        }
        if state.jobs.len() >= self.shared.options.queue.max(1) {
            return Err(Refused::Full);
        }
        state.jobs.push_back((Instant::now(), Box::new(job)));
        drop(state);
        self.shared.work.notify_one();
        Ok(())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.close();
        for thread in self.threads.drain(..) {
            // A job may have held the last reference to the pool.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
        // One may have been given back in the meantime.
        self.shared.close();
    }
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("options", &self.shared.options)
            .finish_non_exhaustive()
    }
}

struct State {
    /// With when each was given.
    jobs: VecDeque<(Instant, Job)>,
    connected: usize,
    /// How many threads have not finished a try to connect since they lost a connection, or since
    /// the start. One failure among them does not mean that the others fail too.
    hopeful: usize,
    /// There is no connection, and the tries to get one failed.
    down: bool,
    /// How often the database was reached again after it was down.
    returns: u64,
    closing: bool,
}

struct Teller {
    tell: Box<dyn FnMut(News<'_>) + Send>,
    /// The error that was told last, unless a connection was made since.
    told: Option<String>,
}

struct Shared {
    config: Config,
    options: Options,
    state: Mutex<State>,
    /// There is a job, or the pool closes. Only threads with a connection wait for it, so that
    /// waking one is enough.
    work: Condvar,
    /// The database can be reached again, or the pool closes.
    rested: Condvar,
    /// Locked before the state, and until it was told, so that news come in their order.
    teller: Mutex<Teller>,
}

enum Next {
    Job(Instant, Job),
    /// There was none for a while.
    Try,
    Close,
}

impl Shared {
    /// What each thread does.
    fn work(&self) {
        let mut rest = REST;
        let mut hopeful = true;
        loop {
            let state = lock(&self.state);
            if state.closing {
                return;
            }
            let returns = state.returns;
            drop(state);
            // Some databases, or what stands before them, let a client in and are of no use then.
            let tried = Connection::open(&self.config)
                .and_then(|mut connection| connection.batch(TRY).map(|()| connection));
            match tried {
                Ok(connection) => {
                    self.connected(hopeful);
                    self.serve(connection);
                    let mut state = lock(&self.state);
                    state.connected -= 1;
                    state.hopeful += 1;
                    hopeful = true;
                    rest = REST;
                }
                Err(error) => {
                    self.failed(&error, hopeful);
                    hopeful = false;
                    self.rest(rest, returns);
                    rest = (rest * 2).min(LONGEST_REST);
                }
            }
        }
    }

    /// Does jobs until the connection is lost or the pool closes.
    fn serve(&self, mut connection: Connection) {
        loop {
            match self.next() {
                Next::Job(given, job) => {
                    if given.elapsed() > self.options.wait_within {
                        call(|| job(Err(Refused::Late)));
                        self.tell(News::Late);
                        continue;
                    }
                    if !connection.check() {
                        // Nothing was asked yet, so another connection can do it.
                        lock(&self.state).jobs.push_front((given, job));
                        self.work.notify_one();
                        return;
                    }
                    let is_done = call(|| job(Ok(&mut connection)));
                    if let Some((code, error)) = connection.take_failure() {
                        self.tell(News::Trouble {
                            code: &code,
                            error: &error,
                        });
                    }
                    if !is_done || !connection.is_free() {
                        return;
                    }
                }
                Next::Try => {
                    if connection.batch(TRY).is_err() {
                        return;
                    }
                }
                Next::Close => return,
            }
        }
    }

    fn tell(&self, news: News<'_>) {
        let mut teller = lock(&self.teller);
        call(|| (teller.tell)(news));
    }

    fn next(&self) -> Next {
        let until = after(self.options.try_after.max(REST));
        let mut state = lock(&self.state);
        loop {
            if state.closing {
                return Next::Close;
            }
            if let Some((given, job)) = state.jobs.pop_front() {
                return Next::Job(given, job);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Next::Try;
            }
            state = wait(&self.work, state, left);
        }
    }

    /// Rests before the next try, but no longer than until the database is back, as it may have
    /// been already while this thread failed. `returns` is from before its try.
    fn rest(&self, time: Duration, returns: u64) {
        let until = after(time);
        let mut state = lock(&self.state);
        while !state.closing && state.returns == returns {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            state = wait(&self.rested, state, left);
        }
    }

    fn connected(&self, hopeful: bool) {
        let mut teller = lock(&self.teller);
        let mut state = lock(&self.state);
        state.connected += 1;
        state.hopeful -= usize::from(hopeful);
        if mem::take(&mut state.down) {
            state.returns += 1;
            self.rested.notify_all();
        }
        drop(state);
        if teller.told.take().is_some() {
            call(|| (teller.tell)(News::Connected));
        }
    }

    fn failed(&self, error: &Error, hopeful: bool) {
        let mut teller = lock(&self.teller);
        let mut state = lock(&self.state);
        let left = state.connected;
        state.hopeful -= usize::from(hopeful);
        state.down = left == 0 && state.hopeful == 0;
        // Together with `down`, as jobs that come after the next return are not to be refused.
        let refused = if state.down {
            mem::take(&mut state.jobs)
        } else {
            VecDeque::new()
        };
        drop(state);
        let text = Some(error.to_string());
        if teller.told != text {
            teller.told = text;
            call(|| (teller.tell)(News::Failed { error, left }));
        }
        // A job may drop the pool, which waits for the threads, and those may wait for this.
        drop(teller);
        refuse(refused, Refused::Down);
    }

    fn close(&self) {
        let mut state = lock(&self.state);
        state.closing = true;
        let jobs = mem::take(&mut state.jobs);
        drop(state);
        self.work.notify_all();
        self.rested.notify_all();
        refuse(jobs, Refused::Closed);
    }
}

/// Not with a lock held, as a job may give another one or drop the pool.
fn refuse(jobs: VecDeque<(Instant, Job)>, why: Refused) {
    for (_, job) in jobs {
        call(|| job(Err(why)));
    }
}

/// Says whether it came to its end. A panic has been reported by then, and must not take the thread
/// with it. In a build that aborts, the program is gone anyway.
fn call(act: impl FnOnce()) -> bool {
    panic::catch_unwind(AssertUnwindSafe(act)).is_ok()
}

/// Nothing that could panic runs with one of the locks held, except for what [`call`] catches.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait<'a, T>(on: &Condvar, guard: MutexGuard<'a, T>, time: Duration) -> MutexGuard<'a, T> {
    on.wait_timeout(guard, time)
        .unwrap_or_else(PoisonError::into_inner)
        .0
}
