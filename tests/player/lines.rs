//! Japanese subtitles that the program draws itself.

use std::time::Duration;

use essefin_engine::dictionaries::Dictionary;
use essefin_engine::japanese::shown::{Readings, Shown};
use essefin_engine::video::player::keys::PlayerKey;
use essefin_engine::video::player::{Around, Frame, FrameTarget, PlayOptions, PlayerEvent};
use jellyfin_api::models::BaseItemDto;
use tokio::time::sleep;

use crate::stage::{Stage, tell};

const LINE: &str = "（早川(はやかわ) 守(まもる)）\nうん うちの兄貴だよ";

fn srt(text: &str) -> String {
    format!("1\n00:00:00,000 --> 00:00:59,000\n{text}\n")
}

const SCRIPT: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n[V4+ Styles]\n\
    Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
    Style: Default,Arial,30,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,20,1\n\
    Style: Signs,Arial,30,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,8,10,10,20,1\n\n[Events]\n\
    Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
    Dialogue: 0,0:00:00.00,0:00:59.00,Default,,0,0,0,,守(まもる)だな\n\
    Dialogue: 0,0:00:00.00,0:00:59.00,Signs,,0,0,0,,看板\n";

impl Stage {
    fn draws_lines(&self, lines: bool) {
        self.player.around(Around { lines, ..Default::default() });
    }

    /// A film plays with this file as its subtitles.
    async fn with_file(&self, name: &str, text: &str) -> BaseItemDto {
        let (film, _file) = self.film(1, 60);
        self.player.play(vec![film.clone()], PlayOptions::default());
        self.plays(&film).await;
        self.add(name, text).await;
        film
    }

    async fn add(&self, name: &str, text: &str) {
        let file = self.folder.0.join(name);
        std::fs::write(&file, text).unwrap();
        let there = self.now().tracks.subtitles.len();
        self.player.add_subtitles(vec![file]);
        self.until("the added file", |p| p.tracks.subtitles.len() > there && p.tracks.subtitles.last().unwrap().chosen).await;
    }

    async fn shows(&self, what: &str, is_so: impl Fn(&Shown) -> bool) {
        let lines = self.player.lines();
        let end = std::time::Instant::now() + Duration::from_secs(15);
        while !is_so(&lines.borrow()) {
            assert!(std::time::Instant::now() < end, "waited for {what}; there is {:#?}", *lines.borrow());
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn asks(&self, name: &str) -> String {
        self.player.ask_text(name).await
    }

    async fn becomes(&self, name: &str, value: &str) {
        for _ in 0..300 {
            if self.asks(name).await == value {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("{name} is {}, not {value}", self.asks(name).await);
    }
}

fn readings(s: &Shown) -> Vec<(&str, &str)> {
    s.lines.iter().flat_map(|l| l.tokens.iter().flat_map(|t| &t.ruby).map(|r| (&l.text[r.range.clone()], r.text.as_str()))).collect()
}

#[test]
fn a_japanese_line_is_drawn_by_the_program() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        s.shows("the line", |l| !l.lines.is_empty()).await;
        {
            let lines = s.player.lines();
            let l = lines.borrow();
            assert_eq!(l.lines[0].text, "（早川 守）\nうん うちの兄貴だよ");
            assert_eq!(readings(&l), [("早川", "はやかわ"), ("守", "まもる")]);
            assert_eq!((l.readings, l.size, l.pos), (Readings::All, 0.5, 100.0));
        }
        // mpv does not draw it a second time.
        s.becomes("sub-visibility", "no").await;
        assert_eq!(s.now().furigana, Some(Readings::All));

        // It gives way to the controls.
        s.player.around(Around { lines: true, controls: true, clearance: (140.0, 720.0), ..Default::default() });
        s.shows("a higher line", |l| l.pos < 90.0).await;
        s.draws_lines(true);
        s.shows("a line as before", |l| l.pos == 100.0).await;

        // Another track that is not Japanese is mpv's.
        s.add("Film.en.srt", &srt("Hello")).await;
        s.shows("nothing", Shown::is_empty).await;
        s.becomes("sub-visibility", "yes").await;
        assert_eq!(s.now().furigana, None);
    });
}

#[test]
fn the_dictionary_reads_what_has_no_reading() {
    tell(async |s| {
        let Some(all) = &s.dictionaries else { return eprintln!("skipped: no JAPANESE_TEST_DICT") };
        s.draws_lines(true);
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        s.shows("the line", |l| !l.lines.is_empty()).await;
        // It arrives while the line is up.
        all.use_one(Some(Dictionary::Ipadic));
        s.shows("all readings", |l| readings(l) == [("早川", "はやかわ"), ("守", "まもる"), ("兄貴", "あにき")]).await;
        all.use_one(None);
        s.shows("those of the file", |l| readings(l).len() == 2).await;
    });
}

#[test]
fn furigana_is_switched_by_key_and_by_hand() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        s.until("furigana", |p| p.furigana == Some(Readings::All)).await;
        s.player.press(PlayerKey::Furigana, false);
        s.until("on hover", |p| p.furigana == Some(Readings::Hover)).await;
        s.event("its name", |e| matches!(e, PlayerEvent::Flash { text, .. } if text == "Furigana: On hover")).await;
        s.player.press(PlayerKey::Furigana, false);
        s.until("off", |p| p.furigana == Some(Readings::Off)).await;
        s.shows("a line without", |l| l.readings == Readings::Off && !l.lines.is_empty()).await;
        s.player.press(PlayerKey::Furigana, false);
        s.until("all again", |p| p.furigana == Some(Readings::All)).await;
        s.player.set_furigana(Readings::Off);
        s.until("off", |p| p.furigana == Some(Readings::Off)).await;
        // A film belongs to no show: it is the setting that changed.
        assert_eq!(s.settings.get_string("japanese", "furigana"), "off");
        s.settings.set("japanese", "furigana_size", 0.6.into());
        s.shows("larger ones", |l| l.size == 0.6).await;
        // Without the tools mpv draws everything.
        s.settings.set("japanese", "enabled", false.into());
        s.shows("nothing", Shown::is_empty).await;
        s.becomes("sub-visibility", "yes").await;
        s.settings.set("japanese", "enabled", true.into());
        s.shows("the line again", |l| !l.lines.is_empty()).await;
    });
}

#[test]
fn a_show_keeps_its_furigana() {
    tell(async |s| {
        s.draws_lines(true);
        let (one, two) = (s.episode(1, 60), s.episode(2, 60));
        s.player.play(vec![one.clone(), two.clone()], PlayOptions::default());
        s.plays(&one).await;
        s.add("Halls.ja.srt", &srt(LINE)).await;
        s.until("furigana", |p| p.furigana.is_some()).await;
        s.player.set_furigana(Readings::Off);
        s.until("off", |p| p.furigana == Some(Readings::Off)).await;
        assert_eq!(s.settings.get_string("japanese", "furigana"), "all", "only here");
        s.player.next_track();
        s.plays(&two).await;
        s.add("Halls 2.ja.srt", &srt(LINE)).await;
        s.until("off there too", |p| p.furigana == Some(Readings::Off)).await;
    });
}

#[test]
fn a_track_without_a_language_is_looked_into() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.srt", &srt(LINE)).await;
        s.shows("the line", |l| !l.lines.is_empty()).await;
        s.add("Other.srt", &srt("Hello")).await;
        s.shows("nothing", Shown::is_empty).await;
        s.becomes("sub-visibility", "yes").await;
    });
}

/// The small window: there mpv draws them.
#[test]
fn mpv_draws_when_the_program_does_not() {
    tell(async |s| {
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        let line = s.player.observe("sub-text").await.unwrap();
        s.until("mpv's line", |_| line.borrow().as_str().is_some_and(|t| t.contains("兄貴"))).await;
        assert!(s.player.lines().borrow().is_empty() && s.now().furigana.is_none());
        // Its own font has no kana.
        s.becomes("sub-font", "Noto Sans JP SemiBold").await;
        s.draws_lines(true);
        s.shows("the line", |l| !l.lines.is_empty()).await;
        s.becomes("sub-visibility", "no").await;
        s.draws_lines(false);
        s.shows("nothing", Shown::is_empty).await;
        s.becomes("sub-visibility", "yes").await;
        s.player.set_subtitle(-1);
        s.becomes("sub-font", "Noto Sans SemiBold").await;
    });
}

/// A binding of the user hides mpv's subtitles: that means the line, wherever it is drawn.
#[test]
fn the_users_own_switch_works() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        s.shows("the line", |l| !l.lines.is_empty()).await;
        s.becomes("sub-visibility", "no").await;
        s.player.command("cycle sub-visibility".into());
        s.shows("nothing", Shown::is_empty).await;
        s.becomes("sub-visibility", "no").await;
        s.player.command("cycle sub-visibility".into());
        s.shows("the line again", |l| !l.lines.is_empty()).await;
        s.player.command("cycle sub-visibility".into());
        s.shows("nothing again", Shown::is_empty).await;
        // mpv has it as it was left.
        s.draws_lines(false);
        sleep(Duration::from_millis(200)).await;
        assert_eq!(s.asks("sub-visibility").await, "no");
    });
}

/// A saved picture is mpv's work: it has the line too.
#[test]
fn a_saved_picture_has_the_line() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.ja.srt", &srt(LINE)).await;
        s.shows("the line", |l| !l.lines.is_empty()).await;
        s.becomes("sub-visibility", "no").await;
        s.player.set_paused(true);
        s.until("a pause", |p| p.paused).await;
        let mut pictures = Vec::new();
        for (n, subtitles) in [(1, true), (2, false)] {
            s.player.take_frame(subtitles, FrameTarget::Clipboard);
            let copied = || s.events.lock().unwrap().iter().filter_map(|e| if let PlayerEvent::FrameCopied { frame: Frame::Pixels { rgba, .. }, .. } = e { Some(rgba.clone()) } else { None }).collect::<Vec<_>>();
            s.until("a picture", |_| copied().len() == n).await;
            pictures.push(copied()[n - 1].clone());
        }
        // (They are small: the letters are a few grey spots.)
        let other = pictures[0].iter().zip(pictures[1].iter()).filter(|(a, b)| a.abs_diff(**b) > 20).count();
        assert!(other > 20, "{other} differ");
        s.becomes("sub-visibility", "no").await;
        s.shows("the line again", |l| !l.lines.is_empty()).await;
    });
}

#[test]
fn a_second_line_stands_below() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.en.srt", &srt("What a brother")).await;
        let english = s.now().tracks.subtitles.last().unwrap().index;
        s.add("Film.ja.srt", &srt(LINE)).await;
        s.player.set_second_subtitle(english);
        s.shows("both", |l| !l.lines.is_empty() && l.below == "What a brother").await;
        s.becomes("secondary-sub-visibility", "no").await;
        s.draws_lines(false);
        s.becomes("secondary-sub-visibility", "yes").await;
    });
}

#[test]
fn the_signs_of_a_script_stay_with_mpv() {
    tell(async |s| {
        s.draws_lines(true);
        s.with_file("Film.ja.ass", SCRIPT).await;
        s.shows("what is said", |l| l.lines.len() == 1 && l.lines[0].text == "守だな").await;
        s.becomes("sub-visibility", "yes").await;
        assert!(s.asks("sub-ass-style-overrides").await.contains("Default.PrimaryColour"), "{}", s.asks("sub-ass-style-overrides").await);
        s.draws_lines(false);
        s.shows("nothing", Shown::is_empty).await;
        let left = s.asks("sub-ass-style-overrides").await;
        assert!(!left.contains("Default.PrimaryColour") && left.contains("ScaledBorderAndShadow"), "{left}");
    });
}
