//! What browsing needs beyond a handful of films, only on a server that asks for it: a library
//! with thousands of films ([`Fake::many`]) and a film with everything a details page can show
//! ([`Fake::harbor`]). Also the order and the words of a list.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering as Atomic};

use axum::Json;
use serde_json::{Value, json};

use crate::{Fake, SERVER_ID, State, id, image_tags, library, media_source, movie, plain};

/// The library of [`Fake::many`].
const MANY_LIBRARY: u32 = 15;
/// The first of its films is 1,000,001.
const MANY: u32 = 1_000_000;
/// The film of [`Fake::harbor`]. Its second version is 7001, the second part 7002, the trailer
/// 7003, the extras 7004 and 7005.
const HARBOR: u32 = 7000;

/// Lists in a random order that were asked for: each is another one.
#[derive(Default)]
struct Shuffles(AtomicU32);

impl Fake {
    /// Adds the library "Many Films" with `n` of them. Every letter has some; every seventh is a
    /// comedy, every tenth is watched.
    pub fn many(&self, n: u32) {
        let films = (1..=n).map(|i| {
            let letter = char::from(b'A' + (i % 26) as u8);
            let mut film = movie(MANY + i, &format!("{letter} Film {i:05}"), 1950 + (i % 70) as i32, if i.is_multiple_of(10) { 100.0 } else { 0.0 });
            film["ParentId"] = id(MANY_LIBRARY).into();
            film["DateCreated"] = format!("2026-{:02}-{:02}T00:00:00Z", i % 12 + 1, i % 28 + 1).into();
            film["Genres"] = json!([if i.is_multiple_of(7) { "Comedy" } else { "Drama" }]);
            film
        });
        self.state.add(films.collect(), vec![library(MANY_LIBRARY, "Many Films", "movies")]);
    }

    /// Adds the film "Harbor": two versions with several tracks, two parts, a trailer, two extras,
    /// a guest and a collection it is in.
    pub fn harbor(&self) {
        let mut film = movie(HARBOR, "Harbor", 2024, 0.0);
        let track = |index: u32, kind: &str, lang: &str, title: &str| json!({ "Index": index, "Type": kind, "Codec": if kind == "Audio" { "aac" } else { "srt" }, "Language": lang, "DisplayTitle": title, "IsExternal": false });
        let mut source = media_source(HARBOR);
        source["Name"] = "2160p".into();
        source["MediaStreams"].as_array_mut().expect("a list").extend([
            track(3, "Audio", "jpn", "Japanese - AAC - Stereo"),
            track(4, "Subtitle", "jpn", "Japanese - SRT"),
        ]);
        let mut other = media_source(HARBOR + 1);
        other["Name"] = "720p".into();
        film["MediaSources"] = json!([source, other]);
        film["MediaSourceCount"] = 2.into();
        film["SpecialFeatureCount"] = 2.into();
        film["LocalTrailerCount"] = 1.into();
        film["PartCount"] = 2.into();
        film["Tags"] = json!(["sea"]);
        film["OriginalTitle"] = "Hafen".into();
        film["ExternalUrls"] = json!([{ "Name": "IMDb", "Url": "https://example.org/harbor" }, { "Name": "Bad", "Url": "javascript:alert(1)" }]);
        film["People"].as_array_mut().expect("a list").push(json!({ "Name": "Gil Guest", "Id": id(9003), "Role": "Pilot", "Type": "GuestStar" }));
        let mut version = film.clone();
        version["Id"] = id(HARBOR + 1).into();
        // Only found by its id.
        version["Recording"] = true.into();
        let extra = |n: u32, name: &str, kind: &str| {
            let mut e = movie(HARBOR + n, name, 2024, 0.0);
            (e["ExtraType"], e["Recording"]) = (kind.into(), true.into());
            e["Type"] = if kind == "Trailer" { "Trailer" } else { "Video" }.into();
            e
        };
        let mut part = extra(2, "Harbor, part 2", "Unknown");
        part.as_object_mut().expect("an object").remove("ExtraType");
        self.state.add(
            vec![film, version, part, extra(3, "Harbor trailer", "Trailer"), extra(4, "On the pier", "BehindTheScenes"), extra(5, "Lost scene", "DeletedScene")],
            vec![],
        );
    }
}

impl State {
    fn of_harbor(&self, film: &str, numbers: &[u32]) -> Vec<Value> {
        if plain(film) != id(HARBOR) { vec![] } else { numbers.iter().filter_map(|n| self.item(&id(HARBOR + n))).collect() }
    }

    pub(crate) fn trailers(&self, film: &str) -> Json<Value> {
        Json(self.of_harbor(film, &[3]).into())
    }

    pub(crate) fn extras(&self, film: &str) -> Json<Value> {
        Json(self.of_harbor(film, &[4, 5]).into())
    }

    pub(crate) fn parts(&self, film: &str) -> Json<Value> {
        crate::qr(self.of_harbor(film, &[2]))
    }

    pub(crate) fn collections_of(&self, film: &str) -> Json<Value> {
        let harbor = plain(film) == id(HARBOR);
        crate::qr(if harbor { vec![json!({ "Name": "Films by the sea", "Id": id(HARBOR + 9), "ServerId": SERVER_ID, "Type": "BoxSet", "IsFolder": true, "ImageTags": image_tags(), "UserData": {} })] } else { vec![] })
    }

    /// The list in the order that was asked for.
    pub(crate) fn sorted(&self, mut items: Vec<Value>, q: &HashMap<String, String>) -> Vec<Value> {
        let Some(by) = q.get("sortBy").filter(|b| !b.is_empty()) else { return items };
        let by: Vec<&str> = by.split(',').collect();
        // Only the large library: the others have tests that count on their order.
        if by[0] == "Random" {
            let many = items.iter().any(|i| i["ParentId"] == id(MANY_LIBRARY).as_str());
            if many && !items.is_empty() {
                let turn = self.area::<Shuffles>().0.fetch_add(1, Atomic::Relaxed) as usize + 1;
                let n = items.len();
                items.rotate_left(turn * 37 % n);
            }
            return items;
        }
        let down = q.get("sortOrder").is_some_and(|o| o.starts_with("Descending"));
        items.sort_by(|a, b| {
            let first = by.iter().map(|k| compare(a, b, k)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal);
            if down { first.reverse() } else { first }
        });
        items
    }
}

fn compare(a: &Value, b: &Value, by: &str) -> Ordering {
    let text = |key: &str| a[key].as_str().unwrap_or_default().cmp(b[key].as_str().unwrap_or_default());
    let number = |key: &str| a[key].as_f64().unwrap_or(0.0).total_cmp(&b[key].as_f64().unwrap_or(0.0));
    match by {
        "SortName" | "Name" => sort_name(a).cmp(&sort_name(b)),
        "ProductionYear" | "CommunityRating" | "CriticRating" | "IndexNumber" | "ParentIndexNumber" => number(by),
        "Runtime" => number("RunTimeTicks"),
        "DateCreated" | "PremiereDate" | "OfficialRating" => text(by),
        // Folders come first.
        "IsFolder" => (b["IsFolder"] == true).cmp(&(a["IsFolder"] == true)),
        _ => Ordering::Equal,
    }
}

fn sort_name(i: &Value) -> String {
    i["SortName"].as_str().or(i["Name"].as_str()).unwrap_or_default().to_lowercase()
}

/// Whether the words of a request fit the item: a letter, a search, genres, years.
pub(crate) fn fits(i: &Value, q: &HashMap<String, String>) -> bool {
    let words = |key: &str| q.get(key).filter(|v| !v.is_empty()).map(|v| v.to_lowercase());
    let name = sort_name(i);
    let listed = |key: &str, delimiter: char, has: &dyn Fn(&str) -> bool| q.get(key).is_none_or(|v| v.split(delimiter).any(has));
    words("nameStartsWith").is_none_or(|w| name.starts_with(&w))
        && words("nameLessThan").is_none_or(|w| name < w)
        && words("searchTerm").is_none_or(|w| i["Name"].as_str().unwrap_or_default().to_lowercase().contains(&w))
        && listed("genres", '|', &|g| i["Genres"].as_array().is_some_and(|have| have.iter().any(|h| h == g)))
        && listed("years", ',', &|y| i["ProductionYear"].as_i64().is_some_and(|have| y.parse() == Ok(have)))
}

/// Whether an item of the large library is in this folder; None for other folders.
pub(crate) fn in_many(i: &Value, parent: Option<&str>) -> Option<bool> {
    let of_many = i["ParentId"] == id(MANY_LIBRARY).as_str();
    match parent {
        Some(p) if p == id(MANY_LIBRARY) => Some(of_many),
        Some(_) if of_many => Some(false),
        _ => None,
    }
}
