//! How playback is doing, in plain states, and what went wrong earlier (the playback info panel).
//!
//! The caller gives plain [`Facts`]; a fact nobody measured is `None` and its state is left out: a
//! cause is only named when the numbers show it. [`Health::step`] needs no timer: it may be called
//! once a second while the panel is open and only on events while it is closed.
//!
//! Times are seconds of any steady clock. Speeds are bits per second.

use std::collections::VecDeque;

/// The span of playing in which dropped frames count.
pub const DROP_WINDOW: f64 = 60.0;
/// Dropped frames are a problem above this share of the frames ...
pub const DROP_SHARE: f64 = 0.001;
/// ... and from this many on.
pub const DROP_MIN: u64 = 3;
/// Sound and picture: a difference people notice (ms).
pub const APART_MS: f64 = 40.0;
/// A connection below this share of the needed speed is barely enough ...
pub const ENOUGH: f64 = 1.1;
/// ... once the buffer has been shrinking for this long.
pub const SHRINKING: f64 = 20.0;
/// A server that converts this far ahead (s) may be slower than real time.
pub const AHEAD_ENOUGH: f64 = 30.0;
/// A problem shows after this long ...
pub const HOLD: f64 = 2.0;
/// ... and goes this long after its end. (No sound goes at once: it is a fact.)
pub const LEAVE: f64 = 5.0;
/// After a seek or a new start nothing is measured for this long.
pub const SETTLE: f64 = 1.0;
/// Drops closer together than this are one entry.
pub const GATHER: f64 = 10.0;
/// The shortest wait for data worth an entry.
pub const MIN_WAIT: f64 = 0.5;
/// Entries kept in "What happened".
pub const MAX_ENTRIES: usize = 50;

/// How the video comes to this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// The file as it is, from the server.
    Original,
    /// The same video and sound in another container.
    Repackaged,
    /// Converted by the server.
    Converted,
    /// A file on this computer.
    Local,
}

/// Why an HDR video is shown as a normal picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdrReason {
    /// Windows shows the display without HDR: it is off, or the display has none.
    SystemOff,
    /// The video output in use cannot show HDR.
    Output,
    /// The setting of this app is off.
    Setting,
}

/// What is known right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The first frame (or the first sound) came.
    pub started: bool,
    pub paused: bool,
    pub seeking: bool,
    pub audio_only: bool,
    /// The sound goes nowhere and nobody chose that.
    pub sound_lost: bool,
    /// The player stopped by itself until more data comes.
    pub waiting: bool,
    /// The speed the video needs.
    pub needed: Option<f64>,
    /// The speed data comes in with. Counts only while `reading`.
    pub measured: Option<f64>,
    /// Data is being read: with a full buffer the player reads nothing, and a speed of 0 says
    /// nothing about the connection.
    pub reading: bool,
    /// Seconds in the buffer.
    pub buffer: Option<f64>,
    pub arrival: Option<Arrival>,
    /// The server's first reason to convert, as the server names it.
    pub reason: Option<String>,
    /// Conversion speed, 1.0 = real time.
    pub convert_speed: Option<f64>,
    /// How far the conversion is ahead of the picture (s).
    pub convert_ahead: Option<f64>,
    /// Counters since the file was opened.
    pub decoder_drops: Option<u64>,
    pub output_drops: Option<u64>,
    /// Frames per second of the video itself.
    pub frame_rate: Option<f64>,
    /// How fast the user plays it, 1.0 when it is not known.
    pub speed: Option<f64>,
    /// Pictures per second the display shows.
    pub display_rate: Option<f64>,
    /// Time the graphics card takes for a frame, and has for it (ms).
    pub gpu_ms: Option<f64>,
    pub gpu_limit_ms: Option<f64>,
    /// Difference between sound and picture (ms).
    pub apart_ms: Option<f64>,
    /// The device decodes the sound: it reports a constant difference that is none.
    pub passthrough: bool,
    /// HDR source, normal picture; the reason inside when it is known.
    pub hdr_as_sdr: Option<Option<SdrReason>>,
    /// Decoded by the processor although the graphics card was asked for.
    pub processor_instead: bool,
    /// Decoded by the processor, asked for or not.
    pub on_processor: bool,
}

impl Facts {
    /// How fast the video is played.
    pub fn playing_speed(&self) -> f64 {
        self.speed.filter(|s| *s > 0.0).unwrap_or(1.0)
    }

    /// Played so fast that the display has no time for every frame (or nobody knows whether it
    /// has): the ones left out are no fault.
    pub fn too_fast_to_show(&self) -> bool {
        let speed = self.playing_speed();
        speed > 1.0
            && match self.frame_rate.zip(self.display_rate.filter(|r| *r > 0.0)) {
                Some((video, display)) => video * speed > display * 1.01,
                None => true,
            }
    }

    /// Frames per second that should be shown.
    fn shown_rate(&self) -> Option<f64> {
        let rate = self.frame_rate.filter(|r| *r > 0.0)? * self.playing_speed();
        Some(self.display_rate.filter(|r| *r > 0.0 && self.too_fast_to_show()).map_or(rate, |d| rate.min(d)))
    }
}

/// What the numbers show about dropped frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DropCause {
    /// Decoding does not keep up.
    Decoding { on_processor: bool },
    /// The graphics card needs longer per frame than it has (ms).
    Graphics { needs: f64, has: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    NoSound,
    /// Needed and measured speed, only together.
    Waiting(Option<(f64, f64)>),
    ConvertsSlowly { speed: f64 },
    Dropping { frames: u64, cause: Option<DropCause> },
    Apart { ms: f64 },
    BarelyEnough { needed: f64, measured: f64 },
    Starting,
    Paused,
    Converted { reason: Option<String> },
    HdrAsSdr(Option<SdrReason>),
    OnProcessor,
    Smooth(Option<Arrival>),
}

/// How a state is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Problem,
    Note,
    /// Starting and paused: neither good nor bad.
    Neutral,
    Fine,
}

/// What the user can do about a state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    ResetPlayer,
    LowerQuality,
}

impl State {
    pub fn weight(&self) -> Weight {
        match self {
            State::NoSound | State::Waiting(_) | State::ConvertsSlowly { .. } | State::Dropping { .. } | State::Apart { .. } | State::BarelyEnough { .. } => Weight::Problem,
            State::Converted { .. } | State::HdrAsSdr(_) | State::OnProcessor => Weight::Note,
            State::Starting | State::Paused => Weight::Neutral,
            State::Smooth(_) => Weight::Fine,
        }
    }

    pub fn remedy(&self) -> Option<Remedy> {
        match self {
            State::NoSound => Some(Remedy::ResetPlayer),
            State::Waiting(_) | State::ConvertsSlowly { .. } | State::BarelyEnough { .. } => Some(Remedy::LowerQuality),
            _ => None,
        }
    }
}

/// Something that went wrong, for "What happened".
#[derive(Clone, Debug, PartialEq)]
pub enum Happened {
    /// `back`: how long there was no sound (s); `None` while it is still gone.
    SoundLost { back: Option<f64> },
    /// The sound moved to another device.
    SoundDevice(String),
    Waited { secs: f64 },
    Dropped { frames: u64 },
    /// Opened again after an error.
    TriedAgain,
    PlayerReset,
    /// The way the picture goes to the screen changed by itself.
    OutputFellBack,
    /// The processor took over from the graphics card.
    DecodingFellBack,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Position in the video (s).
    pub at: f64,
    pub what: Happened,
    id: u64,
}

/// What went wrong since this video started, newest first.
#[derive(Debug, Default)]
pub struct History {
    entries: VecDeque<Entry>,
    next_id: u64,
    /// The entry of the sound that is gone, and since when.
    silent: Option<(u64, f64)>,
    /// Waiting since (clock, position).
    wait: Option<(f64, f64)>,
    drops: Option<DropRun>,
}

#[derive(Debug)]
struct DropRun {
    at: f64,
    last: f64,
    frames: u64,
    /// Its entry, from [`DROP_MIN`] frames on.
    entry: Option<u64>,
}

impl History {
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn push(&mut self, at: f64, what: Happened) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push_front(Entry { at: at.max(0.0), what, id });
        self.entries.truncate(MAX_ENTRIES);
        id
    }

    fn change(&mut self, id: u64, what: Happened) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.what = what;
        }
    }

    fn sound(&mut self, now: f64, at: f64, lost: bool) {
        match (lost, self.silent) {
            (true, None) => self.silent = Some((self.push(at, Happened::SoundLost { back: None }), now)),
            (false, Some((id, since))) => {
                self.change(id, Happened::SoundLost { back: Some(now - since) });
                self.silent = None;
            }
            _ => {}
        }
    }

    fn waiting(&mut self, now: f64, at: f64, waiting: bool) {
        match (waiting, self.wait) {
            (true, None) => self.wait = Some((now, at)),
            (false, Some((since, from))) => {
                self.wait = None;
                if now - since >= MIN_WAIT {
                    self.push(from, Happened::Waited { secs: now - since });
                }
            }
            _ => {}
        }
    }

    fn dropped(&mut self, now: f64, at: f64, frames: u64) {
        if frames == 0 {
            return;
        }
        let mut run = match self.drops.take() {
            Some(r) if now - r.last < GATHER => r,
            _ => DropRun { at, last: now, frames: 0, entry: None },
        };
        run.last = now;
        run.frames += frames;
        let what = Happened::Dropped { frames: run.frames };
        match run.entry {
            Some(id) => self.change(id, what),
            None if run.frames >= DROP_MIN => run.entry = Some(self.push(run.at, what)),
            None => {}
        }
        self.drops = Some(run);
    }
}

/// The six problems, in their order.
const PROBLEMS: usize = 6;
const WAITING: usize = 1;

#[derive(Debug, Default)]
struct Held {
    since: Option<f64>,
    last: f64,
    shown: Option<State>,
}

impl Held {
    /// The state as it is to be shown: after `hold` seconds, until `leave` seconds after its end.
    fn step(&mut self, now: f64, hold: f64, leave: f64, state: Option<State>) -> Option<State> {
        match state {
            Some(s) => {
                let since = *self.since.get_or_insert(now);
                self.last = now;
                if self.shown.is_some() || now - since >= hold {
                    self.shown = Some(s);
                }
            }
            None => {
                self.since = None;
                if now - self.last >= leave {
                    self.shown = None;
                }
            }
        }
        self.shown.clone()
    }
}

/// The judge: the states now and the list of what happened.
#[derive(Debug, Default)]
pub struct Health {
    history: History,
    held: [Held; PROBLEMS],
    last: Option<f64>,
    playing: bool,
    /// As of the last look: the end of a start or a seek has to settle, however long it took.
    started: bool,
    seeking: bool,
    /// The playing speed at the last look.
    speed: f64,
    /// Until then frames left out are those of a high playing speed, or of a change of the speed.
    fast_until: f64,
    /// Seconds of playing since the measuring began.
    played: f64,
    settled_at: f64,
    /// Drops by the time they came at: (played, decoder, output).
    drops: VecDeque<(f64, u64, u64)>,
    counters: Option<(u64, u64)>,
    /// The buffer has been shrinking since (clock, seconds in it then, the least since).
    shrinking: Option<(f64, f64, f64)>,
}

impl Health {
    pub fn history(&self) -> &History {
        &self.history
    }

    /// Another video: nothing of the last one counts.
    pub fn new_video(&mut self, now: f64) {
        *self = Health::default();
        self.measure_anew(now);
    }

    /// The same video is opened again (`why`: a reset, a new try after an error): the list stays.
    pub fn opened_again(&mut self, now: f64, at: f64, why: Option<Happened>) {
        self.end_wait(now, at);
        self.held = Default::default();
        self.measure_anew(now);
        if let Some(why) = why {
            self.history.push(at, why);
        }
    }

    /// Something that went wrong and that the facts do not show.
    pub fn note(&mut self, at: f64, what: Happened) {
        self.history.push(at, what);
    }

    /// A seek or another track: the numbers before it say nothing about now. (No sound stays: it
    /// is a fact, not a measurement.)
    pub fn measure_anew(&mut self, now: f64) {
        for h in &mut self.held[WAITING..] {
            *h = Held::default();
        }
        self.settled_at = now + SETTLE;
        self.played = 0.0;
        self.drops.clear();
        self.counters = None;
        self.shrinking = None;
        self.history.drops = None;
    }

    fn end_wait(&mut self, now: f64, at: f64) {
        self.history.waiting(now, at, false);
    }

    /// Take in the facts of `now` at the position `at` of the video. The first state is the
    /// headline; the list is never empty.
    pub fn step(&mut self, now: f64, at: f64, f: &Facts) -> Vec<State> {
        if self.playing {
            self.played += (now - self.last.unwrap_or(now)).max(0.0);
        }
        self.last = Some(now);
        self.playing = f.started && !f.paused && !f.waiting && !f.seeking;
        let begins = !std::mem::replace(&mut self.started, f.started) && f.started;
        let sought = std::mem::replace(&mut self.seeking, f.seeking) && !f.seeking;
        if !f.started {
            self.end_wait(now, at);
            self.held = Default::default();
            self.measure_anew(now);
            return vec![State::Starting];
        }
        if f.seeking || sought || begins {
            self.measure_anew(now);
        }
        let settled = now >= self.settled_at;
        self.history.sound(now, at, f.sound_lost);
        self.history.waiting(now, at, f.waiting && settled && !f.paused);
        self.count_drops(now, at, f, settled);
        self.watch_buffer(now, f, settled);

        let speeds = f.needed.zip(f.measured.filter(|_| f.reading));
        let running = settled && !f.paused;
        let found: [Option<State>; PROBLEMS] = [
            f.sound_lost.then_some(State::NoSound),
            (f.waiting && running).then_some(State::Waiting(speeds)),
            self.converts_slowly(f).filter(|_| settled),
            self.dropping(f).filter(|_| running),
            f.apart_ms.filter(|ms| settled && !f.passthrough && !f.audio_only && ms.abs() > APART_MS).map(|ms| State::Apart { ms }),
            self.barely_enough(now, speeds).filter(|_| running),
        ];
        let mut out = Vec::new();
        for (i, (h, found)) in self.held.iter_mut().zip(found).enumerate() {
            // Paused: what needs playing time is not judged, and is not told about any more.
            if f.paused && matches!(i, WAITING | 3 | 5) {
                *h = Held::default();
                continue;
            }
            let (hold, leave) = match i {
                0 => (0.0, 0.0),
                WAITING => (0.0, LEAVE),
                _ => (HOLD, LEAVE),
            };
            out.extend(h.step(now, hold, leave, found));
        }
        if f.paused {
            out.push(State::Paused);
        }
        if f.arrival == Some(Arrival::Converted) {
            out.push(State::Converted { reason: f.reason.clone() });
        }
        if let Some(why) = f.hdr_as_sdr.filter(|_| !f.audio_only) {
            out.push(State::HdrAsSdr(why));
        }
        if f.processor_instead && !f.audio_only {
            out.push(State::OnProcessor);
        }
        if out.is_empty() {
            out.push(State::Smooth(f.arrival));
        }
        out
    }

    fn count_drops(&mut self, now: f64, at: f64, f: &Facts, settled: bool) {
        // A seek leaves frames out: what the counters say right after it is where counting begins.
        let speed = f.playing_speed();
        if std::mem::replace(&mut self.speed, speed) != speed || f.too_fast_to_show() {
            self.fast_until = now + SETTLE;
        }
        if !settled || f.audio_only || (f.decoder_drops.is_none() && f.output_drops.is_none()) {
            self.counters = None;
            return;
        }
        let new = (f.decoder_drops.unwrap_or(0), f.output_drops.unwrap_or(0));
        let old = self.counters.replace(new);
        // The first look, or a counter that began again.
        let Some(old) = old.filter(|o| new.0 >= o.0 && new.1 >= o.1) else { return };
        let (dec, mut out) = (new.0 - old.0, new.1 - old.1);
        if now < self.fast_until {
            out = 0;
        }
        if dec + out > 0 {
            self.drops.push_back((self.played, dec, out));
            self.history.dropped(now, at, dec + out);
        }
        while self.drops.front().is_some_and(|d| d.0 < self.played - DROP_WINDOW) {
            self.drops.pop_front();
        }
    }

    fn dropping(&self, f: &Facts) -> Option<State> {
        let (dec, out) = self.drops.iter().filter(|d| d.0 >= self.played - DROP_WINDOW).fold((0, 0), |s, d| (s.0 + d.1, s.1 + d.2));
        let frames = dec + out;
        let shown = f.shown_rate()? * self.played.min(DROP_WINDOW);
        if f.audio_only || frames < DROP_MIN || frames as f64 <= shown * DROP_SHARE {
            return None;
        }
        let cause = if dec >= out {
            Some(DropCause::Decoding { on_processor: f.on_processor })
        } else {
            f.gpu_ms.zip(f.gpu_limit_ms).filter(|(needs, has)| needs > has).map(|(needs, has)| DropCause::Graphics { needs, has })
        };
        Some(State::Dropping { frames, cause })
    }

    fn converts_slowly(&self, f: &Facts) -> Option<State> {
        let (speed, ahead) = f.convert_speed.zip(f.convert_ahead)?;
        (f.arrival == Some(Arrival::Converted) && speed < 1.0 && ahead < AHEAD_ENOUGH).then_some(State::ConvertsSlowly { speed })
    }

    /// Whether the buffer shrinks while data is read. A little up and down is no change.
    fn watch_buffer(&mut self, now: f64, f: &Facts, settled: bool) {
        let Some(buffer) = f.buffer.filter(|_| settled && f.reading && !f.paused) else {
            self.shrinking = None;
            return;
        };
        self.shrinking = match self.shrinking {
            Some((since, from, least)) if buffer < from && buffer <= least + 0.5 => Some((since, from, least.min(buffer))),
            _ => Some((now, buffer, buffer)),
        };
    }

    fn barely_enough(&self, now: f64, speeds: Option<(f64, f64)>) -> Option<State> {
        let (needed, measured) = speeds?;
        let (since, from, least) = self.shrinking?;
        (measured / needed < ENOUGH && now - since >= SHRINKING && from - least >= 1.0).then_some(State::BarelyEnough { needed, measured })
    }
}

/// How many more states there are than the headline (without the ones that say nothing new).
pub fn further(states: &[State]) -> usize {
    states.iter().skip(1).filter(|s| matches!(s.weight(), Weight::Problem | Weight::Note)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fine() -> Facts {
        Facts {
            started: true,
            needed: Some(20e6),
            measured: Some(80e6),
            reading: true,
            buffer: Some(40.0),
            arrival: Some(Arrival::Original),
            decoder_drops: Some(0),
            output_drops: Some(0),
            frame_rate: Some(24.0),
            gpu_ms: Some(5.0),
            gpu_limit_ms: Some(16.7),
            apart_ms: Some(1.0),
            ..Facts::default()
        }
    }

    /// One step a second.
    struct Run {
        h: Health,
        now: f64,
    }

    impl Run {
        fn new() -> Run {
            let mut h = Health::default();
            h.new_video(0.0);
            Run { h, now: 0.0 }
        }

        /// A run that has played well for `secs`.
        fn after(secs: usize) -> Run {
            let mut r = Run::new();
            r.play(secs, &fine());
            r
        }

        fn step(&mut self, f: &Facts) -> Vec<State> {
            self.now += 1.0;
            self.h.step(self.now, self.now, f)
        }

        fn play(&mut self, secs: usize, f: &Facts) -> Vec<State> {
            (0..secs).map(|_| self.step(f)).last().unwrap()
        }

        fn list(&self) -> Vec<(f64, Happened)> {
            self.h.history().entries().map(|e| (e.at, e.what.clone())).collect()
        }
    }

    const SMOOTH: State = State::Smooth(Some(Arrival::Original));

    #[test]
    fn smooth_says_how_the_video_comes() {
        assert_eq!(Run::after(5).step(&fine()), [SMOOTH]);
        for a in [None, Some(Arrival::Repackaged), Some(Arrival::Local)] {
            assert_eq!(Run::after(5).step(&Facts { arrival: a, ..fine() }), [State::Smooth(a)]);
        }
    }

    #[test]
    fn starting_until_the_first_frame() {
        let mut r = Run::new();
        // Nothing else is said, whatever the numbers are.
        let f = Facts { started: false, waiting: true, arrival: Some(Arrival::Converted), ..fine() };
        assert_eq!(r.play(4, &f), [State::Starting]);
        assert_eq!(r.step(&fine()), [SMOOTH]);
        assert!(r.list().is_empty());
    }

    #[test]
    fn no_sound_is_told_at_once_and_leaves_at_once() {
        let mut r = Run::after(5);
        assert_eq!(r.step(&Facts { sound_lost: true, ..fine() }), [State::NoSound]);
        // It is a fact, not a measurement: who hears the sound again must not read "No sound".
        assert_eq!(r.step(&fine()), [SMOOTH]);
        // Also right after a seek, and while paused.
        r.h.measure_anew(r.now);
        assert_eq!(r.step(&Facts { sound_lost: true, paused: true, ..fine() }), [State::NoSound, State::Paused]);
    }

    #[test]
    fn waiting_is_told_at_once_with_both_speeds_or_none() {
        let wait = Facts { waiting: true, measured: Some(3e6), buffer: Some(0.0), ..fine() };
        assert_eq!(Run::after(5).step(&wait), [State::Waiting(Some((20e6, 3e6)))]);
        assert_eq!(Run::after(5).step(&Facts { measured: None, ..wait.clone() }), [State::Waiting(None)]);
        assert_eq!(Run::after(5).step(&Facts { needed: None, ..wait.clone() }), [State::Waiting(None)]);
        assert_eq!(Run::after(5).step(&Facts { reading: false, ..wait }), [State::Waiting(None)]);
    }

    #[test]
    fn a_wait_right_after_a_seek_is_normal() {
        let mut r = Run::after(5);
        r.step(&Facts { seeking: true, waiting: true, ..fine() });
        r.now += 0.5;
        assert_eq!(r.h.step(r.now, 9.0, &Facts { waiting: true, ..fine() }), [SMOOTH]);
        // It goes on: now it is a wait.
        assert_eq!(r.step(&Facts { waiting: true, measured: None, ..fine() }), [State::Waiting(None)]);
    }

    /// Only events, as with the panel closed: nobody looks while the seek runs.
    #[test]
    fn a_long_seek_is_no_problem_either() {
        let mut r = Run::after(5);
        r.h.step(6.0, 6.0, &Facts { seeking: true, ..fine() });
        r.h.step(9.0, 60.0, &fine());
        let after = Facts { waiting: true, output_drops: Some(9), ..fine() };
        assert_eq!(r.h.step(9.2, 60.0, &after), [SMOOTH]);
        r.h.step(9.8, 60.0, &Facts { output_drops: Some(9), ..fine() });
        assert_eq!(r.h.step(12.0, 63.0, &Facts { output_drops: Some(9), ..fine() }), [SMOOTH]);
        assert!(r.list().is_empty(), "{:?}", r.list());
    }

    #[test]
    fn a_slow_start_is_no_problem_either() {
        let mut h = Health::default();
        h.new_video(0.0);
        h.step(0.1, 0.0, &Facts { started: false, ..fine() });
        h.step(4.0, 0.0, &fine());
        assert_eq!(h.step(4.2, 0.2, &Facts { waiting: true, output_drops: Some(6), ..fine() }), [SMOOTH]);
        h.step(4.9, 0.3, &Facts { output_drops: Some(6), ..fine() });
        h.step(7.0, 2.0, &Facts { output_drops: Some(6), ..fine() });
        assert!(h.history().is_empty());
    }

    #[test]
    fn a_server_under_real_time_and_not_ahead() {
        let slow = |speed, ahead| Facts { arrival: Some(Arrival::Converted), convert_speed: speed, convert_ahead: ahead, ..fine() };
        let note = State::Converted { reason: None };
        let mut r = Run::after(5);
        // It has to hold for two seconds.
        r.step(&slow(Some(0.7), Some(10.0)));
        assert_eq!(r.step(&slow(Some(0.7), Some(10.0))), std::slice::from_ref(&note));
        assert_eq!(r.step(&slow(Some(0.7), Some(10.0))), [State::ConvertsSlowly { speed: 0.7 }, note.clone()]);
        assert_eq!(Run::after(5).play(4, &slow(Some(0.99), Some(29.9)))[0], State::ConvertsSlowly { speed: 0.99 });
        for ok in [slow(Some(1.0), Some(5.0)), slow(Some(0.99), Some(30.0)), slow(None, Some(5.0)), slow(Some(0.5), None)] {
            assert_eq!(Run::after(5).play(4, &ok), std::slice::from_ref(&note));
        }
        // Old numbers of a conversion that is over say nothing.
        assert_eq!(Run::after(5).play(4, &Facts { arrival: Some(Arrival::Original), ..slow(Some(0.5), Some(1.0)) }), [SMOOTH]);
        // It counts while paused.
        assert_eq!(Run::after(5).play(4, &Facts { paused: true, ..slow(Some(0.5), Some(1.0)) })[0], State::ConvertsSlowly { speed: 0.5 });
    }

    #[test]
    fn dropped_frames_need_three_and_a_thousandth() {
        let with = |n| Facts { output_drops: Some(n), ..fine() };
        assert_eq!(Run::after(30).play(5, &with(2)), [SMOOTH]);
        assert_eq!(Run::after(30).play(5, &with(3)), [State::Dropping { frames: 3, cause: None }]);
        // 60 frames a second for a minute are 3600: 3 are less than a thousandth, 4 are more.
        let fast = |n| Facts { frame_rate: Some(60.0), ..with(n) };
        for (n, told) in [(3, false), (4, true)] {
            let mut r = Run::new();
            r.play(70, &fast(0));
            assert_eq!(r.play(5, &fast(n)) == [State::Dropping { frames: n, cause: None }], told, "{n}");
        }
        // Without a frame rate there is no share.
        assert_eq!(Run::after(30).play(5, &Facts { frame_rate: None, ..with(50) }), [SMOOTH]);
    }

    #[test]
    fn dropped_frames_count_for_a_minute_of_playing() {
        let f = Facts { output_drops: Some(9), ..fine() };
        let mut r = Run::after(10);
        assert_eq!(r.play(55, &f)[0], State::Dropping { frames: 9, cause: None });
        // A long pause does not make them old.
        assert_eq!(r.play(300, &Facts { paused: true, ..f.clone() }), [State::Paused]);
        assert_eq!(r.play(3, &f)[0], State::Dropping { frames: 9, cause: None });
        assert_eq!(r.play(12, &f), [SMOOTH]);
    }

    #[test]
    fn a_cause_only_when_the_numbers_show_it() {
        let cause = |f: Facts| match Run::after(30).play(5, &f).remove(0) {
            State::Dropping { cause, .. } => cause,
            other => panic!("{other:?}"),
        };
        let out = Facts { output_drops: Some(10), ..fine() };
        assert_eq!(cause(out.clone()), None);
        assert_eq!(cause(Facts { gpu_ms: Some(16.7), ..out.clone() }), None);
        assert_eq!(cause(Facts { gpu_ms: Some(19.0), ..out.clone() }), Some(DropCause::Graphics { needs: 19.0, has: 16.7 }));
        assert_eq!(cause(Facts { gpu_ms: Some(19.0), gpu_limit_ms: None, ..out.clone() }), None);
        assert_eq!(cause(Facts { gpu_ms: None, ..out }), None);
        let dec = Facts { decoder_drops: Some(10), output_drops: None, ..fine() };
        assert_eq!(cause(dec.clone()), Some(DropCause::Decoding { on_processor: false }));
        assert_eq!(cause(Facts { on_processor: true, ..dec }), Some(DropCause::Decoding { on_processor: true }));
    }

    #[test]
    fn frames_the_display_has_no_time_for_are_no_fault() {
        let at = |speed, display| Facts { speed: Some(speed), display_rate: display, frame_rate: Some(30.0), output_drops: Some(90), ..fine() };
        let before = |f: &Facts| Facts { output_drops: Some(0), ..f.clone() };
        // 90 frames a second on a display with 60; and nobody knows the display.
        for f in [at(3.0, Some(60.0)), at(2.0, None)] {
            let mut r = Run::new();
            r.play(20, &before(&f));
            assert_eq!(r.play(5, &f), [SMOOTH]);
            assert!(r.list().is_empty());
            // Back at the normal speed the last of them may still come.
            r.now -= 0.7;
            assert_eq!(r.step(&Facts { speed: Some(1.0), output_drops: Some(95), ..f.clone() }), [SMOOTH]);
            assert_eq!(r.play(5, &Facts { speed: Some(1.0), output_drops: Some(95), ..f.clone() }), [SMOOTH]);
            // From then on they count again.
            let told = r.play(5, &Facts { speed: Some(1.0), output_drops: Some(145), ..f.clone() });
            assert_eq!(told, [State::Dropping { frames: 50, cause: None }]);
        }
        // 60 frames a second on a display with 60, or one with 144: there is time for each.
        for f in [at(2.0, Some(60.0)), at(2.0, Some(144.0)), at(3.0, Some(144.0)), at(1.0, None), at(0.5, Some(60.0))] {
            let mut r = Run::new();
            r.play(20, &before(&f));
            assert_eq!(r.play(5, &f), [State::Dropping { frames: 90, cause: None }], "{f:?}");
        }
        // What the decoder leaves out is still told.
        let mut r = Run::new();
        let f = Facts { decoder_drops: Some(30), ..at(3.0, Some(60.0)) };
        r.play(20, &Facts { decoder_drops: Some(0), ..before(&f) });
        assert_eq!(r.play(5, &f), [State::Dropping { frames: 30, cause: Some(DropCause::Decoding { on_processor: false }) }]);
    }

    /// Every change of the speed leaves some frames out, as a seek does.
    #[test]
    fn frames_a_change_of_speed_leaves_out_are_no_fault() {
        let f = |speed, n| Facts { speed: Some(speed), display_rate: Some(144.0), output_drops: Some(n), ..fine() };
        for (from, to) in [(3.0, 1.0), (1.0, 1.5)] {
            let mut r = Run::new();
            r.play(20, &f(from, 0));
            r.now -= 0.7;
            assert_eq!(r.step(&f(to, 10)), [SMOOTH]);
            assert_eq!(r.play(5, &f(to, 10)), [SMOOTH]);
            assert!(r.list().is_empty());
            assert_eq!(r.play(5, &f(to, 40)), [State::Dropping { frames: 30, cause: None }]);
        }
    }

    #[test]
    fn the_share_of_dropped_frames_is_one_of_those_shown() {
        // 60 a second at 2x are 7200 a minute on a fast display: 6 are less than a thousandth.
        let f = |speed, n| Facts { speed: Some(speed), display_rate: Some(144.0), frame_rate: Some(60.0), output_drops: Some(n), ..fine() };
        for (speed, told) in [(2.0, false), (1.0, true)] {
            let mut r = Run::new();
            r.play(70, &f(speed, 0));
            assert_eq!(r.play(5, &f(speed, 6)) == [State::Dropping { frames: 6, cause: None }], told, "{speed}");
        }
    }

    #[test]
    fn a_counter_that_begins_again_is_no_drop() {
        let mut r = Run::new();
        r.play(10, &Facts { output_drops: Some(500), ..fine() });
        assert_eq!(r.play(5, &Facts { output_drops: Some(0), ..fine() }), [SMOOTH]);
        assert!(r.list().is_empty());
    }

    #[test]
    fn sound_and_picture_apart() {
        let apart = |ms| Facts { apart_ms: ms, ..fine() };
        assert_eq!(Run::after(5).play(4, &apart(Some(40.0))), [SMOOTH]);
        assert_eq!(Run::after(5).play(4, &apart(Some(40.5))), [State::Apart { ms: 40.5 }]);
        assert_eq!(Run::after(5).play(4, &apart(Some(-41.0))), [State::Apart { ms: -41.0 }]);
        assert_eq!(Run::after(5).play(4, &apart(None)), [SMOOTH]);
        assert_eq!(Run::after(5).play(4, &Facts { passthrough: true, ..apart(Some(300.0)) }), [SMOOTH]);
        // Not known better while paused.
        assert_eq!(Run::after(5).play(4, &Facts { paused: true, ..apart(Some(90.0)) }), [State::Apart { ms: 90.0 }, State::Paused]);
    }

    /// The buffer loses `per_sec` a second for `secs` seconds.
    fn drain(secs: usize, per_sec: f64, f: &Facts) -> Vec<State> {
        let mut r = Run::after(5);
        let mut out = vec![];
        for i in 0..secs {
            out = r.step(&Facts { buffer: Some(40.0 - i as f64 * per_sec), ..f.clone() });
        }
        out
    }

    #[test]
    fn a_connection_that_is_barely_enough() {
        let slow = Facts { measured: Some(21.9e6), ..fine() };
        let told = [State::BarelyEnough { needed: 20e6, measured: 21.9e6 }];
        // Shrinking for 20 s and holding for 2.
        assert_eq!(drain(22, 0.2, &slow), [SMOOTH]);
        assert_eq!(drain(23, 0.2, &slow), told);
        assert_eq!(drain(40, 0.2, &Facts { measured: Some(22e6), ..slow.clone() }), [SMOOTH]);
        // A buffer that keeps its length, or grows.
        assert_eq!(drain(40, 0.0, &slow), [SMOOTH]);
        assert_eq!(drain(40, -0.6, &slow), [SMOOTH]);
        // A value that is not known.
        assert_eq!(drain(40, 0.2, &Facts { needed: None, ..slow.clone() }), [SMOOTH]);
        assert_eq!(drain(40, 0.2, &Facts { measured: None, ..slow.clone() }), [SMOOTH]);
        assert_eq!(drain(40, 0.2, &Facts { paused: true, ..slow }), [State::Paused]);
    }

    #[test]
    fn a_full_buffer_is_no_slow_connection() {
        let idle = Facts { measured: Some(0.0), reading: false, ..fine() };
        assert_eq!(drain(60, 0.3, &idle), [SMOOTH]);
    }

    #[test]
    fn notes() {
        let f = Facts { arrival: Some(Arrival::Converted), reason: Some("VideoCodecNotSupported".into()), ..fine() };
        assert_eq!(Run::after(5).step(&f), [State::Converted { reason: Some("VideoCodecNotSupported".into()) }]);
        assert_eq!(Run::after(5).step(&Facts { hdr_as_sdr: Some(Some(SdrReason::SystemOff)), ..fine() }), [State::HdrAsSdr(Some(SdrReason::SystemOff))]);
        assert_eq!(Run::after(5).step(&Facts { hdr_as_sdr: Some(None), ..fine() }), [State::HdrAsSdr(None)]);
        assert_eq!(Run::after(5).step(&Facts { processor_instead: true, on_processor: true, ..fine() }), [State::OnProcessor]);
        // The processor by choice is nothing to tell.
        assert_eq!(Run::after(5).step(&Facts { on_processor: true, ..fine() }), [SMOOTH]);
    }

    fn everything() -> Facts {
        Facts {
            sound_lost: true,
            waiting: true,
            measured: Some(9e6),
            arrival: Some(Arrival::Converted),
            convert_speed: Some(0.5),
            convert_ahead: Some(2.0),
            output_drops: Some(40),
            apart_ms: Some(80.0),
            hdr_as_sdr: Some(None),
            processor_instead: true,
            ..fine()
        }
    }

    #[test]
    fn the_order_of_the_states() {
        let mut r = Run::after(5);
        let mut last = vec![];
        for i in 0..30 {
            last = r.step(&Facts { buffer: Some(30.0 - i as f64), ..everything() });
        }
        let names: Vec<usize> = last
            .iter()
            .map(|s| match s {
                State::NoSound => 1,
                State::Waiting(_) => 2,
                State::ConvertsSlowly { .. } => 3,
                State::Dropping { .. } => 4,
                State::Apart { .. } => 5,
                State::BarelyEnough { .. } => 6,
                State::Converted { .. } => 7,
                State::HdrAsSdr(_) => 8,
                State::OnProcessor => 9,
                _ => 0,
            })
            .collect();
        assert_eq!(names, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(further(&last), 8);
        assert!(last[..6].iter().all(|s| s.weight() == Weight::Problem));
        assert!(last[6..].iter().all(|s| s.weight() == Weight::Note));
        let remedies: Vec<_> = last.iter().map(State::remedy).collect();
        let low = Some(Remedy::LowerQuality);
        assert_eq!(remedies, [Some(Remedy::ResetPlayer), low, low, None, None, low, None, None, None]);
        // Paused: 1, 3 and 5 still count.
        let paused = r.step(&Facts { paused: true, ..everything() });
        assert_eq!(paused.iter().filter(|s| s.weight() == Weight::Problem).count(), 3);
        assert!(matches!(paused[1], State::ConvertsSlowly { .. }) && matches!(paused[2], State::Apart { .. }));
        assert_eq!(paused[3], State::Paused);
        // Paused itself is nothing further.
        assert_eq!(further(&paused), 5);
    }

    #[test]
    fn a_problem_that_comes_and_goes_does_not_flicker() {
        let bad = Facts { apart_ms: Some(90.0), ..fine() };
        let mut r = Run::after(5);
        for _ in 0..10 {
            r.step(&bad);
            assert_eq!(r.step(&bad), [SMOOTH], "a second is too short");
            assert_eq!(r.step(&fine()), [SMOOTH]);
        }
        r.play(3, &bad);
        for _ in 0..5 {
            assert_eq!(r.step(&fine()).len(), 1);
            assert_eq!(r.step(&bad), [State::Apart { ms: 90.0 }], "it stays through short breaks");
        }
        assert_eq!(r.play(4, &fine()), [State::Apart { ms: 90.0 }]);
        assert_eq!(r.step(&fine()), [SMOOTH]);
    }

    #[test]
    fn a_seek_starts_measuring_anew() {
        let bad = Facts { output_drops: Some(30), apart_ms: Some(90.0), ..fine() };
        let mut r = Run::after(10);
        assert_eq!(r.play(5, &bad).len(), 2);
        assert_eq!(r.step(&Facts { seeking: true, ..bad.clone() }), [SMOOTH]);
        // Frames the seek itself leaves out are not dropped ones.
        assert_eq!(r.play(5, &Facts { output_drops: Some(60), ..fine() }), [SMOOTH]);
        assert_eq!(r.list().len(), 1);
    }

    #[test]
    fn sound_only() {
        let mut r = Run::after(5);
        let f = Facts { audio_only: true, ..everything() };
        let s = r.play(10, &Facts { sound_lost: false, waiting: false, ..f });
        assert_eq!(s, [State::ConvertsSlowly { speed: 0.5 }, State::Converted { reason: None }]);
        assert!(r.list().is_empty());
    }

    #[test]
    fn the_sound_was_gone_for_a_while() {
        let mut r = Run::after(5);
        r.step(&Facts { sound_lost: true, ..fine() });
        assert_eq!(r.list(), [(6.0, Happened::SoundLost { back: None })]);
        r.step(&Facts { sound_lost: true, ..fine() });
        r.step(&fine());
        assert_eq!(r.list(), [(6.0, Happened::SoundLost { back: Some(2.0) })]);
    }

    #[test]
    fn waits_are_told_with_their_length() {
        let mut r = Run::after(5);
        r.play(3, &Facts { waiting: true, ..fine() });
        assert!(r.list().is_empty(), "not over yet");
        r.step(&fine());
        assert_eq!(r.list(), [(6.0, Happened::Waited { secs: 3.0 })]);
        // Too short to notice.
        r.step(&Facts { waiting: true, ..fine() });
        r.h.step(r.now + 0.4, 10.0, &fine());
        assert_eq!(r.list().len(), 1);
        // Paused by the user: nobody waits.
        r.play(5, &Facts { waiting: true, paused: true, ..fine() });
        r.step(&fine());
        assert_eq!(r.list().len(), 1);
    }

    #[test]
    fn drops_close_together_are_one_entry() {
        let with = |n| Facts { output_drops: Some(n), ..fine() };
        let mut r = Run::after(5);
        r.step(&with(2));
        assert!(r.list().is_empty(), "two are too few");
        r.play(8, &with(2));
        r.step(&with(5));
        assert_eq!(r.list(), [(6.0, Happened::Dropped { frames: 5 })]);
        r.play(8, &with(5));
        r.step(&with(14));
        assert_eq!(r.list(), [(6.0, Happened::Dropped { frames: 14 })]);
        // Ten seconds later it is another one.
        r.play(9, &with(14));
        r.step(&with(18));
        assert_eq!(r.list(), [(34.0, Happened::Dropped { frames: 4 }), (6.0, Happened::Dropped { frames: 14 })]);
        // Single ones far apart are never told.
        for n in 19..30 {
            r.step(&with(n));
            r.play(11, &with(n));
        }
        assert_eq!(r.list().len(), 2);
    }

    #[test]
    fn events_alone_are_enough_while_nobody_looks() {
        let mut h = Health::default();
        h.new_video(0.0);
        h.step(0.5, 0.0, &fine());
        h.step(100.0, 100.0, &fine());
        h.step(300.0, 300.0, &Facts { output_drops: Some(4), ..fine() });
        h.step(302.0, 302.0, &Facts { output_drops: Some(9), ..fine() });
        h.step(400.0, 400.0, &Facts { waiting: true, output_drops: Some(9), ..fine() });
        h.step(403.0, 400.0, &Facts { output_drops: Some(9), ..fine() });
        let list: Vec<_> = h.history().entries().map(|e| (e.at, e.what.clone())).collect();
        assert_eq!(list, [(400.0, Happened::Waited { secs: 3.0 }), (300.0, Happened::Dropped { frames: 9 })]);
    }

    #[test]
    fn a_reset_keeps_the_list_and_another_video_clears_it() {
        let mut r = Run::after(5);
        r.step(&Facts { sound_lost: true, ..fine() });
        r.h.opened_again(r.now, 6.0, Some(Happened::PlayerReset));
        assert_eq!(r.step(&Facts { started: false, ..fine() }), [State::Starting]);
        // The new start is fine at once: the old problem does not linger.
        assert_eq!(r.step(&fine()), [SMOOTH]);
        assert_eq!(r.list(), [(6.0, Happened::PlayerReset), (6.0, Happened::SoundLost { back: Some(2.0) })]);
        r.h.note(9.0, Happened::OutputFellBack);
        r.h.opened_again(r.now, 9.0, None);
        assert_eq!(r.list().len(), 3);
        r.h.new_video(r.now);
        assert!(r.h.history().is_empty());
        assert_eq!(r.step(&fine()), [SMOOTH]);
    }

    #[test]
    fn the_list_has_a_limit() {
        let mut h = Health::default();
        for i in 0..(MAX_ENTRIES + 20) {
            h.note(i as f64, Happened::TriedAgain);
        }
        assert_eq!(h.history().len(), MAX_ENTRIES);
        assert_eq!(h.history().entries().next().unwrap().at, (MAX_ENTRIES + 19) as f64);
        // An entry that is gone cannot be changed any more; nothing breaks.
        let mut r = Run::after(5);
        r.step(&Facts { sound_lost: true, ..fine() });
        for _ in 0..MAX_ENTRIES {
            r.h.note(1.0, Happened::TriedAgain);
        }
        r.step(&fine());
        assert!(r.list().iter().all(|e| e.1 == Happened::TriedAgain));
    }
}
