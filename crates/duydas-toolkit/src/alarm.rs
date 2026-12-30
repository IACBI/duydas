//! Wakes the window's loop at a time, for the next frame of something that moves.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Waiting for a condition ends up to 16 ms late on Windows, which would be seen in what moves. The last
/// part is slept, which is exact there, and cannot be ended early.
const SLEPT: Duration = Duration::from_millis(50);
/// The loop may have too much to do to be woken.
const AGAIN: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
struct State {
    at: Option<Instant>,
    is_over: bool,
    /// A time was set, or called off, since it last began to wake.
    is_set: bool,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    news: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, wake: &dyn Fn() -> bool) {
        let mut state = self.lock();
        while !state.is_over {
            let left = state
                .at
                .map(|at| at.saturating_duration_since(Instant::now()));
            state = match left {
                None => self
                    .news
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(Duration::ZERO) => {
                    state.at = None;
                    state.is_set = false;
                    drop(state);
                    let is_heard = wake();
                    let mut state = self.lock();
                    if !is_heard && !state.is_set {
                        state.at = Some(Instant::now() + AGAIN);
                    }
                    state
                }
                Some(left) if left <= SLEPT => {
                    drop(state);
                    thread::sleep(left);
                    self.lock()
                }
                Some(left) => {
                    let waited = self.news.wait_timeout(state, left - SLEPT);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }
}

/// One time at which to wake. Its thread begins with the first one, only waits while there is none, and
/// ends within [`SLEPT`] after this is gone.
#[derive(Debug, Default)]
pub(crate) struct Alarm {
    shared: Option<Arc<Shared>>,
}

impl Alarm {
    /// Wakes with `wake` at this time, in place of the one before, or up to [`SLEPT`] later if that one was
    /// as near. With none there is nothing to wake for. The first `wake` is the one that is kept, and says
    /// whether anybody heard it.
    pub(crate) fn set(
        &mut self,
        at: Option<Instant>,
        wake: impl FnOnce() -> Box<dyn Fn() -> bool + Send>,
    ) {
        if self.shared.is_none() && at.is_some() {
            let shared = Arc::new(Shared::default());
            let (its, wake) = (Arc::clone(&shared), wake());
            let thread = thread::Builder::new().name("duydas-alarm".to_owned());
            // Without it nothing moves by itself, and all else goes on.
            if thread.spawn(move || its.run(&*wake)).is_ok() {
                self.shared = Some(shared);
            }
        }
        if let Some(shared) = &self.shared {
            let mut state = shared.lock();
            state.is_set = true;
            let before = std::mem::replace(&mut state.at, at);
            drop(state);
            if before != at {
                shared.news.notify_one();
            }
        }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.lock().is_over = true;
            shared.news.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    fn ringing() -> (
        Alarm,
        mpsc::Receiver<Instant>,
        impl Fn() -> Box<dyn Fn() -> bool + Send>,
    ) {
        let (tell, heard) = mpsc::channel();
        let wake = move || {
            let tell = tell.clone();
            Box::new(move || tell.send(Instant::now()).is_ok()) as Box<dyn Fn() -> bool + Send>
        };
        (Alarm::default(), heard, wake)
    }

    #[test]
    fn it_wakes_once_and_not_before_its_time() {
        let (mut alarm, heard, wake) = ringing();
        for wait in [0, 20, 80] {
            let at = Instant::now() + Duration::from_millis(wait);
            alarm.set(Some(at), &wake);
            assert!(heard.recv_timeout(LONG).expect("a wake") >= at);
        }
        let more = heard.recv_timeout(Duration::from_millis(50));
        assert_eq!(more, Err(mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn a_new_time_takes_the_place_of_the_one_before() {
        let (mut alarm, heard, wake) = ringing();
        alarm.set(None, &wake);
        assert!(alarm.shared.is_none());
        alarm.set(Some(Instant::now() + LONG), &wake);
        alarm.set(Some(Instant::now()), &wake);
        heard.recv_timeout(LONG / 2).expect("the earlier one");
        alarm.set(Some(Instant::now() + Duration::from_millis(200)), &wake);
        alarm.set(None, &wake);
        let none = heard.recv_timeout(Duration::from_millis(300));
        assert_eq!(none, Err(mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn it_wakes_again_if_nobody_heard() {
        let (tell, heard) = mpsc::channel();
        let mut alarm = Alarm::default();
        alarm.set(Some(Instant::now()), || {
            let calls = std::cell::Cell::new(0);
            Box::new(move || {
                calls.set(calls.get() + 1);
                let _ = tell.send(calls.get());
                calls.get() == 2
            })
        });
        let calls = [(); 2].map(|()| heard.recv_timeout(LONG).expect("a wake"));
        assert_eq!(calls, [1, 2]);
        let more = heard.recv_timeout(AGAIN * 3);
        assert_eq!(more, Err(mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn one_that_is_called_off_while_it_wakes_stays_so() {
        let (tell, heard) = mpsc::channel();
        let (go_on, wait) = mpsc::channel::<()>();
        let mut alarm = Alarm::default();
        alarm.set(Some(Instant::now()), || {
            Box::new(move || {
                let _ = tell.send(());
                let _ = wait.recv();
                false
            })
        });
        heard.recv_timeout(LONG).expect("a wake");
        alarm.set(None, || unreachable!("it has one"));
        go_on.send(()).expect("the thread");
        let more = heard.recv_timeout(AGAIN * 3);
        assert_eq!(more, Err(mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn its_thread_ends_with_it() {
        let (mut alarm, heard, wake) = ringing();
        alarm.set(Some(Instant::now() + LONG), &wake);
        drop((alarm, wake));
        // Whoever would tell it is gone.
        let end = heard.recv_timeout(LONG / 2);
        assert_eq!(end, Err(mpsc::RecvTimeoutError::Disconnected));
    }
}
