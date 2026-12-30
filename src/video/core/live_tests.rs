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
