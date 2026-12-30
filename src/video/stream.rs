//! Media source selection, stream URLs, quality options and bitrate math (PLAY-033…PLAY-051).

use jellyfin_api::Client;
use jellyfin_api::models::{
    BaseItemDto, MediaProtocol, MediaSourceInfo, MediaStream, MediaStreamType, PlayMethod, SubtitleDeliveryMethod, VideoType,
};

/// Network facts from `GET /System/Endpoint` (PLAY-042).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Endpoint {
    pub is_in_network: bool,
    pub is_local: bool,
}

fn host_reachable(source: &MediaSourceInfo, ep: Endpoint) -> bool {
    if source.is_remote.unwrap_or(false) {
        return true;
    }
    if !ep.is_in_network {
        return false;
    }
    let path = source.path.as_deref().unwrap_or_default().to_ascii_lowercase();
    !(!ep.is_local && (path.contains("localhost") || path.contains("127.0.0.1")))
}

/// Direct play of the source *path* (no server involvement): only for HTTP sources the client
/// can reach without extra headers (PLAY-041). Local file paths on the server are not openable here.
pub fn supports_direct_play_path(source: &MediaSourceInfo, ep: Endpoint) -> bool {
    let disc = matches!(source.video_type, Some(VideoType::BluRay) | Some(VideoType::Dvd));
    let http = source.protocol == Some(MediaProtocol::Http)
        && source.required_http_headers.as_ref().is_none_or(|h| h.is_empty());
    let only_way = !source.supports_direct_stream.unwrap_or(false) && !source.supports_transcoding.unwrap_or(false);
    (source.supports_direct_play.unwrap_or(false) || disc) && http && (only_way || host_reachable(source, ep))
}

/// Pick the source to play (PLAY-041).
pub fn optimal_source<'a>(item: &BaseItemDto, sources: &'a [MediaSourceInfo], ep: Endpoint) -> Option<&'a MediaSourceInfo> {
    let playable = |s: &MediaSourceInfo| {
        supports_direct_play_path(s, ep)
            || s.supports_direct_play.unwrap_or(false)
            || s.supports_direct_stream.unwrap_or(false)
            || s.supports_transcoding.unwrap_or(false)
    };
    if let Some(own) = sources.iter().find(|s| s.id.is_some() && s.id == item.id && playable(s)) {
        return Some(own);
    }
    sources
        .iter()
        .find(|s| supports_direct_play_path(s, ep) || s.supports_direct_play.unwrap_or(false))
        .or_else(|| sources.iter().find(|s| s.supports_direct_stream.unwrap_or(false)))
        .or_else(|| sources.iter().find(|s| s.supports_transcoding.unwrap_or(false)))
        .or_else(|| sources.first())
}

/// What to hand to mpv (PLAY-045).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamInfo {
    pub url: String,
    pub play_method: PlayMethod,
    pub play_session_id: Option<String>,
    pub media_source_id: Option<String>,
    pub live_stream_id: Option<String>,
    /// Non-zero for non-HLS transcodes without copyTimestamps.
    pub transcoding_offset_ticks: i64,
    pub is_hls: bool,
}

fn absolute(client: &Client, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("{}{}", client.base_url().map(|u| u.as_str().trim_end_matches('/').to_string()).unwrap_or_default(), url)
    }
}

pub(crate) fn query_param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        k.eq_ignore_ascii_case(name).then(|| v.to_string())
    })
}

/// Build the stream for a negotiated source (PLAY-045).
pub fn create_stream_info(
    client: &Client,
    item_id: &str,
    is_audio: bool,
    source: &MediaSourceInfo,
    play_session_id: Option<&str>,
    start_ticks: i64,
    ep: Endpoint,
) -> Option<StreamInfo> {
    let mut info = StreamInfo {
        url: String::new(),
        play_method: PlayMethod::DirectPlay,
        play_session_id: play_session_id.map(str::to_owned),
        media_source_id: source.id.clone(),
        live_stream_id: source.live_stream_id.clone(),
        transcoding_offset_ticks: 0,
        is_hls: false,
    };
    if supports_direct_play_path(source, ep) {
        info.url = source.path.clone()?;
    } else if source.supports_direct_play.unwrap_or(false) || source.supports_direct_stream.unwrap_or(false) {
        let container = source.container.clone().unwrap_or_else(|| if is_audio { "mp3".into() } else { "mkv".into() });
        let device_id = client.device().device_id;
        let mut q: Vec<(&str, String)> = vec![("Static", "true".into())];
        if let Some(id) = &source.id {
            q.push(("mediaSourceId", id.clone()));
        }
        q.push(("deviceId", device_id));
        if let Some(t) = &source.e_tag {
            q.push(("Tag", t.clone()));
        }
        if let Some(l) = &source.live_stream_id {
            q.push(("LiveStreamId", l.clone()));
        }
        let kind = if is_audio { "Audio" } else { "Videos" };
        info.url = client.url_with_token(&format!("/{kind}/{}/stream.{container}", jellyfin_api::encode_path(item_id)), &q);
        info.play_method =
            if source.supports_direct_play.unwrap_or(false) { PlayMethod::DirectPlay } else { PlayMethod::DirectStream };
    } else if source.supports_transcoding.unwrap_or(false) {
        let t = source.transcoding_url.as_deref()?;
        info.url = absolute(client, t);
        info.play_method = PlayMethod::Transcode;
        info.is_hls = info.url.to_ascii_lowercase().contains(".m3u8");
        let copy_ts = query_param(&info.url, "copyTimestamps").is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if !info.is_hls && !copy_ts {
            info.transcoding_offset_ticks = start_ticks;
        }
    } else {
        return None;
    }
    if info.play_session_id.is_none() {
        info.play_session_id = query_param(&info.url, "playSessionId");
    }
    Some(info)
}

/// External subtitle tracks (PLAY-046): (stream index, absolute url, language, is_default, codec).
pub fn external_subtitles(client: &Client, source: &MediaSourceInfo) -> Vec<(i32, String, String, bool, String)> {
    let default = source.default_subtitle_stream_index;
    source
        .media_streams
        .iter()
        .flatten()
        .filter(|s| s.r#type == Some(MediaStreamType::Subtitle) && s.delivery_method == Some(SubtitleDeliveryMethod::External))
        .filter_map(|s| {
            let url = s.delivery_url.as_deref()?;
            let url = if s.is_external_url.unwrap_or(false) { url.to_string() } else { absolute(client, url) };
            Some((
                s.index?,
                url,
                s.language.clone().unwrap_or_else(|| "und".into()),
                s.index == default,
                s.codec.clone().unwrap_or_default(),
            ))
        })
        .collect()
}

/// Rewrite relative subtitle DeliveryUrls to absolute ones (`useFullSubtitleUrls`).
pub fn absolutize_streams(client: &Client, streams: &mut [MediaStream]) {
    for s in streams {
        if let Some(u) = s.delivery_url.as_mut() {
            if !s.is_external_url.unwrap_or(false) {
                *u = absolute(client, u);
            }
        }
    }
}

/// The desktop `video.aspect` mode for a `SetAspectRatio` value: the desktop's own option ids
/// pass through; web names map auto→normal, cover→zoom, fill→stretch (PLAY-101, PLAY-W08).
pub fn desktop_aspect_mode(v: &str) -> &str {
    match v {
        "" | "auto" => "normal",
        "cover" => "zoom",
        "fill" => "stretch",
        other => other,
    }
}

/// A quality menu entry (PLAY-035/036).
#[derive(Debug, Clone, PartialEq)]
pub struct QualityOption {
    pub name: String,
    pub bitrate: i64,
    pub selected: bool,
    /// For "Auto": the name of the option matching the current max.
    pub auto_text: Option<String>,
}

const VIDEO_STEPS: &[(i64, &str)] = &[
    (120_000_000, "120 Mbps"),
    (80_000_000, "80 Mbps"),
    (60_000_000, "60 Mbps"),
    (40_000_000, "40 Mbps"),
    (20_000_000, "20 Mbps"),
    (15_000_000, "15 Mbps"),
    (10_000_000, "10 Mbps"),
    (8_000_000, "8 Mbps"),
    (6_000_000, "6 Mbps"),
    (4_000_000, "4 Mbps"),
    (3_000_000, "3 Mbps"),
    (1_500_000, "1.5 Mbps"),
    (720_000, "720 kbps"),
    (420_000, "420 kbps"),
];

const AUDIO_STEPS: &[(i64, &str)] = &[
    (2_000_000, "2 Mbps"),
    (1_500_000, "1.5 Mbps"),
    (1_000_000, "1 Mbps"),
    (320_000, "320 kbps"),
    (256_000, "256 kbps"),
    (192_000, "192 kbps"),
    (128_000, "128 kbps"),
    (96_000, "96 kbps"),
    (64_000, "64 kbps"),
];

fn build_options(steps: &[(i64, &str)], current_max: i64, enable_auto: bool, auto_selected: bool, auto_label: &str) -> Vec<QualityOption> {
    let mut out: Vec<QualityOption> =
        steps.iter().map(|(b, n)| QualityOption { name: n.to_string(), bitrate: *b, selected: false, auto_text: None }).collect();
    let selected = out.iter().position(|o| o.bitrate <= current_max);
    if enable_auto {
        let auto_text = selected.map(|i| out[i].name.clone());
        if !auto_selected {
            if let Some(i) = selected {
                out[i].selected = true;
            }
        }
        out.insert(0, QualityOption { name: auto_label.into(), bitrate: 0, selected: auto_selected, auto_text });
    } else if let Some(i) = selected {
        out[i].selected = true;
    }
    out
}

/// Video quality menu (PLAY-035). `video_bitrate`/`video_codec` describe the source video stream.
pub fn video_quality_options(
    current_max: i64,
    enable_auto: bool,
    auto_selected: bool,
    video_bitrate: Option<i64>,
    video_codec: Option<&str>,
    auto_label: &str,
) -> Vec<QualityOption> {
    let mut steps: Vec<(i64, &str)> = VIDEO_STEPS.to_vec();
    if let Some(mut reference) = video_bitrate.filter(|b| *b > 0 && *b < 120_000_000) {
        if matches!(video_codec, Some("hevc" | "av1" | "vp9")) && reference <= 20_000_000 {
            reference = (reference as f64 * 1.5) as i64;
        }
        // Keep one entry above the reference, then all entries ≤ reference.
        let first_le = steps.iter().position(|(b, _)| *b <= reference).unwrap_or(steps.len());
        let start = first_le.saturating_sub(1);
        steps = steps[start..].to_vec();
    }
    build_options(&steps, current_max, enable_auto, auto_selected, auto_label)
}

pub fn audio_quality_options(current_max: i64, enable_auto: bool, auto_selected: bool, auto_label: &str) -> Vec<QualityOption> {
    build_options(AUDIO_STEPS, current_max, enable_auto, auto_selected, auto_label)
}

/// Bitrate test stages (bytes, minimum rate to continue in bps) (PLAY-033).
pub const BITRATE_STAGES: &[(i64, f64)] = &[(500_000, 500_000.0), (1_000_000, 20_000_000.0), (3_000_000, 50_000_000.0)];

/// Final bitrate from a measured rate (PLAY-033): ×0.7, capped at i32::MAX, ≥140 Mbps on LAN.
pub fn bitrate_from_measurement(measured_bps: f64, in_network: bool) -> i64 {
    let mut r = (measured_bps * 0.7).min(i32::MAX as f64) as i64;
    if in_network {
        r = r.max(140_000_000);
    }
    r
}

#[cfg(test)]
mod tests {
    #[test]
    fn aspect_mode_mapping() {
        assert_eq!(super::desktop_aspect_mode("auto"), "normal");
        assert_eq!(super::desktop_aspect_mode("cover"), "zoom");
        assert_eq!(super::desktop_aspect_mode("fill"), "stretch");
        assert_eq!(super::desktop_aspect_mode("force_16_9"), "force_16_9");
    }

    use super::*;
    use jellyfin_api::DeviceInfo;

    fn client() -> Client {
        let c = Client::new(DeviceInfo { client: "esseFiN".into(), device: "pc".into(), device_id: "dev1".into(), version: "2.1.0".into() }).unwrap();
        c.set_base_url(jellyfin_api::normalize_address("http://srv:8096").unwrap());
        c.set_token(Some("tok".into()));
        c
    }

    fn src(id: &str) -> MediaSourceInfo {
        MediaSourceInfo { id: Some(id.into()), protocol: Some(MediaProtocol::File), container: Some("mkv".into()), ..Default::default() }
    }

    #[test]
    fn prefers_own_source_then_direct_play() {
        let item = BaseItemDto { id: Some("a".into()), ..Default::default() };
        let mut other = src("b");
        other.supports_direct_play = Some(true);
        let mut own = src("a");
        own.supports_transcoding = Some(true);
        let sources = vec![other.clone(), own];
        assert_eq!(optimal_source(&item, &sources, Endpoint::default()).unwrap().id.as_deref(), Some("a"));
        let item2 = BaseItemDto { id: Some("z".into()), ..Default::default() };
        assert_eq!(optimal_source(&item2, &sources, Endpoint::default()).unwrap().id.as_deref(), Some("b"));
    }

    #[test]
    fn direct_play_uses_static_stream_url() {
        let mut s = src("a");
        s.supports_direct_play = Some(true);
        s.e_tag = Some("etag".into());
        let info = create_stream_info(&client(), "a", false, &s, Some("ps1"), 0, Endpoint::default()).unwrap();
        assert_eq!(info.play_method, PlayMethod::DirectPlay);
        assert_eq!(info.url, "http://srv:8096/Videos/a/stream.mkv?Static=true&mediaSourceId=a&deviceId=dev1&Tag=etag&ApiKey=tok");
    }

    #[test]
    fn transcode_uses_absolute_transcoding_url() {
        let mut s = src("a");
        s.supports_transcoding = Some(true);
        s.transcoding_url = Some("/videos/a/master.m3u8?playSessionId=xyz&copyTimestamps=false".into());
        let info = create_stream_info(&client(), "a", false, &s, None, 5_000, Endpoint::default()).unwrap();
        assert_eq!(info.play_method, PlayMethod::Transcode);
        assert!(info.is_hls);
        assert_eq!(info.transcoding_offset_ticks, 0);
        assert_eq!(info.play_session_id.as_deref(), Some("xyz"));
        assert!(info.url.starts_with("http://srv:8096/videos/a/master.m3u8"));
    }

    #[test]
    fn http_source_direct_play_path_when_reachable() {
        let mut s = src("a");
        s.protocol = Some(MediaProtocol::Http);
        s.path = Some("http://cdn/x.mp4".into());
        s.supports_direct_play = Some(true);
        s.is_remote = Some(true);
        let info = create_stream_info(&client(), "a", false, &s, None, 0, Endpoint::default()).unwrap();
        assert_eq!(info.url, "http://cdn/x.mp4");
    }

    #[test]
    fn quality_options() {
        let o = video_quality_options(10_000_000, true, false, Some(8_000_000), Some("hevc"), "Auto");
        // Reference 12 Mbps → one above (15) then ≤ 12.
        assert_eq!(o[0].name, "Auto");
        assert_eq!(o[1].name, "15 Mbps");
        assert_eq!(o[2].name, "10 Mbps");
        assert!(o[2].selected);
        assert_eq!(o[0].auto_text.as_deref(), Some("10 Mbps"));
        let a = audio_quality_options(320_000, true, true, "Auto");
        assert!(a[0].selected);
        assert_eq!(a[0].auto_text.as_deref(), Some("320 kbps"));
    }

    #[test]
    fn bitrate_math() {
        assert_eq!(bitrate_from_measurement(10_000_000.0, false), 7_000_000);
        assert_eq!(bitrate_from_measurement(10_000_000.0, true), 140_000_000);
        assert_eq!(bitrate_from_measurement(1e12, false), i32::MAX as i64);
    }
}
