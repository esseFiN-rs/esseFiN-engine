//! A list of items from anywhere (LIB-151…LIB-167): what it asks for and how it looks.

use jellyfin_api::generated::api::{
    GetItemsParams, GetLiveTvProgramsParams, GetNextUpParams, GetPersonsParams, GetRecommendedProgramsParams, GetRecordingsParams,
};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, CollectionType, ImageType, ItemFields, ItemSortBy, SortOrder};

use super::filters::ListFilters;
use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::route::ListQuery;
use crate::jellyfin::rows::Title;

/// Page title (LIB-152).
pub fn title(q: &ListQuery, item: Option<&BaseItemDto>) -> Title {
    let t = q.item_type.as_deref();
    if t == Some("Recordings") {
        return Title::Key("Recordings");
    }
    if t == Some("Programs") {
        return Title::Key(if q.is_movie == Some(true) {
            "Movies"
        } else if q.is_sports == Some(true) {
            "Sports"
        } else if q.is_kids == Some(true) {
            "HeaderForKids"
        } else if q.is_airing == Some(true) {
            "HeaderOnNow"
        } else if q.is_series == Some(true) {
            "Shows"
        } else if q.is_news == Some(true) {
            "News"
        } else {
            "Programs"
        });
    }
    if t == Some("nextup") {
        return Title::Key("NextUp");
    }
    if t == Some("favoritemovies") {
        return Title::Key("FavoriteMovies");
    }
    if let Some(i) = item {
        return Title::Text(i.name.clone().unwrap_or_default());
    }
    match t {
        Some("Movie") => Title::Key("Movies"),
        Some("Series") => Title::Key("Shows"),
        Some("Season") => Title::Key("Seasons"),
        Some("Episode") => Title::Key("Episodes"),
        Some("MusicArtist") => Title::Key("Artists"),
        Some("MusicAlbum") => Title::Key("Albums"),
        Some("Audio") => Title::Key("Songs"),
        Some("Video") => Title::Key("Videos"),
        _ => q.tag.clone().map(Title::Text).unwrap_or(Title::None),
    }
}

/// Id of the context item to fetch (LIB-153), none for Recordings/Programs/nextup/tag.
pub fn context_item_id(q: &ListQuery) -> Option<String> {
    if matches!(q.item_type.as_deref(), Some("Recordings" | "Programs" | "nextup" | "tag")) {
        return None;
    }
    q.genre_id.clone().or(q.music_genre_id.clone()).or(q.studio_id.clone()).or(q.person_id.clone()).or(q.parent_id.clone())
}

/// Settings key (LIB-163).
pub fn settings_key(q: &ListQuery) -> String {
    let mut v = vec!["items".to_string()];
    if let Some(t) = &q.item_type {
        v.push(t.clone());
    } else if let Some(p) = &q.parent_id {
        v.push(p.clone());
    }
    let flags = [
        (q.is_airing.is_some(), "IsAiring"),
        (q.is_movie.is_some(), "IsMovie"),
        (q.is_kids.is_some(), "IsKids"),
        (q.is_sports.is_some(), "IsSports"),
        (q.is_news.is_some(), "IsNews"),
        (q.is_series.is_some(), "IsSeries"),
        (q.is_favorite.is_some(), "IsFavorite"),
        (q.genre_id.is_some(), "Genre"),
        (q.music_genre_id.is_some(), "MusicGenre"),
        (q.studio_id.is_some(), "Studio"),
        (q.person_id.is_some(), "Person"),
        (q.parent_id.is_some(), "Folder"),
    ];
    v.extend(flags.iter().filter(|(on, _)| *on).map(|(_, n)| n.to_string()));
    v.join("-")
}

/// View settings of the list page (LIB-159, LIB-160).
#[derive(Debug, Clone, PartialEq)]
pub struct ListViewSettings {
    pub show_title: bool,
    pub show_year: bool,
    /// primary | banner | disc | logo | thumb | list
    pub image_type: String,
    pub view_type: String,
}

/// `getViewSettings`: `get(name)` reads `{key}-{name}` (local).
pub fn view_settings(q: &ListQuery, item: Option<&BaseItemDto>, use_episode_images: bool, get: impl Fn(&str) -> Option<String>) -> ListViewSettings {
    let t = q.item_type.as_deref();
    let show_title = match get("showTitle").as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => {
            matches!(t, Some("Audio" | "MusicAlbum" | "MusicArtist" | "Person" | "Programs" | "Recordings" | "nextup" | "tag"))
                || item.is_some_and(|i| i.r#type != Some(K::PhotoAlbum))
        }
    };
    let mut image_type = get("imageType").filter(|s| !s.is_empty());
    if image_type.is_none() && t == Some("nextup") {
        image_type = Some(if use_episode_images { "primary" } else { "thumb" }.to_string());
    }
    ListViewSettings {
        show_title,
        show_year: get("showYear").as_deref() != Some("false"),
        image_type: image_type.unwrap_or_else(|| "primary".into()),
        view_type: get("viewType").filter(|s| !s.is_empty()).unwrap_or_else(|| "images".into()),
    }
}

/// Image type select is hidden for PhotoAlbum and ChannelFolderItem contexts (LIB-159).
pub fn image_type_visible(item: Option<&BaseItemDto>) -> bool {
    !item.is_some_and(|i| matches!(i.r#type, Some(K::PhotoAlbum | K::ChannelFolderItem)))
}

/// Show Year is hidden for List and Banner image types.
pub fn show_year_visible(image_type: &str) -> bool {
    !matches!(image_type, "list" | "banner")
}

/// Card options of the list page grid (LIB-161). Returns `None` for list view.
pub fn card_options(q: &ListQuery, item: Option<&BaseItemDto>, s: &ListViewSettings) -> Option<CardOptions> {
    if s.image_type == "list" {
        return None;
    }
    let t = q.item_type.as_deref();
    let mut lines = if s.show_title { 2 } else { 0 };
    let (mut shape, mut prefer_thumb, mut prefer_disc, mut prefer_logo, mut default_shape) =
        (CardShape::AutoVertical, PreferThumb::No, false, false, None);
    match s.image_type.as_str() {
        "banner" => shape = CardShape::Banner,
        "disc" => {
            shape = CardShape::Square;
            prefer_disc = true;
        }
        "logo" => {
            shape = CardShape::Backdrop;
            prefer_logo = true;
        }
        "thumb" => {
            shape = CardShape::Backdrop;
            prefer_thumb = PreferThumb::Yes;
        }
        _ if t == Some("nextup") => shape = CardShape::Backdrop,
        _ if matches!(t, Some("Programs" | "Recordings")) => {
            let movie = q.is_movie == Some(true);
            shape = if movie { CardShape::Portrait } else { CardShape::AutoVertical };
            prefer_thumb = if movie { PreferThumb::No } else { PreferThumb::Auto };
            default_shape = Some(if movie { CardShape::Portrait } else { CardShape::Backdrop });
        }
        _ => {}
    }
    let mut o = CardOptions {
        shape,
        default_shape,
        show_title: s.show_title,
        show_year: s.show_title,
        center_text: true,
        cover_image: true,
        prefer_thumb,
        prefer_disc,
        prefer_logo,
        overlay_play_button: false,
        overlay_more_button: true,
        overlay_text: !s.show_title,
        show_parent_title: s.show_title,
        ..Default::default()
    };
    match t {
        Some("Person") => {
            o.show_year = false;
            o.show_parent_title = false;
            lines = 1;
        }
        Some("MusicArtist") => {
            o.show_year = false;
            o.show_parent_title = false;
            lines = 1;
        }
        Some("Programs") => {
            lines = usize::from(s.show_title);
            let parent = s.show_title && q.is_movie != Some(true);
            if parent {
                lines += 1;
            }
            let air = s.show_title;
            if air {
                lines += 1;
            }
            o.inherit_thumb = false;
            o.context = Some("livetv".into());
            o.show_parent_title = parent;
            o.show_air_time = air;
            o.show_air_date_time = air;
            o.show_year = false;
        }
        _ => {}
    }
    if t == Some("Recordings") {
        o.inherit_thumb = true;
    }
    o.lines = lines;
    if item.is_some_and(|i| i.collection_type == Some(CollectionType::Folders)) {
        o.context = Some("folders".into());
    }
    Some(o)
}

/// Play All / Shuffle / Queue visibility (LIB-156).
pub fn play_buttons(q: &ListQuery, item: Option<&BaseItemDto>, can_queue: bool) -> (bool, bool, bool) {
    let it = item.and_then(|i| i.r#type.clone());
    let unsupported_folder = it == Some(K::CollectionFolder)
        && !matches!(item.and_then(|i| i.collection_type.clone()), Some(CollectionType::Homevideos | CollectionType::Musicvideos));
    let base = |extra: bool| {
        (it == Some(K::MusicGenre) || (q.item_type.as_deref() != Some("Programs") && extra && it != Some(K::Channel)))
            && it != Some(K::UserView)
            && !unsupported_folder
    };
    let play = base(true);
    let shuffle = base(q.item_type.as_deref() != Some("nextup"));
    (play, shuffle, item.is_some() && can_queue)
}

/// "New" (playlist) button: only for a Playlists collection folder (LIB-155).
pub fn show_new_button(item: Option<&BaseItemDto>) -> bool {
    item.is_some_and(|i| i.collection_type == Some(CollectionType::Playlists))
}

/// Sort button hidden for nextup; alpha picker only once an item loaded (not PhotoAlbum) and
/// with SortName in the sort (LIB-162).
pub fn alpha_visible(item: Option<&BaseItemDto>, sort_by: &[ItemSortBy]) -> bool {
    item.is_some_and(|i| i.r#type != Some(K::PhotoAlbum)) && sort_by.contains(&ItemSortBy::SortName)
}

/// Auto-refresh attributes (LIB-164).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    LibraryChanged,
    VideoPlayback,
    MarkFavorite,
    Interval(u64),
    None,
}

pub fn refresh_mode(q: &ListQuery) -> Refresh {
    if q.parent_id.is_some() {
        Refresh::LibraryChanged
    } else if q.item_type.as_deref() == Some("nextup") {
        Refresh::VideoPlayback
    } else if q.item_type.as_deref() == Some("favoritemovies") {
        Refresh::MarkFavorite
    } else if q.item_type.as_deref() == Some("Programs") {
        Refresh::Interval(crate::jellyfin::events::PROGRAMS_REFRESH_MS)
    } else {
        Refresh::None
    }
}

/// A list page request (`getItems`, LIB-154).
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // One at a time, and nearly always the large one.
pub enum ListRequest {
    Recordings(GetRecordingsParams),
    Programs(GetLiveTvProgramsParams),
    Recommended(GetRecommendedProgramsParams),
    NextUp(GetNextUpParams),
    Items(GetItemsParams),
    Persons(GetPersonsParams),
}

fn split_types(t: &str) -> Vec<K> {
    t.split(',').filter_map(|s| K::ALL.iter().find(|k| k.as_str().eq_ignore_ascii_case(s.trim())).cloned()).collect()
}

/// Inputs for [`build`].
pub struct BuildInputs<'a> {
    pub user_id: &'a str,
    pub item: Option<&'a BaseItemDto>,
    pub sort_by: Vec<ItemSortBy>,
    pub sort_order: SortOrder,
    /// Override sort (`Random` for shuffle).
    pub sort_override: Option<Vec<ItemSortBy>>,
    pub start: i32,
    pub limit: Option<i32>,
    pub filters: &'a ListFilters,
    pub alphabet: Option<&'a str>,
    pub enable_rewatching: bool,
}

/// Build the request. Returns it and whether filters are active (`hasFilters`).
pub fn build(q: &ListQuery, i: &BuildInputs) -> (ListRequest, bool) {
    let t = q.item_type.as_deref();
    let uid = Some(i.user_id.to_string());
    let sort_by = i.sort_override.clone().unwrap_or_else(|| i.sort_by.clone());
    let order = Some(vec![i.sort_order.clone()]);
    let (starts, less) = super::query::alpha_query(i.alphabet);
    if matches!(t, Some("Recordings" | "Programs")) {
        let limit = i.limit.or(Some(300));
        let fields = Some(vec![ItemFields::ChannelInfo, ItemFields::PrimaryImageAspectRatio]);
        if t == Some("Recordings") {
            return (
                ListRequest::Recordings(GetRecordingsParams {
                    user_id: uid,
                    start_index: Some(i.start),
                    limit,
                    fields,
                    is_in_progress: Some(false),
                    is_movie: q.is_movie,
                    is_series: q.is_series,
                    is_news: q.is_news,
                    is_sports: q.is_sports,
                    is_kids: q.is_kids,
                    image_type_limit: Some(1),
                    ..Default::default()
                }),
                false,
            );
        }
        let genre_ids = {
            let mut g: Vec<String> = q.genre_id.iter().cloned().collect();
            g.extend(i.filters.genre_ids.split(',').filter(|s| !s.is_empty()).map(str::to_string));
            (!g.is_empty()).then_some(g)
        };
        let has = !i.filters.genre_ids.is_empty();
        if q.is_airing == Some(true) {
            return (
                ListRequest::Recommended(GetRecommendedProgramsParams {
                    user_id: uid,
                    start_index: Some(i.start),
                    limit,
                    is_airing: Some(true),
                    has_aired: Some(false),
                    is_movie: q.is_movie,
                    is_series: q.is_series,
                    is_news: q.is_news,
                    is_kids: q.is_kids,
                    is_sports: q.is_sports,
                    genre_ids,
                    fields,
                    image_type_limit: Some(1),
                    ..Default::default()
                }),
                has,
            );
        }
        return (
            ListRequest::Programs(GetLiveTvProgramsParams {
                user_id: uid,
                start_index: Some(i.start),
                limit,
                has_aired: Some(false),
                is_airing: q.is_airing,
                is_movie: q.is_movie,
                is_series: q.is_series,
                is_news: q.is_news,
                is_kids: q.is_kids,
                is_sports: q.is_sports,
                genre_ids,
                fields,
                sort_by: Some(sort_by),
                sort_order: order,
                image_type_limit: Some(1),
                ..Default::default()
            }),
            has,
        );
    }
    if t == Some("nextup") {
        return (
            ListRequest::NextUp(GetNextUpParams {
                user_id: uid,
                start_index: Some(i.start),
                limit: i.limit,
                fields: Some(vec![
                    ItemFields::PrimaryImageAspectRatio,
                    ItemFields::DateCreated,
                    ItemFields::MediaSourceCount,
                    ItemFields::Chapters,
                    ItemFields::Trickplay,
                    ItemFields::CanDelete,
                    ItemFields::CanDownload,
                ]),
                parent_id: q.parent_id.clone(),
                image_type_limit: Some(1),
                enable_image_types: Some(vec![ImageType::Primary, ImageType::Backdrop, ImageType::Thumb]),
                enable_rewatching: Some(i.enable_rewatching),
                ..Default::default()
            }),
            false,
        );
    }
    let Some(item) = i.item else {
        if matches!(t, Some("MusicArtist" | "Person")) {
            let mut p = GetPersonsParams {
                user_id: uid,
                start_index: Some(i.start),
                limit: i.limit,
                fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::SortName, ItemFields::CanDelete, ItemFields::CanDownload]),
                image_type_limit: Some(1),
                is_favorite: (q.is_favorite == Some(true)).then_some(true),
                person_types: (t == Some("MusicArtist")).then(|| vec!["Artist".to_string()]),
                name_starts_with: starts,
                name_less_than: less,
                ..Default::default()
            };
            let mut tmp = GetItemsParams::default();
            let has = i.filters.apply(&mut tmp);
            p.filters = tmp.filters;
            return (ListRequest::Persons(p), has);
        }
        let mut p = GetItemsParams {
            user_id: uid,
            start_index: Some(i.start),
            limit: i.limit,
            fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::SortName, ItemFields::Chapters, ItemFields::Trickplay, ItemFields::CanDelete, ItemFields::CanDownload]),
            image_type_limit: Some(1),
            include_item_types: t.map(split_types).filter(|v| !v.is_empty()),
            recursive: Some(true),
            is_favorite: (q.is_favorite == Some(true)).then_some(true),
            artist_ids: q.artist_id.clone().map(|a| vec![a]),
            sort_by: Some(sort_by),
            sort_order: order,
            tags: q.tag.clone().map(|t| vec![t]),
            name_starts_with: starts,
            name_less_than: less,
            ..Default::default()
        };
        let has = i.filters.apply(&mut p);
        return (ListRequest::Items(p), has);
    };
    let k = item.r#type.clone();
    let mut p = if matches!(k, Some(K::Genre | K::MusicGenre | K::Studio | K::Person)) {
        let id = item.id.clone().unwrap_or_default();
        let include = if k == Some(K::MusicGenre) {
            Some(vec![K::MusicAlbum])
        } else if item.collection_type == Some(CollectionType::Movies) {
            Some(vec![K::Movie])
        } else if item.collection_type == Some(CollectionType::Tvshows) {
            Some(vec![K::Series])
        } else if k == Some(K::Genre) {
            Some(vec![K::AudioBook, K::Book, K::BoxSet, K::Movie, K::Series, K::Video])
        } else if k == Some(K::Person) {
            t.map(split_types).filter(|v| !v.is_empty())
        } else {
            None
        };
        GetItemsParams {
            fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::SortName, ItemFields::CanDelete, ItemFields::CanDownload]),
            recursive: Some(true),
            parent_id: q.parent_id.clone(),
            studio_ids: (k == Some(K::Studio)).then(|| vec![id.clone()]),
            genre_ids: matches!(k, Some(K::Genre | K::MusicGenre)).then(|| vec![id.clone()]),
            person_ids: (k == Some(K::Person)).then(|| vec![id.clone()]),
            include_item_types: include,
            ..Default::default()
        }
    } else {
        let random = sort_by.first() == Some(&ItemSortBy::Random) && sort_by.len() == 1;
        let (recursive, include) = if let Some(t) = t {
            (Some(true), Some(split_types(t)))
        } else if random {
            (Some(true), Some(split_types("Video,Movie,Series,MusicVideo")))
        } else {
            (None, None)
        };
        GetItemsParams {
            fields: Some(vec![
                ItemFields::PrimaryImageAspectRatio,
                ItemFields::SortName,
                ItemFields::Path,
                ItemFields::ChildCount,
                ItemFields::MediaSourceCount,
                ItemFields::CanDelete,
                ItemFields::CanDownload,
            ]),
            parent_id: item.id.clone(),
            recursive,
            include_item_types: include,
            ..Default::default()
        }
    };
    p.user_id = uid;
    p.start_index = Some(i.start);
    p.limit = i.limit;
    p.image_type_limit = Some(1);
    p.sort_by = Some(sort_by);
    p.sort_order = order;
    p.name_starts_with = starts;
    p.name_less_than = less;
    let mut tmp_genres = p.genre_ids.take();
    let has = i.filters.apply(&mut p);
    if let Some(g) = p.genre_ids.take() {
        tmp_genres.get_or_insert_with(Vec::new).extend(g);
    }
    p.genre_ids = tmp_genres;
    (ListRequest::Items(p), has)
}

/// Whether the request is recursive (`queryRecursive`, passed to the filter menu).
pub fn is_recursive(r: &ListRequest) -> bool {
    match r {
        ListRequest::Items(p) => p.recursive == Some(true),
        ListRequest::Persons(_) => true,
        _ => false,
    }
}

/// Execute.
pub async fn fetch(api: &jellyfin_api::Client, r: ListRequest) -> jellyfin_api::Result<super::query::Page> {
    let start = |s: Option<i32>| s.unwrap_or(0);
    let page = |r: jellyfin_api::models::BaseItemDtoQueryResult, s: i32| {
        let items = r.items.unwrap_or_default();
        super::query::Page { total: r.total_record_count.unwrap_or(items.len() as i32), start_index: s, items }
    };
    Ok(match r {
        ListRequest::Recordings(p) => {
            let s = start(p.start_index);
            page(api.get_recordings(&p).await?, s)
        }
        ListRequest::Programs(p) => {
            let s = start(p.start_index);
            page(api.get_live_tv_programs(&p).await?, s)
        }
        ListRequest::Recommended(p) => {
            let s = start(p.start_index);
            page(api.get_recommended_programs(&p).await?, s)
        }
        ListRequest::NextUp(p) => {
            let s = start(p.start_index);
            page(api.get_next_up(&p).await?, s)
        }
        ListRequest::Items(p) => {
            let s = start(p.start_index);
            page(api.get_items(&p).await?, s)
        }
        ListRequest::Persons(p) => {
            let s = start(p.start_index);
            page(api.get_persons(&p).await?, s)
        }
    })
}

/// Item types passed to the filter menu (`getItemTypes`).
pub fn filter_item_types(q: &ListQuery) -> Vec<K> {
    match q.item_type.as_deref() {
        Some("nextup") => vec![K::Episode],
        Some("Programs") => vec![K::Program],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q() -> ListQuery {
        ListQuery::default()
    }

    #[test]
    fn titles() {
        let p = ListQuery { item_type: Some("Programs".into()), is_sports: Some(true), ..q() };
        assert_eq!(title(&p, None), Title::Key("Sports"));
        assert_eq!(title(&ListQuery { item_type: Some("nextup".into()), ..q() }, None), Title::Key("NextUp"));
        let it = BaseItemDto { name: Some("Drama".into()), ..Default::default() };
        assert_eq!(title(&ListQuery { item_type: Some("Movie".into()), ..q() }, Some(&it)), Title::Text("Drama".into()));
        assert_eq!(title(&ListQuery { item_type: Some("Audio".into()), ..q() }, None), Title::Key("Songs"));
        assert_eq!(title(&ListQuery { tag: Some("4k".into()), item_type: Some("tag".into()), ..q() }, None), Title::Text("4k".into()));
    }

    #[test]
    fn keys_and_items() {
        let p = ListQuery { genre_id: Some("g".into()), parent_id: Some("p".into()), ..q() };
        assert_eq!(settings_key(&p), "items-p-Genre-Folder");
        assert_eq!(context_item_id(&p).as_deref(), Some("g"));
        let p = ListQuery { item_type: Some("Programs".into()), is_airing: Some(true), ..q() };
        assert_eq!(settings_key(&p), "items-Programs-IsAiring");
        assert_eq!(context_item_id(&p), None);
        assert_eq!(refresh_mode(&p), Refresh::Interval(300_000));
    }

    #[test]
    fn view_settings_defaults() {
        let n = ListQuery { item_type: Some("nextup".into()), ..q() };
        let s = view_settings(&n, None, false, |_| None);
        assert!(s.show_title);
        assert_eq!(s.image_type, "thumb");
        assert_eq!(view_settings(&n, None, true, |_| None).image_type, "primary");
        let album = BaseItemDto { r#type: Some(K::PhotoAlbum), ..Default::default() };
        assert!(!view_settings(&q(), Some(&album), false, |_| None).show_title);
        let s = view_settings(&q(), None, false, |k| (k == "showTitle").then(|| "true".into()));
        assert!(s.show_title && s.show_year);
        assert!(!image_type_visible(Some(&album)));
        assert!(!show_year_visible("banner"));
    }

    #[test]
    fn card_options_rules() {
        let s = ListViewSettings { show_title: true, show_year: true, image_type: "primary".into(), view_type: "images".into() };
        let o = card_options(&ListQuery { item_type: Some("MusicArtist".into()), ..q() }, None, &s).unwrap();
        assert_eq!(o.lines, 1);
        assert!(!o.show_year);
        let o = card_options(&ListQuery { item_type: Some("Programs".into()), ..q() }, None, &s).unwrap();
        assert_eq!(o.lines, 3);
        assert_eq!(o.prefer_thumb, PreferThumb::Auto);
        let list = ListViewSettings { image_type: "list".into(), ..s };
        assert!(card_options(&q(), None, &list).is_none());
    }

    #[test]
    fn requests() {
        let f = ListFilters::default();
        let inputs = |item| BuildInputs {
            user_id: "u",
            item,
            sort_by: vec![ItemSortBy::SortName],
            sort_order: SortOrder::Ascending,
            sort_override: None,
            start: 0,
            limit: Some(100),
            filters: &f,
            alphabet: Some("B"),
            enable_rewatching: true,
        };
        let (r, has) = build(&ListQuery { item_type: Some("Movie".into()), is_favorite: Some(true), ..q() }, &inputs(None));
        let ListRequest::Items(p) = r else { panic!() };
        assert!(!has);
        assert_eq!(p.include_item_types, Some(vec![K::Movie]));
        assert_eq!(p.is_favorite, Some(true));
        assert_eq!(p.name_starts_with.as_deref(), Some("B"));
        let genre = BaseItemDto { id: Some("g".into()), r#type: Some(K::Genre), ..Default::default() };
        let (r, _) = build(&ListQuery { genre_id: Some("g".into()), ..q() }, &inputs(Some(&genre)));
        let ListRequest::Items(p) = r else { panic!() };
        assert_eq!(p.genre_ids, Some(vec!["g".to_string()]));
        assert_eq!(p.include_item_types.unwrap().len(), 6);
        let folder = BaseItemDto { id: Some("f".into()), r#type: Some(K::Folder), ..Default::default() };
        let (r, _) = build(&ListQuery { parent_id: Some("f".into()), ..q() }, &inputs(Some(&folder)));
        let ListRequest::Items(p) = r else { panic!() };
        assert_eq!((p.parent_id.as_deref(), p.recursive), (Some("f"), None));
        let (r, _) = build(&ListQuery { item_type: Some("nextup".into()), ..q() }, &inputs(None));
        let ListRequest::NextUp(p) = r else { panic!() };
        assert_eq!(p.enable_rewatching, Some(true));
        let (r, _) = build(&ListQuery { item_type: Some("MusicArtist".into()), ..q() }, &inputs(None));
        assert!(matches!(r, ListRequest::Persons(_)));
        let (r, _) = build(&ListQuery { item_type: Some("Programs".into()), is_airing: Some(true), ..q() }, &inputs(None));
        assert!(matches!(r, ListRequest::Recommended(_)));
    }

    #[test]
    fn buttons() {
        let lib = BaseItemDto { r#type: Some(K::CollectionFolder), collection_type: Some(CollectionType::Movies), ..Default::default() };
        assert_eq!(play_buttons(&q(), Some(&lib), true), (false, false, true));
        let hv = BaseItemDto { r#type: Some(K::CollectionFolder), collection_type: Some(CollectionType::Homevideos), ..Default::default() };
        assert_eq!(play_buttons(&q(), Some(&hv), false), (true, true, false));
        let n = ListQuery { item_type: Some("nextup".into()), ..q() };
        assert_eq!(play_buttons(&n, None, false), (true, false, false));
        let pl = BaseItemDto { collection_type: Some(CollectionType::Playlists), ..Default::default() };
        assert!(show_new_button(Some(&pl)));
        let f = BaseItemDto { r#type: Some(K::Folder), ..Default::default() };
        assert!(alpha_visible(Some(&f), &[ItemSortBy::IsFolder, ItemSortBy::SortName]));
        assert!(!alpha_visible(None, &[ItemSortBy::SortName]));
    }
}
