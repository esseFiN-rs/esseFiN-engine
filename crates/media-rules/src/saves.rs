//! What is still to be saved, for pages that save by themselves
//! (docs/superpowers/specs/2026-12-26-ui-audit.md, item 9).
//!
//! One save runs at a time, whatever it belongs to: two pages write into the same record on the
//! server. A change during a save waits and one more save follows. What failed is kept until it
//! is tried again.

/// `before` is what was there before the user's first change that is not saved yet, `now` what is
/// to be saved. Both are copies: nothing is read from the page later.
#[derive(Clone, Debug, PartialEq)]
pub struct Job<K, V> {
    pub key: K,
    pub before: V,
    pub now: V,
}

#[derive(Debug)]
pub struct Saves<K, V> {
    waiting: Vec<Job<K, V>>,
    running: Option<Job<K, V>>,
    failed: Vec<Job<K, V>>,
    /// The running save belongs to a user who has signed out: how it ends is of no interest.
    dropped: bool,
}

impl<K, V> Default for Saves<K, V> {
    fn default() -> Self {
        Saves { waiting: Vec::new(), running: None, failed: Vec::new(), dropped: false }
    }
}

fn take<K: PartialEq, V>(list: &mut Vec<Job<K, V>>, key: &K) -> Option<Job<K, V>> {
    list.iter().position(|j| j.key == *key).map(|i| list.remove(i))
}

impl<K: Clone + PartialEq, V: Clone> Saves<K, V> {
    /// A change to be saved. It replaces an older one of the same key, whose `before` stays.
    pub fn put(&mut self, mut job: Job<K, V>) {
        if let Some(old) = take(&mut self.failed, &job.key) {
            job.before = old.before;
        }
        if let Some(old) = self.waiting.iter_mut().find(|j| j.key == job.key) {
            old.now = job.now;
        } else {
            self.waiting.push(job);
        }
    }

    /// The next save, unless one is running.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Job<K, V>> {
        if self.running.is_some() || self.waiting.is_empty() {
            return None;
        }
        self.running = Some(self.waiting.remove(0));
        self.running.clone()
    }

    /// The running save is over. True when the user is to be told that it failed; not when one
    /// more save of the same page follows, which takes its changes along.
    pub fn done(&mut self, ok: bool) -> bool {
        let dropped = std::mem::take(&mut self.dropped);
        let Some(job) = self.running.take().filter(|_| !ok && !dropped) else { return false };
        if let Some(w) = self.waiting.iter_mut().find(|w| w.key == job.key) {
            w.before = job.before;
            return false;
        }
        self.failed.push(job);
        true
    }

    /// What failed waits again.
    pub fn retry(&mut self) {
        for job in std::mem::take(&mut self.failed) {
            self.waiting.push(job);
        }
    }

    /// The changes of `key` that the server may not have yet.
    pub fn unsaved(&self, key: &K) -> Option<Job<K, V>> {
        let of = |j: &&Job<K, V>| j.key == *key;
        let running = self.running.iter().filter(|_| !self.dropped).find(of);
        let later = self.waiting.iter().find(of).or_else(|| self.failed.iter().find(of));
        match (running, later) {
            (Some(r), Some(l)) => Some(Job { before: r.before.clone(), ..l.clone() }),
            (r, l) => r.or(l).cloned(),
        }
    }

    /// Nothing waits and nothing runs (what failed does not count).
    pub fn is_idle(&self) -> bool {
        self.running.is_none() && self.waiting.is_empty()
    }

    pub fn has_failed(&self) -> bool {
        !self.failed.is_empty()
    }

    /// Everything is dropped (sign-out). A save that runs ends, but it is never tried again.
    pub fn forget(&mut self) {
        self.waiting.clear();
        self.failed.clear();
        self.dropped = self.running.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: char, before: i32, now: i32) -> Job<char, i32> {
        Job { key, before, now }
    }

    #[test]
    fn one_save_runs_and_one_more_follows() {
        let mut s = Saves::default();
        s.put(job('a', 0, 1));
        assert_eq!(s.next(), Some(job('a', 0, 1)));
        // Two changes while it runs, and another page: nothing overlaps.
        s.put(job('a', 1, 2));
        s.put(job('a', 2, 3));
        s.put(job('b', 0, 9));
        assert_eq!(s.next(), None);
        assert_eq!(s.unsaved(&'a'), Some(job('a', 0, 3)));
        assert!(!s.done(true));
        assert_eq!(s.next(), Some(job('a', 1, 3)));
        assert!(!s.done(true));
        assert_eq!(s.next(), Some(job('b', 0, 9)));
        assert!(!s.is_idle());
        assert!(!s.done(true));
        assert!(s.is_idle() && s.unsaved(&'a').is_none());
    }

    #[test]
    fn what_failed_is_kept_and_goes_along_with_the_next_change() {
        let mut s = Saves::default();
        s.put(job('a', 0, 1));
        s.next();
        assert!(s.done(false), "the user is told");
        assert!(s.is_idle() && s.has_failed());
        assert_eq!(s.unsaved(&'a'), Some(job('a', 0, 1)));
        s.put(job('a', 1, 2));
        assert!(!s.has_failed());
        assert_eq!(s.next(), Some(job('a', 0, 2)));
        // A change came in while this one failed: the next save takes both along.
        s.put(job('a', 2, 3));
        assert!(!s.done(false));
        assert_eq!(s.next(), Some(job('a', 0, 3)));
        assert!(s.done(false));
        s.retry();
        assert_eq!(s.next(), Some(job('a', 0, 3)));
        assert!(!s.done(true) && !s.has_failed());
    }

    #[test]
    fn sign_out_drops_what_waits() {
        let mut s = Saves::default();
        s.put(job('a', 0, 1));
        s.next();
        s.put(job('b', 0, 1));
        s.forget();
        assert_eq!(s.unsaved(&'b'), None);
        assert!(!s.is_idle(), "the running one ends");
        s.done(true);
        assert!(s.is_idle());
    }

    #[test]
    fn a_save_that_fails_after_the_sign_out_is_gone() {
        // The session ended during the save, and the save fails for the same reason.
        let mut s = Saves::default();
        s.put(job('a', 0, 1));
        s.next();
        s.forget();
        assert_eq!(s.unsaved(&'a'), None, "the next user does not see it");
        // The next user changes the same page meanwhile: nothing of the old change goes along.
        s.put(job('a', 5, 6));
        assert!(!s.done(false), "nobody is told");
        assert!(!s.has_failed());
        s.retry();
        assert_eq!(s.next(), Some(job('a', 5, 6)));
        // From here on failures count again.
        assert!(s.done(false) && s.has_failed());
    }
}
