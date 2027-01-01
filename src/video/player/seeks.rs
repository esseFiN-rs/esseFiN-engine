//! What the user does with the playing: seeks and skips that add up, tracks of the queue,
//! chapters, volume, speed, aspect, quality.

use std::rc::Rc;
use std::time::Instant;

use jellyfin_api::models::PlayMethod;

use super::desk::{Desk, is_video};
use super::rules::{may_be_near, next_rate};
use super::skips::SHOWN_FOR;
use super::snapshot::{PlayerEvent, time};
use crate::video::manager::{ChapterJump, NowPlaying, PlayOptions};
use crate::video::queue::{RepeatMode, ShuffleMode};
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};
use crate::video::{audio_delay, show_memory, stream};

/// "0.5x", "1x", "1.25x"
pub(super) fn rate_name(r: f64) -> String {
    format!("{r}x")
}

impl Desk {
    // ------------------------------------------------------------------------------ seeking

    /// Another seek or item: the next skip by key starts from there, whatever the last run was.
    pub(super) fn end_skips(&self) {
        self.skips.borrow_mut().end();
    }

    /// `ticks` in the item.
    pub fn seek_ticks(&self, ticks: i64) {
        self.end_skips();
        if !self.group_seeks(ticks) {
            self.ctx.playback.seek_ticks(ticks);
        }
    }

    /// Shows where a seek goes until mpv is there.
    fn note_target(&self, secs: f64) {
        self.show_wish(secs, false);
    }

    fn show_wish(&self, secs: f64, near: bool) {
        self.sought.set(Some((secs.max(0.0), near, Instant::now())));
        self.refresh_time(true);
    }

    pub fn seek_to(&self, secs: f64) {
        let Some(n) = self.now().filter(NowPlaying::can_seek) else { return };
        self.end_skips();
        self.go_to(&n, secs);
        self.note_target(secs);
    }

    /// `secs` as the bar counts them: a transcode that starts inside the item counts from its own
    /// start, a seek from the item's.
    fn go_to(&self, n: &NowPlaying, secs: f64) {
        let ticks = secs_to_ticks(secs) + n.stream.transcoding_offset_ticks;
        if !self.group_seeks(ticks) {
            self.ctx.playback.seek_ticks(ticks);
        }
    }

    /// To a part of the length (0 to 1), or a little before it ([`may_be_near`]). `by_key`: with a
    /// sign, because the bar may not show.
    pub fn seek_part(&self, part: f64, by_key: bool) {
        let Some(n) = self.now().filter(|n| n.can_seek() && n.duration > 0.0) else { return };
        let target = n.duration * part.clamp(0.0, 1.0);
        let alone = self.group_holds().is_none();
        if alone && n.stream.play_method != PlayMethod::Transcode && may_be_near(self.playhead(&n).0, target, n.duration) {
            self.end_skips();
            self.ctx.playback.seek_near(secs_to_ticks(target));
            self.show_wish(target, true);
        } else {
            self.seek_to(target);
        }
        if by_key {
            let icon = if target < n.position { "fast_rewind" } else { "fast_forward" };
            self.flash(icon, &time(target, &self.locale()));
        }
    }

    /// The skip back (-1) or on (1), as long as the user set it.
    pub fn skip(&self, direction: i32) {
        let Some(n) = self.now().filter(NowPlaying::can_seek) else { return };
        let (back, on) = self.shown(|s| s.skip_lengths);
        let to = self.count_skip(if direction < 0 { -back } else { on }, &n);
        if self.group_holds().is_some() {
            self.go_to(&n, to);
        } else if direction < 0 {
            // (mpv adds relative seeks up itself, also before the first frame.)
            self.ctx.playback.rewind();
        } else {
            self.ctx.playback.fast_forward();
        }
        self.note_target(to);
    }

    /// So many seconds back or on.
    pub fn seek_by(&self, secs: f64) {
        let Some(n) = self.now().filter(NowPlaying::can_seek) else { return };
        let to = self.count_skip(secs, &n);
        self.go_to(&n, to);
        self.note_target(to);
    }

    /// Where a skip leads; says how far the skips in a row went.
    fn count_skip(&self, secs: f64, n: &NowPlaying) -> f64 {
        let (to, total) = self.skips.borrow_mut().step(secs, self.playhead(n).0, n.duration, Instant::now());
        self.tell(PlayerEvent::Skipped { back: secs < 0.0, secs: total, for_time: SHOWN_FOR });
        to
    }

    // ------------------------------------------------------------------------------ the queue

    /// The next or the previous item. A video that comes covers the picture at once, instead of the
    /// old one playing on while the server is asked.
    pub fn change_track(&self, next: bool) {
        self.end_skips();
        if self.group_changes(next) {
            return;
        }
        let pb = &self.ctx.playback;
        if self.shown(|s| s.open)
            && let Some(item) = if next { pb.next_item() } else { pb.previous_item() }.filter(is_video)
        {
            self.cover(&item);
        }
        if next {
            pb.next_track();
        } else {
            pb.previous_track(self.now().is_some_and(|n| n.is_audio()));
        }
    }

    pub fn chapter(&self, next: bool) {
        let pb = &self.ctx.playback;
        match if next { pb.next_chapter_jump() } else { pb.previous_chapter_jump() } {
            Some(ChapterJump::Seek(t)) => {
                self.seek_ticks(t);
                self.note_target(ticks_to_secs(t));
            }
            Some(ChapterJump::NextTrack) => self.change_track(true),
            Some(ChapterJump::PreviousTrack) => self.change_track(false),
            None => {}
        }
    }

    pub fn set_repeat(&self, mode: RepeatMode) {
        if self.not_in_group() {
            return;
        }
        self.ctx.playback.set_repeat_mode(mode);
        self.refresh_queue();
    }

    pub fn set_shuffle(&self, mode: ShuffleMode) {
        if self.not_in_group() {
            return;
        }
        self.ctx.playback.set_shuffle(mode);
        self.refresh_queue();
    }

    pub fn toggle_shuffle(&self) {
        if self.not_in_group() {
            return;
        }
        self.ctx.playback.toggle_shuffle();
        self.refresh_queue();
    }

    // ------------------------------------------------------------------------------ playing

    /// `flash`: a sign says what it does now (a click on the picture, a key).
    pub fn play_pause(&self, flash: bool) {
        let covered = self.shown(|s| s.cover.is_some().then_some(s.paused));
        let was_paused = covered.unwrap_or_else(|| self.now().is_some_and(|n| n.paused));
        if !self.group_pauses(!was_paused) {
            self.ctx.playback.play_pause();
        }
        self.pause_under_cover();
        if flash && (self.now().is_some() || covered.is_some()) {
            self.flash(if was_paused { "play_arrow" } else { "pause" }, "");
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if self.group_pauses(paused) {
            return;
        }
        if paused { self.ctx.playback.pause() } else { self.ctx.playback.unpause() }
        self.pause_under_cover();
    }

    /// A speed for the show, when its speed is remembered, else for every video.
    pub fn set_speed(&self, rate: f64) {
        if self.not_in_group() {
            return;
        }
        if show_memory::speed_chosen(&self.ctx, rate) {
            self.ctx.playback.set_show_rate(rate);
        } else {
            self.ctx.playback.set_playback_rate(rate);
        }
        self.flash("speed", &rate_name(rate));
    }

    pub fn step_speed(&self, direction: i32) {
        self.set_speed(next_rate(self.now().map_or(1.0, |n| n.rate), direction));
    }

    /// How much later the sound comes, in ms: for what plays, and for its show.
    pub fn set_audio_delay(&self, ms: i32) {
        let ms = audio_delay::set(&self.ctx, ms);
        self.flash("timer", &audio_delay::told(ms, &|key, args| self.tr_args(key, args)));
    }

    /// PLAY-101/146: for the show, when its picture is remembered, else the setting.
    pub fn set_aspect(&self, mode: &str) {
        let own = stream::desktop_aspect_mode(mode);
        if show_memory::picture_chosen(&self.ctx, own) {
            return;
        }
        self.ctx.app().set_aspect_ratio(mode);
        self.ctx.settings.set("video", "aspect", own.into());
        // A chosen mode replaces a zoom by hand, also the mode already saved.
        self.ctx.core.clear_aspect_override(&self.setting());
    }

    /// A zoom by hand (a pinch), until a mode is chosen or the player closes.
    pub fn zoom(&self, mode: Option<String>) {
        self.ctx.core.set_aspect_override(&self.setting(), mode);
    }

    /// 0 lets the player measure and choose (PLAY-034, PLAY-148). The video starts again where it is.
    pub fn set_quality(&self, bitrate: i64) {
        let Some(n) = self.now() else { return };
        if self.qualities(&n).iter().find(|o| o.selected).map(|o| o.bitrate) != Some(bitrate) {
            self.ctx.playback.set_max_streaming_bitrate(bitrate <= 0, bitrate.max(0));
        }
    }

    /// The same item from here in another of its versions (PLAY-047).
    pub fn set_version(self: &Rc<Self>, source: &str) {
        let Some(n) = self.now().filter(|n| n.source.id.as_deref() != Some(source)) else { return };
        if self.group_version(source) {
            return;
        }
        let start = secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks;
        self.cover(&n.item);
        // (Not by way of `play`, which starts things for a group.)
        self.clicked(n.item.id.as_deref());
        self.end_skips();
        self.ctx.playback.play(vec![n.item], PlayOptions { start_ticks: Some(start), media_source_id: Some(source.to_owned()), ..Default::default() });
    }

    /// One frame on or back, while a video is paused.
    pub fn frame_step(&self, back: bool) {
        if self.now().is_some_and(|n| n.paused && n.is_video()) && !self.not_in_group() {
            self.ctx.core.frame_step(back);
        }
    }

    pub fn toggle_remaining(&self) {
        let on = !self.shown(|s| s.show_remaining);
        self.ctx.session.settings.set_enable_video_remaining_time(on);
        self.show(|s| s.show_remaining = on);
    }

    pub fn toggle_favorite(&self) {
        let Some(n) = self.now() else { return };
        let on = !n.item.user_data.as_ref().and_then(|u| u.is_favorite).unwrap_or(false);
        // (It comes back at once as news, like a mark from elsewhere.)
        self.ctx.session.marks.favorite(&n.item, on);
    }
}
