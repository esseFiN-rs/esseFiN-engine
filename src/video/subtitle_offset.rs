//! How far the subtitles are moved: an offset belongs to a track, not to the item. Every change
//! goes through here.
//!
//! What the user sets is kept for the track as long as the item plays, and with "Remember subtitle
//! offset" also on the disk. A stream that starts again keeps what is in effect.
//!
//! The match (`subtitle_match`) finds the offset by itself. The user's hand wins over a running one.

use std::cell::RefCell;
use std::collections::HashMap;

use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, MediaStreamType};
use media_rules::ids::{StreamKey, item_key, offset_key};

use super::own_subtitles as own;
use super::world::World;

/// The section of the setting "Remember subtitle offset".
pub const SECTION: &str = "japanese";
/// Below this, two offsets are the same.
const SAME: f64 = 0.0005;

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < SAME
}

/// The offset a track starts with. `remembered`: it comes from an earlier play.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Begin {
    secs: f64,
    remembered: bool,
}

/// The offsets of the item that plays.
#[derive(Default)]
struct Offsets {
    /// The item of the last `Started`. Before it, the player still has the offset of the one
    /// before.
    item: Option<String>,
    begun: bool,
    /// The track whose offset is in effect.
    track: Option<i32>,
    /// What the app set last. Another value in mpv: somebody else changed it.
    set: f64,
    of: HashMap<i32, f64>,
}

impl Offsets {
    fn start(&mut self, item: Option<String>) {
        *self = Self { item, begun: true, ..Default::default() };
    }

    fn knows(&self, item: Option<&str>) -> bool {
        self.begun && self.item.as_deref() == item
    }

    /// `index` is the item's subtitle track now. The offset to set, when it is another one: its own,
    /// else that of the show.
    fn track(
        &mut self,
        item: Option<&str>,
        index: i32,
        stored: impl FnOnce() -> Option<f64>,
        show: impl FnOnce() -> Option<f64>,
    ) -> Option<Begin> {
        if !self.knows(item) || self.track == Some(index) {
            return None;
        }
        self.track = Some(index);
        if index < 0 {
            return None;
        }
        let begin = match self.of.get(&index) {
            Some(&secs) => Begin { secs, remembered: false },
            None => {
                let secs = stored().or_else(show);
                Begin { secs: secs.unwrap_or(0.0), remembered: secs.is_some() }
            }
        };
        self.of.insert(index, begin.secs);
        self.set = begin.secs;
        Some(begin)
    }

    /// The user set it. The track it belongs to.
    fn user(&mut self, secs: f64) -> Option<i32> {
        self.set = secs;
        let index = self.track.filter(|i| *i >= 0)?;
        self.of.insert(index, secs);
        Some(index)
    }

    /// The match sets it for a track of the item. True when that track is on.
    fn app(&mut self, item: Option<&str>, index: i32, secs: f64) -> bool {
        if !self.knows(item) {
            return false;
        }
        self.of.insert(index, secs);
        let on = self.track == Some(index);
        if on {
            self.set = secs;
        }
        on
    }

    /// mpv reports `now`. True when it was not set through here.
    fn is_from_outside(&self, item: Option<&str>, now: f64) -> bool {
        self.knows(item) && self.track.is_some() && !same(now, self.set)
    }
}

/// The offsets of what plays.
#[derive(Default)]
pub struct Playing(RefCell<Offsets>);

impl Playing {
    fn with<R>(&self, f: impl FnOnce(&mut Offsets) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

/// Kept from one play to the next.
pub(super) fn remembers(ctx: &World) -> bool {
    ctx.settings.get_bool(SECTION, "remember_offset")
}

pub(super) fn disk_key(ctx: &World, item: &BaseItemDto, source: &MediaSourceInfo, index: i32) -> Option<String> {
    let item = item_key(&ctx.who()?, item)?;
    let stream = if own::is_own(index) {
        StreamKey::Own((index - own::BASE) as u32)
    } else {
        let s = source.media_streams.iter().flatten().find(|s| s.index == Some(index) && s.r#type == Some(MediaStreamType::Subtitle))?;
        StreamKey::Server { index, lang: s.language.clone().unwrap_or_default() }
    };
    Some(offset_key(&item, source.id.as_deref().unwrap_or_default(), &stream))
}

/// How far a track is moved: as it plays, else what is remembered for it.
pub fn offset_of(ctx: &World, item: &BaseItemDto, source: &MediaSourceInfo, index: i32) -> f64 {
    if let Some(n) = ctx.playback.now_playing().filter(|n| n.item.id == item.id && n.source.id == source.id) {
        if n.subtitle_index == Some(index) {
            return ctx.core.subtitle_delay_secs();
        }
        if let Some(secs) = ctx.offsets.with(|s| if s.knows(item.id.as_deref()) { s.of.get(&index).copied() } else { None }) {
            return secs;
        }
    }
    disk_key(ctx, item, source, index).filter(|_| remembers(ctx)).and_then(|k| own::offset(ctx, &k)).unwrap_or(0.0)
}

/// The offset the player will give a track when the item starts, in the version `source_id` (none:
/// the first). In the same order as [`track_changed`].
pub fn at_start(ctx: &World, item: &BaseItemDto, source_id: Option<&str>, index: i32) -> f64 {
    let sources = item.media_sources.as_deref().unwrap_or_default();
    let Some(source) = sources.iter().find(|s| source_id.is_some() && s.id.as_deref() == source_id).or(sources.first()) else { return 0.0 };
    if !remembers(ctx) {
        return 0.0;
    }
    let mut start = Offsets::default();
    start.start(item.id.clone());
    start
        .track(
            item.id.as_deref(),
            index,
            || disk_key(ctx, item, source, index).and_then(|k| own::offset(ctx, &k)),
            || super::show_memory::offset_at_start(ctx, item, source, index),
        )
        .map_or(0.0, |b| b.secs)
}

/// An item started, not the same one with another stream.
pub fn started(ctx: &World) {
    ctx.matching.new_item();
    ctx.offsets.with(|s| s.start(ctx.playback.now_playing().and_then(|n| n.item.id)));
    ctx.core.set_subtitle_delay_ms(0.0);
    track_changed(ctx);
}

/// Another subtitle track may be on: its own offset takes effect.
pub fn track_changed(ctx: &World) {
    let Some(n) = ctx.playback.now_playing().filter(|n| n.is_video()) else { return };
    let index = n.subtitle_index.unwrap_or(-1);
    ctx.matching.track_is(index);
    let kept = remembers(ctx);
    let stored = || disk_key(ctx, &n.item, &n.source, index).filter(|_| kept).and_then(|k| own::offset(ctx, &k));
    let show = || kept.then(|| super::show_memory::offset(ctx, &n, index)).flatten();
    let Some(b) = ctx.offsets.with(|s| s.track(n.item.id.as_deref(), index, stored, show)) else { return };
    if !same(ctx.core.subtitle_delay_secs(), b.secs) {
        ctx.core.set_subtitle_delay_ms(b.secs * 1000.0);
    }
    if b.remembered && !same(b.secs, 0.0) {
        ctx.say(format!("{} {}", ctx.texts.tr("SubTiming"), text(b.secs)));
    }
}

/// "+2.4 s" (later), "-0.15 s" (earlier), "0 s".
pub fn text(secs: f64) -> String {
    let hundredths = (secs * 100.0).round() as i64;
    if hundredths == 0 {
        return "0 s".into();
    }
    let number = format!("{:+.2}", hundredths as f64 / 100.0);
    format!("{} s", number.trim_end_matches('0').trim_end_matches('.'))
}

/// Moves the subtitles: later with a positive number.
pub fn nudge(ctx: &World, secs: f64) {
    set(ctx, ctx.core.subtitle_delay_secs() + secs);
}

/// Back to the file's own times.
pub fn reset(ctx: &World) {
    if let Some((n, index)) = ctx.playback.now_playing().and_then(|n| n.subtitle_index.map(|i| (n, i))) {
        rewrite(ctx, &n.item, &n.source, index, None);
    }
    set(ctx, 0.0);
}

/// The user's offset for the track that is on.
pub fn set(ctx: &World, secs: f64) {
    if !secs.is_finite() {
        return;
    }
    let secs = (secs * 1000.0).round() / 1000.0;
    track_changed(ctx);
    ctx.core.set_subtitle_delay_ms(secs * 1000.0);
    by_user(ctx, secs);
}

/// The offset is there again the next time.
pub(super) fn keep(ctx: &World, item: &BaseItemDto, source: &MediaSourceInfo, index: i32, secs: f64) {
    if remembers(ctx)
        && let Some(key) = disk_key(ctx, item, source, index)
    {
        // (A zero is written down only for a file of another version.)
        let zero = same(secs, 0.0) && !own::of_another_version(ctx, item, source.id.as_deref(), index);
        own::set_offset(ctx, &key, (!zero).then_some(secs));
    }
}

fn by_user(ctx: &World, secs: f64) {
    ctx.matching.by_hand();
    let index = ctx.offsets.with(|s| s.user(secs));
    if let Some((n, index)) = ctx.playback.now_playing().zip(index) {
        keep(ctx, &n.item, &n.source, index, secs);
    }
    super::show_memory::offset_set(ctx, secs);
}

/// `sub-delay` changed: by an option of the user's, perhaps.
pub fn on_delay(ctx: &World) {
    // (The event may be an old one: what counts is the value now.)
    let now = ctx.core.subtitle_delay_secs();
    let item = ctx.playback.now_playing().and_then(|n| n.item.id);
    if ctx.offsets.with(|s| s.is_from_outside(item.as_deref(), now)) {
        by_user(ctx, now);
    }
}

// --------------------------------------------------------------------------------- For the match

/// The track was moved while this item plays.
pub(super) fn is_moved(ctx: &World, index: i32) -> bool {
    ctx.offsets.with(|s| s.of.get(&index).is_some_and(|o| !same(*o, 0.0)))
}

/// The offset of a track of the item, in the player at once if it is on.
pub(super) fn in_effect(ctx: &World, item: &BaseItemDto, index: i32, secs: f64) {
    if ctx.offsets.with(|s| s.app(item.id.as_deref(), index, secs)) {
        ctx.core.set_subtitle_delay_ms(secs * 1000.0);
    }
}

/// An added file gets corrected times (`text`) or its own again. False: not written.
pub(super) fn rewrite(ctx: &World, item: &BaseItemDto, source: &MediaSourceInfo, index: i32, text: Option<&str>) -> bool {
    if !own::is_own(index) {
        return true;
    }
    // First back to the file itself: a new copy has the name of the old one, and the player knows
    // a file by its name.
    let version = source.id.as_deref();
    let now = own::fit(ctx, item, version, index);
    if now.as_deref() == text {
        return true;
    }
    if now.is_some() {
        own::set_fit(ctx, item, version, index, None);
        reload(ctx, item, index);
    }
    let Some(text) = text else { return true };
    let written = own::set_fit(ctx, item, version, index, Some(text));
    reload(ctx, item, index);
    written
}

/// The player takes the file that the track has now.
fn reload(ctx: &World, item: &BaseItemDto, index: i32) {
    let Some(n) = ctx.playback.now_playing().filter(|n| n.item.id == item.id) else { return };
    let Some(new) = own::streams(&ctx.kept, item, n.source.id.as_deref()).into_iter().find(|s| s.index == Some(index)) else { return };
    ctx.playback.swap_stream(new, ctx.second_line() == Some(index));
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Option<&str> = Some("a");

    fn started(item: &str) -> Offsets {
        let mut o = Offsets::default();
        o.start(Some(item.into()));
        o
    }

    fn none() -> Option<f64> {
        None
    }

    fn begins(secs: f64, remembered: bool) -> Option<Begin> {
        Some(Begin { secs, remembered })
    }

    #[test]
    fn every_track_has_its_own() {
        let mut o = started("a");
        assert_eq!(o.track(A, 3, none, none), begins(0.0, false));
        assert_eq!(o.user(1.5), Some(3));
        assert_eq!(o.track(A, 4, || Some(-0.2), none), begins(-0.2, true));
        assert_eq!(o.track(A, 3, || panic!("known from this play"), none), begins(1.5, false));
        assert_eq!(o.track(A, 3, none, none), None, "nothing changed");
    }

    #[test]
    fn a_new_item_starts_from_what_is_stored() {
        let mut o = started("a");
        o.track(A, 3, none, none);
        o.user(1.5);
        assert_eq!(o.track(Some("b"), 3, none, none), None, "the player has not started it yet");
        assert!(!o.is_from_outside(Some("b"), 0.0), "the reset between two items is nobody's wish");
        o.start(Some("b".into()));
        assert_eq!(o.track(Some("b"), 3, none, none), begins(0.0, false));
        assert_eq!(o.track(Some("b"), 4, || Some(0.7), none), begins(0.7, true));
    }

    /// Another quality: the same item and track, with the offset still in the player.
    #[test]
    fn a_restarted_stream_keeps_it() {
        let mut o = started("a");
        o.track(A, 3, none, none);
        o.user(1.5);
        assert_eq!(o.track(A, 3, none, none), None);
        assert!(!o.is_from_outside(A, 1.5));
    }

    #[test]
    fn off_and_on_again() {
        let mut o = started("a");
        o.track(A, 3, none, none);
        o.user(1.5);
        assert_eq!(o.track(A, -1, none, none), None);
        assert_eq!(o.user(2.0), None, "no track to keep it for");
        assert_eq!(o.track(A, 3, none, none), begins(1.5, false));
    }

    #[test]
    fn the_offset_of_the_show_comes_last() {
        let show = || Some(-0.3);
        let mut o = started("a");
        assert_eq!(o.track(A, 3, none, show), begins(-0.3, true));
        assert_eq!(o.track(A, 4, || Some(0.0), show), begins(0.0, true), "the episode has its own");
        assert_eq!(o.track(A, 3, none, || panic!("known from this play")), begins(-0.3, false));
    }

    #[test]
    fn changes_by_mpv_are_the_users() {
        let mut o = Offsets::default();
        assert!(!o.is_from_outside(None, 0.3), "nothing plays");
        o.start(Some("a".into()));
        assert!(!o.is_from_outside(A, 0.3), "no track yet");
        o.track(A, 3, none, none);
        assert!(o.is_from_outside(A, 0.1));
        o.user(0.1);
        assert!(!o.is_from_outside(A, 0.1));
    }

    /// The match moves a track: not by hand, and also one that is not on any more.
    #[test]
    fn a_match_is_not_the_users_hand() {
        let mut o = started("a");
        o.track(A, 3, none, none);
        assert!(o.app(A, 3, 2.4));
        assert!(!o.is_from_outside(A, 2.4));
        assert!(!o.app(A, 4, -1.0), "another track is on");
        assert!(!o.app(Some("b"), 3, 9.0), "another video plays");
        assert_eq!(o.track(A, 4, none, none), begins(-1.0, false));
        assert_eq!(o.track(A, 3, none, none), begins(2.4, false));
    }

    #[test]
    fn how_it_is_written() {
        assert_eq!([0.0, 2.4, -0.15, 2.0, 0.004, -0.0].map(text), ["0 s", "+2.4 s", "-0.15 s", "+2 s", "0 s", "0 s"]);
        assert_eq!(text(10.0), "+10 s");
    }
}
