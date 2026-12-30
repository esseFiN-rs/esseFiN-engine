//! User data: position, play count, date, watched and favourite, kept in memory. The rules are
//! those of Jellyfin's `UserDataManager` and `SessionManager`, without the one that counts videos
//! under five minutes as watched (the sample episodes are shorter).

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::{State, USER_ID};

/// Jellyfin collects changes until there was none for this long.
const COLLECT: Duration = Duration::from_millis(500);

#[derive(Clone, Default)]
struct Entry {
    position: i64,
    count: i64,
    date: Option<String>,
    played: bool,
    favorite: bool,
}

#[derive(Default)]
pub(crate) struct UserData {
    changed: HashMap<String, Entry>,
    /// Items for the next `UserDataChanged`.
    waiting: BTreeSet<String>,
    turn: u64,
}

/// The length that positions count against: the shorter of the item's and its source's.
fn length(item: &Value) -> i64 {
    let of = |v: &Value| v["RunTimeTicks"].as_i64().unwrap_or(i64::MAX);
    of(item).min(of(&item["MediaSources"][0]))
}

fn is_folder(item: &Value) -> bool {
    item["IsFolder"] == true
}

fn id_of(item: &Value) -> &str {
    item["Id"].as_str().unwrap_or_default()
}

fn in_folder(episode: &Value, folder: &str) -> bool {
    episode["SeriesId"] == folder || episode["SeasonId"] == folder
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl UserData {
    fn entry(&self, item: &Value) -> Entry {
        self.changed.get(id_of(item)).cloned().unwrap_or_else(|| {
            let d = &item["UserData"];
            let played = d["Played"] == true;
            Entry {
                position: if played { 0 } else { d["PlaybackPositionTicks"].as_i64().unwrap_or(0) },
                count: played as i64,
                date: None,
                played,
                favorite: d["IsFavorite"] == true,
            }
        })
    }

    /// The item with the user data of now.
    /// `all`: every item, for what is in a folder.
    fn apply(&self, mut item: Value, all: &[Value]) -> Value {
        let e = self.entry(&item);
        let mut data = json!({
            "PlaybackPositionTicks": e.position, "PlayCount": e.count, "IsFavorite": e.favorite, "Played": e.played,
            "Key": id_of(&item), "ItemId": id_of(&item)
        });
        if let Some(date) = e.date {
            data["LastPlayedDate"] = date.into();
        }
        if is_folder(&item) {
            let episodes: Vec<_> = all.iter().filter(|i| in_folder(i, id_of(&item)) && !is_folder(i)).collect();
            if !episodes.is_empty() {
                let left = episodes.iter().filter(|i| !self.entry(i).played).count();
                data["Played"] = (left == 0).into();
                data["UnplayedItemCount"] = left.into();
                data["PlayedPercentage"] = (100.0 - left as f64 / episodes.len() as f64 * 100.0).into();
            }
        } else if e.position > 0 {
            data["PlayedPercentage"] = (e.position as f64 / length(&item) as f64 * 100.0).into();
        }
        item["UserData"] = data;
        item
    }
}

impl State {
    pub(crate) fn with_data(&self, items: Vec<Value>) -> Vec<Value> {
        let all = self.base();
        let data = self.data();
        items.into_iter().map(|i| self.with_tracks(data.apply(i, &all))).collect()
    }

    /// Any movie, series, season, episode or library, and what was added.
    pub(crate) fn item(&self, id: &str) -> Option<Value> {
        self.program(id).or_else(|| self.with_data(vec![self.base_item(id)?]).pop())
    }

    pub(crate) fn items(&self) -> Vec<Value> {
        self.with_data(self.base())
    }

    fn change(&self, id: &str, tell: bool, f: impl FnOnce(&mut Entry, i64)) {
        let Some(item) = self.base_item(id) else { return };
        let mut data = self.data();
        let mut entry = data.entry(&item);
        f(&mut entry, length(&item));
        data.changed.insert(id_of(&item).to_owned(), entry);
        if !tell {
            return;
        }
        // One level up as well, for the counts on the season.
        data.waiting.extend([Some(id_of(&item)), item["SeasonId"].as_str()].into_iter().flatten().map(str::to_owned));
        data.turn += 1;
        let turn = data.turn;
        drop(data);
        let state = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(COLLECT).await;
            let ids = {
                let mut data = state.data();
                if data.turn != turn {
                    return;
                }
                std::mem::take(&mut data.waiting)
            };
            let list: Vec<Value> = ids.iter().filter_map(|id| state.item(id)).map(|mut i| i["UserData"].take()).collect();
            state.push(json!({ "MessageType": "UserDataChanged", "Data": { "UserId": USER_ID, "UserDataList": list } }));
        });
    }

    /// The new user data as the answer of a request, or 404.
    fn data_answer(&self, id: &str) -> Response {
        match self.item(id) {
            Some(mut i) => Json(i["UserData"].take()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    fn set_played(&self, id: &str, played: bool, date: Option<String>) -> Response {
        let Some(item) = self.base_item(id) else { return StatusCode::NOT_FOUND.into_response() };
        // A series or season: each of its episodes.
        let ids: Vec<String> = if is_folder(&item) {
            self.base().iter().filter(|i| in_folder(i, id_of(&item)) && !is_folder(i)).map(|i| id_of(i).to_owned()).collect()
        } else {
            vec![id_of(&item).to_owned()]
        };
        for one in ids {
            let date = date.clone();
            self.change(&one, true, |e, _| {
                *e = if played {
                    Entry { position: 0, count: e.count.max(1), date: date.or(e.date.take()).or_else(|| Some(now())), played, favorite: e.favorite }
                } else {
                    Entry { favorite: e.favorite, ..Default::default() }
                }
            });
        }
        self.data_answer(id)
    }

    fn set_favorite(&self, id: &str, on: bool) -> Response {
        self.change(id, true, |e, _| e.favorite = on);
        self.data_answer(id)
    }
}

/// `UpdatePlayState`: the start does not count, the end is watched.
fn play_state(e: &mut Entry, position: i64, length: i64) {
    let part = position as f64 / length as f64 * 100.0;
    e.position = 0;
    if part > 90.0 {
        e.played = true;
    } else if part >= 5.0 {
        e.position = position;
    }
}

/// The three reports of the player.
fn report(state: &State, body: &str, f: impl FnOnce(&State, &str, Option<i64>, &Value)) -> StatusCode {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return StatusCode::BAD_REQUEST };
    if let Some(id) = v["ItemId"].as_str() {
        f(state, id, v["PositionTicks"].as_i64(), &v);
    }
    StatusCode::NO_CONTENT
}

async fn started(Shared(s): Shared<State>, body: String) -> StatusCode {
    report(&s, &body, |s, id, _, _| {
        s.change(id, true, |e, _| {
            e.count += 1;
            e.date = Some(now());
            e.played = false;
        })
    })
}

async fn progress(Shared(s): Shared<State>, body: String) -> StatusCode {
    report(&s, &body, |s, id, position, _| {
        if let Some(p) = position {
            // The server sends no message for these.
            s.change(id, false, |e, length| play_state(e, p, length));
        }
    })
}

async fn stopped(Shared(s): Shared<State>, body: String) -> StatusCode {
    report(&s, &body, |s, id, position, v| {
        if v["Failed"] == true {
            return;
        }
        s.change(id, true, |e, length| match position {
            Some(p) => play_state(e, p, length),
            None => *e = Entry { position: 0, count: e.count + 1, played: true, ..e.clone() },
        })
    })
}

/// Only the fields that are there.
async fn update(Shared(s): Shared<State>, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    s.change(&id, true, |e, _| {
        e.position = v["PlaybackPositionTicks"].as_i64().unwrap_or(e.position);
        e.count = v["PlayCount"].as_i64().unwrap_or(e.count);
        e.played = v["Played"].as_bool().unwrap_or(e.played);
        e.favorite = v["IsFavorite"].as_bool().unwrap_or(e.favorite);
        if let Some(d) = v["LastPlayedDate"].as_str() {
            e.date = Some(d.to_owned());
        }
    });
    s.data_answer(&id)
}

/// In each series the first unwatched episode after the last watched one. As long as nothing was
/// watched, the third of the first series and the first of the others.
async fn next_up(Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let items = s.items();
    let mut out = Vec::new();
    for (series, unwatched_start) in items.iter().filter(|i| i["Type"] == "Series").zip([2].into_iter().chain(std::iter::repeat(0))) {
        if q.get("seriesId").is_some_and(|id| crate::plain(id) != id_of(series)) {
            continue;
        }
        let episodes: Vec<&Value> = items.iter().filter(|i| i["SeriesId"] == series["Id"] && !is_folder(i)).collect();
        let next = match episodes.iter().rposition(|e| e["UserData"]["Played"] == true) {
            Some(last) => episodes[last..].iter().find(|e| e["UserData"]["Played"] != true),
            None => episodes.get(unwatched_start),
        };
        out.extend(next.map(|e| (*e).clone()));
    }
    crate::qr(out)
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route(
            "/UserPlayedItems/{id}",
            post(|Shared(s): Shared<State>, Path(id): Path<String>, Query(mut q): Query<HashMap<String, String>>| async move { s.set_played(&id, true, q.remove("datePlayed")) })
                .delete(|Shared(s): Shared<State>, Path(id): Path<String>| async move { s.set_played(&id, false, None) }),
        )
        .route(
            "/UserFavoriteItems/{id}",
            post(|Shared(s): Shared<State>, Path(id): Path<String>| async move { s.set_favorite(&id, true) })
                .delete(|Shared(s): Shared<State>, Path(id): Path<String>| async move { s.set_favorite(&id, false) }),
        )
        .route("/UserItems/{id}/UserData", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { s.data_answer(&id) }).post(update))
        .route("/Sessions/Playing", post(started))
        .route("/Sessions/Playing/Progress", post(progress))
        .route("/Sessions/Playing/Stopped", post(stopped))
        .route("/Shows/NextUp", get(next_up))
}
