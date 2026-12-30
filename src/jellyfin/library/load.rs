//! Reads what a tab or a list shows: items in pieces, or rows.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use futures_util::future::join3;
use futures_util::stream::{self, StreamExt, TryStreamExt};
use jellyfin_api::generated::api::{GetItemParams, GetQueryFiltersLegacyParams, GetQueryFiltersParams, GetStudiosParams};
use jellyfin_api::models::{BaseItemDto, ImageType, ItemFields, NameValuePair};
use media_rules::problem::{LoadProblem, load_problem, worst};

use super::filters::{self, FilterData};
use super::items::PIECE;
use super::list_page;
use super::place::{Asking, Choices, Place, Plan, Tab};
use super::query::Page;
use super::request::{Request, kept_order};
use super::sections::{self, SectionSettings, SectionSpec};
use super::toolbar::Paging;
use super::views::TabView;
use crate::jellyfin::route::LibraryKind;
use crate::jellyfin::rows::{CardAction, ItemRow, Title};
use crate::jellyfin::session::Session;

/// Requests at the same time.
pub(super) const AT_ONCE: usize = 3;

type Result<T> = jellyfin_api::Result<T>;

fn asking<T>(session: &Session, f: impl FnOnce(&Asking) -> T) -> T {
    let user_id = session.user_id();
    let server_version = session.public_info.as_ref().and_then(|i| i.version.as_deref());
    f(&Asking { user_id: &user_id, server_version, rewatching: session.settings.enable_rewatching_in_next_up() })
}

pub(super) fn request(session: &Session, place: &Place) -> Request {
    asking(session, |a| place.request(a))
}

pub(super) fn to_play(session: &Session, place: &Place, shuffle: bool) -> Plan {
    asking(session, |a| place.to_play(a, shuffle))
}

/// Reads what a list is about, if nobody has yet: without it the list would be everything there
/// is. True: it has changed.
pub(super) async fn about(session: &Session, place: &mut Place) -> Result<bool> {
    let Some(id) = place.about() else { return Ok(false) };
    let item = session.client.get_item(&id, &GetItemParams { user_id: Some(session.user_id()) }).await?;
    place.set_about(item, &session.settings);
    Ok(true)
}

// ------------------------------------------------------------------ items

/// Where the items on the page come from.
#[derive(Clone)]
pub(super) struct Source {
    pub request: Request,
    /// All ids of a random order: the server would shuffle every piece anew.
    pub order: Option<Arc<Vec<String>>>,
    /// The page, for those who have pages.
    pub start: usize,
    pub size: Option<usize>,
}

impl Source {
    fn limit(&self, n: usize) -> usize {
        self.size.map_or(PIECE, |size| PIECE.min(size.saturating_sub(n * PIECE)))
    }

    pub async fn piece(&self, s: &Session, n: usize) -> Result<Page> {
        self.part(s, self.start + n * PIECE, self.limit(n)).await
    }

    /// From anywhere in the list.
    pub async fn part(&self, s: &Session, start: usize, limit: usize) -> Result<Page> {
        let Some(order) = &self.order else { return self.request.part(start, Some(limit)).fetch(&s.client).await };
        let ids = &order[start.min(order.len())..(start + limit).min(order.len())];
        let mut items = Vec::new();
        // More ids do not fit into an address.
        for ids in ids.chunks(PIECE) {
            items.extend(self.request.fetch_these(&s.client, &s.user_id(), ids).await?);
        }
        Ok(Page { items, total: order.len() as i32, start_index: start as i32 })
    }

    /// The ids of everything on the page.
    pub async fn ids(&self, s: &Session) -> Result<Vec<String>> {
        let all = match &self.order {
            Some(order) => order.to_vec(),
            None => self.request.fetch_ids(&s.client).await?,
        };
        Ok(all.into_iter().skip(self.start).take(self.size.unwrap_or(usize::MAX)).collect())
    }

    /// How many of `total` are on the page.
    pub fn len(&self, total: usize) -> usize {
        total.saturating_sub(self.start).min(self.size.unwrap_or(usize::MAX))
    }
}

pub(super) struct Found {
    pub source: Source,
    /// In order. The first one is always among them when the list is new.
    pub pieces: Vec<(usize, Page)>,
}

/// `old`: what the page shows now, when the same list is read again. `wanted` is read first then,
/// the rest when somebody looks at it.
pub(super) async fn items(s: &Session, place: &Place, old: Option<Source>, wanted: Range<usize>) -> Result<Found> {
    let request = request(s, place);
    // (Without a number of items nobody knows how many pages there are.)
    let size = usize::try_from(s.settings.library_page_size()).ok().filter(|n| *n > 0);
    let size = size.filter(|_| s.settings.get("libraryPageSize", false).is_some() && place.has_pages() && request.is_counted());
    let order = if request.is_random() {
        let ids = request.fetch_ids(&s.client).await?;
        let old = old.as_ref().and_then(|o| o.order.as_ref());
        Some(Arc::new(old.map_or_else(|| ids.clone(), |old| kept_order(old, ids.clone()))))
    } else {
        None
    };
    let mut pieces: BTreeSet<usize> = if old.is_none() || wanted.is_empty() {
        [0].into()
    } else if request.is_counted() {
        (wanted.start / PIECE..wanted.end.div_ceil(PIECE)).collect()
    } else {
        // The end is where a piece is short: every piece up to there is needed.
        (0..wanted.end.div_ceil(PIECE)).collect()
    };
    let mut source = Source { request, order, start: if size.is_some() { place.start() } else { 0 }, size };
    loop {
        let from = &source;
        let reads = stream::iter(pieces.clone()).map(|n| async move { from.piece(s, n).await.map(|page| (n, page)) });
        let found: Vec<(usize, Page)> = reads.buffered(AT_ONCE).try_collect().await?;
        let total = found.first().map_or(0, |(_, page)| page.total.max(0) as usize);
        if source.start == 0 || source.start < total {
            return Ok(Found { source, pieces: found });
        }
        // The page is gone: the last one there is.
        source.start = Paging { start: 0, size: source.size.unwrap_or(PIECE), total }.last();
        pieces = [0].into();
    }
}

// ------------------------------------------------------------------ rows

pub(super) struct Rows {
    pub rows: Vec<ItemRow>,
    /// Where the next ones start.
    pub read: usize,
    pub more: bool,
    pub problem: Option<LoadProblem>,
}

/// Rows that are asked for together.
enum Part {
    Section(SectionSpec),
    Recommendations,
    Genre(Box<BaseItemDto>),
}

impl Part {
    /// What the ids of its rows start with.
    fn id(&self) -> String {
        match self {
            Part::Section(spec) => format!("section-{:?}", spec.kind),
            Part::Recommendations => "recommendation-".to_owned(),
            Part::Genre(genre) => format!("genre-{}", genre.id.as_deref().unwrap_or_default()),
        }
    }

    async fn read(&self, s: &Session, tab: &Tab, settings: SectionSettings) -> Result<Vec<ItemRow>> {
        let (user_id, parent) = (s.user_id(), tab.parent.as_deref());
        let row = |title, link, items, card, click| ItemRow { id: self.id(), title, link, items: Arc::new(items), card, click };
        let rows = match self {
            Part::Section(spec) => {
                let items = sections::load_section(&s.client, &user_id, parent, spec, settings).await?;
                let link = sections::section_link(spec, parent, Some(&s.server.id), items.len());
                vec![row(Title::Key(spec.title), link, items, spec.card.clone(), spec.action)]
            }
            Part::Recommendations => {
                let all = sections::load_recommendations(&s.client, &user_id, parent, 20).await?;
                let rows = all.into_iter().enumerate().map(|(i, r)| ItemRow {
                    id: format!("{}{i}", self.id()),
                    ..row(sections::recommendation_title(&r), None, r.items.unwrap_or_default(), sections::recommendation_card(), CardAction::Link)
                });
                rows.collect()
            }
            Part::Genre(genre) => {
                let id = genre.id.as_deref().unwrap_or_default();
                let items = s.client.get_items(&sections::genre_items_params(&user_id, parent, &tab.def.item_types, id, 25)).await?.items.unwrap_or_default();
                let title = Title::Text(genre.name.clone().unwrap_or_default());
                vec![row(title, Some(sections::genre_link(genre, parent)), items, sections::genre_card(tab.kind == LibraryKind::Music), CardAction::Link)]
            }
        };
        Ok(rows.into_iter().filter(|r| !r.items.is_empty()).collect())
    }
}

/// `old`: the rows of the page. With `more` those after the first `read` are added, otherwise as
/// many as were read are read again, and what fails keeps its old row. `arrived` gets the rows so
/// far, each when those above it are there.
pub(super) async fn rows(s: &Session, tab: &Tab, letter: Option<&str>, old: &[ItemRow], read: usize, more: bool, mut arrived: impl FnMut(&[ItemRow])) -> Result<Rows> {
    let (user_id, parent) = (s.user_id(), tab.parent.as_deref());
    let start = if more { read } else { 0 };
    let mut out = Rows { rows: if more { old.to_vec() } else { Vec::new() }, read: 0, more: false, problem: None };
    let parts: Vec<Part> = match tab.def.tab_view() {
        TabView::Suggestions => {
            let settings = section_settings(s);
            let parts = tab.def.sections.iter().map(|kind| Part::Section(sections::spec(*kind, settings)));
            parts.chain(tab.def.movie_recommendations.then_some(Part::Recommendations)).collect()
        }
        TabView::Genres => {
            let limit = if more { 0 } else { read as i32 }.max(sections::GENRES_PAGE);
            let mut params = sections::genres_params(&user_id, parent, &tab.def.item_types, letter, start as i32);
            params.limit = Some(limit);
            let genres = s.client.get_genres(&params).await?.items.unwrap_or_default();
            (out.read, out.more) = (start + genres.len(), genres.len() as i32 >= limit);
            genres.into_iter().map(|g| Part::Genre(Box::new(g))).collect()
        }
        TabView::Upcoming => {
            let limit = if more { 0 } else { read as i32 }.max(sections::UPCOMING_PAGE);
            let new = s.client.get_upcoming_episodes(&sections::upcoming_params(&user_id, parent, start as i32, limit)).await?.items.unwrap_or_default();
            (out.read, out.more) = (start + new.len(), new.len() as i32 >= limit);
            // The last day may go on.
            let all: Vec<BaseItemDto> = out.rows.iter().flat_map(|r| r.items.iter().cloned()).chain(new).collect();
            out.rows = days(&all);
            return Ok(out);
        }
        TabView::Items | TabView::Programs | TabView::Guide => return Ok(out),
    };
    let settings = section_settings(s);
    let mut answers = stream::iter(parts).map(|part| async move { (part.id(), part.read(s, tab, settings).await) }).buffered(AT_ONCE + 1);
    while let Some((id, answer)) = answers.next().await {
        match answer {
            Ok(rows) => out.rows.extend(rows),
            Err(e) => {
                log::warn!("library: {id}: {e}");
                let p = load_problem(&e);
                out.problem = Some(out.problem.map_or(p, |o| worst(o, p)));
                if !more {
                    out.rows.extend(old.iter().filter(|r| r.id.starts_with(&id)).cloned());
                }
            }
        }
        arrived(&out.rows);
    }
    Ok(out)
}

fn section_settings(s: &Session) -> SectionSettings {
    SectionSettings { use_episode_images: s.settings.use_episode_images_in_next_up_and_resume(), enable_rewatching: s.settings.enable_rewatching_in_next_up() }
}

fn days(items: &[BaseItemDto]) -> Vec<ItemRow> {
    let days = sections::group_upcoming(items, sections::today(), "Yesterday").into_iter().enumerate();
    let row = |(i, (day, items)): (usize, (String, Vec<BaseItemDto>))| ItemRow {
        id: format!("upcoming{i}"),
        title: if day == "Yesterday" { Title::Key("Yesterday") } else { Title::Text(day) },
        link: None,
        items: Arc::new(items),
        card: sections::upcoming_card(),
        click: CardAction::Link,
    };
    days.map(row).collect()
}

// ------------------------------------------------------------------ what there is to filter by

/// False: something did not come, it can be asked for again.
pub(super) async fn choices(s: &Session, place: &Place) -> (Choices, bool) {
    let (user_id, parent_id) = (Some(s.user_id()), place.parent().map(str::to_owned));
    match place {
        Place::Tab(tab) if filters::fetch_filter_data(tab.parent.as_deref()) => {
            let types = Some(tab.def.item_types.clone());
            let old = GetQueryFiltersLegacyParams { user_id: user_id.clone(), parent_id: parent_id.clone(), include_item_types: types.clone(), ..Default::default() };
            let new = GetQueryFiltersParams { user_id: user_id.clone(), parent_id: parent_id.clone(), include_item_types: types.clone(), ..Default::default() };
            let studios = GetStudiosParams {
                user_id,
                parent_id,
                include_item_types: types,
                fields: Some(vec![ItemFields::DateCreated, ItemFields::PrimaryImageAspectRatio, ItemFields::CanDelete, ItemFields::CanDownload]),
                enable_image_types: Some(vec![ImageType::Thumb]),
                enable_total_record_count: Some(false),
                ..Default::default()
            };
            let (old, new, studios) = join3(s.client.get_query_filters_legacy(&old), s.client.get_query_filters(&new), s.client.get_studios(&studios)).await;
            let whole = old.is_ok() && new.is_ok() && studios.is_ok();
            let (old, new, studios) = (old.unwrap_or_default(), new.unwrap_or_default(), studios.unwrap_or_default().items.unwrap_or_default());
            let named = |v: Option<Vec<NameValuePair>>| v.unwrap_or_default().into_iter().map(|p| (p.value.unwrap_or_default(), p.name.unwrap_or_default())).collect();
            let library = FilterData {
                genres: old.genres.unwrap_or_default(),
                official_ratings: old.official_ratings.unwrap_or_default(),
                tags: old.tags.unwrap_or_default(),
                years: old.years.unwrap_or_default(),
                studios: studios.into_iter().map(|s| (s.id.unwrap_or_default(), s.name.unwrap_or_default())).collect(),
                audio_languages: named(new.audio_languages),
                subtitle_languages: named(new.subtitle_languages),
            };
            (Choices { library, ..Default::default() }, whole)
        }
        Place::List(list) if list.visible_filters().contains(&"Genres") => {
            let q = &list.query;
            let types = list_page::filter_item_types(q);
            let params = GetQueryFiltersParams {
                user_id,
                parent_id,
                include_item_types: (!types.is_empty()).then_some(types),
                is_airing: q.is_airing,
                is_movie: q.is_movie,
                is_sports: q.is_sports,
                is_kids: q.is_kids,
                is_news: q.is_news,
                is_series: q.is_series,
                recursive: Some(place.item().is_none() || q.item_type.is_some()),
            };
            let answer = s.client.get_query_filters(&params).await;
            let whole = answer.is_ok();
            let genres = answer.unwrap_or_default().genres.unwrap_or_default().into_iter().map(|g| (g.id.unwrap_or_default(), g.name.unwrap_or_default())).collect();
            (Choices { genres, ..Default::default() }, whole)
        }
        _ => (Choices::default(), true),
    }
}
