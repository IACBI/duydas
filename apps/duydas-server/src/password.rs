//! Hashing and checking passwords away from the event loop (ADR 0069).

use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Builder, JoinHandle};

use duydas_core::{LONGEST_PASSWORD, PasswordError, check_password};
use duydas_sys::crypto::password::{self, Cost};
use duydas_sys::crypto::{self, wipe};

/// What a new password costs: the memory and passes that OWASP names as the least for Argon2id.
pub const COST: Cost = Cost {
    memory_kib: 19 * 1024,
    passes: 2,
};
/// What a stored one may ask for, so that [`COST`] can be raised and lowered again.
const MOST: Cost = Cost {
    memory_kib: 256 * 1024,
    passes: 10,
};

/// A password as someone typed it. It is wiped when it is dropped, and not shown.
pub struct Typed(Vec<u8>);

impl Typed {
    /// Takes a password over that has to be checked.
    ///
    /// # Errors
    ///
    /// If it is so long that it cannot be anyone's.
    pub fn new(password: String) -> Result<Self, PasswordError> {
        let typed = Self(password.into_bytes());
        if typed.0.len() > LONGEST_PASSWORD {
            return Err(PasswordError::TooLong);
        }
        Ok(typed)
    }
}

impl Drop for Typed {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Typed(..)")
    }
}

/// A password that someone chose, and that can be one.
#[derive(Debug)]
pub struct Chosen(Typed);

impl Chosen {
    /// Takes the password over.
    ///
    /// # Errors
    ///
    /// If it is too short or too long.
    pub fn new(password: String) -> Result<Self, PasswordError> {
        let fits = check_password(&password);
        let typed = Typed(password.into_bytes());
        fits.map(|()| Self(typed))
    }

    /// Whether the same was typed again.
    pub(crate) fn is(&self, again: &Typed) -> bool {
        self.0.0 == again.0
    }
}

/// What is stored for a password: what Argon2id made of it, with the salt and the cost.
#[derive(Clone, PartialEq, Eq)]
pub struct Stored(String);

impl Stored {
    /// Takes over what was read from the database.
    #[must_use]
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Stored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Stored(..)")
    }
}

/// What came out of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// It is not the password.
    Wrong,
    /// It is.
    Right {
        /// What to store from now on, if it was stored at another cost than [`COST`].
        renewed: Option<Stored>,
    },
}

/// Too many are waiting already. Nothing was done, and the client can try again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many passwords are waiting to be checked")
    }
}

impl std::error::Error for Busy {}

type Job = Box<dyn FnOnce() + Send>;

/// Threads that hash and check passwords. There are only as many passwords at once as there are
/// threads, so that is how often the memory of one is taken.
pub struct Passwords {
    jobs: Option<SyncSender<Job>>,
    threads: Vec<JoinHandle<()>>,
    /// What a password is checked against if there is no such user.
    nobody: Arc<Stored>,
}

impl Passwords {
    /// Starts `threads` threads, for which up to `waiting` passwords can wait.
    ///
    /// # Errors
    ///
    /// If a thread does not start, or the hash function fails.
    pub fn new(threads: usize, waiting: usize) -> std::io::Result<Self> {
        let mut random = [0; 32];
        crypto::fill_random(&mut random).map_err(std::io::Error::other)?;
        let nobody = password::hash(&random, COST).map_err(std::io::Error::other)?;
        let (jobs, queue) = sync_channel(waiting);
        let queue = Arc::new(Mutex::new(queue));
        let mut passwords = Self {
            jobs: Some(jobs),
            threads: Vec::new(),
            nobody: Arc::new(Stored(nobody)),
        };
        for n in 0..threads.max(1) {
            let queue = Arc::clone(&queue);
            let thread = Builder::new().name(format!("password {n}"));
            passwords.threads.push(thread.spawn(move || work(&queue))?);
        }
        Ok(passwords)
    }

    /// Makes what is stored for a new password, and gives it to `done` on another thread.
    ///
    /// # Errors
    ///
    /// If too many wait. `done` is not called then.
    pub fn hash(
        &self,
        password: Chosen,
        done: impl FnOnce(Result<Stored, crypto::Error>) + Send + 'static,
    ) -> Result<(), Busy> {
        self.run(Box::new(move || {
            let result = password::hash(&password.0.0, COST);
            drop(password);
            done(result.map(Stored));
        }))
    }

    /// Checks a password against what is stored, and gives the result to `done` on another
    /// thread. If there is no such user, `stored` is `None`: the password is wrong then, after
    /// about as long as for a user whose password was stored at [`COST`].
    ///
    /// # Errors
    ///
    /// If too many wait. `done` is not called then.
    pub fn check(
        &self,
        stored: Option<Stored>,
        password: Typed,
        done: impl FnOnce(Result<Checked, crypto::Error>) + Send + 'static,
    ) -> Result<(), Busy> {
        let nobody = Arc::clone(&self.nobody);
        self.run(Box::new(move || {
            let against = stored.as_ref().unwrap_or(&nobody).as_str();
            let result = password::verify(against, &password.0, MOST).map(|right| {
                if !right || stored.is_none() {
                    return Checked::Wrong;
                }
                let mut renewed = None;
                if !password::is_made_with(against, COST) {
                    // If this fails, the password was still right. The next time will do.
                    renewed = password::hash(&password.0, COST).ok().map(Stored);
                }
                Checked::Right { renewed }
            });
            drop(password);
            done(result);
        }))
    }

    fn run(&self, job: Job) -> Result<(), Busy> {
        let jobs = self.jobs.as_ref().ok_or(Busy)?;
        jobs.try_send(job).map_err(|error| match error {
            TrySendError::Full(_) | TrySendError::Disconnected(_) => Busy,
        })
    }
}

/// Waits until those that wait are done.
impl Drop for Passwords {
    fn drop(&mut self) {
        self.jobs = None;
        for thread in self.threads.drain(..) {
            // A job may have held the last reference to this.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

impl fmt::Debug for Passwords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Passwords({} threads)", self.threads.len())
    }
}

fn work(queue: &Mutex<Receiver<Job>>) {
    loop {
        // One thread waits for a job and the others for the lock.
        let job = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(job) = job else { return };
        // A panic has been reported by then, and must not take the thread with it. In a build that
        // aborts, the program is gone anyway.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    const PATIENCE: Duration = Duration::from_secs(60);

    fn typed(text: &str) -> Typed {
        Typed::new(text.to_owned()).expect("not too long")
    }

    fn check(passwords: &Passwords, stored: Option<&Stored>, text: &str) -> Checked {
        let (done, result) = channel();
        let stored = stored.cloned();
        let send = move |checked| done.send(checked).expect("someone waits");
        passwords.check(stored, typed(text), send).expect("room");
        let checked = result.recv_timeout(PATIENCE).expect("a result");
        checked.expect("checked")
    }

    #[test]
    fn a_password_is_stored_and_checked() {
        // There is always one thread.
        let passwords = Passwords::new(0, 4).expect("threads");
        let (done, result) = channel();
        let send = move |stored| done.send(stored).expect("someone waits");
        let chosen = Chosen::new("doğru parola, uzun".to_owned()).expect("a password");
        passwords.hash(chosen, send).expect("room");
        let stored = result.recv_timeout(PATIENCE).expect("a result");
        let stored = stored.expect("a hash");
        let right = Checked::Right { renewed: None };
        assert_eq!(
            check(&passwords, Some(&stored), "doğru parola, uzun"),
            right
        );
        assert_eq!(
            check(&passwords, Some(&stored), "yanlış parola"),
            Checked::Wrong
        );
        assert_eq!(
            check(&passwords, None, "doğru parola, uzun"),
            Checked::Wrong
        );
    }

    #[test]
    fn another_cost_is_renewed_once_the_password_is_there() {
        let passwords = Passwords::new(1, 1).expect("threads");
        // Less than it costs today, and more.
        for (memory_kib, passes) in [(64, 1), (19 * 1024, 3)] {
            let old = Cost { memory_kib, passes };
            let stored = password::hash("eski parola".as_bytes(), old).expect("a hash");
            let stored = Stored::new(stored);
            assert_eq!(check(&passwords, Some(&stored), "başka"), Checked::Wrong);
            let checked = check(&passwords, Some(&stored), "eski parola");
            let Checked::Right { renewed: Some(new) } = checked else {
                panic!("not renewed");
            };
            assert!(password::is_made_with(new.as_str(), COST));
            let right = Checked::Right { renewed: None };
            assert_eq!(check(&passwords, Some(&new), "eski parola"), right);
        }
    }

    #[test]
    fn a_stored_text_that_makes_no_sense_is_not_a_wrong_password() {
        let passwords = Passwords::new(1, 1).expect("threads");
        let (done, result) = channel();
        let send = move |checked| done.send(checked).expect("someone waits");
        let stored = Some(Stored::new("x".to_owned()));
        passwords.check(stored, typed("x"), send).expect("room");
        let checked = result.recv_timeout(PATIENCE).expect("a result");
        assert_eq!(checked, Err(crypto::Error::InvalidArgument));
    }

    #[test]
    fn only_so_many_wait_and_a_panic_costs_no_thread() {
        let passwords = Passwords::new(1, 1).expect("threads");
        let (began, has_begun) = channel();
        let (go, wait) = channel::<()>();
        let block = move |_| {
            began.send(()).expect("someone waits");
            let _ = wait.recv_timeout(PATIENCE);
            panic!("on purpose");
        };
        passwords.check(None, typed("bir"), block).expect("room");
        has_begun.recv_timeout(PATIENCE).expect("begun");
        let (done, result) = channel();
        let send = move |checked| done.send(checked).expect("someone waits");
        passwords.check(None, typed("iki"), send).expect("room");
        let refused = passwords.check(None, typed("üç"), |_| panic!("not called"));
        assert_eq!(refused, Err(Busy));
        go.send(()).expect("it waits");
        let checked = result.recv_timeout(PATIENCE).expect("a result");
        assert_eq!(checked, Ok(Checked::Wrong));
        // Those that wait are still done.
        let (done, result) = channel();
        let send = move |checked| done.send(checked).expect("someone waits");
        passwords.check(None, typed("dört"), send).expect("room");
        drop(passwords);
        assert_eq!(result.try_recv(), Ok(Ok(Checked::Wrong)));
    }

    #[test]
    fn a_password_is_not_shown() {
        assert_eq!(format!("{:?}", typed("gizli")), "Typed(..)");
        let chosen = Chosen::new("gizli ama yeterince uzun".to_owned());
        assert_eq!(format!("{chosen:?}"), "Ok(Chosen(Typed(..)))");
        let stored = Stored::new("$argon2id$".to_owned());
        assert_eq!(format!("{stored:?}"), "Stored(..)");
    }

    #[test]
    fn a_password_that_cannot_be_one_costs_nothing() {
        let short = Chosen::new("on dört harf v".to_owned());
        assert_eq!(short.err(), Some(PasswordError::TooShort));
        let long = "x".repeat(LONGEST_PASSWORD + 1);
        assert_eq!(
            Chosen::new(long.clone()).err(),
            Some(PasswordError::TooLong)
        );
        assert_eq!(Typed::new(long).err(), Some(PasswordError::TooLong));
        // Who chose a shorter one under other rules can still sign in.
        assert!(Typed::new("kısa".to_owned()).is_ok());
    }

    #[test]
    fn a_job_can_hold_the_last_reference() {
        let passwords = Arc::new(Passwords::new(1, 1).expect("threads"));
        let (go, wait) = channel::<()>();
        let (done, ended) = channel();
        let last = Arc::clone(&passwords);
        let job = move |_| {
            let _ = wait.recv_timeout(PATIENCE);
            drop(last);
            done.send(()).expect("someone waits");
        };
        passwords.check(None, typed("bir"), job).expect("room");
        drop(passwords);
        go.send(()).expect("it waits");
        ended.recv_timeout(PATIENCE).expect("it ends");
    }
}
