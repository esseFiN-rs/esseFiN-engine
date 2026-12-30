//! "More media info" (ITEM-205…ITEM-207): everything known about the files of an item.

use jellyfin_api::models::{MediaSourceInfo, MediaStream, MediaStreamType as T};

use crate::jellyfin::items;
use crate::text::format;

/// A version, or one of its tracks below it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub title: String,
    /// What it is, and its value.
    pub lines: Vec<(String, String)>,
    pub is_version: bool,
}

impl Block {
    /// For the clipboard.
    pub fn copy(&self) -> String {
        let lines = self.lines.iter().map(|(name, value)| format!("\n{name}: {value}"));
        std::iter::once(self.title.clone()).chain(lines).collect()
    }

    /// Adds what is known. An empty text is not.
    fn add(&mut self, name: impl Into<String>, value: Option<impl ToString>) {
        if let Some(value) = value.map(|v| v.to_string()).filter(|v| !v.is_empty()) {
            self.lines.push((name.into(), value));
        }
    }
}

/// Where the files are is for administrators.
pub fn blocks(versions: &[MediaSourceInfo], is_admin: bool, tr: &dyn Fn(&str) -> String) -> Vec<Block> {
    let mut out = Vec::new();
    for v in versions {
        let mut b = Block { title: v.name.clone().unwrap_or_default(), is_version: true, ..Default::default() };
        b.add(tr("MediaInfoContainer"), v.container.as_deref());
        b.add("Format", v.formats.as_ref().map(|f| f.join(",")));
        b.add(tr("MediaInfoPath"), v.path.as_deref().filter(|_| is_admin));
        b.add(tr("MediaInfoSize"), v.size.filter(|s| *s > 0).map(|s| format::readable_size(s as f64, 1)));
        out.push(b);
        let mut tracks = v.media_streams.clone().unwrap_or_default();
        items::sort_tracks(&mut tracks);
        out.extend(tracks.iter().filter(|s| s.r#type != Some(T::Data)).map(|s| track(s, v, tr)));
    }
    out
}

fn track(s: &MediaStream, version: &MediaSourceInfo, tr: &dyn Fn(&str) -> String) -> Block {
    let kind = s.r#type.clone().unwrap_or(T::Unknown);
    let video = kind == T::Video;
    let yes_no = |b: Option<bool>| Some(tr(if b == Some(true) { "Yes" } else { "No" }));
    let number = |n: Option<i32>| n.filter(|n| *n > 0);
    let above_zero = |n: f64| n > 0.0;
    let mut b = Block { title: tr(if kind == T::EmbeddedImage { "Image" } else { kind.as_str() }), ..Default::default() };
    b.add(tr("MediaInfoTitle"), s.display_title.as_deref());
    b.add(tr("MediaInfoLanguage"), s.language.as_deref().filter(|_| !video));
    b.add(tr("MediaInfoCodec"), s.codec.as_deref().map(str::to_uppercase));
    b.add(tr("MediaInfoCodecTag"), s.codec_tag.as_deref());
    b.add("AVC", s.is_avc.and_then(|avc| yes_no(Some(avc))));
    b.add(tr("MediaInfoProfile"), s.profile.as_deref());
    b.add(tr("MediaInfoLevel"), s.level.filter(|l| above_zero(*l)));
    let (w, h) = (s.width.unwrap_or(0), s.height.unwrap_or(0));
    b.add(tr("MediaInfoResolution"), (w > 0 || h > 0).then(|| format!("{w}x{h}")));
    b.add(tr("MediaInfoAspectRatio"), s.aspect_ratio.as_deref().filter(|_| s.codec.as_deref() != Some("mjpeg")));
    if video {
        b.add(tr("MediaInfoAnamorphic"), s.is_anamorphic.and_then(|a| yes_no(Some(a))));
        b.add(tr("MediaInfoInterlaced"), yes_no(s.is_interlaced));
        b.add(tr("MediaInfoFramerate"), s.reference_frame_rate.filter(|f| *f > 0.0));
    }
    b.add(tr("MediaInfoLayout"), s.channel_layout.as_deref());
    b.add(tr("MediaInfoChannels"), number(s.channels).map(|n| format!("{n} ch")));
    b.add(tr("MediaInfoBitrate"), number(s.bit_rate).map(|n| format!("{} kbps", n / 1000)));
    b.add(tr("MediaInfoSampleRate"), number(s.sample_rate).map(|n| format!("{n} Hz")));
    b.add(tr("MediaInfoBitDepth"), number(s.bit_depth).map(|n| format!("{n} bit")));
    if video {
        b.add(tr("MediaInfoVideoRange"), s.video_range.as_ref().map(|r| r.as_str()));
        b.add(tr("MediaInfoVideoRangeType"), s.video_range_type.as_ref().map(|r| r.as_str()));
    }
    if s.video_do_vi_title.as_deref().is_some_and(|t| !t.is_empty()) {
        b.add(tr("MediaInfoDoViTitle"), s.video_do_vi_title.as_deref());
        for (key, value) in [
            ("MediaInfoDvVersionMajor", s.dv_version_major),
            ("MediaInfoDvVersionMinor", s.dv_version_minor),
            ("MediaInfoDvProfile", s.dv_profile),
            ("MediaInfoDvLevel", s.dv_level),
            ("MediaInfoRpuPresentFlag", s.rpu_present_flag),
            ("MediaInfoElPresentFlag", s.el_present_flag),
            ("MediaInfoBlPresentFlag", s.bl_present_flag),
            ("MediaInfoDvBlSignalCompatibilityId", s.dv_bl_signal_compatibility_id),
        ] {
            b.add(tr(key), value);
        }
    }
    b.add(tr("MediaInfoColorSpace"), s.color_space.as_deref());
    b.add(tr("MediaInfoColorTransfer"), s.color_transfer.as_deref());
    b.add(tr("MediaInfoColorPrimaries"), s.color_primaries.as_deref());
    b.add(tr("MediaInfoPixelFormat"), s.pixel_format.as_deref());
    b.add(tr("MediaInfoRefFrames"), number(s.ref_frames));
    b.add(tr("MediaInfoRotation"), s.rotation.filter(|r| *r != 0 && video));
    b.add("NAL", s.nal_length_size.as_deref());
    if matches!(kind, T::Subtitle | T::Audio) {
        b.add(tr("MediaInfoDefault"), yes_no(s.is_default));
        b.add(tr("MediaInfoForced"), yes_no(s.is_forced));
        b.add(tr("MediaInfoExternal"), yes_no(s.is_external));
    }
    b.add(tr("MediaInfoTimestamp"), version.timestamp.as_ref().filter(|_| video).map(|t| t.as_str()));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(key: &str) -> String {
        key.trim_start_matches("MediaInfo").to_owned()
    }

    #[test]
    fn a_version_and_its_tracks() {
        let track = |kind, index| MediaStream { r#type: Some(kind), index: Some(index), ..Default::default() };
        let version = MediaSourceInfo {
            name: Some("1080p".into()),
            container: Some("mkv".into()),
            path: Some("/m/a.mkv".into()),
            size: Some(2048),
            media_streams: Some(vec![
                track(T::Data, 9),
                MediaStream { codec: Some("aac".into()), channels: Some(2), bit_rate: Some(128_000), language: Some("eng".into()), is_default: Some(true), ..track(T::Audio, 1) },
                MediaStream { codec: Some("hevc".into()), width: Some(1920), height: Some(1080), language: Some("und".into()), is_avc: Some(false), ..track(T::Video, 0) },
            ]),
            ..Default::default()
        };
        let all = blocks(std::slice::from_ref(&version), false, &tr);
        assert_eq!(all.iter().map(|b| (b.title.as_str(), b.is_version)).collect::<Vec<_>>(), [("1080p", true), ("Audio", false), ("Video", false)]);
        let of = |b: &Block, name: &str| b.lines.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
        assert_eq!((of(&all[0], "Size").as_deref(), of(&all[0], "Path")), (Some("2.0 KiB"), None));
        assert_eq!(of(&blocks(&[version], true, &tr)[0], "Path").as_deref(), Some("/m/a.mkv"));
        assert_eq!((of(&all[2], "Codec").as_deref(), of(&all[2], "AVC").as_deref(), of(&all[2], "Resolution").as_deref()), (Some("HEVC"), Some("No"), Some("1920x1080")));
        assert_eq!(of(&all[2], "Language"), None);
        assert_eq!((of(&all[1], "Bitrate").as_deref(), of(&all[1], "Default").as_deref()), (Some("128 kbps"), Some("Yes")));
        assert!(all[1].copy().starts_with("Audio\nLanguage: eng\nCodec: AAC"));
    }
}
