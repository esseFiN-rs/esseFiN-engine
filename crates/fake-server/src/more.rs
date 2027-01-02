//! More than the two small libraries, only on a server that asks for it ([`Fake::more`],
//! `FAKE_MORE=1` for the binary): a series with 200 episodes that have titles, descriptions and
//! pictures of their own, a playlist, a collection, a person, genres, "Upcoming" and suggestions.
//! Live TV is in `livetv.rs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State as Shared};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};

use crate::script::lock;
use crate::{Fake, browse, SERVER_ID, State, base_items, episode, id, image_tags, library, media_source, page, plain, qr, season, series};

pub(crate) const LONG_SERIES: u32 = 202;
/// The first episode is 5001.
const LONG: u32 = 5000;
const SECOND_SEASON: u32 = 5900;
const PLAYLIST: u32 = 6001;
const COLLECTION: u32 = 6002;
const PERSON: u32 = 9001;
const GENRES: [(u32, &str); 2] = [(9201, "Drama"), (9202, "Science Fiction")];
/// A blurhash, as the server sends one with every picture.
pub(crate) const HASH: &str = "LEHV6nWB2yk8pyo0adR*.7kCMdnj";

#[derive(Default)]
pub(crate) struct Extra {
    items: Mutex<Vec<Value>>,
    views: Mutex<Vec<Value>>,
    file: Mutex<Option<PathBuf>>,
}

impl Fake {
    /// Adds everything of this file, with `episodes` in the long season.
    pub fn more(&self, episodes: u32) {
        let mut items = long_series(episodes);
        items.push(json!({ "Name": "Evening list", "Id": id(PLAYLIST), "ServerId": SERVER_ID, "Type": "Playlist", "MediaType": "Video", "IsFolder": true, "CanDelete": true,
                           "ImageTags": image_tags(), "Overview": "A sample playlist.", "ChildCount": 5, "UserData": {} }));
        items.push(json!({ "Name": "Colour Collection", "Id": id(COLLECTION), "ServerId": SERVER_ID, "Type": "BoxSet", "IsFolder": true, "ImageTags": image_tags(),
                           "PrimaryImageAspectRatio": 0.6666666666666666, "Overview": "A sample collection.", "UserData": {} }));
        items.push(json!({ "Name": "Alex Actor", "Id": id(PERSON), "ServerId": SERVER_ID, "Type": "Person", "ImageTags": image_tags(), "Overview": "A sample person.",
                           "PremiereDate": "1980-04-01T00:00:00Z", "UserData": {} }));
        items.extend(GENRES.map(|(n, name)| json!({ "Name": name, "Id": id(n), "ServerId": SERVER_ID, "Type": "Genre", "ImageTags": {}, "UserData": {} })));
        self.state.add(items, vec![library(13, "Playlists", "playlists"), library(14, "Collections", "boxsets")]);
    }

    /// The video that is sent for every item (`FAKE_FILE`). Without one there is only the test
    /// picture that mpv makes itself, and nothing to download.
    pub fn file(&self, path: impl Into<PathBuf>) {
        *lock(&self.state.area::<Extra>().file) = Some(path.into());
    }
}

/// Watched: the first three. Favourite: the fifth. The sixth has two versions.
fn long_series(episodes: u32) -> Vec<Value> {
    let mut out = vec![series(LONG_SERIES, "Long Road"), season(LONG_SERIES)];
    let mut second = season(LONG_SERIES);
    second["Name"] = "Season 2".into();
    second["Id"] = id(LONG_SERIES * 10 + 2).into();
    second["IndexNumber"] = 2.into();
    out.push(second);
    let one = |n: u32, season: i32, ep: u32| {
        let mut e = episode(n, LONG_SERIES, "Long Road", season, ep as i32, if ep == 4 && season == 1 { 40.0 } else { 0.0 });
        e["Name"] = format!("Secret title {season}x{ep}").into();
        e["Overview"] = format!("Secret plot of episode {ep}.").into();
        e["Chapters"] = json!([{ "StartPositionTicks": 0, "Name": format!("Secret chapter {ep}") }, { "StartPositionTicks": 900_000_000, "Name": "Secret middle" }]);
        e["ImageTags"] = json!({ "Primary": "own" });
        e["ImageBlurHashes"] = json!({ "Primary": { "own": HASH, "p1": HASH } });
        e["CanDelete"] = true.into();
        e["CanDownload"] = true.into();
        e["PremiereDate"] = "2026-01-10T00:00:00Z".into();
        if season == 1 {
            e["UserData"]["Played"] = (ep <= 3).into();
            e["UserData"]["IsFavorite"] = (ep == 5).into();
        }
        if ep == 6 && season == 1 {
            let mut other = media_source(n);
            other["Id"] = id(n + 100_000).into();
            other["Name"] = format!("Long Road - S01E06 - Secret title 1x{ep} - 720p").into();
            e["MediaSources"][0]["Name"] = format!("Long Road - S01E06 - Secret title 1x{ep} - 1080p").into();
            e["MediaSources"].as_array_mut().expect("a list").push(other);
            e["MediaSourceCount"] = 2.into();
        }
        e
    };
    out.extend((1..=episodes).map(|ep| one(LONG + ep, 1, ep)));
    out.extend((1..=3).map(|ep| one(SECOND_SEASON + ep, 2, ep)));
    out
}

impl State {
    pub(crate) fn add(&self, items: Vec<Value>, views: Vec<Value>) {
        let extra = self.area::<Extra>();
        // Asked for twice: once is enough.
        let mut have = lock(&extra.items);
        have.retain(|i| !items.iter().any(|n| n["Id"] == i["Id"]));
        have.extend(items);
        let mut have = lock(&extra.views);
        have.retain(|i| !views.iter().any(|n| n["Id"] == i["Id"]));
        have.extend(views);
    }

    /// All items with the user data they start with.
    pub(crate) fn base(&self) -> Vec<Value> {
        let mut all = base_items();
        all.extend(lock(&self.area::<Extra>().items).iter().cloned());
        all
    }

    pub(crate) fn extra(&self, id: &str) -> Option<Value> {
        let id = plain(id);
        let extra = self.area::<Extra>();
        lock(&extra.items).iter().chain(lock(&extra.views).iter()).find(|i| i["Id"] == id.as_str()).cloned()
    }

    /// All libraries, in the order of the server.
    pub(crate) fn views(&self) -> Vec<Value> {
        let mut views = vec![crate::library(10, "Movies", "movies"), crate::library(11, "Shows", "tvshows")];
        views.extend(lock(&self.area::<Extra>().views).iter().cloned());
        views
    }

    /// What is in a playlist or a collection; None for another item.
    pub(crate) fn members(&self, folder: &str) -> Option<Vec<Value>> {
        let ids: &[u32] = match crate::number(folder) {
            PLAYLIST => &[LONG + 2, LONG + 4, LONG + 7, 100, SECOND_SEASON + 1],
            COLLECTION => &[101, 103, LONG_SERIES],
            _ => &[],
        };
        self.extra(folder).filter(|i| matches!(i["Type"].as_str(), Some("Playlist" | "BoxSet")))?;
        let mut all: Vec<String> = ids.iter().map(|n| id(*n)).collect();
        all.extend(self.added_to(folder).into_iter().filter(|new| !ids.iter().any(|n| id(*n) == *new)));
        Some(all.iter().filter_map(|i| self.item(i)).enumerate().map(|(i, mut v)| {
            v["PlaylistItemId"] = format!("entry{i}").into();
            v
        }).collect())
    }
}

type Q = Query<HashMap<String, String>>;

fn kinds(q: &HashMap<String, String>) -> Vec<&str> {
    q.get("includeItemTypes").map(|t| t.split(',').collect()).unwrap_or_default()
}

/// A part of the file, as mpv and the downloads ask for it.
async fn file(Shared(s): Shared<State>, headers: HeaderMap) -> Response {
    let Some(path) = lock(&s.area::<Extra>().file).clone() else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(all) = std::fs::read(path) else { return StatusCode::NOT_FOUND.into_response() };
    let range = headers.get(header::RANGE).and_then(|r| r.to_str().ok()).and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
        let (a, b) = r.split_once('-')?;
        let end = b.parse::<usize>().map_or(all.len(), |b| (b + 1).min(all.len()));
        Some((a.parse::<usize>().ok()?, end))
    });
    let kind = [(header::CONTENT_TYPE, "video/x-matroska".to_owned()), (header::ACCEPT_RANGES, "bytes".to_owned()), (header::ETAG, format!("\"{}\"", all.len()))];
    match range {
        None => (kind, all).into_response(),
        Some((a, b)) if a < b => (StatusCode::PARTIAL_CONTENT, kind, [(header::CONTENT_RANGE, format!("bytes {a}-{}/{}", b - 1, all.len()))], all[a..b].to_vec()).into_response(),
        Some(_) => (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{}", all.len()))]).into_response(),
    }
}

/// Unwatched episodes with a day in this week; what has no pictures of its own comes too.
async fn upcoming(Shared(s): Shared<State>, Query(q): Q) -> Json<Value> {
    let today = chrono::Utc::now();
    let items = s.items().into_iter().filter(|i| i["Type"] == "Episode" && i["UserData"]["Played"] != true && i["PremiereDate"].is_string());
    let items = items.enumerate().map(|(n, mut i)| {
        i["PremiereDate"] = (today + chrono::Duration::days(n as i64 / 12)).to_rfc3339().into();
        i
    });
    page(items.collect(), &q)
}

async fn recommendations(Shared(s): Shared<State>) -> Json<Value> {
    let movies: Vec<Value> = s.items().into_iter().filter(|i| i["Type"] == "Movie").collect();
    Json(json!([
        { "Items": movies[..5], "RecommendationType": "SimilarToRecentlyPlayed", "BaselineItemName": "Aurora", "CategoryId": id(9301) },
        { "Items": movies[5..], "RecommendationType": "HasActorFromRecentlyPlayed", "BaselineItemName": "Alex Actor", "CategoryId": id(9302) }
    ]))
}

pub(crate) fn routes() -> Router<State> {
    let empty = || get(|| async { qr(vec![]) });
    Router::new()
        .route("/Items/{id}/Download", get(file))
        .route("/Items/{id}/File", get(file))
        .route("/Videos/{id}/{stream}", get(file))
        .route("/Playlists/{id}/Items", get(|Shared(s): Shared<State>, Path(list): Path<String>, Query(q): Q| async move {
            match s.members(&list) {
                Some(items) => page(items, &q).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }).post(crate::adding::to_playlist))
        .route("/Shows/Upcoming", get(upcoming))
        .route("/Movies/Recommendations", get(recommendations))
        .route("/Items/Suggestions", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.items().into_iter().filter(|i| i["Type"] == "Movie").collect(), &q) }))
        .route("/Genres", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.base().into_iter().filter(|i| i["Type"] == "Genre" && browse::fits(i, &q)).collect(), &q) }))
        .route("/Genres/{name}", get(|Shared(s): Shared<State>, Path(name): Path<String>| async move { named(&s, "Genre", &name) }))
        .route("/Persons", get(|Shared(s): Shared<State>, Query(q): Q| async move { page(s.base().into_iter().filter(|i| i["Type"] == "Person" && browse::fits(i, &q)).collect(), &q) }))
        .route("/Persons/{name}", get(|Shared(s): Shared<State>, Path(name): Path<String>| async move { named(&s, "Person", &name) }))
        .route("/Studios", get(|Query(q): Q| async move { page(vec![json!({ "Name": "Sample Studios", "Id": id(9100), "ServerId": SERVER_ID, "Type": "Studio", "ImageTags": {}, "UserData": {} })], &q) }))
        .route("/Items/Filters", get(|| async { Json(json!({ "Genres": ["Drama"], "Tags": [], "OfficialRatings": ["PG-13"], "Years": [2010] })) }))
        .route("/Items/Filters2", get(|| async { Json(json!({ "Genres": GENRES.map(|(n, name)| json!({ "Name": name, "Id": id(n) })), "Tags": [] })) }))
        .route("/Items/{id}/ThemeMedia", get(|| async {
            let none = json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0, "OwnerId": id(0) });
            Json(json!({ "ThemeVideosResult": none, "ThemeSongsResult": none, "SoundtrackSongsResult": none }))
        }))
        .route("/Items/{id}/SpecialFeatures", get(|Shared(s): Shared<State>, Path(film): Path<String>| async move { s.extras(&film) }))
        .route("/Items/{id}/LocalTrailers", get(|Shared(s): Shared<State>, Path(film): Path<String>| async move { s.trailers(&film) }))
        .route("/Items/{id}/Collections", get(|Shared(s): Shared<State>, Path(film): Path<String>| async move { s.collections_of(&film) }))
        .route("/Videos/{id}/AdditionalParts", get(|Shared(s): Shared<State>, Path(film): Path<String>| async move { s.parts(&film) }))
        .route("/MediaSegments/{id}", empty())
        // So many zeros: how fast the connection is.
        .route("/Playback/BitrateTest", get(|Query(q): Q| async move { vec![0u8; q.get("Size").and_then(|s| s.parse().ok()).unwrap_or(0).min(20_000_000)] }))
        .route("/Users", get(|Shared(s): Shared<State>| async move { Json(json!([s.user(crate::USER_ID), s.user(&id(2))])) }))
}

fn named(s: &State, kind: &str, name: &str) -> Response {
    let found = s.base().into_iter().find(|i| i["Type"] == kind && i["Name"] == name);
    found.map_or(StatusCode::NOT_FOUND.into_response(), |i| Json(i).into_response())
}

/// `/Items`: what the parent, the kinds and the marks leave.
pub(crate) async fn items(Shared(s): Shared<State>, Query(q): Q) -> Json<Value> {
    let types = kinds(&q);
    let list = |key: &str| -> Vec<String> { q.get(key).map(|s| s.split(',').map(plain).collect()).unwrap_or_default() };
    let (ids, people, genres) = (list("ids"), list("personIds"), list("genreIds"));
    let parent = q.get("parentId").map(|p| plain(p));
    let has = |key: &str, filter: &str| q.get(key).is_some_and(|v| v == "true") || q.get("filters").is_some_and(|f| f.split(',').any(|x| x == filter));
    let favorite = has("isFavorite", "IsFavorite");
    let (watched, unwatched) = (has("isPlayed", "IsPlayed"), has("isUnplayed", "IsUnplayed") || q.get("isPlayed").is_some_and(|v| v == "false"));
    let kind = parent.as_deref().and_then(|p| s.base_item(p)).map(|i| i["Type"].as_str().unwrap_or_default().to_owned());
    let all = match parent.as_deref().and_then(|p| s.members(p)) {
        Some(members) => members,
        None => s.items(),
    };
    let fits = |i: &Value| {
        let kind_of = i["Type"].as_str().unwrap_or_default();
        let folder = match parent.as_deref() {
            other if browse::in_many(i, other).is_some() => browse::in_many(i, other) == Some(true),
            Some(p) if p == id(10) => kind_of == "Movie",
            // The episodes are below the series: only for those who ask for them.
            Some(p) if p == id(11) => kind_of == "Series" || kind_of == "Episode" && types.contains(&"Episode"),
            Some(p) if p == id(13) => kind_of == "Playlist",
            Some(p) if p == id(14) => kind_of == "BoxSet",
            Some(p) if matches!(kind.as_deref(), Some("Series" | "Season")) => i["SeasonId"] == p || i["SeriesId"] == p,
            _ => true,
        };
        // A search over everything has what is in the libraries, and no recordings.
        let known = !ids.is_empty() || parent.as_ref().is_some_and(|p| *p == id(13)) || i["Recording"] != true && (types.contains(&kind_of) || matches!(kind_of, "Movie" | "Series" | "Episode"));
        folder
            && known
            && (types.is_empty() || types.contains(&kind_of))
            && (ids.is_empty() || ids.iter().any(|x| i["Id"] == x.as_str()))
            && (people.is_empty() || kind_of == "Movie" && people.iter().any(|p| *p == id(PERSON)))
            && (genres.is_empty() || kind_of == "Movie")
            && (!favorite || i["UserData"]["IsFavorite"] == true)
            && (!watched || i["UserData"]["Played"] == true)
            && (!unwatched || i["UserData"]["Played"] != true)
            && browse::fits(i, &q)
    };
    page(s.sorted(all.into_iter().filter(fits).collect(), &q), &q)
}

/// `/Shows/{id}/Episodes`: of one season if it is named, from one episode on, in parts.
pub(crate) async fn episodes(Shared(s): Shared<State>, Path(show): Path<String>, Query(q): Q) -> Json<Value> {
    let (show, of_season) = (plain(&show), q.get("seasonId").map(|x| plain(x)));
    let number = q.get("season").and_then(|n| n.parse::<i64>().ok());
    let mut list: Vec<Value> = s.items().into_iter().filter(|i| i["Type"] == "Episode" && i["SeriesId"] == show.as_str()).collect();
    list.retain(|i| of_season.as_deref().is_none_or(|x| i["SeasonId"] == x) && number.is_none_or(|n| i["ParentIndexNumber"] == n));
    if let Some(first) = q.get("startItemId").map(|x| plain(x)) {
        list = list.into_iter().skip_while(|i| i["Id"] != first.as_str()).collect();
    }
    page(list, &q)
}
