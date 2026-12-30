//! Signing in: with a password, with Quick Connect, and with a token the server no longer takes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{Query, State as Shared};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{Fake, SERVER_ID, State, TOKEN, USER_ID};

#[derive(Default)]
struct SignIns {
    /// In the order they came. One that was used stays as None, so that no code comes twice.
    asked: Mutex<Vec<Option<Asked>>>,
    revoked: AtomicBool,
}

#[derive(Clone)]
struct Asked {
    secret: String,
    code: String,
    approved: bool,
}

impl Asked {
    fn json(&self) -> Value {
        json!({ "Authenticated": self.approved, "Secret": self.secret, "Code": self.code,
                "DeviceId": "t", "DeviceName": "test", "AppName": "test", "AppVersion": "0", "DateAdded": "2026-01-01T00:00:00Z" })
    }
}

impl Fake {
    /// What a signed-in user does on another device. False: nobody asked with this code.
    pub fn approve_quick_connect(&self, code: &str) -> bool {
        self.state.approve(code)
    }

    /// As when the device was removed in the dashboard. Signing in again gives a good token.
    pub fn revoke_tokens(&self) {
        self.state.area::<SignIns>().revoked.store(true, Ordering::SeqCst);
    }
}

impl State {
    fn approve(&self, code: &str) -> bool {
        let area = self.area::<SignIns>();
        let mut asked = lock(&area.asked);
        let Some(a) = asked.iter_mut().flatten().find(|a| a.code == code) else { return false };
        a.approved = true;
        true
    }

    /// Whether a request to this path is turned away for want of a good token.
    pub(crate) fn refuses(&self, path: &str) -> bool {
        const OPEN: [&str; 7] =
            ["/System/Info/Public", "/Users/Public", "/Users/AuthenticateByName", "/Users/AuthenticateWithQuickConnect", "/QuickConnect/", "/Branding/", "/web/"];
        self.area::<SignIns>().revoked.load(Ordering::SeqCst) && !OPEN.iter().any(|p| path.starts_with(p))
    }

    fn sign_in(&self) -> Json<Value> {
        self.area::<SignIns>().revoked.store(false, Ordering::SeqCst);
        Json(json!({ "User": self.user(USER_ID), "AccessToken": TOKEN, "ServerId": SERVER_ID, "SessionInfo": {} }))
    }
}

async fn initiate(Shared(s): Shared<State>) -> Json<Value> {
    let area = s.area::<SignIns>();
    let mut asked = lock(&area.asked);
    let n = asked.len() as u32 + 1;
    let new = Asked { secret: format!("{n:064x}"), code: format!("{:06}", 100_000 + n * 7_919 % 900_000), approved: false };
    let answer = Json(new.json());
    asked.push(Some(new));
    answer
}

async fn state(Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>) -> Response {
    let area = s.area::<SignIns>();
    let asked = lock(&area.asked);
    match asked.iter().flatten().find(|a| q.get("secret") == Some(&a.secret)) {
        Some(a) => Json(a.json()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn finish(Shared(s): Shared<State>, Json(body): Json<Value>) -> Response {
    let area = s.area::<SignIns>();
    let used = lock(&area.asked).iter_mut().find(|a| a.as_ref().is_some_and(|a| a.approved && body["Secret"] == a.secret.as_str())).and_then(Option::take);
    match used {
        Some(_) => s.sign_in().into_response(),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route("/Users/AuthenticateByName", post(|Shared(s): Shared<State>| async move { s.sign_in() }))
        .route("/QuickConnect/Enabled", get(|| async { Json(json!(true)) }))
        .route("/QuickConnect/Initiate", post(initiate))
        .route("/QuickConnect/Connect", get(state))
        .route("/Users/AuthenticateWithQuickConnect", post(finish))
}
