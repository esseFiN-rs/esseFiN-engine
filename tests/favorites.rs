//! The page of favourites, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::favorites::{Favorites, FavoritesState, Timing};
use essefin_engine::jellyfin::route::Route;
use essefin_engine::jellyfin::rows::{CardAction, Title};
use essefin_engine::jellyfin::session::Session;
use essefin_engine::rules::problem::LoadProblem;
use fake_server::{Answer, Fake, Rule};
use serde_json::json;
use tokio::time::sleep;

const QUIET: Timing = Timing { settle: Duration::from_millis(50), again: Duration::from_secs(60) };

async fn start() -> (Fake, Arc<Session>) {
    let fake = server().await;
    let session = signed_in(&fake).await;
    soon("the web socket", || fake.sockets() > 0).await;
    (fake, session)
}

async fn loaded(f: &Favorites) -> FavoritesState {
    until(&mut f.watch(), "the end of loading", |s| !s.loading).await
}

fn ids(s: &FavoritesState) -> Vec<&str> {
    s.rows.iter().map(|r| r.id.as_str()).collect()
}

fn has(s: &FavoritesState, item: u32) -> bool {
    s.rows.iter().flat_map(|r| r.items.iter()).any(|i| i.id == Some(id(item)))
}

#[test]
fn a_row_for_each_kind_with_a_favourite() {
    run(async {
        let (fake, session) = start().await;
        fake.more(6);
        let s = loaded(&Favorites::with(session, QUIET)).await;
        assert_eq!(ids(&s)[..2], ["fav-Movie", "fav-Episode"], "{:?}", ids(&s));
        let films = &s.rows[0];
        assert_eq!((&films.title, films.click), (&Title::Key("Movies"), CardAction::Link));
        assert!(films.items.iter().all(|i| i.user_data.as_ref().unwrap().is_favorite == Some(true)));
        let Some(Route::List(q)) = &films.link else { panic!("no link") };
        assert_eq!((q.item_type.as_deref(), q.is_favorite), (Some("Movie"), Some(true)));
        assert!(s.problem.is_none() && s.nothing.is_none());
        assert!(asked(&fake, "/Persons").len() == 2 && asked(&fake, "/Studios").len() == 1);
    });
}

#[test]
fn a_new_favourite_comes_and_one_that_is_none_goes() {
    run(async {
        let (_fake, session) = start().await;
        let f = Favorites::with(session.clone(), QUIET);
        let s = loaded(&f).await;
        assert!(!has(&s, 101));
        let film = item(&session, 101).await;
        session.marks.favorite(&film, true);
        let s = until(&mut f.watch(), "the new one", |s| has(s, 101)).await;
        let film = s.rows[0].items.iter().find(|i| i.id == Some(id(101))).unwrap().clone();
        session.marks.favorite(&film, false);
        let gone = |s: &FavoritesState| s.rows[0].items.iter().any(|i| i.id == Some(id(101)) && i.user_data.as_ref().unwrap().is_favorite == Some(false));
        until(&mut f.watch(), "the heart to go out", gone).await;
        until(&mut f.watch(), "the item to go", |s| !has(s, 101)).await;
    });
}

#[test]
fn watched_alone_reads_nothing_again() {
    run(async {
        let (fake, session) = start().await;
        let f = Favorites::with(session.clone(), QUIET);
        let s = loaded(&f).await;
        let film = s.rows[0].items[0].id.clone();
        fake.clear();
        fake.push(marks(json!([{ "ItemId": film, "Played": true, "PlayedPercentage": 100.0 }])));
        until(&mut f.watch(), "the mark", |s| s.rows[0].items[0].user_data.as_ref().unwrap().played == Some(true)).await;
        sleep(Duration::from_millis(150)).await;
        assert!(asked(&fake, "/Items").is_empty());
    });
}

#[test]
fn a_row_that_fails_leaves_the_others_and_keeps_what_it_had() {
    run(async {
        let (fake, session) = start().await;
        fake.rule(fails("/Items?includeItemTypes=Movie&", 500));
        let f = Favorites::with(session, QUIET);
        let s = loaded(&f).await;
        assert!(!ids(&s).contains(&"fav-Movie") && !s.rows.is_empty(), "{:?}", ids(&s));
        assert_eq!(s.problem, Some(LoadProblem::Server));
        fake.clear();
        f.refresh();
        let s = until(&mut f.watch(), "all rows", |s| s.problem.is_none()).await;
        assert_eq!(ids(&s)[0], "fav-Movie");
        fake.rule(fails("/Items?includeItemTypes=Movie&", 500));
        f.refresh();
        let s = until(&mut f.watch(), "the problem", |s| s.problem.is_some()).await;
        assert_eq!(ids(&s)[0], "fav-Movie");
    });
}

#[test]
fn a_page_without_favourites_says_so() {
    run(async {
        let (fake, session) = start().await;
        for path in ["/Items", "/Persons", "/Studios"] {
            fake.rule(Rule { path: path.into(), answer: Answer::Json(json!({ "Items": [] })), ..Default::default() });
        }
        let s = loaded(&Favorites::with(session.clone(), QUIET)).await;
        assert_eq!(s.nothing, Some("MessageNoFavoritesAvailable"));
        for path in ["/Items", "/Persons", "/Studios"] {
            fake.rule(fails(path, 500));
        }
        let s = loaded(&Favorites::with(session, QUIET)).await;
        assert_eq!((s.nothing, s.problem), (None, Some(LoadProblem::Server)));
    });
}
