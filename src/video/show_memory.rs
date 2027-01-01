//! What the user chose for a show (KUR-118…KUR-122): audio, subtitles, the second line, speed,
//! subtitle offset and picture mode stay for its next episodes, in `shows.json`.
//!
//! Only what the user changes in the player is recorded, one value at a time; never a default, and
//! never a switch the engine makes. A value counts when it has stood for [`WAIT`], or when the
//! episode ends: of the tracks somebody tries, the last one stays.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaStream, MediaStreamType};
use media_rules::ids::{Key, show_key};
use media_rules::show::{Change, DelayTrack, Show, Shows, TrackChoice, TrackDesc, describe, prune};
use media_rules::store::JsonFile;
use media_rules::tracks::{OwnChoice, choose_subtitle, is_own};

use super::core::{Task, later};
use super::manager::{NowPlaying, PlaybackEvent};
use super::memories::Memories;
use super::world::World;
use crate::settings::Shared;

const WAIT: Duration = Duration::from_secs(20);
/// Shows that are kept.
const KEEP: usize = 300;

/// A choice that has not stood long enough yet.
struct Waiting {
    show: Key,
    name: String,
    change: Change,
    /// The track an offset was set for.
    on: Option<DelayTrack>,
    due: Instant,
}

impl Waiting {
    fn put(&self, s: &mut Show, now: u64) {
        apply(s, &self.name, self.change.clone(), self.on.clone(), now);
    }
}

fn apply(s: &mut Show, name: &str, change: Change, on: Option<DelayTrack>, now: u64) {
    if !name.is_empty() {
        s.name = name.to_owned();
    }
    s.apply(change, now);
    if let (Some(d), Some(on)) = (s.delay.as_mut(), on) {
        d.track = Some(on);
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The file, and what waits to be written to it.
pub struct Book {
    file: JsonFile<Shows>,
    waiting: Shared<Vec<Waiting>>,
}

impl Book {
    pub fn open(path: PathBuf) -> Self {
        Self { file: JsonFile::open(path), waiting: Shared::new(Vec::new()) }
    }

    /// With what still waits: it is what the user chose last.
    pub fn show(&self, key: &Key) -> Option<Show> {
        // (This first: what waits goes from here into the file.)
        let waiting = self.waiting.lock();
        let mut show = self.file.read(|f| f.shows.get(key).cloned());
        for w in waiting.iter().filter(|w| w.show == *key) {
            let s = show.get_or_insert_default();
            w.put(s, s.used);
        }
        show
    }

    pub fn record(&self, show: Key, name: &str, change: Change, on: Option<DelayTrack>, at: Instant) {
        let mut waiting = self.waiting.lock();
        let same = |w: &Waiting| w.show == show && std::mem::discriminant(&w.change) == std::mem::discriminant(&change);
        waiting.retain(|w| !same(w));
        waiting.push(Waiting { show, name: name.to_owned(), change, on, due: at + WAIT });
    }

    /// Writes what has stood long enough (without `at`: all). When to look again.
    pub fn settle(&self, at: Option<Instant>) -> Option<Instant> {
        // (Held until it is in the file: whoever asks meanwhile must find it in one of the two.)
        let mut waiting = self.waiting.lock();
        let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *waiting).into_iter().partition(|w| at.is_none_or(|at| w.due <= at));
        let next = rest.iter().map(|w| w.due).min();
        *waiting = rest;
        if !due.is_empty() {
            let now = unix_now();
            self.file.change(|f| {
                for w in &due {
                    w.put(f.shows.entry(w.show.clone()).or_default(), now);
                }
                prune(&mut f.shows, KEEP);
            });
        }
        next
    }

    /// An episode of it starts.
    fn used(&self, key: &Key) {
        if self.file.read(|f| f.shows.contains_key(key)) {
            self.file.change(|f| {
                if let Some(s) = f.shows.get_mut(key) {
                    s.used = unix_now();
                }
            });
        }
    }

    fn forget(&self, key: &Key) -> Option<Show> {
        let show = self.show(key);
        self.waiting.lock().retain(|w| w.show != *key);
        if show.is_some() {
            self.file.change(|f| f.shows.remove(key));
        }
        show
    }

    fn put_back(&self, key: Key, show: Show) {
        self.file.change(|f| {
            // (What was chosen since is newer.)
            f.shows.entry(key).or_insert(show);
        });
    }

    pub fn forget_all(&self) -> usize {
        self.waiting.lock().clear();
        self.file.change(|f| std::mem::take(&mut f.shows).len())
    }

    pub fn count(&self) -> usize {
        let waiting = self.waiting.lock();
        self.file.read(|f| {
            let new: std::collections::BTreeSet<&Key> = waiting.iter().map(|w| &w.show).filter(|k| !f.shows.contains_key(k)).collect();
            f.shows.len() + new.len()
        })
    }

    pub fn flush(&self) {
        self.settle(None);
        self.file.flush();
    }
}

/// The show of the episode that plays, as it applies to it. "Forget" does not change what plays.
struct Playing {
    item: Option<String>,
    show: Show,
}

/// What the player knows of the show while it plays.
#[derive(Default)]
pub struct Memory {
    playing: RefCell<Option<Playing>>,
    timer: Rc<RefCell<Option<Task>>>,
    /// The picture mode in use was chosen for a show.
    picture: Cell<bool>,
}

/// What happens in the player.
pub fn on_event(ctx: &World, ev: &PlaybackEvent) {
    match ev {
        PlaybackEvent::Started if !ctx.playback.started_by_stream_change() => {
            settle(ctx, None);
            if let Some(key) = ctx.playback.now_playing().and_then(|n| key(&ctx.kept, &n.item)) {
                ctx.kept.book().used(&key);
            }
            picture(ctx);
        }
        PlaybackEvent::Stopped { .. } => {
            settle(ctx, None);
            ctx.memory.playing.borrow_mut().take();
        }
        _ => {}
    }
}

fn settle(ctx: &World, at: Option<Instant>) {
    arm(&ctx.kept, &ctx.memory.timer, ctx.kept.book().settle(at));
}

/// Looks again when the next value has stood long enough.
fn arm(kept: &Memories, timer: &Rc<RefCell<Option<Task>>>, next: Option<Instant>) {
    let task = next.map(|next| {
        let left = next.saturating_duration_since(Instant::now()) + Duration::from_millis(50);
        let (k, t) = (kept.clone(), Rc::downgrade(timer));
        later(left, move || {
            if let Some(t) = t.upgrade() {
                // (This task is over: it is not to be stopped by the next one.)
                if let Some(this) = t.borrow_mut().take() {
                    this.let_go();
                }
                arm(&k, &t, k.book().settle(Some(Instant::now())));
            }
        })
    });
    timer.replace(task);
}

// -------------------------------------------------------------------------------- One show

/// None: this has no memory, or the user wants none.
fn key(kept: &Memories, item: &BaseItemDto) -> Option<Key> {
    let of_a_show = matches!(item.r#type, Some(BaseItemKind::Episode | BaseItemKind::Season | BaseItemKind::Series));
    if !of_a_show || !kept.settings().get_bool("video", "remember_per_show") {
        return None;
    }
    show_key(&kept.who()?, item)
}

/// The tracks that the user's options "remember" leave out go.
fn allowed(kept: &Memories, mut s: Show) -> Show {
    let (audio, subtitles) = remembers(kept);
    s.audio = s.audio.filter(|_| audio);
    s.subtitle = s.subtitle.filter(|_| subtitles);
    s.second = s.second.filter(|_| subtitles);
    s
}

fn remembers(kept: &Memories) -> (bool, bool) {
    let f = super::play_settings::switches(Some(&kept.session().configuration()));
    (f.remember_audio, f.remember_subtitles)
}

/// What is known for the show of an item.
pub fn load(kept: &Memories, item: &BaseItemDto) -> Option<Show> {
    let key = key(kept, item)?;
    kept.book().show(&key).map(|s| allowed(kept, s))
}

/// The user chose something for the show in the player.
pub fn record(ctx: &World, item: &BaseItemDto, change: Change) {
    record_on(ctx, item, change, None);
}

fn record_on(ctx: &World, item: &BaseItemDto, change: Change, on: Option<DelayTrack>) {
    let Some(key) = key(&ctx.kept, item) else { return };
    let (audio, subtitles) = remembers(&ctx.kept);
    match change {
        Change::Audio(_) if !audio => return,
        Change::Subtitle(_) | Change::Second(_) if !subtitles => return,
        _ => {}
    }
    // (First as it was: what plays may not have been asked for yet.)
    let _ = playing(ctx);
    if let Some(p) = ctx.memory.playing.borrow_mut().as_mut().filter(|p| p.item == item.id) {
        apply(&mut p.show, "", change.clone(), on.clone(), 0);
    }
    let name = if item.r#type == Some(BaseItemKind::Series) { &item.name } else { &item.series_name };
    ctx.kept.book().record(key, name.as_deref().unwrap_or_default(), change, on, Instant::now());
    settle(ctx, Some(Instant::now()));
}

/// What was forgotten, for [`put_back`].
pub fn forget(ctx: &World, item: &BaseItemDto) -> Option<Show> {
    ctx.kept.book().forget(&key(&ctx.kept, item)?)
}

pub fn put_back(ctx: &World, item: &BaseItemDto, show: Show) {
    if let Some(key) = key(&ctx.kept, item) {
        ctx.kept.book().put_back(key, show);
    }
}

// ----------------------------------------------------------------------------- What plays

/// The show of what plays, as it was at the start, with what was chosen since.
pub fn playing(ctx: &World) -> Option<Show> {
    let n = here(ctx)?;
    key(&ctx.kept, &n.item)?;
    if ctx.memory.playing.borrow().as_ref().is_none_or(|p| p.item != n.item.id) {
        let show = load(&ctx.kept, &n.item).unwrap_or_default();
        *ctx.memory.playing.borrow_mut() = Some(Playing { item: n.item.id.clone(), show });
    }
    ctx.memory.playing.borrow().as_ref().map(|p| p.show.clone())
}

/// The video that plays. (Play On, stage 4: always on this device.)
fn here(ctx: &World) -> Option<NowPlaying> {
    ctx.playback.now_playing().filter(|n| n.is_video())
}

/// The speed an item starts with. (SyncPlay, stage 4: no group sets its own.)
pub fn speed(ctx: &World, item: &BaseItemDto) -> Option<f64> {
    let same = ctx.memory.playing.borrow().as_ref().filter(|p| item.id.is_some() && p.item == item.id).map(|p| p.show.speed);
    match same {
        Some(speed) => speed.filter(|_| key(&ctx.kept, item).is_some()),
        None => load(&ctx.kept, item)?.speed,
    }
}

/// A track as it is remembered.
fn choice(index: i32, streams: &[MediaStream]) -> Option<TrackChoice> {
    if index < 0 {
        return Some(TrackChoice::Off);
    }
    let s = streams.iter().find(|s| s.index == Some(index))?;
    let d = describe(s, streams);
    Some(if is_own(index) { TrackChoice::Added { lang: d.lang } } else { TrackChoice::Track(d) })
}

fn track(ctx: &World, index: i32, change: fn(TrackChoice) -> Change) {
    let Some(n) = here(ctx) else { return };
    if let Some(c) = choice(index, n.source.media_streams.as_deref().unwrap_or_default()) {
        record(ctx, &n.item, change(c));
    }
}

pub fn audio_chosen(ctx: &World, index: i32) {
    track(ctx, index, Change::Audio);
}

pub fn subtitle_chosen(ctx: &World, index: i32) {
    track(ctx, index, Change::Subtitle);
}

/// The second line. Another main track takes it away: also for the show, if it had one.
pub fn second_chosen(ctx: &World, index: i32, by_main: bool) {
    if !by_main || playing(ctx).is_some_and(|s| matches!(s.second, Some(TrackChoice::Track(_) | TrackChoice::Added { .. }))) {
        track(ctx, index, Change::Second);
        if let Some(n) = here(ctx) {
            super::own_subtitles::second_chosen(ctx, &n.item, index);
        }
    }
}

/// The second line of the show in what plays. -1: none, by the user.
pub fn second(ctx: &World) -> Option<i32> {
    let n = here(ctx)?;
    let streams = n.source.media_streams.unwrap_or_default();
    second_in(&playing(ctx)?.second?, super::own_subtitles::second(ctx, &n.item), n.subtitle_index, &streams)
}

/// `own`: the added file the item had there.
fn second_in(second: &TrackChoice, own: Option<i32>, main: Option<i32>, streams: &[MediaStream]) -> Option<i32> {
    let own = own.filter(|_| matches!(second, TrackChoice::Added { .. })).map_or(OwnChoice::None, OwnChoice::On);
    choose_subtitle(None, own, Some(second), None, streams).index.filter(|i| Some(*i) != main || *i < 0)
}

/// The speed. True: the show keeps it. Else it belongs to all videos.
pub fn speed_chosen(ctx: &World, rate: f64) -> bool {
    keep(ctx, Change::Speed(rate))
}

/// The same for the picture mode.
pub fn picture_chosen(ctx: &World, mode: &str) -> bool {
    let kept = keep(ctx, Change::Picture(mode.to_owned()));
    if kept {
        set_picture(ctx, mode);
    }
    kept
}

/// And for the readings over kanji.
pub fn furigana_chosen(ctx: &World, which: &str) -> bool {
    keep(ctx, Change::Furigana(which.to_owned()))
}

/// And for the delay of the sound, in ms. Nobody else keeps it: without a show it ends with the item.
pub fn audio_delay_chosen(ctx: &World, ms: i32) -> bool {
    keep(ctx, Change::AudioDelay(ms))
}

fn keep(ctx: &World, change: Change) -> bool {
    let Some(n) = here(ctx).filter(|n| key(&ctx.kept, &n.item).is_some()) else { return false };
    record(ctx, &n.item, change);
    true
}

fn set_picture(ctx: &World, mode: &str) {
    ctx.memory.picture.set(true);
    let s = ctx.settings.clone();
    ctx.core.set_aspect_override(&move |sec, key| s.get(sec, key), Some(mode.to_owned()));
}

/// The picture mode of what starts. That of another show ends.
fn picture(ctx: &World) {
    if let Some(mode) = playing(ctx).and_then(|s| s.picture) {
        set_picture(ctx, &mode);
    } else if ctx.memory.picture.replace(false) {
        let s = ctx.settings.clone();
        ctx.core.clear_aspect_override(&move |sec, key| s.get(sec, key));
    }
}

/// The user moved the subtitles.
pub fn offset_set(ctx: &World, secs: f64) {
    if !ctx.settings.get_bool(super::subtitle_offset::SECTION, "remember_offset") {
        return;
    }
    let Some(n) = here(ctx) else { return };
    let streams = n.source.media_streams.as_deref().unwrap_or_default();
    // An added file is matched by itself.
    let s = n.subtitle_index.filter(|i| !is_own(*i)).and_then(|i| streams.iter().find(|s| s.index == Some(i)));
    if let Some(s) = s.filter(|s| s.r#type == Some(MediaStreamType::Subtitle)) {
        record_on(ctx, &n.item, Change::Delay(secs), Some((&describe(s, streams)).into()));
    }
}

/// [`offset`] for an item that does not play yet: what its start will use.
pub fn offset_at_start(ctx: &World, item: &BaseItemDto, source: &jellyfin_api::models::MediaSourceInfo, index: i32) -> Option<f64> {
    let s = source.media_streams.iter().flatten().find(|s| s.index == Some(index) && s.r#type == Some(MediaStreamType::Subtitle))?;
    load(&ctx.kept, item)?.delay_for(s)
}

/// The offset of the show for a track of what plays that has none of its own.
pub fn offset(ctx: &World, n: &NowPlaying, index: i32) -> Option<f64> {
    let s = n.source.media_streams.iter().flatten().find(|s| s.index == Some(index) && s.r#type == Some(MediaStreamType::Subtitle))?;
    playing(ctx)?.delay_for(s)
}

// ------------------------------------------------------------------------------- "This show"

/// The rows of the menu, for reading. `picture`: the name of a mode. (English comes with stage 3.)
pub fn rows(s: &Show, tr: &dyn Fn(&str) -> String, picture: &dyn Fn(&str) -> String) -> Vec<String> {
    let row = |key: &str, value: String| tr(key).replace("{0}", &value);
    let language = |lang: &str| if lang.is_empty() { tr("Unknown") } else { super::language::name(lang) };
    let track = |c: &TrackChoice| match c {
        TrackChoice::Off => tr("Off"),
        TrackChoice::Added { lang } => format!("{}, {}", language(lang), tr("ShowAddedFile")),
        TrackChoice::Track(d) => track_text(d, language(&d.lang), tr),
    };
    let mut v = Vec::new();
    v.extend(s.audio.as_ref().map(|c| row("ShowAudio", track(c))));
    v.extend(s.subtitle.as_ref().map(|c| row("ShowSubtitles", track(c))));
    v.extend(s.second.as_ref().map(|c| row("ShowSecond", track(c))));
    v.extend(s.furigana.as_deref().and_then(furigana_name).map(|k| row("FuriganaChip", tr(k))));
    v.extend(s.speed.map(|r| row("ShowSpeed", format!("{r}x"))));
    v.extend(s.delay.as_ref().map(|d| row("ShowOffset", super::subtitle_offset::text(d.ms as f64 / 1000.0))));
    let filled = |key: &str, args: &[&str]| args.first().map_or_else(|| tr(key), |a| tr(key).replace("{0}", a));
    v.extend(s.audio_delay.map(|ms| super::audio_delay::told(ms, &filled)));
    v.extend(s.picture.as_ref().map(|m| row("ShowPicture", picture(m))));
    v
}

/// The text key of a choice. (None: it comes later.)
pub fn furigana_name(which: &str) -> Option<&'static str> {
    [("all", "FuriganaAll"), ("hover", "FuriganaOnHover"), ("off", "Off")].into_iter().find(|(id, _)| *id == which).map(|(_, key)| key)
}

fn track_text(d: &TrackDesc, language: String, tr: &dyn Fn(&str) -> String) -> String {
    let mut parts = vec![language];
    if matches!(d.codec.as_str(), "ass" | "ssa") {
        parts.push(tr("ShowStyled"));
    }
    if d.forced {
        parts.push(tr("ShowForced"));
    }
    if d.sdh {
        parts.push("SDH".into());
    }
    parts.join(", ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use media_rules::ids::Who;

    pub fn episode(series: &str, n: i32) -> BaseItemDto {
        BaseItemDto {
            id: Some(format!("{series}{n:02}")),
            series_id: Some(series.into()),
            series_name: Some(format!("Show {series}")),
            index_number: Some(n),
            r#type: Some(BaseItemKind::Episode),
            ..Default::default()
        }
    }

    pub fn key_of(item: &BaseItemDto) -> Key {
        show_key(&Who { server: "5E".into(), user: "0A".into() }, item).unwrap()
    }

    pub struct File(pub PathBuf);

    impl File {
        pub fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("essefin-shows-{name}-{}.json", std::process::id()));
            let _ = std::fs::remove_file(&p);
            Self(p)
        }
        fn open(&self) -> Book {
            Book::open(self.0.clone())
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn sub(index: i32, lang: &str, title: &str) -> MediaStream {
        MediaStream { index: Some(index), r#type: Some(MediaStreamType::Subtitle), language: Some(lang.into()), title: Some(title.into()), codec: Some("ass".into()), ..Default::default() }
    }

    #[test]
    fn a_choice_counts_after_twenty_seconds() {
        let f = File::new("wait");
        let (b, k, t) = (f.open(), key_of(&episode("a1", 1)), Instant::now());
        let after = |s: u64| Some(t + Duration::from_secs(s));
        let stored = |b: &Book| b.file.read(|f| f.shows.get(&k).cloned());
        b.record(k.clone(), "Show", Change::Subtitle(TrackChoice::Off), None, t);
        assert_eq!(b.settle(after(19)), after(20));
        assert_eq!(stored(&b), None);
        assert_eq!(b.show(&k).unwrap().subtitle, Some(TrackChoice::Off), "it holds already");
        // On again before that: only the last one counts, from then on.
        let s = [sub(3, "jpn", "")];
        b.record(k.clone(), "Show", Change::Subtitle(choice(3, &s).unwrap()), None, after(10).unwrap());
        b.record(k.clone(), "Show", Change::Speed(1.5), None, after(11).unwrap());
        assert_eq!(b.settle(after(21)), after(30));
        assert_eq!(b.settle(after(30)), after(31));
        let show = stored(&b).unwrap();
        assert!(matches!(&show.subtitle, Some(TrackChoice::Track(d)) if d.lang == "jpn"));
        assert_eq!((show.speed, show.name.as_str()), (None, "Show"));
        // The end of the episode.
        assert_eq!(b.settle(None), None);
        assert_eq!(stored(&b).unwrap().speed, Some(1.5));
    }

    #[test]
    fn it_is_there_after_a_restart_and_can_be_forgotten() {
        let f = File::new("restart");
        let (a, b) = (key_of(&episode("a1", 1)), key_of(&episode("b2", 1)));
        let book = f.open();
        book.record(a.clone(), "A", Change::Speed(1.5), None, Instant::now());
        book.record(b.clone(), "B", Change::Picture("zoom".into()), None, Instant::now());
        book.flush();
        drop(book);
        let book = f.open();
        assert_eq!(book.count(), 2);
        assert_eq!(book.show(&key_of(&episode("a1", 9))).unwrap().speed, Some(1.5), "of the show, not of the episode");
        // What waits goes too, and comes back with Undo.
        book.record(a.clone(), "A", Change::Furigana("off".into()), None, Instant::now());
        let was = book.forget(&a).unwrap();
        assert_eq!((was.speed, was.furigana.as_deref()), (Some(1.5), Some("off")));
        book.settle(None);
        assert_eq!((book.show(&a), book.forget(&a)), (None, None));
        book.put_back(a.clone(), was.clone());
        assert_eq!(book.show(&a), Some(was));
        assert_eq!((book.forget_all(), book.count()), (2, 0));
    }

    #[test]
    fn the_show_not_used_for_longest_goes_first() {
        let f = File::new("many");
        let book = f.open();
        book.file.change(|f| {
            for n in 0..KEEP as u64 {
                f.shows.insert(key_of(&episode(&format!("{:x}", n + 1), 1)), Show { used: 1000 + n, speed: Some(1.0), ..Default::default() });
            }
        });
        // An episode of the oldest one starts.
        book.used(&key_of(&episode("1", 1)));
        let new = key_of(&episode("ffff", 1));
        book.record(new.clone(), "New", Change::Speed(2.0), None, Instant::now());
        book.settle(None);
        assert_eq!(book.count(), KEEP);
        assert!(book.show(&new).is_some() && book.show(&key_of(&episode("1", 2))).is_some());
        assert!(book.show(&key_of(&episode("2", 2))).is_none());
        book.used(&key_of(&episode("2", 2)));
        assert_eq!(book.count(), KEEP, "a start writes nothing down for a show without a choice");
    }

    #[test]
    fn a_broken_record_is_left_out() {
        let f = File::new("broken");
        let (a, b) = (key_of(&episode("a1", 1)), key_of(&episode("b2", 1)));
        std::fs::write(&f.0, format!(r#"{{"v":1,"shows":{{"{a}":{{"speed":"fast"}},"{b}":{{"speed":1.25}}}}}}"#)).unwrap();
        let book = f.open();
        assert_eq!((book.show(&a), book.show(&b).unwrap().speed), (None, Some(1.25)));
    }

    #[test]
    fn an_offset_belongs_to_the_track_that_was_on() {
        let f = File::new("offset");
        let (book, k) = (f.open(), key_of(&episode("a1", 1)));
        let s = [sub(3, "jpn", "NHK"), sub(4, "eng", "")];
        // The server's default was on: no track is remembered.
        let on = |i: usize| Some((&describe(&s[i], &s)).into());
        book.record(k.clone(), "", Change::Delay(-0.3), on(0), Instant::now());
        let show = book.show(&k).unwrap();
        assert_eq!((show.delay_for(&s[0]), show.delay_for(&s[1])), (Some(-0.3), None));
        assert_eq!(show.delay_for(&sub(7, "jpn", "Other")), None);
        assert_eq!(show.delay_for(&MediaStream { index: Some(media_rules::tracks::OWN_BASE + 1), ..s[0].clone() }), None, "an added file");
        // Another track is remembered than the one that is on.
        book.record(k.clone(), "", Change::Subtitle(choice(3, &s).unwrap()), None, Instant::now());
        book.record(k.clone(), "", Change::Delay(1.0), on(1), Instant::now());
        assert_eq!(book.show(&k).unwrap().delay_for(&s[1]), Some(1.0));
        book.record(k.clone(), "", Change::Delay(0.0), on(1), Instant::now());
        assert_eq!(book.show(&k).unwrap().delay, None);
    }

    #[test]
    fn english_under_the_line_takes_the_place_of_a_second_track() {
        let f = File::new("second");
        let (book, k) = (f.open(), key_of(&episode("a1", 1)));
        let s = [sub(3, "jpn", ""), sub(4, "eng", ""), sub(5, "fre", "")];
        book.record(k.clone(), "", Change::Second(choice(5, &s).unwrap()), None, Instant::now());
        let second = book.show(&k).unwrap().second.unwrap();
        assert_eq!(second_in(&second, None, Some(3), &s), Some(5));
        assert_eq!(second_in(&second, None, Some(5), &s), None, "it is the main track there");
        assert_eq!(second_in(&second, None, Some(3), &s[..2]), None, "not in this episode");
        assert_eq!(second_in(&TrackChoice::Off, None, Some(-1), &s), Some(-1));
        // An added file comes before a track of the same language.
        let added = media_rules::tracks::OWN_BASE + 7;
        let own = [s[0].clone(), s[1].clone(), sub(added, "eng", "")];
        let eng = TrackChoice::Added { lang: "eng".into() };
        assert_eq!(second_in(&eng, Some(added), Some(3), &own), Some(added));
        assert_eq!(second_in(&eng, None, Some(3), &own[..2]), Some(4), "another episode");
        assert_eq!(second_in(&second, Some(added), Some(3), &s), Some(5), "the show has another one now");
        book.record(k.clone(), "", Change::English(Some("under".into())), None, Instant::now());
        let show = book.show(&k).unwrap();
        assert_eq!((show.second, show.english.as_deref()), (None, Some("under")));
    }

    #[test]
    fn what_the_menu_says() {
        let en = |k: &str| crate::text::english(k);
        let s = [sub(3, "jpn", "")];
        let mut show = Show::default();
        for c in [
            Change::Audio(TrackChoice::Track(TrackDesc { lang: "jpn".into(), ..Default::default() })),
            Change::Subtitle(choice(3, &s).unwrap()),
            Change::Furigana("hover".into()),
            Change::Speed(1.1),
            Change::Delay(-0.3),
            Change::AudioDelay(-150),
            Change::Picture("zoom".into()),
            Change::English(Some("under".into())),
        ] {
            show.apply(c, 0);
        }
        let rows = rows(&show, &en, &|m| format!("<{m}>"));
        #[rustfmt::skip]
        assert_eq!(rows, ["Audio: Japanese", "Subtitles: Japanese, styled", "Furigana: On hover", "Speed: 1.1x", "Subtitle timing: -0.3 s", "Audio delay: 150 ms earlier", "Picture: <zoom>"]);
        let show = Show { subtitle: Some(TrackChoice::Added { lang: "jpn".into() }), second: Some(TrackChoice::Off), english: Some("off".into()), ..Default::default() };
        assert_eq!(super::rows(&show, &en, &|m| m.into()), ["Subtitles: Japanese, added file", "Second subtitles: Off"]);
    }
}
