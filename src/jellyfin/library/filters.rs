//! Filters of a library's tabs (LIB-072…LIB-081) and of a list (LIB-158).

use jellyfin_api::generated::api::GetItemsParams;
use jellyfin_api::models::{ItemFilter, SeriesStatus, VideoType};

use super::settings::{EpisodeFilter, FeatureFilter, Filters, VideoBasicFilter, ViewSettings, toggle_in};
use crate::jellyfin::route::LibraryTab;
use crate::jellyfin::rows::Title;

/// `VIDEO_PERSON_KINDS`.
pub const VIDEO_PERSON_KINDS: [&str; 6] = ["Actor", "Director", "Writer", "Producer", "GuestStar", "Unknown"];

/// A modern filter popover section (accordion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Status,
    SeriesStatus,
    EpisodesStatus,
    Features,
    VideoType,
    Genres,
    ParentalRatings,
    Tags,
    Years,
    Studios,
    AudioLanguages,
    SubtitleLanguages,
    Credits,
}

impl Section {
    pub const ALL: [Section; 13] = [
        Section::Status,
        Section::SeriesStatus,
        Section::EpisodesStatus,
        Section::Features,
        Section::VideoType,
        Section::Genres,
        Section::ParentalRatings,
        Section::Tags,
        Section::Years,
        Section::Studios,
        Section::AudioLanguages,
        Section::SubtitleLanguages,
        Section::Credits,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Section::Status => "status",
            Section::SeriesStatus => "seriesstatus",
            Section::EpisodesStatus => "episodesstatus",
            Section::Features => "features",
            Section::VideoType => "videotype",
            Section::Genres => "genres",
            Section::ParentalRatings => "ratings",
            Section::Tags => "tags",
            Section::Years => "years",
            Section::Studios => "studios",
            Section::AudioLanguages => "audiolanguages",
            Section::SubtitleLanguages => "subtitlelanguages",
            Section::Credits => "credits",
        }
    }

    pub fn from_id(id: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.id() == id)
    }

    /// Accordion title key.
    pub fn title(self) -> &'static str {
        match self {
            Section::Status => "Filters",
            Section::SeriesStatus => "HeaderSeriesStatus",
            Section::EpisodesStatus => "HeaderEpisodesStatus",
            Section::Features => "Features",
            Section::VideoType => "HeaderVideoType",
            Section::Genres => "Genres",
            Section::ParentalRatings => "HeaderParentalRatings",
            Section::Tags => "Tags",
            Section::Years => "HeaderYears",
            Section::Studios => "Studios",
            Section::AudioLanguages => "AudioLanguages",
            Section::SubtitleLanguages => "SubtitleLanguages",
            Section::Credits => "Credits",
        }
    }
}

/// Dynamic option lists of the filter popover (`/Items/Filters`, `/Items/Filters2`, `/Studios`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilterData {
    pub genres: Vec<String>,
    pub official_ratings: Vec<String>,
    pub tags: Vec<String>,
    pub years: Vec<i32>,
    /// (id, name)
    pub studios: Vec<(String, String)>,
    /// (value, label)
    pub audio_languages: Vec<(String, String)>,
    pub subtitle_languages: Vec<(String, String)>,
}

/// Whether the option lists are fetched at all (not without a parent or for live TV).
pub fn fetch_filter_data(parent_id: Option<&str>) -> bool {
    parent_id.is_some_and(|p| !p.is_empty() && p != "livetv")
}

fn has_lists(v: LibraryTab) -> bool {
    use LibraryTab as T;
    matches!(
        v,
        T::Movies
            | T::Series
            | T::Albums
            | T::AlbumArtists
            | T::Artists
            | T::Songs
            | T::Episodes
            | T::Books
            | T::Folders
            | T::MusicVideos
            | T::Videos
            | T::Collections
            | T::Playlists
            | T::Mixed
    )
}

/// Visible sections for a view (LIB-072…LIB-080), given the loaded option lists.
pub fn visible_sections(view: LibraryTab, data: &FilterData) -> Vec<Section> {
    use LibraryTab as T;
    let mut v = vec![Section::Status];
    if view == T::Series {
        v.push(Section::SeriesStatus);
    }
    if view == T::Episodes {
        v.push(Section::EpisodesStatus);
    }
    let video = matches!(view, T::Movies | T::Series | T::Episodes);
    if video {
        v.push(Section::Features);
        v.push(Section::VideoType);
    }
    if has_lists(view) {
        if !data.genres.is_empty() {
            v.push(Section::Genres);
        }
        if !data.official_ratings.is_empty() {
            v.push(Section::ParentalRatings);
        }
        if !data.tags.is_empty() {
            v.push(Section::Tags);
        }
        if !data.years.is_empty() {
            v.push(Section::Years);
        }
    }
    if matches!(view, T::Movies | T::Series | T::Books | T::Albums | T::AlbumArtists | T::Artists | T::Songs)
        && !data.studios.is_empty()
    {
        v.push(Section::Studios);
    }
    if matches!(view, T::Movies | T::Series | T::Episodes | T::Mixed) {
        if !data.audio_languages.is_empty() {
            v.push(Section::AudioLanguages);
        }
        if !data.subtitle_languages.is_empty() {
            v.push(Section::SubtitleLanguages);
        }
    }
    if view == T::Persons {
        v.push(Section::Credits);
    }
    v
}

/// One checkbox of a section.
#[derive(Debug, Clone, PartialEq)]
pub struct FilterOption {
    pub value: String,
    pub text: Title,
    pub checked: bool,
}

/// With a text of this program.
fn key(value: &str, key: &'static str, checked: bool) -> FilterOption {
    FilterOption { value: value.into(), text: Title::Key(key), checked }
}

/// With a name that is the same in every language.
fn opt(value: &str, name: &str, checked: bool) -> FilterOption {
    FilterOption { value: value.into(), text: Title::Text(name.into()), checked }
}

/// Status options visible for a view (LIB-072).
pub fn visible_status(view: LibraryTab) -> Vec<ItemFilter> {
    use LibraryTab as T;
    if matches!(
        view,
        T::Albums | T::Artists | T::AlbumArtists | T::Songs | T::Channels | T::PhotoAlbums | T::Authors | T::Persons | T::Photos | T::Studios
    ) {
        vec![ItemFilter::IsFavorite]
    } else {
        vec![ItemFilter::IsPlayed, ItemFilter::IsUnplayed, ItemFilter::IsFavorite, ItemFilter::IsResumable]
    }
}

fn status_label(view: LibraryTab, f: &ItemFilter) -> &'static str {
    match f {
        ItemFilter::IsPlayed => "Played",
        ItemFilter::IsUnplayed => "Unplayed",
        ItemFilter::IsFavorite => "Favorite",
        ItemFilter::IsResumable if view == LibraryTab::Books => "ContinueReading",
        _ => "ContinueWatching",
    }
}

fn item_filter_id(f: &ItemFilter) -> &'static str {
    match f {
        ItemFilter::IsPlayed => "IsPlayed",
        ItemFilter::IsUnplayed => "IsUnplayed",
        ItemFilter::IsFavorite => "IsFavorite",
        ItemFilter::IsResumable => "IsResumable",
        ItemFilter::IsFolder => "IsFolder",
        ItemFilter::IsNotFolder => "IsNotFolder",
        _ => "IsLiked",
    }
}

fn item_filter_from(id: &str) -> Option<ItemFilter> {
    Some(match id {
        "IsPlayed" => ItemFilter::IsPlayed,
        "IsUnplayed" | "IsUnPlayed" => ItemFilter::IsUnplayed,
        "IsFavorite" => ItemFilter::IsFavorite,
        "IsResumable" => ItemFilter::IsResumable,
        "IsFolder" => ItemFilter::IsFolder,
        "IsNotFolder" => ItemFilter::IsNotFolder,
        _ => return None,
    })
}

const FEATURES: [(FeatureFilter, &str, &str); 5] = [
    (FeatureFilter::HasSubtitles, "HasSubtitles", "Subtitles"),
    (FeatureFilter::HasTrailer, "HasTrailer", "Trailers"),
    (FeatureFilter::HasSpecialFeature, "HasSpecialFeature", "Extras"),
    (FeatureFilter::HasThemeSong, "HasThemeSong", "ThemeSongs"),
    (FeatureFilter::HasThemeVideo, "HasThemeVideo", "ThemeVideos"),
];

const BASIC: [(VideoBasicFilter, &str, &str); 4] = [
    (VideoBasicFilter::IsSd, "IsSD", "SD"),
    (VideoBasicFilter::IsHd, "IsHD", "HD"),
    (VideoBasicFilter::Is4K, "Is4K", "4K"),
    (VideoBasicFilter::Is3D, "Is3D", "3D"),
];

const VIDEO_TYPES: [(VideoType, &str, &str); 3] =
    [(VideoType::Dvd, "Dvd", "DVD"), (VideoType::BluRay, "BluRay", "Blu-ray"), (VideoType::Iso, "Iso", "ISO")];

const EPISODES: [(EpisodeFilter, &str, &str); 3] = [
    (EpisodeFilter::ParentIndexNumber, "ParentIndexNumber", "OptionSpecialEpisode"),
    (EpisodeFilter::IsMissing, "IsMissing", "OptionMissingEpisode"),
    (EpisodeFilter::IsUnaired, "IsUnaired", "OptionUnairedEpisode"),
];

const SERIES: [(SeriesStatus, &str); 3] =
    [(SeriesStatus::Continuing, "Continuing"), (SeriesStatus::Ended, "Ended"), (SeriesStatus::Unreleased, "Unreleased")];

fn has<T: PartialEq>(l: &Option<Vec<T>>, v: &T) -> bool {
    l.as_ref().is_some_and(|l| l.contains(v))
}

/// The checkboxes of a section with their current state.
pub fn section_options(view: LibraryTab, section: Section, f: &Filters, data: &FilterData) -> Vec<FilterOption> {
    match section {
        Section::Status => visible_status(view)
            .iter()
            .map(|s| key(item_filter_id(s), status_label(view, s), has(&f.status, s)))
            .collect(),
        Section::SeriesStatus => SERIES.iter().map(|(s, l)| key(l, l, has(&f.series_status, s))).collect(),
        Section::EpisodesStatus => EPISODES.iter().map(|(e, id, l)| key(id, l, has(&f.episode_filter, e))).collect(),
        Section::Features => FEATURES.iter().map(|(x, id, l)| key(id, l, has(&f.features, x))).collect(),
        Section::VideoType => {
            let mut v: Vec<FilterOption> =
                BASIC.iter().map(|(x, id, l)| opt(id, l, has(&f.video_basic_filter, x))).collect();
            v.extend(VIDEO_TYPES.iter().map(|(x, id, l)| opt(id, l, has(&f.video_types, x))));
            v
        }
        Section::Genres => data.genres.iter().map(|g| opt(g, g, has(&f.genres, g))).collect(),
        Section::ParentalRatings => {
            data.official_ratings.iter().map(|g| opt(g, g, has(&f.official_ratings, g))).collect()
        }
        Section::Tags => data.tags.iter().map(|g| opt(g, g, has(&f.tags, g))).collect(),
        Section::Years => data.years.iter().map(|y| opt(&y.to_string(), &y.to_string(), has(&f.years, y))).collect(),
        Section::Studios => data.studios.iter().map(|(id, n)| opt(id, n, has(&f.studio_ids, id))).collect(),
        Section::AudioLanguages => {
            data.audio_languages.iter().map(|(v, n)| opt(v, n, has(&f.audio_languages, v))).collect()
        }
        Section::SubtitleLanguages => {
            data.subtitle_languages.iter().map(|(v, n)| opt(v, n, has(&f.subtitle_languages, v))).collect()
        }
        Section::Credits => {
            let selected: Vec<String> =
                f.person_kinds.clone().unwrap_or_else(|| VIDEO_PERSON_KINDS.iter().map(|s| s.to_string()).collect());
            VIDEO_PERSON_KINDS.iter().map(|k| key(k, k, selected.iter().any(|s| s == k))).collect()
        }
    }
}

/// Toggle one checkbox; resets StartIndex and stores `None` for emptied lists (LIB-072…LIB-080).
pub fn toggle(settings: &mut ViewSettings, section: Section, value: &str) {
    let mut f = settings.filters();
    match section {
        Section::Status => {
            let Some(v) = item_filter_from(value) else { return };
            let existing = f.status.clone().unwrap_or_default();
            let exclusive = match v {
                ItemFilter::IsPlayed => Some(ItemFilter::IsUnplayed),
                ItemFilter::IsUnplayed => Some(ItemFilter::IsPlayed),
                _ => None,
            };
            let updated: Vec<ItemFilter> = if existing.contains(&v) {
                existing.into_iter().filter(|x| *x != v).collect()
            } else {
                let mut u: Vec<ItemFilter> = existing.into_iter().filter(|x| Some(x) != exclusive.as_ref()).collect();
                u.push(v);
                u
            };
            f.status = (!updated.is_empty()).then_some(updated);
        }
        Section::SeriesStatus => {
            if let Some((s, _)) = SERIES.iter().find(|(_, l)| *l == value) {
                f.series_status = toggle_in(&f.series_status, s.clone());
            }
        }
        Section::EpisodesStatus => {
            if let Some((e, _, _)) = EPISODES.iter().find(|(_, id, _)| *id == value) {
                f.episode_filter = toggle_in(&f.episode_filter, *e);
            }
        }
        Section::Features => {
            if let Some((x, _, _)) = FEATURES.iter().find(|(_, id, _)| *id == value) {
                f.features = toggle_in(&f.features, *x);
            }
        }
        Section::VideoType => {
            if let Some((x, _, _)) = BASIC.iter().find(|(_, id, _)| *id == value) {
                f.video_basic_filter = toggle_in(&f.video_basic_filter, *x);
            } else if let Some((x, _, _)) = VIDEO_TYPES.iter().find(|(_, id, _)| *id == value) {
                f.video_types = toggle_in(&f.video_types, x.clone());
            }
        }
        Section::Genres => f.genres = toggle_in(&f.genres, value.to_string()),
        Section::ParentalRatings => f.official_ratings = toggle_in(&f.official_ratings, value.to_string()),
        Section::Tags => f.tags = toggle_in(&f.tags, value.to_string()),
        Section::Years => {
            if let Ok(y) = value.parse::<i32>() {
                f.years = toggle_in(&f.years, y);
            }
        }
        Section::Studios => f.studio_ids = toggle_in(&f.studio_ids, value.to_string()),
        Section::AudioLanguages => f.audio_languages = toggle_in(&f.audio_languages, value.to_string()),
        Section::SubtitleLanguages => f.subtitle_languages = toggle_in(&f.subtitle_languages, value.to_string()),
        Section::Credits => {
            let selected: Vec<String> =
                f.person_kinds.clone().unwrap_or_else(|| VIDEO_PERSON_KINDS.iter().map(|s| s.to_string()).collect());
            let updated: Vec<String> = if selected.iter().any(|s| s == value) {
                selected.into_iter().filter(|s| s != value).collect()
            } else {
                let mut u = selected;
                u.push(value.to_string());
                u
            };
            f.person_kinds = (updated.len() != VIDEO_PERSON_KINDS.len()).then_some(updated);
        }
    }
    settings.set_filters(f);
}

/// `getFiltersQuery` result (+ `getEpisodeFilter`, `getVideoBasicFilter`, `getFeatureFilters`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilterQuery {
    pub has_subtitles: Option<bool>,
    pub has_trailer: Option<bool>,
    pub has_special_feature: Option<bool>,
    pub has_theme_song: Option<bool>,
    pub has_theme_video: Option<bool>,
    pub parent_index_number: Option<i32>,
    pub is_missing: Option<bool>,
    pub is_unaired: Option<bool>,
    pub is_hd: Option<bool>,
    pub is_4k: Option<bool>,
    pub is_3d: Option<bool>,
    pub series_status: Option<Vec<SeriesStatus>>,
    pub video_types: Option<Vec<VideoType>>,
    pub filters: Option<Vec<ItemFilter>>,
    pub genres: Option<Vec<String>>,
    pub official_ratings: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub years: Option<Vec<i32>>,
    pub studio_ids: Option<Vec<String>>,
    pub audio_languages: Option<Vec<String>>,
    pub subtitle_languages: Option<Vec<String>>,
}

/// `getFiltersQuery(viewType, settings)`.
pub fn filters_query(view: LibraryTab, s: &ViewSettings) -> FilterQuery {
    let f = s.filters();
    let feat = |x: FeatureFilter| has(&f.features, &x).then_some(true);
    let basic = |x: VideoBasicFilter| has(&f.video_basic_filter, &x);
    // HD → true, SD → false; SD wins when both are checked (LIB-076).
    let mut is_hd = None;
    if basic(VideoBasicFilter::IsHd) {
        is_hd = Some(true);
    }
    if basic(VideoBasicFilter::IsSd) {
        is_hd = Some(false);
    }
    // getEpisodeFilter (LIB-074).
    let missing = has(&f.episode_filter, &EpisodeFilter::IsMissing);
    let unaired = has(&f.episode_filter, &EpisodeFilter::IsUnaired);
    let (mut is_missing, mut is_unaired) = (None, None);
    if view == LibraryTab::Episodes {
        if missing {
            is_missing = Some(true);
            if !unaired {
                is_unaired = Some(false);
            }
        } else if unaired {
            is_unaired = Some(true);
        } else {
            is_missing = Some(false);
        }
    }
    FilterQuery {
        has_subtitles: feat(FeatureFilter::HasSubtitles),
        has_trailer: feat(FeatureFilter::HasTrailer),
        has_special_feature: feat(FeatureFilter::HasSpecialFeature),
        has_theme_song: feat(FeatureFilter::HasThemeSong),
        has_theme_video: feat(FeatureFilter::HasThemeVideo),
        parent_index_number: has(&f.episode_filter, &EpisodeFilter::ParentIndexNumber).then_some(0),
        is_missing,
        is_unaired,
        is_hd,
        is_4k: basic(VideoBasicFilter::Is4K).then_some(true),
        is_3d: basic(VideoBasicFilter::Is3D).then_some(true),
        series_status: f.series_status.clone(),
        video_types: f.video_types.clone(),
        filters: f.status.clone(),
        genres: f.genres.clone(),
        official_ratings: f.official_ratings.clone(),
        tags: f.tags.clone(),
        years: f.years.clone(),
        studio_ids: f.studio_ids.clone(),
        audio_languages: f.audio_languages.clone(),
        subtitle_languages: f.subtitle_languages.clone(),
    }
}

impl FilterQuery {
    /// Merge into `/Items` params.
    pub fn apply(&self, p: &mut GetItemsParams) {
        p.has_subtitles = self.has_subtitles;
        p.has_trailer = self.has_trailer;
        p.has_special_feature = self.has_special_feature;
        p.has_theme_song = self.has_theme_song;
        p.has_theme_video = self.has_theme_video;
        p.parent_index_number = self.parent_index_number;
        p.is_missing = self.is_missing;
        p.is_unaired = self.is_unaired;
        p.is_hd = self.is_hd;
        p.is4_k = self.is_4k;
        p.is3_d = self.is_3d;
        p.series_status = self.series_status.clone();
        p.video_types = self.video_types.clone();
        p.filters = self.filters.clone();
        p.genres = self.genres.clone();
        p.official_ratings = self.official_ratings.clone();
        p.tags = self.tags.clone();
        p.years = self.years.clone();
        p.studio_ids = self.studio_ids.clone();
        p.audio_languages = self.audio_languages.clone();
        p.subtitle_languages = self.subtitle_languages.clone();
    }
}

// ---------------------------------------------------------------------------------------------
// Filters of a list: settings `{key}-filter-{Name}` on the server
// ---------------------------------------------------------------------------------------------

/// The comma list `current` with `name` in it or not.
fn toggle_delimited(current: &str, name: &str, on: bool) -> String {
    let mut parts: Vec<&str> = current.split(',').filter(|s| !s.is_empty() && *s != name).collect();
    if on {
        parts.push(name);
    }
    parts.join(",")
}

fn delimited_has(current: &str, name: &str) -> bool {
    current.split(',').any(|s| s == name)
}

/// The list page's filter values (`list.js getFilters`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListFilters {
    pub is_played: bool,
    pub is_unplayed: bool,
    pub is_favorite: bool,
    pub is_resumable: bool,
    pub is_4k: bool,
    pub is_hd: bool,
    pub is_sd: bool,
    pub is_3d: bool,
    /// Comma list (`Bluray,Dvd`).
    pub video_types: String,
    pub series_status: String,
    pub has_subtitles: bool,
    pub has_trailer: bool,
    pub has_special_feature: bool,
    pub has_theme_song: bool,
    pub has_theme_video: bool,
    /// Comma list of genre ids.
    pub genre_ids: String,
}

/// Setting names of [`ListFilters`] fields (`{key}-filter-{Name}`).
pub const LIST_FILTER_NAMES: [&str; 16] = [
    "IsPlayed",
    "IsUnplayed",
    "IsFavorite",
    "IsResumable",
    "Is4K",
    "IsHD",
    "IsSD",
    "Is3D",
    "VideoTypes",
    "SeriesStatus",
    "HasSubtitles",
    "HasTrailer",
    "HasSpecialFeature",
    "HasThemeSong",
    "HasThemeVideo",
    "GenreIds",
];

impl ListFilters {
    /// Build from a lookup of `{key}-filter-{Name}` values.
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        let b = |n: &str| get(n).as_deref() == Some("true");
        let s = |n: &str| get(n).unwrap_or_default();
        ListFilters {
            is_played: b("IsPlayed"),
            is_unplayed: b("IsUnplayed"),
            is_favorite: b("IsFavorite"),
            is_resumable: b("IsResumable"),
            is_4k: b("Is4K"),
            is_hd: b("IsHD"),
            is_sd: b("IsSD"),
            is_3d: b("Is3D"),
            video_types: s("VideoTypes"),
            series_status: s("SeriesStatus"),
            has_subtitles: b("HasSubtitles"),
            has_trailer: b("HasTrailer"),
            has_special_feature: b("HasSpecialFeature"),
            has_theme_song: b("HasThemeSong"),
            has_theme_video: b("HasThemeVideo"),
            genre_ids: s("GenreIds"),
        }
    }

    /// (name, value) pairs to persist.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let b = |v: bool| if v { "true".to_string() } else { String::new() };
        vec![
            ("IsPlayed", b(self.is_played)),
            ("IsUnplayed", b(self.is_unplayed)),
            ("IsFavorite", b(self.is_favorite)),
            ("IsResumable", b(self.is_resumable)),
            ("Is4K", b(self.is_4k)),
            ("IsHD", b(self.is_hd)),
            ("IsSD", b(self.is_sd)),
            ("Is3D", b(self.is_3d)),
            ("VideoTypes", self.video_types.clone()),
            ("SeriesStatus", self.series_status.clone()),
            ("HasSubtitles", b(self.has_subtitles)),
            ("HasTrailer", b(self.has_trailer)),
            ("HasSpecialFeature", b(self.has_special_feature)),
            ("HasThemeSong", b(self.has_theme_song)),
            ("HasThemeVideo", b(self.has_theme_video)),
            ("GenreIds", self.genre_ids.clone()),
        ]
    }

    /// Toggle by check id (`IsPlayed`, `IsHD`, `VideoType:Bluray`, `Genre:<id>`, …).
    pub fn toggle(&mut self, id: &str) {
        let (g, v) = id.split_once(':').unwrap_or((id, ""));
        match g {
            "IsPlayed" => self.is_played = !self.is_played,
            "IsUnplayed" => self.is_unplayed = !self.is_unplayed,
            "IsFavorite" => self.is_favorite = !self.is_favorite,
            "IsResumable" => self.is_resumable = !self.is_resumable,
            "Is4K" => self.is_4k = !self.is_4k,
            "IsHD" => self.is_hd = !self.is_hd,
            "IsSD" => self.is_sd = !self.is_sd,
            "Is3D" => self.is_3d = !self.is_3d,
            "HasSubtitles" => self.has_subtitles = !self.has_subtitles,
            "HasTrailer" => self.has_trailer = !self.has_trailer,
            "HasSpecialFeature" => self.has_special_feature = !self.has_special_feature,
            "HasThemeSong" => self.has_theme_song = !self.has_theme_song,
            "HasThemeVideo" => self.has_theme_video = !self.has_theme_video,
            "VideoType" => {
                let c = !delimited_has(&self.video_types, v);
                self.video_types = toggle_delimited(&self.video_types, v, c);
            }
            "SeriesStatus" => {
                let c = !delimited_has(&self.series_status, v);
                self.series_status = toggle_delimited(&self.series_status, v, c);
            }
            "Genre" => {
                let c = !delimited_has(&self.genre_ids, v);
                self.genre_ids = toggle_delimited(&self.genre_ids, v, c);
            }
            _ => {}
        }
    }

    pub fn checked(&self, id: &str) -> bool {
        let (g, v) = id.split_once(':').unwrap_or((id, ""));
        match g {
            "IsPlayed" => self.is_played,
            "IsUnplayed" => self.is_unplayed,
            "IsFavorite" => self.is_favorite,
            "IsResumable" => self.is_resumable,
            "Is4K" => self.is_4k,
            "IsHD" => self.is_hd,
            "IsSD" => self.is_sd,
            "Is3D" => self.is_3d,
            "HasSubtitles" => self.has_subtitles,
            "HasTrailer" => self.has_trailer,
            "HasSpecialFeature" => self.has_special_feature,
            "HasThemeSong" => self.has_theme_song,
            "HasThemeVideo" => self.has_theme_video,
            "VideoType" => delimited_has(&self.video_types, v),
            "SeriesStatus" => delimited_has(&self.series_status, v),
            "Genre" => delimited_has(&self.genre_ids, v),
            _ => false,
        }
    }

    /// `modifyQueryWithFilters`: apply to params; returns `hasFilters`. Series status is never
    /// applied (web behaviour, LIB-158 note).
    pub fn apply(&self, p: &mut GetItemsParams) -> bool {
        let mut has = false;
        let mut f = Vec::new();
        if self.is_played {
            f.push(ItemFilter::IsPlayed);
        }
        if self.is_unplayed {
            f.push(ItemFilter::IsUnplayed);
        }
        if self.is_favorite {
            f.push(ItemFilter::IsFavorite);
        }
        if self.is_resumable {
            f.push(ItemFilter::IsResumable);
        }
        has |= !f.is_empty();
        p.filters = (!f.is_empty()).then_some(f);
        if !self.video_types.is_empty() {
            has = true;
            let of = |name: &str| match name.to_ascii_lowercase().as_str() {
                "bluray" => Some(VideoType::BluRay),
                "dvd" => Some(VideoType::Dvd),
                "iso" => Some(VideoType::Iso),
                "videofile" => Some(VideoType::VideoFile),
                _ => None,
            };
            let types: Vec<VideoType> = self.video_types.split(',').filter_map(of).collect();
            p.video_types = (!types.is_empty()).then_some(types);
        }
        if !self.genre_ids.is_empty() {
            has = true;
            p.genre_ids = Some(self.genre_ids.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect());
        }
        if self.is_4k {
            p.is4_k = Some(true);
            has = true;
        }
        if self.is_hd {
            p.is_hd = Some(true);
            has = true;
        }
        if self.is_sd {
            p.is_hd = Some(false);
            has = true;
        }
        if self.is_3d {
            p.is3_d = Some(true);
            has = true;
        }
        for (v, slot) in [
            (self.has_subtitles, &mut p.has_subtitles),
            (self.has_trailer, &mut p.has_trailer),
            (self.has_special_feature, &mut p.has_special_feature),
            (self.has_theme_song, &mut p.has_theme_song),
            (self.has_theme_video, &mut p.has_theme_video),
        ] {
            if v {
                *slot = Some(true);
                has = true;
            }
        }
        has
    }

    /// `hasFilters` without building a query.
    pub fn any(&self) -> bool {
        self.apply(&mut GetItemsParams::default())
    }
}

/// Visible filter-menu sections of the list page (LIB-158 `getVisibleFilters`): basic checks,
/// `VideoType`, features, `Genres`. Returns the visible ids.
pub fn list_visible_filters(item_type: Option<&str>, url_is_favorite: bool) -> Vec<&'static str> {
    if item_type == Some("nextup") {
        return Vec::new();
    }
    if item_type == Some("Programs") {
        return vec!["Genres"];
    }
    let mut v = vec!["IsUnplayed", "IsPlayed"];
    if !url_is_favorite {
        v.push("IsFavorite");
    }
    v.extend(["IsResumable", "VideoType", "HasSubtitles", "HasTrailer", "HasSpecialFeature", "HasThemeSong", "HasThemeVideo"]);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> FilterData {
        FilterData { genres: vec!["Drama".into()], studios: vec![("s1".into(), "A24".into())], ..Default::default() }
    }

    #[test]
    fn visibility_rules() {
        let v = visible_sections(LibraryTab::Movies, &data());
        assert_eq!(v, vec![Section::Status, Section::Features, Section::VideoType, Section::Genres, Section::Studios]);
        assert_eq!(visible_sections(LibraryTab::Series, &FilterData::default())[1], Section::SeriesStatus);
        assert!(visible_sections(LibraryTab::Persons, &data()).contains(&Section::Credits));
        assert!(!visible_sections(LibraryTab::Persons, &data()).contains(&Section::Genres));
        assert_eq!(visible_status(LibraryTab::Albums), vec![ItemFilter::IsFavorite]);
        let books = section_options(LibraryTab::Books, Section::Status, &Filters::default(), &data());
        assert_eq!(books[3].text, Title::Key("ContinueReading"));
        assert!(!fetch_filter_data(Some("livetv")) && !fetch_filter_data(None) && fetch_filter_data(Some("x")));
    }

    #[test]
    fn played_unplayed_exclusive_and_credits() {
        let mut s = ViewSettings::defaults(LibraryTab::Movies);
        s.start_index = 50;
        toggle(&mut s, Section::Status, "IsPlayed");
        assert_eq!(s.start_index, 0);
        toggle(&mut s, Section::Status, "IsUnplayed");
        assert_eq!(s.filters().status, Some(vec![ItemFilter::IsUnplayed]));
        toggle(&mut s, Section::Status, "IsUnplayed");
        assert!(s.filters.is_none());
        let mut p = ViewSettings::defaults(LibraryTab::Persons);
        toggle(&mut p, Section::Credits, "Writer");
        assert_eq!(p.filters().person_kinds.unwrap().len(), 5);
        toggle(&mut p, Section::Credits, "Writer");
        assert!(p.filters.is_none(), "all re-checked reverts to undefined");
    }

    #[test]
    fn query_mapping() {
        let mut s = ViewSettings::defaults(LibraryTab::Episodes);
        let q = filters_query(LibraryTab::Episodes, &s);
        assert_eq!((q.is_missing, q.is_unaired), (Some(false), None));
        toggle(&mut s, Section::EpisodesStatus, "IsMissing");
        let q = filters_query(LibraryTab::Episodes, &s);
        assert_eq!((q.is_missing, q.is_unaired), (Some(true), Some(false)));
        toggle(&mut s, Section::EpisodesStatus, "IsUnaired");
        let q = filters_query(LibraryTab::Episodes, &s);
        assert_eq!((q.is_missing, q.is_unaired), (Some(true), None));
        toggle(&mut s, Section::EpisodesStatus, "IsMissing");
        toggle(&mut s, Section::EpisodesStatus, "ParentIndexNumber");
        let q = filters_query(LibraryTab::Episodes, &s);
        assert_eq!((q.is_missing, q.is_unaired, q.parent_index_number), (None, Some(true), Some(0)));
        // Not episodes: no isMissing.
        assert_eq!(filters_query(LibraryTab::Movies, &ViewSettings::defaults(LibraryTab::Movies)).is_missing, None);
        let mut m = ViewSettings::defaults(LibraryTab::Movies);
        toggle(&mut m, Section::VideoType, "IsHD");
        toggle(&mut m, Section::VideoType, "IsSD");
        toggle(&mut m, Section::VideoType, "BluRay");
        toggle(&mut m, Section::Features, "HasTrailer");
        let q = filters_query(LibraryTab::Movies, &m);
        assert_eq!(q.is_hd, Some(false), "SD wins");
        assert_eq!(q.video_types, Some(vec![VideoType::BluRay]));
        assert_eq!(q.has_trailer, Some(true));
        assert_eq!(q.has_subtitles, None);
        let mut p = GetItemsParams::default();
        q.apply(&mut p);
        assert_eq!(p.is_hd, Some(false));
    }

    #[test]
    fn list_page_filters() {
        let mut f = ListFilters::default();
        assert!(!f.any());
        f.toggle("IsSD");
        f.toggle("VideoType:Bluray");
        f.toggle("Genre:g1");
        f.toggle("SeriesStatus:Ended");
        let mut p = GetItemsParams::default();
        assert!(f.apply(&mut p));
        assert_eq!(p.is_hd, Some(false));
        assert_eq!(p.video_types, Some(vec![VideoType::BluRay]));
        assert_eq!(p.genre_ids, Some(vec!["g1".to_string()]));
        assert_eq!(p.series_status, None);
        let pairs = f.to_pairs();
        let back = ListFilters::load(|n| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.clone()));
        assert_eq!(back, f);
        assert!(list_visible_filters(Some("nextup"), false).is_empty());
        assert_eq!(list_visible_filters(Some("Programs"), false), vec!["Genres"]);
        assert!(!list_visible_filters(None, true).contains(&"IsFavorite"));
    }
}
