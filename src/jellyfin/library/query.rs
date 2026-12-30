//! Items queries of the modern items view (LIB-050…LIB-052, LIB-049;
//! `hooks/api/useItemsViewByType.ts`, `utils/items.ts`) and their execution.

use jellyfin_api::Client;
use jellyfin_api::generated::api::{
    GetAlbumArtistsParams, GetArtistsParams, GetItemsParams, GetLiveTvChannelsParams, GetPersonsParams, GetSeriesTimersParams,
    GetStudiosParams,
};
use jellyfin_api::models::{BaseItemDto, ImageType, ItemFields, ItemFilter, SortOrder};

use super::filters::{VIDEO_PERSON_KINDS, filters_query};
use super::settings::ViewSettings;
use super::views::TabDef;
use crate::jellyfin::route::LibraryTab;

/// A request of one of the endpoints the items view uses.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // One at a time, and nearly always the large one.
pub enum ItemsRequest {
    Items(GetItemsParams),
    Persons(GetPersonsParams),
    /// `/Artists` (older servers, LIB-001 API note).
    Artists(GetArtistsParams),
    /// `/Artists/AlbumArtists` (older servers).
    AlbumArtists(GetAlbumArtistsParams),
    Studios(GetStudiosParams),
    Channels(GetLiveTvChannelsParams),
    SeriesTimers(GetSeriesTimersParams),
}

/// `getItemFieldsEnum`.
pub fn fields_for(view: LibraryTab, s: &ViewSettings) -> Vec<ItemFields> {
    let mut f = Vec::new();
    if view != LibraryTab::Studios {
        f.push(ItemFields::MediaSourceCount);
    }
    if s.image_type == ImageType::Primary {
        f.push(ItemFields::PrimaryImageAspectRatio);
    }
    if view == LibraryTab::Studios {
        f.push(ItemFields::DateCreated);
        f.push(ItemFields::PrimaryImageAspectRatio);
    }
    // (For the menu of a card, which opens without waiting.)
    f.extend([ItemFields::CanDelete, ItemFields::CanDownload]);
    f
}

/// `getAlphaPickerQuery`: (nameStartsWith, nameLessThan).
pub fn alpha_query(alphabet: Option<&str>) -> (Option<String>, Option<String>) {
    match alphabet.filter(|a| !a.is_empty()) {
        Some("#") => (None, Some("A".to_string())),
        Some(l) => (Some(l.to_string()), None),
        None => (None, None),
    }
}

/// `getLimitQuery` (`libraryPageSize || undefined`).
pub fn limit_for(page_size: i64) -> Option<i32> {
    (page_size > 0).then_some(page_size as i32)
}

/// Whether the server predates `personTypes=Artist|AlbumArtist` on `/Persons` (10.11), so
/// artists must come from `/Artists` (LIB-001 API note).
pub fn use_artists_endpoint(server_version: Option<&str>) -> bool {
    let Some(v) = server_version else { return false };
    let mut parts = v.split('.').map(|p| p.trim().parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (major, minor) < (10, 11) && major > 0
}

/// Build the request of an items tab (`fetchGetItemsViewByType`).
pub fn build(def: &TabDef, user_id: &str, parent_id: Option<&str>, s: &ViewSettings, page_size: i64, server_version: Option<&str>) -> ItemsRequest {
    use LibraryTab as T;
    let view = def.view;
    let uid = Some(user_id.to_string());
    let parent = parent_id.map(str::to_string);
    let (starts, less) = alpha_query(s.alphabet.as_deref());
    let fields = Some(fields_for(view, s));
    let limit = limit_for(page_size);
    let image_types = Some(vec![s.image_type.clone(), ImageType::Backdrop]);
    let is_favorite = s.filters().has_status(&ItemFilter::IsFavorite).then_some(true);
    let start = Some(s.start_index);
    let fq = filters_query(view, s);
    match view {
        T::AlbumArtists | T::Artists => {
            if use_artists_endpoint(server_version) {
                let p = GetArtistsParams {
                    user_id: uid,
                    parent_id: parent,
                    enable_image_types: image_types,
                    fields,
                    filters: fq.filters.clone(),
                    genres: fq.genres.clone(),
                    official_ratings: fq.official_ratings.clone(),
                    tags: fq.tags.clone(),
                    years: fq.years.clone(),
                    studio_ids: fq.studio_ids.clone(),
                    limit,
                    name_starts_with: starts,
                    name_less_than: less,
                    start_index: start,
                    sort_by: Some(vec![jellyfin_api::models::ItemSortBy::SortName]),
                    sort_order: Some(vec![SortOrder::Ascending]),
                    ..Default::default()
                };
                return if view == T::Artists {
                    ItemsRequest::Artists(p)
                } else {
                    ItemsRequest::AlbumArtists(GetAlbumArtistsParams {
                        user_id: p.user_id,
                        parent_id: p.parent_id,
                        enable_image_types: p.enable_image_types,
                        fields: p.fields,
                        filters: p.filters,
                        genres: p.genres,
                        official_ratings: p.official_ratings,
                        tags: p.tags,
                        years: p.years,
                        limit: p.limit,
                        name_starts_with: p.name_starts_with,
                        name_less_than: p.name_less_than,
                        start_index: p.start_index,
                        sort_by: p.sort_by,
                        sort_order: p.sort_order,
                        ..Default::default()
                    })
                };
            }
            // `/Persons` takes no genre/year lists; the web sends them and the server ignores
            // them. Status filters are honoured.
            ItemsRequest::Persons(GetPersonsParams {
                user_id: uid,
                parent_id: parent,
                enable_image_types: image_types,
                fields,
                filters: fq.filters,
                is_favorite,
                limit,
                name_starts_with: starts,
                name_less_than: less,
                person_types: Some(vec![if view == T::Artists { "Artist" } else { "AlbumArtist" }.to_string()]),
                start_index: start,
                ..Default::default()
            })
        }
        T::Authors | T::Persons => {
            let kinds = if view == T::Authors {
                vec!["Author".to_string()]
            } else {
                s.filters()
                    .person_kinds
                    .filter(|k| !k.is_empty())
                    .unwrap_or_else(|| VIDEO_PERSON_KINDS.iter().map(|k| k.to_string()).collect())
            };
            ItemsRequest::Persons(GetPersonsParams {
                user_id: uid,
                parent_id: parent,
                enable_image_types: image_types,
                fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]),
                filters: s.filters().status,
                limit,
                name_starts_with: starts,
                name_less_than: less,
                person_types: Some(kinds),
                start_index: start,
                ..Default::default()
            })
        }
        T::Studios => ItemsRequest::Studios(GetStudiosParams {
            user_id: uid,
            parent_id: parent,
            fields,
            limit,
            name_starts_with: starts,
            name_less_than: less,
            include_item_types: Some(def.item_types.clone()),
            is_favorite,
            enable_image_types: Some(vec![ImageType::Thumb]),
            start_index: start,
            ..Default::default()
        }),
        T::Channels => ItemsRequest::Channels(GetLiveTvChannelsParams {
            user_id: uid,
            fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]),
            start_index: start,
            is_favorite,
            enable_image_types: Some(vec![ImageType::Primary]),
            ..Default::default()
        }),
        T::SeriesTimers => ItemsRequest::SeriesTimers(GetSeriesTimersParams {
            sort_by: Some("SortName".into()),
            sort_order: Some(SortOrder::Ascending),
        }),
        _ => {
            let mut p = GetItemsParams {
                user_id: uid,
                recursive: Some(view != T::Folders),
                image_type_limit: Some(1),
                parent_id: parent,
                enable_image_types: image_types,
                fields,
                limit,
                name_starts_with: starts,
                name_less_than: less,
                is_favorite: (view == T::Favorites).then_some(true),
                sort_by: Some(s.sort_by.clone()),
                sort_order: Some(vec![s.sort_order.clone()]),
                include_item_types: (!def.item_types.is_empty()).then(|| def.item_types.clone()),
                start_index: start,
                ..Default::default()
            };
            fq.apply(&mut p);
            ItemsRequest::Items(p)
        }
    }
}

/// Result page of an items request.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub items: Vec<BaseItemDto>,
    pub total: i32,
    pub start_index: i32,
}

/// Convert a series timer to a `BaseItemDto` for the card builder (same JSON field names).
/// A series timer as a card item. `RecordAnyTime` / `RecordAnyChannel` have no BaseItemDto
/// field: "any time" drops the start date and "any channel" the channel, which is what the card
/// lines key on (LIB-182: "Anytime", "All channels").
pub fn series_timer_item(t: &jellyfin_api::models::SeriesTimerInfoDto) -> BaseItemDto {
    let mut item: BaseItemDto = serde_json::to_value(t).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    if t.record_any_time == Some(true) {
        item.start_date = None;
    }
    if t.record_any_channel == Some(true) {
        item.channel_id = None;
        item.channel_name = None;
    } else if item.channel_id.is_none() {
        item.channel_id = Some(String::new());
    }
    item
}

/// Execute a request (on the tokio runtime).
#[allow(deprecated)]
pub async fn fetch(api: &Client, req: ItemsRequest) -> jellyfin_api::Result<Page> {
    let page = |r: jellyfin_api::models::BaseItemDtoQueryResult, start: Option<i32>| {
        let items = r.items.unwrap_or_default();
        Page { total: r.total_record_count.unwrap_or(items.len() as i32), start_index: start.unwrap_or(0), items }
    };
    Ok(match req {
        ItemsRequest::Items(p) => {
            let s = p.start_index;
            page(api.get_items(&p).await?, s)
        }
        ItemsRequest::Persons(p) => {
            let s = p.start_index;
            page(api.get_persons(&p).await?, s)
        }
        ItemsRequest::Artists(p) => {
            let s = p.start_index;
            page(api.get_artists(&p).await?, s)
        }
        ItemsRequest::AlbumArtists(p) => {
            let s = p.start_index;
            page(api.get_album_artists(&p).await?, s)
        }
        ItemsRequest::Studios(p) => {
            let s = p.start_index;
            page(api.get_studios(&p).await?, s)
        }
        ItemsRequest::Channels(p) => {
            let s = p.start_index;
            page(api.get_live_tv_channels(&p).await?, s)
        }
        ItemsRequest::SeriesTimers(p) => {
            let r = api.get_series_timers(&p).await?;
            let items: Vec<BaseItemDto> = r.items.unwrap_or_default().iter().map(series_timer_item).collect();
            Page { total: items.len() as i32, start_index: 0, items }
        }
    })
}

/// The same request for another part of the list.
pub fn with_range(req: &ItemsRequest, start: i32, limit: Option<i32>) -> ItemsRequest {
    let mut r = req.clone();
    match &mut r {
        ItemsRequest::Items(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::Persons(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::Artists(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::AlbumArtists(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::Studios(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::Channels(p) => {
            p.start_index = Some(start);
            p.limit = limit;
        }
        ItemsRequest::SeriesTimers(_) => {}
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::filters::{Section, toggle};
    use super::super::views::tab_def;
    use crate::jellyfin::route::LibraryKind;
    use jellyfin_api::models::{BaseItemKind as K, ItemSortBy};

    #[test]
    fn items_query_default_case() {
        let def = tab_def(LibraryKind::Movies, 0).unwrap();
        let mut s = ViewSettings::defaults(LibraryTab::Movies);
        toggle(&mut s, Section::Status, "IsFavorite");
        s.alphabet = Some("C".into());
        s.start_index = 100;
        let ItemsRequest::Items(p) = build(&def, "u", Some("lib"), &s, 100, None) else { panic!() };
        assert_eq!(p.recursive, Some(true));
        assert_eq!(p.parent_id.as_deref(), Some("lib"));
        assert_eq!(p.limit, Some(100));
        assert_eq!(p.start_index, Some(100));
        assert_eq!(p.name_starts_with.as_deref(), Some("C"));
        assert_eq!(p.include_item_types, Some(vec![K::Movie]));
        assert_eq!(p.enable_image_types, Some(vec![ImageType::Primary, ImageType::Backdrop]));
        assert_eq!(p.fields, Some(vec![ItemFields::MediaSourceCount, ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]));
        assert_eq!(p.filters, Some(vec![ItemFilter::IsFavorite]));
        assert_eq!(p.is_favorite, None, "isFavorite only for the Favorites tab");
        assert_eq!(p.sort_by, Some(vec![ItemSortBy::SortName]));
        let ItemsRequest::Items(p) = build(&def, "u", Some("lib"), &s, 0, None) else { panic!() };
        assert_eq!(p.limit, None);
        let fav = tab_def(LibraryKind::Movies, 2).unwrap();
        let ItemsRequest::Items(p) = build(&fav, "u", None, &ViewSettings::defaults(LibraryTab::Favorites), 0, None) else { panic!() };
        assert_eq!(p.is_favorite, Some(true));
    }

    #[test]
    fn folders_studios_persons() {
        let folders = tab_def(LibraryKind::Books, 0).unwrap();
        let ItemsRequest::Items(p) = build(&folders, "u", Some("b"), &ViewSettings::defaults(LibraryTab::Folders), 0, None) else { panic!() };
        assert_eq!(p.recursive, Some(false));
        let st = tab_def(LibraryKind::Tv, 4).unwrap();
        let s = ViewSettings::defaults(LibraryTab::Studios);
        let ItemsRequest::Studios(p) = build(&st, "u", Some("t"), &s, 0, None) else { panic!() };
        assert_eq!(p.enable_image_types, Some(vec![ImageType::Thumb]));
        assert_eq!(p.fields, Some(vec![ItemFields::DateCreated, ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]));
        assert_eq!(p.include_item_types, Some(vec![K::Series]));
        let pe = tab_def(LibraryKind::Movies, 7).unwrap();
        let ItemsRequest::Persons(p) = build(&pe, "u", Some("m"), &ViewSettings::defaults(LibraryTab::Persons), 0, None) else { panic!() };
        assert_eq!(p.person_types.unwrap().len(), 6);
        let ar = tab_def(LibraryKind::Music, 3).unwrap();
        let ItemsRequest::Persons(p) = build(&ar, "u", Some("m"), &ViewSettings::defaults(LibraryTab::Artists), 0, Some("10.11.2")) else { panic!() };
        assert_eq!(p.person_types, Some(vec!["Artist".to_string()]));
        assert!(matches!(build(&ar, "u", Some("m"), &ViewSettings::defaults(LibraryTab::Artists), 0, Some("10.10.7")), ItemsRequest::Artists(_)));
        let aa = tab_def(LibraryKind::Music, 2).unwrap();
        assert!(matches!(build(&aa, "u", None, &ViewSettings::defaults(LibraryTab::AlbumArtists), 0, Some("10.9.0")), ItemsRequest::AlbumArtists(_)));
    }

    #[test]
    fn alpha_and_versions() {
        assert_eq!(alpha_query(Some("#")), (None, Some("A".into())));
        assert_eq!(alpha_query(Some("Q")), (Some("Q".into()), None));
        assert_eq!(alpha_query(None), (None, None));
        assert!(use_artists_endpoint(Some("10.10.3")));
        assert!(!use_artists_endpoint(Some("10.11.0")));
        assert!(!use_artists_endpoint(None));
        let r = with_range(&ItemsRequest::Items(GetItemsParams::default()), 5, Some(300));
        let ItemsRequest::Items(p) = r else { panic!() };
        assert_eq!((p.start_index, p.limit), (Some(5), Some(300)));
    }
}
