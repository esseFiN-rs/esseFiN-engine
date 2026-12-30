//! What the panel reads of mpv, and when: one batch of questions at a time, and only for what
//! shows. mpv answers when it can; nobody waits for it.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::pages::{self, Page};
use super::tabs::{self, Tab, View};
use super::watch::WATCHED;
use super::redact;

/// What the ids of the questions begin with (the upper 16 bits): of a batch, of `vo-passes`, of what
/// is observed. Those of the probe and of the core are below.
const TAG_REQ: u64 = 0x4E52;
pub const TAG_PASSES: u64 = 0x4E56;
const TAG_OBS: u64 = 0x4E4F;
/// The plain text of [`super::overlay`].
/// The brightness, ten times a second (group "Video", an HDR source).
pub const TAG_LUM: u64 = 0x4E4C;

/// Whether an answer of mpv is for the panel (or for the plain text).
pub fn is_panel_id(id: u64) -> bool {
    matches!(id >> 48, TAG_REQ | TAG_PASSES | TAG_OBS | TAG_LUM)
}

pub fn req_id(seq: u64, idx: usize) -> u64 {
    (TAG_REQ << 48) | ((seq & 0xFF_FFFF) << 16) | (idx as u64 & 0xFFFF)
}

pub fn obs_id(i: usize) -> u64 {
    (TAG_OBS << 48) | i as u64
}

/// Observed while the panel is open (each change of `avsync` appends a sample).
pub const OPEN_SET: &[&str] = &["avsync", "audio-device-list"];
/// Observed while the group "Timing" is open.
pub const TIMING_SET: &[&str] = &[
    "total-avsync-change",
    "vo-presentation-delay",
    "video-speed-correction",
    "audio-speed-correction",
    "vsync-ratio",
    "vsync-jitter",
    "vo-delayed-frame-count",
    "mistimed-frame-count",
];
/// The first observation id of [`TIMING_SET`] and of [`WATCHED`].
pub const TIMING_OBS: usize = 0x20;
pub const WATCHED_OBS: usize = 0x40;

/// Properties the player already observes; their events are mirrored into the panel's values.
pub const FORWARDED: &[&str] = &[
    "pause",
    "core-idle",
    "paused-for-cache",
    "cache-buffering-state",
    "seeking",
    "duration",
    "volume",
    "mute",
    "speed",
    "track-list",
    "chapter-list",
    "demuxer-cache-state",
    "vo-configured",
    "current-vo",
    "audio-device-list",
];

/// What the panel may ask of mpv: nothing that waits for an answer.
pub trait MpvAsync {
    fn get_async(&self, id: u64, name: &str) -> bool;
    fn observe(&self, id: u64, name: &str);
    fn unobserve(&self, id: u64);
    fn set_async(&self, name: &str, value: &str);
}

impl MpvAsync for mpv::Mpv {
    fn get_async(&self, id: u64, name: &str) -> bool {
        self.get_property_async(id, name).is_ok()
    }
    fn observe(&self, id: u64, name: &str) {
        let _ = self.observe_property(id, name);
    }
    fn unobserve(&self, id: u64) {
        let _ = self.unobserve_property(id);
    }
    fn set_async(&self, name: &str, value: &str) {
        let _ = self.command_async(0, &["set", name, value]);
    }
}

/// What the list of one batch depends on.
#[derive(Debug, Clone, Default)]
pub struct ScheduleInput {
    pub tick: u64,
    /// What shows.
    pub view: View,
    /// The first batch after opening (or after a new file).
    pub first: bool,
    /// The first batch since `view` changed.
    pub view_first: bool,
    /// Everything, once (the copy report).
    pub full: bool,
    /// `property-list` has been read.
    pub has_list: bool,
    pub list: Option<Rc<HashSet<String>>>,
    /// The Luminance graph reads the colour nodes at 10 Hz itself: the batch leaves them out.
    pub lum_fast: bool,
    pub perf_open: bool,
    pub bindings_due: bool,
    pub option_defaults_due: bool,
    /// The audio output allows volume reads (not exclusive, not S/PDIF).
    pub ao_volume_ok: bool,
}

/// The colour nodes that carry the luminance values (`max-pq-y`, `avg-pq-y`).
pub const LUM_NODES: &[&str] = &["video-params", "video-out-params", "video-target-params"];
/// Read when the group "mpv" opens, then every 10 s.
const ONCE: &[&str] =
    &["mpv-version", "ffmpeg-version", "libass-version", "platform", "mpv-configuration", "player-operation-mode", "libplacebo-version", "subrandr-version"];

/// The property names one batch reads (never `vo-passes`, never `audio-device-list`).
pub fn batch_names(i: &ScheduleInput) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let has = |n: &str| i.list.as_ref().is_none_or(|l| l.contains(n));
    let opened = i.first || i.view_first || i.full;
    let second = opened || i.tick.is_multiple_of(4);
    let shows = |p: Page| i.full || i.view.shows(p);
    if i.first && !i.has_list {
        v.push("property-list".into());
    }
    if i.first || i.full {
        // Values the player observes: the panel only sees their changes while open.
        // (`audio-device-list` is observed instead: it enumerates through the hotplug AO.)
        v.extend(FORWARDED.iter().filter(|s| **s != "audio-device-list").chain(&WATCHED).map(|s| s.to_string()));
    }
    let reads = if i.full {
        [tabs::BASE].into_iter().chain(Tab::ALL.map(tabs::tab_reads)).chain(Page::ALL.map(tabs::group_reads)).collect()
    } else {
        i.view.reads()
    };
    for r in reads {
        v.extend(r.fast.iter().map(|s| s.to_string()));
        if second {
            v.extend(r.slow.iter().map(|s| s.to_string()));
        }
        // Options: when what needs them opens.
        if opened {
            v.extend(r.options.iter().map(|o| format!("options/{o}")));
        }
    }
    if i.lum_fast {
        v.retain(|n| !LUM_NODES.contains(&n.as_str()));
    }
    if i.full {
        v.extend(TIMING_SET.iter().map(|s| s.to_string()));
    }
    if shows(Page::Mpv) {
        if opened || i.tick.is_multiple_of(40) {
            // Versions are top-level and optional: only those this mpv has.
            for n in ONCE {
                if (*n != "libplacebo-version" && *n != "subrandr-version") || (i.has_list && has(n)) {
                    v.push(n.to_string());
                }
            }
        }
        // The options list.
        if second {
            v.extend(pages::all_options().into_iter().map(|o| format!("options/{o}")));
        }
        if i.perf_open && second && i.has_list && has("perf-info") {
            v.push("perf-info".into());
        }
        if i.bindings_due && i.has_list && has("input-bindings") {
            v.push("input-bindings".into());
        }
    }
    if i.option_defaults_due {
        v.extend(pages::all_options().into_iter().map(|o| format!("option-info/{o}/default-value")));
    }
    if shows(Page::Audio) && second && i.ao_volume_ok {
        v.extend(["ao-volume".into(), "ao-mute".into()]);
    }
    v.retain(|n| !redact::is_denied(n));
    v.sort();
    v.dedup();
    v
}

/// Whether `vo-passes` may be read now: only from an output of mpv's own, and only while something
/// shows it. (With the picture drawn into the program's window mpv would wait for the drawing.)
pub fn passes_allowed(native_mode: bool, current_vo: Option<&str>, shows_gpu: bool) -> bool {
    native_mode && matches!(current_vo, Some("gpu-next" | "gpu")) && shows_gpu
}

/// One batch of asynchronous reads.
#[derive(Debug)]
pub struct Batch {
    pub seq: u64,
    pub names: Vec<String>,
    pub got: Vec<bool>,
    pub pending: usize,
    pub started: Instant,
}

impl Batch {
    pub fn complete(&self) -> bool {
        self.pending == 0
    }
}

/// Batch bookkeeping: at most one in flight; abandoned after 1 s; late replies ignored by id.
#[derive(Default, Debug)]
pub struct Requests {
    pub seq: u64,
    pub batch: Option<Batch>,
}

impl Requests {
    /// Start a batch if none is in flight (or the one in flight is older than 1 s). Issues the
    /// reads; returns false when the tick is skipped.
    pub fn start(&mut self, mpv: &dyn MpvAsync, names: Vec<String>) -> bool {
        if let Some(b) = &self.batch
            && !b.complete() && b.started.elapsed() < Duration::from_secs(1)
        {
            return false;
        }
        self.seq += 1;
        let seq = self.seq;
        let mut got = vec![false; names.len()];
        let mut pending = 0;
        for (i, n) in names.iter().enumerate() {
            if mpv.get_async(req_id(seq, i), n) {
                pending += 1;
            } else {
                got[i] = true;
            }
        }
        self.batch = Some(Batch { seq, names, got, pending, started: Instant::now() });
        true
    }

    /// A reply arrived: the property name if it belongs to the current batch, and whether the
    /// batch just completed.
    pub fn reply(&mut self, id: u64) -> Option<(String, bool)> {
        if id >> 48 != TAG_REQ {
            return None;
        }
        let seq = (id >> 16) & 0xFF_FFFF;
        let idx = (id & 0xFFFF) as usize;
        let b = self.batch.as_mut()?;
        if (b.seq & 0xFF_FFFF) != seq || idx >= b.names.len() || b.got[idx] {
            return None;
        }
        b.got[idx] = true;
        b.pending -= 1;
        Some((b.names[idx].clone(), b.pending == 0))
    }

    pub fn clear(&mut self) {
        self.batch = None;
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell as Cell;

    use super::*;

    /// Writes down what it is asked.
    #[derive(Default)]
    pub struct Fake {
        pub gets: Cell<Vec<(u64, String)>>,
        pub observed: Cell<Vec<(u64, String)>>,
        pub unobserved: Cell<Vec<u64>>,
    }

    impl MpvAsync for Fake {
        fn get_async(&self, id: u64, name: &str) -> bool {
            self.gets.borrow_mut().push((id, name.to_string()));
            true
        }
        fn observe(&self, id: u64, name: &str) {
            self.observed.borrow_mut().push((id, name.to_string()));
        }
        fn unobserve(&self, id: u64) {
            self.unobserved.borrow_mut().push(id);
        }
        fn set_async(&self, _: &str, _: &str) {}
    }

    fn small(tick: u64) -> ScheduleInput {
        ScheduleInput { tick, first: tick == 0, has_list: true, ..Default::default() }
    }

    /// "All data" with `groups` open.
    fn all(groups: &[Page], tick: u64) -> ScheduleInput {
        ScheduleInput { view: View { expanded: true, tab: Tab::All, groups: groups.to_vec() }, ..small(tick) }
    }

    fn tab(tab: Tab, tick: u64) -> ScheduleInput {
        ScheduleInput { view: View { expanded: true, tab, groups: Vec::new() }, ..small(tick) }
    }

    fn has(names: &[String], name: &str) -> bool {
        names.iter().any(|n| n == name)
    }

    #[test]
    fn no_vo_passes_in_embedded_mode_whatever_shows() {
        for tick in 0..8 {
            let views = [small(tick), tab(Tab::Picture, tick), tab(Tab::Sound, tick), all(&Page::ALL, tick), ScheduleInput { full: true, ..small(tick) }];
            for v in views {
                let names = batch_names(&v);
                assert!(!has(&names, "vo-passes"), "{v:?}");
                assert!(!has(&names, "audio-device-list"), "{v:?}");
                // Options of the denylist are never read.
                assert!(!names.iter().any(|n| redact::is_denied(n)), "{v:?}");
            }
        }
        // vo-passes is a separate, native-only read.
        assert!(!passes_allowed(false, Some("gpu-next"), true));
        assert!(!passes_allowed(true, Some("libmpv"), true));
        assert!(!passes_allowed(true, None, true));
        assert!(passes_allowed(true, Some("gpu-next"), true));
        assert!(!passes_allowed(true, Some("gpu-next"), false));
    }

    #[test]
    fn ao_volume_only_in_the_audio_group() {
        for page in Page::ALL {
            let names = batch_names(&ScheduleInput { ao_volume_ok: true, ..all(&[page], 4) });
            assert_eq!(has(&names, "ao-volume"), page == Page::Audio, "{page:?}");
        }
        assert!(!has(&batch_names(&all(&[Page::Audio], 4)), "ao-volume"));
    }

    /// Closed groups cost nothing: "All data" with every group closed asks for what the summary
    /// asks for.
    #[test]
    fn closed_groups_are_not_read() {
        for tick in 0..8 {
            assert_eq!(batch_names(&all(&[], tick)), batch_names(&tab(Tab::Summary, tick)));
            assert_eq!(batch_names(&all(&[], tick)), batch_names(&small(tick)));
        }
        let closed = batch_names(&all(&[], 4));
        for (page, only) in [(Page::Video, "vf"), (Page::Audio, "af"), (Page::Timing, "estimated-display-fps"), (Page::Network, "file-size"), (Page::Mpv, "chapter-metadata")] {
            assert!(!has(&closed, only), "{only}");
            assert!(has(&batch_names(&all(&[page], 4)), only), "{only}");
        }
        // Between the seconds only a few values are read.
        assert!(batch_names(&small(5)).len() <= 5);
        // Options: once, when the view opens.
        assert!(has(&batch_names(&small(0)), "options/hwdec"));
        assert!(!batch_names(&small(4)).iter().any(|n| n.starts_with("options/")));
        let mut opened = all(&[Page::Graphics], 5);
        assert!(!has(&batch_names(&opened), "options/vo"));
        opened.view_first = true;
        assert!(has(&batch_names(&opened), "options/vo"));
    }

    #[test]
    fn lists_that_cost_are_read_only_where_they_show() {
        let i = ScheduleInput { perf_open: true, ..all(&[Page::Mpv], 4) };
        assert!(has(&batch_names(&i), "perf-info"));
        assert!(!has(&batch_names(&ScheduleInput { perf_open: true, ..all(&[Page::Video], 4) }), "perf-info"));
        assert!(!has(&batch_names(&all(&[Page::Mpv], 4)), "perf-info"));
    }

    #[test]
    fn one_batch_in_flight_and_late_replies_ignored() {
        let fake = Fake::default();
        let mut r = Requests::default();
        assert!(r.start(&fake, vec!["a".into(), "b".into()]));
        // Still in flight: the next tick is skipped.
        assert!(!r.start(&fake, vec!["c".into()]));
        let ids: Vec<u64> = fake.gets.borrow().iter().map(|g| g.0).collect();
        assert_eq!(r.reply(ids[0]), Some(("a".into(), false)));
        // A duplicate reply is ignored.
        assert_eq!(r.reply(ids[0]), None);
        assert_eq!(r.reply(ids[1]), Some(("b".into(), true)));
        // Complete: the next batch starts; replies of the old one are ignored by id.
        assert!(r.start(&fake, vec!["c".into()]));
        assert_eq!(r.reply(ids[1]), None);
        // An abandoned batch (older than 1 s) is replaced.
        r.batch.as_mut().unwrap().started -= Duration::from_millis(1100);
        assert!(r.start(&fake, vec!["d".into()]));
        let late = fake.gets.borrow()[2].0;
        assert_eq!(r.reply(late), None);
        // Other ids are not the panel's.
        assert_eq!(r.reply(5), None);
        assert!(!is_panel_id(5));
        assert!(is_panel_id(req_id(3, 2)));
        assert!(is_panel_id(obs_id(1)));
    }
}
