//! What is added to the queue while something begins, ends, or has not its neighbours yet.

use std::time::{Duration, Instant};

use essefin_engine::video::player::{Asks, PlayOptions, PlayerEvent};
use fake_server::film::{Film, How};
use fake_server::{Answer, Rule};
use jellyfin_api::models::BaseItemDto;
use serde_json::json;
use tokio::time::sleep;

use super::stage::{Stage, tell};
use super::{card, six};

const LATE: Duration = Duration::from_millis(1200);
const STOPPED: &str = "/Sessions/Playing/Stopped";

/// The numbers of what is in the queue, in its order.
fn queued(s: &Stage) -> Vec<u32> {
    let number = |item: &BaseItemDto| u32::from_str_radix(item.id.as_deref().unwrap_or_default(), 16).unwrap_or_default();
    s.now().queue.items.iter().map(|q| number(&q.item)).collect()
}

/// The episodes of the series come so late, or not at all.
fn neighbours(s: &Stage, delay: Duration, answer: Answer) {
    s.fake.rule(Rule { path: format!("/Shows/{:032x}/Episodes", 201), delay, answer, ..Default::default() });
}

/// Episode 313 is over after two seconds.
fn short(s: &Stage) -> Film {
    let film = Film::with_sound(2);
    let item = BaseItemDto { run_time_ticks: Some(20_000_000), ..card(313) };
    s.answer(&format!("/Items/{:032x}", 313), serde_json::to_value(item).unwrap());
    s.source(313, &film, |_| {});
    film
}

fn slow_report(s: &Stage) {
    s.fake.rule(Rule { path: STOPPED.into(), delay: LATE, ..Default::default() });
}

/// The server hears right now that the first one ended.
async fn reported(s: &Stage) {
    s.until("the report", |_| s.told(STOPPED).len() == 1).await;
}

#[test]
fn what_is_to_play_next_stays_in_front_of_the_later_episodes() {
    tell(async |s| {
        let _files = six(s);
        let others: Vec<_> = (1..=2).map(|n| s.film(n, 60).0).collect();
        neighbours(s, Duration::from_secs(3), Answer::Normal);
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        for film in &others {
            s.player.queue(vec![film.clone()], true);
        }
        s.until("both", |_| queued(s).len() == 3).await;
        assert_eq!(queued(s), [313, 2, 1]);
        s.until("the episodes", |_| queued(s).len() == 8).await;
        assert_eq!(queued(s), [311, 312, 313, 2, 1, 314, 315, 316]);
        s.player.next_track();
        s.plays(&others[1]).await;
    });
}

#[test]
fn what_is_added_between_two_items_joins_them() {
    tell(async |s| {
        let films: Vec<_> = [(1, 2), (2, 60), (3, 60)].iter().map(|(n, secs)| s.film(*n, *secs).0).collect();
        slow_report(s);
        s.player.play(films[..2].to_vec(), PlayOptions::default());
        s.plays(&films[0]).await;
        reported(s).await;
        s.player.queue(vec![films[2].clone()], false);
        s.until("all three", |_| queued(s) == [1, 2, 3]).await;
        s.plays(&films[1]).await;
        assert_eq!((queued(s), s.now().queue.current), (vec![1, 2, 3], Some(1)));
    });
}

#[test]
fn what_is_added_while_the_last_one_ends_follows_it() {
    tell(async |s| {
        let (film, next) = (s.film(1, 2).0, s.film(2, 60).0);
        slow_report(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        reported(s).await;
        s.player.queue(vec![next.clone()], false);
        s.plays(&next).await;
        assert_eq!((queued(s), s.now().queue.current), (vec![1, 2], Some(1)));
    });
}

#[test]
fn what_is_added_while_something_begins_comes_after_it() {
    tell(async |s| {
        s.delay.set(LATE);
        let slow = s.episode(1, 60);
        s.delay.set(Duration::ZERO);
        let films: Vec<_> = (2..=3).map(|n| s.film(n, 60).0).collect();
        s.player.play(vec![slow.clone()], PlayOptions::default());
        s.player.queue(vec![films[0].clone()], false);
        s.player.queue(vec![films[1].clone()], false);
        s.plays(&slow).await;
        s.until("all three", |_| queued(s) == [1, 2, 3]).await;
        // Right after a stop it is the only one.
        s.player.stop();
        s.player.queue(vec![films[1].clone()], false);
        s.plays(&films[1]).await;
        assert_eq!(queued(s), [3]);
        // A stop after it holds for it too.
        s.player.play(vec![slow], PlayOptions::default());
        s.player.queue(vec![films[0].clone()], false);
        s.player.stop();
        s.until("nothing", |p| !p.open && p.playing.is_none() && p.queue.items.is_empty()).await;
        sleep(LATE).await;
        assert!(!s.now().open && queued(s).is_empty());
    });
}

#[test]
fn who_leaves_while_the_last_one_ends_does_not_get_what_was_added() {
    tell(async |s| {
        let (film, next) = (s.film(1, 2).0, s.film(2, 60).0);
        slow_report(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        reported(s).await;
        s.player.queue(vec![next], false);
        s.until("both", |_| queued(s) == [1, 2]).await;
        s.player.leave();
        s.event("the end", |e| matches!(e, PlayerEvent::Stopped { .. })).await;
        sleep(LATE).await;
        let now = s.now();
        assert!(!now.open && now.playing.is_none() && now.queue.items.is_empty(), "{now:?}");
        assert_eq!(s.told("/Sessions/Playing").len(), 1);
    });
}

#[test]
fn a_failure_that_was_put_away_has_no_queue() {
    tell(async |s| {
        let ((broken, file), next) = (s.film(1, 60), s.film(2, 60).0);
        file.answers(How::Refused);
        s.source(1, &file, |v| v["SupportsTranscoding"] = false.into());
        s.player.play(vec![broken], PlayOptions::default());
        s.until("the question", |p| p.question.as_ref().is_some_and(|q| q.asks == Asks::TryAgain)).await;
        // Something else cannot be played either, and its message takes the place of the question.
        s.fake.rule(Rule { path: format!("/Items/{:032x}", 3), answer: Answer::Status(500), ..Default::default() });
        let gone = BaseItemDto { id: Some(format!("{:032x}", 3)), media_sources: None, ..s.episode(4, 60) };
        s.player.play(vec![gone], PlayOptions::default());
        s.until("the message", |p| p.question.as_ref().is_some_and(|q| q.asks == Asks::Nothing)).await;
        s.player.answer(s.now().question.unwrap().id, true);
        s.until("nothing", |p| !p.open && p.question.is_none()).await;
        s.player.queue(vec![next.clone()], false);
        s.plays(&next).await;
        assert_eq!(queued(s), [2]);
    });
}

#[test]
fn nobody_waits_in_vain_for_what_could_not_be_added() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let list: BaseItemDto = serde_json::from_value(json!({ "Id": format!("{:032x}", 77), "Name": "Evenings", "Type": "Playlist" })).unwrap();
        let complaints = |text: &str| s.events.lock().unwrap().iter().filter(|e| **e == PlayerEvent::Failed(text.into())).count();
        for answer in [Answer::Status(500), Answer::Json(json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0 }))] {
            let before = complaints("Couldn't add to the play queue.");
            s.fake.rule(Rule { path: format!("/Items?{:032x}", 77), answer, ..Default::default() });
            s.player.queue(vec![list.clone()], false);
            s.until("the message", |_| complaints("Couldn't add to the play queue.") == before + 1).await;
        }
        s.fake.rule(Rule { path: "/Items".into(), answer: Answer::Status(404), ..Default::default() });
        s.player.queue(vec![list], true);
        s.until("it is gone", |_| complaints("This item no longer exists.") == 1).await;
        assert!(s.now().question.is_none() && queued(s) == [1]);
        s.plays(&film).await;
    });
}

#[test]
fn a_short_episode_waits_for_the_others() {
    tell(async |s| {
        let _files = six(s);
        let _short = short(s);
        neighbours(s, Duration::from_secs(5), Answer::Normal);
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        reported(s).await;
        sleep(Duration::from_millis(300)).await;
        assert!(s.now().open && queued(s) == [313], "the player stays");
        s.plays(&card(314)).await;
        assert_eq!(queued(s), [311, 312, 313, 314, 315, 316]);
    });
}

#[test]
fn an_episode_without_others_ends_as_usual() {
    tell(async |s| {
        let _files = six(s);
        let _short = short(s);
        neighbours(s, Duration::from_secs(4), Answer::Status(500));
        let start = Instant::now();
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        s.until("the end", |p| !p.open && p.playing.is_none() && p.queue.items.is_empty()).await;
        assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
    });
}

#[test]
fn a_stop_ends_the_wait_for_the_others() {
    tell(async |s| {
        let _files = six(s);
        let _short = short(s);
        neighbours(s, Duration::from_secs(5), Answer::Normal);
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        reported(s).await;
        sleep(Duration::from_millis(300)).await;
        s.player.leave();
        s.event("the end", |e| matches!(e, PlayerEvent::Stopped { .. })).await;
        sleep(Duration::from_secs(4)).await;
        let now = s.now();
        assert!(!now.open && now.playing.is_none() && now.queue.items.is_empty(), "{now:?}");
        assert_eq!(s.told("/Sessions/Playing").len(), 1);
    });
}

#[test]
fn next_while_the_others_are_waited_for_goes_one_further_and_not_two() {
    tell(async |s| {
        let _files = six(s);
        let _short = short(s);
        neighbours(s, Duration::from_secs(5), Answer::Normal);
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        reported(s).await;
        sleep(Duration::from_millis(300)).await;
        s.player.next_track();
        s.plays(&card(314)).await;
        assert_eq!(s.now().queue.current, Some(3));
    });
}

#[test]
fn a_series_that_was_watched_is_asked_about_once() {
    tell(async |s| {
        let _files = six(s);
        s.answer("/Shows/NextUp", json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0 }));
        let series = json!({ "Id": format!("{:032x}", 201), "Name": "The Signal", "Type": "Series" });
        s.player.play(vec![serde_json::from_value(series).unwrap()], PlayOptions::default());
        s.until("an episode", |p| p.cover.is_none() && p.playing.is_some() && s.at() > 0.1).await;
        assert_eq!(s.fake.seen().iter().filter(|r| r.path == "/Shows/NextUp").count(), 1);
    });
}
