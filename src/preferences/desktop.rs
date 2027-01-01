//! The settings of the desktop program: rows made from their description (DESK-050…DESK-058).

use serde_json::Value;

use super::rows::{Item, choose, switch, written};
use super::{Choice, Kind};
use crate::settings::desktop::{DesktopSettings, SettingDesc};
use crate::text::Texts;
use crate::video::core::{config, sound_filters};

/// Sections, and single settings, that no page shows: nothing in the program acts on them yet, or
/// they have a place of their own.
pub const LATER: &[&str] = &[
    "main.alwaysOnTop",
    "main.useOpenGL",
    "main.forceFSScreen",
    "main.autodetectCertBundle",
    "main.enableWindowsMediaIntegration",
    "main.enableWindowsTaskbarIntegration",
    "main.enableWindowsTrayIcon",
    "main.enableMPV",
    "main.allowBrowserZoom",
    "japanese.word_gloss",
    "japanese.word_gloss_when",
    "japanese.keep_speaker_colours",
    "japanese.furigana_rank",
    "japanese.lookup_trigger",
    "japanese.hover_delay_ms",
    "japanese.pause_on_hover",
    "japanese.frequency_dictionary",
    "japanese.audio_custom_url",
    "japanese.audio_custom_type",
    "japanese.audio_autoplay",
    "japanese.autopause",
    "japanese.autopause_resume",
    "japanese.autopause_resume_seconds",
    "japanese.repeat_count",
    "japanese.repeat_hide_until_last",
    "japanese.primary_mode",
    "japanese.secondary_mode",
    "japanese.remove_regex",
    "japanese.hide_speaker_names",
    "japanese.newline_replacement",
    "japanese.autocopy",
    "japanese.skip_gaps",
    "japanese.skip_gap_seconds",
    "japanese.fast_gap_speed",
    "japanese.list_timestamps",
    "japanese.saved_pictures",
    "japanese.word_status_style",
    "japanese.hide_known_lines",
    "japanese.words_skip_common",
    "japanese.picture_subtitles",
    "japanese.pitch_colour",
    "japanese.frequency_marks",
    "translation",
    "touch",
    // Among mpv's own settings.
    "other",
    // Where the program can change the display.
    REFRESH_RATE,
];

const REFRESH_RATE: &str = "video.refreshrate.auto_switch";

/// The switches that have a format converted by the server, whatever this computer can do.
pub const FORCED: [&str; 7] = [
    "force_transcode_hevc",
    "force_transcode_4k",
    "force_transcode_av1",
    "force_transcode_hdr",
    "force_transcode_hi10p",
    "force_transcode_dovi",
    "always_force_transcode",
];

/// Settings of a section that stand on another page or in another card.
const ELSEWHERE: &[&str] = &["audio_delay.normal", "audio_delay.24hz", "audio_delay.25hz", "audio_delay.50hz", "default_playback_speed", "remember_per_show", "prefer_transcode_to_h265", "allow_transcode_to_hevc", "match_timing", "remember_offset", "eq_on"];

/// Settings whose names are texts of the program.
const NAMED: &[(&str, &str, &str)] = &[
    ("audio.volume_max", "MaxVolumeSetting", "MaxVolumeSettingHelp"),
    ("audio.normalize", "DownmixLevelSetting", "DownmixLevelSettingHelp"),
    ("audio.night", "NightMode", "NightModeHelp"),
    ("audio.voices", "Voices", "VoicesHelp"),
    ("audio.mono", "MonoSound", "MonoSoundHelp"),
    ("audio.balance", "SoundBalance", "SoundBalanceHelp"),
    ("audio.keep_pitch", "KeepPitch", "KeepPitchHelp"),
    ("audio.exclusive", "ExclusiveSound", "ExclusiveSoundHelp"),
    ("audio.pause_when_gone", "PauseWhenSoundGoes", "PauseWhenSoundGoesHelp"),
    ("audio.eq_on", "Equalizer", "EqualizerHelp"),
    ("video.cache_back", "CacheBack", "CacheBackHelp"),
    ("video.audio_delay.24hz", "AudioDelayAt24", ""),
    ("video.audio_delay.25hz", "AudioDelayAt25", ""),
    ("video.audio_delay.50hz", "AudioDelayAt50", ""),
    ("video.audio_delay.normal", "AudioDelayAtOthers", ""),
    ("subtitles.match_timing", "SubMatchSetting", "SubMatchSettingHelp"),
    ("japanese.remember_offset", "RememberSubtitleOffset", ""),
    ("japanese.enabled", "JapaneseStudyTools", "JapaneseStudyToolsHelp"),
    ("japanese.furigana", "Furigana", "FuriganaTip"),
    ("japanese.furigana_size", "FuriganaSize", ""),
];

pub struct Desktop {
    settings: DesktopSettings,
    texts: &'static Texts,
    changes_display: bool,
}

impl Desktop {
    pub fn new(settings: DesktopSettings, texts: &'static Texts, changes_display: bool) -> Self {
        Self { settings, texts, changes_display }
    }

    /// None: there is no such setting on this system.
    pub fn one(&self, section: &str, key: &str) -> Option<Item> {
        let desc = self.settings.section_desc(section)?.values.into_iter().find(|d| d.key == key)?;
        self.item(section, &desc)
    }

    /// Everything of a section that has no place elsewhere.
    pub fn rest(&self, section: &str) -> Vec<Item> {
        let all = self.settings.section_desc(section).map(|s| s.values).unwrap_or_default();
        let here = |d: &&SettingDesc| !ELSEWHERE.contains(&d.key.as_str()) && !FORCED.contains(&d.key.as_str()) && !LATER.contains(&format!("{section}.{}", d.key).as_str());
        all.iter().filter(here).filter_map(|d| self.item(section, d)).collect()
    }

    /// How much later the sound comes from a device. `own`: the one in the user's mpv options, which
    /// plays instead of the chosen one.
    pub fn device_delay(&self, own: Option<String>) -> Item {
        let device = own.unwrap_or_else(|| self.settings.get_string("audio", "device"));
        let now = config::device_delays(&|section, key| self.settings.get(section, key)).get(&device).copied().unwrap_or(0.0);
        let settings = self.settings.clone();
        let kind = Kind::Slider { now, min: -config::MOST_DELAY, max: config::MOST_DELAY, step: 10.0 };
        written("audio.device_delay", self.texts.tr("AudioDelayOfDevice"), kind, move |v| {
            let mut all = settings.get("audio", "device_delays").as_object().cloned().unwrap_or_default();
            match v.as_f64().unwrap_or(0.0).round() as i64 {
                0 => drop(all.remove(&device)),
                ms => drop(all.insert(device.clone(), ms.into())),
            }
            settings.set("audio", "device_delays", all.into());
        })
        .help(self.texts.tr("AudioDelayOfDeviceHelp"))
    }

    /// The equaliser for videos: its switch and, while that is on, a few curves and every band.
    pub fn equaliser(&self) -> Vec<Item> {
        use sound_filters::{CURVES, EQ_BANDS, EQ_RANGE, gains};
        let mut all: Vec<Item> = self.one("audio", "eq_on").into_iter().collect();
        if !self.settings.get_bool("audio", "eq_on") {
            return all;
        }
        let now = gains(&self.settings.get("audio", "eq"));
        let set = || {
            let settings = self.settings.clone();
            move |gains: [f64; 10]| settings.set("audio", "eq", Value::from(gains.to_vec()))
        };
        let curves = CURVES.iter().map(|(name, key, _)| Choice { value: (*name).into(), label: self.texts.tr(key) }).collect();
        let curve = CURVES.iter().find(|(_, _, gains)| *gains == now).map_or(Value::Null, |(name, _, _)| (*name).into());
        let choose_curve = set();
        all.push(choose("audio.eq_curve", self.texts.tr("EqualizerCurve"), curves, &curve, move |v| {
            if let Some((_, _, gains)) = CURVES.iter().find(|(name, _, _)| v == name) {
                choose_curve(*gains);
            }
        }));
        for (n, hz) in EQ_BANDS.into_iter().enumerate() {
            let label = if hz < 1000 { format!("{hz} Hz") } else { format!("{} kHz", hz / 1000) };
            let (settings, set) = (self.settings.clone(), set());
            let kind = Kind::Slider { now: now[n], min: -EQ_RANGE, max: EQ_RANGE, step: 0.5 };
            all.push(written(&format!("audio.eq.{hz}"), label, kind, move |v| {
                let mut all = gains(&settings.get("audio", "eq"));
                all[n] = v.as_f64().unwrap_or(0.0);
                set(all);
            }));
        }
        all
    }

    /// The value of one of mpv's options in the user's own ones: `file` is their `mpv.conf`, and
    /// "Extra options" stand above it.
    pub fn own_option(&self, file: &[(String, String)], name: &str) -> Option<String> {
        let extra = config::parse_other_conf(&self.settings.get_string("other", "other_conf"));
        file.iter().chain(&extra).rev().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    fn item(&self, section: &str, d: &SettingDesc) -> Option<Item> {
        let id = format!("{section}.{}", d.key);
        if d.hidden || (id == REFRESH_RATE && !self.changes_display) {
            return None;
        }
        let named = NAMED.iter().find(|(key, _, _)| *key == id);
        let label = named.map_or_else(|| label(if d.display_name.is_empty() { &d.key } else { &d.display_name }), |(_, key, _)| self.texts.tr(key));
        let help = match named {
            Some((_, _, "")) => String::new(),
            Some((_, _, key)) => self.texts.tr(key),
            None => help(&d.help, cfg!(windows)),
        };
        let help = if matches!(id.as_str(), "audio.night" | "audio.voices" | "audio.mono" | "audio.balance" | "audio.eq_on") && !sound_filters::there() {
            format!("{}.\n\n{help}", self.texts.tr("SoundFiltersMissing"))
        } else {
            help
        };
        let now = self.settings.get(section, &d.key);
        let set = {
            let (settings, section, key) = (self.settings.clone(), section.to_owned(), d.key.clone());
            move |v: &Value| settings.set(&section, &key, v.clone())
        };
        let text = || now.as_str().unwrap_or_default().to_owned();
        let item = if id == "audio.device" {
            choose(&id, label, sound_devices(&self.settings, self.texts), &now, set)
        } else if !d.possible_values.is_empty() {
            let options = d.possible_values.iter().map(|(value, title)| Choice { value: value.clone(), label: option(section, &d.key, title) }).collect();
            choose(&id, label, options, &now, set)
        } else if let Some((min, max, step)) = d.possible_range {
            written(&id, label, Kind::Slider { now: now.as_f64().unwrap_or(min), min, max, step }, set)
        } else if d.key.ends_with("_folder") {
            written(&id, label, Kind::Folder(text()), set)
        } else if d.default.is_string() {
            written(&id, label, Kind::Text(text()), set)
        } else {
            switch(&id, label, self.settings.get_bool(section, &d.key), move |v| set(&Value::Bool(v)))
        };
        Some(item.help(help))
    }
}

/// The sound devices to choose from: those that mpv found, and the chosen one also while it is not
/// there (DESK-057).
pub(crate) fn sound_devices(settings: &DesktopSettings, texts: &Texts) -> Vec<Choice> {
    let now = settings.get("audio", "device");
    let mut all: Vec<Choice> = settings.possible_values("audio", "device").into_iter().map(|(value, label)| Choice { value, label }).collect();
    if !all.iter().any(|d| d.value == "auto") {
        all.insert(0, Choice { value: "auto".into(), label: texts.tr("Auto") });
    }
    if !all.iter().any(|d| d.value == now) {
        let label = texts.tr_args("SoundDeviceGone", &[now.as_str().unwrap_or_default()]);
        all.push(Choice { value: now, label });
    }
    all
}

/// The titles of the description in sentence case and without a colon: `"Check For Updates"` is
/// "Check for updates". Acronyms, names and words with a capital inside stay as they are.
fn label(title: &str) -> String {
    const NAMES: [&str; 8] = ["Windows", "Dolby", "Vision", "Jellyfin", "esseFiN", "English", "Japanese", "Discord"];
    let title = title.trim_end().trim_end_matches(':').trim_end();
    let word = |(i, w): (usize, &str)| {
        let mut rest = w.chars();
        let capitalized = rest.next().is_some_and(char::is_uppercase) && rest.clone().any(char::is_alphabetic) && !rest.any(char::is_uppercase);
        if i > 0 && capitalized && !NAMES.contains(&w) { w.to_lowercase() } else { w.to_owned() }
    };
    title.split(' ').enumerate().map(word).collect::<Vec<_>>().join(" ")
}

/// Some titles begin with the key they are of.
fn option(section: &str, key: &str, title: &str) -> String {
    let title = title.strip_prefix(section).and_then(|t| t.strip_prefix('.')).map_or(title, |t| t.strip_prefix(key).and_then(|t| t.strip_prefix('.')).unwrap_or(t));
    title.to_owned()
}

/// Without the paragraphs that only say something about Windows.
fn help(help: &str, windows: bool) -> String {
    help.split("\n\n").filter(|p| windows || !p.contains("(Windows)")).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_shown_in_sentence_case() {
        for (title, shown) in [
            ("Check For Updates", "Check for updates"),
            ("Audio Channels: ", "Audio channels"),
            ("Force Transcode Dolby Vision", "Force transcode Dolby Vision"),
            ("Force Transcode HEVC", "Force transcode HEVC"),
            ("ASS Scale Border and Shadow", "ASS scale border and shadow"),
            ("Prefer Transcode to H.265", "Prefer transcode to H.265"),
            ("E-AC3 Passthrough", "E-AC3 passthrough"),
        ] {
            assert_eq!(label(title), shown);
        }
        assert_eq!([option("audio", "channels", "audio.channels.auto"), option("audio", "channels", "audio.x"), option("audio", "channels", "Stereo")], ["auto", "x", "Stereo"]);
    }

    #[test]
    fn what_is_said_about_windows_stands_there_only() {
        let text = "Decodes.\n\n- Copy: copies.\n\nWith the Native output (Windows), nothing is copied.";
        assert_eq!(help(text, false), "Decodes.\n\n- Copy: copies.");
        assert_eq!(help(text, true), text);
    }
}
