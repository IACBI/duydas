//! How often someone may do something.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// How many are kept before the first look for those that can be forgotten.
const FEW: usize = 1024;

/// Lets each key do something `burst` times at once, and then once in each `each`.
///
/// For each key there is one time: until when it has used up what it may do. Keys can come from
/// strangers, so there are at most `most` of them. If there are more, those are forgotten that did
/// the least. So whoever brings many keys does not free one that did much.
#[derive(Debug)]
pub(crate) struct Limit<K> {
    burst: u32,
    each: Duration,
    most: usize,
    until: HashMap<K, Instant>,
    sweep_at: usize,
}

impl<K: Clone + Eq + Hash> Limit<K> {
    pub(crate) fn new(burst: u32, each: Duration, most: usize) -> Self {
        Self {
            burst,
            each,
            // One has to stay when some are forgotten.
            most: most.max(2),
            until: HashMap::new(),
            sweep_at: FEW.min(most),
        }
    }

    /// How long the key has to wait before it may do something, if it has to.
    pub(crate) fn wait(&self, key: &K, now: Instant) -> Option<Duration> {
        let ahead = self.until.get(key)?.saturating_duration_since(now);
        let most = self.each * (self.burst - 1);
        (ahead > most).then(|| ahead - most)
    }

    /// Takes one off what the key may do. If that is used up, says how long to wait, and takes
    /// nothing.
    pub(crate) fn take(&mut self, key: K, now: Instant) -> Option<Duration> {
        let wait = self.wait(&key, now);
        if wait.is_some() {
            return wait;
        }
        let until = self.until.get(&key).copied().unwrap_or(now).max(now);
        if self.until.len() >= self.sweep_at && !self.until.contains_key(&key) {
            self.sweep(now);
        }
        self.until.insert(key, until + self.each);
        None
    }

    /// Gives one back that was [taken](Self::take).
    pub(crate) fn give_back(&mut self, key: &K) {
        if let Some(until) = self.until.get_mut(key)
            && let Some(before) = until.checked_sub(self.each)
        {
            *until = before;
        }
    }

    /// Forgets those that may do everything again, and if that is not enough, a quarter of the
    /// others. So this is not needed again for the next key.
    fn sweep(&mut self, now: Instant) {
        self.until.retain(|_, until| *until > now);
        if self.until.len() >= self.most {
            let mut all: Vec<(Instant, K)> =
                self.until.iter().map(|(k, u)| (*u, k.clone())).collect();
            let some = (all.len() / 4).clamp(1, all.len() - 1);
            all.select_nth_unstable_by_key(some, |(until, _)| *until);
            for (_, key) in &all[..some] {
                self.until.remove(key);
            }
        }
        self.sweep_at = (self.until.len() * 2).clamp(FEW.min(self.most), self.most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EACH: Duration = Duration::from_millis(200);

    #[test]
    fn so_many_at_once_and_then_one_after_the_other() {
        let now = Instant::now();
        let mut limit = Limit::new(3, EACH, 100);
        for _ in 0..3 {
            assert_eq!(limit.take(1, now), None);
        }
        assert_eq!(limit.take(1, now), Some(EACH));
        assert_eq!(limit.take(1, now + EACH / 2), Some(EACH / 2));
        // Asking too early costs nothing.
        assert_eq!(limit.take(1, now + EACH), None);
        assert_eq!(limit.take(1, now + EACH), Some(EACH));
        assert_eq!(limit.take(2, now + EACH), None);
        // Much later, it is as many as at first and not more.
        let later = now + EACH * 100;
        for _ in 0..3 {
            assert_eq!(limit.take(1, later), None);
        }
        assert!(limit.take(1, later).is_some());
    }

    #[test]
    fn what_is_given_back_can_be_taken_again() {
        let now = Instant::now();
        let mut limit = Limit::new(2, EACH, 100);
        assert_eq!(limit.wait(&1, now), None);
        for _ in 0..10 {
            assert_eq!(limit.take(1, now), None);
            limit.give_back(&1);
        }
        assert_eq!(limit.take(1, now), None);
        assert_eq!(limit.take(1, now), None);
        assert_eq!(limit.wait(&1, now), Some(EACH));
        // What was never taken gives nobody more.
        limit.give_back(&2);
        let later = now + EACH * 10;
        limit.give_back(&1);
        assert_eq!(limit.take(1, later), None);
        assert_eq!(limit.take(1, later), None);
        assert!(limit.take(1, later).is_some());
    }

    /// What one has used up is kept while others come and go, and those are forgotten.
    #[test]
    fn those_that_come_and_go_take_no_room() {
        let mut now = Instant::now();
        let mut limit = Limit::new(20, EACH, 1_000_000);
        for _ in 0..20 {
            assert_eq!(limit.take(0, now), None);
        }
        for key in 1..=5000 {
            assert_eq!(limit.take(key, now), None);
        }
        assert!(limit.take(0, now).is_some());
        now += EACH * 100;
        for key in 10_000..30_000 {
            limit.take(key, now);
            now += EACH / 100;
        }
        assert!(limit.until.len() <= 2 * FEW, "{}", limit.until.len());
    }

    /// Someone brings as many keys as they like.
    #[test]
    fn a_flood_of_keys_frees_nobody_who_did_much() {
        let now = Instant::now();
        let mut limit = Limit::new(5, EACH, 64);
        for _ in 0..5 {
            assert_eq!(limit.take(0, now), None);
        }
        for key in 1..10_000 {
            assert_eq!(limit.take(key, now), None);
            assert!(limit.until.len() <= 64);
        }
        assert_eq!(limit.take(0, now), Some(EACH));
    }

    #[test]
    fn the_smallest_one_works() {
        let now = Instant::now();
        let mut limit = Limit::new(1, EACH, 0);
        for key in 0..10 {
            assert_eq!(limit.take(key, now), None);
            assert_eq!(limit.take(key, now), Some(EACH));
            assert!(limit.until.len() <= 2);
        }
    }
}
