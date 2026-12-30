//! The queue as somebody changes it, and the way through it (PLAY-031, PLAY-072…PLAY-081).

use jellyfin_api::models::{BaseItemDto, MediaStreamType};
use media_rules::tracks::is_own;
use tokio::task::spawn_local;

use super::expand::expand_items;
use super::rules::matching_source_id;
use super::{Carried, Manager, NowPlaying, PlayOptions, PlaybackEvent, Removed, bg};
use crate::video::queue::{RepeatMode, ShuffleMode};
use crate::video::track_rules;

impl Manager {
    /// Queue items next or last (PLAY-031).
    pub fn queue(&self, items: Vec<BaseItemDto>, next: bool) {
        if !self.is_playing() {
            self.play(items, PlayOptions { fullscreen: true, ..Default::default() });
            return;
        }
        let this = self.clone();
        spawn_local(async move {
            let Some(api) = (this.deps.api)() else { return };
            let uid = api.user_id().unwrap_or_default();
            let opts = PlayOptions::default();
            let expanded = bg(async move { expand_items(&api, &uid, items, &opts).await.map(|r| r.0) }).await.unwrap_or_default();
            if expanded.is_empty() {
                return;
            }
            {
                let mut i = this.inner.borrow_mut();
                if next {
                    i.queue.insert_next(expanded);
                } else {
                    i.queue.append(expanded);
                }
            }
            this.queue_changed();
            this.report_progress("playlistitemadd", true);
        });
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

    pub fn next_track(&self) {
        let Some(n) = self.inner.borrow().queue.next_index() else { return };
        self.play_index(n, 0);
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
        if let Some(p) = prev {
            self.play_index(p, 0);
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
