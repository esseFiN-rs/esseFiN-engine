//! The server hears where a video stopped, however it ends.

use std::time::{Duration, Instant};

use essefin_engine::jellyfin::sign_in::SignInState;
use essefin_engine::video::player::{PlayOptions, Player};
use fake_server::{Answer, Rule, Seen, TOKEN};
use tokio::time::sleep;

use super::stage::{Folder, Stage, options, tell};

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

/// The player is left while the next film is asked for and the server is told of the one before.
#[test]
fn a_player_that_was_left_and_is_back_can_be_stopped() {
    tell(async |s| {
        let films: Vec<_> = (1..=3).map(|n| s.film(n, 60).0).collect();
        s.fake.rule(Rule { path: STOPPED.into(), delay: Duration::from_millis(1500), ..Default::default() });
        s.fake.rule(Rule { path: "/Items/00000000000000000000000000000002/PlaybackInfo".into(), answer: Answer::Never, ..Default::default() });
        s.player.play(films[..2].to_vec(), PlayOptions::default());
        s.plays(&films[0]).await;
        s.player.next_track();
        s.until("the report", |_| !s.told(STOPPED).is_empty()).await;
        s.player.leave();
        s.player.play(vec![films[2].clone()], PlayOptions::default());
        s.plays(&films[2]).await;
        s.player.stop();
        s.until("nothing", |p| !p.open && p.playing.is_none() && p.queue.items.is_empty()).await;
    });
}

/// Without "remember me" the sign-in ends with the program, after the last report.
#[test]
fn the_server_hears_of_the_stop_before_a_sign_in_that_is_not_remembered_ends() {
    tell(async |s| {
        let mut state = s.sign_in.watch();
        s.sign_in.sign_out();
        state.wait_for(|s| matches!(s, SignInState::Login { busy: false, .. })).await.unwrap();
        s.sign_in.password("demo", "", false);
        let now = state.wait_for(|s| matches!(s, SignInState::SignedIn(_))).await.unwrap().clone();
        let SignInState::SignedIn(session) = now else { unreachable!() };
        s.fake.clear();
        let (film, _file) = s.film(1, 60);
        let folder = Folder::new();
        let player = Player::new(session, options(&s.settings, &folder, false));
        player.play(vec![film], PlayOptions::default());
        player.watch().wait_for(|p| p.playing.is_some() && p.cover.is_none()).await.unwrap();
        s.fake.rule(Rule { path: STOPPED.into(), delay: Duration::from_millis(500), ..Default::default() });
        assert!(tokio::task::block_in_place(|| s.sign_in.finish(Duration::from_secs(5)) && s.sign_in.finish(Duration::from_secs(5))));
        let seen = s.fake.seen();
        assert!(at(&seen, STOPPED).is_some() && at(&seen, STOPPED) < at(&seen, SIGNED_OUT), "{seen:?}");
        assert_eq!((s.told(STOPPED).len(), s.told(SIGNED_OUT).len()), (1, 1));
    });
}
