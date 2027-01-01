//! The home page and the libraries (PREF-047…PREF-091): what stands there, and in which order.

use chrono::Local;
use jellyfin_api::generated::api::{GetGroupingOptionsParams, GetUserViewsParams};
use jellyfin_api::models::{BaseItemDto, UserConfiguration};
use serde_json::Value;

use super::rows::{Group, Have, Item, Options, item, named, pick, switch};
use super::{Choice, Kind, Tab};
use crate::jellyfin::library::views::tab_label;
use crate::jellyfin::route::{LibraryKind, Route, route_for_item};
use crate::jellyfin::session::Session;
use crate::settings::app::AppSettings;
use crate::settings::user::{DEFAULT_HOME_SECTIONS, HomeBanner, UserSettings};
use crate::text::format::format_short_date;
use crate::text::normalize_locale;

/// A value and the key of its name.
const SECTIONS: [(&str, &str); 10] = [
    ("smalllibrarytiles", "HeaderMyMedia"),
    ("librarybuttons", "HeaderMyMediaSmall"),
    ("activerecordings", "HeaderActiveRecordings"),
    ("resume", "HeaderContinueWatching"),
    ("resumeaudio", "HeaderContinueListening"),
    ("resumebook", "HeaderContinueReading"),
    ("latestmedia", "HeaderLatestMedia"),
    ("nextup", "NextUp"),
    ("livetv", "LiveTV"),
    ("none", "None"),
];
const PAGE_SIZES: [i64; 6] = [0, 20, 50, 100, 200, 500];
const NEXT_UP_DAYS: [i64; 6] = [7, 30, 90, 180, 365, 1000];

/// What the server says about them, also about those that are left out of the home page.
pub struct Libraries {
    all: Vec<BaseItemDto>,
    /// Folders that can be shown together with others of their kind: id and name.
    groups: Vec<(String, String)>,
}

impl Libraries {
    pub async fn ask(session: &Session) -> jellyfin_api::Result<Self> {
        let user_id = Some(session.user_id());
        let views = GetUserViewsParams { user_id: user_id.clone(), include_hidden: Some(true), ..Default::default() };
        let groups = GetGroupingOptionsParams { user_id };
        let (all, groups) = tokio::try_join!(session.client.get_user_views(&views), session.client.get_grouping_options(&groups))?;
        let groups = groups.into_iter().filter_map(|g| Some((g.id?, g.name.unwrap_or_default()))).collect();
        Ok(Self { all: all.items.unwrap_or_default().into_iter().filter(|l| l.id.is_some()).collect(), groups })
    }

    /// As the user has them now, which the server may not know yet.
    fn ordered(&self, c: &UserConfiguration) -> Vec<&BaseItemDto> {
        let order = c.ordered_views.as_deref().unwrap_or_default();
        let mut all: Vec<&BaseItemDto> = self.all.iter().collect();
        all.sort_by_key(|l| order.iter().position(|id| Some(id) == l.id.as_ref()).unwrap_or(usize::MAX));
        all
    }
}

fn kind(library: &BaseItemDto) -> &str {
    library.collection_type.as_ref().map(|t| t.as_str()).unwrap_or_default()
}

fn is_channel(library: &BaseItemDto) -> bool {
    library.r#type.as_ref().is_some_and(|t| t.as_str() == "Channel")
}

/// These can be left out of the home page (PREF-087); the others are always there.
fn can_go(library: &BaseItemDto) -> bool {
    is_channel(library) || matches!(kind(library), "boxsets" | "playlists")
}

/// These have a row of their own with what is new (PREF-088).
fn has_news(library: &BaseItemDto) -> bool {
    !matches!(kind(library), "playlists" | "livetv" | "boxsets" | "channels")
}

fn with(list: Option<Vec<String>>, id: &str, on: bool) -> Vec<String> {
    let mut list = list.unwrap_or_default();
    list.retain(|i| i != id);
    if on {
        list.push(id.to_owned());
    }
    list
}

type List = fn(&mut UserConfiguration) -> &mut Option<Vec<String>>;

/// Whether a library is in one of the account's lists. `inside`: "on" means that it is.
fn listed(h: &Have, (of, id): (&str, &str), label: String, key: &'static str, list: List, inside: bool) -> Item {
    let has = list(&mut h.session.configuration()).iter().flatten().any(|i| i == id);
    let (session, of_id) = (h.session.clone(), id.to_owned());
    switch(&format!("{of}:{id}"), label, has == inside, move |on| {
        let new = with(list(&mut session.configuration()).take(), &of_id, on == inside);
        session.account.arrange(key, move |c| *list(c) = Some(new.clone()));
    })
}

pub fn home(h: &Have) -> Vec<Group> {
    let c = h.session.configuration();
    let sections = DEFAULT_HOME_SECTIONS.iter().enumerate().map(|(n, default)| {
        // What stands there without a choice is kept as an empty text (PREF-084).
        let kept = |section: &str| if section == *default { String::new() } else { section.to_owned() };
        let options: Options = SECTIONS.iter().map(|(section, key)| (kept(section), h.tr(key))).collect();
        let label = h.texts.tr_args("LabelHomeScreenSectionValue", &[&(n + 1).to_string()]);
        let set = h.on_user(move |u, v: String| u.set_home_section(n, &v));
        pick(&format!("homesection{n}"), label, options, &kept(&h.user().home_section(n)), move |v| set(v.to_owned()))
    });
    let banners = [(HomeBanner::Continue, "HeaderContinueWatching"), (HomeBanner::Newest, "HomeBannerNewest"), (HomeBanner::Off, "Off")];
    let banner = named(h.texts, ("homeBanner", "LabelHomeBanner"), &banners, h.user().home_banner(), h.on_user(UserSettings::set_home_banner));
    let mut first: Vec<Item> = std::iter::once(banner).chain(sections).collect();
    let account = h.session.account.clone();
    first.push(switch("hidePlayedInLatest", h.tr("HideWatchedContentFromLatestMedia"), c.hide_played_in_latest.unwrap_or(false), move |v| {
        account.arrange("hide watched", move |c| c.hide_played_in_latest = Some(v));
    }));
    first.push(switch("wideHome", h.tr("LabelWideHome"), h.app().wide_home(), h.on_app(AppSettings::set_wide_home)).help(h.tr("LabelWideHomeHelp")));
    let mut all = vec![h.group(Tab::Home, "Home", first)];
    let Some(libraries) = &h.libraries else { return all };

    let ordered = libraries.ordered(&c);
    let name = |l: &BaseItemDto| l.name.clone().unwrap_or_default();
    let order = ordered.iter().map(|l| Choice { value: l.id.clone().into(), label: name(l) }).collect();
    let account = h.session.account.clone();
    let order = item("viewOrder", h.tr("HeaderLibraryOrder"), Kind::Order(order), move |v| {
        let ids: Vec<String> = v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        account.arrange("library order", move |c| c.ordered_views = Some(ids.clone()));
    });
    all.push(h.group(Tab::Home, "HeaderLibraryOrder", vec![order]));

    all.extend(ordered.iter().map(|l| Group { tab: Tab::Home, title: name(l), note: String::new(), items: library_rows(h, l, &c) }));

    let groups = libraries.groups.iter().map(|(id, name)| listed(h, ("grouped", id), name.clone(), "grouped folders", |c| &mut c.grouped_folders, true));
    let note = format!("{}\n\n{}", h.tr("LabelSelectFolderGroups"), h.tr("LabelSelectFolderGroupsHelp"));
    all.push(Group { note, ..h.group(Tab::Home, "HeaderLibraryFolders", groups.collect()) });
    all
}

fn library_rows(h: &Have, library: &BaseItemDto, c: &UserConfiguration) -> Vec<Item> {
    let id = library.id.as_deref().unwrap_or_default();
    let mut rows = Vec::new();
    if can_go(library) {
        rows.push(listed(h, ("mymedia", id), h.tr("DisplayInMyMedia"), "libraries at home", |c| &mut c.my_media_excludes, false));
    }
    let is_left_out = can_go(library) && c.my_media_excludes.iter().flatten().any(|i| i == id);
    if has_news(library) && !is_left_out {
        rows.push(listed(h, ("latest", id), h.tr("DisplayInOtherHomeScreenSections"), "news at home", |c| &mut c.latest_items_excludes, false));
    }
    // (The pages of Live TV are still to come.)
    if let Route::Library { kind, .. } = route_for_item(library, None)
        && kind != LibraryKind::LiveTv
        && let Some(first) = kind.tabs().first()
    {
        let kept = |tab: &str| if tab == first.as_str() { String::new() } else { tab.to_owned() };
        let options = kind.tabs().iter().map(|tab| (kept(tab.as_str()), h.tr(tab_label(kind, *tab)))).collect();
        let now = kept(&h.user().landing(id).unwrap_or_default());
        let of = id.to_owned();
        let set = h.on_user(move |u, v: String| u.set_landing(&of, &v));
        rows.push(pick(&format!("landing:{id}"), h.tr("LabelDefaultScreen"), options, &now, move |v| set(v.to_owned())));
    }
    rows
}

/// One of a few numbers, or the one that another program saved.
fn count(h: &Have, (id, label): (&str, &str), few: &[i64], now: i64, name: impl Fn(i64) -> String, set: fn(&UserSettings, i64)) -> Item {
    let mut few = few.to_vec();
    if !few.contains(&now) {
        few.push(now);
        few.sort_unstable();
    }
    let options = few.into_iter().map(|n| (n.to_string(), name(n))).collect();
    let set = h.on_user(set);
    pick(id, h.tr(label), options, &now.to_string(), move |v| drop(v.parse().map(&set)))
}

/// In which form dates and times stand everywhere, each with today as the example.
fn dates(h: &Have) -> Item {
    let today = Local::now().date_naive();
    let like = |name: &str, locale: &str| format!("{name}, {}", format_short_date(today, locale));
    let mut options: Options = vec![(String::new(), like(&h.tr("DatesAsLanguage"), &h.texts.language()))];
    options.extend(h.texts.datetime_locales().into_iter().map(|(code, name)| {
        let label = like(&name, &normalize_locale(&code));
        (code, label)
    }));
    let now = h.user().date_time_locale().unwrap_or_default();
    let (texts, set) = (h.texts, h.on_user(|u, v: String| u.set_date_time_locale(&v)));
    // (The pages are drawn again when the setting is kept: the texts have it before.)
    let item = pick("datetimelocale", h.tr("DatesAndTimes"), options, &now, move |v| {
        texts.set_datetime_locale(v);
        set(v.to_owned());
    });
    item.help(h.tr("DatesAndTimesHelp"))
}

pub fn library(h: &Have) -> Vec<Group> {
    let (user, c) = (h.user(), h.session.configuration());
    // Without a choice a library is one long list, whatever the web client would do.
    let size = user.get("libraryPageSize", false).map_or(0, |_| user.library_page_size());
    let sizes = |n: i64| if n == 0 { h.tr("LibraryPagesNone") } else { n.to_string() };
    let account = h.session.account.clone();
    let first = vec![
        count(h, ("libraryPageSize", "LabelLibraryPageSize"), &PAGE_SIZES, size, sizes, UserSettings::set_library_page_size).help(h.tr("LibraryPagesHelp")),
        switch("enableBackdrops", h.tr("Backdrops"), user.enable_backdrops(), h.on_user(UserSettings::set_enable_backdrops)).help(h.tr("EnableBackdropsHelp")),
        switch("hideSpoilers", h.tr("HideSpoilers"), user.hide_spoilers(), h.on_user(UserSettings::set_hide_spoilers)).help(h.tr("HideSpoilersHelp")),
        switch("displayMissingEpisodes", h.tr("DisplayMissingEpisodesWithinSeasons"), c.display_missing_episodes.unwrap_or(false), move |v| {
            account.arrange("missing episodes", move |c| c.display_missing_episodes = Some(v));
        })
        .help(h.tr("DisplayMissingEpisodesWithinSeasonsHelp")),
        dates(h),
    ];
    let pictures = vec![
        switch("blurhash", h.tr("EnableBlurHash"), user.enable_blurhash(), h.on_user(UserSettings::set_enable_blurhash)).help(h.tr("EnableBlurHashHelp")),
        switch("fastFadein", h.tr("EnableFasterAnimations"), user.enable_fast_fadein(), h.on_user(UserSettings::set_enable_fast_fadein))
            .help(h.tr("FasterFadeHelp")),
    ];
    let days = |n: i64| h.texts.tr_args("DaysValue", &[&n.to_string()]);
    let next = vec![
        count(h, ("maxDaysForNextUp", "LabelMaxDaysForNextUp"), &NEXT_UP_DAYS, user.max_days_for_next_up(), days, UserSettings::set_max_days_for_next_up)
            .help(h.tr("LabelMaxDaysForNextUpHelp")),
        switch("enableRewatchingInNextUp", h.tr("EnableRewatchingNextUp"), user.enable_rewatching_in_next_up(), h.on_user(UserSettings::set_enable_rewatching_in_next_up))
            .help(h.tr("EnableRewatchingNextUpHelp")),
        switch(
            "useEpisodeImagesInNextUpAndResume",
            h.tr("UseEpisodeImagesInNextUp"),
            user.use_episode_images_in_next_up_and_resume(),
            h.on_user(UserSettings::set_use_episode_images_in_next_up_and_resume),
        )
        .help(h.tr("UseEpisodeImagesInNextUpHelp")),
    ];
    let banner = switch("detailsBanner", h.tr("EnableDetailsBanner"), user.details_banner(), h.on_user(UserSettings::set_details_banner));
    vec![
        h.group(Tab::Library, "HeaderLibraries", first),
        h.group(Tab::Library, "NextUp", next),
        h.group(Tab::Library, "HeaderPictures", pictures),
        h.group(Tab::Library, "ItemDetails", vec![banner.help(h.tr("EnableDetailsBannerHelp"))]),
    ]
}
