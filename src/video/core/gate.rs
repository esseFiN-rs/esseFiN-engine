//! mpv waits in its `on_load` hook until there is a place to draw the file.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// mpv goes on by itself after this time, whatever holds the gate.
pub const LIMIT: Duration = Duration::from_secs(8);

struct Hook {
    go_on: RefCell<Option<Box<dyn FnOnce()>>>,
    open: Arc<AtomicBool>,
    /// A time was given with [`LoadGate::release_after`]: the limit does not count any more.
    timed: Cell<bool>,
}

impl Hook {
    fn open(&self) {
        let f = self.go_on.borrow_mut().take();
        if let Some(f) = f {
            self.open.store(true, Ordering::SeqCst);
            f();
        }
    }
}

/// Continues mpv's load when dropped or released, so that no way out of a function can leave a black player.
/// Continues by itself after [`LIMIT`].
pub struct LoadGate(Option<Rc<Hook>>);

impl LoadGate {
    pub fn new(go_on: impl FnOnce() + 'static) -> Self {
        let hook = Rc::new(Hook { go_on: RefCell::new(Some(Box::new(go_on))), open: Arc::default(), timed: Cell::new(false) });
        let weak = Rc::downgrade(&hook);
        super::later(LIMIT, move || {
            if let Some(h) = weak.upgrade().filter(|h| !h.timed.get() && !h.open.load(Ordering::SeqCst)) {
                log::warn!("video: no place to draw after {} s; the file loads now", LIMIT.as_secs());
                h.open();
            }
        })
        .let_go();
        Self(Some(hook))
    }

    #[cfg(test)]
    pub fn release(self) {}

    pub fn release_after(mut self, d: Duration) {
        let Some(h) = self.0.take() else { return };
        if d.is_zero() {
            h.open();
        } else {
            h.timed.set(true);
            super::later(d, move || h.open()).let_go();
        }
    }

    /// Set once mpv goes on. Can be asked on another thread.
    pub fn opened(&self) -> Arc<AtomicBool> {
        self.0.as_ref().map(|h| h.open.clone()).unwrap_or_default()
    }

    /// mpv went on already: the video was left, another one is about to load, or the limit was reached.
    pub fn is_open(&self) -> bool {
        self.opened().load(Ordering::SeqCst)
    }

    pub fn held(&self) -> Held {
        Held(self.0.as_ref().map(Rc::downgrade).unwrap_or_default())
    }
}

impl Drop for LoadGate {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.open();
        }
    }
}

/// The player's own hand on the gate: a stop or another load must not wait for it.
#[derive(Clone, Default)]
pub struct Held(Weak<Hook>);

impl Held {
    pub fn open(&self) {
        if let Some(h) = self.0.upgrade() {
            h.open();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> (LoadGate, Rc<Cell<u32>>) {
        let n = Rc::new(Cell::new(0));
        let c = n.clone();
        (LoadGate::new(move || c.set(c.get() + 1)), n)
    }

    async fn pass(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn mpv_always_goes_on_and_only_once() {
        tokio::task::LocalSet::new().run_until(goes_on()).await;
    }

    async fn goes_on() {
        // Released and dropped.
        let (g, n) = gate();
        g.release();
        assert_eq!(n.get(), 1);
        let (g, n) = gate();
        let opened = g.opened();
        drop(g);
        assert_eq!((n.get(), opened.load(Ordering::SeqCst)), (1, true));
        // After a time, also one beyond the limit.
        let (g, n) = gate();
        g.release_after(Duration::from_secs(10));
        pass(8_100).await;
        assert_eq!(n.get(), 0);
        pass(2_000).await;
        assert_eq!(n.get(), 1);
        // Never released.
        let (g, n) = gate();
        pass(7_900).await;
        assert_eq!((n.get(), g.is_open()), (0, false));
        pass(200).await;
        assert_eq!((n.get(), g.is_open()), (1, true));
        drop(g);
        assert_eq!(n.get(), 1);
        // A stop during the wait.
        let (g, n) = gate();
        let held = g.held();
        g.release_after(Duration::from_secs(3));
        held.open();
        assert_eq!(n.get(), 1);
        pass(3_100).await;
        held.open();
        assert_eq!(n.get(), 1);
    }
}
