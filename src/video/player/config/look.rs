//! What there is to draw of the page.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use super::page::{Asks, Choosing, EXAMPLES, File, Page, profile_of};
use super::*;
use crate::settings::app::{PlayerRightClick, PlayerWheel};
use crate::video::player::shortcuts::{Group, SHORTCUTS};
use crate::video::user_mpv::catalog::{self, Check, OptionInfo, check_option, docs};
use crate::video::user_mpv::diagnostics::{self, Diag};
use crate::video::user_mpv::files::ScriptKind;
use crate::video::user_mpv::inputconf::parse_chain;
use crate::video::user_mpv::{Msg, PROFILE_OPTIONS, applies_on_next_file, protected, scriptopts::ScriptOptsDoc};

/// So many options are offered at once.
const OFFERED: usize = 400;

/// The old one if nothing changed in it: whoever looks at it sees that at once.
fn kept<T: PartialEq>(old: &Arc<T>, new: T) -> Arc<T> {
    if **old == new { old.clone() } else { Arc::new(new) }
}

fn kept_some<T: PartialEq>(old: &Option<Arc<T>>, new: Option<T>) -> Option<Arc<T>> {
    new.map(|n| match old {
        Some(o) => kept(o, n),
        None => Arc::new(n),
    })
}

/// "None", "One", "{0} of them".
pub fn count(texts: &crate::text::Texts, n: usize, [none, one, many]: [&str; 3]) -> String {
    match n {
        0 => texts.tr_args(none, &["0"]),
        1 => texts.tr(one),
        n => texts.tr_args(many, &[&n.to_string()]),
    }
}

pub const OPTIONS: [&str; 3] = ["MpvConfOptionsNone", "MpvConfOptionsOne", "MpvConfOptionsCount"];
pub const BINDINGS: [&str; 3] = ["MpvConfBindingsNone", "MpvConfBindingsOne", "MpvConfBindingsCount"];
pub const SCRIPTS: [&str; 3] = ["MpvConfScriptsNone", "MpvConfScriptsOne", "MpvConfScriptsCount"];
pub const PROFILES: [&str; 3] = ["MpvConfProfilesNone", "MpvConfProfilesOne", "MpvConfProfilesCount"];
const RESULTS: [&str; 3] = ["MpvConfResults", "MpvConfResultsOne", "MpvConfResults"];
const SCRIPT_OPTIONS: [&str; 3] = ["MpvConfScriptOptionsCount", "MpvConfScriptOptionsOne", "MpvConfScriptOptionsCount"];
const PROBLEMS: [&str; 3] = ["MpvConfProblemsNone", "MpvConfProblemsOne", "MpvConfProblems"];

impl Page {
    pub fn render(&self, m: &Msg) -> String {
        m.render(&|k, a| self.texts.tr_args(k, a))
    }

    fn count(&self, n: usize, texts: [&str; 3]) -> String {
        count(self.texts, n, texts)
    }

    /// `before`: what is on the screen.
    pub fn state(&mut self, before: &ConfigState) -> ConfigState {
        let question = kept_some(&before.question, self.question());
        if !self.open {
            return ConfigState { question, ..Default::default() };
        }
        self.settle();
        let (text, tab) = (self.is_text(), self.tab);
        let (status, warns) = self.status();
        let mut s = ConfigState {
            open: true,
            tab,
            text,
            dirty: self.dirty(),
            can_save: self.can_save(),
            status,
            warns,
            folder: self.dir.root.clone(),
            search: self.search.clone(),
            script: self.script.clone(),
            undo: self.removed.last().map(|f| self.tr_args("MpvConfScriptRemoved", &[f])),
            note: self.note(),
            jump: self.jump,
            option: kept_some(&before.option, self.option_sheet()),
            binding: kept_some(&before.binding, self.binding_sheet()),
            picker: kept_some(&before.picker, self.picker()),
            question,
            ..Default::default()
        };
        if text {
            s.editor = kept_some(&before.editor, Some(self.editor()));
            return s;
        }
        match tab {
            ConfigTab::Options => s.rows = kept(&before.rows, self.option_rows()),
            ConfigTab::Profiles => s.rows = kept(&before.rows, self.profile_rows()),
            ConfigTab::Bindings => {
                s.bindings = kept(&before.bindings, self.binding_rows());
                s.app_keys = kept(&before.app_keys, self.app_keys());
            }
            ConfigTab::Scripts => {
                s.scripts = kept(&before.scripts, self.script_rows());
                if let Some(name) = &self.script {
                    s.rows = kept(&before.rows, self.script_option_rows(name));
                }
            }
        }
        s
    }

    fn status(&self) -> (String, bool) {
        let blocked = self.blocked();
        if !blocked.is_empty() {
            return (self.tr_args("MpvConfStatusErrorsIn", &[&blocked.join(", ")]), true);
        }
        if self.dirty() {
            return (self.tr("MpvConfStatusUnsaved"), false);
        }
        if let Some(last) = &self.last {
            return last.clone();
        }
        // Nothing is changed: what is wrong was wrong before.
        let wrong: Vec<&str> = self.errors().iter().filter(|(_, n)| *n > 0).map(|(f, _)| *f).collect();
        if wrong.is_empty() { (self.tr("MpvConfStatusClean"), false) } else { (self.tr_args("MpvConfStatusFileErrors", &[&wrong.join(", ")]), true) }
    }

    fn note(&self) -> Option<String> {
        let key = match (self.cat.lua, self.cat.javascript) {
            (true, true) => return None,
            (false, false) => "MpvConfNoScriptEngines",
            (false, true) => "MpvConfNoLua",
            (true, false) => "MpvConfNoJs",
        };
        Some(self.tr(key))
    }

    // --------------------------------------------------------------------------- options

    /// `written`: the name as the file has it, `no-deband` for example.
    fn option_row(&self, scope: &Scope, written: &str, line: Option<usize>, value: Option<&str>) -> OptionRow {
        let cat = &self.cat;
        let name = cat.canonical(written);
        let (info, doc) = (cat.resolve(name), cat.doc(name));
        let (mut warning, mut error) = (String::new(), String::new());
        if line.is_some() {
            if protected::is_protected(name) {
                warning = self.tr_args("MpvConfManagedIgnored", &[name]);
            } else if let Some(m) = protected::value_warning(name, value) {
                warning = self.render(&m);
            } else {
                match check_option(cat, written, value) {
                    Check::Ok => {}
                    Check::Warning(m) => warning = self.render(&m),
                    Check::Error(m) => error = self.render(&m),
                }
            }
        }
        let alias = cat.alias_of(name).or_else(|| doc.and_then(|d| d.alias.as_deref()));
        OptionRow {
            at: Place { scope: scope.clone(), name: name.to_owned(), line },
            yours: false,
            nth: 0,
            control: self.control(name),
            value: match value {
                Some(v) => v.to_owned(),
                None if line.is_none() => String::new(),
                None => if name == written { "yes" } else { "no" }.to_owned(),
            },
            default: info.map(|i| i.default.clone()),
            range: info.and_then(|i| i.min.zip(i.max)),
            step: info.map_or(1.0, step),
            summary: doc.map(|d| d.summary.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| self.tr("MpvConfNoDescription")),
            badge: match alias {
                Some(target) => self.tr_args("MpvConfAliasOf", &[target]),
                None if doc.is_some_and(|d| d.deprecated) => self.tr("MpvConfDeprecated"),
                None => String::new(),
            },
            warning,
            error,
        }
    }

    /// What is set in one place of `mpv.conf`, in the order of the file.
    fn set_rows(&self, scope: &Scope) -> Vec<ConfigRow> {
        let mut out: Vec<OptionRow> = Vec::new();
        for (i, o) in self.conf.doc.options_in(profile_of(scope)) {
            if *scope != Scope::Top && PROFILE_OPTIONS.contains(&o.name.as_str()) {
                continue;
            }
            let row = self.option_row(scope, &o.name, Some(i), o.value.as_deref());
            let nth = out.iter().filter(|r| r.at.name == row.at.name).count();
            out.push(OptionRow { yours: true, nth, ..row });
        }
        out.into_iter().map(|r| ConfigRow::Option(Box::new(r))).collect()
    }

    fn matches(&self, name: &str, query: &str) -> bool {
        name.contains(query) || self.cat.doc(name).is_some_and(|d| d.summary.to_lowercase().contains(query) || d.body.to_lowercase().contains(query))
    }

    fn option_rows(&self) -> Vec<ConfigRow> {
        let cat = &self.cat;
        let yours = self.conf.doc.options_in(None);
        // (Set twice: the last one counts.)
        let set: BTreeMap<&str, _> = yours.iter().map(|(i, o)| (cat.canonical(&o.name), (*i, o))).collect();
        let row = |name: &str| {
            let row = match set.get(name) {
                Some((i, o)) => self.option_row(&Scope::Top, &o.name, Some(*i), o.value.as_deref()),
                None => self.option_row(&Scope::Top, name, None, None),
            };
            ConfigRow::Option(Box::new(row))
        };
        let title = |key: &str, n, texts| ConfigRow::Title { name: self.tr(key), count: self.count(n, texts) };
        let query = self.search.trim().to_lowercase();
        if !query.is_empty() {
            let found: Vec<&String> = cat.options.keys().filter(|n| self.matches(n, &query)).collect();
            let mut rows = vec![title("MpvConfSearchResults", found.len(), RESULTS)];
            if found.is_empty() {
                rows.push(ConfigRow::Nothing { scope: Scope::Top, text: self.tr_args("MpvConfNoMatches", &[self.search.trim()]) });
            }
            // First those that are called so.
            let (called, other): (Vec<&String>, Vec<&String>) = found.into_iter().partition(|n| n.contains(&query));
            rows.extend(called.into_iter().chain(other).map(|n| row(n)));
            return rows;
        }
        let mut rows = vec![title("MpvConfYourOptions", yours.len(), OPTIONS)];
        if yours.is_empty() {
            rows.push(ConfigRow::Nothing { scope: Scope::Top, text: self.tr("MpvConfNoOptions") });
        }
        rows.extend(self.set_rows(&Scope::Top));
        rows.push(title("MpvConfAllOptions", cat.options.len(), RESULTS));
        let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in cat.options.keys() {
            groups.entry(cat.doc(name).map_or("misc", |d| catalog::group_of(&d.section))).or_default().push(name);
        }
        for (id, _) in catalog::GROUPS {
            let Some(names) = groups.get(id) else { continue };
            let open = self.groups.contains(id);
            rows.push(ConfigRow::Group { id, name: self.tr(&format!("MpvConfGroup_{id}")), count: names.len(), open });
            if open {
                rows.extend(names.iter().map(|n| row(n)));
            }
        }
        rows
    }

    fn profile_rows(&self) -> Vec<ConfigRow> {
        let mut rows = Vec::new();
        for name in self.conf.doc.profiles() {
            let get = |o| self.conf.doc.get(Some(&name), o).unwrap_or_default();
            let (description, condition) = (get("profile-desc"), get("profile-cond"));
            let scope = Scope::Profile(name.clone());
            let options = self.set_rows(&scope);
            let empty = options.is_empty();
            rows.push(ConfigRow::Profile(ProfileRow { name, description, automatic: !condition.trim().is_empty(), condition }));
            rows.extend(options);
            if empty {
                rows.push(ConfigRow::Nothing { scope: scope.clone(), text: self.tr("MpvConfNoProfileOptions") });
            }
            rows.push(ConfigRow::Add { scope, text: self.tr("MpvConfAddOption") });
        }
        if rows.is_empty() {
            rows.push(ConfigRow::Nothing { scope: Scope::Top, text: self.tr("MpvConfNoProfiles") });
        }
        rows
    }

    fn script_option_rows(&self, script: &str) -> Vec<ConfigRow> {
        let scope = Scope::Script(script.to_owned());
        let pairs = self.opts.get(script).map(|f| f.doc.pairs()).unwrap_or_default();
        let mut rows: Vec<ConfigRow> = Vec::new();
        if pairs.is_empty() {
            rows.push(ConfigRow::Nothing { scope: scope.clone(), text: self.tr("MpvConfNoScriptOptions") });
        }
        for (n, (line, name, value)) in pairs.iter().enumerate() {
            rows.push(ConfigRow::Option(Box::new(OptionRow {
                at: Place { scope: scope.clone(), name: (*name).to_owned(), line: Some(*line) },
                yours: true,
                nth: pairs[..n].iter().filter(|(_, k, _)| k == name).count(),
                // (Nobody says what a script takes.)
                control: if matches!(*value, "yes" | "no") { Control::Flag } else { Control::Text { path: false } },
                value: (*value).to_owned(),
                default: None,
                range: None,
                step: 1.0,
                summary: self.tr_args("MpvConfScriptOptionLine", &[&format!("script-opts/{script}.conf"), &(line + 1).to_string()]),
                badge: String::new(),
                warning: String::new(),
                error: String::new(),
            })));
        }
        rows.push(ConfigRow::Add { scope, text: self.tr("MpvConfAddOption") });
        rows
    }

    fn option_sheet(&self) -> Option<OptionSheet> {
        let at = self.sheet.as_ref()?;
        let line = self.line_of(at);
        let written = line.and_then(|l| self.conf.doc.option(l));
        let row = self.option_row(&at.scope, written.map_or(&at.name, |o| &o.name), line, written.and_then(|o| o.value.as_deref()));
        let info = self.cat.resolve(&at.name);
        let kind = match info.map(OptionInfo::control) {
            None => "MpvConfTypeUnknown",
            Some(Control::Flag) => "MpvConfTypeFlag",
            Some(Control::Choice { .. }) => "MpvConfTypeChoice",
            Some(Control::Range { .. } | Control::Number { .. }) => "MpvConfTypeNumber",
            Some(Control::Text { path: true }) => "MpvConfTypePath",
            Some(Control::Text { path: false } | Control::Managed) => "MpvConfTypeText",
            Some(Control::List) => "MpvConfTypeList",
            Some(Control::KeyValue) => "MpvConfTypeKv",
        };
        let manual = self.cat.doc(&at.name).map(|d| d.body.clone()).filter(|b| !b.is_empty()).unwrap_or_else(|| self.tr("MpvConfNoDescription"));
        let first = match protected::reason(&at.name) {
            Some(why) => Some(self.tr_args("MpvConfManagedWhy", &[&self.tr(why)])),
            None if at.name == "profile" => Some(self.tr_args("MpvConfProfileOptionNote", &[&protected::PROTECTED_PROFILES.join(", ")])),
            None => None,
        };
        let entries = |c| if row.control == c { self.entries(at) } else { Vec::new() };
        let pairs = entries(Control::KeyValue).iter().map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        Some(OptionSheet {
            kind: self.tr(kind),
            text: first.map_or(manual.clone(), |f| format!("{f}\n\n{manual}")),
            effect: match row.control {
                Control::Managed => String::new(),
                _ if applies_on_next_file(&at.name) => self.tr("MpvConfEffectNextVideo"),
                _ => self.tr("MpvConfEffectNow"),
            },
            items: entries(Control::List),
            pairs,
            row,
        })
    }

    // --------------------------------------------------------------------------- the text

    fn problems(&self, found: &[Diag]) -> Vec<Problem> {
        found.iter().map(|d| Problem { line: d.line, error: d.error, text: self.tr_args("MpvConfLine", &[&(d.line + 1).to_string(), &self.render(&d.msg)]) }).collect()
    }

    fn editor(&mut self) -> Editor {
        fn of<D: super::page::Doc>(f: &File<D>) -> (String, PathBuf) {
            (f.doc.text(), f.path.clone())
        }
        let script = self.script.as_ref().and_then(|s| self.opts.get(s));
        let ((text, file), found, hint) = match (self.tab, script) {
            (ConfigTab::Bindings, _) => (of(&self.input), diagnostics::input(&self.input.doc, &self.cat), None),
            (ConfigTab::Scripts, Some(f)) => (of(f), diagnostics::script_opts(&f.doc), None),
            (ConfigTab::Scripts, None) => ((String::new(), self.dir.script_opts()), Vec::new(), Some(self.tr("MpvConfScriptTextHint"))),
            _ => (of(&self.conf), diagnostics::conf(&self.conf.doc, &self.cat), None),
        };
        if text != self.shown.text || file != self.shown.path {
            self.shown = super::page::Shown { text: text.clone(), path: file.clone(), version: self.shown.version + 1 };
        }
        let problems = self.problems(&found);
        Editor { text: text.into(), version: self.shown.version, file, hint, summary: self.count(problems.len(), PROBLEMS), problems }
    }

    // --------------------------------------------------------------------------- key bindings

    fn knows_key(&self, name: &str) -> bool {
        self.cat.is_key_name(name) || self.cat.keys.is_empty()
    }

    /// The first key of a binding, as mpv calls it.
    fn first_key(&self, key: &str, section: Option<&str>) -> Option<String> {
        if section.is_some_and(|s| !s.is_empty() && s != "default") {
            return None;
        }
        crate::video::user_mpv::keys::normalize_sequence(key, &|n| self.knows_key(n)).ok()?.into_iter().next()
    }

    /// The keys of the program that a video sees, in the order in which they are taken.
    pub fn app_shortcuts(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut add = |key: String, text: String| {
            if !out.iter().any(|(k, _)| *k == key) {
                out.push((key, text));
            }
        };
        let of = |groups: &'static [Group]| SHORTCUTS.iter().filter(move |s| groups.contains(&s.group) && self.shows.has(s));
        let name = |key: &str| crate::video::user_mpv::keys::normalize_key(key, &|n| self.knows_key(n));
        let (right, wheel) = self.mouse;
        for s in of(&[Group::Player]) {
            let text = match (s.key, wheel) {
                ("WHEEL_UP" | "WHEEL_DOWN", PlayerWheel::Nothing) => continue,
                ("WHEEL_UP", PlayerWheel::Skip) => "MpvConfAppSeekFwd",
                ("WHEEL_DOWN", PlayerWheel::Skip) => "MpvConfAppSeekBack",
                _ => s.text,
            };
            if let Some(k) = name(s.key) {
                add(k, self.tr(text));
            }
        }
        match right {
            PlayerRightClick::Nothing => {}
            PlayerRightClick::Menu => add("MBTN_RIGHT".into(), self.tr("MpvConfAppMenu")),
            PlayerRightClick::PlayPause => add("MBTN_RIGHT".into(), self.tr("MpvConfAppPlayPause")),
        }
        for d in 0..10 {
            add(d.to_string(), self.tr_args("MpvConfAppJump", &[&(d * 10).to_string()]));
        }
        for (key, text) in &self.more_keys {
            add(name(key).unwrap_or_else(|| key.clone()), text.clone());
        }
        for s in of(&[Group::Everywhere]) {
            if let Some(k) = name(s.key) {
                add(k, self.tr(s.text));
            }
        }
        out
    }

    fn replaces(&self, key: &str, section: Option<&str>) -> String {
        let first = self.first_key(key, section);
        self.app.iter().find(|(k, _)| Some(k) == first.as_ref()).map(|(_, text)| self.tr_args("MpvConfReplaces", &[text])).unwrap_or_default()
    }

    fn binding_rows(&self) -> Vec<BindingRow> {
        let found = diagnostics::input(&self.input.doc, &self.cat);
        let row = |(line, b): (usize, &crate::video::user_mpv::inputconf::Binding)| {
            let problem = |error| found.iter().find(|d| d.line == line).filter(|d| d.error == error).map(|d| self.render(&d.msg)).unwrap_or_default();
            BindingRow {
                line,
                key: b.key.clone(),
                command: b.command.clone(),
                section: b.section.clone().unwrap_or_else(|| "default".into()),
                comment: b.comment.clone().unwrap_or_default(),
                summary: summary_of(&b.command).1,
                replaces: self.replaces(&b.key, b.section.as_deref()),
                warning: problem(false),
                error: problem(true),
            }
        };
        self.input.doc.bindings().into_iter().map(row).collect()
    }

    fn app_keys(&self) -> Vec<AppKey> {
        let bound: HashSet<String> = self.input.doc.bindings().iter().filter_map(|(_, b)| self.first_key(&b.key, b.section.as_deref())).collect();
        self.app.iter().map(|(key, text)| AppKey { replaced: bound.contains(key), key: key.clone(), text: text.clone() }).collect()
    }

    fn binding_sheet(&self) -> Option<BindingSheet> {
        let b = self.bind.as_ref()?;
        let checked = self.check_binding(b);
        let (name, summary) = summary_of(&b.command);
        Some(BindingSheet {
            new: b.line.is_none(),
            title: self.tr(if b.line.is_none() { "MpvConfNewBinding" } else { "MpvConfEditBinding" }),
            key: b.key.clone(),
            command: b.command.clone(),
            section: b.section.clone(),
            comment: b.comment.clone(),
            version: self.bind_version,
            name,
            summary,
            arguments: self.arguments(),
            replaces: self.replaces(&b.key, Some(b.section.trim())),
            examples: EXAMPLES.iter().map(|(id, text, _)| (*id, self.tr(text))).collect(),
            can_save: checked.is_ok(),
            error: checked.err().unwrap_or_default(),
        })
    }

    // --------------------------------------------------------------------------- scripts

    fn script_rows(&self) -> Vec<ScriptRow> {
        let there = self.scripts.iter().filter(|(s, _)| !self.removed.contains(&s.file));
        there
            .map(|(s, saved)| ScriptRow {
                kind: self.tr(match s.kind {
                    ScriptKind::Lua => "MpvConfScriptKinds_lua",
                    ScriptKind::Js => "MpvConfScriptKinds_js",
                    ScriptKind::Folder => "MpvConfScriptKinds_folder",
                    ScriptKind::Other => "MpvConfScriptKinds_other",
                }),
                on: !self.disabled.contains(&s.name),
                options: self.count(self.opts.get(&s.name).map_or(*saved, |f: &File<ScriptOptsDoc>| f.doc.pairs().len()), SCRIPT_OPTIONS),
                name: s.name.clone(),
                file: s.file.clone(),
            })
            .collect()
    }

    // --------------------------------------------------------------------------- choices

    fn picker(&self) -> Option<Picker> {
        let (what, typed) = self.choosing.as_ref()?;
        let query = typed.trim().to_lowercase();
        let hit = |a: &str, b: &str| query.is_empty() || a.to_lowercase().contains(&query) || b.to_lowercase().contains(&query);
        let item = |id: &str, text: String| hit(id, &text).then(|| PickItem { id: id.to_owned(), title: id.to_owned(), text, chosen: false });
        let plain = |all: &[String]| all.iter().filter_map(|c| item(c, String::new())).collect::<Vec<_>>();
        // First what is called so, last what only speaks of it.
        let rank = |i: &PickItem| {
            let id = i.id.to_lowercase();
            if id == query { 0 } else if id.starts_with(&query) { 1 } else if id.contains(&query) { 2 } else { 3 }
        };
        // A value that is in no list can be given too.
        let mut free = true;
        let (title, mut items) = match what {
            Choosing::Value(at) => {
                let info = self.cat.resolve(&at.name);
                let now = self.value_of(at).or_else(|| info.map(|i| i.default.clone()));
                let mut items = info.map(|i| plain(&i.choices)).unwrap_or_default();
                // (Some profiles of mpv set what the program decides.)
                items.retain(|c| at.name != "profile" || !protected::is_protected_profile(&c.id));
                items.iter_mut().for_each(|c| c.chosen = Some(&c.id) == now.as_ref());
                (self.tr_args("MpvConfChooseValue", &[&at.name]), items)
            }
            Choosing::Option(scope) => {
                free = false;
                let set: HashSet<&str> = self.conf.doc.options_in(profile_of(scope)).into_iter().map(|(_, o)| self.cat.canonical(&o.name)).collect();
                let new = self.cat.options.keys().filter(|n| !protected::is_protected(n) && !set.contains(n.as_str()));
                let mut items: Vec<PickItem> = new.filter_map(|n| item(n, self.cat.doc(n).map(|d| d.summary.clone()).unwrap_or_default())).collect();
                items.sort_by_key(rank);
                items.truncate(OFFERED);
                let title = match scope {
                    Scope::Profile(name) => self.tr_args("MpvConfAddOptionTo", &[name]),
                    _ => self.tr("MpvConfAddOption"),
                };
                (title, items)
            }
            Choosing::Binding(Pick::Command) => {
                free = false;
                let summary = |n: &str| docs().commands.get(n).map(|d| d.summary.clone()).unwrap_or_default();
                (self.tr("MpvConfChooseCommand"), self.cat.commands.keys().filter_map(|n| item(n, summary(n))).collect())
            }
            Choosing::Binding(Pick::Key) => (self.tr("MpvConfChooseKey"), plain(&self.cat.keys)),
            Choosing::Binding(Pick::Argument(i)) if self.wants_property(*i) => {
                let mut names: Vec<&String> = self.cat.properties.iter().collect();
                names.sort();
                names.dedup();
                let summary = |n: &str| docs().properties.get(n).cloned().or_else(|| self.cat.doc(n).map(|d| d.summary.clone())).unwrap_or_default();
                (self.tr("MpvConfChooseProperty"), names.into_iter().filter_map(|n| item(n, summary(n))).collect())
            }
            Choosing::Binding(Pick::Argument(i)) => {
                let command = self.command().map(|c| c.name).unwrap_or_default();
                let arg = self.cat.commands.get(&command).and_then(|c| c.args.get(*i));
                (self.tr_args("MpvConfChooseValue", &[arg.map_or("", |a| &a.name)]), arg.map(|a| plain(&a.choices)).unwrap_or_default())
            }
        };
        if !query.is_empty() {
            items.sort_by_key(rank);
        }
        let own = typed.trim();
        if free && !own.is_empty() && !items.iter().any(|i| i.id == own) {
            items.insert(0, PickItem { id: own.to_owned(), title: self.tr_args("MpvConfUseValue", &[own]), ..Default::default() });
        }
        Some(Picker { title, query: typed.clone(), items })
    }

    fn question(&self) -> Option<ConfigQuestion> {
        let no = self.tr("ButtonCancel");
        let q = |title: &str, text: String, yes: &str| ConfigQuestion { title: self.tr(title), text, yes: self.tr(yes), no: no.clone(), ..Default::default() };
        Some(match self.asks.as_ref()? {
            Asks::Leave => ConfigQuestion { other: Some(self.tr("MpvConfDiscard")), ..q("MpvConfLeaveTitle", self.tr("MpvConfLeaveText"), "Save") },
            Asks::Reset => ConfigQuestion { deletes: true, ..q("MpvConfResetTitle", self.tr("MpvConfResetText"), "MpvConfReset") },
            Asks::NewProfile => ConfigQuestion { field: Some(self.tr("MpvConfProfileName")), ..q("MpvConfNewProfileTitle", String::new(), "ButtonOk") },
            Asks::DeleteProfile(name) => ConfigQuestion { deletes: true, ..q("MpvConfDeleteProfile", self.tr_args("MpvConfDeleteProfileText", &[name]), "Delete") },
            Asks::ScriptOption(_) => ConfigQuestion { field: Some(self.tr("MpvConfKey")), ..q("MpvConfAddOption", String::new(), "ButtonOk") },
            Asks::ReplaceScript { name, .. } => q("MpvConfReplaceScriptTitle", self.tr_args("MpvConfReplaceScriptText", &[name]), "MpvConfReplace"),
        })
    }
}

/// The first command of a binding, and what the manual says of it.
fn summary_of(command: &str) -> (String, String) {
    let first = parse_chain(command).ok().and_then(|c| c.into_iter().next()).map(|c| c.name).unwrap_or_default();
    let summary = docs().commands.get(&first).map(|d| d.summary.clone()).unwrap_or_default();
    (first, summary)
}

fn step(info: &OptionInfo) -> f64 {
    if matches!(info.ty.as_str(), "Integer" | "Integer64") {
        return 1.0;
    }
    match info.max.unwrap_or(1.0) - info.min.unwrap_or(0.0) {
        span if span <= 2.0 => 0.01,
        span if span <= 200.0 => 0.1,
        _ => 1.0,
    }
}
