//! The core with a real mpv, without picture and sound.

use std::cell::RefCell;
use std::rc::Rc;

use fake_server::film::Film;
use mpv::EndFileReason;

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
