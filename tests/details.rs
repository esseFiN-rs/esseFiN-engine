//! The page of one item, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use essefin_engine::jellyfin::details::sections::{Look, Part, Within};
use essefin_engine::jellyfin::details::{Details, DetailsEvent, DetailsState, Timing};
use essefin_engine::jellyfin::mediainfo::Ctx;
use essefin_engine::jellyfin::route::{DetailsLookup, DetailsTarget, Route};
use essefin_engine::jellyfin::session::Session;
use essefin_engine::jellyfin::start::{Nothing, Trailers};
use fake_server::{Answer, Fake, Rule};
use media_rules::problem::LoadProblem;
use serde_json::{Value, json};
use tokio::sync::watch;

const HARBOR: u32 = 7000;
const LONG: u32 = 202;
const SEASON_1: u32 = 2021;
const SEASON_2: u32 = 2022;

/// Nothing is read again by itself unless a test is about that.
const QUIET: Timing = Timing { next: Duration::from_secs(60), settle: Duration::from_secs(60) };
const QUICK: Timing = Timing { next: Duration::from_millis(20), settle: Duration::from_millis(20) };

fn target(n: u32) -> DetailsTarget {
    DetailsTarget::item(id(n), None)
}

fn open(s: &Arc<Session>, n: u32, timing: Timing) -> (Details, watch::Receiver<DetailsState>) {
    let page = Details::with(s.clone(), target(n), timing);
    let watch = page.watch();
    (page, watch)
}

async fn loaded(watch: &mut watch::Receiver<DetailsState>) -> DetailsState {
    until(watch, "the end of loading", |s| !s.loading).await
}

fn parts(s: &DetailsState) -> Vec<Part> {
    s.sections.iter().map(|s| s.part).collect()
}

fn names(s: &DetailsState, part: Part) -> Vec<String> {
    s.sections.iter().filter(|s| s.part == part).flat_map(|s| s.row.items.iter()).map(|i| i.name.clone().unwrap_or_default()).collect()
}

fn with<T>(f: impl FnOnce(&Ctx) -> T) -> T {
    let tr = |k: &str| k.to_owned();
    let tr_args = |k: &str, a: &[&str]| if a.is_empty() { k.to_owned() } else { format!("{k}({})", a.join(",")) };
    f(&Ctx { tr: &tr, tr_args: &tr_args, locale: "en-US", now: chrono::Utc::now(), guide_indicator: &|_| false })
}

fn play_text(s: &DetailsState, session: &Session) -> String {
    with(|c| s.buttons(session, c)).unwrap().play.map(|p| p.text).unwrap_or_default()
}

fn answers(path: &str, answer: Value) -> Rule {
    Rule { path: path.into(), answer: Answer::Json(answer), ..Default::default() }
}

async fn connected(fake: &Fake) {
    let f = fake.clone();
    soon("the socket", move || f.sockets() > 0).await;
}

#[test]
fn a_film_with_everything_that_belongs_to_it() {
    run(async {
        let fake = server().await;
        fake.harbor();
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, HARBOR, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(parts(&s), [Part::AdditionalParts, Part::Cast, Part::GuestCast, Part::Extras, Part::Collections, Part::Similar]);
        assert_eq!(names(&s, Part::Extras), ["On the pier", "Lost scene"]);
        assert_eq!(names(&s, Part::GuestCast), ["Gil Guest"]);
        assert_eq!(s.problem, None);
        let header = with(|c| s.header(&session, c)).unwrap();
        assert_eq!((header.title[0].text.as_str(), header.original_title.as_str(), header.web.len()), ("Harbor", "Hafen", 1));
        let buttons = with(|c| s.buttons(&session, c)).unwrap();
        assert!(buttons.trailer && buttons.play.is_some_and(|p| !p.resume) && buttons.favorite == Some(true));
        // An extra plays when it is pressed; what is similar opens.
        let of = |part| s.sections.iter().find(|s| s.part == part).unwrap();
        assert_eq!(of(Part::Extras).play_from(1).unwrap().items[0].name.as_deref(), Some("Lost scene"));
        assert_eq!(of(Part::Similar).play_from(0), None);
        let cards = with(|c| of(Part::Cast).card_models(&session, s.item.as_ref().unwrap(), 150.0, 1.0, c));
        assert!(cards[0].lines[0] == "Alex Actor" && cards[0].lines[1] == "PersonRole(Lead)", "{:?}", cards[0].lines);
        let Ok(Trailers::OnServer(trailer)) = page.trailers().await else { panic!("no trailer") };
        assert_eq!(trailer.items[0].name.as_deref(), Some("Harbor trailer"));
    });
}

#[test]
fn a_version_brings_its_own_tracks() {
    run(async {
        let fake = server().await;
        fake.harbor();
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, HARBOR, QUIET);
        let s = loaded(&mut watch).await;
        let shown = |s: &DetailsState| with(|c| s.tracks(&session, &Nothing, c)).unwrap();
        let t = shown(&s);
        assert_eq!((t.versions.len(), t.audio.len(), t.subtitles.len()), (2, 2, 3));
        page.pick_audio(3);
        page.pick_subtitle(4);
        let start = page.start(false).await.unwrap();
        assert_eq!((start.source, start.audio, start.subtitle, start.at), (Some(id(HARBOR)), Some(3), Some(4), Some(0)));

        page.pick_version(&id(HARBOR + 1));
        let s = until(&mut watch, "the version", |s| s.item.as_ref().is_some_and(|i| i.id == Some(id(HARBOR + 1)))).await;
        let t = shown(&s);
        assert!(t.versions[1].selected && t.audio.len() == 1, "{t:?}");
        assert_eq!(s.opened.as_ref().unwrap().id, Some(id(HARBOR)));
        let start = page.start(false).await.unwrap();
        assert_eq!((start.source, start.audio, start.subtitle), (Some(id(HARBOR + 1)), None, None), "picks are of the version before");

        // Read again: it is still this version.
        page.refresh();
        let s = loaded(&mut watch).await;
        assert_eq!(s.item.as_ref().unwrap().id, Some(id(HARBOR + 1)));
        // What the player found out about the versions takes the place of the server's list.
        page.set_sources(&id(HARBOR), vec![]);
        page.set_sources(&id(1), vec![Default::default()]);
        assert_eq!(watch.borrow().opened.as_ref().unwrap().media_sources, Some(vec![]));
    });
}

#[test]
fn a_version_that_comes_too_late_is_dropped() {
    run(async {
        let fake = server().await;
        fake.harbor();
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, HARBOR, QUIET);
        loaded(&mut watch).await;
        fake.rule(slow(&format!("/Items/{}", id(HARBOR + 1)), 150));
        page.pick_version(&id(HARBOR + 1));
        page.pick_version(&id(HARBOR));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(watch.borrow().item.as_ref().unwrap().id, Some(id(HARBOR)));
    });
}

#[test]
fn a_series_plays_the_next_episode() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        connected(&fake).await;
        let (page, mut watch) = open(&session, LONG, QUICK);
        let s = loaded(&mut watch).await;
        assert_eq!(parts(&s), [Part::NextUp, Part::Children, Part::Similar]);
        assert!(Part::NextUp.comes_first() && !Part::Children.comes_first());
        assert_eq!(names(&s, Part::Children), ["Season 1", "Season 2"]);
        assert_eq!(play_text(&s, &session), "ResumeEpisodeCode(1,4)");
        let start = page.start(false).await.unwrap();
        assert_eq!((start.items[0].id.clone(), start.resume), (Some(id(5004)), true));

        // The fourth was watched: a little later the fifth is next.
        let fourth = item(&session, 5004).await;
        session.marks.played(&fourth, true);
        let s = until(&mut watch, "the fifth episode", |s| names(s, Part::NextUp) == ["Secret title 1x5"]).await;
        assert_eq!(play_text(&s, &session), "PlayEpisodeCode(1,5)");
    });
}

#[test]
fn from_season_to_season() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, SEASON_1, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!((parts(&s), names(&s, Part::List).len()), (vec![Part::List], 8));
        assert_eq!(s.sections[0].look, Look::Episodes);
        assert_eq!(play_text(&s, &session), "ResumeEpisodeCode(1,4)");
        let picker = with(|c| s.season_picker(c.tr_args)).unwrap();
        assert_eq!((picker.seasons.len(), picker.seasons[0].selected, picker.before, picker.after), (2, true, false, true));
        assert_eq!(s.season_beside(-1), None);

        let next = s.season_beside(1).unwrap();
        assert_eq!(next.lookup, DetailsLookup::Item(id(SEASON_2)));
        page.show(next);
        // The way back is there before any answer.
        let s = watch.borrow().clone();
        assert!(s.item.is_none() && s.loading && s.season_beside(-1).is_some() && s.season_beside(1).is_none());
        let s = loaded(&mut watch).await;
        assert_eq!(names(&s, Part::List), ["Secret title 2x1", "Secret title 2x2", "Secret title 2x3"]);
    });
}

#[test]
fn an_episode_shows_more_of_its_season() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        let (_page, mut watch) = open(&session, 5004, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(parts(&s), [Part::MoreFromSeason]);
        assert_eq!((s.sections[0].start, s.sections[0].row.items.len()), (2, 8));
    });
}

#[test]
fn nothing_is_given_away_of_an_episode() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let episode = json!({ "Id": id(5007), "Name": "Secret", "Type": "Episode", "MediaType": "Video", "SeriesId": id(LONG), "SeasonId": id(SEASON_1),
            "SeriesName": "Long Road", "ParentIndexNumber": 1, "IndexNumber": 7, "Overview": "Secret plot", "ImageTags": { "Primary": "own" }, "UserData": { "Played": false },
            "Chapters": [{ "Name": "The end", "StartPositionTicks": 50, "ImageTag": "t" }] });
        fake.rule(Rule { times: Some(1), ..answers(&format!("/Items/{}", id(5007)), episode) });
        let session = signed_in(&fake).await;
        session.settings.set_hide_spoilers(true);
        session.look_changed();
        let (_page, mut watch) = open(&session, 5007, QUIET);
        let s = loaded(&mut watch).await;
        assert!(s.is_hidden(&session));
        assert_eq!(parts(&s), [Part::MoreFromSeason]);
        let header = with(|c| s.header(&session, c)).unwrap();
        assert!(!format!("{header:?}").contains("Secret"), "{header:?}");
        let pictures = s.pictures(&session, Default::default(), 1200.0, 1.0).unwrap();
        assert!(pictures.poster.is_none_or(|p| !p.contains("own")));
        let more = with(|c| s.sections[0].card_models(&session, s.item.as_ref().unwrap(), 200.0, 1.0, c));
        assert!(more[0].lines[0].contains("1x1") && !more[6].lines.concat().contains("Secret"), "{:?}", more[6].lines);

        // "Show": title and scenes come without a request.
        fake.clear();
        session.reveal(s.item.as_ref().unwrap());
        let s = until(&mut watch, "the scenes", |s| parts(s) == [Part::MoreFromSeason, Part::Scenes]).await;
        assert!(format!("{:?}", with(|c| s.header(&session, c))).contains("Secret plot"));
        let start = s.scene(0).unwrap();
        assert_eq!((start.at, start.resume), (Some(50), false));
        assert!(fake.seen().iter().all(|r| !r.path.starts_with("/Items")));
    });
}

#[test]
fn a_playlist_can_be_put_in_order() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        let (_page, mut watch) = open(&session, 6001, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(s.sections[0].within, Within::Playlist { id: id(6001), may_edit: false }, "the server knows no right");
        assert_eq!(s.sections[0].play_from(2).map(|p| (p.items.len(), p.index)), Some((5, 2)));

        fake.rule(answers(&format!("/Playlists/{}/Users", id(6001)), json!({ "UserId": "u", "CanEdit": true })));
        fake.rule(Rule { method: "POST", answer: Answer::Status(204), path: format!("/Playlists/{}/Items/entry0/Move/3", id(6001)), ..Default::default() });
        let (page, mut watch) = open(&session, 6001, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(s.sections[0].within, Within::Playlist { id: id(6001), may_edit: true });
        fake.clear();
        fake.rule(Rule { method: "POST", answer: Answer::Status(204), path: format!("/Playlists/{}/Items/entry0/Move/3", id(6001)), delay: Duration::from_millis(200), ..Default::default() });
        let before = names(&watch.borrow(), Part::List);
        let moving = page.clone();
        let moving = tokio::spawn(async move { moving.move_entry("entry0", 3).await });
        // The entry stands there at once, before the server has said yes.
        let s = until(&mut watch, "the new order", |s| names(s, Part::List)[3] == before[0]).await;
        assert_eq!(names(&s, Part::List)[..3], before[1..4]);
        assert!(!s.loading);
        moving.await.unwrap().unwrap();
        loaded(&mut watch).await;
        assert_eq!(asked(&fake, &format!("/Playlists/{}/Items", id(6001))).len(), 1, "read again");
    });
}

#[test]
fn a_collection_by_kind() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        let (_page, mut watch) = open(&session, 6002, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(s.sections.iter().map(|s| (s.part, s.row.id.as_str(), s.row.items.len())).collect::<Vec<_>>(), [(Part::Collection, "CollectionMovies", 2), (Part::Collection, "CollectionSeries", 1)]);
        assert_eq!(s.sections[1].within, Within::Collection(id(6002)));
        assert!(with(|c| s.buttons(&session, c)).unwrap().shuffle);
    });
}

#[test]
fn an_empty_collection_plays_nothing() {
    run(async {
        let fake = server().await;
        fake.more(8);
        fake.rule(answers("/Items?parentId", json!({ "Items": [], "TotalRecordCount": 0 })));
        let session = signed_in(&fake).await;
        let (_page, mut watch) = open(&session, 6002, QUIET);
        let s = loaded(&mut watch).await;
        let b = with(|c| s.buttons(&session, c)).unwrap();
        assert!(b.play.is_none() && !b.shuffle);
        // It says so with an empty list.
        assert_eq!((parts(&s), names(&s, Part::Collection).len()), (vec![Part::Collection], 0));
    });
}

#[test]
fn a_person_and_what_they_were_in() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let person = json!({ "Id": id(9001), "Name": "Alex Actor", "Type": "Person", "MovieCount": 12, "EpisodeCount": 1 });
        fake.rule(Rule { times: Some(1), ..answers(&format!("/Items/{}", id(9001)), person) });
        fake.rule(answers("/Items?includeItemTypes=Movie", json!({ "Items": [{ "Id": id(100), "Name": "Aurora", "Type": "Movie" }], "TotalRecordCount": 12 })));
        fake.rule(fails("/Items?includeItemTypes=Episode", 500));
        fake.rule(answers("/Items?includeItemTypes=Book", json!({ "Items": [], "TotalRecordCount": 0 })));
        fake.rule(answers("/Items?includeItemTypes=AudioBook", json!({ "Items": [], "TotalRecordCount": 0 })));
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, 9001, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(names(&s, Part::List), ["Aurora"]);
        assert!(matches!(&s.sections[0].row.link, Some(Route::List(q)) if q.person_id == Some(id(9001))), "there are more");
        assert_eq!((s.sections[1].look.clone(), s.problem), (Look::Failed, Some(LoadProblem::Server)));
        assert!(asked(&fake, "/Items").iter().any(|q| q.contains("isMissing=false") && q.contains("personIds")));

        // Back in front, or "Try again": what failed is there now, the rest stays.
        fake.clear();
        fake.rule(answers("/Items?includeItemTypes=Movie", json!({ "Items": [{ "Id": id(100), "Name": "Aurora", "Type": "Movie" }], "TotalRecordCount": 1 })));
        let person = json!({ "Id": id(9001), "Name": "Alex Actor", "Type": "Person", "MovieCount": 1 });
        fake.rule(Rule { times: Some(1), ..answers(&format!("/Items/{}", id(9001)), person) });
        page.back_in_front();
        let s = loaded(&mut watch).await;
        assert_eq!(s.problem, None);
        assert!(s.sections.iter().all(|s| s.look != Look::Failed) && s.sections[0].row.link.is_none());
    });
}

#[test]
fn without_an_answer_the_page_is_the_problem() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, 4242, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!((s.item.is_none(), s.problem), (true, Some(LoadProblem::Gone)));
        // Another item in its place.
        page.show(target(100));
        assert_eq!(watch.borrow().problem, None);
        let s = loaded(&mut watch).await;
        assert_eq!(s.item.unwrap().name.as_deref(), Some("Aurora"));

        // Shown already: what is there stays, with a notice.
        fake.rule(fails("/", 500));
        page.refresh();
        let s = loaded(&mut watch).await;
        assert_eq!((s.item.is_some(), parts(&s).contains(&Part::Cast), s.problem), (true, true, Some(LoadProblem::Server)));
    });
}

#[test]
fn a_part_that_fails_leaves_the_rest() {
    run(async {
        let fake = server().await;
        fake.more(8);
        fake.rule(fails(&format!("/Shows/{}/Seasons", id(LONG)), 500));
        fake.rule(fails(&format!("/Items/{}/Similar", id(LONG)), 500));
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, LONG, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(parts(&s), [Part::NextUp, Part::Children], "an extra that fails stays away");
        assert_eq!((s.sections[1].look.clone(), s.problem), (Look::Failed, Some(LoadProblem::Server)));
        fake.clear();
        page.refresh();
        let s = loaded(&mut watch).await;
        assert_eq!((names(&s, Part::Children).len(), s.problem), (2, None));
        // It fails when it is read again: the seasons stay.
        fake.rule(fails(&format!("/Shows/{}/Seasons", id(LONG)), 500));
        page.refresh();
        let s = loaded(&mut watch).await;
        assert_eq!((names(&s, Part::Children).len(), s.problem), (2, Some(LoadProblem::Server)));
    });
}

#[test]
fn answers_for_an_item_left_behind_are_dropped() {
    run(async {
        let fake = server().await;
        fake.harbor();
        fake.rule(slow(&format!("/Items/{}", id(HARBOR)), 150));
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, HARBOR, QUIET);
        tokio::time::sleep(Duration::from_millis(50)).await;
        page.show(target(100));
        let s = loaded(&mut watch).await;
        assert_eq!(s.item.as_ref().unwrap().name.as_deref(), Some("Aurora"));
        tokio::time::sleep(Duration::from_millis(400)).await;
        let s = watch.borrow().clone();
        assert_eq!((parts(&s), s.item.unwrap().name.as_deref()), (vec![Part::Cast, Part::Similar], Some("Aurora")));
    });
}

#[test]
fn marks_show_everywhere_at_once() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        connected(&fake).await;
        let (_page, mut watch) = open(&session, SEASON_1, QUIET);
        loaded(&mut watch).await;
        fake.push(marks(json!([
            { "ItemId": id(5005), "Played": true, "PlaybackPositionTicks": 0 },
            { "ItemId": id(5004), "Played": true, "PlaybackPositionTicks": 0 },
            { "ItemId": id(SEASON_1), "Played": false, "UnplayedItemCount": 3, "IsFavorite": true }
        ])));
        let s = until(&mut watch, "the marks", |s| s.item.as_ref().is_some_and(|i| i.user_data.as_ref().unwrap().is_favorite == Some(true))).await;
        assert_eq!(play_text(&s, &session), "PlayEpisodeCode(1,6)");
        assert_eq!(s.seasons[0].user_data.as_ref().unwrap().unplayed_item_count, Some(3));
    });
}

#[test]
fn what_is_marked_while_it_loads_is_not_lost() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        connected(&fake).await;
        // The answer is from before the message.
        let old = json!({ "Id": id(103), "Name": "Driftwood", "Type": "Movie", "MediaType": "Video", "UserData": { "Played": false, "IsFavorite": false } });
        fake.rule(Rule { times: Some(1), delay: Duration::from_millis(200), ..answers(&format!("/Items/{}", id(103)), old) });
        let (_page, mut watch) = open(&session, 103, QUIET);
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake.push(marks(json!([{ "ItemId": id(103), "Played": true }])));
        let s = loaded(&mut watch).await;
        assert_eq!(s.item.unwrap().user_data.as_ref().unwrap().played, Some(true));
    });
}

#[test]
fn a_mark_that_is_under_way_is_on_fresh_answers() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let film = item(&session, 103).await;
        // The server has not taken it yet when the page is read.
        fake.rule(Rule { method: "POST", ..slow("/UserPlayedItems", 400) });
        session.marks.played(&film, true);
        let (_page, mut watch) = open(&session, 103, QUIET);
        let s = until(&mut watch, "the film", |s| s.item.is_some()).await;
        assert_eq!(s.item.unwrap().user_data.as_ref().unwrap().played, Some(true));
    });
}

#[test]
fn a_deleted_item_makes_room_for_its_parent() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        connected(&fake).await;
        let removed = |n: u32| json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": [], "ItemsRemoved": [id(n)], "FoldersAddedTo": [], "FoldersRemovedFrom": [], "CollectionFolders": [] } });
        let (season, mut in_season) = open(&session, SEASON_1, QUIET);
        let (episode, mut watch) = open(&session, 5005, QUIET);
        loaded(&mut watch).await;
        loaded(&mut in_season).await;
        let (mut events, mut others) = (episode.events(), season.events());
        fake.push(removed(5005));
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("an event").unwrap();
        assert_eq!(event, DetailsEvent::Leave(Route::Details(DetailsTarget::item(id(SEASON_1), Some(fake_server::SERVER_ID.into())))));
        // The season only loses the episode.
        let s = until(&mut in_season, "one less", |s| names(s, Part::List).len() == 7).await;
        assert!(!names(&s, Part::List).contains(&"Secret title 1x5".to_owned()));
        assert!(others.try_recv().is_err());
    });
}

#[test]
fn changes_of_the_library_are_followed() {
    run(async {
        let fake = server().await;
        fake.more(4);
        let session = signed_in(&fake).await;
        connected(&fake).await;
        let (_page, mut watch) = open(&session, SEASON_1, QUICK);
        let s = loaded(&mut watch).await;
        assert_eq!(names(&s, Part::List).len(), 4);
        let change = |folder: u32| json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": [id(5005)], "ItemsRemoved": [], "FoldersAddedTo": [id(folder)] } });
        fake.clear();
        fake.push(change(10));
        fake.more(6);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(fake.seen().is_empty(), "not about this season");
        fake.push(change(SEASON_1));
        until(&mut watch, "the new episodes", |s| names(s, Part::List).len() == 6).await;
    });
}

#[test]
fn programs_play_their_channel() {
    run(async {
        let fake = server().await;
        fake.live_tv();
        let session = signed_in(&fake).await;
        // The first program of channel 1.
        let (page, mut watch) = open(&session, 10_000 + 48, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!(parts(&s), [Part::Similar]);
        let start = page.start(false).await.unwrap();
        assert_eq!(start.items[0].name.as_deref(), Some("Channel 1"));

        let (_page, mut watch) = open(&session, 7001, QUIET);
        let s = loaded(&mut watch).await;
        assert_eq!((parts(&s), s.sections[0].look.clone()), (vec![Part::Guide], Look::Guide));
        let timer = DetailsTarget { lookup: DetailsLookup::SeriesTimer(id(7980)), server_id: None, context: None };
        let page = Details::with(session.clone(), timer, QUIET);
        let mut watch = page.watch();
        let s = loaded(&mut watch).await;
        assert!(s.timer.is_some() && s.problem.is_none());
        let b = with(|c| s.buttons(&session, c)).unwrap();
        assert!(b.play.is_none());
    });
}

#[test]
fn mixes_and_the_split_say_what_went_wrong() {
    run(async {
        let fake = server().await;
        fake.harbor();
        let session = signed_in(&fake).await;
        let (page, mut watch) = open(&session, HARBOR, QUIET);
        loaded(&mut watch).await;
        let mix = format!("/Items/{}/InstantMix", id(HARBOR));
        fake.rule(answers(&mix, json!({ "Items": [] })));
        assert_eq!(page.mix().await, Err("MixFailed"));
        fake.rule(answers(&mix, json!({ "Items": [{ "Id": id(1), "Name": "Song" }] })));
        assert_eq!(page.mix().await.unwrap().items.len(), 1);
        fake.rule(fails(&mix, 404));
        assert_eq!(page.mix().await, Err("ItemGone"));
        assert_eq!(page.split_versions().await, Err("MessageSplitVersionsError"));
        fake.rule(Rule { method: "DELETE", ..fails(&format!("/Videos/{}/AlternateSources", id(HARBOR)), 204) });
        fake.rule(Rule { method: "POST", ..fails("/Library/Refresh", 204) });
        assert_eq!(page.split_versions().await, Ok(()));
    });
}
