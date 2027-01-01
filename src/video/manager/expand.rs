//! What is queued for an item: the rest of a season, the songs of an album, the parts of a film
//! (PLAY-017…PLAY-021).

use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetAdditionalPartParams, GetEpisodesParams, GetItemParams, GetItemsParams, GetNextUpParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, ItemFields, ItemFilter, ItemSortBy, MediaType};

use super::PlayOptions;

/// `getItemsForPlayback` default limit (PLAY-017).
const DEFAULT_ITEMS_LIMIT: i32 = 300;

/// So many episodes before and after the chosen one are queued with it.
const AROUND: usize = 100;

const PLAYBACK_FIELDS: &[ItemFields] = &[ItemFields::Chapters, ItemFields::MediaSources, ItemFields::Trickplay];

/// Whether a start is about one episode.
pub enum One {
    /// It is, with its further parts, and this is its series: it begins at once, while [`around`]
    /// asks for the others.
    Episode(Vec<BaseItemDto>, String),
    /// A series in which nothing comes next: the server was asked.
    NothingNext,
    /// The start is about something else.
    Other,
}

/// The one episode a start needs.
pub async fn one_episode(api: &Client, user_id: &str, items: &[BaseItemDto], opts: &PlayOptions) -> jellyfin_api::Result<One> {
    let [item] = items else { return Ok(One::Other) };
    if opts.shuffle || opts.start_index != 0 {
        return Ok(One::Other);
    }
    let uid = Some(user_id.to_owned());
    let (one, series) = match (&item.r#type, &item.id, &item.series_id) {
        (Some(K::Episode), Some(id), Some(series)) => {
            // (The page of an episode has all of it, a card has not.)
            let whole = item.media_sources.is_some() && item.chapters.is_some();
            let one = match whole {
                true => item.clone(),
                false => match api.get_item(id, &GetItemParams { user_id: uid }).await {
                    Err(e) if e.status().is_some_and(|s| s.as_u16() == 404) => item.clone(),
                    asked => asked?,
                },
            };
            (one, series.clone())
        }
        (Some(K::Series), Some(id), _) => {
            let params = GetNextUpParams { series_id: Some(id.clone()), user_id: uid, fields: Some(PLAYBACK_FIELDS.to_vec()), limit: Some(1), ..Default::default() };
            match api.get_next_up(&params).await?.items.and_then(|v| v.into_iter().next()) {
                Some(one) => (one, id.clone()),
                None => return Ok(One::NothingNext),
            }
        }
        _ => return Ok(One::Other),
    };
    Ok(One::Episode(with_parts(api, user_id, vec![one], 0, opts).await?, series))
}

/// The episodes of a series before and after `id`.
pub async fn around(api: &Client, user_id: &str, series: &str, id: &str) -> jellyfin_api::Result<(Vec<BaseItemDto>, Vec<BaseItemDto>)> {
    let list = |p: GetEpisodesParams| async move { api.get_episodes(series, &p).await.map(|r| r.items.unwrap_or_default()) };
    let base = GetEpisodesParams { is_missing: Some(false), user_id: Some(user_id.to_owned()), ..Default::default() };
    let place = |v: &[BaseItemDto]| v.iter().position(|e| e.id.as_deref() == Some(id));
    // Where it stands first: only names, the server has little to do for each.
    let all = list(GetEpisodesParams { enable_images: Some(false), enable_user_data: Some(false), ..base.clone() }).await?;
    let Some(at) = place(&all) else { return Ok(Default::default()) };
    let start = at.saturating_sub(AROUND);
    let mut before = list(GetEpisodesParams {
        fields: Some(PLAYBACK_FIELDS.to_vec()),
        start_index: Some(start as i32),
        limit: Some((at - start + 1 + AROUND) as i32),
        ..base
    })
    .await?;
    let Some(at) = place(&before) else { return Ok(Default::default()) };
    let after = before.split_off(at + 1);
    let special = |e: &BaseItemDto| e.parent_index_number == Some(0);
    if before.pop().is_some_and(|one| !special(&one)) {
        // The specials stand in front of the first season: nothing leads back there from it.
        let leading = before.iter().take_while(|e| special(e)).count();
        before.drain(..leading);
    }
    Ok((before, after))
}

/// Expand an item list for playback (PLAY-017…PLAY-021). Returns (items, start index, media source override).
/// `nothing_next`: it is a series, and the server has no next episode for it.
pub async fn expand_items(
    api: &Client,
    user_id: &str,
    items: Vec<BaseItemDto>,
    opts: &PlayOptions,
    nothing_next: bool,
) -> jellyfin_api::Result<(Vec<BaseItemDto>, usize, Option<String>)> {
    if items.len() != 1 {
        return Ok((items, opts.start_index, None));
    }
    let item = items.into_iter().next().unwrap();
    let id = item.id.clone().unwrap_or_default();
    let uid = Some(user_id.to_string());
    let fields = Some(PLAYBACK_FIELDS.to_vec());
    let sort = |shuffle: bool, default: Vec<ItemSortBy>| if shuffle { Some(vec![ItemSortBy::Random]) } else { Some(default) };
    let base = GetItemsParams {
        user_id: uid.clone(),
        fields: fields.clone(),
        exclude_location_types: Some(vec![jellyfin_api::models::LocationType::Virtual]),
        enable_total_record_count: Some(false),
        collapse_box_set_items: Some(false),
        filters: Some(vec![ItemFilter::IsNotFolder]),
        limit: Some(DEFAULT_ITEMS_LIMIT),
        ..Default::default()
    };
    let list = |p: GetItemsParams| async move { api.get_items(&p).await.map(|r| r.items.unwrap_or_default()) };
    let k = item.r#type.clone().unwrap_or(K::Unknown);
    let music_sort = vec![ItemSortBy::Album, ItemSortBy::ParentIndexNumber, ItemSortBy::IndexNumber, ItemSortBy::SortName];
    let result: Vec<BaseItemDto> = match k {
        K::Program => {
            let ch = item.channel_id.clone().unwrap_or_default();
            list(GetItemsParams { ids: Some(vec![ch]), ..base }).await?
        }
        K::Playlist => list(GetItemsParams { parent_id: Some(id.clone()), sort_by: if opts.shuffle { Some(vec![ItemSortBy::Random]) } else { None }, ..base }).await?,
        K::MusicArtist => {
            list(GetItemsParams {
                artist_ids: Some(vec![id.clone()]),
                recursive: Some(true),
                media_types: Some(vec![MediaType::Audio]),
                sort_by: sort(opts.shuffle, music_sort.clone()),
                ..base
            })
            .await?
        }
        K::PhotoAlbum => {
            list(GetItemsParams { parent_id: Some(id.clone()), recursive: Some(false), media_types: Some(vec![MediaType::Photo]), sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]), limit: None, ..base }).await?
        }
        K::Photo => {
            // Siblings in the parent folder; start at the clicked photo (PLAY-018).
            let Some(parent) = item.parent_id.clone() else { return Ok((vec![item], 0, None)) };
            let v = list(GetItemsParams {
                parent_id: Some(parent),
                recursive: Some(false),
                media_types: Some(vec![MediaType::Photo, MediaType::Video]),
                sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]),
                limit: None,
                ..base
            })
            .await?;
            let start = v.iter().position(|p| p.id.as_deref() == Some(id.as_str())).unwrap_or(0);
            return Ok((v, start, None));
        }
        K::MusicGenre => {
            list(GetItemsParams { genre_ids: Some(vec![id.clone()]), recursive: Some(true), media_types: Some(vec![MediaType::Audio]), sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]), ..base }).await?
        }
        K::Genre => {
            list(GetItemsParams {
                genre_ids: Some(vec![id.clone()]),
                parent_id: item.parent_id.clone(),
                recursive: Some(true),
                media_types: Some(vec![MediaType::Video]),
                sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]),
                ..base
            })
            .await?
        }
        K::Studio => {
            list(GetItemsParams { studio_ids: Some(vec![id.clone()]), recursive: Some(true), media_types: Some(vec![MediaType::Video]), sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]), ..base }).await?
        }
        K::Person => {
            list(GetItemsParams {
                person_ids: Some(vec![id.clone()]),
                parent_id: item.parent_id.clone(),
                recursive: Some(true),
                media_types: Some(vec![MediaType::Video]),
                sort_by: sort(opts.shuffle, vec![ItemSortBy::SortName]),
                ..base
            })
            .await?
        }
        K::Series | K::Season => {
            let series_id = if k == K::Series { id.clone() } else { item.series_id.clone().unwrap_or_default() };
            let mut start_item_id = None;
            if !opts.shuffle && k == K::Series && !nothing_next {
                let nu = api
                    .get_next_up(&GetNextUpParams { series_id: Some(series_id.clone()), user_id: uid.clone(), ..Default::default() })
                    .await?;
                start_item_id = nu.items.and_then(|v| v.first().and_then(|i| i.id.clone()));
            }
            let eps = api
                .get_episodes(
                    &series_id,
                    &GetEpisodesParams {
                        is_missing: Some(false),
                        season_id: (k == K::Season).then(|| id.clone()),
                        limit: (k == K::Series).then_some(100),
                        sort_by: opts.shuffle.then_some(ItemSortBy::Random),
                        user_id: uid.clone(),
                        fields: fields.clone(),
                        start_item_id,
                        ..Default::default()
                    },
                )
                .await?
                .items
                .unwrap_or_default();
            let start = if opts.shuffle {
                0
            } else {
                eps.iter().position(|e| !e.user_data.as_ref().and_then(|u| u.played).unwrap_or(false)).unwrap_or(0)
            };
            return Ok((eps, start, None));
        }
        K::Episode => {
            if let Some(series_id) = item.series_id.clone() {
                let eps = api
                    .get_episodes(
                        &series_id,
                        &GetEpisodesParams {
                            is_missing: Some(false),
                            user_id: uid.clone(),
                            fields: fields.clone(),
                            limit: Some(100),
                            start_item_id: Some(id.clone()),
                            ..Default::default()
                        },
                    )
                    .await?
                    .items
                    .unwrap_or_default();
                return Ok(match eps.iter().position(|e| e.id.as_deref() == Some(&id)) {
                    Some(p) => (with_parts(api, user_id, eps, p, opts).await?, p, None),
                    None => (eps, 0, Some(id)),
                });
            }
            vec![item.clone()]
        }
        K::BoxSet => list(GetItemsParams { parent_id: Some(id.clone()), recursive: Some(true), media_types: Some(vec![MediaType::Audio, MediaType::Video]), sort_by: if opts.shuffle { Some(vec![ItemSortBy::Random]) } else { None }, ..base }).await?,
        K::MusicAlbum | K::Folder | K::CollectionFolder | K::UserView => {
            let ct = item.collection_type.as_ref().map(|c| c.as_str().to_string());
            let (media, sorting) = match ct.as_deref() {
                Some("homevideos") => (vec![MediaType::Photo], vec![ItemSortBy::SortName]),
                Some("musicvideos") => (vec![MediaType::Video], vec![ItemSortBy::SortName]),
                Some("music") => (vec![MediaType::Audio, MediaType::Video], music_sort.clone()),
                _ if k == K::MusicAlbum => (vec![MediaType::Audio, MediaType::Video], music_sort.clone()),
                _ => (vec![MediaType::Audio, MediaType::Video], vec![ItemSortBy::SortName]),
            };
            // homevideos / musicvideos folders are unlimited (PLAY-018).
            let limit = if matches!(ct.as_deref(), Some("homevideos" | "musicvideos")) { None } else { base.limit };
            list(GetItemsParams { parent_id: Some(id.clone()), recursive: Some(true), media_types: Some(media), sort_by: sort(opts.shuffle, sorting), limit, ..base }).await?
        }
        _ if item.media_sources.is_some() || item.media_type.is_some() => {
            let one = vec![item.clone()];
            return Ok((with_parts(api, user_id, one, 0, opts).await?, 0, None));
        }
        _ => vec![item.clone()],
    };
    Ok((result, opts.start_index, None))
}

/// Additional parts queued so far, and the film or episode each belongs to.
static PARTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

/// The film or episode `id` is an additional part of, else `id` itself.
pub fn main_item_id(id: &str) -> String {
    PARTS.lock().ok().and_then(|m| m.get(id).cloned()).unwrap_or_else(|| id.to_owned())
}

/// Insert additional parts of multi-part videos after the start item (PLAY-021).
async fn with_parts(api: &Client, user_id: &str, mut items: Vec<BaseItemDto>, start: usize, opts: &PlayOptions) -> jellyfin_api::Result<Vec<BaseItemDto>> {
    let Some(item) = items.get(start).cloned() else { return Ok(items) };
    if item.part_count.unwrap_or(1) <= 1 || !matches!(item.r#type, Some(K::Movie | K::Episode)) {
        return Ok(items);
    }
    let source_id = opts.media_source_id.clone().filter(|m| Some(m) != item.id.as_ref()).or(item.id.clone()).unwrap_or_default();
    let parts = api
        .get_additional_part(&source_id, &GetAdditionalPartParams { user_id: Some(user_id.to_string()) })
        .await?
        .items
        .unwrap_or_default();
    if let (Some(main), Ok(mut map)) = (item.id.clone(), PARTS.lock()) {
        map.extend(parts.iter().filter_map(|p| p.id.clone()).map(|p| (p, main.clone())));
    }
    for (n, p) in parts.into_iter().enumerate() {
        items.insert(start + 1 + n, p);
    }
    Ok(items)
}
