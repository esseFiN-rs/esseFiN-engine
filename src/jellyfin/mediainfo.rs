//! The primary media-info line (X-103…X-118): a row of chips evaluated in jellyfin-web's order.

use chrono::{DateTime, Datelike, Utc};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaStream, MediaStreamType, MediaType, VideoType};

use crate::text::format;
use super::items;

#[derive(Debug, Clone, PartialEq)]
pub enum Chip {
    Text(String),
    /// Official (parental) rating in an outlined box (X-098).
    OfficialRating(String),
    /// Community rating, star + value (X-099).
    Star(String),
    /// Critic rating; `fresh` = ≥ 60 (X-100).
    Critic { value: i32, fresh: bool },
    /// "CC" box (X-114).
    ClosedCaptions,
    /// Program attribute pill: Live/Premiere/New/Repeat (X-109).
    Attribute(String),
    /// "Ends at …" (X-041).
    EndsAt(String),
    /// "Missing"/"Unaired" red badge (X-097).
    Missing(String),
}

/// Per-screen switches (X-116). Defaults match the legacy "all on" behaviour.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub original_air_date: bool,
    pub year: bool,
    pub program_indicator: bool,
    pub episode_title: bool,
    pub episode_title_index_number: bool,
    pub runtime: bool,
    pub official_rating: bool,
    pub container: bool,
    pub star_rating: bool,
    pub subtitles: bool,
    pub critic_rating: bool,
    pub ends_at: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            original_air_date: true,
            year: true,
            program_indicator: true,
            episode_title: true,
            episode_title_index_number: true,
            runtime: true,
            official_rating: true,
            container: true,
            star_rating: true,
            subtitles: true,
            critic_rating: true,
            ends_at: true,
        }
    }
}

impl Options {
    /// Details page primary line: episode title and CC off.
    pub fn details() -> Self {
        Options { episode_title: false, subtitles: false, ..Default::default() }
    }
    /// List rows (inline). "Ends at" is for what is about to be played, not for every row.
    pub fn list_inline() -> Self {
        Options { episode_title: false, original_air_date: false, subtitles: false, ends_at: false, ..Default::default() }
    }
    /// List rows, side column (`enableSideMediaInfo`, the listview default).
    pub fn list_side() -> Self {
        Options {
            year: false,
            container: false,
            episode_title: false,
            critic_rating: false,
            official_rating: false,
            ends_at: false,
            ..Default::default()
        }
    }
}

/// Context needed to render text.
pub struct Ctx<'a> {
    pub tr: &'a dyn Fn(&str) -> String,
    pub tr_args: &'a dyn Fn(&str, &[&str]) -> String,
    pub locale: &'a str,
    pub now: DateTime<Utc>,
    /// `guide-indicator-*` user settings, strict "true" semantics (X-109).
    pub guide_indicator: &'a dyn Fn(&str) -> bool,
}

fn kind(i: &BaseItemDto) -> K {
    i.r#type.clone().unwrap_or(K::Unknown)
}

fn date(s: &Option<String>, to_local: bool) -> Option<DateTime<Utc>> {
    s.as_deref().and_then(|s| format::parse_iso8601(s, to_local, format::local_offset_now()))
}

fn local_date_str(d: DateTime<Utc>, locale: &str) -> String {
    format::format_short_date(d.with_timezone(&format::local_offset_now()).date_naive(), locale)
}

fn local_time_str(d: DateTime<Utc>, locale: &str) -> String {
    format::display_time(d, locale)
}

pub fn primary(item: &BaseItemDto, o: Options, c: &Ctx) -> Vec<Chip> {
    let mut out = Vec::new();
    let k = kind(item);
    let mt = item.media_type.clone();
    // Upstream also tests MediaType MusicArtist/Playlist/MusicGenre, values current servers never send.
    let folder_runtime = matches!(k, K::MusicAlbum | K::Playlist);

    // X-103 folder runtime.
    if folder_runtime {
        let n = item.song_count.or(item.child_count).unwrap_or(0);
        if n > 0 {
            out.push(Chip::Text((c.tr_args)(if n == 1 { "TrackCountOne" } else { "TrackCount" }, &[&n.to_string()])));
        }
        if let Some(t) = item.cumulative_run_time_ticks.or(item.run_time_ticks).filter(|t| *t > 0) {
            out.push(Chip::Text(format::display_duration(t)));
        }
    }
    // X-104 item count.
    if matches!(k, K::PhotoAlbum | K::BoxSet) {
        if let Some(n) = item.child_count.filter(|n| *n > 0) {
            out.push(Chip::Text((c.tr_args)(if n == 1 { "OneItem" } else { "ItemCount" }, &[&n.to_string()])));
        }
    }
    // X-105 original air date (episodes keep the wall date).
    if o.original_air_date && matches!(k, K::Episode | K::Photo) {
        if let Some(d) = date(&item.premiere_date, k != K::Episode) {
            out.push(Chip::Text(local_date_str(d, c.locale)));
        }
    }
    // X-107 start date/time.
    // (Timer/SeriesTimer are not BaseItemKind values; their DTOs never reach this line.)
    if item.start_date.is_some() && !matches!(k, K::Program) {
        if let Some(d) = date(&item.start_date, true) {
            let mut s = local_date_str(d, c.locale);
            if k != K::Recording {
                s = format!("{s} {}", local_time_str(d, c.locale));
            }
            out.push(Chip::Text(s));
        }
    }
    // X-108 series years.
    if o.year && k == K::Series {
        if let Some(y) = item.production_year {
            if item.status.as_deref() == Some("Continuing") {
                out.push(Chip::Text((c.tr_args)("SeriesYearToPresent", &[&format::format_year(y, c.locale)])));
            } else {
                let end_year = date(&item.end_date, true).map(|d| d.year());
                let mut s = format::format_year(y, c.locale);
                if let Some(e) = end_year.filter(|e| *e != y) {
                    s = format!("{s} - {}", format::format_year(e, c.locale));
                }
                out.push(Chip::Text(s));
            }
        }
    }
    // X-109 / X-110 programs.
    if k == K::Program {
        if o.program_indicator {
            let attr = if item.is_live.unwrap_or(false) && (c.guide_indicator)("live") {
                Some("Live")
            } else if item.is_premiere.unwrap_or(false) && (c.guide_indicator)("premiere") {
                Some("Premiere")
            } else if item.is_series.unwrap_or(false) && !item.is_repeat.unwrap_or(false) && (c.guide_indicator)("new") {
                Some("New")
            } else if item.is_series.unwrap_or(false) && item.is_repeat.unwrap_or(false) && (c.guide_indicator)("repeat") {
                Some("Repeat")
            } else {
                None
            };
            if let Some(a) = attr {
                out.push(Chip::Attribute((c.tr)(a)));
            }
        }
        if o.episode_title {
            if item.is_series.unwrap_or(false) || item.episode_title.is_some() {
                let special = |n: &str| (c.tr_args)("ValueSpecialEpisodeName", &[n]);
                let name = items::display_name(item, o.episode_title_index_number, true, &special);
                if !name.is_empty() {
                    out.push(Chip::Text(name));
                }
            } else if item.is_movie.unwrap_or(false) && item.production_year.is_some() {
                out.push(Chip::Text(format::format_year(item.production_year.unwrap(), c.locale)));
            } else if let Some(d) = date(&item.premiere_date, false) {
                out.push(Chip::Text((c.tr_args)("OriginalAirDateValue", &[&local_date_str(d, c.locale)])));
            } else if let Some(y) = item.production_year {
                out.push(Chip::Text(format::format_year(y, c.locale)));
            }
        }
    }
    // X-111 year.
    if o.year && !matches!(k, K::Series | K::Episode | K::Person | K::Photo | K::Program | K::Season) {
        let y = item.production_year.or_else(|| date(&item.premiere_date, true).map(|d| d.year()));
        if let Some(y) = y {
            out.push(Chip::Text(format::format_year(y, c.locale)));
        }
    }
    // X-112 runtime.
    if o.runtime && !folder_runtime && !matches!(k, K::Series | K::Program | K::Book) {
        if let Some(t) = item.run_time_ticks.filter(|t| *t > 0) {
            out.push(Chip::Text(if k == K::Audio {
                format::display_running_time(t, c.locale)
            } else {
                format::display_duration(t)
            }));
        }
    }
    // X-113.
    if o.official_rating && !matches!(k, K::Season | K::Episode) {
        if let Some(r) = item.official_rating.clone().filter(|r| !r.is_empty()) {
            out.push(Chip::OfficialRating(r));
        }
    }
    if item.video3_d_format.is_some() {
        out.push(Chip::Text("3D".into()));
    }
    if mt == Some(MediaType::Photo) {
        if let (Some(w), Some(h)) = (item.width, item.height) {
            out.push(Chip::Text(format!("{w}x{h}")));
        }
    }
    if o.container && k == K::Audio {
        if let Some(cn) = item.container.clone().filter(|c| !c.is_empty()) {
            out.push(Chip::Text(cn));
        }
    }
    // X-114.
    if o.star_rating {
        if let Some(r) = item.community_rating.filter(|r| *r != 0.0) {
            out.push(Chip::Star(format::to_fixed(r as f64, 1)));
        }
    }
    if o.subtitles && item.has_subtitles.unwrap_or(false) {
        out.push(Chip::ClosedCaptions);
    }
    if o.critic_rating {
        if let Some(r) = item.critic_rating.filter(|r| *r != 0.0) {
            let v = r.round() as i32;
            out.push(Chip::Critic { value: v, fresh: v >= 60 });
        }
    }
    if o.ends_at {
        if let Some(e) = ends_at(item, c.now, 1.0) {
            out.push(Chip::EndsAt((c.tr_args)("EndsAtValue", &[&local_time_str(e, c.locale)])));
        }
    }
    if let Some(m) = items::missing_indicator(item, c.now) {
        out.push(Chip::Missing(m.to_string()));
    }
    out
}

/// X-041: only for videos with a runtime and no start date.
pub fn ends_at(item: &BaseItemDto, now: DateTime<Utc>, rate: f64) -> Option<DateTime<Utc>> {
    if item.media_type != Some(MediaType::Video) || item.start_date.is_some() {
        return None;
    }
    let rt = item.run_time_ticks.filter(|t| *t > 0)?;
    let pos = item.user_data.as_ref().and_then(|u| u.playback_position_ticks).unwrap_or(0);
    Some(format::ends_at(now, rt, pos, rate))
}

/// X-117: resolution label.
pub fn resolution_text(s: &MediaStream) -> Option<String> {
    let (w, h) = (s.width.unwrap_or(0), s.height.unwrap_or(0));
    let i = if s.is_interlaced.unwrap_or(false) { "i" } else { "p" };
    Some(if w >= 3800 || h >= 2000 {
        "4K".into()
    } else if w >= 2500 || h >= 1400 {
        format!("1440{i}")
    } else if w >= 1800 || h >= 1000 {
        format!("1080{i}")
    } else if w >= 1200 || h >= 700 {
        format!("720{i}")
    } else if w >= 700 || h >= 400 {
        format!("480{i}")
    } else {
        return None;
    })
}

/// X-118: media stat badges for the first media source.
pub fn media_info_stats(item: &BaseItemDto, c: &Ctx) -> Vec<String> {
    let mut out = Vec::new();
    let Some(src) = item.media_sources.as_ref().and_then(|s| s.first()) else { return out };
    match src.video_type {
        Some(VideoType::Dvd) => out.push("Dvd".to_string()),
        Some(VideoType::BluRay) => out.push("BluRay".to_string()),
        _ => {}
    }
    let streams = src.media_streams.as_deref().unwrap_or_default();
    if let Some(v) = streams.iter().find(|s| s.r#type == Some(MediaStreamType::Video)) {
        if let Some(r) = resolution_text(v) {
            out.push(r);
        }
        if let Some(codec) = v.codec.clone().filter(|c| !c.is_empty()) {
            out.push(codec.to_uppercase());
        }
    }
    let audio = streams
        .iter()
        .find(|s| s.r#type == Some(MediaStreamType::Audio) && s.index == src.default_audio_stream_index)
        .or_else(|| streams.iter().find(|s| s.r#type == Some(MediaStreamType::Audio)));
    if let Some(a) = audio {
        let ch = match a.channels.unwrap_or(0) {
            8 => Some("7.1"),
            7 => Some("6.1"),
            6 => Some("5.1"),
            2 => Some("2.0"),
            _ => None,
        };
        if let Some(ch) = ch {
            out.push(ch.to_string());
        }
        let codec = a.codec.clone().unwrap_or_default().to_lowercase();
        if (codec == "dca" || codec == "dts") && a.profile.is_some() {
            out.push(a.profile.clone().unwrap_or_default());
        } else if !codec.is_empty() {
            out.push(codec.to_uppercase());
        }
    }
    if items::enable_date_added_display(item) {
        if let Some(d) = date(&item.date_created, true) {
            let when = format!("{} {}", local_date_str(d, c.locale), local_time_str(d, c.locale));
            out.push((c.tr_args)("AddedOnValue", &[&when]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_run(f: impl FnOnce(&Ctx)) {
        let tr = |k: &str| k.to_string();
        let tr_args = |k: &str, a: &[&str]| format!("{k}({})", a.join(","));
        let gi = |_k: &str| true;
        let c = Ctx {
            tr: &tr,
            tr_args: &tr_args,
            locale: "en-us",
            now: DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z").unwrap().with_timezone(&Utc),
            guide_indicator: &gi,
        };
        f(&c)
    }

    #[test]
    fn movie_line_order() {
        ctx_run(|c| {
            let m = BaseItemDto {
                r#type: Some(K::Movie),
                media_type: Some(MediaType::Video),
                production_year: Some(2024),
                run_time_ticks: Some(125 * 60 * 10_000_000),
                official_rating: Some("PG-13".into()),
                community_rating: Some(7.44),
                critic_rating: Some(55.0),
                has_subtitles: Some(true),
                ..Default::default()
            };
            let chips = primary(&m, Options::default(), c);
            assert_eq!(chips[0], Chip::Text("2024".into()));
            assert_eq!(chips[1], Chip::Text("2h 5m".into()));
            assert_eq!(chips[2], Chip::OfficialRating("PG-13".into()));
            assert_eq!(chips[3], Chip::Star("7.4".into()));
            assert_eq!(chips[4], Chip::ClosedCaptions);
            assert_eq!(chips[5], Chip::Critic { value: 55, fresh: false });
            assert!(matches!(chips[6], Chip::EndsAt(_)));
            assert_eq!(chips.len(), 7);
            let d = primary(&m, Options::details(), c);
            assert!(!d.contains(&Chip::ClosedCaptions));
            // X-116 side column: no year, ratings or ends-at.
            let side = primary(&m, Options::list_side(), c);
            assert_eq!(side, vec![Chip::Text("2h 5m".into()), Chip::Star("7.4".into()), Chip::ClosedCaptions]);
        });
    }

    #[test]
    fn recordings_show_date_only() {
        ctx_run(|c| {
            let r = BaseItemDto { r#type: Some(K::Recording), start_date: Some("2026-06-01T12:00:00Z".into()), ..Default::default() };
            assert_eq!(primary(&r, Options::default(), c).len(), 1);
        });
    }

    #[test]
    fn series_years() {
        ctx_run(|c| {
            let mut s = BaseItemDto { r#type: Some(K::Series), production_year: Some(2010), status: Some("Continuing".into()), ..Default::default() };
            assert_eq!(primary(&s, Options::default(), c), vec![Chip::Text("SeriesYearToPresent(2010)".into())]);
            s.status = Some("Ended".into());
            s.end_date = Some("2015-05-01T00:00:00Z".into());
            assert_eq!(primary(&s, Options::default(), c), vec![Chip::Text("2010 - 2015".into())]);
        });
    }

    #[test]
    fn resolution_and_stats() {
        let v = |w, h, i| MediaStream { width: Some(w), height: Some(h), is_interlaced: Some(i), ..Default::default() };
        assert_eq!(resolution_text(&v(3840, 1600, false)).as_deref(), Some("4K"));
        assert_eq!(resolution_text(&v(1920, 1080, true)).as_deref(), Some("1080i"));
        assert_eq!(resolution_text(&v(640, 360, false)), None);
    }

    #[test]
    fn album_track_count() {
        ctx_run(|c| {
            let a = BaseItemDto { r#type: Some(K::MusicAlbum), child_count: Some(12), run_time_ticks: Some(45 * 60 * 10_000_000), ..Default::default() };
            assert_eq!(primary(&a, Options::default(), c), vec![Chip::Text("TrackCount(12)".into()), Chip::Text("45m".into())]);
        });
    }
}
