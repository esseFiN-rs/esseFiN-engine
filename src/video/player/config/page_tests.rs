use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::page::{Page, quoted, script_source, split_list};
use super::*;
use crate::settings::app::{PlayerRightClick, PlayerWheel};
use crate::text::Texts;
use crate::video::player::shortcuts::Shows;
use crate::video::user_mpv::catalog::tests::fake;
use crate::video::user_mpv::files::{self, MpvDir};

const CONF: &str = "# mine\nosd-level=1\nvideo-sync=display-resample\nvolume=1200\nalang=jpn,eng\nvo=gpu\n\n[anime]\nprofile-desc=\"Anime\"\nprofile-cond=width >= 1920\nsub-scale=1.2\n";
const INPUT: &str = "RIGHT seek 5 # forward\nF1 show-text \"hello\"\nc frobnicate\ng-a show-text seq\n";

/// The page with files of its own.
struct Desk {
    page: Page,
    state: ConfigState,
    root: PathBuf,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Desk {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!("essefin-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = MpvDir::new(&root);
        dir.ensure().unwrap();
        for (file, text) in files {
            std::fs::write(dir.root.join(file), text).unwrap();
        }
        let texts: &'static Texts = Box::leak(Box::new(Texts::with_os_locale(Some("en-us"), Some("en-US"))));
        let mut page = Page::new(texts);
        page.cat = Rc::new(fake());
        page.load(dir, Vec::new(), ConfigTab::Options, [false; 4]);
        let state = page.state(&ConfigState::default());
        Self { page, state, root }
    }

    fn with_both(name: &str) -> Self {
        Self::new(name, &[("mpv.conf", CONF), ("input.conf", INPUT)])
    }

    fn does(&mut self, f: impl FnOnce(&mut Page)) -> &ConfigState {
        self.page.flush();
        f(&mut self.page);
        self.state = self.page.state(&self.state);
        &self.state
    }

    fn option(&self, name: &str) -> OptionRow {
        let found = self.state.rows.iter().rev().find_map(|r| match r {
            ConfigRow::Option(o) if o.at.name == name => Some((**o).clone()),
            _ => None,
        });
        found.unwrap_or_else(|| panic!("no {name}"))
    }

    fn conf(&self) -> String {
        self.page.conf.doc.text()
    }
}

fn top(name: &str) -> Place {
    Place { name: name.into(), ..Default::default() }
}

fn ids(s: &ConfigState) -> Vec<String> {
    s.rows.iter().map(ConfigRow::id).collect()
}

#[test]
fn the_options_are_what_is_set_and_then_all_in_groups() {
    let mut d = Desk::with_both("options");
    assert_eq!(ids(&d.state)[..7], ["title Your options", "yours osd-level", "yours video-sync", "yours volume", "yours alang", "yours vo", "title All options"]);
    let ConfigRow::Title { count, .. } = &d.state.rows[0] else { panic!() };
    assert_eq!(count, "5 options set");
    assert!(d.state.rows[7..].iter().all(|r| matches!(r, ConfigRow::Group { open: false, .. })));

    let volume = d.option("volume");
    assert_eq!((volume.at.line, volume.value.as_str(), volume.control), (Some(3), "1200", Control::Range { integer: false }));
    assert_eq!((volume.range, volume.default.as_deref(), volume.step), (Some((-1.0, 1000.0)), Some("100"), 1.0));
    assert_eq!(volume.error, "“volume” must be -1–1000");
    let vo = d.option("vo");
    assert_eq!((vo.control, vo.warning.as_str()), (Control::Managed, "“vo” is managed by esseFiN and ignored"));
    assert!(d.option("osd-level").warning.contains("Unknown option"));

    // A group shows what is not set too, and the same option as above with its line.
    d.does(|p| p.toggle_group("audio"));
    let again = d.option("volume");
    assert!(!again.yours && again.at.line == Some(3) && ids(&d.state).contains(&"option volume".to_owned()));
    d.does(|p| p.toggle_group("video"));
    let brightness = ids(&d.state);
    d.does(|p| p.set(&top("fullscreen"), "yes"));
    assert!(d.conf().contains("vo=gpu\nfullscreen=yes\n\n[anime]"));
    assert_eq!(ids(&d.state).len(), brightness.len() + 1, "one more of the user's own, the others keep their names");
    assert!(brightness.iter().all(|id| ids(&d.state).contains(id)));
}

#[test]
fn a_search_finds_names_first() {
    let mut d = Desk::with_both("search");
    d.does(|p| p.search(" Volume ".into()));
    let names: Vec<_> = d.state.rows.iter().filter_map(|r| if let ConfigRow::Option(o) = r { Some(o.at.name.as_str()) } else { None }).collect();
    assert_eq!(names[0], "volume");
    let ConfigRow::Title { name, count } = &d.state.rows[0] else { panic!() };
    assert_eq!((name.as_str(), count.contains("option")), ("Search results", true));
    assert_eq!(d.option("volume").value, "1200");
    d.does(|p| p.search("nothing is called so".into()));
    assert_eq!(d.state.rows.len(), 2);
    assert!(matches!(&d.state.rows[1], ConfigRow::Nothing { text, .. } if text == "No option matches “nothing is called so”."));
}

#[test]
fn values_are_set_where_they_stand() {
    let mut d = Desk::new("set", &[("mpv.conf", "no-fullscreen # never\n--volume=\"80\"\nvolume=90\n")]);
    let full = d.option("fullscreen");
    assert_eq!((full.value.as_str(), full.control, full.error.as_str()), ("no", Control::Flag, ""));
    d.does(|p| p.set(&full.at, "yes"));
    assert!(d.conf().starts_with("fullscreen=yes # never\n"));
    // The same option twice: each row is about its own line, a place without one about the last.
    assert_eq!(ids(&d.state)[1..4], ["yours fullscreen", "yours volume", "yours volume 1"]);
    d.does(|p| p.set(&Place { line: Some(1), ..top("volume") }, "70"));
    d.does(|p| p.set(&top("volume"), "95"));
    assert!(d.conf().contains("--volume=\"70\"\nvolume=95\n"));
    // Nothing comes into the file from a field that was left empty, nor a line of its own.
    let before = d.conf();
    d.does(|p| p.set(&top("title"), ""));
    d.does(|p| p.set(&top("vo"), "x11"));
    assert_eq!(d.conf(), before);
    d.does(|p| p.set(&top("title"), "a\nvo=x11\n"));
    assert!(d.conf().ends_with("title=\"a vo=x11\"\n") || d.conf().ends_with("title=a vo=x11\n"), "{}", d.conf());
    d.does(|p| p.unset(&top("title")));
    assert_eq!(d.conf(), before);
    // A row whose line went meanwhile does not take another option with it.
    d.does(|p| p.unset(&Place { line: Some(0), ..top("volume") }));
    assert_eq!(d.conf(), "fullscreen=yes # never\n--volume=\"70\"\n");
}

#[test]
fn the_state_of_the_files_is_said() {
    let mut d = Desk::with_both("status");
    assert_eq!((d.state.status.as_str(), d.state.warns, d.state.dirty, d.state.can_save), ("mpv.conf, input.conf has lines mpv skips. See the problems in Text view", true, false, false));
    d.does(|p| p.set(&top("volume"), "1100"));
    assert_eq!((d.state.status.as_str(), d.state.dirty, d.state.can_save), ("Fix the errors in mpv.conf to save it", true, false));
    // The other files can be saved all the same.
    d.does(|p| p.switch_script("a", false));
    assert!(d.state.can_save);
    d.does(|p| p.set(&top("volume"), "100"));
    assert_eq!((d.state.status.as_str(), d.state.warns, d.state.can_save), ("Unsaved changes", false, true));
    d.does(|p| p.set(&top("volume"), "1200"));
    d.does(|p| p.switch_script("a", true));
    assert!(!d.state.dirty, "as it was");
    d.does(Page::close);
    assert_eq!(d.state, ConfigState::default());

    let mut d = Desk::new("status-2", &[]);
    assert_eq!(d.state.status, "No unsaved changes");
    d.does(|p| p.set(&top("volume"), "100"));
    d.does(Page::close);
    let q = d.state.question.clone().unwrap();
    assert_eq!((q.title.as_str(), q.yes.as_str(), q.other.as_deref(), q.no.as_str()), ("Save your changes?", "Save", Some("Discard"), "Cancel"));
    assert!(d.state.open);
}

#[test]
fn everything_about_an_option() {
    let mut d = Desk::with_both("sheet");
    d.does(|p| p.more(top("alang")));
    let s = d.state.option.clone().unwrap();
    assert_eq!((s.kind.as_str(), s.effect.as_str(), s.items.as_slice()), ("List", "Applies to the next video", ["jpn".to_owned(), "eng".into()].as_slice()));
    assert!(s.text.len() > s.row.summary.len(), "the whole text of the manual");
    d.does(|p| p.add_item(" ger ".into()));
    d.does(|p| p.remove_item(0));
    assert!(d.conf().contains("alang=eng,ger\n"));
    d.does(|p| p.remove_item(1));
    d.does(|p| p.remove_item(0));
    assert!(!d.conf().contains("alang") && d.state.option.as_ref().unwrap().items.is_empty());
    d.does(|p| p.add_item("fre".into()));
    assert!(d.conf().contains("alang=fre\n"));

    d.does(|p| p.more(top("script-opts")));
    d.does(|p| p.set_pair(0, "osc-layout", "box"));
    d.does(|p| p.set_pair(1, "a", "1"));
    d.does(|p| p.set_pair(0, "osc-layout", "bottombar"));
    assert_eq!(d.state.option.as_ref().unwrap().pairs, [("osc-layout".to_owned(), "bottombar".to_owned()), ("a".into(), "1".into())]);
    d.does(|p| p.set_pair(0, "", ""));
    assert!(d.conf().contains("script-opts=a=1\n"));

    d.does(|p| p.more(top("vo")));
    let s = d.state.option.clone().unwrap();
    assert!(s.text.starts_with("Managed by esseFiN: The Video output setting chooses"), "{}", s.text);
    assert_eq!((s.effect.as_str(), s.row.control), ("", Control::Managed));
    d.does(Page::back);
    assert!(d.state.option.is_none() && d.state.open);
}

#[test]
fn a_list_of_files_is_written_like_a_path() {
    let mut cat = fake();
    let mut shaders = cat.options["alang"].clone();
    (shaders.name, shaders.expects_file) = ("glsl-shaders".into(), true);
    cat.options.insert("glsl-shaders".into(), shaders);
    let mut d = Desk::new("paths", &[]);
    d.page.cat = Rc::new(cat);
    d.does(|p| p.more(top("glsl-shaders")));
    d.does(|p| p.add_item("/a,b.glsl".into()));
    d.does(|p| p.add_item("/c.glsl".into()));
    let between = if cfg!(windows) { ';' } else { ':' };
    assert_eq!(d.conf(), format!("glsl-shaders=/a,b.glsl{between}/c.glsl\n"));
    assert_eq!(d.state.option.as_ref().unwrap().items, ["/a,b.glsl", "/c.glsl"]);
}

#[test]
fn values_and_options_are_chosen_from_lists() {
    let mut d = Desk::with_both("picker");
    let at = d.option("video-sync").at;
    d.does(|p| p.choose(at));
    let list = d.state.picker.clone().unwrap();
    assert_eq!(list.title, "Choose a value for video-sync");
    assert_eq!(list.items.iter().map(|i| (i.id.as_str(), i.chosen)).collect::<Vec<_>>(), [("audio", false), ("display-resample", true)]);
    d.does(|p| p.picker_search("display-vdrop".into()));
    assert_eq!(d.state.picker.as_ref().unwrap().items[0].title, "Use “display-vdrop”");
    d.does(|p| p.pick("display-vdrop"));
    assert!(d.state.picker.is_none());
    assert!(d.option("video-sync").error.contains("must be one of"));

    d.does(|p| p.add_option(Scope::Profile("anime".into())));
    let list = d.state.picker.clone().unwrap();
    assert_eq!(list.title, "Add an option to anime");
    assert!(list.items.iter().all(|i| i.id != "sub-scale"), "it is set already");
    d.does(|p| p.picker_search("volume".into()));
    assert_eq!(d.state.picker.as_ref().unwrap().items[0].id, "volume");
    d.does(|p| p.pick("volume"));
    d.does(|p| p.add_option(Scope::Profile("anime".into())));
    d.does(|p| p.pick("title"));
    assert!(d.conf().ends_with("sub-scale=1.2\nvolume=100\ntitle=yes\n"), "with mpv's own value: {}", d.conf());
}

#[test]
fn profiles_with_what_they_set() {
    let mut d = Desk::with_both("profiles");
    d.does(|p| p.select(ConfigTab::Profiles));
    assert_eq!(ids(&d.state), ["profile anime", "yours [anime]sub-scale", "add [anime]"]);
    let ConfigRow::Profile(p) = &d.state.rows[0] else { panic!() };
    assert_eq!((p.description.as_str(), p.condition.as_str(), p.automatic), ("Anime", "width >= 1920", true));
    d.does(|p| p.profile_field("anime", "profile-cond", ""));
    d.does(|p| p.profile_field("anime", "profile-desc", "For cartoons"));
    d.does(|p| p.profile_field("gone", "profile-desc", "x"));
    assert!(d.conf().ends_with("[anime]\nprofile-desc=\"For cartoons\"\nsub-scale=1.2\n"), "{}", d.conf());

    d.does(Page::new_profile);
    assert_eq!(d.state.question.as_ref().unwrap().field.as_deref(), Some("Profile name"));
    for name in [" [4k] ", "default", "", "4k"] {
        d.does(|p| {
            let asks = p.asks.take().unwrap_or(super::page::Asks::NewProfile);
            p.answered(asks, name);
        });
    }
    assert_eq!(ids(&d.state)[3..], ["profile 4k", "nothing [4k]", "add [4k]"]);
    d.does(|p| p.delete_profile("anime".into()));
    assert!(d.state.question.as_ref().unwrap().deletes);
    d.does(|p| {
        let asks = p.asks.take().unwrap();
        p.answered(asks, "");
    });
    assert_eq!(ids(&d.state)[0], "profile 4k");
}

#[test]
fn a_file_as_text() {
    let mut d = Desk::with_both("text");
    d.does(|p| p.set_text(true, Some(3)));
    let e = d.state.editor.clone().unwrap();
    assert_eq!((&*e.text, e.summary.as_str()), (CONF, "3 problems"));
    assert!(e.file.ends_with("mpv/mpv.conf"));
    assert_eq!(e.problems[1], Problem { line: 3, error: true, text: "Line 4: “volume” must be -1–1000".into() });
    assert_eq!((d.state.jump.unwrap().line, line_start(&e.text, 3)), (3, CONF.find("volume").unwrap()));

    // What is typed does not come back as something new.
    let typed = CONF.replace("1200", "120");
    d.page.type_text(typed.clone());
    d.does(|_| ());
    let now = d.state.editor.clone().unwrap();
    assert_eq!((&*now.text, now.version, now.problems.len(), d.state.dirty), (typed.as_str(), e.version, 2, true));
    // Another file does.
    d.does(|p| p.select(ConfigTab::Bindings));
    assert!(!d.state.text && d.state.bindings.len() == 4);
    d.does(|p| p.set_text(true, None));
    let input = d.state.editor.clone().unwrap();
    assert!(&*input.text == INPUT && input.version > now.version);
    assert_eq!(input.problems.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["Line 3: Unknown command “frobnicate”"]);
    d.does(Page::read_again);
    d.does(|p| p.select(ConfigTab::Options));
    assert_eq!(&*d.state.editor.as_ref().unwrap().text, CONF);

    // And back to the controls, at the same place.
    d.does(|p| p.set_text(false, Some(4)));
    let jump = d.state.jump.unwrap();
    assert_eq!((jump.serial, d.state.row_at(jump.line)), (2, Some(4)));
    assert_eq!(d.state.rows[4].id(), "yours alang");
}

#[test]
fn key_bindings_and_what_they_replace() {
    let mut d = Desk::with_both("bindings");
    d.does(|p| p.select(ConfigTab::Bindings));
    let rows = &d.state.bindings;
    assert_eq!((rows[0].key.as_str(), rows[0].command.as_str(), rows[0].section.as_str(), rows[0].comment.as_str()), ("RIGHT", "seek 5", "default", "forward"));
    assert_eq!(rows[0].replaces, "Replaces: Seek forward (app)");
    assert!(!rows[0].summary.is_empty());
    assert_eq!((rows[1].replaces.as_str(), rows[2].error.as_str()), ("Replaces: Keyboard shortcuts (app)", "Unknown command “frobnicate”"));
    assert_eq!(rows[3].replaces, "Replaces: Subtitles earlier (app)", "the first key of several counts");
    let app = |k: &str| d.state.app_keys.iter().find(|a| a.key == k).cloned();
    assert!(app("RIGHT").unwrap().replaced && !app("LEFT").unwrap().replaced);
    assert_eq!(app("5").unwrap().text, "Jump to 50 %");
    assert_eq!(app("WHEEL_UP").unwrap().text, "Volume up");
    assert_eq!(app("Ctrl+q").unwrap().text, "Quit");
    assert!(app("Ctrl+f").is_none(), "that is a key of the pages");
    let mut keys: Vec<_> = d.state.app_keys.iter().map(|a| &a.key).collect();
    let all = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), all, "each key once");

    // The mouse does what the user chose.
    let of = |d: &Desk, k: &str| d.state.app_keys.iter().find(|a| a.key == k).map(|a| a.text.clone());
    assert_eq!(of(&d, "MBTN_RIGHT"), None);
    let keys = |mouse| move |p: &mut Page| {
        p.mouse = mouse;
        p.set_keys(Shows::default(), Vec::new());
    };
    d.does(keys((PlayerRightClick::Menu, PlayerWheel::Skip)));
    assert_eq!(["MBTN_RIGHT", "WHEEL_UP"].map(|k| of(&d, k).unwrap()), ["Open the menu", "Seek forward"]);
    d.does(keys((PlayerRightClick::PlayPause, PlayerWheel::Nothing)));
    assert_eq!(["MBTN_RIGHT", "WHEEL_UP"].map(|k| of(&d, k)), [Some("Play / pause".into()), None]);

    // Without the keys the program does not have, with those only it knows.
    d.does(|p| p.set_keys(Shows { tv_input: true, without: &["F11"], ..Default::default() }, vec![("x".into(), "Stop".into())]));
    let has = |k: &str| d.state.app_keys.iter().any(|a| a.key == k);
    assert!(has("x") && !has("F11") && !has("t"));
}

#[test]
fn a_binding_is_put_together() {
    let mut d = Desk::with_both("binding");
    d.does(|p| p.select(ConfigTab::Bindings));
    d.does(|p| p.edit_binding(None));
    let s = d.state.binding.clone().unwrap();
    assert_eq!((s.title.as_str(), s.new, s.can_save, s.error.as_str(), s.examples.len()), ("New key binding", true, false, "", 10));
    d.does(|p| p.binding_pressed(&Pressed::Key("Shift".into()), KeyMods { shift: true, ..Default::default() }));
    assert_eq!(d.state.binding.as_ref().unwrap().version, s.version, "a modifier alone is no key");
    d.does(|p| p.binding_pressed(&Pressed::Button { button: Mouse::Left, double: true }, KeyMods { ctrl: true, ..Default::default() }));
    let now = d.state.binding.clone().unwrap();
    assert!(now.key == "Ctrl+MBTN_LEFT_DBL" && now.version > s.version);
    d.does(|p| p.binding_example("seekf"));
    let now = d.state.binding.clone().unwrap();
    assert_eq!((now.command.as_str(), now.name.as_str(), now.can_save), ("seek 5", "seek", true));
    assert_eq!(now.arguments.iter().map(|a| (a.name.as_str(), a.value.as_str(), a.optional, a.choices)).collect::<Vec<_>>(), [("target", "5", false, false), ("flags", "", true, true)]);

    // An argument from its list, one that is typed, and another command.
    d.does(|p| p.binding_pick(Pick::Argument(1)));
    assert_eq!(d.state.picker.as_ref().unwrap().title, "Choose a value for flags");
    d.does(|p| p.pick("exact"));
    let version = d.state.binding.as_ref().unwrap().version;
    d.does(|p| p.binding_field(BindingField::Argument(0), "-5".into()));
    let now = d.state.binding.clone().unwrap();
    assert_eq!((now.command.as_str(), now.version), ("seek -5 exact", version));
    d.does(|p| p.binding_field(BindingField::Command, "no-osd seek 1 ; cycle sub".into()));
    assert!(d.state.binding.as_ref().unwrap().arguments.is_empty(), "several commands are written by hand");
    d.does(|p| p.binding_field(BindingField::Argument(0), "2".into()));
    assert_eq!(d.state.binding.as_ref().unwrap().command, "no-osd seek 1 ; cycle sub");
    d.does(|p| p.binding_field(BindingField::Command, "seek".into()));
    assert_eq!(d.state.binding.as_ref().unwrap().error, "“seek” needs at least 1 argument(s)");
    d.does(Page::keep_binding);
    assert!(d.state.binding.is_some(), "it is wrong still");
    d.does(|p| p.binding_field(BindingField::Command, "show-text".into()));
    d.does(|p| p.binding_field(BindingField::Argument(0), "say \"hi\"".into()));
    d.does(|p| p.binding_field(BindingField::Section, "default".into()));
    d.does(|p| p.binding_field(BindingField::Comment, "mine\nq quit".into()));
    d.does(Page::keep_binding);
    assert!(d.state.binding.is_none());
    assert_eq!(d.state.bindings.len(), 5);
    assert!(d.page.input.doc.text().ends_with("Ctrl+MBTN_LEFT_DBL show-text \"say \\\"hi\\\"\" # mine q quit\n"), "{}", d.page.input.doc.text());

    d.does(|p| p.edit_binding(Some(0)));
    d.does(|p| p.binding_field(BindingField::Key, "LEFT".into()));
    assert_eq!(d.state.binding.as_ref().unwrap().replaces, "Replaces: Seek back (app)");
    d.does(Page::keep_binding);
    assert!(d.page.input.doc.text().starts_with("LEFT seek 5 # forward\n"));
    d.does(|p| p.edit_binding(Some(0)));
    d.does(Page::delete_binding);
    assert!(d.state.bindings.len() == 4 && d.state.binding.is_none());
    d.does(|p| p.remove_binding(99));
    assert_eq!(d.state.bindings.len(), 4);
}

#[test]
fn a_command_about_a_property_offers_those() {
    let mut d = Desk::new("property", &[]);
    let mut cat = fake();
    cat.properties = vec!["volume".into(), "sub".into(), "volume".into()];
    d.page.cat = Rc::new(cat);
    d.does(|p| p.edit_binding(None));
    d.does(|p| p.binding_field(BindingField::Command, "cycle".into()));
    assert!(d.state.binding.as_ref().unwrap().arguments[0].choices);
    d.does(|p| p.binding_pick(Pick::Argument(0)));
    let list = d.state.picker.clone().unwrap();
    assert_eq!((list.title.as_str(), list.items.len()), ("Choose a property", 2));
    // What lies on top closes first.
    d.does(Page::back);
    assert!(d.state.picker.is_none() && d.state.binding.is_some());
    d.does(Page::back);
    d.does(Page::back);
    assert!(!d.state.open);
}

#[test]
fn scripts_and_their_options() {
    let mut d = Desk::new("scripts", &[("scripts/a.lua", ""), ("scripts/b.js", ""), ("script-opts/a.conf", "hold=yes\nname=x\n")]);
    d.does(|p| p.select(ConfigTab::Scripts));
    let row = |s: &ConfigState, i: usize| (s.scripts[i].name.clone(), s.scripts[i].kind.clone(), s.scripts[i].on, s.scripts[i].options.clone());
    assert_eq!(row(&d.state, 0), ("a".into(), "Lua".into(), true, "2 options".into()));
    d.does(|p| p.switch_script("b", false));
    assert_eq!(row(&d.state, 1), ("b".into(), "JavaScript".into(), false, "0 options".into()));

    d.does(|p| p.script_options(Some("a".into())));
    assert_eq!(ids(&d.state), ["yours a:hold", "yours a:name", "add a:"]);
    let (hold, name) = (d.option("hold"), d.option("name"));
    assert_eq!((hold.control, name.control, name.summary.as_str()), (Control::Flag, Control::Text { path: false }, "script-opts/a.conf, line 2"));
    d.does(|p| p.set(&name.at, "y"));
    d.does(|p| p.unset(&hold.at));
    d.does(|p| p.add_option(Scope::Script("a".into())));
    d.does(|p| {
        let asks = p.asks.take().unwrap();
        p.answered(asks, "new=");
    });
    assert_eq!(d.page.opts["a"].doc.text(), "name=y\nnew=\n");
    assert!(d.state.can_save);
    d.does(Page::back);
    assert!(d.state.script.is_none() && d.state.open);
    // As text it is the file of one of them.
    d.does(|p| p.set_text(true, None));
    let e = d.state.editor.clone().unwrap();
    assert!(e.file.ends_with("script-opts/a.conf") && &*e.text == "name=y\nnew=\n" && e.hint.is_none());
    d.does(|p| p.set_text(false, None));

    d.does(|p| p.remove_script("a.lua".into()));
    assert_eq!((d.state.scripts.len(), d.state.undo.as_deref(), d.state.script.as_deref()), (1, Some("a.lua is removed when you save"), None));
    d.does(Page::undo_remove);
    assert!(d.state.scripts.len() == 2 && d.state.undo.is_none());

    let mut none = Desk::new("no-scripts", &[]);
    none.does(|p| p.select(ConfigTab::Scripts));
    none.does(|p| p.set_text(true, None));
    assert!(none.state.editor.as_ref().unwrap().hint.is_some());
}

#[test]
fn lists_and_arguments() {
    assert_eq!(split_list("a,b\\,c,,d", ','), ["a", "b\\,c", "d"]);
    assert_eq!(split_list("a\\\\,b", ','), ["a\\\\", "b"]);
    assert!(split_list("", ',').is_empty());
    assert_eq!([quoted("sub"), quoted("a b"), quoted("say \"hi\""), quoted("")], ["sub", "\"a b\"", "\"say \\\"hi\\\"\"", "\"\""]);
    assert_eq!([0, 1, 3, 9].map(|l| line_start("a\nbb\n\nccc", l)), [0, 2, 6, 9]);
}

#[test]
fn the_main_file_stands_for_its_folder() {
    let root = std::env::temp_dir().join(format!("essefin-config-main-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let scripts = root.join("mpv/scripts");
    for f in ["osc/main.lua", "osc/lib/a.lua", "mpv/scripts/x.lua", "mpv/main.lua", "full/main.lua", "osc/other.lua"] {
        std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
        std::fs::write(root.join(f), "").unwrap();
    }
    for n in 0..201 {
        std::fs::write(root.join(format!("full/{n}")), "").unwrap();
    }
    let from = |f: &str| script_source(&root.join(f), &scripts).strip_prefix(&root).unwrap().to_owned();
    assert_eq!(from("osc/main.lua"), Path::new("osc"));
    assert_eq!(from("osc/other.lua"), Path::new("osc/other.lua"));
    assert_eq!(from("full/main.lua"), Path::new("full/main.lua"), "a folder with everything in it");
    assert_eq!(from("mpv/main.lua"), Path::new("mpv/main.lua"), "nothing is copied into itself");
    let _ = std::fs::remove_dir_all(&root);
}

/// The page has a button that opens the folder: somebody may edit a file there meanwhile.
#[test]
fn an_edit_from_outside_is_kept_beside() {
    let mut d = Desk::with_both("outside");
    let file = d.page.conf.path.clone();
    assert_eq!(d.page.conf.write().unwrap(), None, "nothing to keep");
    std::fs::write(&file, "# theirs\n").unwrap();
    let kept = d.page.conf.write().unwrap().expect("the other edit");
    assert_eq!((kept.file_name().unwrap().to_str(), files::read(&kept)), (Some("mpv.conf.bak"), "# theirs\n".into()));
    assert_eq!(files::read(&file), CONF);
    // Gone is not changed, and what is no file is not written over.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(d.page.conf.write().unwrap(), None);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(d.page.conf.write().is_err());
}
