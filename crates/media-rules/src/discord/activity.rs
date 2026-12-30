//! The card itself: texts, times, picture and buttons as they go to Discord.

use serde_json::{Map, Value, json};

use super::address::{About, BUTTON_MOST, PublicAddress, own_picture};
use super::facts::{Facts, Kind, Level};
use super::pattern::{LINE_MOST, Pattern, Word, clean, cut, cut_bytes, units};
use super::settings::{Line, Link, Look, Member, Person, Picture, Time, plain_id};
use crate::spoilers::Tr;

/// The text of a button.
pub const BUTTON_TEXT_MOST: usize = 32;
/// Times that differ by less are the same: a stall, a rounding, a small jump.
const SAME_TIME_MS: u64 = 3000;

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub text: String,
    pub address: PublicAddress,
}

/// Exactly what is sent. The preview is drawn from it, too.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub listening: bool,
    /// Asked for; Discord may keep the application's name.
    pub name: Option<String>,
    pub first: String,
    pub first_link: Option<PublicAddress>,
    pub second: Option<String>,
    /// Milliseconds since 1970.
    pub start: Option<u64>,
    pub end: Option<u64>,
    /// An address, or the name of a picture of the application. None: the application's icon.
    pub picture: Option<String>,
    pub picture_text: Option<String>,
    pub buttons: Vec<Button>,
    pub member: Member,
    /// Not sent: a pause is told sooner than other changes.
    pub paused: bool,
}

/// Why nothing is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silent {
    /// Nothing plays, or nothing that is ever shown.
    Nothing,
    Off,
    NoId,
    Hidden,
    KindOff,
    LeftOut,
    /// Some library is left out, and it is not known in which one this is.
    UnknownLibrary,
    Paused,
    /// Something of the user's own would have been in it.
    Private,
}

/// What plays, with what decides about it and is never sent.
#[derive(Clone, Debug)]
pub struct Playing {
    pub facts: Facts,
    /// The item, its series, album and artists.
    pub ids: Vec<String>,
    /// The libraries it is in. None: not known (yet).
    pub libraries: Option<Vec<String>>,
    pub paused_secs: u64,
}

/// What must not be in a message, whatever way it came there.
#[derive(Clone, Default)]
pub struct Private {
    /// Tokens, server addresses.
    pub hosts: Vec<String>,
    pub tokens: Vec<String>,
    /// Of the item, its series and library, the server and the user.
    pub ids: Vec<String>,
}

impl Private {
    fn is_in(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        let plain = plain_id(&text);
        self.tokens.iter().any(|t| t.len() >= 6 && text.contains(&t.to_lowercase()))
            || self.ids.iter().map(|i| plain_id(i)).any(|i| i.len() >= 16 && plain.contains(&i))
            || self.hosts.iter().map(|h| h.trim_end_matches('.').to_lowercase()).filter(|h| !h.is_empty()).any(|h| {
                // "nas" is part of many words; as an address it stands behind // or before a port.
                if h.contains(['.', ':']) { text.contains(&h) } else { text.contains(&format!("//{h}")) || text.contains(&format!("{h}:")) && text.contains(|c: char| c.is_ascii_digit()) }
            })
    }
}

/// The card for what plays, or why there is none.
pub fn decide(person: &Person, playing: Option<&Playing>, private: &Private, tr: Tr, now_ms: u64) -> Result<Activity, Silent> {
    if !person.on {
        return Err(Silent::Off);
    }
    if person.id.is_empty() {
        return Err(Silent::NoId);
    }
    if person.hidden {
        return Err(Silent::Hidden);
    }
    let playing = playing.ok_or(Silent::Nothing)?;
    if !person.look.shows(playing.facts.kind) {
        return Err(Silent::KindOff);
    }
    if playing.facts.kind != Kind::Browsing {
        let left = &person.left_out;
        if playing.ids.iter().any(|i| left.has(i)) {
            return Err(Silent::LeftOut);
        }
        if !left.libraries.is_empty() {
            let of = playing.libraries.as_ref().filter(|l| !l.is_empty()).ok_or(Silent::UnknownLibrary)?;
            if of.iter().any(|l| left.has(l)) {
                return Err(Silent::LeftOut);
            }
        }
    }
    if playing.facts.paused && person.look.paused.limit().is_some_and(|l| playing.paused_secs >= l) {
        return Err(Silent::Paused);
    }
    let a = build(&playing.facts, &person.look, &private.hosts, tr, now_ms);
    if a.has(private) { Err(Silent::Private) } else { Ok(a) }
}

/// The card for these facts. `own`: the hosts of the saved servers.
pub fn build(facts: &Facts, look: &Look, own: &[String], tr: Tr, now_ms: u64) -> Activity {
    let mut f = facts.at(look.level);
    if !look.group {
        f.others = None;
    }
    let kind = f.kind;
    let value = |w: Word| f.word(w, tr);
    let line = |l: Line, most: usize| {
        // (At the last level even one's own words would say what it is.)
        if look.level == Level::Playing { String::new() } else { Pattern::new(look.text(kind, l)).render(&value, most) }
    };
    let paused = if f.paused { format!("{} · ", tr("DiscordOnPaused", &[])) } else { String::new() };
    let mut first = line(Line::First, LINE_MOST);
    let mut second = line(Line::Second, LINE_MOST - units(&paused));
    if second.is_empty() && f.trailer && look.is_original(kind, Line::Second) {
        second = tr("DiscordOnTrailer", &[]);
    }
    if first.is_empty() {
        first = std::mem::take(&mut second);
    }
    if first.is_empty() {
        first = tr(kind.neutral(), &[]);
    }
    let first = long_enough(first, f.year);
    let second = match (second.is_empty(), f.paused) {
        (true, false) => None,
        (true, true) => Some(tr("DiscordOnPaused", &[])),
        (false, true) => Some(format!("{paused}{second}")),
        (false, false) => Some(long_enough(second, None)),
    };
    let (start, end) = times(&f, look.time, now_ms);
    let picture = match look.picture {
        Picture::Poster => f.poster.as_ref().map(|p| p.as_str().to_owned()),
        Picture::Own => own_picture(&look.own_picture, own).ok(),
        Picture::Icon => None,
    };
    let picture_text = Some(line(Line::Picture, LINE_MOST)).filter(|t| !t.is_empty() && picture.is_some()).map(|t| long_enough(t, None));
    let mut buttons = Vec::new();
    if let (Link::Button, Some((about, address))) = (look.link, &f.page) {
        let text = match about {
            About::Film => "DiscordButtonFilm",
            About::Show => "DiscordButtonShow",
            About::Album => "DiscordButtonAlbum",
        };
        buttons.push(Button { text: cut(&tr(text, &[]), BUTTON_TEXT_MOST), address: address.clone() });
    }
    for b in &look.buttons {
        let text = cut(&clean(&b.text), BUTTON_TEXT_MOST);
        if let (false, Ok(address)) = (text.is_empty(), PublicAddress::typed(&b.address, own, BUTTON_MOST)) {
            buttons.push(Button { text, address });
        }
    }
    buttons.truncate(2);
    let name = Pattern::new(&look.name).render(&value, LINE_MOST);
    Activity {
        listening: f.listening,
        name: Some(name).filter(|n| !n.is_empty()).map(|n| long_enough(n, None)),
        first,
        first_link: f.page.as_ref().filter(|_| look.link == Link::Title).map(|(_, a)| a.clone()),
        member: match look.member {
            // ("Watching Choosing something to watch".)
            Member::Title if f.kind == Kind::Browsing => Member::Name,
            Member::Second if second.is_none() => Member::Title,
            m => m,
        },
        second,
        start,
        end,
        picture,
        picture_text,
        buttons,
        paused: f.paused,
    }
}

/// Discord takes no line of one letter.
fn long_enough(text: String, year: Option<i32>) -> String {
    match year {
        _ if units(&text) >= 2 => text,
        Some(y) => format!("{text} ({y})"),
        None => format!("“{text}”"),
    }
}

/// Beginning and end in real time: at 1.5x a film ends sooner.
fn times(f: &Facts, time: Time, now_ms: u64) -> (Option<u64>, Option<u64>) {
    if f.paused || f.kind == Kind::Browsing || time == Time::None {
        return (None, None);
    }
    let rate = if f.rate.is_finite() && f.rate > 0.01 { f.rate } else { 1.0 };
    let ms = |secs: f64| (secs.max(0.0) / rate * 1000.0) as u64;
    // Gone without a length: the last level has none, and says nothing about time at all.
    match (time, f.programme, f.length) {
        (Time::Bar, Some((from, to)), _) if from < to => (Some(from), Some(to)),
        (Time::Bar, _, Some(length)) if length > 0.0 => {
            let start = now_ms.saturating_sub(ms(f.position));
            (Some(start), Some(start + ms(length).max(1)))
        }
        _ if f.position > 0.0 || f.length.is_some() => (Some(now_ms.saturating_sub(ms(f.position))), None),
        _ => (None, None),
    }
}

impl Activity {
    /// The same card, as far as anybody would notice.
    pub fn same(&self, other: &Self) -> bool {
        let close = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => a.abs_diff(b) <= SAME_TIME_MS,
            (a, b) => a == b,
        };
        let bare = |a: &Self| Self { start: None, end: None, ..a.clone() };
        close(self.start, other.start) && close(self.end, other.end) && bare(self) == bare(other)
    }

    pub fn to_json(&self) -> Value {
        let mut a = self.lines(self.first.clone(), self.second.clone());
        let mut put = |k: &str, v: Value| a.insert(k.to_owned(), v);
        if let Some(n) = &self.name {
            put("name", json!(n));
        }
        if let Some(l) = &self.first_link {
            put("details_url", json!(l));
        }
        if let Some(p) = &self.picture {
            let mut assets = Map::from_iter([("large_image".to_owned(), json!(p))]);
            if let Some(t) = &self.picture_text {
                assets.insert("large_text".to_owned(), json!(t));
            }
            put("assets", Value::Object(assets));
        }
        if !self.buttons.is_empty() {
            put("buttons", self.buttons.iter().map(|b| json!({ "label": b.text, "url": b.address })).collect());
        }
        let member = match self.member {
            Member::Name => 0,
            Member::Second => 1,
            Member::Title => 2,
        };
        put("status_display_type", json!(member));
        Value::Object(a)
    }

    /// Two lines and the time, short enough even if Discord counts bytes.
    pub fn to_plain_json(&self) -> Value {
        Value::Object(self.lines(cut_bytes(&self.first, LINE_MOST), self.second.as_ref().map(|s| cut_bytes(s, LINE_MOST))))
    }

    fn lines(&self, first: String, second: Option<String>) -> Map<String, Value> {
        let mut a = Map::new();
        a.insert("type".into(), json!(if self.listening { 2 } else { 3 }));
        a.insert("details".into(), json!(first));
        if let Some(s) = second {
            a.insert("state".into(), json!(s));
        }
        let times: Map<String, Value> = [("start", self.start), ("end", self.end)].into_iter().filter_map(|(k, t)| Some((k.to_owned(), json!(t?)))).collect();
        if !times.is_empty() {
            a.insert("timestamps".into(), Value::Object(times));
        }
        a
    }

    /// The last look: is anything of the user's own in the message?
    pub fn has(&self, private: &Private) -> bool {
        fn any(v: &Value, f: &dyn Fn(&str) -> bool) -> bool {
            match v {
                Value::String(s) => f(s),
                Value::Array(a) => a.iter().any(|v| any(v, f)),
                Value::Object(o) => o.values().any(|v| any(v, f)),
                _ => false,
            }
        }
        any(&self.to_json(), &|s| private.is_in(s))
    }

    /// What the member list shows. `app`: the application's name.
    pub fn in_member_list(&self, app: &str) -> String {
        match (self.member, &self.second) {
            (Member::Name, _) => self.name.clone().unwrap_or_else(|| app.to_owned()),
            (Member::Second, Some(s)) => s.clone(),
            _ => self.first.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discord::settings::{Lines, OwnButton, Paused};

    const NOW: u64 = 1_798_329_600_000;
    const TOKEN: &str = "5f4dcc3b5aa765d61d8327deb882cf99";
    const ITEM: &str = "f27caa37e5142225cceded48f6553502";
    const SERIES: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";
    const HOST: &str = "jellyfin.example.org";

    fn tr(key: &str, a: &[&str]) -> String {
        match key {
            "DiscordOnFilm" => "A film".into(),
            "DiscordOnEpisode" => "An episode".into(),
            "DiscordOnMusic" => "Music".into(),
            "DiscordOnLiveTv" => "Live TV".into(),
            "DiscordOnVideo" => "A video".into(),
            "DiscordOnBrowsing" => "Choosing something to watch".into(),
            "DiscordOnPaused" => "Paused".into(),
            "DiscordOnTrailer" => "Trailer".into(),
            "DiscordOnGroup" => format!("with {} others", a[0]),
            "DiscordOnGroupOne" => "with 1 other".into(),
            "DiscordButtonFilm" => "About this film".into(),
            k => k.into(),
        }
    }

    fn card(f: &Facts, l: &Look) -> Activity {
        build(f, l, &[HOST.into()], &tr, NOW)
    }

    fn texts(f: &Facts, l: &Look) -> (String, String) {
        let a = card(f, l);
        (a.first, a.second.unwrap_or_default())
    }

    fn poster() -> Option<PublicAddress> {
        PublicAddress::poster("https://image.tmdb.org/t/p/original/a.jpg")
    }

    fn page() -> Option<(About, PublicAddress)> {
        Some((About::Film, PublicAddress::page(About::Film, &[("Tmdb".to_owned(), "693134".to_owned())].into()).unwrap()))
    }

    fn whole(kind: Kind) -> Facts {
        Facts { poster: poster(), page: page(), others: Some(2), progress: Some(43), ..Facts::example(kind) }
    }

    #[test]
    fn the_cards_of_the_plan() {
        let l = Look::default();
        let t = |k: Kind| texts(&Facts::example(k), &l);
        let s = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(t(Kind::Film), s("Dune: Part Two", "2024"));
        assert_eq!(t(Kind::Episode), s("Severance", "S2 E7 · Chikhai Bardo"));
        assert_eq!(t(Kind::Music), s("Blue in Green", "Miles Davis"));
        assert_eq!(t(Kind::LiveTv), s("Evening News", "BBC One"));
        assert_eq!(t(Kind::Other), s("Dune: Part Two", "Trailer"));
        assert_eq!(t(Kind::Browsing), s("Choosing something to watch", ""));
        let paused = Facts { paused: true, ..Facts::example(Kind::Episode) };
        assert_eq!(texts(&paused, &l), s("Severance", "Paused · S2 E7 · Chikhai Bardo"));
        assert_eq!((card(&paused, &l).start, card(&paused, &l).end), (None, None), "a bar cannot stand still");
        let together = Facts { others: Some(2), ..Facts::example(Kind::Episode) };
        assert_eq!(texts(&together, &l).1, "S2 E7 · with 2 others · Chikhai Bardo");
        assert_eq!(texts(&together, &Look { group: false, ..Look::default() }).1, "S2 E7 · Chikhai Bardo");
    }

    #[test]
    fn the_message() {
        let a = card(&Facts { poster: poster(), page: None, ..Facts::example(Kind::Music) }, &Look::default()).to_json();
        let start = NOW - 72_000;
        assert_eq!(
            a,
            json!({
                "type": 2, "details": "Blue in Green", "state": "Miles Davis", "status_display_type": 2,
                "timestamps": { "start": start, "end": start + 337_000 },
                "assets": { "large_image": "https://image.tmdb.org/t/p/w500/a.jpg", "large_text": "Kind of Blue" },
            })
        );
        let own = OwnButton { text: "My list".into(), address: "letterboxd.com/me".into() };
        let look = Look { link: Link::Button, name: "{title}".into(), member: Member::Name, buttons: [own.clone(), own], ..Look::default() };
        let a = card(&whole(Kind::Film), &look).to_json();
        assert_eq!((&a["type"], &a["name"], &a["status_display_type"]), (&json!(3), &json!("Dune: Part Two"), &json!(0)));
        assert_eq!(
            a["buttons"],
            json!([{ "label": "About this film", "url": "https://www.themoviedb.org/movie/693134" }, { "label": "My list", "url": "https://letterboxd.com/me" }]),
            "two at the most"
        );
        assert!(a.get("details_url").is_none());
        assert_eq!(card(&whole(Kind::Film), &Look::default()).to_json()["details_url"], "https://www.themoviedb.org/movie/693134");
    }

    #[test]
    fn times_are_real_time() {
        let film = Facts { position: 0.0, length: Some(7200.0), rate: 1.5, ..Facts::new(Kind::Film) };
        let a = card(&film, &Look::default());
        assert_eq!(a.end.unwrap() - a.start.unwrap(), 4_800_000);
        let half = card(&Facts { position: 3600.0, ..film.clone() }, &Look::default());
        assert_eq!((NOW - half.start.unwrap(), half.end.unwrap() - NOW), (2_400_000, 2_400_000));
        let gone = card(&Facts { position: 60.0, rate: 1.0, ..film.clone() }, &Look { time: Time::Gone, ..Look::default() });
        assert_eq!((gone.start, gone.end), (Some(NOW - 60_000), None));
        let none = card(&film, &Look { time: Time::None, ..Look::default() });
        assert_eq!((none.start, none.end), (None, None));
        let news = Facts { programme: Some((NOW - 5, NOW + 5)), position: 9.0, ..Facts::new(Kind::LiveTv) };
        assert_eq!((card(&news, &Look::default()).start, card(&news, &Look::default()).end), (Some(NOW - 5), Some(NOW + 5)));
        let stream = Facts { position: 9.0, ..Facts::new(Kind::LiveTv) };
        assert_eq!((card(&stream, &Look::default()).start, card(&stream, &Look::default()).end), (Some(NOW - 9000), None));
        for rate in [0.0, -1.0, f64::NAN] {
            assert!(card(&Facts { rate, ..film.clone() }, &Look::default()).end.is_some());
        }
    }

    #[test]
    fn each_level_against_each_kind() {
        for k in Kind::ALL {
            let f = whole(k);
            let title = card(&f, &Look { level: Level::TitleOnly, ..Look::default() });
            let main = if k == Kind::Episode { "Severance".to_owned() } else if k == Kind::Browsing { "Choosing something to watch".into() } else { f.title.clone() };
            assert_eq!(title.first, main);
            assert_eq!(title.second.as_deref(), (k == Kind::Other).then_some("Trailer"));
            assert_eq!((&title.picture, &title.first_link, title.buttons.len()), (&None, &None, 0));
            let json = title.to_json().to_string();
            for w in ["Chikhai", "S2", "2024", "Miles", "Kind of Blue", "BBC", "with 2"] {
                assert!(!json.contains(w), "{k:?} {w}");
            }
            assert_eq!(title.start.is_some(), k != Kind::Browsing);

            // Own texts and own letters cannot bring anything back.
            let mut l = Look { level: Level::Playing, name: "{title}{series}".into(), link: Link::Button, ..Look::default() };
            let all = Word::ALL.map(|w| format!("{{{}}}", w.name())).join(" ");
            l.texts.insert(k, Lines { first: Some(all.clone()), second: Some(format!("Dune {all}")), picture: Some(all) });
            let a = card(&f, &l);
            assert_eq!((a.first.as_str(), &a.second), (tr(k.neutral(), &[]).as_str(), &None));
            assert_eq!((a.start, a.end, a.picture, a.name, a.buttons.len()), (None, None, None, None, 0), "{k:?}");
        }
    }

    #[test]
    fn lengths() {
        let long = "語👨‍👩‍👧‍👦 ".repeat(100);
        for k in Kind::ALL {
            let mut l = Look { name: "{title}".into(), picture: Picture::Poster, ..Look::default() };
            l.set_text(k, Line::Picture, "{title} {artist} {series}");
            l.buttons = [OwnButton { text: long.clone(), address: format!("https://example.org/{}", "a".repeat(400)) }, OwnButton { text: "x".into(), address: format!("https://example.org/{}", "a".repeat(600)) }];
            for paused in [false, true] {
                let f = Facts { title: long.clone(), series: long.clone(), artist: long.clone(), channel: long.clone(), paused, ..whole(k) };
                let a = card(&f, &l);
                for t in [Some(&a.first), a.second.as_ref(), a.picture_text.as_ref(), a.name.as_ref()].into_iter().flatten() {
                    assert!((2..=128).contains(&units(t)), "{k:?} {}", units(t));
                }
                assert_eq!(a.buttons.len(), 1, "an address that is too long is no address");
                assert!(units(&a.buttons[0].text) <= 32);
                let plain = a.to_plain_json();
                assert!(plain["details"].as_str().unwrap().len() <= 128 && plain["state"].as_str().unwrap_or("").len() <= 128);
                assert_eq!(plain.as_object().unwrap().keys().filter(|k| !["type", "details", "state", "timestamps"].contains(&k.as_str())).count(), 0);
            }
        }
        let a = card(&Facts { title: "x ".repeat(200), ..whole(Kind::Episode) }, &Look::default());
        assert!(a.second.unwrap().starts_with("S2 E7 · with 2 others · x"));
    }

    #[test]
    fn titles_of_one_letter() {
        let m = |year| texts(&Facts { title: "M".into(), year, ..Facts::new(Kind::Film) }, &Look::default()).0;
        assert_eq!((m(Some(1931)).as_str(), m(None).as_str()), ("M (1931)", "“M”"));
        let song = Facts { title: "Go".into(), artist: "X".into(), ..Facts::new(Kind::Music) };
        assert_eq!(texts(&song, &Look::default()).1, "“X”");
    }

    #[test]
    fn a_line_with_nothing_to_say() {
        let mut l = Look::default();
        l.set_text(Kind::Film, Line::First, "{artist}");
        assert_eq!(texts(&Facts::example(Kind::Film), &l), ("2024".into(), "".into()), "the second takes its place");
        l.set_text(Kind::Film, Line::Second, "{channel}");
        assert_eq!(texts(&Facts::example(Kind::Film), &l).0, "A film");
        assert_eq!(texts(&Facts { paused: true, ..Facts::example(Kind::Film) }, &l), ("A film".into(), "Paused".into()));
        assert_eq!(texts(&Facts::new(Kind::Other), &Look::default()), ("A video".into(), "".into()));
        let member = card(&Facts::new(Kind::Other), &Look { member: Member::Second, ..Look::default() });
        assert_eq!((member.member, member.in_member_list("Kurara").as_str()), (Member::Title, "A video"));
        let browsing = card(&Facts::new(Kind::Browsing), &Look::default());
        assert_eq!((browsing.member, browsing.in_member_list("Kurara").as_str()), (Member::Name, "Kurara"));
        let mut own = Look::default();
        own.set_text(Kind::Browsing, Line::First, "Looking around");
        assert_eq!(texts(&Facts::new(Kind::Browsing), &own).0, "Looking around");
        own.level = Level::Playing;
        assert_eq!(texts(&Facts::new(Kind::Browsing), &own).0, "Choosing something to watch");
    }

    #[test]
    fn the_picture() {
        let f = whole(Kind::Film);
        let p = |picture, own: &str| card(&f, &Look { picture, own_picture: own.into(), ..Look::default() }).picture;
        assert_eq!(p(Picture::Poster, "").as_deref(), Some("https://image.tmdb.org/t/p/w500/a.jpg"));
        assert_eq!(p(Picture::Own, "logo").as_deref(), Some("logo"));
        assert_eq!(p(Picture::Own, "https://i.example/a.png").as_deref(), Some("https://i.example/a.png"));
        assert_eq!(p(Picture::Own, "https://jellyfin.example.org/a.png"), None, "a server that was added later");
        assert_eq!(p(Picture::Own, "http://192.168.1.2:8096/a.png"), None);
        assert_eq!(p(Picture::Icon, "logo"), None);
        assert_eq!(card(&Facts { poster: None, ..Facts::example(Kind::Music) }, &Look::default()).picture_text, None, "no text without a picture");
    }

    fn person() -> Person {
        Person { on: true, id: "1200000000000000000".into(), ..Default::default() }
    }

    fn private() -> Private {
        Private { hosts: vec![HOST.into(), "nas".into(), "192.168.1.5".into()], tokens: vec![TOKEN.into()], ids: vec![ITEM.into(), SERIES.into()] }
    }

    fn playing(facts: Facts) -> Playing {
        Playing { facts, ids: vec![ITEM.into(), SERIES.into()], libraries: Some(vec!["shows".into()]), paused_secs: 0 }
    }

    fn result(p: &Person, w: &Playing) -> Result<Activity, Silent> {
        decide(p, Some(w), &private(), &tr, NOW)
    }

    #[test]
    fn why_nothing_is_shown() {
        let w = playing(Facts::example(Kind::Episode));
        assert!(result(&person(), &w).is_ok());
        assert_eq!(result(&Person::default(), &w), Err(Silent::Off));
        assert_eq!(result(&Person { on: false, ..person() }, &w), Err(Silent::Off));
        assert_eq!(result(&Person { id: String::new(), ..person() }, &w), Err(Silent::NoId));
        assert_eq!(result(&Person { hidden: true, ..person() }, &w), Err(Silent::Hidden));
        assert_eq!(decide(&person(), None, &private(), &tr, NOW), Err(Silent::Nothing));
        let mut p = person();
        p.look.kinds.insert(Kind::Episode, false);
        assert_eq!(result(&p, &w), Err(Silent::KindOff));
        assert_eq!(result(&person(), &playing(Facts::example(Kind::Browsing))), Err(Silent::KindOff), "browsing is off by default");
    }

    #[test]
    fn paused_for_a_while() {
        let at = |paused_secs, limit| {
            let mut p = person();
            p.look.paused = limit;
            let w = Playing { paused_secs, ..playing(Facts { paused: true, ..Facts::example(Kind::Film) }) };
            result(&p, &w).err()
        };
        assert_eq!((at(599, Paused::After10), at(600, Paused::After10)), (None, Some(Silent::Paused)));
        assert_eq!((at(0, Paused::AtOnce), at(1_000_000, Paused::Keep)), (Some(Silent::Paused), None));
    }

    #[test]
    fn what_was_left_out() {
        let w = playing(Facts::example(Kind::Episode));
        let mut p = person();
        p.left_out.items.insert(SERIES.into(), "Severance".into());
        assert_eq!(result(&p, &w), Err(Silent::LeftOut));
        assert!(result(&p, &Playing { ids: vec!["other".into()], ..w.clone() }).is_ok());
        assert!(result(&p, &Playing { ids: vec!["other".into()], libraries: None, ..w.clone() }).is_ok(), "no library is left out");
        let dashed = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9".to_uppercase();
        assert_eq!(result(&p, &Playing { ids: vec![dashed], ..w.clone() }), Err(Silent::LeftOut));

        let mut p = person();
        p.left_out.libraries.insert("private".into(), "Private".into());
        assert!(result(&p, &w).is_ok());
        assert_eq!(result(&p, &Playing { libraries: Some(vec!["shows".into(), "private".into()]), ..w.clone() }), Err(Silent::LeftOut));
        for unknown in [None, Some(vec![])] {
            assert_eq!(result(&p, &Playing { libraries: unknown, ..w.clone() }), Err(Silent::UnknownLibrary));
        }
    }

    #[test]
    fn nothing_of_ones_own_gets_out_whatever_it_is_hidden_in() {
        let planted = [
            TOKEN.to_owned(),
            TOKEN.to_uppercase(),
            format!("see {HOST} now"),
            "HTTPS://JELLYFIN.Example.org/web".into(),
            "at http://nas/".into(),
            "nas:8096".into(),
            "192.168.1.5".into(),
            ITEM.into(),
            "f27caa37-e514-2225-cced-ed48f6553502".into(),
        ];
        for kind in Kind::ALL {
            for bad in &planted {
                let w = |set: &dyn Fn(&mut Facts)| {
                    let mut f = whole(kind);
                    set(&mut f);
                    playing(f)
                };
                let mut p = person();
                p.look.kinds.insert(Kind::Browsing, true);
                p.look.name = "x {title}".into();
                p.look.set_text(kind, Line::First, "{title} {series} {artist} {album} {channel}");
                p.look.set_text(kind, Line::Picture, "{album} {title}");
                assert!(result(&p, &w(&|_| {})).is_ok());
                for set in [
                    &(|f: &mut Facts| f.title = bad.clone()) as &dyn Fn(&mut Facts),
                    &|f| f.series = bad.clone(),
                    &|f| f.artist = bad.clone(),
                    &|f| f.album = bad.clone(),
                    &|f| f.channel = bad.clone(),
                ] {
                    assert_eq!(result(&p, &w(set)).err(), Some(Silent::Private), "{kind:?} {bad}");
                }
                for line in [Line::First, Line::Second, Line::Picture] {
                    let mut p = p.clone();
                    p.look.set_text(kind, line, bad);
                    assert_eq!(result(&p, &w(&|_| {})).err(), Some(Silent::Private), "{kind:?} {bad}");
                }
                let mut own = p.clone();
                own.look.buttons[0] = OwnButton { text: "Look".into(), address: format!("https://example.org/{}", bad.replace(' ', "/")) };
                assert_eq!(result(&own, &w(&|_| {})).err(), Some(Silent::Private), "{bad}");
                own.look.buttons[0] = OwnButton { text: bad.clone(), address: "https://example.org".into() };
                let cut_away = units(bad) > BUTTON_TEXT_MOST;
                assert!(cut_away || result(&own, &w(&|_| {})).is_err(), "{bad}");
                p.look.name = bad.clone();
                assert_eq!(result(&p, &w(&|_| {})).err(), Some(Silent::Private));
            }
        }
        // A short host is only an address where it stands like one.
        assert!(result(&person(), &playing(Facts { title: "NASA: Moon Shot 2".into(), ..Facts::new(Kind::Film) })).is_ok());
    }

    #[test]
    fn the_same_card() {
        let a = card(&Facts::example(Kind::Film), &Look::default());
        let moved = |ms: u64| Activity { start: a.start.map(|t| t + ms), end: a.end.map(|t| t + ms), ..a.clone() };
        assert!(a.same(&moved(3000)) && !a.same(&moved(3001)));
        assert!(!a.same(&Activity { end: None, ..a.clone() }) && !a.same(&Activity { second: None, ..a.clone() }));
    }
}
