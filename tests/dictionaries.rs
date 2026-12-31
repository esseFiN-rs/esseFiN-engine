//! The dictionaries for Japanese: chosen at the first start, fetched beside everything else.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use essefin_engine::dictionaries::{Cancelled, Dictionaries, Dictionary, Selection, State};
use essefin_engine::preferences::{Kind, japanese};
use essefin_engine::settings::app::AppSettings;
use essefin_engine::settings::storage::Storage;
use essefin_engine::text::Texts;

use Dictionary::{Ipadic, Sudachi};

/// What the pretend line does.
const WAIT: u8 = 0;
const DELIVER: u8 = 1;
const BREAK: u8 = 2;

struct Desk {
    app: AppSettings,
    root: PathBuf,
    line: Arc<AtomicU8>,
    asked: Arc<Mutex<Vec<Dictionary>>>,
    all: Dictionaries,
}

impl Drop for Desk {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.root);
    }
}

fn desk(name: &str, before: impl FnOnce(&AppSettings, &PathBuf)) -> Desk {
    let root = std::env::temp_dir().join(format!("essefin-dictionaries-{name}-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let app = AppSettings::new(Storage::in_memory());
    before(&app, &root);
    let (line, asked) = (Arc::new(AtomicU8::new(WAIT)), Arc::new(Mutex::new(Vec::new())));
    let (now, seen, there) = (line.clone(), asked.clone(), root.clone());
    let all = Dictionaries::with(app.clone(), root.clone(), move |dictionary, got, cancelled| {
        seen.lock().unwrap().push(dictionary);
        got.store(dictionary.pin().bytes / 2 + 1, SeqCst);
        loop {
            match now.load(SeqCst) {
                _ if cancelled.load(SeqCst) => return Err(Cancelled.into()),
                DELIVER => {
                    put(&there, dictionary);
                    return Ok(());
                }
                BREAK => anyhow::bail!("no line"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
    Desk { app, root, line, asked, all }
}

/// As if it had been fetched.
fn put(root: &std::path::Path, dictionary: Dictionary) {
    let folder = root.join(dictionary.pin().folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("metadata.json"), "{}").unwrap();
}

impl Desk {
    fn state(&self, dictionary: Dictionary) -> State {
        self.all.states().iter().find(|(d, _)| *d == dictionary).unwrap().1.clone()
    }

    fn until(&self, dictionary: Dictionary, state: State) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.state(dictionary) != state {
            assert!(Instant::now() < end, "{dictionary:?} is {:?}, not {state:?}", self.state(dictionary));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn asked(&self) -> Vec<Dictionary> {
        self.asked.lock().unwrap().clone()
    }
}

#[test]
fn one_is_ticked_at_first_and_the_one_in_use_is_always_ticked() {
    let mut s = Selection::first();
    assert_eq!((s.wanted.clone(), s.in_use), (vec![Ipadic], Some(Ipadic)));
    s.toggle(Sudachi);
    assert_eq!((s.wanted.clone(), s.in_use), (vec![Ipadic, Sudachi], Some(Ipadic)));
    s.toggle(Ipadic);
    assert_eq!((s.wanted.clone(), s.in_use), (vec![Sudachi], Some(Sudachi)));
    s.mark(Ipadic);
    assert_eq!((s.wanted.clone(), s.in_use), (vec![Sudachi, Ipadic], Some(Ipadic)));
    s.toggle(Ipadic);
    s.toggle(Sudachi);
    assert_eq!(s, Selection::default());
}

#[test]
fn nothing_is_fetched_until_somebody_has_chosen() {
    let d = desk("first", |_, _| ());
    assert!(!d.app.welcomed());
    d.all.start();
    assert_eq!((d.asked(), d.state(Ipadic)), (vec![], State::Missing));

    d.all.answer(Selection { wanted: vec![Ipadic, Sudachi], in_use: Some(Sudachi) });
    assert!(d.app.welcomed());
    // Half of it is here.
    d.until(Sudachi, State::Downloading(50));
    d.until(Ipadic, State::Downloading(50));
    d.line.store(DELIVER, SeqCst);
    d.until(Sudachi, State::InUse);
    d.until(Ipadic, State::Installed);
    assert_eq!(d.app.dictionaries(), Selection { wanted: vec![Ipadic, Sudachi], in_use: Some(Sudachi) });
    // Once is enough.
    d.all.get(Sudachi);
    assert_eq!(d.asked().len(), 2);
}

#[test]
fn none_is_an_answer_too() {
    let d = desk("none", |_, _| ());
    d.all.answer(Selection::default());
    assert!(d.app.welcomed());
    assert_eq!((d.asked(), d.app.dictionaries()), (vec![], Selection::default()));
}

#[test]
fn what_is_missing_comes_at_the_next_start_and_leftovers_go() {
    let d = desk("again", |app, root| {
        app.set_welcomed(true);
        app.set_dictionaries(&Selection { wanted: vec![Ipadic, Sudachi], in_use: Some(Ipadic) });
        put(root, Ipadic);
        std::fs::write(root.join("sudachidict-7.4.3.0.zip.part"), "half").unwrap();
    });
    assert_eq!(d.state(Ipadic), State::InUse);
    d.line.store(BREAK, SeqCst);
    d.all.start();
    d.until(Sudachi, State::Failed("no line".into()));
    assert_eq!(d.asked(), [Sudachi]);
    assert!(!d.root.join("sudachidict-7.4.3.0.zip.part").exists());
    // Wanted still, and tried again when somebody says so.
    assert!(d.app.dictionaries().wanted.contains(&Sudachi));
    d.line.store(DELIVER, SeqCst);
    d.all.get(Sudachi);
    d.until(Sudachi, State::Installed);
}

#[test]
fn a_download_can_be_stopped_and_a_dictionary_removed() {
    let d = desk("stop", |app, _| app.set_welcomed(true));
    d.all.get(Ipadic);
    d.until(Ipadic, State::Downloading(50));
    d.all.cancel(Ipadic);
    assert_eq!((d.state(Ipadic), d.app.dictionaries()), (State::Missing, Selection::default()));
    // The next one is another download.
    d.line.store(DELIVER, SeqCst);
    d.all.get(Ipadic);
    d.until(Ipadic, State::InUse);
    d.all.get(Sudachi);
    d.until(Sudachi, State::Installed);
    d.all.remove(Ipadic);
    d.until(Ipadic, State::Missing);
    assert!(!d.root.join(Ipadic.pin().folder).exists());
    assert_eq!((d.state(Sudachi), d.app.dictionaries().in_use), (State::InUse, Some(Sudachi)), "the other one takes over");
    d.all.use_one(None);
    assert_eq!(d.state(Sudachi), State::Installed);
}

#[test]
fn the_settings_have_a_row_for_each() {
    let texts = Texts::with_os_locale(Some("en-us"), None);
    let d = desk("rows", |app, _| app.set_welcomed(true));
    let row = |id: &str| japanese::card(&d.all, &texts).rows.into_iter().find(|r| r.id == id).unwrap();
    let kind = |id: &str| match row(id).kind {
        Kind::Actions { now, buttons } => (now, buttons.into_iter().map(|b| b.label).collect::<Vec<_>>()),
        other => panic!("{other:?}"),
    };
    let both = |now: &str, buttons: &[&str]| (now.to_owned(), buttons.iter().map(|b| b.to_string()).collect::<Vec<_>>());
    assert_eq!(kind("dictionary:none"), both("In use", &[]));
    assert_eq!(kind("dictionary:ipadic"), both("", &["Download"]));
    assert!(row("dictionary:ipadic").help.contains("10 MB"), "{}", row("dictionary:ipadic").help);

    assert!(japanese::set(&d.all, &texts, "dictionary:ipadic", &"get".into()));
    d.until(Ipadic, State::Downloading(50));
    assert_eq!(kind("dictionary:ipadic"), both("50 %", &["Cancel"]));
    d.line.store(BREAK, SeqCst);
    d.until(Ipadic, State::Failed("no line".into()));
    assert_eq!(kind("dictionary:ipadic").1, ["Try again", "Cancel"]);
    assert!(row("dictionary:ipadic").help.contains("no line"));
    d.line.store(DELIVER, SeqCst);
    japanese::set(&d.all, &texts, "dictionary:ipadic", &"get".into());
    d.until(Ipadic, State::InUse);
    assert_eq!(kind("dictionary:ipadic"), both("In use", &["Remove"]));
    assert_eq!(kind("dictionary:none"), both("", &["Use"]));
    japanese::set(&d.all, &texts, "dictionary:none", &"use".into());
    assert_eq!(kind("dictionary:ipadic"), both("", &["Use", "Remove"]));
    // Nothing that is not on a button is done.
    assert!(!japanese::set(&d.all, &texts, "dictionary:ipadic", &"cancel".into()));
    assert!(!japanese::set(&d.all, &texts, "theme", &"get".into()));
}
