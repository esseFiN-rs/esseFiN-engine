//! Small rules of the details page. They know nothing of the server and of the interface.

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Utc};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, BaseItemPerson, ItemSortBy, MediaType, NameGuidPair, PersonKind, SortOrder, TimerInfoDto};

use crate::jellyfin::cards::person_role_label;
use crate::jellyfin::items;
use crate::jellyfin::route::{ListQuery, Route};
use crate::text::format;

/// Which part of the server an item belongs to: links from its page keep to that (ITEM-052).
pub fn infer_context(item: &BaseItemDto) -> Option<&'static str> {
    match item.r#type.as_ref()? {
        K::Movie | K::BoxSet => Some("movies"),
        K::Series | K::Season | K::Episode => Some("tvshows"),
        K::MusicArtist | K::MusicAlbum | K::Audio | K::AudioBook => Some("music"),
        K::Program => Some("livetv"),
        _ => None,
    }
}

/// "Airs Mondays,Fridays at 8 PM" (ITEM-055). English for everybody, as in the web client.
pub fn series_air_time(item: &BaseItemDto) -> String {
    if item.r#type != Some(K::Series) {
        return String::new();
    }
    let mut when = match item.air_days.as_deref().unwrap_or_default() {
        [] => String::new(),
        all if all.len() == 7 => "daily".into(),
        days => days.iter().map(|d| format!("{}s", d.as_str())).collect::<Vec<_>>().join(","),
    };
    if let Some(time) = item.air_time.as_deref().filter(|t| !t.is_empty()) {
        when.push_str(&format!("{}at {time}", if when.is_empty() { "" } else { " " }));
    }
    match (when.is_empty(), item.status.as_deref()) {
        (true, _) => String::new(),
        (_, Some("Ended")) => format!("Aired {when}"),
        _ => format!("Airs {when}"),
    }
}

/// Somebody of the cast, or of the crew with everything they did (ITEM-064).
#[derive(Debug, Clone, PartialEq)]
pub struct CastEntry {
    pub person: BaseItemPerson,
    pub roles: Vec<(Option<PersonKind>, Option<String>)>,
}

impl CastEntry {
    fn new(p: &BaseItemPerson) -> Self {
        CastEntry { person: p.clone(), roles: vec![(p.r#type.clone(), p.role.clone())] }
    }

    /// "as Ripley", "Director / Screenplay".
    pub fn line(&self, tr_args: &dyn Fn(&str, &[&str]) -> String) -> String {
        let one = |(kind, role): &(Option<PersonKind>, Option<String>)| person_role_label(kind.as_ref().map_or("", |k| k.as_str()), role.as_deref(), tr_args);
        self.roles.iter().map(one).collect::<Vec<_>>().join(" / ")
    }
}

/// The cast and the guests. Who wrote, directed and produced comes once; artists are elsewhere.
pub fn split_people(people: &[BaseItemPerson]) -> (Vec<CastEntry>, Vec<CastEntry>) {
    let (mut cast, mut guests): (Vec<CastEntry>, Vec<CastEntry>) = Default::default();
    let crew = |k: &Option<PersonKind>| matches!(k, Some(PersonKind::Writer | PersonKind::Director | PersonKind::Producer));
    for p in people {
        match p.r#type {
            Some(PersonKind::GuestStar) => guests.push(CastEntry::new(p)),
            Some(PersonKind::Artist | PersonKind::AlbumArtist) => {}
            _ => {
                let same = |e: &&mut CastEntry| crew(&p.r#type) && p.id.is_some() && e.person.id == p.id && crew(&e.person.r#type);
                match cast.iter_mut().find(same) {
                    Some(e) => e.roles.push((p.r#type.clone(), p.role.clone())),
                    None => cast.push(CastEntry::new(p)),
                }
            }
        }
    }
    (cast, guests)
}

/// Width to height of the poster (ITEM-013).
pub fn poster_aspect(ratio: Option<f64>) -> f32 {
    match ratio {
        Some(r) if r >= 3.0 => 1000.0 / 185.0,
        Some(r) if r >= 1.33 => 16.0 / 9.0,
        Some(r) if r > 0.8 => 1.0,
        Some(_) => 2.0 / 3.0,
        None => 1.0,
    }
}

/// The season `by` steps from the one at `at`, of `len`.
pub fn season_at(at: Option<usize>, len: usize, by: i32) -> Option<usize> {
    at?.checked_add_signed(by as isize).filter(|i| *i < len)
}

/// How much of a season was watched, `(watched, all)`: "12 of 24 watched" (KUR-032).
pub fn watched_of(season: &BaseItemDto) -> Option<(i32, i32)> {
    let all = season.recursive_item_count.or(season.child_count).filter(|n| *n > 0)?;
    let left = season.user_data.as_ref()?.unplayed_item_count?;
    Some(((all - left).clamp(0, all), all))
}

/// The list of tracks names the artists when they differ from those of the album.
pub fn show_artist_column(tracks: &[BaseItemDto]) -> bool {
    let ids = |list: &Option<Vec<NameGuidPair>>| {
        let mut ids: Vec<String> = list.iter().flatten().filter_map(|a| a.id.clone()).collect();
        ids.sort();
        ids
    };
    tracks.iter().any(|t| ids(&t.artist_items) != ids(&t.album_artists))
}

/// The tracks have headings: there are several discs, or this is not the first one.
pub fn show_disc_headers(tracks: &[BaseItemDto]) -> bool {
    let first = tracks.first().and_then(|t| t.parent_index_number);
    first.is_some_and(|d| d > 1) || tracks.iter().any(|t| t.parent_index_number != first)
}

/// What a collection holds of one kind (ITEM-070).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub title_key: &'static str,
    /// Places in the list that was asked for.
    pub items: Vec<usize>,
    pub square: bool,
    pub show_year: bool,
}

type Fits = Box<dyn Fn(&BaseItemDto) -> bool>;

pub fn collection_groups(items: &[BaseItemDto]) -> Vec<Group> {
    let kind = |k: K| move |i: &BaseItemDto| i.r#type == Some(k.clone());
    let groups: [(&'static str, Fits); 8] = [
        ("Movies", Box::new(kind(K::Movie))),
        ("Series", Box::new(kind(K::Series))),
        ("Episodes", Box::new(kind(K::Episode))),
        ("HeaderVideos", Box::new(|i| i.media_type == Some(MediaType::Video))),
        ("Albums", Box::new(kind(K::MusicAlbum))),
        ("Books", Box::new(kind(K::Book))),
        ("Collections", Box::new(kind(K::BoxSet))),
        ("HeaderOtherItems", Box::new(|_| true)),
    ];
    let mut left: Vec<usize> = (0..items.len()).collect();
    let mut out = Vec::new();
    for (title_key, fits) in groups {
        let (take, rest) = left.into_iter().partition::<Vec<_>, _>(|i| fits(&items[*i]));
        left = rest;
        if !take.is_empty() {
            out.push(Group { title_key, items: take, square: title_key == "Albums", show_year: matches!(title_key, "HeaderVideos" | "Series" | "Movies") });
        }
    }
    // An empty collection says so with an empty list.
    if out.is_empty() {
        out.push(Group { title_key: "Items", items: vec![], square: false, show_year: false });
    }
    out
}

/// One list on the page of a person, genre, studio or artist (ITEM-071).
#[derive(Debug, Clone, PartialEq)]
pub struct NameSection {
    pub title_key: &'static str,
    pub kind: K,
    pub limit: Option<i32>,
    pub sort_by: Vec<ItemSortBy>,
    pub sort_order: Vec<SortOrder>,
}

pub fn items_by_name_sections(item: &BaseItemDto) -> Vec<NameSection> {
    use ItemSortBy::{PremiereDate, ProductionYear, SortName, StartDate};
    use SortOrder::{Ascending, Descending};
    let list = |title_key, kind, limit, sort_by: &[ItemSortBy], sort_order: &[SortOrder]| NameSection { title_key, kind, limit, sort_by: sort_by.to_vec(), sort_order: sort_order.to_vec() };
    let newest = ([PremiereDate, ProductionYear, SortName], [Descending, Descending, Ascending]);
    let has = |n: Option<i32>| n.is_some_and(|n| n > 0);
    let books = [ProductionYear, SortName];
    let all = [
        (has(item.artist_count), list("Artists", K::MusicArtist, Some(8), &[SortName], &[Ascending])),
        (has(item.program_count) && item.r#type == Some(K::Person), list("HeaderUpcomingOnTV", K::Program, Some(10), &[StartDate], &[Ascending])),
        (has(item.movie_count), list("Movies", K::Movie, Some(10), &newest.0, &newest.1)),
        (has(item.series_count), list("Shows", K::Series, Some(10), &[SortName], &[Ascending])),
        (has(item.episode_count), list("Episodes", K::Episode, Some(6), &[SortName], &[Ascending])),
        (has(item.trailer_count), list("Trailers", K::Trailer, Some(10), &[SortName], &[Ascending])),
        (has(item.album_count), list("Albums", K::MusicAlbum, None, &newest.0, &newest.1)),
        (has(item.music_video_count), list("MusicVideos", K::MusicVideo, Some(10), &[SortName], &[Ascending])),
        // The server has no count of these.
        (true, list("HeaderAudioBooks", K::AudioBook, Some(10), &books, &[Descending, Ascending])),
        (true, list("Books", K::Book, Some(10), &books, &[Descending, Ascending])),
    ];
    all.into_iter().filter_map(|(there, list)| there.then_some(list)).collect()
}

/// Everything of a kind that belongs to a person, genre, studio or artist: "See all".
pub fn more_route(item: &BaseItemDto, kind: &K) -> Route {
    let id = item.id.clone();
    let mut q = ListQuery { item_type: Some(kind.as_str().to_owned()), server_id: item.server_id.clone(), ..Default::default() };
    match item.r#type {
        Some(K::Genre) => q.genre_id = id,
        Some(K::MusicGenre) => q.music_genre_id = id,
        Some(K::Studio) => q.studio_id = id,
        Some(K::MusicArtist) => q.artist_id = id,
        Some(K::Person) => q.person_id = id,
        _ => q.parent_id = id,
    }
    Route::List(q)
}

/// What the button "watched" is called (ITEM-041).
pub fn played_key(item: &BaseItemDto, played: bool) -> &'static str {
    match (played, &item.r#type) {
        (false, _) => "MarkPlayed",
        (true, Some(K::AudioBook)) => "Played",
        (true, _) => "Watched",
    }
}

/// Whole years between two days.
pub fn years_between(from: NaiveDate, to: NaiveDate) -> i32 {
    to.year() - from.year() - i32::from((to.month(), to.day()) < (from.month(), from.day()))
}

/// A planned recording as a row.
pub fn timer_item(t: &TimerInfoDto) -> BaseItemDto {
    let program = t.program_info.clone().unwrap_or_default();
    BaseItemDto {
        id: program.id.clone().or(t.program_id.clone()),
        name: program.name.clone().or(t.name.clone()),
        start_date: t.start_date.clone().or(program.start_date.clone()),
        end_date: t.end_date.clone().or(program.end_date.clone()),
        channel_id: t.channel_id.clone().or(program.channel_id.clone()),
        channel_name: t.channel_name.clone().or(program.channel_name.clone()),
        channel_primary_image_tag: t.channel_primary_image_tag.clone().or(program.channel_primary_image_tag.clone()),
        r#type: Some(K::Program),
        ..program
    }
}

/// The programs of a channel by day (ITEM-072), as places in the list.
pub fn guide_days(programs: &[BaseItemDto], offset: FixedOffset) -> Vec<(NaiveDate, Vec<usize>)> {
    let mut out: Vec<(NaiveDate, Vec<usize>)> = Vec::new();
    for (i, p) in programs.iter().enumerate() {
        let Some(at) = p.start_date.as_deref().and_then(|s| format::parse_iso8601(s, true, offset)) else { continue };
        let day = at.with_timezone(&offset).date_naive();
        match out.last_mut() {
            Some((last, list)) if *last == day => list.push(i),
            _ => out.push((day, vec![i])),
        }
    }
    out
}

/// Whether there is something in a collection that can be played (ITEM-070).
pub fn any_playable(items: &[BaseItemDto], now: DateTime<Utc>) -> bool {
    items.iter().any(|i| items::can_play(i, now))
}

/// Where "More from this season" starts: at the episode before the one shown.
pub fn season_start(items: &[BaseItemDto], current: Option<&str>) -> usize {
    items.iter().position(|i| i.id.is_some() && i.id.as_deref() == current).map_or(0, |p| p.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{DayOfWeek, UserItemDataDto};

    use super::*;

    fn tr_args(k: &str, a: &[&str]) -> String {
        if a.is_empty() { k.into() } else { format!("{k}({})", a.join(",")) }
    }

    fn item(kind: K) -> BaseItemDto {
        BaseItemDto { r#type: Some(kind), ..Default::default() }
    }

    #[test]
    fn when_a_series_is_on() {
        use DayOfWeek::*;
        let mut s = BaseItemDto { air_days: Some(vec![Monday, Friday]), air_time: Some("8 PM".into()), ..item(K::Series) };
        assert_eq!(series_air_time(&s), "Airs Mondays,Fridays at 8 PM");
        s.status = Some("Ended".into());
        s.air_days = Some(vec![Sunday, Monday, Tuesday, Wednesday, Thursday, Friday, Saturday]);
        assert_eq!(series_air_time(&s), "Aired daily at 8 PM");
        s.air_days = None;
        assert_eq!(series_air_time(&s), "Aired at 8 PM");
        s.air_time = None;
        assert_eq!(series_air_time(&s), "");
        assert_eq!(series_air_time(&item(K::Movie)), "");
    }

    #[test]
    fn the_crew_comes_once_with_all_it_did() {
        let p = |id: &str, k: PersonKind, role: Option<&str>| BaseItemPerson { id: Some(id.into()), name: Some(id.into()), r#type: Some(k), role: role.map(Into::into), ..Default::default() };
        let people = [
            p("a", PersonKind::Actor, Some("Ripley")),
            p("d", PersonKind::Director, None),
            p("d", PersonKind::Actor, Some("Himself")),
            p("d", PersonKind::Writer, Some("Screenplay")),
            p("g", PersonKind::GuestStar, Some("Ash")),
            p("x", PersonKind::AlbumArtist, None),
        ];
        let (cast, guests) = split_people(&people);
        let lines = |list: &[CastEntry]| list.iter().map(|e| e.line(&tr_args)).collect::<Vec<_>>();
        assert_eq!(lines(&cast), ["PersonRole(Ripley)", "Director / Screenplay", "PersonRole(Himself)"]);
        assert_eq!(lines(&guests), ["PersonRole(Ash)"]);
    }

    #[test]
    fn posters_have_four_shapes() {
        let of = |r| poster_aspect(Some(r));
        assert_eq!((of(5.0), of(1.78), of(1.0), of(0.67)), (1000.0 / 185.0, 16.0 / 9.0, 1.0, 2.0 / 3.0));
        assert_eq!(poster_aspect(None), 1.0);
    }

    #[test]
    fn the_way_to_the_next_season_ends_at_the_last() {
        assert_eq!((season_at(Some(0), 3, -1), season_at(Some(0), 3, 1)), (None, Some(1)));
        assert_eq!((season_at(Some(2), 3, -1), season_at(Some(2), 3, 1)), (Some(1), None));
        assert_eq!(season_at(None, 3, 1), None);
    }

    #[test]
    fn a_season_says_how_much_was_watched() {
        let season = |all, left| BaseItemDto { recursive_item_count: all, user_data: Some(UserItemDataDto { unplayed_item_count: left, ..Default::default() }), ..Default::default() };
        assert_eq!(watched_of(&season(Some(24), Some(12))), Some((12, 24)));
        assert_eq!(watched_of(&season(Some(3), Some(5))), Some((0, 3)));
        assert_eq!((watched_of(&season(None, Some(1))), watched_of(&season(Some(0), Some(0))), watched_of(&BaseItemDto::default())), (None, None, None));
    }

    #[test]
    fn the_columns_of_an_album() {
        let pair = |a: &&str| NameGuidPair { name: Some(a.to_string()), id: Some(a.to_string()) };
        let track = |disc, artists: &[&str]| BaseItemDto { parent_index_number: Some(disc), artist_items: Some(artists.iter().map(pair).collect()), album_artists: Some(vec![pair(&"a")]), ..Default::default() };
        assert!(!show_artist_column(&[track(1, &["a"])]));
        assert!(show_artist_column(&[track(1, &["a"]), track(1, &["a", "b"])]));
        assert!(!show_disc_headers(&[track(1, &[]), track(1, &[])]));
        assert!(show_disc_headers(&[track(1, &[]), track(2, &[])]));
        assert!(show_disc_headers(&[track(2, &[])]));
        assert!(!show_disc_headers(&[]));
    }

    #[test]
    fn a_collection_in_groups() {
        let video = |k| BaseItemDto { media_type: Some(MediaType::Video), ..item(k) };
        let g = collection_groups(&[video(K::Movie), item(K::MusicAlbum), video(K::Video), item(K::Folder), video(K::Movie)]);
        let found: Vec<_> = g.iter().map(|g| (g.title_key, g.items.as_slice(), g.square, g.show_year)).collect();
        assert_eq!(found, [("Movies", &[0, 4][..], false, true), ("HeaderVideos", &[2], false, true), ("Albums", &[1], true, false), ("HeaderOtherItems", &[3], false, false)]);
        assert_eq!((collection_groups(&[]).len(), collection_groups(&[])[0].title_key), (1, "Items"));
    }

    #[test]
    fn what_a_person_was_in() {
        let p = BaseItemDto { id: Some("p".into()), movie_count: Some(3), program_count: Some(1), ..item(K::Person) };
        let kinds = |i: &BaseItemDto| items_by_name_sections(i).into_iter().map(|s| s.kind).collect::<Vec<_>>();
        assert_eq!(kinds(&p), [K::Program, K::Movie, K::AudioBook, K::Book]);
        assert_eq!(kinds(&BaseItemDto { program_count: Some(1), ..item(K::Genre) }), [K::AudioBook, K::Book]);
        let Route::List(q) = more_route(&p, &K::Movie) else { panic!("no list") };
        assert_eq!((q.person_id.as_deref(), q.item_type.as_deref()), (Some("p"), Some("Movie")));
    }

    #[test]
    fn an_age_changes_on_the_birthday() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        assert_eq!(years_between(d("1950-06-15"), d("2020-06-14")), 69);
        assert_eq!(years_between(d("1950-06-15"), d("2020-06-15")), 70);
    }

    #[test]
    fn programs_by_day() {
        let p = |s: &str| BaseItemDto { start_date: Some(s.into()), ..Default::default() };
        let utc = FixedOffset::east_opt(0).unwrap();
        let g = guide_days(&[p("2026-01-05T10:00:00Z"), p("2026-01-05T23:00:00Z"), p("2026-01-06T01:00:00Z")], utc);
        assert_eq!(g.iter().map(|(_, l)| l.as_slice()).collect::<Vec<_>>(), [&[0, 1][..], &[2]]);
    }

    #[test]
    fn a_timer_keeps_its_own_times() {
        let program = BaseItemDto { id: Some("p".into()), name: Some("News".into()), start_date: Some("a".into()), overview: Some("o".into()), ..Default::default() };
        let t = TimerInfoDto { program_info: Some(program), start_date: Some("b".into()), channel_name: Some("One".into()), ..Default::default() };
        let i = timer_item(&t);
        assert_eq!((i.id.as_deref(), i.name.as_deref(), i.start_date.as_deref(), i.channel_name.as_deref(), i.overview.as_deref()), (Some("p"), Some("News"), Some("b"), Some("One"), Some("o")));
    }

    #[test]
    fn more_from_the_season_starts_one_before() {
        let list: Vec<BaseItemDto> = ["a", "b", "c"].map(|i| BaseItemDto { id: Some(i.into()), ..Default::default() }).into();
        assert_eq!((season_start(&list, Some("c")), season_start(&list, Some("a")), season_start(&list, Some("x")), season_start(&list, None)), (1, 0, 0, 0));
    }

    #[test]
    fn small_ones() {
        assert_eq!(infer_context(&item(K::AudioBook)), Some("music"));
        assert_eq!((played_key(&item(K::AudioBook), true), played_key(&item(K::Movie), true), played_key(&item(K::Movie), false)), ("Played", "Watched", "MarkPlayed"));
        let film = BaseItemDto { media_type: Some(MediaType::Video), ..item(K::Movie) };
        assert!(!any_playable(&[], Utc::now()) && any_playable(&[film], Utc::now()));
    }
}
