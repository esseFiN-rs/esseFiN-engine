//! The player on its own thread: what happens in mpv and in the queue becomes what an interface
//! shows ([`PlayerState`]), and what the user does goes the other way.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use japanese::shown::Shown;
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaStreamType, MediaType, PlayMethod};
use media_rules::volume::Wheel;
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use super::config::{self, ConfigState};
use super::display::Display;
use super::frame::Jobs;
use super::matching::Before;
use super::offers::Offers;
use super::info::{self, InfoState};
use super::probe::{Log, Probe};
use super::screen::Place;
use super::skips::SkipChain;
use super::snapshot::*;
use super::visit::Visit;
use super::finder::{self, FinderState};
use super::{Keys, failed, group, lines, rules, sleep, tracks};
use crate::dictionaries::Dictionaries;
use crate::jellyfin::images;
use crate::jellyfin::items;
use crate::jellyfin::live::News;
use crate::text::format;
use crate::video::core::sound::device_choices;
use crate::video::core::{CoreEvent, LoadGate, PlaybackState, Task, every, later};
use crate::video::manager::{Manager, NowPlaying, PlaybackEvent, Removed};
use crate::video::reporting::secs_to_ticks;
use crate::video::together::session::State as GroupState;
use crate::video::user_mpv::UserMpv;
use crate::video::world::World;
use crate::video::{audio_delay, play_settings, show_memory, subtitle_offset};

/// The position is told this often at most.
const TELL_TIME: Duration = Duration::from_millis(200);
/// A wait for data shorter than this is not shown.
const BUFFERING_AFTER: Duration = Duration::from_millis(500);
/// What was asked for shows a sign when it takes longer than this.
const SIGN_AFTER: Duration = Duration::from_millis(300);
/// After this a covered picture says that it goes on.
const LONG: Duration = Duration::from_secs(4);
/// A reset whose picture has not come yet: asked again it does nothing for this long (a held key
/// would start over and over), then a stuck one can be reset again.
const RESET_AGAIN: Duration = Duration::from_secs(5);
/// "Fetching", and the tracks after a choice that lands a moment later.
const TRACKS_AGAIN: Duration = Duration::from_millis(250);

/// Where the player tells.
#[derive(Clone)]
pub struct Out {
    pub state: watch::Sender<PlayerState>,
    pub position: watch::Sender<Position>,
    pub finder: watch::Sender<FinderState>,
    pub info: watch::Sender<InfoState>,
    pub config: watch::Sender<ConfigState>,
    pub lines: watch::Sender<Arc<Shown>>,
    pub group: watch::Sender<GroupState>,
    pub events: broadcast::Sender<PlayerEvent>,
}

impl Out {
    pub fn new() -> Self {
        Self {
            state: watch::channel(Self::nothing()).0,
            position: watch::channel(Position::default()).0,
            finder: watch::channel(FinderState::default()).0,
            info: watch::channel(InfoState::default()).0,
            config: watch::channel(ConfigState::default()).0,
            lines: watch::channel(Arc::default()).0,
            group: watch::channel(GroupState::default()).0,
            events: broadcast::channel(64).0,
        }
    }

    fn nothing() -> PlayerState {
        PlayerState { speed: 1.0, brightness: 100.0, ..Default::default() }
    }

    /// Nothing plays, and nothing will.
    pub fn clear(&self) {
        self.state.send_replace(Self::nothing());
        self.position.send_replace(Position::default());
        self.finder.send_replace(FinderState::default());
        self.info.send_replace(InfoState::default());
        self.config.send_replace(ConfigState::default());
        self.lines.send_replace(Arc::default());
        self.group.send_replace(GroupState::default());
    }
}

/// What the interface told of itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Around {
    /// The window fills its screen.
    pub fullscreen: bool,
    /// The controls are on the screen: a skip button stays with them, subtitles make room.
    pub controls: bool,
    /// The controls take this much of the lower edge, of a picture that is so high (the same pixels).
    pub clearance: (f64, f64),
    /// A menu or a dialog is open: Up Next waits.
    pub menu: bool,
    /// It can show the video in a small window, and it has a screen to touch: rows of the menu.
    pub mini: bool,
    pub touch: bool,
    /// Its page of statistics is open.
    pub statistics: bool,
    /// The rows of [`Timing`] are open: how a match ends stands there, and needs no message.
    pub timing: bool,
    /// It draws Japanese subtitles now ([`Player::lines`](super::Player::lines)). Otherwise mpv does.
    pub lines: bool,
}

/// What the program gives the player at its start.
pub struct Surroundings {
    /// Where saved frames go when no folder is set.
    pub pictures: Option<PathBuf>,
    /// For what is heard of a video.
    pub listening: PathBuf,
    pub display: Option<Box<dyn Display>>,
    /// The picture needs no [`Screen`](super::Screen).
    pub drawn: bool,
    pub keys: Arc<Keys>,
    pub place: Arc<Place>,
    pub log: Arc<Log>,
    pub dictionaries: Option<Dictionaries>,
}

pub struct Desk {
    pub(super) ctx: Rc<World>,
    pub(super) out: Out,
    pub(super) me: Weak<Desk>,
    pub(super) own: UserMpv,
    pub(super) pictures: Option<PathBuf>,
    pub(super) listening: PathBuf,
    pub(super) around: Cell<Around>,
    pub(super) offers: Offers,
    pub(super) sleep: sleep::State,
    pub(super) failed: failed::State,
    pub(super) group: group::Holder,
    pub(super) finder: finder::Holder,
    pub(super) info: info::Holder,
    pub(super) config: config::Holder,
    pub(super) lines: lines::Holder,
    pub(super) dictionaries: Option<Dictionaries>,
    pub(super) place: Arc<Place>,
    pub(super) log: Arc<Log>,
    /// The program draws the picture with a [`Screen`](super::Screen).
    pub(super) screened: bool,
    pub(super) visit: RefCell<Visit>,
    pub(super) stale: RefCell<Vec<String>>,
    pub(super) skips: RefCell<SkipChain>,
    pub(super) probe: Rc<Probe>,
    pub(super) jobs: RefCell<Jobs>,
    /// The screen, when its rate can follow the video.
    pub(super) display: Option<Box<dyn Display>>,
    /// Its rate before the first video changed it.
    pub(super) rate_before: Cell<Option<f64>>,
    keys: Arc<Keys>,
    pub(super) wheel: RefCell<Wheel>,
    /// An entry of the queue that was just taken out.
    removed: RefCell<Option<Removed>>,
    /// When the place to draw went last, and mpv's number of the video track that was drawn.
    pub(super) place_went: Cell<Option<Instant>>,
    pub(super) video_track: Cell<Option<i64>>,
    /// A file waits for a place to draw.
    pub(super) gate: RefCell<Option<LoadGate>>,
    /// There is a place to draw, or none is needed.
    pub(super) drawn: Cell<bool>,
    /// The choices for a show that were just forgotten.
    pub(super) forgotten: RefCell<Option<(BaseItemDto, media_rules::show::Show)>>,
    /// What a match of the subtitles changed last.
    pub(super) moved: RefCell<Option<Before>>,
    /// The subtitle that was on last, for its key.
    pub(super) last_subtitle: Cell<Option<i32>>,
    /// Where a seek goes, and since when.
    pub(super) sought: Cell<Option<(f64, bool, Instant)>>,
    /// Since when a reset runs.
    reset_at: Cell<Option<Instant>>,
    buffered: RefCell<Vec<(f64, f64)>>,
    told_time: Cell<Option<Instant>>,
    waiting: RefCell<Option<Task>>,
    /// The id of what was clicked last, and the time until its sign shows.
    clicked: RefCell<String>,
    sign: RefCell<Option<Task>>,
    /// How often in a row the position moved under a cover, and under one of another item.
    seen: Cell<(u32, u32)>,
    covered_at: Cell<Option<Instant>>,
    clock: RefCell<Option<Task>>,
    /// The subtitles are where they belong without controls (a frame is saved).
    pub(super) unlifted: Cell<bool>,
    subtitle: Cell<Option<i32>>,
}

impl Desk {
    pub fn new(ctx: Rc<World>, out: Out, own: UserMpv, probe: Rc<Probe>, surroundings: Surroundings) -> Rc<Self> {
        let Surroundings { pictures, listening, display, drawn, keys, place, log, dictionaries } = surroundings;
        let desk = Rc::new_cyclic(|me: &Weak<Desk>| Self {
            ctx,
            out,
            me: me.clone(),
            own,
            pictures,
            listening,
            around: Cell::default(),
            offers: Offers::default(),
            sleep: Default::default(),
            failed: Default::default(),
            group: Default::default(),
            finder: Default::default(),
            info: Default::default(),
            config: Default::default(),
            lines: Default::default(),
            dictionaries,
            place,
            log,
            screened: !drawn,
            visit: Default::default(),
            stale: Default::default(),
            skips: Default::default(),
            probe,
            jobs: Default::default(),
            display,
            rate_before: Cell::default(),
            keys,
            wheel: RefCell::default(),
            removed: Default::default(),
            place_went: Cell::default(),
            video_track: Cell::default(),
            gate: Default::default(),
            drawn: Cell::new(drawn),
            forgotten: Default::default(),
            moved: Default::default(),
            last_subtitle: Cell::default(),
            sought: Cell::default(),
            reset_at: Cell::default(),
            buffered: Default::default(),
            told_time: Cell::default(),
            waiting: Default::default(),
            clicked: Default::default(),
            sign: Default::default(),
            seen: Cell::default(),
            covered_at: Cell::default(),
            clock: Default::default(),
            unlifted: Cell::default(),
            subtitle: Cell::default(),
        });
        let me = desk.me.clone();
        desk.ctx.core.set_first(move |ev| me.upgrade().is_some_and(|d| info::takes(&d, ev) || d.probe.takes(ev)));
        info::start(&desk);
        let me = desk.me.clone();
        desk.ctx.core.subscribe(move |ev| {
            if let Some(d) = me.upgrade() {
                d.on_core(ev);
            }
        });
        let me = desk.me.clone();
        desk.ctx.core.set_on_load_hook(move |gate| {
            if let Some(d) = me.upgrade() {
                d.before_load(gate);
            }
        });
        let me = desk.me.clone();
        desk.ctx.playback.subscribe(move |ev| {
            if let Some(d) = me.upgrade() {
                show_memory::on_event(&d.ctx, ev);
                d.display_follows(ev);
                d.on_playback(ev);
            }
        });
        desk.volume_changed(desk.ctx.core.volume(), desk.ctx.core.muted());
        desk.settings_changed();
        desk
    }

    // ------------------------------------------------------------------------------ helpers

    pub(super) fn show(&self, change: impl FnOnce(&mut PlayerState)) {
        self.out.state.send_if_modified(|s| {
            let before = s.clone();
            change(s);
            *s != before
        });
    }

    pub(super) fn shown<R>(&self, look: impl FnOnce(&PlayerState) -> R) -> R {
        look(&self.out.state.borrow())
    }

    pub(super) fn tell(&self, ev: PlayerEvent) {
        // (Nobody listens: nobody misses it.)
        let _ = self.out.events.send(ev);
    }

    pub(super) fn tr(&self, key: &str) -> String {
        self.ctx.texts.tr(key)
    }

    pub(super) fn tr_args(&self, key: &str, args: &[&str]) -> String {
        self.ctx.texts.tr_args(key, args)
    }

    pub(super) fn locale(&self) -> String {
        self.ctx.texts.datetime_locale()
    }

    pub(super) fn setting(&self) -> impl Fn(&str, &str) -> Value + 'static {
        let s = self.ctx.settings.clone();
        move |section, key| s.get(section, key)
    }

    pub(super) fn now(&self) -> Option<NowPlaying> {
        self.ctx.playback.now_playing()
    }

    /// Does `f` later, if the player is still there. Dropped, it is not done.
    pub(super) fn later(&self, after: Duration, f: impl FnOnce(&Rc<Desk>) + 'static) -> Task {
        let me = self.me.clone();
        later(after, move || {
            if let Some(d) = me.upgrade() {
                f(&d);
            }
        })
    }

    pub(super) fn every(&self, each: Duration, f: impl Fn(&Rc<Desk>) + 'static) -> Task {
        let me = self.me.clone();
        every(each, move || {
            if let Some(d) = me.upgrade() {
                f(&d);
            }
        })
    }

    /// A sign in the middle of the picture.
    pub(super) fn flash(&self, icon: &'static str, text: &str) {
        if self.shown(|s| s.open) {
            self.tell(PlayerEvent::Flash { icon, text: text.to_owned(), for_time: rules::flash_time(text) });
        }
    }

    /// The item with what could spoil it covered, if the user wants that.
    pub(super) fn covered(&self, item: BaseItemDto) -> BaseItemDto {
        self.ctx.session.covered(&item, true, &|k, a| self.tr_args(k, a)).into_owned()
    }

    // ------------------------------------------------------------------------------ what happens

    fn on_core(self: &Rc<Self>, ev: &CoreEvent) {
        info::on_core(self, ev);
        match ev {
            // The mode follows the shape of the decoded video (PLAY-101).
            CoreEvent::VideoAspect(shape) => {
                self.ctx.core.apply_aspect(&self.setting());
                self.show(|s| s.shape = Some(*shape).filter(|a| a.is_finite() && *a > 0.0));
            }
            CoreEvent::PlaybackRestart => {
                // (The main track was chosen before: the numbers of both are known.)
                self.ctx.restore_second_line();
                self.uncover();
                self.refresh_tracks();
                self.group_presents();
            }
            CoreEvent::FileLoaded => {
                self.video_track.set(self.ctx.core.mpv().get_i64("current-tracks/video/id").ok());
                self.refresh_tracks();
                self.learn_keys();
            }
            CoreEvent::SubtitleOpened | CoreEvent::SubtitleTrack(_) => self.refresh_tracks(),
            CoreEvent::SubtitleFailed { second } => {
                // (What the user chose is remembered: the next time it may be there.)
                if *second {
                    self.ctx.set_second_line(-1);
                } else {
                    self.last_subtitle.set(self.now().and_then(|n| n.subtitle_index).or(self.last_subtitle.get()));
                    self.ctx.playback.subtitle_failed();
                    self.refresh_delay();
                }
                self.refresh_tracks();
                self.tell(PlayerEvent::Say(self.tr("SubsNotLoaded")));
            }
            CoreEvent::SubVisibility(_) => self.lines_switched(),
            CoreEvent::SubDelay(_) => {
                subtitle_offset::on_delay(&self.ctx);
                self.refresh_delay();
            }
            CoreEvent::AudioDevices(list) => self.ctx.settings.update_possible_values("audio", "device", device_choices(list)),
            CoreEvent::SoundLost => self.tell(PlayerEvent::Say(self.tr("PlayerSoundLost"))),
            CoreEvent::SoundShared => self.tell(PlayerEvent::Say(self.tr("SoundNotAlone"))),
            CoreEvent::DeviceGone => self.sound_device_gone(),
            CoreEvent::SoundGone(gone) => self.show(|s| s.sound_gone = *gone),
            // The file ended: until the next one presents (or the page closes) the picture would be
            // black while the stop is reported and the next item is asked for: the next video's
            // artwork covers it, else the one of this.
            CoreEvent::Ended(reason) if self.shown(|s| s.open) => {
                let pb = &self.ctx.playback;
                let goes_on = matches!(reason, mpv::EndFileReason::Eof) && !pb.stops_after_current() && pb.last_failure().is_none();
                let next = goes_on.then(|| pb.next_item()).flatten().filter(is_video);
                if let Some(item) = next.or_else(|| self.now().map(|n| n.item)) {
                    self.cover(&item);
                }
                if let Some(n) = self.now().filter(|_| goes_on && !pb.is_starting()) {
                    self.group_ended(&n.item);
                }
            }
            _ => {}
        }
    }

    /// Headphones that were pulled out, for one: nobody else is to hear the rest. It stays paused when
    /// the device comes back.
    pub(super) fn sound_device_gone(&self) {
        let plays = self.now().is_some_and(|n| !n.paused) && self.ctx.core.has_restarted();
        if plays && self.ctx.settings.get_bool("audio", "pause_when_gone") {
            self.set_paused(true);
            self.tell(PlayerEvent::Say(self.tr("PausedSoundGone")));
        }
    }

    fn on_playback(self: &Rc<Self>, ev: &PlaybackEvent) {
        match ev {
            PlaybackEvent::Preparing(item) => self.prepare(item),
            PlaybackEvent::Started => self.started(),
            PlaybackEvent::TimeUpdate { position, duration } => {
                self.check_first_frame();
                self.refresh_time(false);
                self.on_time_segments(*position);
                self.check_up_next(*position, *duration);
                // A track change from any side.
                if self.subtitle.get() != self.now().and_then(|n| n.subtitle_index) {
                    self.refresh_tracks();
                }
            }
            PlaybackEvent::Buffered(r) => *self.buffered.borrow_mut() = r.clone(),
            PlaybackEvent::State(state) => {
                self.show(|s| s.paused = *state == PlaybackState::Paused);
                self.pause_under_cover();
                if matches!(state, PlaybackState::Buffering(_)) {
                    let wait = self.later(BUFFERING_AFTER, |d| d.show(|s| s.buffering = true));
                    *self.waiting.borrow_mut() = Some(wait);
                } else {
                    *self.waiting.borrow_mut() = None;
                    self.show(|s| s.buffering = false);
                }
                self.group_state(*state);
            }
            PlaybackEvent::Volume { volume, muted } => {
                self.volume_changed(*volume, *muted);
                if self.shown(|s| s.open) {
                    let icon = if *muted || *volume <= 0.0 {
                        "volume_off"
                    } else if *volume < 50.0 {
                        "volume_down"
                    } else {
                        "volume_up"
                    };
                    let v = self.shown(|s| s.volume);
                    self.tell(PlayerEvent::Level(Level { icon, percent: *volume, slider: v.slider, mark: v.mark, dimmed: *muted }));
                }
            }
            PlaybackEvent::Chapters => self.refresh_playing(),
            PlaybackEvent::Tracks => self.refresh_tracks(),
            PlaybackEvent::Queue | PlaybackEvent::Repeat(_) | PlaybackEvent::Shuffle(_) => self.refresh_queue(),
            // (A group keeps in step with the speed: nobody chose that one.)
            PlaybackEvent::Rate(_) if self.group_holds().is_some() => {}
            PlaybackEvent::Rate(r) => {
                self.show(|s| s.speed = *r);
                self.refresh_time(true);
            }
            PlaybackEvent::Stopped { next } => self.stopped(*next),
            PlaybackEvent::Cancelled => {
                self.show(|s| s.cover = None);
                self.close();
            }
            PlaybackEvent::Error(key) => self.failed_for_good(key, false),
            // It changed nothing: what plays goes on.
            PlaybackEvent::RequestError(key) => self.failed_for_good(key, true),
            PlaybackEvent::NotQueued { gone } => self.tell(PlayerEvent::Failed(self.tr(if *gone { "ItemGone" } else { "QueueFailed" }))),
            PlaybackEvent::AudioError(text) => self.tell(PlayerEvent::Failed(text.clone())),
            PlaybackEvent::Failed { reason, cause, convertible, server } => {
                let current = self.ctx.playback.current_playlist_item_id();
                if let Some(q) = self.ctx.playback.queue_items().into_iter().find(|q| Some(&q.playlist_item_id) == current.as_ref()) {
                    self.cover(&q.item);
                }
                if !self.group_failed(reason, *cause, *convertible) {
                    self.ask_after_failure(reason, *cause, *convertible, *server);
                }
            }
            PlaybackEvent::StillWatching => self.ask(Question {
                id: 0,
                asks: Asks::StillWatching,
                title: None,
                text: self.tr("ConfirmStillWatching"),
                yes: self.tr("ContinueWatching"),
                no: Some(self.tr("StopWatching")),
            }),
            PlaybackEvent::Loading(on) => self.loading(*on),
            PlaybackEvent::Notice(key) => self.tell(PlayerEvent::Say(self.tr(key))),
        }
    }

    /// What was clicked shows a sign when its items take a moment; a quick start would only flicker.
    fn loading(&self, on: bool) {
        let id = self.clicked.borrow().clone();
        *self.sign.borrow_mut() = on.then(|| self.later(SIGN_AFTER, |d| d.show(|s| s.loading = Some(id))));
        self.show(|s| s.loading = None);
    }

    /// This was clicked, and is to play.
    pub(super) fn clicked(&self, id: Option<&str>) {
        *self.clicked.borrow_mut() = id.unwrap_or_default().to_owned();
    }

    /// A video is asked for: the player opens now, covered by the item's artwork, so that the click
    /// answers at once.
    fn prepare(self: &Rc<Self>, item: &BaseItemDto) {
        if !self.ctx.playback.is_fullscreen_playback() {
            return;
        }
        self.dismiss();
        self.cover(item);
        self.coming(item);
        if self.shown(|s| s.open) {
            return;
        }
        self.buffered.borrow_mut().clear();
        let length = item.run_time_ticks.map_or(0.0, |t| t as f64 / 1e7);
        self.out.position.send_replace(Position { length, ..Default::default() });
        let playing = Playing { length, can_seek: false, can_reset: can_reset(item), ..self.describe(item) };
        // The buttons as they will be once the stream is there: none pops in later.
        let source = item.media_sources.as_ref().and_then(|v| v.first());
        let streams = source.and_then(|s| s.media_streams.clone()).or_else(|| item.media_streams.clone()).unwrap_or_default();
        let tracks = tracks::lists(&streams, -1, -1, -1, &self.tr("Off"));
        let convertible = source.is_some_and(|s| s.supports_transcoding.unwrap_or(false)) && self.may_convert();
        self.show(|s| {
            s.playing = Some(Arc::new(playing));
            s.tracks = Arc::new(tracks);
            s.paused = false;
            s.quality = convertible.then(|| self.tr("Auto"));
        });
        self.open();
    }

    fn started(self: &Rc<Self>) {
        self.dismiss();
        self.sought.set(None);
        self.end_skips();
        let pb = &self.ctx.playback;
        let Some(n) = pb.now_playing() else { return };
        // Another stream (quality, a burned-in track, a reset) is the same play: the second line
        // comes back, and an Up Next that was closed stays closed.
        let same = pb.started_by_stream_change();
        if same {
            self.keep_up_next();
        }
        if n.is_video() {
            self.cover(&n.item);
            // A fast start may show already.
            if self.ctx.core.has_restarted() {
                self.uncover();
            }
        }
        self.ctx.second_line_starts(same);
        if same {
            self.hide_up_next();
        } else {
            self.reset_at.set(None);
            self.reset_up_next();
            self.show(|s| s.delay.limit = 30.0);
            subtitle_offset::started(&self.ctx);
            audio_delay::started(&self.ctx);
        }
        self.hide_skip();
        self.buffered.borrow_mut().clear();
        if n.is_video() && pb.is_fullscreen_playback() {
            self.coming(&n.item);
            self.open();
            info::video_started(self);
        } else if !n.is_video() {
            // A song took the place of the video: the player would stay black over it.
            self.close();
        }
        self.tell(PlayerEvent::Started { item: Arc::new(n.item) });
        self.refresh();
        self.lift_subtitles();
        self.start_segments();
        if !same {
            finder::started(self);
            self.match_at_start();
        }
        self.group_started();
    }

    fn stopped(self: &Rc<Self>, next: bool) {
        self.reset_up_next();
        self.hide_skip();
        self.offers.segments.borrow_mut().stop();
        // (The server knows where it stopped. Nobody may be listening.)
        let _ = self.ctx.session.live.teller().send(News::Marked);
        let coming = self.ctx.playback.next_item().filter(|_| next);
        match coming {
            // The next video comes: its artwork covers the picture meanwhile (PLAY-105).
            Some(item) if is_video(&item) => {
                if self.shown(|s| s.open) {
                    self.cover(&item);
                }
            }
            Some(_) => self.close(),
            None if next => {}
            None => {
                self.close();
                self.show(|s| {
                    s.playing = None;
                    s.cover = None;
                    s.paused = false;
                    s.quality = None;
                    s.tracks = Arc::default();
                    s.timing = Arc::default();
                });
                self.ctx.matching.new_item();
                self.out.position.send_replace(Position::default());
                let mut stale = std::mem::take(&mut *self.stale.borrow_mut());
                stale.sort();
                stale.dedup();
                self.tell(PlayerEvent::Stopped { stale });
            }
        }
    }

    fn failed_for_good(self: &Rc<Self>, key: &str, only_asked: bool) {
        let known = ["PlaybackError", "ErrorDefault", "ErrorPlayer"].iter().any(|k| key.starts_with(k));
        let text = if known { self.tr(key) } else { key.to_owned() };
        if !only_asked || self.now().is_none() {
            self.show(|s| s.cover = None);
        }
        self.failed.over.set(!only_asked || self.now().is_none());
        self.tell(PlayerEvent::Failed(text.clone()));
        let title = Some(self.tr("HeaderPlaybackError"));
        self.ask(Question { id: 0, asks: Asks::Nothing, title, text, yes: self.tr("ButtonGotIt"), no: None });
    }

    // ------------------------------------------------------------------------------ on and off the screen

    fn open(self: &Rc<Self>) {
        if self.shown(|s| s.open) {
            return;
        }
        finder::leave(self, true);
        self.show(|s| s.open = true);
        // No time comes while it is paused: "Ends at" moves on with the clock all the same.
        let clock = self.every(Duration::from_secs(1), |d| {
            if d.now().is_some_and(|n| n.paused) {
                d.refresh_time(true);
            }
            d.say_it_takes_long();
        });
        *self.clock.borrow_mut() = Some(clock);
    }

    /// The player goes from the screen by itself: what it showed is over.
    pub(super) fn close(self: &Rc<Self>) {
        if !self.shown(|s| s.open) {
            return;
        }
        let (played, last) = {
            let v = self.visit.borrow();
            (v.played.clone(), v.last.clone())
        };
        self.group_closed();
        self.over();
        self.tell(PlayerEvent::Closed { played, last });
    }

    /// Everything that lasts for as long as the player is on the screen.
    fn over(self: &Rc<Self>) {
        self.set_sleep(media_rules::sleep::Sleep::Off, None);
        self.dismiss();
        finder::leave(self, false);
        info::leave(self);
        *self.clock.borrow_mut() = None;
        self.end_skips();
        self.reset_at.set(None);
        let visit = std::mem::take(&mut *self.visit.borrow_mut());
        self.stale.borrow_mut().extend(visit.ids());
        self.ctx.covered.set(false);
        self.ctx.core.clear_aspect_override(&self.setting());
        self.show(|s| {
            s.open = false;
            s.cover = None;
            s.delay.open = false;
            (s.brightness, s.dim) = (100.0, 0.0);
        });
        self.around.set(Around { controls: false, clearance: (0.0, 0.0), menu: false, timing: false, ..self.around.get() });
        self.lift_subtitles();
    }

    /// The user leaves the player: a video stops, one on its way does not open it again (PLAY-110).
    pub fn leave(self: &Rc<Self>) {
        self.go(Manager::stop);
    }

    /// The same when the group is done with the player. What the user asked for meanwhile still comes.
    pub(super) fn sent_away(self: &Rc<Self>) {
        self.go(Manager::end);
    }

    fn go(self: &Rc<Self>, stop: impl Fn(&Manager)) {
        if !self.shown(|s| s.open) {
            return;
        }
        self.close();
        let pb = &self.ctx.playback;
        // (Nothing: the last one has just ended, and something may have been added behind it.)
        let video = pb.now_playing().is_none_or(|n| n.is_video() && pb.is_fullscreen_playback());
        if pb.is_resetting() || pb.is_asking() || pb.is_starting() || pb.last_failure().is_some() || video {
            stop(pb);
        }
        pb.nothing_follows();
    }

    /// Ends the playback and empties the queue. What a group plays ends only here.
    pub fn stop(self: &Rc<Self>) {
        if self.group_holds().is_some() && self.shown(|s| s.open) {
            return self.leave();
        }
        // (What the group plays may still be on its way here.)
        self.group_closed();
        self.ctx.playback.stop();
    }

    // ------------------------------------------------------------------------------ the cover

    /// PLAY-105: the item's artwork covers the picture until its first frame. The same item keeps
    /// what is there.
    pub(super) fn cover(&self, item: &BaseItemDto) {
        self.seen.set((0, 0));
        self.ctx.covered.set(true);
        // Up Next and the skip button belong to the one before.
        self.hide_up_next();
        self.hide_skip();
        if self.shown(|s| s.cover.as_ref().is_some_and(|c| c.item == item.id)) {
            return;
        }
        self.covered_at.set(Some(Instant::now()));
        let (backdrop, blurhash) = self.artwork(item);
        let cover = Cover { item: item.id.clone(), backdrop, blurhash, text: None };
        self.show(|s| s.cover = Some(Arc::new(cover)));
    }

    fn artwork(&self, item: &BaseItemDto) -> (Option<String>, Option<String>) {
        use jellyfin_api::models::ImageType;
        const WIDTH: u32 = 1920;
        let api = &self.ctx.session.client;
        // The first backdrop of the details page in its size: it is usually here already.
        let url = images::item_backdrop_urls(api, item, WIDTH).into_iter().next().or_else(|| images::backdrop_image_url(api, item, Some(WIDTH)));
        let first = |tags: Option<&Vec<String>>| tags.and_then(|t| t.first().cloned());
        let hash = first(item.backdrop_image_tags.as_ref())
            .or_else(|| first(item.parent_backdrop_image_tags.as_ref()))
            .and_then(|tag| images::item_blurhash(item, &ImageType::Backdrop, &tag))
            .or_else(|| images::item_blurhash(item, &ImageType::Primary, item.image_tags.as_ref()?.get("Primary")?));
        (url, hash)
    }

    /// The first frame is there. (Not when the cover belongs to an item that is still to come.)
    fn uncover(&self) {
        let current = self.now().and_then(|n| n.item.id);
        if self.ctx.playback.is_resetting() || !self.shown(|s| s.cover.as_ref().is_some_and(|c| c.item == current)) {
            return;
        }
        self.take_cover_off();
        if self.reset_at.take().is_some() {
            self.flash("restart_alt", &self.tr("PlayerReset"));
        }
    }

    fn take_cover_off(&self) {
        self.ctx.covered.set(false);
        self.show(|s| s.cover = None);
    }

    /// Some streams never say that they started: after a second of playing with a picture the cover
    /// goes anyway. One for an item that never came goes after about five.
    fn check_first_frame(&self) {
        let Some(item) = self.shown(|s| s.cover.as_ref().map(|c| c.item.clone())) else { return };
        let playing = self.ctx.core.state() == PlaybackState::Playing;
        let (seen, other) = self.seen.get();
        let count = |n: u32| if playing { n + 1 } else { 0 };
        if self.now().and_then(|n| n.item.id) != item {
            self.seen.set((seen, count(other)));
            if count(other) >= 20 {
                self.take_cover_off();
            }
            return;
        }
        self.seen.set((count(seen), other));
        if count(seen) >= 10 && self.ctx.core.mpv().get_bool("vo-configured").unwrap_or(false) {
            self.uncover();
            self.ctx.restore_second_line();
        }
    }

    fn say_it_takes_long(&self) {
        if self.covered_at.get().is_none_or(|t| t.elapsed() < LONG) {
            return;
        }
        let text = self.tr("MessagePleaseWait");
        self.show(|s| {
            if let Some(c) = &mut s.cover {
                Arc::make_mut(c).text = Some(text);
            }
        });
    }

    /// Under the cover mpv has no state of the file yet: the button follows its `pause` (a key
    /// pressed while a file opens must not leave it wrong).
    pub(super) fn pause_under_cover(&self) {
        if self.shown(|s| s.cover.is_some())
            && let Ok(paused) = self.ctx.core.mpv().get_bool("pause")
        {
            self.show(|s| s.paused = paused);
        }
    }

    /// Closes the file, the decoder and the sound output, and starts the same item again where it is.
    pub fn reset(self: &Rc<Self>) {
        if self.reset_at.get().is_some_and(|t| t.elapsed() < RESET_AGAIN) {
            return;
        }
        let Some(n) = self.now().filter(|n| can_reset(&n.item)) else { return };
        self.end_skips();
        if self.ctx.playback.reset_player() {
            info::reset(self);
            self.reset_at.set(Some(Instant::now()));
            self.sought.set(None);
            self.keep_up_next();
            self.cover(&n.item);
        }
    }

    // ------------------------------------------------------------------------------ what plays

    /// Everything that follows from what plays.
    pub(super) fn refresh(&self) {
        let Some(n) = self.now() else { return };
        self.volume_changed(n.volume, n.muted);
        let quality = self.can_convert(&n).then(|| rules::quality_button_text(&self.qualities(&n), &self.tr("Auto")));
        let rate = tracks::frame_rate(n.source.media_streams.as_deref().unwrap_or_default());
        self.show(|s| {
            s.paused = n.paused;
            s.speed = n.rate;
            s.quality = quality;
            s.frame_rate = rate;
        });
        self.pause_under_cover();
        self.refresh_playing();
        self.refresh_tracks();
        self.refresh_queue();
        self.refresh_time(true);
    }

    pub(super) fn refresh_playing(&self) {
        let Some(n) = self.now() else { return };
        let length = n.item.run_time_ticks.map_or(n.duration, |t| t as f64 / 1e7);
        let several = n.item.media_sources.as_ref().is_some_and(|s| s.len() > 1);
        let playing = Playing {
            queue_id: self.ctx.playback.current_playlist_item_id(),
            live: n.is_live(),
            length: if n.duration > 0.0 { n.duration } else { length },
            can_seek: n.can_seek(),
            can_reset: can_reset(&n.item),
            can_add_subtitles: self.takes_files(),
            version: n.source.name.clone().filter(|_| several),
            method: Some(n.stream.play_method.clone()),
            chapters: self.chapters(&n),
            segments: rules::segment_ranges(&self.offers.segments.borrow().segments, secs_to_ticks(length)),
            previews: Previews::of(&self.ctx.session.client, &n.item, n.source.id.as_deref()),
            ..self.describe(&n.item)
        };
        self.show(|s| s.playing = Some(Arc::new(playing)));
    }

    /// Names, picture and what belongs to the item itself.
    fn describe(&self, item: &BaseItemDto) -> Playing {
        let special = |s: &str| self.tr_args("ValueSpecialEpisodeName", &[s]);
        let (name, details) = rules::title_parts_with(item, &special);
        Playing {
            item: Arc::new(item.clone()),
            video: is_video(item),
            title: rules::title(item, &special),
            name,
            details,
            picture: images::media_image_url(&self.ctx.session.client, item),
            can_rate: items::can_rate(item),
            favorite: item.user_data.as_ref().and_then(|u| u.is_favorite).unwrap_or(false),
            ..Default::default()
        }
    }

    /// The item's chapters (they carry the names and pictures), else mpv's. One is none.
    pub(super) fn chapters(&self, n: &NowPlaying) -> Vec<Chapter> {
        let api = &self.ctx.session.client;
        let source = n.source.id.as_deref().unwrap_or_default();
        let picture = |i: usize, tag: Option<&String>| tag.map(|t| images::chapter_image_url(api, source, i as i32, t, Some(CHAPTER_WIDTH)));
        let of_item = n.item.chapters.iter().flatten().enumerate().map(|(i, c)| Chapter {
            name: c.name.clone().unwrap_or_default(),
            start: c.start_position_ticks.unwrap_or(0) as f64 / 1e7,
            picture: picture(i, c.image_tag.as_ref()),
        });
        let mut list: Vec<_> = of_item.collect();
        if list.len() < 2 {
            list = n.chapters.iter().map(|c| Chapter { name: c.title.clone(), start: c.time, picture: None }).collect();
        }
        if list.len() < 2 { Vec::new() } else { list }
    }

    pub(super) fn refresh_queue(&self) {
        let pb = &self.ctx.playback;
        let items = pb.queue_items();
        let (signs, neighbours) = (self.group_signs(), self.group_neighbours());
        self.show(|s| {
            s.group = signs;
            if *s.queue.items != items {
                s.queue.items = Arc::new(items);
            }
            s.queue.current = pb.current_index();
            (s.queue.next, s.queue.previous) = neighbours.unwrap_or_else(|| (pb.can_go_next(), pb.can_go_previous()));
            (s.queue.repeat, s.queue.shuffle) = (pb.repeat_mode(), pb.shuffle_mode());
            s.queue.stops_after = pb.stops_after_current();
        });
    }

    pub(super) fn refresh_tracks(&self) {
        self.follow_lines();
        let Some(n) = self.now() else { return };
        // The offset belongs to the track.
        if self.subtitle.replace(n.subtitle_index) != n.subtitle_index {
            subtitle_offset::track_changed(&self.ctx);
        }
        let streams = n.source.media_streams.as_deref().unwrap_or_default();
        let index = |i: Option<i32>| i.unwrap_or(-1);
        let mut lists = tracks::lists(streams, index(n.audio_index), index(n.subtitle_index), index(self.ctx.second_line()), &self.tr("Off"));
        lists.fetching = self.ctx.core.waits_for_subtitle().then(|| self.tr("FetchingData"));
        self.show(|s| {
            if *s.tracks != lists {
                s.tracks = Arc::new(lists);
            }
        });
        self.refresh_delay();
    }

    /// Some choices land a moment later (a file is fetched, a stream starts again).
    pub(super) fn refresh_tracks_soon(&self) {
        self.refresh_tracks();
        self.later(TRACKS_AGAIN, |d| {
            d.refresh_tracks();
            d.refresh_time(true);
        })
        .let_go();
    }

    pub(super) fn refresh_delay(&self) {
        let n = self.now();
        let possible = n.is_some_and(|n| tracks::can_move(n.source.media_streams.as_deref().unwrap_or_default(), n.subtitle_index));
        let secs = self.ctx.core.subtitle_delay_secs();
        self.show(|s| {
            s.delay = SubtitleDelay {
                secs,
                text: subtitle_offset::text(secs),
                limit: rules::delay_limit(s.delay.limit.max(30.0), secs),
                possible,
                open: s.delay.open && possible,
            };
        });
        self.refresh_match();
        self.refresh_subtitle_size();
    }

    pub(super) fn volume_changed(&self, percent: f64, muted: bool) {
        let max = self.ctx.playback.volume_max();
        let (slider, mark) = (media_rules::volume::to_slider(percent, max), media_rules::volume::mark(max));
        self.show(|s| s.volume = Volume { percent, max, muted, slider, mark });
    }

    /// The settings that show, as they are now.
    pub(super) fn settings_changed(&self) {
        let user = &self.ctx.session.settings;
        let (back, on) = crate::settings::user::skip_lengths(Some(user));
        self.show(|s| {
            // (Not chosen yet: the whole length.)
            s.show_remaining = user.video_remaining_time_choice().unwrap_or(false);
            s.skip_lengths = (back as f64 / 1000.0, on as f64 / 1000.0);
        });
        self.volume_changed(self.ctx.core.volume(), self.ctx.core.muted());
    }

    // ------------------------------------------------------------------------------ the position

    /// Where it shows to be: where a seek goes until the player is there.
    pub(super) fn playhead(&self, n: &NowPlaying) -> (f64, bool) {
        rules::shown_position(n.position, self.sought.get().map(|(to, near, at)| rules::Wish { to, age: at.elapsed().as_secs_f64(), near }))
    }

    pub(super) fn refresh_time(&self, at_once: bool) {
        if !at_once && self.told_time.get().is_some_and(|t| t.elapsed() < TELL_TIME) {
            return;
        }
        let Some(n) = self.now() else { return };
        self.told_time.set(Some(Instant::now()));
        let (at, seeking) = self.playhead(&n);
        if !seeking {
            self.sought.set(None);
        }
        let locale = self.locale();
        let known = n.duration > 0.0;
        let text = |secs: f64| if known { time(secs, &locale) } else { String::new() };
        let whole = text(n.duration);
        let ends = known && n.item.r#type != Some(BaseItemKind::Recording) && n.rate > 0.0;
        let ends_at = || {
            let end = format::ends_at(chrono::Utc::now(), secs_to_ticks(n.duration), secs_to_ticks(at), n.rate.max(0.01));
            self.tr_args("EndsAtValue", &[&format::display_time(end, &locale)])
        };
        let part = |secs: f64| (secs / n.duration.max(0.001)) as f32;
        let chapter = self.shown(|s| {
            let chapters = &s.playing.as_ref()?.chapters;
            let starts: Vec<f64> = chapters.iter().map(|c| c.start).collect();
            Some(chapters[rules::chapter_index(&starts, at)?].name.clone())
        });
        let position = Position {
            at,
            seeking,
            length: n.duration,
            time: if at >= 0.0 { time(at, &locale) } else { String::new() },
            remaining: if known { format!("-{}", time(rules::remaining_secs(at, n.duration), &locale)) } else { String::new() },
            widest: rules::time_template(&whole),
            whole,
            chapter: chapter.unwrap_or_default(),
            ends_at: if ends { ends_at() } else { String::new() },
            buffered: if known { self.buffered.borrow().iter().map(|(a, b)| (part(*a), part(*b))).collect() } else { Vec::new() },
        };
        self.out.position.send_if_modified(|p| {
            let new = *p != position;
            *p = position;
            new
        });
    }

    // ------------------------------------------------------------------------------ around the picture

    pub fn around(self: &Rc<Self>, now: Around) {
        let before = self.around.replace(now);
        if before.clearance != now.clearance {
            self.lift_subtitles();
        }
        if before.lines != now.lines {
            self.follow_lines();
        }
        if before.controls != now.controls {
            self.controls_shown(now.controls);
        }
    }

    /// What plays gets the look that is chosen now.
    pub(super) fn style_subtitles(self: &Rc<Self>) {
        if self.now().is_some() {
            self.ctx.playback.apply_subtitle_style();
            self.lift_subtitles();
            self.follow_lines();
            self.refresh_subtitle_size();
        }
    }

    /// Subtitles at the lower edge make room for the controls.
    pub(super) fn lift_subtitles(&self) {
        let (clearance, height) = if self.unlifted.get() { (0.0, 0.0) } else { self.around.get().clearance };
        let get = self.setting();
        let set = || crate::video::core::config::subtitle_options(&get).into_iter().find(|(k, _)| k == "sub-pos").map(|(_, v)| v);
        let base = self.ctx.core.own_option(&get, "sub-pos").or_else(set).and_then(|v| v.parse().ok()).unwrap_or(100.0);
        let mpv = self.ctx.core.mpv();
        let margin = mpv.get_string("sub-margin-y").ok().and_then(|v| v.parse().ok()).unwrap_or(22.0);
        let bottom = mpv.get_string("sub-align-y").map(|v| v != "top").unwrap_or(true);
        let pos = rules::lifted_sub_pos(base, bottom, margin, clearance, height);
        if let Err(e) = mpv.set_property_string("sub-pos", &pos.to_string()) {
            log::debug!("sub-pos {pos}: {e}");
        }
        self.lines_at(pos);
    }

    /// Dims the video, until the player closes. A black layer over the picture does it: every pixel
    /// is scaled, black stays black. (mpv's own `brightness` adds a number to every pixel, which
    /// crushes the dark parts; the screen's brightness is the user's.)
    pub fn set_brightness(&self, percent: f64) {
        if !self.shown(|s| s.open) {
            return;
        }
        let percent = percent.clamp(rules::MIN_BRIGHTNESS, 100.0);
        self.show(|s| (s.brightness, s.dim) = (percent, rules::dim_of(percent)));
        let icon = rules::brightness_icon(percent);
        self.tell(PlayerEvent::Level(Level { icon, percent, slider: percent as f32 / 100.0, mark: -1.0, dimmed: false }));
    }

    // ------------------------------------------------------------------------------ the queue

    pub fn remove_entry(&self, id: &str) {
        *self.removed.borrow_mut() = self.ctx.playback.remove_for_undo(id);
    }

    pub fn undo_remove(&self) {
        if let Some(r) = self.removed.take() {
            self.ctx.playback.undo_remove(r);
        }
    }

    /// One notch of the wheel. Turning on through 100 stops there; a turn that starts there goes on.
    pub fn turn_volume(&self, up: bool) {
        let pb = &self.ctx.playback;
        let may_boost = self.wheel.borrow_mut().notch(self.ctx.core.volume_now(), Instant::now());
        if up { pb.volume_up(may_boost) } else { pb.volume_down() }
    }

    /// Which keys the user's bindings and scripts want by now.
    pub fn learn_keys(&self) {
        if let (Some(keys), Ok(bindings)) = (self.keys.get(), self.ctx.core.mpv().get_property("input-bindings")) {
            keys.learn(&bindings);
        }
    }

    pub fn read_mpv_folder(&self) {
        self.own.read_again(&self.ctx.core, &self.setting());
        self.learn_keys();
    }

    pub fn next_episode_by_itself(&self) -> bool {
        play_settings::switches(Some(&self.ctx.session.configuration())).next_episode
    }

    pub(super) fn may_convert(&self) -> bool {
        self.ctx.session.policy().and_then(|p| p.enable_video_playback_transcoding).unwrap_or(true)
    }

    /// The quality can be chosen when the server can convert the file and the user may (PLAY-148).
    pub(super) fn can_convert(&self, n: &NowPlaying) -> bool {
        n.is_video() && n.source.supports_transcoding.unwrap_or(false) && self.may_convert()
    }

    pub(super) fn qualities(&self, n: &NowPlaying) -> Vec<crate::video::stream::QualityOption> {
        let video = n.source.media_streams.iter().flatten().find(|s| s.r#type == Some(MediaStreamType::Video));
        crate::video::stream::video_quality_options(
            n.max_bitrate.unwrap_or(i32::MAX as i64),
            true,
            n.auto_bitrate,
            video.and_then(|v| v.bit_rate).map(i64::from),
            video.and_then(|v| v.codec.as_deref()),
            &self.tr("Auto"),
        )
    }

    pub(super) fn transcodes(n: &NowPlaying) -> bool {
        n.stream.play_method == PlayMethod::Transcode
    }

    /// Where saved frames go: the setting, else a folder of the program among the pictures.
    pub fn frames_folder(&self) -> PathBuf {
        let set = self.ctx.settings.get_string("video", super::frame::FOLDER);
        match set.trim().trim_matches('"') {
            "" => self.pictures.clone().unwrap_or_default(),
            set => Path::new(set).to_path_buf(),
        }
    }

    /// The program ends, or this user leaves: the server is told where it stopped. Over when it is,
    /// or after `limit`.
    pub fn shut_down(&self, limit: Duration) -> impl Future<Output = ()> + 'static {
        self.ctx.kept.flush();
        self.ctx.playback.shutdown(limit)
    }
}

pub(super) fn is_video(item: &BaseItemDto) -> bool {
    item.media_type == Some(MediaType::Video)
}

/// "Reset player" can do something: a video of the server.
pub(super) fn can_reset(item: &BaseItemDto) -> bool {
    is_video(item) && item.id.is_some()
}
