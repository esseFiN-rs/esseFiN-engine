//! The fake server as the app sees it: through the app's own client and web socket.

use std::time::{Duration, Instant};

use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID, start};
use jellyfin_api::ws::WsEvent;
use jellyfin_api::{Client, DeviceInfo};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

const MOVIE: &str = "00000000000000000000000000000064";
const EPISODE_1: &str = "0000000000000000000000000000012d";
const EPISODE_2: &str = "0000000000000000000000000000012e";
const SEASON: &str = "000000000000000000000000000007d1";
const SERIES: &str = "000000000000000000000000000000c8";

fn client(fake: &Fake) -> Client {
    client_of(fake, "t")
}

fn client_of(fake: &Fake, device: &str) -> Client {
    let c = Client::new(DeviceInfo { client: "Kurara".into(), device: "test".into(), device_id: device.into(), version: "0".into() }).unwrap();
    c.set_base_url(format!("http://{}", fake.addr).parse().unwrap());
    c.set_token(Some(TOKEN.into()));
    c
}

/// Status and body.
async fn ask(c: &Client, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut r = c.request(method, path, &[]);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().await.unwrap();
    let status = r.status().as_u16();
    (status, serde_json::from_slice(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
}

async fn get(c: &Client, path: &str) -> (u16, Value) {
    ask(c, Method::GET, path, None).await
}

async fn data(c: &Client, id: &str) -> Value {
    get(c, &format!("/Items/{id}")).await.1["UserData"].clone()
}

fn ids(v: &Value) -> Vec<&str> {
    v["Items"].as_array().unwrap().iter().map(|i| i["Id"].as_str().unwrap()).collect()
}

/// The next message of this type, with its data.
async fn next(events: &mut UnboundedReceiver<WsEvent>, kind: &str) -> Value {
    let wait = async {
        loop {
            match events.recv().await.expect("the socket is open") {
                WsEvent::Message { message_type, raw, .. } if message_type == kind => return raw["Data"].clone(),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap_or_else(|_| panic!("no {kind}"))
}

#[tokio::test]
async fn spawn_serves_as_before() {
    let addr = fake_server::spawn(0).await;
    let other = start(0).await;
    let c = client(&other);
    let (_, info) = get(&c, "/System/Info").await;
    assert_eq!(info["LocalAddress"], format!("http://{}", other.addr), "each server names its own address");
    c.set_base_url(format!("http://{addr}").parse().unwrap());
    let (_, info) = get(&c, "/System/Info").await;
    assert_eq!((&info["LocalAddress"], &info["Id"]), (&json!(format!("http://{addr}")), &json!(SERVER_ID)));
    c.set_token(Some("another".into()));
    assert_eq!(get(&c, "/System/Info").await.0, 401);
    for path in ["/UserViews", "/UserItems/Resume", "/Shows/NextUp", "/Items", &format!("/Shows/{SERIES}/Seasons"), &format!("/Shows/{SERIES}/Episodes"), &format!("/Items/{MOVIE}/Similar")] {
        assert!(!ids(&get(&c, path).await.1).is_empty(), "{path}");
    }
    assert_eq!(get(&c, "/Items/Latest").await.1.as_array().unwrap().len(), 10);
    assert_eq!(get(&c, "/nothing/here").await.0, 404);
}

#[tokio::test]
async fn a_rule_delays_fails_and_replaces() {
    let fake = start(0).await;
    let c = client(&fake);
    fake.rule(Rule { path: "/UserViews".into(), delay: Duration::from_millis(500), ..Default::default() });
    fake.rule(Rule { path: "/Items/Latest".into(), answer: Answer::Status(500), ..Default::default() });
    fake.rule(Rule { path: "/Sessions".into(), answer: Answer::Json(json!([1])), ..Default::default() });
    let begin = Instant::now();
    let ((slow, views), _) = tokio::join!(get(&c, "/UserViews"), async {
        assert_eq!(get(&c, "/Users/Me").await.0, 200);
        assert!(begin.elapsed() < Duration::from_millis(500), "a slow answer holds up nobody else");
    });
    assert!(begin.elapsed() >= Duration::from_millis(500));
    assert_eq!((slow, ids(&views).len()), (200, 2), "late, but the usual answer");
    assert_eq!(get(&c, "/Items/Latest").await, (500, Value::Null));
    assert_eq!(get(&c, "/Sessions").await, (200, json!([1])));
    fake.clear();
    assert_eq!(get(&c, "/Items/Latest").await.0, 200);
}

#[tokio::test]
async fn a_rule_is_picked_by_method_path_and_query_and_the_newest_wins() {
    let fake = start(0).await;
    let c = client(&fake);
    let status = |method, path: &str, code| Rule { method, path: path.into(), answer: Answer::Status(code), ..Default::default() };
    fake.rule(status("", "/Items", 500));
    fake.rule(status("GET", "/Items/Latest?parentId=0a", 503));
    fake.rule(status("DELETE", "/Items/Latest", 403));
    assert_eq!(get(&c, "/Items").await.0, 500);
    assert_eq!(get(&c, "/Items/Latest?limit=3&parentId=0a").await.0, 503);
    assert_eq!(get(&c, "/Items/Latest?parentId=0b").await.0, 500);
    assert_eq!(get(&c, "/UserViews").await.0, 200);
}

#[tokio::test]
async fn a_rule_ends_after_its_times() {
    let fake = start(0).await;
    let c = client(&fake);
    fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Status(404), ..Default::default() });
    fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Status(500), times: Some(2), ..Default::default() });
    let mut got = Vec::new();
    for _ in 0..4 {
        got.push(get(&c, "/UserViews").await.0);
    }
    assert_eq!(got, [500, 500, 404, 404]);
}

#[tokio::test]
async fn no_answer_at_all() {
    let fake = start(0).await;
    let c = client(&fake);
    fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Never, times: Some(1), ..Default::default() });
    tokio::select! {
        r = get(&c, "/UserViews") => panic!("answered: {r:?}"),
        () = async {
            while fake.seen().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        } => {}
    }
    assert_eq!(get(&c, "/UserViews").await.0, 200);
    assert_eq!(fake.seen().len(), 2, "the one without an answer was seen");
}

#[tokio::test]
async fn every_request_is_seen_in_order() {
    let fake = start(0).await;
    let c = client(&fake);
    fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Status(500), ..Default::default() });
    get(&c, "/Items?ids=1&fields=x").await;
    get(&c, "/UserViews").await;
    ask(&c, Method::POST, "/Sessions/Playing/Progress", Some(json!({ "ItemId": MOVIE }))).await;
    let seen = fake.seen();
    let short: Vec<_> = seen.iter().map(|s| (s.method.as_str(), s.path.as_str(), s.query.as_str(), s.body.as_str())).collect();
    assert_eq!(short, [
        ("GET", "/Items", "ids=1&fields=x", ""),
        ("GET", "/UserViews", "", ""),
        ("POST", "/Sessions/Playing/Progress", "", format!("{{\"ItemId\":\"{MOVIE}\"}}").as_str()),
    ]);
    assert!(seen[0].auth.as_ref().unwrap().contains(TOKEN));
    fake.clear();
    assert!(fake.seen().is_empty());
}

#[tokio::test]
async fn watched_marks_come_back_over_the_socket_as_one_message() {
    let fake = start(0).await;
    let c = client(&fake);
    let (_ws, mut events) = jellyfin_api::ws::spawn(c.clone());
    next(&mut events, "ForceKeepAlive").await;
    assert_eq!(fake.sockets(), 1);

    let begin = Instant::now();
    for id in [EPISODE_1, EPISODE_2] {
        let (status, d) = ask(&c, Method::POST, &format!("/UserPlayedItems/{id}"), None).await;
        assert_eq!((status, &d["Played"], &d["PlayCount"], &d["PlaybackPositionTicks"]), (200, &json!(true), &json!(1), &json!(0)));
    }
    let change = next(&mut events, "UserDataChanged").await;
    assert!(begin.elapsed() >= Duration::from_millis(500));
    assert_eq!(change["UserId"], USER_ID);
    let list: Vec<_> = change["UserDataList"].as_array().unwrap().iter().map(|d| (d["ItemId"].as_str().unwrap(), d["Played"].as_bool().unwrap())).collect();
    assert_eq!(list, [(EPISODE_1, true), (EPISODE_2, true), (SEASON, false)]);

    assert_eq!(data(&c, SEASON).await["UnplayedItemCount"], 4);
    assert_eq!(data(&c, SERIES).await["UnplayedItemCount"], 4);
    assert_eq!(ids(&get(&c, &format!("/Shows/NextUp?seriesId={SERIES}")).await.1), ["0000000000000000000000000000012f"]);
    assert!(!ids(&get(&c, "/UserItems/Resume").await.1).contains(&EPISODE_2), "watched: nothing left to resume");
}

#[tokio::test]
async fn a_message_can_be_pushed() {
    let fake = start(0).await;
    let (_ws, mut events) = jellyfin_api::ws::spawn(client(&fake));
    next(&mut events, "ForceKeepAlive").await;
    fake.push(json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": ["1"] } }));
    assert_eq!(next(&mut events, "LibraryChanged").await["ItemsAdded"], json!(["1"]));
}

#[tokio::test]
async fn playing_moves_the_position_and_the_end_is_watched() {
    let fake = start(0).await;
    let c = client(&fake);
    let report = async |what: &str, body: Value| assert_eq!(ask(&c, Method::POST, &format!("/Sessions/Playing{what}"), Some(body)).await.0, 204);
    let minute = 600_000_000i64;
    report("", json!({ "ItemId": EPISODE_1 })).await;
    let d = data(&c, EPISODE_1).await;
    assert_eq!((&d["PlayCount"], &d["Played"]), (&json!(1), &json!(false)));
    assert!(d["LastPlayedDate"].is_string());
    report("/Progress", json!({ "ItemId": EPISODE_1, "PositionTicks": minute })).await;
    assert_eq!(data(&c, EPISODE_1).await["PlaybackPositionTicks"], minute);
    // Another way to write the id.
    report("/Stopped", json!({ "ItemId": "00000000-0000-0000-0000-00000000012D", "PositionTicks": 2 * minute })).await;
    let d = data(&c, EPISODE_1).await;
    assert_eq!((&d["PlaybackPositionTicks"], d["PlayedPercentage"].as_f64().unwrap().round()), (&json!(2 * minute), 44.0));
    assert!(ids(&get(&c, "/UserItems/Resume").await.1).contains(&EPISODE_1));
    report("/Stopped", json!({ "ItemId": EPISODE_1, "PositionTicks": 0, "Failed": true })).await;
    assert_eq!(data(&c, EPISODE_1).await["PlaybackPositionTicks"], 2 * minute, "a failed start changes nothing");
    report("/Stopped", json!({ "ItemId": EPISODE_1, "PositionTicks": minute * 44 / 10 })).await;
    let d = data(&c, EPISODE_1).await;
    assert_eq!((&d["PlaybackPositionTicks"], &d["Played"]), (&json!(0), &json!(true)));
}

#[tokio::test]
async fn marks_can_be_set_and_put_back() {
    let fake = start(0).await;
    let c = client(&fake);
    let before = data(&c, EPISODE_2).await;
    // A season marks its episodes, and only its own.
    ask(&c, Method::POST, &format!("/UserPlayedItems/{SEASON}"), None).await;
    assert_eq!(data(&c, SERIES).await["Played"], true);
    assert_eq!(data(&c, "000000000000000000000000000000c9").await["UnplayedItemCount"], 6);
    let body = json!({ "PlaybackPositionTicks": before["PlaybackPositionTicks"], "PlayCount": 0, "Played": false });
    ask(&c, Method::POST, &format!("/UserItems/{EPISODE_2}/UserData"), Some(body)).await;
    let after = data(&c, EPISODE_2).await;
    for field in ["PlaybackPositionTicks", "PlayCount", "Played", "PlayedPercentage"] {
        assert_eq!(after[field], before[field], "{field}");
    }
    // A favourite keeps the rest; a request that fails changes nothing.
    fake.rule(Rule { method: "DELETE", path: "/UserFavoriteItems".into(), answer: Answer::Status(500), ..Default::default() });
    let (_, d) = ask(&c, Method::POST, &format!("/UserFavoriteItems/{EPISODE_2}"), None).await;
    assert_eq!((&d["IsFavorite"], &d["PlaybackPositionTicks"]), (&json!(true), &before["PlaybackPositionTicks"]));
    ask(&c, Method::DELETE, &format!("/UserFavoriteItems/{EPISODE_2}"), None).await;
    assert_eq!(data(&c, EPISODE_2).await["IsFavorite"], true);
    assert_eq!(ask(&c, Method::POST, "/UserPlayedItems/ffff", None).await.0, 404);
}

/// What a user sets is there when asked again, for that user only.
#[tokio::test]
async fn settings_are_kept_per_user() {
    let fake = fake_server::start(0).await;
    let c = client(&fake);
    let other = "00000000000000000000000000000002";
    let mut cfg = c.get_user_by_id(other).await.unwrap().configuration.unwrap();
    assert_eq!(cfg.enable_next_episode_auto_play, Some(true));
    cfg.enable_next_episode_auto_play = Some(false);
    let p = jellyfin_api::generated::api::UpdateUserConfigurationParams { user_id: Some(other.into()) };
    c.update_user_configuration(&p, &cfg).await.unwrap();
    assert_eq!(c.get_user_by_id(other).await.unwrap().configuration.unwrap(), cfg);
    assert_eq!(fake.state().configuration(fake_server::USER_ID)["EnableNextEpisodeAutoPlay"], true);
}

#[tokio::test]
async fn quick_connect_waits_for_its_approval() {
    let fake = start(0).await;
    let c = client(&fake);
    c.set_token(None);
    let asked = c.initiate_quick_connect().await.unwrap();
    let (secret, code) = (asked.secret.unwrap(), asked.code.unwrap());
    assert_eq!((code.len(), asked.authenticated), (6, Some(false)));
    let body = jellyfin_api::models::QuickConnectDto { secret: Some(secret.clone()) };
    assert_eq!(c.get_quick_connect_state(&secret).await.unwrap().authenticated, Some(false));
    assert_eq!(c.authenticate_with_quick_connect(&body).await.unwrap_err().status().unwrap().as_u16(), 401);

    assert!(!fake.approve_quick_connect("nobody asked"));
    assert!(fake.approve_quick_connect(&code));
    assert_eq!(c.get_quick_connect_state(&secret).await.unwrap().authenticated, Some(true));
    assert_eq!(c.authenticate_with_quick_connect(&body).await.unwrap().access_token.as_deref(), Some(TOKEN));

    // A request is good for one sign-in, and one that nobody made is not known.
    for unknown in [secret.as_str(), "something else"] {
        assert_eq!(c.get_quick_connect_state(unknown).await.unwrap_err().status().unwrap().as_u16(), 404);
    }
}

#[tokio::test]
async fn revoked_tokens_are_refused_until_the_next_sign_in() {
    let fake = start(0).await;
    let c = client(&fake);
    assert!(c.get_system_info().await.is_ok() && c.get_current_user().await.is_ok());
    fake.revoke_tokens();
    assert!(c.get_system_info().await.unwrap_err().is_unauthorized());
    assert!(c.get_current_user().await.unwrap_err().is_unauthorized());
    assert!(c.get_public_system_info().await.is_ok(), "for that nobody needs to be signed in");
    let body = jellyfin_api::models::AuthenticateUserByName { username: Some("demo".into()), pw: Some(String::new()) };
    c.authenticate_user_by_name(&body).await.unwrap();
    assert!(c.get_system_info().await.is_ok());
}

struct Viewer {
    client: Client,
    _ws: jellyfin_api::ws::WsHandle,
    events: UnboundedReceiver<WsEvent>,
}

/// One more player with a web socket.
async fn viewer(fake: &Fake, device: &str) -> Viewer {
    let client = client_of(fake, device);
    let (ws, mut events) = jellyfin_api::ws::spawn(client.clone());
    next(&mut events, "ForceKeepAlive").await;
    Viewer { client, _ws: ws, events }
}

impl Viewer {
    async fn asks(&self, what: &str, body: Value) {
        let (status, _) = ask(&self.client, Method::POST, &format!("/SyncPlay/{what}"), Some(body)).await;
        assert!(status == 200 || status == 204, "{what}: {status}");
    }

    async fn command(&mut self) -> Value {
        next(&mut self.events, "SyncPlayCommand").await
    }

    /// The next update of this kind.
    async fn update(&mut self, kind: &str) -> Value {
        loop {
            let u = next(&mut self.events, "SyncPlayGroupUpdate").await;
            if u["Type"] == kind {
                return u["Data"].clone();
            }
        }
    }

    async fn is_ready(&self, entry: &Value, ms: i64) {
        self.asks("Ready", json!({ "When": "2026-01-01T00:00:00Z", "PositionTicks": ms * 10_000, "IsPlaying": false, "PlaylistItemId": entry })).await;
    }
}

#[tokio::test]
async fn a_group_waits_for_everybody_and_then_plays() {
    let fake = start(0).await;
    let (mut one, mut two) = (viewer(&fake, "one").await, viewer(&fake, "two").await);
    one.asks("New", json!({ "GroupName": "Evening" })).await;
    let group = one.update("GroupJoined").await;
    assert_eq!((&group["GroupName"], &group["Participants"]), (&json!("Evening"), &json!(["demo"])));
    two.asks("Join", json!({ "GroupId": group["GroupId"] })).await;
    assert_eq!(one.update("UserJoined").await, "Ben");
    assert_eq!(two.update("GroupJoined").await["Participants"], json!(["demo", "Ben"]));
    assert_eq!(get(&two.client, "/SyncPlay/List").await.1[0]["Participants"], json!(["demo", "Ben"]));

    one.asks("SetNewQueue", json!({ "PlayingQueue": [EPISODE_1, EPISODE_2], "PlayingItemPosition": 0, "StartPositionTicks": 50_000_000 })).await;
    let queue = two.update("PlayQueue").await;
    assert_eq!((&queue["Playlist"][0]["ItemId"], &queue["PlayingItemIndex"], &queue["StartPositionTicks"]), (&json!(EPISODE_1), &json!(0), &json!(50_000_000)));
    let entry = queue["Playlist"][0]["PlaylistItemId"].clone();
    one.is_ready(&entry, 5_000).await;
    assert_eq!(fake.group().unwrap().state, "Waiting");
    two.is_ready(&entry, 5_000).await;
    let (a, b) = (two.command().await, loop {
        // (The first one was told to wait, and at the start that nothing plays.)
        let c = one.command().await;
        if c["Command"] == "Unpause" {
            break c;
        }
    });
    let a = if a["Command"] == "Unpause" { a } else { two.command().await };
    assert_eq!((&a["Command"], &a["PositionTicks"], &a["When"]), (&json!("Unpause"), &json!(50_000_000), &b["When"]), "the same moment for both");
    assert_eq!(fake.group().unwrap().state, "Playing");

    // The next one, once: who asks late has another entry.
    one.asks("NextItem", json!({ "PlaylistItemId": entry })).await;
    two.asks("NextItem", json!({ "PlaylistItemId": entry })).await;
    assert_eq!(fake.group().unwrap().at, 1);

    // Who loses the web socket is out.
    fake.cut(Some("two"));
    assert_eq!(one.update("UserLeft").await, "Ben");
    one.asks("Leave", json!({})).await;
    assert_eq!(fake.group(), None);
    two.asks("Pause", json!({})).await;
}
