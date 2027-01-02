//! The service of one library or one list: its tabs, its items as far as somebody looks at them,
//! its order, filters and look, and several items at once.
//!
//! Another order or filter keeps the old items until the new ones are there. A list that is read
//! again keeps its place: what is looked at is read first, the rest when it is looked at.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use jellyfin_api::generated::api::{GetItemParams, GetItemsParams, GetUserViewsParams};
use jellyfin_api::models::{BaseItemDto, ImageType, ItemSortBy};
use media_rules::problem::{LoadProblem, load_problem};
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::AbortHandle;
use tokio::time::sleep;

use super::changes::{Change, Since, Told};
use super::drawn::Look;
use super::items::{Items, PIECE};
use super::list_page::Refresh;
use super::load::{self, Found, Rows, Source};
use super::menus::Menu;
use super::multiselect::{self, BulkAction, Selection};
use super::place::{Choices, PLAY, Place, Plan};
use super::query::Page;
use super::toolbar::{self, Buttons, Paging};
use super::views::{self, TabView};
use crate::jellyfin::adding::{AddTo, Adding};
use crate::jellyfin::cards;
use crate::jellyfin::events;
use crate::jellyfin::live::News;
use crate::jellyfin::route::{LibraryKind, Route};
use crate::jellyfin::rows::{CardAction, ItemRow, Title};
use crate::jellyfin::session::Session;
use crate::runtime;
use crate::settings::Shared;

/// Belongs to one page. What it does ends with its last copy; marking and deleting go on.
///
/// Do not call it while you hold a borrow of its state, except for [`Library::need`].
#[derive(Clone)]
pub struct Library(Arc<Inner>);

struct Inner {
    session: Arc<Session>,
    timing: Timing,
    /// None: a list.
    tabs: Option<Tabs>,
    state: watch::Sender<LibraryState>,
    events: broadcast::Sender<LibraryEvent>,
    /// What is on the screen. Not in the state, so that it can be told while that is drawn.
    wanted: watch::Sender<Range<usize>>,
    work: Shared<Work>,
}

struct Tabs {
    kind: LibraryKind,
    parent: Option<String>,
    collection_type: Option<String>,
}

/// Held while the state changes.
struct Work {
    place: Place,
    choices: Choices,
    choices_read: bool,
    /// Only the last load changes the page.
    turn: u64,
    /// The page does not show yet what `place` asks for.
    new: bool,
    /// The last load failed, or a row of it.
    failed_load: bool,
    source: Option<Source>,
    read_at: Instant,
    /// Read before the list changed: they are shown, and read again when somebody looks.
    stale: HashSet<usize>,
    /// Read while the list was read again.
    meanwhile: HashSet<usize>,
    /// Pieces under way. For a page of rows the one that starts with this row.
    parts: HashMap<usize, (u64, AbortHandle)>,
    parts_made: u64,
    failed_parts: HashSet<usize>,
    part_tries: u32,
    rows_read: usize,
    more_wanted: bool,
    lists: u64,
    kept: HashMap<usize, Kept>,
    told: Told,
    questions: u64,
    question: Option<(u64, Vec<String>)>,
    tasks: Tasks,
}

#[derive(Default)]
struct Tasks {
    load: Option<AbortHandle>,
    /// A load that is to come.
    later: Option<AbortHandle>,
    /// Parts that failed are asked for again.
    retry: Option<AbortHandle>,
    choices: Option<AbortHandle>,
    name: Option<AbortHandle>,
    listen: Option<AbortHandle>,
}

/// A tab that was left.
struct Kept {
    place: Place,
    choices: Choices,
    choices_read: bool,
    source: Option<Source>,
    read_at: Instant,
    stale: HashSet<usize>,
    rows_read: usize,
    state: LibraryState,
    /// Something changed since.
    old: bool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let mut work = self.work.lock();
        let Tasks { load, later, retry, choices, name, listen } = std::mem::take(&mut work.tasks);
        [load, later, retry, choices, name, listen].into_iter().flatten().for_each(|t| t.abort());
        work.parts.drain().for_each(|(_, (_, t))| t.abort());
    }
}

/// How often something that did not come is asked for again by itself.
const TRIES: u32 = 4;
/// Several changes of the settings are one.
const TOGETHER: Duration = Duration::from_millis(150);
/// How long each of [`Library::backdrops`] stays.
pub const BACKDROP_TIME: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub struct Timing {
    /// How long changes are left to come together before the list is read again.
    pub settle: Duration,
    /// Until what did not come is asked for again; each time twice as long, four times.
    pub again: Duration,
    /// A tab that is opened again within this time is shown as it was left.
    pub fresh: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { settle: Duration::from_secs(10), again: Duration::from_secs(15), fresh: Duration::from_secs(60) }
    }
}

/// What the page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// [`LibraryState::items`], as cards or as a list.
    #[default]
    Items,
    /// [`LibraryState::rows`]: suggestions, genres, what comes up.
    Rows,
    /// The guide, programs, recordings and the schedule: this service has nothing about them.
    LiveTv,
}

#[derive(Clone, Default)]
pub struct LibraryState {
    /// Of the library, or of what the list is about.
    pub title: Title,
    pub item: Option<Arc<BaseItemDto>>,
    /// Text keys. None for a list.
    pub tabs: Arc<Vec<&'static str>>,
    pub tab: usize,
    pub view: View,
    /// Another number: another list. Scroll to its top, or to where you left it.
    pub list: u64,
    /// Another number: draw the cards anew.
    pub revision: u64,
    pub items: Items,
    /// Of the whole list, not only of the page. None: nobody knows yet.
    pub total: Option<usize>,
    pub look: Look,
    pub rows: Arc<Vec<ItemRow>>,
    /// Call [`Library::more_rows`] when the end of the rows comes near.
    pub more_rows: bool,
    pub sort: Arc<Menu>,
    pub filters: Arc<Menu>,
    pub looks: Arc<Menu>,
    /// Whether to show the letters ([`LETTERS`](super::toolbar::LETTERS)).
    pub letters: bool,
    pub letter: Option<String>,
    pub buttons: Buttons,
    /// Only for those who have set a page size.
    pub paging: Option<Paging>,
    /// There is nothing: a title and a text, as keys. With "MessageNothingMatches" there may be
    /// something without the filters: offer [`Library::reset_filters`].
    pub nothing: Option<(&'static str, &'static str)>,
    /// Goes with an item when it is opened ([`route_for_item`](crate::jellyfin::route::route_for_item)).
    pub context: Option<String>,
    /// Use [`LibraryState::click`].
    pub(super) click: CardAction,
    pub selection: Arc<Selection>,
    /// What can be done with it.
    pub actions: Arc<Vec<BulkAction>>,
    pub loading: bool,
    /// Something did not come: [`Library::again`]. With something on the page it is a notice,
    /// without anything it is the page.
    pub problem: Option<LoadProblem>,
}

impl LibraryState {
    /// "1-100 of 250", "12 items".
    pub fn count(&self) -> Title {
        toolbar::count(self.total, self.paging)
    }

    pub fn is_selected(&self, i: usize) -> bool {
        self.items.get(i).and_then(|item| item.id.as_deref()).is_some_and(|id| self.selection.is_selected(id))
    }

    /// [`LibraryState::nothing`] on a page that has the "+" of its [`Buttons`]: the text names it.
    pub fn nothing_with_new(&self) -> Option<(&'static str, &'static str)> {
        let named = |text| if text == "MessageNoCollectionsYet" && self.buttons.new_collection { "MessageNoCollectionsAvailable" } else { text };
        self.nothing.map(|(title, text)| (title, named(text)))
    }

    /// True: something of it is shown here.
    fn apply(&mut self, change: &Change) -> bool {
        let about = self.item.as_ref().is_some_and(|i| change.touches(i));
        if about {
            self.item.as_mut().map(Arc::make_mut).into_iter().for_each(|i| change.apply(i));
        }
        let changed = self.items.apply(change) | change.apply_to_rows(&mut self.rows) | about;
        self.revision += u64::from(changed);
        changed
    }
}

/// What happens once. The texts are keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEvent {
    Say { text_key: &'static str },
    /// Yes: [`Library::go_on`]. Nothing is deleted before that.
    Ask { question: u64, title_key: &'static str, text_key: &'static str, count: usize },
}

/// What a button "Play all" or "Shuffle" plays.
#[derive(Clone, Debug)]
pub struct ToPlay {
    pub items: Vec<BaseItemDto>,
    /// The items stand for what is in them, and the player shuffles that. Otherwise the server
    /// has done it.
    pub shuffle: bool,
}

enum Answer {
    Items(Page),
    Rows(Rows),
}

// ------------------------------------------------------------------ what the interface calls

impl Library {
    /// Starts loading. None: the route is no library and no list.
    pub fn open(session: Arc<Session>, route: &Route) -> Option<Self> {
        Self::with(session, route, Timing::default())
    }

    pub fn with(session: Arc<Session>, route: &Route, timing: Timing) -> Option<Self> {
        let settings = &session.settings;
        let (place, tabs, tab) = match route {
            Route::Library { kind, parent_id, collection_type, .. } => {
                let tab = route.library_tab(|key| settings.get(key, true)).unwrap_or(0) as usize;
                let place = |tab| Place::tab(*kind, parent_id.as_deref(), collection_type.as_deref(), tab, settings).map(|p| (p, tab));
                let (place, tab) = place(tab).or_else(|| place(0))?;
                (place, Some(Tabs { kind: *kind, parent: parent_id.clone(), collection_type: collection_type.clone() }), tab)
            }
            Route::List(query) => (Place::list(query.clone(), settings), None, 0),
            _ => return None,
        };
        let names = tabs.iter().flat_map(|t| (0..=u8::MAX).map_while(|i| Some(views::tab_label(t.kind, views::tab_def(t.kind, i)?.view))));
        let state = LibraryState {
            title: place.title(),
            tabs: Arc::new(names.collect()),
            tab,
            actions: Arc::new(multiselect::bulk_actions(session.policy().as_ref())),
            ..Default::default()
        };
        let work = Work {
            place,
            choices: Choices::default(),
            choices_read: false,
            turn: 0,
            new: true,
            failed_load: false,
            source: None,
            read_at: Instant::now(),
            stale: HashSet::new(),
            meanwhile: HashSet::new(),
            parts: HashMap::new(),
            parts_made: 0,
            failed_parts: HashSet::new(),
            part_tries: 0,
            rows_read: 0,
            more_wanted: false,
            lists: 0,
            kept: HashMap::new(),
            told: Told::default(),
            questions: 0,
            question: None,
            tasks: Tasks::default(),
        };
        let news = session.live.listen();
        let library = Self(Arc::new(Inner {
            session,
            timing,
            tabs,
            state: watch::channel(state).0,
            events: broadcast::channel(16).0,
            wanted: watch::channel(0..0).0,
            work: Shared::new(work),
        }));
        let inner = &library.0;
        let mut w = inner.work.lock();
        let listen = runtime::handle().spawn(listen(Arc::downgrade(inner), news, inner.wanted.subscribe()));
        w.tasks.listen = Some(listen.abort_handle());
        let name = inner.tabs.is_some().then(|| runtime::handle().spawn(name(Arc::downgrade(inner), inner.session.clone())));
        w.tasks.name = name.map(|t| t.abort_handle());
        inner.load(&mut w, true, 0);
        drop(w);
        Some(library)
    }

    pub fn watch(&self) -> watch::Receiver<LibraryState> {
        self.0.state.subscribe()
    }

    pub fn events(&self) -> broadcast::Receiver<LibraryEvent> {
        self.0.events.subscribe()
    }

    /// These items are on the screen. Call it with every step of scrolling, also while you hold
    /// a borrow of the state: they are read, what was scrolled past is not.
    pub fn need(&self, range: Range<usize>) {
        self.0.wanted.send_if_modified(|w| {
            let other = *w != range;
            *w = range;
            other
        });
    }

    /// The end of the rows comes near.
    pub fn more_rows(&self) {
        let mut w = self.0.work.lock();
        w.more_wanted = true;
        self.0.pump(&mut w);
    }

    pub fn show_tab(&self, tab: usize) {
        let inner = &self.0;
        let Some(of) = &inner.tabs else { return };
        let mut w = inner.work.lock();
        let before = inner.state.borrow().clone();
        if before.tab == tab {
            return;
        }
        let kept = w.kept.remove(&tab);
        let place = match &kept {
            Some(k) => k.place.clone(),
            None => match Place::tab(of.kind, of.parent.as_deref(), of.collection_type.as_deref(), tab, &inner.session.settings) {
                Some(place) => place,
                None => return,
            },
        };
        w.turn += 1;
        // What is still being asked for is not read.
        w.choices_read &= w.tasks.choices.as_ref().is_none_or(|task| task.is_finished());
        let Tasks { load, later, retry, choices, .. } = &mut w.tasks;
        [load, later, retry, choices].into_iter().filter_map(Option::take).for_each(|t| t.abort());
        w.drop_parts();
        let (title, item, tabs, actions, revision) = (before.title.clone(), before.item.clone(), before.tabs.clone(), before.actions.clone(), before.revision + 1);
        let left = Kept {
            place: std::mem::replace(&mut w.place, place),
            choices: std::mem::take(&mut w.choices),
            choices_read: std::mem::take(&mut w.choices_read),
            source: w.source.take(),
            read_at: w.read_at,
            stale: std::mem::take(&mut w.stale),
            rows_read: std::mem::take(&mut w.rows_read),
            old: before.loading || w.failed_load,
            state: before,
        };
        if !w.new {
            w.kept.insert(left.state.tab, left);
        }
        (w.failed_load, w.more_wanted) = (false, false);
        inner.wanted.send_replace(0..0);
        match kept {
            Some(k) => {
                (w.new, w.choices, w.choices_read, w.source, w.read_at, w.stale, w.rows_read) = (false, k.choices, k.choices_read, k.source, k.read_at, k.stale, k.rows_read);
                inner.show(&mut w, |s| *s = LibraryState { title, item, tabs, actions, revision, selection: Arc::default(), loading: false, problem: None, ..k.state });
                // Genres show other items every time: they stay until something changes.
                let aged = k.read_at.elapsed() > inner.timing.fresh && w.place.view() != TabView::Genres;
                if k.old || aged {
                    inner.load(&mut w, false, 0);
                }
            }
            None => {
                inner.show(&mut w, |s| *s = LibraryState { title, item, tabs, tab, actions, revision, ..Default::default() });
                inner.load(&mut w, true, 0);
            }
        }
    }

    /// `id`: of a [`Choice`](super::menus::Choice) in [`LibraryState::sort`].
    pub fn pick_sort(&self, id: &str) {
        self.pick(false, |place, settings| place.pick_sort(id, settings));
    }

    /// `id`: of a [`Choice`](super::menus::Choice) in [`LibraryState::filters`].
    pub fn pick_filter(&self, id: &str) {
        self.pick(true, |place, settings| place.pick_filter(id, settings));
    }

    pub fn reset_filters(&self) {
        self.pick(true, |place, settings| place.reset_filters(settings));
    }

    /// The chosen letter again takes it away.
    pub fn pick_letter(&self, letter: &str) {
        self.pick(true, |place, settings| {
            place.pick_letter(letter, settings);
            true
        });
    }

    /// `id`: of a [`Choice`](super::menus::Choice) in [`LibraryState::looks`].
    pub fn pick_look(&self, id: &str) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        let before = load::request(&inner.session, &w.place).key();
        if !w.place.pick_look(id, &inner.session.settings) {
            return;
        }
        let same = load::request(&inner.session, &w.place).key() == before;
        let look = w.place.look();
        inner.show(&mut w, |s| {
            s.revision += 1;
            // Other pictures have to be asked for: until then it stays as it is.
            if same {
                s.look = Look::new(look, s.items.head());
            }
        });
        if !same {
            inner.load(&mut w, false, 0);
        }
    }

    /// The filters are opened: what there is to choose from in this library is asked for once.
    pub fn ask_filters(&self) {
        let mut w = self.0.work.lock();
        if w.choices_read || std::mem::replace(&mut w.choices_read, true) {
            return;
        }
        let (library, session, place, turn) = (Arc::downgrade(&self.0), self.0.session.clone(), w.place.clone(), self.0.state.borrow().tab);
        let task = runtime::handle().spawn(async move {
            let (choices, whole) = load::choices(&session, &place).await;
            let Some(inner) = library.upgrade() else { return };
            let mut w = inner.work.lock();
            if inner.state.borrow().tab == turn {
                (w.choices, w.choices_read) = (choices, whole);
                inner.show(&mut w, |_| ());
            }
        });
        w.tasks.choices = Some(task.abort_handle());
    }

    /// To the next page, or the one before.
    pub fn turn_page(&self, forward: bool) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        let Some(page) = inner.state.borrow().paging else { return };
        let page = Paging { start: w.place.start(), ..page };
        if !(if forward { page.has_next() } else { page.has_previous() }) {
            return;
        }
        w.place.set_start(page.turned(forward), &inner.session.settings);
        inner.load(&mut w, true, 0);
    }

    /// Reads the list again and keeps its place.
    pub fn refresh(&self) {
        self.0.load(&mut self.0.work.lock(), false, 0);
    }

    /// Asks again for what did not come.
    pub fn again(&self) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        if w.failed_load || w.new {
            return inner.load(&mut w, false, 0);
        }
        w.part_tries = 0;
        inner.retry(&mut w);
    }

    /// Items whose backdrops go behind the page in turn, every [`BACKDROP_TIME`]; none if the user
    /// does not want that (LIB-004).
    pub async fn backdrops(&self) -> Vec<BaseItemDto> {
        let session = &self.0.session;
        let Some(tabs) = self.0.tabs.as_ref().filter(|_| session.settings.enable_backdrops()) else { return Vec::new() };
        let types = views::backdrop_item_types(tabs.kind);
        if types.is_empty() {
            return Vec::new();
        }
        let params = GetItemsParams {
            user_id: Some(session.user_id()),
            parent_id: tabs.parent.clone(),
            recursive: Some(true),
            include_item_types: Some(types.to_vec()),
            image_types: Some(vec![ImageType::Backdrop]),
            sort_by: Some(vec![ItemSortBy::IsFavoriteOrLiked, ItemSortBy::Random]),
            limit: Some(20),
            enable_total_record_count: Some(false),
            // From all libraries: nothing that is not for everybody.
            max_official_rating: tabs.parent.is_none().then(|| "PG-13".to_owned()),
            ..Default::default()
        };
        // Without an answer the page is as good.
        session.client.get_items(&params).await.ok().and_then(|r| r.items).unwrap_or_default()
    }

    // -------------------------------------------------------- several at once

    /// Selects item `i`, or takes it out.
    pub fn select(&self, i: usize) {
        let mut w = self.0.work.lock();
        self.0.show(&mut w, |s| {
            if let Some(id) = s.items.get(i).and_then(|item| item.id.clone()) {
                Arc::make_mut(&mut s.selection).toggle(&id);
            }
        });
    }

    pub fn stop_selecting(&self) {
        let mut w = self.0.work.lock();
        self.0.show(&mut w, |s| s.selection = Arc::default());
    }

    pub fn act(&self, action: BulkAction) {
        match action {
            BulkAction::SelectAll => self.select_all(),
            BulkAction::Delete => self.ask_to_delete(),
            BulkAction::MarkPlayed => self.mark(true),
            BulkAction::MarkUnplayed => self.mark(false),
        }
    }

    fn select_all(&self) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        let s = inner.state.borrow().clone();
        if s.items.all_read() && s.total.is_some() {
            let ids: Vec<String> = s.items.iter().filter_map(|(_, i)| i.id.clone()).collect();
            return inner.show(&mut w, |s| Arc::make_mut(&mut s.selection).select_all(ids));
        }
        let (Some(source), false) = (w.source.clone(), w.new) else { return };
        let (library, session) = (Arc::downgrade(inner), inner.session.clone());
        runtime::handle().spawn(async move {
            let ids = source.ids(&session).await;
            let Some(inner) = library.upgrade() else { return };
            let mut w = inner.work.lock();
            match ids {
                // Another list or tab came meanwhile.
                _ if w.new || inner.state.borrow().list != s.list => {}
                Ok(ids) => inner.show(&mut w, |s| Arc::make_mut(&mut s.selection).select_all(ids)),
                Err(e) => inner.say_failed("ErrorDefault", &e),
            }
        });
    }

    /// What is selected, for the dialog that adds it to a collection or a playlist. None: nothing of
    /// it can be added, or this user may not. The selection stays: end it
    /// ([`Library::stop_selecting`]) once it is done.
    pub fn adding(&self, to: AddTo) -> Option<Adding> {
        let (mut known, unread) = selected(&self.0.state.borrow());
        known.retain(|i| to.takes(i));
        let any = to.allowed(&self.0.session) && !(known.is_empty() && unread.is_empty());
        any.then(|| Adding::of(self.0.session.clone(), to, known, unread))
    }

    fn mark(&self, on: bool) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        let (known, unread) = selected(&inner.state.borrow());
        let source = w.source.clone();
        inner.show(&mut w, |s| s.selection = Arc::default());
        drop(w);
        let (session, events) = (inner.session.clone(), inner.events.clone());
        session.marks.all_played(&known, on);
        let Some(source) = source.filter(|_| !unread.is_empty()) else { return };
        runtime::handle().spawn(async move {
            for ids in unread.chunks(PIECE) {
                match source.request.fetch_these(&session.client, &session.user_id(), ids).await {
                    Ok(items) => session.marks.all_played(&items, on),
                    Err(e) => return say_failed(&events, "ItemNotUpdated", &e),
                }
            }
        });
    }

    fn ask_to_delete(&self) {
        let mut w = self.0.work.lock();
        let ids: Vec<String> = self.0.state.borrow().selection.ids().map(str::to_owned).collect();
        if ids.is_empty() {
            return;
        }
        w.questions += 1;
        let (question, count) = (w.questions, ids.len());
        w.question = Some((question, ids));
        let (title_key, text_key) = multiselect::delete_keys(count);
        let _ = self.0.events.send(LibraryEvent::Ask { question, title_key, text_key, count });
    }

    /// Yes to a [`LibraryEvent::Ask`].
    pub fn go_on(&self, question: u64) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        let Some((_, ids)) = w.question.take_if(|(id, _)| *id == question) else { return };
        inner.show(&mut w, |s| Arc::make_mut(&mut s.selection).forget(&ids));
        let (library, session, events) = (Arc::downgrade(inner), inner.session.clone(), inner.events.clone());
        runtime::handle().spawn(async move {
            for id in &ids {
                // The first that cannot be deleted ends it: the others would hardly go better.
                if let Err(e) = session.client.delete_item(id).await {
                    say_failed(&events, "ErrorDeletingItem", &e);
                    break;
                }
            }
            if let Some(inner) = library.upgrade() {
                inner.load(&mut inner.work.lock(), false, 0);
            }
        });
    }

    // -------------------------------------------------------- to play, to jump

    /// What "Play all" plays, or "Shuffle": the first 300 of what the filters leave.
    pub async fn to_play(&self, shuffle: bool) -> Result<ToPlay, LoadProblem> {
        let session = &self.0.session;
        let mut place = self.0.work.lock().place.clone();
        load::about(session, &mut place).await.map_err(|e| load_problem(&e))?;
        let plan = load::to_play(session, &place, shuffle);
        match plan {
            Plan::Is(item) => Ok(ToPlay { items: vec![Arc::unwrap_or_clone(item)], shuffle }),
            Plan::Ask(request) => match request.part(0, Some(PLAY)).fetch(&session.client).await {
                Ok(page) => Ok(ToPlay { items: page.items, shuffle: false }),
                Err(e) => Err(load_problem(&e)),
            },
        }
    }

    /// Item `i` and up to 299 after it, for [`CardAction::PlayAllFromHere`].
    pub async fn from_here(&self, i: usize) -> Result<Vec<BaseItemDto>, LoadProblem> {
        let (source, s) = (self.0.work.lock().source.clone(), self.0.state.borrow().clone());
        let read: Vec<BaseItemDto> = (i..i + PLAY).map_while(|i| s.items.get(i).cloned()).collect();
        let to_the_end = s.paging.is_none() && s.total.is_some_and(|total| i + read.len() >= total);
        let Some(source) = source.filter(|_| read.len() < PLAY && !to_the_end) else { return Ok(read) };
        source.part(&self.0.session, source.start + i, PLAY).await.map(|page| page.items).map_err(|e| load_problem(&e))
    }

    /// The first item whose name starts with what was typed (see [`Jump`](super::jump::Jump)).
    /// For a list by name the server is asked, so it is found also where nothing was read yet.
    pub async fn place_of(&self, typed: &str) -> Option<usize> {
        let (source, s) = (self.0.work.lock().source.clone(), self.0.state.borrow().clone());
        let typed = typed.to_uppercase();
        if typed.is_empty() || s.items.is_empty() {
            return None;
        }
        if typed == "#" {
            return Some(0);
        }
        let fits = |i: &BaseItemDto| cards::prefix(i).starts_with(&typed);
        // Without a gap before it, it is the first one for sure.
        if let Some(i) = (0..s.items.len()).map_while(|i| s.items.get(i)).position(fits) {
            return Some(i);
        }
        let by_name = source.as_ref().and_then(|source| source.request.by_name()).filter(|_| !s.items.all_read());
        let Some(descending) = by_name else { return s.items.iter().find(|(_, i)| fits(i)).map(|(i, _)| i) };
        let (source, api) = (source?, &self.0.session.client);
        let (with, before) = (source.request.starting_with(&typed)?, source.request.before(&typed)?);
        let (with, before) = futures_util::future::try_join(with.fetch(api), before.fetch(api)).await.ok()?;
        let (with, before) = (with.total.max(0) as usize, before.total.max(0) as usize);
        let i = if descending { s.total?.checked_sub(before + with)? } else { before };
        i.checked_sub(source.start).filter(|i| with > 0 && *i < s.items.len())
    }

    fn pick(&self, new_filter: bool, f: impl FnOnce(&mut Place, &crate::settings::user::UserSettings) -> bool) {
        let inner = &self.0;
        let mut w = inner.work.lock();
        if !f(&mut w.place, &inner.session.settings) {
            return;
        }
        if new_filter {
            inner.show(&mut w, |s| s.selection = Arc::default());
        }
        inner.load(&mut w, true, 0);
    }
}

fn say_failed(events: &broadcast::Sender<LibraryEvent>, text_key: &'static str, e: &jellyfin_api::Error) {
    log::warn!("library: {text_key}: {e}");
    let _ = events.send(LibraryEvent::Say { text_key });
}

// ------------------------------------------------------------------ inside

impl Work {
    fn drop_parts(&mut self) {
        self.parts.drain().for_each(|(_, (_, t))| t.abort());
        self.failed_parts.clear();
        self.part_tries = 0;
    }

    /// Other marks mean other items: "Next up", "Continue watching", a list of favourites.
    fn follows_marks(&self, change: Option<&Change>) -> bool {
        match (self.place.view(), self.place.refresh()) {
            (TabView::Suggestions, _) | (_, Refresh::VideoPlayback) => change.is_none_or(Change::is_user_data),
            (_, Refresh::MarkFavorite) => change.is_none_or(Change::favorites),
            _ => false,
        }
    }
}

impl Inner {
    /// Changes the page, and what follows from it.
    fn show(&self, w: &mut Work, f: impl FnOnce(&mut LibraryState)) {
        let collections = self.session.policy().is_some_and(|p| p.is_administrator == Some(true) || p.enable_collection_management == Some(true));
        self.state.send_modify(|s| {
            f(s);
            s.view = match w.place.view() {
                TabView::Items => View::Items,
                TabView::Suggestions | TabView::Genres | TabView::Upcoming => View::Rows,
                TabView::Programs | TabView::Guide => View::LiveTv,
            };
            if self.tabs.is_none() {
                (s.title, s.item) = (w.place.title(), s.item.take().filter(|_| !w.new).or_else(|| w.place.item().cloned()));
            }
            (s.sort, s.filters, s.looks) = (Arc::new(w.place.sort()), Arc::new(w.place.filters(&w.choices)), Arc::new(w.place.looks()));
            (s.buttons, s.context, s.click) = (w.place.buttons(collections), w.place.context(), w.place.click());
            s.letter = w.place.letter().map(str::to_owned);
            s.letters = w.place.has_letters() && (s.view == View::Rows || toolbar::letters_useful(s.total, s.letter.is_some()));
            let empty = s.items.is_empty() && s.rows.is_empty() && s.view != View::LiveTv;
            // (No page has the "+" for a new collection yet: nothing is said of it.)
            s.nothing = (empty && !s.loading && s.problem.is_none()).then(|| w.place.nothing(false));
        });
    }

    fn say_failed(&self, text_key: &'static str, e: &jellyfin_api::Error) {
        say_failed(&self.events, text_key, e);
    }

    /// `new`: another list than the one on the page.
    fn load(self: &Arc<Self>, w: &mut Work, new: bool, tries: u32) {
        w.turn += 1;
        w.new |= new;
        w.meanwhile.clear();
        if w.new {
            w.drop_parts();
        }
        let live_tv = matches!(w.place.view(), TabView::Programs | TabView::Guide);
        self.show(w, |s| s.loading = !live_tv);
        let task = (!live_tv).then(|| {
            let load = Load { library: Arc::downgrade(self), session: self.session.clone(), turn: w.turn, since: w.told.now(&self.session), new: w.new, tries };
            let old = w.source.clone().filter(|_| !w.new);
            let rows = if w.new { Arc::default() } else { self.state.borrow().rows.clone() };
            runtime::handle().spawn(load.run(w.place.clone(), old, self.wanted.borrow().clone(), rows, w.rows_read))
        });
        // What was planned is done with this. (It may be what called here: it has nothing left to do.)
        let old = [std::mem::replace(&mut w.tasks.load, task.map(|t| t.abort_handle())), w.tasks.later.take()];
        old.into_iter().flatten().for_each(|t| t.abort());
    }

    /// In place of whatever is planned.
    fn load_in(self: &Arc<Self>, w: &mut Work, wait: Duration, tries: u32) {
        let library = Arc::downgrade(self);
        let later = runtime::handle().spawn(async move {
            sleep(wait).await;
            if let Some(inner) = library.upgrade() {
                let mut w = inner.work.lock();
                inner.load(&mut w, false, tries);
            }
        });
        if let Some(old) = w.tasks.later.replace(later.abort_handle()) {
            old.abort();
        }
    }

    /// Asks for what is looked at and not there; what nobody looks at any more is dropped.
    fn pump(self: &Arc<Self>, w: &mut Work) {
        if w.new {
            return;
        }
        let (view, items, total, more) = {
            let s = self.state.borrow();
            (s.view, s.items.clone(), s.total, s.more_rows)
        };
        let targets: Vec<usize> = match view {
            View::Items => {
                let (wanted, near) = (self.wanted.borrow().clone(), PIECE / 2);
                if wanted.is_empty() {
                    return;
                }
                let around = wanted.start.saturating_sub(near)..wanted.end + near;
                let first = items.pieces(wanted.clone());
                let mut all: Vec<usize> = first.clone().chain(items.pieces(around.clone()).filter(|n| !first.contains(n))).collect();
                all.retain(|n| !items.has(*n) || w.stale.contains(n));
                all.extend((total.is_none() && around.end >= items.len()).then_some(items.len() / PIECE));
                all
            }
            View::Rows if w.more_wanted && more => vec![w.rows_read],
            View::Rows | View::LiveTv => Vec::new(),
        };
        w.parts.retain(|n, (_, task)| {
            let wanted = targets.contains(n);
            if !wanted {
                task.abort();
            }
            wanted
        });
        for n in targets {
            if w.parts.len() < load::AT_ONCE && !w.parts.contains_key(&n) && !w.failed_parts.contains(&n) {
                self.ask_part(w, view, n);
            }
        }
    }

    fn ask_part(self: &Arc<Self>, w: &mut Work, view: View, n: usize) {
        w.parts_made += 1;
        let (id, since) = (w.parts_made, w.told.now(&self.session));
        let (library, session, source, place) = (Arc::downgrade(self), self.session.clone(), w.source.clone(), w.place.clone());
        let old = if view == View::Rows { self.state.borrow().rows.clone() } else { Arc::default() };
        let task = runtime::handle().spawn(async move {
            let answer = match (&place, source) {
                (_, Some(source)) => source.piece(&session, n).await.map(Answer::Items),
                (Place::Tab(tab), None) => load::rows(&session, tab, place.letter(), &old, n, true, |_| ()).await.map(Answer::Rows),
                (Place::List(_), None) => return,
            };
            if let Some(inner) = library.upgrade() {
                inner.part_done(n, id, &since, answer);
            }
        });
        w.parts.insert(n, (id, task.abort_handle()));
    }

    fn part_done(self: &Arc<Self>, n: usize, id: u64, since: &Since, answer: jellyfin_api::Result<Answer>) {
        let mut guard = self.work.lock();
        let w = &mut *guard;
        if w.parts.get(&n).is_none_or(|(of, _)| *of != id) {
            return;
        }
        w.parts.remove(&n);
        match answer {
            Ok(answer) => {
                let again = w.stale.remove(&n);
                w.meanwhile.insert(n);
                if w.failed_parts.is_empty() {
                    w.part_tries = 0;
                }
                let well = w.failed_parts.is_empty() && !w.failed_load;
                match answer {
                    Answer::Items(mut page) => {
                        w.told.fresh(&self.session, &mut page.items, since);
                        let source = w.source.clone();
                        self.show(w, |s| {
                            if well {
                                s.problem = None;
                            }
                            match source.filter(|source| source.request.is_counted()) {
                                Some(source) => s.put(&source, n, page),
                                None => s.append(n, page.items),
                            }
                            s.revision += u64::from(again);
                        });
                    }
                    Answer::Rows(Rows { mut rows, read, more, problem }) => {
                        // The rows that were there have everything already.
                        let there = self.state.borrow().rows.clone();
                        let (count, upcoming) = (there.len().min(rows.len()), w.place.view() == TabView::Upcoming);
                        let own = if upcoming { 0 } else { count };
                        w.told.fresh_rows(&self.session, &mut rows[own..], since);
                        if !upcoming {
                            rows.splice(..count, there.iter().cloned());
                        }
                        (w.rows_read, w.more_wanted, w.failed_load) = (read, false, w.failed_load || problem.is_some());
                        self.show(w, |s| {
                            (s.rows, s.more_rows) = (Arc::new(rows), more);
                            if well || problem.is_some() {
                                s.problem = problem;
                            }
                        });
                    }
                }
            }
            Err(e) => {
                log::warn!("library: part {n}: {e}");
                w.failed_parts.insert(n);
                let problem = load_problem(&e);
                self.show(w, |s| s.problem = Some(problem));
                if w.part_tries < TRIES {
                    let (library, wait) = (Arc::downgrade(self), self.timing.again * 2u32.pow(w.part_tries));
                    w.part_tries += 1;
                    let retry = runtime::handle().spawn(async move {
                        sleep(wait).await;
                        if let Some(inner) = library.upgrade() {
                            inner.retry(&mut inner.work.lock());
                        }
                    });
                    if let Some(old) = w.tasks.retry.replace(retry.abort_handle()) {
                        old.abort();
                    }
                }
            }
        }
        self.pump(w);
    }

    /// Asks again for the parts that failed, if anybody still looks at them.
    fn retry(self: &Arc<Self>, w: &mut Work) {
        w.failed_parts.clear();
        self.pump(w);
        if w.parts.is_empty() && !w.failed_load && self.state.borrow().problem.is_some() {
            self.show(w, |s| s.problem = None);
        }
    }

    fn hear(self: &Arc<Self>, message: &Value) {
        let mut guard = self.work.lock();
        let w = &mut *guard;
        if message["MessageType"] == "LibraryChanged" {
            let change = events::parse_library_changed(&message["Data"]);
            if w.place.refresh() != Refresh::LibraryChanged || !events::library_change_affects(&change, w.place.parent()) {
                return;
            }
            (w.choices_read, _) = (false, w.kept.values_mut().for_each(|k| (k.old, k.choices_read) = (true, false)));
            if self.state.borrow().selection.active() {
                self.show(w, |s| Arc::make_mut(&mut s.selection).forget(&change.items_removed));
            }
            return self.load_in(w, self.timing.settle, 0);
        }
        let Some(change) = Change::of(message, &self.session.user_id()) else { return };
        let change = Arc::new(change);
        w.told.tell(change.clone());
        w.kept.values_mut().for_each(|k| _ = k.state.apply(&change));
        self.state.send_if_modified(|s| s.apply(&change));
        if w.follows_marks(Some(&change)) {
            self.load_in(w, self.timing.settle, 0);
        }
    }
}

impl LibraryState {
    /// Takes in piece `n` of a list the server counts.
    fn put(&mut self, source: &Source, n: usize, page: Page) {
        let limit = source.size.unwrap_or(PIECE).min(PIECE);
        // (Some old servers know no pieces and send everything.)
        if page.items.len() > limit {
            (self.total, self.paging, self.items) = (Some(page.items.len()), None, Items::of(page.items));
            return;
        }
        let total = (page.total.max(0) as usize).max(if page.items.is_empty() { 0 } else { source.start + n * PIECE + page.items.len() });
        self.items.put(n, page.items, source.len(total));
        self.total = Some(total);
        self.paging = source.size.map(|size| Paging { start: source.start, size, total }).filter(Paging::needed);
    }

    /// Takes in the next piece of a list of unknown length: it ends where a piece is short.
    fn append(&mut self, n: usize, items: Vec<BaseItemDto>) {
        let first = |items: &[BaseItemDto]| items.first().and_then(|i| i.id.clone());
        if n > 0 && (items.is_empty() || first(&items) == first(self.items.head())) {
            self.total = Some(self.items.len());
        } else if items.len() > PIECE {
            (self.total, self.items) = (Some(items.len()), Items::of(items));
        } else {
            let (count, len) = (items.len(), n * PIECE + items.len());
            self.items.put(n, items, len);
            self.total = (count < PIECE).then_some(len);
        }
    }
}

/// The items that are selected, and the ids of those that were not read yet.
fn selected(s: &LibraryState) -> (Vec<BaseItemDto>, Vec<String>) {
    let known: Vec<BaseItemDto> = s.items.iter().map(|(_, i)| i).filter(|i| i.id.as_deref().is_some_and(|id| s.selection.is_selected(id))).cloned().collect();
    let there: HashSet<&str> = known.iter().filter_map(|i| i.id.as_deref()).collect();
    let unread = s.selection.ids().filter(|id| !there.contains(id)).map(str::to_owned).collect();
    (known, unread)
}

/// One time through what the page shows.
struct Load {
    library: Weak<Inner>,
    session: Arc<Session>,
    turn: u64,
    since: Since,
    new: bool,
    tries: u32,
}

impl Load {
    /// None: a newer load has taken over, or nobody wants it any more.
    fn change<R>(&self, f: impl FnOnce(&Arc<Inner>, &mut Work) -> R) -> Option<R> {
        let inner = self.library.upgrade()?;
        let mut w = inner.work.lock();
        let r = (w.turn == self.turn).then(|| f(&inner, &mut w));
        drop(w);
        r
    }

    async fn run(self, mut place: Place, old: Option<Source>, wanted: Range<usize>, rows: Arc<Vec<ItemRow>>, read: usize) {
        match load::about(&self.session, &mut place).await {
            Ok(false) => {}
            Ok(true) => _ = self.change(|inner, w| {
                w.place = place.clone();
                inner.show(w, |_| ());
            }),
            Err(e) => return self.failed(&e),
        }
        match &place {
            Place::Tab(tab) if place.view() != TabView::Items => {
                let arrived = |rows: &[ItemRow]| {
                    if self.new && !rows.is_empty() {
                        self.show_rows(rows.to_vec(), None);
                    }
                };
                match load::rows(&self.session, tab, place.letter(), &rows, read, false, arrived).await {
                    Ok(Rows { rows, read, more, problem }) => self.show_rows(rows, Some((read, more, problem))),
                    Err(e) => self.failed(&e),
                }
            }
            _ => match load::items(&self.session, &place, old, wanted).await {
                Ok(found) => self.show_items(found),
                Err(e) => self.failed(&e),
            },
        }
    }

    fn show_items(&self, Found { source, mut pieces }: Found) {
        self.change(|inner, w| {
            for (_, page) in &mut pieces {
                w.told.fresh(&self.session, &mut page.items, &self.since);
            }
            let new = std::mem::take(&mut w.new);
            let same = !new && w.source.as_ref().is_some_and(|old| old.order == source.order && old.request.key() == source.request.key());
            if !same {
                w.drop_parts();
                w.meanwhile.clear();
            }
            w.meanwhile.extend(pieces.iter().map(|(n, _)| *n));
            w.failed_parts.clear();
            (w.failed_load, w.read_at) = (false, Instant::now());
            if source.size.is_some() && source.start != w.place.start() {
                w.place.set_start(source.start, &self.session.settings);
            }
            if new {
                w.lists += 1;
                inner.wanted.send_replace(0..0);
            }
            let (list, look, counted) = (w.lists, w.place.look(), source.request.is_counted());
            inner.show(w, |s| {
                if new {
                    (s.list, s.items, s.rows, s.more_rows) = (list, Items::default(), Arc::default(), false);
                }
                if counted {
                    pieces.into_iter().for_each(|(n, page)| s.put(&source, n, page));
                } else {
                    s.items = Items::default();
                    for (n, page) in pieces {
                        if n == 0 || s.total.is_none() {
                            s.append(n, page.items);
                        }
                    }
                }
                let shown = |look: &Look| format!("{:?}{:?}", look.card, look.rows);
                let looks = Look::new(look, s.items.head());
                if new || shown(&looks) != shown(&s.look) {
                    s.look = looks;
                }
                (s.loading, s.problem, s.revision) = (false, None, s.revision + 1);
            });
            let items = inner.state.borrow().items.clone();
            w.stale = (0..items.len().div_ceil(PIECE)).filter(|n| items.has(*n) && !w.meanwhile.contains(n)).collect();
            w.source = Some(source);
            inner.pump(w);
            if let Refresh::Interval(millis) = w.place.refresh() {
                inner.load_in(w, Duration::from_millis(millis), 0);
            }
        });
    }

    /// `end`: these are all, with where the next ones start, whether there are any, and what is
    /// missing.
    fn show_rows(&self, mut rows: Vec<ItemRow>, end: Option<(usize, bool, Option<LoadProblem>)>) {
        let empty = rows.is_empty();
        let retry = self.change(|inner, w| {
            w.told.fresh_rows(&self.session, &mut rows, &self.since);
            let new = std::mem::take(&mut w.new);
            w.lists += u64::from(new);
            w.source = None;
            let list = w.lists;
            if let Some((read, _, problem)) = end {
                (w.rows_read, w.read_at, w.failed_load) = (read, Instant::now(), problem.is_some());
                w.drop_parts();
            }
            inner.show(w, |s| {
                if new {
                    (s.list, s.items, s.total, s.paging, s.more_rows) = (list, Items::default(), None, None, false);
                }
                (s.rows, s.revision) = (Arc::new(rows), s.revision + 1);
                if let Some((_, more, problem)) = end {
                    (s.more_rows, s.problem, s.loading) = (more, problem, false);
                }
            });
            inner.pump(w);
        });
        if retry.is_some() && end.is_some_and(|(_, _, problem)| problem.is_some()) && !empty {
            self.try_later();
        }
    }

    fn failed(&self, e: &jellyfin_api::Error) {
        log::warn!("library: {e}");
        let problem = load_problem(e);
        let retry = self.change(|inner, w| {
            (w.failed_load, w.read_at) = (true, Instant::now());
            let new = w.new;
            if new {
                // The old items are not what was asked for.
                (w.source, w.rows_read) = (None, 0);
                w.stale.clear();
            }
            inner.show(w, |s| {
                if new {
                    (s.items, s.rows, s.more_rows, s.total, s.paging) = Default::default();
                }
                (s.loading, s.problem) = (false, Some(problem));
            });
            !new
        });
        // (Without anything on it the page is the problem, with a button to try again.)
        if retry == Some(true) {
            self.try_later();
        }
    }

    fn try_later(&self) {
        if self.tries < TRIES {
            self.change(|inner, w| inner.load_in(w, inner.timing.again * 2u32.pow(self.tries), self.tries + 1));
        }
    }
}

/// The library's own name and picture.
async fn name(library: Weak<Inner>, session: Arc<Session>) {
    let Some((parent, kind)) = library.upgrade().and_then(|l| l.tabs.as_ref().map(|t| (t.parent.clone(), t.collection_type.clone()))) else { return };
    let user_id = Some(session.user_id());
    let item = match parent {
        Some(id) => session.client.get_item(&id, &GetItemParams { user_id }).await,
        None => {
            let views = session.client.get_user_views(&GetUserViewsParams { user_id, ..Default::default() }).await;
            let is = |i: &BaseItemDto| kind.is_some() && i.collection_type.as_ref().map(|c| c.as_str()) == kind.as_deref();
            match views.map(|v| v.items.unwrap_or_default().into_iter().find(is)) {
                Ok(Some(item)) => Ok(item),
                Ok(None) => return,
                Err(e) => Err(e),
            }
        }
    };
    match (item, library.upgrade()) {
        (Ok(item), Some(inner)) => {
            let mut w = inner.work.lock();
            inner.show(&mut w, |s| {
                s.title = item.name.clone().map_or(s.title.clone(), Title::Text);
                s.item = Some(Arc::new(item));
            });
        }
        // The general name does as well.
        (Err(e), _) => log::warn!("library name: {e}"),
        _ => {}
    }
}

async fn listen(library: Weak<Inner>, mut news: broadcast::Receiver<News>, mut wanted: watch::Receiver<Range<usize>>) {
    loop {
        tokio::select! {
            moved = wanted.changed() => {
                let (Ok(()), Some(inner)) = (moved, library.upgrade()) else { return };
                wanted.mark_unchanged();
                inner.pump(&mut inner.work.lock());
            }
            news = news.recv() => {
                let Some(inner) = library.upgrade() else { return };
                match news {
                    Ok(News::Message(m)) => inner.hear(&m),
                    Ok(News::Back) => {
                        let mut w = inner.work.lock();
                        w.kept.values_mut().for_each(|k| k.old = true);
                        if w.failed_load || w.new {
                            inner.load(&mut w, false, 0);
                        } else {
                            w.part_tries = 0;
                            inner.retry(&mut w);
                            inner.load_in(&mut w, inner.timing.settle, 0);
                        }
                    }
                    Ok(News::Marked) => {
                        let mut w = inner.work.lock();
                        if w.follows_marks(None) {
                            inner.load(&mut w, false, 0);
                        }
                    }
                    Ok(News::Arranged) => {
                        let mut w = inner.work.lock();
                        w.kept.values_mut().for_each(|k| k.old = true);
                        inner.load_in(&mut w, TOGETHER, 0);
                    }
                    Ok(News::Look) => inner.state.send_modify(|s| s.revision += 1),
                    Err(broadcast::error::RecvError::Lagged(_)) => inner.load_in(&mut inner.work.lock(), inner.timing.settle, 0),
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}
