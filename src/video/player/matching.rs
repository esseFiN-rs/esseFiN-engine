//! Matches the times of a subtitle file with the video while that plays: asks for the texts, listens
//! beside the player when it has enough in store, and does what `video::subtitle_match` decides.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, MediaStream};
use subtitle_files::align::{ENOUGH_LINES, Heard, Outcome, Span, by_all, by_pieces, from_lines, pieces};
use subtitle_files::lines::spoken;
use subtitle_files::names::Kind;
use subtitle_files::retime::retime;
use tokio::sync::oneshot;

use super::desk::Desk;
use super::finder;
use super::rules;
use super::snapshot::{PlayerEvent, Row, Timing};
use super::tracks;
use crate::text::format_positional;
use crate::video::core::PlaybackState;
use crate::video::listen::{HearError, Progress, Source, hear};
use crate::video::manager::NowPlaying;
use crate::video::own_subtitles::{self as own, Added, From};
use crate::video::subtitle_match::{Act, Against, NOTICED, SMALL, Why, act, amount, file_of, is_calm, is_text, limits, moved, reference, stream_of, text_of};
use crate::video::subtitle_offset::{self as offset, disk_key, in_effect, keep, remembers, rewrite};
use crate::video::language;

/// So often the video may stop while something is read beside it.
const STOPS: u32 = 3;
const TICK: Duration = Duration::from_millis(100);
/// So many ticks without data are a shortage; a moment after a jump is none.
const DRY: u32 = 10;
/// The percent that the eight pieces count for.
const PIECES: f64 = 40.0;
/// An added track is on after this, or never.
const ON_AFTER: Duration = Duration::from_secs(60);

type Text = (Kind, String);

/// What a match changed, as it was before.
pub struct Before {
    item: BaseItemDto,
    source: MediaSourceInfo,
    index: i32,
    secs: f64,
    stored: Option<f64>,
    fit: Option<String>,
    memory: own::Memory,
    /// The corrected copy of a track of the video.
    copy: Option<i32>,
}

/// The arithmetic, beside the player's thread.
async fn work<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Why> {
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        log::warn!("timing: {e}");
        Why::Unclear
    })
}

fn unknown(lang: &str) -> bool {
    ["", "und", "unknown"].contains(&lang.trim().to_ascii_lowercase().as_str())
}

impl Desk {
    // --------------------------------------------------------------------------------- To show

    /// The track for "Match to …" now.
    fn track_by_hand(n: &NowPlaying) -> Option<i32> {
        reference(n.source.media_streams.as_deref()?, n.subtitle_index?, true)
    }

    /// The level "Subtitle timing", as it is now.
    pub(super) fn timing(&self) -> Timing {
        let Some(n) = self.now() else { return Timing::default() };
        if !tracks::can_move(n.source.media_streams.as_deref().unwrap_or_default(), n.subtitle_index) {
            return Timing::default();
        }
        let track = n.subtitle_index.and_then(|i| stream_of(&n.source, i)).filter(|_| n.is_video() && !n.is_live());
        let secs = self.ctx.core.subtitle_delay_secs();
        let zero = secs.abs() < 0.0005;
        let fitted = track.is_some_and(own::is_fitted);
        let running = self.ctx.matching.running(|r| r.percent);
        let row = |id: &str, key: &str, icon, aside: &str| Row::action(id, self.tr(key), icon, aside);

        let mut rows = Vec::new();
        if running.is_some() {
            // (How far it is stands under the rows.)
            rows.push(row("match-stop", "ButtonStop", "stop", ""));
        } else if let Some(s) = track {
            let disabled = !is_text(s);
            rows.push(Row { disabled, ..row("match-audio", "SubMatchAudio", "volume_up", "") });
            if let Some(other) = Self::track_by_hand(&n).and_then(|i| stream_of(&n.source, i)) {
                let lang = other.language.as_deref().filter(|l| !unknown(l)).map(language::name);
                let name = lang.or_else(|| other.display_title.clone()).unwrap_or_default();
                rows.push(Row { disabled, ..Row::action("match-track", self.tr_args("SubMatchTrack", &[&name]), "subtitles", "") });
            }
        }
        rows.extend([row("earlier", "SubEarlier", "remove", "G"), row("later", "SubLater", "add", "H"), row("by-hand", "SubByHand", "tune", "")]);
        if fitted || !zero {
            rows.push(row("original", "SubOriginal", "undo", ""));
        }
        let value = match running {
            Some(_) => self.tr("SubCheckingShort"),
            None if fitted && zero => self.tr("SubFitted"),
            None => offset::text(secs),
        };
        let note = match running {
            Some(_) => self.tr("SubChecking"),
            None => n.subtitle_index.and_then(|i| self.ctx.matching.said(i)).unwrap_or_default(),
        };
        Timing { value, rows, note, percent: running.flatten().map(|p| format!("{p} %")).unwrap_or_default() }
    }

    fn refresh_timing(&self) {
        let timing = self.timing();
        if self.shown(|s| *s.timing != timing) {
            self.show(|s| s.timing = Arc::new(timing));
        }
    }

    /// A match began, ended, or moved something.
    pub(super) fn refresh_match(&self) {
        self.refresh_timing();
        finder::draw(self);
    }

    // --------------------------------------------------------------------------------- To begin

    /// A row of [`Timing`] was chosen.
    pub fn timing_chosen(self: &Rc<Self>, id: &str) {
        match id {
            "match-audio" => self.match_now(Against::Audio),
            "match-track" => {
                if let Some(i) = self.now().and_then(|n| Self::track_by_hand(&n)) {
                    self.match_now(Against::Track(i));
                }
            }
            "match-stop" => {
                self.ctx.matching.end();
            }
            "earlier" => offset::nudge(&self.ctx, -0.1),
            "later" => offset::nudge(&self.ctx, 0.1),
            "by-hand" => return self.open_delay_bar(true),
            "original" => offset::reset(&self.ctx),
            _ => return,
        }
        self.refresh_delay();
    }

    fn match_now(self: &Rc<Self>, against: Against) {
        if let Some(index) = self.now().and_then(|n| n.subtitle_index).filter(|i| *i >= 0) {
            self.begin_match(index, against, true);
        }
    }

    /// The user turned a track on. A file that was added to another version of the video is matched
    /// with this one, as if it was added now.
    pub(super) fn match_turned_on(self: &Rc<Self>, index: i32) {
        let Some(n) = self.now().filter(|_| own::is_own(index) && self.ctx.matching.checking() != Some(index)) else { return };
        if own::of_another_version(&self.ctx, &n.item, n.source.id.as_deref(), index) {
            self.match_added(index);
        }
    }

    /// An item starts with a file of another version, chosen on its page: nothing has compared it.
    pub(super) fn match_at_start(self: &Rc<Self>) {
        let Some((n, index)) = self.now().and_then(|n| n.subtitle_index.map(|i| (n, i))) else { return };
        if own::of_another_version(&self.ctx, &n.item, n.source.id.as_deref(), index)
            && self.ctx.matching.compare_once(n.item.id.unwrap_or_default(), n.source.id.unwrap_or_default(), index)
        {
            self.match_turned_on(index);
        }
    }

    /// A file was just added and turned on: it is matched once, by itself.
    pub(super) fn match_added(self: &Rc<Self>, index: i32) {
        self.begin_match(index, Against::Best, false);
    }

    /// Moves a track to where it belongs. Not `by_hand`: only an added file that was never moved,
    /// only when the setting is on, and only for a clear answer.
    fn begin_match(self: &Rc<Self>, index: i32, against: Against, by_hand: bool) {
        let Some(n) = self.now().filter(|n| n.is_video() && !n.is_live()) else { return };
        let Some(track) = stream_of(&n.source, index).cloned() else { return };
        if !is_text(&track) {
            if by_hand {
                self.tell(PlayerEvent::Say(self.tr("SubPicture")));
            }
            return;
        }
        if !by_hand {
            let stored = || disk_key(&self.ctx, &n.item, &n.source, index).is_some_and(|k| own::offset(&self.ctx, &k).is_some());
            let wanted = own::is_own(index) && self.ctx.settings.get_bool("subtitles", "match_timing");
            if !wanted || offset::is_moved(&self.ctx, index) || own::is_fitted(&track) || stored() {
                return;
            }
        }
        let run = self.ctx.matching.begin(index, n.subtitle_index == Some(index));
        self.refresh_match();
        let d = self.clone();
        tokio::task::spawn_local(async move {
            let answer = d.look(run, &n, &track, against, by_hand).await;
            // (The user's hand and another track end the run: nothing changed meanwhile.)
            if d.ctx.matching.runs(run) {
                d.ctx.matching.end();
                d.settle(&n, index, answer, by_hand).await;
            }
            d.refresh_delay();
        });
    }

    // ---------------------------------------------------------------------------- While it runs

    async fn look(&self, run: u64, n: &NowPlaying, track: &MediaStream, against: Against, by_hand: bool) -> Result<(Outcome, Text), Why> {
        let begun = Instant::now();
        while self.ctx.matching.running(|r| r.on) != Some(true) {
            if !self.ctx.matching.runs(run) || begun.elapsed() > ON_AFTER {
                return Err(Why::Stopped);
            }
            tokio::time::sleep(TICK * 5).await;
        }
        let (item, version) = (n.item.id.clone().unwrap_or_default(), n.source.id.clone().unwrap_or_default());
        let client = &self.ctx.session.client;
        let fetch = async |s: &MediaStream| {
            let got = tokio::spawn(text_of(client.clone(), item.clone(), version.clone(), s.clone())).await;
            got.unwrap_or_else(|e| Err(e.to_string())).inspect_err(|e| log::info!("timing: the text of track {:?}: {e}", s.index))
        };
        let (kind, text) = fetch(track).await.map_err(|_| Why::Unclear)?;
        let lines = Arc::new(spoken(kind, &text));
        let (need, quality) = limits(by_hand);
        if lines.len() < ENOUGH_LINES && !by_hand {
            return Err(Why::Unclear);
        }
        let streams = n.source.media_streams.as_deref().unwrap_or_default();
        let small = || n.source.size.is_some_and(|s| (1..=SMALL).contains(&s));
        let other = match against {
            Against::Audio => None,
            Against::Track(i) => Some(i),
            Against::Best => reference(streams, track.index.unwrap_or(-1), false).filter(|_| by_hand || small()),
        };
        let only_it = matches!(against, Against::Track(_));
        if let Some(other) = other.and_then(|i| stream_of(&n.source, i)) {
            // (The server may have to read the video for it.)
            self.calm(run, false).await?;
            let mut there: Vec<Span> = fetch(other).await.map(|(kind, text)| spoken(kind, &text)).unwrap_or_default();
            // (As it is seen: that track may have been moved itself.)
            moved(&mut there, other.index.map_or(0.0, |i| offset::offset_of(&self.ctx, &n.item, &n.source, i)));
            if there.len() >= ENOUGH_LINES || only_it && !there.is_empty() {
                return Ok((work(move || by_all(&lines, &from_lines(&there), quality)).await?, (kind, text)));
            }
        }
        if only_it {
            return Err(Why::Unclear);
        }
        let sound = self.sound_of(n, &item)?;
        let starts = if lines.len() >= ENOUGH_LINES { pieces(n.duration) } else { Vec::new() };
        let mut heard = Vec::with_capacity(starts.len());
        for (i, from) in starts.iter().enumerate() {
            let each = PIECES / starts.len() as f64;
            heard.push(self.listen(run, &sound, (*from, Some(60.0)), 60.0, (i as f64 * each, each)).await?);
        }
        let first = heard.len() as f64 / 8.0 * PIECES;
        if !heard.is_empty() {
            let l = lines.clone();
            let outcome = work(move || by_pieces(&l, &heard, need)).await?;
            if outcome != Outcome::ListenToAll {
                return Ok((outcome, (kind, text)));
            }
        }
        let all = self.listen(run, &sound, (0.0, None), n.duration, (first, 99.0 - first)).await?;
        Ok((work(move || by_all(&lines, &all, quality)).await?, (kind, text)))
    }

    /// The file that plays, or the sound from the server.
    fn sound_of(&self, n: &NowPlaying, item: &str) -> Result<Source, Why> {
        if let Some(file) = file_of(&n.stream.url) {
            return Ok(Source::File(file));
        }
        // (The server itself does not ask for this right here.)
        let allowed = self.ctx.session.policy().and_then(|p| p.enable_audio_playback_transcoding) != Some(false);
        if !allowed || item.is_empty() {
            return Err(Why::NoAudio);
        }
        Ok(Source::Server { client: self.ctx.session.client.clone(), item: item.to_owned(), source: n.source.id.clone(), tls: super::thread::tls(&self.ctx.settings).unwrap_or_default() })
    }

    fn is_dry(&self) -> bool {
        matches!(self.ctx.core.state(), PlaybackState::Buffering(_))
    }

    /// Waits until something may be read beside the video.
    async fn calm(&self, run: u64, local: bool) -> Result<(), Why> {
        loop {
            if !self.ctx.matching.runs(run) {
                return Err(Why::Stopped);
            }
            let dry = self.is_dry();
            let since = self.ctx.matching.running(|r| {
                if dry {
                    r.calm_since = Instant::now();
                }
                r.calm_since
            });
            let mpv = self.ctx.core.mpv();
            let (store, full) = (mpv.get_f64("demuxer-cache-duration").ok(), mpv.get_bool("demuxer-cache-idle").unwrap_or(false));
            if is_calm(dry, local, store, full, since.map_or(Duration::ZERO, |s| s.elapsed())) {
                return Ok(());
            }
            tokio::time::sleep(TICK * 5).await;
        }
    }

    /// One piece of the sound (`part`: its start and length), `secs` long; `share`: where its
    /// percents begin and how many they are. Dropped and heard again when the player runs dry.
    async fn listen(&self, run: u64, sound: &Source, part: (f64, Option<f64>), secs: f64, share: (f64, f64)) -> Result<Heard, Why> {
        let local = matches!(sound, Source::File(_));
        let matching = &self.ctx.matching;
        loop {
            self.calm(run, local).await?;
            let progress = Arc::new(Progress::default());
            matching.running(|r| r.progress = Some(progress.clone()));
            let (tx, mut rx) = oneshot::channel();
            let (s, p, dir): (_, _, PathBuf) = (sound.clone(), progress.clone(), self.listening.clone());
            // (A thread of its own: it may take minutes and gives way to the others.)
            let thread = std::thread::Builder::new().name("essefin-timing".into()).spawn(move || {
                let _ = tx.send(hear(&s, part.0, part.1, &dir, &p));
            });
            if let Err(e) = thread {
                log::warn!("timing: no thread: {e}");
                return Err(Why::NoAudio);
            }
            let mut dry = 0;
            loop {
                match rx.try_recv() {
                    Ok(Ok(heard)) => return Ok(heard),
                    Ok(Err(HearError::Stopped)) => break,
                    Ok(Err(HearError::NoAudio)) | Err(oneshot::error::TryRecvError::Closed) => return Err(Why::NoAudio),
                    Err(oneshot::error::TryRecvError::Empty) => {}
                }
                dry = if self.is_dry() { dry + 1 } else { 0 };
                if dry == DRY {
                    progress.stop.store(true, Ordering::Relaxed);
                }
                let part = (progress.heard.load(Ordering::Relaxed) as f64 / 1000.0 / secs.max(1.0)).min(1.0);
                let percent = (share.0 + part * share.1) as u32;
                if matching.runs(run) && matching.running(|r| r.percent.replace(percent) != Some(percent)) == Some(true) {
                    self.refresh_timing();
                }
                tokio::time::sleep(TICK).await;
            }
            if !matching.runs(run) {
                return Err(Why::Stopped);
            }
            let stops = matching.running(|r| {
                r.stops += 1;
                r.stops
            });
            if stops.is_none_or(|s| s >= STOPS) {
                log::info!("timing: the video stopped {STOPS} times meanwhile, given up");
                return Err(Why::Unclear);
            }
        }
    }

    // ------------------------------------------------------------------------- What it changes

    async fn settle(self: &Rc<Self>, n: &NowPlaying, index: i32, answer: Result<(Outcome, Text), Why>, by_hand: bool) {
        let ctx = &self.ctx;
        let fitted = self.now().is_some_and(|n| stream_of(&n.source, index).is_some_and(own::is_fitted));
        let now = ctx.core.subtitle_delay_secs();
        let what = act(answer.as_ref().map(|a| &a.0).map_err(|e| *e), now, fitted, by_hand);
        log::info!("timing: track {index}: {:?}: {what:?}", answer.as_ref().map(|a| &a.0));
        let clear = matches!(answer, Ok((Outcome::InTime | Outcome::Fit(_), _)));
        if !clear && own::is_own(index) {
            ctx.matching.set_unchecked(index, if matches!(answer, Err(Why::NoAudio)) { "SubNotChecked" } else { "SubNoMatch" });
        }
        // Under the rows; a message too when those are not on the screen.
        let say = |text: String| {
            ctx.matching.say(Some((index, text.clone())));
            if !self.around.get().timing {
                self.tell(PlayerEvent::Say(text));
            }
        };
        let mut before = Before {
            item: n.item.clone(),
            source: n.source.clone(),
            index,
            secs: now,
            stored: disk_key(ctx, &n.item, &n.source, index).and_then(|k| own::offset(ctx, &k)),
            fit: own::fit(ctx, &n.item, n.source.id.as_deref(), index),
            memory: own::memory(ctx, &n.item),
            copy: None,
        };
        let said = match what {
            Act::Nothing => {
                // In time: written down, or a file of another version would be compared at each start.
                if clear
                    && remembers(ctx)
                    && own::is_own(index)
                    && let Some(k) = disk_key(ctx, &n.item, &n.source, index)
                {
                    own::set_offset(ctx, &k, Some(0.0));
                }
                return;
            }
            Act::Say(key) => return say(self.tr(key)),
            Act::Move { to, by } => {
                rewrite(ctx, &n.item, &n.source, index, None);
                keep(ctx, &n.item, &n.source, index, to);
                in_effect(ctx, &n.item, index, to);
                // (From a corrected copy back to the file itself, which is in time.)
                if by.abs() < NOTICED { self.tr("SubInTime") } else { format_positional(&self.tr("SubMoved"), &[amount(by)]) }
            }
            Act::Rewrite(fit) => {
                let done = match answer.ok().and_then(|(_, (kind, text))| retime(kind, &text, &fit).map(|t| (kind, t))) {
                    Some((_, text)) if own::is_own(index) => rewrite(ctx, &n.item, &n.source, index, Some(&text)),
                    Some((kind, text)) => {
                        before.copy = self.corrected_copy(n, index, kind, text).await;
                        before.copy.is_some()
                    }
                    None => false,
                };
                if !done {
                    if by_hand {
                        say(self.tr("SubUnsure"));
                    }
                    return;
                }
                if before.copy.is_none() {
                    keep(ctx, &n.item, &n.source, index, 0.0);
                    in_effect(ctx, &n.item, index, 0.0);
                }
                match fit.parts.len() {
                    1 => self.tr("SubSpeed"),
                    parts => format_positional(&self.tr("SubParts"), &[parts.to_string()]),
                }
            }
        };
        // (This message has "Undo", so it comes in any case.)
        ctx.matching.say(Some((before.copy.unwrap_or(index), said.clone())));
        *self.moved.borrow_mut() = Some(before);
        self.tell(PlayerEvent::SubtitlesMoved { text: said, undo: self.tr("Undo"), for_time: rules::UNDO });
    }

    /// "Undo" after a match moved the subtitles.
    pub fn undo_match(self: &Rc<Self>) {
        let Some(Before { item, source, index, secs, stored, fit, memory, copy }) = self.moved.take() else { return };
        let ctx = &self.ctx;
        ctx.matching.by_hand();
        if let Some(copy) = copy {
            let was_on = self.now().is_some_and(|n| n.item.id == item.id && n.subtitle_index == Some(copy));
            own::remove(ctx, copy);
            own::restore(ctx, &item, memory);
            if was_on {
                ctx.playback.set_subtitle_stream_index(index);
                self.last_subtitle.set(Some(index));
            }
            self.refresh_tracks_soon();
        } else {
            rewrite(ctx, &item, &source, index, fit.as_deref());
            if let Some(key) = disk_key(ctx, &item, &source, index) {
                own::set_offset(ctx, &key, stored);
            }
            if stored.is_none() && own::of_another_version(ctx, &item, source.id.as_deref(), index) {
                keep(ctx, &item, &source, index, secs);
            }
            in_effect(ctx, &item, index, secs);
        }
        self.refresh_delay();
    }

    /// A track of the video with corrected times: a track of its own, that takes its place.
    async fn corrected_copy(self: &Rc<Self>, n: &NowPlaying, index: i32, kind: Kind, text: String) -> Option<i32> {
        let s = stream_of(&n.source, index)?;
        let name = s.title.clone().filter(|t| !t.trim().is_empty()).or_else(|| s.display_title.clone()).unwrap_or_else(|| self.tr("SubUnnamed"));
        let added = Added { name: format!("{name}.{}", kind.ext()), lang: s.language.clone(), kind, data: text.into_bytes(), from: From::Fitted };
        let version = n.source.id.as_deref();
        let new = own::add(&self.ctx, &n.item, version, added).await.inspect_err(|e| log::warn!("timing: the corrected track: {e}")).ok()?;
        self.turn_on(&n.item, version, new, "", false);
        Some(new)
    }
}
