//! Card builder (LIB-173…LIB-200): items + options → card models for rows and grids.
//!
//! Pure: it produces [`CardModel`]s; the interface draws them and loads their pictures
//! (`pictures.rs`).

use chrono::{DateTime, Utc};
use jellyfin_api::Client;
use jellyfin_api::generated::api::GetItemImageParams;
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, BaseItemPerson, ChapterInfo, ImageType, MediaStreamType, MediaType};

use crate::text::format;
use super::images::{self, CardImageOptions, CardShape};
use super::items;

/// `preferThumb` (`'auto'` resolves to true when the final shape is a backdrop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferThumb {
    #[default]
    No,
    Yes,
    Auto,
}

/// The card options the web card builder takes, restricted to what native cards render.
#[derive(Debug, Clone)]
pub struct CardOptions {
    pub shape: CardShape,
    /// Shape used by auto shapes when no aspect data exists.
    pub default_shape: Option<CardShape>,
    pub prefer_thumb: PreferThumb,
    pub inherit_thumb: bool,
    pub prefer_parent_poster: bool,
    pub prefer_banner: bool,
    pub prefer_disc: bool,
    pub prefer_logo: bool,
    pub show_title: bool,
    pub show_parent_title: bool,
    pub show_year: bool,
    pub show_runtime: bool,
    pub show_air_time: bool,
    pub show_air_date_time: bool,
    pub show_air_end_time: bool,
    pub show_channel_name: bool,
    pub show_premiere_date: bool,
    pub show_item_counts: bool,
    pub show_song_count: bool,
    pub show_child_count_indicator: bool,
    pub show_unplayed_indicator: bool,
    pub show_series_timer_time: bool,
    pub show_series_timer_channel: bool,
    pub lines: usize,
    pub center_text: bool,
    pub overlay_text: bool,
    pub overlay_play_button: bool,
    pub overlay_more_button: bool,
    pub cover_image: bool,
    pub card_layout: bool,
    /// `context` attribute (home, movies, tvshows, …).
    pub context: Option<String>,
    /// Card width in logical px, for the image request size.
    pub width: f64,
    pub scale_factor: f64,
}

impl Default for CardOptions {
    fn default() -> Self {
        CardOptions {
            shape: CardShape::Auto,
            default_shape: None,
            prefer_thumb: PreferThumb::No,
            inherit_thumb: true,
            prefer_parent_poster: false,
            prefer_banner: false,
            prefer_disc: false,
            prefer_logo: false,
            show_title: true,
            show_parent_title: false,
            show_year: false,
            show_runtime: false,
            show_air_time: false,
            show_air_date_time: false,
            show_air_end_time: false,
            show_channel_name: false,
            show_premiere_date: false,
            show_item_counts: false,
            show_song_count: false,
            show_child_count_indicator: false,
            show_unplayed_indicator: true,
            show_series_timer_time: false,
            show_series_timer_channel: false,
            lines: 2,
            center_text: true,
            overlay_text: false,
            overlay_play_button: false,
            overlay_more_button: false,
            cover_image: false,
            card_layout: false,
            context: None,
            width: 200.0,
            scale_factor: 1.0,
        }
    }
}

/// One rendered card.
#[derive(Clone, PartialEq, Default)]
pub struct CardModel {
    pub id: String,
    pub kind: String,
    /// Text lines under (or over) the image, padded to `lines`.
    pub lines: Vec<String>,
    pub image_url: Option<String>,
    pub blurhash: Option<String>,
    pub cover: bool,
    /// Width / height of the card image area.
    pub aspect: f32,
    /// Material icon for the no-image placeholder, or for the faint padder icon.
    pub icon: String,
    /// 1..=5 default background colour index (LIB-180).
    pub color_index: u8,
    /// Display name drawn when there is neither image nor icon.
    pub fallback_text: String,
    pub played: bool,
    /// Unplayed count / child count badge text ("" = none).
    pub badge: String,
    /// 0..1 resume or live progress, negative when none.
    pub progress: f32,
    pub recording: bool,
    pub favorite: bool,
    pub can_play: bool,
    pub can_mark_played: bool,
    pub can_rate: bool,
    /// Multiple versions (LIB-194): count, 0 = none.
    pub versions: i32,
    /// "Missing"/"Unaired" (LIB-192).
    pub missing: String,
    /// Type indicator icon (LIB-192), "" = none.
    pub type_icon: String,
}

/// What tells it from others. The address of its image is shown without its token.
impl std::fmt::Debug for CardModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CardModel")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("lines", &self.lines)
            .field("image_url", &self.image_url.as_deref().map(jellyfin_api::without_secrets))
            .finish_non_exhaustive()
    }
}

/// Resolve auto shapes from the items' aspect ratios (LIB-174).
pub fn resolve_shape(items: &[BaseItemDto], o: &CardOptions) -> (CardShape, bool) {
    let auto = matches!(o.shape, CardShape::Auto | CardShape::AutoHome | CardShape::AutoOverflow | CardShape::AutoVertical);
    if !auto {
        return (o.shape, o.cover_image);
    }
    let overflow = o.shape == CardShape::AutoOverflow;
    let Some(aspect) = images::primary_aspect_ratio(items) else {
        return (o.default_shape.unwrap_or(if overflow { CardShape::OverflowSquare } else { CardShape::Square }), o.cover_image);
    };
    if aspect >= 3.0 {
        (CardShape::Banner, true)
    } else if aspect >= 1.33 {
        (if overflow { CardShape::OverflowBackdrop } else { CardShape::Backdrop }, o.cover_image)
    } else if aspect > 0.8 {
        (if overflow { CardShape::OverflowSquare } else { CardShape::Square }, o.cover_image)
    } else {
        (if overflow { CardShape::OverflowPortrait } else { CardShape::Portrait }, o.cover_image)
    }
}

fn is_music(item: &BaseItemDto) -> bool {
    matches!(item.r#type, Some(K::MusicAlbum | K::Audio | K::MusicVideo))
}

/// Year line (LIB-183).
pub fn year_text(item: &BaseItemDto, locale: &str, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<String> {
    let y = item.production_year?;
    if item.r#type == Some(K::Series) {
        if item.status.as_deref() == Some("Continuing") {
            return Some(tr_args("SeriesYearToPresent", &[&format::format_year(y, locale)]));
        }
        if let Some(end) = item.end_date.as_deref().and_then(|s| s.get(0..4)).and_then(|s| s.parse::<i32>().ok())
            && end != y {
                return Some(format!("{} - {}", format::format_year(y, locale), format::format_year(end, locale)));
            }
    }
    Some(format::format_year(y, locale))
}

/// Text lines (LIB-182, subset of footer lines that cards render natively).
fn text_lines(item: &BaseItemDto, o: &CardOptions, force_name: bool, locale: &str, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Vec<String> {
    let mut lines = Vec::new();
    let k = item.r#type.clone().unwrap_or(K::Unknown);
    if o.show_parent_title && !is_music(item) {
        let parent = match k {
            K::Episode | K::Season => item.series_name.clone(),
            K::Program | K::Recording => item.name.clone(),
            _ => item.series_name.clone().or_else(|| item.album.clone()).or_else(|| item.album_artist.clone()),
        };
        lines.push(parent.unwrap_or_default());
    }
    let always_title = matches!(k, K::PhotoAlbum | K::Folder);
    if o.show_title || always_title || force_name {
        let special = |n: &str| tr_args("ValueSpecialEpisodeName", &[n]);
        let include_parent = !o.show_parent_title;
        let name = if k == K::Program && o.show_parent_title {
            item.episode_title.clone().unwrap_or_default()
        } else {
            items::display_name(item, true, include_parent, &special)
        };
        lines.push(name);
    }
    if o.show_parent_title && is_music(item) {
        let artists = item
            .album_artists
            .as_ref()
            .map(|a| a.iter().filter_map(|x| x.name.clone()).collect::<Vec<_>>().join(" / "))
            .filter(|s| !s.is_empty())
            .or_else(|| item.album_artist.clone())
            .unwrap_or_default();
        lines.push(artists);
    }
    if o.show_item_counts
        && let Some(t) = item_counts_text(item, tr_args) {
            lines.push(t);
        }
    if o.show_song_count && k == K::MusicAlbum
        && let Some(n) = item.child_count.or(item.song_count) {
            lines.push(tr_args(if n == 1 { "ValueOneSong" } else { "ValueSongCount" }, &[&n.to_string()]));
        }
    if o.show_premiere_date {
        // `{ weekday: 'long', month: 'long', day: 'numeric' }`, e.g. "Monday, December 14".
        let d = item.premiere_date.as_deref().and_then(|s| format::parse_iso8601(s, false, format::local_offset_now()));
        lines.push(d.map(|d| long_day(d.with_timezone(&format::local_offset_now()).date_naive())).unwrap_or_default());
    }
    if o.show_year
        && let Some(y) = year_text(item, locale, tr_args) {
            lines.push(y);
        }
    if o.show_runtime
        && let Some(t) = item.run_time_ticks.filter(|t| *t > 0) {
            lines.push(format::display_duration(t));
        }
    if o.show_air_time
        && let Some(s) = item.start_date.as_deref() {
            let start = format::display_time_iso(s, locale);
            let mut t = if o.show_air_date_time {
                // `{ weekday: 'short', month: 'short', day: 'numeric' }`, e.g. "Mon, Dec 14".
                let d = format::parse_iso8601(s, true, format::local_offset_now())
                    .map(|d| d.with_timezone(&format::local_offset_now()).date_naive().format("%a, %b %-d").to_string())
                    .unwrap_or_default();
                format!("{d} {start}")
            } else {
                start
            };
            if o.show_air_end_time
                && let Some(e) = item.end_date.as_deref() {
                    t = format!("{t} - {}", format::display_time_iso(e, locale));
                }
            lines.push(t);
        }
    if o.show_channel_name
        && let Some(c) = item.channel_name.clone() {
            lines.push(c);
        }
    if k == K::TvChannel
        && let Some(p) = item.current_program.as_ref() {
            let mut t = p.name.clone().unwrap_or_default();
            if let Some(s) = p.start_date.as_deref() {
                t = format!("{t} {}", format::display_time_iso(s, locale));
            }
            lines.push(t);
        }
    // Series timers (`library::query::series_timer_item`): "Anytime" / "All channels".
    if o.show_series_timer_time {
        lines.push(match item.start_date.as_deref() {
            Some(s) => format::display_time_iso(s, locale),
            None => tr_args("Anytime", &[]),
        });
    }
    if o.show_series_timer_channel {
        lines.push(match (&item.channel_id, item.channel_name.as_deref().filter(|n| !n.is_empty())) {
            (None, _) => tr_args("AllChannels", &[]),
            (Some(_), Some(n)) => n.to_string(),
            (Some(_), None) => tr_args("OneChannel", &[]),
        });
    }
    // Person roles come from BaseItemPerson (people cards, LIB-202), built by the details page.
    lines
}

/// The long premiere date of cards (English string table: "Monday, December 14").
pub fn long_day(d: chrono::NaiveDate) -> String {
    d.format("%A, %B %-d").to_string()
}

/// Item counts line (LIB-184).
pub fn item_counts_text(item: &BaseItemDto, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<String> {
    let k = item.r#type.clone().unwrap_or(K::Unknown);
    let mut parts = Vec::new();
    let mut add = |n: Option<i32>, one: &str, many: &str| {
        if let Some(n) = n.filter(|n| *n > 0) {
            parts.push(if n == 1 { tr_args(one, &[]) } else { tr_args(many, &[&n.to_string()]) });
        }
    };
    match k {
        K::Playlist => {
            let mins = item.run_time_ticks.map(|t| (t / format::TICKS_PER_MINUTE) as i32);
            add(mins.map(|m| m.max(1)), "ValueOneMinute", "ValueMinutes");
        }
        K::Genre | K::Studio => {
            add(item.movie_count, "ValueOneMovie", "ValueMovieCount");
            add(item.series_count, "ValueOneSeries", "ValueSeriesCount");
            add(item.episode_count, "ValueOneEpisode", "ValueEpisodeCount");
        }
        K::MusicGenre | K::MusicArtist => {
            add(item.album_count, "ValueOneAlbum", "ValueAlbumCount");
            add(item.song_count, "ValueOneSong", "ValueSongCount");
            add(item.music_video_count, "ValueOneMusicVideo", "ValueMusicVideoCount");
        }
        K::Series => add(item.recursive_item_count, "ValueOneEpisode", "ValueEpisodeCount"),
        _ => {}
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Build the card for one item.
#[allow(clippy::too_many_arguments)]
pub fn build(
    api: &Client,
    item: &BaseItemDto,
    shape: CardShape,
    cover: bool,
    o: &CardOptions,
    locale: &str,
    now: DateTime<Utc>,
    tr_args: &dyn Fn(&str, &[&str]) -> String,
) -> CardModel {
    let prefer_thumb = match o.prefer_thumb {
        PreferThumb::Yes => true,
        PreferThumb::No => false,
        PreferThumb::Auto => matches!(shape, CardShape::Backdrop | CardShape::OverflowBackdrop),
    };
    let aspect = shape.aspect().unwrap_or(1.0);
    let img = images::card_image(
        api,
        item,
        &CardImageOptions {
            width: Some(o.width),
            scale_factor: o.scale_factor,
            shape: Some(shape),
            prefer_thumb,
            prefer_banner: o.prefer_banner,
            prefer_disc: o.prefer_disc,
            prefer_logo: o.prefer_logo,
            prefer_parent_poster: o.prefer_parent_poster,
            inherit_thumb: Some(o.inherit_thumb),
            show_title: Some(o.show_title),
            primary_image: None,
        },
    );
    let mut lines = text_lines(item, o, img.force_name, locale, tr_args);
    lines.extend(extra_type_line(item, tr_args));
    if !o.overlay_text {
        while lines.len() < o.lines {
            lines.push(String::new());
        }
    }
    let collection = item.collection_type.as_ref().map(|c| c.as_str().to_string());
    let icon = if item.collection_type.is_some() || item.r#type == Some(K::CollectionFolder) {
        images::library_icon(collection.as_deref()).to_string()
    } else {
        images::item_type_icon(item.r#type.as_ref(), None).unwrap_or("").to_string()
    };
    let special = |n: &str| tr_args("ValueSpecialEpisodeName", &[n]);
    let ud = item.user_data.as_ref();
    let can_mark = items::can_mark_played(item);
    let badge = if o.show_child_count_indicator {
        item.child_count.filter(|c| *c > 1).map(|c| if c >= 100 { "99+".to_string() } else { c.to_string() }).unwrap_or_default()
    } else if o.show_unplayed_indicator {
        items::unplayed_badge(item)
    } else {
        String::new()
    };
    let progress = items::resume_progress(item).or_else(|| items::time_progress(item, now)).unwrap_or(-1.0);
    let type_icon = match (&item.media_type, &item.r#type) {
        (_, Some(K::PhotoAlbum)) => "photo_album",
        (_, Some(K::Photo)) => "photo",
        _ => "",
    };
    CardModel {
        id: item.id.clone().unwrap_or_default(),
        kind: item.r#type.as_ref().map(|k| k.as_str().to_string()).unwrap_or_default(),
        lines,
        image_url: img.url,
        blurhash: img.blurhash,
        cover: cover || img.cover_image,
        aspect: aspect as f32,
        icon,
        color_index: images::default_color_index(item.name.as_deref()),
        fallback_text: items::display_name(item, true, true, &special),
        played: badge.is_empty() && items::show_played_indicator(item),
        badge,
        progress,
        recording: item.timer_id.is_some(),
        favorite: ud.and_then(|u| u.is_favorite).unwrap_or(false),
        can_play: items::can_play(item, now),
        can_mark_played: can_mark,
        can_rate: items::can_rate(item),
        versions: item.media_source_count.filter(|c| *c > 1).unwrap_or(0),
        missing: items::missing_indicator(item, now).unwrap_or("").to_string(),
        type_icon: type_icon.to_string(),
    }
}

/// Build all cards with a shared resolved shape.
pub fn build_all(
    api: &Client,
    items: &[BaseItemDto],
    o: &CardOptions,
    locale: &str,
    now: DateTime<Utc>,
    tr_args: &dyn Fn(&str, &[&str]) -> String,
) -> (CardShape, Vec<CardModel>) {
    let (shape, cover) = resolve_shape(items, o);
    let cards = items.iter().map(|i| build(api, i, shape, cover, o, locale, now, tr_args)).collect();
    (shape, cards)
}

/// Whether the item is a video for overlay-play defaults (LIB-191).
pub fn default_overlay_play(item: &BaseItemDto) -> bool {
    item.media_type == Some(MediaType::Video)
}

/// What kind of extra it is: "Behind the scenes" (LIB-182).
fn extra_type_line(item: &BaseItemDto, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<String> {
    let kind = item.extra_type.as_ref()?.as_str();
    (kind != "Unknown").then(|| tr_args(kind, &[]))
}

/// What the keyboard finds an item by: the first three characters of its sort name (LIB-199).
pub fn prefix(item: &BaseItemDto) -> String {
    let s = item.sort_name.as_deref().filter(|s| !s.is_empty()).or(item.name.as_deref()).unwrap_or("");
    s.chars().take(3).collect::<String>().to_uppercase()
}

/// "as Neo" for who plays someone, else what they did (LIB-202).
pub fn person_role_label(kind: &str, role: Option<&str>, tr_args: &dyn Fn(&str, &[&str]) -> String) -> String {
    let role = role.filter(|r| !r.is_empty());
    match role {
        Some(r) if matches!(kind, "Actor" | "GuestStar") => tr_args("PersonRole", &[r]),
        Some(r) if !r.eq_ignore_ascii_case(kind) => tr_args(r, &[]),
        _ => tr_args(kind, &[]),
    }
}

/// The card of a person of the cast with `line` below the name (LIB-202).
pub fn person_card(api: &Client, p: &BaseItemPerson, line: String, width: f64, scale: f64) -> CardModel {
    let name = p.name.clone().unwrap_or_default();
    let picture = |(tag, id): (&String, &String)| {
        let params = GetItemImageParams {
            fill_width: Some((width * scale).ceil() as i32),
            fill_height: Some((width / images::ASPECT_PORTRAIT * scale).ceil() as i32),
            quality: Some(images::CARD_IMAGE_QUALITY),
            tag: Some(tag.clone()),
            ..Default::default()
        };
        api.get_item_image_url(id, &ImageType::Primary, &params)
    };
    let hash = |tag: &String| Some(p.image_blur_hashes.as_ref()?.get("Primary")?.get(tag)?.as_str()?.to_owned());
    CardModel {
        id: p.id.clone().unwrap_or_default(),
        kind: "Person".into(),
        lines: vec![name.clone(), line],
        image_url: p.primary_image_tag.as_ref().zip(p.id.as_ref()).map(picture),
        blurhash: p.primary_image_tag.as_ref().and_then(hash),
        cover: true,
        aspect: images::ASPECT_PORTRAIT as f32,
        icon: "person".into(),
        color_index: images::default_color_index(p.name.as_deref()),
        fallback_text: name,
        progress: -1.0,
        ..Default::default()
    }
}

/// The card of a chapter: its name and when it starts (LIB-203, ITEM-077). Square for a video
/// that is not wide.
pub fn chapter_card(api: &Client, item: &BaseItemDto, index: usize, chapter: &ChapterInfo, width: f64, scale: f64, locale: &str) -> CardModel {
    let item_id = item.id.as_deref().unwrap_or_default();
    let video = item.media_streams.iter().flatten().find(|s| s.r#type == Some(MediaStreamType::Video));
    let narrow = video.and_then(|v| Some(f64::from(v.width?) / f64::from(v.height.filter(|h| *h > 0)?))).is_some_and(|a| a <= 1.2);
    let shape = if narrow { CardShape::Square } else { CardShape::Backdrop };
    let start = chapter.start_position_ticks.unwrap_or(0);
    let picture = |tag: &str| images::chapter_image_url(api, item_id, index as i32, tag, Some((width * scale).ceil() as u32));
    CardModel {
        id: format!("{item_id}#{index}"),
        kind: "Chapter".into(),
        lines: vec![chapter.name.clone().unwrap_or_default(), format::display_running_time(start, locale)],
        image_url: chapter.image_tag.as_deref().filter(|t| !t.is_empty()).map(picture),
        cover: true,
        aspect: shape.aspect().unwrap_or(1.0) as f32,
        icon: "local_movies".into(),
        progress: -1.0,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::DeviceInfo;
    use jellyfin_api::models::{MediaStream, UserItemDataDto};

    fn api() -> Client {
        let c = Client::new(DeviceInfo { client: "J".into(), device: "d".into(), device_id: "i".into(), version: "1".into() }).unwrap();
        c.set_base_url(jellyfin_api::normalize_address("http://s").unwrap());
        c
    }
    fn tr_args(k: &str, a: &[&str]) -> String {
        format!("{k}({})", a.join(","))
    }
    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn debug_shows_no_token() {
        let c = CardModel { id: "e1".into(), image_url: Some("http://s/Items/e1/Images/Primary?tag=p&ApiKey=tok".into()), ..Default::default() };
        let shown = format!("{c:?}");
        assert!(shown.contains("e1") && shown.contains("tag=p") && !shown.contains("ApiKey=tok"), "{shown}");
    }

    #[test]
    fn auto_shape_from_aspect() {
        let mk = |a| BaseItemDto { primary_image_aspect_ratio: Some(a), ..Default::default() };
        let o = CardOptions { shape: CardShape::AutoOverflow, ..Default::default() };
        assert_eq!(resolve_shape(&[mk(0.667), mk(0.68)], &o).0, CardShape::OverflowPortrait);
        assert_eq!(resolve_shape(&[mk(1.78)], &o).0, CardShape::OverflowBackdrop);
        assert_eq!(resolve_shape(&[mk(5.4)], &CardOptions::default()), (CardShape::Banner, true));
        assert_eq!(resolve_shape(&[], &o).0, CardShape::OverflowSquare);
    }

    #[test]
    fn episode_card_lines_and_indicators() {
        let ep = BaseItemDto {
            id: Some("e1".into()),
            r#type: Some(K::Episode),
            media_type: Some(MediaType::Video),
            name: Some("Pilot".into()),
            series_name: Some("Show".into()),
            index_number: Some(1),
            parent_index_number: Some(1),
            user_data: Some(UserItemDataDto { played_percentage: Some(40.0), ..Default::default() }),
            ..Default::default()
        };
        let o = CardOptions { shape: CardShape::OverflowBackdrop, show_parent_title: true, ..Default::default() };
        let c = build(&api(), &ep, CardShape::OverflowBackdrop, false, &o, "en-us", now(), &tr_args);
        assert_eq!(c.lines, vec!["Show".to_string(), "1. Pilot".to_string()]);
        assert!((c.progress - 0.4).abs() < 1e-6);
        assert!(!c.played);
        assert!((c.aspect - 16.0 / 9.0).abs() < 1e-3);
    }

    #[test]
    fn series_timer_lines() {
        let tr = |k: &str, _a: &[&str]| k.to_string();
        let o = CardOptions { show_title: true, show_series_timer_time: true, show_series_timer_channel: true, lines: 3, ..Default::default() };
        let t = |any_time: bool, any_channel: bool, channel: Option<&str>| {
            let dto = jellyfin_api::models::SeriesTimerInfoDto {
                name: Some("News".into()),
                record_any_time: Some(any_time),
                record_any_channel: Some(any_channel),
                start_date: Some("2026-12-14T20:00:00Z".into()),
                channel_id: Some("c".into()),
                channel_name: channel.map(Into::into),
                ..Default::default()
            };
            text_lines(&items::series_timer_item(&dto), &o, false, "en-US", &tr)
        };
        let any = t(true, true, Some("BBC"));
        assert_eq!(any[1..], ["Anytime".to_string(), "AllChannels".into()]);
        let one = t(true, false, None);
        assert_eq!(one[2], "OneChannel");
        let named = t(false, false, Some("BBC"));
        assert_ne!(named[1], "Anytime");
        assert_eq!(named[2], "BBC");
    }

    #[test]
    fn premiere_line() {
        let tr = |k: &str, _a: &[&str]| k.to_string();
        let item = BaseItemDto {
            r#type: Some(K::Video),
            name: Some("Making of".into()),
            premiere_date: Some("2026-12-14T00:00:00Z".into()),
            ..Default::default()
        };
        let o = CardOptions { show_title: true, show_premiere_date: true, ..Default::default() };
        let lines = text_lines(&item, &o, false, "en-US", &tr);
        assert_eq!(lines, vec!["Making of".to_string(), "Monday, December 14".into()]);
        assert_eq!(long_day(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()), "Thursday, January 1");
    }

    #[test]
    fn lines_are_padded_and_counts_rendered() {
        let s = BaseItemDto {
            r#type: Some(K::Series),
            name: Some("X".into()),
            production_year: Some(2001),
            status: Some("Ended".into()),
            end_date: Some("2004-01-01T00:00:00Z".into()),
            recursive_item_count: Some(40),
            ..Default::default()
        };
        let o = CardOptions { show_year: true, show_item_counts: true, lines: 4, ..Default::default() };
        let c = build(&api(), &s, CardShape::Portrait, false, &o, "en-us", now(), &tr_args);
        assert_eq!(c.lines, vec!["X", "ValueEpisodeCount(40)", "2001 - 2004", ""]);
    }

    #[test]
    fn people_and_chapters() {
        let tr = |k: &str, a: &[&str]| format!("{k}({})", a.join(","));
        assert_eq!(person_role_label("Actor", Some("Neo"), &tr), "PersonRole(Neo)");
        assert_eq!(person_role_label("Director", Some("director"), &tr), "Director()");
        assert_eq!(person_role_label("Writer", Some("Novel"), &tr), "Novel()");
        let api = api();
        let person = BaseItemPerson { id: Some("p".into()), name: Some("Alex".into()), primary_image_tag: Some("t".into()), ..Default::default() };
        let card = person_card(&api, &person, "as Neo".into(), 150.0, 1.0);
        assert_eq!(card.lines, vec!["Alex", "as Neo"]);
        assert!(card.image_url.unwrap().contains("/Items/p/Images/Primary"));
        let chapter = ChapterInfo { name: Some("Start".into()), start_position_ticks: Some(600_000_000), ..Default::default() };
        let square = MediaStream { r#type: Some(MediaStreamType::Video), width: Some(480), height: Some(480), ..Default::default() };
        let film = BaseItemDto { id: Some("i".into()), media_streams: Some(vec![square]), ..Default::default() };
        let card = chapter_card(&api, &film, 2, &chapter, 300.0, 1.0, "en-us");
        assert_eq!((card.id.as_str(), card.lines[1].as_str(), card.aspect), ("i#2", "1:00", 1.0));
        assert_eq!(prefix(&BaseItemDto { sort_name: Some("matrix".into()), name: Some("The Matrix".into()), ..Default::default() }), "MAT");
    }
}
