//! The subtitle routes as the app uses them.

use fake_server::{Fake, TOKEN, start};
use jellyfin_api::models::UploadSubtitleDto;
use jellyfin_api::{Client, DeviceInfo};
use reqwest::Method;
use serde_json::{Value, json};

const MOVIE: &str = "00000000000000000000000000000064";
const EPISODE: &str = "0000000000000000000000000000012d";

fn client(fake: &Fake) -> Client {
    let c = Client::new(DeviceInfo { client: "Kurara".into(), device: "test".into(), device_id: "t".into(), version: "0".into() }).unwrap();
    c.set_base_url(format!("http://{}", fake.addr).parse().unwrap());
    c.set_token(Some(TOKEN.into()));
    c
}

/// Start and end of the lines of a SubRip text.
fn times(srt: &str) -> Vec<(f64, f64)> {
    let secs = |t: &str| t.trim().replace(',', ".").split(':').fold(0.0, |a, p| a * 60.0 + p.parse::<f64>().unwrap());
    srt.lines().filter_map(|l| l.split_once(" --> ")).map(|(a, b)| (secs(a), secs(b))).collect()
}

fn same(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.0 - b.0).abs() < 0.002 && (a.1 - b.1).abs() < 0.002)
}

#[tokio::test]
async fn the_search_of_the_server() {
    let fake = start(0).await;
    let c = client(&fake);
    let found = c.search_remote_subtitles(EPISODE, "jpn", &Default::default()).await.unwrap();
    assert_eq!((found.len(), found[0].is_hash_match, found[0].three_letter_iso_language_name.as_deref()), (2, Some(true), Some("jpn")));
    let mut got = Vec::new();
    for f in &found {
        got.push(String::from_utf8(c.get_remote_subtitles(f.id.as_deref().unwrap()).await.unwrap().to_vec()).unwrap());
        c.download_remote_subtitles(EPISODE, f.id.as_deref().unwrap()).await.unwrap();
    }
    let speech = fake.speech(EPISODE);
    assert!(speech.len() > 40 && same(&times(&got[0]), &speech) && got[0].contains("天気"));
    let early: Vec<_> = speech.iter().map(|l| (l.0 - 2.4, l.1 - 2.4)).collect();
    assert!(same(&times(&got[1]), &early));
    assert!(c.search_remote_subtitles(EPISODE, "deu", &Default::default()).await.unwrap().is_empty());
    assert!(c.get_remote_subtitles("nothing").await.is_err() && c.get_remote_subtitles("fake_ffff_jpn_intime").await.is_err());
}

#[tokio::test]
async fn upload_and_other_speech() {
    let fake = start(0).await;
    let c = client(&fake);
    let dto = UploadSubtitleDto { language: Some("jpn".into()), format: Some("srt".into()), is_forced: Some(false), is_hearing_impaired: Some(false), data: Some("MQ==".into()) };
    c.upload_subtitle(EPISODE, &dto).await.unwrap();
    let sent: Value = serde_json::from_str(&fake.seen().last().unwrap().body).unwrap();
    assert_eq!((&sent["Data"], &sent["Language"]), (&json!("MQ=="), &json!("jpn")));
    assert!(c.upload_subtitle(EPISODE, &UploadSubtitleDto { data: None, ..dto.clone() }).await.is_err());
    assert!(c.upload_subtitle("ffff", &dto).await.is_err());

    assert!(same(&times(&fake.spoken(EPISODE, false)), &fake.speech(EPISODE)) && fake.spoken(EPISODE, false).contains("Nice weather"));
    fake.set_speech(EPISODE, vec![(1.0, 2.0)]);
    let found = c.search_remote_subtitles(EPISODE, "eng", &Default::default()).await.unwrap();
    let t = c.get_remote_subtitles(found[0].id.as_deref().unwrap()).await.unwrap();
    assert_eq!(times(std::str::from_utf8(&t).unwrap()), [(1.0, 2.0)]);
}

/// Whether there is sound in the first tenth of each second.
fn heard(wav: &[u8]) -> Vec<bool> {
    assert_eq!((&wav[..4], &wav[8..16], &wav[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
    assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, wav.len() - 44);
    wav[44..].chunks(16_000).map(|s| s[..s.len().min(1600)].iter().any(|b| *b != 0)).collect()
}

#[tokio::test]
async fn the_sound() {
    let fake = start(0).await;
    let c = client(&fake);
    fake.set_speech(MOVIE, vec![(2.0, 4.0), (62.0, 63.0)]);
    let ask = async |start: i64, session: &str| {
        let q = [("startTimeTicks", (start * 10_000_000).to_string()), ("deviceId", "d".into()), ("playSessionId", session.into()), ("audioCodec", "opus".into())];
        let r = c.request(Method::GET, &format!("/Audio/{MOVIE}/stream.ogg"), &[]).query(&q).send().await.unwrap();
        assert_eq!(r.status(), 200);
        heard(&r.bytes().await.unwrap())
    };
    let all = ask(0, "a").await;
    assert_eq!(all.len(), 660);
    assert_eq!((0..660).filter(|i| all[*i]).collect::<Vec<_>>(), [2, 3, 62]);
    let piece = ask(60, "b").await;
    assert_eq!((piece.len(), piece.iter().position(|x| *x)), (600, Some(2)));
    assert_eq!(ask(120, "b").await, piece, "the old clip for a known session");
    assert_eq!(ask(120, "c").await.len(), 540);
    assert_eq!(ask(10_000, "d").await.len(), 5, "never past the end");

    // The token has to arrive whole.
    let url = format!("http://{}/Audio/{MOVIE}/stream.ogg", fake.addr);
    for (auth, status) in [("MediaBrowser Token=\"faketoken\"", 200), ("MediaBrowser Client=\"Kurara\"", 401), ("MediaBrowser Token=\"fake", 401)] {
        assert_eq!(c.http().get(&url).header("Authorization", auth).send().await.unwrap().status(), status, "{auth}");
    }
}

#[tokio::test]
async fn jimaku() {
    let fake = start(0).await;
    let http = reqwest::Client::new();
    let ask = async |path: &str, key: &str| {
        let r = http.get(format!("{}{path}", fake.jimaku())).header("Authorization", key).send().await.unwrap();
        let wait = r.headers().get("x-ratelimit-reset-after").map(|v| v.to_str().unwrap().to_owned());
        (r.status().as_u16(), wait, r.json::<Value>().await.unwrap())
    };
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>();
    assert_eq!(ask("/api/entries/search?query=north", "wrong").await.0, 401);
    for (query, want) in [("anilist_id=200", vec![200]), ("tmdb_id=tv:201&anime=false", vec![201]), ("tmdb_id=movie:100", vec![100]), ("query=signal&anime=true", vec![201]), ("query=nothing", vec![])] {
        assert_eq!(ids(&ask(&format!("/api/entries/search?{query}"), Fake::JIMAKU_KEY).await.2), want, "{query}");
    }
    let (_, _, all) = ask("/api/entries/200/files", Fake::JIMAKU_KEY).await;
    let (_, _, one) = ask("/api/entries/200/files?episode=1", Fake::JIMAKU_KEY).await;
    assert_eq!((all.as_array().unwrap().len(), one.as_array().unwrap().len()), (30, 5));
    for f in one.as_array().unwrap() {
        let body = http.get(f["url"].as_str().unwrap()).send().await.unwrap().error_for_status().unwrap().bytes().await.unwrap();
        assert_eq!(body.len() as u64, f["size"].as_u64().unwrap(), "{}", f["name"]);
    }
    assert_eq!(ask("/api/entries/7/files", Fake::JIMAKU_KEY).await.0, 404);
    fake.jimaku_busy(Some(20.5));
    let (status, wait, _) = ask("/api/entries/200/files", Fake::JIMAKU_KEY).await;
    assert_eq!((status, wait.as_deref()), (429, Some("20.5")));
    fake.jimaku_busy(None);
    assert_eq!(ask("/api/entries/200/files", Fake::JIMAKU_KEY).await.0, 200);
}
