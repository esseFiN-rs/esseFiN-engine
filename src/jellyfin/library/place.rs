//! One tab of a library or one list: what the user has set for it and where that is kept, what it
//! asks for, and how it looks.

use std::sync::Arc;

use jellyfin_api::generated::api::GetItemsParams;
use jellyfin_api::models::{BaseItemDto, CollectionType, ItemFields, ItemFilter, ItemSortBy, LocationType, MediaType, SortOrder};

use super::filters::{self, FilterData, ListFilters};
use super::list_page::{self, BuildInputs, ListViewSettings, Refresh};
use super::list_rows::ListOptions;
use super::menus::{self, Menu};
use super::presentation;
use super::query::{self, ItemsRequest};
use super::request::Request;
use super::settings::{ViewMode, ViewSettings, settings_key};
use super::sort;
use super::toolbar::{Buttons, pick_letter};
use super::views::{self, TabDef, TabView};
use crate::jellyfin::cards::CardOptions;
use crate::jellyfin::route::{LibraryKind, LibraryTab, ListQuery};
use crate::jellyfin::rows::{CardAction, Title};
use crate::settings::user::UserSettings;

/// As many as are played at once (LIB-063).
pub(super) const PLAY: usize = 300;

#[derive(Clone)]
#[allow(clippy::large_enum_variant)] // There is one for each tab that was opened.
pub(super) enum Place {
    Tab(Tab),
    List(List),
}

#[derive(Clone)]
pub(super) struct Tab {
    pub kind: LibraryKind,
    pub parent: Option<String>,
    collection_type: Option<String>,
    pub def: TabDef,
    key: String,
    set: ViewSettings,
}

#[derive(Clone)]
pub(super) struct List {
    pub query: ListQuery,
    /// What the list is about: a genre, a person, a folder.
    item: Option<Arc<BaseItemDto>>,
    key: String,
    by: Vec<ItemSortBy>,
    order: SortOrder,
    filters: ListFilters,
    look: ListViewSettings,
    letter: Option<String>,
    start: usize,
}

/// What the server offers to filter by.
#[derive(Clone, Default)]
pub(super) struct Choices {
    pub library: FilterData,
    /// Id and name, for a list.
    pub genres: Vec<(String, String)>,
}

/// What a request needs besides the place.
pub(super) struct Asking<'a> {
    pub user_id: &'a str,
    pub server_version: Option<&'a str>,
    pub rewatching: bool,
}

/// What "Play all" plays.
#[allow(clippy::large_enum_variant)] // One at a time.
pub(super) enum Plan {
    Ask(Request),
    /// The player knows what belongs to it.
    Is(Arc<BaseItemDto>),
}

impl Place {
    /// None: the library has no such tab.
    pub fn tab(kind: LibraryKind, parent: Option<&str>, collection_type: Option<&str>, index: usize, settings: &UserSettings) -> Option<Place> {
        let def = views::tab_def(kind, u8::try_from(index).ok()?)?;
        let key = settings_key(def.view, parent, kind == LibraryKind::LiveTv);
        // Only the tabs with items remember something.
        let stored = settings.get(&key, false).filter(|_| def.tab_view() == TabView::Items);
        let set = ViewSettings::parse(def.view, stored.as_deref());
        Some(Place::Tab(Tab { kind, parent: parent.map(str::to_owned), collection_type: collection_type.map(str::to_owned), def, key, set }))
    }

    pub fn list(query: ListQuery, settings: &UserSettings) -> Place {
        let key = list_page::settings_key(&query);
        let default = sort::list_default(query.item_type.as_deref());
        let (by, order) = settings.sort_values_legacy(&key, &sort::join(&default));
        let by = Some(sort::split(&by)).filter(|by| !by.is_empty()).unwrap_or(default);
        let order = if order == "Descending" { SortOrder::Descending } else { SortOrder::Ascending };
        let filters = ListFilters::load(|name| settings.get_filter(&format!("{key}-filter-{name}")));
        let look = list_page::view_settings(&query, None, settings.use_episode_images_in_next_up_and_resume(), |n| settings.get(&format!("{key}-{n}"), false));
        Place::List(List { query, item: None, key, by, order, filters, look, letter: None, start: 0 })
    }

    /// The id of what a list is about: without it nothing can be asked for.
    pub fn about(&self) -> Option<String> {
        match self {
            Place::List(l) if l.item.is_none() => list_page::context_item_id(&l.query),
            _ => None,
        }
    }

    pub fn set_about(&mut self, mut item: BaseItemDto, settings: &UserSettings) {
        let Place::List(l) = self else { return };
        if item.r#type == Some(jellyfin_api::models::BaseItemKind::Genre) {
            item.parent_id = l.query.parent_id.clone();
        }
        // What is shown without a setting depends on it.
        let episodes = settings.use_episode_images_in_next_up_and_resume();
        l.look = list_page::view_settings(&l.query, Some(&item), episodes, |n| settings.get(&format!("{}-{n}", l.key), false));
        l.item = Some(Arc::new(item));
    }

    pub fn item(&self) -> Option<&Arc<BaseItemDto>> {
        match self {
            Place::Tab(_) => None,
            Place::List(l) => l.item.as_ref(),
        }
    }

    pub fn view(&self) -> TabView {
        match self {
            Place::Tab(t) => t.def.tab_view(),
            Place::List(_) => TabView::Items,
        }
    }

    pub fn parent(&self) -> Option<&str> {
        match self {
            Place::Tab(t) => t.parent.as_deref(),
            Place::List(l) => l.query.parent_id.as_deref(),
        }
    }

    // ------------------------------------------------------------ what it asks for

    pub fn request(&self, a: &Asking) -> Request {
        match self {
            Place::Tab(t) => {
                let set = ViewSettings { start_index: 0, ..t.set.clone() };
                Request::Tab(query::build(&t.def, a.user_id, t.parent.as_deref(), &set, 0, a.server_version))
            }
            Place::List(l) => Request::List(list_page::build(&l.query, &l.inputs(a)).0),
        }
    }

    /// `shuffle`: in a random order, at the server (LIB-063, LIB-064, LIB-156).
    pub fn to_play(&self, a: &Asking, shuffle: bool) -> Plan {
        let request = self.request(a);
        let request = if shuffle { request.shuffled() } else { request };
        let (folder, by, order, media) = match self {
            Place::Tab(t) => {
                let home = t.kind == LibraryKind::HomeVideos;
                // Without filters it is everything in the library, down to the last folder.
                let whole = t.parent.as_ref().filter(|_| !t.set.has_filters() && !(home && t.def.view == LibraryTab::Videos));
                let Some(folder) = whole else { return Plan::Ask(request) };
                (folder.clone(), &t.set.sort_by, &t.set.sort_order, vec![if home { MediaType::Photo } else { MediaType::Audio }, MediaType::Video])
            }
            Place::List(l) => {
                let Some(item) = l.item.as_ref().filter(|_| !l.filters.any()) else { return Plan::Ask(request) };
                let Some(folder) = item.id.clone().filter(|_| item.is_folder == Some(true)) else { return Plan::Is(item.clone()) };
                (folder, &l.by, &l.order, vec![MediaType::Audio, MediaType::Video, MediaType::Photo])
            }
        };
        let inside = Request::Tab(ItemsRequest::Items(GetItemsParams {
            user_id: Some(a.user_id.to_owned()),
            parent_id: Some(folder),
            recursive: Some(true),
            filters: Some(vec![ItemFilter::IsNotFolder]),
            media_types: Some(media),
            sort_by: Some(by.clone()),
            sort_order: Some(vec![order.clone()]),
            fields: Some(vec![ItemFields::Chapters, ItemFields::Trickplay, ItemFields::MediaSourceCount]),
            exclude_location_types: Some(vec![LocationType::Virtual]),
            enable_total_record_count: Some(false),
            ..Default::default()
        }));
        Plan::Ask(if shuffle { inside.shuffled() } else { inside })
    }

    /// When a list is read again by itself (LIB-164).
    pub fn refresh(&self) -> Refresh {
        match self {
            Place::Tab(_) => Refresh::LibraryChanged,
            Place::List(l) => list_page::refresh_mode(&l.query),
        }
    }

    // ------------------------------------------------------------ what the user sets

    pub fn sort(&self) -> Menu {
        match self {
            Place::Tab(t) if t.def.sort && !t.def.menu_only() => menus::library_sort(t.def.view, &t.set),
            Place::List(l) if l.query.item_type.as_deref() != Some("nextup") => menus::list_sort(l.query.item_type.as_deref(), &l.by, &l.order),
            _ => Menu::default(),
        }
    }

    pub fn filters(&self, choices: &Choices) -> Menu {
        match self {
            Place::Tab(t) if t.def.filter && !t.def.menu_only() => menus::library_filters(t.def.view, &t.set, &choices.library),
            Place::Tab(_) => Menu::default(),
            Place::List(l) => menus::list_filters(&l.visible_filters(), &l.filters, &choices.genres),
        }
    }

    pub fn looks(&self) -> Menu {
        match self {
            Place::Tab(t) if t.def.grid_list && !t.def.menu_only() => menus::library_look(t.def.view, &t.set),
            Place::Tab(_) => Menu::default(),
            Place::List(l) => menus::list_look(&l.look, list_page::image_type_visible(l.item.as_deref())),
        }
    }

    /// True: something else is to be asked for. It is remembered at once.
    pub fn pick_sort(&mut self, id: &str, settings: &UserSettings) -> bool {
        let picked = match self {
            Place::Tab(t) => menus::pick_library_sort(t.def.view, &mut t.set, id),
            Place::List(l) => menus::pick_list_sort(l.query.item_type.as_deref(), &mut l.by, &mut l.order, id),
        };
        self.changed(picked, settings)
    }

    pub fn pick_filter(&mut self, id: &str, settings: &UserSettings) -> bool {
        let picked = match self {
            Place::Tab(t) => menus::pick_library_filter(&mut t.set, id),
            Place::List(l) => menus::pick_list_filter(&mut l.filters, id),
        };
        self.changed(picked, settings)
    }

    /// Filters or a letter are set: less than there is, is asked for.
    fn narrowed(&self) -> bool {
        match self {
            Place::Tab(t) => t.set.has_filters(),
            Place::List(l) => l.filters.any() || l.letter.is_some(),
        }
    }

    pub fn reset_filters(&mut self, settings: &UserSettings) -> bool {
        let any = self.narrowed();
        match self {
            Place::Tab(t) => t.set.reset_filters(),
            Place::List(l) => (l.filters, l.letter) = Default::default(),
        }
        self.changed(any, settings)
    }

    pub fn pick_look(&mut self, id: &str, settings: &UserSettings) -> bool {
        let picked = match self {
            Place::Tab(t) => menus::pick_library_look(&mut t.set, id),
            Place::List(l) => menus::pick_list_look(&mut l.look, id),
        };
        if picked {
            self.save(settings);
        }
        picked
    }

    /// The same letter again takes it away.
    pub fn pick_letter(&mut self, letter: &str, settings: &UserSettings) {
        let picked = pick_letter(self.letter(), letter);
        match self {
            Place::Tab(t) => t.set.alphabet = picked,
            Place::List(l) => l.letter = picked,
        }
        self.changed(true, settings);
    }

    pub fn letter(&self) -> Option<&str> {
        match self {
            Place::Tab(t) => t.set.alphabet.as_deref(),
            Place::List(l) => l.letter.as_deref(),
        }
    }

    /// Whether letters are offered here at all.
    pub fn has_letters(&self) -> bool {
        match self {
            Place::Tab(t) => match t.def.tab_view() {
                TabView::Items => t.def.alphabet && !t.set.is_random_sort(),
                view => view == TabView::Genres,
            },
            Place::List(l) => list_page::alpha_visible(l.item.as_deref(), &l.by),
        }
    }

    /// Whether it can be cut into pages (LIB-096).
    pub fn has_pages(&self) -> bool {
        match self {
            Place::Tab(t) => t.def.pagination,
            Place::List(_) => true,
        }
    }

    /// The first item of the page, for those who have pages.
    pub fn start(&self) -> usize {
        match self {
            Place::Tab(t) => t.set.start_index.max(0) as usize,
            Place::List(l) => l.start,
        }
    }

    pub fn set_start(&mut self, start: usize, settings: &UserSettings) {
        match self {
            Place::Tab(t) => t.set.start_index = start as i32,
            Place::List(l) => l.start = start,
        }
        self.save(settings);
    }

    fn changed(&mut self, really: bool, settings: &UserSettings) -> bool {
        if really {
            self.set_start(0, settings);
        }
        really
    }

    /// Under the names and in the form Kurara and Jellyfin's web client use (LIB-091, LIB-163).
    fn save(&self, settings: &UserSettings) {
        match self {
            Place::Tab(t) if t.def.tab_view() == TabView::Items => settings.set(&t.key, Some(&t.set.to_json()), false),
            Place::Tab(_) => {}
            Place::List(l) => l.save(settings),
        }
    }

    // ------------------------------------------------------------ how it looks

    /// The cards, and the rows if it is shown as a list.
    pub fn look(&self) -> (CardOptions, Option<ListOptions>) {
        match self {
            Place::Tab(t) => {
                let mut card = presentation::grid_options(&t.def, &t.set);
                card.context = card.context.or_else(|| t.collection_type.clone());
                (card, (t.set.view_mode == ViewMode::List).then(|| presentation::list_options(&t.def, &t.set)))
            }
            Place::List(l) => {
                let action = if l.query.item_type.as_deref() == Some("Audio") { CardAction::PlayAllFromHere } else { CardAction::Link };
                let rows = ListOptions { action, more_button: true, enable_played_button: true, enable_rating_button: true, show_parent_title: true, ..Default::default() };
                match list_page::card_options(&l.query, l.item.as_deref(), &l.look) {
                    Some(card) => (card, None),
                    None => (CardOptions::default(), Some(rows)),
                }
            }
        }
    }

    /// What a click on an item does.
    pub fn click(&self) -> CardAction {
        match self {
            Place::Tab(_) => self.look().1.map(|rows| rows.action).unwrap_or_default(),
            Place::List(l) if l.query.item_type.as_deref() == Some("Audio") => CardAction::PlayAllFromHere,
            Place::List(_) => CardAction::Link,
        }
    }

    /// Goes with an item when it is opened ([`route_for_item`](crate::jellyfin::route::route_for_item)).
    pub fn context(&self) -> Option<String> {
        match self {
            Place::Tab(t) => t.def.collection_type.map(str::to_owned).or_else(|| t.collection_type.clone()),
            Place::List(l) => l.item.as_ref().filter(|i| i.collection_type == Some(CollectionType::Folders)).map(|_| "folders".to_owned()),
        }
    }

    pub fn title(&self) -> Title {
        match self {
            Place::Tab(t) => Title::Key(views::fallback_title(t.kind)),
            Place::List(l) => list_page::title(&l.query, l.item.as_deref()),
        }
    }

    pub fn buttons(&self, collections: bool) -> Buttons {
        match self {
            Place::Tab(t) if t.def.menu_only() => Buttons::default(),
            Place::Tab(t) => Buttons {
                play_all: t.def.play_all,
                shuffle: t.def.shuffle,
                queue: t.def.queue,
                sort: t.def.sort,
                filter: t.def.filter,
                filtered: t.set.has_filter_options(),
                reset: self.narrowed(),
                look: t.def.grid_list,
                new_collection: t.def.new_collection && collections,
                new_playlist: t.def.new_playlist,
            },
            Place::List(l) => {
                let (play_all, shuffle, queue) = list_page::play_buttons(&l.query, l.item.as_deref(), true);
                Buttons {
                    play_all,
                    shuffle,
                    queue,
                    sort: l.query.item_type.as_deref() != Some("nextup"),
                    filter: !l.visible_filters().is_empty(),
                    filtered: l.filters.any(),
                    reset: self.narrowed(),
                    look: true,
                    new_collection: false,
                    new_playlist: list_page::show_new_button(l.item.as_deref()),
                }
            }
        }
    }

    /// What stands there when there is nothing: two text keys.
    pub fn nothing(&self, collections: bool) -> (&'static str, &'static str) {
        if self.narrowed() {
            return ("MessageNothingHere", "MessageNothingMatches");
        }
        match self {
            Place::Tab(t) => match t.def.tab_view() {
                TabView::Genres => ("MessageNothingHere", "MessageNoGenresAvailable"),
                TabView::Upcoming => ("MessageNothingHere", "MessagePleaseEnsureInternetMetadata"),
                TabView::Items => presentation::empty_message(&t.def, collections),
                _ => ("MessageNothingHere", "MessageNoItemsAvailable"),
            },
            Place::List(_) => ("MessageNothingHere", "MessageNoItemsAvailable"),
        }
    }
}

impl List {
    fn inputs<'a>(&'a self, a: &Asking<'a>) -> BuildInputs<'a> {
        BuildInputs {
            user_id: a.user_id,
            item: self.item.as_deref(),
            sort_by: self.by.clone(),
            sort_order: self.order.clone(),
            sort_override: None,
            start: 0,
            limit: None,
            filters: &self.filters,
            alphabet: self.letter.as_deref(),
            enable_rewatching: a.rewatching,
        }
    }

    pub fn visible_filters(&self) -> Vec<&'static str> {
        filters::list_visible_filters(self.query.item_type.as_deref(), self.query.is_favorite == Some(true))
    }

    fn save(&self, settings: &UserSettings) {
        let key = &self.key;
        // The server keeps the order and the filters: only what is different is sent.
        let send = |name: String, value: &str| {
            if settings.get_filter(&name).unwrap_or_default() != value {
                settings.set_filter(&name, value);
            }
        };
        let default = sort::join(&sort::list_default(self.query.item_type.as_deref()));
        let (by, order) = (sort::join(&self.by), if self.order == SortOrder::Descending { "Descending" } else { "Ascending" });
        if settings.sort_values_legacy(key, &default) != (by.clone(), order.to_owned()) {
            send(format!("{key}-sortby"), &by);
            send(format!("{key}-sortorder"), order);
        }
        self.filters.to_pairs().into_iter().for_each(|(name, value)| send(format!("{key}-filter-{name}"), &value));
        // How it looks stays on this computer.
        let episodes = settings.use_episode_images_in_next_up_and_resume();
        let get = |n: &str| settings.get(&format!("{key}-{n}"), false);
        if list_page::view_settings(&self.query, self.item.as_deref(), episodes, get) != self.look {
            settings.set(&format!("{key}-imageType"), Some(&self.look.image_type), false);
            settings.set(&format!("{key}-showTitle"), Some(if self.look.show_title { "true" } else { "false" }), false);
            settings.set(&format!("{key}-showYear"), Some(if self.look.show_year { "true" } else { "false" }), false);
        }
    }
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{BaseItemKind as K, DisplayPreferencesDto};

    use super::*;
    use crate::settings::app::AppSettings;
    use crate::settings::storage::Storage;

    fn settings() -> UserSettings {
        let s = UserSettings::new(AppSettings::new(Storage::in_memory()));
        s.set_user_info(Some("u"), Some("s"));
        s.apply_display_preferences(DisplayPreferencesDto { custom_prefs: Some(Default::default()), ..Default::default() });
        s
    }

    fn movies(s: &UserSettings, tab: usize) -> Place {
        Place::tab(LibraryKind::Movies, Some("lib"), Some("movies"), tab, s).unwrap()
    }

    const ASKING: Asking = Asking { user_id: "u", server_version: None, rewatching: false };

    fn asked(plan: Plan) -> GetItemsParams {
        match plan {
            Plan::Ask(Request::Tab(ItemsRequest::Items(p)) | Request::List(list_page::ListRequest::Items(p))) => p,
            _ => panic!("it asks for items"),
        }
    }

    #[test]
    fn a_tab_is_remembered_as_kurara_does_it() {
        let s = settings();
        let mut p = movies(&s, 0);
        let length = p.sort().choices().find(|c| c.text == Title::Key("Runtime")).unwrap().id.clone();
        assert!(p.pick_sort(&length, &s) && p.pick_filter("status:IsUnplayed", &s) && p.pick_look("mode:list", &s));
        p.pick_letter("C", &s);
        let stored = s.get("movies - lib", false).unwrap();
        let read = ViewSettings::parse(LibraryTab::Movies, Some(&stored));
        assert_eq!((read.view_mode, read.alphabet.as_deref()), (ViewMode::List, Some("C")));
        let again = movies(&s, 0);
        assert_eq!(again.request(&ASKING).key(), p.request(&ASKING).key());
        assert!(again.look().1.is_some());
        assert_eq!(movies(&s, 2).letter(), None, "every tab has its own");
        p.pick_letter("C", &s);
        assert_eq!(p.letter(), None);
        assert!(p.buttons(false).filtered && p.reset_filters(&s) && !p.buttons(false).reset);
        assert!(!p.reset_filters(&s), "there was nothing left");
    }

    #[test]
    fn the_letter_of_the_genres_is_not_remembered() {
        let s = settings();
        let genres = (0..).find(|t| movies(&s, *t).view() == TabView::Genres).unwrap();
        let mut p = movies(&s, genres);
        assert!(p.has_letters());
        p.pick_letter("D", &s);
        assert_eq!((p.letter(), movies(&s, genres).letter()), (Some("D"), None));
    }

    #[test]
    fn a_list_is_remembered_as_kurara_does_it() {
        let s = settings();
        let query = ListQuery { item_type: Some("Movie".into()), ..Default::default() };
        let mut p = Place::list(query.clone(), &s);
        assert!(p.pick_filter("IsPlayed", &s));
        assert_eq!(s.get_filter("items-Movie-filter-IsPlayed").as_deref(), Some("true"));
        assert_eq!(s.get_filter("items-Movie-sortby"), None, "what was not chosen stays open");
        assert!(p.pick_sort("order:desc", &s));
        assert_eq!(s.get_filter("items-Movie-sortorder").as_deref(), Some("Descending"));
        assert_eq!(s.get_filter("items-Movie-sortby").as_deref(), Some("SortName"));
        assert!(p.pick_look("image:list", &s));
        assert_eq!(s.get("items-Movie-imageType", false).as_deref(), Some("list"));
        let again = Place::list(query, &s);
        assert_eq!(again.request(&ASKING).key(), p.request(&ASKING).key());
        assert!(again.look().1.is_some());
    }

    #[test]
    fn a_list_needs_what_it_is_about() {
        let s = settings();
        let mut p = Place::list(ListQuery { genre_id: Some("g".into()), parent_id: Some("lib".into()), ..Default::default() }, &s);
        assert_eq!(p.about().as_deref(), Some("g"));
        p.set_about(BaseItemDto { id: Some("g".into()), r#type: Some(K::Genre), name: Some("Drama".into()), ..Default::default() }, &s);
        assert_eq!((p.about(), p.title()), (None, Title::Text("Drama".into())));
        let r = asked(Plan::Ask(p.request(&ASKING)));
        assert_eq!((r.genre_ids, r.parent_id), (Some(vec!["g".into()]), Some("lib".into())));
        assert!(matches!(p.to_play(&ASKING, false), Plan::Is(item) if item.id.as_deref() == Some("g")));
        p.pick_filter("IsPlayed", &s);
        assert!(asked(p.to_play(&ASKING, false)).genre_ids.is_some());
    }

    #[test]
    fn where_filters_leave_nothing_they_are_named() {
        let s = settings();
        let list = || Place::list(ListQuery { item_type: Some("Movie".into()), ..Default::default() }, &s);
        let genres = (0..).find(|t| movies(&s, *t).view() == TabView::Genres).unwrap();
        for (mut p, filter) in [(movies(&s, 0), Some("status:IsUnplayed")), (list(), Some("IsPlayed")), (movies(&s, genres), None)] {
            let without = p.nothing(false);
            assert_ne!(without.1, "MessageNothingMatches");
            if let Some(filter) = filter {
                assert!(p.pick_filter(filter, &s));
                assert_eq!(p.nothing(false).1, "MessageNothingMatches");
                assert!(p.reset_filters(&s));
                assert_eq!(p.nothing(false), without);
            }
            // The button takes a letter away as well.
            p.pick_letter("X", &s);
            assert_eq!(p.nothing(false).1, "MessageNothingMatches");
            assert!(p.reset_filters(&s) && p.letter().is_none());
            assert_eq!(p.nothing(false), without);
        }
    }

    #[test]
    fn what_is_played() {
        let s = settings();
        let mut p = movies(&s, 0);
        let whole = asked(p.to_play(&ASKING, false));
        assert_eq!((whole.filters, whole.sort_by), (Some(vec![ItemFilter::IsNotFolder]), Some(vec![ItemSortBy::SortName])));
        assert_eq!(asked(p.to_play(&ASKING, true)).sort_by, Some(vec![ItemSortBy::Random]));
        p.pick_letter("C", &s);
        let part = asked(p.to_play(&ASKING, true));
        assert_eq!((part.name_starts_with.as_deref(), part.sort_by), (Some("C"), Some(vec![ItemSortBy::Random])));
    }

    #[test]
    fn every_text_is_known() {
        use LibraryKind as L;
        let s = settings();
        let known = |key: &str, of: &str| assert!(crate::text::is_known(key), "{key} of {of}");
        let look_at = |p: &Place, of: &str| {
            for menu in [p.sort(), p.filters(&Choices::default()), p.looks()] {
                menu.groups.iter().filter_map(|g| g.title).for_each(|t| known(t, of));
                menu.choices().for_each(|c| if let Title::Key(key) = c.text { known(key, of) });
            }
            let (title, text) = p.nothing(true);
            [title, text, p.nothing(false).1, "MessageNothingMatches"].iter().for_each(|key| known(key, of));
            if let Title::Key(key) = p.title() {
                known(key, of);
            }
        };
        let kinds = [L::Movies, L::Tv, L::Music, L::Books, L::HomeVideos, L::MusicVideos, L::BoxSets, L::Playlists, L::Mixed, L::LiveTv];
        for kind in kinds {
            for tab in 0..20 {
                let Some(p) = Place::tab(kind, Some("lib"), None, tab, &s) else { break };
                let Place::Tab(t) = &p else { unreachable!() };
                known(views::tab_label(kind, t.def.view), "a tab");
                look_at(&p, &format!("{kind:?} {tab}"));
            }
        }
        for of in ["Movie", "Series", "Episode", "Audio", "Person", "Programs", "Recordings", "nextup", "favoritemovies", "Studio", "BoxSet", "Video"] {
            look_at(&Place::list(ListQuery { item_type: Some(of.into()), ..Default::default() }, &s), of);
        }
        ["HeaderDeleteItem", "HeaderDeleteItems", "ConfirmDeleteItem", "ConfirmDeleteItems", "ErrorDeletingItem", "ErrorDefault"].iter().for_each(|k| known(k, "an event"));
    }

    #[test]
    fn letters_need_an_order_by_name() {
        let s = settings();
        let mut p = movies(&s, 0);
        assert!(p.has_letters());
        let random = p.sort().choices().find(|c| c.text == Title::Key("OptionRandom")).unwrap().id.clone();
        p.pick_sort(&random, &s);
        assert!(!p.has_letters() && p.request(&ASKING).is_random());
        assert!(!Place::list(ListQuery::default(), &s).has_letters());
    }
}
