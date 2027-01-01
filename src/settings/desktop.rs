//! `jellyfin-desktop.conf` settings engine (DESK §6–§8, §18–§19), a port of jellyfin-desktop
//! `src/settings/SettingsComponent.cpp`, `SettingsSection.cpp`, `SettingsValue.h` and
//! `AudioSettingsController.cpp`.
//!
//! The schema is `resources/settings_description.json` (embedded, DESK-041/DESK-233).
//! Non-storage sections persist to `jellyfin-desktop.conf` (pretty JSON), storage sections
//! (`state` and unknown sections) to `storage.json` (compact), both as
//! `{"sections":{…},"version":7}` with atomic writes (DESK-042). Version mismatches move the
//! file to `<file>.broken` (DESK-043).
//!
//! What the player needs of it: `audio`, `video`, `subtitles` and `other`. The rest is kept as it
//! is for the pages of later stages.
//!
//! `DesktopSettings` can be cloned and sent; clones share state.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, anyhow, bail};
use serde_json::{Map, Value};

use super::{
    CONF_FILE, STORAGE_FILE, Shared, VersionedFile, envelope_bytes, storage_file, json_eq, parse_json_with_comments,
    read_sections_quiet, read_versioned, value_to_display_string, write_atomic,
};

/// The embedded settings schema (from jellyfin-desktop, with what Kurara added).
pub const DESCRIPTION_JSON: &str = include_str!("../../resources/settings_description.json");

/// Section names used by jellyfin-desktop (`SettingsComponent.h`).
pub const SECTION_MAIN: &str = "main";
/// `audio` section (DESK §18).
pub const SECTION_AUDIO: &str = "audio";
/// `video` section (DESK §19).
pub const SECTION_VIDEO: &str = "video";
/// `subtitles` section (DESK §19).
pub const SECTION_SUBTITLES: &str = "subtitles";
/// `other` section (manual mpv configuration, DESK-171).
pub const SECTION_OTHER: &str = "other";
/// `system` section (hidden).
pub const SECTION_SYSTEM: &str = "system";
/// `state` storage section (window geometry).
pub const SECTION_STATE: &str = "state";
/// `path` section (hidden).
pub const SECTION_PATH: &str = "path";
/// `cec` section (hidden).
pub const SECTION_CEC: &str = "cec";
/// `appleremote` section (hidden).
pub const SECTION_APPLEREMOTE: &str = "appleremote";
/// `webclient` storage section: owned by [`super::storage::Storage`], never by this engine.
pub const SECTION_WEBCLIENT: &str = super::storage::WEBCLIENT_SECTION;

/// Audio device types (`audio.devicetype`).
pub const AUDIO_DEVICE_TYPE_BASIC: &str = "basic";
/// S/PDIF device type.
pub const AUDIO_DEVICE_TYPE_SPDIF: &str = "spdif";
/// HDMI device type.
pub const AUDIO_DEVICE_TYPE_HDMI: &str = "hdmi";
/// All passthrough codecs (`PlayerComponent::AudioCodecsAll`).
pub const AUDIO_CODECS_ALL: [&str; 5] = ["ac3", "dts", "eac3", "dts-hd", "truehd"];
/// Codecs S/PDIF can pass through (`PlayerComponent::AudioCodecsSPDIF`).
pub const AUDIO_CODECS_SPDIF: [&str; 2] = ["ac3", "dts"];

/// Whether there is an update check (jellyfin-desktop `CHECK_FOR_UPDATES`). With the env var
/// `JELLYFIN_DISABLE_UPDATE_CHECK` set, when the app is built or when it runs, there is none and
/// `main.checkForUpdates` is hidden (DESK-046).
pub fn update_check_enabled() -> bool {
    option_env!("JELLYFIN_DISABLE_UPDATE_CHECK").is_none() && !is_set(std::env::var_os("JELLYFIN_DISABLE_UPDATE_CHECK"))
}

fn is_set(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// Platform bit mask (`Utils.h` `Platform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform(pub u8);

impl Platform {
    /// No platform.
    pub const UNKNOWN: Platform = Platform(0);
    /// macOS (`osx`).
    pub const OSX: Platform = Platform(1);
    /// Linux.
    pub const LINUX: Platform = Platform(1 << 1);
    /// OpenELEC x86.
    pub const OE_X86: Platform = Platform(1 << 2);
    /// OpenELEC Raspberry Pi.
    pub const OE_RPI: Platform = Platform(1 << 3);
    /// Windows.
    pub const WINDOWS: Platform = Platform(1 << 4);
    /// FreeBSD.
    pub const FREEBSD: Platform = Platform(1 << 5);
    /// Any OpenELEC.
    pub const OE: Platform = Platform((1 << 2) | (1 << 3));
    /// Every platform.
    pub const ANY: Platform = Platform(0b11_1111);

    /// The platform this binary runs on.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::OSX
        } else if cfg!(windows) {
            Self::WINDOWS
        } else if cfg!(target_os = "freebsd") {
            Self::FREEBSD
        } else {
            Self::LINUX
        }
    }

    /// Parse a platform name from the description (`platformFromString`).
    pub fn from_name(name: &str) -> Self {
        match name {
            "osx" => Self::OSX,
            "windows" => Self::WINDOWS,
            "linux" => Self::LINUX,
            "freebsd" => Self::FREEBSD,
            "oe" => Self::OE,
            "oe_rpi" => Self::OE_RPI,
            "oe_x86" => Self::OE_X86,
            "any" => Self::ANY,
            _ => Self::UNKNOWN,
        }
    }

    /// True when `mask` includes this platform (`(mask & current) == current`).
    fn matches(self, mask: u8) -> bool {
        mask & self.0 == self.0
    }
}

/// Description of one setting, as shown in the Client Settings dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingDesc {
    pub key: String,
    pub default: Value,
    pub display_name: String,
    pub help: String,
    pub hidden: bool,
    pub input_type: Option<String>,
    /// (value, title)
    pub possible_values: Vec<(Value, String)>,
    /// (min, max, step)
    pub possible_range: Option<(f64, f64, f64)>,
}

/// Description of one settings section.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionDesc {
    pub key: String,
    pub order: i32,
    pub hidden: bool,
    pub storage: bool,
    pub values: Vec<SettingDesc>,
}

/// Feedback for `cycle_setting` / `set_setting` host commands (`settingsMessage`, DESK-049).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsMessage {
    /// The setting key (without section).
    pub key: String,
    /// Option title, "Enabled"/"Disabled", or the new value as text.
    pub text: String,
}

#[derive(Debug, Clone)]
struct Entry {
    desc: SettingDesc,
    platform: u8,
    has_description: bool,
    index: usize,
    value: Option<Value>,
}

impl Entry {
    fn undescribed(key: &str) -> Self {
        Entry {
            desc: SettingDesc {
                key: key.to_owned(),
                default: Value::Null,
                display_name: String::new(),
                help: String::new(),
                hidden: true,
                input_type: None,
                possible_values: Vec::new(),
                possible_range: None,
            },
            platform: Platform::ANY.0,
            has_description: false,
            index: usize::MAX,
            value: None,
        }
    }

    fn value(&self) -> &Value {
        self.value.as_ref().unwrap_or(&self.desc.default)
    }

    fn is_hidden(&self, platform: Platform) -> bool {
        self.desc.hidden || !platform.matches(self.platform)
    }
}

#[derive(Debug, Clone)]
struct Section {
    key: String,
    order: i32,
    hidden: bool,
    storage: bool,
    platform: u8,
    entries: BTreeMap<String, Entry>,
}

impl Section {
    fn new_storage(key: &str) -> Self {
        Section {
            key: key.to_owned(),
            order: -1,
            hidden: true,
            storage: true,
            platform: Platform::ANY.0,
            entries: BTreeMap::new(),
        }
    }

    fn is_hidden(&self, platform: Platform) -> bool {
        self.hidden || !platform.matches(self.platform)
    }

    fn all_values(&self) -> Map<String, Value> {
        self.entries
            .iter()
            .map(|(k, e)| (k.clone(), e.value().clone()))
            .collect()
    }

    /// `descriptions()`: visible values in description order.
    fn desc(&self, platform: Platform, only_visible: bool) -> SectionDesc {
        let mut list: Vec<&Entry> = self
            .entries
            .values()
            .filter(|e| !only_visible || !e.is_hidden(platform))
            .collect();
        list.sort_by_key(|e| e.index);
        SectionDesc {
            key: self.key.clone(),
            order: self.order,
            hidden: self.is_hidden(platform),
            storage: self.storage,
            values: list
                .into_iter()
                .map(|e| SettingDesc {
                    hidden: e.is_hidden(platform),
                    ..e.desc.clone()
                })
                .collect(),
        }
    }

    /// `resetValueNoNotify`: described values go back to their default, others are deleted.
    fn reset_value(&mut self, key: &str, changes: &mut Vec<(String, Value)>) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if entry.has_description {
            if json_eq(entry.value(), &entry.desc.default) {
                entry.value = None;
                return;
            }
            entry.value = None;
            changes.push((key.to_owned(), entry.desc.default.clone()));
        } else {
            self.entries.remove(key);
        }
    }

    fn reset_values(&mut self) -> Vec<(String, Value)> {
        let mut changes = Vec::new();
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        for k in keys {
            self.reset_value(&k, &mut changes);
        }
        changes
    }

    /// `setValues`: keys missing from `map` are reset, the others updated.
    fn set_values(&mut self, map: &Map<String, Value>) -> Vec<(String, Value)> {
        let mut changes = Vec::new();
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        for k in keys {
            if !map.contains_key(&k) {
                self.reset_value(&k, &mut changes);
            }
        }
        for (k, v) in map {
            if k.is_empty() {
                continue;
            }
            self.set_one(k, v.clone(), &mut changes);
        }
        changes
    }

    fn set_one(&mut self, key: &str, value: Value, changes: &mut Vec<(String, Value)>) {
        let entry = self
            .entries
            .entry(key.to_owned())
            .or_insert_with(|| Entry::undescribed(key));
        if entry.value.is_some() && json_eq(entry.value(), &value) {
            return;
        }
        if entry.value.is_none() && entry.has_description && json_eq(entry.value(), &value) {
            // Same as the default: keep it implicit, nothing changed.
            return;
        }
        entry.value = Some(value.clone());
        changes.push((key.to_owned(), value));
    }
}

struct Inner {
    platform: Platform,
    version: i64,
    conf_path: Option<PathBuf>,
    storage_path: Option<PathBuf>,
    sections: BTreeMap<String, Section>,
    cli_ignore_ssl_errors: bool,
}

type ChangeCb = Arc<dyn Fn(&str, &str, &Value) + Send + Sync>;
type GroupCb = Arc<dyn Fn(&SectionDesc) + Send + Sync>;

/// The desktop settings engine. Clones share state.
#[derive(Clone)]
pub struct DesktopSettings {
    inner: Arc<Shared<Inner>>,
    change_cbs: Arc<Shared<Vec<ChangeCb>>>,
    group_cbs: Arc<Shared<Vec<GroupCb>>>,
}

impl fmt::Debug for DesktopSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.inner.lock();
        f.debug_struct("DesktopSettings")
            .field("platform", &inner.platform)
            .field("version", &inner.version)
            .field("conf_path", &inner.conf_path)
            .finish_non_exhaustive()
    }
}

/// Parse the embedded description into (version, sections) for `platform` (DESK-041).
fn parse_description(
    text: &str,
    platform: Platform,
) -> anyhow::Result<(i64, BTreeMap<String, Section>)> {
    let doc = parse_json_with_comments(text).context("Failed to read settings description!")?;
    let Value::Array(items) = doc else {
        bail!("The settings description needs to be an array");
    };
    let mut version = -1;
    let mut sections = BTreeMap::new();
    for item in items {
        let Value::Object(obj) = item else {
            bail!("Hoped to find sections in the root array, but they where not JSON objects");
        };
        let Some(name) = obj.get("section").and_then(Value::as_str) else {
            bail!("A section needs to contain the section keyword.");
        };
        if name == "__meta__" {
            version = obj.get("version").and_then(Value::as_i64).unwrap_or(0);
        } else if let Some(sec) = parse_section(name, &obj, platform) {
            sections.insert(name.to_owned(), sec);
        }
    }
    Ok((version, sections))
}

fn parse_section(name: &str, obj: &Map<String, Value>, platform: Platform) -> Option<Section> {
    let Some(Value::Array(values)) = obj.get("values") else {
        log::error!("section object: {name} did not contain a values array");
        return None;
    };
    let mut section = Section {
        key: name.to_owned(),
        order: obj
            .get("order")
            .and_then(Value::as_i64)
            .map(|o| o as i32)
            .unwrap_or(-1),
        hidden: obj.get("hidden").and_then(Value::as_bool).unwrap_or(false),
        storage: obj.get("storage").and_then(Value::as_bool).unwrap_or(false),
        platform: platform_mask(obj),
        entries: BTreeMap::new(),
    };
    let mut order = 0;
    for val in values {
        let Value::Object(v) = val else { continue };
        let Some(key) = v.get("value").and_then(Value::as_str) else {
            continue;
        };
        let Some(defaults) = v.get("default") else {
            continue;
        };
        let default = match defaults {
            // Whichever default matches the current platform first is used (DESK-046).
            Value::Array(list) => list
                .iter()
                .filter_map(Value::as_object)
                .find(|d| platform.matches(platform_mask(d)))
                .and_then(|d| d.get("value").cloned())
                .unwrap_or(Value::Null),
            other => other.clone(),
        };
        let mut possible_values = Vec::new();
        if let Some(Value::Array(list)) = v.get("possible_values") {
            for pv in list {
                let Some(pv) = pv.as_array() else { continue };
                if pv.len() < 2 {
                    continue;
                }
                let mask = match pv.get(2) {
                    Some(Value::Object(o)) if pv.len() == 3 => platform_mask(o),
                    _ => Platform::ANY.0,
                };
                if platform.matches(mask) {
                    possible_values.push((pv[0].clone(), value_to_display_string(&pv[1])));
                }
            }
        }
        let possible_range = v.get("possible_range").and_then(Value::as_object).map(|r| {
            let f = |k: &str| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            (f("min"), f("max"), f("step"))
        });
        let entry = Entry {
            desc: SettingDesc {
                key: key.to_owned(),
                default,
                display_name: v
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                help: v
                    .get("help")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                hidden: v.get("hidden").and_then(Value::as_bool).unwrap_or(false),
                input_type: v
                    .get("input_type")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                possible_values,
                possible_range,
            },
            platform: platform_mask(v),
            has_description: true,
            index: order,
            value: None,
        };
        order += 1;
        if section.entries.contains_key(key) {
            log::warn!("Trying to register {name}.{key} multiple times");
            continue;
        }
        section.entries.insert(key.to_owned(), entry);
    }
    Some(section)
}

/// `platformMaskFromObject`: `platforms` (string or list) includes only those platforms,
/// otherwise `platforms_excluded` removes platforms from "any".
fn platform_mask(obj: &Map<String, Value>) -> u8 {
    let names = |v: &Value| -> Vec<Platform> {
        match v {
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .map(Platform::from_name)
                .collect(),
            Value::String(s) => vec![Platform::from_name(s)],
            _ => vec![Platform::UNKNOWN],
        }
    };
    if let Some(p) = obj.get("platforms") {
        names(p).iter().fold(Platform::UNKNOWN.0, |m, p| m | p.0)
    } else if let Some(p) = obj.get("platforms_excluded") {
        names(p).iter().fold(Platform::ANY.0, |m, p| m & !p.0)
    } else {
        Platform::ANY.0
    }
}

impl DesktopSettings {
    /// Load `<data_dir>/jellyfin-desktop.conf` and `storage.json` for the current platform.
    pub fn load_from_dir(data_dir: &Path) -> anyhow::Result<Self> {
        Self::load_with_platform(data_dir, Platform::current())
    }

    /// Load from a profile data directory as if running on `platform` (platform filtering
    /// and platform defaults, DESK-041/DESK-046).
    pub fn load_with_platform(data_dir: &Path, platform: Platform) -> anyhow::Result<Self> {
        let this = Self::build(platform, Some(data_dir))?;
        this.load_conf(false);
        this.load_conf(true);
        this.post_load();
        Ok(this)
    }

    /// Defaults only, never written to disk (tests and pre-profile code paths).
    pub fn in_memory() -> Self {
        // The description is embedded and covered by tests, so this cannot fail at runtime.
        let this =
            Self::build(Platform::current(), None).expect("embedded settings description is valid");
        this.post_load();
        this
    }

    fn build(platform: Platform, data_dir: Option<&Path>) -> anyhow::Result<Self> {
        let (version, sections) = parse_description(DESCRIPTION_JSON, platform)?;
        if version <= 0 {
            return Err(anyhow!(
                "Failed to read settings description! (no __meta__ version)"
            ));
        }
        Ok(DesktopSettings {
            inner: Arc::new(Shared::new(Inner {
                platform,
                version,
                conf_path: data_dir.map(|d| d.join(CONF_FILE)),
                storage_path: data_dir.map(|d| d.join(STORAGE_FILE)),
                sections,
                cli_ignore_ssl_errors: false,
            })),
            change_cbs: Arc::new(Shared::default()),
            group_cbs: Arc::new(Shared::default()),
        })
    }

    /// `loadConf`: read one file; on mismatch/missing write defaults (DESK-043).
    fn load_conf(&self, storage: bool) {
        let (path, version) = {
            let inner = self.inner.lock();
            let p = if storage {
                &inner.storage_path
            } else {
                &inner.conf_path
            };
            (p.clone(), inner.version)
        };
        let Some(path) = path else { return };
        match read_versioned(&path, version) {
            VersionedFile::Missing | VersionedFile::MovedToBroken => {
                if storage {
                    self.save_storage();
                } else {
                    self.save_settings();
                }
            }
            VersionedFile::Sections(sections) => {
                let mut inner = self.inner.lock();
                for (name, values) in sections {
                    if storage && name == SECTION_WEBCLIENT {
                        continue; // owned by Storage
                    }
                    if !inner.sections.contains_key(&name) {
                        if storage {
                            inner
                                .sections
                                .insert(name.clone(), Section::new_storage(&name));
                        } else {
                            log::error!(
                                "Trying to load section: {name} from config file, but we don't want that."
                            );
                            continue;
                        }
                    }
                    let Some(sec) = inner.sections.get_mut(&name) else {
                        continue;
                    };
                    if let Value::Object(values) = values {
                        let mut ignored = Vec::new();
                        for (k, v) in values {
                            if k == "index" {
                                continue;
                            }
                            sec.set_one(&k, v, &mut ignored);
                        }
                    }
                }
            }
        }
    }

    /// Re-read `jellyfin-desktop.conf` and `storage.json` from disk (`SettingsComponent::load`,
    /// SIGUSR1, DESK-014).
    pub fn reload(&self) {
        self.load_conf(false);
        self.load_conf(true);
    }

    fn post_load(&self) {
        if !update_check_enabled() {
            self.set_value_hidden(SECTION_MAIN, "checkForUpdates", true);
        }
        // AudioSettingsController initial run (no notification).
        self.update_audio_visibility(false);
        self.migrate_default_subtitle_style();
    }

    /// One-time: every value is written to disk, so profiles saved before the bundled
    /// Noto Sans SemiBold subtitle style became the default of "Manual MPV Configuration" kept
    /// the old empty default, which hid the style. An empty value is replaced by the default
    /// once; clearing the box afterwards is respected.
    fn migrate_default_subtitle_style(&self) {
        if self.get("other", "default_style_applied") == Value::Bool(true) {
            return;
        }
        if self.get("other", "other_conf").as_str().is_some_and(|v| v.trim().is_empty()) {
            let default = self.default_value("other", "other_conf");
            log::info!("Manual MPV Configuration was empty: restoring the default subtitle style");
            let _ = self.set_inner("other", "other_conf", default);
        }
        let _ = self.set_inner("other", "default_style_applied", Value::Bool(true));
        self.save_section("other");
    }

    /// The schema version (7).
    pub fn version(&self) -> i64 {
        self.inner.lock().version
    }

    /// The platform used for filtering.
    pub fn platform(&self) -> Platform {
        self.inner.lock().platform
    }

    /// Read a value before the settings engine exists, straight from the conf file
    /// (`readPreinitValue`, DESK-047). Returns `Null` if absent.
    pub fn read_preinit_value(data_dir: &Path, section: &str, key: &str) -> Value {
        let path = data_dir.join(CONF_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Value::Null;
        };
        match parse_json_with_comments(&text) {
            Ok(json) => json
                .get("sections")
                .and_then(|s| s.get(section))
                .and_then(|s| s.get(key))
                .cloned()
                .unwrap_or(Value::Null),
            Err(e) => {
                log::error!("Could not open {} due to {e}", path.display());
                Value::Null
            }
        }
    }

    /// Move `jellyfin-desktop.conf` to `jellyfin-desktop.conf.old` (fatal-error reset,
    /// DESK-031). Returns whether the rename succeeded.
    pub fn reset_and_save_old_configuration(data_dir: &Path) -> bool {
        let from = data_dir.join(CONF_FILE);
        let to = data_dir.join(format!("{CONF_FILE}.old"));
        match std::fs::rename(&from, &to) {
            Ok(()) => true,
            Err(e) => {
                log::error!("Could not move {} to {}: {e}", from.display(), to.display());
                false
            }
        }
    }

    /// Current value of `section.key` (its default if never set). Unknown → `Null`.
    pub fn get(&self, section: &str, key: &str) -> Value {
        let inner = self.inner.lock();
        let Some(sec) = inner.sections.get(section) else {
            log::error!("Section {section} is unknown");
            return Value::Null;
        };
        match sec.entries.get(key) {
            Some(e) => e.value().clone(),
            None => {
                log::warn!("Looking for value: {key} in section: {section} but it can't be found");
                Value::Null
            }
        }
    }

    /// Typed convenience: `get` as bool (`QVariant::toBool` for bool/number/string).
    pub fn get_bool(&self, section: &str, key: &str) -> bool {
        match self.get(section, key) {
            Value::Bool(b) => b,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            Value::String(s) => !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false")),
            _ => false,
        }
    }

    /// Typed convenience: `get` as text (numbers rendered without a trailing `.0`).
    pub fn get_string(&self, section: &str, key: &str) -> String {
        value_to_display_string(&self.get(section, key))
    }

    /// Typed convenience: `get` as number (strings are parsed).
    pub fn get_f64(&self, section: &str, key: &str) -> Option<f64> {
        match self.get(section, key) {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            Value::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    /// The (platform-resolved) default of `section.key`.
    pub fn default_value(&self, section: &str, key: &str) -> Value {
        let inner = self.inner.lock();
        inner
            .sections
            .get(section)
            .and_then(|s| s.entries.get(key))
            .map(|e| e.desc.default.clone())
            .unwrap_or_else(|| {
                log::warn!(
                    "Looking for defaultValue: {key} in section: {section} but it can't be found"
                );
                Value::Null
            })
    }

    /// Platform-filtered options of `section.key` as (value, title).
    pub fn possible_values(&self, section: &str, key: &str) -> Vec<(Value, String)> {
        let inner = self.inner.lock();
        inner
            .sections
            .get(section)
            .and_then(|s| s.entries.get(key))
            .map(|e| e.desc.possible_values.clone())
            .unwrap_or_default()
    }

    /// Set `section.key` and save at once (atomic, DESK-042). Emits change callbacks when the
    /// value changed. Undeclared keys are created; unknown sections are an error (logged).
    pub fn set(&self, section: &str, key: &str, value: Value) {
        if !self.has_section(section) {
            log::error!("Section {section} is unknown");
            return;
        }
        let changes = self.set_inner(section, key, value);
        self.save_section(section);
        self.after_change(section, changes);
    }

    /// Set a value in memory only (`setValueNoSave`; e.g. `main.fullscreen` when the window
    /// changes state, DESK-059). Only declared keys; still notifies.
    pub fn set_no_save(&self, section: &str, key: &str, value: Value) {
        let changes = {
            let mut inner = self.inner.lock();
            let Some(sec) = inner.sections.get_mut(section) else {
                return;
            };
            if key == "index" || !sec.entries.contains_key(key) {
                return;
            }
            let mut changes = Vec::new();
            sec.set_one(key, value, &mut changes);
            changes
        };
        self.after_change(section, changes);
    }

    fn set_inner(&self, section: &str, key: &str, value: Value) -> Vec<(String, Value)> {
        if key == "index" {
            return Vec::new();
        }
        let mut inner = self.inner.lock();
        let Some(sec) = inner.sections.get_mut(section) else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        sec.set_one(key, value, &mut changes);
        changes
    }

    fn has_section(&self, section: &str) -> bool {
        self.inner.lock().sections.contains_key(section)
    }

    /// `setValues({key, value})` for a whole section (DESK-044/045): `Some(map)` replaces the
    /// section (keys missing from the map are reset), `None` resets it. An unknown section is
    /// created as a hidden storage section (web-client created). The `webclient` section
    /// belongs to [`super::storage::Storage`] and is refused here.
    pub fn set_section_values(&self, section: &str, values: Option<&Map<String, Value>>) {
        if section == SECTION_WEBCLIENT {
            log::warn!("The webclient section is stored by Storage; ignoring setValues");
            return;
        }
        let changes = {
            let mut inner = self.inner.lock();
            let sec = inner
                .sections
                .entry(section.to_owned())
                .or_insert_with(|| Section::new_storage(section));
            match values {
                Some(map) => sec.set_values(map),
                None => sec.reset_values(),
            }
        };
        self.save_section(section);
        self.after_change(section, changes);
    }

    /// Reset one key of a section (undeclared keys are deleted).
    pub fn reset_value(&self, section: &str, key: &str) {
        let changes = {
            let mut inner = self.inner.lock();
            let Some(sec) = inner.sections.get_mut(section) else {
                return;
            };
            let mut changes = Vec::new();
            sec.reset_value(key, &mut changes);
            changes
        };
        self.save_section(section);
        self.after_change(section, changes);
    }

    /// `resetToDefault(section)`.
    pub fn reset_to_default(&self, section: &str) {
        let changes = {
            let mut inner = self.inner.lock();
            let Some(sec) = inner.sections.get_mut(section) else {
                return;
            };
            sec.reset_values()
        };
        self.save_section(section);
        self.after_change(section, changes);
    }

    /// `resetToDefaultAll()`.
    pub fn reset_to_default_all(&self) {
        let names: Vec<String> = self.inner.lock().sections.keys().cloned().collect();
        for name in names {
            self.reset_to_default(&name);
        }
    }

    /// `removeValue(sectionOrKey)`: a section name resets the section. Root web-client keys
    /// live in [`super::storage::Storage`]; use `Storage::remove` for those.
    pub fn remove_value(&self, section_or_key: &str) {
        if self.has_section(section_or_key) {
            self.reset_to_default(section_or_key);
        } else {
            log::warn!(
                "removeValue({section_or_key}): not a section; web-client keys live in Storage"
            );
        }
    }

    /// `allValues(section)`: `""` → every section as an object; a section → its values;
    /// anything else → `Null`.
    pub fn all_values(&self, section: &str) -> Value {
        let inner = self.inner.lock();
        if section.is_empty() {
            Value::Object(
                inner
                    .sections
                    .iter()
                    .map(|(k, s)| (k.clone(), Value::Object(s.all_values())))
                    .collect(),
            )
        } else {
            inner
                .sections
                .get(section)
                .map(|s| Value::Object(s.all_values()))
                .unwrap_or(Value::Null)
        }
    }

    /// `orderedSections()`: (key, order) of visible sections, sorted by order.
    pub fn ordered_sections(&self) -> Vec<(String, i32)> {
        self.sections()
            .into_iter()
            .map(|s| (s.key, s.order))
            .collect()
    }

    /// Visible, platform-filtered sections sorted by `order`, each with its visible values in
    /// description order (`settingDescriptions()`, for the Client Settings dialog, DESK-051).
    pub fn sections(&self) -> Vec<SectionDesc> {
        let inner = self.inner.lock();
        let mut list: Vec<SectionDesc> = inner
            .sections
            .values()
            .filter(|s| !s.is_hidden(inner.platform))
            .map(|s| s.desc(inner.platform, true))
            .collect();
        list.sort_by_key(|s| s.order);
        list
    }

    /// Every section (hidden ones too) with every value; `hidden` flags are effective
    /// (description flag, platform filter and runtime visibility).
    pub fn all_sections(&self) -> Vec<SectionDesc> {
        let inner = self.inner.lock();
        inner
            .sections
            .values()
            .map(|s| s.desc(inner.platform, false))
            .collect()
    }

    /// Visible description of one section (what `groupUpdate` carries).
    pub fn section_desc(&self, section: &str) -> Option<SectionDesc> {
        let inner = self.inner.lock();
        inner
            .sections
            .get(section)
            .map(|s| s.desc(inner.platform, true))
    }

    /// Show or hide a value at runtime (`setValueHidden`).
    pub fn set_value_hidden(&self, section: &str, key: &str, hidden: bool) {
        let mut inner = self.inner.lock();
        if let Some(e) = inner
            .sections
            .get_mut(section)
            .and_then(|s| s.entries.get_mut(key))
        {
            e.desc.hidden = hidden;
        }
    }

    /// Replace the options of a value (e.g. the audio device list, DESK-057) and emit a group
    /// update for its section.
    pub fn update_possible_values(&self, section: &str, key: &str, values: Vec<(Value, String)>) {
        {
            let mut inner = self.inner.lock();
            let Some(sec) = inner.sections.get_mut(section) else {
                log::error!("Section {section} is unknown");
                return;
            };
            if let Some(e) = sec.entries.get_mut(key) {
                e.desc.possible_values = values;
            }
        }
        log::debug!("Updated possible values for: {key}");
        if let Some(desc) = self.section_desc(section) {
            self.emit_group(&desc);
        }
    }

    /// Register a callback for value changes `(section, key, new value)` (`sectionValueUpdate`).
    pub fn on_change(&self, cb: impl Fn(&str, &str, &Value) + Send + Sync + 'static) {
        self.change_cbs.lock().push(Arc::new(cb));
    }

    /// Register a callback for section description changes (`groupUpdate`, DESK-054).
    pub fn on_group_update(&self, cb: impl Fn(&SectionDesc) + Send + Sync + 'static) {
        self.group_cbs.lock().push(Arc::new(cb));
    }

    fn after_change(&self, section: &str, changes: Vec<(String, Value)>) {
        if changes.is_empty() {
            return;
        }
        if section == SECTION_AUDIO {
            self.update_audio_visibility(true);
        }
        let cbs: Vec<ChangeCb> = self.change_cbs.lock().clone();
        for (key, value) in &changes {
            for cb in &cbs {
                cb(section, key, value);
            }
        }
    }

    fn emit_group(&self, desc: &SectionDesc) {
        let cbs: Vec<GroupCb> = self.group_cbs.lock().clone();
        for cb in &cbs {
            cb(desc);
        }
    }

    /// `AudioSettingsController` (DESK-048): basic hides every passthrough toggle, hdmi shows
    /// all, spdif shows only ac3/dts and hides `channels`.
    fn update_audio_visibility(&self, notify: bool) {
        let before = self.section_desc(SECTION_AUDIO);
        let kind = self.get_string(SECTION_AUDIO, "devicetype");
        self.set_value_hidden(SECTION_AUDIO, "channels", false);
        let hide = |codecs: &[&str], hidden: bool| {
            for c in codecs {
                self.set_value_hidden(SECTION_AUDIO, &format!("passthrough.{c}"), hidden);
            }
        };
        match kind.as_str() {
            AUDIO_DEVICE_TYPE_BASIC => hide(&AUDIO_CODECS_ALL, true),
            AUDIO_DEVICE_TYPE_HDMI => hide(&AUDIO_CODECS_ALL, false),
            AUDIO_DEVICE_TYPE_SPDIF => {
                hide(&AUDIO_CODECS_ALL, true);
                hide(&AUDIO_CODECS_SPDIF, false);
                self.set_value_hidden(SECTION_AUDIO, "channels", true);
            }
            _ => {}
        }
        let after = self.section_desc(SECTION_AUDIO);
        if notify && before != after
            && let Some(desc) = after
        {
            self.emit_group(&desc);
        }
    }

    fn save_section(&self, section: &str) {
        let storage = self
            .inner
            .lock()
            .sections
            .get(section)
            .is_some_and(|s| s.storage);
        if storage {
            self.save_storage();
        } else {
            self.save_settings();
        }
    }

    /// Write every non-storage section to `jellyfin-desktop.conf` (pretty).
    fn save_settings(&self) {
        let inner = self.inner.lock();
        let Some(path) = &inner.conf_path else { return };
        let sections: Map<String, Value> = inner
            .sections
            .values()
            .filter(|s| !s.storage)
            .map(|s| (s.key.clone(), Value::Object(s.all_values())))
            .collect();
        if let Err(e) = write_atomic(path, &envelope_bytes(sections, inner.version, true)) {
            log::error!("Could not write {}: {e}", path.display());
        }
    }

    /// Write the storage sections to `storage.json` (compact), keeping sections owned by
    /// [`super::storage::Storage`] (`webclient`) intact.
    fn save_storage(&self) {
        let inner = self.inner.lock();
        let Some(path) = &inner.storage_path else {
            return;
        };
        let _one = storage_file();
        let mut sections = read_sections_quiet(path, inner.version);
        for s in inner.sections.values().filter(|s| s.storage) {
            sections.insert(s.key.clone(), Value::Object(s.all_values()));
        }
        if let Err(e) = write_atomic(path, &envelope_bytes(sections, inner.version, false)) {
            log::error!("Could not write {}: {e}", path.display());
        }
    }

    /// Host command `cycle_setting <section.key>` (DESK-049): step to the next option
    /// (wrapping) or flip a bool without options.
    pub fn cycle_setting(&self, arg: &str) -> Result<SettingsMessage, String> {
        let Some((section, key)) = arg.trim().split_once('.') else {
            let msg = format!("Setting must be in the form section.name but got: {arg}");
            log::error!("{msg}");
            return Err(msg);
        };
        if !self.has_section(section) {
            let msg = format!("Section {section} is unknown");
            log::error!("{msg}");
            return Err(msg);
        }
        let options = self.possible_values(section, key);
        let current = self.get(section, key);
        if options.is_empty() {
            if let Value::Bool(_) = self.default_value(section, key) {
                let next = !current.as_bool().unwrap_or(false);
                self.set(section, key, Value::Bool(next));
                let text = if next { "Enabled" } else { "Disabled" };
                log::debug!("Setting {arg} to {text}");
                return Ok(SettingsMessage {
                    key: key.to_owned(),
                    text: text.to_owned(),
                });
            }
            let msg = format!("Setting {arg} is unknown or is not cycleable.");
            log::error!("{msg}");
            return Err(msg);
        }
        let idx = options
            .iter()
            .position(|(v, _)| json_eq(v, &current))
            .map(|i| i + 1)
            .filter(|&i| i < options.len())
            .unwrap_or(0);
        let (value, title) = options[idx].clone();
        log::debug!("Setting {arg} to {value}");
        self.set(section, key, value);
        Ok(SettingsMessage {
            key: key.to_owned(),
            text: title,
        })
    }

    /// Host command `set_setting <section.key> <json>` (DESK-049). Strings must be quoted.
    pub fn set_setting_command(&self, args: &str) -> Result<SettingsMessage, String> {
        let Some((name, raw)) = args.split_once(' ') else {
            let msg = "No value provided to settings set command.".to_owned();
            log::error!("{msg}");
            return Err(msg);
        };
        let Some((section, key)) = name
            .split_once('.')
            .filter(|(s, k)| !s.is_empty() && !k.is_empty())
        else {
            let msg = format!("Setting must be in the form section.name but got: {name}");
            log::error!("{msg}");
            return Err(msg);
        };
        if !self.has_section(section) {
            let msg = format!("Section {section} is unknown");
            log::error!("{msg}");
            return Err(msg);
        }
        let value: Value = match serde_json::from_str(raw.trim()) {
            Ok(v) => v,
            Err(_) => {
                let msg = format!(
                    "Invalid settings value: {raw} (if it's a string, make sure to quote it)"
                );
                log::error!("{msg}");
                return Err(msg);
            }
        };
        log::debug!("Setting {name} to {value}");
        let text = value_to_display_string(&value);
        self.set(section, key, value);
        Ok(SettingsMessage {
            key: key.to_owned(),
            text,
        })
    }

    /// `setCommandLineValues`: `fullscreen`, `windowed`, `desktop`, `tv`,
    /// `ignore-certificate-errors` (DESK §1).
    pub fn apply_command_line(&self, values: &[&str]) {
        for v in values {
            match *v {
                "fullscreen" => self.set(SECTION_MAIN, "fullscreen", Value::Bool(true)),
                "windowed" => self.set(SECTION_MAIN, "fullscreen", Value::Bool(false)),
                "desktop" => self.set(SECTION_MAIN, "layout", Value::from("desktop")),
                "tv" => self.set(SECTION_MAIN, "layout", Value::from("tv")),
                "ignore-certificate-errors" => self.inner.lock().cli_ignore_ssl_errors = true,
                other => log::warn!("Unknown command line setting value: {other}"),
            }
        }
    }

    /// CLI `--ignore-certificate-errors` or `main.ignoreSSLErrors`.
    pub fn ignore_ssl_errors(&self) -> bool {
        let asked = self.inner.lock().cli_ignore_ssl_errors;
        asked || self.get_bool(SECTION_MAIN, "ignoreSSLErrors")
    }

    /// `main.autodetectCertBundle` (DESK-064).
    pub fn autodetect_cert_bundle(&self) -> bool {
        self.get_bool(SECTION_MAIN, "autodetectCertBundle")
    }

    /// `main.allowBrowserZoom` (DESK-069).
    pub fn allow_browser_zoom(&self) -> bool {
        self.get_bool(SECTION_MAIN, "allowBrowserZoom")
    }

    /// `main.enableWindowsTrayIcon` (DESK-067).
    pub fn enable_windows_tray_icon(&self) -> bool {
        self.get_bool(SECTION_MAIN, "enableWindowsTrayIcon")
    }
}

/// First readable system CA bundle on Linux/BSD (`detectCertBundlePath`, DESK-064); `None` on
/// Windows/macOS or when nothing is found.
pub fn detect_cert_bundle_path() -> Option<PathBuf> {
    if cfg!(any(windows, target_os = "macos")) {
        return None;
    }
    const CANDIDATES: [&str; 8] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/usr/share/ssl/certs/ca-bundle.crt",
        "/usr/local/share/certs/ca-root-nss.crt",
        "/etc/ssl/cert.pem",
        "/usr/share/curl/curl-ca-bundle.crt",
        "/usr/local/share/curl/curl-ca-bundle.crt",
        "/var/lib/ca-certificates/ca-bundle.pem",
    ];
    CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|p| std::fs::File::open(p).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::test_dir;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::fs;

    fn read_json(p: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn an_empty_variable_is_not_set() {
        assert!(!is_set(None) && !is_set(Some("".into())));
        assert!(is_set(Some("1".into())));
    }

    #[test]
    fn defaults_from_description() {
        let dir = test_dir("defaults");
        let s = DesktopSettings::load_with_platform(&dir, Platform::WINDOWS).unwrap();
        assert_eq!(s.version(), 7);
        // DESK §8
        assert_eq!(s.get("main", "fullscreen"), Value::Bool(false));
        assert_eq!(s.get("main", "webMode"), Value::from("desktop"));
        assert_eq!(s.get("main", "layout"), Value::from("desktop"));
        assert_eq!(s.get("main", "logLevel"), Value::from("debug"));
        assert_eq!(s.get("main", "showPowerOptions"), Value::Bool(true));
        assert_eq!(s.get("main", "useSystemVideoCodecs"), Value::Bool(false));
        assert_eq!(s.get("main", "enableWindowsTrayIcon"), Value::Bool(false));
        assert_eq!(s.get("main", "enableMPV"), Value::Bool(true));
        // DESK §18
        assert_eq!(s.get("audio", "devicetype"), Value::from("basic"));
        assert_eq!(s.get("audio", "device"), Value::from("auto"));
        assert_eq!(s.get("audio", "normalize"), Value::Bool(true));
        assert_eq!(s.get("audio", "passthrough.truehd"), Value::Bool(false));
        // DESK §19
        assert_eq!(s.get("video", "hardwareDecoding"), Value::from("copy"));
        assert!(json_eq(&s.get("video", "cache"), &Value::from(75)));
        assert_eq!(s.get("video", "aspect"), Value::from("normal"));
        assert_eq!(s.get("video", "sync_mode"), Value::from("audio"));
        assert_eq!(s.get("video", "force_transcode_dovi"), Value::Bool(true));
        assert_eq!(s.get("video", "force_transcode_hdr"), Value::Bool(false));
        assert!(json_eq(
            &s.get("video", "default_playback_speed"),
            &Value::from(1.0)
        ));
        assert!(json_eq(
            &s.get("video", "refreshrate.delay"),
            &Value::from(3)
        ));
        // (None of its own: the font of the appearance is used, unless one is chosen here.)
        assert_eq!(s.get("subtitles", "font"), Value::from(""));
        assert_eq!(
            s.get("subtitles", "ass_scale_border_and_shadow"),
            Value::Bool(true)
        );
        assert!(s.get("other", "other_conf").as_str().unwrap().starts_with("sub-font='Noto Sans SemiBold'\n"));
        assert_eq!(s.get("path", "startupurl_desktop"), Value::from("bundled"));
        assert_eq!(s.get("state", "geometry"), Value::from(""));
        // possible_range is parsed even though jellyfin-desktop ignores it.
        let video = s
            .all_sections()
            .into_iter()
            .find(|x| x.key == "video")
            .unwrap();
        let delay = video
            .values
            .iter()
            .find(|v| v.key == "audio_delay.normal")
            .unwrap();
        assert_eq!(delay.possible_range, Some((-300.0, 300.0, 10.0)));
        // Platform-filtered options: Windows has the plain "Enabled" hwdec option only.
        let hw: Vec<String> = s
            .possible_values("video", "hardwareDecoding")
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert_eq!(hw, ["Enabled", "Copy", "Disabled"]);
        // Defaults are written out at once.
        let conf = read_json(&dir.join(CONF_FILE));
        assert_eq!(conf["version"], 7);
        assert_eq!(conf["sections"]["main"]["alwaysOnTop"], false);
        assert!(conf["sections"].get("state").is_none());
        let storage = read_json(&dir.join(STORAGE_FILE));
        assert_eq!(storage["sections"]["state"]["geometry"], "");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn roundtrip_conf_version_7() {
        let dir = test_dir("roundtrip");
        {
            let s = DesktopSettings::load_from_dir(&dir).unwrap();
            s.set("main", "alwaysOnTop", Value::Bool(true));
            s.set("video", "cache", Value::from(150));
            s.set("state", "geometry", Value::from("1,2,3,4"));
            s.set("other", "other_conf", Value::from("sub-border-size=5"));
        }
        let text = fs::read_to_string(dir.join(CONF_FILE)).unwrap();
        assert!(
            text.contains("\n    \"sections\": {"),
            "pretty 4-space layout: {text}"
        );
        let conf = read_json(&dir.join(CONF_FILE));
        assert_eq!(conf["version"], 7);
        assert_eq!(conf["sections"]["main"]["alwaysOnTop"], true);
        let storage_text = fs::read_to_string(dir.join(STORAGE_FILE)).unwrap();
        assert!(!storage_text.contains('\n'), "storage.json is compact");

        let s = DesktopSettings::load_from_dir(&dir).unwrap();
        assert_eq!(s.get("main", "alwaysOnTop"), Value::Bool(true));
        assert!(json_eq(&s.get("video", "cache"), &Value::from(150)));
        assert_eq!(s.get("state", "geometry"), Value::from("1,2,3,4"));
        assert_eq!(
            s.get("other", "other_conf"),
            Value::from("sub-border-size=5")
        );
        assert!(!dir.join(format!("{CONF_FILE}.broken")).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_manual_config_gets_the_default_subtitle_style_once() {
        let dir = test_dir("substyle");
        fs::create_dir_all(&dir).unwrap();
        // A profile written before the style became the default.
        fs::write(
            dir.join(CONF_FILE),
            r#"{"sections":{"other":{"other_conf":""},"subtitles":{"font":"sans-serif"}},"version":7}"#,
        )
        .unwrap();
        {
            let s = DesktopSettings::load_from_dir(&dir).unwrap();
            assert_eq!(s.get("other", "other_conf"), s.default_value("other", "other_conf"));
            assert!(s.get("other", "other_conf").as_str().unwrap().starts_with("sub-font='Noto Sans SemiBold'"));
            // The user clears the box on purpose afterwards.
            s.set("other", "other_conf", Value::from(""));
        }
        let s = DesktopSettings::load_from_dir(&dir).unwrap();
        assert_eq!(s.get("other", "other_conf"), Value::from(""));
        // A custom value is never replaced.
        let dir2 = test_dir("substyle-custom");
        fs::create_dir_all(&dir2).unwrap();
        fs::write(dir2.join(CONF_FILE), r#"{"sections":{"other":{"other_conf":"sub-border-size=5"}},"version":7}"#).unwrap();
        let s2 = DesktopSettings::load_from_dir(&dir2).unwrap();
        assert_eq!(s2.get("other", "other_conf"), Value::from("sub-border-size=5"));
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dir2);
    }

    #[test]
    fn version_mismatch_moves_to_broken() {
        let dir = test_dir("broken");
        let old = r#"{"sections":{"main":{"alwaysOnTop":true}},"version":6}"#;
        fs::write(dir.join(CONF_FILE), old).unwrap();
        let s = DesktopSettings::load_from_dir(&dir).unwrap();
        assert_eq!(s.get("main", "alwaysOnTop"), Value::Bool(false));
        assert_eq!(
            fs::read_to_string(dir.join(format!("{CONF_FILE}.broken"))).unwrap(),
            old
        );
        assert_eq!(read_json(&dir.join(CONF_FILE))["version"], 7);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn strips_line_comments() {
        let dir = test_dir("comments");
        let conf = "// user notes\n{\n  // the main section\n  \"sections\": {\"main\": {\"alwaysOnTop\": true},\n   \"bogus\": {\"x\": 1}},\n    // trailing\n  \"version\": 7\n}\n";
        fs::write(dir.join(CONF_FILE), conf).unwrap();
        let s = DesktopSettings::load_from_dir(&dir).unwrap();
        assert_eq!(s.get("main", "alwaysOnTop"), Value::Bool(true));
        // Unknown sections in the conf file are ignored.
        assert_eq!(s.all_values("bogus"), Value::Null);
        assert_eq!(
            DesktopSettings::read_preinit_value(&dir, "main", "alwaysOnTop"),
            Value::Bool(true)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn platform_default_audio_channels() {
        let dir = test_dir("platform");
        let mac = DesktopSettings::load_with_platform(&dir, Platform::OSX).unwrap();
        assert_eq!(mac.get("audio", "channels"), Value::from("auto"));
        // The e-ac3/dts-hd/truehd toggles are not on macOS.
        let _ = fs::remove_dir_all(&dir);
        let dir = test_dir("platform-win");
        let win = DesktopSettings::load_with_platform(&dir, Platform::WINDOWS).unwrap();
        assert_eq!(win.get("audio", "channels"), Value::from("2.0"));
        let linux_dir = test_dir("platform-linux");
        let linux = DesktopSettings::load_with_platform(&linux_dir, Platform::LINUX).unwrap();
        let visible = |s: &DesktopSettings, sec: &str, key: &str| {
            s.sections()
                .iter()
                .any(|x| x.key == sec && x.values.iter().any(|v| v.key == key))
        };
        assert!(visible(&win, "main", "enableWindowsTrayIcon"));
        assert!(!visible(&linux, "main", "enableWindowsTrayIcon"));
        assert!(visible(&linux, "main", "autodetectCertBundle"));
        assert!(!visible(&win, "main", "autodetectCertBundle"));
        assert!(visible(&win, "audio", "exclusive"));
        assert!(visible(&linux, "audio", "exclusive"));
        assert_eq!(linux.get("audio", "exclusive"), Value::Bool(false));
        // Visible sections in order: main, audio, video, subtitles, japanese, translation, touch, other.
        let order: Vec<String> = win.sections().into_iter().map(|s| s.key).collect();
        assert_eq!(order, ["main", "audio", "video", "subtitles", "japanese", "translation", "touch", "other"]);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(linux_dir);
    }

    #[test]
    fn audio_device_type_controls_passthrough_visibility() {
        let s = DesktopSettings::in_memory();
        let visible_keys = |s: &DesktopSettings| -> Vec<String> {
            s.section_desc("audio")
                .unwrap()
                .values
                .into_iter()
                .map(|v| v.key)
                .collect()
        };
        assert!(
            !visible_keys(&s)
                .iter()
                .any(|k| k.starts_with("passthrough."))
        );
        let groups = Arc::new(AtomicUsize::new(0));
        let g = groups.clone();
        s.on_group_update(move |d| {
            assert_eq!(d.key, "audio");
            g.fetch_add(1, SeqCst);
        });
        s.set("audio", "devicetype", Value::from("spdif"));
        let keys = visible_keys(&s);
        assert!(keys.contains(&"passthrough.ac3".to_owned()));
        assert!(keys.contains(&"passthrough.dts".to_owned()));
        assert!(!keys.contains(&"passthrough.truehd".to_owned()));
        assert!(!keys.contains(&"channels".to_owned()));
        s.set("audio", "devicetype", Value::from("hdmi"));
        let keys = visible_keys(&s);
        assert!(keys.contains(&"channels".to_owned()));
        if Platform::current() != Platform::OSX {
            assert!(keys.contains(&"passthrough.truehd".to_owned()));
        }
        assert_eq!(groups.load(SeqCst), 2);
    }

    #[test]
    fn change_callbacks_and_section_semantics() {
        let s = DesktopSettings::in_memory();
        let seen = Arc::new(Shared::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        let s2 = s.clone();
        s.on_change(move |sec, key, v| {
            // Re-entrant reads are allowed inside callbacks.
            assert!(json_eq(&s2.get(sec, key), v));
            seen2.lock().push(format!("{sec}.{key}={v}"));
        });
        s.set("main", "alwaysOnTop", Value::Bool(true));
        s.set("main", "alwaysOnTop", Value::Bool(true)); // unchanged: no event
        s.set("nosuch", "x", Value::Bool(true)); // unknown section: ignored
        assert_eq!(*seen.lock(), ["main.alwaysOnTop=true"]);

        // setValues on an unknown section creates a hidden storage section.
        let mut m = Map::new();
        m.insert("a".into(), Value::from(1));
        s.set_section_values("webstuff", Some(&m));
        assert_eq!(s.get("webstuff", "a"), Value::from(1));
        assert!(
            s.all_sections()
                .iter()
                .any(|x| x.key == "webstuff" && x.storage && x.hidden)
        );
        // Keys missing from the map are reset (undeclared ones deleted).
        s.set_section_values("webstuff", Some(&Map::new()));
        assert_eq!(s.all_values("webstuff"), Value::Object(Map::new()));

        s.reset_to_default("main");
        assert_eq!(s.get("main", "alwaysOnTop"), Value::Bool(false));

        // Host commands.
        assert_eq!(
            s.cycle_setting("video.aspect").unwrap(),
            SettingsMessage {
                key: "aspect".into(),
                text: "Zoom".into()
            }
        );
        assert_eq!(s.get("video", "aspect"), Value::from("zoom"));
        assert_eq!(s.cycle_setting("main.alwaysOnTop").unwrap().text, "Enabled");
        assert!(s.cycle_setting("main").is_err());
        assert!(s.cycle_setting("main.userWebClient").is_err());
        assert!(s.set_setting_command("video.aspect stretch").is_err());
        assert_eq!(
            s.set_setting_command("video.aspect \"stretch\"")
                .unwrap()
                .text,
            "stretch"
        );
        assert_eq!(s.get("video", "aspect"), Value::from("stretch"));
        // The cache option list wraps around.
        s.set("video", "cache", Value::from(500));
        assert_eq!(s.cycle_setting("video.cache").unwrap().text, "Tiny (10 MB)");
    }

    #[test]
    fn storage_sections_keep_webclient_data() {
        let dir = test_dir("storage-merge");
        let storage = crate::settings::storage::Storage::load_from_dir(&dir);
        storage.set_json("jellyfin_credentials", Value::from("{}"));
        let s = DesktopSettings::load_from_dir(&dir).unwrap();
        s.set("state", "geometry", Value::from("g"));
        let json = read_json(&dir.join(STORAGE_FILE));
        assert_eq!(json["sections"]["webclient"]["jellyfin_credentials"], "{}");
        assert_eq!(json["sections"]["state"]["geometry"], "g");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reset_and_save_old_configuration_renames_conf() {
        let dir = test_dir("old");
        DesktopSettings::load_from_dir(&dir).unwrap();
        assert!(DesktopSettings::reset_and_save_old_configuration(&dir));
        assert!(dir.join(format!("{CONF_FILE}.old")).exists());
        assert!(!dir.join(CONF_FILE).exists());
        let _ = fs::remove_dir_all(dir);
    }
}
