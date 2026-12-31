//! Japanese subtitles that the program draws itself, with the readings over the kanji. mpv says
//! which line is up; its own copy is hidden meanwhile, and what that takes in mpv is undone when
//! the program stops drawing.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use japanese::shown::{Format, Readings, Shown, Track, plain_text};
use japanese::style::{self, OsdDims};
use japanese::{Kind, Reader, cues, normalize};
use jellyfin_api::models::{MediaStream, MediaStreamType, SubtitleDeliveryMethod};
use mpv::{Mpv, Node};
use serde_json::Value;

use super::desk::Desk;
use crate::dictionaries::Dictionary;
use crate::video::core::Task;
use crate::video::core::fonts::{DEFAULT_SUB_FONT, JAPANESE_SUB_FONT};
use crate::video::{show_memory, subtitle_match};

/// Of the settings.
pub const SECTION: &str = "japanese";
const OVERRIDES: &str = "sub-ass-style-overrides";
/// mpv's name for "there is no such property".
const NO_PROPERTY: i32 = -8;

#[derive(Default)]
pub struct Holder {
    on: RefCell<Option<On>>,
    reader: RefCell<Reading>,
    /// Tells the files and dictionaries that come late from those that are waited for.
    count: Cell<u64>,
    /// mpv draws for a moment: a picture is saved.
    lent: Cell<bool>,
    /// mpv's `sub-pos`.
    pos: Cell<f32>,
}

/// The dictionary to read with.
#[derive(Default)]
struct Reading {
    of: Option<(Dictionary, PathBuf)>,
    reader: Option<Arc<Reader>>,
}

/// Item, version, stream, and mpv's number of the track.
type Key = (Option<String>, Option<String>, i32, i64);

/// The track that is followed.
struct On {
    key: Key,
    run: u64,
    stream: MediaStream,
    format: Format,
    track: Track,
    /// None: it does not say.
    japanese: Option<bool>,
    /// mpv tells the lines with their styles and times.
    full: bool,
    now: String,
    below: String,
    osd: Option<OsdDims>,
    /// Its file was asked for.
    asked: bool,
    /// mpv's font before it got the one for Japanese.
    font: Option<String>,
    /// Since the program draws.
    drawn: Option<Drawn>,
    _follow: Vec<Task>,
}

/// What was changed in mpv.
#[derive(Default)]
struct Drawn {
    /// The user has the subtitles switched off.
    off: bool,
    /// The signs are mpv's.
    signs: bool,
    /// The second track was mpv's to draw.
    second: bool,
    /// What was added to [`OVERRIDES`].
    hidden: Vec<String>,
}

impl Drawn {
    /// What `sub-visibility` has to be.
    fn visible(&self) -> bool {
        self.signs && !self.off
    }
}

fn set(mpv: &Mpv, name: &str, on: bool) {
    if mpv.get_bool(name).ok() != Some(on)
        && let Err(e) = mpv.set_property(name, on)
    {
        log::warn!("{name}: {e}");
    }
}

/// With another list mpv goes on drawing the line that is up as before while it is paused, and every
/// line of a video of few frames a second. Read again, the track has the new list at once.
fn read_again(mpv: &Mpv) {
    let Ok(sid) = mpv.get_i64("sid") else { return };
    if let Err(e) = mpv.set_property("sid", "no").and_then(|()| mpv.set_property("sid", sid)) {
        log::warn!("sid: {e}");
    }
}

/// mpv draws nothing in these styles any more, but in those it did not draw because of `ours`.
fn hide_styles(mpv: &Mpv, ours: &mut Vec<String>, styles: &[String]) {
    if ours.is_empty() && styles.is_empty() {
        return;
    }
    let list = mpv.get_property(OVERRIDES).ok();
    let now: Vec<String> = list.iter().filter_map(Node::as_array).flatten().filter_map(Node::as_str).map(str::to_owned).collect();
    let base: Vec<String> = now.iter().filter(|e| !ours.contains(e)).cloned().collect();
    let new = cues::overrides_with_hidden(&base, styles);
    *ours = new.iter().filter(|e| !base.contains(e)).cloned().collect();
    if new == now {
        return;
    }
    match mpv.set_property(OVERRIDES, new) {
        Ok(()) => read_again(mpv),
        Err(e) => {
            log::warn!("{OVERRIDES}: {e}");
            ours.clear();
        }
    }
}

/// Until mpv has the line that is up again, for a second at most. Worker thread only.
pub fn wait_for_line(mpv: &Mpv, reads: bool) {
    let there = || mpv.get_string("sub-text").is_ok_and(|t| !t.trim().is_empty());
    for _ in 0..if reads { 100 } else { 0 } {
        if there() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn name_of(which: Readings) -> &'static str {
    match which {
        Readings::All => "all",
        Readings::Hover => "hover",
        Readings::Off => "off",
    }
}

fn readings(name: &str) -> Readings {
    // (The other kinds come later: until then all show.)
    [Readings::Hover, Readings::Off].into_iter().find(|r| name_of(*r) == name).unwrap_or_default()
}

impl Desk {
    /// The track that is on, if the program could draw it.
    fn japanese_track(&self) -> Option<On> {
        if !self.ctx.settings.get_bool(SECTION, "enabled") || self.ctx.core.waits_for_subtitle() {
            return None;
        }
        let n = self.now().filter(|n| n.is_video())?;
        let index = n.subtitle_index.filter(|i| *i >= 0)?;
        let is_it = |s: &&MediaStream| s.index == Some(index) && s.r#type == Some(MediaStreamType::Subtitle);
        let stream = n.source.media_streams.iter().flatten().find(is_it)?.clone();
        // (Burned in, it is part of the picture.)
        if stream.delivery_method == Some(SubtitleDeliveryMethod::Encode) || !subtitle_match::is_text(&stream) {
            return None;
        }
        let mpv = self.ctx.core.mpv();
        let sid = mpv.get_i64("sid").ok().filter(|i| *i > 0)?;
        let format = match mpv.get_string("current-tracks/sub/codec").as_deref() {
            Ok("ass" | "ssa") => Format::Ass,
            Ok("webvtt" | "vtt") => Format::Vtt,
            _ => Format::Plain,
        };
        let language = stream.language.clone().unwrap_or_default();
        let japanese = match language.as_str() {
            l if normalize::is_japanese_language(l) => Some(true),
            l if normalize::is_unknown_language(l) => None,
            _ => return None,
        };
        let full = !matches!(mpv.get_property("sub-text/ass-full"), Err(mpv::Error::Mpv { code: NO_PROPERTY, .. }));
        // An old mpv does not say what is a sign.
        if !full && format == Format::Ass {
            return None;
        }
        Some(On {
            key: (n.item.id.clone(), n.source.id.clone(), index, sid),
            run: 0,
            stream,
            format,
            track: Track::new(format),
            japanese,
            full,
            now: String::new(),
            below: String::new(),
            osd: None,
            asked: false,
            font: None,
            drawn: None,
            _follow: Vec::new(),
        })
    }

    /// Another track, another setting, another dictionary: what is drawn, and by whom.
    pub(super) fn follow_lines(&self) {
        let found = self.japanese_track();
        let same = match (&*self.lines.on.borrow(), &found) {
            (Some(on), Some(new)) => on.key == new.key,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.leave_lines();
            *self.lines.on.borrow_mut() = found.map(|on| self.follow(on));
        }
        self.draw_lines();
    }

    fn follow(&self, mut on: On) -> On {
        on.run = self.lines.count.replace(self.lines.count.get() + 1);
        let (text, second) = if on.full { ("sub-text/ass-full", "secondary-sub-text/ass-full") } else { ("sub-text", "secondary-sub-text") };
        let string = |value: &Node| value.as_str().unwrap_or_default().to_owned();
        on._follow = vec![
            self.hear(text, move |on, value| on.now = string(value)),
            self.hear(second, move |on, value| on.below = string(value)),
            self.hear("osd-dimensions", |on, value| on.osd = OsdDims::from_node(value, 1.0)),
        ];
        on
    }

    /// For as long as the track is followed.
    fn hear(&self, name: &str, take: impl Fn(&mut On, &Node) + 'static) -> Task {
        let (me, mut values) = (self.me.clone(), self.probe.observe(name));
        Task::new(async move {
            loop {
                let value = values.borrow_and_update().clone();
                {
                    let Some(d) = me.upgrade() else { return };
                    let found_out = d.lines.on.borrow_mut().as_mut().is_some_and(|on| {
                        take(on, &value);
                        // (Its file will tell, but that can take a while.)
                        let said = on.japanese.is_none() && normalize::looks_japanese([plain_text(&on.now, on.full).as_str()]);
                        on.japanese = on.japanese.or(said.then_some(true));
                        said
                    });
                    if found_out { d.draw_lines() } else { d.tell_lines() }
                }
                if values.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// Takes the drawing over from mpv, or gives it back.
    fn draw_lines(&self) {
        let here = self.around.get().lines;
        let mpv = self.ctx.core.mpv();
        let second = self.second_is_text();
        if let Some(on) = self.lines.on.borrow_mut().as_mut() {
            if here && !on.asked && (on.japanese.is_none() || on.format != Format::Plain) {
                on.asked = true;
                self.fetch(on);
            }
            let japanese = on.japanese == Some(true);
            on.set_font(mpv, japanese);
            if self.lines.lent.get() {
                return;
            }
            if here && japanese {
                on.take_over(mpv, second);
            } else {
                on.give_back(mpv);
            }
        }
        self.open_dictionary();
        self.tell_lines();
    }

    pub(super) fn leave_lines(&self) {
        if let Some(mut on) = self.lines.on.take() {
            on.give_back(self.ctx.core.mpv());
            on.set_font(self.ctx.core.mpv(), false);
        }
    }

    /// The whole file: what is a sign in a script, the readings of WebVTT, the language.
    fn fetch(&self, on: &On) {
        let ((Some(item), Some(version), ..), stream, run) = (on.key.clone(), on.stream.clone(), on.run) else { return };
        let (me, client) = (self.me.clone(), self.ctx.session.client.clone());
        Task::new(async move {
            let got = subtitle_match::text_of(client, item, version, stream).await;
            let Some(d) = me.upgrade() else { return };
            match got {
                Ok((_, text)) => {
                    if let Some(on) = d.lines.on.borrow_mut().as_mut().filter(|on| on.run == run) {
                        on.track.set_file(&text);
                        if normalize::is_unknown_language(on.stream.language.as_deref().unwrap_or_default()) {
                            on.japanese = on.track.is_japanese();
                        }
                    }
                }
                Err(e) => log::info!("the file of these subtitles: {e}"),
            }
            d.draw_lines();
        })
        .let_go();
    }

    /// The one in use, unless it is open.
    fn open_dictionary(&self) {
        let drawn = self.lines.on.borrow().as_ref().is_some_and(|on| on.drawn.is_some());
        let wanted = self.dictionaries.as_ref().and_then(|all| all.to_read());
        if self.lines.reader.borrow().of == wanted || !drawn && wanted.is_some() {
            return;
        }
        *self.lines.reader.borrow_mut() = Reading { of: wanted.clone(), reader: None };
        let Some((dictionary, folder)) = wanted else { return };
        let me = self.me.clone();
        Task::new(async move {
            let kind = match dictionary {
                Dictionary::Ipadic => Kind::Ipadic,
                Dictionary::Sudachi => Kind::Sudachi,
            };
            let from = folder.clone();
            let opened = tokio::task::spawn_blocking(move || Reader::open(kind, &from)).await.unwrap_or_else(|e| Err(e.to_string()));
            let Some(d) = me.upgrade() else { return };
            match opened {
                Ok(reader) if d.lines.reader.borrow().of == Some((dictionary, folder)) => {
                    d.lines.reader.borrow_mut().reader = Some(Arc::new(reader));
                    d.tell_lines();
                }
                Ok(_) => {}
                Err(e) => log::warn!("dictionary {}: {e}", dictionary.name()),
            }
        })
        .let_go();
    }

    fn tell_lines(&self) {
        let which = self.furigana();
        let mut on = self.lines.on.borrow_mut();
        let drawn = on.as_mut().filter(|on| on.drawn.is_some());
        let active = drawn.is_some();
        let up = drawn.filter(|on| !self.lines.lent.get() && on.drawn.as_ref().is_some_and(|d| !d.off));
        let shown = up.map_or_else(Shown::default, |on| {
            let reader = self.lines.reader.borrow().reader.clone();
            let mpv = self.ctx.core.mpv();
            Shown {
                lines: on.track.lines(&on.now, on.full, reader.as_deref().map(|r| r as _)),
                below: if self.second_is_text() { plain_text(&on.below, on.full) } else { String::new() },
                readings: which,
                size: self.ctx.settings.get(SECTION, "furigana_size").as_f64().unwrap_or(0.5) as f32,
                options: style::read_options(&|k| mpv.get_string(k).ok()),
                info: on.track.info().clone(),
                osd: on.osd,
                pos: self.lines.pos.get(),
            }
        });
        drop(on);
        self.out.lines.send_if_modified(|now| {
            let other = **now != shown;
            if other {
                *now = Arc::new(shown);
            }
            other
        });
        self.show(|s| s.furigana = active.then_some(which));
    }

    /// A picture of a second track is mpv's to draw.
    fn second_is_text(&self) -> bool {
        let (Some(index), Some(n)) = (self.ctx.second_line(), self.now()) else { return true };
        n.source.media_streams.iter().flatten().filter(|s| s.index == Some(index)).all(subtitle_match::is_text)
    }

    /// `sub-visibility` changed. When it was not the program that did it, the user switches the
    /// subtitles, wherever they are drawn.
    pub(super) fn lines_switched(&self) {
        if self.lines.lent.get() {
            return;
        }
        let mpv = self.ctx.core.mpv();
        if let Some(drawn) = self.lines.on.borrow_mut().as_mut().and_then(|on| on.drawn.as_mut()) {
            // (The program's own changes are heard late: what counts is how it is now.)
            if mpv.get_bool("sub-visibility").is_ok_and(|now| now != drawn.visible()) {
                drawn.off = !drawn.off;
                set(mpv, "sub-visibility", drawn.visible());
            }
        }
        self.tell_lines();
    }

    pub(super) fn lines_at(&self, pos: f64) {
        if self.lines.pos.replace(pos as f32) != pos as f32 {
            self.tell_lines();
        }
    }

    /// While a picture is saved mpv draws everything. True: it reads the track again for that.
    pub(super) fn lend_lines(&self, lend: bool) -> bool {
        if self.lines.lent.replace(lend) == lend {
            return false;
        }
        if !lend {
            self.draw_lines();
            return false;
        }
        let mpv = self.ctx.core.mpv();
        let up = mpv.get_string("sub-text").is_ok_and(|t| !t.trim().is_empty());
        let mut reads = false;
        if let Some(drawn) = self.lines.on.borrow_mut().as_mut().and_then(|on| on.drawn.as_mut()).filter(|d| !d.off) {
            reads = up && !drawn.hidden.is_empty();
            hide_styles(mpv, &mut drawn.hidden, &[]);
            set(mpv, "sub-visibility", true);
            if drawn.second {
                set(mpv, "secondary-sub-visibility", true);
            }
        }
        self.tell_lines();
        reads
    }

    // ------------------------------------------------------------------------------ the readings

    /// Those of the show, else as the setting says.
    fn furigana(&self) -> Readings {
        let of_show = show_memory::playing(&self.ctx).and_then(|s| s.furigana);
        readings(&of_show.unwrap_or_else(|| self.ctx.settings.get_string(SECTION, "furigana")))
    }

    pub fn set_furigana(&self, which: Readings) {
        if !show_memory::furigana_chosen(&self.ctx, name_of(which)) {
            self.ctx.settings.set(SECTION, "furigana", Value::from(name_of(which)));
        }
        self.tell_lines();
    }

    /// The key: all, on hover, off.
    pub fn next_furigana(&self) {
        let next = match self.furigana() {
            Readings::All => Readings::Hover,
            Readings::Hover => Readings::Off,
            Readings::Off => Readings::All,
        };
        self.set_furigana(next);
        let name = show_memory::furigana_name(name_of(next)).map(|k| self.tr(k)).unwrap_or_default();
        self.flash("closed_caption", &self.tr_args("FuriganaChip", &[&name]));
    }
}

impl On {
    /// `second`: the second track too.
    fn take_over(&mut self, mpv: &Mpv, second: bool) {
        let drawn = self.drawn.get_or_insert_with(|| Drawn { off: !mpv.get_bool("sub-visibility").unwrap_or(true), ..Default::default() });
        let spoken = if self.format == Format::Ass {
            if let Ok(head) = mpv.get_string("sub-ass-extradata") {
                self.track.set_head(&head);
            }
            self.track.spoken_styles(&mpv.get_string("sub-ass-override").unwrap_or_default())
        } else {
            None
        };
        drawn.signs = spoken.is_some();
        hide_styles(mpv, &mut drawn.hidden, spoken.as_deref().unwrap_or_default());
        set(mpv, "sub-visibility", drawn.visible());
        if drawn.second != second && (drawn.second || mpv.get_bool("secondary-sub-visibility").unwrap_or(false)) {
            drawn.second = second;
            set(mpv, "secondary-sub-visibility", !second);
        }
    }

    fn give_back(&mut self, mpv: &Mpv) {
        let Some(mut drawn) = self.drawn.take() else { return };
        hide_styles(mpv, &mut drawn.hidden, &[]);
        set(mpv, "sub-visibility", !drawn.off);
        if drawn.second {
            set(mpv, "secondary-sub-visibility", true);
        }
    }

    /// The program's own font has no kana. (One that the user chose stays.)
    fn set_font(&mut self, mpv: &Mpv, japanese: bool) {
        let now = mpv.get_string("sub-font").unwrap_or_default();
        let new = if japanese {
            if now != DEFAULT_SUB_FONT && now != "sans-serif" {
                return;
            }
            self.font = Some(now);
            JAPANESE_SUB_FONT.to_owned()
        } else {
            let Some(before) = self.font.take().filter(|_| now == JAPANESE_SUB_FONT) else { return };
            before
        };
        if let Err(e) = mpv.set_property_string("sub-font", &new) {
            log::warn!("sub-font: {e}");
        }
    }
}
