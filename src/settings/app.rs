//! Device-local app settings: port of jellyfin-web `scripts/settings/appSettings.js`
//! (X-190 tier 1, X-194).
//!
//! Values are strings in [`Storage`] (the localStorage replacement). Keys are global, or
//! `<userId>-<name>` when user-scoped. Every `set` fires a `change` event when the value
//! differs (PREF-006).

use std::fmt;
use std::sync::Arc;

use super::storage::Storage;
use crate::dictionaries::Selection;
use super::{Shared, ColorStyle, ThemeChoice};

/// How the controls over a video look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerControls {
    /// Those of Android's Material 3 player.
    #[default]
    Material,
    /// Few and small ones.
    Minimal,
}

/// What a right click on a video does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayerRightClick {
    #[default]
    Nothing,
    /// Opens the menu of the gear at the pointer.
    Menu,
    PlayPause,
}

/// What the mouse wheel does over a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayerWheel {
    #[default]
    Volume,
    /// A notch up skips on and one down back, as far as the arrow keys do.
    Skip,
    Nothing,
}

/// What leaving the player does with a video that plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerLeaving {
    #[default]
    Stop,
    /// It goes on in the small player.
    Small,
}

/// How large the controls over a video are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerControlsSize {
    #[default]
    Normal,
    Large,
    Largest,
}

impl PlayerControlsSize {
    /// So many times the normal size.
    pub fn factor(self) -> f32 {
        match self {
            PlayerControlsSize::Normal => 1.0,
            PlayerControlsSize::Large => 1.25,
            PlayerControlsSize::Largest => 1.5,
        }
    }
}

/// The colours that the program can be in: the name that is kept, and the one colour that all others
/// are made from. The first one is the usual one.
pub const PALETTES: [(&str, u32); 8] = [
    ("Purple", 0x6750A4),
    ("Blue", 0x0B57D0),
    ("Teal", 0x006A6A),
    ("Green", 0x386A20),
    ("Yellow", 0x7C5800),
    ("Orange", 0x9C4323),
    ("Red", 0xB3261E),
    ("Pink", 0x984061),
];

/// How large the pictures of cards are, in lists and in rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PictureSize {
    Small,
    #[default]
    Normal,
    Large,
    VeryLarge,
}

impl PictureSize {
    /// A length of a card in this size, in whole pixels. `normal`: how long it is otherwise.
    pub fn of(self, normal: f32) -> f32 {
        let factor = match self {
            PictureSize::Small => 0.8,
            PictureSize::Normal => 1.0,
            PictureSize::Large => 1.25,
            PictureSize::VeryLarge => 1.5,
        };
        (normal * factor).round()
    }
}

/// The controls over a video can go after so many seconds.
pub const CONTROLS_STAY: [u64; 4] = [2, 3, 5, 10];

/// Up Next can come so many seconds before the end.
pub const UP_NEXT_LEADS: [u64; 4] = [15, 30, 60, 90];

/// The button that skips a segment can stay for so many seconds.
pub const SKIP_SHOWN: [u64; 3] = [5, 8, 15];

/// So many megabytes pictures of the server can take on the disk; 0: none are kept.
pub const PICTURE_STORES: [u64; 6] = [256, 512, 1024, 2048, 4096, 0];

/// JS `parseInt(value, 10)`: optional leading whitespace and sign, then leading digits.
pub fn parse_int_js(value: &str) -> Option<i64> {
    let s = value.trim_start();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let n: i64 = digits[..end].parse().ok()?;
    Some(if neg { -n } else { n })
}

/// jellyfin-web `toBoolean(value, default)`: only `"true"`/`"false"` count.
pub fn to_boolean(value: Option<&str>, default: bool) -> bool {
    match value {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

type ChangeCb = Arc<dyn Fn(&str) + Send + Sync>;

/// Device-local settings (`appSettings`). Cheap to clone; clones share storage and listeners.
#[derive(Clone, Default)]
pub struct AppSettings {
    storage: Storage,
    change_cbs: Arc<Shared<Vec<ChangeCb>>>,
}

impl fmt::Debug for AppSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppSettings")
            .field("storage", &self.storage)
            .finish_non_exhaustive()
    }
}

impl AppSettings {
    /// App settings stored in `storage`.
    pub fn new(storage: Storage) -> Self {
        AppSettings {
            storage,
            change_cbs: Arc::default(),
        }
    }

    /// The backing store.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    fn key(name: &str, user_id: Option<&str>) -> String {
        match user_id {
            Some(u) if !u.is_empty() => format!("{u}-{name}"),
            _ => name.to_owned(),
        }
    }

    /// `get(name, userId)`.
    pub fn get(&self, name: &str, user_id: Option<&str>) -> Option<String> {
        self.storage.get_string(&Self::key(name, user_id))
    }

    /// `set(name, value, userId)`; `None` removes the key. Fires `change` if the value differs.
    pub fn set(&self, name: &str, value: Option<&str>, user_id: Option<&str>) {
        let current = self.get(name, user_id);
        let key = Self::key(name, user_id);
        match value {
            Some(v) => self.storage.set_string(&key, v),
            None => self.storage.remove(&key),
        }
        if current.as_deref() != value {
            self.emit(name);
        }
    }

    /// Register a `change` listener; receives the setting name (without user prefix).
    pub fn on_change(&self, cb: impl Fn(&str) + Send + Sync + 'static) {
        self.change_cbs.lock().push(Arc::new(cb));
    }

    fn emit(&self, name: &str) {
        let cbs: Vec<ChangeCb> = self.change_cbs.lock().clone();
        for cb in &cbs {
            cb(name);
        }
    }

    fn get_bool(&self, name: &str, default: bool) -> bool {
        to_boolean(self.get(name, None).as_deref(), default)
    }

    fn set_bool(&self, name: &str, v: bool) {
        self.set(name, Some(if v { "true" } else { "false" }), None);
    }

    /// `essefin-theme`: `system` (default), `light`, `dark` or `black`.
    pub fn theme(&self) -> ThemeChoice {
        self.get("essefin-theme", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-theme`.
    pub fn set_theme(&self, v: ThemeChoice) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-theme", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-player-controls`: `material` (default) or `minimal`.
    pub fn player_controls(&self) -> PlayerControls {
        self.get("essefin-player-controls", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-player-controls`.
    pub fn set_player_controls(&self, v: PlayerControls) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-player-controls", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-player-controls-stay`: one of [`CONTROLS_STAY`] (default 3).
    pub fn player_controls_stay_secs(&self) -> u64 {
        self.get("essefin-player-controls-stay", None).and_then(|v| v.parse().ok()).filter(|v| CONTROLS_STAY.contains(v)).unwrap_or(3)
    }
    /// Set `essefin-player-controls-stay`.
    pub fn set_player_controls_stay_secs(&self, v: u64) {
        self.set("essefin-player-controls-stay", Some(&v.to_string()), None);
    }

    /// `essefin-player-right-click`: `nothing` (default), `menu` or `play-pause`.
    pub fn player_right_click(&self) -> PlayerRightClick {
        self.get("essefin-player-right-click", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-player-right-click`.
    pub fn set_player_right_click(&self, v: PlayerRightClick) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-player-right-click", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-player-wheel`: `volume` (default), `skip` or `nothing`.
    pub fn player_wheel(&self) -> PlayerWheel {
        self.get("essefin-player-wheel", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-player-wheel`.
    pub fn set_player_wheel(&self, v: PlayerWheel) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-player-wheel", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-player-leaving`: `stop` (default) or `small`.
    pub fn player_leaving(&self) -> PlayerLeaving {
        self.get("essefin-player-leaving", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-player-leaving`.
    pub fn set_player_leaving(&self, v: PlayerLeaving) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-player-leaving", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-player-controls-size`: `normal` (default), `large` or `largest`.
    pub fn player_controls_size(&self) -> PlayerControlsSize {
        self.get("essefin-player-controls-size", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-player-controls-size`.
    pub fn set_player_controls_size(&self, v: PlayerControlsSize) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-player-controls-size", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-up-next-lead`: `auto` (default, none here) or one of [`UP_NEXT_LEADS`].
    pub fn up_next_lead_secs(&self) -> Option<u64> {
        self.get("essefin-up-next-lead", None).and_then(|v| v.parse().ok()).filter(|v| UP_NEXT_LEADS.contains(v))
    }
    /// Set `essefin-up-next-lead`.
    pub fn set_up_next_lead_secs(&self, v: Option<u64>) {
        self.set("essefin-up-next-lead", Some(&v.map_or_else(|| "auto".to_owned(), |v| v.to_string())), None);
    }

    /// `essefin-skip-shown`: one of [`SKIP_SHOWN`] (default 8), or `segment` for as long as that
    /// lasts (none here).
    pub fn skip_shown_secs(&self) -> Option<u64> {
        match self.get("essefin-skip-shown", None) {
            Some(v) if v == "segment" => None,
            v => Some(v.and_then(|v| v.parse().ok()).filter(|v| SKIP_SHOWN.contains(v)).unwrap_or(8)),
        }
    }
    /// Set `essefin-skip-shown`.
    pub fn set_skip_shown_secs(&self, v: Option<u64>) {
        self.set("essefin-skip-shown", Some(&v.map_or_else(|| "segment".to_owned(), |v| v.to_string())), None);
    }

    /// `essefin-picture-store`: one of [`PICTURE_STORES`] (default 1024).
    pub fn picture_store_mb(&self) -> u64 {
        self.get("essefin-picture-store", None).and_then(|v| v.parse().ok()).filter(|v| PICTURE_STORES.contains(v)).unwrap_or(1024)
    }
    /// Set `essefin-picture-store`.
    pub fn set_picture_store_mb(&self, v: u64) {
        self.set("essefin-picture-store", Some(&v.to_string()), None);
    }

    /// `essefin-color-style`: `mono` (default), `faithful`, `tonal`, `vibrant` or `expressive`.
    pub fn color_style(&self) -> ColorStyle {
        self.get("essefin-color-style", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or(ColorStyle::Mono)
    }
    /// Set `essefin-color-style`.
    pub fn set_color_style(&self, v: ColorStyle) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-color-style", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-palette`: a name of [`PALETTES`] and its colour.
    pub fn palette(&self) -> (&'static str, u32) {
        let name = self.get("essefin-palette", None);
        PALETTES.into_iter().find(|(n, _)| name.as_deref() == Some(n)).unwrap_or(PALETTES[0])
    }
    /// Set `essefin-palette`.
    pub fn set_palette(&self, name: &str) {
        self.set("essefin-palette", Some(name), None);
    }

    /// `essefin-picture-colours` (default true): a page with a large picture has the colour of that
    /// instead.
    pub fn picture_colours(&self) -> bool {
        self.get_bool("essefin-picture-colours", true)
    }
    /// Set `essefin-picture-colours`.
    pub fn set_picture_colours(&self, v: bool) {
        self.set_bool("essefin-picture-colours", v);
    }

    /// `essefin-picture-size`: `small`, `normal` (default), `large` or `very-large`.
    pub fn picture_size(&self) -> PictureSize {
        self.get("essefin-picture-size", None).and_then(|v| serde_json::from_value(v.into()).ok()).unwrap_or_default()
    }
    /// Set `essefin-picture-size`.
    pub fn set_picture_size(&self, v: PictureSize) {
        let v = serde_json::to_value(v).ok();
        self.set("essefin-picture-size", v.as_ref().and_then(|v| v.as_str()), None);
    }

    /// `essefin-wide-home` (default false): the home page takes the whole width of the window.
    pub fn wide_home(&self) -> bool {
        self.get_bool("essefin-wide-home", false)
    }
    /// Set `essefin-wide-home`.
    pub fn set_wide_home(&self, v: bool) {
        self.set_bool("essefin-wide-home", v);
    }

    /// `essefin-welcomed`: the questions of the first start were answered (default false).
    pub fn welcomed(&self) -> bool {
        self.get_bool("essefin-welcomed", false)
    }
    /// Set `essefin-welcomed`.
    pub fn set_welcomed(&self, v: bool) {
        self.set_bool("essefin-welcomed", v);
    }

    /// `essefin-group-rejoin`: back into the group after a lost connection (default true).
    pub fn group_rejoins(&self) -> bool {
        self.get_bool("essefin-group-rejoin", true)
    }
    /// Set `essefin-group-rejoin`.
    pub fn set_group_rejoins(&self, v: bool) {
        self.set_bool("essefin-group-rejoin", v);
    }

    /// `essefin-group-signs`: what a group does shows over the video, and who comes and goes
    /// (default true).
    pub fn group_signs(&self) -> bool {
        self.get_bool("essefin-group-signs", true)
    }
    /// Set `essefin-group-signs`.
    pub fn set_group_signs(&self, v: bool) {
        self.set_bool("essefin-group-signs", v);
    }

    /// `essefin-dictionaries`: those for Japanese (default none).
    pub fn dictionaries(&self) -> Selection {
        self.get("essefin-dictionaries", None).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
    }
    /// Set `essefin-dictionaries`.
    pub fn set_dictionaries(&self, v: &Selection) {
        self.set("essefin-dictionaries", serde_json::to_string(v).ok().as_deref(), None);
    }

    /// `enableAutoLogin` (default true).
    pub fn enable_auto_login(&self) -> bool {
        self.get_bool("enableAutoLogin", true)
    }
    /// Set `enableAutoLogin`.
    pub fn set_enable_auto_login(&self, v: bool) {
        self.set_bool("enableAutoLogin", v);
    }

    /// `enableGamepad` (default false).
    pub fn enable_gamepad(&self) -> bool {
        self.get_bool("enableGamepad", false)
    }
    /// Set `enableGamepad`.
    pub fn set_enable_gamepad(&self, v: bool) {
        self.set_bool("enableGamepad", v);
    }

    /// `enableSmoothScroll` (default false; true only on Tizen in the web client).
    pub fn enable_smooth_scroll(&self) -> bool {
        self.get_bool("enableSmoothScroll", false)
    }
    /// Set `enableSmoothScroll`.
    pub fn set_enable_smooth_scroll(&self, v: bool) {
        self.set_bool("enableSmoothScroll", v);
    }

    /// `enableSystemExternalPlayers` (default false).
    pub fn enable_system_external_players(&self) -> bool {
        self.get_bool("enableSystemExternalPlayers", false)
    }
    /// Set `enableSystemExternalPlayers`.
    pub fn set_enable_system_external_players(&self, v: bool) {
        self.set_bool("enableSystemExternalPlayers", v);
    }

    fn bitrate_key(prefix: &str, in_network: bool, media_type: &str) -> String {
        format!("{prefix}-{media_type}-{in_network}")
    }

    /// `enableautobitratebitrate-<mediaType>-<inNetwork>` (default true; in-network Audio is
    /// always true).
    pub fn enable_automatic_bitrate_detection(&self, in_network: bool, media_type: &str) -> bool {
        if in_network && media_type == "Audio" {
            return true;
        }
        let key = Self::bitrate_key("enableautobitratebitrate", in_network, media_type);
        to_boolean(self.get(&key, None).as_deref(), true)
    }
    /// Set automatic bitrate detection (forced true for in-network Audio).
    pub fn set_enable_automatic_bitrate_detection(
        &self,
        in_network: bool,
        media_type: &str,
        v: bool,
    ) {
        let v = v || (in_network && media_type == "Audio");
        let key = Self::bitrate_key("enableautobitratebitrate", in_network, media_type);
        self.set_bool(&key, v);
    }

    /// `maxbitrate-<mediaType>-<inNetwork>` (default 1.5 Mbps; in-network Audio is 150 Mbps).
    pub fn max_streaming_bitrate(&self, in_network: bool, media_type: &str) -> i64 {
        if in_network && media_type == "Audio" {
            return 150_000_000;
        }
        let key = Self::bitrate_key("maxbitrate", in_network, media_type);
        self.get(&key, None)
            .as_deref()
            .and_then(parse_int_js)
            .filter(|&n| n != 0)
            .unwrap_or(1_500_000)
    }
    /// Set the max streaming bitrate (ignored for in-network Audio).
    pub fn set_max_streaming_bitrate(&self, in_network: bool, media_type: &str, bps: i64) {
        if in_network && media_type == "Audio" {
            return;
        }
        let key = Self::bitrate_key("maxbitrate", in_network, media_type);
        self.set(&key, Some(&bps.to_string()), None);
    }

    /// `maxStaticMusicBitrate` (default 320000).
    pub fn max_static_music_bitrate(&self) -> i64 {
        self.get("maxStaticMusicBitrate", None)
            .as_deref()
            .and_then(parse_int_js)
            .filter(|&n| n != 0)
            .unwrap_or(320_000)
    }
    /// Set `maxStaticMusicBitrate`.
    pub fn set_max_static_music_bitrate(&self, bps: i64) {
        self.set("maxStaticMusicBitrate", Some(&bps.to_string()), None);
    }

    /// `chromecastBitrate1` (no default).
    pub fn max_chromecast_bitrate(&self) -> Option<i64> {
        self.get("chromecastBitrate1", None)
            .filter(|s| !s.is_empty())
            .as_deref()
            .and_then(parse_int_js)
    }
    /// Set `chromecastBitrate1`.
    pub fn set_max_chromecast_bitrate(&self, bps: Option<i64>) {
        self.set(
            "chromecastBitrate1",
            bps.map(|b| b.to_string()).as_deref(),
            None,
        );
    }

    /// `maxVideoWidth` (default 0 = unlimited).
    pub fn max_video_width(&self) -> i64 {
        self.get("maxVideoWidth", None)
            .as_deref()
            .and_then(parse_int_js)
            .unwrap_or(0)
    }
    /// Set `maxVideoWidth`.
    pub fn set_max_video_width(&self, v: i64) {
        self.set("maxVideoWidth", Some(&v.to_string()), None);
    }

    /// `limitSupportedVideoResolution` (default false).
    pub fn limit_supported_video_resolution(&self) -> bool {
        self.get_bool("limitSupportedVideoResolution", false)
    }
    /// Set `limitSupportedVideoResolution`.
    pub fn set_limit_supported_video_resolution(&self, v: bool) {
        self.set_bool("limitSupportedVideoResolution", v);
    }

    /// `preferredTranscodeVideoCodec` (default '').
    pub fn preferred_transcode_video_codec(&self) -> String {
        self.get("preferredTranscodeVideoCodec", None)
            .unwrap_or_default()
    }
    /// Set `preferredTranscodeVideoCodec`.
    pub fn set_preferred_transcode_video_codec(&self, v: &str) {
        self.set("preferredTranscodeVideoCodec", Some(v), None);
    }

    /// `preferredTranscodeVideoAudioCodec` (default '').
    pub fn preferred_transcode_video_audio_codec(&self) -> String {
        self.get("preferredTranscodeVideoAudioCodec", None)
            .unwrap_or_default()
    }
    /// Set `preferredTranscodeVideoAudioCodec`.
    pub fn set_preferred_transcode_video_audio_codec(&self, v: &str) {
        self.set("preferredTranscodeVideoAudioCodec", Some(v), None);
    }

    /// `alwaysBurnInSubtitleWhenTranscoding` (default false).
    pub fn always_burn_in_subtitle_when_transcoding(&self) -> bool {
        self.get_bool("alwaysBurnInSubtitleWhenTranscoding", false)
    }
    /// Set `alwaysBurnInSubtitleWhenTranscoding`.
    pub fn set_always_burn_in_subtitle_when_transcoding(&self, v: bool) {
        self.set_bool("alwaysBurnInSubtitleWhenTranscoding", v);
    }

    /// `enableDts` (default false).
    pub fn enable_dts(&self) -> bool {
        self.get_bool("enableDts", false)
    }
    /// Set `enableDts`.
    pub fn set_enable_dts(&self, v: bool) {
        self.set_bool("enableDts", v);
    }

    /// `enableTrueHd` (default false).
    pub fn enable_true_hd(&self) -> bool {
        self.get_bool("enableTrueHd", false)
    }
    /// Set `enableTrueHd`.
    pub fn set_enable_true_hd(&self, v: bool) {
        self.set_bool("enableTrueHd", v);
    }

    /// `enableHi10p` (default false).
    pub fn enable_hi10p(&self) -> bool {
        self.get_bool("enableHi10p", false)
    }
    /// Set `enableHi10p`.
    pub fn set_enable_hi10p(&self, v: bool) {
        self.set_bool("enableHi10p", v);
    }

    /// `disableVbrAudio` (default false).
    pub fn disable_vbr_audio(&self) -> bool {
        self.get_bool("disableVbrAudio", false)
    }
    /// Set `disableVbrAudio`.
    pub fn set_disable_vbr_audio(&self, v: bool) {
        self.set_bool("disableVbrAudio", v);
    }

    /// `alwaysRemuxFlac` (default false).
    pub fn always_remux_flac(&self) -> bool {
        self.get_bool("alwaysRemuxFlac", false)
    }
    /// Set `alwaysRemuxFlac`.
    pub fn set_always_remux_flac(&self, v: bool) {
        self.set_bool("alwaysRemuxFlac", v);
    }

    /// `alwaysRemuxMp3` (default false).
    pub fn always_remux_mp3(&self) -> bool {
        self.get_bool("alwaysRemuxMp3", false)
    }
    /// Set `alwaysRemuxMp3`.
    pub fn set_always_remux_mp3(&self, v: bool) {
        self.set_bool("alwaysRemuxMp3", v);
    }

    /// `aspectRatio` (default '').
    pub fn aspect_ratio(&self) -> String {
        self.get("aspectRatio", None).unwrap_or_default()
    }
    /// Set `aspectRatio`.
    pub fn set_aspect_ratio(&self, v: &str) {
        self.set("aspectRatio", Some(v), None);
    }

    /// `volume` (player volume 0–100, persisted natively including 0, DESK-241).
    pub fn volume(&self) -> Option<f64> {
        self.get("volume", None).and_then(|s| s.trim().parse().ok())
    }
    /// Set `volume`.
    pub fn set_volume(&self, v: f64) {
        self.set("volume", Some(&v.to_string()), None);
    }

    /// `layout` (web layout override: desktop/tv/mobile/experimental), if set.
    pub fn layout(&self) -> Option<String> {
        self.get("layout", None).filter(|s| !s.is_empty())
    }
    /// Set `layout`.
    pub fn set_layout(&self, v: Option<&str>) {
        self.set("layout", v, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[test]
    fn theme_is_the_systems_unless_chosen() {
        let s = AppSettings::new(Storage::in_memory());
        assert_eq!(s.theme(), ThemeChoice::System);
        for t in [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::Black, ThemeChoice::System] {
            s.set_theme(t);
            assert_eq!(s.theme(), t);
        }
        s.set("essefin-theme", Some("black"), None);
        assert_eq!(s.theme(), ThemeChoice::Black);
        s.set("essefin-theme", Some("purple"), None);
        assert_eq!(s.theme(), ThemeChoice::System);
    }

    /// Black, white and grey, unlike in sympHH.
    #[test]
    fn there_are_no_colours_unless_chosen() {
        let s = AppSettings::new(Storage::in_memory());
        assert_eq!(s.color_style(), ColorStyle::Mono);
        for c in [ColorStyle::Tonal, ColorStyle::Vibrant, ColorStyle::Expressive, ColorStyle::Mono, ColorStyle::Faithful] {
            s.set_color_style(c);
            assert_eq!(s.color_style(), c);
        }
        s.set("essefin-color-style", Some("purple"), None);
        assert_eq!(s.color_style(), ColorStyle::Mono);
    }

    #[test]
    fn the_colours_are_the_usual_ones_unless_chosen() {
        let s = AppSettings::default();
        assert_eq!((s.palette(), s.picture_colours()), (("Purple", 0x6750A4), true));
        for palette in PALETTES {
            s.set_palette(palette.0);
            assert_eq!((s.palette(), s.get("essefin-palette", None).as_deref()), (palette, Some(palette.0)));
        }
        s.set_palette("Beige");
        assert_eq!(s.palette(), PALETTES[0]);
        s.set_picture_colours(false);
        assert_eq!((s.picture_colours(), s.get("essefin-picture-colours", None).as_deref()), (false, Some("false")));
    }

    #[test]
    fn pictures_are_as_large_as_ever_unless_chosen() {
        let s = AppSettings::default();
        assert_eq!(s.picture_size(), PictureSize::Normal);
        // The widths of the cards.
        let widths = [376.0, 264.0, 240.0, 184.0, 168.0, 152.0, 128.0];
        assert_eq!(widths.map(|w| PictureSize::Normal.of(w)), widths);
        for (v, name, of_152) in [(PictureSize::Small, "small", 122.0), (PictureSize::Large, "large", 190.0), (PictureSize::VeryLarge, "very-large", 228.0)] {
            s.set_picture_size(v);
            assert_eq!((s.picture_size(), s.get("essefin-picture-size", None).as_deref(), v.of(152.0)), (v, Some(name), of_152));
        }
        s.set("essefin-picture-size", Some("huge"), None);
        assert_eq!(s.picture_size(), PictureSize::Normal);
    }

    #[test]
    fn the_player_has_material_controls_unless_chosen() {
        let s = AppSettings::new(Storage::in_memory());
        assert_eq!(s.player_controls(), PlayerControls::Material);
        s.set_player_controls(PlayerControls::Minimal);
        assert_eq!(s.player_controls(), PlayerControls::Minimal);
        assert_eq!(s.get("essefin-player-controls", None).as_deref(), Some("minimal"));
        s.set("essefin-player-controls", Some("tiny"), None);
        assert_eq!(s.player_controls(), PlayerControls::Material);
    }

    #[test]
    fn the_pointer_in_the_player_does_what_it_did_unless_chosen() {
        let s = AppSettings::new(Storage::in_memory());
        assert_eq!((s.player_right_click(), s.player_wheel(), s.player_controls_stay_secs()), (PlayerRightClick::Nothing, PlayerWheel::Volume, 3));
        for (v, name) in [(PlayerRightClick::Menu, "menu"), (PlayerRightClick::PlayPause, "play-pause"), (PlayerRightClick::Nothing, "nothing")] {
            s.set_player_right_click(v);
            assert_eq!((s.player_right_click(), s.get("essefin-player-right-click", None).as_deref()), (v, Some(name)));
        }
        for (v, name) in [(PlayerWheel::Skip, "skip"), (PlayerWheel::Nothing, "nothing"), (PlayerWheel::Volume, "volume")] {
            s.set_player_wheel(v);
            assert_eq!((s.player_wheel(), s.get("essefin-player-wheel", None).as_deref()), (v, Some(name)));
        }
        for secs in CONTROLS_STAY {
            s.set_player_controls_stay_secs(secs);
            assert_eq!(s.player_controls_stay_secs(), secs);
        }
        for (key, value) in [("right-click", "dance"), ("wheel", "dance"), ("controls-stay", "0")] {
            s.set(&format!("essefin-player-{key}"), Some(value), None);
        }
        assert_eq!((s.player_right_click(), s.player_wheel(), s.player_controls_stay_secs()), (PlayerRightClick::Nothing, PlayerWheel::Volume, 3));
    }

    #[test]
    fn leaving_and_size_of_the_player_are_as_ever_unless_chosen() {
        let s = AppSettings::default();
        assert_eq!((s.player_leaving(), s.player_controls_size(), s.player_controls_size().factor()), (PlayerLeaving::Stop, PlayerControlsSize::Normal, 1.0));
        for (v, name) in [(PlayerLeaving::Small, "small"), (PlayerLeaving::Stop, "stop")] {
            s.set_player_leaving(v);
            assert_eq!((s.player_leaving(), s.get("essefin-player-leaving", None).as_deref()), (v, Some(name)));
        }
        for (v, name, factor) in [(PlayerControlsSize::Large, "large", 1.25), (PlayerControlsSize::Largest, "largest", 1.5), (PlayerControlsSize::Normal, "normal", 1.0)] {
            s.set_player_controls_size(v);
            assert_eq!((s.player_controls_size(), s.get("essefin-player-controls-size", None).as_deref(), v.factor()), (v, Some(name), factor));
        }
        s.set("essefin-player-leaving", Some("fly"), None);
        s.set("essefin-player-controls-size", Some("huge"), None);
        assert_eq!((s.player_leaving(), s.player_controls_size()), (PlayerLeaving::Stop, PlayerControlsSize::Normal));
    }

    #[test]
    fn up_next_and_the_skip_button_keep_their_times_unless_chosen() {
        let s = AppSettings::default();
        assert_eq!((s.up_next_lead_secs(), s.skip_shown_secs()), (None, Some(8)));
        for secs in UP_NEXT_LEADS {
            s.set_up_next_lead_secs(Some(secs));
            assert_eq!((s.up_next_lead_secs(), s.get("essefin-up-next-lead", None)), (Some(secs), Some(secs.to_string())));
        }
        s.set_up_next_lead_secs(None);
        assert_eq!((s.up_next_lead_secs(), s.get("essefin-up-next-lead", None).as_deref()), (None, Some("auto")));
        for secs in SKIP_SHOWN {
            s.set_skip_shown_secs(Some(secs));
            assert_eq!(s.skip_shown_secs(), Some(secs));
        }
        s.set_skip_shown_secs(None);
        assert_eq!((s.skip_shown_secs(), s.get("essefin-skip-shown", None).as_deref()), (None, Some("segment")));
        s.set("essefin-up-next-lead", Some("3000"), None);
        s.set("essefin-skip-shown", Some("0"), None);
        assert_eq!((s.up_next_lead_secs(), s.skip_shown_secs()), (None, Some(8)));
    }

    #[test]
    fn pictures_may_take_a_gigabyte_unless_chosen() {
        let s = AppSettings::default();
        assert_eq!(s.picture_store_mb(), 1024);
        for mb in PICTURE_STORES {
            s.set_picture_store_mb(mb);
            assert_eq!((s.picture_store_mb(), s.get("essefin-picture-store", None)), (mb, Some(mb.to_string())));
        }
        s.set("essefin-picture-store", Some("-1"), None);
        assert_eq!(s.picture_store_mb(), 1024);
    }

    #[test]
    fn the_home_page_stays_in_the_middle_unless_chosen() {
        let s = AppSettings::default();
        assert!(!s.wide_home());
        s.set_wide_home(true);
        assert_eq!((s.wide_home(), s.get("essefin-wide-home", None).as_deref()), (true, Some("true")));
    }

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(parse_int_js("10000"), Some(10000));
        assert_eq!(parse_int_js("  12abc"), Some(12));
        assert_eq!(parse_int_js("12.7"), Some(12));
        assert_eq!(parse_int_js("-5"), Some(-5));
        assert_eq!(parse_int_js("abc"), None);
        assert_eq!(parse_int_js(""), None);
    }

    #[test]
    fn app_defaults_match_web() {
        let a = AppSettings::new(Storage::in_memory());
        assert!(a.enable_auto_login());
        assert!(!a.enable_gamepad());
        assert!(!a.enable_smooth_scroll());
        assert!(!a.enable_system_external_players());
        assert!(a.enable_automatic_bitrate_detection(false, "Video"));
        assert!(a.enable_automatic_bitrate_detection(true, "Audio"));
        assert_eq!(a.max_streaming_bitrate(false, "Video"), 1_500_000);
        assert_eq!(a.max_streaming_bitrate(true, "Audio"), 150_000_000);
        assert_eq!(a.max_static_music_bitrate(), 320_000);
        assert_eq!(a.max_chromecast_bitrate(), None);
        assert_eq!(a.max_video_width(), 0);
        assert!(!a.limit_supported_video_resolution());
        assert_eq!(a.preferred_transcode_video_codec(), "");
        assert_eq!(a.preferred_transcode_video_audio_codec(), "");
        assert!(!a.always_burn_in_subtitle_when_transcoding());
        assert!(!a.enable_dts() && !a.enable_true_hd() && !a.enable_hi10p());
        assert!(!a.disable_vbr_audio() && !a.always_remux_flac() && !a.always_remux_mp3());
        assert_eq!(a.aspect_ratio(), "");
    }

    #[test]
    fn keys_and_change_events() {
        let storage = Storage::in_memory();
        let a = AppSettings::new(storage.clone());
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        a.on_change(move |name| {
            if name == "maxbitrate-Video-false" {
                n2.fetch_add(1, SeqCst);
            }
        });
        a.set_max_streaming_bitrate(false, "Video", 8_000_000);
        a.set_max_streaming_bitrate(false, "Video", 8_000_000);
        assert_eq!(n.load(SeqCst), 1);
        assert_eq!(a.max_streaming_bitrate(false, "Video"), 8_000_000);
        assert_eq!(
            storage.get_string("maxbitrate-Video-false").as_deref(),
            Some("8000000")
        );
        a.set("language", Some("fr"), Some("u1"));
        assert_eq!(storage.get_string("u1-language").as_deref(), Some("fr"));
        assert_eq!(a.get("language", None), None);
    }
}
