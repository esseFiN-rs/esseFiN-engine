//! What the parts of the player share on its thread.

use std::cell::Cell;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use jellyfin_api::models::{BaseItemDto, MediaStreamType};
use media_rules::ids::Who;
use media_rules::tracks::{Chosen, OwnChoice, choose_audio, choose_subtitle};

use super::core::Core;
use super::core::tracks::map_stream;
use super::manager::{Carried, Deps, Manager};
use super::show_memory::{self, Book};
use super::{own_subtitles, play_settings, subtitle_match, subtitle_offset};
use crate::jellyfin::session::Session;
use crate::settings::app::AppSettings;
use crate::settings::desktop::DesktopSettings;
use crate::text::Texts;

pub struct World {
    pub session: Arc<Session>,
    pub settings: DesktopSettings,
    pub texts: &'static Texts,
    pub core: Core,
    pub playback: Manager,
    /// Subtitle files the user added.
    pub own: own_subtitles::Store,
    pub memory: show_memory::Memory,
    pub offsets: subtitle_offset::Playing,
    /// The match that finds the offset by itself.
    pub matching: subtitle_match::State,
    pub last_input: Cell<Instant>,
    /// In pixels, 0 when it is not known.
    pub screen_width: Cell<i32>,
    /// The picture is covered until the first frame of what was loaded last.
    pub covered: Cell<bool>,
    /// The second subtitle line; -1 is one that was switched off.
    second: Cell<Option<i32>>,
    /// The one to switch on when the file is open.
    second_waits: Cell<Option<i32>>,
    say: Box<dyn Fn(String)>,
}

impl World {
    /// `folder`: where this user's choices and files are kept. `say`: tells a short message.
    pub fn new(
        session: Arc<Session>,
        settings: DesktopSettings,
        texts: &'static Texts,
        folder: &Path,
        core: Core,
        say: impl Fn(String) + 'static,
    ) -> Rc<Self> {
        Rc::new_cyclic(|ctx: &Weak<World>| {
            let playback = Manager::new(core.clone(), deps(ctx));
            playback.attach(ctx.clone());
            Self {
                session,
                settings,
                texts,
                core,
                playback,
                own: own_subtitles::Store::open(folder.join("subtitles")),
                memory: show_memory::Memory::new(Rc::new(Book::open(folder.join("shows.json")))),
                offsets: Default::default(),
                matching: Default::default(),
                last_input: Cell::new(Instant::now()),
                screen_width: Cell::new(0),
                covered: Cell::default(),
                second: Cell::default(),
                second_waits: Cell::default(),
                say: Box::new(say),
            }
        })
    }

    pub fn app(&self) -> &AppSettings {
        self.session.settings.app()
    }

    /// Whose values are kept and read.
    pub fn who(&self) -> Option<Who> {
        let who = Who { server: self.session.server.id.clone(), user: self.session.user_id() };
        Some(who).filter(|w| !w.server.is_empty() && !w.user.is_empty())
    }

    pub fn say(&self, text: String) {
        (self.say)(text);
    }

    /// The stream index of the second subtitle line.
    pub fn second_line(&self) -> Option<i32> {
        self.second.get().filter(|i| *i >= 0)
    }

    /// Another second subtitle line, or none (-1).
    pub fn set_second_line(&self, index: i32) {
        // While the file is opening mpv would forget it, or show the track that has its number in
        // the file before.
        let opens = self.covered.get() && !self.core.has_restarted();
        self.second_waits.set(Some(index).filter(|i| opens && *i >= 0));
        let had = self.second.replace(Some(index)).filter(|i| *i >= 0);
        if opens || (index < 0 && had.is_none()) {
            return;
        }
        let Some(n) = self.playback.now_playing() else { return };
        let streams = n.source.media_streams.clone().unwrap_or_default();
        let track = map_stream(&streams, MediaStreamType::Subtitle, Some(index).filter(|i| *i >= 0), Some(&n.stream.play_method));
        self.core.select_secondary_sub(&track);
    }

    /// Something starts. `same`: what plays, with another stream: its second line comes back.
    /// Otherwise the one remembered for its show comes.
    pub fn second_line_starts(&self, same: bool) {
        let before = self.second.take().filter(|i| *i >= 0).or(self.second_waits.get());
        self.second_waits.set(if same { before } else { show_memory::second(self) });
    }

    /// The file is open: a second line that waits for it comes on.
    pub fn restore_second_line(&self) {
        // (Not when another one was chosen meanwhile.)
        if let Some(i) = self.second_waits.take()
            && self.second.get().is_none_or(|now| now == i)
        {
            self.set_second_line(i);
        }
    }

    /// The audio and the subtitle track an item starts with when the user picked none
    /// (`media_rules::tracks`). `source`: the version, when it is known.
    pub fn choose_tracks(&self, item: &BaseItemDto, source: Option<&str>, carried: Carried) -> (Chosen, Chosen) {
        let sources = item.media_sources.as_deref().unwrap_or_default();
        let version = sources.iter().find(|s| source.is_some() && s.id.as_deref() == source).or(sources.first().filter(|_| source.is_none()));
        let id = source.or(version.and_then(|s| s.id.as_deref()));
        let mut streams = version.and_then(|s| s.media_streams.clone()).unwrap_or_default();
        let own = own_subtitles::choice(self, item, id);
        // (An empty list stays one: the server has not named the streams yet.)
        if !streams.is_empty() {
            streams.extend(own_subtitles::streams(self, item, id));
        }
        let show = show_memory::load(self, item).unwrap_or_default();
        (
            choose_audio(None, show.audio.as_ref(), carried.audio, &streams),
            choose_subtitle(None, own, show.subtitle.as_ref(), carried.subtitle, &streams),
        )
    }
}

/// What the manager asks for, from here.
fn deps(ctx: &Weak<World>) -> Deps {
    let world = || {
        let ctx = ctx.clone();
        move || ctx.upgrade()
    };
    let (api, settings, volume, own, choose, speed) = (world(), world(), world(), world(), world(), world());
    Deps {
        api: Box::new(move || api().map(|c| c.session.client.clone())),
        settings: Box::new(move || settings().map(|c| play_settings::read(&c)).unwrap_or_default()),
        save_volume: Box::new(move |v| {
            if let Some(c) = volume() {
                c.app().set("volume", Some(&v.to_string()), None);
            }
        }),
        own_streams: Box::new(move |item, source| {
            if let Some(c) = own() {
                own_subtitles::inject(&c, item, source);
            }
        }),
        choose: Box::new(move |item, source, carried| match choose() {
            Some(c) => c.choose_tracks(item, source, carried),
            None => (choose_audio(None, None, None, &[]), choose_subtitle(None, OwnChoice::None, None, None, &[])),
        }),
        show_speed: Box::new(move |item| show_memory::speed(&*speed()?, item)),
    }
}
