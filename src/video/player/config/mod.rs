//! The page "Player configuration (mpv)": options, keys, scripts and profiles of the user's mpv
//! folder, each with controls or as the text of its file. Both sides edit the same lines, so
//! comments and order stay. Nothing is written before [`MpvConfig::save`]; then mpv takes over what
//! it can while it runs.
//!
//! What there is to draw stands in [`ConfigState`]. A field that has the keyboard keeps its own
//! text; the others show what the state says.

mod look;
mod page;
#[cfg(test)]
mod page_tests;
mod work;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::watch::Receiver;

use self::page::Page;
use super::Player;
use super::shortcuts::Shows;
pub use crate::video::user_mpv::catalog::Control;
use crate::video::user_mpv::keys::{KeyMods, Mouse};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfigTab {
    #[default]
    Options,
    Bindings,
    Scripts,
    Profiles,
}

impl ConfigTab {
    pub const ALL: [ConfigTab; 4] = [ConfigTab::Options, ConfigTab::Bindings, ConfigTab::Scripts, ConfigTab::Profiles];

    /// The text key of its name.
    pub fn title_key(self) -> &'static str {
        match self {
            ConfigTab::Options => "MpvConfTabOptions",
            ConfigTab::Bindings => "MpvConfTabBindings",
            ConfigTab::Scripts => "MpvConfTabScripts",
            ConfigTab::Profiles => "MpvConfTabProfiles",
        }
    }
}

/// The part of the files an option is written in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    /// `mpv.conf`, for every video.
    #[default]
    Top,
    Profile(String),
    /// The options of a script, in a file of its own.
    Script(String),
}

/// An option, for the commands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Place {
    pub scope: Scope,
    pub name: String,
    /// The line that sets it. None: it is not set.
    pub line: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigState {
    pub open: bool,
    pub tab: ConfigTab,
    /// This tab shows its file as text ([`Editor`]), else controls.
    pub text: bool,
    /// For [`MpvConfig::revert`] and [`MpvConfig::save`].
    pub dirty: bool,
    pub can_save: bool,
    /// The line beside them, and whether it is a warning.
    pub status: String,
    pub warns: bool,
    /// The user's mpv folder, with `scripts/` in it.
    pub folder: PathBuf,
    /// What the options are searched for.
    pub search: String,
    /// The options, the profiles, or the options of [`ConfigState::script`].
    pub rows: Arc<Vec<ConfigRow>>,
    pub bindings: Arc<Vec<BindingRow>>,
    /// Beside the bindings: what the program does with keys while a video plays.
    pub app_keys: Arc<Vec<AppKey>>,
    pub scripts: Arc<Vec<ScriptRow>>,
    /// The script whose options show.
    pub script: Option<String>,
    /// The script that was removed last ([`MpvConfig::undo_remove`]).
    pub undo: Option<String>,
    /// Scripts of some kind do not run in this mpv.
    pub note: Option<String>,
    pub editor: Option<Arc<Editor>>,
    pub jump: Option<Jump>,
    /// Over the page, from below to the top: everything about an option, a key binding, a choice, a
    /// question.
    pub option: Option<Arc<OptionSheet>>,
    pub binding: Option<Arc<BindingSheet>>,
    pub picker: Option<Arc<Picker>>,
    /// Waits for [`MpvConfig::answer`]. It can be there without the page (a reset).
    pub question: Option<Arc<ConfigQuestion>>,
}

impl ConfigState {
    /// The first row at or after this line of the file: where [`Jump`] goes among controls.
    pub fn row_at(&self, line: usize) -> Option<usize> {
        self.rows.iter().position(|r| r.line().is_some_and(|l| l >= line))
    }
}

/// The other side of the page opened at this line. Once for every `serial`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Jump {
    pub serial: u64,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConfigRow {
    /// "Your options", "All options", with how many there are.
    Title { name: String, count: String },
    /// Instead of rows.
    Nothing { scope: Scope, text: String },
    /// A group of options that opens ([`MpvConfig::toggle_group`]).
    Group { id: &'static str, name: String, count: usize, open: bool },
    Option(Box<OptionRow>),
    Profile(ProfileRow),
    /// "Add option" ([`MpvConfig::add_option`]).
    Add { scope: Scope, text: String },
}

impl ConfigRow {
    /// The same row keeps it while others come and go: with it a list can keep its place.
    pub fn id(&self) -> String {
        let scope = |s: &Scope| match s {
            Scope::Top => String::new(),
            Scope::Profile(p) => format!("[{p}]"),
            Scope::Script(s) => format!("{s}:"),
        };
        match self {
            ConfigRow::Title { name, .. } => format!("title {name}"),
            ConfigRow::Nothing { scope: s, .. } => format!("nothing {}", scope(s)),
            ConfigRow::Group { id, .. } => format!("group {id}"),
            // (One that is set stands twice: among the user's own, and in its group.)
            ConfigRow::Option(o) => format!("{} {}{}{}", if o.yours { "yours" } else { "option" }, scope(&o.at.scope), o.at.name, if o.nth > 0 { format!(" {}", o.nth) } else { String::new() }),
            ConfigRow::Profile(p) => format!("profile {}", p.name),
            ConfigRow::Add { scope: s, .. } => format!("add {}", scope(s)),
        }
    }

    /// The line of the file it stands for.
    pub fn line(&self) -> Option<usize> {
        match self {
            ConfigRow::Option(o) => o.at.line,
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionRow {
    pub at: Place,
    /// In the list of what is set, not in a group of all options.
    pub yours: bool,
    /// The same option was set so many times before in that list.
    pub nth: usize,
    pub control: Control,
    /// As it is set. Empty: not set.
    pub value: String,
    /// mpv's own value. None: nobody knows it.
    pub default: Option<String>,
    /// What a slider and a number go to, and their step.
    pub range: Option<(f64, f64)>,
    pub step: f64,
    pub summary: String,
    /// "Alias of …", "Deprecated".
    pub badge: String,
    /// It is written, but mpv or the program does not take it.
    pub warning: String,
    /// It cannot be saved so.
    pub error: String,
}

impl OptionRow {
    pub fn is_set(&self) -> bool {
        self.at.line.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileRow {
    pub name: String,
    pub description: String,
    pub condition: String,
    /// It has a condition: mpv applies it by itself.
    pub automatic: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BindingRow {
    pub line: usize,
    pub key: String,
    pub command: String,
    pub section: String,
    pub comment: String,
    /// What the command does.
    pub summary: String,
    /// "Replaces: … (app)".
    pub replaces: String,
    pub warning: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppKey {
    /// In mpv's notation.
    pub key: String,
    pub text: String,
    /// A binding of the user has it.
    pub replaced: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptRow {
    pub name: String,
    /// For [`MpvConfig::remove_script`].
    pub file: String,
    /// "Lua", "Folder".
    pub kind: String,
    pub on: bool,
    /// "3 options".
    pub options: String,
}

/// A file as text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Editor {
    pub text: Arc<str>,
    /// Another one: the text did not come from [`MpvConfig::edit`] and has to be shown.
    pub version: u64,
    pub file: PathBuf,
    /// Instead of the text: there is nothing to edit yet.
    pub hint: Option<String>,
    pub problems: Vec<Problem>,
    /// "2 problems".
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problem {
    /// The first is 0. [`line_start`] says where that is in the text.
    pub line: usize,
    pub error: bool,
    /// "Line 3: …"
    pub text: String,
}

/// Where a line begins, in bytes.
pub fn line_start(text: &str, line: usize) -> usize {
    if line == 0 { 0 } else { text.match_indices('\n').nth(line - 1).map_or(text.len(), |(i, _)| i + 1) }
}

/// Everything about an option.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionSheet {
    pub row: OptionRow,
    /// "Number", "Key / value list".
    pub kind: String,
    /// From the manual of mpv, and why the program decides it.
    pub text: String,
    /// When a change is seen. Empty: it has no effect.
    pub effect: String,
    /// Of a list.
    pub items: Vec<String>,
    /// Of an option made of names with values.
    pub pairs: Vec<(String, String)>,
}

/// A key binding while it is edited.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BindingSheet {
    /// "New key binding". It cannot be deleted.
    pub new: bool,
    pub title: String,
    pub key: String,
    pub command: String,
    pub section: String,
    pub comment: String,
    /// Another one: also the field with the keyboard shows the state.
    pub version: u64,
    /// The name of the command, and what it does.
    pub name: String,
    pub summary: String,
    /// Empty for several commands in one binding.
    pub arguments: Vec<Argument>,
    pub error: String,
    pub replaces: String,
    /// For [`MpvConfig::binding_example`].
    pub examples: Vec<(&'static str, String)>,
    pub can_save: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Argument {
    pub name: String,
    /// mpv's word for what it is: "String", "Time".
    pub kind: String,
    pub optional: bool,
    pub value: String,
    /// There is a list of values ([`Pick::Argument`]).
    pub choices: bool,
}

/// A field of [`BindingSheet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingField {
    Key,
    Command,
    Section,
    Comment,
    Argument(usize),
}

/// What a [`BindingSheet`] takes from a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Command,
    Key,
    Argument(usize),
}

/// What is pressed for a binding.
#[derive(Clone, Debug, PartialEq)]
pub enum Pressed {
    /// Named as for [`Key`](crate::video::user_mpv::forward::Key).
    Key(String),
    Button { button: Mouse, double: bool },
    /// Upwards and to the left are above 0.
    Wheel { dx: f32, dy: f32 },
}

/// A choice from a list with a search field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picker {
    pub title: String,
    pub query: String,
    pub items: Vec<PickItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickItem {
    /// For [`MpvConfig::pick`].
    pub id: String,
    pub title: String,
    pub text: String,
    pub chosen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigQuestion {
    pub title: String,
    pub text: String,
    /// It asks for a text, with this name.
    pub field: Option<String>,
    pub yes: String,
    /// A third button.
    pub other: Option<String>,
    pub no: String,
    /// Yes takes something away.
    pub deletes: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigAnswer {
    /// With the text it asked for.
    Yes(String),
    Other,
    No,
}

/// What the settings say beside the ways in: "3 options set".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigCounts {
    pub options: String,
    pub bindings: String,
    pub scripts: String,
    pub profiles: String,
    /// For "Open mpv folder".
    pub folder: PathBuf,
}

/// The page, from its first use on.
#[derive(Default)]
pub(super) struct Holder(RefCell<Option<Page>>);

/// The commands. Cloned as the player is.
#[derive(Clone)]
pub struct MpvConfig(pub(super) Player);

impl MpvConfig {
    pub fn watch(&self) -> Receiver<ConfigState> {
        self.0.shared.out.config.subscribe()
    }

    /// Which of the program's keys there are, for the list beside the bindings, and what else it
    /// has: keys in mpv's notation (`x`, `Ctrl+PGUP`) with what they do.
    pub fn keys(&self, shows: Shows, more: Vec<(String, String)>) {
        self.act(move |p| p.set_keys(shows, more));
    }

    /// As the files say now. None: the player is gone, or there is no mpv.
    pub async fn counts(&self) -> Option<ConfigCounts> {
        self.0.asks(work::counts).await
    }

    /// Asks whether `mpv.conf` and `input.conf` shall be emptied (each leaves a copy). How it went
    /// comes as [`PlayerEvent::Say`](super::PlayerEvent::Say); the counts are other ones then.
    pub fn reset(&self) {
        self.0.plays(|d| work::act(d, Page::ask_reset));
    }

    // ------------------------------------------------------------------------------ the page

    /// Reads the files and shows them. (Without mpv it says why it does not.)
    pub fn open(&self, tab: ConfigTab) {
        self.0.plays(move |d| work::open(d, tab));
    }

    /// Asks first when something is not saved.
    pub fn close(&self) {
        self.act(|p| p.close());
    }

    /// Closes what lies on top; the page last.
    pub fn back(&self) {
        self.act(|p| p.back());
    }

    pub fn select(&self, tab: ConfigTab) {
        self.act(move |p| p.select(tab));
    }

    /// Text or controls, for this tab. `at`: the line at the top of the list or the editor now
    /// ([`ConfigRow::line`]); the other side opens there.
    pub fn show_text(&self, on: bool, at: Option<usize>) {
        self.0.by_hand(move |d| work::show_text(d, on, at));
    }

    /// Writes what changed, and mpv takes it over. A file with errors is left as it was.
    pub fn save(&self) {
        self.0.by_hand(|d| {
            work::save(d);
        });
    }

    /// Back to what the files say.
    pub fn revert(&self) {
        self.0.by_hand(work::revert);
    }

    pub fn answer(&self, answer: ConfigAnswer) {
        self.0.by_hand(move |d| work::answer(d, answer));
    }

    // ------------------------------------------------------------------------------ options

    pub fn search(&self, text: String) {
        self.act(move |p| p.search(text));
    }

    pub fn toggle_group(&self, id: &'static str) {
        self.act(move |p| p.toggle_group(id));
    }

    /// A switch, a slider while it moves, a choice, a field that is left or ended with Enter. An
    /// empty field sets nothing that was not set.
    pub fn set(&self, at: Place, value: String) {
        self.act(move |p| p.set(&at, &value));
    }

    /// "Remove from the file".
    pub fn unset(&self, at: Place) {
        self.act(move |p| p.unset(&at));
    }

    /// The list of its values.
    pub fn choose(&self, at: Place) {
        self.act(move |p| p.choose(at));
    }

    /// Asks which one: with a list, for a script with a field.
    pub fn add_option(&self, scope: Scope) {
        self.act(move |p| p.add_option(scope));
    }

    /// Opens the sheet with everything about it.
    pub fn more(&self, at: Place) {
        self.act(move |p| p.more(at));
    }

    pub fn close_option(&self) {
        self.act(|p| p.close_option());
    }

    /// For the option in the sheet: its list.
    pub fn add_item(&self, text: String) {
        self.act(move |p| p.add_item(text));
    }

    pub fn remove_item(&self, index: usize) {
        self.act(move |p| p.remove_item(index));
    }

    /// Its names with values. One after the last is new; both empty takes it away.
    pub fn set_pair(&self, index: usize, name: String, value: String) {
        self.act(move |p| p.set_pair(index, &name, &value));
    }

    // ------------------------------------------------------------------------------ the text

    /// The whole text, whenever it changes. It is looked through after a short rest.
    pub fn edit(&self, text: String) {
        self.0.by_hand(move |d| work::edit(d, text));
    }

    // ------------------------------------------------------------------------------ lists to choose from

    pub fn picker_search(&self, text: String) {
        self.act(move |p| p.picker_search(text));
    }

    pub fn pick(&self, id: String) {
        self.act(move |p| p.pick(&id));
    }

    pub fn close_picker(&self) {
        self.act(|p| p.close_picker());
    }

    // ------------------------------------------------------------------------------ key bindings

    pub fn add_binding(&self) {
        self.act(|p| p.edit_binding(None));
    }

    pub fn edit_binding(&self, line: usize) {
        self.act(move |p| p.edit_binding(Some(line)));
    }

    pub fn remove_binding(&self, line: usize) {
        self.act(move |p| p.remove_binding(line));
    }

    /// While a field of the sheet is typed in.
    pub fn binding_field(&self, field: BindingField, text: String) {
        self.act(move |p| p.binding_field(field, text));
    }

    /// The key by pressing it.
    pub fn binding_pressed(&self, what: Pressed, mods: KeyMods) {
        self.act(move |p| p.binding_pressed(&what, mods));
    }

    pub fn binding_pick(&self, what: Pick) {
        self.act(move |p| p.binding_pick(what));
    }

    pub fn binding_example(&self, id: &'static str) {
        self.act(move |p| p.binding_example(id));
    }

    /// Into the list. (The file is written with [`MpvConfig::save`].)
    pub fn keep_binding(&self) {
        self.act(|p| p.keep_binding());
    }

    /// The one in the sheet.
    pub fn delete_binding(&self) {
        self.act(|p| p.delete_binding());
    }

    pub fn close_binding(&self) {
        self.act(|p| p.close_binding());
    }

    // ------------------------------------------------------------------------------ scripts

    pub fn switch_script(&self, name: String, on: bool) {
        self.act(move |p| p.switch_script(&name, on));
    }

    /// Shows the options of a script. None: the list again.
    pub fn script_options(&self, name: Option<String>) {
        self.act(move |p| p.script_options(name));
    }

    /// It goes to `scripts/.trash` when the page is saved.
    pub fn remove_script(&self, file: String) {
        self.act(move |p| p.remove_script(file));
    }

    pub fn undo_remove(&self) {
        self.act(|p| p.undo_remove());
    }

    /// Copies a script into the folder at once: a file, or with its `main.*` the folder it is in.
    /// Asks before it takes the place of another.
    pub fn add_script(&self, file: PathBuf) {
        self.0.by_hand(move |d| work::add_script(d, &file));
    }

    // ------------------------------------------------------------------------------ profiles

    /// Asks for its name.
    pub fn new_profile(&self) {
        self.act(|p| p.new_profile());
    }

    pub fn delete_profile(&self, name: String) {
        self.act(move |p| p.delete_profile(name));
    }

    pub fn describe_profile(&self, name: String, text: String) {
        self.act(move |p| p.profile_field(&name, "profile-desc", &text));
    }

    /// When mpv applies it by itself.
    pub fn profile_condition(&self, name: String, text: String) {
        self.act(move |p| p.profile_field(&name, "profile-cond", &text));
    }

    /// To what plays now, as the page has it, saved or not.
    pub fn apply_profile(&self, name: String) {
        self.0.by_hand(move |d| work::apply_profile(d, &name));
    }

    fn act(&self, f: impl FnOnce(&mut Page) + Send + 'static) {
        self.0.by_hand(move |d| work::act(d, f));
    }
}
