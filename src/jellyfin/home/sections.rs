//! Home section engine (SHELL-068…SHELL-091): which rows to show, their queries and card options.
//!
//! [`load`] asks the server and returns [`Row`]s; the service puts them together.

use chrono::{Duration, Utc};
use jellyfin_api::Client;
use jellyfin_api::generated::api::{
    GetLatestMediaParams, GetNextUpParams, GetRecommendedProgramsParams, GetRecordingsParams, GetResumeItemsParams,
};
use jellyfin_api::models::{BaseItemDto, CollectionType, ImageType, ItemFields, MediaType};

use serde::{Deserialize, Serialize};

use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::route::Route;
use crate::jellyfin::{events, mediainfo, route};
use crate::settings::user::HomeBanner;
use crate::text;

/// A home section slot value (SHELL-071).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionKind {
    SmallLibraryTiles,
    LibraryButtons,
    ActiveRecordings,
    Resume(&'static str),
    NextUp,
    LatestMedia,
    LiveTv,
    None,
}

impl SectionKind {
    pub fn parse(s: &str) -> SectionKind {
        match s {
            "smalllibrarytiles" => SectionKind::SmallLibraryTiles,
            "librarybuttons" => SectionKind::LibraryButtons,
            "activerecordings" => SectionKind::ActiveRecordings,
            "resume" => SectionKind::Resume("Video"),
            "resumeaudio" => SectionKind::Resume("Audio"),
            "resumebook" => SectionKind::Resume("Book"),
            "nextup" => SectionKind::NextUp,
            "latestmedia" => SectionKind::LatestMedia,
            "livetv" => SectionKind::LiveTv,
            _ => SectionKind::None,
        }
    }
}

/// Row presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowStyle {
    Cards,
    /// Raised library buttons (librarybuttons).
    Buttons,
    /// Live TV header: link buttons only.
    LiveTvButtons,
}

/// What clicking a card of the row does (`data-action` of the section's cards).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowClick {
    /// Open the item (`link`).
    #[default]
    Link,
    /// `action: 'none'` (active recordings: only the centred play / more buttons act).
    None,
    /// Favorite songs: Instant Mix (SHELL-099).
    InstantMix,
}

/// A loaded home row.
#[derive(Debug, Clone)]
pub struct Row {
    /// Stable id (section kind + library id) for refresh bookkeeping.
    pub id: String,
    /// Translation key and args for the title.
    pub title_key: &'static str,
    pub title_args: Vec<String>,
    /// Where the title links to (non-TV layouts), if anywhere.
    pub title_link: Option<Route>,
    pub style: RowStyle,
    pub items: Vec<BaseItemDto>,
    pub card: CardOptions,
    /// New things in the library belong in it.
    pub follows_library: bool,
    /// Parent folder for LibraryChanged filtering.
    pub parent_id: Option<String>,
    pub click: RowClick,
}

/// Inputs captured from user settings/config (Send).
#[derive(Debug, Clone, Default)]
pub struct HomeSettings {
    pub use_episode_images: bool,
    pub max_days_for_next_up: i64,
    pub enable_rewatching: bool,
    pub live_tv_access: bool,
    pub latest_excludes: Vec<String>,
    pub user_id: String,
    pub banner: HomeBanner,
}

/// (Every card's menu needs `CanDelete` and `CanDownload`.)
fn fields(f: &[ItemFields]) -> Option<Vec<ItemFields>> {
    let mut f = f.to_vec();
    f.extend([ItemFields::CanDelete, ItemFields::CanDownload]);
    Some(f)
}

fn images3() -> Option<Vec<ImageType>> {
    Some(vec![ImageType::Primary, ImageType::Backdrop, ImageType::Thumb])
}

fn collection(v: &BaseItemDto) -> Option<&str> {
    v.collection_type.as_ref().map(|c| c.as_str())
}

/// Load one section; `latestmedia` expands to one row per library (the page asks for each library
/// on its own, see [`parts`]). An empty list is a section with nothing to show, not a failed one.
pub async fn load(api: &Client, kind: &SectionKind, views: &[BaseItemDto], s: &HomeSettings) -> jellyfin_api::Result<Vec<Row>> {
    let rows = load_inner(api, kind, views, s).await?;
    Ok(rows.into_iter().filter(|r| r.style != RowStyle::Cards || !r.items.is_empty()).collect())
}

/// What the page asks for at once: a section, or one library of "Recently added".
#[derive(Debug, Clone)]
pub struct Part {
    pub kind: SectionKind,
    pub views: Vec<BaseItemDto>,
}

/// What a part has answered so far.
#[derive(Debug, Clone)]
pub enum Answer {
    Waiting,
    Rows(Vec<Row>),
    Failed,
}

pub fn parts(kinds: &[SectionKind], views: &[BaseItemDto], s: &HomeSettings) -> Vec<Part> {
    let mut out = Vec::new();
    for kind in kinds {
        match kind {
            SectionKind::None => {}
            SectionKind::LatestMedia => out.extend(views.iter().filter(|v| has_latest(v, s)).map(|v| Part { kind: kind.clone(), views: vec![v.clone()] })),
            _ => out.push(Part { kind: kind.clone(), views: views.to_vec() }),
        }
    }
    out
}

impl Part {
    /// Whether the row with this id is this part's.
    pub fn owns(&self, row: &str) -> bool {
        match &self.kind {
            SectionKind::SmallLibraryTiles => row == "smalllibrarytiles",
            SectionKind::LibraryButtons => row == "librarybuttons",
            SectionKind::ActiveRecordings => row == "activerecordings",
            SectionKind::Resume("Audio") => row == "resumeaudio",
            SectionKind::Resume("Book") => row == "resumebook",
            SectionKind::Resume(_) => row == "resume",
            SectionKind::NextUp => row == "nextup",
            SectionKind::LatestMedia => self.views.iter().any(|v| v.id.as_deref().is_some_and(|id| row.strip_prefix("latest-") == Some(id))),
            SectionKind::LiveTv => row.starts_with("livetv-"),
            SectionKind::None => false,
        }
    }
}

/// The rows of a page that had none, in order: down to the first part without an answer, so that
/// nothing moves down later; with `all` whatever is there.
pub fn arrived(answers: &[Answer], all: bool) -> Vec<Row> {
    let mut out = Vec::new();
    for a in answers {
        match a {
            Answer::Rows(r) => out.extend(r.iter().cloned()),
            Answer::Waiting if !all => break,
            Answer::Waiting | Answer::Failed => {}
        }
    }
    out
}

/// The rows after a refresh, in order. A part that failed keeps the rows it had, one that
/// answered with nothing loses its row.
pub fn refreshed(parts: &[Part], answers: &[Answer], old: &[Row]) -> Vec<Row> {
    let mut out = Vec::new();
    for (p, a) in parts.iter().zip(answers) {
        match a {
            Answer::Rows(r) => out.extend(r.iter().cloned()),
            Answer::Waiting | Answer::Failed => out.extend(old.iter().filter(|r| p.owns(&r.id)).cloned()),
        }
    }
    out
}

/// Whether the rows `new` can replace `old` without moving what is on screen: at the top of the
/// page, or when they only follow after it.
pub fn goes_in(old: &[&str], new: &[&str], at_top: bool) -> bool {
    at_top || new.starts_with(old)
}

/// Libraries with a "Recently added" row.
fn has_latest(v: &BaseItemDto, s: &HomeSettings) -> bool {
    let id = v.id.clone().unwrap_or_default();
    !s.latest_excludes.contains(&id) && !matches!(collection(v), Some("playlists" | "livetv" | "boxsets" | "channels" | "folders"))
}

async fn load_inner(api: &Client, kind: &SectionKind, views: &[BaseItemDto], s: &HomeSettings) -> jellyfin_api::Result<Vec<Row>> {
    if *kind == SectionKind::LatestMedia {
        let mut rows = Vec::new();
        for v in views.iter().filter(|v| has_latest(v, s)) {
            let v = std::slice::from_ref(v);
            rows.extend(rows_of(kind, v, s, ask(api, kind, v, s).await?));
        }
        return Ok(rows);
    }
    Ok(rows_of(kind, views, s, ask(api, kind, views, s).await?))
}

/// What the server has for a section; "Recently added" is asked for one library.
async fn ask(api: &Client, kind: &SectionKind, views: &[BaseItemDto], s: &HomeSettings) -> jellyfin_api::Result<Vec<BaseItemDto>> {
    let uid = Some(s.user_id.clone());
    let found = match kind {
        SectionKind::None | SectionKind::SmallLibraryTiles | SectionKind::LibraryButtons => None,
        SectionKind::ActiveRecordings => api.get_recordings(&recordings_params(s.user_id.clone(), true, true)).await?.items,
        SectionKind::Resume(media) => {
            let params = GetResumeItemsParams {
                user_id: uid,
                limit: Some(12),
                fields: fields(&[ItemFields::PrimaryImageAspectRatio]),
                image_type_limit: Some(1),
                enable_image_types: images3(),
                enable_total_record_count: Some(false),
                media_types: Some(vec![media_type(media)]),
                ..Default::default()
            };
            api.get_resume_items(&params).await?.items
        }
        SectionKind::NextUp => {
            let mut p = next_up_params(uid, s, 24);
            p.fields = fields(&[ItemFields::PrimaryImageAspectRatio, ItemFields::DateCreated, ItemFields::Path, ItemFields::MediaSourceCount]);
            p.enable_image_types = images3();
            api.get_next_up(&p).await?.items
        }
        SectionKind::LatestMedia => {
            let Some(v) = views.first() else { return Ok(Vec::new()) };
            let params = GetLatestMediaParams {
                user_id: uid,
                parent_id: v.id.clone(),
                limit: Some(if collection(v) == Some("music") { 30 } else { 16 }),
                fields: fields(&[ItemFields::PrimaryImageAspectRatio, ItemFields::Path]),
                image_type_limit: Some(1),
                enable_image_types: images3(),
                ..Default::default()
            };
            Some(api.get_latest_media(&params).await?)
        }
        SectionKind::LiveTv => {
            if !s.live_tv_access {
                return Ok(Vec::new());
            }
            let base = GetRecommendedProgramsParams {
                user_id: uid,
                is_airing: Some(true),
                image_type_limit: Some(1),
                enable_image_types: Some(vec![ImageType::Primary, ImageType::Thumb, ImageType::Backdrop]),
                enable_total_record_count: Some(false),
                fields: fields(&[ItemFields::ChannelInfo, ItemFields::PrimaryImageAspectRatio]),
                ..Default::default()
            };
            let probe = api.get_recommended_programs(&GetRecommendedProgramsParams { limit: Some(1), ..base.clone() }).await?;
            if probe.items.as_ref().is_none_or(|i| i.is_empty()) {
                return Ok(Vec::new());
            }
            api.get_recommended_programs(&GetRecommendedProgramsParams { limit: Some(24), ..base }).await?.items
        }
    };
    Ok(found.unwrap_or_default())
}

fn media_type(of_resume: &str) -> MediaType {
    match of_resume {
        "Audio" => MediaType::Audio,
        "Book" => MediaType::Book,
        _ => MediaType::Video,
    }
}

/// The rows of a section with what the server has for it ("Recently added": of one library).
pub(super) fn rows_of(kind: &SectionKind, views: &[BaseItemDto], s: &HomeSettings, items: Vec<BaseItemDto>) -> Vec<Row> {
    match kind {
        SectionKind::None => Vec::new(),
        SectionKind::SmallLibraryTiles => vec![Row {
            id: "smalllibrarytiles".into(),
            title_key: "HeaderMyMedia",
            title_args: vec![],
            title_link: None,
            style: RowStyle::Cards,
            items: views.to_vec(),
            card: CardOptions {
                shape: CardShape::OverflowBackdrop,
                show_title: true,
                center_text: true,
                lines: 1,
                overlay_text: false,
                ..Default::default()
            },
            follows_library: false,
            parent_id: None,
            click: RowClick::Link,
        }],
        SectionKind::LibraryButtons => vec![Row {
            id: "librarybuttons".into(),
            title_key: "HeaderMyMedia",
            title_args: vec![],
            title_link: None,
            style: RowStyle::Buttons,
            items: views.to_vec(),
            card: CardOptions::default(),
            follows_library: false,
            parent_id: None,
            click: RowClick::Link,
        }],
        SectionKind::ActiveRecordings => vec![recordings_row(items, true)],
        SectionKind::Resume(media) => {
            let mt = media_type(media);
            let (key, id) = match mt {
                MediaType::Audio => ("HeaderContinueListening", "resumeaudio"),
                MediaType::Book => ("HeaderContinueReading", "resumebook"),
                _ => ("HeaderContinueWatching", "resume"),
            };
            vec![Row {
                id: id.into(),
                title_key: key,
                title_args: vec![],
                title_link: None,
                style: RowStyle::Cards,
                items,
                card: CardOptions {
                    shape: if mt == MediaType::Book { CardShape::OverflowPortrait } else { CardShape::OverflowBackdrop },
                    prefer_thumb: PreferThumb::Yes,
                    inherit_thumb: !s.use_episode_images,
                    show_title: true,
                    show_parent_title: true,
                    show_year: true,
                    lines: 2,
                    center_text: true,
                    overlay_play_button: true,
                    context: Some("home".into()),
                    ..Default::default()
                },
                follows_library: false,
                parent_id: None,
                click: RowClick::Link,
            }]
        }
        SectionKind::NextUp => {
            vec![Row {
                id: "nextup".into(),
                title_key: "NextUp",
                title_args: vec![],
                title_link: Some(Route::parse("list?type=nextup")),
                style: RowStyle::Cards,
                items,
                card: CardOptions {
                    shape: CardShape::OverflowBackdrop,
                    prefer_thumb: PreferThumb::Yes,
                    inherit_thumb: !s.use_episode_images,
                    show_title: true,
                    show_parent_title: true,
                    lines: 2,
                    center_text: true,
                    overlay_play_button: true,
                    context: Some("home".into()),
                    ..Default::default()
                },
                follows_library: false,
                parent_id: None,
                click: RowClick::Link,
            }]
        }
        SectionKind::LatestMedia => {
            let Some(v) = views.first() else { return Vec::new() };
            let id = v.id.clone().unwrap_or_default();
            vec![Row {
                id: format!("latest-{id}"),
                title_key: "LatestFromLibrary",
                title_args: vec![v.name.clone().unwrap_or_default()],
                // The library's "latest" tab (`getRouteUrl(item, { section: 'latest' })`).
                title_link: Some(route::route_for_item_with(v, &route::ItemRouteOptions { section: Some("latest".into()), ..Default::default() })),
                style: RowStyle::Cards,
                items,
                card: latest_card_options(collection(v)),
                follows_library: true,
                parent_id: Some(id),
                click: RowClick::Link,
            }]
        }
        SectionKind::LiveTv => {
            if items.is_empty() {
                return Vec::new();
            }
            vec![
                Row {
                    id: "livetv-buttons".into(),
                    title_key: "LiveTV",
                    title_args: vec![],
                    title_link: None,
                    style: RowStyle::LiveTvButtons,
                    items: vec![],
                    card: CardOptions::default(),
                    follows_library: false,
                    parent_id: None,
                    click: RowClick::Link,
                },
                Row {
                    id: "livetv-onnow".into(),
                    title_key: "HeaderOnNow",
                    title_args: vec![],
                    title_link: Some(Route::parse("list?type=Programs&IsAiring=true")),
                    style: RowStyle::Cards,
                    items,
                    card: CardOptions {
                        shape: CardShape::AutoOverflow,
                        default_shape: Some(CardShape::OverflowBackdrop),
                        prefer_thumb: PreferThumb::Auto,
                        inherit_thumb: false,
                        show_title: false,
                        show_parent_title: true,
                        show_air_time: true,
                        show_air_end_time: true,
                        lines: 3,
                        cover_image: true,
                        overlay_play_button: true,
                        center_text: true,
                        ..Default::default()
                    },
                    follows_library: false,
                    parent_id: None,
                    click: RowClick::Link,
                },
            ]
        }
    }
}

/// `GET /LiveTv/Recordings` of `activeRecordings.ts` (SHELL-080, LTV-171): in-progress recordings
/// (`active_only`) or the latest recordings that are not library items; 12 with overflow, else 5.
pub fn recordings_params(user_id: String, active_only: bool, overflow: bool) -> GetRecordingsParams {
    GetRecordingsParams {
        user_id: Some(user_id),
        limit: Some(if overflow { 12 } else { 5 }),
        fields: fields(&[ItemFields::PrimaryImageAspectRatio]),
        enable_total_record_count: Some(false),
        is_in_progress: active_only.then_some(true),
        is_library_item: (!active_only).then_some(false),
        ..Default::default()
    }
}

/// The recordings row (`getLatestRecordingItemsHtml`): active recordings have a centred play
/// button, an overlay "more" button and no click action; latest recordings an overlay play button.
pub fn recordings_row(items: Vec<BaseItemDto>, active_only: bool) -> Row {
    Row {
        id: if active_only { "activerecordings" } else { "latestrecordings" }.into(),
        title_key: if active_only { "HeaderActiveRecordings" } else { "HeaderLatestRecordings" },
        title_args: vec![],
        title_link: None,
        style: RowStyle::Cards,
        items,
        card: CardOptions {
            shape: CardShape::AutoOverflow,
            prefer_thumb: PreferThumb::Yes,
            show_title: true,
            show_parent_title: true,
            show_year: true,
            lines: 2,
            center_text: true,
            cover_image: true,
            overlay_text: false,
            overlay_play_button: !active_only,
            overlay_more_button: active_only,
            ..Default::default()
        },
        follows_library: false,
        parent_id: None,
        click: if active_only { RowClick::None } else { RowClick::Link },
    }
}

/// Whether a `LibraryChanged` message refreshes a row (`emby-itemscontainer` onLibraryChanged,
/// SHELL-074): only rows monitoring library changes, when items were added or removed and the
/// row has no parent or its parent is one of the changed folders.
pub fn library_change_affects(row: &Row, data: &serde_json::Value) -> bool {
    if !row.follows_library {
        return false;
    }
    let list = |k: &str| -> Vec<String> {
        data.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
    };
    if list("ItemsAdded").is_empty() && list("ItemsRemoved").is_empty() {
        return false;
    }
    let Some(parent) = &row.parent_id else { return true };
    ["FoldersAddedTo", "FoldersRemovedFrom", "CollectionFolders"].iter().any(|k| list(k).iter().any(|f| f == parent))
}

/// Patch the user data of every card showing an item of a `UserDataChanged` message (in-place
/// indicator update, SHELL-074). Returns true when something changed.
pub fn apply_user_data(rows: &mut [Row], user_id: &str, msg: &serde_json::Value) -> bool {
    let (uid, changes) = events::parse_user_data(msg);
    // (A change made here names only what it changed.)
    uid.as_deref() == Some(user_id)
        && rows.iter_mut().flat_map(|r| r.items.iter_mut()).fold(false, |any, item| changes.iter().fold(any, |hit, c| events::apply_user_data(item, c) || hit))
}

/// A Live TV timer websocket message (`TimerCreated`, `TimerCancelled`, `SeriesTimerCancelled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerEvent {
    Created,
    Cancelled,
    SeriesCancelled,
}

/// Update the recording indicators of the cards in place (`cardBuilder.onTimerCreated` /
/// `onTimerCancelled` / `onSeriesTimerCancelled`, SHELL-074). Returns true when a card changed.
pub fn apply_timer_event(rows: &mut [Row], event: TimerEvent, msg: &serde_json::Value) -> bool {
    let data = msg.get("Data").unwrap_or(msg);
    let s = |k: &str| data.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let mut changed = false;
    for item in rows.iter_mut().flat_map(|r| r.items.iter_mut()) {
        match event {
            TimerEvent::Created => {
                if s("ProgramId").is_some() && item.id == s("ProgramId") {
                    // The timer id may be missing (not every tuner provider has one).
                    item.timer_id = Some(s("Id").unwrap_or_default());
                    changed = true;
                }
            }
            TimerEvent::Cancelled => {
                if s("Id").is_some() && item.timer_id == s("Id") {
                    item.timer_id = None;
                    changed = true;
                }
            }
            TimerEvent::SeriesCancelled => {
                if s("Id").is_some() && item.series_timer_id == s("Id") {
                    item.series_timer_id = None;
                    item.timer_id = None;
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Whether a home with these sections is read again (after 10 s) on `UserDataChanged`. The
/// sections, not the rows: what was begun for the first time brings a row that is not there yet.
pub fn user_data_affects(kinds: &[SectionKind]) -> bool {
    kinds.iter().any(|k| matches!(k, SectionKind::Resume(_) | SectionKind::NextUp))
}

/// Latest-row card options per library type (SHELL-087).
pub fn latest_card_options(ct: Option<&str>) -> CardOptions {
    let shape = match ct {
        Some("movies" | "books" | "tvshows") => CardShape::OverflowPortrait,
        Some("music" | "homevideos") => CardShape::OverflowSquare,
        _ => CardShape::OverflowBackdrop,
    };
    let prefer_thumb = if matches!(ct, Some("movies" | "tvshows" | "music")) { PreferThumb::No } else { PreferThumb::Auto };
    CardOptions {
        shape,
        prefer_thumb,
        prefer_parent_poster: true,
        show_unplayed_indicator: false,
        show_child_count_indicator: true,
        show_title: ct != Some("photos"),
        show_year: matches!(ct, Some("movies" | "tvshows") | None),
        show_parent_title: matches!(ct, Some("music" | "tvshows") | None),
        lines: 2,
        center_text: true,
        overlay_play_button: ct != Some("photos"),
        context: Some("home".into()),
        ..Default::default()
    }
}

/// Resolve the user's ten slots into section kinds (SHELL-070…SHELL-072).
pub fn sections_from_settings(slots: &[String]) -> Vec<SectionKind> {
    slots.iter().map(|s| SectionKind::parse(s)).collect()
}

/// Whether a collection type is excluded from "My Media" by type (SHELL-096 helpers).
pub fn is_my_media_toggleable(ct: Option<&CollectionType>) -> bool {
    matches!(ct, Some(CollectionType::Boxsets) | Some(CollectionType::Playlists))
}

// ---------------------------------------------------------------------------------------------
// Spotlight (Marquee "Home" 1): the first Continue Watching video, else the first Next up episode,
// else the newest addition.
// ---------------------------------------------------------------------------------------------

/// Text of the spotlight hero, derived from its item (pure, testable).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpotlightInfo {
    /// Label above the title (translation key).
    pub eyebrow_key: &'static str,
    /// Display title: the series name for an episode, else the item name.
    pub title: String,
    /// The episode name (episodes only).
    pub subtitle: String,
    /// Meta items: (kind, text) with kind "text" | "rating" | "star" | "critic".
    pub meta: Vec<(&'static str, String)>,
    pub overview: String,
    pub resume: bool,
    /// The button's text when it names the episode ("Play S2 E6"); "" = Resume / Play.
    pub play_text: String,
    /// Watch progress 0..1, negative = none.
    pub progress: f32,
    /// Ticks left to watch (resumable items only).
    pub remaining_ticks: Option<i64>,
}

/// Next up as the home row asks for it; the spotlight asks the same way, so that it never names
/// an episode the row does not have.
fn next_up_params(user_id: Option<String>, s: &HomeSettings, limit: i32) -> GetNextUpParams {
    let cutoff = (Utc::now() - Duration::days(s.max_days_for_next_up.max(0))).format("%Y-%m-%dT00:00:00.000Z").to_string();
    GetNextUpParams {
        user_id,
        limit: Some(limit),
        image_type_limit: Some(1),
        enable_total_record_count: Some(false),
        next_up_date_cutoff: Some(cutoff),
        enable_resumable: Some(false),
        enable_rewatching: Some(s.enable_rewatching),
        ..Default::default()
    }
}

/// Where the spotlight item comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum From {
    Resume,
    NextUp,
    Newest,
}

/// Fields the spotlight needs on top of the card fields.
fn spotlight_fields() -> Option<Vec<ItemFields>> {
    fields(&[ItemFields::Overview, ItemFields::PrimaryImageAspectRatio, ItemFields::Genres])
}

fn spotlight_images() -> Option<Vec<ImageType>> {
    Some(vec![ImageType::Primary, ImageType::Backdrop, ImageType::Thumb, ImageType::Logo])
}

/// The spotlight item: the first resumable video, else the first Next up episode (each only when
/// its section is on the page), else the newest movie or series that has a backdrop; or what the
/// user wants there instead. The flag says whether a request before the answer failed: what is shown
/// already is then as good.
pub async fn load_spotlight(api: &Client, user_id: &str, kinds: &[SectionKind], s: &HomeSettings) -> (Option<(BaseItemDto, From)>, bool) {
    use jellyfin_api::generated::api::GetItemsParams;
    use jellyfin_api::models::{BaseItemKind, ItemSortBy, SortOrder};
    let uid = Some(user_id.to_string());
    match s.banner {
        HomeBanner::Continue => {}
        HomeBanner::Newest => return newest(api, uid).await,
        HomeBanner::Off => return (None, false),
    }
    let mut failed = false;
    if kinds.contains(&SectionKind::Resume("Video")) {
        let r = api
            .get_resume_items(&GetResumeItemsParams {
                user_id: uid.clone(),
                limit: Some(1),
                fields: spotlight_fields(),
                image_type_limit: Some(1),
                enable_image_types: spotlight_images(),
                enable_total_record_count: Some(false),
                media_types: Some(vec![MediaType::Video]),
                ..Default::default()
            })
            .await;
        match r {
            Ok(r) => {
                if let Some(item) = r.items.and_then(|v| v.into_iter().next()) {
                    return (Some((item, From::Resume)), failed);
                }
            }
            Err(e) => {
                log::warn!("home spotlight (resume): {e}");
                failed = true;
            }
        }
    }
    if kinds.contains(&SectionKind::NextUp) {
        let mut p = next_up_params(uid.clone(), s, 1);
        p.fields = spotlight_fields();
        p.enable_image_types = spotlight_images();
        match api.get_next_up(&p).await {
            Ok(r) => {
                if let Some(item) = r.items.and_then(|v| v.into_iter().next()) {
                    return (Some((item, From::NextUp)), failed);
                }
            }
            Err(e) => {
                log::warn!("home spotlight (next up): {e}");
                failed = true;
            }
        }
    }
    let r = api
        .get_items(&GetItemsParams {
            user_id: uid,
            sort_by: Some(vec![ItemSortBy::DateCreated]),
            sort_order: Some(vec![SortOrder::Descending]),
            include_item_types: Some(vec![BaseItemKind::Movie, BaseItemKind::Series]),
            recursive: Some(true),
            limit: Some(1),
            image_types: Some(vec![ImageType::Backdrop]),
            fields: spotlight_fields(),
            image_type_limit: Some(1),
            enable_image_types: spotlight_images(),
            enable_total_record_count: Some(false),
            ..Default::default()
        })
        .await;
    match r {
        Ok(r) => (r.items.and_then(|v| v.into_iter().next()).map(|i| (i, From::Newest)), failed),
        Err(e) => {
            log::warn!("home spotlight (latest): {e}");
            (None, true)
        }
    }
}

/// The newest film or series that has a backdrop, asked for as the rows with what is new are: what
/// the user left out of those is not here either.
async fn newest(api: &Client, user_id: Option<String>) -> (Option<(BaseItemDto, From)>, bool) {
    use jellyfin_api::models::BaseItemKind;
    let params = GetLatestMediaParams {
        user_id,
        include_item_types: Some(vec![BaseItemKind::Movie, BaseItemKind::Series]),
        limit: Some(16),
        fields: spotlight_fields(),
        image_type_limit: Some(1),
        enable_image_types: spotlight_images(),
        ..Default::default()
    };
    match api.get_latest_media(&params).await {
        Ok(items) => {
            let wide = |i: &BaseItemDto| i.backdrop_image_tags.as_ref().is_some_and(|tags| !tags.is_empty());
            (items.into_iter().find(wide).map(|i| (i, From::Newest)), false)
        }
        Err(e) => {
            log::warn!("home spotlight (newest): {e}");
            (None, true)
        }
    }
}

/// Build the spotlight text for `item`.
pub fn spotlight_info(item: &BaseItemDto, from: From, c: &mediainfo::Ctx) -> SpotlightInfo {
    use mediainfo::{Chip, Options, primary};
    use jellyfin_api::models::BaseItemKind as K;
    let episode = item.r#type == Some(K::Episode);
    let name = item.name.clone().unwrap_or_default();
    let (title, subtitle) = match (episode, item.series_name.clone().filter(|s| !s.is_empty())) {
        (true, Some(series)) => (series, name),
        _ => (name, String::new()),
    };
    let mut meta: Vec<(&'static str, String)> = Vec::new();
    if episode
        && let (Some(s), Some(e)) = (item.parent_index_number, item.index_number) {
            meta.push(("text", format!("S{s}:E{e}")));
        }
    let o = Options {
        original_air_date: false,
        program_indicator: false,
        episode_title: false,
        container: false,
        subtitles: false,
        ends_at: false,
        ..Default::default()
    };
    for chip in primary(item, o, c) {
        match chip {
            Chip::Text(t) => meta.push(("text", t)),
            Chip::OfficialRating(t) => meta.push(("rating", t)),
            Chip::Star(t) => meta.push(("star", t)),
            Chip::Critic { value, .. } => meta.push(("critic", value.to_string())),
            _ => {}
        }
    }
    let ud = item.user_data.as_ref();
    let position = ud.and_then(|u| u.playback_position_ticks).filter(|t| *t > 0);
    let runtime = item.run_time_ticks.filter(|t| *t > 0);
    let resume = from != From::Newest && position.is_some();
    let (progress, remaining_ticks) = match (resume, position, runtime) {
        (true, Some(p), Some(r)) => ((p as f64 / r as f64).clamp(0.0, 1.0) as f32, Some((r - p).max(0))),
        _ => (-1.0, None),
    };
    SpotlightInfo {
        eyebrow_key: match from {
            From::Resume => "HeaderContinueWatching",
            From::NextUp => "NextUp",
            From::Newest => "HeaderLatestMedia",
        },
        play_text: match from {
            From::NextUp => media_rules::play::play_label(Some(&media_rules::play::PlayTarget::new(item.clone())), false, c.tr_args).0,
            _ => String::new(),
        },
        title,
        subtitle,
        meta,
        overview: text::plain_text(item.overview.as_deref().unwrap_or_default()).split_whitespace().collect::<Vec<_>>().join(" "),
        resume,
        progress,
        remaining_ticks,
    }
}

/// The texts of an episode whose title is hidden: `covered` is the item as it may be shown.
pub fn cover_spotlight(info: &mut SpotlightInfo, covered: &BaseItemDto) {
    let title = covered.name.clone().unwrap_or_default();
    // (Without the name of its series the episode is the title.)
    *(if covered.series_name.as_ref().is_some_and(|s| !s.is_empty()) { &mut info.subtitle } else { &mut info.title }) = title;
    info.overview = covered.overview.clone().unwrap_or_default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_slots() {
        let slots: Vec<String> =
            ["smalllibrarytiles", "resume", "resumeaudio", "resumebook", "livetv", "nextup", "latestmedia", "none", "x", ""]
                .iter()
                .map(|s| s.to_string())
                .collect();
        let k = sections_from_settings(&slots);
        assert_eq!(k[1], SectionKind::Resume("Video"));
        assert_eq!(k[3], SectionKind::Resume("Book"));
        assert_eq!(k[8], SectionKind::None);
    }

    fn row(id: &str, follows_library: bool, parent: Option<&str>, items: &[&str]) -> Row {
        Row {
            id: id.into(),
            title_key: "X",
            title_args: vec![],
            title_link: None,
            style: RowStyle::Cards,
            items: items.iter().map(|i| BaseItemDto { id: Some((*i).into()), ..Default::default() }).collect(),
            card: CardOptions::default(),
            follows_library,
            parent_id: parent.map(Into::into),
            click: RowClick::Link,
        }
    }

    fn ids(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.id.as_str()).collect()
    }

    fn library(id: &str, ct: Option<CollectionType>) -> BaseItemDto {
        BaseItemDto { id: Some(id.into()), collection_type: ct, ..Default::default() }
    }

    #[test]
    fn every_library_is_a_part_of_its_own() {
        let views = [library("m", Some(CollectionType::Movies)), library("p", Some(CollectionType::Playlists)), library("t", Some(CollectionType::Tvshows)), library("x", None)];
        let s = HomeSettings { latest_excludes: vec!["x".into()], ..Default::default() };
        let p = parts(&[SectionKind::Resume("Video"), SectionKind::None, SectionKind::LatestMedia, SectionKind::LiveTv], &views, &s);
        assert_eq!(p.len(), 4);
        let owner = |row: &str| p.iter().position(|x| x.owns(row));
        assert_eq!(owner("resume"), Some(0));
        assert_eq!(owner("latest-m"), Some(1));
        assert_eq!(owner("latest-t"), Some(2));
        assert_eq!(owner("latest-x"), None);
        assert_eq!(owner("livetv-onnow"), Some(3));
        assert_eq!(owner("resumeaudio"), None);
    }

    #[test]
    fn first_rows_wait_for_the_ones_above() {
        let r = |id: &str| Answer::Rows(vec![row(id, false, None, &["a"])]);
        let a = [r("resume"), Answer::Failed, Answer::Rows(vec![]), r("nextup"), Answer::Waiting, r("latest-m")];
        assert_eq!(ids(&arrived(&a, false)), ["resume", "nextup"]);
        assert_eq!(ids(&arrived(&a, true)), ["resume", "nextup", "latest-m"]);
        assert!(arrived(&[Answer::Waiting, r("nextup")], false).is_empty());
    }

    #[test]
    fn a_refresh_keeps_failed_rows_and_drops_empty_ones() {
        let old: Vec<Row> = ["resume", "nextup", "latest-m", "latest-t"].iter().map(|i| row(i, false, None, &["old"])).collect();
        let views = [library("m", Some(CollectionType::Movies)), library("t", Some(CollectionType::Tvshows))];
        let p = parts(&[SectionKind::Resume("Video"), SectionKind::NextUp, SectionKind::LatestMedia], &views, &HomeSettings::default());
        let a = [Answer::Rows(vec![]), Answer::Failed, Answer::Rows(vec![row("latest-m", false, None, &["new"])]), Answer::Failed];
        let new = refreshed(&p, &a, &old);
        assert_eq!(ids(&new), ["nextup", "latest-m", "latest-t"]);
        assert_eq!(new[1].items[0].id.as_deref(), Some("new"));
        assert_eq!(new[2].items[0].id.as_deref(), Some("old"));
    }

    #[test]
    fn late_rows_do_not_move_what_is_read() {
        assert!(goes_in(&["a", "c"], &["a", "b", "c"], true));
        assert!(!goes_in(&["a", "c"], &["a", "b", "c"], false));
        assert!(goes_in(&["a", "c"], &["a", "c", "d"], false));
        assert!(goes_in(&[], &["a"], false));
        assert!(!goes_in(&["a", "c"], &["c"], false));
    }

    #[test]
    fn recordings_rows() {
        let p = recordings_params("u".into(), true, true);
        assert_eq!((p.limit, p.is_in_progress, p.is_library_item), (Some(12), Some(true), None));
        let p = recordings_params("u".into(), false, false);
        assert_eq!((p.limit, p.is_in_progress, p.is_library_item), (Some(5), None, Some(false)));
        let a = recordings_row(vec![], true);
        assert_eq!((a.title_key, a.click), ("HeaderActiveRecordings", RowClick::None));
        assert!(a.card.overlay_more_button && !a.card.overlay_play_button);
        let l = recordings_row(vec![], false);
        assert_eq!((l.title_key, l.click), ("HeaderLatestRecordings", RowClick::Link));
        assert!(l.card.overlay_play_button);
    }

    #[test]
    fn what_a_change_brings_up_to_date() {
        let latest = row("latest-m", true, Some("m"), &[]);
        let resume = row("resume", false, None, &["a", "b"]);
        let msg = serde_json::json!({ "ItemsAdded": ["x"], "FoldersAddedTo": ["m"] });
        assert!(library_change_affects(&latest, &msg));
        assert!(!library_change_affects(&latest, &serde_json::json!({ "ItemsAdded": ["x"], "FoldersAddedTo": ["o"] })));
        assert!(!library_change_affects(&latest, &serde_json::json!({ "ItemsUpdated": ["x"], "FoldersAddedTo": ["m"] })));
        assert!(!library_change_affects(&resume, &msg));
        assert!(user_data_affects(&[SectionKind::LatestMedia, SectionKind::NextUp]));
        assert!(!user_data_affects(&[SectionKind::LatestMedia, SectionKind::SmallLibraryTiles]));
    }

    #[test]
    fn user_data_patches_cards() {
        let mut rows = vec![row("resume", false, None, &["a", "b"]), row("nextup", false, None, &["b"])];
        let msg = serde_json::json!({ "UserId": "u", "UserDataList": [{ "ItemId": "b", "Played": true, "IsFavorite": true, "Key": "k" }] });
        assert!(!apply_user_data(&mut rows, "other", &msg));
        assert!(apply_user_data(&mut rows, "u", &msg));
        assert_eq!(rows[0].items[1].user_data.as_ref().and_then(|u| u.played), Some(true));
        assert_eq!(rows[1].items[0].user_data.as_ref().and_then(|u| u.is_favorite), Some(true));
        assert!(rows[0].items[0].user_data.is_none());
    }

    #[test]
    fn timer_indicators() {
        let mut rows = vec![row("livetv-onnow", false, None, &["p1", "p2"])];
        let created = serde_json::json!({ "Data": { "Id": "t1", "ProgramId": "p1" } });
        assert!(apply_timer_event(&mut rows, TimerEvent::Created, &created));
        assert_eq!(rows[0].items[0].timer_id.as_deref(), Some("t1"));
        assert!(rows[0].items[1].timer_id.is_none());
        assert!(!apply_timer_event(&mut rows, TimerEvent::Cancelled, &serde_json::json!({ "Id": "other" })));
        assert!(apply_timer_event(&mut rows, TimerEvent::Cancelled, &serde_json::json!({ "Id": "t1" })));
        assert!(rows[0].items[0].timer_id.is_none());
        rows[0].items[1].series_timer_id = Some("s".into());
        rows[0].items[1].timer_id = Some("t2".into());
        assert!(apply_timer_event(&mut rows, TimerEvent::SeriesCancelled, &serde_json::json!({ "Id": "s" })));
        assert!(rows[0].items[1].timer_id.is_none() && rows[0].items[1].series_timer_id.is_none());
    }

    fn spot_ctx<R>(f: impl FnOnce(&mediainfo::Ctx) -> R) -> R {
        let tr = |k: &str| k.to_string();
        let tr_args = |k: &str, a: &[&str]| format!("{k}:{}", a.join(","));
        let gi = |_: &str| false;
        f(&mediainfo::Ctx { tr: &tr, tr_args: &tr_args, locale: "en-US", now: Utc::now(), guide_indicator: &gi })
    }

    #[test]
    fn spotlight_episode_resume() {
        use jellyfin_api::models::{BaseItemKind, UserItemDataDto};
        let item = BaseItemDto {
            id: Some("e".into()),
            name: Some("Pilot".into()),
            series_name: Some("The Show".into()),
            r#type: Some(BaseItemKind::Episode),
            parent_index_number: Some(1),
            index_number: Some(3),
            run_time_ticks: Some(36_000_000_000),
            overview: Some("Line one\n\nline   two".into()),
            user_data: Some(UserItemDataDto { playback_position_ticks: Some(9_000_000_000), ..Default::default() }),
            ..Default::default()
        };
        let s = spot_ctx(|c| spotlight_info(&item, From::Resume, c));
        assert_eq!((s.title.as_str(), s.subtitle.as_str()), ("The Show", "Pilot"));
        assert_eq!(s.meta.first(), Some(&("text", "S1:E3".to_string())));
        assert!(s.meta.iter().any(|(k, t)| *k == "text" && t == "1h 0m"));
        assert!(s.resume);
        assert!((s.progress - 0.25).abs() < 1e-6);
        assert_eq!(s.remaining_ticks, Some(27_000_000_000));
        assert_eq!(s.overview, "Line one line two");
        assert_eq!((s.eyebrow_key, s.play_text.as_str()), ("HeaderContinueWatching", ""));
        // The next episode is named on the button.
        let next = BaseItemDto { user_data: None, ..item };
        let s = spot_ctx(|c| spotlight_info(&next, From::NextUp, c));
        assert_eq!((s.eyebrow_key, s.play_text.as_str(), s.resume), ("NextUp", "PlayEpisodeCode:1,3", false));
    }

    #[test]
    fn spotlight_movie_latest() {
        use jellyfin_api::models::BaseItemKind;
        let item = BaseItemDto {
            name: Some("Film".into()),
            r#type: Some(BaseItemKind::Movie),
            production_year: Some(2021),
            official_rating: Some("PG-13".into()),
            community_rating: Some(7.44),
            critic_rating: Some(91.0),
            run_time_ticks: Some(72_000_000_000),
            ..Default::default()
        };
        let s = spot_ctx(|c| spotlight_info(&item, From::Newest, c));
        assert_eq!(s.title, "Film");
        assert!(s.subtitle.is_empty());
        let kinds: Vec<&str> = s.meta.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, ["text", "text", "rating", "star", "critic"]);
        assert_eq!(s.meta[2].1, "PG-13");
        assert!(!s.resume && s.progress < 0.0 && s.remaining_ticks.is_none());
        assert_eq!(s.eyebrow_key, "HeaderLatestMedia");
    }

    #[test]
    fn latest_options_per_type() {
        let m = latest_card_options(Some("movies"));
        assert_eq!(m.shape, CardShape::OverflowPortrait);
        assert!(m.show_year && !m.show_parent_title);
        let mu = latest_card_options(Some("music"));
        assert_eq!(mu.shape, CardShape::OverflowSquare);
        assert!(mu.show_parent_title && !mu.show_year);
        let p = latest_card_options(Some("photos"));
        assert!(!p.show_title && !p.overlay_play_button);
    }
}
