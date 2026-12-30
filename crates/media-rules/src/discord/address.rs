//! Addresses that may be shown to other people.

use std::collections::HashMap;

use serde::Serialize;
use url::Url;

/// https, a public host, nothing in it that belongs to the user. There is no other way to make one,
/// and pictures, links and buttons take nothing else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PublicAddress(String);

/// Why an address is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NotAnAddress,
    /// It has to begin with https.
    NotHttps,
    OwnServer,
    /// Only this house can open it: a number, a port, ".local", a name without a dot.
    Private,
    /// A name and password, or a key, is in it.
    HasSecret,
    TooLong,
}

/// What Discord takes for a picture, a link and a button.
pub const PICTURE_MOST: usize = 300;
pub const LINK_MOST: usize = 256;
pub const BUTTON_MOST: usize = 512;

/// Where the posters of Jellyfin's providers are. A plugin of the server may name others.
const POSTER_HOSTS: [&str; 7] =
    ["image.tmdb.org", "artworks.thetvdb.com", "assets.fanart.tv", "theaudiodb.com", "www.theaudiodb.com", "r2.theaudiodb.com", "coverartarchive.org"];

/// Endings that no public address has.
const PRIVATE_ENDINGS: [&str; 10] =
    [".local", ".lan", ".home.arpa", ".internal", ".localhost", ".home", ".corp", ".test", ".invalid", ".onion"];

/// A host as it is compared.
fn plain_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn is_secret_name(name: &str) -> bool {
    let name: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    ["token", "apikey", "password", "passwd", "secret", "session", "signature"].iter().any(|s| name.contains(s))
        || matches!(name.as_str(), "key" | "auth" | "authkey" | "pass" | "pwd" | "sid" | "sig" | "jwt")
}

impl PublicAddress {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// An address the user typed. `own`: the hosts of the saved servers.
    pub fn typed(text: &str, own: &[String], most: usize) -> Result<Self, Refused> {
        let text = text.trim();
        let whole = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
        let url = Url::parse(&whole).map_err(|_| Refused::NotAnAddress)?;
        let host = plain_host(url.host_str().ok_or(Refused::NotAnAddress)?);
        // (Said first: "that is your server" explains more than "http is not enough".)
        if own.iter().any(|o| plain_host(o) == host) {
            return Err(Refused::OwnServer);
        }
        if !matches!(url.scheme(), "http" | "https") || text.contains(char::is_whitespace) {
            return Err(Refused::NotAnAddress);
        }
        let named = matches!(url.host(), Some(url::Host::Domain(_)));
        if !named || !host.contains('.') || url.port().is_some() || PRIVATE_ENDINGS.iter().any(|e| host.ends_with(e)) {
            return Err(if text.contains("://") || named && host.contains('.') || !named { Refused::Private } else { Refused::NotAnAddress });
        }
        if url.scheme() != "https" {
            return Err(Refused::NotHttps);
        }
        if !url.username().is_empty() || url.password().is_some() || url.query_pairs().any(|(k, _)| is_secret_name(&k)) {
            return Err(Refused::HasSecret);
        }
        let url = String::from(url);
        if url.encode_utf16().count() > most { Err(Refused::TooLong) } else { Ok(Self(url)) }
    }

    /// The address of a poster as the server's provider names it.
    pub fn poster(text: &str) -> Option<Self> {
        let mut url = Url::parse(text).ok()?;
        if url.scheme() == "http" {
            url.set_scheme("https").ok()?;
        }
        let host = plain_host(url.host_str()?);
        if !POSTER_HOSTS.contains(&host.as_str()) || url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        // Discord shows it in the size of a stamp.
        if host == "image.tmdb.org" {
            let small = url.path().replacen("/t/p/original/", "/t/p/w500/", 1);
            url.set_path(&small);
        }
        Self::typed(url.as_str(), &[], PICTURE_MOST).ok()
    }

    /// The page of a film, a show or an album, from the ids its provider gave it.
    pub fn page(about: About, ids: &HashMap<String, String>) -> Option<Self> {
        let id = |name: &str, good: fn(&str) -> bool| {
            ids.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()).filter(|v| (1..=40).contains(&v.len()) && good(v))
        };
        let digits = |v: &str| v.bytes().all(|b| b.is_ascii_digit());
        let imdb = |v: &str| v.strip_prefix("tt").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let uuid = |v: &str| v.len() == 36 && v.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        let url = match about {
            About::Film | About::Show => match (id("Tmdb", digits), id("Imdb", imdb)) {
                (Some(n), _) => format!("https://www.themoviedb.org/{}/{n}", if about == About::Film { "movie" } else { "tv" }),
                (None, Some(n)) => format!("https://www.imdb.com/title/{n}/"),
                (None, None) => return None,
            },
            About::Album => match (id("MusicBrainzReleaseGroup", uuid), id("MusicBrainzAlbum", uuid)) {
                (Some(n), _) => format!("https://musicbrainz.org/release-group/{n}"),
                (None, Some(n)) => format!("https://musicbrainz.org/release/{n}"),
                (None, None) => return None,
            },
        };
        Self::typed(&url, &[], LINK_MOST).ok()
    }
}

/// What a page is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    Film,
    Show,
    Album,
}

/// The user's own picture: a public address, or the name of a picture that was uploaded to the
/// application.
pub fn own_picture(text: &str, own: &[String]) -> Result<String, Refused> {
    let text = text.trim();
    let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if !text.is_empty() && text.len() <= PICTURE_MOST && text.chars().all(name) {
        // One's own server may have a name without a dot.
        if own.iter().any(|o| plain_host(o) == plain_host(text)) {
            return Err(Refused::OwnServer);
        }
        return Ok(text.to_ascii_lowercase());
    }
    PublicAddress::typed(text, own, PICTURE_MOST).map(|a| a.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Vec<String> {
        vec!["Jellyfin.Example.org".into(), "nas".into(), "192.168.1.5".into()]
    }

    fn typed(text: &str) -> Result<String, Refused> {
        PublicAddress::typed(text, &own(), LINK_MOST).map(|a| a.0)
    }

    #[test]
    fn a_public_page_is_taken() {
        assert_eq!(typed("https://letterboxd.com/mason/").as_deref(), Ok("https://letterboxd.com/mason/"));
        assert_eq!(typed(" letterboxd.com/mason ").as_deref(), Ok("https://letterboxd.com/mason"), "nobody types https://");
        assert_eq!(typed("https://a.example/p?page=2&hm=1f&ex=9").as_deref(), Ok("https://a.example/p?page=2&hm=1f&ex=9"));
        assert_eq!(typed("https://EXAMPLE.org").as_deref(), Ok("https://example.org/"));
    }

    #[test]
    fn everything_else_is_refused_with_its_reason() {
        for (text, why) in [
            ("", Refused::NotAnAddress),
            ("hello", Refused::NotAnAddress),
            ("two words.com/a", Refused::NotAnAddress),
            ("ftp://example.org/a", Refused::NotAnAddress),
            ("file:///C:/a.png", Refused::NotAnAddress),
            ("http://example.org/a.png", Refused::NotHttps),
            ("https://jellyfin.example.org/Items/1/Images/Primary", Refused::OwnServer),
            ("http://JELLYFIN.example.org.:8096/", Refused::OwnServer),
            ("https://nas/a.png", Refused::OwnServer),
            ("192.168.1.5:8096/a.png", Refused::OwnServer),
            ("https://192.168.1.6/a.png", Refused::Private),
            ("https://3232235782/a.png", Refused::Private),
            ("https://[::1]/a.png", Refused::Private),
            ("https://localhost/a.png", Refused::Private),
            ("https://other/a.png", Refused::Private),
            ("https://example.org:8443/a.png", Refused::Private),
            ("https://media.local/a.png", Refused::Private),
            ("https://media.lan./a.png", Refused::Private),
            ("https://media.home.arpa/a.png", Refused::Private),
            ("https://media.internal/a.png", Refused::Private),
            ("https://me:secret@example.org/a.png", Refused::HasSecret),
            ("https://example.org/a.png?api_key=1", Refused::HasSecret),
            ("https://example.org/a.png?ApiKey=1", Refused::HasSecret),
            ("https://example.org/a.png?x=1&X-Emby-Token=1", Refused::HasSecret),
            ("https://example.org/a.png?access%5Ftoken=1", Refused::HasSecret),
        ] {
            assert_eq!(typed(text), Err(why), "{text}");
        }
        assert_eq!(typed(&format!("https://example.org/{}", "a".repeat(236))).map(|a| a.len()), Ok(256));
        assert_eq!(typed(&format!("https://example.org/{}", "a".repeat(237))), Err(Refused::TooLong));
    }

    #[test]
    fn posters_come_from_the_providers_only() {
        let p = |t: &str| PublicAddress::poster(t).map(|a| a.0);
        assert_eq!(p("https://image.tmdb.org/t/p/original/a.jpg").as_deref(), Some("https://image.tmdb.org/t/p/w500/a.jpg"));
        assert_eq!(p("http://coverartarchive.org/release/1/2.jpg").as_deref(), Some("https://coverartarchive.org/release/1/2.jpg"));
        for good in ["https://artworks.thetvdb.com/b/1.jpg", "https://assets.fanart.tv/f/1.jpg", "https://www.theaudiodb.com/images/1.jpg", "https://r2.theaudiodb.com/images/1.jpg"] {
            assert_eq!(p(good).as_deref(), Some(good));
        }
        for bad in [
            "https://img.omdbapi.com/?apikey=1&i=tt1",
            "https://image.tmdb.org/t/p/original/a.jpg?api_key=1",
            "https://image.tmdb.org.evil.example/a.jpg",
            "https://image.tmdb.org:444/a.jpg",
            "https://u:p@image.tmdb.org/a.jpg",
            "https://jellyfin.example.org/Items/1/Images/Primary",
            "/Items/1/Images/Primary",
        ] {
            assert_eq!(p(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_page_needs_an_id_that_looks_like_one() {
        let page = |about, ids: &[(&str, &str)]| {
            PublicAddress::page(about, &ids.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).map(|a| a.0)
        };
        assert_eq!(page(About::Film, &[("Tmdb", "693134"), ("Imdb", "tt15239678")]).as_deref(), Some("https://www.themoviedb.org/movie/693134"));
        assert_eq!(page(About::Show, &[("tmdb", "95396")]).as_deref(), Some("https://www.themoviedb.org/tv/95396"));
        assert_eq!(page(About::Film, &[("Imdb", "tt15239678")]).as_deref(), Some("https://www.imdb.com/title/tt15239678/"));
        assert_eq!(page(About::Film, &[("Tmdb", "../x"), ("Imdb", "nm1")]), None);
        assert_eq!(page(About::Film, &[]), None);
        let id = "f5093c06-23e3-404f-aeaa-40f72885ee3a";
        assert_eq!(page(About::Album, &[("MusicBrainzAlbum", id)]), Some(format!("https://musicbrainz.org/release/{id}")));
        assert_eq!(page(About::Album, &[("Tmdb", "1")]), None);
    }

    #[test]
    fn an_own_picture_is_an_address_or_a_name() {
        assert_eq!(own_picture("My_Logo", &own()).as_deref(), Ok("my_logo"));
        assert_eq!(own_picture("i.example.org/a.png", &own()).as_deref(), Ok("https://i.example.org/a.png"));
        assert_eq!(own_picture("nas", &own()), Err(Refused::OwnServer));
        assert_eq!(own_picture("", &own()), Err(Refused::NotAnAddress));
        assert_eq!(own_picture("a b", &own()), Err(Refused::NotAnAddress));
    }
}
