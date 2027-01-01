//! What a user has set: the configuration of the user and the display preferences, per user and
//! in memory. Another id than [`USER_ID`] is another user ("other") with settings of its own.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{SERVER_ID, State, USER_ID, plain};

/// By user id.
#[derive(Default)]
struct Stored {
    configuration: Mutex<HashMap<String, Value>>,
    preferences: Mutex<HashMap<String, Value>>,
}

fn asked_user(q: &HashMap<String, String>) -> String {
    q.get("userId").map_or_else(|| USER_ID.into(), |u| plain(u))
}

impl State {
    pub(crate) fn user(&self, id: &str) -> Value {
        let id = plain(id);
        let configuration = lock(&self.area::<Stored>().configuration).get(&id).cloned().unwrap_or_else(|| {
            json!({ "PlayDefaultAudioTrack": true, "DisplayMissingEpisodes": false, "EnableNextEpisodeAutoPlay": true,
                    "RememberAudioSelections": true, "RememberSubtitleSelections": true, "LatestItemsExcludes": [], "OrderedViews": [] })
        });
        json!({ "Name": if id == USER_ID { "demo" } else { "other" }, "ServerId": SERVER_ID, "Id": id, "HasPassword": false,
                "HasConfiguredPassword": false, "Configuration": configuration,
                "Policy": { "IsAdministrator": true, "EnableMediaPlayback": true, "EnableLiveTvAccess": self.has_live_tv(), "EnableLiveTvManagement": self.has_live_tv(), "EnableContentDeletion": true,
                            "EnableVideoPlaybackTranscoding": true, "EnableContentDownloading": true, "EnableSubtitleManagement": true,
                            "EnableCollectionManagement": true, "EnablePublicSharing": true, "SyncPlayAccess": "CreateAndJoinGroups" } })
    }

    /// The display preferences (`CustomPrefs`) as stored for `user`.
    pub fn preferences(&self, user: &str) -> Value {
        lock(&self.area::<Stored>().preferences)
            .get(&plain(user))
            .cloned()
            .unwrap_or_else(|| json!({ "Id": "usersettings", "CustomPrefs": {}, "Client": "emby" }))
    }

    /// The libraries as the user wants them: in their order, and without those that are left out.
    pub(crate) fn arranged(&self, mut views: Vec<Value>, hidden: bool) -> Vec<Value> {
        let c = self.configuration(USER_ID);
        let at = |list: &str, v: &Value| c[list].as_array().and_then(|l| l.iter().position(|id| *id == v["Id"]));
        views.retain(|v| hidden || at("MyMediaExcludes", v).is_none());
        views.sort_by_key(|v| at("OrderedViews", v).unwrap_or(usize::MAX));
        views
    }

    /// The configuration as stored for `user`.
    pub fn configuration(&self, user: &str) -> Value {
        self.user(user)["Configuration"].take()
    }
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route("/Users/Public", get(|Shared(s): Shared<State>| async move { Json(json!([s.user(USER_ID)])) }))
        .route("/Users/Me", get(|Shared(s): Shared<State>| async move { Json(s.user(USER_ID)) }))
        .route("/Users/{id}", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { Json(s.user(&id)) }))
        .route(
            "/Users/Configuration",
            post(|Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>, Json(v): Json<Value>| async move {
                lock(&s.area::<Stored>().configuration).insert(asked_user(&q), v);
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/DisplayPreferences/{id}",
            get(|Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>| async move { Json(s.preferences(&asked_user(&q))) }).post(
                |Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>, Json(v): Json<Value>| async move {
                    lock(&s.area::<Stored>().preferences).insert(asked_user(&q), v);
                    StatusCode::NO_CONTENT
                },
            ),
        )
}
