//! Per-user settings: port of jellyfin-web `scripts/settings/userSettings.js` with server
//! DisplayPreferences sync (X §14, PREF-001…PREF-007).
//!
//! - Every `set` writes the device-local copy `<userId>-<name>` (through [`AppSettings`]).
//! - Unless `enable_on_server` is false, it also writes `CustomPrefs[name]` (string) of the
//!   bound `DisplayPreferencesDto` (`id=usersettings`, `client=emby`) and requests a server save.
//! - `get(name, true)` reads `CustomPrefs` once preferences are loaded, otherwise local.
//!
//! This module is pure: callers fetch `GET /DisplayPreferences/usersettings?userId=&client=emby`
//! and pass the DTO to [`UserSettings::from_dto`] / [`UserSettings::apply_display_preferences`];
//! for saving they listen to [`UserSettings::on_save_requested`], debounce 50 ms (PREF-002),
//! then send [`UserSettings::pending`] (`jellyfin::account` does) with
//! `POST /DisplayPreferences/usersettings?userId=&client=emby`.
//!
//! `UserSettings` can be cloned and sent; clones share state, like the web
//! `currentSettings` singleton. Bind another user with a fresh instance (PREF-005).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use jellyfin_api::models::DisplayPreferencesDto;
use serde_json::{Map, Value};

use super::Shared;
use super::app::{AppSettings, parse_int_js, to_boolean};

/// DisplayPreferences id used for user settings (must stay `usersettings` to roam, PREF-004).
pub const DISPLAY_PREFERENCES_ID: &str = "usersettings";
/// DisplayPreferences client used for user settings (must stay `emby`, PREF-004).
pub const CLIENT_ID: &str = "emby";

/// What the large picture at the top of the home page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HomeBanner {
    /// What can be gone on with, or the newest without such a thing.
    #[default]
    Continue,
    /// The newest film or series.
    Newest,
    Off,
}

/// Home section types (`constants/homeSectionType.ts`).
pub const HOME_SECTION_TYPES: [&str; 10] = [
    "none",
    "smalllibrarytiles",
    "librarybuttons",
    "activerecordings",
    "resume",
    "resumeaudio",
    "latestmedia",
    "nextup",
    "livetv",
    "resumebook",
];
/// Server default home sections `homesection0`…`homesection9` (X-192).
pub const DEFAULT_HOME_SECTIONS: [&str; 10] = [
    "smalllibrarytiles",
    "resume",
    "resumeaudio",
    "resumebook",
    "livetv",
    "nextup",
    "latestmedia",
    "none",
    "none",
    "none",
];

/// Keys allowed in saved sort settings (`allowedSortSettings`).
pub const ALLOWED_SORT_SETTINGS: [&str; 2] = ["SortBy", "SortOrder"];
/// Keys allowed in saved filter settings (`allowedFilterSettings`).
pub const ALLOWED_FILTER_SETTINGS: [&str; 20] = [
    "Filters",
    "HasSubtitles",
    "HasTrailer",
    "HasSpecialFeature",
    "HasThemeSong",
    "HasThemeVideo",
    "Genres",
    "OfficialRatings",
    "Tags",
    "VideoTypes",
    "IsSD",
    "IsHD",
    "Is4K",
    "Is3D",
    "IsFavorite",
    "IsMissing",
    "IsUnaired",
    "ParentIndexNumber",
    "SeriesStatus",
    "Years",
];
/// Still-watching prompt options (`StillWatchingOptions`).
pub const STILL_WATCHING_OPTIONS: [&str; 5] = ["disabled", "short", "default", "long", "veryLong"];
/// Audio normalization options (`selectAudioNormalization`).
pub const AUDIO_NORMALIZATION_OPTIONS: [&str; 3] = ["Off", "TrackGain", "AlbumGain"];
/// Default skip back / skip forward length in ms, both ways (the web client skips 30 s forward;
/// a value the user has saved wins).
pub const DEFAULT_SKIP_MS: i64 = 10_000;
/// "When resuming, go back": seconds.
pub const DEFAULT_RESUME_BACK: u32 = 5;
/// Default key of the subtitle appearance settings.
pub const SUBTITLE_APPEARANCE_KEY: &str = "localplayersubtitleappearance3";

const FILTER_SETTINGS_POSTFIX: &str = "-filter";

/// Guide indicator kinds and their defaults (`components/guide/guide.js`).
pub const GUIDE_INDICATORS: [(&str, bool); 5] = [
    ("hd", false),
    ("live", true),
    ("new", true),
    ("premiere", true),
    ("repeat", false),
];

#[derive(Debug, Default)]
struct Inner {
    user_id: Option<String>,
    server_id: Option<String>,
    display_prefs: Option<DisplayPreferencesDto>,
    /// Set here, and the server does not have it yet.
    unsaved: Unsaved,
}

/// Names of preferences with what they are now; none: taken away.
pub type Unsaved = HashMap<String, Option<String>>;

type NameCb = Arc<dyn Fn(&str) + Send + Sync>;
type SaveCb = Arc<dyn Fn() + Send + Sync>;

/// Per-user settings (`userSettings`).
/// See [`UserSettings::pending`].
#[derive(Clone)]
pub struct PendingSave(Arc<Shared<Inner>>);

impl PendingSave {
    /// What to send, and what of it is new: that is given back if it could not be sent.
    pub fn take(&self) -> Option<(DisplayPreferencesDto, Unsaved)> {
        let mut inner = self.0.lock();
        // Those of the server come first: this would replace them all.
        let all = inner.display_prefs.clone().filter(|_| !inner.unsaved.is_empty())?;
        Some((all, std::mem::take(&mut inner.unsaved)))
    }

    /// It could not be done. What was set meanwhile is newer.
    pub fn put_back(&self, unsaved: Unsaved) {
        let mut inner = self.0.lock();
        for (name, value) in unsaved {
            inner.unsaved.entry(name).or_insert(value);
        }
    }

    pub fn is_waiting(&self) -> bool {
        !self.0.lock().unsaved.is_empty()
    }
}

#[derive(Clone, Default)]
pub struct UserSettings {
    inner: Arc<Shared<Inner>>,
    app: AppSettings,
    change_cbs: Arc<Shared<Vec<NameCb>>>,
    save_cbs: Arc<Shared<Vec<SaveCb>>>,
}

impl fmt::Debug for UserSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.inner.lock();
        f.debug_struct("UserSettings")
            .field("user_id", &inner.user_id)
            .field("server_id", &inner.server_id)
            .field("has_display_prefs", &inner.display_prefs.is_some())
            .field("unsaved", &inner.unsaved.len())
            .finish_non_exhaustive()
    }
}

fn filter_query_settings(query: &Map<String, Value>, allowed: &[&str]) -> Map<String, Value> {
    query
        .iter()
        .filter(|(k, _)| allowed.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn parse_object(text: Option<String>) -> Map<String, Value> {
    match text
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_str::<Value>(&s))
    {
        Some(Ok(Value::Object(m))) => m,
        Some(Err(e)) => {
            log::warn!("invalid JSON in user setting: {e}");
            Map::new()
        }
        _ => Map::new(),
    }
}

fn bool_str(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

impl UserSettings {
    /// Unbound user settings backed by `app` (device-local storage).
    pub fn new(app: AppSettings) -> Self {
        UserSettings {
            app,
            ..Default::default()
        }
    }

    /// User settings bound to `user_id` on `server_id` with the server preferences `dto`, if it
    /// gave them.
    pub fn from_dto(
        app: AppSettings,
        user_id: &str,
        server_id: &str,
        dto: Option<DisplayPreferencesDto>,
    ) -> Self {
        let this = Self::new(app);
        this.set_user_info(Some(user_id), Some(server_id));
        if let Some(dto) = dto {
            this.apply_display_preferences(dto);
        }
        this
    }

    /// The device-local app settings.
    pub fn app(&self) -> &AppSettings {
        &self.app
    }

    /// `setUserInfo(userId, serverId)` (PREF-001): cancels a pending save, binds the user and
    /// drops loaded preferences. Returns true when the caller should now fetch the
    /// DisplayPreferences and pass them to [`Self::apply_display_preferences`].
    pub fn set_user_info(&self, user_id: Option<&str>, server_id: Option<&str>) -> bool {
        let mut inner = self.inner.lock();
        inner.user_id = user_id.filter(|s| !s.is_empty()).map(str::to_owned);
        inner.server_id = server_id.filter(|s| !s.is_empty()).map(str::to_owned);
        inner.display_prefs = None;
        inner.unsaved.clear();
        inner.user_id.is_some() && inner.server_id.is_some()
    }

    /// Install fetched DisplayPreferences (`CustomPrefs` defaults to `{}`), under what is not
    /// saved yet. What another program has changed since the last ones is told as a change.
    /// Ignored when no user/server is bound.
    pub fn apply_display_preferences(&self, mut dto: DisplayPreferencesDto) {
        let mut others = Vec::new();
        {
            let mut inner = self.inner.lock();
            if inner.user_id.is_none() || inner.server_id.is_none() {
                log::warn!("DisplayPreferences received without a bound user; ignored");
                return;
            }
            let custom = dto.custom_prefs.get_or_insert_with(HashMap::new);
            for (name, value) in &inner.unsaved {
                match value {
                    Some(value) => custom.insert(name.clone(), value.clone()),
                    None => custom.remove(name),
                };
            }
            if let Some(before) = &inner.display_prefs {
                let none = HashMap::new();
                let before = before.custom_prefs.as_ref().unwrap_or(&none);
                others.extend(custom.iter().filter(|(name, value)| before.get(*name) != Some(value)).map(|(name, _)| name.clone()));
                others.extend(before.keys().filter(|name| !custom.contains_key(*name)).cloned());
            }
            inner.display_prefs = Some(dto);
        }
        let cbs: Vec<NameCb> = self.change_cbs.lock().clone();
        others.iter().for_each(|name| cbs.iter().for_each(|cb| cb(name)));
    }

    /// Bound user id.
    pub fn user_id(&self) -> Option<String> {
        self.inner.lock().user_id.clone()
    }

    /// Bound server id.
    pub fn server_id(&self) -> Option<String> {
        self.inner.lock().server_id.clone()
    }

    /// True when server preferences are loaded.
    pub fn has_display_preferences(&self) -> bool {
        self.inner.lock().display_prefs.is_some()
    }

    /// The full DisplayPreferences DTO to save (all fields as received, `CustomPrefs` updated).
    pub fn to_dto(&self) -> Option<DisplayPreferencesDto> {
        self.inner.lock().display_prefs.clone()
    }

    /// True when a server save was requested and not yet taken.
    pub fn has_pending_save(&self) -> bool {
        self.pending().is_waiting()
    }

    /// The save to be done, for the one who does it: a listener that held the settings themselves
    /// would keep them for ever.
    pub fn pending(&self) -> PendingSave {
        PendingSave(self.inner.clone())
    }

    /// Called whenever a server-synced value is written; the caller debounces (50 ms) and
    /// then sends [`Self::pending`].
    pub fn on_save_requested(&self, cb: impl Fn() + Send + Sync + 'static) {
        self.save_cbs.lock().push(Arc::new(cb));
    }

    /// `change` event: the setting name, fired when a `set` changes the value (PREF-006).
    pub fn on_change(&self, cb: impl Fn(&str) + Send + Sync + 'static) {
        self.change_cbs.lock().push(Arc::new(cb));
    }

    /// `get(name, enableOnServer)` (PREF-003).
    pub fn get(&self, name: &str, enable_on_server: bool) -> Option<String> {
        let inner = self.inner.lock();
        if enable_on_server
            && let Some(prefs) = &inner.display_prefs {
                return prefs
                    .custom_prefs
                    .as_ref()
                    .and_then(|c| c.get(name))
                    .cloned();
            }
        let user = inner.user_id.clone();
        drop(inner);
        self.app.get(name, user.as_deref())
    }

    /// `set(name, value, enableOnServer)` (PREF-002/PREF-003). `None` removes the value.
    pub fn set(&self, name: &str, value: Option<&str>, enable_on_server: bool) {
        let current = self.get(name, enable_on_server);
        let user = self.user_id();
        self.app.set(name, value, user.as_deref());
        let mut request_save = false;
        {
            let mut guard = self.inner.lock();
            let inner = &mut *guard;
            if enable_on_server && inner.server_id.is_some() {
                if let Some(prefs) = inner.display_prefs.as_mut() {
                    let custom = prefs.custom_prefs.get_or_insert_with(HashMap::new);
                    match value {
                        Some(v) => {
                            custom.insert(name.to_owned(), v.to_owned());
                        }
                        None => {
                            custom.remove(name);
                        }
                    }
                }
                inner.unsaved.insert(name.to_owned(), value.map(str::to_owned));
                request_save = true;
            }
        }
        if request_save {
            let cbs: Vec<SaveCb> = self.save_cbs.lock().clone();
            for cb in &cbs {
                cb();
            }
        }
        if current.as_deref() != value {
            let cbs: Vec<NameCb> = self.change_cbs.lock().clone();
            for cb in &cbs {
                cb(name);
            }
        }
    }

    fn get_bool(&self, name: &str, server: bool, default: bool) -> bool {
        to_boolean(self.get(name, server).as_deref(), default)
    }

    fn set_bool(&self, name: &str, v: bool, server: bool) {
        self.set(name, Some(bool_str(v)), server);
    }

    fn get_int_or(&self, name: &str, server: bool, default: i64) -> i64 {
        // `parseInt(x, 10) || default`: 0 and NaN fall back to the default.
        self.get(name, server)
            .as_deref()
            .and_then(parse_int_js)
            .filter(|&n| n != 0)
            .unwrap_or(default)
    }

    fn get_int_zero_ok(&self, name: &str, default: i64) -> i64 {
        match self.get(name, false).as_deref().and_then(parse_int_js) {
            Some(0) => 0,
            Some(n) => n,
            None => default,
        }
    }

    // ---- local-only settings (X-193) ----

    /// `allowedAudioChannels` (local, default "-1").
    pub fn allowed_audio_channels(&self) -> String {
        self.get("allowedAudioChannels", false)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "-1".into())
    }
    /// Set `allowedAudioChannels`.
    pub fn set_allowed_audio_channels(&self, v: &str) {
        self.set("allowedAudioChannels", Some(v), false);
    }

    /// `preferFmp4HlsContainer` (local). The web default depends on the browser; libmpv plays
    /// fMP4-HLS, so the native default is true.
    pub fn prefer_fmp4_hls_container(&self) -> bool {
        self.get_bool("preferFmp4HlsContainer", false, true)
    }
    /// Set `preferFmp4HlsContainer`.
    pub fn set_prefer_fmp4_hls_container(&self, v: bool) {
        self.set_bool("preferFmp4HlsContainer", v, false);
    }

    /// `limitSegmentLength` (local, default false).
    pub fn limit_segment_length(&self) -> bool {
        self.get_bool("limitSegmentLength", false, false)
    }
    /// Set `limitSegmentLength`.
    pub fn set_limit_segment_length(&self, v: bool) {
        self.set_bool("limitSegmentLength", v, false);
    }

    /// `enableCinemaMode` (local, default true).
    pub fn enable_cinema_mode(&self) -> bool {
        self.get_bool("enableCinemaMode", false, true)
    }
    /// Set `enableCinemaMode`.
    pub fn set_enable_cinema_mode(&self, v: bool) {
        self.set_bool("enableCinemaMode", v, false);
    }

    /// `selectAudioNormalization` (local, default "TrackGain"; Off/TrackGain/AlbumGain).
    pub fn select_audio_normalization(&self) -> String {
        self.get("selectAudioNormalization", false)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "TrackGain".into())
    }
    /// Set `selectAudioNormalization`.
    pub fn set_select_audio_normalization(&self, v: &str) {
        self.set("selectAudioNormalization", Some(v), false);
    }

    /// `enableThemeSongs` (local, default false).
    pub fn enable_theme_songs(&self) -> bool {
        self.get_bool("enableThemeSongs", false, false)
    }
    /// Set `enableThemeSongs`.
    pub fn set_enable_theme_songs(&self, v: bool) {
        self.set_bool("enableThemeSongs", v, false);
    }

    /// `enableThemeVideos` (local, default false).
    pub fn enable_theme_videos(&self) -> bool {
        self.get_bool("enableThemeVideos", false, false)
    }
    /// Set `enableThemeVideos`.
    pub fn set_enable_theme_videos(&self, v: bool) {
        self.set_bool("enableThemeVideos", v, false);
    }

    /// `fastFadein` (local, default true).
    pub fn enable_fast_fadein(&self) -> bool {
        self.get_bool("fastFadein", false, true)
    }
    /// Set `fastFadein`.
    pub fn set_enable_fast_fadein(&self, v: bool) {
        self.set_bool("fastFadein", v, false);
    }

    /// `blurhash` (local, default true).
    pub fn enable_blurhash(&self) -> bool {
        self.get_bool("blurhash", false, true)
    }
    /// Set `blurhash`.
    pub fn set_enable_blurhash(&self, v: bool) {
        self.set_bool("blurhash", v, false);
    }

    /// `hideSpoilers` (local, default false).
    pub fn hide_spoilers(&self) -> bool {
        self.get_bool("hideSpoilers", false, false)
    }
    /// Set `hideSpoilers`.
    pub fn set_hide_spoilers(&self, v: bool) {
        self.set_bool("hideSpoilers", v, false);
    }

    /// `enableBackdrops` (local, default false).
    pub fn enable_backdrops(&self) -> bool {
        self.get_bool("enableBackdrops", false, false)
    }
    /// Set `enableBackdrops`.
    pub fn set_enable_backdrops(&self, v: bool) {
        self.set_bool("enableBackdrops", v, false);
    }

    /// `disableCustomCss` (local, default false).
    pub fn disable_custom_css(&self) -> bool {
        self.get_bool("disableCustomCss", false, false)
    }
    /// Set `disableCustomCss`.
    pub fn set_disable_custom_css(&self, v: bool) {
        self.set_bool("disableCustomCss", v, false);
    }

    /// `customCss` (local).
    pub fn custom_css(&self) -> Option<String> {
        self.get("customCss", false)
    }
    /// Set `customCss`.
    pub fn set_custom_css(&self, v: &str) {
        self.set("customCss", Some(v), false);
    }

    /// `detailsBanner` (local, default true).
    pub fn details_banner(&self) -> bool {
        self.get_bool("detailsBanner", false, true)
    }
    /// Set `detailsBanner`.
    pub fn set_details_banner(&self, v: bool) {
        self.set_bool("detailsBanner", v, false);
    }

    /// `language` (local; display language, none = auto).
    pub fn language(&self) -> Option<String> {
        self.get("language", false)
    }
    /// Set `language`.
    pub fn set_language(&self, v: &str) {
        self.set("language", Some(v), false);
    }

    /// `datetimelocale` (local).
    pub fn date_time_locale(&self) -> Option<String> {
        self.get("datetimelocale", false)
    }
    /// Set `datetimelocale`.
    pub fn set_date_time_locale(&self, v: &str) {
        self.set("datetimelocale", Some(v), false);
    }

    /// `skin` (local).
    pub fn skin(&self) -> Option<String> {
        self.get("skin", false)
    }
    /// Set `skin`.
    pub fn set_skin(&self, v: &str) {
        self.set("skin", Some(v), false);
    }

    /// `appTheme` (local; theme id, unknown/none = default theme).
    pub fn theme(&self) -> Option<String> {
        self.get("appTheme", false)
    }
    /// Set `appTheme`.
    pub fn set_theme(&self, v: &str) {
        self.set("appTheme", Some(v), false);
    }

    /// `screensaver` (local; none set → the caller picks backdrop/logo screensaver).
    pub fn screensaver(&self) -> Option<String> {
        self.get("screensaver", false)
    }
    /// Set `screensaver`.
    pub fn set_screensaver(&self, v: &str) {
        self.set("screensaver", Some(v), false);
    }

    /// `backdropScreensaverInterval` seconds (local, default 5).
    pub fn backdrop_screensaver_interval(&self) -> i64 {
        self.get_int_or("backdropScreensaverInterval", false, 5)
    }
    /// Set `backdropScreensaverInterval`.
    pub fn set_backdrop_screensaver_interval(&self, secs: i64) {
        self.set(
            "backdropScreensaverInterval",
            Some(&secs.to_string()),
            false,
        );
    }

    /// `slideshowInterval` seconds (local, default 5).
    pub fn slideshow_interval(&self) -> i64 {
        self.get_int_or("slideshowInterval", false, 5)
    }
    /// Set `slideshowInterval`.
    pub fn set_slideshow_interval(&self, secs: i64) {
        self.set("slideshowInterval", Some(&secs.to_string()), false);
    }

    /// `screensaverTime` seconds (local, default 180).
    pub fn screensaver_time(&self) -> i64 {
        self.get_int_or("screensaverTime", false, 180)
    }
    /// Set `screensaverTime`.
    pub fn set_screensaver_time(&self, secs: i64) {
        self.set("screensaverTime", Some(&secs.to_string()), false);
    }

    /// `libraryPageSize` (local, default 100; 0 = no paging).
    pub fn library_page_size(&self) -> i64 {
        self.get_int_zero_ok("libraryPageSize", 100)
    }
    /// Set `libraryPageSize`.
    pub fn set_library_page_size(&self, v: i64) {
        self.set("libraryPageSize", Some(&v.to_string()), false);
    }

    /// `maxDaysForNextUp` (local, default 365; 0 allowed).
    pub fn max_days_for_next_up(&self) -> i64 {
        self.get_int_zero_ok("maxDaysForNextUp", 365)
    }
    /// Set `maxDaysForNextUp`.
    pub fn set_max_days_for_next_up(&self, v: i64) {
        self.set("maxDaysForNextUp", Some(&v.to_string()), false);
    }

    /// `enableRewatchingInNextUp` (local, default false).
    pub fn enable_rewatching_in_next_up(&self) -> bool {
        self.get_bool("enableRewatchingInNextUp", false, false)
    }
    /// Set `enableRewatchingInNextUp`.
    pub fn set_enable_rewatching_in_next_up(&self, v: bool) {
        self.set_bool("enableRewatchingInNextUp", v, false);
    }

    /// `soundeffects` (local).
    pub fn sound_effects(&self) -> Option<String> {
        self.get("soundeffects", false)
    }
    /// Set `soundeffects`.
    pub fn set_sound_effects(&self, v: &str) {
        self.set("soundeffects", Some(v), false);
    }

    /// `stillWatchingPrompt` (local, default "disabled").
    pub fn still_watching_prompt(&self) -> String {
        self.get("stillWatchingPrompt", false)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "disabled".into())
    }
    /// Set `stillWatchingPrompt`.
    pub fn set_still_watching_prompt(&self, v: &str) {
        self.set("stillWatchingPrompt", Some(v), false);
    }

    /// Subtitle appearance (local JSON, default `{verticalPosition:-3, aspectMode:"contain"}`
    /// merged with the stored object). `key` defaults to `localplayersubtitleappearance3`.
    pub fn subtitle_appearance_settings(&self, key: Option<&str>) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("verticalPosition".into(), Value::from(-3));
        out.insert("aspectMode".into(), Value::from("contain"));
        out.extend(parse_object(
            self.get(key.unwrap_or(SUBTITLE_APPEARANCE_KEY), false),
        ));
        out
    }
    /// Save subtitle appearance settings (local JSON).
    pub fn set_subtitle_appearance_settings(&self, value: &Map<String, Value>, key: Option<&str>) {
        let json = Value::Object(value.clone()).to_string();
        self.set(key.unwrap_or(SUBTITLE_APPEARANCE_KEY), Some(&json), false);
    }

    /// Comics player settings for a media source (local JSON map, default
    /// `{langDir:"ltr", pagesPerView:1}`).
    pub fn comics_player_settings(&self, media_source_id: &str) -> Map<String, Value> {
        let all = parse_object(self.get("comicsPlayerSettings", false));
        let mut out = Map::new();
        out.insert("langDir".into(), Value::from("ltr"));
        out.insert("pagesPerView".into(), Value::from(1));
        if let Some(Value::Object(m)) = all.get(media_source_id) {
            out.extend(m.clone());
        }
        out
    }
    /// Save comics player settings for a media source.
    pub fn set_comics_player_settings(&self, value: &Map<String, Value>, media_source_id: &str) {
        let mut all = parse_object(self.get("comicsPlayerSettings", false));
        all.insert(media_source_id.to_owned(), Value::Object(value.clone()));
        self.set(
            "comicsPlayerSettings",
            Some(&Value::Object(all).to_string()),
            false,
        );
    }

    // ---- server-synced settings (X-192) ----

    /// `enableNextVideoInfoOverlay` (written to server, read locally; default true).
    pub fn enable_next_video_info_overlay(&self) -> bool {
        self.get_bool("enableNextVideoInfoOverlay", false, true)
    }
    /// Set `enableNextVideoInfoOverlay`.
    pub fn set_enable_next_video_info_overlay(&self, v: bool) {
        self.set_bool("enableNextVideoInfoOverlay", v, true);
    }

    /// `enableVideoRemainingTime` (written to server, read locally; default true).
    pub fn enable_video_remaining_time(&self) -> bool {
        self.get_bool("enableVideoRemainingTime", false, true)
    }
    /// `enableVideoRemainingTime` when the user has chosen it (toggled the time display here or in
    /// the web client on this device), else `None`: the native OSD then shows `elapsed / duration`.
    pub fn video_remaining_time_choice(&self) -> Option<bool> {
        match self.get("enableVideoRemainingTime", false).as_deref() {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        }
    }
    /// Set `enableVideoRemainingTime`.
    pub fn set_enable_video_remaining_time(&self, v: bool) {
        self.set_bool("enableVideoRemainingTime", v, true);
    }

    /// `useEpisodeImagesInNextUpAndResume` (server, default false).
    pub fn use_episode_images_in_next_up_and_resume(&self) -> bool {
        self.get_bool("useEpisodeImagesInNextUpAndResume", true, false)
    }
    /// Set `useEpisodeImagesInNextUpAndResume`.
    pub fn set_use_episode_images_in_next_up_and_resume(&self, v: bool) {
        self.set_bool("useEpisodeImagesInNextUpAndResume", v, true);
    }

    /// `skipBackLength` ms (server, default [`DEFAULT_SKIP_MS`]).
    pub fn skip_back_length(&self) -> i64 {
        self.get_int_or("skipBackLength", true, DEFAULT_SKIP_MS)
    }
    /// Set `skipBackLength`.
    pub fn set_skip_back_length(&self, ms: i64) {
        self.set("skipBackLength", Some(&ms.to_string()), true);
    }

    /// `resumeBack` seconds (local, Kurara's own, default [`DEFAULT_RESUME_BACK`]; 0 = off).
    pub fn resume_back_secs(&self) -> u32 {
        self.get_int_zero_ok("resumeBack", DEFAULT_RESUME_BACK.into()).clamp(0, 600) as u32
    }
    /// Set `resumeBack`.
    pub fn set_resume_back_secs(&self, secs: u32) {
        self.set("resumeBack", Some(&secs.to_string()), false);
    }

    /// `skipForwardLength` ms (server, default [`DEFAULT_SKIP_MS`]; the web client's is 30 s).
    pub fn skip_forward_length(&self) -> i64 {
        self.get_int_or("skipForwardLength", true, DEFAULT_SKIP_MS)
    }
    /// Set `skipForwardLength`.
    pub fn set_skip_forward_length(&self, ms: i64) {
        self.set("skipForwardLength", Some(&ms.to_string()), true);
    }

    /// `dashboardTheme` (server).
    pub fn dashboard_theme(&self) -> Option<String> {
        self.get("dashboardTheme", true)
    }
    /// Set `dashboardTheme`.
    pub fn set_dashboard_theme(&self, v: &str) {
        self.set("dashboardTheme", Some(v), true);
    }

    /// `homesection<index>` (server) with the server default; `folders` maps to
    /// `smalllibrarytiles`.
    pub fn home_section(&self, index: usize) -> String {
        let default = DEFAULT_HOME_SECTIONS.get(index).copied().unwrap_or("");
        let section = self
            .get(&format!("homesection{index}"), true)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.to_owned());
        if section == "folders" {
            DEFAULT_HOME_SECTIONS[0].to_owned()
        } else {
            section
        }
    }
    /// Set `homesection<index>`.
    pub fn set_home_section(&self, index: usize, value: &str) {
        self.set(&format!("homesection{index}"), Some(value), true);
    }
    /// The 10 home sections to show; in TV layout library tiles are prepended when neither
    /// `smalllibrarytiles` nor `librarybuttons` is present.
    pub fn home_sections(&self, tv_layout: bool) -> Vec<String> {
        let sections: Vec<String> = (0..DEFAULT_HOME_SECTIONS.len())
            .map(|i| self.home_section(i))
            .collect();
        if tv_layout
            && !sections
                .iter()
                .any(|s| s == "smalllibrarytiles" || s == "librarybuttons")
        {
            let mut out = vec!["smalllibrarytiles".to_owned()];
            out.extend(sections);
            return out;
        }
        sections
    }

    /// `homeBanner` (server): `continue` (default), `newest` or `off`.
    pub fn home_banner(&self) -> HomeBanner {
        self.get("homeBanner", true).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `homeBanner`.
    pub fn set_home_banner(&self, v: HomeBanner) {
        let v = serde_json::to_value(v).ok();
        self.set("homeBanner", v.as_ref().and_then(|v| v.as_str()), true);
    }

    /// `tvhome` (server).
    pub fn tv_home(&self) -> String {
        self.get("tvhome", true).unwrap_or_default()
    }
    /// Set `tvhome`.
    pub fn set_tv_home(&self, v: &str) {
        self.set("tvhome", Some(v), true);
    }

    /// `landing-<libraryId>` / `landing-livetv`: default tab of a library (server).
    pub fn landing(&self, library_id: &str) -> Option<String> {
        self.get(&format!("landing-{library_id}"), true)
            .filter(|s| !s.is_empty())
    }
    /// Set `landing-<libraryId>`.
    pub fn set_landing(&self, library_id: &str, view: &str) {
        self.set(&format!("landing-{library_id}"), Some(view), true);
    }

    /// `guide-indicator-<kind>` (server). Defaults: hd false, live/new/premiere true, repeat false.
    pub fn guide_indicator(&self, kind: &str) -> bool {
        let default = GUIDE_INDICATORS
            .iter()
            .find(|(k, _)| *k == kind)
            .is_some_and(|(_, d)| *d);
        let v = self.get(&format!("guide-indicator-{kind}"), true);
        if default {
            v.as_deref() != Some("false")
        } else {
            v.as_deref() == Some("true")
        }
    }
    /// Set `guide-indicator-<kind>`.
    pub fn set_guide_indicator(&self, kind: &str, v: bool) {
        self.set_bool(&format!("guide-indicator-{kind}"), v, true);
    }

    /// `guide-colorcodedbackgrounds` (server, default false).
    pub fn guide_color_coded_backgrounds(&self) -> bool {
        self.get("guide-colorcodedbackgrounds", true).as_deref() == Some("true")
    }
    /// Set `guide-colorcodedbackgrounds`.
    pub fn set_guide_color_coded_backgrounds(&self, v: bool) {
        self.set_bool("guide-colorcodedbackgrounds", v, true);
    }

    /// `livetv-favoritechannelsattop` (server, default true).
    pub fn livetv_favorite_channels_at_top(&self) -> bool {
        self.get("livetv-favoritechannelsattop", true).as_deref() != Some("false")
    }
    /// Set `livetv-favoritechannelsattop`.
    pub fn set_livetv_favorite_channels_at_top(&self, v: bool) {
        self.set_bool("livetv-favoritechannelsattop", v, true);
    }

    /// `livetv-channelorder` (server, default "Number"; e.g. "DatePlayed").
    pub fn livetv_channel_order(&self) -> String {
        self.get("livetv-channelorder", true)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Number".into())
    }
    /// Set `livetv-channelorder`.
    pub fn set_livetv_channel_order(&self, v: &str) {
        self.set("livetv-channelorder", Some(v), true);
    }

    /// `subtitleeditor-language` (server): last subtitle search language.
    pub fn subtitle_editor_language(&self) -> Option<String> {
        self.get("subtitleeditor-language", true)
            .filter(|s| !s.is_empty())
    }
    /// Set `subtitleeditor-language`.
    pub fn set_subtitle_editor_language(&self, v: &str) {
        self.set("subtitleeditor-language", Some(v), true);
    }

    /// `playlisteditor-lastplaylistid` (server): preselected playlist in "Add to playlist".
    pub fn playlist_editor_last_playlist_id(&self) -> Option<String> {
        self.get("playlisteditor-lastplaylistid", true)
            .filter(|s| !s.is_empty())
    }
    /// Set `playlisteditor-lastplaylistid`.
    pub fn set_playlist_editor_last_playlist_id(&self, v: &str) {
        self.set("playlisteditor-lastplaylistid", Some(v), true);
    }

    /// `loadQuerySettings(key, query)`: sort settings `<key>` (server, SortBy/SortOrder only)
    /// and filters `<key>-filter` (local, allowed filter keys only) merged over `query`.
    pub fn load_query_settings(
        &self,
        key: &str,
        mut query: Map<String, Value>,
    ) -> Map<String, Value> {
        let sort = parse_object(self.get(key, true));
        let filter = parse_object(self.get(&format!("{key}{FILTER_SETTINGS_POSTFIX}"), false));
        query.extend(filter_query_settings(&sort, &ALLOWED_SORT_SETTINGS));
        query.extend(filter_query_settings(&filter, &ALLOWED_FILTER_SETTINGS));
        query
    }

    /// `saveQuerySettings(key, query)`.
    pub fn save_query_settings(&self, key: &str, query: &Map<String, Value>) {
        let sort = Value::Object(filter_query_settings(query, &ALLOWED_SORT_SETTINGS)).to_string();
        let filter =
            Value::Object(filter_query_settings(query, &ALLOWED_FILTER_SETTINGS)).to_string();
        self.set(key, Some(&sort), true);
        self.set(
            &format!("{key}{FILTER_SETTINGS_POSTFIX}"),
            Some(&filter),
            false,
        );
    }

    /// `getSavedView(key)`: `<key>-_view` (server).
    pub fn saved_view(&self, key: &str) -> Option<String> {
        self.get(&format!("{key}-_view"), true)
    }
    /// `saveViewSetting(key, value)`.
    pub fn save_view_setting(&self, key: &str, value: &str) {
        self.set(&format!("{key}-_view"), Some(value), true);
    }

    /// `getFilter(key)` (server).
    pub fn get_filter(&self, key: &str) -> Option<String> {
        self.get(key, true)
    }
    /// `setFilter(key, value)` (server).
    pub fn set_filter(&self, key: &str, value: &str) {
        self.set(key, Some(value), true);
    }

    /// `getSortValuesLegacy(key, defaultSortBy)` → (sortBy, "Ascending"|"Descending").
    pub fn sort_values_legacy(&self, key: &str, default_sort_by: &str) -> (String, String) {
        let sort_by = self
            .get_filter(&format!("{key}-sortby"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_sort_by.to_owned());
        let order = if self.get_filter(&format!("{key}-sortorder")).as_deref() == Some("Descending")
        {
            "Descending"
        } else {
            "Ascending"
        };
        (sort_by, order.to_owned())
    }
}

/// The skip back / skip forward lengths in ms (at least 1 s; the defaults while signed out).
pub fn skip_lengths(us: Option<&UserSettings>) -> (i64, i64) {
    let of = |ms: Option<i64>| ms.unwrap_or(DEFAULT_SKIP_MS).max(1000);
    (of(us.map(|u| u.skip_back_length())), of(us.map(|u| u.skip_forward_length())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::storage::Storage;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// Listeners are told after the change, with nothing locked.
    #[test]
    fn a_listener_may_read_and_change_the_settings() {
        let us = UserSettings::new(AppSettings::new(Storage::in_memory()));
        us.set_user_info(Some("u"), Some("s"));
        us.apply_display_preferences(dto(&[]));
        let (seen, us2) = (Arc::new(Shared::new(Vec::new())), us.clone());
        let seen2 = seen.clone();
        us.on_change(move |name| {
            seen2.lock().push(us2.get(name, true));
            if name == "theme" {
                us2.set("other", Some("1"), true);
            }
        });
        let us3 = us.clone();
        us.on_save_requested(move || assert!(us3.has_pending_save()));
        us.set("theme", Some("dark"), true);
        assert_eq!(*seen.lock(), [Some("dark".to_owned()), Some("1".to_owned())]);
    }

    fn dto(prefs: &[(&str, &str)]) -> DisplayPreferencesDto {
        DisplayPreferencesDto {
            id: Some("3ce5b65d-e116-d731-65d1-efc4a30ec35c".into()),
            sort_by: Some("SortName".into()),
            remember_indexing: Some(false),
            primary_image_height: Some(250),
            client: Some(CLIENT_ID.into()),
            custom_prefs: Some(
                prefs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn display_prefs_merge() {
        let storage = Storage::in_memory();
        storage.set_string("u1-skipBackLength", "5000"); // stale local copy
        storage.set_string("u1-enableThemeSongs", "true"); // local-only
        let app = AppSettings::new(storage.clone());

        // Before the server prefs are loaded every read is local (PREF-001).
        let us = UserSettings::new(app.clone());
        assert!(us.set_user_info(Some("u1"), Some("s1")));
        assert_eq!(us.skip_back_length(), 5000);
        us.set_skip_back_length(7000);
        assert_eq!(
            us.pending().take().map(|(all, _)| all),
            None,
            "nothing to save without prefs"
        );

        let us = UserSettings::from_dto(
            app,
            "u1",
            "s1",
            Some(dto(&[
                ("skipBackLength", "15000"),
                ("homesection0", "folders"),
                ("chromecastVersion", "stable"),
            ])),
        );
        // Server-synced values come from CustomPrefs, local-only ones from storage.
        assert_eq!(us.skip_back_length(), 15000);
        assert!(us.enable_theme_songs());
        assert_eq!(us.home_section(0), "smalllibrarytiles");
        assert_eq!(us.home_section(1), "resume");
        assert_eq!(us.skip_forward_length(), 10000);

        let changes = Arc::new(Shared::new(Vec::<String>::new()));
        let c2 = changes.clone();
        us.on_change(move |n| c2.lock().push(n.to_owned()));
        let saves = Arc::new(AtomicUsize::new(0));
        let s2 = saves.clone();
        us.on_save_requested(move || { s2.fetch_add(1, SeqCst); });

        us.set_skip_forward_length(45000);
        assert_eq!(skip_lengths(Some(&us)), (15_000, 45_000), "saved values win");
        assert_eq!(
            storage.get_string("u1-skipForwardLength").as_deref(),
            Some("45000")
        );
        us.set_enable_theme_videos(true); // local only: no server save
        assert_eq!(saves.load(SeqCst), 1);
        assert_eq!(
            *changes.lock(),
            ["skipForwardLength", "enableThemeVideos"]
        );

        let out = us.pending().take().map(|(all, _)| all).expect("pending save");
        let prefs = out.custom_prefs.as_ref().unwrap();
        assert_eq!(prefs["skipForwardLength"], "45000");
        assert_eq!(
            prefs["chromecastVersion"], "stable",
            "unknown keys from other clients survive"
        );
        assert!(!prefs.contains_key("enableThemeVideos"));
        assert_eq!(out.sort_by.as_deref(), Some("SortName"));
        assert_eq!(out.primary_image_height, Some(250));
        assert_eq!(out.client.as_deref(), Some("emby"));
        assert_eq!(us.pending().take().map(|(all, _)| all), None);

        // Query settings: sort on the server, filters locally.
        let mut q = Map::new();
        q.insert("SortBy".into(), Value::from("DateCreated"));
        q.insert("SortOrder".into(), Value::from("Descending"));
        q.insert("IsFavorite".into(), Value::from(true));
        q.insert("StartIndex".into(), Value::from(0));
        us.save_query_settings("movies", &q);
        assert!(us.to_dto().unwrap().custom_prefs.unwrap()["movies"].contains("DateCreated"));
        assert!(
            storage
                .get_string("u1-movies-filter")
                .unwrap()
                .contains("IsFavorite")
        );
        let loaded = us.load_query_settings("movies", Map::new());
        assert_eq!(loaded["SortOrder"], "Descending");
        assert_eq!(loaded["IsFavorite"], true);
        assert!(!loaded.contains_key("StartIndex"));

        // Rebinding cancels the pending save and drops the prefs.
        us.set_tv_home("x");
        assert!(us.has_pending_save());
        us.set_user_info(None, Some("s1"));
        assert!(!us.has_pending_save());
        assert!(!us.has_display_preferences());

        // Missing CustomPrefs are treated as {}.
        let us = UserSettings::from_dto(
            AppSettings::default(),
            "u2",
            "s1",
            Some(DisplayPreferencesDto::default()),
        );
        assert_eq!(us.to_dto().unwrap().custom_prefs, Some(HashMap::new()));
    }

    #[test]
    fn default_values_match_web() {
        let us = UserSettings::from_dto(
            AppSettings::default(),
            "u",
            "s",
            Some(DisplayPreferencesDto::default()),
        );
        // local-only (X-193)
        assert_eq!(us.allowed_audio_channels(), "-1");
        assert!(us.prefer_fmp4_hls_container());
        assert!(!us.limit_segment_length());
        assert!(us.enable_cinema_mode());
        assert_eq!(us.select_audio_normalization(), "TrackGain");
        assert!(!us.enable_theme_songs());
        assert!(!us.enable_theme_videos());
        assert!(us.enable_fast_fadein());
        assert!(us.enable_blurhash());
        assert!(!us.enable_backdrops());
        assert!(!us.disable_custom_css());
        assert_eq!(us.custom_css(), None);
        assert!(us.details_banner());
        assert_eq!(us.language(), None);
        assert_eq!(us.date_time_locale(), None);
        assert_eq!(us.theme(), None);
        assert_eq!(us.screensaver(), None);
        assert_eq!(us.backdrop_screensaver_interval(), 5);
        assert_eq!(us.slideshow_interval(), 5);
        assert_eq!(us.screensaver_time(), 180);
        assert_eq!(us.library_page_size(), 100);
        assert_eq!(us.max_days_for_next_up(), 365);
        assert!(!us.enable_rewatching_in_next_up());
        assert_eq!(us.still_watching_prompt(), "disabled");
        let sub = us.subtitle_appearance_settings(None);
        assert_eq!(sub["verticalPosition"], -3);
        assert_eq!(sub["aspectMode"], "contain");
        let comics = us.comics_player_settings("ms1");
        assert_eq!(comics["langDir"], "ltr");
        assert_eq!(comics["pagesPerView"], 1);
        // server-synced (X-192)
        assert!(us.enable_next_video_info_overlay());
        assert!(us.enable_video_remaining_time());
        assert_eq!(us.video_remaining_time_choice(), None);
        assert!(!us.use_episode_images_in_next_up_and_resume());
        assert_eq!(us.skip_back_length(), 10000);
        assert_eq!(us.skip_forward_length(), 10000);
        assert_eq!(skip_lengths(Some(&us)), (10_000, 10_000));
        assert_eq!(skip_lengths(None), (10_000, 10_000), "signed out");
        assert_eq!(us.dashboard_theme(), None);
        assert_eq!(us.home_sections(false), DEFAULT_HOME_SECTIONS);
        assert_eq!(us.tv_home(), "");
        assert_eq!(us.livetv_channel_order(), "Number");
        assert!(us.livetv_favorite_channels_at_top());
        assert!(!us.guide_color_coded_backgrounds());
        assert!(!us.guide_indicator("hd"));
        assert!(us.guide_indicator("live"));
        assert!(us.guide_indicator("new"));
        assert!(us.guide_indicator("premiere"));
        assert!(!us.guide_indicator("repeat"));
        assert_eq!(
            us.sort_values_legacy("photos", "SortName"),
            ("SortName".into(), "Ascending".into())
        );

        // 0 is a valid page size / next-up window; other numbers use `|| default`.
        us.set_library_page_size(0);
        us.set_max_days_for_next_up(0);
        us.set_screensaver_time(0);
        assert_eq!(us.library_page_size(), 0);
        assert_eq!(us.max_days_for_next_up(), 0);
        assert_eq!(us.screensaver_time(), 180);

        // TV layout prepends library tiles when no library section is configured.
        for i in 0..10 {
            us.set_home_section(i, "none");
        }
        let tv = us.home_sections(true);
        assert_eq!(tv.len(), 11);
        assert_eq!(tv[0], "smalllibrarytiles");
        // Booleans are stored as "true"/"false" strings (PREF-004).
        us.set_enable_video_remaining_time(false);
        assert_eq!(
            us.to_dto().unwrap().custom_prefs.unwrap()["enableVideoRemainingTime"],
            "false"
        );
        assert!(!us.enable_video_remaining_time());
        assert_eq!(us.video_remaining_time_choice(), Some(false));
        us.set_enable_video_remaining_time(true);
        assert_eq!(us.video_remaining_time_choice(), Some(true));
    }
}
