//! "Reset player": everything is taken down and starts again where it was (KUR-061).

use std::time::Duration;

use jellyfin_api::models::{MediaStreamType, PlayMethod};
use tokio::task::spawn_local;
use tokio::time::sleep;

use super::report::stop_active_encodings;
use super::rules::{Left, ResetState, Restart, reset_ready, reset_start};
use super::{Manager, PlaybackEvent, StreamChange};
use crate::video::reporting::ticks_to_secs;

impl Manager {
    /// Hand a request to the reset that waits for mpv to close. False when none does.
    pub(super) fn during_reset(&self, f: impl FnOnce(&mut Restart)) -> bool {
        self.inner.borrow_mut().restart.as_mut().map(f).is_some()
    }

    /// A reset runs.
    pub fn is_resetting(&self) -> bool {
        self.inner.borrow().resetting
    }

    /// Reset the player: take the current playback down completely (file, decoder, filters, sound
    /// output, stream session) and start the same item again where it was, with the same tracks,
    /// speed, volume, quality and pause state. The queue and the page stay. Returns false when
    /// there is nothing to reset or a reset runs already.
    pub fn reset_player(&self) -> bool {
        let Some(n) = self.now_playing().filter(|n| n.item.id.is_some()) else { return false };
        if self.inner.borrow().resetting || self.inner.borrow().changing_stream {
            return false;
        }
        self.drop_prefetch();
        let live = n.is_live();
        let mpv = self.player.mpv();
        let paused = mpv.get_bool("pause").unwrap_or(n.paused) && !live;
        let state = ResetState { rate: mpv.get_f64("speed").unwrap_or(n.rate), auto_bitrate: n.auto_bitrate };
        let (ticks, generation, retry) = {
            let mut i = self.inner.borrow_mut();
            i.resetting = true;
            i.changing_stream = true;
            i.progress_timer = None;
            let pending = i.exact_start.take().or(i.start_check.take().map(|c| c.target_ticks));
            let ticks = reset_start(live, pending, n.position, n.stream.transcoding_offset_ticks);
            i.restart = Some(Restart { ticks, paused, live });
            (ticks, i.generation, i.used_retry)
        };
        log::info!("player reset: {:.1} s{}{}", ticks_to_secs(ticks), if live { ", live" } else { "" }, if paused { ", paused" } else { "" });
        if n.stream.play_method == PlayMethod::Transcode
            && let (Some(api), Some(psid)) = ((self.deps.api)(), n.stream.play_session_id.clone())
        {
            tokio::spawn(async move { stop_active_encodings(&api, &psid).await });
        }
        self.player.stop_quietly();
        let this = self.clone();
        spawn_local(async move {
            let began = std::time::Instant::now();
            let closed = loop {
                // The player was left, or something else was started meanwhile.
                if !this.inner.borrow().resetting || this.inner.borrow().generation != generation {
                    this.inner.borrow_mut().restart = None;
                    return;
                }
                let (unloaded, closed) = this.player.shut_down();
                if let Some(closed) = reset_ready(unloaded, closed, began.elapsed()) {
                    break closed;
                }
                sleep(Duration::from_millis(30)).await;
            };
            let Some(restart) = this.inner.borrow_mut().restart.take() else { return };
            log::info!("player reset: {} after {} ms", if closed { "closed" } else { "still open" }, began.elapsed().as_millis());
            if let Some(ctx) = this.ctx() {
                this.player.rebuild_sound(&|sec, key| ctx.settings.get(sec, key));
            }
            // The file's own `pause` ended with it.
            if restart.paused { this.player.pause() } else { this.player.play() }
            // The tracks as they are now: they may have been changed meanwhile.
            let (audio, subtitle) = this.now_playing().map_or((n.audio_index, n.chosen_subtitle()), |m| (m.audio_index, m.chosen_subtitle()));
            {
                let mut i = this.inner.borrow_mut();
                i.play_options.media_source_id = n.source.id.clone().filter(|_| !live);
                i.bitrate_override = n.max_bitrate.map(|b| (b, n.auto_bitrate));
                i.retry = retry;
                i.stream_change = Some(StreamChange { live_stream_id: None, reset: Some(state) });
            }
            this.start_current(restart.ticks, audio, subtitle, true).await;
            // (Else the start failed, the player was left or another item was chosen.)
            let now = this.now_playing().filter(|_| this.inner.borrow().generation == generation + 1);
            if now.is_none() {
                return;
            }
            if !closed {
                this.player.reload_output();
            }
            // An opened live stream forgets the chosen audio track.
            if let Some(a) = audio
                && let Some(m) = now.filter(|m| m.item.id == n.item.id && m.audio_index != Some(a) && m.stream.play_method != PlayMethod::Transcode)
                && m.source.media_streams.iter().flatten().any(|s| s.r#type == Some(MediaStreamType::Audio) && s.index == Some(a))
            {
                this.set_audio_stream_index(a);
            }
        });
        true
    }

    /// The player is left during a reset: no file is loaded that would end, so the item ends here.
    pub(super) fn cancel_reset(&self) {
        let left = {
            let mut i = self.inner.borrow_mut();
            i.resetting = false;
            i.restart = None;
            i.changing_stream = false;
            i.stream_change = None;
            i.play_next_after_ended = false;
            i.generation += 1;
            i.queue.clear();
            i.start.on = true;
            let playing = i.now.is_some();
            i.start.leave(playing)
        };
        self.player.stop();
        self.emit(PlaybackEvent::Queue);
        if left == Left::Playing {
            let this = self.clone();
            spawn_local(async move { this.on_stopped(false).await });
        } else {
            self.tell_left(left);
        }
    }
}
