//! A subtitle file the user added, while a video plays. What the store answers is set by the story.

use std::path::PathBuf;

use fake_server::film::{Film, How};
use fake_server::{Answer, Rule};
use jellyfin_api::models::{BaseItemDto, MediaStream, MediaStreamType, PlayMethod, SubtitleDeliveryMethod};
use media_rules::tracks::{OWN_BASE, OwnChoice};
use serde_json::{Value, json};

use super::{Stage, item, tell};
use crate::video::core::TrackKind;
use crate::video::manager::*;
use crate::video::stage::pause;

#[test]
fn an_added_subtitle_file() {
    tell(direct);
}

#[test]
fn an_added_subtitle_file_after_a_burned_in_track() {
    tell(burned);
}

#[test]
fn an_added_subtitle_file_and_another_version() {
    tell(version);
}

const OWN: i32 = OWN_BASE + 17;

fn file(story: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("essefin-own-track-{story}-{}.srt", std::process::id()));
    std::fs::write(&path, "1\n00:00:00,000 --> 00:00:50,000\nadded line\n").unwrap();
    path
}

fn own_stream(path: &std::path::Path) -> MediaStream {
    let path = path.to_string_lossy().into_owned();
    MediaStream {
        index: Some(OWN),
        r#type: Some(MediaStreamType::Subtitle),
        codec: Some("subrip".into()),
        language: Some("jpn".into()),
        is_external: Some(true),
        delivery_method: Some(SubtitleDeliveryMethod::External),
        delivery_url: Some(path.clone()),
        path: Some(path),
        ..Default::default()
    }
}

/// The item with the streams its page knows.
fn known(n: u32) -> BaseItemDto {
    let sub = |i, lang: &str| MediaStream { index: Some(i), r#type: Some(MediaStreamType::Subtitle), language: Some(lang.into()), codec: Some("srt".into()), ..Default::default() };
    let source = jellyfin_api::models::MediaSourceInfo { id: Some(format!("{n:032x}")), media_streams: Some(vec![sub(3, "eng")]), ..Default::default() };
    BaseItemDto { media_sources: Some(vec![source]), ..item(n, 60) }
}

fn bodies(s: &Stage, path: &str) -> Vec<Value> {
    s.fake.seen().iter().filter(|r| r.path.ends_with(path)).map(|r| serde_json::from_str(&r.body).unwrap_or_default()).collect()
}

/// The subtitle index of every negotiation so far.
fn asked(s: &Stage) -> Vec<Option<i64>> {
    bodies(s, "/PlaybackInfo").iter().map(|b| b["SubtitleStreamIndex"].as_i64()).collect()
}

/// Every "…Index" in a JSON text.
fn indexes(v: &Value, out: &mut Vec<i64>) {
    match v {
        Value::Object(o) => {
            for (k, v) in o {
                if k.ends_with("Index") {
                    out.extend(v.as_i64());
                }
                indexes(v, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| indexes(v, out)),
        _ => {}
    }
}

/// The important one: the server never hears of an added file.
fn nothing_told(s: &Stage) {
    let mut found = 0;
    for r in s.fake.seen() {
        assert!(!r.query.contains(&OWN.to_string()) && !r.path.contains(&OWN.to_string()), "{} {}?{}", r.method, r.path, r.query);
        let mut all = Vec::new();
        indexes(&serde_json::from_str(&r.body).unwrap_or_default(), &mut all);
        assert!(all.iter().all(|i| *i < OWN_BASE as i64), "{} {}: {}", r.method, r.path, r.body);
        found += all.len();
    }
    assert!(found > 0, "no index was looked at");
}

/// mpv shows the added file.
fn shown(s: &Stage) -> bool {
    s.pm.core().tracks().iter().any(|t| t.kind == TrackKind::Sub && t.selected && t.external_filename.as_deref().is_some_and(|f| f.contains("essefin-own-track")))
}

fn sub_index(s: &Stage) -> Option<i32> {
    s.pm.now_playing().and_then(|n| n.subtitle_index)
}

/// It is on from the start, over a failure, a restarted stream and Off; the next item is as ever.
async fn direct(s: &Stage) {
    let path = file("direct");
    let film = Film::new(60);
    s.film(900, &film.url);
    s.film(901, &film.url);
    s.own.borrow_mut().streams = vec![(900, own_stream(&path))];
    s.own.borrow_mut().choice = Some((900, None, OwnChoice::On(OWN)));
    film.answers(How::Refused);
    s.pm.play(vec![known(900), known(901)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the failure", |s| s.pm.last_failure().is_some()).await;
    let f = s.pm.last_failure().unwrap();
    assert_eq!(f.subtitle, Some(OWN));
    film.answers(How::Fine);
    s.pm.try_again(f);
    s.until("the film", |s| s.position() > 0.5).await;
    assert_eq!(sub_index(s), Some(OWN));
    s.until("the added track", shown).await;
    assert_eq!(asked(s), [Some(-1), Some(-1)]);
    assert!(!s.pm.started_with_picked_subtitle(), "the app chose it");

    // Another quality.
    let audio = s.pm.now_playing().unwrap().audio_index;
    s.pm.change_stream(audio, Some(OWN));
    s.until("the new stream", |s| asked(s).len() == 3 && s.pm.started_by_stream_change() && s.position() > 0.5).await;
    assert_eq!((sub_index(s), asked(s)[2]), (Some(OWN), Some(-1)));
    s.until("the added track again", shown).await;

    // Off and on, by the player alone.
    s.pm.set_subtitle_stream_index(-1);
    s.until("off", |s| !shown(s)).await;
    s.pm.set_subtitle_stream_index(OWN);
    s.until("on", shown).await;
    assert_eq!(asked(s).len(), 3);

    // Other times for it, back to the file and to a new copy at once, twice.
    let fit = path.with_extension("fit.srt");
    std::fs::copy(&path, &fit).unwrap();
    let fitted = || MediaStream { delivery_url: Some(fit.to_string_lossy().into_owned()), ..own_stream(&path) };
    for _ in 0..2 {
        s.pm.swap_stream(own_stream(&path), false);
        s.pm.swap_stream(fitted(), false);
        s.until("the corrected copy", |s| {
            let subs = s.pm.core().tracks().into_iter().filter(|t| t.kind == TrackKind::Sub && t.external_filename.as_deref().is_some_and(|f| f.contains("essefin-own-track")));
            let subs: Vec<_> = subs.map(|t| (t.selected, t.external_filename.is_some_and(|f| f.ends_with(".fit.srt")))).collect();
            subs == [(true, true)]
        })
        .await;
    }
    s.pm.swap_stream(own_stream(&path), false);
    s.until("the file itself", shown).await;
    let _ = std::fs::remove_file(fit);

    // A second line, by its number in this video.
    let mpv = s.pm.core().mpv().clone();
    let sid = mpv.get_i64("sid").unwrap();
    mpv.set_property_string("sid", "no").unwrap();
    mpv.set_property("secondary-sid", sid).unwrap();

    // The tracks of the next item have nothing to do with it.
    s.pm.next_track();
    s.until("the next item", |s| s.pm.now_playing().is_some_and(|n| n.item.id == item(901, 60).id) && s.position() > 0.2).await;
    assert_eq!(sub_index(s), Some(-1), "the server's default");
    assert_eq!(asked(s)[3], None);
    assert_eq!(mpv.get_string("options/secondary-sid").unwrap(), "no", "nor has the second line");
    // Back: it is on again.
    s.pm.play_index(0, 0);
    s.until("the first item", |s| s.pm.now_playing().is_some_and(|n| n.item.id == item(900, 60).id) && s.position() > 0.2).await;
    assert_eq!(sub_index(s), Some(OWN));
    s.pm.stop();
    s.until("the end", |s| s.count(|e| matches!(e, PlaybackEvent::Stopped { next: false })) == 1).await;
    pause(500).await;
    for path in ["/Sessions/Playing", "/Sessions/Playing/Progress", "/Sessions/Playing/Stopped"] {
        assert!(!bodies(s, path).is_empty(), "{path}");
    }
    nothing_told(s);
    let _ = std::fs::remove_file(path);
}

/// From a burned-in track: one new stream without subtitles, then the player shows the file. With
/// "always burn in", too.
async fn burned(s: &Stage) {
    let path = file("burned");
    let url = Film::new(60).url;
    s.settings.borrow_mut().always_burn_in = true;
    s.own.borrow_mut().streams = vec![(900, own_stream(&path))];
    let source = json!({
        "Id": format!("{:032x}", 900), "Protocol": "File", "Container": "mkv", "Name": "Film", "RunTimeTicks": 600_000_000,
        "SupportsDirectPlay": false, "SupportsDirectStream": false, "SupportsTranscoding": true, "TranscodingUrl": url,
        "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": 4,
        "MediaStreams": [
            { "Index": 0, "Type": "Video", "Codec": "rawvideo" },
            { "Index": 1, "Type": "Audio", "Codec": "aac", "IsDefault": true },
            { "Index": 3, "Type": "Subtitle", "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/x.srt", "IsExternal": true },
            { "Index": 4, "Type": "Subtitle", "Codec": "pgssub", "DeliveryMethod": "Encode" }
        ]
    });
    s.info(900, Answer::Json(json!({ "MediaSources": [source], "PlaySessionId": "s" })), None);
    let session = json!([{ "Id": "x", "TranscodingInfo": { "IsVideoDirect": false } }]);
    s.fake.rule(Rule { method: "GET", path: "/Sessions".into(), answer: Answer::Json(session), ..Default::default() });
    let burned_in = |s: &Stage| {
        let n = s.pm.now_playing().unwrap();
        let of = |i| n.source.media_streams.iter().flatten().find(|x| x.index == Some(i)).and_then(|x| x.delivery_method.clone());
        assert_eq!(n.stream.play_method, PlayMethod::Transcode);
        (of(3) == Some(SubtitleDeliveryMethod::Encode), of(OWN) == Some(SubtitleDeliveryMethod::Encode))
    };
    s.pm.play(vec![known(900)], PlayOptions { subtitle_stream_index: Some(4), fullscreen: true, ..Default::default() });
    s.until("the film", |s| s.position() > 0.5).await;
    s.until("everything burned in", |s| burned_in(s).0).await;
    assert_eq!(burned_in(s), (true, false), "the added file is the player's");
    assert!(s.pm.started_with_picked_subtitle());

    s.pm.set_subtitle_stream_index(OWN);
    s.until("the new stream", |s| asked(s).len() == 2 && s.pm.started_by_stream_change()).await;
    s.until("the added track", shown).await;
    assert_eq!((asked(s), sub_index(s)), (vec![Some(4), Some(-1)], Some(OWN)));
    assert!(s.pm.started_with_picked_subtitle(), "another stream of the same start");
    s.until("everything burned in", |s| burned_in(s).0).await;
    // Off and on needs no other stream.
    s.pm.set_subtitle_stream_index(-1);
    s.until("off", |s| !shown(s)).await;
    s.pm.set_subtitle_stream_index(OWN);
    s.until("on", shown).await;
    pause(300).await;
    assert_eq!(asked(s).len(), 2);
    s.pm.stop();
    s.until("the end", |s| s.stopped() == 1).await;
    pause(300).await;
    nothing_told(s);
    let _ = std::fs::remove_file(path);
}

/// The server answers with another version than the one the file was added to; and a file added
/// while the item plays.
async fn version(s: &Stage) {
    let path = file("version");
    let url = Film::new(60).url;
    s.film(900, &url);
    s.own.borrow_mut().streams = vec![(900, own_stream(&path))];
    // On for the version nobody has named yet, not for the one that comes.
    s.own.borrow_mut().choice = Some((900, Some(format!("{:032x}", 900)), OwnChoice::On(OWN)));
    s.pm.play(vec![item(900, 60)], PlayOptions { fullscreen: true, ..Default::default() });
    s.until("the film", |s| s.position() > 0.2).await;
    assert_eq!((asked(s), sub_index(s)), (vec![Some(-1), None], Some(-1)));
    assert_eq!(bodies(s, "/PlaybackInfo")[1]["MediaSourceId"], format!("{:032x}", 900));
    let has = |s: &Stage| s.pm.tracks_of(MediaStreamType::Subtitle).iter().filter(|x| x.index == Some(OWN)).count();
    assert_eq!(has(s), 1, "it is offered");

    s.pm.remove_stream(OWN);
    assert_eq!(has(s), 0);
    s.pm.add_stream(own_stream(&path));
    s.pm.add_stream(own_stream(&path));
    assert_eq!(has(s), 1);
    s.pm.set_subtitle_stream_index(OWN);
    s.until("the added track", shown).await;

    // The same with corrected times is another file, and for the drawn lines another track.
    let ids = |s: &Stage| s.pm.core().tracks().into_iter().filter(|t| t.external).map(|t| (t.id, t.external_filename.unwrap_or_default(), t.selected)).collect::<Vec<_>>();
    let before = ids(s);
    let fit = path.with_extension("fit.srt");
    std::fs::write(&fit, "1\n00:00:01,000 --> 00:00:51,000\nadded line\n").unwrap();
    s.pm.swap_stream(MediaStream { delivery_url: Some(fit.to_string_lossy().into_owned()), ..own_stream(&path) }, false);
    s.until("the corrected file", |s| ids(s).iter().any(|t| t.1.contains(".fit.") && t.2)).await;
    s.until("the end of the first", |s| ids(s).len() == 1).await;
    assert_ne!(ids(s)[0].0, before[0].0);
    assert_eq!((has(s), sub_index(s)), (1, Some(OWN)));
    s.pm.swap_stream(own_stream(&path), false);
    s.until("the file itself", |s| ids(s).len() == 1 && ids(s)[0].1 == before[0].1 && ids(s)[0].2).await;
    let _ = std::fs::remove_file(fit);
    s.pm.core().remove_external_sub(&path.to_string_lossy());
    s.until("its end", |s| !s.pm.core().tracks().iter().any(|t| t.external)).await;
    s.pm.stop();
    s.until("the end", |s| s.stopped() == 1).await;
    pause(300).await;
    nothing_told(s);
    let _ = std::fs::remove_file(path);
}
