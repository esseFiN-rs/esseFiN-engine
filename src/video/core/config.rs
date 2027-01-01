//! Mapping of desktop settings to mpv options (DESK-114, DESK-121, DESK-145…DESK-172).
//!
//! Everything here is pure: callers pass a settings getter and apply the returned options.

use std::collections::BTreeMap;

use serde_json::Value;

use super::super::subtitle_style::{BOX, BOX_MARGIN};

/// `(section, key) -> value` settings lookup.
pub type Get<'a> = &'a dyn Fn(&str, &str) -> Value;

pub type Opts = Vec<(String, String)>;

/// mpv shows the picture with an output of its own; elsewhere the program draws it with OpenGL.
pub const OWN_OUTPUT: bool = cfg!(windows);

fn s(get: Get, sec: &str, key: &str) -> String {
    match get(sec, key) {
        Value::String(v) => v,
        Value::Bool(b) => if b { "true".into() } else { "false".into() },
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn b(get: Get, sec: &str, key: &str) -> bool {
    match get(sec, key) {
        Value::Bool(v) => v,
        Value::String(v) => v == "true",
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        _ => false,
    }
}

fn push(o: &mut Opts, k: &str, v: impl Into<String>) {
    o.push((k.to_string(), v.into()));
}

/// Options set before `mpv_initialize` (DESK-114).
pub fn init_options(data_name: &str) -> Opts {
    // (The video output, `vo`, comes from the program.)
    let mut o = Opts::new();
    push(&mut o, "osd-level", "0");
    push(&mut o, "demuxer-mkv-probe-start-time", "no");
    push(&mut o, "demuxer-lavf-probe-info", "yes");
    push(&mut o, "audio-fallback-to-null", "yes");
    push(&mut o, "ad-lavc-downmix", "no");
    push(&mut o, "audio-client-name", data_name);
    push(&mut o, "title", data_name);
    // `cache-seek-min` (DESK-114) no longer exists in mpv 0.42; the demuxer cache covers it.
    // yt-dlp is enabled per-load for YouTube trailers only (design decision).
    push(&mut o, "ytdl", "no");
    push(&mut o, "video-timing-offset", "0");
    // PLAY-102: hr-seek off (load-time starts and long ways on the bar are not exact; other seeks
    // pass `exact`), and every codec may use hwdec.
    push(&mut o, "hr-seek", "no");
    push(&mut o, "hwdec-codecs", "all");
    push(&mut o, "idle", "yes");
    push(&mut o, "keep-open", "no");
    // mpv's own key bindings stay off (`input-builtin-bindings=no`) while bindings from the
    // user's input.conf and scripts (`mp.add_key_binding` is "weak", gated by
    // `input-default-bindings`) work; keys only reach mpv through the app ([`super::super::user_mpv`]).
    push(&mut o, "input-default-bindings", "yes");
    push(&mut o, "input-builtin-bindings", "no");
    push(&mut o, "input-vo-keyboard", "no");
    o
}

/// mpv log level → app log level (DESK-039): `v` and finer → debug, `info`/`status` → info,
/// `warn` → warn, `error`/`fatal` → critical.
pub fn mpv_log_level(level: &str) -> log::Level {
    match level {
        "fatal" | "error" => log::Level::Error,
        "warn" => log::Level::Warn,
        "info" | "status" => log::Level::Info,
        _ => log::Level::Debug,
    }
}

/// TLS options for mpv (DESK-006, DESK-064). `ignore_ssl` = `--ignore-certificate-errors` or
/// `main.ignoreSSLErrors`; `system_bundle` = Linux/BSD (CA bundle detection applies);
/// `bundle` = the detected CA bundle. Errors with the fatal message when detection is on but
/// no bundle exists.
pub fn tls_options(ignore_ssl: bool, system_bundle: bool, autodetect: bool, bundle: Option<&str>) -> Result<Opts, String> {
    let mut o = Opts::new();
    if ignore_ssl {
        push(&mut o, "tls-ca-file", "");
        push(&mut o, "tls-verify", "no");
    } else if system_bundle {
        if autodetect {
            let Some(b) = bundle else { return Err("Failed to locate CA bundle.".into()) };
            push(&mut o, "tls-ca-file", b);
            push(&mut o, "tls-verify", "yes");
        } else {
            push(&mut o, "tls-verify", "yes");
        }
    } else {
        // Windows/macOS: never use a CA file baked into the mpv build.
        push(&mut o, "tls-ca-file", "");
        push(&mut o, "tls-verify", "yes");
    }
    Ok(o)
}

/// Options set after [`init_options`] from host state: verbose mpv logging (DESK-039), TLS,
/// the app user agent (DESK-219), `video.debug.force_vo` (DESK-114, DESK-161) and mpv's disk
/// caches inside the profile cache dir, so portable mode writes nothing elsewhere (DESK-253), and the
/// bundled subtitle fonts dir ([`super::fonts`]).
pub fn host_options(tls: Opts, user_agent: &str, force_vo: &str, cache_dir: Option<&str>, fonts_dir: Option<&str>) -> Opts {
    let mut o = Opts::new();
    push(&mut o, "msg-level", "all=v");
    if let Some(dir) = cache_dir {
        push(&mut o, "gpu-shader-cache-dir", format!("{dir}/mpv-shaders"));
        push(&mut o, "icc-cache-dir", format!("{dir}/mpv-icc"));
        // mpv's watch-later state (save-position-on-quit, write-watch-later-config) stays in the
        // profile, away from the standalone mpv's folder.
        push(&mut o, "watch-later-dir", format!("{dir}/mpv-watch-later"));
    }
    // Jellyfin chooses where playback starts; mpv must not seek on its own from saved state.
    push(&mut o, "resume-playback", "no");
    if let Some(dir) = fonts_dir {
        push(&mut o, "sub-fonts-dir", dir);
    }
    o.extend(tls);
    push(&mut o, "user-agent", user_agent);
    if !force_vo.trim().is_empty() {
        push(&mut o, "vo", force_vo.trim());
    }
    o
}

/// Result of the audio configuration (DESK-145…DESK-153).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioConfig {
    pub options: Opts,
    /// Codecs passed through (mpv `audio-spdif`).
    pub spdif: Vec<String>,
    pub device_type: String,
    pub ac3_passthrough: bool,
}

impl AudioConfig {
    /// One-line summary logged after each audio config (DESK-153).
    pub fn log_line(&self, ac3_transcoding: bool) -> String {
        let dev = self.options.iter().find(|(k, _)| k == "audio-device").map(|(_, v)| v.as_str()).unwrap_or("auto");
        let ch = self.options.iter().find(|(k, _)| k == "audio-channels").map(|(_, v)| v.as_str()).unwrap_or("");
        let pt = if self.spdif.is_empty() { "none".to_string() } else { self.spdif.join(",") };
        format!(
            "Audio Config - device: {dev}, channel layout: {ch}, passthrough codecs: {pt}, ac3 transcoding: {}",
            if ac3_transcoding { "yes" } else { "no" }
        )
    }
}

/// `available_devices` = names from mpv `audio-device-list`; `None` when unknown (skip the check).
pub fn audio_config(get: Get, available_devices: Option<&[String]>) -> AudioConfig {
    let mut o = Opts::new();
    let device_type = {
        let t = s(get, "audio", "devicetype");
        if t.is_empty() { "basic".to_string() } else { t }
    };
    let mut channels = s(get, "audio", "channels");
    if channels.is_empty() {
        channels = "2.0".into();
    }
    if device_type == "spdif" {
        channels = "2.0".into();
    }
    push(&mut o, "audio-channels", channels);

    let mut device = s(get, "audio", "device");
    if device.is_empty() {
        device = "auto".into();
    }
    if let Some(list) = available_devices
        && device != "auto" && !list.iter().any(|d| d == &device)
    {
        log::info!("Not using audio device {device} because it's not present.");
        device = "auto".into();
    }
    push(&mut o, "audio-device", device);
    push(&mut o, "audio-normalize-downmix", if b(get, "audio", "normalize") { "yes" } else { "no" });
    // (An older settings file says nothing.)
    push(&mut o, "audio-pitch-correction", if get("audio", "keep_pitch") == Value::Bool(false) { "no" } else { "yes" });
    push(&mut o, "audio-swresample-o", "surround_mix_level=1");
    push(&mut o, "audio-exclusive", if b(get, "audio", "exclusive") { "yes" } else { "no" });
    // "Maximum volume": how far the player volume goes (mpv `volume-max`). A `volume-max` in the
    // user's mpv.conf comes after the app's options and wins.
    push(&mut o, "volume-max", format!("{}", volume_max(get)));

    let candidates: &[&str] = match device_type.as_str() {
        "spdif" => &["ac3", "dts"],
        "hdmi" => &["ac3", "dts", "eac3", "dts-hd", "truehd"],
        _ => &[],
    };
    let mut spdif: Vec<String> =
        candidates.iter().filter(|c| b(get, "audio", &format!("passthrough.{c}"))).map(|c| c.to_string()).collect();
    if spdif.iter().any(|c| c == "dts-hd") {
        spdif.retain(|c| c != "dts");
    }
    push(&mut o, "audio-spdif", spdif.join(","));
    let ac3_passthrough = spdif.iter().any(|c| c == "ac3");
    AudioConfig { options: o, spdif, device_type, ac3_passthrough }
}

/// Default of the "Maximum volume" setting (`audio.volume_max`), in percent.
pub const DEFAULT_VOLUME_MAX: f64 = 400.0;

/// The "Maximum volume" setting (`audio.volume_max`): percent, within mpv's `volume-max` range
/// (100–1000); missing or unreadable = [`DEFAULT_VOLUME_MAX`].
pub fn volume_max(get: Get) -> f64 {
    let v: f64 = s(get, "audio", "volume_max").trim().parse().unwrap_or(DEFAULT_VOLUME_MAX);
    if v.is_finite() { v.clamp(100.0, 1000.0) } else { DEFAULT_VOLUME_MAX }
}

/// Whether the `@ac3:lavcac3enc` filter must be active (DESK-152).
pub fn ac3_filter_needed(cfg: &AudioConfig, codec: &str, channels: i64) -> bool {
    cfg.device_type == "spdif" && cfg.ac3_passthrough && !cfg.spdif.iter().any(|c| c == codec) && channels > 2
}

/// Whether mpv sends sound of this codec on as it is, with this `audio-spdif`.
pub fn passed_through(audio_spdif: &str, codec: &str) -> bool {
    audio_spdif.split(',').any(|c| c == codec || (c == "dts-hd" && codec == "dts"))
}

/// `hwdec` and its picture format for `video.hardwareDecoding`: `copy` is `auto-copy`, since the
/// decoded picture has to reach OpenGL. `own`: mpv shows the picture by itself, with what it was
/// decoded with, and nothing has to be copied.
pub fn hwdec(setting: &str, own: bool) -> (&'static str, &'static str) {
    match setting {
        "disabled" => ("no", "no"),
        _ if own => ("auto-safe", "no"),
        "enabled" => ("auto", "no"),
        "osx_compat" => ("auto", "uyvy422"),
        _ => ("auto-copy", "no"),
    }
}

/// Video options (DESK-143, DESK-154…DESK-157).
pub fn video_options(get: Get, display_fps: Option<f64>) -> Opts {
    let mut o = Opts::new();
    let (hwdec, fmt) = hwdec(&s(get, "video", "hardwareDecoding"), OWN_OUTPUT);
    push(&mut o, "hwdec", hwdec);
    push(&mut o, "hwdec-image-format", fmt);
    push(&mut o, "deinterlace", if b(get, "video", "deinterlace") { "yes" } else { "no" });
    let sync = s(get, "video", "sync_mode");
    push(&mut o, "video-sync", if sync.is_empty() { "audio".to_string() } else { sync });
    let cache_mb: u64 = s(get, "video", "cache").parse().unwrap_or(75);
    let cache = cache_mb * 1024 * 1024;
    push(&mut o, "demuxer-max-bytes", cache.to_string());
    // As much behind as ahead (PLAY-102: 10 MB, four seconds of a large film), unless somebody wants
    // less: skips back find what they need without the server.
    let (back, as_ahead) = match s(get, "video", "cache_back").as_str() {
        "half" => (cache / 2, false),
        "10" => (cache / 10, false),
        "0" => (0, false),
        _ => (cache, true),
    };
    push(&mut o, "demuxer-max-back-bytes", back.to_string());
    // (Else it takes what is free of the part ahead as well.)
    push(&mut o, "demuxer-donate-buffer", if as_ahead { "yes" } else { "no" });
    if let Some(fps) = display_fps.filter(|f| *f > 0.0) {
        push(&mut o, "display-fps-override", format!("{fps}"));
    }
    o
}

/// Aspect options (DESK-158). `decoded_aspect` = width/height of the decoded video, if known.
/// Returns `None` for `custom` (leave mpv untouched).
pub fn aspect_options(aspect: &str, decoded_aspect: Option<f64>) -> Option<Opts> {
    let mut o: Opts = vec![
        ("video-unscaled".into(), "no".into()),
        ("video-aspect-override".into(), "no".into()),
        ("keepaspect".into(), "yes".into()),
        ("panscan".into(), "0".into()),
    ];
    let set = |o: &mut Opts, k: &str, v: &str| {
        if let Some(e) = o.iter_mut().find(|(key, _)| key == k) {
            e.1 = v.to_string();
        }
    };
    match aspect {
        "custom" => return None,
        "zoom" => set(&mut o, "panscan", "1.0"),
        "force_4_3" => set(&mut o, "video-aspect-override", "4:3"),
        "force_16_9" => set(&mut o, "video-aspect-override", "16:9"),
        "force_16_9_if_4_3" => {
            if decoded_aspect.is_some_and(|a| (a - 4.0 / 3.0).abs() < 0.1) {
                set(&mut o, "video-aspect-override", "16:9");
            }
        }
        "stretch" => set(&mut o, "keepaspect", "no"),
        "noscaling" => set(&mut o, "video-unscaled", "yes"),
        _ => {}
    }
    Some(o)
}

/// Subtitle options (DESK-162…DESK-169); only non-default values are emitted (DESK-170).
pub fn subtitle_options(get: Get) -> Opts {
    let mut o = Opts::new();
    let border_shadow = match get("subtitles", "ass_scale_border_and_shadow") {
        Value::Null => true,
        _ => b(get, "subtitles", "ass_scale_border_and_shadow"),
    };
    push(&mut o, "sub-ass-style-overrides", format!("ScaledBorderAndShadow={}", if border_shadow { "yes" } else { "no" }));
    let ovr = s(get, "subtitles", "ass_style_override");
    if !ovr.is_empty() {
        push(&mut o, "sub-ass-override", ovr);
    }
    let placement = s(get, "subtitles", "placement");
    let (x, y) = placement.split_once(',').unwrap_or((&placement, "bottom"));
    let height = subtitle_height(get);
    if !placement.is_empty() {
        push(&mut o, "sub-align-x", x.trim());
    }
    if y.trim() == "top" {
        push(&mut o, "sub-pos", "10");
    } else if !placement.is_empty() || height > 0.0 {
        push(&mut o, "sub-pos", format!("{}", 100.0 - height));
    }
    for (key, opt) in [("color", "sub-color"), ("border_color", "sub-border-color")] {
        let v = s(get, "subtitles", key);
        if !v.is_empty() {
            push(&mut o, opt, v);
        }
    }
    let border = s(get, "subtitles", "border_size");
    if !border.is_empty() && border != "-1" {
        push(&mut o, "sub-border-size", border);
    }
    let (bg, bga) = (s(get, "subtitles", "background_color"), s(get, "subtitles", "background_transparency"));
    if !bg.is_empty() || !bga.is_empty() {
        // (Only one of them was chosen: black, and dark enough to read on.)
        let (bg, bga) = (if bg.is_empty() { "#000000" } else { &bg }, if bga.is_empty() { "C0" } else { &bga });
        push(&mut o, "sub-back-color", format!("#{bga}{}", bg.trim_start_matches('#')));
        if bga != "00" {
            push(&mut o, "sub-border-style", BOX);
            push(&mut o, "sub-shadow-offset", format!("{BOX_MARGIN}"));
        }
    }
    let size: f64 = s(get, "subtitles", "size").parse().unwrap_or(-1.0);
    let scale = subtitle_scale(get);
    if size > 0.0 || scale != 100.0 {
        push(&mut o, "sub-scale", format!("{}", if size > 0.0 { size / 32.0 } else { 1.0 } * scale / 100.0));
    }
    let font = s(get, "subtitles", "font");
    if !font.is_empty() {
        push(&mut o, "sub-font", font);
    }
    o
}

/// The least, the most and the step of `subtitles.player_scale`: percent of the size that is chosen.
pub const SUBTITLE_SCALE: (f64, f64, f64) = (50.0, 200.0, 10.0);
/// And of `subtitles.player_height`: percent of the picture that subtitles stand higher.
pub const SUBTITLE_HEIGHT: (f64, f64, f64) = (0.0, 40.0, 2.0);

pub fn subtitle_scale(get: Get) -> f64 {
    get("subtitles", "player_scale").as_f64().unwrap_or(100.0).clamp(SUBTITLE_SCALE.0, SUBTITLE_SCALE.1)
}

pub fn subtitle_height(get: Get) -> f64 {
    get("subtitles", "player_height").as_f64().unwrap_or(0.0).clamp(SUBTITLE_HEIGHT.0, SUBTITLE_HEIGHT.1)
}

/// "Extra options" as they go over `below`, all that was said before. The ones that come with the
/// program say how the shadow is. A box has none, and its colour and its margin would come from
/// there: those lines give way to one.
pub fn extra_over<'a>(below: impl IntoIterator<Item = (&'a str, &'a str)>, mut extra: Opts) -> Opts {
    let style = below.into_iter().filter(|(k, _)| *k == "sub-border-style").last();
    if style.is_some_and(|(_, v)| v == BOX) && !extra.iter().any(|(k, _)| k == "sub-border-style") {
        extra.retain(|(k, _)| k != "sub-shadow-color" && k != "sub-shadow-offset");
    }
    extra
}

/// Parse "Manual MPV Configuration" (DESK-171) in mpv.conf syntax: `key=value` per line, values
/// optionally in `"…"` or `'…'`, `#` comments, an optional leading `--`, and a bare `flag`
/// meaning `flag=yes`. An unquoted `#` only starts a comment after whitespace, so
/// `sub-color=#FFFFFF` works unquoted.
pub fn parse_other_conf(text: &str) -> Opts {
    text.split(['\r', '\n'])
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let line = line.strip_prefix("--").unwrap_or(line);
            let (k, v) = match line.split_once('=') {
                Some((k, v)) => (k, Some(v.trim())),
                None => (line, None),
            };
            let k = strip_comment(k).trim().trim_matches(['"', '\'']);
            if k.is_empty() {
                return None;
            }
            let v = match v {
                None => "yes".to_string(),
                Some(v) => match v.chars().next() {
                    Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or("").to_string(),
                    _ => strip_comment(v).trim().to_string(),
                },
            };
            (!v.is_empty()).then(|| (k.to_string(), v))
        })
        .collect()
}

fn strip_comment(s: &str) -> &str {
    s.char_indices()
        .find(|&(i, c)| c == '#' && i > 0 && s[..i].ends_with(char::is_whitespace))
        .map_or(s, |(i, _)| &s[..i])
}

/// A list-option modifier (`vf-append`, `alang-pre`, `script-opts-add`, …) as the base option
/// and its `change-list` operation.
pub fn list_change(name: &str) -> Option<(&str, &'static str)> {
    for op in ["append", "add", "pre", "set", "clr", "remove", "del", "toggle"] {
        if let Some(base) = name.strip_suffix(op).and_then(|b| b.strip_suffix('-'))
            && !base.is_empty()
        {
            return Some((base, op));
        }
    }
    None
}

/// Total audio delay in ms (DESK-121).
pub fn audio_delay_ms(get: Get, display_rate: Option<f64>, user_delay_ms: f64) -> f64 {
    let key = match display_rate {
        Some(r) if (r - 24.0).abs() <= 0.5 => "audio_delay.24hz",
        Some(r) if (r - 25.0).abs() <= 0.5 => "audio_delay.25hz",
        Some(r) if (r - 50.0).abs() <= 0.5 => "audio_delay.50hz",
        _ => "audio_delay.normal",
    };
    let fixed = get("video", key).as_f64().unwrap_or(0.0);
    fixed + user_delay_ms
}

/// What each sound output has as a delay of its own (`audio.device_delays`), in ms by mpv's name of
/// it. What is no number counts as none.
pub fn device_delays(get: Get) -> BTreeMap<String, f64> {
    let Value::Object(all) = get("audio", "device_delays") else { return BTreeMap::new() };
    all.into_iter().filter_map(|(name, ms)| Some((name, ms.as_f64()?.clamp(-MOST_DELAY, MOST_DELAY)))).collect()
}

/// The sliders of the audio delays go so far to both sides, in ms.
pub const MOST_DELAY: f64 = 300.0;

/// `audio-delay` among the user's own options, in ms (mpv counts in seconds). The last one counts;
/// what is no number counts as none.
pub fn conf_audio_delay_ms(own: &[(String, String)]) -> Option<f64> {
    let (_, secs) = own.iter().rev().find(|(k, _)| k == "audio-delay")?;
    secs.trim().parse::<f64>().ok().filter(|s| s.is_finite()).map(|s| s * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn getter(pairs: &[(&str, &str, Value)]) -> impl Fn(&str, &str) -> Value + use<> {
        let m: HashMap<(String, String), Value> =
            pairs.iter().map(|(s, k, v)| ((s.to_string(), k.to_string()), v.clone())).collect();
        move |s: &str, k: &str| m.get(&(s.to_string(), k.to_string())).cloned().unwrap_or(Value::Null)
    }

    fn get<'a>(o: &'a Opts, k: &str) -> Option<&'a str> {
        o.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn every_output_can_have_a_delay() {
        assert!(device_delays(&getter(&[])).is_empty());
        let kept = json!({ "auto": 20, "alsa/hdmi:0": -120.0, "pulse/a": "soon", "pulse/b": null, "pulse/c": 9000 });
        let delays = device_delays(&getter(&[("audio", "device_delays", kept)]));
        let of = |name: &str| delays.get(name).copied();
        assert_eq!([of("auto"), of("alsa/hdmi:0"), of("pulse/a"), of("pulse/b"), of("pulse/c")], [Some(20.0), Some(-120.0), None, None, Some(300.0)]);
        assert!(device_delays(&getter(&[("audio", "device_delays", json!("none"))])).is_empty());
    }

    #[test]
    fn volume_max_defaults_to_400_and_stays_in_mpvs_range() {
        assert_eq!(volume_max(&getter(&[])), 400.0);
        assert_eq!(get(&audio_config(&getter(&[]), None).options, "volume-max"), Some("400"));
        assert_eq!(volume_max(&getter(&[("audio", "volume_max", json!(150))])), 150.0);
        assert_eq!(volume_max(&getter(&[("audio", "volume_max", json!("1000"))])), 1000.0);
        assert_eq!(volume_max(&getter(&[("audio", "volume_max", json!(50))])), 100.0);
        assert_eq!(volume_max(&getter(&[("audio", "volume_max", json!(5000))])), 1000.0);
        assert_eq!(volume_max(&getter(&[("audio", "volume_max", json!("loud"))])), 400.0);
        let c = audio_config(&getter(&[("audio", "volume_max", json!(200))]), None);
        assert_eq!(get(&c.options, "volume-max"), Some("200"));
    }

    #[test]
    fn hdmi_passthrough_drops_dts_when_dts_hd() {
        let g = getter(&[
            ("audio", "devicetype", json!("hdmi")),
            ("audio", "passthrough.ac3", json!(true)),
            ("audio", "passthrough.dts", json!(true)),
            ("audio", "passthrough.dts-hd", json!(true)),
            ("audio", "passthrough.truehd", json!(true)),
        ]);
        let c = audio_config(&g, None);
        assert_eq!(c.spdif, vec!["ac3", "dts-hd", "truehd"]);
        assert_eq!(get(&c.options, "audio-spdif"), Some("ac3,dts-hd,truehd"));
    }

    #[test]
    fn spdif_forces_stereo_and_ignores_hdmi_codecs() {
        let g = getter(&[
            ("audio", "devicetype", json!("spdif")),
            ("audio", "channels", json!("7.1,5.1,2.0")),
            ("audio", "passthrough.ac3", json!(true)),
            ("audio", "passthrough.truehd", json!(true)),
        ]);
        let c = audio_config(&g, None);
        assert_eq!(get(&c.options, "audio-channels"), Some("2.0"));
        assert_eq!(c.spdif, vec!["ac3"]);
        assert!(ac3_filter_needed(&c, "eac3", 6));
        assert!(!ac3_filter_needed(&c, "ac3", 6));
        assert!(!ac3_filter_needed(&c, "aac", 2));
        assert!(passed_through("ac3,dts", "ac3") && passed_through("ac3,dts-hd", "dts"));
        assert!(!passed_through("ac3,dts", "eac3") && !passed_through("", "ac3"));
    }

    #[test]
    fn the_output_is_taken_alone_when_somebody_wants_that() {
        let of = |all: &[(&str, &str, Value)]| get(&audio_config(&getter(all), None).options, "audio-exclusive").map(str::to_owned);
        assert_eq!(of(&[]).as_deref(), Some("no"));
        assert_eq!(of(&[("audio", "exclusive", json!(true))]).as_deref(), Some("yes"));
    }

    #[test]
    fn missing_audio_device_falls_back_to_auto() {
        let g = getter(&[("audio", "device", json!("wasapi/{gone}"))]);
        let c = audio_config(&g, Some(&["auto".to_string(), "wasapi/{x}".to_string()]));
        assert_eq!(get(&c.options, "audio-device"), Some("auto"));
        assert!(c.log_line(false).starts_with("Audio Config - device: auto, channel layout: 2.0, passthrough codecs: none"));
    }

    #[test]
    fn hwdec_mapping_and_cache() {
        let g = getter(&[("video", "hardwareDecoding", json!("disabled")), ("video", "cache", json!("150"))]);
        let o = video_options(&g, Some(59.94));
        assert_eq!(get(&o, "hwdec"), Some("no"));
        assert_eq!(get(&o, "demuxer-max-bytes"), Some("157286400"));
        // As much behind as ahead: a skip back asks nobody.
        assert_eq!(get(&o, "demuxer-max-back-bytes"), Some("157286400"));
        assert_eq!(get(&o, "demuxer-donate-buffer"), Some("yes"));
        let back = |kept: &str| {
            let o = video_options(&getter(&[("video", "cache", json!(150)), ("video", "cache_back", json!(kept))]), None);
            ["demuxer-max-bytes", "demuxer-max-back-bytes", "demuxer-donate-buffer"].map(|k| get(&o, k).unwrap().to_owned())
        };
        assert_eq!(back("same"), ["157286400", "157286400", "yes"]);
        assert_eq!(back("half"), ["157286400", "78643200", "no"]);
        assert_eq!(back("10"), ["157286400", "15728640", "no"]);
        assert_eq!(back("0"), ["157286400", "0", "no"]);
        assert_eq!(get(&o, "display-fps-override"), Some("59.94"));
        let o = video_options(&getter(&[]), None);
        assert_eq!(get(&o, "hwdec"), Some("auto-copy"));
        assert_eq!(get(&o, "video-sync"), Some("audio"));
        assert_eq!(["", "copy", "enabled", "osx_compat"].map(|s| hwdec(s, false)), [("auto-copy", "no"), ("auto-copy", "no"), ("auto", "no"), ("auto", "uyvy422")]);
        assert_eq!(["", "copy", "enabled", "disabled"].map(|s| hwdec(s, true).0), ["auto-safe", "auto-safe", "auto-safe", "no"]);
    }

    #[test]
    fn aspect_force_16_9_only_for_4_3() {
        let o = aspect_options("force_16_9_if_4_3", Some(1.333)).unwrap();
        assert_eq!(get(&o, "video-aspect-override"), Some("16:9"));
        let o = aspect_options("force_16_9_if_4_3", Some(1.777)).unwrap();
        assert_eq!(get(&o, "video-aspect-override"), Some("no"));
        assert!(aspect_options("custom", None).is_none());
        assert_eq!(get(&aspect_options("zoom", None).unwrap(), "panscan"), Some("1.0"));
    }

    #[test]
    fn subtitles_only_non_default() {
        let o = subtitle_options(&getter(&[]));
        assert_eq!(o, vec![("sub-ass-style-overrides".to_string(), "ScaledBorderAndShadow=yes".to_string())]);
        let g = getter(&[
            ("subtitles", "placement", json!("left,top")),
            ("subtitles", "size", json!("42")),
            ("subtitles", "background_color", json!("#000000")),
            ("subtitles", "background_transparency", json!("80")),
        ]);
        let o = subtitle_options(&g);
        assert_eq!(get(&o, "sub-align-x"), Some("left"));
        assert_eq!(get(&o, "sub-pos"), Some("10"));
        assert_eq!(get(&o, "sub-scale"), Some("1.3125"));
        assert_eq!(get(&o, "sub-back-color"), Some("#80000000"));
    }

    #[test]
    fn a_background_has_a_box() {
        let with = |color: &str, clear: &str| {
            let o = subtitle_options(&getter(&[("subtitles", "background_color", json!(color)), ("subtitles", "background_transparency", json!(clear))]));
            ["sub-back-color", "sub-border-style", "sub-shadow-offset"].map(|k| get(&o, k).unwrap_or_default().to_owned())
        };
        assert_eq!(with("#FFFFFF", "40"), ["#40FFFFFF", "background-box", "4"]);
        // One of them is enough.
        assert_eq!(with("#FFFFFF", ""), ["#C0FFFFFF", "background-box", "4"]);
        assert_eq!(with("", "FF"), ["#FF000000", "background-box", "4"]);
        assert_eq!(with("", ""), ["", "", ""]);
        // None of it is to be seen.
        assert_eq!(with("#FFFFFF", "00"), ["#00FFFFFF", "", ""]);
    }

    /// Or the box would be black and without a margin, whatever was chosen.
    #[test]
    fn the_shadow_of_the_extra_options_gives_way_to_a_box() {
        let s = crate::settings::desktop::DesktopSettings::in_memory();
        let extra = || parse_other_conf(s.get("other", "other_conf").as_str().unwrap());
        let (plain, boxed) = (("sub-border-style", "outline-and-shadow"), ("sub-border-style", "background-box"));
        for below in [vec![], vec![plain], vec![boxed, plain]] {
            assert_eq!(extra_over(below, extra()), extra());
        }
        let o = extra_over([plain, boxed, ("sub-color", "#FFFFFF")], extra());
        assert_eq!((o.len(), get(&o, "sub-shadow-color"), get(&o, "sub-shadow-offset")), (10, None, None));
        // Somebody's own box.
        let own = parse_other_conf("sub-border-style=background-box\nsub-shadow-offset=9");
        assert_eq!(extra_over([boxed], own.clone()), own);
    }

    #[test]
    fn size_and_height_go_over_what_is_chosen() {
        let with = |pairs: &[(&str, Value)]| {
            let pairs: Vec<_> = pairs.iter().map(|(k, v)| ("subtitles", *k, v.clone())).collect();
            let o = subtitle_options(&getter(&pairs));
            ["sub-scale", "sub-pos"].map(|k| get(&o, k).unwrap_or_default().to_owned())
        };
        assert_eq!(with(&[("player_scale", json!(100)), ("player_height", json!(0))]), ["", ""]);
        assert_eq!(with(&[("player_scale", json!(150)), ("player_height", json!(12))]), ["1.5", "88"]);
        assert_eq!(with(&[("player_scale", json!(50.0)), ("size", json!(42)), ("player_height", json!(6)), ("placement", json!("left,bottom"))]), ["0.65625", "94"]);
        // At the top they stay there.
        assert_eq!(with(&[("player_height", json!(6)), ("placement", json!("center,top"))]), ["", "10"]);
        // A file that somebody wrote in.
        assert_eq!(with(&[("player_scale", json!(900)), ("player_height", json!(-3))]), ["2", ""]);
        assert_eq!(with(&[("player_scale", json!("large"))]), ["", ""]);
        let s = crate::settings::desktop::DesktopSettings::in_memory();
        let desc = |key: &str| s.section_desc("subtitles").unwrap().values.into_iter().find(|d| d.key == key).unwrap();
        assert_eq!((desc("player_scale").possible_range, desc("player_scale").default), (Some(SUBTITLE_SCALE), json!(100)));
        assert_eq!((desc("player_height").possible_range, desc("player_height").default), (Some(SUBTITLE_HEIGHT), json!(0)));
    }

    #[test]
    fn other_conf_parsing() {
        let o = parse_other_conf("sub-border-size=5\r\n\n\"vo\"=\"gpu\"\n=x\nk=\n");
        assert_eq!(o, vec![("sub-border-size".into(), "5".into()), ("vo".into(), "gpu".into())]);
        let o = parse_other_conf(
            "# style\n  sub-font='Noto Sans SemiBold'\nsub-color='#FFFFFF'\nsub-border-color=#130702 # dark\n--sub-bold\nsub-blur=0.15\n",
        );
        assert_eq!(
            o,
            vec![
                ("sub-font".into(), "Noto Sans SemiBold".into()),
                ("sub-color".into(), "#FFFFFF".into()),
                ("sub-border-color".into(), "#130702".into()),
                ("sub-bold".into(), "yes".into()),
                ("sub-blur".into(), "0.15".into()),
            ]
        );
    }

    #[test]
    fn default_other_conf_is_the_bundled_style() {
        let s = crate::settings::desktop::DesktopSettings::in_memory();
        let o = parse_other_conf(s.get("other", "other_conf").as_str().unwrap());
        assert_eq!(get(&o, "sub-font"), Some(super::super::fonts::DEFAULT_SUB_FONT));
        assert_eq!(get(&o, "sub-font-size"), Some("38"));
        assert_eq!(get(&o, "sub-margin-x"), Some("160"));
        assert_eq!(o.len(), 12);
    }

    #[test]
    fn tls_and_host_options() {
        let o = tls_options(true, true, true, None).unwrap();
        assert_eq!(get(&o, "tls-verify"), Some("no"));
        assert_eq!(get(&o, "tls-ca-file"), Some(""));
        let o = tls_options(false, true, true, Some("/etc/ssl/cert.pem")).unwrap();
        assert_eq!(get(&o, "tls-ca-file"), Some("/etc/ssl/cert.pem"));
        assert_eq!(get(&o, "tls-verify"), Some("yes"));
        assert_eq!(tls_options(false, true, true, None).unwrap_err(), "Failed to locate CA bundle.");
        let o = tls_options(false, true, false, None).unwrap();
        assert_eq!(o, vec![("tls-verify".to_string(), "yes".to_string())]);
        let o = tls_options(false, false, true, None).unwrap();
        assert_eq!((get(&o, "tls-ca-file"), get(&o, "tls-verify")), (Some(""), Some("yes")));
        let h = host_options(vec![], "UA/1", " gpu ", Some("C:/c"), Some("C:/c/fonts"));
        assert_eq!(get(&h, "sub-fonts-dir"), Some("C:/c/fonts"));
        assert_eq!(get(&h, "gpu-shader-cache-dir"), Some("C:/c/mpv-shaders"));
        assert_eq!(get(&h, "watch-later-dir"), Some("C:/c/mpv-watch-later"));
        assert_eq!(get(&h, "resume-playback"), Some("no"));
        assert_eq!(get(&h, "msg-level"), Some("all=v"));
        assert_eq!(get(&h, "user-agent"), Some("UA/1"));
        assert_eq!(get(&h, "vo"), Some("gpu"));
        assert!(get(&host_options(vec![], "UA", "", None, None), "vo").is_none());
        assert_eq!(mpv_log_level("v"), log::Level::Debug);
        assert_eq!(mpv_log_level("status"), log::Level::Info);
        assert_eq!(mpv_log_level("warn"), log::Level::Warn);
        assert_eq!(mpv_log_level("fatal"), log::Level::Error);
    }

    #[test]
    fn list_modifiers() {
        assert_eq!(list_change("vf-append"), Some(("vf", "append")));
        assert_eq!(list_change("script-opts-add"), Some(("script-opts", "add")));
        assert_eq!(list_change("alang-pre"), Some(("alang", "pre")));
        assert_eq!(list_change("volume"), None);
        assert_eq!(list_change("-append"), None);
    }

    #[test]
    fn audio_delay_by_refresh_rate() {
        let g = getter(&[("video", "audio_delay.24hz", json!(-100)), ("video", "audio_delay.normal", json!(50))]);
        assert_eq!(audio_delay_ms(&g, Some(23.976), 10.0), -90.0);
        assert_eq!(audio_delay_ms(&g, Some(60.0), 0.0), 50.0);
    }

    #[test]
    fn the_audio_delay_of_mpv_conf_is_in_seconds() {
        let own = |list: &[(&str, &str)]| conf_audio_delay_ms(&list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>());
        assert_eq!(own(&[("volume", "50"), ("audio-delay", "0.15")]), Some(150.0));
        assert_eq!(own(&[("audio-delay", "0.15"), ("audio-delay", "-2")]), Some(-2000.0), "the last one counts");
        assert_eq!([own(&[]), own(&[("audio-delay", "soon")]), own(&[("audio-delay", "inf")]), own(&[("audio-delay", "yes")])], [None; 4]);
    }
}
