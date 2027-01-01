//! What the user has set and the server keeps: the configuration of the account and the display
//! preferences (PREF-002, PREF-110…PREF-155).
//!
//! A change is in force at once and is sent a moment after the last one. The server's record is
//! read anew before it is written, so that what other programs set meanwhile stays; preferences
//! that could not be read at sign-in are read first. One save runs at a time. What could not be
//! saved is kept: it goes along with the next change, with [`Account::retry`], and when the
//! connection is back.

use std::sync::{Arc, Weak};
use std::time::Duration;

use jellyfin_api::generated::api::{GetDisplayPreferencesParams, UpdateDisplayPreferencesParams, UpdateUserConfigurationParams};
use jellyfin_api::models::{DisplayPreferencesDto, UserConfiguration, UserDto};
use jellyfin_api::{Client, Result};
use tokio::sync::{Mutex, Notify, broadcast, watch};
use tokio::time::{Instant, sleep_until, timeout};

use super::live::News;
use super::queued::Queued;
use crate::runtime;
use crate::settings::Shared;
use crate::settings::user::{CLIENT_ID, DISPLAY_PREFERENCES_ID, UserSettings};

/// A change of the account waits so long for others.
pub const REST: Duration = Duration::from_millis(800);
/// And one of the display preferences (PREF-002).
const SHORT_REST: Duration = Duration::from_millis(50);
/// For one request.
const LIMIT: Duration = Duration::from_secs(15);

/// Belongs to one session.
#[derive(Clone)]
pub struct Account(Arc<Inner>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saving {
    /// The server has everything.
    Done,
    Waiting,
    /// Told anew each time it fails.
    Failed,
}

struct Inner {
    client: Client,
    user_id: String,
    settings: UserSettings,
    /// With what is not saved yet.
    user: watch::Sender<Arc<UserDto>>,
    saving: watch::Sender<Saving>,
    news: broadcast::Sender<News>,
    work: Shared<Work>,
    wake: Notify,
    /// Held during a save.
    turn: Mutex<()>,
    queued: Arc<Queued>,
}

struct Work {
    /// What the server does not have yet, the latest last.
    changes: Vec<Change>,
    due: Instant,
    /// How often a save was asked for.
    asked: u64,
    runs: bool,
    closed: bool,
}

#[derive(Clone)]
struct Change {
    key: &'static str,
    /// The server answers other things once it knows this.
    arranges: bool,
    make: Arc<dyn Fn(&mut UserConfiguration) + Send + Sync>,
}

fn changed(user: UserDto, changes: &[Change]) -> UserDto {
    let mut configuration = user.configuration.unwrap_or_default();
    changes.iter().for_each(|c| (c.make)(&mut configuration));
    UserDto { configuration: Some(configuration), ..user }
}

/// What the pages have to do when this setting is another one.
fn follows(name: &str) -> Option<News> {
    match name {
        "hideSpoilers" | "enableBackdrops" | "detailsBanner" | "datetimelocale" => Some(News::Look),
        "homeBanner" | "libraryPageSize" | "maxDaysForNextUp" | "enableRewatchingInNextUp" | "useEpisodeImagesInNextUpAndResume" => Some(News::Arranged),
        _ => name.starts_with("homesection").then_some(News::Arranged),
    }
}

/// None: the server does not answer in time, or refuses.
async fn asked<T>(what: &str, answer: impl Future<Output = Result<T>>) -> Option<T> {
    match timeout(LIMIT, answer).await {
        Ok(Ok(got)) => Some(got),
        Ok(Err(e)) => {
            log::warn!("{what}: {e}");
            None
        }
        Err(_) => {
            log::warn!("{what}: no answer");
            None
        }
    }
}

/// The preferences as the server has them.
pub(super) async fn preferences(client: &Client, user_id: &str) -> Option<DisplayPreferencesDto> {
    let params = GetDisplayPreferencesParams { user_id: Some(user_id.to_owned()) };
    asked("display preferences unavailable", client.get_display_preferences(DISPLAY_PREFERENCES_ID, CLIENT_ID, &params)).await
}

impl Account {
    pub(super) fn new(client: Client, user: UserDto, settings: UserSettings, news: broadcast::Sender<News>, queued: Arc<Queued>) -> Self {
        let work = Work { changes: Vec::new(), due: Instant::now(), asked: 0, runs: false, closed: false };
        let account = Self(Arc::new(Inner {
            client,
            user_id: user.id.clone().unwrap_or_default(),
            settings: settings.clone(),
            user: watch::Sender::new(Arc::new(user)),
            saving: watch::Sender::new(Saving::Done),
            work: Shared::new(work),
            wake: Notify::new(),
            turn: Mutex::new(()),
            queued,
            news,
        }));
        let me = Arc::downgrade(&account.0);
        settings.on_save_requested(move || {
            if let Some(account) = me.upgrade() {
                Self(account).save_after(SHORT_REST, false);
            }
        });
        let teller = account.0.news.clone();
        settings.on_change(move |name| {
            if let Some(news) = follows(name) {
                // (An error only says that nobody listens.)
                let _ = teller.send(news);
            }
        });
        runtime::handle().spawn(listen(Arc::downgrade(&account.0), account.0.news.subscribe()));
        account
    }

    /// The user as the server last told, with what was set here.
    pub fn user(&self) -> Arc<UserDto> {
        self.0.user.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<Arc<UserDto>> {
        self.0.user.subscribe()
    }

    pub fn saving(&self) -> watch::Receiver<Saving> {
        self.0.saving.subscribe()
    }

    /// `key` names what is changed: a later change with the same one takes the place of this.
    pub fn change(&self, key: &'static str, make: impl Fn(&mut UserConfiguration) + Send + Sync + 'static) {
        self.changes(Change { key, arranges: false, make: Arc::new(make) });
    }

    /// The same for what decides which things stand on the pages: they are told when the server
    /// has it.
    pub fn arrange(&self, key: &'static str, make: impl Fn(&mut UserConfiguration) + Send + Sync + 'static) {
        self.changes(Change { key, arranges: true, make: Arc::new(make) });
    }

    fn changes(&self, change: Change) {
        {
            let mut work = self.0.work.lock();
            work.changes.retain(|c| c.key != change.key);
            work.changes.push(change.clone());
            self.0.user.send_modify(|user| *user = Arc::new(changed((**user).clone(), &[change])));
        }
        self.save_after(REST, true);
    }

    /// What failed is tried again now, if anything did.
    pub fn retry(&self) {
        if self.is_behind() {
            self.save_after(Duration::ZERO, false);
        }
    }

    /// What waits, or failed, is saved now.
    pub(super) fn hurry(&self) {
        if self.has_unsaved() {
            self.save_after(Duration::ZERO, false);
        }
    }

    fn has_unsaved(&self) -> bool {
        !self.0.work.lock().changes.is_empty() || self.0.settings.has_pending_save()
    }

    /// Something was not saved, or not read.
    fn is_behind(&self) -> bool {
        self.has_unsaved() || !self.0.settings.has_display_preferences()
    }

    /// `anew`: what is already waiting waits as long as this.
    fn save_after(&self, rest: Duration, anew: bool) {
        let mut work = self.0.work.lock();
        if work.closed {
            return;
        }
        let due = Instant::now() + rest;
        work.due = if work.runs && !anew { work.due.min(due) } else { due };
        work.asked += 1;
        self.0.saving.send_replace(Saving::Waiting);
        if std::mem::replace(&mut work.runs, true) {
            self.0.wake.notify_one();
        } else {
            let piece = self.0.queued.piece();
            let me = self.clone();
            runtime::handle().spawn(async move {
                me.run().await;
                drop(piece);
            });
        }
    }

    async fn run(&self) {
        loop {
            let (due, asked, closed) = {
                let work = self.0.work.lock();
                (work.due, work.asked, work.closed)
            };
            if closed {
                return;
            }
            if due > Instant::now() {
                tokio::select! {
                    () = sleep_until(due) => {}
                    () = self.0.wake.notified() => {}
                }
                continue;
            }
            let all = self.save(&self.0.client).await;
            let mut work = self.0.work.lock();
            // What was set during the save is saved next, and takes along what failed.
            if work.asked == asked {
                work.runs = false;
                self.0.saving.send_replace(if all { Saving::Done } else { Saving::Failed });
                return;
            }
        }
    }

    /// True: the server has everything that was set before.
    async fn save(&self, client: &Client) -> bool {
        let _turn = self.0.turn.lock().await;
        let preferences = self.save_preferences(client).await;
        self.save_configuration(client).await && preferences
    }

    async fn save_preferences(&self, client: &Client) -> bool {
        let (settings, user_id) = (&self.0.settings, &self.0.user_id);
        let known = settings.has_display_preferences();
        if known && !settings.has_pending_save() {
            return true;
        }
        // The server replaces all of them with what it is sent.
        let Some(all) = preferences(client, user_id).await else { return false };
        settings.apply_display_preferences(all);
        if !known {
            // The pages were made without them. (An error only says that nobody listens.)
            let _ = self.0.news.send(News::Back);
        }
        let pending = settings.pending();
        let Some((all, unsaved)) = pending.take() else { return true };
        let params = UpdateDisplayPreferencesParams { user_id: Some(user_id.clone()) };
        let saved = asked("the display preferences could not be saved", client.update_display_preferences(DISPLAY_PREFERENCES_ID, CLIENT_ID, &params, &all)).await;
        if saved.is_none() {
            pending.put_back(unsaved);
        }
        saved.is_some()
    }

    async fn save_configuration(&self, client: &Client) -> bool {
        let changes = self.0.work.lock().changes.clone();
        if changes.is_empty() {
            return true;
        }
        let Some(now) = asked("the account could not be read", client.get_user_by_id(&self.0.user_id)).await else { return false };
        let user = changed(now, &changes);
        let params = UpdateUserConfigurationParams { user_id: Some(self.0.user_id.clone()) };
        let configuration = user.configuration.clone().unwrap_or_default();
        if asked("the account could not be saved", client.update_user_configuration(&params, &configuration)).await.is_none() {
            return false;
        }
        let mut work = self.0.work.lock();
        work.changes.retain(|c| !changes.iter().any(|saved| Arc::ptr_eq(&c.make, &saved.make)));
        self.0.user.send_replace(Arc::new(changed(user, &work.changes)));
        if changes.iter().any(|c| c.arranges) {
            let _ = self.0.news.send(News::Arranged);
        }
        true
    }

    /// The session ends: what is not saved yet is saved with this client, now.
    pub(super) async fn close(&self, client: &Client) {
        self.0.work.lock().closed = true;
        self.0.wake.notify_one();
        if self.has_unsaved() {
            self.save(client).await;
        }
    }
}

async fn listen(account: Weak<Inner>, mut news: broadcast::Receiver<News>) {
    loop {
        let news = match news.recv().await {
            Ok(news) => news,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(account) = account.upgrade().map(Account) else { return };
        match news {
            News::Back => account.retry(),
            News::Message(m) if m["MessageType"] == "UserUpdated" => {
                let Ok(user) = serde_json::from_value::<UserDto>(m["Data"].clone()) else { continue };
                if user.id.as_deref() == Some(&account.0.user_id) {
                    let work = account.0.work.lock();
                    account.0.user.send_replace(Arc::new(changed(user, &work.changes)));
                }
            }
            _ => {}
        }
    }
}
