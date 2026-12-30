//! Modern per-view settings (LIB-091…LIB-095, `utils/settings.ts`, `types/library.ts`).
//!
//! Stored as JSON under `"{viewType} - {libraryId}"` in the per-user local settings (LIB-W07),
//! with the web field names so the values are recognisable and stable.

use jellyfin_api::models::{ImageType, ItemFilter, ItemSortBy, SeriesStatus, SortOrder, VideoType};
use serde::{Deserialize, Serialize};

use crate::jellyfin::route::LibraryTab;

/// `FeatureFilters`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FeatureFilter {
    HasSubtitles,
    HasTrailer,
    HasSpecialFeature,
    HasThemeSong,
    HasThemeVideo,
}

/// `EpisodeFilter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EpisodeFilter {
    ParentIndexNumber,
    IsMissing,
    IsUnaired,
}

/// `VideoBasicFilter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoBasicFilter {
    #[serde(rename = "IsSD")]
    IsSd,
    #[serde(rename = "IsHD")]
    IsHd,
    #[serde(rename = "Is4K")]
    Is4K,
    #[serde(rename = "Is3D")]
    Is3D,
}

/// `ViewMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    #[serde(rename = "grid")]
    Grid,
    #[serde(rename = "list")]
    List,
}

/// `Filters` (every list is `None` when empty, LIB-E intro).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Filters {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<FeatureFilter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official_ratings: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_filter: Option<Vec<EpisodeFilter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<ItemFilter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_status: Option<Vec<SeriesStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person_kinds: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_basic_filter: Option<Vec<VideoBasicFilter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_types: Option<Vec<VideoType>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub years: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_languages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_languages: Option<Vec<String>>,
}

impl Filters {
    /// `Object.values(Filters).some(f => !!f)`.
    pub fn any(&self) -> bool {
        self.features.is_some()
            || self.genres.is_some()
            || self.official_ratings.is_some()
            || self.episode_filter.is_some()
            || self.status.is_some()
            || self.series_status.is_some()
            || self.studio_ids.is_some()
            || self.tags.is_some()
            || self.person_kinds.is_some()
            || self.video_basic_filter.is_some()
            || self.video_types.is_some()
            || self.years.is_some()
            || self.audio_languages.is_some()
            || self.subtitle_languages.is_some()
    }

    pub fn has_status(&self, f: &ItemFilter) -> bool {
        self.status.as_ref().is_some_and(|s| s.contains(f))
    }
}

/// `LibraryViewSettings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ViewSettings {
    pub sort_by: Vec<ItemSortBy>,
    pub sort_order: SortOrder,
    pub start_index: i32,
    pub card_layout: bool,
    pub image_type: ImageType,
    pub view_mode: ViewMode,
    pub show_title: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_year: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<Filters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alphabet: Option<String>,
}

/// `getDefaultSortBy`.
pub fn default_sort_by(view: LibraryTab) -> Vec<ItemSortBy> {
    if view == LibraryTab::Episodes { vec![ItemSortBy::SeriesSortName] } else { vec![ItemSortBy::SortName] }
}

impl ViewSettings {
    /// `getDefaultLibraryViewSettings`.
    pub fn defaults(view: LibraryTab) -> Self {
        ViewSettings {
            show_title: true,
            show_year: Some(true),
            view_mode: if view == LibraryTab::Songs { ViewMode::List } else { ViewMode::Grid },
            image_type: if view == LibraryTab::Studios { ImageType::Thumb } else { ImageType::Primary },
            card_layout: false,
            sort_by: default_sort_by(view),
            sort_order: SortOrder::Ascending,
            start_index: 0,
            filters: None,
            alphabet: None,
        }
    }

    /// Parse stored JSON, falling back to the defaults.
    pub fn parse(view: LibraryTab, json: Option<&str>) -> Self {
        json.and_then(|j| serde_json::from_str::<ViewSettings>(j).ok()).unwrap_or_else(|| Self::defaults(view))
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn filters(&self) -> Filters {
        self.filters.clone().unwrap_or_default()
    }

    /// Any filter (excluding the alphabet) is set: the filter button dot (LIB-068).
    pub fn has_filter_options(&self) -> bool {
        self.filters.as_ref().is_some_and(Filters::any)
    }

    /// Alphabet or filters set: "Reset filters" is shown and Play All uses the filtered path
    /// (LIB-062, LIB-063).
    pub fn has_filters(&self) -> bool {
        self.alphabet.as_deref().is_some_and(|a| !a.is_empty()) || self.has_filter_options()
    }

    /// "Reset filters" (LIB-062).
    pub fn reset_filters(&mut self) {
        self.start_index = 0;
        self.alphabet = None;
        self.filters = None;
    }

    /// Store a modified filter set; an all-empty set becomes `None`.
    pub fn set_filters(&mut self, f: Filters) {
        self.start_index = 0;
        self.filters = if f.any() { Some(f) } else { None };
    }

    pub fn is_random_sort(&self) -> bool {
        self.sort_by.contains(&ItemSortBy::Random)
    }
}

/// Local-storage key (LIB-091): `"{viewType} - {libraryId}"`, `livetv` for live TV.
pub fn settings_key(view: LibraryTab, library_id: Option<&str>, live_tv: bool) -> String {
    if live_tv {
        return "livetv".to_string();
    }
    format!("{} - {}", view.as_str(), library_id.unwrap_or("undefined"))
}

/// Toggle a value in an optional list (`undefined` when it empties).
pub fn toggle_in<T: PartialEq + Clone>(list: &Option<Vec<T>>, value: T) -> Option<Vec<T>> {
    let mut v = list.clone().unwrap_or_default();
    if let Some(p) = v.iter().position(|x| *x == value) {
        v.remove(p);
    } else {
        v.push(value);
    }
    (!v.is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_per_view() {
        let s = ViewSettings::defaults(LibraryTab::Songs);
        assert_eq!(s.view_mode, ViewMode::List);
        assert_eq!(ViewSettings::defaults(LibraryTab::Studios).image_type, ImageType::Thumb);
        assert_eq!(ViewSettings::defaults(LibraryTab::Episodes).sort_by, vec![ItemSortBy::SeriesSortName]);
        let m = ViewSettings::defaults(LibraryTab::Movies);
        assert_eq!(m.sort_by, vec![ItemSortBy::SortName]);
        assert!(m.show_title && m.show_year == Some(true) && !m.card_layout);
    }

    #[test]
    fn json_round_trip_uses_web_names() {
        let mut s = ViewSettings::defaults(LibraryTab::Movies);
        s.filters = Some(Filters {
            status: Some(vec![ItemFilter::IsPlayed]),
            video_basic_filter: Some(vec![VideoBasicFilter::IsHd]),
            years: Some(vec![1999]),
            ..Default::default()
        });
        s.alphabet = Some("B".into());
        let j = s.to_json();
        assert!(j.contains("\"SortBy\":[\"SortName\"]"), "{j}");
        assert!(j.contains("\"ViewMode\":\"grid\""), "{j}");
        assert!(j.contains("\"VideoBasicFilter\":[\"IsHD\"]"), "{j}");
        assert!(j.contains("\"Alphabet\":\"B\""), "{j}");
        assert_eq!(ViewSettings::parse(LibraryTab::Movies, Some(&j)), s);
        assert_eq!(ViewSettings::parse(LibraryTab::Songs, Some("garbage")).view_mode, ViewMode::List);
    }

    #[test]
    fn filter_state_flags() {
        let mut s = ViewSettings::defaults(LibraryTab::Movies);
        assert!(!s.has_filters());
        s.alphabet = Some("#".into());
        assert!(s.has_filters() && !s.has_filter_options());
        s.set_filters(Filters { tags: Some(vec!["x".into()]), ..Default::default() });
        assert!(s.has_filter_options());
        s.start_index = 100;
        s.reset_filters();
        assert!(!s.has_filters());
        assert_eq!(s.start_index, 0);
        s.set_filters(Filters::default());
        assert!(s.filters.is_none());
    }

    #[test]
    fn keys_and_toggle() {
        assert_eq!(settings_key(LibraryTab::Movies, Some("abc"), false), "movies - abc");
        assert_eq!(settings_key(LibraryTab::Channels, Some("abc"), true), "livetv");
        let l = toggle_in(&None, 3);
        assert_eq!(l, Some(vec![3]));
        assert_eq!(toggle_in(&l, 3), None);
    }
}
