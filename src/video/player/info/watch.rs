//! What is noticed about playback while a video runs, with the panel open or closed: the plain
//! facts from mpv's events for the rules in `media_rules::health`. No timer and no reads: the
//! events are the ones the player gets anyway, and those of [`WATCHED`].

use media_rules::health::{Facts, Happened, Health, History, SETTLE, State};
use mpv::Node;

/// Observed from the start of the program (events only when a value changes).
pub const WATCHED: [&str; 4] = ["frame-drop-count", "decoder-frame-drop-count", "hwdec-current", "display-fps"];

/// The least time between two looks that only the running clock asks for (s).
const LOOK_EVERY: f64 = 0.95;
/// After the first frame the sound may still be on its way (s).
const FIRST_LOOK: f64 = 0.5;
/// mpv passes through "no" when it opens another decoder; only what stays counts (s).
const DECODER_SETTLES: f64 = 1.0;

/// What is known about a file when it is opened.
#[derive(Debug, Clone, Default)]
pub struct Opened {
    pub item: String,
    /// The video that played already is opened again (another quality, a reset, a new try).
    pub again: bool,
    pub audio_only: bool,
    /// Where the stream begins in the video (s).
    pub offset: f64,
    pub frame_rate: Option<f64>,
}

#[derive(Debug, Default)]
pub struct Watch {
    health: Health,
    /// What the open panel measured last.
    pub measured: Facts,
    states: Vec<State>,
    file: Opened,
    started: bool,
    paused: bool,
    waiting: bool,
    seeking: bool,
    sound_lost: bool,
    /// How fast the video is played, and what the display shows (pictures a second).
    speed: Option<f64>,
    display_rate: Option<f64>,
    /// Until then frames left out are those of a high speed, or of a change of the speed.
    fast_until: f64,
    /// The next file is this video again, after an error.
    tries_again: bool,
    position: f64,
    /// mpv's counters. They begin again with a seek and with a new file.
    output_drops: Option<u64>,
    decoder_drops: Option<u64>,
    /// Frames dropped since the video was opened, without those a seek or a high speed leaves out.
    dropped: u64,
    settled_at: f64,
    /// The graphics card decoded this file.
    hardware: bool,
    on_processor: bool,
    fell_back_at: Option<f64>,
    quiet_until: f64,
    last_look: f64,
    last_drop: Option<f64>,
}

impl Watch {
    /// The states of the last look; the first is the headline.
    pub fn states(&self) -> &[State] {
        &self.states
    }

    pub fn history(&self) -> &History {
        self.health.history()
    }

    /// There is no sound now.
    pub fn sound_lost(&self) -> bool {
        self.sound_lost
    }

    /// Frames dropped since the video was opened.
    pub fn dropped(&self) -> Option<u64> {
        (self.output_drops.is_some() || self.decoder_drops.is_some()).then_some(self.dropped)
    }

    /// mpv's counters: output, decoder.
    pub fn counters(&self) -> (u64, u64) {
        (self.output_drops.unwrap_or(0), self.decoder_drops.unwrap_or(0))
    }

    /// Frames were dropped a moment ago: worth asking what the graphics card needs.
    pub fn dropping(&self, now: f64) -> bool {
        self.last_drop.is_some_and(|t| now - t < 10.0) || self.states.iter().any(|s| matches!(s, State::Dropping { .. }))
    }

    pub fn opened(&mut self, now: f64, file: Opened) {
        let again = (file.again || self.tries_again) && file.item == self.file.item;
        if again {
            self.health.opened_again(now, self.position, None);
        } else {
            self.health.new_video(now);
            self.position = file.offset;
        }
        // What mpv keeps from file to file stays: it tells only what changes.
        *self = Watch {
            health: std::mem::take(&mut self.health),
            paused: self.paused,
            position: self.position,
            output_drops: self.output_drops,
            decoder_drops: self.decoder_drops,
            dropped: if again { self.dropped } else { 0 },
            speed: self.speed,
            display_rate: self.display_rate,
            file,
            ..Watch::default()
        };
        self.states = vec![State::Starting];
    }

    /// The first frame of the file, or of a new position.
    pub fn restarted(&mut self, now: f64) {
        if !self.started {
            self.started = true;
            self.quiet_until = now + FIRST_LOOK;
            // Frames of a slow start.
            self.settled_at = now + SETTLE;
        }
    }

    /// The picture goes to another window: the frames that costs are no trouble.
    pub fn moved(&mut self, now: f64) {
        self.settled_at = self.settled_at.max(now + SETTLE);
        self.health.measure_anew(now);
    }

    pub fn ended(&mut self) {
        self.started = false;
    }

    /// Something the events do not show.
    pub fn note(&mut self, what: Happened) {
        self.tries_again |= what == Happened::TriedAgain;
        self.health.note(self.position, what);
    }

    pub fn sound(&mut self, now: f64, lost: bool) {
        self.sound_lost = lost;
        self.look(now);
    }

    /// An event of mpv.
    pub fn change(&mut self, now: f64, name: &str, value: &Node) {
        let flag = value.as_bool().unwrap_or(false);
        let count = value.as_i64().map(|n| n.max(0) as u64);
        match name {
            "time-pos" => {
                if let Some(t) = value.as_f64().filter(|t| t.is_finite()) {
                    self.position = t + self.file.offset;
                }
                return self.look_again(now);
            }
            "pause" => self.paused = flag,
            "paused-for-cache" => self.waiting = flag,
            "speed" | "display-fps" => {
                // What came until now belongs to the old speed.
                self.look(now);
                let before = self.facts();
                let rate = value.as_f64().filter(|v| *v > 0.0);
                *(if name == "speed" { &mut self.speed } else { &mut self.display_rate }) = rate;
                if before.too_fast_to_show() || before.playing_speed() != self.facts().playing_speed() {
                    self.fast_until = now + SETTLE;
                }
                return;
            }
            "seeking" => {
                self.seeking = flag;
                self.settled_at = now + SETTLE;
            }
            // Another sound or picture track: what was measured before says nothing.
            "aid" | "vid" if self.started => self.health.measure_anew(now),
            "frame-drop-count" => {
                let before = std::mem::replace(&mut self.output_drops, count);
                if now >= self.fast_until && !self.facts().too_fast_to_show() {
                    self.note_drop(now, before, count);
                }
            }
            "decoder-frame-drop-count" => {
                let before = std::mem::replace(&mut self.decoder_drops, count);
                self.note_drop(now, before, count);
            }
            "hwdec-current" => {
                let now_by = value.as_str().filter(|v| !v.is_empty());
                self.on_processor = now_by == Some("no");
                match now_by {
                    Some("no") => self.fell_back_at = (self.hardware && self.started).then_some(now),
                    other => {
                        self.hardware = other.is_some();
                        self.fell_back_at = None;
                    }
                }
            }
            _ => return,
        }
        self.look(now);
    }

    fn note_drop(&mut self, now: f64, before: Option<u64>, count: Option<u64>) {
        let more = before.zip(count).map_or(0, |(b, c)| if c >= b { c - b } else { c });
        if more > 0 && self.started && !self.seeking && now >= self.settled_at {
            self.dropped += more;
            self.last_drop = Some(now);
        }
    }

    /// A look because time went by: once a second.
    pub fn look_again(&mut self, now: f64) {
        if now - self.last_look >= LOOK_EVERY {
            self.look(now);
        }
    }

    pub fn look(&mut self, now: f64) {
        if self.started && now < self.quiet_until {
            return;
        }
        self.last_look = now;
        if self.fell_back_at.is_some_and(|t| now - t >= DECODER_SETTLES) {
            self.fell_back_at = None;
            self.hardware = false;
            self.health.note(self.position, Happened::DecodingFellBack);
        }
        let facts = self.facts();
        self.states = self.health.step(now, self.position, &facts);
    }

    fn facts(&self) -> Facts {
        let m = &self.measured;
        Facts {
            started: self.started,
            paused: self.paused,
            seeking: self.seeking,
            audio_only: self.file.audio_only || m.audio_only,
            sound_lost: self.sound_lost,
            waiting: self.waiting,
            decoder_drops: self.decoder_drops,
            output_drops: self.output_drops,
            frame_rate: m.frame_rate.or(self.file.frame_rate),
            speed: self.speed,
            display_rate: self.display_rate,
            processor_instead: m.processor_instead && self.on_processor,
            on_processor: self.on_processor,
            ..m.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> Watch {
        let mut w = Watch::default();
        w.opened(0.0, Opened { item: "a".into(), offset: 100.0, frame_rate: Some(24.0), ..Opened::default() });
        w.change(0.1, "frame-drop-count", &Node::Int(0));
        w.change(0.1, "decoder-frame-drop-count", &Node::Int(0));
        w.restarted(1.0);
        run(&mut w, 1, 10);
        w
    }

    /// The clock of the video runs from `from` to `to`.
    fn run(w: &mut Watch, from: u32, to: u32) {
        for t in from..to {
            w.change(t as f64 + 0.9, "time-pos", &Node::Double(t as f64));
        }
    }

    #[test]
    fn frames_lost_on_the_way_to_the_small_window_are_no_trouble() {
        let mut w = playing();
        let before = w.dropped();
        w.moved(10.0);
        w.change(10.5, "frame-drop-count", &Node::Int(40));
        run(&mut w, 11, 14);
        assert_eq!(w.dropped(), before);
        assert!(list(&w).is_empty() && !w.dropping(14.0));
        w.change(10.0 + SETTLE + 1.0, "frame-drop-count", &Node::Int(45));
        assert_eq!(w.dropped(), Some(5), "later ones count");
    }

    fn list(w: &Watch) -> Vec<(f64, Happened)> {
        w.history().entries().map(|e| (e.at, e.what.clone())).collect()
    }

    #[test]
    fn nothing_is_read_and_a_good_video_leaves_no_entry() {
        let w = playing();
        assert_eq!(w.states(), [State::Smooth(None)]);
        assert!(w.history().is_empty());
        assert_eq!(w.dropped(), Some(0));
    }

    #[test]
    fn the_list_is_kept_while_the_panel_is_closed() {
        let mut w = playing();
        w.sound(10.0, true);
        assert_eq!(w.states()[0], State::NoSound);
        w.sound(12.0, false);
        w.change(20.0, "time-pos", &Node::Double(20.0));
        w.change(20.0, "paused-for-cache", &Node::Flag(true));
        w.change(23.0, "paused-for-cache", &Node::Flag(false));
        w.change(30.0, "time-pos", &Node::Double(27.0));
        w.change(30.5, "frame-drop-count", &Node::Int(14));
        // Positions in the video, not in the stream.
        assert_eq!(list(&w), [
            (127.0, Happened::Dropped { frames: 14 }),
            (120.0, Happened::Waited { secs: 3.0 }),
            (109.0, Happened::SoundLost { back: Some(2.0) }),
        ]);
        assert!(w.dropping(31.0));
        // A seek leaves frames out and starts the counters again.
        w.change(40.0, "seeking", &Node::Flag(true));
        w.change(40.1, "frame-drop-count", &Node::Int(0));
        w.change(40.2, "frame-drop-count", &Node::Int(2));
        w.change(40.3, "seeking", &Node::Flag(false));
        w.change(45.0, "frame-drop-count", &Node::Int(3));
        assert_eq!(w.dropped(), Some(15));
    }

    #[test]
    fn opened_again_keeps_the_list_and_another_video_clears_it() {
        let mut w = playing();
        w.note(Happened::PlayerReset);
        w.ended();
        w.opened(12.0, Opened { item: "a".into(), again: true, ..Opened::default() });
        assert_eq!(w.states(), [State::Starting]);
        assert_eq!(list(&w), [(109.0, Happened::PlayerReset)]);
        // Again, but as a new play.
        w.opened(13.0, Opened { item: "a".into(), ..Opened::default() });
        assert!(w.history().is_empty());
    }

    /// The new try after an error is a new play for the player, not for the user.
    #[test]
    fn a_new_try_after_an_error_stays_in_the_list() {
        let mut w = playing();
        w.change(11.0, "frame-drop-count", &Node::Int(5));
        w.note(Happened::TriedAgain);
        w.ended();
        w.opened(12.0, Opened { item: "a".into(), ..Opened::default() });
        assert_eq!(list(&w)[0].1, Happened::TriedAgain);
        assert_eq!(w.dropped(), Some(5), "the same video: they are not forgotten");
        w.ended();
        // Only the next one.
        w.opened(13.0, Opened { item: "a".into(), ..Opened::default() });
        assert!(w.history().is_empty());
        assert_eq!(w.dropped(), Some(0));
        w.note(Happened::TriedAgain);
        w.opened(14.0, Opened { item: "b".into(), ..Opened::default() });
        assert!(w.history().is_empty());
    }

    #[test]
    fn frames_a_high_speed_leaves_out_are_not_counted() {
        let mut w = playing();
        w.change(11.0, "display-fps", &Node::Double(60.0));
        w.change(11.0, "speed", &Node::Double(3.0));
        w.change(14.0, "frame-drop-count", &Node::Int(40));
        w.change(20.0, "speed", &Node::Double(1.0));
        w.change(20.5, "frame-drop-count", &Node::Int(45));
        run(&mut w, 21, 30);
        assert_eq!((w.dropped(), w.history().len()), (Some(0), 0));
        assert_eq!(w.states(), [State::Smooth(None)]);
        w.change(31.0, "frame-drop-count", &Node::Int(49));
        assert_eq!((w.dropped(), w.history().len()), (Some(4), 1));
        // What came before the change of speed still counts.
        w.change(32.0, "speed", &Node::Double(2.0));
        w.change(33.0, "frame-drop-count", &Node::Int(52));
        assert_eq!(w.dropped(), Some(7), "48 a second fit on this display");
        // The change itself leaves some out, as a seek does.
        let told = w.history().len();
        w.change(40.0, "speed", &Node::Double(1.0));
        w.change(40.4, "frame-drop-count", &Node::Int(62));
        run(&mut w, 41, 45);
        assert_eq!((w.dropped(), w.history().len()), (Some(7), told));
    }

    #[test]
    fn frames_of_a_slow_start_are_not_counted() {
        let mut w = Watch::default();
        w.opened(0.0, Opened { item: "a".into(), frame_rate: Some(24.0), ..Opened::default() });
        w.change(0.1, "frame-drop-count", &Node::Int(0));
        w.restarted(4.0);
        w.change(4.2, "frame-drop-count", &Node::Int(7));
        run(&mut w, 5, 12);
        assert_eq!((w.dropped(), w.history().len()), (Some(0), 0));
        assert_eq!(w.states(), [State::Smooth(None)]);
    }

    #[test]
    fn decoding_falls_back_only_when_it_stays() {
        let mut w = playing();
        w.change(11.0, "hwdec-current", &Node::from("d3d11va"));
        w.change(12.0, "hwdec-current", &Node::from("no"));
        w.change(12.2, "hwdec-current", &Node::from("d3d11va"));
        run(&mut w, 13, 16);
        assert!(w.history().is_empty());
        w.change(16.0, "hwdec-current", &Node::from("no"));
        run(&mut w, 16, 20);
        assert_eq!(w.history().len(), 1);
        assert_eq!(w.history().entries().next().unwrap().what, Happened::DecodingFellBack);
        // The processor from the start is no fall back.
        let mut w = playing();
        w.change(11.0, "hwdec-current", &Node::from("no"));
        run(&mut w, 11, 15);
        assert!(w.history().is_empty());
    }

    #[test]
    fn the_first_moment_says_nothing_about_the_sound() {
        let mut w = Watch::default();
        w.opened(0.0, Opened::default());
        w.restarted(1.0);
        w.sound(1.0, true);
        assert_eq!(w.states(), [State::Starting]);
        w.sound(1.2, false);
        run(&mut w, 2, 4);
        assert!(w.history().is_empty());
    }
}
