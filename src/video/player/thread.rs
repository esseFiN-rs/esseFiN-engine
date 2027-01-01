//! The player's own thread. mpv, the queue and everything that decides live on it, one after the
//! other, so that no two of them ever change something at the same time.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio::time::sleep;

use super::chain;
use super::desk::{Desk, Out, Surroundings};
use super::probe::{Log, Probe};
use super::screen::Place;
use super::snapshot::PlayerEvent;
use super::{Keys, Options, lines, missing};
use crate::jellyfin::events::parse_user_data;
use crate::jellyfin::last_words;
use crate::jellyfin::live::News;
use crate::jellyfin::session::Session;
use crate::settings::desktop::{DesktopSettings, detect_cert_bundle_path};
use crate::video::core::config::{self, OWN_OUTPUT, Opts};
use crate::video::core::{Core, Heard, Start, Task, fonts};
use crate::video::memories::Memories;
use crate::video::together::model::Event;
use crate::video::user_mpv::{UserMpv, disabled_scripts, slash};
use crate::video::world::World;

/// How often the keys that mpv wants are read again: scripts can take some at any time.
const LEARN: Duration = Duration::from_secs(2);
/// The connection is looked at when the home page had its turn, and later when it was long ago.
const AFTER_SIGN_IN: Duration = Duration::from_secs(3);
const LOOK_AHEAD: Duration = Duration::from_secs(60);

pub type Does = Box<dyn FnOnce(&Rc<Desk>) + Send>;

pub enum Work {
    Do(Does),
    /// The same, when it is to play something: without mpv the user hears why nothing comes.
    Play(Does),
    /// The player ends, and says when it has. The server gets so long to hear of it, at most
    /// [`last_words::LIMIT`].
    Close(SyncSender<()>, Duration),
}

/// What the thread shares with the handle.
#[derive(Clone)]
pub struct Shared {
    pub out: Out,
    pub place: Arc<Place>,
    pub keys: Arc<Keys>,
    pub log: Arc<Log>,
    pub kept: Memories,
    /// The program can change the refresh rate of the screen.
    pub changes_display: bool,
}

/// Works until the player is closed, or nobody has it any more.
pub async fn run(session: Arc<Session>, options: Options, shared: Shared, mut work: mpsc::UnboundedReceiver<Work>, me: mpsc::WeakUnboundedSender<Work>) {
    let texts = options.texts;
    let (desk, tasks) = match open(options, &shared) {
        Ok(desk) => {
            let tasks = listen(&desk, &session, me);
            (desk, tasks)
        }
        Err(e) => {
            log::error!("no player: {e:#}");
            let text = missing::why(&e, texts);
            shared.place.set(Err(format!("{e:#}")));
            shared.out.state.send_modify(|s| s.missing = Some(text.clone()));
            return nothing_plays(&shared.out, &text, work).await;
        }
    };
    let (mut done, mut limit) = (None, last_words::LIMIT);
    while let Some(w) = work.recv().await {
        match w {
            Work::Do(f) | Work::Play(f) => f(&desk),
            Work::Close(d, so_long) => {
                (done, limit) = (Some(d), so_long.min(limit));
                break;
            }
        }
    }
    desk.restore_display();
    tokio::join!(desk.group_ends(limit), desk.shut_down(limit));
    drop(tasks);
    // (Whoever still looks sees a player with nothing in it.)
    shared.out.clear();
    shared.keys.set(None);
    shared.place.close();
    let core = desk.ctx.core.clone();
    drop(desk);
    core.quit().await;
    if let Some(d) = done {
        let _ = d.try_send(());
    }
}

async fn nothing_plays(out: &Out, why: &str, mut work: mpsc::UnboundedReceiver<Work>) {
    while let Some(w) = work.recv().await {
        match w {
            Work::Do(_) => {}
            Work::Play(_) => {
                let _ = out.events.send(PlayerEvent::Failed(why.to_owned()));
            }
            Work::Close(done, _) => {
                let _ = done.try_send(());
                return;
            }
        }
    }
}

/// How mpv reaches the server.
pub(super) fn tls(settings: &DesktopSettings) -> anyhow::Result<Opts> {
    let system_bundle = cfg!(not(any(windows, target_os = "macos")));
    let bundle = detect_cert_bundle_path();
    let bundle = bundle.as_deref().and_then(|p| p.to_str());
    config::tls_options(settings.ignore_ssl_errors(), system_bundle, settings.autodetect_cert_bundle(), bundle).map_err(anyhow::Error::msg)
}

fn open(options: Options, shared: &Shared) -> anyhow::Result<Rc<Desk>> {
    let Options { settings, folder, cache, pictures, texts: _, drawn, display, name, mpv: last, dictionaries } = options;
    let s = settings.clone();
    let get = move |section: &str, key: &str| s.get(section, key);
    // What wins, from low to high: mpv's own, the program's start options, the settings, the user's
    // `mpv.conf`, "Extra options".
    let bundled = fonts::install(&cache);
    // (What a program that was killed left there.)
    let listening = cache.join("listen");
    crate::video::listen::clean(&listening);
    let (own, start) = UserMpv::open(&folder, &cache, &disabled_scripts(&get), bundled.as_deref());
    let fonts_dir = start.fonts_dir.or(bundled).map(|d| slash(&d));
    // The output first, so that `video.debug.force_vo` still wins.
    let mut first: Opts = Vec::new();
    if drawn && OWN_OUTPUT {
        first.extend(chain::options());
    } else if drawn {
        first.push(("vo".into(), "libmpv".into()));
    }
    first.extend(start.options);
    let agent = jellyfin_api::user_agent().unwrap_or_else(|| name.clone());
    first.extend(config::host_options(tls(&settings)?, &agent, &settings.get_string("video", "debug.force_vo"), Some(&slash(&cache)), fonts_dir.as_deref()));
    first.extend(last);
    let log = shared.log.clone();
    let heard: Heard = Box::new(move |line| log.hear(line));
    let core = Core::new(&name, Start { options: first, user_options: start.user_options, heard: Some(heard) })?;
    core.apply_settings(&get, None);
    let probe = Probe::new(&core);
    shared.keys.set(Some(core.mpv().clone()));
    shared.place.set(Ok(core.mpv().clone()));
    let events = shared.out.events.clone();
    let say = move |text| {
        let _ = events.send(PlayerEvent::Say(text));
    };
    let ctx = World::new(shared.kept.clone(), core, say);
    Ok(Desk::new(ctx, shared.out.clone(), own, probe, Surroundings { pictures, listening, display, drawn: !drawn || OWN_OUTPUT, keys: shared.keys.clone(), place: shared.place.clone(), log: shared.log.clone(), dictionaries }))
}

/// What comes from outside: settings that change, and the server. It ends with the tasks.
fn listen(desk: &Rc<Desk>, session: &Arc<Session>, me: mpsc::WeakUnboundedSender<Work>) -> Vec<Task> {
    let send = move |f: fn(&Rc<Desk>)| {
        if let Some(me) = me.upgrade() {
            let _ = me.send(Work::Do(Box::new(f)));
        }
    };
    // (Listeners of the settings stay for as long as those: they must not hold the player.)
    let tell = send.clone();
    desk.ctx.settings.on_change(move |section, key, _| {
        if matches!(section, "audio" | "video" | "subtitles" | "other") {
            tell(|d| {
                d.ctx.core.apply_settings(&d.setting(), None);
                d.settings_changed();
                d.lift_subtitles();
                d.follow_lines();
                d.refresh_subtitle_size();
            });
            // What a setting does not say any more is for the appearance again. (These two are only
            // theirs.)
            if matches!(section, "subtitles" | "other") && !matches!(key, "player_scale" | "player_height") {
                tell(Desk::style_subtitles);
            }
        } else if section == lines::SECTION {
            tell(|d| d.follow_lines());
        }
    });
    session.settings.on_change(move |_| {
        send(|d| {
            d.settings_changed();
            d.style_subtitles();
        });
    });
    let (d, mut news, user) = (Rc::downgrade(desk), session.live.listen(), session.user_id());
    let server = Task::new(async move {
        loop {
            let message = match news.recv().await {
                Ok(News::Message(m)) => m,
                // Episodes are covered or shown now.
                Ok(News::Look) => {
                    let Some(d) = d.upgrade() else { return };
                    d.refresh_playing();
                    continue;
                }
                Ok(News::Back) => {
                    let Some(d) = d.upgrade() else { return };
                    d.ctx.playback.connection_changed();
                    continue;
                }
                Ok(News::Marked | News::Arranged) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let Some(d) = d.upgrade() else { return };
                    if let Some(group) = d.group_session() {
                        group.on_missed();
                    }
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if let Some(event) = Event::of(&message) {
                let Some(d) = d.upgrade() else { return };
                if let Some(group) = d.group_session() {
                    group.on_event(event);
                }
                continue;
            }
            if message["MessageType"] != "UserDataChanged" {
                continue;
            }
            let (whose, changes) = parse_user_data(&message["Data"]);
            let Some(d) = d.upgrade() else { return };
            if whose.as_deref() == Some(user.as_str()) {
                d.ctx.playback.apply_user_data(&changes);
                d.refresh_playing();
                d.refresh_queue();
            }
        }
    });
    let learn = desk.every(LEARN, |d| {
        if d.shown(|s| s.open) {
            d.learn_keys();
        }
    });
    desk.learn_keys();
    let d = Rc::downgrade(desk);
    let ahead = Task::new(async move {
        sleep(AFTER_SIGN_IN).await;
        while let Some(d) = d.upgrade() {
            d.ctx.playback.look_ahead().await;
            drop(d);
            sleep(LOOK_AHEAD).await;
        }
    });
    let (d, mut connected) = (Rc::downgrade(desk), session.live.connected());
    let connection = Task::new(async move {
        while connected.changed().await.is_ok() {
            let up = *connected.borrow_and_update();
            let Some(d) = d.upgrade() else { return };
            if let Some(group) = d.group_session() {
                group.on_connection(up);
            }
        }
    });
    let mut tasks = vec![desk.group_begins(), connection, server, learn, ahead];
    if let Some(all) = &desk.dictionaries {
        let (d, mut states) = (Rc::downgrade(desk), all.watch());
        tasks.push(Task::new(async move {
            while states.changed().await.is_ok() {
                let Some(d) = d.upgrade() else { return };
                d.follow_lines();
            }
        }));
    }
    tasks
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use fake_server::film::Film;
    use fake_server::{Answer, Rule, SERVER_ID, TOKEN, USER_ID};
    use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaType};
    use serde_json::json;

    use super::*;
    use crate::jellyfin::connection::{ConnectionMode, ServerInfo};
    use crate::jellyfin::session::save_server;
    use crate::jellyfin::sign_in::{self, SignIn, SignInState};
    use crate::jellyfin::tokens::{MemoryTokens, TokenStore};
    use crate::settings::storage::Storage;
    use crate::text::Texts;
    use crate::video::player::snapshot::Asks;
    use crate::video::stage::{tell, until};

    async fn signed_in(addr: std::net::SocketAddr) -> Arc<Session> {
        let (storage, tokens) = (Storage::in_memory(), Arc::new(MemoryTokens::default()));
        let address = Some(format!("http://{addr}"));
        let mode = Some(ConnectionMode::Manual);
        save_server(&storage, ServerInfo { id: SERVER_ID.into(), manual_address: address, last_connection_mode: mode, user_id: Some(USER_ID.into()), access_token: Some(TOKEN.into()), ..Default::default() });
        tokens.set(SERVER_ID, TOKEN).unwrap();
        let device = jellyfin_api::DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
        let s = SignIn::with(storage, tokens, device, sign_in::Options { look_for_servers: false, ..Default::default() });
        let mut watch = s.watch();
        s.start();
        let state = watch.wait_for(|s| matches!(s, SignInState::SignedIn(_))).await.unwrap().clone();
        let SignInState::SignedIn(session) = state else { unreachable!() };
        session
    }

    /// The server plays item `n` from `film`.
    fn item(fake: &fake_server::Fake, film: &Film, n: u32, kind: BaseItemKind, ticks: i64) -> BaseItemDto {
        let id = format!("{n:032x}");
        let source = json!({ "Id": id, "Protocol": "Http", "IsRemote": true, "Path": film.url, "SupportsDirectPlay": true, "MediaStreams": [{ "Index": 0, "Type": "Video" }] });
        let info = json!({ "MediaSources": [source], "PlaySessionId": "s" });
        fake.rule(Rule { path: format!("/Items/{id}/PlaybackInfo"), answer: Answer::Json(info), ..Default::default() });
        BaseItemDto { id: Some(id), r#type: Some(kind), media_type: Some(MediaType::Video), run_time_ticks: Some(ticks), ..Default::default() }
    }

    async fn with_desk(session: Arc<Session>, story: impl AsyncFnOnce(&Rc<Desk>, &Shared)) {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("essefin-asks-{}-{n}", std::process::id()));
        let mpv = [("vo", "null"), ("ao", "null")].map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec();
        let texts: &'static Texts = Box::leak(Box::new(Texts::with_os_locale(Some("en-us"), Some("en-US"))));
        let options = Options { settings: DesktopSettings::in_memory(), cache: folder.join("cache"), folder: folder.clone(), pictures: None, texts, drawn: false, display: None, name: "test".into(), mpv, dictionaries: None };
        let kept = Memories::new(session, options.settings.clone(), options.texts, options.folder.clone());
        let shared = Shared { out: Out::new(), place: Arc::default(), keys: Arc::default(), log: Arc::default(), kept, changes_display: false };
        let desk = open(options, &shared).unwrap();
        story(&desk, &shared).await;
        desk.shut_down(last_words::LIMIT).await;
        shared.keys.set(None);
        shared.place.close();
        desk.ctx.core.clone().quit().await;
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn it_pauses_when_the_chosen_sound_device_goes() {
        tell(async || {
            let fake = fake_server::start(0).await;
            let film = item(&fake, &Film::new(60), 1, BaseItemKind::Movie, 600_000_000);
            with_desk(signed_in(fake.addr).await, async |desk, shared| {
                let mut said = shared.out.events.subscribe();
                let mut note = || std::iter::from_fn(|| said.try_recv().ok()).filter(|e| *e == PlayerEvent::Say("Paused, because the sound output is gone".into())).count();
                let paused = || desk.ctx.core.mpv().get_bool("pause").unwrap();
                desk.play(vec![film], Default::default());
                until("the film", || desk.ctx.core.has_restarted() && desk.now().is_some_and(|n| n.position > 0.2)).await;
                desk.sound_device_gone();
                assert!(!paused() && note() == 0, "only for who wants that");
                desk.ctx.settings.set("audio", "pause_when_gone", true.into());
                desk.sound_device_gone();
                assert!(paused() && note() == 1);
                until("the pause", || desk.now().is_some_and(|n| n.paused)).await;
                desk.sound_device_gone();
                assert_eq!(note(), 0, "once, and not in a pause");
            })
            .await;
        });
    }

    /// Here and not with the other stories, because it takes an hour of watching.
    #[test]
    fn somebody_who_sleeps_is_asked() {
        let Some(an_hour_ago) = Instant::now().checked_sub(Duration::from_secs(3601)) else {
            eprintln!("skipped, this computer has not run for an hour");
            return;
        };
        tell(async || {
            let fake = fake_server::start(0).await;
            let session = signed_in(fake.addr).await;
            session.settings.set_still_watching_prompt("short");
            let film = Film::new(1);
            let episodes: Vec<_> = (1..=4).map(|n| item(&fake, &film, n, BaseItemKind::Episode, 10_000_000)).collect();
            with_desk(session, async |desk, _| {
                let starts = || fake.seen().iter().filter(|r| r.path == "/Sessions/Playing").count();
                let asked = || desk.shown(|s| s.question.clone()).filter(|q| q.asks == Asks::StillWatching);

                desk.play(episodes, Default::default());
                until("the first", || starts() == 1).await;
                assert!(asked().is_none());
                desk.ctx.playback.watching_since(an_hour_ago);
                until("the question", || asked().is_some()).await;
                assert_eq!(starts(), 2, "two ran by themselves, the third waits");
                let q = asked().unwrap();
                assert_eq!((q.text.as_str(), q.yes.as_str(), q.no.as_deref()), ("Are you still watching?", "Continue watching", Some("Stop watching")));
                desk.answer(q.id, true);
                until("the third", || starts() == 3).await;
                assert!(asked().is_none());
            })
            .await;
        });
    }
}
