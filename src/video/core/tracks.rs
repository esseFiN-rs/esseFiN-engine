//! mpv track list parsing and Jellyfin stream → mpv track mapping (DESK-118, DESK-126).

use jellyfin_api::models::{MediaStream, MediaStreamType, PlayMethod, SubtitleDeliveryMethod};
use mpv::Node;

#[derive(Debug, Clone, PartialEq)]
pub enum TrackKind {
    Video,
    Audio,
    Sub,
}

/// One entry of mpv's `track-list`.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    pub external: bool,
    pub external_filename: Option<String>,
    pub channels: Option<i64>,
    /// mpv's name of the layout of these channels, as far as the file says.
    pub layout: Option<String>,
}

/// Parse mpv's `track-list` property.
pub fn parse_track_list(node: &Node) -> Vec<Track> {
    let Some(arr) = node.as_array() else { return Vec::new() };
    arr.iter()
        .filter_map(|t| {
            let kind = match t.get("type")?.as_str()? {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Sub,
                _ => return None,
            };
            let st = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_owned);
            let channels = t.get("demux-channel-count").and_then(Node::as_i64);
            // (Matroska has only the number of them: mostly these two.)
            let usual = || [(6, "5.1"), (8, "7.1")].iter().find(|(n, _)| Some(*n) == channels).map(|(_, name)| (*name).to_owned());
            let layout = st("demux-channels").filter(|l| !l.starts_with("unknown")).or_else(usual);
            // Dolby and DTS are decoded with the surround channels at the sides, whatever the file says.
            let codec = st("codec");
            let sides = matches!(codec.as_deref(), Some("ac3" | "eac3" | "truehd" | "dts"));
            Some(Track {
                id: t.get("id")?.as_i64()?,
                kind,
                title: st("title"),
                lang: st("lang"),
                codec,
                selected: t.get("selected").and_then(Node::as_bool).unwrap_or(false),
                external: t.get("external").and_then(Node::as_bool).unwrap_or(false),
                external_filename: st("external-filename"),
                channels,
                layout: layout.map(|l| if sides && matches!(l.as_str(), "5.0" | "5.1") { format!("{l}(side)") } else { l }),
            })
        })
        .collect()
}

/// What to select for a stream type (mirrors the desktop's string protocol, DESK-118).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamSelection {
    /// `aid/sid=no`.
    None,
    /// The nth track (from 1) of the kind among those of the file itself ([`embedded_id`]).
    Track(i64),
    /// External file to add (`sub-add`/`audio-add`) and select.
    External(String),
}

fn is_external(s: &MediaStream) -> bool {
    s.is_external.unwrap_or(false)
}

/// Map a Jellyfin `MediaStream.Index` (or -1/None for "off") to an mpv selection (DESK-126).
pub fn map_stream(
    streams: &[MediaStream],
    kind: MediaStreamType,
    index: Option<i32>,
    play_method: Option<&PlayMethod>,
) -> StreamSelection {
    let Some(index) = index.filter(|i| *i >= 0) else {
        return if kind == MediaStreamType::Audio { StreamSelection::Track(1) } else { StreamSelection::None };
    };
    if kind == MediaStreamType::Audio && play_method == Some(&PlayMethod::Transcode) {
        return StreamSelection::Track(1);
    }
    let Some(stream) = streams.iter().find(|s| s.index == Some(index) && s.r#type.as_ref() == Some(&kind)) else {
        return if kind == MediaStreamType::Audio { StreamSelection::Track(1) } else { StreamSelection::None };
    };
    // Burned-in subtitles are part of the video: nothing to select client-side (PLAY-096).
    if kind == MediaStreamType::Subtitle && stream.delivery_method == Some(SubtitleDeliveryMethod::Encode) {
        return StreamSelection::None;
    }
    if kind == MediaStreamType::Subtitle
        && stream.delivery_method == Some(SubtitleDeliveryMethod::External)
        && let Some(url) = stream.delivery_url.as_ref().filter(|u| !u.is_empty())
    {
        return StreamSelection::External(url.clone());
    }
    // 1-based position among the embedded streams of this type, in Index order.
    let mut embedded: Vec<&MediaStream> =
        streams.iter().filter(|s| s.r#type.as_ref() == Some(&kind) && !is_external(s)).collect();
    embedded.sort_by_key(|s| s.index.unwrap_or(i32::MAX));
    match embedded.iter().position(|s| s.index == Some(index)) {
        Some(pos) => StreamSelection::Track(pos as i64 + 1),
        None if kind == MediaStreamType::Audio => StreamSelection::Track(1),
        None => StreamSelection::None,
    }
}

/// Resolve an external selection against the current track list (by external filename).
pub fn find_external(tracks: &[Track], kind: TrackKind, url: &str) -> Option<i64> {
    tracks.iter().find(|t| t.kind == kind && t.external_filename.as_deref() == Some(url)).map(|t| t.id)
}

/// The mpv id of the nth track (from 1) that the file itself has. It is not `nth` when an external
/// file was added first (a second subtitle line set while the file still opens).
pub fn embedded_id(tracks: &[Track], kind: TrackKind, nth: i64) -> i64 {
    let mut own: Vec<i64> = tracks.iter().filter(|t| t.kind == kind && !t.external).map(|t| t.id).collect();
    own.sort_unstable();
    usize::try_from(nth - 1).ok().and_then(|n| own.get(n).copied()).unwrap_or(nth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_of_the_file_is_found_behind_an_external_one() {
        let track = |id, kind, external| Track { id, kind, title: None, lang: None, codec: None, selected: false, external, external_filename: None, channels: None, layout: None };
        let list = [
            track(1, TrackKind::Sub, true),
            track(2, TrackKind::Sub, false),
            track(3, TrackKind::Sub, false),
            track(1, TrackKind::Audio, false),
            track(2, TrackKind::Audio, false),
        ];
        assert_eq!(embedded_id(&list, TrackKind::Sub, 1), 2);
        assert_eq!(embedded_id(&list, TrackKind::Sub, 2), 3);
        assert_eq!(embedded_id(&list, TrackKind::Audio, 2), 2);
        // Not listed (yet): the usual order.
        assert_eq!(embedded_id(&[], TrackKind::Sub, 2), 2);
        assert_eq!(embedded_id(&list, TrackKind::Audio, 5), 5);
    }

    fn stream(index: i32, kind: MediaStreamType, external: bool) -> MediaStream {
        MediaStream { index: Some(index), r#type: Some(kind), is_external: Some(external), ..Default::default() }
    }

    #[test]
    fn maps_relative_positions() {
        let streams = vec![
            stream(0, MediaStreamType::Video, false),
            stream(1, MediaStreamType::Audio, false),
            stream(2, MediaStreamType::Audio, false),
            stream(3, MediaStreamType::Subtitle, false),
            stream(4, MediaStreamType::Subtitle, false),
            MediaStream {
                delivery_method: Some(SubtitleDeliveryMethod::External),
                delivery_url: Some("http://s/sub.srt".into()),
                ..stream(5, MediaStreamType::Subtitle, true)
            },
        ];
        assert_eq!(map_stream(&streams, MediaStreamType::Audio, Some(2), None), StreamSelection::Track(2));
        assert_eq!(map_stream(&streams, MediaStreamType::Subtitle, Some(4), None), StreamSelection::Track(2));
        assert_eq!(
            map_stream(&streams, MediaStreamType::Subtitle, Some(5), None),
            StreamSelection::External("http://s/sub.srt".into())
        );
        assert_eq!(map_stream(&streams, MediaStreamType::Subtitle, Some(-1), None), StreamSelection::None);
        assert_eq!(map_stream(&streams, MediaStreamType::Audio, None, None), StreamSelection::Track(1));
        assert_eq!(
            map_stream(&streams, MediaStreamType::Audio, Some(2), Some(&PlayMethod::Transcode)),
            StreamSelection::Track(1)
        );
    }

    #[test]
    fn burned_in_subtitles_are_not_selected() {
        let streams = vec![MediaStream { delivery_method: Some(SubtitleDeliveryMethod::Encode), ..stream(3, MediaStreamType::Subtitle, false) }];
        assert_eq!(map_stream(&streams, MediaStreamType::Subtitle, Some(3), Some(&PlayMethod::Transcode)), StreamSelection::None);
    }

    #[test]
    fn parses_track_list() {
        let v = serde_json::json!([
            {"id": 1, "type": "video", "selected": true, "codec": "hevc"},
            {"id": 1, "type": "audio", "lang": "jpn", "demux-channel-count": 6},
            {"id": 2, "type": "sub", "external": true, "external-filename": "http://s/a.srt"}
        ]);
        let t = parse_track_list(&Node::from_json(&v));
        assert_eq!(t.len(), 3);
        assert_eq!(t[1].channels, Some(6));
        assert_eq!(find_external(&t, TrackKind::Sub, "http://s/a.srt"), Some(2));
    }

    #[test]
    fn the_layout_is_the_one_that_will_be_decoded() {
        let layout = |codec: &str, channels: i64, named: &str| {
            let v = serde_json::json!([{"id": 1, "type": "audio", "codec": codec, "demux-channel-count": channels, "demux-channels": named}]);
            parse_track_list(&Node::from_json(&v)).remove(0).layout
        };
        for (codec, channels, named, is) in [
            ("aac", 6, "unknown6", "5.1"),
            ("flac", 6, "5.1", "5.1"),
            ("eac3", 6, "unknown6", "5.1(side)"),
            ("ac3", 6, "5.1", "5.1(side)"),
            ("ac3", 5, "5.0", "5.0(side)"),
            ("truehd", 8, "unknown8", "7.1"),
            ("dts", 6, "5.1(side)", "5.1(side)"),
            ("ac3", 2, "stereo", "stereo"),
        ] {
            assert_eq!(layout(codec, channels, named).as_deref(), Some(is), "{codec} {named}");
        }
        assert_eq!(layout("aac", 2, "unknown2"), None);
    }
}
