//! The service of libraries and lists, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::library::drawn::Draw;
use essefin_engine::jellyfin::library::multiselect::BulkAction;
use essefin_engine::jellyfin::library::service::{Library, LibraryEvent, LibraryState, Timing, View};
use essefin_engine::jellyfin::route::{LibraryKind, ListQuery, Route};
use essefin_engine::jellyfin::rows::Title;
use essefin_engine::jellyfin::session::Session;
use essefin_engine::rules::problem::LoadProblem;
use fake_server::{Answer, Fake, Rule};
use jellyfin_api::models::BaseItemKind;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::sleep;

/// The library "Many Films".
const MANY: u32 = 15;

const QUIET: Timing = Timing { settle: Duration::from_millis(50), again: Duration::from_secs(60), fresh: Duration::from_secs(60) };

fn library(kind: LibraryKind, n: u32, tab: u8) -> Route {
    Route::Library { kind, parent_id: Some(id(n)), collection_type: None, tab: Some(tab) }
}

fn films(s: &Arc<Session>) -> Library {
    Library::with(s.clone(), &library(LibraryKind::Movies, MANY, 0), QUIET).unwrap()
}

fn list(s: &Arc<Session>, query: ListQuery) -> Library {
    Library::with(s.clone(), &Route::List(query), QUIET).unwrap()
}

async fn many(n: u32) -> (Fake, Arc<Session>) {
    let fake = server().await;
    fake.many(n);
    let session = signed_in(&fake).await;
    soon("the web socket", || fake.sockets() > 0).await;
    (fake, session)
}

async fn loaded(watch: &mut watch::Receiver<LibraryState>) -> LibraryState {
    until(watch, "the end of loading", |s| !s.loading).await
}

/// After what was just picked.
async fn then(l: &Library) -> LibraryState {
    loaded(&mut l.watch()).await
}

fn name(s: &LibraryState, i: usize) -> &str {
    s.items.get(i).and_then(|item| item.name.as_deref()).unwrap_or("(not read)")
}

/// The id of the choice with this text.
fn choice(menu: &essefin_engine::jellyfin::library::menus::Menu, key: &'static str) -> String {
    menu.choices().find(|c| c.text == Title::Key(key)).unwrap_or_else(|| panic!("no choice {key}")).id.clone()
}

/// The starts of the parts of the list that were asked for.
fn parts(fake: &Fake) -> Vec<u32> {
    let start = |q: &String| q.split('&').find_map(|p| p.strip_prefix("startIndex=")).and_then(|n| n.parse().ok());
    asked(fake, "/Items").iter().filter(|q| q.contains("limit=100")).filter_map(start).collect()
}

// ------------------------------------------------------------------ a long list

#[test]
fn a_library_opens_with_its_first_part() {
    run(async {
        let (fake, session) = many(1234).await;
        let l = films(&session);
        assert!(l.watch().borrow().loading);
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.total, s.view), (1234, Some(1234), View::Items));
        assert_eq!(name(&s, 0), "A Film 00026");
        assert_eq!(s.tabs[..2], ["Movies", "Suggestions"]);
        assert_eq!(s.count(), Title::KeyArgs("ItemCount", vec!["1234".into()]));
        assert!(s.buttons.play_all && s.letters && s.problem.is_none() && s.nothing.is_none());
        let s = until(&mut l.watch(), "the name of the library", |s| s.title == Title::Text("Many Films".into())).await;
        assert_eq!(s.item.unwrap().id, Some(id(MANY)));
        sleep(Duration::from_millis(100)).await;
        assert_eq!(parts(&fake), [0], "nobody looked at more");
    });
}

#[test]
fn only_what_is_looked_at_is_read() {
    run(async {
        let (fake, session) = many(3000).await;
        let l = films(&session);
        then(&l).await;
        l.need(2010..2040);
        let s = until(&mut l.watch(), "the place looked at", |s| s.items.get(2039).is_some()).await;
        assert!(s.items.get(500).is_none() && s.items.get(2999).is_none());
        assert!(name(&s, 2010).starts_with('R'), "{}", name(&s, 2010));
        sleep(Duration::from_millis(100)).await;
        let mut read = parts(&fake);
        read.sort_unstable();
        assert_eq!(read, [0, 1900, 2000], "with the part that is near");
        l.need(2010..2040);
        l.need(2020..2050);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(parts(&fake).len(), 3, "it is there already");
    });
}

#[test]
fn what_was_scrolled_past_is_dropped() {
    run(async {
        let (fake, session) = many(3000).await;
        let l = films(&session);
        then(&l).await;
        // Whoever waited for these would wait for ever.
        for start in (200..2500).step_by(100) {
            fake.rule(Rule { path: format!("/Items?startIndex={start}&"), answer: Answer::Never, ..Default::default() });
        }
        for start in [300, 900, 1500, 2100] {
            l.need(start as usize..start as usize + 40);
            soon("the question", || parts(&fake).contains(&start)).await;
        }
        l.need(2700..2740);
        until(&mut l.watch(), "the last place", |s| s.items.get(2739).is_some()).await;
    });
}

#[test]
fn a_part_that_fails_can_be_asked_for_again() {
    run(async {
        let (fake, session) = many(1000).await;
        let l = films(&session);
        then(&l).await;
        fake.rule(fails("/Items?startIndex=500", 500));
        l.need(510..530);
        let s = until(&mut l.watch(), "the problem", |s| s.problem.is_some()).await;
        assert_eq!((s.problem, s.items.len()), (Some(LoadProblem::Server), 1000));
        l.need(515..535);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(parts(&fake).iter().filter(|p| **p == 500).count(), 1, "not by itself with every step");
        fake.clear();
        l.again();
        let s = until(&mut l.watch(), "the part", |s| s.items.get(520).is_some()).await;
        assert_eq!(s.problem, None);
    });
}

#[test]
fn a_part_that_fails_comes_by_itself_after_a_while() {
    run(async {
        let (fake, session) = many(1000).await;
        let l = Library::with(session, &library(LibraryKind::Movies, MANY, 0), Timing { again: Duration::from_millis(50), ..QUIET }).unwrap();
        then(&l).await;
        fake.rule(Rule { times: Some(2), ..fails("/Items?startIndex=500", 500) });
        l.need(510..530);
        let s = until(&mut l.watch(), "the part", |s| s.items.get(520).is_some()).await;
        assert_eq!(s.problem, None);
    });
}

#[test]
fn a_list_of_unknown_length_goes_on_until_a_short_part() {
    run(async {
        let (fake, session) = many(1).await;
        let people = |range: std::ops::Range<u32>| -> Value {
            let list: Vec<Value> = range.map(|n| json!({ "Id": id(n), "Name": format!("P{n}"), "Type": "Person" })).collect();
            json!({ "TotalRecordCount": list.len(), "Items": list, "StartIndex": 0 })
        };
        fake.rule(Rule { path: "/Persons?startIndex=0".into(), answer: Answer::Json(people(0..100)), ..Default::default() });
        fake.rule(Rule { path: "/Persons?startIndex=100".into(), answer: Answer::Json(people(100..130)), ..Default::default() });
        let l = Library::with(session, &library(LibraryKind::Movies, MANY, 7), QUIET).unwrap();
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.total, s.count()), (100, None, Title::None), "a full answer says nothing about the end");
        l.need(80..99);
        let s = until(&mut l.watch(), "the rest", |s| s.items.len() == 130).await;
        assert_eq!((s.total, name(&s, 129)), (Some(130), "P129"));
        l.need(100..130);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(asked(&fake, "/Persons").len(), 2);
    });
}

// ------------------------------------------------------------------ sorting, filters, letters

#[test]
fn another_order_keeps_the_old_items_until_the_new_ones_are_there() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let first = then(&l).await;
        fake.rule(slow("/Items?ProductionYear", 150));
        l.pick_sort(&choice(&first.sort, "OptionReleaseDate"));
        let s = l.watch().borrow().clone();
        assert!(s.loading && s.list == first.list);
        assert_eq!((name(&s, 0), s.items.len()), ("A Film 00026", 300));
        assert!(s.sort.choices().any(|c| c.on && c.text == Title::Key("OptionReleaseDate")), "the menu shows it at once");
        let s = then(&l).await;
        assert_eq!(s.items.get(0).unwrap().production_year, Some(1950));
        assert_ne!(s.list, first.list, "another list starts at its top");

        let again = films(&session);
        assert_eq!(then(&again).await.items.get(0).unwrap().production_year, Some(1950), "it is remembered");
    });
}

#[test]
fn the_answer_of_an_overtaken_order_is_dropped() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let s = then(&l).await;
        fake.rule(slow("/Items?ProductionYear", 200));
        l.pick_sort(&choice(&s.sort, "OptionReleaseDate"));
        l.pick_sort(&choice(&s.sort, "Name"));
        l.pick_sort(&choice(&s.sort, "Name"));
        let s = then(&l).await;
        assert_eq!(name(&s, 0), "Z Film 00285");
        sleep(Duration::from_millis(300)).await;
        assert_eq!(name(&l.watch().borrow(), 0), "Z Film 00285");
    });
}

#[test]
fn a_letter_and_filters_of_the_server() {
    run(async {
        let (fake, session) = many(520).await;
        let l = films(&session);
        then(&l).await;
        l.pick_letter("C");
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.letter.as_deref()), (20, Some("C")));
        l.pick_letter("C");
        assert_eq!(then(&l).await.items.len(), 520);

        assert!(!l.watch().borrow().filters.groups.iter().any(|g| g.id == "genres"));
        fake.rule(Rule { path: "/Items/Filters".into(), answer: Answer::Json(json!({ "Genres": ["Comedy", "Drama"] })), ..Default::default() });
        l.ask_filters();
        let s = until(&mut l.watch(), "the genres", |s| s.filters.groups.iter().any(|g| g.id == "genres")).await;
        assert!(s.filters.choices().any(|c| c.text == Title::Text("Sample Studios".into())));
        l.pick_filter("genres:Comedy");
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.buttons.filtered, s.buttons.reset), (74, true, true));
        l.reset_filters();
        assert_eq!(then(&l).await.items.len(), 520);
    });
}

/// Somebody opens the filters and goes to another tab before they are there.
#[test]
fn filters_that_did_not_come_in_time_are_asked_for_again() {
    run(async {
        let (fake, session) = many(5).await;
        let l = films(&session);
        then(&l).await;
        fake.rule(slow("/Items/Filters", 300));
        l.ask_filters();
        sleep(Duration::from_millis(100)).await;
        l.show_tab(1);
        then(&l).await;
        l.show_tab(0);
        then(&l).await;
        l.ask_filters();
        until(&mut l.watch(), "the genres", |s| s.filters.groups.iter().any(|g| g.id == "genres")).await;
    });
}

#[test]
fn a_filter_that_leaves_nothing_says_so() {
    run(async {
        let (_fake, session) = many(5).await;
        let l = films(&session);
        then(&l).await;
        l.pick_letter("X");
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.total, s.nothing), (0, Some(0), Some(("MessageNothingHere", "MessageNothingMatches"))));
        assert!(s.letters, "the letter can be taken away");
        l.reset_filters();
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.nothing), (5, None));
    });
}

/// The text for an empty tab used to name a "+" that no page has.
#[test]
fn no_button_is_promised_for_a_first_collection() {
    run(async {
        let (_fake, session) = many(1).await;
        assert!(session.is_admin(), "somebody who may make collections");
        let l = Library::with(session, &library(LibraryKind::Movies, MANY, 3), QUIET).unwrap();
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.nothing), (0, Some(("MessageNothingHere", "MessageNoCollectionsYet"))));
    });
}

#[test]
fn a_random_order_has_everything_once_and_stays() {
    run(async {
        let (fake, session) = many(350).await;
        let l = films(&session);
        let s = then(&l).await;
        l.pick_sort(&choice(&s.sort, "OptionRandom"));
        then(&l).await;
        let all = |s: &LibraryState| -> Vec<String> { s.items.iter().filter_map(|(_, i)| i.id.clone()).collect() };
        for start in [100, 200, 300] {
            l.need(start..start + 50);
            until(&mut l.watch(), "the part", |s| s.items.get(start + 49).is_some()).await;
        }
        let s = until(&mut l.watch(), "all of it", |s| s.items.all_read()).await;
        let (order, mut once) = (all(&s), all(&s));
        assert_ne!(name(&s, 0), "A Film 00026");
        once.sort_unstable();
        once.dedup();
        assert_eq!((order.len(), once.len()), (350, 350));

        fake.clear();
        l.refresh();
        let s = then(&l).await;
        assert_eq!(all(&s), order);
        assert!(!asked(&fake, "/Items").is_empty());
    });
}

#[test]
fn another_look_needs_no_other_items() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let first = then(&l).await;
        assert!(first.look.rows.is_none());
        fake.clear();
        l.pick_look("mode:list");
        let s = l.watch().borrow().clone();
        assert!(s.look.rows.is_some() && !s.loading && s.revision > first.revision);
        l.pick_look("image:Thumb");
        let s = then(&l).await;
        assert_eq!((s.list, asked(&fake, "/Items").len()), (first.list, 1), "another picture has to be asked for");
    });
}

// ------------------------------------------------------------------ pages

#[test]
fn an_open_library_follows_the_size_of_its_pages() {
    run(async {
        let (_fake, session) = many(250).await;
        let l = films(&session);
        let mut watch = l.watch();
        assert_eq!(loaded(&mut watch).await.items.len(), 250);
        session.settings.set_library_page_size(20);
        let s = until(&mut watch, "pages", |s| s.paging.is_some()).await;
        assert_eq!((s.items.len(), s.total), (20, Some(250)));
        session.settings.set_library_page_size(0);
        let s = until(&mut watch, "one list", |s| s.paging.is_none()).await;
        assert_eq!(s.items.len(), 250);
    });
}

#[test]
fn pages_for_those_who_want_them() {
    run(async {
        let (_fake, session) = many(250).await;
        session.settings.set_library_page_size(120);
        let l = films(&session);
        let s = then(&l).await;
        assert_eq!((s.items.len(), s.total), (120, Some(250)));
        assert_eq!(s.count(), Title::KeyArgs("ListPaging", vec!["1".into(), "120".into(), "250".into()]));
        l.need(100..120);
        let s = until(&mut l.watch(), "the rest of the page", |s| s.items.all_read()).await;
        let last = name(&s, 119).to_owned();
        l.turn_page(true);
        l.turn_page(true);
        let s = until(&mut l.watch(), "the last page", |s| s.items.len() == 10 && !s.loading).await;
        assert!(!s.paging.unwrap().has_next() && name(&s, 0) > last.as_str());
        assert_eq!(then(&films(&session)).await.paging.unwrap().start, 240, "it is remembered");
    });
}

// ------------------------------------------------------------------ news

#[test]
fn marks_show_at_once_and_stay_when_the_list_is_read_again() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let s = then(&l).await;
        let film = s.items.get(3).unwrap().clone();
        fake.rule(slow("/UserPlayedItems", 400));
        session.marks.played(&film, true);
        let played = |s: &LibraryState| s.items.get(3).and_then(|i| i.user_data.as_ref()?.played) == Some(true);
        until(&mut l.watch(), "the mark", played).await;
        l.refresh();
        assert!(l.watch().borrow().loading);
        let s = then(&l).await;
        assert!(played(&s), "the server does not have it yet");
    });
}

#[test]
fn a_mark_made_while_the_server_answers_is_not_lost() {
    run(async {
        let (fake, session) = many(5).await;
        let l = films(&session);
        let s = then(&l).await;
        let before: Vec<_> = s.items.iter().map(|(_, i)| i.clone()).collect();
        // The server looks up the list, takes in the mark, and only then the list arrives.
        fake.rule(Rule { path: "/Items?limit=100".into(), delay: Duration::from_millis(300), answer: Answer::Json(json!({ "Items": before, "TotalRecordCount": 5 })), ..Default::default() });
        fake.rule(Rule { path: "/UserFavoriteItems".into(), delay: Duration::from_millis(50), answer: Answer::Json(json!({})), ..Default::default() });
        session.marks.favorite(&before[2], true);
        let favorite = |s: &LibraryState| s.items.get(2).unwrap().user_data.as_ref().unwrap().is_favorite == Some(true);
        assert!(!favorite(&s));
        until(&mut l.watch(), "the mark", favorite).await;
        l.refresh();
        assert!(favorite(&then(&l).await));
    });
}

#[test]
fn new_films_come_after_a_while_and_nothing_jumps() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let first = then(&l).await;
        l.need(150..200);
        until(&mut l.watch(), "the second part", |s| s.items.get(150).is_some()).await;
        fake.many(320);
        fake.clear();
        let changed = |folder: u32| json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": [id(1)], "FoldersAddedTo": [id(folder)], "CollectionFolders": [id(folder)] } });
        fake.push(changed(10));
        sleep(Duration::from_millis(150)).await;
        assert!(parts(&fake).is_empty(), "that was another library");
        fake.push(changed(MANY));
        let s = until(&mut l.watch(), "the new films", |s| s.total != Some(300)).await;
        assert_eq!(s.list, first.list);
        assert!(s.items.get(150).is_some() && s.items.get(0).is_some(), "nothing goes away meanwhile");
        assert!(parts(&fake).contains(&100), "what is looked at is read first: {:?}", parts(&fake));
        assert!(!parts(&fake).contains(&0));
        let name_before = name(&s, 90).to_owned();
        l.need(80..100);
        let s = until(&mut l.watch(), "the first part anew", |s| name(s, 90) != name_before).await;
        assert!(s.revision > first.revision + 1, "its cards are other cards now");
        assert!(parts(&fake).contains(&0));
    });
}

#[test]
fn next_up_follows_what_was_watched() {
    run(async {
        let (fake, session) = many(1).await;
        let l = list(&session, ListQuery { item_type: Some("nextup".into()), ..Default::default() });
        then(&l).await;
        assert_eq!(asked(&fake, "/Shows/NextUp").len(), 1);
        fake.push(marks(json!([{ "ItemId": id(1), "Played": true }])));
        soon("the new answer", || asked(&fake, "/Shows/NextUp").len() == 2).await;
        let films = films(&session);
        then(&films).await;
        let before = asked(&fake, "/Items").len();
        fake.push(marks(json!([{ "ItemId": id(1), "Played": true }])));
        soon("the new answer", || asked(&fake, "/Shows/NextUp").len() == 3).await;
        assert_eq!(asked(&fake, "/Items").len(), before, "a library stays as it is");
    });
}

#[test]
fn a_page_that_is_drawn_can_say_what_it_needs() {
    run(async {
        let (_fake, session) = many(300).await;
        let l = films(&session);
        then(&l).await;
        let watch = l.watch();
        {
            let _drawn = watch.borrow();
            l.need(210..240);
        }
        until(&mut l.watch(), "that place", |s| s.items.get(239).is_some()).await;
    });
}

#[test]
fn a_failed_refresh_keeps_what_is_there() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        then(&l).await;
        fake.rule(fails("/Items", 500));
        l.refresh();
        let s = until(&mut l.watch(), "the problem", |s| s.problem.is_some()).await;
        assert_eq!((s.loading, s.items.len(), name(&s, 0)), (false, 300, "A Film 00026"));
        // Another order cannot be shown with the old items.
        l.pick_sort(&choice(&s.sort, "OptionReleaseDate"));
        let s = then(&l).await;
        assert_eq!((s.problem, s.items.len(), s.total), (Some(LoadProblem::Server), 0, None));
        assert!(s.nothing.is_none(), "nobody knows whether there is nothing");
        fake.clear();
        l.again();
        let s = until(&mut l.watch(), "the items", |s| s.items.len() == 300).await;
        assert_eq!(s.problem, None);
    });
}

#[test]
fn a_look_from_elsewhere_draws_everything_anew() {
    run(async {
        let (_fake, session) = many(3).await;
        let l = films(&session);
        let before = then(&l).await.revision;
        session.look_changed();
        until(&mut l.watch(), "a new drawing", |s| s.revision > before).await;
    });
}

// ------------------------------------------------------------------ tabs

#[test]
fn a_tab_left_and_opened_again_is_there_at_once() {
    run(async {
        let (fake, session) = many(300).await;
        fake.more(3);
        let l = films(&session);
        let first = then(&l).await;
        l.need(250..300);
        until(&mut l.watch(), "the end", |s| s.items.get(299).is_some()).await;
        l.show_tab(1);
        assert!(l.watch().borrow().items.is_empty() && l.watch().borrow().tab == 1);
        let s = then(&l).await;
        assert_eq!(s.view, View::Rows);
        assert_eq!(s.rows[0].title, Title::Key("HeaderContinueWatching"));
        assert!(s.rows.len() > 1 && s.rows.iter().all(|r| !r.items.is_empty()));
        fake.clear();
        l.show_tab(0);
        let s = l.watch().borrow().clone();
        assert_eq!((s.loading, s.list, s.items.len()), (false, first.list, 300));
        assert!(s.items.get(299).is_some() && asked(&fake, "/Items").is_empty());
        l.show_tab(99);
        assert_eq!(l.watch().borrow().tab, 0);
    });
}

#[test]
fn a_tab_that_was_left_follows_the_news() {
    run(async {
        let (fake, session) = many(300).await;
        let l = films(&session);
        let film = then(&l).await.items.get(3).unwrap().clone();
        l.show_tab(1);
        then(&l).await;
        fake.push(marks(json!([{ "ItemId": film.id, "Played": true, "IsFavorite": true }])));
        sleep(Duration::from_millis(100)).await;
        l.show_tab(0);
        let s = l.watch().borrow().clone();
        assert_eq!(s.items.get(3).unwrap().user_data.as_ref().unwrap().is_favorite, Some(true));
        l.show_tab(1);
        fake.many(301);
        fake.push(json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": [id(1)], "CollectionFolders": [id(MANY)] } }));
        sleep(Duration::from_millis(100)).await;
        l.show_tab(0);
        assert_eq!(l.watch().borrow().items.len(), 300, "the old ones are there at once");
        until(&mut l.watch(), "the new film", |s| s.items.len() == 301).await;
    });
}

#[test]
fn the_tab_a_user_starts_with() {
    run(async {
        let (_fake, session) = many(1).await;
        session.settings.set(&format!("landing-{}", id(MANY)), Some("suggestions"), true);
        let route = |kind, tab| Route::Library { kind, parent_id: Some(id(MANY)), collection_type: Some("movies".into()), tab };
        let l = Library::with(session.clone(), &route(LibraryKind::Movies, None), QUIET).unwrap();
        assert_eq!((l.watch().borrow().tab, l.watch().borrow().view), (1, View::Rows));
        let l = Library::with(session.clone(), &route(LibraryKind::Movies, Some(99)), QUIET).unwrap();
        assert_eq!(l.watch().borrow().tab, 0, "there is no such tab");
        let l = Library::with(session.clone(), &Route::Library { kind: LibraryKind::LiveTv, parent_id: None, collection_type: Some("livetv".into()), tab: Some(0) }, QUIET).unwrap();
        assert_eq!((l.watch().borrow().view, l.watch().borrow().loading), (View::LiveTv, false));
        assert!(Library::with(session, &Route::home(), QUIET).is_none());
    });
}

#[test]
fn pictures_for_the_background() {
    run(async {
        let (fake, session) = many(3).await;
        let l = films(&session);
        session.settings.set("enableBackdrops", Some("false"), false);
        assert!(l.backdrops().await.is_empty());
        assert!(!asked(&fake, "/Items").iter().any(|q| q.contains("imageTypes=Backdrop")));
        session.settings.set("enableBackdrops", Some("true"), false);
        assert!(!l.backdrops().await.is_empty());
        assert!(asked(&fake, "/Items").iter().any(|q| q.contains("imageTypes=Backdrop") && q.contains("limit=20")));
        let l = list(&session, ListQuery::default());
        assert!(l.backdrops().await.is_empty(), "a list has none");
    });
}

#[test]
fn genres_are_rows_that_go_on() {
    run(async {
        let (fake, session) = many(3).await;
        fake.more(3);
        let genre = |n: u32| json!({ "Id": id(5000 + n), "Name": format!("Genre {n:02}"), "Type": "Genre" });
        let page = |range: std::ops::Range<u32>| Answer::Json(json!({ "Items": range.map(genre).collect::<Vec<_>>() }));
        fake.rule(Rule { path: "/Genres?startIndex=0".into(), answer: page(0..10), ..Default::default() });
        fake.rule(Rule { path: "/Genres?startIndex=10".into(), answer: page(10..13), ..Default::default() });
        let l = Library::with(session, &library(LibraryKind::Movies, 10, 4), QUIET).unwrap();
        let s = then(&l).await;
        assert_eq!((s.rows.len(), s.more_rows, s.letters), (10, true, true));
        assert_eq!(s.rows[0].title, Title::Text("Genre 00".into()));
        l.more_rows();
        l.more_rows();
        let s = until(&mut l.watch(), "the rest", |s| s.rows.len() == 13).await;
        assert!(!s.more_rows);
        assert_eq!(asked(&fake, "/Genres").len(), 2);
        // Read again: as many as there were, in one go, and nothing moves meanwhile.
        fake.rule(Rule { path: "/Genres?limit=13".into(), answer: page(0..12), ..Default::default() });
        l.refresh();
        assert_eq!(l.watch().borrow().rows.len(), 13);
        let s = then(&l).await;
        assert_eq!((s.rows.len(), s.more_rows, s.rows[11].id.clone()), (12, false, format!("genre-{}", id(5011))));
        // A letter: other rows.
        fake.rule(Rule { path: "/Genres?nameStartsWith=G".into(), answer: page(3..5), delay: Duration::from_millis(100), ..Default::default() });
        let before = s.list;
        l.pick_letter("G");
        assert_eq!(l.watch().borrow().rows.len(), 12, "the old ones stay until then");
        let s = then(&l).await;
        assert_eq!((s.rows.len(), s.letter.as_deref(), s.list > before), (2, Some("G"), true));
    });
}

#[test]
fn what_comes_up_is_in_days() {
    run(async {
        let (_fake, session) = many(1).await;
        let l = Library::with(session, &library(LibraryKind::Tv, 11, 2), QUIET).unwrap();
        let s = then(&l).await;
        assert_eq!(s.view, View::Rows);
        assert!(!s.more_rows && s.problem.is_none());
        assert!(!s.rows.is_empty() || s.nothing == Some(("MessageNothingHere", "MessagePleaseEnsureInternetMetadata")));
    });
}

#[test]
fn a_row_that_fails_leaves_the_others() {
    run(async {
        let (fake, session) = many(3).await;
        fake.rule(fails("/Items/Latest", 500));
        let l = Library::with(session, &library(LibraryKind::Movies, 10, 1), QUIET).unwrap();
        let s = then(&l).await;
        assert!(!s.rows.is_empty() && s.problem == Some(LoadProblem::Server));
        let before = s.rows.len();
        fake.clear();
        l.again();
        until(&mut l.watch(), "the missing row", |s| s.rows.len() > before && s.problem.is_none()).await;
    });
}

// ------------------------------------------------------------------ lists

#[test]
fn a_list_about_something() {
    run(async {
        let (fake, session) = many(3).await;
        fake.more(3);
        let l = list(&session, ListQuery { genre_id: Some(id(9201)), ..Default::default() });
        let s = then(&l).await;
        assert_eq!(s.title, Title::Text("Drama".into()));
        assert!(!s.items.is_empty() && s.tabs.is_empty());
        assert!(asked(&fake, "/Items").iter().any(|q| q.contains("genreIds=")));

        fake.rule(fails(&format!("/Items/{}", id(9202)), 404));
        let l = list(&session, ListQuery { genre_id: Some(id(9202)), ..Default::default() });
        let s = then(&l).await;
        assert_eq!((s.problem, s.items.len()), (Some(LoadProblem::Gone), 0), "and not everything there is");
    });
}

#[test]
fn a_list_of_favourites() {
    run(async {
        let (_fake, session) = many(3).await;
        let l = list(&session, ListQuery { item_type: Some("Movie".into()), is_favorite: Some(true), ..Default::default() });
        let s = then(&l).await;
        assert_eq!(s.title, Title::Key("Movies"));
        assert!(!s.items.is_empty());
        assert!(s.items.iter().all(|(_, i)| i.user_data.as_ref().unwrap().is_favorite == Some(true)));
    });
}

#[test]
fn programs_can_be_filtered_by_genre() {
    run(async {
        let (fake, session) = many(3).await;
        fake.rule(Rule { path: "/LiveTv/Programs".into(), answer: Answer::Json(json!({ "Items": [{ "Id": id(1), "Name": "News", "Type": "Program" }], "TotalRecordCount": 1 })), ..Default::default() });
        let l = list(&session, ListQuery { item_type: Some("Programs".into()), is_airing: Some(true), ..Default::default() });
        assert_eq!(then(&l).await.items.len(), 1);
        l.ask_filters();
        let s = until(&mut l.watch(), "the genres", |s| s.filters.choices().any(|c| c.text == Title::Text("Drama".into()))).await;
        l.pick_filter(&s.filters.choices().next().unwrap().id.clone());
        assert!(then(&l).await.buttons.filtered);
        l.ask_filters();
        sleep(Duration::from_millis(50)).await;
        assert_eq!(asked(&fake, "/Items/Filters2").len(), 1, "they are asked for once");
        assert!(asked(&fake, "/LiveTv/Programs/Recommended").last().unwrap().contains("genreIds="));
    });
}

// ------------------------------------------------------------------ several at once

#[test]
fn everything_selected_and_watched() {
    run(async {
        let (fake, session) = many(250).await;
        let l = films(&session);
        let first = then(&l).await;
        l.select(1);
        assert!(l.watch().borrow().is_selected(1) && !l.watch().borrow().is_selected(0));
        assert_eq!(first.actions[..2], [BulkAction::SelectAll, BulkAction::Delete]);
        l.act(BulkAction::SelectAll);
        let s = until(&mut l.watch(), "all of them", |s| s.selection.count() == 250).await;
        assert!(s.items.get(200).is_none(), "nobody has to read them for that");
        l.act(BulkAction::MarkPlayed);
        let s = until(&mut l.watch(), "the marks", |s| s.items.get(5).and_then(|i| i.user_data.as_ref()?.played) == Some(true)).await;
        assert!(!s.selection.active());
        let marked = || fake.seen().iter().filter(|r| r.method == "POST" && r.path.starts_with("/UserPlayedItems/")).count();
        soon("every mark", || marked() == 250).await;
    });
}

#[test]
fn nothing_is_deleted_without_a_question() {
    run(async {
        let (fake, session) = many(30).await;
        let l = films(&session);
        let s = then(&l).await;
        let mut events = l.events();
        let deleted = || fake.seen().into_iter().filter(|r| r.method == "DELETE").map(|r| r.path).collect::<Vec<_>>();
        l.select(0);
        l.select(2);
        l.act(BulkAction::Delete);
        let Ok(LibraryEvent::Ask { question, title_key, count, .. }) = events.recv().await else { panic!("no question") };
        assert_eq!((title_key, count), ("HeaderDeleteItems", 2));
        // What is selected after the question is not what was asked about.
        l.select(4);
        l.go_on(question + 1);
        sleep(Duration::from_millis(50)).await;
        assert!(deleted().is_empty());
        l.go_on(question);
        soon("two gone", || deleted().len() == 2).await;
        let mut wanted: Vec<String> = [0, 2].map(|i| format!("/Items/{}", s.items.get(i).unwrap().id.as_deref().unwrap())).into();
        let mut got = deleted();
        wanted.sort();
        got.sort();
        assert_eq!(got, wanted);
        l.go_on(question);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(deleted().len(), 2, "a question is answered once");
    });
}

#[test]
fn what_cannot_be_deleted_is_said() {
    run(async {
        let (fake, session) = many(30).await;
        let l = films(&session);
        then(&l).await;
        let mut events = l.events();
        fake.rule(Rule { method: "DELETE", ..fails("/Items/", 403) });
        l.select(0);
        l.act(BulkAction::Delete);
        let Ok(LibraryEvent::Ask { question, .. }) = events.recv().await else { panic!("no question") };
        l.go_on(question);
        assert_eq!(events.recv().await.unwrap(), LibraryEvent::Say { text_key: "ErrorDeletingItem" });
    });
}

#[test]
fn a_filter_ends_the_selection() {
    run(async {
        let (_fake, session) = many(30).await;
        let l = films(&session);
        then(&l).await;
        l.select(0);
        l.refresh();
        assert!(then(&l).await.is_selected(0), "the same list keeps it");
        l.pick_filter("status:IsUnplayed");
        assert!(!l.watch().borrow().selection.active());
    });
}

// ------------------------------------------------------------------ to play, to jump, to draw

#[test]
fn what_is_played() {
    run(async {
        let (_fake, session) = many(700).await;
        let l = films(&session);
        then(&l).await;
        let all = l.to_play(false).await.unwrap();
        assert_eq!((all.items.len(), all.shuffle, all.items[0].name.as_deref()), (300, false, Some("A Film 00026")));
        let rest = l.from_here(650).await.unwrap();
        assert_eq!(rest.len(), 50);
        let some = l.from_here(120).await.unwrap();
        assert_eq!((some.len(), some[0].id.clone()), (300, {
            l.need(120..121);
            until(&mut l.watch(), "that film", |s| s.items.get(120).is_some()).await.items.get(120).unwrap().id.clone()
        }));
    });
}

#[test]
fn a_list_is_never_played_as_the_whole_library() {
    run(async {
        let (fake, session) = many(3).await;
        fake.more(3);
        fake.rule(slow(&format!("/Items/{}", id(9201)), 100));
        let l = list(&session, ListQuery { genre_id: Some(id(9201)), ..Default::default() });
        l.pick_filter("IsUnplayed");
        // Nobody knows yet what the list is about.
        l.to_play(true).await.unwrap();
        let asked = asked(&fake, "/Items");
        assert!(!asked.is_empty() && asked.iter().all(|q| q.contains("genreIds=")), "{asked:?}");
    });
}

#[test]
fn typing_finds_the_place() {
    run(async {
        let (_fake, session) = many(520).await;
        let l = films(&session);
        let s = then(&l).await;
        assert_eq!(l.place_of("B").await, Some(20), "in what was read");
        assert_eq!(l.place_of("m").await, Some(240), "in what was not");
        assert_eq!(l.place_of("#").await, Some(0));
        assert_eq!(l.place_of("7").await, None);
        l.pick_sort(&choice(&s.sort, "Name"));
        then(&l).await;
        assert_eq!(l.place_of("m").await, Some(260), "downwards, too");
    });
}

#[test]
fn cards_and_rows_for_a_place() {
    run(async {
        let (_fake, session) = many(300).await;
        let l = films(&session);
        let s = then(&l).await;
        let tr = |key: &str, args: &[&str]| format!("{key}({})", args.join(","));
        let draw = Draw { width: 150.0, scale: 1.0, locale: "en-US", now: Default::default(), tr_args: &tr };
        let cards = s.cards(&session, 98..102, &draw);
        assert_eq!(cards.len(), 4);
        assert!(cards[1].is_some() && cards[2].is_none(), "the rest was not read");
        let card = s.card(&session, 0, &draw).unwrap();
        assert_eq!(card.lines[0], "A Film 00026");
        assert!(card.image_url.is_some() && s.look.shape.aspect().unwrap() < 1.0);
        l.pick_look("mode:list");
        let s = l.watch().borrow().clone();
        let row = s.row(&session, 0, &draw).unwrap();
        assert_eq!(row.lines, ["A Film 00026"]);
        assert!(row.played_button && row.favorite_button && row.picture.is_some() && !row.info.is_empty());
        assert_eq!(s.items.get(0).unwrap().r#type, Some(BaseItemKind::Movie));
    });
}
