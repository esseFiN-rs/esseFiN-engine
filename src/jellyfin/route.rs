//! Routes (X-131…X-153): which page a thing opens.
//!
//! The web client routes with hash URLs (`#/details?id=…`). The native client keeps a typed
//! [`Route`] enum instead (X-221), but accepts the same string forms wherever deep links come in
//! ([`Route::parse`]) and can print them back ([`Route::to_path`]). [`route_for_item`] and the
//! named-target helpers port `appRouter.getRouteUrl` and the `show*` shortcuts.

use jellyfin_api::models::{BaseItemDto, CollectionType};
use url::form_urlencoded;

// ---------------------------------------------------------------------------------------------
// Route types
// ---------------------------------------------------------------------------------------------

/// What "Words to know first" counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WordScope {
    /// One episode.
    Episode,
    /// All of a season.
    Season,
}

/// Every page the client can show (X-140…X-147).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `/home?tab=` — 0 = Home, 1 = Favorites (X-141). `/` redirects here (X-140).
    Home {
        /// Selected tab.
        tab: u8,
    },
    /// A library page: `/movies`, `/tv`, `/music`, … (X-141, X-147).
    Library {
        /// Which library page.
        kind: LibraryKind,
        /// The library (`topParentId`).
        parent_id: Option<String>,
        /// The `collectionType` param (`livetv` selects the `landing-livetv` setting, X-147).
        collection_type: Option<String>,
        /// Explicit tab; `None` means "use the default tab" ([`LibraryKind::default_tab`]).
        tab: Option<u8>,
    },
    /// The legacy list page (X-144).
    List(ListQuery),
    /// Item details (X-124).
    Details(DetailsTarget),
    /// `/search?query=&parentId=&collectionType=`.
    Search {
        /// Pre-filled search text.
        query: Option<String>,
        /// Library to search in.
        parent_id: Option<String>,
        /// Collection type of that library.
        collection_type: Option<String>,
    },
    /// The fullscreen video OSD.
    Video,
    /// The now-playing queue (fullscreen).
    Queue,
    /// The lyrics page (X-154).
    Lyrics,
    /// `/downloads` — the Downloads page (offline downloads manager).
    Downloads,
    /// `/saved`: saved words and lines (Japanese study tools).
    Saved,
    /// `/words?id=&scope=`: words to know first, of an episode or a season.
    FirstWords {
        /// The episode or the season.
        id: String,
        /// Which of the two.
        scope: WordScope,
    },
    /// A user preferences page.
    Prefs(PrefsPage),
    /// `/quickconnect?userId=&code=`.
    QuickConnect {
        /// User whose devices are authorised.
        user_id: Option<String>,
        /// Pre-filled code.
        code: Option<String>,
    },
    /// `/userprofile?userId=`.
    Profile {
        /// The user; `None` means the signed-in user.
        user_id: Option<String>,
    },
    /// `/selectserver` (public, start page).
    SelectServer,
    /// `/addserver` (public).
    AddServer,
    /// `/login?serverid=&url=` (public, start page).
    Login {
        /// Server to sign in to.
        server_id: Option<String>,
        /// Where to go after sign-in (X-138), already URL-decoded.
        url: Option<String>,
    },
    /// `/forgotpassword` (public).
    ForgotPassword,
    /// `/forgotpasswordpin` (public).
    ForgotPasswordPin,
    /// The connection error page (`ConnectionErrorPage`, AUTH-070…AUTH-073). Web renders it in
    /// place of the requested route; it has no URL of its own and cannot be deep-linked.
    ConnectionError,
    /// The startup wizard (X-145).
    Wizard(WizardStep),
    /// An administrator page under `/dashboard` (X-146).
    Dashboard(DashRoute),
    /// `/metadata` — metadata manager (admin, X-146).
    Metadata,
    /// `/configurationpage?name=` — server-hosted plugin configuration page (admin, X-146).
    ConfigurationPage {
        /// The plugin page name.
        name: Option<String>,
    },
    /// Fallback (X-133). Holds the normalised path including its query.
    NotFound(String),
}

/// Library page kinds (path segment of the library routes, X-141/X-147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryKind {
    /// `/homevideos`
    HomeVideos,
    /// `/livetv`
    LiveTv,
    /// `/movies`
    Movies,
    /// `/music`
    Music,
    /// `/books`
    Books,
    /// `/musicvideos`
    MusicVideos,
    /// `/boxsets`
    BoxSets,
    /// `/playlists`
    Playlists,
    /// `/mixed`
    Mixed,
    /// `/tv` (shows)
    Tv,
}

/// Library views, as stored in the `landing-<id>` user setting (web `LibraryTab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryTab {
    Albums,
    AlbumArtists,
    Artists,
    Authors,
    Persons,
    Channels,
    Collections,
    Episodes,
    Favorites,
    Genres,
    Guide,
    Movies,
    Playlists,
    Programs,
    Recordings,
    Schedule,
    Series,
    SeriesTimers,
    Songs,
    Studios,
    Suggestions,
    Upcoming,
    PhotoAlbums,
    Photos,
    Videos,
    Books,
    MusicVideos,
    Folders,
    Mixed,
}

/// Query of the legacy `list` page: every param of X-144.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListQuery {
    /// `type`: an item type list (`Movie`, `Series,Movie`, …) or a pseudo type
    /// (`Programs`, `Recordings`, `nextup`, `tag`, `favoritemovies`).
    pub item_type: Option<String>,
    /// `parentId`
    pub parent_id: Option<String>,
    /// `serverId`
    pub server_id: Option<String>,
    /// `genreId`
    pub genre_id: Option<String>,
    /// `musicGenreId`
    pub music_genre_id: Option<String>,
    /// `studioId`
    pub studio_id: Option<String>,
    /// `personId`
    pub person_id: Option<String>,
    /// `artistId`
    pub artist_id: Option<String>,
    /// `tag`
    pub tag: Option<String>,
    /// `IsFavorite`
    pub is_favorite: Option<bool>,
    /// `IsAiring`
    pub is_airing: Option<bool>,
    /// `IsMovie`
    pub is_movie: Option<bool>,
    /// `IsSeries`
    pub is_series: Option<bool>,
    /// `IsNews`
    pub is_news: Option<bool>,
    /// `IsSports`
    pub is_sports: Option<bool>,
    /// `IsKids`
    pub is_kids: Option<bool>,
}

/// Target of the `details` route (X-124) plus its `serverId` and `context` params.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsTarget {
    /// What to look up.
    pub lookup: DetailsLookup,
    /// `serverId`
    pub server_id: Option<String>,
    /// `context` (e.g. `tvshows`, `folders`, `livetv`).
    pub context: Option<String>,
}

/// How the details page loads its item (X-124), in the web's priority order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailsLookup {
    /// `id` → `GET /Users/{userId}/Items/{id}`
    Item(String),
    /// `seriesTimerId` → `GET /LiveTv/SeriesTimers/{id}`
    SeriesTimer(String),
    /// `genre` → `GET /Genres/{name}`
    Genre(String),
    /// `musicgenre` → `GET /MusicGenres/{name}`
    MusicGenre(String),
    /// `musicartist` → `GET /Persons/{name}` (sic, X-124)
    MusicArtist(String),
    /// None of the above: the page shows "Invalid request".
    Invalid,
}

/// User preference pages; each takes an optional `userId` (editing another user's settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefsPage {
    /// `/mypreferencesmenu`
    Menu { user_id: Option<String> },
    /// `/mypreferencesdisplay`
    Display { user_id: Option<String> },
    /// `/mypreferenceshome`
    Home { user_id: Option<String> },
    /// `/mypreferencesplayback`
    Playback { user_id: Option<String> },
    /// `/mypreferencessubtitles`
    Subtitles { user_id: Option<String> },
    /// `/mypreferencescontrols`
    Controls { user_id: Option<String> },
}

/// Startup wizard steps (X-145), in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WizardStep {
    Start,
    User,
    Settings,
    Library,
    RemoteAccess,
    Finish,
}

/// Tabs of the dashboard user editor (`/dashboard/users/:userId/:tab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserTab {
    Profile,
    Access,
    ParentalControl,
    Password,
}

/// Every administrator route under `/dashboard` (X-146).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashRoute {
    /// `/dashboard`
    Overview,
    /// `/dashboard/activity?useractivity=` (true = user, false = system, absent = all).
    Activity { user_activity: Option<bool> },
    /// `/dashboard/backups`
    Backups,
    /// `/dashboard/branding`
    Branding,
    /// `/dashboard/devices`
    Devices,
    /// `/dashboard/settings`
    Settings,
    /// `/dashboard/keys`
    Keys,
    /// `/dashboard/libraries`
    Libraries,
    /// `/dashboard/libraries/display`
    LibrariesDisplay,
    /// `/dashboard/libraries/metadata`
    LibrariesMetadata,
    /// `/dashboard/libraries/nfo`
    LibrariesNfo,
    /// `/dashboard/livetv`
    LiveTv,
    /// `/dashboard/livetv/recordings`
    LiveTvRecordings,
    /// `/dashboard/livetv/guide?type=&id=` (guide provider editor).
    LiveTvGuideProvider { provider_type: Option<String>, id: Option<String> },
    /// `/dashboard/livetv/tuner?id=` (tuner editor; no id = new tuner).
    LiveTvTuner { id: Option<String> },
    /// `/dashboard/logs`
    Logs,
    /// `/dashboard/logs/:file`
    LogFile { file: String },
    /// `/dashboard/networking`
    Networking,
    /// `/dashboard/playback/resume`
    PlaybackResume,
    /// `/dashboard/playback/streaming`
    PlaybackStreaming,
    /// `/dashboard/playback/transcoding`
    PlaybackTranscoding,
    /// `/dashboard/playback/trickplay`
    PlaybackTrickplay,
    /// `/dashboard/plugins` (`/dashboard/plugins/catalog` redirects here).
    Plugins,
    /// `/dashboard/plugins/:pluginId?name=`
    Plugin { plugin_id: String, name: Option<String> },
    /// `/dashboard/plugins/repositories`
    PluginRepositories,
    /// `/dashboard/tasks`
    Tasks,
    /// `/dashboard/tasks/:id`
    Task { id: String },
    /// `/dashboard/users`
    Users,
    /// `/dashboard/users/add`
    UserAdd,
    /// `/dashboard/users/:userId/:tab`
    UserEdit { user_id: String, tab: UserTab },
}

/// Access level a route requires (X-136).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessLevel {
    /// No requirement.
    Public,
    /// A signed-in user.
    User,
    /// A signed-in administrator.
    Admin,
    /// Only while the startup wizard is incomplete.
    Wizard,
}

// ---------------------------------------------------------------------------------------------
// Sub-type helpers
// ---------------------------------------------------------------------------------------------

impl LibraryKind {
    /// All kinds, in the order of the web route table.
    pub const ALL: [LibraryKind; 10] = [
        LibraryKind::LiveTv,
        LibraryKind::Books,
        LibraryKind::BoxSets,
        LibraryKind::Movies,
        LibraryKind::Music,
        LibraryKind::Tv,
        LibraryKind::HomeVideos,
        LibraryKind::MusicVideos,
        LibraryKind::Playlists,
        LibraryKind::Mixed,
    ];

    /// Route path segment (without the leading `/`).
    pub fn path(self) -> &'static str {
        match self {
            LibraryKind::HomeVideos => "homevideos",
            LibraryKind::LiveTv => "livetv",
            LibraryKind::Movies => "movies",
            LibraryKind::Music => "music",
            LibraryKind::Books => "books",
            LibraryKind::MusicVideos => "musicvideos",
            LibraryKind::BoxSets => "boxsets",
            LibraryKind::Playlists => "playlists",
            LibraryKind::Mixed => "mixed",
            LibraryKind::Tv => "tv",
        }
    }

    /// Inverse of [`LibraryKind::path`] (case-insensitive).
    pub fn from_path(segment: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.path().eq_ignore_ascii_case(segment))
    }

    /// Library page for a collection type (`tvshows` → `Tv`; no/unknown type → `Mixed`).
    pub fn for_collection_type(collection_type: Option<&CollectionType>) -> Option<Self> {
        Some(match collection_type {
            None => LibraryKind::Mixed,
            Some(CollectionType::Movies) => LibraryKind::Movies,
            Some(CollectionType::Tvshows) => LibraryKind::Tv,
            Some(CollectionType::Music) => LibraryKind::Music,
            Some(CollectionType::Musicvideos) => LibraryKind::MusicVideos,
            Some(CollectionType::Homevideos) => LibraryKind::HomeVideos,
            Some(CollectionType::Boxsets) => LibraryKind::BoxSets,
            Some(CollectionType::Books) => LibraryKind::Books,
            Some(CollectionType::Livetv) => LibraryKind::LiveTv,
            Some(CollectionType::Playlists) => LibraryKind::Playlists,
            Some(_) => return None,
        })
    }

    /// Whether the page exists only in the modern layout (X-142). In the legacy layouts these
    /// libraries open as `list?parentId=`.
    pub fn is_modern_only(self) -> bool {
        !matches!(
            self,
            LibraryKind::LiveTv | LibraryKind::Movies | LibraryKind::Music | LibraryKind::Tv
        )
    }

    /// The page's tabs; the position is the `tab` index (X-147).
    pub fn tabs(self) -> &'static [LibraryTab] {
        use LibraryTab as T;
        match self {
            LibraryKind::LiveTv => {
                &[T::Programs, T::Guide, T::Channels, T::Recordings, T::Schedule, T::SeriesTimers]
            }
            LibraryKind::Books => &[
                T::Folders,
                T::Books,
                T::Authors,
                T::Suggestions,
                T::Genres,
                T::Collections,
                T::Favorites,
            ],
            LibraryKind::BoxSets => &[T::Collections, T::Favorites, T::Genres],
            LibraryKind::Movies => &[
                T::Movies,
                T::Suggestions,
                T::Favorites,
                T::Collections,
                T::Genres,
                T::Studios,
                T::Playlists,
                T::Persons,
            ],
            LibraryKind::Music => &[
                T::Albums,
                T::Suggestions,
                T::AlbumArtists,
                T::Artists,
                T::Playlists,
                T::Songs,
                T::Genres,
                T::Collections,
            ],
            LibraryKind::Tv => &[
                T::Series,
                T::Suggestions,
                T::Upcoming,
                T::Genres,
                T::Studios,
                T::Episodes,
                T::Collections,
                T::Playlists,
                T::Persons,
            ],
            LibraryKind::HomeVideos => &[T::Folders, T::Photos, T::PhotoAlbums, T::Videos],
            LibraryKind::MusicVideos => &[T::Folders, T::Suggestions, T::MusicVideos, T::Playlists],
            LibraryKind::Playlists => &[T::Playlists, T::Favorites],
            LibraryKind::Mixed => {
                &[T::Folders, T::Suggestions, T::Mixed, T::Collections, T::Playlists]
            }
        }
    }

    /// Index of the view marked default (X-147; index 0 for every page).
    pub fn default_view_index(self) -> u8 {
        0
    }

    /// Default tab given the user's `landing-<key>` setting value (X-147): the tab whose view
    /// matches the setting, else the view marked default.
    pub fn default_tab(self, landing: Option<&str>) -> u8 {
        landing
            .and_then(LibraryTab::parse)
            .and_then(|view| self.tabs().iter().position(|t| *t == view))
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or_else(|| self.default_view_index())
    }
}

/// The user-setting key holding a library's landing view (X-147, web `useCurrentTab`):
/// `landing-livetv` when the collection type is `livetv`, else `landing-<libraryId>`.
/// `None` when there is no library id, in which case the default tab is 0.
pub fn landing_setting_key(collection_type: Option<&str>, library_id: Option<&str>) -> Option<String> {
    let key = if collection_type == Some("livetv") { Some("livetv") } else { library_id };
    key.filter(|k| !k.is_empty()).map(|k| format!("landing-{k}"))
}

impl LibraryTab {
    /// Setting value (web `LibraryTab` string).
    pub fn as_str(self) -> &'static str {
        match self {
            LibraryTab::Albums => "albums",
            LibraryTab::AlbumArtists => "albumartists",
            LibraryTab::Artists => "artists",
            LibraryTab::Authors => "authors",
            LibraryTab::Persons => "persons",
            LibraryTab::Channels => "channels",
            LibraryTab::Collections => "collections",
            LibraryTab::Episodes => "episodes",
            LibraryTab::Favorites => "favorites",
            LibraryTab::Genres => "genres",
            LibraryTab::Guide => "guide",
            LibraryTab::Movies => "movies",
            LibraryTab::Playlists => "playlists",
            LibraryTab::Programs => "programs",
            LibraryTab::Recordings => "recordings",
            LibraryTab::Schedule => "schedule",
            LibraryTab::Series => "series",
            LibraryTab::SeriesTimers => "seriestimers",
            LibraryTab::Songs => "songs",
            LibraryTab::Studios => "studios",
            LibraryTab::Suggestions => "suggestions",
            LibraryTab::Upcoming => "upcoming",
            LibraryTab::PhotoAlbums => "photoalbums",
            LibraryTab::Photos => "photos",
            LibraryTab::Videos => "videos",
            LibraryTab::Books => "books",
            LibraryTab::MusicVideos => "musicvideos",
            LibraryTab::Folders => "folders",
            LibraryTab::Mixed => "mixed",
        }
    }

    /// Parses a setting value.
    pub fn parse(value: &str) -> Option<Self> {
        use LibraryTab as T;
        const ALL: [LibraryTab; 29] = [
            T::Albums,
            T::AlbumArtists,
            T::Artists,
            T::Authors,
            T::Persons,
            T::Channels,
            T::Collections,
            T::Episodes,
            T::Favorites,
            T::Genres,
            T::Guide,
            T::Movies,
            T::Playlists,
            T::Programs,
            T::Recordings,
            T::Schedule,
            T::Series,
            T::SeriesTimers,
            T::Songs,
            T::Studios,
            T::Suggestions,
            T::Upcoming,
            T::PhotoAlbums,
            T::Photos,
            T::Videos,
            T::Books,
            T::MusicVideos,
            T::Folders,
            T::Mixed,
        ];
        ALL.into_iter().find(|t| t.as_str() == value)
    }
}

impl ListQuery {
    fn from_query(q: &Query) -> Self {
        ListQuery {
            item_type: q.get("type"),
            parent_id: q.get("parentId"),
            server_id: q.get("serverId"),
            genre_id: q.get("genreId"),
            music_genre_id: q.get("musicGenreId"),
            studio_id: q.get("studioId"),
            person_id: q.get("personId"),
            artist_id: q.get("artistId"),
            tag: q.get("tag"),
            is_favorite: q.flag("IsFavorite"),
            is_airing: q.flag("IsAiring"),
            is_movie: q.flag("IsMovie"),
            is_series: q.flag("IsSeries"),
            is_news: q.flag("IsNews"),
            is_sports: q.flag("IsSports"),
            is_kids: q.flag("IsKids"),
        }
    }

    fn pairs(&self) -> Vec<(&'static str, Option<String>)> {
        let b = |v: Option<bool>| v.map(|v| v.to_string());
        vec![
            ("type", self.item_type.clone()),
            ("parentId", self.parent_id.clone()),
            ("genreId", self.genre_id.clone()),
            ("musicGenreId", self.music_genre_id.clone()),
            ("studioId", self.studio_id.clone()),
            ("personId", self.person_id.clone()),
            ("artistId", self.artist_id.clone()),
            ("tag", self.tag.clone()),
            ("IsFavorite", b(self.is_favorite)),
            ("IsAiring", b(self.is_airing)),
            ("IsMovie", b(self.is_movie)),
            ("IsSeries", b(self.is_series)),
            ("IsNews", b(self.is_news)),
            ("IsSports", b(self.is_sports)),
            ("IsKids", b(self.is_kids)),
            ("serverId", self.server_id.clone()),
        ]
    }
}

impl DetailsTarget {
    /// Details of an item by id.
    pub fn item(id: impl Into<String>, server_id: Option<String>) -> Self {
        DetailsTarget { lookup: DetailsLookup::Item(id.into()), server_id, context: None }
    }

    fn from_query(q: &Query) -> Self {
        // Priority order of `getPromise` (X-124).
        let lookup = if let Some(id) = q.get("id") {
            DetailsLookup::Item(id)
        } else if let Some(id) = q.get("seriesTimerId") {
            DetailsLookup::SeriesTimer(id)
        } else if let Some(name) = q.get("genre") {
            DetailsLookup::Genre(name)
        } else if let Some(name) = q.get("musicgenre") {
            DetailsLookup::MusicGenre(name)
        } else if let Some(name) = q.get("musicartist") {
            DetailsLookup::MusicArtist(name)
        } else {
            DetailsLookup::Invalid
        };
        DetailsTarget { lookup, server_id: q.get("serverId"), context: q.get("context") }
    }

    fn pairs(&self) -> Vec<(&'static str, Option<String>)> {
        let mut pairs = match &self.lookup {
            DetailsLookup::Item(id) => vec![("id", Some(id.clone()))],
            DetailsLookup::SeriesTimer(id) => vec![("seriesTimerId", Some(id.clone()))],
            DetailsLookup::Genre(n) => vec![("genre", Some(n.clone()))],
            DetailsLookup::MusicGenre(n) => vec![("musicgenre", Some(n.clone()))],
            DetailsLookup::MusicArtist(n) => vec![("musicartist", Some(n.clone()))],
            DetailsLookup::Invalid => vec![],
        };
        pairs.push(("context", self.context.clone()));
        pairs.push(("serverId", self.server_id.clone()));
        pairs
    }
}

impl PrefsPage {
    /// The `userId` param.
    pub fn user_id(&self) -> Option<&str> {
        match self {
            PrefsPage::Menu { user_id }
            | PrefsPage::Display { user_id }
            | PrefsPage::Home { user_id }
            | PrefsPage::Playback { user_id }
            | PrefsPage::Subtitles { user_id }
            | PrefsPage::Controls { user_id } => user_id.as_deref(),
        }
    }

    /// Route path segment.
    pub fn path(&self) -> &'static str {
        match self {
            PrefsPage::Menu { .. } => "mypreferencesmenu",
            PrefsPage::Display { .. } => "mypreferencesdisplay",
            PrefsPage::Home { .. } => "mypreferenceshome",
            PrefsPage::Playback { .. } => "mypreferencesplayback",
            PrefsPage::Subtitles { .. } => "mypreferencessubtitles",
            PrefsPage::Controls { .. } => "mypreferencescontrols",
        }
    }

    fn from_path(segment: &str, user_id: Option<String>) -> Option<Self> {
        Some(match segment {
            "mypreferencesmenu" => PrefsPage::Menu { user_id },
            "mypreferencesdisplay" => PrefsPage::Display { user_id },
            "mypreferenceshome" => PrefsPage::Home { user_id },
            "mypreferencesplayback" => PrefsPage::Playback { user_id },
            "mypreferencessubtitles" => PrefsPage::Subtitles { user_id },
            "mypreferencescontrols" => PrefsPage::Controls { user_id },
            _ => return None,
        })
    }
}

impl WizardStep {
    /// All steps in order.
    pub const ALL: [WizardStep; 6] = [
        WizardStep::Start,
        WizardStep::User,
        WizardStep::Settings,
        WizardStep::Library,
        WizardStep::RemoteAccess,
        WizardStep::Finish,
    ];

    /// Path segment after `/wizard/`.
    pub fn path(self) -> &'static str {
        match self {
            WizardStep::Start => "start",
            WizardStep::User => "user",
            WizardStep::Settings => "settings",
            WizardStep::Library => "library",
            WizardStep::RemoteAccess => "remoteaccess",
            WizardStep::Finish => "finish",
        }
    }

    /// Inverse of [`WizardStep::path`] (case-insensitive).
    pub fn from_path(segment: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.path().eq_ignore_ascii_case(segment))
    }
}

impl UserTab {
    /// Path segment.
    pub fn path(self) -> &'static str {
        match self {
            UserTab::Profile => "profile",
            UserTab::Access => "access",
            UserTab::ParentalControl => "parentalcontrol",
            UserTab::Password => "password",
        }
    }

    /// Inverse of [`UserTab::path`] (case-insensitive).
    pub fn from_path(segment: &str) -> Option<Self> {
        [UserTab::Profile, UserTab::Access, UserTab::ParentalControl, UserTab::Password]
            .into_iter()
            .find(|t| t.path().eq_ignore_ascii_case(segment))
    }
}

impl DashRoute {
    /// Parses the segments after `/dashboard` (`lower` lower-cased, `orig` as given).
    fn parse(lower: &[String], orig: &[String], q: &Query) -> Option<Self> {
        let l: Vec<&str> = lower.iter().map(String::as_str).collect();
        let dynamic = |i: usize| decode_segment(&orig[i]);
        Some(match l.as_slice() {
            [] => DashRoute::Overview,
            ["activity"] => DashRoute::Activity { user_activity: q.flag("useractivity") },
            ["backups"] => DashRoute::Backups,
            ["branding"] => DashRoute::Branding,
            ["devices"] => DashRoute::Devices,
            ["settings"] => DashRoute::Settings,
            ["keys"] => DashRoute::Keys,
            ["libraries"] => DashRoute::Libraries,
            ["libraries", "display"] => DashRoute::LibrariesDisplay,
            ["libraries", "metadata"] => DashRoute::LibrariesMetadata,
            ["libraries", "nfo"] => DashRoute::LibrariesNfo,
            ["livetv"] => DashRoute::LiveTv,
            ["livetv", "recordings"] => DashRoute::LiveTvRecordings,
            ["livetv", "guide"] => {
                DashRoute::LiveTvGuideProvider { provider_type: q.get("type"), id: q.get("id") }
            }
            ["livetv", "tuner"] => DashRoute::LiveTvTuner { id: q.get("id") },
            ["logs"] => DashRoute::Logs,
            ["logs", _] => DashRoute::LogFile { file: dynamic(1) },
            ["networking"] => DashRoute::Networking,
            ["playback", "resume"] => DashRoute::PlaybackResume,
            ["playback", "streaming"] => DashRoute::PlaybackStreaming,
            ["playback", "transcoding"] => DashRoute::PlaybackTranscoding,
            ["playback", "trickplay"] => DashRoute::PlaybackTrickplay,
            ["plugins"] | ["plugins", "catalog"] => DashRoute::Plugins,
            ["plugins", "repositories"] => DashRoute::PluginRepositories,
            ["plugins", _] => DashRoute::Plugin { plugin_id: dynamic(1), name: q.get("name") },
            ["tasks"] => DashRoute::Tasks,
            ["tasks", _] => DashRoute::Task { id: dynamic(1) },
            ["users"] => DashRoute::Users,
            ["users", "add"] => DashRoute::UserAdd,
            ["users", _, tab] => {
                DashRoute::UserEdit { user_id: dynamic(1), tab: UserTab::from_path(tab)? }
            }
            _ => return None,
        })
    }

    /// Path including query, e.g. `/dashboard/users/abc/profile`.
    pub fn to_path(&self) -> String {
        let fixed = |p: &str| format!("/dashboard/{p}");
        match self {
            DashRoute::Overview => "/dashboard".to_owned(),
            DashRoute::Activity { user_activity } => with_query(
                fixed("activity"),
                &[("useractivity", user_activity.map(|v| v.to_string()))],
            ),
            DashRoute::Backups => fixed("backups"),
            DashRoute::Branding => fixed("branding"),
            DashRoute::Devices => fixed("devices"),
            DashRoute::Settings => fixed("settings"),
            DashRoute::Keys => fixed("keys"),
            DashRoute::Libraries => fixed("libraries"),
            DashRoute::LibrariesDisplay => fixed("libraries/display"),
            DashRoute::LibrariesMetadata => fixed("libraries/metadata"),
            DashRoute::LibrariesNfo => fixed("libraries/nfo"),
            DashRoute::LiveTv => fixed("livetv"),
            DashRoute::LiveTvRecordings => fixed("livetv/recordings"),
            DashRoute::LiveTvGuideProvider { provider_type, id } => with_query(
                fixed("livetv/guide"),
                &[("type", provider_type.clone()), ("id", id.clone())],
            ),
            DashRoute::LiveTvTuner { id } => with_query(fixed("livetv/tuner"), &[("id", id.clone())]),
            DashRoute::Logs => fixed("logs"),
            DashRoute::LogFile { file } => fixed(&format!("logs/{}", encode_segment(file))),
            DashRoute::Networking => fixed("networking"),
            DashRoute::PlaybackResume => fixed("playback/resume"),
            DashRoute::PlaybackStreaming => fixed("playback/streaming"),
            DashRoute::PlaybackTranscoding => fixed("playback/transcoding"),
            DashRoute::PlaybackTrickplay => fixed("playback/trickplay"),
            DashRoute::Plugins => fixed("plugins"),
            DashRoute::Plugin { plugin_id, name } => with_query(
                fixed(&format!("plugins/{}", encode_segment(plugin_id))),
                &[("name", name.clone())],
            ),
            DashRoute::PluginRepositories => fixed("plugins/repositories"),
            DashRoute::Tasks => fixed("tasks"),
            DashRoute::Task { id } => fixed(&format!("tasks/{}", encode_segment(id))),
            DashRoute::Users => fixed("users"),
            DashRoute::UserAdd => fixed("users/add"),
            DashRoute::UserEdit { user_id, tab } => {
                fixed(&format!("users/{}/{}", encode_segment(user_id), tab.path()))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Parsing and printing
// ---------------------------------------------------------------------------------------------

/// A deep-link string reduced to `/path` + query (X-131, X-132, X-135 `show`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedPath {
    /// Path with a leading `/`, no trailing `/`, `.html` redirects applied.
    pub path: String,
    /// Query string without the `?` (may be empty).
    pub query: String,
    /// True when a deprecated form (`#!/`, `/!`, `*.html`) was rewritten.
    pub deprecated: bool,
}

impl NormalizedPath {
    /// Normalises a deep link: accepts `#/path?query`, `#!/path`, `!/path`, `/!path`, `path`,
    /// `*.html` legacy paths and full URLs whose hash holds the route.
    pub fn new(input: &str) -> Self {
        let mut s = input.trim();
        let mut deprecated = false;

        // A full URL (`https://host/web/#/details?id=…`): the route lives in the hash.
        if let Some(scheme_end) = s.find("://") {
            s = match s.find('#') {
                Some(i) => &s[i..],
                None => {
                    let rest = &s[scheme_end + 3..];
                    rest.find('/').map_or("/", |i| &rest[i..])
                }
            };
        }
        s = s.strip_prefix('#').unwrap_or(s);
        if let Some(rest) = s.strip_prefix('!') {
            s = rest;
            deprecated = true;
        }
        let mut path = if s.starts_with('/') { s.to_owned() } else { format!("/{s}") };
        if path.starts_with("/!") {
            path.remove(1);
            deprecated = true;
        }
        // Drop an inner fragment; split off the query.
        if let Some(i) = path.find('#') {
            path.truncate(i);
        }
        let query = match path.find('?') {
            Some(i) => {
                let q = path[i + 1..].to_owned();
                path.truncate(i);
                q
            }
            None => String::new(),
        };
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }

        // X-132: `/wizard<name>.html` → `/wizard/<name>`; any other `*.html` loses the suffix.
        let html_stem = path
            .len()
            .checked_sub(5)
            .filter(|&i| i > 0 && path.get(i..).is_some_and(|s| s.eq_ignore_ascii_case(".html")));
        if let Some(stem_len) = html_stem {
            let stem = &path[..stem_len];
            let wizard_name = stem
                .get(..7)
                .filter(|p| p.eq_ignore_ascii_case("/wizard"))
                .map(|_| &stem[7..])
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphabetic()));
            path = match wizard_name {
                Some(name) => format!("/wizard/{name}"),
                None => stem.to_owned(),
            };
            deprecated = true;
        }

        NormalizedPath { path, query, deprecated }
    }
}

impl Route {
    /// Parses a deep link or route string (X-131, X-132, X-140…X-146). Never fails: unknown
    /// paths become [`Route::NotFound`]. Deprecated forms are accepted and logged.
    pub fn parse(input: &str) -> Route {
        let n = NormalizedPath::new(input);
        if n.deprecated {
            log::warn!(
                "[router] deprecated URL format {input:?}; use {:?}. This will stop working in a future Jellyfin update.",
                n.path
            );
        }
        Self::from_normalized(&n)
    }

    fn from_normalized(n: &NormalizedPath) -> Route {
        let q = Query::parse(&n.query);
        let orig: Vec<String> = n.path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let lower: Vec<String> = orig.iter().map(|s| s.to_ascii_lowercase()).collect();
        let not_found = || {
            Route::NotFound(if n.query.is_empty() {
                n.path.clone()
            } else {
                format!("{}?{}", n.path, n.query)
            })
        };

        let Some(first) = lower.first().map(String::as_str) else {
            // X-140: `/` → `/home`.
            return Route::Home { tab: 0 };
        };
        if lower.len() > 1 && !matches!(first, "dashboard" | "wizard") {
            return not_found();
        }

        if let Some(kind) = LibraryKind::from_path(first) {
            return Route::Library {
                kind,
                parent_id: q.get("topParentId"),
                collection_type: q.get("collectionType"),
                tab: q.tab(),
            };
        }
        if let Some(page) = PrefsPage::from_path(first, q.get("userId")) {
            return Route::Prefs(page);
        }

        match first {
            "home" => Route::Home { tab: q.tab().unwrap_or(0) },
            "list" => Route::List(ListQuery::from_query(&q)),
            "details" => Route::Details(DetailsTarget::from_query(&q)),
            "search" => Route::Search {
                query: q.get("query"),
                parent_id: q.get("parentId"),
                collection_type: q.get("collectionType"),
            },
            "video" => Route::Video,
            "queue" => Route::Queue,
            "lyrics" => Route::Lyrics,
            "downloads" => Route::Downloads,
            "saved" => Route::Saved,
            "words" => match q.get("id") {
                Some(id) => Route::FirstWords { id, scope: if q.get("scope").as_deref() == Some("season") { WordScope::Season } else { WordScope::Episode } },
                None => not_found(),
            },
            "quickconnect" => Route::QuickConnect { user_id: q.get("userId"), code: q.get("code") },
            "userprofile" => Route::Profile { user_id: q.get("userId") },
            "selectserver" => Route::SelectServer,
            "addserver" => Route::AddServer,
            "login" => Route::Login { server_id: q.get("serverid"), url: q.get("url") },
            "forgotpassword" => Route::ForgotPassword,
            "forgotpasswordpin" => Route::ForgotPasswordPin,
            "metadata" => Route::Metadata,
            "configurationpage" => Route::ConfigurationPage { name: q.get("name") },
            // X-145: `/wizard` → start.
            "wizard" => match lower.get(1) {
                None => Route::Wizard(WizardStep::Start),
                Some(step) if lower.len() == 2 => {
                    WizardStep::from_path(step).map_or_else(not_found, Route::Wizard)
                }
                Some(_) => not_found(),
            },
            "dashboard" => {
                DashRoute::parse(&lower[1..], &orig[1..], &q).map_or_else(not_found, Route::Dashboard)
            }
            // `/wizardstart`, `/wizarduser`, …: the public-path spelling (X-137) that the named
            // target `wizard` still produces (X-148). Accepted as aliases of `/wizard/<step>`.
            other => other
                .strip_prefix("wizard")
                .and_then(WizardStep::from_path)
                .map_or_else(not_found, Route::Wizard),
        }
    }

    /// Canonical route string (`/path?query`, no `#`). `Route::parse(&r.to_path()) == r`.
    pub fn to_path(&self) -> String {
        match self {
            Route::Home { tab: 0 } => "/home".to_owned(),
            Route::Home { tab } => format!("/home?tab={tab}"),
            Route::Library { kind, parent_id, collection_type, tab } => with_query(
                format!("/{}", kind.path()),
                &[
                    ("topParentId", parent_id.clone()),
                    ("collectionType", collection_type.clone()),
                    ("tab", tab.map(|t| t.to_string())),
                ],
            ),
            Route::List(q) => with_query("/list".to_owned(), &q.pairs()),
            Route::Details(t) => with_query("/details".to_owned(), &t.pairs()),
            Route::Search { query, parent_id, collection_type } => with_query(
                "/search".to_owned(),
                &[
                    ("query", query.clone()),
                    ("parentId", parent_id.clone()),
                    ("collectionType", collection_type.clone()),
                ],
            ),
            Route::Video => "/video".to_owned(),
            Route::Queue => "/queue".to_owned(),
            Route::Lyrics => "/lyrics".to_owned(),
            Route::Downloads => "/downloads".to_owned(),
            Route::Saved => "/saved".to_owned(),
            Route::FirstWords { id, scope } => {
                let scope = if *scope == WordScope::Season { "season" } else { "episode" };
                with_query("/words".to_owned(), &[("id", Some(id.clone())), ("scope", Some(scope.to_owned()))])
            }
            Route::Prefs(page) => with_query(
                format!("/{}", page.path()),
                &[("userId", page.user_id().map(str::to_owned))],
            ),
            Route::QuickConnect { user_id, code } => with_query(
                "/quickconnect".to_owned(),
                &[("userId", user_id.clone()), ("code", code.clone())],
            ),
            Route::Profile { user_id } => {
                with_query("/userprofile".to_owned(), &[("userId", user_id.clone())])
            }
            Route::SelectServer => "/selectserver".to_owned(),
            Route::AddServer => "/addserver".to_owned(),
            Route::Login { server_id, url } => with_query(
                "/login".to_owned(),
                &[("serverid", server_id.clone()), ("url", url.clone())],
            ),
            Route::ForgotPassword => "/forgotpassword".to_owned(),
            Route::ForgotPasswordPin => "/forgotpasswordpin".to_owned(),
            Route::ConnectionError => "/connectionerror".to_owned(),
            Route::Wizard(step) => format!("/wizard/{}", step.path()),
            Route::Dashboard(d) => d.to_path(),
            Route::Metadata => "/metadata".to_owned(),
            Route::ConfigurationPage { name } => {
                with_query("/configurationpage".to_owned(), &[("name", name.clone())])
            }
            Route::NotFound(path) => path.clone(),
        }
    }

    /// Access level required (X-136).
    pub fn access_level(&self) -> AccessLevel {
        match self {
            Route::SelectServer
            | Route::AddServer
            | Route::Login { .. }
            | Route::ForgotPassword
            | Route::ForgotPasswordPin
            | Route::ConnectionError
            | Route::NotFound(_) => AccessLevel::Public,
            Route::Wizard(_) => AccessLevel::Wizard,
            Route::Dashboard(_) | Route::Metadata | Route::ConfigurationPage { .. } => {
                AccessLevel::Admin
            }
            _ => AccessLevel::User,
        }
    }

    /// Public (no-login) page per `PUBLIC_PATHS` (X-137); the parental-control lockout (X-101)
    /// ignores these.
    pub fn is_public(&self) -> bool {
        matches!(
            self,
            Route::AddServer
                | Route::SelectServer
                | Route::Login { .. }
                | Route::ForgotPassword
                | Route::ForgotPasswordPin
                | Route::ConnectionError
                | Route::Wizard(_)
        )
    }

    /// Start pages (`/home`, `/login`, `/selectserver`): back is unavailable there (X-135).
    pub fn is_start_page(&self) -> bool {
        matches!(self, Route::Home { .. } | Route::Login { .. } | Route::SelectServer)
    }

    /// Fullscreen pages (no header, no now-playing bar; X-141).
    pub fn is_fullscreen(&self) -> bool {
        matches!(self, Route::Video | Route::Queue)
    }

    /// The lyrics page (X-154).
    pub fn is_lyrics_page(&self) -> bool {
        matches!(self, Route::Lyrics)
    }

    /// Effective tab of a library route (X-147): the explicit `tab`, else the default from the
    /// user's landing setting. `landing` looks up a user-setting key (e.g. `landing-<id>`).
    /// `None` for non-library routes.
    pub fn library_tab(&self, landing: impl Fn(&str) -> Option<String>) -> Option<u8> {
        let Route::Library { kind, parent_id, collection_type, tab } = self else {
            return None;
        };
        Some(tab.unwrap_or_else(|| {
            let value = landing_setting_key(collection_type.as_deref(), parent_id.as_deref())
                .and_then(|key| landing(&key));
            kind.default_tab(value.as_deref())
        }))
    }

    // --- Shortcut navigations (X-153) ---------------------------------------------------------

    /// `showLocalLogin(serverId)` → `login?serverid=`.
    pub fn local_login(server_id: Option<String>) -> Route {
        Route::Login { server_id, url: None }
    }

    /// `goHome` → `home`.
    pub fn home() -> Route {
        Route::Home { tab: 0 }
    }

    /// `showFavorites` → `home?tab=1`.
    pub fn favorites() -> Route {
        Route::Home { tab: 1 }
    }

    /// `showSettings` → `mypreferencesmenu` (also the `settings` named target, X-148).
    pub fn settings() -> Route {
        Route::Prefs(PrefsPage::Menu { user_id: None })
    }

    /// `showSearch` → `search`.
    pub fn search() -> Route {
        Route::Search { query: None, parent_id: None, collection_type: None }
    }

    /// `showLiveTV` → `livetv`.
    pub fn live_tv() -> Route {
        live_tv_tab(None)
    }

    /// `showGuide` → `livetv?tab=1`.
    pub fn guide() -> Route {
        live_tv_tab(Some(1))
    }

    /// `showRecordedTV` → `livetv?tab=3` (also the `recordedtv` named target, X-148).
    pub fn recorded_tv() -> Route {
        live_tv_tab(Some(3))
    }

    /// `showNowPlaying` → `queue`.
    pub fn now_playing() -> Route {
        Route::Queue
    }

    /// `showVideoOsd` → `video`.
    pub fn video_osd() -> Route {
        Route::Video
    }

    /// `showSelectServer` → `selectserver`.
    pub fn select_server() -> Route {
        Route::SelectServer
    }

    /// `wizard` named target → wizard start (X-148).
    pub fn wizard() -> Route {
        Route::Wizard(WizardStep::Start)
    }

    /// `manageserver` named target → `dashboard` (X-148).
    pub fn manage_server() -> Route {
        Route::Dashboard(DashRoute::Overview)
    }

    /// `nextup` named target → `list?type=nextup&serverId=` (X-148).
    pub fn next_up(server_id: Option<String>) -> Route {
        Route::List(ListQuery { item_type: Some("nextup".into()), server_id, ..Default::default() })
    }
}

fn live_tv_tab(tab: Option<u8>) -> Route {
    Route::Library { kind: LibraryKind::LiveTv, parent_id: None, collection_type: None, tab }
}

/// Parsed query string with case-insensitive keys. Empty values count as absent, like the web's
/// `getParameterByName(...) || ''` checks.
struct Query(Vec<(String, String)>);

impl Query {
    fn parse(query: &str) -> Self {
        Query(form_urlencoded::parse(query.as_bytes()).into_owned().collect())
    }

    fn get(&self, key: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    }

    fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key)?.to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    fn tab(&self) -> Option<u8> {
        self.get("tab")?.trim().parse().ok()
    }
}

fn with_query(path: String, pairs: &[(&str, Option<String>)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    let mut any = false;
    for (k, v) in pairs {
        if let Some(v) = v {
            ser.append_pair(k, v);
            any = true;
        }
    }
    if any { format!("{path}?{}", ser.finish()) } else { path }
}

fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_segment(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------------------------
// Item → route mapping (X-148…X-152)
// ---------------------------------------------------------------------------------------------

/// Options of `getRouteUrl` beyond the context.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemRouteOptions {
    /// Navigation context (`folders`, `livetv`, `tvshows`, …).
    pub context: Option<String>,
    /// Library scope for genre/studio/tag lists.
    pub parent_id: Option<String>,
    /// Home section; `latest` selects the library's "latest" tab.
    pub section: Option<String>,
    /// Fallback when the item has no `ServerId`.
    pub server_id: Option<String>,
    /// Fallback when the item has no `Type` (e.g. `SeriesTimer`).
    pub item_type: Option<String>,
    /// Legacy layouts (TV, desktop-legacy, mobile-legacy) lack the modern-only library pages
    /// (X-142). Defaults to the modern layout.
    pub legacy_layout: bool,
}

/// Route for an item (`appRouter.getRouteUrl`, X-150…X-152) in the modern layout's route set.
pub fn route_for_item(item: &BaseItemDto, context: Option<&str>) -> Route {
    route_for_item_with(
        item,
        &ItemRouteOptions { context: context.map(str::to_owned), ..Default::default() },
    )
}

/// Route for an item with full `getRouteUrl` options (X-126, X-150…X-152).
pub fn route_for_item_with(item: &BaseItemDto, options: &ItemRouteOptions) -> Route {
    let id = item.id.clone();
    let server_id = item.server_id.clone().or_else(|| options.server_id.clone());
    let item_type: Option<&str> =
        item.r#type.as_ref().map(|t| t.as_str()).or(options.item_type.as_deref());
    let context = options.context.as_deref();
    let latest = options.section.as_deref() == Some("latest");
    let modern = !options.legacy_layout;
    let item_id = || id.clone().unwrap_or_default();

    // X-150
    if item_type == Some("SeriesTimer") {
        return series_timer_route(item_id(), server_id);
    }
    if item.collection_type == Some(CollectionType::Livetv) {
        return Route::Library {
            kind: LibraryKind::LiveTv,
            parent_id: None,
            collection_type: Some("livetv".into()),
            tab: None,
        };
    }

    // X-126
    match item_type {
        Some("Genre") => return genre_route(item_id(), server_id, context, options.parent_id.clone()),
        Some("MusicGenre") => {
            return music_genre_route(item_id(), server_id, options.parent_id.clone());
        }
        Some("Studio") => return studio_route(item_id(), server_id, options.parent_id.clone()),
        _ => {}
    }

    // X-151
    let is_local = id.as_deref().is_some_and(|i| i.starts_with("local"));
    if context != Some("folders") && !is_local {
        let library = |kind: LibraryKind, collection_type: Option<&str>, tab: Option<u8>| {
            Route::Library {
                kind,
                parent_id: Some(item_id()),
                collection_type: collection_type.map(str::to_owned),
                tab,
            }
        };
        let latest_tab = |t: u8| latest.then_some(t);
        match &item.collection_type {
            Some(CollectionType::Books) if modern => {
                return library(LibraryKind::Books, Some("books"), latest_tab(3));
            }
            Some(CollectionType::Movies) => {
                return library(LibraryKind::Movies, Some("movies"), latest_tab(1));
            }
            Some(CollectionType::Tvshows) => {
                return library(LibraryKind::Tv, Some("tvshows"), latest_tab(1));
            }
            Some(CollectionType::Music) => {
                return library(LibraryKind::Music, Some("music"), latest_tab(1));
            }
            Some(CollectionType::Homevideos) if modern => {
                return library(LibraryKind::HomeVideos, None, None);
            }
            Some(CollectionType::Musicvideos) if modern => {
                return library(LibraryKind::MusicVideos, Some("musicvideos"), latest_tab(1));
            }
            Some(CollectionType::Boxsets) if modern => {
                return library(LibraryKind::BoxSets, Some("boxsets"), None);
            }
            Some(CollectionType::Playlists) if modern => {
                return library(LibraryKind::Playlists, Some("playlists"), None);
            }
            None if modern && item_type == Some("CollectionFolder") => {
                return library(LibraryKind::Mixed, Some("mixed"), latest_tab(1));
            }
            _ => {}
        }
    }

    // X-152
    const DETAILS_TYPES: [&str; 9] = [
        "Playlist",
        "TvChannel",
        "Program",
        "BoxSet",
        "MusicAlbum",
        "MusicGenre",
        "Person",
        "Recording",
        "MusicArtist",
    ];
    if item_type.is_some_and(|t| DETAILS_TYPES.contains(&t)) {
        return Route::Details(DetailsTarget::item(item_id(), server_id));
    }
    if matches!(item_type, Some("Series" | "Season" | "Episode")) {
        return Route::Details(DetailsTarget {
            lookup: DetailsLookup::Item(item_id()),
            server_id,
            context: context.map(str::to_owned),
        });
    }
    if item.is_folder == Some(true) {
        return match id {
            Some(id) => Route::List(ListQuery {
                parent_id: Some(id),
                server_id,
                ..Default::default()
            }),
            // The web returns `#` (stay put); home is the closest native equivalent.
            None => Route::home(),
        };
    }
    Route::Details(DetailsTarget::item(item_id(), server_id))
}

/// SeriesTimer → `details?seriesTimerId=&serverId=` (X-150).
pub fn series_timer_route(id: impl Into<String>, server_id: Option<String>) -> Route {
    Route::Details(DetailsTarget {
        lookup: DetailsLookup::SeriesTimer(id.into()),
        server_id,
        context: None,
    })
}

/// Genre → `list?genreId=&serverId=` (+`type=Programs` in the livetv context, +`parentId`) (X-126).
pub fn genre_route(
    id: impl Into<String>,
    server_id: Option<String>,
    context: Option<&str>,
    parent_id: Option<String>,
) -> Route {
    Route::List(ListQuery {
        genre_id: Some(id.into()),
        item_type: (context == Some("livetv")).then(|| "Programs".to_owned()),
        server_id,
        parent_id,
        ..Default::default()
    })
}

/// MusicGenre → `list?musicGenreId=&serverId=` (+`parentId`) (X-126).
pub fn music_genre_route(id: impl Into<String>, server_id: Option<String>, parent_id: Option<String>) -> Route {
    Route::List(ListQuery { music_genre_id: Some(id.into()), server_id, parent_id, ..Default::default() })
}

/// Studio → `list?studioId=&serverId=` (+`parentId`) (X-126).
pub fn studio_route(id: impl Into<String>, server_id: Option<String>, parent_id: Option<String>) -> Route {
    Route::List(ListQuery { studio_id: Some(id.into()), server_id, parent_id, ..Default::default() })
}

/// Tag → `list?type=tag&tag=&serverId=` (+`parentId`) (X-126).
pub fn tag_route(tag: impl Into<String>, server_id: Option<String>, parent_id: Option<String>) -> Route {
    Route::List(ListQuery {
        item_type: Some("tag".into()),
        tag: Some(tag.into()),
        server_id,
        parent_id,
        ..Default::default()
    })
}

/// Options of the `list` named target (X-148).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListTargetOptions {
    /// `itemTypes` → `type`.
    pub item_types: Option<String>,
    /// `&IsFavorite=true`
    pub is_favorite: bool,
    /// `&IsAiring=true`
    pub is_airing: bool,
    /// `&IsMovie=true`
    pub is_movie: bool,
    /// `&IsSeries=true&IsMovie=false&IsNews=false`
    pub is_series: bool,
    /// `&IsSports=true`
    pub is_sports: bool,
    /// `&IsKids=true`
    pub is_kids: bool,
    /// `&IsNews=true`
    pub is_news: bool,
    /// `&parentId=`
    pub parent_id: Option<String>,
}

/// The `list` named target (X-148). Flags are applied in the web's order, so `is_series`
/// followed by `is_movie`/`is_news` overrides resolve the same way as the query string would.
pub fn list_route(server_id: Option<String>, options: &ListTargetOptions) -> Route {
    let mut q = ListQuery { server_id, item_type: options.item_types.clone(), ..Default::default() };
    // URLSearchParams.get returns the first occurrence, so earlier flags win.
    let set = |slot: &mut Option<bool>, v: bool| {
        if slot.is_none() {
            *slot = Some(v);
        }
    };
    if options.is_favorite {
        set(&mut q.is_favorite, true);
    }
    if options.is_airing {
        set(&mut q.is_airing, true);
    }
    if options.is_movie {
        set(&mut q.is_movie, true);
    }
    if options.is_series {
        set(&mut q.is_series, true);
        set(&mut q.is_movie, false);
        set(&mut q.is_news, false);
    }
    if options.is_sports {
        set(&mut q.is_sports, true);
    }
    if options.is_kids {
        set(&mut q.is_kids, true);
    }
    if options.is_news {
        set(&mut q.is_news, true);
    }
    q.parent_id = options.parent_id.clone();
    Route::List(q)
}

/// The `livetv` named target with a section (X-149).
pub fn live_tv_section_route(section: Option<&str>, server_id: Option<String>) -> Route {
    let programs = |f: fn(&mut ListQuery)| {
        let mut q = ListQuery {
            item_type: Some("Programs".into()),
            server_id: server_id.clone(),
            ..Default::default()
        };
        f(&mut q);
        Route::List(q)
    };
    match section {
        Some("programs") => live_tv_tab(Some(0)),
        Some("guide") => live_tv_tab(Some(1)),
        Some("channels") => live_tv_tab(Some(2)),
        Some("dvrschedule") => live_tv_tab(Some(4)),
        Some("seriesrecording") => live_tv_tab(Some(5)),
        Some("movies") => programs(|q| q.is_movie = Some(true)),
        Some("shows") => programs(|q| {
            q.is_series = Some(true);
            q.is_movie = Some(false);
            q.is_news = Some(false);
        }),
        Some("sports") => programs(|q| q.is_sports = Some(true)),
        Some("kids") => programs(|q| q.is_kids = Some(true)),
        Some("news") => programs(|q| q.is_news = Some(true)),
        Some("onnow") => programs(|q| q.is_airing = Some(true)),
        _ => live_tv_tab(None),
    }
}

/// String named targets of `getRouteUrl` (X-148): `settings`, `wizard`, `manageserver`,
/// `recordedtv`, `nextup`. `None` for other names (use [`list_route`] /
/// [`live_tv_section_route`] / [`tag_route`] for the targets that take options).
pub fn named_route(name: &str, server_id: Option<String>) -> Option<Route> {
    Some(match name {
        "settings" => Route::settings(),
        "wizard" => Route::wizard(),
        "manageserver" => Route::manage_server(),
        "recordedtv" => Route::recorded_tv(),
        "nextup" => Route::next_up(server_id),
        "livetv" => live_tv_section_route(None, server_id),
        _ => return None,
    })
}

/// Whether a raw path is one of the web's `PUBLIC_PATHS` (X-137).
pub fn is_public_path(path: &str) -> bool {
    const PUBLIC_PATHS: [&str; 11] = [
        "/addserver",
        "/selectserver",
        "/login",
        "/forgotpassword",
        "/forgotpasswordpin",
        "/wizardremoteaccess",
        "/wizardfinish",
        "/wizardlibrary",
        "/wizardsettings",
        "/wizardstart",
        "/wizarduser",
    ];
    PUBLIC_PATHS.contains(&path) || Route::parse(path).is_public()
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::BaseItemKind;

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    fn lib(kind: LibraryKind, parent: Option<&str>, ct: Option<&str>, tab: Option<u8>) -> Route {
        Route::Library {
            kind,
            parent_id: parent.map(str::to_owned),
            collection_type: ct.map(str::to_owned),
            tab,
        }
    }

    #[test]
    fn parses_every_route_in_table() {
        let table: Vec<(&str, Route)> = vec![
            // X-140
            ("/", Route::Home { tab: 0 }),
            ("", Route::Home { tab: 0 }),
            ("#/", Route::Home { tab: 0 }),
            // X-141 modern user routes
            ("/home", Route::Home { tab: 0 }),
            ("#/home?tab=1", Route::Home { tab: 1 }),
            ("home?tab=1", Route::Home { tab: 1 }),
            ("/homevideos?topParentId=h1", lib(LibraryKind::HomeVideos, Some("h1"), None, None)),
            ("/livetv?collectionType=livetv", lib(LibraryKind::LiveTv, None, Some("livetv"), None)),
            ("/livetv?tab=3", lib(LibraryKind::LiveTv, None, None, Some(3))),
            (
                "/movies?topParentId=m1&collectionType=movies&tab=2",
                lib(LibraryKind::Movies, Some("m1"), Some("movies"), Some(2)),
            ),
            ("/music?topParentId=a", lib(LibraryKind::Music, Some("a"), None, None)),
            ("/books?topParentId=b&tab=3", lib(LibraryKind::Books, Some("b"), None, Some(3))),
            ("/musicvideos?topParentId=mv", lib(LibraryKind::MusicVideos, Some("mv"), None, None)),
            ("/boxsets?topParentId=bs", lib(LibraryKind::BoxSets, Some("bs"), None, None)),
            ("/playlists?topParentId=pl", lib(LibraryKind::Playlists, Some("pl"), None, None)),
            (
                "/mixed?topParentId=x&collectionType=mixed",
                lib(LibraryKind::Mixed, Some("x"), Some("mixed"), None),
            ),
            ("/tv?topParentId=t", lib(LibraryKind::Tv, Some("t"), None, None)),
            ("/TV?topParentId=t", lib(LibraryKind::Tv, Some("t"), None, None)),
            ("/mypreferencesdisplay", Route::Prefs(PrefsPage::Display { user_id: None })),
            ("/mypreferencesmenu?userId=u1", Route::Prefs(PrefsPage::Menu { user_id: s("u1") })),
            ("/mypreferenceshome?userId=u1", Route::Prefs(PrefsPage::Home { user_id: s("u1") })),
            (
                "/mypreferencesplayback?userId=u1",
                Route::Prefs(PrefsPage::Playback { user_id: s("u1") }),
            ),
            (
                "/mypreferencessubtitles?userId=u1",
                Route::Prefs(PrefsPage::Subtitles { user_id: s("u1") }),
            ),
            (
                "/mypreferencescontrols?userId=u1",
                Route::Prefs(PrefsPage::Controls { user_id: s("u1") }),
            ),
            (
                "/quickconnect?userId=u&code=123456",
                Route::QuickConnect { user_id: s("u"), code: s("123456") },
            ),
            (
                "/search?query=star%20wars&parentId=p&collectionType=movies",
                Route::Search { query: s("star wars"), parent_id: s("p"), collection_type: s("movies") },
            ),
            ("/search", Route::search()),
            ("/userprofile?userId=u", Route::Profile { user_id: s("u") }),
            ("/userprofile", Route::Profile { user_id: None }),
            ("/details?id=i1&serverId=s1", Route::Details(DetailsTarget::item("i1", s("s1")))),
            (
                "/details?id=i1&context=tvshows&serverId=s1",
                Route::Details(DetailsTarget {
                    lookup: DetailsLookup::Item("i1".into()),
                    server_id: s("s1"),
                    context: s("tvshows"),
                }),
            ),
            ("/details?seriesTimerId=t1&serverId=s1", series_timer_route("t1", s("s1"))),
            (
                "/details?genre=Action",
                Route::Details(DetailsTarget {
                    lookup: DetailsLookup::Genre("Action".into()),
                    server_id: None,
                    context: None,
                }),
            ),
            (
                "/details?musicgenre=Rock%20%26%20Roll",
                Route::Details(DetailsTarget {
                    lookup: DetailsLookup::MusicGenre("Rock & Roll".into()),
                    server_id: None,
                    context: None,
                }),
            ),
            (
                "/details?musicartist=ABBA",
                Route::Details(DetailsTarget {
                    lookup: DetailsLookup::MusicArtist("ABBA".into()),
                    server_id: None,
                    context: None,
                }),
            ),
            (
                "/details?serverId=s1",
                Route::Details(DetailsTarget {
                    lookup: DetailsLookup::Invalid,
                    server_id: s("s1"),
                    context: None,
                }),
            ),
            // `id` wins over the other lookups (X-124 order).
            ("/details?genre=x&id=i9", Route::Details(DetailsTarget::item("i9", None))),
            ("/lyrics", Route::Lyrics),
            ("/downloads", Route::Downloads),
            ("/saved", Route::Saved),
            ("/words?id=s1&scope=season", Route::FirstWords { id: "s1".into(), scope: WordScope::Season }),
            ("/words?id=e1&scope=episode", Route::FirstWords { id: "e1".into(), scope: WordScope::Episode }),
            ("/queue", Route::Queue),
            ("/video", Route::Video),
            // X-144 list params
            (
                "/list?type=Programs&IsSeries=true&IsMovie=false&IsNews=false&IsAiring=true\
                 &IsSports=true&IsKids=true&IsFavorite=true&serverId=s&parentId=p",
                Route::List(ListQuery {
                    item_type: s("Programs"),
                    parent_id: s("p"),
                    server_id: s("s"),
                    is_favorite: Some(true),
                    is_airing: Some(true),
                    is_movie: Some(false),
                    is_series: Some(true),
                    is_news: Some(false),
                    is_sports: Some(true),
                    is_kids: Some(true),
                    ..Default::default()
                }),
            ),
            (
                "/list?genreId=g&musicGenreId=mg&studioId=st&personId=pe&artistId=ar&type=Movie",
                Route::List(ListQuery {
                    item_type: s("Movie"),
                    genre_id: s("g"),
                    music_genre_id: s("mg"),
                    studio_id: s("st"),
                    person_id: s("pe"),
                    artist_id: s("ar"),
                    ..Default::default()
                }),
            ),
            ("/list?type=tag&tag=Feel%20Good&serverId=s", tag_route("Feel Good", s("s"), None)),
            // X-143 public routes
            ("/forgotpassword", Route::ForgotPassword),
            ("/forgotpasswordpin", Route::ForgotPasswordPin),
            ("/addserver", Route::AddServer),
            ("/selectserver", Route::SelectServer),
            (
                "/login?serverid=s1&url=%2Fdetails%3Fid%3D1",
                Route::Login { server_id: s("s1"), url: s("/details?id=1") },
            ),
            ("/login", Route::Login { server_id: None, url: None }),
            ("/nope", Route::NotFound("/nope".into())),
            ("/nope?x=1", Route::NotFound("/nope?x=1".into())),
            ("/home/extra", Route::NotFound("/home/extra".into())),
            // X-145 wizard
            ("/wizard", Route::Wizard(WizardStep::Start)),
            ("/wizard/start", Route::Wizard(WizardStep::Start)),
            ("/wizard/user", Route::Wizard(WizardStep::User)),
            ("/wizard/settings", Route::Wizard(WizardStep::Settings)),
            ("/wizard/library", Route::Wizard(WizardStep::Library)),
            ("/wizard/remoteaccess", Route::Wizard(WizardStep::RemoteAccess)),
            ("/wizard/finish", Route::Wizard(WizardStep::Finish)),
            ("/wizardstart", Route::Wizard(WizardStep::Start)),
            ("/wizard/bogus", Route::NotFound("/wizard/bogus".into())),
            // X-146 admin
            ("/dashboard", Route::Dashboard(DashRoute::Overview)),
            ("/dashboard/", Route::Dashboard(DashRoute::Overview)),
            ("/dashboard/activity", Route::Dashboard(DashRoute::Activity { user_activity: None })),
            (
                "/dashboard/activity?useractivity=false",
                Route::Dashboard(DashRoute::Activity { user_activity: Some(false) }),
            ),
            ("/dashboard/backups", Route::Dashboard(DashRoute::Backups)),
            ("/dashboard/branding", Route::Dashboard(DashRoute::Branding)),
            ("/dashboard/devices", Route::Dashboard(DashRoute::Devices)),
            ("/dashboard/settings", Route::Dashboard(DashRoute::Settings)),
            ("/dashboard/keys", Route::Dashboard(DashRoute::Keys)),
            ("/dashboard/libraries", Route::Dashboard(DashRoute::Libraries)),
            ("/dashboard/libraries/display", Route::Dashboard(DashRoute::LibrariesDisplay)),
            ("/dashboard/libraries/metadata", Route::Dashboard(DashRoute::LibrariesMetadata)),
            ("/dashboard/libraries/nfo", Route::Dashboard(DashRoute::LibrariesNfo)),
            ("/dashboard/livetv", Route::Dashboard(DashRoute::LiveTv)),
            ("/dashboard/livetv/recordings", Route::Dashboard(DashRoute::LiveTvRecordings)),
            (
                "/dashboard/livetv/guide?type=xmltv&id=p1",
                Route::Dashboard(DashRoute::LiveTvGuideProvider {
                    provider_type: s("xmltv"),
                    id: s("p1"),
                }),
            ),
            (
                "/dashboard/livetv/tuner?id=t1",
                Route::Dashboard(DashRoute::LiveTvTuner { id: s("t1") }),
            ),
            ("/dashboard/livetv/tuner", Route::Dashboard(DashRoute::LiveTvTuner { id: None })),
            ("/dashboard/logs", Route::Dashboard(DashRoute::Logs)),
            (
                "/dashboard/logs/log_20261214.log",
                Route::Dashboard(DashRoute::LogFile { file: "log_20261214.log".into() }),
            ),
            (
                "/dashboard/logs/FFmpeg.Transcode%20A.log",
                Route::Dashboard(DashRoute::LogFile { file: "FFmpeg.Transcode A.log".into() }),
            ),
            ("/dashboard/networking", Route::Dashboard(DashRoute::Networking)),
            ("/dashboard/playback/resume", Route::Dashboard(DashRoute::PlaybackResume)),
            ("/dashboard/playback/streaming", Route::Dashboard(DashRoute::PlaybackStreaming)),
            ("/dashboard/playback/transcoding", Route::Dashboard(DashRoute::PlaybackTranscoding)),
            ("/dashboard/playback/trickplay", Route::Dashboard(DashRoute::PlaybackTrickplay)),
            ("/dashboard/plugins", Route::Dashboard(DashRoute::Plugins)),
            ("/dashboard/plugins/catalog", Route::Dashboard(DashRoute::Plugins)),
            ("/dashboard/plugins/repositories", Route::Dashboard(DashRoute::PluginRepositories)),
            (
                "/dashboard/plugins/AbC123?name=Trakt",
                Route::Dashboard(DashRoute::Plugin { plugin_id: "AbC123".into(), name: s("Trakt") }),
            ),
            ("/dashboard/tasks", Route::Dashboard(DashRoute::Tasks)),
            ("/dashboard/tasks/t9", Route::Dashboard(DashRoute::Task { id: "t9".into() })),
            ("/dashboard/users", Route::Dashboard(DashRoute::Users)),
            ("/dashboard/users/add", Route::Dashboard(DashRoute::UserAdd)),
            (
                "/dashboard/users/U1/profile",
                Route::Dashboard(DashRoute::UserEdit { user_id: "U1".into(), tab: UserTab::Profile }),
            ),
            (
                "/dashboard/users/U1/access",
                Route::Dashboard(DashRoute::UserEdit { user_id: "U1".into(), tab: UserTab::Access }),
            ),
            (
                "/dashboard/users/U1/parentalcontrol",
                Route::Dashboard(DashRoute::UserEdit {
                    user_id: "U1".into(),
                    tab: UserTab::ParentalControl,
                }),
            ),
            (
                "/dashboard/users/U1/password",
                Route::Dashboard(DashRoute::UserEdit { user_id: "U1".into(), tab: UserTab::Password }),
            ),
            ("/dashboard/users/U1/bogus", Route::NotFound("/dashboard/users/U1/bogus".into())),
            ("/dashboard/nope", Route::NotFound("/dashboard/nope".into())),
            ("/metadata", Route::Metadata),
            ("/configurationpage?name=TraktConfig", Route::ConfigurationPage { name: s("TraktConfig") }),
            // Full URLs from protocol handlers / the CLI.
            ("https://jf.example/web/#/details?id=z", Route::Details(DetailsTarget::item("z", None))),
            ("https://jf.example/web/index.html#!/home", Route::Home { tab: 0 }),
        ];

        for (input, expected) in &table {
            assert_eq!(&Route::parse(input), expected, "parse({input:?})");
            // Canonical form round-trips (dashboard plugin catalog etc. canonicalise).
            let path = expected.to_path();
            assert_eq!(&Route::parse(&path), expected, "round trip of {input:?} via {path:?}");
            assert!(path.starts_with('/'), "{path}");
        }
    }

    #[test]
    fn to_path_is_canonical() {
        assert_eq!(Route::Home { tab: 0 }.to_path(), "/home");
        assert_eq!(Route::favorites().to_path(), "/home?tab=1");
        assert_eq!(Route::recorded_tv().to_path(), "/livetv?tab=3");
        assert_eq!(
            Route::parse("/details?serverId=s&id=i&context=tv").to_path(),
            "/details?id=i&context=tv&serverId=s"
        );
        assert_eq!(tag_route("a b&c", None, None).to_path(), "/list?type=tag&tag=a+b%26c");
        assert_eq!(
            Route::Dashboard(DashRoute::LogFile { file: "a b.log".into() }).to_path(),
            "/dashboard/logs/a%20b.log"
        );
        assert_eq!(Route::Wizard(WizardStep::RemoteAccess).to_path(), "/wizard/remoteaccess");
    }

    #[test]
    fn bang_and_html_redirects() {
        let cases: [(&str, &str, &str, bool); 12] = [
            ("#!/details?id=1", "/details", "id=1", true),
            ("!/home", "/home", "", true),
            ("/!list?type=nextup", "/list", "type=nextup", true),
            ("#/!home", "/home", "", true),
            ("/wizardstart.html", "/wizard/start", "", true),
            ("/wizardremoteaccess.html?x=1", "/wizard/remoteaccess", "x=1", true),
            ("/WizardUser.HTML", "/wizard/User", "", true),
            ("/mypreferencesmenu.html?userId=u", "/mypreferencesmenu", "userId=u", true),
            ("#!/movies.html?topParentId=m", "/movies", "topParentId=m", true),
            ("#/details?id=1", "/details", "id=1", false),
            ("details?id=1#section", "/details", "id=1", false),
            ("/home/", "/home", "", false),
        ];
        for (input, path, query, deprecated) in cases {
            let n = NormalizedPath::new(input);
            assert_eq!(
                (n.path.as_str(), n.query.as_str(), n.deprecated),
                (path, query, deprecated),
                "{input:?}"
            );
        }

        assert_eq!(Route::parse("#!/details?id=1"), Route::Details(DetailsTarget::item("1", None)));
        assert_eq!(Route::parse("/wizarduser.html"), Route::Wizard(WizardStep::User));
        assert_eq!(Route::parse("/wizardfinish.html"), Route::Wizard(WizardStep::Finish));
        assert_eq!(
            Route::parse("/mypreferencesmenu.html?userId=u"),
            Route::Prefs(PrefsPage::Menu { user_id: s("u") })
        );
        assert_eq!(Route::parse("/selectserver.html"), Route::SelectServer);
        assert_eq!(Route::parse("/dashboard/users.html"), Route::Dashboard(DashRoute::Users));
        assert_eq!(Route::parse("/index.html"), Route::NotFound("/index".into()));
        // `/.html` → `/` → home, as in the web's FallbackRoute.
        assert_eq!(Route::parse("/.html"), Route::Home { tab: 0 });
    }

    fn item(kind: Option<BaseItemKind>, ct: Option<CollectionType>, folder: bool) -> BaseItemDto {
        BaseItemDto {
            id: s("ID"),
            server_id: s("SRV"),
            r#type: kind,
            collection_type: ct,
            is_folder: Some(folder),
            ..Default::default()
        }
    }

    /// Table-driven against the web's `getRouteUrl` output (X-150…X-152, X-126).
    #[test]
    fn item_routing_matches_web() {
        use BaseItemKind as K;
        use CollectionType as C;
        let cf = |ct| item(Some(K::CollectionFolder), ct, true);
        let opts = |context: Option<&str>, section: Option<&str>, parent: Option<&str>, legacy: bool| {
            ItemRouteOptions {
                context: context.map(str::to_owned),
                section: section.map(str::to_owned),
                parent_id: parent.map(str::to_owned),
                legacy_layout: legacy,
                ..Default::default()
            }
        };
        let none = opts(None, None, None, false);
        let legacy = opts(None, None, None, true);
        let latest = opts(None, Some("latest"), None, false);

        let table: Vec<(BaseItemDto, ItemRouteOptions, &str)> = vec![
            // X-151 libraries (modern)
            (cf(Some(C::Books)), none.clone(), "#/books?topParentId=ID&collectionType=books"),
            (cf(Some(C::Books)), latest.clone(), "#/books?topParentId=ID&collectionType=books&tab=3"),
            (cf(Some(C::Movies)), none.clone(), "#/movies?topParentId=ID&collectionType=movies"),
            (cf(Some(C::Movies)), latest.clone(), "#/movies?topParentId=ID&collectionType=movies&tab=1"),
            (cf(Some(C::Tvshows)), none.clone(), "#/tv?topParentId=ID&collectionType=tvshows"),
            (cf(Some(C::Tvshows)), latest.clone(), "#/tv?topParentId=ID&collectionType=tvshows&tab=1"),
            (cf(Some(C::Music)), latest.clone(), "#/music?topParentId=ID&collectionType=music&tab=1"),
            (cf(Some(C::Homevideos)), latest.clone(), "#/homevideos?topParentId=ID"),
            (
                cf(Some(C::Musicvideos)),
                latest.clone(),
                "#/musicvideos?topParentId=ID&collectionType=musicvideos&tab=1",
            ),
            (cf(Some(C::Boxsets)), latest.clone(), "#/boxsets?topParentId=ID&collectionType=boxsets"),
            (
                cf(Some(C::Playlists)),
                none.clone(),
                "#/playlists?topParentId=ID&collectionType=playlists",
            ),
            (cf(None), none.clone(), "#/mixed?topParentId=ID&collectionType=mixed"),
            (cf(None), latest.clone(), "#/mixed?topParentId=ID&collectionType=mixed&tab=1"),
            // X-151 legacy layout: modern-only libraries open as lists
            (cf(Some(C::Books)), legacy.clone(), "#/list?parentId=ID&serverId=SRV"),
            (cf(Some(C::Homevideos)), legacy.clone(), "#/list?parentId=ID&serverId=SRV"),
            (cf(None), legacy.clone(), "#/list?parentId=ID&serverId=SRV"),
            (cf(Some(C::Movies)), legacy.clone(), "#/movies?topParentId=ID&collectionType=movies"),
            // folders context and local items skip the library mapping
            (
                cf(Some(C::Movies)),
                opts(Some("folders"), None, None, false),
                "#/list?parentId=ID&serverId=SRV",
            ),
            (
                BaseItemDto { id: s("local:1"), ..cf(Some(C::Movies)) },
                none.clone(),
                "#/list?parentId=local:1&serverId=SRV",
            ),
            // X-150
            (cf(Some(C::Livetv)), none.clone(), "#/livetv?collectionType=livetv"),
            (
                BaseItemDto { r#type: None, ..item(None, None, false) },
                ItemRouteOptions { item_type: s("SeriesTimer"), ..Default::default() },
                "#/details?seriesTimerId=ID&serverId=SRV",
            ),
            // X-126
            (item(Some(K::Genre), None, true), none.clone(), "#/list?genreId=ID&serverId=SRV"),
            (
                item(Some(K::Genre), None, true),
                opts(Some("livetv"), None, Some("P"), false),
                "#/list?genreId=ID&serverId=SRV&type=Programs&parentId=P",
            ),
            (
                item(Some(K::MusicGenre), None, true),
                opts(None, None, Some("P"), false),
                "#/list?musicGenreId=ID&serverId=SRV&parentId=P",
            ),
            (item(Some(K::Studio), None, true), none.clone(), "#/list?studioId=ID&serverId=SRV"),
            // X-152 details types
            (item(Some(K::Playlist), None, true), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::TvChannel), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::Program), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::BoxSet), None, true), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::MusicAlbum), None, true), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::Person), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::Recording), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            (item(Some(K::MusicArtist), None, true), none.clone(), "#/details?id=ID&serverId=SRV"),
            (
                item(Some(K::Series), None, true),
                opts(Some("tvshows"), None, None, false),
                "#/details?id=ID&context=tvshows&serverId=SRV",
            ),
            (item(Some(K::Season), None, true), none.clone(), "#/details?id=ID&serverId=SRV"),
            (
                item(Some(K::Episode), None, false),
                opts(Some("home"), None, None, false),
                "#/details?id=ID&context=home&serverId=SRV",
            ),
            (item(Some(K::Folder), None, true), none.clone(), "#/list?parentId=ID&serverId=SRV"),
            (item(Some(K::PhotoAlbum), None, true), none.clone(), "#/list?parentId=ID&serverId=SRV"),
            (item(Some(K::Movie), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            (
                item(Some(K::Movie), None, false),
                opts(Some("folders"), None, None, false),
                "#/details?id=ID&serverId=SRV",
            ),
            (item(Some(K::Audio), None, false), none.clone(), "#/details?id=ID&serverId=SRV"),
            // Server id falls back to the options.
            (
                BaseItemDto { server_id: None, ..item(Some(K::Movie), None, false) },
                ItemRouteOptions { server_id: s("OPT"), ..Default::default() },
                "#/details?id=ID&serverId=OPT",
            ),
        ];

        for (i, (it, o, web)) in table.iter().enumerate() {
            let got = route_for_item_with(it, o);
            assert_eq!(got, Route::parse(web), "row {i}: {web}");
            assert_eq!(Route::parse(&got.to_path()), got, "row {i} round trip");
        }

        // The plan's convenience signature.
        let series = item(Some(K::Series), None, true);
        assert_eq!(
            route_for_item(&series, Some("tvshows")),
            Route::parse("#/details?id=ID&context=tvshows&serverId=SRV")
        );
        // A folder without an id has nowhere to go: the web returns `#`.
        let mut no_id = item(Some(K::Folder), None, true);
        no_id.id = None;
        assert_eq!(route_for_item(&no_id, None), Route::home());
    }

    #[test]
    fn named_targets_match_web() {
        // X-148
        assert_eq!(named_route("settings", None), Some(Route::parse("#/mypreferencesmenu")));
        assert_eq!(named_route("wizard", None), Some(Route::parse("#/wizardstart")));
        assert_eq!(named_route("manageserver", None), Some(Route::parse("#/dashboard")));
        // serverId is not part of library routes in the native client.
        assert_eq!(named_route("recordedtv", s("S")), Some(Route::parse("#/livetv?tab=3")));
        assert_eq!(named_route("nextup", s("S")), Some(Route::parse("#/list?type=nextup&serverId=S")));
        assert_eq!(named_route("bogus", None), None);

        let all = ListTargetOptions {
            item_types: s("Movie,Series"),
            is_favorite: true,
            parent_id: s("P"),
            ..Default::default()
        };
        assert_eq!(
            list_route(s("S"), &all),
            Route::parse("#/list?serverId=S&type=Movie,Series&IsFavorite=true&parentId=P")
        );
        let series = ListTargetOptions {
            item_types: s("Programs"),
            is_series: true,
            is_news: true,
            ..Default::default()
        };
        // URLSearchParams.get returns the first IsNews (false).
        assert_eq!(
            list_route(s("S"), &series),
            Route::parse("#/list?serverId=S&type=Programs&IsSeries=true&IsMovie=false&IsNews=false&IsNews=true")
        );

        // X-149
        let web = [
            ("programs", "#/livetv?tab=0&serverId=S"),
            ("guide", "#/livetv?tab=1&serverId=S"),
            ("channels", "#/livetv?tab=2&serverId=S"),
            ("dvrschedule", "#/livetv?tab=4&serverId=S"),
            ("seriesrecording", "#/livetv?tab=5&serverId=S"),
            ("movies", "#/list?type=Programs&IsMovie=true&serverId=S"),
            ("shows", "#/list?type=Programs&IsSeries=true&IsMovie=false&IsNews=false&serverId=S"),
            ("sports", "#/list?type=Programs&IsSports=true&serverId=S"),
            ("kids", "#/list?type=Programs&IsKids=true&serverId=S"),
            ("news", "#/list?type=Programs&IsNews=true&serverId=S"),
            ("onnow", "#/list?type=Programs&IsAiring=true&serverId=S"),
            ("other", "#/livetv?serverId=S"),
        ];
        for (section, url) in web {
            assert_eq!(live_tv_section_route(Some(section), s("S")), Route::parse(url), "{section}");
        }
        assert_eq!(live_tv_section_route(None, s("S")), Route::parse("#/livetv"));

        // X-126 tag
        assert_eq!(
            tag_route("Feel Good", s("S"), s("P")),
            Route::parse("#/list?type=tag&tag=Feel%20Good&serverId=S&parentId=P")
        );

        // X-153 shortcuts
        let shortcuts = [
            (Route::local_login(s("S")), "login?serverid=S"),
            (Route::video_osd(), "video"),
            (Route::select_server(), "selectserver"),
            (Route::settings(), "mypreferencesmenu"),
            (Route::now_playing(), "queue"),
            (Route::guide(), "livetv?tab=1"),
            (Route::home(), "home"),
            (Route::search(), "search"),
            (Route::live_tv(), "livetv"),
            (Route::recorded_tv(), "livetv?tab=3"),
            (Route::favorites(), "home?tab=1"),
        ];
        for (route, path) in shortcuts {
            assert_eq!(route, Route::parse(path), "{path}");
        }
    }

    #[test]
    fn library_default_tabs() {
        // X-147 tab tables
        assert_eq!(LibraryKind::LiveTv.tabs().len(), 6);
        assert_eq!(LibraryKind::Books.tabs()[3], LibraryTab::Suggestions);
        assert_eq!(LibraryKind::BoxSets.tabs(), &[LibraryTab::Collections, LibraryTab::Favorites, LibraryTab::Genres]);
        assert_eq!(LibraryKind::Movies.tabs()[7], LibraryTab::Persons);
        assert_eq!(LibraryKind::Music.tabs()[2], LibraryTab::AlbumArtists);
        assert_eq!(LibraryKind::Tv.tabs()[4], LibraryTab::Studios);
        assert_eq!(LibraryKind::Tv.tabs().len(), 9);
        assert_eq!(LibraryKind::HomeVideos.tabs()[2], LibraryTab::PhotoAlbums);
        assert_eq!(LibraryKind::MusicVideos.tabs()[2], LibraryTab::MusicVideos);
        assert_eq!(LibraryKind::Playlists.tabs().len(), 2);
        assert_eq!(LibraryKind::Mixed.tabs()[2], LibraryTab::Mixed);

        // Landing setting decides; unknown/absent values fall back to the default view.
        assert_eq!(LibraryKind::Movies.default_tab(Some("genres")), 4);
        assert_eq!(LibraryKind::Tv.default_tab(Some("upcoming")), 2);
        assert_eq!(LibraryKind::LiveTv.default_tab(Some("seriestimers")), 5);
        assert_eq!(LibraryKind::Music.default_tab(Some("upcoming")), 0);
        assert_eq!(LibraryKind::Music.default_tab(Some("bogus")), 0);
        assert_eq!(LibraryKind::Music.default_tab(None), 0);

        assert_eq!(landing_setting_key(Some("livetv"), Some("L")), Some("landing-livetv".into()));
        assert_eq!(landing_setting_key(Some("movies"), Some("M")), Some("landing-M".into()));
        assert_eq!(landing_setting_key(None, None), None);

        let settings = |key: &str| match key {
            "landing-M" => s("collections"),
            "landing-livetv" => s("guide"),
            _ => None,
        };
        assert_eq!(Route::parse("/movies?topParentId=M").library_tab(settings), Some(3));
        assert_eq!(Route::parse("/movies?topParentId=M&tab=1").library_tab(settings), Some(1));
        assert_eq!(Route::parse("/livetv?collectionType=livetv").library_tab(settings), Some(1));
        assert_eq!(Route::parse("/livetv").library_tab(settings), Some(0));
        assert_eq!(Route::parse("/tv?topParentId=other").library_tab(settings), Some(0));
        assert_eq!(Route::Video.library_tab(settings), None);

        assert!(LibraryKind::Books.is_modern_only());
        assert!(!LibraryKind::Movies.is_modern_only());
        for t in LibraryKind::ALL.iter().flat_map(|k| k.tabs()) {
            assert_eq!(LibraryTab::parse(t.as_str()), Some(*t));
        }
    }

    #[test]
    fn public_routes() {
        // X-137
        for p in [
            "/addserver",
            "/selectserver",
            "/login",
            "/forgotpassword",
            "/forgotpasswordpin",
            "/wizardremoteaccess",
            "/wizardfinish",
            "/wizardlibrary",
            "/wizardsettings",
            "/wizardstart",
            "/wizarduser",
            "/wizard/user",
        ] {
            assert!(is_public_path(p), "{p}");
            assert!(Route::parse(p).is_public(), "{p}");
        }
        for p in ["/home", "/details?id=1", "/dashboard", "/mypreferencesmenu", "/video"] {
            assert!(!is_public_path(p), "{p}");
        }
        assert_eq!(Route::parse("/dashboard/users").access_level(), AccessLevel::Admin);
        assert_eq!(Route::parse("/metadata").access_level(), AccessLevel::Admin);
        assert_eq!(Route::parse("/wizard").access_level(), AccessLevel::Wizard);
        assert_eq!(Route::parse("/home").access_level(), AccessLevel::User);
        assert_eq!(Route::parse("/login").access_level(), AccessLevel::Public);
    }
}
