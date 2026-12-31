//! Subtitle files whose times do not fit the video, and what the player does about them.

use essefin_engine::video::own_subtitles::BASE;
use essefin_engine::video::player::{Around, PlayOptions, PlayerEvent, Timing};
use fake_server::Track;
use fake_server::{Answer, Rule};
use jellyfin_api::models::BaseItemDto;
use serde_json::json;

use crate::stage::{Stage, tell};

const KNOWN: u32 = 301;
const SECS: usize = 150;

/// When somebody speaks: 45 lines with uneven pauses.
fn speech() -> Vec<(f64, f64)> {
    let mut at = 2.0;
    let line = |i: u32| {
        let start = at;
        at += 2.4 + f64::from(i * 7919 % 13) / 8.0;
        (start, start + 1.1 + f64::from(i * 104_729 % 7) / 8.0)
    };
    (0..45).map(line).collect()
}

fn srt(lines: impl Iterator<Item = (f64, f64)>) -> String {
    let time = |s: f64| {
        let ms = (s * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    lines.enumerate().map(|(i, (from, to))| format!("{}\n{} --> {}\nThis is line {i}\n\n", i + 1, time(from), time(to))).collect()
}

/// The speech, as a file with other times.
fn file(times: impl Fn(f64) -> f64) -> String {
    srt(speech().into_iter().map(|(a, b)| (times(a), times(b))))
}

/// The video plays. With `track` it has English subtitles that are in time.
async fn plays(s: &Stage, track: bool) -> BaseItemDto {
    let (film, raw) = s.film(KNOWN, SECS);
    let id = film.id.clone().unwrap();
    s.fake.set_speech(&id, speech());
    s.source(KNOWN, &raw, |v| {
        v["Size"] = json!(1_000_000);
        let streams = v["MediaStreams"].as_array_mut().unwrap();
        streams.truncate(3);
        if track {
            streams.push(json!({ "Index": 3, "Type": "Subtitle", "Codec": "subrip", "Language": "eng", "DisplayTitle": "English - SUBRIP", "IsExternal": false }));
        }
    });
    if track {
        s.fake.track(&id, Track { index: 3, language: "eng", format: "srt", file: file(|t| t).into_bytes() });
    }
    s.player.play(vec![film.clone()], PlayOptions::default());
    s.plays(&film).await;
    film
}

fn add(s: &Stage, name: &str, text: &str) {
    let path = s.folder.0.join(name);
    std::fs::write(&path, text).unwrap();
    s.player.add_subtitles(vec![path]);
}

async fn moved(s: &Stage, what: &str) -> String {
    let e = s.event(what, |e| matches!(e, PlayerEvent::SubtitlesMoved { .. })).await;
    s.events.lock().unwrap().retain(|e| !matches!(e, PlayerEvent::SubtitlesMoved { .. }));
    let PlayerEvent::SubtitlesMoved { text, undo, for_time } = e else { unreachable!() };
    assert_eq!((undo.as_str(), for_time.as_secs()), ("Undo", 8));
    text
}

fn ids(t: &Timing) -> Vec<&str> {
    t.rows.iter().map(|r| r.id.as_str()).collect()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.12
}

#[test]
fn an_added_file_moves_to_where_the_videos_own_track_is() {
    tell(async |s| {
        plays(s, true).await;
        assert!(s.now().timing.rows.is_empty(), "no subtitles are on");
        add(s, "late.srt", &file(|t| t + 2.4));
        assert_eq!(moved(s, "the match").await.split_at(18).0, "Subtitles moved by");
        // (The offset is there a moment before the search is over.)
        s.until("its offset", |p| near(p.delay.secs, -2.4) && !ids(&p.timing).contains(&"match-stop")).await;
        let now = s.now().timing;
        assert_eq!((ids(&now), now.percent.as_str()), (vec!["match-audio", "match-track", "earlier", "later", "by-hand", "original"], ""));
        assert_eq!((now.rows[1].name.as_str(), now.value.as_str()), ("Match to \"English\"", s.now().delay.text.as_str()));
        assert!(now.note.starts_with("Subtitles moved by 2."), "{now:?}");
        assert!(!s.fake.seen().iter().any(|r| r.path.contains("/Audio/")), "the track was enough");

        s.player.undo_match();
        s.until("as it was", |p| p.delay.secs == 0.0 && p.timing.note.is_empty()).await;
        assert_eq!(ids(&s.now().timing).last(), Some(&"by-hand"), "nothing to take back");

        // By hand it is asked for again. With the rows open the answer is under them.
        s.player.around(Around { timing: true, ..Default::default() });
        s.player.timing_chosen("match-track".into());
        moved(s, "the match by hand").await;
        s.events.lock().unwrap().clear();
        s.player.timing_chosen("match-track".into());
        s.until("in time", |p| p.timing.note == "The subtitles are already in time").await;
        assert!(!s.events.lock().unwrap().iter().any(|e| matches!(e, PlayerEvent::Say(_) | PlayerEvent::SubtitlesMoved { .. })), "it is said once");
        s.player.around(Around::default());
        s.player.timing_chosen("match-track".into());
        s.event("a message", |e| *e == PlayerEvent::Say("The subtitles are already in time".into())).await;

        // The keys of the rows.
        let before = s.now().delay.secs;
        s.player.timing_chosen("later".into());
        s.until("a step", |p| (p.delay.secs - before - 0.1).abs() < 1e-6 && p.timing.note.is_empty()).await;
        s.player.timing_chosen("by-hand".into());
        s.until("the bar", |p| p.delay.open).await;
        s.player.timing_chosen("original".into());
        s.until("its own times", |p| p.delay.secs == 0.0 && p.timing.value == "0 s").await;
    });
}

#[test]
fn the_sound_decides_when_there_is_no_track() {
    tell(async |s| {
        let film = plays(s, false).await;
        // (Slow enough to be seen.)
        s.fake.rule(Rule { path: "/Audio/".into(), answer: Answer::Normal, delay: std::time::Duration::from_millis(600), ..Default::default() });
        add(s, "early.srt", &file(|t| t - 1.5));
        s.until("that it checks", |p| p.timing.value == "Checking…" && p.timing.percent.ends_with(" %")).await;
        let now = s.now().timing;
        assert_eq!((ids(&now), now.note.as_str()), (vec!["match-stop", "earlier", "later", "by-hand"], "Checking the timing…"));
        moved(s, "the match").await;
        s.until("its offset", |p| near(p.delay.secs, 1.5)).await;
        assert!(s.fake.seen().iter().filter(|r| r.path.contains("/Audio/")).all(|r| !r.query.contains("ApiKey") && !r.query.contains("api_key") && r.query.contains("deviceId=t-timing")));
        let left = std::fs::read_dir(s.folder.0.join("cache/listen")).unwrap().count();
        assert_eq!(left, 0, "nothing of the sound stays");

        // The offset is there the next time, and it is not compared again.
        s.player.stop();
        s.until("nothing", |p| p.playing.is_none() && p.timing.rows.is_empty()).await;
        let asked = s.fake.seen().iter().filter(|r| r.path.contains("/Audio/")).count();
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.until("the offset of last time", |p| near(p.delay.secs, 1.5)).await;
        assert_eq!(s.fake.seen().iter().filter(|r| r.path.contains("/Audio/")).count(), asked);
    });
}

#[test]
fn a_match_that_ends_without_an_answer() {
    tell(async |s| {
        plays(s, false).await;
        // Stopped: it waits for the sound for ever.
        s.fake.rule(Rule { path: "/Audio/".into(), answer: Answer::Never, times: Some(1), ..Default::default() });
        add(s, "early.srt", &file(|t| t + 1.5));
        s.until("that it checks", |p| p.timing.rows.first().is_some_and(|r| r.id == "match-stop")).await;
        let looks = s.player.finder();
        looks.toggle();
        let mut state = looks.watch();
        state.wait_for(|f| f.rows.iter().any(|r| r.detail == "Checking the timing…")).await.unwrap();
        s.player.timing_chosen("match-stop".into());
        s.until("that it does not", |p| p.timing.value == "0 s" && p.timing.note.is_empty()).await;
        state.wait_for(|f| f.rows.iter().any(|r| r.detail == "SRT · file")).await.unwrap();

        // No sound from the server: said only when the user asked.
        s.fake.rule(Rule { path: "/Audio/".into(), answer: Answer::Status(500), ..Default::default() });
        s.player.timing_chosen("match-audio".into());
        s.event("why not", |e| matches!(e, PlayerEvent::Say(t) if t.starts_with("The server couldn't provide the audio"))).await;
        state.wait_for(|f| f.rows.iter().any(|r| r.detail == "Timing not checked")).await.unwrap();
        assert_eq!(s.now().delay.secs, 0.0);

        // Not by itself with the setting off.
        s.settings.set("subtitles", "match_timing", json!(false));
        s.events.lock().unwrap().clear();
        let before = s.fake.seen().len();
        add(s, "other.srt", &file(|t| t + 1.7));
        s.event("the new one", |e| matches!(e, PlayerEvent::Flash { icon: "subtitles", .. })).await;
        s.until("it is on", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index == BASE + 2)).await;
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        assert!(!s.fake.seen()[before..].iter().any(|r| r.path.contains("/Audio/")));
        assert_eq!(s.now().timing.value, "0 s");
    });
}

/// Made for a video that runs faster and had a scene less.
#[test]
fn times_that_need_more_than_a_shift() {
    tell(async |s| {
        plays(s, true).await;
        let middle = speech()[22].0 - 0.05;
        let cut = |t: f64| if t < middle { t } else { t + 9.0 };
        add(s, "cut.srt", &file(cut));
        assert_eq!(moved(s, "the parts").await, "Subtitles moved in 2 parts");
        s.until("that it is fitted", |p| p.timing.value == "Fitted" && p.delay.secs == 0.0).await;
        assert_eq!(ids(&s.now().timing).last(), Some(&"original"));
        let loaded = async || s.player.ask("track-list/count").await.as_i64().unwrap_or(0);
        let tracks = loaded().await;
        s.player.undo_match();
        s.until("its own times", |p| p.timing.value == "0 s").await;
        assert_eq!(loaded().await, tracks, "one file took the place of the other");
    });
}

/// A track of the video itself is not changed: a corrected copy takes its place.
#[test]
fn a_track_of_the_server_gets_a_copy() {
    tell(async |s| {
        let film = plays(s, true).await;
        let id = film.id.clone().unwrap();
        let middle = speech()[22].0 - 0.05;
        s.fake.set_speech(&id, speech());
        s.fake.track(&id, Track { index: 3, language: "eng", format: "srt", file: file(|t| if t < middle { t } else { t + 9.0 }).into_bytes() });
        s.player.set_subtitle(3);
        s.until("the track", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index == 3)).await;
        s.player.timing_chosen("match-audio".into());
        assert_eq!(moved(s, "the parts").await, "Subtitles moved in 2 parts");
        s.until("the copy", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index > BASE)).await;
        s.until("how it ended", |p| p.timing.note == "Subtitles moved in 2 parts").await;
        s.player.undo_match();
        s.until("the track again", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index == 3) && p.tracks.subtitles.iter().all(|t| t.index < BASE)).await;
    });
}
