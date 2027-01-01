//! The program's own filter for the sound of videos: clearer voices, an equaliser, a night mode,
//! mono and the balance, in this order.
//!
//! All are one filter of mpv with a name of its own. It stands before all others, so that the
//! user's filters and the AC3 encoder get what it made.

use std::sync::OnceLock;

use mpv::Mpv;
use serde_json::Value;

use super::config::Get;
use super::string_setting;

pub const LABEL: &str = "essefin";
/// What the filter is made of. Not every library of mpv has all of them.
const PARTS: &str = "acompressor,aformat,alimiter,equalizer,pan,volume";

/// `audio.night`: loud and quiet closer together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Night {
    #[default]
    Off,
    Light,
    Strong,
}

/// `audio.voices`: what is said against music and effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Voices {
    #[default]
    Mixed,
    Clear,
    Clearer,
}

/// The middles of the equaliser's bands in Hz, and how far each goes up and down in dB.
pub const EQ_BANDS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const EQ_RANGE: f64 = 12.0;
/// How narrow a band is.
const EQ_Q: f64 = 1.41;
/// What the bands need: a rate that has all of them (ffmpeg takes no list of rates here), and no
/// whole numbers, which would be cut off at full scale before the limiter.
const EQ_SOUND: &str = "aformat=sample_fmts=fltp:sample_rates=48000";

/// Curves to choose from, with the keys of their names.
pub const CURVES: [(&str, &str, [f64; 10]); 4] = [
    ("flat", "EqualizerFlat", [0.0; 10]),
    ("bass", "EqualizerBass", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("voices", "EqualizerVoices", [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0]),
    ("treble", "EqualizerTreble", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 4.0, 5.0, 6.0]),
];

/// What the filter is to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wanted {
    pub night: Night,
    pub voices: Voices,
    /// dB for each of [`EQ_BANDS`]; nothing but 0 while the equaliser is off.
    pub eq: [f64; 10],
    pub mono: bool,
    /// From -1 (only the left side) to 1.
    pub balance: f64,
    /// mpv makes stereo out of everything.
    pub to_stereo: bool,
    /// What is mixed together does not get louder (`audio.normalize`).
    pub normalize: bool,
}

impl Wanted {
    /// Only a slider was moved since.
    pub fn slid_from(&self, before: &Self) -> bool {
        self != before && *self == Self { eq: self.eq, balance: self.balance, ..*before }
    }
}

/// Why it changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoFilter {
    /// The sound goes to the device as it is in the file.
    PassedThrough,
    /// The library of mpv has no such filters.
    Missing,
}

/// Anything else than the values that are known is the default.
pub fn wanted(get: Get) -> Wanted {
    let night = match string_setting(get, "audio", "night", "off").as_str() {
        "light" => Night::Light,
        "strong" => Night::Strong,
        _ => Night::Off,
    };
    let voices = match string_setting(get, "audio", "voices", "mixed").as_str() {
        "clear" => Voices::Clear,
        "clearer" => Voices::Clearer,
        _ => Voices::Mixed,
    };
    let on = |key: &str| get("audio", key) == Value::Bool(true);
    let balance = get("audio", "balance").as_f64().unwrap_or(0.0).clamp(-1.0, 1.0);
    let eq = if on("eq_on") { gains(&get("audio", "eq")) } else { [0.0; 10] };
    Wanted { night, voices, eq, mono: on("mono"), balance, to_stereo: false, normalize: get("audio", "normalize") != Value::Bool(false) }
}

/// The setting `audio.eq`. Anything else than ten numbers is flat.
pub fn gains(value: &Value) -> [f64; 10] {
    let all: Option<Vec<f64>> = value.as_array().and_then(|all| all.iter().map(Value::as_f64).collect());
    let all = all.and_then(|all| <[f64; 10]>::try_from(all).ok()).unwrap_or_default();
    all.map(|gain| gain.clamp(-EQ_RANGE, EQ_RANGE))
}

/// How many channels a layout has whose third one is the centre, as the filters count them.
fn with_centre(layout: &str) -> Option<usize> {
    Some(match layout {
        "3.0" => 3,
        "3.1" | "4.0" => 4,
        "4.1" | "5.0" | "5.0(side)" => 5,
        "5.1" | "5.1(side)" | "6.0" => 6,
        "6.1" | "6.1(back)" | "7.0" => 7,
        "7.1" | "7.1(wide)" | "7.1(wide-side)" => 8,
        _ => return None,
    })
}

/// The channels of a layout in the filters' order: left, right, centre (also the one at the back)
/// and bass.
fn sides(layout: &str) -> Option<&'static str> {
    Some(match layout {
        "mono" => "c",
        "stereo" | "downmix" => "lr",
        "2.1" => "lrb",
        "3.0" | "3.0(back)" => "lrc",
        "3.1" => "lrcb",
        "4.0" => "lrcc",
        "quad" | "quad(side)" => "lrlr",
        "4.1" => "lrcbc",
        "5.0" | "5.0(side)" => "lrclr",
        "5.1" | "5.1(side)" => "lrcblr",
        "6.0" => "lrcclr",
        "6.0(front)" => "lrlrlr",
        "6.1" => "lrcbclr",
        "6.1(back)" => "lrcblrc",
        "6.1(front)" => "lrblrlr",
        "7.0" | "7.0(front)" => "lrclrlr",
        "7.1" | "7.1(wide)" | "7.1(wide-side)" => "lrcblrlr",
        _ => return None,
    })
}

/// Mono and the balance, which need a left and a right side, and whether what comes out can be
/// louder than what goes in. What is mixed is mixed as mpv does it.
fn mix(w: &Wanted, layout: &str) -> Option<(String, bool)> {
    let known = sides(layout);
    let mono = w.mono && known != Some("c");
    let balanced = w.balance != 0.0 && (w.mono || w.to_stereo || matches!(known, Some("c" | "lr")));
    if !mono && !balanced {
        return None;
    }
    let all = known.unwrap_or("lr");
    let share = |channel: char, side: char| match channel {
        'c' => std::f64::consts::FRAC_1_SQRT_2,
        c if c == side => 1.0,
        _ => 0.0,
    };
    let sum: f64 = all.chars().map(|c| share(c, 'l')).sum();
    let down = if w.normalize { sum.max(1.0) } else { 1.0 };
    let side = |side: char, gain: f64| {
        let parts = all.chars().enumerate().filter_map(|(n, c)| {
            let share = if mono { (share(c, 'l') + share(c, 'r')) / 2.0 } else { share(c, side) };
            (share > 0.0).then(|| format!("{:.3}*c{n}", share / down * gain))
        });
        parts.collect::<Vec<_>>().join("+")
    };
    let (left, right) = if balanced { ((1.0 - w.balance).min(1.0), (1.0 + w.balance).min(1.0)) } else { (1.0, 1.0) };
    let first = if known.is_none() { "aformat=channel_layouts=stereo," } else { "" };
    Some((format!("{first}pan=stereo|c0={}|c1={}", side('l', left), side('r', right)), sum > down))
}

const LIMITER: &str = "alimiter=limit=-1dB:level=false";

/// The filters for sound in this layout (mpv's name of it). None: it stays as it is.
pub fn graph(w: &Wanted, layout: &str) -> Option<String> {
    let (night, voices) = (w.night, w.voices);
    let mut parts = Vec::new();
    // Nothing is made louder, so nothing can distort: all the rest goes down instead.
    let down = match voices {
        Voices::Mixed => None,
        Voices::Clear => Some((0.708, 2)),
        Voices::Clearer => Some((0.501, 4)),
    };
    if let Some((rest, peak)) = down {
        parts.push(match with_centre(layout) {
            Some(channels) => {
                let all = (0..channels).map(|c| if c == 2 { "c2=c2".to_owned() } else { format!("c{c}={rest}*c{c}") });
                format!("pan={layout}|{}", all.collect::<Vec<_>>().join("|"))
            }
            // Voices are in with the rest: what makes them clear is between 1 and 4 kHz.
            None => format!("volume=-{peak}dB,equalizer=f=2000:t=o:w=2:g={peak}"),
        });
    }
    if w.eq != [0.0; 10] {
        parts.push(EQ_SOUND.to_owned());
        let bands = EQ_BANDS.iter().zip(w.eq).filter(|(_, gain)| *gain != 0.0);
        parts.extend(bands.map(|(hz, gain)| format!("equalizer=f={hz}:t=q:w={EQ_Q}:g={gain:.1}")));
    }
    // The limiter takes what comes too suddenly for the compressor.
    let squeeze = match night {
        Night::Off => None,
        Night::Light => Some("threshold=-24dB:ratio=3:knee=4:attack=20:release=300:makeup=4dB"),
        Night::Strong => Some("threshold=-32dB:ratio=6:knee=6:attack=10:release=400:makeup=9dB"),
    };
    if let Some(how) = squeeze {
        parts.push(format!("acompressor={how}:link=maximum,{LIMITER}"));
    }
    let mixed = mix(w, layout);
    let louder = night == Night::Off && w.eq.iter().any(|gain| *gain > 0.0) || mixed.as_ref().is_some_and(|(_, louder)| *louder);
    parts.extend(mixed.map(|(how, _)| how));
    if louder {
        parts.push(LIMITER.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

/// Whether mpv's library has all that the filter is made of. It is asked once, with an mpv that
/// never plays: one that plays nothing yet takes any filter, and then opens the file without sound.
pub fn there() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(|| {
        let missing = Mpv::create().and_then(|mpv| takes(&mpv, PARTS)).err();
        if let Some(e) = &missing {
            log::warn!("no filters for the sound of videos: mpv lacks one of {PARTS} ({e})");
        }
        missing.is_none()
    })
}

fn takes(mpv: &Mpv, filters: &str) -> mpv::Result<()> {
    mpv.set_option("af", filters)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::video::stage::tell;

    /// Night mode and voices alone.
    fn graph(night: Night, voices: Voices, layout: &str) -> Option<String> {
        super::graph(&Wanted { night, voices, ..plain() }, layout)
    }

    fn plain() -> Wanted {
        Wanted { normalize: true, ..Default::default() }
    }

    /// With these settings of the section.
    fn with(list: &[(&str, Value)]) -> Wanted {
        wanted(&|_, key| list.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone()).unwrap_or_default())
    }

    const LAYOUTS: [&str; 8] = ["", "mono", "stereo", "2.1", "quad", "5.1", "7.1", "unknown9"];

    #[test]
    fn all_are_off_until_somebody_chooses() {
        assert_eq!(with(&[]), plain());
        // Nor does an equaliser that is off, or flat, or one side as loud as the other.
        let off = with(&[("eq", json!([6, 0, 0, 0, 0, 0, 0, 0, 0, 0])), ("eq_on", json!(false))]);
        let flat = with(&[("eq", json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), ("eq_on", json!(true)), ("balance", json!(0))]);
        for layout in LAYOUTS {
            for w in [plain(), off, flat] {
                assert_eq!(super::graph(&Wanted { to_stereo: true, ..w }, layout), None);
            }
        }
        let set = |night: &str, voices: &str| {
            let w = with(&[("night", json!(night)), ("voices", json!(voices))]);
            (w.night, w.voices)
        };
        assert_eq!(set("light", "clear"), (Night::Light, Voices::Clear));
        assert_eq!(set("strong", "clearer"), (Night::Strong, Voices::Clearer));
        assert_eq!(set("loud", "3"), (Night::Off, Voices::Mixed), "a value of a later version");
    }

    #[test]
    fn voices_have_a_channel_of_their_own_or_are_in_with_the_rest() {
        let voices = |v, layout| graph(Night::Off, v, layout).unwrap();
        assert_eq!(voices(Voices::Clear, "5.1"), "pan=5.1|c0=0.708*c0|c1=0.708*c1|c2=c2|c3=0.708*c3|c4=0.708*c4|c5=0.708*c5");
        assert_eq!(voices(Voices::Clearer, "3.0"), "pan=3.0|c0=0.501*c0|c1=0.501*c1|c2=c2");
        assert_eq!(voices(Voices::Clearer, "7.1").matches("0.501").count(), 7);
        for layout in ["stereo", "mono", "2.1", "quad", "unknown6", ""] {
            assert_eq!(voices(Voices::Clear, layout), "volume=-2dB,equalizer=f=2000:t=o:w=2:g=2", "{layout}");
            assert_eq!(voices(Voices::Clearer, layout), "volume=-4dB,equalizer=f=2000:t=o:w=2:g=4", "{layout}");
        }
    }

    #[test]
    fn night_comes_after_the_voices_with_a_limiter_at_its_end() {
        for night in [Night::Light, Night::Strong] {
            let alone = graph(night, Voices::Mixed, "5.1").unwrap();
            assert!(alone.starts_with("acompressor=") && alone.ends_with(",alimiter=limit=-1dB:level=false"), "{alone}");
            assert_eq!(Some(&alone), graph(night, Voices::Mixed, "stereo").as_ref(), "the channels do not matter");
            for voices in [Voices::Clear, Voices::Clearer] {
                let first = graph(Night::Off, voices, "5.1").unwrap();
                assert_eq!(graph(night, voices, "5.1"), Some(format!("{first},{alone}")));
            }
        }
        assert_ne!(graph(Night::Light, Voices::Mixed, ""), graph(Night::Strong, Voices::Mixed, ""));
    }

    #[test]
    fn the_equaliser_has_ten_bands_and_nothing_else_is_taken_for_them() {
        let set = |eq: Value| with(&[("eq_on", json!(true)), ("eq", eq)]);
        let curve = set(json!([6, -3.5, 0, 0, 0, 0, 0, 0, 0, 1]));
        let bands = format!("{EQ_SOUND},equalizer=f=31:t=q:w=1.41:g=6.0,equalizer=f=62:t=q:w=1.41:g=-3.5,equalizer=f=16000:t=q:w=1.41:g=1.0");
        for layout in LAYOUTS {
            assert_eq!(super::graph(&curve, layout), Some(format!("{bands},{LIMITER}")), "all channels: {layout}");
        }
        let lower = super::graph(&set(json!([0, 0, 0, 0, 0, 0, 0, 0, 0, -12])), "stereo").unwrap();
        assert!(lower.ends_with(":g=-12.0"), "nothing is louder: {lower}");
        assert_eq!(set(json!([40, -40, 0, 0, 0, 0, 0, 0, 0, 0])).eq[..2], [12.0, -12.0]);
        for bad in [json!([1, 2, 3]), json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6]), json!([1, 1, 1, 1, "x", 1, 1, 1, 1, 1]), json!("bass"), json!({}), Value::Null] {
            assert_eq!(set(bad.clone()).eq, [0.0; 10], "{bad}");
        }
        let all = super::graph(&Wanted { night: Night::Light, voices: Voices::Clear, mono: true, ..curve }, "stereo").unwrap();
        let places = ["volume=-2dB", "g=6.0", "acompressor=", LIMITER, "pan=stereo"].map(|part| all.find(part).unwrap());
        assert!(places.is_sorted() && all.matches("alimiter").count() == 1, "{all}");
    }

    #[test]
    fn mono_is_the_same_on_both_sides() {
        let mono = |layout, normalize| super::graph(&Wanted { mono: true, normalize, ..plain() }, layout);
        assert_eq!(mono("mono", true), None, "it is already");
        assert_eq!(mono("stereo", true).unwrap(), "pan=stereo|c0=0.500*c0+0.500*c1|c1=0.500*c0+0.500*c1");
        let six = "0.185*c0+0.185*c1+0.261*c2+0.185*c4+0.185*c5";
        assert_eq!(mono("5.1", true).unwrap(), format!("pan=stereo|c0={six}|c1={six}"));
        assert!(mono("unknown9", true).unwrap().starts_with("aformat=channel_layouts=stereo,pan=stereo|c0=0.500*c0"));
        // Whoever wants the full level of surround sound gets it, without distortion.
        assert!(mono("5.1", false).unwrap().ends_with(LIMITER) && !mono("stereo", false).unwrap().ends_with(LIMITER));
    }

    #[test]
    fn the_balance_turns_one_side_of_stereo_down() {
        let to = |balance, layout, to_stereo| super::graph(&Wanted { balance, to_stereo, ..plain() }, layout);
        assert_eq!(to(0.25, "stereo", false).unwrap(), "pan=stereo|c0=0.750*c0|c1=1.000*c1");
        assert_eq!(to(-1.0, "stereo", false).unwrap(), "pan=stereo|c0=1.000*c0|c1=0.000*c1");
        assert_eq!(to(0.5, "mono", false).unwrap(), "pan=stereo|c0=0.354*c0|c1=0.707*c0");
        for layout in ["5.1", "quad", "", "unknown9"] {
            assert_eq!(to(0.5, layout, false), None, "{layout}: it may go to more speakers");
            assert!(to(0.5, layout, true).is_some(), "{layout}");
        }
        let both = Wanted { balance: -0.5, mono: true, ..plain() };
        assert_eq!(super::graph(&both, "stereo").unwrap(), "pan=stereo|c0=0.500*c0+0.500*c1|c1=0.250*c0+0.250*c1");
    }

    #[test]
    fn a_slider_that_moves_is_known_from_another_choice() {
        let before = Wanted { eq: [1.0; 10], ..plain() };
        assert!(Wanted { eq: [2.0; 10], ..before }.slid_from(&before) && Wanted { balance: 0.1, ..before }.slid_from(&before));
        assert!(!before.slid_from(&before) && !Wanted { mono: true, eq: [2.0; 10], ..before }.slid_from(&before));
    }

    #[test]
    fn a_library_without_the_filters_is_noticed() {
        tell(async || {
            assert!(there());
            let mpv = Mpv::create().unwrap();
            assert!(takes(&mpv, PARTS).is_ok());
            assert!(takes(&mpv, "acompressor,no-such-filter").is_err());
        });
    }
}
