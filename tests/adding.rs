//! New collections and playlists, and adding to them, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::adding::{AddTo, Added, Adding, Place};
use essefin_engine::jellyfin::details::{Details, Timing as Calm};
use essefin_engine::jellyfin::item_menu::{self, Action, Chosen, Env, Menu, Options};
use essefin_engine::jellyfin::library::multiselect::BulkAction;
use essefin_engine::jellyfin::library::service::{Library, Timing};
use essefin_engine::jellyfin::route::{DetailsTarget, LibraryKind, Route};
use essefin_engine::jellyfin::session::Session;
use fake_server::{Answer, Fake, Rule, SERVER_ID, USER_ID};
use serde_json::{Value, json};

const QUIET: Timing = Timing { settle: Duration::from_millis(50), again: Duration::from_secs(60), fresh: Duration::from_secs(60) };
const PLAYLISTS: u32 = 13;
const COLLECTIONS: u32 = 14;
const FILMS: u32 = 15;

async fn menu(s: &Arc<Session>, n: u32) -> Menu {
    let env = Env { adds: true, ..Default::default() };
    item_menu::open_within(s.clone(), item(s, n).await, Options::default(), &env, Duration::from_secs(5)).await
}

/// The requests that change something, as "path?query", and their bodies.
fn sent(fake: &Fake) -> Vec<(String, Value)> {
    let changes = fake.seen().into_iter().filter(|r| r.method == "POST" && (r.path.starts_with("/Collections") || r.path.starts_with("/Playlists")));
    changes.map(|r| (if r.query.is_empty() { r.path } else { format!("{}?{}", r.path, r.query) }, serde_json::from_str(&r.body).unwrap_or_default())).collect()
}

fn leads_to(added: &Added, n: u32) -> bool {
    matches!(&added.route, Route::Details(t) if *t == DetailsTarget::item(id(n), Some(SERVER_ID.into())))
}

fn names(places: &[Place]) -> Vec<&str> {
    places.iter().map(|p| p.name.as_str()).collect()
}

fn library(s: &Arc<Session>, kind: LibraryKind, n: u32) -> Library {
    Library::with(s.clone(), &Route::Library { kind, parent_id: Some(id(n)), collection_type: None, tab: Some(0) }, QUIET).unwrap()
}

/// Nobody but the administrator may change collections here.
fn plain_user(fake: &Fake) {
    let user = json!({ "Id": USER_ID, "Name": "demo", "Policy": { "IsAdministrator": false, "EnableMediaPlayback": true }, "Configuration": {} });
    fake.rule(Rule { path: "/Users/Me".into(), answer: Answer::Json(user), ..Default::default() });
}

#[test]
fn a_film_goes_into_a_new_collection_and_into_one_that_is_there() {
    run(async {
        let fake = server().await;
        fake.more(1);
        let s = signed_in(&fake).await;
        let m = menu(&s, 100).await;
        assert!(matches!(m.choose(Action::AddToCollection).await, Chosen::Nothing), "the dialog does it");
        let adding = m.adding(Action::AddToCollection).unwrap();
        assert_eq!((adding.to, adding.count(), adding.offers_queue(true)), (AddTo::Collection, 1, false));
        assert!(m.adding(Action::Delete).is_none());

        let made = adding.create(" Winter & sea ").await.unwrap();
        assert_eq!((made.text_key, made.name.as_str(), leads_to(&made, 8001)), ("AddedToValue", "Winter & sea", true));
        assert_eq!(sent(&fake)[0].0, format!("/Collections?name=Winter%20%26%20sea&ids={}", id(100)));
        let places = adding.places().await.unwrap();
        assert_eq!(names(&places), ["Winter & sea", "Colour Collection"], "the newest first");

        fake.clear();
        let added = adding.add(&places[1]).await.unwrap();
        assert_eq!((added.text_key, added.name.as_str(), leads_to(&added, 6002)), ("AddedToValue", "Colour Collection", true));
        assert_eq!(sent(&fake), [(format!("/Collections/{}/Items?ids={}", id(6002), id(100)), Value::Null)]);
        // It is in there by now: the server takes it, and nobody is told of an error.
        assert!(adding.add(&places[1]).await.is_ok());
    });
}

#[test]
fn playlists_are_offered_to_who_may_change_them() {
    run(async {
        let fake = server().await;
        fake.more(1);
        let s = signed_in(&fake).await;
        let adding = menu(&s, 100).await.adding(Action::AddToPlaylist).unwrap();
        assert!(adding.offers_queue(true) && !adding.offers_queue(false));
        assert_eq!(adding.items().await.unwrap()[0].id, Some(id(100)));
        assert!(adding.places().await.unwrap().is_empty(), "the one that is there is somebody else's");

        for name in ["Monday", "Tuesday"] {
            assert!(adding.create(name).await.is_ok());
        }
        let body = json!({ "Name": "Monday", "Ids": [id(100)], "UserId": USER_ID, "IsPublic": false });
        assert_eq!(sent(&fake)[0], ("/Playlists".to_owned(), body));
        let places = adding.places().await.unwrap();
        assert_eq!(names(&places), ["Tuesday", "Monday"]);
        // Where the server does not say who may, it is offered: adding tells.
        fake.rule(fails(&format!("/Playlists/{}/Users", id(6001)), 500));
        assert_eq!(names(&adding.places().await.unwrap()), ["Tuesday", "Monday", "Evening list"]);

        fake.clear();
        let other = menu(&s, 101).await.adding(Action::AddToPlaylist).unwrap();
        other.add(&places[0]).await.unwrap();
        assert_eq!(sent(&fake)[0].0, format!("/Playlists/{}/Items?ids={}&userId={USER_ID}", id(8002), id(101)));
    });
}

/// The dialog stays as it is, and the same can be tried again.
#[test]
fn a_refusal_says_why() {
    run(async {
        let fake = server().await;
        fake.more(1);
        let s = signed_in(&fake).await;
        let adding = menu(&s, 100).await.adding(Action::AddToCollection).unwrap();
        let place = adding.places().await.unwrap().remove(0);
        assert_eq!(adding.create("  ").await.err(), Some("NameIsMissing"));
        assert!(sent(&fake).is_empty());
        for (code, why) in [(403, "AddingNotAllowed"), (404, "ItemGone"), (500, "AddingFailed")] {
            fake.rule(Rule { times: Some(2), ..fails("/Collections", code) });
            assert_eq!((adding.add(&place).await.err(), adding.create("New").await.err()), (Some(why), Some(why)));
        }
        fake.rule(Rule { times: Some(1), ..fails("/Items", 500) });
        assert_eq!(adding.places().await.err(), Some("AddingFailed"));
        assert!(adding.create("New").await.is_ok() && adding.add(&place).await.is_ok());
    });
}

#[test]
fn who_may_not_is_offered_nothing() {
    run(async {
        let fake = server().await;
        fake.more(1);
        plain_user(&fake);
        let s = signed_in(&fake).await;
        assert!(!AddTo::Collection.allowed(&s) && AddTo::Playlist.allowed(&s), "a playlist is the user's own");
        let m = menu(&s, 100).await;
        let offered = |m: &Menu, action| m.groups.iter().flatten().any(|e| e.action == action);
        assert!(!offered(&m, Action::AddToCollection) && m.adding(Action::AddToCollection).is_none());
        assert!(offered(&m, Action::AddToPlaylist) && m.adding(Action::AddToPlaylist).is_some());
        // A program that has no dialog has no entry that is ready.
        let old = item_menu::open_within(s.clone(), item(&s, 100).await, Options::default(), &Env::default(), Duration::from_secs(5)).await;
        assert!(old.adding(Action::AddToPlaylist).is_none() && matches!(old.choose(Action::AddToPlaylist).await, Chosen::NotYet(5)));

        let l = library(&s, LibraryKind::BoxSets, COLLECTIONS);
        let state = until(&mut l.watch(), "the collections", |s| !s.loading).await;
        assert!(!state.buttons.new_collection);
        l.select(0);
        assert!(l.adding(AddTo::Collection).is_none() && l.adding(AddTo::Playlist).is_some());
    });
}

#[test]
fn many_are_sent_in_parts() {
    run(async {
        let fake = server().await;
        fake.many(250);
        let s = signed_in(&fake).await;
        let l = library(&s, LibraryKind::Movies, FILMS);
        until(&mut l.watch(), "the films", |s| !s.loading).await;
        assert!(l.adding(AddTo::Collection).is_none(), "nothing is selected");
        l.act(BulkAction::SelectAll);
        until(&mut l.watch(), "all of them", |s| s.selection.count() == 250).await;
        let adding = l.adding(AddTo::Collection).unwrap();
        assert_eq!((adding.count(), l.watch().borrow().selection.count()), (250, 250), "they stay selected");

        let in_address = |path: &str| path.split("ids=").nth(1).map_or(0, |ids| ids.replace("%2C", ",").split(['&']).next().unwrap().split(',').count());
        let made = adding.create("All").await.unwrap();
        assert_eq!(made.text_key, "AddedToValue");
        assert_eq!(sent(&fake).iter().map(|(path, _)| in_address(path)).collect::<Vec<_>>(), [100, 100, 50]);
        let place = adding.places().await.unwrap().remove(0);
        fake.clear();
        adding.add(&place).await.unwrap();
        assert_eq!(sent(&fake).iter().map(|(path, _)| in_address(path)).collect::<Vec<_>>(), [100, 100, 50]);

        // The collection is there when the second part fails: that is no failure to try again.
        fake.clear();
        fake.rule(fails("/Collections/", 500));
        assert_eq!(adding.create("Most").await.unwrap().text_key, "AddedInPartToValue");

        let list = l.adding(AddTo::Playlist).unwrap();
        assert!(list.offers_queue(true));
        assert_eq!(list.items().await.unwrap().len(), 250);
        fake.clear();
        list.create("All").await.unwrap();
        assert_eq!(sent(&fake)[0].1["Ids"].as_array().unwrap().len(), 250);
    });
}

#[test]
fn the_pages_follow() {
    run(async {
        let fake = server().await;
        fake.more(1);
        let s = signed_in(&fake).await;
        soon("the web socket", || fake.sockets() > 0).await;
        for (to, kind, n) in [(AddTo::Collection, LibraryKind::BoxSets, COLLECTIONS), (AddTo::Playlist, LibraryKind::Playlists, PLAYLISTS)] {
            let l = library(&s, kind, n);
            let state = until(&mut l.watch(), "the library", |s| !s.loading).await;
            assert_eq!((state.items.len(), state.buttons.new_collection, state.buttons.new_playlist), (1, to == AddTo::Collection, to == AddTo::Playlist));
            let made = Adding::nothing(s.clone(), to).create("Empty").await.unwrap();
            assert_eq!(made.text_key, "CreatedValue");
            until(&mut l.watch(), "the new one", |s| s.items.len() == 2).await;
        }
        let page = Details::with(s.clone(), DetailsTarget::item(id(8002), None), Calm { next: Duration::from_secs(60), settle: Duration::from_secs(60) });
        until(&mut page.watch(), "the page", |s| !s.loading).await;
        let adding = menu(&s, 100).await.adding(Action::AddToPlaylist).unwrap();
        let place = adding.places().await.unwrap().remove(0);
        adding.add(&place).await.unwrap();
        until(&mut page.watch(), "the film in it", |s| s.sections.iter().any(|s| s.row.items.iter().any(|i| i.id == Some(id(100))))).await;
    });
}

/// With the "+" on the page the text may speak of it.
#[test]
fn an_empty_page_names_the_button() {
    run(async {
        let fake = server().await;
        fake.many(1);
        let s = signed_in(&fake).await;
        let l = Library::with(s.clone(), &Route::Library { kind: LibraryKind::Movies, parent_id: Some(id(FILMS)), collection_type: None, tab: Some(3) }, QUIET).unwrap();
        let state = until(&mut l.watch(), "nothing", |s| !s.loading).await;
        assert!(state.buttons.new_collection);
        assert_eq!((state.nothing, state.nothing_with_new()), (Some(("MessageNothingHere", "MessageNoCollectionsYet")), Some(("MessageNothingHere", "MessageNoCollectionsAvailable"))));
    });
}
