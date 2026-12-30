//! Live TV, only on a server that asks for it ([`Fake::live_tv`], `FAKE_MORE=1` for the binary):
//! 30 channels, on each a programme every half hour for a day from the last full hour on, recordings that
//! are episodes and films, and timers. Every list comes in the parts the client asks for, so a
//! rule on `/LiveTv/Programs?startIndex=100` lets only the second part fail.

use std::collections::HashMap;

use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration, SecondsFormat, Timelike, Utc};
use serde_json::{Value, json};

use crate::more::HASH;
use crate::script::lock;
use crate::{Fake, SERVER_ID, State, episode, id, library, movie, page, plain};

const CHANNEL: u32 = 7000;
const CHANNELS: u32 = 30;
/// Programme `s` of channel `c` is `PROGRAM + c * SLOTS + s`.
const PROGRAM: u32 = 10_000;
const SLOTS: u32 = 48;
const RECORDING: u32 = 7900;
const TIMER: u32 = 7950;
const SERIES_TIMER: u32 = 7980;
/// What a programme is, by its number: name, episode title, the flags that are set.
const SHOWS: [(&str, Option<&str>, &[&str]); 5] = [
    ("Harbour Street", Some("The Storm"), &["IsSeries"]),
    ("The Long Film", None, &["IsMovie"]),
    ("City Football", None, &["IsSports"]),
    ("Kids Club", Some("The Kite"), &["IsKids", "IsSeries"]),
    ("Evening News", None, &["IsNews"]),
];

/// Since when the server has Live TV: the plan does not move while a test runs.
#[derive(Default)]
struct Plan(std::sync::Mutex<Option<DateTime<Utc>>>);

impl Fake {
    /// Adds the library "Live TV" with everything in it, and the right to use it.
    pub fn live_tv(&self) {
        let now = Utc::now();
        *lock(&self.state.area::<Plan>().0) = now.with_minute(0).and_then(|t| t.with_second(0)).and_then(|t| t.with_nanosecond(0));
        let mut view = library(12, "Live TV", "livetv");
        view["Type"] = "UserView".into();
        let mut items: Vec<Value> = (1..=CHANNELS).map(channel).collect();
        items.extend(recordings(now));
        self.state.add(items, vec![view]);
    }
}

fn channel(n: u32) -> Value {
    json!({ "Name": format!("Channel {n}"), "Id": id(CHANNEL + n), "ServerId": SERVER_ID, "Type": "TvChannel", "MediaType": "Video", "ChannelType": "TV", "Number": n.to_string(),
            "ChannelNumber": n.to_string(), "ImageTags": { "Primary": "p1" }, "PrimaryImageAspectRatio": 1.0, "UserData": { "IsFavorite": n == 2 } })
}

fn text(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn program(from: DateTime<Utc>, c: u32, slot: u32) -> Value {
    let (name, title, flags) = SHOWS[((c + slot) % SHOWS.len() as u32) as usize];
    let start = from + Duration::minutes(30 * slot as i64);
    let mut p = json!({
        "Name": name, "Id": id(PROGRAM + c * SLOTS + slot), "ServerId": SERVER_ID, "Type": "Program", "MediaType": "Video", "IsFolder": false,
        "ChannelId": id(CHANNEL + c), "ChannelName": format!("Channel {c}"), "ChannelNumber": c.to_string(), "ChannelPrimaryImageTag": "p1",
        "StartDate": text(start), "EndDate": text(start + Duration::minutes(30)), "RunTimeTicks": 18_000_000_000i64,
        "Overview": format!("{name}, a sample programme."), "ImageTags": { "Primary": "p1" }, "PrimaryImageAspectRatio": 1.7777777777777777, "UserData": {}
    });
    if let Some(t) = title {
        p["EpisodeTitle"] = t.into();
    }
    for f in flags {
        p[*f] = true.into();
    }
    p
}

/// Four episodes (the first is watched, the others not) and a film.
fn recordings(now: DateTime<Utc>) -> Vec<Value> {
    let mut out: Vec<Value> = (1..=4)
        .map(|n| {
            let mut e = episode(RECORDING + n, 205, "Harbour Street", 3, n as i32, 0.0);
            e["Name"] = format!("Secret recording {n}").into();
            e["Overview"] = format!("Secret plot of recording {n}.").into();
            e["ImageTags"] = json!({ "Primary": "own" });
            e["ImageBlurHashes"] = json!({ "Primary": { "own": HASH } });
            e["UserData"]["Played"] = (n == 1).into();
            e
        })
        .collect();
    out.push(movie(RECORDING + 5, "Recorded Film", 2020, 0.0));
    for (n, r) in out.iter_mut().enumerate() {
        let start = now - Duration::hours(30 + n as i64);
        r["StartDate"] = text(start).into();
        r["EndDate"] = text(start + Duration::minutes(45)).into();
        r["ChannelId"] = id(CHANNEL + 1).into();
        r["ChannelName"] = "Channel 1".into();
        // What tells it from the rest of the library.
        r["Recording"] = true.into();
    }
    out
}

fn on(q: &HashMap<String, String>, key: &str) -> Option<bool> {
    q.get(key).and_then(|v| v.parse().ok())
}

fn time(q: &HashMap<String, String>, key: &str) -> Option<DateTime<Utc>> {
    q.get(key).and_then(|v| DateTime::parse_from_rfc3339(v).ok()).map(|t| t.with_timezone(&Utc))
}

impl State {
    fn plan(&self) -> Option<DateTime<Utc>> {
        *lock(&self.area::<Plan>().0)
    }

    pub(crate) fn has_live_tv(&self) -> bool {
        self.plan().is_some()
    }

    /// All programmes, by their start.
    fn programs(&self) -> Vec<Value> {
        let Some(from) = self.plan() else { return Vec::new() };
        (0..SLOTS).flat_map(|slot| (1..=CHANNELS).map(move |c| program(from, c, slot))).collect()
    }

    /// A programme by its id: they are not in the library.
    pub(crate) fn program(&self, id: &str) -> Option<Value> {
        let n = crate::number(id).checked_sub(PROGRAM)?;
        let (c, slot) = (n / SLOTS, n % SLOTS);
        self.plan().filter(|_| (1..=CHANNELS).contains(&c)).map(|from| program(from, c, slot))
    }

    fn list(&self, q: &HashMap<String, String>) -> Vec<Value> {
        let now = Utc::now();
        let channels: Option<Vec<String>> = q.get("channelIds").map(|c| c.split(',').map(plain).collect());
        let (least_end, most_start) = (time(q, "minEndDate"), time(q, "maxStartDate"));
        let at = |p: &Value, key: &str| DateTime::parse_from_rfc3339(p[key].as_str().unwrap_or_default()).map(|t| t.with_timezone(&Utc)).unwrap_or(now);
        let flags = [("isMovie", "IsMovie"), ("isSeries", "IsSeries"), ("isSports", "IsSports"), ("isKids", "IsKids"), ("isNews", "IsNews")];
        let fits = |p: &Value| {
            let (start, end) = (at(p, "StartDate"), at(p, "EndDate"));
            on(q, "hasAired").is_none_or(|aired| (end < now) == aired)
                && on(q, "isAiring").is_none_or(|airing| (start <= now && end > now) == airing)
                && flags.iter().all(|(asked, field)| on(q, asked).is_none_or(|want| (p[*field] == true) == want))
                && channels.as_ref().is_none_or(|c| c.iter().any(|c| p["ChannelId"] == c.as_str()))
                && least_end.is_none_or(|t| end >= t)
                && most_start.is_none_or(|t| start <= t)
        };
        self.programs().into_iter().filter(fits).collect()
    }

    fn timers(&self) -> Vec<Value> {
        let now = Utc::now();
        let next = self.list(&HashMap::from([("isSeries".to_owned(), "true".to_owned()), ("hasAired".to_owned(), "false".to_owned())]));
        let next = next.into_iter().filter(|p| DateTime::parse_from_rfc3339(p["StartDate"].as_str().unwrap_or_default()).is_ok_and(|t| t > now));
        next.take(3)
            .enumerate()
            .map(|(n, p)| {
                json!({ "Id": id(TIMER + n as u32), "ServerId": SERVER_ID, "Type": "Timer", "Name": p["Name"], "ProgramId": p["Id"], "ChannelId": p["ChannelId"], "ChannelName": p["ChannelName"],
                        "ChannelPrimaryImageTag": "p1", "StartDate": p["StartDate"], "EndDate": p["EndDate"], "Status": "New", "ProgramInfo": p,
                        "PrePaddingSeconds": 0, "PostPaddingSeconds": 0 })
            })
            .collect()
    }

    fn series_timers(&self) -> Vec<Value> {
        vec![json!({ "Id": id(SERIES_TIMER), "ServerId": SERVER_ID, "Type": "SeriesTimer", "Name": "Harbour Street", "ChannelId": id(CHANNEL + 1), "ChannelName": "Channel 1",
                     "RecordAnyTime": true, "RecordAnyChannel": false, "RecordNewOnly": true, "Days": [], "KeepUpTo": 0, "StartDate": text(Utc::now()), "EndDate": text(Utc::now()) })]
    }
}

type Q = Query<HashMap<String, String>>;

fn found(v: Option<Value>) -> Response {
    v.map_or(StatusCode::NOT_FOUND.into_response(), |v| Json(v).into_response())
}

async fn channels(Shared(s): Shared<State>, Query(q): Q) -> Json<Value> {
    let now = s.list(&HashMap::from([("isAiring".to_owned(), "true".to_owned())]));
    let mut list: Vec<Value> = s.with_data(s.base().into_iter().filter(|i| i["Type"] == "TvChannel").collect());
    list.retain(|c| on(&q, "isFavorite").is_none_or(|f| (c["UserData"]["IsFavorite"] == true) == f));
    if on(&q, "addCurrentProgram") != Some(false) {
        for c in &mut list {
            c["CurrentProgram"] = now.iter().find(|p| p["ChannelId"] == c["Id"]).cloned().unwrap_or_default();
        }
    }
    page(list, &q)
}

async fn recorded(Shared(s): Shared<State>, Query(q): Q) -> Json<Value> {
    // Nothing is being recorded.
    let list = if on(&q, "isInProgress") == Some(true) { Vec::new() } else { s.items().into_iter().filter(|i| i["Recording"] == true).collect() };
    page(list, &q)
}

pub(crate) fn routes() -> Router<State> {
    Router::new()
        .route("/LiveTv/Info", get(|Shared(s): Shared<State>| async move { Json(json!({ "Services": [], "IsEnabled": s.has_live_tv(), "EnabledUsers": [crate::USER_ID] })) }))
        .route("/LiveTv/GuideInfo", get(|Shared(s): Shared<State>| async move {
            let from = s.plan().unwrap_or_else(Utc::now);
            Json(json!({ "StartDate": text(from), "EndDate": text(from + Duration::days(2)) }))
        }))
        .route("/LiveTv/Channels", get(channels))
        .route("/LiveTv/Channels/{id}", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { found(s.item(&id)) }))
        .route("/LiveTv/Programs", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.list(&q), &q) }))
        .route("/LiveTv/Programs/Recommended", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.list(&q), &q) }))
        .route("/LiveTv/Programs/{id}", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { found(s.program(&id)) }))
        .route("/LiveTv/Recordings", get(recorded))
        .route("/LiveTv/Recordings/Folders", get(|| async { crate::qr(vec![]) }))
        .route("/LiveTv/Timers", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(if on(&q, "isActive") == Some(true) { vec![] } else { s.timers() }, &q) }))
        .route("/LiveTv/Timers/Defaults", get(|| async { Json(json!({ "PrePaddingSeconds": 0, "PostPaddingSeconds": 0, "RecordAnyTime": true, "Days": [] })) }))
        .route("/LiveTv/Timers/{id}", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { found(s.timers().into_iter().find(|t| t["Id"] == plain(&id).as_str())) }))
        .route("/LiveTv/SeriesTimers", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.series_timers(), &q) }))
        .route("/LiveTv/SeriesTimers/{id}", get(|Shared(s): Shared<State>, Path(id): Path<String>| async move { found(s.series_timers().into_iter().find(|t| t["Id"] == plain(&id).as_str())) }))
}
