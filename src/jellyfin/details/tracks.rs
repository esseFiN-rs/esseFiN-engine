//! The version, audio and subtitles to play with (ITEM-045…ITEM-048, KUR-116…KUR-121).

use chrono::{DateTime, Utc};
use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, MediaStream, MediaStreamType, VideoRangeType};
use media_rules::spoilers;
use media_rules::tracks::{choose_audio, choose_subtitle};

use crate::jellyfin::start::Remembered;
use crate::jellyfin::{items, mediainfo};

/// What the user picked on this page. Only this is sent along; the rest is up to the player.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Picked {
    /// The id of the version. None: the first.
    pub version: Option<String>,
    pub audio: Option<i32>,
    /// -1: off.
    pub subtitle: Option<i32>,
}

/// The choices as they are shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tracks {
    /// A choice when there are two or more.
    pub versions: Vec<Version>,
    /// "4K Dolby Vision"; "" without a picture.
    pub video: String,
    /// In full, for a tooltip.
    pub video_in_full: String,
    /// A choice when there are two or more.
    pub audio: Vec<Track>,
    /// "Off" comes first. Empty when there are none.
    pub subtitles: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// For [`Picked`]; -1 is "Off".
    pub index: i32,
    pub label: String,
    /// The codec and what else is known.
    pub detail: String,
    /// What Play starts with.
    pub selected: bool,
}

/// The version that is chosen; another one when it is gone.
pub fn version<'a>(item: &'a BaseItemDto, picked: &Picked) -> Option<&'a MediaSourceInfo> {
    let all = item.media_sources.as_deref().unwrap_or_default();
    all.iter().find(|s| picked.version.is_some() && s.id == picked.version).or(all.first())
}

/// Whether there is anything to choose for this item.
pub fn has_choice(item: &BaseItemDto, now: DateTime<Utc>) -> bool {
    items::supports_media_source_selection(item) && items::can_play(item, now)
}

/// `item` as it was opened, with all its versions; `hidden`: its title must not be read in the
/// names of the versions. None: there is nothing to choose.
pub fn tracks(item: &BaseItemDto, picked: &Picked, memory: &dyn Remembered, hidden: bool, now: DateTime<Utc>, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<Tracks> {
    if !has_choice(item, now) {
        return None;
    }
    let source = version(item, picked)?;
    let id = source.id.as_deref();
    let mut streams = source.media_streams.clone().unwrap_or_default();
    // An empty list stays one: the server has not named the streams yet.
    if !streams.is_empty() {
        streams.extend(memory.own_tracks(item, id));
    }
    let show = memory.show(item).unwrap_or_default();
    let audio = choose_audio(picked.audio, show.audio.as_ref(), None, &streams).index.or(source.default_audio_stream_index);
    let subtitle = choose_subtitle(picked.subtitle, memory.own(item, id), show.subtitle.as_ref(), None, &streams);
    let subtitle = subtitle.index.or(source.default_subtitle_stream_index).unwrap_or(-1);
    items::sort_tracks(&mut streams);
    let of = |kind: MediaStreamType| streams.iter().filter(move |s| s.r#type.as_ref() == Some(&kind));
    let audio = audio.or_else(|| of(MediaStreamType::Audio).next()?.index);
    let track = |s: &MediaStream, chosen: Option<i32>| {
        let (label, detail) = labels(s.display_title.as_deref().unwrap_or_default(), s.title.as_deref());
        Track { index: s.index.unwrap_or(-1), label, detail, selected: s.index.is_some() && s.index == chosen }
    };
    let mut subtitles: Vec<Track> = of(MediaStreamType::Subtitle).map(|s| track(s, Some(subtitle))).collect();
    if !subtitles.is_empty() {
        subtitles.insert(0, Track { index: -1, label: tr_args("Off", &[]), detail: String::new(), selected: subtitle < 0 });
    }
    let video = of(MediaStreamType::Video).next();
    Some(Tracks {
        versions: versions(item, source, hidden, tr_args),
        video: video.map(short_video_label).unwrap_or_default(),
        video_in_full: video.map(video_label).unwrap_or_default(),
        audio: of(MediaStreamType::Audio).map(|s| track(s, audio)).collect(),
        subtitles,
    })
}

/// By name. These are mostly the names of files, which hold the title.
fn versions(item: &BaseItemDto, chosen: &MediaSourceInfo, hidden: bool, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Vec<Version> {
    let title = item.name.as_deref().filter(|_| hidden);
    let one = |(i, s): (usize, &MediaSourceInfo)| {
        let name = s.name.clone().unwrap_or_default();
        let label = match title {
            Some(title) => spoilers::without_title(&name, title).unwrap_or_else(|| tr_args("VersionN", &[&(i + 1).to_string()])),
            None => name,
        };
        Version { id: s.id.clone().unwrap_or_default(), label, selected: s.id == chosen.id }
    };
    item.media_sources.iter().flatten().enumerate().map(one).collect()
}

/// The two lines of a track, from what the server calls it ("Title - English - AC3 - 5.1") and
/// its title: the title, with the language when it is short, or the language; then the rest.
fn labels(display: &str, title: Option<&str>) -> (String, String) {
    let split = |s: &str| match s.split_once(" - ") {
        Some((first, rest)) => (first.to_owned(), rest.to_owned()),
        None => (s.to_owned(), String::new()),
    };
    let display = display.trim();
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    let Some((title, rest)) = title.and_then(|t| Some((t, display.strip_prefix(t)?))) else { return split(display) };
    let rest = rest.trim_start_matches(" - ").trim();
    if rest.is_empty() || title.chars().count() > 24 {
        return (title.to_owned(), rest.to_owned());
    }
    let (language, rest) = split(rest);
    (format!("{title} - {language}"), rest)
}

/// What the server calls it, else "1080p HEVC".
pub fn video_label(s: &MediaStream) -> String {
    match s.display_title.as_deref().filter(|t| !t.is_empty()) {
        Some(title) => title.to_owned(),
        None => with_resolution(s, codec(s)).unwrap_or_default(),
    }
}

fn codec(s: &MediaStream) -> Option<String> {
    s.codec.as_deref().filter(|c| !c.is_empty()).map(str::to_uppercase)
}

fn with_resolution(s: &MediaStream, more: Option<String>) -> Option<String> {
    let parts: Vec<String> = [mediainfo::resolution_text(s), more].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// "4K Dolby Vision", "1080p HDR10", "720p H264".
pub fn short_video_label(s: &MediaStream) -> String {
    use VideoRangeType as R;
    let range = match s.video_range_type.as_ref() {
        Some(R::Dovi | R::DoviWithHdr10 | R::DoviWithHlg | R::DoviWithSdr | R::DoviWithEl | R::DoviWithHdr10Plus | R::DoviWithElhdr10Plus) => Some("Dolby Vision"),
        Some(R::Hdr10Plus) => Some("HDR10+"),
        Some(R::Hdr10) => Some("HDR10"),
        Some(R::Hlg) => Some("HLG"),
        _ => None,
    };
    with_resolution(s, range.map(str::to_owned).or_else(|| codec(s))).unwrap_or_else(|| video_label(s))
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{BaseItemKind as K, MediaType};
    use media_rules::show::{Show, TrackChoice, Shows};
    use media_rules::tracks::{OWN_BASE, OwnChoice};

    use super::*;
    use crate::jellyfin::start::Nothing;

    fn tr_args(k: &str, a: &[&str]) -> String {
        if a.is_empty() { k.into() } else { format!("{k}({})", a.join(",")) }
    }

    fn stream(kind: MediaStreamType, index: i32, lang: &str) -> MediaStream {
        MediaStream { r#type: Some(kind), index: Some(index), language: Some(lang.into()), display_title: Some(format!("{lang} - X")), ..Default::default() }
    }

    fn episode() -> BaseItemDto {
        use MediaStreamType::{Audio, Subtitle, Video};
        let source = |id: &str, name: &str, streams| MediaSourceInfo {
            id: Some(id.into()),
            name: Some(name.into()),
            media_streams: Some(streams),
            default_audio_stream_index: Some(1),
            default_subtitle_stream_index: Some(4),
            ..Default::default()
        };
        let video = MediaStream { width: Some(1920), height: Some(1080), codec: Some("hevc".into()), ..stream(Video, 0, "") };
        BaseItemDto {
            id: Some("e".into()),
            r#type: Some(K::Episode),
            media_type: Some(MediaType::Video),
            name: Some("Pilot".into()),
            media_sources: Some(vec![
                source("a", "Show - Pilot - 1080p", vec![video, stream(Audio, 1, "eng"), stream(Audio, 2, "jpn"), stream(Subtitle, 3, "eng"), stream(Subtitle, 4, "jpn")]),
                source("b", "Pilot", vec![stream(Audio, 1, "eng")]),
            ]),
            ..Default::default()
        }
    }

    fn shown(item: &BaseItemDto, picked: &Picked, memory: &dyn Remembered) -> (Vec<String>, i32, i32) {
        let t = tracks(item, picked, memory, false, Utc::now(), &tr_args).unwrap();
        let of = |list: &[Track]| list.iter().find(|t| t.selected).map_or(-99, |t| t.index);
        (t.versions.iter().filter(|v| v.selected).map(|v| v.id.clone()).collect(), of(&t.audio), of(&t.subtitles))
    }

    #[test]
    fn it_starts_with_what_the_server_says() {
        let e = episode();
        assert_eq!(shown(&e, &Picked::default(), &Nothing), (vec!["a".into()], 1, 4));
        assert_eq!(shown(&e, &Picked { audio: Some(2), subtitle: Some(-1), ..Default::default() }, &Nothing), (vec!["a".into()], 2, -1));
        // The other version has no subtitles; one that is gone is the first.
        assert_eq!(shown(&e, &Picked { version: Some("b".into()), ..Default::default() }, &Nothing), (vec!["b".into()], 1, -99));
        assert_eq!(shown(&e, &Picked { version: Some("x".into()), ..Default::default() }, &Nothing), (vec!["a".into()], 1, 4));
        let t = tracks(&e, &Picked::default(), &Nothing, false, Utc::now(), &tr_args).unwrap();
        assert_eq!((t.subtitles[0].label.as_str(), t.subtitles.len(), t.video.as_str(), t.audio[0].label.as_str(), t.audio[0].detail.as_str()), ("Off", 3, "1080p HEVC", "eng", "X"));
    }

    /// The show's memory, in the form in which Kurara keeps it on the disk.
    struct File(Option<Show>, OwnChoice);
    impl Remembered for File {
        fn show(&self, _: &BaseItemDto) -> Option<Show> {
            self.0.clone()
        }
        fn own(&self, _: &BaseItemDto, _: Option<&str>) -> OwnChoice {
            self.1
        }
        fn own_tracks(&self, _: &BaseItemDto, _: Option<&str>) -> Vec<MediaStream> {
            vec![MediaStream { is_external: Some(true), ..stream(MediaStreamType::Subtitle, OWN_BASE + 1, "mine") }]
        }
    }

    #[test]
    fn what_the_show_remembers_is_preselected() {
        let json = r#"{"v":1,"shows":{"srv|usr|series":{"name":"Show","used":1,"audio":{"lang":"ja"},"subtitle":"off"}}}"#;
        let shows: Shows = serde_json::from_str(json).unwrap();
        let show = shows.shows.values().next().cloned().unwrap();
        assert!(matches!((&show.audio, &show.subtitle), (Some(TrackChoice::Track(_)), Some(TrackChoice::Off))));
        let memory = File(Some(show.clone()), OwnChoice::None);
        let e = episode();
        assert_eq!(shown(&e, &Picked::default(), &memory), (vec!["a".into()], 2, -1));
        // What is picked here comes first, then a file the user added, then the show.
        assert_eq!(shown(&e, &Picked { audio: Some(1), subtitle: Some(3), ..Default::default() }, &memory).1, 1);
        assert_eq!(shown(&e, &Picked::default(), &File(Some(show), OwnChoice::On(OWN_BASE + 1))).2, OWN_BASE + 1);
    }

    #[test]
    fn a_hidden_title_is_not_in_the_versions() {
        let t = tracks(&episode(), &Picked::default(), &Nothing, true, Utc::now(), &tr_args).unwrap();
        assert!(t.versions.iter().all(|v| !v.label.contains("Pilot")), "{:?}", t.versions);
        assert_eq!(t.versions[1].label, "VersionN(2)");
    }

    #[test]
    fn nothing_to_choose_for_a_series() {
        let series = BaseItemDto { r#type: Some(K::Series), ..Default::default() };
        assert_eq!(tracks(&series, &Picked::default(), &Nothing, false, Utc::now(), &tr_args), None);
    }

    #[test]
    fn a_track_in_two_lines() {
        let of = |display: &str, title| {
            let (a, b) = labels(display, title);
            format!("{a} | {b}")
        };
        let long = "Commentary by co-directors Phil Lord and Christopher Miller";
        assert_eq!(of(&format!("{long} - English - Stereo"), Some(long)), format!("{long} | English - Stereo"));
        assert_eq!(of("SDH - English - Hearing Impaired - SUBRIP", Some("SDH")), "SDH - English | Hearing Impaired - SUBRIP");
        assert_eq!(of("Arabic - SUBRIP", None), "Arabic | SUBRIP");
        assert_eq!(of("English", Some("")), "English | ");
        assert_eq!(of("Signs", Some("Signs")), "Signs | ");
        assert_eq!(of("German - AAC", Some("Other")), "German | AAC");
    }

    #[test]
    fn a_picture_in_few_words() {
        use VideoRangeType as R;
        let s = |w, h, codec: &str, range| MediaStream { width: Some(w), height: Some(h), codec: Some(codec.into()), video_range_type: range, display_title: Some("In full".into()), ..Default::default() };
        let of = |s: &MediaStream| short_video_label(s);
        assert_eq!(of(&s(3840, 2160, "hevc", Some(R::DoviWithHdr10))), "4K Dolby Vision");
        assert_eq!(of(&s(3840, 1600, "hevc", Some(R::Hdr10Plus))), "4K HDR10+");
        assert_eq!(of(&s(1280, 720, "h264", Some(R::Sdr))), "720p H264");
        assert_eq!(of(&s(320, 240, "mpeg4", None)), "MPEG4");
        assert_eq!(of(&MediaStream { display_title: Some("In full".into()), ..Default::default() }), "In full");
        assert_eq!(video_label(&MediaStream { display_title: None, ..s(1920, 1080, "hevc", None) }), "1080p HEVC");
    }
}
