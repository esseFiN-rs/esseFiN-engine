//! How subtitles look: put together anew at every start, from low to high by mpv, "Subtitle
//! appearance", the settings, the user's `mpv.conf` and "Extra options".

use std::time::Duration;

use essefin_engine::video::player::{Around, PlayOptions};
use mpv::Node;
use serde_json::{Map, Value, json};

use crate::stage::{Stage, tell, tell_with};

async fn option(s: &Stage, name: &str) -> String {
    match s.player.ask(name).await {
        Node::String(text) => text,
        Node::Flag(on) => if on { "yes" } else { "no" }.into(),
        Node::Int(n) => n.to_string(),
        Node::Double(n) => ((n * 100.0).round() / 100.0).to_string(),
        other => format!("{other:?}"),
    }
}

async fn becomes(s: &Stage, name: &str, value: &str) {
    for _ in 0..200 {
        if option(s, name).await == value {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{name} is {}, not {value}", option(s, name).await);
}

fn appearance(s: &Stage, look: &[(&str, &str)]) {
    let look: Map<String, Value> = look.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    s.session.settings.set_subtitle_appearance_settings(&look, None);
}

#[test]
fn from_the_program_itself_to_the_extra_options() {
    tell(async |s| {
        // What comes with the program stands in "Extra options", where it can be changed.
        let (film, _file) = s.film(1, 60);
        appearance(s, &[("textSize", "large"), ("textWeight", "normal"), ("textColor", "#ffff00")]);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        becomes(s, "sub-font", "Noto Sans SemiBold").await;
        becomes(s, "sub-font-size", "38").await;
        becomes(s, "sub-margin-x", "160").await;

        // Without it the appearance shows, at once, and the settings over that.
        s.settings.set("other", "other_conf", json!(""));
        appearance(s, &[("textSize", "larger"), ("textColor", "#ffff00"), ("dropShadow", "none")]);
        becomes(s, "sub-font-size", "81").await;
        becomes(s, "sub-color", "#FFFFFF00").await;
        s.settings.set("subtitles", "size", json!(42));
        s.settings.set("subtitles", "color", json!("#00FFFF"));
        s.settings.set("subtitles", "placement", json!("left,bottom"));
        s.settings.set("subtitles", "ass_style_override", json!("force"));
        becomes(s, "sub-scale", "1.31").await;
        becomes(s, "sub-color", "#FF00FFFF").await;
        becomes(s, "sub-align-x", "left").await;
        becomes(s, "sub-ass-override", "force").await;
        // The next start says the same.
        let (next, _file) = s.film(2, 60);
        s.player.play(vec![next.clone()], PlayOptions::default());
        s.plays(&next).await;
        assert_eq!([option(s, "sub-color").await, option(s, "sub-font-size").await, option(s, "sub-ass-override").await], ["#FF00FFFF", "81", "force"]);
        // "Native": mpv's own.
        appearance(s, &[("textSize", "larger"), ("subtitleStyling", "Native")]);
        becomes(s, "sub-font-size", "55").await;
    });
}

#[test]
fn the_users_mpv_conf_stays_over_them() {
    // (One of them under the name that mpv gave it later, and a list with an entry more.)
    let conf = "sub-font-size=61\nsub-outline-size=4\nsub-color=#112233\nsub-ass-style-overrides-append=Kerning=yes\n";
    let before = move |f: &crate::stage::Folder| std::fs::write(f.0.join("mpv/mpv.conf"), conf).unwrap();
    tell_with(before, async |s| {
        s.settings.set("other", "other_conf", json!("sub-color='#445566'\nsub-file-paths-append=/nowhere"));
        s.settings.set("subtitles", "border_size", json!(2));
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let styles = Node::Array(["ScaledBorderAndShadow=yes", "Kerning=yes"].map(|s| Node::String(s.into())).to_vec());
        for _ in 0..2 {
            becomes(s, "sub-font-size", "61").await;
            becomes(s, "sub-border-size", "4").await;
            becomes(s, "sub-color", "#FF445566").await;
            assert_eq!(s.player.ask("sub-ass-style-overrides").await, styles);
            assert_eq!(s.player.ask("sub-file-paths").await, Node::Array(vec![Node::String("/nowhere".into())]), "once, however often");
            appearance(s, &[("textSize", "larger")]);
            // (Answered after what that sets off.)
            s.player.ask("pause").await;
        }
    });
}

/// The colour alone has mpv draw nothing, and "Extra options" come with a shadow that would be the
/// box's colour and margin.
#[test]
fn a_background_is_a_box_behind_the_text() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let boxed = async |style: &str, color: &str, margin: &str| {
            becomes(s, "sub-border-style", style).await;
            becomes(s, "sub-back-color", color).await;
            becomes(s, "sub-shadow-offset", margin).await;
        };
        boxed("outline-and-shadow", "#FF000000", "0").await;
        s.settings.set("subtitles", "background_color", json!("#FFFFFF"));
        boxed("background-box", "#C0FFFFFF", "4").await;
        s.settings.set("subtitles", "background_transparency", json!("40"));
        boxed("background-box", "#40FFFFFF", "4").await;
        let (next, _file) = s.film(2, 60);
        s.player.play(vec![next.clone()], PlayOptions::default());
        s.plays(&next).await;
        boxed("background-box", "#40FFFFFF", "4").await;
        // Taken back, and as the appearance has it.
        s.settings.set("subtitles", "background_color", json!(""));
        s.settings.set("subtitles", "background_transparency", json!(""));
        boxed("outline-and-shadow", "#FF000000", "0").await;
        appearance(s, &[("textBackground", "#102030")]);
        boxed("background-box", "#FF102030", "4").await;
        appearance(s, &[("textBackground", "transparent")]);
        boxed("outline-and-shadow", "#FF000000", "0").await;
    });
}

#[test]
fn what_a_setting_does_not_say_any_more_goes_back() {
    tell(async |s| {
        s.settings.set("other", "other_conf", json!(""));
        appearance(s, &[("textColor", "#ffff00")]);
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        for (key, value, none) in [("size", json!(42), json!(-1)), ("placement", json!("left,top"), json!("")), ("color", json!("#00FFFF"), json!(""))] {
            s.settings.set("subtitles", key, value);
            becomes(s, "sub-scale", if key == "size" { "1.31" } else { "1" }).await;
            becomes(s, "sub-align-x", if key == "placement" { "left" } else { "center" }).await;
            becomes(s, "sub-pos", if key == "placement" { "10" } else { "100" }).await;
            becomes(s, "sub-color", if key == "color" { "#FF00FFFF" } else { "#FFFFFF00" }).await;
            s.settings.set("subtitles", key, none);
        }
        becomes(s, "sub-color", "#FFFFFF00").await;
    });
}

#[test]
fn size_and_height_are_chosen_while_it_plays() {
    tell(async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(s.now().subtitle_size.rows.is_empty(), "no subtitle is on");
        s.player.set_subtitle(3);
        s.until("the level", |p| p.subtitle_size.value == "Normal" && p.subtitle_size.rows.len() == 5).await;
        for id in ["larger", "larger", "higher", "smaller", "larger"] {
            s.player.subtitle_size_chosen(id.into());
        }
        s.until("what was chosen", |p| p.subtitle_size.value == "120%, 2% higher").await;
        becomes(s, "sub-scale", "1.2").await;
        becomes(s, "sub-pos", "98").await;
        assert_eq!(["player_scale", "player_height"].map(|k| s.settings.get("subtitles", k)), [json!(120), json!(2)]);
        // With the size of the settings, and for the next film too.
        s.settings.set("subtitles", "size", json!(64));
        becomes(s, "sub-scale", "2.4").await;
        let (next, _file) = s.film(2, 60);
        s.player.play(vec![next.clone()], PlayOptions::default());
        s.plays(&next).await;
        assert_eq!([option(s, "sub-scale").await, option(s, "sub-pos").await], ["2.4", "98"]);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_subtitle(3);
        s.until("the level", |p| p.subtitle_size.rows.last().is_some_and(|r| r.id == "normal" && !r.disabled)).await;
        s.player.subtitle_size_chosen("normal".into());
        s.until("as it was", |p| p.subtitle_size.value == "Normal").await;
        becomes(s, "sub-scale", "2").await;
        becomes(s, "sub-pos", "100").await;
        // Their own size is theirs, and can be taken from them.
        s.settings.set("other", "other_conf", json!("sub-scale=1.5"));
        becomes(s, "sub-scale", "1.5").await;
        s.until("that it is set elsewhere", |p| p.subtitle_size.note == "The size is set in your own mpv options.").await;
    });
}

/// Also after the controls, for which the program moves subtitles itself.
#[test]
fn a_height_in_the_users_own_options_stays() {
    let before = |f: &crate::stage::Folder| std::fs::write(f.0.join("mpv/mpv.conf"), "sub-pos=90\n").unwrap();
    tell_with(before, async |s| {
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.player.set_subtitle(3);
        let works = |p: &essefin_engine::video::player::PlayerState| p.subtitle_size.rows.iter().filter(|r| !r.disabled).map(|r| r.id.clone()).collect::<Vec<_>>();
        s.until("that it is set elsewhere", |p| p.subtitle_size.note == "The height is set in your own mpv options." && works(p) == ["smaller", "larger"]).await;
        becomes(s, "sub-pos", "90").await;
        let controls = |high: f64| Around { controls: high > 0.0, clearance: (high, 720.0), ..Default::default() };
        s.player.around(controls(360.0));
        for _ in 0..200 {
            if option(s, "sub-pos").await.parse::<f64>().unwrap() < 60.0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(option(s, "sub-pos").await.parse::<f64>().unwrap() < 60.0);
        s.player.around(controls(0.0));
        becomes(s, "sub-pos", "90").await;
        // "Extra options" stand higher.
        s.settings.set("other", "other_conf", json!("sub-pos=80"));
        becomes(s, "sub-pos", "80").await;
    });
}
