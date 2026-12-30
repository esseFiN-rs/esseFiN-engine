//! How subtitles look: put together anew at every start, from low to high by mpv, "Subtitle
//! appearance", the settings, the user's `mpv.conf` and "Extra options".

use std::time::Duration;

use essefin_engine::video::player::PlayOptions;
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
