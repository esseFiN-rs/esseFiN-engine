//! The tabs made of rows: Suggestions (LIB-101…LIB-109), Genres (LIB-110…LIB-112) and
//! Upcoming (LIB-113…LIB-115).

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use jellyfin_api::Client;
use jellyfin_api::generated::api::{
    GetGenresParams, GetItemsParams, GetLatestMediaParams, GetMovieRecommendationsParams, GetNextUpParams, GetResumeItemsParams,
    GetUpcomingEpisodesParams,
};
use jellyfin_api::models::{
    BaseItemDto, BaseItemKind as K, ImageType, ItemFields, ItemFilter, ItemSortBy, RecommendationDto, RecommendationType, SortOrder,
};

use super::views::SectionType;
use crate::jellyfin::rows::{CardAction, Title};
use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::route::{ListQuery, Route};

/// How a section loads its items.
#[derive(Debug, Clone, PartialEq)]
pub enum Api {
    Resume,
    Latest,
    NextUp,
    /// `/Items` played items sorted by this field, descending.
    PlayedBy(ItemSortBy),
}

/// A modern suggestions section definition (`utils/sections.ts`).
#[derive(Debug, Clone)]
pub struct SectionSpec {
    pub kind: SectionType,
    pub title: &'static str,
    pub api: Api,
    pub include: Vec<K>,
    /// `itemTypes` for the "see all" list link (`nextup` = Next Up list).
    pub link_types: &'static str,
    pub card: CardOptions,
    pub action: CardAction,
}

/// Settings captured for section loading.
#[derive(Debug, Clone, Copy, Default)]
pub struct SectionSettings {
    pub use_episode_images: bool,
    pub enable_rewatching: bool,
}

fn base_card() -> CardOptions {
    // SectionContainer: showTitle, centerText, no cardLayout, no overlayText (LIB-102).
    CardOptions { show_title: true, center_text: true, card_layout: false, overlay_text: false, ..Default::default() }
}

/// The spec of a section type.
pub fn spec(kind: SectionType, s: SectionSettings) -> SectionSpec {
    use SectionType as T;
    let inherit = !s.use_episode_images;
    let mk = |title, api, include: &[K], link_types, card: CardOptions, action| SectionSpec {
        kind,
        title,
        api,
        include: include.to_vec(),
        link_types,
        card,
        action,
    };
    let c = base_card();
    match kind {
        T::ContinueWatchingMixed => mk(
            "HeaderContinueWatching",
            Api::Resume,
            &[K::Movie, K::Series],
            "Movie,Series",
            CardOptions { overlay_play_button: true, prefer_thumb: PreferThumb::Yes, shape: CardShape::OverflowBackdrop, show_year: true, ..c },
            CardAction::Link,
        ),
        T::ContinueWatchingMovies => mk(
            "HeaderContinueWatching",
            Api::Resume,
            &[K::Movie],
            "Movie",
            CardOptions { overlay_play_button: true, prefer_thumb: PreferThumb::Yes, shape: CardShape::OverflowBackdrop, show_year: true, ..c },
            CardAction::Link,
        ),
        T::ContinueReading => mk(
            "HeaderContinueReading",
            Api::Resume,
            &[K::Book],
            "Book",
            CardOptions { overlay_play_button: true, shape: CardShape::OverflowPortrait, ..c },
            CardAction::Link,
        ),
        T::LatestBooks => mk(
            "HeaderLatestBooks",
            Api::Latest,
            &[K::AudioBook, K::Book],
            "Book",
            CardOptions { overlay_play_button: true, shape: CardShape::OverflowPortrait, ..c },
            CardAction::Link,
        ),
        T::LatestMixed => mk(
            "HeaderLatestMedia",
            Api::Latest,
            &[K::Movie, K::Series],
            "Movie,Series",
            CardOptions { overlay_play_button: true, shape: CardShape::OverflowPortrait, show_year: true, ..c },
            CardAction::Link,
        ),
        T::LatestMovies => mk(
            "HeaderLatestMovies",
            Api::Latest,
            &[K::Movie],
            "Movie",
            CardOptions { overlay_play_button: true, shape: CardShape::OverflowPortrait, show_year: true, ..c },
            CardAction::Link,
        ),
        T::ContinueWatchingEpisode => mk(
            "HeaderContinueWatching",
            Api::Resume,
            &[K::Episode],
            "Episode",
            CardOptions {
                overlay_play_button: true,
                shape: CardShape::OverflowBackdrop,
                prefer_thumb: PreferThumb::Yes,
                inherit_thumb: inherit,
                show_year: true,
                ..c
            },
            CardAction::Link,
        ),
        T::LatestEpisode => mk(
            "HeaderLatestEpisodes",
            Api::Latest,
            &[K::Episode],
            "Episode",
            CardOptions {
                overlay_play_button: true,
                shape: CardShape::OverflowBackdrop,
                prefer_thumb: PreferThumb::Yes,
                show_year: true,
                show_parent_title: true,
                show_unplayed_indicator: false,
                show_child_count_indicator: true,
                lines: 2,
                ..c
            },
            CardAction::Link,
        ),
        T::NextUp => mk(
            "NextUp",
            Api::NextUp,
            &[],
            "nextup",
            CardOptions {
                overlay_play_button: true,
                shape: CardShape::OverflowBackdrop,
                prefer_thumb: PreferThumb::Yes,
                inherit_thumb: inherit,
                show_parent_title: true,
                ..c
            },
            CardAction::Link,
        ),
        T::LatestMusic => mk(
            "HeaderLatestMusic",
            Api::Latest,
            &[K::Audio],
            "Audio",
            CardOptions {
                show_unplayed_indicator: false,
                shape: CardShape::OverflowSquare,
                show_parent_title: true,
                overlay_play_button: true,
                cover_image: true,
                ..c
            },
            CardAction::Link,
        ),
        T::RecentlyPlayedMusic | T::FrequentlyPlayedMusic => mk(
            if kind == T::RecentlyPlayedMusic { "HeaderRecentlyPlayed" } else { "HeaderFrequentlyPlayed" },
            Api::PlayedBy(if kind == T::RecentlyPlayedMusic { ItemSortBy::DatePlayed } else { ItemSortBy::PlayCount }),
            &[K::Audio],
            "Audio",
            CardOptions {
                show_unplayed_indicator: false,
                shape: CardShape::OverflowSquare,
                show_parent_title: true,
                overlay_more_button: true,
                cover_image: true,
                ..c
            },
            CardAction::InstantMix,
        ),
        T::LatestMusicVideos => mk(
            "HeaderLatestMusicVideos",
            Api::Latest,
            &[K::MusicVideo],
            "Video",
            CardOptions {
                show_unplayed_indicator: false,
                shape: CardShape::OverflowBackdrop,
                show_parent_title: true,
                overlay_play_button: true,
                cover_image: true,
                ..c
            },
            CardAction::Link,
        ),
        T::RecentlyPlayedMusicVideos | T::FrequentlyPlayedMusicVideos => mk(
            if kind == T::RecentlyPlayedMusicVideos { "HeaderRecentlyPlayed" } else { "HeaderFrequentlyPlayed" },
            Api::PlayedBy(if kind == T::RecentlyPlayedMusicVideos { ItemSortBy::DatePlayed } else { ItemSortBy::PlayCount }),
            &[K::MusicVideo],
            "Video",
            CardOptions {
                show_unplayed_indicator: false,
                shape: CardShape::OverflowBackdrop,
                show_parent_title: true,
                overlay_more_button: true,
                cover_image: true,
                ..c
            },
            CardAction::Link,
        ),
    }
}

/// Title link of a section row: `list?type={itemTypes}&parentId={lib}` only with more than 5
/// items; Next Up links to `list?type=nextup` (LIB-102, LIB-107).
pub fn section_link(spec: &SectionSpec, parent_id: Option<&str>, server_id: Option<&str>, count: usize) -> Option<Route> {
    if spec.link_types == "nextup" {
        return Some(Route::List(ListQuery { item_type: Some("nextup".into()), server_id: server_id.map(str::to_string), ..Default::default() }));
    }
    (count > 5).then(|| {
        Route::List(ListQuery {
            item_type: Some(spec.link_types.to_string()),
            parent_id: parent_id.map(str::to_string),
            server_id: server_id.map(str::to_string),
            ..Default::default()
        })
    })
}

fn imgs(t: &[ImageType]) -> Option<Vec<ImageType>> {
    Some(t.to_vec())
}

/// Load a section's items (LIB-103…LIB-108).
pub async fn load_section(api: &Client, user_id: &str, parent_id: Option<&str>, spec: &SectionSpec, s: SectionSettings) -> jellyfin_api::Result<Vec<BaseItemDto>> {
    let uid = Some(user_id.to_string());
    let parent = parent_id.map(str::to_string);
    let fields = Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::MediaSourceCount, ItemFields::CanDelete, ItemFields::CanDownload]);
    let include = (!spec.include.is_empty()).then(|| spec.include.clone());
    Ok(match &spec.api {
        Api::Resume => api
            .get_resume_items(&GetResumeItemsParams {
                user_id: uid,
                parent_id: parent,
                include_item_types: include,
                fields,
                image_type_limit: Some(1),
                enable_image_types: imgs(&[ImageType::Primary, ImageType::Thumb, ImageType::Backdrop]),
                enable_total_record_count: Some(false),
                ..Default::default()
            })
            .await?
            .items
            .unwrap_or_default(),
        Api::Latest => {
            api.get_latest_media(&GetLatestMediaParams {
                user_id: uid,
                parent_id: parent,
                include_item_types: include,
                fields,
                image_type_limit: Some(1),
                enable_image_types: imgs(&[ImageType::Primary, ImageType::Thumb]),
                ..Default::default()
            })
            .await?
        }
        Api::NextUp => api
            .get_next_up(&GetNextUpParams {
                user_id: uid,
                limit: Some(25),
                fields,
                parent_id: parent,
                image_type_limit: Some(1),
                enable_image_types: imgs(&[ImageType::Primary, ImageType::Thumb, ImageType::Backdrop]),
                enable_total_record_count: Some(false),
                enable_rewatching: Some(s.enable_rewatching),
                ..Default::default()
            })
            .await?
            .items
            .unwrap_or_default(),
        Api::PlayedBy(sort) => api
            .get_items(&GetItemsParams {
                user_id: uid,
                parent_id: parent,
                recursive: Some(true),
                limit: Some(25),
                enable_total_record_count: Some(false),
                sort_by: Some(vec![sort.clone()]),
                sort_order: Some(vec![SortOrder::Descending]),
                include_item_types: include,
                filters: Some(vec![ItemFilter::IsPlayed]),
                fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]),
                image_type_limit: Some(1),
                enable_image_types: imgs(&[ImageType::Primary, ImageType::Backdrop, ImageType::Thumb]),
                ..Default::default()
            })
            .await?
            .items
            .unwrap_or_default(),
    })
}

/// Recommendation row title (LIB-109).
pub fn recommendation_title(r: &RecommendationDto) -> Title {
    let name = r.baseline_item_name.clone().unwrap_or_default();
    let key = match r.recommendation_type {
        Some(RecommendationType::SimilarToRecentlyPlayed) => "RecommendationBecauseYouWatched",
        Some(RecommendationType::SimilarToLikedItem) => "RecommendationBecauseYouLike",
        Some(RecommendationType::HasDirectorFromRecentlyPlayed | RecommendationType::HasLikedDirector) => "RecommendationDirectedBy",
        Some(RecommendationType::HasActorFromRecentlyPlayed | RecommendationType::HasLikedActor) => "RecommendationStarring",
        _ => return Title::Text(name),
    };
    Title::KeyArgs(key, vec![name])
}

/// Movie recommendation card options (LIB-109).
pub fn recommendation_card() -> CardOptions {
    CardOptions { shape: CardShape::OverflowPortrait, show_year: true, overlay_play_button: true, ..base_card() }
}

/// `/Movies/Recommendations` (modern: categoryLimit 6, itemLimit 20).
pub async fn load_recommendations(api: &Client, user_id: &str, parent_id: Option<&str>, item_limit: i32) -> jellyfin_api::Result<Vec<RecommendationDto>> {
    api.get_movie_recommendations(&GetMovieRecommendationsParams {
        user_id: Some(user_id.to_string()),
        parent_id: parent_id.map(str::to_string),
        fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::MediaSourceCount, ItemFields::CanDelete, ItemFields::CanDownload]),
        category_limit: Some(6),
        item_limit: Some(item_limit),
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Genres (LIB-110…LIB-112)
// ---------------------------------------------------------------------------------------------

/// Genres page size (modern).
pub const GENRES_PAGE: i32 = 10;

/// `/Genres` page request.
pub fn genres_params(user_id: &str, parent_id: Option<&str>, item_types: &[K], alphabet: Option<&str>, start: i32) -> GetGenresParams {
    let (starts, less) = super::query::alpha_query(alphabet);
    GetGenresParams {
        user_id: Some(user_id.to_string()),
        include_item_types: Some(item_types.to_vec()),
        parent_id: parent_id.map(str::to_string),
        sort_by: Some(vec![ItemSortBy::SortName]),
        sort_order: Some(vec![SortOrder::Ascending]),
        name_less_than: less,
        name_starts_with: starts,
        enable_total_record_count: Some(false),
        start_index: Some(start),
        limit: Some(GENRES_PAGE),
        ..Default::default()
    }
}

/// End of the infinite genre list: a page shorter than the page size.
pub fn genres_done(page_len: usize) -> bool {
    page_len < GENRES_PAGE as usize
}

/// Items of one genre row (LIB-111).
pub fn genre_items_params(user_id: &str, parent_id: Option<&str>, item_types: &[K], genre_id: &str, limit: i32) -> GetItemsParams {
    GetItemsParams {
        user_id: Some(user_id.to_string()),
        sort_by: Some(vec![ItemSortBy::Random]),
        sort_order: Some(vec![SortOrder::Ascending]),
        include_item_types: Some(item_types.to_vec()),
        recursive: Some(true),
        fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::MediaSourceCount, ItemFields::CanDelete, ItemFields::CanDownload]),
        image_type_limit: Some(1),
        enable_image_types: Some(vec![ImageType::Primary]),
        limit: Some(limit),
        genre_ids: Some(vec![genre_id.to_string()]),
        enable_total_record_count: Some(false),
        parent_id: parent_id.map(str::to_string),
        ..Default::default()
    }
}

/// Card options of a genre row (LIB-111): music → square + parent title, else portrait + year.
pub fn genre_card(music: bool) -> CardOptions {
    if music {
        CardOptions { shape: CardShape::OverflowSquare, show_parent_title: true, overlay_play_button: true, ..base_card() }
    } else {
        CardOptions { shape: CardShape::OverflowPortrait, show_year: true, overlay_play_button: true, ..base_card() }
    }
}

/// Genre row title link (LIB-111).
pub fn genre_link(genre: &BaseItemDto, parent_id: Option<&str>) -> Route {
    let id = genre.id.clone().unwrap_or_default();
    let server = genre.server_id.clone();
    if genre.r#type == Some(K::MusicGenre) {
        crate::jellyfin::route::music_genre_route(id, server, parent_id.map(str::to_string))
    } else {
        crate::jellyfin::route::genre_route(id, server, None, parent_id.map(str::to_string))
    }
}

// ---------------------------------------------------------------------------------------------
// Upcoming (LIB-113…LIB-115)
// ---------------------------------------------------------------------------------------------

/// Upcoming page size (modern infinite scroll).
pub const UPCOMING_PAGE: i32 = 25;

pub fn upcoming_params(user_id: &str, parent_id: Option<&str>, start: i32, limit: i32) -> GetUpcomingEpisodesParams {
    GetUpcomingEpisodesParams {
        user_id: Some(user_id.to_string()),
        parent_id: parent_id.map(str::to_string),
        fields: Some(vec![ItemFields::AirTime]),
        image_type_limit: Some(1),
        enable_image_types: Some(vec![ImageType::Primary, ImageType::Backdrop, ImageType::Thumb]),
        start_index: Some(start),
        limit: Some(limit),
        ..Default::default()
    }
}

/// Card options of the upcoming groups (LIB-114).
pub fn upcoming_card() -> CardOptions {
    CardOptions {
        shape: CardShape::OverflowBackdrop,
        prefer_thumb: PreferThumb::Yes,
        show_title: true,
        show_parent_title: true,
        overlay_more_button: false,
        center_text: true,
        lines: 2,
        ..Default::default()
    }
}

/// `weekday: 'long', month: 'short', day: 'numeric'` (e.g. "Tuesday, Dec 16").
pub fn long_day(date: NaiveDate) -> String {
    date.format("%A, %b %-d").to_string()
}

/// Group episodes by local premiere date (LIB-114).
pub fn group_upcoming(items: &[BaseItemDto], today: NaiveDate, yesterday_text: &str) -> Vec<(String, Vec<BaseItemDto>)> {
    let mut groups: Vec<(String, Vec<BaseItemDto>)> = Vec::new();
    let local = crate::text::format::local_offset_now();
    for item in items {
        let text = item
            .premiere_date
            .as_deref()
            .and_then(|s| crate::text::format::parse_iso8601(s, true, local))
            .map(|d: DateTime<Utc>| {
                let day = d.with_timezone(&local).date_naive();
                if today.pred_opt() == Some(day) { yesterday_text.to_string() } else { long_day(day) }
            })
            .unwrap_or_default();
        match groups.last_mut() {
            Some((name, v)) if *name == text => v.push(item.clone()),
            _ => groups.push((text, vec![item.clone()])),
        }
    }
    groups
}

/// Today's local date.
pub fn today() -> NaiveDate {
    let now = chrono::Local::now();
    NaiveDate::from_ymd_opt(now.year(), now.month(), now.day()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_specs() {
        let s = spec(SectionType::RecentlyPlayedMusic, SectionSettings::default());
        assert_eq!(s.api, Api::PlayedBy(ItemSortBy::DatePlayed));
        assert_eq!(s.action, CardAction::InstantMix);
        assert!(s.card.overlay_more_button && !s.card.show_unplayed_indicator);
        let e = spec(SectionType::ContinueWatchingEpisode, SectionSettings { use_episode_images: true, ..Default::default() });
        assert!(!e.card.inherit_thumb);
        let l = spec(SectionType::LatestEpisode, SectionSettings::default());
        assert!(l.card.show_child_count_indicator && !l.card.show_unplayed_indicator);
        assert_eq!(spec(SectionType::LatestBooks, SectionSettings::default()).include, vec![K::AudioBook, K::Book]);
    }

    #[test]
    fn links() {
        let s = spec(SectionType::LatestMovies, SectionSettings::default());
        assert!(section_link(&s, Some("p"), None, 5).is_none());
        let Some(Route::List(q)) = section_link(&s, Some("p"), Some("srv"), 6) else { panic!() };
        assert_eq!((q.item_type.as_deref(), q.parent_id.as_deref()), (Some("Movie"), Some("p")));
        let n = spec(SectionType::NextUp, SectionSettings::default());
        let Some(Route::List(q)) = section_link(&n, Some("p"), None, 1) else { panic!() };
        assert_eq!(q.item_type.as_deref(), Some("nextup"));
    }

    #[test]
    fn recommendation_titles() {
        let r = RecommendationDto {
            recommendation_type: Some(RecommendationType::HasLikedDirector),
            baseline_item_name: Some("Nolan".into()),
            ..Default::default()
        };
        assert_eq!(recommendation_title(&r), Title::KeyArgs("RecommendationDirectedBy", vec!["Nolan".into()]));
    }

    #[test]
    fn genres_paging() {
        let p = genres_params("u", Some("l"), &[K::Movie], Some("#"), 20);
        assert_eq!((p.limit, p.start_index, p.name_less_than.as_deref()), (Some(10), Some(20), Some("A")));
        assert!(genres_done(9) && !genres_done(10));
        let g = BaseItemDto { id: Some("g".into()), r#type: Some(K::MusicGenre), ..Default::default() };
        let Route::List(q) = genre_link(&g, Some("lib")) else { panic!() };
        assert_eq!((q.music_genre_id.as_deref(), q.parent_id.as_deref()), (Some("g"), Some("lib")));
        let gi = genre_items_params("u", None, &[K::Movie], "g", 25);
        assert_eq!(gi.sort_by, Some(vec![ItemSortBy::Random]));
    }

    #[test]
    fn upcoming_grouping_keeps_last_group() {
        let mk = |id: &str, d: &str| BaseItemDto { id: Some(id.into()), premiere_date: Some(d.into()), ..Default::default() };
        let items = vec![mk("1", "2026-12-15T12:00:00Z"), mk("2", "2026-12-15T13:00:00Z"), mk("3", "2026-12-17T12:00:00Z")];
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let g = group_upcoming(&items, today, "Yesterday");
        assert_eq!(g.len(), 2, "last group kept");
        assert_eq!(g[0].0, "Yesterday");
        assert_eq!(g[0].1.len(), 2);
        assert_eq!(g[1].0, "Thursday, Dec 17");
    }
}
