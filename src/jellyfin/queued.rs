//! What must not get lost when the program ends.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How much of it is still to be done.
#[derive(Default)]
pub(crate) struct Queued {
    left: Mutex<usize>,
    done: Condvar,
}

/// One piece of it, until this is dropped.
pub(crate) struct Piece(Arc<Queued>);

impl Queued {
    fn left(&self) -> MutexGuard<'_, usize> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn piece(self: &Arc<Self>) -> Piece {
        *self.left() += 1;
        Piece(self.clone())
    }

    /// Holds up the thread until all is done, at most so long. False: something is not.
    pub fn wait(&self, limit: Duration) -> bool {
        let left = self.done.wait_timeout_while(self.left(), limit, |left| *left > 0);
        *left.unwrap_or_else(PoisonError::into_inner).0 == 0
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        *self.0.left() -= 1;
        self.0.done.notify_all();
    }
}
