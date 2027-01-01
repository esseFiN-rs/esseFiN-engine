//! Questions of the player, and what it asks when a video stopped with an error. The queue waits
//! until the video is tried again or given up; `media_rules::retry` decides what is offered.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use media_rules::retry::{Cause, Failures, Offer, Server, offer};

use super::desk::Desk;
use super::info;
use super::snapshot::{Asks, Question};

/// How long the server has to answer, and the time between two questions.
const PING: Duration = Duration::from_secs(4);
const PING_EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct State {
    /// Counts up whenever a question is over: what still runs for an older one ends.
    round: Cell<u64>,
    failures: RefCell<Failures>,
    /// The message that is up is the end of the playback, not of a request beside it.
    pub(super) over: Cell<bool>,
}

impl Desk {
    fn next_round(&self) -> u64 {
        self.failed.round.set(self.failed.round.get() + 1);
        self.failed.round.get()
    }

    /// A question takes the place of the one before.
    pub(super) fn ask(&self, q: Question) {
        let id = self.next_round();
        self.show(|s| s.question = Some(Arc::new(Question { id, ..q })));
    }

    /// Something plays (or the player closed): no question any more. (That about still watching
    /// goes with its answer: it holds the start back.)
    pub(super) fn dismiss(&self) {
        if self.shown(|s| s.question.as_ref().is_some_and(|q| q.asks == Asks::StillWatching)) {
            self.ctx.playback.still_watching(false);
        }
        self.next_round();
        self.show(|s| s.question = None);
    }

    /// The user answers question `id`.
    pub fn answer(self: &Rc<Self>, id: u64, yes: bool) {
        let Some(q) = self.shown(|s| s.question.clone()).filter(|q| q.id == id) else { return };
        self.next_round();
        self.show(|s| s.question = None);
        let pb = &self.ctx.playback;
        match (q.asks, pb.last_failure()) {
            (Asks::StillWatching, _) => {
                pb.still_watching(yes);
                if !yes {
                    self.close();
                }
            }
            // (Something else may play by now.)
            (Asks::Nothing, _) => {
                if self.failed.over.get() && self.now().is_none() && !pb.is_starting() {
                    self.close();
                    // (The message may have taken the place of a question about a video that failed.)
                    pb.give_up();
                }
            }
            (Asks::Convert, Some(f)) if yes => {
                pb.ask();
                info::tried_again(self);
                pb.try_converted(f);
            }
            (_, Some(f)) if yes => {
                pb.ask();
                info::tried_again(self);
                pb.try_again(f);
            }
            (_, Some(_)) => {
                self.close();
                pb.give_up();
            }
            (_, None) => {}
        }
    }

    pub(super) fn ask_after_failure(self: &Rc<Self>, reason: &str, cause: Cause, convertible: bool, server: bool) {
        self.dismiss();
        if self.ended_with_its_place() {
            return self.go_on();
        }
        let round = self.failed.round.get();
        let repeated = self.failed.failures.borrow_mut().count(Instant::now());
        let (d, reason) = (self.clone(), reason.to_owned());
        tokio::task::spawn_local(async move {
            let answer = if !server || d.server_answers().await { Server::Answers } else { Server::Silent };
            if !d.still_open(round) {
                return;
            }
            let what = offer(answer, cause, repeated, convertible);
            log::info!("playback failed: server {answer:?}, {}{what:?}", if repeated { "again, " } else { "" });
            let (asks, title, text, yes) = match what {
                Offer::GoOn => return d.go_on(),
                Offer::Convert => (Asks::Convert, None, "PlaybackConvertQuestion", "PlaybackConvert"),
                Offer::Wait => (Asks::ServerAway, Some("PlaybackStopped"), "PlaybackWaitingForServer", "Retry"),
                Offer::Again => (Asks::TryAgain, Some("PlaybackStopped"), reason.as_str(), "Retry"),
            };
            d.ask(Question { id: 0, asks, title: title.map(|k| d.tr(k)), text: d.tr(text), yes: d.tr(yes), no: Some(d.tr("ButtonBack")) });
            if what == Offer::Wait {
                d.wait_for_server().await;
            }
        });
    }

    /// Asks the server until it answers, then goes on.
    async fn wait_for_server(&self) {
        let round = self.failed.round.get();
        loop {
            tokio::time::sleep(PING_EVERY).await;
            if !self.still_open(round) {
                return;
            }
            if self.server_answers().await && self.still_open(round) {
                self.dismiss();
                return self.go_on();
            }
        }
    }

    fn still_open(&self, round: u64) -> bool {
        self.failed.round.get() == round && self.ctx.playback.last_failure().is_some()
    }

    fn go_on(&self) {
        self.failed.failures.borrow_mut().went_on(Instant::now());
        if let Some(f) = self.ctx.playback.last_failure() {
            info::tried_again(self);
            self.ctx.playback.try_again(f);
        }
    }

    /// (One that still starts answers with an error.)
    async fn server_answers(&self) -> bool {
        let api = self.ctx.session.client.clone();
        let asked = tokio::spawn(async move { tokio::time::timeout(PING, api.get_public_system_info()).await });
        // (An answer in an unknown form is one too.)
        matches!(asked.await, Ok(Ok(Ok(_) | Err(jellyfin_api::Error::Decode(_)))))
    }
}
