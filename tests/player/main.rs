//! The player as a program uses it, against the pretend server and a real mpv. Never a sound and
//! never a window: `vo=null`, `ao=null`. Without libmpv nothing is told.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use essefin_engine::jellyfin::connection::{ConnectionMode, ServerInfo};
use essefin_engine::jellyfin::session::{Session, save_server};
use essefin_engine::jellyfin::sign_in::{self, SignIn, SignInState};
use essefin_engine::jellyfin::tokens::{MemoryTokens, TokenStore};
use essefin_engine::runtime;
use essefin_engine::settings::desktop::DesktopSettings;
use essefin_engine::settings::storage::Storage;
use essefin_engine::text::Texts;
use essefin_engine::video::player::{Around, Asks, Frame, FrameTarget, Menu, Options, PlayOptions, Player, PlayerEvent, PlayerState, Position, Wants};
use essefin_engine::video::queue::RepeatMode;
use essefin_engine::video::user_mpv::forward::Key;
use essefin_engine::video::user_mpv::keys::KeyMods;
use fake_server::film::{Film, How};
use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID};
use jellyfin_api::DeviceInfo;
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaType, PlayMethod};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use tokio::time::sleep;

struct Stage {
    fake: Fake,
    session: Arc<Session>,
    settings: DesktopSettings,
    player: Player,
    state: watch::Receiver<PlayerState>,
    position: watch::Receiver<Position>,
    events: Arc<Mutex<Vec<PlayerEvent>>>,
    folder: Folder,
    /// How long the server takes for what it is asked next.
    delay: Cell<Duration>,
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("essefin-player-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mpv")).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn signed_in(fake: &Fake) -> Arc<Session> {
    let (storage, tokens) = (Storage::in_memory(), Arc::new(MemoryTokens::default()));
    save_server(&storage, ServerInfo {
        id: SERVER_ID.into(),
        manual_address: Some(format!("http://{}", fake.addr)),
        last_connection_mode: Some(ConnectionMode::Manual),
        user_id: Some(USER_ID.into()),
        access_token: Some(TOKEN.into()),
        ..Default::default()
    });
    tokens.set(SERVER_ID, TOKEN).unwrap();
    let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
    let s = SignIn::with(storage, tokens, device, sign_in::Options { look_for_servers: false, ..Default::default() });
    let mut watch = s.watch();
    s.start();
    let state = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| matches!(s, SignInState::SignedIn(_)))).await.expect("signed in in time").unwrap().clone();
    let SignInState::SignedIn(session) = state else { unreachable!() };
    session
}

/// Tells a story with a player. `before`: files of the user in the program's folder.
fn tell_with(before: impl FnOnce(&Folder), story: impl AsyncFnOnce(&Stage)) {
    runtime::handle().block_on(async {
        let fake = fake_server::start(0).await;
        let session = signed_in(&fake).await;
        let folder = Folder::new();
        before(&folder);
        let settings = DesktopSettings::in_memory();
        let texts: &'static Texts = Box::leak(Box::new(Texts::with_os_locale(Some("en-us"), Some("en-US"))));
        let silent = [("vo", "null"), ("ao", "null")].map(|(k, v)| (k.to_owned(), v.to_owned()));
        let options = Options {
            settings: settings.clone(),
            folder: folder.0.clone(),
            cache: folder.0.join("cache"),
            pictures: Some(folder.0.join("pictures")),
            texts,
            drawn: false,
            display: None,
            name: "esseFiN test".into(),
            mpv: silent.to_vec(),
        };
        let player = Player::new(session.clone(), options);
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut heard, all) = (player.events(), events.clone());
        tokio::spawn(async move {
            loop {
                match heard.recv().await {
                    Ok(ev) => all.lock().unwrap().push(ev),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        // (The first question is answered when mpv is there, or never will be.)
        let version = player.ask("mpv-version").await;
        let state = player.watch();
        if let Some(why) = state.borrow().missing.clone() {
            eprintln!("skipped: {why}");
            return;
        }
        assert!(version.as_str().is_some_and(|v| v.starts_with("mpv")));
        let stage = Stage { fake, session, settings, position: player.position(), state, player, events, folder, delay: Cell::default() };
        story(&stage).await;
        assert!(tokio::task::block_in_place(|| stage.player.close(Duration::from_secs(10))), "it ended in time");
    });
}

fn tell(story: impl AsyncFnOnce(&Stage)) {
    tell_with(|_| {}, story);
}

impl Stage {
    /// The server has item `n`: a film of so many seconds.
    fn film(&self, n: u32, secs: usize) -> (BaseItemDto, Film) {
        let film = Film::new(secs);
        let item = BaseItemDto {
            id: Some(format!("{n:032x}")),
            name: Some(format!("Film {n}")),
            r#type: Some(BaseItemKind::Movie),
            media_type: Some(MediaType::Video),
            production_year: Some(2020),
            run_time_ticks: Some(secs as i64 * 10_000_000),
            ..Default::default()
        };
        self.source(n, &film, |_| {});
        (item, film)
    }

    fn source(&self, n: u32, film: &Film, change: impl FnOnce(&mut Value)) {
        let mut source = json!({
            "Id": format!("{n:032x}"), "Protocol": "Http", "IsRemote": true, "Path": film.url, "Container": "y4m", "Name": "Film",
            "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true,
            "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": -1, "HasSegments": true,
            "MediaStreams": [
                { "Index": 0, "Type": "Video", "Codec": "rawvideo", "RealFrameRate": 23.976, "BitRate": 9_000_000 },
                { "Index": 1, "Type": "Audio", "Codec": "aac", "IsDefault": true, "DisplayTitle": "English - AAC" },
                { "Index": 2, "Type": "Audio", "Codec": "aac", "DisplayTitle": "French - AAC" },
                { "Index": 3, "Type": "Subtitle", "Codec": "srt", "DisplayTitle": "English - SUBRIP" },
                { "Index": 4, "Type": "Subtitle", "Codec": "srt", "DisplayTitle": "German - SUBRIP" }
            ]
        });
        change(&mut source);
        self.answer(&format!("/Items/{n:032x}/PlaybackInfo"), json!({ "MediaSources": [source], "PlaySessionId": "s" }));
    }

    fn answer(&self, path: &str, answer: Value) {
        self.fake.rule(Rule { path: path.into(), answer: Answer::Json(answer), delay: self.delay.get(), ..Default::default() });
    }

    fn episode(&self, n: u32, secs: usize) -> BaseItemDto {
        let (item, _) = self.film(n, secs);
        let item = BaseItemDto {
            r#type: Some(BaseItemKind::Episode),
            series_name: Some("Halls".into()),
            series_id: Some("5e".repeat(16)),
            parent_index_number: Some(1),
            index_number: Some(n as i32),
            ..item
        };
        self.answer(&format!("/Items/{n:032x}"), serde_json::to_value(&item).unwrap());
        self.film(n, secs);
        item
    }

    fn now(&self) -> PlayerState {
        self.state.borrow().clone()
    }

    fn at(&self) -> f64 {
        self.position.borrow().at
    }

    async fn until(&self, what: &str, is_so: impl Fn(&PlayerState) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !is_so(&self.now()) {
            assert!(Instant::now() < end, "waited for {what}; at {}, events {:?}, there is {:#?}", self.at(), self.events.lock().unwrap(), self.now());
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// A film plays: its picture is there and the time goes on.
    async fn plays(&self, item: &BaseItemDto) {
        self.until("the film", |s| s.cover.is_none() && s.playing.as_ref().is_some_and(|p| p.item.id == item.id) && self.at() > 0.1).await;
    }

    async fn event(&self, what: &str, is_it: impl Fn(&PlayerEvent) -> bool) -> PlayerEvent {
        self.until(what, |_| self.events.lock().unwrap().iter().any(&is_it)).await;
        self.events.lock().unwrap().iter().find(|e| is_it(e)).cloned().unwrap()
    }

    fn told(&self, path: &str) -> Vec<Value> {
        self.fake.seen().iter().filter(|r| r.path == path).map(|r| serde_json::from_str(&r.body).unwrap_or_default()).collect()
    }
}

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
fn tracks_are_listed_and_chosen() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let names = |p: &PlayerState| p.tracks.audio.iter().map(|t| (t.name.clone(), t.chosen)).collect::<Vec<_>>();
        assert_eq!(names(&s.now()), [("English - AAC".to_owned(), true), ("French - AAC".to_owned(), false)]);
        assert_eq!(s.now().tracks.subtitles.iter().map(|t| (t.index, t.chosen)).collect::<Vec<_>>(), [(-1, true), (3, false), (4, false)]);
        s.player.set_audio(2);
        s.until("French", |p| p.tracks.audio[1].chosen).await;
        s.player.press(essefin_engine::video::player::keys::PlayerKey::Audio, false);
        s.until("English again", |p| p.tracks.audio[0].chosen).await;
        s.event("its name", |e| matches!(e, PlayerEvent::Flash { icon: "audiotrack", text, .. } if text == "English - AAC")).await;

        // A subtitle file of this computer.
        let file = s.folder.0.join("Film.en.srt");
        std::fs::write(&file, "1\n00:00:00,000 --> 00:00:59,000\nHello\n").unwrap();
        s.player.add_subtitles(file);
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

#[test]
fn the_menu_has_every_row_and_does_what_it_says() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        assert!(s.player.menu(Menu::Settings).await.is_empty());
        s.player.around(Around { mini: true, touch: true, ..Default::default() });
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let rows = s.player.menu(Menu::Settings).await;
        let first: Vec<_> = rows.iter().filter(|r| r.parent.is_empty()).map(|r| r.id.as_str()).collect();
        assert_eq!(first, ["quality", "speed", "skip", "aspect", "repeat", "frame", "sleep", "mini", "lock", "shortcuts", "stats", "reset"]);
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
        s.player.choose("shortcuts".into());
        s.event("the list of keys", |e| *e == PlayerEvent::Wants(Wants::Shortcuts)).await;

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
        // Whatever comes after that does nothing.
        s.player.play(vec![film], PlayOptions::default());
    });
}

#[test]
fn a_mark_from_elsewhere_shows() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(!s.now().playing.unwrap().favorite);
        let end = Instant::now() + Duration::from_secs(5);
        while s.fake.sockets() == 0 && Instant::now() < end {
            sleep(Duration::from_millis(10)).await;
        }
        s.fake.push(json!({ "MessageType": "UserDataChanged", "Data": { "UserId": USER_ID, "UserDataList": [{ "ItemId": film.id, "IsFavorite": true }] } }));
        s.until("the heart", |p| p.playing.as_ref().is_some_and(|p| p.favorite)).await;
    });
}
