//! The menu of an item, against the pretend server.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use essefin_engine::jellyfin::details::{Details, DetailsEvent, Timing as Calm};
use essefin_engine::jellyfin::events;
use essefin_engine::jellyfin::item_menu::{self, Action, Chosen, Env, Menu, Options, PlaylistEntry, RefreshMode, State, playlist_right};
use essefin_engine::jellyfin::live::News;
use essefin_engine::jellyfin::route::{DetailsTarget, Route};
use essefin_engine::jellyfin::search::{Scope, Search};
use essefin_engine::jellyfin::session::Session;
use essefin_engine::jellyfin::start::{self, Trailers};
use essefin_engine::text::is_known;
use fake_server::{Answer, Fake, Rule, TOKEN, USER_ID};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaUrl};
use serde_json::{Value, json};

/// Nothing is read again by itself.
const QUIET: Calm = Calm { next: Duration::from_secs(60), settle: Duration::from_secs(60) };

fn answers(path: &str, answer: Value) -> Rule {
    Rule { path: path.into(), answer: Answer::Json(answer), ..Default::default() }
}

/// The server takes it.
fn takes(method: &'static str, path: &str) -> Rule {
    Rule { method, path: path.into(), answer: Answer::Status(204), ..Default::default() }
}

/// However long the pretend server takes: how long a menu waits has a test of its own.
async fn menu(s: &Arc<Session>, card: BaseItemDto, options: Options) -> Menu {
    item_menu::open_within(s.clone(), card, options, &Env::default(), Duration::from_secs(5)).await
}

fn card(n: u32, kind: K) -> BaseItemDto {
    BaseItemDto { id: Some(id(n)), r#type: Some(kind), name: Some("As the card has it".into()), ..Default::default() }
}

fn offers(m: &Menu, action: Action) -> bool {
    m.groups.iter().flatten().any(|e| e.action == action)
}

/// The requests with this method, as "path?query".
fn sent(fake: &Fake, method: &str) -> Vec<String> {
    fake.seen().into_iter().filter(|r| r.method == method).map(|r| if r.query.is_empty() { r.path } else { format!("{}?{}", r.path, r.query) }).collect()
}

fn tr(k: &str, a: &[&str]) -> String {
    if a.is_empty() { k.to_owned() } else { format!("{k}({})", a.join(",")) }
}

#[test]
fn a_slow_server_does_not_hold_the_menu_back() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let m = menu(&session, card(301, K::Episode), Options::default()).await;
        assert_ne!(m.item.name.as_deref(), Some("As the card has it"));
        assert!(!m.is_empty());

        fake.rule(slow("/Items/", 3000));
        fake.rule(slow("/Playlists/", 3000));
        let from = Instant::now();
        let m = item_menu::open(session.clone(), card(301, K::Playlist), Options::default(), &Env::default()).await;
        assert!(from.elapsed() < Duration::from_secs(2), "both questions wait together: {:?}", from.elapsed());
        assert_eq!(m.item.name.as_deref(), Some("As the card has it"));
        assert!(offers(&m, Action::EditPlaylist), "not known yet: it is asked for later");
    });
}

#[test]
fn who_may_change_a_playlist() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let path = format!("/Playlists/{}/Users", id(6001));
        let may = async || {
            let m = menu(&session, card(6001, K::Playlist), Options::default()).await;
            (offers(&m, Action::EditPlaylist), playlist_right(&session.client, &id(6001), USER_ID).await)
        };
        fake.rule(fails(&format!("/Items/{}", id(6001)), 500));
        assert_eq!(may().await, (false, false), "not found");
        fake.rule(answers(&path, json!({ "UserId": USER_ID, "CanEdit": true })));
        assert_eq!(may().await, (true, true));
        fake.rule(answers(&path, json!({ "UserId": USER_ID, "CanEdit": false })));
        assert_eq!(may().await, (false, false));
        // It is offered when the question fails, but the entries of the playlist stay as they are.
        fake.rule(fails(&path, 500));
        assert_eq!(may().await, (true, false));
    });
}

#[test]
fn marks_from_the_menu() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let m = menu(&session, card(100, K::Movie), Options::default()).await;
        let mark = if offers(&m, Action::MarkPlayed) { Action::MarkPlayed } else { Action::MarkUnplayed };
        let other = if mark == Action::MarkPlayed { Action::MarkUnplayed } else { Action::MarkPlayed };
        // The server is slow; the next menu knows it all the same.
        fake.rule(slow("/UserPlayedItems", 300));
        assert!(matches!(m.choose(mark).await, Chosen::Done));
        let m = menu(&session, card(100, K::Movie), Options::default()).await;
        assert!(offers(&m, other) && !offers(&m, mark));
        assert!(matches!(m.choose(mark).await, Chosen::Nothing), "it is not in this menu");
        let f = fake.clone();
        soon("the request", move || f.seen().iter().any(|r| r.path == format!("/UserPlayedItems/{}", id(100)))).await;
    });
}

#[test]
fn ways_and_starts() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        session.settings.set_hide_spoilers(true);
        let episode = item(&session, 5901).await;
        let (series, season) = (episode.series_id.clone().unwrap(), episode.season_id.clone().unwrap());
        let from_here = Some(start::Start::list(vec![episode.clone(), episode.clone()], 1));
        let m = menu(&session, episode, Options { from_here, ..Default::default() }).await;
        let goes_to = |c: Chosen, to: &str| matches!(c, Chosen::Open(Route::Details(t)) if t == DetailsTarget::item(to, m.item.server_id.clone()));
        assert!(goes_to(m.choose(Action::GoToSeries).await, &series) && goes_to(m.choose(Action::GoToSeason).await, &season));
        let Chosen::Play(s) = m.choose(Action::PlayAllFromHere).await else { panic!("no list") };
        assert_eq!((s.items.len(), s.index), (2, 1));
        assert!(matches!(m.choose(Action::Resume).await, Chosen::Play(s) if s.items.len() == 1));
        assert!(matches!(m.choose(Action::AddToPlaylist).await, Chosen::NotYet(5)));
        assert!(matches!(m.choose(Action::MoreMediaInfo).await, Chosen::MediaInfo(_)));

        assert!(matches!(m.choose(Action::Reveal).await, Chosen::Done));
        assert!(!session.is_hidden(&m.item));
        assert!(!offers(&menu(&session, m.item.clone(), Options::default()).await, Action::Reveal));
    });
}

/// Whoever copies the address of the stream gives away their sign-in with it, and is told so.
#[test]
fn a_copied_address_says_whether_it_holds_the_sign_in() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let env = Env { sharing: true, ..Default::default() };
        let m = item_menu::open_within(session, card(100, K::Movie), Options::details(None), &env, Duration::from_secs(5)).await;
        let Chosen::Copy { text, secret } = m.choose(Action::CopyStream).await else { panic!("nothing to copy") };
        assert!(secret && text.contains(TOKEN));
        let Chosen::Copy { text, secret } = m.choose(Action::Share).await else { panic!("nothing to share") };
        assert!(!secret && !text.contains(TOKEN) && text.contains(&format!("details?id={}", id(100))), "{text}");
        assert!(["CopyStreamURLHoldsSignIn", "LinkCopied"].iter().all(|key| is_known(key)));
    });
}

#[test]
fn without_the_server_nothing_is_asked() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let film = item(&session, 100).await;
        fake.clear();
        let m = item_menu::open(session.clone(), film, Options::default(), &Env { offline: true, ..Default::default() }).await;
        assert!(m.groups.iter().flatten().any(|e| e.action == Action::Refresh && e.state == State::NeedsServer));
        assert!(matches!(m.choose(Action::Refresh).await, Chosen::Failed("NeedsServer")));
        assert!(fake.seen().iter().all(|r| !r.path.starts_with("/Items")));
    });
}

#[test]
fn deleting_asks_first_and_every_page_follows() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let mut film = item(&session, 100).await;
        film.can_delete = Some(true);
        fake.rule(answers(&format!("/Items/{}?userId", id(100)), serde_json::to_value(&film).unwrap()));
        let search = Search::new(session.clone(), Scope::default(), "aurora");
        let mut found = search.watch();
        until(&mut found, "the film", |s| s.groups.iter().any(|g| g.row.id == "Movies")).await;
        until(&mut found, "all of it", |s| !s.loading).await;
        let page = Details::with(session.clone(), DetailsTarget::item(id(100), None), QUIET);
        let mut events = page.events();
        until(&mut page.watch(), "the page", |s| !s.loading).await;

        fake.clear();
        fake.rule(answers(&format!("/Items/{}?userId", id(100)), serde_json::to_value(&film).unwrap()));
        let m = menu(&session, film, Options::details(None)).await;
        let Chosen::AskDelete(delete) = m.choose(Action::Delete).await else { panic!("it did not ask") };
        assert_eq!(delete.question(&tr).text, "ConfirmDeleteItemByName(Aurora)");
        assert_eq!(sent(&fake, "DELETE"), Vec::<String>::new());

        fake.rule(Rule { method: "DELETE", ..fails("/Items/", 500) });
        assert_eq!(delete.clone().yes().await, Err("ErrorDeletingItem"));
        assert!(found.borrow().groups.iter().any(|g| g.row.id == "Movies" && !g.all.is_empty()), "it is still there");

        fake.rule(takes("DELETE", "/Items/"));
        assert_eq!(delete.yes().await, Ok(()));
        until(&mut found, "one less", |s| s.groups.iter().all(|g| g.row.id != "Movies" || g.all.is_empty())).await;
        let DetailsEvent::Leave(_) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("the page is left").unwrap();
    });
}

#[test]
fn the_library_of_a_deleted_item_hears_of_it() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        // The menu takes the item as the card has it.
        fake.rule(fails("/Items/", 500));
        fake.rule(answers(&format!("/Items/{}/Ancestors", id(100)), json!([{ "Id": id(50), "Type": "Folder" }, { "Id": id(10), "Type": "CollectionFolder" }])));
        fake.rule(takes("DELETE", "/Items/"));
        let film = BaseItemDto { can_delete: Some(true), ..card(100, K::Movie) };
        let Chosen::AskDelete(delete) = menu(&session, film, Options::default()).await.choose(Action::Delete).await else { panic!("it did not ask") };
        let mut news = session.live.listen();
        delete.yes().await.unwrap();
        let message = async {
            loop {
                if let Ok(News::Message(m)) = news.recv().await
                    && m["MessageType"] == "LibraryChanged"
                {
                    return m;
                }
            }
        };
        let m = tokio::time::timeout(Duration::from_secs(5), message).await.expect("the message");
        let change = events::parse_library_changed(&m["Data"]);
        assert_eq!(change.items_removed, [id(100)]);
        assert!(events::library_change_affects(&change, Some(&id(10))), "its library reads its items again");
        assert!(!events::library_change_affects(&change, Some(&id(11))), "another one does not");
        // Home asks for its rows at once.
        assert!(matches!(tokio::time::timeout(Duration::from_secs(5), news.recv()).await, Ok(Ok(News::Marked))));
    });
}

#[test]
fn a_hidden_title_stays_hidden_in_the_question() {
    run(async {
        let fake = server().await;
        fake.more(8);
        let session = signed_in(&fake).await;
        session.settings.set_hide_spoilers(true);
        let mut episode = item(&session, 5901).await;
        episode.can_delete = Some(true);
        fake.rule(fails("/Items/", 500));
        let m = menu(&session, episode, Options::default()).await;
        let Chosen::AskDelete(delete) = m.choose(Action::Delete).await else { panic!("it did not ask") };
        let q = delete.question(&tr);
        assert!(!q.text.contains("Secret"), "{}", q.text);
    });
}

#[test]
fn the_picked_version_is_the_one_that_is_meant() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let film = item(&session, 100).await;
        // Also when the server does not say anything about it in time.
        fake.rule(fails("/Items/", 500));
        let m = menu(&session, BaseItemDto { can_delete: Some(true), ..film }, Options::details(Some(id(777)))).await;
        fake.rule(takes("DELETE", "/Items/"));
        let Chosen::AskDelete(delete) = m.choose(Action::Delete).await else { panic!("it did not ask") };
        delete.yes().await.unwrap();
        assert_eq!(sent(&fake, "DELETE"), [format!("/Items/{}", id(777))]);
    });
}

#[test]
fn a_version_that_is_deleted_leaves_the_page() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let mut film = serde_json::to_value(item(&session, 100).await).unwrap();
        let version = |n| json!({ "Id": id(n), "Name": format!("{n}"), "MediaStreams": [] });
        film["MediaSources"] = json!([version(100), version(777)]);
        let path = format!("/Items/{}?userId", id(100));
        fake.rule(answers(&path, film.clone()));
        let page = Details::with(session.clone(), DetailsTarget::item(id(100), None), QUIET);
        let mut watch = page.watch();
        until(&mut watch, "two versions", |s| !s.loading && s.item.as_ref().is_some_and(|i| i.media_sources.as_ref().unwrap().len() == 2)).await;
        film["MediaSources"] = json!([version(100)]);
        fake.rule(answers(&path, film));
        fake.rule(takes("DELETE", "/Items/"));
        let other = BaseItemDto { can_delete: Some(true), ..card(777, K::Movie) };
        let Chosen::AskDelete(delete) = menu(&session, other, Options::default()).await.choose(Action::Delete).await else { panic!("it did not ask") };
        delete.yes().await.unwrap();
        until(&mut watch, "one version", |s| s.item.as_ref().is_some_and(|i| i.media_sources.as_ref().unwrap().len() == 1)).await;
    });
}

#[test]
fn metadata_is_read_again() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        fake.rule(takes("POST", "/Items/"));
        let m = menu(&session, card(100, K::Movie), Options::default()).await;
        let Chosen::AskRefresh(refresh) = m.choose(Action::Refresh).await else { panic!("it did not ask") };
        assert_eq!(refresh.clone().yes(RefreshMode::Missing, true, false).await, Ok(()));
        let request = sent(&fake, "POST").into_iter().find(|r| r.contains("/Refresh")).unwrap().to_lowercase();
        for part in [&format!("/items/{}/refresh", id(100)), "metadatarefreshmode=fullrefresh", "replaceallimages=true", "replaceallmetadata=false"] {
            assert!(request.contains(part), "{part} in {request}");
        }
        fake.rule(fails("/Items/", 500));
        assert_eq!(refresh.yes(RefreshMode::Scan, false, false).await, Err("ItemNotUpdated"));
    });
}

#[test]
fn an_entry_leaves_its_playlist() {
    run(async {
        let fake = server().await;
        fake.more(8);
        fake.rule(answers(&format!("/Playlists/{}/Users", id(6001)), json!({ "UserId": USER_ID, "CanEdit": true })));
        let session = signed_in(&fake).await;
        let page = Details::with(session.clone(), DetailsTarget::item(id(6001), None), QUIET);
        let mut watch = page.watch();
        let s = until(&mut watch, "the playlist", |s| !s.loading).await;
        let options = Options::in_section(&s.sections[0], 1);
        assert_eq!(options.playlist_entry, Some(PlaylistEntry { playlist: id(6001), index: 1, count: 5 }));
        assert_eq!(options.from_here.as_ref().map(|s| (s.items.len(), s.index)), Some((5, 1)));

        let m = menu(&session, s.sections[0].row.items[1].clone(), options).await;
        fake.rule(takes("POST", "/Playlists/"));
        fake.rule(takes("DELETE", "/Playlists/"));
        fake.clear();
        fake.rule(takes("POST", "/Playlists/"));
        fake.rule(takes("DELETE", "/Playlists/"));
        assert!(matches!(m.choose(Action::MoveToTop).await, Chosen::Done));
        assert!(matches!(m.choose(Action::MoveToBottom).await, Chosen::Done));
        assert!(matches!(m.choose(Action::RemoveFromPlaylist).await, Chosen::Done));
        let of = |end: &str| format!("/Playlists/{}/Items{end}", id(6001));
        assert_eq!(sent(&fake, "POST"), [of("/entry1/Move/0"), of("/entry1/Move/4")]);
        assert_eq!(sent(&fake, "DELETE"), [of("?entryIds=entry1")]);
        // The page asks for its entries again at once.
        let f = fake.clone();
        soon("the entries", move || f.seen().iter().any(|r| r.method == "GET" && r.path.ends_with("/Items") && (r.path.starts_with("/Playlists") || r.query.contains(&id(6001))))).await;

        fake.rule(fails("/Playlists/", 500));
        assert!(matches!(m.choose(Action::RemoveFromPlaylist).await, Chosen::Failed("ItemNotUpdated")));
    });
}

#[test]
fn an_item_leaves_its_collection() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        fake.rule(takes("DELETE", "/Collections/"));
        let m = menu(&session, card(100, K::Movie), Options { collection: Some(id(6002)), ..Default::default() }).await;
        assert!(matches!(m.choose(Action::RemoveFromCollection).await, Chosen::Done));
        assert_eq!(sent(&fake, "DELETE"), [format!("/Collections/{}/Items?ids={}", id(6002), id(100))]);
    });
}

#[test]
fn trailers_of_the_web() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let at = |url: &str| MediaUrl { name: None, url: Some(url.into()) };
        let film = BaseItemDto { remote_trailers: Some(vec![at("file:///etc/passwd"), at("https://example.org/a"), at("nonsense")]), ..card(100, K::Movie) };
        let Ok(Trailers::InWeb(list)) = start::trailers(&session, &film).await else { panic!("no trailers") };
        assert_eq!(list, [MediaUrl { name: Some("As the card has it".into()), url: Some("https://example.org/a".into()) }]);
        assert_eq!(start::trailers(&session, &card(100, K::Movie)).await, Err("TrailerFailed"));
    });
}

#[test]
fn music_behind_a_page() {
    run(async {
        let fake = server().await;
        let session = signed_in(&fake).await;
        let film = card(100, K::Movie);
        let one = |n| json!({ "Items": [{ "Id": id(n), "Name": "Theme" }], "OwnerId": id(100) });
        fake.rule(answers(&format!("/Items/{}/ThemeMedia", id(100)), json!({ "ThemeVideosResult": one(1), "ThemeSongsResult": one(2) })));
        session.settings.set_enable_theme_songs(false);
        session.settings.set_enable_theme_videos(false);
        assert_eq!(start::theme(&session, &film).await, None);
        assert!(asked(&fake, &format!("/Items/{}/ThemeMedia", id(100))).is_empty());
        session.settings.set_enable_theme_songs(true);
        let of = |t: Option<start::Theme>| t.map(|t| (t.items[0].id.clone(), t.video, t.owner));
        assert_eq!(of(start::theme(&session, &film).await), Some((Some(id(2)), false, Some(id(100)))));
        session.settings.set_enable_theme_videos(true);
        assert_eq!(of(start::theme(&session, &film).await), Some((Some(id(1)), true, Some(id(100)))));
        assert_eq!(start::theme(&session, &card(100, K::Person)).await, None);
    });
}
