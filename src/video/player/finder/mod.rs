//! "Find subtitles": the server's own search, and the files that were added here. In the player it
//! is a drawer; on a details page a dialog, for a video that does not play yet.
//!
//! What is shown is made of the [`State`] whenever something changes. A lookup belongs to a run:
//! closing, another episode or another language ends it. A file that was chosen goes on without
//! the drawer, as long as its video plays.
//!
//! (The Japanese site Jimaku comes with stage 3, as another tab.)

mod server;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, MediaType, RemoteSubtitleInfo};
use media_rules::tracks::OwnChoice;
use subtitle_files::names::{Kind, Want};
use tokio::sync::{oneshot, watch};

use super::desk::Desk;
use super::files::{self, Found, Pick};
use super::snapshot::{PlayerEvent, Row};
use super::{Player, rules};
use crate::jellyfin::items;
use crate::video::own_subtitles::{self as own, From, Kept};

/// Files of an archive from which on they can be filtered.
const MANY: usize = 8;

// --------------------------------------------------------------------------- What it looks like

/// What there is to draw of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FinderState {
    pub open: bool,
    /// For a video on its details page: a dialog there. Else a drawer beside what plays.
    pub page: bool,
    pub view: FinderView,
    pub heading: String,
    /// What is looked for: "Halls · S1:E4".
    pub item_line: String,
    /// "Back" goes a level up. Else it closes.
    pub deeper: bool,
    /// Where it can look. Empty: this user may not search.
    pub tabs: Vec<&'static str>,
    pub tab: usize,
    pub rows: Vec<FinderRow>,
    pub message: Option<String>,
    /// What the button of the message says ([`Finder::retry`]).
    pub action: Option<String>,
    /// The text of the search field. None: there is none.
    pub filter: Option<String>,
    /// Waits for [`Finder::answer`].
    pub question: Option<Arc<FinderQuestion>>,
    /// A file is on its way to the server.
    pub saving: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinderView {
    #[default]
    Results,
    /// "Which file is it?", of an archive or of several files.
    Files,
    /// The language to search in.
    Language,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinderRow {
    /// For [`Finder::choose`]; empty: it does nothing.
    pub id: String,
    /// The heading it stands under.
    pub group: String,
    pub title: String,
    pub detail: String,
    pub badge: String,
    pub state: FinderMark,
    /// It opens another view.
    pub opens: bool,
    /// It has a menu ([`Finder::more`]).
    pub more: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinderMark {
    #[default]
    None,
    On,
    /// It is being fetched or compared.
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinderQuestion {
    pub title: String,
    pub text: String,
    pub yes: String,
    pub no: String,
}

/// The commands. Cloned as the player is.
#[derive(Clone)]
pub struct Finder(pub(super) Player);

impl Finder {
    pub fn watch(&self) -> watch::Receiver<FinderState> {
        self.0.shared.out.finder.subscribe()
    }

    /// Whether a details page has "Find subtitles".
    pub fn offered(item: &BaseItemDto) -> bool {
        item.media_type == Some(MediaType::Video) && item.id.is_some() && !items::is_local(item)
    }

    /// Opens for what plays, or closes.
    pub fn toggle(&self) {
        self.0.by_hand(toggle);
    }

    /// For a version of an item on its details page (none: the first). What is chosen is on when
    /// it starts.
    pub fn open_for(&self, item: BaseItemDto, version: Option<String>) {
        self.0.plays(move |d| open_for(d, item, version.as_deref()));
    }

    pub fn close(&self) {
        self.0.by_hand(close);
    }

    /// A level up, else it closes.
    pub fn back(&self) {
        self.0.by_hand(back);
    }

    /// The text of the search field.
    pub fn set_filter(&self, text: String) {
        self.0.by_hand(move |d| {
            with(d, |s| s.typed = text);
            draw(d);
        });
    }

    /// A [`FinderRow`], or a row of [`more`](Self::more).
    pub fn choose(&self, id: String) {
        self.0.by_hand(move |d| chosen(d, &id));
    }

    /// The menu of a [`FinderRow`].
    pub async fn more(&self, id: String) -> Vec<Row> {
        self.0.asks(move |d, answer| drop(answer.send(more(d, &id)))).await.unwrap_or_default()
    }

    /// The button of the message.
    pub fn retry(&self) {
        self.0.by_hand(retry);
    }

    /// The answer to [`FinderState::question`]. Closing it without one is a no.
    pub fn answer(&self, yes: bool) {
        self.0.by_hand(move |d| {
            if let Some((_, answer)) = with(d, |s| s.question.take()) {
                let _ = answer.send(yes);
            }
            draw(d);
        });
    }
}

// ------------------------------------------------------------------------------------ The state

/// What "Try again" does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Again {
    #[default]
    Nothing,
    Look,
    Take(String),
}

/// A video, and the version of it that plays or would play.
#[derive(Debug, Default)]
struct Video {
    item: BaseItemDto,
    source: MediaSourceInfo,
    /// On its details page: it does not play.
    page: bool,
}

type Asked = (Arc<FinderQuestion>, oneshot::Sender<bool>);

#[derive(Default)]
struct State {
    open: bool,
    view: FinderView,
    /// What played when it was filled.
    now: Option<Rc<Video>>,
    /// The user may search on the server.
    may_search: bool,
    /// Stays while it is open: providers have daily limits. None: not asked for yet.
    results: Option<Vec<RemoteSubtitleInfo>>,
    search: server::Search,
    /// The added file that is saved to the server once its language is chosen.
    save_as: Option<i32>,
    pack: Vec<Found>,
    /// Only opened to ask which of the files of this computer it is.
    just_asks: bool,
    typed: String,
    looking: bool,
    /// The row whose file is on its way.
    getting: Option<String>,
    /// A text key.
    message: Option<&'static str>,
    again: Again,
    question: Option<Asked>,
    saving: bool,
    /// The file added last since it opened: another one takes its place.
    visit: Option<i32>,
    /// Another number: what is still asked for is not wanted any more.
    run: u64,
}

/// The finder of a player.
#[derive(Default)]
pub struct Holder(RefCell<State>);

fn with<R>(d: &Desk, f: impl FnOnce(&mut State) -> R) -> R {
    f(&mut d.finder.0.borrow_mut())
}

type Tr<'a> = &'a dyn Fn(&str) -> String;

/// The added files of the video, and which one is on.
#[derive(Default)]
struct Own {
    kept: Vec<Kept>,
    on: Option<i32>,
    /// The one whose times are compared now, and those without an answer, with the reason.
    checking: Option<i32>,
    unchecked: Vec<(i32, &'static str)>,
}

impl Own {
    fn mark(&self, index: i32) -> FinderMark {
        match self.checking == Some(index) {
            true => FinderMark::Busy,
            false if self.on == Some(index) => FinderMark::On,
            false => FinderMark::None,
        }
    }

    /// What the second line says of its times: a text key.
    fn note(&self, index: i32) -> Option<&'static str> {
        let why = || self.unchecked.iter().find(|u| u.0 == index).map(|u| u.1);
        if self.checking == Some(index) { Some("SubChecking") } else { why() }
    }

    /// The added file that came from the server with this id. Of an archive several may be here:
    /// the one that is on, before the others.
    fn provided(&self, id: &str) -> Option<&Kept> {
        let all = || self.kept.iter().filter(|k| matches!(&k.from, From::Provider { id: i, .. } if i == id));
        all().find(|k| self.checking == Some(k.index) || self.on == Some(k.index)).or_else(|| all().next())
    }
}

fn extension(name: &str, kind: Kind) -> String {
    let ext = name.rsplit_once('.').map(|(_, e)| e).filter(|e| (2..=4).contains(&e.len()) && e.is_ascii());
    ext.unwrap_or(kind.ext()).to_uppercase()
}

fn row(id: String, group: &str, title: &str, detail: String) -> FinderRow {
    FinderRow { id, group: group.into(), title: title.into(), detail, ..Default::default() }
}

impl State {
    fn rows(&self, own: &Own, tr: Tr) -> Vec<FinderRow> {
        let words: Vec<String> = self.typed.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let typed = |name: &str| {
            let name = name.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        };
        let mut out = match self.view {
            FinderView::Results => self.found(own, tr),
            FinderView::Language => self.search.languages(&typed),
            FinderView::Files => {
                let one = |(i, f): (usize, &Found)| {
                    let id = format!("f:{i}");
                    let here = own.kept.iter().find(|k| k.from == f.from && k.name == f.name);
                    let state = if self.getting.as_ref() == Some(&id) { FinderMark::Busy } else { here.map(|k| own.mark(k.index)).unwrap_or_default() };
                    FinderRow { state, ..row(id, "", &f.name, extension(&f.name, f.kind)) }
                };
                self.pack.iter().enumerate().filter(|(_, f)| typed(&f.name)).map(one).collect()
            }
        };
        if self.looking {
            out.push(FinderRow { state: FinderMark::Busy, title: tr("SubLooking"), ..Default::default() });
        }
        if self.view == FinderView::Results {
            out.extend(self.added(own, tr));
        }
        out
    }

    /// "Added here".
    fn added(&self, own: &Own, tr: Tr) -> Vec<FinderRow> {
        let group = tr("SubAddedHere");
        let one = |k: &Kept| {
            let from = match &k.from {
                From::File => tr("SubFromFile"),
                From::Jimaku { .. } => "Jimaku".to_owned(),
                From::Provider { name, .. } => name.clone(),
                From::Fitted => tr("SubFittedTrack"),
            };
            let detail = own.note(k.index).map_or_else(|| format!("{} · {from}", extension(&k.name, k.kind)), tr);
            FinderRow { state: own.mark(k.index), more: true, ..row(format!("own:{}", k.index), &group, &k.name, detail) }
        };
        own.kept.iter().map(one).collect()
    }

    fn heading(&self) -> &'static str {
        match self.view {
            FinderView::Results => "SubFind",
            FinderView::Files => "SubWhichFile",
            FinderView::Language => "LabelLanguage",
        }
    }

    /// Another set of rows in the same place.
    fn go(&mut self, view: FinderView) {
        self.typed.clear();
        self.view = view;
        self.message = None;
        self.again = Again::Nothing;
    }

    /// Ends what is looked for. The number of what is looked for next.
    fn next_run(&mut self) -> u64 {
        self.looking = false;
        self.run += 1;
        self.run
    }

    /// Back would go a level up.
    fn deeper(&self) -> bool {
        match self.view {
            FinderView::Results => false,
            FinderView::Files => !self.just_asks,
            FinderView::Language => true,
        }
    }

    /// One level back. False: there is none, it closes.
    fn back(&mut self) -> bool {
        let up = self.deeper();
        if up {
            self.go(FinderView::Results);
            self.pack.clear();
            self.save_as = None;
            self.next_run();
            self.tell_missing();
        }
        up
    }

    /// Says when the server has none.
    fn tell_missing(&mut self) {
        if !self.may_search {
            self.message = Some("SubServerRight");
        } else if self.results.as_ref().is_some_and(Vec::is_empty) {
            self.message = Some("SubServerNone");
        }
    }

    fn fails(&mut self, key: &'static str, again: Again) {
        self.looking = false;
        self.getting = None;
        self.message = Some(key);
        self.again = if key == "SubServerRight" { Again::Nothing } else { again };
    }

    fn drawn(&self, own: &Own, item_line: String, tr: Tr) -> FinderState {
        let has_filter = match self.view {
            FinderView::Results => false,
            FinderView::Files => self.pack.len() > MANY,
            FinderView::Language => true,
        };
        FinderState {
            open: self.open,
            page: self.now.as_ref().is_some_and(|n| n.page),
            view: self.view,
            heading: tr(self.heading()),
            item_line,
            deeper: self.deeper(),
            tabs: if self.may_search { vec!["Jellyfin"] } else { Vec::new() },
            tab: 0,
            rows: self.rows(own, tr),
            message: self.message.map(tr),
            action: (self.again != Again::Nothing).then(|| tr("Retry")),
            filter: has_filter.then(|| self.typed.clone()),
            question: self.question.as_ref().map(|q| q.0.clone()),
            saving: self.saving,
        }
    }
}

// ------------------------------------------------------------------------------------- Drawing

/// The subtitle track that is on, or that the next start turns on.
fn on(d: &Desk, now: &Video) -> Option<i32> {
    if now.page {
        return match own::choice(&d.ctx.kept, &now.item, now.source.id.as_deref()) {
            OwnChoice::On(index) => Some(index),
            _ => None,
        };
    }
    d.now().filter(|p| p.item.id == now.item.id).and_then(|p| p.subtitle_index)
}

/// Something of it changed, or the tracks did.
pub fn draw(d: &Desk) {
    let state = if is_open(d) { drawn(d) } else { FinderState::default() };
    d.out.finder.send_if_modified(|s| {
        let new = *s != state;
        *s = state;
        new
    });
}

fn drawn(d: &Desk) -> FinderState {
    let Some(now) = with(d, |s| s.now.clone()) else { return FinderState::default() };
    let kept = own::kept(&d.ctx, &now.item, now.source.id.as_deref());
    let own = if now.page {
        Own { kept, on: on(d, &now), ..Default::default() }
    } else {
        let unchecked = kept.iter().filter_map(|k| Some((k.index, d.ctx.matching.unchecked(k.index)?))).collect();
        Own { kept, on: on(d, &now), checking: d.ctx.matching.checking(), unchecked }
    };
    // (On a page as the page has it; the player shows the real title.)
    let item = if now.page { d.covered(now.item.clone()) } else { now.item.clone() };
    let (name, details) = rules::title_parts_with(&item, &|s| d.tr_args("ValueSpecialEpisodeName", &[s]));
    let line = std::iter::once(name).chain(details.into_iter().take(1)).collect::<Vec<_>>().join(" · ");
    with(d, |s| s.drawn(&own, line, &|k| d.tr(k)))
}

// ------------------------------------------------------------------------------ Open and close

fn is_open(d: &Desk) -> bool {
    with(d, |s| s.open)
}

fn on_page(d: &Desk) -> bool {
    with(d, |s| s.open && s.now.as_ref().is_some_and(|n| n.page))
}

fn playing(d: &Desk) -> Option<Rc<Video>> {
    d.now().filter(|_| d.takes_files()).map(|n| Rc::new(Video { item: n.item, source: n.source, page: false }))
}

fn toggle(d: &Rc<Desk>) {
    if is_open(d) && !on_page(d) {
        close(d);
    } else if let Some(now) = playing(d) {
        open(d, now);
        look(d);
    }
}

fn open_for(d: &Rc<Desk>, item: BaseItemDto, version: Option<&str>) {
    if !Finder::offered(&item) || d.ctx.who().is_none() {
        return;
    }
    let sources = item.media_sources.as_deref().unwrap_or_default();
    let source = sources.iter().find(|s| version.is_some() && s.id.as_deref() == version).or(sources.first()).cloned().unwrap_or_default();
    open(d, Rc::new(Video { item, source, page: true }));
    look(d);
}

fn open(d: &Desk, now: Rc<Video>) {
    let may_search = items::can_edit_subtitles(&now.item, d.ctx.session.policy().as_ref());
    with(d, |s| *s = State { open: true, run: s.run + 1, may_search, now: Some(now), ..Default::default() });
}

fn close(d: &Rc<Desk>) {
    if is_open(d) {
        with(d, |s| *s = State { run: s.run + 1, ..Default::default() });
        draw(d);
    }
}

/// The player goes from the screen (`page` false), or comes on it, over the page.
pub fn leave(d: &Rc<Desk>, page: bool) {
    if on_page(d) == page {
        close(d);
    }
}

/// Another item started, not the same one with another stream.
pub fn started(d: &Rc<Desk>) {
    if !is_open(d) || on_page(d) {
        return;
    }
    match playing(d).filter(|_| !with(d, |s| s.just_asks)) {
        Some(now) => {
            open(d, now);
            look(d);
        }
        None => close(d),
    }
}

/// "Which file is it?": several files of this computer, the likeliest first.
pub fn open_with(d: &Rc<Desk>, files: Vec<Found>) {
    let Some(now) = playing(d) else { return };
    let just_asks = !is_open(d) || on_page(d);
    if just_asks {
        open(d, now);
    }
    with(d, |s| {
        s.just_asks |= just_asks;
        s.next_run();
        s.go(FinderView::Files);
        s.pack = files;
    });
    draw(d);
}

fn back(d: &Rc<Desk>) {
    if !with(d, State::back) {
        close(d);
    } else if with(d, |s| s.may_search && s.results.is_none()) {
        // (What it went back to never came, or was cut off.)
        look(d);
    } else {
        draw(d);
    }
}

fn retry(d: &Rc<Desk>) {
    match with(d, |s| std::mem::take(&mut s.again)) {
        Again::Nothing => {}
        Again::Look => look(d),
        Again::Take(id) => chosen(d, &id),
    }
}

/// The first look, or the same again.
fn look(d: &Rc<Desk>) {
    if with(d, |s| s.may_search) {
        return server::look(d);
    }
    with(d, State::tell_missing);
    draw(d);
}

// ------------------------------------------------------------------------------ What is chosen

fn chosen(d: &Rc<Desk>, id: &str) {
    let Some(now) = with(d, |s| s.now.clone()) else { return };
    let number = |n: &str| n.parse::<usize>().ok();
    match id.split_once(':') {
        None if id == "change" => server::ask_language(d, None),
        Some(("l", code)) => server::language_chosen(d, code),
        Some(("s", n)) => {
            if let Some(r) = with(d, |s| s.results.as_ref()?.get(number(n)?).cloned()) {
                server::take(d, id, now, r);
            }
        }
        Some(("f", n)) => {
            if let Some(file) = with(d, |s| s.pack.get(number(n)?).cloned()) {
                let d = d.clone();
                tokio::task::spawn_local(async move { put(&d, &now, file).await });
            }
        }
        Some((what, n)) => {
            let Ok(index) = n.parse() else { return };
            match what {
                "own" => turn_on(d, &now, index),
                "save" => server::save(d, now, index),
                "remove" => remove(d, &now, index),
                _ => {}
            }
        }
        None => {}
    }
}

/// It still shows this item.
fn about(d: &Desk, now: &Video) -> bool {
    with(d, |s| s.open && s.now.as_ref().is_some_and(|n| n.item.id == now.item.id))
}

/// The user closed it, but the chosen file still has its use.
fn still_wanted(d: &Desk, now: &Video) -> bool {
    let plays = || d.now().is_some_and(|n| n.item.id == now.item.id && n.source.id == now.source.id);
    now.page || about(d, now) || plays()
}

/// A file that is here already.
fn turn_on(d: &Rc<Desk>, now: &Video, index: i32) {
    d.turn_on(&now.item, now.source.id.as_deref(), index, "SubAdded", true);
    changed(d, now);
    draw(d);
}

/// The added files of a video are others, or another one is on: its page shows it.
fn changed(d: &Desk, now: &Video) {
    if let Some(item) = now.item.id.clone().filter(|_| now.page) {
        d.tell(PlayerEvent::SubtitlesChanged { item });
    }
}

/// The file it is of an archive; empty for the only one.
fn inner_name(found: &[Found], i: usize) -> String {
    if found.len() > 1 { found[i].name.clone() } else { String::new() }
}

fn is_inner(from: &From) -> bool {
    matches!(from, From::Jimaku { inner, .. } | From::Provider { inner, .. } if !inner.is_empty())
}

/// What an archive or a file on its own gives: taken at once when it is clear, else asked for.
/// `again`: a file of this archive is here already, so the user may want another one.
fn what_to_take(names: &[&str], want: &Want, again: bool) -> Pick {
    match files::choose(names, want) {
        Pick::This(i) if again && names.len() > 1 => Pick::Ask(std::iter::once(i).chain((0..names.len()).filter(|n| *n != i)).collect()),
        pick => pick,
    }
}

/// The files in this order.
pub fn sorted(found: Vec<Found>, order: Vec<usize>) -> Vec<Found> {
    let mut found: Vec<_> = found.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| found[i].take()).collect()
}

fn ask_which(d: &Rc<Desk>, files: Vec<Found>) {
    with(d, |s| {
        s.go(FinderView::Files);
        s.getting = None;
        s.pack = files;
    });
    draw(d);
}

/// A file becomes the track, in the place of the one before it.
async fn put(d: &Rc<Desk>, now: &Video, file: Found) {
    let provided = matches!(file.from, From::Provider { .. });
    let done = d.put(&now.item, now.source.id.as_deref(), file, "SubAdded").await;
    if let Some((index, new)) = done {
        if about(d, now) {
            // Trying five files leaves one. (What a provider may have counted stays.)
            let before = with(d, |s| std::mem::replace(&mut s.visit, (new && !provided).then_some(index)));
            if let Some(before) = before.filter(|b| *b != index) {
                own::remove(&d.ctx, before);
            }
        }
        changed(d, now);
    }
    if about(d, now) {
        with(d, |s| s.getting = None);
        match with(d, |s| (s.view, s.just_asks)) {
            (FinderView::Files, true) => close(d),
            (FinderView::Files, false) => back(d),
            _ => draw(d),
        }
    }
}

fn more(d: &Desk, id: &str) -> Vec<Row> {
    let index = id.strip_prefix("own:").and_then(|n| n.parse::<i32>().ok());
    let Some((index, now)) = index.zip(with(d, |s| s.now.clone())) else { return Vec::new() };
    let Some(k) = own::kept(&d.ctx, &now.item, now.source.id.as_deref()).into_iter().find(|k| k.index == index) else { return Vec::new() };
    let mut rows = Vec::new();
    if k.kind.is_text() && with(d, |s| s.may_search) {
        rows.push(Row::action(&format!("save:{index}"), d.tr("SubSaveServer"), "upload", ""));
    }
    rows.push(Row::action(&format!("remove:{index}"), d.tr("ButtonRemove"), "delete", ""));
    rows
}

fn remove(d: &Rc<Desk>, now: &Video, index: i32) {
    let was_on = on(d, now) == Some(index);
    own::remove(&d.ctx, index);
    if was_on {
        // (Else the next start would look for it.)
        own::chosen(&d.ctx.kept, &now.item, now.source.id.as_deref(), -1);
    }
    with(d, |s| s.visit = s.visit.filter(|v| *v != index));
    d.refresh_tracks();
    changed(d, now);
    draw(d);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::own_subtitles::BASE;

    pub(super) fn english(k: &str) -> String {
        static TEXTS: std::sync::LazyLock<crate::text::Texts> = std::sync::LazyLock::new(|| crate::text::Texts::with_os_locale(Some("en-us"), Some("en-US")));
        TEXTS.tr(k)
    }

    pub(super) fn lines(rows: &[FinderRow]) -> Vec<String> {
        rows.iter().map(|r| format!("{} | {} | {} | {} | {} | {:?}", r.id, r.group, r.title, r.detail, r.badge, r.state)).collect()
    }

    pub(super) fn kept(n: i32, name: &str, from: From) -> Kept {
        Kept { index: BASE + n, name: name.into(), kind: Kind::of(name), from }
    }

    fn found(name: &str) -> Found {
        Found { name: name.into(), kind: Kind::of(name), data: Vec::new(), lang: None, from: From::File }
    }

    #[test]
    fn what_was_added_here() {
        let own = Own { kept: vec![kept(1, "Show - 05.ass", From::File), kept(2, "English.srt", From::Fitted), kept(3, "x.sup", From::Provider { name: "Open".into(), id: "1".into(), inner: String::new() })], on: Some(BASE + 2), ..Default::default() };
        let mut s = State { open: true, may_search: false, ..Default::default() };
        s.tell_missing();
        let d = s.drawn(&own, "Show".into(), &english);
        assert_eq!(
            lines(&d.rows),
            [
                format!("own:{} | Added here | Show - 05.ass | ASS · file |  | None", BASE + 1),
                format!("own:{} | Added here | English.srt | SRT · fitted |  | On", BASE + 2),
                format!("own:{} | Added here | x.sup | SUP · Open |  | None", BASE + 3),
            ]
        );
        assert!(d.rows.iter().all(|r| r.more));
        let own = Own { checking: Some(BASE + 1), unchecked: vec![(BASE + 2, "SubNoMatch"), (BASE + 3, "SubNotChecked")], ..own };
        assert_eq!(
            lines(&s.drawn(&own, "Show".into(), &english).rows),
            [
                format!("own:{} | Added here | Show - 05.ass | Checking the timing… |  | Busy", BASE + 1),
                format!("own:{} | Added here | English.srt | No clear match |  | On", BASE + 2),
                format!("own:{} | Added here | x.sup | Timing not checked |  | None", BASE + 3),
            ]
        );
        assert_eq!((d.tabs.len(), d.message.as_deref(), d.action), (0, Some("You're not allowed to manage subtitles on this server."), None));
        assert_eq!((d.heading.as_str(), d.deeper, d.filter), ("Find subtitles", false, None));
    }

    #[test]
    fn which_file_it_is() {
        let mut s = State { open: true, may_search: true, results: Some(Vec::new()), ..Default::default() };
        s.go(FinderView::Files);
        s.pack = (1..=9).map(|n| found(&format!("Show - 0{n}.srt"))).collect();
        let d = s.drawn(&Own::default(), String::new(), &english);
        assert_eq!((d.heading.as_str(), d.deeper, d.filter.as_deref(), d.rows.len()), ("Which file is it?", true, Some(""), 9));
        s.typed = "show 07".into();
        assert_eq!(lines(&s.rows(&Own::default(), &english)), ["f:6 |  | Show - 07.srt | SRT |  | None"], "with its place in the whole list");
        s.pack.truncate(8);
        assert_eq!(s.drawn(&Own::default(), String::new(), &english).filter, None, "few enough to see");
        assert!(s.back() && s.view == FinderView::Results && s.pack.is_empty() && s.typed.is_empty());
        assert_eq!(s.message, Some("SubServerNone"), "said again");
        assert!(!s.back(), "there is nothing above it");
        // Only opened to ask: back closes it.
        let mut s = State { open: true, just_asks: true, view: FinderView::Files, ..Default::default() };
        assert!(!s.deeper() && !s.back());
    }

    #[test]
    fn an_archive_is_asked_for_again() {
        let want = Want { season: 1, episode: 5, ..Default::default() };
        let names = ["Show - 04.srt", "Show - 05.srt", "Show - 06.srt"];
        assert_eq!(what_to_take(&names, &want, false), Pick::This(1));
        assert_eq!(what_to_take(&names, &want, true), Pick::Ask(vec![1, 0, 2]), "the user may want another one");
        assert_eq!(what_to_take(&names[..1], &want, true), Pick::This(0));
        assert_eq!(sorted(names.map(found).to_vec(), vec![1, 0, 2]).iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Show - 05.srt", "Show - 04.srt", "Show - 06.srt"]);
    }

    #[test]
    fn of_an_archive_the_file_that_is_on() {
        let from = |inner: &str| From::Provider { name: "Open".into(), id: "7".into(), inner: inner.into() };
        let own = Own { kept: vec![kept(1, "a.srt", from("a.srt")), kept(2, "b.srt", from("b.srt"))], on: Some(BASE + 2), ..Default::default() };
        assert_eq!(own.provided("7").map(|k| k.index), Some(BASE + 2));
        assert_eq!(Own { on: None, ..own }.provided("7").map(|k| k.index), Some(BASE + 1));
        assert!(is_inner(&from("a.srt")) && !is_inner(&from("")) && !is_inner(&From::File));
    }

    #[test]
    fn where_the_page_offers_it() {
        let film = BaseItemDto { id: Some("a".into()), media_type: Some(MediaType::Video), ..Default::default() };
        assert!(Finder::offered(&film));
        assert!(!Finder::offered(&BaseItemDto { media_type: Some(MediaType::Audio), ..film.clone() }));
        assert!(!Finder::offered(&BaseItemDto { id: Some("local1".into()), ..film.clone() }));
        assert!(!Finder::offered(&BaseItemDto { id: None, ..film }));
    }
}
