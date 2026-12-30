//! The long season, Live TV and the orders over HTTP.

use std::time::Duration;

use fake_server::{Fake, TOKEN, start};
use jellyfin_api::generated::api::{GetEpisodesParams, GetItemsParams, GetLiveTvChannelsParams, GetLiveTvProgramsParams, GetPlaylistItemsParams, GetRecommendedProgramsParams, GetRecordingsParams, GetUserViewsParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind};
use jellyfin_api::{Client, DeviceInfo};
use serde_json::{Value, json};

fn client(fake: &Fake) -> Client {
    let c = Client::new(DeviceInfo { client: "Kurara".into(), device: "test".into(), device_id: "t".into(), version: "0".into() }).unwrap();
    c.set_base_url(format!("http://{}", fake.addr).parse().unwrap());
    c.set_token(Some(TOKEN.into()));
    c
}

fn id(n: u32) -> String {
    format!("{n:032x}")
}

fn names(items: &Option<Vec<BaseItemDto>>) -> Vec<&str> {
    items.iter().flatten().filter_map(|i| i.name.as_deref()).collect()
}

async fn order(fake: &Fake, what: &str, body: Value) -> u16 {
    reqwest::Client::new().post(format!("http://{}/fake/{what}", fake.addr)).json(&body).send().await.unwrap().status().as_u16()
}

async fn status(fake: &Fake, path: &str) -> u16 {
    reqwest::get(format!("http://{}{path}", fake.addr)).await.unwrap().status().as_u16()
}

/// The tab "Episodes" of the library: every episode, in parts.
#[tokio::test]
async fn the_episodes_of_a_library_come_in_parts() {
    let fake = start(0).await;
    let c = client(&fake);
    let ask = |kind, start, limit| GetItemsParams { parent_id: Some(id(11)), include_item_types: Some(vec![kind]), recursive: Some(true), start_index: Some(start), limit: Some(limit), ..Default::default() };
    let r = c.get_items(&ask(BaseItemKind::Episode, 10, 5)).await.unwrap();
    assert_eq!((r.total_record_count, r.start_index, r.items.unwrap().len()), (Some(12), Some(10), 2));
    assert_eq!(c.get_items(&ask(BaseItemKind::Series, 0, 5)).await.unwrap().total_record_count, Some(2));
    fake.more(200);
    fake.more(200);
    assert_eq!(c.get_items(&ask(BaseItemKind::Episode, 0, 100)).await.unwrap().total_record_count, Some(12 + 203), "once, although asked for twice");
}

#[tokio::test]
async fn a_long_season() {
    let fake = start(0).await;
    fake.more(200);
    let c = client(&fake);
    let ask = GetEpisodesParams { season_id: Some(id(2021)), ..Default::default() };
    let all = c.get_episodes(&id(202), &ask).await.unwrap();
    assert_eq!((all.total_record_count, names(&all.items)[199]), (Some(200), "Secret title 1x200"));
    let from = c.get_episodes(&id(202), &GetEpisodesParams { start_item_id: Some(id(5199)), limit: Some(3), ..Default::default() }).await.unwrap();
    assert_eq!(names(&from.items), ["Secret title 1x199", "Secret title 1x200", "Secret title 2x1"]);
    let season = c.get_item(&id(2021), &Default::default()).await.unwrap();
    assert_eq!(season.user_data.unwrap().unplayed_item_count, Some(197));
    assert_eq!(c.get_item(&id(5006), &Default::default()).await.unwrap().media_sources.unwrap().len(), 2);
    // Watched marks reach what was added too.
    c.request(reqwest::Method::POST, &format!("/UserPlayedItems/{}", id(2022)), &[]).send().await.unwrap();
    let next = c.get_next_up(&Default::default()).await.unwrap();
    assert_eq!(names(&next.items), ["Episode 3", "Episode 1"], "nothing follows the last one");
    let list = c.get_playlist_items(&id(6001), &GetPlaylistItemsParams { limit: Some(2), ..Default::default() }).await.unwrap();
    assert_eq!((list.total_record_count, names(&list.items)), (Some(5), vec!["Secret title 1x2", "Secret title 1x4"]));
}

#[tokio::test]
async fn live_tv() {
    let fake = start(0).await;
    let c = client(&fake);
    let views = async || names(&c.get_user_views(&GetUserViewsParams::default()).await.unwrap().items).len();
    assert_eq!(views().await, 2, "only for those who ask for it");
    assert_eq!(c.get_live_tv_channels(&Default::default()).await.unwrap().total_record_count, Some(0));
    fake.live_tv();
    assert_eq!(views().await, 3);
    let channels = c.get_live_tv_channels(&GetLiveTvChannelsParams { limit: Some(7), ..Default::default() }).await.unwrap();
    assert_eq!((channels.total_record_count, channels.items.as_ref().unwrap().len()), (Some(30), 7));
    assert!(channels.items.unwrap()[0].current_program.is_some());
    let now = c.get_recommended_programs(&GetRecommendedProgramsParams { is_airing: Some(true), ..Default::default() }).await.unwrap();
    assert_eq!(now.total_record_count, Some(30), "one on each channel");
    let films = |start| GetLiveTvProgramsParams { is_movie: Some(true), has_aired: Some(false), start_index: Some(start), limit: Some(100), ..Default::default() };
    let first = c.get_live_tv_programs(&films(0)).await.unwrap();
    assert!(first.total_record_count.unwrap() > 200 && first.items.as_ref().unwrap().iter().all(|p| p.is_movie == Some(true)));
    let one = first.items.unwrap()[0].id.clone().unwrap();
    assert_eq!(c.get_program(&one, &Default::default()).await.unwrap().name.as_deref(), Some("The Long Film"));
    // Only the second part fails.
    assert_eq!(order(&fake, "rule", json!({ "path": "/LiveTv/Programs?startIndex=100", "status": 500, "times": 1 })).await, 204);
    assert!(c.get_live_tv_programs(&films(0)).await.is_ok());
    assert!(c.get_live_tv_programs(&films(100)).await.is_err());
    assert!(c.get_live_tv_programs(&films(100)).await.is_ok());
    let recorded = c.get_recordings(&GetRecordingsParams::default()).await.unwrap().items.unwrap();
    assert_eq!(recorded.iter().filter(|r| r.r#type == Some(BaseItemKind::Episode)).count(), 4);
    assert_eq!(c.get_timers(&Default::default()).await.unwrap().items.unwrap().len(), 3);
}

#[tokio::test]
async fn orders_over_http() {
    let fake = start(0).await;
    assert_eq!(order(&fake, "rule", json!({ "path": "/UserViews", "status": 503 })).await, 204);
    assert_eq!(order(&fake, "rule", json!({ "path": "/Genres", "json": [7] })).await, 204);
    assert_eq!((status(&fake, "/UserViews").await, status(&fake, "/Genres").await), (503, 200));
    assert_eq!(order(&fake, "rule", json!({ "path": "/UserViews", "status": 9999 })).await, 400);
    // Silent for everything, and it still takes orders.
    order(&fake, "rule", json!({ "never": true })).await;
    assert!(tokio::time::timeout(Duration::from_millis(300), status(&fake, "/UserViews")).await.is_err());
    let seen: Value = serde_json::from_slice(&reqwest::get(format!("http://{}/fake/seen", fake.addr)).await.unwrap().bytes().await.unwrap()).unwrap();
    assert_eq!(seen.as_array().unwrap().len(), 3, "without the orders: {seen}");
    order(&fake, "clear", json!({})).await;
    assert_eq!(status(&fake, "/UserViews").await, 200);
}

#[tokio::test]
async fn a_file_in_parts() {
    let path = std::env::temp_dir().join(format!("fake-server-{}.bin", std::process::id()));
    std::fs::write(&path, b"0123456789").unwrap();
    let fake = start(0).await;
    let url = format!("http://{}/Items/{}/Download", fake.addr, id(5001));
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 404);
    fake.file(&path);
    let ask = async |range: &str| {
        let r = reqwest::Client::new().get(&url).header("Range", range).send().await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    };
    assert_eq!(ask("bytes=3-5").await, (206, "345".into()));
    assert_eq!(ask("bytes=8-").await, (206, "89".into()));
    assert_eq!(ask("bytes=10-").await.0, 416);
    assert_eq!(reqwest::get(&url).await.unwrap().text().await.unwrap(), "0123456789");
    std::fs::remove_file(path).unwrap();
}
