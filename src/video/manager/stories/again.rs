//! A video that fails: nothing of the queue is lost, and "Try again" goes on where it was. And
//! "Stop after this", the fade of the sleep timer, and a look at one line.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use fake_server::{Answer, Rule};
use fake_server::film::{Film, How};
use media_rules::retry::Cause;
use serde_json::json;

use super::{Stage, item, tell};
use crate::video::core::CoreEvent;
use crate::video::manager::*;
use crate::video::stage::pause;

#[test]
fn an_error_of_the_stream() {
    tell(refused);
}

#[test]
fn an_error_of_the_server_at_the_last_item() {
    tell(negotiation);
}

#[test]
fn a_connection_that_breaks() {
    tell(cut);
}

#[test]
fn giving_up() {
    tell(back);
}

#[test]
fn stopping_after_this() {
    tell(stop_after);
}

#[test]
fn a_late_word_of_the_film_before() {
    tell(late_end);
}

#[test]
fn fading_and_pausing() {
    tell(fade);
}

#[test]
fn a_look_at_one_line() {
    tell(quiet);
}

#[test]
fn a_look_at_the_last_line() {
    tell(quiet_end);
}

#[test]
fn a_look_through_a_transcode() {
    tell(quiet_transcode);
}

/// The stream answers 500, then works.
async fn refused(s: &Stage) {
    let film = Film::new(60);
    film.answers(How::Refused);
    s.film(900, &film.url);
    let opts = PlayOptions { start_ticks: Some(200_000_000), audio_stream_index: Some(2), subtitle_stream_index: Some(3), fullscreen: true, ..Default::default() };
    s.pm.play(vec![item(900, 60)], opts);
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    assert_eq!(s.failures(), [("PlaybackError.NETWORK_ERROR".to_owned(), Cause::Unopened, true)]);
    let f = s.pm.last_failure().unwrap();
    assert_eq!((f.at_ticks, f.audio, f.subtitle), (200_000_000, Some(2), Some(3)));
    // Nothing more happens by itself.
    pause(700).await;
    assert!(!s.pm.is_playing() && !s.pm.is_starting());
    assert_eq!((s.stopped(), s.queue()), (0, (Some(0), 1)));

    // It fails once more: the same again.
    s.pm.try_again(f.clone());
    s.until("the second failure", |s| s.failures().len() == 2).await;
    assert_eq!(s.pm.last_failure(), Some(f.clone()));

    film.answers(How::Fine);
    s.pm.try_again(f);
    s.until("the film", |s| s.position() > 20.5).await;
    assert!(s.position() < 30.0, "{}", s.position());
    let n = s.pm.now_playing().unwrap();
    assert_eq!((n.audio_index, n.subtitle_index, n.item.id), (Some(2), Some(3), item(900, 60).id));
    assert!(s.pm.last_failure().is_none());
    assert_eq!((s.stopped(), s.queue()), (0, (Some(0), 1)));
    s.pm.stop();
    s.until("the end", |s| s.stopped() == 1).await;
    assert_eq!(s.queue().1, 0);
}

/// `PlaybackInfo` answers 500 for the last of two items.
async fn negotiation(s: &Stage) {
    let url = Film::new(60).url;
    s.film(900, &url);
    s.film(901, &url);
    s.info(901, Answer::Status(500), Some(1));
    s.pm.play(vec![item(900, 60), item(901, 60)], PlayOptions { start_index: 1, fullscreen: true, ..Default::default() });
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    assert_eq!(s.failures(), [("PlaybackError.SERVER_ERROR".to_owned(), Cause::Unopened, false)]);
    pause(300).await;
    assert_eq!((s.stopped(), s.queue()), (0, (Some(1), 2)));
    s.pm.try_again(s.pm.last_failure().unwrap());
    s.until("the film", |s| s.position() > 0.5).await;
    assert_eq!((s.stopped(), s.queue()), (0, (Some(1), 2)));
    assert_eq!(s.pm.now_playing().unwrap().item.id, item(901, 60).id);
}

/// The connection breaks while it plays: mpv calls that an end.
async fn cut(s: &Stage) {
    let film = Film::new(60);
    film.answers(How::Cut(12));
    s.film(900, &film.url);
    s.film(901, &film.url);
    s.pm.play(vec![item(900, 60), item(901, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the start", |s| s.position() > 0.2).await;
    s.pm.set_playback_rate(4.0);
    // (Once it is up: the rest of the film never comes.)
    film.answers(How::Refused);
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    assert_eq!(s.failures().iter().map(|f| f.1).collect::<Vec<_>>(), [Cause::Cut]);
    let f = s.pm.last_failure().unwrap();
    let at = f.at_ticks as f64 / 1e7;
    assert!((10.0..13.0).contains(&at), "{at}");
    pause(300).await;
    assert_eq!((s.stopped(), s.queue()), (0, (Some(0), 2)));

    // It can't be opened at once: a file that did play is not offered for converting.
    s.pm.try_again(f);
    s.until("the refusal", |s| s.failures().len() == 2).await;
    assert_eq!((s.failures()[1].1, s.failures()[1].2), (Cause::Unopened, false));
    let f = s.pm.last_failure().unwrap();

    film.answers(How::Fine);
    s.pm.try_again(f);
    s.until("the film", |s| s.position() > at + 0.5).await;
    assert!(s.position() < at + 8.0, "{} after {at}", s.position());
    assert_eq!(s.pm.now_playing().unwrap().rate, 4.0, "the speed stays");
    assert!(s.pm.started_by_stream_change(), "the same play goes on");

    // A real end goes on with the next item, also after a jump to it.
    s.pm.seek_percent(100.0);
    s.until("the next film", |s| s.queue().0 == Some(1) && s.position() > 0.2).await;
    assert_eq!(s.failures().len(), 2);

    // A file that is shorter than the server says ends, too.
    film.answers(How::Cut(12));
    s.pm.play(vec![item(900, 60), item(901, 60)], PlayOptions { start_ticks: Some(80_000_000), fullscreen: true, ..Default::default() });
    s.until("the second cut", |s| s.failures().len() == 3).await;
    s.pm.try_again(s.pm.last_failure().unwrap());
    s.until("the end of the short file", |s| s.queue().0 == Some(1) || s.failures().len() > 3).await;
    assert_eq!(s.failures().len(), 3);
}

async fn back(s: &Stage) {
    let film = Film::new(60);
    film.answers(How::Refused);
    s.film(900, &film.url);
    s.film(901, &film.url);
    s.pm.play(vec![item(900, 60), item(901, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    pause(300).await;
    assert!(s.pm.give_up());
    s.until("the end", |s| s.stopped() == 1).await;
    assert_eq!((s.queue().1, s.pm.last_failure()), (0, None));
    assert!(!s.pm.give_up());
    // Leaving the player does the same.
    s.pm.play(vec![item(900, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    s.pm.stop();
    s.until("the second end", |s| s.stopped() == 2).await;
    pause(300).await;
    assert_eq!((s.stopped(), s.queue().1), (2, 0));
    // Something else played instead: the failure is over.
    s.pm.play(vec![item(900, 60), item(901, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    film.answers(How::Fine);
    s.pm.next_track();
    s.until("the other film", |s| s.position() > 0.2).await;
    assert_eq!((s.pm.last_failure(), s.queue()), (None, (Some(1), 2)));
}

/// mpv tells of the end of a film that was stopped, and the next one is there a moment later.
async fn late_end(s: &Stage) {
    s.film(900, &Film::new(60).url);
    s.pm.play(vec![item(900, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the start", |s| s.position() > 0.2).await;
    let now = s.pm.inner.borrow_mut().now.take();
    s.pm.on_core_event(&CoreEvent::Ended(mpv::EndFileReason::Stop));
    s.pm.inner.borrow_mut().now = now;
    pause(300).await;
    assert!(s.pm.is_playing(), "{:?}", s.events.borrow());
    assert_eq!((s.stopped(), s.queue()), (0, (Some(0), 1)));
}

async fn stop_after(s: &Stage) {
    let url = Film::new(3).url;
    let play = || {
        s.pm.play(vec![item(900, 3), item(901, 3)], PlayOptions { fullscreen: true, ..Default::default() });
    };
    s.film(900, &url);
    s.film(901, &url);
    play();
    s.until("the start", |s| s.position() > 0.2).await;
    s.pm.set_stop_after_current(true);
    s.until("the stop", |s| s.stopped() == 1).await;
    pause(500).await;
    assert_eq!(s.count(|e| *e == PlaybackEvent::Stopped { next: false }), 1);
    assert!(!s.pm.is_playing() && !s.pm.is_starting());
    assert_eq!(s.queue(), (Some(0), 2), "the queue is still there");
    assert!(!s.pm.stops_after_current(), "it holds for one stop");
    // Switched on and off again: the next one starts.
    play();
    s.until("the start", |s| s.position() > 0.2).await;
    s.pm.set_stop_after_current(true);
    s.pm.set_stop_after_current(false);
    s.until("the next film", |s| s.queue().0 == Some(1) && s.position() > 0.2).await;
    // It was about the item that played: not about one chosen by hand.
    play();
    s.until("the start", |s| s.queue().0 == Some(0) && s.position() > 0.2).await;
    s.pm.set_stop_after_current(true);
    s.pm.set_current_playlist_item(&s.pm.current_playlist_item_id().unwrap(), 0);
    assert!(s.pm.stops_after_current(), "the same item from the start");
    s.pm.next_track();
    assert!(!s.pm.stops_after_current());
    s.until("the other film", |s| s.queue().0 == Some(1) && s.position() > 0.2).await;
    s.pm.set_stop_after_current(true);
    play();
    s.until("something else", |s| s.queue().0 == Some(0) && s.position() > 0.2).await;
    assert!(!s.pm.stops_after_current());
}

async fn fade(s: &Stage) {
    let url = Film::new(60).url;
    s.film(900, &url);
    s.pm.set_volume(80.0);
    s.until("the volume", |s| s.pm.core().volume() == 80.0).await;
    s.pm.play(vec![item(900, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the start", |s| s.position() > 0.2).await;
    s.saved.borrow_mut().clear();
    let mpv = s.pm.core().mpv().clone();
    let paused = || mpv.get_bool("pause").unwrap();
    s.pm.fade_and_pause(Duration::from_millis(800), |_| {});
    s.until("the fade", |_| mpv.get_f64("volume").unwrap() < 40.0).await;
    assert!(!paused());
    s.until("the pause", |_| paused()).await;
    pause(400).await;
    assert_eq!(mpv.get_f64("volume").unwrap(), 80.0);
    assert!(s.saved.borrow().iter().all(|v| *v == 0.8), "{:?}", s.saved.borrow());
    // Paused already: nothing to do.
    s.pm.fade_and_pause(Duration::from_millis(300), |_| {});
    pause(200).await;
    assert_eq!(mpv.get_f64("volume").unwrap(), 80.0);
    // Paused by hand during the fade: only the volume comes back.
    s.pm.unpause();
    s.until("the film", |s| s.pm.now_playing().is_some_and(|n| !n.paused)).await;
    let answer = Rc::new(RefCell::new(None));
    let ask = || {
        let a = answer.clone();
        *a.borrow_mut() = None;
        move |paused| *a.borrow_mut() = Some(paused)
    };
    s.pm.fade_and_pause(Duration::from_secs(3), ask());
    pause(600).await;
    assert!(mpv.get_f64("volume").unwrap() < 80.0);
    s.pm.pause();
    s.until("the volume", |_| mpv.get_f64("volume").unwrap() == 80.0).await;
    assert!(paused());
    pause(300).await;
    assert!(s.saved.borrow().iter().all(|v| *v == 0.8), "{:?}", s.saved.borrow());
    assert_eq!(*answer.borrow(), Some(true), "paused, by hand");
    // The film ends during the fade: the next one plays, and the caller hears that nothing is paused.
    let short = Film::new(3).url;
    s.film(901, &short);
    s.film(902, &url);
    s.pm.play(vec![item(901, 3), item(902, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the short film", |s| s.queue().1 == 2 && s.position() > 0.2).await;
    s.pm.fade_and_pause(Duration::from_secs(6), ask());
    s.until("the next film", |s| s.queue().0 == Some(1) && s.position() > 0.2).await;
    s.until("the answer", |_| answer.borrow().is_some()).await;
    assert_eq!(*answer.borrow(), Some(false));
    assert!(!paused());
    // Asked again, as the sleep timer does.
    s.pm.fade_and_pause(Duration::from_millis(300), ask());
    s.until("the second answer", |_| answer.borrow().is_some()).await;
    assert_eq!(*answer.borrow(), Some(true));
    assert!(paused());
    assert_eq!(mpv.get_f64("volume").unwrap(), 80.0);
}

/// "Play from here": five minutes really played are watching, less is a look.
async fn quiet(s: &Stage) {
    const SECS: usize = 1500;
    let url = Film::new(SECS).url;
    s.film(900, &url);
    s.film(901, &url);
    let opts = PlayOptions { start_ticks: Some(50_000_000), quiet: true, fullscreen: true, ..Default::default() };
    s.pm.play(vec![item(900, SECS), item(901, SECS)], opts);
    s.until("the start", |s| s.position() > 5.2).await;
    assert!(s.position() < 20.0 && s.pm.is_quiet());
    // It begins at the line, not at the keyframe before (other films do).
    let exact = |s: &Stage| s.pm.core().mpv().get_string("hr-seek").unwrap();
    assert_eq!(exact(s), "yes");
    s.pm.set_playback_rate(24.0);
    // A jump is not played time.
    s.pm.seek_ticks(6_000_000_000);
    s.until("four minutes", |s| s.position() > 600.0 + 235.0).await;
    assert_eq!(s.told(), Vec::<String>::new());
    // Another audio track is the same look.
    s.pm.set_audio_stream_index(2);
    pause(300).await;
    assert!(s.pm.is_quiet());
    // And so it is after Reset, which sends no stop either.
    let at = s.position();
    s.until("Reset", |s| s.pm.reset_player()).await;
    s.until("the film after Reset", |s| !s.pm.is_resetting() && s.position() > at - 10.0).await;
    pause(300).await;
    assert!(s.pm.is_quiet());
    assert_eq!(s.told(), Vec::<String>::new());
    s.pm.set_playback_rate(24.0);
    s.until("the report", |s| !s.told().is_empty()).await;
    assert_eq!(s.told()[0], "POST Playing");
    assert!(s.position() > 600.0 + 285.0, "{}", s.position());
    assert!(!s.pm.is_quiet());
    let start: serde_json::Value = serde_json::from_str(&s.fake.seen().iter().find(|r| r.path == "/Sessions/Playing").unwrap().body).unwrap();
    assert!(start["PositionTicks"].as_i64().unwrap() > 8_800_000_000, "it says where it is: {start}");
    // From here on everything goes on as always.
    s.pm.set_playback_rate(1.0);
    s.pm.pause();
    s.until("a progress report", |s| s.told().iter().any(|t| t == "POST Playing/Progress")).await;
    assert_eq!(s.told().iter().filter(|t| *t == "POST Playing").count(), 1);
    s.pm.next_track();
    s.until("the next film", |s| s.queue().0 == Some(1) && s.position() > 0.2).await;
    s.until("its report", |s| s.told().iter().filter(|t| *t == "POST Playing").count() == 2).await;
    assert!(s.told().iter().any(|t| t == "POST Playing/Stopped"));
}

/// The end of the file: nothing follows, and nobody hears of it.
async fn quiet_end(s: &Stage) {
    let url = Film::new(6).url;
    s.film(900, &url);
    s.film(901, &url);
    s.pm.play(vec![item(900, 6), item(901, 6)], PlayOptions { start_ticks: Some(30_000_000), quiet: true, fullscreen: true, ..Default::default() });
    s.until("the start", |s| s.position() > 3.1).await;
    s.until("the end", |s| s.stopped() == 1).await;
    pause(700).await;
    assert_eq!(s.count(|e| *e == PlaybackEvent::Stopped { next: false }), 1);
    assert!(!s.pm.is_playing() && !s.pm.is_starting());
    assert_eq!(s.told(), Vec::<String>::new());
    // The next play is one like any other.
    s.pm.play(vec![item(901, 6)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the report", |s| s.told().iter().any(|t| t == "POST Playing")).await;
    assert_eq!(s.pm.core().mpv().get_string("hr-seek").unwrap(), "no");
}

/// Nothing keeps a transcode alive but the pings, and nothing ends it but the request itself.
async fn quiet_transcode(s: &Stage) {
    let url = Film::new(60).url;
    let source = json!({
        "Id": format!("{:032x}", 900), "Protocol": "File", "Container": "mkv", "Name": "Film",
        "SupportsDirectPlay": false, "SupportsDirectStream": false, "SupportsTranscoding": true, "TranscodingUrl": url,
        "RunTimeTicks": 600_000_000, "MediaStreams": [{ "Index": 0, "Type": "Video", "Codec": "rawvideo" }]
    });
    s.info(900, Answer::Json(json!({ "MediaSources": [source], "PlaySessionId": "quiet-one" })), None);
    s.pm.play(vec![item(900, 60)], PlayOptions { quiet: true, fullscreen: true, ..Default::default() });
    s.until("the start", |s| s.position() > 0.2).await;
    assert_eq!(s.pm.now_playing().unwrap().stream.play_method, jellyfin_api::models::PlayMethod::Transcode);
    s.until("a ping", |s| !s.told().is_empty()).await;
    assert!(s.fake.seen().iter().any(|r| r.path == "/Sessions/Playing/Ping" && r.query.to_ascii_lowercase().contains("playsessionid=quiet-one")));
    s.pm.stop();
    s.until("its end", |s| s.told().iter().any(|t| t.starts_with("DELETE"))).await;
    pause(300).await;
    let told = s.told();
    assert!(told.iter().all(|t| t == "POST Playing/Ping" || t == "DELETE /Videos/ActiveEncodings"), "{told:?}");
}

/// The group stops in the moment its film ends here by itself: mpv says "ended" to a player that was
/// left. Nobody waits for a next one then.
#[test]
fn a_stop_of_the_group_counts_also_at_the_very_end() {
    tell(async |s| {
        let film = Film::new(30);
        s.film(1, &film.url);
        s.pm.play(vec![item(1, 30)], PlayOptions { group: true, ..Default::default() });
        s.until("the film", |s| s.pm.now_playing().is_some() && !s.pm.is_starting()).await;
        s.pm.stop();
        s.pm.on_stopped(true).await;
        s.until("the end", |s| s.count(|e| matches!(e, PlaybackEvent::Stopped { next: false })) == 1).await;
        assert_eq!(s.queue().1, 0);

        // Without a stop it waits for what the group says.
        s.events.borrow_mut().clear();
        s.pm.play(vec![item(1, 30)], PlayOptions { group: true, ..Default::default() });
        s.until("the film", |s| s.pm.now_playing().is_some() && !s.pm.is_starting()).await;
        s.pm.on_stopped(true).await;
        assert_eq!((s.stopped(), s.count(|e| matches!(e, PlaybackEvent::Stopped { next: true })), s.queue().1), (1, 1, 1));
        s.pm.stop();
    });
}

/// The player is left while the server still hears that the film of the group has ended.
#[test]
fn a_film_of_a_group_ends_once_for_who_leaves_then() {
    tell(async |s| {
        let film = Film::new(30);
        s.film(1, &film.url);
        s.fake.rule(Rule { path: "/Sessions/Playing/Stopped".into(), delay: Duration::from_millis(800), ..Default::default() });
        s.pm.play(vec![item(1, 30)], PlayOptions { group: true, ..Default::default() });
        s.until("the film", |s| s.pm.now_playing().is_some() && !s.pm.is_starting()).await;
        tokio::join!(s.pm.on_stopped(true), async {
            pause(200).await;
            s.pm.stop();
            s.pm.nothing_follows();
        });
        s.until("the end", |s| s.stopped() > 0).await;
        pause(300).await;
        assert_eq!((s.stopped(), s.count(|e| matches!(e, PlaybackEvent::Stopped { next: false })), s.queue().1), (1, 1, 0));
    });
}

/// The task that tells the stop runs late, as on a busy computer: the next start waits for it.
#[test]
fn the_next_start_is_told_after_the_stop_however_late_that_is() {
    tell(async |s| {
        let url = Film::new(60).url;
        (1..=2).for_each(|n| s.film(n, &url));
        let order = || s.told().into_iter().filter(|t| t != "POST Playing/Progress").collect::<Vec<_>>();
        s.pm.play(vec![item(1, 60)], PlayOptions::default());
        s.until("the first report", |_| order().len() == 1).await;
        let stop = s.pm.begin_stop(None, true).unwrap();
        s.pm.play(vec![item(2, 60)], PlayOptions::default());
        s.until("the second film", |s| s.pm.now_playing().is_some_and(|n| n.started) && s.position() > 0.5).await;
        assert_eq!(order(), ["POST Playing"], "the stop has not been told");
        stop.await;
        s.until("the second report", |_| order().len() == 3).await;
        assert_eq!(order(), ["POST Playing", "POST Playing/Stopped", "POST Playing"]);
        s.pm.stop();
    });
}

/// Music fades out for a video. Is that taken back, the music goes on.
#[test]
fn music_goes_on_when_a_click_is_taken_back() {
    tell(async |s| {
        let (sound, film) = (Film::with_sound(60), Film::new(60));
        s.film(1, &sound.url);
        s.film(2, &film.url);
        let song = BaseItemDto { r#type: Some(K::Audio), media_type: Some(MediaType::Audio), ..item(1, 60) };
        s.pm.play(vec![song], PlayOptions::default());
        s.until("the song", |s| s.position() > 0.2).await;
        let volume = s.pm.core().volume();
        s.pm.play(vec![item(2, 60)], PlayOptions::default());
        pause(200).await;
        assert!(s.pm.core().volume() < volume, "it fades");
        s.pm.take_back();
        pause(1500).await;
        let now = s.pm.now_playing().unwrap();
        assert_eq!((now.item.id, now.paused, s.pm.core().volume()), (item(1, 60).id, false, volume));
        s.pm.stop();
    });
}

/// In a group nobody is asked: a file that cannot be read is asked for again at once, and the server
/// may hear of the end of the first before that start has begun.
#[test]
fn the_end_of_a_film_that_failed_leaves_the_next_try_alone() {
    tell(async |s| {
        s.film(1, &Film::new(60).url);
        s.pm.play(vec![item(1, 60)], PlayOptions { fullscreen: true, group: true, ..Default::default() });
        s.until("the film", |s| s.pm.now_playing().is_some_and(|n| n.started)).await;
        s.pm.failed("PlaybackError.MEDIA_DECODE_ERROR", Cause::File);
        s.pm.try_converted(s.pm.last_failure().unwrap());
        // (Without a report nothing is waited for: the end is over before the start gets its turn.)
        s.pm.inner.borrow_mut().now.as_mut().unwrap().started = false;
        s.pm.on_stopped(false).await;
        assert!(s.pm.is_starting() && s.pm.now_playing().is_none());
        s.until("the converted one", |s| s.pm.now_playing().is_some_and(|n| n.started)).await;
        let asked = s.fake.seen().into_iter().rfind(|r| r.path.ends_with("PlaybackInfo")).unwrap();
        assert!(asked.body.contains("\"EnableDirectPlay\":false"), "{}", asked.body);
        assert_eq!((s.stopped(), s.queue()), (0, (Some(0), 1)));
        s.pm.stop();
        s.until("the end", |s| s.stopped() == 1).await;
    });
}
