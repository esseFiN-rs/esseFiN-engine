//! A minimal fake Jellyfin server for UI development and end-to-end tests (library + binary).
//!
//! `cargo run -p fake-server -- [port]` (default 8097). Sign in as `demo` with an empty password.
//! Serves libraries, home rows, item details, generated poster images, PlaybackInfo pointing at an
//! mpv `lavfi` test source, and accepts the websocket and every report/POST.
//!
//! In tests, [`start`] gives a [`Fake`]: rules make single requests slow, fail or hang, `seen`
//! lists every request, `push` sends a message over the web socket. Positions, watched and
//! favourite marks are kept in memory (`data.rs`), and episodes can get Japanese subtitles
//! (`study.rs`). What a user sets is kept too (`settings.rs`). Each area has a file with its routes.
//! [`Fake::more`] and [`Fake::live_tv`] add a long season, a playlist and other things, and Live TV.
//!
//! The binary takes the same orders over HTTP (`control.rs`), for tests of the running app.

mod control;
mod data;
mod livetv;
mod more;
mod script;
mod settings;
mod study;
mod subs;

use std::collections::HashMap;
use std::net::SocketAddr;

use axum::extract::{Path, Query, State as Shared};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

pub use script::{Answer, Fake, Rule, Seen, State};
pub use study::Track;

pub const SERVER_ID: &str = "f00dfeedf00dfeedf00dfeedf00dfeed";
pub const USER_ID: &str = "00000000000000000000000000000001";
pub const TOKEN: &str = "faketoken";

fn id(n: u32) -> String {
    format!("{n:032x}")
}

fn image_tags() -> Value {
    json!({ "Primary": "p1", "Thumb": "t1", "Logo": "l1" })
}

fn movie(n: u32, name: &str, year: i32, played_pct: f64) -> Value {
    json!({
        "Name": name, "Id": id(n), "ServerId": SERVER_ID, "Type": "Movie", "MediaType": "Video", "IsFolder": false,
        "ProductionYear": year, "RunTimeTicks": 6_600_000_000i64 + n as i64 * 600_000_000,
        "OfficialRating": "PG-13", "CommunityRating": 7.1 + (n % 3) as f64 / 10.0, "CriticRating": 60 + (n % 30),
        "Overview": format!("{name} is a sample movie served by the fake Jellyfin server. It exists to exercise the native client's layouts, cards, details pages and playback."),
        "Genres": ["Drama", "Science Fiction"], "Taglines": ["A sample tagline."],
        "PrimaryImageAspectRatio": 0.6666666666666666, "ImageTags": image_tags(), "BackdropImageTags": ["b1"],
        "UserData": { "Played": played_pct >= 100.0, "PlayedPercentage": played_pct, "IsFavorite": n % 4 == 0,
                      "PlaybackPositionTicks": (played_pct / 100.0 * 6_600_000_000.0) as i64 },
        "CanDelete": true, "CanDownload": true, "HasSubtitles": true, "LocalTrailerCount": 0,
        "People": [
            { "Name": "Alex Actor", "Id": id(9001), "Role": "Lead", "Type": "Actor" },
            { "Name": "Dana Director", "Id": id(9002), "Type": "Director" }
        ],
        "Studios": [{ "Name": "Sample Studios", "Id": id(9100) }],
        "Chapters": [
            { "StartPositionTicks": 0, "Name": "Opening" },
            { "StartPositionTicks": 1_200_000_000i64, "Name": "Act One" },
            { "StartPositionTicks": 3_000_000_000i64, "Name": "Act Two" }
        ],
        "MediaSources": [media_source(n)],
        "MediaSourceCount": 1
    })
}

fn media_source(n: u32) -> Value {
    json!({
        "Id": id(n), "Protocol": "Http", "IsRemote": true, "Name": "1080p",
        "Path": "av://lavfi:testsrc2=size=1920x1080:rate=24[out0];sine=frequency=330[out1]",
        "Container": "mkv", "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true,
        "RunTimeTicks": 6_600_000_000i64, "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": -1,
        "MediaStreams": [
            { "Index": 0, "Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "DisplayTitle": "1080p H264 SDR", "IsExternal": false },
            { "Index": 1, "Type": "Audio", "Codec": "aac", "Channels": 2, "Language": "eng", "DisplayTitle": "English - AAC - Stereo", "IsDefault": true, "IsExternal": false },
            { "Index": 2, "Type": "Subtitle", "Codec": "srt", "Language": "eng", "DisplayTitle": "English - SRT", "IsExternal": false }
        ]
    })
}

fn series(n: u32, name: &str) -> Value {
    json!({
        "Name": name, "Id": id(n), "ServerId": SERVER_ID, "Type": "Series", "IsFolder": true, "ProductionYear": 2021,
        "Status": "Continuing", "Overview": format!("{name} is a sample series."), "PrimaryImageAspectRatio": 0.6666666666666666,
        "ImageTags": image_tags(), "BackdropImageTags": ["b1"], "OfficialRating": "TV-14", "CommunityRating": 8.2,
        "UserData": { "UnplayedItemCount": 5, "PlayedPercentage": 20.0, "IsFavorite": false }, "ChildCount": 2
    })
}

fn episode(n: u32, series_n: u32, series_name: &str, season: i32, ep: i32, pct: f64) -> Value {
    json!({
        "Name": format!("Episode {ep}"), "Id": id(n), "ServerId": SERVER_ID, "Type": "Episode", "MediaType": "Video",
        "SeriesName": series_name, "SeriesId": id(series_n), "SeasonId": id(series_n * 10 + season as u32), "SeasonName": format!("Season {season}"),
        "IndexNumber": ep, "ParentIndexNumber": season, "RunTimeTicks": 2_700_000_000i64,
        "PrimaryImageAspectRatio": 1.7777777777777777, "ImageTags": image_tags(), "ParentBackdropImageTags": ["b1"], "ParentBackdropItemId": id(series_n),
        "SeriesPrimaryImageTag": "p1", "Overview": "A sample episode.",
        "UserData": { "PlayedPercentage": pct, "Played": false, "PlaybackPositionTicks": (pct / 100.0 * 2_700_000_000.0) as i64 },
        "MediaSources": [media_source(n)]
    })
}

fn season(series_n: u32) -> Value {
    json!({ "Name": "Season 1", "Id": id(series_n * 10 + 1), "ServerId": SERVER_ID, "Type": "Season", "IsFolder": true, "IndexNumber": 1, "SeriesId": id(series_n),
            "ImageTags": image_tags(), "PrimaryImageAspectRatio": 0.6666666666666666, "UserData": {} })
}

fn library(n: u32, name: &str, ct: &str) -> Value {
    json!({ "Name": name, "Id": id(n), "ServerId": SERVER_ID, "Type": "CollectionFolder", "CollectionType": ct, "IsFolder": true,
            "ImageTags": { "Primary": "p1" }, "PrimaryImageAspectRatio": 1.7777777777777777 })
}

fn movies() -> Vec<Value> {
    let names = ["Aurora", "Blue Horizon", "Cinder", "Driftwood", "Echo Valley", "Fathom", "Glass Garden", "Halcyon", "Ironwood", "Juniper"];
    names.iter().enumerate().map(|(i, n)| movie(100 + i as u32, n, 2010 + i as i32, [0.0, 35.0, 100.0, 0.0, 62.0][i % 5])).collect()
}

fn shows() -> Vec<Value> {
    vec![series(200, "Northern Lights"), series(201, "The Signal")]
}

/// Movies, series and episodes, with the user data they start with. [`State::items`] has those of now.
fn base_items() -> Vec<Value> {
    let mut v = movies();
    v.extend(shows());
    for s in 0..2u32 {
        for e in 1..=6 {
            v.push(episode(300 + s * 10 + e as u32, 200 + s, if s == 0 { "Northern Lights" } else { "The Signal" }, 1, e, if e == 2 { 40.0 } else { 0.0 }));
        }
    }
    v
}

/// An id as the items write it.
fn plain(id: &str) -> String {
    id.replace('-', "").to_ascii_lowercase()
}

/// An id's number.
fn number(id: &str) -> u32 {
    u32::from_str_radix(plain(id).trim_start_matches('0'), 16).unwrap_or(0)
}

impl State {
    fn base_item(&self, id: &str) -> Option<Value> {
        let plain = plain(id);
        base_items()
            .into_iter()
            .chain([season(200), season(201), library(10, "Movies", "movies"), library(11, "Shows", "tvshows")])
            .find(|i| i["Id"] == plain.as_str())
            .or_else(|| self.extra(id))
    }
}

fn qr(items: Vec<Value>) -> Json<Value> {
    let n = items.len();
    Json(json!({ "Items": items, "TotalRecordCount": n, "StartIndex": 0 }))
}

/// The part of a list that was asked for, with the length of all of it.
fn page(items: Vec<Value>, q: &HashMap<String, String>) -> Json<Value> {
    let of = |key: &str| q.get(key).and_then(|v| v.parse::<usize>().ok());
    let (total, start) = (items.len(), of("startIndex").unwrap_or(0));
    let part: Vec<Value> = items.into_iter().skip(start).take(of("limit").unwrap_or(usize::MAX)).collect();
    Json(json!({ "Items": part, "TotalRecordCount": total, "StartIndex": start }))
}

async fn public_info(Shared(s): Shared<State>) -> Json<Value> {
    Json(json!({ "LocalAddress": format!("http://{}", s.addr()), "ServerName": "Fake Jellyfin", "Version": "10.11.0",
                 "ProductName": "Jellyfin Server", "Id": SERVER_ID, "StartupWizardCompleted": true }))
}

async fn auth(Shared(s): Shared<State>) -> Json<Value> {
    Json(json!({ "User": s.user(USER_ID), "AccessToken": TOKEN, "ServerId": SERVER_ID, "SessionInfo": {} }))
}

async fn item(Shared(s): Shared<State>, Path(id_): Path<String>) -> Response {
    match s.item(&id_) {
        Some(v) => Json(v).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn user_item(s: Shared<State>, Path((_u, id_)): Path<(String, String)>) -> Response {
    item(s, Path(id_)).await
}

async fn playback_info(Shared(s): Shared<State>, Path(id_): Path<String>) -> Json<Value> {
    // (An item with several versions has them all; a test may also play what is in no library.)
    let sources = s.base_item(&id_).map(|i| i["MediaSources"].clone()).filter(|m| m.is_array()).unwrap_or_else(|| json!([media_source(number(&id_))]));
    Json(s.with_tracks(json!({ "MediaSources": sources, "PlaySessionId": "fakeplaysession" })))
}

/// Deterministic coloured poster with a lighter band, so cards look distinct.
async fn image(Path((id_, kind)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>) -> Response {
    let h: u32 = id_.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let (w, ht) = match kind.as_str() {
        "Backdrop" | "Thumb" => (640u32, 360u32),
        "Logo" => (400, 120),
        _ => (300, 450),
    };
    let w = q.get("fillWidth").and_then(|v| v.parse().ok()).unwrap_or(w).clamp(16, 1920);
    let ht = q.get("fillHeight").and_then(|v| v.parse().ok()).unwrap_or(ht).clamp(16, 1080);
    let base = [(h % 200 + 30) as u8, ((h >> 8) % 200 + 30) as u8, ((h >> 16) % 200 + 30) as u8];
    let img = image::RgbaImage::from_fn(w, ht, |x, y| {
        let t = y as f32 / ht as f32;
        let band = ((x as f32 / w as f32) * 6.0).sin() * 0.1;
        let f = 0.6 + 0.4 * (1.0 - t) + band;
        if kind == "Logo" {
            let on = (x / 20 + y / 20) % 2 == 0;
            return image::Rgba([255, 255, 255, if on { 230 } else { 0 }]);
        }
        image::Rgba([(base[0] as f32 * f).min(255.0) as u8, (base[1] as f32 * f).min(255.0) as u8, (base[2] as f32 * f).min(255.0) as u8, 255])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok();
    ([(header::CONTENT_TYPE, "image/png")], out.into_inner()).into_response()
}

/// The pictures the providers have. The first one is on the server itself, as a plugin may do it.
async fn remote_images(Path(id_): Path<String>) -> Json<Value> {
    let image = |name: &str, url: String| json!({ "ProviderName": name, "Url": url, "Type": "Primary", "Width": 1000, "Height": 1500 });
    let own = image("Plugin", format!("http://127.0.0.1/Items/{id_}/Images/Primary?api_key={TOKEN}"));
    let images = vec![own, image("TheMovieDb", format!("https://image.tmdb.org/t/p/original/sample{}.jpg", number(&id_)))];
    Json(json!({ "Images": images, "TotalRecordCount": 2, "Providers": ["Plugin", "TheMovieDb"] }))
}

/// Up to the library.
fn ancestors(id_: &str) -> Value {
    let films = matches!(number(id_), 100..=199);
    json!([if films { library(10, "Movies", "movies") } else { library(11, "Shows", "tvshows") }])
}

async fn ok() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// The full fake server router.
fn router(state: State) -> Router {
    Router::new()
        .merge(data::routes())
        .merge(settings::routes())
        .merge(subs::routes())
        .merge(study::routes())
        .merge(more::routes())
        .merge(livetv::routes())
        .merge(control::routes())
        .route("/System/Info/Public", get(public_info))
        .route("/System/Info", get(|s: Shared<State>, headers: axum::http::HeaderMap| async move {
            let auth = headers.get("Authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            if auth.contains(&format!("Token=\"{TOKEN}\"")) { public_info(s).await.into_response() } else { StatusCode::UNAUTHORIZED.into_response() }
        }))
        .route("/System/Endpoint", get(|| async { Json(json!({ "IsLocal": true, "IsInNetwork": true })) }))
        .route("/web/config.json", get(|| async { Json(json!({ "menuLinks": [], "themes": [] })) }))
        .route("/Users/AuthenticateByName", post(auth))
        .route("/QuickConnect/Enabled", get(|| async { Json(json!(true)) }))
        .route("/Branding/Configuration", get(|| async {
            // FAKE_LOGIN_DISCLAIMER=<markdown>: override the login disclaimer (AUTH-107 review).
            let disclaimer = std::env::var("FAKE_LOGIN_DISCLAIMER").unwrap_or_else(|_| "This is a fake server for development.".into());
            Json(json!({ "LoginDisclaimer": disclaimer, "SplashscreenEnabled": false }))
        }))
        .route("/UserViews", get(|Shared(s): Shared<State>| async move {
            let mut views = vec![library(10, "Movies", "movies"), library(11, "Shows", "tvshows")];
            views.extend(s.extra_views());
            qr(views)
        }))
        .route("/UserItems/Resume", get(|Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>| async move {
            let media = q.get("mediaTypes").cloned().unwrap_or_else(|| "Video".into());
            let v: Vec<Value> = s
                .items()
                .into_iter()
                .filter(|i| i["MediaType"].as_str().is_some_and(|m| media.split(',').any(|x| x == m)))
                .filter(|i| i["UserData"]["PlayedPercentage"].as_f64().is_some_and(|p| p > 0.0 && p < 100.0))
                .collect();
            qr(v)
        }))
        .route("/Items/Latest", get(|Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>| async move {
            let v = if q.get("parentId").is_some_and(|p| plain(p) == id(11)) { shows() } else { movies() };
            Json(json!(s.with_data(v)))
        }))
        .route("/Items", get(more::items))
        .route("/Items/{id}", get(item).delete(ok))
        .route("/Users/{u}/Items/{id}", get(user_item))
        .route("/Items/{id}/Images/{kind}", get(image))
        .route("/Items/{id}/Images/{kind}/{index}", get(|Path((id_, kind, _i)): Path<(String, String, u32)>, q: Query<HashMap<String, String>>| image(Path((id_, kind)), q)))
        .route("/UserImage", get(|q: Query<HashMap<String, String>>| image(Path((USER_ID.to_string(), "Primary".to_string())), q)))
        .route("/Items/{id}/PlaybackInfo", post(playback_info).get(playback_info))
        .route("/Items/{id}/RemoteImages", get(remote_images))
        .route("/Items/{id}/Ancestors", get(|Path(id_): Path<String>| async move { Json(ancestors(&id_)) }))
        .route("/Items/{id}/Similar", get(|Shared(s): Shared<State>| async move { qr(s.with_data(movies().into_iter().take(6).collect())) }))
        .route("/Items/{id}/Intros", get(|| async { qr(vec![]) }))
        .route("/Shows/{id}/Seasons", get(|Shared(s): Shared<State>, Path(series): Path<String>| async move {
            let mut seasons = vec![season(number(&series))];
            if number(&series) == more::LONG_SERIES {
                seasons = s.base().into_iter().filter(|i| i["Type"] == "Season" && i["SeriesId"] == plain(&series).as_str()).collect();
            }
            qr(s.with_data(seasons))
        }))
        .route("/Shows/{id}/Episodes", get(more::episodes))
        .route("/Sessions", get(|| async { Json(json!([])) }))
        .route("/Sessions/{*rest}", any(ok))
        .route("/socket", get(script::socket))
        .fallback(|uri: axum::http::Uri| async move {
            eprintln!("fake-server: unhandled {uri}");
            StatusCode::NOT_FOUND
        })
        .layer(axum::middleware::from_fn_with_state(state.clone(), script::follow))
        .with_state(state)
}

/// Bind on 127.0.0.1:`port` (0 = any) and serve in the background.
pub async fn start(port: u16) -> Fake {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = State::new(addr);
    let app = router(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    Fake { addr, state }
}

/// As [`start`], for those who only need the address.
pub async fn spawn(port: u16) -> SocketAddr {
    start(port).await.addr
}
