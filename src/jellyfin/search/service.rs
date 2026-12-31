//! The search service: takes the text of the field as it is typed and keeps what was found.
//!
//! What was found before stays, marked as old, until the new answers are here. Films, series and
//! episodes are shown first; everything else comes below them when all of it is there.

use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use jellyfin_api::models::BaseItemDto;
use media_rules::problem::{LoadProblem, load_problem, worst};
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::AbortHandle;
use tokio::time::sleep;

use super::plan::{self, Group, Query, Scope};
use super::recent;
use crate::jellyfin::events::{self, UserDataChange, same_id};
use crate::jellyfin::live::News;
use crate::jellyfin::route::Route;
use crate::jellyfin::session::Session;
use crate::runtime;
use crate::settings::Shared;

/// Belongs to one session. What it does ends with its last copy.
#[derive(Clone)]
pub struct Search(Arc<Inner>);

struct Inner {
    session: Arc<Session>,
    timing: Timing,
    state: watch::Sender<SearchState>,
    tasks: Shared<Tasks>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub scope: Scope,
    /// As it stands in the field.
    pub text: String,
    /// What was found, in groups by kind.
    pub groups: Arc<Vec<Group>>,
    /// The text they were found for.
    pub found_for: Option<String>,
    /// They are of the text before: another search is under way.
    pub old: bool,
    pub loading: bool,
    /// Every answer is here, and there is nothing for `found_for` ("SearchResultsEmpty").
    pub nothing: bool,
    /// Something did not come. With groups it is a notice, without any it is the page.
    pub problem: Option<LoadProblem>,
    /// For an empty field. They stay the same as long as the page is there.
    pub suggestions: Arc<Vec<BaseItemDto>>,
    /// The last searches of this user that led somewhere, for an empty field.
    pub recent: Arc<Vec<String>>,
}

impl SearchState {
    /// The field is empty: show the suggestions and the last searches.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// The address of the page as it is, to take the place of the one before.
    pub fn route(&self) -> Route {
        let Scope { parent_id, collection_type } = self.scope.clone();
        Route::Search { query: Some(self.text.clone()).filter(|t| !t.is_empty()), parent_id, collection_type }
    }

    /// The same search everywhere ("RetryWithGlobalSearch"), when it is only in one library.
    pub fn everywhere(&self) -> Option<Route> {
        let query = Some(self.text.clone()).filter(|t| !t.is_empty());
        self.scope.collection_type.is_some().then_some(Route::Search { query, parent_id: None, collection_type: None })
    }
}

/// Held while the state changes.
#[derive(Default)]
struct Tasks {
    /// Only the last search changes anything.
    turn: u64,
    /// The text that is being searched for.
    running: Option<String>,
    /// All answers for `found_for` are here.
    complete: bool,
    /// An input method is not done with its word.
    composing: bool,
    wait: Option<AbortHandle>,
    ask: Option<AbortHandle>,
    listen: Option<AbortHandle>,
    /// What was watched since the search began. Its answers may be older.
    since: Vec<UserDataChange>,
    suggestions: Vec<(Scope, Arc<Vec<BaseItemDto>>)>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let t = std::mem::take(&mut *self.tasks.lock());
        [t.wait, t.ask, t.listen].into_iter().flatten().for_each(|t| t.abort());
    }
}

/// Requests at the same time.
const AT_ONCE: usize = 6;

#[derive(Clone, Copy)]
pub struct Timing {
    /// The search begins so long after the last key.
    pub pause: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { pause: Duration::from_millis(250) }
    }
}

impl Search {
    /// Searches for `text` at once; without one it shows suggestions.
    pub fn new(session: Arc<Session>, scope: Scope, text: &str) -> Self {
        Self::with(session, scope, text, Timing::default())
    }

    pub fn with(session: Arc<Session>, scope: Scope, text: &str, timing: Timing) -> Self {
        let news = session.live.listen();
        let state = SearchState { recent: Arc::new(recent::list(&session)), ..Default::default() };
        let search = Self(Arc::new(Inner { session, timing, state: watch::channel(state).0, tasks: Shared::new(Tasks::default()) }));
        let listen = runtime::handle().spawn(listen(Arc::downgrade(&search.0), news));
        search.0.tasks.lock().listen = Some(listen.abort_handle());
        search.open(scope, text);
        search
    }

    pub fn watch(&self) -> watch::Receiver<SearchState> {
        self.0.state.subscribe()
    }

    /// The address of the page changed by something else than typing.
    pub fn open(&self, scope: Scope, text: &str) {
        let mut tasks = self.0.tasks.lock();
        let same = self.0.state.borrow().scope == scope;
        if !same {
            tasks.turn += 1;
            (tasks.running, tasks.complete) = (None, false);
        }
        self.0.state.send_modify(|s| {
            if !same {
                *s = SearchState { scope, recent: s.recent.clone(), ..Default::default() };
            }
            s.text = text.to_owned();
            // (Another page of the same kind may have added some.)
            s.recent = Arc::new(recent::list(&self.0.session));
        });
        drop(tasks);
        self.run();
    }

    // ------------------------------------------------------------ the field

    /// The text of the field changed.
    pub fn typed(&self, text: &str) {
        let same = !self.0.state.send_if_modified(|s| {
            let new = s.text != text;
            s.text = text.to_owned();
            new
        });
        if !same && !self.0.tasks.lock().composing {
            self.run_soon();
        }
    }

    /// An input method began a word (Japanese), or is done with it. Until then nothing is
    /// searched for.
    pub fn composing(&self, on: bool) {
        let mut tasks = self.0.tasks.lock();
        tasks.composing = on;
        if let Some(wait) = tasks.wait.take_if(|_| on) {
            wait.abort();
        }
        drop(tasks);
        if !on {
            self.run_soon();
        }
    }

    /// The Enter key. True: the results for this text are there, go to the first of them.
    /// Otherwise it searches at once.
    pub fn enter(&self) -> bool {
        let ready = {
            let s = self.0.state.borrow();
            s.found_for.as_deref() == Some(s.text.trim()) && !s.groups.is_empty()
        };
        if !ready {
            self.run();
        }
        ready
    }

    /// "Try again".
    pub fn try_again(&self) {
        self.run();
    }

    /// Shows everything that was found of this group.
    pub fn show_all(&self, group: &str) {
        self.0.state.send_modify(|s| {
            if let Some(g) = Arc::make_mut(&mut s.groups).iter_mut().find(|g| g.row.id == group) {
                g.show_all();
            }
        });
    }

    // ------------------------------------------------------------ the last searches

    /// A result was opened or played: its search is worth keeping.
    pub fn led_somewhere(&self) {
        let text = self.0.state.borrow().found_for.clone();
        self.change_recent(|s| text.iter().for_each(|t| recent::add(s, t)));
    }

    /// Searches for one of the last searches at once.
    pub fn search_again(&self, text: &str) {
        self.0.state.send_modify(|s| s.text = text.to_owned());
        self.run();
    }

    pub fn forget(&self, text: &str) {
        self.change_recent(|s| recent::remove(s, text));
    }

    pub fn forget_all(&self) {
        self.change_recent(recent::clear);
    }

    fn change_recent(&self, change: impl FnOnce(&Session)) {
        let session = &self.0.session;
        change(session);
        self.0.state.send_modify(|s| s.recent = Arc::new(recent::list(session)));
    }

    // ------------------------------------------------------------ searching

    fn run_soon(&self) {
        let (search, pause) = (Arc::downgrade(&self.0), self.0.timing.pause);
        let wait = runtime::handle().spawn(async move {
            sleep(pause).await;
            if let Some(search) = search.upgrade() {
                Search(search).run();
            }
        });
        if let Some(old) = self.0.tasks.lock().wait.replace(wait.abort_handle()) {
            old.abort();
        }
    }

    /// Brings what is shown in line with the text.
    fn run(&self) {
        let mut tasks = self.0.tasks.lock();
        // (It may be what called here: it has nothing left to do.)
        if let Some(wait) = tasks.wait.take() {
            wait.abort();
        }
        let (scope, text, found_for) = {
            let s = self.0.state.borrow();
            (s.scope.clone(), s.text.trim().to_owned(), s.found_for.clone())
        };
        if !text.is_empty() && tasks.running.as_ref() == Some(&text) {
            return;
        }
        let there = !text.is_empty() && tasks.complete && found_for.as_ref() == Some(&text);
        if there && tasks.running.is_none() {
            return;
        }
        // The search for another text is of no use any more.
        tasks.turn += 1;
        tasks.running = None;
        if let Some(ask) = tasks.ask.take() {
            ask.abort();
        }
        if there {
            self.0.state.send_modify(|s| (s.loading, s.old, s.nothing) = (false, false, s.groups.is_empty()));
            return;
        }
        if text.is_empty() {
            tasks.complete = false;
            let known = tasks.suggestions.iter().find(|(of, _)| *of == scope).map(|(_, list)| list.clone());
            let ask = known.is_none();
            self.0.state.send_modify(|s| {
                *s = SearchState {
                    loading: ask,
                    suggestions: known.unwrap_or_default(),
                    scope: s.scope.clone(),
                    text: s.text.clone(),
                    recent: s.recent.clone(),
                    ..Default::default()
                };
            });
            if ask {
                let task = runtime::handle().spawn(suggest(Arc::downgrade(&self.0), self.0.session.clone(), tasks.turn, scope));
                tasks.ask = Some(task.abort_handle());
            }
            return;
        }
        tasks.running = Some(text.clone());
        tasks.since.clear();
        self.0.state.send_modify(|s| {
            (s.loading, s.old, s.nothing, s.problem) = (true, !s.groups.is_empty(), false, None);
        });
        let display = self.0.session.configuration().display_missing_episodes;
        let queries = plan::queries(&scope, &text, &self.0.session.user_id(), display == Some(true));
        let task = runtime::handle().spawn(find(Arc::downgrade(&self.0), self.0.session.clone(), tasks.turn, text, queries));
        tasks.ask = Some(task.abort_handle());
    }

    /// A message of the server.
    pub fn apply(&self, message: &Value) {
        let data = &message["Data"];
        match message["MessageType"].as_str().unwrap_or_default() {
            "UserDataChanged" => {
                let (whose, changes) = events::parse_user_data(data);
                if whose.is_none_or(|w| w != self.0.session.user_id()) {
                    return;
                }
                let mut tasks = self.0.tasks.lock();
                if tasks.running.is_some() {
                    tasks.since.extend(changes.iter().cloned());
                }
                let about = |i: &BaseItemDto| changes.iter().any(|c| same_id(i.id.as_deref(), Some(&c.item_id)));
                self.edit(about, |items| items.iter_mut().for_each(|i| change(i, &changes)));
            }
            "LibraryChanged" => {
                let gone = events::parse_library_changed(data).items_removed;
                let is_gone = |i: &BaseItemDto| gone.iter().any(|g| same_id(i.id.as_deref(), Some(g)));
                self.edit(is_gone, |items| items.retain(|i| !is_gone(i)));
            }
            _ => {}
        }
    }

    /// Changes the groups that have an item it is about.
    fn edit(&self, about: impl Fn(&BaseItemDto) -> bool, change: impl Fn(&mut Vec<BaseItemDto>)) {
        self.0.state.send_if_modified(|s| {
            if !s.groups.iter().any(|g| g.all.iter().any(&about)) {
                return false;
            }
            for g in Arc::make_mut(&mut s.groups).iter_mut().filter(|g| g.all.iter().any(&about)) {
                change(Arc::make_mut(&mut g.all));
                change(Arc::make_mut(&mut g.row.items));
            }
            true
        });
    }
}

fn change(item: &mut BaseItemDto, changes: &[UserDataChange]) {
    for c in changes {
        events::apply_user_data(item, c);
    }
}

/// Changes the state for a search that is still the last one. False: it is not.
fn in_turn(search: &Weak<Inner>, turn: u64, f: impl FnOnce(&Inner, &mut Tasks, &mut SearchState)) -> bool {
    let Some(search) = search.upgrade() else { return false };
    let mut tasks = search.tasks.lock();
    let current = tasks.turn == turn;
    if current {
        search.state.send_modify(|s| f(&search, &mut tasks, s));
    }
    drop(tasks);
    current
}

async fn suggest(search: Weak<Inner>, session: Arc<Session>, turn: u64, scope: Scope) {
    let answer = session.client.get_items(&plan::suggestions(&scope, &session.user_id())).await;
    in_turn(&search, turn, |_, tasks, s| {
        s.loading = false;
        match answer {
            Ok(found) => {
                s.suggestions = Arc::new(found.items.unwrap_or_default());
                tasks.suggestions.push((scope, s.suggestions.clone()));
            }
            // The field works without them.
            Err(e) => log::warn!("suggestions: {e}"),
        }
    });
}

async fn find(search: Weak<Inner>, session: Arc<Session>, turn: u64, text: String, queries: Vec<Query>) {
    let (count, client) = (queries.len(), &session.client);
    let mut asked = stream::iter(queries).map(|q| async move { (q.ask(client).await, q) }).buffer_unordered(AT_ONCE);
    let mut answers: Vec<(Query, Vec<BaseItemDto>)> = Vec::new();
    let mut problem: Option<LoadProblem> = None;
    let mut seen = 0;
    while let Some((answer, query)) = asked.next().await {
        seen += 1;
        let first = plan::comes_first(&query);
        match answer {
            Ok(items) => answers.push((query, items)),
            Err(e) => {
                log::warn!("search: {e}");
                let p = load_problem(&e);
                problem = Some(problem.map_or(p, |old| worst(old, p)));
            }
        }
        let all = seen == count;
        if !all && !first {
            continue;
        }
        let groups = plan::groups(&answers, all);
        if !all && groups.is_empty() {
            continue;
        }
        let current = in_turn(&search, turn, |search, tasks, s| {
            let mut groups = groups;
            for g in &mut groups {
                fresh(search, tasks, Arc::make_mut(&mut g.all).as_mut_slice());
                fresh(search, tasks, Arc::make_mut(&mut g.row.items).as_mut_slice());
                // Shown in full while more was on its way.
                let before = s.groups.iter().find(|b| b.row.id == g.row.id && s.found_for.as_ref() == Some(&text));
                if before.is_some_and(|b| b.more() == 0 && b.all.len() == g.all.len()) {
                    g.show_all();
                }
            }
            (s.groups, s.found_for, s.old, s.loading) = (Arc::new(groups), Some(text.clone()), false, !all);
            if all {
                (s.problem, s.nothing) = (problem, problem.is_none() && s.groups.is_empty());
                // With a problem the same text is searched for again.
                (tasks.running, tasks.complete) = (None, problem.is_none());
            } else {
                tasks.complete = false;
            }
        });
        if !current {
            return;
        }
    }
}

/// An answer may be older than what was told since it was asked for.
fn fresh(search: &Inner, tasks: &Tasks, items: &mut [BaseItemDto]) {
    items.iter_mut().for_each(|i| change(i, &tasks.since));
    search.session.marks.overlay(items);
}

async fn listen(search: Weak<Inner>, mut news: broadcast::Receiver<News>) {
    loop {
        let news = news.recv().await;
        let Some(search) = search.upgrade().map(Search) else { return };
        match news {
            Ok(News::Message(m)) => search.apply(&m),
            Ok(News::Back) => {
                if search.0.state.borrow().problem.is_some() {
                    search.run();
                }
            }
            Ok(News::Look) => search.0.state.send_modify(|_| ()),
            Ok(News::Marked | News::Arranged) => {}
            // Some ticks may be from before; the next search has them.
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// The keys of the television's keyboard (SHELL-104): a letter, or "backspace".
pub fn with_key(text: &str, key: &str) -> String {
    let mut text = text.to_owned();
    match key {
        "backspace" => _ = text.pop(),
        _ => text.push_str(key),
    }
    text
}
