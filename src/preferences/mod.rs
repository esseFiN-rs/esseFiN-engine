//! The pages of the settings, as rows that only have to be drawn (PREF-100…PREF-155,
//! DESK-051…DESK-058).
//!
//! A row stands for one value, wherever that is kept: with the account on the server, in what the
//! user has on all their devices, on this device, or among the settings of the desktop program. A
//! change is in force at once ([`Preferences::set`]); whether the server has it is in
//! [`Account::saving`](crate::jellyfin::account::Account::saving).

mod desktop;
mod find;
mod home;
pub mod japanese;
pub mod pictures;
mod rows;
pub mod updates;

use std::sync::{Arc, Weak};
use std::time::Duration;

use jellyfin_api::models::CultureDto;
use serde_json::Value;
use tokio::sync::{Notify, watch};
use tokio::time::timeout;

pub use self::desktop::LATER;
pub(crate) use self::desktop::sound_devices;
pub use self::find::{Found, find};
use self::home::Libraries;
use self::rows::{Group, Have};
use crate::runtime;
use crate::settings::Shared;
use crate::settings::app::AppSettings;
use crate::settings::desktop::DesktopSettings;
use crate::text::Texts;
use crate::video::player::Player;
use crate::video::core::config::Opts;
use crate::video::subtitle_look::Look;
use crate::video::subtitle_style::parse_css_color;
use crate::video::user_mpv;

/// Rows of settings that are only the program's to follow. They are shown where it says that it
/// does ([`Player::whole_preferences`]).
pub const ASKED_FOR: &[&str] = &["playerLeaving", "playerControlsSize"];

/// The languages of the server are waited for so long, and asked for again when the pages open.
const LIMIT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Appearance,
    Home,
    Library,
    Playback,
    Quality,
    Video,
    Audio,
    Subtitles,
    /// The user's own files for mpv. What is on it the app knows.
    Mpv,
    /// What the program is and whom it has to thank. It has no settings, and the app knows it too.
    About,
}

impl Tab {
    /// The text key of its name.
    pub fn title_key(self) -> &'static str {
        match self {
            Tab::Appearance => "HeaderAppearance",
            Tab::Home => "Home",
            Tab::Library => "HeaderLibraries",
            Tab::Playback => "TitlePlayback",
            Tab::Quality => "Quality",
            Tab::Video => "Video",
            Tab::Audio => "Audio",
            Tab::Subtitles => "Subtitles",
            Tab::Mpv => "TitleMpv",
            Tab::About => "TitleAbout",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub tab: Tab,
    pub title: String,
    pub cards: Vec<Card>,
}

/// Settings that belong together.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub title: String,
    /// What holds for all of them. May be empty.
    pub note: String,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub label: String,
    /// May be empty, or have several paragraphs.
    pub help: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Switch(bool),
    /// One of a few or, with languages, of many. `now` None: what is set is none of them.
    Choice { options: Vec<Choice>, now: Option<usize> },
    Slider { now: f64, min: f64, max: f64, step: f64 },
    Text(String),
    /// Things that stand in this order. [`Preferences::set`] takes their values in another one.
    Order(Vec<Choice>),
    /// A folder of this computer. Empty: none was chosen.
    Folder(String),
    /// `#rrggbb`.
    Color(String),
    /// How subtitles look with these settings.
    Look(Box<Look>),
    /// Buttons, and what holds now; that may be empty. [`Preferences::set`] with the value of a
    /// button presses it.
    Actions { now: String, buttons: Vec<Choice> },
    /// Something is on its way, and so many percent of it are here.
    Progress(u8),
    /// Does something, after a question. [`Preferences::set`] with any value does it.
    Button(Ask),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// What [`Preferences::set`] takes.
    pub value: Value,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// On the button, and over the question.
    pub title: String,
    pub text: String,
    pub yes: String,
}

/// `"5"` is 5, as settings are kept as texts and as numbers.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::String(s), Value::Number(n)) | (Value::Number(n), Value::String(s)) => s.parse::<f64>().ok() == n.as_f64(),
        (Value::Bool(b), Value::String(s)) | (Value::String(s), Value::Bool(b)) => *s == b.to_string(),
        _ => a == b,
    }
}

impl Kind {
    /// What is to be kept when somebody chose this. None: it is no value of this row.
    fn takes(&self, value: &Value) -> Option<Value> {
        match self {
            Kind::Switch(_) => value.as_bool().map(Value::Bool),
            Kind::Choice { options, .. } => options.iter().find(|o| same(&o.value, value)).map(|o| o.value.clone()),
            Kind::Actions { buttons, .. } => buttons.iter().find(|b| b.value == *value).map(|b| b.value.clone()),
            Kind::Slider { min, max, step, .. } => {
                let n = value.as_f64()?.clamp(*min, *max);
                Some(Value::from(((n - min) / step).round() * step + min))
            }
            Kind::Order(all) => {
                let given = value.as_array()?;
                let same = given.len() == all.len() && all.iter().all(|o| given.contains(&o.value));
                same.then(|| value.clone())
            }
            Kind::Text(_) | Kind::Folder(_) => value.as_str().map(|s| Value::from(s.trim())),
            Kind::Color(_) => value.as_str().filter(|s| parse_css_color(s).is_some()).map(Value::from),
            Kind::Look(_) | Kind::Progress(_) => None,
            Kind::Button(_) => Some(Value::Null),
        }
    }
}

/// Belongs to one session, as the player it is of.
#[derive(Clone)]
pub struct Preferences(Arc<Inner>);

struct Inner {
    player: Player,
    /// With the rows in [`ASKED_FOR`].
    whole: bool,
    /// What the server knows: three letters and the name.
    languages: Shared<Vec<(String, String)>>,
    /// None: it did not tell yet.
    libraries: Shared<Option<Arc<Libraries>>>,
    /// What the user's `mpv.conf` sets, when somebody looked last.
    file: Shared<Opts>,
    pages: watch::Sender<Arc<Vec<Page>>>,
    /// Held while the pages are made and told, so that older ones never come last.
    turn: Shared<()>,
    changed: Arc<Notify>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.changed.notify_one();
    }
}

/// How the program looks: also for somebody who is not signed in.
pub fn whole_appearance(app: &AppSettings, texts: &Texts) -> Page {
    pages(vec![rows::appearance(app, texts)], texts).remove(0)
}

/// What the first start asks of [`whole_appearance`].
pub fn appearance(app: &AppSettings, texts: &Texts) -> Page {
    let mut page = whole_appearance(app, texts);
    page.cards.iter_mut().for_each(|card| card.rows.retain(|row| matches!(row.id.as_str(), "theme" | "colorStyle")));
    page
}

/// Sets a value of [`whole_appearance`].
pub fn set_appearance(app: &AppSettings, texts: &Texts, id: &str, value: &Value) {
    put(vec![rows::appearance(app, texts)], id, value);
}

/// The program's window: also for somebody who is not signed in.
pub fn window(settings: &DesktopSettings, texts: &'static Texts) -> Card {
    card_of(rows::window(settings, texts))
}

/// Sets a value of [`window`].
pub fn set_window(settings: &DesktopSettings, texts: &'static Texts, id: &str, value: &Value) {
    put(vec![rows::window(settings, texts)], id, value);
}

fn pages(groups: Vec<Group>, texts: &Texts) -> Vec<Page> {
    let mut pages: Vec<Page> = Vec::new();
    for group in groups.into_iter().filter(|g| !g.items.is_empty()) {
        let tab = group.tab;
        let card = card_of(group);
        match pages.iter_mut().find(|p| p.tab == tab) {
            Some(page) => page.cards.push(card),
            None => pages.push(Page { tab, title: texts.tr(tab.title_key()), cards: vec![card] }),
        }
    }
    pages
}

fn card_of(group: Group) -> Card {
    Card { title: group.title, note: group.note, rows: group.items.into_iter().map(|i| i.row).collect() }
}

/// False: there is no such row, or this is no value of it.
fn put(groups: Vec<Group>, id: &str, value: &Value) -> bool {
    let item = groups.into_iter().flat_map(|g| g.items).find(|i| i.row.id == id);
    let Some((item, value)) = item.and_then(|i| i.row.kind.takes(value).map(|v| (i, v))) else {
        log::warn!("no setting {id} that takes this value");
        return false;
    };
    (item.set)(&value);
    true
}

impl Preferences {
    pub(crate) fn new(player: Player, whole: bool) -> Self {
        let kept = player.memories();
        let session = kept.session().clone();
        let changed = Arc::new(Notify::new());
        let inner = Inner { player, whole, languages: Shared::default(), libraries: Shared::default(), file: Shared::default(), pages: watch::Sender::default(), turn: Shared::default(), changed: changed.clone() };
        let me = Self(Arc::new(inner));
        me.read_file();
        me.refresh();
        // (Those who tell of changes may do so in the middle of one: it is looked at afterwards.)
        let tell = |weak: Weak<Inner>| {
            move || {
                if let Some(inner) = weak.upgrade() {
                    inner.changed.notify_one();
                }
            }
        };
        let weak = || Arc::downgrade(&me.0);
        let told = tell(weak());
        session.settings.on_change(move |_| told());
        let told = tell(weak());
        session.settings.app().on_change(move |_| told());
        let told = tell(weak());
        kept.settings().on_change(move |_, _, _| told());
        let told = tell(weak());
        kept.settings().on_group_update(move |_| told());
        let (told, mut user) = (tell(weak()), session.account.watch());
        runtime::handle().spawn(async move {
            while user.changed().await.is_ok() {
                told();
            }
        });
        let weak = weak();
        runtime::handle().spawn(async move {
            loop {
                changed.notified().await;
                let Some(inner) = weak.upgrade() else { return };
                Self(inner).refresh();
            }
        });
        me
    }

    pub fn watch(&self) -> watch::Receiver<Arc<Vec<Page>>> {
        self.0.pages.subscribe()
    }

    /// As they are now. What [`set`](Self::set) changed is in them when it returns.
    pub fn pages(&self) -> Arc<Vec<Page>> {
        self.0.pages.borrow().clone()
    }

    /// Somebody looks at them: what could not be read or saved before is tried again.
    pub fn open(&self) {
        let kept = self.0.player.memories();
        kept.session().account.retry();
        self.read_file();
        self.refresh();
        // (There may be another one since the last time.)
        let (me, session) = (Arc::downgrade(&self.0), kept.session().clone());
        runtime::handle().spawn(async move {
            match timeout(LIMIT, Libraries::ask(&session)).await {
                Ok(Ok(all)) => {
                    let Some(me) = me.upgrade().map(Self) else { return };
                    *me.0.libraries.lock() = Some(Arc::new(all));
                    me.refresh();
                }
                Ok(Err(e)) => log::warn!("the libraries could not be read: {e}"),
                Err(_) => log::warn!("the libraries could not be read: no answer"),
            }
        });
        if !self.0.languages.lock().is_empty() {
            return;
        }
        let (me, client) = (Arc::downgrade(&self.0), kept.session().client.clone());
        runtime::handle().spawn(async move {
            match timeout(LIMIT, client.get_cultures()).await {
                Ok(Ok(list)) => {
                    let Some(me) = me.upgrade().map(Self) else { return };
                    *me.0.languages.lock() = list.into_iter().filter_map(language).collect();
                    me.refresh();
                }
                Ok(Err(e)) => log::warn!("the languages could not be read: {e}"),
                Err(_) => log::warn!("the languages could not be read: no answer"),
            }
        });
    }

    /// `value`: one of the choices, a truth, a number or a text, as the row has it.
    pub fn set(&self, id: &str, value: &Value) {
        if !put(self.groups(), id, value) {
            return;
        }
        self.refresh();
        // The player has done what it was told when it answers.
        let (me, player) = (Arc::downgrade(&self.0), self.0.player.clone());
        runtime::handle().spawn(async move {
            player.ask("pid").await;
            if let Some(me) = me.upgrade() {
                Self(me).refresh();
            }
        });
    }

    fn groups(&self) -> Vec<Group> {
        let languages = self.0.languages.lock().clone();
        let mut all = rows::all(&Have::new(&self.0.player, languages, self.0.libraries.lock().clone(), self.0.file.lock().clone()));
        if !self.0.whole {
            all.iter_mut().for_each(|g| g.items.retain(|i| !ASKED_FOR.contains(&i.row.id.as_str())));
        }
        all
    }

    fn read_file(&self) {
        let conf = user_mpv::files::MpvDir::new(self.0.player.memories().folder()).conf();
        *self.0.file.lock() = user_mpv::user_options(&user_mpv::conf::ConfDoc::parse(&user_mpv::files::read(&conf)));
    }

    fn refresh(&self) {
        let _turn = self.0.turn.lock();
        let now = pages(self.groups(), self.0.player.memories().texts());
        self.0.pages.send_if_modified(|pages| {
            let other = **pages != now;
            if other {
                *pages = Arc::new(now);
            }
            other
        });
    }
}

fn language(c: CultureDto) -> Option<(String, String)> {
    let code = c.three_letter_iso_language_name.filter(|c| !c.is_empty())?;
    let name = c.display_name.or(c.name).unwrap_or_else(|| code.clone());
    Some((code, name))
}
