//! The player as a program uses it, against the pretend server and a real mpv. Never a sound and
//! never a window: `ao=null`, and `vo=null` or an OpenGL context without a window. Without libmpv
//! nothing is told.

mod config;
#[cfg(target_os = "linux")]
mod drawing;
mod endings;
mod finder;
#[cfg(target_os = "linux")]
mod gl;
mod group_clicks;
mod info;
mod lines;
mod look;
mod matching;
mod memory;
mod queueing;
mod quick;
mod settings;
mod stage;
mod together;
mod wishes;

use std::time::{Duration, Instant};

use essefin_engine::jellyfin::live::News;
use essefin_engine::video::player::keys::PlayerKey;
use essefin_engine::video::player::{Around, Asks, Frame, FrameTarget, Menu, PlayOptions, Player, PlayerEvent, PlayerState, SkipOffer, Wants};
use essefin_engine::video::queue::RepeatMode;
use essefin_engine::video::user_mpv::forward::Key;
use essefin_engine::video::user_mpv::keys::KeyMods;
use fake_server::film::{Film, How};
use fake_server::{Rule, TOKEN, USER_ID};
use jellyfin_api::models::{BaseItemDto, PlayMethod};
use serde_json::json;
use tokio::time::sleep;

use stage::{Folder, Stage, options, tell, tell_with};

#[test]
fn a_film_from_the_click_to_its_end() {
    tell(async |s| {
        // (Slow enough to see what is there until the server answers.)
        s.delay.set(Duration::from_millis(300));
        let (film, _file) = s.film(1, 2);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the player at once", |p| p.open && p.cover.as_ref().is_some_and(|c| c.item == film.id)).await;
        s.plays(&film).await;
        let now = s.now();
        let playing = now.playing.unwrap();
        assert_eq!((playing.title.as_str(), playing.name.as_str(), &playing.details), ("Film 1 (2020)", "Film 1", &vec!["2020".to_owned()]));
        assert_eq!((playing.method.clone(), playing.video, playing.can_seek, playing.can_reset), (Some(PlayMethod::DirectPlay), true, true, true));
        assert_eq!((now.queue.current, now.queue.items.len(), now.queue.next), (Some(0), 1, false));
        assert!((now.frame_rate - 23.976).abs() < 0.001);
        assert!(s.position.borrow().ends_at.starts_with("Ends at "), "{:?}", s.position.borrow());

        s.until("the end", |p| !p.open && p.playing.is_none()).await;
        let closed = s.event("the way out", |e| matches!(e, PlayerEvent::Closed { .. })).await;
        let PlayerEvent::Closed { played, last } = closed else { unreachable!() };
        assert_eq!((played, last.is_some()), (vec![film.id.clone().unwrap()], true));
        s.event("what is out of date", |e| *e == PlayerEvent::Stopped { stale: vec![film.id.clone().unwrap()] }).await;
        let [start, stop] = ["/Sessions/Playing", "/Sessions/Playing/Stopped"].map(|p| s.told(p));
        assert_eq!((start.len(), start[0]["ItemId"].as_str()), (1, film.id.as_deref()));
        assert_eq!(stop.len(), 1);
    });
}

#[test]
fn the_controls_do_what_they_say() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;

        s.player.play_pause(true);
        s.until("the pause", |p| p.paused).await;
        s.event("its sign", |e| matches!(e, PlayerEvent::Flash { icon: "pause", .. })).await;

        // The place shows at once, before mpv is there.
        s.player.seek(40.0);
        s.until("the place", |_| (s.at() - 40.0).abs() < 0.01).await;
        s.until("mpv there", |_| !s.position.borrow().seeking && (s.at() - 40.0).abs() < 0.2).await;
        assert_eq!((s.position.borrow().time.as_str(), s.position.borrow().whole.as_str()), ("0:40", "1:00"));

        // Skips by key add up, with the lengths of the user.
        s.player.choose("skipback/5000".into());
        s.until("the new length", |p| p.skip_lengths.0 == 5.0).await;
        s.player.skip(-1);
        s.player.skip(-1);
        s.event("ten seconds in all", |e| matches!(e, PlayerEvent::Skipped { back: true, secs: 10, .. })).await;
        s.until("30", |_| (s.at() - 30.0).abs() < 0.3).await;

        s.player.set_volume(40.0);
        s.until("the volume", |p| p.volume.percent == 40.0).await;
        s.player.toggle_mute();
        s.until("silence", |p| p.volume.muted).await;
        s.event("its bar", |e| matches!(e, PlayerEvent::Level(l) if l.dimmed)).await;

        s.player.step_speed(1);
        s.until("the speed", |p| p.speed == 1.25).await;
        s.player.set_brightness(50.0);
        s.until("half as bright", |p| (p.brightness, p.dim) == (50.0, 0.5)).await;

        s.player.set_paused(false);
        s.until("it goes on", |p| !p.paused).await;
        s.player.leave();
        s.until("nothing", |p| !p.open && p.playing.is_none() && p.brightness == 100.0).await;
    });
}

#[test]
fn a_held_key_goes_on_or_acts_once() {
    tell(async |s| {
        let (film, _file) = s.film(1, 600);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let mods = KeyMods { shift: false, ctrl: false, alt: false, meta: false };
        let hold = |name: &'static str| {
            for repeat in [false, true, true, true, true, true] {
                assert!(s.player.key_down(Key { name, mods, repeat, control_focused: false }, false), "it is used up all the same");
            }
        };
        let count = |is_it: fn(&PlayerEvent) -> bool| s.events.lock().unwrap().iter().filter(|e| is_it(e)).count();
        let skips = || count(|e| matches!(e, PlayerEvent::Skipped { .. }));
        hold("space");
        assert_eq!(s.player.ask("pause").await.to_json(), json!(true), "back and forth it would play again");
        hold("f");
        hold("m");
        assert_eq!(s.player.ask("mute").await.to_json(), json!(true));
        hold("right");
        s.until("a skip for each", |_| skips() == 6).await;
        assert_eq!(count(|e| *e == PlayerEvent::Wants(Wants::Fullscreen)), 1);

        // The user wants no repeats.
        s.settings.set("main", "enableInputRepeat", json!(false));
        hold("right");
        s.player.step_speed(1);
        s.event("what comes after it", |e| matches!(e, PlayerEvent::Flash { icon: "speed", .. })).await;
        assert_eq!(skips(), 7);
    });
}

#[test]
fn tracks_are_listed_and_chosen() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let names = |p: &PlayerState| p.tracks.audio.iter().map(|t| (t.name.clone(), t.chosen)).collect::<Vec<_>>();
        assert_eq!(names(&s.now()), [("English - PCM".to_owned(), true), ("French - PCM".to_owned(), false)]);
        assert_eq!(s.now().tracks.subtitles.iter().map(|t| (t.index, t.chosen)).collect::<Vec<_>>(), [(-1, true), (3, false), (4, false)]);
        s.player.set_audio(2);
        s.until("French", |p| p.tracks.audio[1].chosen).await;
        s.player.press(PlayerKey::Audio, false);
        s.until("English again", |p| p.tracks.audio[0].chosen).await;
        s.event("its name", |e| matches!(e, PlayerEvent::Flash { icon: "audiotrack", text, .. } if text == "English - PCM")).await;

        // A subtitle file of this computer.
        let file = s.folder.0.join("Film.en.srt");
        std::fs::write(&file, "1\n00:00:00,000 --> 00:00:59,000\nHello\n").unwrap();
        assert!(s.now().playing.unwrap().can_add_subtitles);
        s.player.add_subtitles(vec![file]);
        s.until("the added file", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index > 4)).await;
        let line = s.player.observe("sub-text").await.unwrap();
        s.until("its line", |_| line.borrow().as_str() == Some("Hello")).await;
        assert!(s.now().delay.possible);
        s.player.set_subtitle_delay(1.5);
        s.until("its delay", |p| p.delay.secs == 1.5 && p.delay.text == "+1.5 s").await;
        s.player.set_subtitle(-1);
        s.until("none", |p| !p.tracks.subtitles_on() && !p.delay.possible).await;
    });
}

#[test]
fn an_intro_can_be_skipped() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let segment = json!({ "Id": "a", "ItemId": film.id, "Type": "Intro", "StartTicks": 5_000_000, "EndTicks": 300_000_000 });
        s.answer("/MediaSegments/", json!({ "Items": [segment], "TotalRecordCount": 1, "StartIndex": 0 }));
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the button", |p| p.skip.as_ref().is_some_and(|o| o.text == "Skip intro" && o.for_time.is_some())).await;
        assert_eq!(s.now().playing.unwrap().segments, [(0.5 / 60.0, 0.5)]);
        s.player.skip_segment();
        s.until("behind it", |p| p.skip.is_none() && s.at() >= 30.0).await;

        // The same without asking.
        s.session.settings.set("segmentTypeAction__Intro", Some("Skip"), false);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the note", |p| p.skipped.as_deref() == Some("Skipped intro")).await;
        s.until("behind it again", |_| s.at() >= 30.0).await;
    });
}

/// It goes with its segment and not before, whether the controls come and go or not.
#[test]
fn the_skip_button_can_stay_as_long_as_its_segment() {
    tell(async |s| {
        let app = s.session.settings.app();
        let (film, _file) = s.film(1, 60);
        let segment = json!({ "Id": "a", "ItemId": film.id, "Type": "Intro", "StartTicks": 5_000_000, "EndTicks": 300_000_000 });
        s.answer("/MediaSegments/", json!({ "Items": [segment], "TotalRecordCount": 1, "StartIndex": 0 }));
        app.set_skip_shown_secs(Some(5));
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the button", |p| p.skip.as_ref().is_some_and(|o| o.for_time == Some(Duration::from_secs(5)))).await;
        s.until("its time to be over", |p| p.skip.is_none()).await;
        assert!(s.at() < 25.0, "{}", s.at());

        app.set_skip_shown_secs(None);
        s.player.play(vec![film.clone()], PlayOptions::default());
        // (None would be a button that comes only with the controls.)
        let whole = |o: &SkipOffer| o.for_time.is_some_and(|t| t > Duration::from_secs(20) && t <= Duration::from_secs(30));
        s.until("the button", |p| p.skip.as_ref().is_some_and(whole)).await;
        for controls in [true, false] {
            s.player.around(Around { controls, ..Default::default() });
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(s.now().skip.is_some(), "controls: {controls}");
        }
        s.player.seek(28.0);
        s.until("nearly its end", |_| s.at() > 28.3).await;
        assert!(s.now().skip.is_some());
        s.until("its end", |p| p.skip.is_none()).await;
        assert!(s.at() >= 29.5, "{}", s.at());
        // Out of it and back again.
        s.player.seek(10.0);
        s.until("the button again", |p| p.skip.is_some()).await;
        s.player.seek(40.0);
        s.until("no button", |p| p.skip.is_none()).await;
    });
}

#[test]
fn up_next_comes_when_somebody_wants_it() {
    tell(async |s| {
        let app = s.session.settings.app();
        let (one, two) = (s.episode(1, 620), s.episode(2, 620));
        let play = |at: i64| s.player.play(vec![one.clone(), two.clone()], PlayOptions { start_ticks: Some(at * 10_000_000), ..Default::default() });
        app.set_up_next_lead_secs(Some(90));
        play(525);
        s.until("before its time", |_| s.at() > 525.5).await;
        assert!(s.now().up_next.is_none());
        s.until("the card", |p| p.up_next.as_ref().is_some_and(|c| c.seconds.is_some())).await;
        let left = s.now().up_next.unwrap().seconds.unwrap();
        assert!((60..=90).contains(&left), "{left}");
        // It only says so earlier: nothing starts.
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(s.now().queue.current == Some(0) && s.now().up_next.is_some());

        // The credits begin later than that: it waits for them.
        let credits = json!({ "Id": "a", "ItemId": one.id, "Type": "Outro", "StartTicks": 5_450_000_000i64, "EndTicks": 6_200_000_000i64 });
        s.answer("/MediaSegments/", json!({ "Items": [credits], "TotalRecordCount": 1, "StartIndex": 0 }));
        play(535);
        s.until("the segments", |p| p.playing.as_ref().is_some_and(|p| !p.segments.is_empty()) && s.at() > 536.0).await;
        assert!(s.now().up_next.is_none(), "{}", s.at());
        s.until("the card", |p| p.up_next.is_some()).await;
        assert!(s.at() >= 544.5, "{}", s.at());
    });
}

#[test]
fn up_next_counts_down_and_can_be_stopped() {
    tell(async |s| {
        let (one, two) = (s.episode(1, 620), s.episode(2, 620));
        s.player.play(vec![one.clone(), two.clone()], PlayOptions { start_ticks: Some(5_900_000_000), ..Default::default() });
        s.until("the card", |p| p.up_next.as_ref().is_some_and(|c| c.seconds.is_some())).await;
        let card = s.now().up_next.unwrap();
        assert_eq!((card.item.id.clone(), card.title.as_str(), card.can_stop), (two.id.clone(), "S1:E2 \u{b7} Film 2", true));
        assert!(card.heading.starts_with("Next episode playing in "), "{}", card.heading);
        s.player.stop_after_this(true);
        s.until("only Undo", |p| p.queue.stops_after && p.up_next.as_ref().is_some_and(|c| c.stopping && c.seconds.is_none())).await;
        s.player.stop_after_this(false);
        s.until("it counts again", |p| !p.queue.stops_after && p.up_next.as_ref().is_some_and(|c| c.seconds.is_some())).await;
        s.player.up_next_now();
        s.plays(&two).await;
        let now = s.now();
        assert_eq!((now.queue.current, now.queue.previous, now.up_next), (Some(1), true, None));
        assert_eq!(now.playing.unwrap().name, "Halls");
    });
}

#[test]
fn a_film_that_breaks_off_can_be_tried_again() {
    tell(async |s| {
        let (film, file) = s.film(1, 60);
        file.answers(How::Refused);
        // (The server cannot convert it either.)
        s.source(1, &file, |v| v["SupportsTranscoding"] = false.into());
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the question", |p| p.question.as_ref().is_some_and(|q| q.asks == Asks::TryAgain)).await;
        let q = s.now().question.unwrap();
        assert_eq!((q.title.as_deref(), q.yes.as_str(), q.no.as_deref()), (Some("Playback stopped"), "Try again", Some("Back")));
        assert!(s.now().cover.is_some() && s.now().open, "the picture stays covered");
        file.answers(How::Fine);
        s.player.answer(q.id, true);
        s.plays(&film).await;
        assert_eq!(s.now().question, None);

        // The other answer leaves.
        file.answers(How::Refused);
        s.player.play(vec![film], PlayOptions::default());
        s.until("it once more", |p| p.question.as_ref().is_some_and(|n| n.id != q.id)).await;
        s.player.answer(s.now().question.unwrap().id, false);
        s.until("the way out", |p| !p.open && p.question.is_none()).await;
    });
}

/// For the page of an item: with addresses, and also while something else plays (PLAY-049).
#[test]
fn it_tells_what_there_is_to_choose_from() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let sources = s.player.sources(film.clone()).await.expect("the versions");
        assert_eq!(sources.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [film.id]);
        assert!(!s.now().open, "nothing was started");
        assert!(s.player.sources(BaseItemDto::default()).await.is_none());
    });
}

#[test]
fn the_menu_has_every_row_and_does_what_it_says() {
    tell(async |s| {
        let (film, file) = s.film(1, 60);
        assert!(s.player.menu(Menu::Settings).await.is_empty());
        s.player.around(Around { mini: true, touch: true, ..Default::default() });
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let rows = s.player.menu(Menu::Settings).await;
        let first: Vec<_> = rows.iter().filter(|r| r.parent.is_empty()).map(|r| r.id.as_str()).collect();
        assert_eq!(first, ["quality", "speed", "skip", "aspect", "brightness", "device", "audiodelay", "night", "voices", "repeat", "frame", "sleep", "mini", "lock", "shortcuts", "stats", "reset"]);
        assert!(rows.iter().filter(|r| r.opens).all(|g| rows.iter().any(|r| r.parent == g.id)));

        s.player.choose("repeat/RepeatOne".into());
        s.until("repeat", |p| p.queue.repeat == RepeatMode::RepeatOne).await;
        s.player.choose("aspect/zoom".into());
        s.player.choose("sleep/30".into());
        let rows = s.player.menu(Menu::Settings).await;
        let chosen = |group: &str| rows.iter().filter(|r| r.parent == group && r.chosen).map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!((chosen("aspect"), chosen("sleep"), chosen("repeat")), (vec!["aspect/zoom".into()], vec!["sleep/30".into()], vec!["repeat/RepeatOne".into()]));
        assert_eq!(s.settings.get_string("video", "aspect"), "zoom");
        assert!((s.player.ask("panscan").await.as_f64().unwrap() - 1.0).abs() < 1e-6);
        // (For every video, as in the settings.)
        assert_eq!((chosen("night"), chosen("voices")), (vec!["night/off".into()], vec!["voices/mixed".into()]));
        s.player.choose("night/light".into());
        s.player.choose("voices/clear".into());
        let rows = s.player.menu(Menu::Settings).await;
        let asides: Vec<_> = rows.iter().filter(|r| r.id == "night" || r.id == "voices").map(|r| r.aside.as_str()).collect();
        assert_eq!((asides, s.settings.get_string("audio", "night"), s.settings.get_string("audio", "voices")), (vec!["Light", "Clear"], "light".into(), "clear".into()));
        assert!(s.player.ask("af").await.to_json()[0]["params"]["graph"].as_str().is_some_and(|g| g.contains("acompressor") && g.contains("equalizer")));
        s.player.choose("brightness/60".into());
        s.until("a darker picture", |p| (p.brightness, p.dim) == (60.0, 0.4)).await;
        s.event("its bar", |e| matches!(e, PlayerEvent::Level(l) if l.percent == 60.0)).await;
        let rows = s.player.menu(Menu::Settings).await;
        let levels: Vec<_> = rows.iter().filter(|r| r.parent == "brightness").map(|r| (r.name.as_str(), r.chosen, r.disabled)).collect();
        let level = |name, chosen| (name, chosen, false);
        let all = [("Dims the picture, not the screen", false, true), level("100%", false), level("80%", false), level("60%", true), level("40%", false), level("20%", false)];
        assert_eq!((levels, rows.iter().find(|r| r.id == "brightness").unwrap().aside.as_str()), (all.to_vec(), "60%"));
        s.player.choose("speed/1.5".into());
        s.until("faster", |p| p.speed == 1.5).await;
        s.player.press(PlayerKey::NormalSpeed, false);
        s.until("the normal speed", |p| p.speed == 1.0).await;
        s.player.choose("shortcuts".into());
        s.event("the list of keys", |e| *e == PlayerEvent::Wants(Wants::Shortcuts)).await;

        // (Long enough to be seen here.)
        s.delay.set(Duration::from_millis(300));
        s.source(1, &file, |_| {});
        s.player.choose("reset".into());
        s.until("the cover of the reset", |p| p.cover.is_some()).await;
        s.event("the player is new", |e| matches!(e, PlayerEvent::Flash { icon: "restart_alt", .. })).await;
    });
}

#[test]
fn the_users_own_mpv_folder_counts() {
    let write = |f: &Folder| {
        std::fs::write(f.0.join("mpv/mpv.conf"), "contrast=7\n").unwrap();
        std::fs::write(f.0.join("mpv/input.conf"), "l set gamma 5\n").unwrap();
    };
    tell_with(write, async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert_eq!(s.player.ask("contrast").await.as_f64(), Some(7.0));
        assert_eq!(s.player.ask("ao").await.to_json()[0]["name"], "null");
        // A setting does not put it back.
        s.settings.set("video", "aspect", "zoom".into());
        s.until("the setting", |_| true).await;
        assert_eq!(s.player.ask("contrast").await.as_f64(), Some(7.0));

        let mods = KeyMods { shift: false, ctrl: false, alt: false, meta: false };
        let key = |name| Key { name, mods, repeat: false, control_focused: false };
        s.player.set_paused(true);
        s.until("a pause", |p| p.paused).await;
        let before = s.at();
        // L is the user's now, J is still the player's.
        assert!(s.player.key_down(key("l"), false));
        assert!(s.player.key_up("l", mods));
        let gamma = s.player.observe("gamma").await.unwrap();
        s.until("what the user wants of it", |_| gamma.borrow().as_f64() == Some(5.0)).await;
        assert_eq!(s.at(), before);
        assert!(s.player.key_down(key("j"), false));
        s.event("a skip", |e| matches!(e, PlayerEvent::Skipped { back: true, .. })).await;
        assert!(!s.player.key_down(key("z"), false));
        assert!(s.player.key_down(key("u"), false));
        s.event("the search for subtitles", |e| *e == PlayerEvent::Wants(Wants::FindSubtitles)).await;
    });
}

#[test]
fn the_sound_goes_where_the_menu_says() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let chosen = async || {
            let rows = s.player.menu(Menu::Settings).await;
            rows.into_iter().filter(|r| r.parent == "device" && r.chosen).map(|r| r.id).collect::<Vec<_>>()
        };
        assert_eq!(chosen().await, ["device/auto"]);
        s.player.choose("device/null/a/b".into());
        assert_eq!(chosen().await, ["device/null/a/b"]);
        assert_eq!(s.settings.get_string("audio", "device"), "null/a/b");
        s.player.choose("device/auto".into());
        assert_eq!((chosen().await, s.settings.get_string("audio", "device")), (vec!["device/auto".to_owned()], "auto".into()));
    });
}

#[test]
fn a_sound_device_in_mpv_conf_is_the_one() {
    let write = |f: &Folder| std::fs::write(f.0.join("mpv/mpv.conf"), "audio-device=null\n").unwrap();
    tell_with(write, async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let rows: Vec<_> = s.player.menu(Menu::Settings).await.into_iter().filter(|r| r.parent == "device").collect();
        assert!(rows.iter().all(|r| r.disabled) && rows[0].name == "Set in your own mpv options");
        assert_eq!(rows.iter().filter(|r| r.chosen).map(|r| r.id.as_str()).collect::<Vec<_>>(), ["device/null"]);
        s.player.choose("device/auto".into());
        assert_eq!(s.player.ask("audio-device").await.as_str(), Some("null"));
        // Its delay is the one that the settings show.
        let preferences = s.player.preferences();
        preferences.set("audio.device_delay", &json!(60));
        assert_eq!(s.settings.get("audio", "device_delays"), json!({ "null": 60 }));
        assert!((s.player.ask("audio-delay").await.as_f64().unwrap() - 0.06).abs() < 1e-6);
    });
}

#[test]
fn a_page_of_statistics_finds_what_it_needs() {
    tell(async |s| {
        let (film, file) = s.film(1, 60);
        s.source(1, &file, |v| v["TranscodingUrl"] = "/videos/1/master.m3u8?ApiKey=secret&x=1".into());
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let facts = s.player.facts().await;
        let text = format!("{facts:?}");
        assert!(!text.contains("secret") && !text.contains(TOKEN), "{text}");
        let now = facts.now.unwrap();
        assert_eq!((now.item.id, now.stream.play_method, facts.endpoint.is_some()), (film.id, PlayMethod::DirectPlay, true));
        assert_eq!(s.player.ask("video-params/w").await.as_i64(), Some(32));
        assert_eq!(s.player.ask_text("time-pos").await.len(), "00:00:01".len());
        assert!(s.player.ask("no-such-thing").await.is_none());
        let (lines, _to_come) = s.player.mpv_log();
        assert!(lines.iter().any(|l| l.prefix == "cplayer" && l.text.contains("VO: [null]")), "{lines:?}");
        assert_eq!(s.player.session_info().await, Ok(None), "the pretend server names no session");
        s.player.command("set contrast 3".into());
        let contrast = s.player.observe("contrast").await.unwrap();
        s.until("the command", |_| contrast.borrow().as_f64() == Some(3.0)).await;
    });
}

#[test]
fn a_picture_is_saved_and_copied() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_paused(true);
        s.player.take_frame(true, FrameTarget::File);
        let PlayerEvent::FrameSaved { file, .. } = s.event("the file", |e| matches!(e, PlayerEvent::FrameSaved { .. })).await else { unreachable!() };
        assert!(file.starts_with(s.folder.0.join("pictures")) && file.metadata().unwrap().len() > 50, "{}", file.display());
        s.player.take_frame(false, FrameTarget::Clipboard);
        let copied = s.event("the copy", |e| matches!(e, PlayerEvent::FrameCopied { .. })).await;
        let PlayerEvent::FrameCopied { frame: Frame::Pixels { width, height, rgba }, .. } = copied else { panic!("{copied:?}") };
        assert_eq!((width, height, rgba.len()), (32, 32, 32 * 32 * 4));
    });
}

#[test]
fn the_server_hears_of_the_end_when_the_program_closes() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.seek(20.0);
        s.until("20", |_| !s.position.borrow().seeking && s.at() >= 20.0).await;
        assert!(tokio::task::block_in_place(|| s.player.close(Duration::from_secs(10))));
        let stop = s.told("/Sessions/Playing/Stopped");
        assert_eq!(stop.len(), 1);
        assert!(stop[0]["PositionTicks"].as_i64().is_some_and(|t| t >= 200_000_000), "{stop:?}");
        assert!(!s.now().open && s.now().playing.is_none() && s.at() == 0.0);
        // Whatever comes after that does nothing.
        s.player.play(vec![film], PlayOptions::default());
    });
}

#[test]
fn a_player_that_nobody_has_any_more_ends_by_itself() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let folder = Folder::new();
        let player = Player::new(s.session.clone(), options(&s.settings, &folder, false));
        let (mut state, second) = (player.watch(), player.clone());
        player.play(vec![film.clone()], PlayOptions::default());
        state.wait_for(|p| p.playing.is_some() && p.cover.is_none()).await.unwrap();
        drop(player);
        sleep(Duration::from_millis(300)).await;
        assert!(s.told("/Sessions/Playing/Stopped").is_empty() && second.watch().borrow().open, "somebody still has it");
        drop(second);
        s.until("the server knows", |_| s.told("/Sessions/Playing/Stopped").len() == 1).await;
        // Its channels end too.
        while state.changed().await.is_ok() {}
        assert!(!state.borrow().open);
    });
}

#[test]
fn a_mark_from_elsewhere_shows() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(!s.now().playing.unwrap().favorite);
        let end = Instant::now() + Duration::from_secs(30);
        while s.fake.sockets() == 0 && Instant::now() < end {
            sleep(Duration::from_millis(10)).await;
        }
        s.fake.push(json!({ "MessageType": "UserDataChanged", "Data": { "UserId": USER_ID, "UserDataList": [{ "ItemId": film.id, "IsFavorite": true }] } }));
        s.until("the heart", |p| p.playing.as_ref().is_some_and(|p| p.favorite)).await;
        let id = film.id.clone().unwrap();
        s.answer("/UserFavoriteItems/", json!({ "IsFavorite": false, "Key": id, "ItemId": id, "PlaybackPositionTicks": 0, "PlayCount": 0, "Played": false }));
        s.player.toggle_favorite();
        s.until("no heart", |p| p.playing.as_ref().is_some_and(|p| !p.favorite)).await;
        let asked = format!("/UserFavoriteItems/{id}");
        s.until("the server knows", |_| s.fake.seen().iter().any(|r| r.method == "DELETE" && r.path == asked)).await;
    });
}

/// The pages ask again at once: "Continue watching" is another one now.
#[test]
fn the_pages_hear_of_what_was_watched() {
    tell(async |s| {
        let mut news = s.session.live.listen();
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.stop();
        let heard = async {
            while !matches!(news.recv().await, Ok(News::Marked)) {}
        };
        tokio::time::timeout(Duration::from_secs(30), heard).await.expect("the news in time");
        assert!(s.fake.seen().iter().any(|r| r.path == "/Sessions/Playing/Stopped"), "the server knows it by then");
    });
}

#[test]
fn the_wheel_stops_at_a_hundred() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert_eq!(s.now().shape, Some(1.0));
        s.player.set_volume(97.0);
        s.until("97", |p| p.volume.percent == 97.0).await;
        for _ in 0..5 {
            s.player.turn_volume(true);
        }
        s.until("100", |p| p.volume.percent == 100.0).await;
        sleep(Duration::from_millis(500)).await;
        assert_eq!(s.now().volume.percent, 100.0);
        s.player.turn_volume(true);
        s.until("more, after a rest", |p| p.volume.percent > 100.0).await;
        s.player.set_muted(true);
        s.until("silence", |p| p.volume.muted).await;
    });
}

#[test]
fn the_queue_goes_on_and_back() {
    tell(async |s| {
        // (Slow enough to see the covers.)
        s.delay.set(Duration::from_millis(200));
        let films: Vec<_> = (1..=3).map(|n| s.film(n, 60).0).collect();
        s.player.play(films[..2].to_vec(), PlayOptions::default());
        s.plays(&films[0]).await;
        s.player.queue(vec![films[2].clone()], false);
        s.until("three", |p| p.queue.items.len() == 3).await;
        s.player.next_track();
        // The next one's name and cover show at once.
        s.until("its cover", |p| p.cover.as_ref().is_some_and(|c| c.item == films[1].id)).await;
        s.plays(&films[1]).await;
        s.player.previous_track();
        s.plays(&films[0]).await;
        let last = s.now().queue.items[2].playlist_item_id.clone();
        s.player.move_entry(last.clone(), 1);
        s.until("it moved", |p| p.queue.items[1].playlist_item_id == last).await;
        s.player.remove_entry(last.clone());
        s.until("it is out", |p| p.queue.items.len() == 2).await;
        s.player.undo_remove();
        s.until("it is back", |p| p.queue.items.len() == 3 && p.queue.items[1].playlist_item_id == last).await;
        s.player.play_entry(last, 100_000_000);
        s.until("the third from 10 s", |p| p.playing.as_ref().is_some_and(|p| p.item.id == films[2].id) && s.at() >= 10.0).await;
        s.player.stop();
        s.until("the end", |p| !p.open && p.queue.items.is_empty()).await;
    });
}

/// The card of an episode of the pretend server's second series: 311 to 316.
fn card(n: u32) -> BaseItemDto {
    serde_json::from_value(json!({
        "Id": format!("{n:032x}"), "Name": format!("Episode {}", n - 310), "Type": "Episode", "MediaType": "Video", "SeriesName": "The Signal",
        "SeriesId": format!("{:032x}", 201), "ParentIndexNumber": 1, "IndexNumber": n - 310, "RunTimeTicks": 600_000_000
    }))
    .unwrap()
}

/// The six of them can be played.
fn six(s: &Stage) -> Vec<Film> {
    (311..=316).map(|n| { let film = Film::with_sound(60); s.source(n, &film, |_| {}); film }).collect()
}

#[test]
fn an_episode_chosen_by_itself_has_the_others_before_and_after_it() {
    tell(async |s| {
        let _files = six(s);
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        s.until("all six", |p| (p.queue.items.len(), p.queue.current) == (6, Some(2)) && p.queue.previous && p.queue.next).await;
        s.player.previous_track();
        s.plays(&card(312)).await;
        s.player.previous_track();
        s.plays(&card(311)).await;
        assert!(!s.now().queue.previous);
        s.player.next_track();
        s.plays(&card(312)).await;

        // The last one: nothing after it, but the way back.
        s.player.play(vec![card(316)], PlayOptions::default());
        s.plays(&card(316)).await;
        s.until("those before", |p| p.queue.items.len() == 6 && p.queue.previous && !p.queue.next).await;
        s.player.previous_track();
        s.plays(&card(315)).await;
    });
}

#[test]
fn an_episode_does_not_wait_for_the_others() {
    tell(async |s| {
        let _files = six(s);
        s.fake.rule(Rule { path: format!("/Shows/{:032x}/Episodes", 201), delay: Duration::from_secs(3), ..Default::default() });
        s.player.play(vec![card(313)], PlayOptions::default());
        s.plays(&card(313)).await;
        assert_eq!(s.now().queue.items.len(), 1, "it plays before the list is there");
        // What is asked for before they came happens when they are there.
        s.player.previous_track();
        s.plays(&card(312)).await;
        assert_eq!((s.now().queue.items.len(), s.now().queue.current), (6, Some(1)));
    });
}

#[test]
fn a_series_goes_on_where_it_was_left_and_has_the_earlier_ones_too() {
    tell(async |s| {
        let _files = six(s);
        s.answer("/Shows/NextUp", json!({ "Items": [card(314)], "TotalRecordCount": 1, "StartIndex": 0 }));
        let series = json!({ "Id": format!("{:032x}", 201), "Name": "The Signal", "Type": "Series" });
        s.player.play(vec![serde_json::from_value(series).unwrap()], PlayOptions::default());
        s.plays(&card(314)).await;
        s.until("all six", |p| (p.queue.items.len(), p.queue.current) == (6, Some(3))).await;
    });
}

#[test]
fn trailers_and_mixes_ask_the_server() {
    tell(async |s| {
        let (trailer, _file) = s.film(2, 60);
        let film = |local: i32, web: &[&str]| {
            let web: Vec<_> = web.iter().map(|u| json!({ "Url": u })).collect();
            serde_json::from_value(json!({ "Id": format!("{:032x}", 1), "Name": "Film 1", "LocalTrailerCount": local, "RemoteTrailers": web })).unwrap()
        };
        s.answer(&format!("/Items/{:032x}/LocalTrailers", 1), json!([trailer]));
        s.player.play_trailers(film(1, &["https://trailers.example/1"]));
        s.plays(&trailer).await;
        s.player.leave();
        s.until("nothing", |p| !p.open && p.playing.is_none()).await;
        s.player.play_trailers(film(0, &["https://trailers.example/1"]));
        s.event("the browser", |e| *e == PlayerEvent::Wants(Wants::Browser("https://trailers.example/1".into()))).await;

        s.answer(&format!("/Items/{:032x}/InstantMix", 1), json!({ "Items": [], "TotalRecordCount": 0, "StartIndex": 0 }));
        s.player.play_mix(format!("{:032x}", 1));
        s.event("no mix", |e| *e == PlayerEvent::Failed("Couldn't make a mix.".into())).await;
        s.answer(&format!("/Items/{:032x}/InstantMix", 1), json!({ "Items": [trailer], "TotalRecordCount": 1, "StartIndex": 0 }));
        s.player.play_mix(format!("{:032x}", 1));
        s.plays(&trailer).await;
    });
}

#[test]
fn small_pictures_of_the_bar() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let id = film.id.clone().unwrap();
        let info = json!({ "Width": 320, "Height": 180, "TileWidth": 10, "TileHeight": 10, "ThumbnailCount": 60, "Interval": 1000, "Bandwidth": 1 });
        let film = BaseItemDto {
            trickplay: serde_json::from_value(json!({ &id: { "320": info } })).unwrap(),
            chapters: serde_json::from_value(json!([{ "Name": "Start", "StartPositionTicks": 0 }, { "Name": "The Door", "StartPositionTicks": 300_000_000 }])).unwrap(),
            ..film
        };
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let playing = s.now().playing.unwrap();
        let bubble = playing.bubble(0.75, 1920.0, "en-US");
        assert_eq!((bubble.time.as_str(), bubble.remaining.as_str(), bubble.chapter.as_str()), ("0:45", "-0:15", "The Door"));
        let preview = bubble.preview.unwrap();
        assert!(preview.url.contains(&format!("/Videos/{id}/Trickplay/320/0.jpg")), "{}", preview.url);
        // The 46th picture: the sixth in the fifth row.
        assert_eq!(preview.part, Some((5 * 320, 4 * 180, 320, 180)));
        s.player.next_chapter();
        s.until("the next chapter", |_| (s.at() - 30.0).abs() < 1.0 && s.position.borrow().chapter == "The Door").await;
    });
}

#[test]
fn another_quality_starts_at_the_same_place() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        let info = format!("/Items/{:032x}/PlaybackInfo", 1);
        let asked = || s.told(&info).last().and_then(|b| b["MaxStreamingBitrate"].as_i64());
        s.player.play(vec![film.clone()], PlayOptions { start_ticks: Some(200_000_000), ..Default::default() });
        s.plays(&film).await;
        assert_eq!(s.now().quality.as_deref(), Some("Auto"));
        s.player.choose("quality/4000000".into());
        s.until("the server is asked for it", |_| asked() == Some(4_000_000)).await;
        s.until("4 Mbps", |p| p.quality.as_deref() == Some("4 Mbps") && p.cover.is_none() && s.at() >= 20.0 && s.at() < 30.0).await;
        // By itself again: the connection is measured.
        s.player.choose("quality/0".into());
        s.until("another number", |_| asked().is_some_and(|b| b != 4_000_000)).await;
        s.until("Auto", |p| p.quality.as_deref() == Some("Auto") && p.cover.is_none() && s.at() >= 20.0).await;
        assert!(s.fake.seen().iter().any(|r| r.path == "/Playback/BitrateTest"));
        assert!(s.player.facts().await.measured.is_some());
        assert_eq!(s.now().queue.items.len(), 1);
    });
}

/// Where mpv does not draw into a swap chain there is none, whatever plays.
#[test]
fn a_chain_is_only_where_mpv_makes_one() {
    tell(async |s| {
        let chain = s.player.chain().unwrap();
        assert_eq!(chain.address(), None);
        let (film, _file) = s.film(1, 2);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        chain.resize(1280, 720);
        assert_eq!(chain.address(), None);
    });
}
