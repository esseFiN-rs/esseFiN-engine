//! The core with a real mpv, without picture and sound.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use fake_server::film::Film;
use mpv::EndFileReason;
use serde_json::json;

use super::*;
use crate::video::stage::{core, tell, until};

fn listen(core: &Core) -> Rc<RefCell<Vec<CoreEvent>>> {
    let events: Rc<RefCell<Vec<CoreEvent>>> = Rc::default();
    let e = events.clone();
    core.subscribe(move |ev| e.borrow_mut().push(ev.clone()));
    events
}

#[test]
fn a_film_from_its_start_to_its_end() {
    tell(async || {
        let film = Film::new(4);
        let core = core();
        let events = listen(&core);
        let saw = |f: &dyn Fn(&CoreEvent) -> bool| events.borrow().iter().any(f);
        core.load(&film.url, LoadOptions { start_secs: 1.0, exact_start: true, autoplay: true, ..Default::default() }).unwrap();
        until("the start", || saw(&|e| matches!(e, CoreEvent::Position(p) if *p > 1.2))).await;
        assert!(core.has_restarted());
        assert_eq!(core.state(), PlaybackState::Playing);
        assert!(saw(&|e| matches!(e, CoreEvent::Duration(d) if (*d - 4.0).abs() < 0.2)));
        core.pause();
        until("the pause", || core.state() == PlaybackState::Paused).await;
        core.play();
        core.seek(3.5);
        until("the end", || saw(&|e| *e == CoreEvent::Ended(EndFileReason::Eof))).await;
    });
}

/// mpv itself says nothing of a file that it had not begun.
#[test]
fn a_stop_right_after_a_load_is_an_end() {
    tell(async || {
        let film = Film::new(4);
        let core = core();
        let events = listen(&core);
        let load = || core.load(&film.url, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        let ends = || events.borrow().iter().filter(|e| matches!(e, CoreEvent::Ended(_))).count();
        for n in 0..60 {
            // Another one plays, or was only just asked for, or both.
            if n % 4 > 1 {
                load();
                until("the film before", || events.borrow().contains(&CoreEvent::FileLoaded)).await;
            }
            if n % 2 == 1 {
                load();
            }
            load();
            if n % 3 == 1 {
                tokio::task::yield_now().await;
            }
            core.stop();
            until(&format!("the end of {n}"), || ends() > 0).await;
            crate::video::stage::pause(20).await;
            assert_eq!(ends(), 1, "{n}: {:?}", events.borrow());
            assert!(matches!(core.state(), PlaybackState::Canceled | PlaybackState::Idle), "{n}: {:?}", core.state());
            events.borrow_mut().clear();
        }
        // What is loaded after a stop is not ended by it.
        load();
        core.stop();
        load();
        until("the last film", || core.state() == PlaybackState::Playing).await;
        assert_eq!(ends(), 0);
    });
}

#[test]
fn a_film_waits_for_a_place_to_draw() {
    tell(async || {
        let film = Film::new(4);
        let core = core();
        let gate: Rc<RefCell<Option<LoadGate>>> = Rc::default();
        let g = gate.clone();
        core.set_on_load_hook(move |waits| *g.borrow_mut() = Some(waits));
        let events = listen(&core);
        let loaded = || events.borrow().contains(&CoreEvent::FileLoaded);
        core.load(&film.url, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the question", || gate.borrow().is_some()).await;
        crate::video::stage::pause(300).await;
        assert!(!loaded());
        gate.take();
        until("the film", loaded).await;
    });
}

#[test]
fn a_file_that_is_not_there() {
    tell(async || {
        let core = core();
        let events = listen(&core);
        core.load("http://127.0.0.1:9/nothing", LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        let ended = || events.borrow().iter().any(|e| matches!(e, CoreEvent::Ended(EndFileReason::Error(_))));
        until("the error", ended).await;
        assert!(events.borrow().iter().any(|e| matches!(e, CoreEvent::Error(text) if text == "loading failed")));
    });
}

#[test]
fn it_goes_when_it_is_told_to_and_with_the_last_one_who_has_it() {
    tell(async || {
        let limit = Duration::from_secs(5);
        let first = core();
        first.quit().await;
        let second = core();
        let mut over = second.end.over.take().unwrap();
        drop(second.clone());
        crate::video::stage::pause(200).await;
        assert_eq!(over.try_recv(), Err(oneshot::error::TryRecvError::Empty), "somebody still has it");
        drop(second);
        assert!(tokio::time::timeout(limit, over).await.is_ok(), "mpv goes by itself");
    });
}

#[test]
fn the_users_mpv_options_win_over_the_settings_and_can_be_taken_back() {
    tell(async || {
        let own = |list: &[(&str, &str)]| -> config::Opts { list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let get = |section: &str, key: &str| match (section, key) {
            ("subtitles", "size") => serde_json::json!(64),
            ("audio", "device") => serde_json::json!("auto"),
            ("other", "other_conf") => serde_json::json!("sub-gauss=2"),
            _ => Value::Null,
        };
        let core = core();
        core.apply_settings(&get, None);
        let number = |name: &str| core.mpv().get_f64(name).unwrap();
        assert_eq!(number("sub-scale"), 2.0);
        // His own mpv.conf stands above the settings, and "Extra options" above that.
        let sent = core.set_user_options(&get, own(&[("sub-scale", "3"), ("sub-gauss", "1"), ("no-such-option", "1")]));
        assert_eq!(number("sub-scale"), 3.0);
        assert_eq!(number("sub-gauss"), 2.0);
        assert!(sent.contains(&("sub-scale".into(), true)) && sent.contains(&("no-such-option".into(), false)));
        // Taken away again: the setting is back, and what no setting names is mpv's own.
        core.set_user_options(&get, own(&[("contrast", "10")]));
        assert_eq!((number("sub-scale"), number("contrast")), (2.0, 10.0));
        core.set_user_options(&get, Vec::new());
        assert_eq!(number("contrast"), 0.0);
        // Never a sound here, whatever is applied.
        assert_eq!(core.mpv().get_string("ao").unwrap(), "null");
    });
}

#[test]
fn an_audio_delay_of_the_user_stays() {
    tell(async || {
        let own = |delay: &str| -> config::Opts { vec![("audio-delay".into(), delay.into())] };
        let settings = |section: &str, key: &str| match (section, key) {
            ("video", "audio_delay.normal") => serde_json::json!(-40),
            ("video", "audio_delay.24hz") => serde_json::json!(-100),
            _ => Value::Null,
        };
        let extra = |section: &str, key: &str| if (section, key) == ("other", "other_conf") { serde_json::json!("audio-delay=0.3") } else { settings(section, key) };
        // As at the start of the program: mpv has read the file.
        let core = Core::new("test", Start { options: crate::video::stage::silent(), user_options: own("0.15"), ..Default::default() }).unwrap();
        core.mpv().set_property("audio-delay", 0.15).unwrap();
        let is = |secs: f64, what: &str| {
            let now = core.mpv().get_f64("audio-delay").unwrap();
            assert!((now - secs).abs() < 1e-6, "{what}: {now}");
        };
        core.apply_settings(&settings, None);
        is(0.15, "their own");
        // Every item starts with none of its own.
        core.set_audio_delay_ms(0.0);
        is(0.15, "another item");
        core.set_audio_delay_ms(100.0);
        is(0.25, "a delay by hand goes on top");
        core.apply_settings(&settings, None);
        is(0.25, "any setting was changed");
        core.set_display_rate(&settings, Some(23.976));
        is(0.25, "another screen");
        assert_eq!((core.fixed_audio_delay_ms(), core.user_audio_delay_ms()), (0.0, 100.0));
        core.set_audio_delay_ms(0.0);
        core.apply_settings(&extra, None);
        is(0.3, "\"Extra options\" stands above the file");
        core.apply_settings(&settings, None);
        is(0.15, "the file again");
        // What is no number counts as none; and without any the one for the screen is back.
        core.set_user_options(&settings, own("soon"));
        is(-0.1, "no number");
        core.set_user_options(&settings, own("0.2"));
        is(0.2, "a number again");
        core.set_user_options(&settings, Vec::new());
        is(-0.1, "taken away");
        core.set_display_rate(&settings, None);
        is(-0.04, "a screen that says nothing");
        assert_eq!(core.fixed_audio_delay_ms(), -40.0);
    });
}

#[test]
fn another_output_brings_its_own_delay_while_a_film_plays() {
    tell(async || {
        let film = Film::new(30);
        let core = core();
        let chosen = |device: &'static str| {
            move |section: &str, key: &str| match (section, key) {
                ("audio", "device") => serde_json::json!(device),
                ("audio", "device_delays") => serde_json::json!({ "alsa/tv": 80, "auto": "x", "alsa/gone": -200 }),
                ("video", "audio_delay.normal") => serde_json::json!(-40),
                _ => Value::Null,
            }
        };
        core.apply_settings(&chosen("auto"), None);
        core.load(&film.url, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the film", || core.has_restarted()).await;
        let now = || (core.mpv().get_f64("audio-delay").unwrap() * 1000.0).round();
        assert_eq!((now(), core.fixed_audio_delay_ms()), (-40.0, -40.0), "what is no number counts as none");
        // (This computer may have no such thing: what mpv would list is told here.)
        core.inner.borrow_mut().wanted_device = "alsa/tv".into();
        let list = |names: &[&str]| {
            let all = names.iter().map(|n| AudioDevice { name: (*n).into(), description: (*n).into() });
            after_batch(&core.inner, core.mpv(), &[CoreEvent::AudioDevices(all.collect())]);
        };
        core.inner.borrow_mut().device_present = Some(false);
        list(&["auto", "alsa/tv"]);
        assert_eq!((now(), core.fixed_audio_delay_ms()), (40.0, 40.0), "the chosen one came");
        list(&["auto"]);
        assert_eq!(now(), -40.0, "and went");
        core.apply_settings(&chosen("alsa/gone"), None);
        assert_eq!(now(), -40.0);
    });
}

/// What the desk may pause for: not the first look at the list, and not a device that comes back.
#[test]
fn a_device_that_goes_is_told_once() {
    tell(async || {
        let core = core();
        let gone = Rc::new(Cell::new(0));
        let g = gone.clone();
        core.subscribe(move |e| g.set(g.get() + u32::from(*e == CoreEvent::DeviceGone)));
        core.inner.borrow_mut().wanted_device = "alsa/phones".into();
        core.inner.borrow_mut().device_present = None;
        let list = |names: &[&str]| {
            let all = names.iter().map(|n| AudioDevice { name: (*n).into(), description: (*n).into() });
            after_batch(&core.inner, core.mpv(), &[CoreEvent::AudioDevices(all.collect())]);
            gone.get()
        };
        assert_eq!([list(&["auto"]), list(&["auto", "alsa/phones"]), list(&["auto", "alsa/phones", "alsa/tv"])], [0, 0, 0]);
        assert_eq!([list(&["auto", "alsa/tv"]), list(&["auto"]), list(&["auto", "alsa/phones"])], [1, 1, 1]);
    });
}

/// The box of the tests has no sound device: every output fails, also one for this program alone.
#[test]
fn an_output_that_cannot_be_had_alone_is_shared() {
    tell(async || {
        let options = [("vo", "null"), ("ao", "alsa")].map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec();
        let core = Core::new("test", Start { options, ..Default::default() }).unwrap();
        let shared = Rc::new(Cell::new(0));
        let s = shared.clone();
        core.subscribe(move |e| s.set(s.get() + u32::from(*e == CoreEvent::SoundShared)));
        let get = |section: &str, key: &str| match (section, key) {
            ("audio", "exclusive") => json!(true),
            ("audio", "device") => json!("alsa/nothing-of-this-name"),
            _ => Value::Null,
        };
        core.apply_settings(&get, None);
        let alone = || core.mpv().get_bool("audio-exclusive").unwrap();
        assert!(alone());
        core.load(&Film::with_sound(60).url, LoadOptions { autoplay: true, audio: Some(StreamSelection::Track(1)), ..Default::default() }).unwrap();
        until("the film", || core.has_restarted()).await;
        if core.mpv().get_string("current-ao").unwrap_or_default() != "null" {
            return eprintln!("skipped, this computer has sound");
        }
        // (As on a computer that has a device and cannot open it.)
        core.inner.borrow_mut().devices = vec!["alsa/nothing-of-this-name".into()];
        until("the other way", || shared.get() == 1).await;
        until("the option", || !alone()).await;
        // That did not help either: what comes next is tried as the user wants it.
        for _ in 0..sound::SHARED_FROM + 5 {
            sound_due(&core.inner, core.mpv());
        }
        until("the option again", alone).await;
        assert_eq!(shared.get(), 1);
        // "Reset player" tries it again.
        core.rebuild_sound(&get);
        assert!(alone());
    });
}

#[test]
fn a_list_of_the_user_is_built_anew_when_a_line_goes() {
    tell(async || {
        let core = core();
        let get = |_: &str, _: &str| Value::Null;
        let list = |names: &[&str]| -> config::Opts { names.iter().map(|n| ("script-opts-append".to_string(), n.to_string())).collect() };
        core.set_user_options(&get, list(&["a=1", "b=2"]));
        let now = || node_text(&core.mpv().get_property("script-opts").unwrap());
        assert!(now().contains("a=1") && now().contains("b=2"), "{}", now());
        core.set_user_options(&get, list(&["b=2"]));
        assert!(!now().contains("a=1") && now().contains("b=2"), "{}", now());
    });
}

#[test]
fn every_line_of_mpvs_log_is_heard_and_an_event_can_be_taken() {
    tell(async || {
        let (send, lines) = std::sync::mpsc::channel();
        let options = crate::video::stage::silent();
        let core = Core::new("test", Start { options, heard: Some(Box::new(move |l: &LogLine| { let _ = send.send(l.clone()); })), ..Default::default() }).unwrap();
        let seen: Rc<RefCell<Vec<Node>>> = Rc::default();
        let s = seen.clone();
        core.set_first(move |ev| match ev {
            Event::GetPropertyReply { reply: 77, value, .. } => {
                s.borrow_mut().push(value.clone());
                true
            }
            _ => false,
        });
        core.mpv().get_property_async(77, "mpv-version").unwrap();
        until("the answer", || !seen.borrow().is_empty()).await;
        assert!(seen.borrow()[0].as_str().is_some_and(|v| v.starts_with("mpv")));
        let film = Film::new(1);
        core.load(&film.url, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("a line", || lines.try_iter().any(|l| l.level == "v" && l.prefix == "cplayer")).await;
    });
}

/// Whatever can be chosen for subtitles, this mpv takes it.
#[test]
fn mpv_takes_every_look_of_subtitles() {
    tell(async || {
        let core = core();
        let desc = crate::settings::desktop::DesktopSettings::in_memory().section_desc("subtitles").unwrap();
        for d in desc.values.iter().filter(|d| !d.possible_values.is_empty() || d.possible_range.is_some()) {
            let ends = d.possible_range.map(|(least, most, _)| vec![json!(least), json!(most)]).unwrap_or_default();
            for value in d.possible_values.iter().map(|(v, _)| v.clone()).chain(ends) {
                let get = |section: &str, key: &str| if section == "subtitles" && key == d.key { value.clone() } else { Value::Null };
                for (k, v) in config::subtitle_options(&get) {
                    assert!(core.mpv().set_property_string(&k, &v).is_ok(), "{k}={v}");
                }
            }
        }
        // What an older one may not know has something in its place.
        assert_eq!((instead("sub-border-style", BOX), instead("sub-border-style", "round"), instead("sub-color", BOX)), (Some("opaque-box"), None, None));
        assert!(core.mpv().set_property_string("sub-border-style", "opaque-box").is_ok());
    });
}
