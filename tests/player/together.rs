//! Two players in one group of the server.

use std::time::{Duration, Instant};

use essefin_engine::video::player::{GroupState, Player, PlayerEvent, PlayOptions};
use essefin_engine::video::user_mpv::forward::Key;
use essefin_engine::video::user_mpv::keys::KeyMods;
use fake_server::film::How;
use fake_server::{Answer, Rule};
use jellyfin_api::models::{BaseItemDto, BaseItemKind};
use serde_json::json;
use tokio::time::sleep;

use super::stage::{Stage, tell, tell_with};

const SEASON: &str = "5ea50000000000000000000000000001";

pub(super) fn group(s: &Stage) -> GroupState {
    s.player.together().watch().borrow().clone()
}

pub(super) async fn until(what: &str, is_so: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(25);
    while !is_so() {
        assert!(Instant::now() < end, "waited for {what}");
        sleep(Duration::from_millis(20)).await;
    }
}

pub(super) fn says(s: &Stage, text: &str) -> bool {
    s.events.lock().unwrap().iter().any(|e| matches!(e, PlayerEvent::Say(t) | PlayerEvent::Failed(t) if t == text))
}

/// A film that is asked for by its id as well.
pub(super) fn film(s: &Stage, n: u32, secs: usize) -> BaseItemDto {
    let (film, _) = s.film(n, secs);
    s.answer(&format!("/Items/{n:032x}"), serde_json::to_value(&film).unwrap());
    s.film(n, secs);
    film
}

pub(super) fn season(s: &Stage, count: u32, secs: usize) -> Vec<BaseItemDto> {
    let all: Vec<_> = (1..=count)
        .map(|n| {
            let one = BaseItemDto { season_id: Some(SEASON.into()), ..s.episode(n, secs) };
            s.answer(&format!("/Items/{n:032x}"), serde_json::to_value(&one).unwrap());
            s.film(n, secs);
            one
        })
        .collect();
    s.answer(&format!("/Shows/{}/Episodes", "5e".repeat(16)), json!({ "Items": all, "TotalRecordCount": all.len() }));
    all
}

/// Somebody else, in one group with the first.
pub(super) async fn with_ben(s: &Stage) -> Stage {
    let ben = s.another("ben").await;
    s.player.together().create("Evening".into()).await.unwrap();
    until("a group", || group(s).group.is_some()).await;
    let all = ben.player.together().groups().await.unwrap();
    assert_eq!((all.len(), all[0].name.as_str(), &all[0].people), (1, "Evening", &vec!["demo".to_owned()]));
    ben.player.together().join(all[0].id.clone()).await.unwrap();
    until("both in it", || [s, &ben].iter().all(|s| group(s).group.is_some_and(|g| g.people.len() == 2))).await;
    ben
}

/// Where mpv is, and not where the interface says it goes.
pub(super) async fn place(p: &Player) -> f64 {
    p.ask("time-pos").await.as_f64().unwrap_or(-1.0)
}

async fn apart(a: &Stage, b: &Stage) -> f64 {
    let (x, y) = tokio::join!(place(&a.player), place(&b.player));
    (x - y).abs()
}

pub(super) async fn both_play(a: &Stage, b: &Stage, item: &BaseItemDto) {
    a.plays(item).await;
    b.plays(item).await;
    a.until("it goes on", |p| !p.paused).await;
    b.until("it goes on", |p| !p.paused).await;
}

#[test]
fn what_one_does_everybody_does() {
    tell(async |s| {
        let all = season(s, 3, 60);
        let ben = with_ben(s).await;
        s.event("who came", |e| *e == PlayerEvent::Say("Ben joined".into())).await;
        assert!(s.now().group.is_none() && !s.now().open, "nothing plays yet");

        s.player.play(vec![all[1].clone()], PlayOptions::default());
        both_play(s, &ben, &all[1]).await;
        for p in [s, &ben] {
            let now = p.now();
            assert!(now.group.is_some() && now.queue.next && now.queue.previous, "{:?}", now.queue);
        }
        let there = s.fake.group().unwrap();
        assert_eq!((there.items.len(), there.at), (3, 1), "the season came with it");
        sleep(Duration::from_secs(2)).await;
        let off = apart(s, &ben).await;
        assert!(off < 0.3, "{off} s apart");

        ben.player.play_pause(false);
        s.until("the pause of the other", |p| p.paused).await;
        ben.until("its own", |p| p.paused).await;
        until("the group's", || s.fake.group().unwrap().state == "Paused").await;
        sleep(Duration::from_millis(900)).await;
        let off = apart(s, &ben).await;
        assert!(off < 0.05, "paused {off} s apart");
        s.event("a sign", |e| matches!(e, PlayerEvent::Flash { icon: "pause", .. })).await;
        let signs: Vec<_> = ben.events.lock().unwrap().iter().filter(|e| matches!(e, PlayerEvent::Flash { .. })).cloned().collect();
        assert!(!signs.iter().any(|e| matches!(e, PlayerEvent::Flash { icon: "pause", .. })), "no sign for what Ben did: {signs:?}, {:?}", s.fake.seen().iter().filter(|r| r.path.starts_with("/SyncPlay/") && !r.path.ends_with("Ping")).map(|r| format!("{} {}", r.path, r.body)).collect::<Vec<_>>());

        s.player.seek(40.0);
        let end = Instant::now() + Duration::from_secs(10);
        while !(place(&s.player).await - 40.0).abs().lt(&0.1) || !(place(&ben.player).await - 40.0).abs().lt(&0.1) {
            assert!(Instant::now() < end, "both at 40 s");
            sleep(Duration::from_millis(50)).await;
        }
        s.player.set_paused(false);
        s.until("it goes on", |p| !p.paused).await;
        ben.until("it goes on", |p| !p.paused).await;

        ben.player.next_track();
        both_play(s, &ben, &all[2]).await;
        s.until("nothing after it", |p| !p.queue.next && p.queue.previous).await;

        s.player.set_speed(2.0);
        s.event("a word", |e| *e == PlayerEvent::Say("Not available in a group".into())).await;
        assert_eq!(s.now().speed, 1.0);
    });
}

#[test]
fn who_closes_the_player_can_come_back() {
    tell(async |s| {
        let (one, two) = (film(s, 1, 60), film(s, 2, 60));
        let ben = with_ben(s).await;
        s.player.play(vec![one.clone()], PlayOptions::default());
        both_play(s, &ben, &one).await;

        s.player.leave();
        s.until("closed", |p| !p.open && p.group.is_none()).await;
        until("the group to go on without", || !group(s).following && group(s).group.is_some()).await;
        sleep(Duration::from_millis(1500)).await;
        assert!(!ben.now().paused && ben.now().open, "the others play on");

        s.player.together().come_back();
        both_play(s, &ben, &one).await;
        sleep(Duration::from_secs(2)).await;
        let off = apart(s, &ben).await;
        assert!(off < 0.4, "{off} s apart");

        s.player.leave();
        s.until("closed", |p| !p.open).await;
        ben.player.play(vec![two.clone()], PlayOptions::default());
        ben.plays(&two).await;
        s.event("what was started", |e| *e == PlayerEvent::GroupStarted { text: "Film 2 (2020) started in your group".into() }).await;
        assert!(!s.now().open);
        s.player.together().come_back();
        both_play(s, &ben, &two).await;
    });
}

#[test]
fn the_end_is_everybodys() {
    tell(async |s| {
        let film = film(s, 1, 4);
        let ben = with_ben(s).await;
        ben.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        s.until("the end", |p| !p.open && p.playing.is_none()).await;
        ben.until("the end", |p| !p.open && p.playing.is_none()).await;
        for p in [s, &ben] {
            assert_eq!((group(p).playing, group(p).following, group(p).group.is_some()), (None, true, true));
        }
    });
}

#[test]
fn a_reset_does_not_bother_the_others() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        let resets = || s.events.lock().unwrap().iter().filter(|e| matches!(e, PlayerEvent::Flash { icon: "restart_alt", .. })).count();
        s.player.reset();
        until("the reset", || resets() == 1).await;
        s.until("its picture", |p| p.cover.is_none() && !p.paused).await;
        sleep(Duration::from_secs(3)).await;
        let off = apart(s, &ben).await;
        assert!(off < 0.4, "{off} s apart");
        assert!(!ben.now().paused);

        s.player.set_paused(true);
        ben.until("the pause", |p| p.paused).await;
        sleep(Duration::from_millis(600)).await;
        s.player.reset();
        until("the reset", || resets() == 2).await;
        s.until("its picture", |p| p.cover.is_none()).await;
        sleep(Duration::from_millis(800)).await;
        assert!(s.now().paused && ben.now().paused);
        assert!(apart(s, &ben).await < 0.1);
    });
}

#[test]
fn a_lost_connection_is_found_again() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        s.fake.cut(Some("t"));
        until("that it is gone", || s.fake.group().unwrap().people.len() == 1).await;
        until("that it is back", || s.fake.group().unwrap().people.len() == 2).await;
        both_play(s, &ben, &film).await;
        sleep(Duration::from_secs(3)).await;
        let off = apart(s, &ben).await;
        assert!(off < 0.4, "{off} s apart");
        assert!(s.now().open && s.now().group.is_some());

        // Whoever does not want that plays on alone.
        s.session.settings.app().set_group_rejoins(false);
        s.fake.cut(Some("t"));
        until("that it is out", || group(s).group.is_none()).await;
        until("the word", || says(s, "The connection was lost. The video plays on without the group.")).await;
        sleep(Duration::from_secs(2)).await;
        assert!(s.now().open && !s.now().paused && s.now().group.is_none());
        assert_eq!(s.fake.group().unwrap().people.len(), 1);
        s.player.seek(50.0);
        sleep(Duration::from_secs(1)).await;
        assert!(place(&s.player).await > 49.0 && place(&ben.player).await < 45.0, "each its own");
    });
}

#[test]
fn who_leaves_the_group_watches_alone() {
    tell(async |s| {
        let all = season(s, 3, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![all[0].clone()], PlayOptions::default());
        both_play(s, &ben, &all[0]).await;
        ben.player.together().leave();
        ben.until("its own player", |p| p.group.is_none()).await;
        ben.until("the other episodes", |p| p.queue.items.len() == 3).await;
        s.event("who went", |e| *e == PlayerEvent::Say("Ben left".into())).await;
        assert!(ben.now().open && !ben.now().paused);
        ben.player.set_paused(true);
        ben.until("the pause", |p| p.paused).await;
        sleep(Duration::from_secs(1)).await;
        assert!(!s.now().paused);
    });
}

#[test]
fn a_binding_of_mpv_pauses_the_group() {
    tell_with(|f| std::fs::write(f.0.join("mpv/input.conf"), "l cycle pause\n").unwrap(), async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        let key = Key { name: "l", mods: KeyMods::default(), repeat: false, control_focused: false };
        assert!(s.player.key_down(key, false));
        ben.until("the pause", |p| p.paused).await;
        s.until("the pause", |p| p.paused).await;
        sleep(Duration::from_millis(800)).await;
        s.player.key_up("l", KeyMods::default());
        assert!(s.player.key_down(key, false));
        ben.until("it goes on", |p| !p.paused).await;
        s.until("it goes on", |p| !p.paused).await;
    });
}

#[test]
fn what_does_not_play_here_does_not_hold_the_others_up() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        // The first who asks for it may not have it.
        s.fake.rule(Rule { path: format!("/Items/{:032x}", 1), answer: Answer::Status(404), times: Some(1), ..Default::default() });
        ben.player.play(vec![film.clone()], PlayOptions::default());
        until("somebody who cannot", || [s, &ben].iter().any(|p| says(p, "This does not play here. The others play on."))).await;
        let other = if says(s, "This does not play here. The others play on.") { &ben } else { s };
        other.plays(&film).await;
        other.until("it plays", |p| !p.paused).await;
    });
}

#[test]
fn a_group_has_no_music_and_no_trailers() {
    tell(async |s| {
        let (film, _) = s.film(1, 10);
        s.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(s).group.is_some()).await;
        let song = BaseItemDto { r#type: Some(BaseItemKind::Audio), media_type: Some(jellyfin_api::models::MediaType::Audio), ..film };
        s.player.play(vec![song], PlayOptions::default());
        s.event("a word", |e| *e == PlayerEvent::Say("Not available in a group".into())).await;
        assert!(s.fake.group().unwrap().items.is_empty());
    });
}

#[test]
fn whoever_goes_says_so() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        // The others do not wait for a program that ends.
        assert!(tokio::task::block_in_place(|| ben.player.close(Duration::from_secs(10))));
        assert!(s.fake.seen().iter().any(|r| r.path == "/SyncPlay/Leave"));
        s.event("who went", |e| *e == PlayerEvent::Say("Ben left".into())).await;
        assert!(s.now().open && s.now().group.is_some());
    });
}

/// A video that was there before the group is the user's own until the group plays something.
#[test]
fn what_plays_alone_stays_alone() {
    tell(async |s| {
        let (own, theirs) = (film(s, 1, 60), film(s, 2, 60));
        s.player.play(vec![own.clone()], PlayOptions::default());
        s.plays(&own).await;
        let ben = with_ben(s).await;
        assert!(s.now().group.is_none());
        s.player.set_paused(true);
        s.until("its pause", |p| p.paused).await;
        assert!(s.told("/SyncPlay/Pause").is_empty());
        ben.player.play(vec![theirs.clone()], PlayOptions::default());
        both_play(s, &ben, &theirs).await;
        assert!(s.now().group.is_some());
    });
}

/// Also in a group: whoever watches alone changes nothing for the others.
#[test]
fn another_version_of_what_plays_alone_is_nobody_elses() {
    tell(async |s| {
        film(s, 1, 60);
        let (film, file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let _ben = with_ben(s).await;
        s.source(1, &file, |v| v["Id"] = "other".into());
        s.player.choose("version/other".into());
        until("the other version", || s.told(&format!("/Items/{:032x}/PlaybackInfo", 1)).iter().any(|b| b["MediaSourceId"] == "other")).await;
        s.plays(&film).await;
        sleep(Duration::from_secs(1)).await;
        assert!(s.fake.group().unwrap().items.is_empty(), "nobody asked the group");
        assert!(s.now().open && s.now().group.is_none());
    });
}

/// A short trouble on the line: it goes on with the same file.
#[test]
fn what_breaks_off_is_not_converted_for_that() {
    tell(async |s| {
        film(s, 1, 60);
        let (film, file) = s.film(1, 60);
        file.answers(How::Cut(5));
        s.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(s).group.is_some()).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        file.answers(How::Fine);
        s.until("what comes after the break", |p| s.at() > 7.0 && !p.paused && p.cover.is_none()).await;
        let asked = s.told(&format!("/Items/{:032x}/PlaybackInfo", 1));
        assert!(asked.len() > 1 && asked.iter().all(|b| b["EnableDirectPlay"] != false), "{asked:#?}");
        assert!(s.now().group.is_some());
    });
}

/// The next who asks for the film gets the file that is there, after a while.
fn once(s: &Stage, path: &str, id: &str, file: String, delay: Duration) {
    let source = json!({ "Id": id, "Protocol": "Http", "IsRemote": true, "Path": file, "Container": "avi", "Name": "Film",
        "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true, "MediaStreams": [] });
    let answer = Answer::Json(json!({ "MediaSources": [source], "PlaySessionId": "s" }));
    s.fake.rule(Rule { path: path.into(), answer, delay, times: Some(1), ..Default::default() });
}

/// The same with one that is no film.
fn unreadable(s: &Stage, path: &str, id: &str) {
    s.fake.rule(Rule { path: "/junk".into(), answer: Answer::Bytes(b"no film at all ".repeat(5000)), ..Default::default() });
    once(s, path, id, format!("http://{}/junk", s.fake.addr), Duration::ZERO);
}

/// One has to have it converted and is ready long before the other: it waits at the start.
#[test]
fn what_is_converted_first_waits_for_the_others() {
    tell(async |s| {
        film(s, 1, 60);
        let (film, file) = s.film(1, 60);
        let (ben, path, id) = (with_ben(s).await, format!("/Items/{:032x}/PlaybackInfo", 1), format!("{:032x}", 1));
        // (The first answer is no film, the second takes its time, and the third is the converted one.)
        once(s, &path, &id, file.url.clone(), Duration::from_secs(4));
        unreadable(s, &path, &id);
        s.player.play(vec![film.clone()], PlayOptions::default());
        until("the converted one", || s.told(&path).iter().any(|b| b["EnableDirectPlay"] == false)).await;
        until("its picture", || [s, &ben].iter().any(|p| p.now().cover.is_none() && p.now().playing.is_some())).await;
        let first = if s.now().cover.is_none() && s.now().playing.is_some() { s } else { &ben };
        for _ in 0..30 {
            sleep(Duration::from_millis(50)).await;
            let now = place(&first.player).await;
            assert!(now < 0.15, "it ran on to {now}");
        }
        assert!(s.told("/SyncPlay/Unpause").is_empty());
        both_play(s, &ben, &film).await;
    });
}

/// A file that mpv cannot read is asked for in another form, and that waits as the group does.
#[test]
fn what_is_converted_in_a_pause_stays_paused() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        s.player.set_paused(true);
        s.until("the pause", |p| p.paused).await;
        ben.until("the pause", |p| p.paused).await;
        sleep(Duration::from_millis(800)).await;
        let (at, path) = (place(&s.player).await, format!("/Items/{:032x}/PlaybackInfo", 1));
        unreadable(s, &path, "other");
        s.player.choose("version/other".into());
        until("the converted one", || s.told(&path).iter().any(|b| b["EnableDirectPlay"] == false)).await;
        s.until("its picture", |p| p.cover.is_none() && p.playing.is_some()).await;
        for _ in 0..20 {
            sleep(Duration::from_millis(50)).await;
            let now = place(&s.player).await;
            assert!((now - at).abs() < 0.15, "it ran on from {at} to {now}");
        }
        assert!(s.now().paused && ben.now().paused);
        assert!(s.told("/SyncPlay/Unpause").is_empty());
    });
}

/// The film that plays alone is the one the group watches: it is not fetched once more.
#[test]
fn the_same_film_only_changes_its_place() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = s.another("ben").await;
        ben.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(&ben).group.is_some()).await;
        ben.player.play(vec![film.clone()], PlayOptions { start_ticks: Some(300_000_000), ..Default::default() });
        ben.plays(&film).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let asked = || s.told(&format!("/Items/{:032x}/PlaybackInfo", 1)).len();
        let before = asked();
        let id = group(&ben).group.unwrap().id;
        s.player.together().join(id).await.unwrap();
        s.until("the group", |p| p.group.is_some()).await;
        both_play(s, &ben, &film).await;
        sleep(Duration::from_secs(2)).await;
        assert!(place(&s.player).await > 30.0);
        let off = apart(s, &ben).await;
        assert!(off < 0.4, "{off} s apart");
        assert_eq!(asked(), before);
    });
}

/// Intros that are skipped by themselves get a button in a group, and it skips for everybody.
#[test]
fn an_intro_is_skipped_by_hand() {
    tell(async |s| {
        let film = film(s, 1, 60);
        s.answer("/MediaSegments", json!({ "Items": [{ "Id": "5", "ItemId": film.id, "Type": "Intro", "StartTicks": 10_000_000, "EndTicks": 300_000_000 }], "TotalRecordCount": 1 }));
        s.session.settings.set("segmentTypeAction__Intro", Some("Skip"), false);
        let ben = with_ben(s).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        both_play(s, &ben, &film).await;
        s.until("the button", |p| p.skip.is_some()).await;
        assert!(place(&s.player).await < 25.0);
        s.player.skip_segment();
        let end = Instant::now() + Duration::from_secs(10);
        while place(&ben.player).await < 30.0 {
            assert!(Instant::now() < end, "skipped for Ben too");
            sleep(Duration::from_millis(50)).await;
        }
    });
}
