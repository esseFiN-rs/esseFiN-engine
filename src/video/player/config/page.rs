//! The page while it is open: the files as documents, and what is done to them. The documents are
//! the only thing that counts. What is on the screen is made of them each time ([`super::look`]).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{Argument, BindingField, ConfigTab, Jump, Pick, Place, Pressed, Scope};
use crate::settings::app::{PlayerRightClick, PlayerWheel};
use crate::text::Texts;
use crate::video::core::Task;
use crate::video::player::shortcuts::Shows;
use crate::video::user_mpv::catalog::{Catalog, Control};
use crate::video::user_mpv::conf::{ConfDoc, OptLine};
use crate::video::user_mpv::files::{self, Encoding, MpvDir, Script};
use crate::video::user_mpv::inputconf::{Binding, InputDoc, Kind, ParsedCommand, parse_chain};
use crate::video::user_mpv::keys::{self, KeyMods};
use crate::video::user_mpv::scriptopts::ScriptOptsDoc;
use crate::video::user_mpv::{diagnostics, protected};

/// Commands whose first argument is a property.
const PROPERTY_COMMANDS: &[&str] = &["set", "add", "cycle", "cycle-values", "multiply", "del", "change-list"];

/// What a new key binding can begin with: an id, a text key, the command.
pub const EXAMPLES: &[(&str, &str, &str)] = &[
    ("seekf", "MpvConfExSeekFwd", "seek 5"),
    ("seekb", "MpvConfExSeekBack", "seek -5"),
    ("sub", "MpvConfExCycleSub", "cycle sub"),
    ("audio", "MpvConfExCycleAudio", "cycle audio"),
    ("stats", "MpvConfExStats", "script-binding stats/display-stats-toggle"),
    ("shot", "MpvConfExScreenshot", "screenshot"),
    ("speed", "MpvConfExSpeed", "multiply speed 1.1"),
    ("subscale", "MpvConfExSubScale", "add sub-scale 0.1"),
    ("msg", "MpvConfExMessage", "show-text \"${filename}\""),
    ("deband", "MpvConfExDeband", "cycle deband"),
];

// ------------------------------------------------------------------------------- a file

pub trait Doc {
    fn parse(text: &str) -> Self;
    fn text(&self) -> String;
}

macro_rules! docs {
    ($($t:ty),*) => { $(impl Doc for $t {
        fn parse(text: &str) -> Self { <$t>::parse(text) }
        fn text(&self) -> String { <$t>::text(self) }
    })* };
}
docs!(ConfDoc, InputDoc, ScriptOptsDoc);

/// A file as it is edited, and as it is on the disk.
pub struct File<D> {
    pub path: PathBuf,
    pub doc: D,
    saved: String,
    encoding: Encoding,
}

impl<D: Doc> File<D> {
    pub fn read(path: PathBuf) -> Self {
        let (saved, encoding) = files::read_with(&path);
        Self { doc: D::parse(&saved), path, saved, encoding }
    }

    pub fn changed(&self) -> bool {
        self.doc.text() != self.saved
    }

    /// What somebody else wrote into the file meanwhile goes to the file that is returned.
    pub fn write(&mut self) -> std::io::Result<Option<PathBuf>> {
        let kept = match std::fs::read(&self.path).map(|bytes| files::decode(bytes).0) {
            Ok(text) if text != self.saved => Some(files::keep(&self.path)?),
            Ok(_) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            // It is there and cannot be read: nobody knows what would be lost.
            Err(e) => return Err(e),
        };
        let text = self.doc.text();
        files::write_with(&self.path, &text, self.encoding)?;
        self.saved = text;
        Ok(kept)
    }

    fn take(&mut self, text: &str) {
        if self.doc.text() != text {
            self.doc = D::parse(text);
        }
    }
}

// ------------------------------------------------------------------------------- the page

/// What a list to choose from is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Choosing {
    Value(Place),
    Option(Scope),
    Binding(Pick),
}

/// What a question is about.
#[derive(Clone, Debug, PartialEq)]
pub enum Asks {
    Leave,
    Reset,
    NewProfile,
    DeleteProfile(String),
    ScriptOption(String),
    ReplaceScript { from: PathBuf, name: String },
}

/// The binding in the sheet.
#[derive(Default)]
pub struct Bind {
    /// None: a new one.
    pub line: Option<usize>,
    pub key: String,
    pub command: String,
    pub section: String,
    pub comment: String,
}

/// What the text field shows.
#[derive(Default)]
pub struct Shown {
    pub text: String,
    pub version: u64,
    /// Which file it is of.
    pub path: PathBuf,
}

pub struct Page {
    pub texts: &'static Texts,
    pub cat: Rc<Catalog>,
    pub shows: Shows,
    /// The program's keys that are in no table of the engine.
    pub more_keys: Vec<(String, String)>,
    /// What the user chose for the mouse over a video.
    pub mouse: (PlayerRightClick, PlayerWheel),

    pub open: bool,
    pub tab: ConfigTab,
    as_text: [bool; 4],
    pub dir: MpvDir,
    pub conf: File<ConfDoc>,
    pub input: File<InputDoc>,
    /// The options of the scripts that were looked at.
    pub opts: BTreeMap<String, File<ScriptOptsDoc>>,
    /// What is in the folder, with the number of options of each.
    pub scripts: Vec<(Script, usize)>,
    pub disabled: Vec<String>,
    pub disabled_saved: Vec<String>,
    /// Files of scripts that go when the page is saved. The last comes back first.
    pub removed: Vec<String>,
    /// The program's keys while a video plays, in mpv's notation, and what they do.
    pub app: Vec<(String, String)>,

    pub search: String,
    pub groups: HashSet<&'static str>,
    pub script: Option<String>,
    /// How the last save ended, and whether it is a warning.
    pub last: Option<(String, bool)>,
    /// What was typed and not looked through yet.
    typed: Option<String>,
    pub rest: Option<Task>,
    pub shown: Shown,
    pub jump: Option<Jump>,
    jumps: u64,
    pub sheet: Option<Place>,
    pub bind: Option<Bind>,
    pub bind_version: u64,
    pub choosing: Option<(Choosing, String)>,
    pub asks: Option<Asks>,
}

/// A text for one line of a file.
fn one_line(text: &str) -> String {
    text.trim_end_matches(['\r', '\n']).replace(['\r', '\n'], " ")
}

/// Splits a list where it is not escaped. (The escapes stay.)
pub fn split_list(list: &str, at: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut escaped = false;
    for c in list.chars() {
        if c == at && !escaped {
            out.push(String::new());
            continue;
        }
        escaped = c == '\\' && !escaped;
        out.last_mut().unwrap().push(c);
    }
    out.retain(|s| !s.is_empty());
    out
}

/// An argument as it is written in a command.
pub fn quoted(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '#' | '`')) {
        return arg.to_owned();
    }
    format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Page {
    pub fn new(texts: &'static Texts) -> Self {
        let nowhere = PathBuf::new();
        Self {
            texts,
            cat: Rc::default(),
            shows: Shows::default(),
            more_keys: Vec::new(),
            mouse: Default::default(),
            open: false,
            tab: ConfigTab::default(),
            as_text: [false; 4],
            dir: MpvDir { root: nowhere.clone() },
            conf: File { path: nowhere.clone(), doc: ConfDoc::parse(""), saved: String::new(), encoding: Encoding::Utf8 },
            input: File { path: nowhere, doc: InputDoc::parse(""), saved: String::new(), encoding: Encoding::Utf8 },
            opts: BTreeMap::new(),
            scripts: Vec::new(),
            disabled: Vec::new(),
            disabled_saved: Vec::new(),
            removed: Vec::new(),
            app: Vec::new(),
            search: String::new(),
            groups: HashSet::new(),
            script: None,
            last: None,
            typed: None,
            rest: None,
            shown: Shown::default(),
            jump: None,
            jumps: 0,
            sheet: None,
            bind: None,
            bind_version: 0,
            choosing: None,
            asks: None,
        }
    }

    /// Everything as the folder has it. `as_text`: the tabs that show their file.
    pub fn load(&mut self, dir: MpvDir, disabled: Vec<String>, tab: ConfigTab, as_text: [bool; 4]) {
        let new = Page::new(self.texts);
        let old = std::mem::replace(self, new);
        self.cat = old.cat;
        self.shows = old.shows;
        self.more_keys = old.more_keys;
        self.mouse = old.mouse;
        // (What was unfolded stays so, and no text field takes an older text for the new one.)
        self.groups = old.groups;
        self.shown.version = old.shown.version;
        self.bind_version = old.bind_version;
        self.jumps = old.jumps;
        self.open = true;
        self.tab = tab;
        self.as_text = as_text;
        self.dir = dir;
        self.disabled_saved = disabled;
        self.disabled_saved.sort();
        self.read_again();
        self.app = self.app_shortcuts();
    }

    /// Back to the files.
    pub fn read_again(&mut self) {
        self.typed = None;
        self.rest = None;
        self.conf = File::read(self.dir.conf());
        self.input = File::read(self.dir.input());
        for (name, file) in &mut self.opts {
            *file = File::read(self.dir.script_opts_file(name));
        }
        self.disabled = self.disabled_saved.clone();
        self.removed.clear();
        self.last = None;
        self.look_for_scripts();
    }

    pub fn look_for_scripts(&mut self) {
        let count = |s: &Script| ScriptOptsDoc::parse(&files::read(&self.dir.script_opts_file(&s.name))).pairs().len();
        self.scripts = files::list_scripts(&self.dir).into_iter().map(|s| (count(&s), s)).map(|(n, s)| (s, n)).collect();
    }

    pub fn tr(&self, key: &str) -> String {
        self.texts.tr(key)
    }

    pub fn tr_args(&self, key: &str, args: &[&str]) -> String {
        self.texts.tr_args(key, args)
    }

    pub fn is_text(&self) -> bool {
        self.as_text[self.tab as usize]
    }

    // --------------------------------------------------------------------------- the frame

    pub fn close(&mut self) {
        if self.dirty() {
            self.asks = Some(Asks::Leave);
        } else {
            self.open = false;
        }
    }

    pub fn back(&mut self) {
        if self.asks.take().is_some() || self.choosing.take().is_some() || self.bind.take().is_some() || self.sheet.take().is_some() {
            return;
        }
        if self.tab == ConfigTab::Scripts && !self.is_text() && self.script.take().is_some() {
            return;
        }
        if self.open {
            self.close();
        }
    }

    pub fn select(&mut self, tab: ConfigTab) {
        self.tab = tab;
    }

    /// `at`: the line at the top of what is left.
    pub fn set_text(&mut self, on: bool, at: Option<usize>) {
        if self.is_text() == on {
            return;
        }
        self.as_text[self.tab as usize] = on;
        if let Some(line) = at.filter(|l| *l > 0) {
            self.jumps += 1;
            self.jump = Some(Jump { serial: self.jumps, line });
        }
    }

    /// The text side of the scripts is about one of them: the first, when none is open.
    pub fn settle(&mut self) {
        if self.tab == ConfigTab::Scripts && self.is_text() && self.script.is_none() {
            let first = self.scripts.iter().find(|(s, _)| !self.removed.contains(&s.file)).map(|(s, _)| s.name.clone());
            self.script_options(first);
        }
    }

    pub fn set_keys(&mut self, shows: Shows, more: Vec<(String, String)>) {
        self.shows = shows;
        self.more_keys = more;
        self.app = self.app_shortcuts();
    }

    pub fn ask_reset(&mut self) {
        self.asks = Some(Asks::Reset);
    }

    // --------------------------------------------------------------------------- the text

    /// The text as it is typed. It becomes the document with [`flush`](Self::flush).
    pub fn type_text(&mut self, text: String) {
        if self.is_text() {
            self.typed = Some(text);
        }
    }

    pub fn flush(&mut self) {
        self.rest = None;
        let Some(text) = self.typed.take() else { return };
        // (Nobody has to be shown what he typed.)
        self.shown.text = text.clone();
        match (self.tab, &self.script) {
            (ConfigTab::Bindings, _) => self.input.take(&text),
            (ConfigTab::Scripts, Some(name)) => {
                if let Some(f) = self.opts.get_mut(name) {
                    f.take(&text);
                }
            }
            (ConfigTab::Scripts, None) => {}
            _ => self.conf.take(&text),
        }
    }

    // --------------------------------------------------------------------------- what is changed

    pub fn dirty(&self) -> bool {
        self.conf.changed() || self.input.changed() || self.others_changed()
    }

    fn others_changed(&self) -> bool {
        self.disabled != self.disabled_saved || !self.removed.is_empty() || self.opts.values().any(File::changed)
    }

    /// The number of errors in `mpv.conf` and `input.conf`.
    pub fn errors(&self) -> [(&'static str, usize); 2] {
        let count = |all: Vec<diagnostics::Diag>| all.iter().filter(|d| d.error).count();
        [("mpv.conf", count(diagnostics::conf(&self.conf.doc, &self.cat))), ("input.conf", count(diagnostics::input(&self.input.doc, &self.cat)))]
    }

    /// The changed files that are not saved because of their errors. The others can be.
    pub fn blocked(&self) -> Vec<&'static str> {
        let changed = [self.conf.changed(), self.input.changed()];
        self.errors().into_iter().zip(changed).filter(|((_, errors), changed)| *changed && *errors > 0).map(|((name, _), _)| name).collect()
    }

    /// There is something that can be written.
    pub fn can_save(&self) -> bool {
        let blocked = self.blocked();
        let file = |changed: bool, name| changed && !blocked.contains(&name);
        file(self.conf.changed(), "mpv.conf") || file(self.input.changed(), "input.conf") || self.others_changed()
    }

    // --------------------------------------------------------------------------- options

    pub fn search(&mut self, text: String) {
        self.search = text;
    }

    pub fn toggle_group(&mut self, id: &'static str) {
        if !self.groups.remove(id) {
            self.groups.insert(id);
        }
    }

    /// The line that sets an option: the one it says if that still does, else the last one.
    pub fn line_of(&self, at: &Place) -> Option<usize> {
        let find = |all: Vec<usize>| all.iter().find(|i| Some(**i) == at.line).or(all.last()).copied();
        if let Scope::Script(script) = &at.scope {
            let pairs = self.opts.get(script)?.doc.pairs();
            return find(pairs.iter().filter(|(_, k, _)| *k == at.name).map(|(i, _, _)| *i).collect());
        }
        let is = |o: &OptLine| o.name == at.name || self.cat.canonical(&o.name) == at.name;
        find(self.conf.doc.options_in(profile_of(&at.scope)).into_iter().filter(|(_, o)| is(o)).map(|(i, _)| i).collect())
    }

    /// How an option is set. A flag alone is "yes", and `no-` before it "no".
    pub fn value_of(&self, at: &Place) -> Option<String> {
        let line = self.line_of(at)?;
        if let Scope::Script(script) = &at.scope {
            return self.opts.get(script)?.doc.pairs().into_iter().find(|(i, _, _)| *i == line).map(|(_, _, v)| v.to_owned());
        }
        let o = self.conf.doc.option(line)?;
        Some(o.value.clone().unwrap_or_else(|| if self.cat.negated_flag(&o.name).is_some() { "no" } else { "yes" }.into()))
    }

    pub fn set(&mut self, at: &Place, value: &str) {
        let (line, value) = (self.line_of(at), one_line(value));
        if let Scope::Script(script) = &at.scope {
            if let Some(f) = self.opts.get_mut(script) {
                f.doc.set(line, &at.name, &value);
            }
            return;
        }
        if protected::is_protected(&at.name) {
            return;
        }
        match line {
            Some(i) => {
                let Some(o) = self.conf.doc.option(i) else { return };
                if o.value.as_deref() == Some(&value) {
                    return;
                }
                if o.name == at.name {
                    self.conf.doc.set_value(i, &value);
                } else {
                    // `no-x` becomes `x=value`: mpv does not take `no-x=yes`.
                    self.conf.doc.rewrite_option(i, &at.name, &value);
                }
            }
            None if value.is_empty() => {}
            None => {
                self.conf.doc.add_option(profile_of(&at.scope), &at.name, Some(&value));
            }
        }
    }

    pub fn unset(&mut self, at: &Place) {
        let Some(line) = self.line_of(at) else { return };
        match &at.scope {
            Scope::Script(script) => {
                if let Some(f) = self.opts.get_mut(script) {
                    f.doc.remove_line(line);
                }
            }
            _ => self.conf.doc.remove_line(line),
        }
    }

    pub fn choose(&mut self, at: Place) {
        self.choosing = Some((Choosing::Value(at), String::new()));
    }

    pub fn add_option(&mut self, scope: Scope) {
        match scope {
            Scope::Script(script) => self.asks = Some(Asks::ScriptOption(script)),
            _ => self.choosing = Some((Choosing::Option(scope), String::new())),
        }
    }

    pub fn more(&mut self, at: Place) {
        // (Nobody knows more about the options of a script.)
        if !matches!(at.scope, Scope::Script(_)) {
            self.sheet = Some(at);
        }
    }

    pub fn close_option(&mut self) {
        self.sheet = None;
    }

    /// What stands between the entries of the list in the sheet.
    fn separator(&self, name: &str) -> char {
        self.cat.resolve(name).map_or(',', |o| o.separator())
    }

    pub fn entries(&self, at: &Place) -> Vec<String> {
        split_list(&self.value_of(at).unwrap_or_default(), self.separator(&at.name))
    }

    fn change_entries(&mut self, change: impl FnOnce(&mut Vec<String>)) {
        let Some(at) = self.sheet.clone() else { return };
        let mut entries = self.entries(&at);
        change(&mut entries);
        entries.retain(|e| !e.is_empty());
        if entries.is_empty() {
            self.unset(&at);
        } else {
            self.set(&at, &entries.join(&self.separator(&at.name).to_string()));
        }
    }

    pub fn add_item(&mut self, text: String) {
        self.change_entries(|e| e.push(text.trim().to_owned()));
    }

    pub fn remove_item(&mut self, index: usize) {
        self.change_entries(|e| {
            if index < e.len() {
                e.remove(index);
            }
        });
    }

    pub fn set_pair(&mut self, index: usize, name: &str, value: &str) {
        let pair = if name.is_empty() && value.is_empty() { String::new() } else { format!("{name}={value}") };
        self.change_entries(|e| match e.get_mut(index) {
            Some(old) => *old = pair,
            None => e.push(pair),
        });
    }

    // --------------------------------------------------------------------------- choices

    pub fn picker_search(&mut self, text: String) {
        if let Some((_, query)) = &mut self.choosing {
            *query = text;
        }
    }

    pub fn close_picker(&mut self) {
        self.choosing = None;
    }

    pub fn pick(&mut self, id: &str) {
        let Some((what, _)) = self.choosing.take() else { return };
        match what {
            Choosing::Value(at) => self.set(&at, id),
            Choosing::Option(scope) => {
                let default = self.cat.resolve(id).map(|o| o.default.clone()).filter(|d| !d.is_empty());
                self.conf.doc.add_option(profile_of(&scope), id, Some(default.as_deref().unwrap_or("yes")));
            }
            Choosing::Binding(Pick::Command) => self.fill_binding(|b| b.command = id.to_owned()),
            Choosing::Binding(Pick::Key) => self.fill_binding(|b| b.key = id.to_owned()),
            Choosing::Binding(Pick::Argument(i)) => {
                self.set_argument(i, id);
                self.bind_version += 1;
            }
        }
    }

    // --------------------------------------------------------------------------- key bindings

    pub fn edit_binding(&mut self, line: Option<usize>) {
        let old = line.and_then(|l| self.input.doc.lines.get(l)).and_then(|l| match &l.kind {
            Kind::Binding(b) => Some(b.clone()),
            _ => None,
        });
        let bind = old.map(|b| Bind { line, key: b.key, command: b.command, section: b.section.unwrap_or_default(), comment: b.comment.unwrap_or_default() });
        self.bind = Some(bind.unwrap_or_default());
        self.bind_version += 1;
    }

    pub fn remove_binding(&mut self, line: usize) {
        if matches!(self.input.doc.lines.get(line), Some(l) if matches!(l.kind, Kind::Binding(_))) {
            self.input.doc.remove_line(line);
        }
    }

    /// Changes the sheet from somewhere else than its fields.
    fn fill_binding(&mut self, change: impl FnOnce(&mut Bind)) {
        if let Some(b) = &mut self.bind {
            change(b);
            self.bind_version += 1;
        }
    }

    pub fn binding_field(&mut self, field: BindingField, text: String) {
        let text = one_line(&text);
        let Some(b) = &mut self.bind else { return };
        match field {
            BindingField::Key => b.key = text,
            BindingField::Command => b.command = text,
            BindingField::Section => b.section = text,
            BindingField::Comment => b.comment = text,
            BindingField::Argument(i) => self.set_argument(i, &text),
        }
    }

    pub fn binding_pressed(&mut self, what: &Pressed, mods: KeyMods) {
        let name = match what {
            Pressed::Key(name) => keys::from_name(name, mods),
            Pressed::Button { button, double } => Some(keys::mouse_button(*button, *double, mods)),
            Pressed::Wheel { dx, dy } => keys::wheel(*dx, *dy, mods),
        };
        if let Some(name) = name {
            self.fill_binding(|b| b.key = name);
        }
    }

    pub fn binding_pick(&mut self, what: Pick) {
        if self.bind.is_some() {
            self.choosing = Some((Choosing::Binding(what), String::new()));
        }
    }

    pub fn binding_example(&mut self, id: &str) {
        if let Some((_, _, command)) = EXAMPLES.iter().find(|(e, _, _)| *e == id) {
            self.fill_binding(|b| b.command = (*command).to_owned());
        }
    }

    /// The command in the sheet, if it is a single one.
    pub fn command(&self) -> Option<ParsedCommand> {
        let mut chain = parse_chain(&self.bind.as_ref()?.command).ok()?;
        (chain.len() == 1).then(|| chain.remove(0))
    }

    fn set_argument(&mut self, index: usize, value: &str) {
        let Some(mut c) = self.command() else { return };
        if c.args.len() <= index {
            c.args.resize(index + 1, String::new());
        }
        c.args[index] = value.to_owned();
        while c.args.last().is_some_and(String::is_empty) {
            c.args.pop();
        }
        let words = c.prefixes.into_iter().chain([c.name]).chain(c.args.iter().map(|a| quoted(a)));
        let command = words.collect::<Vec<_>>().join(" ");
        if let Some(b) = &mut self.bind {
            b.command = command;
        }
    }

    pub fn wants_property(&self, index: usize) -> bool {
        index == 0 && self.command().is_some_and(|c| PROPERTY_COMMANDS.contains(&c.name.as_str()))
    }

    pub fn arguments(&self) -> Vec<Argument> {
        let Some(c) = self.command() else { return Vec::new() };
        let Some(info) = self.cat.commands.get(&c.name) else { return Vec::new() };
        let one = |(i, a): (usize, &crate::video::user_mpv::catalog::ArgInfo)| Argument {
            name: a.name.clone(),
            kind: a.ty.clone(),
            optional: a.optional,
            value: c.args.get(i).cloned().unwrap_or_default(),
            choices: self.wants_property(i) || !a.choices.is_empty(),
        };
        info.args.iter().enumerate().map(one).collect()
    }

    /// Whether the binding in the sheet can be kept. What is wrong stays away while a field is
    /// still empty.
    pub fn check_binding(&self, b: &Bind) -> Result<(), String> {
        let (key, command) = (b.key.trim(), b.command.trim());
        if key.is_empty() || command.is_empty() {
            return Err(String::new());
        }
        diagnostics::binding(&self.cat, key, command).map_err(|m| self.render(&m))
    }

    pub fn keep_binding(&mut self) {
        let Some(b) = self.bind.take() else { return };
        if self.check_binding(&b).is_err() {
            self.bind = Some(b);
            return;
        }
        let given = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        let section = given(&b.section).filter(|s| s != "default");
        let binding = Binding { key: b.key.trim().into(), section, command: b.command.trim().into(), comment: given(&b.comment) };
        self.input.doc.set_binding(b.line, &binding);
    }

    pub fn delete_binding(&mut self) {
        if let Some(line) = self.bind.take().and_then(|b| b.line) {
            self.remove_binding(line);
        }
    }

    pub fn close_binding(&mut self) {
        self.bind = None;
    }

    // --------------------------------------------------------------------------- scripts

    pub fn switch_script(&mut self, name: &str, on: bool) {
        self.disabled.retain(|n| n != name);
        if !on {
            self.disabled.push(name.to_owned());
        }
        self.disabled.sort();
    }

    pub fn script_options(&mut self, name: Option<String>) {
        if let Some(name) = &name
            && !self.opts.contains_key(name)
        {
            self.opts.insert(name.clone(), File::read(self.dir.script_opts_file(name)));
        }
        self.script = name;
    }

    pub fn remove_script(&mut self, file: String) {
        if self.removed.contains(&file) {
            return;
        }
        if self.scripts.iter().any(|(s, _)| s.file == file && Some(&s.name) == self.script.as_ref()) {
            self.script = None;
        }
        self.removed.push(file);
    }

    pub fn undo_remove(&mut self) {
        self.removed.pop();
    }

    // --------------------------------------------------------------------------- profiles

    pub fn new_profile(&mut self) {
        self.asks = Some(Asks::NewProfile);
    }

    pub fn delete_profile(&mut self, name: String) {
        self.asks = Some(Asks::DeleteProfile(name));
    }

    pub fn profile_field(&mut self, profile: &str, option: &str, text: &str) {
        let text = one_line(text);
        if text.is_empty() {
            self.conf.doc.remove_option(Some(profile), option);
        } else if self.conf.doc.profiles().iter().any(|p| p == profile) {
            self.conf.doc.set_option(Some(profile), option, &text);
        }
    }

    // --------------------------------------------------------------------------- answers

    /// The answers that only change the documents.
    pub fn answered(&mut self, what: Asks, text: &str) {
        match what {
            Asks::NewProfile => {
                let name = one_line(text).replace(['[', ']'], "").trim().to_owned();
                if !name.is_empty() && name != "default" && !self.conf.doc.profiles().contains(&name) {
                    self.conf.doc.add_profile(&name);
                }
            }
            Asks::DeleteProfile(name) => self.conf.doc.delete_profile(&name),
            Asks::ScriptOption(script) => {
                let name = one_line(text).replace('=', "").trim().to_owned();
                if !name.is_empty()
                    && let Some(f) = self.opts.get_mut(&script)
                {
                    f.doc.set(None, &name, "");
                }
            }
            Asks::Leave | Asks::Reset | Asks::ReplaceScript { .. } => {}
        }
    }

    /// The control of an option.
    pub fn control(&self, name: &str) -> Control {
        if protected::is_protected(name) {
            return Control::Managed;
        }
        self.cat.resolve(name).map_or(Control::Text { path: false }, |o| o.control())
    }
}

pub fn profile_of(scope: &Scope) -> Option<&str> {
    match scope {
        Scope::Profile(p) => Some(p),
        _ => None,
    }
}

/// What to copy when this file is chosen: the `main` file of a script made of several stands for
/// its folder, if that looks like one. (Downloads can have a `main.lua` too.)
pub fn script_source(file: &Path, scripts: &Path) -> PathBuf {
    const MANY: usize = 200;
    const LARGE: u64 = 20 << 20;
    fn small(dir: &Path, files: &mut usize, bytes: &mut u64) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else { return false };
        for e in entries.flatten() {
            *files += 1;
            *bytes += e.metadata().map_or(0, |m| if m.is_file() { m.len() } else { 0 });
            if *files > MANY || *bytes > LARGE || e.file_type().is_ok_and(|t| t.is_dir()) && !small(&e.path(), files, bytes) {
                return false;
            }
        }
        true
    }
    let folder = file.parent().filter(|_| file.file_stem().is_some_and(|s| s == "main"));
    match folder {
        Some(f) if !scripts.starts_with(f) && f.file_name().is_some() && small(f, &mut 0, &mut 0) => f.to_owned(),
        _ => file.to_owned(),
    }
}
