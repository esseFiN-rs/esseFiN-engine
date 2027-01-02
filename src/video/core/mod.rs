//! mpv, as the player needs it: options, loading, tracks, the state, and a lost sound output.
//!
//! [`Core`] lives on the player's thread. Another thread waits for mpv's events and sends them over
//! in batches; listeners ([`Core::subscribe`]) hear [`CoreEvent`]s on the player's thread.

pub mod config;
pub mod fonts;
pub mod gate;
mod lists;
#[cfg(test)]
mod live_tests;
mod opening;
pub mod sound;
pub mod sound_filters;
#[cfg(test)]
mod sound_tests;
pub mod state;
pub mod tracks;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use lists::{LIST_GROUP, group_list_changes, split_list_group};
use mpv::{EndFileReason, Event, Mpv, Node};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::subtitle_style::BOX;

pub use gate::LoadGate;
pub use state::PlaybackState;
pub use tracks::{StreamSelection, Track, TrackKind};

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    pub time: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioDevice {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    State(PlaybackState),
    /// Playback position in seconds (throttled to changes ≥ 100 ms).
    Position(f64),
    Duration(f64),
    Volume { volume: f64, muted: bool },
    Speed(f64),
    Tracks(Vec<Track>),
    /// A subtitle file of the server is there, or could not be opened.
    SubtitleOpened,
    /// It could not be opened, and this place waited for it (`second`: the second line).
    SubtitleFailed { second: bool },
    Chapters(Vec<Chapter>),
    /// Seekable cached ranges in seconds.
    Buffered(Vec<(f64, f64)>),
    /// A video output is configured (first frame can be shown).
    VideoVisible(bool),
    /// mpv's active video output driver (`current-vo`, empty when none).
    VideoOutput(String),
    /// Decoded video aspect ratio (w/h) when known.
    VideoAspect(f64),
    /// `video-params/gamma` changed. (Without the value: it may be the file before's by now.)
    VideoGamma,
    AudioDevices(Vec<AudioDevice>),
    /// Current audio codec + channel count (for S/PDIF AC3 transcoding decisions).
    AudioFormat { codec: String, channels: i64 },
    FileLoaded,
    /// Playback (re)started after loading or a seek: the first frame of the new position is up.
    PlaybackRestart,
    Ended(EndFileReason),
    Error(String),
    /// `sub-visibility`.
    SubVisibility(bool),
    /// `sid` (None = no subtitle).
    SubtitleTrack(Option<i64>),
    /// `sub-delay` in seconds (auto-pause re-arms, the offset is remembered per item).
    SubDelay(f64),
    /// The sound output was lost and every attempt to open it again failed.
    SoundLost,
    /// The output could not be had for this program alone: it is opened beside the others.
    SoundShared,
    /// The chosen sound device went while it was in use.
    DeviceGone,
    /// The sound output is missing (true), or there again.
    SoundGone(bool),
    /// The chosen sound device came back (its name), or is gone and the standard device plays ("").
    SoundMoved(String),
}

/// Options for [`Core::load`] (DESK-116).
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    pub start_secs: f64,
    pub autoplay: bool,
    pub audio: Option<StreamSelection>,
    pub subtitle: Option<StreamSelection>,
    pub is_music: bool,
    pub user_agent: Option<String>,
    /// Enable mpv's ytdl hook (YouTube trailers).
    pub ytdl: bool,
    /// Extra HTTP headers ("Key: Value").
    pub headers: Vec<String>,
    /// Start precisely at `start_secs` (a stream change of the playing item).
    pub exact_start: bool,
}

/// A volume request in percent kept within 0..`max` and rounded to whole percent.
pub fn clamp_volume(v: f64, max: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(0.0, max.max(0.0)).round()
}

// Property observation reply ids.
const OBSERVED: &[&str] = &[
    "pause",
    "core-idle",
    "paused-for-cache",
    "cache-buffering-state",
    "seeking",
    "idle-active",
    "time-pos",
    "duration",
    "volume",
    "mute",
    "speed",
    "track-list",
    "chapter-list",
    "demuxer-cache-state",
    "vo-configured",
    // Decoder aspect (before overrides), for "Force 16:9 if 4:3" (DESK-158).
    "video-dec-params/aspect",
    "audio-device-list",
    "audio-codec-name",
    "audio-params",
    "current-vo",
    "sub-visibility",
    "sid",
    "sub-delay",
    // The sound output in use (`null` = lost, [`sound`]) and the audio track.
    "current-ao",
    "aid",
    // HDR or not, as decoded.
    "video-params/gamma",
];

const HOOK_ON_LOAD: u64 = 1;
const HOOK_ON_PRELOADED: u64 = 2;
/// The reply to what [`Core::stop`] asks mpv, and above it the entry that was loaded last.
const STOPPED: u64 = 0x5354_0000_0000;

type Listener = Box<dyn Fn(&CoreEvent)>;

/// A line of mpv's own log: who says it, how much it matters (`info`, `v`, …), and the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub prefix: String,
    pub level: String,
    pub text: String,
}

pub type Heard = Box<dyn Fn(&LogLine) + Send>;
type First = Rc<dyn Fn(&Event) -> bool>;

/// What [`Core::new`] starts mpv with.
#[derive(Default)]
pub struct Start {
    /// Set after the defaults: TLS, the program's name, the output, the user's mpv folder.
    pub options: config::Opts,
    /// The top-level options of the user's `mpv.conf`, which mpv reads while it starts
    /// ([`super::user_mpv`]).
    pub user_options: config::Opts,
    /// Hears every line of mpv's log at `v` and above, on the thread that waits for mpv.
    pub heard: Option<Heard>,
}

/// Work of the player's thread that waits for its time. Dropped, it is not done.
#[must_use]
pub struct Task(Option<tokio::task::AbortHandle>);

impl Task {
    pub fn new(work: impl Future<Output = ()> + 'static) -> Self {
        Self(Some(tokio::task::spawn_local(work).abort_handle()))
    }

    pub fn is_over(&self) -> bool {
        self.0.as_ref().is_none_or(|t| t.is_finished())
    }

    /// It is done even when nobody keeps it.
    pub fn let_go(mut self) {
        self.0 = None;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            t.abort();
        }
    }
}

/// Does `f` after a time.
pub fn later(after: Duration, f: impl FnOnce() + 'static) -> Task {
    Task::new(async move {
        tokio::time::sleep(after).await;
        f();
    })
}

/// A slider that was not moved for so long is where it is to be.
const SLIDER_RESTS: Duration = Duration::from_millis(150);

/// Does `f` again and again, the first time after `each`.
pub fn every(each: Duration, f: impl Fn() + 'static) -> Task {
    Task::new(async move {
        loop {
            tokio::time::sleep(each).await;
            f();
        }
    })
}

#[derive(Default)]
struct Inner {
    /// Option values last sent by [`Core::apply_settings`]: unchanged options are not sent
    /// again, because re-setting audio options during playback makes mpv reopen the audio
    /// output (audio could drop out on remote streams while video kept playing) and re-setting
    /// `hwdec` restarts the decoder.
    applied: BTreeMap<String, String>,
    /// What the settings for subtitles said then: an option that they do not name any more goes back.
    subtitle_opts: Vec<String>,
    listeners: Vec<(u64, Listener)>,
    next_listener: u64,
    sm: state::StateMachine,
    last_pos: f64,
    /// The tracks of the file that was loaded last are there and chosen. Before that a position is
    /// one of the file before, and a track that is chosen waits in `pending_…`.
    file_ready: bool,
    /// How many files were loaded.
    loads: u64,
    pending_audio: Option<StreamSelection>,
    pending_sub: Option<StreamSelection>,
    /// Subtitle files that mpv opens in the background.
    opening: opening::Opening,
    tracks: Vec<Track>,
    volume: f64,
    /// mpv's `volume-max` as last read after an apply: the "Maximum volume" setting, or the
    /// user's mpv.conf value.
    volume_max: f64,
    muted: bool,
    audio_codec: String,
    audio_channels: i64,
    /// mpv's names of the layout and the format: what the file lets expect, and as it is decoded
    /// from the first sound on.
    audio_layout: String,
    audio_format: String,
    ac3_filter: bool,
    /// What the sound filter is to do as last applied, and the one in mpv's list ("" = none).
    sound_wanted: sound_filters::Wanted,
    sound_filter: String,
    /// A slider is being moved: the filter follows when it rests.
    sound_waits: Option<Task>,
    /// The one that mpv would not take: none is tried again until somebody chooses anew.
    sound_refused: String,
    /// A song plays, whose sound stays as it is.
    is_music: bool,
    /// Called from the on_load hook: mpv waits until the gate opens.
    on_load_hook: Option<Rc<dyn Fn(LoadGate)>>,
    held: gate::Held,
    /// mpv playlist entry of the file between StartFile and EndFile.
    active_entry: Option<i64>,
    /// Entries replaced by a later `load`: their EndFile (reason stop) arrives after the new load
    /// and must not end the new item.
    superseded: Vec<i64>,
    /// Entries of `load` whose StartFile has not arrived yet: an EndFile (stop) in between belongs
    /// to a replaced file.
    pending_loads: Vec<i64>,
    /// Last applied audio configuration (S/PDIF AC3 re-evaluation, DESK-152).
    audio_cfg: Option<config::AudioConfig>,
    /// `audio.device` as configured, and whether it was present in the last device list
    /// (hotplug, DESK-148).
    wanted_device: String,
    /// The one that the user's own mpv options name: it stands in place of the configured one.
    conf_device: Option<String>,
    device_present: Option<bool>,
    /// Names of the last device list.
    devices: Vec<String>,
    /// The chosen device came or went: the output is opened anew even when it is not lost.
    device_changed: bool,
    /// `current-ao` ("" = none) and `aid`.
    output: String,
    aid: Option<i64>,
    /// The audio track the app selected; stays when mpv drops the track by itself.
    wanted_aid: Option<i64>,
    /// The current file had a real output.
    had_output: bool,
    /// The user's mpv options ask for the `null` output (read once per file).
    silent_by_choice: Option<bool>,
    /// The audio track is switched off and on to line sound and picture up again: the track
    /// list in between is not reported.
    restarting_track: bool,
    recovery: sound::Recovery,
    /// What [`CoreEvent::SoundGone`] said last.
    sound_gone: sound::Gone,
    /// Only the last started sound timer acts.
    sound_timer: u64,
    stall: sound::StallWatch,
    stall_read: Option<std::time::Instant>,
    /// `video.aspect` as last applied (DESK-158).
    aspect_setting: String,
    /// A mode that replaces `video.aspect` until it is cleared (a pinch on the video): every
    /// apply keeps it.
    aspect_override: Option<String>,
    /// Current display refresh rate, for `display-fps-override` and the fixed audio delay
    /// (DESK-121, DESK-143).
    display_rate: Option<f64>,
    /// Per-refresh-rate audio delay (ms) and the user's per-playback delay (ms) (DESK-121).
    fixed_audio_delay_ms: f64,
    user_audio_delay_ms: f64,
    /// `audio-delay` of the user's own mpv options (ms): it stands in place of the fixed one.
    conf_audio_delay_ms: Option<f64>,
    /// What each sound output has on top, by its name ([`config::device_delays`]).
    device_delays: BTreeMap<String, f64>,
    /// The current file has shown its first frame (playback restart since the last load).
    restarted: bool,
    /// Top-level options of the user's `mpv.conf` (protected ones removed): applied after the
    /// app's settings and before "Extra options (applied last)" ([`super::user_mpv`]).
    user_opts: Vec<(String, String)>,
    /// Options set before initialisation (the engine's and those of the program): what a removed
    /// user option falls back to.
    base: BTreeMap<String, String>,
    /// Sees every event first; what it takes, nobody else hears of.
    first: Option<First>,
}

impl Inner {
    /// Where the sound goes: the chosen device, or mpv's choice while that is not there.
    fn device(&self) -> &str {
        if self.device_present == Some(false) || self.wanted_device.is_empty() { "auto" } else { &self.wanted_device }
    }

    fn device_delay_ms(&self) -> f64 {
        self.device_delays.get(self.device()).copied().unwrap_or(0.0)
    }

    /// What mpv is to have as `audio-delay`, in ms: the delay of the output and the one for what
    /// plays go on top of the one that is always there.
    fn total_audio_delay_ms(&self) -> f64 {
        self.conf_audio_delay_ms.unwrap_or(self.fixed_audio_delay_ms) + self.device_delay_ms() + self.user_audio_delay_ms
    }

    /// Why the sound filter would change nothing now.
    fn no_sound_filter(&self) -> Option<sound_filters::NoFilter> {
        use sound_filters::NoFilter;
        if self.audio_format.starts_with("spdif-") {
            return Some(NoFilter::PassedThrough);
        }
        (!self.sound_refused.is_empty() || !sound_filters::there()).then_some(NoFilter::Missing)
    }

    /// The filter that belongs in mpv's list now ("" = none).
    fn sound_filter_now(&self) -> String {
        let graph = sound_filters::graph(&self.sound_wanted, &self.audio_layout).filter(|_| !self.is_music);
        // (Asked last: whoever leaves all of it alone has no use for the answer.)
        graph.filter(|_| self.no_sound_filter().is_none()).unwrap_or_default()
    }

    /// While a file opens its tracks are not there yet: the choice takes the place of the one it was
    /// loaded with. False: it can be made now.
    fn choose_later(&mut self, kind: &TrackKind, sel: &StreamSelection) -> bool {
        if self.file_ready {
            return false;
        }
        match kind {
            TrackKind::Audio => self.pending_audio = Some(sel.clone()),
            TrackKind::Sub => self.pending_sub = Some(sel.clone()),
            TrackKind::Video => return false,
        }
        true
    }

    /// A position mpv reports, if it is news. The one of the file before may still come after a load.
    fn position(&mut self, t: f64) -> Option<f64> {
        let news = self.file_ready && (t - self.last_pos).abs() >= 0.1;
        news.then(|| {
            self.last_pos = t;
            t
        })
    }

    /// Its tracks are there.
    fn ready(&mut self) {
        if !std::mem::replace(&mut self.file_ready, true) {
            self.last_pos = -1.0;
        }
    }
}

/// Handle to mpv. Cheap to clone (shares state).
#[derive(Clone)]
pub struct Core {
    mpv: Mpv,
    inner: Rc<RefCell<Inner>>,
    end: Rc<End>,
}

/// mpv ends with the last [`Core`].
struct End {
    mpv: Mpv,
    /// The thread that waits for mpv's events is gone.
    over: RefCell<Option<oneshot::Receiver<()>>>,
}

impl Drop for End {
    fn drop(&mut self) {
        let _ = self.mpv.command_async(0, &["quit"]);
    }
}

impl Core {
    /// Creates and initialises mpv, on the player's thread.
    pub fn new(data_name: &str, start: Start) -> anyhow::Result<Core> {
        let Start { options, user_options: user_opts, heard } = start;
        let mpv = Mpv::create()?;
        // From its creation on: how the output was set up is said only once. Only `info` and
        // above reach the app's log (`v` and `debug` at log level trace).
        mpv.request_log_messages(if heard.is_some() || log::max_level() >= log::LevelFilter::Trace { "v" } else { "info" })?;
        let mut base = BTreeMap::new();
        for (k, v) in config::init_options(data_name).iter().chain(options.iter()) {
            if let Err(e) = mpv.set_option(k, v) {
                log::warn!("mpv option {k}={v}: {e}");
            }
            base.insert(k.clone(), v.clone());
        }
        mpv.initialize()?;
        for (i, name) in OBSERVED.iter().enumerate() {
            mpv.observe_property(i as u64 + 1, name)?;
        }
        mpv.hook_add(HOOK_ON_LOAD, "on_load", 0)?;
        mpv.hook_add(HOOK_ON_PRELOADED, "on_preloaded", 0)?;

        // mpv.conf was read during initialisation: its options count as applied.
        let applied = group_list_changes(&user_opts, &|k| modifier_base(&mpv, k)).into_iter().collect();
        let inner = Rc::new(RefCell::new(Inner { volume: 100.0, volume_max: 100.0, user_opts, base, applied, ..Default::default() }));
        let (send, mut batches) = mpsc::unbounded_channel::<Vec<Event>>();
        let (weak, m) = (Rc::downgrade(&inner), mpv.clone());
        tokio::task::spawn_local(async move {
            while let Some(batch) = batches.recv().await {
                let Some(inner) = weak.upgrade() else { break };
                dispatch(&inner, &m, batch);
            }
        });

        let pump = mpv.clone();
        let (goes, over) = oneshot::channel::<()>();
        std::thread::Builder::new().name("mpv-events".into()).spawn(move || {
            let _goes = goes;
            let log_event = |ev: &Event| log_event(ev, heard.as_deref());
            loop {
                let Some(first) = pump.wait_event(-1.0) else { continue };
                // Log messages are written from this thread; they never reach the player.
                let mut batch: Vec<Event> = std::iter::once(first).filter(|e| !log_event(e)).collect();
                while let Some(ev) = pump.wait_event(0.0) {
                    if !log_event(&ev) {
                        batch.push(ev);
                    }
                }
                let shutdown = batch.contains(&Event::Shutdown);
                // (Nobody listens any more: mpv ends when its last handle goes.)
                if (!batch.is_empty() && send.send(batch).is_err()) || shutdown {
                    break;
                }
            }
        })?;
        let end = Rc::new(End { mpv: mpv.clone(), over: RefCell::new(Some(over)) });
        Ok(Core { mpv, inner, end })
    }

    pub fn mpv(&self) -> &Mpv {
        &self.mpv
    }

    /// mpv ends: it closes its outputs, and the thread that waits for its events goes. Over when
    /// that has happened; it happens also when nobody waits.
    pub fn quit(&self) -> impl Future<Output = ()> + 'static {
        self.let_go();
        self.inner.borrow_mut().listeners.clear();
        let _ = self.mpv.command_async(0, &["quit"]);
        let over = self.end.over.take();
        async move {
            if let Some(over) = over {
                let _ = over.await;
            }
        }
    }

    /// The loaded file has started presenting (mpv's playback restart since the last load).
    pub fn has_restarted(&self) -> bool {
        self.inner.borrow().restarted
    }

    /// Register a listener; returns an id for [`Core::unsubscribe`].
    pub fn subscribe(&self, f: impl Fn(&CoreEvent) + 'static) -> u64 {
        let mut i = self.inner.borrow_mut();
        i.next_listener += 1;
        let id = i.next_listener;
        i.listeners.push((id, Box::new(f)));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.borrow_mut().listeners.retain(|(i, _)| *i != id);
    }

    /// Install the callback of the on_load hook, which waits for a place to draw (DESK-117).
    pub fn set_on_load_hook(&self, f: impl Fn(LoadGate) + 'static) {
        self.inner.borrow_mut().on_load_hook = Some(Rc::new(f));
    }

    /// A file that still waits for a place to draw does not wait any longer.
    fn let_go(&self) {
        let held = std::mem::take(&mut self.inner.borrow_mut().held);
        held.open();
    }

    /// Apply audio/video/subtitle/manual settings (DESK-145…DESK-171).
    /// `display_fps` = the display refresh rate when it changed; `None` keeps the last known one.
    pub fn apply_settings(&self, get: config::Get, display_fps: Option<f64>) {
        self.apply(get, display_fps);
    }

    /// Replace the user's `mpv.conf` options (after a save in the mpv editor) and apply what
    /// changed. A removed option goes back to the app's value, the start-up value, or mpv's
    /// default. Returns each option sent with whether mpv took it; an option that could not be
    /// undone live (a removed list modifier) is reported as `false`.
    pub fn set_user_options(&self, get: config::Get, opts: config::Opts) -> Vec<(String, bool)> {
        let is_mod = |k: &str| modifier_base(&self.mpv, k);
        let fallback = {
            let mut i = self.inner.borrow_mut();
            let old = std::mem::replace(&mut i.user_opts, opts.clone());
            let new_keys: Vec<String> = group_list_changes(&opts, &is_mod).into_iter().map(|(k, _)| k).collect();
            let removed: Vec<String> =
                group_list_changes(&old, &is_mod).into_iter().map(|(k, _)| k).filter(|k| !new_keys.contains(k)).collect();
            for k in &removed {
                i.applied.remove(k);
            }
            removed
                .into_iter()
                .map(|k| {
                    // A removed list group: the list goes back to its start-up value, and the
                    // app's own value of it (if any) is sent again by `apply`.
                    let name = k.strip_suffix(LIST_GROUP).map(str::to_owned).unwrap_or_else(|| k.clone());
                    if name != k {
                        i.applied.remove(&name);
                    }
                    let base = i.base.get(&name).cloned();
                    (name, base)
                })
                .collect::<Vec<(String, Option<String>)>>()
        };
        let mut results = Vec::new();
        for (k, base) in fallback {
            // The app's own settings put their value back in `apply`; others are reset here.
            if let Some(v) = base.or_else(|| self.option_default(&k)) {
                let ok = set_one(&self.mpv, &k, &v);
                if k == "af" {
                    self.filters_gone();
                }
                results.push((k.clone(), ok));
            }
        }
        results.extend(self.apply(get, None));
        results
    }

    /// `look`: what subtitles look like below the settings. What the settings for subtitles, the
    /// user's `mpv.conf` and "Extra options" say goes over it again, in this order.
    pub fn style_subtitles(&self, get: config::Get, look: &[(&str, &str)]) {
        for (k, v) in look {
            set_one(&self.mpv, k, v);
        }
        // (An option can have several names.)
        let named = |name: &str| self.mpv.get_string(&format!("option-info/{name}/name")).unwrap_or_else(|_| name.to_owned());
        let settings = config::subtitle_options(get);
        let touched: Vec<String> = look.iter().map(|(k, _)| *k).chain(settings.iter().map(|(k, _)| k.as_str())).map(named).collect();
        for (k, v) in &settings {
            set_one(&self.mpv, k, v);
        }
        let user = self.inner.borrow().user_opts.clone();
        for (k, v) in group_list_changes(&user, &|k| modifier_base(&self.mpv, k)) {
            let list = k.strip_suffix(LIST_GROUP);
            if !touched.contains(&named(list.unwrap_or(&k))) {
                continue;
            }
            match list {
                Some(base) => {
                    let start = settings.iter().find(|(n, _)| n == base).map(|(_, v)| v.clone());
                    let start = start.or_else(|| self.inner.borrow().base.get(base).cloned());
                    self.apply_list_group(base, start, &v);
                }
                None => {
                    set_one(&self.mpv, &k, &v);
                }
            }
        }
        if let Value::String(other) = get("other", "other_conf") {
            let below = look.iter().copied().chain(settings.iter().chain(&user).map(|(k, v)| (k.as_str(), v.as_str())));
            for (k, v) in config::extra_over(below, config::parse_other_conf(&other)) {
                // (An entry for a list that nobody touched is in it still.)
                if modifier_base(&self.mpv, &k).is_none_or(|list| touched.contains(&named(&list))) {
                    set_one(&self.mpv, &k, &v);
                }
            }
        }
    }

    /// Apply a list group of the user (see [`lists`]): reset the list to `start`, then replay the
    /// user's lines in file order.
    fn apply_list_group(&self, base: &str, start: Option<String>, lines: &str) -> bool {
        let start = start.or_else(|| self.option_default(base)).unwrap_or_default();
        let mut ok = set_one(&self.mpv, base, &start);
        if base == "af" {
            self.filters_gone();
        }
        for (k, v) in split_list_group(lines) {
            ok &= set_one(&self.mpv, &k, &v);
        }
        ok
    }

    /// The app's own sound filters went with the old list; [`Core::apply`] adds them again.
    fn filters_gone(&self) {
        let mut i = self.inner.borrow_mut();
        i.ac3_filter = false;
        i.sound_filter.clear();
    }

    /// `option-info/<name>/default-value` as option text.
    fn option_default(&self, name: &str) -> Option<String> {
        self.mpv.get_property(&format!("option-info/{name}/default-value")).ok().map(|n| node_text(&n))
    }

    fn apply(&self, get: config::Get, display_fps: Option<f64>) -> Vec<(String, bool)> {
        if display_fps.is_some() {
            self.inner.borrow_mut().display_rate = display_fps;
        }
        let display_fps = self.inner.borrow().display_rate;
        let devices: Option<Vec<String>> = self
            .mpv
            .get_property("audio-device-list")
            .ok()
            .and_then(|n| n.as_array().map(|a| a.iter().filter_map(|d| d.get("name")?.as_str().map(str::to_owned)).collect()));
        let audio = config::audio_config(get, devices.as_deref());
        let mut opts = audio.options.clone();
        opts.extend(config::video_options(get, display_fps));
        let aspect = self.aspect_mode(get);
        if let Some(a) = config::aspect_options(&aspect, self.decoded_aspect()) {
            opts.extend(a);
        }
        {
            let mut i = self.inner.borrow_mut();
            i.aspect_setting = aspect;
            i.wanted_device = string_setting(get, "audio", "device", "auto");
            i.silent_by_choice = None;
            if let Some(list) = &devices {
                i.device_present = Some(sound::device_present(&i.wanted_device, list.iter().map(String::as_str)));
                i.devices = list.clone();
            }
            i.audio_cfg = Some(audio.clone());
            // Fixed per-refresh-rate audio delay (DESK-121).
            i.fixed_audio_delay_ms = config::audio_delay_ms(get, display_fps, 0.0);
            i.device_delays = config::device_delays(get);
        }
        let subtitles = config::subtitle_options(get);
        let named = subtitles.iter().map(|(k, _)| k.clone()).collect();
        let before = std::mem::replace(&mut self.inner.borrow_mut().subtitle_opts, named);
        opts.extend(subtitles);
        let app_opts = opts.len();
        let user = self.inner.borrow().user_opts.clone();
        opts.extend(group_list_changes(&user, &|k| modifier_base(&self.mpv, k)));
        if let Value::String(other) = get("other", "other_conf") {
            let extra = config::extra_over(opts.iter().map(|(k, v)| (k.as_str(), v.as_str())), config::parse_other_conf(&other));
            opts.extend(extra);
        }
        for k in before.iter().filter(|k| !opts.iter().any(|(o, _)| o == *k)) {
            let base = self.inner.borrow().base.get(k).cloned();
            if let Some(v) = base.or_else(|| self.option_default(k)) {
                set_one(&self.mpv, k, &v);
            }
            self.inner.borrow_mut().applied.remove(k);
        }
        let changed = {
            let mut i = self.inner.borrow_mut();
            // A device named in the user's own options wins over the setting.
            i.conf_device = opts[app_opts..].iter().rev().find(|(k, _)| k == "audio-device").map(|(_, d)| d.clone());
            if let Some(d) = &i.conf_device.clone() {
                i.wanted_device = d.clone();
                i.device_present = devices.as_ref().map(|l| sound::device_present(d, l.iter().map(String::as_str)));
            }
            // So does an audio delay, but the one for what plays still goes on top of it.
            i.conf_audio_delay_ms = config::conf_audio_delay_ms(&opts[app_opts..]);
            opts.push(("audio-delay".into(), seconds(i.total_audio_delay_ms())));
            changed_options(&mut i.applied, &opts)
        };
        let mut sent = Vec::new();
        for (k, v) in &changed {
            match k.strip_suffix(LIST_GROUP) {
                Some(base) => {
                    // The list starts from the app's value of it, else its start-up value.
                    let start = opts[..app_opts].iter().rev().find(|(n, _)| n == base).map(|(_, v)| v.clone());
                    let start = start.or_else(|| self.inner.borrow().base.get(base).cloned());
                    sent.push((base.to_owned(), self.apply_list_group(base, start, v)));
                }
                None => sent.push((k.clone(), set_one(&self.mpv, k, v))),
            }
            if matches!(k.as_str(), "af" | "af-set" | "af-clr") {
                self.filters_gone();
            }
        }
        self.apply_sound_filter(get);
        let (codec, ch) = {
            let i = self.inner.borrow();
            (i.audio_codec.clone(), i.audio_channels)
        };
        let ac3 = config::ac3_filter_needed(&audio, &codec, ch);
        self.set_ac3_filter(ac3);
        log::info!("{}", audio.log_line(ac3));
        self.read_volume_max();
        sent
    }

    /// Another filter is a new one, which is not for every step of a slider that moves.
    fn apply_sound_filter(&self, get: config::Get) {
        let to_stereo = matches!(self.mpv.get_string("audio-channels").as_deref(), Ok("2.0" | "stereo"));
        let wanted = sound_filters::Wanted { to_stereo, ..sound_filters::wanted(get) };
        let slides = {
            let mut i = self.inner.borrow_mut();
            let before = std::mem::replace(&mut i.sound_wanted, wanted);
            if before != wanted {
                i.sound_refused.clear();
            }
            wanted.slid_from(&before) && !i.sound_filter.is_empty()
        };
        let waits = slides.then(|| {
            let (mpv, inner) = (self.mpv.clone(), Rc::downgrade(&self.inner));
            later(SLIDER_RESTS, move || {
                if let Some(inner) = inner.upgrade() {
                    set_sound_filter(&mpv, &inner);
                }
            })
        });
        self.inner.borrow_mut().sound_waits = waits;
        if !slides {
            set_sound_filter(&self.mpv, &self.inner);
        }
    }

    /// Take mpv's `volume-max` (whoever set it last) and bring a volume above it down.
    fn read_volume_max(&self) {
        let Some(max) = self.mpv.get_property("volume-max").ok().and_then(|n| n.as_f64()).filter(|m| m.is_finite()) else {
            return;
        };
        let (old, volume) = {
            let mut i = self.inner.borrow_mut();
            (std::mem::replace(&mut i.volume_max, max.max(0.0)), i.volume)
        };
        if old != max {
            log::info!("Maximum volume: {max}%");
        }
        if volume > max {
            self.set_volume(max);
        }
    }

    /// Re-apply the `video.aspect` mode for the decoded aspect (on `video-dec-params` changes,
    /// PLAY-101 `updateVideoAspectSettings`).
    /// The override (see [`Core::set_aspect_override`]) is applied in place of the setting.
    pub fn apply_aspect(&self, get: config::Get) {
        let aspect = self.aspect_mode(get);
        if let Some(a) = config::aspect_options(&aspect, self.decoded_aspect()) {
            for (k, v) in &a {
                if let Err(e) = self.mpv.set_property_string(k, v) {
                    log::warn!("mpv {k}={v}: {e}");
                }
            }
            // `apply_settings` sends only what differs from what was sent last.
            let mut i = self.inner.borrow_mut();
            for (k, v) in a {
                i.applied.insert(k, v);
            }
        }
        self.inner.borrow_mut().aspect_setting = aspect;
    }

    /// Replace the `video.aspect` mode with `mode` (a pinch zoom) until it is cleared; `None`
    /// clears it. Applies the result.
    pub fn set_aspect_override(&self, get: config::Get, mode: Option<String>) {
        self.inner.borrow_mut().aspect_override = mode;
        self.apply_aspect(get);
    }

    /// Clear the aspect override (a mode chosen for `video.aspect`, the player closing) and apply
    /// the setting again. Returns whether there was one.
    pub fn clear_aspect_override(&self, get: config::Get) -> bool {
        let had = self.inner.borrow_mut().aspect_override.take().is_some();
        if had {
            self.apply_aspect(get);
        }
        had
    }

    /// The aspect mode in use: the override, else `video.aspect`.
    pub fn aspect_mode(&self, get: config::Get) -> String {
        let o = self.inner.borrow().aspect_override.clone();
        o.unwrap_or_else(|| string_setting(get, "video", "aspect", "normal"))
    }

    fn set_ac3_filter(&self, on: bool) {
        set_ac3_filter(&self.mpv, &self.inner, on);
    }

    /// Why [`sound_filters`] change nothing in what plays. None: they do, or nothing is known yet.
    pub fn no_sound_filter(&self) -> Option<sound_filters::NoFilter> {
        self.inner.borrow().no_sound_filter()
    }

    fn decoded_aspect(&self) -> Option<f64> {
        self.mpv.get_f64("video-dec-params/aspect").ok()
    }

    /// Load and play a URL, replacing the current file (DESK-116).
    pub fn load(&self, url: &str, opts: LoadOptions) -> anyhow::Result<()> {
        {
            let mut i = self.inner.borrow_mut();
            i.sm.start_file();
            i.restarted = false;
            i.file_ready = false;
            if let Some(e) = i.active_entry.take() {
                i.superseded.push(e);
            }
            i.loads += 1;
            i.opening.clear();
            i.is_music = opts.is_music;
        }
        let r = self.loadfile(url, opts, "replace");
        self.let_go();
        self.inner.borrow_mut().pending_loads.push(r?);
        reload_silent_output(&self.inner, &self.mpv);
        Ok(())
    }

    /// Stop the current file without ending the item (the player reset): its end is not
    /// reported, and the state is "loading" until the next [`Core::load`].
    pub fn stop_quietly(&self) {
        {
            let mut i = self.inner.borrow_mut();
            i.sm.restart();
            i.restarted = false;
            i.file_ready = false;
            i.opening.clear();
            i.recovery.restart();
            i.sound_timer += 1;
            i.device_changed = false;
            if let Some(e) = i.active_entry.take() {
                i.superseded.push(e);
            }
        }
        // (Queued: mpv closes the sound output in here, which can take its time.)
        let _ = self.mpv.command_async(0, &["stop"]);
        self.let_go();
    }

    /// Whether nothing is loaded, and whether the sound output is closed, as mpv last reported it:
    /// asking would wait for an output that is still closing.
    pub fn shut_down(&self) -> (bool, bool) {
        let i = self.inner.borrow();
        (i.sm.inputs.idle_active, i.output.is_empty())
    }

    /// Open the sound output anew (after the next file was handed over, when the old output did
    /// not close in time).
    pub fn reload_output(&self) {
        let _ = self.mpv.command_async(0, &["ao-reload"]);
    }

    /// Send the sound options again from scratch: the audio filters go back to the user's list
    /// (the app's own are added again when needed) and the output to the chosen device.
    pub fn rebuild_sound(&self, get: config::Get) {
        let start = self.inner.borrow().base.get("af").cloned().or_else(|| self.option_default("af")).unwrap_or_default();
        set_one(&self.mpv, "af", &start);
        self.filters_gone();
        {
            let mut i = self.inner.borrow_mut();
            i.applied.remove("af");
            i.applied.remove(&format!("af{LIST_GROUP}"));
            i.applied.remove("audio-device");
            i.applied.remove("audio-exclusive");
            i.recovery.restart();
            i.sound_timer += 1;
        }
        self.apply(get, None);
    }

    /// Append a file to mpv's playlist so it starts gaplessly after the current one (audio queue).
    /// Its streams are selected in its own `on_preloaded` hook.
    pub fn append(&self, url: &str, opts: LoadOptions) -> anyhow::Result<()> {
        let _ = self.mpv.set_property_string("prefetch-playlist", "yes");
        self.loadfile(url, opts, "append").map(drop)
    }

    /// Returns its entry in mpv's playlist.
    fn loadfile(&self, url: &str, opts: LoadOptions, flags: &str) -> anyhow::Result<i64> {
        {
            let mut i = self.inner.borrow_mut();
            i.pending_audio = opts.audio.clone();
            i.pending_sub = opts.subtitle.clone();
        }
        let mut o = BTreeMap::new();
        if opts.start_secs > 0.0 {
            o.insert("start".to_string(), Node::from(format!("+{}", opts.start_secs)));
            // A restart of the same item (quality / track change) continues exactly where it was,
            // not at the keyframe before (up to 10 s back), and so does "Play from here"; other
            // starts keep PLAY-102's hr-seek=no.
            if opts.exact_start {
                o.insert("hr-seek".to_string(), Node::from("yes"));
            }
        }
        // Server streams pick tracks after load; a remote (ytdl) trailer keeps mpv's defaults. (A
        // second line is never one of them: what the file before had must not show.)
        o.insert("secondary-sid".into(), "no".into());
        if !opts.ytdl {
            o.insert("aid".into(), "no".into());
            o.insert("sid".into(), "no".into());
        }
        if opts.is_music {
            o.insert("vid".into(), "no".into());
        }
        o.insert("pause".into(), if opts.autoplay { "no" } else { "yes" }.into());
        o.insert("ytdl".into(), if opts.ytdl { "yes" } else { "no" }.into());
        if opts.ytdl
            && let Some(p) = super::trailers::ytdl_path()
        {
            let _ = self.mpv.command(&["change-list", "script-opts", "append", &format!("ytdl_hook-ytdl_path={}", p.display())]);
        }
        if let Some(ua) = &opts.user_agent {
            o.insert("user-agent".into(), ua.as_str().into());
        }
        if !opts.headers.is_empty() {
            o.insert("http-header-fields".into(), opts.headers.join(",").into());
        }
        // Reset any requested decoders (PLAY-093, `queueMedia` "ad=,vd=").
        o.insert("ad".into(), "".into());
        o.insert("vd".into(), "".into());
        let mut cmd = BTreeMap::new();
        cmd.insert("name".to_string(), Node::from("loadfile"));
        cmd.insert("url".to_string(), Node::from(url));
        cmd.insert("flags".to_string(), Node::from(flags));
        cmd.insert("options".to_string(), Node::Map(o));
        let entry = self.mpv.command_node(&Node::Map(cmd))?;
        Ok(entry.get("playlist_entry_id").and_then(Node::as_i64).unwrap_or_default())
    }

    pub fn play(&self) {
        let _ = self.mpv.set_property("pause", false);
    }
    pub fn pause(&self) {
        let _ = self.mpv.set_property("pause", true);
    }
    pub fn toggle_pause(&self) {
        let _ = self.mpv.command(&["cycle", "pause"]);
    }
    pub fn stop(&self) {
        {
            let mut i = self.inner.borrow_mut();
            i.sm.end_restart();
            // (mpv gives up what it still opens: no failure to tell of.)
            i.opening.clear();
        }
        let _ = self.mpv.command(&["stop"]);
        // mpv says nothing of a file that it had not begun. When it answers this, it has told of
        // every one that it did begin.
        if let Some(last) = self.inner.borrow().pending_loads.last() {
            let _ = self.mpv.command_async(STOPPED + *last as u64, &["ignore"]);
        }
        self.let_go();
    }
    /// Seek to an absolute position in seconds (DESK-120: absolute+exact).
    pub fn seek(&self, secs: f64) {
        let _ = self.mpv.command(&["seek", &format!("{secs}"), "absolute+exact"]);
    }
    /// The same as mpv's `hr-seek` says: to the keyframe before, unless the user set another there.
    pub fn seek_near(&self, secs: f64) {
        let _ = self.mpv.command(&["seek", &format!("{secs}"), "absolute"]);
    }
    pub fn seek_relative(&self, secs: f64) {
        let _ = self.mpv.command(&["seek", &format!("{secs}"), "relative+exact"]);
    }
    /// Volume in percent, 0 to [`Core::volume_max`].
    pub fn set_volume(&self, v: f64) {
        let max = self.volume_max();
        let _ = self.mpv.set_property("volume", clamp_volume(v, max));
    }
    pub fn volume(&self) -> f64 {
        self.inner.borrow().volume
    }
    /// The same, asked of mpv: right also in the moment after it was set (a wheel that turns fast).
    pub fn volume_now(&self) -> f64 {
        self.mpv.get_f64("volume").unwrap_or_else(|_| self.volume())
    }
    /// The highest volume (percent): mpv's `volume-max` ("Maximum volume", or mpv.conf's).
    pub fn volume_max(&self) -> f64 {
        self.inner.borrow().volume_max
    }
    pub fn set_muted(&self, m: bool) {
        let _ = self.mpv.set_property("mute", m);
    }
    pub fn muted(&self) -> bool {
        self.inner.borrow().muted
    }
    pub fn display_rate(&self) -> Option<f64> {
        self.inner.borrow().display_rate
    }
    /// The display refresh rate changed (or was first measured): update `display-fps-override`
    /// and the per-refresh-rate audio delay (DESK-121, DESK-143).
    pub fn set_display_rate(&self, get: config::Get, rate: Option<f64>) {
        {
            let mut i = self.inner.borrow_mut();
            i.display_rate = rate;
            i.fixed_audio_delay_ms = config::audio_delay_ms(get, rate, 0.0);
        }
        if let Some(r) = rate.filter(|r| *r > 0.0) {
            let _ = self.mpv.set_property_string("display-fps-override", &format!("{r}"));
        }
        send_audio_delay(&self.inner, &self.mpv);
    }

    /// The user's audio delay in ms; mpv gets it plus the one of their `mpv.conf`, or else
    /// the per-refresh-rate offset (DESK-121), and that of the sound output.
    pub fn set_audio_delay_ms(&self, ms: f64) {
        self.inner.borrow_mut().user_audio_delay_ms = ms;
        send_audio_delay(&self.inner, &self.mpv);
    }

    pub fn user_audio_delay_ms(&self) -> f64 {
        self.inner.borrow().user_audio_delay_ms
    }
    /// What the settings in effect add: the per-refresh-rate audio delay
    /// (`audio_delay.normal/24hz/25hz/50hz`, 0 while the user's `mpv.conf` has a delay in its place)
    /// and that of the sound output (`audio.device_delays`).
    pub fn fixed_audio_delay_ms(&self) -> f64 {
        let i = self.inner.borrow();
        let by_rate = if i.conf_audio_delay_ms.is_some() { 0.0 } else { i.fixed_audio_delay_ms };
        by_rate + i.device_delay_ms()
    }
    pub fn set_subtitle_delay_ms(&self, ms: f64) {
        let _ = self.mpv.set_property("sub-delay", ms / 1000.0);
    }
    pub fn set_speed(&self, rate: f64) {
        let _ = self.mpv.set_property("speed", rate);
    }
    pub fn subtitle_delay_secs(&self) -> f64 {
        self.mpv.get_f64("sub-delay").unwrap_or(0.0)
    }
    /// What the user's own mpv options have for this one, whatever the settings say.
    pub fn own_option(&self, get: config::Get, name: &str) -> Option<String> {
        let extra = get("other", "other_conf").as_str().map(config::parse_other_conf).unwrap_or_default();
        self.inner.borrow().user_opts.iter().chain(&extra).rev().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
    /// The sound device that the user's own mpv options name. It plays, whatever the settings say.
    pub fn own_device(&self) -> Option<String> {
        self.inner.borrow().conf_device.clone()
    }
    pub fn set_audio_device(&self, name: &str) {
        let _ = self.mpv.set_property("audio-device", name);
    }
    pub fn set_chapter_relative(&self, delta: i64) {
        let _ = self.mpv.command(&["add", "chapter", &delta.to_string()]);
    }
    pub fn frame_step(&self, back: bool) {
        let _ = self.mpv.command(&[if back { "frame-back-step" } else { "frame-step" }]);
    }
    pub fn tracks(&self) -> Vec<Track> {
        self.inner.borrow().tracks.clone()
    }

    /// The tracks as mpv has them now. ([`Self::tracks`] follows with the next event: a file that was
    /// just added is not in it, and a removed one still has its number.)
    fn tracks_now(&self) -> Vec<Track> {
        self.mpv.get_property("track-list").map_or_else(|_| self.tracks(), |list| tracks::parse_track_list(&list))
    }

    /// Select audio/subtitle during playback (DESK-118).
    pub fn select(&self, kind: TrackKind, sel: &StreamSelection) {
        if self.inner.borrow_mut().choose_later(&kind, sel) {
            return;
        }
        let audio = kind == TrackKind::Audio;
        select_stream(&self.inner, &self.mpv, &self.tracks_now(), kind, sel, false);
        if audio {
            want_audio(&self.inner, &self.mpv, sel);
        }
    }

    /// Secondary subtitle (mpv `secondary-sid`).
    pub fn select_secondary_sub(&self, sel: &StreamSelection) {
        select_stream(&self.inner, &self.mpv, &self.tracks_now(), TrackKind::Sub, sel, true);
    }

    /// The main subtitle is still on its way from the server.
    pub fn waits_for_subtitle(&self) -> bool {
        self.inner.borrow().opening.main_waits()
    }

    /// An external subtitle file goes out of the player, which then lets go of the file.
    pub fn remove_external_sub(&self, path: &str) {
        self.inner.borrow_mut().opening.remove(path);
        if let Some(id) = tracks::find_external(&self.tracks_now(), TrackKind::Sub, path)
            && let Err(e) = self.mpv.command(&["sub-remove", &id.to_string()])
        {
            log::warn!("sub-remove: {e}");
        }
    }

    pub fn state(&self) -> PlaybackState {
        self.inner.borrow().sm.current()
    }

    /// A command of the user, as one line.
    pub fn user_command(&self, line: &str) -> anyhow::Result<()> {
        let words: Vec<Node> = line.split_whitespace().map(Node::from).collect();
        anyhow::ensure!(!words.is_empty(), "an empty command");
        self.mpv.command_node(&Node::Array(words))?;
        if line.contains("aid") || line.contains("audio") {
            self.audio_changed_by_hand();
        }
        Ok(())
    }

    /// A property as mpv writes it for people ("00:01:23", "75%").
    pub fn osd_string(&self, name: &str) -> String {
        let ask = Node::Array(vec!["expand-text".into(), format!("${{{name}}}").into()]);
        self.mpv.command_node(&ask).ok().and_then(|n| n.as_str().map(str::to_owned)).unwrap_or_default()
    }

    /// `f` sees mpv's events before everybody else, and keeps those for which it says true.
    pub fn set_first(&self, f: impl Fn(&Event) -> bool + 'static) {
        self.inner.borrow_mut().first = Some(Rc::new(f));
    }

    /// The audio track may have been changed by hand, by a command of the user.
    pub fn audio_changed_by_hand(&self) {
        let aid = self.mpv.get_i64("aid").ok().filter(|id| *id > 0);
        self.inner.borrow_mut().wanted_aid = aid;
    }
}

/// Writes a message of mpv to the log (DESK-039), after `heard` had it. Returns false for other
/// events.
fn log_event(ev: &Event, heard: Option<&(dyn Fn(&LogLine) + Send)>) -> bool {
    let Event::LogMessage { prefix, level, text } = ev else { return false };
    if let Some(heard) = heard {
        heard(&LogLine { prefix: prefix.clone(), level: level.clone(), text: without_tokens(text.trim_end()) });
    }
    let lvl = config::mpv_log_level(level);
    let verbose = matches!(level.as_str(), "v" | "debug" | "trace");
    if verbose && log::max_level() < log::LevelFilter::Trace {
        return true;
    }
    if !log::log_enabled!(target: "mpv", lvl) {
        return true;
    }
    let line = format!("{prefix}: {}", text.trim_end());
    log::log!(target: "mpv", lvl, "{}", without_tokens(&line));
    true
}

fn set_ac3_filter(mpv: &Mpv, inner: &Rc<RefCell<Inner>>, on: bool) {
    let (was, codec, channels) = {
        let i = inner.borrow();
        (i.ac3_filter, i.audio_codec.clone(), i.audio_channels)
    };
    if on == was {
        return;
    }
    let r = if on { mpv.command(&["af", "add", "@ac3:lavcac3enc"]) } else { mpv.command(&["af", "remove", "@ac3"]) };
    match r {
        Ok(()) => {
            inner.borrow_mut().ac3_filter = on;
            log::info!(
                "AC3 transcoding filter {} for audio codec {codec} with {channels} channels",
                if on { "enabled" } else { "disabled" }
            );
        }
        Err(e) => log::warn!("ac3 filter: {e}"),
    }
}

fn send_audio_delay(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) {
    let total = {
        let mut i = inner.borrow_mut();
        let total = seconds(i.total_audio_delay_ms());
        // `apply_settings` sends only what differs from what was sent last.
        i.applied.insert("audio-delay".into(), total.clone());
        total
    };
    set_one(mpv, "audio-delay", &total);
}

/// The program's own filter ([`sound_filters`]), as far as the sound of now allows.
fn set_sound_filter(mpv: &Mpv, inner: &Rc<RefCell<Inner>>) {
    let (now, was) = {
        let i = inner.borrow();
        (i.sound_filter_now(), i.sound_filter.clone())
    };
    if now == was {
        return;
    }
    // (One with the same label is replaced where it stands.)
    let label = sound_filters::LABEL;
    let r = if now.is_empty() {
        mpv.command(&["af", "remove", &format!("@{label}")])
    } else {
        mpv.command(&["af", "pre", &format!("@{label}:lavfi=[{now}]")])
    };
    let mut i = inner.borrow_mut();
    match r {
        Ok(()) => {
            log::info!("sound filter: {}", if now.is_empty() { "none" } else { &now });
            i.sound_filter = now;
        }
        // The list is as it was, and the sound goes on.
        Err(e) => {
            log::warn!("sound filter {now}: {e}");
            i.sound_refused = now;
        }
    }
}

/// Set one option at runtime: list modifiers (`vf-append=…`) go through `change-list`.
fn set_one(mpv: &Mpv, k: &str, v: &str) -> bool {
    // An option whose own name ends like a modifier is set directly.
    let modifier = config::list_change(k).filter(|_| mpv.get_property(&format!("option-info/{k}")).is_err());
    let r = match modifier {
        Some((base, op)) => mpv.command(&["change-list", base, op, v]),
        None => mpv.set_property_string(k, v),
    };
    match r {
        Ok(()) => true,
        Err(e) => {
            log::warn!("mpv {k}={v}: {e}");
            instead(k, v).is_some_and(|v| mpv.set_property_string(k, v).is_ok())
        }
    }
}

/// What an older mpv gets that does not know a value.
fn instead(k: &str, v: &str) -> Option<&'static str> {
    (k == "sub-border-style" && v == BOX).then_some("opaque-box")
}

/// The list option a list modifier such as `glsl-shaders-append` changes (`None` for other
/// options, including options whose own name ends like a modifier).
fn modifier_base(mpv: &Mpv, k: &str) -> Option<String> {
    config::list_change(k).filter(|_| mpv.get_property(&format!("option-info/{k}")).is_err()).map(|(b, _)| b.to_owned())
}

fn string_setting(get: config::Get, sec: &str, key: &str, default: &str) -> String {
    match get(sec, key) {
        Value::String(s) if !s.is_empty() => s,
        _ => default.to_string(),
    }
}

fn select_stream(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, tracks: &[Track], kind: TrackKind, sel: &StreamSelection, secondary: bool) {
    let prop = match (&kind, secondary) {
        (TrackKind::Audio, _) => "aid",
        (TrackKind::Sub, false) => "sid",
        (TrackKind::Sub, true) => "secondary-sid",
        (TrackKind::Video, _) => "vid",
    };
    if kind == TrackKind::Sub {
        inner.borrow_mut().opening.forget(secondary);
    }
    // mpv never moves a track from one place to the other: the second line gives it up first.
    if prop == "sid" {
        let id = match sel {
            StreamSelection::None => None,
            StreamSelection::Track(nth) => Some(tracks::embedded_id(tracks, kind.clone(), *nth)),
            StreamSelection::External(url) => tracks::find_external(tracks, kind.clone(), url),
        };
        if id.is_some() && mpv.get_i64("secondary-sid").ok() == id {
            let _ = mpv.set_property_string("secondary-sid", "no");
        }
    }
    let r = match sel {
        StreamSelection::None => mpv.set_property_string(prop, "no"),
        StreamSelection::Track(nth) => mpv.set_property(prop, tracks::embedded_id(tracks, kind.clone(), *nth)),
        StreamSelection::External(url) => {
            if let Some(id) = tracks::find_external(tracks, kind.clone(), url) {
                mpv.set_property(prop, id)
            } else if kind == TrackKind::Sub && from_server(url) {
                // The server may take minutes for it: the place stays empty until it is there
                // ([`subtitle_opened`]), and playback goes on.
                let reply = inner.borrow_mut().opening.want(secondary, url);
                let sent = reply.map_or(Ok(()), |id| mpv.command_async(id, &["sub-add", url.as_str(), "auto"]));
                if let (Err(_), Some(id)) = (&sent, reply) {
                    inner.borrow_mut().opening.answered(id);
                }
                sent.and(mpv.set_property_string(prop, "no"))
            } else {
                let add = if kind == TrackKind::Audio { "audio-add" } else { "sub-add" };
                // `select` makes it current immediately (primary only).
                let flag = if secondary { "auto" } else { "select" };
                let r = mpv.command(&[add, url.as_str(), flag]);
                if secondary && r.is_ok()
                    && let Ok(list) = mpv.get_property("track-list")
                    && let Some(id) = tracks::find_external(&tracks::parse_track_list(&list), kind, url)
                {
                    let _ = mpv.set_property(prop, id);
                }
                r
            }
        }
    };
    if let Err(e) = r {
        log::warn!("select {prop} {sel:?}: {e}");
    }
    // The filter for it is there before its first sound.
    if prop == "aid"
        && let StreamSelection::Track(nth) = sel
    {
        let id = tracks::embedded_id(tracks, TrackKind::Audio, *nth);
        let track = tracks.iter().find(|t| t.kind == TrackKind::Audio && t.id == id);
        // (In front of sound that is passed through a filter fails, and the first of it is lost.)
        let passed = mpv.get_string("audio-spdif").unwrap_or_default();
        let passed = track.and_then(|t| t.codec.as_deref()).filter(|codec| config::passed_through(&passed, codec));
        {
            let mut i = inner.borrow_mut();
            i.audio_layout = track.and_then(|t| t.layout.clone()).unwrap_or_default();
            i.audio_format = passed.map(|codec| format!("spdif-{codec}")).unwrap_or_default();
        }
        set_sound_filter(mpv, inner);
    }
}

/// What the sound is, as decoded. While there is none, what was known of it stays.
fn sound_is(i: &mut Inner, now: &Node, out: &mut Vec<CoreEvent>) {
    let text = |key: &str| now.get(key).and_then(Node::as_str).map(str::to_owned);
    i.audio_channels = now.get("channel-count").and_then(Node::as_i64).unwrap_or(0);
    if let (Some(layout), Some(format)) = (text("channels"), text("format")) {
        i.audio_layout = layout;
        i.audio_format = format;
    }
    out.push(CoreEvent::AudioFormat { codec: i.audio_codec.clone(), channels: i.audio_channels });
}

fn from_server(url: &str) -> bool {
    ["http://", "https://"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)))
}

/// mpv answered a `sub-add` of [`select_stream`]: the track goes where it is still wanted.
fn subtitle_opened(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, reply: u64, error: i32, out: &mut Vec<CoreEvent>) {
    let Some(file) = inner.borrow_mut().opening.answered(reply) else { return };
    out.push(CoreEvent::SubtitleOpened);
    let tracks = mpv.get_property("track-list").map(|n| tracks::parse_track_list(&n)).unwrap_or_default();
    let Some(id) = tracks::find_external(&tracks, TrackKind::Sub, &file.url) else {
        log::warn!("sub-add: {}", mpv_error_text(error));
        let waits = [(file.main, false), (file.second, true)].into_iter().filter(|(wanted, _)| *wanted && !file.gone);
        out.extend(waits.map(|(_, second)| CoreEvent::SubtitleFailed { second }));
        return;
    };
    if file.gone {
        let _ = mpv.command(&["sub-remove", &id.to_string()]);
        return;
    }
    let sel = StreamSelection::External(file.url);
    for (_, second) in [(file.main, false), (file.second, true)].into_iter().filter(|(wanted, _)| *wanted) {
        select_stream(inner, mpv, &tracks, TrackKind::Sub, &sel, second);
    }
}

/// The app selected `sel` as the audio track (or none).
fn want_audio(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, sel: &StreamSelection) {
    let id = match sel {
        StreamSelection::None => None,
        _ => mpv.get_i64("aid").ok().filter(|id| *id > 0),
    };
    let mut i = inner.borrow_mut();
    i.wanted_aid = id;
    i.restarting_track = false;
}

/// A new file inherits the silent output of the one before (`gapless-audio=weak`): open the real
/// one for it.
fn reload_silent_output(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) {
    if inner.borrow().output != "null" || silent_by_choice(inner, mpv) {
        return;
    }
    if !sound::real_device(inner.borrow().devices.iter().map(String::as_str)) {
        return;
    }
    log::info!("sound: no output from the last file; opening it for the next one");
    let _ = mpv.command_async(0, &["ao-reload"]);
}

/// Whether the user's mpv options ask for the `null` output.
fn silent_by_choice(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) -> bool {
    if let Some(v) = inner.borrow().silent_by_choice {
        return v;
    }
    let ao = mpv.get_property("ao").map(|n| first_output(&n)).unwrap_or_default();
    let v = ao == "null" || sound::silent_device(&inner.borrow().wanted_device);
    inner.borrow_mut().silent_by_choice = Some(v);
    v
}

/// The first driver of mpv's `ao` option (a list of `{name, …}`, or its text).
fn first_output(n: &Node) -> String {
    if let Some(list) = n.as_array() {
        return list.first().and_then(|e| e.get("name")).and_then(Node::as_str).unwrap_or_default().to_owned();
    }
    n.as_str().and_then(|s| s.split([',', ':']).next()).unwrap_or_default().to_owned()
}

/// Whether the sound of the current file is lost (see [`sound::Facts::lost`]).
fn sound_lost(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) -> bool {
    let lost = {
        let i = inner.borrow();
        sound::Facts {
            file: i.active_entry.is_some(),
            track_wanted: i.wanted_aid.is_some(),
            track_on: i.aid.is_some() || i.restarting_track,
            output: &i.output,
            had_output: i.had_output,
            started: i.restarted,
            silent_by_choice: false,
        }
        .lost()
    };
    lost && !silent_by_choice(inner, mpv)
}

/// Start the sound timer (one for the lost output and for device changes; the last start wins).
fn start_sound_timer(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, after: Duration) {
    let id = {
        let mut i = inner.borrow_mut();
        i.sound_timer += 1;
        i.sound_timer
    };
    let (w, m) = (Rc::downgrade(inner), mpv.clone());
    later(after, move || {
        if let Some(inner) = w.upgrade()
            && inner.borrow().sound_timer == id
        {
            sound_due(&inner, &m);
        }
    })
    .let_go();
}

/// The sound timer ran out: open the output again when it is still lost, or when the chosen
/// device came or went.
fn sound_due(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) {
    let lost = sound_lost(inner, mpv);
    let (step, changed, device) = {
        let mut i = inner.borrow_mut();
        let real = sound::real_device(i.devices.iter().map(String::as_str));
        let device = i.device().to_owned();
        (i.recovery.due(lost, real), std::mem::take(&mut i.device_changed), device)
    };
    match step {
        sound::Step::Try { number, restart_track, next } => {
            log::warn!("sound: no output, attempt {number} to open it ({})", sound::device_kind(&device));
            if number >= sound::SHARED_FROM && mpv.get_bool("audio-exclusive").unwrap_or(false) {
                let _ = mpv.command_async(0, &["set", "audio-exclusive", "no"]);
                emit(inner, CoreEvent::SoundShared);
            }
            open_output(inner, mpv, &device, restart_track);
            start_sound_timer(inner, mpv, next);
        }
        sound::Step::GiveUp => {
            log::warn!("sound: the output could not be opened");
            // (Sharing did not help: a device that comes back is taken as the user wants it.)
            if inner.borrow().applied.get("audio-exclusive").is_some_and(|v| v == "yes") {
                let _ = mpv.command_async(0, &["set", "audio-exclusive", "yes"]);
            }
            emit(inner, CoreEvent::SoundLost);
        }
        sound::Step::Wait => log::warn!("sound: no output and no sound device; waiting for one"),
        sound::Step::Done if changed => open_output(inner, mpv, &device, false),
        sound::Step::Done => {}
    }
}

/// Open the sound output on `device`. The commands are queued: opening a device can take seconds.
fn open_output(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, device: &str, restart_track: bool) {
    let aid = inner.borrow().wanted_aid.filter(|_| restart_track).map(|id| id.to_string());
    let send = |args: &[&str]| {
        if let Err(e) = mpv.command_async(0, args) {
            log::warn!("sound: {}: {e}", args[0]);
        }
    };
    if aid.is_some() {
        inner.borrow_mut().restarting_track = true;
        send(&["set", "aid", "no"]);
    }
    send(&["set", "audio-device", device]);
    send(&["ao-reload"]);
    if let Some(id) = aid {
        send(&["set", "aid", &id]);
    }
}

/// Look at the sound after a batch of events: start the attempts when the output was lost.
fn check_sound(inner: &Rc<RefCell<Inner>>, mpv: &Mpv) {
    let lost = sound_lost(inner, mpv);
    let (told, again) = {
        let mut i = inner.borrow_mut();
        let silent = i.output == "null";
        i.sound_gone.look(lost, silent, std::time::Instant::now())
    };
    if let Some(gone) = told {
        emit(inner, CoreEvent::SoundGone(gone));
    }
    if let Some(after) = again {
        let (w, m) = (Rc::downgrade(inner), mpv.clone());
        later(after + Duration::from_millis(20), move || {
            if let Some(inner) = w.upgrade() {
                check_sound(&inner, &m);
            }
        })
        .let_go();
    }
    let start = inner.borrow_mut().recovery.changed(lost);
    if let Some(after) = start {
        start_sound_timer(inner, mpv, after);
    }
}

/// Write to the log when the sound stands still while the picture runs ([`sound::StallWatch`]).
fn watch_stall(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, picture: f64) {
    {
        let mut i = inner.borrow_mut();
        let running = i.aid.is_some() && i.sm.current() == PlaybackState::Playing && !matches!(i.output.as_str(), "" | "null");
        if !running {
            i.stall.pause();
            return;
        }
        if i.stall_read.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        i.stall_read = Some(std::time::Instant::now());
    }
    let Ok(audio) = mpv.get_f64("audio-pts") else { return };
    let mut i = inner.borrow_mut();
    if i.stall.stalled(audio, picture) {
        log::warn!("sound: the output ({}) stands still while the picture runs", i.output);
    }
}

fn emit(inner: &Rc<RefCell<Inner>>, ev: CoreEvent) {
    // Listeners may call back into the player; don't hold the borrow while calling them.
    let listeners = std::mem::take(&mut inner.borrow_mut().listeners);
    for (_, l) in &listeners {
        l(&ev);
    }
    let mut i = inner.borrow_mut();
    let added = std::mem::take(&mut i.listeners);
    i.listeners = listeners;
    i.listeners.extend(added);
}

fn dispatch(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, batch: Vec<Event>) {
    let mut out = Vec::new();
    let first = inner.borrow().first.clone();
    for ev in batch {
        if first.as_ref().is_some_and(|f| f(&ev)) {
            continue;
        }
        handle_event(inner, mpv, ev, &mut out);
    }
    after_batch(inner, mpv, &out);
    let state_change = inner.borrow_mut().sm.poll_change();
    if let Some(s) = state_change {
        out.push(CoreEvent::State(s));
    }
    let loads = inner.borrow().loads;
    for e in out {
        // (A listener may have loaded another file meanwhile.)
        if matches!(e, CoreEvent::Position(_)) && inner.borrow().loads != loads {
            continue;
        }
        emit(inner, e);
    }
}

fn handle_event(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, ev: Event, out: &mut Vec<CoreEvent>) {
    match ev {
        Event::StartFile { playlist_entry_id } => {
            let mut i = inner.borrow_mut();
            i.restarted = false;
            i.file_ready = false;
            i.sm.start_file();
            i.active_entry = Some(playlist_entry_id);
            let advanced = i.pending_loads.is_empty();
            // (Of two in a row mpv may never have begun the first.)
            i.pending_loads.retain(|e| *e > playlist_entry_id);
            i.wanted_aid = None;
            i.restarting_track = false;
            i.silent_by_choice = None;
            i.had_output = false;
            i.sound_gone = Default::default();
            i.stall = Default::default();
            i.opening.clear();
            // Attempts for the file before end here; a device that just came or went still counts.
            let changed = i.device_changed;
            let wait = i.recovery.new_file(changed);
            i.sound_timer += 1;
            drop(i);
            if let Some(after) = wait {
                start_sound_timer(inner, mpv, after);
            }
            if advanced {
                reload_silent_output(inner, mpv);
            }
        }
        Event::FileLoaded => {
            let mut i = inner.borrow_mut();
            i.ready();
            i.sm.file_loaded();
            drop(i);
            out.push(CoreEvent::FileLoaded);
        }
        Event::EndFile { reason, playlist_entry_id } => {
            {
                let mut i = inner.borrow_mut();
                let replaced = i.superseded.iter().position(|e| *e == playlist_entry_id);
                if let Some(pos) = replaced {
                    i.superseded.remove(pos);
                }
                if i.active_entry == Some(playlist_entry_id) {
                    i.active_entry = None;
                }
                if replaced.is_some() || (!i.pending_loads.is_empty() && matches!(reason, EndFileReason::Stop)) {
                    // The file a later `load` replaced: not an end of the current item.
                    return;
                }
            }
            let err = match reason {
                EndFileReason::Error(code) => Some(mpv_error_text(code)),
                _ => None,
            };
            inner.borrow_mut().sm.end_file(&reason, err.clone());
            if let Some(e) = err {
                out.push(CoreEvent::Error(e));
            }
            out.push(CoreEvent::Ended(reason));
        }
        Event::Hook { name, id, .. } => {
            if name == "on_load" {
                let f = inner.borrow().on_load_hook.clone();
                if let Some(f) = f {
                    let mpv = mpv.clone();
                    let gate = LoadGate::new(move || {
                        let _ = mpv.hook_continue(id);
                    });
                    inner.borrow_mut().held = gate.held();
                    f(gate);
                    return;
                }
            } else if name == "on_preloaded" {
                // Subtitle first, then audio (DESK-117).
                let tracks = mpv.get_property("track-list").map(|n| tracks::parse_track_list(&n)).unwrap_or_default();
                let (a, s) = {
                    let mut i = inner.borrow_mut();
                    i.ready();
                    (i.pending_audio.take(), i.pending_sub.take())
                };
                if let Some(s) = s {
                    select_stream(inner, mpv, &tracks, TrackKind::Sub, &s, false);
                }
                let a = a.unwrap_or(StreamSelection::Track(1));
                select_stream(inner, mpv, &tracks, TrackKind::Audio, &a, false);
                let has_audio = tracks.iter().any(|t| t.kind == TrackKind::Audio) || matches!(a, StreamSelection::External(_));
                want_audio(inner, mpv, if has_audio { &a } else { &StreamSelection::None });
            }
            let _ = mpv.hook_continue(id);
        }
        Event::CommandReply { reply, .. } if reply >= STOPPED => never_began(&mut inner.borrow_mut(), (reply - STOPPED) as i64, out),
        Event::CommandReply { reply, error, .. } => subtitle_opened(inner, mpv, reply, error, out),
        Event::PlaybackRestart => {
            inner.borrow_mut().restarted = true;
            // (mpv tells of other sound by itself only when its output changes with it.)
            if let Ok(now) = mpv.get_property("audio-params") {
                sound_is(&mut inner.borrow_mut(), &now, out);
            }
            out.push(CoreEvent::PlaybackRestart);
        }
        Event::PropertyChange { name, value, .. } => property_changed(inner, &name, &value, out),
        _ => {}
    }
}

/// [`Core::stop`] came before mpv began the entries up to `last`: that is their end.
fn never_began(i: &mut Inner, last: i64, out: &mut Vec<CoreEvent>) {
    let before = i.pending_loads.len();
    i.pending_loads.retain(|e| *e > last);
    // (With another one after them, it is that one's turn.)
    if i.pending_loads.len() < before && i.pending_loads.is_empty() && i.active_entry.is_none() {
        i.sm.end_file(&EndFileReason::Stop, None);
        out.push(CoreEvent::Ended(EndFileReason::Stop));
    }
}

/// What follows from a batch of events by itself: S/PDIF AC3 filter (DESK-152), audio device
/// hotplug (DESK-148), a lost sound output ([`sound`]) and "Force 16:9 if 4:3" re-evaluation
/// (DESK-158).
fn after_batch(inner: &Rc<RefCell<Inner>>, mpv: &Mpv, out: &[CoreEvent]) {
    for ev in out {
        match ev {
            CoreEvent::AudioFormat { codec, channels } => {
                let need = inner.borrow().audio_cfg.as_ref().is_some_and(|c| config::ac3_filter_needed(c, codec, *channels));
                set_ac3_filter(mpv, inner, need);
                set_sound_filter(mpv, inner);
            }
            CoreEvent::AudioDevices(list) => {
                let (wanted, before) = {
                    let i = inner.borrow();
                    (i.wanted_device.clone(), i.device_present)
                };
                let present = sound::device_present(&wanted, list.iter().map(|d| d.name.as_str()));
                inner.borrow_mut().device_present = Some(present);
                let names: Vec<String> = list.iter().map(|d| d.name.clone()).collect();
                let new_list = std::mem::replace(&mut inner.borrow_mut().devices, names.clone()) != names;
                let switched = before.is_some_and(|b| b != present);
                if switched {
                    // Re-open the output on the chosen device (or auto).
                    log::info!("the chosen audio device {}", if present { "reappeared" } else { "disappeared; using auto" });
                    if !present {
                        emit(inner, CoreEvent::DeviceGone);
                    }
                    let name = list.iter().find(|d| present && d.name == wanted).map(|d| d.description.clone());
                    emit(inner, CoreEvent::SoundMoved(name.unwrap_or_default()));
                    send_audio_delay(inner, mpv);
                }
                if switched || (new_list && sound_lost(inner, mpv)) {
                    {
                        let mut i = inner.borrow_mut();
                        i.device_changed |= switched;
                        i.recovery.wait_for_devices();
                    }
                    start_sound_timer(inner, mpv, sound::DEVICE_DEBOUNCE);
                }
            }
            CoreEvent::Position(p) => watch_stall(inner, mpv, *p),
            CoreEvent::VideoAspect(a) if inner.borrow().aspect_setting == "force_16_9_if_4_3" => {
                for (k, v) in config::aspect_options("force_16_9_if_4_3", Some(*a)).unwrap_or_default() {
                    let _ = mpv.set_property_string(&k, &v);
                }
            }
            _ => {}
        }
    }
    check_sound(inner, mpv);
}

fn mpv_error_text(code: i32) -> String {
    match code {
        -13 => "loading failed".into(),
        -14 => "audio output initialization failed".into(),
        -15 => "video output initialization failed".into(),
        -16 => "no audio or video data played".into(),
        -17 => "unrecognized file format".into(),
        c => format!("mpv error {c}"),
    }
}

fn property_changed(inner: &Rc<RefCell<Inner>>, name: &str, v: &Node, out: &mut Vec<CoreEvent>) {
    let mut i = inner.borrow_mut();
    let flag = || v.as_bool().unwrap_or(false);
    match name {
        "pause" => i.sm.inputs.pause = flag(),
        "core-idle" => i.sm.inputs.core_idle = flag(),
        "paused-for-cache" => i.sm.inputs.paused_for_cache = flag(),
        "cache-buffering-state" => i.sm.inputs.cache_buffering_state = v.as_i64(),
        "seeking" => i.sm.inputs.seeking = flag(),
        "idle-active" => i.sm.inputs.idle_active = flag(),
        "time-pos" => {
            out.extend(v.as_f64().and_then(|t| i.position(t)).map(CoreEvent::Position));
        }
        "duration" => {
            if let Some(d) = v.as_f64() {
                out.push(CoreEvent::Duration(d));
            }
        }
        "volume" | "mute" => {
            let before = (i.volume, i.muted);
            if name == "volume" {
                i.volume = v.as_f64().unwrap_or(i.volume);
            } else {
                i.muted = flag();
            }
            // Only real changes: the first observation (mpv's start-up 100 %, unmuted) must not
            // reach the saved volume and replace the one restored at the next load.
            if (i.volume, i.muted) != before {
                out.push(CoreEvent::Volume { volume: i.volume, muted: i.muted });
            }
        }
        "speed" => out.push(CoreEvent::Speed(v.as_f64().unwrap_or(1.0))),
        "track-list" => {
            let tracks = tracks::parse_track_list(v);
            // Between "off" and "on" of a sound restart: not a change of track.
            if i.restarting_track && !tracks.iter().any(|t| t.kind == TrackKind::Audio && t.selected) {
                return;
            }
            i.tracks = tracks;
            out.push(CoreEvent::Tracks(i.tracks.clone()));
        }
        "chapter-list" => {
            let chapters = v
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| Chapter {
                            title: c.get("title").and_then(Node::as_str).unwrap_or_default().to_string(),
                            time: c.get("time").and_then(Node::as_f64).unwrap_or(0.0),
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.push(CoreEvent::Chapters(chapters));
        }
        "demuxer-cache-state" => {
            let ranges = v
                .get("seekable-ranges")
                .and_then(Node::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| Some((r.get("start")?.as_f64()?, r.get("end")?.as_f64()?)))
                        .collect()
                })
                .unwrap_or_default();
            out.push(CoreEvent::Buffered(ranges));
        }
        "video-params/gamma" => out.push(CoreEvent::VideoGamma),
        "vo-configured" => out.push(CoreEvent::VideoVisible(flag())),
        "current-vo" => out.push(CoreEvent::VideoOutput(v.as_str().unwrap_or_default().to_string())),
        "sub-visibility" => out.push(CoreEvent::SubVisibility(v.as_bool().unwrap_or(true))),
        "current-ao" => {
            let output = v.as_str().unwrap_or_default().to_owned();
            if output != i.output {
                if !matches!(output.as_str(), "" | "null") {
                    if i.output == "null" || i.recovery.waiting {
                        log::info!("sound: output open ({output})");
                    }
                    i.had_output = true;
                }
                i.stall.pause();
                i.output = output;
            }
        }
        "aid" => {
            i.aid = v.as_i64().filter(|id| *id > 0);
            if i.aid.is_some() {
                i.restarting_track = false;
            }
        }
        "sid" => out.push(CoreEvent::SubtitleTrack(v.as_i64().filter(|id| *id > 0))),
        "sub-delay" => out.push(CoreEvent::SubDelay(v.as_f64().unwrap_or(0.0))),
        "video-dec-params/aspect" => {
            if let Some(a) = v.as_f64() {
                out.push(CoreEvent::VideoAspect(a));
            }
        }
        "audio-device-list" => {
            let list = v
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|d| AudioDevice {
                            name: d.get("name").and_then(Node::as_str).unwrap_or_default().to_string(),
                            description: d.get("description").and_then(Node::as_str).unwrap_or_default().to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.push(CoreEvent::AudioDevices(list));
        }
        "audio-codec-name" => {
            i.audio_codec = v.as_str().unwrap_or_default().to_string();
            out.push(CoreEvent::AudioFormat { codec: i.audio_codec.clone(), channels: i.audio_channels });
        }
        "audio-params" => sound_is(&mut i, v, out),
        _ => {}
    }
}

/// An option value as mpv.conf has it.
fn node_text(n: &Node) -> String {
    match n {
        Node::String(s) => s.clone(),
        Node::Flag(b) => if *b { "yes" } else { "no" }.into(),
        Node::Int(i) => i.to_string(),
        Node::Double(d) => d.to_string(),
        Node::Array(a) => a.iter().map(node_text).collect::<Vec<_>>().join(","),
        Node::Map(m) => m.iter().map(|(k, v)| format!("{k}={}", node_text(v))).collect::<Vec<_>>().join(","),
        _ => String::new(),
    }
}

/// A line for the log without the tokens in addresses and headers.
pub fn without_tokens(line: &str) -> String {
    const MARKERS: [&str; 11] = [
        "api_key=",
        "api_key%3D",
        "X-MediaBrowser-Token%3D",
        "X-MediaBrowser-Token=",
        "X-Emby-Token%3D",
        "X-Emby-Token=",
        "ApiKey=",
        "ApiKey%3D",
        "AccessToken=",
        "AccessToken\":\"",
        "Token=\"",
    ];
    let mut out = line.to_owned();
    for marker in MARKERS {
        let mut from = 0;
        while let Some(at) = out[from..].find(marker) {
            let start = from + at + marker.len();
            let end = out[start..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(out.len(), |n| start + n);
            out.replace_range(start..end, "...");
            from = start + 3;
        }
    }
    out
}

/// Milliseconds as mpv's options count.
fn seconds(ms: f64) -> String {
    format!("{}", ms / 1000.0)
}

/// The options of `opts` whose value differs from what was last applied (the last value of an
/// option wins when it appears twice), recording them as applied.
fn changed_options(applied: &mut BTreeMap<String, String>, opts: &[(String, String)]) -> Vec<(String, String)> {
    let mut last: Vec<(String, String)> = Vec::new();
    for (k, v) in opts {
        match last.iter_mut().find(|(lk, _)| lk == k) {
            Some(e) => e.1 = v.clone(),
            None => last.push((k.clone(), v.clone())),
        }
    }
    last.into_iter()
        .filter(|(k, v)| {
            if applied.get(k) == Some(v) {
                return false;
            }
            applied.insert(k.clone(), v.clone());
            true
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_position_is_not_the_next_files() {
        let inner = Rc::new(RefCell::new(Inner::default()));
        let at = |t: f64| {
            let mut out = Vec::new();
            property_changed(&inner, "time-pos", &Node::from(t), &mut out);
            out
        };
        inner.borrow_mut().ready();
        assert_eq!(at(655.0), [CoreEvent::Position(655.0)]);
        assert_eq!(at(655.05), []);
        // Another file is loaded: what mpv still says of the last one is not its position.
        inner.borrow_mut().file_ready = false;
        assert_eq!(at(655.2), []);
        inner.borrow_mut().ready();
        assert_eq!(at(0.0), [CoreEvent::Position(0.0)]);
        // One that starts where the last one was says so, too.
        inner.borrow_mut().file_ready = false;
        inner.borrow_mut().ready();
        assert_eq!(at(0.0), [CoreEvent::Position(0.0)]);
    }

    #[test]
    fn a_track_chosen_while_a_file_opens_is_the_one_it_starts_with() {
        let mut i = Inner { pending_sub: Some(StreamSelection::Track(4)), ..Default::default() };
        assert!(i.choose_later(&TrackKind::Sub, &StreamSelection::None));
        assert_eq!(i.pending_sub, Some(StreamSelection::None));
        assert!(i.choose_later(&TrackKind::Audio, &StreamSelection::Track(2)));
        assert_eq!(i.pending_audio, Some(StreamSelection::Track(2)));
        // It is there: mpv is told at once, and what the next file of a queue starts with stays.
        i.ready();
        i.pending_sub = Some(StreamSelection::Track(1));
        assert!(!i.choose_later(&TrackKind::Sub, &StreamSelection::None));
        assert_eq!(i.pending_sub, Some(StreamSelection::Track(1)));
    }

    #[test]
    fn volume_is_kept_within_zero_and_the_maximum() {
        assert_eq!(clamp_volume(250.4, 400.0), 250.0);
        assert_eq!(clamp_volume(520.0, 400.0), 400.0);
        assert_eq!(clamp_volume(120.0, 100.0), 100.0);
        assert_eq!(clamp_volume(-3.0, 400.0), 0.0);
        assert_eq!(clamp_volume(f64::NAN, 400.0), 0.0);
    }

    fn o(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn an_audio_delay_of_mpv_conf_stands_in_place_of_the_fixed_one() {
        let mut i = Inner { fixed_audio_delay_ms: -40.0, user_audio_delay_ms: 100.0, ..Default::default() };
        assert_eq!(i.total_audio_delay_ms(), 60.0);
        i.conf_audio_delay_ms = Some(150.0);
        assert_eq!(i.total_audio_delay_ms(), 250.0);
        // Also one of nothing.
        i.conf_audio_delay_ms = Some(0.0);
        assert_eq!((i.total_audio_delay_ms(), seconds(i.total_audio_delay_ms())), (100.0, "0.1".to_owned()));
    }

    #[test]
    fn the_delay_of_the_output_goes_on_top() {
        let device_delays = [("auto", 20.0), ("alsa/tv", -120.0)].map(|(name, ms)| (name.to_owned(), ms)).into();
        let mut i = Inner { fixed_audio_delay_ms: -40.0, user_audio_delay_ms: 100.0, device_delays, ..Default::default() };
        assert_eq!(i.total_audio_delay_ms(), 80.0, "no device was chosen: that is a device too");
        i.wanted_device = "alsa/tv".into();
        assert_eq!(i.total_audio_delay_ms(), -60.0);
        i.conf_audio_delay_ms = Some(150.0);
        assert_eq!(i.total_audio_delay_ms(), 130.0, "mpv.conf stands in place of the screen's only");
        i.device_present = Some(false);
        assert_eq!(i.total_audio_delay_ms(), 270.0, "it was pulled out, and another one plays");
        i.device_present = Some(true);
        i.wanted_device = "alsa/other".into();
        assert_eq!(i.total_audio_delay_ms(), 250.0, "one without a delay");
    }

    #[test]
    fn only_changed_options_are_sent_again() {
        let mut applied = BTreeMap::new();
        let first = o(&[("audio-device", "auto"), ("hwdec", "auto-copy"), ("video-aspect-override", "-1")]);
        assert_eq!(changed_options(&mut applied, &first).len(), 3);
        // Same settings again (e.g. another setting changed): nothing touches audio or hwdec.
        assert!(changed_options(&mut applied, &first).is_empty());
        let aspect = o(&[("audio-device", "auto"), ("hwdec", "auto-copy"), ("video-aspect-override", "4:3")]);
        assert_eq!(changed_options(&mut applied, &aspect), o(&[("video-aspect-override", "4:3")]));
    }

    #[test]
    fn the_first_sound_driver_is_read_from_the_option() {
        let entry = |n: &str| Node::Map(BTreeMap::from([("name".to_string(), Node::from(n))]));
        assert_eq!(first_output(&Node::Array(vec![entry("null")])), "null");
        assert_eq!(first_output(&Node::Array(vec![entry("wasapi"), entry("null")])), "wasapi");
        assert_eq!(first_output(&Node::Array(vec![])), "");
        assert_eq!(first_output(&Node::from("null:untimed,wasapi")), "null");
    }

    #[test]
    fn no_token_reaches_the_log() {
        let line = r#"open: http://h/Videos/1/stream?static=true&ApiKey=0123abcd&Tag=x, Token="deadbeef""#;
        assert_eq!(without_tokens(line), r#"open: http://h/Videos/1/stream?static=true&ApiKey=...&Tag=x, Token="...""#);
        assert_eq!(without_tokens("ApiKey="), "ApiKey=...");
    }

    #[test]
    fn a_repeated_option_counts_once_with_its_last_value() {
        let mut applied = BTreeMap::new();
        let opts = o(&[("vo", "libmpv"), ("audio-delay", "0"), ("audio-delay", "0.1")]);
        assert_eq!(changed_options(&mut applied, &opts), o(&[("vo", "libmpv"), ("audio-delay", "0.1")]));
        assert!(changed_options(&mut applied, &o(&[("audio-delay", "0.1")])).is_empty());
    }
}
