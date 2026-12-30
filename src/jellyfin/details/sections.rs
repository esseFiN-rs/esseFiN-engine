//! What is listed on the page (ITEM-057…ITEM-079): which parts an item has, how they are asked
//! for, and how they look.

use std::sync::Arc;

use jellyfin_api::generated::api::{
    GetAdditionalPartParams, GetEpisodesParams, GetItemCollectionsParams, GetItemsParams, GetLiveTvProgramsParams, GetNextUpParams, GetPersonsParams,
    GetPlaylistItemsParams, GetSeasonsParams, GetSimilarItemsParams, GetSpecialFeaturesParams, GetTimersParams,
};
use jellyfin_api::models::{
    BaseItemDto, BaseItemDtoQueryResult, BaseItemKind as K, ChapterInfo, ImageType, ItemFields, ItemSortBy, LyricDto, MediaType, SeriesTimerInfoDto, SortOrder,
};
use jellyfin_api::{Client, Error, Result};

use super::rules::{self, CastEntry, NameSection};
use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::item_menu::playlist_right;
use crate::jellyfin::rows::{CardAction, ItemRow, Title};

/// The parts of the page, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// What a planned series will record.
    Schedule,
    /// What is in a collection, by kind.
    Collection,
    NextUp,
    /// What a channel shows.
    Guide,
    /// Episodes of a season, tracks, a playlist, what a person was in.
    List,
    /// For stage 3, Japanese study: the words to know before this episode. Not asked for yet.
    FirstWords,
    /// Seasons, or what is in a folder.
    Children,
    AdditionalParts,
    MoreFromSeason,
    Lyrics,
    MoreFromArtist,
    Cast,
    GuestCast,
    /// When a series is on TV.
    Upcoming,
    Extras,
    MusicVideos,
    Scenes,
    /// The collections it is in.
    Collections,
    Similar,
}

impl Part {
    /// Stands right under the buttons, before the long texts.
    pub fn comes_first(self) -> bool {
        self < Part::Children
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Look {
    /// One line of cards that scrolls sideways.
    Cards,
    /// Cards on as many lines as they need.
    Grid,
    /// Episodes with their descriptions ([`episode_line`](super::lines::episode_line)).
    Episodes,
    /// Tracks ([`track_line`](super::lines::track_line)).
    Tracks {
        /// Name the artists: they differ from those of the album.
        artists: bool,
        /// Put a heading over every disc.
        discs: bool,
    },
    Playlist,
    /// Programs with date and channel.
    Schedule,
    /// Programs under the day they are on ([`guide_days`](super::rules::guide_days)).
    Guide,
    /// Round portraits; one entry for every item of the row.
    People(Arc<Vec<CastEntry>>),
    /// The chapters of the item. The row has no items.
    Scenes(Arc<Vec<ChapterInfo>>),
    Text(String),
    /// It did not come: say so ("LoadPartFailed") and offer to try again.
    Failed,
}

/// What the items are entries of, for their menu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Within {
    #[default]
    Nothing,
    Collection(String),
    /// `may_edit`: entries can be moved and taken out.
    Playlist { id: String, may_edit: bool },
}

#[derive(Debug, Clone)]
pub struct Section {
    pub part: Part,
    /// Place among the lists of the same part.
    pub n: usize,
    pub look: Look,
    /// Title, items, the look of the cards and what a click does. The id stays the same after a
    /// refresh. `link` is "See all".
    pub row: ItemRow,
    /// The first item in view.
    pub start: usize,
    pub within: Within,
}

impl Section {
    fn new(part: Part, n: usize, title: Title, look: Look, items: Vec<BaseItemDto>) -> Self {
        let row = ItemRow { id: format!("{part:?}{n}"), title, link: None, items: Arc::new(items), card: CardOptions::default(), click: CardAction::Link };
        Section { part, n, look, row, start: 0, within: Within::Nothing }
    }

    fn cards(part: Part, title: Title, items: Vec<BaseItemDto>, card: CardOptions) -> Self {
        let mut s = Self::new(part, 0, title, Look::Cards, items);
        s.row.card = CardOptions { show_title: true, center_text: true, ..card };
        s
    }

    fn click(mut self, click: CardAction) -> Self {
        self.row.click = click;
        self
    }

    fn look(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    pub fn failed(part: Part, n: usize) -> Self {
        Self::new(part, n, Title::Key("LoadPartFailed"), Look::Failed, vec![]).click(CardAction::None)
    }
}

/// Something to ask the server for.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Schedule { timer: String },
    NextUp,
    /// Seasons, episodes, tracks, what is in a collection or folder.
    Children,
    Playlist,
    ByName(usize, NameSection),
    /// The seasons beside this one, for the jump between them.
    Seasons,
    Upcoming,
    Guide,
    MoreFromSeason,
    MoreFromArtist,
    Lyrics,
    AdditionalParts,
    Extras,
    MusicVideos,
    Collections,
    Similar,
}

/// `manages_tv`: the user may plan recordings.
pub fn asks(item: &BaseItemDto, timer: Option<&SeriesTimerInfoDto>, manages_tv: bool) -> Vec<Ask> {
    if let Some(timer) = timer {
        return timer.id.clone().filter(|_| manages_tv).map(|timer| Ask::Schedule { timer }).into_iter().collect();
    }
    let kind = item.r#type.clone().unwrap_or(K::Unknown);
    let mut out = Vec::new();
    let mut add = |there: bool, ask: Ask| {
        if there {
            out.push(ask);
        }
    };
    add(kind == K::Series, Ask::NextUp);
    match kind {
        K::Playlist => add(true, Ask::Playlist),
        K::Studio | K::Person | K::Genre | K::MusicGenre | K::MusicArtist => {
            rules::items_by_name_sections(item).into_iter().enumerate().for_each(|(n, s)| add(true, Ask::ByName(n, s)));
        }
        _ => add(item.is_folder == Some(true), Ask::Children),
    }
    let some_artist = item.album_artists.as_ref().is_some_and(|a| !a.is_empty());
    let similar = [K::Movie, K::Trailer, K::Series, K::Program, K::Recording, K::MusicAlbum, K::MusicArtist, K::Playlist, K::Audio];
    add(kind == K::Season && item.series_id.is_some(), Ask::Seasons);
    add(kind == K::Series, Ask::Upcoming);
    add(kind == K::TvChannel, Ask::Guide);
    add(kind == K::Episode && item.series_id.is_some() && item.season_id.is_some(), Ask::MoreFromSeason);
    add(kind == K::MusicArtist || matches!(kind, K::Audio | K::MusicAlbum) && some_artist, Ask::MoreFromArtist);
    add(kind == K::Audio && item.has_lyrics == Some(true), Ask::Lyrics);
    add(item.part_count.is_some_and(|n| n > 1), Ask::AdditionalParts);
    add(item.special_feature_count.is_some_and(|n| n > 0), Ask::Extras);
    add(kind == K::MusicAlbum, Ask::MusicVideos);
    add(true, Ask::Collections);
    add(similar.contains(&kind), Ask::Similar);
    out
}

/// The parts that are known with the item itself: its people. Its chapters are
/// [`scenes`].
pub fn known(item: &BaseItemDto) -> Vec<Section> {
    let (cast, guests) = rules::split_people(item.people.as_deref().unwrap_or_default());
    let played = !matches!(item.media_type, Some(MediaType::Audio | MediaType::Book | MediaType::Photo)) && item.r#type != Some(K::MusicAlbum);
    let title = if played { "HeaderCastAndCrew" } else { "People" };
    [(Part::Cast, title, cast), (Part::GuestCast, "HeaderGuestCast", guests)]
        .into_iter()
        .filter(|(_, _, list)| !list.is_empty())
        .map(|(part, title, list)| {
            let items = list.iter().map(person).collect();
            let card = CardOptions { shape: CardShape::OverflowPortrait, cover_image: true, ..Default::default() };
            Section::cards(part, Title::Key(title), items, card).look(Look::People(Arc::new(list)))
        })
        .collect()
}

/// A person as an item, for its page and its menu.
fn person(e: &CastEntry) -> BaseItemDto {
    let p = &e.person;
    BaseItemDto {
        id: p.id.clone(),
        name: p.name.clone(),
        r#type: Some(K::Person),
        image_tags: p.primary_image_tag.clone().map(|t| [("Primary".to_owned(), t)].into()),
        image_blur_hashes: p.image_blur_hashes.clone(),
        primary_image_aspect_ratio: Some(2.0 / 3.0),
        ..Default::default()
    }
}

/// The chapters (ITEM-077), when they have pictures. Not of an episode that is hidden.
pub fn scenes(item: &BaseItemDto) -> Option<Section> {
    let chapters = item.chapters.clone().unwrap_or_default();
    chapters.first()?.image_tag.as_ref()?;
    Some(Section::new(Part::Scenes, 0, Title::Key("HeaderScenes"), Look::Scenes(Arc::new(chapters)), vec![]).click(CardAction::Play))
}

impl Ask {
    /// The part it fills. None: no part of the page.
    pub fn part(&self, item: &BaseItemDto) -> Option<Part> {
        Some(match self {
            Ask::Schedule { .. } => Part::Schedule,
            Ask::NextUp => Part::NextUp,
            Ask::Children => match item.r#type {
                Some(K::Season | K::MusicAlbum) => Part::List,
                Some(K::BoxSet) => Part::Collection,
                _ => Part::Children,
            },
            Ask::Playlist | Ask::ByName(..) => Part::List,
            Ask::Seasons => return None,
            Ask::Upcoming => Part::Upcoming,
            Ask::Guide => Part::Guide,
            Ask::MoreFromSeason => Part::MoreFromSeason,
            Ask::MoreFromArtist => Part::MoreFromArtist,
            Ask::Lyrics => Part::Lyrics,
            Ask::AdditionalParts => Part::AdditionalParts,
            Ask::Extras => Part::Extras,
            Ask::MusicVideos => Part::MusicVideos,
            Ask::Collections => Part::Collections,
            Ask::Similar => Part::Similar,
        })
    }

    /// Whether `section` is of this answer, and goes when it is not in the next one.
    pub fn owns(&self, item: &BaseItemDto, section: &Section) -> bool {
        self.part(item) == Some(section.part) && !matches!(self, Ask::ByName(n, _) if *n != section.n)
    }

    /// The page says so when it does not come. Others are extras: without an answer they stay away.
    pub fn is_needed(&self) -> bool {
        matches!(self, Ask::Children | Ask::Playlist | Ask::ByName(..))
    }

    /// Its answer is another one after something was marked or taken out of a list: which episode
    /// is next, how many are left, what is in the playlist.
    pub fn follows_marks(&self) -> bool {
        matches!(self, Ask::NextUp | Ask::Children | Ask::Playlist | Ask::Seasons | Ask::MoreFromSeason)
    }

    fn at(&self) -> usize {
        if let Ask::ByName(n, _) = self { *n } else { 0 }
    }

    /// In place of what did not come.
    pub fn failed(&self, item: &BaseItemDto) -> Option<Section> {
        self.part(item).filter(|_| self.is_needed()).map(|part| Section::failed(part, self.at()))
    }
}

/// Who asks.
pub struct Asker<'a> {
    pub client: &'a Client,
    pub user_id: String,
    /// Lists of episodes hold those that are not there too.
    pub missing_episodes: bool,
}

/// What the lists of a page need to know of their items.
fn base_fields() -> Vec<ItemFields> {
    vec![ItemFields::ItemCounts, ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload, ItemFields::MediaSourceCount]
}

fn items(answer: Result<BaseItemDtoQueryResult>) -> Result<Vec<BaseItemDto>> {
    Ok(answer?.items.unwrap_or_default())
}

fn id(of: &Option<String>) -> Result<String> {
    of.clone().ok_or_else(|| Error::Other("an item without an id".into()))
}

impl Asker<'_> {
    fn user(&self) -> Option<String> {
        Some(self.user_id.clone())
    }

    /// The seasons beside `season`, those without episodes too.
    pub async fn seasons(&self, season: &BaseItemDto) -> Result<Vec<BaseItemDto>> {
        let p = GetSeasonsParams { user_id: self.user(), fields: Some(vec![ItemFields::ItemCounts]), enable_images: Some(false), ..Default::default() };
        items(self.client.get_seasons(&id(&season.series_id)?, &p).await)
    }

    /// The sections of one answer. Empty: there is nothing of it.
    pub async fn sections(&self, ask: &Ask, item: &BaseItemDto) -> Result<Vec<Section>> {
        let own = id(&item.id)?;
        let found = match ask {
            Ask::Schedule { timer } => self.schedule(timer).await?,
            Ask::NextUp => self.next_up(own).await?,
            Ask::Children => return self.children(item, own).await,
            Ask::Playlist => return Ok(vec![self.playlist(own).await?]),
            Ask::ByName(n, list) => self.by_name(item, *n, list).await?,
            Ask::Seasons => None,
            Ask::Upcoming => self.upcoming(own).await?,
            Ask::Guide => self.guide(own).await?,
            Ask::MoreFromSeason => self.more_from_season(item).await?,
            Ask::MoreFromArtist => self.more_from_artist(item, own).await?,
            Ask::Lyrics => lyrics(self.client.get_lyrics(&own).await?),
            Ask::AdditionalParts => {
                let found = items(self.client.get_additional_part(&own, &GetAdditionalPartParams { user_id: self.user() }).await)?;
                Some(videos(Part::AdditionalParts, "HeaderAdditionalParts", found))
            }
            Ask::Extras => {
                let found = self.client.get_special_features(&own, &GetSpecialFeaturesParams { user_id: self.user() }).await?;
                Some(videos(Part::Extras, "SpecialFeatures", found))
            }
            Ask::MusicVideos => {
                let p = GetItemsParams {
                    user_id: self.user(),
                    sort_by: Some(vec![ItemSortBy::SortName]),
                    sort_order: Some(vec![SortOrder::Ascending]),
                    include_item_types: Some(vec![K::MusicVideo]),
                    recursive: Some(true),
                    fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload, ItemFields::MediaSourceCount]),
                    album_ids: Some(vec![own]),
                    ..Default::default()
                };
                Some(videos(Part::MusicVideos, "MusicVideos", items(self.client.get_items(&p).await)?))
            }
            Ask::Collections => self.collections(item, own).await?,
            Ask::Similar => self.similar(item, own).await?,
        };
        Ok(found.into_iter().filter(|s| !s.row.items.is_empty() || matches!(s.look, Look::Text(_))).collect())
    }

    async fn schedule(&self, timer: &str) -> Result<Option<Section>> {
        let p = GetTimersParams { series_timer_id: Some(timer.to_owned()), ..Default::default() };
        let timers = self.client.get_timers(&p).await?.items.unwrap_or_default();
        // The server may give those of other series too.
        let list = timers.iter().filter(|t| t.series_timer_id.as_deref() == Some(timer)).map(rules::timer_item).collect();
        Ok(Some(Section::new(Part::Schedule, 0, Title::Key("Schedule"), Look::Schedule, list).click(CardAction::None)))
    }

    async fn next_up(&self, series: String) -> Result<Option<Section>> {
        let p = GetNextUpParams { series_id: Some(series), user_id: self.user(), fields: Some(vec![ItemFields::MediaSourceCount]), ..Default::default() };
        let card = CardOptions { shape: CardShape::OverflowBackdrop, overlay_play_button: true, ..Default::default() };
        Ok(Some(Section::cards(Part::NextUp, Title::Key("NextUp"), items(self.client.get_next_up(&p).await)?, card)))
    }

    async fn children(&self, item: &BaseItemDto, own: String) -> Result<Vec<Section>> {
        let (user_id, mut fields) = (self.user(), base_fields());
        let kind = item.r#type.clone().unwrap_or(K::Unknown);
        let title = Title::Key;
        Ok(match kind {
            K::Series => {
                let p = GetSeasonsParams { user_id, fields: Some(fields), ..Default::default() };
                let card = CardOptions { shape: CardShape::OverflowPortrait, overlay_play_button: true, ..Default::default() };
                vec![Section::cards(Part::Children, title("HeaderSeasons"), items(self.client.get_seasons(&own, &p).await)?, card).look(Look::Grid)]
            }
            K::Season => {
                fields.push(ItemFields::Overview);
                let p = GetEpisodesParams { season_id: Some(own), user_id, fields: Some(fields), ..Default::default() };
                let list = items(self.client.get_episodes(&id(&item.series_id)?, &p).await)?;
                vec![Section::new(Part::List, 0, title("Episodes"), Look::Episodes, list)]
            }
            _ => {
                use ItemSortBy::{IndexNumber, ParentIndexNumber, SortName};
                let sort_by = match kind {
                    K::MusicAlbum => Some(vec![ParentIndexNumber, IndexNumber, SortName]),
                    // As the user arranged it.
                    K::BoxSet => None,
                    _ => Some(vec![SortName]),
                };
                let p = GetItemsParams { parent_id: Some(own.clone()), user_id, sort_by, fields: Some(fields), ..Default::default() };
                let list = items(self.client.get_items(&p).await)?;
                match kind {
                    K::MusicAlbum => {
                        let look = Look::Tracks { artists: rules::show_artist_column(&list), discs: rules::show_disc_headers(&list) };
                        vec![Section::new(Part::List, 0, title("HeaderTracks"), look, list).click(CardAction::PlayAllFromHere)]
                    }
                    K::BoxSet => collection(own, &list),
                    _ if list.is_empty() => vec![],
                    _ => {
                        let card = CardOptions { shape: CardShape::AutoVertical, ..Default::default() };
                        vec![Section::cards(Part::Children, title("Items"), list, card).look(Look::Grid)]
                    }
                }
            }
        })
    }

    async fn playlist(&self, own: String) -> Result<Section> {
        let p = GetPlaylistItemsParams {
            user_id: self.user(),
            fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::MediaSourceCount, ItemFields::Chapters, ItemFields::Trickplay]),
            enable_image_types: Some(vec![ImageType::Primary, ImageType::Backdrop, ImageType::Banner, ImageType::Thumb]),
            ..Default::default()
        };
        let (list, may_edit) = tokio::join!(self.client.get_playlist_items(&own, &p), playlist_right(self.client, &own, &self.user_id));
        let mut section = Section::new(Part::List, 0, Title::Key("Items"), Look::Playlist, items(list)?).click(CardAction::PlayAllFromHere);
        section.within = Within::Playlist { id: own, may_edit };
        Ok(section)
    }

    async fn by_name(&self, item: &BaseItemDto, n: usize, list: &NameSection) -> Result<Option<Section>> {
        let limit = list.limit.unwrap_or(100);
        let fields = Some(vec![ItemFields::ParentId, ItemFields::PrimaryImageAspectRatio]);
        let answer = if list.kind == K::MusicArtist {
            let p = GetPersonsParams { user_id: self.user(), person_types: Some(vec!["AlbumArtist".into()]), limit: Some(limit), fields, ..Default::default() };
            self.client.get_persons(&p).await?
        } else {
            let mut p = GetItemsParams {
                user_id: self.user(),
                recursive: Some(true),
                sort_order: Some(list.sort_order.clone()),
                sort_by: Some(list.sort_by.clone()),
                include_item_types: Some(vec![list.kind.clone()]),
                fields,
                limit: Some(limit),
                start_index: Some(0),
                collapse_box_set_items: Some(false),
                is_missing: (list.kind == K::Episode && !self.missing_episodes).then_some(false),
                ..Default::default()
            };
            let own = item.id.clone().map(|id| vec![id]);
            match item.r#type {
                Some(K::Person) => p.person_ids = own,
                Some(K::Genre | K::MusicGenre) => p.genres = item.name.clone().map(|n| vec![n]),
                Some(K::Studio) => p.studio_ids = own,
                Some(K::MusicArtist) if list.kind == K::MusicVideo => p.artist_ids = own,
                Some(K::MusicArtist) => p.album_artist_ids = own,
                _ => {}
            }
            self.client.get_items(&p).await?
        };
        let more = list.limit.is_some() && answer.total_record_count.unwrap_or(0) > limit;
        let mut section = Section::cards(Part::List, Title::Key(list.title_key), answer.items.unwrap_or_default(), name_card(&list.kind)).look(Look::Grid);
        section.n = n;
        section.row.id = format!("{:?}{n}", Part::List);
        section.row.link = more.then(|| rules::more_route(item, &list.kind));
        Ok(Some(section))
    }

    async fn upcoming(&self, series: String) -> Result<Option<Section>> {
        let p = GetLiveTvProgramsParams {
            user_id: self.user(),
            image_type_limit: Some(1),
            has_aired: Some(false),
            sort_by: Some(vec![ItemSortBy::StartDate]),
            enable_total_record_count: Some(false),
            limit: Some(50),
            enable_user_data: Some(false),
            fields: Some(vec![ItemFields::ChannelInfo, ItemFields::ChannelImage]),
            library_series_id: Some(series),
            ..Default::default()
        };
        let list = items(self.client.get_live_tv_programs(&p).await)?;
        Ok(Some(Section::new(Part::Upcoming, 0, Title::Key("HeaderUpcomingOnTV"), Look::Schedule, list)))
    }

    async fn guide(&self, channel: String) -> Result<Option<Section>> {
        let p = GetLiveTvProgramsParams {
            channel_ids: Some(vec![channel]),
            user_id: self.user(),
            has_aired: Some(false),
            sort_by: Some(vec![ItemSortBy::StartDate]),
            enable_total_record_count: Some(false),
            enable_images: Some(false),
            image_type_limit: Some(0),
            enable_user_data: Some(false),
            ..Default::default()
        };
        Ok(Some(Section::new(Part::Guide, 0, Title::None, Look::Guide, items(self.client.get_live_tv_programs(&p).await)?)))
    }

    async fn more_from_season(&self, item: &BaseItemDto) -> Result<Option<Section>> {
        let p = GetEpisodesParams { season_id: item.season_id.clone(), user_id: self.user(), fields: Some(base_fields()), ..Default::default() };
        let list = items(self.client.get_episodes(&id(&item.series_id)?, &p).await)?;
        if list.len() < 2 {
            return Ok(None);
        }
        let start = rules::season_start(&list, item.id.as_deref());
        let title = Title::KeyArgs("MoreFromValue", vec![item.season_name.clone().unwrap_or_default()]);
        let card = CardOptions { shape: CardShape::OverflowBackdrop, overlay_play_button: true, ..Default::default() };
        Ok(Some(Section { start, ..Section::cards(Part::MoreFromSeason, title, list, card) }))
    }

    /// Other albums of the artist; for an artist those of others they are on.
    async fn more_from_artist(&self, item: &BaseItemDto, own: String) -> Result<Option<Section>> {
        let artist = item.r#type == Some(K::MusicArtist);
        let by = item.album_artists.as_deref().unwrap_or_default();
        let ids = by.iter().filter_map(|a| a.id.clone()).collect();
        let p = GetItemsParams {
            user_id: self.user(),
            include_item_types: Some(vec![K::MusicAlbum]),
            recursive: Some(true),
            exclude_item_ids: Some(vec![own.clone()]),
            sort_by: Some(vec![ItemSortBy::PremiereDate, ItemSortBy::ProductionYear, ItemSortBy::SortName]),
            sort_order: Some(vec![SortOrder::Descending]),
            contributing_artist_ids: artist.then(|| vec![own]),
            album_artist_ids: (!artist).then_some(ids),
            ..Default::default()
        };
        let name = by.first().and_then(|a| a.name.clone()).unwrap_or_default();
        let title = if artist { Title::Key("HeaderAppearsOn") } else { Title::KeyArgs("MoreFromValue", vec![name]) };
        let cover_image = artist || item.r#type == Some(K::MusicAlbum);
        let card = CardOptions { shape: CardShape::AutoOverflow, cover_image, overlay_play_button: true, show_year: true, ..Default::default() };
        Ok(Some(Section::cards(Part::MoreFromArtist, title, items(self.client.get_items(&p).await)?, card)))
    }

    async fn collections(&self, item: &BaseItemDto, own: String) -> Result<Option<Section>> {
        let p = GetItemCollectionsParams { user_id: self.user(), fields: Some(vec![ItemFields::PrimaryImageAspectRatio]), ..Default::default() };
        let list = items(self.client.get_item_collections(&own, &p).await)?;
        let card = CardOptions { shape: CardShape::OverflowPortrait, cover_image: true, show_year: is_film(item), ..Default::default() };
        Ok(Some(Section::cards(Part::Collections, Title::Key("Collections"), list, card)))
    }

    async fn similar(&self, item: &BaseItemDto, own: String) -> Result<Option<Section>> {
        let album = item.r#type == Some(K::MusicAlbum);
        let artist = item.album_artists.iter().flatten().next().and_then(|a| a.id.clone());
        let p = GetSimilarItemsParams {
            user_id: self.user(),
            limit: Some(12),
            fields: Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete]),
            exclude_artist_ids: artist.filter(|_| album).map(|id| vec![id]),
        };
        let card = CardOptions {
            shape: CardShape::AutoOverflow,
            show_parent_title: album,
            cover_image: album || item.r#type == Some(K::MusicArtist),
            overlay_play_button: true,
            show_year: is_film(item),
            ..Default::default()
        };
        Ok(Some(Section::cards(Part::Similar, Title::Key("HeaderMoreLikeThis"), items(self.client.get_similar_items(&own, &p).await)?, card)))
    }
}

/// The year stands under what is like these.
fn is_film(item: &BaseItemDto) -> bool {
    matches!(item.r#type, Some(K::Movie | K::Trailer | K::Series))
}

fn videos(part: Part, title: &'static str, items: Vec<BaseItemDto>) -> Section {
    let card = CardOptions { shape: CardShape::AutoOverflow, show_runtime: true, overlay_more_button: true, ..Default::default() };
    Section::cards(part, Title::Key(title), items, card).click(CardAction::Play)
}

fn lyrics(l: LyricDto) -> Option<Section> {
    let text = l.lyrics.unwrap_or_default().into_iter().map(|l| l.text.unwrap_or_default()).collect::<Vec<_>>().join("\n");
    (!text.trim().is_empty()).then(|| Section::new(Part::Lyrics, 0, Title::Key("Lyrics"), Look::Text(text), vec![]).click(CardAction::None))
}

/// One grid for every kind; an empty collection has one empty grid.
fn collection(own: String, items: &[BaseItemDto]) -> Vec<Section> {
    let one = |(n, g): (usize, rules::Group)| {
        let list = g.items.iter().map(|i| items[*i].clone()).collect();
        let shape = if g.square { CardShape::Square } else { CardShape::Portrait };
        let card = CardOptions { shape, show_year: g.show_year, overlay_more_button: true, ..Default::default() };
        let mut s = Section::cards(Part::Collection, Title::Key(g.title_key), list, card).look(Look::Grid);
        (s.n, s.row.id, s.within) = (n, format!("{:?}{}", Part::Collection, g.title_key), Within::Collection(own.clone()));
        s
    };
    rules::collection_groups(items).into_iter().enumerate().map(one).collect()
}

/// The cards of what a person was in (ITEM-071).
fn name_card(kind: &K) -> CardOptions {
    let o = |shape| CardOptions { shape, ..Default::default() };
    let (wide, tall, square) = (CardShape::OverflowBackdrop, CardShape::OverflowPortrait, CardShape::OverflowSquare);
    match kind {
        K::Program => CardOptions { overlay_more_button: true, prefer_thumb: PreferThumb::Yes, show_air_time: true, show_air_date_time: true, show_channel_name: true, ..o(wide) },
        K::Movie | K::AudioBook | K::Book => CardOptions { overlay_more_button: true, show_year: true, ..o(tall) },
        K::MusicVideo => CardOptions { overlay_play_button: true, ..o(wide) },
        K::Trailer => CardOptions { overlay_play_button: true, ..o(tall) },
        K::Series => CardOptions { overlay_more_button: true, ..o(tall) },
        K::MusicAlbum => CardOptions { show_year: true, cover_image: true, overlay_play_button: true, ..o(square) },
        K::MusicArtist => CardOptions { show_parent_title: true, cover_image: true, overlay_play_button: true, ..o(square) },
        K::Episode => CardOptions { show_parent_title: true, overlay_play_button: true, ..o(wide) },
        _ => CardOptions::default(),
    }
}

/// `new` in its place. What `ask` had on the page before goes.
pub fn put(sections: &mut Vec<Section>, ask: &Ask, item: &BaseItemDto, new: Vec<Section>) {
    sections.retain(|s| !ask.owns(item, s));
    new.into_iter().for_each(|s| insert(sections, s));
}

pub fn insert(sections: &mut Vec<Section>, s: Section) {
    let at = sections.partition_point(|o| (o.part, o.n) <= (s.part, s.n));
    sections.insert(at, s);
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{BaseItemPerson, NameGuidPair, PersonKind};

    use super::*;

    fn item(kind: K) -> BaseItemDto {
        BaseItemDto { id: Some("i".into()), r#type: Some(kind), ..Default::default() }
    }

    fn folder(kind: K) -> BaseItemDto {
        BaseItemDto { is_folder: Some(true), ..item(kind) }
    }

    #[test]
    fn what_each_kind_asks_for() {
        let of = |i: &BaseItemDto| asks(i, None, true);
        let film = BaseItemDto { part_count: Some(2), special_feature_count: Some(1), ..item(K::Movie) };
        assert_eq!(of(&film), [Ask::AdditionalParts, Ask::Extras, Ask::Collections, Ask::Similar]);
        assert_eq!(of(&folder(K::Series)), [Ask::NextUp, Ask::Children, Ask::Upcoming, Ask::Collections, Ask::Similar]);
        let season = BaseItemDto { series_id: Some("s".into()), ..folder(K::Season) };
        assert_eq!(of(&season), [Ask::Children, Ask::Seasons, Ask::Collections]);
        let episode = BaseItemDto { series_id: Some("s".into()), season_id: Some("n".into()), ..item(K::Episode) };
        assert_eq!(of(&episode), [Ask::MoreFromSeason, Ask::Collections]);
        assert_eq!(of(&folder(K::Playlist)), [Ask::Playlist, Ask::Collections, Ask::Similar]);
        let song = BaseItemDto { has_lyrics: Some(true), album_artists: Some(vec![NameGuidPair::default()]), ..item(K::Audio) };
        assert_eq!(of(&song), [Ask::MoreFromArtist, Ask::Lyrics, Ask::Collections, Ask::Similar]);
        assert_eq!(of(&folder(K::MusicAlbum)), [Ask::Children, Ask::MusicVideos, Ask::Collections, Ask::Similar]);
        assert!(matches!(of(&item(K::Person))[..], [Ask::ByName(0, _), Ask::ByName(1, _), Ask::Collections]));
    }

    #[test]
    fn a_planned_series_has_a_schedule_only() {
        let timer = SeriesTimerInfoDto { id: Some("t".into()), ..Default::default() };
        assert_eq!(asks(&item(K::Program), Some(&timer), true), [Ask::Schedule { timer: "t".into() }]);
        assert_eq!(asks(&item(K::Program), Some(&timer), false), []);
    }

    #[test]
    fn people_and_guests() {
        let p = |name: &str, kind| BaseItemPerson { id: Some(name.into()), name: Some(name.into()), r#type: Some(kind), ..Default::default() };
        let film = BaseItemDto { people: Some(vec![p("a", PersonKind::Actor), p("g", PersonKind::GuestStar)]), ..item(K::Movie) };
        let s = known(&film);
        assert_eq!(s.iter().map(|s| (s.part, s.row.title.clone())).collect::<Vec<_>>(), [(Part::Cast, Title::Key("HeaderCastAndCrew")), (Part::GuestCast, Title::Key("HeaderGuestCast"))]);
        assert_eq!(s[0].row.items[0].r#type, Some(K::Person));
        let book = BaseItemDto { media_type: Some(MediaType::Book), ..film };
        assert_eq!(known(&book)[0].row.title, Title::Key("People"));
        assert!(known(&item(K::Movie)).is_empty());
    }

    #[test]
    fn scenes_need_pictures() {
        let chapter = |tag: Option<&str>| ChapterInfo { image_tag: tag.map(Into::into), ..Default::default() };
        let of = |c| scenes(&BaseItemDto { chapters: Some(c), ..item(K::Movie) });
        assert!(of(vec![]).is_none() && of(vec![chapter(None)]).is_none());
        assert!(matches!(of(vec![chapter(Some("t")), chapter(None)]).unwrap().look, Look::Scenes(c) if c.len() == 2));
    }

    #[test]
    fn answers_find_their_place() {
        let film = item(K::Movie);
        let row = |part, n: usize| Section::new(part, n, Title::None, Look::Cards, vec![item(K::Movie)]);
        let mut page = Vec::new();
        put(&mut page, &Ask::Similar, &film, vec![row(Part::Similar, 0)]);
        put(&mut page, &Ask::Extras, &film, vec![row(Part::Extras, 0)]);
        let list = |n| Ask::ByName(n, rules::items_by_name_sections(&film)[0].clone());
        put(&mut page, &list(1), &film, vec![row(Part::List, 1)]);
        put(&mut page, &list(0), &film, vec![list(0).failed(&film).unwrap()]);
        let order = |page: &[Section]| page.iter().map(|s| (s.part, s.n)).collect::<Vec<_>>();
        assert_eq!(order(&page), [(Part::List, 0), (Part::List, 1), (Part::Extras, 0), (Part::Similar, 0)]);
        assert!(page[0].look == Look::Failed && Ask::Similar.failed(&film).is_none());
        // The answer to a second try takes the place of the failure, and an empty one clears it.
        put(&mut page, &list(0), &film, vec![row(Part::List, 0)]);
        put(&mut page, &Ask::Extras, &film, vec![]);
        assert_eq!(order(&page), [(Part::List, 0), (Part::List, 1), (Part::Similar, 0)]);
        assert_eq!(page[0].look, Look::Cards);
        assert!(Part::List.comes_first() && !Part::Children.comes_first());
    }
}
