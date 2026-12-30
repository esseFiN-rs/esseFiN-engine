//! Card / list presentation of the modern items view (LIB-054…LIB-056) and the empty states
//! (LIB-057, LIB-112, LIB-115).

use jellyfin_api::models::ImageType;

use super::list_rows::ListOptions;
use super::settings::{ViewMode, ViewSettings};
use super::views::TabDef;
use crate::jellyfin::cards::{CardOptions, PreferThumb};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::route::LibraryTab;
use crate::jellyfin::rows::CardAction;

/// Grid card options (`ItemsView.tsx getCardOptions`).
pub fn grid_options(def: &TabDef, s: &ViewSettings) -> CardOptions {
    use LibraryTab as T;
    let mut o = CardOptions {
        shape: CardShape::Auto,
        show_title: s.show_title,
        show_year: s.show_year.unwrap_or(true),
        card_layout: s.card_layout,
        center_text: true,
        cover_image: true,
        overlay_text: !s.show_title,
        context: def.collection_type.map(str::to_string),
        ..Default::default()
    };
    match s.image_type {
        ImageType::Banner => o.shape = CardShape::Banner,
        ImageType::Disc => {
            o.shape = CardShape::Square;
            o.prefer_disc = true;
        }
        ImageType::Logo => {
            o.shape = CardShape::Backdrop;
            o.prefer_logo = true;
        }
        ImageType::Thumb => {
            o.shape = CardShape::Backdrop;
            o.prefer_thumb = PreferThumb::Yes;
        }
        _ => {}
    }
    match def.view {
        T::Songs | T::Albums | T::Episodes => {
            o.show_parent_title = s.show_title;
            o.overlay_play_button = true;
        }
        T::AlbumArtists | T::Artists | T::Authors | T::Persons => {
            o.lines = 1;
            o.show_year = false;
            o.overlay_play_button = true;
        }
        T::Channels => {
            o.shape = CardShape::Square;
            o.show_title = true;
            o.overlay_more_button = false;
            o.show_parent_title = false;
            o.lines = 2;
        }
        T::SeriesTimers => {
            o.shape = CardShape::Backdrop;
            o.show_series_timer_time = true;
            o.show_series_timer_channel = true;
            o.overlay_more_button = true;
            o.lines = 3;
        }
        T::Movies => o.overlay_play_button = true,
        T::Series | T::Studios => o.overlay_more_button = true,
        _ => {}
    }
    // Lines: title (+ parent) (+ year) unless overlay text.
    if !matches!(def.view, T::AlbumArtists | T::Artists | T::Authors | T::Persons | T::SeriesTimers) {
        o.lines = usize::from(o.show_title) + usize::from(o.show_parent_title) + usize::from(o.show_year && o.show_title);
    }
    o
}

/// List view options (LIB-056).
pub fn list_options(def: &TabDef, s: &ViewSettings) -> ListOptions {
    use LibraryTab as T;
    let mut o = ListOptions { more_button: true, enable_played_button: true, enable_rating_button: true, ..Default::default() };
    match def.view {
        T::Songs => {
            o.show_parent_title = true;
            o.action = CardAction::PlayAllFromHere;
            o.small_icon = true;
            o.show_artist = true;
        }
        T::Albums => {
            o.index = s.sort_by.first().map(|b| b.as_str().to_string());
        }
        T::Episodes => o.show_parent_title = true,
        _ => {}
    }
    o
}

/// Whether the items view renders as a list.
pub fn is_list(s: &ViewSettings) -> bool {
    s.view_mode == ViewMode::List
}

/// Empty state: ("Nothing here.", per-tab message key) (LIB-057). `can_create`: the user may make
/// collections, so the "+" that the message speaks of is there.
pub fn empty_message(def: &TabDef, can_create: bool) -> (&'static str, &'static str) {
    ("MessageNothingHere", collections_message(def.no_items_message, can_create))
}

pub fn collections_message(key: &'static str, can_create: bool) -> &'static str {
    if key == "MessageNoCollectionsAvailable" && !can_create { "MessageNoCollectionsYet" } else { key }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::views::tab_def;
    use crate::jellyfin::route::LibraryKind;

    #[test]
    fn grid_per_view() {
        let movies = tab_def(LibraryKind::Movies, 0).unwrap();
        let s = ViewSettings::defaults(LibraryTab::Movies);
        let o = grid_options(&movies, &s);
        assert!(o.overlay_play_button && o.cover_image && o.center_text && !o.overlay_text);
        assert_eq!(o.lines, 2);
        assert_eq!(o.context.as_deref(), Some("movies"));
        let mut thumb = s.clone();
        thumb.image_type = ImageType::Thumb;
        thumb.show_title = false;
        let o = grid_options(&movies, &thumb);
        assert_eq!(o.shape, CardShape::Backdrop);
        assert!(o.overlay_text);
        let artists = tab_def(LibraryKind::Music, 3).unwrap();
        let o = grid_options(&artists, &ViewSettings::defaults(LibraryTab::Artists));
        assert_eq!(o.lines, 1);
        let series = tab_def(LibraryKind::Tv, 0).unwrap();
        assert!(grid_options(&series, &ViewSettings::defaults(LibraryTab::Series)).overlay_more_button);
    }

    #[test]
    fn list_per_view() {
        let songs = tab_def(LibraryKind::Music, 5).unwrap();
        let o = list_options(&songs, &ViewSettings::defaults(LibraryTab::Songs));
        assert_eq!(o.action, CardAction::PlayAllFromHere);
        assert!(o.show_artist && o.small_icon);
        let albums = tab_def(LibraryKind::Music, 0).unwrap();
        assert_eq!(list_options(&albums, &ViewSettings::defaults(LibraryTab::Albums)).index.as_deref(), Some("SortName"));
        assert_eq!(empty_message(&tab_def(LibraryKind::Tv, 5).unwrap(), false).1, "MessageNoEpisodesFound");
        let collections = tab_def(LibraryKind::Movies, 3).unwrap();
        assert!(collections.new_collection);
        assert_eq!(empty_message(&collections, true).1, "MessageNoCollectionsAvailable");
        assert_eq!(empty_message(&collections, false).1, "MessageNoCollectionsYet");
    }
}
