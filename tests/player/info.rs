//! Playback info from the click to the report.

use std::time::Duration;

use essefin_engine::video::player::info::{GraphId, Program, ScreenFacts, Tab, Window, WindowShape};
use essefin_engine::video::player::keys::PlayerKey;
use essefin_engine::video::player::{Info, InfoState, PlayOptions, PlayerEvent, Wants};
use fake_server::TOKEN;
use tokio::sync::watch;
use tokio::time::sleep;

use crate::stage::{Stage, tell};

struct Look {
    info: Info,
    state: watch::Receiver<InfoState>,
}

impl Look {
    fn new(s: &Stage) -> Self {
        let info = s.player.info();
        Self { state: info.watch(), info }
    }

    fn now(&self) -> InfoState {
        self.state.borrow().clone()
    }

    async fn until(&self, what: &str, is_so: impl Fn(&InfoState) -> bool) -> InfoState {
        let mut state = self.state.clone();
        let found = tokio::time::timeout(Duration::from_secs(25), state.wait_for(|s| is_so(s))).await.map(|s| s.unwrap().clone());
        found.unwrap_or_else(|_| panic!("waited for {what}; there is {:#?}", self.now()))
    }
}

fn asked_for_the_session(s: &Stage) -> usize {
    s.fake.seen().iter().filter(|r| r.method == "GET" && r.path == "/Sessions").count()
}

fn window() -> Window {
    let screen = ScreenFacts { name: "HDMI-A-1".into(), size: (3840, 2160), scale: 1.5, primary: true, ..Default::default() };
    Window { size: (1920, 1080), scale: 1.0, shape: WindowShape::Maximised, screen: "HDMI-A-1".into(), screens: vec![screen], hidden: false }
}

#[test]
fn the_small_card_and_the_large_panel() {
    tell(async |s| {
        let (film, _file) = s.film(1, 120);
        let look = Look::new(s);
        look.info.program(Program { toolkit: "Toolkit 1".into(), graphics: "OpenGL".into(), ..Default::default() });
        look.info.window(window());
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        sleep(Duration::from_millis(600)).await;
        assert_eq!((look.now(), asked_for_the_session(s)), (InfoState::default(), 0), "nobody looks");

        // The key only says what is wanted: the interface may show something else first.
        s.player.press(PlayerKey::Info, false);
        s.event("the wish", |e| *e == PlayerEvent::Wants(Wants::Statistics)).await;
        look.info.toggle();
        let card = look.until("the small card", |i| i.facts.iter().any(|f| f.value.contains("10 fps"))).await;
        assert!(card.open && !card.large && !card.pinned);
        assert_eq!(card.tabs.iter().map(|t| t.0).collect::<Vec<_>>(), [Tab::Summary, Tab::Picture, Tab::Sound, Tab::Connection, Tab::All]);
        assert!(card.sections.is_empty() && !card.states.is_empty());
        let before = asked_for_the_session(s);
        assert!(before >= 1);
        s.until("it in the menu", |p| p.playing.is_some()).await;

        // The large one: a tab with its graphs, which go on.
        look.info.open_on(Tab::Connection);
        look.info.layout(true, 560.0, 1920.0);
        let large = look.until("a graph", |i| i.can_make_room && i.graph(GraphId::Buffer).is_some_and(|g| g.line.0.len() > 3)).await;
        assert!(large.large && large.facts.is_empty());
        assert_eq!(large.tab, Tab::Connection);
        let points = large.graph(GraphId::Buffer).unwrap().line.0.len();
        look.until("more of it", |i| i.graph(GraphId::Buffer).is_some_and(|g| g.line.0.len() > points + 2)).await;

        // "All data": a group is read when it opens.
        look.info.select(Tab::All);
        let all = look.until("the groups", |i| i.tab == Tab::All && i.sections.iter().any(|s| s.key == "group-mpv")).await;
        assert!(all.sections.iter().all(|s| !s.collapsible || s.collapsed));
        look.info.toggle_section("group-mpv");
        look.until("mpv's version", |i| i.sections.iter().flat_map(|s| &s.rows).any(|r| r.value.starts_with("mpv v") || r.value.starts_with("v0."))).await;
        look.info.toggle_section("group-system");
        look.until("the program", |i| i.sections.iter().flat_map(|s| &s.rows).any(|r| r.value.starts_with("Toolkit 1"))).await;

        look.info.close();
        look.until("the end", |i| !i.open && i.sections.is_empty()).await;
        assert_eq!((look.now().tab, look.now().large), (Tab::All, true), "for the next time");
        assert_eq!(look.info.report().await, None);
    });
}

#[test]
fn nothing_is_read_for_a_window_that_nobody_sees() {
    tell(async |s| {
        let (film, _file) = s.film(1, 120);
        let look = Look::new(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        look.info.open_on(Tab::Connection);
        look.until("a graph", |i| i.graph(GraphId::Buffer).is_some_and(|g| g.line.0.len() > 3)).await;
        look.info.window(Window { hidden: true, ..window() });
        sleep(Duration::from_millis(500)).await;
        let then = look.now();
        sleep(Duration::from_millis(1500)).await;
        assert!(look.now() == then, "it stood still");
        look.info.window(window());
        look.until("news", |i| *i != then).await;
    });
}

#[test]
fn a_report_has_everything_but_tokens() {
    tell(async |s| {
        let (film, _file) = s.film(1, 120);
        let look = Look::new(s);
        look.info.program(Program { toolkit: "Toolkit 1".into(), log_path: "~/log.txt".into(), ..Default::default() });
        look.info.window(window());
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        look.info.open();
        let report = look.info.report().await.unwrap();
        assert!(report.starts_with("esseFiN playback info"), "{report}");
        for part in ["Film", "rawvideo", "10.000 fps", "mpv", "Toolkit 1", "1920", "HDMI-A-1"] {
            assert!(report.contains(part), "{part} is missing in {report}");
        }
        assert!(!report.contains(TOKEN), "{report}");

        let (host, video) = look.info.plain_text().await;
        for part in ["esseFiN", "Toolkit 1", "~/log.txt", "HDMI-A-1", "maximised"] {
            assert!(host.contains(part), "{part} is missing in {host}");
        }
        assert!(video.contains("Container: avi"), "{video}");
        assert!(!host.contains(TOKEN) && !video.contains(TOKEN));
    });
}

#[test]
fn pinned_it_comes_back_with_every_video() {
    tell(async |s| {
        let (film, _file) = s.film(1, 120);
        let look = Look::new(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        look.info.toggle_size();
        look.info.toggle_pin();
        look.until("the pin", |i| i.pinned && i.large).await;
        s.player.stop();
        look.until("it goes with the player", |i| !i.open && i.pinned).await;
        s.until("the end", |p| !p.open).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        look.until("it is back", |i| i.open && i.large).await;
        s.plays(&film).await;

        look.info.toggle_pin();
        look.until("no pin", |i| !i.pinned).await;
        s.player.stop();
        s.until("the end", |p| !p.open).await;
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(!look.now().open);
        look.info.open();
        look.until("the size as it was chosen", |i| i.open && i.large).await;
    });
}

#[test]
fn room_for_the_panel_is_given_back() {
    tell(async |s| {
        let (film, _file) = s.film(1, 120);
        let look = Look::new(s);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let margins = async || {
            let mut v = Vec::new();
            for name in ["options/video-margin-ratio-right", "options/sub-use-margins"] {
                v.push(s.player.ask(name).await);
            }
            (v[0].as_f64().unwrap(), v[1].as_bool().unwrap())
        };
        let until = async |right: f64, sub: bool| {
            for _ in 0..200 {
                let now = margins().await;
                if (now.0 - right).abs() < 0.001 && now.1 == sub {
                    return;
                }
                sleep(Duration::from_millis(20)).await;
            }
            panic!("there is {:?}", margins().await);
        };
        let before = margins().await;
        look.info.open_on(Tab::Summary);
        look.info.layout(true, 480.0, 1920.0);
        look.info.toggle_make_room();
        until(0.25, false).await;
        // Too narrow for both.
        look.info.layout(true, 480.0, 800.0);
        until(0.0, before.1).await;
        look.info.layout(true, 480.0, 1920.0);
        until(0.25, false).await;
        look.info.close();
        until(0.0, before.1).await;
    });
}
