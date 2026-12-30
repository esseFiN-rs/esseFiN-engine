//! The rows of a list that shows no cards (LIB-213…LIB-218).

use jellyfin_api::Client;
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K};

use crate::jellyfin::rows::CardAction;
use crate::jellyfin::{images, items};

/// What the rows of a list show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListOptions {
    pub show_parent_title: bool,
    pub include_parent_in_title: bool,
    pub show_index_number: bool,
    pub show_artist: bool,
    pub enable_played_button: bool,
    pub enable_rating_button: bool,
    pub more_button: bool,
    pub large_image: bool,
    /// An icon in place of the picture.
    pub small_icon: bool,
    /// Headers between the rows: the `sortBy` name or "disc" (LIB-217).
    pub index: Option<String>,
    pub action: CardAction,
}

/// The text lines of a row (LIB-215).
pub fn list_lines(item: &BaseItemDto, o: &ListOptions, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Vec<String> {
    let special = |n: &str| tr_args("ValueSpecialEpisodeName", &[n]);
    let mut lines = Vec::new();
    let kind = item.r#type.clone().unwrap_or(K::Unknown);
    let parent = match kind {
        _ if !o.show_parent_title => None,
        K::Episode => item.series_name.clone(),
        _ if item.episode_title.is_some() => item.name.clone(),
        _ => None,
    };
    let mut name = items::display_name(item, o.show_index_number && kind != K::Audio, o.include_parent_in_title, &special);
    if let (true, K::Audio, Some(n)) = (o.show_index_number, &kind, item.index_number) {
        name = format!("{n}. {name}");
    }
    match parent {
        Some(p) if o.include_parent_in_title => lines.push(format!("{p} - {name}")),
        Some(p) => lines.extend([p, name]),
        None => lines.push(name),
    }
    if kind == K::MusicAlbum && item.is_folder == Some(true) {
        lines.extend(item.album_artist.clone());
    }
    if o.show_artist && matches!(kind, K::Audio | K::MusicVideo) {
        let named = item.artist_items.as_ref().map(|a| a.iter().filter_map(|x| x.name.clone()).collect::<Vec<_>>().join(", "));
        lines.extend(named.filter(|s| !s.is_empty()).or_else(|| item.artists.as_ref().map(|a| a.join(", "))));
    }
    lines
}

/// The picture of a row (LIB-213): its own, or that of the album, the series or the parent.
pub fn list_image(api: &Client, item: &BaseItemDto, o: &ListOptions, scale: f64) -> Option<String> {
    let size = if o.large_image { 500.0 } else { 80.0 };
    if o.small_icon { None } else { images::list_image_url(api, item, Some(size), scale) }
}

/// The header an item stands under (LIB-217).
pub fn list_index(item: &BaseItemDto, by: &str, tr_args: &dyn Fn(&str, &[&str]) -> String) -> String {
    if by == "disc" {
        return item.parent_index_number.map(|n| tr_args("ValueDiscNumber", &[&n.to_string()])).unwrap_or_default();
    }
    let by = by.to_ascii_lowercase();
    let letter = |name: &str| match name.chars().next().map(|c| c.to_uppercase().to_string()) {
        Some(c) if c.len() == 1 && c.as_bytes()[0].is_ascii_uppercase() => c,
        _ => "#".to_owned(),
    };
    let rating = |r: Option<f32>| r.map(|r| r.floor().to_string()).unwrap_or_else(|| tr_args("Unrated", &[]));
    if by.starts_with("sortname") {
        if item.r#type == Some(K::Episode) {
            return String::new();
        }
        return letter(item.sort_name.as_deref().filter(|n| !n.is_empty()).or(item.name.as_deref()).unwrap_or("?"));
    }
    if by.starts_with("officialrating") {
        return item.official_rating.clone().unwrap_or_else(|| tr_args("Unrated", &[]));
    }
    if by.starts_with("communityrating") {
        return rating(item.community_rating);
    }
    if by.starts_with("criticrating") {
        return rating(item.critic_rating);
    }
    if by.starts_with("albumartist") {
        return item.album_artist.as_deref().filter(|a| !a.is_empty()).map(letter).unwrap_or_default();
    }
    String::new()
}

/// Whether a row has the button for watched and the one for favourites.
pub fn row_buttons(item: &BaseItemDto, o: &ListOptions) -> (bool, bool) {
    (o.enable_played_button && items::can_mark_played(item), o.enable_rating_button && items::can_rate(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr_args(k: &str, a: &[&str]) -> String {
        format!("{k}({})", a.join(","))
    }

    #[test]
    fn lines_of_a_row() {
        let ep = BaseItemDto {
            r#type: Some(K::Episode),
            name: Some("Pilot".into()),
            series_name: Some("Show".into()),
            index_number: Some(1),
            parent_index_number: Some(1),
            ..Default::default()
        };
        let o = ListOptions { show_parent_title: true, ..Default::default() };
        assert_eq!(list_lines(&ep, &o, &tr_args), vec!["Show", "Pilot"]);
        let o = ListOptions { show_parent_title: true, include_parent_in_title: true, ..Default::default() };
        assert_eq!(list_lines(&ep, &o, &tr_args)[0], "Show - Pilot");
        let song = BaseItemDto {
            r#type: Some(K::Audio),
            name: Some("Song".into()),
            index_number: Some(3),
            artists: Some(vec!["A".into(), "B".into()]),
            ..Default::default()
        };
        let o = ListOptions { show_artist: true, show_index_number: true, ..Default::default() };
        assert_eq!(list_lines(&song, &o, &tr_args), vec!["3. Song", "A, B"]);
    }

    #[test]
    fn headers_of_the_rows() {
        let mk = |n: &str| BaseItemDto { name: Some(n.into()), ..Default::default() };
        assert_eq!(list_index(&mk("alien"), "SortName", &tr_args), "A");
        assert_eq!(list_index(&mk("9 to 5"), "SortName", &tr_args), "#");
        assert_eq!(list_index(&mk("x"), "OfficialRating", &tr_args), "Unrated()");
        let disc = BaseItemDto { parent_index_number: Some(2), community_rating: Some(7.6), ..Default::default() };
        assert_eq!(list_index(&disc, "disc", &tr_args), "ValueDiscNumber(2)");
        assert_eq!(list_index(&disc, "CommunityRating", &tr_args), "7");
    }
}
