//! Pause, seek, volume, speed, tracks, quality, chapters and stop (PLAY-050…PLAY-057,
//! PLAY-082…PLAY-088, PLAY-106).

use std::time::Duration;

use jellyfin_api::models::{MediaStreamType, PlayMethod};
use tokio::task::spawn_local;
use tokio::time::sleep;

use super::report::stop_active_encodings;
use super::rules::{fade_evenly, fade_steps, next_chapter_time, previous_chapter_time};
use super::{ChapterJump, LOOK_AGAIN, Manager, StreamChange, bg};
use crate::video::core::{Core, StreamSelection, TrackKind, tracks};
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};
use crate::video::{bitrate, track_rules};

/// The time between two volume steps of a fade.
const FADE_STEP: Duration = Duration::from_millis(100);

impl Manager {
    /// "Stop after this": the item plays to its end and the next one does not start. It holds for
    /// one stop.
    pub fn set_stop_after_current(&self, on: bool) {
        self.inner.borrow_mut().stop_after = on;
        if on {
            self.drop_prefetch();
        }
    }

    pub fn stops_after_current(&self) -> bool {
        self.inner.borrow().stop_after
    }

    /// Fade the sound out, then pause; the volume is back at once and was never stored lower. A
    /// pause, a stop or another item meanwhile ends the fade.
    /// `done` hears whether what played is paused now; false: it ended or started anew before that.
    pub fn fade_and_pause(&self, over: Duration, done: impl FnOnce(bool) + 'static) {
        let paused = self.inner.borrow().now.as_ref().is_none_or(|n| n.paused);
        if self.inner.borrow().fading || paused {
            done(paused);
            return;
        }
        let this = self.clone();
        spawn_local(async move {
            let steps = (over.as_millis() / FADE_STEP.as_millis()).max(1) as usize;
            done(this.fade(fade_evenly(this.player.volume(), steps)).await);
        });
    }

    /// Stop, whatever plays or is about to.
    pub fn stop(&self) {
        self.ask();
        self.end();
    }

    /// [`Self::stop`] that nobody here asked for: what the user asks for meanwhile still comes.
    pub fn end(&self) {
        if self.is_resetting() {
            self.cancel_reset();
            return;
        }
        if self.forget_failure() {
            return;
        }
        self.abandon_pending_start();
        self.stop_current();
    }

    /// [`Self::stop`], until the server has heard of it or `limit` is over.
    pub async fn stop_and_report(&self, limit: Duration) {
        let end = std::time::Instant::now() + limit;
        self.stop();
        let busy = || {
            let i = self.inner.borrow();
            i.now.is_some() || i.start.reporting > 0
        };
        while busy() && std::time::Instant::now() < end {
            sleep(LOOK_AGAIN).await;
        }
    }

    /// Stop what plays; an item on its way still starts.
    pub fn stop_current(&self) {
        {
            let mut i = self.inner.borrow_mut();
            i.play_next_after_ended = false;
            i.video_check.end();
        }
        let audio_playing = self.inner.borrow().now.as_ref().is_some_and(|n| n.is_audio() && !n.paused);
        if audio_playing {
            let this = self.clone();
            spawn_local(async move {
                this.fade_out().await;
                this.player.stop();
            });
        } else {
            self.player.stop();
        }
    }

    /// Ramp the volume down 15 points every 100 ms, pause, then restore the volume (PLAY-106).
    /// True when it is paused now.
    pub(super) async fn fade_out(&self) -> bool {
        self.fade(fade_steps(self.player.volume())).await
    }

    /// Go through `steps`, then pause and put the volume back. When it was paused, stopped or
    /// replaced meanwhile, only the volume is put back. True when it is paused now.
    pub(super) async fn fade(&self, steps: Vec<f64>) -> bool {
        let original = self.player.volume();
        let generation = self.inner.borrow().generation;
        let plays = || {
            let i = self.inner.borrow();
            i.generation == generation && i.now.as_ref().is_some_and(|n| !n.paused)
        };
        self.inner.borrow_mut().fading = true;
        for v in steps {
            if !plays() {
                break;
            }
            self.player.set_volume(v);
            sleep(FADE_STEP).await;
        }
        let to_the_end = plays();
        if to_the_end {
            self.player.pause();
        }
        self.player.set_volume(original);
        // Let the property changes arrive before volume events count again.
        sleep(Duration::from_millis(150)).await;
        let mut i = self.inner.borrow_mut();
        i.fading = false;
        i.generation == generation && i.now.as_ref().is_some_and(|n| to_the_end || n.paused)
    }

    pub fn pause(&self) {
        if !self.during_reset(|r| r.pause(Some(true))) {
            self.player.pause();
        }
    }

    pub fn unpause(&self) {
        if !self.during_reset(|r| r.pause(Some(false))) {
            self.player.play();
        }
    }

    pub fn play_pause(&self) {
        if !self.during_reset(|r| r.pause(None)) {
            self.player.toggle_pause();
        }
    }

    pub fn seek_ticks(&self, ticks: i64) {
        self.seek_with(ticks, Core::seek);
    }

    /// To the picture before it that a player can begin at.
    pub fn seek_near(&self, ticks: i64) {
        self.seek_with(ticks, Core::seek_near);
    }

    fn seek_with(&self, ticks: i64, seek: impl FnOnce(&Core, f64)) {
        if self.during_reset(|r| r.seek(ticks)) {
            return;
        }
        {
            // A seek asked for before the first frame replaces the start position being checked.
            let mut i = self.inner.borrow_mut();
            i.start_check = None;
            i.sought = Some(ticks.max(0));
        }
        let off = self.inner.borrow().now.as_ref().map(|n| n.stream.transcoding_offset_ticks).unwrap_or(0);
        seek(&self.player, ticks_to_secs((ticks - off).max(0)));
    }

    pub fn seek_percent(&self, pct: f64) {
        let d = self.inner.borrow().now.as_ref().map(|n| n.duration).unwrap_or(0.0);
        if d > 0.0 && self.during_reset(|r| r.seek(secs_to_ticks(d * pct / 100.0))) {
            return;
        }
        self.inner.borrow_mut().start_check = None;
        if d > 0.0 {
            self.inner.borrow_mut().sought = Some(secs_to_ticks(d * pct / 100.0));
            self.player.seek(d * pct / 100.0);
        }
    }

    pub fn rewind(&self) {
        let ms = (self.deps.settings)().skip_back_ms.max(1000);
        self.seek_relative(-(ms as f64) / 1000.0);
    }

    pub fn fast_forward(&self) {
        let ms = (self.deps.settings)().skip_forward_ms.max(1000);
        self.seek_relative(ms as f64 / 1000.0);
    }

    /// Relative seek; before the first frame it moves the start being checked along.
    pub(super) fn seek_relative(&self, delta_secs: f64) {
        if self.during_reset(|r| r.seek(r.ticks + secs_to_ticks(delta_secs))) {
            return;
        }
        {
            let mut i = self.inner.borrow_mut();
            i.start_check = i.start_check.and_then(|c| c.shifted(delta_secs));
            let from = i.sought.or_else(|| i.now.as_ref().map(|n| secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks));
            i.sought = from.map(|t| (t + secs_to_ticks(delta_secs)).max(0));
        }
        self.player.seek_relative(delta_secs);
    }

    /// Volume 0..[`Manager::volume_max`] percent (PLAY-087).
    pub fn set_volume(&self, v: f64) {
        self.player.set_volume(v);
    }

    /// A step up. 100 is a stop: only a new press (`may_boost`) goes on from there, a held key
    /// does not.
    pub fn volume_up(&self, may_boost: bool) {
        self.step_volume(2.0, may_boost);
    }

    pub fn volume_down(&self) {
        self.step_volume(-2.0, false);
    }

    pub(super) fn step_volume(&self, by: f64, may_boost: bool) {
        self.player.set_volume(media_rules::volume::step(self.player.volume_now(), by, self.volume_max(), may_boost));
    }

    pub fn toggle_mute(&self) {
        self.player.set_muted(!self.player.muted());
    }

    /// Set the rate; it is kept for the rest of the app session (PLAY-086, PLAY-W13).
    pub fn set_playback_rate(&self, r: f64) {
        self.inner.borrow_mut().session_rate = Some(r);
        self.set_show_rate(r);
    }

    /// The rate for what plays only: the show remembers it, the session does not.
    pub fn set_show_rate(&self, r: f64) {
        self.player.set_speed(r);
    }

    /// Change audio track (PLAY-055: mpv can always switch in-player when direct playing).
    pub fn set_audio_stream_index(&self, index: i32) {
        let Some(n) = self.now_playing() else { return };
        if n.stream.play_method == PlayMethod::Transcode {
            self.change_stream(Some(index), n.chosen_subtitle());
            return;
        }
        let streams = n.source.media_streams.clone().unwrap_or_default();
        let sel = tracks::map_stream(&streams, MediaStreamType::Audio, Some(index), Some(&n.stream.play_method));
        self.player.select(TrackKind::Audio, &sel);
        if let Some(n) = self.inner.borrow_mut().now.as_mut() {
            n.audio_index = Some(index);
        }
        self.report_progress("audiotrackchange", false);
    }

    /// Change subtitle track (PLAY-056).
    pub fn set_subtitle_stream_index(&self, index: i32) {
        let Some(n) = self.now_playing() else { return };
        let streams = n.source.media_streams.clone().unwrap_or_default();
        let transcoding = n.stream.play_method == PlayMethod::Transcode;
        match track_rules::subtitle_switch(&streams, n.subtitle_index.unwrap_or(-1), index, transcoding) {
            track_rules::SubtitleSwitch::ClientSide => {
                let sel = if index < 0 {
                    StreamSelection::None
                } else {
                    tracks::map_stream(&streams, MediaStreamType::Subtitle, Some(index), Some(&n.stream.play_method))
                };
                self.player.select(TrackKind::Sub, &sel);
                if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                    (n.subtitle_index, n.failed_subtitle) = (Some(index), None);
                }
                self.report_progress("subtitletrackchange", false);
            }
            track_rules::SubtitleSwitch::ChangeStream(i) => {
                // Burned-in subs need a new stream; select the client-side track afterwards if needed.
                self.change_stream(n.audio_index, Some(if i < 0 && index >= 0 { index } else { i }));
            }
        }
    }

    /// The chosen subtitle could not be loaded: it is off in the player, and nobody chose that. The
    /// server, the next episode and a new stream go on with the choice.
    pub fn subtitle_failed(&self) {
        self.player.select(TrackKind::Sub, &StreamSelection::None);
        if let Some(n) = self.inner.borrow_mut().now.as_mut() {
            n.failed_subtitle = n.chosen_subtitle().filter(|i| *i >= 0);
            n.subtitle_index = Some(-1);
        }
    }

    /// Renegotiate at the current position (PLAY-050).
    pub fn change_stream(&self, audio: Option<i32>, subtitle: Option<i32>) {
        let Some(n) = self.now_playing() else { return };
        let ticks = secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks;
        {
            let mut i = self.inner.borrow_mut();
            i.play_options.media_source_id = n.source.id.clone();
            i.stream_change = Some(StreamChange { live_stream_id: n.stream.live_stream_id.clone(), reset: None });
            i.start.on = true;
        }
        // Stop the old transcode first (`DELETE /Videos/ActiveEncodings`, apiclient; not in the stable spec).
        if n.stream.play_method == PlayMethod::Transcode
            && let (Some(api), Some(psid)) = ((self.deps.api)(), n.stream.play_session_id.clone())
        {
            tokio::spawn(async move { stop_active_encodings(&api, &psid).await });
        }
        let this = self.clone();
        spawn_local(async move {
            this.inner.borrow_mut().changing_stream = true;
            this.start_current(ticks, audio, subtitle, true).await;
        });
    }

    /// Quality menu / `SetMaxStreamingBitrate` (PLAY-034): save the auto flag and bitrate for this
    /// network and media type (running a forced detection for Auto), then restart at the position.
    pub fn set_max_streaming_bitrate(&self, auto: bool, bitrate: i64) {
        let Some(n) = self.now_playing() else { return };
        let Some(api) = (self.deps.api)() else { return };
        let Some(ctx) = self.ctx() else { return };
        let this = self.clone();
        spawn_local(async move {
            let ep = this.endpoint(&api).await;
            let mt = if n.is_audio() { "Audio" } else { "Video" };
            ctx.app().set_enable_automatic_bitrate_detection(ep.is_in_network, mt, auto);
            let b = if auto {
                let api2 = api.clone();
                let in_net = ep.is_in_network;
                bg(async move { bitrate::detect(&api2, in_net, true).await })
                    .await
                    .unwrap_or_else(|| ctx.app().max_streaming_bitrate(ep.is_in_network, mt))
            } else {
                bitrate
            };
            ctx.app().set_max_streaming_bitrate(ep.is_in_network, mt, b);
            this.inner.borrow_mut().bitrate_override = Some((b, auto));
            this.change_stream(n.audio_index, n.chosen_subtitle());
        });
    }

    /// Where `nextChapter` goes (PLAY-084).
    pub fn next_chapter_jump(&self) -> Option<ChapterJump> {
        let n = self.now_playing()?;
        let pos = n.position + ticks_to_secs(n.stream.transcoding_offset_ticks);
        Some(match next_chapter_time(&n.chapter_times(), pos) {
            Some(t) => ChapterJump::Seek(secs_to_ticks(t)),
            None => ChapterJump::NextTrack,
        })
    }

    /// Where `previousChapter` goes (PLAY-084).
    pub fn previous_chapter_jump(&self) -> Option<ChapterJump> {
        let n = self.now_playing()?;
        let pos = n.position + ticks_to_secs(n.stream.transcoding_offset_ticks);
        let first = self.current_index() == Some(0);
        Some(match previous_chapter_time(&n.chapter_times(), pos, first) {
            Some(t) => ChapterJump::Seek(secs_to_ticks(t)),
            None => ChapterJump::PreviousTrack,
        })
    }

    pub fn next_chapter(&self) {
        match self.next_chapter_jump() {
            Some(ChapterJump::Seek(t)) => self.seek_ticks(t),
            Some(_) => self.next_track(),
            None => {}
        }
    }

    pub fn previous_chapter(&self) {
        match self.previous_chapter_jump() {
            Some(ChapterJump::Seek(t)) => self.seek_ticks(t),
            Some(_) => self.previous_track(false),
            None => {}
        }
    }
}
