//! The program's own filter for the sound of videos: a night mode and clearer voices.
//!
//! Both are one filter of mpv with a name of its own. It stands before all others, so that the
//! user's filters and the AC3 encoder get what it made.

use std::sync::OnceLock;

use mpv::Mpv;

use super::config::Get;
use super::string_setting;

pub const LABEL: &str = "essefin";
/// What the filter is made of. Not every library of mpv has all of them.
const PARTS: &str = "acompressor,alimiter,equalizer,pan,volume";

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

/// Why the two change nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoFilter {
    /// The sound goes to the device as it is in the file.
    PassedThrough,
    /// The library of mpv has no such filters.
    Missing,
}

/// Anything else than the values that are known is the default.
pub fn wanted(get: Get) -> (Night, Voices) {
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
    (night, voices)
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

/// The filters for sound in this layout (mpv's name of it). None: it stays as it is.
pub fn graph(night: Night, voices: Voices, layout: &str) -> Option<String> {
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
    // The limiter takes what comes too suddenly for the compressor.
    let squeeze = match night {
        Night::Off => None,
        Night::Light => Some("threshold=-24dB:ratio=3:knee=4:attack=20:release=300:makeup=4dB"),
        Night::Strong => Some("threshold=-32dB:ratio=6:knee=6:attack=10:release=400:makeup=9dB"),
    };
    if let Some(how) = squeeze {
        parts.push(format!("acompressor={how}:link=maximum,alimiter=limit=-1dB:level=false"));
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
            log::warn!("no night mode and no clearer voices: mpv lacks one of {PARTS} ({e})");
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

    #[test]
    fn both_are_off_until_somebody_chooses() {
        let none = |_: &str, _: &str| Value::Null;
        assert_eq!(wanted(&none), (Night::Off, Voices::Mixed));
        for layout in ["", "mono", "stereo", "5.1", "7.1"] {
            assert_eq!(graph(Night::Off, Voices::Mixed, layout), None);
        }
        let set = |night: &'static str, voices: &'static str| wanted(&move |_, key| json!(if key == "night" { night } else { voices }));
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
    fn a_library_without_the_filters_is_noticed() {
        tell(async || {
            assert!(there());
            let mpv = Mpv::create().unwrap();
            assert!(takes(&mpv, PARTS).is_ok());
            assert!(takes(&mpv, "acompressor,no-such-filter").is_err());
        });
    }
}
