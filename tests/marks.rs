//! Watched and favourite, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::home::{Home, Timing};
use essefin_engine::jellyfin::live::News;
use essefin_engine::jellyfin::marks::MarkEvent;
use essefin_engine::jellyfin::session::Session;
use fake_server::Rule;
use jellyfin_api::models::BaseItemDto;
use tokio::sync::broadcast::Receiver;
use tokio::time::timeout;

const QUIET: Timing = Timing { late: Duration::from_millis(300), settle: Duration::from_secs(60), again: Duration::from_secs(60) };

async fn next<T: Clone>(events: &mut Receiver<T>) -> T {
    timeout(Duration::from_secs(5), events.recv()).await.expect("an event in time").unwrap()
}

/// What was told of item `n` until now, as (watched, favourite).
fn told(news: &mut Receiver<News>, n: u32) -> Vec<(Option<bool>, Option<bool>)> {
    let mut out = Vec::new();
    while let Ok(news) = news.try_recv() {
        let News::Message(m) = news else { continue };
        for e in m["Data"]["UserDataList"].as_array().into_iter().flatten().filter(|e| e["ItemId"] == id(n).as_str()) {
            out.push((e["Played"].as_bool(), e["IsFavorite"].as_bool()));
        }
    }
    out
}

async fn shown(s: &Arc<Session>, n: u32) -> (Home, impl Fn() -> Option<BaseItemDto>) {
    let home = Home::with(s.clone(), QUIET);
    let mut watch = home.watch();
    until(&mut watch, "the home page", |s| !s.loading).await;
    let of = move || watch.borrow().rows.iter().flat_map(|r| &r.items).find(|i| i.id == Some(id(n))).cloned();
    (home, of)
}

#[test]
fn a_mark_shows_before_the_server_answers() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let (_home, on_page) = shown(&s, 101).await;
        fake.rule(Rule { method: "POST", ..slow("/UserFavoriteItems/", 400) });
        s.marks.favorite(&item(&s, 101).await, true);
        soon("the mark on the home page", || on_page().unwrap().user_data.unwrap().is_favorite == Some(true)).await;
        assert_ne!(item(&s, 101).await.user_data.unwrap().is_favorite, Some(true), "the server does not have it yet");
        // A page that is opened now shows it too.
        let mut fresh = [item(&s, 101).await];
        s.marks.overlay(&mut fresh);
        assert_eq!(fresh[0].user_data.as_ref().unwrap().is_favorite, Some(true));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(item(&s, 101).await.user_data.unwrap().is_favorite, Some(true));
    });
}

#[test]
fn a_refused_mark_goes_back() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let (_home, on_page) = shown(&s, 101).await;
        let (mut events, mut news) = (s.marks.events(), s.live.listen());
        let before = on_page().unwrap().user_data.unwrap();
        assert!(before.playback_position_ticks > Some(0), "half watched");
        fake.rule(fails("/UserPlayedItems/", 500));
        s.marks.played(&item(&s, 101).await, true);
        assert_eq!(next(&mut events).await, MarkEvent::Say { text_key: "ItemNotUpdated", args: vec![], undo: None });
        soon("the old state", || on_page().unwrap().user_data.unwrap().playback_position_ticks == before.playback_position_ticks).await;
        assert_eq!(told(&mut news, 101), [(Some(true), None), (Some(false), None)]);
    });
}

#[test]
fn quick_presses_are_sent_one_after_the_other() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let film = item(&s, 103).await;
        fake.rule(Rule { method: "POST", ..slow("/UserFavoriteItems/", 200) });
        s.marks.favorite(&film, true);
        s.marks.favorite(&film, false);
        let sent = || fake.seen().into_iter().filter(|r| r.path.starts_with("/UserFavoriteItems/")).map(|r| r.method).collect::<Vec<_>>();
        soon("both requests", || sent().len() == 2).await;
        assert_eq!(sent(), ["POST", "DELETE"]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_ne!(item(&s, 103).await.user_data.unwrap().is_favorite, Some(true));
    });
}

#[test]
fn a_begun_series_is_asked_about() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let mut events = s.marks.events();
        let series = item(&s, 200).await;
        s.marks.played(&series, true);
        let MarkEvent::Ask { question, text_key, episodes } = next(&mut events).await else { panic!("no question") };
        assert_eq!((text_key, episodes), ("MarkAllEpisodesQuestion", 6));
        assert!(fake.seen().iter().all(|r| !r.path.starts_with("/UserPlayedItems/")), "nothing is changed before the answer");
        s.marks.go_on(question);
        s.marks.go_on(question);
        soon("the mark", || fake.seen().iter().any(|r| r.path.starts_with("/UserPlayedItems/"))).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(item(&s, 200).await.user_data.unwrap().unplayed_item_count, Some(0));
        assert_eq!(fake.seen().iter().filter(|r| r.path.starts_with("/UserPlayedItems/")).count(), 1);
    });
}

#[test]
fn earlier_episodes_are_marked_and_put_back() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let mut events = s.marks.events();
        let half = item(&s, 302).await.user_data.unwrap().playback_position_ticks;
        assert!(half > Some(0));
        s.marks.earlier_played(&item(&s, 304).await);
        let MarkEvent::Say { text_key: "EpisodesMarked", args, undo: Some(undo) } = next(&mut events).await else { panic!("not marked") };
        assert_eq!(args, ["3"]);
        for n in 301..=303 {
            assert_eq!(item(&s, n).await.user_data.unwrap().played, Some(true));
        }
        s.marks.undo(undo);
        soon("the undo", || fake.seen().iter().any(|r| r.path.ends_with("/UserData"))).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let back = item(&s, 302).await.user_data.unwrap();
        assert_eq!((back.played, back.playback_position_ticks), (Some(false), half));
        s.marks.undo(undo);
        // The first episode has none before it.
        s.marks.earlier_played(&item(&s, 301).await);
        assert_eq!(next(&mut events).await, MarkEvent::Say { text_key: "EarlierNoneLeft", args: vec![], undo: None });
    });
}

#[test]
fn an_episode_leaves_continue_watching_at_once() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let home = Home::with(s.clone(), QUIET);
        let mut watch = home.watch();
        let resume = |s: &essefin_engine::jellyfin::home::HomeState| s.rows.iter().find(|r| r.title_key == "HeaderContinueWatching").map(|r| r.items.iter().map(|i| i.id.clone().unwrap()).collect::<Vec<_>>());
        let first = until(&mut watch, "the home page", |s| !s.loading).await;
        assert!(resume(&first).unwrap().contains(&id(302)));
        let mut events = s.marks.events();
        s.marks.forget_position(&item(&s, 302).await);
        let MarkEvent::Say { text_key: "RemovedFromResume", undo: Some(undo), .. } = next(&mut events).await else { panic!("not removed") };
        until(&mut watch, "the row without it", |s| !s.loading && resume(s).is_none_or(|ids| !ids.contains(&id(302)))).await;
        s.marks.undo(undo);
        until(&mut watch, "the episode again", |s| resume(s).is_some_and(|ids| ids.contains(&id(302)))).await;
    });
}

// ------------------------------------------------------------------ many at once

fn some(range: std::ops::Range<u32>) -> Vec<BaseItemDto> {
    range.map(|n| BaseItemDto { id: Some(id(n)), ..Default::default() }).collect()
}

#[test]
fn many_marks_are_told_at_once_and_sent_a_few_at_a_time() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let mut news = s.live.listen();
        fake.rule(Rule { path: "/UserPlayedItems/".into(), delay: Duration::from_millis(50), answer: fake_server::Answer::Json(serde_json::json!({})), ..Default::default() });
        let began = std::time::Instant::now();
        s.marks.all_played(&some(1000..1040), true);
        let News::Message(m) = next(&mut news).await else { panic!("no message") };
        assert_eq!(m["Data"]["UserDataList"].as_array().unwrap().len(), 40);
        assert!(news.try_recv().is_err(), "one message says it all");
        let sent = || fake.seen().iter().filter(|r| r.path.starts_with("/UserPlayedItems/")).count();
        soon("every mark", || sent() == 40).await;
        // Ten times four with 50 ms each; the last four are only on their way.
        assert!(began.elapsed() >= Duration::from_millis(400), "{:?}", began.elapsed());
    });
}

#[test]
fn many_refused_marks_are_said_once() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let (mut events, mut news) = (s.marks.events(), s.live.listen());
        fake.rule(Rule { path: "/UserPlayedItems/".into(), answer: fake_server::Answer::Json(serde_json::json!({})), ..Default::default() });
        fake.rule(fails(&format!("/UserPlayedItems/{}", id(1003)), 500));
        fake.rule(fails(&format!("/UserPlayedItems/{}", id(1005)), 500));
        s.marks.all_played(&some(1000..1010), true);
        assert_eq!(next(&mut events).await, MarkEvent::Say { text_key: "ItemNotUpdated", args: vec![], undo: None });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(events.try_recv().is_err());
        assert_eq!(told(&mut news, 1003), [(Some(true), None), (Some(false), None)]);
        s.marks.all_played(&some(1000..1001), false);
        assert_eq!(told(&mut news, 1000), [(Some(false), None)]);
    });
}

/// Everything looks watched at once, so nobody waits for it before leaving.
#[test]
fn marks_on_their_way_are_sent_before_a_sign_out() {
    run(async {
        let fake = server().await;
        let (sign_in, s) = signed_in_by(&fake).await;
        fake.rule(Rule { method: "POST", ..slow("/UserPlayedItems/", 60) });
        let films: Vec<BaseItemDto> = (1001..1021).map(|n| BaseItemDto { id: Some(id(n)), ..Default::default() }).collect();
        s.marks.all_played(&films, true);
        sign_in.sign_out();
        soon("the end of the session", || !asked(&fake, "/Sessions/Logout").is_empty()).await;
        let seen: Vec<String> = fake.seen().into_iter().map(|r| r.path).filter(|p| p.starts_with("/UserPlayedItems/") || p == "/Sessions/Logout").collect();
        assert_eq!((seen.len(), seen.last().map(String::as_str)), (21, Some("/Sessions/Logout")), "{seen:?}");
        assert!(s.client.token().is_none());
    });
}

#[test]
fn the_end_of_the_program_waits_for_marks() {
    run(async {
        let fake = server().await;
        let (sign_in, s) = signed_in_by(&fake).await;
        fake.rule(Rule { method: "POST", ..slow("/UserPlayedItems/", 60) });
        let films: Vec<BaseItemDto> = (1001..1021).map(|n| BaseItemDto { id: Some(id(n)), ..Default::default() }).collect();
        s.marks.all_played(&films, true);
        assert!(tokio::task::spawn_blocking(move || sign_in.finish(Duration::from_secs(5))).await.unwrap());
        assert_eq!(fake.seen().iter().filter(|r| r.path.starts_with("/UserPlayedItems/")).count(), 20);
    });
}
