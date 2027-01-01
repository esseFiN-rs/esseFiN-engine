//! What a test of the running app does over HTTP, as the tests inside the code do it with a
//! [`Fake`]. All under `/fake/`; no rule holds for these.
//!
//! - `POST /fake/rule` with `{"method", "path", "delayMs", "times"}` and one of `"status": 500`,
//!   `"json": …`, `"never": true` (nothing: the usual answer). `path` as in [`Rule`]; "" is every
//!   request, so `{"never": true}` alone makes the server silent.
//! - `POST /fake/clear` forgets the rules and the requests seen.
//! - `POST /fake/push` sends its body over the web sockets.
//! - `POST /fake/japanese` gives the episodes their Japanese track.
//! - `POST /fake/approve` with `{"code"}` approves a Quick Connect request; 404 if there is none.
//! - `POST /fake/revoke`: the server takes no token until the next sign-in.
//! - `POST /fake/cut` breaks every web socket, or that of `{"device"}`; they may come back at once.
//! - `GET /fake/seen`: `[method, path, query, body]` of each request.

use std::time::Duration;

use axum::extract::State as Shared;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::{Answer, Fake, Rule, State};

fn fake(state: State) -> Fake {
    Fake { addr: state.addr(), state }
}

async fn rule(Shared(s): Shared<State>, Json(v): Json<Value>) -> StatusCode {
    let method = v["method"].as_str().unwrap_or_default();
    let Some(method) = ["", "GET", "POST", "DELETE", "PUT", "HEAD"].into_iter().find(|m| *m == method) else { return StatusCode::BAD_REQUEST };
    let answer = if v["never"] == true {
        Answer::Never
    } else if let Some(code) = v["status"].as_u64() {
        // (Not one that would only fail when a request comes.)
        match u16::try_from(code).ok().filter(|c| StatusCode::from_u16(*c).is_ok()) {
            Some(code) => Answer::Status(code),
            None => return StatusCode::BAD_REQUEST,
        }
    } else if !v["json"].is_null() {
        Answer::Json(v["json"].clone())
    } else {
        Answer::Normal
    };
    let times = v["times"].as_u64().map(|n| n as u32);
    let delay = Duration::from_millis(v["delayMs"].as_u64().unwrap_or(0));
    fake(s).rule(Rule { method, path: v["path"].as_str().unwrap_or_default().to_owned(), delay, answer, times });
    StatusCode::NO_CONTENT
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route("/fake/rule", post(rule))
        .route("/fake/clear", post(|Shared(s): Shared<State>| async move {
            fake(s).clear();
            StatusCode::NO_CONTENT
        }))
        .route("/fake/push", post(|Shared(s): Shared<State>, Json(v): Json<Value>| async move {
            s.push(v);
            StatusCode::NO_CONTENT
        }))
        .route("/fake/japanese", post(|Shared(s): Shared<State>| async move {
            fake(s).japanese_episodes();
            StatusCode::NO_CONTENT
        }))
        .route("/fake/approve", post(|Shared(s): Shared<State>, Json(v): Json<Value>| async move {
            if fake(s).approve_quick_connect(v["code"].as_str().unwrap_or_default()) { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }
        }))
        .route("/fake/revoke", post(|Shared(s): Shared<State>| async move {
            fake(s).revoke_tokens();
            StatusCode::NO_CONTENT
        }))
        .route("/fake/cut", post(|Shared(s): Shared<State>, body: String| async move {
            let only: Value = serde_json::from_str(&body).unwrap_or_default();
            fake(s).cut(only["device"].as_str());
            StatusCode::NO_CONTENT
        }))
        .route("/fake/seen", get(|Shared(s): Shared<State>| async move {
            Json(fake(s).seen().iter().map(|r| json!([r.method, r.path, r.query, r.body])).collect::<Vec<_>>())
        }))
}
