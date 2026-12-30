//! What is known about what plays, as far as friends may know it.
//!
//! [`Facts`] has no field for a server, a user, a path, a token or an id: no text can ask for one.

use jellyfin_api::models::{BaseItemDto, BaseItemKind, ExtraType, MediaType};
use serde::{Deserialize, Serialize};

use super::address::{About, PublicAddress};
use super::pattern::{Word, clean};
use crate::spoilers::{Tr, unwatched_episode};

/// What a card can be about. Each has a switch and texts of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    Film,
    Episode,
    Music,
    LiveTv,
    Other,
    Browsing,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Film, Kind::Episode, Kind::Music, Kind::LiveTv, Kind::Other, Kind::Browsing];

    /// The words that can say something here.
    pub fn words(self) -> &'static [Word] {
        use Word::*;
        match self {
            Kind::Film => &[Title, Year, Progress, Group],
            Kind::Episode => &[Series, Number, Season, Episode, Title, Year, Progress, Group],
            Kind::Music => &[Title, Artist, Album, Year, Progress, Group],
            Kind::LiveTv => &[Title, Channel, Group],
            Kind::Other => &[Title, Artist, Year, Progress, Group],
            Kind::Browsing => &[],
        }
    }

    /// The text when nothing else is left to say.
    pub fn neutral(self) -> &'static str {
        match self {
            Kind::Film => "DiscordOnFilm",
            Kind::Episode => "DiscordOnEpisode",
            Kind::Music => "DiscordOnMusic",
            Kind::LiveTv => "DiscordOnLiveTv",
            Kind::Other => "DiscordOnVideo",
            Kind::Browsing => "DiscordOnBrowsing",
        }
    }
}

/// How much friends see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Everything,
    /// The film, series, song or programme.
    TitleOnly,
    /// Only that something is playing.
    Playing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub kind: Kind,
    pub title: String,
    pub series: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    /// Two episodes in one file.
    pub episode_end: Option<i32>,
    pub year: Option<i32>,
    pub artist: String,
    pub album: String,
    pub channel: String,
    /// Percent.
    pub progress: Option<u8>,
    /// How many others watch along.
    pub others: Option<u32>,
    pub trailer: bool,
    /// A song or a radio station: "Listening to" instead of "Watching".
    pub listening: bool,
    pub poster: Option<PublicAddress>,
    pub page: Option<(About, PublicAddress)>,
    pub paused: bool,
    /// Seconds.
    pub position: f64,
    pub length: Option<f64>,
    pub rate: f64,
    /// Beginning and end of a TV programme, in milliseconds since 1970.
    pub programme: Option<(u64, u64)>,
}

impl Facts {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            title: String::new(),
            series: String::new(),
            season: None,
            episode: None,
            episode_end: None,
            year: None,
            artist: String::new(),
            album: String::new(),
            channel: String::new(),
            progress: None,
            others: None,
            trailer: false,
            listening: kind == Kind::Music,
            poster: None,
            page: None,
            paused: false,
            position: 0.0,
            length: None,
            rate: 1.0,
            programme: None,
        }
    }

    /// What this item says about itself. `programme`: what the channel shows now. None: a kind that
    /// is never shown.
    pub fn of_item(item: &BaseItemDto, programme: Option<&BaseItemDto>, hide_spoilers: bool) -> Option<Self> {
        use BaseItemKind as K;
        if matches!(item.extra_type, Some(ExtraType::ThemeSong | ExtraType::ThemeVideo)) {
            return None;
        }
        let text = |t: &Option<String>| clean(t.as_deref().unwrap_or_default());
        // A trailer from the web has no id, only an address.
        let from_web = item.id.is_none() && item.path.as_deref().is_some_and(|p| p.starts_with("https://"));
        if item.id.is_none() && !from_web {
            return Some(Facts::new(Kind::Other));
        }
        let trailer = item.r#type == Some(K::Trailer) || item.extra_type == Some(ExtraType::Trailer) || from_web;
        let mut f = Facts::new(match &item.r#type {
            _ if trailer => Kind::Other,
            Some(K::Movie) => Kind::Film,
            Some(K::Episode) => Kind::Episode,
            Some(K::Audio | K::AudioBook) => Kind::Music,
            Some(K::TvChannel | K::LiveTvChannel | K::Program | K::LiveTvProgram | K::TvProgram) => Kind::LiveTv,
            Some(K::Book | K::Photo) => return None,
            _ if item.media_type == Some(MediaType::Audio) => Kind::Music,
            _ => Kind::Other,
        });
        f.trailer = trailer;
        f.year = item.production_year;
        if f.kind == Kind::LiveTv {
            let is_channel = matches!(item.r#type, Some(K::TvChannel | K::LiveTvChannel));
            f.channel = text(if is_channel { &item.name } else { &item.channel_name });
            f.listening = item.media_type == Some(MediaType::Audio);
            f.year = None;
            let now = programme.or(if is_channel { item.current_program.as_deref() } else { Some(item) });
            f.title = now.map(|p| text(&p.name)).unwrap_or_default();
            return Some(f);
        }
        f.title = text(&item.name);
        let known = item.provider_ids.as_ref().is_some_and(|p| p.values().any(|v| !v.trim().is_empty()));
        // (A film may well have the name of its file; a video nobody knows has nothing but that.)
        let is_file = |t: &str, known: bool| looks_like_file(t) || !known && names_its_file(t, item);
        let (artists, album) = (item.artists.as_deref().unwrap_or_default(), text(&item.album));
        match f.kind {
            Kind::Episode => {
                f.series = text(&item.series_name);
                (f.season, f.episode, f.episode_end) = (item.parent_index_number, item.index_number, item.index_number_end);
                if is_file(&f.title, known) || hide_spoilers && unwatched_episode(item) {
                    f.title.clear();
                }
                if f.series.is_empty() || looks_like_file(&f.series) {
                    return Some(Facts { year: None, ..Facts::new(Kind::Other) });
                }
            }
            Kind::Music => {
                f.artist = if artists.is_empty() { text(&item.album_artist) } else { clean(&artists.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ")) };
                if is_file(&f.title, known || !f.artist.is_empty() || !album.is_empty()) {
                    f.title.clear();
                }
                f.album = album;
            }
            _ => {
                f.artist = clean(&artists.join(", "));
                let nameless = item.r#type == Some(K::Video) && !known && !trailer;
                if nameless || is_file(&f.title, known || trailer) {
                    return Some(Facts::new(Kind::Other));
                }
            }
        }
        Some(f)
    }

    /// What is left for this level. Everything that is made later is made of this.
    pub fn at(&self, level: Level) -> Self {
        let bare = Facts {
            trailer: self.trailer && level == Level::TitleOnly,
            listening: self.listening,
            paused: self.paused,
            ..Facts::new(self.kind)
        };
        match level {
            Level::Everything => self.clone(),
            Level::TitleOnly => Facts {
                title: if self.kind == Kind::Episode { String::new() } else { self.title.clone() },
                series: self.series.clone(),
                progress: self.progress,
                position: self.position,
                length: self.length,
                rate: self.rate,
                programme: self.programme,
                ..bare
            },
            // No time either: a length to the second gives a film away.
            Level::Playing => bare,
        }
    }

    pub fn word(&self, word: Word, tr: Tr) -> String {
        let number = |n: Option<i32>| n.map(|n| n.to_string()).unwrap_or_default();
        match word {
            Word::Title => self.title.clone(),
            Word::Series => self.series.clone(),
            Word::Season => number(self.season),
            Word::Episode => self.episodes(),
            Word::Number => match (self.season, self.episodes()) {
                (_, e) if e.is_empty() => String::new(),
                (None, e) => format!("E{e}"),
                (Some(0), e) => tr("DiscordOnSpecial", &[&e]),
                (Some(s), e) => format!("S{s} E{e}"),
            },
            Word::Year => number(self.year),
            Word::Artist => self.artist.clone(),
            Word::Album => self.album.clone(),
            Word::Channel => self.channel.clone(),
            Word::Progress => self.progress.map(|p| format!("{p}%")).unwrap_or_default(),
            Word::Group => match self.others {
                None | Some(0) => String::new(),
                Some(1) => tr("DiscordOnGroupOne", &[]),
                Some(n) => tr("DiscordOnGroup", &[&n.to_string()]),
            },
        }
    }

    fn episodes(&self) -> String {
        match (self.episode, self.episode_end) {
            (Some(a), Some(b)) if b > a => format!("{a}-{b}"),
            (Some(a), _) => a.to_string(),
            _ => String::new(),
        }
    }

    /// For the preview, and for "Try it": with a public poster and page like everything that is
    /// identified, so that each choice can be seen on it.
    pub fn example(kind: Kind) -> Self {
        let f = Facts::new(kind);
        let time = |m: f64, s: f64| m * 60.0 + s;
        let known = |f: Facts, about, provider: &str, id: &str, poster| Facts {
            poster: PublicAddress::poster(poster),
            page: PublicAddress::page(about, &[(provider.to_owned(), id.to_owned())].into()).map(|p| (about, p)),
            ..f
        };
        match kind {
            Kind::Film => {
                let f = Facts { title: "Dune: Part Two".into(), year: Some(2024), progress: Some(24), position: time(41.0, 7.0), length: Some(time(166.0, 12.0)), ..f };
                known(f, About::Film, "Tmdb", "693134", "https://image.tmdb.org/t/p/w500/6izwz7rsy95ARzTR3poZ8H6c5pp.jpg")
            }
            Kind::Episode => {
                let f = Facts {
                    title: "Chikhai Bardo".into(),
                    series: "Severance".into(),
                    season: Some(2),
                    episode: Some(7),
                    year: Some(2025),
                    progress: Some(25),
                    position: time(12.0, 30.0),
                    length: Some(time(49.0, 51.0)),
                    ..f
                };
                known(f, About::Show, "Tmdb", "95396", "https://image.tmdb.org/t/p/w500/pPHpeI2X1qEd1CS1SeyrdhZ4qnT.jpg")
            }
            Kind::Music => {
                let f = Facts {
                    title: "Blue in Green".into(),
                    artist: "Miles Davis".into(),
                    album: "Kind of Blue".into(),
                    year: Some(1959),
                    progress: Some(21),
                    position: time(1.0, 12.0),
                    length: Some(time(5.0, 37.0)),
                    ..f
                };
                let cover = "https://coverartarchive.org/release-group/8e8a594f-2175-38c7-a871-abb68ec363e7/front-500";
                known(f, About::Album, "MusicBrainzReleaseGroup", "8e8a594f-2175-38c7-a871-abb68ec363e7", cover)
            }
            Kind::LiveTv => Facts { title: "Evening News".into(), channel: "BBC One".into(), position: time(18.0, 4.0), length: Some(time(30.0, 0.0)), ..f },
            Kind::Other => Facts { title: "Dune: Part Two".into(), trailer: true, progress: Some(31), position: time(0.0, 48.0), length: Some(time(2.0, 31.0)), ..f },
            Kind::Browsing => f,
        }
    }
}

const ENDINGS: [&str; 24] = [
    "mkv", "mp4", "avi", "m4v", "mov", "wmv", "ts", "m2ts", "mts", "webm", "flv", "mpg", "mpeg", "vob", "iso", "3gp", "ogv", "mp3", "flac", "m4a", "ogg", "opus", "wav", "aac",
];
const MARKS: [&str; 24] = [
    "480p", "576p", "720p", "1080p", "1080i", "1440p", "2160p", "4320p", "x264", "x265", "h264", "h265", "hevc", "xvid", "divx", "bluray", "bdrip", "brrip", "webrip", "webdl",
    "dvdrip", "hdrip", "hdtv", "remux",
];

/// "Dune.Part.Two.2024.1080p.mkv" and its like.
pub fn looks_like_file(title: &str) -> bool {
    let t = title.to_lowercase();
    if t.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && ENDINGS.contains(&end)) {
        return true;
    }
    let words = |s: &str| s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    if words(&t).iter().any(|w| MARKS.contains(&w.as_str())) || ["h.264", "h.265", "web-dl", "blu-ray"].iter().any(|m| t.contains(m)) {
        return true;
    }
    // Dots or lines for spaces; "S.W.A.T." and "M*A*S*H" are names.
    let pieces: Vec<&str> = t.split(['.', '_']).filter(|p| !p.is_empty()).collect();
    !t.contains(char::is_whitespace) && pieces.len() >= 3 && pieces.iter().filter(|p| p.chars().count() >= 2).count() >= 2
}

/// The title is nothing but the name of the file.
fn names_its_file(title: &str, item: &BaseItemDto) -> bool {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let title = plain(title);
    let sources = item.media_sources.iter().flatten().flat_map(|s| [s.path.as_deref(), s.name.as_deref()]);
    sources.chain([item.path.as_deref()]).flatten().any(|p| {
        let file = p.rsplit(['/', '\\']).next().unwrap_or(p);
        let stem = file.rsplit_once('.').filter(|(_, e)| ENDINGS.contains(&e.to_lowercase().as_str())).map_or(file, |(s, _)| s);
        plain(stem) == title
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::{MediaSourceInfo, UserItemDataDto};

    pub fn tr(key: &str, a: &[&str]) -> String {
        match key {
            "DiscordOnSpecial" => format!("Special {}", a[0]),
            "DiscordOnGroup" => format!("with {} others", a[0]),
            "DiscordOnGroupOne" => "with 1 other".into(),
            k => k.into(),
        }
    }

    fn item(kind: BaseItemKind, name: &str) -> BaseItemDto {
        BaseItemDto { id: Some("i".into()), r#type: Some(kind), name: Some(name.into()), ..Default::default() }
    }

    fn with_ids(i: BaseItemDto) -> BaseItemDto {
        BaseItemDto { provider_ids: Some([("Tmdb".to_owned(), "1".to_owned())].into()), ..i }
    }

    fn with_file(i: BaseItemDto, path: &str) -> BaseItemDto {
        BaseItemDto { media_sources: Some(vec![MediaSourceInfo { path: Some(path.into()), ..Default::default() }]), ..i }
    }

    #[test]
    fn the_number_of_an_episode() {
        let n = |season, episode, episode_end| Facts { season, episode, episode_end, ..Facts::new(Kind::Episode) }.word(Word::Number, &tr);
        assert_eq!(n(Some(2), Some(7), None), "S2 E7");
        assert_eq!(n(None, Some(7), None), "E7");
        assert_eq!(n(Some(0), Some(3), None), "Special 3");
        assert_eq!(n(Some(2), Some(7), Some(8)), "S2 E7-8");
        assert_eq!(n(Some(2), Some(7), Some(7)), "S2 E7");
        assert_eq!(n(Some(2), None, None), "");
    }

    #[test]
    fn how_many_watch_along() {
        let g = |others| Facts { others, ..Facts::new(Kind::Film) }.word(Word::Group, &tr);
        assert_eq!([g(None), g(Some(0)), g(Some(1)), g(Some(2))], ["", "", "with 1 other", "with 2 others"]);
    }

    #[test]
    fn titles_that_are_file_names() {
        for t in ["Dune.Part.Two.2024", "holiday.mp4", "Dune 1080p", "Dune x265 10bit", "IMG_20240101_123456", "Show - S01E02 - WEB-DL", "a.b.c.mkv", "Dune [BluRay]"] {
            assert!(looks_like_file(t), "{t}");
        }
        for t in ["Dune: Part Two", "S.W.A.T.", "R.I.P.D.", "Mr. Robot", "9", "E.T. the Extra-Terrestrial", "Vol. 2", "...And Justice for All", "语", "", "Monsters, Inc.", "2001"] {
            assert!(!looks_like_file(t), "{t}");
        }
    }

    #[test]
    fn a_film_may_be_called_like_its_file() {
        let f = |i: &BaseItemDto| Facts::of_item(i, None, false).unwrap();
        let heat = with_file(item(BaseItemKind::Movie, "Heat"), "/media/Heat.mkv");
        assert_eq!(f(&heat), Facts::new(Kind::Other), "nobody has said that this is a film");
        assert_eq!((f(&with_ids(heat.clone())).kind, f(&with_ids(heat)).title.as_str()), (Kind::Film, "Heat"));
        let named = with_ids(item(BaseItemKind::Movie, "Heat.1995.1080p"));
        assert_eq!(f(&named), Facts::new(Kind::Other), "found by its id, and still called like a file");
        assert_eq!(f(&with_file(item(BaseItemKind::Movie, "Our own film"), "D:\\x\\film.mkv")).title, "Our own film");
    }

    #[test]
    fn home_videos_have_no_title() {
        let f = |i: &BaseItemDto| Facts::of_item(i, None, false).unwrap();
        assert_eq!(f(&item(BaseItemKind::Video, "Mia's birthday")), Facts::new(Kind::Other));
        assert_eq!(f(&with_ids(item(BaseItemKind::Video, "A lecture"))).title, "A lecture");
        let clip = BaseItemDto { artists: Some(vec!["a-ha".into()]), ..item(BaseItemKind::MusicVideo, "Take on Me") };
        assert_eq!((f(&clip).title.as_str(), f(&clip).artist.as_str(), f(&clip).kind), ("Take on Me", "a-ha", Kind::Other));
        let trailer = f(&item(BaseItemKind::Trailer, "Dune: Part Two"));
        assert_eq!((trailer.title.as_str(), trailer.trailer), ("Dune: Part Two", true));
        // One from YouTube has no id.
        assert_eq!(f(&BaseItemDto { id: None, path: Some("D:\\private\\x.mkv".into()), ..item(BaseItemKind::Movie, "x") }), Facts::new(Kind::Other));
        assert!(f(&BaseItemDto { id: None, r#type: None, path: Some("https://www.youtube.com/watch?v=x".into()), ..item(BaseItemKind::Video, "Trailer 2") }).trailer);
    }

    #[test]
    fn an_episode() {
        let e = BaseItemDto { series_name: Some("Severance".into()), parent_index_number: Some(2), index_number: Some(7), ..item(BaseItemKind::Episode, "Chikhai Bardo") };
        let f = |i: &BaseItemDto, hide| Facts::of_item(i, None, hide).unwrap();
        assert_eq!((f(&e, false).title.as_str(), f(&e, false).series.as_str()), ("Chikhai Bardo", "Severance"));
        assert_eq!((f(&e, true).title.as_str(), f(&e, true).word(Word::Number, &tr).as_str()), ("", "S2 E7"), "a spoiler");
        let seen = BaseItemDto { user_data: Some(UserItemDataDto { played: Some(true), ..Default::default() }), ..e.clone() };
        assert_eq!(f(&seen, true).title, "Chikhai Bardo");
        let file = with_file(BaseItemDto { name: Some("Severance S02E07".into()), ..e.clone() }, "/tv/Severance.S02E07.mkv");
        assert_eq!((f(&file, false).title.as_str(), f(&file, false).series.as_str()), ("", "Severance"));
        assert_eq!(f(&BaseItemDto { series_name: None, ..e.clone() }, false), Facts::new(Kind::Other));
        assert_eq!(f(&BaseItemDto { series_name: Some("Severance.2022.1080p".into()), ..e }, false), Facts::new(Kind::Other));
    }

    #[test]
    fn songs_and_programmes() {
        let song = with_file(
            BaseItemDto { artists: Some(vec!["Miles Davis".into(), "Bill Evans".into()]), album: Some("Kind of Blue".into()), ..item(BaseItemKind::Audio, "Blue in Green") },
            "/m/Blue in Green.flac",
        );
        let f = Facts::of_item(&song, None, true).unwrap();
        assert_eq!((f.title.as_str(), f.artist.as_str(), f.album.as_str(), f.listening), ("Blue in Green", "Miles Davis, Bill Evans", "Kind of Blue", true));
        let memo = with_file(item(BaseItemKind::Audio, "Memo 12"), "/m/Memo 12.m4a");
        assert_eq!(Facts::of_item(&memo, None, true).unwrap().title, "");
        let channel = item(BaseItemKind::TvChannel, "BBC One");
        let f = Facts::of_item(&channel, Some(&item(BaseItemKind::Program, "Evening News")), true).unwrap();
        assert_eq!((f.title.as_str(), f.channel.as_str(), f.kind), ("Evening News", "BBC One", Kind::LiveTv));
        assert_eq!(Facts::of_item(&channel, None, true).unwrap().title, "");
    }

    #[test]
    fn the_examples_have_everything_that_can_be_chosen() {
        for k in [Kind::Film, Kind::Episode, Kind::Music] {
            let f = Facts::example(k);
            assert!(f.poster.is_some() && f.page.is_some(), "{k:?}");
            for w in k.words().iter().filter(|w| **w != Word::Group) {
                assert_ne!(f.word(*w, &tr), "", "{k:?} {w:?}");
            }
        }
    }

    #[test]
    fn what_is_never_shown() {
        for k in [BaseItemKind::Book, BaseItemKind::Photo] {
            assert_eq!(Facts::of_item(&item(k, "x"), None, false), None);
        }
        for e in [ExtraType::ThemeSong, ExtraType::ThemeVideo] {
            assert_eq!(Facts::of_item(&BaseItemDto { extra_type: Some(e), ..item(BaseItemKind::Audio, "x") }, None, false), None);
        }
    }
}
