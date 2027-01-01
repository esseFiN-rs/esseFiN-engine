//! "Player configuration (mpv)" from its files to mpv.

use std::time::Duration;

use essefin_engine::video::player::config::{BindingField, ConfigAnswer, ConfigRow, ConfigTab, Control, Pick, Place, Scope};
use essefin_engine::video::player::{ConfigState, MpvConfig, PlayOptions, PlayerEvent};
use essefin_engine::video::user_mpv::forward::Key;
use essefin_engine::video::user_mpv::keys::KeyMods;
use mpv::Node;
use serde_json::json;
use tokio::sync::watch;

use crate::stage::{Stage, tell, tell_with};

struct Look {
    config: MpvConfig,
    state: watch::Receiver<ConfigState>,
}

impl Look {
    fn new(s: &Stage) -> Self {
        let config = s.player.mpv_config();
        Self { state: config.watch(), config }
    }

    fn now(&self) -> ConfigState {
        self.state.borrow().clone()
    }

    async fn until(&self, what: &str, is_so: impl Fn(&ConfigState) -> bool) -> ConfigState {
        let mut state = self.state.clone();
        let found = tokio::time::timeout(Duration::from_secs(25), state.wait_for(|s| is_so(s))).await.map(|s| s.unwrap().clone());
        found.unwrap_or_else(|_| panic!("waited for {what}; there is {:#?}", ConfigState { rows: Default::default(), ..self.now() }))
    }

    async fn status(&self, text: &str) -> ConfigState {
        self.until(text, |s| s.status == text).await
    }
}

fn top(name: &str) -> Place {
    Place { name: name.into(), ..Default::default() }
}

fn file(s: &Stage, name: &str) -> String {
    std::fs::read_to_string(s.folder.0.join("mpv").join(name)).unwrap_or_default()
}

async fn has(s: &Stage, property: &str, value: f64) {
    for _ in 0..200 {
        if s.player.ask(property).await.as_f64() == Some(value) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{property} is {:?}", s.player.ask(property).await);
}

/// What the file does not say any more is what the appearance says, at once.
#[test]
fn a_look_that_leaves_the_file_is_the_one_of_the_appearance_again() {
    let before = |f: &crate::stage::Folder| std::fs::write(f.0.join("mpv/mpv.conf"), "sub-font-size=61\nsub-pos=90\n").unwrap();
    tell_with(before, async |s| {
        s.settings.set("other", "other_conf", json!(""));
        let appearance = json!({ "textSize": "larger" });
        s.session.settings.set_subtitle_appearance_settings(appearance.as_object().unwrap(), None);
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_subtitle(3);
        has(s, "sub-font-size", 61.0).await;
        has(s, "sub-pos", 90.0).await;
        let look = Look::new(s);
        look.config.open(ConfigTab::Options);
        look.until("the page", |c| c.open).await;
        look.config.unset(top("sub-font-size"));
        look.config.unset(top("sub-pos"));
        look.config.set(top("sub-scale"), "2".into());
        look.config.save();
        look.status("Saved. Applies now").await;
        has(s, "sub-font-size", 81.0).await;
        has(s, "sub-pos", 100.0).await;
        s.until("the size is theirs now", |p| p.subtitle_size.note == "The size is set in your own mpv options.").await;
    });
}

#[test]
fn a_change_goes_into_the_file_and_into_mpv() {
    let before = |f: &crate::stage::Folder| std::fs::write(f.0.join("mpv/mpv.conf"), "# mine\ncontrast=7\n").unwrap();
    tell_with(before, async |s| {
        let look = Look::new(s);
        look.config.open(ConfigTab::Options);
        let now = look.until("the page", |c| c.open).await;
        assert_eq!((now.status.as_str(), now.dirty, now.folder.clone()), ("No unsaved changes", false, s.folder.0.join("mpv")));
        // What this mpv knows, with the words of its manual.
        let groups: Vec<_> = now.rows.iter().filter_map(|r| if let ConfigRow::Group { id, count, .. } = r { Some((*id, *count)) } else { None }).collect();
        assert!(groups.len() >= 15 && groups.iter().map(|g| g.1).sum::<usize>() > 500, "{groups:?}");
        let ConfigRow::Option(contrast) = &now.rows[1] else { panic!("{:?}", now.rows[1]) };
        assert!(contrast.value == "7" && matches!(contrast.control, Control::Range { .. }) && contrast.summary.contains("contrast"), "{contrast:?}");

        look.config.set(contrast.at.clone(), "9".into());
        look.config.set(top("brightness"), "500".into());
        look.until("the mistake", |c| c.status == "Fix the errors in mpv.conf to save it" && !c.can_save).await;
        look.config.save();
        look.config.set(top("brightness"), "4".into());
        look.status("Unsaved changes").await;
        assert_eq!(file(s, "mpv.conf"), "# mine\ncontrast=7\n", "nothing was written with it");
        has(s, "contrast", 7.0).await;
        look.config.save();
        let now = look.status("Saved. Applies now").await;
        assert!(!now.dirty && !now.warns);
        assert_eq!(file(s, "mpv.conf"), "# mine\ncontrast=9\nbrightness=4\n");
        has(s, "contrast", 9.0).await;
        has(s, "brightness", 4.0).await;

        look.config.unset(top("brightness"));
        look.config.set(top("slang"), "ja".into());
        look.config.save();
        look.status("Saved. Applies to the next video").await;
        has(s, "brightness", 0.0).await;

        // Left with a change: it asks.
        look.config.set(top("contrast"), "1".into());
        look.config.close();
        look.until("the question", |c| c.question.is_some()).await;
        look.config.answer(ConfigAnswer::No);
        look.until("the page still", |c| c.open && c.question.is_none() && c.dirty).await;
        look.config.close();
        look.config.answer(ConfigAnswer::Other);
        look.until("closed", |c| !c.open).await;
        assert!(file(s, "mpv.conf").contains("contrast=9"));
        // What was found out about mpv is kept, and the files are read anew.
        assert!(s.folder.0.join("cache/mpv-catalog.json").exists());
        std::fs::write(s.folder.0.join("mpv/mpv.conf"), "gamma=2\n").unwrap();
        look.config.open(ConfigTab::Options);
        look.until("another file", |c| matches!(c.rows.get(1), Some(ConfigRow::Option(o)) if o.at.name == "gamma")).await;
    });
}

#[test]
fn text_and_keys() {
    tell(async |s| {
        let look = Look::new(s);
        look.config.open(ConfigTab::Bindings);
        look.config.show_text(true, None);
        look.until("the text", |c| c.editor.is_some()).await;
        assert_eq!(s.settings.get("other", "mpv_editor_modes"), json!({ "bindings": "text" }));
        look.config.edit("y set contrast 8\nz nonsense\n".into());
        let now = look.until("what is wrong", |c| c.editor.as_ref().is_some_and(|e| e.problems.len() == 1)).await;
        assert_eq!(now.editor.unwrap().problems[0].text, "Line 2: Unknown command “nonsense”");
        // Saved at once, without the short rest.
        look.config.edit("y set contrast 8\n".into());
        look.config.save();
        look.status("Saved. Applies now").await;
        assert_eq!(file(s, "input.conf"), "y set contrast 8\n");
        let key = Key { name: "y", mods: KeyMods::default(), repeat: false, control_focused: false };
        assert!(s.player.key_down(key, false), "mpv wants it now");
        has(s, "contrast", 8.0).await;

        // With the sheet; mpv says what its command takes.
        look.config.show_text(false, None);
        look.config.add_binding();
        look.config.binding_field(BindingField::Key, "x".into());
        look.config.binding_field(BindingField::Command, "cycle".into());
        // What is called so comes before what only mentions it.
        look.config.binding_pick(Pick::Command);
        look.config.picker_search("cycle".into());
        let now = look.until("the commands", |s| s.picker.as_ref().is_some_and(|p| p.query == "cycle")).await;
        let names: Vec<String> = now.picker.unwrap().items.iter().map(|i| i.id.clone()).collect();
        assert!(names[0] == "cycle" && names[1].starts_with("cycle") && names.iter().any(|n| !n.contains("cycle")), "{names:?}");
        look.config.close_picker();
        look.config.binding_pick(Pick::Argument(0));
        look.config.picker_search("fullscr".into());
        let now = look.until("the properties", |c| c.picker.as_ref().is_some_and(|p| p.items.iter().any(|i| i.id == "fullscreen"))).await;
        assert_eq!(now.picker.unwrap().title, "Choose a property");
        look.config.pick("fullscreen".into());
        look.config.keep_binding();
        let now = look.until("two", |c| c.bindings.len() == 2).await;
        assert_eq!((now.bindings[1].command.as_str(), now.bindings[1].error.as_str()), ("cycle fullscreen", ""));
        look.config.revert();
        look.until("one again", |c| c.bindings.len() == 1 && c.status == "Changes discarded").await;
    });
}

#[test]
fn scripts_come_and_go() {
    let hello = "mp.set_property('user-data/hello', mp.get_script_name())\n";
    let before = move |f: &crate::stage::Folder| {
        std::fs::create_dir_all(f.0.join("mpv/scripts")).unwrap();
        std::fs::create_dir_all(f.0.join("from/new")).unwrap();
        std::fs::write(f.0.join("mpv/scripts/old.lua"), "").unwrap();
        std::fs::write(f.0.join("from/new/main.lua"), hello).unwrap();
        std::fs::write(f.0.join("from/old.lua"), "-- another\n").unwrap();
    };
    tell_with(before, async |s| {
        let look = Look::new(s);
        let names = |c: &ConfigState| c.scripts.iter().map(|s| (s.name.clone(), s.on)).collect::<Vec<_>>();
        look.config.open(ConfigTab::Scripts);
        look.until("the script", |c| names(c) == [("old".to_owned(), true)]).await;
        look.config.add_script(s.folder.0.join("from/new/main.lua"));
        look.until("the folder", |c| names(c) == [("new".to_owned(), true), ("old".into(), true)] && c.status == "Applies now").await;
        for _ in 0..200 {
            if s.player.ask("user-data/hello").await == Node::String("new".into()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(s.player.ask("user-data/hello").await, Node::String("new".into()), "it runs");

        // One of the same name: only when the user says so.
        look.config.add_script(s.folder.0.join("from/old.lua"));
        let asked = look.until("the question", |c| c.question.is_some()).await.question.unwrap();
        assert_eq!((asked.title.as_str(), asked.yes.as_str()), ("Replace the script?", "Replace"));
        look.config.answer(ConfigAnswer::No);
        look.until("no question", |c| c.question.is_none()).await;
        assert_eq!(file(s, "scripts/old.lua"), "");
        look.config.add_script(s.folder.0.join("from/old.lua"));
        look.config.answer(ConfigAnswer::Yes(String::new()));
        look.status("Restart esseFiN to apply").await;
        assert_eq!(file(s, "scripts/old.lua"), "-- another\n");
        // The one in the folder is there already.
        look.config.add_script(s.folder.0.join("mpv/scripts/old.lua"));

        look.config.switch_script("new".into(), false);
        look.config.remove_script("old.lua".into());
        look.until("one", |c| names(c) == [("new".to_owned(), false)] && c.undo.is_some() && c.question.is_none()).await;
        assert!(s.folder.0.join("mpv/scripts/old.lua").exists(), "it goes with the save");
        look.config.save();
        let now = look.status("Saved. Restart esseFiN to apply").await;
        assert!(now.warns && now.undo.is_none() && !now.dirty);
        assert!(!s.folder.0.join("mpv/scripts/old.lua").exists());
        assert_eq!(std::fs::read_dir(s.folder.0.join("mpv/scripts/.trash")).unwrap().count(), 2);
        assert_eq!(s.settings.get("other", "mpv_disabled_scripts"), json!(["new"]));

        look.config.script_options(Some("new".into()));
        look.config.add_option(Scope::Script("new".into()));
        look.config.answer(ConfigAnswer::Yes("size".into()));
        look.config.set(Place { scope: Scope::Script("new".into()), name: "size".into(), line: Some(0) }, "3".into());
        look.config.save();
        look.status("Saved. Applies now").await;
        assert_eq!(file(s, "script-opts/new.conf"), "size=3\n");
        let counts = look.config.counts().await.unwrap();
        assert_eq!((counts.scripts.as_str(), counts.options.as_str(), counts.profiles.as_str()), ("1 script, 1 turned off", "No options set", "No profiles"));
    });
}

#[test]
fn a_profile_and_the_way_back_to_nothing() {
    let conf = "contrast=7\n[loud]\nbrightness=9\n";
    let before = move |f: &crate::stage::Folder| {
        std::fs::write(f.0.join("mpv/mpv.conf"), conf).unwrap();
        std::fs::write(f.0.join("mpv/input.conf"), "y set contrast 8\n").unwrap();
    };
    tell_with(before, async |s| {
        let look = Look::new(s);
        look.config.open(ConfigTab::Profiles);
        look.config.apply_profile("loud".into());
        s.event("the wish for a video", |e| *e == PlayerEvent::Say("Start a video to apply a profile.".into())).await;
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        look.config.set(Place { scope: Scope::Profile("loud".into()), name: "brightness".into(), line: Some(2) }, "11".into());
        look.config.apply_profile("loud".into());
        s.event("done", |e| *e == PlayerEvent::Say("Profile loud applied".into())).await;
        has(s, "brightness", 11.0).await;
        assert_eq!(file(s, "mpv.conf"), conf, "as the page has it, saved or not");
        look.config.revert();
        look.config.close();
        look.until("closed", |c| !c.open).await;

        // The settings ask without the page.
        look.config.reset();
        let q = look.until("the question", |c| c.question.is_some()).await;
        assert!(!q.open && q.question.unwrap().deletes);
        look.config.answer(ConfigAnswer::Yes(String::new()));
        s.event("what became of it", |e| *e == PlayerEvent::Say("mpv configuration reset (backup: mpv.conf.bak, input.conf.bak). Applies now".into())).await;
        assert_eq!((file(s, "mpv.conf"), file(s, "mpv.conf.bak")), (String::new(), conf.to_owned()));
        has(s, "contrast", 0.0).await;
        let key = Key { name: "y", mods: KeyMods::default(), repeat: false, control_focused: false };
        assert!(!s.player.key_down(key, false));
        assert_eq!(look.config.counts().await.unwrap().bindings, "No key bindings");
        look.config.reset();
        look.config.answer(ConfigAnswer::Yes(String::new()));
        s.event("nothing more", |e| matches!(e, PlayerEvent::Say(t) if t.starts_with("Nothing to reset"))).await;
    });
}
