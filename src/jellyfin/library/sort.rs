//! What a library's tabs (LIB-082…LIB-089) and the lists (LIB-157) can be sorted by.

use jellyfin_api::models::{ItemSortBy as S, SortOrder};

use crate::jellyfin::route::LibraryTab;

/// One sort choice: translation key + the `sortBy` list it sends.
#[derive(Debug, Clone, PartialEq)]
pub struct SortOption {
    pub label: &'static str,
    pub value: Vec<S>,
}

fn o(label: &'static str, value: &[S]) -> SortOption {
    SortOption { label, value: value.to_vec() }
}

fn name() -> SortOption {
    o("Name", &[S::SortName])
}
fn random() -> SortOption {
    o("OptionRandom", &[S::Random])
}
fn community() -> SortOption {
    o("OptionCommunityRating", &[S::CommunityRating, S::SortName])
}
fn critic() -> SortOption {
    o("OptionCriticRating", &[S::CriticRating, S::SortName])
}
fn added() -> SortOption {
    o("OptionDateAdded", &[S::DateCreated, S::SortName])
}
fn played() -> SortOption {
    o("OptionDatePlayed", &[S::DatePlayed, S::SortName])
}
fn parental() -> SortOption {
    o("OptionParentalRating", &[S::OfficialRating, S::SortName])
}
fn play_count() -> SortOption {
    o("OptionPlayCount", &[S::PlayCount, S::SortName])
}
fn release() -> SortOption {
    o("OptionReleaseDate", &[S::ProductionYear, S::PremiereDate, S::SortName])
}
fn runtime() -> SortOption {
    o("Runtime", &[S::Runtime, S::SortName])
}

/// `getSortMenuOptions(viewType)` (modern).
pub fn modern_options(view: LibraryTab) -> Vec<SortOption> {
    use LibraryTab as T;
    match view {
        T::Movies | T::Favorites => {
            vec![name(), random(), community(), critic(), added(), played(), parental(), play_count(), release(), runtime()]
        }
        T::Collections => vec![name(), random(), community(), added(), parental(), release()],
        T::Series => vec![
            name(),
            random(),
            community(),
            o("OptionDateShowAdded", &[S::DateCreated, S::SortName]),
            o("OptionDateEpisodeAdded", &[S::DateLastContentAdded, S::SortName]),
            o("OptionDatePlayed", &[S::SeriesDatePlayed, S::SortName]),
            parental(),
            release(),
        ],
        T::Episodes => vec![
            o("Name", &[S::SeriesSortName]),
            random(),
            community(),
            added(),
            release(),
            played(),
            parental(),
            play_count(),
            runtime(),
        ],
        T::Albums => vec![
            name(),
            random(),
            o("AlbumArtist", &[S::AlbumArtist, S::SortName]),
            community(),
            critic(),
            release(),
            added(),
        ],
        T::Books => vec![name(), random(), release(), added(), played(), o("IndexNumber", &[S::IndexNumber, S::SortName])],
        T::Songs => vec![
            o("OptionTrackName", &[S::Name]),
            random(),
            o("Album", &[S::Album, S::AlbumArtist, S::SortName]),
            o("AlbumArtist", &[S::AlbumArtist, S::Album, S::SortName]),
            o("Artist", &[S::Artist, S::Album, S::SortName]),
            added(),
            played(),
            play_count(),
            o("OptionReleaseDate", &[S::ProductionYear, S::PremiereDate, S::AlbumArtist, S::Album, S::SortName]),
            o("Runtime", &[S::Runtime, S::AlbumArtist, S::Album, S::SortName]),
        ],
        T::Playlists => vec![
            name(),
            random(),
            added(),
            o("OptionDatePlaylistUpdated", &[S::DateLastContentAdded, S::SortName]),
            release(),
            runtime(),
        ],
        T::PhotoAlbums | T::Photos => vec![name(), random(), added()],
        T::Videos | T::MusicVideos => {
            vec![name(), random(), community(), added(), played(), parental(), play_count(), release(), runtime()]
        }
        T::Folders => vec![
            name(),
            random(),
            community(),
            added(),
            played(),
            o("Folders", &[S::IsFolder, S::SortName]),
            parental(),
            play_count(),
            release(),
            runtime(),
        ],
        T::Mixed => vec![
            name(),
            random(),
            community(),
            critic(),
            added(),
            o("OptionDateEpisodeAdded", &[S::DateLastContentAdded, S::SortName]),
            played(),
            parental(),
            play_count(),
            release(),
            runtime(),
        ],
        _ => Vec::new(),
    }
}

/// `onMenuItemClick`: choosing the selected option toggles the order, a new one starts
/// ascending. Returns the new (sortBy, sortOrder); callers also reset StartIndex.
pub fn choose(current_by: &[S], current_order: &SortOrder, chosen: &[S]) -> (Vec<S>, SortOrder) {
    let order = if current_by == chosen {
        if *current_order == SortOrder::Ascending { SortOrder::Descending } else { SortOrder::Ascending }
    } else {
        SortOrder::Ascending
    };
    (chosen.to_vec(), order)
}

/// `sortBy` list as the comma string legacy settings store.
pub fn join(v: &[S]) -> String {
    v.iter().map(S::as_str).collect::<Vec<_>>().join(",")
}

/// Parse a comma list of `ItemSortBy` names (unknown names are dropped).
pub fn split(s: &str) -> Vec<S> {
    s.split(',')
        .filter_map(|p| S::ALL.iter().find(|x| x.as_str().eq_ignore_ascii_case(p.trim())).cloned())
        .collect()
}

/// Options of the list page's sort menu (LIB-157, `list.js getSortMenuOptions`). `item_type`
/// is the `type` URL param.
pub fn list_options(item_type: Option<&str>) -> Vec<SortOption> {
    let programs = item_type == Some("Programs");
    let name = list_name_option(item_type);
    let mut v = Vec::new();
    if programs {
        v.push(o("AirDate", &[S::StartDate, S::SortName]));
    }
    v.push(name.clone());
    v.push(o("CommunityRating", &[S::CommunityRating, S::SortName]));
    if !programs {
        v.push(o("CriticRating", &[S::CriticRating, S::SortName]));
        v.push(o("DateAdded", &[S::DateCreated, S::SortName]));
        v.push(o("DatePlayed", &[S::DatePlayed, S::SortName]));
    }
    if item_type.is_none() {
        let mut f = vec![S::IsFolder];
        f.extend(name.value.clone());
        v.push(SortOption { label: "Folders", value: f });
    }
    v.push(o("ParentalRating", &[S::OfficialRating, S::SortName]));
    if !programs {
        v.push(o("PlayCount", &[S::PlayCount, S::SortName]));
    }
    v.push(o("ReleaseDate", &[S::ProductionYear, S::PremiereDate, S::SortName]));
    v.push(o("Runtime", &[S::Runtime, S::SortName]));
    v
}

/// `getNameSortOption`.
pub fn list_name_option(item_type: Option<&str>) -> SortOption {
    if item_type == Some("Episode") { o("Name", &[S::SeriesSortName, S::SortName]) } else { o("Name", &[S::SortName]) }
}

/// `getDefaultSortBy` of the list page: the name option with a type, else `IsFolder,` + name.
pub fn list_default(item_type: Option<&str>) -> Vec<S> {
    let name = list_name_option(item_type).value;
    if item_type.is_some() {
        name
    } else {
        let mut v = vec![S::IsFolder];
        v.extend(name);
        v
    }
}

/// Label of the option whose value equals `by` (for "Sort by {0}", LIB-155).
pub fn label_for(options: &[SortOption], by: &[S]) -> Option<&'static str> {
    options.iter().find(|o| o.value == by).map(|o| o.label)
}

/// Label of the toolbar's sort button: the option's label, except for the folders-first sort
/// (`IsFolder` + the name sort, the list page default) which reads as its name key — "Sort by
/// Folders" told users nothing.
pub fn button_label(options: &[SortOption], by: &[S]) -> Option<&'static str> {
    let label = label_for(options, by)?;
    if label == "Folders" {
        let name = by.get(1..).unwrap_or_default();
        return options.iter().find(|o| o.label != "Folders" && o.value == name).map(|o| o.label).or(Some("Name"));
    }
    Some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_button_label() {
        let opts = list_options(None);
        assert_eq!(button_label(&opts, &[S::IsFolder, S::SortName]), Some("Name"));
        assert_eq!(button_label(&opts, &[S::CommunityRating, S::SortName]), Some("CommunityRating"));
        assert_eq!(button_label(&opts, &[S::Random]), None);
    }

    #[test]
    fn modern_lists() {
        let m = modern_options(LibraryTab::Movies);
        assert_eq!(m.len(), 10);
        assert_eq!(m[8].value, vec![S::ProductionYear, S::PremiereDate, S::SortName]);
        assert_eq!(modern_options(LibraryTab::Collections).len(), 6);
        let s = modern_options(LibraryTab::Series);
        assert_eq!(s[5].value, vec![S::SeriesDatePlayed, S::SortName]);
        assert_eq!(modern_options(LibraryTab::Episodes)[0].value, vec![S::SeriesSortName]);
        assert_eq!(modern_options(LibraryTab::Songs)[0].value, vec![S::Name]);
        assert_eq!(modern_options(LibraryTab::Photos).len(), 3);
        assert_eq!(modern_options(LibraryTab::Folders)[5].value, vec![S::IsFolder, S::SortName]);
        assert_eq!(modern_options(LibraryTab::Mixed).len(), 11);
        assert!(modern_options(LibraryTab::Studios).is_empty());
    }

    #[test]
    fn choose_toggles_order() {
        let (by, order) = choose(&[S::SortName], &SortOrder::Ascending, &[S::SortName]);
        assert_eq!((by, order), (vec![S::SortName], SortOrder::Descending));
        let (_, order) = choose(&[S::SortName], &SortOrder::Descending, &[S::SortName]);
        assert_eq!(order, SortOrder::Ascending);
        let (by, order) = choose(&[S::SortName], &SortOrder::Descending, &[S::Random]);
        assert_eq!((by, order), (vec![S::Random], SortOrder::Ascending));
    }

    #[test]
    fn list_page_options() {
        let p = list_options(Some("Programs"));
        assert_eq!(p[0].label, "AirDate");
        assert!(!p.iter().any(|o| o.label == "PlayCount" || o.label == "DateAdded"));
        let none = list_options(None);
        assert!(none.iter().any(|o| o.value == vec![S::IsFolder, S::SortName]));
        assert_eq!(list_default(None), vec![S::IsFolder, S::SortName]);
        assert_eq!(list_default(Some("Episode")), vec![S::SeriesSortName, S::SortName]);
        assert_eq!(label_for(&none, &[S::Runtime, S::SortName]), Some("Runtime"));
    }

    #[test]
    fn sort_strings() {
        assert_eq!(join(&[S::SeriesSortName, S::SortName]), "SeriesSortName,SortName");
        assert_eq!(split("SeriesSortName, sortname,Bogus"), vec![S::SeriesSortName, S::SortName]);
    }
}
