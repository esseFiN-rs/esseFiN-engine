//! What stands on the pages, in this order, and what each row changes.

use std::sync::Arc;

use jellyfin_api::models::{MediaSegmentType, SubtitlePlaybackMode, UserConfiguration};
use serde_json::{Map, Value};

use super::desktop::{self, Desktop};
use super::home::{self, Libraries};
use super::{Ask, Choice, Kind, Row, Tab, same};
use crate::jellyfin::session::Session;
use crate::settings::app::{
    AppSettings, CONTROLS_STAY, PALETTES, PictureSize, PlayerControls, PlayerControlsSize, PlayerLeaving, PlayerRightClick, PlayerWheel, SKIP_SHOWN, UP_NEXT_LEADS,
};
use crate::settings::desktop::DesktopSettings;
use crate::settings::user::UserSettings;
use crate::settings::{ColorStyle, ThemeChoice};
use crate::text::Texts;
use crate::text::format::readable_size;
use crate::video::together::model::Access;
use crate::video::player::Player;
use crate::video::segments;
use crate::video::still_watching;
use crate::video::stream::VIDEO_STEPS;
use crate::video::core::config::Opts;
use crate::video::subtitle_look::{Over, without_look};
use crate::video::subtitle_style::{json_str, mpv_options, or, style};
use crate::video::{language, play_settings};

pub struct Item {
    pub row: Row,
    pub set: Box<dyn Fn(&Value)>,
}

pub struct Group {
    pub tab: Tab,
    pub title: String,
    pub note: String,
    pub items: Vec<Item>,
}

/// What the rows are made of.
pub struct Have {
    player: Player,
    pub(super) session: Arc<Session>,
    pub(super) texts: &'static Texts,
    languages: Vec<(String, String)>,
    pub(super) libraries: Option<Arc<Libraries>>,
    desktop: Desktop,
    /// What the user's `mpv.conf` sets.
    file: Opts,
}

const SKIP_LENGTHS: [i64; 8] = [5, 10, 15, 20, 25, 30, 45, 60];
const RESUME_BACK: [i64; 4] = [0, 5, 10, 30];
/// A value and the key of its name; those that are the same in every language are written out.
const WIDTHS: [(&str, &str); 6] = [("640", "360p"), ("852", "480p"), ("1280", "720p"), ("1920", "1080p"), ("3840", "4K"), ("7680", "8K")];
const VIDEO_CODECS: [(&str, &str); 3] = [("h264", "H264"), ("hevc", "HEVC"), ("av1", "AV1")];
const AUDIO_CODECS: [(&str, &str); 6] = [("aac", "AAC"), ("ac3", "AC3"), ("alac", "ALAC"), ("dts", "DTS"), ("flac", "FLAC"), ("opus", "Opus")];
const SEGMENTS: [MediaSegmentType; 5] =
    [MediaSegmentType::Intro, MediaSegmentType::Preview, MediaSegmentType::Recap, MediaSegmentType::Commercial, MediaSegmentType::Outro];
/// With the key of the help for each.
const SUBTITLE_MODES: [(&str, &str, &str); 5] = [
    ("Default", "Default", "DefaultSubtitlesHelp"),
    ("Smart", "Smart", "SmartSubtitlesHelp"),
    ("OnlyForced", "OnlyForcedSubtitles", "OnlyForcedSubtitlesHelp"),
    ("Always", "AlwaysPlaySubtitles", "AlwaysPlaySubtitlesHelp"),
    ("None", "None", "NoSubtitlesHelp"),
];
const STYLINGS: [(&str, &str, &str); 3] =
    [("Auto", "Auto", "AutoSubtitleStylingHelp"), ("Custom", "Custom", "CustomSubtitleStylingHelp"), ("Native", "Native", "NativeSubtitleStylingHelp")];
const BURN_IN: [(&str, &str); 4] = [("", "Auto"), ("onlyimageformats", "OnlyImageFormats"), ("allcomplexformats", "AllComplexFormats"), ("all", "All")];
const BITMAP_ASPECTS: [(&str, &str); 3] =
    [("stretch", "BitmapSubtitleAspectModeStretch"), ("contain", "BitmapSubtitleAspectModeContain"), ("cover", "BitmapSubtitleAspectModeCover")];
const TEXT_SIZES: [(&str, &str); 6] =
    [("smaller", "Smaller"), ("small", "Small"), ("", "Normal"), ("large", "Large"), ("larger", "Larger"), ("extralarge", "ExtraLarge")];
const TEXT_WEIGHTS: [(&str, &str); 2] = [("normal", "Normal"), ("bold", "Bold")];
const FONTS: [(&str, &str); 7] = [
    ("", "Default"),
    ("typewriter", "Typewriter"),
    ("print", "Print"),
    ("console", "Console"),
    ("cursive", "Cursive"),
    ("casual", "Casual"),
    ("smallcaps", "SmallCaps"),
];
const SHADOWS: [(&str, &str); 5] = [("none", "None"), ("raised", "Raised"), ("depressed", "Depressed"), ("uniform", "Uniform"), ("", "DropShadow")];

pub(super) type Options = Vec<(String, String)>;

pub(super) fn item(id: &str, label: String, kind: Kind, set: impl Fn(&Value) + 'static) -> Item {
    Item { row: Row { id: id.to_owned(), label, help: String::new(), kind }, set: Box::new(set) }
}

impl Item {
    pub fn help(mut self, help: String) -> Self {
        self.row.help = help;
        self
    }
}

pub fn switch(id: &str, label: String, now: bool, set: impl Fn(bool) + 'static) -> Item {
    item(id, label, Kind::Switch(now), move |v| set(v == &Value::Bool(true)))
}

/// What is kept as a text.
pub(super) fn pick(id: &str, label: String, options: Options, now: &str, set: impl Fn(&str) + 'static) -> Item {
    let options = options.into_iter().map(|(value, label)| Choice { value: Value::from(value), label }).collect();
    choose(id, label, options, &Value::from(now), move |v| set(v.as_str().unwrap_or_default()))
}

pub fn choose(id: &str, label: String, options: Vec<Choice>, now: &Value, set: impl Fn(&Value) + 'static) -> Item {
    let now = options.iter().position(|o| same(&o.value, now));
    item(id, label, Kind::Choice { options, now }, set)
}

pub fn written(id: &str, label: String, kind: Kind, set: impl Fn(&Value) + 'static) -> Item {
    item(id, label, kind, set)
}

/// One of a few names of the program itself, as it is kept.
pub(super) fn named<T: serde::Serialize + serde::de::DeserializeOwned + Copy + 'static>(
    texts: &Texts,
    (id, label): (&str, &str),
    options: &[(T, &str)],
    now: T,
    set: impl Fn(T) + 'static,
) -> Item {
    let kept = |v: T| serde_json::to_value(v).unwrap_or_default();
    let options = options.iter().map(|(v, key)| Choice { value: kept(*v), label: texts.tr(key) }).collect();
    let help = texts.tr(&format!("{label}Help"));
    let set = move |v: &Value| drop(serde_json::from_value(v.clone()).map(&set));
    choose(id, texts.tr(label), options, &kept(now), set).help(help)
}

pub fn appearance(app: &AppSettings, texts: &Texts) -> Group {
    use ColorStyle as C;
    use ThemeChoice as T;
    let themes = [(T::System, "ThemeSystem"), (T::Light, "ThemeLight"), (T::Dark, "ThemeDark"), (T::Black, "ThemeBlack")];
    let styles = [
        (C::Mono, "ColorStyleMono"),
        (C::Tonal, "ColorStyleTonal"),
        (C::Faithful, "ColorStyleFaithful"),
        (C::Vibrant, "ColorStyleVibrant"),
        (C::Expressive, "ColorStyleExpressive"),
    ];
    let sizes = [(PictureSize::Small, "Small"), (PictureSize::Normal, "Normal"), (PictureSize::Large, "Large"), (PictureSize::VeryLarge, "VeryLarge")];
    let palettes = PALETTES.map(|(name, _)| (name.to_owned(), texts.tr(&format!("Palette{name}")))).to_vec();
    let [a, b, c, d, e] = std::array::from_fn(|_| app.clone());
    let items = vec![
        named(texts, ("theme", "LabelTheme"), &themes, app.theme(), move |v| a.set_theme(v)),
        named(texts, ("colorStyle", "LabelColorStyle"), &styles, app.color_style(), move |v| b.set_color_style(v)),
        pick("palette", texts.tr("LabelPalette"), palettes, app.palette().0, move |v| c.set_palette(v))
            .help(texts.tr_args("LabelPaletteHelp", &[&texts.tr("ColorStyleMono")])),
        switch("pictureColours", texts.tr("LabelPictureColours"), app.picture_colours(), move |v| d.set_picture_colours(v)).help(texts.tr("LabelPictureColoursHelp")),
        named(texts, ("pictureSize", "LabelPictureSize"), &sizes, app.picture_size(), move |v| e.set_picture_size(v)),
    ];
    Group { tab: Tab::Appearance, title: texts.tr("HeaderAppearance"), note: String::new(), items }
}

pub fn window(settings: &DesktopSettings, texts: &'static Texts) -> Group {
    // (Nobody asks this one about displays.)
    let desktop = Desktop::new(settings.clone(), texts, false);
    Group { tab: Tab::Appearance, title: texts.tr("StatsWindow"), note: String::new(), items: desktop.one("main", "fullscreen").into_iter().collect() }
}

/// "10 seconds", "1 second", "7.5 seconds".
fn seconds(texts: &Texts, ms: i64) -> String {
    match ms {
        1000 => texts.tr("ValueOneSecond"),
        _ => texts.tr_args("ValueSeconds", &[&(ms as f64 / 1000.0).to_string()]),
    }
}

impl Have {
    pub fn new(player: &Player, languages: Vec<(String, String)>, libraries: Option<Arc<Libraries>>, file: Opts) -> Self {
        let kept = player.memories();
        let desktop = Desktop::new(kept.settings().clone(), kept.texts(), player.changes_display());
        Self { player: player.clone(), session: kept.session().clone(), texts: kept.texts(), languages, libraries, desktop, file }
    }

    pub(super) fn tr(&self, key: &str) -> String {
        self.texts.tr(key)
    }

    pub(super) fn user(&self) -> &UserSettings {
        &self.session.settings
    }

    pub(super) fn app(&self) -> &AppSettings {
        self.session.settings.app()
    }

    fn options(&self, list: &[(&str, &str)]) -> Options {
        list.iter().map(|(v, key)| ((*v).to_owned(), self.tr(key))).collect()
    }

    /// "Auto" and names that are the same everywhere.
    fn auto_or(&self, list: &[(&str, &str)]) -> Options {
        let list = list.iter().map(|(v, name)| ((*v).to_owned(), (*name).to_owned()));
        std::iter::once((String::new(), self.tr("Auto"))).chain(list).collect()
    }

    /// The change of one value of this user, or of this device.
    pub(super) fn on_user<T>(&self, set: impl Fn(&UserSettings, T) + 'static) -> impl Fn(T) + 'static {
        let user = self.user().clone();
        move |v| set(&user, v)
    }

    pub(super) fn on_app<T>(&self, set: impl Fn(&AppSettings, T) + 'static) -> impl Fn(T) + 'static {
        let app = self.app().clone();
        move |v| set(&app, v)
    }

    /// The change of one value of the account.
    pub(super) fn on_account<T: Clone + Send + Sync + 'static>(&self, key: &'static str, set: fn(&mut UserConfiguration, T)) -> impl Fn(T) + 'static {
        let account = self.session.account.clone();
        move |v: T| account.change(key, move |c| set(c, v.clone()))
    }

    pub(super) fn group(&self, tab: Tab, title: &str, items: Vec<Item>) -> Group {
        Group { tab, title: self.tr(title), note: String::new(), items }
    }

    fn skip_length(&self, id: &str, label: &str, now: i64, set: fn(&UserSettings, i64)) -> Item {
        let mut list: Vec<i64> = SKIP_LENGTHS.iter().map(|s| s * 1000).collect();
        // One that another program saved.
        if now > 0 && !list.contains(&now) {
            list.push(now);
            list.sort_unstable();
        }
        let options = list.into_iter().map(|ms| (ms.to_string(), seconds(self.texts, ms))).collect();
        let set = self.on_user(set);
        pick(id, self.tr(label), options, &now.to_string(), move |v| drop(v.parse().map(&set)))
    }

    fn quality(&self, id: &str, label: &str, at_home: bool) -> Item {
        let app = self.app();
        let auto = app.enable_automatic_bitrate_detection(at_home, "Video");
        let now = if auto { String::new() } else { app.max_streaming_bitrate(at_home, "Video").to_string() };
        let steps: Vec<(String, &str)> = VIDEO_STEPS.iter().map(|(rate, name)| (rate.to_string(), *name)).collect();
        let steps: Vec<(&str, &str)> = steps.iter().map(|(rate, name)| (rate.as_str(), *name)).collect();
        let app = app.clone();
        pick(id, self.tr(label), self.auto_or(&steps), &now, move |v| {
            if let Ok(rate) = v.parse() {
                app.set_max_streaming_bitrate(at_home, "Video", rate);
            }
            app.set_enable_automatic_bitrate_detection(at_home, "Video", v.is_empty());
        })
    }

    fn languages(&self, first: &[(&str, &str)], now: &str) -> Options {
        let mut all = self.options(first);
        all.extend(self.languages.iter().cloned());
        // The server did not tell them yet, or does not know this one.
        if !all.iter().any(|(code, _)| code == now) {
            all.push((now.to_owned(), language::name(now)));
        }
        all
    }

    fn may_convert(&self) -> bool {
        self.session.policy().and_then(|p| p.enable_video_playback_transcoding).unwrap_or(true)
    }
}

pub fn all(h: &Have) -> Vec<Group> {
    let mut all = home::home(h);
    all.extend(home::library(h));
    all.extend(playback(h));
    all.extend(quality(h));
    all.push(h.group(Tab::Video, "Video", h.desktop.rest("video")));
    all.extend(audio(h));
    all.extend(subtitles(h));
    all
}

fn playback(h: &Have) -> Vec<Group> {
    let (user, c) = (h.user(), h.session.configuration());
    let on = play_settings::switches(Some(&c));
    let controls = [(PlayerControls::Material, "PlayerControlsMaterial"), (PlayerControls::Minimal, "PlayerControlsMinimal")];
    let right = [(PlayerRightClick::Nothing, "PlayerRightClickNothing"), (PlayerRightClick::Menu, "PlayerRightClickMenu"), (PlayerRightClick::PlayPause, "PlayerRightClickPlayPause")];
    let wheel = [(PlayerWheel::Volume, "PlayerWheelVolume"), (PlayerWheel::Skip, "PlayerWheelSkip"), (PlayerWheel::Nothing, "PlayerWheelNothing")];
    let sizes = [(PlayerControlsSize::Normal, "Normal"), (PlayerControlsSize::Large, "Large"), (PlayerControlsSize::Largest, "PlayerControlsLargest")];
    let leaving = [(PlayerLeaving::Stop, "PlayerLeavingStop"), (PlayerLeaving::Small, "PlayerLeavingSmall")];
    let secs = |s: &u64| (s.to_string(), seconds(h.texts, *s as i64 * 1000));
    let stay = CONTROLS_STAY.map(|s| (s.to_string(), seconds(h.texts, s as i64 * 1000))).to_vec();
    let set_stay = h.on_app(AppSettings::set_player_controls_stay_secs);
    let resume = RESUME_BACK.map(|s| (s.to_string(), if s == 0 { h.tr("Off") } else { seconds(h.texts, s * 1000) })).to_vec();
    let set_resume = h.on_user(UserSettings::set_resume_back_secs);
    let mut first = vec![
        named(h.texts, ("playerControls", "LabelPlayerControls"), &controls, h.app().player_controls(), h.on_app(AppSettings::set_player_controls)),
        named(h.texts, ("playerControlsSize", "LabelPlayerControlsSize"), &sizes, h.app().player_controls_size(), h.on_app(AppSettings::set_player_controls_size)),
        pick("playerControlsStay", h.tr("LabelPlayerControlsStay"), stay, &h.app().player_controls_stay_secs().to_string(), move |v| drop(v.parse().map(&set_stay)))
            .help(h.tr("LabelPlayerControlsStayHelp")),
        named(h.texts, ("playerRightClick", "LabelPlayerRightClick"), &right, h.app().player_right_click(), h.on_app(AppSettings::set_player_right_click)),
        named(h.texts, ("playerWheel", "LabelPlayerWheel"), &wheel, h.app().player_wheel(), h.on_app(AppSettings::set_player_wheel)),
        named(h.texts, ("playerLeaving", "LabelPlayerLeaving"), &leaving, h.app().player_leaving(), h.on_app(AppSettings::set_player_leaving)),
        h.skip_length("skipBackLength", "LabelSkipBackLength", user.skip_back_length(), UserSettings::set_skip_back_length),
        h.skip_length("skipForwardLength", "LabelSkipForwardLength", user.skip_forward_length(), UserSettings::set_skip_forward_length)
            .help(h.tr("SkipLengthsHelp")),
        pick("resumeBack", h.tr("LabelResumeBack"), resume, &user.resume_back_secs().to_string(), move |v| drop(v.parse().map(&set_resume))),
    ];
    first.extend(h.desktop.one("video", "default_playback_speed"));
    first.extend(h.desktop.one("main", "enableInputRepeat"));

    let still = still_watching::OPTIONS.iter().map(|(v, episodes, minutes)| {
        let limits = [episodes.to_string(), minutes.to_string()];
        ((*v).to_owned(), if *v == "disabled" { h.tr("Disabled") } else { h.texts.tr_args("StillWatchingOption", &[&limits[0], &limits[1]]) })
    });
    let set_still = h.on_user(|u, v: String| u.set_still_watching_prompt(&v));
    let leads = std::iter::once(("auto".to_owned(), h.tr("Auto"))).chain(UP_NEXT_LEADS.iter().map(secs)).collect();
    let (lead, set_lead) = (h.app().up_next_lead_secs(), h.on_app(AppSettings::set_up_next_lead_secs));
    let next = vec![
        switch("enableNextEpisodeAutoPlay", h.tr("PlayNextEpisodeAutomatically"), on.next_episode, h.on_account("next", |c, v| c.enable_next_episode_auto_play = Some(v))),
        pick("stillWatchingPrompt", h.tr("StillWatchingPrompt"), still.collect(), &user.still_watching_prompt(), move |v| set_still(v.to_owned())),
        switch("enableNextVideoInfoOverlay", h.tr("EnableNextVideoInfoOverlay"), user.enable_next_video_info_overlay(), h.on_user(UserSettings::set_enable_next_video_info_overlay))
            .help(h.tr("EnableNextVideoInfoOverlayHelp")),
        pick("upNextLead", h.tr("LabelUpNextLead"), leads, &lead.map_or_else(|| "auto".to_owned(), |s| s.to_string()), move |v| set_lead(v.parse().ok())).help(h.tr("LabelUpNextLeadHelp")),
        switch("enableCinemaMode", h.tr("EnableCinemaMode"), user.enable_cinema_mode(), h.on_user(UserSettings::set_enable_cinema_mode))
            .help(h.tr("CinemaModeConfigurationHelp")),
    ];

    let mut kept = vec![
        switch("rememberAudioSelections", h.tr("RememberAudioSelections"), on.remember_audio, h.on_account("keep audio", |c, v| c.remember_audio_selections = Some(v)))
            .help(h.tr("RememberAudioSelectionsHelp")),
        switch("rememberSubtitleSelections", h.tr("RememberSubtitleSelections"), on.remember_subtitles, h.on_account("keep subtitles", |c, v| c.remember_subtitle_selections = Some(v)))
            .help(h.tr("RememberSubtitleSelectionsHelp")),
    ];
    kept.extend(h.desktop.one("video", "remember_per_show"));
    let memories = h.player.memories();
    if let shows @ 1.. = memories.shows() {
        let label = h.texts.tr_args(if shows == 1 { "ShowsKeptOne" } else { "ShowsKept" }, &[&shows.to_string()]);
        let ask = Ask { title: h.tr("ShowForgetAll"), text: h.tr("ShowForgetAllConfirm"), yes: h.tr("TlLanguagesForget") };
        kept.push(item("forgetShows", label, Kind::Button(ask), move |_| memories.forget_shows()));
    }

    let actions = ["None", "AskToSkip", "Skip"].map(|a| (a.to_owned(), h.tr(&format!("MediaSegmentAction.{a}"))));
    let segments = SEGMENTS.iter().map(|kind| {
        let key = segments::setting_key(kind);
        let label = h.texts.tr_args("LabelMediaSegmentsType", &[&h.tr(&format!("MediaSegmentType.{}", kind.as_str()))]);
        let now = segments::action_for(kind, user.get(&key, false).as_deref());
        let (id, set) = (key.clone(), h.on_user(move |u, v: String| u.set(&key, Some(&v), false)));
        pick(&id, label, actions.to_vec(), now.name(), move |v| set(v.to_owned()))
    });
    let times = SKIP_SHOWN.iter().map(secs).chain([("segment".to_owned(), h.tr("SkipShownSegment"))]).collect();
    let (shown, set_shown) = (h.app().skip_shown_secs(), h.on_app(AppSettings::set_skip_shown_secs));
    let shown = pick("skipShown", h.tr("LabelSkipShown"), times, &shown.map_or_else(|| "segment".to_owned(), |s| s.to_string()), move |v| set_shown(v.parse().ok()))
        .help(h.tr("LabelSkipShownHelp"));
    let mut all = vec![
        h.group(Tab::Playback, "TitlePlayback", first),
        h.group(Tab::Playback, "HeaderNextEpisode", next),
        h.group(Tab::Playback, "HeaderKeptChoices", kept),
        h.group(Tab::Playback, "HeaderMediaSegmentActions", segments.chain([shown]).collect()),
    ];
    if Access::from(h.session.policy().and_then(|p| p.sync_play_access).as_ref()) != Access::None {
        let together = vec![
            switch("groupRejoins", h.tr("TogetherRejoin"), h.app().group_rejoins(), h.on_app(AppSettings::set_group_rejoins)).help(h.tr("TogetherRejoinHelp")),
            switch("groupSigns", h.tr("TogetherSigns"), h.app().group_signs(), h.on_app(AppSettings::set_group_signs)).help(h.tr("TogetherSignsHelp")),
        ];
        all.insert(2, h.group(Tab::Playback, "TogetherTitle", together));
    }
    all
}

/// All of it is about what the server converts.
fn quality(h: &Have) -> Vec<Group> {
    if !h.may_convert() {
        return Vec::new();
    }
    let (app, user) = (h.app(), h.user());
    let mut widths = vec![("0".to_owned(), h.tr("Auto")), ("-1".to_owned(), h.tr("ScreenResolution"))];
    widths.extend(WIDTHS.map(|(v, name)| (v.to_owned(), name.to_owned())));
    let set_width = h.on_app(AppSettings::set_max_video_width);
    let first = vec![
        h.quality("videoInNetwork", "LabelHomeNetworkQuality", true),
        h.quality("videoInternet", "LabelInternetQuality", false),
        pick("maxVideoWidth", h.tr("LabelMaxVideoResolution"), widths, &app.max_video_width().to_string(), move |v| drop(v.parse().map(&set_width))),
        switch("limitSupportedVideoResolution", h.tr("LimitSupportedVideoResolution"), app.limit_supported_video_resolution(), h.on_app(AppSettings::set_limit_supported_video_resolution))
            .help(h.tr("LimitSupportedVideoResolutionHelp")),
    ];
    let set_video = h.on_app(|a, v: String| a.set_preferred_transcode_video_codec(&v));
    let set_audio = h.on_app(|a, v: String| a.set_preferred_transcode_video_audio_codec(&v));
    let mut how = vec![
        pick("preferredTranscodeVideoCodec", h.tr("LabelSelectPreferredTranscodeVideoCodec"), h.auto_or(&VIDEO_CODECS), &app.preferred_transcode_video_codec(), move |v| set_video(v.to_owned()))
            .help(h.tr("SelectPreferredTranscodeVideoCodecHelp")),
        pick("preferredTranscodeVideoAudioCodec", h.tr("LabelSelectPreferredTranscodeVideoAudioCodec"), h.auto_or(&AUDIO_CODECS), &app.preferred_transcode_video_audio_codec(), move |v| set_audio(v.to_owned()))
            .help(h.tr("SelectPreferredTranscodeVideoAudioCodecHelp")),
    ];
    how.extend(["prefer_transcode_to_h265", "allow_transcode_to_hevc"].iter().filter_map(|key| h.desktop.one("video", key)));
    how.extend([
        switch("preferFmp4HlsContainer", h.tr("PreferFmp4HlsContainer"), user.prefer_fmp4_hls_container(), h.on_user(UserSettings::set_prefer_fmp4_hls_container))
            .help(h.tr("PreferFmp4HlsContainerHelp")),
        switch("enableDts", h.tr("EnableDts"), app.enable_dts(), h.on_app(AppSettings::set_enable_dts)).help(h.tr("EnableDtsHelp")),
        switch("enableTrueHd", h.tr("EnableTrueHd"), app.enable_true_hd(), h.on_app(AppSettings::set_enable_true_hd)).help(h.tr("EnableTrueHdHelp")),
    ]);
    let forced = desktop::FORCED.iter().filter_map(|key| h.desktop.one("video", key)).collect();
    vec![
        h.group(Tab::Quality, "HeaderVideoQuality", first),
        h.group(Tab::Quality, "HeaderServerConversion", how),
        Group { note: h.tr("ForcedConversionHelp"), ..h.group(Tab::Quality, "HeaderForcedConversion", forced) },
    ]
}

fn audio(h: &Have) -> Vec<Group> {
    let (user, c) = (h.user(), h.session.configuration());
    let channels = h.tr("LabelSelectAudioChannels");
    let channels = vec![
        ("-1".to_owned(), h.tr("Auto")),
        ("1".to_owned(), h.tr("LabelSelectMono")),
        ("2".to_owned(), h.tr("LabelSelectStereo")),
        ("6".to_owned(), format!("5.1 {channels}")),
        ("8".to_owned(), format!("7.1 {channels}")),
    ];
    let wish = c.audio_language_preference.clone().unwrap_or_default();
    let set_language = h.on_account("audio language", |c, v: String| c.audio_language_preference = Some(v));
    let set_channels = h.on_user(|u, v: String| u.set_allowed_audio_channels(&v));
    let languages = h.languages(&[("", "AnyLanguage"), ("OriginalLanguage", "OriginalLanguage")], &wish);
    let first = vec![
        pick("audioLanguage", h.tr("LabelAudioLanguagePreference"), languages, &wish, move |v| set_language(v.to_owned())),
        switch(
            "playDefaultAudioTrack",
            h.tr("LabelPlayDefaultAudioTrack"),
            play_settings::switches(Some(&c)).default_audio,
            h.on_account("default audio", |c, v| c.play_default_audio_track = Some(v)),
        ),
        pick("allowedAudioChannels", h.tr("LabelAllowedAudioChannels"), channels, &user.allowed_audio_channels(), move |v| set_channels(v.to_owned())),
        switch("disableVbrAudio", h.tr("LabelDisableVbrAudioEncoding"), h.app().disable_vbr_audio(), h.on_app(AppSettings::set_disable_vbr_audio))
            .help(h.tr("DisableVbrAudioEncodingHelp")),
    ];
    let mut output = h.desktop.rest("audio");
    if let Some(device) = output.iter().position(|i| i.row.id == "audio.device") {
        let own = h.desktop.own_option(&h.file, "audio-device");
        if let Some(name) = &own {
            output[device].row.help = h.texts.tr_args("SoundDeviceOwnHelp", &[name]);
        }
        output.insert(device + 1, h.desktop.device_delay(own));
    }
    if h.desktop.own_option(&h.file, "audio-pitch-correction").is_some() {
        // (Theirs is used.)
        output.retain(|i| i.row.id != "audio.keep_pitch");
    }
    let rates = ["24hz", "25hz", "50hz", "normal"].iter().filter_map(|rate| h.desktop.one("video", &format!("audio_delay.{rate}"))).collect();
    let mut by_rate = h.group(Tab::Audio, "AudioDelayByRate", rates);
    by_rate.note = h.tr("AudioDelayByRateNote");
    vec![h.group(Tab::Audio, "Audio", first), h.group(Tab::Audio, "HeaderSoundOutput", output), h.group(Tab::Audio, "Equalizer", h.desktop.equaliser()), by_rate]
}

fn mode_name(mode: Option<&SubtitlePlaybackMode>) -> String {
    let name = mode.and_then(|m| serde_json::to_value(m).ok()).and_then(|v| v.as_str().map(str::to_owned));
    name.filter(|n| SUBTITLE_MODES.iter().any(|(m, _, _)| m == n)).unwrap_or_else(|| "Default".into())
}

fn subtitles(h: &Have) -> Vec<Group> {
    let (app, c) = (h.app(), h.session.configuration());
    let with_help = |list: &[(&str, &str, &str)], now: &str| {
        let help = list.iter().find(|(v, _, _)| *v == now).map(|(_, _, help)| h.tr(help)).unwrap_or_default();
        (list.iter().map(|(v, key, _)| ((*v).to_owned(), h.tr(key))).collect::<Options>(), help)
    };
    let (wish, mode) = (c.subtitle_language_preference.clone().unwrap_or_default(), mode_name(c.subtitle_mode.as_ref()));
    let (modes, mode_help) = with_help(&SUBTITLE_MODES, &mode);
    let set_language = h.on_account("subtitle language", |c, v: String| c.subtitle_language_preference = Some(v));
    let set_mode = h.on_account("subtitle mode", |c, v: String| c.subtitle_mode = serde_json::from_value(v.into()).ok());
    let mut first = vec![
        pick("subtitleLanguage", h.tr("LabelPreferredSubtitleLanguage"), h.languages(&[("", "AnyLanguage")], &wish), &wish, move |v| set_language(v.to_owned())),
        pick("subtitleMode", h.tr("LabelSubtitlePlaybackMode"), modes, &mode, move |v| set_mode(v.to_owned())).help(mode_help),
    ];
    let look = h.user().subtitle_appearance_settings(None);
    let of_look = |id: &str, label: &str, list: &[(&str, &str)], otherwise: &str| {
        let (now, set) = (or(json_str(&look, id), otherwise), set_look(h, id));
        pick(id, h.tr(label), h.options(list), &now, move |v| set(&Value::from(v)))
    };
    let burnt = app.get("subtitleburnin", None).unwrap_or_default();
    if h.may_convert() {
        let set = h.on_app(|a, v: String| a.set("subtitleburnin", Some(&v), None));
        first.push(pick("subtitleburnin", h.tr("LabelBurnSubtitles"), h.options(&BURN_IN), &burnt, move |v| set(v.to_owned())).help(h.tr("BurnSubtitlesHelp")));
    }
    if burnt.is_empty() {
        let own = app.get("subtitlerenderpgs", None).as_deref() == Some("true");
        let set = h.on_app(|a, v: bool| a.set("subtitlerenderpgs", Some(if v { "true" } else { "false" }), None));
        first.push(switch("subtitlerenderpgs", h.tr("RenderPgsSubtitle"), own, set).help(h.tr("RenderPgsSubtitleHelp")));
        if own {
            first.push(of_look("aspectMode", "LabelBitmapSubtitleAspectMode", &BITMAP_ASPECTS, "stretch").help(h.tr("BitmapSubtitleAspectModeHelp")));
        }
    }
    first.push(
        switch("alwaysBurnIn", h.tr("AlwaysBurnInSubtitleWhenTranscoding"), app.always_burn_in_subtitle_when_transcoding(), h.on_app(AppSettings::set_always_burn_in_subtitle_when_transcoding))
            .help(h.tr("AlwaysBurnInSubtitleWhenTranscodingHelp")),
    );

    let (now, set) = (or(json_str(&look, "subtitleStyling"), "Auto"), set_look(h, "subtitleStyling"));
    let (stylings, styling_help) = with_help(&STYLINGS, &now);
    // (Then the player leaves them as mpv has them.)
    let native = now == "Native";
    let position = f64::from(style(&look).position);
    let settings = h.player.memories().settings().clone();
    let over = Over::new(&|section, key| settings.get(section, key), h.file.clone());
    let seen = over.look(&mpv_options(&look, false));
    let mut look_rows = vec![written("previewBox", h.tr("TheseSettingsAffectSubtitlesOnThisDevice"), Kind::Look(Box::new(seen)), |_| ())];
    if over.by_extra() {
        let ask = Ask { title: h.tr("SubtitleLookOwn"), text: h.tr("SubtitleLookOwnConfirm"), yes: h.tr("SubtitleLookOwn") };
        let free = item("subtitlesOwn", h.tr("SubtitleLookByExtra"), Kind::Button(ask), move |_| {
            settings.set("other", "other_conf", without_look(&settings.get_string("other", "other_conf")).into());
        });
        look_rows.push(free.help(h.tr("SubtitleLookByExtraHelp")));
    }
    look_rows.push(
        pick("subtitleStyling", h.tr("LabelSubtitleStyling"), stylings, &now, move |v| set(&Value::from(v))).help(styling_help),
    );
    let own = vec![
        of_look("textSize", "LabelTextSize", &TEXT_SIZES, ""),
        of_look("textWeight", "LabelTextWeight", &TEXT_WEIGHTS, "normal"),
        of_look("font", "LabelFont", &FONTS, ""),
        written("textColor", h.tr("LabelTextColor"), Kind::Color(or(json_str(&look, "textColor"), "#ffffff")), set_look(h, "textColor")),
        of_look("dropShadow", "LabelDropShadow", &SHADOWS, ""),
        written("verticalPosition", h.tr("LabelSubtitleVerticalPosition"), Kind::Slider { now: position, min: -16.0, max: 16.0, step: 1.0 }, {
            let set = set_look(h, "verticalPosition");
            move |v| set(&Value::from(v.as_f64().map_or(-3, |n| n as i64).to_string()))
        })
        .help(h.tr("SubtitleVerticalPositionHelp")),
    ];
    if !native {
        look_rows.extend(own);
    }

    let mut note = h.tr("SubtitleAppearanceSettingsDisclaimer");
    if over.by_file() {
        note = format!("{note}\n\n{}", h.tr("SubtitleLookByFile"));
    }

    let mut added = Vec::new();
    added.extend(h.desktop.one("subtitles", "match_timing"));
    added.extend(h.desktop.one("japanese", "remember_offset"));
    if let (files @ 1.., bytes) = h.player.memories().added_files() {
        let label = h.texts.tr_args("SubFilesKept", &[&files.to_string(), &readable_size(bytes as f64, 1)]);
        let ask = Ask { title: h.tr("SubRemoveAll"), text: h.tr("SubRemoveAllConfirm"), yes: h.tr("SubRemoveAll") };
        let player = h.player.clone();
        added.push(item("removeSubtitles", label, Kind::Button(ask), move |_| player.remove_added_subtitles()));
    }
    vec![
        h.group(Tab::Subtitles, "Subtitles", first),
        Group { note, ..h.group(Tab::Subtitles, "HeaderSubtitleAppearance", look_rows) },
        Group { note: h.tr("SubtitlesInPlayerHelp"), ..h.group(Tab::Subtitles, "HeaderSubtitlesInPlayer", h.desktop.rest("subtitles")) },
        h.group(Tab::Subtitles, "JapaneseSubtitlesCardTitle", h.desktop.rest("japanese")),
        h.group(Tab::Subtitles, "HeaderAddedSubtitles", added),
    ]
}

/// One value of the appearance; the others stay as they are.
fn set_look(h: &Have, key: &str) -> impl Fn(&Value) + 'static {
    let (user, key) = (h.user().clone(), key.to_owned());
    move |v| {
        let mut look: Map<String, Value> = user.subtitle_appearance_settings(None);
        look.insert(key.clone(), v.clone());
        user.set_subtitle_appearance_settings(&look, None);
    }
}
