//! The rows of Jellyfin's own "Playback data", as its web client makes them.

use jellyfin_api::models::{MediaSourceInfo, MediaStream, MediaStreamType, PlayMethod, SessionInfoDto};

/// One overlay section.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Category {
    /// Heading ("" = none, e.g. the player's own media category).
    pub name: String,
    pub rows: Vec<(String, String)>,
}

/// `getDisplayPlayMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayPlayMethod {
    Remux,
    DirectStream,
    Transcode,
    DirectPlay,
}

pub fn display_play_method(session: &SessionInfoDto) -> Option<DisplayPlayMethod> {
    session.now_playing_item.as_ref()?;
    if let Some(t) = &session.transcoding_info {
        let video_direct = t.is_video_direct.unwrap_or(false);
        if (video_direct || t.video_codec.as_deref().is_none_or(str::is_empty)) && t.is_audio_direct.unwrap_or(false) {
            return Some(DisplayPlayMethod::Remux);
        } else if video_direct {
            return Some(DisplayPlayMethod::DirectStream);
        }
    }
    match session.play_state.as_ref().and_then(|p| p.play_method.as_ref()) {
        Some(PlayMethod::Transcode) => Some(DisplayPlayMethod::Transcode),
        Some(PlayMethod::DirectStream | PlayMethod::DirectPlay) => Some(DisplayPlayMethod::DirectPlay),
        _ => None,
    }
}

/// "x.x Mbps" above 1 Mbps, else "N Kbps".
pub fn display_bitrate(bps: f64) -> String {
    if bps > 1_000_000.0 { format!("{:.1} Mbps", bps / 1_000_000.0) } else { format!("{} Kbps", (bps / 1000.0).floor() as i64) }
}

/// Everything the overlay needs.
pub struct StatsInput<'a> {
    pub player_name: &'a str,
    /// Stream URL (for the Protocol row).
    pub url: &'a str,
    pub is_video: bool,
    pub session: &'a SessionInfoDto,
    pub source: &'a MediaSourceInfo,
    pub audio_index: Option<i32>,
}

fn join(v: Vec<String>, sep: &str) -> Option<String> {
    let v: Vec<String> = v.into_iter().filter(|s| !s.is_empty()).collect();
    (!v.is_empty()).then(|| v.join(sep))
}

/// All categories, in the web client's order.
pub fn build(i: &StatsInput, tr: &dyn Fn(&str) -> String) -> Vec<Category> {
    let method = display_play_method(i.session);
    let method_text = match method {
        Some(DisplayPlayMethod::DirectPlay) => tr("DirectPlaying"),
        Some(DisplayPlayMethod::Remux) => tr("Remuxing"),
        Some(DisplayPlayMethod::DirectStream) => tr("DirectStreaming"),
        Some(DisplayPlayMethod::Transcode) => tr("Transcoding"),
        None => String::new(),
    };
    let mut out = vec![Category {
        name: tr("LabelPlaybackInfo"),
        // (The server has not said yet how it plays.)
        rows: vec![(tr("LabelPlayer"), if method_text.is_empty() { i.player_name.to_owned() } else { format!("{}  ({})", i.player_name, method_text) })],
    }];
    // What the web client's own players add.
    let mut media = Category::default();
    if let Some((scheme, _)) = i.url.split_once("://") {
        media.rows.push((tr("LabelProtocol"), scheme.to_ascii_lowercase()));
    } else if !i.url.is_empty() {
        media.rows.push((tr("LabelProtocol"), "file".into()));
    }
    media.rows.push((tr("LabelStreamType"), if i.is_video { "Video".into() } else { "Audio".into() }));
    out.push(media);
    if let Some(t) = &i.session.transcoding_info {
        let name = match method {
            Some(DisplayPlayMethod::Remux) => tr("LabelRemuxingInfo"),
            Some(DisplayPlayMethod::DirectStream) => tr("LabelDirectStreamingInfo"),
            _ => tr("LabelTranscodingInfo"),
        };
        let mut rows = Vec::new();
        let mut target = Vec::new();
        if let Some(v) = t.video_codec.as_deref().filter(|s| !s.is_empty()) {
            target.push(if t.is_video_direct.unwrap_or(false) { format!("{} (direct)", v.to_uppercase()) } else { v.to_uppercase() });
        }
        if let Some(a) = t.audio_codec.as_deref().filter(|s| !s.is_empty()) {
            target.push(if t.is_audio_direct.unwrap_or(false) { format!("{} (direct)", a.to_uppercase()) } else { a.to_uppercase() });
        }
        let mut progress = Vec::new();
        if method == Some(DisplayPlayMethod::Transcode) {
            if let Some(ch) = t.audio_channels.filter(|c| *c > 0) {
                target.push(format!("{ch} Ch"));
            }
            if let Some(b) = t.bitrate.filter(|b| *b > 0) {
                target.push(display_bitrate(b as f64));
            }
            if let Some(p) = t.completion_percentage.filter(|p| *p != 0.0) {
                progress.push(format!("{p:.1}%"));
            }
            if let Some(fps) = t.framerate.filter(|f| *f != 0.0) {
                let reference = video_stream(i.source).and_then(|v| v.reference_frame_rate).filter(|r| *r > 0.0);
                progress.push(match reference {
                    Some(r) => format!("{fps} fps ({:.2}x)", fps / r),
                    None => format!("{fps} fps"),
                });
            }
        }
        if let Some(v) = join(target, ",  ") {
            rows.push((tr("LabelTargetCodecs"), v));
        }
        if let Some(v) = join(progress, " / ") {
            rows.push((tr("LabelProgressAndSpeed"), v));
        }
        if let Some(r) = t.transcode_reasons.as_ref().filter(|r| !r.is_empty()) {
            rows.push((tr("LabelReasons"), r.iter().map(|x| tr(x.as_str())).collect::<Vec<_>>().join("\n")));
        }
        out.push(Category { name, rows });
    }
    out.push(Category { name: tr("LabelOriginalMediaInfo"), rows: media_source_rows(i.source, i.audio_index, tr) });
    out
}

fn video_stream(s: &MediaSourceInfo) -> Option<&MediaStream> {
    s.media_streams.as_ref()?.iter().find(|m| m.r#type == Some(MediaStreamType::Video))
}

/// The rows of "Original media info".
pub fn media_source_rows(source: &MediaSourceInfo, audio_index: Option<i32>, tr: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut container = Vec::new();
    if let Some(c) = source.container.clone() {
        container.push(c);
    }
    if let Some(size) = source.size.filter(|s| *s > 0) {
        container.push(crate::text::format::readable_size(size as f64, 1));
    }
    if let Some(b) = source.bitrate.filter(|b| *b > 0) {
        container.push(display_bitrate(b as f64));
    }
    if let Some(v) = join(container, ",  ") {
        rows.push((tr("LabelProfileContainer"), v));
    }
    let empty = MediaStream::default();
    let video = video_stream(source).unwrap_or(&empty);
    let audio = source
        .media_streams
        .as_ref()
        .and_then(|v| v.iter().find(|s| s.r#type == Some(MediaStreamType::Audio) && s.index == audio_index))
        .unwrap_or(&empty);
    let mut push = |key: &str, parts: Vec<String>, sep: &str| {
        if let Some(v) = join(parts, sep) {
            rows.push((tr(key), v));
        }
    };
    push(
        "LabelVideoCodec",
        vec![video.codec.clone().unwrap_or_default().to_uppercase(), video.video_do_vi_title.clone().unwrap_or_default()],
        "  ",
    );
    let fps = video.average_frame_rate.or(video.real_frame_rate).filter(|f| *f != 0.0);
    push(
        "LabelVideoAttributes",
        vec![
            video.profile.clone().unwrap_or_default(),
            video.level.filter(|l| *l >= 0.0).map(|l| format!("Lv {l}")).unwrap_or_default(),
            video.bit_rate.filter(|b| *b > 0).map(|b| display_bitrate(b as f64)).unwrap_or_default(),
            fps.map(|f| format!("{f:.2} fps")).unwrap_or_default(),
        ],
        ",  ",
    );
    push(
        "LabelVideoBitDepth",
        vec![
            video.bit_depth.filter(|b| *b > 0).map(|b| format!("{b} Bit")).unwrap_or_default(),
            video.pixel_format.clone().unwrap_or_default(),
            video.video_range_type.as_ref().map(|r| r.as_str().to_string()).unwrap_or_default(),
        ],
        ",  ",
    );
    push(
        "LabelVideoColors",
        vec![
            video.color_space.clone().map(|c| format!("{c}(m)")).unwrap_or_default(),
            video.color_primaries.clone().map(|c| format!("{c}(p)")).unwrap_or_default(),
            video.color_transfer.clone().map(|c| format!("{c}(t)")).unwrap_or_default(),
        ],
        ",  ",
    );
    push("LabelAudioCodec", vec![audio.codec.clone().unwrap_or_default().to_uppercase(), audio.profile.clone().unwrap_or_default()], "  ");
    push(
        "LabelAudioAttributes",
        vec![
            audio.channels.filter(|c| *c > 0).map(|c| format!("{c} Ch")).unwrap_or_default(),
            audio.bit_rate.filter(|b| *b > 0).map(|b| display_bitrate(b as f64)).unwrap_or_default(),
            audio.sample_rate.filter(|s| *s > 0).map(|s| format!("{s} Hz")).unwrap_or_default(),
            audio.bit_depth.filter(|b| *b > 0).map(|b| format!("{b} Bit")).unwrap_or_default(),
        ],
        ",  ",
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::{BaseItemDto, PlayerStateInfo, TranscodeReason, TranscodingInfo};

    fn tr(k: &str) -> String {
        k.to_string()
    }

    fn session(t: Option<TranscodingInfo>, pm: PlayMethod) -> SessionInfoDto {
        SessionInfoDto {
            now_playing_item: Some(BaseItemDto::default()),
            transcoding_info: t,
            play_state: Some(PlayerStateInfo { play_method: Some(pm), ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn play_methods() {
        let remux = TranscodingInfo { is_video_direct: Some(true), is_audio_direct: Some(true), ..Default::default() };
        assert_eq!(display_play_method(&session(Some(remux), PlayMethod::Transcode)), Some(DisplayPlayMethod::Remux));
        let ds = TranscodingInfo { is_video_direct: Some(true), video_codec: Some("h264".into()), ..Default::default() };
        assert_eq!(display_play_method(&session(Some(ds), PlayMethod::Transcode)), Some(DisplayPlayMethod::DirectStream));
        assert_eq!(display_play_method(&session(None, PlayMethod::Transcode)), Some(DisplayPlayMethod::Transcode));
        assert_eq!(display_play_method(&session(None, PlayMethod::DirectStream)), Some(DisplayPlayMethod::DirectPlay));
        assert_eq!(display_play_method(&SessionInfoDto::default()), None);
    }

    #[test]
    fn bitrates() {
        assert_eq!(display_bitrate(8_500_000.0), "8.5 Mbps");
        assert_eq!(display_bitrate(320_000.0), "320 Kbps");
    }

    #[test]
    fn full_build() {
        let t = TranscodingInfo {
            video_codec: Some("h264".into()),
            audio_codec: Some("aac".into()),
            is_audio_direct: Some(false),
            audio_channels: Some(2),
            bitrate: Some(4_000_000),
            completion_percentage: Some(12.345),
            framerate: Some(48.0),
            transcode_reasons: Some(vec![TranscodeReason::AudioCodecNotSupported]),
            ..Default::default()
        };
        let source = MediaSourceInfo {
            container: Some("mkv".into()),
            bitrate: Some(10_000_000),
            media_streams: Some(vec![
                MediaStream {
                    r#type: Some(MediaStreamType::Video),
                    codec: Some("hevc".into()),
                    profile: Some("Main 10".into()),
                    level: Some(150.0),
                    reference_frame_rate: Some(24.0),
                    average_frame_rate: Some(23.976),
                    bit_depth: Some(10),
                    color_space: Some("bt2020nc".into()),
                    ..Default::default()
                },
                MediaStream { r#type: Some(MediaStreamType::Audio), index: Some(1), codec: Some("truehd".into()), channels: Some(8), sample_rate: Some(48000), ..Default::default() },
            ]),
            ..Default::default()
        };
        let s = session(Some(t), PlayMethod::Transcode);
        let cats = build(
            &StatsInput { player_name: "MPV Video Player", url: "https://srv/x", is_video: true, session: &s, source: &source, audio_index: Some(1) },
            &tr,
        );
        assert_eq!(cats[0].rows[0].1, "MPV Video Player  (Transcoding)");
        assert_eq!(cats[1].rows[0], ("LabelProtocol".into(), "https".into()));
        assert_eq!(cats[2].name, "LabelTranscodingInfo");
        assert_eq!(cats[2].rows[0].1, "H264,  AAC,  2 Ch,  4.0 Mbps");
        assert_eq!(cats[2].rows[1].1, "12.3% / 48 fps (2.00x)");
        assert_eq!(cats[2].rows[2].1, "AudioCodecNotSupported");
        let orig = &cats[3].rows;
        assert_eq!(orig[0].1, "mkv,  10.0 Mbps");
        assert_eq!(orig[1].1, "HEVC");
        assert_eq!(orig[2].1, "Main 10,  Lv 150,  23.98 fps");
        assert_eq!(orig[3].1, "10 Bit");
        assert_eq!(orig[4].1, "bt2020nc(m)");
        assert_eq!(orig[5].1, "TRUEHD");
        assert_eq!(orig[6].1, "8 Ch,  48000 Hz");
    }
}
