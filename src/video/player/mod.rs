//! The player as an interface sees it: a handle that any thread can use, a snapshot of what is to
//! be drawn, the position in a channel of its own, and events for what happens once.
//!
//! No command waits for mpv or for the server. What draws the video brings a [`Screen`].

mod chain;
pub mod config;
mod desk;
mod display;
mod failed;
mod files;
mod finder;
mod matching;
mod frame;
mod group;
mod group_handle;
pub mod info;
mod input;
pub mod keys;
mod lines;
mod missing;
mod menus;
mod offers;
mod probe;
pub mod rules;
mod screen;
mod seeks;
pub mod shortcuts;
mod skips;
mod sleep;
mod snapshot;
mod start;
mod subtitle_size;
mod thread;
mod tracks;
mod visit;

use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use japanese::shown::{Readings, Shown};
use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, SessionInfoDto};
use mpv::{Mpv, Node};
use tokio::sync::{broadcast, mpsc as channel, oneshot, watch};

pub use self::chain::Chain;
pub use self::config::{ConfigState, MpvConfig};
pub use self::desk::Around;
use self::desk::{Desk, Out};
pub use self::display::Display;
pub use self::group_handle::{Access, Group, State as GroupState, Together};
pub use self::finder::{Finder, FinderMark, FinderQuestion, FinderRow, FinderState, FinderView};
pub use self::frame::Target as FrameTarget;
pub use self::info::{Info, InfoState};
use self::keys::PlayerKey;
pub use self::menus::Menu;
pub use self::probe::Facts;
pub use self::screen::{Drawing, Screen, ScreenError};
pub use self::snapshot::*;
use self::thread::{Shared, Work};
use super::core::LogLine;
pub use super::manager::PlayOptions;
pub use super::memories::Memories;
use super::own_subtitles;
use super::queue::{RepeatMode, ShuffleMode};
use super::user_mpv::forward::{Forward, Key};
use super::user_mpv::keys::{KeyMods, Mouse};
use crate::dictionaries::Dictionaries;
use crate::jellyfin::last_words;
use crate::jellyfin::session::Session;
use crate::preferences::Preferences;
use crate::runtime;
use crate::settings::desktop::DesktopSettings;
use crate::text::Texts;

pub use mpv::WindowSystem;

/// What a program gives the player.
pub struct Options {
    pub settings: DesktopSettings,
    /// The program's own folder for this: remembered shows, added subtitles, and `mpv/` with the
    /// user's `mpv.conf`, `input.conf` and scripts.
    pub folder: PathBuf,
    pub cache: PathBuf,
    /// Where saved pictures of a video go when the user set no folder.
    pub pictures: Option<PathBuf>,
    pub texts: &'static Texts,
    /// The program shows the video, with a [`Screen`] or, on Windows, with a [`Chain`]. Otherwise
    /// mpv does what `mpv` says.
    pub drawn: bool,
    /// The refresh rate of the screen, if the program can change it.
    pub display: Option<Box<dyn Display>>,
    /// What the sound mixer of the system shows.
    pub name: String,
    /// Options for mpv's start that come after all others.
    pub mpv: Vec<(String, String)>,
    /// What Japanese is read with. None: only readings that a subtitle brings itself show.
    pub dictionaries: Option<Dictionaries>,
}

/// The keys the user's own bindings of mpv want. Answered at once, on any thread.
#[derive(Default)]
pub struct Keys(crate::settings::Shared<Option<Arc<Forward>>>);

impl Keys {
    fn set(&self, mpv: Option<Mpv>) {
        *self.0.lock() = mpv.map(|m| Arc::new(Forward::new(m)));
    }

    fn get(&self) -> Option<Arc<Forward>> {
        self.0.lock().clone()
    }
}

/// Belongs to one session. It ends with [`close`](Self::close), or by itself with its last copy; the
/// server is told where it stopped either way.
#[derive(Clone)]
pub struct Player {
    work: channel::UnboundedSender<Work>,
    shared: Shared,
}

impl Player {
    pub fn new(session: Arc<Session>, options: Options) -> Self {
        // Dates stand in the form that this user chose, not in the one of who was here before.
        options.texts.set_datetime_locale(&session.settings.date_time_locale().unwrap_or_default());
        let kept = Memories::new(session.clone(), options.settings.clone(), options.texts, options.folder.clone());
        let shared = Shared { out: Out::new(), place: Arc::default(), keys: Arc::default(), log: Arc::default(), kept, changes_display: options.display.is_some() };
        let (work, jobs) = channel::unbounded_channel();
        // Somebody who signs out stops what plays: the server hears where while it still knows him,
        // and his group that it does not have to wait for him.
        let me = work.downgrade();
        session.last_words.add(move || {
            let (done, told) = oneshot::channel();
            let end = move |d: &Rc<Desk>| {
                let d = d.clone();
                tokio::task::spawn_local(async move {
                    tokio::join!(d.group_ends(last_words::LIMIT), d.ctx.playback.stop_and_report(last_words::LIMIT));
                    let _ = done.send(());
                });
            };
            me.upgrade()?.send(Work::Do(Box::new(end))).ok()?;
            Some(told)
        });
        let (s, me) = (shared.clone(), work.downgrade());
        let started = std::thread::Builder::new().name("essefin-player".into()).spawn(move || {
            let all = tokio::task::LocalSet::new();
            runtime::handle().block_on(all.run_until(thread::run(session, options, s, jobs, me)));
        });
        if let Err(e) = started {
            log::error!("no thread for the player: {e}");
            shared.place.set(Err(e.to_string()));
            shared.out.state.send_modify(|s| s.missing = Some(e.to_string()));
        }
        Self { work, shared }
    }

    // ------------------------------------------------------------------------------ to look at

    pub fn watch(&self) -> watch::Receiver<PlayerState> {
        self.shared.out.state.subscribe()
    }

    pub fn position(&self) -> watch::Receiver<Position> {
        self.shared.out.position.subscribe()
    }

    pub fn events(&self) -> broadcast::Receiver<PlayerEvent> {
        self.shared.out.events.subscribe()
    }

    /// Japanese subtitles, to be drawn over the video while [`Around::lines`] says so.
    pub fn lines(&self) -> watch::Receiver<Arc<Shown>> {
        self.shared.out.lines.subscribe()
    }

    /// "Find subtitles": opened with [`Wants::FindSubtitles`] and by the panel.
    pub fn finder(&self) -> Finder {
        Finder(self.clone())
    }

    /// The groups of the server, whose players play one thing together.
    pub fn together(&self) -> Together {
        Together(self.clone())
    }

    /// Playback info: opened with [`Wants::Statistics`].
    pub fn info(&self) -> Info {
        Info(self.clone())
    }

    /// "Player configuration (mpv)", which the settings open.
    pub fn mpv_config(&self) -> MpvConfig {
        MpvConfig(self.clone())
    }

    /// The pages of the settings, without the rows in [`ASKED_FOR`](crate::preferences::ASKED_FOR).
    pub fn preferences(&self) -> Preferences {
        Preferences::new(self.clone(), false)
    }

    /// The same with these rows, for a program that does what they say.
    pub fn whole_preferences(&self) -> Preferences {
        Preferences::new(self.clone(), true)
    }

    pub(crate) fn changes_display(&self) -> bool {
        self.shared.changes_display
    }

    /// What is kept of earlier choices: what the page of an item asks
    /// ([`Remembered`](crate::jellyfin::start::Remembered)), and the numbers for the settings.
    pub fn memories(&self) -> Memories {
        self.shared.kept.clone()
    }

    // ------------------------------------------------------------------------------ drawing

    /// A place to draw the video. To be called on the thread that draws, with its OpenGL context
    /// current; it may wait a moment for mpv to start. `system`: the connection the context was
    /// made with; without it some hardware decoders copy each picture. `frame_due` is called on a
    /// thread of mpv when a picture may be due, and must only wake the thread that draws.
    ///
    /// # Safety
    /// The pointer in `system` is one of the system it names, and lives as long as the result.
    pub unsafe fn screen(
        &self,
        system: WindowSystem,
        get_proc_address: impl Fn(&CStr) -> *const c_void + 'static,
        frame_due: impl Fn() + Send + Sync + 'static,
    ) -> Result<Screen, ScreenError> {
        let work = self.work.downgrade();
        let tell = move |there: bool| {
            if let Some(work) = work.upgrade() {
                let _ = work.send(Work::Do(Box::new(move |d| d.place(there))));
            }
        };
        Screen::new(self.shared.place.clone(), system, get_proc_address, frame_due, tell)
    }

    /// mpv's own output, for a program that hangs it into its window (see [`Chain`]). It may wait a
    /// moment for mpv to start.
    pub fn chain(&self) -> Result<Chain, ScreenError> {
        self.shared.place.wait().map(Chain::new)
    }

    // ------------------------------------------------------------------------------ to do

    fn with(&self, f: impl FnOnce(&Rc<Desk>) + Send + 'static) {
        let _ = self.work.send(Work::Do(Box::new(f)));
    }

    /// Something the user did himself: it answers "Are you still watching?" before that is asked.
    fn by_hand(&self, f: impl FnOnce(&Rc<Desk>) + Send + 'static) {
        self.with(move |d| {
            d.ctx.last_input.set(Instant::now());
            f(d);
        });
    }

    fn plays(&self, f: impl FnOnce(&Rc<Desk>) + Send + 'static) {
        let _ = self.work.send(Work::Play(Box::new(move |d| {
            d.ctx.last_input.set(Instant::now());
            f(d);
        })));
    }

    async fn asks<T: Send + 'static>(&self, f: impl FnOnce(&Rc<Desk>, oneshot::Sender<T>) + Send + 'static) -> Option<T> {
        let (send, answer) = oneshot::channel();
        self.with(move |d| f(d, send));
        answer.await.ok()
    }

    /// Plays items in place of what is there. A series, a season, a collection or a playlist is
    /// opened, an episode brings those after it.
    pub fn play(&self, items: Vec<BaseItemDto>, options: PlayOptions) {
        self.plays(move |d| d.play(items, options));
    }

    /// The same with the id of an item alone.
    pub fn play_id(&self, id: String, options: PlayOptions) {
        self.plays(move |d| d.play_id(id, options));
    }

    /// Music that goes with an item.
    pub fn play_mix(&self, id: String) {
        self.plays(move |d| d.play_mix(id));
    }

    /// Those of the server, else those of the web, in the player or the browser
    /// ([`Wants::Browser`]).
    pub fn play_trailers(&self, item: BaseItemDto) {
        self.plays(move |d| d.play_trailers(&item));
    }

    /// The versions of an item as they would be played, with the addresses of their subtitles, for
    /// [`Details::set_sources`](crate::jellyfin::details::Details::set_sources). None: no answer.
    pub async fn sources(&self, item: BaseItemDto) -> Option<Vec<MediaSourceInfo>> {
        let ask = move |d: &Rc<Desk>, answer: oneshot::Sender<_>| {
            let playback = d.ctx.playback.clone();
            tokio::task::spawn_local(async move { drop(answer.send(playback.playback_media_sources(&item).await)) });
        };
        self.asks(ask).await.flatten()
    }

    /// Puts items into the queue: `next` after what plays, else at the end.
    pub fn queue(&self, items: Vec<BaseItemDto>, next: bool) {
        self.plays(move |d| d.queue(items, next));
    }

    /// Entry `queue_id` of the queue plays now, from this place in ticks.
    pub fn play_entry(&self, queue_id: String, start_ticks: i64) {
        self.plays(move |d| d.ctx.playback.set_current_playlist_item(&queue_id, start_ticks));
    }

    pub fn remove_entries(&self, queue_ids: Vec<String>) {
        self.by_hand(move |d| d.ctx.playback.remove_from_queue(&queue_ids));
    }

    /// Takes one entry out; [`undo_remove`](Self::undo_remove) puts it back.
    pub fn remove_entry(&self, queue_id: String) {
        self.by_hand(move |d| d.remove_entry(&queue_id));
    }

    pub fn undo_remove(&self) {
        self.by_hand(|d| d.undo_remove());
    }

    pub fn move_entry(&self, queue_id: String, to: usize) {
        self.by_hand(move |d| d.ctx.playback.move_queue_item(&queue_id, to));
    }

    /// All but what plays.
    pub fn clear_queue(&self) {
        self.by_hand(|d| d.ctx.playback.clear_queue());
    }

    pub fn set_repeat(&self, mode: RepeatMode) {
        self.by_hand(move |d| d.set_repeat(mode));
    }

    pub fn set_shuffle(&self, mode: ShuffleMode) {
        self.by_hand(move |d| d.set_shuffle(mode));
    }

    /// `flash`: a sign in the picture says what it does now.
    pub fn play_pause(&self, flash: bool) {
        self.by_hand(move |d| d.play_pause(flash));
    }

    pub fn set_paused(&self, paused: bool) {
        self.by_hand(move |d| d.set_paused(paused));
    }

    /// In seconds.
    pub fn seek(&self, to: f64) {
        self.by_hand(move |d| d.seek_to(to));
    }

    /// To a part of the length, 0 to 1.
    pub fn seek_part(&self, part: f64) {
        self.by_hand(move |d| d.seek_part(part, false));
    }

    pub fn seek_by(&self, secs: f64) {
        self.by_hand(move |d| d.seek_by(secs));
    }

    /// As far as the user set it: back (-1) or on (1). Several in a row add up.
    pub fn skip(&self, direction: i32) {
        self.by_hand(move |d| d.skip(direction));
    }

    pub fn next_track(&self) {
        self.by_hand(|d| d.change_track(true));
    }

    /// The item before. Of music the start of the song first, when it is a few seconds in.
    pub fn previous_track(&self) {
        self.by_hand(|d| d.change_track(false));
    }

    /// The item before, wherever this one is (a double click in the music bar).
    pub fn previous_item(&self) {
        self.by_hand(|d| {
            if !d.group_changes(false) {
                d.ctx.playback.previous_track(false);
            }
        });
    }

    pub fn next_chapter(&self) {
        self.by_hand(|d| d.chapter(true));
    }

    pub fn previous_chapter(&self) {
        self.by_hand(|d| d.chapter(false));
    }

    /// In percent, up to [`Volume::max`].
    pub fn set_volume(&self, percent: f64) {
        self.by_hand(move |d| d.ctx.playback.set_volume(percent));
    }

    /// A place on the slider, 0 to 1.
    pub fn set_volume_slider(&self, place: f32) {
        self.by_hand(move |d| {
            let max = d.ctx.playback.volume_max();
            d.ctx.playback.set_volume(media_rules::volume::from_slider(place, max));
        });
    }

    /// One step up (1) or down (-1). `held`: the key is held down; it stops at 100.
    pub fn step_volume(&self, direction: i32, held: bool) {
        self.by_hand(move |d| if direction > 0 { d.ctx.playback.volume_up(!held) } else { d.ctx.playback.volume_down() });
    }

    /// One notch of the wheel. A turn stops at 100; the next one, after a rest, goes above.
    pub fn turn_volume(&self, up: bool) {
        self.by_hand(move |d| d.turn_volume(up));
    }

    pub fn set_muted(&self, muted: bool) {
        self.by_hand(move |d| d.ctx.core.set_muted(muted));
    }

    pub fn toggle_mute(&self) {
        self.by_hand(|d| d.ctx.playback.toggle_mute());
    }

    pub fn set_speed(&self, speed: f64) {
        self.by_hand(move |d| d.set_speed(speed));
    }

    pub fn step_speed(&self, direction: i32) {
        self.by_hand(move |d| d.step_speed(direction));
    }

    /// In percent of the picture; it lasts until the player closes.
    pub fn set_brightness(&self, percent: f64) {
        self.by_hand(move |d| d.set_brightness(percent));
    }

    /// The index of a [`Track`].
    pub fn set_audio(&self, index: i32) {
        self.by_hand(move |d| d.set_audio(index));
    }

    /// The index of a [`Track`]; -1: none.
    pub fn set_subtitle(&self, index: i32) {
        self.by_hand(move |d| d.set_subtitle(index));
    }

    pub fn set_furigana(&self, which: Readings) {
        self.by_hand(move |d| d.set_furigana(which));
    }

    pub fn set_second_subtitle(&self, index: i32) {
        self.by_hand(move |d| d.set_second_subtitle(index));
    }

    /// What a file dialog for [`Player::add_subtitles`] shows.
    pub const SUBTITLE_FILES: &[&str] = tracks::EXTENSIONS;

    /// Whether a file can be added as subtitles, by its name: to say so while it is held over the
    /// window (the texts `SubDrop` and `SubDropBad`).
    pub fn takes_subtitles(name: &str) -> bool {
        tracks::takes(name)
    }

    /// Files of this computer for what plays, all that were chosen or dropped at once: subtitles,
    /// or archives (zip, 7z) with some. When it is not clear which one fits, the finder asks.
    pub fn add_subtitles(&self, files: Vec<PathBuf>) {
        self.by_hand(move |d| d.add_subtitles(files));
    }

    /// "Remove all": every subtitle file that was added, also to what plays.
    pub fn remove_added_subtitles(&self) {
        self.by_hand(|d| own_subtitles::remove_all(&d.ctx));
    }

    /// In seconds; more is later.
    pub fn set_subtitle_delay(&self, secs: f64) {
        self.by_hand(move |d| d.set_subtitle_delay(secs));
    }

    pub fn open_delay_bar(&self, open: bool) {
        self.by_hand(move |d| d.open_delay_bar(open));
    }

    /// The id of a row of [`PlayerState::timing`].
    pub fn timing_chosen(&self, id: String) {
        self.by_hand(move |d| d.timing_chosen(&id));
    }

    /// The id of a row of [`PlayerState::subtitle_size`].
    pub fn subtitle_size_chosen(&self, id: String) {
        self.by_hand(move |d| d.subtitle_size_chosen(&id));
    }

    /// After [`PlayerEvent::SubtitlesMoved`].
    pub fn undo_match(&self) {
        self.by_hand(|d| d.undo_match());
    }

    /// In milliseconds, for what plays and the next episodes of its show; above 0 the sound comes
    /// later. It adds to the one in the user's `mpv.conf`, or without one to the one set for the
    /// screen's rate, and to that of the sound output.
    pub fn set_audio_delay(&self, ms: f64) {
        self.by_hand(move |d| d.set_audio_delay(ms.round() as i32));
    }

    /// One of the modes of the setting `video.aspect`.
    pub fn set_aspect(&self, mode: String) {
        self.by_hand(move |d| d.set_aspect(&mode));
    }

    /// A mode for this visit of the player only (a pinch); none: the setting again.
    pub fn zoom(&self, mode: Option<String>) {
        self.by_hand(move |d| d.zoom(mode));
    }

    /// Bits a second; 0: measured.
    pub fn set_quality(&self, bitrate: i64) {
        self.by_hand(move |d| d.set_quality(bitrate));
    }

    pub fn frame_step(&self, back: bool) {
        self.by_hand(move |d| d.frame_step(back));
    }

    /// Saves or copies the picture that shows.
    pub fn take_frame(&self, subtitles: bool, target: FrameTarget) {
        self.by_hand(move |d| d.take_frame(subtitles, target));
    }

    pub fn toggle_favorite(&self) {
        self.by_hand(|d| d.toggle_favorite());
    }

    /// The second time shows what is left, or the whole length.
    pub fn toggle_remaining(&self) {
        self.by_hand(|d| d.toggle_remaining());
    }

    /// Closes the file, the decoder and the sound output, and starts the same item where it is.
    pub fn reset(&self) {
        self.by_hand(|d| d.reset());
    }

    /// The button of [`PlayerState::skip`].
    pub fn skip_segment(&self) {
        self.by_hand(|d| d.skip_segment());
    }

    /// The buttons of [`PlayerState::up_next`].
    pub fn up_next_now(&self) {
        self.by_hand(|d| d.up_next_now());
    }

    pub fn hide_up_next(&self) {
        self.by_hand(|d| d.hide_up_next());
    }

    /// Nothing follows what plays, or something does again.
    pub fn stop_after_this(&self, on: bool) {
        self.by_hand(move |d| d.stop_after_this(on));
    }

    /// The button of [`PlayerState::sleep`].
    pub fn sleep_not_yet(&self) {
        self.by_hand(|d| d.sleep_not_yet());
    }

    /// The answer to [`PlayerState::question`]. Closing it without an answer is a no.
    pub fn answer(&self, id: u64, yes: bool) {
        self.by_hand(move |d| d.answer(id, yes));
    }

    /// "Forget choices for this show" of its menu: the series, or an episode of it. The answer is
    /// [`PlayerEvent::Forgotten`].
    pub fn forget_show(&self, item: BaseItemDto) {
        self.by_hand(move |d| d.forget_show(item));
    }

    pub fn remember_show_again(&self) {
        self.by_hand(|d| d.remember_show_again());
    }

    /// Takes back what was asked for last, if its picture is not there yet: something else was
    /// clicked, and the program still has to find out what that is. What plays goes on, also in a
    /// group, which keeps what it was already told to play.
    pub fn take_back(&self) {
        self.by_hand(|d| d.ctx.playback.take_back());
    }

    /// Ends the playback and empties the queue.
    pub fn stop(&self) {
        self.by_hand(|d| d.stop());
    }

    /// The user leaves the player: a video stops, music goes on.
    pub fn leave(&self) {
        self.by_hand(|d| d.leave());
    }

    // ------------------------------------------------------------------------------ menus and keys

    /// The rows of a menu as they are now.
    pub async fn menu(&self, which: Menu) -> Vec<Row> {
        self.asks(move |d, answer| drop(answer.send(d.menu(which)))).await.unwrap_or_default()
    }

    /// A [`Row`] was chosen.
    pub fn choose(&self, id: String) {
        self.by_hand(move |d| d.choose(&id));
    }

    /// A key went down in the player. True: it is used up. `tv_input` as in [`keys::player_key`].
    ///
    /// The user's own bindings of mpv come first.
    pub fn key_down(&self, key: Key, tv_input: bool) -> bool {
        if self.shared.keys.get().is_some_and(|k| k.pressed(key)) {
            self.by_hand(|d| d.learn_keys());
            return true;
        }
        let m = key.mods;
        let does = match (m.ctrl, m.alt || m.meta) {
            (_, true) => None,
            (true, _) => keys::player_ctrl_key(key.name, m.shift),
            (false, _) => keys::works(key.name, m.shift, self.shared.out.state.borrow().furigana.is_some(), tv_input),
        };
        let Some(does) = does else {
            self.by_hand(|_| {});
            return false;
        };
        self.press(does, key.repeat);
        true
    }

    /// True when the user's bindings had it.
    pub fn key_up(&self, name: &str, mods: KeyMods) -> bool {
        self.shared.keys.get().is_some_and(|k| k.released(name, mods))
    }

    /// The player lost the keyboard: no key is held any more.
    pub fn release_keys(&self) {
        if let Some(k) = self.shared.keys.get() {
            k.release_all();
        }
    }

    /// A mouse button on the video. True: a binding of the user took it.
    pub fn mouse(&self, button: Mouse, double: bool, mods: KeyMods) -> bool {
        self.shared.keys.get().is_some_and(|k| k.mouse(button, double, mods))
    }

    /// The wheel over the video, in pixels (`dy` over 0: up). True: a binding of the user took it.
    pub fn wheel(&self, dx: f32, dy: f32, mods: KeyMods) -> bool {
        self.shared.keys.get().is_some_and(|k| k.wheel(dx, dy, mods))
    }

    /// Does what a key does, wherever it comes from.
    pub fn press(&self, key: PlayerKey, held: bool) {
        self.by_hand(move |d| d.key(key, held));
    }

    // ------------------------------------------------------------------------------ what the interface tells

    /// To be told whenever something of it changes.
    pub fn around(&self, now: Around) {
        self.with(move |d| d.around(now));
    }

    /// The user is there (the mouse moves).
    pub fn touched(&self) {
        self.by_hand(|_| {});
    }

    /// How wide the screen is in pixels ("as large as the screen" is one of the resolutions).
    pub fn set_screen_width(&self, pixels: i32) {
        self.with(move |d| d.ctx.screen_width.set(pixels));
    }

    /// How many pictures a second the screen shows, for a program without a [`Display`].
    pub fn set_display_rate(&self, rate: Option<f64>) {
        self.with(move |d| d.set_display_rate(rate));
    }

    /// The files of the user's mpv folder were changed.
    pub fn read_mpv_folder(&self) {
        self.with(|d| d.read_mpv_folder());
    }

    // ------------------------------------------------------------------------------ statistics

    /// A property of mpv by its name; `Node::None` when there is none.
    pub async fn ask(&self, name: &str) -> Node {
        let name = name.to_owned();
        self.asks(move |d, answer| d.probe.ask(&name, answer)).await.unwrap_or(Node::None)
    }

    /// The same, for as long as the receiver is kept: it changes with the property.
    pub async fn observe(&self, name: &str) -> Option<watch::Receiver<Node>> {
        let name = name.to_owned();
        self.asks(move |d, answer| drop(answer.send(d.probe.observe(&name)))).await
    }

    /// A property as mpv writes it for people.
    pub async fn ask_text(&self, name: &str) -> String {
        let name = name.to_owned();
        self.asks(move |d, answer| drop(answer.send(d.ctx.core.osd_string(&name)))).await.unwrap_or_default()
    }

    /// A command for mpv, as `input.conf` has them.
    pub fn command(&self, line: String) {
        self.by_hand(move |d| {
            if let Err(e) = d.ctx.core.user_command(&line) {
                log::warn!("mpv {line}: {e}");
            }
        });
    }

    /// The lines of mpv's log from now on, without tokens; and those that were already said.
    pub fn mpv_log(&self) -> (Vec<LogLine>, broadcast::Receiver<LogLine>) {
        let to_come = self.shared.log.listen();
        (self.shared.log.so_far(), to_come)
    }

    pub async fn facts(&self) -> Facts {
        self.asks(|d, answer| drop(answer.send(d.facts()))).await.unwrap_or_default()
    }

    /// What the server says of this play: how and why it converts. It is asked anew each time.
    pub async fn session_info(&self) -> Result<Option<SessionInfoDto>, String> {
        self.asks(|d, answer| d.session_info(answer)).await.unwrap_or(Ok(None))
    }

    pub fn drawing(&self) -> Drawing {
        self.shared.place.drawing()
    }

    // ------------------------------------------------------------------------------ the end

    /// Stops, tells the server where, and ends mpv; waits so long at most. True: all of that
    /// happened. A [`Screen`] may still be there; it draws nothing any more.
    pub fn close(&self, limit: Duration) -> bool {
        let (done, wait) = mpsc::sync_channel(1);
        self.work.send(Work::Close(done, limit)).is_err() || wait.recv_timeout(limit) != Err(mpsc::RecvTimeoutError::Timeout)
    }
}
