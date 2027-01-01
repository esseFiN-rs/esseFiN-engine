//! A signed-in session, a player and films, for a story.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use essefin_engine::dictionaries::Dictionaries;
use essefin_engine::jellyfin::connection::{ConnectionMode, ServerInfo};
use essefin_engine::jellyfin::session::{Session, save_server};
use essefin_engine::jellyfin::sign_in::{self, SignIn, SignInState};
use essefin_engine::jellyfin::tokens::{MemoryTokens, TokenStore};
use essefin_engine::runtime;
use essefin_engine::settings::desktop::DesktopSettings;
use essefin_engine::settings::storage::Storage;
use essefin_engine::text::Texts;
use essefin_engine::video::player::{Options, Player, PlayerEvent, PlayerState, Position};
use fake_server::film::Film;
use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID};
use jellyfin_api::DeviceInfo;
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaType};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use tokio::time::sleep;

pub struct Stage {
    pub fake: Fake,
    pub sign_in: SignIn,
    pub session: Arc<Session>,
    pub settings: DesktopSettings,
    pub player: Player,
    pub state: watch::Receiver<PlayerState>,
    pub position: watch::Receiver<Position>,
    pub events: Arc<Mutex<Vec<PlayerEvent>>>,
    pub folder: Folder,
    /// With a real one in it, if the tests were told where one is.
    pub dictionaries: Option<Dictionaries>,
    /// How long the server takes for what it is asked next.
    pub delay: Cell<Duration>,
}

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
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

pub async fn signed_in(fake: &Fake, device: &str) -> (SignIn, Arc<Session>) {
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
    let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: device.into(), version: "0".into() };
    let s = SignIn::with(storage, tokens, device, sign_in::Options { look_for_servers: false, ..Default::default() });
    let mut watch = s.watch();
    s.start();
    let state = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| matches!(s, SignInState::SignedIn(_)))).await.expect("signed in in time").unwrap().clone();
    let SignInState::SignedIn(session) = state else { unreachable!() };
    (s, session)
}

pub fn options(settings: &DesktopSettings, folder: &Folder, drawn: bool) -> Options {
    let texts: &'static Texts = Box::leak(Box::new(Texts::with_os_locale(Some("en-us"), Some("en-US"))));
    let picture = if drawn { ("hwdec", "no") } else { ("vo", "null") };
    let silent = [picture, ("ao", "null")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    Options {
        settings: settings.clone(),
        folder: folder.0.clone(),
        cache: folder.0.join("cache"),
        pictures: Some(folder.0.join("pictures")),
        texts,
        drawn,
        display: None,
        name: "esseFiN test".into(),
        dictionaries: None,
        mpv: silent.to_vec(),
    }
}

/// Tells a story with a player. `before`: files of the user in the program's folder. `drawn`: the
/// story brings the screen.
fn tell_all(drawn: bool, before: impl FnOnce(&Folder), story: impl AsyncFnOnce(&Stage)) {
    runtime::handle().block_on(async {
        let fake = fake_server::start(0).await;
        let folder = Folder::new();
        before(&folder);
        let Some(stage) = Stage::new(fake, "t", folder, drawn).await else { return };
        story(&stage).await;
        assert!(tokio::task::block_in_place(|| stage.player.close(Duration::from_secs(10))), "it ended in time");
    });
}

pub fn tell_with(before: impl FnOnce(&Folder), story: impl AsyncFnOnce(&Stage)) {
    tell_all(false, before, story);
}

pub fn tell(story: impl AsyncFnOnce(&Stage)) {
    tell_all(false, |_| {}, story);
}

pub fn tell_drawn(story: impl AsyncFnOnce(&Stage)) {
    tell_all(true, |_| {}, story);
}

impl Stage {
    /// None: there is no mpv.
    async fn new(fake: Fake, device: &str, folder: Folder, drawn: bool) -> Option<Self> {
        let (sign_in, session) = signed_in(&fake, device).await;
        let settings = DesktopSettings::in_memory();
        let dictionaries = std::env::var_os("JAPANESE_TEST_DICT").and_then(|one| {
            let all = PathBuf::from(one).parent()?.to_owned();
            Some(Dictionaries::with(session.settings.app().clone(), all, |_, _, _| anyhow::bail!("none is fetched here")))
        });
        let options = Options { dictionaries: dictionaries.clone(), ..options(&settings, &folder, drawn) };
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
            return None;
        }
        assert!(version.as_str().is_some_and(|v| v.starts_with("mpv")));
        Some(Stage { fake, sign_in, session, settings, position: player.position(), state, player, events, folder, dictionaries, delay: Cell::default() })
    }

    /// Somebody else with a player of their own, at the same server.
    pub async fn another(&self, device: &str) -> Stage {
        Self::new(self.fake.clone(), device, Folder::new(), false).await.unwrap()
    }

    /// The server has item `n`: a film of so many seconds.
    pub fn film(&self, n: u32, secs: usize) -> (BaseItemDto, Film) {
        let film = Film::with_sound(secs);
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

    /// The same without any sound.
    pub fn silent_film(&self, n: u32, secs: usize) -> (BaseItemDto, Film) {
        let (item, _) = self.film(n, secs);
        let film = Film::new(secs);
        self.source(n, &film, |v| {
            v["MediaStreams"].as_array_mut().unwrap().truncate(1);
            v.as_object_mut().unwrap().remove("DefaultAudioStreamIndex");
        });
        (item, film)
    }

    pub fn source(&self, n: u32, film: &Film, change: impl FnOnce(&mut Value)) {
        let mut source = json!({
            "Id": format!("{n:032x}"), "Protocol": "Http", "IsRemote": true, "Path": film.url, "Container": "avi", "Name": "Film",
            "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true,
            "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": -1, "HasSegments": true,
            "MediaStreams": [
                { "Index": 0, "Type": "Video", "Codec": "rawvideo", "RealFrameRate": 23.976, "BitRate": 9_000_000 },
                { "Index": 1, "Type": "Audio", "Codec": "pcm_s16le", "IsDefault": true, "DisplayTitle": "English - PCM" },
                { "Index": 2, "Type": "Audio", "Codec": "pcm_s16le", "DisplayTitle": "French - PCM" },
                { "Index": 3, "Type": "Subtitle", "Codec": "srt", "DisplayTitle": "English - SUBRIP" },
                { "Index": 4, "Type": "Subtitle", "Codec": "srt", "DisplayTitle": "German - SUBRIP" }
            ]
        });
        change(&mut source);
        self.answer(&format!("/Items/{n:032x}/PlaybackInfo"), json!({ "MediaSources": [source], "PlaySessionId": "s" }));
    }

    pub fn answer(&self, path: &str, answer: Value) {
        self.fake.rule(Rule { path: path.into(), answer: Answer::Json(answer), delay: self.delay.get(), ..Default::default() });
    }

    pub fn episode(&self, n: u32, secs: usize) -> BaseItemDto {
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

    pub fn now(&self) -> PlayerState {
        self.state.borrow().clone()
    }

    pub fn at(&self) -> f64 {
        self.position.borrow().at
    }

    pub async fn until(&self, what: &str, is_so: impl Fn(&PlayerState) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !is_so(&self.now()) {
            assert!(Instant::now() < end, "waited for {what}; at {}, events {:?}, there is {:#?}", self.at(), self.events.lock().unwrap(), self.now());
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// A film plays: its picture is there and the time goes on.
    pub async fn plays(&self, item: &BaseItemDto) {
        self.until("the film", |s| s.cover.is_none() && s.playing.as_ref().is_some_and(|p| p.item.id == item.id) && self.at() > 0.1).await;
    }

    pub async fn event(&self, what: &str, is_it: impl Fn(&PlayerEvent) -> bool) -> PlayerEvent {
        self.until(what, |_| self.events.lock().unwrap().iter().any(&is_it)).await;
        self.events.lock().unwrap().iter().find(|e| is_it(e)).cloned().unwrap()
    }

    pub fn told(&self, path: &str) -> Vec<Value> {
        self.fake.seen().iter().filter(|r| r.path == path).map(|r| serde_json::from_str(&r.body).unwrap_or_default()).collect()
    }
}
