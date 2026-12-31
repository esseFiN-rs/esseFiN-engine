//! Which requests a search makes, and the groups that come of their answers.

use std::sync::Arc;

use jellyfin_api::generated::api::{GetItemsParams, GetPersonsParams, GetStudiosParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, ItemFields, ItemSortBy, MediaType};
use jellyfin_api::{Client, Result};

use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::rows::{CardAction, ItemRow, Title};

/// Where it looks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scope {
    /// A library. None: everywhere.
    pub parent_id: Option<String>,
    /// What that library is: "movies", "livetv".
    pub collection_type: Option<String>,
}

/// The order of the groups (SHELL-111), by the keys of their titles.
pub const ORDER: &[&str] = &[
    "Movies", "Shows", "Episodes", "People", "Studios", "Playlists", "Artists", "Albums", "Songs", "HeaderVideos", "Programs", "Channels",
    "HeaderPhotoAlbums", "Photos", "HeaderAudioBooks", "Books", "Collections",
];

/// The groups shown before all requests are answered. They come from one request and nothing ever
/// stands above them, so what follows does not push them down.
const FIRST: &[&str] = &["Movies", "Shows", "Episodes"];

/// So many of a group are shown at first.
const SHOWN: usize = 30;

/// One kind of result.
#[derive(Debug, Clone)]
pub struct Group {
    /// The first ones, or all ([`Search::show_all`](super::Search::show_all)). Its id is the key of its title.
    pub row: ItemRow,
    /// Everything that was found.
    pub all: Arc<Vec<BaseItemDto>>,
}

impl Group {
    fn new(key: &'static str, items: Vec<BaseItemDto>, card: CardOptions) -> Self {
        let all = Arc::new(items);
        let first = if all.len() > SHOWN { Arc::new(all[..SHOWN].to_vec()) } else { all.clone() };
        Group { row: ItemRow { id: key.into(), title: Title::Key(key), link: None, items: first, card, click: CardAction::Link }, all }
    }

    /// How many are not shown.
    pub fn more(&self) -> usize {
        self.all.len() - self.row.items.len()
    }

    /// Everything is shown because it was asked for.
    pub fn unfolded(&self) -> bool {
        self.more() == 0 && self.all.len() > SHOWN
    }

    pub(super) fn show_all(&mut self) {
        self.row.items = self.all.clone();
    }
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // Seven at a time, and nearly always the large one.
enum Ask {
    Persons(GetPersonsParams),
    Studios(GetStudiosParams),
    Items(GetItemsParams),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    Cover,
    Studio,
    WithParent,
    Program,
    ProgramFilm,
    /// By the kind of the items.
    OfKind,
}

/// One request.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// Its title, when the answer is one group.
    key: &'static str,
    ask: Ask,
    /// The answer has several kinds: a group for each, in this order.
    kinds: Vec<K>,
    look: Look,
}

/// What the answers must tell of every item.
fn fields() -> Option<Vec<ItemFields>> {
    Some(vec![ItemFields::PrimaryImageAspectRatio, ItemFields::MediaSourceCount, ItemFields::CanDelete, ItemFields::CanDownload])
}

fn items(user: &str, term: &str) -> GetItemsParams {
    GetItemsParams {
        user_id: Some(user.to_owned()),
        limit: Some(100),
        fields: fields(),
        enable_total_record_count: Some(false),
        image_type_limit: Some(1),
        recursive: Some(true),
        search_term: Some(term.to_owned()),
        ..Default::default()
    }
}

fn persons(user: &str, term: &str) -> GetPersonsParams {
    GetPersonsParams { user_id: Some(user.to_owned()), limit: Some(100), fields: fields(), image_type_limit: Some(1), search_term: Some(term.to_owned()), ..Default::default() }
}

/// SHELL-109.
fn kinds(collection_type: Option<&str>) -> Vec<K> {
    match collection_type {
        Some("movies") => vec![K::Movie],
        Some("tvshows") => vec![K::Series, K::Episode],
        Some("music") => vec![K::Playlist, K::MusicAlbum, K::Audio],
        _ => {
            use K::{Audio, AudioBook, Book, BoxSet, Episode, Movie, MusicAlbum, Photo, PhotoAlbum, Playlist, Series, TvChannel};
            vec![Movie, Series, Episode, Playlist, MusicAlbum, Audio, TvChannel, PhotoAlbum, Photo, AudioBook, Book, BoxSet]
        }
    }
}

fn title(kind: &K) -> &'static str {
    match kind {
        K::Movie => "Movies",
        K::Series => "Shows",
        K::Episode => "Episodes",
        K::Playlist => "Playlists",
        K::MusicAlbum => "Albums",
        K::Audio => "Songs",
        K::TvChannel => "Channels",
        K::PhotoAlbum => "HeaderPhotoAlbums",
        K::Photo => "Photos",
        K::AudioBook => "HeaderAudioBooks",
        K::Book => "Books",
        K::BoxSet => "Collections",
        _ => "",
    }
}

/// Everything that is asked for a text (SHELL-108, SHELL-110). `missing_episodes`: the user wants
/// to see those that are not there too.
pub fn queries(scope: &Scope, term: &str, user: &str, missing_episodes: bool) -> Vec<Query> {
    let (of, parent_id) = (scope.collection_type.as_deref(), scope.parent_id.clone());
    if of == Some("livetv") {
        return live_tv(term, user);
    }
    let one = |key, ask, look| Query { key, ask, kinds: vec![], look };
    let programs = GetItemsParams { include_item_types: Some(vec![K::LiveTvProgram]), parent_id: parent_id.clone(), ..items(user, term) };
    let videos = GetItemsParams {
        media_types: Some(vec![MediaType::Video]),
        exclude_item_types: Some(vec![K::Movie, K::Episode, K::TvChannel]),
        parent_id: parent_id.clone(),
        ..items(user, term)
    };
    let artists = || Some(vec!["Artist".to_owned(), "AlbumArtist".to_owned()]);
    let studios = GetStudiosParams {
        user_id: Some(user.to_owned()),
        limit: Some(100),
        fields: fields(),
        enable_total_record_count: Some(false),
        image_type_limit: Some(1),
        parent_id: parent_id.clone(),
        search_term: Some(term.to_owned()),
        ..Default::default()
    };
    let kinds = kinds(of);
    let main = GetItemsParams {
        include_item_types: Some(kinds.clone()),
        parent_id,
        limit: Some(800),
        is_missing: (kinds.contains(&K::Episode) && !missing_episodes).then_some(false),
        ..items(user, term)
    };
    // (What is shown first is asked for first.)
    let mut out = vec![Query { key: "", ask: Ask::Items(main), kinds, look: Look::OfKind }];
    if of.is_none() {
        out.push(one("Programs", Ask::Items(programs), Look::Program));
        out.push(one("HeaderVideos", Ask::Items(videos), Look::WithParent));
    }
    if matches!(of, None | Some("movies" | "tvshows")) {
        // (The server knows no people of one library.)
        out.push(one("Artists", Ask::Persons(GetPersonsParams { person_types: artists(), ..persons(user, term) }), Look::Cover));
        out.push(one("People", Ask::Persons(GetPersonsParams { exclude_person_types: artists(), ..persons(user, term) }), Look::Cover));
        out.push(one("Studios", Ask::Studios(studios), Look::Studio));
    }
    out
}

fn live_tv(term: &str, user: &str) -> Vec<Query> {
    let programs = GetItemsParams { include_item_types: Some(vec![K::LiveTvProgram]), ..items(user, term) };
    let yes = Some(true);
    let no = GetItemsParams { is_movie: Some(false), is_series: Some(false), is_sports: Some(false), is_kids: Some(false), is_news: Some(false), ..programs.clone() };
    let channels = GetItemsParams { include_item_types: Some(vec![K::TvChannel]), ..items(user, term) };
    [
        ("Movies", GetItemsParams { is_movie: yes, ..programs.clone() }, Look::ProgramFilm),
        ("Episodes", GetItemsParams { is_series: yes, ..no.clone() }, Look::Program),
        ("Sports", GetItemsParams { is_sports: yes, ..programs.clone() }, Look::Program),
        ("Kids", GetItemsParams { is_kids: yes, ..programs.clone() }, Look::Program),
        ("News", GetItemsParams { is_news: yes, ..programs }, Look::Program),
        ("Programs", no, Look::Program),
        ("Channels", channels, Look::Plain),
    ]
    .into_iter()
    .map(|(key, p, look)| Query { key, ask: Ask::Items(p), kinds: vec![], look })
    .collect()
}

/// Names for an empty field (SHELL-105).
pub fn suggestions(scope: &Scope, user: &str) -> GetItemsParams {
    GetItemsParams {
        user_id: Some(user.to_owned()),
        sort_by: Some(vec![ItemSortBy::IsFavoriteOrLiked, ItemSortBy::Random]),
        include_item_types: Some(vec![K::Movie, K::Series, K::MusicArtist]),
        limit: Some(20),
        recursive: Some(true),
        image_type_limit: Some(0),
        enable_images: Some(false),
        parent_id: scope.parent_id.clone(),
        enable_total_record_count: Some(false),
        ..Default::default()
    }
}

/// SHELL-112.
fn card(look: Look, kind: Option<&K>) -> CardOptions {
    let plain = CardOptions { shape: CardShape::AutoOverflow, show_title: true, center_text: true, ..Default::default() };
    let program = |shape| CardOptions {
        shape,
        prefer_thumb: PreferThumb::Yes,
        inherit_thumb: false,
        // The name of the program is enough.
        show_parent_title: true,
        show_title: false,
        cover_image: true,
        overlay_more_button: true,
        show_air_time: true,
        show_air_date_time: true,
        show_channel_name: true,
        ..plain.clone()
    };
    match (look, kind) {
        (Look::Cover, _) => CardOptions { cover_image: true, ..plain },
        // The signs of studios are wide: a square would cut them.
        (Look::Studio, _) => CardOptions { shape: CardShape::OverflowBackdrop, prefer_thumb: PreferThumb::Yes, ..plain },
        (Look::WithParent, _) => CardOptions { show_parent_title: true, ..plain },
        (Look::Program, _) => program(CardShape::AutoOverflow),
        (Look::ProgramFilm, _) => program(CardShape::OverflowPortrait),
        (Look::OfKind, Some(K::Movie | K::Series | K::MusicAlbum)) => CardOptions { show_year: true, ..plain },
        (Look::OfKind, Some(K::Episode)) => CardOptions { cover_image: true, show_parent_title: true, ..plain },
        (Look::OfKind, Some(K::Audio)) => CardOptions { show_parent_title: true, shape: CardShape::OverflowSquare, ..plain },
        _ => plain,
    }
}

impl Query {
    pub(super) async fn ask(&self, client: &Client) -> Result<Vec<BaseItemDto>> {
        let answer = match &self.ask {
            Ask::Persons(p) => client.get_persons(p).await,
            Ask::Studios(p) => client.get_studios(p).await,
            Ask::Items(p) => client.get_items(p).await,
        };
        Ok(answer?.items.unwrap_or_default())
    }

    fn groups(&self, items: &[BaseItemDto]) -> Vec<Group> {
        if self.kinds.is_empty() {
            return vec![Group::new(self.key, items.to_vec(), card(self.look, None))];
        }
        let of = |k: &K| items.iter().filter(|i| i.r#type.as_ref() == Some(k)).cloned().collect();
        self.kinds.iter().map(|k| Group::new(title(k), of(k), card(self.look, Some(k)))).collect()
    }
}

/// The groups that have something in them, in their order. `all`: every answer is here.
pub(super) fn groups(answers: &[(Query, Vec<BaseItemDto>)], all: bool) -> Vec<Group> {
    let place = |g: &Group| ORDER.iter().position(|t| *t == g.row.id);
    let mut out: Vec<Group> = answers.iter().flat_map(|(q, items)| q.groups(items)).filter(|g| !g.all.is_empty()).collect();
    out.retain(|g| all || FIRST.contains(&g.row.id.as_str()));
    // (The groups of live TV that have no place come first.)
    out.sort_by_key(place);
    out
}

/// Whether the groups of this query are shown before the others are here.
pub(super) fn comes_first(q: &Query) -> bool {
    !q.kinds.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: K) -> BaseItemDto {
        BaseItemDto { r#type: Some(kind), ..Default::default() }
    }

    fn within(of: &str) -> Scope {
        Scope { parent_id: Some("lib".into()), collection_type: Some(of.into()) }
    }

    fn keys(q: &[Query]) -> Vec<&str> {
        q.iter().map(|q| q.key).collect()
    }

    fn params(q: &Query) -> &GetItemsParams {
        let Ask::Items(p) = &q.ask else { panic!("no items") };
        p
    }

    #[test]
    fn a_search_everywhere() {
        let q = queries(&Scope::default(), "star", "u", false);
        assert_eq!(keys(&q), ["", "Programs", "HeaderVideos", "Artists", "People", "Studios"]);
        let main = params(&q[0]);
        assert_eq!((main.limit, main.is_missing, main.recursive, main.enable_total_record_count, main.image_type_limit), (Some(800), Some(false), Some(true), Some(false), Some(1)));
        assert_eq!((main.search_term.as_deref(), main.include_item_types.as_ref().unwrap().len()), (Some("star"), 12));
        assert_eq!(params(&q[2]).exclude_item_types, Some(vec![K::Movie, K::Episode, K::TvChannel]));
        let Ask::Persons(artists) = &q[3].ask else { panic!("no people") };
        assert_eq!((artists.person_types.clone(), artists.limit, artists.parent_id.clone()), (Some(vec!["Artist".into(), "AlbumArtist".into()]), Some(100), None));
        assert_eq!(params(&queries(&Scope::default(), "x", "u", true)[0]).is_missing, None);
    }

    #[test]
    fn a_search_in_one_library() {
        let q = queries(&within("movies"), "x", "u", false);
        assert_eq!(keys(&q), ["", "Artists", "People", "Studios"]);
        assert_eq!((params(&q[0]).include_item_types.clone(), params(&q[0]).parent_id.as_deref(), params(&q[0]).is_missing), (Some(vec![K::Movie]), Some("lib"), None));
        let Ask::Studios(s) = &q[3].ask else { panic!("no studios") };
        assert_eq!(s.parent_id.as_deref(), Some("lib"));
        let q = queries(&within("music"), "x", "u", false);
        assert_eq!((keys(&q), q[0].kinds.clone()), (vec![""], vec![K::Playlist, K::MusicAlbum, K::Audio]));
        assert_eq!(queries(&within("books"), "x", "u", false)[0].kinds.len(), 12);
    }

    #[test]
    fn a_search_in_live_tv() {
        let q = queries(&within("livetv"), "news", "u", false);
        assert_eq!(keys(&q), ["Movies", "Episodes", "Sports", "Kids", "News", "Programs", "Channels"]);
        let of = |p: &GetItemsParams| (p.is_movie, p.is_series, p.is_sports, p.is_kids, p.is_news);
        let no = Some(false);
        assert_eq!(of(params(&q[1])), (no, Some(true), no, no, no));
        assert_eq!(of(params(&q[5])), (no, no, no, no, no));
        assert_eq!(of(params(&q[0])), (Some(true), None, None, None, None));
        assert_eq!((params(&q[1]).parent_id.clone(), params(&q[6]).include_item_types.clone()), (None, Some(vec![K::TvChannel])));
        assert_eq!(card(q[0].look, None).shape, CardShape::OverflowPortrait);
    }

    #[test]
    fn groups_in_their_order() {
        let q = queries(&Scope::default(), "x", "u", false);
        let answers = vec![
            (q[4].clone(), vec![item(K::Person)]),
            (q[0].clone(), vec![item(K::Audio), item(K::Movie), item(K::Episode), item(K::Movie)]),
            (q[5].clone(), vec![]),
        ];
        let ids = |all| groups(&answers, all).iter().map(|g| (g.row.id.clone(), g.all.len())).collect::<Vec<_>>();
        assert_eq!(ids(true), [("Movies".to_owned(), 2), ("Episodes".into(), 1), ("People".into(), 1), ("Songs".into(), 1)]);
        assert_eq!(ids(false), [("Movies".to_owned(), 2), ("Episodes".into(), 1)]);
        assert_eq!(&ORDER[..FIRST.len()], FIRST, "nothing stands above them");
        let g = groups(&answers, true);
        assert!(g[0].row.card.show_year && g[1].row.card.show_parent_title && g[2].row.card.cover_image);
        assert_eq!(g[3].row.card.shape, CardShape::OverflowSquare);
    }

    #[test]
    fn a_large_group_shows_its_first_ones() {
        let mut g = Group::new("Movies", vec![item(K::Movie); 45], CardOptions::default());
        assert_eq!((g.row.items.len(), g.more()), (30, 15));
        g.show_all();
        assert_eq!((g.row.items.len(), g.more()), (45, 0));
        assert_eq!(Group::new("Movies", vec![item(K::Movie); 30], CardOptions::default()).more(), 0);
    }

    #[test]
    fn names_for_an_empty_field() {
        let p = suggestions(&within("movies"), "u");
        assert_eq!(p.sort_by, Some(vec![ItemSortBy::IsFavoriteOrLiked, ItemSortBy::Random]));
        assert_eq!((p.limit, p.enable_images, p.parent_id.as_deref()), (Some(20), Some(false), Some("lib")));
    }

    #[test]
    fn cards_of_programs_and_studios() {
        let o = card(Look::Program, None);
        assert!(o.prefer_thumb == PreferThumb::Yes && !o.inherit_thumb && !o.show_title && o.show_parent_title && o.show_air_time && o.show_channel_name);
        assert_eq!(card(Look::Studio, None).shape, CardShape::OverflowBackdrop);
    }
}
