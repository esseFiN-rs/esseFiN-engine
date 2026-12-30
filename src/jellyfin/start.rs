//! What a press on "Play" starts. The pages decide it, the player does it.

use jellyfin_api::generated::api::{GetChannelParams, GetInstantMixFromItemParams, GetLocalTrailersParams, GetThemeMediaParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, ItemSortBy, MediaUrl};
use media_rules::play::saved_position;
use media_rules::problem::{LoadProblem, load_problem};
use media_rules::show::Show;
use media_rules::tracks::OwnChoice;

use super::session::Session;

/// The key of a text to say in passing: it could not be started.
pub type NoStart = &'static str;

/// Handed to the player as it is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Start {
    pub items: Vec<BaseItemDto>,
    /// The first of them that plays.
    pub index: usize,
    /// None: the player decides, for a series by what was watched of it.
    pub at: Option<i64>,
    /// `at` is where the user stopped: the player goes back a little from there.
    pub resume: bool,
    pub shuffle: bool,
    /// The version, when there is a choice.
    pub source: Option<String>,
    /// Only what the user picked on the page; everything else is up to the player.
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
}

impl Start {
    /// From where the user stopped.
    pub fn resume(item: BaseItemDto) -> Self {
        let at = saved_position(&item);
        Start { at, resume: at.is_some(), ..Self::from(item) }
    }

    pub fn from_beginning(item: BaseItemDto) -> Self {
        Start { at: Some(0), ..Self::from(item) }
    }

    pub fn shuffled(item: BaseItemDto) -> Self {
        Start { shuffle: true, ..Self::from(item) }
    }

    /// A list from one of its items on.
    pub fn list(items: Vec<BaseItemDto>, index: usize) -> Self {
        Start { items, index, ..Default::default() }
    }

    /// A subtitle track picked on the page counts as one picked in the player. To be called when
    /// it starts on this device.
    pub fn remember(&self, memory: &dyn Remembered) {
        if let (Some(index), Some(item)) = (self.subtitle, self.items.get(self.index)) {
            let first = || item.media_sources.as_ref()?.first()?.id.as_deref();
            memory.subtitle_picked(item, self.source.as_deref().or_else(first), index);
        }
    }
}

impl From<BaseItemDto> for Start {
    fn from(item: BaseItemDto) -> Self {
        Start { items: vec![item], ..Default::default() }
    }
}

/// The text for an answer that did not come; `other` unless the item is gone.
pub(crate) fn failed(what: &str, e: &jellyfin_api::Error, other: NoStart) -> NoStart {
    log::warn!("{what}: {e}");
    if load_problem(e) == LoadProblem::Gone { "ItemGone" } else { other }
}

/// A program plays the channel it is on.
pub async fn channel_of(session: &Session, program: &BaseItemDto) -> Result<Start, NoStart> {
    let id = program.channel_id.as_deref().ok_or("OpenItemFailed")?;
    let channel = session.client.get_channel(id, &GetChannelParams { user_id: Some(session.user_id()) }).await;
    channel.map(Start::from).map_err(|e| failed("channel", &e, "OpenItemFailed"))
}

/// Music like this song, album, artist or genre.
pub async fn mix(session: &Session, item: &BaseItemDto) -> Result<Start, NoStart> {
    let p = GetInstantMixFromItemParams { user_id: Some(session.user_id()), limit: Some(200), ..Default::default() };
    let songs = session.client.get_instant_mix_from_item(item.id.as_deref().unwrap_or_default(), &p).await;
    let songs = songs.map_err(|e| failed("mix", &e, "MixFailed"))?.items.unwrap_or_default();
    if songs.is_empty() { Err("MixFailed") } else { Ok(Start::list(songs, 0)) }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Trailers {
    OnServer(Start),
    /// Addresses in the web. The player knows which of them it can play; when it can play none,
    /// the first opens in the browser.
    InWeb(Vec<MediaUrl>),
}

pub async fn trailers(session: &Session, item: &BaseItemDto) -> Result<Trailers, NoStart> {
    if item.local_trailer_count.is_none_or(|n| n <= 0) {
        // They come from whoever wrote the metadata.
        let opens = |t: &&MediaUrl| t.url.as_deref().and_then(|u| url::Url::parse(u).ok()).is_some_and(|u| matches!(u.scheme(), "http" | "https"));
        let named = |t: &MediaUrl| MediaUrl { name: t.name.clone().or(item.name.clone()), url: t.url.clone() };
        let list: Vec<MediaUrl> = item.remote_trailers.iter().flatten().filter(opens).map(named).collect();
        return if list.is_empty() { Err("TrailerFailed") } else { Ok(Trailers::InWeb(list)) };
    }
    let p = GetLocalTrailersParams { user_id: Some(session.user_id()) };
    let found = session.client.get_local_trailers(item.id.as_deref().unwrap_or_default(), &p).await;
    let found = found.map_err(|e| failed("trailers", &e, "TrailerFailed"))?;
    if found.is_empty() { Err("TrailerFailed") } else { Ok(Trailers::OnServer(Start::list(found, 0))) }
}

/// What plays quietly behind a page (ITEM-009). When it starts and stops is up to the player: not
/// over something else, and no second time for the same `owner`, as from a series to its season.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub items: Vec<BaseItemDto>,
    /// Behind the page, else music.
    pub video: bool,
    pub owner: Option<String>,
}

/// None: there is none, or the user wants none.
pub async fn theme(session: &Session, item: &BaseItemDto) -> Option<Theme> {
    let (videos, songs) = (session.settings.enable_theme_videos(), session.settings.enable_theme_songs());
    let without = [K::CollectionFolder, K::UserView, K::Person, K::Program, K::TvChannel, K::Channel];
    if !(videos || songs) || item.collection_type.is_some() || item.r#type.as_ref().is_none_or(|k| without.contains(k)) {
        return None;
    }
    let p = GetThemeMediaParams { user_id: Some(session.user_id()), inherit_from_parent: Some(true), sort_by: Some(vec![ItemSortBy::Random]), ..Default::default() };
    let found = session.client.get_theme_media(item.id.as_deref()?, &p).await;
    let found = found.inspect_err(|e| log::warn!("theme: {e}")).ok()?;
    let of = |wanted: bool, video, r: Option<jellyfin_api::models::ThemeMediaResult>| {
        let r = r.filter(|_| wanted)?;
        let items = r.items.filter(|i| !i.is_empty())?;
        Some(Theme { items, video, owner: r.owner_id })
    };
    of(videos, true, found.theme_videos_result).or_else(|| of(songs, false, found.theme_songs_result))
}

/// What the player remembers of earlier choices (KUR-116…KUR-122). The player keeps it, in
/// Kurara's files ([`Memories`](crate::video::memories::Memories)); the pages only ask. Nothing is
/// remembered by [`Nothing`].
pub trait Remembered {
    /// What was chosen for the show of this item, as far as the user's options allow it.
    fn show(&self, _item: &BaseItemDto) -> Option<Show> {
        None
    }

    /// What the item remembers of the subtitle files the user added.
    fn own(&self, _item: &BaseItemDto, _source: Option<&str>) -> OwnChoice {
        OwnChoice::None
    }

    /// The subtitle files the user added, as tracks.
    fn own_tracks(&self, _item: &BaseItemDto, _source: Option<&str>) -> Vec<jellyfin_api::models::MediaStream> {
        vec![]
    }

    /// The user picked this subtitle track, or -1 for none.
    fn subtitle_picked(&self, _item: &BaseItemDto, _source: Option<&str>, _index: i32) {}
}

/// Remembers nothing.
pub struct Nothing;

impl Remembered for Nothing {}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use jellyfin_api::models::{MediaSourceInfo, UserItemDataDto};

    use super::*;

    fn film(position: i64) -> BaseItemDto {
        let source = |id: &str| MediaSourceInfo { id: Some(id.into()), ..Default::default() };
        BaseItemDto {
            id: Some("f".into()),
            user_data: Some(UserItemDataDto { playback_position_ticks: Some(position), ..Default::default() }),
            media_sources: Some(vec![source("a"), source("b")]),
            ..Default::default()
        }
    }

    #[test]
    fn where_it_starts() {
        let of = |s: &Start| (s.at, s.resume);
        assert_eq!(of(&Start::resume(film(9))), (Some(9), true));
        assert_eq!(of(&Start::resume(film(0))), (None, false));
        assert_eq!(of(&Start::from_beginning(film(9))), (Some(0), false));
    }

    #[test]
    fn only_a_picked_subtitle_is_remembered() {
        #[derive(Default)]
        struct Memory(RefCell<Vec<(Option<String>, i32)>>);
        impl Remembered for Memory {
            fn subtitle_picked(&self, _: &BaseItemDto, source: Option<&str>, index: i32) {
                self.0.borrow_mut().push((source.map(Into::into), index));
            }
        }
        let memory = Memory::default();
        let start = Start::from(film(0));
        start.remember(&memory);
        Start { subtitle: Some(-1), ..start.clone() }.remember(&memory);
        Start { subtitle: Some(3), source: Some("b".into()), ..start }.remember(&memory);
        assert_eq!(*memory.0.borrow(), [(Some("a".into()), -1), (Some("b".into()), 3)]);
    }
}
