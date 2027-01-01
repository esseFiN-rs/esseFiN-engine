//! Groups that watch together (`/SyncPlay/…`, `/GetUtcTime`), as the real server keeps them, for a
//! few players: who is not ready is waited for, and who loses the web socket is out.
//!
//! A player is known by its `DeviceId`. The first one is called "demo", as the user is; the others
//! have names of their own, as if they belonged to somebody else.

use std::sync::{Mutex, MutexGuard};

use axum::extract::{Path, State as Shared};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{Fake, State};

const NAMES: [&str; 4] = ["demo", "Ben", "Cleo", "Dora"];
/// What a command is ahead of its moment at least, in ms.
const AHEAD: i64 = 500;
/// A player may be so far from the group's place and is there all the same, in ms.
const CLOSE: i64 = 500;
/// The clock of a player that is off by more is not believed, in ms.
const BELIEVED: i64 = 2000;

#[derive(Default)]
struct Groups {
    groups: Mutex<Vec<Group>>,
    /// Every device that asked for something, in the order they came.
    known: Mutex<Vec<String>>,
    /// How many groups and entries were given an id.
    made: Mutex<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Is {
    Idle,
    Waiting { goes_on: bool },
    Paused,
    Playing,
}

impl Is {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Waiting { .. } => "Waiting",
            Self::Paused => "Paused",
            Self::Playing => "Playing",
        }
    }
}

struct Person {
    device: String,
    name: String,
    buffering: bool,
    ignored: bool,
    ping: i64,
}

struct Group {
    id: String,
    name: String,
    is: Is,
    people: Vec<Person>,
    /// Item and entry.
    queue: Vec<(String, String)>,
    at: usize,
    queue_at: DateTime<Utc>,
    /// The place in ms, at this moment.
    place: i64,
    since: DateTime<Utc>,
    updated: DateTime<Utc>,
    /// Somebody wanted to go on without those who are not ready.
    hurried: bool,
}

/// Who hears it.
enum To<'a> {
    All,
    Only(&'a str),
    But(&'a str),
    /// Those who are ready.
    Ready,
}

fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn dashed(n: u32) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

fn ms(n: i64) -> TimeDelta {
    TimeDelta::milliseconds(n)
}

impl Group {
    fn info(&self) -> Value {
        json!({ "GroupId": self.id, "GroupName": self.name, "State": self.is.name(),
                "Participants": self.people.iter().map(|p| &p.name).collect::<Vec<_>>(), "LastUpdatedAt": iso(self.updated) })
    }

    fn entry(&self) -> String {
        self.queue.get(self.at).map(|q| q.1.clone()).unwrap_or_else(|| dashed(0))
    }

    fn send(&self, s: &State, to: To, message: &Value) {
        for p in &self.people {
            let hears = match to {
                To::All => true,
                To::Only(d) => p.device == d,
                To::But(d) => p.device != d,
                To::Ready => !p.buffering,
            };
            if hears {
                s.push_to(&p.device, message);
            }
        }
    }

    fn update(&self, s: &State, to: To, kind: &str, data: Value) {
        self.send(s, to, &update(&self.id, kind, data));
    }

    fn command(&self, s: &State, to: To, kind: &str, when: DateTime<Utc>) {
        let data = json!({ "GroupId": self.id, "PlaylistItemId": self.entry(), "When": iso(when), "PositionTicks": self.place * 10_000,
                           "Command": kind, "EmittedAt": iso(Utc::now()) });
        self.send(s, to, &json!({ "MessageType": "SyncPlayCommand", "Data": data }));
    }

    fn becomes(&mut self, s: &State, is: Is, why: &str) {
        self.is = is;
        self.update(s, To::All, "StateUpdate", json!({ "State": is.name(), "Reason": why }));
    }

    fn tell_queue(&self, s: &State, to: To, why: &str) {
        let list: Vec<Value> = self.queue.iter().map(|(item, entry)| json!({ "ItemId": item, "PlaylistItemId": entry })).collect();
        let at = if list.is_empty() { -1 } else { self.at as i64 };
        let data = json!({ "Reason": why, "LastUpdate": iso(self.queue_at), "Playlist": list, "PlayingItemIndex": at,
                           "StartPositionTicks": self.place * 10_000, "IsPlaying": self.is == Is::Playing, "ShuffleMode": "Sorted", "RepeatMode": "RepeatNone" });
        self.update(s, to, "PlayQueue", data);
    }

    /// The place as of now.
    fn move_on(&mut self) {
        let now = Utc::now();
        if self.is == Is::Playing {
            self.place += (now - self.since).num_milliseconds().max(0);
        }
        self.since = now;
    }

    fn waits(&self) -> bool {
        self.people.iter().any(|p| p.buffering && !p.ignored)
    }

    fn person(&mut self, device: &str) -> Option<&mut Person> {
        self.people.iter_mut().find(|p| p.device == device)
    }

    fn all_wait(&mut self) {
        self.people.iter_mut().for_each(|p| p.buffering = true);
        self.hurried = false;
    }

    fn ahead(&self) -> i64 {
        (self.people.iter().map(|p| p.ping).max().unwrap_or(0) * 2).max(AHEAD)
    }

    fn play(&mut self, s: &State) {
        self.since = Utc::now() + ms(self.ahead());
        self.command(s, To::All, "Unpause", self.since);
        self.becomes(s, Is::Playing, "Unpause");
    }

    fn go_on_when_ready(&mut self, s: &State) {
        let Is::Waiting { goes_on } = self.is else { return };
        if self.waits() {
            return;
        }
        if goes_on {
            self.play(s);
        } else {
            self.becomes(s, Is::Paused, "Ready");
        }
    }

    /// Everybody begins at the entry that is on now.
    fn begin(&mut self, s: &State, why: &str, reason: &str) {
        (self.place, self.queue_at, self.since) = (self.place.max(0), Utc::now(), Utc::now());
        self.is = Is::Waiting { goes_on: true };
        self.tell_queue(s, To::All, why);
        self.all_wait();
        self.becomes(s, self.is, reason);
    }

    fn joins(&mut self, s: &State, device: &str, name: String) {
        if self.person(device).is_none() {
            self.people.push(Person { device: device.to_owned(), name: name.clone(), buffering: false, ignored: false, ping: AHEAD });
            self.update(s, To::But(device), "UserJoined", json!(name));
        }
        self.updated = Utc::now();
        self.update(s, To::Only(device), "GroupJoined", self.info());
        if self.queue.is_empty() {
            return self.command(s, To::Only(device), "Stop", self.since);
        }
        let goes_on = matches!(self.is, Is::Playing | Is::Waiting { goes_on: true });
        self.move_on();
        self.tell_queue(s, To::Only(device), "NewPlaylist");
        if let Some(p) = self.person(device) {
            p.buffering = true;
        }
        self.command(s, To::Ready, "Pause", self.since);
        self.becomes(s, Is::Waiting { goes_on }, "Buffer");
    }

    fn leaves(&mut self, s: &State, device: &str) {
        let Some(at) = self.people.iter().position(|p| p.device == device) else { return };
        let gone = self.people.remove(at);
        s.push_to(device, &update(&self.id, "GroupLeft", json!(self.id)));
        self.update(s, To::All, "UserLeft", json!(gone.name));
        self.go_on_when_ready(s);
    }

    fn asks(&mut self, s: &State, device: &str, what: &str, body: &Value) {
        let place = |v: &Value| v["PositionTicks"].as_i64().unwrap_or(0) / 10_000;
        let same_entry = body["PlaylistItemId"].as_str().is_some_and(|e| crate::plain(e) == crate::plain(&self.entry()));
        match what {
            "SetNewQueue" => {
                let items = body["PlayingQueue"].as_array().into_iter().flatten();
                self.queue = items.filter_map(|i| Some((i.as_str()?.to_owned(), s.new_id()))).collect();
                self.at = body["PlayingItemPosition"].as_u64().unwrap_or(0) as usize;
                self.place = body["StartPositionTicks"].as_i64().unwrap_or(0) / 10_000;
                self.updated = Utc::now();
                self.begin(s, "NewPlaylist", "Play");
            }
            "Unpause" => match self.is {
                Is::Idle if !self.queue.is_empty() => {
                    self.place = 0;
                    self.begin(s, "NewPlaylist", "Unpause");
                }
                Is::Idle => {}
                Is::Waiting { goes_on: true } => {
                    self.hurried = true;
                    self.play(s);
                }
                Is::Waiting { .. } => self.becomes(s, Is::Waiting { goes_on: true }, "Unpause"),
                Is::Paused => self.play(s),
                // This player lost its way: the state again.
                Is::Playing => self.command(s, To::Only(device), "Unpause", self.since),
            },
            "Pause" => match self.is {
                Is::Idle => {}
                Is::Waiting { .. } => self.becomes(s, Is::Waiting { goes_on: false }, "Pause"),
                Is::Paused => self.command(s, To::Only(device), "Pause", self.since),
                Is::Playing => {
                    self.move_on();
                    self.command(s, To::All, "Pause", self.since);
                    self.becomes(s, Is::Paused, "Pause");
                }
            },
            "Stop" => {
                self.since = Utc::now();
                self.command(s, To::All, "Stop", self.since);
                self.becomes(s, Is::Idle, "Stop");
            }
            "Seek" if self.is != Is::Idle => {
                let goes_on = matches!(self.is, Is::Playing | Is::Waiting { goes_on: true });
                (self.place, self.since) = (place(body).max(0), Utc::now());
                self.command(s, To::All, "Seek", self.since);
                self.all_wait();
                self.becomes(s, Is::Waiting { goes_on }, "Seek");
            }
            "NextItem" | "PreviousItem" if same_entry => {
                let to = if what == "NextItem" { Some(self.at + 1).filter(|n| *n < self.queue.len()) } else { self.at.checked_sub(1) };
                if let Some(to) = to {
                    (self.at, self.place) = (to, 0);
                    self.begin(s, what, what);
                }
            }
            "SetIgnoreWait" => {
                if let Some(p) = self.person(device) {
                    p.ignored = body["IgnoreWait"] == true;
                }
                self.go_on_when_ready(s);
            }
            "Ping" => {
                if let Some(p) = self.person(device) {
                    p.ping = body["Ping"].as_i64().unwrap_or(AHEAD);
                }
            }
            "Buffering" | "Ready" if !same_entry => {
                self.tell_queue(s, To::Only(device), "SetCurrentItem");
                if let Some(p) = self.person(device) {
                    p.buffering = true;
                }
            }
            "Buffering" => self.stalls(s, device),
            "Ready" => {
                let when = body["When"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&Utc));
                self.ready(s, device, place(body), body["IsPlaying"] == true, when.unwrap_or_else(Utc::now));
            }
            _ => {}
        }
    }

    fn stalls(&mut self, s: &State, device: &str) {
        if self.is == Is::Idle || (self.is == Is::Playing && self.hurried) {
            return;
        }
        let was = self.is;
        self.move_on();
        if let Some(p) = self.person(device) {
            p.buffering = true;
        }
        match was {
            Is::Playing => self.command(s, To::Ready, "Pause", self.since),
            Is::Paused | Is::Waiting { goes_on: false } => self.command(s, To::Only(device), "Pause", self.since),
            _ => {}
        }
        let goes_on = matches!(was, Is::Playing | Is::Waiting { goes_on: true });
        self.becomes(s, Is::Waiting { goes_on }, "Buffer");
    }

    fn ready(&mut self, s: &State, device: &str, place: i64, plays: bool, when: DateTime<Utc>) {
        let Is::Waiting { goes_on } = self.is else {
            let kind = match self.is {
                Is::Playing => "Unpause",
                Is::Paused => "Pause",
                _ => return,
            };
            return self.command(s, To::Only(device), kind, self.since);
        };
        let now = Utc::now();
        let ago = (now - when).num_milliseconds();
        let ago = if plays && ago.abs() <= BELIEVED { ago } else { 0 };
        let behind = self.place - (place + ago);
        if behind.abs() > CLOSE && !(goes_on && plays) {
            // It is somewhere else.
            if let Some(p) = self.person(device) {
                p.buffering = true;
            }
            return self.command(s, To::Only(device), "Seek", self.since);
        }
        if let Some(p) = self.person(device) {
            p.buffering = false;
        }
        if goes_on && self.waits() {
            // The others are not there yet.
            return self.command(s, To::Only(device), "Pause", now + ms(behind));
        }
        if goes_on && behind > self.ahead() {
            self.since = now + ms(behind);
            self.command(s, if plays { To::But(device) } else { To::All }, "Unpause", self.since);
            return self.becomes(s, Is::Playing, "Ready");
        }
        self.go_on_when_ready(s);
    }
}

fn update(group: &str, kind: &str, data: Value) -> Value {
    json!({ "MessageType": "SyncPlayGroupUpdate", "Data": { "GroupId": group, "Type": kind, "Data": data } })
}

/// What a group is at, for a test.
#[derive(Clone, Debug, PartialEq)]
pub struct Together {
    /// "Idle", "Waiting", "Paused" or "Playing".
    pub state: &'static str,
    pub people: Vec<String>,
    pub items: Vec<String>,
    pub at: usize,
    /// In ms, as of now.
    pub place: i64,
}

impl Fake {
    /// The first group there is.
    pub fn group(&self) -> Option<Together> {
        let area = self.state.area::<Groups>();
        let groups = lock(&area.groups);
        let g = groups.first()?;
        let more = if g.is == Is::Playing { (Utc::now() - g.since).num_milliseconds().max(0) } else { 0 };
        Some(Together { state: g.is.name(), people: g.people.iter().map(|p| p.name.clone()).collect(), items: g.queue.iter().map(|q| q.0.clone()).collect(), at: g.at, place: g.place + more })
    }

    /// Breaks the web sockets of this device (`DeviceId`), or of all. They may come back at once:
    /// a [`Rule`](crate::Rule) for `/socket` keeps them out.
    pub fn cut(&self, device: Option<&str>) {
        self.state.cut(device);
    }
}

impl State {
    fn groups_do<T>(&self, f: impl FnOnce(&mut MutexGuard<'_, Vec<Group>>) -> T) -> T {
        let area = self.area::<Groups>();
        let mut groups = lock(&area.groups);
        let done = f(&mut groups);
        groups.retain(|g| !g.people.is_empty());
        done
    }

    fn new_id(&self) -> String {
        let area = self.area::<Groups>();
        let mut made = lock(&area.made);
        *made += 1;
        dashed(*made)
    }

    fn name_of(&self, device: &str) -> String {
        let area = self.area::<Groups>();
        let mut known = lock(&area.known);
        let n = known.iter().position(|d| d == device).unwrap_or_else(|| {
            known.push(device.to_owned());
            known.len() - 1
        });
        NAMES.get(n).map_or_else(|| format!("demo {n}"), |n| (*n).to_owned())
    }

    /// The last web socket of this device is gone: so is the player.
    pub(crate) fn device_gone(&self, device: &str) {
        self.groups_do(|all| all.iter_mut().for_each(|g| g.leaves(self, device)));
    }
}

/// The `DeviceId` of a request.
pub(crate) fn device(headers: &HeaderMap) -> String {
    let auth = headers.get("Authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let id = auth.split_once("DeviceId=\"").and_then(|(_, rest)| rest.split_once('"'));
    id.map(|(id, _)| id.to_owned()).unwrap_or_default()
}

async fn time() -> Json<Value> {
    let now = iso(Utc::now());
    Json(json!({ "RequestReceptionTime": now, "ResponseTransmissionTime": now }))
}

async fn list(Shared(s): Shared<State>) -> Json<Value> {
    Json(s.groups_do(|all| all.iter().map(Group::info).collect()))
}

async fn does(Shared(s): Shared<State>, Path(what): Path<String>, headers: HeaderMap, body: String) -> Response {
    let (device, body) = (device(&headers), serde_json::from_str::<Value>(&body).unwrap_or_default());
    let name = s.name_of(&device);
    match what.as_str() {
        "New" => {
            let title = body["GroupName"].as_str().unwrap_or_default().to_owned();
            let now = Utc::now();
            return s.groups_do(|all| {
                all.iter_mut().for_each(|g| g.leaves(&s, &device));
                all.push(Group { id: s.new_id(), name: title, is: Is::Idle, people: Vec::new(), queue: Vec::new(), at: 0, queue_at: now, place: 0, since: now, updated: now, hurried: false });
                let made = all.last_mut().expect("just made");
                made.joins(&s, &device, name);
                Json(made.info()).into_response()
            });
        }
        "Join" => s.groups_do(|all| {
            let wanted = crate::plain(body["GroupId"].as_str().unwrap_or_default());
            all.iter_mut().filter(|g| crate::plain(&g.id) != wanted).for_each(|g| g.leaves(&s, &device));
            match all.iter_mut().find(|g| crate::plain(&g.id) == wanted) {
                Some(g) => g.joins(&s, &device, name),
                None => s.push_to(&device, &update(&wanted, "GroupDoesNotExist", json!(""))),
            }
        }),
        "Leave" => s.groups_do(|all| all.iter_mut().for_each(|g| g.leaves(&s, &device))),
        _ => s.groups_do(|all| match all.iter_mut().find(|g| g.people.iter().any(|p| p.device == device)) {
            Some(g) => g.asks(&s, &device, &what, &body),
            None => s.push_to(&device, &update(&dashed(0), "NotInGroup", json!(""))),
        }),
    }
    StatusCode::NO_CONTENT.into_response()
}

pub(crate) fn routes() -> Router<State> {
    Router::new().route("/GetUtcTime", get(time)).route("/SyncPlay/List", get(list)).route("/SyncPlay/{what}", post(does))
}
