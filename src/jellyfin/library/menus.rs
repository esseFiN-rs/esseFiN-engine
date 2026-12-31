//! The menus of a library and of a list as data: what can be sorted by (LIB-082…LIB-089, LIB-157),
//! filtered (LIB-072…LIB-080, LIB-158) and shown otherwise (LIB-092…LIB-094, LIB-159). The
//! interface draws the choices and gives back the id of the one that was picked.

use jellyfin_api::models::{ImageType, ItemSortBy, SortOrder};

use super::filters::{self, FilterData, ListFilters, Section};
use super::list_page::{self, ListViewSettings};
use super::settings::{ViewMode, ViewSettings};
use super::sort::{self, SortOption};
use crate::jellyfin::route::LibraryTab;
use crate::jellyfin::rows::Title;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Menu {
    pub groups: Vec<Group>,
}

/// Choices under one title.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: &'static str,
    /// The key of its text.
    pub title: Option<&'static str>,
    pub kind: Kind,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One of the group is on.
    One,
    /// Each can be on or off.
    Any,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub id: String,
    pub text: Title,
    pub on: bool,
    /// Where picking it again turns the order round: whether it goes downwards now.
    pub down: Option<bool>,
}

fn choice(id: impl Into<String>, text: Title, on: bool) -> Choice {
    Choice { id: id.into(), text, on, down: None }
}

fn group(id: &'static str, title: Option<&'static str>, kind: Kind, choices: Vec<Choice>) -> Group {
    Group { id, title, kind, choices }
}

impl Menu {
    /// Every choice, whatever its group.
    pub fn choices(&self) -> impl Iterator<Item = &Choice> {
        self.groups.iter().flat_map(|g| &g.choices)
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

fn sort_choices(options: &[SortOption], by: &[ItemSortBy]) -> Vec<Choice> {
    options.iter().enumerate().map(|(i, o)| choice(format!("sort:{i}"), Title::Key(o.label), o.value == by)).collect()
}

fn picked_sort(options: &[SortOption], id: &str) -> Option<Vec<ItemSortBy>> {
    let i: usize = id.strip_prefix("sort:")?.parse().ok()?;
    options.get(i).map(|o| o.value.clone())
}

// ------------------------------------------------------------------ the tabs of a library

pub fn library_sort(view: LibraryTab, s: &ViewSettings) -> Menu {
    let mut choices = sort_choices(&sort::modern_options(view), &s.sort_by);
    choices.iter_mut().filter(|c| c.on).for_each(|c| c.down = Some(s.sort_order == SortOrder::Descending));
    Menu { groups: vec![group("sort", None, Kind::One, choices)] }
}

/// False: there is no such choice.
pub fn pick_library_sort(view: LibraryTab, s: &mut ViewSettings, id: &str) -> bool {
    let Some(by) = picked_sort(&sort::modern_options(view), id) else { return false };
    (s.sort_by, s.sort_order) = sort::choose(&s.sort_by, &s.sort_order, &by);
    s.start_index = 0;
    true
}

/// One group for each section: they are long, so they are meant to be folded.
pub fn library_filters(view: LibraryTab, s: &ViewSettings, data: &FilterData) -> Menu {
    let set = s.filters();
    let section = |sec: Section| {
        let options = filters::section_options(view, sec, &set, data);
        let choices = options.into_iter().map(|o| choice(format!("{}:{}", sec.id(), o.value), o.text, o.checked));
        group(sec.id(), Some(sec.title()), Kind::Any, choices.collect())
    };
    Menu { groups: filters::visible_sections(view, data).into_iter().map(section).collect() }
}

pub fn pick_library_filter(s: &mut ViewSettings, id: &str) -> bool {
    let before = s.filters.clone();
    if let Some((section, value)) = id.split_once(':').and_then(|(sec, value)| Some((Section::from_id(sec)?, value))) {
        filters::toggle(s, section, value);
    }
    s.filters != before
}

const IMAGE_TYPES: [(ImageType, &str); 5] = [
    (ImageType::Primary, "Primary"),
    (ImageType::Banner, "Banner"),
    (ImageType::Disc, "Disc"),
    (ImageType::Logo, "Logo"),
    (ImageType::Thumb, "Thumb"),
];

/// Neither the picture nor the year can be chosen here (LIB-093).
fn one_picture(view: LibraryTab) -> bool {
    matches!(view, LibraryTab::Episodes | LibraryTab::Artists | LibraryTab::AlbumArtists | LibraryTab::Albums)
}

/// The groups "image" and "card" are about the cards of the grid, and only there for it.
pub fn library_look(view: LibraryTab, s: &ViewSettings) -> Menu {
    let grid = s.view_mode == ViewMode::Grid;
    let mut groups =
        vec![group("mode", None, Kind::One, vec![choice("mode:grid", Title::Key("GridView"), grid), choice("mode:list", Title::Key("ListView"), !grid)])];
    if !grid {
        return Menu { groups };
    }
    let mut card = vec![choice("show:title", Title::Key("ShowTitle"), s.show_title)];
    if !one_picture(view) {
        let images = IMAGE_TYPES.iter().map(|(t, name)| choice(format!("image:{name}"), Title::Key(name), s.image_type == *t));
        groups.push(group("image", Some("LabelImageType"), Kind::One, images.collect()));
        card.push(choice("show:year", Title::Key("ShowYear"), s.show_year.unwrap_or(true)));
    }
    card.push(choice("show:card", Title::Key("EnableCardLayout"), s.card_layout));
    groups.push(group("card", Some("CardSettings"), Kind::Any, card));
    Menu { groups }
}

pub fn pick_library_look(s: &mut ViewSettings, id: &str) -> bool {
    let before = s.clone();
    match id {
        "mode:grid" => s.view_mode = ViewMode::Grid,
        "mode:list" => s.view_mode = ViewMode::List,
        "show:title" => s.show_title = !s.show_title,
        "show:year" => s.show_year = Some(!s.show_year.unwrap_or(true)),
        "show:card" => s.card_layout = !s.card_layout,
        _ => {
            if let Some((t, _)) = IMAGE_TYPES.iter().find(|(_, name)| id.strip_prefix("image:") == Some(name)) {
                s.image_type = t.clone();
            }
        }
    }
    *s != before
}

// ------------------------------------------------------------------ lists

pub fn list_sort(item_type: Option<&str>, by: &[ItemSortBy], order: &SortOrder) -> Menu {
    let down = *order == SortOrder::Descending;
    let orders = vec![choice("order:asc", Title::Key("Ascending"), !down), choice("order:desc", Title::Key("Descending"), down)];
    Menu {
        groups: vec![
            group("sort", Some("LabelSortBy"), Kind::One, sort_choices(&sort::list_options(item_type), by)),
            group("order", Some("LabelSortOrder"), Kind::One, orders),
        ],
    }
}

pub fn pick_list_sort(item_type: Option<&str>, by: &mut Vec<ItemSortBy>, order: &mut SortOrder, id: &str) -> bool {
    let before = (by.clone(), order.clone());
    match id {
        "order:asc" => *order = SortOrder::Ascending,
        "order:desc" => *order = SortOrder::Descending,
        _ => *by = picked_sort(&sort::list_options(item_type), id).unwrap_or_else(|| by.clone()),
    }
    (&*by, &*order) != (&before.0, &before.1)
}

/// `genres`: id and name, as the server offers them for this list.
pub fn list_filters(visible: &[&str], f: &ListFilters, genres: &[(String, String)]) -> Menu {
    let some = |choices: &[(&'static str, &'static str)]| -> Vec<Choice> {
        choices.iter().filter(|(id, _)| visible.contains(id)).map(|(id, key)| choice(*id, Title::Key(key), f.checked(id))).collect()
    };
    let basic = some(&[("IsUnplayed", "Unplayed"), ("IsPlayed", "Played"), ("IsFavorite", "Favorite"), ("IsResumable", "ContinueWatching")]);
    let features = some(&[
        ("HasSubtitles", "Subtitles"),
        ("HasTrailer", "Trailers"),
        ("HasSpecialFeature", "Extras"),
        ("HasThemeSong", "ThemeSongs"),
        ("HasThemeVideo", "ThemeVideos"),
    ]);
    let genre = |(id, name): &(String, String)| {
        let id = format!("Genre:{id}");
        choice(id.clone(), Title::Text(name.clone()), f.checked(&id))
    };
    let genres = if visible.contains(&"Genres") { genres.iter().map(genre).collect() } else { vec![] };
    let videos: &[(&str, &str)] =
        &[("IsHD", "HD"), ("Is4K", "4K"), ("IsSD", "SD"), ("Is3D", "3D"), ("VideoType:Bluray", "Blu-ray"), ("VideoType:Dvd", "DVD")];
    let videos = videos.iter().filter(|_| visible.contains(&"VideoType"));
    let groups = [
        group("filters", Some("Filters"), Kind::Any, basic),
        group("genres", Some("Genres"), Kind::Any, genres),
        group("videotype", Some("HeaderVideoType"), Kind::Any, videos.map(|(id, name)| choice(*id, Title::Text((*name).into()), f.checked(id))).collect()),
        group("features", Some("Features"), Kind::Any, features),
    ];
    Menu { groups: groups.into_iter().filter(|g| !g.choices.is_empty()).collect() }
}

pub fn pick_list_filter(f: &mut ListFilters, id: &str) -> bool {
    let before = f.clone();
    f.toggle(id);
    *f != before
}

const LIST_IMAGES: [(&str, &str); 6] =
    [("primary", "Primary"), ("banner", "Banner"), ("disc", "Disc"), ("logo", "Logo"), ("thumb", "Thumb"), ("list", "List")];

/// "List" is one of the pictures here: rows in place of cards.
pub fn list_look(s: &ListViewSettings, image_types: bool) -> Menu {
    let mut groups = Vec::new();
    if image_types {
        let images = LIST_IMAGES.iter().map(|(id, key)| choice(format!("image:{id}"), Title::Key(key), s.image_type == *id));
        groups.push(group("image", Some("LabelImageType"), Kind::One, images.collect()));
    }
    let mut show = vec![choice("show:title", Title::Key("ShowTitle"), s.show_title)];
    if list_page::show_year_visible(&s.image_type) {
        show.push(choice("show:year", Title::Key("ShowYear"), s.show_year));
    }
    groups.push(group("card", None, Kind::Any, show));
    Menu { groups }
}

pub fn pick_list_look(s: &mut ListViewSettings, id: &str) -> bool {
    let before = s.clone();
    match id {
        "show:title" => s.show_title = !s.show_title,
        "show:year" => s.show_year = !s.show_year,
        _ => {
            if let Some((image, _)) = LIST_IMAGES.iter().find(|(image, _)| id.strip_prefix("image:") == Some(image)) {
                s.image_type = (*image).to_owned();
            }
        }
    }
    *s != before
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(menu: &Menu) -> Vec<&str> {
        menu.choices().filter(|c| c.on).map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn the_same_sort_again_turns_the_order_round() {
        let view = LibraryTab::Movies;
        let mut s = ViewSettings { start_index: 200, ..ViewSettings::defaults(view) };
        let name = library_sort(view, &s).choices().find(|c| c.on).cloned().unwrap();
        assert_eq!((name.text, name.down), (Title::Key("Name"), Some(false)));
        assert!(pick_library_sort(view, &mut s, &name.id));
        assert_eq!((library_sort(view, &s).choices().find(|c| c.on).unwrap().down, s.start_index), (Some(true), 0));
        let other = library_sort(view, &s).choices().find(|c| !c.on).cloned().unwrap();
        assert_eq!(other.down, None);
        assert!(pick_library_sort(view, &mut s, &other.id));
        assert_eq!(s.sort_order, SortOrder::Ascending);
        assert_eq!(on(&library_sort(view, &s)), [other.id]);
        assert!(!pick_library_sort(view, &mut s, "sort:99") && !pick_library_sort(view, &mut s, "x"));
    }

    #[test]
    fn filters_are_those_the_server_has() {
        let (view, mut s) = (LibraryTab::Movies, ViewSettings::defaults(LibraryTab::Movies));
        let none = library_filters(view, &s, &FilterData::default());
        assert_eq!(none.groups.iter().map(|g| g.id).collect::<Vec<_>>(), ["status", "features", "videotype"]);
        assert_eq!(none.groups[0].choices[0].text, Title::Key("Played"));
        let data = FilterData { genres: vec!["Science: Fiction".into()], ..Default::default() };
        let menu = library_filters(view, &s, &data);
        let genre = &menu.groups.last().unwrap().choices[0];
        assert_eq!(genre.text, Title::Text("Science: Fiction".into()));
        assert!(pick_library_filter(&mut s, &genre.id));
        assert_eq!(on(&library_filters(view, &s, &data)), ["genres:Science: Fiction"]);
        assert!(pick_library_filter(&mut s, &genre.id) && s.filters.is_none());
        assert!(!pick_library_filter(&mut s, "status:Nothing") && !pick_library_filter(&mut s, "nothing"));
    }

    #[test]
    fn looks_of_a_library() {
        let mut s = ViewSettings::defaults(LibraryTab::Movies);
        assert_eq!(on(&library_look(LibraryTab::Movies, &s)), ["mode:grid", "image:Primary", "show:title", "show:year"]);
        let albums = library_look(LibraryTab::Albums, &s);
        assert!(!albums.choices().any(|c| c.id.starts_with("image:") || c.id == "show:year"));
        assert!(pick_library_look(&mut s, "image:Thumb") && pick_library_look(&mut s, "mode:list") && pick_library_look(&mut s, "show:year"));
        assert_eq!((&s.image_type, s.view_mode, s.show_year), (&ImageType::Thumb, ViewMode::List, Some(false)));
        assert!(!pick_library_look(&mut s, "mode:list"), "nothing is different");
        // The rest is about cards.
        assert_eq!(on(&library_look(LibraryTab::Movies, &s)), ["mode:list"]);
        assert_eq!(library_look(LibraryTab::Movies, &s).groups.len(), 1);
        assert!(!pick_library_look(&mut s, "image:None"));
    }

    #[test]
    fn menus_of_a_list() {
        let (mut by, mut order) = (sort::list_default(None), SortOrder::Ascending);
        assert_eq!(on(&list_sort(None, &by, &order)).len(), 2);
        assert!(pick_list_sort(None, &mut by, &mut order, "order:desc"));
        assert!(!pick_list_sort(None, &mut by, &mut order, "order:desc"));
        assert!(pick_list_sort(None, &mut by, &mut order, "sort:0"));
        assert_eq!((by, order), (vec![ItemSortBy::SortName], SortOrder::Descending));

        let mut f = ListFilters::default();
        let menu = list_filters(&filters::list_visible_filters(None, true), &f, &[]);
        assert!(!menu.choices().any(|c| c.id == "IsFavorite"));
        assert!(pick_list_filter(&mut f, "VideoType:Dvd") && !pick_list_filter(&mut f, "Nothing"));
        let genres = [("1".to_owned(), "Drama".to_owned())];
        assert!(pick_list_filter(&mut f, "Genre:1"));
        assert_eq!(on(&list_filters(&["Genres"], &f, &genres)), ["Genre:1"]);
        assert!(list_filters(&[], &f, &genres).is_empty());

        let mut s = ListViewSettings { show_title: true, show_year: true, image_type: "primary".into(), view_type: "images".into() };
        assert!(pick_list_look(&mut s, "image:banner") && !pick_list_look(&mut s, "image:none"));
        assert!(!list_look(&s, true).choices().any(|c| c.id == "show:year"), "a banner has no year");
        assert_eq!(list_look(&s, false).groups.len(), 1);
    }
}
