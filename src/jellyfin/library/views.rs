//! Modern library tab definitions (LIB-001…LIB-049; `constants/views/*.ts`,
//! `constants/libraryRoutes.ts`) and the tab dispatch of `PageTabContent` (LIB-010).

use jellyfin_api::models::BaseItemKind as K;

use crate::jellyfin::route::{LibraryKind, LibraryTab};

/// Suggestion sections (`types/sections.ts` `SectionType`) used by the Suggestions tabs (§J).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SectionType {
    ContinueWatchingMovies,
    ContinueWatchingEpisode,
    ContinueWatchingMixed,
    ContinueReading,
    LatestMovies,
    LatestEpisode,
    LatestMusic,
    LatestMusicVideos,
    LatestBooks,
    LatestMixed,
    NextUp,
    RecentlyPlayedMusic,
    FrequentlyPlayedMusic,
    RecentlyPlayedMusicVideos,
    FrequentlyPlayedMusicVideos,
}

/// What a tab renders (LIB-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabView {
    Items,
    Suggestions,
    Genres,
    Upcoming,
    /// Live TV only (own checklist): programs / recordings / schedule section views.
    Programs,
    Guide,
}

/// `LibraryTabContent` with the defaults of `constants/views/defaults.ts` applied.
#[derive(Debug, Clone, PartialEq)]
pub struct TabDef {
    pub view: LibraryTab,
    /// Collection type of the library (`None` for mixed and playlist tabs).
    pub collection_type: Option<&'static str>,
    pub item_types: Vec<K>,
    pub pagination: bool,
    pub play_all: bool,
    pub queue: bool,
    pub shuffle: bool,
    pub sort: bool,
    pub filter: bool,
    pub new_collection: bool,
    pub new_playlist: bool,
    pub grid_list: bool,
    pub alphabet: bool,
    /// Per-tab empty message (LIB-057).
    pub no_items_message: &'static str,
    pub sections: Vec<SectionType>,
    pub movie_recommendations: bool,
}

impl TabDef {
    fn new(view: LibraryTab, collection_type: Option<&'static str>, item_types: &[K]) -> Self {
        TabDef {
            view,
            collection_type,
            item_types: item_types.to_vec(),
            pagination: true,
            play_all: false,
            queue: false,
            shuffle: false,
            sort: true,
            filter: true,
            new_collection: false,
            new_playlist: false,
            grid_list: true,
            alphabet: true,
            no_items_message: "MessageNoItemsAvailable",
            sections: Vec::new(),
            movie_recommendations: false,
        }
    }

    fn play_shuffle(mut self) -> Self {
        self.play_all = true;
        self.shuffle = true;
        self
    }

    /// The renderer of this tab (LIB-010).
    pub fn tab_view(&self) -> TabView {
        use LibraryTab as T;
        match self.view {
            T::Suggestions => TabView::Suggestions,
            T::Programs | T::Recordings | T::Schedule => TabView::Programs,
            T::Upcoming => TabView::Upcoming,
            T::Genres => TabView::Genres,
            T::Guide => TabView::Guide,
            _ => TabView::Items,
        }
    }

    /// Menu-only tabs hide every toolbar control but the view menu (LIB-060).
    pub fn menu_only(&self) -> bool {
        use LibraryTab as T;
        matches!(self.view, T::Genres | T::Guide | T::Suggestions | T::Programs | T::Recordings | T::Schedule | T::Upcoming)
    }
}

/// Translation key of a tab's label in the view menu (LIB-005, `libraryRoutes.ts`).
pub fn tab_label(kind: LibraryKind, view: LibraryTab) -> &'static str {
    use LibraryTab as T;
    match (kind, view) {
        (LibraryKind::Tv, T::Series) => "Shows",
        (LibraryKind::Tv, T::Upcoming) => "TabUpcoming",
        (LibraryKind::Tv, T::Studios) => "TabNetworks",
        (LibraryKind::LiveTv, T::SeriesTimers) => "Series",
        (_, T::Persons) => "People",
        (_, T::AlbumArtists) => "HeaderAlbumArtists",
        (_, T::PhotoAlbums) => "HeaderPhotoAlbums",
        (_, T::Videos) => "HeaderVideos",
        (LibraryKind::MusicVideos, T::MusicVideos) => "HeaderVideos",
        (_, T::Mixed) => "HeaderMedia",
        (_, T::Movies) => "Movies",
        (_, T::Suggestions) => "Suggestions",
        (_, T::Favorites) => "Favorites",
        (_, T::Collections) => "Collections",
        (_, T::Genres) => "Genres",
        (_, T::Studios) => "Studios",
        (_, T::Playlists) => "Playlists",
        (_, T::Episodes) => "Episodes",
        (_, T::Albums) => "Albums",
        (_, T::Artists) => "Artists",
        (_, T::Songs) => "Songs",
        (_, T::Folders) => "Folders",
        (_, T::Books) => "Books",
        (_, T::Authors) => "Authors",
        (_, T::Photos) => "Photos",
        (_, T::Series) => "Shows",
        (_, T::Upcoming) => "TabUpcoming",
        (_, T::Programs) => "Programs",
        (_, T::Guide) => "Guide",
        (_, T::Channels) => "Channels",
        (_, T::Recordings) => "Recordings",
        (_, T::Schedule) => "Schedule",
        (_, T::SeriesTimers) => "Series",
        (_, T::MusicVideos) => "MusicVideos",
    }
}

fn collections(ct: Option<&'static str>) -> TabDef {
    let mut d = TabDef::new(LibraryTab::Collections, ct, &[K::BoxSet]);
    d.new_collection = true;
    d.no_items_message = "MessageNoCollectionsAvailable";
    d
}

fn playlists() -> TabDef {
    let mut d = TabDef::new(LibraryTab::Playlists, None, &[K::Playlist]);
    d.filter = false;
    d.grid_list = false;
    d.new_playlist = true;
    d.alphabet = false;
    d
}

fn studios(item: K) -> TabDef {
    let mut d = TabDef::new(LibraryTab::Studios, None, &[item]);
    d.grid_list = false;
    d.sort = false;
    d
}

fn persons(ct: Option<&'static str>, view: LibraryTab) -> TabDef {
    let mut d = TabDef::new(view, ct, &[]);
    d.sort = false;
    d
}

fn suggestions(ct: Option<&'static str>, sections: &[SectionType], recs: bool) -> TabDef {
    let mut d = TabDef::new(LibraryTab::Suggestions, ct, &[]);
    d.sections = sections.to_vec();
    d.movie_recommendations = recs;
    d
}

/// The tab definition at `index` of a library page, `None` when out of range.
pub fn tab_def(kind: LibraryKind, index: u8) -> Option<TabDef> {
    use LibraryTab as T;
    use SectionType as S;
    let view = *kind.tabs().get(index as usize)?;
    Some(match kind {
        LibraryKind::Movies => {
            let ct = Some("movies");
            match view {
                T::Movies => TabDef::new(T::Movies, ct, &[K::Movie]).play_shuffle(),
                T::Suggestions => suggestions(ct, &[S::ContinueWatchingMovies, S::LatestMovies], true),
                T::Favorites => TabDef::new(T::Favorites, ct, &[K::Movie]),
                T::Collections => collections(ct),
                T::Genres => TabDef::new(T::Genres, ct, &[K::Movie]),
                T::Studios => studios(K::Movie),
                T::Playlists => playlists(),
                _ => persons(ct, T::Persons),
            }
        }
        LibraryKind::Tv => {
            let ct = Some("tvshows");
            match view {
                T::Series => TabDef::new(T::Series, ct, &[K::Series]).play_shuffle(),
                T::Suggestions => suggestions(ct, &[S::ContinueWatchingEpisode, S::LatestEpisode, S::NextUp], false),
                T::Upcoming => TabDef::new(T::Upcoming, None, &[]),
                T::Genres => TabDef::new(T::Genres, ct, &[K::Series]),
                T::Studios => studios(K::Series),
                T::Episodes => {
                    let mut d = TabDef::new(T::Episodes, ct, &[K::Episode]).play_shuffle();
                    d.alphabet = false;
                    d.no_items_message = "MessageNoEpisodesFound";
                    d
                }
                T::Collections => collections(ct),
                T::Playlists => playlists(),
                _ => persons(ct, T::Persons),
            }
        }
        LibraryKind::Music => {
            let ct = Some("music");
            match view {
                T::Albums => TabDef::new(T::Albums, ct, &[K::MusicAlbum]).play_shuffle(),
                T::Suggestions => suggestions(
                    ct,
                    &[S::LatestMusic, S::FrequentlyPlayedMusic, S::RecentlyPlayedMusic],
                    false,
                ),
                T::AlbumArtists => persons(ct, T::AlbumArtists),
                T::Artists => persons(ct, T::Artists),
                T::Playlists => playlists(),
                T::Songs => {
                    let mut d = TabDef::new(T::Songs, None, &[K::Audio]);
                    d.shuffle = true;
                    d.grid_list = false;
                    d.alphabet = false;
                    d
                }
                T::Genres => TabDef::new(T::Genres, ct, &[K::MusicAlbum]),
                _ => collections(ct),
            }
        }
        LibraryKind::Books => {
            let ct = Some("books");
            match view {
                T::Folders => TabDef::new(T::Folders, ct, &[K::Folder, K::AudioBook, K::Book]),
                T::Books => TabDef::new(T::Books, ct, &[K::AudioBook, K::Book]),
                T::Authors => persons(ct, T::Authors),
                T::Suggestions => suggestions(ct, &[S::LatestBooks, S::ContinueReading], false),
                T::Genres => TabDef::new(T::Genres, ct, &[K::AudioBook, K::Book]),
                T::Collections => collections(ct),
                _ => TabDef::new(T::Favorites, ct, &[K::AudioBook, K::Book]),
            }
        }
        LibraryKind::BoxSets => {
            let ct = Some("boxsets");
            match view {
                T::Collections => {
                    let mut d = TabDef::new(T::Collections, ct, &[K::BoxSet]);
                    d.new_collection = true;
                    d
                }
                T::Favorites => TabDef::new(T::Favorites, ct, &[K::BoxSet]),
                _ => TabDef::new(T::Genres, ct, &[K::BoxSet]),
            }
        }
        LibraryKind::HomeVideos => {
            let ct = Some("homevideos");
            match view {
                T::Folders => TabDef::new(T::Folders, ct, &[K::Folder, K::Photo, K::PhotoAlbum, K::Video]).play_shuffle(),
                T::Photos => TabDef::new(T::Photos, ct, &[K::Photo]).play_shuffle(),
                T::PhotoAlbums => TabDef::new(T::PhotoAlbums, ct, &[K::PhotoAlbum]).play_shuffle(),
                _ => TabDef::new(T::Videos, ct, &[K::Video]).play_shuffle(),
            }
        }
        LibraryKind::MusicVideos => {
            let ct = Some("musicvideos");
            match view {
                T::Folders => TabDef::new(T::Folders, ct, &[K::Folder, K::MusicVideo]).play_shuffle(),
                T::Suggestions => suggestions(
                    ct,
                    &[S::LatestMusicVideos, S::FrequentlyPlayedMusicVideos, S::RecentlyPlayedMusicVideos],
                    false,
                ),
                T::MusicVideos => TabDef::new(T::MusicVideos, ct, &[K::MusicVideo]).play_shuffle(),
                _ => playlists(),
            }
        }
        LibraryKind::Playlists => match view {
            T::Playlists => {
                // LIB-047: no item-type restriction, everything else on.
                let mut d = TabDef::new(T::Playlists, None, &[]);
                d.new_playlist = true;
                d
            }
            _ => TabDef::new(T::Favorites, Some("playlists"), &[K::Playlist]),
        },
        LibraryKind::Mixed => match view {
            T::Folders => TabDef::new(T::Folders, None, &[K::Folder, K::Movie, K::Series]).play_shuffle(),
            T::Suggestions => suggestions(None, &[S::ContinueWatchingMixed, S::LatestMixed, S::NextUp], false),
            T::Mixed => TabDef::new(T::Mixed, None, &[K::Movie, K::Series]).play_shuffle(),
            T::Collections => collections(None),
            _ => playlists(),
        },
        LibraryKind::LiveTv => {
            // Only the ItemsView parts (LIB-049); the rest belongs to the Live TV checklist.
            let mut d = TabDef::new(view, Some("livetv"), &[]);
            if matches!(view, T::Channels | T::SeriesTimers) {
                d.sort = false;
                d.grid_list = false;
                d.alphabet = false;
                d.filter = view == T::Channels;
                d.pagination = view == T::Channels;
            }
            d
        }
    })
}

/// Item types of the library backdrop rotation (LIB-004 `PAGE_BACKDROPS`).
pub fn backdrop_item_types(kind: LibraryKind) -> &'static [K] {
    match kind {
        LibraryKind::BoxSets => &[K::BoxSet],
        LibraryKind::HomeVideos => &[K::Video, K::Photo],
        LibraryKind::Movies => &[K::Movie],
        LibraryKind::Music => &[K::MusicArtist],
        LibraryKind::MusicVideos => &[K::MusicVideo],
        LibraryKind::Tv => &[K::Series],
        LibraryKind::Mixed => &[K::Movie, K::Series],
        _ => &[],
    }
}

/// Fallback page title when the library is unknown (LIB-003).
pub fn fallback_title(kind: LibraryKind) -> &'static str {
    match kind {
        LibraryKind::Movies => "Movies",
        LibraryKind::Tv => "Shows",
        LibraryKind::Music => "TabMusic",
        LibraryKind::Books => "Books",
        LibraryKind::BoxSets => "Collections",
        LibraryKind::HomeVideos => "HeaderVideos",
        LibraryKind::MusicVideos => "MusicVideos",
        LibraryKind::Playlists => "Playlists",
        LibraryKind::Mixed => "HeaderMedia",
        LibraryKind::LiveTv => "LiveTV",
    }
}

/// Search route params for the library's search button (LIB-008).
pub fn search_collection_type(kind: LibraryKind) -> Option<&'static str> {
    match kind {
        LibraryKind::Movies => Some("movies"),
        LibraryKind::Tv => Some("tvshows"),
        LibraryKind::Music => Some("music"),
        LibraryKind::Books => Some("books"),
        LibraryKind::MusicVideos => Some("musicvideos"),
        LibraryKind::HomeVideos => Some("homevideos"),
        LibraryKind::BoxSets => Some("boxsets"),
        LibraryKind::Playlists => Some("playlists"),
        LibraryKind::LiveTv => Some("livetv"),
        LibraryKind::Mixed => None,
    }
}

/// Key of a tab's transient content (LIB-009): switching remounts and resets.
pub fn content_key(view: LibraryTab, library_id: Option<&str>) -> String {
    format!("{}-{}", view.as_str(), library_id.unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movies_tabs_match_web() {
        let m = tab_def(LibraryKind::Movies, 0).unwrap();
        assert_eq!(m.item_types, vec![K::Movie]);
        assert!(m.play_all && m.shuffle && m.sort && m.filter && m.alphabet && m.grid_list);
        let s = tab_def(LibraryKind::Movies, 1).unwrap();
        assert_eq!(s.tab_view(), TabView::Suggestions);
        assert!(s.movie_recommendations);
        assert!(s.menu_only());
        let c = tab_def(LibraryKind::Movies, 3).unwrap();
        assert!(c.new_collection);
        assert_eq!(c.no_items_message, "MessageNoCollectionsAvailable");
        let st = tab_def(LibraryKind::Movies, 5).unwrap();
        assert!(!st.sort && !st.grid_list && st.filter);
        let pl = tab_def(LibraryKind::Movies, 6).unwrap();
        assert!(!pl.filter && !pl.grid_list && !pl.alphabet && pl.new_playlist);
        let p = tab_def(LibraryKind::Movies, 7).unwrap();
        assert_eq!(p.view, LibraryTab::Persons);
        assert!(!p.sort);
        assert!(tab_def(LibraryKind::Movies, 8).is_none());
    }

    #[test]
    fn tv_music_and_others() {
        let e = tab_def(LibraryKind::Tv, 5).unwrap();
        assert_eq!(e.view, LibraryTab::Episodes);
        assert!(!e.alphabet && e.play_all);
        assert_eq!(e.no_items_message, "MessageNoEpisodesFound");
        assert_eq!(tab_def(LibraryKind::Tv, 2).unwrap().tab_view(), TabView::Upcoming);
        let songs = tab_def(LibraryKind::Music, 5).unwrap();
        assert!(songs.shuffle && !songs.play_all && !songs.grid_list && !songs.alphabet);
        let pl = tab_def(LibraryKind::Playlists, 0).unwrap();
        assert!(pl.item_types.is_empty() && pl.new_playlist && pl.filter && pl.grid_list);
        let hv = tab_def(LibraryKind::HomeVideos, 2).unwrap();
        assert_eq!(hv.view, LibraryTab::PhotoAlbums);
        assert!(hv.play_all && hv.shuffle);
        let mixed = tab_def(LibraryKind::Mixed, 1).unwrap();
        assert_eq!(mixed.sections, vec![SectionType::ContinueWatchingMixed, SectionType::LatestMixed, SectionType::NextUp]);
        let ch = tab_def(LibraryKind::LiveTv, 2).unwrap();
        assert!(!ch.sort && !ch.grid_list && !ch.alphabet && ch.filter);
    }

    #[test]
    fn labels() {
        assert_eq!(tab_label(LibraryKind::Tv, LibraryTab::Studios), "TabNetworks");
        assert_eq!(tab_label(LibraryKind::Movies, LibraryTab::Studios), "Studios");
        assert_eq!(tab_label(LibraryKind::MusicVideos, LibraryTab::MusicVideos), "HeaderVideos");
        assert_eq!(tab_label(LibraryKind::Movies, LibraryTab::Persons), "People");
        assert_eq!(content_key(LibraryTab::Genres, Some("abc")), "genres-abc");
    }
}
