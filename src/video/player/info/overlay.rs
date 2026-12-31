//! The plain text for looking for faults: file, video, audio, performance, cache and the rest, as
//! mpv has them. It is read once a second while somebody looks.

use super::renderer::{self, RendererInfo};
use super::snapshot::AppFacts;
use super::source::{self, PropSource};
use super::output::Window;
use super::{format, redact};

/// What the program is and runs on.
pub fn host(facts: &AppFacts, info: &RendererInfo, window: &Window, mpv_version: &str, display_fps: Option<f64>, addresses: &[String]) -> String {
    use std::fmt::Write;
    let ui = &info.ui;
    let or = |s: &str| if s.is_empty() { "unknown".to_owned() } else { s.to_owned() };
    let mut s = String::new();
    let _ = writeln!(s, "{}", facts.app_name);
    let _ = writeln!(s, "  Version: {} built: {}", facts.app_version, or(&ui.build_date));
    let _ = writeln!(s, "  Server Version: {}", facts.server_version.as_deref().unwrap_or_default());
    let _ = writeln!(s, "  Server URL: {}", redact::redact(facts.server_url.as_deref().unwrap_or_default()));
    let _ = writeln!(s, "  Platform: {}", facts.platform);
    let _ = writeln!(s, "  User-Agent: {}", facts.user_agent);
    let api = facts.client_api.as_deref().unwrap_or_default();
    let _ = writeln!(s, "  Toolkit: {}, {mpv_version} (client API {api})", or(&ui.toolkit));
    s.push('\n');
    let _ = writeln!(s, "Files");
    let _ = writeln!(s, "  Log file: {}", ui.log_path);
    let _ = writeln!(s, "  Config file: {}", ui.config_path);
    s.push('\n');
    let _ = writeln!(s, "Network Addresses");
    for address in addresses {
        let _ = writeln!(s, "  {address}");
    }
    s.push('\n');
    let _ = writeln!(s, "Display");
    let rate = display_fps.map(|f| format!(" at {f} Hz")).unwrap_or_default();
    let _ = writeln!(s, "  Current screen: {}{rate}", or(&window.screen));
    s.push('\n');
    if let Some(g) = &info.gl {
        let _ = writeln!(s, "OpenGL");
        let _ = writeln!(s, "  Vendor: {}", g.vendor);
        let _ = writeln!(s, "  Renderer: {}", g.renderer);
        let _ = writeln!(s, "  Version: {}", g.version);
        let _ = writeln!(s, "  GLSL: {}", g.glsl);
        s.push('\n');
    }
    let _ = writeln!(s, "Window");
    let _ = writeln!(s, "  {}", or(&window.text().unwrap_or_default()));
    for screen in &window.screens {
        let _ = writeln!(s, "  Screen {}", screen.text());
    }
    s
}

/// `display_fps`: the rate of the screen as the program knows it.
pub fn text(src: &dyn PropSource, info: &RendererInfo, display_fps: Option<f64>) -> String {
    use std::fmt::Write;
    let g = |p: &str| -> String {
        let v = src.node(p).and_then(source::node_text).unwrap_or_default();
        let v: String = v.chars().take(400).collect();
        redact::redact(&v)
    };
    let at = |n: &str, k: &str| src.at(n, k).and_then(source::node_text).unwrap_or_default();
    let audio_format = |prop: &str| {
        let format = at(prop, "format");
        if let Some(codec) = format.strip_prefix("spdif-") {
            format!("passthrough ({codec})")
        } else {
            let hr = at(prop, "hr-channels");
            let full = at(prop, "channels");
            if hr != full && !full.is_empty() { format!("{hr} ({full})") } else { hr }
        }
    };
    let flag = |p: &str| src.bool(p).unwrap_or(false);
    let mut s = String::new();
    let _ = writeln!(s, "File:");
    let _ = writeln!(s, "URL: {}", g("path"));
    let _ = writeln!(s, "Container: {}", g("file-format"));
    let native = flag("seekable") && !flag("partially-seekable");
    let _ = writeln!(s, "Native seeking: {}", if native { "yes" } else { "no" });
    s.push('\n');
    let _ = writeln!(s, "Video:");
    let _ = writeln!(s, "Codec: {}", g("video-codec"));
    let _ = writeln!(s, "Size: {}x{}", at("video-params", "dw"), at("video-params", "dh"));
    let _ = writeln!(s, "FPS (container): {}", g("container-fps"));
    let _ = writeln!(s, "FPS (filters): {}", g("estimated-vf-fps"));
    let _ = writeln!(s, "Aspect: {}", at("video-params", "aspect"));
    let rate = |p: &str| src.f64(p).filter(|b| *b > 0.0).map(format::bitrate).unwrap_or_else(|| "unknown".into());
    let _ = writeln!(s, "Bitrate: {}", rate("video-bitrate"));
    let _ = writeln!(
        s,
        "Display FPS: {} ({})",
        src.option("display-fps-override").unwrap_or_default(),
        display_fps.map(|f| format!("{f}")).unwrap_or_else(|| "0".into())
    );
    let _ = writeln!(s, "Hardware Decoding: {} ({})", g("hwdec-current"), g("hwdec-interop"));
    let api = renderer::api_long(info);
    let _ = writeln!(s, "Output driver: {} ({})", g("current-vo"), if api.is_empty() { "-".into() } else { api });
    // The target: mpv's target parameters, else (the libmpv VO may not report them) the target
    // options, "auto" meaning a plain picture.
    let target = |k: &str, opt: &str| {
        let v = at("video-target-params", k);
        if v.is_empty() { src.option(opt).filter(|o| !o.is_empty()).unwrap_or_else(|| "auto".into()) } else { v }
    };
    let _ = writeln!(
        s,
        "Colors: {}/{} -> {}/{}",
        at("video-params", "primaries"),
        at("video-params", "gamma"),
        target("primaries", "target-prim"),
        target("gamma", "target-trc")
    );
    s.push('\n');
    let _ = writeln!(s, "Audio:");
    let _ = writeln!(s, "Codec: {}", g("audio-codec"));
    let _ = writeln!(s, "Bitrate: {}", rate("audio-bitrate"));
    let _ = writeln!(s, "Channels: {} -> {}", audio_format("audio-params"), audio_format("audio-out-params"));
    let _ = writeln!(s, "Output driver: {}", g("current-ao"));
    s.push('\n');
    let _ = writeln!(s, "Performance:");
    let _ = writeln!(s, "A/V: {}", g("avsync"));
    let _ = writeln!(s, "Dropped frames: {}/{}", g("frame-drop-count"), g("decoder-frame-drop-count"));
    if flag("display-sync-active") {
        let _ = writeln!(s, "Display Sync: yes (ratio {})", g("vsync-ratio"));
        let _ = writeln!(s, "Mistimed frames: {}/{}", g("mistimed-frame-count"), g("vo-delayed-frame-count"));
        let _ = writeln!(s, "Measured FPS: {} ({})", g("estimated-display-fps"), g("vsync-jitter"));
        let _ = writeln!(s, "V. speed corr.: {}", g("video-speed-correction"));
        let _ = writeln!(s, "A. speed corr.: {}", g("audio-speed-correction"));
    } else {
        let _ = writeln!(s, "Display Sync: no");
    }
    s.push('\n');
    let _ = writeln!(s, "Cache:");
    let _ = writeln!(s, "Seconds: {}", g("demuxer-cache-duration"));
    let _ = writeln!(s, "Buffering: {}", g("cache-buffering-state"));
    let _ = writeln!(s, "Speed: {}", g("cache-speed"));
    s.push('\n');
    let _ = writeln!(s, "Misc:");
    let _ = writeln!(s, "Time: {} / {} ({}%)", g("playback-time"), g("duration"), g("percent-pos"));
    let _ = writeln!(
        s,
        "State: {}{}{}{}",
        if flag("pause") { "paused " } else { "" },
        if flag("paused-for-cache") { "buffering " } else { "" },
        if flag("core-idle") { "waiting " } else { "playing " },
        if flag("seeking") { "seeking " } else { "" }
    );
    s
}

/// What it reads.
pub const PROPS: &[&str] = &[
    "idle-active",
    "path",
    "file-format",
    "seekable",
    "partially-seekable",
    "video-codec",
    "video-params",
    "container-fps",
    "estimated-vf-fps",
    "video-bitrate",
    "options/display-fps-override",
    "options/target-prim",
    "options/target-trc",
    "hwdec-current",
    "hwdec-interop",
    "current-vo",
    "current-gpu-context",
    "video-target-params",
    "audio-codec",
    "audio-bitrate",
    "audio-params",
    "audio-out-params",
    "current-ao",
    "avsync",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "display-sync-active",
    "vsync-ratio",
    "mistimed-frame-count",
    "vo-delayed-frame-count",
    "estimated-display-fps",
    "vsync-jitter",
    "video-speed-correction",
    "audio-speed-correction",
    "demuxer-cache-duration",
    "cache-buffering-state",
    "cache-speed",
    "playback-time",
    "duration",
    "percent-pos",
    "pause",
    "paused-for-cache",
    "core-idle",
    "seeking",
    "vo-configured",
    "mpv-version",
];

#[cfg(test)]
mod tests {
    use super::super::output::{OutputMode, Program};
    use super::super::renderer::{DetectInput, OutputStatus, SniffState, detect};
    use super::super::source::MapSource;
    use super::*;

    #[test]
    fn it_names_what_really_draws() {
        let tok = "0123456789abcdef0123456789abcdef";
        let native = MapSource::default()
            .with("current-vo", "gpu-next")
            .with("current-gpu-context", "d3d11")
            .with("options/gpu-api", "d3d11")
            .with("options/display-fps-override", 59.94)
            .with("path", format!("http://srv/v?api_key={tok}").as_str());
        let st = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Native, reason: None };
        let det = |s: &MapSource, st: OutputStatus| {
            detect(&DetectInput { src: s, status: st, sniff: &SniffState::default(), gl: None, card: None, has_file: true, ui: &Program::default() })
        };
        let native_text = text(&native, &det(&native, st.clone()), Some(59.94));
        assert!(native_text.contains("Output driver: gpu-next (Direct3D 11)"), "{native_text}");
        assert!(native_text.contains("Display FPS: 59.94 (59.94)"), "{native_text}");
        assert!(!native_text.contains(tok));
        // After a fallback the option still says d3d11; the line says OpenGL.
        let fell = MapSource::default().with("current-vo", "libmpv").with("options/gpu-api", "d3d11");
        let st2 = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Embedded, reason: Some("x".into()) };
        let fell_text = text(&fell, &det(&fell, st2), None);
        assert!(fell_text.contains("Output driver: libmpv (OpenGL"), "{fell_text}");
        // The parts in their order.
        let order = ["File:", "URL:", "Container:", "Native seeking:", "Video:", "Codec:", "Size:", "Audio:", "Performance:", "Cache:", "Misc:", "State:"];
        let mut last = 0;
        for o in order {
            let p = fell_text[last..].find(o).map(|p| p + last).unwrap_or_else(|| panic!("{o}"));
            last = p;
        }
    }
}
