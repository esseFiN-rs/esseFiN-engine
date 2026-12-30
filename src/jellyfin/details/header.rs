//! What stands above the lists of the page (ITEM-014…ITEM-032, ITEM-050…ITEM-056).

use chrono::NaiveDate;
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, NameGuidPair, PersonKind, SeriesTimerInfoDto};
use media_rules::spoilers;
use url::Url;

use super::overview::Overview;
use super::rules;
use crate::jellyfin::items;
use crate::jellyfin::mediainfo::{self, Chip, Ctx, Options};
use crate::jellyfin::route::{DetailsTarget, Route, genre_route, music_genre_route, studio_route, tag_route};
use crate::text::format;

/// Where a text leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTo {
    Page(Route),
    /// Opens in the browser.
    Web(String),
}

/// A piece of text, perhaps with a link on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub text: String,
    pub to: Option<LinkTo>,
}

impl Link {
    fn plain(text: impl Into<String>) -> Self {
        Link { text: text.into(), to: None }
    }

    /// Without an id it leads nowhere.
    fn item(text: Option<&str>, id: Option<&String>, server: &Option<String>) -> Self {
        let to = id.map(|id| LinkTo::Page(Route::Details(DetailsTarget::item(id, server.clone()))));
        Link { text: text.unwrap_or_default().to_owned(), to }
    }
}

/// "Directors: A, B".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credit {
    /// Without a colon.
    pub label: String,
    pub links: Vec<Link>,
    /// So many are shown before "Show more"; 0: all.
    pub limit: usize,
}

/// The second line of a program: when, on which channel, and whether it is recorded (ITEM-032).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // Three of them on a page.
pub enum ProgramFact {
    Text(String),
    Channel(Link),
    Timer { cancelled: bool },
    SeriesTimer,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Header {
    /// The name, or the series of an episode or season.
    pub title: Vec<Link>,
    /// Season and episode, or artists and album: put " - " between them.
    pub subtitle: Vec<Vec<Link>>,
    /// In a narrow window the parts of the subtitle stand on lines of their own.
    pub stacked: bool,
    /// "" when it is the same as the name.
    pub original_title: String,
    pub tagline: String,
    pub overview: Overview,
    /// Title and description are covered: "Show" stands under them
    /// ([`Session::reveal`](crate::jellyfin::session::Session::reveal)).
    pub hidden: bool,
    pub info: Vec<Chip>,
    pub program: Vec<ProgramFact>,
    /// Who made it, studios, genres and tags; dates and place of a person.
    pub credits: Vec<Credit>,
    /// Pages elsewhere: IMDb and others.
    pub web: Vec<Link>,
    pub air_time: String,
}

/// Tags shown before "Show more".
const TAG_LIMIT: usize = 12;

/// `item` as the server gave it; `hidden`: its title is to be covered.
pub fn header(item: &BaseItemDto, timer: Option<&SeriesTimerInfoDto>, hidden: bool, c: &Ctx) -> Header {
    let covered = hidden.then(|| spoilers::cover(item, false, c.tr_args));
    let shown = covered.as_ref().unwrap_or(item);
    let (title, subtitle, stacked) = names(shown, c);
    let mut credits = credits(item, c);
    credits.extend(life(item, c));
    Header {
        title,
        subtitle,
        stacked,
        original_title: shown.original_title.clone().filter(|o| Some(o) != shown.name.as_ref()).unwrap_or_default(),
        tagline: shown.taglines.iter().flatten().next().cloned().unwrap_or_default(),
        overview: Overview::new(shown.overview.as_deref().unwrap_or_default()),
        hidden,
        info: if timer.is_none() { mediainfo::primary(item, Options::details(), c) } else { vec![] },
        program: timer.map_or_else(|| program(item, c), |t| series_timer(t, c)),
        credits,
        web: web(item),
        air_time: rules::series_air_time(item),
    }
}

/// Ten at most, then "… and 3 other artists.".
fn artists(list: &[NameGuidPair], server: &Option<String>, c: &Ctx) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    for a in list.iter().take(10) {
        if !links.is_empty() {
            links.push(Link::plain(" / "));
        }
        links.push(Link::item(a.name.as_deref(), a.id.as_ref(), server));
    }
    if list.len() > 10 {
        const HERE: &str = "\u{1}";
        let text = (c.tr_args)("AndOtherArtists", &[HERE, &(list.len() - 10).to_string()]);
        let (before, after) = text.split_once(HERE).unwrap_or(("", text.as_str()));
        links.insert(0, Link::plain(before));
        links.push(Link::plain(after));
        links.retain(|l| !l.text.is_empty());
    }
    links
}

/// Title, subtitle, and whether the subtitle may be stacked (ITEM-014, ITEM-015, ITEM-017).
fn names(item: &BaseItemDto, c: &Ctx) -> (Vec<Link>, Vec<Vec<Link>>, bool) {
    let kind = item.r#type.clone().unwrap_or(K::Unknown);
    let own = |id: &Option<String>, name: &Option<String>| vec![Link::item(name.as_deref(), id.as_ref(), &item.server_id)];
    let name = vec![Link::plain(items::display_name(item, true, false, &|n| (c.tr_args)("ValueSpecialEpisodeName", &[n])))];
    let of_series = item.is_series == Some(true);

    let by = match (item.album_artists.as_deref(), item.artist_items.as_deref()) {
        (Some(all), _) if !all.is_empty() => Some(all),
        (_, Some(all)) if kind == K::MusicVideo && !all.is_empty() => Some(all),
        _ => None,
    };
    let above = if by.is_some() {
        None
    } else if matches!(kind, K::Episode | K::Season) && item.series_name.is_some() {
        Some(own(&item.series_id, &item.series_name))
    } else if of_series || item.episode_title.is_some() {
        Some(vec![Link::plain(item.name.clone().unwrap_or_default())])
    } else {
        None
    };
    let below = if kind == K::Episode && item.parent_index_number.is_some() {
        Some(own(&item.season_id, &item.season_name))
    } else if of_series && let Some(n) = item.parent_index_number {
        Some(vec![Link::plain(item.season_name.clone().unwrap_or_else(|| format!("S{n}")))])
    } else if item.album.is_some() {
        let id = item.album_id.clone().filter(|_| matches!(kind, K::MusicVideo | K::Audio));
        Some(own(&id, &item.album))
    } else {
        None
    };
    match (by, above) {
        (Some(by), _) => (name, [Some(artists(by, &item.server_id, c)), below].into_iter().flatten().collect(), true),
        (None, Some(above)) => (above, below.into_iter().chain([name]).collect(), false),
        // An album without artists, a film: the name comes first.
        (None, None) => (name, below.into_iter().collect(), true),
    }
}

/// Who made it, studios, genres and tags (ITEM-052, ITEM-053).
fn credits(item: &BaseItemDto, c: &Ctx) -> Vec<Credit> {
    let server = &item.server_id;
    let credit = |one: &str, many: &str, links: Vec<Link>, limit| {
        // Some translations of the labels bring a colon along.
        let label = (c.tr)(if links.len() > 1 { many } else { one }).trim().trim_end_matches(':').trim_end().to_owned();
        (!links.is_empty()).then_some(Credit { label, links, limit })
    };
    let of = |kind: PersonKind| {
        let list = item.people.iter().flatten().filter(|p| p.r#type.as_ref() == Some(&kind));
        list.map(|p| Link::item(p.name.as_deref(), p.id.as_ref(), server)).collect::<Vec<_>>()
    };
    let list = |list: &Option<Vec<NameGuidPair>>, to: &dyn Fn(String) -> Route| {
        let one = |x: &NameGuidPair| Link { text: x.name.clone().unwrap_or_default(), to: x.id.clone().map(|id| LinkTo::Page(to(id))) };
        list.iter().flatten().map(one).collect::<Vec<_>>()
    };
    let context = rules::infer_context(item);
    let studios = if matches!(item.r#type, Some(K::BoxSet | K::Playlist)) { vec![] } else { list(&item.studios, &|id| studio_route(id, server.clone(), None)) };
    let genres = list(&item.genre_items, &|id| match context {
        Some("music") => music_genre_route(id, server.clone(), None),
        _ => genre_route(id, server.clone(), context, None),
    });
    let tags = item.tags.iter().flatten().filter(|_| item.r#type != Some(K::Program));
    let tags = tags.map(|t| Link { text: t.clone(), to: Some(LinkTo::Page(tag_route(t, server.clone(), None))) }).collect();
    [
        credit("Author", "Authors", of(PersonKind::Author), 0),
        credit("Creator", "Creators", of(PersonKind::Creator), 0),
        credit("Director", "Directors", of(PersonKind::Director), 0),
        credit("Writer", "Writers", of(PersonKind::Writer), 0),
        credit("Studio", "Studios", studios, 0),
        credit("Genre", "Genres", genres, 0),
        credit("Tags", "Tags", tags, TAG_LIMIT),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// When and where a person was born, and died (ITEM-056).
fn life(item: &BaseItemDto, c: &Ctx) -> Vec<Credit> {
    if item.r#type != Some(K::Person) {
        return vec![];
    }
    let zone = format::local_offset_now();
    let day = |s: &Option<String>| Some(format::parse_iso8601(s.as_deref()?, true, zone)?.with_timezone(&zone).date_naive());
    let (born, died) = (day(&item.premiere_date), day(&item.end_date));
    let credit = |label: &str, link| Credit { label: (c.tr)(label).trim().trim_end_matches(':').to_owned(), links: vec![link], limit: 0 };
    let with_age = |day: NaiveDate, age: Option<i32>| {
        let date = format::format_short_date(day, c.locale);
        Link::plain(age.map_or(date.clone(), |age| format!("{date} {}", (c.tr_args)("AgeValue", &[&age.to_string()]))))
    };
    let today = c.now.with_timezone(&zone).date_naive();
    let place = item.production_locations.iter().flatten().next().map(|place| {
        let map = Url::parse_with_params("https://www.openstreetmap.org/search", [("query", place)]).ok();
        Link { text: place.clone(), to: map.map(|url| LinkTo::Web(url.into())) }
    });
    [
        born.map(|b| credit("LabelBirthDate", with_age(b, died.is_none().then(|| rules::years_between(b, today))))),
        died.map(|d| credit("LabelDeathDate", with_age(d, born.map(|b| rules::years_between(b, d))))),
        place.map(|place| credit("LabelPlaceOfBirth", place)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Only what a browser opens: the addresses come from whoever wrote the metadata (ITEM-054).
fn web(item: &BaseItemDto) -> Vec<Link> {
    let one = |u: &jellyfin_api::models::ExternalUrl| {
        let url = Url::parse(u.url.as_deref()?).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
        Some(Link { text: u.name.clone().unwrap_or_default(), to: Some(LinkTo::Web(url.into())) })
    };
    item.external_urls.iter().flatten().filter_map(one).collect()
}

fn program(item: &BaseItemDto, c: &Ctx) -> Vec<ProgramFact> {
    if item.r#type != Some(K::Program) {
        return vec![];
    }
    let zone = format::local_offset_now();
    let mut out = Vec::new();
    if let Some(start) = item.start_date.as_deref().and_then(|s| format::parse_iso8601(s, true, zone)) {
        let times = [Some(start), item.end_date.as_deref().and_then(|s| format::parse_iso8601(s, true, zone))];
        let times: Vec<String> = times.into_iter().flatten().map(|t| format::display_time(t, c.locale)).collect();
        out.push(ProgramFact::Text(format!("{} {}", start.with_timezone(&zone).format("%a, %b %-d"), times.join(" - "))));
    }
    if let Some(number) = item.channel_number.as_deref().filter(|n| !n.is_empty()) {
        out.push(ProgramFact::Text(format!("CH {number}")));
    }
    if let Some(name) = item.channel_name.as_deref().filter(|n| !n.is_empty()) {
        out.push(ProgramFact::Channel(Link::item(Some(name), item.channel_id.as_ref(), &item.server_id)));
    }
    if item.timer_id.is_some() {
        out.push(ProgramFact::Timer { cancelled: item.status.as_deref() == Some("Cancelled") });
    } else if item.series_timer_id.is_some() {
        out.push(ProgramFact::SeriesTimer);
    }
    out
}

/// "Anytime", "All channels" (ITEM-020).
fn series_timer(t: &SeriesTimerInfoDto, c: &Ctx) -> Vec<ProgramFact> {
    let when = if t.record_any_time == Some(true) { Some((c.tr)("Anytime")) } else { t.start_date.as_deref().map(|s| format::display_time_iso(s, c.locale)) };
    let channel = t.channel_name.clone().filter(|n| !n.is_empty());
    let channel = if t.record_any_channel == Some(true) { (c.tr)("AllChannels") } else { channel.unwrap_or_else(|| (c.tr)("OneChannel")) };
    when.into_iter().chain([channel]).map(ProgramFact::Text).collect()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use jellyfin_api::models::{BaseItemPerson, ExternalUrl, UserItemDataDto};

    use super::*;

    fn tr(k: &str) -> String {
        k.into()
    }

    fn tr_args(k: &str, a: &[&str]) -> String {
        match k {
            "AndOtherArtists" => format!("{} and {} others", a[0], a[1]),
            _ => format!("{k}({})", a.join(",")),
        }
    }

    fn of(item: &BaseItemDto) -> Header {
        with(item, None, false)
    }

    fn with(item: &BaseItemDto, timer: Option<&SeriesTimerInfoDto>, hidden: bool) -> Header {
        let now = "2026-06-01T12:00:00Z".parse::<chrono::DateTime<Utc>>().unwrap();
        header(item, timer, hidden, &Ctx { tr: &tr, tr_args: &tr_args, locale: "en-US", now, guide_indicator: &|_| false })
    }

    fn some(s: &str) -> Option<String> {
        Some(s.into())
    }

    fn pair(name: &str) -> NameGuidPair {
        NameGuidPair { name: some(name), id: some(&name.to_lowercase()) }
    }

    /// "Show<s>": the text, and the id of the item it leads to.
    fn written(links: &[Link]) -> String {
        let one = |l: &Link| match &l.to {
            Some(LinkTo::Page(Route::Details(t))) => format!("{}<{:?}>", l.text, t.lookup).replace("Item(\"", "").replace("\")", ""),
            Some(other) => format!("{}<{other:?}>", l.text),
            None => l.text.clone(),
        };
        links.iter().map(one).collect()
    }

    fn lines(h: &Header) -> (String, Vec<String>) {
        (written(&h.title), h.subtitle.iter().map(|l| written(l)).collect())
    }

    fn episode() -> BaseItemDto {
        BaseItemDto {
            id: some("e"),
            r#type: Some(K::Episode),
            name: some("Pilot"),
            series_name: some("Show"),
            series_id: some("s"),
            season_name: some("Season 1"),
            season_id: some("se"),
            index_number: Some(1),
            parent_index_number: Some(1),
            overview: some("It begins."),
            ..Default::default()
        }
    }

    #[test]
    fn an_episode_stands_under_its_series() {
        let h = of(&episode());
        assert_eq!(lines(&h), ("Show<s>".into(), vec!["Season 1<se>".into(), "1. Pilot".into()]));
        assert!(!h.stacked && !h.hidden);
        let season = BaseItemDto { r#type: Some(K::Season), name: some("Season 1"), series_name: some("Show"), series_id: some("s"), ..Default::default() };
        assert_eq!(lines(&of(&season)), ("Show<s>".into(), vec!["Season 1".into()]));
    }

    #[test]
    fn a_hidden_episode_says_only_its_number() {
        let h = with(&episode(), None, true);
        assert!(h.hidden && !lines(&h).1.concat().contains("Pilot") && !h.overview.plain.contains("begins"), "{h:?}");
    }

    #[test]
    fn music_stands_over_its_artists() {
        let song = BaseItemDto { r#type: Some(K::Audio), name: some("Song"), album: some("Album"), album_id: some("al"), album_artists: Some(vec![pair("A"), pair("B")]), ..Default::default() };
        let h = of(&song);
        assert_eq!(lines(&h), ("Song".into(), vec!["A<a> / B<b>".into(), "Album<al>".into()]));
        assert!(h.stacked);
        let album = BaseItemDto { r#type: Some(K::MusicAlbum), name: some("Album"), album_artists: Some((0..12).map(|i| pair(&format!("N{i}"))).collect()), ..Default::default() };
        let artists = lines(&of(&album)).1.remove(0);
        assert!(artists.starts_with("N0<n0> / N1<n1>") && artists.ends_with("N9<n9> and 2 others"), "{artists}");
    }

    #[test]
    fn a_film_has_its_name_only() {
        let film = BaseItemDto { r#type: Some(K::Movie), name: some("Harbor"), original_title: some("Hafen"), taglines: Some(vec!["Ships.".into()]), album_artists: Some(vec![]), ..Default::default() };
        let h = of(&film);
        assert_eq!((lines(&h), h.original_title.as_str(), h.tagline.as_str()), (("Harbor".into(), vec![]), "Hafen", "Ships."));
        assert_eq!(of(&BaseItemDto { original_title: some("Harbor"), ..film }).original_title, "");
    }

    #[test]
    fn a_program_stands_under_its_show() {
        let p = BaseItemDto {
            r#type: Some(K::Program),
            name: some("Show"),
            episode_title: some("Pilot"),
            is_series: Some(true),
            parent_index_number: Some(2),
            start_date: some("2026-01-05T10:00:00Z"),
            end_date: some("2026-01-05T11:00:00Z"),
            channel_id: some("c"),
            channel_name: some("One"),
            channel_number: some("7"),
            timer_id: some("t"),
            tags: Some(vec!["x".into()]),
            ..Default::default()
        };
        let h = of(&p);
        assert_eq!(lines(&h).0, "Show");
        assert_eq!(lines(&h).1[0], "S2");
        let ProgramFact::Text(when) = &h.program[0] else { panic!("no time") };
        assert!(when.contains(", Jan 5 ") && when.contains(" - "), "{when}");
        assert_eq!(h.program[1], ProgramFact::Text("CH 7".into()));
        assert!(matches!(&h.program[2], ProgramFact::Channel(l) if written(std::slice::from_ref(l)) == "One<c>"));
        assert_eq!(h.program[3], ProgramFact::Timer { cancelled: false });
        assert!(h.credits.is_empty(), "no tags");
    }

    #[test]
    fn who_made_it_and_where_it_leads() {
        let person = |name: &str, kind| BaseItemPerson { name: some(name), id: some(name), r#type: Some(kind), ..Default::default() };
        let film = BaseItemDto {
            r#type: Some(K::Movie),
            people: Some(vec![person("w1", PersonKind::Writer), person("d", PersonKind::Director), person("w2", PersonKind::Writer), person("a", PersonKind::Actor)]),
            studios: Some(vec![pair("Big")]),
            genre_items: Some(vec![pair("Drama")]),
            tags: Some(vec!["sea & sky".into()]),
            external_urls: Some(vec![
                ExternalUrl { name: some("IMDb"), url: some("https://example.org/1") },
                ExternalUrl { name: some("Bad"), url: some("javascript:alert(1)") },
                ExternalUrl { name: some("Worse"), url: some("not an address") },
            ]),
            ..Default::default()
        };
        let h = of(&film);
        assert_eq!(h.credits.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Director", "Writers", "Studio", "Genre", "Tags"]);
        assert_eq!(written(&h.credits[1].links), "w1<w1>w2<w2>");
        let Some(LinkTo::Page(Route::List(q))) = &h.credits[3].links[0].to else { panic!("no list") };
        assert_eq!(q.genre_id.as_deref(), Some("drama"));
        assert_eq!((h.credits[4].limit, h.credits[0].limit), (12, 0));
        assert_eq!(h.web, [Link { text: "IMDb".into(), to: Some(LinkTo::Web("https://example.org/1".into())) }]);
        let playlist = BaseItemDto { r#type: Some(K::Playlist), ..film };
        assert!(of(&playlist).credits.iter().all(|c| c.label != "Studio"));
    }

    #[test]
    fn a_life() {
        let p = BaseItemDto { r#type: Some(K::Person), premiere_date: some("1950-06-15T12:00:00Z"), production_locations: Some(vec!["New York (city)".into()]), ..Default::default() };
        let h = of(&p);
        assert_eq!(h.credits.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["LabelBirthDate", "LabelPlaceOfBirth"]);
        assert!(h.credits[0].links[0].text.ends_with("AgeValue(75)"), "{h:?}");
        assert_eq!(h.credits[1].links[0].to, Some(LinkTo::Web("https://www.openstreetmap.org/search?query=New+York+%28city%29".into())));
        let h = of(&BaseItemDto { end_date: some("2000-06-15T12:00:00Z"), ..p });
        assert!(!h.credits[0].links[0].text.contains("Age") && h.credits[1].links[0].text.ends_with("AgeValue(50)"), "{h:?}");
    }

    #[test]
    fn a_planned_series_says_when_and_where() {
        let t = SeriesTimerInfoDto { record_any_time: Some(true), channel_name: some("One"), ..Default::default() };
        let item = BaseItemDto { name: some("Show"), user_data: Some(UserItemDataDto::default()), ..Default::default() };
        let h = with(&item, Some(&t), false);
        assert_eq!((h.program, h.info), (vec![ProgramFact::Text("Anytime".into()), ProgramFact::Text("One".into())], vec![]));
    }
}
