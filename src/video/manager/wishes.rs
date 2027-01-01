//! Of what somebody asks for one after the other, the last thing counts: the server may answer the
//! first click after the second, or after a stop.

use tokio::time::sleep;

use super::{LOOK_AGAIN, Manager, PlaybackEvent};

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

    /// What was asked for last is taken back, if it has not come yet: its items are still asked for,
    /// or its first picture is, also of one that failed and may be tried again. What plays goes on, and so do the way through its queue, another
    /// stream of it, and what a group starts.
    pub fn take_back(&self) {
        let (asking, comes) = {
            let i = self.inner.borrow();
            (i.expanding, i.clicked && (i.start.on || i.failure.is_some() || i.now.is_some() && !i.began))
        };
        if comes {
            // (What played before made room for it already.)
            self.stop();
        } else if asking {
            let asked = self.ask();
            self.inner.borrow_mut().taken_back = asked;
        }
    }

    /// What was clicked is a group's from now on, or makes room for it: nobody here takes it back.
    pub fn group_takes(&self) {
        self.inner.borrow_mut().clicked = false;
    }

    /// The last wish was taken back, and nothing was asked for since.
    pub(super) fn is_taken_back(&self) -> bool {
        let i = self.inner.borrow();
        i.asked == i.taken_back
    }

    /// Nothing else was asked for since.
    pub fn is_last(&self, asked: u64) -> bool {
        self.inner.borrow().asked == asked
    }

    /// Over when something else is asked for.
    pub async fn overtaken(&self, asked: u64) {
        while self.is_last(asked) {
            sleep(LOOK_AGAIN).await;
        }
    }

    /// The server is still asked what to play.
    pub fn is_asking(&self) -> bool {
        self.inner.borrow().expanding
    }

    /// The last play is there, or it failed. (Not when what played before does something.)
    pub fn arrived(&self) {
        let waited = {
            let mut i = self.inner.borrow_mut();
            !i.expanding && std::mem::take(&mut i.waited_for)
        };
        if waited {
            self.emit(PlaybackEvent::Loading(false));
        }
    }

    /// It is known what the last play is: from here on it arrives, or fails, by itself.
    pub fn is_known(&self) {
        self.inner.borrow_mut().expanding = false;
    }

    /// Nothing comes of the last play.
    pub fn nothing_comes(&self) {
        self.is_known();
        self.arrived();
    }
}
