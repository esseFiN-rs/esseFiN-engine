//! What the study tools ask of a server, through the app's own client.

use std::time::Duration;

use fake_server::{Answer, Fake, Rule, TOKEN, Track, start};
use jellyfin_api::generated::api::{GetSubtitleParams, GetSubtitleWithTicksParams};
use jellyfin_api::{Client, DeviceInfo};
use reqwest::Method;
use serde_json::Value;

const MOVIE: &str = "00000000000000000000000000000064";
const EPISODE_1: &str = "0000000000000000000000000000012d";
const EPISODE_2: &str = "0000000000000000000000000000012e";
const SERIES: &str = "000000000000000000000000000000c8";

fn client(fake: &Fake) -> Client {
    let c = Client::new(DeviceInfo { client: "Kurara".into(), device: "test".into(), device_id: "t".into(), version: "0".into() }).unwrap();
    c.set_base_url(format!("http://{}", fake.addr).parse().unwrap());
    c.set_token(Some(TOKEN.into()));
    c
}

async fn json(c: &Client, method: Method, path: &str) -> Value {
    c.request(method, path, &[]).send().await.unwrap().json().await.unwrap()
}

async fn file(c: &Client, item: &str, index: i32, format: &str) -> Option<Vec<u8>> {
    c.get_subtitle(item, item, &index, format, &GetSubtitleParams::default()).await.ok().map(|b| b.to_vec())
}

fn codecs(holder: &Value) -> Vec<&str> {
    let streams = holder["MediaSources"][0]["MediaStreams"].as_array().unwrap();
    streams.iter().filter(|s| s["Type"] == "Subtitle").map(|s| s["Codec"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_season_with_one_failing_and_one_slow_episode() {
    let fake = start(0).await;
    let c = client(&fake);
    assert_eq!(file(&c, EPISODE_1, 3, "srt").await, None, "no track by itself");
    fake.japanese_episodes();
    fake.rule(Rule { path: format!("/Videos/{EPISODE_1}/"), answer: Answer::Status(500), times: Some(1), ..Default::default() });
    fake.rule(Rule { path: format!("/Videos/{EPISODE_2}/"), delay: Duration::from_millis(50), ..Default::default() });
    let season = json(&c, Method::GET, &format!("/Shows/{SERIES}/Episodes")).await;
    let mut read = Vec::new();
    for e in season["Items"].as_array().unwrap() {
        assert_eq!(codecs(e), ["srt", "subrip"]);
        if let Some(f) = file(&c, e["Id"].as_str().unwrap(), 3, "srt").await {
            read.push(String::from_utf8(f).unwrap());
        }
    }
    assert_eq!(read.len(), 5);
    assert!(read.iter().all(|t| t.contains("魔法") && t.starts_with("1\n00:00:05,000 --> 00:00:07,500\n")));
    assert_eq!(read.iter().filter(|t| t.contains("駅")).count(), 1);
    assert!(file(&c, EPISODE_1, 3, "srt").await.is_some(), "the second try works");
}

#[tokio::test]
async fn a_track_of_any_kind_can_be_added() {
    let fake = start(0).await;
    let c = client(&fake);
    for (index, format) in [(3, "pgssub"), (4, "mks")] {
        fake.track(MOVIE, Track { index, language: "jpn", format, file: format.as_bytes().to_vec() });
    }
    fake.track(MOVIE, Track { index: 4, language: "jpn", format: "mks", file: vec![0, 255] });
    let item = json(&c, Method::GET, &format!("/Items/{MOVIE}")).await;
    let info = json(&c, Method::POST, &format!("/Items/{MOVIE}/PlaybackInfo")).await;
    for holder in [&item, &info] {
        assert_eq!(codecs(holder), ["srt", "PGSSUB", "DVDSUB"]);
    }
    assert_eq!(item["MediaSources"][0]["MediaStreams"][3]["IsTextSubtitleStream"], false);
    assert_eq!(file(&c, MOVIE, 3, "pgssub").await.unwrap(), b"pgssub");
    assert_eq!(file(&c, MOVIE, 4, "mks").await.unwrap(), [0, 255]);
    let from_start = c.get_subtitle_with_ticks("00000000-0000-0000-0000-000000000064", MOVIE, &4, &0, "mks", &GetSubtitleWithTicksParams::default()).await;
    assert_eq!(from_start.unwrap().to_vec(), [0, 255]);
    assert_eq!(file(&c, MOVIE, 3, "srt").await, None, "a picture is no text");
    assert_eq!(file(&c, EPISODE_1, 3, "pgssub").await, None);
}

#[tokio::test]
async fn looking_up_a_scene_needs_no_report() {
    let fake = start(0).await;
    let c = client(&fake);
    for (method, path) in [(Method::POST, "/Sessions/Playing/Ping"), (Method::DELETE, "/Videos/ActiveEncodings")] {
        assert_eq!(c.request(method, path, &[]).send().await.unwrap().status().as_u16(), 204, "{path}");
    }
    assert_eq!(json(&c, Method::GET, &format!("/Items/{EPISODE_1}")).await["UserData"]["PlayCount"], 0);
}
