//! The dictionaries that split Japanese into words and know how kanji are read. None is inside the
//! program: which to have is asked at the first start, and each is fetched beside everything else.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
pub use symphh_engine::dictionary::{Cancelled, Dictionary};
use symphh_engine::dictionary::{self as files};
use tokio::sync::watch;

use crate::runtime;
use crate::settings::Shared;
use crate::settings::app::AppSettings;

/// How often a download tells how far it is.
const TELL: Duration = Duration::from_millis(250);

/// Which are to be on this computer, and the one to read with. That is always one of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    #[serde(default)]
    pub wanted: Vec<Dictionary>,
    #[serde(default)]
    pub in_use: Option<Dictionary>,
}

impl Selection {
    /// What is proposed at the first start: the small one.
    pub fn first() -> Self {
        Self { wanted: vec![Dictionary::Ipadic], in_use: Some(Dictionary::Ipadic) }
    }

    /// Ticks one, or unticks it.
    pub fn toggle(&mut self, dictionary: Dictionary) {
        if self.wanted.contains(&dictionary) {
            files::forget(&mut self.in_use, &mut self.wanted, dictionary);
        } else {
            files::want(&mut self.in_use, &mut self.wanted, dictionary);
        }
    }

    /// Chooses the one to read with.
    pub fn mark(&mut self, dictionary: Dictionary) {
        files::use_one(&mut self.in_use, &mut self.wanted, Some(dictionary));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Missing,
    /// So many percent.
    Downloading(u8),
    /// And why. It is wanted still, and tried again at the next start.
    Failed(String),
    Installed,
    InUse,
}

pub type States = Vec<(Dictionary, State)>;

type Fetch = dyn Fn(Dictionary, &AtomicU64, &AtomicBool) -> anyhow::Result<()> + Send + Sync;

#[derive(Clone)]
pub struct Dictionaries(Arc<Inner>);

struct Inner {
    app: AppSettings,
    /// None: the system gives no folder to keep them in.
    root: Option<PathBuf>,
    fetch: Box<Fetch>,
    downloads: Shared<HashMap<Dictionary, Download>>,
    states: watch::Sender<Arc<States>>,
}

struct Download {
    got: Arc<AtomicU64>,
    /// Set to stop it. Also tells one download from the next.
    cancel: Arc<AtomicBool>,
    failed: Option<String>,
}

impl Dictionaries {
    pub fn new(app: AppSettings) -> Self {
        let root = files::root().inspect_err(|e| log::warn!("dictionaries: {e:#}")).ok();
        Self::made(app, root, Box::new(files::fetch))
    }

    /// Kept elsewhere, and fetched another way.
    pub fn with(app: AppSettings, root: PathBuf, fetch: impl Fn(Dictionary, &AtomicU64, &AtomicBool) -> anyhow::Result<()> + Send + Sync + 'static) -> Self {
        Self::made(app, Some(root), Box::new(fetch))
    }

    fn made(app: AppSettings, root: Option<PathBuf>, fetch: Box<Fetch>) -> Self {
        let me = Self(Arc::new(Inner { app, root, fetch, downloads: Shared::default(), states: watch::Sender::default() }));
        me.refresh();
        me
    }

    /// Once, when the program starts: what is wanted and is not here is fetched.
    pub fn start(&self) {
        if let Some(root) = &self.0.root {
            files::clear_leftovers(root);
        }
        if self.0.app.welcomed() {
            self.fetch_wanted();
        }
    }

    /// The question of the first start is answered.
    pub fn answer(&self, selection: Selection) {
        self.0.app.set_dictionaries(&selection);
        self.0.app.set_welcomed(true);
        self.refresh();
        self.fetch_wanted();
    }

    pub fn watch(&self) -> watch::Receiver<Arc<States>> {
        self.0.states.subscribe()
    }

    pub fn states(&self) -> Arc<States> {
        self.0.states.borrow().clone()
    }

    pub fn in_use(&self) -> Option<Dictionary> {
        self.0.app.dictionaries().in_use
    }

    /// The one to read with and its folder, once it is here.
    pub fn to_read(&self) -> Option<(Dictionary, PathBuf)> {
        let (root, dictionary) = (self.0.root.as_ref()?, self.in_use()?);
        files::is_installed(root, dictionary).then(|| (dictionary, files::folder(root, dictionary)))
    }

    /// It is wanted from now on, and the one in use if none was.
    pub fn get(&self, dictionary: Dictionary) {
        self.change(|s| files::want(&mut s.in_use, &mut s.wanted, dictionary));
        self.fetch(dictionary);
    }

    /// Stops its download; it is not wanted any more.
    pub fn cancel(&self, dictionary: Dictionary) {
        if let Some(download) = self.0.downloads.lock().remove(&dictionary) {
            download.cancel.store(true, Ordering::Relaxed);
        }
        self.change(|s| files::forget(&mut s.in_use, &mut s.wanted, dictionary));
    }

    /// Deletes it from this computer.
    pub fn remove(&self, dictionary: Dictionary) {
        self.cancel(dictionary);
        self.delete(dictionary);
    }

    pub fn use_one(&self, dictionary: Option<Dictionary>) {
        self.change(|s| files::use_one(&mut s.in_use, &mut s.wanted, dictionary));
    }

    fn change(&self, change: impl FnOnce(&mut Selection)) {
        let mut selection = self.0.app.dictionaries();
        change(&mut selection);
        self.0.app.set_dictionaries(&selection);
        self.refresh();
    }

    fn fetch_wanted(&self) {
        for dictionary in self.0.app.dictionaries().wanted {
            self.fetch(dictionary);
        }
    }

    /// Unless it is here, or on its way.
    fn fetch(&self, dictionary: Dictionary) {
        if self.is_here(dictionary) {
            return;
        }
        let (got, cancel) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        {
            let mut downloads = self.0.downloads.lock();
            if downloads.get(&dictionary).is_some_and(|d| d.failed.is_none()) {
                return;
            }
            downloads.insert(dictionary, Download { got: got.clone(), cancel: cancel.clone(), failed: None });
        }
        self.refresh();
        let me = self.clone();
        runtime::handle().spawn(async move {
            let (other, stop) = (me.clone(), cancel.clone());
            let mut job = tokio::task::spawn_blocking(move || (other.0.fetch)(dictionary, &got, &stop));
            let done = loop {
                tokio::select! {
                    done = &mut job => break done.unwrap_or_else(|e| Err(e.into())),
                    () = tokio::time::sleep(TELL) => me.refresh(),
                }
            };
            me.arrived(dictionary, &cancel, done);
        });
    }

    fn arrived(&self, dictionary: Dictionary, cancel: &Arc<AtomicBool>, done: anyhow::Result<()>) {
        let here = done.is_ok();
        {
            // (One that was stopped and asked for again is another one's business.)
            let mut downloads = self.0.downloads.lock();
            let ours = downloads.get_mut(&dictionary).filter(|d| Arc::ptr_eq(&d.cancel, cancel));
            match (done, ours) {
                (Ok(()), Some(_)) => drop(downloads.remove(&dictionary)),
                (Err(e), Some(ours)) => {
                    log::warn!("dictionary {}: {e:#}", dictionary.name());
                    ours.failed = Some(format!("{e:#}"));
                }
                (_, None) => {}
            }
        }
        // Stopped when it was all but in place.
        if here && !self.0.app.dictionaries().wanted.contains(&dictionary) {
            self.delete(dictionary);
        }
        self.refresh();
    }

    fn delete(&self, dictionary: Dictionary) {
        let Some(root) = self.0.root.clone() else { return };
        let me = self.clone();
        runtime::handle().spawn_blocking(move || {
            if let Err(e) = files::remove(&root, dictionary) {
                log::warn!("dictionary {}: {e:#}", dictionary.name());
            }
            me.refresh();
        });
    }

    fn is_here(&self, dictionary: Dictionary) -> bool {
        self.0.root.as_ref().is_some_and(|root| files::is_installed(root, dictionary))
    }

    fn state(&self, dictionary: Dictionary, in_use: Option<Dictionary>) -> State {
        match self.0.downloads.lock().get(&dictionary) {
            Some(Download { failed: Some(why), .. }) => State::Failed(why.clone()),
            Some(download) => {
                // (The last percent is the unpacking.)
                let percent = download.got.load(Ordering::Relaxed) * 100 / dictionary.pin().bytes.max(1);
                State::Downloading(percent.min(99) as u8)
            }
            None if !self.is_here(dictionary) => State::Missing,
            None if in_use == Some(dictionary) => State::InUse,
            None => State::Installed,
        }
    }

    fn refresh(&self) {
        self.0.states.send_if_modified(|states| {
            let in_use = self.0.app.dictionaries().in_use;
            let now: States = Dictionary::ALL.iter().map(|d| (*d, self.state(*d, in_use))).collect();
            let other = **states != now;
            if other {
                *states = Arc::new(now);
            }
            other
        });
    }
}
