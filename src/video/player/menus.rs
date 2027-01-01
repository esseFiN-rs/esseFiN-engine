//! The rows of the player's menus, made when a menu opens, and what choosing one does.

use std::rc::Rc;

use jellyfin_api::models::BaseItemDto;
use serde_json::Value;

use super::desk::{Desk, can_reset};
use super::info;
use super::rules::{self, BRIGHTNESS, RATES, brightness_icon, chapter_index, quality_aside};
use super::seeks::rate_name;
use super::snapshot::{PlayerEvent, Row, Wants, time};
use crate::preferences::{Choice, sound_devices};
use crate::video::core::sound_filters::NoFilter;
use crate::video::manager::NowPlaying;
use crate::video::queue::{RepeatMode, ShuffleMode};
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};
use crate::video::{audio_delay, show_memory};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    /// Everything (the gear).
    Settings,
    Quality,
    Speed,
    Sleep,
}

/// Skip lengths in seconds; they are stored in milliseconds.
const SKIP_LENGTHS: [i64; 8] = [5, 10, 15, 20, 25, 30, 45, 60];

/// The group of the audio delay, and its two rows that move it a little.
pub(super) const DELAY: &str = "audiodelay";
pub(super) const EARLIER: &str = "earlier";
pub(super) const LATER: &str = "later";

type Tr<'a> = &'a dyn Fn(&str, &[&str]) -> String;

/// "10 seconds", "1 second", "7.5 seconds"
fn seconds_label(tr: Tr, ms: i64) -> String {
    if ms == 1000 { tr("ValueOneSecond", &[]) } else { tr("ValueSeconds", &[&(ms as f64 / 1000.0).to_string()]) }
}

/// The skip lengths, back and on, as one group.
fn skip_rows(tr: Tr, (back, on): (i64, i64)) -> Vec<Row> {
    let secs = |ms: i64| (ms as f64 / 1000.0).to_string();
    let mut rows = vec![Row::group("skip", tr("SkipLengths", &[]), "fast_forward", tr("SkipLengthsNow", &[&secs(back), &secs(on)]))];
    for (id, name, now) in [("skipback", "LabelSkipBackLength", back), ("skipforward", "LabelSkipForwardLength", on)] {
        rows.push(Row { id: id.into(), name: tr(name, &[]), disabled: true, parent: "skip".into(), ..Default::default() });
        let mut list: Vec<i64> = SKIP_LENGTHS.iter().map(|s| s * 1000).collect();
        // (Another length, chosen in another client.)
        if now > 0 && !list.contains(&now) {
            list.push(now);
            list.sort_unstable();
        }
        rows.extend(list.into_iter().map(|ms| Row { parent: "skip".into(), ..Row::choice(id, &ms.to_string(), seconds_label(tr, ms), ms == now) }));
    }
    rows
}

/// Where the sound goes: the devices of the settings. `own`: the one in the user's mpv options. It
/// plays whatever is chosen, so it stands there alone, with the reason.
fn device_rows(tr: Tr, devices: Vec<Choice>, chosen: &Value, own: Option<&str>) -> Vec<Row> {
    let name = |value: &Value| devices.iter().find(|d| d.value == *value).map(|d| d.label.clone());
    let group = |aside| Row::group("device", tr("HeaderSoundOutput", &[]), "volume_up", aside);
    if let Some(own) = own {
        let name = name(&own.into()).unwrap_or_else(|| own.to_owned());
        let dimmed = |row| Row { disabled: true, ..row };
        return vec![
            group(name.clone()),
            dimmed(Row::choice("device", "", tr("SoundDeviceOwn", &[]), false)),
            dimmed(Row::choice("device", own, name, true)),
        ];
    }
    let mut rows = vec![group(name(chosen).unwrap_or_default())];
    rows.extend(devices.into_iter().map(|d| {
        let here = d.value == *chosen;
        Row::choice("device", d.value.as_str().unwrap_or_default(), d.label, here)
    }));
    rows
}

/// How much later the sound comes: "a little" first, then the usual values. (Another one that was
/// set a little at a time is in the list too.)
fn delay_rows(tr: Tr, now: i32) -> Vec<Row> {
    let mut rows = vec![Row::group(DELAY, tr("StatsAudioDelay", &[]), "timer", audio_delay::text(now, tr))];
    for (value, name) in [(EARLIER, "AudioALittleEarlier"), (LATER, "AudioALittleLater")] {
        rows.push(Row { aside: format!("{} ms", audio_delay::STEP), ..Row::choice(DELAY, value, tr(name, &[]), false) });
    }
    let mut all = audio_delay::OFFERED.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    rows.extend(all.into_iter().map(|ms| Row::choice(DELAY, &ms.to_string(), audio_delay::text(ms, tr), ms == now)));
    rows
}

/// First the whole first level, then the rows of each group in that order; `last`, the longest one,
/// at the end.
fn first_level_first(rows: Vec<Row>, last: &str) -> Vec<Row> {
    let (top, children): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.parent.is_empty());
    let place = |r: &Row| {
        let group = top.iter().position(|t| t.opens && t.id == r.parent);
        (group.is_none(), r.parent == last, group)
    };
    let mut children = children;
    // (It keeps the order inside of a group.)
    children.sort_by_key(place);
    top.iter().cloned().chain(children).collect()
}

impl Desk {
    pub fn menu(&self, which: Menu) -> Vec<Row> {
        let Some(n) = self.now() else { return Vec::new() };
        match which {
            Menu::Settings => self.settings_rows(&n),
            Menu::Quality => self.quality_rows(&n),
            Menu::Speed => self.speed_rows(&n),
            Menu::Sleep => self.sleep_rows(&n),
        }
    }

    /// What a mode of the picture is called.
    fn aspect_name(&self, mode: &str) -> String {
        match mode {
            "normal" => self.tr("Auto"),
            "zoom" => self.tr("AspectRatioCover"),
            "stretch" => self.tr("AspectRatioFill"),
            other => {
                let all = self.ctx.settings.possible_values("video", "aspect");
                let title = all.into_iter().find(|(id, _)| id.as_str() == Some(other)).map(|(_, title)| title);
                title.filter(|t| !t.is_empty()).unwrap_or_else(|| other.to_owned())
            }
        }
    }

    fn quality_rows(&self, n: &NowPlaying) -> Vec<Row> {
        if !self.can_convert(n) {
            return Vec::new();
        }
        let all = self.qualities(n);
        let mut rows = vec![Row::group("quality", self.tr("Quality"), "high_quality", quality_aside(&all, Self::transcodes(n)))];
        rows.extend(all.into_iter().map(|o| {
            let aside = o.auto_text.filter(|_| o.bitrate == 0 && o.selected).unwrap_or_default();
            Row { aside, ..Row::choice("quality", &o.bitrate.to_string(), o.name, o.selected) }
        }));
        rows
    }

    fn speed_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let mut rows = vec![Row::group("speed", self.tr("PlaybackRate"), "speed", rate_name(n.rate))];
        rows.extend(RATES.iter().map(|r| Row::choice("speed", &r.to_string(), rate_name(*r), (r - n.rate).abs() < 1e-6)));
        rows
    }

    fn aspect_rows(&self) -> Vec<Row> {
        let now = self.ctx.core.aspect_mode(&self.setting());
        let mut rows = vec![Row::group("aspect", self.tr("AspectRatio"), "aspect_ratio", self.aspect_name(&now))];
        for (mode, _) in self.ctx.settings.possible_values("video", "aspect") {
            let mode = mode.as_str().unwrap_or_default();
            rows.push(Row::choice("aspect", mode, self.aspect_name(mode), mode == now));
        }
        rows
    }

    /// Until the player closes, and never brighter than the video is.
    fn brightness_rows(&self) -> Vec<Row> {
        let now = self.shown(|s| s.brightness);
        let mut rows = vec![
            Row::group("brightness", self.tr("Brightness"), brightness_icon(now), format!("{now}%")),
            Row { disabled: true, ..Row::choice("brightness", "", self.tr("BrightnessNote"), false) },
        ];
        rows.extend(BRIGHTNESS.iter().map(|v| Row::choice("brightness", &v.to_string(), format!("{v}%"), *v == now)));
        rows
    }

    /// Night mode and voices: they hold for every video, as in the settings.
    fn sound_rows(&self) -> Vec<Row> {
        let why = self.ctx.core.no_sound_filter();
        let why_not = why.map(|w| self.tr(if w == NoFilter::PassedThrough { "SoundPassedThrough" } else { "SoundFiltersMissing" }));
        let mut rows = Vec::new();
        for (key, name, icon) in [("night", "NightMode", "volume_down"), ("voices", "Voices", "mic")] {
            let now = self.ctx.settings.get("audio", key);
            let all = self.ctx.settings.possible_values("audio", key);
            let title = all.iter().find(|(value, _)| *value == now).map(|(_, title)| title.clone()).unwrap_or_default();
            rows.push(Row::group(key, self.tr(name), icon, title));
            if let Some(text) = &why_not {
                rows.push(Row { disabled: true, ..Row::choice(key, "", text.clone(), false) });
            }
            rows.extend(all.into_iter().map(|(value, title)| {
                let chosen = value == now;
                // (Passed-through sound is of this video only. The next one may have another.)
                let disabled = why == Some(NoFilter::Missing);
                Row { disabled, ..Row::choice(key, value.as_str().unwrap_or_default(), title, chosen) }
            }));
        }
        rows
    }

    /// Items with several versions (PLAY-047).
    fn version_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let Some(sources) = n.item.media_sources.as_ref().filter(|s| s.len() > 1) else { return Vec::new() };
        let id = |s: &jellyfin_api::models::MediaSourceInfo| s.id.clone().unwrap_or_default();
        let name = |s: &jellyfin_api::models::MediaSourceInfo| s.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| id(s));
        let now = sources.iter().find(|s| s.id == n.source.id).map(name).unwrap_or_default();
        let mut rows = vec![Row::group("version", self.tr("PlayerVersion"), "layers", now)];
        rows.extend(sources.iter().map(|s| Row::choice("version", &id(s), name(s), s.id == n.source.id)));
        rows
    }

    fn chapter_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let chapters = self.chapters(n);
        if chapters.is_empty() {
            return Vec::new();
        }
        let starts: Vec<f64> = chapters.iter().map(|c| c.start).collect();
        let now = chapter_index(&starts, n.position);
        let name = now.map(|i| chapters[i].name.clone()).unwrap_or_default();
        let locale = self.locale();
        let mut rows = vec![Row::group("chapter", self.tr("PlayerChapters"), "toc", name)];
        rows.extend(chapters.into_iter().enumerate().map(|(i, c)| Row {
            aside: time(c.start, &locale),
            ..Row::choice("chapter", &format!("{i}:{}", secs_to_ticks(c.start)), c.name, now == Some(i))
        }));
        rows
    }

    fn repeat_rows(&self) -> Vec<Row> {
        use RepeatMode::*;
        let now = self.ctx.playback.repeat_mode();
        let name = |m: RepeatMode| match m {
            RepeatNone => self.tr("None"),
            RepeatAll => self.tr("RepeatAll"),
            RepeatOne => self.tr("RepeatOne"),
        };
        let icon = if now == RepeatOne { "repeat_one" } else { "repeat" };
        let mut rows = vec![Row::group("repeat", self.tr("RepeatMode"), icon, name(now))];
        rows.extend([RepeatNone, RepeatAll, RepeatOne].map(|m| Row::choice("repeat", m.as_str(), name(m), m == now)));
        rows
    }

    /// The choices kept for the show, to read, and "Forget".
    fn show_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let Some(show) = show_memory::load(&self.ctx.kept, &n.item) else { return Vec::new() };
        let mut rows = vec![Row::group("show", self.tr("ShowThis"), "tv", String::new())];
        let texts = show_memory::rows(&show, &|k| self.tr(k), &|m| self.aspect_name(m));
        rows.extend(texts.into_iter().enumerate().map(|(i, text)| Row { disabled: true, ..Row::choice("show", &i.to_string(), text, false) }));
        rows.push(Row::choice("show", "forget", self.tr("ShowForget"), false));
        rows
    }

    /// PLAY-145…PLAY-150. (Recording a programme and Discord have rows here from their stages on.)
    fn settings_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let video = n.is_video();
        let around = self.around.get();
        let tr: Tr = &|k, a| if a.is_empty() { self.tr(k) } else { self.tr_args(k, a) };
        let mut rows = self.quality_rows(n);
        // (In a group one speed, one order and one end are everybody's.)
        let alone = self.group_holds().is_none();
        if alone {
            rows.extend(self.speed_rows(n));
        }
        if n.can_seek() {
            let lengths = crate::settings::user::skip_lengths(Some(&self.ctx.session.settings));
            rows.extend(skip_rows(tr, lengths));
        }
        if video {
            rows.extend(self.aspect_rows());
            rows.extend(self.brightness_rows());
            let (settings, own) = (&self.ctx.settings, self.ctx.core.own_device());
            rows.extend(device_rows(tr, sound_devices(settings, self.ctx.texts), &settings.get("audio", "device"), own.as_deref()));
            rows.extend(delay_rows(tr, audio_delay::now(&self.ctx)));
            rows.extend(self.sound_rows());
        }
        rows.extend(self.version_rows(n));
        rows.extend(self.chapter_rows(n));
        if n.item.run_time_ticks.is_some() && alone {
            rows.extend(self.repeat_rows());
        }
        if self.ctx.playback.queue_items().len() > 1 && alone {
            let on = self.ctx.playback.shuffle_mode() == ShuffleMode::Shuffle;
            rows.push(Row { chosen: on, ..Row::action("shuffle", self.tr("Shuffle"), "shuffle", "") });
        }
        if video {
            rows.extend(self.frame_rows());
        }
        if alone {
            rows.extend(self.sleep_rows(n));
        }
        rows.extend(self.show_rows(n));
        if video && around.mini {
            rows.push(Row::action("mini", self.tr("MiniPlayer"), "picture_in_picture_alt", "P"));
        }
        if around.touch {
            rows.push(Row::action("lock", self.tr("LockTouch"), "lock", "T"));
        }
        rows.push(Row::action("shortcuts", self.tr("KeyboardShortcuts"), "keyboard", "F1"));
        rows.push(Row { chosen: around.statistics || info::chosen(self), ..Row::action("stats", self.tr("PlaybackData"), "info_outline", "I") });
        if can_reset(&n.item) {
            rows.push(Row::action("reset", self.tr("ResetPlayer"), "restart_alt", "Shift+R"));
        }
        first_level_first(rows, "chapter")
    }

    /// A row was chosen.
    pub fn choose(self: &Rc<Self>, id: &str) {
        let (group, value) = id.split_once('/').unwrap_or((id, ""));
        let wants = |w: Wants| self.tell(PlayerEvent::Wants(w));
        match group {
            "quality" => {
                if let Ok(bitrate) = value.parse() {
                    self.set_quality(bitrate);
                }
            }
            "speed" => {
                if let Ok(rate) = value.parse() {
                    self.set_speed(rate);
                }
            }
            "skipback" | "skipforward" => {
                let Ok(ms) = value.parse() else { return };
                let user = &self.ctx.session.settings;
                if group == "skipback" { user.set_skip_back_length(ms) } else { user.set_skip_forward_length(ms) }
                self.settings_changed();
            }
            "aspect" => self.set_aspect(value),
            "brightness" => {
                if let Ok(percent) = value.parse() {
                    self.set_brightness(percent);
                }
            }
            "device" if !value.is_empty() && self.ctx.core.own_device().is_none() => self.ctx.settings.set("audio", "device", value.into()),
            DELAY => {
                let now = audio_delay::now(&self.ctx);
                match value {
                    EARLIER => self.set_audio_delay(now - audio_delay::STEP),
                    LATER => self.set_audio_delay(now + audio_delay::STEP),
                    _ => drop(value.parse().map(|ms| self.set_audio_delay(ms))),
                }
            }
            "night" | "voices" if !value.is_empty() => self.ctx.settings.set("audio", group, value.into()),
            "version" => self.set_version(value),
            "chapter" => {
                if let Some(ticks) = value.split_once(':').and_then(|(_, t)| t.parse().ok()) {
                    self.seek_to(ticks_to_secs(ticks));
                }
            }
            "repeat" => {
                if let Some(mode) = RepeatMode::parse(value) {
                    self.set_repeat(mode);
                }
            }
            "shuffle" => self.toggle_shuffle(),
            "frame" => self.frame_chosen(value),
            "sleep" => self.sleep_chosen(value),
            "show" if value == "forget" => {
                if let Some(n) = self.now() {
                    self.forget_show(n.item);
                }
            }
            "mini" => wants(Wants::MiniPlayer),
            "lock" => wants(Wants::LockTouch),
            "shortcuts" => wants(Wants::Shortcuts),
            "stats" => wants(Wants::Statistics),
            "reset" => self.reset(),
            _ => {}
        }
    }

    /// `item`: the show, or an episode of it.
    pub fn forget_show(&self, item: BaseItemDto) {
        let Some(show) = show_memory::forget(&self.ctx, &item) else { return };
        *self.forgotten.borrow_mut() = Some((item, show));
        self.follow_lines();
        self.tell(PlayerEvent::Forgotten { text: self.tr("ShowForgotten"), undo: self.tr("Undo"), for_time: rules::UNDO });
    }

    /// "Undo" after the choices for a show were forgotten.
    pub fn remember_show_again(&self) {
        if let Some((item, show)) = self.forgotten.take() {
            show_memory::put_back(&self.ctx, &item, show);
            self.follow_lines();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{english, format_positional};

    fn tr(key: &str, args: &[&str]) -> String {
        format_positional(&english(key), args)
    }

    #[test]
    fn the_skip_lengths_are_one_group_with_both() {
        let rows = skip_rows(&tr, (10_000, 30_000));
        assert_eq!((rows[0].id.as_str(), rows[0].opens, rows[0].aside.as_str()), ("skip", true, "10 s back, 30 s on"));
        assert_eq!(rows.iter().filter(|r| r.disabled).map(|r| r.id.as_str()).collect::<Vec<_>>(), ["skipback", "skipforward"]);
        assert_eq!(rows.iter().filter(|r| r.chosen).map(|r| (r.id.as_str(), r.name.as_str())).collect::<Vec<_>>(), [
            ("skipback/10000", "10 seconds"),
            ("skipforward/30000", "30 seconds"),
        ]);
        assert!(rows[1..].iter().all(|r| r.parent == "skip"));
        // A length of another client is in the list too.
        let other = skip_rows(&tr, (7_500, 1_000));
        assert_eq!(other.iter().filter(|r| r.chosen).map(|r| r.name.as_str()).collect::<Vec<_>>(), ["7.5 seconds", "1 second"]);
    }

    #[test]
    fn the_sound_devices_are_those_of_the_settings() {
        use crate::settings::desktop::DesktopSettings;
        let settings = DesktopSettings::in_memory();
        let list = |own: Option<&str>| device_rows(&tr, sound_devices(&settings, &crate::text::Texts::with_os_locale(Some("en-us"), Some("en-US"))), &settings.get("audio", "device"), own);
        let shown = |rows: &[Row]| rows.iter().map(|r| (r.id.clone(), r.name.clone(), r.chosen, r.disabled)).collect::<Vec<_>>();
        let row = |id: &str, name: &str, chosen, disabled| (id.to_owned(), name.to_owned(), chosen, disabled);
        assert_eq!(shown(&list(None)[1..]), [row("device/auto", "Auto", true, false)], "before mpv said anything");
        let found = [("auto", "Autoselect device"), ("alsa/hdmi:CARD=PCH,DEV=0", "HDMI")].map(|(v, l)| (Value::from(v), l.to_owned()));
        settings.update_possible_values("audio", "device", found.to_vec());
        settings.set("audio", "device", "alsa/hdmi:CARD=PCH,DEV=0".into());
        let rows = list(None);
        assert_eq!((rows[0].name.as_str(), rows[0].aside.as_str(), rows[0].opens), ("Sound output", "HDMI", true));
        assert_eq!(shown(&rows[1..]), [row("device/auto", "Autoselect device", false, false), row("device/alsa/hdmi:CARD=PCH,DEV=0", "HDMI", true, false)]);
        // One that was pulled out.
        settings.set("audio", "device", "pulse/a/b".into());
        assert_eq!(shown(&list(None)).last(), Some(&row("device/pulse/a/b", "[Disconnected device: pulse/a/b]", true, false)));
        // mpv.conf says which: it can only be read here.
        settings.set("audio", "device", "auto".into());
        let rows = list(Some("alsa/hdmi:CARD=PCH,DEV=0"));
        assert_eq!(rows[0].aside, "HDMI");
        let note = row("device/", "Set in your own mpv options", false, true);
        assert_eq!(shown(&rows[1..]), [note, row("device/alsa/hdmi:CARD=PCH,DEV=0", "HDMI", true, true)]);
        assert_eq!(shown(&list(Some("pulse"))).last(), Some(&row("device/pulse", "pulse", true, true)));
    }

    #[test]
    fn the_audio_delay_says_which_way_it_goes() {
        let rows = delay_rows(&tr, 0);
        assert_eq!((rows[0].name.as_str(), rows[0].aside.as_str(), rows[0].opens), ("Audio delay", "None", true));
        let names: Vec<&str> = rows[1..].iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names[..4], ["A little earlier", "A little later", "300 ms earlier", "200 ms earlier"]);
        assert_eq!(names[6..], ["None", "50 ms later", "100 ms later", "200 ms later", "300 ms later"]);
        assert!(rows[1..].iter().all(|r| r.parent == rows[0].id));
        let still: Vec<&str> = rows.iter().filter(|r| r.stays_open()).map(|r| r.name.as_str()).collect();
        assert_eq!(still, ["A little earlier", "A little later"]);
        // One that was set a little at a time.
        let rows = delay_rows(&tr, 70);
        let chosen = rows.iter().position(|r| r.chosen).unwrap();
        assert_eq!((rows[chosen].id.as_str(), rows[chosen + 1].name.as_str(), rows[0].aside.as_str()), ("audiodelay/70", "100 ms later", "70 ms later"));
        assert_eq!(rows.iter().filter(|r| r.chosen).count(), 1);
    }

    #[test]
    fn the_first_level_comes_first_and_the_chapters_last() {
        let group = |id: &str| Row::group(id, id.into(), "", String::new());
        let row = |g: &str, v: &str| Row::choice(g, v, v.into(), false);
        let rows = vec![
            group("quality"),
            row("quality", "a"),
            row("quality", "b"),
            group("chapter"),
            row("chapter", "1"),
            group("repeat"),
            row("repeat", "x"),
            Row::action("reset", "reset".into(), "", ""),
        ];
        let ids: Vec<String> = first_level_first(rows, "chapter").into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["quality", "chapter", "repeat", "reset", "quality/a", "quality/b", "repeat/x", "chapter/1"]);
    }
}
