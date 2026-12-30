//! A setting the program built on the engine gives once, at the start, for
//! the whole process: the folders to use, for one.

use std::sync::{PoisonError, RwLock};
#[cfg(test)]
use std::sync::{Mutex, MutexGuard};
#[cfg(test)]
use std::thread::ThreadId;

/// One such setting: a plain value that every thread sees.
///
/// Only in the engine's own tests, which share one process, does a test have
/// to `hold` it first, and is then the only one to see what it gave.
pub(crate) struct Given<T> {
    value: RwLock<Option<T>>,
    /// Lets one test at a time hold the setting.
    #[cfg(test)]
    alone: Mutex<()>,
    /// The thread of the test that holds it.
    #[cfg(test)]
    holder: Mutex<Option<ThreadId>>,
}

impl<T: Clone> Given<T> {
    pub(crate) const fn new() -> Self {
        Self {
            value: RwLock::new(None),
            #[cfg(test)]
            alone: Mutex::new(()),
            #[cfg(test)]
            holder: Mutex::new(None),
        }
    }

    pub(crate) fn set(&self, value: T) {
        *self.value.write().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }

    /// What was given, if anything was.
    pub(crate) fn get(&self) -> Option<T> {
        // What a test gives must not change anything for the tests beside it.
        #[cfg(test)]
        if *self.holder.lock().unwrap_or_else(PoisonError::into_inner) != Some(std::thread::current().id()) {
            return None;
        }
        self.value.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Lets one test at a time give this setting, seen by its own thread
    /// alone, so that the tests running beside it keep what they had. What was
    /// given before is put back when the answer is dropped. A test that holds
    /// several takes them in the order folders, device, client, as any other
    /// that does, or the two could wait for each other for ever.
    #[cfg(test)]
    pub(crate) fn hold(&self) -> Held<'_, T> {
        let alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.value.read().unwrap_or_else(PoisonError::into_inner).clone();
        *self.holder.lock().unwrap_or_else(PoisonError::into_inner) = Some(std::thread::current().id());
        Held { given: self, before, _alone: alone }
    }
}

/// A setting while a test holds it.
#[cfg(test)]
pub(crate) struct Held<'a, T> {
    given: &'a Given<T>,
    before: Option<T>,
    _alone: MutexGuard<'a, ()>,
}

#[cfg(test)]
impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        *self.given.value.write().unwrap_or_else(PoisonError::into_inner) = self.before.take();
        *self.given.holder.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_test_gives_is_its_own_and_goes_with_it() {
        static SETTING: Given<u32> = Given::new();
        let held = SETTING.hold();
        assert_eq!(SETTING.get(), None);
        SETTING.set(7);
        assert_eq!(SETTING.get(), Some(7));
        assert_eq!(std::thread::spawn(|| SETTING.get()).join().unwrap(), None, "a test beside this one");
        drop(held);
        assert_eq!(SETTING.get(), None);
        let _held = SETTING.hold();
        assert_eq!(SETTING.get(), None, "nothing is left for the next");
    }
}
