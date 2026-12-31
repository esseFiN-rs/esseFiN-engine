//! What a start and a jump do not wait for.

use std::time::{Duration, Instant};

use essefin_engine::video::player::PlayOptions;
use fake_server::film::Film;
use fake_server::{Answer, Rule};
use jellyfin_api::models::BaseItemDto;
use serde_json::json;

use super::stage::{Stage, tell, tell_with};

const SLOW: Duration = Duration::from_secs(3);
/// Less than one slow answer, and enough for a busy computer.
const SOON: Duration = Duration::from_millis(2400);

fn slow(s: &Stage, path: &str) {
    s.fake.rule(Rule { path: path.into(), delay: SLOW, ..Default::default() });
}

fn asked(s: &Stage, path: &str) -> usize {
    s.fake.seen().iter().filter(|r| r.path == path).count()
}

fn away_from_home(s: &Stage) {
    s.answer("/System/Endpoint", json!({ "IsLocal": false, "IsInNetwork": false }));
}

/// Eleven minutes, in which a player can begin every ten seconds.
fn long(s: &Stage) -> (BaseItemDto, Film) {
    let (item, _) = s.film(1, 1);
    let film = Film::with_key_pictures(660, 10);
    s.source(1, &film, |_| {});
    (BaseItemDto { run_time_ticks: Some(6_600_000_000), ..item }, film)
}

#[test]
fn a_film_at_home_does_not_wait_until_the_connection_is_measured() {
    tell(async |s| {
        slow(s, "/Playback/BitrateTest");
        let (film, _file) = s.film(1, 60);
        let start = Instant::now();
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
        assert_eq!(s.told(&format!("/Items/{:032x}/PlaybackInfo", 1))[0]["MaxStreamingBitrate"], 140_000_000);
    });
}

#[test]
fn the_connection_is_measured_before_it_is_needed() {
    tell(async |s| {
        away_from_home(s);
        s.until("the measuring", |_| asked(s, "/Playback/BitrateTest") == 3).await;
        s.until("its result", |_| essefin_engine::video::bitrate::last_measurement().is_some()).await;
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert_eq!((asked(s, "/Playback/BitrateTest"), asked(s, "/System/Endpoint")), (3, 1), "nothing is asked again");
    });
}

/// It would change nothing there: everything goes.
#[test]
fn nothing_is_measured_at_home() {
    tell(async |s| {
        s.until("the question where that is", |_| asked(s, "/System/Endpoint") == 1).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(asked(s, "/Playback/BitrateTest"), 0);
    });
}

#[test]
fn the_server_is_asked_for_everything_at_once() {
    tell(async |s| {
        s.delay.set(SLOW);
        let (film, _file) = s.film(1, 60);
        slow(s, &format!("/Items/{:032x}/Intros", 1));
        let start = Instant::now();
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(start.elapsed() < SLOW + SOON, "{:?}", start.elapsed());
        assert_eq!(asked(s, &format!("/Items/{:032x}/Intros", 1)), 1);
    });
}

#[test]
fn an_intro_comes_first_although_the_film_was_asked_for() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let (intro, _intro_file) = s.film(2, 60);
        s.fake.rule(Rule {
            path: format!("/Items/{:032x}/Intros", 1),
            answer: Answer::Json(json!({ "Items": [intro], "TotalRecordCount": 1 })),
            delay: Duration::from_millis(400),
            ..Default::default()
        });
        s.player.play(vec![film.clone()], PlayOptions { audio_stream_index: Some(2), ..Default::default() });
        s.plays(&intro).await;
        assert_eq!((s.now().queue.items.len(), s.now().queue.current), (2, Some(0)));
        assert_eq!(s.told("/Sessions/Playing").len(), 1, "the film itself had not begun");
        s.player.next_track();
        s.plays(&film).await;
        let info = s.told(&format!("/Items/{:032x}/PlaybackInfo", 1));
        assert_eq!(info.last().unwrap()["AudioStreamIndex"], 2, "with what was chosen for it");
    });
}

#[test]
fn the_next_one_does_not_wait_until_the_last_is_reported() {
    tell(async |s| {
        let films: Vec<_> = (1..=2).map(|n| s.film(n, 60)).collect();
        s.player.play(films.iter().map(|f| f.0.clone()).collect(), PlayOptions::default());
        s.plays(&films[0].0).await;
        s.until("the server knows", |_| asked(s, "/Sessions/Playing") == 1).await;
        slow(s, "/Sessions/Playing/Stopped");
        let start = Instant::now();
        s.player.next_track();
        s.plays(&films[1].0).await;
        assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
        // It still hears of them in their order.
        s.until("the second", |_| asked(s, "/Sessions/Playing") == 2).await;
        let order: Vec<_> = s.fake.seen().into_iter().map(|r| r.path).filter(|p| p == "/Sessions/Playing" || p == "/Sessions/Playing/Stopped").collect();
        assert_eq!(order, ["/Sessions/Playing", "/Sessions/Playing/Stopped", "/Sessions/Playing"]);
        assert!(start.elapsed() >= SLOW, "after the answer to the first");
    });
}

#[test]
fn a_jump_on_the_bar_ends_at_the_nearest_picture_and_others_where_they_should() {
    tell(async |s| {
        let (film, _file) = long(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_paused(true);
        s.until("the pause", |p| p.paused).await;
        let there = |at: f64| move |_: &_| !s.position.borrow().seeking && (s.at() - at).abs() < 0.3;

        s.player.seek_part(305.0 / 660.0);
        s.until("the wish shows", |_| (s.at() - 305.0).abs() < 0.3).await;
        s.until("the picture before it", there(300.0)).await;
        // To a time, and a short way on the bar.
        s.player.seek(405.0);
        s.until("exactly there", there(405.0)).await;
        s.player.seek_part(412.0 / 660.0);
        s.until("exactly there", there(412.0)).await;
        s.player.skip(-1);
        s.until("ten seconds back", there(402.0)).await;
    });
}

#[test]
fn who_wants_every_jump_exact_gets_it() {
    let exact = |folder: &super::stage::Folder| std::fs::write(folder.0.join("mpv/mpv.conf"), "hr-seek=yes\n").unwrap();
    tell_with(exact, async |s| {
        let (film, _file) = long(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_paused(true);
        s.until("the pause", |p| p.paused).await;
        s.player.seek_part(305.0 / 660.0);
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.until("exactly there", |_| !s.position.borrow().seeking && (s.at() - 305.0).abs() < 0.3).await;
    });
}
