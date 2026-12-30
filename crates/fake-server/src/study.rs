//! Subtitle tracks inside the videos, and what a player needs to look up a scene.
//!
//! The items have no Japanese track by themselves. A test adds them with [`Fake::japanese_episodes`]
//! or one by one with [`Fake::track`]; rules on `/Videos/<item id>/` then make one of them slow or
//! let it fail, and a 404 on `/Items/<item id>` is an episode that was deleted.

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::Router;
use axum::extract::{Path, State as Shared};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use serde_json::{Value, json};

use crate::script::lock;
use crate::{Fake, State, ok, plain};

/// A subtitle track inside the file of an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    /// The items have streams 0 to 2 already.
    pub index: i32,
    pub language: &'static str,
    /// What the server gives it out as: `srt`, `ass`, `pgssub` (the content of a `.sup`) or `mks`
    /// (DVD subtitles).
    pub format: &'static str,
    pub file: Vec<u8>,
}

impl Track {
    fn stream(&self) -> Value {
        let codec = match self.format {
            "srt" => "subrip",
            "pgssub" => "PGSSUB",
            "mks" => "DVDSUB",
            other => other,
        };
        json!({
            "Index": self.index, "Type": "Subtitle", "Codec": codec, "Language": self.language, "IsExternal": false, "IsDefault": false, "IsForced": false,
            "IsTextSubtitleStream": matches!(self.format, "srt" | "ass"), "SupportsExternalStream": true,
            "DisplayTitle": format!("{} - {}", self.language, codec.to_uppercase())
        })
    }
}

/// The tracks added on this server, by item id and index.
#[derive(Default)]
struct Tracks(Mutex<BTreeMap<(String, i32), Track>>);

impl Fake {
    /// Adds a track to a movie or an episode; one with the same index is replaced.
    pub fn track(&self, item: &str, track: Track) {
        lock(&self.state.area::<Tracks>().0).insert((plain(item), track.index), track);
    }

    /// Gives every episode a Japanese text track with the index 3. The word 魔法 is in all of
    /// them, and one word is in no other episode of the season.
    pub fn japanese_episodes(&self) {
        for e in self.state.base().iter().filter(|i| i["Type"] == "Episode") {
            let number = e["IndexNumber"].as_u64().unwrap_or(0) as usize;
            let file = japanese_srt(number).into_bytes();
            self.track(e["Id"].as_str().unwrap_or_default(), Track { index: 3, language: "jpn", format: "srt", file });
        }
    }
}

/// Made-up lines, one every ten seconds. The last one has a reading in brackets.
fn japanese_srt(episode: usize) -> String {
    let own = ["", "図書館", "駅", "海", "台所", "病院", "学校"].get(episode).unwrap_or(&"家");
    let lines = [
        "おはようございます。".to_owned(),
        "この魔法は誰にも止められない。".to_owned(),
        format!("明日、{own}で会いましょう。"),
        format!("{own}に魔法の本がある。"),
        "彼は一瞬躊躇(ためら)った。".to_owned(),
    ];
    let cue = |(i, text): (usize, &String)| format!("{}\n00:00:{:02},000 --> 00:00:{:02},500\n{text}\n\n", i + 1, i * 10 + 5, i * 10 + 7);
    lines.iter().enumerate().map(cue).collect()
}

impl State {
    /// The item, or the answer to `PlaybackInfo`, with the added tracks in its media sources.
    pub(crate) fn with_tracks(&self, mut holder: Value) -> Value {
        let tracks = self.area::<Tracks>();
        let tracks = lock(&tracks.0);
        for source in holder["MediaSources"].as_array_mut().into_iter().flatten() {
            let id = source["Id"].as_str().unwrap_or_default().to_owned();
            if let Some(streams) = source["MediaStreams"].as_array_mut() {
                streams.extend(tracks.iter().filter(|((item, _), _)| *item == id).map(|(_, t)| t.stream()));
            }
        }
        holder
    }

    fn subtitle(&self, item: &str, index: &str, file: &str) -> Response {
        let tracks = self.area::<Tracks>();
        let tracks = lock(&tracks.0);
        let track = index.parse().ok().and_then(|i| tracks.get(&(plain(item), i)));
        match track.filter(|t| file.strip_prefix("Stream.") == Some(t.format)) {
            Some(t) => t.file.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

pub fn routes() -> Router<State> {
    Router::new()
        .route(
            "/Videos/{id}/{source}/Subtitles/{index}/{file}",
            get(|Shared(s): Shared<State>, Path((id, _source, index, file)): Path<(String, String, String, String)>| async move { s.subtitle(&id, &index, &file) }),
        )
        .route(
            "/Videos/{id}/{source}/Subtitles/{index}/{start}/{file}",
            get(|Shared(s): Shared<State>, Path((id, _source, index, _start, file)): Path<(String, String, String, String, String)>| async move { s.subtitle(&id, &index, &file) }),
        )
        // Stopping a transcode without a stop report.
        .route("/Videos/ActiveEncodings", delete(ok))
}
