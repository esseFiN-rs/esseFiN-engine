//! The home service (SHELL-066…SHELL-091): keeps the rows of one user's home page.
//!
//! A page without rows shows them as they arrive, each when those above it are there, so that
//! nothing moves down later. A page with rows changes once, at the end, and keeps the rows of
//! what failed. With a folder to keep them in ([`Home::kept`]) it has rows from the beginning:
//! those of the last time.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use futures_util::stream::{FuturesUnordered, StreamExt};
use jellyfin_api::generated::api::GetUserViewsParams;
use jellyfin_api::models::BaseItemDto;
use media_rules::problem::{LoadProblem, load_problem, worst};
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::sleep;

use super::copy::{self, Copy};
use super::sections::{self, Answer, From, HomeSettings, Part, Row, SectionKind, TimerEvent};
use crate::jellyfin::events;
use crate::jellyfin::live::News;
use crate::jellyfin::session::Session;
use crate::runtime;
use crate::settings::Shared;
use crate::settings::user::HomeBanner;

/// Belongs to one session. What it does ends with its last copy.
#[derive(Clone)]
pub struct Home(Arc<Inner>);

struct Inner {
    session: Arc<Session>,
    timing: Timing,
    state: watch::Sender<HomeState>,
    tasks: Shared<Tasks>,
    /// Where the page is kept for the next start.
    file: Option<PathBuf>,
}

/// Held while the state changes.
#[derive(Default)]
struct Tasks {
    /// Only the last load changes anything.
    turn: u64,
    load: Option<AbortHandle>,
    /// A load that is to come.
    later: Option<AbortHandle>,
    /// Messages about marks that came during the load: its answers may be older.
    meanwhile: Vec<Value>,
    listen: Option<AbortHandle>,
    /// The page on its way to the disk.
    writing: Option<JoinHandle<()>>,
    /// The user has signed out: nothing is kept any more.
    left: bool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let tasks = std::mem::take(&mut *self.tasks.lock());
        [tasks.load, tasks.later, tasks.listen].into_iter().flatten().for_each(|t| t.abort());
    }
}

/// Requests at the same time, with the spotlight's one more.
const AT_ONCE: usize = 5;
/// Several changes of the settings are one.
const TOGETHER: Duration = Duration::from_millis(150);
/// How often rows that did not come are asked for again by themselves.
const TRIES: u32 = 4;

#[derive(Clone, Default)]
pub struct HomeState {
    pub libraries: Arc<Vec<BaseItemDto>>,
    pub spotlight: Option<Arc<Spotlight>>,
    /// It is not known yet whether there will be a spotlight: its place is kept.
    pub spotlight_pending: bool,
    pub rows: Arc<Vec<Row>>,
    pub loading: bool,
    /// Something did not come. With rows on the page it is a notice, without any it is the page.
    pub problem: Option<LoadProblem>,
}

/// The item at the top of the page. Its texts are made by [`spotlight_info`](super::sections::spotlight_info).
#[derive(Clone)]
pub struct Spotlight {
    pub item: BaseItemDto,
    pub from: From,
}

#[derive(Clone, Copy)]
pub struct Timing {
    /// After this an empty page shows what is there, whatever is missing above it.
    pub late: Duration,
    /// How long changes are left to come together before the rows are read again.
    pub settle: Duration,
    /// Until rows that did not come are asked for again; each time twice as long, four times.
    pub again: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { late: Duration::from_secs(2), settle: Duration::from_secs(10), again: Duration::from_secs(15) }
    }
}

impl Home {
    /// Starts loading.
    pub fn new(session: Arc<Session>) -> Self {
        Self::with(session, Timing::default())
    }

    pub fn with(session: Arc<Session>, timing: Timing) -> Self {
        let home = Self::make(session, timing, None);
        home.load(0);
        home
    }

    /// Starts with what was there the last time, and keeps it in this folder for the next. Not for
    /// somebody who does not want to stay signed in.
    pub fn kept(session: Arc<Session>, timing: Timing, folder: PathBuf) -> Self {
        let file = copy::file(&folder, &session.server.id, &session.user_id());
        let stays = session.settings.app().enable_auto_login();
        let home = Self::make(session, timing, stays.then(|| file.clone()));
        let weak = Arc::downgrade(&home.0);
        // (Held until the start has its place there: it ends with a load, which takes the place.)
        let mut tasks = home.0.tasks.lock();
        let start = runtime::handle().spawn(async move {
            let read = move || if stays { copy::read(&file) } else { copy::forget(&file); None };
            let copy = tokio::task::spawn_blocking(read).await.ok().flatten();
            let Some(home) = weak.upgrade().map(Home) else { return };
            if let Some(copy) = copy {
                home.show(copy);
            }
            home.load(0);
        });
        // It is the first load already: what is planned meanwhile does not put it off.
        tasks.load = Some(start.abort_handle());
        drop(tasks);
        home
    }

    /// Whoever was signed in is not any more.
    pub fn forget(&self) {
        let mut tasks = self.0.tasks.lock();
        tasks.turn += 1;
        tasks.left = true;
        if let Some(file) = self.0.file.clone() {
            // (After what may just be written.)
            let writing = tasks.writing.take();
            runtime::handle().spawn(async move {
                if let Some(w) = writing {
                    let _ = w.await;
                }
                let _ = tokio::task::spawn_blocking(move || copy::forget(&file)).await;
            });
        }
    }

    fn show(&self, copy: Copy) {
        let rows = copy.rows(&self.kinds(), &self.settings());
        if rows.is_empty() {
            return;
        }
        self.0.state.send_modify(|s| {
            s.libraries = Arc::new(copy.libraries);
            s.spotlight = copy.top.filter(|_| self.has_banner()).map(|(item, from)| Arc::new(Spotlight { item, from }));
            s.spotlight_pending = false;
            s.rows = Arc::new(rows);
        });
    }

    fn make(session: Arc<Session>, timing: Timing, file: Option<PathBuf>) -> Self {
        let news = session.live.listen();
        let spotlight_pending = session.settings.home_banner() != HomeBanner::Off;
        let state = watch::channel(HomeState { loading: true, spotlight_pending, ..Default::default() }).0;
        let home = Self(Arc::new(Inner { session, timing, state, tasks: Shared::new(Tasks::default()), file }));
        let listen = runtime::handle().spawn(listen(Arc::downgrade(&home.0), news));
        home.0.tasks.lock().listen = Some(listen.abort_handle());
        home
    }

    pub fn watch(&self) -> watch::Receiver<HomeState> {
        self.0.state.subscribe()
    }

    /// Reads everything again: after a change of the settings, or because somebody asks for it.
    pub fn refresh(&self) {
        self.load(0);
    }

    /// A message of the server. Marks change at once; the rows are read again a while later.
    pub fn apply(&self, message: &Value) {
        match message["MessageType"].as_str().unwrap_or_default() {
            "UserDataChanged" => {
                self.mark(message);
                if sections::user_data_affects(&self.kinds()) {
                    self.load_in(self.0.timing.settle, 0);
                }
            }
            "TimerCreated" | "TimerCancelled" | "SeriesTimerCancelled" => self.mark(message),
            "LibraryChanged" => {
                let (data, rows) = (&message["Data"], self.0.state.borrow().rows.clone());
                let any = rows.is_empty() || self.0.session.settings.home_banner() == HomeBanner::Newest;
                let any = any && events::library_change_affects(&events::parse_library_changed(data), None);
                if any || rows.iter().any(|r| sections::library_change_affects(r, data)) {
                    self.load_in(self.0.timing.settle, 0);
                }
            }
            _ => {}
        }
    }

    fn mark(&self, message: &Value) {
        let mut tasks = self.0.tasks.lock();
        self.0.state.send_if_modified(|s| mark(s, &self.0.session.user_id(), message));
        if self.0.state.borrow().loading {
            tasks.meanwhile.push(message.clone());
        }
    }

    /// Writes down what the page has.
    fn keep(&self) {
        let Some(file) = self.0.file.clone() else { return };
        let copy = {
            let s = self.0.state.borrow();
            Copy::new(&s.libraries, s.spotlight.as_ref().map(|t| (t.item.clone(), t.from)), &s.rows)
        };
        let mut tasks = self.0.tasks.lock();
        if tasks.left {
            return;
        }
        // One after the other: the last one counts.
        let before = tasks.writing.take();
        tasks.writing = Some(runtime::handle().spawn(async move {
            if let Some(b) = before {
                let _ = b.await;
            }
            let _ = tokio::task::spawn_blocking(move || copy::write(&file, &copy)).await;
        }));
    }

    fn has_banner(&self) -> bool {
        self.0.session.settings.home_banner() != HomeBanner::Off
    }

    fn kinds(&self) -> Vec<SectionKind> {
        sections::sections_from_settings(&self.0.session.settings.home_sections(false))
    }

    /// In place of whatever is planned.
    fn load_in(&self, wait: Duration, tries: u32) {
        let home = Arc::downgrade(&self.0);
        let later = runtime::handle().spawn(async move {
            sleep(wait).await;
            if let Some(home) = home.upgrade() {
                Home(home).load(tries);
            }
        });
        if let Some(old) = self.0.tasks.lock().later.replace(later.abort_handle()) {
            old.abort();
        }
    }

    fn settings(&self) -> HomeSettings {
        let s = &self.0.session;
        HomeSettings {
            use_episode_images: s.settings.use_episode_images_in_next_up_and_resume(),
            max_days_for_next_up: s.settings.max_days_for_next_up(),
            enable_rewatching: s.settings.enable_rewatching_in_next_up(),
            live_tv_access: s.policy().and_then(|p| p.enable_live_tv_access).unwrap_or(false),
            latest_excludes: s.configuration().latest_items_excludes.unwrap_or_default(),
            user_id: s.user_id(),
            banner: s.settings.home_banner(),
        }
    }

    fn load(&self, tries: u32) {
        let s = &self.0.session;
        let (settings, kinds) = (self.settings(), self.kinds());
        let mut tasks = self.0.tasks.lock();
        tasks.turn += 1;
        // The server may answer before it has taken a mark that is on its way to it.
        tasks.meanwhile = s.marks.under_way().into_iter().collect();
        self.0.state.send_modify(|s| {
            s.loading = true;
            if settings.banner == HomeBanner::Off {
                (s.spotlight, s.spotlight_pending) = (None, false);
            }
        });
        let first = self.0.state.borrow().rows.is_empty();
        let load = Load { home: Arc::downgrade(&self.0), turn: tasks.turn, session: s.clone(), late: self.0.timing.late, settings, kinds, first, tries };
        let load = runtime::handle().spawn(load.run());
        // What was planned is done with this. (It may be what called here: it has nothing left to do.)
        let old = [tasks.load.replace(load.abort_handle()), tasks.later.take()];
        old.into_iter().flatten().for_each(|t| t.abort());
    }
}

/// Changes the marks on the page. False: it stays as it is.
fn mark(s: &mut HomeState, user: &str, message: &Value) -> bool {
    let data = &message["Data"];
    let timer = match message["MessageType"].as_str().unwrap_or_default() {
        "UserDataChanged" => {
            let rows = sections::apply_user_data(Arc::make_mut(&mut s.rows).as_mut_slice(), user, data);
            let (whose, changes) = events::parse_user_data(data);
            let ours = whose.as_deref() == Some(user);
            let top = s.spotlight.as_mut().filter(|_| ours).map(Arc::make_mut);
            // Every change is applied, not only the first that fits.
            return top.is_some_and(|top| changes.iter().filter(|c| events::apply_user_data(&mut top.item, c)).count() > 0) || rows;
        }
        "TimerCreated" => TimerEvent::Created,
        "TimerCancelled" => TimerEvent::Cancelled,
        "SeriesTimerCancelled" => TimerEvent::SeriesCancelled,
        _ => return false,
    };
    sections::apply_timer_event(Arc::make_mut(&mut s.rows).as_mut_slice(), timer, data)
}

async fn listen(home: Weak<Inner>, mut news: broadcast::Receiver<News>) {
    loop {
        let news = news.recv().await;
        let Some(home) = home.upgrade().map(Home) else { return };
        match news {
            Ok(News::Message(m)) => home.apply(&m),
            Ok(News::Back) => {
                let missing = home.0.state.borrow().problem.is_some();
                home.load_in(if missing { Duration::ZERO } else { home.0.timing.settle }, 0);
            }
            Ok(News::Marked) => home.load(0),
            Ok(News::Arranged) => home.load_in(TOGETHER, 0),
            Ok(News::Look) => home.0.state.send_modify(|_| ()),
            Err(broadcast::error::RecvError::Lagged(_)) => home.load_in(home.0.timing.settle, 0),
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// One time through everything that is on the page.
struct Load {
    home: Weak<Inner>,
    turn: u64,
    session: Arc<Session>,
    late: Duration,
    settings: HomeSettings,
    kinds: Vec<SectionKind>,
    /// There was no row yet.
    first: bool,
    tries: u32,
}

/// What a load waits for.
enum Step {
    Late,
    Spotlight(Option<Arc<Spotlight>>, bool),
    Libraries(jellyfin_api::Result<Vec<BaseItemDto>>),
    Part(usize, jellyfin_api::Result<Vec<Row>>),
}

impl Load {
    /// False: a newer load has taken over, or nobody wants it any more.
    fn change(&self, f: impl FnOnce(&mut HomeState)) -> bool {
        let Some(home) = self.home.upgrade() else { return false };
        let tasks = home.tasks.lock();
        let current = tasks.turn == self.turn;
        if current {
            home.state.send_modify(|s| {
                f(s);
                for message in &tasks.meanwhile {
                    mark(s, &self.settings.user_id, message);
                }
            });
        }
        drop(tasks);
        current
    }

    async fn run(self) {
        let mut problem: Option<LoadProblem> = None;
        let mut miss = |what: &dyn std::fmt::Debug, e: &jellyfin_api::Error| {
            log::warn!("home: {what:?}: {e}");
            let p = load_problem(e);
            problem = Some(problem.map_or(p, |o| worst(o, p)));
        };
        let steps: FuturesUnordered<BoxFuture<'_, Step>> = FuturesUnordered::new();
        steps.push(sleep(self.late).map(|()| Step::Late).boxed());
        steps.push(self.libraries().boxed());
        let banner = self.settings.banner != HomeBanner::Off;
        if banner {
            steps.push(self.spotlight().boxed());
        }
        tokio::pin!(steps);
        let (mut parts, mut answers, mut queue): (Vec<Part>, Vec<Answer>, VecDeque<(usize, Part)>) = Default::default();
        // The libraries and the spotlight, if there is to be one, then the parts.
        let (mut waiting, mut late, mut top) = (1 + usize::from(banner), false, !banner);
        while waiting > 0 {
            let Some(step) = steps.next().await else { break };
            waiting -= usize::from(!matches!(step, Step::Late));
            let mut next = 0;
            let current = match step {
                Step::Late => {
                    late = true;
                    true
                }
                Step::Spotlight(found, failed) => {
                    top = true;
                    self.change(|s| {
                        s.spotlight_pending = false;
                        // What is shown is as good as what could not be asked for.
                        if !(failed && s.spotlight.is_some()) {
                            s.spotlight = found;
                        }
                    })
                }
                Step::Libraries(answer) => {
                    let mut libraries = Arc::default();
                    let current = self.change(|s| {
                        match answer {
                            Ok(new) => s.libraries = Arc::new(new),
                            Err(e) => miss(&"libraries", &e),
                        }
                        libraries = s.libraries.clone();
                    });
                    parts = sections::parts(&self.kinds, &libraries, &self.settings);
                    answers = vec![Answer::Waiting; parts.len()];
                    queue = parts.iter().cloned().enumerate().collect();
                    waiting += parts.len();
                    next = AT_ONCE;
                    current
                }
                Step::Part(i, answer) => {
                    answers[i] = match answer {
                        Ok(rows) => Answer::Rows(rows),
                        Err(e) => {
                            miss(&parts[i].kind, &e);
                            Answer::Failed
                        }
                    };
                    next = 1;
                    true
                }
            };
            if !current {
                return;
            }
            for (i, part) in queue.drain(..next.min(queue.len())) {
                steps.push(self.part(i, part).boxed());
            }
            // The rows come with the spotlight, or they would move when it does.
            if self.first && waiting > 0 && (top || late) {
                let rows = sections::arrived(&answers, late);
                self.change(|s| {
                    if !rows.iter().map(|r| &r.id).eq(s.rows.iter().map(|r| &r.id)) {
                        s.rows = Arc::new(rows);
                    }
                });
            }
        }
        let mut empty = false;
        let current = self.change(|s| {
            s.rows = Arc::new(if self.first { sections::arrived(&answers, true) } else { sections::refreshed(&parts, &answers, &s.rows) });
            (s.loading, s.problem) = (false, problem);
            empty = s.rows.is_empty();
        });
        if let Some(home) = self.home.upgrade().filter(|_| current && problem.is_none()) {
            Home(home).keep();
        }
        // (Without any row the page is the problem, with a button to try again.)
        if let Some(home) = self.home.upgrade().filter(|_| current && problem.is_some() && !empty && self.tries < TRIES) {
            let wait = home.timing.again * 2u32.pow(self.tries);
            Home(home).load_in(wait, self.tries + 1);
        }
    }

    async fn spotlight(&self) -> Step {
        let (found, failed) = sections::load_spotlight(&self.session.client, &self.settings.user_id, &self.kinds, &self.settings).await;
        Step::Spotlight(found.map(|(item, from)| Arc::new(Spotlight { item, from })), failed)
    }

    async fn libraries(&self) -> Step {
        let params = GetUserViewsParams { user_id: Some(self.settings.user_id.clone()), ..Default::default() };
        Step::Libraries(self.session.client.get_user_views(&params).await.map(|r| r.items.unwrap_or_default()))
    }

    async fn part(&self, i: usize, part: Part) -> Step {
        Step::Part(i, sections::load(&self.session.client, &part.kind, &part.views, &self.settings).await)
    }
}
