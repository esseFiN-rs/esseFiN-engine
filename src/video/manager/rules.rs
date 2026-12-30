//! What the manager decides without asking anybody.

use std::time::Duration;

use jellyfin_api::models::{MediaSourceInfo, PlayMethod};
use media_rules::retry::Cause;

use crate::video::reporting::{secs_to_ticks, ticks_to_secs};

/// The requested start of the current file (ticks) and whether it was already reloaded once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StartCheck {
    pub(super) target_ticks: i64,
    pub(super) reloaded: bool,
}

impl StartCheck {
    /// A relative seek (J / L, the skip buttons) before the first frame moves the start being
    /// checked with it: playback that then begins at the shifted target is where it should be.
    pub(super) fn shifted(self, delta_secs: f64) -> Option<Self> {
        let target_ticks = self.target_ticks + secs_to_ticks(delta_secs);
        (target_ticks > 0).then_some(Self { target_ticks, ..self })
    }
}

/// What to do when playback of a file that was asked to start at `target_ticks` first reports
/// `reported_ticks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartFix {
    /// Close enough: a keyframe up to 30 s before the target (PLAY-102 keeps hr-seek off), or after it.
    None,
    /// Far off: load the file again at the target (its index is re-read; seeking within a cut-short
    /// index would land on the same wrong cue, an exact seek would decode everything in between).
    Reload,
    /// Still far off after a reload: seek once more, exactly (the file really cannot do better).
    Seek,
}

/// The start-position check (bug: a remote PlayNow at 55:51 played from 15:17 after the mkv cue
/// index read failed half-way).
pub fn start_fix(reported_ticks: i64, target_ticks: i64, reloaded: bool) -> StartFix {
    const TOLERANCE: i64 = 30 * 10_000_000;
    if target_ticks <= 0 || reported_ticks <= 0 || (reported_ticks - target_ticks).abs() <= TOLERANCE {
        return StartFix::None;
    }
    if reloaded { StartFix::Seek } else { StartFix::Reload }
}

/// Where a restarted transcode should seek to (ticks), when its first reported position falls
/// more than half a second short of the requested start: the server began at the keyframe before.
/// Starts past the target (or far before it, i.e. not this restart) are left alone.
pub fn exact_start_seek(reported_ticks: i64, target_ticks: i64) -> Option<i64> {
    let short = target_ticks - reported_ticks;
    (short > 5_000_000 && short < 150_000_000).then_some(target_ticks)
}

/// Duration: the source RunTimeTicks, falling back to the player's duration (PLAY-082).
pub fn effective_duration(run_time_ticks: Option<i64>, player_secs: f64) -> f64 {
    match run_time_ticks.filter(|t| *t > 0) {
        Some(t) => ticks_to_secs(t),
        None => player_secs.max(0.0),
    }
}

/// Another item was started while the stop of the last one was being reported. (Leaving the player
/// during a start raises the number too, but leaves no item in the queue.)
pub(super) fn is_superseded(before: u64, now: u64, has_item: bool) -> bool {
    before != now && has_item
}

/// `nextChapter`: the first chapter starting after `pos` (PLAY-084).
pub fn next_chapter_time(chapters: &[f64], pos: f64) -> Option<f64> {
    chapters.iter().copied().find(|t| *t > pos + 0.5)
}

/// `previousChapter`: 10 s back, then the last chapter starting at or before that; on the first
/// queue item a missing chapter clamps to 0, otherwise `None` means "previous track" (PLAY-084).
pub fn previous_chapter_time(chapters: &[f64], pos: f64, is_first_item: bool) -> Option<f64> {
    let target = pos - 10.0;
    chapters.iter().copied().filter(|t| *t <= target).last().or(is_first_item.then_some(0.0))
}

/// The source of `next` whose Name matches the current version's Name (PLAY-048).
pub fn matching_source_id(sources: &[MediaSourceInfo], name: Option<&str>) -> Option<String> {
    let name = name.filter(|n| !n.is_empty())?;
    sources.iter().find(|s| s.name.as_deref() == Some(name)).and_then(|s| s.id.clone())
}

/// Burned-in subtitles while transcoding (PLAY-059): with `alwaysBurnInSubtitleWhenTranscoding`,
/// a non-direct-play stream whose session transcodes the video marks every subtitle as Encode so
/// later switches restart the stream.
pub fn burn_in_all_subtitles(always_burn_in: bool, play_method: &PlayMethod, transcoding_video_direct: Option<bool>) -> bool {
    always_burn_in && *play_method != PlayMethod::DirectPlay && transcoding_video_direct == Some(false)
}

/// What an error of mpv says about the file, with the text shown for it.
pub(super) fn error_cause(code: i32, began: bool) -> (Cause, &'static str) {
    match code {
        // No output for picture or sound: another file would fail too.
        -14 | -15 => (Cause::Broken, "PlaybackError.PLAYER_ERROR"),
        _ if began => (Cause::Broken, "PlaybackError.NETWORK_ERROR"),
        -16 | -17 => (Cause::File, "PlaybackError.MEDIA_DECODE_ERROR"),
        _ => (Cause::Unopened, "PlaybackError.NETWORK_ERROR"),
    }
}

/// Seconds actually played since the current file started (PLAY-071). Jumps (the resume seek,
/// user seeks, a transcode reload) are not counted: only small forward steps of the clock are.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct VideoCheck {
    last: Option<f64>,
    pub(super) played: f64,
    /// There is a picture, it was said that there is none, or the user is leaving: no more to find.
    over: bool,
}

impl VideoCheck {
    /// Feed a position; returns the seconds played so far.
    pub fn on_position(&mut self, pos: f64) -> f64 {
        if let Some(last) = self.last {
            let step = pos - last;
            if step > 0.0 && step < 1.5 {
                self.played += step;
            }
        }
        self.last = Some(pos);
        self.played
    }

    /// PLAY-071: 3 s have played and `configured` (mpv has an output for the video) is still false.
    /// Said once. It is asked only once too: mpv keeps its output for the next file, and has none
    /// while it ends.
    pub fn finds_no_picture(&mut self, configured: impl FnOnce() -> bool) -> bool {
        if self.over || self.played < 3.0 {
            return false;
        }
        self.over = true;
        !configured()
    }

    /// The picture is there, or a stop was asked for.
    pub fn end(&mut self) {
        self.over = true;
    }
}

/// What a player reset keeps besides the item, the position and the tracks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ResetState {
    pub(super) rate: f64,
    pub(super) auto_bitrate: bool,
}

/// Where a reset starts again (ticks): a live stream joins the broadcast as it is now, anything
/// else goes on at `position` (seconds of the stream) or at the start that was still pending.
pub(super) fn reset_start(live: bool, pending: Option<i64>, position: f64, offset_ticks: i64) -> i64 {
    if live { 0 } else { pending.unwrap_or_else(|| secs_to_ticks(position) + offset_ticks).max(0) }
}

/// The longest wait for the sound output of an unloaded file to close in a reset.
pub(super) const RESET_WAIT: Duration = Duration::from_secs(2);

/// The longest wait for mpv to unload the file: while a sound driver hangs in it, every call into
/// mpv would freeze the window.
pub(super) const RESET_WAIT_BUSY: Duration = Duration::from_secs(10);

/// Whether a reset goes on: `Some(closed)`, or `None` to wait on.
pub(super) fn reset_ready(unloaded: bool, closed: bool, waited: Duration) -> Option<bool> {
    if unloaded && closed {
        Some(true)
    } else if waited >= if unloaded { RESET_WAIT } else { RESET_WAIT_BUSY } {
        Some(false)
    } else {
        None
    }
}

/// Where and how a reset starts again. mpv has no file while the old one closes, so what the user
/// (or the group) asks for meanwhile is kept here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Restart {
    pub(super) ticks: i64,
    pub(super) paused: bool,
    pub(super) live: bool,
}

impl Restart {
    pub(super) fn seek(&mut self, ticks: i64) {
        if !self.live {
            self.ticks = ticks.max(0);
        }
    }

    /// Pause (`true`), go on (`false`) or the other one of the two.
    pub(super) fn pause(&mut self, to: Option<bool>) {
        self.paused = to.unwrap_or(!self.paused);
    }
}

/// The item on its way to mpv: from the moment it is chosen until its file is loaded.
#[derive(Debug, Default)]
pub(super) struct Start {
    pub(super) on: bool,
    /// Stop reports under way.
    pub(super) reporting: u32,
    /// The player was left while one of them was.
    pub(super) left: bool,
}

/// How what was playing ends when the player is left during a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// Nothing was on its way.
    NoStart,
    /// The item before still plays: it ends like at any stop.
    Playing,
    /// It has ended and the server knows.
    Reported,
    /// It has ended and its report is under way.
    Reporting,
}

impl Start {
    pub(super) fn leave(&mut self, playing: bool) -> Left {
        if !std::mem::take(&mut self.on) {
            Left::NoStart
        } else if playing {
            Left::Playing
        } else if self.reporting > 0 {
            self.left = true;
            Left::Reporting
        } else {
            Left::Reported
        }
    }

    /// A stop report is through: true when the player was left meanwhile.
    pub(super) fn reported(&mut self) -> bool {
        self.reporting = self.reporting.saturating_sub(1);
        self.reporting == 0 && std::mem::take(&mut self.left)
    }
}

/// Transcode retry flags (PLAY-068).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryFlags {
    pub enable_direct_stream: bool,
    pub allow_video_stream_copy: bool,
    pub allow_audio_stream_copy: Option<bool>,
}

/// PLAY-068: EnableDirectPlay=false; EnableDirectStream = AllowVideoStreamCopy = remote item and no
/// TranscodeReasons yet; AllowAudioStreamCopy=false when the URL already forbids a stream copy.
/// `None` when the URL already forbids both copies (no retry).
pub fn retry_flags(url: &str, location_remote: bool) -> Option<RetryFlags> {
    let lower = url.to_ascii_lowercase();
    let no_video_copy = lower.contains("allowvideostreamcopy=false");
    let no_audio_copy = lower.contains("allowaudiostreamcopy=false");
    if no_video_copy && no_audio_copy {
        return None;
    }
    let direct = location_remote && !lower.contains("transcodereasons=");
    Some(RetryFlags {
        enable_direct_stream: direct,
        allow_video_stream_copy: direct,
        allow_audio_stream_copy: (no_video_copy || no_audio_copy).then_some(false),
    })
}

/// Translation key for a failed request (PLAY-069): ≥500 → SERVER_ERROR, ≥400 → NO_MEDIA_ERROR.
pub fn error_key(e: &jellyfin_api::Error) -> String {
    match e {
        jellyfin_api::Error::Status { status, .. } if status.as_u16() >= 500 => "PlaybackError.SERVER_ERROR".into(),
        jellyfin_api::Error::Status { status, .. } if status.as_u16() >= 400 => "PlaybackError.NO_MEDIA_ERROR".into(),
        _ => "ErrorDefault".into(),
    }
}

/// The volume reported to the server (`VolumeLevel`): 0..100, a volume above 100 % counts as 100.
pub fn server_volume_level(volume: f64) -> i32 {
    if volume.is_finite() { volume.round().clamp(0.0, 100.0) as i32 } else { 0 }
}

/// Volume steps of the fade-out: −15 per step down to 0 (PLAY-106). Above 100 % the steps grow so
/// the fade still takes at most 7 steps (0.7 s).
pub fn fade_steps(from: f64) -> Vec<f64> {
    let mut v = Vec::new();
    let step = (from / 7.0).ceil().max(15.0);
    let mut x = from;
    while x > 0.0 {
        x = (x - step).max(0.0);
        v.push(x);
    }
    v
}

/// From `from` down to 0 in equal steps.
pub fn fade_evenly(from: f64, steps: usize) -> Vec<f64> {
    (1..=steps).map(|k| from * (steps - k) as f64 / steps as f64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_early_start_is_corrected() {
        // Requested 1:23.0, the transcode began at the keyframe at 1:21.4.
        assert_eq!(exact_start_seek(814_000_000, 830_000_000), Some(830_000_000));
        // Within half a second: fine as it is.
        assert_eq!(exact_start_seek(827_000_000, 830_000_000), None);
        // At or past the target, or nowhere near it: left alone.
        assert_eq!(exact_start_seek(831_000_000, 830_000_000), None);
        assert_eq!(exact_start_seek(0, 830_000_000), None);
    }

    #[test]
    fn far_off_start_reloads_then_seeks() {
        use super::{StartFix, start_fix};
        // The reviewer's run: PlayNow at 3351.81 s, the mkv cue index cut short, playback at 917.125 s.
        assert_eq!(start_fix(9_171_250_000, 33_518_100_000, false), StartFix::Reload);
        assert_eq!(start_fix(9_171_250_000, 33_518_100_000, true), StartFix::Seek);
        // A keyframe a few seconds early (hr-seek off, PLAY-102) or late is fine.
        assert_eq!(start_fix(33_450_000_000, 33_518_100_000, false), StartFix::None);
        assert_eq!(start_fix(33_530_000_000, 33_518_100_000, false), StartFix::None);
        // Far past the target is wrong too.
        assert_eq!(start_fix(40_000_000_000, 33_518_100_000, false), StartFix::Reload);
        // No start asked, or nothing reported yet.
        assert_eq!(start_fix(9_171_250_000, 0, false), StartFix::None);
        assert_eq!(start_fix(0, 33_518_100_000, false), StartFix::None);
    }

    #[test]
    fn relative_seeks_before_the_first_frame_move_the_start_check() {
        use super::{StartCheck, StartFix, start_fix};
        let check = StartCheck { target_ticks: 33_518_100_000, reloaded: false };
        // L three times (+30 s each) before the first frame: playback at 3441.8 s is right…
        let moved = check.shifted(30.0).and_then(|c| c.shifted(30.0)).and_then(|c| c.shifted(30.0)).unwrap();
        assert_eq!(moved.target_ticks, 34_418_100_000);
        assert_eq!(start_fix(34_418_100_000, moved.target_ticks, moved.reloaded), StartFix::None);
        // …and the reviewer's 917 s start is still caught.
        assert_eq!(start_fix(9_171_250_000 + 900_000_000, moved.target_ticks, moved.reloaded), StartFix::Reload);
        // J back past the start: nothing left to check.
        assert_eq!(StartCheck { target_ticks: 50_000_000, reloaded: false }.shifted(-10.0), None);
        assert_eq!(check.shifted(-10.0).unwrap().target_ticks, 33_418_100_000);
    }

    #[test]
    fn a_late_stop_leaves_the_next_item_alone() {
        assert!(!is_superseded(4, 4, true));
        assert!(is_superseded(4, 5, true));
        // The start was given up again: the stop counts.
        assert!(!is_superseded(4, 5, false));
    }

    #[test]
    fn what_an_error_says_about_the_file() {
        // (mpv.h) -13 could not be loaded, -14 no sound output, -15 no video output, -16 nothing
        // to play in it, -17 unknown format.
        for (code, began, cause) in [
            (-13, false, Cause::Unopened),
            (-13, true, Cause::Broken),
            (-14, false, Cause::Broken),
            (-15, true, Cause::Broken),
            (-16, false, Cause::File),
            (-17, false, Cause::File),
            (-17, true, Cause::Broken),
        ] {
            let (got, key) = error_cause(code, began);
            assert_eq!(got, cause, "{code} {began}");
            assert_ne!(crate::text::english(key), key);
        }
    }

    #[test]
    fn an_even_fade_ends_at_nothing() {
        assert_eq!(fade_evenly(80.0, 4), [60.0, 40.0, 20.0, 0.0]);
        assert_eq!(fade_evenly(80.0, 1), [0.0]);
        assert_eq!(fade_evenly(100.0, 30).len(), 30);
    }

    #[test]
    fn video_check_counts_played_seconds_not_position() {
        // Resume at 328 s: the first positions are far from 0 but nothing has played yet.
        let mut c = VideoCheck::default();
        assert_eq!(c.on_position(328.2), 0.0);
        assert!(c.on_position(328.4) < 0.3);
        // A seek (large jump) is not playback.
        assert!(c.on_position(600.0) < 0.3);
        let mut played = 0.0;
        for k in 1..=15 {
            played = c.on_position(600.0 + k as f64 * 0.25);
        }
        assert!((played - 3.95).abs() < 1e-6, "{played}");
        // Backwards jumps are ignored too.
        assert_eq!(c.on_position(10.0), played);
    }

    /// Every way to play 4 s, and then to stop: mpv reports positions until it has stopped, while
    /// its output is gone already.
    #[test]
    fn a_video_that_was_left_did_not_fail() {
        let play = |c: &mut VideoCheck, configured: bool| {
            (0..=16).fold(0, |n, k| {
                c.on_position(k as f64 * 0.25);
                n + c.finds_no_picture(|| configured) as i32
            })
        };
        // After "Next" there is no event for the output, mpv still has it.
        let mut c = VideoCheck::default();
        assert_eq!((play(&mut c, true), c.finds_no_picture(|| false)), (0, false));
        // Left before the 3 s were over.
        let mut c = VideoCheck::default();
        c.end();
        assert_eq!(play(&mut c, false), 0);
        // No picture at all is said, once.
        assert_eq!(play(&mut VideoCheck::default(), false), 1);
    }

    #[test]
    fn leaving_during_a_start_ends_what_played_once() {
        let mut s = Start::default();
        assert_eq!(s.leave(true), Left::NoStart, "a plain stop");
        // "Next", then Back at once: the item before still plays and ends like at any stop.
        s.on = true;
        assert_eq!(s.leave(true), Left::Playing);
        assert_eq!(s.leave(true), Left::NoStart, "told once");
        // Back while its stop is being reported: `Stopped` follows the report.
        s.on = true;
        s.reporting = 1;
        assert_eq!(s.leave(false), Left::Reporting);
        assert!(s.reported());
        assert!(!s.reported());
        // Back while the next stream is negotiated: nothing else would tell.
        s.on = true;
        assert_eq!(s.leave(false), Left::Reported);
        // Not left: the report changes nothing.
        s.on = true;
        s.reporting = 1;
        assert!(!s.reported());
        assert!(s.on);
    }

    #[test]
    fn a_reset_takes_what_is_pressed_meanwhile() {
        let start = Restart { ticks: secs_to_ticks(100.0), paused: false, live: false };
        let mut r = start;
        r.pause(None);
        assert!(r.paused);
        r.pause(None);
        r.pause(Some(true));
        assert!(r.paused);
        r.seek(r.ticks + secs_to_ticks(10.0));
        r.seek(r.ticks + secs_to_ticks(10.0));
        assert_eq!(r.ticks, secs_to_ticks(120.0));
        r.seek(-5);
        assert_eq!(r.ticks, 0);
        let mut live = Restart { ticks: 0, live: true, ..start };
        live.seek(secs_to_ticks(50.0));
        assert_eq!(live.ticks, 0, "live television joins the broadcast");
    }

    #[test]
    fn a_reset_waits_for_mpv_without_calling_it() {
        let s = Duration::from_secs;
        assert_eq!(reset_ready(true, true, s(0)), Some(true));
        assert_eq!(reset_ready(true, false, s(1)), None);
        assert_eq!(reset_ready(true, false, s(2)), Some(false));
        // A sound driver that hangs in the unload: calls into mpv would freeze the window.
        assert_eq!(reset_ready(false, false, s(5)), None);
        assert_eq!(reset_ready(false, true, s(5)), None);
        assert_eq!(reset_ready(false, false, s(10)), Some(false));
    }

    #[test]
    fn a_reset_goes_on_where_it_was() {
        let secs = |s: f64| secs_to_ticks(s);
        assert_eq!(reset_start(false, None, 125.5, 0), secs(125.5));
        // A transcode that began inside the item counts from its own start.
        assert_eq!(reset_start(false, None, 20.0, secs(600.0)), secs(620.0));
        // Reset before the first frame: the start that was asked for, not 0.
        assert_eq!(reset_start(false, Some(secs(900.0)), 0.0, 0), secs(900.0));
        assert_eq!(reset_start(false, None, -0.1, 0), 0);
        // Live television joins the broadcast as it is now.
        assert_eq!(reset_start(true, Some(secs(30.0)), 400.0, 0), 0);
    }

    #[test]
    fn retry_rules() {
        let r = retry_flags("http://s/Videos/a/stream.mkv?Static=true", false).unwrap();
        assert_eq!(r, RetryFlags { enable_direct_stream: false, allow_video_stream_copy: false, allow_audio_stream_copy: None });
        let r = retry_flags("http://s/master.m3u8?x=1", true).unwrap();
        assert!(r.enable_direct_stream && r.allow_video_stream_copy);
        let r = retry_flags("http://s/master.m3u8?TranscodeReasons=X&AllowVideoStreamCopy=false", true).unwrap();
        assert!(!r.enable_direct_stream);
        assert_eq!(r.allow_audio_stream_copy, Some(false));
        assert!(retry_flags("http://s/m.m3u8?allowVideoStreamCopy=false&allowAudioStreamCopy=false", false).is_none());
    }

    #[test]
    fn error_keys() {
        let e = |c: u16| jellyfin_api::Error::Status { status: jellyfin_api::StatusCode::from_u16(c).unwrap(), body: String::new() };
        assert_eq!(error_key(&e(503)), "PlaybackError.SERVER_ERROR");
        assert_eq!(error_key(&e(404)), "PlaybackError.NO_MEDIA_ERROR");
        assert_eq!(error_key(&jellyfin_api::Error::Other("x".into())), "ErrorDefault");
    }

    #[test]
    fn duration_prefers_runtime_ticks() {
        assert_eq!(effective_duration(Some(36_000_000_000), 3599.5), 3600.0);
        assert_eq!(effective_duration(None, 42.0), 42.0);
        assert_eq!(effective_duration(Some(0), 42.0), 42.0);
    }

    #[test]
    fn chapter_navigation() {
        let ch = [0.0, 60.0, 120.0];
        assert_eq!(next_chapter_time(&ch, 30.0), Some(60.0));
        assert_eq!(next_chapter_time(&ch, 130.0), None);
        // 10 s back from 65 s → 55 s → chapter at 0.
        assert_eq!(previous_chapter_time(&ch, 65.0, false), Some(0.0));
        assert_eq!(previous_chapter_time(&ch, 125.0, false), Some(60.0));
        assert_eq!(previous_chapter_time(&[], 5.0, true), Some(0.0));
        assert_eq!(previous_chapter_time(&[], 5.0, false), None);
    }

    #[test]
    fn version_matching_by_name() {
        let src = |id: &str, name: &str| MediaSourceInfo { id: Some(id.into()), name: Some(name.into()), ..Default::default() };
        let sources = [src("a", "1080p"), src("b", "4K")];
        assert_eq!(matching_source_id(&sources, Some("4K")), Some("b".into()));
        assert_eq!(matching_source_id(&sources, Some("720p")), None);
        assert_eq!(matching_source_id(&sources, None), None);
    }

    #[test]
    fn burn_in_rule() {
        assert!(burn_in_all_subtitles(true, &PlayMethod::Transcode, Some(false)));
        assert!(!burn_in_all_subtitles(true, &PlayMethod::Transcode, Some(true)));
        assert!(!burn_in_all_subtitles(true, &PlayMethod::DirectPlay, Some(false)));
        assert!(!burn_in_all_subtitles(false, &PlayMethod::Transcode, Some(false)));
        assert!(!burn_in_all_subtitles(true, &PlayMethod::DirectStream, None));
    }

    #[test]
    fn fade() {
        assert_eq!(fade_steps(40.0), vec![25.0, 10.0, 0.0]);
        assert!(fade_steps(0.0).is_empty());
        assert_eq!(fade_steps(100.0).len(), 7);
        let loud = fade_steps(400.0);
        assert_eq!(loud.len(), 7, "{loud:?}");
        assert_eq!(loud.last(), Some(&0.0));
        assert!(loud.windows(2).all(|w| w[1] < w[0]));
    }

    #[test]
    fn server_volume_level_stays_within_0_to_100() {
        assert_eq!(server_volume_level(42.4), 42);
        assert_eq!(server_volume_level(250.0), 100);
        assert_eq!(server_volume_level(-1.0), 0);
    }
}
