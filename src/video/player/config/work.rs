//! The page's work with mpv, the settings and the disk.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::oneshot;

use super::page::{Asks, Page, script_source};
use super::{ConfigAnswer, ConfigCounts, ConfigTab, look};
use crate::video::player::desk::Desk;
use crate::video::player::snapshot::PlayerEvent;
use crate::video::user_mpv::conf::ConfDoc;
use crate::video::user_mpv::files::{self, MpvDir};
use crate::video::user_mpv::inputconf::InputDoc;
use crate::video::user_mpv::{Applied, DISABLED_SCRIPTS_KEY, EDITOR_MODES_KEY, SETTINGS_SECTION, disabled_scripts};

/// A text is looked through when nothing was typed for so long.
const REST: Duration = Duration::from_millis(250);

/// The names of the tabs in the settings.
const NAMES: [&str; 4] = ["options", "bindings", "scripts", "profiles"];

/// Does something with the page, and shows what became of it.
pub fn act<R>(d: &Rc<Desk>, f: impl FnOnce(&mut Page) -> R) -> R {
    let mut page = d.config.0.borrow_mut();
    let page = page.get_or_insert_with(|| Page::new(d.ctx.texts));
    page.flush();
    let done = f(page);
    let new = page.state(&d.out.config.borrow());
    d.out.config.send_if_modified(|s| {
        let other = *s != new;
        if other {
            *s = new;
        }
        other
    });
    done
}

fn modes(d: &Desk) -> Map<String, Value> {
    match d.ctx.settings.get(SETTINGS_SECTION, EDITOR_MODES_KEY) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

pub fn open(d: &Rc<Desk>, tab: ConfigTab) {
    let dir = d.own.dir.clone();
    if let Err(e) = dir.ensure() {
        log::warn!("mpv folder {}: {e}", dir.root.display());
    }
    let (off, modes) = (disabled_scripts(&d.setting()), modes(d));
    let mouse = (d.ctx.app().player_right_click(), d.ctx.app().player_wheel());
    act(d, |p| {
        if p.open {
            // (What was changed stays.)
            p.tab = tab;
            return;
        }
        if p.cat.is_empty() {
            p.cat = Rc::new(d.own.catalog(&d.ctx.core));
        }
        p.mouse = mouse;
        p.load(dir, off, tab, NAMES.map(|n| modes.get(n).and_then(Value::as_str) == Some("text")));
    });
}

pub fn show_text(d: &Rc<Desk>, on: bool, at: Option<usize>) {
    act(d, |p| {
        p.set_text(on, at);
        // Remembered before it is shown.
        let mut modes = modes(d);
        modes.insert(NAMES[p.tab as usize].into(), if on { "text" } else { "visual" }.into());
        d.ctx.settings.set(SETTINGS_SECTION, EDITOR_MODES_KEY, Value::Object(modes));
    });
}

pub fn edit(d: &Rc<Desk>, text: String) {
    if let Some(p) = d.config.0.borrow_mut().as_mut() {
        p.type_text(text);
        p.rest = Some(d.later(REST, |d| act(d, |_| ())));
    }
}

pub fn counts(d: &Rc<Desk>, answer: oneshot::Sender<ConfigCounts>) {
    let dir = &d.own.dir;
    let conf = ConfDoc::parse(&files::read(&dir.conf()));
    let input = InputDoc::parse(&files::read(&dir.input()));
    let (scripts, off) = (files::list_scripts(dir), disabled_scripts(&d.setting()));
    let off = scripts.iter().filter(|s| off.contains(&s.name)).count();
    let count = |n, texts| look::count(d.ctx.texts, n, texts);
    let mut script_text = count(scripts.len(), look::SCRIPTS);
    if off > 0 {
        script_text = d.tr_args("MpvConfScriptsOff", &[&script_text, &off.to_string()]);
    }
    // (Who asked may be gone.)
    let _ = answer.send(ConfigCounts {
        options: count(conf.options_in(None).len(), look::OPTIONS),
        bindings: count(input.bindings().len(), look::BINDINGS),
        scripts: script_text,
        profiles: count(conf.profiles().len(), look::PROFILES),
        folder: dir.root.clone(),
    });
}

/// What was written, how mpv took it, and what went wrong.
#[derive(Default)]
struct Outcome {
    applied: Option<Applied>,
    error: Option<String>,
    /// A file that was changed outside, and where that is now.
    kept: Option<(PathBuf, PathBuf)>,
}

impl Outcome {
    fn note(&mut self, a: Applied) {
        self.applied = self.applied.max(Some(a));
    }

    /// `file` was written. True: it was.
    fn wrote(&mut self, file: &Path, done: std::io::Result<Option<PathBuf>>) -> bool {
        match done {
            Ok(kept) => {
                self.kept = kept.map(|kept| (file.to_owned(), kept)).or(self.kept.take());
                true
            }
            Err(e) => {
                self.error = Some(e.to_string());
                false
            }
        }
    }

    fn or(&mut self, done: std::io::Result<Applied>) {
        match done {
            Ok(a) => self.note(a),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

/// True when nothing is left that could not be written.
pub fn save(d: &Rc<Desk>) -> bool {
    act(d, |p| {
        let clean = write(d, p);
        // (Before the page says that it applies.)
        d.learn_keys();
        // What the file does not say any more is for the appearance again.
        d.style_subtitles();
        clean
    })
}

fn write(d: &Desk, p: &mut Page) -> bool {
    let (core, own) = (&d.ctx.core, &d.own);
    let blocked = p.blocked();
    let mut out = Outcome::default();
    if p.conf.changed() && !blocked.contains(&"mpv.conf") {
        let done = p.conf.write();
        if out.wrote(&p.conf.path, done) {
            out.note(own.apply_conf(core, &d.setting(), &p.conf.doc));
        }
    }
    if p.input.changed() && !blocked.contains(&"input.conf") {
        let done = p.input.write();
        if out.wrote(&p.input.path, done) {
            out.note(own.apply_input(core, &p.input.doc));
        }
    }
    for (name, file) in p.opts.iter_mut().filter(|(_, f)| f.changed()) {
        let done = file.write();
        if out.wrote(&file.path, done) {
            let pairs: Vec<_> = file.doc.pairs().iter().map(|(_, k, v)| (k.trim().to_owned(), v.to_string())).collect();
            out.note(own.apply_script_opts(core, name, &pairs));
        }
    }
    // A script that runs goes on until mpv starts again.
    for file in std::mem::take(&mut p.removed) {
        let ran = p.scripts.iter().any(|(s, _)| s.file == file && !p.disabled_saved.contains(&s.name));
        out.or(files::trash_script(&p.dir, &file).map(|_| if ran { Applied::RestartApp } else { Applied::Now }));
    }
    p.look_for_scripts();
    if p.disabled != p.disabled_saved {
        d.ctx.settings.set(SETTINGS_SECTION, DISABLED_SCRIPTS_KEY, Value::from(p.disabled.clone()));
        for (s, _) in &p.scripts {
            match (p.disabled_saved.contains(&s.name), p.disabled.contains(&s.name)) {
                (true, false) => out.note(own.load_script(core, &s.path)),
                (false, true) => out.note(Applied::RestartApp),
                _ => {}
            }
        }
        p.disabled_saved = p.disabled.clone();
    }
    let name = |file: &Path| file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match (&out.error, out.applied) {
        (Some(e), _) => p.last = Some((p.tr_args("MpvConfStatusSaveFailed", &[e]), true)),
        _ if out.kept.is_some() => {
            p.last = out.kept.as_ref().map(|(file, kept)| (p.tr_args("MpvConfStatusKept", &[&name(file), &name(kept)]), true));
        }
        (None, Some(a)) => p.last = Some((p.tr(a.key()), a != Applied::Now)),
        (None, None) => {}
    }
    out.error.is_none() && blocked.is_empty()
}

pub fn revert(d: &Rc<Desk>) {
    act(d, |p| {
        p.read_again();
        p.last = Some((p.tr("MpvConfStatusReverted"), false));
    });
}

pub fn answer(d: &Rc<Desk>, answer: ConfigAnswer) {
    let Some(what) = act(d, |p| p.asks.take()) else { return };
    let text = match (&answer, &what) {
        (ConfigAnswer::Yes(text), _) => text.clone(),
        (ConfigAnswer::Other, Asks::Leave) => return act(d, |p| p.open = false),
        _ => return,
    };
    match what {
        Asks::Leave => {
            if save(d) {
                act(d, |p| p.open = false);
            }
        }
        Asks::Reset => reset(d),
        Asks::ReplaceScript { from, .. } => take_script(d, &from),
        other => act(d, |p| p.answered(other, &text)),
    }
}

/// Empties `mpv.conf` and `input.conf`. mpv drops what they set.
fn reset(d: &Rc<Desk>) {
    let dir = &d.own.dir;
    let mut copies = Vec::new();
    for path in [dir.conf(), dir.input()] {
        match files::reset(&path) {
            Ok(copy) => copies.extend(copy.and_then(|c| Some(c.file_name()?.to_string_lossy().into_owned()))),
            Err(e) => d.tell(PlayerEvent::Say(d.tr_args("MpvConfStatusSaveFailed", &[&e.to_string()]))),
        }
    }
    if copies.is_empty() {
        return d.tell(PlayerEvent::Say(d.tr("MpvConfResetNothing")));
    }
    let applied = d.own.read_again(&d.ctx.core, &d.setting());
    d.learn_keys();
    d.style_subtitles();
    act(d, |p| {
        if p.open {
            p.read_again();
        }
    });
    d.tell(PlayerEvent::Say(d.tr_args("MpvConfResetDone", &[&copies.join(", "), &d.tr(applied.key_short())])));
}

pub fn add_script(d: &Rc<Desk>, file: &Path) {
    let from = script_source(file, &d.own.dir.scripts());
    let there = files::script_target(&d.own.dir, &from);
    // (One that is chosen in the folder itself is there.)
    if there.as_ref().is_some_and(|t| t.canonicalize().ok() == from.canonicalize().ok()) {
        return act(d, |p| {
            p.look_for_scripts();
            p.removed.retain(|f| Some(f.as_str()) != from.file_name().and_then(|n| n.to_str()));
        });
    }
    let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let goes = act(d, |p| p.removed.contains(&name));
    if there.is_some() && !goes {
        return act(d, |p| p.asks = Some(Asks::ReplaceScript { from, name }));
    }
    take_script(d, &from);
}

fn take_script(d: &Rc<Desk>, from: &Path) {
    let dir: &MpvDir = &d.own.dir;
    let replaces = files::script_target(dir, from).is_some();
    let done = files::add_script(dir, from).map(|path| {
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = files::script_name(&file, path.is_dir());
        // One that ran before goes on as it was.
        let applied = match (disabled_scripts(&d.setting()).contains(&name), replaces) {
            (true, _) => Applied::Now,
            (false, true) => Applied::RestartApp,
            (false, false) => d.own.load_script(&d.ctx.core, &path),
        };
        (file, applied)
    });
    d.learn_keys();
    act(d, |p| {
        p.last = Some(match &done {
            Ok((file, a)) => {
                p.removed.retain(|f| f != file);
                (p.tr(a.key_short()), *a != Applied::Now)
            }
            Err(e) => (p.tr_args("MpvConfStatusSaveFailed", &[&e.to_string()]), true),
        });
        p.look_for_scripts();
    });
}

/// The profile as the page has it.
pub fn apply_profile(d: &Rc<Desk>, name: &str) {
    if d.now().is_none() {
        return d.tell(PlayerEvent::Say(d.tr("MpvConfApplyNeedsPlayback")));
    }
    let text = match act(d, |p| d.own.apply_profile(&d.ctx.core, &p.conf.doc, name)) {
        Ok(()) => d.tr_args("MpvConfApplied", &[name]),
        Err(e) => d.tr_args("MpvConfApplyFailed", &[name, &e]),
    };
    d.tell(PlayerEvent::Say(text));
}
