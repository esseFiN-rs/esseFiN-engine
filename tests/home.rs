//! The home service, against the pretend server.

use std::sync::Arc;
use std::time::{Duration, Instant};

use essefin_engine::jellyfin::connection::{ConnectionMode, ServerInfo};
use essefin_engine::jellyfin::home::sections::From;
use essefin_engine::jellyfin::home::{Home, HomeState, Timing};
use essefin_engine::jellyfin::session::{Session, save_server};
use essefin_engine::jellyfin::sign_in::{Options, SignIn, SignInState};
use essefin_engine::jellyfin::tokens::{MemoryTokens, TokenStore};
use essefin_engine::runtime;
use essefin_engine::settings::storage::Storage;
use essefin_engine::settings::user::HomeBanner;
use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID};
use jellyfin_api::DeviceInfo;
use media_rules::problem::LoadProblem;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::sleep;

fn run(test: impl Future<Output = ()>) {
    runtime::handle().block_on(test);
}

async fn signed_in(fake: &Fake) -> Arc<Session> {
    let (storage, tokens) = (Storage::in_memory(), Arc::new(MemoryTokens::default()));
    save_server(&storage, ServerInfo {
        id: SERVER_ID.into(),
        manual_address: Some(format!("http://{}", fake.addr)),
        last_connection_mode: Some(ConnectionMode::Manual),
        user_id: Some(USER_ID.into()),
        access_token: Some(TOKEN.into()),
        ..Default::default()
    });
    tokens.set(SERVER_ID, TOKEN).unwrap();
    let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
    let s = SignIn::with(storage, tokens, device, Options { look_for_servers: false, ..Default::default() });
    let mut watch = s.watch();
    s.start();
    let state = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| matches!(s, SignInState::SignedIn(_)))).await.expect("signed in in time").unwrap().clone();
    let SignInState::SignedIn(session) = state else { unreachable!() };
    session
}

/// Nothing happens by itself unless a test is about that.
const QUIET: Timing = Timing { late: Duration::from_millis(300), settle: Duration::from_secs(60), again: Duration::from_secs(60) };

fn ids(s: &HomeState) -> Vec<&str> {
    s.rows.iter().map(|r| r.id.as_str()).collect()
}

async fn until(watch: &mut watch::Receiver<HomeState>, what: &str, fits: impl Fn(&HomeState) -> bool) -> HomeState {
    if let Ok(s) = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| fits(s))).await {
        return s.unwrap().clone();
    }
    let s = watch.borrow();
    panic!("waited for {what}, but there is {:?}, loading: {}, problem: {:?}", ids(&s), s.loading, s.problem);
}

/// Waits for something that is no state, five seconds at most.
async fn soon(what: &str, is_so: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !is_so() {
        assert!(Instant::now() < end, "waited for {what}");
        sleep(Duration::from_millis(5)).await;
    }
}

async fn loaded(watch: &mut watch::Receiver<HomeState>) -> HomeState {
    until(watch, "the end of loading", |s| !s.loading).await
}

fn requests(fake: &Fake) -> usize {
    fake.seen().iter().filter(|r| !r.path.starts_with("/socket")).count()
}

fn watched(item: &str) -> Value {
    json!({ "MessageType": "UserDataChanged", "Data": { "UserId": USER_ID, "UserDataList": [{ "ItemId": item, "Played": true, "PlayedPercentage": 100.0, "IsFavorite": true }] } })
}

fn is_played(s: &HomeState, item: &str) -> bool {
    s.rows.iter().flat_map(|r| &r.items).filter(|i| i.id.as_deref() == Some(item)).all(|i| i.user_data.as_ref().and_then(|u| u.played) == Some(true))
}

fn row<'a>(s: &'a HomeState, id: &str) -> Option<&'a essefin_engine::jellyfin::home::sections::Row> {
    s.rows.iter().find(|r| r.id == id)
}

#[test]
fn the_rows_come_in_the_users_order() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::with(session.clone(), QUIET);
        let s = loaded(&mut home.watch()).await;
        let rows = ids(&s);
        assert_eq!(rows[..3], ["smalllibrarytiles", "resume", "nextup"]);
        assert!(rows.len() > 3 && rows[3..].iter().all(|r| r.starts_with("latest-")), "{rows:?}");
        assert!(!s.libraries.is_empty());
        assert!(s.spotlight.is_some() && !s.spotlight_pending);
        assert_eq!(s.problem, None);

        session.settings.set("homesection0", Some("nextup"), true);
        session.settings.set("homesection1", Some("smalllibrarytiles"), true);
        home.refresh();
        until(&mut home.watch(), "the new order", |s| ids(s).starts_with(&["nextup", "smalllibrarytiles"])).await;
    });
}

/// What was asked for the banner: one thing to go on with, one next episode, the newest with a wide
/// picture, and what is new in all libraries.
fn asked_for_the_banner(fake: &Fake) -> [usize; 4] {
    let all = fake.seen();
    let count = |path: &str, words: &[&str]| all.iter().filter(|r| r.path == path && words.iter().all(|w| r.query.contains(w))).count();
    let in_all = count("/Items/Latest", &["includeItemTypes=Movie,Series"]) + count("/Items/Latest", &["includeItemTypes=Movie%2CSeries"]);
    [count("/UserItems/Resume", &["limit=1&"]), count("/Shows/NextUp", &["limit=1&"]), count("/Items", &["imageTypes=Backdrop"]), in_all]
}

#[test]
fn the_banner_is_what_the_user_wants_there() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let top = |s: &HomeState| s.spotlight.as_ref().map(|t| (t.from, t.item.id.clone().unwrap()));
        let load = async || {
            fake.clear();
            loaded(&mut Home::with(session.clone(), QUIET).watch()).await
        };
        assert_eq!(session.settings.home_banner(), HomeBanner::Continue);
        let usual = load().await;
        assert_eq!((top(&usual).unwrap().0, asked_for_the_banner(&fake)), (From::Resume, [1, 0, 0, 0]));
        // A word of another program.
        session.settings.set("homeBanner", Some("everything"), true);
        assert_eq!((top(&load().await), asked_for_the_banner(&fake)), (top(&usual), [1, 0, 0, 0]));

        session.settings.set_home_banner(HomeBanner::Newest);
        let newest = load().await;
        assert_eq!((top(&newest).unwrap().0, asked_for_the_banner(&fake)), (From::Newest, [0, 0, 0, 1]));
        let asked = fake.seen().into_iter().find(|r| r.path == "/Items/Latest" && r.query.contains("includeItemTypes")).unwrap();
        assert!(asked.query.contains(USER_ID) && !asked.query.contains("parentId"), "{}", asked.query);

        session.settings.set_home_banner(HomeBanner::Off);
        fake.clear();
        let home = Home::with(session.clone(), QUIET);
        assert!(!home.watch().borrow().spotlight_pending, "no place is kept for it");
        let none = loaded(&mut home.watch()).await;
        assert_eq!((top(&none), none.spotlight_pending, asked_for_the_banner(&fake)), (None, false, [0; 4]));
        assert_eq!(ids(&none), ids(&usual));
        assert_eq!(session.settings.get("homeBanner", true).as_deref(), Some("off"));
    });
}

#[test]
fn the_newest_without_a_wide_picture_is_passed_over() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        session.settings.set_home_banner(HomeBanner::Newest);
        let film = |id: &str, wide: &[&str]| json!({ "Id": id, "Name": id, "Type": "Movie", "BackdropImageTags": wide });
        let of_all = Rule { path: "/Items/Latest?includeItemTypes".into(), ..Default::default() };
        fake.rule(Rule { answer: Answer::Json(json!([film("a", &[]), film("b", &["tag"]), film("c", &["tag"])])), ..of_all.clone() });
        let home = Home::with(session, QUIET);
        let s = loaded(&mut home.watch()).await;
        assert_eq!(s.spotlight.unwrap().item.id.as_deref(), Some("b"));
        // None at all: no banner, and nothing is wrong.
        fake.rule(Rule { answer: Answer::Json(json!([film("a", &[])])), ..of_all.clone() });
        home.refresh();
        let s = until(&mut home.watch(), "the banner to go", |s| s.spotlight.is_none() && !s.loading).await;
        assert!(!s.spotlight_pending && s.problem.is_none() && !s.rows.is_empty());
    });
}

#[test]
fn the_banner_goes_and_comes_back_as_it_is_set() {
    run(async {
        let folder = folder("banner");
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::kept(session.clone(), QUIET, folder.clone());
        let mut watch = home.watch();
        assert!(loaded(&mut watch).await.spotlight.is_some());
        soon("the copy", || copies(&folder) == 1).await;
        session.settings.set_home_banner(HomeBanner::Off);
        until(&mut watch, "the banner to go", |s| s.spotlight.is_none()).await;
        session.settings.set_home_banner(HomeBanner::Newest);
        until(&mut watch, "the newest", |s| s.spotlight.as_ref().is_some_and(|t| t.from == From::Newest)).await;
        loaded(&mut watch).await;
        home.forget();
        soon("nothing", || copies(&folder) == 0).await;

        // Switched off elsewhere since the last start: the copy still has one.
        session.settings.set_home_banner(HomeBanner::Continue);
        let home = Home::kept(session.clone(), QUIET, folder.clone());
        loaded(&mut home.watch()).await;
        soon("the copy", || copies(&folder) == 1).await;
        drop(home);
        session.settings.set_home_banner(HomeBanner::Off);
        fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Never, ..Default::default() });
        let home = Home::kept(session, QUIET, folder.clone());
        let s = until(&mut home.watch(), "the copy", |s| !s.rows.is_empty()).await;
        assert!(s.spotlight.is_none() && !s.spotlight_pending);
        let _ = std::fs::remove_dir_all(&folder);
    });
}

#[test]
fn a_slow_row_does_not_hold_back_the_ones_above_it() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        fake.rule(Rule { path: "/Items/Latest".into(), answer: Answer::Never, ..Default::default() });
        let (home, began) = (Home::with(session, QUIET), Instant::now());
        let s = until(&mut home.watch(), "the rows above", |s| row(s, "resume").is_some()).await;
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        assert!(s.loading);
    });
}

#[test]
fn a_slow_row_at_the_top_is_left_out_after_a_while() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        fake.rule(Rule { path: "/UserItems/Resume".into(), answer: Answer::Never, ..Default::default() });
        let home = Home::with(session, QUIET);
        let s = until(&mut home.watch(), "the rows below", |s| row(s, "nextup").is_some()).await;
        assert!(row(&s, "resume").is_none() && s.loading);
        assert!(s.spotlight.is_none() && s.spotlight_pending, "its place is kept");
    });
}

#[test]
fn a_failed_refresh_keeps_what_was_there() {
    run(async {
        let fake = fake_server::start(0).await;
        let home = Home::with(signed_in(&fake).await, QUIET);
        let mut watch = home.watch();
        let before = loaded(&mut watch).await;
        fake.rule(Rule { path: "/UserItems/Resume".into(), answer: Answer::Status(500), ..Default::default() });
        fake.rule(Rule { path: "/UserViews".into(), answer: Answer::Status(500), ..Default::default() });
        home.refresh();
        let after = until(&mut watch, "a problem", |s| s.problem.is_some()).await;
        assert_eq!((ids(&after), after.problem), (ids(&before), Some(LoadProblem::Server)));
        assert_eq!(after.libraries.len(), before.libraries.len());
        assert!(after.spotlight.is_some());
        fake.clear();
        home.refresh();
        until(&mut watch, "the end of it", |s| s.problem.is_none() && !s.loading).await;
    });
}

#[test]
fn a_server_that_only_fails_is_a_problem_and_no_empty_home() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        fake.rule(Rule { answer: Answer::Status(500), ..Default::default() });
        let home = Home::with(session, QUIET);
        let s = loaded(&mut home.watch()).await;
        assert_eq!((s.rows.len(), s.problem, s.spotlight_pending), (0, Some(LoadProblem::Server), false));
    });
}

#[test]
fn what_did_not_come_is_asked_for_again() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        fake.rule(Rule { path: "/Shows/NextUp".into(), answer: Answer::Status(503), times: Some(1), ..Default::default() });
        let home = Home::with(session, Timing { again: Duration::from_millis(200), ..QUIET });
        let mut watch = home.watch();
        assert_eq!(until(&mut watch, "a problem", |s| s.problem.is_some()).await.rows.len(), loaded(&mut watch).await.rows.len());
        let s = until(&mut watch, "the missing row", |s| row(s, "nextup").is_some() && !s.loading).await;
        assert_eq!(s.problem, None);
    });
}

#[test]
fn watched_marks_change_in_place() {
    run(async {
        let fake = fake_server::start(0).await;
        let home = Home::with(signed_in(&fake).await, QUIET);
        let mut watch = home.watch();
        let s = loaded(&mut watch).await;
        let item = s.spotlight.as_ref().unwrap().item.id.clone().unwrap();
        assert!(!is_played(&s, &item));
        let before = requests(&fake);
        home.apply(&watched(&item));
        let s = watch.borrow_and_update().clone();
        assert!(is_played(&s, &item));
        let ud = s.spotlight.as_ref().unwrap().item.user_data.clone().unwrap();
        assert_eq!((ud.played, ud.is_favorite), (Some(true), Some(true)));
        // Somebody else's are not ours.
        let mut other = watched(&item);
        other["Data"]["UserId"] = json!("somebody else");
        other["Data"]["UserDataList"][0]["Played"] = json!(false);
        home.apply(&other);
        assert!(is_played(&watch.borrow_and_update(), &item));
        sleep(Duration::from_millis(200)).await;
        assert_eq!(requests(&fake), before);
    });
}

/// The server may have answered before the mark was set.
#[test]
fn a_mark_that_comes_during_a_load_stays() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::with(session.clone(), QUIET);
        let mut watch = home.watch();
        let item = loaded(&mut watch).await.spotlight.as_ref().unwrap().item.id.clone().unwrap();
        let recorded = json!({ "MessageType": "TimerCreated", "Data": { "Id": "t1", "ProgramId": item } });
        let on = |s: &HomeState| {
            let mut shown = s.rows.iter().flat_map(|r| &r.items).filter(|i| i.id.as_deref() == Some(&item)).peekable();
            let timers = shown.peek().is_some() && shown.all(|i| i.timer_id.as_deref() == Some("t1"));
            let top = s.spotlight.as_ref().unwrap().item.user_data.as_ref().and_then(|u| u.played) == Some(true);
            (is_played(s, &item), top, timers)
        };
        fake.rule(Rule { delay: Duration::from_millis(100), ..Default::default() });
        home.refresh();
        home.apply(&watched(&item));
        home.apply(&recorded);
        assert_eq!(on(&watch.borrow_and_update()), (true, true, true));
        assert_eq!(on(&loaded(&mut watch).await), (true, true, true), "after a refresh");
        // On a page that has no rows yet.
        let new = Home::with(session, QUIET);
        new.apply(&watched(&item));
        new.apply(&recorded);
        assert_eq!(on(&loaded(&mut new.watch()).await), (true, true, true), "after the first load");
        // A load that begins later knows better.
        home.refresh();
        assert_eq!(on(&loaded(&mut watch).await), (false, false, false));
    });
}

/// The page is read while the server has not taken the mark yet.
#[test]
fn a_mark_that_is_under_way_is_on_fresh_rows() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::with(session.clone(), QUIET);
        let film = loaded(&mut home.watch()).await.spotlight.as_ref().unwrap().item.clone();
        fake.rule(Rule { method: "POST", path: "/UserPlayedItems".into(), delay: Duration::from_millis(600), ..Default::default() });
        session.marks.played(&film, true);
        let new = Home::with(session, QUIET);
        let s = loaded(&mut new.watch()).await;
        assert!(is_played(&s, film.id.as_deref().unwrap()));
        assert_eq!(s.spotlight.as_ref().unwrap().item.user_data.as_ref().unwrap().played, Some(true));
    });
}

/// Over the web socket, as it really comes.
#[test]
fn what_is_watched_on_another_device_shows_here() {
    run(async {
        let fake = fake_server::start(0).await;
        let home = Home::with(signed_in(&fake).await, Timing { settle: Duration::from_millis(200), ..QUIET });
        let mut watch = home.watch();
        let s = loaded(&mut watch).await;
        let item = s.spotlight.as_ref().unwrap().item.id.clone().unwrap();
        soon("the web socket", || fake.sockets() > 0).await;
        let before = requests(&fake);
        fake.push(watched(&item));
        until(&mut watch, "the mark", |s| is_played(s, &item)).await;
        // Then the rows are read again, once: what is watched leaves "Continue watching".
        fake.push(watched(&item));
        until(&mut watch, "a refresh", |s| s.loading).await;
        loaded(&mut watch).await;
        assert!(requests(&fake) > before);
        let asked = fake.seen().iter().filter(|r| r.path == "/UserViews").count();
        assert_eq!(asked, 2, "changes that come together are one refresh");
    });
}

/// Nothing was begun yet: there is no row that could say what it waits for.
#[test]
fn the_first_thing_somebody_watches_brings_its_row() {
    run(async {
        let fake = fake_server::start(0).await;
        for path in ["/UserItems/Resume", "/Shows/NextUp"] {
            let nothing = Answer::Json(json!({ "Items": [], "TotalRecordCount": 0 }));
            fake.rule(Rule { path: path.into(), answer: nothing, ..Default::default() });
        }
        let home = Home::with(signed_in(&fake).await, Timing { settle: Duration::from_millis(50), ..QUIET });
        let mut watch = home.watch();
        let s = loaded(&mut watch).await;
        assert!(row(&s, "resume").is_none() && row(&s, "nextup").is_none(), "{:?}", ids(&s));
        fake.clear();
        home.apply(&watched("whatever"));
        until(&mut watch, "the row", |s| row(s, "resume").is_some()).await;
    });
}

#[test]
fn new_things_in_a_library_bring_the_rows_up_to_date() {
    run(async {
        let fake = fake_server::start(0).await;
        let home = Home::with(signed_in(&fake).await, Timing { settle: Duration::from_millis(50), ..QUIET });
        let mut watch = home.watch();
        loaded(&mut watch).await;
        let before = requests(&fake);
        // Nothing was added or removed.
        home.apply(&json!({ "MessageType": "LibraryChanged", "Data": { "ItemsUpdated": ["x"] } }));
        sleep(Duration::from_millis(300)).await;
        assert_eq!(requests(&fake), before);
        let library = watch.borrow().rows.iter().find_map(|r| r.parent_id.clone()).unwrap();
        home.apply(&json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": ["x"], "FoldersAddedTo": [library] } }));
        until(&mut watch, "a refresh", |s| s.loading).await;
    });
}

/// What is planned while the page of the last time is still read does not take its place.
#[test]
fn news_do_not_put_off_the_first_load() {
    run(async {
        let folder = folder("at-once");
        let fake = fake_server::start(0).await;
        let home = Home::kept(signed_in(&fake).await, QUIET, folder.clone());
        home.apply(&json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": ["x"], "FoldersAddedTo": ["y"] } }));
        assert!(!loaded(&mut home.watch()).await.rows.is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    });
}

#[test]
fn another_user_starts_empty() {
    run(async {
        let fake = fake_server::start(0).await;
        let first = Home::with(signed_in(&fake).await, QUIET);
        loaded(&mut first.watch()).await;
        let second = Home::with(signed_in(&fake).await, QUIET);
        let s = second.watch().borrow().clone();
        assert!(s.rows.is_empty() && s.libraries.is_empty() && s.spotlight.is_none() && s.problem.is_none());
        assert!(s.loading && s.spotlight_pending);
    });
}

#[test]
fn dropping_it_stops_its_requests() {
    run(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        fake.rule(Rule { path: "/UserViews".into(), delay: Duration::from_millis(200), ..Default::default() });
        let home = Home::with(session, Timing { settle: Duration::from_millis(50), ..QUIET });
        soon("the first request", || fake.seen().iter().any(|r| r.path == "/UserViews")).await;
        let watch = home.watch();
        drop(home);
        sleep(Duration::from_millis(100)).await;
        let before = fake.seen().len();
        sleep(Duration::from_millis(600)).await;
        assert_eq!(fake.seen().len(), before, "{:?}", fake.seen()[before..].iter().map(|r| &r.path).collect::<Vec<_>>());
        assert!(watch.has_changed().is_err(), "nobody is left to change it");
    });
}

#[test]
fn the_server_being_back_brings_what_is_missing() {
    let other = tokio::runtime::Runtime::new().unwrap();
    let fake = other.block_on(fake_server::start(0));
    run(async move {
        let home = Home::with(signed_in(&fake).await, QUIET);
        let mut watch = home.watch();
        loaded(&mut watch).await;
        soon("the web socket", || fake.sockets() > 0).await;
        other.shutdown_background();
        home.refresh();
        let s = until(&mut watch, "a problem", |s| s.problem.is_some()).await;
        assert_eq!((s.problem, s.rows.is_empty()), (Some(LoadProblem::NoAnswer), false));
        fake_server::start(fake.addr.port()).await;
        until(&mut watch, "all of it", |s| s.problem.is_none() && !s.loading).await;
    });
}

/// An empty folder for the saved copy.
fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("essefin-home-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Whole ones: while it is written it has another name.
fn copies(folder: &std::path::Path) -> usize {
    std::fs::read_dir(folder).map_or(0, |d| d.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")).count())
}

const EVERYTHING: [&str; 6] = ["/UserViews", "/UserItems/Resume", "/Shows/NextUp", "/Items/Latest", "/Items", "/LiveTv/Programs/Recommended"];

#[test]
fn the_next_start_shows_at_once_what_was_there() {
    run(async {
        let folder = folder("next");
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::kept(session.clone(), QUIET, folder.clone());
        let before = loaded(&mut home.watch()).await;
        soon("the copy", || copies(&folder) == 1).await;
        drop(home);

        // The server takes its time now.
        for path in EVERYTHING {
            fake.rule(Rule { path: path.into(), delay: Duration::from_millis(1500), ..Default::default() });
        }
        let start = Instant::now();
        let home = Home::kept(session, QUIET, folder.clone());
        let mut watch = home.watch();
        let shown = until(&mut watch, "the copy", |s| !s.rows.is_empty()).await;
        assert!(start.elapsed() < Duration::from_millis(1000), "{:?}", start.elapsed());
        assert!(shown.loading, "and the server is asked");
        assert!(!shown.spotlight_pending);
        assert_eq!(shown.libraries, before.libraries);
        assert_eq!(shown.spotlight.unwrap().item, before.spotlight.as_ref().unwrap().item);
        // What is on now was on then.
        let lasting: Vec<_> = ids(&before).into_iter().filter(|id| !id.starts_with("livetv")).collect();
        assert_eq!(shown.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), lasting);
        for r in shown.rows.iter() {
            let was = row(&before, &r.id).unwrap();
            assert_eq!((&r.items, r.title_key, &r.title_args, &r.title_link, &r.style), (&was.items, was.title_key, &was.title_args, &was.title_link, &was.style));
        }
        let after = loaded(&mut watch).await;
        assert_eq!(ids(&after), ids(&before));
        let _ = std::fs::remove_dir_all(&folder);
    });
}

#[test]
fn a_copy_that_cannot_be_read_is_none() {
    run(async {
        let folder = folder("broken");
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::kept(session.clone(), QUIET, folder.clone());
        loaded(&mut home.watch()).await;
        soon("the copy", || copies(&folder) == 1).await;
        drop(home);
        let file = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600, "nobody else's business");
        std::fs::write(&file, "{\"libraries\": 3").unwrap();
        let home = Home::kept(session, QUIET, folder.clone());
        assert!(!loaded(&mut home.watch()).await.rows.is_empty());
        soon("a good one", || std::fs::read_to_string(&file).is_ok_and(|s| s.contains("nextup"))).await;
        let _ = std::fs::remove_dir_all(&folder);
    });
}

#[test]
fn nothing_is_kept_of_who_does_not_want_to_stay_signed_in() {
    run(async {
        let folder = folder("guest");
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let home = Home::kept(session.clone(), QUIET, folder.clone());
        loaded(&mut home.watch()).await;
        soon("the copy", || copies(&folder) == 1).await;
        // Signed out.
        home.forget();
        soon("nothing", || copies(&folder) == 0).await;
        drop(home);
        session.settings.app().set_enable_auto_login(false);
        let home = Home::kept(session, QUIET, folder.clone());
        loaded(&mut home.watch()).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(copies(&folder), 0);
    });
}
