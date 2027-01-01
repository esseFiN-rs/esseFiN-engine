//! A video that stopped with an error, or began in the wrong place (PLAY-068…PLAY-070).

use jellyfin_api::models::LocationType;
use media_rules::retry::Cause;
use tokio::task::spawn_local;

use super::rules::{Left, ResetState, StartCheck, StartFix, VideoCheck, error_cause, retry_flags, start_fix};
use super::{FailedPlay, Failure, Manager, PlaybackEvent, StreamChange};
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};

/// The same file ended twice within this (ticks): it is shorter than the server says.
const SAME_PLACE: i64 = 5 * 10_000_000;

impl Manager {
    /// A video of the server in the player: after an error it can be tried again.
    pub(super) fn is_player_video(&self) -> bool {
        let i = self.inner.borrow();
        i.play_options.fullscreen && i.now.as_ref().is_some_and(|n| n.is_video() && n.item.id.is_some())
    }

    /// What plays stopped with an error. The queue stays, and the player asks what to do.
    pub(super) fn failed(&self, reason: &str, cause: Cause) {
        let (convertible, server) = {
            let mut guard = self.inner.borrow_mut();
            let i = &mut *guard;
            let (Some(n), Some(id)) = (i.now.as_ref(), i.queue.current_id().map(str::to_owned)) else { return };
            let live = n.is_live();
            let server = n.stream.url.starts_with("http");
            let convert = retry_flags(&n.stream.url, n.item.location_type == Some(LocationType::Remote))
                .filter(|_| server && n.source.supports_transcoding.unwrap_or(false));
            let at = i.sought.or(i.exact_start).unwrap_or(if i.began {
                secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks
            } else {
                i.start_ticks
            });
            i.failure = Some(Failure {
                play: FailedPlay { playlist_item_id: id, at_ticks: if live { 0 } else { at.max(0) }, audio: n.audio_index, subtitle: n.chosen_subtitle() },
                source_id: n.source.id.clone().filter(|_| !live),
                max_bitrate: n.max_bitrate,
                retry: i.used_retry,
                convert,
                change: (i.began || i.last_start_stream_change)
                    .then_some(StreamChange { live_stream_id: None, reset: Some(ResetState { rate: n.rate, auto_bitrate: n.auto_bitrate }) }),
                picked: i.subtitle_picked,
            });
            // (A file that did play and can't be opened now is no matter of its format.)
            let played = cause == Cause::Unopened && i.direct_ok.is_some() && i.direct_ok.as_deref() == i.queue.current_id();
            (convert.is_some() && !played, server)
        };
        log::warn!("playback failed: {reason} ({cause:?})");
        self.emit(PlaybackEvent::Failed { reason: reason.to_owned(), cause, convertible, server });
    }

    /// The file ended: with an error, or cut off (mpv reports a broken connection as an end)?
    pub(super) fn note_failure(&self, reason: &mpv::EndFileReason) {
        if !self.is_player_video() {
            return;
        }
        let began = self.inner.borrow().began;
        let (cause, key) = match reason {
            mpv::EndFileReason::Error(code) => error_cause(*code, began),
            mpv::EndFileReason::Eof => match self.cut_off() {
                Some(cause) => (cause, "PlaybackError.NETWORK_ERROR"),
                None => return,
            },
            _ => return,
        };
        self.failed(key, cause);
    }

    pub(super) fn cut_off(&self) -> Option<Cause> {
        let mut guard = self.inner.borrow_mut();
        let i = &mut *guard;
        let (n, id) = (i.now.as_ref()?, i.queue.current_id()?.to_owned());
        if !n.stream.url.starts_with("http") {
            return None;
        }
        let at = i.sought.unwrap_or(secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks);
        if !media_rules::retry::cut_short(ticks_to_secs(at), n.duration, n.is_live()) {
            return None;
        }
        let same = i.cut_at.as_ref().is_some_and(|(item, t)| *item == id && (t - at).abs() <= SAME_PLACE);
        i.cut_at = Some((id, at));
        match same {
            false => Some(Cause::Cut),
            // Not one picture, twice.
            true if !i.began && at < 10_000_000 => Some(Cause::Unopened),
            // The same place again: the file is shorter than the server says.
            true => None,
        }
    }

    /// The video that stopped with an error and waits for an answer.
    pub fn last_failure(&self) -> Option<FailedPlay> {
        self.inner.borrow().failure.as_ref().map(|f| f.play.clone())
    }

    /// Play the failed video again where it was, with the same tracks, in the same queue.
    pub fn try_again(&self, f: FailedPlay) {
        self.start_again(f, false);
    }

    /// [`Manager::try_again`], but the server converts the file (PLAY-068).
    pub fn try_converted(&self, f: FailedPlay) {
        self.start_again(f, true);
    }

    pub(super) fn start_again(&self, f: FailedPlay, convert: bool) {
        {
            let mut i = self.inner.borrow_mut();
            if !i.queue.set_current(&f.playlist_item_id) {
                return;
            }
            let failure = i.failure.take().filter(|x| x.play.playlist_item_id == f.playlist_item_id);
            i.play_next_after_ended = true;
            i.changing_stream = false;
            i.start.on = true;
            i.play_options.media_source_id = None;
            if let Some(x) = failure {
                i.play_options.media_source_id = x.source_id;
                i.bitrate_override = x.max_bitrate.filter(|_| x.change.is_some()).map(|b| (b, false));
                i.retry = if convert { x.convert.or(x.retry) } else { x.retry };
                i.stream_change = x.change;
                i.picked_before = Some(x.picked);
            }
        }
        log::info!("try again at {:.1} s{}", ticks_to_secs(f.at_ticks), if convert { ", converted" } else { "" });
        // A pause of the file that failed ended with it.
        self.player.play();
        let this = self.clone();
        spawn_local(async move { this.start_current(f.at_ticks, f.audio, f.subtitle, true).await });
    }

    /// The failed video is not tried again: the queue ends as after a stop. False when none waits.
    pub fn give_up(&self) -> bool {
        if self.inner.borrow().failure.is_some() {
            self.ask();
        }
        self.forget_failure()
    }

    pub(super) fn forget_failure(&self) -> bool {
        let told = {
            let mut i = self.inner.borrow_mut();
            if i.failure.take().is_none() {
                return false;
            }
            i.play_next_after_ended = false;
            i.stop_after = false;
            i.queue.clear();
            if i.now.is_some() {
                // `on_stopped` is on its way.
                true
            } else if i.start.reporting > 0 {
                i.start.left = true;
                true
            } else {
                false
            }
        };
        self.emit(PlaybackEvent::Queue);
        if !told {
            self.tell_left(Left::Reported);
        }
        true
    }

    /// The file can't be played (PLAY-069): stop, then ask or alert.
    pub(super) fn fatal(&self, key: &str) {
        if self.is_player_video() {
            self.failed(key, Cause::File);
            self.player.stop();
            return;
        }
        self.inner.borrow_mut().play_next_after_ended = false;
        self.player.stop();
        self.fail(key);
    }

    /// Where a file started at a position really began: reload it (once) or seek when playback
    /// began far from where it was asked to (see [`start_fix`]).
    pub(super) fn check_start(&self, pos: f64) {
        // Taken whatever the position: one check per load (a later restart, e.g. after a seek,
        // is not the start of the file).
        let (check, offset) = {
            let mut i = self.inner.borrow_mut();
            let offset = i.now.as_ref().map(|n| n.stream.transcoding_offset_ticks).unwrap_or(0);
            (i.start_check.take(), offset)
        };
        let Some(check) = check else { return };
        let reported = secs_to_ticks(pos.max(0.0)) + offset;
        match start_fix(reported, check.target_ticks, check.reloaded) {
            StartFix::None => {}
            StartFix::Seek => {
                log::warn!("start: still at {:.1} s after a reload (asked {:.1} s): seeking", ticks_to_secs(reported), ticks_to_secs(check.target_ticks));
                self.seek_ticks(check.target_ticks);
            }
            StartFix::Reload => {
                let load = self.inner.borrow().last_load.clone();
                let Some((url, opts)) = load else { return };
                log::warn!("start: playback began at {:.1} s, asked {:.1} s: reloading the file", ticks_to_secs(reported), ticks_to_secs(check.target_ticks));
                {
                    let mut i = self.inner.borrow_mut();
                    i.start_check = Some(StartCheck { reloaded: true, ..check });
                    i.video_check = VideoCheck::default();
                    if let Some(n) = i.now.as_mut() {
                        n.position = ticks_to_secs(check.target_ticks - offset).max(0.0);
                    }
                }
                if let Err(e) = self.player.load(&url, opts) {
                    log::warn!("start: reload failed: {e}");
                    self.inner.borrow_mut().start_check = None;
                    self.seek_ticks(check.target_ticks);
                }
            }
        }
    }
}
