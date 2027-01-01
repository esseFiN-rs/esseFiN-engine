//! How the user wants subtitles to look (PREF-143…PREF-155, PREF-176, PREF-177, web
//! `subtitleappearancehelper.js`), as options of mpv.

use serde_json::{Map, Value};

pub(crate) fn json_str(m: &Map<String, Value>, key: &str) -> String {
    match m.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn or(s: String, default: &str) -> String {
    if s.is_empty() { default.to_owned() } else { s }
}

/// Text-shadow recipe of `dropShadow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shadow {
    None,
    /// 0.04em white top-left / black bottom-right pairs.
    Raised,
    Depressed,
    /// 0.03/0.05em black outline.
    Uniform,
    /// `#000 0 0 7px` glow (the default).
    Glow,
}

/// Computed subtitle style (`getStyles(settings, preview)`), unit-free.
#[derive(Clone, Debug, PartialEq)]
pub struct SubStyle {
    /// Font size relative to the container (`em`); `small` = 1.0 (`inherit`).
    pub size_em: f32,
    pub bold: bool,
    /// Font family to request (the first family of the web stack available on desktops).
    pub family: String,
    pub small_caps: bool,
    /// `#rrggbb` (or other CSS colour text from older clients).
    pub color: String,
    /// `transparent` or a CSS colour.
    pub background: String,
    pub shadow: Shadow,
    /// `verticalPosition` line number (negative = from the bottom).
    pub position: i32,
}

impl SubStyle {
    /// Margin from the anchored edge in `em` (line height 1.35em): bottom-anchored for negative
    /// positions with `|pos+1|` lines, else top-anchored with `pos` lines (PREF-151).
    pub fn margin_em(&self) -> (bool, f32) {
        if self.position < 0 { (true, (self.position + 1).abs() as f32 * 1.35) } else { (false, self.position as f32 * 1.35) }
    }
}

/// `getTextStyles` for an appearance object.
pub fn style(a: &Map<String, Value>) -> SubStyle {
    let s = |k: &str| json_str(a, k);
    let size_em = match s("textSize").as_str() {
        "smaller" => 0.8,
        "small" => 1.0,
        "larger" => 2.0,
        "extralarge" => 2.2,
        "large" => 1.72,
        _ => 1.36,
    };
    let shadow = match s("dropShadow").as_str() {
        "raised" => Shadow::Raised,
        "depressed" => Shadow::Depressed,
        "uniform" => Shadow::Uniform,
        "none" => Shadow::None,
        _ => Shadow::Glow,
    };
    let (family, small_caps) = match s("font").as_str() {
        "typewriter" => ("Courier New", false),
        "print" => ("Georgia", false),
        "console" => ("Consolas", false),
        // Lucida Handwriting / Brush Script MT ship with Office only; Segoe Script with Windows.
        "cursive" => (if cfg!(windows) { "Segoe Script" } else { "cursive" }, false),
        "casual" => ("Gabriola", false),
        "smallcaps" => ("Copperplate Gothic", true),
        _ => ("", false),
    };
    SubStyle {
        size_em,
        bold: s("textWeight") == "bold",
        family: family.to_owned(),
        small_caps,
        color: or(s("textColor"), "#ffffff"),
        background: or(s("textBackground"), "transparent"),
        shadow,
        position: s("verticalPosition").trim().parse().unwrap_or(-3),
    }
}

/// Parse `#rgb` / `#rrggbb` / `#rrggbbaa` / `transparent` into RGBA.
pub fn parse_css_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some([0, 0, 0, 0]);
    }
    let hex = s.strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    match hex.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(hex.get(i..i + 1)?, 16).ok().map(|v| v * 17);
            Some([d(0)?, d(1)?, d(2)?, 255])
        }
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

/// mpv's default `sub-font-size` (scaled to a 720-pixel-high window).
pub const MPV_DEFAULT_FONT_SIZE: f32 = 55.0;

/// The `sub-border-style` with a box behind the text, in `sub-back-color`.
pub const BOX: &str = "background-box";
/// How far the box goes beyond the text. (`sub-shadow-offset` says it: there is no shadow then.)
pub const BOX_MARGIN: f32 = 4.0;

/// mpv options reproducing the appearance for text subtitles (PREF-155, PREF-176, PREF-177).
/// `Native` styling leaves mpv's own defaults (an empty list apart from bitmap scaling).
/// ASS/SSA subtitles keep their embedded styles (`sub-ass-override=yes` only touches plain text).
pub fn mpv_options(a: &Map<String, Value>, render_pgs: bool) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    // Bitmap subtitles: stretch to the window, or keep them inside the video area.
    let aspect = or(json_str(a, "aspectMode"), "contain");
    if render_pgs {
        out.push(("stretch-image-subs-to-screen", if aspect == "stretch" { "yes" } else { "no" }.to_owned()));
    }
    if json_str(a, "subtitleStyling") == "Native" {
        return out;
    }
    let st = style(a);
    let size = (MPV_DEFAULT_FONT_SIZE * st.size_em / 1.36).round();
    out.push(("sub-ass-override", "yes".into()));
    out.push(("sub-font-size", format!("{size}")));
    out.push(("sub-bold", if st.bold { "yes" } else { "no" }.into()));
    if !st.family.is_empty() {
        out.push(("sub-font", st.family.clone()));
    }
    let mpv_color = |rgba: [u8; 4]| format!("#{:02X}{:02X}{:02X}{:02X}", rgba[3], rgba[0], rgba[1], rgba[2]);
    out.push(("sub-color", mpv_color(parse_css_color(&st.color).unwrap_or([255, 255, 255, 255]))));
    // (The shadow has this colour too: with none it could not be seen.)
    let clear = if matches!(st.shadow, Shadow::Raised | Shadow::Depressed) { [0, 0, 0, 255] } else { [0; 4] };
    let back = parse_css_color(&st.background).filter(|c| c[3] > 0);
    out.push(("sub-back-color", mpv_color(back.unwrap_or(clear))));
    if back.is_some() {
        out.push(("sub-border-style", BOX.into()));
    }
    let (border, shadow, blur) = match st.shadow {
        Shadow::None => (0.0, 0.0, 0.0),
        Shadow::Raised | Shadow::Depressed => (0.0, 0.04 * size, 0.0),
        Shadow::Uniform => (0.05 * size, 0.0, 0.0),
        Shadow::Glow => (0.05 * size, 0.0, 0.13 * size),
    };
    let shadow = if back.is_some() { BOX_MARGIN } else { shadow };
    out.push(("sub-border-color", "#FF000000".into()));
    out.push(("sub-border-size", format!("{border:.1}")));
    out.push(("sub-shadow-offset", format!("{shadow:.1}")));
    out.push(("sub-blur", format!("{:.1}", blur / 10.0)));
    let (bottom, lines_em) = st.margin_em();
    out.push(("sub-align-y", if bottom { "bottom" } else { "top" }.into()));
    out.push(("sub-margin-y", format!("{}", (lines_em * size).round())));
    out
}

/// mpv's own defaults for the properties the user subtitle style sets, restored before each
/// style is applied so a switch to "Native" styling takes effect (PREF-176).
pub fn subtitle_reset_options() -> [(&'static str, &'static str); 13] {
    [
        ("sub-ass-override", "scale"),
        ("sub-font-size", "55"),
        ("sub-bold", "no"),
        ("sub-font", "sans-serif"),
        ("sub-color", "#FFFFFFFF"),
        ("sub-back-color", "#00000000"),
        ("sub-border-style", "outline-and-shadow"),
        ("sub-border-color", "#FF000000"),
        ("sub-border-size", "3"),
        ("sub-shadow-offset", "0"),
        ("sub-blur", "0"),
        ("sub-align-y", "bottom"),
        ("sub-margin-y", "22"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_matches_appearance_helper() {
        let mut a = Map::new();
        let st = style(&a);
        assert_eq!(st.size_em, 1.36);
        assert_eq!(st.shadow, Shadow::Glow);
        assert_eq!(st.position, -3);
        assert_eq!(st.margin_em(), (true, 2.7));
        a.insert("textSize".into(), "smaller".into());
        a.insert("dropShadow".into(), "uniform".into());
        a.insert("font".into(), "smallcaps".into());
        a.insert("textWeight".into(), "bold".into());
        a.insert("verticalPosition".into(), "2".into());
        let st = style(&a);
        assert_eq!(st.size_em, 0.8);
        assert_eq!(st.shadow, Shadow::Uniform);
        assert!(st.small_caps && st.bold);
        let (bottom, m) = st.margin_em();
        assert!(!bottom && (m - 2.7).abs() < 1e-6);
    }

    #[test]
    fn colors_and_mpv_mapping() {
        assert_eq!(parse_css_color("#ff8000"), Some([255, 128, 0, 255]));
        assert_eq!(parse_css_color("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_css_color("transparent"), Some([0, 0, 0, 0]));
        assert_eq!(parse_css_color("red"), None);
        let mut a = Map::new();
        a.insert("textColor".into(), Value::from("#ffff00"));
        a.insert("verticalPosition".into(), Value::from(-3));
        let o = mpv_options(&a, true);
        let get = |k: &str| o.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("sub-color").as_deref(), Some("#FFFFFF00"));
        assert_eq!(get("sub-back-color").as_deref(), Some("#00000000"));
        assert_eq!(get("sub-font-size").as_deref(), Some("55"));
        assert_eq!(get("sub-align-y").as_deref(), Some("bottom"));
        assert_eq!(get("sub-margin-y").as_deref(), Some("149"));
        assert_eq!(get("stretch-image-subs-to-screen").as_deref(), Some("no"));
        // A shadow has a colour, or mpv shows none. (What was chosen for behind the text stays.)
        let back = |a: &Map<String, Value>| mpv_options(a, false).into_iter().find(|(n, _)| *n == "sub-back-color").unwrap().1;
        a.insert("dropShadow".into(), Value::from("raised"));
        assert_eq!(back(&a), "#FF000000");
        a.insert("textBackground".into(), Value::from("#102030"));
        assert_eq!(back(&a), "#FF102030");
        a.insert("subtitleStyling".into(), Value::from("Native"));
        assert_eq!(mpv_options(&a, false), vec![]);
    }

    fn with(look: &[(&str, &str)]) -> Vec<(&'static str, String)> {
        mpv_options(&look.iter().map(|(k, v)| (k.to_string(), Value::from(*v))).collect(), false)
    }

    /// mpv draws none as long as it is only told a colour.
    #[test]
    fn a_background_is_a_box() {
        let get = |o: &[(&str, String)], k: &str| o.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        for shadow in ["none", "raised", ""] {
            let o = with(&[("textBackground", "#102030"), ("dropShadow", shadow)]);
            assert_eq!(get(&o, "sub-border-style").as_deref(), Some("background-box"), "{shadow}");
            assert_eq!((get(&o, "sub-back-color").as_deref(), get(&o, "sub-shadow-offset").as_deref()), (Some("#FF102030"), Some("4.0")), "{shadow}");
        }
        for none in ["", "transparent", "#10203000"] {
            let o = with(&[("textBackground", none), ("dropShadow", "raised")]);
            assert_eq!((get(&o, "sub-border-style"), get(&o, "sub-shadow-offset").as_deref()), (None, Some("2.2")), "{none}");
        }
    }

    /// What is missing there would stay on for the next look.
    #[test]
    fn everything_the_look_sets_is_taken_back() {
        let reset = subtitle_reset_options();
        for background in ["", "#102030"] {
            for shadow in ["", "none", "raised", "depressed", "uniform"] {
                for font in ["", "typewriter", "smallcaps"] {
                    for (name, _) in with(&[("textBackground", background), ("dropShadow", shadow), ("font", font)]) {
                        assert!(reset.iter().any(|(k, _)| *k == name), "{name}");
                    }
                }
            }
        }
    }
}
