//! Subtitles: the server's own search, uploads, the sound to match a file with, and a stand-in for
//! Jimaku under `/jimaku`. Tracks inside the videos are in `study.rs`.
//!
//! Every video has made-up speech, the same in each run: a tone where somebody speaks, and the
//! lines for it. For every video Jimaku has a file that is in time, one that is 2.4 s early, one
//! with two cuts, one for 25 pictures a second and one of another episode.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Mutex;

use axum::extract::{Path, Query, State as Shared};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{Fake, State, TOKEN, plain};

/// Start and end of a line, in seconds of the video.
type Line = (f64, f64);

#[derive(Default)]
struct Subs {
    /// Set by a test. Everything else is made up.
    speech: Mutex<HashMap<String, Vec<Line>>>,
    /// Where a clip began, by item, device and play session.
    clips: Mutex<HashMap<[String; 3], f64>>,
    busy: Mutex<Option<f64>>,
}

impl Fake {
    /// The only key that `/jimaku` takes.
    pub const JIMAKU_KEY: &'static str = "fake-jimaku-key";

    /// What stands in for `https://jimaku.cc`.
    pub fn jimaku(&self) -> String {
        format!("http://{}/jimaku", self.addr)
    }

    /// Jimaku refuses requests with this many seconds to wait, until it is `None` again.
    pub fn jimaku_busy(&self, secs: Option<f64>) {
        *lock(&self.state.area::<Subs>().busy) = secs;
    }

    /// When somebody speaks in this video, in seconds: start and end of each line.
    pub fn speech(&self, item: &str) -> Vec<(f64, f64)> {
        speech(&self.state, &plain(item))
    }

    /// What is spoken in this video as a SubRip file, in Japanese or English.
    pub fn spoken(&self, item: &str, japanese: bool) -> String {
        srt(&self.speech(item), japanese)
    }

    /// Replaces the speech of a video, in its sound and in all of its subtitles.
    pub fn set_speech(&self, item: &str, lines: Vec<(f64, f64)>) {
        lock(&self.state.area::<Subs>().speech).insert(plain(item), lines);
    }
}

pub fn routes() -> Router<State> {
    Router::new()
        .route("/Localization/Cultures", get(cultures))
        .route("/Items/{id}/RemoteSearch/Subtitles/{which}", get(search).post(take))
        .route("/Providers/Subtitles/Subtitles/{id}", get(found_file))
        .route("/Videos/{id}/Subtitles", post(upload))
        .route("/Audio/{id}/stream.ogg", get(sound))
        .route("/jimaku/api/entries/search", get(entries))
        .route("/jimaku/api/entries/{id}/files", get(files))
        .route("/jimaku/entry/{id}/download/{name}", get(download))
}

// ---- speech --------------------------------------------------------------------------------

/// The same numbers in every run.
struct Dice(u64);

impl Dice {
    fn between(&mut self, a: f64, b: f64) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        a + (b - a) * ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Seconds: the shorter of the item's length and its source's. 0 for what is no video.
fn length(state: &State, id: &str) -> f64 {
    let item = state.item(id).unwrap_or_default();
    let ticks = |v: &Value| v["RunTimeTicks"].as_i64();
    let (own, source) = (ticks(&item), ticks(&item["MediaSources"][0]));
    own.zip(source).map_or(0.0, |(a, b)| a.min(b) as f64 / 1e7)
}

fn speech(state: &State, id: &str) -> Vec<Line> {
    if let Some(lines) = lock(&state.area::<Subs>().speech).get(id) {
        return lines.clone();
    }
    made_up(crate::number(id) as u64, length(state, id))
}

fn made_up(seed: u64, len: f64) -> Vec<Line> {
    let mut dice = Dice(seed);
    let mut lines = Vec::new();
    let mut t = 4.0;
    loop {
        let end = t + dice.between(0.9, 3.4);
        if end > len - 4.0 {
            return lines;
        }
        lines.push((round(t), round(end)));
        t = end + if dice.between(0.0, 1.0) < 0.12 { dice.between(4.0, 9.0) } else { dice.between(0.15, 2.0) };
    }
}

/// To what a subtitle file can say.
fn round(secs: f64) -> f64 {
    (secs * 1000.0).round() / 1000.0
}

const TEXTS: [(&str, &str); 8] = [
    ("今日はいい天気ですね。", "Nice weather today."),
    ("どこへ行くの？", "Where are you going?"),
    ("駅で友達を待っている。", "I am waiting for a friend at the station."),
    ("ちょっと待って！", "Wait a moment!"),
    ("昨日の話を覚えている？", "Do you remember what we talked about yesterday?"),
    ("忘れるわけがない。", "How could I forget?"),
    ("この本は私のです。", "This book is mine."),
    ("また明日会いましょう。", "See you tomorrow."),
];

fn time(secs: f64) -> String {
    let ms = (secs * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

fn srt(lines: &[Line], japanese: bool) -> String {
    let mut out = String::new();
    for (i, (start, end)) in lines.iter().enumerate() {
        let (ja, en) = TEXTS[i % TEXTS.len()];
        let _ = write!(out, "{}\n{} --> {}\n{}\n\n", i + 1, time(*start), time(*end), if japanese { ja } else { en });
    }
    out
}

fn text(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response()
}

// ---- the server's own routes ---------------------------------------------------------------

async fn cultures() -> Json<Value> {
    let one = |name: &str, two: &str, three: &str| json!({ "Name": name, "DisplayName": name, "TwoLetterISOLanguageName": two, "ThreeLetterISOLanguageName": three, "ThreeLetterISOLanguageNames": [three] });
    Json(json!([one("English", "en", "eng"), one("French", "fr", "fre"), one("Japanese", "ja", "jpn")]))
}

async fn search(Shared(s): Shared<State>, Path((id, language)): Path<(String, String)>) -> Response {
    let Some(item) = s.item(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let name = item["Name"].as_str().unwrap_or_default();
    let one = |kind: &str, label: &str, count: u32, exact: bool| {
        json!({ "ThreeLetterISOLanguageName": language, "Id": format!("fake_{}_{language}_{kind}", plain(&id)), "ProviderName": "Fake Subtitles", "Name": format!("{name} {label}"),
                "Format": "srt", "Author": "demo", "DateCreated": "2026-03-12T10:20:30Z", "DownloadCount": count, "IsHashMatch": exact, "Forced": false, "HearingImpaired": false })
    };
    Json(match language.as_str() {
        "jpn" | "eng" => json!([one("intime", "1080p WEB", 1200, true), one("early", "720p BluRay", 85, false)]),
        // As when no provider is installed.
        _ => json!([]),
    })
    .into_response()
}

async fn take(Shared(s): Shared<State>, Path((id, which)): Path<(String, String)>) -> StatusCode {
    if s.item(&id).is_some() && found(&s, &which).is_some() { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }
}

fn found(s: &State, which: &str) -> Option<String> {
    let mut parts = which.strip_prefix("fake_")?.split('_');
    let (item, language, kind) = (parts.next()?, parts.next()?, parts.next()?);
    s.item(item)?;
    let lines = speech(s, item);
    let lines = if kind == "early" { shifted(&lines, -2.4) } else { lines };
    Some(srt(&lines, language == "jpn"))
}

async fn found_file(Shared(s): Shared<State>, Path(which): Path<String>) -> Response {
    found(&s, &which).map_or(StatusCode::NOT_FOUND.into_response(), text)
}

/// Kept nowhere: `seen` has what was sent.
async fn upload(Shared(s): Shared<State>, Path(id): Path<String>, Json(body): Json<Value>) -> StatusCode {
    let filled = |key: &str| body[key].as_str().is_some_and(|t| !t.is_empty());
    if s.item(&id).is_none() {
        StatusCode::NOT_FOUND
    } else if filled("Data") && filled("Format") && filled("Language") {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::BAD_REQUEST
    }
}

// ---- sound ---------------------------------------------------------------------------------

const RATE: usize = 8_000;

/// A tone for each line, five times a second louder and softer as speech is. The body is WAV and
/// not Opus: players look at the content.
///
/// As the real server does, it names a clip after item, device and play session, but not after
/// its start: asked again with the same ones it gives the old clip.
async fn sound(Shared(s): Shared<State>, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    // Whole: mpv cuts a header list at commas.
    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !auth.contains(&format!("Token=\"{TOKEN}\"")) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = plain(&id);
    let len = length(&s, &id);
    if len == 0.0 {
        return StatusCode::NOT_FOUND.into_response();
    }
    let of = |key: &str| q.get(key).cloned().unwrap_or_default();
    // A start in the last 5 s is moved back.
    let asked = (of("startTimeTicks").parse::<i64>().unwrap_or(0).max(0) as f64 / 1e7).min(len - 5.0);
    let start = *lock(&s.area::<Subs>().clips).entry([id.clone(), of("deviceId"), of("playSessionId")]).or_insert(asked);
    ([(header::CONTENT_TYPE, "audio/wav")], wav(&speech(&s, &id), start, len)).into_response()
}

fn wav(lines: &[Line], from: f64, to: f64) -> Vec<u8> {
    let at = |t: f64| ((t.clamp(from, to) - from) * RATE as f64) as usize;
    let size = at(to) * 2;
    let mut out = Vec::with_capacity(44 + size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.resize(44 + size, 0);
    // A fifth of a second, copied: a whole film takes no time.
    let burst: Vec<u8> = (0..RATE / 5)
        .flat_map(|i| {
            let t = i as f64 / RATE as f64;
            let loud = (std::f64::consts::PI * t * 5.0).sin().powi(2);
            (((std::f64::consts::TAU * 440.0 * t).sin() * loud * 12_000.0) as i16).to_le_bytes()
        })
        .collect();
    for (start, end) in lines {
        for part in out[44 + at(*start) * 2..44 + at(*end) * 2].chunks_mut(burst.len()) {
            part.copy_from_slice(&burst[..part.len()]);
        }
    }
    out
}

// ---- Jimaku --------------------------------------------------------------------------------

struct Entry {
    id: u32,
    name: &'static str,
    japanese: &'static str,
    /// For a film, its item.
    film: Option<u32>,
}

/// The ids are also the AniList ids, and those of TMDB (`tv:200`, `movie:100`).
const ENTRIES: [Entry; 3] = [
    Entry { id: 200, name: "Northern Lights", japanese: "北の光", film: None },
    Entry { id: 201, name: "The Signal", japanese: "ザ・シグナル", film: None },
    Entry { id: 100, name: "Aurora", japanese: "オーロラ", film: Some(100) },
];

/// The answer to a wrong key or to too many requests.
fn refused(s: &State, headers: &HeaderMap) -> Option<Response> {
    if headers.get(header::AUTHORIZATION).is_none_or(|k| k != Fake::JIMAKU_KEY) {
        return Some((StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized", "code": 5 }))).into_response());
    }
    let secs = (*lock(&s.area::<Subs>().busy))?;
    Some((StatusCode::TOO_MANY_REQUESTS, [("x-ratelimit-reset-after", secs.to_string())], Json(json!({ "error": "rate limited" }))).into_response())
}

async fn entries(Shared(s): Shared<State>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if let Some(r) = refused(&s, &headers) {
        return r;
    }
    let fits = |e: &&Entry| {
        let tmdb = format!("{}:{}", if e.film.is_some() { "movie" } else { "tv" }, e.id);
        let text = q.get("query").map(|t| t.to_lowercase());
        q.get("anilist_id").is_some_and(|a| *a == e.id.to_string())
            || q.get("tmdb_id").is_some_and(|t| *t == tmdb)
            || text.is_some_and(|t| !t.is_empty() && (e.name.to_lowercase().contains(&t) || e.japanese.contains(&t)))
    };
    let list = ENTRIES.iter().filter(fits).map(|e| {
        let kind = if e.film.is_some() { "movie" } else { "tv" };
        json!({ "id": e.id, "name": e.name, "english_name": e.name, "japanese_name": e.japanese, "anilist_id": e.id, "tmdb_id": format!("{kind}:{}", e.id), "last_modified": "2026-03-12T10:20:30Z",
                "flags": { "anime": true, "movie": e.film.is_some(), "unverified": e.id == 201, "external": false, "adult": false } })
    });
    Json(list.collect::<Vec<_>>()).into_response()
}

fn shifted(lines: &[Line], by: f64) -> Vec<Line> {
    lines.iter().filter(|l| l.0 + by >= 0.0).map(|l| (round(l.0 + by), round(l.1 + by))).collect()
}

/// Name, episode and text of each file.
fn entry_files(s: &State, e: &Entry) -> Vec<(String, u32, String)> {
    let mut out = Vec::new();
    let items: Vec<(u32, u32)> = match e.film {
        Some(item) => vec![(0, item)],
        // The ids of `base_items`.
        None => (1..=6).map(|n| (n, 300 + (e.id - 200) * 10 + n)).collect(),
    };
    for (n, item) in items {
        let id = crate::id(item);
        let (lines, len) = (speech(s, &id), length(s, &id));
        // 31 s more after a third, 12 s less after two thirds, as with the breaks on television.
        let cut = |t: f64| t + if t < len / 3.0 { 0.0 } else if t < len * 2.0 / 3.0 { 31.0 } else { 19.0 };
        let gone = |t: f64| (len * 2.0 / 3.0 - 13.0..len * 2.0 / 3.0).contains(&t);
        let television = lines.iter().filter(|l| !gone(l.0)).map(|l| (round(cut(l.0)), round(cut(l.0) + l.1 - l.0))).collect();
        let pal = lines.iter().map(|l| (round(l.0 * 24.0 / 25.0), round(l.1 * 24.0 / 25.0))).collect();
        let other = made_up(item as u64 + 5_000, len);
        let dots = e.name.replace(' ', ".");
        let (dash, code) = if n == 0 { (String::new(), ".2010".to_owned()) } else { (format!(" - {n:02}"), format!(".S01E{n:02}")) };
        for (name, lines) in [
            (format!("[Fake] {}{dash} (WEB 1080p).ja.srt", e.name), lines.clone()),
            (format!("{dots}{code}.BluRay.1080p-EARLY.ja.srt"), shifted(&lines, -2.4)),
            (format!("{}{dash} (TV).srt", e.japanese), television),
            (format!("{dots}{code}.PAL.DVD-SPEED.ja.srt"), pal),
            (format!("[Other]_{}{}.srt", e.name.replace(' ', "_"), dash.replace(' ', "_")), other),
        ] {
            out.push((name, n, srt(&lines, true)));
        }
    }
    out
}

/// For a path.
fn encoded(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

async fn files(Shared(s): Shared<State>, Path(id): Path<u32>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if let Some(r) = refused(&s, &headers) {
        return r;
    }
    let Some(e) = ENTRIES.iter().find(|e| e.id == id) else { return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response() };
    let episode: Option<u32> = q.get("episode").and_then(|n| n.parse().ok());
    let list = entry_files(&s, e).into_iter().filter(|f| episode.is_none_or(|n| n == f.1)).map(|(name, _, text)| {
        json!({ "url": format!("http://{}/jimaku/entry/{id}/download/{}", s.addr(), encoded(&name)), "name": name, "size": text.len(), "last_modified": "2026-03-12T10:20:30Z" })
    });
    Json(list.collect::<Vec<_>>()).into_response()
}

/// Without a key, as the real one.
async fn download(Shared(s): Shared<State>, Path((id, name)): Path<(u32, String)>) -> Response {
    let file = ENTRIES.iter().find(|e| e.id == id).and_then(|e| entry_files(&s, e).into_iter().find(|f| f.0 == name));
    file.map_or(StatusCode::NOT_FOUND.into_response(), |f| text(f.2))
}
