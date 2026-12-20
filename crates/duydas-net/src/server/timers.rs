//! When each connection is to be seen to again.

use std::collections::BTreeSet;
use std::time::Instant;

/// Whose time it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    /// The service's, which it set itself.
    Service,
    /// The loop's own, against peers that do not take what they are sent.
    Guard,
}

/// The times that are set, the next one first. Each connection has at most one of each kind,
/// and keeps it, so that it can be taken out again.
#[derive(Debug, Default)]
pub(super) struct Timers(BTreeSet<(Instant, usize, Kind)>);

impl Timers {
    /// Replaces `current`, which is what is set for this connection and kind.
    pub(super) fn set(
        &mut self,
        id: usize,
        kind: Kind,
        current: &mut Option<Instant>,
        at: Option<Instant>,
    ) {
        if *current == at {
            return;
        }
        if let Some(old) = *current {
            self.0.remove(&(old, id, kind));
        }
        if let Some(at) = at {
            self.0.insert((at, id, kind));
        }
        *current = at;
    }

    pub(super) fn next(&self) -> Option<Instant> {
        self.0.first().map(|&(at, ..)| at)
    }

    /// Takes out what is due by `now`, into `due`.
    pub(super) fn take_due(&mut self, now: Instant, due: &mut Vec<(Instant, usize, Kind)>) {
        while let Some(first) = self.0.first().copied().filter(|&(at, ..)| at <= now) {
            self.0.remove(&first);
            due.push(first);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn what_is_due_comes_in_order_and_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut timers = Timers::default();
        let (mut a, mut b, mut guard) = (None, None, None);
        timers.set(1, Kind::Service, &mut a, Some(at(30)));
        timers.set(2, Kind::Service, &mut b, Some(at(10)));
        timers.set(1, Kind::Guard, &mut guard, Some(at(20)));
        assert_eq!(timers.next(), Some(at(10)));
        let mut due = Vec::new();
        timers.take_due(at(9), &mut due);
        assert!(due.is_empty());
        timers.take_due(at(20), &mut due);
        assert_eq!(due, [(at(10), 2, Kind::Service), (at(20), 1, Kind::Guard)]);
        due.clear();
        timers.take_due(at(29), &mut due);
        assert!(due.is_empty());
        assert_eq!(timers.next(), Some(at(30)));
    }

    #[test]
    fn a_time_that_is_changed_leaves_nothing_behind() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut timers = Timers::default();
        let mut current = None;
        for ms in [50, 10, 90, 90, 40] {
            timers.set(1, Kind::Service, &mut current, Some(at(ms)));
            assert_eq!(timers.next(), Some(at(ms)));
            assert_eq!(timers.0.len(), 1);
        }
        timers.set(1, Kind::Service, &mut current, None);
        assert_eq!((timers.next(), current), (None, None));
    }
}
