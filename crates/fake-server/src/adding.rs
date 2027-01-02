//! New collections and playlists, and what is added to one.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{SERVER_ID, State, id, number, plain};

/// The first new one has this number.
const FIRST: u32 = 8000;

/// What was added to each, in its order, by its id.
#[derive(Default)]
struct Made {
    count: Mutex<u32>,
    members: Mutex<HashMap<String, Vec<String>>>,
}

type Q = Query<HashMap<String, String>>;

fn ids(q: &HashMap<String, String>) -> Vec<String> {
    q.get("ids").map(|ids| ids.split(',').filter(|i| !i.is_empty()).map(plain).collect()).unwrap_or_default()
}

impl State {
    /// Added to a collection or a playlist.
    pub(crate) fn added_to(&self, place: &str) -> Vec<String> {
        lock(&self.area::<Made>().members).get(&plain(place)).cloned().unwrap_or_default()
    }

    /// What is in it already is there once.
    fn add_to(&self, place: &str, new: Vec<String>) {
        let area = self.area::<Made>();
        let mut members = lock(&area.members);
        let all = members.entry(plain(place)).or_default();
        for id in new {
            if !all.contains(&id) {
                all.push(id);
            }
        }
    }

    fn make(&self, kind: &str, name: Option<&str>, new: Vec<String>) -> Response {
        let Some(name) = name.filter(|n| !n.is_empty()) else { return StatusCode::BAD_REQUEST.into_response() };
        let n = {
            let area = self.area::<Made>();
            let mut count = lock(&area.count);
            *count += 1;
            FIRST + *count
        };
        let mut item = json!({ "Name": name, "Id": id(n), "ServerId": SERVER_ID, "Type": kind, "IsFolder": true, "CanDelete": true, "ImageTags": {}, "UserData": {},
                               "DateCreated": format!("2026-06-01T00:{:02}:{:02}Z", (n - FIRST) / 60, (n - FIRST) % 60) });
        if kind == "Playlist" {
            item["MediaType"] = "Video".into();
        }
        self.add(vec![item], vec![]);
        self.add_to(&id(n), new);
        Json(json!({ "Id": id(n) })).into_response()
    }

    fn put(&self, place: &str, new: Vec<String>) -> StatusCode {
        if self.item(place).is_none() {
            return StatusCode::NOT_FOUND;
        }
        self.add_to(place, new);
        StatusCode::NO_CONTENT
    }
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route("/Collections", post(|Shared(s): Shared<State>, Query(q): Q| async move { s.make("BoxSet", q.get("name").map(String::as_str), ids(&q)) }))
        .route("/Playlists", post(|Shared(s): Shared<State>, Json(body): Json<Value>| async move {
            let new = body["Ids"].as_array().into_iter().flatten().filter_map(Value::as_str).map(plain).collect();
            s.make("Playlist", body["Name"].as_str(), new)
        }))
        .route("/Collections/{id}/Items", post(|Shared(s): Shared<State>, Path(place): Path<String>, Query(q): Q| async move { s.put(&place, ids(&q)) }))
        // The ones that were made here are the user's own.
        .route("/Playlists/{id}/Users/{user}", get(|Path((place, user)): Path<(String, String)>| async move {
            if (FIRST..FIRST + 1000).contains(&number(&place)) { Json(json!({ "UserId": user, "CanEdit": true })).into_response() } else { StatusCode::NOT_FOUND.into_response() }
        }))
}

pub(crate) async fn to_playlist(Shared(s): Shared<State>, Path(place): Path<String>, Query(q): Q) -> StatusCode {
    s.put(&place, ids(&q))
}
