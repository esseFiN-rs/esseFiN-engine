//! The queue as somebody changes it, and the way through it (PLAY-031, PLAY-072…PLAY-081).

use std::time::{Duration, Instant};

use jellyfin_api::Client;
use jellyfin_api::models::{BaseItemDto, MediaStreamType};
use media_rules::problem::{LoadProblem, load_problem};
use media_rules::tracks::is_own;
use tokio::task::spawn_local;
use tokio::time::sleep;

use super::expand::{around, expand_items};
use super::rules::matching_source_id;
use super::{Carried, LOOK_AGAIN, Manager, NowPlaying, PlayOptions, PlaybackEvent, Removed, bg};
use crate::video::queue::{RepeatMode, ShuffleMode};
use crate::video::track_rules;

/// So long the other episodes are waited for when one ended before they were there.
const OTHERS_COME: Duration = Duration::from_secs(10);
/// A stop is over by then.
const STOPS_WITHIN: Duration = Duration::from_secs(10);

impl Manager {
    /// Queue items next or last (PLAY-031). They play where nothing does and nothing is about to.
    pub fn queue(&self, items: Vec<BaseItemDto>, next: bool) {
        let alone = PlayOptions { fullscreen: true, ..Default::default() };
        if !self.is_busy() {
            return self.play(items, alone);
        }
        let (this, asked) = (self.clone(), self.inner.borrow().asked);
        spawn_local(async move {
            let _turn = this.queueing.lock().await;
            let Some(api) = (this.deps.api)() else { return };
            let uid = api.user_id().unwrap_or_default();
            let (all, opts) = (items.clone(), alone.clone());
            let expanded = match bg(async move { expand_items(&api, &uid, all, &opts, false).await.map(|r| r.0) }).await {
                Ok(v) if !v.is_empty() => v,
                Ok(_) => return this.emit(PlaybackEvent::NotQueued { gone: false }),
                Err(e) => {
                    log::warn!("queue: {e}");
                    return this.emit(PlaybackEvent::NotQueued { gone: load_problem(&e) == LoadProblem::Gone });
                }
            };
            this.settled().await;
            if !this.is_busy() || this.inner.borrow().queue.current().is_none() {
                // What they were to follow is over, or never came. (After a stop nothing plays.)
                if this.is_last(asked) {
                    this.play(items, alone);
                }
                return;
            }
            if this.inner.borrow().play_options.group {
                // A group took the player meanwhile, and its queue is everybody's.
                return this.emit(PlaybackEvent::Notice("TogetherNotHere"));
            }
            {
                let mut guard = this.inner.borrow_mut();
                let i = &mut *guard;
                if next {
                    let ids = i.queue.insert_next(expanded);
                    if let Some(f) = i.filling.as_mut() {
                        f.next.extend(ids);
                    }
                } else {
                    i.queue.append(expanded);
                }
            }
            this.queue_changed();
            this.report_progress("playlistitemadd", true);
        });
    }

    /// Over when it is known which queue there is: a play that asks for its items brings another
    /// one, and a stop takes the one there is away.
    async fn settled(&self) {
        let end = Instant::now() + STOPS_WITHIN;
        let stops = || {
            let i = self.inner.borrow();
            !i.play_next_after_ended && (i.now.is_some() || i.start.reporting > 0)
        };
        while self.is_asking() || stops() && Instant::now() < end {
            sleep(LOOK_AGAIN).await;
        }
    }

    /// An episode ended before the others of its series were there: they are waited for. True when
    /// they came, or do not come in time; false when somebody went on or left meanwhile.
    pub(super) async fn others_come(&self) -> bool {
        let at = || {
            let i = self.inner.borrow();
            (i.generation, i.queue.current_id().map(str::to_owned))
        };
        let (before, end) = (at(), Instant::now() + OTHERS_COME);
        while self.inner.borrow().filling.is_some() && Instant::now() < end {
            sleep(LOOK_AGAIN).await;
            if at() != before {
                return false;
            }
        }
        true
    }

    /// The queue changed: drop an appended gapless entry and notify.
    pub(super) fn queue_changed(&self) {
        self.drop_prefetch();
        self.emit(PlaybackEvent::Queue);
    }

    pub(super) fn drop_prefetch(&self) {
        let had = {
            let mut i = self.inner.borrow_mut();
            i.prefetching = false;
            i.prefetch.take().is_some()
        };
        if had {
            let _ = self.player.mpv().command(&["playlist-clear"]);
        }
    }

    /// An episode began by itself: the ones before and after it come while it does.
    pub(super) fn fill_queue(&self, api: Client, series: String, id: String) {
        let Some(last) = self.inner.borrow().filling.as_ref().map(|f| f.last.clone()) else { return };
        let this = self.clone();
        spawn_local(async move {
            let uid = api.user_id().unwrap_or_default();
            let found = bg(async move { around(&api, &uid, &series, &id).await }).await;
            let (before, after) = found.unwrap_or_else(|e| {
                log::warn!("the other episodes: {e}");
                Default::default()
            });
            let wanted = {
                let mut i = this.inner.borrow_mut();
                // (Another queue by now has none, or its own.)
                let Some(f) = i.filling.take_if(|f| f.last == last) else { return };
                if before.is_empty() && after.is_empty() || !i.queue.put_around(&f.last, &f.next, before, after) {
                    return;
                }
                let asked = i.asked;
                f.wanted.filter(|(_, at)| *at == asked).map(|(next, _)| next)
            };
            this.queue_changed();
            this.report_progress("playlistitemadd", true);
            match wanted {
                Some(true) => this.next_track(),
                Some(false) => this.previous_track(false),
                None => {}
            }
        });
    }

    /// Nothing is there yet, but the others are on their way: it happens when they are here.
    fn want(&self, next: bool) {
        if self.inner.borrow().filling.is_none() {
            return;
        }
        let asked = self.ask();
        if let Some(f) = self.inner.borrow_mut().filling.as_mut() {
            f.wanted = Some((next, asked));
        }
    }

    pub fn next_track(&self) {
        let next = self.inner.borrow().queue.next_index();
        match next {
            Some(n) => self.play_index(n, 0),
            None => self.want(true),
        }
    }

    /// Previous: restart when ≥ 5 s in or first track, else previous item (PLAY-075/076).
    pub fn previous_track(&self, audio_rules: bool) {
        let (pos, prev) = {
            let i = self.inner.borrow();
            (i.now.as_ref().map(|n| n.position).unwrap_or(0.0), i.queue.previous_index())
        };
        if audio_rules && (pos >= 5.0 || prev.is_none()) {
            self.inner.borrow_mut().start_check = None;
            self.player.seek(0.0);
            return;
        }
        match prev {
            Some(p) => self.play_index(p, 0),
            None => self.want(false),
        }
    }

    pub fn play_index(&self, index: usize, start_ticks: i64) {
        let Some(id) = self.queue_id(index) else { return };
        self.set_current_playlist_item(&id, start_ticks);
    }

    pub(super) fn queue_id(&self, index: usize) -> Option<String> {
        self.inner.borrow().queue.items().get(index).map(|q| q.playlist_item_id.clone())
    }

    /// PLAY-077. Another item, chosen by hand: "Stop after this" was about the one before. (Not on
    /// the way through the intros in front of the item it was about.)
    pub fn set_current_playlist_item(&self, id: &str, start_ticks: i64) {
        if self.inner.borrow().queue.items().iter().all(|q| q.playlist_item_id != id) {
            return;
        }
        self.ask();
        {
            let mut i = self.inner.borrow_mut();
            let place = |id: &str| i.queue.items().iter().position(|q| q.playlist_item_id == id);
            let same = i.queue.current_id() == Some(id);
            let main_comes = i.main_after_intros.as_ref().is_some_and(|m| place(&m.playlist_item_id) >= place(id));
            i.stop_after &= same || main_comes;
        }
        let before = self.inner.borrow().now.clone();
        self.go_to(id, start_ticks, before);
    }

    /// The queue goes on with this item, after `prev`.
    pub(super) fn go_to(&self, id: &str, start_ticks: i64, prev: Option<NowPlaying>) {
        // Carry tracks across episodes (PLAY-053).
        let settings = (self.deps.settings)();
        if !self.inner.borrow_mut().queue.set_current(id) {
            return;
        }
        self.drop_prefetch();
        {
            let mut i = self.inner.borrow_mut();
            i.intercept = Some(false);
            i.start.on = true;
        }
        self.emit(PlaybackEvent::Queue);
        let next_item = self.inner.borrow().queue.current().map(|q| q.item.clone());
        // Keep the same version (by source Name) across next/previous (PLAY-048).
        let version = prev.as_ref().filter(|p| p.has_alternate_versions).and_then(|p| p.source.name.clone());
        self.inner.borrow_mut().match_source_name = version.clone();
        let mut carried = Carried::default();
        if let Some((p, n)) = prev.zip(next_item) {
            let sources = n.media_sources.unwrap_or_default();
            let same = matching_source_id(&sources, version.as_deref());
            let source = sources.iter().find(|s| same.is_some() && s.id == same).or(sources.first());
            let new_streams = source.and_then(|s| s.media_streams.clone()).unwrap_or_default();
            let old_streams = p.source.media_streams.clone().unwrap_or_default();
            let find = |index: Option<i32>, kind| index.and_then(|i| track_rules::rank_stream(&old_streams, i, &new_streams, kind));
            if settings.remember_audio {
                carried.audio = find(p.audio_index, MediaStreamType::Audio);
            }
            // (An added file says nothing about the next item's tracks.)
            if settings.remember_subtitles {
                carried.subtitle = find(p.chosen_subtitle().filter(|i| !is_own(*i)), MediaStreamType::Subtitle);
            }
        }
        // Reaching the requested item after cinema-mode intros: its own options apply (PLAY-022),
        // and the tracks of an intro say nothing about it.
        let main = self.inner.borrow_mut().main_after_intros.take_if(|m| m.playlist_item_id == id);
        if let Some(m) = main {
            {
                let mut i = self.inner.borrow_mut();
                i.play_options.media_source_id = m.media_source_id;
                i.match_source_name = None;
            }
            let this = self.clone();
            spawn_local(async move { this.start_current(start_ticks, m.audio_stream_index, m.subtitle_stream_index, true).await });
            return;
        }
        let this = self.clone();
        spawn_local(async move { this.start_after(start_ticks, None, None, false, carried).await });
    }

    pub fn set_repeat_mode(&self, m: RepeatMode) {
        self.inner.borrow_mut().queue.repeat = m;
        self.drop_prefetch();
        self.emit(PlaybackEvent::Repeat(m));
        self.report_progress("repeatmodechange", false);
    }

    pub fn set_shuffle(&self, m: ShuffleMode) {
        self.inner.borrow_mut().queue.set_shuffle(m);
        self.emit(PlaybackEvent::Shuffle(m));
        self.queue_changed();
        self.report_progress("shufflequeuemodechange", false);
    }

    pub fn toggle_shuffle(&self) {
        let m = if self.shuffle_mode() == ShuffleMode::Shuffle { ShuffleMode::Sorted } else { ShuffleMode::Shuffle };
        self.set_shuffle(m);
    }

    pub fn remove_from_queue(&self, ids: &[String]) {
        let (removed_current, empty) = self.inner.borrow_mut().queue.remove(ids);
        self.queue_changed();
        if empty {
            self.stop();
        } else if removed_current {
            self.inner.borrow_mut().stop_after = false;
            if let Some(id) = self.current_playlist_item_id() {
                self.set_current_playlist_item(&id, 0);
            }
        }
        self.report_progress("playlistitemremove", true);
    }

    /// Take an entry that does not play out of the queue. What comes back is for
    /// [`Self::undo_remove`].
    pub fn remove_for_undo(&self, id: &str) -> Option<Removed> {
        if self.current_playlist_item_id().as_deref() == Some(id) {
            return None;
        }
        let place = self.inner.borrow().queue.place_of(id)?;
        self.remove_from_queue(&[id.to_owned()]);
        let others = self.queue_items().into_iter().map(|q| q.playlist_item_id).collect();
        Some(Removed { place, others })
    }

    /// The entry comes back to its place with the same id, unless there is another queue by now.
    pub fn undo_remove(&self, r: Removed) {
        let same = self.queue_items().iter().any(|q| r.others.contains(&q.playlist_item_id));
        if same && self.inner.borrow_mut().queue.put_back(r.place) {
            self.queue_changed();
            self.report_progress("playlistitemadd", true);
        }
    }

    pub fn move_queue_item(&self, id: &str, new_index: usize) {
        if self.inner.borrow_mut().queue.move_item(id, new_index) {
            self.queue_changed();
            self.report_progress("playlistitemmove", true);
        }
    }

    pub fn clear_queue(&self) {
        self.inner.borrow_mut().queue.clear_except_current();
        self.queue_changed();
        self.report_progress("playlistitemremove", true);
    }
}
