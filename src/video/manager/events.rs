//! What mpv tells, and what follows from it: the next item, a gapless one, the end.

use jellyfin_api::models::{MediaStreamType, MediaType, PlayMethod};
use tokio::task::spawn_local;

use super::rules::{effective_duration, exact_start_seek, is_superseded};
use super::{Manager, NowPlaying, PlaybackEvent, Prefetched, now_ticks};
use crate::video::core::{CoreEvent, PlaybackState};
use crate::video::queue::RepeatMode;
use crate::video::reporting::secs_to_ticks;
use crate::video::trailers;

/// Append the next audio item this many seconds before the end (gapless).
const PREFETCH_BEFORE_END: f64 = 10.0;

impl Manager {
    pub(super) fn on_core_event(&self, ev: &CoreEvent) {
        match ev {
            CoreEvent::Position(p) => {
                let (d, no_picture, told) = {
                    let mut guard = self.inner.borrow_mut();
                    let i = &mut *guard;
                    let Some(n) = i.now.as_mut() else { return };
                    n.position = *p;
                    // PLAY-071: a video source with runtime whose output never got configured,
                    // after 3 s of actual playback (not 3 s of absolute position: a resume or a
                    // stream reload starts late, before the output is configured).
                    let before = i.video_check.played;
                    let played = i.video_check.on_position(*p);
                    let told = i.queue.play_quietly(played - before);
                    let has_video_stream = n.source.media_streams.iter().flatten().any(|s| s.r#type == Some(MediaStreamType::Video));
                    let check = n.is_video() && has_video_stream && n.item.run_time_ticks.unwrap_or(0) > 0;
                    // mpv keeps its video output across files, so `vo-configured` may never change
                    // (no event) for the next item: ask mpv before failing.
                    let configured = || self.player.mpv().get_bool("vo-configured").unwrap_or(false);
                    (n.duration, check && i.video_check.finds_no_picture(configured), told)
                };
                if told {
                    // Watched for real by now: the server hears of it like of any other start.
                    log::info!("report start: no longer held back");
                    let this = self.clone();
                    spawn_local(async move { this.report_start().await });
                }
                if no_picture {
                    self.fatal("PlaybackError.NO_MEDIA_ERROR");
                    return;
                }
                // (The borrow ends before the seek below.)
                let exact = self.inner.borrow_mut().exact_start.take_if(|_| *p > 0.0);
                if let Some(target) = exact {
                    let offset = self.inner.borrow().now.as_ref().map(|n| n.stream.transcoding_offset_ticks).unwrap_or(0);
                    if let Some(t) = exact_start_seek(secs_to_ticks(*p) + offset, target) {
                        self.seek_ticks(t);
                    }
                }
                self.emit(PlaybackEvent::TimeUpdate { position: *p, duration: d });
                self.report_progress("timeupdate", false);
                self.maybe_prefetch(*p, d);
            }
            CoreEvent::Duration(d) => {
                // The source RunTimeTicks win; mpv's duration only fills in when there is none (PLAY-082).
                if let Some(n) = self.inner.borrow_mut().now.as_mut()
                    && *d > 0.0
                {
                    n.duration = effective_duration(n.item.run_time_ticks, *d);
                }
            }
            CoreEvent::VideoVisible(v) => {
                if *v {
                    self.inner.borrow_mut().video_check.end();
                }
            }
            CoreEvent::Buffered(r) => {
                if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                    n.buffered = r.clone();
                }
                self.emit(PlaybackEvent::Buffered(r.clone()));
            }
            CoreEvent::State(s) => {
                let changed_pause = {
                    let mut i = self.inner.borrow_mut();
                    match i.now.as_mut() {
                        // Only Playing / Paused say anything about the pause state: buffering keeps
                        // it, and the Idle/Finished an unloading file passes through is not an
                        // "unpause" (reporting one raced the Stopped report).
                        Some(n) if matches!(s, PlaybackState::Playing | PlaybackState::Paused) => {
                            let was = n.paused;
                            n.paused = matches!(s, PlaybackState::Paused);
                            (was != n.paused).then_some(n.paused)
                        }
                        Some(_) => None,
                        None => None,
                    }
                };
                self.emit(PlaybackEvent::State(*s));
                if let Some(p) = changed_pause {
                    self.report_progress(if p { "pause" } else { "unpause" }, false);
                }
            }
            CoreEvent::Volume { volume, muted } => {
                if self.inner.borrow().fading {
                    return;
                }
                if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                    n.volume = *volume;
                    n.muted = *muted;
                }
                (self.deps.save_volume)(volume / 100.0);
                self.emit(PlaybackEvent::Volume { volume: *volume, muted: *muted });
                self.report_progress("volumechange", false);
            }
            CoreEvent::Speed(r) => {
                if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                    n.rate = *r;
                }
                self.emit(PlaybackEvent::Rate(*r));
            }
            CoreEvent::Tracks(_) => self.emit(PlaybackEvent::Tracks),
            CoreEvent::Chapters(c) => {
                if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                    n.chapters = c.clone();
                }
                self.emit(PlaybackEvent::Chapters);
            }
            CoreEvent::Error(e) => {
                log::warn!("mpv: {e}");
                if self.inner.borrow().changing_stream {
                    // The old stream broke off while the new one is negotiated.
                    return;
                }
                // A remote (YouTube) trailer has no transcode fallback: map to the YouTube
                // player's error keys and move on like its ENDED handling.
                let url_item = self.inner.borrow().now.as_ref().and_then(|n| n.item.id.is_none().then(|| n.stream.url.clone()));
                if let Some(url) = url_item {
                    self.emit(PlaybackEvent::Error(trailers::error_key(&url, e).to_string()));
                    return;
                }
                let (video, audio) = {
                    let i = self.inner.borrow();
                    let n = i.now.as_ref();
                    (n.is_some_and(NowPlaying::is_video), n.is_some_and(NowPlaying::is_audio))
                };
                if video {
                    // `Ended` follows: see `note_failure`. (A theme video just ends.)
                } else if audio {
                    self.emit(PlaybackEvent::AudioError(format!("media error: {e}")));
                } else {
                    self.emit(PlaybackEvent::Error(e.clone()));
                }
            }
            // The first frame of the file is up: where did it really start? (mpv reports the
            // requested start as `time-pos` until then, so the first Position says nothing.)
            CoreEvent::PlaybackRestart => {
                {
                    let mut i = self.inner.borrow_mut();
                    i.began = true;
                    i.sought = None;
                    if i.now.is_some() && !i.start.on {
                        i.clicked = false;
                    }
                    if i.now.as_ref().is_some_and(|n| n.stream.play_method != PlayMethod::Transcode) {
                        i.direct_ok = i.queue.current_id().map(str::to_owned);
                    }
                }
                if self.inner.borrow().start_check.is_some()
                    && let Ok(pos) = self.player.mpv().get_f64("time-pos")
                {
                    self.check_start(pos);
                }
            }
            CoreEvent::Ended(reason) => {
                // (Nothing plays: it is the end of what was stopped before, and by the time that
                // `on_stopped` runs the next one may be there.)
                if self.inner.borrow().changing_stream || self.inner.borrow().now.is_none() {
                    return;
                }
                let eof = matches!(reason, mpv::EndFileReason::Eof);
                self.note_failure(reason);
                let this = self.clone();
                spawn_local(async move { this.on_stopped(eof).await });
            }
            _ => {}
        }
    }

    /// Gapless audio: append the next audio item to mpv's playlist shortly before the end.
    pub(super) fn maybe_prefetch(&self, pos: f64, duration: f64) {
        let (next_id, next_item) = {
            let i = self.inner.borrow();
            if i.stop_after {
                return;
            }
            let Some(n) = i.now.as_ref() else { return };
            if !n.is_audio() || i.prefetch.is_some() || i.prefetching || duration <= 0.0 || duration - pos > PREFETCH_BEFORE_END {
                return;
            }
            if i.queue.repeat == RepeatMode::RepeatOne || !i.play_next_after_ended {
                return;
            }
            let Some(next) = i.queue.next_index().and_then(|x| i.queue.items().get(x)) else { return };
            if next.item.media_type != Some(MediaType::Audio) || Some(next.playlist_item_id.as_str()) == i.queue.current_id() {
                return;
            }
            (next.playlist_item_id.clone(), next.item.clone())
        };
        let Some(api) = (self.deps.api)() else { return };
        self.inner.borrow_mut().prefetching = true;
        let generation = self.inner.borrow().generation;
        let this = self.clone();
        spawn_local(async move {
            let neg = this.negotiate(&api, &next_item, 0, None, None, None, None).await;
            let still_valid = {
                let i = this.inner.borrow();
                i.prefetching && i.generation == generation && i.now.is_some()
            };
            this.inner.borrow_mut().prefetching = false;
            let Ok(neg) = neg else { return };
            if !still_valid {
                return;
            }
            if let Err(e) = this.player.append(&neg.url, neg.load) {
                log::warn!("gapless append: {e}");
                return;
            }
            this.inner.borrow_mut().prefetch = Some(Prefetched { playlist_item_id: next_id, now: neg.now });
        });
    }

    /// PLAY-064/065: report, then auto-advance.
    pub(super) async fn on_stopped(&self, eof: bool) {
        if self.inner.borrow().now.is_none() {
            return;
        }
        let goes_on = {
            let i = self.inner.borrow();
            i.failure.is_some() || i.start.on
        };
        if goes_on {
            // The item may be tried again, or what follows is on its way already, and would be
            // ended with this one: only the server hears that it stopped.
            self.report_stopped(None).await;
            return;
        }
        let settings = (self.deps.settings)();
        let generation = self.inner.borrow().generation;
        // (Not after the intros in front of the item.)
        let stops = {
            let mut i = self.inner.borrow_mut();
            let main_comes = i.main_after_intros.as_ref().is_some_and(|m| {
                i.queue.items().iter().position(|q| q.playlist_item_id == m.playlist_item_id) > i.queue.current_index()
            });
            let stops = eof && i.stop_after && !main_comes;
            i.stop_after &= !stops;
            stops
        };
        // (After a look at one line nothing follows: it would mark the next one as begun.)
        let quiet = self.is_quiet();
        let follows = || eof && !stops && !quiet && self.inner.borrow().play_next_after_ended;
        let next = || self.inner.borrow().queue.next_index().filter(|_| follows());
        // Whether that one begins by itself.
        let goes_on = |next: Option<usize>| {
            let i = self.inner.borrow();
            let item = next.and_then(|n| i.queue.items().get(n));
            item.is_some_and(|q| settings.enable_next_episode_autoplay || q.item.media_type != Some(MediaType::Video))
        };
        let next_index = next();
        let next_type = next_index.and_then(|n| {
            self.inner.borrow().queue.items().get(n).and_then(|q| q.item.media_type.as_ref().map(|m| m.as_str().to_string()))
        });
        // Gapless continuation: mpv already plays the appended item.
        let prefetched = {
            let mut i = self.inner.borrow_mut();
            let matches = next_index
                .and_then(|n| i.queue.items().get(n))
                .is_some_and(|q| i.prefetch.as_ref().is_some_and(|p| p.playlist_item_id == q.playlist_item_id));
            if matches { i.prefetch.take() } else { None }
        };
        // The others of its series are still asked for: one of them may follow.
        let waits = next_index.is_none() && follows() && self.inner.borrow().filling.is_some() && settings.enable_next_episode_autoplay;
        // (The report forgets what played: the next item takes its tracks and version.)
        let before = self.inner.borrow().now.clone();
        // The server says so too, a moment later or not at all without a websocket.
        if let Some(id) = before.as_ref().filter(|n| eof && n.is_video() && !self.is_quiet()).and_then(|n| n.item.id.clone()) {
            let seen = crate::jellyfin::events::UserDataChange { item_id: id, played: Some(true), playback_position_ticks: Some(0), ..Default::default() };
            self.apply_user_data(&[seen]);
        }
        // (Leaving the player during the report drops the next item.)
        self.inner.borrow_mut().start.on = waits || goes_on(next_index);
        if self.report_stopped(next_type).await {
            return;
        }
        if let Some(p) = prefetched {
            {
                let mut i = self.inner.borrow_mut();
                i.start.on = false;
                i.queue.set_current(&p.playlist_item_id);
                i.throttle.reset();
                i.generation += 1;
                let mut now = p.now;
                now.start_wall_ticks = now_ticks();
                i.now = Some(now);
                (i.last_start_stream_change, i.subtitle_picked) = (false, false);
            }
            self.emit(PlaybackEvent::Stopped { next: true });
            self.emit(PlaybackEvent::Queue);
            if let Some(api) = (self.deps.api)() {
                let item = self.inner.borrow().now.as_ref().map(|n| n.item.clone());
                if let Some(item) = item {
                    self.apply_normalization(&api, &item).await;
                }
            }
            self.emit(PlaybackEvent::Started);
            self.report_start().await;
            self.start_progress_timer();
            return;
        }
        // The server answers the report of a transcode only after it has ended it, a second or two
        // later. What was started meanwhile must not be ended with the old item.
        if is_superseded(generation, self.inner.borrow().generation, self.inner.borrow().queue.current().is_some()) {
            return;
        }
        if waits && !self.others_come().await {
            return;
        }
        // (By now something may have been added behind the last one.)
        let next_index = next();
        let advance = goes_on(next_index);
        self.inner.borrow_mut().start.on = false;
        self.drop_prefetch();
        let in_group = {
            let i = self.inner.borrow();
            eof && i.play_options.group && i.play_next_after_ended
        };
        if in_group {
            // (What comes now is the group's to say: the player waits for it. Not when it was
            // stopped in the same moment.)
            return self.emit(PlaybackEvent::Stopped { next: true });
        }
        self.emit(PlaybackEvent::Stopped { next: advance });
        if advance {
            if let Some(id) = next_index.and_then(|n| self.queue_id(n)) {
                self.go_to(&id, 0, before);
            }
        } else if next_index.is_none() && !(stops && self.can_go_next()) {
            self.inner.borrow_mut().queue.clear();
            self.emit(PlaybackEvent::Queue);
        }
    }
}
