//! The scriptable part: what a test tells the server, and what the server tells the test.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State as Shared};
use axum::http::{HeaderMap, StatusCode};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use crate::data::UserData;
use crate::groups::device;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running server. It goes on when this is dropped, until its tokio runtime ends.
#[derive(Clone)]
pub struct Fake {
    pub addr: SocketAddr,
    pub(crate) state: State,
}

/// What a rule does with a request, after its delay.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The usual answer.
    Normal,
    /// This status with an empty body. The request changes nothing.
    Status(u16),
    /// 200 with this body. The request changes nothing.
    Json(Value),
    /// 200 with these bytes. The request changes nothing.
    Bytes(Vec<u8>),
    /// The connection stays open without an answer.
    Never,
    /// The usual answer, but not before [`Fake::let_go`].
    Held,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// Empty: every method.
    pub method: &'static str,
    /// Prefix of the path. After a `?`, text that the query must contain:
    /// `/Items/Latest?parentId=…0a`.
    pub path: String,
    pub delay: Duration,
    pub answer: Answer,
    /// How many requests it holds for; None: all.
    pub times: Option<u32>,
}

impl Default for Rule {
    fn default() -> Self {
        Self { method: "", path: String::new(), delay: Duration::ZERO, answer: Answer::Normal, times: None }
    }
}

impl Rule {
    fn fits(&self, r: &Parts) -> bool {
        let (path, query) = self.path.split_once('?').unwrap_or((&self.path, ""));
        self.times != Some(0)
            && (self.method.is_empty() || r.method.as_str().eq_ignore_ascii_case(self.method))
            && r.uri.path().starts_with(path)
            && r.uri.query().unwrap_or_default().contains(query)
    }
}

/// A request, in the order of arrival.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub method: String,
    pub path: String,
    /// Without the `?`.
    pub query: String,
    /// The `Authorization` header.
    pub auth: Option<String>,
    pub body: String,
}

impl Fake {
    /// The newest that fits wins.
    pub fn rule(&self, r: Rule) {
        lock(&self.state.0.rules).push(r);
    }

    /// Forgets the rules and the requests seen, not the user data.
    pub fn clear(&self) {
        lock(&self.state.0.rules).clear();
        lock(&self.state.0.seen).clear();
    }

    /// Every answer that is held comes now, and no other one is held any more.
    pub fn let_go(&self) {
        self.state.0.holds.send_replace(false);
    }

    /// Every request since the start or `clear`.
    pub fn seen(&self) -> Vec<Seen> {
        lock(&self.state.0.seen).clone()
    }

    /// Over every open web socket, as the server does.
    pub fn push(&self, message: Value) {
        self.state.push(message);
    }

    /// Open web sockets. A message pushed before the client is connected reaches nobody.
    pub fn sockets(&self) -> usize {
        self.state.0.messages.receiver_count()
    }

    pub fn state(&self) -> &State {
        &self.state
    }
}

/// What the routes of one server share.
#[derive(Clone)]
pub struct State(Arc<Inner>);

/// For one device (`DeviceId`), or for all.
#[derive(Clone)]
struct Sent {
    to: Option<String>,
    what: What,
}

#[derive(Clone)]
enum What {
    Text(String),
    /// The connection breaks.
    Cut,
}

struct Inner {
    addr: SocketAddr,
    rules: Mutex<Vec<Rule>>,
    seen: Mutex<Vec<Seen>>,
    holds: watch::Sender<bool>,
    messages: broadcast::Sender<Sent>,
    /// The device of every open web socket.
    devices: Mutex<Vec<String>>,
    data: Mutex<UserData>,
    areas: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl State {
    pub(crate) fn new(addr: SocketAddr) -> Self {
        Self(Arc::new(Inner {
            addr,
            rules: Mutex::default(),
            seen: Mutex::default(),
            holds: watch::Sender::new(true),
            messages: broadcast::channel(256).0,
            devices: Mutex::default(),
            data: Mutex::default(),
            areas: Mutex::default(),
        }))
    }

    pub fn addr(&self) -> SocketAddr {
        self.0.addr
    }

    pub fn push(&self, message: Value) {
        self.send(None, What::Text(message.to_string()));
    }

    /// Only to this device (`DeviceId`).
    pub(crate) fn push_to(&self, device: &str, message: &Value) {
        self.send(Some(device.to_owned()), What::Text(message.to_string()));
    }

    pub(crate) fn cut(&self, device: Option<&str>) {
        self.send(device.map(str::to_owned), What::Cut);
    }

    fn send(&self, to: Option<String>, what: What) {
        // An error only says that no socket is open.
        let _ = self.0.messages.send(Sent { to, what });
    }

    /// What one area (`subs.rs`, `study.rs`) keeps for this server: a type of its own, made on
    /// first use.
    pub fn area<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let made = lock(&self.0.areas).entry(TypeId::of::<T>()).or_insert_with(|| Arc::new(T::default())).clone();
        made.downcast().expect("stored under its own type")
    }

    pub(crate) fn data(&self) -> MutexGuard<'_, UserData> {
        lock(&self.0.data)
    }

    fn take_rule(&self, r: &Parts) -> Option<(Duration, Answer)> {
        let mut rules = lock(&self.0.rules);
        let rule = rules.iter_mut().rev().find(|x| x.fits(r))?;
        rule.times = rule.times.map(|n| n - 1);
        Some((rule.delay, rule.answer.clone()))
    }
}

/// In front of every route: notes the request and follows the rules.
pub(crate) async fn follow(Shared(state): Shared<State>, request: Request, next: Next) -> Response {
    // The orders of a test (`control.rs`) are no requests to the server.
    if request.uri().path().starts_with("/fake/") {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    lock(&state.0.seen).push(Seen {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().unwrap_or_default().to_owned(),
        auth: parts.headers.get("Authorization").map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    if let Some((delay, answer)) = state.take_rule(&parts) {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        match answer {
            Answer::Normal => {}
            Answer::Status(code) => return StatusCode::from_u16(code).expect("a status code").into_response(),
            Answer::Json(v) => return Json(v).into_response(),
            Answer::Bytes(b) => return b.into_response(),
            Answer::Never => std::future::pending().await,
            Answer::Held => {
                let _ = state.0.holds.subscribe().wait_for(|holds| !holds).await;
            }
        }
    }
    if state.refuses(parts.uri.path()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(Request::from_parts(parts, Body::from(body))).await
}

pub(crate) async fn socket(Shared(state): Shared<State>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    // Before the answer: what is pushed once the client is connected arrives.
    let messages = state.0.messages.subscribe();
    let device = device(&headers);
    lock(&state.0.devices).push(device.clone());
    let end = End(state, device);
    upgrade.on_upgrade(async move |socket| talk(socket, messages, &end.1).await)
}

/// A web socket is over, also one that never was.
struct End(State, String);

impl Drop for End {
    fn drop(&mut self) {
        let Self(state, device) = self;
        let last = {
            let mut all = lock(&state.0.devices);
            if let Some(at) = all.iter().position(|d| d == device) {
                all.swap_remove(at);
            }
            !all.contains(device)
        };
        if last {
            state.device_gone(device);
        }
    }
}

async fn talk(mut socket: WebSocket, mut messages: broadcast::Receiver<Sent>, device: &str) {
    let hello = json!({ "MessageType": "ForceKeepAlive", "Data": 60 });
    if socket.send(Message::Text(hello.to_string().into())).await.is_err() {
        return;
    }
    // FAKE_AUTOPLAY=<item id>: send a remote "Play" command 3 s after connecting.
    let mut autoplay = std::env::var("FAKE_AUTOPLAY").ok();
    let after = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(after);
    loop {
        let text = tokio::select! {
            m = messages.recv() => match m {
                Ok(Sent { to: Some(to), .. }) if to != device => continue,
                Ok(Sent { what: What::Text(text), .. }) => text,
                Ok(Sent { what: What::Cut, .. }) => return,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            () = &mut after, if autoplay.is_some() => {
                let item = autoplay.take();
                json!({ "MessageType": "Play", "Data": { "PlayCommand": "PlayNow", "ItemIds": [item], "StartPositionTicks": 0 } }).to_string()
            }
            m = socket.recv() => match m {
                Some(Ok(_)) => continue,
                _ => return,
            },
        };
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }
}
