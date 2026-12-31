//! The pages of the settings, against the pretend server and a player.

use std::sync::Arc;

use essefin_engine::jellyfin::account::Saving;
use essefin_engine::preferences::{self, Kind, LATER, Page, Preferences, Row, Tab, find};
use essefin_engine::settings::app::PlayerControls;
use essefin_engine::settings::desktop::DesktopSettings;
use essefin_engine::text::Texts;
use fake_server::USER_ID;
use mpv::Node;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::stage::{Stage, tell};

struct Look {
    preferences: Preferences,
    pages: watch::Receiver<Arc<Vec<Page>>>,
}

impl Look {
    fn new(s: &Stage) -> Self {
        let preferences = s.player.preferences();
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

        // Of the desktop settings, each with the type the player reads.
        look.set("video.cache", json!(150));
        assert_eq!((s.settings.get("video", "cache"), look.shows("video.cache")), (json!(150), json!(150)));
        look.set("video.cache", json!("12 tons"));
        assert_eq!(s.settings.get("video", "cache"), json!(150), "not one of the choices");
        look.set("video.deinterlace", json!(true));
        assert!(s.settings.get_bool("video", "deinterlace"));
        s.settings.set("audio", "normalize", json!(false));
        look.until("a change from elsewhere", |l| l.shows("audio.normalize") == json!(false)).await;

        look.set("segmentTypeAction__Intro", json!("Skip"));
        assert_eq!(user.get("segmentTypeAction__Intro", false).as_deref(), Some("Skip"));
        assert_eq!((look.shows("segmentTypeAction__Outro"), look.shows("segmentTypeAction__Recap")), (json!("AskToSkip"), json!("None")));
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
        assert!(ids("stereo").contains(&"allowedAudioChannels".to_owned()), "the choices count too");
        assert!(ids("  ").is_empty() && ids("nothing like this").is_empty());
        let one = &find(&pages, "deinterlace")[0];
        assert_eq!((one.tab, one.place.as_str()), (Tab::Video, "Video"));
        assert_eq!(find(&pages, "cinema")[0].place, "Playback > Next episode");
    });
}
