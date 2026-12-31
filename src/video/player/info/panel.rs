//! The panel on the player's thread. While it is open, four times a second one batch of questions
//! goes to mpv, only for what shows; when the last answer is there, the values are added to their
//! series and the state is made anew.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jellyfin_api::models::{MediaStreamType, PlayMethod, SessionInfoDto};
use media_rules::health::{Happened, State};
use mpv::{Event, Node};
use tokio::sync::oneshot;

use super::graph::{self, Graph, GraphCtx, GraphId, SeriesSet};
use super::official::DisplayPlayMethod;
use super::output::{GlContextKind, GlInfo, LinuxSession, Output, OutputMode, Program, Window};
use super::pages::{self, Page, Section, tr_args};
use super::renderer::{self, DetectInput, OutputStatus, RendererInfo, SniffState};
use super::schedule::{
    FORWARDED, LUM_NODES, MpvAsync, OPEN_SET, Requests, ScheduleInput, TAG_LUM, TAG_PASSES, TIMING_OBS, TIMING_SET, WATCHED_OBS, batch_names, is_panel_id, obs_id, passes_allowed,
};
use super::snapshot::{self, AppFacts, CacheState, Derived, FrameAccounting, PassTimings, PlayFacts, Snapshot, TickState};
use super::source::{MapSource, PropSource, Replies};
use super::tabs::{self, Fact, StateText, Tab, View};
use super::watch::{self, WATCHED, Watch};
use super::{InfoState, format, official, overlay, process, report, series, system};
use crate::video::core::{CoreEvent, Task};
use crate::video::player::desk::Desk;

const KEY_SIZE: &str = "player.stats.size";
const KEY_PAGE: &str = "player.stats.page";
const KEY_PINNED: &str = "player.stats.pinned";
const KEY_ROOM: &str = "player.stats.makeRoom";

const TICK: Duration = Duration::from_millis(250);
/// The brightness of a picture changes faster than a batch comes.
const LUMINANCE: Duration = Duration::from_millis(100);
/// Words and numbers change once a second at most: this and a tick make a second.
const WORDS: Duration = Duration::from_millis(950);
/// The longest a report waits for its values, and how often it looks.
const COPY_WAIT: Duration = Duration::from_millis(1500);
const COPY_LOOK: Duration = Duration::from_millis(40);
/// The server is asked this often while it converts, and otherwise.
const ASK_CONVERTING: Duration = Duration::from_secs(3);
const ASK: Duration = Duration::from_secs(10);
/// The difference between sound and picture is an average over at least this long (s).
const AVSYNC_GATHER: f32 = 2.0;
/// Entries of "What happened" before "Show all".
const HAPPENED_SHOWN: usize = 5;
/// Under this width of the panel a column of the tables folds away.
const NARROW: f32 = 520.0;
/// The window needs this width for a picture beside the panel.
const ROOM: f32 = 900.0;

/// Everything that folds: the groups of "All data", and sections.
const SECTION_KEYS: &[&str] = &[
    "group-video",
    "group-audio",
    "group-graphics",
    "group-timing",
    "group-network",
    "group-jellyfin",
    "group-mpv",
    "group-system",
    "video-decoder",
    "video-filters",
    "video-output",
    "video-display",
    "graphics-log",
    // (No section of its own: small graphs in the table of the passes.)
    "graphics-pass-graphs",
    "mpv-metadata",
    "mpv-bindings",
    "mpv-internals",
];

fn is_folded(by_hand: &HashMap<&'static str, bool>, key: &str) -> bool {
    by_hand.get(key).copied().unwrap_or(key != "video-decoder")
}

/// What is remembered for the next time.
#[derive(Debug, Clone, Default)]
struct Prefs {
    large: bool,
    tab: Tab,
    pinned: bool,
    make_room: bool,
}

/// The reads of the brightness while its graph shows.
#[derive(Default)]
struct LumPoll {
    timer: Option<Task>,
    seq: u64,
    pending: usize,
    started: Option<Instant>,
}

/// The times of the graphics card.
#[derive(Default)]
struct PassPoll {
    in_flight: Option<(u64, Instant)>,
    seq: u64,
    last_request: Option<Instant>,
    unavailable: bool,
    timings: Option<PassTimings>,
}

#[derive(Default)]
struct SessionPoll {
    last: Option<(Instant, SessionInfoDto)>,
    fetching: bool,
}

/// A report that waits for its batch (0: not asked for yet).
struct Copying {
    seq: u64,
    until: Instant,
    answer: oneshot::Sender<String>,
}

/// What was made last, before its numbers were written the way of the language.
#[derive(Default)]
struct Shown {
    facts: Vec<Fact>,
    sections: Vec<Section>,
    graphs: Vec<Graph>,
    headline: Option<std::mem::Discriminant<State>>,
    words_at: Option<Instant>,
    described_at: Option<Instant>,
}

pub struct Panel {
    pub program: Program,
    pub window: Window,
    /// None: as the program that draws with a `Screen`, or lets mpv do it.
    output: Option<Output>,
    /// How it is doing, and what went wrong since the video started: also while closed.
    watch: Watch,
    clock: Instant,
    open: bool,
    prefs: Prefs,
    /// It is drawn large at this moment.
    large: bool,
    width: f32,
    window_width: f32,
    /// mpv keeps the side free, and what `sub-use-margins` was before.
    margin: bool,
    margins_before: Option<String>,
    /// Folded and unfolded by hand.
    folded: HashMap<&'static str, bool>,
    pub replies: Replies,
    requests: Requests,
    tick: u64,
    first: bool,
    timer: Option<Task>,
    /// The timing values are observed (their group is open).
    timing: bool,
    t0: Instant,
    series: Option<Box<SeriesSet>>,
    frames: FrameAccounting,
    state: TickState,
    last_cache_bytes: Option<(f32, f64)>,
    passes: PassPoll,
    lum: LumPoll,
    /// What the last batch was for; the first one for another view reads its options too.
    view: View,
    view_first: bool,
    /// What the connection gave while data was read (time, bits a second), for a minute.
    speed: VecDeque<(f32, f32)>,
    /// Answers of the server in a row that say it converts slower than the video plays.
    slow_answers: u32,
    /// Since then the measured difference between sound and picture is the one of now: the end of
    /// the last seek, or another track (on the clock of the series).
    avsync_from: f32,
    /// The whole list of "What happened" shows.
    show_all: bool,
    copying: Option<Copying>,
    sessions: SessionPoll,
    process: process::Sampler,
    proc_stats: Option<process::ProcessStats>,
    ui_frames: Option<(Instant, u64)>,
    ui_fps: Option<f64>,
    facts: Option<(Instant, AppFacts)>,
    bindings_read: bool,
    defaults_read: bool,
    /// (Asked once.)
    system: Option<String>,
    audio_only: bool,
    shown: Shown,
    /// As the interface has it.
    now: InfoState,
}

impl Default for Panel {
    fn default() -> Self {
        Panel {
            program: Program::default(),
            window: Window::default(),
            output: None,
            watch: Watch::default(),
            clock: Instant::now(),
            open: false,
            prefs: Prefs::default(),
            large: false,
            width: 560.0,
            window_width: 0.0,
            margin: false,
            margins_before: None,
            folded: HashMap::new(),
            replies: Replies::default(),
            requests: Requests::default(),
            tick: 0,
            first: true,
            timer: None,
            timing: false,
            t0: Instant::now(),
            series: None,
            frames: FrameAccounting::default(),
            state: TickState::default(),
            last_cache_bytes: None,
            passes: PassPoll::default(),
            lum: LumPoll::default(),
            view: View::default(),
            view_first: false,
            speed: VecDeque::new(),
            slow_answers: 0,
            avsync_from: 0.0,
            show_all: false,
            copying: None,
            sessions: SessionPoll::default(),
            process: process::Sampler::default(),
            proc_stats: None,
            ui_frames: None,
            ui_fps: None,
            facts: None,
            bindings_read: false,
            defaults_read: false,
            system: None,
            audio_only: false,
            shown: Shown::default(),
            now: InfoState::default(),
        }
    }
}

impl Panel {
    /// Seconds of the clock of [`Watch`].
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// Seconds of the clock of the series.
    fn at(&self) -> f32 {
        self.t0.elapsed().as_secs_f32()
    }

    fn unfolded(&self, key: &str) -> bool {
        !is_folded(&self.folded, key)
    }

    fn current_view(&self) -> View {
        let all = self.large && self.prefs.tab == Tab::All;
        let groups = if all { tabs::groups(self.audio_only).into_iter().filter(|p| self.unfolded(tabs::group_key(*p))).collect() } else { Vec::new() };
        View { expanded: self.large, tab: self.prefs.tab, groups }
    }

    /// What the connection gave in the last `window` seconds of the panel, while data was read.
    fn speed_over(&self, window: f32) -> Option<f64> {
        let from = self.at() - window;
        let v: Vec<f64> = self.speed.iter().filter(|s| s.0 >= from).map(|s| s.1 as f64).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    }

    fn can_make_room(&self) -> bool {
        !self.audio_only && self.window_width >= ROOM
    }
}

#[derive(Default)]
pub struct Holder(RefCell<Panel>);

pub fn with<R>(d: &Desk, f: impl FnOnce(&mut Panel) -> R) -> R {
    f(&mut d.info.0.borrow_mut())
}

/// For what mpv tells: it may come while the panel is at work, which asks mpv again anyway.
fn try_with<R>(d: &Desk, f: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    d.info.0.try_borrow_mut().ok().map(|mut p| f(&mut p))
}

/// Everything the interface sees of it.
fn tell(d: &Desk) {
    let now = with(d, |p| {
        let open = p.open;
        p.now.open = open;
        (p.now.large, p.now.tab) = (p.prefs.large, p.prefs.tab);
        (p.now.pinned, p.now.make_room, p.now.can_make_room) = (p.prefs.pinned, p.prefs.make_room, p.can_make_room());
        p.now.clone()
    });
    d.out.info.send_if_modified(|s| {
        let new = *s != now;
        if new {
            *s = now;
        }
        new
    });
}

// ------------------------------------------------------------------------------------ The player

/// The player is there.
pub fn start(d: &Desk) {
    let get = |key| d.ctx.app().get(key, None);
    let on = |key| get(key).as_deref() == Some("true");
    let prefs = Prefs {
        large: get(KEY_SIZE).as_deref() == Some("expanded"),
        tab: Tab::from_id(&get(KEY_PAGE).unwrap_or_default()),
        pinned: on(KEY_PINNED),
        make_room: on(KEY_ROOM),
    };
    with(d, |p| {
        p.large = prefs.large;
        p.prefs = prefs;
    });
    for (i, name) in WATCHED.iter().enumerate() {
        MpvAsync::observe(d.ctx.core.mpv(), obs_id(WATCHED_OBS + i), name);
    }
    tell(d);
}

/// Something went wrong that mpv's events do not show.
fn note(d: &Desk, what: Happened) {
    with(d, |p| p.watch.note(what));
}

pub fn reset(d: &Desk) {
    note(d, Happened::PlayerReset);
}

pub fn tried_again(d: &Desk) {
    note(d, Happened::TriedAgain);
}

pub fn on_core(d: &Desk, ev: &CoreEvent) {
    match ev {
        CoreEvent::SoundGone(gone) => with(d, |p| {
            let now = p.now();
            p.watch.sound(now, *gone);
        }),
        CoreEvent::SoundMoved(device) => note(d, Happened::SoundDevice(device.clone())),
        _ => {}
    }
}

/// The picture is drawn somewhere else from now on, or nowhere: frames that are left out now say
/// nothing about the playback.
pub fn place_changes(d: &Desk) {
    with(d, |p| {
        let now = p.now();
        p.watch.moved(now);
    });
}

pub fn output_changes(d: &Desk, output: Output) {
    let fell_back = |o: &Output| o.requested.is_d3d11() && o.effective != o.requested;
    with(d, |p| {
        if fell_back(&output) && !p.output.as_ref().is_some_and(fell_back) {
            p.watch.note(Happened::OutputFellBack);
        }
        p.output = Some(output);
        p.facts = None;
    });
}

/// A video started: a panel that is to stay open for every video comes back.
pub fn video_started(d: &Rc<Desk>) {
    if with(d, |p| p.prefs.pinned) {
        set_open(d, true);
    }
}

/// The player is not on the screen any longer.
pub fn leave(d: &Rc<Desk>) {
    set_open(d, false);
}

/// For the row of the menu.
pub fn chosen(d: &Desk) -> bool {
    with(d, |p| p.open)
}

// ------------------------------------------------------------------------------------ The user

pub fn set_open(d: &Rc<Desk>, on: bool) {
    match (with(d, |p| p.open), on) {
        (false, true) => open(d),
        (true, false) => close(d),
        _ => {}
    }
}

pub fn toggle(d: &Rc<Desk>) {
    set_open(d, !chosen(d));
}

fn remember(d: &Desk, key: &str, value: &str) {
    d.ctx.app().set(key, Some(value), None);
}

pub fn toggle_size(d: &Rc<Desk>) {
    set_open(d, true);
    let large = with(d, |p| {
        p.prefs.large = !p.prefs.large;
        p.large = p.prefs.large;
        p.large
    });
    remember(d, KEY_SIZE, if large { "expanded" } else { "compact" });
    apply_margin(d);
    look(d);
}

pub fn step(d: &Rc<Desk>, by: i32) {
    let (open, large, tab, tabs) = with(d, |p| (p.open, p.prefs.large, p.prefs.tab, Tab::visible(p.audio_only)));
    match (open, large) {
        (true, true) => select(d, tab.step_in(&tabs, by), true),
        (true, false) if by > 0 => open_on(d, Tab::Summary),
        _ => {}
    }
}

pub fn open_on(d: &Rc<Desk>, tab: Tab) {
    set_open(d, true);
    if !with(d, |p| p.prefs.large) {
        toggle_size(d);
    }
    select(d, tab, true);
}

pub fn select(d: &Rc<Desk>, tab: Tab, keep: bool) {
    with(d, |p| p.prefs.tab = tab);
    if keep {
        remember(d, KEY_PAGE, tab.id());
    }
    look(d);
}

/// Another view: its graphs are made of what is collected already, its values are read at once.
fn look(d: &Rc<Desk>) {
    tick(d);
    refresh(d, true);
    tell(d);
}

pub fn toggle_section(d: &Rc<Desk>, key: &str) {
    let Some(k) = SECTION_KEYS.iter().copied().find(|k| *k == key) else { return };
    with(d, |p| {
        let opens = is_folded(&p.folded, k);
        p.folded.insert(k, !opens);
        if k == "mpv-bindings" && opens {
            p.bindings_read = false;
        }
        if k == "group-system" && opens {
            // The time of the processor counts from here on.
            p.process.reset();
            p.process.sample();
        }
    });
    look(d);
}

pub fn toggle_pin(d: &Rc<Desk>) {
    let on = with(d, |p| {
        p.prefs.pinned = !p.prefs.pinned;
        p.prefs.pinned
    });
    remember(d, KEY_PINNED, if on { "true" } else { "false" });
    tell(d);
}

pub fn toggle_make_room(d: &Rc<Desk>) {
    let on = with(d, |p| {
        p.prefs.make_room = !p.prefs.make_room;
        p.prefs.make_room
    });
    remember(d, KEY_ROOM, if on { "true" } else { "false" });
    apply_margin(d);
    tell(d);
}

pub fn show_all(d: &Rc<Desk>) {
    with(d, |p| p.show_all = true);
    refresh(d, true);
}

pub fn layout(d: &Rc<Desk>, large: bool, width: f32, window_width: f32) {
    let changed = with(d, |p| {
        // A folded column does not wait for the next values, which may be the same.
        let changed = p.large != large || (large && (p.width < NARROW) != (width < NARROW));
        (p.large, p.width, p.window_width) = (large, width, window_width);
        changed
    });
    apply_margin(d);
    if changed {
        refresh(d, true);
    }
    tell(d);
}

fn open(d: &Rc<Desk>) {
    let timer = d.every(TICK, tick);
    with(d, |p| {
        p.system.get_or_insert_with(system::name);
        // What was read the last time may be of another file.
        p.replies.clear_file();
        p.open = true;
        p.timer = Some(timer);
        p.first = true;
        p.tick = 0;
        p.t0 = Instant::now();
        p.series = Some(Box::default());
        p.frames.reset();
        p.passes = PassPoll::default();
        p.process.reset();
        p.ui_frames = None;
        p.requests.clear();
        p.large = p.prefs.large;
        p.view = p.current_view();
        p.view_first = false;
        p.speed.clear();
        p.slow_answers = 0;
        p.avsync_from = 0.0;
        p.show_all = false;
        p.copying = None;
        p.bindings_read = false;
        p.defaults_read = false;
        p.facts = None;
        p.shown = Shown::default();
        // The counters are known already (they are observed all the time).
        if let Some(s) = p.series.as_mut() {
            let (output, decoder) = p.watch.counters();
            s.drops_vo.push(0.0, output as f32);
            s.drops_dec.push(0.0, decoder as f32);
        }
        for (i, name) in OPEN_SET.iter().enumerate() {
            MpvAsync::observe(d.ctx.core.mpv(), obs_id(i), name);
        }
    });
    fetch_session(d);
    apply_margin(d);
    // What is known shows at once.
    look(d);
}

fn close(d: &Rc<Desk>) {
    let mpv = d.ctx.core.mpv();
    with(d, |p| {
        p.open = false;
        p.timer = None;
        for i in 0..OPEN_SET.len() {
            MpvAsync::unobserve(mpv, obs_id(i));
        }
        observe_timing(p, mpv, false);
        p.watch.measured = Default::default();
        p.speed.clear();
        p.copying = None;
        p.series = None;
        p.requests.clear();
        p.passes = PassPoll::default();
        p.lum = LumPoll { seq: p.lum.seq, ..Default::default() };
        p.sessions.last = None;
        p.shown = Shown::default();
        p.facts = None;
        p.now = InfoState::default();
    });
    apply_margin(d);
    tell(d);
}

/// Observes the timing values while their group is open.
fn observe_timing(p: &mut Panel, mpv: &dyn MpvAsync, on: bool) {
    if p.timing == on {
        return;
    }
    p.timing = on;
    for (i, name) in TIMING_SET.iter().enumerate() {
        if on {
            mpv.observe(obs_id(TIMING_OBS + i), name);
        } else {
            mpv.unobserve(obs_id(TIMING_OBS + i));
            p.replies.failed(name);
        }
    }
    if let Some(s) = p.series.as_mut().filter(|_| !on) {
        s.forget_timing();
    }
}

/// "Make room": mpv leaves the side free where the large panel stands. (It stays so while the panel
/// is small for a moment.)
fn apply_margin(d: &Desk) {
    let mpv: &dyn MpvAsync = d.ctx.core.mpv();
    let set = |name: &str, value: &str| mpv.set_async(name, value);
    // The panel stands on the left in a language that runs from the right.
    let (side, other) = if d.ctx.texts.is_rtl() { ("video-margin-ratio-left", "video-margin-ratio-right") } else { ("video-margin-ratio-right", "video-margin-ratio-left") };
    with(d, |p| {
        let ratio = if p.window_width > 0.0 { f64::from(p.width / p.window_width).clamp(0.0, 0.9) } else { 0.0 };
        let want = p.open && p.prefs.large && p.prefs.make_room && p.can_make_room() && ratio < 0.9;
        if want {
            set(side, &format!("{ratio:.4}"));
            set(other, "0");
            if !p.margin {
                // Subtitles go with the picture, or they would stand under the panel.
                p.margins_before = Some(p.replies.option("sub-use-margins").unwrap_or_else(|| "yes".into()));
                set("sub-use-margins", "no");
            }
        } else if p.margin {
            set("video-margin-ratio-right", "0");
            set("video-margin-ratio-left", "0");
            set("sub-use-margins", &p.margins_before.take().unwrap_or_else(|| "yes".into()));
        }
        p.margin = want;
    });
}

// ------------------------------------------------------------------------------------ What mpv says

/// Every event of mpv comes here first. True: it is an answer for the panel alone.
pub fn takes(d: &Rc<Desk>, ev: &Event) -> bool {
    match ev {
        Event::GetPropertyReply { reply, error, value, .. } if is_panel_id(*reply) => {
            if try_with(d, |p| on_reply(p, *reply, *error, value)) == Some(true) {
                // (Not here, where the core tells others of the event.)
                d.later(Duration::ZERO, on_batch_complete).let_go();
            }
            true
        }
        Event::PropertyChange { reply, name, value } => {
            let ours = is_panel_id(*reply);
            try_with(d, |p| {
                let now = p.now();
                p.watch.change(now, name, value);
                if p.open && (ours || FORWARDED.contains(&name.as_str()) || name == "aid") {
                    on_change(p, name, value);
                }
            });
            ours
        }
        Event::StartFile { .. } => {
            on_start_file(d);
            false
        }
        Event::PlaybackRestart => {
            try_with(d, |p| {
                let now = p.now();
                p.watch.restarted(now);
            });
            false
        }
        Event::EndFile { .. } => {
            try_with(d, |p| p.watch.ended());
            false
        }
        _ => false,
    }
}

/// A new file: series and counters begin again, the panel stays as it is.
fn on_start_file(d: &Desk) {
    let opened = d.now().map(|n| {
        let video = n.source.media_streams.as_ref().and_then(|v| v.iter().find(|m| m.r#type == Some(MediaStreamType::Video)));
        watch::Opened {
            item: n.item.id.clone().unwrap_or_default(),
            again: d.ctx.playback.started_by_stream_change(),
            audio_only: n.is_audio(),
            offset: n.stream.transcoding_offset_ticks as f64 / 1e7,
            frame_rate: video.and_then(|v| v.real_frame_rate.or(v.average_frame_rate)).map(f64::from).filter(|f| *f > 0.0),
        }
    });
    try_with(d, |p| {
        let now = p.now();
        p.watch.opened(now, opened.unwrap_or_default());
        if !p.open {
            return;
        }
        p.speed.clear();
        p.slow_answers = 0;
        p.avsync_from = 0.0;
        p.replies.clear_file();
        p.frames.reset();
        p.last_cache_bytes = None;
        p.passes.timings = None;
        p.passes.unavailable = false;
        p.first = true;
        if let Some(s) = p.series.as_mut() {
            s.clear();
        }
        p.t0 = Instant::now();
        p.sessions.last = None;
        p.facts = None;
    });
}

/// True: the batch is complete.
fn on_reply(p: &mut Panel, id: u64, error: i32, value: &Node) -> bool {
    match id >> 48 {
        TAG_LUM => {
            let (seq, idx) = ((id >> 8) & 0xFF_FFFF, (id & 0xFF) as usize);
            if !p.open || seq != (p.lum.seq & 0xFF_FFFF) || p.lum.pending == 0 {
                return false;
            }
            if let Some(name) = LUM_NODES.get(idx) {
                if error < 0 {
                    p.replies.failed(name);
                } else {
                    p.replies.set(name, value.clone());
                }
            }
            p.lum.pending -= 1;
            if p.lum.pending == 0 {
                push_luminance(p);
            }
            return false;
        }
        TAG_PASSES => {
            on_passes(p, id, error, value);
            return false;
        }
        _ => {}
    }
    if !p.open {
        return false;
    }
    let Some((name, complete)) = p.requests.reply(id) else { return false };
    if error < 0 {
        p.replies.failed(&name);
    } else {
        p.replies.set(&name, value.clone());
    }
    if complete {
        p.first = false;
    }
    complete
}

fn on_passes(p: &mut Panel, id: u64, error: i32, value: &Node) {
    if p.passes.in_flight.is_none_or(|(i, _)| i != id) {
        return;
    }
    p.passes.in_flight = None;
    if error < 0 {
        p.passes.unavailable = true;
        return;
    }
    let t = PassTimings::parse(value);
    p.passes.unavailable = t.fresh.is_empty();
    let now = p.at();
    if let Some(s) = p.series.as_mut().filter(|_| !t.fresh.is_empty()) {
        let (last, average, peak) = t.totals();
        s.gpu_last.push(now, (last / 1e6) as f32);
        s.gpu_avg.push(now, (average / 1e6) as f32);
        s.gpu_peak.push(now, (peak / 1e6) as f32);
    }
    p.passes.timings = Some(t);
}

/// An observed value changed: it is kept and added to its series.
fn on_change(p: &mut Panel, name: &str, value: &Node) {
    let now = p.at();
    let flag = value.as_bool().unwrap_or(false);
    match name {
        "pause" => p.state.paused = flag,
        "core-idle" => p.state.core_idle = flag,
        "paused-for-cache" => {
            p.state.buffering = flag;
            if let Some(s) = p.series.as_mut() {
                s.underrun.push(now, if flag { 1.0 } else { 0.0 });
            }
        }
        "seeking" => {
            if flag && !p.state.seeking {
                p.frames.note_seek(now);
                if let Some(s) = p.series.as_mut() {
                    s.seeks.push(now, 1.0);
                }
            }
            if p.state.seeking && !flag {
                p.avsync_from = now;
            }
            p.state.seeking = flag;
        }
        // Another track.
        "aid" => {
            p.avsync_from = now;
            return;
        }
        _ => {}
    }
    let (settling, state) = (p.frames.settling(now), p.state);
    if let (Some(s), Some(v)) = (p.series.as_mut(), value.as_f64()) {
        let v = v as f32;
        match name {
            "avsync" if snapshot::keep_avsync(state, settling) => s.avsync.push(now, v * 1000.0),
            "vo-presentation-delay" => s.presentation_delay.push(now, v * 1000.0),
            "vsync-ratio" => s.vsync_ratio.push(now, v),
            "vsync-jitter" => s.vsync_jitter.push(now, v),
            "video-speed-correction" => s.vspeed.push(now, v),
            "audio-speed-correction" => s.aspeed.push(now, v),
            "frame-drop-count" => s.drops_vo.push(now, v),
            "decoder-frame-drop-count" => s.drops_dec.push(now, v),
            "vo-delayed-frame-count" => s.delayed.push(now, v),
            "mistimed-frame-count" => s.mistimed.push(now, v),
            _ => {}
        }
    }
    p.replies.set(name, value.clone());
}

// ------------------------------------------------------------------------------------ Four times a second

fn tick(d: &Rc<Desk>) {
    if with(d, |p| !p.open || p.window.hidden) {
        return;
    }
    let mpv = d.ctx.core.mpv();
    let own_output = output(d).effective.is_d3d11();
    let slow = with(d, |p| {
        p.tick += 1;
        let view = p.current_view();
        if view != p.view {
            let old = std::mem::replace(&mut p.view, view);
            p.view_first = true;
            // What nobody reads any more says nothing about now.
            let reads = p.view.reads();
            let read = |name: &str| reads.iter().any(|r| r.fast.contains(&name) || r.slow.contains(&name));
            for name in old.reads().iter().flat_map(|r| r.fast.iter().chain(r.slow)).filter(|n| !read(n)) {
                p.replies.failed(name);
            }
        }
        observe_timing(p, mpv, p.view.shows(Page::Timing));
        if p.copying.as_ref().is_none_or(|c| c.seq != 0) {
            let input = schedule(p, false);
            let (bindings, defaults) = (input.bindings_due, input.option_defaults_due);
            if p.requests.start(mpv, batch_names(&input)) {
                p.view_first = false;
                p.bindings_read |= bindings;
                p.defaults_read |= defaults;
            }
        }
        let now = p.now();
        let wanted = p.view.shows_gpu() || p.watch.dropping(now) || p.copying.is_some();
        read_passes(p, mpv, own_output, wanted);
        p.tick.is_multiple_of(4)
    });
    poll_luminance(d);
    if slow {
        once_a_second(d);
    }
}

/// What the next batch reads (`full`: everything, for a report).
fn schedule(p: &Panel, full: bool) -> ScheduleInput {
    ScheduleInput {
        tick: p.tick,
        view: p.view.clone(),
        first: p.first,
        view_first: p.view_first,
        full,
        has_list: p.replies.has_list(),
        list: p.replies.list(),
        lum_fast: p.lum.timer.is_some(),
        perf_open: p.unfolded("mpv-internals"),
        bindings_due: p.unfolded("mpv-bindings") && !p.bindings_read,
        option_defaults_due: (full || p.view.shows(Page::Mpv)) && !p.defaults_read,
        ao_volume_ok: p.replies.option("audio-exclusive").as_deref() != Some("yes") && !pages::passthrough(&p.replies),
    }
}

/// The times of the graphics card, once a second (every ten when there are none), one question at a
/// time.
fn read_passes(p: &mut Panel, mpv: &dyn MpvAsync, own_output: bool, wanted: bool) {
    if p.passes.in_flight.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(3)) {
        p.passes.in_flight = None;
        p.passes.unavailable = true;
    }
    let every = Duration::from_secs(if p.passes.unavailable { 10 } else { 1 });
    if passes_allowed(own_output, p.replies.str("current-vo"), wanted) && p.passes.in_flight.is_none() && p.passes.last_request.is_none_or(|t| t.elapsed() >= every) {
        p.passes.seq += 1;
        let id = (TAG_PASSES << 48) | (p.passes.seq & 0xFFFF_FFFF);
        if mpv.get_async(id, "vo-passes") {
            p.passes.in_flight = Some((id, Instant::now()));
        }
        p.passes.last_request = Some(Instant::now());
    } else if !wanted {
        // Old times are not the ones of now.
        p.passes.timings = None;
    }
}

/// Reads the brightness ten times a second while the group "Video" shows an HDR source.
fn poll_luminance(d: &Rc<Desk>) {
    with(d, |p| {
        let want = p.view.shows(Page::Video) && renderer::source_hdr(&p.replies).is_some();
        if want == p.lum.timer.is_some() {
            return;
        }
        let timer = want.then(|| d.every(LUMINANCE, |d| with(d, |p| read_luminance(p, d.ctx.core.mpv()))));
        p.lum = LumPoll { timer, seq: p.lum.seq, ..Default::default() };
    });
}

fn read_luminance(p: &mut Panel, mpv: &dyn MpvAsync) {
    if p.window.hidden || (p.lum.pending > 0 && p.lum.started.is_some_and(|t| t.elapsed() < Duration::from_secs(1))) {
        return;
    }
    p.lum.seq += 1;
    let seq = p.lum.seq & 0xFF_FFFF;
    p.lum.pending = LUM_NODES.iter().enumerate().filter(|(i, name)| mpv.get_async((TAG_LUM << 48) | (seq << 8) | *i as u64, name)).count();
    p.lum.started = Some(Instant::now());
}

/// As values of the PQ signal, of the first stage that has them.
fn push_luminance(p: &mut Panel) {
    let now = p.at();
    let found = LUM_NODES.iter().find_map(|node| Some((p.replies.at_f64(node, "max-pq-y")?, p.replies.at_f64(node, "avg-pq-y")?)));
    if let (Some(s), Some((max, average))) = (p.series.as_mut(), found) {
        s.lum_max.push(now, max as f32);
        s.lum_avg.push(now, average as f32);
    }
}

fn once_a_second(d: &Rc<Desk>) {
    let drawing = d.place.drawing();
    let converting = d.now().is_some_and(|n| n.stream.play_method != PlayMethod::DirectPlay);
    let ask = with(d, |p| {
        let now = p.at();
        p.proc_stats = if p.view.shows(Page::System) { p.process.sample().or(p.proc_stats) } else { None };
        if let Some((at, before)) = p.ui_frames.filter(|_| drawing.on) {
            let secs = at.elapsed().as_secs_f64();
            if secs > 0.2 {
                p.ui_fps = Some(drawing.shown.saturating_sub(before) as f64 / secs);
            }
        }
        p.ui_frames = drawing.on.then(|| (Instant::now(), drawing.shown));
        let (used, fps) = (p.proc_stats, p.ui_fps);
        if let Some(s) = p.series.as_mut() {
            if let Some(u) = used {
                s.cpu.push(now, u.cpu_all as f32);
                if let Some(w) = u.working_set {
                    s.mem_ws.push(now, w as f32);
                }
                if let Some(v) = u.private {
                    s.mem_private.push(now, v as f32);
                }
            }
            if let Some(f) = fps {
                s.ui_fps.push(now, f as f32);
            }
        }
        p.facts = None;
        let says_so = p.sessions.last.as_ref().is_some_and(|(_, s)| {
            s.transcoding_info.is_some() && matches!(official::display_play_method(s), Some(DisplayPlayMethod::Transcode | DisplayPlayMethod::DirectStream))
        });
        let every = if converting || says_so { ASK_CONVERTING } else { ASK };
        p.sessions.last.as_ref().is_none_or(|(at, _)| at.elapsed() >= every)
    });
    if ask {
        fetch_session(d);
    }
}

/// The server has a part in this playback: it is no file of this computer.
fn from_server(d: &Desk) -> bool {
    d.now().is_none_or(|n| n.stream.url.starts_with("http://") || n.stream.url.starts_with("https://"))
}

/// What the server says of the playback, and how long its answer takes.
fn fetch_session(d: &Rc<Desk>) {
    if !from_server(d) || with(d, |p| std::mem::replace(&mut p.sessions.fetching, true)) {
        return;
    }
    let (send, answer) = oneshot::channel();
    let (me, asked) = (d.me.clone(), Instant::now());
    d.session_info(send);
    tokio::task::spawn_local(async move {
        let got = answer.await;
        let Some(d) = me.upgrade() else { return };
        with(&d, |p| {
            p.sessions.fetching = false;
            let (now, took) = (p.at(), asked.elapsed().as_secs_f64() * 1000.0);
            let session = match got {
                Ok(Ok(session)) => {
                    p.series.iter_mut().for_each(|s| s.api_latency.push(now, took as f32));
                    session
                }
                _ => {
                    p.series.iter_mut().for_each(|s| s.api_failed.push(now, 1.0));
                    None
                }
            };
            if p.open {
                p.sessions.last = Some((Instant::now(), session.unwrap_or_default()));
                p.facts = None;
            }
        });
        if chosen(&d) {
            record_conversion(&d);
        }
    });
}

/// Answers in a row with a conversion slower than the video plays.
fn slow_answers(before: u32, speed: Option<f64>) -> u32 {
    if speed.is_some_and(|s| s < 1.0) { before + 1 } else { 0 }
}

/// One slow answer says little (the server has just begun, or rested for a moment): "converts too
/// slowly" needs the next one to say the same.
fn told_speed(speed: Option<f64>, answers: u32) -> Option<f64> {
    speed.filter(|s| *s >= 1.0 || answers >= 2)
}

/// How fast the server converts, and how far it is ahead of the picture.
fn record_conversion(d: &Desk) {
    let facts = app_facts(d);
    let info = renderer_info(d, &facts);
    with(d, |p| {
        let derived = Derived::default();
        let snap = Snapshot { props: &p.replies, app: &facts, renderer: &info, derived: &derived, log_lines: &[], expanded: &|_| false, report: false };
        let (ahead, speed) = (pages::transcode_ahead(&snap), tabs::now_convert(&snap));
        p.slow_answers = slow_answers(p.slow_answers, tabs::convert_speed(&snap));
        let now = p.at();
        if let Some(s) = p.series.as_mut() {
            if let Some(v) = speed {
                s.transcode_speed.push(now, v as f32);
            }
            if let Some(v) = ahead {
                s.transcode_ahead.push(now, v as f32);
            }
        }
    });
}

// ------------------------------------------------------------------------------------ What is known

/// The way the picture goes: as the program says, else mpv draws into its window, or for itself.
fn output(d: &Desk) -> Output {
    with(d, |p| p.output.clone()).unwrap_or_else(|| {
        let mode = if d.screened { OutputMode::Embedded } else { OutputMode::Native };
        Output { requested: mode, effective: mode, ..Default::default() }
    })
}

/// What the player and the program know, at most a second old.
fn app_facts(d: &Desk) -> AppFacts {
    if let Some(f) = with(d, |p| p.facts.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(1)).map(|(_, f)| f.clone())) {
        return f;
    }
    let known = d.facts();
    // A file of this computer: the server, its address and its session say nothing about it.
    let from_server = from_server(d);
    let play = known.now.as_ref().map(|n| PlayFacts {
        item_id: n.item.id.clone().unwrap_or_default(),
        is_video: n.is_video(),
        is_audio: n.is_audio(),
        source: n.source.clone(),
        stream: n.stream.clone(),
        audio_index: n.audio_index,
        subtitle_index: n.subtitle_index,
        max_bitrate: n.max_bitrate,
        auto_bitrate: n.auto_bitrate,
        duration: n.duration,
        position: n.position,
    });
    let device = d.ctx.session.client.device();
    let server = &d.ctx.session.server;
    let text = |s: String| Some(s).filter(|s| !s.is_empty() && from_server);
    let output = output(d);
    with(d, |p| {
        let latency = p.series.as_ref().map(|s| s.api_latency.iter().collect::<Vec<_>>()).unwrap_or_default();
        let facts = AppFacts {
            play,
            session: p.sessions.last.as_ref().map(|(_, s)| s.clone()).filter(|_| from_server),
            endpoint: known.endpoint.filter(|_| from_server),
            server_url: text(known.server),
            connection_mode: server.last_connection_mode.map(|m| format!("{m:?}").to_lowercase()).filter(|_| from_server),
            server_name: text(known.server_name),
            server_version: known.server_version,
            ui_fps: p.ui_fps,
            refresh_auto: d.ctx.settings.get_bool("video", "refreshrate.auto_switch"),
            refresh_restore: d.rate_before.get(),
            screens: p.window.screens.iter().map(|s| s.text()).collect(),
            window: p.window.text(),
            current_screen: Some(p.window.screen.clone()).filter(|s| !s.is_empty()),
            app_name: device.client,
            app_version: device.version,
            platform: p.system.get_or_insert_with(system::name).clone(),
            user_agent: jellyfin_api::user_agent().unwrap_or_default(),
            normalization_db: known.normalization_db,
            bitrate_test: known.measured.map(|(b, at)| (b, at.elapsed().as_secs_f64())),
            quality_cap: known.quality_cap,
            client_api: known.mpv_api,
            libmpv_path: mpv::ffi::loaded_path().map(system::short_path),
            process: p.proc_stats,
            api_latency: series::plain(&latency),
            api_latency_last: latency.last().map(|v| v.1 as f64),
            profile: Some(known.profile),
            audio_delay_setting_ms: Some(known.audio_delay_ms.0),
            ui_language: d.ctx.texts.language(),
            native_output: output.effective.is_d3d11(),
            output,
            mpv_conf_options: Some(known.user_options).filter(|n| *n > 0),
        };
        p.facts = Some((Instant::now(), facts.clone()));
        facts
    })
}

/// The OpenGL context mpv draws with: what mpv says of it when it starts, and the connection.
fn gl_info(sniff: &SniffState, session: Option<LinuxSession>, told: GlContextKind) -> Option<GlInfo> {
    let text = |s: &Option<String>| s.clone().unwrap_or_default();
    // (On X11 it can be either. There is only one on Wayland.)
    let context = if told == GlContextKind::Unknown && session == Some(LinuxSession::Wayland) { GlContextKind::Egl } else { told };
    sniff.gl_version.as_ref().map(|v| GlInfo {
        vendor: text(&sniff.gl_vendor),
        renderer: text(&sniff.gl_renderer),
        version: v.clone(),
        glsl: text(&sniff.gl_glsl),
        context,
        session,
    })
}

fn detect(d: &Desk, src: &dyn PropSource, has_file: bool, ui: &Program) -> RendererInfo {
    let o = output(d);
    let status = OutputStatus { requested: o.requested, effective: o.effective, reason: o.reason };
    d.log.of_output(|sniff| {
        let gl = gl_info(sniff, d.place.session(), ui.context);
        renderer::detect(&DetectInput { src, status, sniff, gl: gl.as_ref(), card: o.card.as_ref(), has_file, ui })
    })
}

fn renderer_info(d: &Desk, facts: &AppFacts) -> RendererInfo {
    // (`detect` looks at the panel too.)
    let (replies, ui) = with(d, |p| (std::mem::take(&mut p.replies), p.program.clone()));
    let info = detect(d, &replies, facts.play.is_some(), &ui);
    with(d, |p| p.replies = replies);
    info
}

/// The answers to a batch are there: the values go into their series.
fn on_batch_complete(d: &Rc<Desk>) {
    if !chosen(d) {
        return;
    }
    let hls = d.now().is_some_and(|n| n.stream.is_hls);
    with(d, |p| {
        let now = p.at();
        let cache = p.replies.node("demuxer-cache-state").map(CacheState::parse);
        let fps = p.replies.f64("estimated-vf-fps").or_else(|| p.replies.f64("container-fps"));
        p.frames.tick(p.replies.i64("estimated-frame-number"), now, fps, p.state);
        p.frames.note_drops(p.replies.i64("frame-drop-count"), p.replies.i64("decoder-frame-drop-count"));
        let raw = cache.as_ref().and_then(|c| c.raw_input_rate).map(|b| b * 8.0);
        let mut estimated = false;
        let rate = match (raw, &cache) {
            (Some(r), _) if r > 0.0 || !hls => Some(r),
            // mpv does not say it of HLS: what the buffer grew by, and what was played.
            (_, Some(c)) if hls && !c.idle => {
                let total = c.total_bytes.unwrap_or(0.0);
                let played = (p.replies.f64("video-bitrate").unwrap_or(0.0) + p.replies.f64("audio-bitrate").unwrap_or(0.0)) / 8.0;
                let rate = p.last_cache_bytes.and_then(|(t, before)| {
                    let secs = (now - t) as f64;
                    (secs > 0.05).then(|| (((total - before) / secs).max(0.0) + played) * 8.0)
                });
                p.last_cache_bytes = Some((now, total));
                estimated = rate.is_some();
                rate
            }
            // A full buffer reads nothing.
            (None, Some(c)) if c.idle => Some(0.0),
            (r, _) => r,
        };
        // With a full buffer nothing is read: that says nothing about the connection, but for a
        // rate above all others, which it gave a moment ago (a short file is read in one go).
        let reading = cache.as_ref().is_some_and(|c| !c.idle && !c.eof);
        if let Some(r) = rate.filter(|r| reading || (*r > 0.0 && p.speed.iter().all(|s| (s.1 as f64) < *r))) {
            p.speed.push_back((now, r as f32));
        }
        while p.speed.front().is_some_and(|s| s.0 < now - 60.0) {
            p.speed.pop_front();
        }
        let value = |name: &str| p.replies.f64(name);
        let display = value("estimated-display-fps").or_else(|| value("display-fps"));
        if let Some(s) = p.series.as_mut() {
            let (ahead, forward, total) = cache.as_ref().map_or((None, None, None), |c| (c.readahead(), c.fw_bytes, c.total_bytes));
            for (ring, v) in [
                (&mut s.buffer, ahead),
                (&mut s.fw_bytes, forward),
                (&mut s.total_bytes, total),
                (&mut s.input_rate, rate),
                (&mut s.paused, Some(if p.state.paused { 1.0 } else { 0.0 })),
                (&mut s.video_bitrate, value("video-bitrate")),
                (&mut s.audio_bitrate, value("audio-bitrate")),
                (&mut s.vf_fps, value("estimated-vf-fps")),
                (&mut s.display_fps, display),
            ] {
                if let Some(v) = v {
                    ring.push(now, v as f32);
                }
            }
        }
        if p.lum.timer.is_none() {
            push_luminance(p);
        }
        p.replies.set("panel/input-rate-estimated", Node::Flag(estimated));
        if let Some(r) = rate {
            p.replies.set("panel/input-rate", Node::Double(r));
        }
    });
    refresh(d, false);
}

fn derived(p: &Panel) -> Derived {
    let now = p.at();
    // Not what was before a seek or on another track, and no judgement on the first moment after.
    let avsync = p.series.as_ref().and_then(|s| {
        let mut v = s.avsync.since(now - 10.0);
        v.retain(|x| x.0 >= p.avsync_from);
        let from = v.first().map(|x| x.0).filter(|t| now - t >= AVSYNC_GATHER)?;
        series::time_weighted(&v, from.max(now - 10.0), now)
    });
    Derived {
        cache: p.replies.node("demuxer-cache-state").map(CacheState::parse),
        passes: p.passes.timings.clone(),
        passes_unavailable: p.passes.unavailable,
        frames_played: p.frames.played,
        drops_window: p.frames.window_drops(),
        drops_whole_file: p.frames.whole_file(),
        avsync,
        input_rate: p.replies.f64("panel/input-rate"),
        input_rate_estimated: p.replies.bool("panel/input-rate-estimated").unwrap_or(false),
    }
}

fn graph_ctx<'a>(p: &'a Panel, snap: &'a Snapshot<'a>, tr: &'a dyn Fn(&str) -> String, spark: bool) -> GraphCtx<'a> {
    let v = snap.props;
    let display_fps = v.f64("display-fps");
    let content = pages::shown_fps(v);
    let source = snap.app.play.as_ref().map(|play| &play.source);
    let video = source.and_then(|s| s.media_streams.as_ref()?.iter().find(|m| m.r#type == Some(MediaStreamType::Video)));
    let position = (v.f64("time-pos").unwrap_or(0.0), v.f64("duration").unwrap_or(0.0));
    let [source_primaries, target_primaries, display_primaries] = pages::gamut_triangles(snap);
    let transcoding = pages::is_transcoding(snap);
    GraphCtx {
        now: p.at(),
        tr,
        spark,
        drops_only: false,
        cols: 200,
        native: snap.native() && !snap.embedded(),
        embedded: snap.embedded(),
        display_sync: v.bool("display-sync-active") == Some(true),
        stream_bitrate: source.and_then(|s| s.bitrate).filter(|b| *b > 0).map(|b| b as f64),
        demux_vbitrate: v.at_f64("current-tracks/video", "demux-bitrate").or(video.and_then(|s| s.bit_rate).map(|b| b as f64)),
        demux_abitrate: v.at_f64("current-tracks/audio", "demux-bitrate"),
        cache_limit: v.option("demuxer-max-bytes").and_then(|v| v.parse().ok()),
        cache_fill: pages::buffer_values(snap).1,
        container_fps: v.f64("container-fps"),
        display_fps,
        budget: pages::gpu_budget(snap),
        vsync_ms: display_fps.filter(|f| *f > 0.0).map(|f| 1000.0 / f),
        content_ms: content.filter(|f| *f > 0.0).map(|f| 1000.0 / f),
        max_cll: v.at_f64("video-params", "max-cll"),
        max_fall: v.at_f64("video-params", "max-fall"),
        target_peak: v.at_f64("video-target-params", "max-luma"),
        passes: snap.derived.passes.as_ref(),
        passes_unavailable: snap.derived.passes_unavailable,
        seekable: snap.derived.cache.as_ref().map(|c| (c.seekable.as_slice(), position.0, position.1)),
        transcode_bitrate: snap.app.session.as_ref().and_then(|s| s.transcoding_info.as_ref()?.bitrate).filter(|_| transcoding).map(|b| b as f64),
        frames_played: snap.derived.frames_played,
        drops_window: snap.derived.drops_window.map(|(v, d)| v + d),
        source_primaries,
        target_primaries,
        display_primaries,
        avsync_passthrough: pages::passthrough(v),
        input_estimated: snap.derived.input_rate_estimated,
        transcoding,
    }
}

// ------------------------------------------------------------------------------------ What it looks like

/// Judges how it is doing, and makes what shows anew. `force`: also the words, which otherwise
/// change once a second.
fn refresh(d: &Rc<Desk>, force: bool) {
    if !chosen(d) {
        return;
    }
    let facts = app_facts(d);
    let info = renderer_info(d, &facts);
    let may = d.shown(|s| (s.playing.as_ref().is_some_and(|p| p.can_reset), s.quality.is_some()));
    let separator = format::decimal_separator(&d.ctx.texts.language());
    let (tabs_changed, tab_gone) = with(d, |p| {
        let log = if p.current_view().shows(Page::Graphics) { d.log.of_output(|s| s.lines.clone()) } else { Vec::new() };
        let told = Told { facts: &facts, info: &info, log: &log, may, tr: &|k| d.tr(k), loc: &|s| format::localize(s, separator) };
        let changed = render(p, &told, force);
        (changed, !Tab::visible(p.audio_only).contains(&p.prefs.tab))
    });
    if tabs_changed {
        apply_margin(d);
        // The one that was chosen comes back with the next video.
        if tab_gone {
            return select(d, Tab::Summary, false);
        }
    }
    tell(d);
}

/// What a view is built from besides the values of mpv.
struct Told<'a> {
    facts: &'a AppFacts,
    info: &'a RendererInfo,
    log: &'a [String],
    /// What can be offered: a reset of the player, another quality.
    may: (bool, bool),
    tr: &'a dyn Fn(&str) -> String,
    /// Writes numbers the way of the language.
    loc: &'a dyn Fn(&str) -> String,
}

/// True: the item has other tabs than the one before (with or without a picture).
fn render(p: &mut Panel, told: &Told, force: bool) -> bool {
    let Told { facts, info, log, may, tr, loc } = *told;
    let d = derived(p);
    let folded = p.folded.clone();
    let expanded = move |k: &str| !is_folded(&folded, k);
    let view = p.current_view();
    let snap = Snapshot { props: &p.replies, app: facts, renderer: info, derived: &d, log_lines: log, expanded: &expanded, report: false };
    let audio_only = pages::audio_only(&snap);
    let tabs_changed = audio_only != p.audio_only;
    p.audio_only = audio_only;
    if tabs_changed || force {
        p.now.tabs = Arc::new(Tab::visible(audio_only).into_iter().map(|t| (t, tr(t.title_key()))).collect());
    }
    // ---- How it is doing.
    p.watch.measured = tabs::facts(&snap, p.speed_over(10.0), told_speed(tabs::convert_speed(&snap), p.slow_answers));
    let clock = p.now();
    if force { p.watch.look(clock) } else { p.watch.look_again(clock) }
    let now = tabs::Now {
        states: p.watch.states().to_vec(),
        speed: p.speed_over(10.0).or_else(|| p.speed_over(60.0)),
        dropped: p.watch.dropped(),
        sound_lost: p.watch.sound_lost(),
    };
    // A new headline comes at once. "All data" goes as fast as it is read.
    let large = p.large;
    let all = large && p.prefs.tab == Tab::All;
    let headline = now.states.first().map(std::mem::discriminant);
    let words = force || p.shown.headline != headline || p.shown.words_at.is_none_or(|t| t.elapsed() >= WORDS);
    if words {
        p.shown.words_at = Some(Instant::now());
        p.shown.headline = headline;
        let localized = |s: StateText| StateText { text: loc(&s.text), ..s };
        p.now.states = Arc::new(now.states.iter().map(|s| localized(tabs::state_text(s, tabs::arrival(&snap), may, tr))).collect());
        let history = p.watch.history();
        p.now.line = loc(&tabs::card_line(&now.states, history.entries().next(), tr));
        let show = if p.show_all { history.len() } else { HAPPENED_SHOWN };
        p.now.happened = Arc::new(history.entries().take(show).map(|e| tabs::happened_text(e, tr)).collect());
        p.now.happened_more = if history.len() > show { tr_args(tr, "StatsShowAll", &[&history.len().to_string()]) } else { String::new() };
    }
    // ---- The rows of the small card, or the sections of the tab.
    let mut sections: Vec<Section> = Vec::new();
    let mut rows: Vec<Fact> = Vec::new();
    if !large {
        rows = if words { tabs::card(&snap, &now, tr) } else { p.shown.facts.clone() };
    } else if words || all {
        sections = tabs::sections(p.prefs.tab, &snap, &|g| view.groups.contains(&g), tr);
        if all && p.width < NARROW {
            pages::narrow_tables(&mut sections, tr);
        }
        for s in sections.iter_mut().filter(|s| s.collapsible) {
            s.collapsed = p.folded.get(s.key).copied().unwrap_or(s.collapsed);
        }
    } else {
        sections.clone_from(&p.shown.sections);
    }
    // ---- The graphs of what shows.
    let want: Vec<GraphId> = if large { pages::page_graphs(&sections) } else { rows.iter().filter_map(|r| r.graph).collect() };
    // Descriptions for a screen reader once a second; outside "All data" the values too.
    let describe = force || p.shown.described_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
    let mut graphs = Vec::new();
    // (Taken out: the graphs keep their scales in there.)
    let sets = p.series.take();
    if let Some(mut sets) = sets {
        let ctx = GraphCtx { drops_only: !all, ..graph_ctx(p, &snap, tr, !large) };
        for id in want {
            let mut g = graph::build(id, &mut sets, &ctx);
            if !large {
                g = tabs::small_graph(id, g, &now);
            } else if !all {
                g = tabs::plain_graph(id, g, &snap, &now, tr);
            }
            if let Some(old) = p.shown.graphs.iter().find(|o| o.id == id) {
                if !describe {
                    g.desc.clone_from(&old.desc);
                }
                if large && !all && !words && g.title == old.title {
                    g.value.clone_from(&old.value);
                }
            }
            graphs.push(g);
        }
        p.series = Some(sets);
    }
    if describe {
        p.shown.described_at = Some(Instant::now());
    }
    // ---- With the numbers of the language, where something is new.
    if rows != p.shown.facts || force {
        p.now.facts = Arc::new(rows.iter().map(|f| Fact { value: loc(&f.value), ..f.clone() }).collect());
        p.shown.facts = rows;
    }
    if sections != p.shown.sections || force {
        p.now.sections = Arc::new(sections.iter().map(|s| s.localized(loc)).collect());
        p.shown.sections = sections;
    }
    if graphs != p.shown.graphs || force {
        p.now.graphs = Arc::new(graphs.iter().map(|g| g.localized(loc)).collect());
        p.shown.graphs = graphs;
    }
    tabs_changed
}

// ------------------------------------------------------------------------------------ The report

/// Most values are not read while their group is folded: they are read now, once, and the report is
/// written when they are there.
pub fn copy(d: &Rc<Desk>, answer: oneshot::Sender<String>) {
    let may = with(d, |p| {
        if !p.open || p.copying.is_some() {
            return false;
        }
        p.copying = Some(Copying { seq: 0, until: Instant::now() + COPY_WAIT, answer });
        p.passes.last_request = None;
        if !p.view.shows(Page::System) {
            p.process.reset();
            p.process.sample();
        }
        true
    });
    if may {
        copy_when_read(d);
    }
}

fn copy_when_read(d: &Rc<Desk>) {
    let mpv = d.ctx.core.mpv();
    let own_output = output(d).effective.is_d3d11();
    let ready = with(d, |p| {
        let (seq, until) = p.copying.as_ref().map(|c| (c.seq, c.until))?;
        read_passes(p, mpv, own_output, true);
        let late = Instant::now() >= until;
        if seq == 0 {
            let input = schedule(p, true);
            if p.requests.start(mpv, batch_names(&input)) {
                p.view_first = false;
                p.defaults_read = true;
                let seq = p.requests.seq;
                p.copying.iter_mut().for_each(|c| c.seq = seq);
            }
            return Some(late);
        }
        let read = p.requests.seq != seq || p.requests.batch.as_ref().is_none_or(|b| b.complete());
        Some(late || (read && p.passes.in_flight.is_none()))
    });
    match ready {
        // It was closed meanwhile.
        None => {}
        Some(false) => d.later(COPY_LOOK, copy_when_read).let_go(),
        Some(true) => {
            let text = write_report(d);
            with(d, |p| {
                if let Some(c) = p.copying.take() {
                    let _ = c.answer.send(text);
                }
                // The next batch forgets what does not show.
                p.view = View { expanded: true, tab: Tab::All, groups: Page::ALL.to_vec() };
            });
        }
    }
}

fn write_report(d: &Desk) -> String {
    with(d, |p| {
        p.proc_stats = p.process.sample().or(p.proc_stats);
        p.facts = None;
    });
    let facts = app_facts(d);
    let info = renderer_info(d, &facts);
    let log = d.log.of_output(|s| s.lines.clone());
    with(d, |p| {
        let known = derived(p);
        let folded = p.folded.clone();
        let expanded = move |k: &str| !is_folded(&folded, k);
        let snap = Snapshot { props: &p.replies, app: &facts, renderer: &info, derived: &known, log_lines: &log, expanded: &expanded, report: true };
        let first = report::first_lines(p.watch.states(), p.watch.history().entries(), tabs::arrival(&snap));
        let mut sets = p.series.take().unwrap_or_default();
        sets.read_once(p.at(), &p.replies, p.proc_stats);
        let when = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let text = report::build(&snap, &first, &mut sets, &graph_ctx(p, &snap, &report::en, false), &when, &facts.ui_language);
        p.series = Some(sets);
        text
    })
}

// ------------------------------------------------------------------------------------ The plain text

/// Asks mpv, and answers when all of it is there.
pub fn plain_text(d: &Rc<Desk>, answer: oneshot::Sender<(String, String)>) {
    let asked: Vec<_> = overlay::PROPS
        .iter()
        .map(|name| {
            let (send, value) = oneshot::channel();
            d.probe.ask(name, send);
            (*name, value)
        })
        .collect();
    let me = d.me.clone();
    tokio::task::spawn_local(async move {
        let mut src = MapSource::default();
        for (name, value) in asked {
            if let Ok(v) = value.await {
                src = src.with(name, v);
            }
        }
        let Some(d) = me.upgrade() else { return };
        let ui = with(&d, |p| p.program.clone());
        let info = detect(&d, &src, true, &ui);
        let (facts, window) = (app_facts(&d), with(&d, |p| p.window.clone()));
        let video = if src.bool("idle-active").unwrap_or(true) { String::new() } else { overlay::text(&src, &info, d.ctx.core.display_rate()) };
        let _ = answer.send((overlay::host(&facts, &info, &window, src.str("mpv-version").unwrap_or_default(), d.ctx.core.display_rate(), &system::addresses()), video));
    });
}

#[cfg(test)]
#[path = "panel_tests.rs"]
pub mod tests;
