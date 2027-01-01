//! Of several wishes the last one counts, and one that takes long shows a sign.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use essefin_engine::video::player::{PlayOptions, PlayerEvent, PlayerState};
use fake_server::film::How;
use fake_server::{Answer, Rule};
use jellyfin_api::models::BaseItemDto;
use serde_json::json;
use tokio::time::sleep;

use super::stage::{Stage, tell};

/// Long enough to do something before it is over.
pub(super) const LATE: Duration = Duration::from_millis(900);

/// An episode the server names late: a card has not all of it.
pub(super) fn late(s: &Stage, n: u32) -> BaseItemDto {
    s.delay.set(LATE);
    let item = s.episode(n, 60);
    s.delay.set(Duration::ZERO);
    item
}

pub(super) fn id(n: u32) -> String {
    format!("{n:032x}")
}

/// So often was the server asked for the file of item `n`.
pub(super) fn negotiated(s: &Stage, n: u32) -> usize {
    s.told(&format!("/Items/{}/PlaybackInfo", id(n))).len()
}

fn started(s: &Stage) -> Vec<String> {
    s.told("/Sessions/Playing").iter().map(|r| r["ItemId"].as_str().unwrap_or_default().to_owned()).collect()
}

pub(super) fn complaints(s: &Stage) -> usize {
    s.events.lock().unwrap().iter().filter(|e| matches!(e, PlayerEvent::Failed(_))).count()
}

#[test]
fn the_last_click_counts_whatever_is_answered_first() {
    tell(async |s| {
        let (first, second) = (late(s, 1), s.episode(2, 60));
        for by_id in [false, true] {
            let before = started(s).len();
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                s.player.play(vec![first.clone()], PlayOptions::default());
            }
            sleep(Duration::from_millis(100)).await;
            s.player.play(vec![second.clone()], PlayOptions::default());
            s.plays(&second).await;
            sleep(LATE).await;
            s.plays(&second).await;
            assert_eq!(negotiated(s, 1), 0, "by id: {by_id}");
            assert_eq!(started(s)[before..], [id(2)]);
            s.player.stop();
            s.until("nothing", |p| !p.open && p.playing.is_none()).await;
        }
    });
}

#[test]
fn a_stop_is_not_followed_by_what_was_asked_for_before_it() {
    tell(async |s| {
        let item = late(s, 1);
        for by_id in [false, true] {
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                s.player.play(vec![item.clone()], PlayOptions::default());
            }
            sleep(Duration::from_millis(100)).await;
            s.player.stop();
            sleep(LATE + Duration::from_millis(300)).await;
            let now = s.now();
            assert!(!now.open && now.playing.is_none() && now.loading.is_none(), "{now:?}");
        }
        assert!(negotiated(s, 1) == 0 && started(s).is_empty() && s.told("/Sessions/Playing/Stopped").is_empty());
        assert_eq!(complaints(s), 0);
    });
}

#[test]
fn a_jump_in_the_queue_counts_too() {
    tell(async |s| {
        let films: Vec<_> = (2..=3).map(|n| s.film(n, 60).0).collect();
        let late = late(s, 1);
        s.player.play(films.clone(), PlayOptions::default());
        s.plays(&films[0]).await;
        s.player.play(vec![late], PlayOptions::default());
        sleep(Duration::from_millis(100)).await;
        s.player.next_track();
        s.plays(&films[1]).await;
        sleep(LATE).await;
        assert_eq!((s.now().queue.current, negotiated(s, 1)), (Some(1), 0));
    });
}

#[test]
fn nobody_hears_of_the_failure_of_an_older_wish() {
    tell(async |s| {
        let (film, _file) = s.film(2, 60);
        let first = late(s, 1);
        s.fake.rule(Rule { path: format!("/Items/{}", id(1)), answer: Answer::Status(500), delay: LATE, ..Default::default() });
        for by_id in [false, true] {
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                s.player.play(vec![first.clone()], PlayOptions::default());
            }
            sleep(Duration::from_millis(100)).await;
            s.player.play(vec![film.clone()], PlayOptions::default());
            s.plays(&film).await;
            sleep(LATE).await;
            assert!(complaints(s) == 0 && s.now().question.is_none(), "{:?}", s.events.lock().unwrap());
        }
        // The last one's is heard.
        s.player.play(vec![first], PlayOptions::default());
        s.until("the message", |p| p.question.is_some()).await;
        assert!(s.now().loading.is_none());
        s.plays(&film).await;
    });
}

#[test]
fn a_live_stream_opened_for_an_older_wish_is_closed() {
    tell(async |s| {
        let (film, _file) = s.film(2, 60);
        let (channel, file) = s.film(1, 60);
        s.source(1, &file, |v| {
            v["RequiresOpening"] = json!(true);
            v["OpenToken"] = json!("token");
        });
        let opened = json!({ "MediaSource": { "Id": id(1), "Protocol": "Http", "IsRemote": true, "Path": file.url, "SupportsDirectPlay": true, "LiveStreamId": "live1" } });
        s.fake.rule(Rule { path: "/LiveStreams/Open".into(), answer: Answer::Json(opened), delay: LATE, ..Default::default() });
        s.player.play(vec![channel], PlayOptions::default());
        s.until("the stream is opened", |_| !s.told("/LiveStreams/Open").is_empty()).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let closed = || s.fake.seen().iter().filter(|r| r.path == "/LiveStreams/Close" && r.query.contains("live1")).count();
        s.until("it is closed", |_| closed() == 1).await;
        s.plays(&film).await;
        assert_eq!(started(s), [id(2)]);
    });
}

/// Every state there is from now on.
pub(super) fn states(s: &Stage) -> Arc<Mutex<Vec<PlayerState>>> {
    let (all, mut state) = (Arc::new(Mutex::new(Vec::new())), s.player.watch());
    let kept = all.clone();
    tokio::spawn(async move {
        while state.changed().await.is_ok() {
            kept.lock().unwrap().push(state.borrow_and_update().clone());
        }
    });
    all
}

#[test]
fn what_takes_long_shows_a_sign_on_what_was_clicked() {
    tell(async |s| {
        let (slow, quick) = (late(s, 1), s.episode(2, 60));
        let all = states(s);
        s.player.play(vec![quick.clone()], PlayOptions::default());
        s.plays(&quick).await;
        assert!(all.lock().unwrap().iter().all(|p| p.loading.is_none()), "a quick start does not flicker");
        s.player.stop();
        s.until("nothing", |p| !p.open && p.playing.is_none()).await;

        s.player.play(vec![slow.clone()], PlayOptions::default());
        s.until("the sign", |p| p.loading == slow.id).await;
        assert!(!s.now().open);
        s.until("the player", |p| p.open).await;
        s.until("no sign any more", |p| p.loading.is_none()).await;
        s.plays(&slow).await;
        s.player.stop();
        s.until("nothing", |p| !p.open && p.playing.is_none()).await;

        // A stop takes it away, and so does a failure.
        s.player.play_id(id(1), PlayOptions::default());
        s.until("the sign", |p| p.loading.as_deref() == Some(&id(1))).await;
        s.player.stop();
        s.until("no sign any more", |p| p.loading.is_none()).await;
        let nothing = json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0 });
        s.fake.rule(Rule { path: format!("/Items/{}/InstantMix", id(1)), answer: Answer::Json(nothing), delay: LATE, ..Default::default() });
        s.player.play_mix(id(1));
        s.until("the sign", |p| p.loading.as_deref() == Some(&id(1))).await;
        s.event("no mix", |e| *e == PlayerEvent::Failed("Couldn't make a mix.".into())).await;
        assert!(s.now().loading.is_none());
    });
}

/// The last click is taken back, for another one that the program still asks about.
#[test]
fn a_click_that_is_taken_back_ends_nothing_that_plays() {
    tell(async |s| {
        let films: Vec<_> = (2..=3).map(|n| s.film(n, 60).0).collect();
        let late = late(s, 1);
        s.player.play(films.clone(), PlayOptions::default());
        s.plays(&films[0]).await;
        // While nothing is asked for it does nothing.
        s.player.take_back();
        for by_id in [false, true] {
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                s.player.play(vec![late.clone()], PlayOptions::default());
            }
            s.until("the sign", |p| p.loading.is_some()).await;
            s.player.take_back();
            s.until("no sign any more", |p| p.loading.is_none()).await;
            sleep(LATE + Duration::from_millis(300)).await;
            s.plays(&films[0]).await;
            let now = s.now();
            assert_eq!((now.open, now.paused, now.queue.items.len(), negotiated(s, 1)), (true, false, 2, 0));
        }
        // The next of the queue, and another stream of the same film, are no clicks on something new.
        let info = |n: u32| format!("/Items/{}/PlaybackInfo", id(n));
        let answer = s.fake.seen().iter().filter(|r| r.path == info(3)).count();
        s.delay.set(LATE);
        let (_, _file) = s.film(3, 60);
        s.player.next_track();
        s.until("the next one is asked for", |_| negotiated(s, 3) == answer + 1).await;
        s.player.take_back();
        s.plays(&films[1]).await;
        s.player.set_quality(3_000_000);
        s.until("another stream is asked for", |_| negotiated(s, 3) == answer + 2).await;
        s.player.take_back();
        sleep(LATE).await;
        s.plays(&films[1]).await;
        assert_eq!((started(s).last().cloned(), complaints(s)), (Some(id(3)), 0));
    });
}

#[test]
fn a_film_that_is_taken_back_before_its_picture_does_not_come() {
    tell(async |s| {
        let (old, _file) = s.film(2, 60);
        for plays_before in [false, true] {
            if plays_before {
                s.player.play(vec![old.clone()], PlayOptions::default());
                s.plays(&old).await;
            }
            let asked = negotiated(s, 1);
            s.delay.set(LATE);
            let (film, _file) = s.film(1, 60);
            s.delay.set(Duration::ZERO);
            s.player.play(vec![film.clone()], PlayOptions::default());
            s.until("its file is asked for", |_| negotiated(s, 1) == asked + 1).await;
            assert!(s.now().open, "its picture is there already");
            s.player.take_back();
            s.until("nothing", |p| !p.open && p.playing.is_none() && p.loading.is_none()).await;
            sleep(LATE + Duration::from_millis(300)).await;
            assert!(!s.now().open && !started(s).contains(&id(1)) && complaints(s) == 0);
            // What is clicked then comes, and is not taken back once it plays.
            s.player.play(vec![old.clone()], PlayOptions::default());
            s.plays(&old).await;
            s.player.take_back();
            sleep(Duration::from_millis(300)).await;
            s.plays(&old).await;
            s.player.stop();
            s.until("nothing", |p| !p.open && p.playing.is_none()).await;
        }
    });
}

/// Otherwise it would start by itself when the server answers again.
#[test]
fn a_film_that_failed_before_its_picture_is_taken_back_too() {
    tell(async |s| {
        let (film, file) = s.film(1, 60);
        file.answers(How::Refused);
        s.source(1, &file, |v| v["SupportsTranscoding"] = false.into());
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the question", |p| p.question.is_some()).await;
        s.player.take_back();
        s.until("nothing", |p| !p.open && p.question.is_none() && p.queue.items.is_empty()).await;
        // One that has shown a picture is no click any more.
        file.answers(How::Fine);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.take_back();
        sleep(Duration::from_millis(300)).await;
        s.plays(&film).await;
    });
}
