//! The memory per show at the start of an item.

use fake_server::Answer;
use fake_server::film::Film;
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaSourceInfo, MediaStream, MediaStreamType, UserItemDataDto};
use media_rules::show::{Change, TrackChoice, describe};
use media_rules::tracks::OwnChoice;
use serde_json::{Value, json};

use super::{Stage, item, tell};
use crate::video::manager::*;
use crate::video::show_memory::tests::key_of;
use crate::video::stage::pause;

#[test]
fn the_tracks_of_a_show() {
    tell(paths);
}

#[test]
fn the_tracks_of_the_item_before() {
    tell(carried);
}

#[test]
fn a_subtitle_that_cannot_be_loaded() {
    tell(subtitle_failed);
}

#[test]
fn the_speed_of_a_show() {
    tell(speed);
}

fn stream(kind: MediaStreamType, index: i32, lang: &str) -> MediaStream {
    let codec = if kind == MediaStreamType::Audio { "aac" } else { "srt" };
    MediaStream { index: Some(index), r#type: Some(kind), language: Some(lang.into()), codec: Some(codec.into()), ..Default::default() }
}

/// (audio, audio, subtitle, subtitle), by language.
fn tracks(langs: [&str; 4]) -> Vec<MediaStream> {
    use MediaStreamType::{Audio, Subtitle};
    [Audio, Audio, Subtitle, Subtitle].into_iter().zip(langs).zip(1..).map(|((k, l), i)| stream(k, i, l)).collect()
}

const FIRST: [&str; 4] = ["jpn", "eng", "eng", "jpn"];
const OTHER: [&str; 4] = ["eng", "jpn", "jpn", "eng"];

fn episode(n: u32, series: u32, langs: Option<[&str; 4]>) -> BaseItemDto {
    let source = |l| MediaSourceInfo { id: Some(format!("{n:032x}")), media_streams: Some(tracks(l)), ..Default::default() };
    BaseItemDto {
        r#type: Some(BaseItemKind::Episode),
        series_id: Some(format!("{series:032x}")),
        user_data: Some(UserItemDataDto::default()),
        media_sources: langs.map(|l| vec![source(l)]),
        ..item(n, 60)
    }
}

/// The server's answer for an item with these tracks.
fn serve(s: &Stage, n: u32, url: &str, langs: [&str; 4]) {
    let streams: Vec<Value> = tracks(langs)
        .iter()
        .map(|t| json!({ "Index": t.index, "Type": if t.codec.as_deref() == Some("aac") { "Audio" } else { "Subtitle" }, "Codec": t.codec, "Language": t.language }))
        .collect();
    let source = json!({
        "Id": format!("{n:032x}"), "Protocol": "Http", "IsRemote": true, "Path": url, "Container": "y4m", "Name": "Film",
        "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true, "RunTimeTicks": 600_000_000,
        "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": -1, "MediaStreams": streams
    });
    s.info(n, Answer::Json(json!({ "MediaSources": [source], "PlaySessionId": "s" })), None);
}

/// (audio, subtitle) of every negotiation so far.
fn asked(s: &Stage) -> Vec<(Option<i64>, Option<i64>)> {
    let bodies = s.fake.seen().into_iter().filter(|r| r.path.ends_with("/PlaybackInfo")).map(|r| serde_json::from_str::<Value>(&r.body).unwrap_or_default());
    bodies.map(|b| (b["AudioStreamIndex"].as_i64(), b["SubtitleStreamIndex"].as_i64())).collect()
}

/// One episode alone, as from its page: the app asks the series for those after it.
fn play_one(s: &Stage, e: BaseItemDto, options: PlayOptions) {
    let path = format!("/Shows/{}/Episodes", e.series_id.clone().unwrap_or_default());
    s.fake.rule(fake_server::Rule { path, answer: Answer::Json(json!({ "Items": [&e], "TotalRecordCount": 1 })), ..Default::default() });
    s.pm.play(vec![e], options);
}

async fn plays(s: &Stage, n: u32) {
    s.until("the episode", |s| s.pm.now_playing().is_some_and(|p| p.item.id == item(n, 60).id) && s.position() > 0.2).await;
}

async fn stop(s: &Stage) {
    let before = s.stopped();
    s.pm.stop();
    s.until("the end", |s| s.stopped() > before).await;
}

fn choose(s: &Stage, of: &BaseItemDto, change: Change) {
    s.shows.borrow().record(key_of(of), "Show", change, None, std::time::Instant::now());
}

fn full() -> PlayOptions {
    PlayOptions { fullscreen: true, ..Default::default() }
}

/// Japanese tracks chosen in the first episode are asked for in the others, where they stand
/// elsewhere: after a restart of the app, for a card without tracks, as the next one, after an
/// intro, from a download.
async fn paths(s: &Stage) {
    let url = Film::new(60).url;
    for (n, l) in [(900, FIRST), (901, OTHER), (902, OTHER), (903, FIRST), (950, FIRST)] {
        serve(s, n, &url, l);
    }
    let all = tracks(FIRST);
    choose(s, &episode(900, 7, None), Change::Audio(TrackChoice::Track(describe(&all[0], &all))));
    choose(s, &episode(900, 7, None), Change::Subtitle(TrackChoice::Track(describe(&all[3], &all))));
    // The episode ends and the app is closed.
    s.shows.borrow().flush();
    s.reopen_shows();

    // From its page, or a list that names the tracks: the first question has the right ones.
    s.pm.play(vec![episode(901, 7, Some(OTHER)), episode(903, 7, Some(FIRST))], full());
    plays(s, 901).await;
    assert_eq!(asked(s), [(Some(2), Some(3))]);
    let n = s.pm.now_playing().unwrap();
    assert_eq!((n.audio_index, n.subtitle_index), (Some(2), Some(3)));
    // The next one, in the first order.
    s.pm.next_track();
    plays(s, 903).await;
    assert_eq!(asked(s)[1..], [(Some(1), Some(4))]);
    stop(s).await;

    // A card without tracks: the server names them first, and one more question follows.
    play_one(s, episode(902, 7, None), full());
    plays(s, 902).await;
    assert_eq!(asked(s)[2..], [(None, None), (Some(2), Some(3))]);
    stop(s).await;

    // A pick on the page, or by a remote control, wins.
    play_one(s, episode(901, 7, Some(OTHER)), PlayOptions { audio_stream_index: Some(1), subtitle_stream_index: Some(-1), ..full() });
    plays(s, 901).await;
    assert_eq!(asked(s)[4..], [(Some(1), Some(-1))]);
    stop(s).await;

    // An added file of the episode comes first; when it was left, the track of the show.
    s.own.borrow_mut().choice = Some((901, None, OwnChoice::Left));
    choose(s, &episode(900, 7, None), Change::Subtitle(TrackChoice::Added { lang: "jpn".into() }));
    play_one(s, episode(901, 7, Some(OTHER)), full());
    plays(s, 901).await;
    assert_eq!(asked(s)[5..], [(Some(2), Some(3))]);
    stop(s).await;

    // Intros say nothing of the episode, and it starts as remembered.
    s.settings.borrow_mut().enable_cinema_mode = true;
    s.fake.rule(fake_server::Rule {
        path: format!("/Items/{:032x}/Intros", 901),
        answer: Answer::Json(json!({ "Items": [{ "Id": format!("{:032x}", 950), "Type": "Movie", "MediaType": "Video", "Name": "Intro", "RunTimeTicks": 600_000_000 }], "TotalRecordCount": 1 })),
        ..Default::default()
    });
    play_one(s, episode(901, 7, Some(OTHER)), full());
    plays(s, 950).await;
    // (The episode is asked for together with its intros.)
    assert_eq!(asked(s)[6..], [(Some(2), Some(3)), (None, None)]);
    s.pm.next_track();
    plays(s, 901).await;
    assert_eq!(asked(s)[8..], [(Some(2), Some(3))]);
    stop(s).await;
}

/// Tracks picked on the page and the version go on with the next episode, by itself at the end as
/// with Next, although nothing is remembered for the show.
async fn carried(s: &Stage) {
    let short = Film::new(3).url;
    let long = Film::new(60).url;
    serve(s, 900, &short, FIRST);
    // Two versions: the second one has the tracks in the other order.
    let versions = |n: u32, url: &str, langs: [[&str; 4]; 2]| {
        let one = |i: u32, name: &str, l: [&str; 4]| MediaSourceInfo { id: Some(format!("{:032x}", n + i)), name: Some(name.into()), media_streams: Some(tracks(l)), ..Default::default() };
        let sources = vec![one(0, "1080p", langs[0]), one(10, "4K", langs[1])];
        // The server answers with the version that was asked for.
        let mut served = serde_json::to_value(&sources[1]).unwrap();
        for (k, x) in json!({ "Protocol": "Http", "IsRemote": true, "Path": url, "Container": "y4m", "SupportsDirectPlay": true, "RunTimeTicks": 600_000_000 }).as_object().unwrap() {
            served[k] = x.clone();
        }
        s.info(n, Answer::Json(json!({ "MediaSources": [served], "PlaySessionId": "s" })), None);
        BaseItemDto { media_sources: Some(sources), ..episode(n, 7, None) }
    };
    {
        let mut set = s.settings.borrow_mut();
        (set.remember_audio, set.remember_subtitles) = (true, true);
    }
    serve(s, 901, &long, OTHER);
    let brief = |e: BaseItemDto| BaseItemDto { run_time_ticks: Some(30_000_000), ..e };
    let picked = || PlayOptions { audio_stream_index: Some(2), subtitle_stream_index: Some(4), ..full() };
    s.pm.play(vec![brief(episode(900, 7, Some(FIRST))), episode(901, 7, Some(OTHER))], picked());
    plays(s, 901).await;
    assert_eq!(asked(s), [(Some(2), Some(4)), (Some(1), Some(3))], "English sound, Japanese subtitles");
    stop(s).await;

    let (a, b) = (versions(902, &short, [OTHER, FIRST]), versions(903, &long, [FIRST, OTHER]));
    s.pm.play(vec![brief(a), b], PlayOptions { media_source_id: Some(format!("{:032x}", 912)), ..picked() });
    plays(s, 903).await;
    let last = s.fake.seen().into_iter().rfind(|r| r.path.ends_with("/PlaybackInfo")).unwrap();
    let last: Value = serde_json::from_str(&last.body).unwrap();
    assert_eq!(last["MediaSourceId"].as_str(), Some(format!("{:032x}", 913).as_str()), "the 4K version again");
    let n = s.pm.now_playing().unwrap();
    assert_eq!((n.source.name.as_deref(), n.audio_index, n.subtitle_index), (Some("4K"), Some(1), Some(3)));
    stop(s).await;
}

/// The subtitle file cannot be loaded: it is off in the player, but the server hears of the choice, and
/// another quality and the next episode ask for it again. Off by the user is off.
async fn subtitle_failed(s: &Stage) {
    let url = Film::new(60).url;
    serve(s, 900, &url, FIRST);
    serve(s, 901, &url, OTHER);
    s.settings.borrow_mut().remember_subtitles = true;
    // What the reports since the last look said.
    let said = std::cell::Cell::new(0);
    let told = |s: &Stage| {
        let all: Vec<_> = s.fake.seen().into_iter().filter(|r| r.path.starts_with("/Sessions/Playing") && !r.path.ends_with("/Stopped")).collect();
        let from = said.replace(all.len());
        let mut v: Vec<Option<i64>> = all[from..].iter().map(|r| serde_json::from_str::<Value>(&r.body).unwrap_or_default()["SubtitleStreamIndex"].as_i64()).collect();
        v.dedup();
        v
    };
    s.pm.play(vec![episode(900, 7, Some(FIRST)), episode(901, 7, Some(OTHER))], PlayOptions { subtitle_stream_index: Some(4), ..full() });
    plays(s, 900).await;
    s.pm.subtitle_failed();
    let n = s.pm.now_playing().unwrap();
    assert_eq!((n.subtitle_index, n.chosen_subtitle()), (Some(-1), Some(4)));
    s.pm.report_progress("pause", false);
    pause(500).await;
    assert_eq!(told(s), [Some(4)]);
    // A second answer of the player changes nothing.
    s.pm.subtitle_failed();
    assert_eq!(s.pm.now_playing().unwrap().chosen_subtitle(), Some(4));

    s.pm.change_stream(n.audio_index, n.chosen_subtitle());
    s.until("the new stream", |s| asked(s).len() == 2 && s.pm.started_by_stream_change() && s.position() > 0.2).await;
    assert_eq!((asked(s)[1].1, s.pm.now_playing().unwrap().subtitle_index), (Some(4), Some(4)));
    s.pm.subtitle_failed();
    s.pm.next_track();
    plays(s, 901).await;
    assert_eq!(asked(s)[2].1, Some(3), "Japanese again");
    pause(300).await;
    assert!(!told(s).contains(&Some(-1)));

    s.pm.subtitle_failed();
    s.pm.set_subtitle_stream_index(-1);
    pause(500).await;
    assert_eq!((told(s).last(), s.pm.now_playing().unwrap().chosen_subtitle()), (Some(&Some(-1)), Some(-1)));
    stop(s).await;
}

/// Show A at 1.5x; a film and show B start at their own speed.
async fn speed(s: &Stage) {
    let url = Film::new(60).url;
    for n in [900, 901, 902, 903] {
        serve(s, n, &url, FIRST);
    }
    let a = episode(900, 7, Some(FIRST));
    s.pm.play(vec![a.clone(), item(901, 60), episode(902, 8, Some(FIRST)), episode(903, 7, Some(FIRST))], full());
    plays(s, 900).await;
    choose(s, &a, Change::Speed(1.5));
    s.pm.set_show_rate(1.5);
    let rate = |s: &Stage| s.pm.now_playing().map_or(0.0, |n| n.rate);
    s.until("1.5x", |s| rate(s) == 1.5).await;
    for (n, want) in [(901, 1.0), (902, 1.0), (903, 1.5)] {
        s.pm.next_track();
        plays(s, n).await;
        assert_eq!((n, rate(s)), (n, want));
        assert_eq!(s.pm.core().mpv().get_f64("speed").ok(), Some(want));
    }
    // A speed for all: a show with one of its own keeps it.
    s.pm.set_playback_rate(1.25);
    s.pm.play_index(1, 0);
    plays(s, 901).await;
    assert_eq!(rate(s), 1.25);
    s.pm.play_index(0, 0);
    plays(s, 900).await;
    assert_eq!(rate(s), 1.5);
    stop(s).await;
}
