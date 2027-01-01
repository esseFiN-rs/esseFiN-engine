//! The server hears where a video stopped, however it ends.

use std::time::{Duration, Instant};

use essefin_engine::video::player::PlayOptions;
use fake_server::{Answer, Rule, Seen, TOKEN};
use tokio::time::sleep;

use super::stage::{Stage, tell};

const START: &str = "/Sessions/Playing";
const STOPPED: &str = "/Sessions/Playing/Stopped";
const SIGNED_OUT: &str = "/Sessions/Logout";

async fn plays_from_20(s: &Stage) {
    let (film, _file) = s.film(1, 60);
    s.player.play(vec![film.clone()], PlayOptions { start_ticks: Some(200_000_000), ..Default::default() });
    s.until("the film", |p| p.cover.is_none() && p.playing.is_some() && s.at() > 20.0).await;
}

fn close(s: &Stage, limit: Duration) -> (bool, Duration) {
    let start = Instant::now();
    (tokio::task::block_in_place(|| s.player.close(limit)), start.elapsed())
}

fn stopped_at_20(s: &Stage) {
    let told = s.told(STOPPED);
    assert_eq!(told.len(), 1);
    assert!(told[0]["PositionTicks"].as_i64().is_some_and(|t| (200_000_000..250_000_000).contains(&t)), "{told:?}");
}

fn at(seen: &[Seen], path: &str) -> Option<usize> {
    seen.iter().position(|r| r.path == path)
}

#[test]
fn the_program_may_end_right_after_the_player_was_left() {
    tell(async |s| {
        // The report of the stop waits for this one.
        s.fake.rule(Rule { path: START.into(), delay: Duration::from_millis(1500), ..Default::default() });
        plays_from_20(s).await;
        s.player.leave();
        sleep(Duration::from_millis(200)).await;
        assert!(s.told(STOPPED).is_empty(), "it is under way");
        assert!(close(s, Duration::from_secs(10)).0);
        stopped_at_20(s);
    });
}

#[test]
fn a_server_that_says_nothing_does_not_hold_up_the_end() {
    for left in [false, true] {
        tell(async |s| {
            s.fake.rule(Rule { path: STOPPED.into(), answer: Answer::Never, ..Default::default() });
            plays_from_20(s).await;
            if left {
                s.player.leave();
                sleep(Duration::from_millis(200)).await;
            }
            let (_, took) = close(s, Duration::from_secs(1));
            assert!((Duration::from_millis(900)..Duration::from_millis(2500)).contains(&took), "left: {left}, {took:?}");
            stopped_at_20(s);
        });
    }
}

#[test]
fn who_signs_out_while_something_plays_has_told_where_it_stopped() {
    tell(async |s| {
        plays_from_20(s).await;
        s.sign_in.sign_out();
        s.until("the end of the session", |_| at(&s.fake.seen(), SIGNED_OUT).is_some()).await;
        stopped_at_20(s);
        let seen = s.fake.seen();
        let report = at(&seen, STOPPED).unwrap();
        assert!(Some(report) < at(&seen, SIGNED_OUT));
        assert!(seen[report].auth.as_deref().is_some_and(|a| a.contains(TOKEN)), "{:?}", seen[report].auth);
        assert!(s.session.client.token().is_none());
        s.until("nothing", |p| !p.open && p.playing.is_none()).await;
    });
}

#[test]
fn a_program_may_take_the_player_away_at_a_sign_out() {
    tell(async |s| {
        s.fake.rule(Rule { path: STOPPED.into(), delay: Duration::from_millis(500), ..Default::default() });
        plays_from_20(s).await;
        s.sign_in.sign_out();
        assert!(close(s, Duration::from_secs(10)).0);
        s.until("the end of the session", |_| at(&s.fake.seen(), SIGNED_OUT).is_some()).await;
        stopped_at_20(s);
        assert!(s.fake.seen().iter().all(|r| r.path != STOPPED || r.auth.as_deref().is_some_and(|a| a.contains(TOKEN))));
    });
}

#[test]
fn a_server_that_says_nothing_does_not_hold_up_a_sign_out() {
    tell(async |s| {
        s.fake.rule(Rule { path: STOPPED.into(), answer: Answer::Never, ..Default::default() });
        plays_from_20(s).await;
        let start = Instant::now();
        s.sign_in.sign_out();
        s.until("the end of the session", |_| at(&s.fake.seen(), SIGNED_OUT).is_some()).await;
        assert!((Duration::from_millis(2500)..Duration::from_secs(5)).contains(&start.elapsed()), "{:?}", start.elapsed());
        assert!(s.session.client.token().is_none());
    });
}
