//! The player in a group of the server: what the user presses asks the group, and the group moves
//! the player when everybody is to do it ([`Session`]). A video that was started alone stays the
//! user's own, also while this player is in a group.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use jellyfin_api::generated::api::GetItemParams;
use jellyfin_api::models::BaseItemDto;
use media_rules::retry::{Cause, Failures, Offer, Server, offer};
use tokio::sync::oneshot;
use tokio::task::spawn_local;
use tokio::time::timeout;

use super::desk::Desk;
use super::snapshot::{GroupSigns, PlayerEvent, time};
use super::{info, rules};
use crate::video::core::{PlaybackState, Task};
use crate::video::manager::PlayOptions;
use crate::video::together::model::{CommandKind, plain};
use crate::video::together::queue;
use crate::video::together::rules::StartDelay;
use crate::video::together::server::Jellyfin;
use crate::video::together::session::{Doing, Held, Message, NotLoaded, Session, State};

/// Before the session looks how far it is off, which may change the speed.
const MEASURE_AFTER: Duration = Duration::from_millis(800);
/// A seek within what is there can be over without a word.
const SEEK_SETTLES: Duration = Duration::from_millis(500);
const LOAD_TIME: Duration = Duration::from_secs(60);
/// The server is not told more often where a row of skips leads.
const SEEK_EVERY: Duration = Duration::from_millis(400);
/// What the group does this soon after the user asked for it needs no sign.
const OWN: Duration = Duration::from_secs(2);
/// An item that breaks off so often in this time is not played any further.
const BREAKS: (u32, Duration) = (3, Duration::from_secs(60));
/// For as long as the program ends.
const LEAVES: Duration = Duration::from_secs(2);

/// An item on its way for the group.
struct Loading {
    item: String,
    /// mpv has its file.
    started: bool,
    told: oneshot::Sender<Result<(), NotLoaded>>,
}

/// The version and the tracks the user picked for an item of the group.
#[derive(Clone, Default)]
struct Choice {
    item: String,
    source: Option<String>,
    audio: Option<i32>,
    subtitle: Option<i32>,
}

#[derive(Default)]
pub struct Holder {
    session: OnceCell<Session>,
    loading: RefCell<Option<Loading>>,
    choice: RefCell<Option<Choice>>,
    /// Whether it is to be paused, as it was set here last. Another state comes from a binding the
    /// user has in mpv.
    paused: Cell<Option<bool>>,
    /// A seek of the group is not over yet.
    seeks: Cell<bool>,
    /// The same item starts again, as with another quality.
    again: Cell<bool>,
    /// The server was asked to convert this one.
    converted: Cell<bool>,
    breaks: Cell<Option<(u32, Instant)>>,
    failures: RefCell<Failures>,
    delay: RefCell<StartDelay>,
    measuring: RefCell<Option<Task>>,
    settles: RefCell<Option<Task>>,
    /// When the group was last asked for a place, and the one that waits to be asked for.
    asked_seek: Cell<Option<Instant>>,
    seek_waits: RefCell<Option<Task>>,
    /// When the user last asked for what.
    asked: Cell<Option<(CommandKind, Instant)>>,
    /// What the user last asked the group to start, as the manager counts wishes.
    wish: Cell<Option<u64>>,
    /// The same while the server is still asked what it is: it was clicked in the group.
    looked_up: Cell<Option<u64>>,
}

struct Hold(Weak<Desk>);

impl Held for Hold {
    fn position_ms(&self) -> i64 {
        self.0.upgrade().map_or(0, |d| d.group_position())
    }

    fn is_playing(&self) -> bool {
        self.0.upgrade().is_some_and(|d| d.now().is_some() && d.ctx.core.state() == PlaybackState::Playing)
    }

    fn speed_works(&self) -> bool {
        let format = self.0.upgrade().and_then(|d| d.ctx.core.mpv().get_string("audio-out-params/format").ok());
        !format.is_some_and(|f| f.starts_with("spdif"))
    }

    fn start_delay_ms(&self) -> i64 {
        self.0.upgrade().map_or(0, |d| d.group.delay.borrow().ms())
    }

    fn play(&self) {
        if let Some(d) = self.0.upgrade() {
            d.group_plays();
        }
    }

    fn pause(&self) {
        if let Some(d) = self.0.upgrade() {
            *d.group.measuring.borrow_mut() = None;
            d.group.paused.set(Some(true));
            d.ctx.playback.pause();
            d.pause_under_cover();
        }
    }

    fn seek_to(&self, ms: i64) {
        if let Some(d) = self.0.upgrade() {
            d.group_goes_to(ms);
        }
    }

    fn set_speed(&self, factor: f64) {
        if let Some(d) = self.0.upgrade() {
            *d.group.measuring.borrow_mut() = None;
            d.ctx.core.set_speed(factor);
        }
    }

    fn load(&self, item: &str, ms: i64) -> Doing<Result<(), NotLoaded>> {
        let (desk, item) = (self.0.upgrade(), item.to_owned());
        Box::pin(async move {
            match desk {
                Some(d) => d.group_loads(item, ms).await,
                None => Err(NotLoaded::NoAnswer("the player is gone".into())),
            }
        })
    }

    fn release(&self, goes_on: bool) {
        if let Some(d) = self.0.upgrade() {
            d.group_lets_go(goes_on);
        }
    }
}

impl Desk {
    pub(super) fn group_begins(self: &Rc<Self>) -> Task {
        let session = {
            let app = self.ctx.session.settings.app().clone();
            let me = self.me.clone();
            let say = move |message| {
                if let Some(d) = me.upgrade() {
                    d.group_says(message);
                }
            };
            Session::new(Jellyfin(self.ctx.session.client.clone()), move || app.group_rejoins(), say)
        };
        let mut states = session.watch();
        let _ = self.group.session.set(session);
        let me = self.me.clone();
        Task::new(async move {
            while states.changed().await.is_ok() {
                let state = states.borrow_and_update().clone();
                let Some(d) = me.upgrade() else { return };
                d.group_changed(state);
            }
        })
    }

    pub(super) fn group_session(&self) -> Option<&Session> {
        self.group.session.get()
    }

    /// This player is in a group, whatever it plays.
    pub(super) fn in_group(&self) -> bool {
        self.group_session().is_some_and(|s| s.state().group.is_some())
    }

    /// The group has the player: what the user presses is for everybody.
    pub(super) fn group_holds(&self) -> Option<&Session> {
        self.group_session().filter(|s| s.is_held() && s.state().group.is_some())
    }

    /// True when a group has the player: `what` is for one alone, and the user hears that.
    pub(super) fn not_in_group(&self) -> bool {
        let holds = self.group_holds().is_some();
        if holds {
            self.tell(PlayerEvent::Say(self.tr("TogetherNotHere")));
        }
        holds
    }

    /// The same wherever the player is, for what a group cannot have: music, trailers, a queue.
    pub(super) fn only_alone(&self) -> bool {
        let group = self.in_group();
        if group {
            self.tell(PlayerEvent::Say(self.tr("TogetherNotHere")));
        }
        group
    }

    // ------------------------------------------------------------------ the group and the player

    fn group_changed(self: &Rc<Self>, state: State) {
        self.out.group.send_replace(state.clone());
        if state.group.is_none() && self.awaits_group() {
            // Nobody starts it any more.
            self.ctx.playback.ask();
        }
        let Some(session) = self.group_session() else { return };
        if state.group.is_some() {
            match (session.is_held(), state.playing.is_some()) {
                (false, true) if state.following => self.group_takes(),
                // The group stopped it.
                (true, false) => {
                    session.detach();
                    self.group_rests();
                    self.sent_away();
                    // (Its film may have been on its way here, for who clicked on it.)
                    self.ctx.playback.arrived();
                }
                // It does not play here, and there is no player that the next one could come to.
                (true, true) if !state.following && !self.shown(|s| s.open) => {
                    session.detach();
                    self.group_rests();
                }
                _ => {}
            }
        }
        self.refresh_queue();
    }

    /// The player follows the group from here on, in place of what was watched alone.
    fn group_takes(self: &Rc<Self>) {
        let Some(session) = self.group_session() else { return };
        if !self.awaits_group() && !self.looks_up_for_group() {
            // What was asked for alone does not break into what the group plays.
            self.ctx.playback.ask();
        }
        self.ctx.playback.group_takes();
        self.group_rests();
        self.group.breaks.set(None);
        self.set_sleep(media_rules::sleep::Sleep::Off, None);
        self.stop_after_this(false);
        self.reset_up_next();
        session.attach(Rc::new(Hold(self.me.clone())));
        self.refresh_queue();
    }

    /// The user left, and comes back to what the others watch.
    pub fn group_comes_back(self: &Rc<Self>) {
        let Some(session) = self.group_session() else { return };
        if session.state().group.is_some() && session.state().playing.is_some() {
            // (By hand, so nothing that was asked for before comes instead.)
            self.group.wish.set(None);
            self.group.looked_up.set(None);
            self.group_takes();
        }
    }

    /// What the user asked for last is for the group to start, and nothing was asked for since.
    fn awaits_group(&self) -> bool {
        self.group.wish.get().is_some_and(|asked| self.ctx.playback.is_last(asked))
    }

    /// What was asked for with this number goes to the group once the server has said what it is.
    pub(super) fn looked_up_in_group(&self, asked: u64) {
        self.group.looked_up.set(self.in_group().then_some(asked));
    }

    fn looks_up_for_group(&self) -> bool {
        self.group.looked_up.get().is_some_and(|asked| self.ctx.playback.is_last(asked))
    }

    /// Nothing is under way for the group any more.
    fn group_rests(&self) {
        let g = &self.group;
        *g.loading.borrow_mut() = None;
        *g.measuring.borrow_mut() = None;
        *g.settles.borrow_mut() = None;
        *g.seek_waits.borrow_mut() = None;
        g.paused.set(None);
        g.seeks.set(false);
        g.again.set(false);
    }

    /// The player goes from the screen: the others play on.
    pub(super) fn group_closed(&self) {
        if let Some(session) = self.group_session().filter(|s| s.is_held()) {
            session.detach();
            self.group_rests();
        }
    }

    /// The group is over here, and the player is the user's own again.
    fn group_lets_go(self: &Rc<Self>, goes_on: bool) {
        self.group_rests();
        *self.group.choice.borrow_mut() = None;
        let pb = &self.ctx.playback;
        if self.now().is_none() && !pb.is_starting() {
            // (It has nothing: an item that does not play here, or one that has ended.)
            self.sent_away();
        } else {
            pb.alone_again();
            if !goes_on {
                pb.pause();
            }
        }
        // (The session has no group any more when the task tells of it.)
        let desk = self.clone();
        spawn_local(async move { desk.refresh_queue() });
    }

    /// The program ends, or this user leaves: the others are not to wait for nobody. Over when the
    /// server knows, or after `limit`.
    pub(super) async fn group_ends(&self, limit: Duration) {
        if self.in_group()
            && let Some(session) = self.group_session()
        {
            let _ = timeout(LEAVES.min(limit), session.leave()).await;
        }
    }

    pub(super) fn group_signs(&self) -> Option<GroupSigns> {
        let state = self.group_holds()?.state();
        Some(GroupSigns { waiting: state.waiting, can_play_anyway: state.can_play_anyway })
    }

    /// Whether there is a next and a previous one in the group.
    pub(super) fn group_neighbours(&self) -> Option<(bool, bool)> {
        let queue = self.group_holds()?.queue();
        Some(queue.map_or((false, false), |q| {
            let at = q.at.unwrap_or(0);
            (at + 1 < q.entries.len(), at > 0)
        }))
    }

    // ------------------------------------------------------------------ what the group does

    fn group_position(&self) -> i64 {
        let Some(n) = self.now() else { return 0 };
        let secs = self.ctx.core.mpv().get_f64("time-pos").unwrap_or(n.position);
        (secs * 1000.0) as i64 + n.stream.transcoding_offset_ticks / 10_000
    }

    fn group_plays(self: &Rc<Self>) {
        if self.group_has_nothing() {
            return;
        }
        let (from, at) = (self.group_position(), Instant::now());
        self.group.paused.set(Some(false));
        self.ctx.playback.unpause();
        self.pause_under_cover();
        let measure = self.later(MEASURE_AFTER, move |d| {
            if d.ctx.core.state() == PlaybackState::Playing {
                let late = at.elapsed().as_millis() as i64 - (d.group_position() - from);
                log::debug!("group: moved {late} ms after it was told to play");
                d.group.delay.borrow_mut().add(late);
            }
        });
        *self.group.measuring.borrow_mut() = Some(measure);
    }

    fn group_goes_to(self: &Rc<Self>, ms: i64) {
        if self.group_has_nothing() {
            return;
        }
        *self.group.measuring.borrow_mut() = None;
        self.group.seeks.set(true);
        self.ctx.playback.seek_ticks(ms.max(0) * 10_000);
        *self.group.settles.borrow_mut() = Some(self.later(SEEK_SETTLES, |d| d.group_arrived()));
    }

    /// The file is over, and the group goes on in it, as when somebody went back at its very end.
    fn group_has_nothing(self: &Rc<Self>) -> bool {
        let nothing = self.now().is_none() && !self.ctx.playback.is_starting() && self.group.loading.borrow().is_none();
        if nothing {
            self.group_loads_again();
        }
        nothing
    }

    fn group_loads_again(self: &Rc<Self>) {
        // (Not in the middle of what the session does.)
        let desk = self.clone();
        spawn_local(async move {
            if let Some(session) = desk.group_holds().filter(|s| s.state().following && !s.is_loading()) {
                session.attach(Rc::new(Hold(desk.me.clone())));
            }
        });
    }

    async fn group_loads(self: Rc<Self>, item: String, ms: i64) -> Result<(), NotLoaded> {
        self.group_rests();
        self.group.paused.set(Some(true));
        self.group.converted.set(false);
        let (told, arrived) = oneshot::channel();
        let choice = self.group.choice.borrow().clone().filter(|c| c.item == item);
        let start_ticks = ms.max(0) * 10_000;
        let is_it = |i: &BaseItemDto| i.id.as_deref().map(plain).as_ref() == Some(&item);
        let pb = &self.ctx.playback;
        if self.awaits_group() && choice.is_some() {
            // (Its queue can be here before the server has answered who sent it.)
            pb.is_known();
        }
        let there = self.now().is_some_and(|n| is_it(&n.item) && choice.as_ref().is_none_or(|c| c.source.is_none() || c.source == n.source.id));
        if there && self.shown(|s| s.open && s.cover.is_none()) && pb.last_failure().is_none() && !pb.is_starting() && !pb.is_resetting() {
            // What was watched alone, or before the connection was lost: only the place is another.
            *self.group.loading.borrow_mut() = Some(Loading { item, started: true, told });
            pb.group_has_it();
            self.ctx.core.set_speed(1.0);
            pb.pause();
            pb.seek_ticks(start_ticks);
            pb.arrived();
        } else {
            pb.pause();
            let (api, id) = (self.ctx.session.client.clone(), item.clone());
            let asked = tokio::spawn(async move { api.get_item(&id, &GetItemParams { user_id: api.user_id() }).await });
            let found = match asked.await {
                Ok(Ok(found)) => found,
                Ok(Err(e)) if e.status().is_some_and(|s| matches!(s.as_u16(), 401 | 403 | 404)) => return Err(NotLoaded::Unplayable(e.to_string())),
                Ok(Err(e)) => return Err(NotLoaded::NoAnswer(e.to_string())),
                Err(e) => return Err(NotLoaded::NoAnswer(e.to_string())),
            };
            *self.group.loading.borrow_mut() = Some(Loading { item, started: false, told });
            let Choice { source, audio, subtitle, .. } = choice.unwrap_or_default();
            pb.play(vec![found], PlayOptions {
                start_ticks: Some(start_ticks),
                media_source_id: source,
                audio_stream_index: audio,
                subtitle_stream_index: subtitle,
                group: true,
                ..Default::default()
            });
        }
        match timeout(LOAD_TIME, arrived).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(NotLoaded::NoAnswer("something else was started".into())),
            Err(_) => Err(NotLoaded::NoAnswer("it was not ready in time".into())),
        }
    }

    fn group_loaded(&self, result: Result<(), NotLoaded>) {
        let loading = self.group.loading.borrow_mut().take();
        if let Some(l) = loading {
            let _ = l.told.send(result);
        }
    }

    // ------------------------------------------------------------------ what the player does

    /// mpv has a new file, of the next item or of the same one again.
    pub(super) fn group_started(self: &Rc<Self>) {
        if self.group_holds().is_none() {
            return;
        }
        let current = self.now().and_then(|n| n.item.id).as_deref().map(plain);
        let mine = match &mut *self.group.loading.borrow_mut() {
            Some(l) => {
                l.started |= Some(&l.item) == current.as_ref();
                l.started
            }
            None => false,
        };
        if !mine {
            self.group.again.set(true);
        }
        if self.ctx.core.has_restarted() {
            self.group_presents();
        }
    }

    /// The picture of a new file, or of where a seek led, is there.
    pub(super) fn group_presents(self: &Rc<Self>) {
        let Some(session) = self.group_holds() else { return };
        let started = self.group.loading.borrow().as_ref().map(|l| l.started);
        match started {
            Some(true) => self.group_loaded(Ok(())),
            // (Of the one before.)
            Some(false) => {}
            None if self.group.again.take() => session.again(),
            None => self.group_arrived(),
        }
    }

    fn group_arrived(self: &Rc<Self>) {
        let Some(session) = self.group_holds() else { return };
        let busy = matches!(self.ctx.core.state(), PlaybackState::Buffering(_)) || self.ctx.core.mpv().get_bool("seeking").unwrap_or(false);
        if !busy && self.now().is_some() {
            self.group.seeks.set(false);
            *self.group.settles.borrow_mut() = None;
            session.on_ready();
        }
    }

    pub(super) fn group_state(self: &Rc<Self>, state: PlaybackState) {
        let Some(session) = self.group_holds() else { return };
        let changes = self.group.loading.borrow().is_some() || self.group.again.get() || self.ctx.playback.is_starting() || self.ctx.playback.is_resetting();
        if changes || self.now().is_none() {
            return;
        }
        match state {
            PlaybackState::Buffering(_) => session.on_buffering(),
            PlaybackState::Playing | PlaybackState::Paused => {
                self.group_hears_bindings();
                if !self.group.seeks.get() {
                    self.group_arrived();
                }
            }
            _ => {}
        }
    }

    /// The user's own bindings move mpv without asking. The group is asked then.
    fn group_hears_bindings(self: &Rc<Self>) {
        let (Some(session), Some(wanted)) = (self.group_holds(), self.group.paused.get()) else { return };
        // (What was set here a moment ago may still be told in its older state.)
        match self.ctx.core.mpv().get_bool("pause") {
            Ok(true) if !wanted => {
                self.group.paused.set(Some(true));
                self.group_was_asked(CommandKind::Pause);
                session.user_pause();
            }
            Ok(false) if wanted => {
                self.ctx.playback.pause();
                self.group_was_asked(CommandKind::Play);
                session.user_play();
            }
            _ => {}
        }
    }

    /// It played to its end.
    pub(super) fn group_ended(&self, item: &BaseItemDto) {
        if let (Some(session), Some(id)) = (self.group_holds(), &item.id) {
            session.on_ended(&plain(id));
        }
    }

    /// Something stopped with an error. True: that is the group's, and nobody is asked.
    pub(super) fn group_failed(self: &Rc<Self>, reason: &str, cause: Cause, convertible: bool) -> bool {
        let Some(session) = self.group_holds() else { return false };
        let repeated = self.group.failures.borrow_mut().count(Instant::now());
        // The same rule as alone. The others wait: no question, as there is only one answer to it.
        if offer(Server::Answers, cause, repeated, convertible) == Offer::Convert && !self.group.converted.replace(true) {
            let desk = self.clone();
            spawn_local(async move {
                if let Some(f) = desk.ctx.playback.last_failure() {
                    info::tried_again(&desk);
                    desk.ctx.playback.try_converted(f);
                }
            });
            return true;
        }
        if self.group.loading.borrow().is_some() {
            let why = reason.to_owned();
            self.group_loaded(Err(if cause == Cause::File { NotLoaded::Unplayable(why) } else { NotLoaded::NoAnswer(why) }));
            return true;
        }
        let now = Instant::now();
        let (count, since) = self.group.breaks.get().filter(|(_, since)| since.elapsed() < BREAKS.1).unwrap_or((0, now));
        self.group.breaks.set(Some((count + 1, since)));
        if count + 1 > BREAKS.0 {
            session.give_up();
            return true;
        }
        if let Some(n) = self.now() {
            let subtitle = n.chosen_subtitle();
            let item = n.item.id.as_deref().map(plain).unwrap_or_default();
            *self.group.choice.borrow_mut() = Some(Choice { item, source: n.source.id, audio: n.audio_index, subtitle });
        }
        self.group_loads_again();
        true
    }

    // ------------------------------------------------------------------ what the user does

    fn group_was_asked(&self, what: CommandKind) {
        self.group.asked.set(Some((what, Instant::now())));
    }

    /// Starts these for everybody in the group, for a wish with the number `asked`: it ends without a
    /// word when something else is asked for before the group has it.
    pub(super) fn group_starts(self: &Rc<Self>, asked: u64, items: Vec<BaseItemDto>, options: PlayOptions) {
        if !queue::fits(&items) || options.quiet || !options.fullscreen {
            self.ctx.playback.nothing_comes();
            return self.tell(PlayerEvent::Say(self.tr("TogetherNotHere")));
        }
        self.group.wish.set(Some(asked));
        let (desk, api) = (self.clone(), self.ctx.session.client.clone());
        spawn_local(async move {
            let pb = &desk.ctx.playback;
            let Some(session) = desk.group_session() else { return pb.nothing_comes() };
            let failed = |key: &str| {
                pb.nothing_comes();
                desk.tell(PlayerEvent::Failed(desk.tr(key)));
            };
            let chosen = options.clone();
            let found = tokio::spawn(async move { queue::start(&api, &api.user_id().unwrap_or_default(), items, &options).await }).await;
            if !pb.is_last(asked) {
                return;
            }
            let start = match found {
                Ok(Ok(Some(start))) => start,
                Ok(Ok(None)) => return failed("PlaybackError.NO_MEDIA_ERROR"),
                Ok(Err(e)) => {
                    log::warn!("group: nothing to start: {e}");
                    return failed("TogetherFailed");
                }
                Err(_) => return pb.nothing_comes(),
            };
            let PlayOptions { media_source_id: source, audio_stream_index: audio, subtitle_stream_index: subtitle, .. } = chosen;
            *desk.group.choice.borrow_mut() = Some(Choice { item: start.items[start.at].clone(), source, audio, subtitle });
            desk.group_was_asked(CommandKind::Play);
            let told = tokio::select! {
                told = session.start(start.items, start.at, start.position_ms) => told,
                // (The others may get it all the same.)
                () = pb.overtaken(asked) => return,
            };
            match told {
                _ if !pb.is_last(asked) => {}
                Ok(true) => pb.is_known(),
                Ok(false) => pb.nothing_comes(),
                Err(e) => {
                    log::warn!("group: not started: {e}");
                    failed("TogetherFailed");
                }
            }
        });
    }

    /// Another version of what the group plays, for this player alone.
    pub(super) fn group_version(self: &Rc<Self>, source: &str) -> bool {
        let Some(n) = self.now().filter(|_| self.group_holds().is_some()) else { return false };
        let item = n.item.id.as_deref().map(plain).unwrap_or_default();
        *self.group.choice.borrow_mut() = Some(Choice { item, source: Some(source.to_owned()), ..Default::default() });
        self.group_loads_again();
        true
    }

    /// True when a group was asked instead.
    pub(super) fn group_pauses(&self, paused: bool) -> bool {
        let Some(session) = self.group_holds() else { return false };
        if paused {
            self.group_was_asked(CommandKind::Pause);
            session.user_pause();
        } else {
            self.group_was_asked(CommandKind::Play);
            session.user_play();
        }
        true
    }

    /// The same for a place in the item. Skips in a row add up here, and the group hears of some.
    pub(super) fn group_seeks(&self, ticks: i64) -> bool {
        let Some(session) = self.group_holds() else { return false };
        let ms = ticks.max(0) / 10_000;
        self.group_was_asked(CommandKind::Seek);
        let since = self.group.asked_seek.get().map_or(SEEK_EVERY, |at| at.elapsed());
        if since >= SEEK_EVERY {
            *self.group.seek_waits.borrow_mut() = None;
            self.group.asked_seek.set(Some(Instant::now()));
            session.user_seek(ms);
        } else {
            let last = self.later(SEEK_EVERY - since, move |d| {
                d.group.asked_seek.set(Some(Instant::now()));
                if let Some(session) = d.group_holds() {
                    session.user_seek(ms);
                }
            });
            *self.group.seek_waits.borrow_mut() = Some(last);
        }
        true
    }

    /// The same for the next or the previous item.
    pub(super) fn group_changes(&self, next: bool) -> bool {
        let Some(session) = self.group_holds() else { return false };
        let there = self.group_neighbours().is_some_and(|(after, before)| if next { after } else { before });
        if there {
            self.ctx.playback.ask();
            if next { session.user_next() } else { session.user_previous() }
        }
        true
    }

    /// The group waits for somebody, and goes on without them.
    pub fn play_anyway(&self) {
        self.group_pauses(false);
    }

    // ------------------------------------------------------------------ what the user hears

    fn group_says(self: &Rc<Self>, message: Message) {
        let signs = self.ctx.session.settings.app().group_signs();
        let say = |text: String| self.tell(PlayerEvent::Say(text));
        match message {
            Message::PersonJoined(name) if signs => say(self.tr_args("TogetherJoined", &[&name])),
            Message::PersonLeft(name) if signs => say(self.tr_args("TogetherLeft", &[&name])),
            Message::Did(command) if signs => {
                let own = self.group.asked.get().is_some_and(|(what, at)| what == command.kind && at.elapsed() < OWN);
                if own {
                    return;
                }
                match command.kind {
                    CommandKind::Play => self.flash("play_arrow", ""),
                    CommandKind::Pause => self.flash("pause", ""),
                    CommandKind::Seek => {
                        let to = command.position_ms as f64 / 1000.0;
                        let back = self.now().is_some_and(|n| to < n.position);
                        self.flash(if back { "fast_rewind" } else { "fast_forward" }, &time(to, &self.locale()));
                    }
                    CommandKind::Stop => {}
                }
            }
            Message::PersonJoined(_) | Message::PersonLeft(_) | Message::Did(_) => {}
            Message::Started(item) => self.group_offers(item),
            Message::GroupGone => say(self.tr("TogetherOver")),
            Message::NoAccess => self.tell(PlayerEvent::Failed(self.tr("TogetherNoAccess"))),
            Message::NoAccessToGroup => self.tell(PlayerEvent::Failed(self.tr("TogetherNoAccessToGroup"))),
            Message::CannotPlay => {
                self.ctx.playback.arrived();
                self.tell(PlayerEvent::Failed(self.tr("TogetherCannotPlay")));
            }
            Message::Lost => self.tell(PlayerEvent::Failed(self.tr("TogetherLost"))),
        }
    }

    /// Somebody started something while this user is elsewhere.
    fn group_offers(self: &Rc<Self>, item: String) {
        let (desk, api) = (self.clone(), self.ctx.session.client.clone());
        spawn_local(async move {
            let asked = tokio::spawn(async move { api.get_item(&item, &GetItemParams { user_id: api.user_id() }).await });
            let text = match asked.await {
                Ok(Ok(item)) => {
                    let special = |s: &str| desk.tr_args("ValueSpecialEpisodeName", &[s]);
                    desk.tr_args("TogetherStarted", &[&rules::title(&desk.covered(item), &special)])
                }
                _ => desk.tr("TogetherStartedSomething"),
            };
            desk.tell(PlayerEvent::GroupStarted { text });
        });
    }
}
