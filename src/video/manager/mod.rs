//! Plays the items of the queue, one after the other (PLAY-016…PLAY-031, PLAY-037…PLAY-051,
//! PLAY-061…PLAY-089).
//!
//! It lives on the player's thread. What the server is asked runs on the engine's threads ([`bg`]);
//! mpv is reached through [`Core`].

mod events;
pub mod expand;
mod failure;
mod line;
mod negotiate;
pub mod report;
mod reset;
pub mod rules;
mod start;
#[cfg(test)]
mod stories;
mod transport;
mod wishes;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use jellyfin_api::Client;
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaSourceInfo, MediaStream, MediaStreamType, MediaType};
use media_rules::retry::Cause;
use media_rules::tracks::Chosen;
use tokio::sync::oneshot;

use self::report::ReportQueue;
use self::rules::{ResetState, Restart, RetryFlags, Start, StartCheck, VideoCheck};
use super::core::{Chapter, Core, LoadOptions, PlaybackState, Task};
use super::device_profile::ProfileSettings;
use super::queue::{PlayQueue, RepeatMode, ShuffleMode};
use super::reporting::{ProgressThrottle, ticks_to_secs};
use super::still_watching::StillWatching;
use super::stream::{Endpoint, StreamInfo};
use super::world::World;

/// Options for [`Manager::play`] (PLAY-016).
#[derive(Debug, Clone)]
pub struct PlayOptions {
    pub start_index: usize,
    pub start_ticks: Option<i64>,
    /// `start_ticks` is a saved position: playback goes back a little from there.
    pub resume: bool,
    pub media_source_id: Option<String>,
    pub audio_stream_index: Option<i32>,
    pub subtitle_stream_index: Option<i32>,
    pub shuffle: bool,
    /// Video goes to the player (default true; theme videos play behind the page).
    pub fullscreen: bool,
    /// Looking something up in an episode ("Play from here"): the server hears nothing until
    /// [`QUIET_SECS`] were really played, and nothing follows. Kept on the queue entry.
    pub quiet: bool,
    /// One item for a group of the server: exactly this one from exactly there, paused, at the usual
    /// speed. What follows is the group's to say. (The player sets it itself.)
    pub group: bool,
}

/// What is waited for without an event of its own is looked at this often.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// Played this long, it is no longer a look at one line: the server is told from here on.
pub const QUIET_SECS: f64 = 300.0;

impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            start_index: 0,
            start_ticks: None,
            resume: false,
            media_source_id: None,
            audio_stream_index: None,
            subtitle_stream_index: None,
            shuffle: false,
            fullscreen: true,
            quiet: false,
            group: false,
        }
    }
}

/// What happens in the player.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEvent {
    /// A new item started (first frame pending).
    Started,
    /// Playback stopped; `next` = another item follows.
    Stopped { next: bool },
    State(PlaybackState),
    TimeUpdate { position: f64, duration: f64 },
    Volume { volume: f64, muted: bool },
    Queue,
    Repeat(RepeatMode),
    Shuffle(ShuffleMode),
    /// Track list changed (mpv tracks, or `mediastreamschange` after a live-stream refresh).
    Tracks,
    Chapters,
    Rate(f64),
    /// Seekable cached ranges in seconds (PLAY-099).
    Buffered(Vec<(f64, f64)>),
    /// Fatal error; the value is a translation key or a raw message (PLAY-069).
    Error(String),
    /// A play request was refused before anything changed (no items, a placeholder, no player
    /// for the media type): what was playing keeps playing.
    RequestError(String),
    /// Nothing could be put into the queue; `gone`: the server does not have the item any more.
    NotQueued { gone: bool },
    /// A video is about to be negotiated (PlaybackInfo): the player can open at once with the
    /// item's artwork instead of the click looking dead until the stream is ready.
    Preparing(Box<BaseItemDto>),
    /// Audio player error: shown as a toast `media error: …` (PLAY-070).
    AudioError(String),
    /// A video of the server stopped with an error (PLAY-070). The queue stays as it is until
    /// [`Manager::try_again`] or [`Manager::give_up`]. `reason` is a translation
    /// key; `convertible`: the server may convert the file and was not asked to yet; `server`: the
    /// file comes over the network.
    Failed { reason: String, cause: Cause, convertible: bool, server: bool },
    /// What plays was not allowed to start, or not wanted any more (PLAY-024).
    Cancelled,
    /// What was asked for last is on its way (true), or here; also when nothing comes of it.
    Loading(bool),
    /// "Are you still watching?" The start waits for [`Manager::still_watching`] (PLAY-160).
    StillWatching,
    /// A text key to say once.
    Notice(&'static str),
}

/// Settings captured per playback start (Send).
#[derive(Debug, Clone, Default)]
pub struct PlaySettings {
    pub profile: ProfileSettings,
    pub max_streaming_bitrate: Option<i32>,
    pub always_burn_in: bool,
    pub enable_cinema_mode: bool,
    pub enable_next_episode_autoplay: bool,
    pub remember_audio: bool,
    pub remember_subtitles: bool,
    pub skip_back_ms: i64,
    pub skip_forward_ms: i64,
    /// "When resuming, go back".
    pub resume_back_secs: u32,
    pub default_speed: f64,
    pub saved_volume: Option<f64>,
}

/// What the manager asks others for.
#[allow(clippy::type_complexity)]
pub struct Deps {
    pub api: Box<dyn Fn() -> Option<Client>>,
    pub settings: Box<dyn Fn() -> PlaySettings>,
    pub save_volume: Box<dyn Fn(f64)>,
    /// Puts the subtitle files the user added into a source of the item.
    pub own_streams: Box<dyn Fn(&BaseItemDto, &mut MediaSourceInfo)>,
    /// The audio and the subtitle track an item starts with when the user picked none; with the
    /// id of the version, when it is known.
    pub choose: Box<dyn Fn(&BaseItemDto, Option<&str>, Carried) -> (Chosen, Chosen)>,
    /// The speed the user chose for the show of the item.
    pub show_speed: Box<dyn Fn(&BaseItemDto) -> Option<f64>>,
}

type Listener = Rc<dyn Fn(&PlaybackEvent)>;

/// The tracks of the item before that were found again in the next one (PLAY-053).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Carried {
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
}

/// What is currently loaded.
#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub item: BaseItemDto,
    pub source: MediaSourceInfo,
    pub stream: StreamInfo,
    pub audio_index: Option<i32>,
    pub subtitle_index: Option<i32>,
    /// The chosen subtitle that could not be loaded: it is off here, and still the user's choice.
    pub failed_subtitle: Option<i32>,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub rate: f64,
    pub start_wall_ticks: i64,
    pub started: bool,
    pub chapters: Vec<Chapter>,
    /// Max streaming bitrate sent with PlaybackInfo (quality menu, PLAY-148).
    pub max_bitrate: Option<i64>,
    /// Automatic bitrate detection was on for this play (PLAY-148).
    pub auto_bitrate: bool,
    /// Monotonic seconds of the last live-stream media info refresh (PLAY-060).
    pub live_info_at: f64,
    /// More than one source, or a non-default version was picked (PLAY-041, PLAY-047/048).
    pub has_alternate_versions: bool,
    /// Seekable cached ranges in seconds (reported as BufferedRanges, PLAY-061).
    pub buffered: Vec<(f64, f64)>,
}

impl NowPlaying {
    /// The subtitle that is chosen, also if it could not be loaded.
    pub fn chosen_subtitle(&self) -> Option<i32> {
        self.failed_subtitle.or(self.subtitle_index)
    }
    pub fn is_audio(&self) -> bool {
        self.item.media_type == Some(MediaType::Audio)
    }
    pub fn is_video(&self) -> bool {
        self.item.media_type == Some(MediaType::Video)
    }
    pub fn can_seek(&self) -> bool {
        self.duration > 0.0 || self.stream.is_hls
    }
    /// A broadcast without an end: there is no position to come back to.
    pub fn is_live(&self) -> bool {
        self.item.r#type == Some(K::TvChannel) || self.source.is_infinite_stream.unwrap_or(false)
    }
    /// Chapter start times in seconds: the item's Chapters (StartPositionTicks), else mpv's (PLAY-084).
    pub fn chapter_times(&self) -> Vec<f64> {
        match self.item.chapters.as_ref().filter(|c| !c.is_empty()) {
            Some(c) => c.iter().map(|c| ticks_to_secs(c.start_position_ticks.unwrap_or(0))).collect(),
            None => self.chapters.iter().map(|c| c.time).collect(),
        }
    }
}

/// Result of a chapter navigation (PLAY-084).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChapterJump {
    Seek(i64),
    NextTrack,
    PreviousTrack,
}

/// An appended next audio item (gapless queue).
#[derive(Debug, Clone)]
struct Prefetched {
    playlist_item_id: String,
    now: NowPlaying,
}

#[derive(Default)]
struct Inner {
    queue: PlayQueue,
    /// The other episodes of the series are still asked for.
    filling: Option<Filling>,
    now: Option<NowPlaying>,
    /// The loaded item is a quiet one (the queue may already stand on the next).
    now_quiet: bool,
    listeners: Vec<(u64, Listener)>,
    next_listener: u64,
    throttle: ProgressThrottle,
    play_next_after_ended: bool,
    changing_stream: bool,
    progress_timer: Option<Task>,
    endpoint: Option<Endpoint>,
    /// The `generation` at which the connection was measured last.
    measured_for: Option<u64>,
    /// The loudness of what plays is changed by so many dB.
    gain_db: Option<f64>,
    play_options: PlayOptions,
    generation: u64,
    /// Next negotiation disables direct play (transcode retry, PLAY-068).
    retry: Option<RetryFlags>,
    /// The bitrate for the next negotiation in place of the usual one, and whether it was measured
    /// ("Auto").
    bitrate_override: Option<(i64, bool)>,
    /// Run the pre-play interceptors for the next start; `Some(is_first_item)`.
    intercept: Option<bool>,
    still_watching: StillWatching,
    ctx: Option<Weak<World>>,
    /// Who waits for the answer to "Are you still watching?".
    question: Option<oneshot::Sender<bool>>,
    /// Volume events are ignored while the audio fade-out runs (PLAY-106).
    fading: bool,
    prefetch: Option<Prefetched>,
    prefetching: bool,
    /// Playback rate chosen in this app session, reapplied to every new video (PLAY-086, PLAY-W13).
    session_rate: Option<f64>,
    /// The next start renegotiates the same item (`changeStream`): keep the live stream and the
    /// subtitle offset (PLAY-050).
    stream_change: Option<StreamChange>,
    /// A player reset runs (until its new file is handed to mpv).
    resetting: bool,
    /// What the reset starts with, while it waits for mpv to close.
    restart: Option<Restart>,
    /// The item on its way to mpv.
    start: Start,
    /// Counts what was asked for by hand: plays, stops and jumps in the queue.
    asked: u64,
    /// The number of the last [`Manager::take_back`].
    taken_back: u64,
    /// A play of the full-window player whose first picture has not come yet.
    clicked: bool,
    /// The items of the last play are still asked for; somebody waits for it.
    expanding: bool,
    waited_for: bool,
    /// The retry flags the current item was negotiated with: a reset keeps them.
    used_retry: Option<RetryFlags>,
    /// The current item started through a stream change (PLAY-050/168).
    last_start_stream_change: bool,
    /// The current item started with a subtitle track that was asked for, not chosen by the app.
    subtitle_picked: bool,
    /// The same of the start that is tried again.
    picked_before: Option<bool>,
    /// Version name to match in the next item (PLAY-048).
    match_source_name: Option<String>,
    /// Cinema-mode intros play with only `{fullscreen}`; the main item keeps the truncated play
    /// options (PLAY-022 `truncatePlayOptions`).
    main_after_intros: Option<MainAfterIntros>,
    /// Asked for with the item that is starting: whether something plays before it.
    intros: Option<tokio::task::JoinHandle<Vec<BaseItemDto>>>,
    /// PLAY-071: seconds of continuous playback of the current file, and the last position seen
    /// (a resume seek or a stream reload starts far from 0, so the absolute position says nothing).
    video_check: VideoCheck,
    /// The playing item restarted (quality / track change) at this position (ticks): a transcode
    /// may begin at the keyframe before it, so the first position report seeks the rest of the
    /// way (the change must not replay the last seconds).
    exact_start: Option<i64>,
    /// A start at a position (resume, remote PlayNow with StartPositionTicks): the first position
    /// report is checked against it. An mkv whose cue index arrived cut short (a network error
    /// while mpv parsed it) seeks to the last cue it has, possibly a long way from the target.
    start_check: Option<StartCheck>,
    /// URL and options of the current file's load, for a reload at the start position.
    last_load: Option<(String, LoadOptions)>,
    /// "Stop after this": the next item does not start.
    stop_after: bool,
    /// The video that stopped with an error, until it is tried again or given up.
    failure: Option<Failure>,
    /// Where the current file was asked to start (ticks), and whether its first picture came.
    start_ticks: i64,
    began: bool,
    /// Where a seek goes that has not arrived yet (ticks).
    sought: Option<i64>,
    /// The queue entry whose file already played, straight from the server.
    direct_ok: Option<String>,
    /// The item that ended long before its end, and where (ticks).
    cut_at: Option<(String, i64)>,
}

/// An episode began before the others of its series were there.
#[derive(Debug)]
struct Filling {
    /// The last entry of the queue it began with: those after it go behind it, and behind what was
    /// put `next` meanwhile.
    last: String,
    next: Vec<String>,
    /// The next (true) or the previous one was asked for meanwhile, as [`Manager::ask`] counts.
    wanted: Option<(bool, u64)>,
}

/// A video that stopped with an error: what "Try again" plays.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedPlay {
    pub playlist_item_id: String,
    pub at_ticks: i64,
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
}

/// [`FailedPlay`] with what else the new start keeps.
#[derive(Debug, Clone)]
struct Failure {
    play: FailedPlay,
    source_id: Option<String>,
    max_bitrate: Option<i64>,
    retry: Option<RetryFlags>,
    /// How to ask the server to convert the file.
    convert: Option<RetryFlags>,
    /// It had played: the new start goes on exactly there, with the same speed and offset.
    change: Option<StreamChange>,
    /// The subtitle track was asked for, not chosen by the app.
    picked: bool,
}

/// The requested item's options, applied when playback reaches it after the intros (PLAY-022).
#[derive(Debug, Clone)]
struct MainAfterIntros {
    playlist_item_id: String,
    media_source_id: Option<String>,
    audio_stream_index: Option<i32>,
    subtitle_stream_index: Option<i32>,
}

/// What a `changeStream` carries into the renegotiation (PLAY-050).
#[derive(Debug, Clone, Default)]
struct StreamChange {
    live_stream_id: Option<String>,
    /// The player is reset: what the new start puts back, and the old live stream is closed.
    reset: Option<ResetState>,
}

/// An entry taken out of the queue, for "Undo".
pub struct Removed {
    place: (super::queue::QueueItem, usize, usize),
    /// The ids that stayed: they tell whether it is still that queue.
    others: Vec<String>,
}

#[derive(Clone)]
pub struct Manager {
    inner: Rc<RefCell<Inner>>,
    player: Core,
    deps: Rc<Deps>,
    reports: Arc<ReportQueue>,
    /// What is put into the queue: one after the other, as it was asked for.
    queueing: Rc<tokio::sync::Mutex<()>>,
}

fn now_ticks() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64 * 10_000).unwrap_or(0)
}

fn mono_secs() -> f64 {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// Runs on the engine's threads; the player's thread goes on meanwhile.
async fn bg<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> T {
    match tokio::spawn(f).await {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

impl Manager {
    pub fn new(player: Core, deps: Deps) -> Self {
        let pm = Manager {
            inner: Rc::new(RefCell::new(Inner { queue: PlayQueue::new(), play_next_after_ended: true, ..Default::default() })),
            player,
            deps: Rc::new(deps),
            reports: Arc::default(),
            queueing: Rc::default(),
        };
        let weak = pm.downgrade();
        pm.player.subscribe(move |ev| {
            if let Some(pm) = weak() {
                pm.on_core_event(ev);
            }
        });
        pm
    }

    /// The manager again, as long as somebody has it.
    fn downgrade(&self) -> impl Fn() -> Option<Self> + 'static {
        let weak = Rc::downgrade(&self.inner);
        let (player, deps, reports, queueing) = (self.player.clone(), self.deps.clone(), self.reports.clone(), self.queueing.clone());
        move || Some(Self { inner: weak.upgrade()?, player: player.clone(), deps: deps.clone(), reports: reports.clone(), queueing: queueing.clone() })
    }

    /// Gives the manager the settings and the session. Called once.
    pub fn attach(&self, ctx: Weak<World>) {
        self.inner.borrow_mut().ctx = Some(ctx);
    }

    fn ctx(&self) -> Option<Rc<World>> {
        self.inner.borrow().ctx.as_ref().and_then(Weak::upgrade)
    }

    pub fn core(&self) -> &Core {
        &self.player
    }

    pub fn subscribe(&self, f: impl Fn(&PlaybackEvent) + 'static) -> u64 {
        let mut i = self.inner.borrow_mut();
        i.next_listener += 1;
        let id = i.next_listener;
        i.listeners.push((id, Rc::new(f)));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.borrow_mut().listeners.retain(|(i, _)| *i != id);
    }

    fn emit(&self, ev: PlaybackEvent) {
        let listeners: Vec<_> = self.inner.borrow().listeners.iter().map(|(_, l)| l.clone()).collect();
        for l in listeners {
            l(&ev);
        }
    }

    /// Whether the current play was started for the full-window player (not a theme video, SHELL-122).
    pub fn is_fullscreen_playback(&self) -> bool {
        self.inner.borrow().play_options.fullscreen
    }

    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.inner.borrow().now.clone()
    }

    /// What plays is a group's from now on, and nothing comes after it by itself.
    pub fn group_has_it(&self) {
        {
            let mut i = self.inner.borrow_mut();
            i.play_options.group = true;
            i.clicked = false;
            i.filling = None;
            i.stop_after = false;
        }
        self.clear_queue();
    }

    /// An item of a group has ended, and the player does not wait for another one any more.
    pub fn nothing_follows(&self) {
        {
            let mut i = self.inner.borrow_mut();
            if !i.play_options.group || i.now.is_some() || i.start.on || i.queue.current().is_none() {
                return;
            }
            if i.start.reporting > 0 && !i.play_next_after_ended {
                // (It was stopped while the server hears of its end, which is told after that.)
                return;
            }
            i.queue.clear();
        }
        self.emit(PlaybackEvent::Queue);
        self.emit(PlaybackEvent::Stopped { next: false });
    }

    /// The group is over: what plays goes on as if it had been started alone, an episode with the
    /// others of its series.
    pub fn alone_again(&self) {
        let of_series = {
            let mut i = self.inner.borrow_mut();
            if !std::mem::take(&mut i.play_options.group) {
                return;
            }
            let current = i.queue.current().cloned();
            let of_series = current.and_then(|q| Some((q.playlist_item_id, q.item.series_id.filter(|_| q.item.r#type == Some(K::Episode))?, q.item.id?)));
            i.filling = of_series.as_ref().map(|(last, ..)| Filling { last: last.clone(), next: Vec::new(), wanted: None });
            of_series
        };
        if let (Some((_, series, id)), Some(api)) = (of_series, (self.deps.api)()) {
            self.fill_queue(api, series, id);
        }
    }

    /// An item is on its way (chosen, its file not loaded yet).
    pub fn is_starting(&self) -> bool {
        self.inner.borrow().start.on
    }

    /// Where the server is, once a play has asked for it.
    pub fn known_endpoint(&self) -> Option<Endpoint> {
        self.inner.borrow().endpoint
    }

    pub fn gain_db(&self) -> Option<f64> {
        self.inner.borrow().gain_db
    }

    pub fn is_playing(&self) -> bool {
        self.inner.borrow().now.is_some()
    }

    /// Something plays or is about to: also between two items, while the server is told of the one
    /// that ended, and while a video that failed waits for an answer.
    fn is_busy(&self) -> bool {
        let i = self.inner.borrow();
        i.now.is_some() || i.expanding || i.start.on || i.start.reporting > 0 || i.failure.is_some()
    }

    pub fn queue_items(&self) -> Vec<super::queue::QueueItem> {
        self.inner.borrow().queue.items().to_vec()
    }

    pub fn current_playlist_item_id(&self) -> Option<String> {
        self.inner.borrow().queue.current_id().map(str::to_owned)
    }

    pub fn current_index(&self) -> Option<usize> {
        self.inner.borrow().queue.current_index()
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.inner.borrow().queue.repeat
    }

    pub fn shuffle_mode(&self) -> ShuffleMode {
        self.inner.borrow().queue.shuffle_mode()
    }

    pub fn can_go_next(&self) -> bool {
        self.inner.borrow().queue.next_index().is_some()
    }

    pub fn can_go_previous(&self) -> bool {
        self.inner.borrow().queue.previous_index().is_some()
    }

    /// The queue item after the current one (Up Next, PLAY-153).
    pub fn next_item(&self) -> Option<BaseItemDto> {
        let i = self.inner.borrow();
        i.queue.next_index().and_then(|n| i.queue.items().get(n)).map(|q| q.item.clone())
    }

    /// The queue item before the current one (what Previous plays for video).
    pub fn previous_item(&self) -> Option<BaseItemDto> {
        let i = self.inner.borrow();
        i.queue.previous_index().and_then(|n| i.queue.items().get(n)).map(|q| q.item.clone())
    }

    /// What was watched or marked meanwhile, on the playing item and in the queue.
    pub fn apply_user_data(&self, changes: &[crate::jellyfin::events::UserDataChange]) {
        let apply = |item: &mut BaseItemDto| {
            let mut hit = false;
            for c in changes {
                hit |= crate::jellyfin::events::apply_user_data(item, c);
            }
            hit
        };
        let queued = {
            let mut i = self.inner.borrow_mut();
            if let Some(n) = i.now.as_mut() {
                apply(&mut n.item);
            }
            i.queue.update(apply)
        };
        if queued {
            self.emit(PlaybackEvent::Queue);
        }
    }

    /// Update the cached copy of an item (e.g. after refetching UserData).
    pub fn update_now_item(&self, item: BaseItemDto) {
        if let Some(n) = self.inner.borrow_mut().now.as_mut()
            && n.item.id == item.id
        {
            n.item = item;
        }
    }

    /// The current item started through `changeStream` (quality, track or retry restarts): the
    /// subtitle offset is kept (PLAY-050, PLAY-168).
    pub fn started_by_stream_change(&self) -> bool {
        self.inner.borrow().last_start_stream_change
    }

    /// What plays is one of the intros before the item that was asked for.
    pub fn is_intro(&self) -> bool {
        let i = self.inner.borrow();
        let place = |id: &str| i.queue.items().iter().position(|q| q.playlist_item_id == id);
        i.main_after_intros.as_ref().is_some_and(|m| i.queue.current_id().is_some_and(|c| place(&m.playlist_item_id) > place(c)))
    }

    /// The current item started with a subtitle track (or Off) that was asked for, on its page or by
    /// a remote: the app does not put another one in its place.
    pub fn started_with_picked_subtitle(&self) -> bool {
        self.inner.borrow().subtitle_picked
    }

    /// "Play from here": the server has not been told that this plays ([`PlayOptions::quiet`]).
    pub fn is_quiet(&self) -> bool {
        self.inner.borrow().queue.is_quiet()
    }

    /// Audio and subtitle tracks of the current source, sorted for menus (PLAY-058).
    pub fn tracks_of(&self, kind: MediaStreamType) -> Vec<MediaStream> {
        let Some(n) = self.now_playing() else { return vec![] };
        let mut v: Vec<MediaStream> = n.source.media_streams.unwrap_or_default().into_iter().filter(|s| s.r#type == Some(kind.clone())).collect();
        crate::jellyfin::items::sort_tracks(&mut v);
        v
    }

    /// The "Maximum volume" (percent) the player goes up to.
    pub fn volume_max(&self) -> f64 {
        self.player.volume_max()
    }
}
