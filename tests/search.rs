//! The search, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::route::Route;
use essefin_engine::jellyfin::search::{Scope, Search, SearchState, Timing, recent, with_key};
use essefin_engine::jellyfin::session::Session;
use essefin_engine::settings::storage::Storage;
use fake_server::{Answer, Fake, Rule};
use media_rules::problem::LoadProblem;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::sleep;

const QUICK: Timing = Timing { pause: Duration::from_millis(40) };
/// Nothing is searched for by itself.
const NEVER: Timing = Timing { pause: Duration::from_secs(60) };

fn open(s: &Arc<Session>, text: &str, timing: Timing) -> (Search, watch::Receiver<SearchState>) {
    let search = Search::with(s.clone(), Scope::default(), text, timing);
    let watch = search.watch();
    (search, watch)
}

async fn found(watch: &mut watch::Receiver<SearchState>, text: &str) -> SearchState {
    until(watch, text, |s| !s.loading && s.found_for.as_deref() == Some(text)).await
}

fn ids(s: &SearchState) -> Vec<(&str, usize)> {
    s.groups.iter().map(|g| (g.row.id.as_str(), g.all.len())).collect()
}

/// The texts that were searched for, by the request for films, series and the rest.
fn terms(fake: &Fake) -> Vec<String> {
    let main = asked(fake, "/Items").into_iter().filter(|q| q.contains("limit=800"));
    main.filter_map(|q| q.split('&').find_map(|p| p.strip_prefix("searchTerm=").map(str::to_owned))).collect()
}

/// The pretend server finds studios, artists and videos for every text. A real one does not.
fn strict(fake: &Fake) {
    fake.clear();
    for path in ["/Studios", "/Persons?personTypes=", "/Items?mediaTypes=Video"] {
        fake.rule(Rule { path: path.into(), answer: items(json!([])), ..Default::default() });
    }
}

fn items(list: Value) -> Answer {
    Answer::Json(json!({ "Items": list }))
}

#[test]
fn what_is_found_comes_in_groups() {
    run(async {
        let fake = server().await;
        fake.more(8);
        fake.many(60);
        strict(&fake);
        let session = signed_in(&fake).await;
        let (search, mut watch) = open(&session, "", QUICK);
        let s = until(&mut watch, "suggestions", |s| !s.suggestions.is_empty()).await;
        assert!(s.is_empty() && !s.nothing);
        search.typed("alex");
        let s = found(&mut watch, "alex").await;
        assert_eq!(ids(&s), [("People", 1)]);
        assert!(!s.nothing && s.problem.is_none());

        // Many: the first ones, and all of them when they are wanted.
        search.typed("film");
        let s = found(&mut watch, "film").await;
        assert_eq!((ids(&s), s.groups[0].row.items.len(), s.groups[0].more()), (vec![("Movies", 60)], 30, 30));
        search.show_all("Movies");
        assert_eq!(watch.borrow().groups[0].row.items.len(), 60);

        search.typed("nowhere");
        let s = found(&mut watch, "nowhere").await;
        assert!(s.nothing && s.groups.is_empty() && s.problem.is_none());
    });
}

#[test]
fn it_waits_for_the_last_key() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let (search, mut watch) = open(&session, "", QUICK);
        until(&mut watch, "suggestions", |s| !s.suggestions.is_empty()).await;
        for text in ["a", "au", "aur"] {
            search.typed(text);
            sleep(Duration::from_millis(5)).await;
        }
        found(&mut watch, "aur").await;
        assert_eq!(terms(&fake), ["aur"]);
        // The same words with a space after them are the same search.
        search.typed("aur ");
        sleep(Duration::from_millis(100)).await;
        assert_eq!(terms(&fake), ["aur"]);
        // Back to an empty field: the same suggestions, without a request.
        let before = watch.borrow().suggestions.clone();
        fake.clear();
        search.typed("");
        assert!(watch.borrow().is_empty());
        let s = until(&mut watch, "the end", |s| s.found_for.is_none()).await;
        assert!(Arc::ptr_eq(&before, &s.suggestions) && fake.seen().is_empty());
    });
}

#[test]
fn enter_does_not_wait() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let (search, mut watch) = open(&session, "", NEVER);
        search.typed("aurora");
        assert!(!search.enter(), "it searches");
        found(&mut watch, "aurora").await;
        assert!(search.enter(), "to the first result");
        assert_eq!(terms(&fake), ["aurora"]);
    });
}

#[test]
fn a_word_that_is_being_composed_waits() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let (search, mut watch) = open(&session, "", QUICK);
        search.typed("a");
        search.composing(true);
        search.typed("aur");
        sleep(Duration::from_millis(120)).await;
        assert_eq!(terms(&fake), Vec::<String>::new());
        search.composing(false);
        found(&mut watch, "aur").await;
        assert_eq!(terms(&fake), ["aur"]);
    });
}

#[test]
fn films_do_not_wait_for_people() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        fake.rule(slow("/Persons", 300));
        let (_search, mut watch) = open(&session, "a", QUICK);
        let s = until(&mut watch, "the first groups", |s| !s.groups.is_empty()).await;
        assert!(s.loading && s.groups[0].row.id == "Movies");
        let first = ids(&s).len();
        assert!(ids(&s).iter().all(|(id, _)| ["Movies", "Shows", "Episodes"].contains(id)));
        let s = found(&mut watch, "a").await;
        assert!(ids(&s).len() > first && s.groups[0].row.id == "Movies");
    });
}

#[test]
fn what_is_overtaken_is_dropped() {
    run(async {
        let fake = server().await;
        strict(&fake);
        let session = signed_in(&fake).await;
        let (search, mut watch) = open(&session, "aurora", NEVER);
        found(&mut watch, "aurora").await;
        fake.rule(slow("/Items?searchTerm=cinder", 150));
        search.typed("cinder");
        search.enter();
        let s = watch.borrow().clone();
        assert!(s.old && s.loading && ids(&s) == [("Movies", 1)], "what was found before stays");
        let f = fake.clone();
        soon("the request", move || terms(&f).len() == 2).await;
        // Another letter was one too many: what is shown is right again.
        search.typed("aurora");
        search.enter();
        search.try_again();
        let s = watch.borrow().clone();
        assert!(!s.old && !s.loading);
        sleep(Duration::from_millis(300)).await;
        let s = watch.borrow().clone();
        assert_eq!((s.found_for.as_deref(), s.groups[0].all[0].name.as_deref()), (Some("aurora"), Some("Aurora")));
        assert_eq!(terms(&fake), ["aurora", "cinder"]);
    });
}

#[test]
fn a_problem_is_not_nothing_found() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        fake.rule(fails("/", 500));
        let (search, mut watch) = open(&session, "aurora", NEVER);
        let s = found(&mut watch, "aurora").await;
        assert!(s.groups.is_empty() && !s.nothing && s.problem == Some(LoadProblem::Server));
        // One of them fails: the rest is shown, with a notice. "Try again" asks for the same text.
        strict(&fake);
        fake.rule(fails("/Persons", 500));
        search.try_again();
        let s = found(&mut watch, "aurora").await;
        assert_eq!((ids(&s), s.problem), (vec![("Movies", 1)], Some(LoadProblem::Server)));
        strict(&fake);
        search.try_again();
        let s = until(&mut watch, "no problem", |s| s.problem.is_none() && !s.loading).await;
        assert_eq!((ids(&s), terms(&fake).len()), (vec![("Movies", 1)], 1));
    });
}

#[test]
fn in_one_library_and_then_everywhere() {
    run(async {
        let fake = server().await;
        strict(&fake);
        let session = signed_in(&fake).await;
        let films = Scope { parent_id: Some(id(10)), collection_type: Some("movies".into()) };
        let search = Search::with(session.clone(), films.clone(), "signal", NEVER);
        let mut watch = search.watch();
        let s = found(&mut watch, "signal").await;
        assert!(s.nothing);
        assert_eq!(s.route(), Route::Search { query: Some("signal".into()), parent_id: films.parent_id, collection_type: films.collection_type });
        let Some(Route::Search { query: Some(text), parent_id: None, collection_type: None }) = s.everywhere() else { panic!("no way out") };
        search.open(Scope::default(), &text);
        let s = found(&mut watch, "signal").await;
        assert_eq!((ids(&s)[0], s.everywhere()), (("Shows", 1), None));
    });
}

#[test]
fn the_last_searches_are_kept() {
    run(async {
        let fake = server().await;
        let storage = Storage::in_memory();
        let session = signed_in_with(&fake, storage.clone()).await;
        let (search, mut watch) = open(&session, "aurora", NEVER);
        found(&mut watch, "aurora").await;
        assert!(watch.borrow().recent.is_empty(), "it led nowhere yet");
        search.led_somewhere();
        search.typed("cinder");
        search.enter();
        found(&mut watch, "cinder").await;
        search.led_somewhere();
        assert_eq!(**watch.borrow().recent, ["cinder", "aurora"]);
        // Another page has them too.
        let (other, mut watch) = open(&session, "", NEVER);
        assert_eq!(**watch.borrow().recent, ["cinder", "aurora"]);
        other.search_again("aurora");
        found(&mut watch, "aurora").await;
        other.forget("cinder");
        assert_eq!(**watch.borrow().recent, ["aurora"]);
        other.forget_all();
        assert!(watch.borrow().recent.is_empty() && recent::list(&session).is_empty());
        // Somebody comes back to the first page.
        assert_eq!(search.watch().borrow().recent.len(), 2);
        search.open(Scope::default(), "");
        assert!(search.watch().borrow().recent.is_empty());
    });
}

#[test]
fn marks_show_on_what_was_found() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let f = fake.clone();
        soon("the socket", move || f.sockets() > 0).await;
        fake.rule(Rule { path: "/Items?limit=800".into(), answer: items(json!([{ "Id": id(100), "Name": "Aurora", "Type": "Movie" }, { "Id": id(101), "Name": "Auk", "Type": "Movie" }])), ..Default::default() });
        let (_search, mut watch) = open(&session, "au", NEVER);
        found(&mut watch, "au").await;
        fake.push(marks(json!([{ "ItemId": id(100), "Played": true }])));
        let played = |s: &SearchState| s.groups[0].row.items[0].user_data.as_ref().and_then(|u| u.played) == Some(true);
        until(&mut watch, "the tick", played).await;
        fake.push(json!({ "MessageType": "LibraryChanged", "Data": { "ItemsRemoved": [id(101)] } }));
        until(&mut watch, "one less", |s| s.groups[0].row.items.len() == 1 && s.groups[0].all.len() == 1).await;
    });
}

#[test]
fn keys_of_the_television() {
    assert_eq!((with_key("ab", "C"), with_key("ab", " "), with_key("ab", "backspace"), with_key("", "backspace")), ("abC".into(), "ab ".into(), "a".into(), String::new()));
}
