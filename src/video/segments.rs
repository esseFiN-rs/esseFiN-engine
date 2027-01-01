//! Media segments: intro/outro skip (PLAY-155…PLAY-159).
//!
//! Port of jellyfin-web `mediaSegmentManager.ts`, `mediaSegments.ts` and `mediaSegmentSettings.ts`.
//! [`SegmentTracker`] is the pure state machine fed with time updates; the runtime controller in
//! `pages/video.rs` fetches segments and acts on its [`SegmentDecision`]s.

use jellyfin_api::models::{MediaSegmentDto, MediaSegmentType};

use super::reporting::TICKS_PER_SECOND;

/// What to do when playback enters a segment of a type (`segmentTypeAction__{Type}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentAction {
    None,
    AskToSkip,
    Skip,
}

impl SegmentAction {
    /// As it is kept.
    pub fn name(self) -> &'static str {
        match self {
            SegmentAction::None => "None",
            SegmentAction::AskToSkip => "AskToSkip",
            SegmentAction::Skip => "Skip",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "None" => Some(SegmentAction::None),
            "AskToSkip" => Some(SegmentAction::AskToSkip),
            "Skip" => Some(SegmentAction::Skip),
            _ => None,
        }
    }
}

/// Every segment type, in the SDK's enum order.
pub const ALL_TYPES: &[MediaSegmentType] = &[
    MediaSegmentType::Unknown,
    MediaSegmentType::Commercial,
    MediaSegmentType::Preview,
    MediaSegmentType::Recap,
    MediaSegmentType::Outro,
    MediaSegmentType::Intro,
];

/// User-setting key of a segment type's action.
pub fn setting_key(t: &MediaSegmentType) -> String {
    format!("segmentTypeAction__{}", t.as_str())
}

/// The action for a type: the user setting, else Intro/Outro = AskToSkip, others None (PLAY-155).
pub fn action_for(t: &MediaSegmentType, setting: Option<&str>) -> SegmentAction {
    if let Some(a) = setting.filter(|s| !s.is_empty()).and_then(SegmentAction::parse) {
        return a;
    }
    match t {
        MediaSegmentType::Intro | MediaSegmentType::Outro => SegmentAction::AskToSkip,
        _ => SegmentAction::None,
    }
}

/// The enabled (type, action) map; empty means "do not fetch".
pub fn action_map(setting: impl Fn(&str) -> Option<String>) -> Vec<(MediaSegmentType, SegmentAction)> {
    ALL_TYPES
        .iter()
        .map(|t| (t.clone(), action_for(t, setting(&setting_key(t)).as_deref())))
        .filter(|(_, a)| *a != SegmentAction::None)
        .collect()
}

fn is_in_segment(s: &MediaSegmentDto, t: i64) -> bool {
    matches!(s.start_ticks, Some(st) if st <= t) && s.end_ticks.is_none_or(|e| e > t)
}

/// Nobody is asked about one of less than 3 seconds.
fn is_too_short(s: &MediaSegmentDto) -> bool {
    let times = s.start_ticks.filter(|v| *v != 0).zip(s.end_ticks.filter(|v| *v != 0));
    times.is_some_and(|(start, end)| end - start < 3 * TICKS_PER_SECOND)
}

fn is_before_segment(s: &MediaSegmentDto, t: i64, direction: i32) -> bool {
    if direction == -1 { s.end_ticks.is_some_and(|e| e <= t) } else { s.start_ticks.is_some_and(|st| st > t) }
}

/// Find the segment containing `t`, searching from `last_index` in the likely direction (PLAY-156).
pub fn find_current_segment(segments: &[MediaSegmentDto], t: i64, last_index: usize) -> Option<usize> {
    let last = segments.get(last_index)?;
    if is_in_segment(last, t) {
        return Some(last_index);
    }
    let direction = if last_index > 0 && last.start_ticks.is_some_and(|s| s > t) { -1 } else { 1 };
    let mut i = last_index as i64;
    while i >= 0 && (i as usize) < segments.len() {
        let s = &segments[i as usize];
        if is_before_segment(s, t, direction) {
            return None;
        }
        if is_in_segment(s, t) {
            return Some(i as usize);
        }
        i += direction as i64;
    }
    None
}

/// What the controller should do after a time update.
#[derive(Debug, Clone, PartialEq)]
pub enum SegmentDecision {
    None,
    /// Seek to these ticks (Skip action).
    Seek(i64),
    /// Skip action on an open-ended segment: go to the next track.
    NextTrack,
    /// AskToSkip: show the skip button for this segment.
    Prompt(MediaSegmentDto),
}

/// Per-playback segment state (PLAY-155…PLAY-158).
#[derive(Debug, Default)]
pub struct SegmentTracker {
    pub actions: Vec<(MediaSegmentType, SegmentAction)>,
    pub segments: Vec<MediaSegmentDto>,
    last_index: usize,
    last_ignored: bool,
    last_time: i64,
    /// Incremented per playback; stale fetch results are discarded.
    pub playback_id: u64,
}

impl SegmentTracker {
    pub fn new() -> Self {
        SegmentTracker { last_time: -1, ..Default::default() }
    }

    /// New playback: reset and return the id the fetch must present to [`SegmentTracker::set_segments`].
    pub fn start(&mut self, actions: Vec<(MediaSegmentType, SegmentAction)>) -> u64 {
        let id = self.playback_id + 1;
        *self = SegmentTracker { actions, playback_id: id, last_time: -1, ..Default::default() };
        id
    }

    pub fn set_segments(&mut self, playback_id: u64, segments: Vec<MediaSegmentDto>) {
        if playback_id == self.playback_id {
            self.segments = segments;
        }
    }

    /// Reset on stop.
    pub fn stop(&mut self) {
        let id = self.playback_id;
        *self = SegmentTracker { playback_id: id, last_time: -1, ..Default::default() };
    }

    /// Where the outro begins that runs to the end of an item of this length, if the user is asked
    /// at it: that is Up Next (PLAY-152).
    pub fn credits(&self, duration_ticks: i64) -> Option<i64> {
        let asks = |s: &&MediaSegmentDto| s.r#type == Some(MediaSegmentType::Outro) && self.action_of(s) == SegmentAction::AskToSkip;
        self.segments.iter().filter(asks).find(|s| is_outro_to_end(s, duration_ticks) && !is_too_short(s)).and_then(|s| s.start_ticks)
    }

    fn action_of(&self, s: &MediaSegmentDto) -> SegmentAction {
        let Some(t) = &s.r#type else { return SegmentAction::None };
        self.actions.iter().find(|(k, _)| k == t).map(|(_, a)| *a).unwrap_or(SegmentAction::None)
    }

    /// Time update at `t` ticks (PLAY-156…PLAY-158).
    pub fn on_time(&mut self, t: i64) -> SegmentDecision {
        if self.segments.is_empty() {
            return SegmentDecision::None;
        }
        let mut out = SegmentDecision::None;
        if let Some(idx) = find_current_segment(&self.segments, t, self.last_index)
            && (!self.last_ignored || self.last_index != idx)
        {
            self.last_ignored = false;
            let seg = self.segments[idx].clone();
            out = match self.action_of(&seg) {
                SegmentAction::Skip => self.skip(&seg),
                SegmentAction::AskToSkip => self.prompt(&seg),
                SegmentAction::None => SegmentDecision::None,
            };
            self.last_index = idx;
        }
        self.last_time = t;
        out
    }

    fn skip(&mut self, s: &MediaSegmentDto) -> SegmentDecision {
        if s.start_ticks.is_some_and(|st| self.last_time > st) {
            // Seeked back into it.
            self.last_ignored = true;
            return SegmentDecision::None;
        }
        match s.end_ticks {
            Some(end) if end != 0 => {
                if s.start_ticks.is_some_and(|st| st != 0 && end - st < TICKS_PER_SECOND) {
                    self.last_ignored = true;
                    return SegmentDecision::None;
                }
                SegmentDecision::Seek(end)
            }
            _ => SegmentDecision::NextTrack,
        }
    }

    fn prompt(&mut self, s: &MediaSegmentDto) -> SegmentDecision {
        if is_too_short(s) {
            self.last_ignored = true;
            return SegmentDecision::None;
        }
        SegmentDecision::Prompt(s.clone())
    }
}

/// The skip button's life for one prompted segment (PLAY-159). The tracker re-prompts on every
/// time update inside an AskToSkip segment; this keeps one button per segment: it shows once,
/// hides after its timer (the segment stays remembered, so it does not come back and blink), and
/// returns only while the controls are up. Leaving the segment forgets it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SkipPrompt {
    segment: Option<MediaSegmentDto>,
    shown: bool,
}

fn same_segment(a: &MediaSegmentDto, b: &MediaSegmentDto) -> bool {
    a.start_ticks == b.start_ticks && a.end_ticks == b.end_ticks && a.r#type == b.r#type
}

impl SkipPrompt {
    /// A prompt for `seg`: true when the button should appear now (a segment not yet prompted).
    pub fn prompt(&mut self, seg: &MediaSegmentDto) -> bool {
        if self.segment.as_ref().is_some_and(|s| same_segment(s, seg)) {
            return false;
        }
        self.segment = Some(seg.clone());
        self.shown = true;
        true
    }

    /// Its timer ran out (or the controls that held it closed): hide, but remember the segment.
    pub fn expire(&mut self) {
        self.shown = false;
    }

    /// The controls came up inside a remembered segment: true when the button should return.
    pub fn osd_shown(&mut self) -> bool {
        if self.segment.is_some() && !self.shown {
            self.shown = true;
            return true;
        }
        false
    }

    /// Time update: true when time left the remembered segment (hide and forget it).
    pub fn left(&mut self, t: i64) -> bool {
        if self.segment.as_ref().is_some_and(|s| !is_in_segment(s, t)) {
            *self = SkipPrompt::default();
            return true;
        }
        false
    }

    /// Skipped, new item, stop: forget it.
    pub fn clear(&mut self) {
        *self = SkipPrompt::default();
    }

    pub fn segment(&self) -> Option<&MediaSegmentDto> {
        self.segment.as_ref()
    }

    #[cfg(test)]
    pub fn shown(&self) -> bool {
        self.shown
    }
}

/// Skip-button click: seek to the end when more than 1 s remains, else just hide (PLAY-159).
pub fn skip_button_target(segment: &MediaSegmentDto, now_ticks: i64) -> Option<i64> {
    let end = segment.end_ticks?;
    (end - now_ticks > TICKS_PER_SECOND).then_some(end)
}

/// How long it takes to play the rest of a segment, or of the item when nobody knows where it ends.
pub fn time_left(segment: &MediaSegmentDto, position: f64, duration: f64, rate: f64) -> std::time::Duration {
    let end = segment.end_ticks.map_or(duration, |e| e as f64 / TICKS_PER_SECOND as f64);
    let rate = if rate > 0.0 { rate } else { 1.0 };
    std::time::Duration::try_from_secs_f64((end - position).max(1.0) / rate).unwrap_or(std::time::Duration::MAX)
}

/// An outro that runs to the end of the item triggers Up Next instead of the button (PLAY-152).
pub fn is_outro_to_end(segment: &MediaSegmentDto, duration_ticks: i64) -> bool {
    duration_ticks > 0 && segment.end_ticks.is_some_and(|e| e >= duration_ticks)
}

/// Translation key of a segment type (`MediaSegmentType.Intro` …).
pub fn type_key(t: Option<&MediaSegmentType>) -> String {
    format!("MediaSegmentType.{}", t.map(|t| t.as_str()).unwrap_or("Unknown"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = TICKS_PER_SECOND;

    fn seg(t: MediaSegmentType, start: i64, end: Option<i64>) -> MediaSegmentDto {
        MediaSegmentDto { r#type: Some(t), start_ticks: Some(start * S), end_ticks: end.map(|e| e * S), ..Default::default() }
    }

    #[test]
    fn defaults_and_settings() {
        assert_eq!(action_for(&MediaSegmentType::Intro, None), SegmentAction::AskToSkip);
        assert_eq!(action_for(&MediaSegmentType::Outro, Some("")), SegmentAction::AskToSkip);
        assert_eq!(action_for(&MediaSegmentType::Recap, None), SegmentAction::None);
        assert_eq!(action_for(&MediaSegmentType::Recap, Some("Skip")), SegmentAction::Skip);
        assert_eq!(setting_key(&MediaSegmentType::Intro), "segmentTypeAction__Intro");
        let map = action_map(|k| (k == "segmentTypeAction__Outro").then(|| "None".to_string()));
        assert_eq!(map, vec![(MediaSegmentType::Intro, SegmentAction::AskToSkip)]);
    }

    #[test]
    fn finds_segments_in_both_directions() {
        let v = vec![seg(MediaSegmentType::Recap, 0, Some(10)), seg(MediaSegmentType::Intro, 20, Some(80)), seg(MediaSegmentType::Outro, 500, None)];
        assert_eq!(find_current_segment(&v, 5 * S, 0), Some(0));
        assert_eq!(find_current_segment(&v, 30 * S, 0), Some(1));
        assert_eq!(find_current_segment(&v, 15 * S, 0), None);
        assert_eq!(find_current_segment(&v, 999 * S, 1), Some(2)); // open ended
        assert_eq!(find_current_segment(&v, 5 * S, 2), Some(0)); // searching backwards
        assert_eq!(find_current_segment(&v, 15 * S, 2), None);
    }

    #[test]
    fn prompts_once_per_segment() {
        let mut t = SegmentTracker::new();
        let id = t.start(vec![(MediaSegmentType::Intro, SegmentAction::AskToSkip)]);
        t.set_segments(id + 1, vec![seg(MediaSegmentType::Intro, 20, Some(80))]); // stale
        assert_eq!(t.on_time(30 * S), SegmentDecision::None);
        t.set_segments(id, vec![seg(MediaSegmentType::Intro, 20, Some(80))]);
        assert!(matches!(t.on_time(21 * S), SegmentDecision::Prompt(_)));
        // Every time update inside re-acts unless ignored (web behaviour); the controller keeps one button.
        assert!(matches!(t.on_time(22 * S), SegmentDecision::Prompt(_)));
    }

    #[test]
    fn short_prompt_ignored_until_index_changes() {
        let mut t = SegmentTracker::new();
        let id = t.start(vec![(MediaSegmentType::Intro, SegmentAction::AskToSkip)]);
        t.set_segments(id, vec![seg(MediaSegmentType::Intro, 20, Some(22))]);
        assert_eq!(t.on_time(21 * S), SegmentDecision::None);
        assert_eq!(t.on_time(21 * S + 1), SegmentDecision::None);
    }

    #[test]
    fn skip_rules() {
        let mut t = SegmentTracker::new();
        let id = t.start(vec![(MediaSegmentType::Intro, SegmentAction::Skip), (MediaSegmentType::Outro, SegmentAction::Skip)]);
        t.set_segments(id, vec![seg(MediaSegmentType::Intro, 20, Some(80)), seg(MediaSegmentType::Outro, 500, None)]);
        assert_eq!(t.on_time(10 * S), SegmentDecision::None);
        assert_eq!(t.on_time(20 * S), SegmentDecision::Seek(80 * S));
        assert_eq!(t.on_time(600 * S), SegmentDecision::NextTrack);
        // Seeked back into the intro: ignored.
        let mut t = SegmentTracker::new();
        let id = t.start(vec![(MediaSegmentType::Intro, SegmentAction::Skip)]);
        t.set_segments(id, vec![seg(MediaSegmentType::Intro, 20, Some(80))]);
        t.on_time(90 * S);
        assert_eq!(t.on_time(50 * S), SegmentDecision::None);
        assert_eq!(t.on_time(51 * S), SegmentDecision::None);
    }

    #[test]
    fn skip_prompt_shows_once_and_does_not_blink() {
        let intro = seg(MediaSegmentType::Intro, 5, Some(40));
        let mut tr = SegmentTracker::new();
        let id = tr.start(vec![(MediaSegmentType::Intro, SegmentAction::AskToSkip)]);
        tr.set_segments(id, vec![intro.clone()]);
        let mut p = SkipPrompt::default();
        let mut appeared = 0;
        // 6 s … 39 s in 250 ms steps; the 8 s timer expires at 14 s.
        let mut t = 6 * S;
        while t < 40 * S {
            assert!(!p.left(t));
            if let SegmentDecision::Prompt(s) = tr.on_time(t)
                && p.prompt(&s)
            {
                appeared += 1;
            }
            if t == 14 * S {
                p.expire();
            }
            assert_eq!(p.shown(), t < 14 * S, "at {t}");
            t += S / 4;
        }
        assert_eq!(appeared, 1);
        // The controls bring it back once; closing them hides it again.
        assert!(p.osd_shown());
        assert!(!p.osd_shown());
        p.expire();
        assert!(!p.shown());
        // Leaving the segment forgets it; seeking back into it prompts again.
        assert!(p.left(41 * S));
        assert!(!p.osd_shown());
        assert!(p.prompt(&intro));
        // Another segment is a new prompt.
        assert!(p.prompt(&seg(MediaSegmentType::Outro, 100, Some(130))));
        p.clear();
        assert_eq!(p.segment(), None);
    }

    #[test]
    fn credits_are_an_outro_to_the_end_that_asks() {
        let credits = |action, list: Vec<MediaSegmentDto>| {
            let mut t = SegmentTracker::new();
            let id = t.start(vec![(MediaSegmentType::Outro, action), (MediaSegmentType::Intro, SegmentAction::AskToSkip)]);
            t.set_segments(id, list);
            t.credits(200 * S)
        };
        let (outro, scene) = (seg(MediaSegmentType::Outro, 150, Some(200)), seg(MediaSegmentType::Outro, 150, Some(190)));
        assert_eq!(credits(SegmentAction::AskToSkip, vec![seg(MediaSegmentType::Intro, 0, Some(200)), outro.clone()]), Some(150 * S));
        assert_eq!(credits(SegmentAction::Skip, vec![outro]), None, "they are skipped, and nothing asks");
        assert_eq!(credits(SegmentAction::AskToSkip, vec![scene]), None, "a scene comes after them");
        assert_eq!(credits(SegmentAction::AskToSkip, vec![seg(MediaSegmentType::Outro, 198, Some(200))]), None, "nobody is asked there");
    }

    #[test]
    fn the_rest_of_a_segment_takes_so_long() {
        let left = |end, at, rate| time_left(&seg(MediaSegmentType::Intro, 10, end), at, 200.0, rate).as_secs_f64();
        assert_eq!((left(Some(40), 10.0, 1.0), left(Some(40), 20.0, 2.0)), (30.0, 10.0));
        assert_eq!((left(None, 150.0, 1.0), left(Some(40), 40.0, 1.0), left(Some(40), 10.0, 0.0)), (50.0, 1.0, 30.0));
    }

    #[test]
    fn button_helpers() {
        let s = seg(MediaSegmentType::Outro, 100, Some(200));
        assert_eq!(skip_button_target(&s, 150 * S), Some(200 * S));
        assert_eq!(skip_button_target(&s, 199 * S + S / 2), None);
        assert!(is_outro_to_end(&s, 200 * S));
        assert!(!is_outro_to_end(&s, 300 * S));
        assert!(is_in_segment(&s, 150 * S) && !is_in_segment(&s, 200 * S));
        assert_eq!(type_key(Some(&MediaSegmentType::Intro)), "MediaSegmentType.Intro");
    }
}
