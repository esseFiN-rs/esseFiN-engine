//! The page of favourites (LIB-168…LIB-172, SHELL-101): a row for each kind of item, and the
//! service that keeps them.
//!
//! A page without rows shows them as they arrive, each when those above it are there. A page with
//! rows changes once, at the end, and keeps the rows of what failed.

use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetItemsParams, GetPersonsParams, GetStudiosParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, ImageType, ItemFields, ItemFilter, ItemSortBy, LocationType, SortOrder};
use media_rules::problem::{LoadProblem, load_problem, worst};
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::AbortHandle;
use tokio::time::sleep;

use super::cards::{CardOptions, PreferThumb};
use super::images::CardShape;
use super::library::changes::{Change, Since, Told};
use super::live::News;
use super::route::{ListTargetOptions, Route, list_route};
use super::rows::{CardAction, ItemRow, Title};
use super::session::Session;
use crate::runtime;
use crate::settings::Shared;

// ------------------------------------------------------------------ the rows

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Items,
    Studios,
    Artists,
    People,
}

#[derive(Debug, Clone)]
struct Section {
    title: &'static str,
    /// The type of the whole list behind the title.
    of: &'static str,
    kind: K,
    source: Source,
    shape: CardShape,
    prefer_thumb: bool,
    show_year: bool,
    show_parent_title: bool,
    cover_image: bool,
    /// Songs start a mix and have a menu in place of the play button.
    song: bool,
}

/// In the order of the page (LIB-168, LIB-170).
fn sections() -> Vec<Section> {
    use CardShape::{OverflowBackdrop as Wide, OverflowPortrait as Tall, OverflowSquare as Square};
    let row = |title, of, kind, shape| Section {
        title,
        of,
        kind,
        source: Source::Items,
        shape,
        prefer_thumb: false,
        show_year: false,
        show_parent_title: false,
        cover_image: false,
        song: false,
    };
    vec![
        Section { show_year: true, ..row("Movies", "Movie", K::Movie, Tall) },
        Section { show_year: true, ..row("Shows", "Series", K::Series, Tall) },
        Section { show_parent_title: true, ..row("HeaderSeasons", "Season", K::Season, Tall) },
        Section { show_parent_title: true, ..row("Episodes", "Episode", K::Episode, Wide) },
        Section { prefer_thumb: true, ..row("HeaderVideos", "Video", K::Video, Wide) },
        Section { prefer_thumb: true, ..row("MusicVideos", "MusicVideo", K::MusicVideo, Wide) },
        row("Collections", "BoxSet", K::BoxSet, Tall),
        Section { cover_image: true, ..row("Playlists", "Playlist", K::Playlist, Square) },
        Section { source: Source::Studios, prefer_thumb: true, ..row("Studios", "Studio", K::Studio, Wide) },
        Section { source: Source::People, cover_image: true, ..row("People", "Person", K::Person, Tall) },
        Section { source: Source::Artists, cover_image: true, ..row("Artists", "MusicArtist", K::MusicArtist, Square) },
        Section { show_parent_title: true, cover_image: true, ..row("Albums", "MusicAlbum", K::MusicAlbum, Square) },
        Section { show_parent_title: true, cover_image: true, song: true, ..row("Songs", "Audio", K::Audio, Square) },
        Section { show_year: true, ..row("Books", "Book", K::Book, Tall) },
        row("Channels", "LiveTVChannel", K::LiveTvChannel, Wide),
        row("HeaderPhotoAlbums", "PhotoAlbum", K::PhotoAlbum, Wide),
        row("Photos", "Photo", K::Photo, Wide),
    ]
}

const FIELDS: [ItemFields; 3] = [ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload];
/// In a row; the list behind its title has the rest.
const LIMIT: i32 = 20;

impl Section {
    fn id(&self) -> String {
        format!("fav-{}", self.of)
    }

    fn card(&self) -> CardOptions {
        CardOptions {
            shape: self.shape,
            prefer_thumb: if self.prefer_thumb { PreferThumb::Yes } else { PreferThumb::No },
            show_title: true,
            show_year: self.show_year,
            show_parent_title: self.show_parent_title,
            center_text: true,
            overlay_text: false,
            cover_image: self.cover_image,
            overlay_play_button: !self.song,
            overlay_more_button: self.song,
            card_layout: false,
            lines: 1 + usize::from(self.show_year) + usize::from(self.show_parent_title),
            ..Default::default()
        }
    }

    /// The whole list behind the title (LIB-171).
    fn link(&self, server_id: &str) -> Route {
        let target = ListTargetOptions { item_types: Some(self.of.to_owned()), is_favorite: true, ..Default::default() };
        list_route(Some(server_id.to_owned()), &target)
    }

    fn items_params(&self, user_id: String) -> GetItemsParams {
        GetItemsParams {
            user_id: Some(user_id),
            sort_by: Some(vec![ItemSortBy::SeriesSortName, ItemSortBy::SortName]),
            sort_order: Some(vec![SortOrder::Ascending]),
            filters: Some(vec![ItemFilter::IsFavorite]),
            recursive: Some(true),
            fields: Some(FIELDS.to_vec()),
            collapse_box_set_items: Some(false),
            exclude_location_types: Some(vec![LocationType::Virtual]),
            enable_total_record_count: Some(false),
            limit: Some(LIMIT),
            include_item_types: Some(vec![self.kind.clone()]),
            ..Default::default()
        }
    }

    /// Artists are people, too, and have a row of their own.
    fn persons_params(&self, user_id: String) -> GetPersonsParams {
        let artists = self.source == Source::Artists;
        GetPersonsParams {
            user_id: Some(user_id),
            filters: Some(vec![ItemFilter::IsFavorite]),
            fields: Some(FIELDS.to_vec()),
            limit: Some(LIMIT),
            person_types: artists.then(|| vec!["Artist".to_owned()]),
            exclude_person_types: (!artists).then(|| vec!["Artist".to_owned(), "AlbumArtist".to_owned()]),
            ..Default::default()
        }
    }

    async fn load(&self, api: &Client, user_id: String) -> jellyfin_api::Result<Vec<BaseItemDto>> {
        let answer = match self.source {
            Source::Items => api.get_items(&self.items_params(user_id)).await?,
            Source::Artists | Source::People => api.get_persons(&self.persons_params(user_id)).await?,
            Source::Studios => {
                let params = GetStudiosParams {
                    user_id: Some(user_id),
                    is_favorite: Some(true),
                    fields: Some(FIELDS.to_vec()),
                    enable_image_types: Some(vec![ImageType::Thumb]),
                    enable_total_record_count: Some(false),
                    limit: Some(LIMIT),
                    ..Default::default()
                };
                api.get_studios(&params).await?
            }
        };
        Ok(answer.items.unwrap_or_default())
    }

    fn row(&self, server_id: &str, items: Vec<BaseItemDto>) -> ItemRow {
        ItemRow {
            id: self.id(),
            title: Title::Key(self.title),
            link: Some(self.link(server_id)),
            items: Arc::new(items),
            card: self.card(),
            click: if self.song { CardAction::InstantMix } else { CardAction::Link },
        }
    }
}

// ------------------------------------------------------------------ the service

/// Belongs to one session. What it does ends with its last copy.
#[derive(Clone)]
pub struct Favorites(Arc<Inner>);

struct Inner {
    session: Arc<Session>,
    timing: Timing,
    state: watch::Sender<FavoritesState>,
    work: Shared<Work>,
}

/// Held while the state changes.
#[derive(Default)]
struct Work {
    /// Only the last load changes the page.
    turn: u64,
    told: Told,
    load: Option<AbortHandle>,
    /// A load that is to come.
    later: Option<AbortHandle>,
    listen: Option<AbortHandle>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let work = std::mem::take(&mut *self.work.lock());
        [work.load, work.later, work.listen].into_iter().flatten().for_each(|t| t.abort());
    }
}

/// Requests at the same time.
const AT_ONCE: usize = 5;
/// How often rows that did not come are asked for again by themselves.
const TRIES: u32 = 4;

#[derive(Clone, Copy)]
pub struct Timing {
    /// How long changes are left to come together before the rows are read again.
    pub settle: Duration,
    /// Until rows that did not come are asked for again; each time twice as long, four times.
    pub again: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { settle: Duration::from_secs(10), again: Duration::from_secs(15) }
    }
}

#[derive(Clone, Default)]
pub struct FavoritesState {
    pub rows: Arc<Vec<ItemRow>>,
    pub loading: bool,
    /// Something did not come. With rows on the page it is a notice, without any it is the page.
    pub problem: Option<LoadProblem>,
    /// There are no favourites: a text key.
    pub nothing: Option<&'static str>,
}

impl Favorites {
    /// Starts loading.
    pub fn new(session: Arc<Session>) -> Self {
        Self::with(session, Timing::default())
    }

    pub fn with(session: Arc<Session>, timing: Timing) -> Self {
        let news = session.live.listen();
        let page = Self(Arc::new(Inner { session, timing, state: watch::channel(FavoritesState::default()).0, work: Shared::new(Work::default()) }));
        let listen = runtime::handle().spawn(listen(Arc::downgrade(&page.0), news));
        page.0.work.lock().listen = Some(listen.abort_handle());
        page.load(0);
        page
    }

    pub fn watch(&self) -> watch::Receiver<FavoritesState> {
        self.0.state.subscribe()
    }

    /// Reads everything again, also after a problem.
    pub fn refresh(&self) {
        self.load(0);
    }

    fn hear(&self, message: &Value) {
        let Some(change) = Change::of(message, &self.0.session.user_id()).map(Arc::new) else { return };
        let mut work = self.0.work.lock();
        work.told.tell(change.clone());
        self.0.state.send_if_modified(|s| change.apply_to_rows(&mut s.rows));
        drop(work);
        if change.favorites() {
            self.load_in(self.0.timing.settle, 0);
        }
    }

    /// In place of whatever is planned.
    fn load_in(&self, wait: Duration, tries: u32) {
        let page = Arc::downgrade(&self.0);
        let later = runtime::handle().spawn(async move {
            sleep(wait).await;
            if let Some(page) = page.upgrade() {
                Favorites(page).load(tries);
            }
        });
        if let Some(old) = self.0.work.lock().later.replace(later.abort_handle()) {
            old.abort();
        }
    }

    fn load(&self, tries: u32) {
        let mut work = self.0.work.lock();
        work.turn += 1;
        self.0.state.send_modify(|s| (s.loading, s.nothing) = (true, None));
        let old = self.0.state.borrow().rows.clone();
        let since = work.told.now(&self.0.session);
        let load = Load { page: Arc::downgrade(&self.0), session: self.0.session.clone(), turn: work.turn, since, tries };
        let load = runtime::handle().spawn(load.run(old));
        // What was planned is done with this. (It may be what called here: it has nothing left to do.)
        let old = [work.load.replace(load.abort_handle()), work.later.take()];
        old.into_iter().flatten().for_each(|t| t.abort());
    }
}

async fn listen(page: Weak<Inner>, mut news: broadcast::Receiver<News>) {
    loop {
        let news = news.recv().await;
        let Some(page) = page.upgrade().map(Favorites) else { return };
        let missing = || page.0.state.borrow().problem.is_some();
        match news {
            Ok(News::Message(m)) => page.hear(&m),
            Ok(News::Back) => page.load_in(if missing() { Duration::ZERO } else { page.0.timing.settle }, 0),
            // It is about what was watched.
            Ok(News::Marked | News::Arranged) => {}
            Ok(News::Look) => page.0.state.send_modify(|_| ()),
            Err(broadcast::error::RecvError::Lagged(_)) => page.load_in(page.0.timing.settle, 0),
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// One time through all rows.
struct Load {
    page: Weak<Inner>,
    session: Arc<Session>,
    turn: u64,
    since: Since,
    tries: u32,
}

impl Load {
    /// False: a newer load has taken over, or nobody wants it any more.
    fn show(&self, rows: &[ItemRow], end: Option<Option<LoadProblem>>) -> bool {
        let Some(page) = self.page.upgrade() else { return false };
        let work = page.work.lock();
        let current = work.turn == self.turn;
        if current {
            let mut rows = rows.to_vec();
            work.told.fresh_rows(&self.session, &mut rows, &self.since);
            page.state.send_modify(|s| {
                s.rows = Arc::new(rows);
                if let Some(problem) = end {
                    (s.loading, s.problem) = (false, problem);
                    s.nothing = (s.rows.is_empty() && problem.is_none()).then_some("MessageNoFavoritesAvailable");
                }
            });
        }
        drop(work);
        current
    }

    async fn run(self, old: Arc<Vec<ItemRow>>) {
        let (session, user_id, sections) = (&self.session, self.session.user_id(), sections());
        let ask = |section: Section| {
            let user_id = user_id.clone();
            async move { (section.load(&session.client, user_id).await, section) }
        };
        let mut answers = stream::iter(sections).map(ask).buffered(AT_ONCE);
        let (mut rows, mut problem): (Vec<ItemRow>, Option<LoadProblem>) = Default::default();
        while let Some((answer, section)) = answers.next().await {
            match answer {
                Ok(items) if items.is_empty() => continue,
                Ok(items) => rows.push(section.row(&session.server.id, items)),
                Err(e) => {
                    log::warn!("favourites: {}: {e}", section.of);
                    let p = load_problem(&e);
                    problem = Some(problem.map_or(p, |o| worst(o, p)));
                    rows.extend(old.iter().find(|r| r.id == section.id()).cloned());
                }
            }
            if old.is_empty() && !self.show(&rows, None) {
                return;
            }
        }
        // (Without any row the page is the problem, with a button to try again.)
        let again = self.show(&rows, Some(problem)) && problem.is_some() && !rows.is_empty() && self.tries < TRIES;
        if let Some(page) = self.page.upgrade().filter(|_| again) {
            let wait = page.timing.again * 2u32.pow(self.tries);
            Favorites(page).load_in(wait, self.tries + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(of: &str) -> Section {
        sections().into_iter().find(|s| s.of == of).unwrap()
    }

    #[test]
    fn the_rows_are_kuraras() {
        let order: Vec<&str> = sections().iter().map(|s| s.of).collect();
        let all = [
            "Movie", "Series", "Season", "Episode", "Video", "MusicVideo", "BoxSet", "Playlist", "Studio", "Person", "MusicArtist", "MusicAlbum", "Audio", "Book",
            "LiveTVChannel", "PhotoAlbum", "Photo",
        ];
        assert_eq!(order, all);
        let song = section("Audio");
        assert_eq!((song.card().lines, song.card().overlay_play_button, song.card().overlay_more_button), (2, false, true));
        assert_eq!(song.row("s", vec![]).click, CardAction::InstantMix);
        assert!(section("Movie").card().show_year && !section("Movie").card().card_layout);
        assert!(sections().iter().all(|s| crate::text::is_known(s.title)) && crate::text::is_known("MessageNoFavoritesAvailable"));
    }

    #[test]
    fn what_is_asked_for() {
        let p = section("Movie").items_params("u".into());
        assert_eq!(p.sort_by, Some(vec![ItemSortBy::SeriesSortName, ItemSortBy::SortName]));
        assert_eq!((p.exclude_location_types, p.collapse_box_set_items), (Some(vec![LocationType::Virtual]), Some(false)));
        assert_eq!(section("MusicArtist").persons_params("u".into()).person_types, Some(vec!["Artist".to_owned()]));
        assert_eq!(section("Person").persons_params("u".into()).exclude_person_types.unwrap().len(), 2);
    }
}
