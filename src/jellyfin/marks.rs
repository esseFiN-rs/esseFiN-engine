//! Watched and favourite (X-081, X-083), and what one press changes of many episodes.
//!
//! A mark shows at once: it is told to every page as a `UserDataChanged` message, just as the
//! server tells its own. If the server refuses, the opposite message follows. So a page has one
//! way to follow marks, whoever made them.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use jellyfin_api::generated::api::{
    GetEpisodesParams, GetItemParams, MarkFavoriteItemParams, MarkPlayedItemParams, MarkUnplayedItemParams, UnmarkFavoriteItemParams,
    UpdateItemUserDataParams,
};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, LocationType, UpdateUserItemDataDto, UserItemDataDto};
use jellyfin_api::{Client, Error, Result};
use media_rules::play::{earlier_episodes, saved_position};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::live::News;
use super::queued::Queued;
use crate::runtime;
use crate::settings::Shared;

/// Requests at the same time.
const AT_ONCE: usize = 4;
/// From this many episodes on it asks first.
const ASK_FROM: usize = 50;
/// The question about a season or series waits this long for its episodes.
const LOOK: Duration = Duration::from_secs(2);
/// The server goes through every episode of a series.
const MANY: Duration = Duration::from_secs(300);

/// Belongs to one session.
#[derive(Clone)]
pub struct Marks(Arc<Inner>);

struct Inner {
    client: Client,
    user_id: String,
    news: broadcast::Sender<News>,
    events: broadcast::Sender<MarkEvent>,
    changes: Shared<HashMap<(String, Mark), Changes>>,
    later: Shared<Later>,
    /// What the end of the program waits for.
    queued: Arc<Queued>,
    /// What is on its way.
    under_way: Shared<Vec<JoinHandle<()>>>,
}

/// What waits for a word of the user.
#[derive(Default)]
struct Later {
    last: u64,
    question: Option<(u64, Asked)>,
    undo: Option<(u64, Undo)>,
}

enum Asked {
    Whole(Box<BaseItemDto>),
    Earlier(Vec<BaseItemDto>),
}

#[derive(Clone)]
enum Undo {
    Earlier(Vec<BaseItemDto>),
    Position { item: Box<BaseItemDto>, to: i64, from: i64 },
}

/// What happens once. The texts are keys with what goes into them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkEvent {
    /// To be said, with "Undo" when `undo` is there ([`Marks::undo`]). Offer it for six seconds.
    Say { text_key: &'static str, args: Vec<String>, undo: Option<u64> },
    /// Yes: [`Marks::go_on`]. Nothing is changed before that.
    Ask { question: u64, text_key: &'static str, episodes: usize },
}

/// What is changed about an item with one press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Played,
    Favorite,
}

/// The changes of one mark of one item that are under way.
struct Changes {
    /// Every change, in the order of the presses.
    asked: u64,
    /// Without an answer yet.
    waiting: u32,
    /// What the last press shows.
    shown: UserItemDataDto,
    /// What the server has, as far as it has answered, and the change that made it so.
    known: UserItemDataDto,
    known_by: u64,
    /// Hears when the last press has its answer. One request at a time, or an older one could win.
    last: Option<oneshot::Receiver<()>>,
}

impl Changes {
    fn new(before: UserItemDataDto) -> Changes {
        Changes { asked: 0, waiting: 0, shown: before.clone(), known: before, known_by: 0, last: None }
    }

    fn ask(&mut self, shown: UserItemDataDto) -> u64 {
        self.asked += 1;
        self.waiting += 1;
        self.shown = shown;
        self.asked
    }

    /// The answer to `change`: with `now` it was made. What to show instead of the last press,
    /// once nothing is under way any more and the last press failed.
    fn answered(&mut self, change: u64, now: Option<UserItemDataDto>) -> Option<UserItemDataDto> {
        self.waiting -= 1;
        if let Some(now) = now.filter(|_| change > self.known_by) {
            (self.known, self.known_by) = (now, change);
        }
        (self.waiting == 0 && self.known_by != self.asked).then(|| self.known.clone())
    }
}

/// One press on its way to the server.
struct Press {
    id: String,
    new: UserItemDataDto,
    change: u64,
    /// It takes its place in the line when it is made: which task begins first is not certain.
    before: Option<oneshot::Receiver<()>>,
    /// Dropped when the next one may go.
    done: oneshot::Sender<()>,
    /// It is one on everything inside.
    many: bool,
}

/// The part of the user data that belongs to `mark`: the other one may change meanwhile.
fn part_of(ud: &UserItemDataDto, mark: Mark) -> UserItemDataDto {
    match mark {
        Mark::Favorite => UserItemDataDto { is_favorite: Some(ud.is_favorite.unwrap_or(false)), ..Default::default() },
        Mark::Played => UserItemDataDto {
            played: Some(ud.played.unwrap_or(false)),
            playback_position_ticks: Some(ud.playback_position_ticks.unwrap_or(0)),
            played_percentage: ud.played_percentage,
            unplayed_item_count: ud.unplayed_item_count,
            ..Default::default()
        },
    }
}

/// The item's user data as the server will have it after the change, as far as it is about `mark`.
fn after_mark(item: &BaseItemDto, mark: Mark, on: bool) -> UserItemDataDto {
    let mut ud = item.user_data.clone().unwrap_or_default();
    match mark {
        Mark::Favorite => ud.is_favorite = Some(on),
        Mark::Played => {
            // Both ways clear the saved position.
            ud.played = Some(on);
            ud.playback_position_ticks = Some(0);
            ud.played_percentage = None;
            if ud.unplayed_item_count.is_some() || item.is_folder == Some(true) {
                ud.unplayed_item_count = if on { Some(0) } else { item.recursive_item_count.or(ud.unplayed_item_count) };
            }
        }
    }
    part_of(&ud, mark)
}

/// Whether the item has the mark.
pub fn marked(item: &BaseItemDto, mark: Mark) -> bool {
    let ud = item.user_data.as_ref();
    match mark {
        Mark::Played => ud.and_then(|u| u.played),
        Mark::Favorite => ud.and_then(|u| u.is_favorite),
    }
    .unwrap_or(false)
}

/// The message with which the server tells of new user data. What is not named stays as it is.
fn message<'a>(user_id: &str, changes: impl IntoIterator<Item = (&'a str, &'a UserItemDataDto)>) -> Value {
    let one = |(id, ud): (&str, &UserItemDataDto)| {
        let mut entry = serde_json::to_value(ud).unwrap_or_default();
        entry["ItemId"] = id.into();
        entry
    };
    let list: Vec<Value> = changes.into_iter().map(one).collect();
    json!({ "MessageType": "UserDataChanged", "Data": { "UserId": user_id, "UserDataList": list } })
}

/// A mark on it is one on everything inside.
fn takes_long(item: &BaseItemDto) -> bool {
    item.is_folder == Some(true) || matches!(item.r#type, Some(K::Series | K::Season | K::BoxSet | K::Playlist))
}

impl Marks {
    pub(super) fn new(client: Client, user_id: String, news: broadcast::Sender<News>, queued: Arc<Queued>) -> Self {
        let events = broadcast::channel(16).0;
        let (changes, later, under_way) = (Shared::new(HashMap::new()), Shared::new(Later::default()), Shared::new(Vec::new()));
        Self(Arc::new(Inner { client, user_id, news, events, changes, later, queued, under_way }))
    }

    /// Neither the end of the program nor a sign-out comes before the end of this.
    fn go(&self, work: impl Future<Output = ()> + Send + 'static) {
        let piece = self.0.queued.piece();
        let task = runtime::handle().spawn(async move {
            work.await;
            drop(piece);
        });
        let mut under_way = self.0.under_way.lock();
        under_way.retain(|task| !task.is_finished());
        under_way.push(task);
    }

    pub(super) fn is_busy(&self) -> bool {
        self.0.under_way.lock().iter().any(|task| !task.is_finished())
    }

    /// The session ends: over when the server has every mark.
    pub(super) async fn close(&self) {
        // (One may have begun another.)
        while let Some(task) = { self.0.under_way.lock().pop() } {
            let _ = task.await;
        }
    }

    pub fn events(&self) -> broadcast::Receiver<MarkEvent> {
        self.0.events.subscribe()
    }

    /// Watched or not. A whole season or series that is begun already is asked about first: that
    /// mark cannot be taken back.
    pub fn played(&self, item: &BaseItemDto, on: bool) {
        if !on || !matches!(item.r#type, Some(K::Series | K::Season)) {
            return self.set(item, Mark::Played, on);
        }
        let (marks, item) = (self.clone(), item.clone());
        self.go(async move {
            match marks.begun(&item).await {
                Some(n) => marks.ask("MarkAllEpisodesQuestion", n, Asked::Whole(Box::new(item))),
                None => marks.set(&item, Mark::Played, true),
            }
        });
    }

    pub fn favorite(&self, item: &BaseItemDto, on: bool) {
        self.set(item, Mark::Favorite, on);
    }

    /// Several items at once (LIB-212). Whoever selected them has been asked.
    pub fn all_played(&self, items: &[BaseItemDto], on: bool) {
        self.set_all(items, Mark::Played, on);
    }

    /// Every unwatched episode of the series before this one is watched. Can be undone.
    pub fn earlier_played(&self, episode: &BaseItemDto) {
        let Some(series) = episode.series_id.clone() else { return };
        let (marks, episode) = (self.clone(), episode.clone());
        self.go(async move {
            let params = GetEpisodesParams { user_id: Some(marks.0.user_id.clone()), enable_user_data: Some(true), ..Default::default() };
            let all = match marks.0.client.get_episodes(&series, &params).await {
                Ok(r) => r.items.unwrap_or_default(),
                Err(e) => return marks.failed(&e),
            };
            let list: Vec<BaseItemDto> = earlier_episodes(&all, &episode).into_iter().cloned().collect();
            match list.len() {
                0 => marks.say("EarlierNoneLeft", &[], None),
                n if n >= ASK_FROM => marks.ask("MarkEpisodesQuestion", n, Asked::Earlier(list)),
                _ => marks.mark_earlier(list).await,
            }
        });
    }

    /// Out of "Continue watching": the position goes, the watched mark stays. Can be undone.
    pub fn forget_position(&self, item: &BaseItemDto) {
        let Some(from) = saved_position(item) else { return };
        self.position(item.clone(), 0, from, true);
    }

    /// Yes to a [`MarkEvent::Ask`].
    pub fn go_on(&self, question: u64) {
        let asked = {
            let mut later = self.0.later.lock();
            if later.question.as_ref().is_none_or(|(id, _)| *id != question) {
                return;
            }
            later.question.take()
        };
        match asked {
            Some((_, Asked::Whole(item))) => self.set(&item, Mark::Played, true),
            Some((_, Asked::Earlier(list))) => {
                let marks = self.clone();
                self.go(async move { marks.mark_earlier(list).await });
            }
            None => {}
        }
    }

    /// Takes back what a [`MarkEvent::Say`] told of. Only the last one can be.
    pub fn undo(&self, id: u64) {
        let undo = {
            let mut later = self.0.later.lock();
            if later.undo.as_ref().is_none_or(|(of, _)| *of != id) {
                return;
            }
            later.undo.take()
        };
        match undo {
            Some((_, Undo::Position { item, to, from })) => self.position(*item, to, from, false),
            Some((_, Undo::Earlier(items))) => {
                let marks = self.clone();
                self.go(async move {
                    let failed = marks.put_back(items.clone()).await;
                    let back: Vec<_> = items.into_iter().filter(|i| failed.iter().all(|f| f.id != i.id)).collect();
                    marks.changed(&back);
                    if !failed.is_empty() {
                        marks.say("ItemNotUpdated", &[], None);
                    }
                });
            }
            None => {}
        }
    }

    /// Puts the marks that are under way on items that were just read: the server did not have
    /// them yet when it answered.
    pub fn overlay(&self, items: &mut [BaseItemDto]) {
        let changes = self.0.changes.lock();
        if changes.is_empty() {
            return;
        }
        for item in items {
            for mark in [Mark::Played, Mark::Favorite] {
                let Some(shown) = item.id.clone().and_then(|id| changes.get(&(id, mark))).map(|c| c.shown.clone()) else { continue };
                let ud = item.user_data.get_or_insert_default();
                match mark {
                    Mark::Favorite => ud.is_favorite = shown.is_favorite,
                    Mark::Played => {
                        ud.played = shown.played;
                        ud.playback_position_ticks = shown.playback_position_ticks;
                        ud.played_percentage = shown.played_percentage;
                        ud.unplayed_item_count = shown.unplayed_item_count.or(ud.unplayed_item_count);
                    }
                }
            }
        }
    }

    /// What is under way now, as a `UserDataChanged` message. An answer that is asked for now may
    /// come without it when the server has it already.
    pub(crate) fn under_way(&self) -> Option<Value> {
        let changes = self.0.changes.lock();
        (!changes.is_empty()).then(|| message(&self.0.user_id, changes.iter().map(|((id, _), c)| (id.as_str(), &c.shown))))
    }

    // ------------------------------------------------------------ inside

    fn tell(&self, news: News) {
        // An error only says that nobody listens.
        let _ = self.0.news.send(news);
    }

    fn show(&self, id: &str, ud: &UserItemDataDto) {
        self.tell(News::Message(Arc::new(message(&self.0.user_id, [(id, ud)]))));
    }

    /// Several items with their new user data; the rows that depend on it are read again.
    fn changed(&self, items: &[BaseItemDto]) {
        if items.is_empty() {
            return;
        }
        let one = |i: &'_ BaseItemDto| (i.id.clone().unwrap_or_default(), part_of(&i.user_data.clone().unwrap_or_default(), Mark::Played));
        let list: Vec<_> = items.iter().map(one).collect();
        self.tell(News::Message(Arc::new(message(&self.0.user_id, list.iter().map(|(id, ud)| (id.as_str(), ud))))));
        self.tell(News::Marked);
    }

    fn say(&self, text_key: &'static str, args: &[usize], undo: Option<Undo>) {
        let undo = undo.map(|undo| {
            let mut later = self.0.later.lock();
            later.last += 1;
            later.undo = Some((later.last, undo));
            later.last
        });
        let _ = self.0.events.send(MarkEvent::Say { text_key, args: args.iter().map(usize::to_string).collect(), undo });
    }

    fn ask(&self, text_key: &'static str, episodes: usize, asked: Asked) {
        let question = {
            let mut later = self.0.later.lock();
            later.last += 1;
            later.question = Some((later.last, asked));
            later.last
        };
        let _ = self.0.events.send(MarkEvent::Ask { question, text_key, episodes });
    }

    fn failed(&self, e: &Error) {
        log::warn!("item not updated: {e}");
        self.say("ItemNotUpdated", &[], None);
    }

    fn set(&self, item: &BaseItemDto, mark: Mark, on: bool) {
        self.set_all(std::slice::from_ref(item), mark, on);
    }

    /// All of them show at once. What fails goes back and is said once, when all are through.
    fn set_all(&self, items: &[BaseItemDto], mark: Mark, on: bool) {
        let list: Vec<Press> = {
            let mut changes = self.0.changes.lock();
            let press = |item: &BaseItemDto| {
                let (id, new) = (item.id.clone()?, after_mark(item, mark, on));
                let before = || Changes::new(part_of(&item.user_data.clone().unwrap_or_default(), mark));
                let of = changes.entry((id.clone(), mark)).or_insert_with(before);
                let (done, answered) = oneshot::channel();
                let (change, before) = (of.ask(new.clone()), of.last.replace(answered));
                Some(Press { id, new, change, before, done, many: mark == Mark::Played && takes_long(item) })
            };
            items.iter().filter_map(press).collect()
        };
        if list.is_empty() {
            return;
        }
        self.tell(News::Message(Arc::new(message(&self.0.user_id, list.iter().map(|p| (p.id.as_str(), &p.new))))));
        let marks = self.clone();
        self.go(async move {
            let sent = futures_util::stream::iter(list).map(|press| marks.carry_out(press, mark, on)).buffer_unordered(AT_ONCE);
            let (back, errors): (Vec<_>, Vec<_>) = sent.unzip().await;
            let back: Vec<(String, UserItemDataDto)> = back.into_iter().flatten().collect();
            if !back.is_empty() {
                marks.tell(News::Message(Arc::new(message(&marks.0.user_id, back.iter().map(|(id, ud)| (id.as_str(), ud))))));
            }
            if let Some(e) = errors.into_iter().flatten().next() {
                marks.failed(&e);
            }
        });
    }

    /// Sends one change. What to show in its place if it was refused, and why it was.
    async fn carry_out(&self, press: Press, mark: Mark, on: bool) -> (Option<(String, UserItemDataDto)>, Option<Error>) {
        let Press { id, new, change, before, done, many } = press;
        if let Some(before) = before {
            // (An error says that it was dropped, and that is the sign.)
            let _ = before.await;
        }
        let work = self.send(&id, mark, on);
        let r = if many { jellyfin_api::with_patience(MANY, work).await } else { work.await };
        drop(done);
        let mut changes = self.0.changes.lock();
        let key = (id, mark);
        let Some(of) = changes.get_mut(&key) else { return (None, r.err()) };
        let back = of.answered(change, r.is_ok().then_some(new));
        if of.waiting == 0 {
            changes.remove(&key);
        }
        (back.map(|ud| (key.0, ud)), r.err())
    }

    async fn send(&self, id: &str, mark: Mark, on: bool) -> Result<()> {
        let (client, user_id) = (&self.0.client, Some(self.0.user_id.clone()));
        let r = match (mark, on) {
            (Mark::Played, true) => {
                let date_played = Some(chrono::Utc::now().to_rfc3339());
                client.mark_played_item(id, &MarkPlayedItemParams { user_id: user_id.clone(), date_played }).await
            }
            (Mark::Played, false) => client.mark_unplayed_item(id, &MarkUnplayedItemParams { user_id: user_id.clone() }).await,
            (Mark::Favorite, true) => client.mark_favorite_item(id, &MarkFavoriteItemParams { user_id: user_id.clone() }).await,
            (Mark::Favorite, false) => client.unmark_favorite_item(id, &UnmarkFavoriteItemParams { user_id: user_id.clone() }).await,
        };
        match r {
            // No answer is no "no": it may be done all the same.
            Err(Error::NoAnswer) => match client.get_item(id, &GetItemParams { user_id }).await {
                Ok(item) if marked(&item, mark) == on => Ok(()),
                _ => Err(Error::NoAnswer),
            },
            r => r.map(|_| ()),
        }
    }

    /// How many episodes a season or series has, when it is begun.
    async fn begun(&self, item: &BaseItemDto) -> Option<usize> {
        let id = item.id.clone()?;
        let mut params =
            GetEpisodesParams { user_id: Some(self.0.user_id.clone()), enable_user_data: Some(true), enable_images: Some(false), ..Default::default() };
        let series = if item.r#type == Some(K::Season) {
            params.season_id = Some(id);
            item.series_id.clone()?
        } else {
            id
        };
        match timeout(LOOK, self.0.client.get_episodes(&series, &params)).await {
            Ok(Ok(r)) => partly_watched(&r.items.unwrap_or_default()),
            // Unknown: what the item itself says.
            _ => {
                let left = item.user_data.as_ref().and_then(|u| u.unplayed_item_count);
                item.recursive_item_count.zip(left).filter(|(all, left)| left < all).map(|(all, _)| all as usize)
            }
        }
    }

    async fn mark_earlier(&self, list: Vec<BaseItemDto>) {
        let now = chrono::Utc::now().to_rfc3339();
        let failed = each(list.clone(), |item| {
            let params = MarkPlayedItemParams { user_id: Some(self.0.user_id.clone()), date_played: Some(now.clone()) };
            async move { self.0.client.mark_played_item(item.id.as_deref().unwrap_or_default(), &params).await.map(|_| ()) }
        })
        .await;
        let done: Vec<BaseItemDto> = list.iter().filter(|i| failed.iter().all(|f| f.id != i.id)).cloned().collect();
        let shown: Vec<BaseItemDto> = done.iter().map(|i| BaseItemDto { user_data: Some(after_mark(i, Mark::Played, true)), ..i.clone() }).collect();
        self.changed(&shown);
        if !failed.is_empty() {
            self.say("EpisodesNotMarked", &[failed.len(), list.len()], None);
        }
        match done.len() {
            0 => {}
            1 => self.say("EpisodeMarked", &[], Some(Undo::Earlier(done))),
            n => self.say("EpisodesMarked", &[n], Some(Undo::Earlier(done))),
        }
    }

    /// Back to what the user data of `items` says. "Unplayed" also clears the position, the play
    /// count and the date on the server, so those are sent after it, where there were any. Returns
    /// the items it did not work for.
    async fn put_back(&self, items: Vec<BaseItemDto>) -> Vec<BaseItemDto> {
        each(items, |item| async move {
            let id = item.id.as_deref().unwrap_or_default();
            self.0.client.mark_unplayed_item(id, &MarkUnplayedItemParams { user_id: Some(self.0.user_id.clone()) }).await?;
            match before(item.user_data.as_ref()) {
                Some(old) => self.update(id, &old).await,
                None => Ok(()),
            }
        })
        .await
    }

    /// The server leaves alone what is not sent.
    async fn update(&self, id: &str, data: &UpdateUserItemDataDto) -> Result<()> {
        self.0.client.update_item_user_data(id, &UpdateItemUserDataParams { user_id: Some(self.0.user_id.clone()) }, data).await.map(|_| ())
    }

    /// Sends the position `to`; `from` is the one before, shown again when it does not work.
    fn position(&self, item: BaseItemDto, to: i64, from: i64, undo: bool) {
        let Some(id) = item.id.clone() else { return };
        let percentage = item.user_data.as_ref().and_then(|u| u.played_percentage);
        let at = |ticks: i64| UserItemDataDto {
            playback_position_ticks: Some(ticks),
            played_percentage: Some(if ticks > 0 { percentage.unwrap_or(0.0) } else { 0.0 }),
            ..Default::default()
        };
        self.show(&id, &at(to));
        let (marks, old) = (self.clone(), at(from));
        self.go(async move {
            if let Err(e) = marks.update(&id, &UpdateUserItemDataDto { playback_position_ticks: Some(to), ..Default::default() }).await {
                marks.show(&id, &old);
                return marks.failed(&e);
            }
            marks.tell(News::Marked);
            if undo {
                marks.say("RemovedFromResume", &[], Some(Undo::Position { item: Box::new(item), to: from, from: to }));
            }
        });
    }
}

/// Runs `f` for every item, a few at a time. Returns the items it did not work for.
async fn each<F, Fut>(items: Vec<BaseItemDto>, f: F) -> Vec<BaseItemDto>
where
    F: Fn(BaseItemDto) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let one = |item: BaseItemDto| {
        let done = f(item.clone());
        async move {
            done.await.err().map(|e| {
                log::warn!("item not updated: {e}");
                item
            })
        }
    };
    futures_util::stream::iter(items).map(one).buffer_unordered(AT_ONCE).filter_map(|x| async move { x }).collect().await
}

/// What "unplayed" clears: the part of `ud` that has to be sent again.
fn before(ud: Option<&UserItemDataDto>) -> Option<UpdateUserItemDataDto> {
    let ud = ud?;
    let old = UpdateUserItemDataDto {
        playback_position_ticks: ud.playback_position_ticks.filter(|t| *t > 0),
        play_count: ud.play_count.filter(|n| *n > 0),
        last_played_date: ud.last_played_date.clone(),
        ..Default::default()
    };
    (old != UpdateUserItemDataDto::default()).then_some(old)
}

/// How many episodes there are, when some of them are watched or half watched (and not all).
fn partly_watched(episodes: &[BaseItemDto]) -> Option<usize> {
    let there: Vec<&BaseItemDto> = episodes.iter().filter(|e| e.location_type != Some(LocationType::Virtual)).collect();
    let watched = there.iter().filter(|e| marked(e, Mark::Played)).count();
    let half = there.iter().any(|e| saved_position(e).is_some());
    (half || (watched > 0 && watched < there.len())).then_some(there.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn liked(on: bool) -> UserItemDataDto {
        part_of(&UserItemDataDto { is_favorite: Some(on), ..Default::default() }, Mark::Favorite)
    }

    /// Presses that overlap: what is put back is what the server has, not what was on the screen
    /// when the last one was made.
    #[test]
    fn overlapping_presses_go_back_to_what_the_server_has() {
        // On and off again, and both fail: off, as before.
        let mut c = Changes::new(liked(false));
        let (a, b) = (c.ask(liked(true)), c.ask(liked(false)));
        assert_eq!(c.answered(a, None), None, "the second one is still under way");
        assert_eq!(c.answered(b, None), Some(liked(false)));
        // On works, off fails: on.
        let mut c = Changes::new(liked(false));
        let (a, b) = (c.ask(liked(true)), c.ask(liked(false)));
        assert_eq!(c.answered(a, Some(liked(true))), None);
        assert_eq!(c.answered(b, None), Some(liked(true)));
        // The last one works: what is shown stays.
        let mut c = Changes::new(liked(false));
        let (a, b) = (c.ask(liked(true)), c.ask(liked(false)));
        assert_eq!(c.answered(a, None), None);
        assert_eq!(c.answered(b, Some(liked(false))), None);
    }

    #[test]
    fn one_mark_leaves_the_other_alone() {
        let item = BaseItemDto {
            user_data: Some(UserItemDataDto { is_favorite: Some(true), playback_position_ticks: Some(5), unplayed_item_count: Some(3), ..Default::default() }),
            ..Default::default()
        };
        let played = after_mark(&item, Mark::Played, true);
        assert_eq!((played.played, played.is_favorite), (Some(true), None));
        assert_eq!((played.playback_position_ticks, played.unplayed_item_count), (Some(0), Some(0)));
        let m = message("u", [("i", &after_mark(&item, Mark::Favorite, false))]);
        assert_eq!(m["Data"]["UserDataList"][0], json!({ "ItemId": "i", "IsFavorite": false }));
    }

    #[test]
    fn a_series_is_begun_when_some_of_it_is_watched() {
        let e = |played: bool, position: i64| BaseItemDto {
            user_data: Some(UserItemDataDto { played: Some(played), playback_position_ticks: Some(position), ..Default::default() }),
            run_time_ticks: Some(100),
            ..Default::default()
        };
        assert_eq!(partly_watched(&[e(false, 0), e(false, 0)]), None);
        assert_eq!(partly_watched(&[e(true, 0), e(true, 0)]), None);
        assert_eq!(partly_watched(&[e(true, 0), e(false, 0)]), Some(2));
        assert_eq!(partly_watched(&[e(false, 50), e(false, 0)]), Some(2));
    }

    #[test]
    fn every_text_is_known() {
        for key in [
            "ItemNotUpdated", "MarkAllEpisodesQuestion", "MarkEpisodesQuestion", "EpisodeMarked", "EpisodesMarked", "EpisodesNotMarked", "EarlierNoneLeft",
            "RemovedFromResume",
        ] {
            assert!(crate::text::is_known(key), "{key}");
        }
    }
}
