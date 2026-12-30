//! Typed views built from the mpv replies and the app's own state each tick: the demuxer cache,
//! render pass timings, frame accounting, the GPU frame budget and the Jellyfin / app facts.

use jellyfin_api::models::{MediaSourceInfo, SessionInfoDto};
use mpv::Node;

use super::process::ProcessStats;
use super::renderer::RendererInfo;
use super::series::Summary;
use super::source::PropSource;
use crate::video::device_profile::ProfileSettings;
use crate::video::stream::{Endpoint, StreamInfo};

/// `demuxer-cache-state`, every field the panel uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheState {
    pub fw_bytes: Option<f64>,
    pub total_bytes: Option<f64>,
    pub file_cache_bytes: Option<f64>,
    pub cache_end: Option<f64>,
    pub reader_pts: Option<f64>,
    pub cache_duration: Option<f64>,
    /// Bytes per second.
    pub raw_input_rate: Option<f64>,
    pub eof: bool,
    pub underrun: bool,
    pub idle: bool,
    pub bof_cached: bool,
    pub eof_cached: bool,
    /// `(type, cache-duration)` per stream.
    pub per_stream: Vec<(String, f64)>,
    pub seekable: Vec<(f64, f64)>,
    pub low_level_seeks: Option<i64>,
    pub byte_level_seeks: Option<i64>,
    pub debug_seeking: Option<bool>,
    pub ts_last: Option<f64>,
}

impl CacheState {
    pub fn parse(n: &Node) -> CacheState {
        let f = |k: &str| n.get(k).and_then(Node::as_f64).filter(|v| v.is_finite());
        let b = |k: &str| n.get(k).and_then(Node::as_bool).unwrap_or(false);
        CacheState {
            fw_bytes: f("fw-bytes"),
            total_bytes: f("total-bytes"),
            file_cache_bytes: f("file-cache-bytes"),
            cache_end: f("cache-end"),
            reader_pts: f("reader-pts"),
            cache_duration: f("cache-duration"),
            raw_input_rate: f("raw-input-rate"),
            eof: b("eof"),
            underrun: b("underrun"),
            idle: b("idle"),
            bof_cached: b("bof-cached"),
            eof_cached: b("eof-cached"),
            per_stream: n
                .get("ts-per-stream")
                .and_then(Node::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| Some((s.get("type")?.as_str()?.to_string(), s.get("cache-duration")?.as_f64()?)))
                        .collect()
                })
                .unwrap_or_default(),
            seekable: n
                .get("seekable-ranges")
                .and_then(Node::as_array)
                .map(|a| a.iter().filter_map(|r| Some((r.get("start")?.as_f64()?, r.get("end")?.as_f64()?))).collect())
                .unwrap_or_default(),
            low_level_seeks: n.get("debug-low-level-seeks").and_then(Node::as_i64),
            byte_level_seeks: n.get("debug-byte-level-seeks").and_then(Node::as_i64),
            debug_seeking: n.get("debug-seeking").and_then(Node::as_bool),
            ts_last: f("debug-ts-last"),
        }
    }

    /// Seconds buffered ahead of the reader: `cache-end − reader-pts`, else `cache-duration`.
    pub fn readahead(&self) -> Option<f64> {
        match (self.cache_end, self.reader_pts) {
            (Some(e), Some(r)) => Some((e - r).max(0.0)),
            _ => self.cache_duration,
        }
    }
}

/// One render pass of `vo-passes`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pass {
    pub desc: String,
    /// Nanoseconds.
    pub last: f64,
    pub avg: f64,
    pub peak: f64,
    pub samples: Vec<f64>,
    /// `count`: how many of `samples` hold measurements (missing = all of them).
    pub count: Option<usize>,
}

impl Pass {
    /// The samples oldest → newest, in the ring order `stats.lua` `generate_graph` walks: the
    /// newest at `samples[count]` (1-based), then back through a ring of `count` entries. With
    /// the ring as long as `count`, that walk is the first `count` samples in index order (each
    /// renderer exports its history oldest first, `command.c` `get_frame_perf`); samples past
    /// `count` are not measurements.
    pub fn ordered_samples(&self) -> &[f64] {
        let len = self.count.map_or(self.samples.len(), |c| c.min(self.samples.len()));
        &self.samples[..len]
    }
}

/// `vo-passes`: per frame type, the passes in order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PassTimings {
    pub fresh: Vec<Pass>,
    pub redraw: Vec<Pass>,
}

impl PassTimings {
    pub fn parse(n: &Node) -> PassTimings {
        let passes = |k: &str| -> Vec<Pass> {
            n.get(k)
                .and_then(Node::as_array)
                .map(|a| {
                    a.iter()
                        .map(|p| Pass {
                            desc: p.get("desc").and_then(Node::as_str).unwrap_or_default().to_string(),
                            last: p.get("last").and_then(Node::as_f64).unwrap_or(0.0),
                            avg: p.get("avg").and_then(Node::as_f64).unwrap_or(0.0),
                            peak: p.get("peak").and_then(Node::as_f64).unwrap_or(0.0),
                            samples: p
                                .get("samples")
                                .and_then(Node::as_array)
                                .map(|s| s.iter().filter_map(Node::as_f64).collect())
                                .unwrap_or_default(),
                            count: p.get("count").and_then(Node::as_i64).and_then(|c| usize::try_from(c).ok()),
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        PassTimings { fresh: passes("fresh"), redraw: passes("redraw") }
    }

    pub fn is_empty(&self) -> bool {
        self.fresh.is_empty() && self.redraw.is_empty()
    }

    /// Σlast, Σavg, Σpeak of the `fresh` passes, in ns.
    pub fn totals(&self) -> (f64, f64, f64) {
        totals(&self.fresh)
    }
}

pub fn totals(passes: &[Pass]) -> (f64, f64, f64) {
    passes.iter().fold((0.0, 0.0, 0.0), |(l, a, p), x| (l + x.last, a + x.avg, p + x.peak))
}

/// Which interval the GPU frame budget is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetKind {
    /// mpv renders every vsync (display sync with interpolation).
    Vsync,
    /// One render per content frame.
    Content,
}

/// The GPU frame budget in ms: the vsync interval when mpv renders every vsync (display sync and
/// interpolation on), else the content frame interval.
pub fn frame_budget(display_fps: Option<f64>, content_fps: Option<f64>, display_sync: bool, interpolation: bool) -> Option<(f64, BudgetKind)> {
    let vsync = display_fps.filter(|f| *f > 0.0).map(|f| 1000.0 / f);
    let content = content_fps.filter(|f| *f > 0.0).map(|f| 1000.0 / f);
    if display_sync && interpolation {
        vsync.map(|v| (v, BudgetKind::Vsync)).or(content.map(|c| (c, BudgetKind::Content)))
    } else {
        content.map(|c| (c, BudgetKind::Content)).or(vsync.map(|v| (v, BudgetKind::Vsync)))
    }
}

/// GPU load tone against the budget: warn above 70 %, bad above 100 %.
pub fn budget_tone(ms: f64, budget: f64) -> super::renderer::Tone {
    use super::renderer::Tone;
    if budget <= 0.0 {
        Tone::Normal
    } else if ms > budget {
        Tone::Bad
    } else if ms > budget * 0.7 {
        Tone::Warn
    } else {
        Tone::Normal
    }
}

/// Frames played, accumulated by the app on every tick (never `estimated-frame-number` itself,
/// which is position × fps and jumps with seeks).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameAccounting {
    pub played: u64,
    last: Option<(i64, f32)>,
    last_seek: Option<f32>,
    /// mpv's drop counters (output, decoder) when `played` started counting, and now. mpv counts
    /// drops from the start of the file, `played` only while the panel is open: percentages use
    /// the drops of the same span.
    drops_base: Option<(i64, i64)>,
    drops_now: (i64, i64),
}

/// The playback state at one tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickState {
    pub paused: bool,
    pub core_idle: bool,
    pub seeking: bool,
    pub buffering: bool,
}

impl TickState {
    pub fn playing(&self) -> bool {
        !self.paused && !self.core_idle && !self.seeking && !self.buffering
    }
}

impl FrameAccounting {
    pub fn note_seek(&mut self, t: f32) {
        self.last_seek = Some(t);
    }

    /// Whether `t` is within a second after the last seek.
    pub fn settling(&self, t: f32) -> bool {
        self.last_seek.is_some_and(|s| t - s < 1.0 && t >= s)
    }

    /// Account one tick: add Δframe when playing, not settling after a seek, and
    /// 0 < Δ ≤ 2 × fps × Δt.
    pub fn tick(&mut self, frame: Option<i64>, t: f32, fps: Option<f64>, st: TickState) {
        let Some(frame) = frame else {
            self.last = None;
            return;
        };
        if st.seeking {
            self.note_seek(t);
        }
        if let (Some((pf, pt)), Some(fps)) = (self.last, fps.filter(|f| *f > 0.0)) {
            let d = frame - pf;
            let dt = (t - pt).max(0.0) as f64;
            if st.playing() && !self.settling(t) && d > 0 && (d as f64) <= 2.0 * fps * dt {
                self.played += d as u64;
            }
        }
        self.last = Some((frame, t));
    }

    pub fn reset(&mut self) {
        *self = FrameAccounting::default();
    }

    /// The current drop counters (`frame-drop-count`, `decoder-frame-drop-count`). The first
    /// known values are the baseline of the span `played` covers.
    pub fn note_drops(&mut self, vo: Option<i64>, dec: Option<i64>) {
        if vo.is_none() && dec.is_none() {
            return;
        }
        let now = (vo.unwrap_or(0).max(0), dec.unwrap_or(0).max(0));
        let base = self.drops_base.get_or_insert(now);
        // Counters restarted (a new file before the reset reached here): rebase.
        base.0 = base.0.min(now.0);
        base.1 = base.1.min(now.1);
        self.drops_now = now;
    }

    /// Drops (output, decoder) over the span `played` covers.
    pub fn window_drops(&self) -> Option<(i64, i64)> {
        self.drops_base.map(|b| (self.drops_now.0 - b.0, self.drops_now.1 - b.1))
    }

    /// The span covers every drop of the file (nothing had dropped before counting started).
    pub fn whole_file(&self) -> bool {
        self.drops_base == Some((0, 0))
    }
}

/// Whether an A–V sample is kept: not while seeking, paused or buffering, nor in the second
/// after a seek.
pub fn keep_avsync(st: TickState, settling: bool) -> bool {
    !st.paused && !st.seeking && !st.buffering && !settling
}

/// A–V sync tone: PCM output warns when |mean| > 40 ms; with S/PDIF passthrough only when
/// σ > 15 ms or |mean| > 150 ms (a constant offset is normal there).
pub fn avsync_tone(mean_ms: f64, sd_ms: f64, passthrough: bool) -> super::renderer::Tone {
    use super::renderer::Tone;
    let warn = if passthrough { sd_ms > 15.0 || mean_ms.abs() > 150.0 } else { mean_ms.abs() > 40.0 };
    if warn { Tone::Warn } else { Tone::Normal }
}

/// What the app knows about the current play (from `NowPlaying`).
#[derive(Debug, Clone)]
pub struct PlayFacts {
    pub item_id: String,
    pub is_video: bool,
    pub is_audio: bool,
    pub source: MediaSourceInfo,
    pub stream: StreamInfo,
    pub audio_index: Option<i32>,
    pub subtitle_index: Option<i32>,
    pub max_bitrate: Option<i64>,
    pub auto_bitrate: bool,
    pub duration: f64,
    pub position: f64,
}

impl Default for PlayFacts {
    fn default() -> Self {
        PlayFacts {
            item_id: String::new(),
            is_video: false,
            is_audio: false,
            source: MediaSourceInfo::default(),
            stream: StreamInfo {
                url: String::new(),
                play_method: jellyfin_api::models::PlayMethod::DirectPlay,
                play_session_id: None,
                media_source_id: None,
                live_stream_id: None,
                transcoding_offset_ticks: 0,
                is_hls: false,
            },
            audio_index: None,
            subtitle_index: None,
            max_bitrate: None,
            auto_bitrate: false,
            duration: 0.0,
            position: 0.0,
        }
    }
}

/// App-side facts of one tick.
#[derive(Debug, Clone, Default)]
pub struct AppFacts {
    pub play: Option<PlayFacts>,
    pub session: Option<SessionInfoDto>,
    pub endpoint: Option<Endpoint>,
    pub server_url: Option<String>,
    pub connection_mode: Option<String>,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    /// Frames the app presented per second (embedded).
    pub ui_fps: Option<f64>,
    /// Automatic refresh-rate switching is on (`video.refreshrate.auto_switch`).
    pub refresh_auto: bool,
    /// The rate a switched display returns to after playback (a switch is in effect).
    pub refresh_restore: Option<f64>,
    /// One line per known screen.
    pub screens: Vec<String>,
    pub window: Option<String>,
    pub current_screen: Option<String>,
    pub app_name: String,
    pub app_version: String,
    pub platform: String,
    pub user_agent: String,
    pub normalization_db: Option<f64>,
    /// Raw bitrate measurement and its age in seconds.
    pub bitrate_test: Option<(f64, f64)>,
    pub quality_cap: Option<i64>,
    pub client_api: Option<String>,
    pub libmpv_path: Option<String>,
    pub process: Option<ProcessStats>,
    pub api_latency: Option<Summary>,
    pub api_latency_last: Option<f64>,
    pub profile: Option<ProfileSettings>,
    pub audio_delay_setting_ms: Option<f64>,
    pub ui_language: String,
    /// Native mode ignores the Dolby Vision transcode forcing.
    pub native_output: bool,
    /// The output, as the program reports it.
    pub output: super::output::Output,
    /// Lines of the user's mpv configuration ("12 options from mpv.conf").
    pub mpv_conf_options: Option<usize>,
}

/// Derived values of one tick.
#[derive(Debug, Clone, Default)]
pub struct Derived {
    pub cache: Option<CacheState>,
    pub passes: Option<PassTimings>,
    /// GPU timings were asked for but no reply came (or timers are missing).
    pub passes_unavailable: bool,
    pub frames_played: u64,
    /// Drops (output, decoder) over the span of `frames_played`.
    pub drops_window: Option<(i64, i64)>,
    /// That span covers every drop of the file.
    pub drops_whole_file: bool,
    pub avsync: Option<Summary>,
    pub input_rate_estimated: bool,
    /// Current input rate, bits per second.
    pub input_rate: Option<f64>,
}

/// Everything a page builder reads.
pub struct Snapshot<'a> {
    pub props: &'a dyn PropSource,
    pub app: &'a AppFacts,
    pub renderer: &'a RendererInfo,
    pub derived: &'a Derived,
    /// The renderer log lines (censored).
    pub log_lines: &'a [String],
    /// Section keys the user expanded (mpv internals, key bindings…).
    pub expanded: &'a dyn Fn(&str) -> bool,
    /// Building the copy report: full ids and URLs (still censored).
    pub report: bool,
}

impl Snapshot<'_> {
    pub fn native(&self) -> bool {
        self.renderer.is_native()
    }
    pub fn embedded(&self) -> bool {
        self.renderer.is_libmpv() || self.renderer.effective == super::output::OutputMode::Embedded
    }
    /// "2.1.0 (2026-12-26)".
    pub fn app_version(&self) -> String {
        let (version, built) = (&self.app.app_version, &self.renderer.ui.build_date);
        if built.is_empty() { version.clone() } else { format!("{version} ({built})") }
    }
    pub fn cache(&self) -> Option<&CacheState> {
        self.derived.cache.as_ref()
    }
    /// The renderer log as shown: in native mode the app's standby render context (the embedded
    /// fallback's `libmpv_render` GL lines) is not the video's renderer, so its lines are left out.
    pub fn renderer_log(&self) -> Vec<&String> {
        let native = self.native();
        self.log_lines.iter().filter(|l| !(native && l.starts_with("[libmpv_render]"))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cache_state_keeps_every_field() {
        let n = Node::from_json(&json!({
            "fw-bytes": 72_000_000, "total-bytes": 83_000_000, "cache-end": 130.5, "reader-pts": 120.7,
            "cache-duration": 9.5, "raw-input-rate": 26_500_000, "eof": false, "underrun": false, "idle": true,
            "ts-per-stream": [{"type": "video", "cache-duration": 9.8}, {"type": "audio", "cache-duration": 10.0}],
            "seekable-ranges": [{"start": 100.0, "end": 130.5}], "debug-low-level-seeks": 3, "debug-byte-level-seeks": 1
        }));
        let c = CacheState::parse(&n);
        assert!((c.readahead().unwrap() - 9.8).abs() < 1e-9);
        assert!(c.idle);
        assert_eq!(c.per_stream.len(), 2);
        assert_eq!(c.seekable, vec![(100.0, 130.5)]);
        assert_eq!(c.low_level_seeks, Some(3));
        // Without cache-end the readahead is cache-duration.
        let c = CacheState::parse(&Node::from_json(&json!({"cache-duration": 4.0})));
        assert_eq!(c.readahead(), Some(4.0));
    }

    fn pass(desc: &str, last: f64, avg: f64, peak: f64, n: usize) -> serde_json::Value {
        json!({"desc": desc, "last": last, "avg": avg, "peak": peak, "count": n, "samples": vec![avg; n]})
    }

    #[test]
    fn vo_passes_totals_without_index_alignment() {
        let fresh: Vec<_> = (0..12).map(|i| pass(&format!("pass {i}"), 100_000.0 * (i + 1) as f64, 90_000.0, 200_000.0, 3 + i)).collect();
        let n = Node::from_json(&json!({"fresh": fresh, "redraw": [pass("redraw", 50_000.0, 40_000.0, 60_000.0, 2)]}));
        let p = PassTimings::parse(&n);
        assert_eq!(p.fresh.len(), 12);
        assert_eq!(p.fresh[11].samples.len(), 14);
        let (l, a, pk) = p.totals();
        assert!((l - 7_800_000.0).abs() < 1e-6);
        assert!((a - 1_080_000.0).abs() < 1e-6);
        assert!((pk - 2_400_000.0).abs() < 1e-6);
        assert_eq!(p.redraw.len(), 1);
        let only_fresh = PassTimings::parse(&Node::from_json(&json!({"fresh": [pass("a", 1.0, 1.0, 1.0, 1)]})));
        assert!(only_fresh.redraw.is_empty());
        assert!(PassTimings::parse(&Node::from_json(&json!({}))).is_empty());
    }

    #[test]
    fn pass_samples_follow_the_ring_count() {
        let n = Node::from_json(&json!({"fresh": [
            {"desc": "a", "last": 3.0, "avg": 2.0, "peak": 3.0, "count": 3, "samples": [1.0, 2.0, 3.0, 0.0, 0.0]},
            {"desc": "b", "last": 2.0, "avg": 1.5, "peak": 2.0, "samples": [1.0, 2.0]},
            {"desc": "c", "last": 2.0, "avg": 1.5, "peak": 2.0, "count": 9, "samples": [1.0, 2.0]}
        ]}));
        let p = PassTimings::parse(&n);
        assert_eq!(p.fresh[0].count, Some(3));
        // Only the first `count` samples are measurements, the newest last.
        assert_eq!(p.fresh[0].ordered_samples(), &[1.0, 2.0, 3.0]);
        // No count: every sample; a count past the array: the array.
        assert_eq!(p.fresh[1].ordered_samples(), &[1.0, 2.0]);
        assert_eq!(p.fresh[2].ordered_samples(), &[1.0, 2.0]);
    }

    #[test]
    fn budget_rule() {
        // 24 fps content on a 120 Hz display, video-sync audio: the content interval.
        let (b, k) = frame_budget(Some(120.0), Some(24.0), false, false).unwrap();
        assert!((b - 41.666).abs() < 0.01);
        assert_eq!(k, BudgetKind::Content);
        // Display sync with interpolation renders every vsync.
        let (b, k) = frame_budget(Some(120.0), Some(24.0), true, true).unwrap();
        assert!((b - 8.333).abs() < 0.01);
        assert_eq!(k, BudgetKind::Vsync);
        let (_, k) = frame_budget(Some(120.0), Some(24.0), true, false).unwrap();
        assert_eq!(k, BudgetKind::Content);
        use super::super::renderer::Tone;
        assert_eq!(budget_tone(20.0, 41.7), Tone::Normal);
        assert_eq!(budget_tone(30.0, 41.7), Tone::Warn);
        assert_eq!(budget_tone(42.0, 41.7), Tone::Bad);
    }

    #[test]
    fn frames_played_ignores_jumps_pauses_and_seeks() {
        let mut f = FrameAccounting::default();
        let play = TickState::default();
        f.tick(Some(0), 0.0, Some(24.0), play);
        f.tick(Some(6), 0.25, Some(24.0), play);
        assert_eq!(f.played, 6);
        // Paused: nothing counts.
        f.tick(Some(12), 0.5, Some(24.0), TickState { paused: true, ..play });
        assert_eq!(f.played, 6);
        // Backward jump.
        f.tick(Some(2), 0.75, Some(24.0), play);
        assert_eq!(f.played, 6);
        // Jump larger than 2 × fps × Δt (a seek forward).
        f.tick(Some(1000), 1.0, Some(24.0), play);
        assert_eq!(f.played, 6);
        // Buffering.
        f.tick(Some(1006), 1.25, Some(24.0), TickState { buffering: true, ..play });
        assert_eq!(f.played, 6);
        // Seeking, then the second after it.
        f.tick(Some(1012), 1.5, Some(24.0), TickState { seeking: true, ..play });
        f.tick(Some(1018), 1.75, Some(24.0), play);
        f.tick(Some(1024), 2.25, Some(24.0), play);
        assert_eq!(f.played, 6);
        f.tick(Some(1030), 2.5, Some(24.0), play);
        assert_eq!(f.played, 12);
        f.reset();
        assert_eq!(f.played, 0);
    }

    #[test]
    fn drops_are_counted_over_the_same_span_as_frames_played() {
        // The panel opens 1:18 into a file that already dropped 11 frames.
        let mut f = FrameAccounting::default();
        f.note_drops(Some(11), Some(0));
        assert!(!f.whole_file());
        assert_eq!(f.window_drops(), Some((0, 0)));
        f.note_drops(Some(12), Some(0));
        assert_eq!(f.window_drops(), Some((1, 0)));
        // Opened at the start of the file: the span is the whole file.
        let mut g = FrameAccounting::default();
        g.note_drops(Some(0), None);
        g.note_drops(Some(3), Some(1));
        assert!(g.whole_file());
        assert_eq!(g.window_drops(), Some((3, 1)));
        // Counters restart: rebase instead of a negative count.
        f.note_drops(Some(0), Some(0));
        assert_eq!(f.window_drops(), Some((0, 0)));
        f.reset();
        assert_eq!(f.window_drops(), None);
    }

    #[test]
    fn avsync_samples_and_tones() {
        let play = TickState::default();
        assert!(keep_avsync(play, false));
        assert!(!keep_avsync(TickState { paused: true, ..play }, false));
        assert!(!keep_avsync(TickState { seeking: true, ..play }, false));
        assert!(!keep_avsync(TickState { buffering: true, ..play }, false));
        assert!(!keep_avsync(play, true));
        use super::super::renderer::Tone;
        assert_eq!(avsync_tone(45.0, 1.0, false), Tone::Warn);
        // Passthrough: a constant offset is normal.
        assert_eq!(avsync_tone(90.0, 2.0, true), Tone::Normal);
        assert_eq!(avsync_tone(90.0, 20.0, true), Tone::Warn);
        assert_eq!(avsync_tone(160.0, 2.0, true), Tone::Warn);
    }
}
