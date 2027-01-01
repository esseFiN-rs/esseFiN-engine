//! Of what somebody asks for one after the other, the last thing counts: the server may answer the
//! first click after the second, or after a stop.

use super::{Manager, PlaybackEvent};

impl Manager {
    /// Something is asked for by hand: a play before it that has not its items yet ends quietly.
    /// With the number it can ask [`Self::is_last`].
    pub fn ask(&self) -> u64 {
        let (asked, waited) = {
            let mut i = self.inner.borrow_mut();
            i.asked += 1;
            i.expanding = false;
            (i.asked, std::mem::take(&mut i.waited_for))
        };
        if waited {
            self.emit(PlaybackEvent::Loading(false));
        }
        asked
    }

    /// The same for something to play. `waited_for`: whoever clicked is told that it is on its way.
    pub fn ask_to_play(&self, waited_for: bool) -> u64 {
        let asked = self.ask();
        {
            let mut i = self.inner.borrow_mut();
            (i.expanding, i.waited_for) = (true, waited_for);
        }
        if waited_for {
            self.emit(PlaybackEvent::Loading(true));
        }
        asked
    }

    /// Nothing else was asked for since.
    pub fn is_last(&self, asked: u64) -> bool {
        self.inner.borrow().asked == asked
    }

    /// The server is still asked what to play.
    pub fn is_asking(&self) -> bool {
        self.inner.borrow().expanding
    }

    /// The last play is there, or it failed. (Not when what played before does something.)
    pub(super) fn arrived(&self) {
        let waited = {
            let mut i = self.inner.borrow_mut();
            !i.expanding && std::mem::take(&mut i.waited_for)
        };
        if waited {
            self.emit(PlaybackEvent::Loading(false));
        }
    }

    /// Nothing comes of the last play.
    pub fn nothing_comes(&self) {
        self.inner.borrow_mut().expanding = false;
        self.arrived();
    }
}
