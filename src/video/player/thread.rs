//! The player's own thread. mpv, the queue and everything that decides live on it, one after the
//! other, so that no two of them ever change something at the same time.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};

use super::desk::{Desk, Out, Surroundings};
use super::probe::{Log, Probe};
use super::screen::Place;
use super::snapshot::PlayerEvent;
use super::{Keys, Options};
use crate::jellyfin::events::parse_user_data;
use crate::jellyfin::live::News;
use crate::jellyfin::session::Session;
use crate::settings::desktop::{DesktopSettings, detect_cert_bundle_path};
use crate::video::core::config::{self, Opts};
use crate::video::core::{Core, Heard, Start, Task, fonts};
use crate::video::user_mpv::{UserMpv, disabled_scripts, slash};
use crate::video::world::World;

/// How often the keys that mpv wants are read again: scripts can take some at any time.
const LEARN: Duration = Duration::from_secs(2);

pub type Does = Box<dyn FnOnce(&Rc<Desk>) + Send>;

pub enum Work {
    Do(Does),
    /// The same, when it is to play something: without mpv the user hears why nothing comes.
    Play(Does),
    /// The player ends, and says when it has.
    Close(SyncSender<()>),
}

/// What the thread shares with the handle.
#[derive(Clone)]
pub struct Shared {
    pub out: Out,
    pub place: Arc<Place>,
    pub keys: Arc<Keys>,
    pub log: Arc<Log>,
}

/// Works until the player is closed, or nobody has it any more.
pub async fn run(session: Arc<Session>, options: Options, shared: Shared, mut work: mpsc::UnboundedReceiver<Work>, me: mpsc::WeakUnboundedSender<Work>) {
    let texts = options.texts;
    let (desk, tasks) = match open(&session, options, &shared) {
        Ok(desk) => {
            let tasks = listen(&desk, &session, me);
            (desk, tasks)
        }
        Err(e) => {
            log::error!("no player: {e:#}");
            let text = texts.tr_args("PlayerMissing", &[&format!("{e:#}")]);
            shared.place.set(Err(format!("{e:#}")));
            shared.out.state.send_modify(|s| s.missing = Some(text.clone()));
            return nothing_plays(&shared.out, &text, work).await;
        }
    };
    let mut done = None;
    while let Some(w) = work.recv().await {
        match w {
            Work::Do(f) | Work::Play(f) => f(&desk),
            Work::Close(d) => {
                done = Some(d);
                break;
            }
        }
    }
    drop(tasks);
    desk.restore_display();
    desk.shut_down().await;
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
            Work::Close(done) => {
                let _ = done.try_send(());
                return;
            }
        }
    }
}

/// How mpv reaches the server.
fn tls(settings: &DesktopSettings) -> anyhow::Result<Opts> {
    let system_bundle = cfg!(not(any(windows, target_os = "macos")));
    let bundle = detect_cert_bundle_path();
    let bundle = bundle.as_deref().and_then(|p| p.to_str());
    config::tls_options(settings.ignore_ssl_errors(), system_bundle, settings.autodetect_cert_bundle(), bundle).map_err(anyhow::Error::msg)
}

fn open(session: &Arc<Session>, options: Options, shared: &Shared) -> anyhow::Result<Rc<Desk>> {
    let Options { settings, folder, cache, pictures, texts, drawn, display, name, mpv: last } = options;
    let s = settings.clone();
    let get = move |section: &str, key: &str| s.get(section, key);
    // What wins, from low to high: mpv's own, the program's start options, the settings, the user's
    // `mpv.conf`, "Extra options".
    let bundled = fonts::install(&cache);
    let (own, start) = UserMpv::open(&folder, &cache, &disabled_scripts(&get), bundled.as_deref());
    let fonts_dir = start.fonts_dir.or(bundled).map(|d| slash(&d));
    // The output first, so that `video.debug.force_vo` still wins.
    let mut first: Opts = Vec::new();
    if drawn {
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
    let ctx = World::new(session.clone(), settings, texts, &folder, core, say);
    Ok(Desk::new(ctx, shared.out.clone(), own, probe, Surroundings { pictures, display, drawn: !drawn, keys: shared.keys.clone() }))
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
    desk.ctx.settings.on_change(move |section, _, _| {
        if matches!(section, "audio" | "video" | "subtitles" | "other") {
            tell(|d| {
                d.ctx.core.apply_settings(&d.setting(), None);
                d.settings_changed();
                d.lift_subtitles();
            });
        }
    });
    session.settings.on_change(move |_| {
        send(|d| {
            d.settings_changed();
            if d.now().is_some() {
                d.ctx.playback.apply_subtitle_style();
                d.lift_subtitles();
            }
        });
    });
    let (d, mut news, user) = (Rc::downgrade(desk), session.live.listen(), session.user_id());
    let server = Task::new(async move {
        loop {
            let message = match news.recv().await {
                Ok(News::Message(m)) => m,
                Ok(News::Back) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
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
    vec![server, learn]
}
