//! The details service: keeps the page of one item.
//!
//! The item comes first, then its sections, each in its place when it arrives. A page that is
//! read again keeps what it shows until the new answers are here, and what did not come stays as
//! it was. Answers for an item that was left behind are dropped.

use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use jellyfin_api::generated::api::{GetGenreParams, GetItemParams, GetMusicGenreParams, GetPersonParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaSourceInfo, SeriesTimerInfoDto};
use media_rules::problem::{LoadProblem, load_problem};
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::AbortHandle;
use tokio::time::sleep;

use super::play;
use super::sections::{self, Ask, Asker, Section};
use super::state::{DetailsState, change};
use super::tracks::Picked;
use crate::jellyfin::events::{self, UserDataChange, same_id};
use crate::jellyfin::items;
use crate::jellyfin::live::News;
use crate::jellyfin::route::{DetailsLookup, DetailsTarget, Route};
use crate::jellyfin::session::Session;
use crate::jellyfin::start::{self, NoStart, Start, Trailers};
use crate::runtime;
use crate::settings::Shared;

/// Belongs to one session. What it does ends with its last copy.
#[derive(Clone)]
pub struct Details(Arc<Inner>);

struct Inner {
    session: Arc<Session>,
    timing: Timing,
    state: watch::Sender<DetailsState>,
    events: broadcast::Sender<DetailsEvent>,
    tasks: Shared<Tasks>,
}

/// What happens once.
#[derive(Debug, Clone, PartialEq)]
pub enum DetailsEvent {
    /// The item is gone. This page comes in place of its own.
    Leave(Route),
}

/// Held while the state changes.
#[derive(Default)]
struct Tasks {
    /// Only the last load changes anything.
    turn: u64,
    /// The same for the parts that marks change, within one turn.
    part: u64,
    /// The same for the version.
    version: u64,
    load: Option<AbortHandle>,
    /// A load is under way.
    busy: bool,
    /// What marks change, of this much. Until it was read.
    reach: Option<Reach>,
    later: Option<AbortHandle>,
    part_load: Option<AbortHandle>,
    version_load: Option<AbortHandle>,
    listen: Option<AbortHandle>,
    /// What was watched since the load began. Its answers may be older.
    since: Vec<UserDataChange>,
}

/// What is asked for again after marks changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    NextUp,
    /// Every list whose items or numbers depend on marks.
    Lists,
}

impl Reach {
    fn has(self, ask: &Ask) -> bool {
        match self {
            Reach::NextUp => *ask == Ask::NextUp,
            Reach::Lists => ask.follows_marks(),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let t = std::mem::take(&mut *self.tasks.lock());
        [t.load, t.later, t.part_load, t.version_load, t.listen].into_iter().flatten().for_each(|t| t.abort());
    }
}

/// Requests at the same time.
const AT_ONCE: usize = 5;

#[derive(Clone, Copy)]
pub struct Timing {
    /// Until the next episode of a series is asked for after something was watched: the server
    /// says so of the episode, its season and the series, one after the other.
    pub next: Duration,
    /// How long changes of the library are left to come together before the page is read again.
    pub settle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { next: Duration::from_millis(500), settle: Duration::from_secs(10) }
    }
}

impl Details {
    /// Starts loading.
    pub fn new(session: Arc<Session>, target: DetailsTarget) -> Self {
        Self::with(session, target, Timing::default())
    }

    pub fn with(session: Arc<Session>, target: DetailsTarget, timing: Timing) -> Self {
        let news = session.live.listen();
        let (state, events) = (watch::channel(DetailsState::new(target)).0, broadcast::channel(8).0);
        let page = Self(Arc::new(Inner { session, timing, state, events, tasks: Shared::new(Tasks::default()) }));
        let listen = runtime::handle().spawn(listen(Arc::downgrade(&page.0), news));
        page.0.tasks.lock().listen = Some(listen.abort_handle());
        page.load();
        page
    }

    pub fn watch(&self) -> watch::Receiver<DetailsState> {
        self.0.state.subscribe()
    }

    pub fn events(&self) -> broadcast::Receiver<DetailsEvent> {
        self.0.events.subscribe()
    }

    // ------------------------------------------------------------ what the user does

    /// Another item in place of this one. From season to season the list of them stays.
    pub fn show(&self, target: DetailsTarget) {
        let mut tasks = self.0.tasks.lock();
        // Nothing of the item before may arrive.
        tasks.turn += 1;
        self.0.state.send_modify(|s| {
            let seasons = std::mem::take(&mut s.seasons);
            *s = DetailsState::new(target);
            let DetailsLookup::Item(id) = &s.target.lookup else { return };
            if seasons.iter().any(|x| same_id(x.id.as_deref(), Some(id))) {
                s.seasons = seasons;
            }
        });
        drop(tasks);
        self.load();
    }

    /// Reads everything again: "Try again", or something was edited.
    pub fn refresh(&self) {
        self.load();
    }

    /// The page is in front again: what did not come is asked for once more.
    pub fn back_in_front(&self) {
        if self.0.state.borrow().problem.is_some() {
            self.load();
        }
    }

    /// Another version (ITEM-045): the page is about that one, with its own tracks.
    pub fn pick_version(&self, id: &str) {
        let mut tasks = self.0.tasks.lock();
        if let Some(old) = tasks.version_load.take() {
            old.abort();
        }
        tasks.version += 1;
        let (turn, version) = (tasks.turn, tasks.version);
        let mut own = false;
        self.0.state.send_modify(|s| {
            s.picked = Picked { version: Some(id.to_owned()), ..Default::default() };
            own = s.opened.as_ref().is_some_and(|i| same_id(i.id.as_deref(), Some(id)));
            if own {
                s.item = s.opened.clone();
                s.fill_known(&self.0.session);
            }
        });
        if own {
            return;
        }
        let (page, session, id) = (Arc::downgrade(&self.0), self.0.session.clone(), id.to_owned());
        let load = runtime::handle().spawn(async move {
            let answer = session.client.get_item(&id, &GetItemParams { user_id: Some(session.user_id()) }).await;
            let Some(page) = page.upgrade() else { return };
            match answer {
                Ok(item) => {
                    let mut tasks = page.tasks.lock();
                    if (tasks.turn, tasks.version) == (turn, version) {
                        let item = page.fresh(&mut tasks, item);
                        page.state.send_modify(|s| {
                            s.item = Some(Arc::new(item));
                            s.fill_known(&session);
                        });
                    }
                }
                // The choice holds: only the header stays that of the version before.
                Err(e) => log::warn!("version: {e}"),
            }
        });
        tasks.version_load = Some(load.abort_handle());
    }

    pub fn pick_audio(&self, index: i32) {
        self.0.state.send_modify(|s| s.picked.audio = Some(index));
    }

    /// -1: off.
    pub fn pick_subtitle(&self, index: i32) {
        self.0.state.send_modify(|s| s.picked.subtitle = Some(index));
    }

    /// The versions as the player would get them (PLAY-049), with the addresses of their
    /// subtitles. For the item that is shown; late ones are dropped.
    pub fn set_sources(&self, item: &str, sources: Vec<MediaSourceInfo>) {
        self.0.state.send_if_modified(|s| {
            let Some(opened) = s.opened.as_mut().filter(|i| same_id(i.id.as_deref(), Some(item))) else { return false };
            Arc::make_mut(opened).media_sources = Some(sources);
            true
        });
    }

    /// What Play starts, with the version and tracks that are picked. `from_beginning`: even if
    /// it was stopped halfway.
    pub async fn start(&self, from_beginning: bool) -> Result<Start, NoStart> {
        let (item, target, picked) = {
            let s = self.0.state.borrow();
            (s.item.clone().ok_or("OpenItemFailed")?, s.play_target(), s.picked.clone())
        };
        if item.r#type == Some(K::Program) {
            return start::channel_of(&self.0.session, &item).await;
        }
        Ok(play::start(&item, target, &picked, from_beginning, chrono::Utc::now()))
    }

    pub async fn trailers(&self) -> Result<Trailers, NoStart> {
        let item = self.item().ok_or("TrailerFailed")?;
        start::trailers(&self.0.session, &item).await
    }

    pub async fn mix(&self) -> Result<Start, NoStart> {
        let item = self.item().ok_or("MixFailed")?;
        start::mix(&self.0.session, &item).await
    }

    fn item(&self) -> Option<Arc<BaseItemDto>> {
        self.0.state.borrow().item.clone()
    }

    /// Makes the versions items of their own again, for administrators. Ask first, with
    /// "HeaderSplitMedia" and "ConfirmSplitMedia". The error is a text to say.
    pub async fn split_versions(&self) -> Result<(), NoStart> {
        let client = &self.0.session.client;
        let id = self.item().and_then(|i| i.id.clone()).ok_or("MessageSplitVersionsError")?;
        let split = async {
            client.delete_alternate_sources(&id).await?;
            client.refresh_library().await
        };
        let done = split.await.map_err(|e| {
            log::warn!("split: {e}");
            "MessageSplitVersionsError"
        });
        self.load();
        done
    }

    /// Puts an entry of the playlist at another place, counted from 0. The page follows.
    pub async fn move_entry(&self, entry: &str, to: usize) -> Result<(), LoadProblem> {
        let Some(playlist) = self.item().and_then(|i| i.id.clone()) else { return Ok(()) };
        self.0.state.send_if_modified(|s| s.put_entry(entry, to));
        let moved = self.0.session.client.move_item(&playlist, entry, &(to as i32)).await;
        self.load();
        moved.map_err(|e| {
            log::warn!("move: {e}");
            load_problem(&e)
        })
    }

    // ------------------------------------------------------------ what the server says

    /// A message of the server.
    pub fn apply(&self, message: &Value) {
        let data = &message["Data"];
        let own = self.0.state.borrow().opened.clone();
        match message["MessageType"].as_str().unwrap_or_default() {
            "UserDataChanged" => self.watched(data),
            "LibraryChanged" => self.library(data, own),
            // A page about something on TV shows whether it is recorded.
            "TimerCreated" | "TimerCancelled" | "SeriesTimerCreated" | "SeriesTimerCancelled" => {
                let timer = self.0.state.borrow().timer.clone();
                let ours = timer.as_ref().is_some_and(|t| same_id(t.id.as_deref(), data["Id"].as_str()));
                if ours && message["MessageType"] == "SeriesTimerCancelled" {
                    self.leave(Route::live_tv());
                } else if timer.is_some() || own.is_some_and(|i| matches!(i.r#type, Some(K::Program | K::Recording))) {
                    self.load_in(self.0.timing.next);
                }
            }
            _ => {}
        }
    }

    fn watched(&self, data: &Value) {
        let (whose, changes) = events::parse_user_data(data);
        if whose.is_none_or(|w| w != self.0.session.user_id()) {
            return;
        }
        let mut tasks = self.0.tasks.lock();
        if tasks.busy || tasks.reach.is_some() {
            tasks.since.extend(changes.iter().cloned());
        }
        let mut series = false;
        self.0.state.send_if_modified(|s| {
            let here = s.apply(&changes);
            series = here && s.opened.as_ref().is_some_and(|i| i.r#type == Some(K::Series));
            if here {
                // An episode that was watched need not be hidden any more.
                s.fill_known(&self.0.session);
            }
            here
        });
        drop(tasks);
        if series {
            self.read_parts(Reach::NextUp, self.0.timing.next);
        }
    }

    fn library(&self, data: &Value, own: Option<Arc<BaseItemDto>>) {
        let Some(own) = own else { return };
        let change = events::parse_library_changed(data);
        let is_own = |list: &[String]| list.iter().any(|id| same_id(own.id.as_deref(), Some(id)));
        if is_own(&change.items_removed) {
            return self.leave(match items::parent_after_delete(&own) {
                Some(parent) => Route::Details(DetailsTarget::item(parent, own.server_id.clone())),
                None => Route::home(),
            });
        }
        self.0.state.send_if_modified(|s| s.take_out(&change.items_removed));
        let of_another_version = |v: &MediaSourceInfo| change.items_removed.iter().any(|id| same_id(v.id.as_deref(), Some(id)));
        if own.media_sources.iter().flatten().any(of_another_version) {
            return self.load();
        }
        let updated: Vec<String> = data["ItemsUpdated"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(Into::into)).collect();
        if is_own(&updated) || events::library_change_affects(&change, own.id.as_deref()) {
            self.load_in(self.0.timing.settle);
        }
    }

    fn leave(&self, to: Route) {
        // An error only says that nobody listens.
        _ = self.0.events.send(DetailsEvent::Leave(to));
    }

    // ------------------------------------------------------------ loading

    /// In place of whatever is planned.
    fn load_in(&self, wait: Duration) {
        let page = Arc::downgrade(&self.0);
        let later = runtime::handle().spawn(async move {
            sleep(wait).await;
            if let Some(page) = page.upgrade() {
                Details(page).load();
            }
        });
        if let Some(old) = self.0.tasks.lock().later.replace(later.abort_handle()) {
            old.abort();
        }
    }

    fn load(&self) {
        let mut tasks = self.0.tasks.lock();
        (tasks.turn, tasks.busy, tasks.reach) = (tasks.turn + 1, true, None);
        tasks.since.clear();
        let mut target = None;
        self.0.state.send_modify(|s| {
            (s.loading, s.problem) = (true, None);
            target = Some(s.target.clone());
        });
        let Some(target) = target else { return };
        let load = Load { page: Arc::downgrade(&self.0), session: self.0.session.clone(), turn: tasks.turn, part: None };
        let load = runtime::handle().spawn(load.run(target));
        // What was planned is done with this. (It may be what called here: it has nothing left to do.)
        let old = [tasks.load.replace(load.abort_handle()), tasks.later.take(), tasks.part_load.take()];
        old.into_iter().flatten().for_each(|t| t.abort());
    }

    /// Asks again for what marks change.
    fn read_parts(&self, reach: Reach, wait: Duration) {
        let mut tasks = self.0.tasks.lock();
        let Some(item) = self.0.state.borrow().opened.clone() else { return };
        if tasks.busy {
            // Its answers may be from before.
            drop(tasks);
            return self.load_in(wait);
        }
        let reach = tasks.reach.map_or(reach, |r| r.max(reach));
        (tasks.reach, tasks.part) = (Some(reach), tasks.part + 1);
        let load = Load { page: Arc::downgrade(&self.0), session: self.0.session.clone(), turn: tasks.turn, part: Some(tasks.part) };
        let load = runtime::handle().spawn(async move {
            sleep(wait).await;
            load.run_parts(item, reach).await;
        });
        if let Some(old) = tasks.part_load.replace(load.abort_handle()) {
            old.abort();
        }
    }
}

impl Inner {
    /// An answer may be older than what was told since it was asked for, and does not have the
    /// marks that are under way.
    fn fresh(&self, tasks: &mut Tasks, mut item: BaseItemDto) -> BaseItemDto {
        change(&mut item, &tasks.since);
        self.session.marks.overlay(std::slice::from_mut(&mut item));
        item
    }

    fn fresh_list(&self, tasks: &mut Tasks, items: &mut [BaseItemDto]) {
        for item in items.iter_mut() {
            change(item, &tasks.since);
        }
        self.session.marks.overlay(items);
    }

    fn fresh_sections(&self, tasks: &mut Tasks, sections: &mut [Section]) {
        for s in sections {
            self.fresh_list(tasks, Arc::make_mut(&mut s.row.items).as_mut_slice());
        }
    }
}

async fn listen(page: Weak<Inner>, mut news: broadcast::Receiver<News>) {
    loop {
        let news = news.recv().await;
        let Some(page) = page.upgrade().map(Details) else { return };
        match news {
            Ok(News::Message(m)) => page.apply(&m),
            // Messages were missed.
            Ok(News::Back) | Err(broadcast::error::RecvError::Lagged(_)) => page.load_in(Duration::ZERO),
            Ok(News::Marked) => {
                let follows = |s: &DetailsState| s.has_episodes() || s.is_list();
                if follows(&page.0.state.borrow()) {
                    page.read_parts(Reach::Lists, Duration::ZERO);
                }
            }
            Ok(News::Arranged) => page.load_in(Duration::ZERO),
            Ok(News::Look) => {
                let tasks = page.0.tasks.lock();
                page.0.state.send_modify(|s| s.fill_known(&page.0.session));
                drop(tasks);
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

struct Load {
    page: Weak<Inner>,
    session: Arc<Session>,
    turn: u64,
    /// Set when it reads only what marks change.
    part: Option<u64>,
}

enum Answer {
    Seasons(jellyfin_api::Result<Vec<BaseItemDto>>),
    Sections(jellyfin_api::Result<Vec<Section>>),
}

impl Load {
    /// False: a newer load has taken over, or nobody wants it any more.
    fn change(&self, f: impl FnOnce(&Inner, &mut Tasks, &mut DetailsState)) -> bool {
        let Some(page) = self.page.upgrade() else { return false };
        let mut tasks = page.tasks.lock();
        let current = tasks.turn == self.turn && self.part.is_none_or(|p| p == tasks.part);
        if current {
            page.state.send_modify(|s| f(&page, &mut tasks, s));
        }
        drop(tasks);
        current
    }

    async fn run(self, target: DetailsTarget) {
        let (item, timer) = match self.item(&target.lookup).await {
            Ok(found) => found,
            Err(e) => {
                log::warn!("details: {e}");
                let problem = load_problem(&e);
                self.change(|_, tasks, s| {
                    tasks.busy = false;
                    (s.loading, s.problem) = (false, Some(problem));
                });
                return;
            }
        };
        let manages_tv = self.session.policy().and_then(|p| p.enable_live_tv_management) == Some(true);
        let asks = sections::asks(&item, timer.as_ref(), manages_tv);
        let version = self.version(&item).await;
        let current = self.change(|page, tasks, s| {
            let opened = Arc::new(page.fresh(tasks, item.clone()));
            // What this item does not have any more goes. The rest stays until its answer is here.
            Arc::make_mut(&mut s.sections).retain(|x| asks.iter().any(|a| a.owns(&opened, x)));
            let there = |id: &str| opened.media_sources.iter().flatten().any(|x| same_id(x.id.as_deref(), Some(id)));
            if s.picked.version.as_deref().is_some_and(|id| !there(id)) {
                s.picked = Picked::default();
            }
            match &s.picked.version {
                Some(id) if !same_id(opened.id.as_deref(), Some(id)) => {
                    // (Without one its own request is still under way.)
                    let version = version.filter(|v| same_id(v.id.as_deref(), Some(id)));
                    s.item = version.map(|v| Arc::new(page.fresh(tasks, v))).or(s.item.take()).or(Some(opened.clone()));
                }
                _ => s.item = Some(opened.clone()),
            }
            (s.opened, s.timer) = (Some(opened), timer.map(Arc::new));
            s.fill_known(&page.session);
        });
        if current && self.read(&item, asks).await {
            self.change(|_, tasks, s| {
                tasks.busy = false;
                tasks.since.clear();
                s.loading = false;
            });
        }
    }

    async fn run_parts(self, item: Arc<BaseItemDto>, reach: Reach) {
        let asks = sections::asks(&item, None, false).into_iter().filter(|a| reach.has(a)).collect();
        if self.read(&item, asks).await {
            self.change(|_, tasks, _| {
                tasks.reach = None;
                tasks.since.clear();
            });
        }
    }

    /// False: a newer load has taken over.
    async fn read(&self, item: &BaseItemDto, asks: Vec<Ask>) -> bool {
        let display = self.session.configuration().display_missing_episodes;
        let asker = Asker { client: &self.session.client, user_id: self.session.user_id(), missing_episodes: display == Some(true) };
        let one = |ask: Ask| {
            let asker = &asker;
            async move {
                let answer = match ask {
                    Ask::Seasons => Answer::Seasons(asker.seasons(item).await),
                    _ => Answer::Sections(asker.sections(&ask, item).await),
                };
                (ask, answer)
            }
        };
        let mut answers = stream::iter(asks).map(one).buffer_unordered(AT_ONCE);
        while let Some((ask, answer)) = answers.next().await {
            let current = self.change(|page, tasks, s| match answer {
                Answer::Seasons(Ok(mut seasons)) => {
                    page.fresh_list(tasks, &mut seasons);
                    s.seasons = Arc::new(seasons);
                }
                Answer::Sections(Ok(mut new)) => {
                    page.fresh_sections(tasks, &mut new);
                    s.answer(&ask, new);
                }
                Answer::Seasons(Err(e)) | Answer::Sections(Err(e)) => {
                    log::warn!("details, {ask:?}: {e}");
                    s.failed(&ask, load_problem(&e));
                }
            });
            if !current {
                return false;
            }
        }
        true
    }

    async fn item(&self, lookup: &DetailsLookup) -> jellyfin_api::Result<(BaseItemDto, Option<SeriesTimerInfoDto>)> {
        let (api, user_id) = (&self.session.client, Some(self.session.user_id()));
        let item = match lookup {
            DetailsLookup::Item(id) => api.get_item(id, &GetItemParams { user_id }).await?,
            DetailsLookup::Genre(name) => api.get_genre(name, &GetGenreParams { user_id }).await?,
            #[allow(deprecated)]
            DetailsLookup::MusicGenre(name) => api.get_music_genre(name, &GetMusicGenreParams { user_id }).await?,
            DetailsLookup::MusicArtist(name) => api.get_person(name, &GetPersonParams { user_id }).await?,
            DetailsLookup::SeriesTimer(id) => {
                let timer = api.get_series_timer(id).await?;
                return Ok((items::series_timer_item(&timer), Some(timer)));
            }
            DetailsLookup::Invalid => return Err(jellyfin_api::Error::Other("no such page".into())),
        };
        Ok((item, None))
    }

    /// The version that was picked, when the page is read again.
    async fn version(&self, item: &BaseItemDto) -> Option<BaseItemDto> {
        let id = self.page.upgrade()?.state.borrow().picked.version.clone().filter(|id| !same_id(item.id.as_deref(), Some(id)))?;
        self.session.client.get_item(&id, &GetItemParams { user_id: Some(self.session.user_id()) }).await.ok()
    }
}
