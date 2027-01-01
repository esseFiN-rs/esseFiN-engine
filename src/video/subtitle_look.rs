//! How subtitles really look: what "Subtitle appearance" says, and what stands over it (PLY-486).

use super::core::config::{Get, Opts, extra_over, parse_other_conf, subtitle_options};
use super::core::fonts::{NOTO_SANS_JP, NOTO_SANS_SEMIBOLD};
use super::subtitle_style::{BOX, parse_css_color, subtitle_reset_options};

/// mpv has two names for some options.
const ALSO: [(&str, &str); 3] =
    [("sub-outline-size", "sub-border-size"), ("sub-outline-color", "sub-border-color"), ("sub-shadow-color", "sub-back-color")];

fn named(name: &str) -> &str {
    ALSO.iter().find(|(also, _)| *also == name).map_or(name, |(_, name)| name)
}

/// The appearance has its own value for this one.
fn is_of_the_look(name: &str) -> bool {
    subtitle_reset_options().iter().any(|(k, _)| *k == named(name))
}

/// The font that comes with the program, to draw with.
pub const FONT: &[u8] = NOTO_SANS_SEMIBOLD;
/// "Noto Sans JP", regular and semi-bold, for Japanese ones.
pub const JAPANESE_FONTS: [&[u8]; 2] = NOTO_SANS_JP;
const FAMILY: &str = "Noto Sans";

/// Weights at the end of a font's full name.
const WEIGHTS: [(&str, u16); 13] = [
    ("extralight", 200),
    ("ultralight", 200),
    ("extrabold", 800),
    ("ultrabold", 800),
    ("semibold", 600),
    ("demibold", 600),
    ("regular", 400),
    ("medium", 500),
    ("light", 300),
    ("black", 900),
    ("heavy", 900),
    ("thin", 100),
    ("bold", 700),
];

/// The family and the weight of one of mpv's font names: "Noto Sans SemiBold" is "Noto Sans" at
/// 600. In place of a font that is not there stands the one that comes with the program.
pub fn face(name: &str, known: impl Fn(&str) -> bool) -> (String, u16) {
    let name = name.trim();
    if known(name) {
        return (name.to_owned(), 400);
    }
    // The weight may be two words ("Semi Bold").
    let words: Vec<&str> = name.split_whitespace().collect();
    for n in [2, 1] {
        let Some((family, last)) = words.len().checked_sub(n).filter(|at| *at > 0).map(|at| words.split_at(at)) else { continue };
        let Some((_, weight)) = WEIGHTS.iter().find(|(k, _)| last.concat().eq_ignore_ascii_case(k)) else { continue };
        let family = family.join(" ");
        return (if known(&family) { family } else { FAMILY.to_owned() }, *weight);
    }
    (FAMILY.to_owned(), 400)
}

/// Lengths are in a picture that is 720 high.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub size: f32,
    pub bold: bool,
    pub font: String,
    pub color: [u8; 4],
    pub border: f32,
    pub border_color: [u8; 4],
    /// How far a shadow falls, to the right and down.
    pub shadow: f32,
    pub shadow_color: [u8; 4],
    /// The box behind all the lines: its colour, and how far it goes beyond them. It has no shadow.
    pub back: Option<([u8; 4], f32)>,
    pub blur: f32,
    /// At the lower edge, else at the upper one, and this far from it.
    pub bottom: bool,
    pub margin: f32,
    /// Free at both sides.
    pub sides: f32,
}

/// `#rrggbb` and `#aarrggbb`.
fn color(text: &str) -> Option<[u8; 4]> {
    let [a, b, c, d] = parse_css_color(text)?;
    Some(if text.trim().len() == 9 { [b, c, d, a] } else { [a, b, c, d] })
}

impl Look {
    /// From mpv's own, one after the other.
    pub fn of<'a>(options: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let white = [255, 255, 255, 255];
        let mut look = Look {
            size: 55.,
            bold: false,
            font: String::new(),
            color: white,
            border: 3.,
            border_color: [0, 0, 0, 255],
            shadow: 0.,
            shadow_color: [0, 0, 0, 0],
            back: None,
            blur: 0.,
            bottom: true,
            margin: 22.,
            sides: 25.,
        };
        let (mut scale, mut pos, mut boxed) = (1., 100., false);
        for (name, value) in subtitle_reset_options().into_iter().chain(options) {
            let value = value.trim();
            let number = |now: &mut f32| *now = value.parse().unwrap_or(*now);
            let paint = |now: &mut [u8; 4]| *now = color(value).unwrap_or(*now);
            match named(name) {
                "sub-font-size" => number(&mut look.size),
                "sub-scale" => number(&mut scale),
                "sub-pos" => number(&mut pos),
                "sub-bold" => look.bold = value == "yes",
                "sub-font" => look.font = value.to_owned(),
                "sub-color" => paint(&mut look.color),
                "sub-border-size" => number(&mut look.border),
                "sub-border-color" => paint(&mut look.border_color),
                "sub-shadow-offset" => number(&mut look.shadow),
                "sub-back-color" => paint(&mut look.shadow_color),
                "sub-border-style" => boxed = value == BOX,
                "sub-blur" => number(&mut look.blur),
                "sub-align-y" => look.bottom = value != "top",
                "sub-margin-y" => number(&mut look.margin),
                "sub-margin-x" => number(&mut look.sides),
                _ => {}
            }
        }
        look.size *= scale;
        look.border *= scale;
        look.shadow *= scale;
        // (mpv moves them by this part of the room over them.)
        if look.bottom && pos < 100. {
            let highest = 720. - 1.5 * look.size;
            look.margin = (look.margin + (1. - pos / 100.) * (720. - look.margin)).min(highest.max(look.margin));
        }
        if boxed {
            look.back = Some((look.shadow_color, std::mem::take(&mut look.shadow)));
        }
        look
    }
}

/// What stands over the appearance, from low to high.
pub struct Over {
    settings: Opts,
    file: Opts,
    extra: Opts,
}

impl Over {
    /// `file`: what the user's `mpv.conf` sets.
    pub fn new(get: Get, file: Opts) -> Self {
        let extra = get("other", "other_conf").as_str().map(parse_other_conf).unwrap_or_default();
        Self { settings: subtitle_options(get), file, extra }
    }

    pub fn look(&self, own: &[(&'static str, String)]) -> Look {
        let over = [&self.settings, &self.file].into_iter().flatten().map(|(k, v)| (k.as_str(), v.as_str()));
        let below: Vec<(&str, &str)> = own.iter().map(|(k, v)| (*k, v.as_str())).chain(over).collect();
        let extra = extra_over(below.iter().copied(), self.extra.clone());
        Look::of(below.into_iter().chain(extra.iter().map(|(k, v)| (k.as_str(), v.as_str()))))
    }

    /// Some of the look is decided in the user's `mpv.conf`.
    pub fn by_file(&self) -> bool {
        self.file.iter().any(|(k, _)| is_of_the_look(k))
    }

    /// Or in "Extra options".
    pub fn by_extra(&self) -> bool {
        self.extra.iter().any(|(k, _)| is_of_the_look(k))
    }
}

/// "Extra options" without what the appearance has its own values for. The rest stays as written.
pub fn without_look(extra: &str) -> String {
    let stays = |line: &&str| !parse_other_conf(line).iter().any(|(k, _)| is_of_the_look(k));
    extra.lines().filter(stays).collect::<Vec<_>>().join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::video::core::fonts::DEFAULT_SUB_FONT;

    const EXTRA: &str = "sub-font='Noto Sans SemiBold'\nsub-font-size=38\n# mine\nsub-outline-size=1.5\nsub-border-color='#130702'\nsub-margin-x=160\nsub-gauss=1";

    fn over(extra: &'static str, file: &[(&str, &str)]) -> Over {
        let get = move |section: &str, key: &str| match (section, key) {
            ("other", "other_conf") => json!(extra),
            ("subtitles", "size") => json!(64),
            _ => Value::Null,
        };
        Over::new(&get, file.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn what_stands_higher_is_seen() {
        let own = [("sub-font-size", "81".to_owned()), ("sub-color", "#FFFFFF00".to_owned()), ("sub-align-y", "top".to_owned()), ("sub-margin-y", "120".to_owned())];
        let look = over(EXTRA, &[("sub-font-size", "61"), ("sub-shadow-offset", "4"), ("sub-shadow-color", "#80102030")]).look(&own);
        // (Twice as large in the settings of the player.)
        assert_eq!((look.font.as_str(), look.size, look.border, look.shadow), ("Noto Sans SemiBold", 76., 3., 8.));
        assert_eq!((look.color, look.border_color, look.shadow_color), ([255, 255, 0, 255], [0x13, 7, 2, 255], [0x10, 0x20, 0x30, 0x80]));
        assert_eq!((look.bottom, look.margin, look.sides), (false, 120., 160.));
        let alone = Look::of([]);
        assert_eq!((alone.size, alone.border, alone.margin, alone.bottom), (55., 3., 22., true));
        // Higher, at the top as far as they fit, and those that count from the top stay.
        let margin = |options: &[(&'static str, &'static str)]| Look::of(options.iter().copied()).margin.round();
        assert_eq!((margin(&[("sub-pos", "90")]), margin(&[("sub-pos", "10")]), margin(&[("sub-pos", "0")])), (92., 638., 638.));
        assert_eq!(margin(&[("sub-pos", "90"), ("sub-align-y", "top")]), 22.);
    }

    /// As the player draws it, with the style that comes with the program over it.
    #[test]
    fn a_box_has_its_colour_and_no_shadow() {
        let own = [("sub-back-color", "#FF102030".to_owned()), ("sub-border-style", "background-box".to_owned()), ("sub-shadow-offset", "4.0".to_owned())];
        let extra = "sub-shadow-color='#000000'\nsub-shadow-offset=0\nsub-border-size=1.5";
        let look = over(extra, &[]).look(&own);
        assert_eq!((look.back, look.shadow, look.border), (Some(([0x10, 0x20, 0x30, 255], 8.)), 0., 3.));
        assert_eq!(over(extra, &[]).look(&[]).back, None);
        assert_eq!(over(extra, &[("sub-border-style", "outline-and-shadow")]).look(&own).back, None);
    }

    #[test]
    fn fonts_have_a_family_and_a_weight() {
        let known = |name: &str| ["Noto Sans", "Arial", "Arial Black"].contains(&name);
        let face = |name: &str| super::face(name, known);
        assert_eq!(face(DEFAULT_SUB_FONT), ("Noto Sans".into(), 600));
        assert_eq!(face("Arial"), ("Arial".into(), 400));
        assert_eq!(face("Arial Bold"), ("Arial".into(), 700));
        assert_eq!(face("Arial Semi Bold"), ("Arial".into(), 600));
        // A family of its own, not a weight of Arial.
        assert_eq!(face("Arial Black"), ("Arial Black".into(), 400));
        assert_eq!(face("sans-serif"), ("Noto Sans".into(), 400));
        assert_eq!(face("Missing Font"), ("Noto Sans".into(), 400));
    }

    #[test]
    fn who_decides_is_known_and_can_give_way() {
        let both = over(EXTRA, &[("contrast", "3")]);
        assert!(both.by_extra() && !both.by_file());
        assert!(over("", &[("sub-border-color", "#000000")]).by_file());
        assert_eq!(without_look(EXTRA), "# mine\nsub-margin-x=160\nsub-gauss=1");
        assert!(!over("# mine\nsub-margin-x=160", &[]).by_extra());
    }
}
