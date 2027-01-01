//! What the user chose for a show, and finding a track again in another episode
//! (docs/superpowers/specs/2026-12-26-playback.md, part D).

use std::collections::BTreeMap;

use jellyfin_api::models::{MediaStream, MediaStreamType};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::ids::{Key, lang};
use crate::tracks::is_own;

/// A track, described so that it is found again where the indexes differ.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TrackDesc {
    /// As [`lang`] writes it; empty when unknown.
    pub lang: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub codec: String,
    /// Place among the server's tracks of the same kind, from 0.
    #[serde(default)]
    pub pos: u32,
    /// Forced, or only signs and songs.
    #[serde(default)]
    pub forced: bool,
    /// For the hard of hearing.
    #[serde(default)]
    pub sdh: bool,
}

/// On disk: `"off"`, `{"added":"jpn"}` or the description itself.
#[derive(Clone, Debug, PartialEq)]
pub enum TrackChoice {
    Off,
    Track(TrackDesc),
    /// A file added in Kurara, in this language.
    Added { lang: String },
}

impl Serialize for TrackChoice {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => s.serialize_str("off"),
            Self::Track(d) => d.serialize(s),
            Self::Added { lang } => BTreeMap::from([("added", lang)]).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for TrackChoice {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        if v == "off" {
            return Ok(Self::Off);
        }
        if let Some(lang) = v.get("added").and_then(Value::as_str) {
            return Ok(Self::Added { lang: lang.to_owned() });
        }
        serde_json::from_value(v).map(Self::Track).map_err(serde::de::Error::custom)
    }
}

/// One choice of the user in the player.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Audio(TrackChoice),
    Subtitle(TrackChoice),
    Second(TrackChoice),
    /// "under" or "replace"; None: off.
    English(Option<String>),
    Furigana(String),
    Speed(f64),
    /// In seconds; 0 removes it. See [`Delay::track`].
    Delay(f64),
    /// How much later the sound comes, in ms; 0 removes it.
    AudioDelay(i32),
    Picture(String),
}

/// A subtitle delay and the track it was set for.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Delay {
    pub ms: i64,
    /// `Show::apply` puts the remembered subtitle track here. When none is remembered (the
    /// server's default is on), the caller fills it in; without it the delay fits no track.
    #[serde(rename = "for", default, skip_serializing_if = "Option::is_none")]
    pub track: Option<DelayTrack>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DelayTrack {
    pub lang: String,
    #[serde(default)]
    pub title: String,
}

impl From<&TrackDesc> for DelayTrack {
    fn from(d: &TrackDesc) -> Self {
        Self { lang: d.lang.clone(), title: d.title.clone() }
    }
}

/// The record of one show. None: nothing chosen.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Show {
    pub name: String,
    /// When it was last used, in seconds since 1970.
    pub used: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<TrackChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<TrackChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second: Option<TrackChoice>,
    /// "under", "replace" or "off".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub english: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub furigana: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<Delay>,
    /// In ms: above 0 the sound comes later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_delay: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

impl Show {
    pub fn apply(&mut self, c: Change, now: u64) {
        self.used = now;
        match c {
            // Audio cannot be off or added.
            Change::Audio(c @ TrackChoice::Track(_)) => self.audio = Some(c),
            Change::Audio(_) => {}
            Change::Subtitle(c) => self.subtitle = Some(c),
            Change::Second(c) => self.second = Some(c),
            Change::English(view) => {
                // It takes the place of a second line chosen before.
                if view.is_some() {
                    self.second = None;
                }
                self.english = Some(view.unwrap_or_else(|| "off".into()));
            }
            Change::Furigana(mode) => self.furigana = Some(mode),
            Change::Speed(v) => {
                if v.is_finite() && v > 0.0 {
                    self.speed = Some(v);
                }
            }
            Change::Delay(secs) => {
                if secs.is_finite() {
                    let ms = (secs * 1000.0).round() as i64;
                    let track = match &self.subtitle {
                        Some(TrackChoice::Track(d)) => Some(d.into()),
                        _ => None,
                    };
                    self.delay = (ms != 0).then_some(Delay { ms, track });
                }
            }
            Change::AudioDelay(ms) => self.audio_delay = (ms != 0).then_some(ms),
            Change::Picture(mode) => self.picture = Some(mode),
        }
    }

    /// The show's delay in seconds, if it was set for a track like `s`. Never for an added file.
    pub fn delay_for(&self, s: &MediaStream) -> Option<f64> {
        let d = self.delay.as_ref()?;
        let track = d.track.as_ref()?;
        let same = !s.index.is_some_and(is_own) && lang(&track.lang) == stream_lang(s) && same_title(&track.title, title(s));
        same.then_some(d.ms as f64 / 1000.0)
    }
}

/// The file `shows.json`. A record that cannot be read is left out, and the others stay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shows {
    pub v: u32,
    #[serde(default, deserialize_with = "readable")]
    pub shows: BTreeMap<Key, Show>,
}

impl Default for Shows {
    fn default() -> Self {
        Self { v: 1, shows: BTreeMap::new() }
    }
}

fn readable<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<Key, Show>, D::Error> {
    let all = BTreeMap::<Key, Value>::deserialize(d)?;
    Ok(all
        .into_iter()
        .filter_map(|(k, v)| match serde_json::from_value(v) {
            Ok(show) => Some((k, show)),
            Err(e) => {
                log::warn!("the choices for a show are left out: {e}");
                None
            }
        })
        .collect())
}

fn stream_lang(s: &MediaStream) -> String {
    lang(s.language.as_deref().unwrap_or_default())
}

fn title(s: &MediaStream) -> &str {
    s.title.as_deref().unwrap_or_default().trim()
}

fn same_title(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn has_word(title: &str, words: &[&str]) -> bool {
    title.split(|c: char| !c.is_alphanumeric()).any(|w| words.contains(&w.to_lowercase().as_str()))
}

/// The server's tracks of a kind, in order. Added files are remembered as `Added`, not described.
fn of_kind(streams: &[MediaStream], kind: Option<MediaStreamType>) -> impl Iterator<Item = &MediaStream> {
    streams.iter().filter(move |s| s.r#type == kind && s.index.is_some_and(|i| i >= 0 && !is_own(i)))
}

/// Many files do not flag these tracks and only say it in the title.
pub fn describe(s: &MediaStream, streams: &[MediaStream]) -> TrackDesc {
    let title = title(s);
    // "Full Subtitles + Signs & Songs" and "Non-forced" are the whole dialogue.
    let partial = has_word(title, &["forced", "sign", "signs", "song", "songs"]) && !has_word(title, &["full", "dialogue", "dialog", "non", "not"]);
    TrackDesc {
        lang: stream_lang(s),
        title: title.to_owned(),
        codec: s.codec.as_deref().unwrap_or_default().to_lowercase(),
        pos: of_kind(streams, s.r#type.clone()).position(|o| o.index == s.index).unwrap_or(0) as u32,
        forced: s.is_forced == Some(true) || partial,
        sdh: s.is_hearing_impaired == Some(true) || has_word(title, &["sdh", "cc"]),
    }
}

/// The stream that fits the description best, or None. The language must be the same (both
/// unknown counts as the same).
pub fn find(desc: &TrackDesc, streams: &[MediaStream], kind: MediaStreamType) -> Option<i32> {
    let wanted = lang(&desc.lang);
    let points = |d: &TrackDesc| {
        let point = |yes: bool, n: u32| if yes { n } else { 0 };
        point(same_title(&d.title, &desc.title), 4)
            + point(d.forced == desc.forced, 3)
            + point(d.sdh == desc.sdh, 2)
            + point(d.codec == desc.codec.to_lowercase(), 1)
            + point(d.pos == desc.pos, 1)
    };
    of_kind(streams, Some(kind))
        .map(|s| (s.index.unwrap_or_default(), describe(s, streams)))
        .filter(|(_, d)| d.lang == wanted)
        .max_by_key(|(i, d)| (points(d), std::cmp::Reverse(*i)))
        .map(|(i, _)| i)
}

/// The subtitle track of a language that has all the dialogue, rather one without descriptions
/// for the hard of hearing. Only signs or a commentary if there is nothing else.
pub(crate) fn whole_dialogue(language: &str, streams: &[MediaStream]) -> Option<i32> {
    let wanted = lang(language);
    of_kind(streams, Some(MediaStreamType::Subtitle))
        .filter(|s| stream_lang(s) == wanted)
        .min_by_key(|s| {
            let d = describe(s, streams);
            (d.forced || has_word(&d.title, &["commentary"]), d.sdh, s.index)
        })?
        .index
}

/// Keeps the `keep` last used.
pub fn prune(shows: &mut BTreeMap<Key, Show>, keep: usize) {
    let mut by_age: Vec<_> = shows.iter().map(|(k, s)| (s.used, k.clone())).collect();
    by_age.sort();
    for (_, k) in by_age.iter().take(shows.len().saturating_sub(keep)) {
        shows.remove(k);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use MediaStreamType::{Audio, Subtitle};

    pub fn stream(kind: MediaStreamType, index: i32, lang: &str, title: &str, codec: &str) -> MediaStream {
        let text = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        MediaStream { index: Some(index), r#type: Some(kind), language: text(lang), title: text(title), codec: text(codec), ..Default::default() }
    }
    pub fn sub(index: i32, lang: &str, title: &str) -> MediaStream {
        stream(Subtitle, index, lang, title, "subrip")
    }

    /// Describes `s[index]` and looks for it in `other`.
    fn again(s: &[MediaStream], index: i32, other: &[MediaStream]) -> Option<i32> {
        let of = s.iter().find(|s| s.index == Some(index)).unwrap();
        find(&describe(of, s), other, of.r#type.clone().unwrap())
    }

    #[test]
    fn found_again_in_another_order_and_with_a_new_codec() {
        let a = [stream(Audio, 1, "jpn", "", "flac"), stream(Audio, 2, "eng", "", "aac"), sub(3, "jpn", ""), sub(4, "eng", "")];
        let b = [sub(0, "eng", ""), stream(Audio, 1, "eng", "", "aac"), stream(Audio, 2, "jpn", "", "opus"), sub(3, "jpn", "")];
        assert_eq!(again(&a, 1, &b), Some(2));
        assert_eq!(again(&a, 3, &b), Some(3));
        assert_eq!(again(&a, 4, &b), Some(0));
    }

    #[test]
    fn two_japanese_tracks_with_and_without_sdh() {
        let sdh = |s: MediaStream| MediaStream { is_hearing_impaired: Some(true), ..s };
        let a = [sub(2, "jpn", ""), sdh(sub(3, "jpn", ""))];
        let b = [sdh(sub(2, "jpn", "")), sub(3, "jpn", "")];
        assert_eq!(again(&a, 2, &b), Some(3));
        assert_eq!(again(&a, 3, &b), Some(2));
        // Said in the title only.
        let a = [sub(2, "jpn", "Japanese"), sub(3, "jpn", "Japanese [SDH]")];
        let b = [sub(2, "jpn", "NHK (CC)"), sub(3, "jpn", "NHK")];
        assert_eq!(again(&a, 2, &b), Some(3));
        assert_eq!(again(&a, 3, &b), Some(2));
    }

    #[test]
    fn forced_signs_are_not_the_full_subtitles() {
        let forced = |s: MediaStream| MediaStream { is_forced: Some(true), ..s };
        let a = [forced(sub(2, "eng", "")), sub(3, "eng", "")];
        let b = [sub(2, "eng", ""), forced(sub(3, "eng", ""))];
        assert_eq!(again(&a, 2, &b), Some(3));
        assert_eq!(again(&a, 3, &b), Some(2));
        // Without the flag, and with the full track named differently.
        let c = [sub(2, "eng", "Signs & Songs"), sub(3, "eng", "Dialogue")];
        assert_eq!(again(&a, 3, &c), Some(3));
        assert_eq!(again(&a, 2, &c), Some(2));
        for (title, partial) in [("Forced", true), ("Songs/Signs", true), ("Full Subtitles + Signs & Songs", false), ("Dialogue, Signs", false), ("Non-Forced", false), ("Design", false)] {
            assert_eq!(describe(&sub(2, "eng", title), &[]).forced, partial, "{title}");
        }
    }

    #[test]
    fn the_title_decides_before_place_and_codec() {
        let a = [stream(Audio, 1, "jpn", "Stereo", "aac"), stream(Audio, 2, "jpn", "Commentary", "aac")];
        let b = [stream(Audio, 1, "jpn", "commentary ", "ac3"), stream(Audio, 2, "jpn", "Stereo", "aac")];
        assert_eq!(again(&a, 1, &b), Some(2));
        assert_eq!(again(&a, 2, &b), Some(1));
    }

    #[test]
    fn a_language_that_is_missing_or_unknown() {
        let a = [sub(2, "jpn", "Full"), sub(3, "", "Full")];
        assert_eq!(again(&a, 2, &[sub(2, "eng", "Full")]), None, "another language never fits");
        assert_eq!(again(&a, 3, &[sub(2, "jpn", "Full"), sub(5, "und", "")]), Some(5), "both unknown is the same");
        assert_eq!(again(&a, 2, &[sub(2, "ja", "")]), Some(2), "another spelling of the language");
        assert_eq!(again(&a, 2, &[]), None);
    }

    #[test]
    fn equal_tracks_go_to_the_lower_index_and_kinds_stay_apart() {
        let desc = TrackDesc { lang: "jpn".into(), pos: 9, ..Default::default() };
        let s = [stream(Audio, 1, "jpn", "", ""), sub(5, "jpn", ""), sub(4, "jpn", "")];
        assert_eq!(find(&desc, &s, Subtitle), Some(4));
        assert_eq!(find(&desc, &s, Audio), Some(1));
    }

    #[test]
    fn added_files_are_neither_counted_nor_found() {
        let own = sub(crate::tracks::OWN_BASE + 17, "jpn", "");
        let s = [own.clone(), sub(2, "eng", ""), sub(3, "jpn", "")];
        assert_eq!(describe(&s[2], &s).pos, 1);
        assert_eq!(find(&describe(&s[2], &s), &[own], Subtitle), None);
    }

    #[test]
    fn a_record_is_written_as_designed_and_read_back() {
        let mut show = Show { name: "A".into(), ..Default::default() };
        let track = TrackDesc { lang: "jpn".into(), title: "Full".into(), codec: "ass".into(), pos: 1, ..Default::default() };
        show.apply(Change::Subtitle(TrackChoice::Track(track)), 1);
        show.apply(Change::Second(TrackChoice::Off), 2);
        show.apply(Change::English(None), 3);
        show.apply(Change::Speed(1.1), 4);
        show.apply(Change::Delay(-0.3), 5);
        let v = serde_json::to_value(&show).unwrap();
        assert_eq!(v, serde_json::json!({
            "name": "A", "used": 5,
            "subtitle": { "lang": "jpn", "title": "Full", "codec": "ass", "pos": 1, "forced": false, "sdh": false },
            "second": "off", "english": "off", "speed": 1.1,
            "delay": { "ms": -300, "for": { "lang": "jpn", "title": "Full" } }
        }));
        assert_eq!(serde_json::from_value::<Show>(v).unwrap(), show);
        show.apply(Change::Subtitle(TrackChoice::Added { lang: "jpn".into() }), 6);
        let v = serde_json::to_value(&show).unwrap();
        assert_eq!(v["subtitle"], serde_json::json!({ "added": "jpn" }));
        assert_eq!(serde_json::from_value::<Show>(v).unwrap(), show);
    }

    #[test]
    fn the_sound_has_a_delay_of_its_own() {
        // As it was written before there was one.
        let old = serde_json::json!({ "name": "A", "used": 5, "speed": 1.1, "delay": { "ms": -300, "for": { "lang": "jpn", "title": "" } } });
        let mut show: Show = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(show.audio_delay, None);
        assert_eq!(serde_json::to_value(&show).unwrap(), old);
        show.apply(Change::AudioDelay(-150), 6);
        let v = serde_json::to_value(&show).unwrap();
        assert_eq!((&v["audio_delay"], &v["delay"]["ms"]), (&serde_json::json!(-150), &serde_json::json!(-300)));
        assert_eq!(serde_json::from_value::<Show>(v).unwrap(), show);
        show.apply(Change::AudioDelay(0), 7);
        assert_eq!(show.audio_delay, None, "0 forgets it");
    }

    #[test]
    fn values_that_make_no_sense_are_not_taken() {
        let mut show = Show::default();
        show.apply(Change::Speed(f64::NAN), 1);
        show.apply(Change::Speed(0.0), 1);
        show.apply(Change::Delay(f64::INFINITY), 1);
        show.apply(Change::Audio(TrackChoice::Off), 1);
        assert_eq!(show, Show { used: 1, ..Default::default() });
    }

    #[test]
    fn the_delay_goes_only_to_the_same_track() {
        let mut show = Show::default();
        show.apply(Change::Delay(0.5), 1);
        assert_eq!(show.delay_for(&sub(2, "jpn", "Full")), None, "set for an unknown track");
        show.apply(Change::Subtitle(TrackChoice::Track(describe(&sub(2, "jpn", "Full"), &[]))), 2);
        show.apply(Change::Delay(0.5), 3);
        assert_eq!(show.delay_for(&sub(7, "ja", "full")), Some(0.5));
        assert_eq!(show.delay_for(&sub(7, "jpn", "Other")), None);
        assert_eq!(show.delay_for(&sub(7, "eng", "Full")), None);
        assert_eq!(show.delay_for(&sub(crate::tracks::OWN_BASE, "jpn", "Full")), None);
        show.apply(Change::Delay(0.0002), 4);
        assert_eq!(show.delay, None);
        // Filled in by the caller, with the language as the server writes it.
        show.delay = Some(Delay { ms: 500, track: Some(DelayTrack { lang: "ja".into(), title: "Full".into() }) });
        assert_eq!(show.delay_for(&sub(2, "ja", "Full")), Some(0.5));
    }

    #[test]
    fn a_broken_record_is_left_out_and_the_others_stay() {
        let text = r#"{"v":1,"shows":{"s/u/a":{"name":"A","used":1,"subtitle":7},"s/u/b":{"name":"B","used":2,"new":true}}}"#;
        let shows: Shows = serde_json::from_str(text).unwrap();
        assert_eq!(shows.shows.values().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["B"]);
        assert_eq!(serde_json::from_str::<Shows>(&serde_json::to_string(&shows).unwrap()).unwrap(), shows);
    }

    #[test]
    fn the_show_not_used_for_longest_goes_first() {
        let key = |n: u64| serde_json::from_value::<Key>(format!("s/u/{n:03}").into()).unwrap();
        // The key order is not the order of use.
        let mut shows: BTreeMap<_, _> = (0..301u64).map(|n| (key(n), Show { used: (n + 100) % 301, ..Default::default() })).collect();
        prune(&mut shows, 300);
        assert_eq!(shows.len(), 300);
        assert!(!shows.contains_key(&key(201)));
        prune(&mut shows, 300);
        assert_eq!(shows.len(), 300);
        prune(&mut shows, 0);
        assert!(shows.is_empty());
    }
}
