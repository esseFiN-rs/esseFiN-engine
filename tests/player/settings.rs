//! The pages of the settings, against the pretend server and a player.

use std::sync::Arc;

use essefin_engine::jellyfin::account::Saving;
use essefin_engine::jellyfin::home::sections::From;
use essefin_engine::jellyfin::home::{Home, HomeState, Timing};
use essefin_engine::preferences::{self, ASKED_FOR, Kind, LATER, Page, Preferences, Row, Tab, find, updates};
use essefin_engine::settings::app::{AppSettings, PALETTES, PictureSize, PlayerControls, PlayerControlsSize, PlayerLeaving, PlayerRightClick, PlayerWheel};
use essefin_engine::settings::desktop::DesktopSettings;
use essefin_engine::settings::user::HomeBanner;
use essefin_engine::text::Texts;
use essefin_engine::text::format::format_short_date;
use essefin_engine::updates::{Program, State, Updates};
use essefin_engine::video::player::{Options, Player};
use fake_server::{Answer, Rule, USER_ID};
use mpv::Node;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::stage::{Folder, Stage, options, signed_in, tell};

struct Look {
    preferences: Preferences,
    pages: watch::Receiver<Arc<Vec<Page>>>,
}

impl Look {
    fn new(s: &Stage) -> Self {
        Self::of(&s.player)
    }

    fn of(player: &Player) -> Self {
        Self::at(player.preferences())
    }

    fn at(preferences: Preferences) -> Self {
        Self { pages: preferences.watch(), preferences }
    }

    fn row(&self, id: &str) -> Option<Row> {
        rows(&self.pages.borrow()).into_iter().find(|r| r.id == id)
    }

    /// What is chosen, or typed, or switched.
    fn shows(&self, id: &str) -> Value {
        match self.row(id).unwrap_or_else(|| panic!("no row {id}")).kind {
            Kind::Switch(on) => json!(on),
            Kind::Choice { options, now } => now.map_or(Value::Null, |n| options[n].value.clone()),
            Kind::Slider { now, .. } => json!(now),
            Kind::Text(text) | Kind::Folder(text) | Kind::Color(text) => json!(text),
            Kind::Order(all) => all.into_iter().map(|o| o.value).collect(),
            other => panic!("{other:?} shows nothing"),
        }
    }

    fn labels(&self, id: &str) -> Vec<String> {
        match self.row(id).unwrap_or_else(|| panic!("no row {id}")).kind {
            Kind::Choice { options, .. } => options.into_iter().map(|o| o.label).collect(),
            other => panic!("{other:?} has no choices"),
        }
    }

    async fn until(&self, what: &str, is_so: impl Fn(&Self) -> bool) {
        for _ in 0..500 {
            if is_so(self) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("waited for {what}");
    }

    fn set(&self, id: &str, value: Value) {
        self.preferences.set(id, &value);
    }
}

fn texts() -> &'static Texts {
    Box::leak(Box::new(Texts::with_os_locale(Some("en-us"), Some("en-US"))))
}

fn rows(pages: &[Page]) -> Vec<Row> {
    pages.iter().flat_map(|p| &p.cards).flat_map(|c| c.rows.clone()).collect()
}

#[test]
fn a_choice_is_in_force_and_shown_at_once() {
    tell(async |s| {
        let look = Look::new(s);
        let user = &s.session.settings;
        look.set("skipBackLength", json!("30000"));
        assert_eq!((user.skip_back_length(), look.shows("skipBackLength")), (30_000, json!("30000")));
        // Saved by another program: it is among the choices as well.
        user.set_skip_forward_length(7500);
        look.until("the other length", |l| l.shows("skipForwardLength") == json!("7500")).await;
        assert!(look.labels("skipForwardLength").contains(&"7.5 seconds".to_owned()));
        look.set("resumeBack", json!("0"));
        assert_eq!((user.resume_back_secs(), look.labels("resumeBack")[0].as_str()), (0, "Off"));

        let app = user.app();
        assert_eq!(look.shows("videoInNetwork"), json!(""));
        look.set("videoInNetwork", json!("8000000"));
        assert_eq!((app.max_streaming_bitrate(true, "Video"), app.enable_automatic_bitrate_detection(true, "Video")), (8_000_000, false));
        assert_eq!((look.shows("videoInNetwork"), look.shows("videoInternet")), (json!("8000000"), json!("")));
        look.set("videoInNetwork", json!(""));
        assert!(app.enable_automatic_bitrate_detection(true, "Video"));
        look.set("playerControls", json!("minimal"));
        assert_eq!(app.player_controls(), PlayerControls::Minimal);
        assert_eq!(["playerControlsStay", "playerRightClick", "playerWheel"].map(|id| look.shows(id)), [json!("3"), json!("nothing"), json!("volume")]);
        look.set("playerControlsStay", json!("10"));
        look.set("playerRightClick", json!("play-pause"));
        look.set("playerWheel", json!("skip"));
        assert_eq!((app.player_controls_stay_secs(), app.player_right_click(), app.player_wheel()), (10, PlayerRightClick::PlayPause, PlayerWheel::Skip));
        assert_eq!(look.labels("playerControlsStay"), ["2 seconds", "3 seconds", "5 seconds", "10 seconds"]);

        assert_eq!((look.shows("upNextLead"), look.shows("skipShown")), (json!("auto"), json!("8")));
        assert_eq!(look.labels("upNextLead"), ["Auto", "15 seconds", "30 seconds", "60 seconds", "90 seconds"]);
        assert_eq!(look.labels("skipShown"), ["5 seconds", "8 seconds", "15 seconds", "As long as the segment"]);
        look.set("upNextLead", json!("90"));
        look.set("skipShown", json!("segment"));
        assert_eq!((app.up_next_lead_secs(), app.skip_shown_secs(), look.shows("skipShown")), (Some(90), None, json!("segment")));
        look.set("upNextLead", json!("auto"));
        look.set("skipShown", json!("15"));
        assert_eq!((app.up_next_lead_secs(), app.skip_shown_secs()), (None, Some(15)));

        // Of the desktop settings, each with the type the player reads.
        look.set("video.cache", json!(150));
        assert_eq!((s.settings.get("video", "cache"), look.shows("video.cache")), (json!(150), json!(150)));
        look.set("video.cache", json!("12 tons"));
        assert_eq!(s.settings.get("video", "cache"), json!(150), "not one of the choices");
        assert_eq!(look.shows("main.enableInputRepeat"), json!(true), "keys repeat at first");
        look.set("main.enableInputRepeat", json!(false));
        assert!(!s.settings.get_bool("main", "enableInputRepeat"));
        look.set("video.deinterlace", json!(true));
        assert!(s.settings.get_bool("video", "deinterlace"));
        s.settings.set("audio", "normalize", json!(false));
        look.until("a change from elsewhere", |l| l.shows("audio.normalize") == json!(false)).await;
        assert_eq!(look.row("audio.normalize").unwrap().label, "Keep surround mixed to stereo from clipping");

        look.set("segmentTypeAction__Intro", json!("Skip"));
        assert_eq!(user.get("segmentTypeAction__Intro", false).as_deref(), Some("Skip"));
        assert_eq!((look.shows("segmentTypeAction__Outro"), look.shows("segmentTypeAction__Recap")), (json!("AskToSkip"), json!("None")));
    });
}

/// A program that does not follow them yet shows no row for them.
#[test]
fn what_the_program_has_to_follow_is_shown_where_it_does() {
    tell(async |s| {
        let (today, whole) = (Look::new(s), Look::at(s.player.whole_preferences()));
        let app = s.session.settings.app();
        let ids = |look: &Look| rows(&look.pages.borrow()).into_iter().map(|r| r.id).collect::<Vec<_>>();
        let (mut more, less) = (ids(&whole), ids(&today));
        more.retain(|id| !less.contains(id));
        assert_eq!(more, ["playerControlsSize", "playerLeaving"]);
        assert!(more.iter().all(|id| ASKED_FOR.contains(&id.as_str())) && more.len() == ASKED_FOR.len());
        today.set("playerLeaving", json!("small"));
        assert_eq!(app.player_leaving(), PlayerLeaving::Stop);

        assert_eq!((whole.shows("playerLeaving"), whole.shows("playerControlsSize")), (json!("stop"), json!("normal")));
        assert_eq!(whole.labels("playerControlsSize"), ["Normal", "Large", "Largest"]);
        whole.set("playerLeaving", json!("small"));
        whole.set("playerControlsSize", json!("largest"));
        assert_eq!((app.player_leaving(), app.player_controls_size()), (PlayerLeaving::Small, PlayerControlsSize::Largest));
        for (words, id) in [("escape", "playerLeaving"), ("television buttons", "playerControlsSize")] {
            assert_eq!(find(&whole.pages.borrow(), words)[0].row.id, id, "{words}");
            assert!(find(&today.pages.borrow(), words).iter().all(|f| f.row.id != id));
        }
    });
}

#[test]
fn the_equaliser_shows_its_bands_while_it_is_on() {
    tell(async |s| {
        let look = Look::new(s);
        let card = || look.pages.borrow().iter().flat_map(|p| p.cards.clone()).find(|c| c.title == "Equalizer").unwrap().rows;
        assert_eq!(card().into_iter().map(|r| r.id).collect::<Vec<_>>(), ["audio.eq_on"]);
        let filter = async || s.player.ask("af").await;
        look.set("audio.eq_on", json!(true));
        assert_eq!(card().into_iter().skip(2).map(|r| r.label).collect::<Vec<_>>(), ["31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz"]);
        assert_eq!((look.shows("audio.eq_curve"), look.labels("audio.eq_curve").len()), (json!("flat"), 4));
        assert_eq!(filter().await, Node::Array(Vec::new()), "flat changes nothing");

        look.set("audio.eq_curve", json!("bass"));
        assert_eq!(s.settings.get("audio", "eq"), json!([6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
        assert_eq!((look.shows("audio.eq.31"), look.shows("audio.eq_curve")), (json!(6.0), json!("bass")));
        assert_ne!(filter().await, Node::Array(Vec::new()));
        look.set("audio.eq.16000", json!(-40));
        assert_eq!((look.shows("audio.eq.16000"), look.shows("audio.eq.31"), look.shows("audio.eq_curve")), (json!(-12.0), json!(6.0), Value::Null));
        look.set("audio.eq_on", json!(false));
        // (A slider was moved last: the filter follows when that rests.)
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert_eq!((card().len(), filter().await), (1, Node::Array(Vec::new())));
        look.set("audio.eq_on", json!(true));
        assert_eq!(look.shows("audio.eq.16000"), json!(-12.0), "it is kept");

        look.set("audio.mono", json!(true));
        look.set("audio.balance", json!(0.26));
        assert_eq!((s.settings.get("audio", "mono"), look.shows("audio.balance")), (json!(true), json!(0.25)));
        assert!(look.row("audio.keep_pitch").is_some());
        for (words, id) in [("equaliser", "audio.eq_on"), ("one ear", "audio.mono"), ("left right", "audio.balance"), ("chipmunk", "audio.keep_pitch")] {
            assert!(find(&look.pages.borrow(), words).iter().any(|f| f.row.id == id), "{words}");
        }
        // With a line of their own in mpv.conf theirs is used, and no row pretends otherwise.
        std::fs::write(s.folder.0.join("mpv/mpv.conf"), "audio-pitch-correction=no\n").unwrap();
        look.preferences.open();
        assert!(look.row("audio.keep_pitch").is_none());
    });
}

#[test]
fn the_cache_and_the_output_can_be_chosen() {
    tell(async |s| {
        let look = Look::new(s);
        let now = async |name: &str| s.player.ask(name).await;
        assert_eq!((look.shows("video.cache_back"), look.shows("audio.pause_when_gone"), look.shows("audio.exclusive")), (json!("same"), json!(false), json!(false)));
        assert_eq!((now("demuxer-max-back-bytes").await, now("audio-exclusive").await), (Node::Int(75 << 20), Node::Flag(false)));
        look.set("video.cache_back", json!("half"));
        look.set("audio.exclusive", json!(true));
        look.set("audio.pause_when_gone", json!(true));
        assert_eq!((now("demuxer-max-back-bytes").await, now("audio-exclusive").await), (Node::Int((75 << 20) / 2), Node::Flag(true)));
        look.set("video.cache_back", json!("same"));
        assert_eq!(now("demuxer-max-back-bytes").await, Node::Int(75 << 20));
        assert!(s.settings.get_bool("audio", "pause_when_gone"));
        for (words, id) in [("seek memory", "video.cache_back"), ("unplug", "audio.pause_when_gone"), ("only program", "audio.exclusive")] {
            assert!(find(&look.pages.borrow(), words).iter().any(|f| f.row.id == id), "{words}");
        }
    });
}

#[test]
fn what_belongs_to_the_account_reaches_the_server() {
    tell(async |s| {
        let look = Look::new(s);
        look.preferences.open();
        look.until("the languages", |l| l.labels("audioLanguage").len() > 2).await;
        assert_eq!(look.labels("audioLanguage")[..4], ["Any language", "Original language", "English", "French"]);
        assert_eq!(look.labels("subtitleLanguage")[..2], ["Any language", "English"]);
        look.set("audioLanguage", json!("jpn"));
        look.set("subtitleMode", json!("Always"));
        look.set("enableNextEpisodeAutoPlay", json!(false));
        assert_eq!((look.shows("audioLanguage"), look.shows("subtitleMode"), look.shows("enableNextEpisodeAutoPlay")), (json!("jpn"), json!("Always"), json!(false)));
        assert!(look.row("subtitleMode").unwrap().help.contains("regardless"), "the help is of the mode that is chosen");
        let mut saving = s.session.account.saving();
        saving.wait_for(|s| *s == Saving::Done).await.unwrap();
        let kept = s.fake.state().configuration(USER_ID);
        assert_eq!((&kept["AudioLanguagePreference"], &kept["SubtitleMode"], &kept["EnableNextEpisodeAutoPlay"]), (&json!("jpn"), &json!("Always"), &json!(false)));
    });
}

#[test]
fn a_row_is_there_when_it_can_do_something() {
    tell(async |s| {
        let look = Look::new(s);
        assert!(look.row("subtitlerenderpgs").is_some() && look.row("aspectMode").is_none());
        look.set("subtitlerenderpgs", json!(true));
        assert_eq!(look.shows("aspectMode"), json!("contain"));
        look.set("subtitleburnin", json!("all"));
        assert!(look.row("subtitlerenderpgs").is_none() && look.row("aspectMode").is_none());
        // (This player was given no way to change the display.)
        assert!(look.row("video.refreshrate.auto_switch").is_none());
        // Nothing to forget, and nothing was added.
        assert!(look.row("forgetShows").is_none() && look.row("removeSubtitles").is_none());

        let mut user = (*s.session.user()).clone();
        user.policy.get_or_insert_default().enable_video_playback_transcoding = Some(false);
        s.fake.push(json!({ "MessageType": "UserUpdated", "Data": user }));
        look.until("no right to have videos converted", |l| l.row("videoInNetwork").is_none()).await;
        assert!(look.row("subtitleburnin").is_none() && look.row("maxVideoWidth").is_none());
        assert!(look.pages.borrow().iter().all(|p| p.tab != Tab::Quality), "all of that page is about converting");
        assert!(look.pages.borrow().iter().all(|p| p.cards.iter().all(|c| !c.rows.is_empty())), "no empty card is left");
    });
}

/// A setting that is on no page could never be found by anybody.
#[test]
fn every_desktop_setting_is_on_a_page_or_known_to_come_later() {
    tell(async |s| {
        let mut shown: Vec<String> = rows(&Look::new(s).pages.borrow()).into_iter().map(|r| r.id).collect();
        shown.extend(preferences::window(&s.settings, texts()).rows.into_iter().map(|r| r.id));
        shown.extend(updates::card(&no_releases(), &s.settings, texts()).rows.into_iter().map(|r| r.id));
        for section in s.settings.sections() {
            for value in section.values {
                let id = format!("{}.{}", section.key, value.key);
                let later = LATER.iter().any(|l| *l == section.key || *l == id);
                assert!(shown.contains(&id) != later, "{id}: shown {}, later {later}", shown.contains(&id));
            }
        }
        let mut once = shown.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), shown.len(), "each is there once");
    });
}

fn no_releases() -> Updates {
    let program = Program { releases: "http://127.0.0.1:9/".into(), name: "esseFiN".into(), version: "0.1.0".into(), file: None, folder: "none".into() };
    Updates::new(program, None)
}

/// Switched on it looks at once; pressing the button looks as well.
#[test]
fn the_version_has_a_card() {
    tell(async |_| {
        let (settings, updates) = (DesktopSettings::in_memory(), no_releases());
        let card = || updates::card(&updates, &settings, texts());
        let rows: Vec<_> = card().rows.into_iter().map(|r| (r.id, r.label, r.help)).collect();
        assert_eq!(rows[0].0, "main.checkForUpdates");
        assert_eq!((rows[1].0.as_str(), rows[1].1.as_str(), rows[1].2.as_str()), (updates::VERSION, "esseFiN 0.1.0", "Not checked for updates yet."));
        assert!(updates::by_itself(&settings), "it is on at first");
        assert!(updates::set(&updates, &settings, texts(), "main.checkForUpdates", &json!(false)));
        assert!(!updates::by_itself(&settings) && updates.state() == State::Unknown);
        assert!(updates::set(&updates, &settings, texts(), updates::VERSION, &json!(updates::LOOK)));
        assert_eq!(updates.state(), State::Looking);
        assert!(!updates::set(&updates, &settings, texts(), "main.fullscreen", &json!(true)));
        let mut state = updates.watch();
        state.wait_for(|s| matches!(s, State::Failed(_))).await.unwrap();
        let failed = card().rows.remove(1);
        assert!(failed.help.starts_with("Could not update: "), "{}", failed.help);
        let Kind::Actions { buttons, .. } = failed.kind else { panic!("{:?}", failed.kind) };
        assert_eq!(buttons.iter().map(|b| b.value.clone()).collect::<Vec<_>>(), [json!(updates::LOOK)]);
    });
}

/// It is there for somebody who is not signed in as well.
#[test]
fn the_window_can_start_in_full_screen() {
    let (settings, texts) = (DesktopSettings::in_memory(), texts());
    let row = || preferences::window(&settings, texts).rows.remove(0);
    assert_eq!((row().id.as_str(), row().label.as_str(), row().help.as_str()), ("main.fullscreen", "Full screen", "Start in full screen."));
    assert_eq!(row().kind, Kind::Switch(false));
    preferences::set_window(&settings, texts, "main.fullscreen", &json!(true));
    assert!(settings.get_bool("main", "fullscreen"));
    assert_eq!(row().kind, Kind::Switch(true));
}

/// What the card "Appearance" has chosen in a row, and how its choices are called.
fn looks(app: &AppSettings, id: &str) -> (Value, Vec<String>) {
    let row = rows(&[preferences::whole_appearance(app, texts())]).into_iter().find(|r| r.id == id).unwrap();
    assert!(!row.help.is_empty() && row.help != format!("{}Help", row.label), "{id} has no help");
    match row.kind {
        Kind::Choice { options, now } => (now.map_or(Value::Null, |n| options[n].value.clone()), options.into_iter().map(|o| o.label).collect()),
        Kind::Switch(on) => (json!(on), Vec::new()),
        other => panic!("{other:?}"),
    }
}

fn is_found(app: &AppSettings, words: &str, id: &str) {
    assert!(find(&[preferences::whole_appearance(app, texts())], words).iter().any(|f| f.row.id == id), "{words}");
}

#[test]
fn the_first_start_asks_for_little() {
    let app = AppSettings::default();
    let ids = |page: Page| rows(&[page]).into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(preferences::appearance(&app, texts())), ["theme", "colorStyle"]);
    assert_eq!(ids(preferences::whole_appearance(&app, texts())), ["theme", "colorStyle", "palette", "pictureColours", "pictureSize"]);
}

#[test]
fn the_colours_of_the_program_can_be_chosen() {
    let app = AppSettings::default();
    let (now, names) = looks(&app, "palette");
    assert_eq!((now, names), (json!("Purple"), PALETTES.map(|(name, _)| name.to_owned()).to_vec()));
    assert_eq!(looks(&app, "pictureColours").0, json!(true));
    preferences::set_appearance(&app, texts(), "palette", &json!("Teal"));
    preferences::set_appearance(&app, texts(), "pictureColours", &json!(false));
    assert_eq!((app.palette(), looks(&app, "palette").0), (("Teal", 0x006A6A), json!("Teal")));
    assert!(!app.picture_colours() && looks(&app, "pictureColours").0 == json!(false));
    // Not one of them.
    preferences::set_appearance(&app, texts(), "palette", &json!("Beige"));
    assert_eq!(app.palette().0, "Teal");
    is_found(&app, "accent colour", "palette");
    is_found(&app, "orange", "palette");
    is_found(&app, "artwork colours", "pictureColours");
}

#[test]
fn how_large_pictures_are_can_be_chosen() {
    let app = AppSettings::default();
    assert_eq!(looks(&app, "pictureSize"), (json!("normal"), ["Small", "Normal", "Large", "Very large"].map(String::from).to_vec()));
    preferences::set_appearance(&app, texts(), "pictureSize", &json!("very-large"));
    assert_eq!((app.picture_size(), looks(&app, "pictureSize").0), (PictureSize::VeryLarge, json!("very-large")));
    is_found(&app, "larger posters", "pictureSize");
    is_found(&app, "bigger covers", "pictureSize");
}

#[test]
fn the_look_of_subtitles_has_a_preview() {
    tell(async |s| {
        let look = Look::new(s);
        let style = |l: &Look| match l.row("previewBox").unwrap().kind {
            Kind::Look(style) => style,
            other => panic!("{other:?}"),
        };
        // The style that comes with the program stands in "Extra options", over what is chosen here.
        assert_eq!((style(&look).font.as_str(), style(&look).size, style(&look).bold), ("Noto Sans SemiBold", 38.0, true));
        let Kind::Button(ask) = look.row("subtitlesOwn").unwrap().kind else { panic!() };
        assert!(ask.text.contains("Extra options"), "{}", ask.text);
        look.set("subtitlesOwn", Value::Null);
        assert_eq!(s.settings.get_string("other", "other_conf"), "sub-spacing=0\nsub-margin-x=160");
        assert!(look.row("subtitlesOwn").is_none());
        assert_eq!((style(&look).bold, style(&look).margin, style(&look).size), (false, 149.0, 55.0));
        look.set("textWeight", json!("bold"));
        look.set("textColor", json!("#ffff00"));
        look.set("textColor", json!("yellowish"));
        look.set("verticalPosition", json!(4.2));
        look.set("textSize", json!("larger"));
        let now = style(&look);
        assert_eq!((now.bold, now.color, now.bottom, now.margin, now.size), (true, [255, 255, 0, 255], false, 437.0, 81.0));
        assert_eq!((look.shows("verticalPosition"), look.shows("textSize")), (json!(4.0), json!("larger")));
        look.set("verticalPosition", json!(400));
        assert_eq!(look.shows("verticalPosition"), json!(16.0));
        // As mpv has them on its own: nothing that was chosen here counts.
        look.set("subtitleStyling", json!("Native"));
        let now = style(&look);
        assert_eq!((now.bold, now.color, now.margin, now.size, now.border), (false, [255; 4], 22.0, 55.0, 3.0));
        assert!(look.row("textSize").is_none() && look.row("verticalPosition").is_none());
        look.set("subtitleStyling", json!("Custom"));
        assert_eq!(look.shows("textSize"), json!("larger"));
    });
}

#[test]
fn size_and_height_of_subtitles_are_settings_too() {
    tell(async |s| {
        let look = Look::new(s);
        let slider = |id: &str| look.row(id).unwrap().kind;
        assert_eq!(slider("subtitles.player_scale"), Kind::Slider { now: 100.0, min: 50.0, max: 200.0, step: 10.0 });
        assert_eq!(slider("subtitles.player_height"), Kind::Slider { now: 0.0, min: 0.0, max: 40.0, step: 2.0 });
        look.set("subtitles.player_scale", json!(130));
        look.set("subtitles.player_height", json!(6));
        assert_eq!((look.shows("subtitles.player_scale"), look.shows("subtitles.player_height")), (json!(130.0), json!(6.0)));
        let Kind::Look(style) = look.row("previewBox").unwrap().kind else { panic!() };
        assert!((style.size - 38.0 * 1.3).abs() < 0.01, "{}", style.size);
        for (words, id) in [("subtitle bigger", "subtitles.player_scale"), ("subtitle higher", "subtitles.player_height"), ("box behind", "subtitles.background_color")] {
            assert!(find(&look.pages.borrow(), words).iter().any(|f| f.row.id == id), "{words}");
        }
    });
}

/// What was chosen for the look reaches mpv as long as nobody chose otherwise for this player.
#[test]
fn the_look_of_subtitles_is_the_one_of_the_player() {
    tell(async |s| {
        let look = Look::new(s);
        look.set("subtitlesOwn", Value::Null);
        look.set("font", json!("typewriter"));
        let (film, _made) = s.film(12, 20);
        s.player.play(vec![film], Default::default());
        look.until("the film", |_| s.now().open && s.at() > 0.0).await;
        assert_eq!(s.player.ask("sub-font").await, Node::String("Courier New".into()));
        look.set("subtitles.font", json!("serif"));
        look.until("the other font", |_| s.settings.get_string("subtitles", "font") == "serif").await;
        assert_eq!(s.player.ask("sub-font").await, Node::String("serif".into()));
    });
}

#[test]
fn the_sound_devices_of_the_computer_can_be_chosen() {
    tell(async |s| {
        s.settings.set("audio", "device", json!("pulse/gone"));
        let look = Look::new(s);
        look.until("the devices", |l| l.labels("audio.device").len() > 1).await;
        assert_eq!(look.shows("audio.device"), json!("pulse/gone"));
        assert!(look.labels("audio.device").contains(&"[Disconnected device: pulse/gone]".to_owned()));
        look.set("audio.device", json!("auto"));
        assert_eq!(s.settings.get_string("audio", "device"), "auto");
        look.until("the one that is not there to go", |l| !l.labels("audio.device").iter().any(|d| d.contains("gone"))).await;
    });
}

#[test]
fn every_sound_device_has_a_delay_of_its_own() {
    tell(async |s| {
        let look = Look::new(s);
        let kept = || s.settings.get("audio", "device_delays");
        let plays = async || (s.player.ask("audio-delay").await.as_f64().unwrap() * 1000.0).round();
        assert_eq!((look.shows("audio.device_delay"), kept()), (json!(0.0), json!({})));
        look.set("audio.device_delay", json!(118));
        assert_eq!((look.shows("audio.device_delay"), kept(), plays().await), (json!(120.0), json!({ "auto": 120 }), 120.0));
        s.settings.set("audio", "device", json!("pulse/a b"));
        look.until("the other device", |l| l.shows("audio.device_delay") == json!(0.0)).await;
        look.set("audio.device_delay", json!(-900));
        assert_eq!(kept(), json!({ "auto": 120, "pulse/a b": -300 }));
        // (It is not there, so the sound goes where mpv sends it.)
        assert_eq!(plays().await, 120.0);
        s.settings.set("audio", "device", json!("auto"));
        look.until("the first one again", |l| l.shows("audio.device_delay") == json!(120.0)).await;
        look.set("audio.device_delay", json!(0));
        assert_eq!((kept(), plays().await), (json!({ "pulse/a b": -300 }), 0.0));

        // By the rate of the screen: this one says nothing.
        look.set("video.audio_delay.24hz", json!(-100));
        assert_eq!(plays().await, 0.0);
        look.set("video.audio_delay.normal", json!(-30));
        assert_eq!((look.shows("video.audio_delay.normal"), plays().await), (json!(-30.0), -30.0));
        let page = look.pages.borrow().iter().find(|p| p.tab == Tab::Audio).cloned().unwrap();
        let labels: Vec<_> = page.cards.last().unwrap().rows.iter().map(|r| r.label.clone()).collect();
        assert_eq!(labels, ["At 24 Hz", "At 25 Hz", "At 50 Hz", "At all other rates"]);
        // The one of the device, and the one of each refresh rate.
        let found: Vec<String> = find(&look.pages.borrow(), "lip sync late").into_iter().map(|f| f.row.id).collect();
        assert!(found.contains(&"audio.device_delay".to_owned()) && found.len() == 5, "{found:?}");
        assert!(["normal", "24hz", "25hz", "50hz"].iter().all(|at| found.contains(&format!("video.audio_delay.{at}"))), "{found:?}");
    });
}

#[test]
fn what_was_kept_can_be_given_up() {
    tell(async |s| {
        let file = s.folder.0.join("a.srt");
        std::fs::write(&file, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
        let (film, _made) = s.film(11, 20);
        s.player.play(vec![film], Default::default());
        let look = Look::new(s);
        look.until("the film", |_| s.now().open && s.at() > 0.0).await;
        s.player.add_subtitles(vec![file]);
        look.until("the file", |_| s.player.memories().added_files().0 == 1).await;
        look.preferences.open();
        let row = look.row("removeSubtitles").expect("a row for the file");
        assert!(row.label.starts_with("Subtitle files added in esseFiN: 1 ("), "{}", row.label);
        let Kind::Button(ask) = row.kind else { panic!() };
        assert!(ask.text.ends_with('?'));
        look.set("removeSubtitles", Value::Null);
        look.until("no file", |l| l.row("removeSubtitles").is_none()).await;
        assert_eq!(s.player.memories().added_files().0, 0);
    });
}

#[test]
fn settings_are_found_by_other_words() {
    tell(async |s| {
        let pages = Look::new(s).pages.borrow().clone();
        let ids = |text: &str| find(&pages, text).into_iter().map(|f| f.row.id).collect::<Vec<_>>();
        assert_eq!(ids("skip back")[0], "skipBackLength");
        assert_eq!(ids("rewind"), ["skipBackLength", "resumeBack"]);
        assert_eq!(ids("gpu"), ["video.hardwareDecoding"]);
        assert_eq!((ids("context menu"), ids("scroll wheel"), ids("hide overlay")), (vec!["playerRightClick".to_owned()], vec!["playerWheel".to_owned()], vec!["playerControlsStay".to_owned()]));
        assert_eq!(ids("hold keyboard"), ["main.enableInputRepeat"]);
        assert_eq!(ids("downmix"), ["audio.normalize"]);
        assert_eq!((ids("quiet")[..1].to_vec(), ids("dialogue")), (vec!["audio.night".to_owned()], vec!["audio.voices".to_owned()]));
        assert!(ids("stereo").contains(&"allowedAudioChannels".to_owned()), "the choices count too");
        assert!(ids("  ").is_empty() && ids("nothing like this").is_empty());
        let one = &find(&pages, "deinterlace")[0];
        assert_eq!((one.tab, one.place.as_str()), (Tab::Video, "Video"));
        assert_eq!(find(&pages, "cinema")[0].place, "Playback > Next episode");
    });
}

fn id(n: u32) -> String {
    format!("{n:032x}")
}

/// The home page beside the settings. It reads nothing anew by itself.
async fn at_home(s: &Stage) -> (Home, watch::Receiver<HomeState>) {
    let long = std::time::Duration::from_secs(60);
    let home = Home::with(s.session.clone(), Timing { settle: long, again: long, ..Default::default() });
    let mut watch = home.watch();
    until(&mut watch, "the page", |h| !h.loading).await;
    (home, watch)
}

async fn until(watch: &mut watch::Receiver<HomeState>, what: &str, fits: impl Fn(&HomeState) -> bool) {
    let long = std::time::Duration::from_secs(5);
    assert!(tokio::time::timeout(long, watch.wait_for(|h| fits(h))).await.is_ok(), "waited for {what}");
}

fn rows_of(h: &HomeState) -> Vec<&str> {
    h.rows.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn the_parts_of_the_home_page_can_be_chosen() {
    tell(async |s| {
        let look = Look::new(s);
        let (_home, mut watch) = at_home(s).await;
        assert!(rows_of(&watch.borrow()).contains(&"resume"));
        assert_eq!(look.labels("homesection1")[..4], ["My media", "My media (small)", "Active recordings", "Continue watching"]);
        // What stands there without a choice is kept as an empty text, as the web client does.
        assert_eq!((look.shows("homesection0"), look.shows("homesection1"), look.shows("homesection9")), (json!(""), json!(""), json!("")));
        look.set("homesection1", json!("none"));
        assert_eq!((look.shows("homesection1"), s.session.settings.home_section(1).as_str()), (json!("none"), "none"));
        until(&mut watch, "the row to go", |h| !rows_of(h).contains(&"resume")).await;
        look.set("homesection8", json!("resume"));
        until(&mut watch, "the row at its new place", |h| rows_of(h).last() == Some(&"resume")).await;
        look.set("homesection8", json!(""));
        assert_eq!(s.session.settings.home_section(8), "none");
        look.set("hidePlayedInLatest", json!(true));
        assert_eq!(s.session.configuration().hide_played_in_latest, Some(true));
    });
}

#[test]
fn the_home_page_has_the_banner_and_the_width_that_were_chosen() {
    tell(async |s| {
        let look = Look::new(s);
        let (_home, mut watch) = at_home(s).await;
        assert!(watch.borrow().spotlight.is_some());
        assert_eq!((look.shows("homeBanner"), look.labels("homeBanner")), (json!("continue"), ["Continue watching", "Newest", "Off"].map(String::from).to_vec()));
        look.set("homeBanner", json!("off"));
        assert_eq!((look.shows("homeBanner"), s.session.settings.home_banner()), (json!("off"), HomeBanner::Off));
        until(&mut watch, "the banner to go", |h| h.spotlight.is_none() && !h.loading).await;
        look.set("homeBanner", json!("newest"));
        until(&mut watch, "the newest", |h| h.spotlight.as_ref().is_some_and(|t| t.from == From::Newest)).await;

        // How wide the page is belongs to this device.
        assert_eq!(look.shows("wideHome"), json!(false));
        look.set("wideHome", json!(true));
        assert_eq!((look.shows("wideHome"), s.session.settings.app().wide_home()), (json!(true), true));
        for (words, id) in [("spotlight", "homeBanner"), ("full width", "wideHome"), ("24 hours", "datetimelocale")] {
            assert_eq!(find(&look.pages.borrow(), words)[0].row.id, id, "{words}");
        }
    });
}

#[test]
fn dates_have_the_form_that_everybody_chose_for_themselves() {
    tell(async |s| {
        let (texts, folder) = (texts(), Folder::new());
        let player = |session| Player::new(session, Options { texts, ..options(&s.settings, &folder, false) });
        let first = player(s.session.clone());
        let look = Look::of(&first);
        let today = |locale: &str| format_short_date(chrono::Local::now().date_naive(), locale);
        let labels = look.labels("datetimelocale");
        assert_eq!((labels.len(), look.shows("datetimelocale")), (71, json!("")));
        assert_eq!(labels[0], format!("As the language, {}", today("en-us")));
        for (name, locale) in [("Deutsch", "de"), ("日本語", "ja"), ("English (United Kingdom)", "en-gb")] {
            assert!(labels.contains(&format!("{name}, {}", today(locale))), "{name}");
        }
        assert_ne!(today("de"), today("ja"));

        look.set("datetimelocale", json!("de"));
        assert_eq!((look.shows("datetimelocale"), texts.datetime_locale().as_str()), (json!("de"), "de"));
        assert_eq!(texts.language(), "en-us");
        look.set("datetimelocale", json!("en-GB"));
        assert_eq!(texts.datetime_locale(), "en-gb");

        // Somebody else signs in.
        s.fake.rule(Rule { path: "/Users/Me".into(), answer: Answer::Json(json!({ "Id": id(2), "Name": "other" })), ..Default::default() });
        let (_sign_in, other) = signed_in(&s.fake, "t").await;
        assert_eq!(other.user_id(), id(2));
        let second = player(other.clone());
        assert_eq!(texts.datetime_locale(), "en-us", "who chose nothing has the one of the language");
        other.settings.set_date_time_locale("fr");
        let third = player(other);
        assert_eq!(texts.datetime_locale(), "fr");
        let again = player(s.session.clone());
        assert_eq!(texts.datetime_locale(), "en-gb");
        for player in [first, second, third, again] {
            player.close(std::time::Duration::from_secs(10));
        }
    });
}

#[test]
fn libraries_stand_in_the_order_somebody_gave_them() {
    tell(async |s| {
        s.fake.more(1);
        let look = Look::new(s);
        assert!(look.row("viewOrder").is_none(), "nobody asked for them yet");
        look.preferences.open();
        look.until("the libraries", |l| l.row("viewOrder").is_some()).await;
        let (_home, mut watch) = at_home(s).await;
        let Value::Array(mut order) = look.shows("viewOrder") else { panic!("no order") };
        assert!(order.len() > 3 && order[0] == json!(id(10)) && order[1] == json!(id(11)));
        order.swap(0, 1);
        look.set("viewOrder", json!(order));
        assert_eq!(look.shows("viewOrder"), json!(order));
        until(&mut watch, "the other order", |h| h.libraries.first().is_some_and(|l| l.id.as_deref() == Some(&id(11)))).await;
        assert_eq!(s.fake.state().configuration(USER_ID)["OrderedViews"], json!(order));
        // Not an order of these.
        look.set("viewOrder", json!([id(10)]));
        assert_eq!(look.shows("viewOrder"), json!(order));
    });
}

#[test]
fn a_library_can_be_left_out() {
    tell(async |s| {
        s.fake.more(1);
        let look = Look::new(s);
        look.preferences.open();
        look.until("the libraries", |l| l.row("viewOrder").is_some()).await;
        let (_home, mut watch) = at_home(s).await;
        let (films, collections) = (id(10), id(14));
        // What each one can be asked: films are always on the home page, collections have nothing new.
        let there = |of: &str, id: &str| look.row(&format!("{of}:{id}")).is_some();
        assert_eq!((there("mymedia", &films), there("latest", &films), there("landing", &films)), (false, true, true));
        assert_eq!((there("mymedia", &collections), there("latest", &collections)), (true, false));

        look.set(&format!("latest:{films}"), json!(false));
        let row = format!("latest-{films}");
        until(&mut watch, "the new films to go", |h| !rows_of(h).contains(&row.as_str())).await;
        look.set(&format!("mymedia:{collections}"), json!(false));
        until(&mut watch, "the library to go", |h| h.libraries.iter().all(|l| l.id.as_deref() != Some(&collections))).await;
        assert!(there("mymedia", &collections), "it can be brought back");
        look.set(&format!("mymedia:{collections}"), json!(true));
        until(&mut watch, "the library to come back", |h| h.libraries.iter().any(|l| l.id.as_deref() == Some(&collections))).await;

        assert_eq!(look.labels(&format!("landing:{films}"))[..2], ["Movies", "Suggestions"]);
        look.set(&format!("landing:{films}"), json!("genres"));
        assert_eq!(s.session.settings.landing(&films).as_deref(), Some("genres"));
        look.set(&format!("landing:{films}"), json!(""));
        assert_eq!(s.session.settings.landing(&films), None);

        look.set(&format!("grouped:{films}"), json!(true));
        assert_eq!(s.session.configuration().grouped_folders, Some(vec![films]));
    });
}

#[test]
fn how_libraries_are_shown() {
    tell(async |s| {
        let look = Look::new(s);
        let user = &s.session.settings;
        // Without a choice a library is one long list.
        assert_eq!(look.shows("libraryPageSize"), json!("0"));
        look.set("libraryPageSize", json!("50"));
        assert_eq!((look.shows("libraryPageSize"), user.library_page_size()), (json!("50"), 50));
        // One that another program saved.
        user.set_library_page_size(37);
        look.until("it", |l| l.shows("libraryPageSize") == json!("37")).await;
        assert!(look.labels("libraryPageSize").contains(&"37".to_owned()));
        look.set("libraryPageSize", json!("0"));
        assert_eq!(user.library_page_size(), 0);

        for id in ["enableBackdrops", "hideSpoilers", "displayMissingEpisodes", "enableRewatchingInNextUp", "useEpisodeImagesInNextUpAndResume"] {
            assert_eq!(look.shows(id), json!(false), "{id}");
            look.set(id, json!(true));
            assert_eq!(look.shows(id), json!(true), "{id}");
        }
        assert!(user.enable_backdrops() && user.hide_spoilers() && user.enable_rewatching_in_next_up() && user.use_episode_images_in_next_up_and_resume());
        assert_eq!(s.session.configuration().display_missing_episodes, Some(true));
        look.set("detailsBanner", json!(false));
        assert!(!user.details_banner());
        assert_eq!(look.shows("maxDaysForNextUp"), json!("365"));
        look.set("maxDaysForNextUp", json!("30"));
        assert_eq!(user.max_days_for_next_up(), 30);
        for id in ["blurhash", "fastFadein"] {
            assert_eq!(look.shows(id), json!(true), "{id}");
            look.set(id, json!(false));
        }
        assert!(!user.enable_blurhash() && !user.enable_fast_fadein());
        assert_eq!(find(&look.pages.borrow(), "spoilers")[0].tab, Tab::Library);
    });
}

#[test]
fn pages_follow_what_is_set_for_them() {
    tell(async |s| {
        let look = Look::new(s);
        let mut news = s.session.live.listen();
        let mut heard = async |what: &str| {
            let long = std::time::Duration::from_secs(5);
            tokio::time::timeout(long, async { while format!("{:?}", news.recv().await.unwrap()) != what {} }).await.unwrap_or_else(|_| panic!("waited for {what}"));
        };
        look.set("hideSpoilers", json!(true));
        heard("Look").await;
        look.set("enableBackdrops", json!(true));
        heard("Look").await;
        look.set("datetimelocale", json!("de"));
        heard("Look").await;
        look.set("maxDaysForNextUp", json!("30"));
        heard("Arranged").await;
        // This one the server has to know first.
        look.set("displayMissingEpisodes", json!(true));
        heard("Arranged").await;
        assert_eq!(s.fake.state().configuration(USER_ID)["DisplayMissingEpisodes"], json!(true));
    });
}
