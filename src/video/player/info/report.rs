//! The report for the clipboard: how the playback is doing and what happened, then every page with
//! English labels, the graphs in a line each and the log of the renderer, every line censored.
//! Built from the snapshot, not from the strings on screen.

use std::fmt::Write;

use media_rules::health::{Arrival, Entry, State};

use super::graph::{self, GraphCtx, GraphId, SeriesSet};
use super::pages::{self, Page, Section};
use super::redact::redact;
use super::snapshot::Snapshot;
use super::tabs;

/// English label for a key (the report is always English).
pub fn en(key: &str) -> String {
    crate::text::english(key)
}

fn section_text(out: &mut String, s: &Section) {
    if !s.name.is_empty() {
        let _ = writeln!(out, "### {}", s.name);
    }
    if !s.empty.is_empty() {
        let _ = writeln!(out, "{}", s.empty);
    }
    for r in &s.rows {
        let value = r.value.replace('\n', " | ");
        match (r.label.is_empty(), value.is_empty()) {
            (true, _) => {
                let _ = writeln!(out, "{value}");
            }
            (false, true) => {
                let _ = writeln!(out, "{}:", r.label);
            }
            (false, false) => {
                let _ = writeln!(out, "{}: {value}", r.label);
            }
        }
    }
    if let Some(t) = &s.table {
        let _ = writeln!(out, "{}", ["".to_string()].iter().chain(t.columns.iter()).cloned().collect::<Vec<_>>().join(" | "));
        for (label, cells) in &t.rows {
            let cells: Vec<String> = cells.iter().map(|(c, _)| if c.is_empty() { "-".into() } else { c.clone() }).collect();
            let _ = writeln!(out, "{label} | {}", cells.join(" | "));
        }
    }
    if !s.note.is_empty() {
        let _ = writeln!(out, "({})", s.note);
    }
}

/// The headline, every other state that holds, and all of "What happened".
pub fn first_lines<'a>(states: &[State], happened: impl Iterator<Item = &'a Entry>, arrives: Option<Arrival>) -> String {
    let mut out = String::new();
    for s in states {
        let t = tabs::state_text(s, arrives, (false, false), &en);
        let _ = writeln!(out, "{}", if t.text.is_empty() { t.title } else { format!("{}: {}", t.title, t.text) });
    }
    let _ = writeln!(out, "\n## {}", en("StatsHappened"));
    let mut any = false;
    for (time, text) in happened.map(|e| tabs::happened_text(e, &en)) {
        any = true;
        let _ = writeln!(out, "{time}  {text}");
    }
    if !any {
        let _ = writeln!(out, "{}", en("StatsHappenedNothing"));
    }
    out
}

/// The report text (`first`: see [`first_lines`]). `when` is the local time stamp, `language` the UI language.
pub fn build(snap: &Snapshot, first: &str, sets: &mut SeriesSet, gctx: &GraphCtx, when: &str, language: &str) -> String {
    let tr: &dyn Fn(&str) -> String = &en;
    let mut out = String::new();
    let p = snap.props;
    let _ = writeln!(out, "{} playback info — {when} (UI language: {language})", snap.app.app_name);
    let _ = writeln!(
        out,
        "App {} · {} · {} · client API {}",
        snap.app_version(),
        snap.app.platform,
        p.str("mpv-version").unwrap_or("mpv"),
        snap.app.client_api.clone().unwrap_or_default()
    );
    let _ = write!(out, "\n{first}");
    for page in Page::visible(pages::audio_only(snap)) {
        let _ = writeln!(out, "\n## {}", en(page.title_key()));
        for mut s in pages::build(page, snap, tr) {
            // Collapsed sections are included; graph-only sections go to the graph summary.
            s.collapsed = false;
            // The renderer log closes the report (once, not also inside the Graphics page).
            if s.key == "graphics-log" {
                continue;
            }
            if s.rows.is_empty() && s.table.is_none() && s.empty.is_empty() {
                continue;
            }
            section_text(&mut out, &s);
        }
    }
    let _ = writeln!(out, "\n## Graphs (last window)");
    for id in [
        GraphId::Buffer,
        GraphId::Network,
        GraphId::CacheMemory,
        GraphId::VideoBitrate,
        GraphId::AudioBitrate,
        GraphId::AvSync,
        GraphId::PresentationDelay,
        GraphId::Frames,
        GraphId::Fps,
        GraphId::Vsync,
        GraphId::SpeedCorrection,
        GraphId::Gpu,
        GraphId::Luminance,
        GraphId::Transcode,
        GraphId::ApiLatency,
        GraphId::Cpu,
        GraphId::Memory,
    ] {
        let g = graph::build(id, sets, gctx);
        // Values that are only collected while their group is open are read once for the report:
        // the value then, without statistics.
        if !g.empty.is_empty() && g.value.is_empty() {
            continue;
        }
        let line = [g.title.clone(), g.value.clone(), g.stats.clone(), g.footer.clone()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
            .replacen(" · ", ": ", 1);
        let _ = writeln!(out, "{line}");
    }
    let log = snap.renderer_log();
    if !log.is_empty() {
        let _ = writeln!(out, "\n## Renderer log");
        for l in log {
            let _ = writeln!(out, "{l}");
        }
    }
    // Every line through the censor (values were redacted at the source; this is the guard).
    out.lines().map(redact).collect::<Vec<_>>().join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::player::info::renderer::{DetectInput, OutputStatus, SniffState, detect, sniff_into};
    use crate::video::player::info::snapshot::{AppFacts, Derived, PlayFacts};
    use crate::video::player::info::source::MapSource;
    use super::super::output::{OutputMode, Program};
    use mpv::Node;
    use serde_json::json;

    const TOK: &str = "0123456789abcdef0123456789abcdef";

    fn markers() -> Vec<String> {
        ["api_key=", "ApiKey=", "X-MediaBrowser-Token=", "X-MediaBrowser-Token%3D", "X-Emby-Token=", "AccessToken=", "Token=\""]
            .iter()
            .map(|m| format!("{m}{TOK}"))
            .collect()
    }

    fn gctx<'a>(tr: &'a dyn Fn(&str) -> String) -> GraphCtx<'a> {
        GraphCtx {
            now: 10.0,
            tr,
            spark: false,
            drops_only: false,
            cols: 100,
            native: true,
            embedded: false,
            display_sync: false,
            stream_bitrate: None,
            demux_vbitrate: None,
            demux_abitrate: None,
            cache_limit: None,
            cache_fill: None,
            container_fps: None,
            display_fps: None,
            budget: None,
            vsync_ms: None,
            content_ms: None,
            max_cll: None,
            max_fall: None,
            target_peak: None,
            passes: None,
            passes_unavailable: false,
            seekable: None,
            transcode_bitrate: None,
            frames_played: 0,
            drops_window: None,
            source_primaries: None,
            target_primaries: None,
            display_primaries: None,
            avsync_passthrough: false,
            input_estimated: false,
            transcoding: false,
        }
    }

    #[test]
    fn the_report_never_contains_a_token() {
        let m = markers();
        let all = m.join("&");
        let src = MapSource::default()
            .with("current-vo", "gpu-next")
            .with("current-gpu-context", "d3d11")
            .with("path", format!("http://srv/v?{all}").as_str())
            .with("stream-open-filename", format!("http://srv/v?{}", m[1]).as_str())
            .with("filename", format!("stream?{}", m[2]).as_str())
            .with("media-title", format!("http://srv/t?{}", m[3]).as_str())
            .with("options/hwdec", format!("x {}", m[4]).as_str())
            .with("options/http-header-fields", format!("X-Emby-Token: {TOK}").as_str())
            .with("mpv-configuration", format!("--cfg {}", m[5]).as_str())
            .node(
                "track-list",
                json!([
                    {"id": 1, "type": "sub", "title": format!("t {}", m[6]), "external-filename": format!("http://srv/s.srt?{}", m[0]), "selected": true}
                ]),
            )
            .node("vf", json!([{"name": "lavfi", "params": {"graph": format!("x={}", m[1])}}]));
        let mut sniff = SniffState::default();
        sniff_into(&mut sniff, "vo/gpu-next/d3d11", &format!("Using DXGI 1.2+ {}", m[0]));
        let info = detect(&DetectInput {
            src: &src,
            status: OutputStatus { requested: OutputMode::Native, effective: OutputMode::Native, reason: None },
            sniff: &sniff,
            gl: None,
            card: None,
            has_file: true,
            ui: &Program { build_date: "2026-12-30".into(), toolkit: "Toolkit 1".into(), graphics: "OpenGL".into(), ..Default::default() },
        });
        let app = AppFacts {
            play: Some(PlayFacts {
                stream: crate::video::stream::StreamInfo {
                    url: format!("http://srv/Videos/1/master.m3u8?{all}"),
                    play_method: jellyfin_api::models::PlayMethod::Transcode,
                    play_session_id: Some("0123456789abcdef".into()),
                    media_source_id: None,
                    live_stream_id: None,
                    transcoding_offset_ticks: 0,
                    is_hls: true,
                },
                source: jellyfin_api::models::MediaSourceInfo { name: Some(format!("n {}", m[2])), ..Default::default() },
                is_video: true,
                ..Default::default()
            }),
            server_url: Some(format!("http://srv/?{}", m[3])),
            app_name: "esseFiN".into(),
            app_version: "2.1.0".into(),
            ..Default::default()
        };
        let derived = Derived::default();
        let exp = |_: &str| true;
        let lines = sniff.lines.clone();
        let snap = Snapshot { props: &src, app: &app, renderer: &info, derived: &derived, log_lines: &lines, expanded: &exp, report: true };
        let tr = |k: &str| en(k);
        let g = gctx(&tr);
        let mut sets = SeriesSet::default();
        let text = build(&snap, &first_lines(&[], [].iter(), None), &mut sets, &g, "2026-12-15 21:04:11", "de-de");
        assert!(!text.contains(TOK), "{text}");
        assert!(!text.contains("http-header-fields"));
        assert!(text.starts_with("esseFiN playback info — 2026-12-15 21:04:11 (UI language: de-de)"));
        // English labels whatever the UI language.
        assert!(text.contains("## Overview"));
        assert!(text.contains("Graphics: Video D3D11 (gpu-next, native) · UI OpenGL"), "{text}");
        assert!(text.contains("## Renderer log"));
        // The log once, at the end (not also as a Graphics section).
        assert_eq!(text.matches("Renderer log").count(), 1, "{text}");
        // Every page in order.
        let pos = |s: &str| text.find(s).unwrap_or(usize::MAX);
        assert!(pos("## Overview") < pos("## Video") && pos("## Video") < pos("## Audio") && pos("## mpv") < pos("## System"));
        // Ids are full length in the report.
        assert!(text.contains("session 0123456789abcdef"), "{text}");
        let _ = Node::None;
    }

    fn report_for(src: &MapSource, app: &AppFacts, sniff: &SniffState) -> String {
        let info = detect(&DetectInput {
            src,
            status: OutputStatus { requested: OutputMode::Native, effective: OutputMode::Native, reason: None },
            sniff,
            gl: None,
            card: None,
            has_file: true,
            ui: &Program { build_date: "2026-12-30".into(), toolkit: "Toolkit 1".into(), graphics: "OpenGL".into(), ..Default::default() },
        });
        let derived = Derived { frames_played: 1440, drops_window: Some((1, 0)), ..Default::default() };
        let exp = |_: &str| false;
        let lines = sniff.lines.clone();
        let snap = Snapshot { props: src, app, renderer: &info, derived: &derived, log_lines: &lines, expanded: &exp, report: true };
        let tr = |k: &str| en(k);
        let g = gctx(&tr);
        let mut sets = SeriesSet::default();
        let mut health = media_rules::health::Health::default();
        health.note(72.0, media_rules::health::Happened::PlayerReset);
        let states = [State::NoSound, State::Paused];
        let first = first_lines(&states, health.history().entries(), Some(Arrival::Original));
        build(&snap, &first, &mut sets, &g, "2026-12-16 08:00:00", "en-us")
    }

    #[test]
    fn golden_report_sections_and_values() {
        let src = MapSource::default()
            .with("current-vo", "gpu-next")
            .with("current-gpu-context", "d3d11")
            .with("vo-configured", Node::Flag(true))
            .with("mpv-version", "mpv v0.42.0")
            .with("frame-drop-count", Node::Int(12))
            .with("decoder-frame-drop-count", Node::Int(0))
            .with("estimated-vf-fps", 24.0)
            .with("options/cscale", "")
            .with("options/video-aspect-override", -2.0)
            .with("options/audio-spdif", "")
            .with("options/hwdec", "auto-safe")
            .node("video-params", json!({"w": 1280, "h": 720, "primaries": "bt.709", "gamma": "bt.1886", "pixelformat": "yuv420p"}));
        let mut sniff = SniffState::default();
        sniff_into(&mut sniff, "vo/gpu-next/d3d11", "Using Direct3D 11 feature level 12_1");
        sniff_into(&mut sniff, "vo/gpu-next/d3d11", "Using DXGI 1.2+");
        let app = AppFacts { play: Some(PlayFacts { is_video: true, ..Default::default() }), app_name: "esseFiN".into(), app_version: "2.1.0".into(), platform: "Windows 11 · x86_64".into(), ..Default::default() };
        let text = report_for(&src, &app, &sniff);
        let lines: Vec<&str> = text.lines().collect();
        // Golden header lines.
        assert_eq!(lines[0], "esseFiN playback info — 2026-12-16 08:00:00 (UI language: en-us)");
        assert_eq!(lines[1], "App 2.1.0 (2026-12-30) · Windows 11 · x86_64 · mpv v0.42.0 · client API ");
        let has = |l: &str| lines.contains(&l);
        assert!(has("Graphics API: Direct3D 11 (feature level 12_1, DXGI 1.2+)"), "{text}");
        // Drops over the frames-played span: 1 of 1 440, not 12.
        assert!(has("Dropped by output: 12 · 1 since the panel opened (0.07 %)"), "{text}");
        // mpv's sentinels in words.
        assert!(has("cscale: same as scale"), "{text}");
        assert!(has("video-aspect-override: no override"), "{text}");
        assert!(has("audio-spdif: none (no passthrough)"), "{text}");
        assert!(has("## Renderer log"));
        assert!(has("[vo/gpu-next/d3d11] Using DXGI 1.2+"));
        // Every page of a video item, in order; no raw i18n ids anywhere.
        let heads: Vec<&str> = lines.iter().copied().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(heads, ["## What happened", "## Overview", "## Video", "## Audio", "## Graphics", "## Timing", "## Network", "## Jellyfin", "## mpv", "## System", "## Graphs (last window)", "## Renderer log"]);
        // How it is doing comes first.
        let first: Vec<&str> = lines[2..].iter().copied().filter(|l| !l.is_empty()).take(4).collect();
        assert_eq!(first, ["No sound: esseFiN lost the sound output.", "Paused: Original file, nothing converted", "## What happened", "1:12  Player reset"]);
        assert!(!text.contains("StatsValue") && !text.contains("StatsGraph"), "{text}");
    }

    #[test]
    fn audio_only_reports_skip_the_video_pages() {
        let src = MapSource::default().with("mpv-version", "mpv v0.42.0").node("track-list", json!([{"id": 1, "type": "audio", "selected": true}])).with("time-pos", 3.0);
        let app = AppFacts { play: Some(PlayFacts { is_audio: true, ..Default::default() }), ..Default::default() };
        let text = report_for(&src, &app, &SniffState::default());
        for page in ["## Video", "## Graphics", "## Timing"] {
            assert!(!text.lines().any(|l| l == page), "{page} in\n{text}");
        }
        assert!(text.lines().any(|l| l == "## Audio"));
    }
}
