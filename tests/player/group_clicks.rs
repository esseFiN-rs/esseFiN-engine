//! What somebody asks for while their group asks for something too: the last click counts, and what
//! the group plays is no click.

use std::time::{Duration, Instant};

use essefin_engine::video::player::keys::PlayerKey;
use essefin_engine::video::player::{Menu, PlayOptions, PlayerEvent, PlayerState};
use fake_server::{Answer, Rule, Seen, TOKEN};
use jellyfin_api::models::BaseItemDto;
use serde_json::json;
use tokio::time::sleep;

use super::stage::{Stage, tell};
use super::together::{both_play, film, group, place, says, season, until, with_ben};
use super::wishes::{LATE, complaints, id, late, negotiated, states};

const QUEUE: &str = "/SyncPlay/SetNewQueue";
/// A late episode is asked for twice before the group hears of it: itself, and for its season.
const VERY_LATE: Duration = Duration::from_millis(2 * LATE.as_millis() as u64 + 500);
const SHORTLY: Duration = Duration::from_millis(100);

/// What the group was asked to play, one after the other.
fn queues(s: &Stage) -> Vec<String> {
    s.told(QUEUE).iter().map(|q| q["PlayingQueue"][0].as_str().unwrap_or_default().to_owned()).collect()
}

fn click(s: &Stage, item: &BaseItemDto) {
    s.player.play(vec![item.clone()], PlayOptions::default());
}

async fn asks(s: &Stage, count: usize) {
    until("a wish for the group", || queues(s).len() == count).await;
}

async fn gone(s: &Stage) {
    s.until("nothing", |p| !p.open && p.playing.is_none()).await;
}

/// It did not play, and no message says why.
fn nothing_came(s: &Stage) {
    let now = s.now();
    assert!(!now.open && now.playing.is_none() && now.loading.is_none(), "{now:?}");
    assert_eq!(complaints(s), 0, "{:?}", s.events.lock().unwrap());
}

#[test]
fn the_last_click_counts_for_the_group_too() {
    tell(async |s| {
        let (first, second, third) = (late(s, 1), film(s, 2, 60), film(s, 3, 60));
        let ben = with_ben(s).await;
        for (by_id, then) in [(false, &second), (true, &third)] {
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                click(s, &first);
            }
            sleep(SHORTLY).await;
            click(s, then);
            both_play(s, &ben, then).await;
            sleep(VERY_LATE).await;
            both_play(s, &ben, then).await;
        }
        assert_eq!((queues(s), negotiated(s, 1)), (vec![id(2), id(3)], 0));
        assert_eq!((complaints(s), complaints(&ben)), (0, 0));
    });
}

/// Ben's film comes while the own click is still being answered. Nobody took that back.
#[test]
fn an_own_click_outlasts_what_somebody_else_starts() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = with_ben(s).await;
        click(s, &own);
        sleep(SHORTLY).await;
        click(&ben, &theirs);
        asks(s, 2).await;
        both_play(s, &ben, &own).await;
        assert_eq!(queues(s), [id(2), id(1)]);
        assert!(s.now().loading.is_none() && complaints(s) == 0);
    });
}

/// The same for a click that names only the id: the server is still asked what that is.
#[test]
fn an_own_click_by_id_outlasts_what_somebody_else_starts() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = with_ben(s).await;
        s.player.play_id(id(1), PlayOptions::default());
        sleep(SHORTLY).await;
        click(&ben, &theirs);
        asks(s, 2).await;
        both_play(s, &ben, &own).await;
        assert_eq!(queues(s), [id(2), id(1)]);
        assert!(s.now().loading.is_none() && complaints(s) == 0);
    });
}

/// The other way round: Ben clicked first, and the last click of them all counts for both.
#[test]
fn a_click_while_the_film_of_another_is_fetched_comes_after_it() {
    tell(async |s| {
        let (own, theirs) = (film(s, 2, 60), late(s, 1));
        let ben = with_ben(s).await;
        click(&ben, &theirs);
        asks(s, 1).await;
        sleep(SHORTLY).await;
        click(s, &own);
        both_play(s, &ben, &own).await;
        sleep(VERY_LATE).await;
        both_play(s, &ben, &own).await;
        assert_eq!((queues(s), complaints(s), complaints(&ben)), (vec![id(1), id(2)], 0, 0));
    });
}

#[test]
fn a_stop_of_the_group_does_not_take_an_own_click_with_it() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = with_ben(s).await;
        click(&ben, &theirs);
        both_play(s, &ben, &theirs).await;
        click(s, &own);
        sleep(SHORTLY).await;
        ben.session.client.sync_play_stop().await.unwrap();
        gone(s).await;
        assert_eq!(queues(s).len(), 1, "it is still asked for");
        both_play(s, &ben, &own).await;
        assert_eq!(complaints(s), 0);
    });
}

/// The group has the own click already, and it is stopped before its film is here.
#[test]
fn a_stop_of_the_group_takes_the_sign_of_a_click_with_it() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = with_ben(s).await;
        for plays_before in [false, true] {
            if plays_before {
                click(&ben, &theirs);
                both_play(s, &ben, &theirs).await;
            }
            let before = queues(s).len();
            click(s, &own);
            s.until("the sign", |p| p.loading == own.id).await;
            asks(s, before + 1).await;
            until("the film for the group", || group(s).playing == own.id).await;
            ben.session.client.sync_play_stop().await.unwrap();
            until("the stop", || group(s).playing.is_none()).await;
            s.until("no sign any more", |p| p.loading.is_none()).await;
            sleep(VERY_LATE).await;
            nothing_came(s);
        }
    });
}

#[test]
fn who_leaves_or_stops_takes_back_a_click_for_the_group() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = with_ben(s).await;
        // Nothing plays yet.
        click(s, &own);
        s.until("the sign", |p| p.loading == own.id).await;
        s.player.stop();
        s.until("no sign any more", |p| p.loading.is_none()).await;
        sleep(VERY_LATE).await;
        nothing_came(s);
        assert!(queues(s).is_empty());

        click(&ben, &theirs);
        both_play(s, &ben, &theirs).await;
        click(s, &own);
        sleep(SHORTLY).await;
        s.player.leave();
        sleep(VERY_LATE).await;
        nothing_came(s);
        assert_eq!(queues(s), [id(2)]);
        assert!(ben.now().open && !ben.now().paused, "the others play on");
    });
}

/// The film of the group has no player yet that could be closed.
#[test]
fn a_stop_counts_while_the_film_of_the_group_is_fetched() {
    tell(async |s| {
        let theirs = late(s, 1);
        let ben = with_ben(s).await;
        click(&ben, &theirs);
        asks(s, 1).await;
        sleep(SHORTLY).await;
        assert!(!s.now().open);
        s.player.stop();
        ben.plays(&theirs).await;
        sleep(VERY_LATE).await;
        nothing_came(s);
        assert!(!group(s).following && group(s).group.is_some());
        s.player.together().come_back();
        both_play(s, &ben, &theirs).await;
    });
}

#[test]
fn who_leaves_the_group_hears_no_more_of_a_click_for_it() {
    tell(async |s| {
        let own = late(s, 1);
        let ben = with_ben(s).await;
        // (Once while it is looked for, and once while the server is asked to start it.)
        for asked in [false, true] {
            if asked {
                s.fake.rule(Rule { path: QUEUE.into(), answer: Answer::Status(204), ..Default::default() });
                let id = group(&ben).group.unwrap().id;
                s.player.together().join(id).await.unwrap();
                until("the group", || group(s).group.is_some()).await;
            }
            click(s, &own);
            s.until("the sign", |p| p.loading == own.id).await;
            if asked {
                asks(s, 1).await;
            }
            s.player.together().leave();
            until("that it is out", || group(s).group.is_none()).await;
            s.until("no sign any more", |p| p.loading.is_none()).await;
            sleep(Duration::from_secs(6)).await;
            nothing_came(s);
            assert_eq!(queues(s).len(), usize::from(asked));
        }
    });
}

#[test]
fn a_click_that_is_answered_in_the_group_is_for_the_group() {
    tell(async |s| {
        let own = late(s, 1);
        s.player.play_id(id(1), PlayOptions::default());
        s.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(s).group.is_some()).await;
        assert_eq!(negotiated(s, 1), 0, "it was quick enough");
        asks(s, 1).await;
        s.plays(&own).await;
        assert!(s.now().group.is_some());
    });
}

/// Of something for one alone nothing is left when the group has the player.
#[test]
fn what_was_clicked_before_the_group_does_not_break_into_it() {
    tell(async |s| {
        let (own, theirs) = (late(s, 1), film(s, 2, 60));
        let ben = s.another("ben").await;
        ben.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(&ben).group.is_some()).await;
        click(&ben, &theirs);
        ben.plays(&theirs).await;
        let theirs_id = group(&ben).group.unwrap().id;
        click(s, &own);
        s.player.together().join(theirs_id).await.unwrap();
        both_play(s, &ben, &theirs).await;
        sleep(VERY_LATE).await;
        both_play(s, &ben, &theirs).await;
        assert_eq!((negotiated(s, 1), queues(s), complaints(s)), (0, vec![id(2)], 0));
        assert!(s.now().group.is_some() && s.now().loading.is_none());
    });
}

#[test]
fn only_who_clicked_sees_the_sign() {
    tell(async |s| {
        let own = late(s, 1);
        let ben = with_ben(s).await;
        let (here, there) = (states(s), states(&ben));
        click(s, &own);
        s.until("the sign", |p| p.loading == own.id).await;
        both_play(s, &ben, &own).await;
        assert!(s.now().loading.is_none());
        assert!(there.lock().unwrap().iter().all(|p| p.loading.is_none()), "Ben clicked on nothing");
        let waited = |p: &&PlayerState| p.open && p.cover.is_none();
        assert!(here.lock().unwrap().iter().filter(waited).all(|p| p.loading.is_none()), "the group waits with the film, not with the sign");

        // The server starts nothing.
        s.fake.rule(Rule { path: QUEUE.into(), answer: Answer::Status(500), ..Default::default() });
        s.player.play_id(id(1), PlayOptions::default());
        s.until("the sign", |p| p.loading.as_deref() == Some(&id(1))).await;
        until("the message", || says(s, "The server did not do that. Try again.")).await;
        s.until("no sign any more", |p| p.loading.is_none()).await;
        both_play(s, &ben, &own).await;
    });
}

#[test]
fn whatever_moves_the_film_moves_it_for_all() {
    tell(async |s| {
        let all = season(s, 3, 600);
        let ben = with_ben(s).await;
        click(s, &all[0]);
        both_play(s, &ben, &all[0]).await;
        let seeks = || s.told("/SyncPlay/Seek").len();

        // The wheel, and an arrow key that is held: every step counts, and few of them are asked for.
        let before = place(&ben.player).await;
        s.player.skip(1);
        until("the skip", || seeks() == 1).await;
        for held in [false, true, true, true, true] {
            s.player.press(PlayerKey::SeekForward, held);
        }
        let end = Instant::now() + Duration::from_secs(10);
        while place(&ben.player).await < before + 60.0 {
            assert!(Instant::now() < end, "Ben is at {}, from {before}", place(&ben.player).await);
            sleep(Duration::from_millis(50)).await;
        }
        assert!(seeks() < 6, "{}", seeks());
        both_play(s, &ben, &all[0]).await;

        // A right click pauses like this.
        s.player.play_pause(true);
        ben.until("the pause", |p| p.paused).await;
        s.until("the pause", |p| p.paused).await;
        s.player.play_pause(true);
        both_play(s, &ben, &all[0]).await;

        // "Play now" of Up Next.
        s.player.up_next_now();
        both_play(s, &ben, &all[1]).await;
        assert_eq!(queues(s).len(), 1);
    });
}

#[test]
fn what_is_for_one_alone_says_so() {
    tell(async |s| {
        let all = season(s, 3, 60);
        let (other, _file) = s.film(9, 60);
        let ben = with_ben(s).await;
        click(s, &all[0]);
        both_play(s, &ben, &all[0]).await;
        let refused = async |what: &str| {
            s.event(what, |e| *e == PlayerEvent::Say("Not available in a group".into())).await;
            s.events.lock().unwrap().clear();
        };
        s.player.press(PlayerKey::NormalSpeed, false);
        refused("the speed key").await;
        s.player.press(PlayerKey::Faster, true);
        refused("a held speed key").await;
        for next in [false, true] {
            s.player.queue(vec![other.clone()], next);
            refused("the queue").await;
        }
        assert_eq!((s.now().speed, s.now().queue.items.len()), (1.0, 1));

        let rows = s.player.menu(Menu::Settings).await;
        let there = |id: &str| rows.iter().any(|r| r.id == id);
        for id in ["brightness", "audiodelay", "night", "voices", "device"] {
            assert!(there(id), "{id}: each has their own");
        }
        for id in ["speed", "repeat", "shuffle", "sleep"] {
            assert!(!there(id), "{id}: everybody has the same");
        }
        s.player.choose("brightness/60".into());
        s.until("a darker picture", |p| p.brightness == 60.0).await;
        assert_eq!(ben.now().brightness, 100.0);
    });
}

/// The group has not got the player yet, and the queue would still be one of its own beside it.
#[test]
fn nothing_is_queued_for_one_alone_in_a_group() {
    tell(async |s| {
        let (own, added) = (film(s, 1, 60), film(s, 2, 60));
        let refused = async || {
            s.event("a word", |e| *e == PlayerEvent::Say("Not available in a group".into())).await;
            s.events.lock().unwrap().clear();
        };
        click(s, &own);
        s.plays(&own).await;
        s.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(s).group.is_some()).await;
        for next in [false, true] {
            s.player.queue(vec![added.clone()], next);
            refused().await;
        }
        sleep(LATE).await;
        assert_eq!((s.now().queue.items.len(), s.now().group), (1, None), "what was started alone goes on alone");

        s.player.stop();
        gone(s).await;
        s.player.queue(vec![added.clone()], false);
        refused().await;
        sleep(LATE).await;
        nothing_came(s);
        assert_eq!((negotiated(s, 2), queues(s).len()), (0, 0));
    });
}

#[test]
fn who_signs_out_leaves_the_group_before() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        click(s, &film);
        both_play(s, &ben, &film).await;
        s.sign_in.sign_out();
        let at = |seen: &[Seen], path: &str| seen.iter().position(|r| r.path == path);
        s.until("the end of the session", |_| at(&s.fake.seen(), "/Sessions/Logout").is_some()).await;
        let seen = s.fake.seen();
        let end = at(&seen, "/Sessions/Logout");
        for path in ["/SyncPlay/Leave", "/Sessions/Playing/Stopped"] {
            let told = at(&seen, path).unwrap_or_else(|| panic!("nothing told to {path}"));
            assert!(Some(told) < end && seen[told].auth.as_deref().is_some_and(|a| a.contains(TOKEN)), "{path}: {:?}", seen[told].auth);
        }
        ben.event("who went", |e| *e == PlayerEvent::Say("demo left".into())).await;
        gone(s).await;
        assert!(ben.now().open && !ben.now().paused);
        assert_eq!(s.fake.group().unwrap().people.len(), 1);
    });
}

#[test]
fn a_server_that_says_nothing_does_not_hold_up_who_leaves() {
    tell(async |s| {
        let film = film(s, 1, 60);
        let ben = with_ben(s).await;
        click(s, &film);
        both_play(s, &ben, &film).await;
        for path in ["/SyncPlay/Leave", "/Sessions/Playing/Stopped"] {
            s.fake.rule(Rule { path: path.into(), answer: Answer::Never, ..Default::default() });
        }
        let start = Instant::now();
        tokio::task::block_in_place(|| ben.player.close(Duration::from_secs(1)));
        assert!(start.elapsed() < Duration::from_millis(2500), "{:?}", start.elapsed());
        assert!(!s.told("/SyncPlay/Leave").is_empty() && !s.told("/Sessions/Playing/Stopped").is_empty());
    });
}

/// A group took the player while the server was still asked for what was to be added.
#[test]
fn nothing_late_is_added_to_the_queue_of_a_group() {
    tell(async |s| {
        let (own, theirs, added) = (film(s, 3, 60), film(s, 2, 60), late(s, 1));
        let ben = s.another("ben").await;
        ben.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(&ben).group.is_some()).await;
        click(&ben, &theirs);
        ben.plays(&theirs).await;
        click(s, &own);
        s.plays(&own).await;
        // (A season comes late, whatever is known of it here.)
        let list = json!({ "Items": [added], "TotalRecordCount": 1 });
        s.fake.rule(Rule { path: format!("/Shows/{}/Episodes", "5e".repeat(16)), answer: Answer::Json(list), delay: Duration::from_secs(3), ..Default::default() });
        let show = json!({ "Id": "5ea50000000000000000000000000001", "Name": "Season 1", "Type": "Season", "SeriesId": "5e".repeat(16) });
        s.player.queue(vec![serde_json::from_value(show).unwrap()], false);
        let theirs_id = group(&ben).group.unwrap().id;
        s.player.together().join(theirs_id).await.unwrap();
        both_play(s, &ben, &theirs).await;
        s.event("a word", |e| *e == PlayerEvent::Say("Not available in a group".into())).await;
        assert_eq!(s.now().queue.items.len(), 1);
    });
}

/// What the group has is everybody's: only an own click that it has not heard of goes.
#[test]
fn a_click_for_the_group_is_taken_back_and_its_film_goes_on() {
    tell(async |s| {
        let (own, theirs, slow) = (late(s, 1), film(s, 2, 60), film(s, 3, 60));
        let ben = with_ben(s).await;
        click(&ben, &theirs);
        both_play(s, &ben, &theirs).await;
        for by_id in [false, true] {
            if by_id {
                s.player.play_id(id(1), PlayOptions::default());
            } else {
                click(s, &own);
            }
            s.until("the sign", |p| p.loading.is_some()).await;
            s.player.take_back();
            s.until("no sign any more", |p| p.loading.is_none()).await;
            sleep(VERY_LATE).await;
            both_play(s, &ben, &theirs).await;
            assert_eq!((queues(s), complaints(s)), (vec![id(2)], 0));
        }
        // Ben's next film is on its way here.
        s.delay.set(LATE);
        let (_, _file) = s.film(3, 60);
        s.delay.set(Duration::ZERO);
        click(&ben, &slow);
        s.until("it is asked for", |_| negotiated(s, 3) > 0).await;
        s.player.take_back();
        both_play(s, &ben, &slow).await;
        assert!(s.now().group.is_some());
    });
}

/// An own film was clicked before the group had the player, and is not there when the group's comes.
#[test]
fn what_makes_room_for_the_group_takes_nothing_of_it_back() {
    tell(async |s| {
        let theirs = film(s, 2, 60);
        let ben = s.another("ben").await;
        ben.player.together().create("Evening".into()).await.unwrap();
        until("a group", || group(&ben).group.is_some()).await;
        click(&ben, &theirs);
        ben.plays(&theirs).await;
        let theirs_id = group(&ben).group.unwrap().id;
        // Both take long here: the file of the own film, and what the group's film is.
        s.delay.set(3 * LATE);
        let (own, _file) = s.film(1, 60);
        s.answer(&format!("/Items/{}", id(2)), serde_json::to_value(&theirs).unwrap());
        s.delay.set(Duration::ZERO);
        // (The file of the group's film is found before the slow answer.)
        let (_, _theirs) = s.film(2, 60);
        click(s, &own);
        s.until("its file is asked for", |_| negotiated(s, 1) == 1).await;
        s.player.together().join(theirs_id).await.unwrap();
        s.until("the group", |p| p.group.is_some()).await;
        s.player.take_back();
        both_play(s, &ben, &theirs).await;
        assert!(s.now().group.is_some() && group(s).following);
    });
}
