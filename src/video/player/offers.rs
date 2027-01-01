//! What is offered over the picture: "Skip intro" for media segments (PLAY-155…PLAY-159), and the
//! Up Next card (PLAY-150…PLAY-154).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use jellyfin_api::generated::api::{GetItemParams, GetItemSegmentsParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind, ImageType, MediaSegmentDto, MediaSegmentType};

use super::desk::Desk;
use super::rules;
use super::snapshot::{SkipOffer, UpNext};
use crate::jellyfin::{images, items};
use crate::video::core::Task;
use crate::video::manager::NowPlaying;
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};
use crate::video::segments::{self, SegmentDecision, SegmentTracker, SkipPrompt};
use crate::video::up_next::{self, UpNextInput};

/// How long "Skipped intro" stays.
const SKIPPED_SHOWN: Duration = Duration::from_secs(2);
const COUNT: Duration = Duration::from_millis(400);
/// How long the card offers Undo after "Stop after this".
const UNDO_STOP: Duration = Duration::from_secs(5);

pub struct Offers {
    pub segments: RefCell<SegmentTracker>,
    skip: RefCell<SkipPrompt>,
    skip_timer: RefCell<Option<Task>>,
    /// The time of the button runs, or it has none.
    skip_runs: Cell<bool>,
    skipped_timer: RefCell<Option<Task>>,
    serial: Cell<u64>,
    /// The entry of the queue whose card was shown.
    shown_for: RefCell<Option<String>>,
    card_timer: RefCell<Option<Task>>,
    /// The seconds the card began with.
    total: Cell<f64>,
}

impl Default for Offers {
    fn default() -> Self {
        Self {
            segments: RefCell::new(SegmentTracker::new()),
            skip: Default::default(),
            skip_timer: Default::default(),
            skip_runs: Cell::default(),
            skipped_timer: Default::default(),
            serial: Cell::default(),
            shown_for: Default::default(),
            card_timer: Default::default(),
            total: Cell::default(),
        }
    }
}

fn runtime(n: &NowPlaying) -> f64 {
    n.item.run_time_ticks.map_or(n.duration, ticks_to_secs)
}

fn is_episode(item: &BaseItemDto) -> bool {
    item.r#type == Some(BaseItemKind::Episode)
}

// ---------------------------------------------------------------------------------- segments

impl Desk {
    /// Asks for the segments of what plays, when the user wants anything done with them.
    pub(super) fn start_segments(self: &Rc<Self>) {
        let Some(n) = self.now() else { return };
        let user = &self.ctx.session.settings;
        let actions = segments::action_map(|k| user.get(k, false));
        let id = self.offers.segments.borrow_mut().start(actions.clone());
        self.refresh_playing();
        if !n.source.has_segments.unwrap_or(false) || actions.is_empty() {
            return;
        }
        let api = self.ctx.session.client.clone();
        let source = n.source.id.clone().unwrap_or_default();
        let types = actions.into_iter().map(|(t, _)| t).collect();
        let d = self.clone();
        tokio::task::spawn_local(async move {
            let params = GetItemSegmentsParams { include_segment_types: Some(types) };
            let asked = tokio::spawn(async move { api.get_item_segments(&source, &params).await });
            let list = match asked.await {
                Ok(Ok(r)) => r.items.unwrap_or_default(),
                Ok(Err(e)) => {
                    log::warn!("media segments: {e}");
                    Vec::new()
                }
                Err(_) => Vec::new(),
            };
            d.offers.segments.borrow_mut().set_segments(id, list);
            d.refresh_playing();
        });
    }

    pub(super) fn on_time_segments(self: &Rc<Self>, position: f64) {
        let t = secs_to_ticks(position);
        // The button goes when the time leaves its segment (PLAY-159).
        let left = self.offers.skip.borrow_mut().left(t);
        if left {
            self.hide_skip();
        }
        let decision = self.offers.segments.borrow_mut().on_time(t);
        match decision {
            SegmentDecision::None => {}
            SegmentDecision::Seek(ticks) => {
                let segment = self.offers.segments.borrow().segments.iter().find(|s| s.end_ticks == Some(ticks)).cloned();
                if let Some(segment) = segment.as_ref().filter(|_| self.group_holds().is_some()) {
                    // One setting does not skip for everybody: a button does, when it is pressed.
                    return self.offer_skip(segment);
                }
                self.seek_ticks(ticks);
                self.say_skipped(segment.and_then(|s| s.r#type).as_ref());
            }
            // (Something else that was asked for comes instead, or the group says what.)
            SegmentDecision::NextTrack if self.ctx.playback.is_asking() || self.group_holds().is_some() => {}
            SegmentDecision::NextTrack => self.ctx.playback.next_track(),
            SegmentDecision::Prompt(segment) => self.offer_skip(&segment),
        }
    }

    /// The skip button, or Up Next for an outro that runs to the end.
    fn offer_skip(self: &Rc<Self>, segment: &MediaSegmentDto) {
        // One button for a segment: not again with every step of the time, nor after its time.
        let same = |s: &MediaSegmentDto| (s.start_ticks, s.end_ticks, &s.r#type) == (segment.start_ticks, segment.end_ticks, &segment.r#type);
        if self.offers.skip.borrow().segment().is_some_and(same) {
            return;
        }
        let Some(n) = self.now() else { return };
        let pb = &self.ctx.playback;
        let card = self.ctx.session.settings.enable_next_video_info_overlay();
        if segments::is_outro_to_end(segment, secs_to_ticks(runtime(&n))) && pb.next_item().is_some() && card {
            let current = pb.current_playlist_item_id();
            let shown = self.offers.shown_for.borrow().is_some() && *self.offers.shown_for.borrow() == current;
            if !shown {
                self.show_up_next();
            }
            return;
        }
        self.offers.skip.borrow_mut().prompt(segment);
        self.show(|s| s.skipped = None);
        // How long it stays without the controls. None: until its segment is over.
        let for_time = self.ctx.session.settings.app().skip_shown_secs().map(Duration::from_secs);
        self.show_skip(Some(for_time.unwrap_or_else(|| segments::time_left(segment, n.position, runtime(&n), n.rate))));
        self.offers.skip_runs.set(true);
        let timer = for_time.map(|t| {
            self.later(t, |d| {
                d.offers.skip_runs.set(false);
                // With the controls on the screen it stays until they go.
                if !d.around.get().controls {
                    d.expire_skip();
                }
            })
        });
        *self.offers.skip_timer.borrow_mut() = timer;
    }

    fn show_skip(&self, for_time: Option<Duration>) {
        let kind = self.offers.skip.borrow().segment().and_then(|s| s.r#type.clone());
        let text = self.tr_args("MediaSegmentSkipPrompt", &[&self.segment_name(kind.as_ref())]);
        self.offers.serial.set(self.offers.serial.get() + 1);
        self.show(|s| s.skip = Some(SkipOffer { text, serial: self.offers.serial.get(), for_time }));
    }

    /// A segment's name in a sentence ("Skip intro").
    fn segment_name(&self, kind: Option<&MediaSegmentType>) -> String {
        self.tr(&segments::type_key(kind)).to_lowercase()
    }

    fn say_skipped(self: &Rc<Self>, kind: Option<&MediaSegmentType>) {
        if !self.shown(|s| s.open) {
            return;
        }
        let text = self.tr_args("PlayerSkippedValue", &[&self.segment_name(kind)]);
        self.show(|s| s.skipped = Some(text));
        *self.offers.skipped_timer.borrow_mut() = Some(self.later(SKIPPED_SHOWN, |d| d.show(|s| s.skipped = None)));
    }

    /// The skip button is pressed.
    pub fn skip_segment(self: &Rc<Self>) {
        let segment = self.offers.skip.borrow().segment().cloned();
        if let (Some(segment), Some(n)) = (segment, self.now())
            && let Some(end) = segments::skip_button_target(&segment, secs_to_ticks(n.position))
        {
            self.seek_ticks(end);
        }
        self.hide_skip();
    }

    /// The button goes, and its segment is forgotten (left, skipped, another item).
    pub(super) fn hide_skip(&self) {
        self.offers.skip.borrow_mut().clear();
        self.stop_skip();
    }

    /// Its time is up: the segment is remembered, so that the next step of the time does not bring
    /// it straight back.
    fn expire_skip(&self) {
        self.offers.skip.borrow_mut().expire();
        self.stop_skip();
    }

    fn stop_skip(&self) {
        *self.offers.skip_timer.borrow_mut() = None;
        self.offers.skip_runs.set(false);
        self.show(|s| s.skip = None);
    }

    /// The controls came or went: a button whose time was over inside its segment comes back with
    /// them, and goes with them.
    pub(super) fn controls_shown(&self, on: bool) {
        if on {
            let back = self.offers.skip.borrow_mut().osd_shown();
            if back {
                self.show(|s| s.skipped = None);
                self.show_skip(None);
            }
        } else if !self.offers.skip_runs.get() {
            self.expire_skip();
        }
    }
}

// ---------------------------------------------------------------------------------- Up Next

impl Desk {
    pub(super) fn check_up_next(self: &Rc<Self>, position: f64, duration: f64) {
        let pb = &self.ctx.playback;
        if pb.stops_after_current() || pb.is_quiet() || self.group_holds().is_some() {
            // Nothing comes after this, or the group says what.
            return;
        }
        let Some(n) = pb.now_playing() else { return };
        let shown_for = self.offers.shown_for.borrow().clone();
        let runtime_secs = n.item.run_time_ticks.map_or(duration, ticks_to_secs);
        let input = UpNextInput {
            position_secs: position,
            runtime_secs,
            is_episode: is_episode(&n.item),
            overlay_enabled: self.ctx.session.settings.enable_next_video_info_overlay(),
            menu_visible: self.around.get().menu || self.shown(|s| s.question.is_some()),
            already_shown: shown_for.is_some() && shown_for == pb.current_playlist_item_id(),
            has_next: pb.next_item().is_some(),
            lead_secs: self.ctx.session.settings.app().up_next_lead_secs().map(|s| s as f64),
            credits_secs: self.offers.segments.borrow().credits(secs_to_ticks(runtime_secs)).map(ticks_to_secs),
        };
        if up_next::should_show(&input) {
            self.show_up_next();
        }
    }

    /// Reads the next item anew and shows its card, with a countdown when it starts by itself.
    fn show_up_next(self: &Rc<Self>) {
        let Some(next) = self.ctx.playback.next_item() else { return };
        let current = self.ctx.playback.current_playlist_item_id();
        *self.offers.shown_for.borrow_mut() = current.clone();
        let (d, api) = (self.clone(), self.ctx.session.client.clone());
        tokio::task::spawn_local(async move {
            let id = next.id.clone().unwrap_or_default();
            let asked = tokio::spawn(async move { api.get_item(&id, &GetItemParams { user_id: api.user_id() }).await });
            let item = asked.await.ok().and_then(Result::ok).unwrap_or(next);
            if d.ctx.playback.current_playlist_item_id() != current {
                return;
            }
            if d.ctx.playback.stops_after_current() {
                // Chosen meanwhile. (Switched off again, the card may come.)
                *d.offers.shown_for.borrow_mut() = None;
                return;
            }
            let by_itself = d.next_episode_by_itself();
            let card = UpNext { can_stop: by_itself, ..d.card(d.covered(item)) };
            let episode = is_episode(&card.item);
            d.show(|s| s.up_next = Some(Arc::new(card)));
            if by_itself {
                let left = d.now().map(|n| up_next::countdown_secs(n.position, runtime(&n), n.rate) as f64);
                d.offers.total.set(left.unwrap_or(0.0).max(1.0));
                d.count_down();
            } else {
                d.change_card(|c| c.heading = d.tr(if episode { "HeaderNextEpisode" } else { "HeaderNextVideo" }));
            }
        });
    }

    fn card(&self, item: BaseItemDto) -> UpNext {
        let special = |s: &str| self.tr_args("ValueSpecialEpisodeName", &[s]);
        let (name, parts) = rules::title_parts_with(&item, &special);
        // An episode: "S1:E4 · Title" with the series under it; anything else its own name.
        let episode = is_episode(&item) && !parts.is_empty();
        let title = if episode { parts.join(" \u{b7} ") } else { items::display_name(&item, true, false, &special) };
        let mut info = Vec::new();
        info.extend(episode.then_some(name));
        info.extend(item.community_rating.map(|r| format!("\u{2605} {r:.1}")));
        info.extend(item.critic_rating.map(|r| format!("{r}%")));
        let api = &self.ctx.session.client;
        let picture = images::item_image_url(api, &item, ImageType::Thumb, 360).or_else(|| images::item_image_url(api, &item, ImageType::Primary, 360));
        UpNext { item: Arc::new(item), title, info: info.join("  \u{b7}  "), picture, ..Default::default() }
    }

    fn change_card(&self, change: impl FnOnce(&mut UpNext)) {
        self.show(|s| {
            if let Some(c) = &mut s.up_next {
                change(Arc::make_mut(c));
            }
        });
    }

    fn count_down(self: &Rc<Self>) {
        self.count();
        *self.offers.card_timer.borrow_mut() = Some(self.every(COUNT, |d| d.count()));
    }

    fn count(self: &Rc<Self>) {
        let Some(n) = self.now() else { return };
        let secs = up_next::countdown_secs(n.position, runtime(&n), n.rate);
        if secs <= 0 {
            // The next item starts now: the card goes, it does not count "0 seconds" (PLAY-154).
            return self.hide_up_next();
        }
        let value = if secs == 1 { self.tr("ValueOneSecond") } else { self.tr_args("ValueSeconds", &[&secs.to_string()]) };
        let progress = (1.0 - secs as f64 / self.offers.total.get().max(1.0)).clamp(0.0, 1.0) as f32;
        self.change_card(|c| {
            let key = if is_episode(&c.item) { "HeaderNextEpisodePlayingInValue" } else { "HeaderNextVideoPlayingInValue" };
            c.heading = self.tr_args(key, &[&value]);
            (c.seconds, c.progress) = (Some(secs), progress);
        });
    }

    /// "Start now" on the card.
    pub fn up_next_now(self: &Rc<Self>) {
        self.hide_up_next();
        self.change_track(true);
    }

    /// "Hide", "Stop after this" and "Undo" on the card.
    pub fn hide_up_next(&self) {
        *self.offers.card_timer.borrow_mut() = None;
        self.show(|s| s.up_next = None);
    }

    pub fn stop_after_this(self: &Rc<Self>, on: bool) {
        self.ctx.playback.set_stop_after_current(on);
        self.stop_after_changed();
        self.refresh_queue();
    }

    /// The card follows "Stop after this", wherever it was switched: here or in the menu.
    pub(super) fn stop_after_changed(self: &Rc<Self>) {
        let on = self.ctx.playback.stops_after_current();
        let Some(card) = self.shown(|s| s.up_next.clone()).filter(|c| c.can_stop && c.stopping != on) else { return };
        if !on {
            self.change_card(|c| c.stopping = false);
            return self.count_down();
        }
        // Nothing counts down any more.
        let heading = self.tr(if is_episode(&card.item) { "HeaderNextEpisode" } else { "HeaderNextVideo" });
        self.change_card(|c| {
            (c.heading, c.seconds, c.progress, c.stopping) = (heading, None, 0.0, true);
        });
        *self.offers.card_timer.borrow_mut() = Some(self.later(UNDO_STOP, |d| d.hide_up_next()));
    }

    /// The same item starts again: a card that is up may come back after it, one that was closed not.
    pub(super) fn keep_up_next(&self) {
        if self.shown(|s| s.up_next.is_some()) {
            *self.offers.shown_for.borrow_mut() = None;
        }
    }

    pub(super) fn reset_up_next(&self) {
        self.hide_up_next();
        *self.offers.shown_for.borrow_mut() = None;
    }
}
