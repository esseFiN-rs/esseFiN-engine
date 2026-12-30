//! The panel with a playing video made up here, in the situations people open it for.

use serde_json::json;

use super::super::schedule::tests::Fake;
use super::super::schedule::WATCHED_OBS;
use super::super::watch::Opened;
use super::*;
use crate::video::player::info::Remedy;

/// A playing 1080p HEVC file in native mode, with a minute of history in every series.
pub struct Demo {
    pub app: AppFacts,
    sniff: SniffState,
    pub panel: Panel,
    embedded: bool,
}

/// Why somebody opens the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scene {
    Smooth,
    NoSound,
    Waiting,
    Dropping,
    Converted,
    WaitingConverted,
    Paused,
    AudioOnly,
}

pub const SCENES: [Scene; 8] =
    [Scene::Smooth, Scene::NoSound, Scene::Waiting, Scene::Dropping, Scene::Converted, Scene::WaitingConverted, Scene::Paused, Scene::AudioOnly];

/// How long the demo has been playing (s), and where in the video that is.
const PLAYED: f64 = 200.0;
const POSITION: f64 = 1_861.0;

/// No data comes fast enough.
fn waits(n: &mut Panel) {
    n.speed = (0..200).map(|i| (10.0 + i as f32 * 0.25, 3_200_000.0)).collect();
    n.replies.set(
        "demuxer-cache-state",
        Node::from_json(&json!({"fw-bytes": 0, "total-bytes": 900_000, "cache-end": POSITION, "reader-pts": POSITION, "cache-duration": 0.0, "raw-input-rate": 400_000, "eof": false, "underrun": true, "idle": false, "seekable-ranges": []})),
    );
    n.watch.change(PLAYED - 4.0, "paused-for-cache", &Node::Flag(true));
    let s = n.series.as_mut().unwrap();
    s.buffer.clear();
    s.input_rate.clear();
    for i in 0..240 {
        let t = i as f32 * 0.25;
        s.buffer.push(t, (12.0 - t * 0.21).max(0.0));
        s.input_rate.push(t, 3_200_000.0 + (t * 1.3).sin() * 300_000.0);
    }
}

fn demo_scene(sc: Scene) -> Demo {
    if sc == Scene::WaitingConverted {
        let mut d = demo_scene(Scene::Converted);
        waits(&mut d.panel);
        return d;
    }
    let mut d = demo(false);
    let n = &mut d.panel;
    let play = d.app.play.as_mut().unwrap();
    let w = &mut n.watch;
    match sc {
        Scene::Smooth | Scene::WaitingConverted => {}
        Scene::NoSound => {
            // An evening with a headset that goes away: more entries than show at once.
            for (what, at) in [
                (Happened::Waited { secs: 2.0 }, 12.0),
                (Happened::Dropped { frames: 14 }, 130.0),
                (Happened::SoundLost { back: Some(3.0) }, 700.0),
                (Happened::SoundDevice(String::new()), 703.0),
                (Happened::PlayerReset, 910.0),
                (Happened::OutputFellBack, 911.0),
            ] {
                w.change(PLAYED - 20.0, "time-pos", &Node::Double(at));
                w.note(what);
            }
            w.change(PLAYED - 5.0, "time-pos", &Node::Double(POSITION));
            w.sound(PLAYED - 4.0, true);
            n.replies.failed("audio-out-params");
        }
        Scene::Waiting => {
            waits(n);
        }
        Scene::Dropping => {
            for (i, at) in [(9, 40.0), (21, 25.0), (38, 6.0)] {
                w.change(PLAYED - at, "frame-drop-count", &Node::Int(i));
                w.change(PLAYED - at + 1.0, "time-pos", &Node::Double(POSITION - at));
            }
            n.passes.timings = Some(PassTimings::parse(&Node::from_json(&json!({"fresh": [{"desc": "scaling", "last": 47_000_000, "avg": 46_000_000, "peak": 58_000_000}]}))));
            let s = n.series.as_mut().unwrap();
            for series in [&mut s.gpu_last, &mut s.gpu_avg, &mut s.gpu_peak, &mut s.drops_vo] {
                series.clear();
            }
            for i in 0..60 {
                let t = i as f32;
                s.gpu_last.push(t, 46.0 + (t * 0.7).sin() * 5.0);
                s.gpu_avg.push(t, 46.0);
                s.gpu_peak.push(t, 58.0);
                s.drops_vo.push(t, if t > 54.0 { 38.0 } else if t > 35.0 { 21.0 } else if t > 20.0 { 9.0 } else { 0.0 });
            }
        }
        Scene::Converted => {
            use jellyfin_api::models::{PlayMethod, TranscodeReason, TranscodingInfo};
            play.stream.play_method = PlayMethod::Transcode;
            play.stream.url = "http://192.168.1.20:8096/videos/1/master.m3u8?TranscodeReasons=VideoCodecNotSupported".into();
            play.stream.is_hls = true;
            d.app.session = Some(jellyfin_api::models::SessionInfoDto {
                now_playing_item: Some(Default::default()),
                play_state: Some(jellyfin_api::models::PlayerStateInfo { play_method: Some(PlayMethod::Transcode), ..Default::default() }),
                transcoding_info: Some(TranscodingInfo {
                    video_codec: Some("h264".into()),
                    audio_codec: Some("aac".into()),
                    container: Some("ts".into()),
                    is_video_direct: Some(false),
                    is_audio_direct: Some(false),
                    bitrate: Some(8_000_000),
                    framerate: Some(74.3),
                    completion_percentage: Some(82.0),
                    width: Some(1920),
                    height: Some(1080),
                    transcode_reasons: Some(vec![TranscodeReason::VideoCodecNotSupported, TranscodeReason::AudioCodecNotSupported]),
                    ..Default::default()
                }),
                ..Default::default()
            });
            n.replies.set("video-params", Node::from_json(&json!({"w": 1920, "h": 1080, "dw": 1920, "dh": 1080, "pixelformat": "d3d11", "hw-pixelformat": "nv12", "primaries": "bt.709", "gamma": "bt.1886"})));
            n.replies.set("video-target-params", Node::from_json(&json!({"gamma": "bt.1886", "primaries": "bt.709"})));
            n.replies.set("current-tracks/video", Node::from_json(&json!({"id": 1, "codec": "h264", "codec-desc": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10", "codec-profile": "High", "decoder": "h264"})));
            n.replies.set("current-tracks/audio", Node::from_json(&json!({"id": 2, "codec": "aac", "codec-desc": "AAC (Advanced Audio Coding)"})));
            for k in ["audio-params", "audio-out-params"] {
                n.replies.set(k, Node::from_json(&json!({"format": "floatp", "samplerate": 48000, "channels": "stereo", "hr-channels": "stereo", "channel-count": 2})));
            }
        }
        Scene::Paused => {
            w.change(PLAYED - 4.0, "pause", &Node::Flag(true));
            n.replies.set("pause", Node::Flag(true));
        }
        Scene::AudioOnly => {
            play.is_video = false;
            play.is_audio = true;
            play.source.bitrate = Some(912_000);
            play.source.media_streams = Some(vec![jellyfin_api::models::MediaStream {
                r#type: Some(jellyfin_api::models::MediaStreamType::Audio),
                codec: Some("flac".into()),
                channel_layout: Some("stereo".into()),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                ..Default::default()
            }]);
            for k in ["video-params", "video-dec-params", "video-target-params", "current-tracks/video", "container-fps", "estimated-vf-fps", "hwdec-current", "current-vo", "video-bitrate"] {
                n.replies.failed(k);
            }
            n.replies.set("current-tracks/audio", Node::from_json(&json!({"id": 1, "codec": "flac", "codec-desc": "FLAC (Free Lossless Audio Codec)"})));
            for k in ["audio-params", "audio-out-params"] {
                n.replies.set(k, Node::from_json(&json!({"format": "s16", "samplerate": 44100, "channels": "stereo", "hr-channels": "stereo", "channel-count": 2})));
            }
            n.speed = (0..200).map(|i| (10.0 + i as f32 * 0.25, 21_000_000.0)).collect();
        }
    }
    d
}

pub fn demo(embedded: bool) -> Demo {
    let mut src = MapSource::default()
        .with("vo-configured", Node::Flag(true))
        .with("mpv-version", "mpv v0.42.0-269-gafd386480")
        .with("ffmpeg-version", "N-129782-ga08586ab6")
        .with("hwdec-current", "d3d11va")
        .with("hwdec-interop", "d3d11va")
        .with("options/hwdec", "auto-safe")
        .with("options/scale", "lanczos")
        .with("options/cscale", "")
        .with("options/dscale", "hermite")
        .with("options/tscale", "oversample")
        .with("options/interpolation", Node::Flag(false))
        .with("options/video-sync", "audio")
        .with("options/demuxer-max-bytes", Node::Int(150 * 1024 * 1024))
        .with("current-ao", "wasapi")
        .with("audio-device", "auto")
        .with("file-format", "mkv")
        .with("current-demuxer", "mkv")
        .with("estimated-vf-fps", 23.976)
        .with("container-fps", 23.976)
        .with("display-fps", 60.0)
        .with("time-pos", POSITION)
        .with("duration", 5400.0)
        .with("speed", 1.0)
        .with("pause", Node::Flag(false))
        .with("avsync", 0.0021)
        .with("frame-drop-count", Node::Int(0))
        .with("decoder-frame-drop-count", Node::Int(0))
        .with("vo-delayed-frame-count", Node::Int(1))
        .with("mistimed-frame-count", Node::Int(0))
        .with("estimated-frame-number", Node::Int(1463))
        .with("estimated-frame-count", Node::Int(34_526))
        .with("video-bitrate", 6_400_000.0)
        .with("audio-bitrate", 640_000.0)
        .node("display-names", json!(["\\\\.\\DISPLAY1"]))
        .node("video-params", json!({"w": 1920, "h": 1080, "dw": 1920, "dh": 1080, "pixelformat": "d3d11", "hw-pixelformat": "p010", "colormatrix": "bt.2020-ncl", "colorlevels": "limited", "primaries": "bt.2020", "gamma": "pq", "max-luma": 1000.0, "min-luma": 0.005, "max-cll": 1000.0, "max-fall": 400.0}))
        .node("video-dec-params", json!({"w": 1920, "h": 1080, "pixelformat": "d3d11", "hw-pixelformat": "p010", "colormatrix": "bt.2020-ncl", "colorlevels": "limited", "primaries": "bt.2020", "gamma": "pq", "chroma-location": "mpeg2/4/h264"}))
        .node("video-target-params", json!({"gamma": "pq", "primaries": "bt.2020", "max-luma": 800.0}))
        .node("current-tracks/video", json!({"id": 1, "codec": "hevc", "codec-desc": "HEVC (High Efficiency Video Coding)", "codec-profile": "Main 10", "decoder": "hevc", "demux-w": 1920, "demux-h": 1080, "demux-fps": 23.976}))
        .node("current-tracks/audio", json!({"id": 2, "codec": "eac3", "codec-desc": "ATSC A/52B (AC-3, E-AC-3)", "lang": "eng", "demux-channel-count": 6}))
        .node("audio-params", json!({"format": "floatp", "samplerate": 48000, "channels": "5.1(side)", "hr-channels": "5.1", "channel-count": 6}))
        .node("audio-out-params", json!({"format": "float", "samplerate": 48000, "channels": "5.1(side)", "hr-channels": "5.1", "channel-count": 6}))
        .node("osd-dimensions", json!({"w": 1280, "h": 720, "ml": 0, "mr": 0, "mt": 0, "mb": 0}))
        .node("track-list", json!([{"id": 1, "type": "video", "codec": "hevc", "selected": true}, {"id": 2, "type": "audio", "codec": "eac3", "lang": "eng", "selected": true}]))
        .node(
            "demuxer-cache-state",
            json!({"fw-bytes": 41_000_000, "total-bytes": 52_000_000, "cache-end": 1901.0, "reader-pts": 1861.0, "cache-duration": 40.0, "raw-input-rate": 2_600_000, "eof": false, "underrun": false, "idle": false, "seekable-ranges": [{"start": 1700.0, "end": 1901.0}]}),
        );
    if embedded {
        src = src.with("current-vo", "libmpv").with("hwdec-current", "d3d11va-copy");
    } else {
        src = src.with("current-vo", "gpu-next").with("current-gpu-context", "d3d11");
    }
    let mut sniff = SniffState::default();
    let log = if embedded {
        include_str!("logs/embedded-gl-nvidia.txt")
    } else {
        include_str!("logs/native-d3d11-hdr10-hint.txt")
    };
    for line in log.lines().filter(|l| l.starts_with('[')) {
        if let Some((p, t)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
            renderer::sniff_into(&mut sniff, p, t);
        }
    }
    let app = AppFacts {
        play: Some(PlayFacts {
            item_id: "0123456789abcdef0123456789abcdef".into(),
            is_video: true,
            source: jellyfin_api::models::MediaSourceInfo {
                container: Some("mkv".into()),
                bitrate: Some(7_100_000),
                supports_direct_play: Some(true),
                supports_direct_stream: Some(true),
                supports_transcoding: Some(true),
                media_streams: Some(vec![jellyfin_api::models::MediaStream {
                    r#type: Some(jellyfin_api::models::MediaStreamType::Video),
                    codec: Some("hevc".into()),
                    profile: Some("Main 10".into()),
                    width: Some(1920),
                    height: Some(1080),
                    bit_depth: Some(10),
                    real_frame_rate: Some(23.976),
                    video_range_type: Some(jellyfin_api::models::VideoRangeType::Hdr10),
                    ..Default::default()
                }, jellyfin_api::models::MediaStream {
                    r#type: Some(jellyfin_api::models::MediaStreamType::Audio),
                    codec: Some("eac3".into()),
                    channel_layout: Some("5.1".into()),
                    sample_rate: Some(48_000),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            stream: crate::video::stream::StreamInfo {
                url: "http://192.168.1.20:8096/Videos/1/stream.mkv".into(),
                play_method: jellyfin_api::models::PlayMethod::DirectPlay,
                play_session_id: None,
                media_source_id: None,
                live_stream_id: None,
                transcoding_offset_ticks: 0,
                is_hls: false,
            },
            duration: 5400.0,
            position: POSITION,
            ..Default::default()
        }),
        app_version: "2.1.0".into(),
        platform: "Windows 11 · x86_64".into(),
        window: Some("1280×720 · UI 1280×720 · scale 1.00 · windowed on \\\\.\\DISPLAY1".into()),
        native_output: !embedded,
        server_name: Some("Living room".into()),
        ..Default::default()
    };
    let mut panel = Panel { t0: Instant::now() - Duration::from_secs(60), clock: Instant::now() - Duration::from_secs_f64(PLAYED), ..Default::default() };
    let mut s = SeriesSet::default();
    for i in 0..240 {
        let t = i as f32 * 0.25;
        let wave = (t * 0.7).sin();
        s.buffer.push(t, 40.0 + wave * 2.0);
        s.input_rate.push(t, if i % 40 < 12 { 21_000_000.0 + wave * 2_000_000.0 } else { 0.0 });
        s.fw_bytes.push(t, 41_000_000.0 + wave * 1_000_000.0);
        s.total_bytes.push(t, 52_000_000.0);
        s.video_bitrate.push(t, 6_400_000.0 + wave * 900_000.0);
        s.audio_bitrate.push(t, 640_000.0);
        s.vf_fps.push(t, 23.976 + wave * 0.02);
        s.display_fps.push(t, 60.0);
        s.avsync.push(t, 2.1 + wave * 0.6);
        s.presentation_delay.push(t, 8.3 + wave * 3.0 - if i % 37 == 0 { 9.0 } else { 0.0 });
        s.paused.push(t, 0.0);
        s.drops_vo.push(t, 0.0);
        s.drops_dec.push(t, 0.0);
        s.delayed.push(t, if t > 33.0 { 1.0 } else { 0.0 });
        s.mistimed.push(t, 0.0);
        s.lum_max.push(t, 0.62 + wave * 0.05);
        s.lum_avg.push(t, 0.41 + wave * 0.02);
        if i % 4 == 0 {
            s.gpu_last.push(t, 3.4 + wave * 0.6);
            s.gpu_avg.push(t, 3.3);
            s.gpu_peak.push(t, 5.0);
            s.cpu.push(t, 7.5 + wave);
            s.mem_ws.push(t, 412_000_000.0);
            s.mem_private.push(t, 380_000_000.0);
        }
        if i % 12 == 0 {
            s.api_latency.push(t, 24.0 + wave * 6.0);
        }
    }
    panel.series = Some(Box::new(s));
    panel.frames.played = 1_438;
    panel.open = true;
    for (k, v) in src.values {
        panel.replies.set(&k, v);
    }
    panel.replies.set("panel/input-rate", Node::Double(20_800_000.0));
    panel.speed = (0..200).map(|i| (10.0 + i as f32 * 0.25, 21_000_000.0)).collect();
    panel.passes.timings = Some(PassTimings::parse(&Node::from_json(&json!({"fresh": [{"desc": "scaling", "last": 3_400_000, "avg": 3_300_000, "peak": 5_000_000}]}))));
    // Played from the start, without a fault.
    let w = &mut panel.watch;
    w.opened(0.0, Opened { item: "a".into(), frame_rate: Some(23.976), ..Default::default() });
    for (k, v) in [("frame-drop-count", Node::Int(0)), ("decoder-frame-drop-count", Node::Int(0)), ("hwdec-current", Node::from("d3d11va"))] {
        w.change(0.1, k, &v);
    }
    w.restarted(1.0);
    for t in 2..(PLAYED as i32 - 50) {
        w.change(t as f64, "time-pos", &Node::Double(POSITION - PLAYED + t as f64));
    }
    Demo { app, sniff, panel, embedded }
}

impl Demo {
    pub fn renderer(&self) -> RendererInfo {
        let mode = if self.embedded { OutputMode::Embedded } else { OutputMode::Native };
        let status = OutputStatus { requested: mode, effective: mode, reason: None };
        let gl = GlInfo {
            vendor: "NVIDIA Corporation".into(),
            renderer: "NVIDIA GeForce RTX 5060 Laptop GPU/PCIe/SSE2".into(),
            version: "4.6.0 NVIDIA 595.95".into(),
            glsl: "4.60 NVIDIA".into(),
            context: GlContextKind::Wgl,
            session: None,
        };
        let program = Program { graphics: "OpenGL".into(), shares_opengl: true, ..Default::default() };
        renderer::detect(&DetectInput { src: &self.panel.replies, status, sniff: &self.sniff, gl: Some(&gl), card: None, has_file: true, ui: &program })
    }

    /// What the tabs are built from.
    pub fn with_snapshot<R>(&mut self, f: impl FnOnce(&Snapshot) -> R) -> R {
        let info = self.renderer();
        let d = derived(&self.panel);
        f(&Snapshot { props: &self.panel.replies, app: &self.app, renderer: &info, derived: &d, log_lines: &self.sniff.lines, expanded: &|_| true, report: false })
    }
}


fn en(k: &str) -> String {
    crate::text::english(k)
}

impl Demo {
    /// Makes the state as the player does: the small card (`None`), or a tab.
    pub fn look(&mut self, tab: Option<Tab>, force: bool) -> InfoState {
        let info = self.renderer();
        let p = &mut self.panel;
        p.large = tab.is_some();
        p.prefs.tab = tab.unwrap_or(p.prefs.tab);
        let told = Told { facts: &self.app, info: &info, log: &self.sniff.lines, may: (true, true), tr: &en, loc: &|s| format::localize(s, ',') };
        render(p, &told, force);
        p.now.clone()
    }
}

#[test]
fn timing_values_are_observed_only_while_their_group_is_open() {
    let fake = Fake::default();
    let mut n = Panel::default();
    observe_timing(&mut n, &fake, false);
    assert!(fake.observed.borrow().is_empty() && fake.unobserved.borrow().is_empty());
    observe_timing(&mut n, &fake, true);
    observe_timing(&mut n, &fake, true);
    assert_eq!(fake.observed.borrow().len(), TIMING_SET.len());
    n.replies.set("vsync-ratio", Node::Double(2.5));
    observe_timing(&mut n, &fake, false);
    let on: Vec<u64> = fake.observed.borrow().iter().map(|o| o.0).collect();
    assert_eq!(*fake.unobserved.borrow(), on);
    assert!(n.replies.node("vsync-ratio").is_none(), "an old value stayed");
    assert!(fake.gets.borrow().is_empty());
    // The ids of the three sets are apart.
    const { assert!(OPEN_SET.len() <= TIMING_OBS && TIMING_OBS + TIMING_SET.len() <= WATCHED_OBS) };
    assert!(on.iter().all(|id| is_panel_id(*id)));
}

#[test]
fn the_groups_are_closed_at_first_and_keep_their_state() {
    let mut n = Panel { large: true, prefs: Prefs { tab: Tab::All, ..Default::default() }, ..Default::default() };
    assert!(n.current_view().groups.is_empty());
    n.folded.insert("group-audio", false);
    assert_eq!(n.current_view().groups, [Page::Audio]);
    // Another tab, or the small card: nothing of it is read.
    n.prefs.tab = Tab::Sound;
    assert!(n.current_view().groups.is_empty());
    n.prefs.tab = Tab::All;
    n.large = false;
    assert_eq!(n.current_view().reads().len(), 1);
    for page in tabs::groups(false) {
        assert!(SECTION_KEYS.contains(&tabs::group_key(page)), "{page:?}");
    }
}

#[test]
fn events_update_series_only_while_open() {
    let n = &mut Panel::default();
    {
        n.open = true;
        n.series = Some(Box::default());
        n.t0 = Instant::now() - Duration::from_secs(5);
        on_change(n, "avsync", &Node::Double(0.002));
        on_change(n, "seeking", &Node::Flag(true));
        on_change(n, "avsync", &Node::Double(0.5));
        on_change(n, "frame-drop-count", &Node::Int(2));
        let s = n.series.as_ref().unwrap();
        // The A–V sample while seeking is excluded.
        assert_eq!(s.avsync.len(), 1);
        assert_eq!(s.drops_vo.len(), 1);
        assert_eq!(s.seeks.len(), 1);
    }
}

/// The average is one of now: not of the time before a seek, or of another track.
#[test]
fn the_difference_of_sound_and_picture_starts_anew() {
    let samples = |v: &[(f32, f32)]| {
        let mut s = SeriesSet::default();
        v.iter().for_each(|(t, x)| s.avsync.push(*t, *x));
        Some(Box::new(s))
    };
    let mut n = Panel { t0: Instant::now() - Duration::from_secs(60), ..Panel::default() };
    n.series = samples(&[(20.0, 90.0), (55.0, 90.0)]);
    assert!((derived(&n).avsync.unwrap().mean - 90.0).abs() < 0.5);
    // A value that does not change for long is still the one of now.
    n.series = samples(&[(20.0, 90.0)]);
    assert!((derived(&n).avsync.unwrap().mean - 90.0).abs() < 0.5);
    n.avsync_from = 56.0;
    assert!(derived(&n).avsync.is_none());
    n.series = samples(&[(20.0, 90.0), (55.0, 90.0), (57.0, 2.0)]);
    assert!((derived(&n).avsync.unwrap().mean - 2.0).abs() < 0.5);
    n.series = samples(&[(55.0, 90.0), (59.0, 2.0)]);
    assert!(derived(&n).avsync.is_none(), "a second says nothing yet");
    // The events that begin it.
    for (name, value) in [("aid", Node::Int(2)), ("seeking", Node::Flag(false))] {
        n.avsync_from = 0.0;
        n.state.seeking = true;
        on_change(&mut n, name, &value);
        assert!(n.avsync_from > 59.0, "{name}");
    }
}

#[test]
fn one_slow_answer_of_the_server_is_not_told() {
    let mut n = 0;
    for (speed, told) in [(Some(0.4), None), (None, None), (Some(0.5), None), (Some(0.6), Some(0.6)), (Some(0.6), Some(0.6)), (Some(1.2), Some(1.2)), (Some(0.9), None)] {
        n = slow_answers(n, speed);
        assert_eq!(told_speed(speed, n), told, "{speed:?}");
    }
}

#[test]
fn the_small_card_in_every_situation() {
    for scene in SCENES {
        let mut d = demo_scene(scene);
        let s = d.look(None, true);
        assert!(!s.states.is_empty() && !s.states[0].title.is_empty(), "{scene:?}");
        let music = scene == Scene::AudioOnly;
        assert_eq!(s.facts.len(), if music { 3 } else { 5 }, "{scene:?}: {:?}", s.facts);
        assert_eq!(s.tabs.len(), if music { 4 } else { 5 });
        assert!(s.sections.is_empty());
        // The rows with a graph have it.
        for f in s.facts.iter() {
            assert!(f.graph.is_none_or(|g| s.graph(g).is_some()), "{scene:?}: {f:?}");
        }
        let remedy = s.states[0].remedy.as_ref().map(|r| r.0);
        let helps = match scene {
            Scene::NoSound => Some(Remedy::ResetPlayer),
            Scene::Waiting | Scene::WaitingConverted => Some(Remedy::LowerQuality),
            _ => None,
        };
        assert_eq!(remedy, helps, "{scene:?}");
    }
    let s = demo_scene(Scene::WaitingConverted).look(None, true);
    assert_eq!(s.line, "and 1 more");
}

#[test]
fn numbers_are_written_the_way_of_the_language() {
    let mut d = demo(false);
    let s = d.look(None, true);
    assert_eq!(s.facts[0].value, "1080p HDR10, 23,976 fps, shown in HDR");
    d.panel.folded.insert("group-graphics", false);
    let s = d.look(Some(Tab::All), true);
    let rows: Vec<_> = s.sections.iter().flat_map(|s| &s.rows).collect();
    assert!(rows.iter().any(|r| !r.mono && r.value.contains("0,")), "{rows:?}");
    // mpv's own words stay as mpv writes them.
    let log = d.sniff.lines.iter().find(|l| l.contains('.')).unwrap();
    assert!(rows.iter().any(|r| r.mono && r.value == *log), "{log}");
}

#[test]
fn words_change_once_a_second_and_a_headline_at_once() {
    let mut d = demo(false);
    let first = d.look(None, true);
    for p in ["container-fps", "estimated-vf-fps"] {
        d.panel.replies.set(p, Node::Double(25.0));
    }
    assert_eq!(d.look(None, false).facts, first.facts);
    d.panel.shown.words_at = Some(Instant::now() - Duration::from_secs(1));
    assert_eq!(d.look(None, false).facts[0].value, "1080p HDR10, 25 fps, shown in HDR");
    // No sound: that does not wait.
    let now = d.panel.now();
    d.panel.watch.sound(now, true);
    d.panel.watch.look(now);
    let gone = d.look(None, false);
    assert_eq!(gone.states[0].title, en("StatsStateNoSound"));
}

#[test]
fn a_narrow_panel_folds_a_column_of_the_tables() {
    let mut d = demo(false);
    d.panel.folded.insert("group-video", false);
    d.panel.replies.set("vf", Node::from_json(&json!([{"name": "yadif", "enabled": true}])));
    d.panel.replies.set("video-out-params", Node::from_json(&json!({"w": 1280, "h": 720, "pixelformat": "yuv420p"})));
    let columns = |s: &InfoState| s.sections.iter().filter_map(|s| s.table.as_ref()).map(|t| t.columns.len()).max().unwrap();
    d.panel.width = 560.0;
    let wide = columns(&d.look(Some(Tab::All), true));
    d.panel.width = 440.0;
    assert_eq!(columns(&d.look(Some(Tab::All), true)), wide - 1);
}
