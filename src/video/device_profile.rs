//! The device profile sent with `POST /Items/{id}/PlaybackInfo` (DESK-108…DESK-112, X-185…X-188).
//!
//! mpv plays every container and codec, so direct play is unrestricted; transcoding profiles
//! are only the fallback the server uses when the user forces it or bitrate limits require it.

use jellyfin_api::models::{
    CodecProfile, CodecType, DeviceProfile, DirectPlayProfile, DlnaProfileType, MediaStreamProtocol, ProfileCondition,
    ProfileConditionType as C, ProfileConditionValue as V, SubtitleDeliveryMethod as M, SubtitleProfile,
    TranscodingProfile,
};

/// Inputs from client settings (`video.*`, `audio.channels`) and web app settings (X-188).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProfileSettings {
    pub always_force_transcode: bool,
    /// `audio.channels` value ("2.0", "5.1,2.0", …, "auto").
    pub audio_channels: String,
    pub allow_transcode_to_hevc: bool,
    pub prefer_transcode_to_h265: bool,
    pub force_transcode_dovi: bool,
    pub force_transcode_hdr: bool,
    pub force_transcode_hi10p: bool,
    pub force_transcode_hevc: bool,
    pub force_transcode_av1: bool,
    pub force_transcode_4k: bool,
    /// `maxVideoWidth` (already resolved: <0 → screen size by the caller; 0/None = off).
    pub max_video_width: Option<i32>,
    pub limit_supported_video_resolution: bool,
    pub preferred_transcode_video_codec: Option<String>,
    pub preferred_transcode_audio_codec: Option<String>,
    pub max_streaming_bitrate: Option<i32>,
    /// User setting `allowedAudioChannels` (> 0 caps channels, PREF-101).
    pub allowed_audio_channels: Option<i32>,
    /// `disableVbrAudio` (PREF-104).
    pub disable_vbr_audio: bool,
    /// `enableDts` / `enableTrueHd`: add the codecs to the transcoding audio list (PREF-125/126).
    pub enable_dts: bool,
    pub enable_true_hd: bool,
    /// `alwaysRemuxFlac` / `alwaysRemuxMp3`: drop their audio direct play (PREF-132/133).
    pub always_remux_flac: bool,
    pub always_remux_mp3: bool,
    /// `preferFmp4HlsContainer`: fMP4 HLS segments (PREF-175).
    pub prefer_fmp4: bool,
    /// `limitSegmentLength`: 1 s HLS segments (PREF-128).
    pub limit_segment_length: bool,
    /// `subtitlerenderpgs` without a burn-in restriction: PGS/VobSub as External (PREF-140, PREF-177).
    pub render_pgs: bool,
}

/// Audio containers mpv direct-plays; used only when a remux option removes some (PREF-132/133).
const AUDIO_CONTAINERS: &[&str] = &[
    "aac", "ac3", "aiff", "alac", "ape", "dsf", "dff", "dts", "eac3", "flac", "m4a", "m4b", "mka", "mp2", "mp3", "mp4", "mpa", "oga",
    "ogg", "opus", "truehd", "wav", "webm", "webma", "wma", "wv",
];

fn cond(condition: C, property: V, value: &str) -> ProfileCondition {
    ProfileCondition {
        condition: Some(condition),
        property: Some(property),
        value: Some(value.to_string()),
        is_required: Some(false),
    }
}

fn video_codec_profile(codec: Option<&str>, conditions: Vec<ProfileCondition>) -> CodecProfile {
    CodecProfile {
        r#type: Some(CodecType::Video),
        codec: codec.map(str::to_owned),
        conditions: Some(conditions),
        ..Default::default()
    }
}

/// Move `preferred` to the front of a comma-separated codec list (X-188).
fn prefer_first(list: &str, preferred: Option<&str>) -> String {
    let Some(p) = preferred.filter(|p| !p.is_empty()) else { return list.to_string() };
    let mut items: Vec<&str> = list.split(',').filter(|c| !c.eq_ignore_ascii_case(p)).collect();
    if list.split(',').any(|c| c.eq_ignore_ascii_case(p)) {
        items.insert(0, p);
    }
    items.join(",")
}

pub fn build(s: &ProfileSettings) -> DeviceProfile {
    // Audio direct play is unrestricted unless FLAC/MP3 must be remuxed.
    let audio_direct = if s.always_remux_flac || s.always_remux_mp3 {
        let list: Vec<&str> = AUDIO_CONTAINERS
            .iter()
            .copied()
            .filter(|c| !(s.always_remux_flac && *c == "flac") && !(s.always_remux_mp3 && *c == "mp3"))
            .collect();
        DirectPlayProfile { r#type: Some(DlnaProfileType::Audio), container: Some(list.join(",")), ..Default::default() }
    } else {
        DirectPlayProfile { r#type: Some(DlnaProfileType::Audio), ..Default::default() }
    };
    let mut direct = vec![audio_direct, DirectPlayProfile { r#type: Some(DlnaProfileType::Photo), ..Default::default() }];
    if !s.always_force_transcode {
        direct.push(DirectPlayProfile { r#type: Some(DlnaProfileType::Video), ..Default::default() });
    }

    let video_codecs = match (s.allow_transcode_to_hevc, s.prefer_transcode_to_h265) {
        (false, _) => "h264,mpeg4,mpeg2video",
        (true, false) => "h264,h265,hevc,mpeg4,mpeg2video",
        (true, true) => "h265,hevc,h264,mpeg4,mpeg2video",
    };
    // AV1 is offered only to those who chose it: a server that may not make it takes the next one.
    let prefers_av1 = s.preferred_transcode_video_codec.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("av1"));
    let video_codecs = if prefers_av1 { format!("av1,{video_codecs}") } else { video_codecs.to_owned() };
    let mut audio_codecs = String::from("aac,mp3,ac3,opus,vorbis");
    if s.enable_dts {
        audio_codecs.push_str(",dts");
    }
    if s.enable_true_hd {
        audio_codecs.push_str(",truehd");
    }
    let mut max_channels: i32 = if s.audio_channels == "2.0" { 2 } else { 6 };
    if let Some(a) = s.allowed_audio_channels.filter(|a| *a > 0) {
        max_channels = max_channels.min(a);
    }
    let vbr = s.disable_vbr_audio.then_some(false);
    let mut video_tp = TranscodingProfile {
        container: Some(if s.prefer_fmp4 || prefers_av1 { "mp4" } else { "ts" }.into()),
        r#type: Some(DlnaProfileType::Video),
        protocol: Some(MediaStreamProtocol::Hls),
        audio_codec: Some(prefer_first(&audio_codecs, s.preferred_transcode_audio_codec.as_deref())),
        video_codec: Some(prefer_first(&video_codecs, s.preferred_transcode_video_codec.as_deref())),
        max_audio_channels: Some(max_channels.to_string()),
        segment_length: s.limit_segment_length.then_some(1),
        enable_audio_vbr_encoding: vbr,
        ..Default::default()
    };
    let max_width = s.max_video_width.filter(|w| *w > 0);
    if let Some(w) = max_width {
        video_tp.conditions = Some(vec![cond(C::LessThanEqual, V::Width, &w.to_string())]);
    }
    let transcoding = vec![
        TranscodingProfile {
            r#type: Some(DlnaProfileType::Audio),
            max_audio_channels: s.allowed_audio_channels.filter(|a| *a > 0).map(|a| a.to_string()),
            enable_audio_vbr_encoding: vbr,
            ..Default::default()
        },
        video_tp,
        TranscodingProfile { container: Some("jpeg".into()), r#type: Some(DlnaProfileType::Photo), ..Default::default() },
    ];

    let mut codec = Vec::new();
    if s.force_transcode_dovi {
        codec.push(video_codec_profile(None, vec![cond(C::NotEquals, V::VideoRangeType, "DOVI")]));
    }
    if s.force_transcode_hdr {
        codec.push(video_codec_profile(None, vec![cond(C::Equals, V::VideoRangeType, "SDR")]));
    }
    if s.force_transcode_hi10p {
        codec.push(video_codec_profile(None, vec![cond(C::LessThanEqual, V::VideoBitDepth, "8")]));
    }
    if s.force_transcode_hevc {
        for c in ["hevc", "h265"] {
            codec.push(video_codec_profile(Some(c), vec![cond(C::Equals, V::Width, "0")]));
        }
    }
    if s.force_transcode_av1 {
        codec.push(video_codec_profile(Some("av1"), vec![cond(C::Equals, V::Width, "0")]));
    }
    if s.force_transcode_4k {
        codec.push(video_codec_profile(
            None,
            vec![cond(C::LessThanEqual, V::Width, "1920"), cond(C::LessThanEqual, V::Height, "1080")],
        ));
    }
    if let (Some(w), true) = (max_width, s.limit_supported_video_resolution) {
        codec.push(video_codec_profile(None, vec![cond(C::LessThanEqual, V::Width, &w.to_string())]));
    }
    // allowedAudioChannels: global Audio / VideoAudio channel conditions (PREF-101).
    if let Some(a) = s.allowed_audio_channels.filter(|a| *a > 0) {
        for t in [CodecType::Audio, CodecType::VideoAudio] {
            codec.push(CodecProfile {
                r#type: Some(t),
                conditions: Some(vec![cond(C::LessThanEqual, V::AudioChannels, &a.to_string())]),
                ..Default::default()
            });
        }
    }

    let sub = |format: &str, method: M| SubtitleProfile { format: Some(format.into()), method: Some(method), ..Default::default() };
    let mut subtitles = vec![
        sub("srt", M::External),
        sub("srt", M::Embed),
        sub("ass", M::External),
        sub("ass", M::Embed),
        sub("sub", M::Embed),
        sub("sub", M::External),
        sub("ssa", M::Embed),
        sub("ssa", M::External),
        sub("smi", M::Embed),
        sub("smi", M::External),
        sub("pgssub", M::Embed),
        sub("dvdsub", M::Embed),
        sub("dvbsub", M::Embed),
        sub("pgs", M::Embed),
    ];
    if s.render_pgs {
        subtitles.push(sub("pgssub", M::External));
        subtitles.push(SubtitleProfile { container: Some("mks".into()), ..sub("vobsub", M::External) });
    }

    DeviceProfile {
        name: Some("esseFiN".into()),
        max_static_bitrate: Some(1_000_000_000),
        music_streaming_transcoding_bitrate: Some(1_280_000),
        max_streaming_bitrate: s.max_streaming_bitrate,
        direct_play_profiles: Some(direct),
        transcoding_profiles: Some(transcoding),
        container_profiles: Some(vec![]),
        codec_profiles: Some(codec),
        subtitle_profiles: Some(subtitles),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_profile_allows_hevc_truehd_direct_play() {
        let p = build(&ProfileSettings { audio_channels: "2.0".into(), ..Default::default() });
        let direct = p.direct_play_profiles.as_ref().unwrap();
        // Unrestricted video direct play: no container/codec filters at all.
        let video = direct.iter().find(|d| d.r#type == Some(DlnaProfileType::Video)).unwrap();
        assert!(video.container.is_none() && video.video_codec.is_none() && video.audio_codec.is_none());
        assert!(p.codec_profiles.as_ref().unwrap().is_empty());
        assert_eq!(p.max_static_bitrate, Some(1_000_000_000));
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["Name"], "esseFiN");
        assert_eq!(json["TranscodingProfiles"][1]["Protocol"], "hls");
        assert_eq!(json["TranscodingProfiles"][1]["MaxAudioChannels"], "2");
    }

    #[test]
    fn force_options_add_codec_profiles() {
        let p = build(&ProfileSettings {
            audio_channels: "5.1,2.0".into(),
            force_transcode_hevc: true,
            force_transcode_4k: true,
            force_transcode_dovi: true,
            allow_transcode_to_hevc: true,
            prefer_transcode_to_h265: true,
            ..Default::default()
        });
        let cps = p.codec_profiles.unwrap();
        assert_eq!(cps.len(), 4);
        assert_eq!(cps[1].codec.as_deref(), Some("hevc"));
        let tp = &p.transcoding_profiles.unwrap()[1];
        assert_eq!(tp.video_codec.as_deref(), Some("h265,hevc,h264,mpeg4,mpeg2video"));
        assert_eq!(tp.max_audio_channels.as_deref(), Some("6"));
    }

    #[test]
    fn always_force_transcode_removes_video_direct_play() {
        let p = build(&ProfileSettings { always_force_transcode: true, ..Default::default() });
        assert!(!p.direct_play_profiles.unwrap().iter().any(|d| d.r#type == Some(DlnaProfileType::Video)));
    }

    #[test]
    fn user_playback_prefs_shape_the_profile() {
        let p = build(&ProfileSettings {
            audio_channels: "5.1,2.0".into(),
            allowed_audio_channels: Some(2),
            disable_vbr_audio: true,
            enable_dts: true,
            enable_true_hd: true,
            always_remux_flac: true,
            prefer_fmp4: true,
            limit_segment_length: true,
            render_pgs: true,
            ..Default::default()
        });
        let audio = &p.direct_play_profiles.as_ref().unwrap()[0];
        let containers = audio.container.as_deref().unwrap();
        assert!(!containers.split(',').any(|c| c == "flac") && containers.split(',').any(|c| c == "mp3"));
        let tp = &p.transcoding_profiles.as_ref().unwrap()[1];
        assert_eq!(tp.container.as_deref(), Some("mp4"));
        assert_eq!(tp.audio_codec.as_deref(), Some("aac,mp3,ac3,opus,vorbis,dts,truehd"));
        assert_eq!(tp.max_audio_channels.as_deref(), Some("2"));
        assert_eq!(tp.segment_length, Some(1));
        assert_eq!(tp.enable_audio_vbr_encoding, Some(false));
        assert_eq!(p.codec_profiles.as_ref().unwrap().len(), 2);
        let subs = p.subtitle_profiles.unwrap();
        assert!(subs.iter().any(|x| x.format.as_deref() == Some("pgssub") && x.method == Some(M::External)));
        assert!(subs.iter().any(|x| x.format.as_deref() == Some("vobsub") && x.container.as_deref() == Some("mks")));
    }

    #[test]
    fn preferred_codecs_and_max_width() {
        let p = build(&ProfileSettings {
            preferred_transcode_audio_codec: Some("opus".into()),
            max_video_width: Some(1280),
            limit_supported_video_resolution: true,
            ..Default::default()
        });
        let tp = &p.transcoding_profiles.as_ref().unwrap()[1];
        assert_eq!(tp.audio_codec.as_deref(), Some("opus,aac,mp3,ac3,vorbis"));
        assert_eq!(tp.conditions.as_ref().unwrap()[0].value.as_deref(), Some("1280"));
        assert_eq!(p.codec_profiles.unwrap().len(), 1);
    }

    /// The server makes the first codec of the list that it may, and AV1 goes only into fMP4.
    #[test]
    fn av1_is_asked_for_when_it_is_preferred() {
        let video = |s: ProfileSettings| build(&s).transcoding_profiles.unwrap().remove(1);
        let av1 = || ProfileSettings { preferred_transcode_video_codec: Some("av1".into()), ..Default::default() };
        let tp = video(av1());
        assert_eq!(tp.video_codec.as_deref(), Some("av1,h264,mpeg4,mpeg2video"));
        assert_eq!(tp.container.as_deref(), Some("mp4"));
        let tp = video(ProfileSettings { allow_transcode_to_hevc: true, prefer_transcode_to_h265: true, ..av1() });
        assert_eq!(tp.video_codec.as_deref(), Some("av1,h265,hevc,h264,mpeg4,mpeg2video"));
        // Without that choice nothing is different.
        let tp = video(ProfileSettings::default());
        assert_eq!((tp.video_codec.as_deref(), tp.container.as_deref()), (Some("h264,mpeg4,mpeg2video"), Some("ts")));
    }
}
